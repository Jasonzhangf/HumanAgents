package ai.humanagent.remote

import android.content.Context
import android.system.Os
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URL
import java.nio.file.Files
import java.nio.file.Paths
import java.security.MessageDigest
import java.util.zip.GZIPInputStream

/**
 * Clean-room on-demand PRoot + Alpine Linux `aarch64` sandbox manager.
 *
 * Reads `<filesDir>/humanagent/android-storage-policy.json` (same SSOT as M1) and generates
 * `<filesDir>/humanagent/bin/proot-sh` passing `-b` bind-mounts strictly matching PDP rules:
 * - `<filesDir>/humanagent` -> `/workspace` (R/W)
 * - `/storage/emulated/0` -> `/mnt/sdcard` (read-only when `externalReadOnlyByDefault == true`)
 * - Authorized `writableAllowlist` subdirs under `/storage/emulated/0` -> `/mnt/sdcard/<rel>` (R/W)
 * - `/storage/emulated/0/Android/data` & `/Android/obb` NEVER explicitly bound unless `rootEnabled == true`.
 *
 * Android 10–16 (SDK 29–36) W^X execution note:
 * - Apps targeting API 29+ cannot directly `execve()` binaries located under `filesDir` (`app_data_file`).
 * - `resolveProotExecution()` prefers `<nativeLibraryDir>/libproot.so` (packaged via jniLibs with
 *   `useLegacyPackaging = true`, W^X-compliant on Android 16 SDK 36).
 * - If `proot` is installed on-demand to `<filesDir>/humanagent/proot/bin/proot`, it checks
 *   direct execution (`canExecute()` / dev/permissive), `/system/bin/linker64` fallback (where
 *   SELinux permits), or root `su` execution when `rootEnabled == true`, and records the active
 *   `executionMode` clearly in `proot-sandbox.json`.
 *
 * Read-only bind-mount limitation note:
 * - PRoot intercepts syscalls in userspace and does NOT enforce kernel `MS_RDONLY` on `-b`.
 * - Write restrictions on `/mnt/sdcard` are therefore enforced by `ha-operators` PDP
 *   (`SANDBOX_EXEC_POLICY_TABLE` + `ANDROID_STORAGE_POLICY_TABLE`) and exported via wrapper env vars;
 *   when running as Root (`uid=0`) with mount-ns support (`unshare -m`), real `mount -o ro,bind`
 *   can be enforced (`roEnforcement = "kernel_ro_bind_capable"`).
 */
object PRootSandboxManager {
    const val DEFAULT_ALPINE_BRANCH = "v3.21"
    const val DEFAULT_ALPINE_VERSION = "3.21.3"
    const val DEFAULT_ALPINE_MIRROR = "https://dl-cdn.alpinelinux.org/alpine"
    const val DEFAULT_ALPINE_TARBALL_URL =
        "$DEFAULT_ALPINE_MIRROR/$DEFAULT_ALPINE_BRANCH/releases/aarch64/alpine-minirootfs-$DEFAULT_ALPINE_VERSION-aarch64.tar.gz"
    const val DEFAULT_ALPINE_SHA256_URL = "$DEFAULT_ALPINE_TARBALL_URL.sha256"

    const val ANDROID_EXTERNAL_ROOT = "/storage/emulated/0"
    const val ANDROID_APP_DATA_ROOT = "/storage/emulated/0/Android/data"
    const val ANDROID_APP_OBB_ROOT = "/storage/emulated/0/Android/obb"
    private val EXTERNAL_ALIASES = listOf("/sdcard", "/storage/self/primary")

    const val STATE_FILENAME = "proot-sandbox.json"
    const val STORAGE_POLICY_FILENAME = "android-storage-policy.json"
    const val PROOT_SUBDIR = "proot"
    const val ROOTFS_REL_PATH = "proot/rootfs"
    const val PROOT_BIN_REL_PATH = "proot/bin/proot"
    const val WRAPPER_REL_PATH = "bin/proot-sh"
    const val PROOT_NATIVE_LIB_NAME = "libproot.so"

    private const val CONNECT_TIMEOUT_MS = 15_000
    private const val READ_TIMEOUT_MS = 120_000
    private const val MAX_TAR_ENTRIES = 50_000

    data class StoragePolicySnapshot(
        val externalReadOnlyByDefault: Boolean = true,
        val rootEnabled: Boolean = false,
        val writableAllowlist: List<String> = emptyList(),
    )

    data class BindMountSpec(
        val hostPath: String,
        val guestPath: String,
        val readOnly: Boolean,
        val reason: String,
    ) {
        fun toJson(): JSONObject = JSONObject().apply {
            put("hostPath", hostPath)
            put("guestPath", guestPath)
            put("readOnly", readOnly)
            put("reason", reason)
        }
    }

