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
     */
    fun grantAllPermissionsViaShizuku(context: Context): ShellResult {
        if (!isReady()) {
            return ShellResult(false, -1, "", "Shizuku 尚未就绪或未授权")
        }
        val a11yComp = "${context.packageName}/${HumanAgentAccessibilityService::class.java.name}"
        val script = RootPrivilegeHelper.buildRootGrantScript(context.packageName, a11yComp)
        val res = execCommand(script, timeoutMs = 15_000L)
        if (res.ok && res.stdout.contains("HA_ROOT_GRANT_OK")) {
            HumanAgentAccessibilityService.markEverGranted(context)
            persistShizukuStorageGranted(context)
        }
        return res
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
        if (!isReady()) {
            return ShellResult(false, -1, "", "Shizuku binder not ready or permission denied")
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

    fun startVScreenViaShizuku(context: Context): ShellResult {
        val dex = VScreenPrivilegeManager.ensureDexExtracted(context)
            ?: return ShellResult(false, -1, "", "vscreen-server.dex unavailable")
        VScreenPrivilegeManager.ensureToken(context)
        val launchCmd = VScreenContracts.buildLaunchCommand(
            dexPath = dex.absolutePath,
            port = VScreenContracts.DEFAULT_PORT,
            tokenFilePath = VScreenPrivilegeManager.tokenFile(context).absolutePath,
        )
        return execCommand("nohup sh -c ${shellQuote(launchCmd)} >/dev/null 2>&1 & echo started", timeoutMs = 8_000L)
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
        return execCommand("appops set ${shellQuote(pkg)} ACCESS_RESTRICTED_SETTINGS allow")
    }

    internal fun shellQuote(arg: String): String = "'" + arg.replace("'", "'\"'\"'") + "'"
}
