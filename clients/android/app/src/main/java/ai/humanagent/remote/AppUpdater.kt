package ai.humanagent.remote

import android.app.Activity
import android.app.AlertDialog
import android.content.Context
import android.content.Intent
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.webkit.WebView
import android.widget.Toast
import androidx.core.content.FileProvider
import androidx.core.content.pm.PackageInfoCompat
import org.json.JSONObject
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.RandomAccessFile
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.concurrent.atomic.AtomicBoolean
import android.util.Base64
import kotlin.concurrent.thread

data class UpdateManifest(
    val versionCode: Long,
    val versionName: String,
    val apkUrl: String,
    val notes: String,
    val sha256: String = "",
    val size: Long = 0L,
)

data class CachedApkUpdate(
    val versionCode: Long,
    val versionName: String,
    val file: File,
    val notes: String,
)

/**
 * In-app OTA updater for HumanAgent Android Remote UI.
 *
 * Behavior:
 * - On WiFi / Ethernet (`isOnWifi == true`), silently checks `<activeEndpoint>/updates/latest.json`
 *   and auto-downloads strictly the latest APK into `cacheDir/updates/`, deleting any older cached
 *   APK versions, then notifies the WebView top-bar pill (`ha:client-update-ready`) so the user
 *   chooses when to install without interrupting active work.
 * - On cellular/metered networks, NEVER auto-downloads in the background; manual "检查更新" still
 *   lets the user inspect and explicitly start download.
 */
object AppUpdater {
    private val downloadInFlight = AtomicBoolean(false)
    @Volatile
    private var cachedUpdate: CachedApkUpdate? = null

    fun currentVersionCode(activity: Activity): Long {
        val info = activity.packageManager.getPackageInfo(activity.packageName, 0)
        return PackageInfoCompat.getLongVersionCode(info)
    }

    fun currentVersionName(activity: Activity): String {
        val info = activity.packageManager.getPackageInfo(activity.packageName, 0)
        return info.versionName ?: "0.1.0"
    }