    data class ProotExecutionPlan(
        val available: Boolean,
        val executablePath: String,
        val executionMode: String,
        val useLinker64: Boolean,
    )

    // --- Pure JVM-testable helpers ---

    internal fun sha256Hex(bytes: ByteArray): String {
        val digest = MessageDigest.getInstance("SHA-256").digest(bytes)
        val sb = StringBuilder(digest.size * 2)
        for (b in digest) {
            sb.append(String.format("%02x", b))
        }
        return sb.toString()
    }

    internal fun sha256Hex(file: File): String {
        val md = MessageDigest.getInstance("SHA-256")
        FileInputStream(file).use { input ->
            val buf = ByteArray(16 * 1024)
            while (true) {
                val n = input.read(buf)
                if (n <= 0) break
                md.update(buf, 0, n)
            }
        }
        val digest = md.digest()
        val sb = StringBuilder(digest.size * 2)
        for (b in digest) {
            sb.append(String.format("%02x", b))
        }
        return sb.toString()
    }

    internal fun parseSha256ChecksumText(raw: String?): String? {
        if (raw.isNullOrBlank()) return null
        val firstToken = raw.trim().lineSequence().firstOrNull()?.trim()
            ?.split(Regex("\\s+"))?.firstOrNull()
            ?.lowercase()
            ?: return null
        return if (firstToken.length == 64 && firstToken.all { it in '0'..'9' || it in 'a'..'f' }) {
            firstToken
        } else {
            null
        }
    }

    internal fun verifySha256(file: File, expectedChecksum: String): Boolean {
        val expected = parseSha256ChecksumText(expectedChecksum) ?: return false
        if (!file.exists() || !file.isFile) return false
        val actual = sha256Hex(file).lowercase()
        return actual == expected
    }

    internal fun hasParentTraversal(raw: String): Boolean {
        if (raw.contains('\u0000') || raw.contains('\n') || raw.contains('\r')) return true
        val normSep = raw.replace('\\', '/')
        if (normSep == ".." || normSep.startsWith("../") || normSep.endsWith("/..") || normSep.contains("/../")) {
            return true
        }
        return normSep.split('/').any { it == ".." }
    }

    internal fun normalizeAbsolutePath(raw: String): String? {
        val trimmed = raw.trim()
        if (trimmed.isEmpty() || !trimmed.startsWith("/") || hasParentTraversal(trimmed)) {
            return null
        }
        val parts = mutableListOf<String>()
        for (seg in trimmed.split('/')) {
            if (seg.isEmpty() || seg == ".") continue
            if (seg == "..") return null
            parts.add(seg)
        }
        val lexical = if (parts.isEmpty()) "/" else "/" + parts.joinToString("/")
        for (alias in EXTERNAL_ALIASES) {
            if (lexical == alias) return ANDROID_EXTERNAL_ROOT
            if (lexical.startsWith("$alias/")) {
                return ANDROID_EXTERNAL_ROOT + lexical.removePrefix(alias)
            }
        }
        return lexical
    }

    internal fun isRestrictedAndroidPath(canonicalPath: String): Boolean {
        return canonicalPath == ANDROID_APP_DATA_ROOT ||
            canonicalPath.startsWith("$ANDROID_APP_DATA_ROOT/") ||
            canonicalPath == ANDROID_APP_OBB_ROOT ||
            canonicalPath.startsWith("$ANDROID_APP_OBB_ROOT/")
    }

    internal fun parseStoragePolicy(jsonText: String?): StoragePolicySnapshot {
        if (jsonText.isNullOrBlank()) return StoragePolicySnapshot()
        val obj = runCatching { JSONObject(jsonText) }.getOrNull() ?: return StoragePolicySnapshot()
        val roDefault = when {
            obj.has("externalReadOnlyByDefault") -> obj.optBoolean("externalReadOnlyByDefault", true)
            obj.has("readOnlyByDefault") -> obj.optBoolean("readOnlyByDefault", true)
            obj.has("externalReadOnly") -> obj.optBoolean("externalReadOnly", true)
            else -> true
        }
        val rootEnabled = obj.optBoolean("rootEnabled", false)
        val allowArr = obj.optJSONArray("writableAllowlist") ?: obj.optJSONArray("writableDirs")
        val allowlist = mutableListOf<String>()
        if (allowArr != null) {
            for (i in 0 until allowArr.length()) {
                val entry = allowArr.optString(i, "").trim()
                if (entry.isNotEmpty()) allowlist.add(entry)
            }
        }
        return StoragePolicySnapshot(
            externalReadOnlyByDefault = roDefault,
            rootEnabled = rootEnabled,
            writableAllowlist = allowlist,
        )
    }

