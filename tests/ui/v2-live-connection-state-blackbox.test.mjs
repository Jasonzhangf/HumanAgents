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

test('live transport health clears stale 连接中 state and restores online status', async () => {
  const { instance } = await WebAssembly.instantiate(fs.readFileSync(WASM_PATH), {});
  const ex = instance.exports;
  callWasm(ex, { cmd: 'boot', viewport_width_px: 390, live_sync: true });

  const down = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'note_live_connection', ok: false },
    include_shell_html: true,
  });
  assert.equal(down.ok, true);
  assert.ok(down.payload.shellHtml.includes('部分降级') && down.payload.shellHtml.includes('连接中'));

  const up = callWasm(ex, {
    cmd: 'dispatch_action',
    action: { act: 'note_live_connection', ok: true },
    include_shell_html: true,
  });
  assert.equal(up.ok, true);
  assert.ok(up.payload.shellHtml.includes('全部正常') && up.payload.shellHtml.includes('在线'));
  assert.ok(!up.payload.shellHtml.includes('连接中'));
});
