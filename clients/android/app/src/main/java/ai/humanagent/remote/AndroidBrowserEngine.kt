package ai.humanagent.remote

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Handler
import android.os.Looper
import android.util.Base64
import android.view.View
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.net.URLEncoder
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

/**
 * Clean-room MIT on-device multi-tab WebView browser engine for HumanAgent Android.
 *
 * Provides headless JS-rendered browsing & structured search extraction (`bing`, `duckduckgo`,
 * `baidu`, `google`) plus seamless attach/detach into `LocalBrowserActivity` for human takeover.
 */
fun JSONObject.optCleanString(key: String, default: String = ""): String =
    if (!has(key) || isNull(key)) default else optString(key, default)

object AndroidBrowserEngine {
    const val MAX_TABS = 8
    const val DEFAULT_MOBILE_UA =
        "Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Mobile Safari/537.36"
    const val DEFAULT_DESKTOP_UA =
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36"

    private val mainHandler: Handler by lazy { Handler(Looper.getMainLooper()) }
    private val tabIdSeq = AtomicInteger(0)

    class BrowserTab(
        val id: Int,
        val webView: WebView,
        @Volatile var url: String = "about:blank",
        @Volatile var title: String = "",
        @Volatile var loading: Boolean = false,
        @Volatile var uaProfile: String = "mobile_chrome",
        @Volatile var viewportWidth: Int = 412,
        @Volatile var viewportHeight: Int = 915,
        @Volatile var lastError: String = "",
        @Volatile var progress: Int = 0,
        @Volatile var pageLatch: CountDownLatch? = null,
        @Volatile var onPageStateChanged: ((url: String, title: String, progress: Int, loading: Boolean) -> Unit)? = null,
    )

    private val tabs = LinkedHashMap<Int, BrowserTab>()

    @Volatile
    private var selectedTabId: Int = -1

    @Volatile
    private var appContext: Context? = null

    fun init(context: Context) {
        if (appContext == null) {
            appContext = context.applicationContext
        }
    }

    internal fun buildSearchUrl(query: String, engine: String, urlTemplate: String? = null): String {
        val encoded = URLEncoder.encode(query.trim(), "UTF-8")
        if (!urlTemplate.isNullOrBlank() && urlTemplate.contains("{q}")) {
            return urlTemplate.replace("{q}", encoded)
        }
        return when (engine.trim().lowercase()) {
            "duckduckgo" -> "https://duckduckgo.com/?q=$encoded"
            "baidu" -> "https://www.baidu.com/s?wd=$encoded"
            "google" -> "https://www.google.com/search?q=$encoded"
            else -> "https://www.bing.com/search?q=$encoded"
        }
    }

    internal fun normalizeNavigationTarget(raw: String): String {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return "about:blank"
        if (trimmed.startsWith("http://") || trimmed.startsWith("https://") || trimmed.startsWith("about:")) {
            return trimmed
        }
        if (!trimmed.contains(' ') && trimmed.contains('.') && !trimmed.startsWith(".")) {
            return "https://$trimmed"
        }
        return buildSearchUrl(trimmed, "bing")
    }

    internal fun resolveUserAgent(profile: String, customUa: String?): Pair<String, Pair<Int, Int>> {
        return when (profile.trim().lowercase()) {
            "desktop_chrome", "desktop" -> DEFAULT_DESKTOP_UA to (1280 to 800)
            "custom" -> (customUa?.takeIf { it.isNotBlank() } ?: DEFAULT_MOBILE_UA) to (412 to 915)
            else -> DEFAULT_MOBILE_UA to (412 to 915)
        }
    }

