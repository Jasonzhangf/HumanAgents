import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { decide } from '../../scripts/table-engine.mjs';
import { FILE_RULES, planAffectedCi } from '../../scripts/run-ci.mjs';

// Failure basis: the old CI selector hard-coded path policy in JavaScript, so a
// declared rule could not change the selected actions. Impact: affected checks
// could drift from the shared table engine. Cost: one small public-entry test.
test('changing a CI declaration changes the real selector plan', () => {
  const runtimeRule = FILE_RULES.find((rule) => rule.when.module === 'ha-runtime');
  const originalPlan = runtimeRule.plan;
  const opts = { projectRoot: process.cwd() };

  try {
    const names = planAffectedCi(['crates/ha-runtime/src/lib.rs'], opts).map((step) => step.name);
    assert.equal(names[0], 'test:rust(ha-plugins,ha-runtime,ha-server)');
    assert.equal(names[1], 'quality-gates');
    assert.match(names[2], /^tableAudit:(strict|missing-tool)$/);
    assert.equal(names[3], 'chipDocsDrift');
    assert.equal(names[4], 'chipFreezeGate');
    assert.equal(names[5], 'test:gates');
    runtimeRule.plan = ['ha-runtime'];
    assert.deepEqual(
      planAffectedCi(['crates/ha-runtime/src/lib.rs'], opts).map((step) => step.name),
      ['test:rust(ha-runtime)'],
    );
  } finally {
    runtimeRule.plan = originalPlan;
  }
});

// Failure basis: Cargo.toml had two workspace names for the same pinned package.
// Impact: cargo and the installer could resolve different dependency entries.
// Cost: inspect the three source declarations used by Cargo and CI installation.
test('Rust consumers and CI installation use the single pinned workspace dependency', () => {
  const rootManifest = execFileSync('cat', ['Cargo.toml'], { encoding: 'utf8' });
  const consumerManifests = [
    'crates/ha-types/Cargo.toml',
    'crates/ha-config/Cargo.toml',
    'crates/ha-operators/Cargo.toml',
    'crates/ha-runtime/Cargo.toml',
  ].map((p) => execFileSync('cat', [p], { encoding: 'utf8' }));
  const installer = execFileSync('cat', ['scripts/install-appsdk-table-engine.py'], { encoding: 'utf8' });
  const sealedChipsInstaller = execFileSync('cat', ['scripts/install-appsdk-sealed-chips.py'], { encoding: 'utf8' });
  const releaseWorkflow = execFileSync('cat', ['.github/workflows/release-ci.yml'], { encoding: 'utf8' });
  const ciToolsScript = execFileSync('cat', ['scripts/install-ci-tools.sh'], { encoding: 'utf8' });

  assert.equal((rootManifest.match(/^appsdk-table-engine\s*=/gm) || []).length, 1);
  assert.equal((rootManifest.match(/^pipeline_runtime\s*=/gm) || []).length, 1);
  assert.doesNotMatch(rootManifest, /^appsdk_table_engine\s*=/m);
  assert.doesNotMatch(rootManifest, /^routecodex-v3-fsm\s*=/m);
  for (const manifest of consumerManifests) {
    assert.match(manifest, /^appsdk-table-engine\.workspace\s*=\s*true$/m);
    assert.doesNotMatch(manifest, /routecodex-v3-fsm/);
  }
  assert.match(installer, /\["dependencies"\]\["appsdk-table-engine"\]/);
  assert.match(sealedChipsInstaller, /\["dependencies"\]\["pipeline_runtime"\]/);
  assert.match(releaseWorkflow, /python3 scripts\/install-appsdk-table-engine\.py/);
  assert.doesNotMatch(releaseWorkflow, /install-table-engine\.sh/);
  assert.match(ciToolsScript, /python3 scripts\/install-appsdk-table-engine\.py/);
  assert.match(ciToolsScript, /python3 scripts\/install-appsdk-sealed-chips\.py/);
  assert.doesNotMatch(ciToolsScript, /install-table-engine\.sh/);
  assert.doesNotMatch(ciToolsScript, /dagpipe/);
});

test('a conflicting CI rule declaration rejects without returning a plan', () => {
  assert.throws(
    () => decide({
      mode: 'unique',
      facts: { crate: 'ha-runtime' },
      rules: [
        { when: { crate: 'ha-runtime' }, plan: { checks: ['runtime'] } },
        { when: { crate: 'ha-runtime' }, plan: { checks: ['server'] } },
      ],
    }),
    /TABLE_RULE_AMBIGUOUS/,
  );
});

test('the public CI selector keeps the runtime reverse-dependency checks', () => {
  const output = execFileSync('node', [
    'scripts/run-ci.mjs', '--dry-run', '--files', 'crates/ha-runtime/src/lib.rs',
  ], { encoding: 'utf8' });

  assert.match(output, /test:rust\(ha-plugins,ha-runtime,ha-server\)/);
  assert.match(output, /test:gates/);
});

