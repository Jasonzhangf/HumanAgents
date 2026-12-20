import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import { CLIENT_BRIDGE_PROTOCOL_VERSION, getClientBootstrap } from '../../docs/ui/api/bridge.js';
import { normalizeEndpoint } from '../harmony/entry/src/main/ets/client/endpoint.ts';

const vectors = JSON.parse(fs.readFileSync(new URL('./contract-vectors.v1.json', import.meta.url), 'utf8'));

test('shared bridge protocol version matches shared vectors', () => {
  assert.equal(CLIENT_BRIDGE_PROTOCOL_VERSION, vectors.protocolVersion);
});

test('endpoint normalization matches shared vectors', () => {
  for (const row of vectors.endpointNormalization) {
    if (row.expected !== undefined) {
      assert.equal(normalizeEndpoint(row.input), row.expected, row.input);
    } else {
      assert.throws(() => normalizeEndpoint(row.input), row.expectedError === 'empty' ? /请输入节点地址/ : /仅支持 HTTP 或 HTTPS/);
    }
  }
});

test('web fallback bootstrap satisfies shared v1 contract', () => {
  const bootstrap = getClientBootstrap();
  for (const key of vectors.bootstrapV1.requiredKeys) assert.ok(key in bootstrap, key);
  for (const key of vectors.bootstrapV1.capabilities) assert.ok(key in bootstrap.capabilities, key);
  assert.equal(bootstrap.protocolVersion, vectors.protocolVersion);
  assert.ok(vectors.bootstrapV1.platforms.includes(bootstrap.platform));
});
