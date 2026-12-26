package ai.humanagent.remote

import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.provider.Settings
import android.util.Log
import org.json.JSONObject
import rikka.shizuku.Shizuku
import rikka.shizuku.ShizukuRemoteProcess
import java.io.ByteArrayOutputStream
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.CopyOnWriteArraySet
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread

/**
 * Clean-room MIT Shizuku / AXManager (Sui) privilege bridge.
 *
 * Detects manager installation, binder readiness, permission state, registers sticky
 * binder & permission listeners, and executes bounded shell commands via `Shizuku.newProcess`
 * (invoked through reflection for API 13 visibility).
 */
object ShizukuPrivilegeBridge {
    private const val TAG = "HA-Shizuku"
    private const val REQ_CODE_PERMISSION = 4021
    const val VSCREEN_TMP_DEX = "/data/local/tmp/ha-vscreen-server.dex"
    const val VSCREEN_TMP_TOKEN = "/data/local/tmp/ha-vscreen-token"
    const val VSCREEN_TMP_LOG = "/data/local/tmp/ha-vscreen-server.log"

    val COMPATIBLE_MANAGERS = listOf(
        "moe.shizuku.privileged.api",
        "frb.axeron.manager",
    )

    data class ShellResult(
        val ok: Boolean,
        val exitCode: Int,
        val stdout: String,
        val stderr: String,
    )

    private val initialized = AtomicBoolean(false)
    private val stateListeners = CopyOnWriteArraySet<() -> Unit>()
    private val permissionListeners = CopyOnWriteArraySet<(Boolean) -> Unit>()

    private val binderReceivedListener = Shizuku.OnBinderReceivedListener {
        Log.i(TAG, "Shizuku binder received (uid=${getServerUid()}, version=${getServerVersion()})")
        notifyStateChanged()
    }

    private val binderDeadListener = Shizuku.OnBinderDeadListener {
        Log.w(TAG, "Shizuku binder died")
        notifyStateChanged()
    }

    private val permissionResultListener = Shizuku.OnRequestPermissionResultListener { requestCode, grantResult ->
        if (requestCode == REQ_CODE_PERMISSION) {
            val granted = grantResult == PackageManager.PERMISSION_GRANTED
            Log.i(TAG, "Shizuku permission result: granted=$granted")
            permissionListeners.forEach { cb -> runCatching { cb(granted) } }
            notifyStateChanged()
        }
    }

    fun init() {
        if (!initialized.compareAndSet(false, true)) return
        runCatching { Shizuku.addBinderReceivedListenerSticky(binderReceivedListener) }
            .onFailure { Log.w(TAG, "Failed to register binderReceived listener: ${it.message}") }
        runCatching { Shizuku.addBinderDeadListener(binderDeadListener) }
            .onFailure { Log.w(TAG, "Failed to register binderDead listener: ${it.message}") }
        runCatching { Shizuku.addRequestPermissionResultListener(permissionResultListener) }
            .onFailure { Log.w(TAG, "Failed to register permission listener: ${it.message}") }
    }

    fun addStateListener(cb: () -> Unit) {
        init()
        stateListeners.add(cb)
    }

    fun removeStateListener(cb: () -> Unit) {
        stateListeners.remove(cb)
    }

    fun addPermissionResultListener(cb: (Boolean) -> Unit) {
        init()
        permissionListeners.add(cb)
    }

    fun removePermissionResultListener(cb: (Boolean) -> Unit) {
        permissionListeners.remove(cb)
    }

    private fun notifyStateChanged() {
        stateListeners.forEach { cb -> runCatching { cb() } }
    }

    fun installedManagerPackage(context: Context): String? {
        val pm = context.packageManager
        return COMPATIBLE_MANAGERS.firstOrNull { pkg ->
            runCatching {
                pm.getPackageInfo(pkg, 0)
                true
            }.getOrDefault(false)
        }
    }

    fun managerDisplayName(packageName: String?): String = when (packageName) {
        "moe.shizuku.privileged.api" -> "Shizuku"
        "frb.axeron.manager" -> "AXManager"
        else -> "Shizuku"
    }

    fun openShizukuManager(context: Context): Boolean {
        val pkg = installedManagerPackage(context) ?: return false
        val intent = context.packageManager.getLaunchIntentForPackage(pkg) ?: return false
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return runCatching {
            context.startActivity(intent)
            true
        }.getOrDefault(false)
    }

