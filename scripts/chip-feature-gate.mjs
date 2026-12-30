import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { mkdirSync } from 'node:fs';
import { dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { join } from 'node:path';
import { isDeepStrictEqual } from 'node:util';

const LEDGER = '.appsdk/requirements.json';
const PREFIX = 'appsdk-feature:';
const FEATURE_ID = /(?<![A-Za-z0-9._-])FEAT-[A-Za-z0-9][A-Za-z0-9._-]*/g;
const upstream = 'refs/remotes/origin/main';
const git = (root, args, env) => execFileSync('git', ['--no-optional-locks', ...args], {
  cwd: root, env, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'],
});

function intersectingFeatures(root, source, changed) {
  const [path] = git(root, source === ':'
    ? ['ls-files', '--', LEDGER]
    : ['ls-tree', '--name-only', source.slice(0, -1), '--', LEDGER]).trim().split('\n');
  if (!path) return {};
  const { changes } = JSON.parse(git(root, ['show', `${source}${LEDGER}`]));
  // The ledger stores successive results, including updates and retirement.
  const latest = new Map(changes.map(({ result }) => [result.requirement_id, result]));
  const features = [...latest.values()].filter(({ status }) => status === 'active')
    .flatMap(({ requirement_id, text }) => text.split(/\r?\n/).map((line) => line.trim())
      .filter((line) => line.startsWith(PREFIX))
      .map((line) => ({ ...JSON.parse(line.slice(PREFIX.length)), requirement_id })));
  return Object.fromEntries(features.filter(({ files }) => files.some((file) => changed.has(file)))
    .map(({ feature_id, requirement_id, files, acceptance_cmd }) => [feature_id, {
      requirement_id, files: [...files].sort(), acceptance_cmd,
    }]));
}

function binding(root, ref, { staged = false } = {}) {
  const head = git(root, ['rev-parse', '--verify', 'HEAD']).trim();
  const target = git(root, ['rev-parse', '--verify', '--end-of-options', `${ref}^{commit}`]).trim();
  const base = git(root, ['merge-base', target, head]).trim();
  // Staged dispatch (pre-commit hook) binds the exact index tree; committed
  // candidate dispatch binds HEAD and requires an untouched index and checkout.
  if (staged) return { head, base, tree: git(root, ['write-tree']).trim() };
  const tree = git(root, ['rev-parse', `${head}^{tree}`]).trim();
  if (git(root, ['diff-index', '--cached', '--name-only', head, '--'])) {
    throw new Error('FEATURE_RANGE_INDEX_MISMATCH: index tree must equal HEAD tree');
  }
  if (git(root, ['status', '--porcelain=v1', '--untracked-files=all'])) {
    throw new Error('FEATURE_DIRTY_CHECKOUT: Feature dispatch requires a clean checkout');
  }
  return { head, base, tree };
}

export function runFeatureProtocol({ root, base, receipt, message = '', features }, invoke) {
  const ids = Object.keys(features).sort();
  const mentioned = new Set(message.match(FEATURE_ID));
  if (!message.trim() || !ids.every((id) => mentioned.has(id))) throw new Error('COMMIT_MSG_MISSING_FEATURE_ID');
  if (ids.length === 0) throw new Error('NO_ACTIVE_FEATURE');
  const common = ['--root', root, '--receipt', receipt, '--base', base];
  // Record every binding first: record-feature clears all prior results.
  const steps = [
    ...ids.map((id) => ['record-feature', ...common, '--feature-id', id,
      '--requirement-id', features[id].requirement_id, '--files', ...features[id].files]),
    ...ids.map((id) => ['verify-feature', ...common, '--feature-id', id,
      `--acceptance-cmd=${features[id].acceptance_cmd}`]),
    ['check', ...common, '--staged', '--run-live', '--require-registry', '--enforce-reuse',
      '--enforce-zero-branch', `--commit-msg=${message}`],
  ];
  let result;
  for (const args of steps) {
    result = invoke(args);
    if (result.status !== 0) return result;
  }
  const verdict = JSON.parse(result.stdout);
  if (verdict.ok !== true || verdict.gate !== 'pass_feature_verified' ||
      !Array.isArray(verdict.feature_ids) || !isDeepStrictEqual([...verdict.feature_ids].sort(), ids)) {
    throw new Error(`FEATURE_VERDICT_REQUIRED: expected pass_feature_verified for ${ids.join(', ')}; got ${result.stdout}`);
  }
  return result;
}

function project(root, { base, tree }, run) {
  const objects = git(root, ['rev-parse', '--path-format=absolute', '--git-path', 'objects']).trim();
  const format = git(root, ['rev-parse', '--show-object-format']).trim();
  // A hook can export GIT_INDEX_FILE. Never send the caller's Git-local
  // environment to tools operating on the projection.
  const local = new Set(git(root, ['rev-parse', '--local-env-vars']).trim().split('\n'));
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !local.has(key)));
  const tempRoot = '/Volumes/extension/tmp/humanagent';
  mkdirSync(tempRoot, { recursive: true });
  const projected = mkdtempSync(join(tempRoot, 'chip-feature-'));
  try {
    git(projected, ['init', '--quiet', `--object-format=${format}`], env);
    const gitDir = join(projected, '.git');
    writeFileSync(join(gitDir, 'objects', 'info', 'alternates'), `${objects}\n`);
    git(projected, ['update-ref', '--no-deref', 'HEAD', base], env);
    git(projected, ['read-tree', tree], env);
    git(projected, ['checkout-index', '--all'], env);
    return run(projected, join(gitDir, 'feature-receipt.json'), env);
  } finally {
    rmSync(projected, { recursive: true, force: true });
  }
}

