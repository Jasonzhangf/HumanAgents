package ai.humanagent.remote

import android.database.Cursor
import android.database.MatrixCursor
import android.os.CancellationSignal
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract.Document
import android.provider.DocumentsContract.Root
import android.provider.DocumentsProvider
import android.webkit.MimeTypeMap
import java.io.File
import java.io.FileNotFoundException
import java.util.Locale

/**
 * Exposes `<filesDir>/humanagent` workspace outputs to Android system file managers and SAF pickers.
 * All document IDs are resolved relative to the canonical workspace root with fail-closed traversal checks.
 */
class HumanAgentDocumentsProvider : DocumentsProvider() {
    companion object {
        private const val ROOT_ID = "humanagent_workspace"
        private const val ROOT_DOC_ID = "."

        private val DEFAULT_ROOT_PROJECTION = arrayOf(
            Root.COLUMN_ROOT_ID,
            Root.COLUMN_MIME_TYPES,
            Root.COLUMN_FLAGS,
            Root.COLUMN_ICON,
            Root.COLUMN_TITLE,
            Root.COLUMN_SUMMARY,
            Root.COLUMN_DOCUMENT_ID,
            Root.COLUMN_AVAILABLE_BYTES,
        )

        private val DEFAULT_DOCUMENT_PROJECTION = arrayOf(
            Document.COLUMN_DOCUMENT_ID,
            Document.COLUMN_MIME_TYPE,
            Document.COLUMN_DISPLAY_NAME,
            Document.COLUMN_LAST_MODIFIED,
            Document.COLUMN_FLAGS,
            Document.COLUMN_SIZE,
        )

        private val HIDDEN_INTERNAL_NAMES = setOf(
            "config.toml",
            "cluster-secret",
            "proot",
            "tasks",
            "logs",
            "releases",
            "workspaces.json",
            "android-storage-policy.json",
            "proot-sandbox.json",
            "mobile-device-security.json",
            "kernel-status.json",
            "bin",
        )

        internal fun isHiddenInternalEntry(name: String, includeControlJson: Boolean = false): Boolean {
            val lower = name.trim().lowercase(Locale.ROOT)
            if (lower in HIDDEN_INTERNAL_NAMES) return true
            if (lower.endsWith("-token") || lower.endsWith("_token")) return true
            if (includeControlJson && lower.endsWith(".json") && lower.contains("policy")) return true
            if (includeControlJson && lower.endsWith(".json") && (lower.startsWith("android-") || lower.startsWith("proot-") || lower.startsWith("mobile-device-") || lower.startsWith("kernel-"))) {
                return true
            }
            return false
        }
    }

    private lateinit var rootDir: File

    override fun onCreate(): Boolean {
        val ctx = context ?: return false
        rootDir = LocalKernelService.dataRootDir(ctx).apply { mkdirs() }
        return true
    }

    private fun ensureRootDir(): File {
        if (!::rootDir.isInitialized) {
            val ctx = context ?: throw FileNotFoundException("Provider context unavailable")
            rootDir = LocalKernelService.dataRootDir(ctx)
        }
        if (!rootDir.exists()) rootDir.mkdirs()
        return rootDir
    }

    override fun queryRoots(projection: Array<out String>?): Cursor {
        val base = ensureRootDir()
        val result = MatrixCursor(projection ?: DEFAULT_ROOT_PROJECTION)
        val flags = Root.FLAG_SUPPORTS_CREATE or
            Root.FLAG_SUPPORTS_IS_CHILD or
            Root.FLAG_LOCAL_ONLY
        result.newRow().apply {
            add(Root.COLUMN_ROOT_ID, ROOT_ID)
            add(Root.COLUMN_MIME_TYPES, "*/*")
            add(Root.COLUMN_FLAGS, flags)
            add(Root.COLUMN_ICON, R.mipmap.ic_launcher)
            add(Root.COLUMN_TITLE, context?.getString(R.string.app_name) ?: "HumanAgent")
            add(Root.COLUMN_SUMMARY, "Workspace & outputs")
            add(Root.COLUMN_DOCUMENT_ID, ROOT_DOC_ID)
            add(Root.COLUMN_AVAILABLE_BYTES, base.usableSpace)
        }
        return result
    }

