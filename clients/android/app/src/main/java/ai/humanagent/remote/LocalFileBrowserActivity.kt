package ai.humanagent.remote

import android.app.AlertDialog
import android.content.Intent
import android.graphics.BitmapFactory
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Bundle
import android.text.TextUtils
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.FileProvider
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import java.io.File
import java.util.Locale
import kotlin.concurrent.thread

/**
 * Clean-room MIT native Android Local File Browser, SAF Folder Mount Manager,
 * and Storage / PRoot Alpine Mirror management Activity.
 */
class LocalFileBrowserActivity : AppCompatActivity() {
    companion object {
        const val EXTRA_INITIAL_TAB = "initial_tab"
        private const val TAB_WORKSPACE = "workspace"
        private const val TAB_EXTERNAL = "external"
        private const val TAB_MOUNTS = "mounts"
        private const val TAB_STORAGE = "storage"
        private const val MAX_PREVIEW_BYTES = 128 * 1024
    }

    private var activeTab: String = TAB_WORKSPACE
    private var currentDir: File? = null
    private var pendingMountReadOnly: Boolean = true

    private lateinit var pathView: TextView
    private lateinit var contentContainer: LinearLayout
    private lateinit var tabBar: LinearLayout

    private val folderPickerLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        val uri: Uri = result.data?.data ?: return@registerForActivityResult
        if (result.resultCode != RESULT_OK) return@registerForActivityResult
        val mountRes = SafMountManager.persistAndMountTreeUri(
            context = this,
            treeUri = uri,
            readOnly = pendingMountReadOnly,
        )
        if (mountRes.ok) {
            Toast.makeText(
                this,
                "已挂载 /mnt/mounts/${mountRes.mount?.alias} (${if (pendingMountReadOnly) "只读" else "读写"})",
                Toast.LENGTH_SHORT,
            ).show()
            activeTab = TAB_MOUNTS
            renderCurrentTab()
        } else {
            Toast.makeText(this, mountRes.error, Toast.LENGTH_LONG).show()
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        activeTab = intent?.getStringExtra(EXTRA_INITIAL_TAB)?.takeIf {
            it in setOf(TAB_WORKSPACE, TAB_EXTERNAL, TAB_MOUNTS, TAB_STORAGE)
        } ?: TAB_WORKSPACE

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
        ViewCompat.setOnApplyWindowInsetsListener(root) { v, insets ->
            val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars())
            val cutout = insets.getInsets(WindowInsetsCompat.Type.displayCutout())
            v.setPadding(
                maxOf(bars.left, cutout.left),
                maxOf(bars.top, cutout.top),
                maxOf(bars.right, cutout.right),
                maxOf(bars.bottom, cutout.bottom),
            )
            WindowInsetsCompat.CONSUMED
        }

