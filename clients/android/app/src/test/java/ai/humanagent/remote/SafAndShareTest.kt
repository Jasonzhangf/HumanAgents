package ai.humanagent.remote

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SafAndShareTest {
    @Test
    fun mapsPrimarySafDocIdsAndRejectsTraversalOrExternalRoots() {
        assertEquals(
            "/storage/emulated/0/Documents/Obsidian",
            SafMountManager.mapTreeDocIdToHostPath("primary:Documents/Obsidian"),
        )
        assertNull(SafMountManager.mapTreeDocIdToHostPath("primary:"))
        assertNull(SafMountManager.mapTreeDocIdToHostPath("primary:Download/../secret"))
        assertNull(SafMountManager.mapTreeDocIdToHostPath("home:Documents"))
        assertNull(SafMountManager.mapTreeDocIdToHostPath(null))
    }

    @Test
    fun sanitizesAliasesAndDeduplicates() {
        assertEquals(
            "My_Notes",
            SafMountManager.sanitizeAliasFromPath("/storage/emulated/0/Documents/My Notes", emptySet()),
        )
        assertEquals(
            "notes_2",
            SafMountManager.sanitizeAliasFromPath(
                "/storage/emulated/0/Documents/notes",
                setOf("notes"),
            ),
        )
        assertTrue(PRootSandboxManager.isValidMountAlias("obsidian-vault.1"))
        assertFalse(PRootSandboxManager.isValidMountAlias("../escape"))
        assertFalse(PRootSandboxManager.isValidMountAlias("bad/name"))
    }

    @Test
    fun sanitizesSharedDisplayNames() {
        assertEquals("photo_1.png", ShareReceiverActivity.sanitizeDisplayName("../dir/photo 1.png"))
        assertEquals("shared-item", ShareReceiverActivity.sanitizeDisplayName("///"))
        assertEquals("notes.md", ShareReceiverActivity.sanitizeDisplayName("notes.md"))
    }

    @Test
    fun resolvesAlpineMirrorsAndGeneratesLoaderAndSeccompWrapper() {
        assertEquals(
            "tsinghua" to "https://mirrors.tuna.tsinghua.edu.cn/alpine",
            PRootSandboxManager.resolveMirror("tsinghua"),
        )
        assertEquals(
            "custom" to "https://example.org/alpine",
            PRootSandboxManager.resolveMirror("https://example.org/alpine/"),
        )
        assertEquals(
            "official" to PRootSandboxManager.DEFAULT_ALPINE_MIRROR,
            PRootSandboxManager.resolveMirror("http://bad.invalid"),
        )

        val policy = PRootSandboxManager.StoragePolicySnapshot(
            externalReadOnlyByDefault = true,
            rootEnabled = false,
            writableAllowlist = listOf("/storage/emulated/0/Documents/Vault"),
            mountedFolders = listOf(
                PRootSandboxManager.MountedFolderSpec(
                    alias = "vault",
                    hostPath = "/storage/emulated/0/Documents/Vault",
                    readOnly = false,
                ),
                PRootSandboxManager.MountedFolderSpec(
                    alias = "blocked",
                    hostPath = "/storage/emulated/0/Android/data/com.secret",
                    readOnly = true,
                ),
            ),
        )
        val script = PRootSandboxManager.generateWrapperScript(
            prootBin = "/data/app/lib/arm64/libproot.so",
            rootfsDir = "/data/user/0/ai.humanagent.remote/files/humanagent/proot/rootfs",
            dataRootPath = "/data/user/0/ai.humanagent.remote/files/humanagent",
            policy = policy,
            prootLoaderPath = "/data/app/lib/arm64/libproot-loader.so",
            extraLibDir = "/data/user/0/ai.humanagent.remote/files/humanagent/proot/lib",
            nativeLibDir = "/data/app/lib/arm64",
            timezoneId = "Asia/Shanghai",
            proxyEnv = mapOf("HTTP_PROXY" to "http://127.0.0.1:7890"),
        )
        assertTrue(script.contains("PROOT_LOADER='/data/app/lib/arm64/libproot-loader.so'"))
        assertTrue(script.contains("LD_LIBRARY_PATH='/data/user/0/ai.humanagent.remote/files/humanagent/proot/lib:/data/app/lib/arm64'"))
        assertTrue(script.contains("TZ='Asia/Shanghai'"))
        assertTrue(script.contains("HTTP_PROXY='http://127.0.0.1:7890'"))
        assertTrue(script.contains("PROOT_NO_SECCOMP=1"))
        assertTrue(script.contains("/mnt/mounts/vault"))
        assertFalse(script.contains("/mnt/mounts/blocked"))
    }
}
