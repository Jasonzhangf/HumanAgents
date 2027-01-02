#!/usr/bin/env node
// Quality ratchet gates (audit R3 / R6 / R8 / R9 / R10 / R13 / R14).
//
// Every audit finding that cannot be erased in one change is converted into a checked,
// monotone baseline instead of a silent exception: the gate fails whenever a new violation
// appears, and the baseline may only shrink. `--update` rewrites the baseline, so shrinking it
// is an explicit, reviewable commit — never an implicit side effect.
//
//   node scripts/quality-gates.mjs            # verify against baseline
//   node scripts/quality-gates.mjs --update    # re-baseline (must be paired with fixes)
//   node scripts/quality-gates.mjs --report    # print the full inventory

import { readFileSync, writeFileSync, readdirSync, statSync, existsSync, mkdirSync } from 'node:fs';
import { join, relative, dirname } from 'node:path';
import { validateManifestEntries } from './slow-evolution-gate.mjs';
import { runPermissionToolGate } from './permission-tool-gate.mjs';

const ROOT = process.cwd();
const BASELINE_PATH = 'docs/architecture/quality-baseline.json';
const FS_EFFECTORS_DOC = 'docs/architecture/fs-effectors.md';

const RUST_CRATE_DIRS = ['crates', 'mini-daemon/crates', 'mini-daemon/plugins'];
const UI_DIR = 'docs/ui';

function walk(dir, accept, out = []) {
  if (!existsSync(dir)) return out;
  for (const name of readdirSync(dir)) {
    if (name === 'target' || name === 'node_modules' || name.startsWith('.')) continue;
    const full = join(dir, name);
    const st = statSync(full);
    if (st.isDirectory()) walk(full, accept, out);
    else if (accept(full)) out.push(full);
  }
  return out;
}

const rel = p => relative(ROOT, p).split('\\').join('/');
const read = p => readFileSync(p, 'utf8');

// Production-only scanner view: test modules and test targets are not runtime code.
function productionRustFiles(dir) {
  return walk(join(ROOT, dir), f =>
    f.endsWith('.rs') &&
    !f.includes('/tests/') &&
    !f.endsWith('/tests.rs') &&
    !f.endsWith('_tests.rs') &&
    !f.endsWith('/build.rs') &&
    !f.endsWith('/gate_scanner.rs'),
  );
}