    internal fun buildBindMounts(
        dataRootPath: String,
        policy: StoragePolicySnapshot,
    ): List<BindMountSpec> {
        val workspaceHost = normalizeAbsolutePath(dataRootPath) ?: dataRootPath.trimEnd('/')
        val mounts = mutableListOf(
            BindMountSpec(
                hostPath = workspaceHost,
                guestPath = "/workspace",
                readOnly = false,
                reason = "private_workspace_rw",
            ),
            BindMountSpec(
                hostPath = ANDROID_EXTERNAL_ROOT,
                guestPath = "/mnt/sdcard",
                readOnly = policy.externalReadOnlyByDefault,
                reason = if (policy.externalReadOnlyByDefault) {
                    "external_storage_default_ro"
                } else {
                    "external_storage_open_rw"
                },
            ),
        )

        if (policy.externalReadOnlyByDefault) {
            val seen = mutableSetOf<String>()
            for (raw in policy.writableAllowlist) {
                val canon = normalizeAbsolutePath(raw) ?: continue
                if (!policy.rootEnabled && isRestrictedAndroidPath(canon)) continue
                if (canon == ANDROID_EXTERNAL_ROOT || !canon.startsWith("$ANDROID_EXTERNAL_ROOT/")) {
                    continue
                }
                if (seen.add(canon)) {
                    val rel = canon.removePrefix("$ANDROID_EXTERNAL_ROOT/")
                    mounts.add(
                        BindMountSpec(
                            hostPath = canon,
                            guestPath = "/mnt/sdcard/$rel",
                            readOnly = false,
                            reason = "writable_allowlist",
                        ),
                    )
                }
            }
        }

        if (policy.rootEnabled) {
            for (restricted in listOf(ANDROID_APP_DATA_ROOT, ANDROID_APP_OBB_ROOT)) {
                val rel = restricted.removePrefix("$ANDROID_EXTERNAL_ROOT/")
                mounts.add(
                    BindMountSpec(
                        hostPath = restricted,
                        guestPath = "/mnt/sdcard/$rel",
                        readOnly = false,
                        reason = "restricted_android_data_root_allowed",
                    ),
                )
            }
        }

        return mounts
    }

    internal fun shellQuote(arg: String): String {
        return "'" + arg.replace("'", "'\"'\"'") + "'"
    }

