import assert from 'node:assert/strict';
import test from 'node:test';
import vm from 'node:vm';
import { bootstrapScript, bootstrapScriptForOrigin } from '../entry/src/main/ets/client/bootstrap.ts';
import { EndpointPickerBridge, pickerProxyPermission } from '../entry/src/main/ets/client/bridge.ts';
import {
  DEFAULT_PRESET_ENDPOINTS,
  extractCandidateEndpointsFromMeta,
  mergeCandidateEndpoints,
  normalizeEndpoint,
  shouldOpenEndpointPickerOnBoot,
} from '../entry/src/main/ets/client/endpoint.ts';
import {
  CEO_FLOATING_VISUAL_TABLE,
  CEO_PIP_WINDOW_SPEC,
  parseCeoFloatingSnapshot,
  parseCeoSnapshotFromDaemonResponse,
  resolveCeoFloatingVisual,
} from '../entry/src/main/ets/client/floating-state.ts';
import {
  InboundItemQueue,
  classifyInboundUtdAndName,
  extractFileNameFromUri,
} from '../entry/src/main/ets/client/inbound-share.ts';

test('node address input follows the shared client samples', () => {
  assert.equal(normalizeEndpoint('  100.64.1.5/ '), 'http://100.64.1.5:10086');
  assert.equal(normalizeEndpoint('192.168.1.8:10087/'), 'http://192.168.1.8:10087');
  assert.equal(normalizeEndpoint('https://ha.example.com/'), 'https://ha.example.com');
  assert.throws(() => normalizeEndpoint('  '), /请输入节点地址/);
  assert.throws(() => normalizeEndpoint('ftp://bad'), /仅支持 HTTP 或 HTTPS/);
});

test('document start publishes the active and saved addresses only on the selected origin', () => {
  const first = 'http://192.0.2.10:10086';
  const next = 'https://ha.example.com:10443';
  const firstWindow = {};
  vm.runInNewContext(bootstrapScript(first), { window: firstWindow });
  assert.equal(firstWindow.__HA_CLIENT_BOOTSTRAP__.activeEndpoint, first);

  const script = bootstrapScriptForOrigin(next + '/ui', next, [next + '/ui', first]);
  for (const origin of [first, 'https://ha.example.com', 'https://ha.example.com.evil.example:10443']) {
    const window = { location: { origin } };
    vm.runInNewContext(script, { window });
    assert.equal(window.__HA_CLIENT_BOOTSTRAP__, undefined);
  }
  const window = { location: { origin: next } };
  vm.runInNewContext(script, { window });
  assert.deepEqual(JSON.parse(JSON.stringify(window.__HA_CLIENT_BOOTSTRAP__)), {
    protocolVersion: 1,
    platform: 'harmony',
    mode: 'remote-ui-only',
    offlineOrigin: false,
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
      nativeHapOtaSupported: false,
    },
    preferences: {
      autoFloatOnExit: true,
      autoCheckUiOta: true,
    },
    ztermRelay: null,
    activeEndpoint: next + '/ui',
    endpoints: [
      { id: next + '/ui', label: next + '/ui', baseUrl: next + '/ui', isDefault: true },
      { id: first, label: first, baseUrl: first, isDefault: false },
    ],
  });
  const disabledWindow = { location: { origin: next } };
  vm.runInNewContext(
    bootstrapScriptForOrigin(next + '/ui', next, [next + '/ui', first], { autoFloatOnExit: false, autoCheckUiOta: false }),
    { window: disabledWindow },
  );
  assert.equal(disabledWindow.__HA_CLIENT_BOOTSTRAP__.preferences.autoFloatOnExit, false);
  assert.equal(disabledWindow.__HA_CLIENT_BOOTSTRAP__.preferences.autoCheckUiOta, false);
  assert.deepEqual(JSON.parse(pickerProxyPermission('http', '192.0.2.10', '10086')), {
    javascriptProxyPermission: {
      urlPermissionList: [{ scheme: 'http', host: '192.0.2.10', port: '10086', path: '/*' }],
    },
  });
});

for (const scheme of ['http', 'https']) {
  test(`the picker proxy keeps the default ${scheme} port empty`, () => {
    assert.deepEqual(JSON.parse(pickerProxyPermission(scheme, '192.0.2.10', '')), {
      javascriptProxyPermission: {
        urlPermissionList: [{ scheme, host: '192.0.2.10', port: '', path: '/*' }],
      },
    });
  });
}

