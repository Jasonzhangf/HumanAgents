import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const TARGETS = [
  'crates/ha-operators/src/subjects/s11_project_center/project_center_op/dead_upstream.rs',
  'crates/ha-operators/src/subjects/s11_project_center/project_center_op/overview_priority.rs',
  'crates/ha-operators/src/subjects/s11_project_center/project_center_op/swarm_wake.rs',
  'crates/ha-operators/src/fsm/memory_approval_fsm_op.rs',
];

test('Z2X: dead upstream, overview priority, swarm wake and memory approval pass @chip:circuit-pure --enforce-zero-branch', () => {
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
  assert.equal(res.status, 0, `chip-netlist failed: ${res.stderr || res.stdout}`);
  const netlist = JSON.parse(res.stdout);
  assert.deepEqual(netlist.topology_errors, []);
  assert.deepEqual(netlist.registry_errors, []);
  assert.deepEqual(netlist.reuse_errors, []);
  assert.deepEqual(netlist.zero_branch_errors, []);
  for (const relPath of TARGETS) {
    assert.ok(netlist.circuit_pure_files.includes(relPath), `${relPath} must be circuit-pure`);
  }
});
