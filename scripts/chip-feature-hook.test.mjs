import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

const scripts = dirname(fileURLToPath(import.meta.url));
const repository = resolve(scripts, '..');
const evidence = '/Volumes/extension/tmp/humanagent/p4a-repo-gate-compat';
const source = 'src/chip.rs';
const id = 'FEAT-negative-matrix';
const secondId = 'FEAT-negative-second';
const strict = ['--require-registry', '--enforce-reuse', '--enforce-zero-branch'];
// Same live Chain2 shape as the strict scanner regression. Both circuits reuse
// the registered L0 steps. No tool, policy, requirement or receipt is mocked.
const baselineSource = `// @chip:circuit-pure
use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::{CompositeChip, Effect};
struct ColdPolicy { increment: u32 }
// @${'table'}:objects
const OBJECTS: &[(&str,&str,&str,&str,&str,&str)] = &[
 ("Request", "id", "request", "response", "fixture", "no"),
];
// @${'table'}:chips
const CHIPS: &[(&str,&str,&str,&str,&str,&str,&str,&str)] = &[
 ("Primary", "L2", "ColdPolicy", "request", "response", "Pure", "fixture", ""),
 ("Replica", "L2", "ColdPolicy", "request", "response", "Pure", "fixture", ""),
 ("first", "L0", "ColdPolicy", "request", "wire", "Pure", "fixture", ""),
 ("last", "L0", "ColdPolicy", "wire", "response", "Pure", "fixture", ""),
];
fn first(cold: &ColdPolicy, value: u32) -> Result<u32, String> { Ok(value + cold.increment) }
fn last(cold: &ColdPolicy, value: u32) -> Result<u32, String> { Ok(value + cold.increment) }
const PRIMARY: ChipChainSpec<2> = ChipChainSpec::new("Primary", "request", "response", [
 ChipStepSpec::new("First", "request", "wire", Effect::Pure),
 ChipStepSpec::new("Last", "wire", "response", Effect::Pure),
]);
const REPLICA: ChipChainSpec<2> = ChipChainSpec::new("Replica", "request", "response", [
 ChipStepSpec::new("First", "request", "wire", Effect::Pure),
 ChipStepSpec::new("Last", "wire", "response", Effect::Pure),
]);
fn primary() -> impl CompositeChip<ColdPolicy, u32, u32> { Chain2::new(&PRIMARY, first, last) }
fn replica() -> impl CompositeChip<ColdPolicy, u32, u32> { Chain2::new(&REPLICA, first, last) }
`;
const candidateSource = `${baselineSource}// candidate version\n`;

function fixture(t, { two = false } = {}) {
  mkdirSync(evidence, { recursive: true });
  const dir = mkdtempSync(join(evidence, 'negative-'));
  const logs = join(evidence, `${dir.split('/').at(-1)}.jsonl`);
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const root = join(dir, 'checkout');
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^(GIT_|CHIP_|HA_COMMIT_MESSAGE_FILE$)/.test(key)));
  Object.assign(env, { GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: '/dev/null' });
  const run = (bin, args, { cwd = root, extraEnv = {} } = {}) => {
    const result = spawnSync(bin, args, { cwd, env: { ...env, ...extraEnv }, encoding: 'utf8', maxBuffer: 8 * 1024 * 1024 });
    assert.ifError(result.error);
    assert.equal(result.signal, null, result.stderr);
    writeFileSync(logs, `${JSON.stringify({ bin, args, cwd, status: result.status, stdout: result.stdout, stderr: result.stderr })}\n`, { flag: 'a' });
    return result;
  };
  const ok = (result) => { assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}\nlog=${logs}`); return result; };
  const git = (...args) => ok(run('git', args)).stdout.trim();
  ok(run('appsdk', ['init', root], { cwd: dir }));
  mkdirSync(join(root, 'scripts'), { recursive: true });
  ['chip-freeze-gate.mjs', 'chip-feature-gate.mjs', 'slow-evolution-gate.mjs', 'tools'].forEach((file) => cpSync(join(scripts, file), join(root, 'scripts', file), { recursive: true, filter: (path) => !path.includes('__pycache__') }));
  cpSync(join(repository, '.githooks'), join(root, '.githooks'), { recursive: true });
  mkdirSync(join(root, 'config'), { recursive: true });
  cpSync(join(repository, 'config/slow-evolution-bedrock.json'), join(root, 'config/slow-evolution-bedrock.json'));
  git('init', '-q');
  git('config', 'user.name', 'Feature Matrix Fixture');
  git('config', 'user.email', 'feature-matrix@example.invalid');
  git('config', 'core.hooksPath', '/dev/null');
  writeFileSync(join(root, source), baselineSource);
  const driver = join(dir, 'accept.mjs');
  const mode = join(dir, 'mode');
  const calls = join(dir, 'acceptance.log');
  writeFileSync(mode, 'pass');
  writeFileSync(driver, `import {readFileSync,writeFileSync} from 'node:fs';
