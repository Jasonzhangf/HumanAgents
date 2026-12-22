import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const SYMBOLS = [
  ["docs/ui/api/client.js", "API_OP_METHOD_TABLE"],
  ["docs/ui/api/client.js", "API_QUERY_METHOD_TABLE"],
  ["docs/ui/api/client.js", "API_REST_METHOD_TABLE"],
  ["docs/ui/api/client.js", "API_ETAG_QUERY_TABLE"],
  ["docs/ui/api/node-pool.js", "isReadOnlyNodeRequest"],
  ["docs/ui/components/changes-modal.js", "renderDiffWithLineNumbers"],
  ["docs/ui/components/changes-modal.js", "renderChangesModalContent"],
  ["docs/ui/components/composer-mcp-picker.js", "closeComposerMcpPicker"],
  ["docs/ui/components/composer-provider-picker.js", "formatProviderKindBadge"],
  ["docs/ui/components/composer-provider-picker.js", "closeComposerProviderPicker"],
  ["docs/ui/components/deliverable-renderer.js", "openHtmlDeliverableModal"],
  ["docs/ui/components/task-card.js", "renderFailedBranch"],
  ["docs/ui/components/task-card.js", "renderCheckpointTree"],
  ["docs/ui/components/task-card.js", "getSubtasksForRoot"],
  ["docs/ui/components/task-card.js", "renderSubtasksHtml"],
  ["docs/ui/components/task-card.js", "BOARD_CARD_OP_TABLE"],
  ["docs/ui/components/vault-modal.js", "closeVaultModal"],
  ["docs/ui/operators/agent-identity.js", "resolveRoleKeyOf"],
  ["docs/ui/operators/agent-identity.js", "lookupAgentRoleMeta"],
  ["docs/ui/operators/agent-identity.js", "createVirtualPeerAgent"],
  ["docs/ui/operators/agent-identity.js", "UI_SELECTION_RESOLUTION_TABLE"],
  ["docs/ui/operators/composer-routing-chips.js", "COMPOSER_ROUTING_SCOPE_TABLE"],
  ["docs/ui/operators/composer-submit-chips.js", "COMPOSER_FILE_ATTACHMENT_POLICY_TABLE"],
  ["docs/ui/operators/op-table.js", "escapeAttr"],
  ["docs/ui/operators/op-table.js", "MEMORY_SCOPE_APPROVE_LABEL_META"],
  ["docs/ui/operators/runtime-sync-chips.js", "UI_PERSISTED_SELECTION_RESTORE_TABLE"],
  ["docs/ui/operators/runtime-sync-chips.js", "UI_SESSION_HYDRATION_POLICY_TABLE"],
  ["docs/ui/operators/runtime-sync-chips.js", "UI_CHAT_COMMIT_POLICY_TABLE"],
  ["docs/ui/operators/session-stream-chips.js", "UI_STREAM_ALERT_REASON_TABLE"],
  ["docs/ui/operators/session-stream-chips.js", "resolveLiveStepDisplayMeta"],
  ["docs/ui/operators/status-selector.js", "evaluateReviewOwnerHumanWaitScope"],
  ["docs/ui/operators/task-activity.js", "ACTIVITY_TIMER_MODE_TABLE"],
  ["docs/ui/operators/task-stats-format.js", "computeCacheHitRatePct"],
  ["docs/ui/operators/task-stats-format.js", "formatCacheHitRateText"],
  ["docs/ui/operators/ui-route-table.js", "UI_RESPONSIVE_LAYOUT_TABLE"],
  ["docs/ui/state/store.js", "UI_STORE_SCHEMA_TABLE"],
  ["docs/ui/views/board-view.js", "BOARD_LANE_TAB_TABLE"],
  ["docs/ui/views/members-view.js", "MEMBERS_GROUP_TAB_TABLE"],
  ["docs/ui/views/project-overview.js", "OWNER_ROLE_LABEL_TABLE"],
  ["docs/ui/views/project-overview.js", "ATTENTION_KIND_META_TABLE"],
  ["docs/ui/views/project-overview.js", "DELIVERY_OUTCOME_LABEL_TABLE"],
  ["docs/ui/views/project-overview.js", "PATROL_TONE_BADGE_TABLE"],
];

test('batch 6: internal-only UI helpers/tables drop redundant export modifiers but remain defined', () => {
  for (const [relPath, symbol] of SYMBOLS) {
    const source = fs.readFileSync(path.join(ROOT, relPath), 'utf8');
    const exported = new RegExp(`^export\\s+(?:async\\s+)?(?:const|function)\\s+${symbol}\\b`, 'm');
    const defined = new RegExp(`^(?:async\\s+)?(?:const|function)\\s+${symbol}\\b`, 'm');
    assert.equal(exported.test(source), false, `${relPath} still exports internal-only ${symbol}`);
    assert.equal(defined.test(source), true, `${relPath} must keep defining ${symbol}`);
  }
});
