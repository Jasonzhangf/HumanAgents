import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

const scripts = dirname(fileURLToPath(import.meta.url));
const repository = resolve(scripts, '..');
const evidence = '/Volumes/extension/tmp/humanagent/feature-local-adapter';
const source = 'src/chip.rs';
const id = 'FEAT-negative-matrix';
const secondId = 'FEAT-negative-second';
const strict = ['--require-registry', '--enforce-reuse', '--enforce-zero-branch'];
// Installed scanner recognizes StaticChain::bind_chips. Both circuits reuse
// the registered L0 steps. No tool, policy, requirement or receipt is mocked.
const baselineSource = `// @chip:circuit-pure
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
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
${['Primary', 'Replica'].map((name) => `#[compile_chips(typed)]
fn ${name.toLowerCase()}() -> impl CompositeChip<ColdPolicy, u32, u32> {
 StaticChain::bind_chips("${name}", "request", "response", [
  Chip::new("First", "request", "wire", Effect::Pure, first),
  Chip::new("Last", "wire", "response", Effect::Pure, last),
 ])
}`).join('\n')}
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
  env.TMPDIR = dir;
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
  ['chip-freeze-gate.mjs', 'chip-feature-gate.mjs', 'slow-evolution-gate.mjs', 'permission-tool-gate.mjs', 'tools'].forEach((file) => cpSync(join(scripts, file), join(root, 'scripts', file), { recursive: true, filter: (path) => !path.includes('__pycache__') }));
  ['ha-compile-gate/src/lib.rs', 'ha-runtime/build.rs', 'ha-plugins/build.rs', 'ha-server/build.rs', 'ha-operators/build.rs'].forEach((path) =>
    cpSync(join(repository, 'crates', path), join(root, 'crates', path)));
  cpSync(join(repository, '.githooks'), join(root, '.githooks'), { recursive: true });
  mkdirSync(join(root, 'config'), { recursive: true });
  cpSync(join(repository, 'config/slow-evolution-bedrock.json'), join(root, 'config/slow-evolution-bedrock.json'));
  writeFileSync(join(root, 'scripts/quality-gates.mjs'), '#!/usr/bin/env node\n// Feature hook fixture only exercises the Feature gates.\n');
  git('init', '-q');
  git('config', 'user.name', 'Feature Matrix Fixture');
  git('config', 'user.email', 'feature-matrix@example.invalid');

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
  // The installed gate appends to this audit log on each invocation.
  git('add', '--', '.', ':(exclude).appsdk-control/command-invocations.jsonl');
  git('commit', '-qm', 'isolated fixture baseline');
  const ancestor = git('rev-parse', 'HEAD');
  writeFileSync(join(root, 'baseline.txt'), 'immutable base\n');
  git('add', '--', 'baseline.txt');
  git('commit', '-qm', 'immutable baseline');
  const base = git('rev-parse', 'HEAD');
  git('update-ref', 'refs/remotes/origin/main', base);
  writeFileSync(join(root, source), candidateSource);
  git('add', '--', source);
  const tree = git('write-tree');
  const receipt = resolve(root, git('rev-parse', '--git-path', 'feature-receipt.json'));
  const message = join(dir, 'intent');
  writeFileSync(message, `feat: ${ids.join(' ')}\n`);
  git('config', 'core.hooksPath', '.githooks');
  const commit = (file = message) => run('git', ['commit', '-F', file], { extraEnv: { HA_COMMIT_MESSAGE_FILE: message } });
  const pre = () => run('bash', ['.githooks/pre-commit'], { extraEnv: { HA_COMMIT_MESSAGE_FILE: message } });
  const prepare = () => wrapper(['--staged', '--prepare-feature', '--message-file', message]);
  const official = (command, args = [], selectedBase = base) => run(join(homedir(), '.local/bin/chip-change-gate'), [command,
    '--root', root, '--receipt', receipt, '--base', selectedBase, ...args]);
  const record = (fid = id, index = ids.indexOf(fid)) => official('record-feature', ['--feature-id', fid, '--requirement-id', `negative-feature-${index}`, '--files', source]);
  const verify = (fid = id, cmd = acceptance) => official('verify-feature', ['--feature-id', fid, `--acceptance-cmd=${cmd}`]);
  const check = (args = [], selectedBase = base) => official('check', ['--staged', ...strict, `--commit-msg=feat: ${ids.join(' ')}`, ...args], selectedBase);
  const wrapper = (args) => run(process.execPath, [join(root, 'scripts/chip-freeze-gate.mjs'), ...args]);
  const green = () => { ids.forEach((fid) => ok(record(fid))); ids.forEach((fid) => ok(verify(fid))); ok(check()); };
  return { prepare, message, commit, pre, official, root, dir, env, logs, run, ok, git, base, ancestor, tree, receipt, acceptance, mode, calls, ids, record, verify, check, wrapper, green };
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

test('normal hooked commit rejects authentication of an untouched proof after SDK republication', (t) => {
  const f = fixture(t);
  f.ok(f.prepare());
  const original = readFileSync(f.receipt);
  // The SDK maintains one live proof per worktree, even across receipt paths.
  const second = (command, args) => f.run(join(homedir(), '.local/bin/chip-change-gate'), [command,
    '--root', f.root, '--base', f.base, '--receipt', join(f.dir, 'second-receipt.json'), ...args]);
  f.ok(second('record-feature', ['--feature-id', id, '--requirement-id', 'negative-feature-0', '--files', source]));
  f.ok(second('verify-feature', ['--feature-id', id, `--acceptance-cmd=${f.acceptance}`]));
  const checked = f.ok(second('check', ['--staged', ...strict, `--commit-msg=feat: ${id}`]));
  assert.equal(JSON.parse(checked.stdout).gate, 'pass_feature_verified');

  rejects(f.commit(), /\bINVALID_FEATURE_PROOF\b/);
  assert.equal(f.git('rev-parse', 'HEAD'), f.base);
  assert.equal(f.git('write-tree'), f.tree);
  assert.deepEqual(readFileSync(f.receipt), original);
  assert.equal(readFileSync(f.calls, 'utf8'), 'live\nlive\n');
});

test('official proof rejects a changed immutable base', (t) => {
  const f = fixture(t); f.green();
  rejects(f.check([], f.ancestor), /BASE_MISMATCH/);
  f.git('update-ref', 'refs/remotes/origin/main', f.ancestor);
  rejects(f.pre(), /BASE_MISMATCH/);
});

test('official proof rejects a changed staged tree', (t) => {
  const f = fixture(t); f.green();
  writeFileSync(join(f.root, source), `${candidateSource}// later version\n`);
  f.git('add', '--', source);
  rejects(f.check(), /STALE_FEATURE/);
  rejects(f.pre(), /STALE_FEATURE/);
});