test('the native proxy handles picker, openExternal, and switchEndpoint while rejecting unsupported input', () => {
  let opened = 0;
  const externalUrls = [];
  const switchedEndpoints = [];
  const bridge = new EndpointPickerBridge(
    () => { opened += 1; },
    (targetUrl) => { externalUrls.push(targetUrl); },
    (baseUrl) => { switchedEndpoints.push(normalizeEndpoint(baseUrl)); },
  );
  assert.equal(bridge.postCommand('{"action":"openEndpointPicker"}'), '{"ok":true}');
  assert.equal(bridge.postCommand('{"action":"openExternal","url":" https://example.com/report.html "}'), '{"ok":true}');
  assert.equal(bridge.postCommand('{"action":"openExternal","url":"http://192.168.1.10:10086/api/query/fs/raw?path=a.pdf"}'), '{"ok":true}');
  assert.equal(bridge.postCommand('{"action":"switchEndpoint","baseUrl":"100.64.1.8"}'), '{"ok":true}');
  assert.throws(() => bridge.postCommand('{"action":"openExternal","url":"javascript:alert(1)"}'), /仅支持 HTTP 或 HTTPS/);
  assert.throws(() => bridge.postCommand('{"action":"openExternal","url":"file:///etc/passwd"}'), /仅支持 HTTP 或 HTTPS/);
  assert.throws(() => bridge.postCommand('{"action":"openExternal","url":"   "}'), /仅支持 HTTP 或 HTTPS/);
  assert.throws(() => bridge.postCommand('{"action":"checkUpdate"}'), /不支持/);
  assert.throws(() => bridge.postCommand('null'), /不支持/);
  assert.throws(() => bridge.postCommand('{'), SyntaxError);
  assert.throws(() => bridge.postCommand({ action: 'openEndpointPicker' }), /JSON 字符串/);
  assert.equal(opened, 1);
  assert.deepEqual(externalUrls, [
    'https://example.com/report.html',
    'http://192.168.1.10:10086/api/query/fs/raw?path=a.pdf',
  ]);
  assert.deepEqual(switchedEndpoints, ['http://100.64.1.8:10086']);

  const pickerOnlyBridge = new EndpointPickerBridge(() => { opened += 1; });
  assert.equal(pickerOnlyBridge.postCommand('{"action":"openEndpointPicker"}'), '{"ok":true}');
  assert.throws(() => pickerOnlyBridge.postCommand('{"action":"openExternal","url":"https://example.com"}'), /不支持/);
  assert.throws(() => pickerOnlyBridge.postCommand('{"action":"switchEndpoint","baseUrl":"127.0.0.1"}'), /不支持/);
  assert.equal(pickerOnlyBridge.postCommand('{"action":"takeInboundItem"}'), '{"ok":true,"item":null}');
});

