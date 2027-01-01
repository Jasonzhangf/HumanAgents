import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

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
  const ui = await import('../../clients/shared-bridge/bridge.js');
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

test('Harmony 0.1.5+ routes external links via native openExternal when supportsExternalLinks is enabled', () => {
  const sent = [];
  globalThis.window = {
    __HA_CLIENT_BOOTSTRAP__: {
      platform: 'harmony',
      mode: 'remote-ui-only',
      capabilities: {
        remoteUiOnly: true,
        supportsExternalLinks: true,
      },
    },
    HumanAgentHarmony: { postCommand: (payload) => sent.push(payload) },
  };
  try {
    assert.equal(bridge.openExternalUrlInSystem('https://example.com/report.html'), true);
    assert.deepEqual(sent, ['{"action":"openExternal","url":"https://example.com/report.html"}']);
  } finally {
    delete globalThis.window;
  }
});

test('Legacy Harmony without supportsExternalLinks falls back without calling openExternal', () => {
  const sent = [];
  let openedUrl = null;
  globalThis.window = {
    __HA_CLIENT_BOOTSTRAP__: {
      platform: 'harmony',
      mode: 'remote-ui-only',
      capabilities: {
        remoteUiOnly: true,
        supportsEndpointSwitcher: true,
      },
    },
    HumanAgentHarmony: { postCommand: (payload) => sent.push(payload) },
    open: (url) => {
      openedUrl = url;
      return {};
    },
  };
  try {
    assert.equal(bridge.openExternalUrlInSystem('https://example.com/report.html'), true);
    assert.deepEqual(sent, []);
    assert.equal(openedUrl, 'https://example.com/report.html');
  } finally {
    delete globalThis.window;
  }
});

test('Global floating window and inbound share bridge commands gate on bootstrap capabilities', () => {
  const sent = [];
  globalThis.window = {
    __HA_CLIENT_BOOTSTRAP__: {
      platform: 'harmony',
      mode: 'remote-ui-only',
      capabilities: {
        remoteUiOnly: true,
        supportsGlobalFloatingWindow: true,
        supportsInboundShare: true,
      },
    },
    HumanAgentHarmony: {
      postCommand: (payload) => {
        sent.push(payload);
        const parsed = JSON.parse(payload);
        if (parsed.action === 'takeInboundItem') {
          return JSON.stringify({
            ok: true,
            item: { kind: 'text', text: 'shared hello', source: 'system_share' },
          });
        }
        return '{"ok":true}';
      },
    },
  };
  try {
    assert.equal(bridge.syncNativeCeoFloatingState({ stateId: 'running', badgeCount: 2 }), true);
    assert.equal(bridge.toggleNativeGlobalFloatingWindow(true), true);
    assert.deepEqual(bridge.takeNativeInboundItem(), { kind: 'text', text: 'shared hello', source: 'system_share' });
    assert.equal(sent.length, 3);
    assert.deepEqual(JSON.parse(sent[0]), { action: 'syncCeoFloatingState', stateId: 'running', badgeCount: 2 });
    assert.deepEqual(JSON.parse(sent[1]), { action: 'toggleGlobalFloatingWindow', enabled: true });
    assert.deepEqual(JSON.parse(sent[2]), { action: 'takeInboundItem' });
  } finally {
    delete globalThis.window;
  }
});

test('Legacy client without floating or inbound capabilities safely no-ops', () => {
  const sent = [];
  globalThis.window = {
    __HA_CLIENT_BOOTSTRAP__: {
      platform: 'harmony',
      mode: 'remote-ui-only',
      capabilities: { remoteUiOnly: true, supportsEndpointSwitcher: true },
    },
    HumanAgentHarmony: { postCommand: (payload) => sent.push(payload) },
  };
  try {
    assert.equal(bridge.syncNativeCeoFloatingState({ stateId: 'problem', badgeCount: 1 }), false);
    assert.equal(bridge.toggleNativeGlobalFloatingWindow(true), false);
    assert.equal(bridge.takeNativeInboundItem(), null);
    assert.deepEqual(sent, []);
  } finally {
    delete globalThis.window;
  }
});