function productionRustText(file) {
  const raw = read(file);
  const testIdx = raw.search(/\r?\n#\[cfg\(test\)\]/);
  return testIdx === -1 ? raw : raw.slice(0, testIdx);
}

// R3 — silent error swallowing on authoritative paths (`let _ =` / `.catch(() => {})`).
// Each hit is attributed to its owning file so the ratchet is per-file, not a global count.
function scanSwallow() {
  const hits = {};
  const rustFiles = RUST_CRATE_DIRS.flatMap(d => productionRustFiles(d));
  for (const file of rustFiles) {
    const text = productionRustText(file);
    const count = (text.match(/let\s+_\s*=/g) || []).length;
    if (count > 0) hits[rel(file)] = count;
  }
  const uiFiles = walk(join(ROOT, UI_DIR), f => f.endsWith('.js'));
  for (const file of uiFiles) {
    const count = (read(file).match(/\.catch\(\s*\(\s*\)\s*=>/g) || []).length;
    if (count > 0) hits[rel(file)] = (hits[rel(file)] || 0) + count;
  }
  return hits;
}

// R9 / R10 — reachable panics in production sources (`panic!` / `unreachable!` / `todo!`).
// `unwrap`/`expect` are not scanned here: they are covered by the compiler gate and clippy.
function scanPanics() {
  const hits = {};
  const rustFiles = RUST_CRATE_DIRS.flatMap(d => productionRustFiles(d));
  for (const file of rustFiles) {
    const count = (productionRustText(file).match(/\b(panic!|unreachable!|todo!|unimplemented!)/g) || []).length;
    if (count > 0) hits[rel(file)] = count;
  }
  return hits;
}

// R13 — `#[allow(...)]` debt. Counted per file so a suppression cannot be quietly relocated.
function scanAllows() {
  const hits = {};
  const rustFiles = RUST_CRATE_DIRS.flatMap(d => productionRustFiles(d));
  for (const file of rustFiles) {
    const count = (productionRustText(file).match(/#\[allow\(/g) || []).length;
    if (count > 0) hits[rel(file)] = count;
  }
  return hits;
}

// R6 — runtime filesystem effects. Each writing file is an effector that must be declared; the
// generated inventory doc is the audit surface for "who writes to disk from the runtime".
function scanFsEffects() {
  const hits = {};
  const runtimeDirs = ['crates/ha-runtime/src', 'mini-daemon/crates/mini-skeleton/src'];
  const runtimeFiles = runtimeDirs.flatMap(dir =>
    walk(join(ROOT, dir), f =>
      f.endsWith('.rs') && !f.includes('/tests/') && !f.endsWith('/tests.rs') && !f.endsWith('_tests.rs'),
    ),
  );
  const writePattern = /\b(fs::write|fs::create_dir_all|fs::remove_file|fs::remove_dir_all|fs::rename|fs::copy|OpenOptions|File::create)\b/g;
  for (const file of runtimeFiles) {
    const count = (productionRustText(file).match(writePattern) || []).length;
    if (count > 0) hits[rel(file)] = count;
  }
  return hits;
}

// R14 — supply chain: every git dependency must be pinned to a full immutable rev.
function scanGitDeps() {
  const problems = [];
  const manifests = [
    'Cargo.toml',
    'mini-daemon/Cargo.toml',
    ...walk(join(ROOT, 'crates'), f => f.endsWith('Cargo.toml')),
    ...walk(join(ROOT, 'mini-daemon/crates'), f => f.endsWith('Cargo.toml')),
    ...walk(join(ROOT, 'mini-daemon/plugins'), f => f.endsWith('Cargo.toml')),
  ].map(p =>
    typeof p === 'string' && p.startsWith('/') ? p : join(ROOT, p),
  );
  for (const manifest of manifests) {
    if (!existsSync(manifest)) continue;
    for (const line of read(manifest).split('\n')) {
      if (!line.includes('git =')) continue;
      if (/\bbranch\s*=|\btag\s*=|\bpath\s*=/.test(line)) {
        problems.push(`${rel(manifest)}: mutable git dependency (branch/tag/path): ${line.trim()}`);
      } else if (!/rev\s*=\s*"[0-9a-f]{40}"/.test(line)) {
        problems.push(`${rel(manifest)}: git dependency without a full 40-hex rev: ${line.trim()}`);
      }
    }
  }
  return problems;
}

function writeFsEffectorDoc(effects) {
  const rows = Object.entries(effects)
    .sort((a, b) => a[0].localeCompare(b[0]))
    .map(([file, count]) => `| \`${file}\` | ${count} |`)
    .join('\n');
  const body = `# Runtime filesystem effectors (generated)

Generated by \`node scripts/quality-gates.mjs --update\` (audit item R6). Every file listed here
performs a direct filesystem mutation from the runtime layer. The list is a ratchet: adding a new
effector fails the gate until this table is regenerated in the same commit, which forces the author
to justify why the write does not belong to a store/IO shell instead.

| File | Direct write sites |
| --- | --- |
${rows}
`;
  mkdirSync(dirname(join(ROOT, FS_EFFECTORS_DOC)), { recursive: true });
  writeFileSync(join(ROOT, FS_EFFECTORS_DOC), body);
}

function loadBaseline() {
  const path = join(ROOT, BASELINE_PATH);
  if (!existsSync(path)) return null;
  return JSON.parse(read(path));
}

function compare(name, current, baseline, failures) {
  const base = baseline[name] || {};
  for (const [file, count] of Object.entries(current)) {
    const allowed = base[file] ?? 0;
    if (count > allowed) {
      failures.push(`${name}: ${file} has ${count} (baseline ${allowed}) — new violation, not a silent exception`);
    }
  }
}

function summarize(name, current) {
  const total = Object.values(current).reduce((a, b) => a + b, 0);
  console.log(`  ${name}: ${total} sites across ${Object.keys(current).length} files`);
}

function main() {
  const args = new Set(process.argv.slice(2));
  const update = args.has('--update');
  const current = {
    swallow: scanSwallow(),
    panics: scanPanics(),
    allows: scanAllows(),
    fsEffects: scanFsEffects(),
  };
  const depProblems = scanGitDeps();

  console.log('[quality] inventory');
  for (const [name, value] of Object.entries(current)) summarize(name, value);
  console.log(`  gitDeps: ${depProblems.length} problem(s)`);

  if (args.has('--report')) {
    for (const [name, value] of Object.entries(current)) {
      for (const [file, count] of Object.entries(value)) console.log(`${name}\t${count}\t${file}`);
    }
    for (const p of depProblems) console.log(`gitDeps\t${p}`);
    return 0;
  }

  if (update) {
    const payload = { generatedAt: new Date().toISOString().slice(0, 10), ...current };
    mkdirSync(dirname(join(ROOT, BASELINE_PATH)), { recursive: true });
    writeFileSync(join(ROOT, BASELINE_PATH), `${JSON.stringify(payload, null, 2)}\n`);
    writeFsEffectorDoc(current.fsEffects);
    console.log(`[quality] baseline written to ${BASELINE_PATH}`);
    if (depProblems.length > 0) {
      console.error('[quality] git dependency problems are never baselined:');
      for (const p of depProblems) console.error(`  - ${p}`);
      return 1;
    }
    return 0;
  }

  const baseline = loadBaseline();
  if (!baseline) {
    console.error(`[quality] missing ${BASELINE_PATH}; refusing to treat an unknown baseline as pass.`);
    return 1;
  }
  const failures = [];
  for (const [name, value] of Object.entries(current)) compare(name, value, baseline, failures);
  for (const p of depProblems) failures.push(`gitDeps: ${p}`);
  try {
    const bedrockManifest = validateManifestEntries(ROOT);
    for (const relPath of bedrockManifest.missing) {
      failures.push(`slowBedrock: missing manifest entry ${relPath}`);
    }
  } catch (err) {
    failures.push(`slowBedrock: ${err instanceof Error ? err.message : String(err)}`);
  }

  const permToolResult = runPermissionToolGate({ root: ROOT, all: true });
  if (!permToolResult.ok) {
    for (const v of permToolResult.violations) failures.push(`permissionToolGate: ${v}`);
  }

  if (failures.length > 0) {
    console.error(`[quality] FAILED with ${failures.length} violation(s):`);
    for (const f of failures) console.error(`  - ${f}`);
    return 1;
  }
  console.log('[quality] ok — no new silent-swallow / panic / allow / fs-effector / git-dependency / slow-bedrock / permission-tool-gate violations');
  return 0;
}

process.exit(main());