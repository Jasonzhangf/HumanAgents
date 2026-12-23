import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

// Indexed production files touched by batch F1 (operators dead-code removal).
// The gate's netlist file_index resolves the same set for `origin/main..HEAD`.
const COVERED = [
  'crates/ha-config/src/skills.rs',
  'crates/ha-operators/src/shared_chips.rs',
  'crates/ha-operators/src/subjects/s11_projection/status_projection_op.rs',
  'crates/ha-operators/src/subjects/s6_escalation_intake/chat_intake_route.rs',
  'crates/ha-operators/src/subjects/s11_projection/s11_session_live_projection.rs',
];

// Removed test-only / duplicate-dead symbols, scoped to production sources.
const DEAD_SYMBOLS = {
  'crates/ha-config/src/skills.rs': ['role_system_prompt'],
  'crates/ha-operators/src/shared_chips.rs': [
    'evaluate_timer_fire_admission_via_chip',
    'is_ready_dependency_dependent_candidate',
  ],
  'crates/ha-operators/src/subjects/s11_projection/status_projection_op.rs': [
    'AGENT_ROLE_UI_META_TABLE',
    'AgentRoleUiMetaRow',
    'agent_role_meta',
  ],
  'crates/ha-operators/src/subjects/s6_escalation_intake/chat_intake_route.rs': [
    'fn evaluate_chat_preemption_for_agent(',
  ],
  'crates/ha-operators/src/subjects/s11_projection/s11_session_live_projection.rs': [
    'select_settled_prose_updates',
  ],
};

test('F1: netlist stays strict/registry/reuse clean and F1 dead wrappers/legacy table are removed', () => {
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
    for (const needle of DEAD_SYMBOLS[relPath]) {
      assert.equal(
        source.includes(needle),
        false,
        `${relPath} still retains removed dead symbol: ${needle}`,
      );
    }
  }
});