test('Throwing Harmony floating bridge commands return false without breaking UI render', () => {
  globalThis.window = {
    __HA_CLIENT_BOOTSTRAP__: {
      platform: 'harmony',
      mode: 'remote-ui-only',
      capabilities: {
        remoteUiOnly: true,
        supportsGlobalFloatingWindow: true,
      },
    },
    HumanAgentHarmony: {
      postCommand: () => {
        throw new Error('BuilderNode update failed');
      },
    },
  };
  try {
    assert.equal(bridge.syncNativeCeoFloatingState({ stateId: 'running', badgeCount: 1 }), false);
    assert.equal(bridge.toggleNativeGlobalFloatingWindow(true), false);
  } finally {
    delete globalThis.window;
  }
});

test('Harmony Index.ets mounts WithTheme overlay only when picker, error, or loading is active', () => {
  const indexPath = new URL('../../clients/harmony/entry/src/main/ets/pages/Index.ets', import.meta.url);
  const src = fs.readFileSync(indexPath, 'utf8');
  assert.match(
    src,
    /if\s*\(\s*this\.pickerVisible\s*\|\|\s*Boolean\(this\.pageError\)\s*\|\|\s*this\.loading\s*\)\s*\{\s*WithTheme/,
    'WithTheme must be conditionally mounted so no full-screen overlay intercepts WebView touches when idle',
  );
  assert.doesNotMatch(
    src,
    /\.hitTestBehavior\(HitTestMode\.Transparent\)/,
    'Idle root overlay must not rely on a full-screen HitTestMode.Transparent wrapper over WebView',
  );
  assert.match(
    src,
    /@State private pickerVisible:\s*boolean\s*=\s*false;/,
    'Harmony Index.ets must not pop up the endpoint picker by default on launch',
  );
  const backPressMatch = src.match(/onBackPress\(\):\s*boolean\s*\{[\s\S]*?\n  \}/);
  assert.ok(backPressMatch, 'onBackPress method must exist in Index.ets');
  assert.doesNotMatch(
    backPressMatch[0],
    /this\.openPicker\(/,
    'onBackPress must not pop up the endpoint picker when exiting the app',
  );
});

test('Harmony autoCheckUiOta preference, bridge command, and Index.ets gating work cleanly', () => {
  const sent = [];
  globalThis.window = {
    __HA_CLIENT_BOOTSTRAP__: {
      platform: 'harmony',
      mode: 'remote-ui-only',
      capabilities: {
        remoteUiOnly: true,
        supportsUiBundleOta: true,
      },
      preferences: {
        autoCheckUiOta: false,
      },
    },
    HumanAgentHarmony: {
      postCommand: (payload) => {
        sent.push(payload);
        return '{"ok":true}';
      },
    },
  };
  try {
    assert.equal(bridge.getClientBootstrap().preferences.autoCheckUiOta, false);
    assert.equal(bridge.setNativeAutoCheckUiOta(false), true);
    assert.deepEqual(JSON.parse(sent[0]), { action: 'setAutoCheckUiOta', enabled: false });
  } finally {
    delete globalThis.window;
  }

  const indexSrc = fs.readFileSync(
    new URL('../../clients/harmony/entry/src/main/ets/pages/Index.ets', import.meta.url),
    'utf8',
  );
  assert.match(indexSrc, /loadAutoCheckUiOta\(/);
  assert.match(indexSrc, /maybeRunAutoUiOtaCheck\(/);
  assert.match(indexSrc, /applyAutoCheckUiOta\(/);
  assert.match(indexSrc, /autoCheckUiOta/);
});

test('Harmony autoFloatOnExit preference and bridge command gate on capabilities', () => {
  const sent = [];
  globalThis.window = {
    __HA_CLIENT_BOOTSTRAP__: {
      platform: 'harmony',
      mode: 'remote-ui-only',
      capabilities: {
        remoteUiOnly: true,
        supportsGlobalFloatingWindow: true,
      },
      preferences: {
        autoFloatOnExit: false,
      },
    },
    HumanAgentHarmony: {
      postCommand: (payload) => {
        sent.push(payload);
        return '{"ok":true}';
      },
    },
  };
  try {
    assert.equal(bridge.getClientBootstrap().preferences.autoFloatOnExit, false);
    assert.equal(bridge.setNativeAutoFloatOnExit(false), true);
    assert.deepEqual(JSON.parse(sent[0]), { action: 'setAutoFloatOnExit', enabled: false });
  } finally {
    delete globalThis.window;
  }

  globalThis.window = {
    __HA_CLIENT_BOOTSTRAP__: {
      platform: 'harmony',
      mode: 'remote-ui-only',
      capabilities: { remoteUiOnly: true },
    },
    HumanAgentHarmony: {
      postCommand: (payload) => sent.push(payload),
    },
  };
  try {
    assert.equal(bridge.getClientBootstrap().preferences.autoFloatOnExit, true);
    assert.equal(bridge.setNativeAutoFloatOnExit(true), false);
    assert.equal(sent.length, 1);
  } finally {
    delete globalThis.window;
  }
});

test('Harmony global-float.ets uses official floatingBall API (never PiPWindow) and opens CEO quick chat drawer', () => {
  const floatPath = new URL('../../clients/harmony/entry/src/main/ets/client/global-float.ets', import.meta.url);
  const src = fs.readFileSync(floatPath, 'utf8');
  assert.doesNotMatch(src, /PiPWindow|VIDEO_LIVE|startPiP/, 'Must not fall back to oversized PiP video preview window');
  assert.match(src, /floatingBall\.create/);
  assert.match(src, /startFloatingBall/);
  assert.match(src, /restoreMainWindow/);
  assert.match(src, /onOpenQuickCeo/);
  assert.match(src, /USE_FLOAT_BALL/);
  assert.match(src, /code === 201/);

  const indexPath = new URL('../../clients/harmony/entry/src/main/ets/pages/Index.ets', import.meta.url);
  const indexSrc = fs.readFileSync(indexPath, 'utf8');
  assert.doesNotMatch(indexSrc, /ha_pip_anchor|XComponent\(/);
  assert.match(indexSrc, /__HA_OPEN_CEO_DRAWER__/);

  const fabPath = new URL('../../docs/ui/components/ceo-floating-ball.js', import.meta.url);
  assert.equal(fs.existsSync(fabPath), false, 'legacy V1 floating-ball JS component must remain ablated');
});

test('Harmony Index.ets enforces CacheMode.Online so ArkWeb never serves stale UI bundles across OTA upgrades', () => {
  const indexPath = new URL('../../clients/harmony/entry/src/main/ets/pages/Index.ets', import.meta.url);
  const src = fs.readFileSync(indexPath, 'utf8');
  assert.match(
    src,
    /\.cacheMode\(CacheMode\.Online\)/,
    'ArkWeb must use CacheMode.Online so daemon OTA upgrades reload fresh UI bundles',
  );
});

test('Harmony shell bundles OfflineUI under virtual local origin with NetworkBridge, lifecycle hooks, and Relay persistence', () => {
  const indexSrc = fs.readFileSync(new URL('../../clients/harmony/entry/src/main/ets/pages/Index.ets', import.meta.url), 'utf8');
  assert.match(indexSrc, /http:\/\/humanagent\.localhost\//);
  assert.match(indexSrc, /\.onInterceptRequest\(/);
  assert.match(indexSrc, /connection\.createNetConnection\(\)/);
  assert.match(indexSrc, /notifyForegroundResume/);
  assert.match(indexSrc, /notifyNetworkChange/);
  assert.match(indexSrc, /controller\.onActive\(\)/);

  const moduleSrc = fs.readFileSync(new URL('../../clients/harmony/entry/src/main/module.json5', import.meta.url), 'utf8');
  assert.match(moduleSrc, /ohos\.permission\.GET_NETWORK_INFO/);
  assert.match(moduleSrc, /ohos\.permission\.KEEP_BACKGROUND_RUNNING/);
  assert.match(moduleSrc, /multiDeviceConnection/);

  const bridgeSrc = fs.readFileSync(new URL('../../clients/harmony/entry/src/main/ets/client/bridge.ts', import.meta.url), 'utf8');
  assert.match(bridgeSrc, /case 'saveRelayConfig'/);
  assert.match(bridgeSrc, /case 'clearRelayConfig'/);
  assert.match(bridgeSrc, /case 'checkUiBundleUpdate'/);
  assert.match(bridgeSrc, /case 'uiOtaBegin'/);
  assert.match(bridgeSrc, /case 'uiOtaChunk'/);
  assert.match(bridgeSrc, /case 'uiOtaCommit'/);
});

test('Harmony Index.ets recovers cleanly from render exits with visible error text and OTA rollback', () => {
  const indexSrc = fs.readFileSync(
    new URL('../../clients/harmony/entry/src/main/ets/pages/Index.ets', import.meta.url),
    'utf8',
  );
  assert.match(
    indexSrc,
    /Text\(this\.pageError\)[\s\S]{0,160}\.fontColor\('#f5f5f7'\)/,
    'Error text on dark start_window_background must set an explicit light fontColor',
  );
  assert.match(
    indexSrc,
    /\.onRenderExited\(\(\) => \{[\s\S]{0,200}session\.pageLoaded = false;[\s\S]{0,120}session\.renderExited = true;/,
    'onRenderExited must clear stale pageLoaded and mark renderExited',
  );
  assert.match(indexSrc, /evaluateWebViewRecovery/);
  assert.match(indexSrc, /recreateActiveSession/);
  const retryMatch = indexSrc.match(/private retry\(\):\s*void\s*\{[\s\S]*?\n  \}/);
  assert.ok(retryMatch, 'retry() method must exist in Index.ets');
  assert.doesNotMatch(
    retryMatch[0],
    /if\s*\(\s*!session\.pageLoaded\s*\)/,
    'retry() must not skip reload/recreate because of stale pageLoaded state',
  );
  const otaSrc = fs.readFileSync(
    new URL('../../clients/harmony/entry/src/main/ets/client/ui-ota-updater.ts', import.meta.url),
    'utf8',
  );
  assert.match(otaSrc, /rollbackToLkgOrRawfile\(/);
});

test('Harmony UI-bundle OTA updater supports Range resume, atomic swap, LKG fallback, and Relay chunk transfer', () => {
  const updaterSrc = fs.readFileSync(new URL('../../clients/harmony/entry/src/main/ets/client/ui-ota-updater.ts', import.meta.url), 'utf8');
  assert.match(updaterSrc, /headers\['Range'\] = `bytes=\$\{existingBytes\}-`/);
  assert.match(updaterSrc, /\.part/);
  assert.match(updaterSrc, /responseCode === 206/);
  assert.match(updaterSrc, /previousDir/);
  assert.match(updaterSrc, /nativeHapOtaSupported: false/);
  assert.match(updaterSrc, /beginRelayBundle\(/);
  assert.match(updaterSrc, /appendRelayChunk\(/);
  assert.match(updaterSrc, /commitRelayBundle\(/);
  assert.match(updaterSrc, /base-bundled-build\.txt/);
  assert.match(updaterSrc, /Bundled UI buildId changed; cleared stale OTA cache/);

  const indexSrc = fs.readFileSync(new URL('../../clients/harmony/entry/src/main/ets/pages/Index.ets', import.meta.url), 'utf8');
  assert.match(indexSrc, /this\.uiOtaUpdater\?\.resolveActiveOtaFile\(relPath\)/);
  assert.match(indexSrc, /this\.runUiBundleOtaCheck\(true\)/);
  assert.match(indexSrc, /检查界面更新/);
  assert.match(indexSrc, /openMachineSwitcherInWeb\(/);
  assert.doesNotMatch(indexSrc, /ZTerm 公网中继登录 \/ 选节点/);

  const bootSrc = fs.readFileSync(new URL('../../clients/harmony/entry/src/main/ets/client/bootstrap.ts', import.meta.url), 'utf8');
  assert.match(bootSrc, /supportsUiBundleOta:\s*true/);
  assert.match(bootSrc, /nativeHapOtaSupported:\s*false/);
});

test('Harmony Index.ets restores main-frame error handlers, boot watchdog, and avoids UTF-8 encoding on binary WASM', () => {
  const indexSrc = fs.readFileSync(new URL('../../clients/harmony/entry/src/main/ets/pages/Index.ets', import.meta.url), 'utf8');
  assert.match(indexSrc, /\.onErrorReceive\(/);
  assert.match(indexSrc, /\.onHttpErrorReceive\(/);
  assert.match(indexSrc, /scheduleBootWatchdog\(/);
  assert.match(indexSrc, /if \(isTextAsset\) \{\s*response\.setResponseEncoding\('utf-8'\);/);
  assert.match(indexSrc, /runHarmonyRelayUiOta/);
});

test('Harmony anti-flash and no-surprise-refresh contracts stay enforced across ArkTS, bridge, and web shell', () => {
  const indexSrc = fs.readFileSync(
    new URL('../../clients/harmony/entry/src/main/ets/pages/Index.ets', import.meta.url),
    'utf8',
  );
  assert.match(indexSrc, /decideOtaPostPromoteAction\(/);
  assert.match(indexSrc, /decidePageBeginLoadingOverlay\(/);
  assert.match(indexSrc, /decideNetworkNotifyAction\(/);
  assert.match(indexSrc, /applyPendingUiOta/);
  assert.match(indexSrc, /__HA_ON_HARMONY_OTA_READY__/);

  const onPageEndMatch = indexSrc.match(/\.onPageEnd\(\(\) => \{[\s\S]*?\n      \}\)/);
  assert.ok(onPageEndMatch, 'onPageEnd handler must exist in Index.ets');
  assert.doesNotMatch(
    onPageEndMatch[0],
    /maybeRunAutoUiOtaCheck\(/,
    'onPageEnd must not trigger duplicate auto OTA check alongside aboutToAppear launch delay',
  );

  const colorJson = fs.readFileSync(
    new URL('../../clients/harmony/entry/src/main/resources/base/element/color.json', import.meta.url),
    'utf8',
  );
  assert.match(colorJson, /#0d0f11/i);

  const abilitySrc = fs.readFileSync(
    new URL('../../clients/harmony/entry/src/main/ets/entryability/EntryAbility.ets', import.meta.url),
    'utf8',
  );
  assert.match(abilitySrc, /THEME_BACKGROUND = '#0d0f11'/i);

  const bridgeTs = fs.readFileSync(
    new URL('../../clients/harmony/entry/src/main/ets/client/bridge.ts', import.meta.url),
    'utf8',
  );
  assert.match(bridgeTs, /case 'applyPendingUiOta'/);

  const htmlSrc = fs.readFileSync(
    new URL('../../docs/ui/v2/index.html', import.meta.url),
    'utf8',
  );
  const wsOnOpenMatch = htmlSrc.match(/ws\.onopen = \(\) => \{[\s\S]*?\/\/ Resumable GET replay/);
  assert.ok(wsOnOpenMatch, 'ZTermRelayClient ws.onopen block must exist');
  assert.doesNotMatch(
    wsOnOpenMatch[0],
    /runHarmonyRelayUiOta\(/,
    'ws.onopen must not auto-run Relay UI OTA independently of native Index.ets coordinator',
  );
  assert.match(
    htmlSrc,
    /document\.querySelector\('\[data-harmony-ota-status="1"\],\s*\[data-ui-act="harmony-rollback-ota"\]'\)/,
    'syncHarmonyPreferenceBadges must gate synchronous getUiOtaStatus bridge calls on DOM presence',
  );
  assert.match(htmlSrc, /window\.__HA_ON_HARMONY_OTA_READY__/);
  assert.match(htmlSrc, /action:\s*'applyPendingUiOta'/);
});
