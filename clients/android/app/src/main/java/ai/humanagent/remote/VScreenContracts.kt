package ai.humanagent.remote

import org.json.JSONArray
import org.json.JSONObject
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.regex.Pattern

enum class VScreenChannel(val id: String) {
    ROOT("root"),
    SHIZUKU_ADB("shizuku_adb"),
    ACCESSIBILITY("accessibility"),
    INACTIVE("inactive");

    companion object {
        fun fromId(raw: String?): VScreenChannel {
            return when (raw?.trim()?.lowercase()) {
                "root" -> ROOT
                "shizuku_adb", "shizuku", "adb" -> SHIZUKU_ADB
                "accessibility" -> ACCESSIBILITY
                else -> INACTIVE
            }
        }
    }
}

data class PrivilegeProbeSnapshot(
    val preferredChannel: String = "auto",
    val suAvailable: Boolean = false,
    val rootGranted: Boolean? = null,
    val shizukuInstalled: Boolean = false,
    val shizukuBinderReady: Boolean = false,
    val wirelessAdbReady: Boolean = false,
    val accessibilityEnabled: Boolean = false,
)

data class VScreenDisplaySummary(
    val displayId: Int,
    val width: Int,
    val height: Int,
    val dpi: Int,
    val name: String,
    val packageName: String,
    val activity: String = "",
)

data class VScreenRuntimeStatus(
    val channel: VScreenChannel = VScreenChannel.INACTIVE,
    val serverRunning: Boolean = false,
    val serverPid: Int = -1,
    val serverUid: Int = -1,
    val display0Package: String = "",
    val display0Activity: String = "",
    val foregroundPackage: String = "",
    val foregroundActivity: String = "",
    val displays: List<VScreenDisplaySummary> = emptyList(),
    val userTakeoverActive: Boolean = false,
    val conflictPaused: Boolean = false,
    val previewVisible: Boolean = false,
    val suAvailable: Boolean = false,
    val rootGranted: Boolean = false,
    val shizukuInstalled: Boolean = false,
    val shizukuBinderReady: Boolean = false,
    val wirelessAdbReady: Boolean = false,
    val accessibilityEnabled: Boolean = false,
    val detail: String = "",
)

object VScreenContracts {
    const val DEFAULT_PORT = 10087
    const val LOCAL_HOST = "127.0.0.1"
    const val LOCAL_BASE_URL = "http://$LOCAL_HOST:$DEFAULT_PORT"
    const val TOKEN_HEADER = "X-HA-VScreen-Token"
    const val TOKEN_FILENAME = "vscreen-token"
    const val DEX_ASSET_PATH = "bin/vscreen-server.dex"
    const val DEX_RELATIVE_PATH = "bin/vscreen-server.dex"
    const val SECURITY_CONFIG_FILENAME = "mobile-device-security.json"
    const val SHIZUKU_PACKAGE = "moe.shizuku.privileged.api"

    private val DISPLAY_HEADER_RE = Pattern.compile("^\\s*Display\\s+#(\\d+)\\b.*")
    private val ACTIVITY_RECORD_RE = Pattern.compile(
        "(?:topResumedActivity|mResumedActivity|ResumedActivity|mFocusedApp|mCurrentFocus)[=:\\s]+.*?(?:u\\d+\\s+|\\s)([a-zA-Z0-9._]+)/([a-zA-Z0-9._$]+)",
    )
    private val PACKAGE_RE = Pattern.compile("^[a-zA-Z][a-zA-Z0-9_]*(\\.[a-zA-Z0-9_]+)+$")
    private val HEX_CHARS = "0123456789abcdef".toCharArray()
    private val SECURE_RANDOM = SecureRandom()

    fun generateTokenHex(byteCount: Int = 32): String {
        val bytes = ByteArray(byteCount.coerceAtLeast(16))
        SECURE_RANDOM.nextBytes(bytes)
        val out = CharArray(bytes.size * 2)
        for (i in bytes.indices) {
            val v = bytes[i].toInt() and 0xFF
            out[i * 2] = HEX_CHARS[v ushr 4]
            out[i * 2 + 1] = HEX_CHARS[v and 0x0F]
        }
        return String(out)
    }

    fun isValidTokenFormat(token: String?): Boolean {
        if (token == null) return false
        val t = token.trim()
        if (t.length < 32 || t.length > 256) return false
        return t.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' || it == '-' || it == '_' }
    }