    internal fun generateWrapperScript(
        prootBin: String,
        rootfsDir: String,
        dataRootPath: String,
        policy: StoragePolicySnapshot,
        useLinker64: Boolean = false,
    ): String {
        val mounts = buildBindMounts(dataRootPath, policy)
        val prootTmp = File(File(dataRootPath, PROOT_SUBDIR), "tmp").absolutePath
        val allowlistColon = mounts
            .filter { !it.readOnly && it.hostPath.startsWith(ANDROID_EXTERNAL_ROOT) }
            .joinToString(":") { it.hostPath }
        val bindArgs = mounts.joinToString(" \\\n") { m ->
            "  -b ${shellQuote("${m.hostPath}:${m.guestPath}")}"
        }
        val execPrefix = if (useLinker64) {
            "/system/bin/linker64 ${shellQuote(prootBin)}"
        } else {
            shellQuote(prootBin)
        }
        val roFlag = if (policy.externalReadOnlyByDefault) "1" else "0"
        val rootFlag = if (policy.rootEnabled) "1" else "0"
        return buildString {
            appendLine("#!/system/bin/sh")
            appendLine("# Generated by PRootSandboxManager from android-storage-policy.json (SSOT).")
            appendLine("# Note: PRoot does not enforce kernel MS_RDONLY on -b; write restrictions on")
            appendLine("# /mnt/sdcard are enforced by ha-operators PDP (SANDBOX_EXEC_POLICY_TABLE).")
            appendLine("# When rootEnabled=true with mount-ns, prefer `mount -o ro,bind` for kernel RO.")
            appendLine("set -e")
            appendLine("export PROOT_TMP_DIR=${shellQuote(prootTmp)}")
            appendLine("mkdir -p \"\$PROOT_TMP_DIR\"")
            appendLine("export HOME=/workspace")
            appendLine("export TERM=\${TERM:-xterm-256color}")
            appendLine("export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
            appendLine("export HA_PROOT_RO_DEFAULT=$roFlag")
            appendLine("export HA_PROOT_ROOT_ENABLED=$rootFlag")
            appendLine("export HA_PROOT_WRITABLE_ALLOWLIST=${shellQuote(allowlistColon)}")
            appendLine("exec $execPrefix \\")
            appendLine("  -r ${shellQuote(rootfsDir)} \\")
            appendLine("  -0 \\")
            appendLine("  -w /workspace \\")
            appendLine("  --kill-on-exit \\")
            appendLine("  -b /dev \\")
            appendLine("  -b /proc \\")
            appendLine("  -b /sys \\")
            appendLine(bindArgs + " \\")
            appendLine("  /bin/sh \"\$@\"")
        }
    }

    /**
     * Clean-room minimal POSIX ustar tar.gz extractor with strict path-traversal rejection.
     * Supports regular files, directories, symlinks (checked not to escape `destDir`), and GNU `@LongLink`.
     */
    internal fun extractTarGzSafely(tarGzFile: File, destDir: File): Int {
        destDir.mkdirs()
        val destCanonical = destDir.canonicalFile
        var extracted = 0
        GZIPInputStream(BufferedInputStream(FileInputStream(tarGzFile))).use { gzip ->
            val header = ByteArray(512)
            var pendingLongName: String? = null
            var pendingLongLink: String? = null
            while (true) {
                val read = readFully(gzip, header)
                if (read == 0 || isAllZero(header)) break
                if (read != 512) error("Truncated tar header ($read bytes)")

                val rawName = pendingLongName ?: parseTarString(header, 0, 100)
                val rawLink = pendingLongLink ?: parseTarString(header, 157, 100)
                val prefix = parseTarString(header, 345, 155)
                val fullName = if (pendingLongName == null && prefix.isNotEmpty()) "$prefix/$rawName" else rawName
                pendingLongName = null
                pendingLongLink = null

                val size = parseTarOctal(header, 124, 12)
                val mode = parseTarOctal(header, 100, 8).toInt()
                val typeFlag = header[156].toInt().toChar()

                if (typeFlag == 'L') {
                    val buf = ByteArray(size.toInt())
                    readFully(gzip, buf)
                    skipPadding(gzip, size)
                    pendingLongName = buf.toString(Charsets.UTF_8).trimEnd('\u0000')
                    continue
                }
                if (typeFlag == 'K') {
                    val buf = ByteArray(size.toInt())
                    readFully(gzip, buf)
                    skipPadding(gzip, size)
                    pendingLongLink = buf.toString(Charsets.UTF_8).trimEnd('\u0000')
                    continue
                }

                val cleanRel = sanitizeTarEntryPath(fullName)
                if (cleanRel.isEmpty()) {
                    skipFully(gzip, size)
                    skipPadding(gzip, size)
                    continue
                }

                extracted += 1
                if (extracted > MAX_TAR_ENTRIES) {
                    error("Tar archive exceeds max entry limit ($MAX_TAR_ENTRIES)")
                }

                val target = File(destCanonical, cleanRel)
                val targetParentCanon = (target.parentFile ?: destCanonical).canonicalFile
                if (targetParentCanon != destCanonical &&
                    !targetParentCanon.path.startsWith(destCanonical.path + File.separator)
                ) {
                    error("Tar path escapes destination directory: $fullName")
                }

                when (typeFlag) {
                    '5' -> {
                        target.mkdirs()
                        skipFully(gzip, size)
                        skipPadding(gzip, size)
                    }
                    '0', '\u0000' -> {
                        target.parentFile?.mkdirs()
                        FileOutputStream(target).use { out ->
                            copyBounded(gzip, out, size)
                        }
                        skipPadding(gzip, size)
                        if ((mode and 0b001_000_000) != 0) {
                            target.setExecutable(true, false)
                        }
                    }
                    '2' -> {
                        target.parentFile?.mkdirs()
                        skipFully(gzip, size)
                        skipPadding(gzip, size)
                        // Reject absolute symlink escaping rootfs only if it traverses above rootfs via relative `..`
                        val resolvedLink = if (rawLink.startsWith("/")) {
                            File(destCanonical, rawLink.trimStart('/')).toPath().normalize()
                        } else {
                            (target.parentFile ?: destCanonical).toPath().resolve(rawLink).normalize()
                        }
                        if (!resolvedLink.startsWith(destCanonical.toPath().normalize())) {
                            error("Symlink escapes rootfs boundary: $fullName -> $rawLink")
                        }
                        if (target.exists()) target.delete()
                        runCatching {
                            Files.createSymbolicLink(target.toPath(), Paths.get(rawLink))
                        }
                    }
                    else -> {
                        skipFully(gzip, size)
                        skipPadding(gzip, size)
                    }
                }
            }
        }
        return extracted
    }

    internal fun sanitizeTarEntryPath(rawName: String): String {
        val normalized = rawName.trim().replace('\\', '/')
        if (normalized.isEmpty() || normalized == "." || normalized == "./") return ""
        if (normalized.startsWith("/")) {
            error("Absolute tar entry path denied: $rawName")
        }
        val parts = mutableListOf<String>()
        for (seg in normalized.split('/')) {
            if (seg.isEmpty() || seg == ".") continue
            if (seg == "..") error("Path traversal in tar entry denied: $rawName")
            parts.add(seg)
        }
        return parts.joinToString("/")
    }

    internal fun uninstallAtRoot(dataRoot: File): Boolean {
        val prootDir = File(dataRoot, PROOT_SUBDIR)
        val wrapper = File(dataRoot, WRAPPER_REL_PATH)
        val removedProot = if (prootDir.exists()) prootDir.deleteRecursively() else true
        val removedWrapper = if (wrapper.exists()) wrapper.delete() else true
        val stateFile = File(dataRoot, STATE_FILENAME)
        val emptyState = buildStateJson(
            installed = false,
            enabled = false,
            alpineVersion = "",
            rootfsPath = File(dataRoot, ROOTFS_REL_PATH).absolutePath,
            wrapperPath = wrapper.absolutePath,
            prootBinPath = File(dataRoot, PROOT_BIN_REL_PATH).absolutePath,
            prootAvailable = false,
            executionMode = "unavailable",
            roEnforcement = "pdp_policy_wrapper",
            lastError = "",
            bindMounts = emptyList(),
        )
        writeAtomically(stateFile, emptyState.toString(2))
        return removedProot && removedWrapper
    }

    internal fun buildStateJson(
        installed: Boolean,
        enabled: Boolean,
        alpineVersion: String,
        rootfsPath: String,
        wrapperPath: String,
        prootBinPath: String,
        prootAvailable: Boolean,
        executionMode: String,
        roEnforcement: String,
        lastError: String,
        bindMounts: List<BindMountSpec>,
        updatedAt: Long = System.currentTimeMillis(),
    ): JSONObject {
        val mountsArr = JSONArray()
        for (m in bindMounts) mountsArr.put(m.toJson())
        return JSONObject().apply {
            put("installed", installed)
            put("enabled", enabled)
            put("alpineVersion", alpineVersion)
            put("rootfsPath", rootfsPath)
            put("wrapperPath", wrapperPath)
            put("prootBinPath", prootBinPath)
            put("prootAvailable", prootAvailable)
            put("executionMode", executionMode)
            put("roEnforcement", roEnforcement)
            put("lastError", lastError)
            put("updatedAt", updatedAt)
            put("bindMounts", mountsArr)
        }
    }

    private fun parseTarString(buf: ByteArray, offset: Int, len: Int): String {
        var end = offset
        val limit = offset + len
        while (end < limit && buf[end] != 0.toByte()) end += 1
        return String(buf, offset, end - offset, Charsets.UTF_8).trim()
    }

    private fun parseTarOctal(buf: ByteArray, offset: Int, len: Int): Long {
        val s = parseTarString(buf, offset, len)
        if (s.isEmpty()) return 0L
        return s.toLong(8)
    }

    private fun isAllZero(buf: ByteArray): Boolean = buf.all { it == 0.toByte() }

    private fun readFully(input: InputStream, buf: ByteArray): Int {
        var total = 0
        while (total < buf.size) {
            val n = input.read(buf, total, buf.size - total)
            if (n < 0) return total
            total += n
        }
        return total
    }

    private fun copyBounded(input: InputStream, output: FileOutputStream, size: Long) {
        val buf = ByteArray(8192)
        var remaining = size
        while (remaining > 0) {
            val toRead = minOf(buf.size.toLong(), remaining).toInt()
            val n = input.read(buf, 0, toRead)
            if (n < 0) error("Unexpected EOF inside tar entry")
            output.write(buf, 0, n)
            remaining -= n
        }
    }

    private fun skipFully(input: InputStream, size: Long) {
        val buf = ByteArray(4096)
        var remaining = size
        while (remaining > 0) {
            val n = input.read(buf, 0, minOf(buf.size.toLong(), remaining).toInt())
            if (n < 0) return
            remaining -= n
        }
    }

    private fun skipPadding(input: InputStream, size: Long) {
        val rem = (size % 512L)
        if (rem != 0L) {
            skipFully(input, 512L - rem)
        }
    }

    private fun writeAtomically(target: File, content: String) {
        target.parentFile?.mkdirs()
        val tmp = File(target.parentFile, "${target.name}.tmp")
        if (tmp.exists()) tmp.delete()
        tmp.writeText(content, Charsets.UTF_8)
        if (!tmp.renameTo(target)) {
            tmp.copyTo(target, overwrite = true)
            tmp.delete()
        }
    }

    // --- Android Context-backed API ---

    fun dataRootDir(context: Context): File = LocalKernelService.dataRootDir(context)

    fun rootfsDir(context: Context): File = File(dataRootDir(context), ROOTFS_REL_PATH)

    fun prootBinFile(context: Context): File = File(dataRootDir(context), PROOT_BIN_REL_PATH)

    fun nativeProotLibFile(context: Context): File =
        File(context.applicationInfo.nativeLibraryDir, PROOT_NATIVE_LIB_NAME)

    fun wrapperFile(context: Context): File = File(dataRootDir(context), WRAPPER_REL_PATH)

    fun stateFile(context: Context): File = File(dataRootDir(context), STATE_FILENAME)

    fun storagePolicyFile(context: Context): File = File(dataRootDir(context), STORAGE_POLICY_FILENAME)

    fun readStoragePolicy(context: Context): StoragePolicySnapshot {
        val f = storagePolicyFile(context)
        val raw = if (f.exists() && f.isFile) runCatching { f.readText(Charsets.UTF_8) }.getOrNull() else null
        return parseStoragePolicy(raw)
    }

    fun resolveProotExecution(context: Context, policy: StoragePolicySnapshot): ProotExecutionPlan {
        val nativeLib = nativeProotLibFile(context)
        if (nativeLib.exists() && nativeLib.isFile && nativeLib.canExecute()) {
            return ProotExecutionPlan(
                available = true,
                executablePath = nativeLib.absolutePath,
                executionMode = "native_lib",
                useLinker64 = false,
            )
        }
        val dataBin = prootBinFile(context)
        if (dataBin.exists() && dataBin.isFile) {
            if (dataBin.canExecute()) {
                return ProotExecutionPlan(
                    available = true,
                    executablePath = dataBin.absolutePath,
                    executionMode = "direct_bin",
                    useLinker64 = false,
                )
            }
            if (File("/system/bin/linker64").exists()) {
                return ProotExecutionPlan(
                    available = true,
                    executablePath = dataBin.absolutePath,
                    executionMode = if (policy.rootEnabled) "root_exec" else "linker64",
                    useLinker64 = !policy.rootEnabled,
                )
            }
        }
        return ProotExecutionPlan(
            available = false,
            executablePath = dataBin.absolutePath,
            executionMode = "unavailable",
            useLinker64 = false,
        )
    }

    private fun readRawState(context: Context): JSONObject? {
        val f = stateFile(context)
        if (!f.exists() || !f.isFile) return null
        return runCatching { JSONObject(f.readText(Charsets.UTF_8)) }.getOrNull()
    }

    fun getStatus(context: Context): JSONObject {
        val dataRoot = dataRootDir(context)
        val policy = readStoragePolicy(context)
        val execPlan = resolveProotExecution(context, policy)
        val raw = readRawState(context)
        val rootfs = rootfsDir(context)
        val wrapper = wrapperFile(context)
        val installed = (raw?.optBoolean("installed", false) ?: false) &&
            File(rootfs, "bin/sh").exists()
        val enabled = installed && (raw?.optBoolean("enabled", false) ?: false)
        val bindMounts = buildBindMounts(dataRoot.absolutePath, policy)
        val roEnforcement = if (policy.rootEnabled) "kernel_ro_bind_capable" else "pdp_policy_wrapper"
        return buildStateJson(
            installed = installed,
            enabled = enabled,
            alpineVersion = raw?.optString("alpineVersion", "") ?: "",
            rootfsPath = rootfs.absolutePath,
            wrapperPath = wrapper.absolutePath,
            prootBinPath = execPlan.executablePath,
            prootAvailable = execPlan.available,
            executionMode = execPlan.executionMode,
            roEnforcement = roEnforcement,
            lastError = raw?.optString("lastError", "") ?: "",
            bindMounts = bindMounts,
            updatedAt = raw?.optLong("updatedAt", System.currentTimeMillis()) ?: System.currentTimeMillis(),
        )
    }

    fun regenerateWrapper(context: Context): File? {
        val dataRoot = dataRootDir(context)
        val policy = readStoragePolicy(context)
        val execPlan = resolveProotExecution(context, policy)
        val rootfs = rootfsDir(context)
        if (!File(rootfs, "bin/sh").exists()) return null
        val script = generateWrapperScript(
            prootBin = execPlan.executablePath,
            rootfsDir = rootfs.absolutePath,
            dataRootPath = dataRoot.absolutePath,
            policy = policy,
            useLinker64 = execPlan.useLinker64,
        )
        val wrapper = wrapperFile(context)
        writeAtomically(wrapper, script)
        runCatching { Os.chmod(wrapper.absolutePath, 0b111_101_101) } // 0755
            .onFailure { wrapper.setExecutable(true, false) }
        return wrapper
    }

    fun resolveWrapperIfActive(context: Context): File? {
        val status = getStatus(context)
        if (!status.optBoolean("installed", false) || !status.optBoolean("enabled", false)) {
            return null
        }
        val wrapper = wrapperFile(context)
        return if (wrapper.exists() && wrapper.isFile) wrapper else null
    }

    fun toggleSandbox(context: Context, enabled: Boolean): JSONObject {
        val dataRoot = dataRootDir(context)
        val policy = readStoragePolicy(context)
        val execPlan = resolveProotExecution(context, policy)
        val rootfs = rootfsDir(context)
        val wrapper = wrapperFile(context)
        val raw = readRawState(context)
        val installed = (raw?.optBoolean("installed", false) ?: false) &&
            File(rootfs, "bin/sh").exists()
        val bindMounts = buildBindMounts(dataRoot.absolutePath, policy)
        val roEnforcement = if (policy.rootEnabled) "kernel_ro_bind_capable" else "pdp_policy_wrapper"

        if (enabled && !installed) {
            return buildStateJson(
                installed = false,
                enabled = false,
                alpineVersion = "",
                rootfsPath = rootfs.absolutePath,
                wrapperPath = wrapper.absolutePath,
                prootBinPath = execPlan.executablePath,
                prootAvailable = execPlan.available,
                executionMode = execPlan.executionMode,
                roEnforcement = roEnforcement,
                lastError = "PRoot Alpine sandbox is not installed yet",
                bindMounts = bindMounts,
            ).also { writeAtomically(stateFile(context), it.toString(2)) }
        }
        if (enabled) {
            regenerateWrapper(context)
        }
        return buildStateJson(
            installed = installed,
            enabled = enabled,
            alpineVersion = raw?.optString("alpineVersion", "") ?: "",
            rootfsPath = rootfs.absolutePath,
            wrapperPath = wrapper.absolutePath,
            prootBinPath = execPlan.executablePath,
            prootAvailable = execPlan.available,
            executionMode = execPlan.executionMode,
            roEnforcement = roEnforcement,
            lastError = if (enabled) "" else (raw?.optString("lastError", "") ?: ""),
            bindMounts = bindMounts,
        ).also { writeAtomically(stateFile(context), it.toString(2)) }
    }

    fun installSandbox(
        context: Context,
        alpineUrl: String = DEFAULT_ALPINE_TARBALL_URL,
        alpineSha256: String? = null,
        prootUrl: String? = null,
        prootSha256: String? = null,
        alpineVersion: String = DEFAULT_ALPINE_VERSION,
    ): JSONObject {
        val dataRoot = dataRootDir(context)
        val prootRoot = File(dataRoot, PROOT_SUBDIR).apply { mkdirs() }
        val staging = File(prootRoot, "staging-${System.currentTimeMillis()}").apply { mkdirs() }
        val policy = readStoragePolicy(context)
        val bindMounts = buildBindMounts(dataRoot.absolutePath, policy)
        val roEnforcement = if (policy.rootEnabled) "kernel_ro_bind_capable" else "pdp_policy_wrapper"

        try {
            val tarball = File(staging, "alpine-minirootfs.tar.gz")
            downloadToFile(alpineUrl, tarball)

            val expectedRootfsSha = parseSha256ChecksumText(alpineSha256)
                ?: parseSha256ChecksumText(runCatching { downloadText("$alpineUrl.sha256") }.getOrNull())
                ?: error("Missing or invalid SHA-256 checksum for Alpine rootfs: $alpineUrl")

            if (!verifySha256(tarball, expectedRootfsSha)) {
                error("Alpine rootfs SHA-256 verification failed (expected=$expectedRootfsSha)")
            }

            val stagedRootfs = File(staging, "rootfs")
            extractTarGzSafely(tarball, stagedRootfs)
            if (!File(stagedRootfs, "bin/sh").exists()) {
                error("Extracted Alpine rootfs is missing /bin/sh")
            }

            val finalRootfs = rootfsDir(context)
            val backupRootfs = File(prootRoot, "rootfs.old")
            if (backupRootfs.exists()) backupRootfs.deleteRecursively()
            if (finalRootfs.exists()) {
                if (!finalRootfs.renameTo(backupRootfs)) {
                    finalRootfs.deleteRecursively()
                }
            }
            if (!stagedRootfs.renameTo(finalRootfs)) {
                stagedRootfs.copyRecursively(finalRootfs, overwrite = true)
            }
            if (backupRootfs.exists()) backupRootfs.deleteRecursively()

            var lastErr = ""
            if (!prootUrl.isNullOrBlank()) {
                val stagedProot = File(staging, "proot")
                downloadToFile(prootUrl, stagedProot)
                val expectedProotSha = parseSha256ChecksumText(prootSha256)
                    ?: error("Missing SHA-256 checksum for PRoot binary: $prootUrl")
                if (!verifySha256(stagedProot, expectedProotSha)) {
                    error("PRoot binary SHA-256 verification failed (expected=$expectedProotSha)")
                }
                val finalProot = prootBinFile(context)
                finalProot.parentFile?.mkdirs()
                val tmpProot = File(finalProot.parentFile, "${finalProot.name}.tmp")
                stagedProot.copyTo(tmpProot, overwrite = true)
                runCatching { Os.chmod(tmpProot.absolutePath, 0b111_101_101) }
                    .onFailure { tmpProot.setExecutable(true, false) }
                if (!tmpProot.renameTo(finalProot)) {
                    tmpProot.copyTo(finalProot, overwrite = true)
                    tmpProot.delete()
                }
            }

            val execPlan = resolveProotExecution(context, policy)
            val wrapper = regenerateWrapper(context) ?: wrapperFile(context)
            if (!execPlan.available) {
                lastErr = "Alpine rootfs installed; supply libproot.so in jniLibs or prootUrl+prootSha256 to enable PRoot execution."
            }

            val status = buildStateJson(
                installed = true,
                enabled = execPlan.available,
                alpineVersion = alpineVersion,
                rootfsPath = finalRootfs.absolutePath,
                wrapperPath = wrapper.absolutePath,
                prootBinPath = execPlan.executablePath,
                prootAvailable = execPlan.available,
                executionMode = execPlan.executionMode,
                roEnforcement = roEnforcement,
                lastError = lastErr,
                bindMounts = bindMounts,
            )
            writeAtomically(stateFile(context), status.toString(2))
            return status
        } catch (e: Exception) {
            val execPlan = resolveProotExecution(context, policy)
            val existing = readRawState(context)
            val installed = (existing?.optBoolean("installed", false) ?: false) &&
                File(rootfsDir(context), "bin/sh").exists()
            val status = buildStateJson(
                installed = installed,
                enabled = installed && (existing?.optBoolean("enabled", false) ?: false),
                alpineVersion = existing?.optString("alpineVersion", "") ?: "",
                rootfsPath = rootfsDir(context).absolutePath,
                wrapperPath = wrapperFile(context).absolutePath,
                prootBinPath = execPlan.executablePath,
                prootAvailable = execPlan.available,
                executionMode = execPlan.executionMode,
                roEnforcement = roEnforcement,
                lastError = e.message ?: e.javaClass.simpleName,
                bindMounts = bindMounts,
            )
            writeAtomically(stateFile(context), status.toString(2))
            return status
        } finally {
            staging.deleteRecursively()
        }
    }

    fun uninstallSandbox(context: Context): JSONObject {
        val dataRoot = dataRootDir(context)
        uninstallAtRoot(dataRoot)
        return getStatus(context)
    }

    private fun downloadToFile(urlStr: String, dest: File) {
        val parsed = URL(urlStr)
        require(parsed.protocol == "https" || parsed.protocol == "http") {
            "Unsupported download protocol: ${parsed.protocol}"
        }
        val conn = (parsed.openConnection() as HttpURLConnection).apply {
            connectTimeout = CONNECT_TIMEOUT_MS
            readTimeout = READ_TIMEOUT_MS
            instanceFollowRedirects = true
            useCaches = false
        }
        try {
            val code = conn.responseCode
            if (code !in 200..299) {
                error("Download failed (HTTP $code): $urlStr")
            }
            conn.inputStream.use { input ->
                FileOutputStream(dest).use { output ->
                    input.copyTo(output)
                }
            }
        } finally {
            conn.disconnect()
        }
    }

    private fun downloadText(urlStr: String): String {
        val parsed = URL(urlStr)
        require(parsed.protocol == "https" || parsed.protocol == "http") {
            "Unsupported download protocol: ${parsed.protocol}"
        }
        val conn = (parsed.openConnection() as HttpURLConnection).apply {
            connectTimeout = CONNECT_TIMEOUT_MS
            readTimeout = CONNECT_TIMEOUT_MS
            instanceFollowRedirects = true
            useCaches = false
        }
        try {
            val code = conn.responseCode
            if (code !in 200..299) error("Checksum fetch failed (HTTP $code): $urlStr")
            return conn.inputStream.bufferedReader(Charsets.UTF_8).use { it.readText() }
        } finally {
            conn.disconnect()
        }
    }
}
