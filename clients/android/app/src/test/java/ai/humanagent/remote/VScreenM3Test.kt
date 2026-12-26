package ai.humanagent.remote

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class VScreenM3Test {
    @Test
    fun conflictGuardParserExtractsPerDisplayPackagesAndDetectsConflict() {
        val sampleDumpsys = """
            Display #0 (activities from top to bottom):
                topResumedActivity=ActivityRecord{166292863 u0 com.tencent.mm/.ui.LauncherUI t38}
              ResumedActivity: ActivityRecord{166292863 u0 com.tencent.mm/.ui.LauncherUI t38}

            Display #2 (activities from top to bottom):
                topResumedActivity=ActivityRecord{987654321 u0 com.android.settings/.Settings t42}
        """.trimIndent()

        val parsed = VScreenContracts.parseDisplayPackages(sampleDumpsys)
        assertEquals("com.tencent.mm", parsed[0])
        assertEquals("com.android.settings", parsed[2])
        val fg = VScreenContracts.parseDisplayForegrounds(sampleDumpsys)
        assertEquals("com.tencent.mm" to ".ui.LauncherUI", fg[0])
        assertEquals("com.android.settings" to ".Settings", fg[2])
        assertTrue(VScreenContracts.isDisplay0Conflict("com.tencent.mm", parsed[0]))
        assertFalse(VScreenContracts.isDisplay0Conflict("com.android.settings", parsed[0]))
        assertFalse(VScreenContracts.isDisplay0Conflict("", parsed[0]))
        assertFalse(VScreenContracts.isDisplay0Conflict("com.tencent.mm", null))
    }

    @Test
    fun tokenValidationAcceptsHeaderAndBearerAndFailsClosed() {
        val token = VScreenContracts.generateTokenHex(32)
        assertEquals(64, token.length)
        assertTrue(VScreenContracts.isValidTokenFormat(token))
        assertFalse(VScreenContracts.isValidTokenFormat("short"))
        assertFalse(VScreenContracts.isValidTokenFormat("bad token with spaces"))

        assertTrue(VScreenContracts.validateTokenHeader(token, token, null))
        assertTrue(VScreenContracts.validateTokenHeader(token, null, "Bearer $token"))
        assertTrue(VScreenContracts.validateTokenHeader(token, null, "bearer $token"))
        assertFalse(VScreenContracts.validateTokenHeader(token, "wrong", null))
        assertFalse(VScreenContracts.validateTokenHeader(token, null, "Basic $token"))
        assertFalse(VScreenContracts.validateTokenHeader("", "", ""))
        assertFalse(VScreenContracts.validateTokenHeader(null, token, "Bearer $token"))
    }

    @Test
    fun httpJsonFramingComputesUtf8ContentLengthAndHeaders() {
        val body = """{"ok":true,"msg":"你好"}"""
        val raw = VScreenContracts.formatHttpJsonResponse(200, body)
        assertTrue(raw.startsWith("HTTP/1.1 200 OK\r\n"))
        val expectedBytes = body.toByteArray(Charsets.UTF_8).size
        assertTrue(raw.contains("Content-Length: $expectedBytes\r\n"))
        assertTrue(raw.contains("Content-Type: application/json; charset=utf-8\r\n"))
        assertTrue(raw.contains("Connection: close\r\n"))
        assertTrue(raw.endsWith("\r\n\r\n$body"))

        val unauth = VScreenContracts.formatHttpJsonResponse(401, """{"ok":false}""")
        assertTrue(unauth.startsWith("HTTP/1.1 401 Unauthorized\r\n"))
    }

    @Test
    fun privilegeChannelSelectionHonorsPreferenceAndFallbackOrder() {
        assertEquals(
            VScreenChannel.ROOT,
            VScreenContracts.selectPrivilegeChannel(
                PrivilegeProbeSnapshot(suAvailable = true, shizukuBinderReady = true, accessibilityEnabled = true),
            ),
        )
        assertEquals(
            VScreenChannel.SHIZUKU_ADB,
            VScreenContracts.selectPrivilegeChannel(
                PrivilegeProbeSnapshot(suAvailable = false, shizukuBinderReady = true, accessibilityEnabled = true),
            ),
        )
        assertEquals(
            VScreenChannel.SHIZUKU_ADB,
            VScreenContracts.selectPrivilegeChannel(
                PrivilegeProbeSnapshot(suAvailable = false, wirelessAdbReady = true, accessibilityEnabled = true),
            ),
        )
        assertEquals(
            VScreenChannel.ACCESSIBILITY,
            VScreenContracts.selectPrivilegeChannel(
                PrivilegeProbeSnapshot(suAvailable = false, shizukuInstalled = true, accessibilityEnabled = true),
            ),
        )
        assertEquals(
            VScreenChannel.INACTIVE,
            VScreenContracts.selectPrivilegeChannel(PrivilegeProbeSnapshot()),
        )
        // Explicit preference respected when available
        assertEquals(
            VScreenChannel.SHIZUKU_ADB,
            VScreenContracts.selectPrivilegeChannel(
                PrivilegeProbeSnapshot(
                    preferredChannel = "shizuku_adb",
                    suAvailable = true,
                    shizukuBinderReady = true,
                ),
            ),
        )
        // Explicit preference unavailable falls back cleanly
        assertEquals(
            VScreenChannel.ROOT,
            VScreenContracts.selectPrivilegeChannel(
                PrivilegeProbeSnapshot(
                    preferredChannel = "shizuku_adb",
                    suAvailable = true,
                    shizukuBinderReady = false,
                ),
            ),
        )
        // Root binary exists but denied grant -> automatically picks ready Shizuku
        assertEquals(
            VScreenChannel.SHIZUKU_ADB,
            VScreenContracts.selectPrivilegeChannel(
                PrivilegeProbeSnapshot(
                    preferredChannel = "auto",
                    suAvailable = true,
                    rootGranted = false,
                    shizukuBinderReady = true,
                ),
            ),
        )
    }

    @Test
    fun securityConfigHelpersAndHealthJsonRoundTrip() {
        assertTrue(VScreenContracts.isSpareUnattendedMode("""{"securityMode":"spare_unattended"}"""))
        assertFalse(VScreenContracts.isSpareUnattendedMode("""{"securityMode":"daily_driver"}"""))
        assertFalse(VScreenContracts.isSpareUnattendedMode("not-json"))
        assertEquals("root", VScreenContracts.parsePreferredChannel("""{"preferredChannel":"root"}"""))
        assertEquals("auto", VScreenContracts.parsePreferredChannel(null))

        val cmd = VScreenContracts.buildLaunchCommand(
            dexPath = "/data/user/0/ai.humanagent.remote/files/humanagent/bin/vscreen-server.dex",
            port = 10087,
            tokenFilePath = "/data/user/0/ai.humanagent.remote/files/humanagent/vscreen-token",
        )
        assertTrue(cmd.contains("app_process /system/bin ai.humanagent.vscreen.VScreenServer"))
        assertTrue(cmd.contains("--port 10087"))
        assertTrue(cmd.contains("--token-file"))

        val healthJson = """
            {"ok":true,"pid":4321,"uid":0,"mode":"root",
             "display0Package":"com.android.launcher3","display0Activity":".Launcher",
             "foregroundPackage":"com.android.launcher3","foregroundActivity":".Launcher",
             "userTakeoverActive":true,
             "displays":[{"displayId":3,"width":1080,"height":2400,"dpi":420,"name":"ha-vscreen-1","packageName":"com.android.settings","activity":".Settings"}]}
        """.trimIndent()
        val parsed = VScreenContracts.parseHealthResponse(healthJson)
        assertNotNull(parsed)
        assertEquals(VScreenChannel.ROOT, parsed!!.channel)
        assertEquals(4321, parsed.serverPid)
        assertEquals(0, parsed.serverUid)
        assertEquals("com.android.launcher3", parsed.display0Package)
        assertEquals(".Launcher", parsed.display0Activity)
        assertEquals(".Launcher", parsed.foregroundActivity)
        assertTrue(parsed.userTakeoverActive)
        assertEquals(1, parsed.displays.size)
        assertEquals(3, parsed.displays[0].displayId)
        assertEquals(".Settings", parsed.displays[0].activity)

        val serialized = VScreenContracts.statusToJson(parsed)
        assertTrue(serialized.getBoolean("ok"))
        assertEquals("root", serialized.getString("channel"))
        assertEquals(".Launcher", serialized.getString("display0Activity"))
        assertEquals(".Launcher", serialized.getString("foregroundActivity"))
        assertTrue(serialized.getBoolean("userTakeoverActive"))
        assertEquals(1, serialized.getJSONArray("displays").length())
    }

    @Test
    fun shizukuStagingAndLaunchCommandsDoNotLeakTokenAndCaptureLog() {
        val stageDex = ShizukuPrivilegeBridge.buildStageDexCommand()
        assertTrue(stageDex.contains("/data/local/tmp/ha-vscreen-server.dex"))
        assertTrue(stageDex.contains("chmod 0444"))

        val stageToken = ShizukuPrivilegeBridge.buildStageTokenCommand()
        assertTrue(stageToken.contains("umask 077"))
        assertTrue(stageToken.contains("/data/local/tmp/ha-vscreen-token"))

        val launch = ShizukuPrivilegeBridge.buildShizukuVScreenLaunchCommand()
        assertTrue(launch.contains("/data/local/tmp/ha-vscreen-server.log"))
        assertTrue(launch.contains(">> '/data/local/tmp/ha-vscreen-server.log' 2>&1"))
        assertTrue(launch.contains("--token-file"))
        assertFalse(launch.contains("--token "))
        assertFalse(launch.contains(">/dev/null"))
        assertFalse(launch.contains("> /dev/null"))
    }

    @Test
    fun nativeBridgeDispatchesVScreenCommands() {
        val calls = ArrayList<String>()
        val bridge = NativeBridge(
            onNotify = { _, _ -> },
            onSwitchEndpoint = {},
            onOpenEndpointPicker = {},
            onOpenExternal = {},
            onCheckUpdate = {},
            onGetVScreenStatus = {
                calls.add("status")
                """{"ok":true,"channel":"root"}"""
            },
            onStartVScreen = { calls.add("start") },
            onStopVScreen = { calls.add("stop") },
            onToggleVScreenPreview = { enabled -> calls.add("preview:$enabled") },
        )

        bridge.postCommand("""{"action":"getVScreenStatus"}""")
        bridge.postCommand("""{"action":"startVScreen"}""")
        bridge.postCommand("""{"action":"stopVScreen"}""")
        bridge.postCommand("""{"action":"toggleVScreenPreview"}""")
        bridge.postCommand("""{"action":"toggleVScreenPreview","enabled":true}""")
        assertEquals("""{"ok":true,"channel":"root"}""", bridge.getVScreenStatus())
        assertEquals(
            listOf("status", "start", "stop", "preview:null", "preview:true", "status"),
            calls,
        )
    }
}
