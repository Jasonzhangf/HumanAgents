package ai.humanagent.remote

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URL
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlin.concurrent.thread

/**
 * Dedicated `:kernel` process ForegroundService that hosts the cross-compiled Rust daemon
 * (`libhumanagent_kernel.so`) on `127.0.0.1:10086` and stores WAL/data under `<filesDir>/humanagent`.
 */
class LocalKernelService : Service() {
    companion object {
        const val ACTION_START = "ai.humanagent.remote.kernel.START"
        const val ACTION_STOP = "ai.humanagent.remote.kernel.STOP"
        const val ACTION_RESTART = "ai.humanagent.remote.kernel.RESTART"
        const val ACTION_QUERY_STATUS = "ai.humanagent.remote.kernel.QUERY_STATUS"

        const val ACTION_KERNEL_STATE = "ai.humanagent.remote.kernel.STATE"
        const val EXTRA_STATE = "state"
        const val EXTRA_DETAIL = "detail"
        const val EXTRA_ENDPOINT = "endpoint"
        const val EXTRA_PID = "pid"
        const val EXTRA_BINARY_PATH = "binaryPath"
        const val EXTRA_UPDATED_AT = "updatedAt"

        const val STATE_STARTING = "STARTING"
        const val STATE_RUNNING = "RUNNING"
        const val STATE_FAILED = "FAILED"
        const val STATE_STOPPED = "STOPPED"
        const val STATE_MISSING_BINARY = "missing_binary"

        const val KERNEL_LIB_NAME = "libhumanagent_kernel.so"
        const val LOCAL_HOST = "127.0.0.1"
        const val LOCAL_PORT = EndpointStore.DEFAULT_PORT
        const val LOCAL_ENDPOINT = EndpointStore.LOCAL_ENDPOINT
        const val HEALTH_URL = "$LOCAL_ENDPOINT/api/health"
        const val VISIBLE_ROOT_PATH = "/storage/emulated/0/Download/HumanAgent"

        private val PEER_SECRET_FILENAMES = listOf(
            "cluster-secret",
            "standalone-token",
            "daemon-token",
            "api-token",
            "remote-token",
        )

        internal fun isPidAlive(pid: Int): Boolean = pid > 0 && File("/proc/$pid").exists()

        internal fun reconcilePersistedStatus(
            parsed: JSONObject,
            pidAlive: (Int) -> Boolean,
        ): JSONObject {
            val state = parsed.optString("state", "")
            val pid = parsed.optInt("pid", -1)
            if ((state == STATE_RUNNING || state == STATE_STARTING) && pid > 0 && !pidAlive(pid)) {
                return JSONObject(parsed.toString()).apply {
                    put("state", STATE_STOPPED)
                    put("running", false)
                    put("pid", -1)
                    put("detail", "Previous kernel process (pid=$pid) is no longer running")
                }
            }
            return parsed
        }

        internal fun hasNonEmptyClusterSecret(dataRoot: File): Boolean {
            val f = File(dataRoot, "cluster-secret")
            return f.exists() && f.isFile && runCatching { f.readText(Charsets.UTF_8).trim().isNotEmpty() }.getOrDefault(false)
        }

        internal fun hasNonEmptyPeerSecret(dataRoot: File): Boolean {
            return PEER_SECRET_FILENAMES.any { name ->
                val f = File(dataRoot, name)
                f.exists() && f.isFile && runCatching { f.readText(Charsets.UTF_8).trim().isNotEmpty() }.getOrDefault(false)
            }
        }

        internal fun resolveBindHost(securityConfigJson: String?, hasPeerSecret: Boolean): String {
            if (!hasPeerSecret || securityConfigJson.isNullOrBlank()) return LOCAL_HOST
            val allowRemote = runCatching {
                JSONObject(securityConfigJson).optBoolean("allowRemoteControl", false)
            }.getOrDefault(false)
            return if (allowRemote) "0.0.0.0" else LOCAL_HOST
        }

        internal fun resolveCeoUrl(securityConfigJson: String?, configTomlText: String?): String? {
            if (!securityConfigJson.isNullOrBlank()) {
                val fromSec = runCatching {
                    val obj = JSONObject(securityConfigJson)
                    val a = obj.optCleanString("ceoUrl", "").trim()
                    val b = obj.optCleanString("ceo_url", "").trim()
                    a.ifEmpty { b }
                }.getOrDefault("")
                if (fromSec.startsWith("http://") || fromSec.startsWith("https://")) return fromSec
            }
            if (!configTomlText.isNullOrBlank()) {
                for (line in configTomlText.lineSequence()) {
                    val trimmed = line.trim()
                    if (trimmed.startsWith("#")) continue
                    val m = Regex("""^(?:ceoUrl|ceo_url)\s*=\s*["']([^"']+)["']""").find(trimmed)
                    if (m != null) {
                        val url = m.groupValues[1].trim()
                        if (url.startsWith("http://") || url.startsWith("https://")) return url
                    }
                }
            }
            return null
        }

        private const val CHANNEL_ID = "humanagent_local_kernel"
        private const val NOTIF_ID = 20087
        private const val MAX_LOG_BYTES = 2L * 1024L * 1024L
        private const val STARTUP_TIMEOUT_MS = 30_000L
        private const val HEALTH_POLL_INTERVAL_MS = 250L
        private const val RUNNING_MONITOR_INTERVAL_MS = 5_000L

        internal const val BUNDLED_UI_V2_ASSET_DIR = "ui/v2"
        internal const val UI_VERSION_FILE = "ui-version.json"

        internal fun extractBuildId(versionJson: String?): String? {
            if (versionJson.isNullOrBlank()) return null
            return runCatching {
                JSONObject(versionJson).optString("buildId", "").trim().ifEmpty { null }
            }.getOrNull()
        }

        internal fun needsUiSync(
            bundledVersionJson: String,
            installedVersionJson: String?,
            indexExists: Boolean,
        ): Boolean {
            if (!indexExists) return true
            if (installedVersionJson.isNullOrBlank()) return true
            val bundledBuildId = extractBuildId(bundledVersionJson)
            val installedBuildId = extractBuildId(installedVersionJson)
            return if (bundledBuildId != null && installedBuildId != null) {
                bundledBuildId != installedBuildId
            } else {
                bundledVersionJson.trim() != installedVersionJson.trim()
            }
        }

        fun dataRootDir(context: Context): File = File(context.filesDir, "humanagent")

        fun logsDir(context: Context): File = File(dataRootDir(context), "logs")

        fun statusFile(context: Context): File = File(logsDir(context), "kernel-status.json")

        fun kernelBinaryFile(context: Context): File =
            File(context.applicationInfo.nativeLibraryDir, KERNEL_LIB_NAME)

        fun startIntent(context: Context): Intent =
            Intent(context, LocalKernelService::class.java).apply { action = ACTION_START }

        fun restartIntent(context: Context): Intent =
            Intent(context, LocalKernelService::class.java).apply { action = ACTION_RESTART }

        fun stopIntent(context: Context): Intent =
            Intent(context, LocalKernelService::class.java).apply { action = ACTION_STOP }

        fun queryStatusIntent(context: Context): Intent =
            Intent(context, LocalKernelService::class.java).apply { action = ACTION_QUERY_STATUS }

        fun buildStatusJson(
            state: String,
            detail: String,
            endpoint: String = LOCAL_ENDPOINT,
            pid: Int = -1,
            binaryPath: String = "",
            updatedAt: Long = System.currentTimeMillis(),
        ): JSONObject {
            return JSONObject().apply {
                put("state", state)
                put("detail", detail)
                put("endpoint", endpoint)
                put("pid", pid)
                put("binaryPath", binaryPath)
                put("updatedAt", updatedAt)
                put("running", state == STATE_RUNNING)
            }
        }

        fun readPersistedStatus(context: Context): JSONObject {
            val file = statusFile(context)
            val fallbackBinary = kernelBinaryFile(context)
            if (file.exists()) {
                val parsed = runCatching { JSONObject(file.readText(Charsets.UTF_8)) }.getOrNull()
                if (parsed != null && parsed.optString("state").isNotBlank()) {
                    return reconcilePersistedStatus(parsed) { isPidAlive(it) }
                }
            }
            return if (!fallbackBinary.exists()) {
                buildStatusJson(
                    state = STATE_MISSING_BINARY,
                    detail = "Kernel binary not bundled: ${fallbackBinary.absolutePath}",
                    binaryPath = fallbackBinary.absolutePath,
                )
            } else {
                buildStatusJson(
                    state = STATE_STOPPED,
                    detail = "Local kernel not started yet",
                    binaryPath = fallbackBinary.absolutePath,
                )
            }
        }
    }

