package ai.humanagent.remote

import android.app.AlertDialog
import android.content.res.ColorStateList
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Bundle
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import android.widget.Button
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import org.json.JSONObject

/**
 * Clean-room MIT native human-takeover browser sheet hosting the live active
 * `WebView` from `AndroidBrowserEngine`. Closing or pausing detaches the WebView
 * back to the headless pool without losing cookies, login state, or DOM.
 */
class LocalBrowserActivity : AppCompatActivity() {
    companion object {
        const val EXTRA_INITIAL_URL = "initial_url"
    }

    private lateinit var urlInput: EditText
    private lateinit var progressBar: ProgressBar
    private lateinit var webContainer: FrameLayout
    private lateinit var tabCountBtn: Button
    private lateinit var uaToggleBtn: Button
    private var attachedTab: AndroidBrowserEngine.BrowserTab? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        AndroidBrowserEngine.init(this)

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
            val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
            v.setPadding(
                maxOf(bars.left, cutout.left),
                maxOf(bars.top, cutout.top),
                maxOf(bars.right, cutout.right),
                maxOf(bars.bottom, ime.bottom),
            )
            WindowInsetsCompat.CONSUMED
        }

        // Top address bar
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(8), dp(8), dp(8), dp(6))
        }
        urlInput = EditText(this).apply {
            hint = "输入网址或搜索关键词"
            setTextColor(Color.WHITE)
            setHintTextColor(Color.parseColor("#6B7280"))
            textSize = 13f
            setSingleLine(true)
            background = roundedBg("#181B20", 8)
            setPadding(dp(12), dp(6), dp(12), dp(6))
            imeOptions = EditorInfo.IME_ACTION_GO
            layoutParams = LinearLayout.LayoutParams(0, dp(44), 1f).apply { marginEnd = dp(6) }
            setOnEditorActionListener { _, actionId, _ ->
                if (actionId == EditorInfo.IME_ACTION_GO || actionId == EditorInfo.IME_ACTION_SEARCH) {
                    goToInput()
                    true
                } else {
                    false
                }
            }
        }
        val goBtn = makeBtn("前往", "#252930", "#FFFFFF", heightDp = 44) { goToInput() }
        val doneBtn = makeBtn("交回", "#FFFFFF", "#0D0F11", heightDp = 44) { finish() }.apply {
            typeface = Typeface.DEFAULT_BOLD
            (layoutParams as LinearLayout.LayoutParams).marginStart = dp(6)
        }
        bar.addView(urlInput)
        bar.addView(goBtn)
        bar.addView(doneBtn)
        root.addView(bar)

        // Thin 2dp load progress bar
        progressBar = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
            max = 100
            progress = 0
            visibility = View.INVISIBLE
            progressTintList = ColorStateList.valueOf(Color.parseColor("#60A5FA"))
            progressBackgroundTintList = ColorStateList.valueOf(Color.parseColor("#181B20"))
            layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(2))
        }
        root.addView(progressBar)

        webContainer = FrameLayout(this).apply {
            setBackgroundColor(Color.parseColor("#0D0F11"))
            layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f)
        }
        root.addView(webContainer)

        // Compact thumb-zone bottom nav bar (5 evenly spaced 44dp controls, zero clipping)
        val navBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setBackgroundColor(Color.parseColor("#0D0F11"))
            setPadding(dp(8), dp(6), dp(8), dp(6))
        }
        fun makeNavItem(label: String, fgHex: String = "#E5E7EB", marginEndDp: Int = 6, onClick: () -> Unit): Button {
            return Button(this).apply {
                text = label
                isAllCaps = false
                textSize = 12f
                maxLines = 1
                setTextColor(Color.parseColor(fgHex))
                background = roundedBg("#181B20", 8)
                setPadding(dp(4), 0, dp(4), 0)
                minWidth = 0
                minimumWidth = 0
                layoutParams = LinearLayout.LayoutParams(0, dp(44), 1f).apply {
                    marginEnd = dp(marginEndDp)
                }
                setOnClickListener { onClick() }
            }
        }
        navBar.addView(makeNavItem("←") {
            attachedTab?.webView?.let { if (it.canGoBack()) it.goBack() }
        })
        navBar.addView(makeNavItem("→") {
            attachedTab?.webView?.let { if (it.canGoForward()) it.goForward() }
        })
        navBar.addView(makeNavItem("刷新") {
            attachedTab?.webView?.reload()
        })
        uaToggleBtn = makeNavItem("移动版", "#93C5FD") {
            val cur = attachedTab?.uaProfile ?: "mobile_chrome"
            val next = if (cur == "desktop_chrome") "mobile_chrome" else "desktop_chrome"
            AndroidBrowserEngine.executeOp(this, JSONObject().put("action", "set_user_agent").put("uaProfile", next))
            uaToggleBtn.text = if (next == "desktop_chrome") "桌面版" else "移动版"
            attachedTab?.webView?.reload()
        }
        tabCountBtn = makeNavItem("1 标签", "#E5E7EB", marginEndDp = 0) { showTabsDialog() }
        navBar.addView(uaToggleBtn)
        navBar.addView(tabCountBtn)
        root.addView(navBar)

        setContentView(root)
        ViewCompat.requestApplyInsets(root)

        onBackPressedDispatcher.addCallback(
            this,
            object : OnBackPressedCallback(true) {
                override fun handleOnBackPressed() {
                    val wv = attachedTab?.webView
                    if (wv != null && wv.canGoBack()) {
                        wv.goBack()
                    } else {
                        finish()
                    }
                }
            },
        )

        val initialUrl = intent?.getStringExtra(EXTRA_INITIAL_URL)?.trim().orEmpty()
        if (initialUrl.isNotEmpty()) {
            urlInput.setText(initialUrl)
        }
    }

    override fun onResume() {
        super.onResume()
        attachTabAndBind(AndroidBrowserEngine.attachActiveWebView(this, webContainer))
        val tab = attachedTab ?: return
        val initUrl = intent?.getStringExtra(EXTRA_INITIAL_URL)?.trim().orEmpty()
        if (initUrl.isNotEmpty() && tab.url == "about:blank") {
            intent?.removeExtra(EXTRA_INITIAL_URL)
            tab.webView.loadUrl(AndroidBrowserEngine.normalizeNavigationTarget(initUrl))
        } else {
            urlInput.setText(tab.url.takeUnless { it == "about:blank" }.orEmpty())
        }
        refreshChromeLabels()
    }

    override fun onPause() {
        attachedTab?.onPageStateChanged = null
        AndroidBrowserEngine.detachTabWebView(attachedTab)
        attachedTab = null
        super.onPause()
    }

    private fun attachTabAndBind(tab: AndroidBrowserEngine.BrowserTab) {
        attachedTab?.onPageStateChanged = null
        attachedTab = tab
        tab.webView.setBackgroundColor(Color.parseColor("#0D0F11"))
        tab.onPageStateChanged = { url, _, progress, loading ->
            runOnUiThread {
                if (isFinishing || isDestroyed || attachedTab?.id != tab.id) return@runOnUiThread
                if (!urlInput.isFocused && url.isNotBlank() && url != "about:blank") {
                    urlInput.setText(url)
                }
                progressBar.progress = progress.coerceIn(0, 100)
                progressBar.visibility = if (loading && progress < 100) View.VISIBLE else View.INVISIBLE
            }
        }
    }

    private fun goToInput() {
        val raw = urlInput.text?.toString()?.trim().orEmpty()
        if (raw.isEmpty()) return
        val target = AndroidBrowserEngine.normalizeNavigationTarget(raw)
        urlInput.setText(target)
        urlInput.clearFocus()
        attachedTab?.webView?.loadUrl(target)
    }

    private fun refreshChromeLabels() {
        val status = AndroidBrowserEngine.getStatusJson()
        tabCountBtn.text = "${status.optInt("tabCount", 1)} 标签"
        val ua = attachedTab?.uaProfile ?: "mobile_chrome"
        uaToggleBtn.text = if (ua == "desktop_chrome") "桌面版" else "移动版"
    }

    private fun showTabsDialog() {
        val status = AndroidBrowserEngine.getStatusJson()
        val arr = status.optJSONArray("tabs") ?: return
        val labels = Array(arr.length()) { i ->
            val obj = arr.getJSONObject(i)
            val mark = if (obj.optBoolean("selected")) " ✓" else ""
            val title = obj.optCleanString("title").ifBlank { obj.optCleanString("url", "空白页") }
            "#${obj.optInt("tabId")} ${title.take(36)}$mark"
        }
        AlertDialog.Builder(this)
            .setTitle("浏览器标签页")
            .setItems(labels) { _, which ->
                val tid = arr.getJSONObject(which).optInt("tabId")
                attachedTab?.onPageStateChanged = null
                AndroidBrowserEngine.detachTabWebView(attachedTab)
                AndroidBrowserEngine.executeOp(this, JSONObject().put("action", "select_tab").put("tabId", tid))
                attachTabAndBind(AndroidBrowserEngine.attachActiveWebView(this, webContainer))
                urlInput.setText(attachedTab?.url?.takeUnless { it == "about:blank" }.orEmpty())
                refreshChromeLabels()
            }
            .setPositiveButton("新建标签") { _, _ ->
                attachedTab?.onPageStateChanged = null
                AndroidBrowserEngine.detachTabWebView(attachedTab)
                AndroidBrowserEngine.executeOp(this, JSONObject().put("action", "new_tab"))
                attachTabAndBind(AndroidBrowserEngine.attachActiveWebView(this, webContainer))
                urlInput.setText("")
                refreshChromeLabels()
                Toast.makeText(this, "已新建标签页", Toast.LENGTH_SHORT).show()
            }
            .setNegativeButton("关闭当前") { _, _ ->
                val curId = attachedTab?.id ?: return@setNegativeButton
                attachedTab?.onPageStateChanged = null
                AndroidBrowserEngine.detachTabWebView(attachedTab)
                AndroidBrowserEngine.executeOp(this, JSONObject().put("action", "close_tab").put("tabId", curId))
                attachTabAndBind(AndroidBrowserEngine.attachActiveWebView(this, webContainer))
                urlInput.setText(attachedTab?.url?.takeUnless { it == "about:blank" }.orEmpty())
                refreshChromeLabels()
            }
            .show()
    }

    private fun makeBtn(
        label: String,
        bgHex: String,
        fgHex: String,
        heightDp: Int = 44,
        onClick: () -> Unit,
    ): Button {
        return Button(this).apply {
            text = label
            isAllCaps = false
            textSize = 12.5f
            setTextColor(Color.parseColor(fgHex))
            background = roundedBg(bgHex, 8)
            setPadding(dp(12), 0, dp(12), 0)
            minWidth = 0
            layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, dp(heightDp))
            setOnClickListener { onClick() }
        }
    }

    private fun roundedBg(hex: String, radiusDp: Int): GradientDrawable {
        return GradientDrawable().apply {
            setColor(Color.parseColor(hex))
            cornerRadius = dp(radiusDp).toFloat()
        }
    }

    private fun dp(value: Int): Int = (value * resources.displayMetrics.density).toInt()
}
