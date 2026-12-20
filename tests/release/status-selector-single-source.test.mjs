import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

function callWasmJson(exportsObj, cmdObj) {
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

test('gate_single_ui_status_projection_and_wasm_green_red_semantic_conservation', async () => {
  // 1. Authoritative backend ui-schema fixture remains present and valid
  const schemaPath = path.join(ROOT, 'tests/fixtures/ui-schema.json');
  assert.equal(fs.existsSync(schemaPath), true, 'drift-guarded backend ui-schema.json fixture must exist');
  const schema = JSON.parse(fs.readFileSync(schemaPath, 'utf8'));
  assert.ok(schema && typeof schema === 'object');

  // 2. Pure Rust ha_ui.wasm projects abnormal (red) when approvals are pending, and transitions cleanly
  //    to normal (green) once batch approval triage settles — with zero client-side JS status tables.
  const wasmBytes = fs.readFileSync(path.join(ROOT, 'docs/ui/ha_ui.wasm'));
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;

  const boot = callWasmJson(ex, { cmd: 'boot', viewport_width_px: 392 });
  assert.equal(boot.ok, true);
  assert.equal(boot.payload.ceoPulseDot, 'abnormal');
  assert.equal(boot.payload.pendingApprovals, 2);

  const approved = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'submit_triage', domain: 'approvals', approve: true },
    include_shell_html: true,
  });
  assert.equal(approved.ok, true);
  assert.equal(approved.payload.ceoPulseDot, 'normal');
  assert.equal(approved.payload.pendingApprovals, 0);
  assert.equal(/3b82f6/i.test(approved.payload.shellHtml), false);
});
