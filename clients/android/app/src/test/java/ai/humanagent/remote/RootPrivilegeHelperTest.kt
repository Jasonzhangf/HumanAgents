package ai.humanagent.remote

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class RootPrivilegeHelperTest {
    @Test
    fun parseUidZeroMatchesOnlyRoot() {
        assertTrue(RootPrivilegeHelper.parseUidZero("uid=0(root) gid=0(root) groups=0(root)"))
        assertTrue(RootPrivilegeHelper.parseUidZero("uid=0 gid=0 context=u:r:ksu:s0"))
        assertFalse(RootPrivilegeHelper.parseUidZero("uid=2000(shell) gid=2000(shell)"))
        assertFalse(RootPrivilegeHelper.parseUidZero("uid=10240(u0_a240) gid=10240"))
        assertFalse(RootPrivilegeHelper.parseUidZero(""))
        assertFalse(RootPrivilegeHelper.parseUidZero(null))
    }

    @Test
    fun buildRootGrantScriptCoversAllCorePermissionsAndReportsPerItemResults() {
        val pkg = "ai.humanagent.remote"
        val comp = "ai.humanagent.remote/ai.humanagent.remote.HumanAgentAccessibilityService"
        val script = RootPrivilegeHelper.buildRootGrantScript(pkg, comp, uid = 10240)
        assertTrue(script.contains("pm grant \"$pkg\" android.permission.POST_NOTIFICATIONS"))
        assertTrue(script.contains("appops set \"$pkg\" MANAGE_EXTERNAL_STORAGE allow"))
        assertTrue(script.contains("appops set \"$pkg\" SYSTEM_ALERT_WINDOW allow"))
        assertTrue(script.contains("appops set \"$pkg\" REQUEST_INSTALL_PACKAGES allow"))
        assertTrue(script.contains("appops set --uid \"\$TARGET_UID\" ACCESS_RESTRICTED_SETTINGS allow"))
        assertTrue(script.contains("cmd ecm set-app-exempt \"$pkg\" true"))
        assertTrue(script.contains("dumpsys deviceidle whitelist +\"$pkg\""))
        assertTrue(script.contains(comp))
        assertTrue(script.contains("accessibility_enabled 1"))
        assertTrue(script.contains("GRANT_RESULT=ACCESSIBILITY:ok"))
        assertTrue(script.contains("GRANT_RESULT=ACCESSIBILITY:fail"))
        assertTrue(script.contains("if [ \"\$OK_CNT\" -gt 0 ] && [ \"\$FAIL_CNT\" -eq 0 ]; then"))
        assertTrue(script.contains("HA_ROOT_GRANT_OK"))
    }

    @Test
    fun parseGrantResultsExtractsOkAndFailPerPermission() {
        val out = """
            GRANT_RESULT=POST_NOTIFICATIONS:ok
            GRANT_RESULT=MANAGE_EXTERNAL_STORAGE:ok
            GRANT_RESULT=ACCESS_RESTRICTED_SETTINGS:fail
            GRANT_SUMMARY=ok:2 fail:1
        """.trimIndent()
        val parsed = RootPrivilegeHelper.parseGrantResults(out)
        assertEquals(true, parsed["POST_NOTIFICATIONS"])
        assertEquals(true, parsed["MANAGE_EXTERNAL_STORAGE"])
        assertEquals(false, parsed["ACCESS_RESTRICTED_SETTINGS"])
        assertEquals(3, parsed.size)
    }

    @Test
    fun sanitizeUserErrorMapsIoExceptionToCleanChineseGuidance() {
        val msg = RootPrivilegeHelper.sanitizeUserError(
            "IOException: Cannot run program \"su\": error=2, No such file or directory",
            managerLabel = null,
        )
        assertFalse(msg.contains("IOException"))
        assertFalse(msg.contains("Cannot run program"))
        assertTrue(msg.contains("未获取 Root 权限"))

        val withMgr = RootPrivilegeHelper.sanitizeUserError(
            "Permission denied",
            managerLabel = "KernelSU",
        )
        assertTrue(withMgr.contains("KernelSU"))
    }
}
