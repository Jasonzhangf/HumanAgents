package ai.humanagent.remote

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.file.Files

class DualModeShellTest {
    @Test
    fun endpointStorePinsLocalEndpointAndPreservesRemoteHistory() {
        assertEquals("http://127.0.0.1:10086", EndpointStore.LOCAL_ENDPOINT)
        assertEquals("This Phone (Local)", EndpointStore.LOCAL_ENDPOINT_LABEL)

        val defaultList = EndpointStore.pinLocalEndpoints(emptyList())
        assertEquals(listOf("http://127.0.0.1:10086"), defaultList)

        val withRemotes = EndpointStore.pinLocalEndpoints(
            rawCandidates = listOf("100.64.1.5/", "192.168.1.8:10087/", "100.64.1.5"),
            active = "https://ha.example.com/",
        )
        assertEquals(
            listOf(
                "https://ha.example.com",
                "http://127.0.0.1:10086",
                "http://100.64.1.5:10086",
                "http://192.168.1.8:10087",
            ),
            withRemotes,
        )

        // Cap at MAX_CANDIDATES while keeping active and local pinned
        val many = (1..20).map { "192.168.1.$it:10086" }
        val capped = EndpointStore.pinLocalEndpoints(many, active = "100.64.9.9")
        assertEquals(EndpointStore.MAX_CANDIDATES, capped.size)
        assertEquals("http://100.64.9.9:10086", capped.first())
        assertTrue(capped.contains(EndpointStore.LOCAL_ENDPOINT))

        // Invalid normalization returns null
        assertNull(EndpointStore.normalize("   "))
        assertNull(EndpointStore.normalize("ftp://example.com"))
        assertEquals("http://localhost:10086", EndpointStore.normalize("localhost"))
    }

    @Test
    fun bootstrapEndpointsAlwaysEmitLocalDefaultFirst() {
        val entries = EndpointStore.buildBootstrapEndpoints(
            candidates = listOf("100.64.1.5", "192.168.1.8:10087"),
            active = "100.64.1.5",
        )
        assertEquals("local", entries.first().id)
        assertEquals("This Phone (Local)", entries.first().label)
        assertEquals("http://127.0.0.1:10086", entries.first().baseUrl)
        assertTrue(entries.first().isDefault)
        assertEquals(3, entries.size)
        assertEquals("http://100.64.1.5:10086", entries[1].baseUrl)
        assertFalse(entries[1].isDefault)
        assertEquals("http://192.168.1.8:10087", entries[2].baseUrl)
    }

    @Test
    fun nativeBridgeBootstrapEmitsDualModeProtocolV1Json() {
        val js = NativeBridge.bootstrapJs(
            activeEndpoint = EndpointStore.LOCAL_ENDPOINT,
            endpoints = EndpointStore.buildBootstrapEndpoints(listOf("100.64.1.5")),
        )
        assertTrue(js.startsWith("window.__HA_CLIENT_BOOTSTRAP__ = "))
        assertTrue(js.endsWith(";"))

        val jsonText = js
            .removePrefix("window.__HA_CLIENT_BOOTSTRAP__ = ")
            .removeSuffix(";")
        val root = JSONObject(jsonText)
        assertEquals(1, root.getInt("protocolVersion"))
        assertEquals("android", root.getString("platform"))
        assertEquals("local-host-and-ui", root.getString("mode"))
        assertEquals("http://127.0.0.1:10086", root.getString("activeEndpoint"))

        val caps = root.getJSONObject("capabilities")
        assertFalse(caps.getBoolean("remoteUiOnly"))
        assertTrue(caps.getBoolean("canHostLocalDaemon"))
        assertTrue(caps.getBoolean("supportsStorageBridge"))
        assertTrue(caps.getBoolean("supportsNativeNotifications"))
        assertTrue(caps.getBoolean("supportsClipboardImages"))
        assertTrue(caps.getBoolean("supportsEndpointSwitcher"))
        assertTrue(caps.getBoolean("supportsExternalLinks"))
        assertTrue(caps.getBoolean("supportsGlobalFloatingWindow"))

        val endpoints = root.getJSONArray("endpoints")
        assertEquals(2, endpoints.length())
        val first = endpoints.getJSONObject(0)
        assertEquals("This Phone (Local)", first.getString("label"))
        assertEquals("http://127.0.0.1:10086", first.getString("baseUrl"))
        assertTrue(first.getBoolean("isDefault"))
    }

