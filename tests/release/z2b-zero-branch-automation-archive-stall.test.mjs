import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

const Z2B_CIRCUIT_PURE_FILES = [
  'crates/ha-operators/src/shared_chips.rs',
  'crates/ha-operators/src/subjects/s4_execution/close_turn.rs',
  'crates/ha-operators/src/subjects/s8_knowledge_design/s8_design_lifecycle.rs',
  'crates/ha-operators/src/subjects/s5_turn_verification/s5_terminal_review_plan.rs',
  'crates/ha-operators/src/subjects/s2_bug_automation.rs',
  'crates/ha-operators/src/subjects/s4_execution/s4_archive_dag_settlement.rs',
  'crates/ha-operators/src/subjects/s7_stall_deadlock_plan.rs',
];

test('Z2B: s2_bug_automation.rs, s4_archive_dag_settlement.rs, and s7_stall_deadlock_plan.rs pass @chip:circuit-pure --enforce-zero-branch', () => {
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
    `chip-netlist strict zero-branch audit failed (exit ${res.status}): ${res.stderr || res.stdout}`,
  );

  const netlist = JSON.parse(res.stdout);
  assert.deepEqual(netlist.topology_errors, []);
  assert.deepEqual(netlist.registry_errors, []);
  assert.deepEqual(netlist.reuse_errors, []);
  assert.deepEqual(netlist.zero_branch_errors, []);

  for (const relPath of Z2B_CIRCUIT_PURE_FILES) {
    assert.ok(
      netlist.circuit_pure_files.includes(relPath),
      `${relPath} must be governed by // @chip:circuit-pure`,
    );
  }

  const expectedCircuitCounts = [
    ['crates/ha-operators/src/subjects/s2_bug_automation.rs', 2],
    ['crates/ha-operators/src/subjects/s4_execution/s4_archive_dag_settlement.rs', 2],
    ['crates/ha-operators/src/subjects/s7_stall_deadlock_plan.rs', 2],
  ];
  for (const [file, expectedCount] of expectedCircuitCounts) {
    const count = netlist.circuits.filter((c) => c.file === file).length;
    assert.equal(count, expectedCount, `expected ${expectedCount} circuits in ${file}, got ${count}`);
  }
});
