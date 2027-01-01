import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const buildRs = readFileSync(
  fileURLToPath(new URL('../../crates/ha-operators/build.rs', import.meta.url)),
  'utf8',
);

const removedKeys = [
  'android_storage_policy_op.rs::is_valid_mount_alias',
  'cache_slot_op.rs::is_non_public_host',
  'charter_op.rs::CharterStatus::parse_str',
  'charter_op.rs::CrossProjectSyncMode::parse_str',
  'charter_op.rs::DeliveryStopPolicy::parse_str',
  'fsm/approval_policy_op.rs::authorize_approval_resolution_with_role',
  'fsm/object_coupling_table.rs::CloseOutcomeKind::from_outcome_str',
  'fsm/task_fsm_op.rs::STAGE_UPDATES',
  'fsm/ticket_fsm_op.rs::lookup_ticket_kind_spec',
  'image_gen_op.rs::normalize_image_size',
  'patrol_op.rs::resolve_timezone_offset',
  'system_metrics_op.rs::PowerTier::parse_wire',
];

test('G15 legacy string-branch allowlist stays burned down to 48 entries', () => {
  for (const key of removedKeys) {
    assert.equal(
      buildRs.includes(`"${key}"`),
      false,
      `${key} must remain removed from the G15 allowlist`,
    );
  }
  const block = buildRs.match(/ALLOWED_G15_LEGACY_STRING_MATCH_FNS:[^=]*= &\[([\s\S]*?)\n\];/)?.[1] ?? '';
  const entries = block.match(/^\s*"[^"]+",$/gm) ?? [];
  assert.ok(entries.length <= 48, `G15 allowlist must not grow beyond 48 entries, got ${entries.length}`);
});
