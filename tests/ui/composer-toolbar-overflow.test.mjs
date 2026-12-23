import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '../..');
const CSS = fs.readFileSync(path.join(ROOT, 'docs/ui/styles.css'), 'utf8');
const HTML = fs.readFileSync(path.join(ROOT, 'docs/ui/index.html'), 'utf8');

function extractRuleBlock(css, selector) {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const re = new RegExp(`(?:^|\\n)\\s*${escaped}\\s*\\{([^}]*)\\}`);
  const m = css.match(re);
  assert.ok(m, `Missing CSS rule block for ${selector}`);
  return m[1];
}

test('V1 base composer toolbar wraps gracefully on narrow desktop panes so send button never clips', () => {
  const toolbar = extractRuleBlock(CSS, '.composer-toolbar');
  assert.match(toolbar, /flex-wrap:\s*wrap/, '.composer-toolbar must allow wrapping above 759px');
  assert.match(toolbar, /min-width:\s*0/, '.composer-toolbar must allow shrinking');

  const left = extractRuleBlock(CSS, '.composer-toolbar-left');
  assert.match(left, /min-width:\s*0/, '.composer-toolbar-left must set min-width: 0');
  assert.match(left, /flex-wrap:\s*wrap/, '.composer-toolbar-left must allow wrapping');

  const right = extractRuleBlock(CSS, '.composer-toolbar-right');
  assert.match(right, /margin-left:\s*auto/, '.composer-toolbar-right must stay right-aligned');
  assert.match(right, /flex:\s*0\s+0\s+auto/, '.composer-toolbar-right must not collapse or clip');

  const provider = extractRuleBlock(CSS, '.composer-provider-picker-btn');
  assert.match(provider, /min-width:\s*72px/, '.composer-provider-picker-btn must allow shrinking down to 72px');
  assert.match(provider, /overflow:\s*hidden/, '.composer-provider-picker-btn must clip long labels');

  const sendBtn = extractRuleBlock(CSS, '.composer-send-btn');
  assert.match(sendBtn, /flex-shrink:\s*0/, '.composer-send-btn must not shrink');
});

test('V1 composer keeps #send-btn inside .composer-toolbar-right', () => {
  const rightStart = HTML.indexOf('<div class="composer-toolbar-right">');
  assert.ok(rightStart >= 0, 'Missing .composer-toolbar-right container');
  const rightEnd = HTML.indexOf('</div>', rightStart);
  assert.ok(rightEnd > rightStart);
  const rightBlock = HTML.slice(rightStart, rightEnd);
  assert.match(rightBlock, /id="send-btn"/, '#send-btn must live inside .composer-toolbar-right');
  assert.match(rightBlock, /composer-send-btn/, '#send-btn must carry .composer-send-btn');
});
