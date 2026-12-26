package ai.humanagent.remote

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.app.AppOpsManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Path
import android.graphics.Rect
import android.os.Build
import android.os.Bundle
import android.os.Process
import android.provider.Settings
import android.util.Base64
import android.view.Display
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import android.view.inputmethod.InputMethodManager
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

/**
 * Clean-room MIT full Android AccessibilityService action engine (Display 0 fallback & direct control).
 *
 * Provides monotonic LRU-bounded node refs (`@n1`, `@n2`, ...), structured observation, element search,
 * readable text extraction, click/long-click/double-click, swipe, pinch, setText, global actions,
 * screenshot capture (API 30+ with rate-limit cache/retry), password field protection, app launch,
 * restricted-settings detection, and force-stop revoke tracking.
 */
class HumanAgentAccessibilityService : AccessibilityService() {
    companion object {
        private const val PREFS_NAME = "ha_a11y_prefs"
        private const val KEY_EVER_GRANTED = "ever_granted"
        private const val MAX_NODE_REFS = 2000
        private const val SCREENSHOT_ERROR_INTERVAL_SHORT = 5
        private const val SCREENSHOT_CACHE_TTL_MS = 2500L
        private const val SCREENSHOT_RETRY_DELAY_MS = 1050L
        private const val IME_CACHE_TTL_MS = 30_000L

        private val COMMON_IME_PACKAGES = setOf(
            "com.google.android.inputmethod.latin",
            "com.android.inputmethod.latin",
            "com.sohu.inputmethod.sogou",
            "com.sohu.inputmethod.sogouoem",
            "com.baidu.input",
            "com.iflytek.inputmethod",
            "com.tencent.wetype",
            "com.samsung.android.honeyboard",
            "com.oplus.inputmethod",
        )

        private val SCREENSHOT_EXECUTOR = Executors.newSingleThreadExecutor { r ->
            Thread(r, "ha-a11y-shot").apply { isDaemon = true }
        }

        @Volatile
        private var instance: HumanAgentAccessibilityService? = null

        @Volatile
        private var connected: Boolean = false

        @Volatile
        private var lastPackageName: String = ""

        @Volatile
        private var lastActivityClass: String = ""

        @Volatile
        private var cachedImePackages: Set<String> = COMMON_IME_PACKAGES

        @Volatile
        private var cachedImeAtMs: Long = 0L

        private val refSeq = AtomicInteger(0)
        private val refLock = Any()
        private val nodeRefs = object : LinkedHashMap<String, AccessibilityNodeInfo>(256, 0.75f, true) {
            override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, AccessibilityNodeInfo>?): Boolean {
                return size > MAX_NODE_REFS
            }
        }

        private val shotLock = Any()
        @Volatile
        private var lastScreenshotAtMs: Long = 0L
        @Volatile
        private var lastScreenshotJson: JSONObject? = null

        internal fun JSONObject.optCleanString(key: String, default: String = ""): String {
            return if (!has(key) || isNull(key)) default else optString(key, default)
        }

        internal fun computeNextText(
            current: String,
            input: String,
            append: Boolean,
            clear: Boolean,
        ): String = when {
            append -> if (clear) input else current + input
            // Android ACTION_SET_TEXT atomically replaces the entire EditText content.
            // When clear==true and input is non-empty, set input directly; when empty, clear to "".
            clear -> input
            else -> input
        }

        internal fun matchesServiceEntryString(
            enabledList: String,
            expectedPackage: String,
            expectedClassName: String,
        ): Boolean {
            if (enabledList.isBlank()) return false
            val full = "$expectedPackage/$expectedClassName"
            val shortCls = if (expectedClassName.startsWith("$expectedPackage.")) {
                expectedClassName.removePrefix(expectedPackage)
            } else {
                expectedClassName
            }
            val shortForm = "$expectedPackage/$shortCls"
            return enabledList.split(':').any { rawEntry ->
                val entry = rawEntry.trim()
                entry.equals(full, ignoreCase = true) || entry.equals(shortForm, ignoreCase = true)
            }
        }

