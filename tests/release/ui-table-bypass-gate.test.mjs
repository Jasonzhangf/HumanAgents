import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const UI_ROOT = path.join(ROOT, 'docs/ui');
const HA_UI_SRC = path.join(ROOT, 'crates/ha-ui/src');

function walkByExt(dir, ext, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walkByExt(full, ext, out);
    else if (entry.name.endsWith(ext)) out.push(full);
  }
  return out;
}

test('UI table-bypass gate: zero handwritten .js files in docs/ui and zero local TOOL_LABELS bypasses', () => {
  const jsFiles = [
    ...walkByExt(UI_ROOT, '.js'),
    ...walkByExt(UI_ROOT, '.mjs'),
  ];
  assert.deepEqual(jsFiles, [], 'docs/ui must contain zero handwritten JavaScript files');

  const forbidden = [
    /\bconst\s+TOOL_LABELS\s*[:=]/,
    /\bconst\s+FILE_IO_KIND_TABLE\s*[:=]/,
    /#3b82f6/i,
  ];
  const offenders = [];
  for (const file of walkByExt(HA_UI_SRC, '.rs')) {
    const rel = path.relative(ROOT, file);
    const raw = fs.readFileSync(file, 'utf8');
    const prodCode = raw.split('#[cfg(test)]')[0] || '';
    for (const pattern of forbidden) {
      if (pattern.test(prodCode)) offenders.push(`${rel}: matches ${pattern}`);
    }
  }
  assert.deepEqual(offenders, []);
});

test('crates/ha-ui binds directly to authoritative ha_config::TOOL_DISPLAY_TABLE', () => {
  const iconsSrc = fs.readFileSync(path.join(HA_UI_SRC, 'icons.rs'), 'utf8');
  assert.match(iconsSrc, /TOOL_DISPLAY_TABLE/);
});
