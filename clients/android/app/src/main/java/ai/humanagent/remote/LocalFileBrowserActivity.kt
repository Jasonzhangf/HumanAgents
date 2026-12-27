package ai.humanagent.remote

import android.app.AlertDialog
import android.content.Intent
import android.graphics.BitmapFactory
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Bundle
import android.provider.DocumentsContract
import android.text.TextUtils
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.webkit.MimeTypeMap
import android.widget.Button
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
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
 * and Storage / Linux Environment management Activity.
 */
class LocalFileBrowserActivity : AppCompatActivity() {
    companion object {
        const val EXTRA_INITIAL_TAB = "initial_tab"
        private const val TAB_WORKSPACE = "workspace"
        private const val TAB_EXTERNAL = "external"
        private const val TAB_MOUNTS = "mounts"
        private const val TAB_STORAGE = "storage"
        private const val MAX_PREVIEW_BYTES = 128 * 1024
        private const val MAX_IMAGE_DIM_PX = 1024
    }

    private var activeTab: String = TAB_WORKSPACE
    private var currentDir: File? = null
    private var activeSafTreeUri: Uri? = null
    private var activeSafAlias: String = ""
    private var activeSafDocStack: MutableList<Pair<String, String>> = mutableListOf()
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
                "已挂载 ${mountRes.mount?.alias} (${if (pendingMountReadOnly) "只读" else "读写"})",
                Toast.LENGTH_SHORT,
            ).show()
            activeTab = TAB_MOUNTS
            clearSafBrowserState()
            renderCurrentTab()
        } else {
            Toast.makeText(this, mountRes.error, Toast.LENGTH_LONG).show()
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        activeTab = intent?.getStringExtra(EXTRA_INITIAL_TAB)?.takeIf {
            it in setOf(TAB_WORKSPACE, TAB_EXTERNAL, TAB_MOUNTS, TAB_STORAGE)
        } ?: TAB_EXTERNAL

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
            setPadding(dp(12), dp(10), dp(12), dp(8))
        }
        val backBtn = makeChipButton("← 返回", "#1B1E22", "#E5E7EB") { stepBackOrFinish() }
        val title = TextView(this).apply {
            text = "文件与存储"
            setTextColor(Color.WHITE)
            textSize = 17f
            typeface = Typeface.DEFAULT_BOLD
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginStart = dp(10)
            }
        }
        val mountBtn = makeChipButton("+ 添加文件夹", "#E5E7EB", "#0D0F11") { showMountModeDialog() }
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
            setBackgroundColor(Color.parseColor("#0D0F11"))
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

        onBackPressedDispatcher.addCallback(
            this,
            object : OnBackPressedCallback(true) {
                override fun handleOnBackPressed() {
                    stepBackOrFinish()
                }
            },
        )

        renderCurrentTab()
    }

    private fun clearSafBrowserState() {
        activeSafTreeUri = null
        activeSafAlias = ""
        activeSafDocStack.clear()
    }

    private fun currentBoundaryRoot(): File? {
        return when (activeTab) {
            TAB_WORKSPACE -> LocalKernelService.dataRootDir(this)
            TAB_EXTERNAL -> File(PRootSandboxManager.ANDROID_EXTERNAL_ROOT)
            else -> null
        }
    }

    private fun stepBackOrFinish() {
        if (activeSafTreeUri != null && activeSafDocStack.size > 1) {
            activeSafDocStack.removeAt(activeSafDocStack.lastIndex)
            renderCurrentTab()
            return
        }
        if (activeSafTreeUri != null) {
            clearSafBrowserState()
            activeTab = TAB_MOUNTS
            renderCurrentTab()
            return
        }
        val boundary = currentBoundaryRoot()
        val cur = currentDir
        if (boundary != null && cur != null && cur != boundary && cur.parentFile != null) {
            currentDir = cur.parentFile
            renderCurrentTab()
            return
        }
        finish()
    }

    private fun defaultInitialExternalDir(): File {
        val visibleDir = File(LocalKernelService.VISIBLE_ROOT_PATH)
        if (visibleDir.exists() && visibleDir.isDirectory && visibleDir.canRead()) {
            return visibleDir
        }
        val extRoot = File(PRootSandboxManager.ANDROID_EXTERNAL_ROOT)
        if (extRoot.exists() && extRoot.isDirectory && extRoot.canRead()) {
            return extRoot
        }
        val dataRoot = LocalKernelService.dataRootDir(this)
        val outputs = File(dataRoot, "outputs")
        if (outputs.exists() && outputs.isDirectory) return outputs
        val inbox = File(dataRoot, "inbox")
        if (inbox.exists() && inbox.isDirectory) return inbox
        return dataRoot
    }

    private fun renderTabs() {
        tabBar.removeAllViews()
        val tabs = listOf(
            TAB_EXTERNAL to "下载与文件",
            TAB_WORKSPACE to "工作区",
            TAB_MOUNTS to "已授权",
            TAB_STORAGE to "空间管理",
        )
        for ((key, label) in tabs) {
            val active = key == activeTab && activeSafTreeUri == null
            val btn = Button(this).apply {
                text = label
                isAllCaps = false
                textSize = 12f
                maxLines = 1
                setTextColor(Color.parseColor(if (active) "#0D0F11" else "#D1D5DB"))
                background = roundedBg(if (active) "#FFFFFF" else "#181B20", 8)
                setPadding(dp(4), 0, dp(4), 0)
                minWidth = 0
                minimumWidth = 0
                layoutParams = LinearLayout.LayoutParams(0, dp(44), 1f).apply {
                    marginEnd = if (key == TAB_STORAGE) 0 else dp(6)
                }
                setOnClickListener {
                    activeTab = key
                    currentDir = null
                    clearSafBrowserState()
                    renderCurrentTab()
                }
            }
            tabBar.addView(btn)
        }
    }

    private fun renderCurrentTab() {
        renderTabs()
        contentContainer.removeAllViews()
        if (activeSafTreeUri != null && activeSafDocStack.isNotEmpty()) {
            renderSafDirectoryView()
            return
        }
        when (activeTab) {
            TAB_WORKSPACE -> {
                val rootDir = LocalKernelService.dataRootDir(this)
                val defaultWs = File(rootDir, "outputs").takeIf { it.isDirectory }
                    ?: File(rootDir, "inbox").takeIf { it.isDirectory }
                    ?: rootDir
                val dir = currentDir?.takeIf { it.startsWith(rootDir) } ?: defaultWs
                currentDir = dir
                renderDirectoryView(dir, rootDir, defaultWritable = true, hideInternal = true)
            }
            TAB_EXTERNAL -> {
                val extRoot = File(PRootSandboxManager.ANDROID_EXTERNAL_ROOT)
                val wsRoot = LocalKernelService.dataRootDir(this)
                val initial = currentDir ?: defaultInitialExternalDir()
                val inExternal = initial.startsWith(extRoot)
                val dir = if (inExternal || initial.startsWith(wsRoot)) initial else defaultInitialExternalDir()
                currentDir = dir
                if (!StoragePermissionManager.hasAllFilesAccess(this)) {
                    addInfoBanner("当前未开启全部文件访问，仅展示可读目录。可通过“已授权”添加文件夹。")
                }
                val quickBar = LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    layoutParams = LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        ViewGroup.LayoutParams.WRAP_CONTENT,
                    ).apply { bottomMargin = dp(8) }
                }
                val shortcuts = listOf(
                    "文档" to PRootSandboxManager.ANDROID_DEFAULT_DOCUMENTS_DIR,
                    "下载" to PRootSandboxManager.ANDROID_DEFAULT_DOWNLOADS_DIR,
                    "图片" to PRootSandboxManager.ANDROID_DEFAULT_PICTURES_DIR,
                    "全部存储" to PRootSandboxManager.ANDROID_EXTERNAL_ROOT,
                )
                for ((idx, pair) in shortcuts.withIndex()) {
                    val (label, path) = pair
                    val target = File(path)
                    val active = dir.absolutePath == target.absolutePath
                    val btn = Button(this).apply {
                        text = label
                        isAllCaps = false
                        textSize = 12f
                        maxLines = 1
                        setTextColor(Color.parseColor(if (active) "#0D0F11" else "#E5E7EB"))
                        background = roundedBg(if (active) "#FFFFFF" else "#1D2126", 8)
                        setPadding(dp(4), 0, dp(4), 0)
                        minWidth = 0
                        minimumWidth = 0
                        layoutParams = LinearLayout.LayoutParams(0, dp(40), 1f).apply {
                            marginEnd = if (idx == shortcuts.lastIndex) 0 else dp(6)
                        }
                        setOnClickListener {
                            if (path != PRootSandboxManager.ANDROID_EXTERNAL_ROOT && StoragePermissionManager.hasAllFilesAccess(this@LocalFileBrowserActivity)) {
                                target.mkdirs()
                            }
                            currentDir = target
                            renderCurrentTab()
                        }
                    }
                    quickBar.addView(btn)
                }
                contentContainer.addView(quickBar)
                val policy = PRootSandboxManager.readStoragePolicy(this)
                renderDirectoryView(
                    dir = dir,
                    boundaryRoot = if (dir.startsWith(extRoot)) extRoot else wsRoot,
                    defaultWritable = !dir.startsWith(extRoot) || !policy.externalReadOnlyByDefault,
                    policy = policy,
                    hideInternal = !dir.startsWith(extRoot),
                )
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
        hideInternal: Boolean = false,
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
            addInfoBanner("无法读取该目录，请检查访问权限或改用系统选择器授权。")
            return
        }
        val filtered = rawFiles.filter { item ->
            !hideInternal || !HumanAgentDocumentsProvider.isHiddenInternalEntry(item.name, includeControlJson = true)
        }
        val sorted = filtered.sortedWith(
            compareByDescending<File> { it.isDirectory }.thenBy { it.name.lowercase(Locale.US) },
        )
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
                restricted -> "受限"
                writable -> "可写"
                else -> "只读"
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
                    Toast.makeText(this, "受系统策略保护，默认无法访问应用私有目录", Toast.LENGTH_SHORT).show()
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

    private fun renderSafDirectoryView() {
        val treeUri = activeSafTreeUri ?: return
        val (docId, label) = activeSafDocStack.last()
        pathView.visibility = View.VISIBLE
        pathView.text = "已授权 / $activeSafAlias / $label"

        val upLabel = if (activeSafDocStack.size > 1) "↑ 返回上级目录" else "← 返回已授权列表"
        contentContainer.addView(
            makeCardRow(title = upLabel, subtitle = activeSafAlias, badge = "", badgeColor = "#9CA3AF") {
                stepBackOrFinish()
            },
        )

        val childrenUri = DocumentsContract.buildChildDocumentsUriUsingTree(treeUri, docId)
        val projection = arrayOf(
            DocumentsContract.Document.COLUMN_DOCUMENT_ID,
            DocumentsContract.Document.COLUMN_DISPLAY_NAME,
            DocumentsContract.Document.COLUMN_MIME_TYPE,
            DocumentsContract.Document.COLUMN_SIZE,
        )
        data class Entry(val id: String, val name: String, val mime: String, val size: Long) {
            val isDir get() = mime == DocumentsContract.Document.MIME_TYPE_DIR
        }
        val entries = ArrayList<Entry>()
        val ok = runCatching {
            contentResolver.query(childrenUri, projection, null, null, null)?.use { c ->
                while (c.moveToNext()) {
                    entries.add(
                        Entry(
                            id = c.getString(0) ?: continue,
                            name = c.getString(1).orEmpty(),
                            mime = c.getString(2).orEmpty(),
                            size = if (c.isNull(3)) 0L else c.getLong(3),
                        ),
                    )
                }
            }
            true
        }.getOrDefault(false)

        if (!ok) {
            addInfoBanner("无法读取该授权目录，授权可能已失效，请重新添加。")
            return
        }
        val sorted = entries.sortedWith(
            compareByDescending<Entry> { it.isDir }.thenBy { it.name.lowercase(Locale.US) },
        )
        if (sorted.isEmpty()) {
            addInfoBanner("目录为空。")
            return
        }
        for (e in sorted.take(300)) {
            contentContainer.addView(
                makeCardRow(
                    title = if (e.isDir) "📁 ${e.name}" else "📄 ${e.name}",
                    subtitle = if (e.isDir) "文件夹" else formatBytes(e.size),
                    badge = "",
                    badgeColor = "#9CA3AF",
                ) {
                    if (e.isDir) {
                        activeSafDocStack.add(e.id to e.name)
                        renderCurrentTab()
                    } else {
                        val docUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, e.id)
                        openSafFilePreview(docUri, e.name, e.mime)
                    }
                },
            )
        }
    }

    private fun openSafFilePreview(uri: Uri, name: String, mime: String) {
        val resolvedMime = mime.ifBlank { resolveMimeType(name) }
        AlertDialog.Builder(this)
            .setTitle(name)
            .setMessage("类型：$resolvedMime")
            .setPositiveButton("打开方式") { _, _ ->
                runCatching {
                    val intent = Intent(Intent.ACTION_VIEW).apply {
                        setDataAndType(uri, resolvedMime)
                        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    }
                    startActivity(Intent.createChooser(intent, "打开 $name"))
                }.onFailure {
                    Toast.makeText(this, "未找到可打开此文件的应用", Toast.LENGTH_SHORT).show()
                }
            }
            .setNeutralButton("分享") { _, _ ->
                runCatching {
                    val intent = Intent(Intent.ACTION_SEND).apply {
                        type = resolvedMime
                        putExtra(Intent.EXTRA_STREAM, uri)
                        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    }
                    startActivity(Intent.createChooser(intent, "分享 $name"))
                }.onFailure {
                    Toast.makeText(this, "无法分享此文件", Toast.LENGTH_SHORT).show()
                }
            }
            .setNegativeButton("关闭", null)
            .show()
    }

    private fun renderMountsTab() {
        pathView.visibility = View.VISIBLE
        pathView.text = "已授权给助手访问的手机文件夹"

        val policy = PRootSandboxManager.readStoragePolicy(this)
        if (policy.mountedFolders.isEmpty()) {
            addInfoBanner("还没有添加文件夹。点击右上角“+ 添加文件夹”授权（如笔记库、下载子目录）。")
            return
        }
        val allFiles = StoragePermissionManager.hasAllFilesAccess(this)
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
                text = "${m.alias}  ·  ${if (m.readOnly) "只读" else "可写"}"
                setTextColor(Color.WHITE)
                textSize = 14f
                typeface = Typeface.DEFAULT_BOLD
            }
            val sub = TextView(this).apply {
                text = m.hostPath
                setTextColor(Color.parseColor("#9CA3AF"))
                textSize = 12f
                setPadding(0, dp(3), 0, dp(10))
            }
            val actions = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
            }
            actions.addView(
                makeChipButton("浏览", "#252930", "#FFFFFF") {
                    if (!allFiles && m.treeUri.isNotBlank()) {
                        val tree = runCatching { Uri.parse(m.treeUri) }.getOrNull()
                        val rootDocId = tree?.let { runCatching { DocumentsContract.getTreeDocumentId(it) }.getOrNull() }
                        if (tree != null && rootDocId != null) {
                            activeSafTreeUri = tree
                            activeSafAlias = m.alias
                            activeSafDocStack = mutableListOf(rootDocId to "")
                            renderCurrentTab()
                            return@makeChipButton
                        }
                    }
                    clearSafBrowserState()
                    activeTab = TAB_EXTERNAL
                    currentDir = File(m.hostPath)
                    renderCurrentTab()
                }.apply {
                    (layoutParams as LinearLayout.LayoutParams).marginEnd = dp(8)
                },
            )
            actions.addView(
                makeChipButton(if (m.readOnly) "设为可写" else "设为只读", "#252930", "#FBBF24") {
                    SafMountManager.toggleMountWritable(this, m.alias, !m.readOnly)
                    renderCurrentTab()
                }.apply {
                    (layoutParams as LinearLayout.LayoutParams).marginEnd = dp(8)
                },
            )
            actions.addView(
                makeChipButton("移除", "#2B1B1D", "#F87171") {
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
                val mirrorLabels = mapOf(
                    "official" to "官方",
                    "tsinghua" to "清华",
                    "ustc" to "中科大",
                    "aliyun" to "阿里云",
                )
                val curMirror = sandbox.optString("mirrorId", "official")
                addLine("总占用", formatBytes(usage.optLong("totalBytes", 0)))
                addLine("聊天与任务数据", formatBytes(usage.optLong("workspaceBytes", 0)))
                addLine("本地运行环境", formatBytes(usage.optLong("rootfsBytes", 0)))
                addLine("运行日志", formatBytes(usage.optLong("logsBytes", 0)))
                addLine("接收的分享文件", formatBytes(usage.optLong("inboxBytes", 0)))
                addLine("标准临时目录", formatBytes(usage.optLong("tmpBytes", 0)))
                addLine("可清理临时与缓存", formatBytes(usage.optLong("cacheBytes", 0)))
                addLine("自动清理策略", "启动时清理 >24 小时或超出 256 MB 的临时文件（不触碰文档/下载/图片/记忆）")
                addLine(
                    "环境状态",
                    "${if (sandbox.optBoolean("enabled")) "已就绪" else "未启用"} · 软件源 ${mirrorLabels[curMirror] ?: curMirror}",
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
                    text = "软件下载源"
                    setTextColor(Color.WHITE)
                    textSize = 14f
                    typeface = Typeface.DEFAULT_BOLD
                    setPadding(0, 0, 0, dp(8))
                })
                val row = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
                for ((id, _) in PRootSandboxManager.ALPINE_MIRRORS) {
                    val active = id == curMirror
                    val b = Button(this).apply {
                        text = mirrorLabels[id] ?: id
                        isAllCaps = false
                        textSize = 12f
                        maxLines = 1
                        setTextColor(Color.parseColor(if (active) "#0D0F11" else "#E5E7EB"))
                        background = roundedBg(if (active) "#FFFFFF" else "#252930", 8)
                        setPadding(dp(4), 0, dp(4), 0)
                        minWidth = 0
                        minimumWidth = 0
                        layoutParams = LinearLayout.LayoutParams(0, dp(44), 1f).apply {
                            marginEnd = if (id == "aliyun") 0 else dp(6)
                        }
                        setOnClickListener {
                            thread(name = "ha-set-mirror") {
                                PRootSandboxManager.setAlpineMirror(this@LocalFileBrowserActivity, id)
                                runOnUiThread {
                                    Toast.makeText(
                                        this@LocalFileBrowserActivity,
                                        "已切换软件源：${mirrorLabels[id] ?: id}",
                                        Toast.LENGTH_SHORT,
                                    ).show()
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
                    makeChipButton("清理临时文件", "#252930", "#FFFFFF") {
                        thread(name = "ha-clear-cache") {
                            val res = PRootSandboxManager.clearStorageCache(this)
                            val freed = formatBytes(res.optLong("freedBytes", 0))
                            runOnUiThread {
                                Toast.makeText(this, "已清理 $freed 临时文件与缓存", Toast.LENGTH_SHORT).show()
                                renderCurrentTab()
                            }
                        }
                    }.apply { (layoutParams as LinearLayout.LayoutParams).marginEnd = dp(10) },
                )
                opsRow.addView(
                    makeChipButton("重置本地环境", "#2B1B1D", "#F87171") {
                        AlertDialog.Builder(this)
                            .setTitle("重置本地环境")
                            .setMessage("将重新初始化本地运行环境，聊天记录与工作区文件会完全保留。")
                            .setPositiveButton("确认重置") { _, _ ->
                                thread(name = "ha-reset-sandbox") {
                                    PRootSandboxManager.resetSandbox(this)
                                    runOnUiThread {
                                        Toast.makeText(this, "本地环境已重置", Toast.LENGTH_SHORT).show()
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

    private fun decodeSampledBitmap(file: File, maxDimPx: Int): android.graphics.Bitmap? {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(file.absolutePath, bounds)
        val w = bounds.outWidth
        val h = bounds.outHeight
        if (w <= 0 || h <= 0) return null
        var sample = 1
        while ((w / sample) > maxDimPx || (h / sample) > maxDimPx) {
            sample *= 2
        }
        val opts = BitmapFactory.Options().apply { inSampleSize = sample }
        return runCatching { BitmapFactory.decodeFile(file.absolutePath, opts) }.getOrNull()
    }

    private fun openFilePreviewDialog(file: File) {
        val ext = file.extension.lowercase(Locale.US)
        if (ext in setOf("png", "jpg", "jpeg", "webp", "gif", "bmp")) {
            val bmp = decodeSampledBitmap(file, MAX_IMAGE_DIM_PX)
            if (bmp != null) {
                val img = ImageView(this).apply {
                    setImageBitmap(bmp)
                    adjustViewBounds = true
                    setPadding(dp(8), dp(8), dp(8), dp(8))
                }
                AlertDialog.Builder(this)
                    .setTitle(file.name)
                    .setView(img)
                    .setPositiveButton("打开方式") { _, _ -> openFileWithSystem(file) }
                    .setNeutralButton("导出到下载/相册") { _, _ -> promptExportFile(file) }
                    .setNegativeButton("分享") { _, _ -> shareFile(file) }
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
            .setPositiveButton("打开方式") { _, _ -> openFileWithSystem(file) }
            .setNeutralButton("导出到下载/相册") { _, _ -> promptExportFile(file) }
            .setNegativeButton("分享") { _, _ -> shareFile(file) }
            .show()
    }

    private fun resolveMimeType(fileName: String): String {
        val ext = fileName.substringAfterLast('.', "").lowercase(Locale.ROOT)
        if (ext.isEmpty()) return "*/*"
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "*/*"
    }

    private fun openFileWithSystem(file: File) {
        runCatching {
            val uri = FileProvider.getUriForFile(this, "$packageName.fileprovider", file)
            val mime = resolveMimeType(file.name)
            val intent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(uri, mime)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            startActivity(Intent.createChooser(intent, "打开 ${file.name}"))
        }.onFailure {
            Toast.makeText(this, "无法打开此文件：${it.message}", Toast.LENGTH_SHORT).show()
        }
    }

    private fun promptExportFile(file: File) {
        val options = arrayOf("导出到下载", "导出到相册", "导出到文档")
        val categories = arrayOf("download", "picture", "document")
        AlertDialog.Builder(this)
            .setTitle("导出 ${file.name}")
            .setItems(options) { _, which ->
                val cat = categories[which]
                thread(name = "ha-export-visible") {
                    val res = AndroidLocalBridgeServer.exportToVisibleStorage(
                        context = this,
                        rawFileName = file.name,
                        sourcePath = file.absolutePath,
                        mimeType = resolveMimeType(file.name).takeUnless { it == "*/*" },
                        categoryRaw = cat,
                    )
                    runOnUiThread {
                        if (res.optBoolean("ok", false)) {
                            Toast.makeText(this, "已导出：${res.optString("visiblePath")}", Toast.LENGTH_LONG).show()
                        } else {
                            Toast.makeText(this, "导出失败：${res.optString("error")}", Toast.LENGTH_LONG).show()
                        }
                    }
                }
            }
            .setNegativeButton("取消", null)
            .show()
    }

    private fun shareFile(file: File) {
        runCatching {
            val uri = FileProvider.getUriForFile(this, "$packageName.fileprovider", file)
            val mime = resolveMimeType(file.name)
            val intent = Intent(Intent.ACTION_SEND).apply {
                type = mime
                putExtra(Intent.EXTRA_STREAM, uri)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            startActivity(Intent.createChooser(intent, "分享 ${file.name}"))
        }.onFailure {
            Toast.makeText(this, "无法分享此路径：${it.message}", Toast.LENGTH_SHORT).show()
        }
    }

    private fun showMountModeDialog() {
        val options = arrayOf("只读访问（推荐）", "读写访问（允许助手保存文件）")
        AlertDialog.Builder(this)
            .setTitle("选择文件夹权限")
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
            minimumHeight = dp(48)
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
            textSize = 12.5f
            setTextColor(Color.parseColor(fgHex))
            background = roundedBg(bgHex, 8)
            setPadding(dp(12), 0, dp(12), 0)
            minWidth = 0
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                dp(44),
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
