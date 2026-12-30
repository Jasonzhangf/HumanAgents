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

function chainSource(arity, mutation = {}) {
  const steps = Array.from({ length: arity }, (_, i) => ({
    id: `Stage${arity}_${i + 1}`,
    fn: `step_${arity}_${i + 1}`,
    input: i === 0 ? 'request' : `wire_${i}`,
    output: i === arity - 1 ? 'response' : `wire_${i + 1}`,
  }));
  const circuits = ['Primary', 'Replica'].map((suffix) => `Chain${arity}${suffix}`);
  const spec = circuits.map((id, index) => `
const SPEC_${index}: ChipChainSpec<${arity}> = ChipChainSpec::new(
    "${id}", "request", "response", [
${steps.map((step, i) => `        ChipStepSpec::new("${step.id}", "${mutation.brokenWire && i === 1 ? 'unproduced' : step.input}", "${step.output}", Effect::Pure),`).join('\n')}
    ],
);
`).join('\n');
  const constructors = circuits.map((id, index) => `
fn circuit_${index}() -> impl CompositeChip<ColdPolicy, u32, u32> {
    Chain${arity}::new(
        &SPEC_${index},
${steps.map((step) => `        ${step.fn},`).join('\n')}
    )
}
`).join('\n');
  const registryRows = [
    ...circuits.map((id) => `    ("${id}", "L2", "ColdPolicy", "request", "response", "Pure", "fixture", ""),`),
    ...steps.map((step) => `    ("${step.fn}", "L0", "${mutation.emptyCold ? '()' : 'ColdPolicy'}", "${step.input}", "${step.output}", "Pure", "fixture", ""),`),
  ].join('\n');
  return `// @chip:circuit-pure
use ha_types::chip_chain::{Chain${arity}, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::{CompositeChip, Effect};

struct ColdPolicy { increment: u32 }

// @${'table'}:objects
const OBJECTS: &[(&str, &str, &str, &str, &str, &str)] = &[
    ("ChainRequest", "id", "request", "response", "fixture", "no"),
];

${mutation.missingRegistry ? '// registry annotation removed' : '// @' + 'table:chips'}
const CHIPS: &[(&str, &str, &str, &str, &str, &str, &str, &str)] = &[
${registryRows}
];

${steps.map((step, i) => `fn ${step.fn}(cold: &ColdPolicy, value: u32) -> Result<u32, String> {
    ${mutation.branch && i === 0 ? 'if value == 0 { return Ok(cold.increment); }\n    ' : ''}Ok(value + cold.increment)
}`).join('\n\n')}
${spec}
${mutation.removeUse ? '' : constructors}
`;
}


function fixture(t) {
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
  const baseline = chainSource(3);
  writeFileSync(join(root, source), baseline);
  const request = join(dir, 'request.json');
  const project = JSON.parse(readFileSync(join(root, '.appsdk/project.json'))).project_id;
  const acceptance = `test -f ${source} && printf 'live\\n' >> '${join(dir, 'live.log')}'`;
  writeFileSync(request, JSON.stringify({ operation: 'create', project_id: project,
    request_id: 'canonical-feature-fixture', requirement_id: 'canonical-feature', base_version: 0,
    text: `appsdk-feature: ${JSON.stringify({ feature_id: id, files: [source], acceptance_cmd: acceptance })}`,
    authorization: { role: 'user', source: 'isolated regression fixture', original_text: 'Create isolated Feature fixture' },
  }));
  command('appsdk', ['requirements', 'apply', root, '--input', request]);
  git('add', '.');
  git('commit', '-qm', 'fixture baseline');
  const base = git('rev-parse', 'HEAD').trim();
  git('update-ref', 'refs/remotes/origin/main', base);
  writeFileSync(join(root, source), `${baseline}\n// candidate Feature\n`);
  git('add', '--', source);
  const tree = git('write-tree').trim();
  const run = (args, label) => {
    const res = spawnSync(process.execPath, [join(root, 'scripts/chip-freeze-gate.mjs'), ...args], { cwd: root, env, encoding: 'utf8' });
    writeFileSync(join(dir, `${label}.log`), JSON.stringify({ args, status: res.status, stdout: res.stdout, stderr: res.stderr }, null, 2));
    return res;
  };
  return { dir, root, git, tree, base, run };
}

test('canonical official Feature proof is external, live, and regenerated on the exact staged and committed tree', (t) => {
  const f = fixture(t);
  const staged = f.run(['--staged', '--message', `feat: ${id}`], 'staged');
  assert.equal(staged.status, 0, staged.stderr);
  const verdict = JSON.parse(staged.stdout);
  assert.equal(verdict.gate, 'pass_feature_verified');
  assert.equal(verdict.tree, f.tree);
  assert.deepEqual(verdict.feature_ids, [id]);
  assert.equal(f.git('write-tree').trim(), f.tree);
  assert.equal(readFileSync(join(f.dir, 'live.log'), 'utf8'), 'live\nlive\n');
  assert.equal(f.git('diff', '--name-only'), '');
  f.git('commit', '-qm', `feat: ${id}`);
  assert.equal(f.git('rev-parse', 'HEAD^{tree}').trim(), f.tree);
  const ci = f.run(['--base', f.base], 'committed');
  assert.equal(ci.status, 0, ci.stderr);
  assert.equal(JSON.parse(ci.stdout).tree, f.tree);
  assert.equal(readFileSync(join(f.dir, 'live.log'), 'utf8'), 'live\nlive\nlive\nlive\n');
  assert.equal(f.git('status', '--porcelain'), '');
  assert.equal(existsSync(join(f.root, '.git', 'feature-receipt.json')), false);
});

test('canonical Feature rejects a missing feature message before tool-generated proof can pass', (t) => {
  const f = fixture(t);
  const res = f.run(['--staged', '--message', 'feat: no feature id'], 'missing-feature-message');
  assert.notEqual(res.status, 0);
  assert.match(res.stderr, /COMMIT_MSG_MISSING_FEATURE_ID/);
  assert.equal(f.git('write-tree').trim(), f.tree);
});
