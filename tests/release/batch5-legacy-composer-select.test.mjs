import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

const SOURCE_ASSERTIONS = [
  ['docs/ui/index.html', 'id="provider-select"', false],
  ['docs/ui/index.html', 'id="model-select"', false],
  ['docs/ui/index.html', 'id="model-select-wrap"', false],
  ['docs/ui/views/session/composer-bar.js', "getElementById('provider-select')", false],
  ['docs/ui/views/session/composer-bar.js', "getElementById('model-select')", false],
  ['docs/ui/views/session/composer-bar.js', "getElementById('model-select-wrap')", false],
  ['docs/ui/views/session/composer-bar.js', 'rebuildComposerModelOptions', false],
  ['docs/ui/views/session-view.js', 'rebuildComposerModelOptions', false],
  ['docs/ui/events/settings-events.js', 'rebuildComposerModelOptions', false],
  ['docs/ui/events/settings-events.js', "getElementById('provider-select')", false],
  ['docs/ui/events/settings-events.js', "getElementById('model-select')", false],
  ['docs/ui/styles.css', '.composer-model-select', false],
  ['docs/ui/styles.css', '.composer-select-wrap', false],
];

test('batch 5: legacy hidden composer selectors are removed while picker entry remains', () => {
  for (const [relPath, needle, expected] of SOURCE_ASSERTIONS) {
    const source = fs.readFileSync(path.join(ROOT, relPath), 'utf8');
    assert.equal(
      source.includes(needle),
      expected,
      `${relPath} ${expected ? 'must retain' : 'still retains legacy selector'}: ${needle}`,
    );
  }
  const html = fs.readFileSync(path.join(ROOT, 'docs/ui/index.html'), 'utf8');
  assert.ok(html.includes('id="composer-provider-picker-btn"'));
  assert.ok(html.includes('id="composer-mcp-picker-btn"'));
});
