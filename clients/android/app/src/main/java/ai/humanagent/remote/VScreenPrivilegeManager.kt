package ai.humanagent.remote

import android.content.Context
import android.content.pm.PackageManager
import android.provider.Settings
import android.system.Os
import android.util.Log
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.net.HttpURLConnection
import java.net.InetSocketAddress
import java.net.Socket
import java.net.URL
import java.util.concurrent.TimeUnit

/**
 * Dual-privilege VirtualDisplay launcher & asset manager:
 * - Extracts `assets/bin/vscreen-server.dex` -> `<filesDir>/humanagent/bin/vscreen-server.dex`.
 * - Maintains random loopback token at `<filesDir>/humanagent/vscreen-token` (`0600`).
 * - Mode B (Root, UID 0): detects `su` and spawns `app_process` server directly.
 * - Mode A (Non-root, UID 2000): detects Shizuku/Sui binder presence, probes local Wireless ADB,
 *   and tracks `HumanAgentAccessibilityService` fallback.
 */
object VScreenPrivilegeManager {
    private const val TAG = "VScreenPrivilege"
    private val SU_PATHS = listOf("/system/xbin/su", "/system/bin/su", "/sbin/su", "/su/bin/su")
    private const val DEFAULT_WIRELESS_ADB_PORT = 5555
    private const val ROOT_GRANT_CACHE_TTL_MS = 15_000L

    private val rootCacheLock = Any()
    @Volatile
    private var cachedRootGranted: Boolean = false
    @Volatile
    private var cachedRootCheckedAtMs: Long = 0L

    fun dataRootDir(context: Context): File = LocalKernelService.dataRootDir(context)

    fun dexFile(context: Context): File = File(dataRootDir(context), VScreenContracts.DEX_RELATIVE_PATH)

    fun tokenFile(context: Context): File = File(dataRootDir(context), VScreenContracts.TOKEN_FILENAME)

    fun securityConfigFile(context: Context): File =
        File(dataRootDir(context), VScreenContracts.SECURITY_CONFIG_FILENAME)

    fun readSecurityConfigText(context: Context): String? {
        val f = securityConfigFile(context)
        if (!f.exists() || !f.isFile) return null
        return runCatching { f.readText(Charsets.UTF_8) }.getOrNull()
    }

    fun isSpareUnattendedEnabled(context: Context): Boolean {
        return VScreenContracts.isSpareUnattendedMode(readSecurityConfigText(context))
    }

    /**
     * Atomically extracts bundled `assets/bin/vscreen-server.dex` to `<filesDir>/humanagent/bin/`.
     * Makes it world-readable (`0644`) so UID 2000 `app_process` (Shizuku/ADB) can also load it.
     */
    fun ensureDexExtracted(context: Context): File? {
        return runCatching {
            val target = dexFile(context)
            target.parentFile?.mkdirs()
            val tmp = File(target.parentFile, "${target.name}.tmp")
            if (tmp.exists()) tmp.delete()
            context.assets.open(VScreenContracts.DEX_ASSET_PATH).use { input ->
                FileOutputStream(tmp).use { output ->
                    input.copyTo(output)
                }
            }
            if (!tmp.renameTo(target)) {
                tmp.copyTo(target, overwrite = true)
                tmp.delete()
            }
            runCatching { Os.chmod(target.parentFile?.absolutePath ?: "", 0b111_101_101) } // 0755
            runCatching { Os.chmod(target.absolutePath, 0b110_100_100) } // 0644
            target
        }.onFailure { err ->
            Log.w(TAG, "Failed to extract ${VScreenContracts.DEX_ASSET_PATH}: ${err.message}")
        }.getOrNull()
    }

    /**
     * Reads or generates `<filesDir>/humanagent/vscreen-token` with strict `0600` permissions.
     */
    fun ensureToken(context: Context): String {
        val file = tokenFile(context)
        file.parentFile?.mkdirs()
        if (file.exists() && file.isFile) {
            val existing = runCatching { file.readText(Charsets.UTF_8).trim() }.getOrDefault("")
            if (VScreenContracts.isValidTokenFormat(existing)) {
                chmod0600(file)
                return existing
            }
        }
        val generated = VScreenContracts.generateTokenHex(32)
        val tmp = File(file.parentFile, "${file.name}.tmp")
        tmp.writeText(generated, Charsets.UTF_8)
        chmod0600(tmp)
        if (!tmp.renameTo(file)) {
            tmp.copyTo(file, overwrite = true)
            tmp.delete()
        }
        chmod0600(file)
        return generated
    }

    fun readToken(context: Context): String {
        val file = tokenFile(context)
        if (!file.exists()) return ""
        return runCatching { file.readText(Charsets.UTF_8).trim() }.getOrDefault("")
    }

