package ai.humanagent.remote

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File
import java.util.concurrent.TimeUnit

@RunWith(AndroidJUnit4::class)
class AndroidCapabilitiesInstrumentedTest {
    private val context: Context
        get() = ApplicationProvider.getApplicationContext()

    @Test
    fun bundledProotExecutesAlpineAarch64() {
        val status = PRootSandboxManager.ensureBundledSandboxInstalled(context)
        assertTrue("sandbox should be installed: $status", status.optBoolean("installed", false))

        val wrapper = PRootSandboxManager.regenerateWrapper(context)
        assertTrue("wrapper script should exist", wrapper != null && wrapper.exists())

        val proc = ProcessBuilder("/system/bin/sh", wrapper!!.absolutePath, "-c", "uname -m && cat /etc/alpine-release")
            .redirectErrorStream(true)
            .start()
        val finished = proc.waitFor(20, TimeUnit.SECONDS)
        val out = proc.inputStream.bufferedReader().use { it.readText() }
        assertTrue("proot exec timed out: $out", finished)
        assertEquals("proot exit code should be 0, output=$out", 0, proc.exitValue())
        assertTrue("expected aarch64 in output: $out", out.contains("aarch64"))
        assertTrue("expected 3.21.3 in output: $out", out.contains("3.21.3"))
    }

    @Test
    fun storageUsageAndRestrictedPathPolicyEnforced() {
        val usage = PRootSandboxManager.computeStorageUsage(context)
        assertTrue("storage usage should return ok: $usage", usage.optBoolean("ok", false))
        assertTrue("workspaceBytes must be >= 0", usage.optLong("workspaceBytes", -1L) >= 0L)

        assertTrue(
            "Android/data must be restricted",
            PRootSandboxManager.isRestrictedAndroidPath("/storage/emulated/0/Android/data/com.example"),
        )
        assertTrue(
            "Android/obb must be restricted",
            PRootSandboxManager.isRestrictedAndroidPath("/storage/emulated/0/Android/obb/com.example"),
        )
        assertFalse(
            "Documents should not be restricted",
            PRootSandboxManager.isRestrictedAndroidPath("/storage/emulated/0/Documents"),
        )
    }

    @Test
    fun browserEngineMultiTabAndNavigationWork() {
        AndroidBrowserEngine.init(context)
        val created = AndroidBrowserEngine.executeOp(
            context,
            JSONObject().put("action", "new_tab").put("url", "https://example.com"),
        )
        assertTrue("new_tab should succeed: $created", created.optBoolean("ok", false))
        val tabId = created.optInt("tabId", -1)
        assertTrue("tabId should be positive", tabId > 0)

        try {
            val readable = AndroidBrowserEngine.executeOp(
                context,
                JSONObject().put("action", "get_readable").put("tabId", tabId),
            )
            assertTrue("get_readable should succeed: $readable", readable.optBoolean("ok", false))
            val text = readable.optString("text", "")
            assertTrue("example.com readable text unexpected: $text", text.contains("Example Domain") || text.contains("documentation examples"))

            val found = AndroidBrowserEngine.executeOp(
                context,
                JSONObject().put("action", "find_elements").put("tabId", tabId).put("query", "a"),
            )
            assertTrue("find_elements should succeed: $found", found.optBoolean("ok", false))

            val tabs = AndroidBrowserEngine.executeOp(
                context,
                JSONObject().put("action", "list_tabs"),
            )
            assertTrue("list_tabs should show >= 1 tab: $tabs", tabs.optInt("tabCount", 0) >= 1)
        } finally {
            AndroidBrowserEngine.executeOp(
                context,
                JSONObject().put("action", "close_tab").put("tabId", tabId),
            )
        }
    }

    @Test
    fun bridgeTokenValidationRejectsEmptyAndMismatch() {
        val token = AndroidLocalBridgeServer.ensureToken(context)
        assertTrue("generated token should be >= 32 chars", token.length >= 32)
        assertTrue("valid token must pass", AndroidLocalBridgeServer.validateToken(token, token))
        assertFalse("empty token must fail", AndroidLocalBridgeServer.validateToken(token, ""))
        assertFalse("null token must fail", AndroidLocalBridgeServer.validateToken(token, null))
        assertFalse("wrong token must fail", AndroidLocalBridgeServer.validateToken(token, "0".repeat(token.length)))
        assertTrue("token file should exist", File(LocalKernelService.dataRootDir(context), AndroidLocalBridgeServer.TOKEN_FILENAME).exists())
    }
}