        internal fun shouldIgnoreForegroundPackage(
            eventPackage: String,
            eventClassName: String,
            selfPackage: String,
            imePackages: Set<String>,
            activeRootPackage: String,
        ): Boolean {
            if (eventPackage.isBlank()) return true
            if (eventPackage == "com.android.systemui") return true
            if (imePackages.contains(eventPackage)) return true
            // Cross-check active root window so transient overlays don't clobber real foreground app.
            if (eventPackage == selfPackage && activeRootPackage.isNotBlank() && activeRootPackage != selfPackage) {
                return true
            }
            if (eventPackage == selfPackage) {
                val cls = eventClassName.lowercase()
                val looksLikeOverlay = cls.contains("framelayout") ||
                    cls.contains("linearlayout") ||
                    cls.contains("relativelayout") ||
                    cls.contains("popupwindow") ||
                    cls.contains("toast") ||
                    cls.contains("windowmanager")
                if (looksLikeOverlay) return true
            }
            return false
        }

        private fun isBinderAlive(svc: HumanAgentAccessibilityService?): Boolean {
            if (svc == null) return false
            return try {
                svc.serviceInfo != null && svc.windows != null
            } catch (_: Throwable) {
                false
            }
        }

        private fun getAliveInstance(): HumanAgentAccessibilityService? {
            val svc = instance ?: return null
            if (!isBinderAlive(svc)) {
                instance = null
                connected = false
                return null
            }
            return svc
        }

        fun isConnected(): Boolean = connected && getAliveInstance() != null

        fun currentPackageName(): String = lastPackageName

        fun currentActivityClass(): String = lastActivityClass

        fun markEverGranted(context: Context) {
            runCatching {
                context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                    .edit()
                    .putBoolean(KEY_EVER_GRANTED, true)
                    .apply()
            }
        }

        fun hasEverBeenGranted(context: Context): Boolean {
            return runCatching {
                context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                    .getBoolean(KEY_EVER_GRANTED, false)
            }.getOrDefault(false)
        }

        fun isEnabledInSettings(context: Context): Boolean {
            val raw = runCatching {
                Settings.Secure.getString(
                    context.contentResolver,
                    Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES,
                ).orEmpty()
            }.getOrDefault("")
            if (raw.isBlank()) return false
            val target = ComponentName(context, HumanAgentAccessibilityService::class.java)
            return raw.split(':').any { entry ->
                val trimmed = entry.trim()
                if (trimmed.isEmpty()) {
                    false
                } else {
                    val parsed = runCatching { ComponentName.unflattenFromString(trimmed) }.getOrNull()
                    if (parsed != null) {
                        parsed == target
                    } else {
                        matchesServiceEntryString(
                            trimmed,
                            context.packageName,
                            HumanAgentAccessibilityService::class.java.name,
                        )
                    }
                }
            }
        }

        fun wasGrantRevokedAfterForceStop(context: Context): Boolean {
            return hasEverBeenGranted(context) && !isEnabledInSettings(context)
        }

        fun isRestrictedSettingsBlocked(context: Context): Boolean {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return false
            return runCatching {
                val appOps = context.getSystemService(Context.APP_OPS_SERVICE) as AppOpsManager
                val mode = appOps.unsafeCheckOpNoThrow(
                    "android:access_restricted_settings",
                    Process.myUid(),
                    context.packageName,
                )
                mode == AppOpsManager.MODE_IGNORED || mode == AppOpsManager.MODE_ERRORED
            }.getOrDefault(false)
        }

        fun buildStatusJson(context: Context): JSONObject {
            val isConn = isConnected()
            val enabledInSettings = isEnabledInSettings(context)
            val restricted = isRestrictedSettingsBlocked(context)
            val revoked = wasGrantRevokedAfterForceStop(context)
            val shizukuInstalled = ShizukuPrivilegeBridge.isInstalled(context)
            val shizukuBinder = ShizukuPrivilegeBridge.isBinderAlive()
            val shizukuGranted = ShizukuPrivilegeBridge.isPermissionGranted()
            return JSONObject().apply {
                put("ok", true)
                put("connected", isConn)
                put("enabledInSettings", enabledInSettings)
                put("foregroundPackage", currentPackageName())
                put("foregroundActivity", currentActivityClass())
                put("userTakeoverActive", VScreenService.isUserTakeoverActive)
                put("restrictedSettingsBlocked", restricted)
                put("revokedAfterForceStop", revoked)
                put("shizukuInstalled", shizukuInstalled)
                put("shizukuManagerPackage", ShizukuPrivilegeBridge.installedManagerPackage(context) ?: "")
                put("shizukuBinderAlive", shizukuBinder)
                put("shizukuGranted", shizukuGranted)
                put("shizukuReady", shizukuBinder && shizukuGranted)
                put("suAvailable", VScreenPrivilegeManager.findSuBinary() != null)
            }
        }

