package ai.humanagent.remote

import android.content.Context
import android.content.Intent
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

/**
 * Clean-room MIT Root privilege detection, Root-manager discovery (SukiSU Ultra / KernelSU /
 * Magisk / APatch), and one-tap Root full-permission grant helper.
 */
object RootPrivilegeHelper {
    val ROOT_MANAGERS: List<Pair<String, String>> = listOf(
        "com.sukisu.ultra" to "SukiSU Ultra",
        "me.weishu.kernelsu" to "KernelSU",
        "com.rifsxd.ksunext" to "KernelSU Next",
        "me.bmax.apatch" to "APatch",
        "com.topjohnwu.magisk" to "Magisk",
        "io.github.vvb2060.magisk" to "Magisk Alpha",
    )

    private val SU_CANDIDATES = listOf(
        "/system/bin/su",
        "/system/xbin/su",
        "/sbin/su",
        "/su/bin/su",
        "su",
    )

    data class RootProbeResult(
        val suBinaryPath: String?,
        val rootGranted: Boolean,
        val uidOutput: String,
        val managerPackage: String?,
        val managerLabel: String?,
        val error: String,
    )

    data class GrantResult(
        val ok: Boolean,
        val rootGranted: Boolean,
        val managerPackage: String?,
        val managerLabel: String?,
        val output: String,
        val error: String,
    )

    internal fun parseUidZero(output: String?): Boolean {
        if (output.isNullOrBlank()) return false
        return Regex("""\buid=0\b""").containsMatchIn(output)
    }

    internal fun buildRootGrantScript(pkg: String, a11yComponent: String): String {
        val safePkg = pkg.trim()
        val safeComp = a11yComponent.trim()
        return buildString {
            appendLine("pm grant $safePkg android.permission.POST_NOTIFICATIONS 2>/dev/null || true")
            appendLine("appops set $safePkg MANAGE_EXTERNAL_STORAGE allow 2>/dev/null || true")
            appendLine("appops set $safePkg SYSTEM_ALERT_WINDOW allow 2>/dev/null || true")
            appendLine("appops set $safePkg REQUEST_INSTALL_PACKAGES allow 2>/dev/null || true")
            appendLine("appops set $safePkg ACCESS_RESTRICTED_SETTINGS allow 2>/dev/null || true")
            appendLine("dumpsys deviceidle whitelist +$safePkg >/dev/null 2>&1 || true")
            appendLine("CUR=\$(settings get secure enabled_accessibility_services 2>/dev/null || true)")
            appendLine("if [ \"\$CUR\" = \"null\" ]; then CUR=\"\"; fi")
            appendLine("case \":\$CUR:\" in")
            appendLine("  *:\"$safeComp\":*) ;;")
            appendLine("  *)")
            appendLine("    if [ -z \"\$CUR\" ]; then")
            appendLine("      settings put secure enabled_accessibility_services \"$safeComp\"")
            appendLine("    else")
            appendLine("      settings put secure enabled_accessibility_services \"\${CUR}:$safeComp\"")
            appendLine("    fi")
            appendLine("    ;;")
            appendLine("esac")
            appendLine("settings put secure accessibility_enabled 1")
            appendLine("echo HA_ROOT_GRANT_OK")
        }.trimEnd()
    }

    fun detectRootManager(context: Context): Pair<String, String>? {
        val pm = context.packageManager
        for ((pkg, label) in ROOT_MANAGERS) {
            val installed = runCatching {
                @Suppress("DEPRECATION")
                pm.getPackageInfo(pkg, 0)
                true
            }.getOrDefault(false)
            if (installed) return pkg to label
        }
        return null
    }

    private fun runSuCommand(suPath: String, command: String, timeoutSecs: Long = 10L): Triple<Boolean, Int, String> {
        return try {
            val argv = if (suPath == "su") {
                listOf("su", "-c", command)
            } else {
                listOf(suPath, "-c", command)
            }
            val proc = ProcessBuilder(argv).redirectErrorStream(true).start()
            val finished = proc.waitFor(timeoutSecs, TimeUnit.SECONDS)
            if (!finished) {
                proc.destroyForcibly()
                return Triple(false, -1, "su command timed out after ${timeoutSecs}s")
            }
            val out = proc.inputStream.bufferedReader().use { it.readText() }.trim()
            Triple(proc.exitValue() == 0, proc.exitValue(), out)
        } catch (e: Exception) {
            Triple(false, -1, e.message ?: "failed to exec $suPath")
        }
    }

