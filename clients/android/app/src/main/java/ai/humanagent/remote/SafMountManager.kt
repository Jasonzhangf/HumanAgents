package ai.humanagent.remote

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.OutputStreamWriter
import java.net.HttpURLConnection
import java.net.URL
import kotlin.concurrent.thread

/**
 * Clean-room MIT Storage Access Framework (SAF) folder mount manager.
 *
 * Maps `ACTION_OPEN_DOCUMENT_TREE` primary external storage URIs (`primary:<rel>`) into
 * canonical `/storage/emulated/0/<rel>` paths, enforces restricted-path denial unless
 * `rootEnabled == true`, persists into `<dataRoot>/android-storage-policy.json` (SSOT),
 * regenerates `bin/proot-sh`, and syncs `PUT /api/android/storage-policy` to localhost kernel.
 */
object SafMountManager {
    data class MountResult(
        val ok: Boolean,
        val error: String = "",
        val mount: PRootSandboxManager.MountedFolderSpec? = null,
    )

    fun createOpenFolderIntent(): Intent {
        return Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply {
            addFlags(
                Intent.FLAG_GRANT_READ_URI_PERMISSION or
                    Intent.FLAG_GRANT_WRITE_URI_PERMISSION or
                    Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION or
                    Intent.FLAG_GRANT_PREFIX_URI_PERMISSION,
            )
        }
    }

    /**
     * Pure JVM-testable converter from a SAF external storage tree document ID
     * (e.g. `"primary:Documents/Notes"`) to canonical `/storage/emulated/0/Documents/Notes`.
     */
    internal fun mapTreeDocIdToHostPath(docId: String?): String? {
        if (docId.isNullOrBlank()) return null
        val trimmed = docId.trim()
        if (!trimmed.startsWith("primary:", ignoreCase = true)) {
            return null
        }
        val rel = trimmed.substringAfter(':').trimStart('/')
        if (rel.isEmpty() || PRootSandboxManager.hasParentTraversal(rel)) {
            return null
        }
        val candidate = "${PRootSandboxManager.ANDROID_EXTERNAL_ROOT}/$rel"
        return PRootSandboxManager.normalizeAbsolutePath(candidate)
    }

    internal fun sanitizeAliasFromPath(
        hostPath: String,
        existingAliases: Set<String>,
    ): String {
        val baseRaw = hostPath.trimEnd('/').substringAfterLast('/').ifEmpty { "mount" }
        val cleaned = baseRaw
            .map { if (it.isLetterOrDigit() || it == '.' || it == '_' || it == '-') it else '_' }
            .joinToString("")
            .trim('.', '-', '_')
            .ifEmpty { "mount" }
            .take(48)
        val lowerExisting = existingAliases.map { it.lowercase() }.toSet()
        if (cleaned.lowercase() !in lowerExisting) return cleaned
        var idx = 2
        while ("${cleaned}_$idx".lowercase() in lowerExisting && idx < 999) {
            idx += 1
        }
        return "${cleaned}_$idx"
    }

    fun persistAndMountTreeUri(
        context: Context,
        treeUri: Uri,
        readOnly: Boolean,
        customAlias: String? = null,
    ): MountResult {
        val flags = Intent.FLAG_GRANT_READ_URI_PERMISSION or
            (if (!readOnly) Intent.FLAG_GRANT_WRITE_URI_PERMISSION else 0)
        runCatching {
            context.contentResolver.takePersistableUriPermission(treeUri, flags)
        }

        val docId = runCatching { DocumentsContract.getTreeDocumentId(treeUri) }.getOrNull()
        val hostPath = mapTreeDocIdToHostPath(docId)
            ?: return MountResult(
                ok = false,
                error = "仅支持主外部存储 (/storage/emulated/0) 子目录，不支持根目录或第三方 Provider (docId=$docId)",
            )

        val policy = PRootSandboxManager.readStoragePolicy(context)
        if (!policy.rootEnabled && PRootSandboxManager.isRestrictedAndroidPath(hostPath)) {
            return MountResult(
                ok = false,
                error = "安全策略禁止挂载 Android/data 或 Android/obb（除非显式开启 Root 模式）",
            )
        }

        val existingByHost = policy.mountedFolders.firstOrNull {
            PRootSandboxManager.normalizeAbsolutePath(it.hostPath) == hostPath
        }
        val otherAliases = policy.mountedFolders
            .filter { it !== existingByHost }
            .map { it.alias }
            .toSet()

        val alias = if (!customAlias.isNullOrBlank() && PRootSandboxManager.isValidMountAlias(customAlias)) {
            val trimmed = customAlias.trim()
            if (trimmed.lowercase() in otherAliases.map { it.lowercase() }) {
                sanitizeAliasFromPath(trimmed, otherAliases)
            } else {
                trimmed
            }
        } else {
            existingByHost?.alias ?: sanitizeAliasFromPath(hostPath, otherAliases)
        }

        val spec = PRootSandboxManager.MountedFolderSpec(
            alias = alias,
            hostPath = hostPath,
            readOnly = readOnly,
            treeUri = treeUri.toString(),
        )

        val updatedMounts = policy.mountedFolders
            .filter { it.alias.lowercase() != alias.lowercase() && PRootSandboxManager.normalizeAbsolutePath(it.hostPath) != hostPath }
            .plus(spec)

        val updatedAllowlist = policy.writableAllowlist.toMutableList()
        if (!readOnly && hostPath !in updatedAllowlist) {
            updatedAllowlist.add(hostPath)
        }

        val updatedPolicy = policy.copy(
            writableAllowlist = updatedAllowlist,
            mountedFolders = updatedMounts,
        )
        savePolicyAndSync(context, updatedPolicy)
        return MountResult(ok = true, mount = spec)
    }

