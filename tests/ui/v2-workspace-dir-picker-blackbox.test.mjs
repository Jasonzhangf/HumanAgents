import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const WASM_PATH = path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm');

function callWasm(exportsObj, cmdObj) {
  const enc = new TextEncoder();
  const dec = new TextDecoder();
  const inputBytes = enc.encode(JSON.stringify(cmdObj));
  const ptr = exportsObj.ha_ui_alloc(inputBytes.length);
  try {
    new Uint8Array(exportsObj.memory.buffer, ptr, inputBytes.length).set(inputBytes);
    const outLen = exportsObj.ha_ui_dispatch(ptr, inputBytes.length);
    const outPtr = exportsObj.ha_ui_output_ptr();
    return JSON.parse(dec.decode(new Uint8Array(exportsObj.memory.buffer, outPtr, outLen)));
  } finally {
    exportsObj.ha_ui_dealloc(ptr, inputBytes.length);
  }
}

test('shipped V2 WASM replaces redundant workspace CRUD list with interactive directory picker', async () => {
  const wasmBytes = fs.readFileSync(WASM_PATH);
  assert.equal(wasmBytes.subarray(0, 4).toString('latin1'), '\u0000asm');
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;

  assert.equal(callWasm(ex, { cmd: 'boot', viewport_width_px: 1440, live_sync: true }).ok, true);
  callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'workspaces',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        globalProjects: [{ id: 'global', name: '全局总控', agents: [{ key: 'global:ceo', role: 'ceo', name: 'CEO' }] }],
        workspaces: [{
          id: 'ws-ha',
          name: 'humanagent',
          cwd: '/Volumes/extension/code/humanagent',
          projects: [{
            id: 'proj-ha',
            name: 'humanagent',
            cwd: '/Volumes/extension/code/humanagent',
            agents: [{ key: 'proj-ha:explicit', role: 'explicit', name: '交互 Agent' }],
          }],
        }],
      }),
    },
  });

  const openRes = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'open_panel', panel_tab: 'workspaces' },
    include_shell_html: true,
  });
  const effects = openRes.payload.httpEffects || [];
  assert.ok(
    effects.some((e) => e.tag === 'fs_dirs' && String(e.request?.url || '').includes('/api/query/fs/dirs?path=%2FVolumes%2Fextension%2Fcode')),
    'must emit fs_dirs query for parent directory of existing workspace',
  );
  assert.ok(!openRes.payload.shellHtml.includes('已注册工作空间管理'), 'must not render redundant workspace CRUD list');
  assert.ok(!openRes.payload.shellHtml.includes('input-ws-update-name-'), 'must not render inline workspace update rows');

  const hydrated = callWasm(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'fs_dirs',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        current: '/Volumes/extension/code',
        parent: '/Volumes/extension',
        basename: 'code',
        exists: true,
        dirs: [
          { name: 'humanagent', path: '/Volumes/extension/code/humanagent' },
          { name: 'codex', path: '/Volumes/extension/code/codex' },
        ],
      }),
    },
    include_shell_html: true,
  });
  const html = hydrated.payload.shellHtml;
  assert.ok(html.includes('ws-dir-list'), 'must render .ws-dir-list');
  assert.ok(html.includes('data-browse-dir="/Volumes/extension/code/codex"'), 'must render clickable browse row');
  assert.ok(html.includes('data-quick-add-ws="/Volumes/extension/code/codex"'), 'must render one-click add button');
  assert.ok(html.includes('已添加') && !html.includes('data-quick-add-ws="/Volumes/extension/code/humanagent"'), 'registered dir must show 已添加');

  const filtered = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'filter_workspace_dirs', query: 'cod' },
    include_shell_html: true,
  });
  const fHtml = filtered.payload.shellHtml;
  assert.ok(fHtml.includes('data-browse-dir="/Volumes/extension/code/codex"'), 'filter must retain codex');
  assert.ok(!fHtml.includes('data-browse-dir="/Volumes/extension/code/humanagent"'), 'filter must exclude humanagent');
});
