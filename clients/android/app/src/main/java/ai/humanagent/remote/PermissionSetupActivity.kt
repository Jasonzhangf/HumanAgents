package ai.humanagent.remote

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat

enum class PermissionStep(val key: String, val requiredCore: Boolean) {
    NOTIFICATIONS("notifications", true),
    STORAGE("storage", true),
    OVERLAY("overlay", true),
    INSTALL_PACKAGES("install_packages", true),
    BATTERY_OPTIMIZATION("battery_optimization", true),
    ACCESSIBILITY("accessibility", false),
}

/**
 * Pure JVM-testable sequential queue controller preventing infinite permission loops.
 */
class SequentialPermissionQueue(
    private val steps: List<PermissionStep> = listOf(
        PermissionStep.NOTIFICATIONS,
        PermissionStep.STORAGE,
        PermissionStep.OVERLAY,
        PermissionStep.INSTALL_PACKAGES,
        PermissionStep.BATTERY_OPTIMIZATION,
        PermissionStep.ACCESSIBILITY,
    ),
) {
    private val promptedKeys = LinkedHashSet<String>()
    var active: Boolean = false
        private set

    fun start(): Unit {
        promptedKeys.clear()
        active = true
    }

    fun stop() {
        active = false
    }

    fun nextToPrompt(isGranted: (PermissionStep) -> Boolean): PermissionStep? {
        if (!active) return null
        for (step in steps) {
            if (isGranted(step)) continue
            if (promptedKeys.contains(step.key)) continue
            promptedKeys.add(step.key)
            return step
        }
        active = false
        return null
    }
}

class PermissionSetupActivity : AppCompatActivity() {
    companion object {
        const val EXTRA_FORCE_SHOW = "force_show"
        private const val PREFS_NAME = "humanagent_remote_prefs"
        private const val KEY_ONBOARDING_DONE = "permission_onboarding_done"

        fun isOnboardingDone(context: Context): Boolean {
            return context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                .getBoolean(KEY_ONBOARDING_DONE, false)
        }

        fun markOnboardingDone(context: Context) {
            context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .putBoolean(KEY_ONBOARDING_DONE, true)
                .apply()
        }

        fun hasAllCorePermissions(context: Context): Boolean {
            return isNotificationsGranted(context) &&
                isStorageGranted() &&
                isOverlayGranted(context) &&
                isInstallPackagesGranted(context) &&
                isBatteryOptimizationIgnored(context)
        }

        fun isNotificationsGranted(context: Context): Boolean {
            return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                ContextCompat.checkSelfPermission(
                    context,
                    Manifest.permission.POST_NOTIFICATIONS,
                ) == PackageManager.PERMISSION_GRANTED
            } else {
                true
            }
        }

        fun isStorageGranted(): Boolean = StoragePermissionManager.hasAllFilesAccess()

        fun isOverlayGranted(context: Context): Boolean = Settings.canDrawOverlays(context)

