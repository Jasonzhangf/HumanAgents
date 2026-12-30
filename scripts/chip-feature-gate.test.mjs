import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const scripts = dirname(fileURLToPath(import.meta.url));
const evidence = '/Volumes/extension/tmp/humanagent/p4a-repo-gate-compat';
const id = 'FEAT-canonical-fixture';
const source = 'src/chip.rs';

const bug = 'BUG-proj-787818a8-0192';
const receipt = '.appsdk/chip-change-receipt-fixture.json';
const strict = ['--require-registry', '--enforce-reuse', '--enforce-zero-branch'];
// StaticChain is supported by both the installed and repository scanners.
const baseline = `// @chip:circuit-pure
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
struct ColdPolicy { increment: u32 }
// @${'table'}:objects
const OBJECTS: &[(&str, &str, &str, &str, &str, &str)] = &[
    ("ChainRequest", "id", "request", "response", "fixture", "no"),
];
// @${'table'}:chips
const CHIPS: &[(&str, &str, &str, &str, &str, &str, &str, &str)] = &[
    ("Primary", "L2", "ColdPolicy", "request", "response", "Pure", "fixture", ""),
    ("Replica", "L2", "ColdPolicy", "request", "response", "Pure", "fixture", ""),
    ("first", "L0", "ColdPolicy", "request", "wire", "Pure", "fixture", ""),
    ("last", "L0", "ColdPolicy", "wire", "response", "Pure", "fixture", ""),
];
fn first(cold: &ColdPolicy, value: u32) -> Result<u32, String> { Ok(value + cold.increment) }
fn last(cold: &ColdPolicy, value: u32) -> Result<u32, String> { Ok(value - cold.increment) }
${['Primary', 'Replica'].map(name => `
#[compile_chips(typed)]
fn ${name.toLowerCase()}() -> impl CompositeChip<ColdPolicy, u32, u32> {
    StaticChain::bind_chips("${name}", "request", "response", [
        Chip::new("First", "request", "wire", Effect::Pure, first),
        Chip::new("Last", "wire", "response", Effect::Pure, last),
    ])
}`).join('\n')}
`;
const candidate = baseline.replace('value - cold.increment', 'value + cold.increment');

function fixture(t, { feature = true } = {}) {
  mkdirSync(evidence, { recursive: true });
  const dir = mkdtempSync(join(evidence, 'canonical-'));
  // Keep evidence on an explicit diagnostic run; normal suites clean up.
  t.after(() => { if (!process.env.KEEP_FEATURE_FIXTURES) rmSync(dir, { recursive: true, force: true }); });
  const root = join(dir, 'checkout');
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^(GIT_|CHIP_)/.test(key)));
  Object.assign(env, { GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: '/dev/null' });
  const command = (bin, args, cwd = root) => execFileSync(bin, args, { cwd, env, encoding: 'utf8' });
  command('appsdk', ['init', root], dir);
  cpSync(scripts, join(root, 'scripts'), { recursive: true, filter: (name) => !name.includes('__pycache__') && !name.endsWith('.test.mjs') });
  const git = (...args) => command('git', args);
  git('init', '-q');
  git('config', 'user.name', 'Fixture');
  git('config', 'user.email', 'fixture@example.invalid');
  git('config', 'core.hooksPath', '/dev/null');
  cpSync(join(scripts, '../.appsdk/bug-ledger-ids.json'), join(root, '.appsdk/bug-ledger-ids.json'));
  writeFileSync(join(root, source), baseline);
  const request = join(dir, 'request.json');
  const project = JSON.parse(readFileSync(join(root, '.appsdk/project.json'))).project_id;
  const acceptance = `cmp ${source} '${join(dir, 'expected')}' && printf 'live\\n' >> '${join(dir, 'live.log')}'`;
  writeFileSync(request, JSON.stringify({ operation: 'create', project_id: project,
    request_id: 'canonical-feature-fixture', requirement_id: 'canonical-feature', base_version: 0,
    text: `appsdk-feature: ${JSON.stringify({ feature_id: id, files: [source], acceptance_cmd: acceptance })}`,
    authorization: { role: 'user', source: 'isolated regression fixture', original_text: 'Create isolated Feature fixture' },
  }));
  if (feature) command('appsdk', ['requirements', 'apply', root, '--input', request]);
  // The installed SDK appends to this audit log on every invocation, outside the candidate tree.
  writeFileSync(join(root, '.git/info/exclude'), '\n/.appsdk-control/command-invocations.jsonl\n', { flag: 'a' });
  git('add', '.');
  git('commit', '-qm', 'fixture baseline');
  const base = git('rev-parse', 'HEAD').trim();
  git('update-ref', 'refs/remotes/origin/main', base);
  const live = join(dir, 'bug-live.log');
  const gate = (...args) => JSON.parse(command(join(root, 'scripts/tools/chip-change-gate.py'),
    [args[0], '--root', root, '--receipt', join(root, receipt), ...args.slice(1)]));
  const checks = ['--whitebox-cmd', `echo white >> '${live}' && grep -F 'fn last' ${source} | grep -F 'value + cold.increment'`,
    '--blackbox-cmd', `echo black >> '${live}' && test ! -e '${join(dir, 'fail')}' && git show :${source} | cmp - '${join(dir, 'expected')}'`];
  writeFileSync(join(dir, 'expected'), candidate);
  if (!feature) {
    assert.equal(gate('record-repro', ...checks, '--files', source).phase, 'repro_red');
    assert.equal(gate('bind-bug', '--bug-id', bug, '--root-cause-layer', 'chip_operator').phase, 'bug_bound');
  }
  writeFileSync(join(root, source), candidate);
  git('add', '--', source);
  const tree = git('write-tree').trim();
  const run = (args, label, extraEnv = {}) => {
    const res = spawnSync(process.execPath, [join(root, 'scripts/chip-freeze-gate.mjs'), ...args], { cwd: root, env: { ...env, ...extraEnv }, encoding: 'utf8' });
    writeFileSync(join(dir, `${label}.log`), JSON.stringify({ args, status: res.status, stdout: res.stdout, stderr: res.stderr }, null, 2));
    return res;
  };
  return { dir, root, git, tree, base, run, live,
    verifyFix: () => gate('verify-fix', ...checks, '--files', source, ...strict) };
}

