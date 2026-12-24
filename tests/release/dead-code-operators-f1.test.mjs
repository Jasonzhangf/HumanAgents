import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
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

// Netlist strict/registry/reuse/zero-branch enforcement is owned by chip-netlist-strict.test.mjs.
test('F1: dead wrappers and legacy role meta table remain removed from covered files', () => {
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
