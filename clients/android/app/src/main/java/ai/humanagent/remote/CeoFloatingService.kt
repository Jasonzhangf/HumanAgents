package ai.humanagent.remote

import android.animation.ValueAnimator
import android.annotation.SuppressLint
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.Color
import android.graphics.PixelFormat
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.util.TypedValue
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.view.animation.AccelerateDecelerateInterpolator
import android.widget.Button
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.core.app.NotificationCompat
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread
import kotlin.math.abs

class CeoFloatingService : Service() {
    companion object {
        const val EXTRA_FOCUS_CEO = "ai.humanagent.remote.FOCUS_CEO"
        private const val CHANNEL_ID = "humanagent_floating_orb"
        private const val NOTIF_ID = 20086
        private const val POLL_INTERVAL_MS = 6000L

        @Volatile
        var isRunning: Boolean = false
            private set

        @Volatile
        private var currentSnapshot: CeoFloatingSnapshot = CeoFloatingSnapshot()

        @Volatile
        private var activeInstance: CeoFloatingService? = null

        fun updateSnapshot(snapshot: CeoFloatingSnapshot) {
            currentSnapshot = snapshot
            activeInstance?.applySnapshotOnUi(snapshot)
        }
    }

    private lateinit var windowManager: WindowManager
    private val mainHandler = Handler(Looper.getMainLooper())
    private val destroyed = AtomicBoolean(false)
    private var seenResultMs: Long = 0L

    private var orbView: FrameLayout? = null
    private var orbHaloView: View? = null
    private var orbCoreView: FrameLayout? = null
    private var orbBadgeView: TextView? = null
    private var orbParams: WindowManager.LayoutParams? = null
    private var haloAnimator: ValueAnimator? = null
    private var lastMotionKey: String = ""

    private var panelView: LinearLayout? = null
    private var panelStatusText: TextView? = null
    private var panelHeadlineText: TextView? = null
    private var panelDotView: View? = null
    private var panelMessagesLayout: LinearLayout? = null
    private var panelScrollView: ScrollView? = null
    private var panelInput: EditText? = null
    private var panelSendBtn: Button? = null
    private var panelExpanded: Boolean = false