    fun validateTokenHeader(
        expectedToken: String?,
        xTokenHeader: String?,
        authorizationHeader: String?,
    ): Boolean {
        val expected = expectedToken?.trim().orEmpty()
        if (expected.isEmpty()) return false
        val expectedBytes = expected.toByteArray(Charsets.UTF_8)

        val candidateX = xTokenHeader?.trim().orEmpty()
        if (candidateX.isNotEmpty() && MessageDigest.isEqual(expectedBytes, candidateX.toByteArray(Charsets.UTF_8))) {
            return true
        }

        val auth = authorizationHeader?.trim().orEmpty()
        if (auth.length > 7 && auth.substring(0, 7).equals("Bearer ", ignoreCase = true)) {
            val bearer = auth.substring(7).trim()
            if (bearer.isNotEmpty() && MessageDigest.isEqual(expectedBytes, bearer.toByteArray(Charsets.UTF_8))) {
                return true
            }
        }
        return false
    }

    /**
     * Selects the best available privilege channel honoring explicit preference when ready,
     * falling back strictly in order: Root -> Shizuku/Wireless ADB -> Accessibility -> Inactive.
     */
    fun selectPrivilegeChannel(probe: PrivilegeProbeSnapshot): VScreenChannel {
        val pref = probe.preferredChannel.trim().lowercase()
        val effectiveRoot = probe.rootGranted ?: probe.suAvailable
        val adbOrShizukuReady = probe.shizukuBinderReady || probe.wirelessAdbReady

        when (pref) {
            "root" -> if (effectiveRoot) return VScreenChannel.ROOT
            "shizuku_adb", "shizuku", "adb" -> if (adbOrShizukuReady) return VScreenChannel.SHIZUKU_ADB
            "accessibility" -> if (probe.accessibilityEnabled) return VScreenChannel.ACCESSIBILITY
        }

        return when {
            effectiveRoot -> VScreenChannel.ROOT
            adbOrShizukuReady -> VScreenChannel.SHIZUKU_ADB
            probe.accessibilityEnabled -> VScreenChannel.ACCESSIBILITY
            else -> VScreenChannel.INACTIVE
        }
    }

    fun isSpareUnattendedMode(securityConfigJson: String?): Boolean {
        if (securityConfigJson.isNullOrBlank()) return false
        return runCatching {
            val obj = JSONObject(securityConfigJson)
            obj.optString("securityMode", "").trim().equals("spare_unattended", ignoreCase = true)
        }.getOrDefault(false)
    }

    fun parsePreferredChannel(securityConfigJson: String?): String {
        if (securityConfigJson.isNullOrBlank()) return "auto"
        return runCatching {
            JSONObject(securityConfigJson).optString("preferredChannel", "auto").trim().ifEmpty { "auto" }
        }.getOrDefault("auto")
    }

    fun parseDisplayForegrounds(dumpsysOutput: String): Map<Int, Pair<String, String>> {
        val result = LinkedHashMap<Int, Pair<String, String>>()
        if (dumpsysOutput.isBlank()) return result
        var currentDisplay = -1
        for (line in dumpsysOutput.lineSequence()) {
            val header = DISPLAY_HEADER_RE.matcher(line)
            if (header.matches()) {
                currentDisplay = header.group(1)?.toIntOrNull() ?: -1
                continue
            }
            if (currentDisplay < 0 || result.containsKey(currentDisplay)) continue
            val act = ACTIVITY_RECORD_RE.matcher(line)
            if (act.find()) {
                val pkg = act.group(1).orEmpty()
                val cls = act.group(2).orEmpty()
                if (PACKAGE_RE.matcher(pkg).matches()) {
                    result[currentDisplay] = pkg to cls
                }
            }
        }
        return result
    }

    fun parseDisplayPackages(dumpsysOutput: String): Map<Int, String> {
        val result = LinkedHashMap<Int, String>()
        for ((id, pair) in parseDisplayForegrounds(dumpsysOutput)) {
            result[id] = pair.first
        }
        return result
    }

    fun isDisplay0Conflict(targetPackage: String?, display0Package: String?): Boolean {
        val t = targetPackage?.trim().orEmpty()
        val d0 = display0Package?.trim().orEmpty()
        return t.isNotEmpty() && d0.isNotEmpty() && t == d0
    }

