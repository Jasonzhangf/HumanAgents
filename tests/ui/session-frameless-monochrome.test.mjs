import test from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';

test('session frameless monochrome: MCP button drops composer-select to prevent mobile overlap', async () => {
  const html = await readFile(new URL('../../docs/ui/index.html', import.meta.url), 'utf8');
  const match = html.match(/<button[^>]*id="composer-mcp-picker-btn"[^>]*>/);
  assert.ok(match, 'composer-mcp-picker-btn must exist in index.html');
  assert.doesNotMatch(match[0], /\bcomposer-select\b/, 'MCP button must not inherit full-width .composer-select');
  assert.match(match[0], /\bcomposer-mcp-picker-btn\b/);
});

test('session frameless monochrome: white breathing status animations, frameless live cards, reduced motion, and no forbidden !important rules', async () => {
  const styles = await readFile(new URL('../../docs/ui/styles.css', import.meta.url), 'utf8');

  assert.match(styles, /@keyframes ha-white-breathe/);
  assert.match(styles, /@keyframes ha-white-ripple/);
  assert.match(styles, /@keyframes ha-white-idle-breathe/);
  assert.match(styles, /@keyframes ha-white-sheen/);

  const marker = '/* === Frameless Monochrome Session & White Breathing Status System === */';
  const idx = styles.indexOf(marker);
  assert.ok(idx >= 0, 'frameless monochrome CSS section must exist');
  const section = styles.slice(idx);

  assert.match(section, /\.codex-live-spinner\s*\{[\s\S]*?border:\s*none;[\s\S]*?background:\s*#f4f4f5;[\s\S]*?ha-white-breathe/);
  assert.match(section, /\.live-zone\s*\{[\s\S]*?border:\s*none;[\s\S]*?background:\s*transparent;/);
  assert.match(section, /\.task-card\.active-run[\s\S]*?border:\s*none;[\s\S]*?background:\s*transparent;/);
  assert.match(section, /\.live-activity-timer\.is-compact[\s\S]*?border:\s*none;[\s\S]*?background:\s*transparent;/);
  assert.match(section, /\.turbo-pill\.active\s*\{[\s\S]*?background:\s*rgba\(255,\s*255,\s*255,\s*0\.1\);[\s\S]*?color:\s*#f4f4f5;/);
  assert.match(section, /@media \(max-width: 759px\)\s*\{[\s\S]*?\.composer-provider-picker-btn[\s\S]*?width:\s*auto;[\s\S]*?\.composer-mcp-picker-btn[\s\S]*?width:\s*auto;/);
  assert.match(section, /@media \(prefers-reduced-motion: reduce\)\s*\{[\s\S]*?animation:\s*none;/);
  assert.doesNotMatch(section, /background-image:\s*none\s*!important|transform:\s*none\s*!important/);
});
