import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const UI_ROOT = path.resolve(__dirname, '../../docs/ui');

function walkJsFiles(dir) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...walkJsFiles(full));
    } else if (entry.name.endsWith('.js')) {
      out.push(full);
    }
  }
  return out.sort();
}

// Strip JS line/block comments while preserving string and template literals.
function stripComments(src) {
  let out = '';
  let i = 0;
  const n = src.length;
  while (i < n) {
    const ch = src[i];
    const next = src[i + 1];
    if (ch === '/' && next === '/') {
      i += 2;
      while (i < n && src[i] !== '\n') i += 1;
      continue;
    }
    if (ch === '/' && next === '*') {
      i += 2;
      while (i < n && !(src[i] === '*' && src[i + 1] === '/')) i += 1;
      i += 2;
      continue;
    }
    if (ch === '\'' || ch === '"' || ch === '`') {
      const quote = ch;
      out += ch;
      i += 1;
      while (i < n) {
        const c = src[i];
        out += c;
        if (c === '\\') {
          if (i + 1 < n) {
            out += src[i + 1];
            i += 2;
            continue;
          }
        } else if (c === quote) {
          i += 1;
          break;
        }
        i += 1;
      }
      continue;
    }
    out += ch;
    i += 1;
  }
  return out;
}

function parseNamedList(listStr) {
  const items = [];
  for (const raw of listStr.split(',')) {
    const token = raw.trim();
    if (!token) continue;
    const parts = token.split(/\s+as\s+/);
    const localOrImported = parts[0].trim();
    const exportedOrAlias = (parts[1] || parts[0]).trim();
    if (localOrImported) {
      items.push({ source: localOrImported, alias: exportedOrAlias });
    }
  }
  return items;
}

function collectExports(filePath, cache, visiting = new Set()) {
  if (cache.has(filePath)) return cache.get(filePath);
  if (visiting.has(filePath)) return new Set();
  visiting.add(filePath);

  const src = stripComments(fs.readFileSync(filePath, 'utf8'));
  const exportsSet = new Set();

  for (const m of src.matchAll(/\bexport\s+(?:async\s+)?(?:function\*?|const|let|var|class)\s+([A-Za-z_$][\w$]*)/g)) {
    exportsSet.add(m[1]);
  }
  if (/\bexport\s+default\b/.test(src)) {
    exportsSet.add('default');
  }
  for (const m of src.matchAll(/\bexport\s*\{([^}]*)\}(?:\s*from\s*['"]([^'"]+)['"])?/g)) {
    for (const item of parseNamedList(m[1])) {
      exportsSet.add(item.alias);
    }
  }
  for (const m of src.matchAll(/\bexport\s*\*\s*(?:as\s+([A-Za-z_$][\w$]*)\s+)?from\s*['"](\.[^'"]+)['"]/g)) {
    if (m[1]) {
      exportsSet.add(m[1]);
      continue;
    }
    const target = path.resolve(path.dirname(filePath), m[2]);
    if (fs.existsSync(target)) {
      for (const name of collectExports(target, cache, visiting)) {
        if (name !== 'default') exportsSet.add(name);
      }
    }
  }

  visiting.delete(filePath);
  cache.set(filePath, exportsSet);
  return exportsSet;
}

test('all relative ESM imports and re-exports in docs/ui resolve cleanly', () => {
  const files = walkJsFiles(UI_ROOT);
  assert.ok(files.length > 0, 'expected JS modules under docs/ui');

  const exportCache = new Map();
  const errors = [];

  for (const file of files) {
    const rel = path.relative(UI_ROOT, file);
    const src = stripComments(fs.readFileSync(file, 'utf8'));

    // import defaultExport, { a, b as c } from './rel.js'
    // import { a, b as c } from './rel.js'
    // import defaultExport from './rel.js'
    for (const m of src.matchAll(/(?:^|[;\n])\s*import\s+([A-Za-z_$][\w$]*)\s*(?:,\s*\{([^}]*)\})?\s*from\s*['"](\.[^'"]+)['"]/g)) {
      const defaultName = m[1];
      const namedStr = m[2];
      const spec = m[3];
      const target = path.resolve(path.dirname(file), spec);
      if (!fs.existsSync(target)) {
        errors.push(`${rel}: missing import target ${spec}`);
        continue;
      }
      const targetExports = collectExports(target, exportCache);
      if (defaultName && !targetExports.has('default')) {
        errors.push(`${rel}: missing default export from ${spec} (imported as ${defaultName})`);
      }
      if (namedStr) {
        for (const item of parseNamedList(namedStr)) {
          if (!targetExports.has(item.source)) {
            errors.push(`${rel}: missing named export '${item.source}' from ${spec}`);
          }
        }
      }
    }

    for (const m of src.matchAll(/(?:^|[;\n])\s*import\s*\{([^}]*)\}\s*from\s*['"](\.[^'"]+)['"]/g)) {
      const spec = m[2];
      const target = path.resolve(path.dirname(file), spec);
      if (!fs.existsSync(target)) {
        errors.push(`${rel}: missing import target ${spec}`);
        continue;
      }
      const targetExports = collectExports(target, exportCache);
      for (const item of parseNamedList(m[1])) {
        if (!targetExports.has(item.source)) {
          errors.push(`${rel}: missing named export '${item.source}' from ${spec}`);
        }
      }
    }

    // export { a, b as c } from './rel.js'
    for (const m of src.matchAll(/\bexport\s*\{([^}]*)\}\s*from\s*['"](\.[^'"]+)['"]/g)) {
      const spec = m[2];
      const target = path.resolve(path.dirname(file), spec);
      if (!fs.existsSync(target)) {
        errors.push(`${rel}: missing re-export target ${spec}`);
        continue;
      }
      const targetExports = collectExports(target, exportCache);
      for (const item of parseNamedList(m[1])) {
        if (!targetExports.has(item.source)) {
          errors.push(`${rel}: missing re-exported symbol '${item.source}' from ${spec}`);
        }
      }
    }

    // export * from './rel.js'
    for (const m of src.matchAll(/\bexport\s*\*\s*(?:as\s+[A-Za-z_$][\w$]*\s+)?from\s*['"](\.[^'"]+)['"]/g)) {
      const spec = m[1];
      const target = path.resolve(path.dirname(file), spec);
      if (!fs.existsSync(target)) {
        errors.push(`${rel}: missing wildcard re-export target ${spec}`);
      }
    }
  }

  assert.deepEqual(errors, [], `Broken ESM import/export links found:\n${errors.join('\n')}`);
});
