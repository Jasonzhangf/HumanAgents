export interface BootstrapRelayConfig {
  relayUrl: string;
  accessToken: string;
  refreshToken?: string;
  username?: string;
  hostId?: string;
  hostName?: string;
  deviceId?: string;
}

export interface BootstrapOptions {
  autoFloatOnExit?: boolean;
  autoCheckUiOta?: boolean;
  offlineOrigin?: boolean;
  ztermRelay?: BootstrapRelayConfig | null;
}

/** Document-start projection of `docs/ui/api/bridge.js` protocol v1 Harmony bootstrap contract. */
export function bootstrapScript(
  endpoint: string,
  endpoints: string[] = [endpoint],
  options?: BootstrapOptions,
): string {
  const profiles = endpoints.map((address: string): string =>
    `{ id: ${JSON.stringify(address)}, label: ${JSON.stringify(address)}, baseUrl: ${JSON.stringify(address)},
      isDefault: ${address === endpoint} }`
  );
  const autoFloatOnExit = options?.autoFloatOnExit !== false;
  const autoCheckUiOta = options?.autoCheckUiOta !== false;
  const offlineOrigin = options?.offlineOrigin === true;
  const relayJson = options?.ztermRelay ? JSON.stringify(options.ztermRelay) : 'null';
  return `window.__HA_CLIENT_BOOTSTRAP__ = Object.freeze({
      protocolVersion: 1,
      platform: "harmony",
      mode: "remote-ui-only",
      offlineOrigin: ${offlineOrigin},
      capabilities: {
        remoteUiOnly: true,
        canHostLocalDaemon: false,
        supportsNativeNotifications: false,
        supportsClipboardImages: false,
        supportsEndpointSwitcher: true,
        supportsExternalLinks: true,
        supportsGlobalFloatingWindow: true,
        supportsInboundShare: true,
        supportsZTermRelay: true,
        supportsNetworkLifecycle: true,
        supportsUiBundleOta: true,
        supportsSessionCache: true,
        nativeHapOtaSupported: false
      },
      preferences: {
        autoFloatOnExit: ${autoFloatOnExit},
        autoCheckUiOta: ${autoCheckUiOta}
      },
      ztermRelay: ${relayJson},
      activeEndpoint: ${JSON.stringify(endpoint)},
      endpoints: [${profiles.join(',')}]
  });`;
}

export function bootstrapScriptForOrigin(
  endpoint: string,
  origin: string,
  endpoints: string[],
  options?: BootstrapOptions,
): string {
  return `if (window.location.origin === ${JSON.stringify(origin)}) {
    ${bootstrapScript(endpoint, endpoints, options)}
  }`;
}