    @Test
    fun nativeBridgePostCommandDispatchesAllExistingAndDualModeActions() {
        val calls = ArrayList<String>()
        val bridge = NativeBridge(
            onNotify = { title, body -> calls.add("notify:$title:$body") },
            onSwitchEndpoint = { url -> calls.add("switch:$url") },
            onOpenEndpointPicker = { calls.add("picker") },
            onOpenExternal = { url -> calls.add("external:$url") },
            onCheckUpdate = { calls.add("checkUpdate") },
            onInstallDownloadedUpdate = { calls.add("installUpdate") },
            onSyncCeoFloatingState = { calls.add("syncCeo:${it.optString("stateId")}") },
            onToggleGlobalFloatingWindow = { calls.add("float:$it") },
            onRestartLocalDaemon = { calls.add("restartLocal") },
            onRequestStoragePermission = { calls.add("requestStorage") },
            onGetLocalKernelStatus = {
                calls.add("getKernel")
                """{"state":"RUNNING"}"""
            },
            onGetStorageStatus = {
                calls.add("getStorage")
                """{"hasAllFilesAccess":true}"""
            },
        )

        bridge.postCommand("""{"action":"notify","title":"T","body":"B"}""")
        bridge.postCommand("""{"action":"switchEndpoint","baseUrl":"100.64.1.5"}""")
        bridge.postCommand("""{"action":"openEndpointPicker"}""")
        bridge.postCommand("""{"action":"openExternal","url":"https://example.com"}""")
        bridge.postCommand("""{"action":"openExternal","url":"javascript:alert(1)"}""")
        bridge.postCommand("""{"action":"checkUpdate"}""")
        bridge.postCommand("""{"action":"installDownloadedUpdate"}""")
        bridge.postCommand("""{"action":"syncCeoFloatingState","stateId":"idle"}""")
        bridge.postCommand("""{"action":"toggleGlobalFloatingWindow","enabled":false}""")
        bridge.postCommand("""{"action":"restartLocalDaemon"}""")
        bridge.postCommand("""{"action":"requestStoragePermission"}""")
        bridge.postCommand("""{"action":"getLocalKernelStatus"}""")
        bridge.postCommand("""{"action":"getStorageStatus"}""")

        assertEquals("""{"state":"RUNNING"}""", bridge.getLocalKernelStatus())
        assertEquals("""{"hasAllFilesAccess":true}""", bridge.getStorageStatus())

        assertEquals(
            listOf(
                "notify:T:B",
                "switch:http://100.64.1.5:10086",
                "picker",
                "external:https://example.com",
                "checkUpdate",
                "installUpdate",
                "syncCeo:idle",
                "float:false",
                "restartLocal",
                "requestStorage",
                "getKernel",
                "getStorage",
                "getKernel",
                "getStorage",
            ),
            calls,
        )
    }

    @Test
    fun storagePermissionManagerProbesDirectoriesSafely() {
        val tempDir = Files.createTempDirectory("ha-storage-probe-").toFile()
        try {
            Files.write(tempDir.toPath().resolve("a.txt"), "hello".toByteArray())
            val present = StoragePermissionManager.probeDirectory(tempDir)
            assertTrue(present.exists)
            assertTrue(present.isDirectory)
            assertTrue(present.canRead)
            assertEquals(1, present.entryCount)

            val missing = StoragePermissionManager.probeDirectory(tempDir.resolve("does-not-exist"))
            assertFalse(missing.exists)
            assertFalse(missing.canRead)
            assertEquals(-1, missing.entryCount)
        } finally {
            tempDir.deleteRecursively()
        }
    }

    @Test
    fun uiAssetSyncDetectsMissingOrMismatchedBuildId() {
        val v1 = """{"buildId":"abc123","uiVersion":"2.0.0-wasm"}"""
        val v2 = """{"buildId":"def456","uiVersion":"2.0.0-wasm"}"""

        assertTrue(LocalKernelService.needsUiSync(v1, v1, indexExists = false))
        assertTrue(LocalKernelService.needsUiSync(v1, null, indexExists = true))
        assertFalse(LocalKernelService.needsUiSync(v1, v1, indexExists = true))
        assertTrue(LocalKernelService.needsUiSync(v2, v1, indexExists = true))
        assertEquals("abc123", LocalKernelService.extractBuildId(v1))
        assertNull(LocalKernelService.extractBuildId("not-json"))
        assertTrue(LocalKernelService.needsUiSync("raw-v2", "raw-v1", indexExists = true))
        assertFalse(LocalKernelService.needsUiSync("raw-v1", "raw-v1", indexExists = true))
    }
}
