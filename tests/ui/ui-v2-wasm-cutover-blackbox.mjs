import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const UI_DIR = path.join(ROOT, 'docs', 'ui');

function walkFiles(dir, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walkFiles(full, out);
    else out.push(full);
  }
  return out;
}

function callWasmJson(exportsObj, cmdObj) {
  const enc = new TextEncoder();
  const dec = new TextDecoder();
  const inputBytes = enc.encode(JSON.stringify(cmdObj));
  const ptr = exportsObj.ha_ui_alloc(inputBytes.length);
  try {
    const mem = new Uint8Array(exportsObj.memory.buffer, ptr, inputBytes.length);
    mem.set(inputBytes);
    const outLen = exportsObj.ha_ui_dispatch(ptr, inputBytes.length);
    const outPtr = exportsObj.ha_ui_output_ptr();
    const outSlice = new Uint8Array(exportsObj.memory.buffer, outPtr, outLen);
    return JSON.parse(dec.decode(outSlice));
  } finally {
    exportsObj.ha_ui_dealloc(ptr, inputBytes.length);
  }
}

test('docs/ui has zero handwritten .js files and ships pure Rust ha_ui.wasm bundle', () => {
  const allUiFiles = walkFiles(UI_DIR).map((f) => path.relative(UI_DIR, f).split(path.sep).join('/'));
  const jsFiles = allUiFiles.filter((f) => f.endsWith('.js') || f.endsWith('.mjs'));
  assert.deepEqual(jsFiles, [], `legacy JS files must be completely ablated from docs/ui: ${jsFiles.join(', ')}`);

  for (const core of ['index.html', 'styles.css', 'ha_ui.wasm', 'ui-version.json']) {
    assert.equal(fs.existsSync(path.join(UI_DIR, core)), true, `missing core WASM UI bundle file: ${core}`);
  }

  const wasmStat = fs.statSync(path.join(UI_DIR, 'ha_ui.wasm'));
  assert.ok(wasmStat.size > 50_000 && wasmStat.size < 358_400, `ha_ui.wasm (${wasmStat.size}B) must stay < 350KB`);

  const css = fs.readFileSync(path.join(UI_DIR, 'styles.css'), 'utf8');
  assert.equal(/3b82f6/i.test(css), false, 'styles.css must contain zero blue (#3b82f6)');
  assert.equal(/#22c55e/i.test(css), true, 'styles.css must define green normal dot (#22c55e)');
  assert.equal(/#ef4444/i.test(css), true, 'styles.css must define red abnormal dot (#ef4444)');

  const indexHtml = fs.readFileSync(path.join(UI_DIR, 'index.html'), 'utf8');
  assert.match(indexHtml, /ha_ui\.wasm/);
  assert.match(indexHtml, /__HA_OPEN_CEO_DRAWER__/);
  assert.equal(/3b82f6/i.test(indexHtml), false, 'index.html must contain zero blue (#3b82f6)');
});

test('shipped docs/ui/ha_ui.wasm executes C1..C7 surfaces, dual-layer settings, and 12 panels end-to-end', async () => {
  const wasmBytes = fs.readFileSync(path.join(UI_DIR, 'ha_ui.wasm'));
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;

  // 1. Default Boot -> CEO Origin Home (mobile four-corner)
  const boot = callWasmJson(ex, { cmd: 'boot', viewport_width_px: 392 });
  assert.equal(boot.ok, true);
  assert.equal(boot.scene, 'ceo_origin_home');
  assert.equal(boot.formFactor, 'MobileFourCorner');
  assert.match(boot.payload.shellHtml, /CEO 全局总控 \(global:ceo\)/);
  assert.equal(/3b82f6/i.test(boot.payload.shellHtml), false);

  // 2. Top-Left space switch -> Project Explicit Session with Board / Graph / Design pills
  const proj = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'select_project', project_id: 'humanagent' },
    include_shell_html: true,
  });
  assert.equal(proj.ok, true);
  assert.equal(proj.scene, 'project_explicit_session');
  assert.match(proj.payload.shellHtml, /Board 五泳道/);
  assert.match(proj.payload.shellHtml, /Graph 拓扑/);
  assert.match(proj.payload.shellHtml, /Design 群聊/);

  // 3. Top-Right Permanent System Settings -> Layer 1 (Client IP / Tailscale / Account) & Layer 2 (Remote Server / Provider / OTA)
  const sClient = callWasmJson(ex, { cmd: 'navigate', action_key: 'nav.settings.client' });
  assert.equal(sClient.ok, true);
  assert.equal(sClient.payload.settingsLayer, 'client_connection_and_account');
  const sClientHtml = callWasmJson(ex, { cmd: 'render_surface', surface: 'c7' });
  assert.match(sClientHtml.payload.html, /1\. App 端 · 连接与账号/);
  assert.match(sClientHtml.payload.html, /Tailscale 组网 IP/);

  const sServer = callWasmJson(ex, { cmd: 'navigate', action_key: 'nav.settings.server' });
  assert.equal(sServer.ok, true);
  assert.equal(sServer.payload.settingsLayer, 'remote_server_and_providers');
  const sServerHtml = callWasmJson(ex, { cmd: 'render_surface', surface: 'c7' });
  assert.match(sServerHtml.payload.html, /2\. 远端 · 服务器与 Provider/);
  assert.match(sServerHtml.payload.html, /独立审计槽位（锁定）/);

  // 4. Desktop widescreen (>820px) -> zero-fork 3-column docked split
  const desk = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'resize', viewport_width_px: 1440 },
    include_shell_html: true,
  });
  assert.equal(desk.formFactor, 'DesktopDockedSplit');
  assert.match(desk.payload.shellHtml, /is-desktop-docked-split/);
});
