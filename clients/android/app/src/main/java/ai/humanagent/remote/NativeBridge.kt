package ai.humanagent.remote

import android.webkit.JavascriptInterface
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
) {
    companion object {
        /**
         * Injects `window.__HA_CLIENT_BOOTSTRAP__` matching `docs/ui/api/bridge.js` protocol v1.
         * Android is strictly a remote-UI client (`remoteUiOnly: true`, `canHostLocalDaemon: false`).
         */
        fun bootstrapJs(activeEndpoint: String): String {
            val escaped = JSONObject.quote(activeEndpoint)
            return """
                window.__HA_CLIENT_BOOTSTRAP__ = {
                  protocolVersion: 1,
                  platform: "android",
                  mode: "remote-ui-only",
                  capabilities: {
                    remoteUiOnly: true,
                    canHostLocalDaemon: false,
                    supportsNativeNotifications: true,
                    supportsClipboardImages: true,
                    supportsEndpointSwitcher: true,
                    supportsExternalLinks: true,
                    supportsGlobalFloatingWindow: true
                  },
                  activeEndpoint: $escaped,
                  endpoints: []
                };
            """.trimIndent()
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
            "openExternal" -> {
                val url = obj.optString("url")
                if (url.startsWith("http://") || url.startsWith("https://")) {
                    onOpenExternal(url)
                }
            }
            "checkUpdate" -> onCheckUpdate()
            "installDownloadedUpdate" -> onInstallDownloadedUpdate()
            "syncCeoFloatingState" -> onSyncCeoFloatingState(obj)
            "toggleGlobalFloatingWindow" -> onToggleGlobalFloatingWindow(obj.optBoolean("enabled", true))
        }
    }
}
