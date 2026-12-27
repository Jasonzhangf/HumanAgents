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

    private val GRANT_RESULT_RE = Regex("""^GRANT_RESULT=([A-Z0-9_]+):(ok|fail)\s*$""")

    data class RootProbeResult(
        val suBinaryPath: String?,
        val rootGranted: Boolean,
        val uidOutput: String,
        val managerPackage: String?,
        val managerLabel: String?,
        val error: String,
    )

    data class GrantVerification(
        val grantedCount: Int,
        val totalCount: Int,
        val coreOk: Boolean,
        val failedPermissions: List<String>,
        val statusMap: Map<String, Boolean>,
    )

    data class GrantResult(
        val ok: Boolean,
        val rootGranted: Boolean,
        val managerPackage: String?,
        val managerLabel: String?,
        val output: String,
        val error: String,
        val grantedCount: Int = 0,
        val totalCount: Int = 0,
        val failedPermissions: List<String> = emptyList(),
        val results: Map<String, Boolean> = emptyMap(),
    )

    internal fun parseUidZero(output: String?): Boolean {
        if (output.isNullOrBlank()) return false
        return Regex("""\buid=0\b""").containsMatchIn(output)
    }

    internal fun parseGrantResults(output: String?): Map<String, Boolean> {
        if (output.isNullOrBlank()) return emptyMap()
        val map = LinkedHashMap<String, Boolean>()
        for (line in output.lineSequence()) {
            val match = GRANT_RESULT_RE.matchEntire(line.trim()) ?: continue
            map[match.groupValues[1]] = match.groupValues[2] == "ok"
        }
        return map
    }

    internal fun sanitizeUserError(raw: String?, managerLabel: String? = null): String {
        val text = raw?.trim().orEmpty()
        val lower = text.lowercase()
        return when {
            lower.contains("ioexception") ||
                lower.contains("cannot run program") ||
                lower.contains("no such file") ||
                lower.contains("enoent") ||
                lower.contains("permission denied") ||
                lower.contains("not found") -> {
                if (!managerLabel.isNullOrBlank()) {
                    "设备未获取 Root 权限或 $managerLabel 未授权本应用"
                } else {
                    "设备未获取 Root 权限或未授权"
                }
            }
            lower.contains("timed out") || lower.contains("timeout") ->
                "Root 授权请求超时，请检查 Root 管理器弹窗"
            lower.contains("invalid uid/gid") ->
                "设备 su 不兼容，请检查 Root 管理器授权设置"
            text.isBlank() -> "设备未获取 Root 权限或未授权"
            else -> text.lineSequence().first().take(120)
        }
    }

    internal fun buildRootGrantScript(pkg: String, a11yComponent: String, uid: Int = -1): String {
        val safePkg = pkg.trim()
        val safeComp = a11yComponent.trim()
        val uidInit = if (uid > 0) {
            "TARGET_UID=\"$uid\""
        } else {
            "TARGET_UID=\$(cmd package list packages -U \"$safePkg\" 2>/dev/null | sed -n 's/.*uid:\\([0-9][0-9]*\\).*/\\1/p' | head -n 1)"
        }
        return buildString {
            appendLine(uidInit)
            appendLine("run_grant() {")
            appendLine("  local KEY=\"\$1\"")
            appendLine("  shift")
            appendLine("  if \"\$@\" >/dev/null 2>&1; then")
            appendLine("    echo \"GRANT_RESULT=\${KEY}:ok\"")
            appendLine("    OK_CNT=\$((OK_CNT + 1))")
            appendLine("  else")
            appendLine("    echo \"GRANT_RESULT=\${KEY}:fail\"")
            appendLine("    FAIL_CNT=\$((FAIL_CNT + 1))")
            appendLine("  fi")
            appendLine("}")
            appendLine("OK_CNT=0")
            appendLine("FAIL_CNT=0")
            appendLine("run_grant POST_NOTIFICATIONS pm grant \"$safePkg\" android.permission.POST_NOTIFICATIONS")
            appendLine("run_grant MANAGE_EXTERNAL_STORAGE appops set \"$safePkg\" MANAGE_EXTERNAL_STORAGE allow")
            appendLine("run_grant SYSTEM_ALERT_WINDOW appops set \"$safePkg\" SYSTEM_ALERT_WINDOW allow")
            appendLine("run_grant REQUEST_INSTALL_PACKAGES appops set \"$safePkg\" REQUEST_INSTALL_PACKAGES allow")
            // Android 13-16 restricted settings & ECM handling
            appendLine("if [ -n \"\$TARGET_UID\" ]; then")
            appendLine("  if cmd appops set --uid \"\$TARGET_UID\" ACCESS_RESTRICTED_SETTINGS allow >/dev/null 2>&1 || appops set --uid \"\$TARGET_UID\" ACCESS_RESTRICTED_SETTINGS allow >/dev/null 2>&1; then")
            appendLine("    echo \"GRANT_RESULT=ACCESS_RESTRICTED_SETTINGS:ok\"")
            appendLine("    OK_CNT=\$((OK_CNT + 1))")
            appendLine("  else")
            appendLine("    run_grant ACCESS_RESTRICTED_SETTINGS appops set \"$safePkg\" ACCESS_RESTRICTED_SETTINGS allow")
            appendLine("  fi")
            appendLine("  cmd ecm set-app-exempt \"$safePkg\" true >/dev/null 2>&1 || true")
            appendLine("else")
            appendLine("  run_grant ACCESS_RESTRICTED_SETTINGS appops set \"$safePkg\" ACCESS_RESTRICTED_SETTINGS allow")
            appendLine("fi")
            appendLine("run_grant BATTERY_OPTIMIZATION dumpsys deviceidle whitelist +\"$safePkg\"")
            appendLine("CUR=\$(settings get secure enabled_accessibility_services 2>/dev/null || true)")
            appendLine("if [ \"\$CUR\" = \"null\" ]; then CUR=\"\"; fi")
            appendLine("case \":\$CUR:\" in")
            appendLine("  *:\"$safeComp\":*) NEXT=\"\$CUR\" ;;")
            appendLine("  *)")
            appendLine("    if [ -z \"\$CUR\" ]; then NEXT=\"$safeComp\"; else NEXT=\"\${CUR}:$safeComp\"; fi")
            appendLine("    ;;")
            appendLine("esac")
            appendLine("if settings put secure enabled_accessibility_services \"\$NEXT\" >/dev/null 2>&1 && settings put secure accessibility_enabled 1 >/dev/null 2>&1; then")
            appendLine("  echo \"GRANT_RESULT=ACCESSIBILITY:ok\"")
            appendLine("  OK_CNT=\$((OK_CNT + 1))")
            appendLine("else")
            appendLine("  echo \"GRANT_RESULT=ACCESSIBILITY:fail\"")
            appendLine("  FAIL_CNT=\$((FAIL_CNT + 1))")
            appendLine("fi")
            appendLine("echo \"GRANT_SUMMARY=ok:\${OK_CNT} fail:\${FAIL_CNT}\"")
            appendLine("if [ \"\$OK_CNT\" -gt 0 ] && [ \"\$FAIL_CNT\" -eq 0 ]; then")
            appendLine("  echo HA_ROOT_GRANT_OK")
            appendLine("fi")
        }.trimEnd()
    }

    fun verifyGrantedPermissions(context: Context): GrantVerification {
        val status = linkedMapOf(
            "POST_NOTIFICATIONS" to PermissionSetupActivity.isNotificationsGranted(context),
            "MANAGE_EXTERNAL_STORAGE" to PermissionSetupActivity.isStorageGranted(),
            "SYSTEM_ALERT_WINDOW" to PermissionSetupActivity.isOverlayGranted(context),
            "REQUEST_INSTALL_PACKAGES" to PermissionSetupActivity.isInstallPackagesGranted(context),
            "BATTERY_OPTIMIZATION" to PermissionSetupActivity.isBatteryOptimizationIgnored(context),
            "ACCESSIBILITY" to HumanAgentAccessibilityService.isEnabledInSettings(context),
        )
        val grantedCount = status.values.count { it }
        val failed = status.filterValues { !it }.keys.toList()
        val coreKeys = listOf(
            "POST_NOTIFICATIONS",
            "MANAGE_EXTERNAL_STORAGE",
            "SYSTEM_ALERT_WINDOW",
            "REQUEST_INSTALL_PACKAGES",
            "BATTERY_OPTIMIZATION",
        )
        val coreOk = coreKeys.all { status[it] == true }
        return GrantVerification(
            grantedCount = grantedCount,
            totalCount = status.size,
            coreOk = coreOk,
            failedPermissions = failed,
            statusMap = status,
        )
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
        val argvCandidates = listOf(
            listOf(suPath, "-c", command),
            listOf(suPath, "0", "sh", "-c", command),
        )
        var lastCode = -1
        var lastOut = ""
        for (argv in argvCandidates) {
            try {
                val proc = ProcessBuilder(argv).redirectErrorStream(true).start()
                val finished = proc.waitFor(timeoutSecs, TimeUnit.SECONDS)
                if (!finished) {
                    proc.destroyForcibly()
                    return Triple(false, -1, "su command timed out after ${timeoutSecs}s")
                }
                val out = proc.inputStream.bufferedReader().use { it.readText() }.trim()
                val code = proc.exitValue()
                if (code == 0) {
                    return Triple(true, 0, out)
                }
                lastCode = code
                lastOut = out
                // Fall through to `su 0 sh -c` for AOSP-style `su` that rejects `-c`.
                if (out.contains("invalid uid/gid", ignoreCase = true) || code == 1 || code == 2) {
                    continue
                }
                return Triple(false, code, out)
            } catch (e: Exception) {
                lastCode = -1
                lastOut = e.javaClass.simpleName + ": " + (e.message ?: "exec failed")
            }
        }
        return Triple(false, lastCode, lastOut)
    }

    fun requestOrCheckRoot(context: Context): RootProbeResult {
        val mgr = detectRootManager(context)
        var lastError = ""
        for (candidate in SU_CANDIDATES) {
            if (candidate != "su" && !File(candidate).exists()) continue
            val (ok, _, out) = runSuCommand(candidate, "id", 10L)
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
                lastError = out
            }
        }
        val err = when {
            lastError.isNotBlank() -> sanitizeUserError(lastError, mgr?.second)
            mgr != null -> "${mgr.second} 未给本应用开启 Root 权限（KernelSU/SukiSU 会对未授权应用隐藏 su）"
            else -> "设备未获取 Root 权限或未授权"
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
        val script = buildRootGrantScript(context.packageName, a11yComp, context.applicationInfo.uid)
        val (_, _, out) = runSuCommand(probe.suBinaryPath, script, 15L)
        val scriptResults = parseGrantResults(out)
        val verified = verifyGrantedPermissions(context)
        val merged = LinkedHashMap<String, Boolean>(scriptResults)
        merged.putAll(verified.statusMap)
        val allVerified = verified.failedPermissions.isEmpty()
        if (verified.grantedCount > 0) {
            if (merged["ACCESSIBILITY"] == true) {
                HumanAgentAccessibilityService.markEverGranted(context)
            }
            if (verified.coreOk) {
                persistRootAndStoragePolicy(context)
            }
        }
        val summaryErr = if (allVerified) {
            ""
        } else {
            "部分权限未生效（${verified.grantedCount}/${verified.totalCount}），未完成：${verified.failedPermissions.joinToString("、")}"
        }
        return GrantResult(
            ok = allVerified,
            rootGranted = true,
            managerPackage = probe.managerPackage,
            managerLabel = probe.managerLabel,
            output = out,
            error = summaryErr,
            grantedCount = verified.grantedCount,
            totalCount = verified.totalCount,
            failedPermissions = verified.failedPermissions,
            results = merged,
        )
    }
}
