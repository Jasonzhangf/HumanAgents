import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import { getClientBootstrap } from '../../../clients/shared-bridge/bridge.js';
import {
  CLIENT_BRIDGE_COMMAND_ACTIONS,
  CLIENT_BRIDGE_PLATFORMS,
  CLIENT_BRIDGE_PROTOCOL_VERSION,
  isClientBridgeCommandAction,
  isClientBridgePlatform,
  isClientBootstrapV1,
} from './protocol-v1.ts';

type ContractVectors = {
  protocolVersion: number;
  endpointNormalization: Array<{ input: string; expected?: string; expectedError?: string }>;
  bootstrapV1: {
    requiredKeys: string[];
    capabilities: string[];
    platforms: string[];
  };
};

const vectors = JSON.parse(
  fs.readFileSync(new URL('../../../clients/shared-bridge/contract-vectors.v1.json', import.meta.url), 'utf8'),
) as ContractVectors;

test('typed protocol constants match the shared contract vectors', () => {
  assert.equal(CLIENT_BRIDGE_PROTOCOL_VERSION, vectors.protocolVersion);
  assert.deepEqual([...CLIENT_BRIDGE_PLATFORMS], vectors.bootstrapV1.platforms);
  for (const platform of vectors.bootstrapV1.platforms) {
    assert.ok(isClientBridgePlatform(platform), `platform ${platform} must be typed`);
  }
  for (const action of CLIENT_BRIDGE_COMMAND_ACTIONS) {
    assert.ok(isClientBridgeCommandAction(action));
  }
});

test('web bridge bootstrap satisfies the typed Protocol V1 contract', () => {
  const bootstrap = getClientBootstrap();
  assert.ok(isClientBootstrapV1(bootstrap), 'bridge.js bootstrap must validate as ClientBootstrapV1');
  for (const key of vectors.bootstrapV1.requiredKeys) {
    assert.ok(key in bootstrap, `bootstrap must expose ${key}`);
  }
  for (const capability of vectors.bootstrapV1.capabilities) {
    assert.ok(capability in bootstrap.capabilities, `bootstrap capabilities must expose ${capability}`);
  }
});

test('bootstrap guard accepts every declared platform and rejects malformed payloads', () => {
  for (const platform of CLIENT_BRIDGE_PLATFORMS) {
    const candidate = {
      protocolVersion: CLIENT_BRIDGE_PROTOCOL_VERSION,
      platform,
      mode: 'remote-ui-only',
      capabilities: {
        remoteUiOnly: true,
        canHostLocalDaemon: false,
        supportsNativeNotifications: false,
        supportsClipboardImages: true,
        supportsEndpointSwitcher: true,
        supportsExternalLinks: true,
        supportsGlobalFloatingWindow: false,
        supportsInboundShare: false,
      },
      preferences: { autoFloatOnExit: true },
      activeEndpoint: 'http://127.0.0.1:10086',
      endpoints: ['http://127.0.0.1:10086'],
    };
    assert.ok(isClientBootstrapV1(candidate), `platform ${platform} must validate`);
  }
  assert.equal(isClientBootstrapV1(null), false);
  assert.equal(isClientBootstrapV1({ protocolVersion: 2, platform: 'web' }), false);
  assert.equal(
    isClientBootstrapV1({
      protocolVersion: 1,
      platform: 'windows-phone',
      mode: 'x',
      capabilities: {},
      preferences: {},
      activeEndpoint: '',
      endpoints: [],
    }),
    false,
  );
});