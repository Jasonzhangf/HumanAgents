import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { isDeepStrictEqual } from 'node:util';
import { join, resolve } from 'node:path';

const PREFIX = 'appsdk-feature:';
const FEATURE_ID = /(?<![A-Za-z0-9._-])FEAT-[A-Za-z0-9][A-Za-z0-9._-]*/g;
const BUG_ID = /(?<![A-Za-z0-9._-])BUG-[A-Za-z0-9][A-Za-z0-9._-]*/g;
const STRICT = ['--require-registry', '--enforce-reuse', '--enforce-zero-branch'];

const git = (root, args) => execFileSync('git', ['--no-optional-locks', ...args], {
  cwd: root, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'],
});

function result(cmd, args, root) {
  const out = spawnSync(cmd, args, { cwd: root, encoding: 'utf8' });
  return { status: out.status ?? 1, stdout: out.stdout || '', stderr: out.stderr || out.error?.message || '' };
}

function fail(code) {
  throw new Error(code);
}

function readMessageFile(path) {
  try {
    return readFileSync(path, 'utf8');
  } catch {
    fail(`FEATURE_MESSAGE_FILE_UNREADABLE: cannot read commit message file ${path}`);
  }
}

function featureBase(root, ref) {
  const target = git(root, ['rev-parse', '--verify', '--end-of-options', `${ref}^{commit}`]).trim();
  return git(root, ['merge-base', target, 'HEAD']).trim();
}

// Route from the candidate ledger, never from unstaged edits. Only the
// installed gate validates registration, coverage and proof.
function declarations(root, range) {
  const ledger = '.appsdk/requirements.json';
  const tracked = range ? ['ls-tree', '--name-only', 'HEAD', '--', ledger] : ['ls-files', '--', ledger];
  if (!git(root, tracked).trim()) return [];
  const { changes } = JSON.parse(git(root, ['show', `${range ? 'HEAD' : ''}:${ledger}`]));
  const latest = new Map(changes.map(({ result }) => [result.requirement_id, result]));
  return [...latest.values()].filter(({ status }) => status === 'active').flatMap(({ requirement_id, text }) =>
    text.split(/\r?\n/).map((line) => line.trim()).filter((line) => line.startsWith(PREFIX))
      .map((line) => {
        const row = JSON.parse(line.slice(PREFIX.length));
        return { ...row, requirement_id };
      }));
}

function intersecting(rows, changed) {
  return Object.fromEntries(rows.filter(({ files }) => files.some((file) => changed.has(file)))
    .map(({ feature_id, requirement_id, files, acceptance_cmd }) => [feature_id, {
      requirement_id, files: [...files].sort(), acceptance_cmd,
    }]));
}

function route(root, { base, range, files, message, prepareFeature }) {
  const rows = declarations(root, range);
  const explicit = prepareFeature || Boolean(message.match(FEATURE_ID));
  if (!explicit && rows.length === 0) return null;
  const ref = base || 'refs/remotes/origin/main';
  const chosen = featureBase(root, ref);
  const endpoint = range ? 'HEAD' : git(root, ['write-tree']).trim();
  const paths = git(root, ['diff', '--no-renames', '--name-only', '-z', chosen, endpoint, '--']);
  const changed = new Set([...paths.split('\0').filter(Boolean), ...files]);
  const features = intersecting(rows, changed);
  if (!explicit && Object.keys(features).length === 0) return null;
  if ([...changed].some((file) => /^\.appsdk\/chip-change-receipt.*\.json$/.test(file))) fail('FEATURE_MIXED_MODE');
  return { base: chosen, features };
}

function checkFeatureMode(root, opts, candidate) {
  const { range, files, message, staged, prepareFeature, ci } = opts;
  if (message.match(BUG_ID)?.length) fail('FEATURE_MIXED_MODE');
  if (range) fail('FEATURE_STAGED_ONLY: FEATURE_RANGE_UNSUPPORTED');
  if (!staged || files.length > 0 || ci) fail('FEATURE_STAGED_ONLY');
  const ids = Object.keys(candidate.features).sort();
  const mentioned = new Set(message.match(FEATURE_ID) || []);
  if (ids.length === 0) fail('NO_ACTIVE_FEATURE');
  if (!message.trim() || !ids.every((id) => mentioned.has(id))) fail('COMMIT_MSG_MISSING_FEATURE_ID');
  const receipt = git(root, ['rev-parse', '--git-path', 'feature-receipt.json']).trim();
  const absoluteReceipt = resolve(root, receipt);
  const gateBin = join(homedir(), '.local', 'bin', 'chip-change-gate');
  if (prepareFeature) {
    const common = ['--root', root, '--base', candidate.base, '--receipt', absoluteReceipt];
    const steps = [
      ...ids.map((id) => ['record-feature', ...common, '--feature-id', id,
        '--requirement-id', candidate.features[id].requirement_id, '--files', ...candidate.features[id].files]),
      ...ids.map((id) => ['verify-feature', ...common, '--feature-id', id,
        '--acceptance-cmd', candidate.features[id].acceptance_cmd]),
    ];
    for (const args of steps) {
      const recorded = result(gateBin, args, root);
      if (recorded.status !== 0) return recorded;
    }
  } else if (!existsSync(absoluteReceipt)) {
    fail('FEATURE_RECEIPT_REQUIRED');
  }
  const checked = result(gateBin, [
    'check', '--root', root, '--base', candidate.base, '--staged', '--receipt', absoluteReceipt,
    ...STRICT, '--commit-msg', message,
  ], root);
  if (checked.status !== 0) return checked;
  let verdict;
  try { verdict = JSON.parse(checked.stdout); } catch { verdict = null; }
  if (!verdict || verdict.ok !== true || verdict.gate !== 'pass_feature_verified' ||
      !Array.isArray(verdict.feature_ids) || !isDeepStrictEqual([...verdict.feature_ids].sort(), ids)) {
    fail(`FEATURE_VERDICT_REQUIRED: expected pass_feature_verified for ${ids.join(', ')}; got ${checked.stdout}`);
  }
  return checked;
}

export function runFeatureGate({ root, base, range, files = [], message = '', messageFile, staged = false, prepareFeature = false, receipt = '' }) {
  root = resolve(root);
  const envMessageFile = process.env.CHIP_FEATURE_MESSAGE_FILE;
  // Git's actual final message is authoritative. The environment file is
  // only a hint for pre-commit dispatch, which does not receive Git's $1.
  const explicitFile = (messageFile && messageFile !== '/dev/null' ? messageFile : '') || envMessageFile;
  const supplied = message || (explicitFile ? readMessageFile(explicitFile) : '');
  const candidate = route(root, { base, range, files, message: supplied, prepareFeature });
  if (!candidate) return null;
  if (message && messageFile) fail('FEATURE_MIXED_MODE');
  if (receipt || process.env.CHIP_CHANGE_RECEIPT) fail('FEATURE_RECEIPT_OVERRIDE');
  return checkFeatureMode(root, {
    base, range, files, message: supplied, staged, prepareFeature,
    ci: Boolean(process.env.CI || process.env.GITHUB_ACTIONS),
  }, candidate);
}
