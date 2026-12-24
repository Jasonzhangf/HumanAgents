#!/usr/bin/env node
// Ablation measurement baseline: code-size and test-ratio snapshot for HumanAgent.
// Usage: node scripts/ablation-baseline.mjs [--json]
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';

const jsonMode = process.argv.includes('--json');
const tracked = execFileSync('git', ['ls-files'], { encoding: 'utf8' })
  .split('\n')
  .filter(Boolean);

const isSource = (f) => /\.(rs|mjs|js|ts|tsx|css|html|sh)$/.test(f);
const isRust = (f) => f.endsWith('.rs');
const groups = new Map();
let rustTotal = 0;
let rustTest = 0;
let otherTotal = 0;

const countLines = (file) => {
  const text = readFileSync(file, 'utf8');
  return text.endsWith('\n') ? text.split('\n').length - 1 : text.split('\n').length;
};

// Approximate test lines: files under `/tests/` plus inline `#[cfg(test)]` blocks.
const rustTestLines = (file) => {
  if (/\/tests\//.test(file)) return countLines(file);
  const lines = readFileSync(file, 'utf8').split('\n');
  let test = 0;
  let i = 0;
  while (i < lines.length) {
    if (/^\s*#\[cfg\(test\)\]/.test(lines[i])) {
      let j = i;
      let depth = 0;
      let started = false;
      while (j < lines.length) {
        depth += (lines[j].match(/\{/g) || []).length - (lines[j].match(/\}/g) || []).length;
        if (lines[j].includes('{')) started = true;
        j += 1;
        if (started && depth <= 0) break;
      }
      test += j - i;
      i = j;
    } else {
      i += 1;
    }
  }
  return test;
};

const files = [];
for (const file of tracked) {
  if (!isSource(file)) continue;
  const lines = countLines(file);
  if (isRust(file)) {
    const tests = rustTestLines(file);
    rustTotal += lines;
    rustTest += tests;
    groups.set(file.split('/').slice(0, 2).join('/'), (groups.get(file.split('/').slice(0, 2).join('/')) || 0) + lines);
    files.push({ file, lines, tests });
  } else {
    otherTotal += lines;
  }
}

const rustProd = rustTotal - rustTest;
const payload = {
  generatedAt: new Date().toISOString(),
  rust: {
    total: rustTotal,
    productionApprox: rustProd,
    testsApprox: rustTest,
    target50pct: Math.ceil(rustTotal * 0.5),
    remainingToTarget: Math.max(0, rustTotal - Math.ceil(rustTotal * 0.5)),
  },
  otherSource: otherTotal,
  crates: [...groups.entries()]
    .filter(([k]) => k.startsWith('crates/'))
    .map(([crate, lines]) => ({ crate, lines }))
    .sort((a, b) => b.lines - a.lines),
  topFiles: files.sort((a, b) => b.lines - a.lines).slice(0, 15),
};

if (jsonMode) {
  console.log(JSON.stringify(payload, null, 2));
} else {
  const pct = (n, d) => ((n / d) * 100).toFixed(1) + '%';
  console.log(`Rust total: ${rustTotal} (production≈${rustProd} / ${pct(rustProd, rustTotal)}, tests≈${rustTest})`);
  console.log(`Other source: ${otherTotal}`);
  console.log(`50% target: ≤${payload.rust.target50pct} lines (need to remove ${payload.rust.remainingToTarget})`);
  console.log('\nCrates:');
  for (const c of payload.crates) console.log(`  ${String(c.lines).padStart(7)}  ${c.crate}`);
  console.log('\nTop files:');
  for (const f of payload.topFiles) {
    console.log(`  ${String(f.lines).padStart(6)}  (test≈${String(f.tests).padStart(5)})  ${f.file}`);
  }
}