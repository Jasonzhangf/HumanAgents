package ai.humanagent.remote

import android.annotation.SuppressLint
import android.app.AlertDialog
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Color
import android.net.ConnectivityManager
import android.net.Network
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.view.ViewGroup
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlin.concurrent.thread

class MainActivity : AppCompatActivity() {
    private lateinit var rootView: FrameLayout
    private lateinit var webView: WebView
    private var activeEndpoint: String = EndpointStore.LOCAL_ENDPOINT
    private var filePathCallback: ValueCallback<Array<Uri>>? = null
    private val failoverInFlight = AtomicBoolean(false)
    private var networkCallback: ConnectivityManager.NetworkCallback? = null
    private var pendingFocusCeo: Boolean = false
    private var floatingSnapshot: CeoFloatingSnapshot = CeoFloatingSnapshot()
    private var pendingSharedPaths: List<String> = emptyList()
    private var pendingSharedText: String = ""

    @Volatile
    private var localKernelStatus: JSONObject = JSONObject()
    private var localUiLoaded: Boolean = false
    private var showingLocalStatusPage: Boolean = false
    private var offlineOriginActive: Boolean = false
    private var kernelStateReceiver: BroadcastReceiver? = null
    private var remoteLoadGeneration: Long = 0L
    private var remoteLoadTimeoutRunnable: Runnable? = null

    companion object {
        const val OFFLINE_ORIGIN = "http://humanagent.localhost/"
    }

