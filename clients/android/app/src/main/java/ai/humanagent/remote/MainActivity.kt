package ai.humanagent.remote

import android.annotation.SuppressLint
import android.app.AlertDialog
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.view.ViewGroup
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.EditText
import android.widget.FrameLayout
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.NotificationCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat

class MainActivity : AppCompatActivity() {
    private lateinit var webView: WebView
    private var activeEndpoint: String = ""
    private var filePathCallback: ValueCallback<Array<Uri>>? = null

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
        ensureNotificationChannel()

        // Standard edge-to-edge system bar protection: dark status/nav bars with light icons,
        // and explicit WindowInsets padding on root so content NEVER collides with status bar,
        // display cutout, navigation gesture bar, or soft keyboard.
        WindowCompat.setDecorFitsSystemWindows(window, false)
        @Suppress("DEPRECATION")
        window.statusBarColor = Color.parseColor("#111113")
        @Suppress("DEPRECATION")
        window.navigationBarColor = Color.parseColor("#111113")
        WindowInsetsControllerCompat(window, window.decorView).apply {
            isAppearanceLightStatusBars = false
            isAppearanceLightNavigationBars = false
        }

        val root = FrameLayout(this).apply {
            setBackgroundColor(Color.parseColor("#111113"))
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
            setBackgroundColor(Color.parseColor("#111113"))
            settings.javaScriptEnabled = true
            settings.domStorageEnabled = true
            settings.allowFileAccess = true
            settings.useWideViewPort = true
            settings.loadWithOverviewMode = true
            settings.cacheMode = android.webkit.WebSettings.LOAD_DEFAULT
            settings.mixedContentMode = android.webkit.WebSettings.MIXED_CONTENT_COMPATIBILITY_MODE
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
                    AppUpdater.checkForUpdate(this@MainActivity, activeEndpoint, silent = false)
                }
            },
        )
        webView.addJavascriptInterface(bridge, "HumanAgentAndroid")

        webView.webViewClient = object : WebViewClient() {
            override fun onPageStarted(view: WebView?, url: String?, favicon: android.graphics.Bitmap?) {
                super.onPageStarted(view, url, favicon)
                if (activeEndpoint.isNotEmpty()) {
                    view?.evaluateJavascript(NativeBridge.bootstrapJs(activeEndpoint), null)
                }
            }

            override fun onPageFinished(view: WebView?, url: String?) {
                super.onPageFinished(view, url)
                if (activeEndpoint.isNotEmpty()) {
                    view?.evaluateJavascript(NativeBridge.bootstrapJs(activeEndpoint), null)
                }
            }

            override fun onReceivedError(
                view: WebView?,
                request: WebResourceRequest?,
                error: WebResourceError?,
            ) {
                if (request?.isForMainFrame == true) {
                    val desc = error?.description?.toString() ?: "无法连接节点"
                    val html = """
                        <html><body style="background:#111113;color:#e2e8f0;font-family:sans-serif;padding:28px;">
                        <h3 style="margin:0 0 10px;">无法连接远端节点</h3>
                        <p style="color:#94a3b8;font-size:14px;word-break:break-all;">${activeEndpoint}<br/>$desc</p>
                        <p style="color:#94a3b8;font-size:13px;">请确认宿主机 humanagent-rs 已启动且局域网 / Tailscale 可达。</p>
                        <div style="display:flex;gap:10px;margin-top:16px;">
                          <button onclick="HumanAgentAndroid.openEndpointPicker()" style="padding:8px 14px;border-radius:8px;border:1px solid #334155;background:#1e293b;color:#f8fafc;font-size:13px;">切换节点</button>
                          <button onclick="location.reload()" style="padding:8px 14px;border-radius:8px;border:1px solid #334155;background:#1e293b;color:#f8fafc;font-size:13px;">重新连接</button>
                        </div>
                        </body></html>
                    """.trimIndent()
                    view?.loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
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

        val saved = EndpointStore.loadActive(this)
        if (saved != null) {
            connectEndpoint(saved)
        } else {
            showEndpointDialog()
        }
    }

    private fun connectEndpoint(normalizedUrl: String) {
        activeEndpoint = normalizedUrl
        EndpointStore.saveActive(this, normalizedUrl)
        webView.loadUrl(normalizedUrl)
        AppUpdater.checkForUpdate(this, normalizedUrl, silent = true)
    }

    private fun showEndpointDialog() {
        val input = EditText(this).apply {
            hint = "如 100.64.1.5 或 192.168.1.8:10086"
            setText(activeEndpoint)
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
