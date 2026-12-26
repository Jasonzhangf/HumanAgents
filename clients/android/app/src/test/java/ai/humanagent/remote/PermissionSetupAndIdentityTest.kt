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
}
