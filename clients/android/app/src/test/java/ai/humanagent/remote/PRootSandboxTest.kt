package ai.humanagent.remote

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileOutputStream
import java.nio.file.Files
import java.util.zip.GZIPOutputStream

class PRootSandboxTest {
    private val dataRoot = "/data/user/0/ai.humanagent.remote/files/humanagent"

    @Test
    fun defaultPolicyBindsWorkspaceRwAndSdcardRoWithoutRestrictedPaths() {
        val policy = PRootSandboxManager.StoragePolicySnapshot()
        val mounts = PRootSandboxManager.buildBindMounts(dataRoot, policy)

        assertTrue(mounts.any { it.hostPath == dataRoot && it.guestPath == "/workspace" && !it.readOnly })
        assertTrue(mounts.any { it.hostPath == "$dataRoot/tmp" && it.guestPath == "/tmp" && !it.readOnly })
        assertTrue(mounts.any { it.hostPath == "/storage/emulated/0" && it.guestPath == "/mnt/sdcard" && it.readOnly })
        assertTrue(mounts.any { it.hostPath == "/storage/emulated/0/Documents/HumanAgent" && it.guestPath == "/mnt/documents" && !it.readOnly })
        assertTrue(mounts.any { it.hostPath == "/storage/emulated/0/Download/HumanAgent" && it.guestPath == "/mnt/downloads" && !it.readOnly })
        assertTrue(mounts.any { it.hostPath == "/storage/emulated/0/Pictures/HumanAgent" && it.guestPath == "/mnt/pictures" && !it.readOnly })
        assertTrue(mounts.none { it.hostPath.contains("Android/data") || it.hostPath.contains("Android/obb") })
    }

    @Test
    fun allowlistAddsRwSubMountsNormalizesAliasesAndRejectsTraversalAndRestrictedPaths() {
        val json = """
            {
              "externalReadOnlyByDefault": true,
              "rootEnabled": false,
              "writableAllowlist": [
                "/sdcard/Download",
                "/storage/emulated/0/Download",
                "/storage/emulated/0/Documents/../Pictures",
                "relative/bad/path",
                "/storage/emulated/0/Android/data/com.secret.app",
                "/storage/emulated/0/Android/obb/com.secret.game",
                "/storage/self/primary/DCIM"
              ]
            }
        """.trimIndent()
        val policy = PRootSandboxManager.parseStoragePolicy(json)
        assertTrue(policy.externalReadOnlyByDefault)
        assertFalse(policy.rootEnabled)

        val mounts = PRootSandboxManager.buildBindMounts(dataRoot, policy)
        val rwExternal = mounts.filter { !it.readOnly && it.hostPath.startsWith("/storage/emulated/0") }
        assertEquals(
            listOf(
                "/storage/emulated/0/Documents/HumanAgent",
                "/storage/emulated/0/Download/HumanAgent",
                "/storage/emulated/0/Pictures/HumanAgent",
                "/storage/emulated/0/Download",
                "/storage/emulated/0/DCIM",
            ),
            rwExternal.map { it.hostPath },
        )
        assertEquals(
            listOf(
                "/mnt/documents",
                "/mnt/downloads",
                "/mnt/pictures",
                "/mnt/sdcard/Download",
                "/mnt/sdcard/DCIM",
            ),
            rwExternal.map { it.guestPath },
        )
        assertTrue(mounts.none { it.hostPath.contains("Android/data") || it.hostPath.contains("Android/obb") })
    }

    @Test
    fun rootPolicyAllowsAndroidDataAndObbBindMounts() {
        val policy = PRootSandboxManager.StoragePolicySnapshot(
            externalReadOnlyByDefault = true,
            rootEnabled = true,
            writableAllowlist = listOf("/storage/emulated/0/Download"),
        )
        val mounts = PRootSandboxManager.buildBindMounts(dataRoot, policy)
        assertTrue(mounts.any { it.hostPath == "/storage/emulated/0/Android/data" && !it.readOnly })
        assertTrue(mounts.any { it.hostPath == "/storage/emulated/0/Android/obb" && !it.readOnly })
        assertTrue(mounts.any { it.hostPath == "/storage/emulated/0/Download" && !it.readOnly })
    }