        private fun clearRefs() {
            synchronized(refLock) {
                nodeRefs.clear()
            }
        }

        private fun assignRef(node: AccessibilityNodeInfo): String {
            val ref = "@n${refSeq.incrementAndGet()}"
            synchronized(refLock) {
                nodeRefs[ref] = node
            }
            return ref
        }

        private fun getRef(ref: String): AccessibilityNodeInfo? {
            synchronized(refLock) {
                return nodeRefs[ref]
            }
        }

        private fun nodeToJson(ref: String, node: AccessibilityNodeInfo): JSONObject {
            val rect = Rect()
            node.getBoundsInScreen(rect)
            val isPwd = node.isPassword
            val safeText = if (isPwd) "" else node.text?.toString().orEmpty()
            return JSONObject().apply {
                put("ref", ref)
                put("pkg", node.packageName?.toString().orEmpty())
                put("className", node.className?.toString().orEmpty())
                put("viewId", node.viewIdResourceName.orEmpty())
                put("text", safeText)
                put("desc", node.contentDescription?.toString().orEmpty())
                put("isPassword", isPwd)
                put("clickable", node.isClickable)
                put("editable", node.isEditable)
                put("scrollable", node.isScrollable)
                put("checked", node.isChecked)
                put("focused", node.isFocused)
                put("enabled", node.isEnabled)
                put(
                    "bounds",
                    JSONObject().apply {
                        put("left", rect.left)
                        put("top", rect.top)
                        put("right", rect.right)
                        put("bottom", rect.bottom)
                        put("cx", rect.centerX())
                        put("cy", rect.centerY())
                    },
                )
            }
        }

        private fun containsVisiblePasswordField(root: AccessibilityNodeInfo?, maxNodes: Int = 300): Boolean {
            if (root == null) return false
            var count = 0
            fun visit(node: AccessibilityNodeInfo?): Boolean {
                if (node == null || count >= maxNodes) return false
                count += 1
                if (node.isPassword && (node.isFocused || node.isVisibleToUser)) {
                    return true
                }
                for (i in 0 until node.childCount) {
                    if (visit(node.getChild(i))) return true
                }
                return false
            }
            return visit(root)
        }

        fun dumpCurrentTreeXml(maxNodes: Int = 250): String {
            val svc = getAliveInstance() ?: return ""
            val root = runCatching { svc.rootInActiveWindow }.getOrNull() ?: return ""
            val sb = StringBuilder(2048)
            var count = 0
            sb.append("<hierarchy>")
            fun visit(node: AccessibilityNodeInfo?) {
                if (node == null || count >= maxNodes) return
                count += 1
                val pkg = escapeXml(node.packageName?.toString().orEmpty())
                val cls = escapeXml(node.className?.toString().orEmpty())
                val isPwd = node.isPassword
                val text = if (isPwd) "" else escapeXml(node.text?.toString().orEmpty())
                val desc = escapeXml(node.contentDescription?.toString().orEmpty())
                sb.append("<node pkg=\"").append(pkg)
                    .append("\" class=\"").append(cls)
                    .append("\" text=\"").append(text)
                    .append("\" content-desc=\"").append(desc)
                    .append("\" password=\"").append(isPwd)
                    .append("\" clickable=\"").append(node.isClickable)
                    .append("\" enabled=\"").append(node.isEnabled)
                    .append("\">")
                for (i in 0 until node.childCount) {
                    if (count >= maxNodes) break
                    visit(node.getChild(i))
                }
                sb.append("</node>")
            }
            visit(root)
            sb.append("</hierarchy>")
            return sb.toString()
        }

