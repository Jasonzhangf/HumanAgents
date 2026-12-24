package ai.humanagent.remote

import android.annotation.SuppressLint
import android.app.AlertDialog
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Intent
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
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.NotificationCompat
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
    private lateinit var webView: WebView
    private var activeEndpoint: String = ""
    private var filePathCallback: ValueCallback<Array<Uri>>? = null
    private val failoverInFlight = AtomicBoolean(false)
    private var networkCallback: ConnectivityManager.NetworkCallback? = null
    private var pendingFocusCeo: Boolean = false
    private var floatingSnapshot: CeoFloatingSnapshot = CeoFloatingSnapshot()

    private val overlayPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult()
    ) {
        if (Settings.canDrawOverlays(this)) {
            startCeoFloatingService()
        } else {
            Toast.makeText(this, "请授予“显示在其他应用上层”权限以启用 CEO 全局悬浮球", Toast.LENGTH_LONG).show()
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
        ensureNotificationChannel()

        // Standard edge-to-edge system bar protection: dark status/nav bars with light icons,
        // and explicit WindowInsets padding on root so content NEVER collides with status bar,
        // display cutout, navigation gesture bar, or soft keyboard.
        WindowCompat.setDecorFitsSystemWindows(window, false)
        @Suppress("DEPRECATION")
        window.statusBarColor = Color.parseColor("#000000")
        @Suppress("DEPRECATION")
        window.navigationBarColor = Color.parseColor("#000000")
        WindowInsetsControllerCompat(window, window.decorView).apply {
            isAppearanceLightStatusBars = false
            isAppearanceLightNavigationBars = false
        }

        val root = FrameLayout(this).apply {
            setBackgroundColor(Color.parseColor("#000000"))
            layoutParams = ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
        }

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
            setBackgroundColor(Color.parseColor("#000000"))
            settings.javaScriptEnabled = true
            settings.domStorageEnabled = true
            settings.allowFileAccess = true
            settings.useWideViewPort = true
            settings.loadWithOverviewMode = true
            settings.cacheMode = android.webkit.WebSettings.LOAD_NO_CACHE
            settings.mixedContentMode = android.webkit.WebSettings.MIXED_CONTENT_COMPATIBILITY_MODE
            settings.setSupportZoom(false)
            settings.builtInZoomControls = false
            settings.displayZoomControls = false
        }

        val bridge = NativeBridge(
            onNotify = { title, body -> runOnUiThread { postNotification(title, body) } },
            onSwitchEndpoint = { url -> runOnUiThread { connectEndpoint(url) } },
            onOpenEndpointPicker = { runOnUiThread { showEndpointDialog() } },
            onOpenExternal = { url ->
                runOnUiThread {
                    runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url))) }
                }
            },
            onCheckUpdate = {
                runOnUiThread {
                    AppUpdater.checkForUpdate(this@MainActivity, activeEndpoint, silent = false, webView = webView)
                }
            },
            onInstallDownloadedUpdate = {
                runOnUiThread {
                    AppUpdater.installDownloadedUpdate(this@MainActivity)
                }
            },
            onSyncCeoFloatingState = { obj ->
                val updated = CeoFloatingState.fromBridgeJson(obj, floatingSnapshot.copy(endpoint = floatingSnapshot.endpoint.ifEmpty { activeEndpoint }))
                floatingSnapshot = updated
                CeoFloatingService.updateSnapshot(updated)
            },
            onToggleGlobalFloatingWindow = { enabled ->
                runOnUiThread {
                    if (enabled) enableOrRequestCeoFloating() else stopCeoFloatingService()
                }
            },
        )
        webView.addJavascriptInterface(bridge, "HumanAgentAndroid")

        webView.webViewClient = object : WebViewClient() {
            override fun onPageStarted(view: WebView?, url: String?, favicon: android.graphics.Bitmap?) {
                super.onPageStarted(view, url, favicon)
                // Web-side endpoint failover may navigate to another LAN/Tailscale origin; keep
                // the native activeEndpoint/bootstrap in sync so later bridge actions target it.
                runCatching {
                    val parsed = android.net.Uri.parse(url)
                    val explicit = parsed.getQueryParameter("daemon")?.trimEnd('/')
                    val base = when {
                        !explicit.isNullOrBlank() && explicit.startsWith("http") -> explicit
                        parsed.scheme == "http" || parsed.scheme == "https" -> "${parsed.scheme}://${parsed.authority}"
                        else -> ""
                    }
                    if (base.isNotEmpty() && base != activeEndpoint) {
                        activeEndpoint = base
                        EndpointStore.saveActive(this@MainActivity, base)
                    }
                }
                if (activeEndpoint.isNotEmpty()) {
                    view?.evaluateJavascript(NativeBridge.bootstrapJs(activeEndpoint), null)
                }
            }

            override fun onPageFinished(view: WebView?, url: String?) {
                super.onPageFinished(view, url)
                if (activeEndpoint.isNotEmpty()) {
                    view?.evaluateJavascript(NativeBridge.bootstrapJs(activeEndpoint), null)
                    // Learn all host candidate endpoints (Tailscale + LAN) from /api/meta for future network switches
                    refreshCandidateEndpointsAsync(activeEndpoint)
                    // Re-sync any cached WiFi APK update pill & trigger silent WiFi-only latest check
                    AppUpdater.notifyWebViewUpdateReady(view)
                    AppUpdater.checkForUpdate(this@MainActivity, activeEndpoint, silent = true, webView = view)
                    if (pendingFocusCeo) {
                        pendingFocusCeo = false
                        view?.evaluateJavascript("window.__HA_FOCUS_CEO__ && window.__HA_FOCUS_CEO__()", null)
                    }
                }
            }

            override fun onReceivedError(
                view: WebView?,
                request: WebResourceRequest?,
                error: WebResourceError?,
            ) {
                if (request?.isForMainFrame == true) {
                    val desc = error?.description?.toString() ?: "无法连接节点"
                    // Automatically race alternate saved endpoints (e.g. LAN -> Tailscale) before showing error
                    tryAutoFailover(failedUrl = activeEndpoint, errorDesc = desc)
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
        ViewCompat.requestApplyInsets(root)

        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                if (webView.canGoBack()) webView.goBack() else finish()
            }
        })

        registerNetworkSwitchWatcher()

        val candidates = EndpointStore.loadCandidates(this)
        if (candidates.size > 1) {
            // Race all known LAN + Tailscale endpoints on launch so switching Wi-Fi/5G connects instantly
            probeAndConnectBest(candidates, fallbackUrl = candidates.first())
        } else if (candidates.size == 1) {
            connectEndpoint(candidates.first())
        } else {
            showEndpointDialog()
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        if (intent.getBooleanExtra(CeoFloatingService.EXTRA_FOCUS_CEO, false)) {
            pendingFocusCeo = false
            webView.evaluateJavascript("window.__HA_FOCUS_CEO__ && window.__HA_FOCUS_CEO__()", null)
        }
    }

    override fun onDestroy() {
        networkCallback?.let { cb ->
            runCatching {
                val cm = getSystemService(ConnectivityManager::class.java)
                cm?.unregisterNetworkCallback(cb)
            }
        }
        networkCallback = null
        super.onDestroy()
    }

    private fun registerNetworkSwitchWatcher() {
        val cm = getSystemService(ConnectivityManager::class.java) ?: return
        val cb = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                val cur = activeEndpoint
                if (cur.isEmpty()) return
                // Whenever WiFi becomes available, silently pre-download the latest APK if newer
                if (AppUpdater.isOnWifi(this@MainActivity)) {
                    AppUpdater.checkForUpdate(this@MainActivity, cur, silent = true, webView = webView)
                }
                val candidates = EndpointStore.loadCandidates(this@MainActivity)
                if (candidates.size <= 1) return
                // On network transition (Wi-Fi <-> 5G / VPN), verify current endpoint; failover if dead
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
        }
        runCatching {
            cm.registerDefaultNetworkCallback(cb)
            networkCallback = cb
        }
    }

    private fun probeAndConnectBest(candidates: List<String>, fallbackUrl: String) {
        thread(name = "ha-boot-probe") {
            val best = raceCandidates(candidates, excludeUrl = null, timeoutMs = 2200) ?: fallbackUrl
            runOnUiThread {
                if (!isFinishing && !isDestroyed) {
                    connectEndpoint(best)
                }
            }
        }
    }

    private fun tryAutoFailover(failedUrl: String, errorDesc: String) {
        val candidates = EndpointStore.loadCandidates(this).filter { it != failedUrl }
        if (candidates.isEmpty() || !failoverInFlight.compareAndSet(false, true)) {
            renderOfflinePage(failedUrl, errorDesc)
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

    private fun renderOfflinePage(endpoint: String, desc: String) {
        val candidates = EndpointStore.loadCandidates(this)
        val targetJs = "\"" + endpoint.replace("\\", "\\\\").replace("\"", "\\\"") + "\""
        val candHtml = if (candidates.size > 1) {
            "<p style=\"color:#a3a3a3;font-size:12px;\">已自动探测候选地址（${candidates.joinToString("、")}）均暂不可达。</p>"
        } else {
            ""
        }
        val html = """
            <html><body style="background:#000000;color:#ffffff;font-family:sans-serif;padding:28px;">
            <h3 style="margin:0 0 10px;">无法连接远端节点</h3>
            <p style="color:#a3a3a3;font-size:14px;word-break:break-all;">${endpoint}<br/>$desc</p>
            $candHtml
            <p style="color:#a3a3a3;font-size:13px;">请确认宿主机 humanagent-rs 已启动且局域网 / Tailscale 可达；连接恢复后会自动回到新版界面。</p>
            <div style="display:flex;gap:10px;margin-top:16px;">
              <button onclick="HumanAgentAndroid.openEndpointPicker()" style="padding:8px 14px;border-radius:8px;border:1px solid #2e2e2e;background:#ffffff;color:#000000;font-weight:600;font-size:13px;">切换节点</button>
              <button onclick="window.__haRetryRemote && window.__haRetryRemote()" style="padding:8px 14px;border-radius:8px;border:1px solid #2e2e2e;background:#181818;color:#ffffff;font-size:13px;">重新连接</button>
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
        activeEndpoint = normalizedUrl
        EndpointStore.saveActive(this, normalizedUrl)
        webView.loadUrl(normalizedUrl)
        AppUpdater.checkForUpdate(this, normalizedUrl, silent = true)
    }

    private fun showEndpointDialog() {
        val savedList = EndpointStore.loadCandidates(this)
        val input = EditText(this).apply {
            hint = "如 100.66.1.82 或 192.168.1.8:10086"
            setText(activeEndpoint)
            setSingleLine(true)
        }
        val builder = AlertDialog.Builder(this)
            .setTitle("连接远端 HumanAgent 节点")
            .setView(input)
            .setPositiveButton("连接") { _, _ ->
                val norm = EndpointStore.normalize(input.text?.toString())
                if (norm != null) connectEndpoint(norm)
            }
            .setNegativeButton("取消", null)
        if (savedList.size > 1) {
            builder.setNeutralButton("自动选路") { _, _ ->
                Toast.makeText(this, "正在并发探测最佳可用地址...", Toast.LENGTH_SHORT).show()
                probeAndConnectBest(savedList, fallbackUrl = activeEndpoint.ifEmpty { savedList.first() })
            }
        } else {
            val floatLabel = if (CeoFloatingService.isRunning) "关闭全局悬浮球" else "开启全局悬浮球"
            builder.setNeutralButton(floatLabel) { _, _ ->
                if (CeoFloatingService.isRunning) stopCeoFloatingService() else enableOrRequestCeoFloating()
            }
        }
        builder.show()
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