    fun buildLaunchCommand(
        dexPath: String,
        port: Int = DEFAULT_PORT,
        tokenFilePath: String,
    ): String {
        val qDex = shellSingleQuote(dexPath)
        val qToken = shellSingleQuote(tokenFilePath)
        return "CLASSPATH=$qDex app_process /system/bin ai.humanagent.vscreen.VScreenServer --port $port --token-file $qToken"
    }

    fun shellSingleQuote(raw: String): String {
        return "'" + raw.replace("'", "'\"'\"'") + "'"
    }

    fun formatHttpJsonResponse(statusCode: Int, bodyJson: String): String {
        val reason = when (statusCode) {
            200 -> "OK"
            400 -> "Bad Request"
            401 -> "Unauthorized"
            404 -> "Not Found"
            405 -> "Method Not Allowed"
            413 -> "Payload Too Large"
            else -> "Internal Server Error"
        }
        val bytes = bodyJson.toByteArray(Charsets.UTF_8)
        return buildString {
            append("HTTP/1.1 ").append(statusCode).append(' ').append(reason).append("\r\n")
            append("Content-Type: application/json; charset=utf-8\r\n")
            append("Content-Length: ").append(bytes.size).append("\r\n")
            append("Connection: close\r\n")
            append("Cache-Control: no-store\r\n")
            append("\r\n")
            append(bodyJson)
        }
    }

    fun parseHealthResponse(rawJson: String): VScreenRuntimeStatus? {
        return runCatching {
            val obj = JSONObject(rawJson)
            if (!obj.optBoolean("ok", false)) return@runCatching null
            val displaysArr = obj.optJSONArray("displays") ?: JSONArray()
            val displays = ArrayList<VScreenDisplaySummary>()
            for (i in 0 until displaysArr.length()) {
                val d = displaysArr.optJSONObject(i) ?: continue
                displays.add(
                    VScreenDisplaySummary(
                        displayId = d.optInt("displayId", -1),
                        width = d.optInt("width", 0),
                        height = d.optInt("height", 0),
                        dpi = d.optInt("dpi", 0),
                        name = d.optString("name", ""),
                        packageName = d.optString("packageName", ""),
                        activity = d.optString("activity", ""),
                    ),
                )
            }
            val d0Pkg = obj.optString("display0Package", "")
            val d0Act = obj.optString("display0Activity", "")
            VScreenRuntimeStatus(
                channel = VScreenChannel.fromId(obj.optString("mode", "")),
                serverRunning = true,
                serverPid = obj.optInt("pid", -1),
                serverUid = obj.optInt("uid", -1),
                display0Package = d0Pkg,
                display0Activity = d0Act,
                foregroundPackage = obj.optString("foregroundPackage", d0Pkg),
                foregroundActivity = obj.optString("foregroundActivity", d0Act),
                userTakeoverActive = obj.optBoolean("userTakeoverActive", false),
                displays = displays,
            )
        }.getOrNull()
    }

    fun statusToJson(status: VScreenRuntimeStatus): JSONObject {
        val arr = JSONArray()
        for (d in status.displays) {
            arr.put(
                JSONObject().apply {
                    put("displayId", d.displayId)
                    put("width", d.width)
                    put("height", d.height)
                    put("dpi", d.dpi)
                    put("name", d.name)
                    put("packageName", d.packageName)
                    put("activity", d.activity)
                },
            )
        }
        return JSONObject().apply {
            put("ok", status.serverRunning || status.channel == VScreenChannel.ACCESSIBILITY)
            put("channel", status.channel.id)
            put("serverRunning", status.serverRunning)
            put("pid", status.serverPid)
            put("uid", status.serverUid)
            put("display0Package", status.display0Package)
            put("display0Activity", status.display0Activity)
            put("foregroundPackage", status.foregroundPackage.ifEmpty { status.display0Package })
            put("foregroundActivity", status.foregroundActivity.ifEmpty { status.display0Activity })
            put("displays", arr)
            put("userTakeoverActive", status.userTakeoverActive)
            put("conflictPaused", status.conflictPaused)
            put("previewVisible", status.previewVisible)
            put("suAvailable", status.suAvailable)
            put("rootGranted", status.rootGranted)
            put("shizukuInstalled", status.shizukuInstalled)
            put("shizukuBinderReady", status.shizukuBinderReady)
            put("wirelessAdbReady", status.wirelessAdbReady)
            put("accessibilityEnabled", status.accessibilityEnabled)
            put("detail", status.detail)
        }
    }
}
