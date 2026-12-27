package ai.humanagent.remote

import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.media.MediaScannerConnection
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.system.Os
import android.util.Base64
import android.util.Log
import android.webkit.MimeTypeMap
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.lang.reflect.Method
import java.net.HttpURLConnection
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.URL
import java.net.URLDecoder
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Locale
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference

/**
 * Clean-room MIT loopback HTTP bridge (`127.0.0.1:10088`) exposing Android Accessibility
 * control, visible storage export, SAF treeUri helpers, takeover state, installed apps,
 * and on-device multi-tab WebView browser/search to the local Rust kernel.
 */
object AndroidLocalBridgeServer {
    private const val TAG = "HA-LocalBridge"
    const val DEFAULT_PORT = 10088
    const val TOKEN_FILENAME = "android-bridge-token"
    const val TOKEN_HEADER = "x-ha-android-bridge-token"
    private const val MAX_BODY_BYTES = 20 * 1024 * 1024
    private const val MAX_SAF_READ_BYTES = 10 * 1024 * 1024
    private const val MEDIA_SCAN_TIMEOUT_MS = 3_000L

    private val running = AtomicBoolean(false)
    private val pool = Executors.newCachedThreadPool { r ->
        Thread(r, "ha-bridge-worker").apply { isDaemon = true }
    }

    @Volatile
    private var serverSocket: ServerSocket? = null

    @Volatile
    private var cachedToken: String = ""

    @Volatile
    private var userTakeoverActive: Boolean = false

    @Volatile
    private var cachedZombieMethod: Method? = null

    @Volatile
    private var zombieMethodResolved: Boolean = false

    enum class ExportCategory(val wire: String, val relativeDir: String) {
        DOWNLOAD("download", "Download/HumanAgent"),
        PICTURE("picture", "Pictures/HumanAgent"),
        DOCUMENT("document", "Documents/HumanAgent"),
    }

    @JvmStatic
    fun setUserTakeoverActive(active: Boolean) {
        userTakeoverActive = active
        runCatching { VScreenService.isUserTakeoverActive = active }
    }

    @JvmStatic
    fun isUserTakeoverActive(): Boolean = userTakeoverActive

    fun tokenFile(context: Context): File = File(LocalKernelService.dataRootDir(context), TOKEN_FILENAME)

    @JvmStatic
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

    internal fun sanitizeExportFileName(raw: String?): String? {
        if (raw.isNullOrBlank()) return null
        val trimmed = raw.trim()
        if (trimmed.contains('\u0000') || trimmed.contains('\n') || trimmed.contains('\r')) return null
        if (trimmed.contains('/') || trimmed.contains('\\') || trimmed == "." || trimmed == ".." || trimmed.contains("..")) {
            return null
        }
        val cleaned = trimmed.map { c ->
            if (c.isLetterOrDigit() || c == '.' || c == '_' || c == '-' || c == ' ') c else '_'
        }.joinToString("").trim('.', ' ')
        if (cleaned.isEmpty() || cleaned == "." || cleaned == "..") return null
        return cleaned.take(128)
    }

    /**
     * Resolves an export category strictly (Fail-Closed: returns null on blank/unknown).
     * Mirrors Rust `ANDROID_EXPORT_CATEGORY_TABLE` in `android_storage_policy_op.rs`.
     */
    internal fun resolveExportCategory(raw: String?): ExportCategory? {
        return when (raw?.trim()?.lowercase(Locale.ROOT)) {
            "download", "downloads" -> ExportCategory.DOWNLOAD
            "picture", "pictures", "image", "photo" -> ExportCategory.PICTURE
            "document", "documents", "doc", "docs" -> ExportCategory.DOCUMENT
            else -> null
        }
    }

