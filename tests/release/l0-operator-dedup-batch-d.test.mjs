import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

// Indexed production files touched by batch D (L0 operator deduplication).
// The gate's netlist file_index resolves the same set for `origin/main..HEAD`.
const COVERED = [
  'crates/ha-config/src/loader/mod.rs',
  'crates/ha-config/src/loader/provider_pool.rs',
  'crates/ha-operators/src/fsm/dispatch_policy_op/kind_admission.rs',
  'crates/ha-operators/src/fsm/dispatch_policy_op/plan_tables.rs',
  'crates/ha-operators/src/fsm/dispatch_policy_op/swarm_role.rs',
  'crates/ha-operators/src/fsm/dispatch_policy_op/swarm_send.rs',
  'crates/ha-operators/src/fsm/managed_exec_fsm_op.rs',
  'crates/ha-operators/src/fsm/runtime_policy_dag.rs',
  'crates/ha-operators/src/image_gen_op.rs',
  'crates/ha-operators/src/mcp_op.rs',
  'crates/ha-operators/src/ota_op.rs',
  'crates/ha-operators/src/patrol_op.rs',
  'crates/ha-operators/src/pi_cli_op.rs',
  'crates/ha-operators/src/subjects/s10_provider_routing/provider_health_op.rs',
  'crates/ha-operators/src/subjects/s10_provider_routing/provider_routing_op.rs',
  'crates/ha-operators/src/subjects/s5_turn_verification/review_op/circuit_breaker.rs',
  'crates/ha-operators/src/subjects/s5_turn_verification/review_op/ownership_verdict.rs',
  'crates/ha-operators/src/subjects/s7_telemetry/stats_op.rs',
  'crates/ha-operators/src/subjects/s5_turn_settlement/stream_fold_op.rs',
  'crates/ha-operators/src/task_ops.rs',
  'crates/ha-operators/src/zterm_bridge_op.rs',
  'crates/ha-server/src/routes/query_table.rs',
  'crates/ha-types/src/identity.rs',
  'crates/ha-types/src/ontology/mod.rs',
  'crates/ha-ui/src/live_sync/bootstrap.rs',
  'crates/ha-ui/src/store.rs',
];

// Legacy Option-fallback trim/filter that `parse_gate::first_non_empty` replaces.
// Iterator-element filters over a `.split(...)` stream are a different semantics
// and are out of scope for this batch (they remain in their owning module).
const LEGACY_B = /\.map\(str::trim\)\.filter\(\|s\| !s\.is_empty\(\)\)/;
// Legacy scalar take/collect that `parse_gate::truncate_chars(.., "")` replaces.
const LEGACY_C = /\.chars\(\)\.take\(\d+\)\.collect::<String>\(\)/;

test('BATCH D: netlist stays strict/registry/reuse clean and covered files delegate to AppSDK L0 operators', () => {
  const defaultBin = path.join(os.homedir(), '.local', 'bin', 'chip-netlist');
  const bundledBin = path.join(ROOT, 'scripts', 'tools', 'chip-netlist.py');
  const netlistBin =
    process.env.CHIP_NETLIST_BIN ||
    (fs.existsSync(defaultBin) ? defaultBin : fs.existsSync(bundledBin) ? bundledBin : 'chip-netlist');

  const res = spawnSync(
    netlistBin,
    ['build', '--root', ROOT, '--strict', '--require-registry', '--enforce-reuse'],
    { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 },
  );
  assert.equal(
    res.status,
    0,
    `chip-netlist strict registry/reuse audit failed (exit ${res.status}): ${res.stderr || res.stdout}`,
  );

  const netlist = JSON.parse(res.stdout);
  assert.deepEqual(netlist.topology_errors, []);
  assert.deepEqual(netlist.registry_errors, []);
  assert.deepEqual(netlist.reuse_errors, []);

  for (const relPath of COVERED) {
    const source = fs.readFileSync(path.join(ROOT, relPath), 'utf8');
    const lines = source.split('\n');
    const legacyB = lines.filter((line) => LEGACY_B.test(line) && !line.includes('.split('));
    const legacyC = lines.filter((line) => LEGACY_C.test(line));
    assert.equal(legacyB.length, 0, `${relPath} still has legacy trim/filter fallback: ${legacyB.join(' | ')}`);
    assert.equal(legacyC.length, 0, `${relPath} still has legacy chars().take() collect: ${legacyC.join(' | ')}`);
  }
});