    @Test
    fun wrapperScriptEncodesBindMountsAndPolicyEnvFlags() {
        val policy = PRootSandboxManager.StoragePolicySnapshot(
            externalReadOnlyByDefault = true,
            rootEnabled = false,
            writableAllowlist = listOf("/storage/emulated/0/Download"),
        )
        val script = PRootSandboxManager.generateWrapperScript(
            prootBin = "/data/app/lib/arm64/libproot.so",
            rootfsDir = "$dataRoot/proot/rootfs",
            dataRootPath = dataRoot,
            policy = policy,
            useLinker64 = false,
        )
        assertTrue(script.startsWith("#!/system/bin/sh"))
        assertTrue(script.contains("HA_PROOT_RO_DEFAULT=1"))
        assertTrue(script.contains("HA_PROOT_ROOT_ENABLED=0"))
        assertTrue(script.contains("-b '$dataRoot:/workspace'"))
        assertTrue(script.contains("-b '/storage/emulated/0:/mnt/sdcard'"))
        assertTrue(script.contains("-b '/storage/emulated/0/Download:/mnt/sdcard/Download'"))
        assertTrue(script.contains("HA_PROOT_GUEST_CWD:-/workspace"))
        assertTrue(script.contains("-w \"\$_ha_cwd\""))
        assertTrue(script.contains("/bin/sh \"\$@\""))
        assertFalse(script.contains("Android/data"))
        assertFalse(script.contains("/system/bin/linker64"))

        val linkerScript = PRootSandboxManager.generateWrapperScript(
            prootBin = "$dataRoot/proot/bin/proot",
            rootfsDir = "$dataRoot/proot/rootfs",
            dataRootPath = dataRoot,
            policy = policy,
            useLinker64 = true,
        )
        assertTrue(linkerScript.contains("/system/bin/linker64 '$dataRoot/proot/bin/proot'"))

        val rustPlanJson = """
            {
              "ok": true,
              "seccompRetryExitCodes": [159, 134],
              "tmpMaxAgeSecs": 86400,
              "tmpMaxBytes": 268435456,
              "defaultWritableAllowlist": ["/storage/emulated/0/Documents/HumanAgent"],
              "status": {
                "roEnforcement": "pdp_policy_wrapper",
                "mirrorId": "ustc",
                "mirrorUrl": "https://mirrors.ustc.edu.cn/alpine",
                "bindMounts": [
                  {"hostPath": "$dataRoot", "guestPath": "/workspace", "readOnly": false, "reason": "rust_plan_ws"},
                  {"hostPath": "/storage/emulated/0/Documents/Vault", "guestPath": "/mnt/vault", "readOnly": false, "reason": "rust_plan_vault"}
                ]
              }
            }
        """.trimIndent()
        val parsedPlan = PRootSandboxManager.parseRustSandboxPlan(rustPlanJson)
        assertNotNull(parsedPlan)
        assertEquals(listOf(159, 134), parsedPlan!!.seccompRetryExitCodes)
        assertEquals("ustc", parsedPlan.mirrorId)
        val planScript = PRootSandboxManager.generateWrapperScript(
            prootBin = "/data/app/lib/arm64/libproot.so",
            rootfsDir = "$dataRoot/proot/rootfs",
            dataRootPath = dataRoot,
            policy = policy,
            bindMountsOverride = parsedPlan.bindMounts,
            seccompRetryExitCodes = parsedPlan.seccompRetryExitCodes,
        )
        assertTrue(planScript.contains("-b '/storage/emulated/0/Documents/Vault:/mnt/vault'"))
        assertTrue(planScript.contains("  159|134)"))
    }

