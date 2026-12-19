/** Document-start projection of `docs/ui/api/bridge.js` protocol v1 Harmony bootstrap contract. */
export function bootstrapScript(endpoint: string, endpoints: string[] = [endpoint]): string {
  const profiles = endpoints.map((address: string): string =>
    `{ id: ${JSON.stringify(address)}, label: ${JSON.stringify(address)}, baseUrl: ${JSON.stringify(address)},
      isDefault: ${address === endpoint} }`
  );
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
      activeEndpoint: ${JSON.stringify(endpoint)},
      endpoints: [${profiles.join(',')}]
  });`;
}

export function bootstrapScriptForOrigin(endpoint: string, origin: string, endpoints: string[]): string {
  return `if (window.location.origin === ${JSON.stringify(origin)}) {
    ${bootstrapScript(endpoint, endpoints)}
  }`;
}
