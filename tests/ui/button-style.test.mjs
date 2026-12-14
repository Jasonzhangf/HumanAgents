import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';

// Failure basis: unknown; impact: a missing preference would leave mixed button depth or lose the selection after refresh; maintenance cost: one small DOM/storage contract test.
test('button style preference is available in settings and persists on the root element', async () => {
  const settings = await readFile(new URL('../../docs/ui/components/settings/safety-tab.js', import.meta.url), 'utf8');
  const styles = await readFile(new URL('../../docs/ui/styles.css', import.meta.url), 'utf8');
  assert.match(settings, /data-set-button-style="flat"[\s\S]*data-set-button-style="raised"/);
  assert.match(styles, /--button-depth-shadow:\s*none/);
  assert.match(styles, /button:not\(\.pill-task-row\)\s*\{\s*box-shadow:\s*var\(--button-depth-shadow\)/);
  assert.match(styles, /html\[data-button-style="flat"\] button/);
  assert.match(styles, /html\[data-button-style="raised"\] button:not\(\.pill-task-row\):active/);
  assert.doesNotMatch(styles, /background-image:\s*none\s*!important|transform:\s*none\s*!important/);
  assert.match(styles, /\.ota-restart-pill[\s\S]*background:\s*linear-gradient\(135deg/);

  const values = new Map();
  const attributes = new Map();
  globalThis.window = { localStorage: {
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => values.set(key, String(value)),
  } };
  globalThis.document = { documentElement: {
    setAttribute: (key, value) => attributes.set(key, value),
  } };

  const { applyButtonStyle, readButtonStyle, saveButtonStyle } = await import('../../docs/ui/operators/button-style.js');
  assert.equal(readButtonStyle(), 'flat');
  assert.equal(saveButtonStyle('raised'), 'raised');
  assert.equal(attributes.get('data-button-style'), 'raised');
  assert.equal(readButtonStyle(), 'raised');
  assert.throws(() => saveButtonStyle('unknown'), /Unknown button style/);
  assert.equal(applyButtonStyle(), 'raised');
});