import {execFileSync} from 'node:child_process';
const input=readFileSync(${JSON.stringify(source)},'utf8');
if (!input.includes('// candidate version')) process.exit(31);
writeFileSync(${JSON.stringify(calls)},'live\\n',{flag:'a'});
const mode=readFileSync(${JSON.stringify(mode)},'utf8');
if(mode==='fail') { console.error('REAL_ACCEPTANCE_FAILURE'); process.exit(37); }
if(mode==='mutate') {
 writeFileSync(${JSON.stringify(join(root, source))},input+'// mid-acceptance mutation\\n');
 execFileSync('git',['add','--',${JSON.stringify(source)}],{cwd:${JSON.stringify(root)}});
}
`);
  const acceptance = `node '${driver}'`;
  const project = JSON.parse(readFileSync(join(root, '.appsdk/project.json'))).project_id;
  const ids = two ? [id, secondId] : [id];
  ids.forEach((fid, index) => {
    const request = join(dir, `request-${index}.json`);
    writeFileSync(request, JSON.stringify({ operation: 'create', project_id: project,
      request_id: `negative-fixture-${index}`, requirement_id: `negative-feature-${index}`, base_version: 0,
      text: `appsdk-feature: ${JSON.stringify({ feature_id: fid, files: [source], acceptance_cmd: acceptance })}`,
      authorization: { role: 'user', source: 'isolated regression fixture', original_text: 'Create isolated Feature negative-matrix fixture' },
    }));
    ok(run('appsdk', ['requirements', 'apply', root, '--input', request]));
  });
  git('add', '.');
  git('commit', '-qm', 'isolated fixture baseline');
  const ancestor = git('rev-parse', 'HEAD');
  writeFileSync(join(root, 'baseline.txt'), 'immutable base\n');
  git('add', '.');
  git('commit', '-qm', 'immutable baseline');
  const base = git('rev-parse', 'HEAD');
  git('update-ref', 'refs/remotes/origin/main', base);
  writeFileSync(join(root, source), candidateSource);
  git('add', '--', source);
  const tree = git('write-tree');
  const receipt = join(root, '.git', 'official-feature.json');
  const official = (command, args = [], selectedBase = base) => run('python3', [join(root, 'scripts/tools/chip-change-gate.py'), command,
    '--root', root, '--receipt', receipt, '--base', selectedBase, ...args]);
  const record = (fid = id, index = ids.indexOf(fid)) => official('record-feature', ['--feature-id', fid, '--requirement-id', `negative-feature-${index}`, '--files', source]);
  const verify = (fid = id, cmd = acceptance) => official('verify-feature', ['--feature-id', fid, `--acceptance-cmd=${cmd}`]);
  const check = (args = [], selectedBase = base) => official('check', ['--staged', ...strict, `--commit-msg=feat: ${ids.join(' ')}`, ...args], selectedBase);
  const wrapper = (args) => run(process.execPath, [join(root, 'scripts/chip-freeze-gate.mjs'), ...args]);
  const green = () => { ids.forEach((fid) => ok(record(fid))); ids.forEach((fid) => ok(verify(fid))); ok(check()); };
  return { root, dir, env, logs, run, ok, git, base, ancestor, tree, receipt, acceptance, mode, calls, ids, record, verify, check, wrapper, green };
}

function rejects(result, reason) {
  assert.notEqual(result.status, 0, `unexpected green: ${result.stdout}`);
  assert.match(`${result.stdout}\n${result.stderr}`, reason);
}

test('official lifecycle positive control passes staged-only strict check with tool-created evidence', (t) => {
  const f = fixture(t);
  f.green();
  assert.equal(JSON.parse(readFileSync(f.receipt)).tree, f.tree);
  assert.equal(readFileSync(f.calls, 'utf8'), 'live\n');
});

test('official proof rejects a changed immutable base', (t) => {
  const f = fixture(t); f.green();
  rejects(f.check([], f.ancestor), /BASE_MISMATCH/);
});

test('official proof rejects a changed staged tree', (t) => {
  const f = fixture(t); f.green();
  writeFileSync(join(f.root, source), `${candidateSource}// later version\n`);
  f.git('add', '--', source);
  rejects(f.check(), /STALE_FEATURE/);
});

