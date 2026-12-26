package ai.humanagent.remote

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.BitmapFactory
import android.graphics.Color
import android.graphics.PixelFormat
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.util.Base64
import android.util.TypedValue
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread
import kotlin.math.abs

/**
 * Compact floating VirtualDisplay thumbnail preview with instant Pause/Takeover toggle.
 * Polls `127.0.0.1:10087/vscreen/observe` using the local loopback token.
 */
object VScreenPreviewOverlay {
    private const val POLL_INTERVAL_MS = 1200L
    private const val ANDROID_BRIDGE_TAKEOVER_URL = "http://127.0.0.1:10088/vscreen/takeover"
    private const val ANDROID_BRIDGE_TOKEN_HEADER = "X-HA-Android-Bridge-Token"

    @Volatile
    var isShowing: Boolean = false
        private set

    private val mainHandler = Handler(Looper.getMainLooper())
    private val active = AtomicBoolean(false)
    private var rootView: LinearLayout? = null
    private var titleText: TextView? = null
    private var previewImage: ImageView? = null
    private var statusText: TextView? = null
    private var takeoverBtn: TextView? = null
    private var windowManager: WindowManager? = null
    private var appContext: Context? = null

    private val pollRunnable = object : Runnable {
        override fun run() {
            if (!active.get()) return
            val ctx = appContext ?: return
            thread(name = "ha-vscreen-preview", isDaemon = true) {
                fetchFrameAsync(ctx)
            }
            mainHandler.postDelayed(this, POLL_INTERVAL_MS)
        }
    }

    fun toggle(context: Context): Boolean {
        return if (isShowing) {
            hide()
            false
        } else {
            show(context)
        }
    }

    @SuppressLint("ClickableViewAccessibility")
    fun show(context: Context): Boolean {
        val ctx = context.applicationContext
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M && !Settings.canDrawOverlays(ctx)) {
            return false
        }
        if (isShowing) return true

        appContext = ctx
        windowManager = ctx.getSystemService(WindowManager::class.java)
        val wm = windowManager ?: return false

        fun dp(v: Int): Int = TypedValue.applyDimension(
            TypedValue.COMPLEX_UNIT_DIP,
            v.toFloat(),
            ctx.resources.displayMetrics,
        ).toInt()