test('canonical wrapper rejects source/index mutation during real acceptance', (t) => {
  const f = fixture(t);
  writeFileSync(f.mode, 'mutate');
  rejects(f.prepare(), /STALE_FEATURE/);
  assert.notEqual(f.git('write-tree'), f.tree);
  assert.equal(readFileSync(f.calls, 'utf8'), 'live\n');
});

test('normal hooked commit checks both overlapping Features without rerunning acceptance', (t) => {
  const f = fixture(t, { two: true });
  f.ok(f.prepare());
  const proof = readFileSync(f.receipt, 'utf8');
  const { base, tree, results } = JSON.parse(proof);
  assert.equal(base, f.base);
  assert.equal(tree, f.tree);
  assert.deepEqual(Object.keys(results).sort(), f.ids);
  const final = join(f.dir, 'final');
  writeFileSync(final, `feat: ${id} ${secondId}-suffix\n`);
  rejects(f.commit(final), /COMMIT_MSG_MISSING_FEATURE_ID/);
  assert.equal(f.git('rev-parse', 'HEAD'), f.base);
  const result = f.ok(f.commit());
  assert.equal(`${result.stdout}\n${result.stderr}`.match(/pass_feature_verified/g)?.length, 2);
  assert.equal(f.git('rev-parse', 'HEAD^{tree}'), tree);
  assert.equal(readFileSync(f.receipt, 'utf8'), proof);
  assert.equal(readFileSync(f.calls, 'utf8'), 'live\nlive\n');
});

