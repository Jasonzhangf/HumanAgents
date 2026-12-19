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

test('gate_wasm_endpoint_fence_and_auth_guard: WASM store normalizes endpoints and fences missing tokens', async () => {
  const wasmBytes = fs.readFileSync(path.join(ROOT, 'docs/ui/ha_ui.wasm'));
  const { instance } = await WebAssembly.instantiate(wasmBytes, {});
  const ex = instance.exports;

  callWasmJson(ex, { cmd: 'boot', viewport_width_px: 392 });

  // Endpoint normalization classifies Tailscale 100.x and LAN 192.168.x accurately
  const tsEp = callWasmJson(ex, { cmd: 'normalize_endpoint', raw_input: '100.88.14.22' });
  assert.equal(tsEp.ok, true);
  assert.equal(tsEp.payload.profile, 'tailscale');
  assert.match(tsEp.payload.normalizedUrl, /:10086$/);

  const lanEp = callWasmJson(ex, { cmd: 'normalize_endpoint', raw_input: '192.168.31.18:10086' });
  assert.equal(lanEp.ok, true);
  assert.equal(lanEp.payload.profile, 'lan');

  // Empty bearer token triggers 401 self-healing guard in Layer 1 Client Settings
  const unauth = callWasmJson(ex, {
    cmd: 'dispatch_action',
    action: { act: 'save_and_probe_endpoint', raw_url: '100.88.14.39:10086', bearer_token: '' },
  });
  assert.equal(unauth.ok, true);
  const c7 = callWasmJson(ex, { cmd: 'render_surface', surface: 'c7' });
  assert.match(c7.payload.html, /401/);
});
