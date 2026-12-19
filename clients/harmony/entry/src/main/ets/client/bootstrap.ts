export interface BootstrapOptions {
  autoFloatOnExit?: boolean;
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
  return `window.__HA_CLIENT_BOOTSTRAP__ = Object.freeze({
      protocolVersion: 1,
      platform: "harmony",
      mode: "remote-ui-only",
      capabilities: {
        remoteUiOnly: true,
        canHostLocalDaemon: false,
        supportsNativeNotifications: false,
        supportsClipboardImages: false,
        supportsEndpointSwitcher: true,
        supportsExternalLinks: true,
        supportsGlobalFloatingWindow: true,
        supportsInboundShare: true
      },
      preferences: {
        autoFloatOnExit: ${autoFloatOnExit}
      },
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