    fun isInstalled(context: Context): Boolean = installedManagerPackage(context) != null

    fun isBinderAlive(): Boolean = runCatching { Shizuku.pingBinder() }.getOrDefault(false)

    fun isPermissionGranted(): Boolean = runCatching {
        isBinderAlive() && Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED
    }.getOrDefault(false)

    fun isReady(): Boolean = isBinderAlive() && isPermissionGranted()

    fun getServerUid(): Int = if (isBinderAlive()) runCatching { Shizuku.getUid() }.getOrDefault(-1) else -1

    fun getServerVersion(): Int = if (isBinderAlive()) runCatching { Shizuku.getVersion() }.getOrDefault(-1) else -1

    fun buildStatusJson(context: Context): JSONObject {
        val mgrPkg = installedManagerPackage(context)
        val binderAlive = isBinderAlive()
        val granted = isPermissionGranted()
        return JSONObject().apply {
            put("installed", mgrPkg != null)
            put("managerPackage", mgrPkg ?: "")
            put("managerLabel", managerDisplayName(mgrPkg))
            put("binderAlive", binderAlive)
            put("granted", granted)
            put("ready", binderAlive && granted)
            put("serverUid", getServerUid())
            put("serverVersion", getServerVersion())
        }
    }

    fun requestPermission(): Boolean {
        init()
        if (!isBinderAlive()) return false
        return runCatching {
            if (Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED) return true
            Shizuku.requestPermission(REQ_CODE_PERMISSION)
            true
        }.getOrDefault(false)
    }

    /**
     * Grants core Android permissions (notifications, all-files storage, overlay,
     * unknown-app installs, restricted settings unlock, battery idle whitelist, and
     * Accessibility service enablement) over normal Shizuku mode without enabling Root.
     * Re-verifies real post-grant state in Kotlin.
     */
    fun grantAllPermissionsViaShizuku(context: Context): ShellResult {
        if (!isReady()) {
            return ShellResult(false, -1, "", "Shizuku 尚未就绪或未授权")
        }
        val a11yComp = "${context.packageName}/${HumanAgentAccessibilityService::class.java.name}"
        val script = RootPrivilegeHelper.buildRootGrantScript(
            pkg = context.packageName,
            a11yComponent = a11yComp,
            uid = context.applicationInfo.uid,
        )
        val res = execCommand(script, timeoutMs = 15_000L)
        val verified = RootPrivilegeHelper.verifyGrantedPermissions(context)
        if (verified.statusMap["ACCESSIBILITY"] == true) {
            HumanAgentAccessibilityService.markEverGranted(context)
        }
        if (verified.coreOk) {
            persistShizukuStorageGranted(context)
        }
        val ok = verified.failedPermissions.isEmpty()
        val summary = if (ok) {
            "已授予全部权限 (${verified.grantedCount}/${verified.totalCount})"
        } else {
            "部分权限未生效 (${verified.grantedCount}/${verified.totalCount})，未完成：${verified.failedPermissions.joinToString("、")}"
        }
        return ShellResult(
            ok = ok,
            exitCode = if (ok) 0 else if (res.exitCode != 0) res.exitCode else 1,
            stdout = summary,
            stderr = if (ok) "" else summary,
        )
    }

    private fun persistShizukuStorageGranted(context: Context) {
        val policyFile = PRootSandboxManager.storagePolicyFile(context)
        policyFile.parentFile?.mkdirs()
        val existing = runCatching {
            if (policyFile.exists()) JSONObject(policyFile.readText(Charsets.UTF_8)) else JSONObject()
        }.getOrElse { JSONObject() }
        // Keep rootEnabled untouched so pure Shizuku mode stays non-root.
        existing.put("permissionGranted", true)
        if (existing.has("externalReadOnlyByDefault") && existing.has("readOnlyByDefault")) {
            existing.remove("readOnlyByDefault")
        } else if (!existing.has("externalReadOnlyByDefault") && !existing.has("readOnlyByDefault")) {
            existing.put("externalReadOnlyByDefault", true)
        }
        if (!existing.has("rootEnabled")) existing.put("rootEnabled", false)
        policyFile.writeText(existing.toString(2), Charsets.UTF_8)
        runCatching { PRootSandboxManager.regenerateWrapper(context) }

        thread(name = "ha-sync-shizuku-policy", isDaemon = true) {
            runCatching {
                val conn = (URL("${PRootSandboxManager.LOCAL_API_URL}/api/android/storage-policy")
                    .openConnection() as HttpURLConnection).apply {
                    requestMethod = "PUT"
                    doOutput = true
                    connectTimeout = 3000
                    readTimeout = 3000
                    setRequestProperty("Content-Type", "application/json; charset=utf-8")
                }
                conn.outputStream.use { it.write(existing.toString().toByteArray(Charsets.UTF_8)) }
                conn.responseCode
                conn.disconnect()
            }
        }
    }