    @Test
    fun detectsStaleNativeLibDirAndBuildsSystemBridgeScript() {
        val oldDir = "/data/app/~~oldHash==/ai.humanagent.remote-old/lib/arm64"
        val newDir = "/data/app/~~newHash==/ai.humanagent.remote-new/lib/arm64"
        val staleWrapper = "#!/system/bin/sh\n'$oldDir/libproot.so' -r /rootfs /bin/sh\n"
        val freshWrapper = "#!/system/bin/sh\n'$newDir/libproot.so' -r /rootfs /bin/sh\n"

        assertTrue(PRootSandboxManager.needsWrapperRegenerationForNativeLibDir(staleWrapper, newDir, oldDir))
        assertTrue(PRootSandboxManager.needsWrapperRegenerationForNativeLibDir(staleWrapper, newDir, ""))
        assertTrue(PRootSandboxManager.needsWrapperRegenerationForNativeLibDir(null, newDir, newDir))
        assertFalse(PRootSandboxManager.needsWrapperRegenerationForNativeLibDir(freshWrapper, newDir, newDir))

        val bridgeScript = PRootSandboxManager.buildSystemBridgeScript()
        assertTrue(bridgeScript.startsWith("#!/system/bin/sh"))
        assertTrue(bridgeScript.contains("X-HA-Android-Bridge-Token"))
        assertTrue(bridgeScript.contains("android-bridge-token"))
        assertTrue(bridgeScript.contains("127.0.0.1:10088"))
        assertTrue(bridgeScript.contains("127.0.0.1:10086"))
    }

    @Test
    fun buildStateJsonPreservesMirrorSeccompSizeAndNativeLibDir() {
        val state = PRootSandboxManager.buildStateJson(
            installed = true,
            enabled = false,
            alpineVersion = "3.21.3",
            rootfsPath = "$dataRoot/proot/rootfs",
            wrapperPath = "$dataRoot/bin/proot-sh",
            prootBinPath = "/data/app/lib/arm64/libproot.so",
            prootAvailable = true,
            executionMode = "native_lib",
            roEnforcement = "pdp_policy_wrapper",
            lastError = "",
            bindMounts = emptyList(),
            mirrorId = "tsinghua",
            mirrorUrl = "https://mirrors.tuna.tsinghua.edu.cn/alpine",
            seccompDisabled = true,
            rootfsSizeBytes = 12_345_678L,
            nativeLibDir = "/data/app/lib/arm64",
        )
        assertEquals("tsinghua", state.getString("mirrorId"))
        assertEquals("https://mirrors.tuna.tsinghua.edu.cn/alpine", state.getString("mirrorUrl"))
        assertTrue(state.getBoolean("seccompDisabled"))
        assertEquals(12_345_678L, state.getLong("rootfsSizeBytes"))
        assertEquals("/data/app/lib/arm64", state.getString("nativeLibDir"))
    }

    @Test
    fun storagePolicyParserSupportsLegacyAliases() {
        val legacy = PRootSandboxManager.parseStoragePolicy(
            """{"readOnlyByDefault":false,"writableDirs":["/sdcard/Download"]}""",
        )
        assertFalse(legacy.externalReadOnlyByDefault)
        assertEquals(listOf("/sdcard/Download"), legacy.writableAllowlist)
    }

    @Test
    fun sha256VerificationPassesAndFailsClosed() {
        val tmp = Files.createTempFile("ha-proot-sha-", ".bin").toFile()
        try {
            val content = "humanagent-alpine-verify".toByteArray(Charsets.UTF_8)
            tmp.writeBytes(content)
            val digest = PRootSandboxManager.sha256Hex(content)
            assertEquals(64, digest.length)
            assertEquals(digest, PRootSandboxManager.sha256Hex(tmp))

            val checksumFileText = "$digest  alpine-minirootfs-3.21.3-aarch64.tar.gz\n"
            assertEquals(digest, PRootSandboxManager.parseSha256ChecksumText(checksumFileText))
            assertTrue(PRootSandboxManager.verifySha256(tmp, checksumFileText))
            assertTrue(PRootSandboxManager.verifySha256(tmp, digest.uppercase()))
            assertFalse(PRootSandboxManager.verifySha256(tmp, "0".repeat(64)))
            assertNull(PRootSandboxManager.parseSha256ChecksumText("not-a-sha256"))
        } finally {
            tmp.delete()
        }
    }

