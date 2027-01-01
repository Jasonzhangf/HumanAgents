import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';
import { bootstrapScript } from '../entry/src/main/ets/client/bootstrap.ts';
import { EndpointPickerBridge } from '../entry/src/main/ets/client/bridge.ts';
import { normalizeEndpoint } from '../entry/src/main/ets/client/endpoint.ts';

const vectors = JSON.parse(
  fs.readFileSync(new URL('../../shared-bridge/contract-vectors.v1.json', import.meta.url), 'utf8'),
);

/** Command surface Harmony ArkWeb must dispatch (mirrors `HARMONY_SUPPORTED_ACTIONS` in bridge.js). */
const HARMONY_BRIDGE_ACTIONS = [
  ['openPicker', { action: 'openEndpointPicker' }],
  ['openExternal', { action: 'openExternal', url: 'https://ha.example.com/' }],
  ['switchEndpoint', { action: 'switchEndpoint', baseUrl: 'http://192.168.1.8:10086' }],
  ['syncCeoFloatingState', { action: 'syncCeoFloatingState', stateId: 's1' }],
  ['toggleGlobalFloatingWindow', { action: 'toggleGlobalFloatingWindow', enabled: true }],
  ['takeInboundItem', { action: 'takeInboundItem' }],
  ['setAutoFloatOnExit', { action: 'setAutoFloatOnExit', enabled: false }],
  ['setAutoCheckUiOta', { action: 'setAutoCheckUiOta', enabled: false }],
];

test('harmony endpoint normalization matches the shared contract vectors', () => {
  for (const row of vectors.endpointNormalization) {
    if (row.expected !== undefined) {
      assert.equal(normalizeEndpoint(row.input), row.expected, row.input);
    } else {
      assert.throws(
        () => normalizeEndpoint(row.input),
        row.expectedError === 'empty' ? /请输入节点地址/ : /仅支持 HTTP 或 HTTPS/,
        row.input,
      );
    }
  }
});

test('harmony bootstrap script satisfies the shared Protocol V1 contract', () => {
  const windowObject = {};
  vm.runInNewContext(bootstrapScript('http://127.0.0.1:10086'), { window: windowObject });
  const bootstrap = windowObject.__HA_CLIENT_BOOTSTRAP__;
  assert.equal(bootstrap.protocolVersion, vectors.protocolVersion);
  assert.equal(bootstrap.platform, 'harmony');
  assert.ok(vectors.bootstrapV1.platforms.includes(bootstrap.platform));
  for (const key of vectors.bootstrapV1.requiredKeys) {
    assert.ok(key in bootstrap, `harmony bootstrap must expose ${key}`);
  }
  for (const capability of vectors.bootstrapV1.capabilities) {
    assert.ok(capability in bootstrap.capabilities, `harmony capabilities must expose ${capability}`);
  }
});

test('harmony bridge dispatches every shared bridge command action', () => {
  const calls = [];
  const record = (name) => (...args) => {
    calls.push([name, ...args]);
    return null;
  };
  const bridge = new EndpointPickerBridge(
    record('openPicker'),
    record('openExternal'),
    record('switchEndpoint'),
    record('syncCeoFloatingState'),
    record('toggleGlobalFloatingWindow'),
    record('takeInboundItem'),
    record('setAutoFloatOnExit'),
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    record('setAutoCheckUiOta'),
  );
  for (const [name, command] of HARMONY_BRIDGE_ACTIONS) {
    assert.doesNotThrow(() => bridge.postCommand(JSON.stringify(command)), `${name} must be supported`);
    assert.ok(calls.some(([called]) => called === name), `${name} must reach its native handler`);
  }
  assert.throws(() => bridge.postCommand(JSON.stringify({ action: 'notARealAction' })), /不支持此原生命令/);
  assert.throws(() => bridge.postCommand(JSON.stringify({ action: 'openExternal', url: 'file:///etc/passwd' })), /仅支持 HTTP 或 HTTPS/);
});