test('canonical wrapper verifies clean committed range with live acceptance', (t) => {
  const f = fixture(t);
  f.ok(f.prepare()); f.ok(f.commit());
  const ranged = f.wrapper(['--base', f.base]);
  assert.equal(ranged.status, 0, `${ranged.stdout}\n${ranged.stderr}`);
  const verdict = JSON.parse(ranged.stdout);
  assert.equal(verdict.gate, 'pass_feature_verified');
  assert.deepEqual(verdict.feature_ids, f.ids);
  assert.equal(readFileSync(f.calls, 'utf8'), 'live\nlive\n');
});

[
  { name: 'dirty committed range checkout', mutate: (f) => writeFileSync(join(f.root, source), `${candidateSource}// dirty\n`), error: /FEATURE_RANGE_DIRTY/ },
  { name: 'committed range index different from HEAD', mutate: (f) => { writeFileSync(join(f.root, source), `${candidateSource}// indexed\n`); f.git('add', '--', source); }, error: /FEATURE_RANGE_INDEX_MISMATCH/ },
].forEach(({ name, mutate, error }) => test(`canonical wrapper rejects ${name}`, (t) => {
  const f = fixture(t);
  f.ok(f.prepare()); f.ok(f.commit());
  mutate(f);
  rejects(f.wrapper(['--base', f.base]), error);
  assert.equal(readFileSync(f.calls, 'utf8'), 'live\n');
}));

test('official lifecycle rejects missing active-intersecting Feature coverage', (t) => {
  const f = fixture(t, { two: true });
  f.ok(f.record());
  rejects(f.verify(), /INCOMPLETE_FEATURES/);
  rejects(f.check(), /INCOMPLETE_FEATURES/);
  rejects(f.pre(), /INCOMPLETE_FEATURES/);
});

test('official lifecycle rejects missing result keys for a second required Feature', (t) => {
  const f = fixture(t, { two: true });
  f.ids.forEach((fid) => f.ok(f.record(fid)));
  f.ok(f.verify());
  rejects(f.check(), /RECEIPT_NOT_VERIFIED/);
  rejects(f.pre(), /RECEIPT_NOT_VERIFIED/);
});

test('official requirement command replacement invalidates the previous proof', (t) => {
  const f = fixture(t); f.green();
  const request = join(f.dir, 'request-0.json');
  const original = JSON.parse(readFileSync(request));
  writeFileSync(request, JSON.stringify({ ...original, operation: 'replace', base_version: 1,
    request_id: 'changed-command',
    text: `appsdk-feature: ${JSON.stringify({ feature_id: id, files: [source], acceptance_cmd: `${f.acceptance} --different` })}`,
  }));
  f.ok(f.run('appsdk', ['requirements', 'apply', f.root, '--input', request]));
  f.git('add', '--', '.appsdk/requirements.json');
  rejects(f.pre(), /STALE_FEATURE/);
  assert.equal(readFileSync(f.calls, 'utf8'), 'live\n');
});

test('official lifecycle rejects mismatched Feature key and acceptance command', (t) => {
  const f = fixture(t); f.ok(f.record());
  rejects(f.verify(secondId), /COMMAND_MISMATCH/);
  rejects(f.verify(id, `${f.acceptance} --different`), /COMMAND_MISMATCH/);
  rejects(f.check(), /RECEIPT_NOT_VERIFIED/);
  assert.equal(existsSync(f.calls), false);
});