test('global floating state table and daemon snapshot parser prioritize problem > running > result > idle', () => {
  assert.deepEqual(CEO_FLOATING_VISUAL_TABLE.map((r) => r.id), ['problem', 'running', 'result', 'idle']);
  assert.equal(resolveCeoFloatingVisual('problem').accentHex, '#ef4444');
  assert.equal(resolveCeoFloatingVisual('running').motion, 'breathe-slow');
  assert.equal(resolveCeoFloatingVisual('unknown').id, 'idle');
  assert.equal(CEO_PIP_WINDOW_SPEC.contentWidth, CEO_PIP_WINDOW_SPEC.contentHeight);
  assert.ok(CEO_PIP_WINDOW_SPEC.contentWidth <= 120);
  assert.equal(CEO_PIP_WINDOW_SPEC.defaultWindowSizeType, 1);
  assert.ok(CEO_PIP_WINDOW_SPEC.orbOpacity < 1 && CEO_PIP_WINDOW_SPEC.orbOpacity > 0.5);
  assert.equal(CEO_PIP_WINDOW_SPEC.edgeSnapEnabled, true);
  for (const row of CEO_FLOATING_VISUAL_TABLE) {
    assert.ok(row.shortLabel.length >= 2 && row.shortLabel.length <= 2);
    assert.match(row.orbBgRgba, /^rgba\(/);
    assert.match(row.textTintHex, /^#[0-9a-f]{6}$/i);
  }

  const parsed = parseCeoFloatingSnapshot({ stateId: 'running', badgeCount: 3, headline: '处理中', endpoint: 'http://127.0.0.1:10086' });
  assert.equal(parsed.stateId, 'running');
  assert.equal(parsed.badgeCount, 3);
  assert.equal(parsed.headline, '处理中');

  const daemonJson = JSON.stringify({
    tasks: [
      { taskId: 't-ok', projectId: 'global', agentKey: 'global:ceo', status: 'succeeded', updatedAt: '2026-12-18T10:00:00Z', title: '完成巡检' },
      { taskId: 't-run', projectId: 'global', agentKey: 'global:implicit', status: 'running', updatedAt: '2026-12-18T10:01:00Z', title: '并行收集' },
      { taskId: 't-wait', projectId: 'global', agentKey: 'global:ceo', status: 'waiting', pendingApproval: { requiresHuman: true }, updatedAt: '2026-12-18T10:02:00Z', title: '确认方案' },
    ],
  });
  const problemSnap = parseCeoSnapshotFromDaemonResponse(daemonJson, 'http://127.0.0.1:10086', 0);
  assert.equal(problemSnap.stateId, 'problem');
  assert.equal(problemSnap.badgeCount, 1);
  assert.equal(problemSnap.headline, '确认方案');

  const synced = [];
  const toggles = [];
  const autoFloatPrefs = [];
  const q = new InboundItemQueue(2);
  q.enqueue({ id: '1', source: 'superhub', kind: 'text', name: 'a', mimeType: 'text/plain', sizeBytes: 1, text: 'hi' });
  const extendedBridge = new EndpointPickerBridge(
    () => {},
    undefined,
    undefined,
    (payload) => { synced.push(payload); },
    (enabled) => { toggles.push(enabled); },
    () => q.takeNext(),
    (enabled) => { autoFloatPrefs.push(enabled); },
  );
  assert.equal(extendedBridge.postCommand('{"action":"syncCeoFloatingState","stateId":"result","badgeCount":1}'), '{"ok":true}');
  assert.equal(extendedBridge.postCommand('{"action":"toggleGlobalFloatingWindow","enabled":true}'), '{"ok":true}');
  assert.equal(extendedBridge.postCommand('{"action":"setAutoFloatOnExit","enabled":false}'), '{"ok":true}');
  assert.equal(JSON.parse(extendedBridge.postCommand('{"action":"takeInboundItem"}')).item.text, 'hi');
  assert.equal(JSON.parse(extendedBridge.postCommand('{"action":"takeInboundItem"}')).item, null);
  assert.equal(synced.length, 1);
  assert.deepEqual(toggles, [true]);
  assert.deepEqual(autoFloatPrefs, [false]);
});

test('preset endpoint merging, meta discovery, and boot picker policy work cleanly', () => {
  assert.ok(DEFAULT_PRESET_ENDPOINTS.length >= 2);
  const merged = mergeCandidateEndpoints(
    ['192.168.0.3:10086/', 'ftp://invalid', '  ', 'http://10.0.0.5:10086'],
    DEFAULT_PRESET_ENDPOINTS,
  );
  assert.deepEqual(merged, [
    'http://192.168.0.3:10086',
    'http://10.0.0.5:10086',
    'http://100.66.1.82:10086',
  ]);
  const discovered = extractCandidateEndpointsFromMeta(JSON.stringify({
    ok: true,
    advertiseUrl: 'http://100.66.1.82:10086/',
    candidateEndpoints: ['192.168.0.3', 'http://192.168.64.1:10086', 'ftp://bad'],
  }));
  assert.deepEqual(discovered, [
    'http://100.66.1.82:10086',
    'http://192.168.0.3:10086',
    'http://192.168.64.1:10086',
  ]);
  assert.deepEqual(extractCandidateEndpointsFromMeta('{"ok":false,"candidateEndpoints":["10.0.0.1"]}'), []);
  assert.deepEqual(extractCandidateEndpointsFromMeta('{bad json'), []);
  assert.equal(shouldOpenEndpointPickerOnBoot('http://100.66.1.82:10086'), false);
  assert.equal(shouldOpenEndpointPickerOnBoot(null), true);
});

test('inbound share classifier, URI name decoder, and bounded FIFO queue work accurately', () => {
  assert.deepEqual(classifyInboundUtdAndName('general.heic', 'IMG_1024.HEIC'), {
    kind: 'image',
    mimeType: 'image/heic',
    needsImageTranscode: true,
  });
  assert.deepEqual(classifyInboundUtdAndName('general.image', 'photo.png'), {
    kind: 'image',
    mimeType: 'image/png',
    needsImageTranscode: false,
  });
  assert.deepEqual(classifyInboundUtdAndName('general.file', 'spec.pdf'), {
    kind: 'file',
    mimeType: 'application/pdf',
    needsImageTranscode: false,
  });
  assert.deepEqual(classifyInboundUtdAndName('general.plain-text', ''), {
    kind: 'text',
    mimeType: 'text/plain',
    needsImageTranscode: false,
  });
  assert.equal(extractFileNameFromUri('file://docs/storage/Users/currentUser/%E6%96%B9%E6%A1%88%20v1.pdf?foo=bar'), '方案 v1.pdf');

  const q = new InboundItemQueue(2);
  q.enqueue({ id: '1', source: 'superhub', kind: 'text', name: '1', mimeType: 'text/plain', sizeBytes: 1, text: 'one' });
  q.enqueue({ id: '2', source: 'system_share', kind: 'text', name: '2', mimeType: 'text/plain', sizeBytes: 1, text: 'two' });
  q.enqueue({ id: '3', source: 'system_share', kind: 'text', name: '3', mimeType: 'text/plain', sizeBytes: 1, text: 'three' });
  assert.equal(q.size(), 2);
  assert.equal(q.takeNext().id, '2');
  assert.equal(q.takeNext().id, '3');
  assert.equal(q.takeNext(), null);
});