test('canonical wrapper rejects source/index mutation during real acceptance', (t) => {
  const f = fixture(t);
  writeFileSync(f.mode, 'mutate');
  rejects(f.wrapper(['--staged', '--message', `feat: ${id}`]), /FEATURE_CANDIDATE_CHANGED|STALE_FEATURE/);
  assert.notEqual(f.git('write-tree'), f.tree);
  // Verification and live-check each run the frozen projection. The wrapper
  // must reject the caller's changed index when it rechecks its binding.
  assert.equal(readFileSync(f.calls, 'utf8'), 'live\nlive\n');
});

[
  { name: 'dirty committed range checkout', mutate: (f) => writeFileSync(join(f.root, source), `${candidateSource}// dirty\n`), error: /FEATURE_DIRTY_CHECKOUT/ },
  { name: 'committed range index different from HEAD', mutate: (f) => { writeFileSync(join(f.root, source), `${candidateSource}// indexed\n`); f.git('add', '--', source); }, error: /FEATURE_RANGE_INDEX_MISMATCH/ },
].forEach(({ name, mutate, error }) => test(`canonical wrapper rejects ${name}`, (t) => {
  const f = fixture(t);
  f.git('commit', '-qm', `feat: ${id}`);
  mutate(f);
  rejects(f.wrapper(['--base', f.base]), error);
  assert.equal(existsSync(f.calls), false);
}));

test('official lifecycle rejects missing active-intersecting Feature coverage', (t) => {
  const f = fixture(t, { two: true });
  f.ok(f.record());
  rejects(f.verify(), /INCOMPLETE_FEATURES/);
  rejects(f.check(), /INCOMPLETE_FEATURES/);
});

test('official lifecycle rejects missing result keys for a second required Feature', (t) => {
  const f = fixture(t, { two: true });
  f.ids.forEach((fid) => f.ok(f.record(fid)));
  f.ok(f.verify());
  rejects(f.check(), /RECEIPT_NOT_VERIFIED/);
});

test('official lifecycle rejects mismatched Feature key and acceptance command', (t) => {
  const f = fixture(t); f.ok(f.record());
  rejects(f.verify(secondId), /COMMAND_MISMATCH/);
  rejects(f.verify(id, `${f.acceptance} --different`), /COMMAND_MISMATCH/);
  rejects(f.check(), /RECEIPT_NOT_VERIFIED/);
  assert.equal(existsSync(f.calls), false);
});

['verify', 'live-check'].forEach((entry) => test(`official ${entry} acceptance failure invalidates prior green and rejects stale green reuse`, (t) => {
  const f = fixture(t); f.green();
  writeFileSync(f.mode, 'fail');
  rejects(entry === 'verify' ? f.verify() : f.check(['--run-live']), /FEATURE_ACCEPTANCE_FAILED/);
  assert.deepEqual(JSON.parse(readFileSync(f.receipt)).results, {});
  // The failure is external to source. Restoring the acceptance environment
  // cannot make the old green reusable; only a fresh official verify can.
  writeFileSync(f.mode, 'pass');
  rejects(f.check(), /RECEIPT_NOT_VERIFIED/);
  f.ok(f.verify()); f.ok(f.check());
  assert.equal(readFileSync(f.calls, 'utf8'), 'live\nlive\nlive\n');
}));

