package ai.humanagent.remote

import android.content.Intent
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Bundle
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import kotlin.concurrent.thread

/**
 * Clean-room MIT dedicated Shizuku / AXManager setup & one-tap non-root permission grant page.
 */
class ShizukuPermissionActivity : AppCompatActivity() {
    private lateinit var contentCol: LinearLayout
    private lateinit var statusLine: TextView
    private var autoGrantAfterPermission = false

    private val stateListener: () -> Unit = {
        runOnUiThread {
            if (!isFinishing && !isDestroyed) refreshUi()
        }
    }

    private val permListener: (Boolean) -> Unit = { granted ->
        runOnUiThread {
            if (isFinishing || isDestroyed) return@runOnUiThread
            if (granted && autoGrantAfterPermission) {
                autoGrantAfterPermission = false
                runOneTapGrant()
            } else {
                autoGrantAfterPermission = false
                android.widget.Toast.makeText(
                    this,
                    if (granted) "Shizuku 授权成功" else "Shizuku 授权被拒绝",
                    android.widget.Toast.LENGTH_SHORT,
                ).show()
                refreshUi()
            }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        ShizukuPrivilegeBridge.init()

        WindowCompat.setDecorFitsSystemWindows(window, false)
        @Suppress("DEPRECATION")
        window.statusBarColor = Color.parseColor("#0D0F11")
        @Suppress("DEPRECATION")
        window.navigationBarColor = Color.parseColor("#0D0F11")
        WindowInsetsControllerCompat(window, window.decorView).apply {
            isAppearanceLightStatusBars = false
            isAppearanceLightNavigationBars = false
        }

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#0D0F11"))
            layoutParams = ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
        }

        ViewCompat.setOnApplyWindowInsetsListener(root) { v, windowInsets ->
            val sysBars = windowInsets.getInsets(WindowInsetsCompat.Type.systemBars())
            val cutout = windowInsets.getInsets(WindowInsetsCompat.Type.displayCutout())
            v.setPadding(
                maxOf(sysBars.left, cutout.left) + dp(18),
                maxOf(sysBars.top, cutout.top) + dp(12),
                maxOf(sysBars.right, cutout.right) + dp(18),
                maxOf(sysBars.bottom, cutout.bottom) + dp(16),
            )
            WindowInsetsCompat.CONSUMED
        }

        val headerRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = dp(10) }
        }
        val backBtn = Button(this).apply {
            text = "‹ 返回"
            isAllCaps = false
            textSize = 14f
            setTextColor(Color.parseColor("#E5E7EB"))
            background = roundedBg("#18181B", 10)
            setPadding(dp(14), 0, dp(14), 0)
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                dp(44),
            ).apply { marginEnd = dp(12) }
            setOnClickListener { finish() }
        }
        val title = TextView(this).apply {
            text = "Shizuku 提权与无障碍"
            setTextColor(Color.WHITE)
            textSize = 20f
            typeface = Typeface.DEFAULT_BOLD
        }
        headerRow.addView(backBtn)
        headerRow.addView(title)

        val subtitle = TextView(this).apply {
            text = "无需 Root，通过 Shizuku / AXManager 一键授予全部核心权限、解锁无障碍与后台虚拟屏。"
            setTextColor(Color.parseColor("#A1A1AA"))
            textSize = 12.5f
            setPadding(0, 0, 0, dp(8))
        }
        statusLine = TextView(this).apply {
            textSize = 13f
            typeface = Typeface.DEFAULT_BOLD
            setPadding(0, 0, 0, dp(12))
        }

        val scroll = ScrollView(this).apply {
            clipToPadding = false
            setPadding(0, 0, 0, dp(16))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                0,
                1f,
            )
        }
        contentCol = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
        }
        scroll.addView(contentCol)

        root.addView(headerRow)
        root.addView(subtitle)
        root.addView(statusLine)
        root.addView(scroll)
        setContentView(root)
        ViewCompat.requestApplyInsets(root)
        refreshUi()
    }

    override fun onStart() {
        super.onStart()
        ShizukuPrivilegeBridge.addStateListener(stateListener)
        ShizukuPrivilegeBridge.addPermissionResultListener(permListener)
    }

    override fun onStop() {
        ShizukuPrivilegeBridge.removeStateListener(stateListener)
        ShizukuPrivilegeBridge.removePermissionResultListener(permListener)
        super.onStop()
    }

    override fun onResume() {
        super.onResume()
        refreshUi()
    }

    private fun runOneTapGrant() {
        android.widget.Toast.makeText(this, "正在通过 Shizuku 一键授予全部权限...", android.widget.Toast.LENGTH_SHORT).show()
        thread(name = "ha-shizuku-grant-all", isDaemon = true) {
            val res = ShizukuPrivilegeBridge.grantAllPermissionsViaShizuku(this@ShizukuPermissionActivity)
            runOnUiThread {
                if (isFinishing || isDestroyed) return@runOnUiThread
                val msg = if (res.ok) {
                    res.stdout.ifBlank { "已通过 Shizuku 授予全部权限（含存储/无障碍/通知/悬浮窗）" }
                } else {
                    res.stderr.ifBlank { res.stdout }
                }
                android.widget.Toast.makeText(this@ShizukuPermissionActivity, msg, android.widget.Toast.LENGTH_LONG).show()
                refreshUi()
            }
        }
    }

    private fun refreshUi() {
        val mgrPkg = ShizukuPrivilegeBridge.installedManagerPackage(this)
        val mgrLabel = ShizukuPrivilegeBridge.managerDisplayName(mgrPkg)
        val installed = mgrPkg != null
        val binderAlive = ShizukuPrivilegeBridge.isBinderAlive()
        val granted = ShizukuPrivilegeBridge.isPermissionGranted()
        val ready = binderAlive && granted
        val serverUid = ShizukuPrivilegeBridge.getServerUid()
        val serverVer = ShizukuPrivilegeBridge.getServerVersion()

        statusLine.text = when {
            ready -> "Shizuku 已就绪 · 服务 UID $serverUid · v$serverVer"
            binderAlive -> "Shizuku 服务运行中（UID $serverUid）· 待授权给 HumanAgent"
            installed -> "$mgrLabel 已安装 · 服务尚未启动"
            else -> "未检测到 Shizuku 或 AXManager"
        }
        statusLine.setTextColor(
            Color.parseColor(
                when {
                    ready -> "#34D399"
                    binderAlive -> "#FBBF24"
                    else -> "#F87171"
                },
            ),
        )

        contentCol.removeAllViews()

        // 3-step live checklist card
        contentCol.addView(
            stepCard(
                step = "1. 管理器安装状态",
                detail = if (installed) "已安装 $mgrLabel（$mgrPkg）" else "请先安装 Shizuku 或 AXManager",
                ok = installed,
                actionLabel = if (installed) "打开 $mgrLabel" else null,
                onClick = { ShizukuPrivilegeBridge.openShizukuManager(this) },
            ),
        )
        contentCol.addView(
            stepCard(
                step = "2. Shizuku 服务状态",
                detail = if (binderAlive) {
                    "Binder 已连接 · UID $serverUid · API v$serverVer"
                } else {
                    "请在 $mgrLabel 中通过无线 ADB 或启动脚本开启服务"
                },
                ok = binderAlive,
                actionLabel = if (!binderAlive && installed) "打开启动" else "刷新检测",
                onClick = {
                    if (!binderAlive && installed) {
                        ShizukuPrivilegeBridge.openShizukuManager(this)
                    } else {
                        refreshUi()
                    }
                },
            ),
        )
        contentCol.addView(
            stepCard(
                step = "3. 应用授权状态",
                detail = if (granted) "已授权 HumanAgent 调用 Shizuku" else "点击下方按钮弹出系统级 Shizuku 授权框",
                ok = granted,
                actionLabel = if (!granted && binderAlive) "一键授权" else null,
                onClick = {
                    autoGrantAfterPermission = false
                    ShizukuPrivilegeBridge.requestPermission()
                },
            ),
        )

        // Primary CTA
        val primaryBtn = Button(this).apply {
            isAllCaps = false
            textSize = 14f
            typeface = Typeface.DEFAULT_BOLD
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                dp(46),
            ).apply { topMargin = dp(8); bottomMargin = dp(12) }
            when {
                ready -> {
                    text = "⚡ Shizuku 一键授予全部权限（无需 Root）"
                    setTextColor(Color.parseColor("#0D0F11"))
                    background = roundedBg("#34D399", 12)
                    setOnClickListener { runOneTapGrant() }
                }
                binderAlive -> {
                    text = "一键申请 Shizuku 并自动授予全部权限"
                    setTextColor(Color.parseColor("#0D0F11"))
                    background = roundedBg("#FBBF24", 12)
                    setOnClickListener {
                        autoGrantAfterPermission = true
                        ShizukuPrivilegeBridge.requestPermission()
                    }
                }
                installed -> {
                    text = "打开 $mgrLabel 启动服务"
                    setTextColor(Color.WHITE)
                    background = roundedBg("#27272A", 12)
                    setOnClickListener { ShizukuPrivilegeBridge.openShizukuManager(this@ShizukuPermissionActivity) }
                }
                else -> {
                    text = "前往系统权限向导"
                    setTextColor(Color.WHITE)
                    background = roundedBg("#27272A", 12)
                    setOnClickListener {
                        startActivity(Intent(this@ShizukuPermissionActivity, PermissionSetupActivity::class.java))
                    }
                }
            }
        }
        contentCol.addView(primaryBtn)

        // Diagnostic & repair section
        val diagLabel = TextView(this).apply {
            text = "诊断与修复"
            setTextColor(Color.parseColor("#9CA3AF"))
            textSize = 12f
            setPadding(dp(2), dp(6), 0, dp(8))
        }
        contentCol.addView(diagLabel)

        contentCol.addView(
            actionRowButton("测试 Shizuku (id)") {
                thread(name = "ha-shizuku-id", isDaemon = true) {
                    val res = ShizukuPrivilegeBridge.execCommand("id")
                    runOnUiThread {
                        val msg = if (res.ok) "Shizuku 正常: ${res.stdout.trim()}" else "测试失败: ${res.stderr}"
                        android.widget.Toast.makeText(this@ShizukuPermissionActivity, msg, android.widget.Toast.LENGTH_LONG).show()
                    }
                }
            },
        )
        contentCol.addView(
            actionRowButton("Shizuku 修复无障碍（含解除受限设置）") {
                thread(name = "ha-shizuku-repair-a11y", isDaemon = true) {
                    ShizukuPrivilegeBridge.clearRestrictedSettingsViaShizuku(this@ShizukuPermissionActivity)
                    val res = ShizukuPrivilegeBridge.repairAccessibilityViaShizuku(this@ShizukuPermissionActivity)
                    runOnUiThread {
                        val msg = if (res.ok) "已通过 Shizuku 修复并启用无障碍" else "修复失败: ${res.stderr}"
                        android.widget.Toast.makeText(this@ShizukuPermissionActivity, msg, android.widget.Toast.LENGTH_LONG).show()
                    }
                }
            },
        )
        contentCol.addView(
            actionRowButton("启动 Shizuku 后台虚拟屏") {
                thread(name = "ha-shizuku-vscreen", isDaemon = true) {
                    val res = ShizukuPrivilegeBridge.startVScreenViaShizuku(this@ShizukuPermissionActivity)
                    runOnUiThread {
                        val msg = if (res.ok) "已触发后台虚拟屏启动" else "启动失败: ${res.stderr}"
                        android.widget.Toast.makeText(this@ShizukuPermissionActivity, msg, android.widget.Toast.LENGTH_LONG).show()
                    }
                }
            },
        )
    }

    private fun stepCard(
        step: String,
        detail: String,
        ok: Boolean,
        actionLabel: String?,
        onClick: () -> Unit,
    ): View {
        val card = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = roundedBg("#141416", 12)
            setPadding(dp(14), dp(12), dp(14), dp(12))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = dp(10) }
        }
        val col = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginEnd = dp(10)
            }
        }
        col.addView(
            TextView(this).apply {
                text = step
                setTextColor(Color.WHITE)
                textSize = 14f
                typeface = Typeface.DEFAULT_BOLD
            },
        )
        col.addView(
            TextView(this).apply {
                text = detail
                setTextColor(Color.parseColor("#9CA3AF"))
                textSize = 12f
                setPadding(0, dp(3), 0, 0)
            },
        )
        col.addView(
            TextView(this).apply {
                text = if (ok) "已就绪" else "待完成"
                textSize = 11f
                setTextColor(Color.parseColor(if (ok) "#34D399" else "#FBBF24"))
                setPadding(0, dp(2), 0, 0)
            },
        )
        card.addView(col)
        if (!actionLabel.isNullOrBlank()) {
            card.addView(
                Button(this).apply {
                    text = actionLabel
                    isAllCaps = false
                    textSize = 12f
                    setTextColor(Color.parseColor("#0D0F11"))
                    background = roundedBg("#E5E7EB", 8)
                    setPadding(dp(12), 0, dp(12), 0)
                    layoutParams = LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.WRAP_CONTENT,
                        dp(44),
                    )
                    setOnClickListener { onClick() }
                },
            )
        }
        return card
    }

    private fun actionRowButton(label: String, onClick: () -> Unit): Button {
        return Button(this).apply {
            text = label
            isAllCaps = false
            textSize = 13f
            setTextColor(Color.parseColor("#E5E7EB"))
            background = roundedBg("#1E2228", 10)
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                dp(44),
            ).apply { bottomMargin = dp(8) }
            setOnClickListener { onClick() }
        }
    }

    private fun roundedBg(hex: String, radiusDp: Int): GradientDrawable {
        return GradientDrawable().apply {
            setColor(Color.parseColor(hex))
            cornerRadius = dp(radiusDp).toFloat()
        }
    }

    private fun dp(value: Int): Int {
        return (value * resources.displayMetrics.density).toInt()
    }
}
