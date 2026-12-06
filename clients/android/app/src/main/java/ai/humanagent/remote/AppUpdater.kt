package ai.humanagent.remote

import android.app.Activity
import android.app.AlertDialog
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.widget.Toast
import androidx.core.content.FileProvider
import androidx.core.content.pm.PackageInfoCompat
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.net.HttpURLConnection
import java.net.URL
import kotlin.concurrent.thread

data class UpdateManifest(
    val versionCode: Long,
    val versionName: String,
    val apkUrl: String,
    val notes: String,
)

/**
 * In-app OTA updater for HumanAgent Android Remote UI.
 * Checks `<activeEndpoint>/updates/latest.json`, atomically downloads `<apkUrl>` to `cacheDir/updates/`,
 * verifies minimum size, and invokes Android PackageInstaller via FileProvider.
 */
object AppUpdater {
    fun currentVersionCode(activity: Activity): Long {
        val info = activity.packageManager.getPackageInfo(activity.packageName, 0)
        return PackageInfoCompat.getLongVersionCode(info)
    }

    fun currentVersionName(activity: Activity): String {
        val info = activity.packageManager.getPackageInfo(activity.packageName, 0)
        return info.versionName ?: "0.1.0"
    }

    fun checkForUpdate(activity: Activity, baseEndpoint: String, silent: Boolean) {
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
            activity.runOnUiThread {
                if (activity.isFinishing || activity.isDestroyed) return@runOnUiThread
                if (manifest == null) {
                    if (!silent) {
                        Toast.makeText(activity, "检查更新失败（未发现更新清单）", Toast.LENGTH_SHORT).show()
                    }
                    return@runOnUiThread
                }
                if (manifest.versionCode <= curCode) {
                    if (!silent) {
                        Toast.makeText(activity, "已是最新版本（v$curName）", Toast.LENGTH_SHORT).show()
                    }
                    return@runOnUiThread
                }
                val resolvedApkUrl = if (manifest.apkUrl.startsWith("http://") || manifest.apkUrl.startsWith("https://")) {
                    manifest.apkUrl
                } else {
                    "$cleanBase/updates/${manifest.apkUrl.trimStart('/')}"
                }
                val msg = buildString {
                    append("当前版本：v").append(curName).append(" (").append(curCode).append(")\n")
                    append("最新版本：v").append(manifest.versionName).append(" (").append(manifest.versionCode).append(")")
                    if (manifest.notes.isNotBlank()) {
                        append("\n\n").append(manifest.notes)
                    }
                }
                AlertDialog.Builder(activity)
                    .setTitle("发现新版本")
                    .setMessage(msg)
                    .setPositiveButton("立即升级") { _, _ ->
                        downloadAndInstall(activity, resolvedApkUrl, manifest.versionName)
                    }
                    .setNegativeButton("稍后", null)
                    .show()
            }
        }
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
            if (code <= 0L || apkUrl.isBlank()) null else UpdateManifest(code, name, apkUrl, notes)
        } finally {
            conn.disconnect()
        }
    }

    private fun downloadAndInstall(activity: Activity, apkUrl: String, versionName: String) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !activity.packageManager.canRequestPackageInstalls()) {
            Toast.makeText(activity, "请先授予「安装未知应用」权限后重试升级", Toast.LENGTH_LONG).show()
            val intent = Intent(
                Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                Uri.parse("package:${activity.packageName}"),
            )
            runCatching { activity.startActivity(intent) }
            return
        }
        Toast.makeText(activity, "正在下载 v$versionName ...", Toast.LENGTH_SHORT).show()
        thread(name = "ha-ota-download") {
            val outFile = runCatching {
                val dir = File(activity.cacheDir, "updates").apply { mkdirs() }
                val target = File(dir, "humanagent-$versionName.apk")
                val tmp = File(dir, "humanagent-$versionName.apk.tmp")
                if (target.exists()) target.delete()
                if (tmp.exists()) tmp.delete()
                val sep = if (apkUrl.contains("?")) "&" else "?"
                val conn = (URL("${apkUrl}${sep}t=${System.currentTimeMillis()}").openConnection() as HttpURLConnection).apply {
                    connectTimeout = 8000
                    readTimeout = 30000
                    requestMethod = "GET"
                    useCaches = false
                    instanceFollowRedirects = true
                }
                try {
                    if (conn.responseCode != 200) error("HTTP ${conn.responseCode}")
                    conn.inputStream.use { input ->
                        FileOutputStream(tmp).use { output ->
                            input.copyTo(output)
                        }
                    }
                } finally {
                    conn.disconnect()
                }
                if (tmp.length() < 100_000L) error("Downloaded APK too small: ${tmp.length()} bytes")
                if (!tmp.renameTo(target)) {
                    tmp.copyTo(target, overwrite = true)
                    tmp.delete()
                }
                target
            }.getOrNull()

            activity.runOnUiThread {
                if (activity.isFinishing || activity.isDestroyed) return@runOnUiThread
                if (outFile == null || !outFile.exists()) {
                    Toast.makeText(activity, "安装包下载失败，请检查网络连接", Toast.LENGTH_LONG).show()
                    return@runOnUiThread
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
    }
}
