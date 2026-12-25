/**
 * Protocol V1 native <-> shared-UI bridge contract, typed for the `web/` frontend.
 *
 * Single source of truth for values is `clients/shared-bridge/bridge.js` +
 * `clients/shared-bridge/contract-vectors.v1.json`; this module only models the
 * wire shape and guards incoming bootstrap payloads.
 */

export const CLIENT_BRIDGE_PROTOCOL_VERSION = 1;

export const CLIENT_BRIDGE_PLATFORMS = ['web', 'macos', 'ios', 'android', 'harmony'] as const;

export type ClientBridgePlatform = (typeof CLIENT_BRIDGE_PLATFORMS)[number];

export interface ClientBridgeCapabilitiesV1 {
  remoteUiOnly: boolean;
  canHostLocalDaemon: boolean;
  supportsNativeNotifications: boolean;
  supportsClipboardImages: boolean;
  supportsEndpointSwitcher: boolean;
  supportsExternalLinks: boolean;
  supportsGlobalFloatingWindow: boolean;
  supportsInboundShare: boolean;
}

export interface ClientBridgePreferencesV1 {
  autoFloatOnExit: boolean;
}

export interface ClientBootstrapV1 {
  protocolVersion: number;
  platform: ClientBridgePlatform;
  mode: string;
  capabilities: ClientBridgeCapabilitiesV1;
  preferences: ClientBridgePreferencesV1;
  activeEndpoint: string;
  endpoints: string[];
}

export const CLIENT_BRIDGE_COMMAND_ACTIONS = [
  'openEndpointPicker',
  'openExternal',
  'switchEndpoint',
  'syncCeoFloatingState',
  'toggleGlobalFloatingWindow',
  'setAutoFloatOnExit',
  'takeInboundItem',
] as const;

export type ClientBridgeCommandAction = (typeof CLIENT_BRIDGE_COMMAND_ACTIONS)[number];

export interface ClientBridgeCommandV1 {
  action: ClientBridgeCommandAction;
  url?: string;
  baseUrl?: string;
  enabled?: boolean;
  endpoint?: string;
  authToken?: string;
  headline?: string;
  statusText?: string;
  badgeCount?: number;
  colorToken?: string;
  motion?: string;
  stateId?: string;
}

const CAPABILITY_KEYS: readonly (keyof ClientBridgeCapabilitiesV1)[] = [
  'remoteUiOnly',
  'canHostLocalDaemon',
  'supportsNativeNotifications',
  'supportsClipboardImages',
  'supportsEndpointSwitcher',
  'supportsExternalLinks',
  'supportsGlobalFloatingWindow',
  'supportsInboundShare',
];

export function isClientBridgePlatform(value: unknown): value is ClientBridgePlatform {
  return typeof value === 'string' && (CLIENT_BRIDGE_PLATFORMS as readonly string[]).includes(value);
}

export function isClientBridgeCommandAction(value: unknown): value is ClientBridgeCommandAction {
  return typeof value === 'string' && (CLIENT_BRIDGE_COMMAND_ACTIONS as readonly string[]).includes(value);
}

/** Validates a `window.__HA_CLIENT_BOOTSTRAP__` payload against Protocol V1. */
export function isClientBootstrapV1(value: unknown): value is ClientBootstrapV1 {
  if (typeof value !== 'object' || value === null) return false;
  const raw = value as Record<string, unknown>;
  if (raw.protocolVersion !== CLIENT_BRIDGE_PROTOCOL_VERSION) return false;
  if (!isClientBridgePlatform(raw.platform)) return false;
  if (typeof raw.mode !== 'string') return false;
  if (typeof raw.activeEndpoint !== 'string') return false;
  if (!Array.isArray(raw.endpoints) || !raw.endpoints.every((ep) => typeof ep === 'string')) return false;
  const capabilities = raw.capabilities;
  if (typeof capabilities !== 'object' || capabilities === null) return false;
  for (const key of CAPABILITY_KEYS) {
    if (typeof (capabilities as Record<string, unknown>)[key] !== 'boolean') return false;
  }
  const preferences = raw.preferences;
  if (typeof preferences !== 'object' || preferences === null) return false;
  return typeof (preferences as Record<string, unknown>).autoFloatOnExit === 'boolean';
}