package ai.humanagent.remote

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AndroidControlAndBrowserTest {
    @Test
    fun buildsSearchUrlsAndNormalizesNavigationTargets() {
        assertEquals(
            "https://www.bing.com/search?q=rust+async",
            AndroidBrowserEngine.buildSearchUrl("rust async", "bing"),
        )
        assertEquals(
            "https://duckduckgo.com/?q=hello+world",
            AndroidBrowserEngine.buildSearchUrl("hello world", "duckduckgo"),
        )
        assertEquals(
            "https://www.baidu.com/s?wd=%E4%B8%AD%E6%96%87",
            AndroidBrowserEngine.buildSearchUrl("中文", "baidu"),
        )
        assertEquals(
            "https://example.org/q?term=abc+123",
            AndroidBrowserEngine.buildSearchUrl("abc 123", "custom", "https://example.org/q?term={q}"),
        )
        assertEquals("https://example.com", AndroidBrowserEngine.normalizeNavigationTarget("example.com"))
        assertEquals("https://example.com/a", AndroidBrowserEngine.normalizeNavigationTarget("https://example.com/a"))
        assertTrue(AndroidBrowserEngine.normalizeNavigationTarget("rust tokio tutorial").startsWith("https://www.bing.com/search?q="))
    }

    @Test
    fun resolvesUserAgentProfilesAndBridgeTokens() {
        val (mobUa, mobVp) = AndroidBrowserEngine.resolveUserAgent("mobile_chrome", null)
        assertTrue(mobUa.contains("Mobile"))
        assertEquals(412 to 915, mobVp)

        val (deskUa, deskVp) = AndroidBrowserEngine.resolveUserAgent("desktop_chrome", null)
        assertTrue(deskUa.contains("X11"))
        assertEquals(1280 to 800, deskVp)

        val (customUa, _) = AndroidBrowserEngine.resolveUserAgent("custom", "MyAgent/1.0")
        assertEquals("MyAgent/1.0", customUa)

        assertTrue(AndroidLocalBridgeServer.validateToken("secret123", "secret123"))
        assertTrue(AndroidLocalBridgeServer.validateToken("secret123", "  secret123  "))
        assertFalse(AndroidLocalBridgeServer.validateToken("secret123", "wrong"))
        assertFalse(AndroidLocalBridgeServer.validateToken("", "secret123"))
        assertFalse(AndroidLocalBridgeServer.validateToken("secret123", null))
    }

    @Test
    fun quotesShizukuShellArgsSafelyAndDecodesJsStrings() {
        assertEquals("'a'\"'\"'b'", ShizukuPrivilegeBridge.shellQuote("a'b"))
        assertEquals("Shizuku", ShizukuPrivilegeBridge.managerDisplayName("moe.shizuku.privileged.api"))
        assertEquals("AXManager", ShizukuPrivilegeBridge.managerDisplayName("frb.axeron.manager"))
        assertEquals("hello", AndroidBrowserEngine.decodeJsJsonString("\"hello\""))
        assertEquals("", AndroidBrowserEngine.decodeJsJsonString("null"))
    }
}
