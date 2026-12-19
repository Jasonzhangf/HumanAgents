import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const UI_ROOT = path.join(ROOT, 'docs/ui');

function walk(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walk(full, out);
    else if (entry.name.endsWith('.js')) out.push(full);
  }
  return out;
}

test('UI table-bypass gate: no local business rule tables or implicit local_president fallback', () => {
  const forbidden = [
    /\.local_president\.label/,
    /\bconst\s+TOOL_LABELS\s*=/,
    /\bconst\s+FILE_IO_KIND_TABLE\s*=/,
  ];
  const offenders = [];
  for (const file of walk(UI_ROOT)) {
    const rel = path.relative(ROOT, file);
    const text = fs.readFileSync(file, 'utf8');
    for (const pattern of forbidden) {
      if (pattern.test(text)) offenders.push(`${rel}: matches ${pattern}`);
    }
  }
  assert.deepEqual(offenders, []);
});

test('UI duration formatting has single shared definition in op-table.js', () => {
  const defs = [];
  for (const file of walk(UI_ROOT)) {
    const text = fs.readFileSync(file, 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
    if (/export function formatDurationMs\s*\(/.test(text)) {
      defs.push(path.relative(ROOT, file));
    }
  }
  assert.deepEqual(defs, ['docs/ui/operators/op-table.js']);
});
