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

test('WASM UI V2 renders safe Markdown, tables, and batch approval cards cleanly', async () => {
  const wasmBytes = fs.readFileSync(path.join(ROOT, 'docs/ui/ha_ui.wasm'));
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;

  const boot = callWasmJson(ex, { cmd: 'boot', viewport_width_px: 392 });
  assert.equal(boot.ok, true);
  assert.match(boot.payload.shellHtml, /<table\b[^>]*>/);
  assert.match(boot.payload.shellHtml, /<code\b[^>]*>HumanAgent<\/code>/);
  assert.match(boot.payload.shellHtml, /<strong>Mac Studio<\/strong>/);

  const pulse = callWasmJson(ex, { cmd: 'render_surface', surface: 'c5' });
  assert.equal(pulse.ok, true);
  assert.match(pulse.payload.html, /TKT-204/);
  assert.match(pulse.payload.html, /一次性批准选中事项/);
  assert.equal(/3b82f6/i.test(pulse.payload.html), false);
});