    private val lifecycleLock = Any()
    private val generation = AtomicInteger(0)
    private var wakeLock: android.os.PowerManager.WakeLock? = null

    @Volatile
    private var childProcess: Process? = null

    @Volatile
    private var currentStatus: JSONObject = buildStatusJson(
        state = STATE_STOPPED,
        detail = "Initializing local kernel service",
    )

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        ensureNotificationChannel()
        runCatching {
            val pm = getSystemService(android.os.PowerManager::class.java)
            wakeLock = pm?.newWakeLock(
                android.os.PowerManager.PARTIAL_WAKE_LOCK,
                "HumanAgent:LocalKernel",
            )?.apply {
                setReferenceCounted(false)
                acquire()
            }
        }
        startForegroundCompat(buildNotification("正在初始化本地内核…"))
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action ?: ACTION_START) {
            ACTION_START -> {
                AndroidBridgeForegroundService.startCompat(this)
                startKernelIfNeeded()
                return START_STICKY
            }
            ACTION_RESTART -> {
                AndroidBridgeForegroundService.startCompat(this)
                restartKernel()
                return START_STICKY
            }
            ACTION_QUERY_STATUS -> {
                broadcastCurrentStatus()
                return START_STICKY
            }
            ACTION_STOP -> {
                stopKernelProcess(broadcastStopped = true)
                stopForegroundCompat()
                stopSelf()
                return START_NOT_STICKY
            }
            else -> {
                startKernelIfNeeded()
                return START_STICKY
            }
        }
    }

    override fun onDestroy() {
        stopKernelProcess(broadcastStopped = true)
        runCatching {
            wakeLock?.let { if (it.isHeld) it.release() }
        }
        wakeLock = null
        super.onDestroy()
    }

    private fun startKernelIfNeeded() {
        synchronized(lifecycleLock) {
            val proc = childProcess
            if (proc != null && proc.isAlive) {
                if (probeHealth()) {
                    publishState(
                        state = STATE_RUNNING,
                        detail = "Local kernel running on $LOCAL_ENDPOINT",
                        pid = extractPid(proc),
                    )
                } else {
                    broadcastCurrentStatus()
                }
                return
            }
        }
        launchKernelAsync()
    }

    private fun restartKernel() {
        stopKernelProcess(broadcastStopped = false)
        launchKernelAsync()
    }

    private fun launchKernelAsync() {
        val myGen = generation.incrementAndGet()
        val dataRoot = dataRootDir(this).apply { mkdirs() }
        val logDir = logsDir(this).apply { mkdirs() }
        val binary = kernelBinaryFile(this)

        if (!binary.exists() || !binary.isFile) {
            publishState(
                state = STATE_MISSING_BINARY,
                detail = "Kernel binary not bundled: ${binary.absolutePath}",
                binaryPath = binary.absolutePath,
            )
            return
        }

        publishState(
            state = STATE_STARTING,
            detail = "Starting local kernel on $LOCAL_ENDPOINT",
            binaryPath = binary.absolutePath,
        )

        thread(name = "ha-kernel-supervisor-$myGen", isDaemon = true) {
            try {
                syncBundledUiAssets(dataRoot, logDir)
                VScreenPrivilegeManager.ensureDexExtracted(this)
                VScreenPrivilegeManager.ensureToken(this)
                AndroidLocalBridgeServer.ensureToken(this)
                PRootSandboxManager.ensureBundledSandboxInstalled(this)
                PRootSandboxManager.refreshDns(this)
                // Ensure standardized Android Local Edition directories & prune stale temp files (>24h / >256MB).
                File(dataRoot, "tmp").mkdirs()
                File(dataRoot, "memory").mkdirs()
                File(cacheDir, "ha-tmp").mkdirs()
                if (StoragePermissionManager.hasAllFilesAccess(this)) {
                    File(PRootSandboxManager.ANDROID_DEFAULT_DOCUMENTS_DIR).mkdirs()
                    File(PRootSandboxManager.ANDROID_DEFAULT_DOWNLOADS_DIR).mkdirs()
                    File(PRootSandboxManager.ANDROID_DEFAULT_PICTURES_DIR).mkdirs()
                }
                PRootSandboxManager.pruneTempDirs(this)
                PRootSandboxManager.regenerateWrapper(this)
                val prootWrapper = PRootSandboxManager.resolveWrapperIfActive(this)

                if (generation.get() != myGen) return@thread

                // If an existing healthy kernel instance is already listening (e.g. after service restart),
                // reuse it rather than failing with EADDRINUSE.
                if (probeHealth()) {
                    if (generation.get() == myGen) {
                        publishState(
                            state = STATE_RUNNING,
                            detail = "Local kernel already healthy on $LOCAL_ENDPOINT",
                            binaryPath = binary.absolutePath,
                        )
                    }
                    monitorExistingHealth(myGen, binary.absolutePath)
                    return@thread
                }

                val localIps = DeviceNetworkInfo.detectLocalIps()
                val secJson = VScreenPrivilegeManager.readSecurityConfigText(this)
                val bindHost = resolveBindHost(secJson, hasNonEmptyPeerSecret(dataRoot))
                val configToml = File(dataRoot, "config.toml").let { f ->
                    if (f.exists() && f.isFile) runCatching { f.readText(Charsets.UTF_8) }.getOrNull() else null
                }
                val ceoUrl = if (hasNonEmptyClusterSecret(dataRoot)) {
                    resolveCeoUrl(secJson, configToml)
                } else {
                    null
                }
                val argv = mutableListOf(
                    binary.absolutePath,
                    "serve",
                    "--host", bindHost,
                    "--port", LOCAL_PORT.toString(),
                    "--data-root", dataRoot.absolutePath,
                )
                if (!ceoUrl.isNullOrBlank()) {
                    argv.add("--ceo-url")
                    argv.add(ceoUrl)
                }
                val pb = ProcessBuilder(argv).apply {
                    directory(dataRoot)
                    redirectErrorStream(true)
                    environment()["HOME"] = filesDir.absolutePath
                    environment()["TMPDIR"] = cacheDir.absolutePath
                    environment()["HUMANAGENT_DATA_ROOT"] = dataRoot.absolutePath
                    environment()["HA_LOCAL_API_URL"] = LOCAL_ENDPOINT
                    environment()["HA_ANDROID_BRIDGE_URL"] = "http://127.0.0.1:${AndroidLocalBridgeServer.DEFAULT_PORT}"
                    environment()["HA_ANDROID_LOCAL_EDITION"] = "1"
                    environment()["HA_ANDROID_DOCUMENTS_DIR"] = PRootSandboxManager.ANDROID_DEFAULT_DOCUMENTS_DIR
                    environment()["HA_ANDROID_DOWNLOADS_DIR"] = PRootSandboxManager.ANDROID_DEFAULT_DOWNLOADS_DIR
                    environment()["HA_ANDROID_PICTURES_DIR"] = PRootSandboxManager.ANDROID_DEFAULT_PICTURES_DIR
                    environment()["HA_ANDROID_TMP_DIR"] = File(dataRoot, "tmp").absolutePath
                    environment()["HA_ANDROID_MEMORY_DIR"] = File(dataRoot, "memory").absolutePath
                    environment()["HA_ANDROID_VISIBLE_ROOT"] = PRootSandboxManager.ANDROID_DEFAULT_DOWNLOADS_DIR
                    environment()["HA_NODE_ID"] = DeviceNetworkInfo.deviceNodeId()
                    if (localIps.lanIp != null) {
                        environment()["HA_LOCAL_LAN_IP"] = localIps.lanIp
                    }
                    if (localIps.tailscaleIp != null) {
                        environment()["HA_LOCAL_TAILSCALE_IP"] = localIps.tailscaleIp
                    }
                    if (prootWrapper != null) {
                        environment()["HA_PROOT_SHELL"] = prootWrapper.absolutePath
                    } else {
                        environment().remove("HA_PROOT_SHELL")
                    }
                }

                val process = pb.start()
                synchronized(lifecycleLock) {
                    if (generation.get() != myGen) {
                        terminateProcess(process)
                        return@thread
                    }
                    childProcess = process
                }

                val pid = extractPid(process)
                startLogPump(myGen, logDir, process.inputStream)

                val deadline = System.currentTimeMillis() + STARTUP_TIMEOUT_MS
                var ready = false
                while (generation.get() == myGen && System.currentTimeMillis() < deadline) {
                    if (!process.isAlive) {
                        val exitCode = runCatching { process.exitValue() }.getOrDefault(-1)
                        clearProcessIfSame(process)
                        publishState(
                            state = STATE_FAILED,
                            detail = "Local kernel exited during startup (code=$exitCode)",
                            pid = -1,
                            binaryPath = binary.absolutePath,
                        )
                        return@thread
                    }
                    if (probeHealth()) {
                        ready = true
                        break
                    }
                    Thread.sleep(HEALTH_POLL_INTERVAL_MS)
                }

                if (generation.get() != myGen) return@thread

                if (!ready) {
                    publishState(
                        state = STATE_FAILED,
                        detail = "Health check timed out after ${STARTUP_TIMEOUT_MS / 1000}s",
                        pid = pid,
                        binaryPath = binary.absolutePath,
                    )
                    return@thread
                }

                publishState(
                    state = STATE_RUNNING,
                    detail = "Local kernel running on $LOCAL_ENDPOINT",
                    pid = pid,
                    binaryPath = binary.absolutePath,
                )

                while (generation.get() == myGen) {
                    Thread.sleep(RUNNING_MONITOR_INTERVAL_MS)
                    if (generation.get() != myGen) return@thread
                    if (!process.isAlive) {
                        val exitCode = runCatching { process.exitValue() }.getOrDefault(-1)
                        clearProcessIfSame(process)
                        publishState(
                            state = STATE_FAILED,
                            detail = "Local kernel exited unexpectedly (code=$exitCode)",
                            pid = -1,
                            binaryPath = binary.absolutePath,
                        )
                        return@thread
                    }
                }
            } catch (e: InterruptedException) {
                Thread.currentThread().interrupt()
            } catch (e: Exception) {
                if (generation.get() == myGen) {
                    publishState(
                        state = STATE_FAILED,
                        detail = "Failed to start local kernel: ${e.message ?: e.javaClass.simpleName}",
                        binaryPath = binary.absolutePath,
                    )
                }
            }
        }
    }

    private fun monitorExistingHealth(myGen: Int, binaryPath: String) {
        while (generation.get() == myGen) {
            try {
                Thread.sleep(RUNNING_MONITOR_INTERVAL_MS)
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
                return
            }
            if (generation.get() != myGen) return
            if (!probeHealth()) {
                publishState(
                    state = STATE_FAILED,
                    detail = "External local kernel stopped responding on $LOCAL_ENDPOINT",
                    binaryPath = binaryPath,
                )
                return
            }
        }
    }

    private fun appendKernelLogLine(logDir: File, message: String) {
        runCatching {
            logDir.mkdirs()
            val fmt = SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss'Z'", Locale.US).apply {
                timeZone = TimeZone.getTimeZone("UTC")
            }
            val line = "[${fmt.format(Date())}] [ha-android] $message\n"
            File(logDir, "kernel.log").appendText(line, Charsets.UTF_8)
        }
    }

    private fun syncBundledUiAssets(dataRoot: File, logDir: File) {
        try {
            val bundledVersion = assets.open("$BUNDLED_UI_V2_ASSET_DIR/$UI_VERSION_FILE")
                .bufferedReader(Charsets.UTF_8)
                .use { it.readText() }
            val targetDir = File(dataRoot, BUNDLED_UI_V2_ASSET_DIR)
            val targetIndex = File(targetDir, "index.html")
            val targetVersion = File(targetDir, UI_VERSION_FILE)
            val installedVersion = if (targetVersion.exists()) {
                runCatching { targetVersion.readText(Charsets.UTF_8) }.getOrNull()
            } else {
                null
            }
            if (!needsUiSync(bundledVersion, installedVersion, targetIndex.exists())) {
                return
            }
            targetDir.mkdirs()
            val copied = copyAssetTreeAtomically(
                assetDir = BUNDLED_UI_V2_ASSET_DIR,
                targetDir = targetDir,
                deferFileName = UI_VERSION_FILE,
            )
            writeTextAtomically(targetVersion, bundledVersion)
            val buildId = extractBuildId(bundledVersion) ?: "unknown"
            appendKernelLogLine(logDir, "synced bundled ui/v2 assets (buildId=$buildId, files=${copied + 1})")
        } catch (e: Exception) {
            appendKernelLogLine(logDir, "ERROR: failed to sync bundled ui/v2 assets: ${e.javaClass.simpleName}: ${e.message}")
            android.util.Log.e("LocalKernelService", "Failed to sync bundled ui/v2 assets", e)
        }
    }

    private fun copyAssetTreeAtomically(
        assetDir: String,
        targetDir: File,
        deferFileName: String? = null,
    ): Int {
        val entries = assets.list(assetDir) ?: return 0
        var count = 0
        for (name in entries) {
            if (deferFileName != null && name == deferFileName) continue
            val childAssetPath = "$assetDir/$name"
            val childEntries = assets.list(childAssetPath)
            val dest = File(targetDir, name)
            if (!childEntries.isNullOrEmpty()) {
                dest.mkdirs()
                count += copyAssetTreeAtomically(childAssetPath, dest)
            } else {
                val tmp = File(targetDir, "$name.tmp")
                if (tmp.exists()) tmp.delete()
                assets.open(childAssetPath).use { input ->
                    FileOutputStream(tmp).use { output ->
                        input.copyTo(output)
                    }
                }
                if (!tmp.renameTo(dest)) {
                    tmp.copyTo(dest, overwrite = true)
                    tmp.delete()
                }
                count += 1
            }
        }
        return count
    }

    private fun writeTextAtomically(target: File, text: String) {
        val tmp = File(target.parentFile, "${target.name}.tmp")
        if (tmp.exists()) tmp.delete()
        tmp.writeText(text, Charsets.UTF_8)
        if (!tmp.renameTo(target)) {
            tmp.copyTo(target, overwrite = true)
            tmp.delete()
        }
    }

    private fun startLogPump(myGen: Int, logDir: File, input: InputStream) {
        thread(name = "ha-kernel-log-$myGen", isDaemon = true) {
            val logFile = File(logDir, "kernel.log")
            val rotatedFile = File(logDir, "kernel.log.1")
            var currentBytes = if (logFile.exists()) logFile.length() else 0L
            var output: FileOutputStream? = null
            try {
                output = openLogStream(logFile, rotatedFile)
                appendHeaderLine(output, myGen)?.let { currentBytes += it }
                val buf = ByteArray(4096)
                while (true) {
                    val read = input.read(buf)
                    if (read <= 0) break
                    if (currentBytes + read > MAX_LOG_BYTES) {
                        runCatching { output?.close() }
                        if (rotatedFile.exists()) rotatedFile.delete()
                        if (logFile.exists()) logFile.renameTo(rotatedFile)
                        output = FileOutputStream(logFile, false)
                        currentBytes = 0L
                    }
                    output?.write(buf, 0, read)
                    output?.flush()
                    currentBytes += read
                }
            } catch (_: Exception) {
            } finally {
                runCatching { output?.close() }
                runCatching { input.close() }
            }
        }
    }

    private fun openLogStream(logFile: File, rotatedFile: File): FileOutputStream {
        if (logFile.exists() && logFile.length() >= MAX_LOG_BYTES) {
            if (rotatedFile.exists()) rotatedFile.delete()
            logFile.renameTo(rotatedFile)
            return FileOutputStream(logFile, false)
        }
        return FileOutputStream(logFile, true)
    }

    private fun appendHeaderLine(output: FileOutputStream?, gen: Int): Long? {
        val fmt = SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss'Z'", Locale.US).apply {
            timeZone = TimeZone.getTimeZone("UTC")
        }
        val bytes = "\n--- kernel start gen=$gen at ${fmt.format(Date())} ---\n".toByteArray(Charsets.UTF_8)
        output?.write(bytes)
        output?.flush()
        return bytes.size.toLong()
    }

    private fun stopKernelProcess(broadcastStopped: Boolean) {
        generation.incrementAndGet()
        val proc: Process?
        synchronized(lifecycleLock) {
            proc = childProcess
            childProcess = null
        }
        if (proc != null) {
            terminateProcess(proc)
        }
        if (broadcastStopped) {
            publishState(
                state = STATE_STOPPED,
                detail = "Local kernel stopped",
                pid = -1,
                binaryPath = kernelBinaryFile(this).absolutePath,
            )
        }
    }

    private fun terminateProcess(process: Process) {
        if (!process.isAlive) return
        runCatching { process.destroy() }
        val exited = runCatching { process.waitFor(2, TimeUnit.SECONDS) }.getOrDefault(false)
        if (!exited && process.isAlive) {
            runCatching { process.destroyForcibly() }
            runCatching { process.waitFor(1, TimeUnit.SECONDS) }
        }
    }

    private fun clearProcessIfSame(process: Process) {
        synchronized(lifecycleLock) {
            if (childProcess === process) {
                childProcess = null
            }
        }
    }

    private fun extractPid(process: Process): Int {
        // Android ProcessImpl exposes `pid` field on Unix; fall back to -1 if unavailable.
        return runCatching {
            val field = process.javaClass.getDeclaredField("pid")
            field.isAccessible = true
            field.getInt(process)
        }.getOrDefault(-1)
    }

    private fun probeHealth(): Boolean {
        val conn = runCatching {
            (URL(HEALTH_URL).openConnection() as HttpURLConnection).apply {
                connectTimeout = 1000
                readTimeout = 1000
                requestMethod = "GET"
                useCaches = false
            }
        }.getOrNull() ?: return false
        return try {
            conn.responseCode == 200
        } catch (_: Exception) {
            false
        } finally {
            conn.disconnect()
        }
    }

    private fun publishState(
        state: String,
        detail: String,
        pid: Int = -1,
        binaryPath: String = kernelBinaryFile(this).absolutePath,
    ) {
        val json = buildStatusJson(
            state = state,
            detail = detail,
            endpoint = LOCAL_ENDPOINT,
            pid = pid,
            binaryPath = binaryPath,
        )
        currentStatus = json
        persistStatusAtomically(json)
        updateNotification(statusLabel(state, detail))
        broadcastStatus(json)
    }

    private fun persistStatusAtomically(json: JSONObject) {
        runCatching {
            val dir = logsDir(this).apply { mkdirs() }
            val target = File(dir, "kernel-status.json")
            val tmp = File(dir, "kernel-status.json.tmp")
            tmp.writeText(json.toString(), Charsets.UTF_8)
            if (!tmp.renameTo(target)) {
                tmp.copyTo(target, overwrite = true)
                tmp.delete()
            }
        }
    }

    private fun broadcastCurrentStatus() {
        broadcastStatus(currentStatus)
    }

    private fun broadcastStatus(json: JSONObject) {
        val intent = Intent(ACTION_KERNEL_STATE).apply {
            setPackage(packageName)
            putExtra(EXTRA_STATE, json.optString("state", STATE_STOPPED))
            putExtra(EXTRA_DETAIL, json.optString("detail", ""))
            putExtra(EXTRA_ENDPOINT, json.optString("endpoint", LOCAL_ENDPOINT))
            putExtra(EXTRA_PID, json.optInt("pid", -1))
            putExtra(EXTRA_BINARY_PATH, json.optString("binaryPath", ""))
            putExtra(EXTRA_UPDATED_AT, json.optLong("updatedAt", System.currentTimeMillis()))
        }
        sendBroadcast(intent)
    }

    private fun statusLabel(state: String, detail: String): String = when (state) {
        STATE_RUNNING -> "本地内核运行中 ($LOCAL_ENDPOINT)"
        STATE_STARTING -> "正在启动本地内核…"
        STATE_MISSING_BINARY -> "未打包本地内核，仅支持远端模式"
        STATE_FAILED -> "本地内核异常：$detail"
        else -> "本地内核已停止"
    }

    private fun ensureNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val mgr = getSystemService(NotificationManager::class.java)
            val channel = NotificationChannel(
                CHANNEL_ID,
                "HumanAgent 本地内核",
                NotificationManager.IMPORTANCE_LOW,
            )
            mgr?.createNotificationChannel(channel)
        }
    }

    private fun buildNotification(text: String): Notification {
        val openIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP
        }
        val pi = PendingIntent.getActivity(
            this,
            1,
            openIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.ic_dialog_info)
            .setContentTitle("HumanAgent 本地内核")
            .setContentText(text)
            .setContentIntent(pi)
            .setOngoing(true)
            .setSilent(true)
            .build()
    }

    private fun updateNotification(text: String) {
        val mgr = getSystemService(NotificationManager::class.java) ?: return
        runCatching { mgr.notify(NOTIF_ID, buildNotification(text)) }
    }

    private fun startForegroundCompat(notification: Notification) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startForeground(NOTIF_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        } else {
            startForeground(NOTIF_ID, notification)
        }
    }

    private fun stopForegroundCompat() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
            stopForeground(STOP_FOREGROUND_REMOVE)
        } else {
            @Suppress("DEPRECATION")
            stopForeground(true)
        }
    }
}