        val card = LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL
            background = GradientDrawable().apply {
                cornerRadius = dp(12).toFloat()
                setColor(Color.parseColor("#E6141418"))
                setStroke(dp(1), Color.parseColor("#3F3F46"))
            }
            setPadding(dp(8), dp(6), dp(8), dp(6))
            elevation = dp(10).toFloat()
        }

        val header = LinearLayout(ctx).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        val title = TextView(ctx).apply {
            text = "虚拟副屏"
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
            typeface = Typeface.DEFAULT_BOLD
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        }
        val closeBtn = TextView(ctx).apply {
            text = "×"
            gravity = Gravity.CENTER
            setTextColor(Color.parseColor("#D4D4D8"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 16f)
            minWidth = dp(36)
            minHeight = dp(36)
            layoutParams = LinearLayout.LayoutParams(dp(36), dp(36))
            setOnClickListener { hide() }
        }
        header.addView(title)
        header.addView(closeBtn)

        val img = ImageView(ctx).apply {
            scaleType = ImageView.ScaleType.FIT_CENTER
            setBackgroundColor(Color.parseColor("#09090B"))
            layoutParams = LinearLayout.LayoutParams(dp(140), dp(220)).apply {
                topMargin = dp(4)
                bottomMargin = dp(4)
            }
        }

        val status = TextView(ctx).apply {
            text = "等待画面…"
            setTextColor(Color.parseColor("#A1A1AA"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 10f)
            maxLines = 1
        }

        val controls = LinearLayout(ctx).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, dp(4), 0, 0)
        }
        val takeover = TextView(ctx).apply {
            gravity = Gravity.CENTER
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
            typeface = Typeface.DEFAULT_BOLD
            minHeight = dp(36)
            setPadding(dp(8), dp(6), dp(8), dp(6))
            layoutParams = LinearLayout.LayoutParams(0, dp(36), 1f)
            setOnClickListener {
                val nextState = !VScreenService.isUserTakeoverActive
                VScreenService.isUserTakeoverActive = nextState
                updateTakeoverButtonUi()
                broadcastTakeoverAsync(ctx, nextState)
            }
        }
        controls.addView(takeover)

        card.addView(header)
        card.addView(img)
        card.addView(status)
        card.addView(controls)

        val layoutType = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY
        } else {
            @Suppress("DEPRECATION")
            WindowManager.LayoutParams.TYPE_PHONE
        }
        val params = WindowManager.LayoutParams(
            dp(156),
            ViewGroup.LayoutParams.WRAP_CONTENT,
            layoutType,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
            PixelFormat.TRANSLUCENT,
        ).apply {
            gravity = Gravity.TOP or Gravity.START
            x = dp(12)
            y = dp(96)
        }

        var downX = 0f
        var downY = 0f
        var startX = 0
        var startY = 0
        var moved = false
        header.setOnTouchListener { _, ev ->
            when (ev.action) {
                MotionEvent.ACTION_DOWN -> {
                    downX = ev.rawX
                    downY = ev.rawY
                    startX = params.x
                    startY = params.y
                    moved = false
                    true
                }
                MotionEvent.ACTION_MOVE -> {
                    val dx = (ev.rawX - downX).toInt()
                    val dy = (ev.rawY - downY).toInt()
                    if (!moved && (abs(dx) > dp(4) || abs(dy) > dp(4))) moved = true
                    if (moved) {
                        params.x = (startX + dx).coerceAtLeast(0)
                        params.y = (startY + dy).coerceAtLeast(dp(24))
                        runCatching { wm.updateViewLayout(card, params) }
                    }
                    true
                }
                else -> false
            }
        }

        mainHandler.post {
            rootView = card
            titleText = title
            previewImage = img
            statusText = status
            takeoverBtn = takeover
            updateTakeoverButtonUi()
            val added = runCatching { wm.addView(card, params) }.isSuccess
            if (added) {
                isShowing = true
                active.set(true)
                mainHandler.post(pollRunnable)
            }
        }
        return true
    }

    fun hide() {
        active.set(false)
        isShowing = false
        mainHandler.removeCallbacks(pollRunnable)
        mainHandler.post {
            rootView?.let { v -> runCatching { windowManager?.removeView(v) } }
            rootView = null
            titleText = null
            previewImage = null
            statusText = null
            takeoverBtn = null
        }
    }

    private fun updateTakeoverButtonUi() {
        val btn = takeoverBtn ?: return
        val ctx = appContext ?: btn.context
        val radiusPx = TypedValue.applyDimension(
            TypedValue.COMPLEX_UNIT_DIP,
            12f,
            ctx.resources.displayMetrics,
        )
        val paused = VScreenService.isUserTakeoverActive
        btn.text = if (paused) "恢复 AI 托管" else "暂停 / 接管"
        btn.setTextColor(if (paused) Color.BLACK else Color.WHITE)
        btn.background = GradientDrawable().apply {
            cornerRadius = radiusPx
            setColor(Color.parseColor(if (paused) "#FACC15" else "#3F6F95"))
        }
    }

    private fun broadcastTakeoverAsync(context: Context, active: Boolean) {
        thread(name = "ha-vscreen-takeover", isDaemon = true) {
            // 1. Notify VScreenServer (127.0.0.1:10087)
            runCatching {
                VScreenPrivilegeManager.postTakeover(context, active)
            }
            // 2. Notify AndroidLocalBridgeServer (127.0.0.1:10088)
            runCatching {
                val tokenFile = File(context.filesDir, "humanagent/android-bridge-token")
                val token = if (tokenFile.exists()) tokenFile.readText(Charsets.UTF_8).trim() else ""
                val conn = (URL(ANDROID_BRIDGE_TAKEOVER_URL).openConnection() as HttpURLConnection).apply {
                    requestMethod = "POST"
                    doOutput = true
                    connectTimeout = 2000
                    readTimeout = 2000
                    useCaches = false
                    setRequestProperty("Content-Type", "application/json; charset=utf-8")
                    if (token.isNotEmpty()) {
                        setRequestProperty(ANDROID_BRIDGE_TOKEN_HEADER, token)
                    }
                }
                val payload = JSONObject().put("active", active).toString().toByteArray(Charsets.UTF_8)
                conn.outputStream.use { it.write(payload) }
                conn.responseCode
                conn.disconnect()
            }
        }
    }

    private fun fetchFrameAsync(context: Context) {
        val health = VScreenPrivilegeManager.queryServerHealth()
        if (health == null || health.displays.isEmpty()) {
            mainHandler.post {
                titleText?.text = "虚拟副屏"
                statusText?.text = if (health == null) "服务未运行" else "暂无副屏实例"
                previewImage?.setImageDrawable(null)
            }
            return
        }
        val first = health.displays.first()
        val req = JSONObject()
            .put("displayId", first.displayId)
            .put("includeTree", false)
            .put("includeScreenshot", true)
            .put("maxWidth", 320)
            .put("quality", 60)
        val obs = VScreenPrivilegeManager.postLoopback(context, "/vscreen/observe", req, timeoutMs = 4000)
        val b64 = obs?.optString("screenshotJpegBase64", "").orEmpty()
        val pkg = obs?.optString("packageName", first.packageName).orEmpty()
        val bmp = if (b64.isNotEmpty()) {
            runCatching {
                val bytes = Base64.decode(b64, Base64.DEFAULT)
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
            }.getOrNull()
        } else {
            null
        }
        mainHandler.post {
            if (!active.get()) return@post
            titleText?.text = "副屏 #${first.displayId}"
            statusText?.text = when {
                VScreenService.isUserTakeoverActive -> "已暂停（人工接管中）"
                pkg.isNotBlank() -> pkg
                else -> "${first.width}×${first.height}"
            }
            if (bmp != null) {
                previewImage?.setImageBitmap(bmp)
                previewImage?.visibility = View.VISIBLE
            }
            updateTakeoverButtonUi()
        }
    }
}