    fun requestOrCheckRoot(context: Context): RootProbeResult {
        val mgr = detectRootManager(context)
        var lastError = ""
        for (candidate in SU_CANDIDATES) {
            if (candidate != "su" && !File(candidate).exists()) continue
            val (ok, code, out) = runSuCommand(candidate, "id", 10L)
            if (ok && parseUidZero(out)) {
                return RootProbeResult(
                    suBinaryPath = candidate,
                    rootGranted = true,
                    uidOutput = out,
                    managerPackage = mgr?.first,
                    managerLabel = mgr?.second,
                    error = "",
                )
            }
            if (out.isNotBlank()) {
                lastError = "exit=$code: $out"
            }
        }
        val err = when {
            lastError.isNotBlank() -> lastError
            mgr != null -> "${mgr.second} 未给本应用开启 Root 权限（KernelSU/SukiSU 会对未授权应用隐藏 su）"
            else -> "未检测到可用的 su 二进制文件"
        }
        return RootProbeResult(
            suBinaryPath = null,
            rootGranted = false,
            uidOutput = "",
            managerPackage = mgr?.first,
            managerLabel = mgr?.second,
            error = err,
        )
    }

    fun openRootManager(context: Context, packageName: String? = null): Boolean {
        val targetPkg = packageName?.takeIf { it.isNotBlank() }
            ?: detectRootManager(context)?.first
            ?: return false
        val intent = context.packageManager.getLaunchIntentForPackage(targetPkg) ?: return false
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return runCatching {
            context.startActivity(intent)
            true
        }.getOrDefault(false)
    }

    private fun persistRootAndStoragePolicy(context: Context) {
        val policyFile = PRootSandboxManager.storagePolicyFile(context)
        policyFile.parentFile?.mkdirs()
        val existing = runCatching {
            if (policyFile.exists()) JSONObject(policyFile.readText(Charsets.UTF_8)) else JSONObject()
        }.getOrElse { JSONObject() }
        existing.put("rootEnabled", true)
        existing.put("permissionGranted", true)
        if (existing.has("externalReadOnlyByDefault") && existing.has("readOnlyByDefault")) {
            existing.remove("readOnlyByDefault")
        } else if (!existing.has("externalReadOnlyByDefault") && !existing.has("readOnlyByDefault")) {
            existing.put("externalReadOnlyByDefault", true)
        }
        policyFile.writeText(existing.toString(2), Charsets.UTF_8)
        runCatching { PRootSandboxManager.regenerateWrapper(context) }

        thread(name = "ha-sync-root-policy", isDaemon = true) {
            runCatching {
                val conn = (URL("${PRootSandboxManager.LOCAL_API_URL}/api/android/storage-policy")
                    .openConnection() as HttpURLConnection).apply {
                    requestMethod = "PUT"
                    doOutput = true
                    connectTimeout = 3000
                    readTimeout = 3000
                    setRequestProperty("Content-Type", "application/json; charset=utf-8")
                }
                conn.outputStream.use { it.write(existing.toString().toByteArray(Charsets.UTF_8)) }
                conn.responseCode
                conn.disconnect()
            }
        }
    }

    fun grantAllPermissionsViaRoot(context: Context): GrantResult {
        val probe = requestOrCheckRoot(context)
        if (!probe.rootGranted || probe.suBinaryPath.isNullOrBlank()) {
            return GrantResult(
                ok = false,
                rootGranted = false,
                managerPackage = probe.managerPackage,
                managerLabel = probe.managerLabel,
                output = "",
                error = probe.error,
            )
        }
        val a11yComp = "${context.packageName}/${HumanAgentAccessibilityService::class.java.name}"
        val script = buildRootGrantScript(context.packageName, a11yComp)
        val (ok, code, out) = runSuCommand(probe.suBinaryPath, script, 15L)
        if (ok && out.contains("HA_ROOT_GRANT_OK")) {
            persistRootAndStoragePolicy(context)
            return GrantResult(
                ok = true,
                rootGranted = true,
                managerPackage = probe.managerPackage,
                managerLabel = probe.managerLabel,
                output = out,
                error = "",
            )
        }
        return GrantResult(
            ok = false,
            rootGranted = true,
            managerPackage = probe.managerPackage,
            managerLabel = probe.managerLabel,
            output = out,
            error = "Root 授权脚本执行失败 (exit=$code): $out",
        )
    }
}