        fun isInstallPackagesGranted(context: Context): Boolean {
            return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                runCatching { context.packageManager.canRequestPackageInstalls() }.getOrDefault(false)
            } else {
                true
            }
        }

        fun isBatteryOptimizationIgnored(context: Context): Boolean {
            return runCatching {
                val pm = context.getSystemService(PowerManager::class.java) ?: return@runCatching true
                pm.isIgnoringBatteryOptimizations(context.packageName)
            }.getOrDefault(true)
        }

        fun shouldLaunchOnStartup(context: Context): Boolean {
            return !isOnboardingDone(context) && !hasAllCorePermissions(context)
        }
    }

    private val queue = SequentialPermissionQueue()
    private lateinit var listContainer: LinearLayout
    private lateinit var summaryText: TextView
    private lateinit var primaryBtn: Button
    private var waitingForSettingsReturn = false
    private var autoGrantAfterShizuku = false

    private val shizukuStateListener: () -> Unit = {
        runOnUiThread {
            if (!isFinishing && !isDestroyed) refreshUi()
        }
    }

    private val shizukuPermListener: (Boolean) -> Unit = { granted ->
        runOnUiThread {
            if (isFinishing || isDestroyed) return@runOnUiThread
            if (granted && autoGrantAfterShizuku) {
                autoGrantAfterShizuku = false
                runShizukuOneTapGrant()
            } else {
                autoGrantAfterShizuku = false
                android.widget.Toast.makeText(
                    this,
                    if (granted) "Shizuku 授权成功" else "Shizuku 授权被拒绝",
                    android.widget.Toast.LENGTH_SHORT,
                ).show()
                refreshUi()
            }
        }
    }

    override fun onStart() {
        super.onStart()
        ShizukuPrivilegeBridge.addStateListener(shizukuStateListener)
        ShizukuPrivilegeBridge.addPermissionResultListener(shizukuPermListener)
    }

    override fun onStop() {
        ShizukuPrivilegeBridge.removeStateListener(shizukuStateListener)
        ShizukuPrivilegeBridge.removePermissionResultListener(shizukuPermListener)
        super.onStop()
    }

    private fun runShizukuOneTapGrant() {
        android.widget.Toast.makeText(
            this,
            "正在通过 Shizuku 一键授予全部权限...",
            android.widget.Toast.LENGTH_SHORT,
        ).show()
        kotlin.concurrent.thread(name = "ha-shizuku-grant-setup", isDaemon = true) {
            val res = ShizukuPrivilegeBridge.grantAllPermissionsViaShizuku(this@PermissionSetupActivity)
            runOnUiThread {
                if (isFinishing || isDestroyed) return@runOnUiThread
                android.widget.Toast.makeText(
                    this@PermissionSetupActivity,
                    if (res.ok) "已通过 Shizuku 授予全部权限（含存储/无障碍/通知/悬浮窗）" else "授权失败：${res.stderr.ifBlank { res.stdout }}",
                    android.widget.Toast.LENGTH_LONG,
                ).show()
                refreshUi()
            }
        }
    }

    private val notifLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) {
        refreshUi()
        if (queue.active) {
            advanceQueue()
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        ShizukuPrivilegeBridge.init()

        WindowCompat.setDecorFitsSystemWindows(window, false)
        @Suppress("DEPRECATION")
        window.statusBarColor = Color.parseColor("#000000")
        @Suppress("DEPRECATION")
        window.navigationBarColor = Color.parseColor("#000000")
        WindowInsetsControllerCompat(window, window.decorView).apply {
            isAppearanceLightStatusBars = false
            isAppearanceLightNavigationBars = false
        }

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#000000"))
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
                maxOf(sysBars.top, cutout.top) + dp(16),
                maxOf(sysBars.right, cutout.right) + dp(18),
                maxOf(sysBars.bottom, cutout.bottom) + dp(16),
            )
            WindowInsetsCompat.CONSUMED
        }

        val model = DeviceNetworkInfo.deviceModel()
        val localIps = DeviceNetworkInfo.detectLocalIps()
        val ipLine = buildString {
            append("本机节点：$model")
            localIps.lanIp?.let { append(" · LAN $it") }
            localIps.tailscaleIp?.let { append(" · Tailscale $it") }
        }

        val header = TextView(this).apply {
            text = "权限向导"
            setTextColor(Color.WHITE)
            textSize = 24f
            typeface = Typeface.DEFAULT_BOLD
        }
        val subtitle = TextView(this).apply {
            text = "一次性完成授权，让本机内核、手机文件访问、悬浮球与 OTA 更新开箱可用。\n$ipLine"
            setTextColor(Color.parseColor("#A1A1AA"))
            textSize = 13f
            setPadding(0, dp(6), 0, dp(12))
        }
        summaryText = TextView(this).apply {
            setTextColor(Color.parseColor("#34D399"))
            textSize = 13f
            typeface = Typeface.DEFAULT_BOLD
            setPadding(0, 0, 0, dp(10))
        }

        val scroll = ScrollView(this).apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                0,
                1f,
            )
        }
        listContainer = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
        }
        scroll.addView(listContainer)

        primaryBtn = Button(this).apply {
            text = "一键依次申请全部权限"
            setTextColor(Color.parseColor("#000000"))
            textSize = 15f
            typeface = Typeface.DEFAULT_BOLD
            isAllCaps = false
            background = roundedBg("#FFFFFF", 12)
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                dp(48),
            ).apply { topMargin = dp(12) }
            setOnClickListener {
                queue.start()
                advanceQueue()
            }
        }

        val enterBtn = Button(this).apply {
            text = "进入 HumanAgent"
            setTextColor(Color.WHITE)
            textSize = 14f
            isAllCaps = false
            background = roundedBg("#1F2937", 12)
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                dp(44),
            ).apply { topMargin = dp(10) }
            setOnClickListener {
                queue.stop()
                markOnboardingDone(this@PermissionSetupActivity)
                finish()
            }
        }

        root.addView(header)
        root.addView(subtitle)
        root.addView(summaryText)
        root.addView(scroll)
        root.addView(primaryBtn)
        root.addView(enterBtn)
        setContentView(root)
        ViewCompat.requestApplyInsets(root)
        refreshUi()
    }

    override fun onResume() {
        super.onResume()
        refreshUi()
        if (waitingForSettingsReturn && queue.active) {
            waitingForSettingsReturn = false
            advanceQueue()
        }
    }

    private fun isStepGranted(step: PermissionStep): Boolean {
        return when (step) {
            PermissionStep.NOTIFICATIONS -> isNotificationsGranted(this)
            PermissionStep.STORAGE -> isStorageGranted()
            PermissionStep.OVERLAY -> isOverlayGranted(this)
            PermissionStep.INSTALL_PACKAGES -> isInstallPackagesGranted(this)
            PermissionStep.BATTERY_OPTIMIZATION -> isBatteryOptimizationIgnored(this)
            PermissionStep.ACCESSIBILITY -> VScreenPrivilegeManager.isAccessibilityEnabled(this)
        }
    }

    private fun advanceQueue() {
        val next = queue.nextToPrompt(::isStepGranted)
        if (next == null) {
            refreshUi()
            return
        }
        launchPermissionStep(next)
    }

    @SuppressLint("BatteryLife")
    private fun launchPermissionStep(step: PermissionStep) {
        when (step) {
            PermissionStep.NOTIFICATIONS -> {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    notifLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
                } else {
                    advanceQueue()
                }
            }
            PermissionStep.STORAGE -> {
                waitingForSettingsReturn = true
                runCatching {
                    startActivity(StoragePermissionManager.buildManageAllFilesIntent(this))
                }.onFailure {
                    waitingForSettingsReturn = false
                    if (queue.active) advanceQueue()
                }
            }
            PermissionStep.OVERLAY -> {
                waitingForSettingsReturn = true
                val intent = Intent(
                    Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
                    Uri.parse("package:$packageName"),
                )
                runCatching {
                    startActivity(intent)
                }.onFailure {
                    waitingForSettingsReturn = false
                    if (queue.active) advanceQueue()
                }
            }
            PermissionStep.INSTALL_PACKAGES -> {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    waitingForSettingsReturn = true
                    val intent = Intent(
                        Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:$packageName"),
                    )
                    runCatching {
                        startActivity(intent)
                    }.onFailure {
                        waitingForSettingsReturn = false
                        if (queue.active) advanceQueue()
                    }
                } else {
                    advanceQueue()
                }
            }
            PermissionStep.BATTERY_OPTIMIZATION -> {
                waitingForSettingsReturn = true
                val intent = Intent(
                    Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
                    Uri.parse("package:$packageName"),
                )
                runCatching {
                    startActivity(intent)
                }.onFailure {
                    runCatching {
                        startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
                    }.onFailure {
                        waitingForSettingsReturn = false
                        if (queue.active) advanceQueue()
                    }
                }
            }
            PermissionStep.ACCESSIBILITY -> {
                waitingForSettingsReturn = true
                runCatching {
                    startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
                }.onFailure {
                    waitingForSettingsReturn = false
                }
            }
        }
    }

    private fun refreshUi() {
        val coreSteps = listOf(
            PermissionStep.NOTIFICATIONS,
            PermissionStep.STORAGE,
            PermissionStep.OVERLAY,
            PermissionStep.INSTALL_PACKAGES,
            PermissionStep.BATTERY_OPTIMIZATION,
        )
        val allSteps = listOf(
            PermissionStep.NOTIFICATIONS,
            PermissionStep.STORAGE,
            PermissionStep.OVERLAY,
            PermissionStep.INSTALL_PACKAGES,
            PermissionStep.BATTERY_OPTIMIZATION,
            PermissionStep.ACCESSIBILITY,
        )
        val grantedAll = allSteps.count(::isStepGranted)
        val grantedCore = coreSteps.count(::isStepGranted)
        summaryText.text = if (grantedAll == allSteps.size) {
            "全部权限已就绪 ($grantedAll/${allSteps.size})"
        } else {
            "核心权限：$grantedCore/${coreSteps.size} · 总进度：$grantedAll/${allSteps.size}"
        }
        summaryText.setTextColor(
            Color.parseColor(if (grantedAll == allSteps.size) "#34D399" else "#FBBF24"),
        )
        primaryBtn.text = "一键依次申请全部系统权限"
        primaryBtn.visibility = if (grantedAll == allSteps.size) View.GONE else View.VISIBLE

        val priv = VScreenPrivilegeManager.probePrivileges(this)
        val vscreenHint = buildString {
            append("Root: ")
            append(if (priv.suAvailable) "可用" else "未检测到")
            append(" · Shizuku: ")
            append(if (priv.shizukuBinderReady) "已就绪" else if (priv.shizukuInstalled) "已安装" else "未安装")
            append(" · 无障碍: ")
            append(if (priv.accessibilityEnabled) "已开启" else "未开启")
        }

        val items = listOf(
            Triple(PermissionStep.NOTIFICATIONS, "通知权限", "接收任务完成、审批与后台服务状态提醒"),
            Triple(PermissionStep.STORAGE, "所有文件访问", "打通 /storage/emulated/0（默认只读，白名单可写）"),
            Triple(PermissionStep.OVERLAY, "全局悬浮窗", "显示 CEO 全局悬浮球与后台虚拟屏实时预览"),
            Triple(PermissionStep.INSTALL_PACKAGES, "允许安装未知应用", "支持内建 v1+v2+v3 签名 OTA 自动升级"),
            Triple(PermissionStep.BATTERY_OPTIMIZATION, "忽略电池优化", "保持本机 Rust 内核与跨机连接稳定常驻"),
            Triple(PermissionStep.ACCESSIBILITY, "后台控屏（可选）", vscreenHint),
        )

        listContainer.removeAllViews()

        // Top Shizuku Quick-Grant Card (recommended non-root mode)
        val shizukuCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = roundedBg("#18181B", 12)
            setPadding(dp(14), dp(12), dp(14), dp(12))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = dp(12) }
        }
        val shizukuInstalled = ShizukuPrivilegeBridge.isInstalled(this)
        val shizukuBinder = ShizukuPrivilegeBridge.isBinderAlive()
        val shizukuGranted = ShizukuPrivilegeBridge.isPermissionGranted()
        val shizukuReady = shizukuBinder && shizukuGranted
        val shizukuMgrLabel = ShizukuPrivilegeBridge.managerDisplayName(
            ShizukuPrivilegeBridge.installedManagerPackage(this),
        )
        val shizukuTitle = TextView(this).apply {
            textSize = 14.5f
            typeface = Typeface.DEFAULT_BOLD
            text = when {
                shizukuReady -> "Shizuku 已就绪（推荐 · 无需 Root）"
                shizukuBinder -> "Shizuku 运行中 · 点击一键授权"
                shizukuInstalled -> "$shizukuMgrLabel 已安装 · 服务未启动"
                else -> "Shizuku 快捷授权（推荐 · 无需 Root）"
            }
            setTextColor(
                Color.parseColor(
                    when {
                        shizukuReady -> "#34D399"
                        shizukuBinder -> "#FBBF24"
                        else -> "#E5E7EB"
                    },
                ),
            )
        }
        val shizukuDesc = TextView(this).apply {
            textSize = 12f
            setTextColor(Color.parseColor("#9CA3AF"))
            setPadding(0, dp(4), 0, dp(8))
            text = when {
                shizukuReady -> "服务 UID ${ShizukuPrivilegeBridge.getServerUid()} · 可一键授予通知、存储、悬浮窗、安装未知应用、电池白名单与无障碍。"
                shizukuBinder -> "点击下方按钮弹出 Shizuku 授权框，允许后将自动授予全部 6 项核心权限。"
                shizukuInstalled -> "请先在 $shizukuMgrLabel 中启动服务，再回来一键授权全部权限。"
                else -> "安装 Shizuku 或 AXManager 后可免 Root 一键授权全部权限；或直接使用下方「一键依次申请全部系统权限」。"
            }
        }
        val shizukuBtnRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
        }
        when {
            shizukuReady -> {
                shizukuBtnRow.addView(
                    Button(this).apply {
                        text = "⚡ Shizuku 一键授予全部权限（无需 Root）"
                        isAllCaps = false
                        textSize = 13f
                        typeface = Typeface.DEFAULT_BOLD
                        setTextColor(Color.parseColor("#0D0F11"))
                        background = roundedBg("#34D399", 10)
                        layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(42))
                        setOnClickListener { runShizukuOneTapGrant() }
                    },
                )
            }
            shizukuBinder -> {
                shizukuBtnRow.addView(
                    Button(this).apply {
                        text = "一键申请 Shizuku 并自动授予全部权限"
                        isAllCaps = false
                        textSize = 12.5f
                        typeface = Typeface.DEFAULT_BOLD
                        setTextColor(Color.parseColor("#0D0F11"))
                        background = roundedBg("#FBBF24", 10)
                        layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(42))
                        setOnClickListener {
                            autoGrantAfterShizuku = true
                            ShizukuPrivilegeBridge.requestPermission()
                        }
                    },
                )
            }
            shizukuInstalled -> {
                shizukuBtnRow.addView(
                    Button(this).apply {
                        text = "打开 $shizukuMgrLabel 启动服务"
                        isAllCaps = false
                        textSize = 12.5f
                        setTextColor(Color.WHITE)
                        background = roundedBg("#27272A", 10)
                        layoutParams = LinearLayout.LayoutParams(0, dp(40), 1f).apply { marginEnd = dp(8) }
                        setOnClickListener { ShizukuPrivilegeBridge.openShizukuManager(this@PermissionSetupActivity) }
                    },
                )
                shizukuBtnRow.addView(
                    Button(this).apply {
                        text = "重新检测"
                        isAllCaps = false
                        textSize = 12.5f
                        setTextColor(Color.WHITE)
                        background = roundedBg("#27272A", 10)
                        layoutParams = LinearLayout.LayoutParams(0, dp(40), 1f)
                        setOnClickListener { refreshUi() }
                    },
                )
            }
            else -> {
                shizukuBtnRow.addView(
                    Button(this).apply {
                        text = "打开 Shizuku 详情页"
                        isAllCaps = false
                        textSize = 12.5f
                        setTextColor(Color.WHITE)
                        background = roundedBg("#27272A", 10)
                        layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(40))
                        setOnClickListener {
                            startActivity(Intent(this@PermissionSetupActivity, ShizukuPermissionActivity::class.java))
                        }
                    },
                )
            }
        }
        shizukuCard.addView(shizukuTitle)
        shizukuCard.addView(shizukuDesc)
        shizukuCard.addView(shizukuBtnRow)
        if (shizukuInstalled) {
            shizukuCard.addView(
                Button(this).apply {
                    text = "Shizuku 详细状态与修复 ›"
                    isAllCaps = false
                    textSize = 12f
                    setTextColor(Color.parseColor("#A1A1AA"))
                    background = roundedBg("#18181B", 8)
                    layoutParams = LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        dp(34),
                    ).apply { topMargin = dp(4) }
                    setOnClickListener {
                        startActivity(Intent(this@PermissionSetupActivity, ShizukuPermissionActivity::class.java))
                    }
                },
            )
        }
        listContainer.addView(shizukuCard)

        for ((step, title, desc) in items) {
            val granted = isStepGranted(step)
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
            val textCol = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply {
                    marginEnd = dp(10)
                }
            }
            val badgeText = when {
                granted -> "已授权"
                !step.requiredCore -> "可选"
                else -> "未授权"
            }
            val badgeColor = when {
                granted -> "#34D399"
                !step.requiredCore -> "#9CA3AF"
                else -> "#F87171"
            }
            val titleRow = TextView(this).apply {
                text = "$title  ·  $badgeText"
                setTextColor(Color.WHITE)
                textSize = 14.5f
                typeface = Typeface.DEFAULT_BOLD
            }
            val descView = TextView(this).apply {
                text = desc
                setTextColor(Color.parseColor("#9CA3AF"))
                textSize = 12f
                setPadding(0, dp(3), 0, 0)
            }
            val actionBtn = Button(this).apply {
                text = if (granted) "已就绪" else if (!step.requiredCore) "设置" else "去授权"
                isEnabled = !granted || !step.requiredCore
                isAllCaps = false
                textSize = 12.5f
                setTextColor(if (granted) Color.parseColor("#6B7280") else Color.parseColor("#000000"))
                background = roundedBg(if (granted) "#262629" else "#E5E7EB", 8)
                setPadding(dp(10), 0, dp(10), 0)
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    dp(34),
                )
                setOnClickListener {
                    queue.stop()
                    launchPermissionStep(step)
                }
            }
            textCol.addView(titleRow)
            textCol.addView(descView)
            // Keep badge color accent via status dot text
            titleRow.setTextColor(Color.parseColor(if (granted) "#FFFFFF" else "#F4F4F5"))
            descView.append(if (granted) "" else "")
            val statusPill = TextView(this).apply {
                text = badgeText
                textSize = 11f
                setTextColor(Color.parseColor(badgeColor))
                setPadding(0, dp(2), 0, 0)
            }
            textCol.addView(statusPill)
            card.addView(textCol)
            card.addView(actionBtn)
            listContainer.addView(card)
        }

        val storageToolBtn = Button(this).apply {
            text = "打开本地存储 / SAF 挂载与沙盒镜像管理"
            isAllCaps = false
            textSize = 13f
            setTextColor(Color.parseColor("#E5E7EB"))
            background = roundedBg("#1E2228", 10)
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                dp(42),
            ).apply { topMargin = dp(4) }
            setOnClickListener {
                startActivity(
                    Intent(this@PermissionSetupActivity, LocalFileBrowserActivity::class.java).apply {
                        putExtra(LocalFileBrowserActivity.EXTRA_INITIAL_TAB, "mounts")
                    },
                )
            }
        }
        listContainer.addView(storageToolBtn)

        val browserBtn = Button(this).apply {
            text = "打开内置浏览器（支持搜索与人工接管）"
            isAllCaps = false
            textSize = 13f
            setTextColor(Color.parseColor("#E5E7EB"))
            background = roundedBg("#1E2228", 10)
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                dp(42),
            ).apply { topMargin = dp(8) }
            setOnClickListener {
                startActivity(Intent(this@PermissionSetupActivity, LocalBrowserActivity::class.java))
            }
        }
        listContainer.addView(browserBtn)

        if (priv.shizukuBinderReady && !ShizukuPrivilegeBridge.isPermissionGranted()) {
            val shizukuBtn = Button(this).apply {
                text = "一键授权 Shizuku（解锁虚拟副屏与无障碍自愈）"
                isAllCaps = false
                textSize = 13f
                setTextColor(Color.parseColor("#0D0F11"))
                background = roundedBg("#34D399", 10)
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    dp(42),
                ).apply { topMargin = dp(8) }
                setOnClickListener {
                    ShizukuPrivilegeBridge.requestPermission()
                }
            }
            listContainer.addView(shizukuBtn)
        } else if (HumanAgentAccessibilityService.isRestrictedSettingsBlocked(this) ||
            HumanAgentAccessibilityService.wasGrantRevokedAfterForceStop(this)
        ) {
            val hint = if (HumanAgentAccessibilityService.isRestrictedSettingsBlocked(this)) {
                "检测到侧载“受限设置”拦截无障碍开关：可在应用信息右上角允许受限设置，或通过 Shizuku 一键解除。"
            } else {
                "无障碍权限在强停后被系统回收：请重新开启或通过 Shizuku 一键修复。"
            }
            val repairBtn = Button(this).apply {
                text = if (ShizukuPrivilegeBridge.isReady()) "Shizuku 一键修复无障碍" else hint
                isAllCaps = false
                textSize = 12f
                setTextColor(Color.parseColor("#FDE68A"))
                background = roundedBg("#3B2F13", 10)
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { topMargin = dp(8) }
                setPadding(dp(12), dp(10), dp(12), dp(10))
                setOnClickListener {
                    if (ShizukuPrivilegeBridge.isReady()) {
                        kotlin.concurrent.thread(name = "ha-repair-a11y-ui") {
                            ShizukuPrivilegeBridge.clearRestrictedSettingsViaShizuku(this@PermissionSetupActivity)
                            val res = ShizukuPrivilegeBridge.repairAccessibilityViaShizuku(this@PermissionSetupActivity)
                            runOnUiThread {
                                android.widget.Toast.makeText(
                                    this@PermissionSetupActivity,
                                    if (res.ok) "已修复无障碍权限" else "修复失败：${res.stderr}",
                                    android.widget.Toast.LENGTH_LONG,
                                ).show()
                                refreshUi()
                            }
                        }
                    } else {
                        launchPermissionStep(PermissionStep.ACCESSIBILITY)
                    }
                }
            }
            listContainer.addView(repairBtn)
        }
        // Compact optional Root fallback entry at bottom (keeps normal Shizuku mode front-and-center)
        val rootRowBtn = Button(this).apply {
            text = "高级：Root 授权选项（可选）"
            isAllCaps = false
            textSize = 12.5f
            setTextColor(Color.parseColor("#9CA3AF"))
            background = roundedBg("#141416", 10)
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                dp(38),
            ).apply { topMargin = dp(8) }
            setOnClickListener {
                kotlin.concurrent.thread(name = "ha-root-opt", isDaemon = true) {
                    val probe = RootPrivilegeHelper.requestOrCheckRoot(this@PermissionSetupActivity)
                    if (probe.rootGranted) {
                        val res = RootPrivilegeHelper.grantAllPermissionsViaRoot(this@PermissionSetupActivity)
                        runOnUiThread {
                            android.widget.Toast.makeText(
                                this@PermissionSetupActivity,
                                if (res.ok) "已通过 Root 一键授予全部权限" else res.error,
                                android.widget.Toast.LENGTH_LONG,
                            ).show()
                            refreshUi()
                        }
                    } else {
                        runOnUiThread {
                            android.widget.Toast.makeText(this@PermissionSetupActivity, probe.error, android.widget.Toast.LENGTH_LONG).show()
                            if (probe.managerPackage != null) {
                                RootPrivilegeHelper.openRootManager(this@PermissionSetupActivity, probe.managerPackage)
                            }
                        }
                    }
                }
            }
        }
        listContainer.addView(rootRowBtn)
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
