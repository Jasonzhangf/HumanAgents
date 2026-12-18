#!/usr/bin/env node
// Clippy ratchet gate (audit R8).
//
// The workspace still carries a large, known clippy backlog. Running `-D warnings` today would
// simply turn CI red without removing a single defect, so clippy is enforced by a monotone
// baseline instead: warnings per crate may never grow, and the baseline may only be lowered by
// fixing warnings in the same commit that rewrites it.
//
//   node scripts/clippy-gate.mjs            # verify against baseline
//   node scripts/clippy-gate.mjs --update    # re-baseline (must accompany fixes)

import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync, existsSync, mkdirSync } from 'node:fs';
import { join, dirname } from 'node:path';

const ROOT = process.cwd();
const BASELINE = 'docs/architecture/clippy-baseline.json';

function runClippy() {
  // `cargo clippy` exits non-zero on warnings; the JSON stream still carries every diagnostic.
  const out = execFileSync(
    'cargo',
    ['clippy', '--workspace', '--all-targets', '--message-format=json', '--quiet'],
    { cwd: ROOT, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], maxBuffer: 1024 * 1024 * 512 },
  );
  return out;
}

function countWarnings(stream) {
  const counts = {};
  for (const line of stream.split('\n')) {
    if (!line.startsWith('{')) continue;
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      continue;
    }
    if (msg.reason !== 'compiler-message') continue;
    const diag = msg.message;
    if (!diag || diag.level !== 'warning') continue;
    // Attribute to the crate that owns the diagnostic (manifest_path is per-crate).
    const crate = (msg.manifest_path || '').split('/').slice(-2, -1)[0] || 'unknown';
    counts[crate] = (counts[crate] || 0) + 1;
  }
  return counts;
}

function main() {
  const update = process.argv.includes('--update');
  let stream;
  try {
    stream = runClippy();
  } catch (err) {
    // Non-zero exit is expected when warnings exist; keep stderr for real failures.
    if (err.stdout) stream = err.stdout;
    else {
      console.error(`[clippy-gate] clippy failed to run: ${err.message}`);
      return 1;
    }
  }
  const counts = countWarnings(stream);
  const total = Object.values(counts).reduce((a, b) => a + b, 0);
  console.log(`[clippy-gate] ${total} warning(s) across ${Object.keys(counts).length} crate(s)`);

  const path = join(ROOT, BASELINE);
  if (update) {
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(
      path,
      `${JSON.stringify({ generatedAt: new Date().toISOString().slice(0, 10), counts }, null, 2)}\n`,
    );
    console.log(`[clippy-gate] baseline written to ${BASELINE}`);
    return 0;
  }

  if (!existsSync(path)) {
    console.error(`[clippy-gate] missing ${BASELINE}; refusing to treat an unknown baseline as pass.`);
    return 1;
  }
  const baseline = JSON.parse(readFileSync(path, 'utf8')).counts || {};
  const failures = [];
  for (const [crate, count] of Object.entries(counts)) {
    const allowed = baseline[crate] ?? 0;
    if (count > allowed) failures.push(`${crate}: ${count} warnings (baseline ${allowed})`);
  }
  if (failures.length > 0) {
    console.error('[clippy-gate] FAILED — new clippy warnings:');
    for (const f of failures) console.error(`  - ${f}`);
    return 1;
  }
  console.log('[clippy-gate] ok — no crate exceeds its clippy baseline');
  return 0;
}

process.exit(main());