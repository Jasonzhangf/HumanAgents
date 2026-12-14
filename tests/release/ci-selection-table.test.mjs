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
    assert.deepEqual(
      planAffectedCi(['crates/ha-runtime/src/lib.rs'], opts).map((step) => step.name),
      ['test:rust(ha-runtime,ha-server)', 'test:gates'],
    );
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
  const localManifest = execFileSync('cat', ['crates/routecodex-v3-fsm/Cargo.toml'], { encoding: 'utf8' });
  const installer = execFileSync('cat', ['scripts/install-appsdk-table-engine.py'], { encoding: 'utf8' });

  assert.equal((rootManifest.match(/^appsdk-table-engine\s*=/gm) || []).length, 1);
  assert.doesNotMatch(rootManifest, /^appsdk_table_engine\s*=/m);
  assert.match(localManifest, /^appsdk-table-engine\.workspace\s*=\s*true$/m);
  assert.match(installer, /\["dependencies"\]\["appsdk-table-engine"\]/);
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

  assert.match(output, /test:rust\(ha-runtime,ha-server\)/);
  assert.match(output, /test:gates/);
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