    override fun queryDocument(documentId: String, projection: Array<out String>?): Cursor {
        val file = resolveDocument(documentId)
        val result = MatrixCursor(projection ?: DEFAULT_DOCUMENT_PROJECTION)
        includeFile(result, file)
        return result
    }

    override fun queryChildDocuments(
        parentDocumentId: String,
        projection: Array<out String>?,
        sortOrder: String?,
    ): Cursor {
        val parent = resolveDocument(parentDocumentId)
        if (!parent.isDirectory) {
            throw FileNotFoundException("Not a directory: $parentDocumentId")
        }
        val result = MatrixCursor(projection ?: DEFAULT_DOCUMENT_PROJECTION)
        val baseCanonical = ensureRootDir().canonicalFile
        val atRoot = parent.canonicalPath == baseCanonical.path
        val children = parent.listFiles()?.sortedWith(
            compareBy<File>({ !it.isDirectory }, { it.name.lowercase(Locale.ROOT) }),
        ) ?: emptyList()
        for (child in children) {
            if (isHiddenInternalEntry(child.name) && (atRoot || child.name.lowercase(Locale.ROOT).endsWith("-token") || child.name.equals("cluster-secret", ignoreCase = true) || child.name.equals("config.toml", ignoreCase = true))) {
                continue
            }
            val canonicalChild = runCatching { child.canonicalFile }.getOrNull() ?: continue
            if (!canonicalChild.exists()) continue
            val inRoot = canonicalChild.path == baseCanonical.path ||
                canonicalChild.path.startsWith(baseCanonical.path + File.separator)
            if (!inRoot) continue
            runCatching { includeFile(result, canonicalChild) }
        }
        return result
    }

    override fun openDocument(
        documentId: String,
        mode: String,
        signal: CancellationSignal?,
    ): ParcelFileDescriptor {
        val file = resolveDocument(documentId)
        val accessMode = ParcelFileDescriptor.parseMode(mode)
        return ParcelFileDescriptor.open(file, accessMode)
    }

    override fun createDocument(
        parentDocumentId: String,
        mimeType: String,
        displayName: String,
    ): String {
        val safeName = validateDisplayName(displayName)
        val parent = resolveDocument(parentDocumentId)
        if (!parent.isDirectory) {
            throw FileNotFoundException("Parent is not a directory: $parentDocumentId")
        }
        val target = uniqueChildFile(parent, safeName)
        val created = if (Document.MIME_TYPE_DIR == mimeType) {
            target.mkdir()
        } else {
            target.createNewFile()
        }
        if (!created) {
            throw FileNotFoundException("Failed to create document: ${target.name}")
        }
        val docId = toDocumentId(target)
        notifyChildrenChanged(parentDocumentId)
        return docId
    }

    override fun deleteDocument(documentId: String) {
        val file = resolveDocument(documentId)
        if (isRootFile(file)) {
            throw IllegalArgumentException("Cannot delete workspace root")
        }
        val parentDocId = file.parentFile?.let { runCatching { toDocumentId(it) }.getOrNull() } ?: ROOT_DOC_ID
        val deleted = if (file.isDirectory) file.deleteRecursively() else file.delete()
        if (!deleted) {
            throw FileNotFoundException("Failed to delete document: $documentId")
        }
        notifyChildrenChanged(parentDocId)
    }

    override fun renameDocument(documentId: String, displayName: String): String {
        val file = resolveDocument(documentId)
        if (isRootFile(file)) {
            throw IllegalArgumentException("Cannot rename workspace root")
        }
        val safeName = validateDisplayName(displayName)
        val parent = file.parentFile ?: throw FileNotFoundException("Parent missing for: $documentId")
        val target = File(parent, safeName)
        if (target.exists()) {
            throw FileNotFoundException("Target already exists: $safeName")
        }
        if (!file.renameTo(target)) {
            throw FileNotFoundException("Failed to rename document: $documentId")
        }
        val newDocId = toDocumentId(target)
        val parentDocId = runCatching { toDocumentId(parent) }.getOrDefault(ROOT_DOC_ID)
        notifyChildrenChanged(parentDocId)
        return newDocId
    }

