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
    } else if (ent.isFile() && ent.name.endsWith('.rs') && !ent.name.endsWith('_tests.rs') && ent.name !== 'tests.rs') {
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

test('Wave 8 L1 micro-chip decomposition audit: MC12 UiV2SectionFoldChip (fan-in >= 6) and MC13 UiV2ActionBarCardChip (fan-in >= 5) registered in @table:chips', () => {
  const defaultBin = path.join(os.homedir(), '.local', 'bin', 'chip-netlist');
  const netlistBin = process.env.CHIP_NETLIST_BIN || (fs.existsSync(defaultBin) ? defaultBin : 'chip-netlist');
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
  for (const id of ['UiV2SectionFoldChip', 'UiV2ActionBarCardChip']) {
    assert.equal(byId.has(id), true, `missing ${id} in @table:chips`);
    assert.equal(byId.get(id).tier, 'L1', `${id} must be registered at tier L1`);
  }

  const uiProdFiles = walkRsFiles(path.join(ROOT, 'crates', 'ha-ui', 'src')).map((full) => ({
    rel: path.relative(ROOT, full).replace(/\\/g, '/'),
    code: stripTestMod(fs.readFileSync(full, 'utf8')),
  }));

  const sectionFoldCallers = uiProdFiles
    .filter(
      (f) =>
        f.rel !== 'crates/ha-ui/src/micro_chips/section_fold.rs' &&
        f.rel !== 'crates/ha-ui/src/micro_chips/mod.rs' &&
        f.rel !== 'crates/ha-ui/src/lib.rs' &&
        /\b(render_sec_label|render_sec_label_raw|render_sec_label_spaced|render_fold_trigger|render_empty_group_notice|render_history_footer_link)\b/.test(
          f.code,
        ),
    )
    .map((f) => f.rel);
  assert.ok(
    sectionFoldCallers.length >= 6,
    `MC12 UiV2SectionFoldChip must have >= 6 distinct non-test caller modules, got ${sectionFoldCallers.length}: ${sectionFoldCallers.join(', ')}`,
  );

  const actionCardCallers = uiProdFiles
    .filter(
      (f) =>
        f.rel !== 'crates/ha-ui/src/micro_chips/action_bar_card.rs' &&
        f.rel !== 'crates/ha-ui/src/micro_chips/mod.rs' &&
        f.rel !== 'crates/ha-ui/src/lib.rs' &&
        /\b(render_chip_btn|render_chip_btn_strip|render_entity_action_card|render_inline_input_submit_row)\b/.test(
          f.code,
        ),
    )
    .map((f) => f.rel);
  assert.ok(
    actionCardCallers.length >= 5,
    `MC13 UiV2ActionBarCardChip must have >= 5 distinct non-test caller modules, got ${actionCardCallers.length}: ${actionCardCallers.join(', ')}`,
  );
});

test('Wave 8 WASM blackbox: shipped ha_ui.wasm preserves all decomposed section folds, entity cards, and inline form controls across C2..C7', async () => {
  const wasmBytes = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'ha_ui.wasm'));
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;

  const boot = callWasmJson(ex, { cmd: 'boot', viewport_width_px: 1280, live_sync: false });
  assert.equal(boot.ok, true);

  for (const tab of ['board', 'design', 'overview', 'bugs', 'tickets', 'members', 'inbox']) {
    callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'open_panel', panel_tab: tab } });
    const c6 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c6' }).payload.html;
    assert.ok(c6.length > 80, `c6 ${tab} must render non-empty HTML`);
    if (tab === 'board') {
      assert.match(c6, /data-toggle-fold="board_lane:completed"/);
      assert.match(c6, /data-toggle-fold="board_lane:archived"/);
    }
    if (tab === 'design') {
      assert.match(c6, /data-bop-form="design-create"/);
    }
    if (tab === 'inbox') {
      assert.match(c6, /data-ui-act="add-allowed-path"/);
      assert.match(c6, /data-ui-act="create-workspace"/);
    }
  }

  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'set_settings_layer', layer: 'remote_server_and_providers' } });
  const c7Routing = callWasmJson(ex, { cmd: 'render_surface', surface: 'c7' }).payload.html;
  assert.match(c7Routing, /v2-prov-table/);
  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'backend_op', resource: 'provider_ui', target_id: 'pool', op: 'set_tab', arg1: '', arg2: '', arg3: '' } });
  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'backend_op', resource: 'provider_ui', target_id: 'pool_add', op: 'open_cell', arg1: '', arg2: '', arg3: '' } });
  const c7Prov = callWasmJson(ex, { cmd: 'render_surface', surface: 'c7' }).payload.html;
  assert.match(c7Prov, /v2-prov-pool-table/);
  assert.match(c7Prov, /data-bop-form="provider-upsert"/);
  callWasmJson(ex, { cmd: 'dispatch_action', action: { act: 'set_server_settings_tab', tab: 'mcp' } });
  const c7Mcp = callWasmJson(ex, { cmd: 'render_surface', surface: 'c7' }).payload.html;
  assert.match(c7Mcp, /data-bop-form="mcp-upsert"/);
});
