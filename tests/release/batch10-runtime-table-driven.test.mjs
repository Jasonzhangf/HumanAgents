import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

const NOT_CONTAINS = [
  ['crates/ha-runtime/src/workspace/registry.rs', 'p.agents.retain(|a|'],
  ['crates/ha-runtime/src/workspace/registry.rs', 'DEFAULT_AGENT_SEED_TABLE'],
  ['crates/ha-runtime/src/browser_bridge/mod.rs', 'if (op === "close")'],
  ['crates/ha-runtime/src/browser_bridge/mod.rs', 'if (ev.kind === "click")'],
  ['crates/ha-runtime/src/inbox.rs', 'InboxItemStatus::Queued | InboxItemStatus::Claimed'],
  ['crates/ha-runtime/src/inbox.rs', 'it.status == InboxItemStatus::Claimed'],
  ['crates/ha-operators/src/cluster_op.rs', 'matches!(\n        env.kind'],
  ['crates/ha-ui/src/ops/task_fsm_gate_op.rs', 'if snap.pending_approval.is_some()'],
  ['docs/ui/views/project-overview.js', "if (action?.type === 'toggle')"],
  ['docs/ui/views/project-overview.js', "if (route.view === 'design'"],
  ['docs/ui/operators/checkpoint-view.js', "if (kind === 'markdown')"],
  ['docs/ui/operators/session-stream-chips.js', "if (role === 'assistant')"],
  ['docs/ui/components/composer-provider-picker.js', "if (spec.kind === 'codex-oauth')"],
  ['crates/ha-runtime/src/codex_oauth.rs', 'if kind == "agy"'],
  ['crates/ha-runtime/src/codex_oauth.rs', 'if kind == "pi"'],
  ['crates/ha-runtime/src/task_lifecycle/queries.rs', 'role == ha_types::ConsoleAgentRole::Ceo'],
];

const CONTAINS = [
  ['crates/ha-operators/src/runtime_policy_tables.rs', 'DEFAULT_AGENT_SEED_TABLE'],
  ['crates/ha-operators/src/runtime_policy_tables.rs', 'LEGACY_AGENT_NAME_ALIAS_TABLE'],
  ['crates/ha-operators/src/runtime_policy_tables.rs', 'CHAT_SESSION_DEFAULT_TITLE_TABLE'],
  ['crates/ha-operators/src/runtime_policy_tables.rs', 'SWARM_MEMBER_ROLE_TAG_TABLE'],
  ['crates/ha-operators/src/runtime_policy_tables.rs', 'EGO_BROWSER_OP_SCRIPT_TABLE'],
  ['crates/ha-operators/src/runtime_policy_tables.rs', 'BROWSER_HUMAN_INPUT_SCRIPT_TABLE'],
  ['crates/ha-operators/src/runtime_policy_tables.rs', 'AGENT_TASK_PROJECT_SCOPE_TABLE'],
  ['crates/ha-operators/src/runtime_policy_tables.rs', 'PROVIDER_DISCOVERY_KIND_TABLE'],
  ['crates/ha-operators/src/cluster_op.rs', 'CLUSTER_ENVELOPE_KIND_POLICY_TABLE'],
  ['crates/ha-operators/src/cluster_op.rs', 'CLUSTER_LEADERSHIP_DECISION_TABLE'],
  ['crates/ha-runtime/src/workspace/registry.rs', 'reconcile_default_agents'],
  ['crates/ha-runtime/src/browser_bridge/mod.rs', 'build_ego_handlers_js'],
  ['crates/ha-runtime/src/browser_bridge/mod.rs', 'build_human_input_handlers_js'],
  ['crates/ha-runtime/src/inbox.rs', 'is_inbox_active(it.status)'],
  ['crates/ha-runtime/src/inbox.rs', 'should_reclaim_stale_claimed'],
  ['crates/ha-ui/src/ops/task_fsm_gate_op.rs', 'TASK_STATUS_SHORT_LABEL_TABLE'],
  ['docs/ui/views/project-overview.js', 'SWARM_CONCURRENCY_TRANSITION_TABLE'],
  ['docs/ui/views/project-overview.js', 'URGENT_OPEN_ROUTE_TABLE'],
  ['docs/ui/operators/checkpoint-view.js', 'DELIVERABLE_FILE_KIND_TABLE'],
  ['docs/ui/operators/checkpoint-view.js', 'DELIVERABLE_BADGE_META_TABLE'],
  ['docs/ui/operators/checkpoint-view.js', 'FILE_LINK_ICON_TABLE'],
  ['docs/ui/operators/session-stream-chips.js', 'UI_MESSAGE_CHANNEL_RULE_TABLE'],
  ['docs/ui/operators/provider-kind-table.js', "pickerBadge: '[Codex]'"],
  ['docs/ui/components/composer-provider-picker.js', 'spec.pickerBadge'],
];

test('batch 10: remaining handwritten runtime/UI decisions are table-derived and netlist stays strict clean', () => {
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

  for (const [relPath, needle] of NOT_CONTAINS) {
    const source = fs.readFileSync(path.join(ROOT, relPath), 'utf8');
    assert.equal(source.includes(needle), false, `${relPath} still contains handwritten branch: ${needle}`);
  }
  for (const [relPath, needle] of CONTAINS) {
    const source = fs.readFileSync(path.join(ROOT, relPath), 'utf8');
    assert.equal(source.includes(needle), true, `${relPath} must contain table/consumer: ${needle}`);
  }
});
