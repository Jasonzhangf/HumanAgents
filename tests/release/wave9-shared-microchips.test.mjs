import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

function walkRsFiles(dir, out = []) {
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, ent.name);
    if (ent.isDirectory()) {
      if (ent.name === 'tests' || ent.name === 'target') continue;
      walkRsFiles(full, out);
    } else if (
      ent.isFile() &&
      ent.name.endsWith('.rs') &&
      !ent.name.endsWith('_tests.rs') &&
      ent.name !== 'tests.rs'
    ) {
      out.push(full);
    }
  }
  return out;
}

function stripTestMod(src) {
  const idx = src.indexOf('#[cfg(test)]');
  return idx >= 0 ? src.slice(0, idx) : src;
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

test('Wave 9 L1 shared micro-chip audit: UiV2FormFieldCardChip (fan-in >= 5) & SharedTextAndTokenFormatChip (fan-in >= 6) registered with zero raw form/select leaks', () => {
  const defaultBin = path.join(os.homedir(), '.local', 'bin', 'chip-netlist');
  const netlistBin =
    process.env.CHIP_NETLIST_BIN || (fs.existsSync(defaultBin) ? defaultBin : 'chip-netlist');
  const res = spawnSync(
    netlistBin,
    ['build', '--root', ROOT, '--strict', '--require-registry', '--enforce-reuse'],
    { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 },
  );
  assert.equal(res.status, 0, `chip-netlist strict audit failed: ${res.stderr || res.stdout}`);
  const netlist = JSON.parse(res.stdout);
  assert.deepEqual(netlist.topology_errors, []);
  assert.deepEqual(netlist.registry_errors, []);
  assert.deepEqual(netlist.reuse_errors, []);

  const byId = new Map(netlist.chip_registry.map((r) => [r.chip_id, r]));
  for (const id of ['UiV2FormFieldCardChip', 'SharedTextAndTokenFormatChip']) {
    assert.equal(byId.has(id), true, `missing ${id} in @table:chips`);
    assert.equal(byId.get(id).tier, 'L1', `${id} must be registered at tier L1`);
  }

  const uiProdFiles = walkRsFiles(path.join(ROOT, 'crates', 'ha-ui', 'src')).map((full) => ({
    rel: path.relative(ROOT, full).replace(/\\/g, '/'),
    code: stripTestMod(fs.readFileSync(full, 'utf8')),
  }));

  const formChipCallers = uiProdFiles
    .filter(
      (f) =>
        f.rel !== 'crates/ha-ui/src/micro_chips/form_field_card.rs' &&
        f.rel !== 'crates/ha-ui/src/micro_chips/mod.rs' &&
        f.rel !== 'crates/ha-ui/src/lib.rs' &&
        /\b(render_form_field_card|render_form_bare_rows|render_form_control_flex_row|ui_v2_form_field_card_chip)\b/.test(
          f.code,
        ),
    )
    .map((f) => f.rel);
  assert.ok(
    formChipCallers.length >= 5,
    `MC14 UiV2FormFieldCardChip must have >= 5 distinct non-test caller modules, got ${formChipCallers.length}: ${formChipCallers.join(', ')}`,
  );

  const rawSelectLeaks = uiProdFiles
    .filter(
      (f) =>
        f.rel !== 'crates/ha-ui/src/micro_chips/form_field_card.rs' &&
        /<select\s/.test(f.code),
    )
    .map((f) => f.rel);
  assert.deepEqual(
    rawSelectLeaks,
    [],
    `all <select> controls in ha-ui must route through MC14 UiV2FormFieldCardChip, leaked in: ${rawSelectLeaks.join(', ')}`,
  );

  const backendProdFiles = [
    ...walkRsFiles(path.join(ROOT, 'crates', 'ha-operators', 'src')),
    ...walkRsFiles(path.join(ROOT, 'crates', 'ha-runtime', 'src')),
  ].map((full) => ({
    rel: path.relative(ROOT, full).replace(/\\/g, '/'),
    code: stripTestMod(fs.readFileSync(full, 'utf8')),
  }));

  const textChipCallers = backendProdFiles
    .filter(
      (f) =>
        f.rel !== 'crates/ha-operators/src/lib.rs' &&
        /\b(shared_clip_chars_with_suffix|shared_truncate_byte_tail|shared_format_compact_tokens|shared_text_and_token_format_chip)\b/.test(
          f.code,
        ),
    )
    .map((f) => f.rel);
  assert.ok(
    textChipCallers.length >= 6,
    `SharedTextAndTokenFormatChip must have >= 6 distinct non-test caller modules across ha-operators & ha-runtime, got ${textChipCallers.length}: ${textChipCallers.join(', ')}`,
  );
});

test('Wave 9 WASM blackbox: shipped ha_ui.wasm renders all MC14 forms, selects, and MC13 multi-arg Swarm controls across C6 & C7', async () => {
  const wasmBytes = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm'));
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;

  const boot = callWasmJson(ex, { cmd: 'boot', viewport_width_px: 1280, live_sync: false });
  assert.equal(boot.ok, true);

  callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: {
      act: 'ingest_http_response',
      tag: 'workspaces',
      status_code: 200,
      content_type: 'application/json',
      body: JSON.stringify({
        workspaces: [
          {
            id: 'ws-core',
            name: 'Core',
            cwd: '/tmp',
            projects: [
              {
                id: 'humanagent',
                name: 'HumanAgent',
                highConcurrency: true,
                maxConcurrency: 4,
                berserkMode: false,
              },
            ],
          },
        ],
      }),
    },
  });
  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'select_project', project_id: 'humanagent' } });
  for (const [tab, expectedPattern] of [
    ['design', /data-bop-form="design-create"/],
    ['overview', /data-bop="project:humanagent:update"[\s\S]*data-bop-arg2="4"/],
    ['bugs', /id="input-bug-sev"[\s\S]*data-bop-form="bug-create"/],
    ['tickets', /id="input-ticket-kind"[\s\S]*data-bop-form="ticket-create"/],
    ['browser', /id="input-browser-url"[\s\S]*data-bop-form="browser-open"/],
    ['inbox', /id="input-comm-to"[\s\S]*data-bop-form="agent-comm"/],
  ]) {
    callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'open_panel', panel_tab: tab } });
    const html = callWasmJson(ex, { cmd: 'render_surface', surface: 'c6' }).payload.html;
    assert.match(html, expectedPattern, `C6 tab ${tab} missing expected MC14/MC13 markup`);
  }

  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'set_settings_layer', layer: 'client_connection_and_account' } });
  const c7Client = callWasmJson(ex, { cmd: 'render_surface', surface: 'c7' }).payload.html;
  assert.match(c7Client, /id="input-daemon-url"[\s\S]*data-ui-act="save-probe-conn"/);

  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'set_settings_layer', layer: 'remote_server_and_providers' } });
  const c7Prov = callWasmJson(ex, { cmd: 'render_surface', surface: 'c7' }).payload.html;
  assert.match(c7Prov, /id="input-role-slot"[\s\S]*data-bop-form="provider-role-route"/);
  assert.match(c7Prov, /id="input-prov-kind"[\s\S]*data-bop-form="provider-upsert"/);

  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'set_server_settings_tab', tab: 'mcp' } });
  const c7Mcp = callWasmJson(ex, { cmd: 'render_surface', surface: 'c7' }).payload.html;
  assert.match(c7Mcp, /id="input-mcp-transport"[\s\S]*data-bop-form="mcp-upsert"/);

  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'set_server_settings_tab', tab: 'safety' } });
  const c7Safety = callWasmJson(ex, { cmd: 'render_surface', surface: 'c7' }).payload.html;
  assert.match(c7Safety, /id="input-vault-pw"[\s\S]*data-bop-form="vault-save"/);
});
