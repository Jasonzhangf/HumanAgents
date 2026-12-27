package ai.humanagent.remote

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PermissionSetupAndIdentityTest {
    @Test
    fun sequentialPermissionQueueSkipsGrantedAndNeverLoops() {
        val queue = SequentialPermissionQueue()
        val granted = mutableSetOf(PermissionStep.STORAGE, PermissionStep.BATTERY_OPTIMIZATION)

        queue.start()
        assertTrue(queue.active)
        assertEquals(PermissionStep.NOTIFICATIONS, queue.nextToPrompt { granted.contains(it) })
        // User denies notifications; queue advances instead of looping.
        assertEquals(PermissionStep.OVERLAY, queue.nextToPrompt { granted.contains(it) })
        assertEquals(PermissionStep.INSTALL_PACKAGES, queue.nextToPrompt { granted.contains(it) })
        assertEquals(PermissionStep.ACCESSIBILITY, queue.nextToPrompt { granted.contains(it) })
        assertNull(queue.nextToPrompt { granted.contains(it) })
        assertFalse(queue.active)
    }

    @Test
    fun deviceNodeIdSanitizesModelAndRejectsLocalhost() {
        assertEquals("PLZ110", DeviceNetworkInfo.sanitizeNodeId("PLZ110"))
        assertEquals("Pixel-9-Pro", DeviceNetworkInfo.sanitizeNodeId("  Pixel 9 Pro  "))
        assertEquals("android-phone", DeviceNetworkInfo.sanitizeNodeId("localhost"))
        assertEquals("android-phone", DeviceNetworkInfo.sanitizeNodeId("   "))
    }

    @Test
    fun tailscaleIpv4ClassificationWorks() {
        assertTrue(DeviceNetworkInfo.isTailscaleIpv4("100.66.1.82"))
        assertTrue(DeviceNetworkInfo.isTailscaleIpv4("100.127.255.1"))
        assertFalse(DeviceNetworkInfo.isTailscaleIpv4("192.168.0.56"))
        assertFalse(DeviceNetworkInfo.isTailscaleIpv4("127.0.0.1"))
    }

    @Test
    fun accessibilitySetTextClearReplacesAtomically() {
        assertEquals(
            "电池管理",
            HumanAgentAccessibilityService.computeNextText("old text", "电池管理", append = false, clear = true),
        )
        assertEquals(
            "",
            HumanAgentAccessibilityService.computeNextText("old text", "", append = false, clear = true),
        )
        assertEquals(
            "old text追加",
            HumanAgentAccessibilityService.computeNextText("old text", "追加", append = true, clear = false),
        )
        assertEquals(
            "覆盖",
            HumanAgentAccessibilityService.computeNextText("old text", "覆盖", append = false, clear = false),
        )
    }

    @Test
    fun accessibilityComponentMatcherHandlesFullAndShortForms() {
        val pkg = "ai.humanagent.remote"
        val cls = "ai.humanagent.remote.HumanAgentAccessibilityService"
        assertTrue(
            HumanAgentAccessibilityService.matchesServiceEntryString(
                "com.other/.Svc:$pkg/$cls",
                pkg,
                cls,
            ),
        )
        assertTrue(
            HumanAgentAccessibilityService.matchesServiceEntryString(
                "$pkg/.HumanAgentAccessibilityService",
                pkg,
                cls,
            ),
        )
        assertFalse(
            HumanAgentAccessibilityService.matchesServiceEntryString(
                "com.other/.HumanAgentAccessibilityService",
                pkg,
                cls,
            ),
        )
    }

    @Test
    fun accessibilityForegroundFilterSkipsSystemUiImeAndSelfOverlay() {
        val imes = setOf("com.google.android.inputmethod.latin")
        assertTrue(
            HumanAgentAccessibilityService.shouldIgnoreForegroundPackage(
                eventPackage = "com.android.systemui",
                eventClassName = "android.widget.FrameLayout",
                selfPackage = "ai.humanagent.remote",
                imePackages = imes,
                activeRootPackage = "com.android.settings",
            ),
        )
        assertTrue(
            HumanAgentAccessibilityService.shouldIgnoreForegroundPackage(
                eventPackage = "com.google.android.inputmethod.latin",
                eventClassName = "android.inputmethodservice.SoftInputWindow",
                selfPackage = "ai.humanagent.remote",
                imePackages = imes,
                activeRootPackage = "com.android.settings",
            ),
        )
        assertTrue(
            HumanAgentAccessibilityService.shouldIgnoreForegroundPackage(
                eventPackage = "ai.humanagent.remote",
                eventClassName = "android.widget.FrameLayout",
                selfPackage = "ai.humanagent.remote",
                imePackages = imes,
                activeRootPackage = "com.android.settings",
            ),
        )
        assertFalse(
            HumanAgentAccessibilityService.shouldIgnoreForegroundPackage(
                eventPackage = "com.android.settings",
                eventClassName = "com.android.settings.Settings",
                selfPackage = "ai.humanagent.remote",
                imePackages = imes,
                activeRootPackage = "com.android.settings",
            ),
        )
    }
}