    fun execCommand(cmd: String, timeoutMs: Long = 10_000L): ShellResult {
        return execCommandWithStdin(cmd, null, timeoutMs)
    }

    fun execCommandWithStdin(cmd: String, stdinBytes: ByteArray?, timeoutMs: Long = 15_000L): ShellResult {
        if (!isReady()) {
            return ShellResult(false, -1, "", "Shizuku 尚未就绪或未授权")
        }
        return try {
            val method = Shizuku::class.java.getDeclaredMethod(
                "newProcess",
                Array<String>::class.java,
                Array<String>::class.java,
                String::class.java,
            ).apply { isAccessible = true }
            val proc = method.invoke(
                null,
                arrayOf("sh", "-c", cmd),
                null,
                null,
            ) as ShizukuRemoteProcess

            val tIn = if (stdinBytes != null) {
                Thread {
                    runCatching {
                        proc.outputStream.use { out ->
                            out.write(stdinBytes)
                            out.flush()
                        }
                    }
                }.apply { isDaemon = true; start() }
            } else {
                null
            }

            val outBuf = ByteArrayOutputStream()
            val errBuf = ByteArrayOutputStream()
            val tOut = Thread {
                runCatching { proc.inputStream.copyTo(outBuf) }
            }.apply { isDaemon = true; start() }
            val tErr = Thread {
                runCatching { proc.errorStream.copyTo(errBuf) }
            }.apply { isDaemon = true; start() }

            val finished = proc.waitForTimeout(timeoutMs, TimeUnit.MILLISECONDS)
            if (!finished) {
                runCatching { proc.destroyForcibly() }
                return ShellResult(false, 124, outBuf.toString("UTF-8"), "Timed out after ${timeoutMs}ms")
            }
            tIn?.join(2000L)
            tOut.join(1000L)
            tErr.join(1000L)
            val exit = proc.exitValue()
            ShellResult(
                ok = exit == 0,
                exitCode = exit,
                stdout = outBuf.toString("UTF-8"),
                stderr = errBuf.toString("UTF-8"),
            )
        } catch (e: Exception) {
            Log.w(TAG, "Shizuku exec failed: ${e.message}")
            ShellResult(false, -1, "", e.message ?: e.javaClass.simpleName)
        }
    }

    internal fun buildStageDexCommand(targetPath: String = VSCREEN_TMP_DEX): String {
        val q = shellQuote(targetPath)
        return "cat > $q && chmod 0444 $q"
    }

    internal fun buildStageTokenCommand(targetPath: String = VSCREEN_TMP_TOKEN): String {
        val q = shellQuote(targetPath)
        return "umask 077 && cat > $q && chmod 0600 $q"
    }

    internal fun buildShizukuVScreenLaunchCommand(
        dexPath: String = VSCREEN_TMP_DEX,
        tokenFilePath: String = VSCREEN_TMP_TOKEN,
        logPath: String = VSCREEN_TMP_LOG,
        port: Int = VScreenContracts.DEFAULT_PORT,
    ): String {
        val launchCmd = VScreenContracts.buildLaunchCommand(
            dexPath = dexPath,
            port = port,
            tokenFilePath = tokenFilePath,
        )
        val qLog = shellQuote(logPath)
        return ": > $qLog && nohup sh -c ${shellQuote(launchCmd)} >> $qLog 2>&1 </dev/null & echo started"
    }

    fun execVScreenServerLogTail(lines: Int = 40): String {
        val n = lines.coerceIn(5, 200)
        val res = execCommand("tail -n $n ${shellQuote(VSCREEN_TMP_LOG)} 2>/dev/null || true", timeoutMs = 4_000L)
        return if (res.ok) res.stdout.trim() else ""
    }

