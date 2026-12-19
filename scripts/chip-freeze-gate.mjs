#!/usr/bin/env node
// Dynamic chip freeze gate: delegates to AppSDK `chip-change-gate check`,
// which resolves controlled files from live `chip-netlist` file_index and
// enforces the Red -> Bug -> Green receipt lifecycle. No hardcoded regex.

import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');

function gateBin() {
  return process.env.CHIP_CHANGE_GATE_BIN || `${process.env.HOME}/.local/bin/chip-change-gate`;
}

export function buildCheckArgs({ root = REPO_ROOT, stamped = false, range = '', files = [], message = '', messageFile = '', receipt = '' } = {}) {
  const args = ['check', '--root', root];
  if (range) args.push('--range', range);
  else if (files.length > 0) args.push('--files', ...files);
  else if (stamped) args.push('--staged');
  if (message) args.push('--commit-msg', message);
  if (messageFile) args.push('--commit-msg-file', messageFile);
  const resolvedReceipt = receipt || process.env.CHIP_CHANGE_RECEIPT || resolve(root, '.ha-scratch', 'chip-change-receipt.json');
  if (existsSync(resolvedReceipt)) args.push('--receipt', resolvedReceipt);
  return args;
}

export function runChipChangeGate(opts = {}) {
  const res = spawnSync(gateBin(), buildCheckArgs(opts), { encoding: 'utf8' });
  return {
    status: res.status ?? 1,
    stdout: res.stdout || '',
    stderr: res.stderr || (res.error ? String(res.error.message || res.error) : ''),
  };
}

function parseCliArgs(argv) {
  const opts = { stamped: false, base: null, files: [], message: '', messageFile: '' };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === '--staged') opts.stamped = true;
    else if (a === '--base') opts.base = argv[++i] ?? 'origin/main';
    else if (a.startsWith('--base=')) opts.base = a.slice(7);
    else if (a === '--files') opts.files = (argv[++i] ?? '').split(',').map((x) => x.trim()).filter(Boolean);
    else if (a.startsWith('--files=')) opts.files = a.slice(8).split(',').map((x) => x.trim()).filter(Boolean);
    else if (a === '--message') opts.message = argv[++i] ?? '';
    else if (a.startsWith('--message=')) opts.message = a.slice(10);
    else if (a === '--message-file') opts.messageFile = argv[++i] ?? '';
    else throw new Error(`Unknown argument: ${a}`);
  }
  return opts;
}

const isMainModule = Boolean(process.argv[1]) && import.meta.url === pathToFileURL(resolve(process.argv[1])).href;
if (isMainModule) {
  try {
    const o = parseCliArgs(process.argv.slice(2));
    const res = runChipChangeGate({
      stamped: o.stamped,
      range: o.base ? `${o.base}...HEAD` : '',
      files: o.files,
      message: o.message,
      messageFile: o.messageFile,
    });
    if (res.stdout) process.stdout.write(res.stdout);
    if (res.stderr) process.stderr.write(res.stderr);
    process.exitCode = res.status;
  } catch (err) {
    console.error(err instanceof Error ? err.message : String(err));
    process.exitCode = 1;
  }
}