test('failed official retry invalidates prior green even after acceptance environment recovers', (t) => {
  const f = fixture(t); f.green();
  writeFileSync(f.mode, 'fail');
  rejects(f.verify(), /FEATURE_ACCEPTANCE_FAILED/);
  assert.deepEqual(JSON.parse(readFileSync(f.receipt)).results, {});
  writeFileSync(f.mode, 'pass');
  rejects(f.check(), /RECEIPT_NOT_VERIFIED/);
  rejects(f.pre(), /RECEIPT_NOT_VERIFIED/);
  f.ok(f.verify()); f.ok(f.check()); f.ok(f.pre());
  assert.equal(readFileSync(f.calls, 'utf8'), 'live\nlive\nlive\n');
});

test('missing proof, omitted files and incorrect binding cannot authorize a commit', (t) => {
  const f = fixture(t);
  rejects(f.official('record-feature', ['--feature-id', id, '--requirement-id', 'negative-feature-0']), /required: --files/);
  rejects(f.record(id, 1), /INVALID_BINDING/);
  rejects(f.commit(), /RECEIPT_REQUIRED/);
  assert.equal(existsSync(f.receipt), false);
  assert.equal(existsSync(f.calls), false);
});

test('uncovered staged chip cannot be omitted from Feature coverage', (t) => {
  const f = fixture(t);
  writeFileSync(join(f.root, 'src/uncovered.rs'), baselineSource.replaceAll('Primary', 'Other').replaceAll('Replica', 'Secondary'));
  f.git('add', '--', 'src/uncovered.rs');
  rejects(f.prepare(), /UNCOVERED_CHIP_FILES/);
  assert.equal(existsSync(f.calls), false);
});

[
  ['topology', '"Last", "wire"', '"Last", "broken"', /NETLIST_TOPOLOGY_ERROR/],
  ['registry', '"Primary", "L2"', '"Dead", "L2"', /REGISTRY_GATE_FAILED/],
  ['reuse', '"first", "L0", "ColdPolicy"', '"first", "L0", "()"', /REUSE_GATE_FAILED/],
  ['zero branch', 'Ok(value +', 'if value == 0 { return Ok(0); } Ok(value +', /ZERO_BRANCH_GATE_FAILED/],
].forEach(([name, before, after, error]) => test(`real pre-commit rejects strict ${name} failure`, (t) => {
  const f = fixture(t);
  writeFileSync(join(f.root, source), candidateSource.replace(before, after));
  f.git('add', '--', source);
  f.ok(f.record()); f.ok(f.verify());
  rejects(f.pre(), error);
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

['pre-commit', 'commit-msg'].forEach((hook) => test(`actual ${hook} rejects failed preparation without Bug fallback retry`, (t) => {
  const f = fixture(t);
  const message = join(f.dir, 'COMMIT_EDITMSG');
  writeFileSync(message, `feat: ${id}\n`);
  writeFileSync(f.mode, 'fail');
  rejects(f.prepare(), /FEATURE_ACCEPTANCE_FAILED/);
  const args = hook === 'commit-msg' ? [`.githooks/${hook}`, message] : [`.githooks/${hook}`];
  const result = f.run('bash', args, { extraEnv: { HA_COMMIT_MESSAGE_FILE: message } });
  rejects(result, /RECEIPT_NOT_VERIFIED/);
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
    f.ok(f.prepare());
    const result = f.ok(f.run(hook ? 'bash' : process.execPath,
      hook ? args(message, text) : [join(f.root, 'scripts/chip-freeze-gate.mjs'), ...args(message, text)],
      { extraEnv: { CHIP_FEATURE_MESSAGE_FILE: join(f.dir, 'missing-environment-message') } }));
    assert.equal(JSON.parse(result.stdout.split('\n[slow-bedrock]')[0]).gate, 'pass_feature_verified');
    assert.equal(readFileSync(f.calls, 'utf8'), 'live\n');
    assert.equal(f.git('write-tree'), f.tree);
    assert.equal(readFileSync(join(f.root, source), 'utf8'), candidateSource);
  });
});

// The public lifecycle has no snapshot/restore/replay command for receipt
// bytes. Deliberate signed receipt edits/restoration are not performed here.
// Replay coverage above is reuse of official evidence after official failure.
