package ai.humanagent.remote

import android.app.ActivityManager
import android.app.Application
import android.content.Context
import android.os.Build
import android.os.Process
import java.io.File

/**
 * Main Application entry point.
 *
 * Initializes Shizuku listeners and the loopback bridge (`127.0.0.1:10088`) strictly in the
 * main process (never in the isolated `:kernel` process) so `:10088` is available immediately.
 */
class HumanAgentApplication : Application() {
    override fun onCreate() {
        super.onCreate()
        val procName = resolveCurrentProcessName(this)
        if (isMainProcess(procName, packageName)) {
            ShizukuPrivilegeBridge.init()
            AndroidLocalBridgeServer.startIfNeeded(this)
        }
    }

    companion object {
        internal fun isMainProcess(processName: String?, pkgName: String): Boolean {
            if (processName.isNullOrBlank()) return true
            if (processName.endsWith(":kernel")) return false
            return processName == pkgName
        }

        private fun resolveCurrentProcessName(context: Context): String? {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                runCatching { return Application.getProcessName() }
            }
            val cmdline = runCatching {
                File("/proc/self/cmdline").readText(Charsets.US_ASCII).trim('\u0000', ' ', '\n', '\r')
            }.getOrNull()
            if (!cmdline.isNullOrBlank()) return cmdline
            val pid = Process.myPid()
            val am = context.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager
            return am?.runningAppProcesses?.firstOrNull { it.pid == pid }?.processName
        }
    }
}
