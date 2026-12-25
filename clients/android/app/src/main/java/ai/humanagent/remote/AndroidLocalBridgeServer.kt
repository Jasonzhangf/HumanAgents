package ai.humanagent.remote

import android.content.Context
import android.system.Os
import android.util.Log
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.File
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Clean-room MIT loopback HTTP bridge (`127.0.0.1:10088`) exposing Android Accessibility
 * control and on-device multi-tab WebView browser/search to the local Rust kernel.
 */
object AndroidLocalBridgeServer {
    private const val TAG = "HA-LocalBridge"
    const val DEFAULT_PORT = 10088
    const val TOKEN_FILENAME = "android-bridge-token"
    const val TOKEN_HEADER = "x-ha-android-bridge-token"

    private val running = AtomicBoolean(false)
    private val pool = Executors.newCachedThreadPool { r ->
        Thread(r, "ha-bridge-worker").apply { isDaemon = true }
    }

    @Volatile
    private var serverSocket: ServerSocket? = null

    @Volatile
    private var cachedToken: String = ""

    fun tokenFile(context: Context): File = File(LocalKernelService.dataRootDir(context), TOKEN_FILENAME)

    fun ensureToken(context: Context): String {
        val f = tokenFile(context)
        if (f.exists() && f.isFile) {
            val existing = runCatching { f.readText(Charsets.UTF_8).trim() }.getOrDefault("")
            if (existing.length >= 32) {
                cachedToken = existing
                return existing
            }
        }
        val bytes = ByteArray(32)
        SecureRandom().nextBytes(bytes)
        val hex = bytes.joinToString("") { "%02x".format(it) }
        f.parentFile?.mkdirs()
        f.writeText(hex, Charsets.UTF_8)
        runCatching { Os.chmod(f.absolutePath, 0b110_000_000) } // 0600
        cachedToken = hex
        return hex
    }

    internal fun validateToken(expected: String, provided: String?): Boolean {
        if (expected.isEmpty() || provided.isNullOrBlank()) return false
        return MessageDigest.isEqual(
            expected.toByteArray(Charsets.UTF_8),
            provided.trim().toByteArray(Charsets.UTF_8),
        )
    }

    fun startIfNeeded(context: Context, port: Int = DEFAULT_PORT) {
        val appCtx = context.applicationContext
        AndroidBrowserEngine.init(appCtx)
        ensureToken(appCtx)
        if (!running.compareAndSet(false, true)) return

        Thread({
            try {
                val ss = ServerSocket(port, 50, InetAddress.getByName("127.0.0.1"))
                serverSocket = ss
                Log.i(TAG, "Android local bridge listening on 127.0.0.1:$port")
                while (running.get() && !ss.isClosed) {
                    val client = runCatching { ss.accept() }.getOrNull() ?: break
                    pool.execute { handleClient(appCtx, client) }
                }
            } catch (e: Exception) {
                Log.e(TAG, "Bridge server error: ${e.message}")
            } finally {
                running.set(false)
            }
        }, "ha-android-bridge").apply {
            isDaemon = true
            start()
        }
    }