    private fun chmod0600(file: File) {
        runCatching {
            Os.chmod(file.absolutePath, 0b110_000_000) // 0600
        }.onFailure {
            file.setReadable(false, false)
            file.setReadable(true, true)
            file.setWritable(false, false)
            file.setWritable(true, true)
        }
    }

    fun findSuBinary(): String? {
        for (path in SU_PATHS) {
            val f = File(path)
            if (f.exists()) return path
        }
        return runCatching {
            val proc = ProcessBuilder("which", "su").start()
            val out = proc.inputStream.bufferedReader().use { it.readText() }.trim()
            if (proc.waitFor(2, TimeUnit.SECONDS) && proc.exitValue() == 0 && out.isNotEmpty()) {
                out.lineSequence().first().trim()
            } else {
                null
            }
        }.getOrNull()
    }

    fun hasGrantedRoot(context: Context, forceRefresh: Boolean = false): Boolean {
        val now = System.currentTimeMillis()
        synchronized(rootCacheLock) {
            if (!forceRefresh && cachedRootCheckedAtMs > 0L && (now - cachedRootCheckedAtMs) < ROOT_GRANT_CACHE_TTL_MS) {
                return cachedRootGranted
            }
        }
        val granted = runCatching {
            RootPrivilegeHelper.requestOrCheckRoot(context).rootGranted
        }.getOrDefault(false)
        synchronized(rootCacheLock) {
            cachedRootGranted = granted
            cachedRootCheckedAtMs = System.currentTimeMillis()
        }
        return granted
    }

    fun isShizukuInstalled(context: Context): Boolean = ShizukuPrivilegeBridge.isInstalled(context)

    fun isShizukuBinderReady(): Boolean = ShizukuPrivilegeBridge.isBinderAlive()

    fun isWirelessAdbPortOpen(port: Int = DEFAULT_WIRELESS_ADB_PORT): Boolean {
        return runCatching {
            Socket().use { socket ->
                socket.connect(InetSocketAddress("127.0.0.1", port), 350)
                true
            }
        }.getOrDefault(false)
    }

    fun isAccessibilityEnabled(context: Context): Boolean {
        if (HumanAgentAccessibilityService.isConnected()) return true
        return HumanAgentAccessibilityService.isEnabledInSettings(context)
    }

    fun probePrivileges(context: Context): PrivilegeProbeSnapshot {
        val preferred = VScreenContracts.parsePreferredChannel(readSecurityConfigText(context))
        val suExists = findSuBinary() != null
        val rootGranted = if (suExists) hasGrantedRoot(context) else false
        return PrivilegeProbeSnapshot(
            preferredChannel = preferred,
            suAvailable = suExists,
            rootGranted = rootGranted,
            shizukuInstalled = isShizukuInstalled(context),
            shizukuBinderReady = isShizukuBinderReady(),
            wirelessAdbReady = isWirelessAdbPortOpen(),
            accessibilityEnabled = isAccessibilityEnabled(context),
        )
    }

    fun buildAdbLaunchGuidance(context: Context): String {
        val dex = dexFile(context).absolutePath
        val tok = tokenFile(context).absolutePath
        return VScreenContracts.buildLaunchCommand(dex, VScreenContracts.DEFAULT_PORT, tok)
    }

    fun queryServerHealth(): VScreenRuntimeStatus? {
        val conn = runCatching {
            (URL("${VScreenContracts.LOCAL_BASE_URL}/vscreen/health").openConnection() as HttpURLConnection).apply {
                requestMethod = "GET"
                connectTimeout = 900
                readTimeout = 900
                useCaches = false
            }
        }.getOrNull() ?: return null
        return try {
            if (conn.responseCode != 200) return null
            val body = conn.inputStream.bufferedReader(Charsets.UTF_8).use { it.readText() }
            VScreenContracts.parseHealthResponse(body)
        } catch (_: Exception) {
            null
        } finally {
            conn.disconnect()
        }
    }

    fun startServerViaRoot(context: Context): Process? {
        val su = findSuBinary() ?: return null
        val dex = ensureDexExtracted(context) ?: return null
        ensureToken(context)
        val cmd = VScreenContracts.buildLaunchCommand(
            dexPath = dex.absolutePath,
            port = VScreenContracts.DEFAULT_PORT,
            tokenFilePath = tokenFile(context).absolutePath,
        )
        val candidates = listOf(
            listOf(su, "-c", cmd),
            listOf(su, "0", "sh", "-c", cmd),
        )
        for (argv in candidates) {
            val proc = runCatching {
                ProcessBuilder(argv)
                    .redirectErrorStream(true)
                    .start()
            }.onFailure { err ->
                Log.w(TAG, "Root launch attempt ${argv.take(3)} failed: ${err.message}")
            }.getOrNull() ?: continue
            // AOSP `su` rejects `-c` immediately (`invalid uid/gid '-c'`); fall through to `su 0 sh -c`.
            if (proc.waitFor(300, TimeUnit.MILLISECONDS)) {
                val exitCode = proc.exitValue()
                if (exitCode == 0) return proc
                val errText = runCatching { proc.inputStream.bufferedReader().use { it.readText() } }.getOrDefault("").trim()
                Log.w(TAG, "Root launch ${argv.take(3)} exited early ($exitCode): $errText")
                continue
            }
            return proc
        }
        return null
    }

