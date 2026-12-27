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
    const val ANDROID_DEFAULT_DOCUMENTS_DIR = "/storage/emulated/0/Documents/HumanAgent"
    const val ANDROID_DEFAULT_DOWNLOADS_DIR = "/storage/emulated/0/Download/HumanAgent"
    const val ANDROID_DEFAULT_PICTURES_DIR = "/storage/emulated/0/Pictures/HumanAgent"
    val ANDROID_DEFAULT_WRITABLE_ALLOWLIST: List<String> = listOf(
        ANDROID_DEFAULT_DOCUMENTS_DIR,
        ANDROID_DEFAULT_DOWNLOADS_DIR,
        ANDROID_DEFAULT_PICTURES_DIR,
    )
    const val TEMP_MAX_AGE_MS: Long = 24L * 3600L * 1000L
    const val TEMP_MAX_BYTES: Long = 256L * 1024L * 1024L
    val DEFAULT_SECCOMP_RETRY_EXIT_CODES: List<Int> = listOf(159, 139, 134, 31, 11, 6)
    private val EXTERNAL_ALIASES = listOf("/sdcard", "/storage/self/primary")

    const val STATE_FILENAME = "proot-sandbox.json"
    const val STORAGE_POLICY_FILENAME = "android-storage-policy.json"
    const val PROOT_SUBDIR = "proot"
    const val ROOTFS_REL_PATH = "proot/rootfs"
    const val PROOT_BIN_REL_PATH = "proot/bin/proot"
    const val WRAPPER_REL_PATH = "bin/proot-sh"
    const val PROOT_NATIVE_LIB_NAME = "libproot.so"
    const val PROOT_LOADER_LIB_NAME = "libproot-loader.so"
    const val TALLOC_NATIVE_LIB_NAME = "libtalloc.so"
    const val BUNDLED_ROOTFS_ASSET_PATH = "sandbox/alpine-minirootfs.tgz"
    const val LOCAL_API_URL = "http://127.0.0.1:10086"

    val ALPINE_MIRRORS: List<Pair<String, String>> = listOf(
        "official" to "https://dl-cdn.alpinelinux.org/alpine",
        "tsinghua" to "https://mirrors.tuna.tsinghua.edu.cn/alpine",
        "ustc" to "https://mirrors.ustc.edu.cn/alpine",
        "aliyun" to "https://mirrors.aliyun.com/alpine",
    )

    private const val CONNECT_TIMEOUT_MS = 15_000
    private const val READ_TIMEOUT_MS = 120_000
    private const val MAX_TAR_ENTRIES = 50_000

    data class MountedFolderSpec(
        val alias: String,
        val hostPath: String,
        val readOnly: Boolean = true,
        val treeUri: String = "",
    ) {
        fun toJson(): JSONObject = JSONObject().apply {
            put("alias", alias)
            put("hostPath", hostPath)
            put("readOnly", readOnly)
            put("treeUri", treeUri)
        }
    }

    data class StoragePolicySnapshot(
        val externalReadOnlyByDefault: Boolean = true,
        val rootEnabled: Boolean = false,
        val writableAllowlist: List<String> = ANDROID_DEFAULT_WRITABLE_ALLOWLIST,
        val mountedFolders: List<MountedFolderSpec> = emptyList(),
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

    /**
     * Authoritative sandbox plan returned by the Rust PDP (`POST /api/android/sandbox/plan`
     * or `GET /api/android/sandbox/status`).
     */
    data class RustSandboxPlan(
        val bindMounts: List<BindMountSpec>,
        val roEnforcement: String,
        val mirrorId: String,
        val mirrorUrl: String,
        val seccompRetryExitCodes: List<Int>,
        val tmpMaxAgeMs: Long,
        val tmpMaxBytes: Long,
        val defaultWritableAllowlist: List<String>,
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
        val mountedArr = obj.optJSONArray("mountedFolders")
        val mountedFolders = mutableListOf<MountedFolderSpec>()
        if (mountedArr != null) {
            for (i in 0 until mountedArr.length()) {
                val m = mountedArr.optJSONObject(i) ?: continue
                val alias = m.optString("alias", "").trim()
                val hostPath = m.optString("hostPath", "").trim()
                if (isValidMountAlias(alias) && hostPath.isNotEmpty()) {
                    mountedFolders.add(
                        MountedFolderSpec(
                            alias = alias,
                            hostPath = hostPath,
                            readOnly = m.optBoolean("readOnly", true),
                            treeUri = m.optString("treeUri", "").trim(),
                        ),
                    )
                }
            }
        }
        return StoragePolicySnapshot(
            externalReadOnlyByDefault = roDefault,
            rootEnabled = rootEnabled,
            writableAllowlist = allowlist,
            mountedFolders = mountedFolders,
        )
    }

    internal fun isValidMountAlias(alias: String): Boolean {
        val trimmed = alias.trim()
        if (trimmed.isEmpty() || trimmed == "." || trimmed == ".." || trimmed.length > 64) {
            return false
        }
        return trimmed.all { it.isLetterOrDigit() || it == '.' || it == '_' || it == '-' }
    }

    /**
     * Resolves an Alpine mirror preset id or custom HTTPS URL.
     * Fails closed on blank, non-HTTPS, or shell-unsafe values (matches Rust `resolve_alpine_mirror`).
     */
    internal fun resolveMirror(idOrUrl: String): Pair<String, String> {
        val trimmed = idOrUrl.trim().trimEnd('/')
        if (trimmed.isEmpty()) {
            throw IllegalArgumentException("mirror id or URL must not be empty")
        }
        ALPINE_MIRRORS.firstOrNull { it.first.equals(trimmed, ignoreCase = true) }?.let { return it }
        if (trimmed.startsWith("https://") && !trimmed.any { it.isWhitespace() || it == '\'' || it == '"' || it == ';' }) {
            return "custom" to trimmed
        }
        throw IllegalArgumentException(
            "unsupported Alpine mirror '$trimmed'; use official|tsinghua|ustc|aliyun or an https:// URL",
        )
    }

    internal fun parseRustSandboxPlan(jsonText: String?): RustSandboxPlan? {
        if (jsonText.isNullOrBlank()) return null
        val root = runCatching { JSONObject(jsonText) }.getOrNull() ?: return null
        if (!root.optBoolean("ok", true)) return null
        val statusObj = root.optJSONObject("status") ?: root
        val mountsArr = statusObj.optJSONArray("bindMounts") ?: root.optJSONArray("bindMounts") ?: return null
        val mounts = mutableListOf<BindMountSpec>()
        for (i in 0 until mountsArr.length()) {
            val m = mountsArr.optJSONObject(i) ?: continue
            val host = m.optString("hostPath", "").trim()
            val guest = m.optString("guestPath", "").trim()
            if (host.isNotEmpty() && guest.isNotEmpty()) {
                mounts.add(
                    BindMountSpec(
                        hostPath = host,
                        guestPath = guest,
                        readOnly = m.optBoolean("readOnly", false),
                        reason = m.optString("reason", ""),
                    ),
                )
            }
        }
        val codesArr = root.optJSONArray("seccompRetryExitCodes")
        val codes = if (codesArr != null && codesArr.length() > 0) {
            (0 until codesArr.length()).map { codesArr.optInt(it) }
        } else {
            DEFAULT_SECCOMP_RETRY_EXIT_CODES
        }
        val allowArr = root.optJSONArray("defaultWritableAllowlist")
        val defaultAllow = if (allowArr != null && allowArr.length() > 0) {
            (0 until allowArr.length()).mapNotNull { allowArr.optString(it, "").trim().takeIf(String::isNotEmpty) }
        } else {
            ANDROID_DEFAULT_WRITABLE_ALLOWLIST
        }
        val ageSecs = root.optLong("tmpMaxAgeSecs", TEMP_MAX_AGE_MS / 1000L).coerceAtLeast(1L)
        val maxBytes = root.optLong("tmpMaxBytes", TEMP_MAX_BYTES).coerceAtLeast(1L)
        return RustSandboxPlan(
            bindMounts = mounts,
            roEnforcement = statusObj.optString("roEnforcement", "pdp_policy_wrapper").ifBlank { "pdp_policy_wrapper" },
            mirrorId = statusObj.optString("mirrorId", "official").ifBlank { "official" },
            mirrorUrl = statusObj.optString("mirrorUrl", DEFAULT_ALPINE_MIRROR).ifBlank { DEFAULT_ALPINE_MIRROR },
            seccompRetryExitCodes = codes,
            tmpMaxAgeMs = ageSecs * 1000L,
            tmpMaxBytes = maxBytes,
            defaultWritableAllowlist = defaultAllow,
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
                hostPath = "$workspaceHost/tmp",
                guestPath = "/tmp",
                readOnly = false,
                reason = "standard_temp_rw",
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

        // Canonical user-visible HumanAgent shortcuts inside PRoot (always bound for Local Edition parity).
        val canonicalShortcuts = listOf(
            ANDROID_DEFAULT_DOCUMENTS_DIR to "/mnt/documents",
            ANDROID_DEFAULT_DOWNLOADS_DIR to "/mnt/downloads",
            ANDROID_DEFAULT_PICTURES_DIR to "/mnt/pictures",
        )
        for ((hostDir, guestDir) in canonicalShortcuts) {
            mounts.add(
                BindMountSpec(
                    hostPath = hostDir,
                    guestPath = guestDir,
                    readOnly = false,
                    reason = "canonical_visible_rw",
                ),
            )
        }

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

        for (entry in policy.mountedFolders) {
            if (!isValidMountAlias(entry.alias)) continue
            val canon = normalizeAbsolutePath(entry.hostPath) ?: continue
            if (canon == ANDROID_EXTERNAL_ROOT || !canon.startsWith("$ANDROID_EXTERNAL_ROOT/")) continue
            if (!policy.rootEnabled && isRestrictedAndroidPath(canon)) continue
            mounts.add(
                BindMountSpec(
                    hostPath = canon,
                    guestPath = "/mnt/mounts/${entry.alias}",
                    readOnly = entry.readOnly,
                    reason = if (entry.readOnly) "saf_mount_ro" else "saf_mount_rw",
                ),
            )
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
        prootLoaderPath: String? = null,
        extraLibDir: String? = null,
        nativeLibDir: String? = null,
        seccompDisabled: Boolean = false,
        timezoneId: String? = null,
        proxyEnv: Map<String, String> = emptyMap(),
        bindMountsOverride: List<BindMountSpec>? = null,
        seccompRetryExitCodes: List<Int> = DEFAULT_SECCOMP_RETRY_EXIT_CODES,
    ): String {
        val mounts = bindMountsOverride?.takeIf { it.isNotEmpty() } ?: buildBindMounts(dataRootPath, policy)
        val retryCodesPattern = seccompRetryExitCodes.ifEmpty { DEFAULT_SECCOMP_RETRY_EXIT_CODES }
            .joinToString("|") { it.toString() }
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
        val ldParts = listOfNotNull(extraLibDir, nativeLibDir)
        return buildString {
            appendLine("#!/system/bin/sh")
            appendLine("# Generated by PRootSandboxManager from android-storage-policy.json (SSOT).")
            appendLine("# Note: PRoot does not enforce kernel MS_RDONLY on -b; write restrictions on")
            appendLine("# /mnt/sdcard are enforced by ha-operators PDP (SANDBOX_EXEC_POLICY_TABLE).")
            appendLine("set -u")
            appendLine("export PROOT_TMP_DIR=${shellQuote(prootTmp)}")
            appendLine("mkdir -p \"\$PROOT_TMP_DIR\"")
            appendLine("export HOME=/workspace")
            appendLine("export TERM=\${TERM:-xterm-256color}")
            appendLine("export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
            appendLine("export HA_LOCAL_API_URL=${shellQuote(LOCAL_API_URL)}")
            appendLine("export HA_PROOT_RO_DEFAULT=$roFlag")
            appendLine("export HA_PROOT_ROOT_ENABLED=$rootFlag")
            appendLine("export HA_PROOT_WRITABLE_ALLOWLIST=${shellQuote(allowlistColon)}")
            if (!timezoneId.isNullOrBlank()) {
                appendLine("export TZ=${shellQuote(timezoneId)}")
            }
            if (ldParts.isNotEmpty()) {
                val prefix = ldParts.joinToString(":")
                appendLine("export LD_LIBRARY_PATH=${shellQuote(prefix)}\${LD_LIBRARY_PATH:+:\$LD_LIBRARY_PATH}")
            }
            if (!prootLoaderPath.isNullOrBlank()) {
                appendLine("export PROOT_LOADER=${shellQuote(prootLoaderPath)}")
            }
            for ((k, v) in proxyEnv) {
                if (v.isNotBlank()) {
                    appendLine("export $k=${shellQuote(v)}")
                }
            }
            if (seccompDisabled) {
                appendLine("export PROOT_NO_SECCOMP=1")
            }
            appendLine("run_proot() {")
            appendLine("  _ha_cwd=\"\${HA_PROOT_GUEST_CWD:-/workspace}\"")
            appendLine("  if [ \"\${HA_PROOT_DYNAMIC_MOUNTS:-0}\" = \"1\" ] && [ \"\${1:-}\" = \"-c\" ] && [ \"\$#\" -eq 2 ]; then")
            appendLine("    _ha_cmd=\"\$2\"")
            appendLine("    set -- -r ${shellQuote(rootfsDir)} -0 -w \"\$_ha_cwd\" --kill-on-exit -b /dev -b /proc -b /sys -b ${shellQuote("$dataRootPath:/workspace")} -b ${shellQuote("$ANDROID_EXTERNAL_ROOT:/mnt/sdcard")}")
            appendLine("    if [ -n \"\${HA_PROOT_EXTRA_BINDS:-}\" ]; then")
            appendLine("      _ha_old_ifs=\"\$IFS\"")
            appendLine("      IFS='|'")
            appendLine("      for _ha_pair in \$HA_PROOT_EXTRA_BINDS; do")
            appendLine("        if [ -n \"\$_ha_pair\" ]; then set -- \"\$@\" -b \"\$_ha_pair\"; fi")
            appendLine("      done")
            appendLine("      IFS=\"\$_ha_old_ifs\"")
            appendLine("    fi")
            appendLine("    $execPrefix \"\$@\" /bin/sh -c \"\$_ha_cmd\"")
            appendLine("    return \$?")
            appendLine("  fi")
            appendLine("  $execPrefix \\")
            appendLine("    -r ${shellQuote(rootfsDir)} \\")
            appendLine("    -0 \\")
            appendLine("    -w \"\$_ha_cwd\" \\")
            appendLine("    --kill-on-exit \\")
            appendLine("    -b /dev \\")
            appendLine("    -b /proc \\")
            appendLine("    -b /sys \\")
            appendLine(bindArgs.prependIndent("  ") + " \\")
            appendLine("    /bin/sh \"\$@\"")
            appendLine("}")
            appendLine("if [ \"\${PROOT_NO_SECCOMP:-0}\" = \"1\" ]; then")
            appendLine("  run_proot \"\$@\"")
            appendLine("  exit \$?")
            appendLine("fi")
            appendLine("run_proot \"\$@\"")
            appendLine("rc=\$?")
            appendLine("case \"\$rc\" in")
            appendLine("  $retryCodesPattern)")
            appendLine("    export PROOT_NO_SECCOMP=1")
            appendLine("    run_proot \"\$@\"")
            appendLine("    exit \$?")
            appendLine("    ;;")
            appendLine("esac")
            appendLine("exit \$rc")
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
                        if (target.exists() || Files.isSymbolicLink(target.toPath())) {
                            runCatching { Files.deleteIfExists(target.toPath()) }
                        }
                        runCatching {
                            Files.createSymbolicLink(target.toPath(), Paths.get(rawLink))
                        }.onFailure { err ->
                            // Fallback for absolute guest links like /bin/busybox if OS blocks symlink creation.
                            if (rawLink == "/bin/busybox" && File(destCanonical, "bin/busybox").exists()) {
                                runCatching {
                                    Files.createSymbolicLink(target.toPath(), Paths.get("busybox"))
                                }
                            } else {
                                android.util.Log.w("PRootSandbox", "symlink failed $fullName -> $rawLink: ${err.message}")
                            }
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

    internal fun isRootfsShellPresent(rootfs: File): Boolean {
        val shFile = File(rootfs, "bin/sh")
        val shPath = shFile.toPath()
        // In Alpine minirootfs, bin/sh is an absolute symlink -> /bin/busybox, which appears
        // dangling to java.io.File.exists() on the Android host. Check NOFOLLOW_LINKS and busybox.
        if (Files.isSymbolicLink(shPath) || shFile.exists()) {
            return true
        }
        return File(rootfs, "bin/busybox").exists()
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
        mirrorId: String = "official",
        mirrorUrl: String = DEFAULT_ALPINE_MIRROR,
        seccompDisabled: Boolean = false,
        rootfsSizeBytes: Long = 0L,
        nativeLibDir: String = "",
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
            put("mirrorId", mirrorId)
            put("mirrorUrl", mirrorUrl)
            put("seccompDisabled", seccompDisabled)
            put("rootfsSizeBytes", rootfsSizeBytes)
            put("nativeLibDir", nativeLibDir)
            put("lastError", lastError)
            put("updatedAt", updatedAt)
            put("bindMounts", mountsArr)
        }
    }

    internal fun needsWrapperRegenerationForNativeLibDir(
        wrapperScript: String?,
        currentNativeLibDir: String,
        recordedNativeLibDir: String,
    ): Boolean {
        if (currentNativeLibDir.isBlank()) return false
        if (recordedNativeLibDir.isNotBlank() && recordedNativeLibDir != currentNativeLibDir) return true
        if (wrapperScript.isNullOrBlank()) return true
        val nativeLibMatches = Regex("""'/data/app/[^']*?/lib/[^']+/libproot\.so'""").findAll(wrapperScript)
        for (m in nativeLibMatches) {
            if (!m.value.contains(currentNativeLibDir)) return true
        }
        if (wrapperScript.contains("libproot.so") && !wrapperScript.contains(currentNativeLibDir)) {
            return true
        }
        return false
    }

    internal fun buildSystemBridgeScript(): String = """
        #!/system/bin/sh
        set -eu
        unset http_proxy https_proxy HTTP_PROXY HTTPS_PROXY
        DATA_ROOT="${'$'}{HUMANAGENT_DATA_ROOT:-$(dirname "$(dirname "$0")")}"
        METHOD="${'$'}{1:-GET}"
        ROUTE="${'$'}{2:-/health}"
        BODY="${'$'}{3:-}"
        case "${'$'}ROUTE" in
          /api/*)
            BASE="${'$'}{HA_LOCAL_API_URL:-http://127.0.0.1:10086}"
            TOKEN_HEADER=""
            TOKEN_VAL=""
            ;;
          *)
            BASE="${'$'}{HA_ANDROID_BRIDGE_URL:-http://127.0.0.1:10088}"
            TOKEN_HEADER="X-HA-Android-Bridge-Token"
            TOKEN_VAL="$(cat "${'$'}DATA_ROOT/android-bridge-token" 2>/dev/null || true)"
            ;;
        esac
        if command -v curl >/dev/null 2>&1; then
          if [ -n "${'$'}TOKEN_HEADER" ] && [ -n "${'$'}TOKEN_VAL" ]; then
            if [ -n "${'$'}BODY" ]; then
              exec curl -fsS --noproxy '*' -X "${'$'}METHOD" -H "${'$'}TOKEN_HEADER: ${'$'}TOKEN_VAL" -H 'Content-Type: application/json' -d "${'$'}BODY" "${'$'}BASE${'$'}ROUTE"
            fi
            exec curl -fsS --noproxy '*' -X "${'$'}METHOD" -H "${'$'}TOKEN_HEADER: ${'$'}TOKEN_VAL" "${'$'}BASE${'$'}ROUTE"
          fi
          if [ -n "${'$'}BODY" ]; then
            exec curl -fsS --noproxy '*' -X "${'$'}METHOD" -H 'Content-Type: application/json' -d "${'$'}BODY" "${'$'}BASE${'$'}ROUTE"
          fi
          exec curl -fsS --noproxy '*' -X "${'$'}METHOD" "${'$'}BASE${'$'}ROUTE"
        fi
        if command -v toybox >/dev/null 2>&1 && [ "${'$'}METHOD" = "GET" ]; then
          if [ -n "${'$'}TOKEN_HEADER" ] && [ -n "${'$'}TOKEN_VAL" ]; then
            exec toybox wget -q -O - --header="${'$'}TOKEN_HEADER: ${'$'}TOKEN_VAL" "${'$'}BASE${'$'}ROUTE"
          fi
          exec toybox wget -q -O - "${'$'}BASE${'$'}ROUTE"
        fi
        echo "ha-bridge: curl or toybox wget unavailable" >&2
        exit 127
    """.trimIndent() + "\n"

    internal fun installSystemBridgeScript(dataRoot: File) {
        val binFile = File(dataRoot, "bin/ha-bridge")
        runCatching {
            writeAtomically(binFile, buildSystemBridgeScript())
            Os.chmod(binFile.absolutePath, 0b111_101_101)
        }.onFailure { binFile.setExecutable(true, false) }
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

    private fun probeDirectExec(bin: File): Boolean {
        if (!bin.exists() || !bin.isFile || !bin.canExecute()) return false
        return runCatching {
            val proc = ProcessBuilder(bin.absolutePath, "--version")
                .redirectErrorStream(true)
                .start()
            val finished = proc.waitFor(2, java.util.concurrent.TimeUnit.SECONDS)
            if (!finished) {
                proc.destroyForcibly()
                false
            } else {
                proc.exitValue() == 0
            }
        }.getOrDefault(false)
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
            val allowDirectWithoutProbe = android.os.Build.VERSION.SDK_INT < 29
            if (dataBin.canExecute() && (allowDirectWithoutProbe || probeDirectExec(dataBin))) {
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
        val currentNativeLibDir = context.applicationInfo.nativeLibraryDir.orEmpty()
        val raw = readRawState(context)
        val rootfs = rootfsDir(context)
        val wrapper = wrapperFile(context)
        val installed = (raw?.optBoolean("installed", false) ?: false) &&
            isRootfsShellPresent(rootfs)
        val enabled = installed && (raw?.optBoolean("enabled", false) ?: false)
        val bindMounts = buildBindMounts(dataRoot.absolutePath, policy)
        val roEnforcement = if (policy.rootEnabled) "kernel_ro_bind_capable" else "pdp_policy_wrapper"
        val mirrorId = raw?.optString("mirrorId", "official")?.ifBlank { "official" } ?: "official"
        val mirrorUrl = raw?.optString("mirrorUrl", DEFAULT_ALPINE_MIRROR)?.ifBlank { DEFAULT_ALPINE_MIRROR } ?: DEFAULT_ALPINE_MIRROR
        val seccompDisabled = raw?.optBoolean("seccompDisabled", false) ?: false
        val rootfsSize = if (installed) computeDirBytes(rootfs, 40_000) else 0L
        val recordedNativeLibDir = raw?.optString("nativeLibDir", "").orEmpty()
        val wrapperText = if (wrapper.exists()) runCatching { wrapper.readText(Charsets.UTF_8) }.getOrNull() else null
        val verifiedAvailable = execPlan.available && File(execPlan.executablePath).exists()

        val stateObj = buildStateJson(
            installed = installed,
            enabled = enabled,
            alpineVersion = raw?.optString("alpineVersion", "") ?: "",
            rootfsPath = rootfs.absolutePath,
            wrapperPath = wrapper.absolutePath,
            prootBinPath = execPlan.executablePath,
            prootAvailable = verifiedAvailable,
            executionMode = if (verifiedAvailable) execPlan.executionMode else "unavailable",
            roEnforcement = roEnforcement,
            lastError = raw?.optString("lastError", "") ?: "",
            bindMounts = bindMounts,
            updatedAt = raw?.optLong("updatedAt", System.currentTimeMillis()) ?: System.currentTimeMillis(),
            mirrorId = mirrorId,
            mirrorUrl = mirrorUrl,
            seccompDisabled = seccompDisabled,
            rootfsSizeBytes = rootfsSize,
            nativeLibDir = currentNativeLibDir,
        )

        if (installed && needsWrapperRegenerationForNativeLibDir(wrapperText, currentNativeLibDir, recordedNativeLibDir)) {
            regenerateWrapper(context)
            writeAtomically(stateFile(context), stateObj.toString(2))
        }
        return stateObj
    }

    private fun ensureCompatLibDir(context: Context): String? {
        val nativeDir = File(context.applicationInfo.nativeLibraryDir)
        val tallocSrc = File(nativeDir, TALLOC_NATIVE_LIB_NAME)
        if (!tallocSrc.exists()) return null
        val compatDir = File(File(dataRootDir(context), PROOT_SUBDIR), "lib").apply { mkdirs() }
        val tallocLink = File(compatDir, "libtalloc.so.2")
        runCatching {
            val targetPath = tallocSrc.toPath()
            val linkPath = tallocLink.toPath()
            if (Files.isSymbolicLink(linkPath) && Files.readSymbolicLink(linkPath) == targetPath) {
                return compatDir.absolutePath
            }
            if (tallocLink.exists() || Files.isSymbolicLink(linkPath)) {
                tallocLink.delete()
            }
            Os.symlink(tallocSrc.absolutePath, tallocLink.absolutePath)
        }.onFailure {
            runCatching {
                tallocSrc.copyTo(tallocLink, overwrite = true)
            }
        }
        return compatDir.absolutePath
    }

    private fun detectSystemProxyEnv(): Map<String, String> {
        val host = System.getProperty("http.proxyHost")?.trim().orEmpty()
        val port = System.getProperty("http.proxyPort")?.trim().orEmpty()
        if (host.isEmpty() || port.isEmpty()) return emptyMap()
        val url = "http://$host:$port"
        val nonProxy = System.getProperty("http.nonProxyHosts")?.trim().orEmpty()
            .replace('|', ',')
            .ifEmpty { "localhost,127.0.0.1" }
        return linkedMapOf(
            "HTTP_PROXY" to url,
            "HTTPS_PROXY" to url,
            "http_proxy" to url,
            "https_proxy" to url,
            "NO_PROXY" to nonProxy,
            "no_proxy" to nonProxy,
        )
    }

    fun refreshDns(context: Context) {
        val rootfs = rootfsDir(context)
        if (!rootfs.isDirectory) return
        val servers = linkedSetOf<String>()
        runCatching {
            val cm = context.getSystemService(android.net.ConnectivityManager::class.java)
            val lp = cm?.getLinkProperties(cm.activeNetwork)
            lp?.dnsServers?.forEach { addr ->
                val ip = addr.hostAddress?.trim().orEmpty()
                if (ip.isNotEmpty()) servers.add(ip)
            }
        }
        if (servers.isEmpty()) {
            servers.add("1.1.1.1")
            servers.add("8.8.8.8")
        }
        val content = servers.joinToString("\n", postfix = "\n") { "nameserver $it" }
        runCatching { writeAtomically(File(rootfs, "etc/resolv.conf"), content) }
    }

    private fun writeGuestBridgeScript(rootfs: File) {
        val bridgeFile = File(rootfs, "usr/local/bin/ha-bridge")
        val content = """
            #!/bin/sh
            set -eu
            # BusyBox wget ignores NO_PROXY; always bypass proxy for localhost kernel bridge calls.
            unset http_proxy https_proxy HTTP_PROXY HTTPS_PROXY
            API="${'$'}{HA_LOCAL_API_URL:-http://127.0.0.1:10086}"
            METHOD="${'$'}{1:-GET}"
            ROUTE="${'$'}{2:-/api/health}"
            BODY="${'$'}{3:-}"
            if command -v curl >/dev/null 2>&1; then
              if [ -n "${'$'}BODY" ]; then
                exec curl -fsS --noproxy '*' -X "${'$'}METHOD" -H 'Content-Type: application/json' -d "${'$'}BODY" "${'$'}API${'$'}ROUTE"
              fi
              exec curl -fsS --noproxy '*' -X "${'$'}METHOD" "${'$'}API${'$'}ROUTE"
            fi
            if [ "${'$'}METHOD" = "GET" ]; then
              exec wget -qO- -Y off "${'$'}API${'$'}ROUTE"
            fi
            exec wget -qO- -Y off --header='Content-Type: application/json' --post-data="${'$'}BODY" "${'$'}API${'$'}ROUTE"
        """.trimIndent() + "\n"
        runCatching {
            writeAtomically(bridgeFile, content)
            Os.chmod(bridgeFile.absolutePath, 0b111_101_101)
        }.onFailure { bridgeFile.setExecutable(true, false) }
    }

    fun writeAlpineRepositories(rootfs: File, mirrorUrl: String, alpineVersion: String = DEFAULT_ALPINE_VERSION) {
        val parts = alpineVersion.trim().split(".")
        val branch = if (parts.size >= 2 && parts[0].all(Char::isDigit) && parts[1].all(Char::isDigit)) {
            "v${parts[0]}.${parts[1]}"
        } else {
            DEFAULT_ALPINE_BRANCH
        }
        val body = "${mirrorUrl.trimEnd('/')}/$branch/main\n${mirrorUrl.trimEnd('/')}/$branch/community\n"
        runCatching { writeAtomically(File(rootfs, "etc/apk/repositories"), body) }
    }

    fun ensureBundledSandboxInstalled(context: Context): JSONObject {
        val dataRoot = dataRootDir(context)
        installSystemBridgeScript(dataRoot)
        val rootfs = rootfsDir(context)
        val currentNativeLibDir = context.applicationInfo.nativeLibraryDir.orEmpty()
        val hasRootfs = isRootfsShellPresent(rootfs)
        if (hasRootfs) {
            refreshDns(context)
            writeGuestBridgeScript(rootfs)
            val raw = readRawState(context)
            val wrapper = wrapperFile(context)
            val wrapperText = if (wrapper.exists()) runCatching { wrapper.readText(Charsets.UTF_8) }.getOrNull() else null
            val needsRegen = needsWrapperRegenerationForNativeLibDir(
                wrapperText,
                currentNativeLibDir,
                raw?.optString("nativeLibDir", "").orEmpty(),
            )
            if (needsRegen || !wrapper.exists()) {
                regenerateWrapper(context)
            }
            val policy = readStoragePolicy(context)
            val execPlan = resolveProotExecution(context, policy)
            val verifiedAvailable = execPlan.available && File(execPlan.executablePath).exists()
            val cur = getStatus(context)
            if (cur.optBoolean("installed", false) && !needsRegen && raw?.optString("nativeLibDir", "") == currentNativeLibDir) {
                return cur
            }
            val updated = buildStateJson(
                installed = true,
                enabled = if (raw?.has("enabled") == true) raw.optBoolean("enabled", verifiedAvailable) else verifiedAvailable,
                alpineVersion = raw?.optString("alpineVersion", DEFAULT_ALPINE_VERSION)?.ifBlank { DEFAULT_ALPINE_VERSION } ?: DEFAULT_ALPINE_VERSION,
                rootfsPath = rootfs.absolutePath,
                wrapperPath = wrapperFile(context).absolutePath,
                prootBinPath = execPlan.executablePath,
                prootAvailable = verifiedAvailable,
                executionMode = if (verifiedAvailable) execPlan.executionMode else "unavailable",
                roEnforcement = if (policy.rootEnabled) "kernel_ro_bind_capable" else "pdp_policy_wrapper",
                lastError = "",
                bindMounts = buildBindMounts(dataRoot.absolutePath, policy),
                mirrorId = cur.optString("mirrorId", "official"),
                mirrorUrl = cur.optString("mirrorUrl", DEFAULT_ALPINE_MIRROR),
                seccompDisabled = cur.optBoolean("seccompDisabled", false),
                rootfsSizeBytes = computeDirBytes(rootfs, 40_000),
                nativeLibDir = currentNativeLibDir,
            )
            writeAtomically(stateFile(context), updated.toString(2))
            return updated
        }

        val hasAsset = runCatching {
            context.assets.open(BUNDLED_ROOTFS_ASSET_PATH).use { true }
        }.getOrDefault(false)
        if (!hasAsset) return getStatus(context)

        val prootRoot = File(dataRoot, PROOT_SUBDIR).apply { mkdirs() }
        val staging = File(prootRoot, "bundled-staging-${System.currentTimeMillis()}").apply { mkdirs() }
        val policy = readStoragePolicy(context)
        val raw = readRawState(context)
        val (mirrorId, mirrorUrl) = resolveMirror(
            raw?.optString("mirrorId", "official")?.ifBlank { "official" } ?: "official",
        )
        return try {
            val tarball = File(staging, "alpine-minirootfs.tar.gz")
            context.assets.open(BUNDLED_ROOTFS_ASSET_PATH).use { input ->
                FileOutputStream(tarball).use { output -> input.copyTo(output) }
            }
            val stagedRootfs = File(staging, "rootfs")
            extractTarGzSafely(tarball, stagedRootfs)
            if (!isRootfsShellPresent(stagedRootfs)) {
                error("Bundled Alpine rootfs is missing /bin/sh")
            }
            if (rootfs.exists()) rootfs.deleteRecursively()
            if (!stagedRootfs.renameTo(rootfs)) {
                stagedRootfs.copyRecursively(rootfs, overwrite = true)
            }
            refreshDns(context)
            writeAlpineRepositories(rootfs, mirrorUrl, DEFAULT_ALPINE_VERSION)
            writeGuestBridgeScript(rootfs)
            val execPlan = resolveProotExecution(context, policy)
            val verifiedAvailable = execPlan.available && File(execPlan.executablePath).exists()
            val wrapper = regenerateWrapper(context) ?: wrapperFile(context)
            val status = buildStateJson(
                installed = true,
                enabled = verifiedAvailable,
                alpineVersion = DEFAULT_ALPINE_VERSION,
                rootfsPath = rootfs.absolutePath,
                wrapperPath = wrapper.absolutePath,
                prootBinPath = execPlan.executablePath,
                prootAvailable = verifiedAvailable,
                executionMode = if (verifiedAvailable) execPlan.executionMode else "unavailable",
                roEnforcement = if (policy.rootEnabled) "kernel_ro_bind_capable" else "pdp_policy_wrapper",
                lastError = if (verifiedAvailable) "" else "libproot.so missing in nativeLibraryDir",
                bindMounts = buildBindMounts(dataRoot.absolutePath, policy),
                mirrorId = mirrorId,
                mirrorUrl = mirrorUrl,
                seccompDisabled = false,
                rootfsSizeBytes = computeDirBytes(rootfs, 40_000),
                nativeLibDir = currentNativeLibDir,
            )
            writeAtomically(stateFile(context), status.toString(2))
            status
        } catch (e: Exception) {
            val execPlan = resolveProotExecution(context, policy)
            val verifiedAvailable = execPlan.available && File(execPlan.executablePath).exists()
            val status = buildStateJson(
                installed = false,
                enabled = false,
                alpineVersion = "",
                rootfsPath = rootfs.absolutePath,
                wrapperPath = wrapperFile(context).absolutePath,
                prootBinPath = execPlan.executablePath,
                prootAvailable = verifiedAvailable,
                executionMode = if (verifiedAvailable) execPlan.executionMode else "unavailable",
                roEnforcement = if (policy.rootEnabled) "kernel_ro_bind_capable" else "pdp_policy_wrapper",
                lastError = e.message ?: e.javaClass.simpleName,
                bindMounts = buildBindMounts(dataRoot.absolutePath, policy),
                mirrorId = mirrorId,
                mirrorUrl = mirrorUrl,
                nativeLibDir = currentNativeLibDir,
            )
            writeAtomically(stateFile(context), status.toString(2))
            status
        } finally {
            staging.deleteRecursively()
        }
    }

    fun setAlpineMirror(context: Context, idOrUrl: String): JSONObject {
        val (mirrorId, mirrorUrl) = resolveMirror(idOrUrl)
        val rootfs = rootfsDir(context)
        val raw = readRawState(context)
        val alpineVer = raw?.optString("alpineVersion", DEFAULT_ALPINE_VERSION)
            ?.ifBlank { DEFAULT_ALPINE_VERSION } ?: DEFAULT_ALPINE_VERSION
        if (rootfs.isDirectory) {
            writeAlpineRepositories(rootfs, mirrorUrl, alpineVer)
        }
        val cur = getStatus(context)
        cur.put("mirrorId", mirrorId)
        cur.put("mirrorUrl", mirrorUrl)
        cur.put("updatedAt", System.currentTimeMillis())
        writeAtomically(stateFile(context), cur.toString(2))
        return cur
    }

    fun resetSandbox(context: Context): JSONObject {
        uninstallAtRoot(dataRootDir(context))
        return ensureBundledSandboxInstalled(context)
    }

    fun computeDirBytes(dir: File, maxEntries: Int = 40_000): Long {
        if (!dir.exists()) return 0L
        var total = 0L
        var seen = 0
        val stack = ArrayDeque<File>()
        stack.addLast(dir)
        while (stack.isNotEmpty()) {
            val cur = stack.removeLast()
            val children = cur.listFiles() ?: continue
            for (c in children) {
                seen += 1
                if (seen > maxEntries) return total
                val isSym = runCatching { Files.isSymbolicLink(c.toPath()) }.getOrDefault(false)
                if (isSym) continue
                if (c.isDirectory) stack.addLast(c) else if (c.isFile) total += c.length()
            }
        }
        return total
    }

    fun computeStorageUsage(context: Context): JSONObject {
        val root = dataRootDir(context)
        val total = computeDirBytes(root)
        val rootfs = computeDirBytes(rootfsDir(context))
        val logs = computeDirBytes(File(root, "logs"), 10_000)
        val inbox = computeDirBytes(File(root, "inbox"), 10_000)
        val appTmp = computeDirBytes(File(root, "tmp"), 10_000)
        val cache = appTmp +
            computeDirBytes(File(File(root, PROOT_SUBDIR), "tmp"), 10_000) +
            computeDirBytes(context.cacheDir, 10_000)
        val workspace = (total - rootfs - logs - inbox).coerceAtLeast(0L)
        return JSONObject().apply {
            put("ok", true)
            put("totalBytes", total)
            put("workspaceBytes", workspace)
            put("rootfsBytes", rootfs)
            put("logsBytes", logs)
            put("inboxBytes", inbox)
            put("tmpBytes", appTmp)
            put("cacheBytes", cache)
        }
    }

    internal fun fetchRustSandboxPlan(mirrorOverride: String? = null): RustSandboxPlan? {
        return runCatching {
            val conn = (URL("$LOCAL_API_URL/api/android/sandbox/plan").openConnection() as HttpURLConnection).apply {
                requestMethod = "POST"
                doOutput = true
                connectTimeout = 800
                readTimeout = 2_000
                useCaches = false
                setRequestProperty("Content-Type", "application/json; charset=utf-8")
            }
            try {
                val payload = JSONObject().apply {
                    if (!mirrorOverride.isNullOrBlank()) put("mirror", mirrorOverride.trim())
                }.toString().toByteArray(Charsets.UTF_8)
                conn.outputStream.use { it.write(payload) }
                if (conn.responseCode !in 200..299) return@runCatching null
                val body = conn.inputStream.bufferedReader(Charsets.UTF_8).use { it.readText() }
                parseRustSandboxPlan(body)
            } finally {
                conn.disconnect()
            }
        }.getOrNull()
    }

    private fun delegateKernelStorageCleanup(): JSONObject? {
        return runCatching {
            val conn = (URL("$LOCAL_API_URL/api/android/storage/cleanup").openConnection() as HttpURLConnection).apply {
                requestMethod = "POST"
                doOutput = true
                connectTimeout = 800
                readTimeout = 10_000
                useCaches = false
                setRequestProperty("Content-Type", "application/json; charset=utf-8")
            }
            try {
                conn.outputStream.use { it.write("{}".toByteArray(Charsets.UTF_8)) }
                if (conn.responseCode !in 200..299) return@runCatching null
                val body = conn.inputStream.bufferedReader(Charsets.UTF_8).use { it.readText() }
                val json = JSONObject(body)
                if (json.optBoolean("ok", false)) json else null
            } finally {
                conn.disconnect()
            }
        }.getOrNull()
    }

    fun pruneTempDirs(
        context: Context,
        maxAgeMs: Long = TEMP_MAX_AGE_MS,
        maxBytes: Long = TEMP_MAX_BYTES,
    ): JSONObject {
        if (maxAgeMs == TEMP_MAX_AGE_MS && maxBytes == TEMP_MAX_BYTES) {
            delegateKernelStorageCleanup()?.let { return it }
        }
        val now = System.currentTimeMillis()
        val roots = listOf(
            File(dataRootDir(context), "tmp"),
            File(File(dataRootDir(context), PROOT_SUBDIR), "tmp"),
            File(context.cacheDir, "ha-tmp"),
        )
        var removed = 0L
        var freed = 0L
        val survivors = mutableListOf<Triple<Long, Long, File>>()
        for (r in roots) {
            if (!r.isDirectory) continue
            val stack = ArrayDeque<File>()
            stack.addLast(r)
            while (stack.isNotEmpty()) {
                val cur = stack.removeLast()
                cur.listFiles()?.forEach { f ->
                    val isSym = runCatching { Files.isSymbolicLink(f.toPath()) }.getOrDefault(false)
                    if (isSym) return@forEach
                    if (f.isDirectory) {
                        stack.addLast(f)
                    } else if (f.isFile) {
                        val age = (now - f.lastModified()).coerceAtLeast(0L)
                        if (age > maxAgeMs) {
                            val len = f.length()
                            if (f.delete()) {
                                removed += 1
                                freed += len
                            }
                        } else {
                            survivors.add(Triple(f.lastModified(), f.length(), f))
                        }
                    }
                }
            }
        }
        var total = survivors.sumOf { it.second }
        if (total > maxBytes) {
            survivors.sortBy { it.first }
            for ((_, len, f) in survivors) {
                if (total <= maxBytes) break
                if (f.delete()) {
                    removed += 1
                    freed += len
                    total -= len
                }
            }
        }
        return JSONObject().apply {
            put("ok", true)
            put("removedFiles", removed)
            put("freedBytes", freed)
            put("remainingBytes", total)
        }
    }

    fun clearStorageCache(context: Context): JSONObject {
        var freed = 0L
        val appTmp = File(dataRootDir(context), "tmp")
        if (appTmp.isDirectory) {
            freed += computeDirBytes(appTmp, 10_000)
            appTmp.listFiles()?.forEach { it.deleteRecursively() }
        }
        val prootTmp = File(File(dataRootDir(context), PROOT_SUBDIR), "tmp")
        if (prootTmp.isDirectory) {
            freed += computeDirBytes(prootTmp, 10_000)
            prootTmp.listFiles()?.forEach { it.deleteRecursively() }
        }
        if (context.cacheDir.isDirectory) {
            freed += computeDirBytes(context.cacheDir, 10_000)
            context.cacheDir.listFiles()?.forEach { it.deleteRecursively() }
        }
        return JSONObject().apply {
            put("ok", true)
            put("freedBytes", freed)
        }
    }

    fun regenerateWrapper(context: Context): File? {
        val dataRoot = dataRootDir(context)
        installSystemBridgeScript(dataRoot)
        val policy = readStoragePolicy(context)
        val execPlan = resolveProotExecution(context, policy)
        val rootfs = rootfsDir(context)
        if (!isRootfsShellPresent(rootfs)) return null
        val raw = readRawState(context)
        val loaderFile = File(context.applicationInfo.nativeLibraryDir, PROOT_LOADER_LIB_NAME)
        val compatLibDir = ensureCompatLibDir(context)
        val rustPlan = fetchRustSandboxPlan()
        val script = generateWrapperScript(
            prootBin = execPlan.executablePath,
            rootfsDir = rootfs.absolutePath,
            dataRootPath = dataRoot.absolutePath,
            policy = policy,
            useLinker64 = execPlan.useLinker64,
            prootLoaderPath = if (loaderFile.exists()) loaderFile.absolutePath else null,
            extraLibDir = compatLibDir,
            nativeLibDir = context.applicationInfo.nativeLibraryDir,
            seccompDisabled = raw?.optBoolean("seccompDisabled", false) ?: false,
            timezoneId = java.util.TimeZone.getDefault().id,
            proxyEnv = detectSystemProxyEnv(),
            bindMountsOverride = rustPlan?.bindMounts,
            seccompRetryExitCodes = rustPlan?.seccompRetryExitCodes ?: DEFAULT_SECCOMP_RETRY_EXIT_CODES,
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
        val currentNativeLibDir = context.applicationInfo.nativeLibraryDir.orEmpty()
        val installed = (raw?.optBoolean("installed", false) ?: false) &&
            isRootfsShellPresent(rootfs)
        val bindMounts = buildBindMounts(dataRoot.absolutePath, policy)
        val roEnforcement = if (policy.rootEnabled) "kernel_ro_bind_capable" else "pdp_policy_wrapper"
        val mirrorId = raw?.optString("mirrorId", "official")?.ifBlank { "official" } ?: "official"
        val mirrorUrl = raw?.optString("mirrorUrl", DEFAULT_ALPINE_MIRROR)?.ifBlank { DEFAULT_ALPINE_MIRROR } ?: DEFAULT_ALPINE_MIRROR
        val seccompDisabled = raw?.optBoolean("seccompDisabled", false) ?: false
        val rootfsSizeBytes = raw?.optLong("rootfsSizeBytes", 0L)?.takeIf { it > 0L }
            ?: if (installed) computeDirBytes(rootfs, 40_000) else 0L
        val verifiedAvailable = execPlan.available && File(execPlan.executablePath).exists()

        if (enabled && !installed) {
            return buildStateJson(
                installed = false,
                enabled = false,
                alpineVersion = "",
                rootfsPath = rootfs.absolutePath,
                wrapperPath = wrapper.absolutePath,
                prootBinPath = execPlan.executablePath,
                prootAvailable = verifiedAvailable,
                executionMode = if (verifiedAvailable) execPlan.executionMode else "unavailable",
                roEnforcement = roEnforcement,
                lastError = "PRoot Alpine sandbox is not installed yet",
                bindMounts = bindMounts,
                mirrorId = mirrorId,
                mirrorUrl = mirrorUrl,
                seccompDisabled = seccompDisabled,
                rootfsSizeBytes = 0L,
                nativeLibDir = currentNativeLibDir,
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
            prootAvailable = verifiedAvailable,
            executionMode = if (verifiedAvailable) execPlan.executionMode else "unavailable",
            roEnforcement = roEnforcement,
            lastError = if (enabled) "" else (raw?.optString("lastError", "") ?: ""),
            bindMounts = bindMounts,
            mirrorId = mirrorId,
            mirrorUrl = mirrorUrl,
            seccompDisabled = seccompDisabled,
            rootfsSizeBytes = rootfsSizeBytes,
            nativeLibDir = currentNativeLibDir,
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
            if (!isRootfsShellPresent(stagedRootfs)) {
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
                nativeLibDir = context.applicationInfo.nativeLibraryDir.orEmpty(),
            )
            writeAtomically(stateFile(context), status.toString(2))
            return status
        } catch (e: Exception) {
            val execPlan = resolveProotExecution(context, policy)
            val existing = readRawState(context)
            val installed = (existing?.optBoolean("installed", false) ?: false) &&
                isRootfsShellPresent(rootfsDir(context))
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