        fun handleAction(context: Context, req: JSONObject): JSONObject {
            val action = req.optCleanString("action", "").trim().lowercase()
            if (action == "launch_app") {
                val pkg = req.optCleanString("packageName", "").trim()
                val act = req.optCleanString("activity", "").trim().ifEmpty { null }
                return launchApp(context, pkg, act)
            }

            val svc = getAliveInstance() ?: return JSONObject().apply {
                put("ok", false)
                put("blockedReason", "a11y_service_not_connected")
                put("restrictedSettingsBlocked", isRestrictedSettingsBlocked(context))
                put("revokedAfterForceStop", wasGrantRevokedAfterForceStop(context))
                put("error", "AccessibilityService is not connected")
            }

            return when (action) {
                "observe_tree" -> svc.observeTree(req.optInt("maxNodes", 250).coerceIn(10, 600))
                "windows" -> svc.listWindows()
                "find_elements" -> svc.findElements(req)
                "extract_text" -> svc.extractReadableText(req.optInt("maxChars", 16_000).coerceIn(200, 64_000))
                "screenshot" -> svc.captureScreenshotBase64(
                    maxWidth = req.optInt("maxWidth", 720).coerceIn(240, 1440),
                    quality = req.optInt("quality", 75).coerceIn(30, 95),
                )
                "click", "long_click", "double_click" -> svc.performClickAction(
                    ref = req.optCleanString("ref", "").trim().ifEmpty { null },
                    x = if (req.has("x") && !req.isNull("x")) req.optDouble("x").toFloat() else null,
                    y = if (req.has("y") && !req.isNull("y")) req.optDouble("y").toFloat() else null,
                    longClick = action == "long_click" || req.optBoolean("longClick", false),
                    doubleClick = action == "double_click" || req.optBoolean("doubleClick", false),
                )
                "swipe" -> svc.performSwipe(
                    x1 = req.optDouble("x1", 500.0).toFloat(),
                    y1 = req.optDouble("y1", 1200.0).toFloat(),
                    x2 = req.optDouble("x2", 500.0).toFloat(),
                    y2 = req.optDouble("y2", 400.0).toFloat(),
                    durationMs = req.optLong("durationMs", 300L).coerceIn(50L, 5000L),
                )
                "pinch" -> svc.performPinch(
                    cx = req.optDouble("cx", 540.0).toFloat(),
                    cy = req.optDouble("cy", 1000.0).toFloat(),
                    scale = req.optDouble("scale", 1.5).toFloat().coerceIn(0.25f, 4.0f),
                    durationMs = req.optLong("durationMs", 400L).coerceIn(100L, 3000L),
                )
                "set_text" -> svc.performSetText(
                    ref = req.optCleanString("ref", "").trim().ifEmpty { null },
                    text = req.optCleanString("text", ""),
                    append = req.optBoolean("append", false),
                    clear = req.optBoolean("clear", false),
                )
                "global_action" -> svc.performNamedGlobalAction(
                    req.optCleanString("globalAction", req.optCleanString("key", "back")),
                )
                "wait_for_package" -> waitForPackage(
                    targetPkg = req.optCleanString("packageName", "").trim(),
                    timeoutMs = req.optLong("timeoutMs", 8_000L).coerceIn(200L, 30_000L),
                )
                else -> JSONObject().apply {
                    put("ok", false)
                    put("error", "Unsupported a11y action: $action")
                }
            }
        }

        fun launchApp(context: Context, packageName: String, activity: String?): JSONObject {
            if (packageName.isEmpty()) {
                return JSONObject().put("ok", false).put("error", "packageName is required")
            }
            return try {
                val intent = if (!activity.isNullOrBlank()) {
                    Intent().apply {
                        setClassName(packageName, if (activity.startsWith(".")) packageName + activity else activity)
                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    }
                } else {
                    context.packageManager.getLaunchIntentForPackage(packageName)?.apply {
                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    }
                } ?: return JSONObject().put("ok", false).put("error", "No launchable intent for $packageName")

                // Prefer launching from the connected AccessibilityService context to avoid Android 14-16 BAL blocks.
                val svc = getAliveInstance()
                if (svc != null) {
                    svc.startActivity(intent)
                } else {
                    context.startActivity(intent)
                }
                JSONObject().put("ok", true).put("packageName", packageName)
            } catch (e: Exception) {
                JSONObject().put("ok", false).put("error", e.message ?: e.javaClass.simpleName)
            }
        }

        private fun waitForPackage(targetPkg: String, timeoutMs: Long): JSONObject {
            if (targetPkg.isEmpty()) return JSONObject().put("ok", false).put("error", "packageName required")
            val deadline = System.currentTimeMillis() + timeoutMs
            while (System.currentTimeMillis() < deadline) {
                if (currentPackageName().equals(targetPkg, ignoreCase = true)) {
                    return JSONObject()
                        .put("ok", true)
                        .put("foregroundPackage", currentPackageName())
                        .put("foregroundActivity", currentActivityClass())
                }
                Thread.sleep(150L)
            }
            return JSONObject().apply {
                put("ok", false)
                put("error", "Timed out waiting for $targetPkg (current=${currentPackageName()})")
                put("foregroundPackage", currentPackageName())
                put("foregroundActivity", currentActivityClass())
            }
        }

