/**
 * Unified Native <-> Shared-UI Bridge Contract (protocolVersion = 1).
 * Mirrors `crates/ha-client-core` (`ClientBootstrapPayload` & `BridgeCommand`).
 * Works identically across Web, macOS (`WKWebView`), Android (`JavascriptInterface`),
 * and Harmony (ArkWeb).
 */

export const CLIENT_BRIDGE_PROTOCOL_VERSION = 1;

export function getClientBootstrap() {
  const raw = typeof window !== 'undefined' ? window.__HA_CLIENT_BOOTSTRAP__ : null;
  if (raw && typeof raw === 'object') {
    return {
      protocolVersion: Number(raw.protocolVersion || CLIENT_BRIDGE_PROTOCOL_VERSION),
      platform: String(raw.platform || 'web'),
      mode: String(raw.mode || 'local-host-and-ui'),
      capabilities: {
        remoteUiOnly: Boolean(raw.capabilities?.remoteUiOnly),
        canHostLocalDaemon: Boolean(raw.capabilities?.canHostLocalDaemon),
        supportsNativeNotifications: Boolean(raw.capabilities?.supportsNativeNotifications),
        supportsClipboardImages: raw.capabilities?.supportsClipboardImages !== false,
        supportsEndpointSwitcher: raw.capabilities?.supportsEndpointSwitcher !== false,
      },
      activeEndpoint: String(raw.activeEndpoint || ''),
      endpoints: Array.isArray(raw.endpoints) ? raw.endpoints : [],
    };
  }
  return {
    protocolVersion: CLIENT_BRIDGE_PROTOCOL_VERSION,
    platform: 'web',
    mode: 'local-host-and-ui',
    capabilities: {
      remoteUiOnly: false,
      canHostLocalDaemon: false,
      supportsNativeNotifications: false,
      supportsClipboardImages: true,
      supportsEndpointSwitcher: true,
    },
    activeEndpoint: '',
    endpoints: [],
  };
}

export function postBridgeCommand(command) {
  if (!command || typeof command !== 'object' || !command.action) return false;
  const payload = JSON.stringify(command);
  if (typeof window === 'undefined') return false;
  // ArkWeb exposes only the picker, even if another interface is present.
  if (window.__HA_CLIENT_BOOTSTRAP__?.platform === 'harmony' || window.HumanAgentHarmony) {
    if (command.action !== 'openEndpointPicker') {
      throw new Error(`Unsupported Harmony bridge command: ${command.action}`);
    }
    if (typeof window.HumanAgentHarmony?.postCommand !== 'function') return false;
    return window.HumanAgentHarmony.postCommand(payload) !== false;
  }
  // macOS / iOS WKWebView
  if (window.webkit?.messageHandlers?.humanagent?.postMessage) {
    window.webkit.messageHandlers.humanagent.postMessage(payload);
    return true;
  }
  // Android remote-UI JavascriptInterface
  if (typeof window.HumanAgentAndroid?.postCommand === 'function') {
    window.HumanAgentAndroid.postCommand(payload);
    return true;
  }
  if ((command.action === 'openEndpointPicker' || command.action === 'checkUpdate')
      && typeof window.HumanAgentAndroid?.[command.action] === 'function') {
    window.HumanAgentAndroid[command.action]();
    return true;
  }
  return false;
}

export function isRemoteUiClient() {
  return getClientBootstrap().capabilities.remoteUiOnly;
}

export function notifyNative(title, body) {
  return postBridgeCommand({ action: 'notify', title: String(title || 'HumanAgent'), body: String(body || '') });
}

export function openNativeEndpointPicker() {
  return postBridgeCommand({ action: 'openEndpointPicker' });
}
