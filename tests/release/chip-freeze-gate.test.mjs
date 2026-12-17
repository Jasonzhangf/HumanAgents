import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { evaluateChipFreezeGate } from '../../scripts/chip-freeze-gate.mjs';

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');
const GATE_SCRIPT = resolve(REPO_ROOT, 'scripts', 'chip-freeze-gate.mjs');

test('1. skips gate when no chip or rule table file is changed', () => {
  const result = evaluateChipFreezeGate({
    changedFiles: [
      'crates/ha-runtime/src/task_lifecycle/mod.rs',
      'docs/ui/app.js',
    ],
    commitMessage: 'chore: update lifecycle logging',
  });

  assert.equal(result.ok, true);
  assert.equal(result.status, 'skipped_no_chip_change');
  assert.deepEqual(result.violations, []);
});

test('2. blocks chip change without co-changed test or inline chip tests (CO_CHANGE_TEST_REQUIRED)', () => {
  const result = evaluateChipFreezeGate({
    changedFiles: ['crates/ha-operators/src/subjects/task_ops_chips.rs'],
    commitMessage: 'fix(chip): BUG-1042 root-cause: operator',
    hasInlineChipTests: false,
  });

  assert.equal(result.ok, false);
  assert.deepEqual(result.violations, ['CO_CHANGE_TEST_REQUIRED']);
});

test('3. blocks chip change without bug reference (BUG_ID_REQUIRED)', () => {
  const result = evaluateChipFreezeGate({
    changedFiles: [
      'crates/ha-operators/src/fsm/transition_table.rs',
      'crates/ha-operators/tests/fsm_table_test.rs',
    ],
    commitMessage: 'fix(fsm): guard invalid transition root-cause: fsm',
  });

  assert.equal(result.ok, false);
  assert.deepEqual(result.violations, ['BUG_ID_REQUIRED']);
});

test('4. blocks chip change without FSM/Operator/DAG root-cause layer (ROOT_CAUSE_LAYER_REQUIRED)', () => {
  const result = evaluateChipFreezeGate({
    changedFiles: [
      'crates/ha-config/src/dispatch_table.rs',
      'tests/release/dispatch_table.test.mjs',
    ],
    commitMessage: 'fix(config): BUG-208 fix admission row',
  });

  assert.equal(result.ok, false);
  assert.deepEqual(result.violations, ['ROOT_CAUSE_LAYER_REQUIRED']);
});

test('5. passes chip change with co-changed tests, bug id, and FSM/Operator/DAG root-cause layers', () => {
  const cases = [
    {
      changedFiles: [
        'crates/ha-operators/src/subjects/intake_chips.rs',
        'crates/ha-operators/tests/intake_chips.rs',
      ],
      commitMessage: 'fix(chip): BUG-301 prevent double dispatch\nroot-cause: fsm',
      hasInlineChipTests: false,
    },
    {
      changedFiles: [
        'crates/ha-operators/src/subjects/projection_chips.rs',
      ],
      commitMessage: 'fix(chip): bug_409 fix pure operator output\n根因: 算子',
      hasInlineChipTests: true,
    },
    {
      changedFiles: [
        'crates/ha-operators/src/fsm/dag_table.rs',
        'crates/ha-operators/src/subjects/dag_node_test.rs',
      ],
      commitMessage: 'fix(dag): #512 fix node wiring\nroot-cause: dag',
      hasInlineChipTests: false,
    },
  ];

  for (const input of cases) {
    const result = evaluateChipFreezeGate(input);
    assert.equal(result.ok, true, `Expected pass for ${input.commitMessage}`);
    assert.equal(result.status, 'passed');
    assert.deepEqual(result.violations, []);
  }
});

test('6. CLI returns exit code 0 for valid/skipped invocations and 1 for blocked invocations', () => {
  const skipped = spawnSync(
    process.execPath,
    [GATE_SCRIPT, '--files', 'README.md', '--message', 'docs: update readme'],
    { cwd: REPO_ROOT, encoding: 'utf8' },
  );
  assert.equal(skipped.status, 0, skipped.stderr);
  assert.match(skipped.stdout, /"status":"skipped_no_chip_change"/);

  const passed = spawnSync(
    process.execPath,
    [
      GATE_SCRIPT,
      '--files',
      'crates/ha-operators/src/subjects/task_chips.rs,tests/release/chip_test.mjs',
      '--message',
      'fix(chip): BUG-777 root-cause: operator',
    ],
    { cwd: REPO_ROOT, encoding: 'utf8' },
  );
  assert.equal(passed.status, 0, passed.stderr);
  assert.match(passed.stdout, /"status":"passed"/);

  const blocked = spawnSync(
    process.execPath,
    [
      GATE_SCRIPT,
      '--files',
      'crates/ha-operators/src/subjects/task_chips.rs',
      '--message',
      'wip: tweak chip without test or bug or layer',
    ],
    { cwd: REPO_ROOT, encoding: 'utf8' },
  );
  assert.equal(blocked.status, 1);
  assert.match(blocked.stderr, /CO_CHANGE_TEST_REQUIRED/);
  assert.match(blocked.stderr, /BUG_ID_REQUIRED/);
  assert.match(blocked.stderr, /ROOT_CAUSE_LAYER_REQUIRED/);
});
