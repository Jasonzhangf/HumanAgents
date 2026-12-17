#!/usr/bin/env node

import { execFileSync } from 'node:child_process';
import { readFileSync, realpathSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const CHIP_FILE_PATTERNS = [
  /^crates\/ha-operators\/src\/subjects\/.+\.rs$/,
  /^crates\/ha-operators\/src\/fsm\/.*table.*\.rs$/,
  /^crates\/ha-config\/src\/.*_table\.rs$/,
];

const TEST_FILE_PATTERNS = [
  /(^|\/)tests\//,
  /_test\.rs$/,
  /\.test\.mjs$/,
];

const BUG_ID_REGEX = /(?:^|[^A-Za-z0-9_])(BUG[-_][A-Za-z0-9_-]+|#\d+)\b/i;
const ROOT_CAUSE_LAYER_REGEX = /(root[-_ ]?cause|layer|根因)\s*[:：=]\s*(fsm|operator|dag|状态机|算子)/i;

function normalizeRepoPath(filePath) {
  return String(filePath || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^\.\//, '');
}

export function isChipOrTableFile(filePath) {
  const normalized = normalizeRepoPath(filePath);
  if (!normalized) return false;
  return CHIP_FILE_PATTERNS.some((pattern) => pattern.test(normalized));
}

export function isTestFile(filePath) {
  const normalized = normalizeRepoPath(filePath);
  if (!normalized) return false;
  return TEST_FILE_PATTERNS.some((pattern) => pattern.test(normalized));
}

export function evaluateChipFreezeGate({
  changedFiles = [],
  commitMessage = '',
  hasInlineChipTests = false,
} = {}) {
  const normalizedFiles = changedFiles.map(normalizeRepoPath).filter(Boolean);
  const touchedChipFiles = normalizedFiles.filter(isChipOrTableFile);

  if (touchedChipFiles.length === 0) {
    return {
      ok: true,
      status: 'skipped_no_chip_change',
      violations: [],
      touchedChipFiles: [],
    };
  }

  const violations = [];
  const hasCoChangedTestFile = normalizedFiles.some(isTestFile);

  if (!hasCoChangedTestFile && hasInlineChipTests !== true) {
    violations.push('CO_CHANGE_TEST_REQUIRED');
  }

  const message = String(commitMessage || '');
  if (!BUG_ID_REGEX.test(message)) {
    violations.push('BUG_ID_REQUIRED');
  }

  if (!ROOT_CAUSE_LAYER_REGEX.test(message)) {
    violations.push('ROOT_CAUSE_LAYER_REQUIRED');
  }

  return {
    ok: violations.length === 0,
    status: violations.length === 0 ? 'passed' : 'blocked',
    violations,
    touchedChipFiles,
  };
}

function runGit(args) {
  return execFileSync('git', args, { encoding: 'utf8' }).trimEnd();
}

function detectInlineChipTestsFromDiff(diffArgs, touchedChipFiles) {
  if (touchedChipFiles.length === 0) return false;
  const diff = runGit([...diffArgs, '-U5', '--', ...touchedChipFiles]);
  const lines = diff.split(/\r?\n/);
  let inCfgTestBlock = false;

  for (const line of lines) {
    if (line.startsWith('@@')) {
      inCfgTestBlock = /#\[cfg\(test\)\]|\bmod tests\b/.test(line);
      continue;
    }
    if (line.startsWith('+++') || line.startsWith('---')) continue;
    if (/^[ +].*#\[cfg\(test\)\]/.test(line)) {
      inCfgTestBlock = true;
    }
    if (line.startsWith('+')) {
      if (/#\[cfg\(test\)\]/.test(line) || /#\[test\]/.test(line) || inCfgTestBlock) {
        return true;
      }
    }
  }
  return false;
}

function parseCliArgs(argv) {
  const opts = {
    base: null,
    staged: false,
    files: null,
    message: null,
    messageFile: null,
    inlineTests: false,
  };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--staged') {
      opts.staged = true;
    } else if (arg === '--inline-tests') {
      opts.inlineTests = true;
    } else if (arg === '--base') {
      opts.base = argv[++i] ?? '';
    } else if (arg.startsWith('--base=')) {
      opts.base = arg.slice('--base='.length);
    } else if (arg === '--files') {
      opts.files = argv[++i] ?? '';
    } else if (arg.startsWith('--files=')) {
      opts.files = arg.slice('--files='.length);
    } else if (arg === '--message') {
      opts.message = argv[++i] ?? '';
    } else if (arg.startsWith('--message=')) {
      opts.message = arg.slice('--message='.length);
    } else if (arg === '--message-file') {
      opts.messageFile = argv[++i] ?? '';
    } else if (arg.startsWith('--message-file=')) {
      opts.messageFile = arg.slice('--message-file='.length);
    } else if (arg === '--help' || arg === '-h') {
      opts.help = true;
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return opts;
}

function runCli(argv) {
  const opts = parseCliArgs(argv);
  if (opts.help) {
    console.log(
      'Usage: node scripts/chip-freeze-gate.mjs [--base <ref> | --staged | --files a,b] [--message "..."] [--message-file <path>] [--inline-tests]',
    );
    return 0;
  }

  let changedFiles = [];
  let hasInlineChipTests = opts.inlineTests;
  let commitMessage = opts.message ?? '';

  if (opts.messageFile) {
    commitMessage = readFileSync(opts.messageFile, 'utf8');
  }

  if (opts.files !== null) {
    changedFiles = opts.files
      .split(',')
      .map((item) => item.trim())
      .filter(Boolean);
  } else if (opts.staged) {
    const out = runGit(['diff', '--cached', '--name-only']);
    changedFiles = out ? out.split(/\r?\n/).filter(Boolean) : [];
    const touchedChipFiles = changedFiles.map(normalizeRepoPath).filter(isChipOrTableFile);
    if (!hasInlineChipTests) {
      hasInlineChipTests = detectInlineChipTestsFromDiff(['diff', '--cached'], touchedChipFiles);
    }
  } else {
    const baseRef = opts.base || 'origin/main';
    const range = `${baseRef}...HEAD`;
    const out = runGit(['diff', '--name-only', range]);
    changedFiles = out ? out.split(/\r?\n/).filter(Boolean) : [];
    const touchedChipFiles = changedFiles.map(normalizeRepoPath).filter(isChipOrTableFile);
    if (!hasInlineChipTests) {
      hasInlineChipTests = detectInlineChipTestsFromDiff(['diff', range], touchedChipFiles);
    }
    if (!commitMessage) {
      commitMessage = runGit(['log', '--format=%B', `${baseRef}..HEAD`]);
    }
  }

  const result = evaluateChipFreezeGate({
    changedFiles,
    commitMessage,
    hasInlineChipTests,
  });

  if (result.ok) {
    console.log(JSON.stringify(result));
    return 0;
  }

  console.error(JSON.stringify(result));
  return 1;
}

const isMainModule =
  Boolean(process.argv[1]) &&
  import.meta.url === pathToFileURL(realpathSync(resolve(process.argv[1]))).href;

if (isMainModule) {
  try {
    process.exitCode = runCli(process.argv.slice(2));
  } catch (err) {
    console.error(err instanceof Error ? err.message : String(err));
    process.exitCode = 1;
  }
}
