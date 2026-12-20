/**
 * Unified Native <-> Shared-UI Bridge Contract (protocolVersion = 1).
 * Single source of truth for `window.__HA_CLIENT_BOOTSTRAP__` and native bridge commands
 * across Web, macOS/iOS (`WKWebView`), Android (`JavascriptInterface`), and HarmonyOS (`ArkWeb`).
 * Mirrors `crates/ha-ui/src/ops/client_bridge_op.rs`.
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
        supportsExternalLinks: Boolean(raw.capabilities?.supportsExternalLinks),
        supportsGlobalFloatingWindow: Boolean(raw.capabilities?.supportsGlobalFloatingWindow),
        supportsInboundShare: Boolean(raw.capabilities?.supportsInboundShare),
      },
      preferences: {
        autoFloatOnExit: raw.preferences?.autoFloatOnExit !== false,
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
      supportsExternalLinks: false,
      supportsGlobalFloatingWindow: false,
      supportsInboundShare: false,
    },
    preferences: {
      autoFloatOnExit: true,
    },
    activeEndpoint: '',
    endpoints: [],
  };
}

const HARMONY_SUPPORTED_ACTIONS = new Set([
  'openEndpointPicker',
  'openExternal',
  'switchEndpoint',
  'syncCeoFloatingState',
  'toggleGlobalFloatingWindow',
  'setAutoFloatOnExit',
  'takeInboundItem',
]);

export function postBridgeCommand(command) {
  if (!command || typeof command !== 'object' || !command.action) return false;
  const payload = JSON.stringify(command);
  if (typeof window === 'undefined') return false;
  if (window.__HA_CLIENT_BOOTSTRAP__?.platform === 'harmony' || window.HumanAgentHarmony) {
    if (!HARMONY_SUPPORTED_ACTIONS.has(command.action)) {
      throw new Error(`Unsupported Harmony bridge command: ${command.action}`);
    }
    if (typeof window.HumanAgentHarmony?.postCommand !== 'function') return false;
    return window.HumanAgentHarmony.postCommand(payload) !== false;
  }
  if (window.webkit?.messageHandlers?.humanagent?.postMessage) {
    window.webkit.messageHandlers.humanagent.postMessage(payload);
    return true;
  }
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

export function openNativeEndpointPicker() {
  return postBridgeCommand({ action: 'openEndpointPicker' });
}

export function syncNativeCeoFloatingState(payload) {
  if (!getClientBootstrap().capabilities.supportsGlobalFloatingWindow) return false;
  if (!payload || typeof payload !== 'object') return false;
  try {
    return postBridgeCommand({ action: 'syncCeoFloatingState', ...payload });
  } catch {
    return false;
  }
}

export function toggleNativeGlobalFloatingWindow(enabled = true) {
  if (!getClientBootstrap().capabilities.supportsGlobalFloatingWindow) return false;
  try {
    return postBridgeCommand({ action: 'toggleGlobalFloatingWindow', enabled: Boolean(enabled) });
  } catch {
    return false;
  }
}

export function setNativeAutoFloatOnExit(enabled = true) {
  if (!getClientBootstrap().capabilities.supportsGlobalFloatingWindow) return false;
  try {
    return postBridgeCommand({ action: 'setAutoFloatOnExit', enabled: Boolean(enabled) });
  } catch {
    return false;
  }
}

export function takeNativeInboundItem() {
  if (!getClientBootstrap().capabilities.supportsInboundShare) return null;
  if (typeof window === 'undefined' || typeof window.HumanAgentHarmony?.postCommand !== 'function') {
    return null;
  }
  try {
    const raw = window.HumanAgentHarmony.postCommand(JSON.stringify({ action: 'takeInboundItem' }));
    if (typeof raw !== 'string' || !raw) return null;
    const parsed = JSON.parse(raw);
    return parsed?.item || null;
  } catch {
    return null;
  }
}

function hasHttpSchemePrefix(value) {
  const lower = String(value || '').toLowerCase();
  const sep = lower.indexOf('://');
  if (sep <= 0) return false;
  const scheme = lower.slice(0, sep);
  return scheme === 'http' || scheme === 'https';
}

export function openExternalUrlInSystem(rawUrl) {
  let targetUrl = String(rawUrl || '').trim();
  if (!targetUrl || typeof window === 'undefined') return false;
  if (targetUrl.startsWith('/') && window.location?.origin && hasHttpSchemePrefix(window.location.origin)) {
    targetUrl = `${window.location.origin}${targetUrl}`;
  }
  const isHarmony = window.__HA_CLIENT_BOOTSTRAP__?.platform === 'harmony' || Boolean(window.HumanAgentHarmony);
  const harmonySupportsExternal = isHarmony && Boolean(getClientBootstrap().capabilities.supportsExternalLinks);
  if (hasHttpSchemePrefix(targetUrl) && (!isHarmony || harmonySupportsExternal)) {
    if (postBridgeCommand({ action: 'openExternal', url: targetUrl })) {
      return true;
    }
  } else if (!isHarmony && window.webkit?.messageHandlers?.humanagent?.postMessage) {
    if (postBridgeCommand({ action: 'openExternal', url: targetUrl })) {
      return true;
    }
  }
  const opened = window.open?.(targetUrl, '_blank', 'noopener,noreferrer');
  if (opened) return true;
  const a = document.createElement?.('a');
  if (a && document.body) {
    a.href = targetUrl;
    a.target = '_blank';
    a.rel = 'noopener noreferrer';
    document.body.appendChild(a);
    a.click();
    a.remove();
    return true;
  }
  return false;
}
