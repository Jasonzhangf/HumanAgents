import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

const NOT_CONTAINS = [
  [
    'crates/ha-runtime/src/design.rs',
    'session.status == DesignSessionStatus::Running',
  ],
  [
    'crates/ha-runtime/src/design.rs',
    's.status == DesignSessionStatus::Running',
  ],
  [
    'crates/ha-runtime/src/design.rs',
    'session.status != DesignSessionStatus::Running',
  ],
  [
    'crates/ha-runtime/src/design.rs',
    'sess_before.status != DesignSessionStatus::Running',
  ],
  ['crates/ha-operators/src/fsm/design_fsm_op.rs', 'op as usize'],
];

const CONTAINS = [
  ['crates/ha-runtime/src/design.rs', 'design_session_allows_participant_update('],
  ['crates/ha-runtime/src/design.rs', 'is_design_session_running('],
  ['crates/ha-runtime/src/design.rs', 'should_apply_transition'],
  ['crates/ha-operators/src/fsm/design_fsm_op.rs', 'DESIGN_SESSION_DENY_REASON_ROWS'],
  ['crates/ha-operators/src/fsm/design_fsm_op.rs', 'DESIGN_ROUND_DENY_REASON_ROWS'],
  ['crates/ha-operators/src/fsm/design_fsm_op.rs', 'DESIGN_STATUS_STATE_ROWS'],
  ['crates/ha-operators/src/subjects/s8_knowledge_design/s8_design_lifecycle.rs', 'should_apply_transition'],
];

test('batch 9: design FSM guards are table-derived and netlist stays strict clean', () => {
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

  for (const [relPath, needle] of NOT_CONTAINS) {
    const source = fs.readFileSync(path.join(ROOT, relPath), 'utf8');
    assert.equal(
      source.includes(needle),
      false,
      `${relPath} still contains handwritten guard: ${needle}`,
    );
  }
  for (const [relPath, needle] of CONTAINS) {
    const source = fs.readFileSync(path.join(ROOT, relPath), 'utf8');
    assert.equal(source.includes(needle), true, `${relPath} must consume table owner: ${needle}`);
  }
});