    private val pollRunnable = object : Runnable {
        override fun run() {
            if (destroyed.get()) return
            pollDaemonStatusAsync()
            if (panelExpanded) {
                fetchChatHistoryAsync()
            }
            mainHandler.postDelayed(this, POLL_INTERVAL_MS)
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        activeInstance = this
        isRunning = true
        windowManager = getSystemService(WindowManager::class.java)
        ensureChannel()
        startForegroundCompat()
        attachOrbView()
        applySnapshotOnUi(currentSnapshot)
        mainHandler.post(pollRunnable)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        applySnapshotOnUi(currentSnapshot)
        return START_STICKY
    }

    override fun onDestroy() {
        destroyed.set(true)
        isRunning = false
        if (activeInstance === this) activeInstance = null
        mainHandler.removeCallbacksAndMessages(null)
        haloAnimator?.cancel()
        haloAnimator = null
        detachPanelView()
        orbView?.let { v -> runCatching { windowManager.removeView(v) } }
        orbView = null
        super.onDestroy()
    }

    private fun dp(value: Int): Int {
        return TypedValue.applyDimension(
            TypedValue.COMPLEX_UNIT_DIP,
            value.toFloat(),
            resources.displayMetrics,
        ).toInt()
    }

    private fun ensureChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val mgr = getSystemService(NotificationManager::class.java)
            val channel = NotificationChannel(
                CHANNEL_ID,
                "CEO 全局悬浮球",
                NotificationManager.IMPORTANCE_LOW,
            )
            mgr?.createNotificationChannel(channel)
        }
    }

    private fun startForegroundCompat() {
        val openIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP
            putExtra(EXTRA_FOCUS_CEO, true)
        }
        val pi = PendingIntent.getActivity(
            this,
            0,
            openIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val notif = NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.ic_dialog_info)
            .setContentTitle("HumanAgent CEO 全局悬浮球")
            .setContentText("点击返回 CEO 主对话")
            .setContentIntent(pi)
            .setOngoing(true)
            .build()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startForeground(NOTIF_ID, notif, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        } else {
            startForeground(NOTIF_ID, notif)
        }
    }

    @SuppressLint("ClickableViewAccessibility")
    private fun attachOrbView() {
        val containerSize = dp(64)
        val coreSize = dp(48)

        val root = FrameLayout(this)
        val halo = View(this).apply {
            layoutParams = FrameLayout.LayoutParams(dp(56), dp(56), Gravity.CENTER)
            background = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(Color.parseColor("#6B7280"))
            }
            alpha = 0.35f
        }
        val core = FrameLayout(this).apply {
            layoutParams = FrameLayout.LayoutParams(coreSize, coreSize, Gravity.CENTER)
            background = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(Color.parseColor("#18181B"))
                setStroke(dp(2), Color.parseColor("#6B7280"))
            }
            elevation = dp(6).toFloat()
        }
        val label = TextView(this).apply {
            text = "CEO"
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            typeface = Typeface.DEFAULT_BOLD
            gravity = Gravity.CENTER
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.CENTER,
            )
        }
        val badge = TextView(this).apply {
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 10f)
            typeface = Typeface.DEFAULT_BOLD
            gravity = Gravity.CENTER
            background = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(Color.parseColor("#EF4444"))
            }
            visibility = View.GONE
            layoutParams = FrameLayout.LayoutParams(dp(20), dp(20), Gravity.TOP or Gravity.END).apply {
                topMargin = dp(2)
                marginEnd = dp(2)
            }
        }

        core.addView(label)
        root.addView(halo)
        root.addView(core)
        root.addView(badge)

        val layoutType = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY
        } else {
            @Suppress("DEPRECATION")
            WindowManager.LayoutParams.TYPE_PHONE
        }
        val params = WindowManager.LayoutParams(
            containerSize,
            containerSize,
            layoutType,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
            PixelFormat.TRANSLUCENT,
        ).apply {
            gravity = Gravity.TOP or Gravity.START
            x = resources.displayMetrics.widthPixels - containerSize - dp(12)
            y = (resources.displayMetrics.heightPixels * 0.62).toInt()
        }

        var downRawX = 0f
        var downRawY = 0f
        var startX = 0
        var startY = 0
        var moved = false

        root.setOnTouchListener { _, event ->
            when (event.action) {
                MotionEvent.ACTION_DOWN -> {
                    downRawX = event.rawX
                    downRawY = event.rawY
                    startX = params.x
                    startY = params.y
                    moved = false
                    true
                }
                MotionEvent.ACTION_MOVE -> {
                    val dx = (event.rawX - downRawX).toInt()
                    val dy = (event.rawY - downRawY).toInt()
                    if (!moved && (abs(dx) > dp(6) || abs(dy) > dp(6))) {
                        moved = true
                    }
                    if (moved) {
                        val maxX = (resources.displayMetrics.widthPixels - containerSize).coerceAtLeast(0)
                        val maxY = (resources.displayMetrics.heightPixels - containerSize).coerceAtLeast(0)
                        params.x = (startX + dx).coerceIn(0, maxX)
                        params.y = (startY + dy).coerceIn(dp(28), maxY)
                        runCatching { windowManager.updateViewLayout(root, params) }
                    }
                    true
                }
                MotionEvent.ACTION_UP -> {
                    if (!moved) {
                        togglePanel()
                    }
                    true
                }
                else -> false
            }
        }

        orbView = root
        orbHaloView = halo
        orbCoreView = core
        orbBadgeView = badge
        orbParams = params
        runCatching { windowManager.addView(root, params) }
    }

    private fun togglePanel() {
        if (panelExpanded) {
            detachPanelView()
        } else {
            seenResultMs = System.currentTimeMillis()
            attachPanelView()
            applySnapshotOnUi(currentSnapshot)
            fetchChatHistoryAsync()
        }
    }

    @SuppressLint("ClickableViewAccessibility")
    private fun attachPanelView() {
        if (panelView != null) return
        val panel = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = GradientDrawable().apply {
                cornerRadius = dp(16).toFloat()
                setColor(Color.parseColor("#F2141418"))
                setStroke(dp(1), Color.parseColor("#3F3F46"))
            }
            setPadding(dp(12), dp(10), dp(12), dp(10))
            elevation = dp(12).toFloat()
        }

        // Header
        val header = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        val dot = View(this).apply {
            layoutParams = LinearLayout.LayoutParams(dp(10), dp(10)).apply { marginEnd = dp(8) }
            background = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(Color.parseColor("#6B7280"))
            }
        }
        val statusTv = TextView(this).apply {
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
            typeface = Typeface.DEFAULT_BOLD
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        }
        val homeBtn = makeSmallButton("进主页", destructive = false) {
            detachPanelView()
            val intent = Intent(this, MainActivity::class.java).apply {
                flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP
                putExtra(EXTRA_FOCUS_CEO, true)
            }
            startActivity(intent)
        }
        val vscreenBtn = makeSmallButton("副屏", destructive = false) {
            VScreenPreviewOverlay.toggle(this)
        }
        val collapseBtn = makeSmallButton("收起", destructive = false) {
            detachPanelView()
        }
        val closeOrbBtn = makeSmallButton("关浮窗", destructive = true) {
            stopSelf()
        }
        header.addView(dot)
        header.addView(statusTv)
        header.addView(homeBtn)
        header.addView(vscreenBtn)
        header.addView(collapseBtn)
        val divider = View(this).apply {
            layoutParams = LinearLayout.LayoutParams(dp(1), dp(20)).apply {
                marginStart = dp(8)
                marginEnd = dp(4)
            }
            setBackgroundColor(Color.parseColor("#3F3F46"))
        }
        header.addView(divider)
        header.addView(closeOrbBtn)

        val headlineTv = TextView(this).apply {
            setTextColor(Color.parseColor("#A1A1AA"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
            maxLines = 2
            setPadding(0, dp(4), 0, dp(6))
        }

        val scroll = ScrollView(this).apply {
            layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f)
            background = GradientDrawable().apply {
                cornerRadius = dp(10).toFloat()
                setColor(Color.parseColor("#0D0D10"))
            }
        }
        val msgContainer = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(8), dp(8), dp(8), dp(8))
        }
        scroll.addView(msgContainer)

        val composer = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, dp(8), 0, 0)
        }
        val input = EditText(this).apply {
            hint = "直接给 CEO 发消息..."
            setHintTextColor(Color.parseColor("#71717A"))
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
            maxLines = 3
            background = GradientDrawable().apply {
                cornerRadius = dp(10).toFloat()
                setColor(Color.parseColor("#27272A"))
            }
            setPadding(dp(10), dp(8), dp(10), dp(8))
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginEnd = dp(8)
            }
        }
        val sendBtn = Button(this).apply {
            text = "发送"
            isAllCaps = false
            setTextColor(Color.BLACK)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            background = GradientDrawable().apply {
                cornerRadius = dp(10).toFloat()
                setColor(Color.parseColor("#FFFFFF"))
            }
            layoutParams = LinearLayout.LayoutParams(dp(64), dp(38))
            setOnClickListener { sendMessageToCeo() }
        }
        composer.addView(input)
        composer.addView(sendBtn)

        panel.addView(header)
        panel.addView(headlineTv)
        panel.addView(scroll)
        panel.addView(composer)

        val layoutType = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY
        } else {
            @Suppress("DEPRECATION")
            WindowManager.LayoutParams.TYPE_PHONE
        }
        val dm = resources.displayMetrics
        val panelWidth = minOf(dp(340), (dm.widthPixels - dp(24)).coerceAtLeast(dp(240)))
        val panelHeight = minOf(dp(440), (dm.heightPixels * 0.62).toInt().coerceAtLeast(dp(280)))
        val params = WindowManager.LayoutParams(
            panelWidth,
            panelHeight,
            layoutType,
            WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL or WindowManager.LayoutParams.FLAG_WATCH_OUTSIDE_TOUCH,
            PixelFormat.TRANSLUCENT,
        ).apply {
            gravity = Gravity.CENTER
            softInputMode = WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE
        }

        panel.setOnTouchListener { _, event ->
            if (event.action == MotionEvent.ACTION_OUTSIDE) {
                detachPanelView()
                true
            } else {
                false
            }
        }

        panelView = panel
        panelDotView = dot
        panelStatusText = statusTv
        panelHeadlineText = headlineTv
        panelMessagesLayout = msgContainer
        panelScrollView = scroll
        panelInput = input
        panelSendBtn = sendBtn
        panelExpanded = true

        runCatching { windowManager.addView(panel, params) }
    }

    private fun detachPanelView() {
        panelExpanded = false
        panelView?.let { v -> runCatching { windowManager.removeView(v) } }
        panelView = null
        panelDotView = null
        panelStatusText = null
        panelHeadlineText = null
        panelMessagesLayout = null
        panelScrollView = null
        panelInput = null
        panelSendBtn = null
    }

    private fun makeSmallButton(text: String, destructive: Boolean = false, onClick: () -> Unit): TextView {
        return TextView(this).apply {
            this.text = text
            setTextColor(Color.parseColor(if (destructive) "#FCA5A5" else "#E4E4E7"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            gravity = Gravity.CENTER
            minHeight = dp(36)
            setPadding(dp(9), dp(6), dp(9), dp(6))
            background = GradientDrawable().apply {
                cornerRadius = dp(8).toFloat()
                setColor(Color.parseColor(if (destructive) "#3B1D20" else "#27272A"))
            }
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                dp(36),
            ).apply {
                marginStart = dp(6)
            }
            setOnClickListener { onClick() }
        }
    }

    private fun applySnapshotOnUi(snap: CeoFloatingSnapshot) {
        mainHandler.post {
            if (destroyed.get()) return@post
            val spec = CeoFloatingState.resolveVisual(snap.stateId)
            (orbHaloView?.background as? GradientDrawable)?.setColor(spec.haloColor)
            (orbCoreView?.background as? GradientDrawable)?.setStroke(dp(2), spec.accentColor)
            (panelDotView?.background as? GradientDrawable)?.setColor(spec.accentColor)
            panelStatusText?.text = snap.statusText.ifBlank { spec.defaultTitle }
            panelHeadlineText?.text = snap.headline.ifBlank { "点击「进主页」打开完整 CEO 会话" }

            orbBadgeView?.let { badge ->
                if (snap.badgeCount > 0) {
                    badge.text = if (snap.badgeCount > 9) "9+" else snap.badgeCount.toString()
                    (badge.background as? GradientDrawable)?.setColor(spec.accentColor)
                    badge.visibility = View.VISIBLE
                } else {
                    badge.visibility = View.GONE
                }
            }

            val motionKey = "${spec.id}:${spec.pulseDurationMs}"
            if (motionKey != lastMotionKey) {
                lastMotionKey = motionKey
                haloAnimator?.cancel()
                val halo = orbHaloView
                if (halo != null && spec.pulseDurationMs > 0L) {
                    haloAnimator = ValueAnimator.ofFloat(0.28f, 0.92f).apply {
                        duration = spec.pulseDurationMs
                        repeatCount = ValueAnimator.INFINITE
                        repeatMode = ValueAnimator.REVERSE
                        interpolator = AccelerateDecelerateInterpolator()
                        addUpdateListener { anim ->
                            val v = anim.animatedValue as Float
                            halo.alpha = v
                            val scale = 0.96f + (v * 0.24f)
                            halo.scaleX = scale
                            halo.scaleY = scale
                        }
                        start()
                    }
                } else {
                    halo?.alpha = 0.28f
                    halo?.scaleX = 1.0f
                    halo?.scaleY = 1.0f
                }
            }
        }
    }

    private fun openAuthedConnection(urlStr: String, method: String, token: String): HttpURLConnection {
        return (URL(urlStr).openConnection() as HttpURLConnection).apply {
            requestMethod = method
            connectTimeout = 4500
            readTimeout = 4500
            useCaches = false
            if (token.isNotBlank()) {
                setRequestProperty("Authorization", "Bearer $token")
            }
        }
    }

    private fun pollDaemonStatusAsync() {
        val base = currentSnapshot.endpoint.trim().trimEnd('/').ifEmpty {
            EndpointStore.loadActive(this) ?: return
        }
        val token = currentSnapshot.authToken
        thread(name = "ha-orb-poll") {
            val conn = runCatching { openAuthedConnection("$base/api/state/snapshot?activeLimit=40", "GET", token) }.getOrNull()
                ?: return@thread
            try {
                if (conn.responseCode in 200..299) {
                    val body = conn.inputStream.bufferedReader().use { it.readText() }
                    val next = CeoFloatingState.parseDaemonSnapshot(body, base, seenResultMs, token)
                    currentSnapshot = next
                    applySnapshotOnUi(next)
                }
            } catch (_: Exception) {
            } finally {
                conn.disconnect()
            }
        }
    }

    private fun fetchChatHistoryAsync() {
        val base = currentSnapshot.endpoint.trim().trimEnd('/').ifEmpty {
            EndpointStore.loadActive(this) ?: return
        }
        val token = currentSnapshot.authToken
        thread(name = "ha-orb-history") {
            val conn = runCatching {
                openAuthedConnection("$base/api/chat/history?agentKey=global:ceo&limit=12", "GET", token)
            }.getOrNull() ?: return@thread
            try {
                if (conn.responseCode in 200..299) {
                    val body = conn.inputStream.bufferedReader().use { it.readText() }
                    val messages = CeoFloatingState.parseChatHistory(body)
                    renderMessagesOnUi(messages)
                }
            } catch (_: Exception) {
            } finally {
                conn.disconnect()
            }
        }
    }

    private fun renderMessagesOnUi(messages: List<CeoFloatingChatMessage>) {
        mainHandler.post {
            val container = panelMessagesLayout ?: return@post
            container.removeAllViews()
            if (messages.isEmpty()) {
                container.addView(TextView(this).apply {
                    text = "暂无最近消息，直接输入即可与 CEO 对话。"
                    setTextColor(Color.parseColor("#71717A"))
                    setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
                })
                return@post
            }
            for (m in messages) {
                val isUser = m.role == "user"
                val tv = TextView(this).apply {
                    text = m.content
                    setTextColor(if (isUser) Color.WHITE else Color.parseColor("#E4E4E7"))
                    setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
                    setPadding(dp(9), dp(6), dp(9), dp(6))
                    background = GradientDrawable().apply {
                        cornerRadius = dp(8).toFloat()
                        setColor(Color.parseColor(if (isUser) "#242424" else "#181818"))
                    }
                    layoutParams = LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        ViewGroup.LayoutParams.WRAP_CONTENT,
                    ).apply {
                        bottomMargin = dp(6)
                        if (isUser) marginStart = dp(28) else marginEnd = dp(18)
                    }
                }
                container.addView(tv)
            }
            panelScrollView?.post { panelScrollView?.fullScroll(View.FOCUS_DOWN) }
        }
    }

    private fun sendMessageToCeo() {
        val input = panelInput ?: return
        val text = input.text?.toString()?.trim().orEmpty()
        if (text.isEmpty()) return
        val base = currentSnapshot.endpoint.trim().trimEnd('/').ifEmpty {
            EndpointStore.loadActive(this) ?: run {
                Toast.makeText(this, "请先在主页连接节点", Toast.LENGTH_SHORT).show()
                return
            }
        }
        val token = currentSnapshot.authToken
        panelSendBtn?.isEnabled = false
        input.isEnabled = false
        thread(name = "ha-orb-send") {
            var ok = false
            var errMsg = ""
            val conn = runCatching {
                openAuthedConnection("$base/api/chat", "POST", token).apply {
                    doOutput = true
                    setRequestProperty("Content-Type", "application/json; charset=utf-8")
                }
            }.getOrNull()
            if (conn != null) {
                try {
                    val payload = JSONObject()
                        .put("input", text)
                        .put("agentKey", "global:ceo")
                        .put("mode", "queue")
                        .toString()
                    conn.outputStream.use { it.write(payload.toByteArray(Charsets.UTF_8)) }
                    ok = conn.responseCode in 200..299
                    if (!ok) errMsg = "HTTP ${conn.responseCode}"
                } catch (e: Exception) {
                    errMsg = e.message ?: "网络异常"
                } finally {
                    conn.disconnect()
                }
            } else {
                errMsg = "无法连接节点"
            }
            mainHandler.post {
                if (destroyed.get()) return@post
                panelSendBtn?.isEnabled = true
                panelInput?.isEnabled = true
                if (ok) {
                    panelInput?.setText("")
                    fetchChatHistoryAsync()
                    pollDaemonStatusAsync()
                } else {
                    Toast.makeText(this, "发送失败：$errMsg", Toast.LENGTH_SHORT).show()
                }
            }
        }
    }
}
