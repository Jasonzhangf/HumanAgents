import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const APPSDK_REV = '5fbcede8f4499fc5942e17e3045a2f1a61b88032';
const TOUCHED_CHIP_FILES = [
  'crates/ha-operators/src/fsm/table_engine.rs',
  'crates/ha-operators/src/shared_chips.rs',
  'crates/ha-operators/src/subjects/s11_project_center/s11_graph_semantic_plan.rs',
  'crates/ha-operators/src/subjects/s7_telemetry/s7_usage_telemetry_plan.rs',
  'crates/ha-operators/src/subjects/s5_turn_context_plan/checkpoint_tree_op.rs',
  'crates/ha-operators/src/fsm/connection_route_fsm_op.rs',
  'crates/ha-operators/src/ota_op.rs',
];

test('Z3D: HumanAgent pins AppSDK v0.1.0041 and absorbed operator delegations stay netlist-clean', () => {
  const cargoToml = fs.readFileSync(path.join(ROOT, 'Cargo.toml'), 'utf8');
  const runtimeMatch = cargoToml.match(/pipeline_runtime\s*=\s*\{[^}]*rev\s*=\s*"([0-9a-f]{40})"/);
  const compilerMatch = cargoToml.match(/appsdk-chip-compiler\s*=\s*\{[^}]*rev\s*=\s*"([0-9a-f]{40})"/);
  assert.equal(runtimeMatch?.[1], APPSDK_REV, 'pipeline_runtime must pin AppSDK v0.1.0041');
  assert.equal(compilerMatch?.[1], APPSDK_REV, 'appsdk-chip-compiler must pin AppSDK v0.1.0041');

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
  for (const relPath of TOUCHED_CHIP_FILES) {
    assert.ok(netlist.file_index[relPath], `${relPath} must remain indexed by chip-netlist`);
  }
});
