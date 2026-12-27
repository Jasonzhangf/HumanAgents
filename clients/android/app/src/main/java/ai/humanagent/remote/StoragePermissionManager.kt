package ai.humanagent.remote

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.Settings
import org.json.JSONObject
import java.io.File

data class StorageProbeResult(
    val path: String,
    val exists: Boolean,
    val isDirectory: Boolean,
    val canRead: Boolean,
    val canWrite: Boolean,
    val entryCount: Int,
) {
    fun toJson(): JSONObject = JSONObject().apply {
        put("path", path)
        put("exists", exists)
        put("isDirectory", isDirectory)
        put("canRead", canRead)
        put("canWrite", canWrite)
        put("entryCount", entryCount)
    }
}

/**
 * Manages Android all-files access (`MANAGE_EXTERNAL_STORAGE`) and probes readability of
 * `/storage/emulated/0` and `/storage/emulated/0/Download` for the dual-mode local kernel.
 */
object StoragePermissionManager {
    const val EXTERNAL_ROOT_PATH = "/storage/emulated/0"
    const val DOWNLOAD_PATH = "/storage/emulated/0/Download"

    fun hasAllFilesAccess(context: Context): Boolean = hasAllFilesAccess()

    fun hasAllFilesAccess(): Boolean {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            runCatching { Environment.isExternalStorageManager() }.getOrDefault(false)
        } else {
            runCatching { File(EXTERNAL_ROOT_PATH).canRead() }.getOrDefault(false)
        }
    }

    fun buildManageAllFilesIntent(context: Context): Intent {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val perApp = Intent(
                Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                Uri.parse("package:${context.packageName}"),
            )
            if (perApp.resolveActivity(context.packageManager) != null) {
                return perApp
            }
            val global = Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION)
            if (global.resolveActivity(context.packageManager) != null) {
                return global
            }
        }
        return Intent(
            Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
            Uri.parse("package:${context.packageName}"),
        )
    }

    fun probeDirectory(path: String): StorageProbeResult = probeDirectory(File(path))

    fun probeDirectory(dir: File): StorageProbeResult {
        val exists = runCatching { dir.exists() }.getOrDefault(false)
        val isDir = if (exists) runCatching { dir.isDirectory }.getOrDefault(false) else false
        val canRead = if (exists) runCatching { dir.canRead() }.getOrDefault(false) else false
        val canWrite = if (exists) runCatching { dir.canWrite() }.getOrDefault(false) else false
        val entries = if (isDir && canRead) {
            runCatching { dir.list()?.size ?: -1 }.getOrDefault(-1)
        } else {
            -1
        }
        return StorageProbeResult(
            path = dir.path,
            exists = exists,
            isDirectory = isDir,
            canRead = canRead && (!isDir || entries >= 0),
            canWrite = canWrite,
            entryCount = entries,
        )
    }

    fun buildStatusJson(context: Context): JSONObject {
        val externalProbe = probeDirectory(EXTERNAL_ROOT_PATH)
        val downloadProbe = probeDirectory(DOWNLOAD_PATH)
        val workspaceDir = LocalKernelService.dataRootDir(context)
        return JSONObject().apply {
            put("sdkInt", Build.VERSION.SDK_INT)
            put("requiresAllFilesAccess", Build.VERSION.SDK_INT >= Build.VERSION_CODES.R)
            put("hasAllFilesAccess", hasAllFilesAccess())
            put("externalRootReadable", externalProbe.canRead)
            put("downloadReadable", downloadProbe.canRead)
            put("externalRoot", externalProbe.toJson())
            put("download", downloadProbe.toJson())
            put("workspacePath", workspaceDir.absolutePath)
        }
    }
}