    private fun handleClient(context: Context, socket: Socket) {
        socket.use { sock ->
            sock.soTimeout = 30_000
            val input = BufferedInputStream(sock.getInputStream())
            val output = BufferedOutputStream(sock.getOutputStream())
            try {
                val headerText = readHttpHeader(input) ?: return
                val lines = headerText.split("\r\n")
                val reqLine = lines.firstOrNull()?.split(" ") ?: return
                if (reqLine.size < 2) return
                val method = reqLine[0].uppercase()
                val rawPath = reqLine[1].substringBefore('?')

                val headers = HashMap<String, String>()
                for (i in 1 until lines.size) {
                    val idx = lines[i].indexOf(':')
                    if (idx > 0) {
                        headers[lines[i].substring(0, idx).trim().lowercase()] = lines[i].substring(idx + 1).trim()
                    }
                }
                val contentLength = headers["content-length"]?.toIntOrNull()?.coerceIn(0, 2 * 1024 * 1024) ?: 0
                val bodyBytes = if (contentLength > 0) readExact(input, contentLength) else ByteArray(0)
                val bodyJson = if (bodyBytes.isNotEmpty()) {
                    runCatching { JSONObject(String(bodyBytes, Charsets.UTF_8)) }.getOrElse { JSONObject() }
                } else {
                    JSONObject()
                }

                if (method == "GET" && rawPath == "/health") {
                    val health = JSONObject().apply {
                        put("ok", true)
                        put("bridgePort", DEFAULT_PORT)
                        put("a11yConnected", HumanAgentAccessibilityService.isConnected())
                        put("shizukuReady", ShizukuPrivilegeBridge.isReady())
                        put("browserTabs", AndroidBrowserEngine.getStatusJson().optInt("tabCount", 0))
                    }
                    writeJson(output, 200, "OK", health)
                    return
                }

                if (BuildConfig.DEBUG && method == "GET" && rawPath == "/debug/info") {
                    val info = JSONObject().apply {
                        put("ok", true)
                        put("debug", true)
                        put("applicationId", BuildConfig.APPLICATION_ID)
                        put("versionName", BuildConfig.VERSION_NAME)
                        put("versionCode", BuildConfig.VERSION_CODE)
                        put("bridgePort", DEFAULT_PORT)
                        put("a11yConnected", HumanAgentAccessibilityService.isConnected())
                        put("shizukuReady", ShizukuPrivilegeBridge.isReady())
                        put("sandboxInstalled", PRootSandboxManager.getStatus(context).optBoolean("installed", false))
                        put("browserTabs", AndroidBrowserEngine.getStatusJson().optInt("tabCount", 0))
                    }
                    writeJson(output, 200, "OK", info)
                    return
                }

                val expected = cachedToken.ifEmpty { ensureToken(context) }
                if (!validateToken(expected, headers[TOKEN_HEADER])) {
                    writeJson(output, 401, "Unauthorized", JSONObject().put("ok", false).put("error", "unauthorized"))
                    return
                }

                val (code, statusText, resp) = when {
                    method == "GET" && rawPath == "/a11y/status" ->
                        Triple(200, "OK", HumanAgentAccessibilityService.buildStatusJson(context))
                    method == "POST" && rawPath == "/a11y/action" -> {
                        val out = HumanAgentAccessibilityService.handleAction(context, bodyJson)
                        Triple(if (out.optBoolean("ok", false)) 200 else 400, if (out.optBoolean("ok", false)) "OK" else "Bad Request", out)
                    }
                    method == "GET" && rawPath == "/browser/status" ->
                        Triple(200, "OK", AndroidBrowserEngine.getStatusJson())
                    method == "POST" && rawPath == "/browser/op" -> {
                        val out = AndroidBrowserEngine.executeOp(context, bodyJson)
                        Triple(if (out.optBoolean("ok", false)) 200 else 400, if (out.optBoolean("ok", false)) "OK" else "Bad Request", out)
                    }
                    method == "POST" && rawPath == "/browser/search" -> {
                        val out = AndroidBrowserEngine.search(
                            context = context,
                            query = bodyJson.optString("query", ""),
                            engine = bodyJson.optString("engine", "bing"),
                            urlTemplate = bodyJson.optString("urlTemplate", "").ifEmpty { null },
                            maxResults = bodyJson.optInt("maxResults", 8).coerceIn(1, 20),
                        )
                        Triple(if (out.optBoolean("ok", false)) 200 else 400, if (out.optBoolean("ok", false)) "OK" else "Bad Request", out)
                    }
                    else -> Triple(404, "Not Found", JSONObject().put("ok", false).put("error", "not found: $rawPath"))
                }
                writeJson(output, code, statusText, resp)
            } catch (e: Exception) {
                runCatching {
                    writeJson(output, 500, "Internal Server Error", JSONObject().put("ok", false).put("error", e.message ?: "error"))
                }
            }
        }
    }

    private fun readHttpHeader(input: BufferedInputStream): String? {
        val buf = ArrayList<Byte>(512)
        var matched = 0
        while (buf.size < 32 * 1024) {
            val b = input.read()
            if (b < 0) return null
            buf.add(b.toByte())
            matched = when {
                (matched == 0 || matched == 2) && b == '\r'.code -> matched + 1
                (matched == 1 || matched == 3) && b == '\n'.code -> matched + 1
                b == '\r'.code -> 1
                else -> 0
            }
            if (matched == 4) {
                return String(buf.toByteArray(), Charsets.ISO_8859_1).trimEnd('\r', '\n')
            }
        }
        return null
    }

    private fun readExact(input: BufferedInputStream, len: Int): ByteArray {
        val out = ByteArray(len)
        var off = 0
        while (off < len) {
            val n = input.read(out, off, len - off)
            if (n <= 0) break
            off += n
        }
        return if (off == len) out else out.copyOf(off)
    }

    private fun writeJson(output: BufferedOutputStream, code: Int, reason: String, obj: JSONObject) {
        val body = obj.toString().toByteArray(Charsets.UTF_8)
        val header = "HTTP/1.1 $code $reason\r\n" +
            "Content-Type: application/json; charset=utf-8\r\n" +
            "Content-Length: ${body.size}\r\n" +
            "Connection: close\r\n\r\n"
        output.write(header.toByteArray(Charsets.ISO_8859_1))
        output.write(body)
        output.flush()
    }
}