    fun removeMount(context: Context, alias: String): Boolean {
        val policy = PRootSandboxManager.readStoragePolicy(context)
        val removed = policy.mountedFolders.firstOrNull { it.alias == alias } ?: return false
        val remainingMounts = policy.mountedFolders.filter { it.alias != alias }
        val remainingAllow = if (!removed.readOnly) {
            policy.writableAllowlist.filter { it != removed.hostPath }
        } else {
            policy.writableAllowlist
        }
        if (removed.treeUri.isNotBlank()) {
            runCatching {
                context.contentResolver.releasePersistableUriPermission(
                    Uri.parse(removed.treeUri),
                    Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
                )
            }
        }
        savePolicyAndSync(
            context,
            policy.copy(writableAllowlist = remainingAllow, mountedFolders = remainingMounts),
        )
        return true
    }

    fun toggleMountWritable(context: Context, alias: String, readOnly: Boolean): Boolean {
        val policy = PRootSandboxManager.readStoragePolicy(context)
        val target = policy.mountedFolders.firstOrNull { it.alias == alias } ?: return false
        val updatedMounts = policy.mountedFolders.map {
            if (it.alias == alias) it.copy(readOnly = readOnly) else it
        }
        val updatedAllow = policy.writableAllowlist.toMutableList()
        if (readOnly) {
            updatedAllow.removeAll { it == target.hostPath }
        } else if (target.hostPath !in updatedAllow) {
            updatedAllow.add(target.hostPath)
        }
        savePolicyAndSync(
            context,
            policy.copy(writableAllowlist = updatedAllow, mountedFolders = updatedMounts),
        )
        return true
    }

    fun serializePolicyJson(policy: PRootSandboxManager.StoragePolicySnapshot): JSONObject {
        val allowArr = JSONArray()
        for (p in policy.writableAllowlist) allowArr.put(p)
        val mountsArr = JSONArray()
        for (m in policy.mountedFolders) mountsArr.put(m.toJson())
        return JSONObject().apply {
            put("externalReadOnlyByDefault", policy.externalReadOnlyByDefault)
            put("rootEnabled", policy.rootEnabled)
            put("writableAllowlist", allowArr)
            put("mountedFolders", mountsArr)
        }
    }

    fun savePolicyAndSync(context: Context, policy: PRootSandboxManager.StoragePolicySnapshot) {
        val jsonText = serializePolicyJson(policy).toString(2)
        val file = PRootSandboxManager.storagePolicyFile(context)
        file.parentFile?.mkdirs()
        val tmp = File(file.parentFile, "${file.name}.tmp")
        tmp.writeText(jsonText, Charsets.UTF_8)
        if (!tmp.renameTo(file)) {
            tmp.copyTo(file, overwrite = true)
            tmp.delete()
        }
        PRootSandboxManager.regenerateWrapper(context)
        thread(name = "ha-sync-storage-policy", isDaemon = true) {
            runCatching {
                val conn = (URL("${PRootSandboxManager.LOCAL_API_URL}/api/android/storage-policy")
                    .openConnection() as HttpURLConnection).apply {
                    requestMethod = "PUT"
                    doOutput = true
                    connectTimeout = 2000
                    readTimeout = 3000
                    setRequestProperty("Content-Type", "application/json; charset=utf-8")
                }
                try {
                    OutputStreamWriter(conn.outputStream, Charsets.UTF_8).use { it.write(jsonText) }
                    conn.responseCode
                } finally {
                    conn.disconnect()
                }
            }
        }
    }
}