// Failure basis: tests/ui/*, scripts/table-engine.mjs, scripts/install-appsdk-table-engine.py were skipped
// by affected CI, and docs/ui/views/design-view.js did not schedule Design / UI behavior regressions.
// Impact: CI rule/engine and UI view regressions could pass affected CI unchecked.
// Cost: one fast dry-run matrix against the real public CLI entry.
test('the public CI selector never skips UI tests, table-engine scripts, or UI view regressions', () => {
  const runDry = (file) => execFileSync('node', [
    'scripts/run-ci.mjs', '--dry-run', '--files', file,
  ], { encoding: 'utf8' });

  const designTestOut = runDry('tests/ui/design-navigation-blackbox.mjs');
  assert.doesNotMatch(designTestOut, /skipping\./);
  assert.match(designTestOut, /test:ui:syntax/);
  assert.match(designTestOut, /test:ui:behavior/);
  assert.match(designTestOut, /test:ui:design/);

  const uiBlackboxOut = runDry('tests/ui/fsm-op-table-blackbox.mjs');
  assert.doesNotMatch(uiBlackboxOut, /skipping\./);
  assert.match(uiBlackboxOut, /test:ui:syntax/);
  assert.match(uiBlackboxOut, /test:ui:behavior/);

  const engineAdapterOut = runDry('scripts/table-engine.mjs');
  assert.doesNotMatch(engineAdapterOut, /skipping\./);
  assert.match(engineAdapterOut, /test:gates/);

  const engineInstallerOut = runDry('scripts/install-appsdk-table-engine.py');
  assert.doesNotMatch(engineInstallerOut, /skipping\./);
  assert.match(engineInstallerOut, /test:gates/);

  const sealedChipsInstallerOut = runDry('scripts/install-appsdk-sealed-chips.py');
  assert.doesNotMatch(sealedChipsInstallerOut, /skipping\./);
  assert.match(sealedChipsInstallerOut, /test:gates/);

  const chipFreezeGateOut = runDry('scripts/chip-freeze-gate.mjs');
  assert.doesNotMatch(chipFreezeGateOut, /skipping\./);
  assert.match(chipFreezeGateOut, /test:gates/);

  const designViewOut = runDry('docs/ui/views/design-view.js');
  assert.doesNotMatch(designViewOut, /skipping\./);
  assert.match(designViewOut, /test:gates/);
  assert.match(designViewOut, /test:ui:syntax/);
  assert.match(designViewOut, /test:ui:behavior/);
  assert.match(designViewOut, /test:ui:design/);

  const uiOperatorOut = runDry('docs/ui/operators/op-table.js');
  assert.doesNotMatch(uiOperatorOut, /skipping\./);
  assert.match(uiOperatorOut, /test:gates/);
  assert.match(uiOperatorOut, /test:ui:syntax/);
  assert.match(uiOperatorOut, /test:ui:behavior/);

  const appsdkConfigOut = runDry('.appsdk/project.json');
  assert.doesNotMatch(appsdkConfigOut, /skipping\./);
  assert.match(appsdkConfigOut, /test:gates/);
  assert.match(appsdkConfigOut, /appsdk:(verify|skip)/);

  for (const govScript of [
    'scripts/release-gate.sh',
    'scripts/quality-gates.mjs',
    'scripts/clippy-gate.mjs',
    'scripts/lib/tmp-root.sh',
  ]) {
    const out = runDry(govScript);
    assert.doesNotMatch(out, /skipping\./, `${govScript} must not be skipped by affected CI`);
    assert.match(out, /test:gates/, `${govScript} must schedule test:gates`);
  }

  const verifyScriptOut = runDry('.agents/skills/verify-humanagent/scripts/verify-humanagent.sh');
  assert.doesNotMatch(verifyScriptOut, /skipping\./);
  assert.match(verifyScriptOut, /appsdk:(verify|skip)/);

  const linuxFullOut = execFileSync('node', [
    'scripts/run-ci.mjs', '--full', '--platform', 'linux', '--dry-run',
  ], { encoding: 'utf8' });
  assert.match(linuxFullOut, /verify:self-proof/);

  const docsOnlyOut = runDry('README.md');
  assert.match(docsOnlyOut, /no affected CI modules detected; skipping\./);
});

test('changing a UI view rule in FILE_RULES changes the real selector plan', () => {
  const uiViewRule = FILE_RULES.find((rule) => rule.when.subdir === 'docs/ui/views');
  assert.ok(uiViewRule, 'FILE_RULES must declare a docs/ui/views rule');
  const originalPlan = uiViewRule.plan;
  const opts = { projectRoot: process.cwd() };

  try {
    const names = planAffectedCi(['docs/ui/views/design-view.js'], opts).map((step) => step.name);
    assert.equal(names[0], 'quality-gates');
    assert.match(names[1], /^tableAudit:(strict|missing-tool)$/);
    assert.equal(names[2], 'chipDocsDrift');
    assert.equal(names[3], 'chipFreezeGate');
    assert.deepEqual(
      names.slice(4),
      ['test:gates', 'test:ui:syntax', 'test:ui:behavior', 'test:ui:design'],
    );
    uiViewRule.plan = ['ui', 'gates'];
    const narrowed = planAffectedCi(['docs/ui/views/design-view.js'], opts).map((step) => step.name);
    assert.equal(narrowed[0], 'quality-gates');
    assert.match(narrowed[1], /^tableAudit:(strict|missing-tool)$/);
    assert.equal(narrowed[2], 'chipDocsDrift');
    assert.equal(narrowed[3], 'chipFreezeGate');
    assert.deepEqual(narrowed.slice(4), ['test:gates', 'test:ui:syntax']);
  } finally {
    uiViewRule.plan = originalPlan;
  }
});

test('an AppSDK Table Engine failure stops the selector before any check is planned', () => {
  const result = spawnSync('node', [
    'scripts/run-ci.mjs', '--dry-run', '--files', 'crates/ha-runtime/src/lib.rs',
  ], {
    encoding: 'utf8',
    env: { ...process.env, TABLE_ENGINE_BIN: '/definitely/missing/appsdk-table-engine' },
  });

  assert.notEqual(result.status, 0);
  assert.doesNotMatch(result.stdout, /\[ci\] >/);
  assert.match(result.stderr, /ENOENT/);
});
