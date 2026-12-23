import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

const SOURCE_ASSERTIONS = [
  [
    'crates/ha-operators/src/subjects/s5_turn_settlement/s5_stream_step_adjudicator.rs',
    'pub fn maybe_build_step_clock_anchor_message_pure(',
    false,
  ],
  [
    'crates/ha-operators/src/subjects/s5_turn_settlement/s5_stream_step_adjudicator.rs',
    'step_clock_anchor_min_secs',
    false,
  ],
  [
    'crates/ha-operators/src/subjects/s5_turn_settlement/s5_stream_step_adjudicator.rs',
    'build_step_clock_anchor',
    false,
  ],
  [
    'crates/ha-operators/src/subjects/s5_turn_settlement/s5_stream_step_adjudicator.rs',
    'pub fn s5_stream_step_output_adjudicator',
    true,
  ],
  [
    'crates/ha-operators/src/subjects/s5_turn_settlement/s5_stream_step_adjudicator.rs',
    'pub fn s5_stream_step_error_adjudicator',
    true,
  ],
  [
    'crates/ha-operators/src/subjects/s5_turn_context_plan/context_op/reference_messages.rs',
    'pub fn build_step_clock_anchor(',
    false,
  ],
  [
    'crates/ha-operators/src/subjects/s5_turn_context_plan/context_op/reference_messages.rs',
    'pub fn build_checkpoints_reference_message(',
    true,
  ],
];

test('batch 3: netlist stays strict/registry/reuse/zero-branch clean and dead clock anchor chain is removed', () => {
  const defaultBin = path.join(os.homedir(), '.local', 'bin', 'chip-netlist');
  const bundledBin = path.join(ROOT, 'scripts', 'tools', 'chip-netlist.py');
  const netlistBin =
    process.env.CHIP_NETLIST_BIN ||
    (fs.existsSync(defaultBin) ? defaultBin : fs.existsSync(bundledBin) ? bundledBin : 'chip-netlist');

  const res = spawnSync(
    netlistBin,
    ['build', '--root', ROOT, '--strict', '--require-registry', '--enforce-reuse', '--enforce-zero-branch'],
    { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 },
  );
  assert.equal(
    res.status,
    0,
    `chip-netlist strict audit failed (exit ${res.status}): ${res.stderr || res.stdout}`,
  );

  const netlist = JSON.parse(res.stdout);
  assert.deepEqual(netlist.topology_errors, []);
  assert.deepEqual(netlist.registry_errors, []);
  assert.deepEqual(netlist.reuse_errors, []);
  assert.deepEqual(netlist.zero_branch_errors, []);
  assert.equal(netlist.summary.empty_cold_circuits, 0);
  assert.equal(netlist.summary.single_chip_circuits, 0);

  for (const [relPath, needle, expected] of SOURCE_ASSERTIONS) {
    const source = fs.readFileSync(path.join(ROOT, relPath), 'utf8');
    assert.equal(
      source.includes(needle),
      expected,
      `${relPath} ${expected ? 'must retain' : 'still retains removed symbol'}: ${needle}`,
    );
  }
});