    private fun runOnMainBlocking(timeoutMs: Long = 10_000L, block: () -> Unit): Boolean {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            block()
            return true
        }
        val latch = CountDownLatch(1)
        val ok = mainHandler.post {
            try {
                block()
            } finally {
                latch.countDown()
            }
        }
        if (!ok) return false
        return runCatching { latch.await(timeoutMs, TimeUnit.MILLISECONDS) }.getOrDefault(false)
    }

    @SuppressLint("SetJavaScriptEnabled")
    private fun createTabOnMain(ctx: Context, profile: String = "mobile_chrome"): BrowserTab {
        if (tabs.size >= MAX_TABS) {
            val oldest = tabs.keys.first()
            closeTabOnMain(oldest)
        }
        val (ua, vp) = resolveUserAgent(profile, null)
        val id = tabIdSeq.incrementAndGet()
        val wv = WebView(ctx).apply {
            settings.javaScriptEnabled = true
            settings.domStorageEnabled = true
            settings.databaseEnabled = true
            settings.useWideViewPort = true
            settings.loadWithOverviewMode = true
            settings.userAgentString = ua
            settings.mixedContentMode = WebSettings.MIXED_CONTENT_COMPATIBILITY_MODE
            settings.cacheMode = WebSettings.LOAD_DEFAULT
            settings.setSupportZoom(true)
            settings.builtInZoomControls = true
            settings.displayZoomControls = false
            layoutParams = ViewGroup.LayoutParams(vp.first, vp.second)
        }
        runCatching {
            CookieManager.getInstance().setAcceptCookie(true)
            CookieManager.getInstance().setAcceptThirdPartyCookies(wv, true)
        }
        val tab = BrowserTab(
            id = id,
            webView = wv,
            uaProfile = profile,
            viewportWidth = vp.first,
            viewportHeight = vp.second,
        )
        wv.webViewClient = object : WebViewClient() {
            override fun onPageStarted(view: WebView?, url: String?, favicon: Bitmap?) {
                tab.loading = true
                tab.progress = 10
                tab.lastError = ""
                if (!url.isNullOrBlank()) tab.url = url
                tab.onPageStateChanged?.invoke(tab.url, tab.title, tab.progress, true)
            }

            override fun onPageFinished(view: WebView?, url: String?) {
                tab.loading = false
                tab.progress = 100
                if (!url.isNullOrBlank()) tab.url = url
                tab.title = view?.title.orEmpty()
                tab.onPageStateChanged?.invoke(tab.url, tab.title, 100, false)
                tab.pageLatch?.countDown()
            }

            override fun onReceivedError(
                view: WebView?,
                request: WebResourceRequest?,
                error: WebResourceError?,
            ) {
                if (request?.isForMainFrame == true) {
                    tab.loading = false
                    tab.lastError = error?.description?.toString().orEmpty()
                    tab.onPageStateChanged?.invoke(tab.url, tab.title, tab.progress, false)
                    tab.pageLatch?.countDown()
                }
            }
        }
        wv.webChromeClient = object : WebChromeClient() {
            override fun onReceivedTitle(view: WebView?, title: String?) {
                if (!title.isNullOrBlank()) {
                    tab.title = title
                    tab.onPageStateChanged?.invoke(tab.url, tab.title, tab.progress, tab.loading)
                }
            }

            override fun onProgressChanged(view: WebView?, newProgress: Int) {
                tab.progress = newProgress
                tab.onPageStateChanged?.invoke(tab.url, tab.title, newProgress, newProgress < 100)
            }
        }
        measureAndLayoutHeadless(tab)
        tabs[id] = tab
        selectedTabId = id
        return tab
    }

    private fun measureAndLayoutHeadless(tab: BrowserTab) {
        if (tab.webView.parent == null) {
            val wSpec = View.MeasureSpec.makeMeasureSpec(tab.viewportWidth.coerceAtLeast(320), View.MeasureSpec.EXACTLY)
            val hSpec = View.MeasureSpec.makeMeasureSpec(tab.viewportHeight.coerceAtLeast(480), View.MeasureSpec.EXACTLY)
            tab.webView.measure(wSpec, hSpec)
            tab.webView.layout(0, 0, tab.viewportWidth.coerceAtLeast(320), tab.viewportHeight.coerceAtLeast(480))
        }
    }

    private fun ensureActiveTabOnMain(ctx: Context): BrowserTab {
        tabs[selectedTabId]?.let { return it }
        tabs.values.lastOrNull()?.let {
            selectedTabId = it.id
            return it
        }
        return createTabOnMain(ctx)
    }

    private fun closeTabOnMain(tabId: Int): Boolean {
        val removed = tabs.remove(tabId) ?: return false
        (removed.webView.parent as? ViewGroup)?.removeView(removed.webView)
        runCatching { removed.webView.destroy() }
        if (selectedTabId == tabId) {
            selectedTabId = tabs.keys.lastOrNull() ?: -1
        }
        return true
    }

    fun attachActiveWebView(context: Context, container: ViewGroup): BrowserTab {
        init(context)
        val tab = ensureActiveTabOnMain(context)
        (tab.webView.parent as? ViewGroup)?.removeView(tab.webView)
        container.removeAllViews()
        container.addView(
            tab.webView,
            ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT),
        )
        return tab
    }

    fun detachTabWebView(tab: BrowserTab?) {
        if (tab == null) return
        (tab.webView.parent as? ViewGroup)?.removeView(tab.webView)
        measureAndLayoutHeadless(tab)
    }

    fun getStatusJson(): JSONObject {
        val list = JSONArray()
        var activeUrl = ""
        var activeTitle = ""
        runOnMainBlocking(3000L) {
            for (t in tabs.values) {
                list.put(
                    JSONObject().apply {
                        put("tabId", t.id)
                        put("url", t.url)
                        put("title", t.title)
                        put("loading", t.loading)
                        put("selected", t.id == selectedTabId)
                        put("uaProfile", t.uaProfile)
                    },
                )
                if (t.id == selectedTabId) {
                    activeUrl = t.url
                    activeTitle = t.title
                }
            }
        }
        return JSONObject().apply {
            put("ok", true)
            put("backend", "android-webview")
            put("tabCount", list.length())
            put("selectedTabId", selectedTabId)
            put("activeUrl", activeUrl)
            put("activeTitle", activeTitle)
            put("tabs", list)
        }
    }

    fun search(
        context: Context,
        query: String,
        engine: String = "bing",
        urlTemplate: String? = null,
        maxResults: Int = 8,
    ): JSONObject {
        init(context)
        val q = query.trim()
        if (q.isEmpty()) return JSONObject().put("ok", false).put("error", "query is required")
        val targetUrl = buildSearchUrl(q, engine, urlTemplate)
        val nav = navigate(context, targetUrl, timeoutMs = 25_000L)
        if (!nav.optBoolean("ok", false)) {
            return nav.put("query", q).put("engine", engine)
        }
        val tab = getSelectedTab() ?: return JSONObject().put("ok", false).put("error", "no active tab")
        val extractJs = """
            (function(maxN) {
              const out = [];
              const seen = new Set();
              const add = (title, url, snippet) => {
                title = (title || '').trim();
                url = (url || '').trim();
                if (!title || !url || url.startsWith('javascript:') || seen.has(url)) return;
                seen.add(url);
                out.push({ title, url, snippet: (snippet || '').trim().slice(0, 280) });
              };
              const eng = ${JSONObject.quote(engine.lowercase())};
              if (eng === 'bing') {
                document.querySelectorAll('li.b_algo').forEach((el) => {
                  const a = el.querySelector('h2 a, a');
                  const snip = el.querySelector('.b_caption p, .b_lineclamp2, .b_lineclamp3, p');
                  if (a) add(a.innerText, a.href, snip ? snip.innerText : '');
                });
              } else if (eng === 'duckduckgo') {
                document.querySelectorAll('article[data-testid="result"], .result').forEach((el) => {
                  const a = el.querySelector('h2 a, a.result__a');
                  const snip = el.querySelector('[data-result="snippet"], .result__snippet');
                  if (a) add(a.innerText, a.href, snip ? snip.innerText : '');
                });
              } else if (eng === 'baidu') {
                document.querySelectorAll('.result, .c-container').forEach((el) => {
                  const a = el.querySelector('h3 a');
                  const snip = el.querySelector('.c-abstract, .content-right_8Zs40, p');
                  if (a) add(a.innerText, a.href, snip ? snip.innerText : '');
                });
              }
              if (out.length === 0) {
                document.querySelectorAll('a[href^="http"]').forEach((a) => {
                  const t = (a.innerText || '').trim();
                  if (t.length >= 6 && t.length <= 160 && !a.href.includes('bing.com/ck/a') && !a.href.includes('microsoft.com')) {
                    add(t, a.href, '');
                  }
                });
              }
              return JSON.stringify(out.slice(0, maxN));
            })($maxResults)
        """.trimIndent()
        var parsed = JSONArray()
        val pollDeadline = System.currentTimeMillis() + 4_000L
        while (System.currentTimeMillis() < pollDeadline) {
            Thread.sleep(500L)
            val raw = evalJsRaw(tab, extractJs, 10_000L)
            val attempt = runCatching {
                val decoded = decodeJsJsonString(raw)
                JSONArray(decoded)
            }.getOrElse { JSONArray() }
            if (attempt.length() > 0) {
                parsed = attempt
                break
            }
        }
        return JSONObject().apply {
            put("ok", true)
            put("query", q)
            put("engine", engine)
            put("searchUrl", targetUrl)
            put("finalUrl", tab.url)
            put("title", tab.title)
            put("resultsCount", parsed.length())
            put("results", parsed)
        }
    }

    fun executeOp(context: Context, req: JSONObject): JSONObject {
        init(context)
        val action = req.optCleanString("action", "").trim().lowercase()
        val timeoutMs = req.optLong("timeoutMs", 20_000L).coerceIn(1_000L, 60_000L)
        val tabIdArg = if (req.has("tabId") && !req.isNull("tabId")) req.optInt("tabId") else null

        when (action) {
            "list_tabs", "status" -> return getStatusJson()
            "new_tab" -> {
                val created = AtomicReference<BrowserTab?>(null)
                runOnMainBlocking {
                    created.set(createTabOnMain(context, req.optCleanString("uaProfile", "mobile_chrome")))
                }
                val tab = created.get() ?: return JSONObject().put("ok", false).put("error", "create tab failed")
                val url = req.optCleanString("url", "").trim()
                if (url.isNotEmpty()) navigate(context, url, timeoutMs, tab.id)
                return JSONObject().put("ok", true).put("tabId", tab.id).put("url", tab.url)
            }
            "select_tab" -> {
                val tid = tabIdArg ?: return JSONObject().put("ok", false).put("error", "tabId required")
                val okRef = AtomicReference(false)
                runOnMainBlocking {
                    if (tabs.containsKey(tid)) {
                        selectedTabId = tid
                        okRef.set(true)
                    }
                }
                return JSONObject().put("ok", okRef.get()).put("selectedTabId", selectedTabId)
            }
            "close_tab" -> {
                val tid = tabIdArg ?: selectedTabId
                val okRef = AtomicReference(false)
                runOnMainBlocking { okRef.set(closeTabOnMain(tid)) }
                return JSONObject().put("ok", okRef.get()).put("closedTabId", tid)
            }
            "search" -> return search(
                context = context,
                query = req.optCleanString("query", ""),
                engine = req.optCleanString("engine", "bing"),
                urlTemplate = req.optCleanString("urlTemplate", "").ifEmpty { null },
                maxResults = req.optInt("maxResults", 8).coerceIn(1, 20),
            )
        }

        if (action == "navigate" || action == "goto" || action == "open") {
            val url = req.optCleanString("url", "").trim()
            if (url.isEmpty()) return JSONObject().put("ok", false).put("error", "url is required")
            return navigate(context, url, timeoutMs, tabIdArg)
        }

        // Allow optional inline `url` before reading actions like `get_readable` / `find_elements`.
        val inlineUrl = req.optCleanString("url", "").trim()
        if (inlineUrl.isNotEmpty()) {
            val nav = navigate(context, inlineUrl, timeoutMs, tabIdArg)
            if (!nav.optBoolean("ok", false)) return nav
        }

        val tab = getTab(context, tabIdArg) ?: return JSONObject().put("ok", false).put("error", "no active tab")
        return when (action) {
            "get_page_info" -> JSONObject().apply {
                put("ok", true)
                put("tabId", tab.id)
                put("url", tab.url)
                put("title", tab.title)
                put("loading", tab.loading)
                put("uaProfile", tab.uaProfile)
                put("viewportWidth", tab.viewportWidth)
                put("viewportHeight", tab.viewportHeight)
            }
            "get_text" -> {
                val maxChars = req.optInt("maxChars", 16_000).coerceIn(200, 64_000)
                val raw = evalJsRaw(tab, "document.body ? document.body.innerText.slice(0, $maxChars) : ''", 10_000L)
                JSONObject().put("ok", true).put("url", tab.url).put("title", tab.title).put("text", decodeJsJsonString(raw))
            }
            "get_readable" -> {
                val maxChars = req.optInt("maxChars", 16_000).coerceIn(200, 64_000)
                val js = """
                    (function(maxC) {
                      const clone = document.body ? document.body.cloneNode(true) : null;
                      if (clone) {
                        clone.querySelectorAll('script,style,noscript,svg,iframe,nav,footer,aside').forEach(el => el.remove());
                      }
                      const main = (clone && (clone.querySelector('article,main,[role="main"]') || clone)) || null;
                      const text = main ? (main.innerText || '').replace(/\n{3,}/g, '\n\n').trim().slice(0, maxC) : '';
                      const headings = Array.from(document.querySelectorAll('h1,h2,h3')).map(h => (h.innerText || '').trim()).filter(Boolean).slice(0, 20);
                      const links = Array.from(document.querySelectorAll('a[href^="http"]')).map(a => ({ text: (a.innerText || '').trim().slice(0, 100), url: a.href })).filter(x => x.text).slice(0, 25);
                      return JSON.stringify({ url: location.href, title: document.title, text, headings, links });
                    })($maxChars)
                """.trimIndent()
                val raw = evalJsRaw(tab, js, 12_000L)
                val obj = runCatching { JSONObject(decodeJsJsonString(raw)) }.getOrElse {
                    JSONObject().put("url", tab.url).put("title", tab.title).put("text", decodeJsJsonString(raw))
                }
                obj.put("ok", true).put("snapshot", obj.optCleanString("text", ""))
            }
            "find_elements" -> {
                val js = """
                    (function() {
                      let idx = 0;
                      const els = [];
                      document.querySelectorAll('a,button,input,textarea,select,[role="button"],[role="link"]').forEach((el) => {
                        const r = el.getBoundingClientRect();
                        if (r.width <= 0 || r.height <= 0) return;
                        idx += 1;
                        const ref = '@e' + idx;
                        el.setAttribute('data-ha-ref', ref);
                        els.push({
                          ref,
                          tag: el.tagName.toLowerCase(),
                          role: el.getAttribute('role') || '',
                          text: (el.innerText || el.value || el.getAttribute('aria-label') || '').trim().slice(0, 120),
                          placeholder: el.getAttribute('placeholder') || '',
                          href: el.getAttribute('href') || '',
                          bounds: { left: Math.round(r.left), top: Math.round(r.top), width: Math.round(r.width), height: Math.round(r.height) }
                        });
                      });
                      return JSON.stringify(els.slice(0, 120));
                    })()
                """.trimIndent()
                val raw = evalJsRaw(tab, js, 10_000L)
                val arr = runCatching { JSONArray(decodeJsJsonString(raw)) }.getOrElse { JSONArray() }
                JSONObject().put("ok", true).put("url", tab.url).put("elements", arr).put("count", arr.length())
            }
            "click" -> {
                val selector = req.optCleanString("selector", "").trim().ifEmpty {
                    req.optCleanString("ref", "").trim()
                }
                val x = if (req.has("x") && !req.isNull("x")) req.optDouble("x") else null
                val y = if (req.has("y") && !req.isNull("y")) req.optDouble("y") else null
                val js = when {
                    selector.startsWith("@e") -> "const el = document.querySelector('[data-ha-ref=\"${selector}\"]'); if(!el) return JSON.stringify({ok:false,error:'ref not found'}); el.scrollIntoView({block:'center'}); el.click(); return JSON.stringify({ok:true,tag:el.tagName});"
                    selector.isNotEmpty() -> "const el = document.querySelector(${JSONObject.quote(selector)}); if(!el) return JSON.stringify({ok:false,error:'selector not found'}); el.scrollIntoView({block:'center'}); el.click(); return JSON.stringify({ok:true,tag:el.tagName});"
                    x != null && y != null -> "const el = document.elementFromPoint($x,$y); if(!el) return JSON.stringify({ok:false,error:'no element at point'}); el.click(); return JSON.stringify({ok:true,tag:el.tagName});"
                    else -> return JSONObject().put("ok", false).put("error", "selector/ref or (x,y) required")
                }
                val raw = evalJsRaw(tab, "(function(){$js})()", 10_000L)
                runCatching { JSONObject(decodeJsJsonString(raw)) }.getOrElse { JSONObject().put("ok", false).put("raw", raw) }
            }
            "type" -> {
                val selector = req.optCleanString("selector", "").trim().ifEmpty {
                    req.optCleanString("ref", "").trim()
                }
                val value = req.optCleanString("text", "")
                val submit = req.optBoolean("submit", false)
                val targetExpr = if (selector.startsWith("@e")) {
                    "document.querySelector('[data-ha-ref=\"$selector\"]')"
                } else {
                    "document.querySelector(${JSONObject.quote(selector)})"
                }
                val js = """
                    (function() {
                      const el = $targetExpr || document.activeElement;
                      if (!el) return JSON.stringify({ok:false,error:'input not found'});
                      el.focus();
                      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')?.set
                        || Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value')?.set;
                      if (setter) setter.call(el, ${JSONObject.quote(value)}); else el.value = ${JSONObject.quote(value)};
                      el.dispatchEvent(new Event('input', { bubbles: true }));
                      el.dispatchEvent(new Event('change', { bubbles: true }));
                      if ($submit && el.form) el.form.submit();
                      return JSON.stringify({ok:true,length:String(el.value || '').length});
                    })()
                """.trimIndent()
                val raw = evalJsRaw(tab, js, 10_000L)
                runCatching { JSONObject(decodeJsJsonString(raw)) }.getOrElse { JSONObject().put("ok", false).put("raw", raw) }
            }
            "scroll" -> {
                val dir = req.optCleanString("direction", "down").lowercase()
                val delta = req.optInt("amount", (tab.viewportHeight * 0.8).toInt())
                val dy = if (dir == "up") -delta else delta
                val raw = evalJsRaw(tab, "(function(){window.scrollBy(0, $dy); return JSON.stringify({ok:true,scrollY:window.scrollY});})()", 6_000L)
                runCatching { JSONObject(decodeJsJsonString(raw)) }.getOrElse { JSONObject().put("ok", true) }
            }
            "scroll_and_collect" -> {
                val steps = req.optInt("steps", 3).coerceIn(1, 8)
                val collected = linkedSetOf<String>()
                repeat(steps) {
                    val raw = evalJsRaw(tab, "(document.body ? document.body.innerText.slice(0, 6000) : '')", 8_000L)
                    decodeJsJsonString(raw).lineSequence().map { it.trim() }.filter { it.isNotEmpty() }.forEach { collected.add(it) }
                    evalJsRaw(tab, "window.scrollBy(0, ${tab.viewportHeight})", 4_000L)
                    Thread.sleep(350L)
                }
                JSONObject().put("ok", true).put("text", collected.joinToString("\n").take(20_000)).put("lines", collected.size)
            }
            "wait_for_dom_stable" -> {
                val deadline = System.currentTimeMillis() + timeoutMs.coerceAtMost(15_000L)
                var prevLen = -1
                var stableCount = 0
                while (System.currentTimeMillis() < deadline) {
                    val curLen = decodeJsJsonString(evalJsRaw(tab, "String(document.body ? document.body.innerText.length : 0)", 3_000L)).toIntOrNull() ?: 0
                    if (curLen == prevLen && curLen > 0) {
                        stableCount += 1
                        if (stableCount >= 2) break
                    } else {
                        stableCount = 0
                        prevLen = curLen
                    }
                    Thread.sleep(300L)
                }
                JSONObject().put("ok", true).put("textLength", prevLen).put("stable", stableCount >= 2)
            }
            "execute_js", "eval" -> {
                val script = req.optCleanString("script", "")
                if (script.isEmpty()) return JSONObject().put("ok", false).put("error", "script required")
                val raw = evalJsRaw(tab, script, timeoutMs)
                JSONObject().put("ok", true).put("result", decodeJsJsonString(raw)).put("text", decodeJsJsonString(raw))
            }
            "screenshot" -> captureScreenshot(tab, req.optInt("maxWidth", 720).coerceIn(240, 1440), req.optInt("quality", 75).coerceIn(30, 95))
            "get_cookies" -> {
                val u = req.optCleanString("url", tab.url).ifEmpty { tab.url }
                val c = runCatching { CookieManager.getInstance().getCookie(u).orEmpty() }.getOrDefault("")
                JSONObject().put("ok", true).put("url", u).put("cookies", c)
            }
            "set_cookies" -> {
                val u = req.optCleanString("url", tab.url).ifEmpty { tab.url }
                val cookie = req.optCleanString("cookie", "")
                runOnMainBlocking {
                    CookieManager.getInstance().setCookie(u, cookie)
                    CookieManager.getInstance().flush()
                }
                JSONObject().put("ok", true).put("url", u)
            }
            "set_user_agent" -> {
                val prof = req.optCleanString("uaProfile", "mobile_chrome")
                val (ua, vp) = resolveUserAgent(prof, req.optCleanString("customUa", "").ifBlank { null })
                runOnMainBlocking {
                    tab.uaProfile = prof
                    tab.webView.settings.userAgentString = ua
                    tab.viewportWidth = vp.first
                    tab.viewportHeight = vp.second
                    measureAndLayoutHeadless(tab)
                }
                JSONObject().put("ok", true).put("uaProfile", prof).put("viewportWidth", vp.first).put("viewportHeight", vp.second)
            }
            "set_viewport" -> {
                val w = req.optInt("width", 412).coerceIn(320, 2560)
                val h = req.optInt("height", 915).coerceIn(480, 2560)
                runOnMainBlocking {
                    tab.viewportWidth = w
                    tab.viewportHeight = h
                    measureAndLayoutHeadless(tab)
                }
                JSONObject().put("ok", true).put("viewportWidth", w).put("viewportHeight", h)
            }
            else -> JSONObject().put("ok", false).put("error", "Unsupported browser action: $action")
        }
    }

    private fun getTab(context: Context, tabId: Int?): BrowserTab? {
        val ref = AtomicReference<BrowserTab?>(null)
        runOnMainBlocking {
            ref.set(if (tabId != null) tabs[tabId] else ensureActiveTabOnMain(context))
        }
        return ref.get()
    }

    private fun getSelectedTab(): BrowserTab? = tabs[selectedTabId] ?: tabs.values.lastOrNull()

    fun navigate(context: Context, rawUrl: String, timeoutMs: Long = 20_000L, tabId: Int? = null): JSONObject {
        init(context)
        val url = normalizeNavigationTarget(rawUrl)
        val latch = CountDownLatch(1)
        val tabRef = AtomicReference<BrowserTab?>(null)
        runOnMainBlocking {
            val tab = if (tabId != null && tabs.containsKey(tabId)) {
                selectedTabId = tabId
                tabs[tabId]!!
            } else {
                ensureActiveTabOnMain(context)
            }
            tab.pageLatch = latch
            tab.loading = true
            tab.lastError = ""
            tab.url = url
            tab.webView.loadUrl(url)
            tabRef.set(tab)
        }
        val tab = tabRef.get() ?: return JSONObject().put("ok", false).put("error", "webview unavailable")
        runCatching { latch.await(timeoutMs, TimeUnit.MILLISECONDS) }
        tab.pageLatch = null
        return if (tab.lastError.isNotEmpty() && tab.title.isEmpty()) {
            JSONObject().put("ok", false).put("url", tab.url).put("error", tab.lastError)
        } else {
            JSONObject().apply {
                put("ok", true)
                put("tabId", tab.id)
                put("url", tab.url)
                put("title", tab.title)
                put("loading", tab.loading)
            }
        }
    }

    private fun evalJsRaw(tab: BrowserTab, script: String, timeoutMs: Long): String {
        val latch = CountDownLatch(1)
        val out = AtomicReference("null")
        val posted = mainHandler.post {
            runCatching {
                tab.webView.evaluateJavascript(script) { value ->
                    out.set(value ?: "null")
                    latch.countDown()
                }
            }.onFailure {
                latch.countDown()
            }
        }
        if (posted) {
            runCatching { latch.await(timeoutMs, TimeUnit.MILLISECONDS) }
        }
        return out.get()
    }

    internal fun decodeJsJsonString(raw: String): String {
        val trimmed = raw.trim()
        if (trimmed == "null" || trimmed.isEmpty()) return ""
        return runCatching {
            JSONArray("[$trimmed]").optString(0, trimmed)
        }.getOrDefault(trimmed)
    }

    private fun captureScreenshot(tab: BrowserTab, maxWidth: Int, quality: Int): JSONObject {
        val ref = AtomicReference<JSONObject?>(null)
        runOnMainBlocking(10_000L) {
            try {
                measureAndLayoutHeadless(tab)
                val w = tab.webView.width.coerceAtLeast(320)
                val h = tab.webView.height.coerceAtLeast(480)
                val bmp = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
                val canvas = Canvas(bmp)
                tab.webView.draw(canvas)
                val scaled = if (w > maxWidth) {
                    val sh = (h.toLong() * maxWidth / w).toInt().coerceAtLeast(1)
                    Bitmap.createScaledBitmap(bmp, maxWidth, sh, true)
                } else {
                    bmp
                }
                val bos = ByteArrayOutputStream()
                scaled.compress(Bitmap.CompressFormat.JPEG, quality, bos)
                val b64 = Base64.encodeToString(bos.toByteArray(), Base64.NO_WRAP)
                ref.set(
                    JSONObject().apply {
                        put("ok", true)
                        put("mimeType", "image/jpeg")
                        put("width", scaled.width)
                        put("height", scaled.height)
                        put("screenshotJpegBase64", b64)
                    },
                )
                if (scaled !== bmp) scaled.recycle()
                bmp.recycle()
            } catch (e: Exception) {
                ref.set(JSONObject().put("ok", false).put("error", e.message ?: e.javaClass.simpleName))
            }
        }
        return ref.get() ?: JSONObject().put("ok", false).put("error", "screenshot timed out")
    }
}
