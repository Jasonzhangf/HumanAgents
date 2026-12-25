package ai.humanagent.remote

import android.content.Context
import android.content.pm.PackageManager
import android.provider.Settings
import android.util.Log
import rikka.shizuku.Shizuku
import rikka.shizuku.ShizukuRemoteProcess
import java.io.ByteArrayOutputStream
import java.util.concurrent.TimeUnit

/**
 * Clean-room MIT Shizuku / AXManager (Sui) privilege bridge.
 *
 * Detects manager installation, binder readiness, permission state, and executes bounded
 * shell commands via `Shizuku.newProcess` (invoked through reflection for API 13 visibility).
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

    fun installedManagerPackage(context: Context): String? {
        val pm = context.packageManager
        return COMPATIBLE_MANAGERS.firstOrNull { pkg ->
            runCatching {
                pm.getPackageInfo(pkg, 0)
                true
            }.getOrDefault(false)
        }
    }

    fun isInstalled(context: Context): Boolean = installedManagerPackage(context) != null

    fun isBinderAlive(): Boolean = runCatching { Shizuku.pingBinder() }.getOrDefault(false)

    fun isPermissionGranted(): Boolean = runCatching {
        isBinderAlive() && Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED
    }.getOrDefault(false)

    fun isReady(): Boolean = isBinderAlive() && isPermissionGranted()

    fun requestPermission(): Boolean {
        if (!isBinderAlive()) return false
        return runCatching {
            if (Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED) return true
            if (Shizuku.shouldShowRequestPermissionRationale()) {
                Shizuku.requestPermission(REQ_CODE_PERMISSION)
            } else {
                Shizuku.requestPermission(REQ_CODE_PERMISSION)
            }
            true
        }.getOrDefault(false)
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
