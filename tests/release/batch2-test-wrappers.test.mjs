import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

const SOURCE_ASSERTIONS = [
  ['crates/ha-operators/src/subjects/s5_turn_context_plan/context_op/budget.rs', 'pub fn for_window(', false],
  ['crates/ha-operators/src/subjects/s5_turn_context_plan/context_op/budget.rs', 'pub fn for_window_with_threshold(', true],
  ['crates/ha-operators/src/subjects/s5_turn_context_plan/context_op/telemetry.rs', 'pub const fn as_label(', false],
  ['crates/ha-operators/src/fsm/circuit_fsm_op.rs', 'pub fn circuit_cooldown_remaining_ms(', false],
  ['crates/ha-operators/src/fsm/stall_watchdog_op.rs', 'pub const fn internal_blocked(', false],
  ['crates/ha-operators/src/fsm/turn_fsm_op.rs', 'pub fn error_decision(', false],
  ['crates/ha-operators/src/fsm/turn_fsm_op.rs', 'pub fn error_plan(', true],
  ['crates/ha-operators/src/mcp_op.rs', 'pub fn render_static_mcp_catalog_lines(', false],
  ['crates/ha-operators/src/subjects/s7_telemetry/stats_op.rs', 'pub fn aggregate_usage_stats_with_known_patterns(', false],
  ['crates/ha-operators/src/subjects/s4_execution/s4_swarm_spawn/policy.rs', 'pub fn expand_swarm_spawn_shards(', false],
  ['crates/ha-operators/src/subjects/s4_execution/s4_swarm_spawn/policy.rs', 'pub fn expand_swarm_spawn_shards_with_policy(', true],
  ['crates/ha-operators/src/tool_ops/mod.rs', 'pub async fn run_tool_operator(', false],
  ['crates/ha-operators/src/tool_ops/mod.rs', 'pub async fn run_tool_operator_with_cancel(', true],
  ['crates/ha-operators/src/subjects/s6_escalation_intake/user_reply_op.rs', 'pub fn format_user_reply_markdown(', false],
  ['crates/ha-operators/src/wasm_chips/budget.rs', 'pub fn decide_checkpoint_rotation_wasm(', false],
  ['crates/ha-runtime/src/intake.rs', 'pub fn route_to_project_explicit(', false],
  ['crates/ha-runtime/src/managed_exec/runtime_jobs.rs', 'pub fn set_exec_sync_grace_ms(', false],
  ['crates/ha-runtime/src/managed_exec/runtime_jobs.rs', 'pub fn set_managed_exec_coalesce_window_ms(', false],
  ['crates/ha-runtime/src/review_gate.rs', 'pub fn return_ownership_to_creator(', false],
  ['crates/ha-config/src/tools.rs', 'pub fn model_exposed_tools_for_mask(', false],
  ['crates/ha-config/src/tools.rs', 'pub fn default_allowed_tools(', false],
  ['crates/ha-config/src/tools.rs', 'pub fn authorized_tools_for_mask(', true],
];

test('batch 2: netlist stays strict/registry/reuse/zero-branch clean and test-only wrappers are removed', () => {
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