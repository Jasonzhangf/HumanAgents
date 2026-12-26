package ai.humanagent.remote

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
    fun buildRootGrantScriptCoversAllCorePermissionsAndAccessibility() {
        val pkg = "ai.humanagent.remote"
        val comp = "ai.humanagent.remote/ai.humanagent.remote.HumanAgentAccessibilityService"
        val script = RootPrivilegeHelper.buildRootGrantScript(pkg, comp)
        assertTrue(script.contains("pm grant $pkg android.permission.POST_NOTIFICATIONS"))
        assertTrue(script.contains("appops set $pkg MANAGE_EXTERNAL_STORAGE allow"))
        assertTrue(script.contains("appops set $pkg SYSTEM_ALERT_WINDOW allow"))
        assertTrue(script.contains("appops set $pkg REQUEST_INSTALL_PACKAGES allow"))
        assertTrue(script.contains("appops set $pkg ACCESS_RESTRICTED_SETTINGS allow"))
        assertTrue(script.contains("dumpsys deviceidle whitelist +$pkg"))
        assertTrue(script.contains(comp))
        assertTrue(script.contains("accessibility_enabled 1"))
        assertTrue(script.contains("HA_ROOT_GRANT_OK"))
    }
}