    private fun notifyChildrenChanged(parentDocumentId: String) {
        val ctx = context ?: return
        val authority = "${ctx.packageName}.documents"
        runCatching {
            val uri = android.provider.DocumentsContract.buildChildDocumentsUri(authority, parentDocumentId)
            ctx.contentResolver.notifyChange(uri, null)
            ctx.contentResolver.notifyChange(
                android.provider.DocumentsContract.buildRootsUri(authority),
                null,
            )
        }
    }

    override fun isChildDocument(parentDocumentId: String, documentId: String): Boolean {
        return runCatching {
            val parent = resolveDocument(parentDocumentId).canonicalPath
            val child = resolveDocument(documentId).canonicalPath
            child == parent || child.startsWith(parent + File.separator)
        }.getOrDefault(false)
    }

    override fun getDocumentType(documentId: String): String {
        return resolveMimeType(resolveDocument(documentId))
    }

    private fun resolveDocument(documentId: String): File {
        val base = ensureRootDir().canonicalFile
        val trimmed = documentId.trim()
        val candidate = if (trimmed.isEmpty() || trimmed == ROOT_DOC_ID) {
            base
        } else {
            File(base, trimmed.trimStart('/'))
        }
        val canonical = runCatching { candidate.canonicalFile }
            .getOrElse { throw FileNotFoundException("Invalid document ID: $documentId") }
        val basePath = base.path
        if (canonical.path != basePath && !canonical.path.startsWith(basePath + File.separator)) {
            throw FileNotFoundException("Document escapes workspace root: $documentId")
        }
        if (!canonical.exists()) {
            throw FileNotFoundException("Document not found: $documentId")
        }
        return canonical
    }

    private fun toDocumentId(file: File): String {
        val basePath = ensureRootDir().canonicalPath
        val filePath = file.canonicalPath
        if (filePath == basePath) return ROOT_DOC_ID
        val prefix = basePath + File.separator
        if (!filePath.startsWith(prefix)) {
            throw FileNotFoundException("Document outside root: $filePath")
        }
        return filePath.removePrefix(prefix).replace(File.separatorChar, '/')
    }

    private fun isRootFile(file: File): Boolean =
        file.canonicalPath == ensureRootDir().canonicalPath

    private fun validateDisplayName(raw: String): String {
        val name = raw.trim()
        if (name.isEmpty() || name == "." || name == ".." || name.contains('/') || name.contains('\\')) {
            throw IllegalArgumentException("Invalid document name: $raw")
        }
        return name
    }

    private fun uniqueChildFile(parent: File, name: String): File {
        val first = File(parent, name)
        if (!first.exists()) return first
        val dot = name.lastIndexOf('.')
        val stem = if (dot > 0) name.substring(0, dot) else name
        val ext = if (dot > 0) name.substring(dot) else ""
        for (i in 1..999) {
            val candidate = File(parent, "$stem ($i)$ext")
            if (!candidate.exists()) return candidate
        }
        return File(parent, "$stem-${System.currentTimeMillis()}$ext")
    }

    private fun includeFile(cursor: MatrixCursor, file: File) {
        val docId = toDocumentId(file)
        val mime = resolveMimeType(file)
        var flags = 0
        if (file.isDirectory) {
            if (file.canWrite()) flags = flags or Document.FLAG_DIR_SUPPORTS_CREATE
        } else if (file.canWrite()) {
            flags = flags or Document.FLAG_SUPPORTS_WRITE
        }
        if (!isRootFile(file) && (file.parentFile?.canWrite() == true)) {
            flags = flags or Document.FLAG_SUPPORTS_DELETE or Document.FLAG_SUPPORTS_RENAME
        }
        cursor.newRow().apply {
            add(Document.COLUMN_DOCUMENT_ID, docId)
            add(Document.COLUMN_MIME_TYPE, mime)
            add(Document.COLUMN_DISPLAY_NAME, if (isRootFile(file)) "humanagent" else file.name)
            add(Document.COLUMN_LAST_MODIFIED, file.lastModified())
            add(Document.COLUMN_FLAGS, flags)
            add(Document.COLUMN_SIZE, if (file.isDirectory) 0L else file.length())
        }
    }

    private fun resolveMimeType(file: File): String {
        if (file.isDirectory) return Document.MIME_TYPE_DIR
        val ext = file.extension.lowercase(Locale.ROOT)
        if (ext.isEmpty()) return "application/octet-stream"
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "application/octet-stream"
    }
}
