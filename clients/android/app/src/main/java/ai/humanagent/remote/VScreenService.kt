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
import android.util.Log
import androidx.core.app.NotificationCompat
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlin.concurrent.thread

/**
 * ForegroundService supervising the `app_process` VirtualDisplay loopback server on 127.0.0.1:10087.
 */
class VScreenService : Service() {
    companion object {
        const val ACTION_START = "ai.humanagent.remote.vscreen.START"
        const val ACTION_STOP = "ai.humanagent.remote.vscreen.STOP"
        const val ACTION_STATUS_CHANGED = "ai.humanagent.remote.vscreen.STATUS"
        const val EXTRA_STATUS_JSON = "statusJson"

        private const val TAG = "VScreenService"
        private const val CHANNEL_ID = "humanagent_vscreen"
        private const val NOTIF_ID = 20088
        private const val STARTUP_TIMEOUT_MS = 12_000L

        @Volatile
        var isRunning: Boolean = false
            private set

        @Volatile
        var isUserTakeoverActive: Boolean = false

        fun startIntent(context: Context): Intent =
            Intent(context, VScreenService::class.java).apply { action = ACTION_START }

        fun stopIntent(context: Context): Intent =
            Intent(context, VScreenService::class.java).apply { action = ACTION_STOP }
    }

    private val generation = AtomicInteger(0)
    private val procLock = Any()

    @Volatile
    private var serverProcess: Process? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        isRunning = true
        ensureChannel()
        startForegroundCompat(buildNotification("虚拟副屏服务初始化中…"))
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action ?: ACTION_START) {
            ACTION_STOP -> {
                stopServerProcess()
                broadcastStatus("VScreen stopped")
                stopForegroundCompat()
                stopSelf()
                return START_NOT_STICKY
            }
            else -> {
                startServerAsync()
                return START_STICKY
            }
        }
    }

    override fun onDestroy() {
        isRunning = false
        stopServerProcess()
        super.onDestroy()
    }

    private fun startServerAsync() {
        val myGen = generation.incrementAndGet()
        thread(name = "ha-vscreen-supervisor-$myGen", isDaemon = true) {
            VScreenPrivilegeManager.ensureDexExtracted(this)
            VScreenPrivilegeManager.ensureToken(this)

            // Reuse existing healthy instance if already spawned (e.g. via Shizuku/ADB).
            val existing = VScreenPrivilegeManager.queryServerHealth()
            if (existing != null) {
                if (generation.get() == myGen) {
                    updateNotification("虚拟副屏运行中 (${existing.channel.id})")
                    broadcastStatus("VScreen already healthy (pid=${existing.serverPid})")
                }
                return@thread
            }

            val probe = VScreenPrivilegeManager.probePrivileges(this)
            val channel = VScreenContracts.selectPrivilegeChannel(probe)
            if (channel == VScreenChannel.SHIZUKU_ADB && ShizukuPrivilegeBridge.isReady()) {
                val launch = ShizukuPrivilegeBridge.startVScreenViaShizuku(this)
                if (launch.ok) {
                    val deadline = System.currentTimeMillis() + STARTUP_TIMEOUT_MS
                    while (generation.get() == myGen && System.currentTimeMillis() < deadline) {
                        val h = VScreenPrivilegeManager.queryServerHealth()
                        if (h != null) {
                            updateNotification("虚拟副屏运行中 (Shizuku, pid=${h.serverPid})")
                            broadcastStatus("VScreen running (shizuku, pid=${h.serverPid})")
                            return@thread
                        }
                        Thread.sleep(300L)
                    }
                }
            }
            if (channel != VScreenChannel.ROOT) {
                val msg = when (channel) {
                    VScreenChannel.SHIZUKU_ADB -> "Shizuku/ADB ready — launch server via: ${VScreenPrivilegeManager.buildAdbLaunchGuidance(this)}"
                    VScreenChannel.ACCESSIBILITY -> "Accessibility fallback active (Display 0 only)"
                    else -> "No Root / Shizuku / Accessibility privilege available"
                }
                updateNotification("虚拟副屏待授权 (${channel.id})")
                broadcastStatus(msg)
                return@thread
            }

            val proc = VScreenPrivilegeManager.startServerViaRoot(this)
            if (proc == null) {
                updateNotification("虚拟副屏启动失败")
                broadcastStatus("Root launch failed")
                return@thread
            }

            synchronized(procLock) {
                if (generation.get() != myGen) {
                    terminate(proc)
                    return@thread
                }
                serverProcess = proc
            }

            thread(name = "ha-vscreen-log-$myGen", isDaemon = true) {
                runCatching {
                    proc.inputStream.bufferedReader().useLines { lines ->
                        lines.forEach { Log.i(TAG, it) }
                    }
                }
            }

            val deadline = System.currentTimeMillis() + STARTUP_TIMEOUT_MS
            while (generation.get() == myGen && System.currentTimeMillis() < deadline) {
                if (!proc.isAlive) {
                    val code = runCatching { proc.exitValue() }.getOrDefault(-1)
                    updateNotification("虚拟副屏已退出 (code=$code)")
                    broadcastStatus("VScreen exited during startup (code=$code)")
                    return@thread
                }
                val h = VScreenPrivilegeManager.queryServerHealth()
                if (h != null) {
                    updateNotification("虚拟副屏运行中 (Root, pid=${h.serverPid})")
                    broadcastStatus("VScreen running (root, pid=${h.serverPid})")
                    return@thread
                }
                Thread.sleep(300L)
            }

            if (generation.get() == myGen) {
                updateNotification("虚拟副屏健康检查超时")
                broadcastStatus("VScreen health check timed out")
            }
        }
    }

    private fun stopServerProcess() {
        generation.incrementAndGet()
        val proc: Process?
        synchronized(procLock) {
            proc = serverProcess
            serverProcess = null
        }
        if (proc != null) terminate(proc)
    }

    private fun terminate(proc: Process) {
        if (!proc.isAlive) return
        runCatching { proc.destroy() }
        val ok = runCatching { proc.waitFor(2, TimeUnit.SECONDS) }.getOrDefault(false)
        if (!ok && proc.isAlive) {
            runCatching { proc.destroyForcibly() }
        }
    }

    private fun broadcastStatus(detail: String) {
        val status = VScreenPrivilegeManager.buildStatusSnapshot(this, overrideDetail = detail)
        val intent = Intent(ACTION_STATUS_CHANGED).apply {
            setPackage(packageName)
            putExtra(EXTRA_STATUS_JSON, VScreenContracts.statusToJson(status).toString())
        }
        sendBroadcast(intent)
    }

    private fun ensureChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val mgr = getSystemService(NotificationManager::class.java)
            val channel = NotificationChannel(
                CHANNEL_ID,
                "HumanAgent 虚拟副屏",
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
            2,
            openIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.ic_dialog_info)
            .setContentTitle("HumanAgent 虚拟副屏")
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
