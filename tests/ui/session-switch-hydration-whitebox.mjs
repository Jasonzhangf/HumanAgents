import test from 'node:test';
import assert from 'node:assert/strict';

import { UiBootTierPlanChip } from '../../docs/ui/operators/runtime-sync-chips.js';

const VALID_MAIN_TABS = new Set([
  'overview',
  'board',
  'members',
  'graph',
  'design',
  'bugs',
  'tickets',
  'patrol',
  'browser',
  'inbox',
]);

test('UiBootTierPlanChip.evaluatePersistedRestore: preserves saved Session view and expands non-global project', () => {
  assert.equal(typeof UiBootTierPlanChip.evaluatePersistedRestore, 'function');

  const restoredSession = UiBootTierPlanChip.evaluatePersistedRestore({
    savedSelection: {
      source: 'storage',
      projId: 'proj-cb4a27fd',
      agentKey: 'proj-cb4a27fd:tech_master',
      scopeType: 'workspace',
      hasExplicitPanel: true,
      activePanel: null,
    },
    validMainTabPanels: VALID_MAIN_TABS,
  });
  assert.equal(restoredSession.matchedRule, 'saved_session_or_legacy');
  assert.equal(restoredSession.nextActivePanel, null);
  assert.equal(restoredSession.shouldExpandProject, true);

  const legacySession = UiBootTierPlanChip.evaluatePersistedRestore({
    savedSelection: {
      source: 'storage',
      projId: 'proj-cb4a27fd',
      agentKey: 'proj-cb4a27fd:tech_master',
      scopeType: 'workspace',
      hasExplicitPanel: false,
      activePanel: null,
    },
    validMainTabPanels: VALID_MAIN_TABS,
  });
  assert.equal(legacySession.matchedRule, 'saved_session_or_legacy');
  assert.equal(legacySession.nextActivePanel, null);
  assert.equal(legacySession.shouldExpandProject, true);

  const restoredBoard = UiBootTierPlanChip.evaluatePersistedRestore({
    savedSelection: {
      source: 'storage',
      projId: 'proj-cb4a27fd',
      agentKey: 'proj-cb4a27fd:tech_master',
      scopeType: 'workspace',
      hasExplicitPanel: true,
      activePanel: 'board',
    },
    validMainTabPanels: VALID_MAIN_TABS,
  });
  assert.equal(restoredBoard.matchedRule, 'saved_valid_tab_panel');
  assert.equal(restoredBoard.nextActivePanel, 'board');
  assert.equal(restoredBoard.shouldExpandProject, true);

  const urlOverride = UiBootTierPlanChip.evaluatePersistedRestore({
    savedSelection: {
      source: 'url',
      projId: 'global',
      agentKey: 'global:tech_master',
      scopeType: 'global',
      hasExplicitPanel: false,
      activePanel: null,
    },
    validMainTabPanels: VALID_MAIN_TABS,
  });
  assert.equal(urlOverride.matchedRule, 'url_override');
  assert.equal(urlOverride.nextActivePanel, null);
  assert.equal(urlOverride.shouldExpandProject, false);

  const coldBoot = UiBootTierPlanChip.evaluatePersistedRestore({
    savedSelection: null,
    validMainTabPanels: VALID_MAIN_TABS,
  });
  assert.equal(coldBoot.matchedRule, 'cold_boot_no_selection');
  assert.equal(coldBoot.nextActivePanel, 'overview');
  assert.equal(coldBoot.shouldExpandProject, false);
});

test('UiBootTierPlanChip.evaluateSessionHydration: hydrates when cached meta exists but hydratedChatAgentKey differs, and defers during same-epoch refresh', () => {
  assert.equal(typeof UiBootTierPlanChip.evaluateSessionHydration, 'function');

  assert.equal(
    UiBootTierPlanChip.evaluateSessionHydration({
      agentKey: '',
      hydratedChatAgentKey: null,
      hasLoadedMeta: false,
      pendingChat: false,
      pendingChatQueue: false,
      refreshInFlight: false,
      refreshInFlightEpoch: -1,
      currentEpoch: 1,
    }).action,
    'skip',
  );

  assert.equal(
    UiBootTierPlanChip.evaluateSessionHydration({
      agentKey: 'proj-cb4a27fd:tech_master',
      hydratedChatAgentKey: null,
      hasLoadedMeta: true,
      pendingChat: false,
      pendingChatQueue: false,
      refreshInFlight: true,
      refreshInFlightEpoch: 3,
      currentEpoch: 3,
    }).action,
    'defer_to_active_refresh',
  );

  assert.equal(
    UiBootTierPlanChip.evaluateSessionHydration({
      agentKey: 'proj-cb4a27fd:tech_master',
      hydratedChatAgentKey: null,
      hasLoadedMeta: true,
      pendingChat: false,
      pendingChatQueue: false,
      refreshInFlight: false,
      refreshInFlightEpoch: -1,
      currentEpoch: 3,
    }).action,
    'hydrate_now',
  );

  assert.equal(
    UiBootTierPlanChip.evaluateSessionHydration({
      agentKey: 'proj-cb4a27fd:tech_master',
      hydratedChatAgentKey: 'proj-cb4a27fd:tech_master',
      hasLoadedMeta: true,
      pendingChat: false,
      pendingChatQueue: false,
      refreshInFlight: false,
      refreshInFlightEpoch: -1,
      currentEpoch: 3,
    }).action,
    'skip',
  );
});

test('UiBootTierPlanChip.evaluateChatCommit: commits cached 304 delta when agent is not yet hydrated and drops stale agent replies', () => {
  assert.equal(typeof UiBootTierPlanChip.evaluateChatCommit, 'function');

  assert.equal(
    UiBootTierPlanChip.evaluateChatCommit({
      agentKey: 'proj-old:tech_master',
      activeAgentKey: 'proj-cb4a27fd:tech_master',
      hydratedChatAgentKey: null,
      unchanged: false,
      hasDirtySet: true,
    }).action,
    'drop_stale_agent',
  );

  assert.equal(
    UiBootTierPlanChip.evaluateChatCommit({
      agentKey: 'proj-cb4a27fd:tech_master',
      activeAgentKey: 'proj-cb4a27fd:tech_master',
      hydratedChatAgentKey: null,
      unchanged: true,
      hasDirtySet: true,
    }).action,
    'commit_chat_delta',
  );

  assert.equal(
    UiBootTierPlanChip.evaluateChatCommit({
      agentKey: 'proj-cb4a27fd:tech_master',
      activeAgentKey: 'proj-cb4a27fd:tech_master',
      hydratedChatAgentKey: 'proj-cb4a27fd:tech_master',
      unchanged: true,
      hasDirtySet: true,
    }).action,
    'meta_only',
  );
});