    private val overlayPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult()
    ) {
        if (Settings.canDrawOverlays(this)) {
            startCeoFloatingService()
        } else {
            Toast.makeText(this, "请授予“显示在其他应用上层”权限以启用 CEO 全局悬浮球", Toast.LENGTH_LONG).show()
        }
    }

    private val safFolderLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult()
    ) { result ->
        val uri = result.data?.data ?: return@registerForActivityResult
        if (result.resultCode != RESULT_OK) return@registerForActivityResult
        val mountRes = SafMountManager.persistAndMountTreeUri(this, uri, readOnly = true)
        if (mountRes.ok) {
            Toast.makeText(this, "已只读挂载 /mnt/mounts/${mountRes.mount?.alias}", Toast.LENGTH_SHORT).show()
            pushSandboxStatusToWebView(PRootSandboxManager.getStatus(this))
        } else {
            Toast.makeText(this, mountRes.error, Toast.LENGTH_LONG).show()
        }
    }

    private val storagePermissionLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult()
    ) {
        val status = StoragePermissionManager.buildStatusJson(this)
        pushStorageStatusToWebView(status)
        if (StoragePermissionManager.hasAllFilesAccess()) {
            Toast.makeText(this, "已授予全部文件访问权限", Toast.LENGTH_SHORT).show()
        } else {
            Toast.makeText(this, "尚未授予全部文件访问权限，外部存储仅可受限访问", Toast.LENGTH_LONG).show()
        }
    }

    private val fileChooserLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult()
    ) { result ->
        val cb = filePathCallback
        filePathCallback = null
        if (cb == null) return@registerForActivityResult
        val data = result.data
        val uris = when {
            result.resultCode != RESULT_OK || data == null -> null
            data.clipData != null -> Array(data.clipData!!.itemCount) { i ->
                data.clipData!!.getItemAt(i).uri
            }
            data.data != null -> arrayOf(data.data!!)
            else -> null
        }
        cb.onReceiveValue(uris)
    }

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        pendingFocusCeo = intent?.getBooleanExtra(CeoFloatingService.EXTRA_FOCUS_CEO, false) == true
        captureSharedPayload(intent)
        localKernelStatus = LocalKernelService.readPersistedStatus(this)
        ShizukuPrivilegeBridge.init()
        AndroidLocalBridgeServer.startIfNeeded(this)
        ensureNotificationChannel()

        // Standard edge-to-edge system bar protection: dark status/nav bars with light icons,
        // and explicit WindowInsets padding on root so content NEVER collides with status bar,
        // display cutout, navigation gesture bar, or soft keyboard.
        WindowCompat.setDecorFitsSystemWindows(window, false)
        val root = FrameLayout(this).apply {
            setBackgroundColor(Color.parseColor("#0D0F11"))
            layoutParams = ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
        }
        rootView = root

        ViewCompat.setOnApplyWindowInsetsListener(root) { v, windowInsets ->
            val sysBars = windowInsets.getInsets(WindowInsetsCompat.Type.systemBars())
            val cutout = windowInsets.getInsets(WindowInsetsCompat.Type.displayCutout())
            val ime = windowInsets.getInsets(WindowInsetsCompat.Type.ime())
            val top = maxOf(sysBars.top, cutout.top)
            val bottom = maxOf(sysBars.bottom, ime.bottom)
            val left = maxOf(sysBars.left, cutout.left)
            val right = maxOf(sysBars.right, cutout.right)
            v.setPadding(left, top, right, bottom)
            WindowInsetsCompat.CONSUMED
        }

        // Full-height WebView (no permanent native top bar wasting vertical space;
        // endpoint switching, OTA update check, and reload live inside the top-left drawer via NativeBridge).
        webView = WebView(this).apply {
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
            setBackgroundColor(Color.parseColor("#0D0F11"))
            settings.javaScriptEnabled = true
            settings.domStorageEnabled = true
            settings.allowFileAccess = true
            settings.useWideViewPort = true
            settings.loadWithOverviewMode = true
            settings.cacheMode = android.webkit.WebSettings.LOAD_DEFAULT
            settings.mixedContentMode = android.webkit.WebSettings.MIXED_CONTENT_COMPATIBILITY_MODE
            settings.setSupportZoom(false)
            settings.builtInZoomControls = false
            settings.displayZoomControls = false
        }
        val webViewPrefs = getSharedPreferences("ha_webview_prefs", MODE_PRIVATE)
        val curVersionCode = runCatching { AppUpdater.currentVersionCode(this) }.getOrDefault(-1L)
        if (curVersionCode >= 0L && webViewPrefs.getLong("last_version_code", -1L) != curVersionCode) {
            webView.clearCache(true)
            webViewPrefs.edit().putLong("last_version_code", curVersionCode).apply()
        }

        val bridge = NativeBridge(
            onNotify = { title, body -> runOnUiThread { postNotification(title, body) } },
            onSwitchEndpoint = { url -> runOnUiThread { connectEndpoint(url) } },
            onOpenEndpointPicker = {
                runOnUiThread {
                    if (offlineOriginActive || !showingLocalStatusPage) {
                        webView.evaluateJavascript(
                            "window.__HA_NATIVE_LIFECYCLE__ && window.__HA_NATIVE_LIFECYCLE__.openMachineSwitcher ? window.__HA_NATIVE_LIFECYCLE__.openMachineSwitcher() : ''",
                        ) { res ->
                            val clean = res?.trim()?.removeSurrounding("\"") ?: ""
                            if (clean == "null" && !offlineOriginActive) {
                                showEndpointDialog()
                            }
                        }
                    } else {
                        showEndpointDialog()
                    }
                }
            },
            onOpenExternal = { url ->
                runOnUiThread {
                    runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url))) }
                }
            },
            onCheckUpdate = {
                runOnUiThread {
                    val target = updateCheckEndpoint()
                    AppUpdater.checkForUpdate(this@MainActivity, target, silent = false, webView = webView)
                }
            },
            onInstallDownloadedUpdate = {
                runOnUiThread {
                    AppUpdater.installDownloadedUpdate(this@MainActivity)
                }
            },
            onSyncCeoFloatingState = { obj ->
                val updated = CeoFloatingState.fromBridgeJson(
                    obj,
                    floatingSnapshot.copy(endpoint = floatingSnapshot.endpoint.ifEmpty { activeEndpoint }),
                )
                if (updated != floatingSnapshot) {
                    floatingSnapshot = updated
                    CeoFloatingService.updateSnapshot(updated)
                }
            },
            onToggleGlobalFloatingWindow = { enabled ->
                runOnUiThread {
                    if (enabled) enableOrRequestCeoFloating() else stopCeoFloatingService()
                }
            },
            onRestartLocalDaemon = {
                runOnUiThread { restartLocalKernel() }
            },
            onRequestStoragePermission = {
                runOnUiThread { requestAllFilesStorageAccess() }
            },
            onOpenPermissionSetup = {
                runOnUiThread {
                    startActivity(
                        Intent(this@MainActivity, PermissionSetupActivity::class.java).apply {
                            putExtra(PermissionSetupActivity.EXTRA_FORCE_SHOW, true)
                        },
                    )
                }
            },
            onGetLocalKernelStatus = {
                val status = currentLocalKernelStatus()
                pushLocalKernelStatusToWebView(status)
                status.toString()
            },
            onGetStorageStatus = {
                val status = StoragePermissionManager.buildStatusJson(this@MainActivity)
                pushStorageStatusToWebView(status)
                status.toString()
            },
            onGetVScreenStatus = {
                val status = VScreenContracts.statusToJson(
                    VScreenPrivilegeManager.buildStatusSnapshot(this@MainActivity),
                )
                pushVScreenStatusToWebView(status)
                status.toString()
            },
            onStartVScreen = {
                runOnUiThread { startVScreenService() }
            },
            onStopVScreen = {
                runOnUiThread { stopVScreenService() }
            },
            onToggleVScreenPreview = { enabled ->
                runOnUiThread { toggleVScreenPreviewOverlay(enabled) }
            },
            onGetSandboxStatus = {
                val status = PRootSandboxManager.getStatus(this@MainActivity)
                pushSandboxStatusToWebView(status)
                status.toString()
            },
            onInstallSandbox = { obj ->
                thread(name = "ha-proot-install", isDaemon = true) {
                    val alpineUrl = obj.optString("alpineUrl", "").trim()
                        .ifEmpty { PRootSandboxManager.DEFAULT_ALPINE_TARBALL_URL }
                    val alpineSha = obj.optString("alpineSha256", "").trim().ifEmpty { null }
                    val prootUrl = obj.optString("prootUrl", "").trim().ifEmpty { null }
                    val prootSha = obj.optString("prootSha256", "").trim().ifEmpty { null }
                    val alpineVersion = obj.optString("alpineVersion", "").trim()
                        .ifEmpty { PRootSandboxManager.DEFAULT_ALPINE_VERSION }
                    val status = PRootSandboxManager.installSandbox(
                        context = this@MainActivity,
                        alpineUrl = alpineUrl,
                        alpineSha256 = alpineSha,
                        prootUrl = prootUrl,
                        prootSha256 = prootSha,
                        alpineVersion = alpineVersion,
                    )
                    pushSandboxStatusToWebView(status)
                }
            },
            onToggleSandbox = { enabled ->
                thread(name = "ha-proot-toggle", isDaemon = true) {
                    val status = PRootSandboxManager.toggleSandbox(this@MainActivity, enabled)
                    pushSandboxStatusToWebView(status)
                }
            },
            onUninstallSandbox = {
                thread(name = "ha-proot-uninstall", isDaemon = true) {
                    val status = PRootSandboxManager.uninstallSandbox(this@MainActivity)
                    pushSandboxStatusToWebView(status)
                }
            },
            onOpenFileBrowser = { tab ->
                runOnUiThread {
                    startActivity(
                        Intent(this@MainActivity, LocalFileBrowserActivity::class.java).apply {
                            putExtra(LocalFileBrowserActivity.EXTRA_INITIAL_TAB, tab)
                        },
                    )
                }
            },
            onPickExternalFolder = {
                runOnUiThread {
                    runCatching { safFolderLauncher.launch(SafMountManager.createOpenFolderIntent()) }
                }
            },
            onGetStorageUsage = {
                PRootSandboxManager.computeStorageUsage(this@MainActivity).toString()
            },
            onSetSandboxMirror = { mirror ->
                thread(name = "ha-proot-mirror", isDaemon = true) {
                    val status = PRootSandboxManager.setAlpineMirror(this@MainActivity, mirror)
                    pushSandboxStatusToWebView(status)
                }
            },
            onResetSandbox = {
                thread(name = "ha-proot-reset", isDaemon = true) {
                    val status = PRootSandboxManager.resetSandbox(this@MainActivity)
                    pushSandboxStatusToWebView(status)
                }
            },
            onClearStorageCache = {
                thread(name = "ha-clear-cache", isDaemon = true) {
                    PRootSandboxManager.clearStorageCache(this@MainActivity)
                }
            },
            onOpenBrowser = { url ->
                runOnUiThread {
                    startActivity(
                        Intent(this@MainActivity, LocalBrowserActivity::class.java).apply {
                            if (url.isNotBlank()) putExtra(LocalBrowserActivity.EXTRA_INITIAL_URL, url)
                        },
                    )
                }
            },
            onGetBrowserStatus = {
                AndroidBrowserEngine.getStatusJson().toString()
            },
            onGetA11yStatus = {
                HumanAgentAccessibilityService.buildStatusJson(this@MainActivity).toString()
            },
            onRequestShizukuPermission = {
                runOnUiThread {
                    val ok = ShizukuPrivilegeBridge.requestPermission()
                    Toast.makeText(
                        this@MainActivity,
                        if (ok) "已发起 Shizuku 授权请求" else "Shizuku 服务未运行",
                        Toast.LENGTH_SHORT,
                    ).show()
                }
            },
            onRepairAccessibilityWithShizuku = {
                thread(name = "ha-repair-a11y", isDaemon = true) {
                    ShizukuPrivilegeBridge.clearRestrictedSettingsViaShizuku(this@MainActivity)
                    val res = ShizukuPrivilegeBridge.repairAccessibilityViaShizuku(this@MainActivity)
                    runOnUiThread {
                        Toast.makeText(
                            this@MainActivity,
                            if (res.ok) "已通过 Shizuku 修复无障碍权限" else "修复失败：${res.stderr}",
                            Toast.LENGTH_LONG,
                        ).show()
                    }
                }
            },
            onRequestRootPermission = {
                thread(name = "ha-req-root", isDaemon = true) {
                    val probe = RootPrivilegeHelper.requestOrCheckRoot(this@MainActivity)
                    runOnUiThread {
                        if (probe.rootGranted) {
                            Toast.makeText(
                                this@MainActivity,
                                "Root 已授权 (${probe.suBinaryPath})",
                                Toast.LENGTH_SHORT,
                            ).show()
                        } else {
                            Toast.makeText(
                                this@MainActivity,
                                probe.error,
                                Toast.LENGTH_LONG,
                            ).show()
                            if (probe.managerPackage != null) {
                                RootPrivilegeHelper.openRootManager(this@MainActivity, probe.managerPackage)
                            }
                        }
                    }
                }
            },
            onGrantAllPermissionsViaRoot = {
                thread(name = "ha-root-grant-all", isDaemon = true) {
                    val res = RootPrivilegeHelper.grantAllPermissionsViaRoot(this@MainActivity)
                    runOnUiThread {
                        if (res.ok) {
                            Toast.makeText(
                                this@MainActivity,
                                "已通过 Root 一键授予全部权限（含存储/无障碍/通知/悬浮窗）",
                                Toast.LENGTH_LONG,
                            ).show()
                            pushStorageStatusToWebView(StoragePermissionManager.buildStatusJson(this@MainActivity))
                        } else {
                            Toast.makeText(
                                this@MainActivity,
                                res.error,
                                Toast.LENGTH_LONG,
                            ).show()
                            if (!res.rootGranted && res.managerPackage != null) {
                                RootPrivilegeHelper.openRootManager(this@MainActivity, res.managerPackage)
                            }
                        }
                    }
                }
            },
            onOpenRootManager = {
                runOnUiThread {
                    val opened = RootPrivilegeHelper.openRootManager(this@MainActivity)
                    if (!opened) {
                        Toast.makeText(
                            this@MainActivity,
                            "未检测到已安装的 Root 管理器（SukiSU Ultra / KernelSU / Magisk / APatch）",
                            Toast.LENGTH_LONG,
                        ).show()
                    }
                }
            },
            onOpenShizukuSetup = {
                runOnUiThread {
                    startActivity(Intent(this@MainActivity, ShizukuPermissionActivity::class.java))
                }
            },
            onGrantAllPermissionsViaShizuku = {
                runOnUiThread {
                    if (ShizukuPrivilegeBridge.isReady()) {
                        thread(name = "ha-shizuku-grant-bridge", isDaemon = true) {
                            val res = ShizukuPrivilegeBridge.grantAllPermissionsViaShizuku(this@MainActivity)
                            runOnUiThread {
                                Toast.makeText(
                                    this@MainActivity,
                                    if (res.ok) "已通过 Shizuku 一键授予全部权限" else "Shizuku 授权失败：${res.stderr}",
                                    Toast.LENGTH_LONG,
                                ).show()
                                pushStorageStatusToWebView(StoragePermissionManager.buildStatusJson(this@MainActivity))
                            }
                        }
                    } else if (ShizukuPrivilegeBridge.isBinderAlive()) {
                        val cbRef = arrayOfNulls<(Boolean) -> Unit>(1)
                        val cb: (Boolean) -> Unit = { granted ->
                            cbRef[0]?.let { ShizukuPrivilegeBridge.removePermissionResultListener(it) }
                            if (granted) {
                                thread(name = "ha-shizuku-grant-after", isDaemon = true) {
                                    val res = ShizukuPrivilegeBridge.grantAllPermissionsViaShizuku(this@MainActivity)
                                    runOnUiThread {
                                        Toast.makeText(
                                            this@MainActivity,
                                            if (res.ok) "已通过 Shizuku 一键授予全部权限" else "Shizuku 授权失败：${res.stderr}",
                                            Toast.LENGTH_LONG,
                                        ).show()
                                        pushStorageStatusToWebView(StoragePermissionManager.buildStatusJson(this@MainActivity))
                                    }
                                }
                            } else {
                                runOnUiThread {
                                    Toast.makeText(this@MainActivity, "Shizuku 授权被拒绝", Toast.LENGTH_SHORT).show()
                                }
                            }
                        }
                        cbRef[0] = cb
                        ShizukuPrivilegeBridge.addPermissionResultListener(cb)
                        ShizukuPrivilegeBridge.requestPermission()
                    } else {
                        startActivity(Intent(this@MainActivity, ShizukuPermissionActivity::class.java))
                    }
                }
            },
            onSetTheme = { theme ->
                runOnUiThread { applySystemBarTheme(theme) }
            },
            onPickMedia = {
                runOnUiThread { launchMediaPicker() }
            },
            onSaveRelayConfig = { cfg ->
                EndpointStore.saveRelayConfigJson(this@MainActivity, cfg)
            },
            onClearRelayConfig = {
                EndpointStore.clearRelayConfig(this@MainActivity)
            },
            onOpenRelaySheet = {
                runOnUiThread { loadOfflineOriginAndOpenRelay(openSheet = true) }
            },
            onOtaRelayChunk = { obj ->
                AppUpdater.handleRelayChunk(this@MainActivity, obj)
            },
            onOtaRelayComplete = { obj ->
                AppUpdater.handleRelayComplete(this@MainActivity, webView, obj)
            },
            onOtaRelayError = { obj ->
                AppUpdater.handleRelayError(this@MainActivity, obj)
            },
        )
        webView.addJavascriptInterface(bridge, "HumanAgentAndroid")

        webView.webViewClient = object : WebViewClient() {
            override fun shouldInterceptRequest(
                view: WebView?,
                request: WebResourceRequest?,
            ): WebResourceResponse? {
                val reqUrl = request?.url?.toString() ?: return null
                if (!reqUrl.startsWith(OFFLINE_ORIGIN)) return null
                val rawRel = reqUrl.removePrefix(OFFLINE_ORIGIN).substringBefore('?').substringBefore('#')
                val relPath = if (rawRel.isBlank() || rawRel == "/") "index.html" else rawRel.trimStart('/')
                if (relPath.contains("..")) {
                    return WebResourceResponse("text/plain", "utf-8", 404, "Not Found", emptyMap(), null)
                }
                val ext = relPath.substringAfterLast('.', "").lowercase()
                val mime = when (ext) {
                    "html" -> "text/html"
                    "css" -> "text/css"
                    "js", "mjs" -> "application/javascript"
                    "wasm" -> "application/wasm"
                    "json" -> "application/json"
                    "svg" -> "image/svg+xml"
                    "png" -> "image/png"
                    "jpg", "jpeg" -> "image/jpeg"
                    "webp" -> "image/webp"
                    else -> "application/octet-stream"
                }
                return runCatching {
                    val stream = assets.open("ui/v2/$relPath")
                    val encoding = if (ext in setOf("html", "css", "js", "mjs", "json", "svg")) "utf-8" else null
                    WebResourceResponse(
                        mime,
                        encoding,
                        200,
                        "OK",
                        mapOf(
                            "Cache-Control" to "no-store",
                            "Access-Control-Allow-Origin" to "*",
                        ),
                        stream,
                    )
                }.getOrElse {
                    WebResourceResponse("text/plain", "utf-8", 404, "Not Found", emptyMap(), null)
                }
            }

            override fun onPageStarted(view: WebView?, url: String?, favicon: android.graphics.Bitmap?) {
                super.onPageStarted(view, url, favicon)
                // Web-side endpoint failover may navigate to another LAN/Tailscale origin; keep
                // the native activeEndpoint/bootstrap in sync so later bridge actions target it.
                // Never overwrite activeEndpoint with the virtual offline origin.
                runCatching {
                    val parsed = Uri.parse(url)
                    if (url != null && url.startsWith(OFFLINE_ORIGIN)) {
                        offlineOriginActive = true
                        showingLocalStatusPage = false
                        return@runCatching
                    }
                    offlineOriginActive = false
                    val explicit = parsed.getQueryParameter("daemon")?.trimEnd('/')
                    val base = when {
                        !explicit.isNullOrBlank() && explicit.startsWith("http") -> explicit
                        parsed.scheme == "http" || parsed.scheme == "https" -> "${parsed.scheme}://${parsed.authority}"
                        else -> ""
                    }
                    if (base.isNotEmpty()) {
                        showingLocalStatusPage = false
                        if (base == EndpointStore.LOCAL_ENDPOINT) {
                            localUiLoaded = true
                        }
                        if (base != activeEndpoint) {
                            activeEndpoint = base
                            EndpointStore.saveActive(this@MainActivity, base)
                        }
                    }
                }
                if (activeEndpoint.isNotEmpty()) {
                    view?.evaluateJavascript(bootstrapJsForCurrentState(), null)
                }
            }

            override fun onPageFinished(view: WebView?, url: String?) {
                super.onPageFinished(view, url)
                val parsed = runCatching { Uri.parse(url) }.getOrNull()
                if (url != null && !url.startsWith(OFFLINE_ORIGIN) && (parsed?.scheme == "http" || parsed?.scheme == "https")) {
                    cancelRemoteLoadWatchdog()
                    showingLocalStatusPage = false
                    localUiLoaded = true
                } else if (url != null && url.startsWith(OFFLINE_ORIGIN)) {
                    showingLocalStatusPage = false
                    localUiLoaded = true
                }
                if (activeEndpoint.isNotEmpty()) {
                    view?.evaluateJavascript(bootstrapJsForCurrentState(), null)
                    pushLocalKernelStatusToWebView(currentLocalKernelStatus())
                    pushStorageStatusToWebView(StoragePermissionManager.buildStatusJson(this@MainActivity))
                    if (activeEndpoint != EndpointStore.LOCAL_ENDPOINT) {
                        // Learn all host candidate endpoints (Tailscale + LAN) from /api/meta for future network switches
                        refreshCandidateEndpointsAsync(activeEndpoint)
                        // Re-sync any cached WiFi APK update pill & trigger silent WiFi-only latest check
                        AppUpdater.notifyWebViewUpdateReady(view)
                        AppUpdater.checkForUpdate(this@MainActivity, activeEndpoint, silent = true, webView = view)
                    } else {
                        AppUpdater.notifyWebViewUpdateReady(view)
                    }
                    if (pendingFocusCeo) {
                        pendingFocusCeo = false
                        view?.evaluateJavascript("window.__HA_FOCUS_CEO__ && window.__HA_FOCUS_CEO__()", null)
                    }
                    flushPendingSharedPayload(view)
                }
            }

            override fun onReceivedError(
                view: WebView?,
                request: WebResourceRequest?,
                error: WebResourceError?,
            ) {
                if (request?.isForMainFrame == true) {
                    cancelRemoteLoadWatchdog()
                    val desc = error?.description?.toString() ?: "无法连接节点"
                    if (activeEndpoint == EndpointStore.LOCAL_ENDPOINT) {
                        localUiLoaded = false
                        renderLocalKernelStatusPage(currentLocalKernelStatus(), desc)
                    } else {
                        // Automatically race alternate saved remote endpoints (e.g. LAN -> Tailscale) before showing error
                        tryAutoFailover(failedUrl = activeEndpoint, errorDesc = desc)
                    }
                }
            }
        }

        webView.webChromeClient = object : WebChromeClient() {
            override fun onShowFileChooser(
                webView: WebView?,
                filePathCallback: ValueCallback<Array<Uri>>?,
                fileChooserParams: FileChooserParams?,
            ): Boolean {
                this@MainActivity.filePathCallback?.onReceiveValue(null)
                this@MainActivity.filePathCallback = filePathCallback
                val intent = fileChooserParams?.createIntent() ?: Intent(Intent.ACTION_GET_CONTENT).apply {
                    type = "image/*"
                    putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
                }
                return runCatching {
                    fileChooserLauncher.launch(intent)
                    true
                }.getOrElse {
                    this@MainActivity.filePathCallback = null
                    false
                }
            }
        }

        root.addView(webView)
        setContentView(root)
        applySystemBarTheme("dark")
        ViewCompat.requestApplyInsets(root)

        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                webView.evaluateJavascript(
                    "(function(){ return window.__HA_HANDLE_ANDROID_BACK__ ? window.__HA_HANDLE_ANDROID_BACK__() : 'exit'; })()",
                ) { raw ->
                    val result = raw?.trim()?.removeSurrounding("\"") ?: "exit"
                    if (result == "exit") {
                        finish()
                    }
                }
            }
        })

        registerKernelStateReceiver()
        registerNetworkSwitchWatcher()
        startLocalKernelService()

        if (PermissionSetupActivity.shouldLaunchOnStartup(this)) {
            startActivity(Intent(this, PermissionSetupActivity::class.java))
        }

        activeEndpoint = EndpointStore.loadActive(this)
        if (!EndpointStore.hasExplicitSelection(this)) {
            loadOfflineOriginAndOpenRelay(openSheet = false)
        } else if (activeEndpoint == EndpointStore.LOCAL_ENDPOINT) {
            connectLocalEndpointOrShowStatus()
        } else {
            val remoteCandidates = (listOf(activeEndpoint) + EndpointStore.loadCandidates(this))
                .filter { it.isNotBlank() && it != EndpointStore.LOCAL_ENDPOINT }
                .distinct()
            renderConnectingPage(activeEndpoint)
            probeAndConnectBest(remoteCandidates, fallbackUrl = activeEndpoint)
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        if (intent.getBooleanExtra(CeoFloatingService.EXTRA_FOCUS_CEO, false)) {
            pendingFocusCeo = false
            webView.evaluateJavascript("window.__HA_FOCUS_CEO__ && window.__HA_FOCUS_CEO__()", null)
        }
        captureSharedPayload(intent)
        flushPendingSharedPayload(webView)
    }

    private fun captureSharedPayload(incoming: Intent?) {
        if (incoming == null) return
        val paths = incoming.getStringArrayListExtra(ShareReceiverActivity.EXTRA_SHARED_PATHS).orEmpty()
        val text = incoming.getStringExtra(ShareReceiverActivity.EXTRA_SHARED_TEXT).orEmpty()
        if (paths.isNotEmpty() || text.isNotEmpty()) {
            pendingSharedPaths = paths
            pendingSharedText = text
        }
    }

    override fun onResume() {
        super.onResume()
        runOnUiThread {
            if (!isFinishing && !isDestroyed) {
                webView.evaluateJavascript(
                    "window.__HA_NATIVE_LIFECYCLE__ && window.__HA_NATIVE_LIFECYCLE__.notifyForegroundResume && window.__HA_NATIVE_LIFECYCLE__.notifyForegroundResume()",
                    null,
                )
            }
        }
        if (showingLocalStatusPage && activeEndpoint == EndpointStore.LOCAL_ENDPOINT) {
            thread(name = "ha-resume-health-probe", isDaemon = true) {
                if (probeLocalHealth(1000)) {
                    runOnUiThread {
                        if (!isFinishing && !isDestroyed && showingLocalStatusPage && activeEndpoint == EndpointStore.LOCAL_ENDPOINT) {
                            val running = LocalKernelService.buildStatusJson(
                                state = LocalKernelService.STATE_RUNNING,
                                detail = "Local kernel running on ${EndpointStore.LOCAL_ENDPOINT}",
                                binaryPath = LocalKernelService.kernelBinaryFile(this@MainActivity).absolutePath,
                            )
                            localKernelStatus = running
                            showingLocalStatusPage = false
                            webView.loadUrl(EndpointStore.LOCAL_ENDPOINT)
                        }
                    }
                }
            }
        }
    }

    private fun applySystemBarTheme(theme: String) {
        val isLight = theme.equals("light", ignoreCase = true)
        val colorHex = if (isLight) "#F5F5F2" else "#0D0F11"
        val bg = Color.parseColor(colorHex)
        @Suppress("DEPRECATION")
        window.statusBarColor = bg
        @Suppress("DEPRECATION")
        window.navigationBarColor = bg
        WindowInsetsControllerCompat(window, window.decorView).apply {
            isAppearanceLightStatusBars = isLight
            isAppearanceLightNavigationBars = isLight
        }
        if (::rootView.isInitialized) {
            rootView.setBackgroundColor(bg)
        }
        if (::webView.isInitialized) {
            webView.setBackgroundColor(bg)
        }
    }

    private fun launchMediaPicker() {
        filePathCallback?.onReceiveValue(null)
        filePathCallback = null
        val intent = Intent(Intent.ACTION_GET_CONTENT).apply {
            type = "*/*"
            addCategory(Intent.CATEGORY_OPENABLE)
            putExtra(Intent.EXTRA_MIME_TYPES, arrayOf("image/*", "video/*", "application/pdf", "text/*"))
            putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
        }
        runCatching { fileChooserLauncher.launch(intent) }
            .onFailure {
                Toast.makeText(this, "无法打开文件选择器：${it.message}", Toast.LENGTH_SHORT).show()
            }
    }

    private fun flushPendingSharedPayload(targetWebView: WebView?) {
        if (targetWebView == null) return
        if (showingLocalStatusPage || !localUiLoaded) return
        if (pendingSharedPaths.isEmpty() && pendingSharedText.isEmpty()) return
        val isRemote = activeEndpoint != EndpointStore.LOCAL_ENDPOINT
        val payload = JSONObject().apply {
            val arr = org.json.JSONArray()
            pendingSharedPaths.forEach { arr.put(it) }
            put("paths", arr)
            put("text", pendingSharedText)
            if (isRemote) {
                put("remoteEndpoint", true)
            }
        }
        targetWebView.evaluateJavascript(
            "(function(){ if (typeof window.__haOnAndroidSharedFiles === 'function') { window.__haOnAndroidSharedFiles(${payload}); return 'ok'; } return 'missing'; })()",
        ) { raw ->
            val result = raw?.trim()?.removeSurrounding("\"")
            if (result == "ok") {
                pendingSharedPaths = emptyList()
                pendingSharedText = ""
            }
        }
    }

    override fun onDestroy() {
        cancelRemoteLoadWatchdog()
        kernelStateReceiver?.let { receiver ->
            runCatching { unregisterReceiver(receiver) }
        }
        kernelStateReceiver = null
        networkCallback?.let { cb ->
            runCatching {
                val cm = getSystemService(ConnectivityManager::class.java)
                cm?.unregisterNetworkCallback(cb)
            }
        }
        networkCallback = null
        super.onDestroy()
    }

    private fun bootstrapJsForCurrentState(): String {
        val entries = EndpointStore.loadBootstrapEndpoints(this)
        val versionName = runCatching { AppUpdater.currentVersionName(this) }.getOrDefault("")
        val versionCode = runCatching { AppUpdater.currentVersionCode(this) }.getOrDefault(0L)
        val relayCfg = EndpointStore.loadRelayConfigJson(this)
        return NativeBridge.bootstrapJs(
            activeEndpoint = activeEndpoint,
            endpoints = entries,
            appVersionName = versionName,
            appVersionCode = versionCode,
            floatingWindowActive = CeoFloatingService.isRunning,
            vscreenRunning = VScreenService.isRunning,
            vscreenPreviewActive = VScreenPreviewOverlay.isShowing,
            offlineOrigin = offlineOriginActive,
            ztermRelay = relayCfg,
        )
    }

    private fun currentLocalKernelStatus(): JSONObject {
        val persisted = LocalKernelService.readPersistedStatus(this)
        val curUpdated = localKernelStatus.optLong("updatedAt", 0L)
        val fileUpdated = persisted.optLong("updatedAt", 0L)
        if (fileUpdated >= curUpdated && persisted.optString("state").isNotBlank()) {
            localKernelStatus = persisted
        }
        return localKernelStatus
    }

    private fun registerKernelStateReceiver() {
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context?, intent: Intent?) {
                if (intent?.action != LocalKernelService.ACTION_KERNEL_STATE) return
                val state = intent.getStringExtra(LocalKernelService.EXTRA_STATE)
                    ?: LocalKernelService.STATE_STOPPED
                val status = LocalKernelService.buildStatusJson(
                    state = state,
                    detail = intent.getStringExtra(LocalKernelService.EXTRA_DETAIL).orEmpty(),
                    endpoint = intent.getStringExtra(LocalKernelService.EXTRA_ENDPOINT)
                        ?: EndpointStore.LOCAL_ENDPOINT,
                    pid = intent.getIntExtra(LocalKernelService.EXTRA_PID, -1),
                    binaryPath = intent.getStringExtra(LocalKernelService.EXTRA_BINARY_PATH).orEmpty(),
                    updatedAt = intent.getLongExtra(
                        LocalKernelService.EXTRA_UPDATED_AT,
                        System.currentTimeMillis(),
                    ),
                )
                localKernelStatus = status
                pushLocalKernelStatusToWebView(status)

                if (activeEndpoint == EndpointStore.LOCAL_ENDPOINT) {
                    if (state == LocalKernelService.STATE_RUNNING) {
                        if (!localUiLoaded || showingLocalStatusPage) {
                            showingLocalStatusPage = false
                            webView.loadUrl(EndpointStore.LOCAL_ENDPOINT)
                        }
                    } else if (!localUiLoaded || showingLocalStatusPage) {
                        renderLocalKernelStatusPage(status)
                    }
                }
            }
        }
        val filter = IntentFilter(LocalKernelService.ACTION_KERNEL_STATE)
        ContextCompat.registerReceiver(this, receiver, filter, ContextCompat.RECEIVER_NOT_EXPORTED)
        kernelStateReceiver = receiver
    }

    private fun startLocalKernelService() {
        val intent = LocalKernelService.startIntent(this)
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                startForegroundService(intent)
            } else {
                startService(intent)
            }
        }.onFailure { err ->
            val fallback = LocalKernelService.buildStatusJson(
                state = LocalKernelService.STATE_FAILED,
                detail = "Unable to start local kernel service: ${err.message ?: err.javaClass.simpleName}",
                binaryPath = LocalKernelService.kernelBinaryFile(this).absolutePath,
            )
            localKernelStatus = fallback
            pushLocalKernelStatusToWebView(fallback)
        }
    }

    private fun restartLocalKernel() {
        localUiLoaded = false
        val intent = LocalKernelService.restartIntent(this)
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                startForegroundService(intent)
            } else {
                startService(intent)
            }
        }
        Toast.makeText(this, "正在重启本地内核…", Toast.LENGTH_SHORT).show()
        if (activeEndpoint == EndpointStore.LOCAL_ENDPOINT) {
            val starting = LocalKernelService.buildStatusJson(
                state = LocalKernelService.STATE_STARTING,
                detail = "Restarting local kernel on ${EndpointStore.LOCAL_ENDPOINT}",
                binaryPath = LocalKernelService.kernelBinaryFile(this).absolutePath,
            )
            localKernelStatus = starting
            renderLocalKernelStatusPage(starting)
        }
    }

    private fun requestAllFilesStorageAccess() {
        if (StoragePermissionManager.hasAllFilesAccess()) {
            pushStorageStatusToWebView(StoragePermissionManager.buildStatusJson(this))
            Toast.makeText(this, "已拥有全部文件访问权限", Toast.LENGTH_SHORT).show()
            return
        }
        val intent = StoragePermissionManager.buildManageAllFilesIntent(this)
        runCatching { storagePermissionLauncher.launch(intent) }
            .onFailure {
                Toast.makeText(this, "无法打开系统存储权限设置：${it.message}", Toast.LENGTH_LONG).show()
            }
    }

    private fun pushLocalKernelStatusToWebView(status: JSONObject) {
        val payload = status.toString()
        val js = """
            window.__HA_LOCAL_KERNEL_STATUS__ = $payload;
            window.dispatchEvent(new CustomEvent('ha:local-kernel-status', { detail: $payload }));
        """.trimIndent()
        webView.post { webView.evaluateJavascript(js, null) }
    }

    private fun pushStorageStatusToWebView(status: JSONObject) {
        val payload = status.toString()
        val js = """
            window.__HA_STORAGE_STATUS__ = $payload;
            window.dispatchEvent(new CustomEvent('ha:storage-status', { detail: $payload }));
        """.trimIndent()
        webView.post { webView.evaluateJavascript(js, null) }
    }

    private fun pushVScreenStatusToWebView(status: JSONObject) {
        val payload = status.toString()
        val js = """
            window.__HA_VSCREEN_STATUS__ = $payload;
            window.dispatchEvent(new CustomEvent('ha:vscreen-status', { detail: $payload }));
        """.trimIndent()
        webView.post { webView.evaluateJavascript(js, null) }
    }

    private fun pushSandboxStatusToWebView(status: JSONObject) {
        val payload = status.toString()
        val js = """
            window.__HA_SANDBOX_STATUS__ = $payload;
            window.dispatchEvent(new CustomEvent('ha:sandbox-status', { detail: $payload }));
        """.trimIndent()
        webView.post { webView.evaluateJavascript(js, null) }
    }

    private fun startVScreenService() {
        val intent = VScreenService.startIntent(this)
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                startForegroundService(intent)
            } else {
                startService(intent)
            }
        }
        Toast.makeText(this, "正在启动虚拟副屏服务…", Toast.LENGTH_SHORT).show()
        thread(name = "ha-vscreen-status-push", isDaemon = true) {
            Thread.sleep(600L)
            pushVScreenStatusToWebView(
                VScreenContracts.statusToJson(VScreenPrivilegeManager.buildStatusSnapshot(this)),
            )
        }
    }

    private fun stopVScreenService() {
        VScreenPreviewOverlay.hide()
        stopService(VScreenService.stopIntent(this))
        Toast.makeText(this, "已停止虚拟副屏服务", Toast.LENGTH_SHORT).show()
        pushVScreenStatusToWebView(
            VScreenContracts.statusToJson(VScreenPrivilegeManager.buildStatusSnapshot(this)),
        )
    }

    private fun toggleVScreenPreviewOverlay(explicit: Boolean?) {
        if (!Settings.canDrawOverlays(this)) {
            Toast.makeText(this, "请授予“显示在其他应用上层”权限以开启虚拟副屏预览", Toast.LENGTH_LONG).show()
            val intent = Intent(
                Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
                Uri.parse("package:$packageName"),
            )
            overlayPermissionLauncher.launch(intent)
            return
        }
        when (explicit) {
            true -> VScreenPreviewOverlay.show(this)
            false -> VScreenPreviewOverlay.hide()
            null -> VScreenPreviewOverlay.toggle(this)
        }
        pushVScreenStatusToWebView(
            VScreenContracts.statusToJson(VScreenPrivilegeManager.buildStatusSnapshot(this)),
        )
    }

    private fun connectLocalEndpointOrShowStatus() {
        cancelRemoteLoadWatchdog()
        activeEndpoint = EndpointStore.LOCAL_ENDPOINT
        EndpointStore.saveActive(this, EndpointStore.LOCAL_ENDPOINT)
        val status = currentLocalKernelStatus()
        if (status.optString("state") == LocalKernelService.STATE_RUNNING) {
            showingLocalStatusPage = false
            webView.loadUrl(EndpointStore.LOCAL_ENDPOINT)
        } else {
            renderLocalKernelStatusPage(status)
            thread(name = "ha-local-health-probe") {
                if (probeLocalHealth(1000)) {
                    runOnUiThread {
                        if (!isFinishing && !isDestroyed && activeEndpoint == EndpointStore.LOCAL_ENDPOINT) {
                            val running = LocalKernelService.buildStatusJson(
                                state = LocalKernelService.STATE_RUNNING,
                                detail = "Local kernel running on ${EndpointStore.LOCAL_ENDPOINT}",
                                binaryPath = LocalKernelService.kernelBinaryFile(this@MainActivity).absolutePath,
                            )
                            localKernelStatus = running
                            showingLocalStatusPage = false
                            webView.loadUrl(EndpointStore.LOCAL_ENDPOINT)
                        }
                    }
                }
            }
        }
    }

    private fun probeLocalHealth(timeoutMs: Int): Boolean {
        return runCatching {
            val conn = (URL(LocalKernelService.HEALTH_URL).openConnection() as HttpURLConnection).apply {
                connectTimeout = timeoutMs
                readTimeout = timeoutMs
                requestMethod = "GET"
                useCaches = false
            }
            try {
                conn.responseCode == 200
            } finally {
                conn.disconnect()
            }
        }.getOrDefault(false)
    }

    private fun updateCheckEndpoint(): String {
        if (activeEndpoint != EndpointStore.LOCAL_ENDPOINT) return activeEndpoint
        return EndpointStore.loadCandidates(this).firstOrNull { it != EndpointStore.LOCAL_ENDPOINT }
            ?: activeEndpoint
    }

    private fun registerNetworkSwitchWatcher() {
        val cm = getSystemService(ConnectivityManager::class.java) ?: return
        val cb = object : ConnectivityManager.NetworkCallback() {
            private fun notifyWebNetworkChange() {
                runOnUiThread {
                    if (!isFinishing && !isDestroyed) {
                        webView.evaluateJavascript(
                            "window.__HA_NATIVE_LIFECYCLE__ && window.__HA_NATIVE_LIFECYCLE__.notifyNetworkChange && window.__HA_NATIVE_LIFECYCLE__.notifyNetworkChange()",
                            null,
                        )
                    }
                }
            }

            override fun onAvailable(network: Network) {
                notifyWebNetworkChange()
                val cur = activeEndpoint
                if (cur.isEmpty() || cur == EndpointStore.LOCAL_ENDPOINT) return
                // Whenever WiFi becomes available, silently pre-download the latest APK if newer
                if (AppUpdater.isOnWifi(this@MainActivity)) {
                    AppUpdater.checkForUpdate(this@MainActivity, cur, silent = true, webView = webView)
                }
                val candidates = EndpointStore.loadCandidates(this@MainActivity)
                    .filter { it != EndpointStore.LOCAL_ENDPOINT }
                if (candidates.size <= 1) return
                // On network transition (Wi-Fi <-> 5G / VPN), verify current remote endpoint; failover if dead
                thread(name = "ha-net-switch") {
                    if (probeEndpointMeta(cur, 1500) == null) {
                        val best = raceCandidates(candidates, excludeUrl = cur, timeoutMs = 2200)
                        if (best != null && best != cur) {
                            runOnUiThread {
                                if (!isFinishing && !isDestroyed) {
                                    Toast.makeText(this@MainActivity, "网络已切换，自动选路至 $best", Toast.LENGTH_SHORT).show()
                                    connectEndpoint(best)
                                }
                            }
                        }
                    }
                }
            }

            override fun onLost(network: Network) {
                notifyWebNetworkChange()
            }
        }
        runCatching {
            cm.registerDefaultNetworkCallback(cb)
            networkCallback = cb
        }
    }

    private fun cancelRemoteLoadWatchdog() {
        remoteLoadGeneration += 1L
        remoteLoadTimeoutRunnable?.let { r ->
            if (::webView.isInitialized) {
                webView.removeCallbacks(r)
            }
        }
        remoteLoadTimeoutRunnable = null
    }

    private fun renderConnectingPage(targetUrl: String) {
        showingLocalStatusPage = false
        localUiLoaded = false
        val html = """
            <!doctype html>
            <html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"></head>
            <body style="margin:0;background:#0D0F11;color:#F4F4F5;font-family:sans-serif;padding:28px 22px;line-height:1.5;">
            <h2 style="margin:0 0 10px;font-size:20px;font-weight:600;">正在连接上次使用的机器…</h2>
            <p style="color:#A1A1AA;font-size:14px;word-break:break-all;margin:0 0 14px;">${escapeHtml(targetUrl)}</p>
            <p style="color:#A1A1AA;font-size:13px;margin:0 0 18px;">正在自动建立连接，如暂不可达可切换其他机器或先使用本机。</p>
            <div style="display:flex;flex-wrap:wrap;gap:10px;">
              <button onclick="HumanAgentAndroid.postCommand(JSON.stringify({action:'openRelaySheet'}))" style="min-height:42px;padding:10px 16px;border-radius:6px;border:1px solid #3F3F46;background:#FFFFFF;color:#0D0F11;font-weight:600;font-size:14px;">切换机器</button>
              <button onclick="HumanAgentAndroid.postCommand(JSON.stringify({action:'switchEndpoint',baseUrl:'${EndpointStore.LOCAL_ENDPOINT}'}))" style="min-height:42px;padding:10px 16px;border-radius:6px;border:1px solid #2E3238;background:#1A1D21;color:#F4F4F5;font-size:14px;">使用本机</button>
            </div>
            </body></html>
        """.trimIndent()
        webView.loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
    }

    private fun loadRemoteUrlWithWatchdog(normalizedUrl: String) {
        cancelRemoteLoadWatchdog()
        activeEndpoint = normalizedUrl
        EndpointStore.saveActive(this, normalizedUrl)
        floatingSnapshot = floatingSnapshot.copy(endpoint = normalizedUrl)
        CeoFloatingService.updateSnapshot(floatingSnapshot)
        showingLocalStatusPage = false
        localUiLoaded = false
        val gen = remoteLoadGeneration
        val runnable = Runnable {
            if (!isFinishing && !isDestroyed && remoteLoadGeneration == gen && activeEndpoint == normalizedUrl) {
                webView.stopLoading()
                tryAutoFailover(
                    failedUrl = normalizedUrl,
                    errorDesc = "直连加载超时（6 秒无响应，请检查 Tailscale 或改用 ZTerm 公网中继）",
                )
            }
        }
        remoteLoadTimeoutRunnable = runnable
        webView.postDelayed(runnable, 6000L)
        webView.loadUrl(normalizedUrl)
        AppUpdater.checkForUpdate(this, normalizedUrl, silent = true)
    }

    private fun probeAndConnectBest(candidates: List<String>, fallbackUrl: String) {
        val gen = remoteLoadGeneration
        thread(name = "ha-boot-probe") {
            val best = raceCandidates(candidates, excludeUrl = null, timeoutMs = 2200)
            runOnUiThread {
                if (!isFinishing && !isDestroyed && remoteLoadGeneration == gen) {
                    if (best != null) {
                        loadRemoteUrlWithWatchdog(best)
                    } else {
                        val hasRelay = EndpointStore.loadRelayConfigJson(this@MainActivity) != null
                        if (hasRelay) {
                            Toast.makeText(this@MainActivity, "直连暂不可达，已切换至 ZTerm 公网中继离线模式", Toast.LENGTH_SHORT).show()
                        }
                        loadOfflineOriginAndOpenRelay(openSheet = !hasRelay)
                    }
                }
            }
        }
    }

    private fun loadOfflineOriginAndOpenRelay(openSheet: Boolean = false) {
        cancelRemoteLoadWatchdog()
        offlineOriginActive = true
        showingLocalStatusPage = false
        localUiLoaded = true
        val url = "${OFFLINE_ORIGIN}index.html"
        webView.loadUrl(url)
        if (openSheet) {
            webView.postDelayed({
                if (!isFinishing && !isDestroyed) {
                    webView.evaluateJavascript(
                        "window.__HA_NATIVE_LIFECYCLE__ && window.__HA_NATIVE_LIFECYCLE__.openRelaySheet && window.__HA_NATIVE_LIFECYCLE__.openRelaySheet()",
                        null,
                    )
                }
            }, 600L)
        }
    }

    private fun tryAutoFailover(failedUrl: String, errorDesc: String) {
        val candidates = EndpointStore.loadCandidates(this)
            .filter { it != failedUrl && it != EndpointStore.LOCAL_ENDPOINT }
        val hasRelay = EndpointStore.loadRelayConfigJson(this) != null
        if (candidates.isEmpty() || !failoverInFlight.compareAndSet(false, true)) {
            if (hasRelay) {
                loadOfflineOriginAndOpenRelay(openSheet = false)
            } else {
                renderOfflinePage(failedUrl, errorDesc)
            }
            return
        }
        thread(name = "ha-endpoint-failover") {
            try {
                val best = raceCandidates(candidates, excludeUrl = failedUrl, timeoutMs = 2400)
                runOnUiThread {
                    if (isFinishing || isDestroyed) return@runOnUiThread
                    if (best != null) {
                        Toast.makeText(this, "原地址不可达，已自动切换至 $best", Toast.LENGTH_SHORT).show()
                        connectEndpoint(best)
                    } else if (EndpointStore.loadRelayConfigJson(this) != null) {
                        Toast.makeText(this, "直连不可达，已切换至 ZTerm 公网中继离线模式", Toast.LENGTH_SHORT).show()
                        loadOfflineOriginAndOpenRelay(openSheet = false)
                    } else {
                        renderOfflinePage(failedUrl, errorDesc)
                    }
                }
            } finally {
                failoverInFlight.set(false)
            }
        }
    }

    private fun raceCandidates(candidates: List<String>, excludeUrl: String?, timeoutMs: Int): String? {
        val list = candidates.filter { it.isNotBlank() && it != excludeUrl }.distinct()
        if (list.isEmpty()) return null
        val winner = AtomicReference<String?>(null)
        val latch = CountDownLatch(1)
        val remaining = java.util.concurrent.atomic.AtomicInteger(list.size)
        for (url in list) {
            thread(name = "ha-probe") {
                try {
                    val meta = probeEndpointMeta(url, timeoutMs)
                    if (meta != null) {
                        extractCandidateUrlsFromMeta(meta)?.let { discovered ->
                            EndpointStore.mergeCandidates(this@MainActivity, discovered)
                        }
                        if (winner.compareAndSet(null, url)) {
                            latch.countDown()
                        }
                    }
                } finally {
                    if (remaining.decrementAndGet() == 0) {
                        latch.countDown()
                    }
                }
            }

        }
        runCatching { latch.await(timeoutMs.toLong() + 300L, TimeUnit.MILLISECONDS) }
        return winner.get()
    }

    private fun probeEndpointMeta(baseUrl: String, timeoutMs: Int): JSONObject? {
        return runCatching {
            val conn = (URL("${baseUrl.trimEnd('/')}/api/meta").openConnection() as HttpURLConnection).apply {
                connectTimeout = timeoutMs
                readTimeout = timeoutMs
                requestMethod = "GET"
                useCaches = false
            }
            try {
                if (conn.responseCode != 200) return@runCatching null
                val body = conn.inputStream.bufferedReader().use { it.readText() }
                val obj = JSONObject(body)
                if (obj.optBoolean("ok", false)) obj else null
            } finally {
                conn.disconnect()
            }
        }.getOrNull()
    }

    private fun extractCandidateUrlsFromMeta(meta: JSONObject): List<String>? {
        val out = ArrayList<String>()
        meta.optString("advertiseUrl", "").takeIf { it.isNotBlank() }?.let { out.add(it) }
        val arr = meta.optJSONArray("candidateEndpoints")
        if (arr != null) {
            for (i in 0 until arr.length()) {
                val u = arr.optString(i, "")
                if (u.isNotBlank()) out.add(u)
            }
        }
        return if (out.isEmpty()) null else out
    }

    private fun refreshCandidateEndpointsAsync(baseUrl: String) {
        thread(name = "ha-meta-sync") {
            val meta = probeEndpointMeta(baseUrl, 2500) ?: return@thread
            extractCandidateUrlsFromMeta(meta)?.let { discovered ->
                EndpointStore.mergeCandidates(this@MainActivity, discovered)
            }
        }
    }

    private fun escapeHtml(text: String): String = text
        .replace("&", "&amp;")
        .replace("<", "&lt;")
        .replace(">", "&gt;")
        .replace("\"", "&quot;")

    private fun renderLocalKernelStatusPage(status: JSONObject, extraError: String = "") {
        showingLocalStatusPage = true
        val state = status.optString("state", LocalKernelService.STATE_STARTING)
        val detail = status.optString("detail", "")
        val heading = when (state) {
            LocalKernelService.STATE_RUNNING -> "本地内核已就绪"
            LocalKernelService.STATE_MISSING_BINARY -> "尚未打包本地内核"
            LocalKernelService.STATE_FAILED -> "本地内核启动失败"
            LocalKernelService.STATE_STOPPED -> "本地内核已停止"
            else -> "正在启动本地内核…"
        }
        val subtitle = when (state) {
            LocalKernelService.STATE_MISSING_BINARY ->
                "当前安装包未包含 libhumanagent_kernel.so，可先切换至远端节点使用。"
            LocalKernelService.STATE_FAILED ->
                escapeHtml(extraError.ifBlank { detail.ifBlank { "请重试启动或切换远端节点。" } })
            else ->
                escapeHtml(detail.ifBlank { "正在拉起本机 ${EndpointStore.LOCAL_ENDPOINT} 服务…" })
        }
        val storageNote = if (StoragePermissionManager.hasAllFilesAccess()) {
            "外部存储权限：已授权"
        } else {
            "外部存储权限：未授权（仅私有工作区可读写）"
        }
        val html = """
            <!doctype html>
            <html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"></head>
            <body style="margin:0;background:#0D0F11;color:#F4F4F5;font-family:sans-serif;padding:28px 22px;line-height:1.5;">
            <h2 style="margin:0 0 10px;font-size:20px;font-weight:600;">$heading</h2>
            <p style="color:#A1A1AA;font-size:14px;word-break:break-all;margin:0 0 10px;">${EndpointStore.LOCAL_ENDPOINT_LABEL} (${EndpointStore.LOCAL_ENDPOINT})</p>
            <p style="color:#D4D4D8;font-size:14px;word-break:break-all;margin:0 0 8px;">$subtitle</p>
            <p style="color:#71717A;font-size:12px;margin:0 0 20px;">$storageNote</p>
            <div style="display:flex;flex-wrap:wrap;gap:10px;">
              <button onclick="HumanAgentAndroid.postCommand(JSON.stringify({action:'restartLocalDaemon'}))" style="min-height:42px;padding:10px 16px;border-radius:10px;border:1px solid #3F3F46;background:#FFFFFF;color:#0D0F11;font-weight:600;font-size:14px;">重试启动</button>
              <button onclick="HumanAgentAndroid.postCommand(JSON.stringify({action:'openEndpointPicker'}))" style="min-height:42px;padding:10px 16px;border-radius:10px;border:1px solid #2E3238;background:#1A1D21;color:#F4F4F5;font-size:14px;">切换远端节点</button>
              <button onclick="HumanAgentAndroid.postCommand(JSON.stringify({action:'requestStoragePermission'}))" style="min-height:42px;padding:10px 16px;border-radius:10px;border:1px solid #2E3238;background:#1A1D21;color:#D4D4D8;font-size:14px;">存储权限</button>
            </div>
            </body></html>
        """.trimIndent()
        webView.loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
    }

    private fun renderOfflinePage(endpoint: String, desc: String) {
        cancelRemoteLoadWatchdog()
        showingLocalStatusPage = false
        val candidates = EndpointStore.loadCandidates(this)
            .filter { it != EndpointStore.LOCAL_ENDPOINT }
        val targetJs = JSONObject.quote(endpoint)
        val candHtml = if (candidates.size > 1) {
            "<p style=\"color:#a3a3a3;font-size:12px;\">已自动探测远端候选地址（${escapeHtml(candidates.joinToString("、"))}）均暂不可达。</p>"
        } else {
            ""
        }
        val html = """
            <!doctype html>
            <html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"></head>
            <body style="margin:0;background:#0D0F11;color:#F4F4F5;font-family:sans-serif;padding:28px 22px;line-height:1.5;">
            <h2 style="margin:0 0 10px;font-size:20px;font-weight:600;">上次连接的机器暂不可达</h2>
            <p style="color:#A1A1AA;font-size:14px;word-break:break-all;margin:0 0 10px;">${escapeHtml(endpoint)}<br/>${escapeHtml(desc)}</p>
            $candHtml
            <p style="color:#A1A1AA;font-size:13px;margin:0 0 18px;">正在后台等待恢复，你可以切换其他可用机器或先使用本机。</p>
            <div style="display:flex;flex-wrap:wrap;gap:10px;">
              <button onclick="HumanAgentAndroid.postCommand(JSON.stringify({action:'openRelaySheet'}))" style="min-height:42px;padding:10px 16px;border-radius:6px;border:1px solid #3F3F46;background:#FFFFFF;color:#0D0F11;font-weight:600;font-size:14px;">切换机器</button>
              <button onclick="HumanAgentAndroid.postCommand(JSON.stringify({action:'switchEndpoint',baseUrl:'${EndpointStore.LOCAL_ENDPOINT}'}))" style="min-height:42px;padding:10px 16px;border-radius:6px;border:1px solid #2E3238;background:#1A1D21;color:#F4F4F5;font-size:14px;">使用本机</button>
              <button onclick="window.__haRetryRemote && window.__haRetryRemote()" style="min-height:42px;padding:10px 16px;border-radius:6px;border:1px solid #2E3238;background:#1A1D21;color:#F4F4F5;font-size:14px;">重试</button>
            </div>
            <script>
              const haTarget = $targetJs;
              window.__haRetryRemote = () => window.location.replace(haTarget);
              async function haAutoReconnect() {
                try {
                  const probeUrl = haTarget.replace(/\/+$/, '') + '/api/meta';
                  await fetch(probeUrl, { mode: 'no-cors', cache: 'no-store' });
                  window.__haRetryRemote();
                  return;
                } catch (e) {}
                setTimeout(haAutoReconnect, 3000);
              }
              setTimeout(haAutoReconnect, 3000);
            </script>
            </body></html>
        """.trimIndent()
        webView.loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
    }

    private fun connectEndpoint(normalizedUrl: String) {
        cancelRemoteLoadWatchdog()
        activeEndpoint = normalizedUrl
        EndpointStore.saveActive(this, normalizedUrl)
        floatingSnapshot = floatingSnapshot.copy(endpoint = normalizedUrl)
        CeoFloatingService.updateSnapshot(floatingSnapshot)
        if (normalizedUrl == EndpointStore.LOCAL_ENDPOINT) {
            localUiLoaded = false
            connectLocalEndpointOrShowStatus()
            return
        }
        renderConnectingPage(normalizedUrl)
        val gen = remoteLoadGeneration
        thread(name = "ha-connect-probe") {
            val meta = probeEndpointMeta(normalizedUrl, 2500)
            runOnUiThread {
                if (!isFinishing && !isDestroyed && remoteLoadGeneration == gen && activeEndpoint == normalizedUrl) {
                    if (meta != null) {
                        extractCandidateUrlsFromMeta(meta)?.let { discovered ->
                            EndpointStore.mergeCandidates(this@MainActivity, discovered)
                        }
                        loadRemoteUrlWithWatchdog(normalizedUrl)
                    } else {
                        tryAutoFailover(
                            failedUrl = normalizedUrl,
                            errorDesc = "节点 2.5 秒内无响应，请检查 Tailscale 或改用 ZTerm 公网中继",
                        )
                    }
                }
            }
        }
    }

    private fun showEndpointDialog() {
        val entries = EndpointStore.loadBootstrapEndpoints(this)
        val labels = (listOf("ZTerm 公网中继登录 / 选节点（免 Tailscale）") + entries.map { entry ->
            val activeMark = if (entry.baseUrl == activeEndpoint) " ✓" else ""
            if (entry.baseUrl == EndpointStore.LOCAL_ENDPOINT) {
                "${entry.label} (${entry.baseUrl})$activeMark"
            } else {
                "${entry.baseUrl}$activeMark"
            }
        }).toTypedArray()

        val floatLabel = if (CeoFloatingService.isRunning) "关闭全局悬浮球" else "开启全局悬浮球"
        AlertDialog.Builder(this)
            .setTitle("选择 HumanAgent 节点")
            .setItems(labels) { _, which ->
                if (which == 0) {
                    loadOfflineOriginAndOpenRelay(openSheet = true)
                } else {
                    connectEndpoint(entries[which - 1].baseUrl)
                }
            }
            .setPositiveButton("输入远端地址") { _, _ ->
                showManualEndpointInputDialog()
            }
            .setNeutralButton(floatLabel) { _, _ ->
                if (CeoFloatingService.isRunning) stopCeoFloatingService() else enableOrRequestCeoFloating()
            }
            .setNegativeButton("取消", null)
            .show()
    }

    private fun showManualEndpointInputDialog() {
        val input = EditText(this).apply {
            hint = "如 100.66.1.82 或 192.168.1.8:10086"
            setText(if (activeEndpoint == EndpointStore.LOCAL_ENDPOINT) "" else activeEndpoint)
            setSingleLine(true)
        }
        AlertDialog.Builder(this)
            .setTitle("连接远端 HumanAgent 节点")
            .setView(input)
            .setPositiveButton("连接") { _, _ ->
                val norm = EndpointStore.normalize(input.text?.toString())
                if (norm != null) connectEndpoint(norm)
            }
            .setNegativeButton("取消", null)
            .show()
    }

    private fun enableOrRequestCeoFloating() {
        if (!Settings.canDrawOverlays(this)) {
            Toast.makeText(this, "请在系统设置中允许显示在其他应用上层", Toast.LENGTH_SHORT).show()
            val intent = Intent(
                Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
                Uri.parse("package:$packageName"),
            )
            overlayPermissionLauncher.launch(intent)
            return
        }
        startCeoFloatingService()
    }

    private fun startCeoFloatingService() {
        if (floatingSnapshot.endpoint.isEmpty() && activeEndpoint.isNotEmpty()) {
            floatingSnapshot = floatingSnapshot.copy(endpoint = activeEndpoint)
        }
        CeoFloatingService.updateSnapshot(floatingSnapshot)
        val intent = Intent(this, CeoFloatingService::class.java)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            startForegroundService(intent)
        } else {
            startService(intent)
        }
        Toast.makeText(this, "已开启 CEO 全局悬浮球", Toast.LENGTH_SHORT).show()
    }

    private fun stopCeoFloatingService() {
        stopService(Intent(this, CeoFloatingService::class.java))
        Toast.makeText(this, "已关闭 CEO 全局悬浮球", Toast.LENGTH_SHORT).show()
    }

    private fun ensureNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val mgr = getSystemService(NotificationManager::class.java)
            val channel = NotificationChannel(
                "humanagent_events",
                "HumanAgent 通知",
                NotificationManager.IMPORTANCE_DEFAULT,
            )
            mgr?.createNotificationChannel(channel)
        }
    }

    private fun postNotification(title: String, body: String) {
        val notif = NotificationCompat.Builder(this, "humanagent_events")
            .setSmallIcon(android.R.drawable.ic_dialog_info)
            .setContentTitle(title.ifBlank { "HumanAgent" })
            .setContentText(body)
            .setAutoCancel(true)
            .build()
        val mgr = getSystemService(NotificationManager::class.java)
        mgr?.notify((System.currentTimeMillis() and 0x7fffffff).toInt(), notif)
    }
}
