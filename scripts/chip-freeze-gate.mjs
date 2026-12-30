#!/usr/bin/env node
// Dynamic chip freeze gate: delegates to AppSDK `chip-change-gate check`,
// which resolves controlled files from live `chip-netlist` file_index and
// enforces the Red -> Bug -> Green receipt lifecycle. No hardcoded regex.

import { runFeatureGate } from './chip-feature-gate.mjs';

import { spawnSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');

export function gateBin() {
  if (process.env.CHIP_CHANGE_GATE_BIN) return process.env.CHIP_CHANGE_GATE_BIN;
  return resolve(REPO_ROOT, 'scripts', 'tools', 'chip-change-gate.py');
}

function normalizeRel(rel) {
  return String(rel || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^\.\//, '');
}

function collectTouchedFiles(root, { range = '', stamped = false, files = [] } = {}) {
  if (files.length > 0) {
    return files.map(normalizeRel).filter(Boolean);
  }
  const diffArgs = range
    ? ['diff', '--name-only', range]
    : stamped
      ? ['diff', '--cached', '--name-only']
      : ['diff', '--name-only', 'HEAD'];
  const diffRes = spawnSync('git', diffArgs, { cwd: root, encoding: 'utf8' });
  if (diffRes.status !== 0 || !diffRes.stdout) return [];
  return diffRes.stdout.split('\n').map(normalizeRel).filter(Boolean);
}

function scoreReceiptForFiles(absPath, touchedSet) {
  try {
    const data = JSON.parse(readFileSync(absPath, 'utf8'));
    if (!data || typeof data !== 'object') return null;
    const covered = Array.isArray(data.covered_files)
      ? data.covered_files.map(normalizeRel).filter(Boolean)
      : [];
    let overlap = 0;
    for (const rel of covered) {
      if (touchedSet.has(rel)) overlap += 1;
    }
    return {
      absPath,
      overlap,
      verified: data.phase === 'verified_green',
      ranAt: String(data.whitebox_green?.ran_at || data.blackbox_green?.ran_at || ''),
    };
  } catch {
    return null;
  }
}

function pickBestReceipt(candidates, { requireVerifiedAndOverlap = false } = {}) {
  const filtered = requireVerifiedAndOverlap
    ? candidates.filter((c) => c.verified && c.overlap > 0)
    : candidates;
  if (filtered.length === 0) return '';
  filtered.sort((a, b) => {
    if (b.overlap !== a.overlap) return b.overlap - a.overlap;
    if (b.verified !== a.verified) return (b.verified ? 1 : 0) - (a.verified ? 1 : 0);
    if (b.ranAt !== a.ranAt) return b.ranAt.localeCompare(a.ranAt);
    return b.absPath.localeCompare(a.absPath);
  });
  return filtered[0].absPath;
}

export function discoverCommittedReceipt(root, { range = '', stamped = false, files = [] } = {}) {
  const scratch = resolve(root, '.ha-scratch', 'chip-change-receipt.json');
  // CI range checks must bind evidence to the candidate diff; local scratch is
  // only a convenience for unstaged/stamped or explicit --files runs.
  if (!range && existsSync(scratch)) return scratch;
  const appsdkDir = resolve(root, '.appsdk');
  if (!existsSync(appsdkDir)) return '';

  const touchedFiles = collectTouchedFiles(root, { range, stamped, files });
  const touchedSet = new Set(touchedFiles);
  if (touchedSet.size === 0) return '';

  // Only receipts that are themselves part of this candidate change are valid.
  // Historical committed receipts are never reused for a later candidate.
  const diffCandidates = touchedFiles
    .filter((rel) => /^\.appsdk\/chip-change-receipt.*\.json$/.test(rel))
    .map((rel) => resolve(root, rel))
    .filter((abs) => existsSync(abs))
    .map((abs) => scoreReceiptForFiles(abs, touchedSet))
    .filter(Boolean);
  return pickBestReceipt(diffCandidates, { requireVerifiedAndOverlap: true });
}

export function buildCheckArgs({ root = REPO_ROOT, stamped = false, range = '', files = [], message = '', messageFile = '', receipt = '', runLive = true } = {}) {
  const args = ['check', '--root', root];
  if (range) args.push('--range', range);
  else if (files.length > 0) args.push('--files', ...files);
  else if (stamped) args.push('--staged');
  args.push('--require-registry', '--enforce-reuse', '--enforce-zero-branch');
  if (runLive) args.push('--run-live');
  if (message) args.push('--commit-msg', message);
  if (messageFile) args.push('--commit-msg-file', messageFile);
  const resolvedReceipt =
    receipt ||
    process.env.CHIP_CHANGE_RECEIPT ||
    discoverCommittedReceipt(root, { range, stamped, files });
  if (resolvedReceipt && existsSync(resolvedReceipt)) args.push('--receipt', resolvedReceipt);
  return args;
}

export function candidateCommitMessage(root, range) {
  if (!range) return '';
  const res = spawnSync('git', ['log', '--format=%B', range], { cwd: root, encoding: 'utf8' });
  if (res.status !== 0) return '';
  return res.stdout || '';
}

export function runChipChangeGate(opts = {}) {
  const feature = runFeatureGate({ root: opts.root || REPO_ROOT, base: opts.base,
    range: opts.range || '', files: opts.files || [], message: opts.message || '',
    messageFile: opts.messageFile || '', staged: opts.stamped || false,
    prepareFeature: opts.prepareFeature || false, receipt: opts.receipt || '' });
  if (feature) return feature;
  const range = opts.range || (opts.base ? `${opts.base}...HEAD` : '');
  const bugOpts = { ...opts, range, message: opts.message || candidateCommitMessage(opts.root || REPO_ROOT, range) };
  const res = spawnSync(gateBin(), buildCheckArgs(bugOpts), { encoding: 'utf8' });
  return {
    status: res.status ?? 1,
    stdout: res.stdout || '',
    stderr: res.stderr || (res.error ? String(res.error.message || res.error) : ''),
  };
}

function parseCliArgs(argv) {
  const opts = { stamped: false, base: null, files: [], message: '', messageFile: '', receipt: '', prepareFeature: false };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === '--staged') opts.stamped = true;
    else if (a === '--prepare-feature') opts.prepareFeature = true;
    else if (a === '--base') opts.base = argv[++i] ?? 'origin/main';
    else if (a.startsWith('--base=')) opts.base = a.slice(7);
    else if (a === '--files') opts.files = (argv[++i] ?? '').split(',').map((x) => x.trim()).filter(Boolean);
    else if (a.startsWith('--files=')) opts.files = a.slice(8).split(',').map((x) => x.trim()).filter(Boolean);
    else if (a === '--message') opts.message = argv[++i] ?? '';
    else if (a.startsWith('--message=')) opts.message = a.slice(10);
    else if (a === '--message-file') opts.messageFile = argv[++i] ?? '';
    else if (a === '--receipt') opts.receipt = argv[++i] ?? '';
    else if (a.startsWith('--receipt=')) opts.receipt = a.slice(10);
    else throw new Error(`Unknown argument: ${a}`);
  }
  return opts;
}

const isMainModule = Boolean(process.argv[1]) && import.meta.url === pathToFileURL(resolve(process.argv[1])).href;
if (isMainModule) {
  try {
    const o = parseCliArgs(process.argv.slice(2));
    const range = o.base && !o.stamped ? `${o.base}...HEAD` : '';
    const res = runChipChangeGate({
      stamped: o.stamped,
      base: o.base,
      range,
      files: o.files,
      message: o.message,
      messageFile: o.messageFile,
      receipt: o.receipt,
      prepareFeature: o.prepareFeature,
    });
    if (res.stdout) process.stdout.write(res.stdout);
    if (res.stderr) process.stderr.write(res.stderr);
    process.exitCode = res.status;
  } catch (err) {
    console.error(err instanceof Error ? err.message : String(err));
    process.exitCode = 1;
  }
}