    fun isOnWifi(context: Context): Boolean {
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return false
        val active = cm.activeNetwork ?: return false
        val caps = cm.getNetworkCapabilities(active) ?: return false
        return caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ||
            caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)
    }

    fun notifyWebViewUpdateReady(webView: WebView?) {
        val ready = cachedUpdate ?: return
        if (!ready.file.exists()) return
        val payload = JSONObject().apply {
            put("ready", true)
            put("versionCode", ready.versionCode)
            put("versionName", ready.versionName)
            put("notes", ready.notes)
        }.toString()
        val js = """
            window.__HA_CLIENT_UPDATE_READY__ = $payload;
            window.dispatchEvent(new CustomEvent('ha:client-update-ready', { detail: $payload }));
        """.trimIndent()
        webView?.post { webView.evaluateJavascript(js, null) }
    }

    fun checkForUpdate(
        activity: Activity,
        baseEndpoint: String,
        silent: Boolean,
        webView: WebView? = null,
    ) {
        val cleanBase = baseEndpoint.trim().trimEnd('/')
        if (cleanBase.isEmpty()) {
            if (!silent) {
                Toast.makeText(activity, "请先连接远端节点", Toast.LENGTH_SHORT).show()
            }
            return
        }
        thread(name = "ha-ota-check") {
            val manifest = runCatching {
                fetchManifest("$cleanBase/updates/latest.json?t=${System.currentTimeMillis()}")
            }.getOrNull()
            val curCode = currentVersionCode(activity)
            val curName = currentVersionName(activity)

            if (manifest == null) {
                if (webView != null) {
                    checkAndDownloadViaRelay(activity, webView, silent)
                }
                if (!silent) {
                    activity.runOnUiThread {
                        if (!activity.isFinishing && !activity.isDestroyed) {
                            Toast.makeText(activity, "直连检查更新失败，已尝试通过中继回退检查", Toast.LENGTH_SHORT).show()
                        }
                    }
                }
                return@thread
            }

            if (manifest.versionCode <= curCode) {
                cachedUpdate = null
                if (!silent) {
                    activity.runOnUiThread {
                        if (!activity.isFinishing && !activity.isDestroyed) {
                            Toast.makeText(activity, "已是最新版本（v$curName）", Toast.LENGTH_SHORT).show()
                        }
                    }
                }
                return@thread
            }

            val resolvedApkUrl = if (manifest.apkUrl.startsWith("http://") || manifest.apkUrl.startsWith("https://")) {
                manifest.apkUrl
            } else {
                "$cleanBase/updates/${manifest.apkUrl.trimStart('/')}"
            }

            // Already cached the latest version? Notify UI pill immediately without re-downloading.
            val existing = cachedUpdate
            if (existing != null && existing.versionCode >= manifest.versionCode && existing.file.exists()) {
                notifyWebViewUpdateReady(webView)
                if (!silent) {
                    activity.runOnUiThread {
                        if (!activity.isFinishing && !activity.isDestroyed) {
                            promptInstallCached(activity, existing, curName, curCode)
                        }
                    }
                }
                return@thread
            }

            // Silent background check: ONLY auto-download on WiFi / Ethernet, always latest version,
            // and never interrupt the user with a modal dialog.
            if (silent) {
                if (!isOnWifi(activity)) return@thread
                val downloaded = downloadApkToCache(activity, resolvedApkUrl, manifest)
                if (downloaded != null) {
                    cachedUpdate = CachedApkUpdate(
                        versionCode = manifest.versionCode,
                        versionName = manifest.versionName,
                        file = downloaded,
                        notes = manifest.notes,
                    )
                    notifyWebViewUpdateReady(webView)
                }
                return@thread
            }

            // Manual check: ask user before downloading (or auto-install if already downloaded).
            activity.runOnUiThread {
                if (activity.isFinishing || activity.isDestroyed) return@runOnUiThread
                val wifiNote = if (isOnWifi(activity)) "（当前为 WiFi，可安全下载）" else "（当前非 WiFi，下载将消耗移动流量）"
                val msg = buildString {
                    append("当前版本：v").append(curName).append(" (").append(curCode).append(")\n")
                    append("最新版本：v").append(manifest.versionName).append(" (").append(manifest.versionCode).append(")\n")
                    append(wifiNote)
                    if (manifest.notes.isNotBlank()) {
                        append("\n\n").append(manifest.notes)
                    }
                }
                AlertDialog.Builder(activity)
                    .setTitle("发现新版本")
                    .setMessage(msg)
                    .setPositiveButton("下载并安装") { _, _ ->
                        downloadAndInstall(activity, resolvedApkUrl, manifest, webView)
                    }
                    .setNegativeButton("稍后", null)
                    .show()
            }
        }
    }

    fun installDownloadedUpdate(activity: Activity) {
        val ready = cachedUpdate
        if (ready == null || !ready.file.exists()) {
            Toast.makeText(activity, "尚未发现已下载的更新包，请先检查更新", Toast.LENGTH_SHORT).show()
            return
        }
        launchApkInstaller(activity, ready.file)
    }

    private fun promptInstallCached(
        activity: Activity,
        cached: CachedApkUpdate,
        curName: String,
        curCode: Long,
    ) {
        val msg = buildString {
            append("当前版本：v").append(curName).append(" (").append(curCode).append(")\n")
            append("已就绪版本：v").append(cached.versionName).append(" (").append(cached.versionCode).append(")\n")
            append("安装包已在 WiFi 下自动下载完成。")
            if (cached.notes.isNotBlank()) {
                append("\n\n").append(cached.notes)
            }
        }
        AlertDialog.Builder(activity)
            .setTitle("新版本已下载就绪")
            .setMessage(msg)
            .setPositiveButton("立即安装") { _, _ ->
                launchApkInstaller(activity, cached.file)
            }
            .setNegativeButton("稍后", null)
            .show()
    }

    private fun fetchManifest(urlStr: String): UpdateManifest? {
        val conn = (URL(urlStr).openConnection() as HttpURLConnection).apply {
            connectTimeout = 5000
            readTimeout = 8000
            requestMethod = "GET"
            useCaches = false
        }
        return try {
            if (conn.responseCode != 200) return null
            val body = conn.inputStream.bufferedReader().use { it.readText() }
            val obj = JSONObject(body)
            val code = obj.optLong("versionCode", 0L)
            val name = obj.optString("versionName", "")
            val apkUrl = obj.optString("apkUrl", "")
            val notes = obj.optString("notes", "")
            val sha256 = obj.optString("sha256", "").trim().lowercase()
            val size = obj.optLong("size", 0L)
            if (code <= 0L || apkUrl.isBlank()) null else UpdateManifest(code, name, apkUrl, notes, sha256, size)
        } finally {
            conn.disconnect()
        }
    }

    private fun computeSha256Hex(file: File): String {
        val digest = MessageDigest.getInstance("SHA-256")
        FileInputStream(file).use { input ->
            val buf = ByteArray(64 * 1024)
            while (true) {
                val n = input.read(buf)
                if (n <= 0) break
                digest.update(buf, 0, n)
            }
        }
        return digest.digest().joinToString("") { "%02x".format(it) }
    }

    private fun verifyAndPromotePart(dir: File, part: File, target: File, expectedSize: Long, expectedSha256: String): Boolean {
        if (!part.exists() || part.length() < 100_000L) return false
        if (expectedSize > 0L && part.length() != expectedSize) return false
        if (expectedSha256.isNotBlank()) {
            val actual = runCatching { computeSha256Hex(part) }.getOrDefault("")
            if (!actual.equals(expectedSha256, ignoreCase = true)) return false
        }
        if (target.exists()) target.delete()
        if (!part.renameTo(target)) {
            part.copyTo(target, overwrite = true)
            part.delete()
        }
        dir.listFiles()?.forEach { f ->
            if (f.name != target.name) {
                runCatching { f.delete() }
            }
        }
        return true
    }

    /**
     * Checks & downloads APK updates via ZTerm Relay WebSocket chunked Range transfer
     * when direct HTTP (LAN/Tailscale) is unreachable.
     */
    fun checkAndDownloadViaRelay(activity: Activity, webView: WebView?, silent: Boolean) {
        if (webView == null) return
        val curCode = currentVersionCode(activity)
        val onWifi = isOnWifi(activity)
        webView.post {
            webView.evaluateJavascript(
                """
                (function(){
                  if (!window.__HA_NATIVE_LIFECYCLE__ || !window.__HA_NATIVE_LIFECYCLE__.fetchRelayOtaManifest) return;
                  window.__HA_NATIVE_LIFECYCLE__.fetchRelayOtaManifest('/updates/latest.json').then((m) => {
                    if (!m || !m.versionCode || !m.apkUrl) return;
                    if (Number(m.versionCode) <= $curCode) return;
                    if ($silent && !$onWifi) return;
                    const apkPath = /^https?:\/\//i.test(m.apkUrl)
                      ? new URL(m.apkUrl).pathname
                      : '/updates/' + String(m.apkUrl).replace(/^\/+/, '');
                    window.__HA_NATIVE_LIFECYCLE__.downloadRelayOtaApk(
                      apkPath, 0, Number(m.size || 0), String(m.sha256 || ''),
                      Number(m.versionCode), String(m.versionName || ''), String(m.notes || '')
                    ).catch(() => {});
                  }).catch(() => {});
                })();
                """.trimIndent(),
                null,
            )
        }
    }

    fun handleRelayChunk(context: Context, obj: JSONObject) {
        val code = obj.optLong("versionCode", 0L)
        val name = obj.optString("versionName", "")
        val offset = obj.optLong("offset", 0L).coerceAtLeast(0L)
        val b64 = obj.optString("base64", "")
        if (code <= 0L || name.isBlank() || b64.isEmpty()) return
        runCatching {
            val bytes = Base64.decode(b64, Base64.DEFAULT)
            val dir = File(context.cacheDir, "updates").apply { mkdirs() }
            val part = File(dir, "humanagent-$name-$code.apk.part")
            RandomAccessFile(part, "rw").use { raf ->
                if (offset == 0L && raf.length() > 0L && bytes.isNotEmpty()) {
                    raf.setLength(0L)
                }
                raf.seek(offset)
                raf.write(bytes)
            }
        }
    }

    fun handleRelayComplete(activity: Activity, webView: WebView?, obj: JSONObject) {
        val code = obj.optLong("versionCode", 0L)
        val name = obj.optString("versionName", "")
        val expectedSize = obj.optLong("expectedSize", 0L)
        val sha256 = obj.optString("sha256", "")
        val notes = obj.optString("notes", "")
        if (code <= 0L || name.isBlank()) return
        thread(name = "ha-ota-relay-verify") {
            val dir = File(activity.cacheDir, "updates").apply { mkdirs() }
            val targetName = "humanagent-$name-$code.apk"
            val target = File(dir, targetName)
            val part = File(dir, "$targetName.part")
            val ok = verifyAndPromotePart(dir, part, target, expectedSize, sha256)
            if (ok) {
                cachedUpdate = CachedApkUpdate(code, name, target, notes)
                notifyWebViewUpdateReady(webView)
            }
        }
    }

    fun handleRelayError(activity: Activity, obj: JSONObject) {
        val err = obj.optString("error", "中继下载失败")
        android.util.Log.w("AppUpdater", "Relay OTA download error: $err")
    }

    private fun downloadApkToCache(
        activity: Activity,
        apkUrl: String,
        manifest: UpdateManifest,
    ): File? {
        if (!downloadInFlight.compareAndSet(false, true)) return null
        return try {
            val dir = File(activity.cacheDir, "updates").apply { mkdirs() }
            val targetName = "humanagent-${manifest.versionName}-${manifest.versionCode}.apk"
            val target = File(dir, targetName)
            val part = File(dir, "$targetName.part")
            if (target.exists() && (manifest.size <= 0L || target.length() == manifest.size)) {
                val shaOk = manifest.sha256.isBlank() || runCatching {
                    computeSha256Hex(target).equals(manifest.sha256, ignoreCase = true)
                }.getOrDefault(false)
                if (shaOk) return target
            }
            val sep = if (apkUrl.contains("?")) "&" else "?"
            for (attempt in 0 until 4) {
                val existingBytes = if (part.exists()) part.length() else 0L
                val ok = runCatching {
                    val conn = (URL("${apkUrl}${sep}t=${System.currentTimeMillis()}").openConnection() as HttpURLConnection).apply {
                        connectTimeout = 8000
                        readTimeout = 30000
                        requestMethod = "GET"
                        useCaches = false
                        instanceFollowRedirects = true
                        if (existingBytes > 0L) {
                            setRequestProperty("Range", "bytes=$existingBytes-")
                        }
                    }
                    try {
                        val code = conn.responseCode
                        if (code == 416 && manifest.size > 0L && existingBytes >= manifest.size) {
                            return@runCatching true
                        }
                        if (code != 200 && code != 206) error("HTTP $code")
                        val append = (code == 206 && existingBytes > 0L)
                        conn.inputStream.use { input ->
                            FileOutputStream(part, append).use { output ->
                                val buf = ByteArray(64 * 1024)
                                while (true) {
                                    val n = input.read(buf)
                                    if (n <= 0) break
                                    output.write(buf, 0, n)
                                }
                                output.flush()
                            }
                        }
                        true
                    } finally {
                        conn.disconnect()
                    }
                }.getOrDefault(false)
                if (ok && verifyAndPromotePart(dir, part, target, manifest.size, manifest.sha256)) {
                    return target
                }
                if (attempt < 3) {
                    runCatching { Thread.sleep(600L * (attempt + 1)) }
                }
            }
            null
        } finally {
            downloadInFlight.set(false)
        }
    }

    private fun downloadAndInstall(
        activity: Activity,
        apkUrl: String,
        manifest: UpdateManifest,
        webView: WebView?,
    ) {
        Toast.makeText(activity, "正在下载 v${manifest.versionName} ...", Toast.LENGTH_SHORT).show()
        thread(name = "ha-ota-download") {
            val outFile = downloadApkToCache(activity, apkUrl, manifest)
            activity.runOnUiThread {
                if (activity.isFinishing || activity.isDestroyed) return@runOnUiThread
                if (outFile == null || !outFile.exists()) {
                    Toast.makeText(activity, "安装包下载失败，请检查网络连接", Toast.LENGTH_LONG).show()
                    return@runOnUiThread
                }
                cachedUpdate = CachedApkUpdate(
                    versionCode = manifest.versionCode,
                    versionName = manifest.versionName,
                    file = outFile,
                    notes = manifest.notes,
                )
                notifyWebViewUpdateReady(webView)
                launchApkInstaller(activity, outFile)
            }
        }
    }

    private fun launchApkInstaller(activity: Activity, outFile: File) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !activity.packageManager.canRequestPackageInstalls()) {
            Toast.makeText(activity, "请先授予「安装未知应用」权限后重试升级", Toast.LENGTH_LONG).show()
            val intent = Intent(
                Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                Uri.parse("package:${activity.packageName}"),
            )
            runCatching { activity.startActivity(intent) }
            return
        }
        val apkUri = FileProvider.getUriForFile(
            activity,
            "${activity.packageName}.fileprovider",
            outFile,
        )
        val installIntent = Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(apkUri, "application/vnd.android.package-archive")
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        runCatching { activity.startActivity(installIntent) }
            .onFailure {
                Toast.makeText(activity, "调起系统安装器失败：${it.message}", Toast.LENGTH_LONG).show()
            }
    }
}