    internal fun isAllowedExportRelativeDir(raw: String?): Boolean {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.isEmpty() || !isSafeRelativeSubPath(trimmed)) return false
        return ExportCategory.values().any { it.relativeDir == trimmed }
    }

    internal fun parseQueryParams(query: String?): Map<String, String> {
        if (query.isNullOrBlank()) return emptyMap()
        val out = LinkedHashMap<String, String>()
        for (pair in query.split('&')) {
            if (pair.isEmpty()) continue
            val idx = pair.indexOf('=')
            val k = if (idx >= 0) pair.substring(0, idx) else pair
            val v = if (idx >= 0) pair.substring(idx + 1) else ""
            val dk = runCatching { URLDecoder.decode(k, "UTF-8") }.getOrDefault(k)
            val dv = runCatching { URLDecoder.decode(v, "UTF-8") }.getOrDefault(v)
            if (dk.isNotEmpty()) out[dk] = dv
        }
        return out
    }

    internal fun isSafeRelativeSubPath(raw: String?): Boolean {
        if (raw.isNullOrEmpty()) return true
        if (raw.contains('\u0000') || raw.contains('\n') || raw.contains('\r')) return false
        val normalized = raw.replace('\\', '/')
        if (normalized.startsWith("/")) return false
        return normalized.split('/').none { it == ".." }
    }

    private fun checkA11yZombie(): Boolean {
        if (!zombieMethodResolved) {
            zombieMethodResolved = true
            cachedZombieMethod = runCatching {
                val companion = HumanAgentAccessibilityService::class.java.getDeclaredField("Companion").get(null)
                companion?.javaClass?.methods?.firstOrNull { it.name == "isZombie" && it.parameterCount == 0 }
            }.getOrNull()
        }
        val m = cachedZombieMethod ?: return false
        return runCatching {
            val companion = HumanAgentAccessibilityService::class.java.getDeclaredField("Companion").get(null)
            (m.invoke(companion) as? Boolean) ?: false
        }.getOrDefault(false)
    }

    @JvmStatic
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
                val method = reqLine[0].uppercase(Locale.ROOT)
                val fullTarget = reqLine[1]
                val rawPath = fullTarget.substringBefore('?')
                val queryParams = parseQueryParams(fullTarget.substringAfter('?', ""))

                val headers = HashMap<String, String>()
                for (i in 1 until lines.size) {
                    val idx = lines[i].indexOf(':')
                    if (idx > 0) {
                        headers[lines[i].substring(0, idx).trim().lowercase(Locale.ROOT)] = lines[i].substring(idx + 1).trim()
                    }
                }
                val contentLength = headers["content-length"]?.toIntOrNull()?.coerceIn(0, MAX_BODY_BYTES) ?: 0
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
                        put("a11yZombie", checkA11yZombie())
                        put("shizukuReady", ShizukuPrivilegeBridge.isReady())
                        put("sandboxInstalled", PRootSandboxManager.getStatus(context).optBoolean("installed", false))
                        put("userTakeoverActive", userTakeoverActive)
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
                        put("a11yZombie", checkA11yZombie())
                        put("shizukuReady", ShizukuPrivilegeBridge.isReady())
                        put("sandboxInstalled", PRootSandboxManager.getStatus(context).optBoolean("installed", false))
                        put("userTakeoverActive", userTakeoverActive)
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
                    method == "GET" && rawPath == "/a11y/status" -> {
                        val st = HumanAgentAccessibilityService.buildStatusJson(context)
                        st.put("userTakeoverActive", userTakeoverActive)
                        Triple(200, "OK", st)
                    }
                    method == "POST" && rawPath == "/a11y/action" -> {
                        val out = HumanAgentAccessibilityService.handleAction(context, bodyJson)
                        Triple(if (out.optBoolean("ok", false)) 200 else 400, if (out.optBoolean("ok", false)) "OK" else "Bad Request", out)
                    }
                    method == "GET" && rawPath == "/device/apps" ->
                        Triple(200, "OK", listLaunchableApps(context))
                    method == "GET" && rawPath == "/vscreen/takeover" ->
                        Triple(200, "OK", JSONObject().put("ok", true).put("userTakeoverActive", userTakeoverActive))
                    method == "POST" && rawPath == "/vscreen/takeover" ->
                        Triple(200, "OK", handleTakeoverUpdate(context, bodyJson))
                    method == "POST" && rawPath == "/storage/export-visible" -> {
                        val out = exportToVisibleStorage(
                            context = context,
                            rawFileName = bodyJson.optCleanString("fileName", ""),
                            sourcePath = bodyJson.optCleanString("sourcePath", "").ifBlank { null },
                            base64Data = bodyJson.optCleanString("base64", "").ifBlank { null },
                            mimeType = bodyJson.optCleanString("mimeType", "").ifBlank { null },
                            categoryRaw = bodyJson.optCleanString("category", "download"),
                            sanitizedNameOverride = bodyJson.optCleanString("sanitizedName", "").ifBlank { null },
                            relativeDirOverride = bodyJson.optCleanString("relativeDir", "").ifBlank { null },
                        )
                        Triple(if (out.optBoolean("ok", false)) 200 else 400, if (out.optBoolean("ok", false)) "OK" else "Bad Request", out)
                    }
                    method == "POST" && rawPath == "/storage/media-scan" -> {
                        val out = handleMediaScan(context, bodyJson.optCleanString("path", ""))
                        Triple(if (out.optBoolean("ok", false)) 200 else 400, if (out.optBoolean("ok", false)) "OK" else "Bad Request", out)
                    }
                    method == "GET" && rawPath == "/storage/saf/list" -> {
                        val out = handleSafList(
                            context = context,
                            alias = queryParams["alias"].orEmpty(),
                            subPath = queryParams["subPath"].orEmpty(),
                        )
                        Triple(if (out.optBoolean("ok", false)) 200 else 400, if (out.optBoolean("ok", false)) "OK" else "Bad Request", out)
                    }
                    method == "POST" && rawPath == "/storage/saf/read" -> {
                        val out = handleSafRead(
                            context = context,
                            alias = bodyJson.optCleanString("alias", ""),
                            subPath = bodyJson.optCleanString("subPath", ""),
                        )
                        Triple(if (out.optBoolean("ok", false)) 200 else 400, if (out.optBoolean("ok", false)) "OK" else "Bad Request", out)
                    }
                    method == "POST" && rawPath == "/storage/saf/write" -> {
                        val out = handleSafWrite(
                            context = context,
                            alias = bodyJson.optCleanString("alias", ""),
                            subPath = bodyJson.optCleanString("subPath", ""),
                            base64Data = bodyJson.optCleanString("base64", "").ifBlank { null },
                            textData = if (bodyJson.has("text") && !bodyJson.isNull("text")) bodyJson.optString("text", "") else null,
                            mimeType = bodyJson.optCleanString("mimeType", "").ifBlank { null },
                        )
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
                            query = bodyJson.optCleanString("query", ""),
                            engine = bodyJson.optCleanString("engine", "bing"),
                            urlTemplate = bodyJson.optCleanString("urlTemplate", "").ifEmpty { null },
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

    private fun listLaunchableApps(context: Context): JSONObject {
        val pm = context.packageManager
        val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
        @Suppress("DEPRECATION")
        val resolved = runCatching { pm.queryIntentActivities(intent, 0) }.getOrDefault(emptyList())
        val apps = resolved.mapNotNull { ri ->
            val ai = ri.activityInfo ?: return@mapNotNull null
            val pkg = ai.packageName.orEmpty()
            if (pkg.isEmpty()) return@mapNotNull null
            val label = runCatching { ri.loadLabel(pm)?.toString().orEmpty() }.getOrDefault("").ifBlank { pkg }
            Triple(label, pkg, ai.name.orEmpty())
        }.sortedBy { it.first.lowercase(Locale.ROOT) }
        val arr = JSONArray()
        for ((label, pkg, act) in apps) {
            arr.put(
                JSONObject().apply {
                    put("packageName", pkg)
                    put("label", label)
                    put("launchActivity", act)
                },
            )
        }
        return JSONObject().put("ok", true).put("apps", arr)
    }

    private fun handleTakeoverUpdate(context: Context, body: JSONObject): JSONObject {
        val active = body.optBoolean("active", false)
        setUserTakeoverActive(active)
        val mirrored = mirrorTakeoverToVScreen(context, active)
        return JSONObject().apply {
            put("ok", true)
            put("userTakeoverActive", active)
            put("vscreenMirrored", mirrored)
        }
    }

    private fun mirrorTakeoverToVScreen(context: Context, active: Boolean): Boolean {
        val token = runCatching { VScreenPrivilegeManager.readToken(context) }.getOrDefault("")
        if (token.isEmpty()) return false
        return runCatching {
            val conn = (URL("${VScreenContracts.LOCAL_BASE_URL}/vscreen/takeover")
                .openConnection() as HttpURLConnection).apply {
                requestMethod = "POST"
                doOutput = true
                connectTimeout = 800
                readTimeout = 1500
                useCaches = false
                setRequestProperty("Content-Type", "application/json; charset=utf-8")
                setRequestProperty(VScreenContracts.TOKEN_HEADER, token)
            }
            try {
                val payload = JSONObject().put("active", active).toString().toByteArray(Charsets.UTF_8)
                conn.outputStream.use { it.write(payload) }
                conn.responseCode in 200..299
            } finally {
                conn.disconnect()
            }
        }.getOrDefault(false)
    }

    private fun inferMimeType(fileName: String, explicitMime: String?): String {
        if (!explicitMime.isNullOrBlank()) return explicitMime.trim()
        val ext = fileName.substringAfterLast('.', "").lowercase(Locale.ROOT)
        if (ext.isEmpty()) return "application/octet-stream"
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "application/octet-stream"
    }

    private fun scanPathBounded(context: Context, path: String): Pair<Boolean, String?> {
        val latch = CountDownLatch(1)
        val uriRef = AtomicReference<String?>(null)
        val scannedRef = AtomicBoolean(false)
        runCatching {
            MediaScannerConnection.scanFile(
                context.applicationContext,
                arrayOf(path),
                null,
            ) { _, uri ->
                uriRef.set(uri?.toString())
                scannedRef.set(true)
                latch.countDown()
            }
        }.onFailure {
            return false to null
        }
        runCatching { latch.await(MEDIA_SCAN_TIMEOUT_MS, TimeUnit.MILLISECONDS) }
        return scannedRef.get() to uriRef.get()
    }

    private fun handleMediaScan(context: Context, rawPath: String): JSONObject {
        val path = rawPath.trim()
        if (path.isEmpty() || PRootSandboxManager.hasParentTraversal(path)) {
            return JSONObject().put("ok", false).put("error", "invalid path")
        }
        val f = File(path)
        if (!f.exists()) {
            return JSONObject().put("ok", false).put("error", "file does not exist: $path")
        }
        val (indexed, uriStr) = scanPathBounded(context, f.absolutePath)
        return JSONObject().apply {
            put("ok", true)
            put("path", f.absolutePath)
            put("uri", uriStr ?: "")
            put("mediaStoreIndexed", indexed)
        }
    }

    fun exportToVisibleStorage(
        context: Context,
        rawFileName: String,
        sourcePath: String? = null,
        base64Data: String? = null,
        mimeType: String? = null,
        categoryRaw: String? = "download",
        sanitizedNameOverride: String? = null,
        relativeDirOverride: String? = null,
    ): JSONObject {
        val candidateName = sanitizedNameOverride?.takeIf { it.isNotBlank() } ?: rawFileName
        val safeName = sanitizeExportFileName(candidateName)
            ?: return JSONObject().put("ok", false).put("error", "invalid fileName")
        val category = resolveExportCategory(categoryRaw)
            ?: return JSONObject()
                .put("ok", false)
                .put("blockedReason", "unsupported_export_category")
                .put("error", "unsupported export category: ${categoryRaw.orEmpty()}")
        val resolvedRelativeDir = if (!relativeDirOverride.isNullOrBlank()) {
            if (!isAllowedExportRelativeDir(relativeDirOverride)) {
                return JSONObject()
                    .put("ok", false)
                    .put("blockedReason", "invalid_export_relative_dir")
                    .put("error", "invalid relativeDir: $relativeDirOverride")
            }
            relativeDirOverride.trim()
        } else {
            category.relativeDir
        }
        val resolvedMime = inferMimeType(safeName, mimeType)

        val srcFile = if (!sourcePath.isNullOrBlank()) {
            if (PRootSandboxManager.hasParentTraversal(sourcePath)) {
                return JSONObject().put("ok", false).put("error", "invalid sourcePath")
            }
            val f = File(sourcePath)
            if (!f.exists() || !f.isFile) {
                return JSONObject().put("ok", false).put("error", "sourcePath not found")
            }
            f
        } else {
            null
        }
        val payloadBytes = if (srcFile == null) {
            if (base64Data.isNullOrBlank()) {
                return JSONObject().put("ok", false).put("error", "sourcePath or base64 is required")
            }
            runCatching { Base64.decode(base64Data, Base64.DEFAULT) }
                .getOrElse { return JSONObject().put("ok", false).put("error", "invalid base64 payload") }
        } else {
            null
        }

        val visiblePath = "/storage/emulated/0/$resolvedRelativeDir/$safeName"

        if (StoragePermissionManager.hasAllFilesAccess(context)) {
            return runCatching {
                val targetDir = File("/storage/emulated/0/$resolvedRelativeDir").apply { mkdirs() }
                val targetFile = uniqueTargetFile(targetDir, safeName)
                if (srcFile != null) {
                    FileInputStream(srcFile).use { inp ->
                        FileOutputStream(targetFile).use { out -> inp.copyTo(out) }
                    }
                } else {
                    targetFile.writeBytes(payloadBytes!!)
                }
                val (indexed, scannedUri) = scanPathBounded(context, targetFile.absolutePath)
                JSONObject().apply {
                    put("ok", true)
                    put("visiblePath", targetFile.absolutePath)
                    put("contentUri", scannedUri ?: "")
                    put("mediaStoreIndexed", indexed || scannedUri != null)
                    put("method", "direct_posix_scan")
                }
            }.getOrElse { e ->
                JSONObject().put("ok", false).put("error", e.message ?: e.javaClass.simpleName)
            }
        }

        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            return JSONObject().put("ok", false).put("error", "all-files access required below Android 10")
        }

        return runCatching {
            val resolver = context.contentResolver
            val collection: Uri = when (category) {
                ExportCategory.DOWNLOAD -> MediaStore.Downloads.EXTERNAL_CONTENT_URI
                ExportCategory.PICTURE -> MediaStore.Images.Media.EXTERNAL_CONTENT_URI
                ExportCategory.DOCUMENT -> MediaStore.Files.getContentUri("external")
            }
            val values = ContentValues().apply {
                put(MediaStore.MediaColumns.DISPLAY_NAME, safeName)
                put(MediaStore.MediaColumns.MIME_TYPE, resolvedMime)
                put(MediaStore.MediaColumns.RELATIVE_PATH, resolvedRelativeDir)
                put(MediaStore.MediaColumns.IS_PENDING, 1)
            }
            val itemUri = resolver.insert(collection, values)
                ?: error("MediaStore insert returned null")
            try {
                val outStream = resolver.openOutputStream(itemUri)
                    ?: error("MediaStore openOutputStream returned null")
                outStream.use { out ->
                    if (srcFile != null) {
                        FileInputStream(srcFile).use { inp -> inp.copyTo(out) }
                    } else {
                        out.write(payloadBytes!!)
                    }
                }
                val done = ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }
                resolver.update(itemUri, done, null, null)
            } catch (e: Exception) {
                runCatching { resolver.delete(itemUri, null, null) }
                throw e
            }
            JSONObject().apply {
                put("ok", true)
                put("visiblePath", visiblePath)
                put("contentUri", itemUri.toString())
                put("mediaStoreIndexed", true)
                put("method", "mediastore")
            }
        }.getOrElse { e ->
            JSONObject().put("ok", false).put("error", e.message ?: e.javaClass.simpleName)
        }
    }

    private fun uniqueTargetFile(dir: File, name: String): File {
        val candidate = File(dir, name)
        if (!candidate.exists()) return candidate
        val dot = name.lastIndexOf('.')
        val stem = if (dot > 0) name.substring(0, dot) else name
        val ext = if (dot > 0) name.substring(dot) else ""
        for (i in 1..999) {
            val alt = File(dir, "$stem ($i)$ext")
            if (!alt.exists()) return alt
        }
        return File(dir, "$stem-${System.currentTimeMillis()}$ext")
    }

    private data class SafChild(
        val documentId: String,
        val displayName: String,
        val mimeType: String,
        val size: Long,
        val lastModified: Long,
    ) {
        val isDirectory: Boolean get() = mimeType == DocumentsContract.Document.MIME_TYPE_DIR
    }

    private fun findSafMount(context: Context, alias: String): Pair<PRootSandboxManager.MountedFolderSpec?, Uri?> {
        val trimmed = alias.trim()
        if (!PRootSandboxManager.isValidMountAlias(trimmed)) return null to null
        val mount = PRootSandboxManager.readStoragePolicy(context).mountedFolders
            .firstOrNull { it.alias.equals(trimmed, ignoreCase = true) }
            ?: return null to null
        if (mount.treeUri.isBlank()) return mount to null
        val uri = runCatching { Uri.parse(mount.treeUri) }.getOrNull()
        return mount to uri
    }

    private fun querySafChildren(context: Context, treeUri: Uri, parentDocId: String): List<SafChild> {
        val childrenUri = DocumentsContract.buildChildDocumentsUriUsingTree(treeUri, parentDocId)
        val projection = arrayOf(
            DocumentsContract.Document.COLUMN_DOCUMENT_ID,
            DocumentsContract.Document.COLUMN_DISPLAY_NAME,
            DocumentsContract.Document.COLUMN_MIME_TYPE,
            DocumentsContract.Document.COLUMN_SIZE,
            DocumentsContract.Document.COLUMN_LAST_MODIFIED,
        )
        val out = ArrayList<SafChild>()
        context.contentResolver.query(childrenUri, projection, null, null, null)?.use { c ->
            while (c.moveToNext()) {
                out.add(
                    SafChild(
                        documentId = c.getString(0) ?: continue,
                        displayName = c.getString(1).orEmpty(),
                        mimeType = c.getString(2).orEmpty(),
                        size = if (c.isNull(3)) 0L else c.getLong(3),
                        lastModified = if (c.isNull(4)) 0L else c.getLong(4),
                    ),
                )
            }
        }
        return out
    }

    private fun resolveSafDocId(context: Context, treeUri: Uri, subPath: String): String? {
        var curDocId = runCatching { DocumentsContract.getTreeDocumentId(treeUri) }.getOrNull() ?: return null
        val segments = subPath.replace('\\', '/').split('/').map { it.trim() }.filter { it.isNotEmpty() && it != "." }
        for (seg in segments) {
            val child = querySafChildren(context, treeUri, curDocId).firstOrNull { it.displayName == seg } ?: return null
            curDocId = child.documentId
        }
        return curDocId
    }

    private fun handleSafList(context: Context, alias: String, subPath: String): JSONObject {
        if (!isSafeRelativeSubPath(subPath)) return JSONObject().put("ok", false).put("error", "invalid subPath")
        val (_, treeUri) = findSafMount(context, alias)
        if (treeUri == null) return JSONObject().put("ok", false).put("error", "SAF mount not found: $alias")
        return runCatching {
            val docId = resolveSafDocId(context, treeUri, subPath)
                ?: return@runCatching JSONObject().put("ok", false).put("error", "subPath not found")
            val children = querySafChildren(context, treeUri, docId)
            val arr = JSONArray()
            for (ch in children) {
                arr.put(
                    JSONObject().apply {
                        put("name", ch.displayName)
                        put("documentId", ch.documentId)
                        put("mimeType", ch.mimeType)
                        put("isDirectory", ch.isDirectory)
                        put("size", ch.size)
                        put("lastModified", ch.lastModified)
                    },
                )
            }
            JSONObject().apply {
                put("ok", true)
                put("alias", alias)
                put("subPath", subPath)
                put("entries", arr)
            }
        }.getOrElse { e ->
            JSONObject().put("ok", false).put("error", e.message ?: e.javaClass.simpleName)
        }
    }

    private fun handleSafRead(context: Context, alias: String, subPath: String): JSONObject {
        if (subPath.isBlank() || !isSafeRelativeSubPath(subPath)) {
            return JSONObject().put("ok", false).put("error", "valid subPath required")
        }
        val (_, treeUri) = findSafMount(context, alias)
        if (treeUri == null) return JSONObject().put("ok", false).put("error", "SAF mount not found: $alias")
        return runCatching {
            val docId = resolveSafDocId(context, treeUri, subPath)
                ?: return@runCatching JSONObject().put("ok", false).put("error", "file not found")
            val docUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, docId)
            val mime = context.contentResolver.getType(docUri) ?: "application/octet-stream"
            val bytes = context.contentResolver.openInputStream(docUri)?.use { inp ->
                val out = java.io.ByteArrayOutputStream()
                val buf = ByteArray(16 * 1024)
                var total = 0
                while (true) {
                    val n = inp.read(buf)
                    if (n <= 0) break
                    total += n
                    if (total > MAX_SAF_READ_BYTES) error("SAF file exceeds 10MB limit")
                    out.write(buf, 0, n)
                }
                out.toByteArray()
            } ?: error("unable to open SAF input stream")
            JSONObject().apply {
                put("ok", true)
                put("alias", alias)
                put("subPath", subPath)
                put("mimeType", mime)
                put("size", bytes.size)
                put("base64", Base64.encodeToString(bytes, Base64.NO_WRAP))
                if (bytes.size <= 256 * 1024 && (mime.startsWith("text/") || mime == "application/json" || mime == "application/xml")) {
                    put("text", String(bytes, Charsets.UTF_8))
                }
            }
        }.getOrElse { e ->
            JSONObject().put("ok", false).put("error", e.message ?: e.javaClass.simpleName)
        }
    }

    private fun handleSafWrite(
        context: Context,
        alias: String,
        subPath: String,
        base64Data: String?,
        textData: String?,
        mimeType: String?,
    ): JSONObject {
        if (subPath.isBlank() || !isSafeRelativeSubPath(subPath)) {
            return JSONObject().put("ok", false).put("error", "valid subPath required")
        }
        val (mount, treeUri) = findSafMount(context, alias)
        if (mount == null || treeUri == null) {
            return JSONObject().put("ok", false).put("error", "SAF mount not found: $alias")
        }
        if (mount.readOnly) {
            return JSONObject().put("ok", false).put("error", "SAF mount '$alias' is read-only")
        }
        val bytes = when {
            base64Data != null -> runCatching { Base64.decode(base64Data, Base64.DEFAULT) }
                .getOrElse { return JSONObject().put("ok", false).put("error", "invalid base64 payload") }
            textData != null -> textData.toByteArray(Charsets.UTF_8)
            else -> return JSONObject().put("ok", false).put("error", "base64 or text is required")
        }
        return runCatching {
            val parts = subPath.replace('\\', '/').split('/').map { it.trim() }.filter { it.isNotEmpty() && it != "." }
            if (parts.isEmpty()) return@runCatching JSONObject().put("ok", false).put("error", "invalid subPath")
            val fileName = parts.last()
            val dirParts = parts.dropLast(1)
            var curDocId = DocumentsContract.getTreeDocumentId(treeUri)
            for (seg in dirParts) {
                val existing = querySafChildren(context, treeUri, curDocId).firstOrNull { it.displayName == seg }
                if (existing != null) {
                    curDocId = existing.documentId
                } else {
                    val parentUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, curDocId)
                    val created = DocumentsContract.createDocument(
                        context.contentResolver,
                        parentUri,
                        DocumentsContract.Document.MIME_TYPE_DIR,
                        seg,
                    ) ?: error("failed to create directory: $seg")
                    curDocId = DocumentsContract.getDocumentId(created)
                }
            }
            val existingFile = querySafChildren(context, treeUri, curDocId).firstOrNull { it.displayName == fileName }
            val targetUri = if (existingFile != null) {
                DocumentsContract.buildDocumentUriUsingTree(treeUri, existingFile.documentId)
            } else {
                val parentUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, curDocId)
                val resolvedMime = inferMimeType(fileName, mimeType)
                DocumentsContract.createDocument(context.contentResolver, parentUri, resolvedMime, fileName)
                    ?: error("failed to create file: $fileName")
            }
            context.contentResolver.openOutputStream(targetUri, "wt")?.use { it.write(bytes) }
                ?: error("unable to open SAF output stream")
            JSONObject().apply {
                put("ok", true)
                put("alias", alias)
                put("subPath", subPath)
                put("documentUri", targetUri.toString())
                put("bytesWritten", bytes.size)
            }
        }.getOrElse { e ->
            JSONObject().put("ok", false).put("error", e.message ?: e.javaClass.simpleName)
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