    @Test
    fun uninstallPreservesWorkspaceAndStoragePolicy() {
        val tmpRoot = Files.createTempDirectory("ha-proot-uninstall-").toFile()
        try {
            val workspaceFile = File(tmpRoot, "workspaces/demo/keep.txt").apply {
                parentFile?.mkdirs()
                writeText("keep-me")
            }
            val policyFile = File(tmpRoot, PRootSandboxManager.STORAGE_POLICY_FILENAME).apply {
                writeText("""{"externalReadOnlyByDefault":true}""")
            }
            val rootfsBin = File(tmpRoot, "${PRootSandboxManager.ROOTFS_REL_PATH}/bin/sh").apply {
                parentFile?.mkdirs()
                writeText("#!/bin/sh")
            }
            val wrapper = File(tmpRoot, PRootSandboxManager.WRAPPER_REL_PATH).apply {
                parentFile?.mkdirs()
                writeText("#!/system/bin/sh")
            }
            assertTrue(rootfsBin.exists())
            assertTrue(wrapper.exists())

            assertTrue(PRootSandboxManager.uninstallAtRoot(tmpRoot))
            assertFalse(File(tmpRoot, PRootSandboxManager.PROOT_SUBDIR).exists())
            assertFalse(wrapper.exists())
            assertTrue(workspaceFile.exists())
            assertEquals("keep-me", workspaceFile.readText())
            assertTrue(policyFile.exists())
            val stateJson = File(tmpRoot, PRootSandboxManager.STATE_FILENAME).readText()
            assertTrue(stateJson.contains("\"installed\": false"))
            assertTrue(stateJson.contains("\"enabled\": false"))
        } finally {
            tmpRoot.deleteRecursively()
        }
    }

    @Test
    fun tarExtractorExtractsNormalFilesAndRejectsTraversal() {
        val tmpDir = Files.createTempDirectory("ha-proot-tar-").toFile()
        try {
            val goodTar = File(tmpDir, "good.tar.gz")
            writeTarGz(goodTar, "bin/sh" to "#!/bin/sh\necho ok\n".toByteArray(Charsets.UTF_8))
            val outDir = File(tmpDir, "out")
            val count = PRootSandboxManager.extractTarGzSafely(goodTar, outDir)
            assertEquals(1, count)
            assertTrue(File(outDir, "bin/sh").exists())

            val badTar = File(tmpDir, "bad.tar.gz")
            writeTarGz(badTar, "../escape.txt" to "pwn".toByteArray(Charsets.UTF_8))
            try {
                PRootSandboxManager.extractTarGzSafely(badTar, File(tmpDir, "bad-out"))
                fail("Expected traversal tar entry to be rejected")
            } catch (expected: IllegalStateException) {
                assertNotNull(expected.message)
                assertTrue(expected.message!!.contains("traversal", ignoreCase = true))
            }
        } finally {
            tmpDir.deleteRecursively()
        }
    }

    private fun writeTarGz(outFile: File, entry: Pair<String, ByteArray>) {
        val (name, data) = entry
        val tarBytes = ByteArrayOutputStream()
        val header = ByteArray(512)
        val nameBytes = name.toByteArray(Charsets.UTF_8)
        System.arraycopy(nameBytes, 0, header, 0, nameBytes.size)
        System.arraycopy("0000755\u0000".toByteArray(Charsets.US_ASCII), 0, header, 100, 8)
        val sizeOctal = String.format("%011o\u0000", data.size).toByteArray(Charsets.US_ASCII)
        System.arraycopy(sizeOctal, 0, header, 124, 12)
        header[156] = '0'.code.toByte()
        System.arraycopy("ustar\u000000".toByteArray(Charsets.US_ASCII), 0, header, 257, 8)
        tarBytes.write(header)
        tarBytes.write(data)
        val rem = data.size % 512
        if (rem != 0) tarBytes.write(ByteArray(512 - rem))
        tarBytes.write(ByteArray(1024))
        GZIPOutputStream(FileOutputStream(outFile)).use { gz ->
            gz.write(tarBytes.toByteArray())
        }
    }
}