    fun startVScreenViaShizuku(context: Context): ShellResult {
        if (!isReady()) {
            return ShellResult(false, -1, "", "Shizuku 尚未就绪或未授权")
        }
        val dex = VScreenPrivilegeManager.ensureDexExtracted(context)
            ?: return ShellResult(false, -1, "", "vscreen-server.dex unavailable")
        val token = VScreenPrivilegeManager.ensureToken(context)

        // Stream dex bytes into /data/local/tmp/ha-vscreen-server.dex (0444) over stdin so UID 2000 can load it.
        val dexBytes = runCatching { dex.readBytes() }.getOrElse { err ->
            return ShellResult(false, -1, "", "Failed to read dex: ${err.message}")
        }
        val stageDex = execCommandWithStdin(buildStageDexCommand(), dexBytes, timeoutMs = 20_000L)
        if (!stageDex.ok) {
            return ShellResult(false, stageDex.exitCode, stageDex.stdout, "Dex stage failed: ${stageDex.stderr}")
        }

        // Write secret token via stdin with umask 077 — never pass token in argv.
        val stageToken = execCommandWithStdin(
            buildStageTokenCommand(),
            (token + "\n").toByteArray(Charsets.UTF_8),
            timeoutMs = 8_000L,
        )
        if (!stageToken.ok) {
            return ShellResult(false, stageToken.exitCode, stageToken.stdout, "Token stage failed: ${stageToken.stderr}")
        }

        val cmd = buildShizukuVScreenLaunchCommand()
        val launch = execCommand(cmd, timeoutMs = 8_000L)
        if (!launch.ok) {
            val logTail = execVScreenServerLogTail(30)
            return ShellResult(false, launch.exitCode, launch.stdout, logTail.ifBlank { launch.stderr })
        }

        // Verify /vscreen/health actually comes up and return real stderr if the server crashes.
        val deadline = System.currentTimeMillis() + 6_000L
        while (System.currentTimeMillis() < deadline) {
            val h = VScreenPrivilegeManager.queryServerHealth()
            if (h != null) {
                return ShellResult(true, 0, "VScreen running (pid=${h.serverPid}, uid=${h.serverUid})", "")
            }
            Thread.sleep(250L)
        }
        val logTail = execVScreenServerLogTail(40)
        return ShellResult(
            false,
            -1,
            "",
            logTail.ifBlank { "VScreenServer 启动后未通过健康检查（/vscreen/health 无响应）" },
        )
    }

    fun repairAccessibilityViaShizuku(context: Context): ShellResult {
        if (!isReady()) {
            return ShellResult(false, -1, "", "Shizuku not ready")
        }
        val component = "${context.packageName}/${HumanAgentAccessibilityService::class.java.name}"
        val current = runCatching {
            Settings.Secure.getString(
                context.contentResolver,
                Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES,
            ).orEmpty()
        }.getOrDefault("")
        val parts = current.split(':')
            .map { it.trim() }
            .filter { it.isNotEmpty() && !it.equals(component, ignoreCase = true) }
            .toMutableList()
        parts.add(component)
        val nextValue = parts.joinToString(":")
        val cmd = "settings put secure enabled_accessibility_services ${shellQuote(nextValue)} && " +
            "settings put secure accessibility_enabled 1"
        val res = execCommand(cmd)
        if (res.ok) {
            HumanAgentAccessibilityService.markEverGranted(context)
        }
        return res
    }

    fun clearRestrictedSettingsViaShizuku(context: Context): ShellResult {
        if (!isReady()) {
            return ShellResult(false, -1, "", "Shizuku not ready")
        }
        val pkg = context.packageName
        val uid = context.applicationInfo.uid
        val cmd = "(cmd appops set --uid $uid ACCESS_RESTRICTED_SETTINGS allow || " +
            "appops set --uid $uid ACCESS_RESTRICTED_SETTINGS allow || " +
            "appops set ${shellQuote(pkg)} ACCESS_RESTRICTED_SETTINGS allow); " +
            "cmd ecm set-app-exempt ${shellQuote(pkg)} true 2>/dev/null || true"
        return execCommand(cmd)
    }

    internal fun shellQuote(arg: String): String = "'" + arg.replace("'", "'\"'\"'") + "'"
}
