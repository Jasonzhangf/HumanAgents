#!/usr/bin/env node
// Slow-Evolution Bedrock change gate (Tier 1 sealed kernel protection).
//
// Reads `config/slow-evolution-bedrock.json` and rejects modifications to any
// manifest-protected file OR any file containing the `// @evolution:slow-bedrock`
// marker unless either:
//   1. Commit message / override contains a defect ID matching `bugPattern` (BUG-...), OR
//   2. `BEDROCK_DEFECT_APPROVED=1` is explicitly set in the environment.
//
// Usage:
//   node scripts/slow-evolution-gate.mjs --staged [--message "..."]
//   node scripts/slow-evolution-gate.mjs --base origin/main [--message-file path]
//   node scripts/slow-evolution-gate.mjs --files a.rs,b.rs [--message "..."]
//   node scripts/slow-evolution-gate.mjs --check-manifest [--root dir]

import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const SCRIPT_REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const MANIFEST_REL = 'config/slow-evolution-bedrock.json';

export function normalizeRel(rel) {
  return String(rel || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^\.\//, '');
}

function expandBraces(pattern) {
  const match = /\{([^{}]+)\}/.exec(pattern);
  if (!match) return [pattern];
  const prefix = pattern.slice(0, match.index);
  const suffix = pattern.slice(match.index + match[0].length);
  const out = [];
  for (const part of match[1].split(',')) {
    out.push(...expandBraces(`${prefix}${part}${suffix}`));
  }
  return out;
}

export function globToRegExp(glob) {
  const normalized = normalizeRel(glob);
  const branches = expandBraces(normalized).map((branch) => {
    let re = '';
    for (let i = 0; i < branch.length; i += 1) {
      const ch = branch[i];
      if (ch === '*') {
        if (branch[i + 1] === '*') {
          if (branch[i + 2] === '/') {
            re += '(?:.*/)?';
            i += 2;
          } else {
            re += '.*';
            i += 1;
          }
        } else {
          re += '[^/]*';
        }
      } else if (ch === '?') {
        re += '[^/]';
      } else if (/[.+^${}()|[\]\\]/.test(ch)) {
        re += `\\${ch}`;
      } else {
        re += ch;
      }
    }
    return re;
  });
  return new RegExp(`^(?:${branches.join('|')})$`);
}

export function loadManifest(root = SCRIPT_REPO_ROOT) {
  const manifestPath = resolve(root, MANIFEST_REL);
  if (!existsSync(manifestPath)) {
    throw new Error(`Missing slow-evolution bedrock manifest: ${manifestPath}`);
  }
  const raw = JSON.parse(readFileSync(manifestPath, 'utf8'));
  const marker = String(raw.marker || '// @evolution:slow-bedrock');
  const approvalEnv = String(raw.approvalEnv || 'BEDROCK_DEFECT_APPROVED');
  const bugPattern = String(raw.bugPattern || '\\bBUG-[A-Za-z0-9_-]+\\b');
  const files = Array.isArray(raw.files) ? raw.files.map(normalizeRel).filter(Boolean) : [];
  const globs = Array.isArray(raw.globs) ? raw.globs.map(normalizeRel).filter(Boolean) : [];
  if (!marker || !approvalEnv || !bugPattern || (files.length === 0 && globs.length === 0)) {
    throw new Error(`Invalid slow-evolution bedrock manifest: ${manifestPath}`);
  }
  // Fail fast on invalid regex in manifest.
  new RegExp(bugPattern);
  return { marker, approvalEnv, bugPattern, files, globs, manifestPath };
}

function collectTouchedFiles(root, { staged = false, base = '', files = [] } = {}) {
  if (files.length > 0) {
    return Array.from(new Set(files.map(normalizeRel).filter(Boolean)));
  }
  const args = base
    ? ['diff', '--name-only', `${base}...HEAD`]
    : staged
      ? ['diff', '--cached', '--name-only']
      : ['diff', '--name-only', 'HEAD'];
  const res = spawnSync('git', args, { cwd: root, encoding: 'utf8' });
  if (res.status !== 0) {
    throw new Error(`git ${args.join(' ')} failed: ${(res.stderr || '').trim()}`);
  }
  return Array.from(new Set((res.stdout || '').split('\n').map(normalizeRel).filter(Boolean)));
}

function readGitRangeMessages(root, base) {
  if (!base) return '';
  const res = spawnSync('git', ['log', '--format=%B', `${base}...HEAD`], {
    cwd: root,
    encoding: 'utf8',
  });
  if (res.status !== 0) return '';
  return res.stdout || '';
}

function escapeRegExp(s) {
  return String(s).replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function fileHasMarker(root, rel, marker) {
  if (rel.endsWith('.md') || rel.endsWith('.json')) return false;
  const abs = resolve(root, rel);
  if (!existsSync(abs)) return false;
  try {
    const content = readFileSync(abs, 'utf8');
    // Match only a standalone directive line (e.g. `// @evolution:slow-bedrock`),
    // never prose or string literals that merely reference the marker name.
    const lineRe = new RegExp(`^\\s*${escapeRegExp(marker)}(?:\\s|$)`, 'm');
    return lineRe.test(content);
  } catch {
    return false;
  }
}

export function findBedrockMatches(root, touchedFiles, manifest) {
  const exactSet = new Set(manifest.files);
  const globRegexes = manifest.globs.map((g) => ({ glob: g, re: globToRegExp(g) }));
  const hits = [];
  for (const rawFile of touchedFiles) {
    const file = normalizeRel(rawFile);
    if (!file) continue;
    const reasons = [];
    if (exactSet.has(file)) reasons.push('manifest:file');
    for (const { glob, re } of globRegexes) {
      if (re.test(file)) {
        reasons.push(`manifest:glob(${glob})`);
        break;
      }
    }
    if (reasons.length === 0 && fileHasMarker(root, file, manifest.marker)) {
      reasons.push(`marker:${manifest.marker}`);
    }
    if (reasons.length > 0) {
      hits.push({ file, reasons });
    }
  }
  return hits;
}

export function validateManifestEntries(root = SCRIPT_REPO_ROOT) {
  const manifest = loadManifest(root);
  const missing = manifest.files.filter((rel) => !existsSync(resolve(root, rel)));
  return { ok: missing.length === 0, manifest, missing };
}

export function evaluateSlowEvolution({
  root = SCRIPT_REPO_ROOT,
  staged = false,
  base = '',
  files = [],
  message = '',
  messageFile = '',
  env = process.env,
} = {}) {
  const manifest = loadManifest(root);
  const touchedFiles = collectTouchedFiles(root, { staged, base, files });
  const hits = findBedrockMatches(root, touchedFiles, manifest);
  if (hits.length === 0) {
    return { ok: true, reason: 'no_bedrock_files', hits: [], touchedFiles, manifest };
  }
  if (env[manifest.approvalEnv] === '1') {
    return { ok: true, reason: 'env_approved', hits, touchedFiles, manifest };
  }
  let combinedMessage = String(message || '');
  if (messageFile && existsSync(resolve(root, messageFile))) {
    combinedMessage += `\n${readFileSync(resolve(root, messageFile), 'utf8')}`;
  }
  if (!combinedMessage.trim() && base) {
    combinedMessage = readGitRangeMessages(root, base);
  }
  const bugRe = new RegExp(manifest.bugPattern);
  const bugMatch = bugRe.exec(combinedMessage);
  if (bugMatch) {
    return {
      ok: true,
      reason: 'bug_referenced',
      bugId: bugMatch[0],
      hits,
      touchedFiles,
      manifest,
    };
  }
  return {
    ok: false,
    reason: 'missing_defect_approval',
    hits,
    touchedFiles,
    manifest,
  };
}

function parseCliArgs(argv) {
  const opts = {
    staged: false,
    base: '',
    files: [],
    message: '',
    messageFile: '',
    root: SCRIPT_REPO_ROOT,
    checkManifest: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === '--staged') opts.staged = true;
    else if (a === '--check-manifest') opts.checkManifest = true;
    else if (a === '--base') opts.base = argv[++i] ?? 'origin/main';
    else if (a.startsWith('--base=')) opts.base = a.slice(7);
    else if (a === '--files') {
      const next = (argv[++i] ?? '').split(',').map((x) => x.trim()).filter(Boolean);
      opts.files.push(...next);
    } else if (a.startsWith('--files=')) {
      const next = a.slice(8).split(',').map((x) => x.trim()).filter(Boolean);
      opts.files.push(...next);
    } else if (a === '--message') opts.message = argv[++i] ?? '';
    else if (a.startsWith('--message=')) opts.message = a.slice(10);
    else if (a === '--message-file') opts.messageFile = argv[++i] ?? '';
    else if (a.startsWith('--message-file=')) opts.messageFile = a.slice(15);
    else if (a === '--root') opts.root = resolve(argv[++i] ?? SCRIPT_REPO_ROOT);
    else if (a.startsWith('--root=')) opts.root = resolve(a.slice(7));
    else throw new Error(`Unknown argument: ${a}`);
  }
  return opts;
}

const isMainModule =
  Boolean(process.argv[1]) && import.meta.url === pathToFileURL(resolve(process.argv[1])).href;

if (isMainModule) {
  try {
    const opts = parseCliArgs(process.argv.slice(2));
    if (opts.checkManifest) {
      const res = validateManifestEntries(opts.root);
      if (!res.ok) {
        console.error('[slow-bedrock] FAILED — missing manifest file entries:');
        for (const rel of res.missing) console.error(`  - ${rel}`);
        process.exitCode = 1;
      } else {
        console.log(
          `[slow-bedrock] manifest ok (${res.manifest.files.length} files, ${res.manifest.globs.length} globs)`,
        );
      }
    } else {
      const res = evaluateSlowEvolution(opts);
      if (res.ok) {
        if (res.reason === 'no_bedrock_files') {
          console.log('[slow-bedrock] ok — no Tier 1 slow-bedrock files modified');
        } else if (res.reason === 'env_approved') {
          console.log(
            `[slow-bedrock] ok — approved via ${res.manifest.approvalEnv}=1 (${res.hits.length} file(s))`,
          );
        } else if (res.reason === 'bug_referenced') {
          console.log(
            `[slow-bedrock] ok — defect ID ${res.bugId} referenced (${res.hits.length} file(s))`,
          );
        }
      } else {
        console.error(
          `[slow-bedrock] FAILED — ${res.hits.length} Tier 1 slow-bedrock file(s) modified without defect approval:`,
        );
        for (const hit of res.hits) {
          console.error(`  - ${hit.file} (${hit.reasons.join(', ')})`);
        }
        console.error('');
        console.error('Remediation:');
        console.error(
          `  1. Reference an explicit defect ID matching ${res.manifest.bugPattern} (e.g. BUG-proj-787818a8-0199) in your commit message / --message.`,
        );
        console.error(
          `  2. Or set ${res.manifest.approvalEnv}=1 only for an explicitly approved Bedrock defect fix.`,
        );
        console.error(
          '  3. After landing an approved Bedrock change, re-seal the immutable binary with: scripts/stage-ota-release.sh --seal-bedrock',
        );
        console.error(
          '  4. Prefer hot-reloadable BedrockTunables (runtime-settings.json), Tier 2 plugins, or Tier 3 skills/WasmOperators when no Bedrock defect exists.',
        );
        process.exitCode = 1;
      }
    }
  } catch (err) {
    console.error(`[slow-bedrock] ERROR: ${err instanceof Error ? err.message : String(err)}`);
    process.exitCode = 1;
  }
}
