import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

function walkFiles(dir, exts, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    if (ent.name === 'target' || ent.name === 'node_modules' || ent.name === 'dist') continue;
    const p = path.join(dir, ent.name);
    if (ent.isDirectory()) walkFiles(p, exts, out);
    else if (exts.some((ext) => ent.name.endsWith(ext))) out.push(p);
  }
  return out;
}

function stripRustTests(src) {
  const idx = src.indexOf('#[cfg(test)]');
  return idx >= 0 ? src.slice(0, idx) : src;
}

test('gate_no_hardcoded_identities: crates/ business code has no raw gp-mvp magic strings outside ha-types', () => {
  const rsFiles = walkFiles(path.join(ROOT, 'crates'), ['.rs']);
  const violations = [];
  for (const file of rsFiles) {
    const rel = path.relative(ROOT, file);
    if (rel === 'crates/ha-types/src/lib.rs') continue;
    const prod = stripRustTests(fs.readFileSync(file, 'utf8'));
    const lines = prod.split('\n');
    for (let i = 0; i < lines.length; i += 1) {
      const line = lines[i];
      if (line.trimStart().startsWith('//')) continue;
      if (/"gp-mvp(:ceo)?"/.test(line)) {
        violations.push(`${rel}:${i + 1}: ${line.trim()}`);
      }
    }
  }
  assert.deepEqual(violations, [], `Found raw gp-mvp literals outside ha-types:\n${violations.join('\n')}`);
});