    /**
     * Calls authenticated loopback HTTP POST on `127.0.0.1:10087/vscreen/<endpoint>`.
     */
    fun postLoopback(context: Context, endpointPath: String, body: JSONObject, timeoutMs: Int = 6000): JSONObject? {
        val token = readToken(context).ifEmpty { ensureToken(context) }
        val conn = runCatching {
            (URL("${VScreenContracts.LOCAL_BASE_URL}$endpointPath").openConnection() as HttpURLConnection).apply {
                requestMethod = "POST"
                doOutput = true
                connectTimeout = timeoutMs
                readTimeout = timeoutMs
                useCaches = false
                setRequestProperty("Content-Type", "application/json; charset=utf-8")
                setRequestProperty(VScreenContracts.TOKEN_HEADER, token)
            }
        }.getOrNull() ?: return null

        return try {
            conn.outputStream.use { it.write(body.toString().toByteArray(Charsets.UTF_8)) }
            val stream = if (conn.responseCode in 200..299) conn.inputStream else conn.errorStream
            val text = stream?.bufferedReader(Charsets.UTF_8)?.use { it.readText() }.orEmpty()
            if (text.isBlank()) null else JSONObject(text)
        } catch (_: Exception) {
            null
        } finally {
            conn.disconnect()
        }
    }

    fun postShutdown(context: Context, timeoutMs: Int = 2000): Boolean {
        val res = postLoopback(context, "/vscreen/shutdown", JSONObject(), timeoutMs = timeoutMs)
        return res?.optBoolean("ok", false) == true
    }

    fun postTakeover(context: Context, active: Boolean, timeoutMs: Int = 2500): JSONObject? {
        return postLoopback(
            context,
            "/vscreen/takeover",
            JSONObject().put("active", active),
            timeoutMs = timeoutMs,
        )
    }

    fun buildStatusSnapshot(
        context: Context,
        userTakeoverActive: Boolean = VScreenService.isUserTakeoverActive,
        previewVisible: Boolean = VScreenPreviewOverlay.isShowing,
        overrideDetail: String = "",
    ): VScreenRuntimeStatus {
        val probe = probePrivileges(context)
        val health = queryServerHealth()
        val selected = if (health != null) health.channel else VScreenContracts.selectPrivilegeChannel(probe)
        val d0Pkg = health?.display0Package?.ifEmpty {
            HumanAgentAccessibilityService.currentPackageName()
        } ?: HumanAgentAccessibilityService.currentPackageName()
        val d0Act = health?.display0Activity?.ifEmpty {
            HumanAgentAccessibilityService.currentActivityClass()
        } ?: HumanAgentAccessibilityService.currentActivityClass()
        val detail = when {
            overrideDetail.isNotBlank() -> overrideDetail
            health != null -> "VScreen running (${health.channel.id}, pid=${health.serverPid}, displays=${health.displays.size})"
            selected == VScreenChannel.ROOT -> "Root (su) ready — tap start to launch VirtualDisplay server"
            selected == VScreenChannel.SHIZUKU_ADB -> "Shizuku/Wireless ADB ready (UID 2000) — awaiting app_process launch"
            selected == VScreenChannel.ACCESSIBILITY -> "Fallback: Display 0 AccessibilityService active"
            probe.shizukuInstalled -> "Shizuku installed but binder not running — start Shizuku or enable Wireless ADB"
            else -> "No Root / Shizuku / Accessibility privilege active"
        }
        return VScreenRuntimeStatus(
            channel = selected,
            serverRunning = health != null,
            serverPid = health?.serverPid ?: -1,
            serverUid = health?.serverUid ?: -1,
            display0Package = d0Pkg,
            display0Activity = d0Act,
            foregroundPackage = health?.foregroundPackage?.ifEmpty { d0Pkg } ?: d0Pkg,
            foregroundActivity = health?.foregroundActivity?.ifEmpty { d0Act } ?: d0Act,
            displays = health?.displays ?: emptyList(),
            userTakeoverActive = userTakeoverActive || (health?.userTakeoverActive == true),
            conflictPaused = false,
            previewVisible = previewVisible,
            suAvailable = probe.suAvailable,
            rootGranted = probe.rootGranted ?: false,
            shizukuInstalled = probe.shizukuInstalled,
            shizukuBinderReady = probe.shizukuBinderReady,
            wirelessAdbReady = probe.wirelessAdbReady,
            accessibilityEnabled = probe.accessibilityEnabled,
            detail = detail,
        )
    }
}