        // Top Header
        val header = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(14), dp(12), dp(14), dp(8))
        }
        val backBtn = makeChipButton("← 返回", "#1B1E22", "#E5E7EB") { finish() }
        val title = TextView(this).apply {
            text = "本地存储与沙盒"
            setTextColor(Color.WHITE)
            textSize = 17f
            typeface = Typeface.DEFAULT_BOLD
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginStart = dp(12)
            }
        }
        val mountBtn = makeChipButton("+ 挂载目录", "#E5E7EB", "#0D0F11") { showMountModeDialog() }
        header.addView(backBtn)
        header.addView(title)
        header.addView(mountBtn)
        root.addView(header)

        // Segmented tab bar
        tabBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(dp(12), dp(4), dp(12), dp(8))
        }
        root.addView(tabBar)

        pathView = TextView(this).apply {
            textSize = 11.5f
            setTextColor(Color.parseColor("#9CA3AF"))
            setPadding(dp(14), dp(2), dp(14), dp(8))
            ellipsize = TextUtils.TruncateAt.START
            maxLines = 2
        }
        root.addView(pathView)

        val scroll = ScrollView(this).apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                0,
                1f,
            )
        }
        contentContainer = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(12), dp(2), dp(12), dp(24))
        }
        scroll.addView(contentContainer)
        root.addView(scroll)

        setContentView(root)
        ViewCompat.requestApplyInsets(root)
        renderCurrentTab()
    }

    private fun renderTabs() {
        tabBar.removeAllViews()
        val tabs = listOf(
            TAB_WORKSPACE to "工作区",
            TAB_EXTERNAL to "外部存储",
            TAB_MOUNTS to "已挂载",
            TAB_STORAGE to "存储与镜像",
        )
        for ((key, label) in tabs) {
            val active = key == activeTab
            val btn = Button(this).apply {
                text = label
                isAllCaps = false
                textSize = 12f
                setTextColor(Color.parseColor(if (active) "#0D0F11" else "#D1D5DB"))
                background = roundedBg(if (active) "#FFFFFF" else "#181B20", 8)
                setPadding(dp(8), 0, dp(8), 0)
                layoutParams = LinearLayout.LayoutParams(0, dp(34), 1f).apply {
                    marginEnd = if (key == TAB_STORAGE) 0 else dp(6)
                }
                setOnClickListener {
                    activeTab = key
                    currentDir = null
                    renderCurrentTab()
                }
            }
            tabBar.addView(btn)
        }
    }

    private fun renderCurrentTab() {
        renderTabs()
        contentContainer.removeAllViews()
        when (activeTab) {
            TAB_WORKSPACE -> {
                val rootDir = LocalKernelService.dataRootDir(this)
                val dir = currentDir?.takeIf { it.startsWith(rootDir) } ?: rootDir
                currentDir = dir
                renderDirectoryView(dir, rootDir, defaultWritable = true)
            }
            TAB_EXTERNAL -> {
                val rootDir = File(PRootSandboxManager.ANDROID_EXTERNAL_ROOT)
                val dir = currentDir?.takeIf { it.startsWith(rootDir) } ?: rootDir
                currentDir = dir
                if (!StoragePermissionManager.hasAllFilesAccess()) {
                    addInfoBanner("尚未授予“所有文件访问”权限，部分外部目录可能不可读。")
                }
                val policy = PRootSandboxManager.readStoragePolicy(this)
                renderDirectoryView(dir, rootDir, defaultWritable = !policy.externalReadOnlyByDefault, policy = policy)
            }
            TAB_MOUNTS -> renderMountsTab()
            TAB_STORAGE -> renderStorageTab()
        }
    }

    private fun renderDirectoryView(
        dir: File,
        boundaryRoot: File,
        defaultWritable: Boolean,
        policy: PRootSandboxManager.StoragePolicySnapshot? = null,
    ) {
        pathView.visibility = View.VISIBLE
        pathView.text = dir.absolutePath

        if (dir != boundaryRoot && dir.parentFile != null) {
            val upRow = makeCardRow(
                title = "↑ 返回上级目录",
                subtitle = dir.parentFile!!.absolutePath,
                badge = "",
                badgeColor = "#9CA3AF",
            ) {
                currentDir = dir.parentFile
                renderCurrentTab()
            }
            contentContainer.addView(upRow)
        }

        val effectivePolicy = policy ?: PRootSandboxManager.readStoragePolicy(this)
        val rawFiles = runCatching { dir.listFiles() }.getOrNull()
        if (rawFiles == null) {
            addInfoBanner("无法读取该目录（权限不足或受系统策略限制）。")
            return
        }
        val sorted = rawFiles.sortedWith(compareByDescending<File> { it.isDirectory }.thenBy { it.name.lowercase(Locale.US) })
        if (sorted.isEmpty()) {
            addInfoBanner("目录为空。")
            return
        }
        for (item in sorted.take(300)) {
            val canon = item.absolutePath
            val restricted = activeTab == TAB_EXTERNAL && !effectivePolicy.rootEnabled &&
                PRootSandboxManager.isRestrictedAndroidPath(canon)
            val writable = defaultWritable || effectivePolicy.writableAllowlist.any {
                canon == it || canon.startsWith("${it.trimEnd('/')}/")
            }
            val badge = when {
                restricted -> "禁止"
                writable -> "RW"
                else -> "RO"
            }
            val badgeColor = when {
                restricted -> "#F87171"
                writable -> "#34D399"
                else -> "#9CA3AF"
            }
            val subtitle = if (item.isDirectory) "文件夹" else formatBytes(item.length())
            val row = makeCardRow(
                title = if (item.isDirectory) "📁 ${item.name}" else "📄 ${item.name}",
                subtitle = subtitle,
                badge = badge,
                badgeColor = badgeColor,
            ) {
                if (restricted) {
                    Toast.makeText(this, "安全策略拒绝访问 Android/data 或 Android/obb", Toast.LENGTH_SHORT).show()
                } else if (item.isDirectory) {
                    currentDir = item
                    renderCurrentTab()
                } else {
                    openFilePreviewDialog(item)
                }
            }
            contentContainer.addView(row)
        }
    }

    private fun renderMountsTab() {
        pathView.visibility = View.VISIBLE
        pathView.text = "PRoot 内对应路径：/mnt/mounts/<alias>"

        val policy = PRootSandboxManager.readStoragePolicy(this)
        if (policy.mountedFolders.isEmpty()) {
            addInfoBanner("尚未挂载外部目录。点击右上角“+ 挂载目录”通过系统选择器授权（如 Obsidian 笔记库、Download 子目录）。")
            return
        }
        for (m in policy.mountedFolders) {
            val card = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                background = roundedBg("#16191D", 10)
                setPadding(dp(12), dp(12), dp(12), dp(12))
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { bottomMargin = dp(8) }
            }
            val title = TextView(this).apply {
                text = "/mnt/mounts/${m.alias}  ·  ${if (m.readOnly) "只读 (RO)" else "读写 (RW)"}"
                setTextColor(Color.WHITE)
                textSize = 14f
                typeface = Typeface.DEFAULT_BOLD
            }
            val sub = TextView(this).apply {
                text = m.hostPath
                setTextColor(Color.parseColor("#9CA3AF"))
                textSize = 12f
                setPadding(0, dp(3), 0, dp(8))
            }
            val actions = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
            }
            actions.addView(
                makeChipButton("浏览", "#252930", "#FFFFFF") {
                    activeTab = TAB_EXTERNAL
                    currentDir = File(m.hostPath)
                    renderCurrentTab()
                }.apply {
                    (layoutParams as LinearLayout.LayoutParams).marginEnd = dp(8)
                },
            )
            actions.addView(
                makeChipButton(if (m.readOnly) "设为读写" else "设为只读", "#252930", "#FBBF24") {
                    SafMountManager.toggleMountWritable(this, m.alias, !m.readOnly)
                    renderCurrentTab()
                }.apply {
                    (layoutParams as LinearLayout.LayoutParams).marginEnd = dp(8)
                },
            )
            actions.addView(
                makeChipButton("卸载", "#2B1B1D", "#F87171") {
                    SafMountManager.removeMount(this, m.alias)
                    renderCurrentTab()
                },
            )
            card.addView(title)
            card.addView(sub)
            card.addView(actions)
            contentContainer.addView(card)
        }
    }

    private fun renderStorageTab() {
        pathView.visibility = View.GONE
        addInfoBanner("正在统计空间占用…")
        thread(name = "ha-storage-usage") {
            val usage = PRootSandboxManager.computeStorageUsage(this)
            val sandbox = PRootSandboxManager.getStatus(this)
            runOnUiThread {
                if (isFinishing || isDestroyed || activeTab != TAB_STORAGE) return@runOnUiThread
                contentContainer.removeAllViews()

                val summaryCard = LinearLayout(this).apply {
                    orientation = LinearLayout.VERTICAL
                    background = roundedBg("#16191D", 10)
                    setPadding(dp(14), dp(14), dp(14), dp(14))
                    layoutParams = LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        ViewGroup.LayoutParams.WRAP_CONTENT,
                    ).apply { bottomMargin = dp(10) }
                }
                fun addLine(label: String, value: String) {
                    val tv = TextView(this).apply {
                        text = "$label：$value"
                        setTextColor(Color.parseColor("#E5E7EB"))
                        textSize = 13f
                        setPadding(0, dp(2), 0, dp(2))
                    }
                    summaryCard.addView(tv)
                }
                addLine("总占用", formatBytes(usage.optLong("totalBytes", 0)))
                addLine("工作区与 WAL", formatBytes(usage.optLong("workspaceBytes", 0)))
                addLine("Alpine Rootfs", formatBytes(usage.optLong("rootfsBytes", 0)))
                addLine("日志", formatBytes(usage.optLong("logsBytes", 0)))
                addLine("收件箱/分享", formatBytes(usage.optLong("inboxBytes", 0)))
                addLine("可清理缓存", formatBytes(usage.optLong("cacheBytes", 0)))
                addLine(
                    "沙盒状态",
                    "${if (sandbox.optBoolean("enabled")) "已启用" else "未启用"} · ${sandbox.optString("executionMode")} · 镜像 ${sandbox.optString("mirrorId")}",
                )
                contentContainer.addView(summaryCard)

                val mirrorCard = LinearLayout(this).apply {
                    orientation = LinearLayout.VERTICAL
                    background = roundedBg("#16191D", 10)
                    setPadding(dp(14), dp(14), dp(14), dp(14))
                    layoutParams = LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        ViewGroup.LayoutParams.WRAP_CONTENT,
                    ).apply { bottomMargin = dp(10) }
                }
                mirrorCard.addView(TextView(this).apply {
                    text = "Alpine APK 镜像源"
                    setTextColor(Color.WHITE)
                    textSize = 14f
                    typeface = Typeface.DEFAULT_BOLD
                    setPadding(0, 0, 0, dp(8))
                })
                val curMirror = sandbox.optString("mirrorId", "official")
                val row = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
                val labels = mapOf(
                    "official" to "官方",
                    "tsinghua" to "清华",
                    "ustc" to "中科大",
                    "aliyun" to "阿里云",
                )
                for ((id, _) in PRootSandboxManager.ALPINE_MIRRORS) {
                    val active = id == curMirror
                    val b = Button(this).apply {
                        text = labels[id] ?: id
                        isAllCaps = false
                        textSize = 12f
                        setTextColor(Color.parseColor(if (active) "#0D0F11" else "#E5E7EB"))
                        background = roundedBg(if (active) "#FFFFFF" else "#252930", 8)
                        layoutParams = LinearLayout.LayoutParams(0, dp(34), 1f).apply {
                            marginEnd = if (id == "aliyun") 0 else dp(6)
                        }
                        setOnClickListener {
                            thread(name = "ha-set-mirror") {
                                PRootSandboxManager.setAlpineMirror(this@LocalFileBrowserActivity, id)
                                runOnUiThread {
                                    Toast.makeText(this@LocalFileBrowserActivity, "已切换镜像源：$id", Toast.LENGTH_SHORT).show()
                                    renderCurrentTab()
                                }
                            }
                        }
                    }
                    row.addView(b)
                }
                mirrorCard.addView(row)
                contentContainer.addView(mirrorCard)

                val opsRow = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
                opsRow.addView(
                    makeChipButton("清理缓存", "#252930", "#FFFFFF") {
                        thread(name = "ha-clear-cache") {
                            val res = PRootSandboxManager.clearStorageCache(this)
                            val freed = formatBytes(res.optLong("freedBytes", 0))
                            runOnUiThread {
                                Toast.makeText(this, "已释放 $freed 缓存", Toast.LENGTH_SHORT).show()
                                renderCurrentTab()
                            }
                        }
                    }.apply { (layoutParams as LinearLayout.LayoutParams).marginEnd = dp(10) },
                )
                opsRow.addView(
                    makeChipButton("重置 Alpine 沙盒（保留工作区）", "#2B1B1D", "#F87171") {
                        AlertDialog.Builder(this)
                            .setTitle("重置 Alpine 沙盒")
                            .setMessage("将重新从内置镜像解压 Alpine rootfs，工作区与 WAL 数据完全保留。")
                            .setPositiveButton("确认重置") { _, _ ->
                                thread(name = "ha-reset-sandbox") {
                                    PRootSandboxManager.resetSandbox(this)
                                    runOnUiThread {
                                        Toast.makeText(this, "Alpine 沙盒已重置并重新就绪", Toast.LENGTH_SHORT).show()
                                        renderCurrentTab()
                                    }
                                }
                            }
                            .setNegativeButton("取消", null)
                            .show()
                    },
                )
                contentContainer.addView(opsRow)
            }
        }
    }

    private fun openFilePreviewDialog(file: File) {
        val ext = file.extension.lowercase(Locale.US)
        if (ext in setOf("png", "jpg", "jpeg", "webp", "gif", "bmp")) {
            val bmp = runCatching { BitmapFactory.decodeFile(file.absolutePath) }.getOrNull()
            if (bmp != null) {
                val img = ImageView(this).apply {
                    setImageBitmap(bmp)
                    adjustViewBounds = true
                    setPadding(dp(8), dp(8), dp(8), dp(8))
                }
                AlertDialog.Builder(this)
                    .setTitle(file.name)
                    .setView(img)
                    .setNeutralButton("分享") { _, _ -> shareFile(file) }
                    .setPositiveButton("关闭", null)
                    .show()
                return
            }
        }
        val text = runCatching {
            val bytes = file.inputStream().use { inp ->
                val out = ByteArray(minOf(file.length(), MAX_PREVIEW_BYTES.toLong()).toInt())
                var read = 0
                while (read < out.size) {
                    val n = inp.read(out, read, out.size - read)
                    if (n <= 0) break
                    read += n
                }
                out.copyOf(read)
            }
            val body = String(bytes, Charsets.UTF_8)
            if (file.length() > MAX_PREVIEW_BYTES) "$body\n\n...(已截断，总大小 ${formatBytes(file.length())})" else body
        }.getOrElse { "无法预览：${it.message}" }

        val tv = TextView(this).apply {
            this.text = text
            textSize = 12f
            typeface = Typeface.MONOSPACE
            setTextIsSelectable(true)
            setPadding(dp(16), dp(12), dp(16), dp(12))
        }
        val sc = ScrollView(this).apply { addView(tv) }
        AlertDialog.Builder(this)
            .setTitle(file.name)
            .setView(sc)
            .setNeutralButton("分享") { _, _ -> shareFile(file) }
            .setPositiveButton("关闭", null)
            .show()
    }

    private fun shareFile(file: File) {
        runCatching {
            val uri = FileProvider.getUriForFile(this, "$packageName.fileprovider", file)
            val intent = Intent(Intent.ACTION_SEND).apply {
                type = "*/*"
                putExtra(Intent.EXTRA_STREAM, uri)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            startActivity(Intent.createChooser(intent, "分享 ${file.name}"))
        }.onFailure {
            Toast.makeText(this, "无法分享此路径：${it.message}", Toast.LENGTH_SHORT).show()
        }
    }

    private fun showMountModeDialog() {
        val options = arrayOf("只读挂载（推荐）", "读写挂载（加入可写白名单）")
        AlertDialog.Builder(this)
            .setTitle("选择挂载权限")
            .setItems(options) { _, which ->
                pendingMountReadOnly = (which == 0)
                runCatching {
                    folderPickerLauncher.launch(SafMountManager.createOpenFolderIntent())
                }.onFailure {
                    Toast.makeText(this, "无法打开系统目录选择器：${it.message}", Toast.LENGTH_LONG).show()
                }
            }
            .setNegativeButton("取消", null)
            .show()
    }

    private fun addInfoBanner(text: String) {
        val tv = TextView(this).apply {
            this.text = text
            setTextColor(Color.parseColor("#D1D5DB"))
            textSize = 12.5f
            background = roundedBg("#1B1E24", 8)
            setPadding(dp(12), dp(10), dp(12), dp(10))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = dp(8) }
        }
        contentContainer.addView(tv)
    }

    private fun makeCardRow(
        title: String,
        subtitle: String,
        badge: String,
        badgeColor: String,
        onClick: () -> Unit,
    ): LinearLayout {
        return LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = roundedBg("#16191D", 9)
            setPadding(dp(12), dp(10), dp(12), dp(10))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = dp(6) }
            setOnClickListener { onClick() }

            val col = LinearLayout(this@LocalFileBrowserActivity).apply {
                orientation = LinearLayout.VERTICAL
                layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply {
                    marginEnd = dp(8)
                }
            }
            col.addView(TextView(this@LocalFileBrowserActivity).apply {
                text = title
                setTextColor(Color.WHITE)
                textSize = 13.5f
                maxLines = 1
                ellipsize = TextUtils.TruncateAt.MIDDLE
            })
            col.addView(TextView(this@LocalFileBrowserActivity).apply {
                text = subtitle
                setTextColor(Color.parseColor("#9CA3AF"))
                textSize = 11.5f
            })
            addView(col)
            if (badge.isNotEmpty()) {
                addView(TextView(this@LocalFileBrowserActivity).apply {
                    text = badge
                    textSize = 11f
                    setTextColor(Color.parseColor(badgeColor))
                    typeface = Typeface.DEFAULT_BOLD
                })
            }
        }
    }

    private fun makeChipButton(label: String, bgHex: String, fgHex: String, onClick: () -> Unit): Button {
        return Button(this).apply {
            text = label
            isAllCaps = false
            textSize = 12f
            setTextColor(Color.parseColor(fgHex))
            background = roundedBg(bgHex, 8)
            setPadding(dp(12), 0, dp(12), 0)
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                dp(34),
            )
            setOnClickListener { onClick() }
        }
    }

    private fun formatBytes(bytes: Long): String {
        if (bytes < 1024L) return "$bytes B"
        val kb = bytes / 1024.0
        if (kb < 1024.0) return String.format(Locale.US, "%.1f KB", kb)
        val mb = kb / 1024.0
        if (mb < 1024.0) return String.format(Locale.US, "%.1f MB", mb)
        return String.format(Locale.US, "%.2f GB", mb / 1024.0)
    }

    private fun roundedBg(hex: String, radiusDp: Int): GradientDrawable {
        return GradientDrawable().apply {
            setColor(Color.parseColor(hex))
            cornerRadius = dp(radiusDp).toFloat()
        }
    }

    private fun dp(value: Int): Int = (value * resources.displayMetrics.density).toInt()
}