test('canonical CLI and actual hooks reject missing Feature message ID', (t) => {
  const f = fixture(t);
  rejects(f.wrapper(['--staged', '--message', 'feat: missing id']), /COMMIT_MSG_MISSING_FEATURE_ID/);
  rejects(f.run('bash', ['.githooks/pre-commit']), /COMMIT_MSG_MISSING_FEATURE_ID/);
  const message = join(f.dir, 'COMMIT_EDITMSG');
  writeFileSync(message, 'feat: missing id\n');
  rejects(f.run('bash', ['.githooks/commit-msg', message]), /COMMIT_MSG_MISSING_FEATURE_ID/);
  assert.equal(existsSync(f.calls), false);
});

['pre-commit', 'commit-msg'].forEach((hook) => test(`actual ${hook} propagates real Feature acceptance failure without Bug fallback retry`, (t) => {
  const f = fixture(t);
  const message = join(f.dir, 'COMMIT_EDITMSG');
  writeFileSync(message, `feat: ${id}\n`);
  writeFileSync(f.mode, 'fail');
  const args = hook === 'commit-msg' ? [`.githooks/${hook}`, message] : [`.githooks/${hook}`];
  const result = f.run('bash', args, { extraEnv: { HA_COMMIT_MESSAGE_FILE: message } });
  rejects(result, /FEATURE_ACCEPTANCE_FAILED/);
  assert.equal(readFileSync(f.calls, 'utf8'), 'live\n', 'failed Feature acceptance must execute exactly once');
  assert.doesNotMatch(`${result.stdout}\n${result.stderr}`, /pass_feature_verified|pass_chip_verified|BUG_ID_REQUIRED/);
}));

[
  { name: 'canonical explicit message', args: (message, text) => ['--staged', '--message', text], hook: false },
  { name: 'canonical explicit message file', args: (message) => ['--staged', '--message-file', message], hook: false },
  { name: 'actual commit-msg final message', args: (message) => ['.githooks/commit-msg', message], hook: true },
].forEach(({ name, args, hook }) => {
  test(`${name} rejects missing Feature ID despite valid environment message`, (t) => {
    const f = fixture(t);
    const message = join(f.dir, 'COMMIT_EDITMSG');
    const hint = join(f.dir, 'environment-message');
    const text = 'feat: actual final message missing id\n';
    writeFileSync(message, text);
    writeFileSync(hint, `feat: ${id}\n`);
    const result = f.run(hook ? 'bash' : process.execPath,
      hook ? args(message, text) : [join(f.root, 'scripts/chip-freeze-gate.mjs'), ...args(message, text)],
      { extraEnv: { CHIP_FEATURE_MESSAGE_FILE: hint } });
    rejects(result, /COMMIT_MSG_MISSING_FEATURE_ID/);
    assert.equal(existsSync(f.calls), false, 'wrong final message must reject before acceptance');
    assert.equal(f.git('write-tree'), f.tree);
  });

  test(`${name} succeeds despite unreadable environment message hint`, (t) => {
    const f = fixture(t);
    const message = join(f.dir, 'COMMIT_EDITMSG');
    const text = `feat: ${id}\n`;
    writeFileSync(message, text);
    const result = f.ok(f.run(hook ? 'bash' : process.execPath,
      hook ? args(message, text) : [join(f.root, 'scripts/chip-freeze-gate.mjs'), ...args(message, text)],
      { extraEnv: { CHIP_FEATURE_MESSAGE_FILE: join(f.dir, 'missing-environment-message') } }));
    assert.equal(JSON.parse(result.stdout.split('\n[slow-bedrock]')[0]).gate, 'pass_feature_verified');
    assert.equal(readFileSync(f.calls, 'utf8'), 'live\nlive\n');
    assert.equal(f.git('write-tree'), f.tree);
    assert.equal(readFileSync(join(f.root, source), 'utf8'), candidateSource);
  });
});

// The public lifecycle has no snapshot/restore/replay command for receipt
// bytes. Deliberate signed receipt edits/restoration are not performed here.
// Replay coverage above is reuse of official evidence after official failure.
