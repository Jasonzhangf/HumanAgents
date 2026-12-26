package ai.humanagent.remote

import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import android.widget.Toast
import androidx.appcompat.app.AppCompatActivity
import java.io.File
import java.io.FileOutputStream
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlin.concurrent.thread

/**
 * Clean-room MIT system Share / Open-With receiver.
 *
 * Accepts `ACTION_SEND`, `ACTION_SEND_MULTIPLE`, and `ACTION_VIEW` (`content://` / `file://`),
 * copies shared payloads safely into `<dataRoot>/inbox/shared/` (bounded to 50 MB per file),
 * and forwards paths/text to `MainActivity`.
 */
class ShareReceiverActivity : AppCompatActivity() {
    companion object {
        const val EXTRA_SHARED_PATHS = "ai.humanagent.remote.extra.SHARED_PATHS"
        const val EXTRA_SHARED_TEXT = "ai.humanagent.remote.extra.SHARED_TEXT"
        private const val MAX_SINGLE_FILE_BYTES = 50L * 1024L * 1024L

        internal fun sanitizeDisplayName(raw: String?): String {
            val base = raw?.trim().orEmpty()
                .substringAfterLast('/')
                .substringAfterLast('\\')
            if (base.isEmpty()) return "shared-item"
            val cleaned = base.map { c ->
                if (c.isLetterOrDigit() || c == '.' || c == '_' || c == '-') c else '_'
            }.joinToString("").trim('.', '_')
            return cleaned.ifEmpty { "shared-item" }.take(96)
        }

        internal fun appendInferredExtension(
            name: String,
            mimeType: String?,
            extFromMime: (String) -> String?,
        ): String {
            if (name.contains('.') && name.substringAfterLast('.').isNotEmpty()) return name
            val normalizedMime = mimeType?.trim()?.lowercase(Locale.ROOT).orEmpty()
            if (normalizedMime.isEmpty() || normalizedMime == "*/*" || normalizedMime == "application/octet-stream") {
                return name
            }
            val inferred = extFromMime(normalizedMime)?.trim()?.trimStart('.')?.lowercase(Locale.ROOT).orEmpty()
            if (inferred.isEmpty()) return name
            val combined = "$name.$inferred"
            return if (combined.length <= 96) combined else "${name.take(95 - inferred.length)}.$inferred"
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        handleIncomingIntent(intent)
    }

    private fun handleIncomingIntent(incoming: Intent?) {
        if (incoming == null) {
            finish()
            return
        }
        val action = incoming.action.orEmpty()
        val sharedText = incoming.getStringExtra(Intent.EXTRA_TEXT)?.trim().orEmpty()
        val uris = collectUris(incoming, action)

        thread(name = "ha-share-ingest") {
            val savedPaths = ArrayList<String>()
            var oversizedCount = 0
            var failedCount = 0
            val inboxDir = File(LocalKernelService.dataRootDir(this), "inbox/shared").apply { mkdirs() }
            val stamp = SimpleDateFormat("yyyyMMdd-HHmmss", Locale.US).format(Date())

            for ((idx, uri) in uris.withIndex()) {
                val dest = copyUriBounded(uri, inboxDir, "${stamp}-${idx + 1}")
                when (dest) {
                    CopyOutcome.Oversized -> oversizedCount += 1
                    is CopyOutcome.Saved -> savedPaths.add(dest.file.absolutePath)
                    CopyOutcome.Failed -> failedCount += 1
                }
            }

            if (savedPaths.isEmpty() && sharedText.length > 2000) {
                val textFile = File(inboxDir, "$stamp-shared-text.txt")
                runCatching {
                    textFile.writeText(sharedText, Charsets.UTF_8)
                    savedPaths.add(textFile.absolutePath)
                }
            }

            runOnUiThread {
                if (oversizedCount > 0) {
                    Toast.makeText(this, "已跳过 $oversizedCount 个超过 50MB 的文件", Toast.LENGTH_LONG).show()
                }
                if (failedCount > 0) {
                    Toast.makeText(this, "有 $failedCount 个文件导入失败", Toast.LENGTH_LONG).show()
                }
                val forward = Intent(this, MainActivity::class.java).apply {
                    addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                    if (savedPaths.isNotEmpty()) {
                        putStringArrayListExtra(EXTRA_SHARED_PATHS, savedPaths)
                    }
                    if (sharedText.isNotEmpty()) {
                        putExtra(EXTRA_SHARED_TEXT, sharedText.take(2000))
                    }
                }
                startActivity(forward)
                finish()
            }
        }
    }

    private fun collectUris(incoming: Intent, action: String): List<Uri> {
        val out = ArrayList<Uri>()
        when (action) {
            Intent.ACTION_SEND -> {
                extractStreamExtra(incoming)?.let(out::add)
                if (out.isEmpty()) incoming.data?.let(out::add)
            }
            Intent.ACTION_SEND_MULTIPLE -> {
                val list = extractStreamListExtra(incoming)
                out.addAll(list)
            }
            Intent.ACTION_VIEW -> {
                incoming.data?.let(out::add)
            }
        }
        return out
    }

    @Suppress("DEPRECATION")
    private fun extractStreamExtra(intent: Intent): Uri? {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)
        } else {
            intent.getParcelableExtra(Intent.EXTRA_STREAM)
        }
    }

    @Suppress("DEPRECATION")
    private fun extractStreamListExtra(intent: Intent): List<Uri> {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
        } else {
            intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM).orEmpty()
        }
    }

    private sealed class CopyOutcome {
        data class Saved(val file: File) : CopyOutcome()
        data object Oversized : CopyOutcome()
        data object Failed : CopyOutcome()
    }

    private fun copyUriBounded(uri: Uri, destDir: File, prefix: String): CopyOutcome {
        val rawName = sanitizeDisplayName(queryDisplayName(uri))
        val mime = runCatching { contentResolver.getType(uri) }.getOrNull()
        val displayName = appendInferredExtension(rawName, mime) { m ->
            MimeTypeMap.getSingleton().getExtensionFromMimeType(m)
        }
        val target = File(destDir, "$prefix-$displayName")
        return try {
            val input = contentResolver.openInputStream(uri) ?: return CopyOutcome.Failed
            input.use { stream ->
                FileOutputStream(target).use { out ->
                    val buf = ByteArray(16 * 1024)
                    var total = 0L
                    while (true) {
                        val n = stream.read(buf)
                        if (n <= 0) break
                        total += n
                        if (total > MAX_SINGLE_FILE_BYTES) {
                            target.delete()
                            return CopyOutcome.Oversized
                        }
                        out.write(buf, 0, n)
                    }
                }
            }
            CopyOutcome.Saved(target)
        } catch (_: Exception) {
            target.delete()
            CopyOutcome.Failed
        }
    }

    private fun queryDisplayName(uri: Uri): String? {
        if (uri.scheme == "file") return uri.lastPathSegment
        return runCatching {
            contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                if (c.moveToFirst()) c.getString(0) else null
            }
        }.getOrNull() ?: uri.lastPathSegment
    }
}