        internal fun mapGlobalActionId(name: String): Int? = when (name.trim().lowercase()) {
            "back" -> GLOBAL_ACTION_BACK
            "home" -> GLOBAL_ACTION_HOME
            "recents", "app_switch" -> GLOBAL_ACTION_RECENTS
            "notifications" -> GLOBAL_ACTION_NOTIFICATIONS
            "quick_settings" -> GLOBAL_ACTION_QUICK_SETTINGS
            "power_dialog" -> GLOBAL_ACTION_POWER_DIALOG
            "lock_screen" -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) GLOBAL_ACTION_LOCK_SCREEN else null
            "take_screenshot" -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) GLOBAL_ACTION_TAKE_SCREENSHOT else null
            else -> null
        }

        private fun escapeXml(s: String): String = s
            .replace("&", "&amp;")
            .replace("<", "&lt;")
            .replace(">", "&gt;")
            .replace("\"", "&quot;")
    }

    override fun onServiceConnected() {
        super.onServiceConnected()
        instance = this
        connected = true
        markEverGranted(this)
        runCatching { AndroidLocalBridgeServer.startIfNeeded(applicationContext) }
    }

    override fun onUnbind(intent: Intent?): Boolean {
        if (instance === this) {
            instance = null
            connected = false
        }
        clearRefs()
        return super.onUnbind(intent)
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        if (event == null || event.eventType != AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED) {
            return
        }
        val pkg = event.packageName?.toString()?.trim().orEmpty()
        val cls = event.className?.toString()?.trim().orEmpty()
        val activeRootPkg = runCatching { rootInActiveWindow?.packageName?.toString()?.trim().orEmpty() }.getOrDefault("")
        val imes = getImePackages()
        if (shouldIgnoreForegroundPackage(pkg, cls, packageName, imes, activeRootPkg)) {
            return
        }
        lastPackageName = pkg
        if (cls.isNotEmpty()) {
            lastActivityClass = cls
        }
    }

    private fun getImePackages(): Set<String> {
        val now = System.currentTimeMillis()
        if (cachedImeAtMs > 0L && (now - cachedImeAtMs) < IME_CACHE_TTL_MS) {
            return cachedImePackages
        }
        val set = HashSet<String>(COMMON_IME_PACKAGES)
        runCatching {
            val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
            imm?.enabledInputMethodList?.forEach { info ->
                if (!info.packageName.isNullOrBlank()) set.add(info.packageName)
            }
        }
        cachedImePackages = set
        cachedImeAtMs = now
        return set
    }

    override fun onInterrupt() {
        // Passive observer until explicit action.
    }

    override fun onDestroy() {
        if (instance === this) {
            instance = null
            connected = false
        }
        clearRefs()
        super.onDestroy()
    }

    private fun observeTree(maxNodes: Int): JSONObject {
        val root = runCatching { rootInActiveWindow }.getOrNull()
            ?: return JSONObject().put("ok", false).put("error", "rootInActiveWindow is null")
        val nodesArr = JSONArray()
        var count = 0
        fun visit(node: AccessibilityNodeInfo?) {
            if (node == null || count >= maxNodes) return
            count += 1
            val ref = assignRef(node)
            val isPwd = node.isPassword
            val text = if (isPwd) "" else node.text?.toString().orEmpty()
            val desc = node.contentDescription?.toString().orEmpty()
            if (isPwd || node.isClickable || node.isEditable || node.isScrollable || text.isNotEmpty() || desc.isNotEmpty() || !node.viewIdResourceName.isNullOrEmpty()) {
                nodesArr.put(nodeToJson(ref, node))
            }
            for (i in 0 until node.childCount) {
                if (count >= maxNodes) break
                visit(node.getChild(i))
            }
        }
        visit(root)
        val pkg = root.packageName?.toString().orEmpty().ifEmpty { lastPackageName }
        return JSONObject().apply {
            put("ok", true)
            put("packageName", pkg)
            put("foregroundPackage", lastPackageName.ifEmpty { pkg })
            put("foregroundActivity", lastActivityClass)
            put("windowCount", runCatching { windows?.size ?: 1 }.getOrDefault(1))
            put("nodeCount", count)
            put("nodes", nodesArr)
            put("xml", dumpCurrentTreeXml(maxNodes))
        }
    }

    private fun listWindows(): JSONObject {
        val arr = JSONArray()
        runCatching {
            windows?.forEach { w ->
                val rect = Rect()
                w.getBoundsInScreen(rect)
                arr.put(
                    JSONObject().apply {
                        put("id", w.id)
                        put("type", w.type)
                        put("title", w.title?.toString().orEmpty())
                        put("active", w.isActive)
                        put("focused", w.isFocused)
                        put("pkg", w.root?.packageName?.toString().orEmpty())
                        put("bounds", "${rect.left},${rect.top},${rect.right},${rect.bottom}")
                    },
                )
            }
        }
        return JSONObject().put("ok", true).put("windows", arr)
    }

    private fun findElements(req: JSONObject): JSONObject {
        val root = runCatching { rootInActiveWindow }.getOrNull()
            ?: return JSONObject().put("ok", false).put("error", "rootInActiveWindow is null")
        val qText = req.optCleanString("text", "").trim()
        val qDesc = req.optCleanString("desc", "").trim()
        val qId = req.optCleanString("viewId", "").trim()
        val qClass = req.optCleanString("className", "").trim()
        val onlyClickable = req.optBoolean("clickableOnly", false)
        val onlyEditable = req.optBoolean("editableOnly", false)
        val maxResults = req.optInt("maxResults", 50).coerceIn(1, 200)

        val matches = JSONArray()
        var visited = 0
        fun visit(node: AccessibilityNodeInfo?) {
            if (node == null || visited >= 600 || matches.length() >= maxResults) return
            visited += 1
            val isPwd = node.isPassword
            val text = if (isPwd) "" else node.text?.toString().orEmpty()
            val desc = node.contentDescription?.toString().orEmpty()
            val vid = node.viewIdResourceName.orEmpty()
            val cls = node.className?.toString().orEmpty()
            val ok = (qText.isEmpty() || text.contains(qText, ignoreCase = true)) &&
                (qDesc.isEmpty() || desc.contains(qDesc, ignoreCase = true)) &&
                (qId.isEmpty() || vid.contains(qId, ignoreCase = true)) &&
                (qClass.isEmpty() || cls.contains(qClass, ignoreCase = true)) &&
                (!onlyClickable || node.isClickable) &&
                (!onlyEditable || node.isEditable)
            if (ok) {
                matches.put(nodeToJson(assignRef(node), node))
            }
            for (i in 0 until node.childCount) {
                visit(node.getChild(i))
            }
        }
        visit(root)
        return JSONObject().put("ok", true).put("elements", matches).put("count", matches.length())
    }

    private fun extractReadableText(maxChars: Int): JSONObject {
        val root = runCatching { rootInActiveWindow }.getOrNull()
            ?: return JSONObject().put("ok", false).put("error", "rootInActiveWindow is null")
        val sb = StringBuilder()
        var visited = 0
        fun visit(node: AccessibilityNodeInfo?) {
            if (node == null || visited >= 600 || sb.length >= maxChars) return
            visited += 1
            if (!node.isPassword) {
                val t = node.text?.toString()?.trim().orEmpty()
                val d = node.contentDescription?.toString()?.trim().orEmpty()
                if (t.isNotEmpty()) sb.append(t).append('\n')
                else if (d.isNotEmpty()) sb.append(d).append('\n')
            }
            for (i in 0 until node.childCount) visit(node.getChild(i))
        }
        visit(root)
        val out = sb.toString().trim().take(maxChars)
        return JSONObject().apply {
            put("ok", true)
            put("packageName", root.packageName?.toString().orEmpty())
            put("foregroundActivity", lastActivityClass)
            put("text", out)
        }
    }

    private fun performClickAction(
        ref: String?,
        x: Float?,
        y: Float?,
        longClick: Boolean,
        doubleClick: Boolean,
    ): JSONObject {
        if (!ref.isNullOrBlank()) {
            val node = getRef(ref) ?: return JSONObject().put("ok", false).put("error", "Unknown node ref: $ref")
            // For double_click, skip single ACTION_CLICK shortcut and dispatch a real 2-tap gesture.
            if (!doubleClick) {
                var cur: AccessibilityNodeInfo? = node
                while (cur != null) {
                    val actionId = if (longClick) AccessibilityNodeInfo.ACTION_LONG_CLICK else AccessibilityNodeInfo.ACTION_CLICK
                    if (if (longClick) cur.isLongClickable else cur.isClickable) {
                        val ok = cur.performAction(actionId)
                        return JSONObject().put("ok", ok).put("ref", ref).put("method", "node_action")
                    }
                    cur = cur.parent
                }
            }
            val rect = Rect()
            node.getBoundsInScreen(rect)
            if (rect.isEmpty) {
                return JSONObject().put("ok", false).put("error", "Node $ref has empty bounds")
            }
            return dispatchTapGesture(rect.centerX().toFloat(), rect.centerY().toFloat(), longClick, doubleClick)
        }
        if (x != null && y != null) {
            return dispatchTapGesture(x, y, longClick, doubleClick)
        }
        return JSONObject().put("ok", false).put("error", "Provide either ref or (x, y)")
    }

    private fun dispatchTapGesture(x: Float, y: Float, longClick: Boolean, doubleClick: Boolean): JSONObject {
        val path = Path().apply { moveTo(x, y) }
        val duration = if (longClick) 650L else 60L
        val builder = GestureDescription.Builder()
            .addStroke(GestureDescription.StrokeDescription(path, 0L, duration))
        if (doubleClick && !longClick) {
            builder.addStroke(GestureDescription.StrokeDescription(path, 120L, 60L))
        }
        val ok = dispatchGestureBlocking(builder.build(), 4000L)
        return JSONObject().put("ok", ok).put("x", x).put("y", y).put("method", "gesture")
    }

    private fun performSwipe(x1: Float, y1: Float, x2: Float, y2: Float, durationMs: Long): JSONObject {
        val path = Path().apply {
            moveTo(x1, y1)
            lineTo(x2, y2)
        }
        val gesture = GestureDescription.Builder()
            .addStroke(GestureDescription.StrokeDescription(path, 0L, durationMs))
            .build()
        val ok = dispatchGestureBlocking(gesture, durationMs + 3000L)
        return JSONObject().put("ok", ok).put("method", "gesture_swipe")
    }

    private fun performPinch(cx: Float, cy: Float, scale: Float, durationMs: Long): JSONObject {
        val startHalf = 150f
        val endHalf = (startHalf * scale).coerceIn(30f, 600f)
        val p1 = Path().apply {
            moveTo(cx - startHalf, cy)
            lineTo(cx - endHalf, cy)
        }
        val p2 = Path().apply {
            moveTo(cx + startHalf, cy)
            lineTo(cx + endHalf, cy)
        }
        val gesture = GestureDescription.Builder()
            .addStroke(GestureDescription.StrokeDescription(p1, 0L, durationMs))
            .addStroke(GestureDescription.StrokeDescription(p2, 0L, durationMs))
            .build()
        val ok = dispatchGestureBlocking(gesture, durationMs + 3000L)
        return JSONObject().put("ok", ok).put("method", "gesture_pinch")
    }

    private fun performSetText(ref: String?, text: String, append: Boolean, clear: Boolean): JSONObject {
        val target = when {
            !ref.isNullOrBlank() -> getRef(ref)
            else -> rootInActiveWindow?.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
        } ?: return JSONObject().put("ok", false).put("error", "Editable target node not found")

        if (target.isPassword) {
            return JSONObject().put("ok", false).put("error", "password_field_protected")
        }

        target.performAction(AccessibilityNodeInfo.ACTION_FOCUS)
        val nextText = computeNextText(
            current = target.text?.toString().orEmpty(),
            input = text,
            append = append,
            clear = clear,
        )
        val args = Bundle().apply {
            putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, nextText)
        }
        val ok = target.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)
        return JSONObject().put("ok", ok).put("textLength", nextText.length)
    }

    private fun performNamedGlobalAction(name: String): JSONObject {
        val id = mapGlobalActionId(name)
            ?: return JSONObject().put("ok", false).put("error", "Unsupported globalAction: $name")
        val ok = performGlobalAction(id)
        return JSONObject().put("ok", ok).put("globalAction", name)
    }

    private fun dispatchGestureBlocking(gesture: GestureDescription, timeoutMs: Long): Boolean {
        val latch = CountDownLatch(1)
        val success = AtomicBoolean(false)
        val dispatched = dispatchGesture(
            gesture,
            object : GestureResultCallback() {
                override fun onCompleted(gestureDescription: GestureDescription?) {
                    success.set(true)
                    latch.countDown()
                }

                override fun onCancelled(gestureDescription: GestureDescription?) {
                    success.set(false)
                    latch.countDown()
                }
            },
            null,
        )
        if (!dispatched) return false
        runCatching { latch.await(timeoutMs, TimeUnit.MILLISECONDS) }
        return success.get()
    }

    private fun captureScreenshotBase64(maxWidth: Int, quality: Int): JSONObject {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            return JSONObject().put("ok", false).put("error", "takeScreenshot requires Android 11+ (API 30)")
        }
        val root = runCatching { rootInActiveWindow }.getOrNull()
        if (containsVisiblePasswordField(root)) {
            return JSONObject().put("ok", false).put("error", "password_field_protected")
        }

        val first = captureScreenshotOnce(maxWidth, quality)
        if (first.optBoolean("ok", false)) {
            synchronized(shotLock) {
                lastScreenshotAtMs = System.currentTimeMillis()
                lastScreenshotJson = JSONObject(first.toString())
            }
            return first
        }

        if (first.optInt("errorCode", -1) == SCREENSHOT_ERROR_INTERVAL_SHORT) {
            val cached = synchronized(shotLock) {
                val age = System.currentTimeMillis() - lastScreenshotAtMs
                val prev = lastScreenshotJson
                if (prev != null && age < SCREENSHOT_CACHE_TTL_MS) JSONObject(prev.toString()).put("cached", true) else null
            }
            if (cached != null) return cached

            runCatching { Thread.sleep(SCREENSHOT_RETRY_DELAY_MS) }
            val retry = captureScreenshotOnce(maxWidth, quality)
            if (retry.optBoolean("ok", false)) {
                synchronized(shotLock) {
                    lastScreenshotAtMs = System.currentTimeMillis()
                    lastScreenshotJson = JSONObject(retry.toString())
                }
                return retry
            }
            return retry
        }
        return first
    }

    private fun captureScreenshotOnce(maxWidth: Int, quality: Int): JSONObject {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            return JSONObject().put("ok", false).put("error", "takeScreenshot requires Android 11+ (API 30)")
        }
        val latch = CountDownLatch(1)
        val outRef = AtomicReference<JSONObject?>(null)
        takeScreenshot(
            Display.DEFAULT_DISPLAY,
            SCREENSHOT_EXECUTOR,
            object : TakeScreenshotCallback {
                override fun onSuccess(result: ScreenshotResult) {
                    try {
                        val hw = Bitmap.wrapHardwareBuffer(result.hardwareBuffer, result.colorSpace)
                        result.hardwareBuffer.close()
                        if (hw == null) {
                            outRef.set(JSONObject().put("ok", false).put("error", "wrapHardwareBuffer returned null"))
                            return
                        }
                        val sw = hw.copy(Bitmap.Config.ARGB_8888, false)
                        val scaled = if (sw.width > maxWidth) {
                            val h = (sw.height.toLong() * maxWidth / sw.width).toInt().coerceAtLeast(1)
                            Bitmap.createScaledBitmap(sw, maxWidth, h, true)
                        } else {
                            sw
                        }
                        val bos = ByteArrayOutputStream()
                        scaled.compress(Bitmap.CompressFormat.JPEG, quality, bos)
                        val b64 = Base64.encodeToString(bos.toByteArray(), Base64.NO_WRAP)
                        outRef.set(
                            JSONObject().apply {
                                put("ok", true)
                                put("mimeType", "image/jpeg")
                                put("width", scaled.width)
                                put("height", scaled.height)
                                put("screenshotJpegBase64", b64)
                            },
                        )
                        if (scaled !== sw) scaled.recycle()
                        sw.recycle()
                        hw.recycle()
                    } catch (e: Exception) {
                        outRef.set(JSONObject().put("ok", false).put("error", e.message ?: e.javaClass.simpleName))
                    } finally {
                        latch.countDown()
                    }
                }

                override fun onFailure(errorCode: Int) {
                    outRef.set(
                        JSONObject()
                            .put("ok", false)
                            .put("errorCode", errorCode)
                            .put("error", "takeScreenshot failed (code=$errorCode)"),
                    )
                    latch.countDown()
                }
            },
        )
        runCatching { latch.await(6000L, TimeUnit.MILLISECONDS) }
        return outRef.get() ?: JSONObject().put("ok", false).put("error", "takeScreenshot timed out")
    }
}
