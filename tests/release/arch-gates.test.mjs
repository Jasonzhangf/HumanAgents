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

test('gate_ui_architecture_and_semantics: UI is layered into api/state/operators/components/views without fetch in views or decorative blue', () => {
  const uiDir = path.join(ROOT, 'docs', 'ui');
  const requiredModules = [
    'api/client.js',
    'state/store.js',
    'operators/task-tree.js',
    'operators/checkpoint-view.js',
    'components/win-tree.js',
    'components/status-badge.js',
    'views/task-history-view.js',
    'views/board-view.js',
    'views/project-overview.js',
    'views/global-dashboard.js',
    'views/memory-approvals.js',
    'views/debug-pane.js',
  ];
  const missing = requiredModules.filter((m) => !fs.existsSync(path.join(uiDir, m)));
  assert.deepEqual(missing, [], `Missing required UI modules:\n${missing.join('\n')}`);

  for (const dirName of ['views', 'components', 'operators']) {
    const dirPath = path.join(uiDir, dirName);
    if (!fs.existsSync(dirPath)) continue;
    for (const f of walkFiles(dirPath, ['.js'])) {
      const content = fs.readFileSync(f, 'utf8');
      assert.equal(
        /\bfetch\s*\(/.test(content),
        false,
        `${path.relative(ROOT, f)} must not call fetch() directly; use api/client.js`,
      );
    }
  }

  const appSrc = fs.readFileSync(path.join(uiDir, 'app.js'), 'utf8');
  const appLines = appSrc.split('\n').length;
  assert.ok(appLines <= 2200, `docs/ui/app.js has ${appLines} lines; must be modularized`);
  assert.equal(
    /\bfetch\s*\(/.test(appSrc),
    false,
    'docs/ui/app.js must not call fetch() directly; use api/client.js',
  );

  const css = fs.readFileSync(path.join(uiDir, 'styles.css'), 'utf8');
  const blueTokens = ['#38bdf8', '#7dd3fc', '#4da3ff', '#93c5fd'];
  const foundBlues = blueTokens.filter((tok) => css.includes(tok));
  assert.deepEqual(foundBlues, [], `Decorative blue tokens must not exist in styles.css: ${foundBlues.join(', ')}`);
});

test('gate_ci_single_truth: legacy TS dual-write packages are ablated and package.json routes test/ci to Rust + UI gates', () => {
  for (const legacyDir of ['packages/kernel', 'packages/app', 'packages/code-intel', 'tests/kernel']) {
    assert.equal(
      fs.existsSync(path.join(ROOT, legacyDir)),
      false,
      `Legacy dual-write directory ${legacyDir} must be ablated`,
    );
  }
  const pkg = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
  assert.ok(pkg.scripts?.test?.includes('test:rust'), 'pnpm test must run Rust workspace tests');
  assert.ok(pkg.scripts?.test?.includes('test:gates'), 'pnpm test must run arch gates');
  assert.equal(pkg.scripts?.ci, 'node scripts/run-ci.mjs');
});

test('gate_runtime_boundaries_and_lock_safety: ha-server never penetrates ha-store and ha-runtime uses poison-safe state locks', () => {
  const serverRs = walkFiles(path.join(ROOT, 'crates', 'ha-server', 'src'), ['.rs']);
  const storeLeaks = [];
  for (const f of serverRs) {
    const prod = stripRustTests(fs.readFileSync(f, 'utf8'));
    if (/\bha_store\b|\.store\./.test(prod)) {
      storeLeaks.push(path.relative(ROOT, f));
    }
  }
  assert.deepEqual(storeLeaks, [], `ha-server must not access ha-store directly: ${storeLeaks.join(', ')}`);

  const runtimeRs = walkFiles(path.join(ROOT, 'crates', 'ha-runtime', 'src'), ['.rs']);
  const rawLockUnwraps = [];
  for (const f of runtimeRs) {
    const prod = stripRustTests(fs.readFileSync(f, 'utf8'));
    if (/state\.(read|write)\(\)\.unwrap\(\)/.test(prod)) {
      rawLockUnwraps.push(path.relative(ROOT, f));
    }
  }
  assert.deepEqual(
    rawLockUnwraps,
    [],
    `ha-runtime must use read_state()/write_state() instead of raw RwLock::unwrap(): ${rawLockUnwraps.join(', ')}`,
  );
});
