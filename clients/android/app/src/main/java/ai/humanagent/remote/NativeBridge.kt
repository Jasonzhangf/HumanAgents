package ai.humanagent.remote

import android.webkit.JavascriptInterface
import org.json.JSONArray
import org.json.JSONObject

class NativeBridge(
    private val onNotify: (title: String, body: String) -> Unit,
    private val onSwitchEndpoint: (url: String) -> Unit,
    private val onOpenEndpointPicker: () -> Unit,
    private val onOpenExternal: (url: String) -> Unit,
    private val onCheckUpdate: () -> Unit,
    private val onInstallDownloadedUpdate: () -> Unit = {},
    private val onSyncCeoFloatingState: (obj: JSONObject) -> Unit = {},
    private val onToggleGlobalFloatingWindow: (enabled: Boolean) -> Unit = {},
    private val onRestartLocalDaemon: () -> Unit = {},
    private val onRequestStoragePermission: () -> Unit = {},
    private val onOpenPermissionSetup: () -> Unit = {},
    private val onGetLocalKernelStatus: () -> String = { "{}" },
    private val onGetStorageStatus: () -> String = { "{}" },
    private val onGetVScreenStatus: () -> String = { "{}" },
    private val onStartVScreen: () -> Unit = {},
    private val onStopVScreen: () -> Unit = {},
    private val onToggleVScreenPreview: (enabled: Boolean?) -> Unit = {},
    private val onGetSandboxStatus: () -> String = { "{}" },
    private val onInstallSandbox: (obj: JSONObject) -> Unit = {},
    private val onToggleSandbox: (enabled: Boolean) -> Unit = {},
    private val onUninstallSandbox: () -> Unit = {},
    private val onOpenFileBrowser: (initialTab: String) -> Unit = {},
    private val onPickExternalFolder: () -> Unit = {},
    private val onGetStorageUsage: () -> String = { "{}" },
    private val onSetSandboxMirror: (mirror: String) -> Unit = {},
    private val onResetSandbox: () -> Unit = {},
    private val onClearStorageCache: () -> Unit = {},
    private val onOpenBrowser: (url: String) -> Unit = {},
    private val onGetBrowserStatus: () -> String = { "{}" },
    private val onGetA11yStatus: () -> String = { "{}" },
    private val onRequestShizukuPermission: () -> Unit = {},
    private val onRepairAccessibilityWithShizuku: () -> Unit = {},
    private val onRequestRootPermission: () -> Unit = {},
    private val onGrantAllPermissionsViaRoot: () -> Unit = {},
    private val onOpenRootManager: () -> Unit = {},
    private val onOpenShizukuSetup: () -> Unit = {},
    private val onGrantAllPermissionsViaShizuku: () -> Unit = {},
    private val onSetTheme: (theme: String) -> Unit = {},
    private val onPickMedia: () -> Unit = {},
    private val onSaveRelayConfig: (cfg: JSONObject) -> Unit = {},
    private val onClearRelayConfig: () -> Unit = {},
    private val onOpenRelaySheet: () -> Unit = {},
    private val onOtaRelayChunk: (obj: JSONObject) -> Unit = {},
    private val onOtaRelayComplete: (obj: JSONObject) -> Unit = {},
    private val onOtaRelayError: (obj: JSONObject) -> Unit = {},
) {
    companion object {
        /**
         * Builds the `window.__HA_CLIENT_BOOTSTRAP__` JSON payload matching protocol v1.
         * Dual-mode Android hosts the local Rust kernel (`local-host-and-ui`) while retaining
         * full remote endpoint switching and storage bridge support.
         */
        fun buildBootstrapObject(
            activeEndpoint: String,
            endpoints: List<BootstrapEndpoint> = EndpointStore.buildBootstrapEndpoints(emptyList(), activeEndpoint),
            appVersionName: String = "",
            appVersionCode: Long = 0L,
            floatingWindowActive: Boolean = false,
            vscreenRunning: Boolean = false,
            vscreenPreviewActive: Boolean = false,
            offlineOrigin: Boolean = false,
            ztermRelay: JSONObject? = null,
        ): JSONObject {
            val capabilities = JSONObject().apply {
                put("remoteUiOnly", false)
                put("canHostLocalDaemon", true)
                put("supportsStorageBridge", true)
                put("supportsNativeNotifications", true)
                put("supportsClipboardImages", true)
                put("supportsEndpointSwitcher", true)
                put("supportsExternalLinks", true)
                put("supportsGlobalFloatingWindow", true)
                put("supportsZTermRelay", true)
                put("supportsNetworkLifecycle", true)
            }
            val endpointsArray = JSONArray()
            for (entry in endpoints) {
                endpointsArray.put(
                    JSONObject().apply {
                        put("id", entry.id)
                        put("label", entry.label)
                        put("baseUrl", entry.baseUrl)
                        put("isDefault", entry.isDefault)
                    },
                )
            }
            return JSONObject().apply {
                put("protocolVersion", 1)
                put("platform", "android")
                put("mode", "local-host-and-ui")
                put("offlineOrigin", offlineOrigin)
                if (ztermRelay != null) put("ztermRelay", ztermRelay)
                if (appVersionName.isNotBlank()) put("appVersionName", appVersionName)
                if (appVersionCode > 0L) put("appVersionCode", appVersionCode)
                put("floatingWindowActive", floatingWindowActive)
                put("vscreenRunning", vscreenRunning)
                put("vscreenPreviewActive", vscreenPreviewActive)
                put("deviceModel", DeviceNetworkInfo.deviceModel())
                DeviceNetworkInfo.detectLocalIps().lanIp?.let { put("localLanIp", it) }
                put("capabilities", capabilities)
                put("activeEndpoint", activeEndpoint)
                put("endpoints", endpointsArray)
            }
        }

        fun bootstrapJs(
            activeEndpoint: String,
            endpoints: List<BootstrapEndpoint> = EndpointStore.buildBootstrapEndpoints(emptyList(), activeEndpoint),
            appVersionName: String = "",
            appVersionCode: Long = 0L,
            floatingWindowActive: Boolean = false,
            vscreenRunning: Boolean = false,
            vscreenPreviewActive: Boolean = false,
            offlineOrigin: Boolean = false,
            ztermRelay: JSONObject? = null,
        ): String {
            return "window.__HA_CLIENT_BOOTSTRAP__ = ${
                buildBootstrapObject(
                    activeEndpoint = activeEndpoint,
                    endpoints = endpoints,
                    appVersionName = appVersionName,
                    appVersionCode = appVersionCode,
                    floatingWindowActive = floatingWindowActive,
                    vscreenRunning = vscreenRunning,
                    vscreenPreviewActive = vscreenPreviewActive,
                    offlineOrigin = offlineOrigin,
                    ztermRelay = ztermRelay,
                ).toString(2)
            };"
        }
    }

    @JavascriptInterface
    fun postCommand(rawJson: String) {
        val obj = runCatching { JSONObject(rawJson) }.getOrNull() ?: return
        when (obj.optString("action")) {
            "notify" -> onNotify(
                obj.optString("title", "HumanAgent"),
                obj.optString("body", ""),
            )
            "switchEndpoint" -> {
                val next = EndpointStore.normalize(obj.optString("baseUrl"))
                if (next != null) onSwitchEndpoint(next)
            }
            "openEndpointPicker" -> onOpenEndpointPicker()
            "openExternal", "openExternalUrl" -> {
                val url = obj.optString("url")
                if (url.startsWith("http://") || url.startsWith("https://")) {
                    onOpenExternal(url)
                }
            }
            "setTheme" -> onSetTheme(obj.optString("theme", "dark"))
            "pickMedia" -> onPickMedia()
            "checkUpdate" -> onCheckUpdate()
            "installDownloadedUpdate" -> onInstallDownloadedUpdate()
            "syncCeoFloatingState" -> onSyncCeoFloatingState(obj)
            "toggleGlobalFloatingWindow" -> onToggleGlobalFloatingWindow(obj.optBoolean("enabled", true))
            "restartLocalDaemon" -> onRestartLocalDaemon()
            "requestStoragePermission" -> onRequestStoragePermission()
            "openPermissionSetup" -> onOpenPermissionSetup()
            "getLocalKernelStatus" -> onGetLocalKernelStatus()
            "getStorageStatus" -> onGetStorageStatus()
            "getVScreenStatus" -> onGetVScreenStatus()
            "startVScreen" -> onStartVScreen()
            "stopVScreen" -> onStopVScreen()
            "toggleVScreenPreview" -> {
                val explicit = if (obj.has("enabled")) obj.optBoolean("enabled") else null
                onToggleVScreenPreview(explicit)
            }
            "getSandboxStatus" -> onGetSandboxStatus()
            "installSandbox" -> onInstallSandbox(obj)
            "toggleSandbox" -> onToggleSandbox(obj.optBoolean("enabled", false))
            "uninstallSandbox" -> onUninstallSandbox()
            "openFileBrowser" -> onOpenFileBrowser(obj.optString("tab", "workspace"))
            "pickExternalFolder" -> onPickExternalFolder()
            "getStorageUsage" -> onGetStorageUsage()
            "setSandboxMirror" -> onSetSandboxMirror(obj.optString("mirror", "official"))
            "resetSandbox" -> onResetSandbox()
            "clearStorageCache" -> onClearStorageCache()
            "openBrowser" -> onOpenBrowser(obj.optString("url", ""))
            "getBrowserStatus" -> onGetBrowserStatus()
            "getA11yStatus" -> onGetA11yStatus()
            "requestShizukuPermission" -> onRequestShizukuPermission()
            "repairAccessibilityWithShizuku" -> onRepairAccessibilityWithShizuku()
            "requestRootPermission" -> onRequestRootPermission()
            "grantAllPermissionsViaRoot" -> onGrantAllPermissionsViaRoot()
            "openRootManager" -> onOpenRootManager()
            "openShizukuSetup" -> onOpenShizukuSetup()
            "grantAllPermissionsViaShizuku" -> onGrantAllPermissionsViaShizuku()
            "saveRelayConfig" -> obj.optJSONObject("relayConfig")?.let { onSaveRelayConfig(it) }
            "clearRelayConfig" -> onClearRelayConfig()
            "openRelaySheet" -> onOpenRelaySheet()
            "otaRelayChunk" -> onOtaRelayChunk(obj)
            "otaRelayComplete" -> onOtaRelayComplete(obj)
            "otaRelayError" -> onOtaRelayError(obj)
        }
    }

    @JavascriptInterface
    fun openEndpointPicker() = onOpenEndpointPicker()

    @JavascriptInterface
    fun getLocalKernelStatus(): String = onGetLocalKernelStatus()

    @JavascriptInterface
    fun getStorageStatus(): String = onGetStorageStatus()

    @JavascriptInterface
    fun getVScreenStatus(): String = onGetVScreenStatus()

    @JavascriptInterface
    fun getSandboxStatus(): String = onGetSandboxStatus()

    @JavascriptInterface
    fun getStorageUsage(): String = onGetStorageUsage()

    @JavascriptInterface
    fun getBrowserStatus(): String = onGetBrowserStatus()

    @JavascriptInterface
    fun getA11yStatus(): String = onGetA11yStatus()
}
