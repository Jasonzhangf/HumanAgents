import assert from 'node:assert/strict';
import test from 'node:test';
import vm from 'node:vm';
import { bootstrapScript, bootstrapScriptForOrigin } from '../entry/src/main/ets/client/bootstrap.ts';
import { EndpointPickerBridge, pickerProxyPermission } from '../entry/src/main/ets/client/bridge.ts';
import { normalizeEndpoint } from '../entry/src/main/ets/client/endpoint.ts';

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
    capabilities: {
      remoteUiOnly: true,
      canHostLocalDaemon: false,
      supportsNativeNotifications: false,
      supportsClipboardImages: false,
      supportsEndpointSwitcher: true,
      supportsExternalLinks: true,
    },
    activeEndpoint: next + '/ui',
    endpoints: [
      { id: next + '/ui', label: next + '/ui', baseUrl: next + '/ui', isDefault: true },
      { id: first, label: first, baseUrl: first, isDefault: false },
    ],
  });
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
});