function detectIntersection(root, range, files) {
  const changed = (scope) => new Set([...git(root, ['diff', '--no-renames', '--name-only', '-z', scope, '--'])
    .split('\0').filter(Boolean), ...files]);
  const touched = changed(range || '--cached');
  if (Object.keys(intersectingFeatures(root, range ? 'HEAD:' : ':', touched)).length) return true;
  // A plain staged invocation can also verify an already committed candidate.
  // If there are pending changes, use the staged scope as the hook does.
  return !range && touched.size === 0 && Boolean(git(root, ['for-each-ref', '--format=%(refname)', upstream]).trim()) &&
    Object.keys(intersectingFeatures(root, 'HEAD:', changed(`${upstream}...HEAD`))).length > 0;
}

function readMessageFile(path) {
  try {
    return readFileSync(path, 'utf8');
  } catch {
    throw new Error(`FEATURE_MESSAGE_FILE_UNREADABLE: cannot read commit message file ${path}`);
  }
}

export function runFeatureGate({ root, base, range, files, message, messageFile, staged = false }) {
  root = realpathSync(root);
  const envMessageFile = process.env.CHIP_FEATURE_MESSAGE_FILE;
  // Hook dispatch cannot receive the git commit message path from Git, so the
  // committer names an immutable message file through the environment.
  const explicitFile = envMessageFile || (messageFile && messageFile !== '/dev/null' ? messageFile : '');
  const supplied = message || (explicitFile ? readMessageFile(explicitFile) : '');
  const ref = base || upstream;
  if (!supplied.match(FEATURE_ID) && !detectIntersection(root, range, files)) return null;
  const candidate = binding(root, ref, { staged });
  // Only candidate-side commits may supply Feature IDs; upstream history is
  // outside the merge-base..HEAD projection.
  const committed = range ? git(root, ['log', '--format=%B', `${candidate.base}..${candidate.head}`, '--']) : '';
  const commitMessage = supplied || committed;
  const explicitlyRequested = envMessageFile !== undefined ||
    Boolean(commitMessage.match(FEATURE_ID));
  if (!explicitlyRequested && !detectIntersection(root, range, files)) return null;
  if (!commitMessage.trim()) throw new Error('COMMIT_MSG_MISSING_FEATURE_ID: Feature dispatch requires a commit message');

  const verifyBinding = () => {
    if (!isDeepStrictEqual(binding(root, ref, { staged }), candidate)) throw new Error('FEATURE_CANDIDATE_CHANGED');
  };
  const scoped = new Set(git(root, ['diff', '--no-renames', '--name-only', '-z', candidate.base, candidate.tree, '--']).split('\0'));
  const features = intersectingFeatures(root, `${candidate.tree}:`, scoped);
  const bin = join(dirname(fileURLToPath(import.meta.url)), 'tools', 'chip-change-gate.py');
  verifyBinding();
  try {
    return project(root, candidate, (projected, receipt, env) => runFeatureProtocol({
      root: projected, base: candidate.base, receipt, message: commitMessage, features,
    }, (argv) => {
      const result = spawnSync(bin, argv, { cwd: projected, env, encoding: 'utf8' });
      return { status: result.status ?? 1, stdout: result.stdout || '', stderr: result.stderr || result.error?.message || '' };
    }));
  } finally {
    verifyBinding();
  }
}