function denied(result, error) {
  assert.ok(result.status > 0, result.stdout);
  assert.match(result.stderr, error);
}

test('installed Feature proof binds the exact local index; checks never replay acceptance or promote to range/CI', (t) => {
  const f = fixture(t);
  const path = join(f.root, '.git', 'feature-receipt.json');
  const msg = join(f.dir, 'commit message');
  writeFileSync(msg, `feat: ${id}\n`);
  const args = ['--staged', '--message-file', msg];
  denied(f.run(args, 'unprepared'), /FEATURE_RECEIPT_REQUIRED/);
  assert.equal(existsSync(path), false);
  const prepared = f.run([...args, '--prepare-feature'], 'prepared');
  assert.equal(prepared.status, 0, prepared.stderr);
  const original = readFileSync(path, 'utf8');
  const proof = JSON.parse(original);
  assert.equal(proof.tree, f.tree);
  assert.equal(proof.base, f.base);
  assert.equal(proof.results[id].projected_tree, f.tree);
  assert.equal(proof.results[id].exit_code, 0);
  for (const result of [prepared, f.run(args, 'checked')]) {
    assert.equal(result.status, 0, result.stderr);
    const verdict = JSON.parse(result.stdout);
    assert.equal(verdict.ok, true);
    assert.equal(verdict.gate, 'pass_feature_verified');
    assert.deepEqual(verdict.feature_ids, [id]);
    assert.deepEqual(verdict.touched_chip_files, [source]);
  }
  denied(f.run(['--staged', '--message', `${id} ${bug}`], 'mixed'), /FEATURE_MIXED_MODE/);
  assert.equal(f.git('write-tree').trim(), f.tree);
  assert.equal(f.git('diff', '--name-only'), '');
  f.git('commit', '-qm', `feat: ${id}`);
  assert.equal(f.git('rev-parse', 'HEAD^{tree}').trim(), f.tree);
  denied(f.run(['--base', f.base], 'range'), /FEATURE_STAGED_ONLY/);
  denied(f.run(['--base', f.base], 'ci', { CI: 'true', GITHUB_ACTIONS: 'true' }), /FEATURE_STAGED_ONLY/);
  assert.equal(readFileSync(path, 'utf8'), original);
  assert.equal(readFileSync(join(f.dir, 'live.log'), 'utf8'), 'live\n');
  assert.equal(f.git('status', '--porcelain'), '');
});

test('missing Feature ID rejects preparation before acceptance', (t) => {
  const f = fixture(t);
  denied(f.run(['--staged', '--prepare-feature', '--message', 'feat: no feature id'], 'missing-feature-message'), /COMMIT_MSG_MISSING_FEATURE_ID/);
  assert.equal(existsSync(join(f.dir, 'live.log')), false);
  assert.equal(f.git('write-tree').trim(), f.tree);
});

test('Bugfix requires same-candidate verified_green and reruns both live checks in staged and range modes', (t) => {
  const f = fixture(t, { feature: false });
  const args = ['--staged', '--message', `fix: ${bug}`];
  const explicit = [...args, '--receipt', join(f.root, receipt)];
  f.git('add', '--', receipt);
  denied(f.run(explicit, 'bound-only'), /RECEIPT_NOT_VERIFIED/);
  assert.equal(f.verifyFix().phase, 'verified_green');
  f.git('add', '--', receipt);
  writeFileSync(f.live, '');
  const checked = (opts, label) => {
    const result = f.run(opts, label);
    assert.equal(result.status, 0, result.stderr);
    const verdict = JSON.parse(result.stdout);
    assert.equal(verdict.gate, 'pass_chip_verified');
    assert.equal(verdict.bug_id, bug);
    assert.deepEqual(verdict.touched_chip_files, [source]);
    assert.equal(readFileSync(f.live, 'utf8'), 'white\nblack\n');
    writeFileSync(f.live, '');
  };
  checked(args, 'staged-green');
  f.git('commit', '-qm', `fix: ${bug}`);
  checked(['--base', f.base], 'range-green');
  writeFileSync(join(f.dir, 'fail'), 'live blackbox failure');
  denied(f.run(['--base', f.base], 'range-live-failure'), /LIVE_REGRESSION_FAILED/);
  assert.equal(readFileSync(f.live, 'utf8'), 'white\nblack\n');
  writeFileSync(f.live, '');
  writeFileSync(join(f.root, source), `${candidate}\n// next change\n`);
  f.git('add', '--', source);
  denied(f.run(args, 'historical'), /RECEIPT_REQUIRED/);
  denied(f.run(explicit, 'historical-explicit'), /RECEIPT_NOT_IN_CHANGE/);
  assert.equal(readFileSync(f.live, 'utf8'), '');
});
