package ai.humanagent.remote

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.Build

/**
 * Auto-starts LocalKernelService and VScreenService after device reboot when
 * Spare-Phone Unattended Mode (`securityMode == "spare_unattended"`) is enabled.
 */
class BootCompletedReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context?, intent: Intent?) {
        if (context == null || intent?.action != Intent.ACTION_BOOT_COMPLETED) return
        if (!VScreenPrivilegeManager.isSpareUnattendedEnabled(context)) return

        AndroidBridgeForegroundService.startCompat(context)

        val kernelIntent = LocalKernelService.startIntent(context)
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                context.startForegroundService(kernelIntent)
            } else {
                context.startService(kernelIntent)
            }
        }

        val hasRootOrShizuku = VScreenPrivilegeManager.findSuBinary() != null ||
            ShizukuPrivilegeBridge.isInstalled(context) ||
            ShizukuPrivilegeBridge.isReady()
        if (hasRootOrShizuku) {
            val vscreenIntent = VScreenService.startIntent(context)
            runCatching {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    context.startForegroundService(vscreenIntent)
                } else {
                    context.startService(vscreenIntent)
                }
            }
        }
    }
}
