import test from 'node:test';
import assert from 'node:assert/strict';

const bridgeUrl = new URL('../../clients/shared-bridge/bridge.js', import.meta.url);
const bridge = await import(bridgeUrl);

test('Harmony bridge sends the supported picker command as one JSON string', () => {
  const sent = [];
  globalThis.window = {
    __HA_CLIENT_BOOTSTRAP__: {
      platform: 'harmony',
      mode: 'remote-ui-only',
      capabilities: {
        remoteUiOnly: true,
        canHostLocalDaemon: false,
        supportsNativeNotifications: false,
        supportsClipboardImages: false,
        supportsEndpointSwitcher: true,
      },
    },
    HumanAgentHarmony: { postCommand: (payload) => sent.push(payload) },
  };
  try {
    assert.equal(bridge.getClientBootstrap().platform, 'harmony');
    assert.equal(bridge.isRemoteUiClient(), true);
    assert.equal(bridge.openNativeEndpointPicker(), true);
    assert.throws(() => bridge.postBridgeCommand({ action: 'checkUpdate' }), /Unsupported Harmony bridge command/);
    assert.deepEqual(sent, ['{"action":"openEndpointPicker"}']);
  } finally {
    delete globalThis.window;
  }
});

test('Android direct methods work through the same bridge shipped with the UI', async () => {
  const ui = await import('../../docs/ui/api/bridge.js');
  assert.equal(ui.postBridgeCommand, bridge.postBridgeCommand);
  const sent = [];
  globalThis.window = { HumanAgentAndroid: {
    openEndpointPicker() { sent.push('picker'); },
    checkUpdate() { sent.push('update'); },
  } };
  try {
    assert.equal(bridge.openNativeEndpointPicker(), true);
    assert.equal(bridge.postBridgeCommand({ action: 'checkUpdate' }), true);
    assert.deepEqual(sent, ['picker', 'update']);
  } finally {
    delete globalThis.window;
  }
});

test('Harmony without native bridge does not report picker command success', () => {
  globalThis.window = { __HA_CLIENT_BOOTSTRAP__: { platform: 'harmony' } };
  try {
    assert.equal(bridge.openNativeEndpointPicker(), false);
  } finally {
    delete globalThis.window;
  }
});
