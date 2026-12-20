import { readFile } from 'node:fs/promises';
import assert from 'node:assert/strict';
import {
  UI_NAV_ACTION_TABLE,
  OVERVIEW_VIEW_ROUTE_TABLE,
  PROJECT_CENTER_TAB_TABLE,
  SSE_DELTA_ACTION_TABLE,
  SSE_WINDOW_EVENT_TABLE,
  applyUiNavTransition,
  captureNavGuard,
  getMemberStatusSchemas,
  getProjectCenterTabs,
  hydrateUiRoutesFromBackend,
  isNavGuardCurrent,
  resolveProjectCenterTabBar,
  resolveSseDeltaAction,
  resolveSseWindowEvent,
  resolveUiViewShell,
  resolveSessionSurface,
  resolveLiveZoneDefaultOpen,
  resolveActiveModuleLoadSpec,
  resolveImplicitSessionFocus,
  resolveSessionScrollIntent,
  resolveOverviewViewRoute,
} from '../../docs/ui/operators/ui-route-table.js';
import { hydrateUiSchemaFromBackend, isUiStatusSchemaHydrated } from '../../docs/ui/operators/op-table.js';
import {
  isMemoryBackgroundTask,
  isHumanApprovalRequired,
} from '../../docs/ui/operators/status-selector.js';
import {
  commitUiStateDelta,
  deriveScopedTasks,
} from '../../docs/ui/operators/ui-state-dag.js';
import {
  PROVIDER_KIND_TABLE,
  PROVIDER_ROLE_SLOT_TABLE,
  hydrateProviderDefaultsFromBackend,
  makeEmptyProviderDraft,
  hydrateProviderEditDraft,
  normalizeProviderSavePayload,
} from '../../docs/ui/operators/provider-kind-table.js';
import { buildPhaseDispatcher } from '../../docs/ui/operators/dom-action-table.js';
import {
  abortInFlightNavigationReads,
  apiClient,
  getNavigationReadSignal,
  isAbortError,
} from '../../docs/ui/api/client.js';


// U5: backend `/api/system/ui-schema` is the only status-table source; hydrate the checked-in
// fixture (drift-guarded by `crates/ha-server/tests/ui_schema_fixture.rs`) before status projections.
const UI_SCHEMA_FIXTURE = JSON.parse(
  await readFile(new URL('../fixtures/ui-schema.json', import.meta.url), 'utf8'),
);
assert.equal(isUiStatusSchemaHydrated(), false, 'status tables must start unhydrated (zero local copy)');
// Status projection tables only; provider defaults keep their own dedicated hydration assertions below.
hydrateUiSchemaFromBackend({
  taskStatuses: UI_SCHEMA_FIXTURE.taskStatuses,
  bugStatuses: UI_SCHEMA_FIXTURE.bugStatuses,
  ticketStatuses: UI_SCHEMA_FIXTURE.ticketStatuses,
  designStatuses: UI_SCHEMA_FIXTURE.designStatuses,
  memoryStatuses: UI_SCHEMA_FIXTURE.memoryStatuses,
  roleVisibility: UI_SCHEMA_FIXTURE.roleVisibility,
  sliceContracts: UI_SCHEMA_FIXTURE.sliceContracts,
});
assert.equal(isUiStatusSchemaHydrated(), true, 'fixture hydration must succeed');



// Table 1: UI_NAV_ACTION_TABLE Transition Matrix
const NAV_MATRIX = [
  {
    name: 'enter_implicit_session clears stale board panel, enters agent viewMode, and keeps taskId',
    init: { viewMode: 'agent', activePanel: 'board', agentKey: 'proj-a:explicit', selectedTaskId: null, expandedProjIds: new Set() },
    action: 'enter_implicit_session',
    payload: { agentKey: 'proj-a:implicit', projId: 'proj-a', taskId: 'task-imp-1', scopeType: 'workspace' },
    expectOk: true,
    expect: { viewMode: 'agent', activePanel: null, agentKey: 'proj-a:implicit', selectedTaskId: 'task-imp-1', sessionStickToBottom: true },
  },
  {
    name: 'open_task_tree enters pure task viewMode without session',
    init: { viewMode: 'agent', activePanel: 'tickets', agentKey: 'proj-a:explicit', selectedTaskId: null, expandedProjIds: new Set() },
    action: 'open_task_tree',
    payload: { agentKey: 'proj-a:implicit', projId: 'proj-a', taskId: 'task-imp-2' },
    expectOk: true,
    expect: { viewMode: 'agent' === 'task' ? 'agent' : 'task', activePanel: null, selectedTaskId: 'task-imp-2' },
  },
  {
    name: 'select_agent clears stale panel, remote node, messages/tasks, and bumps navEpoch',
    init: { viewMode: 'task', activePanel: 'board', activeNodeId: 'remote-1', agentKey: 'proj-a:implicit', selectedTaskId: 'task-imp-1', messages: [{ seq: 1 }], tasks: [{ taskId: 'task-imp-1' }], navEpoch: 2, expandedProjIds: new Set() },
    action: 'select_agent',
    payload: { agentKey: 'proj-b:explicit', projId: 'proj-b' },
    expectOk: true,
    expect: { viewMode: 'agent', activePanel: null, activeNodeId: null, agentKey: 'proj-b:explicit', projId: 'proj-b', selectedTaskId: null, navEpoch: 3 },
  },
  {
    name: 'select_project switches projId, opens overview in Project Center, clears remote node and stale tasks, bumps navEpoch',
    init: { viewMode: 'agent', activePanel: null, activeNodeId: 'remote-1', agentKey: 'proj-a:explicit', projId: 'proj-a', selectedTaskId: 't1', messages: [{ seq: 1 }], tasks: [{ taskId: 't1' }], navEpoch: 5, panelEpoch: 1, projectCenterRootTaskId: 'root-old', expandedProjIds: new Set() },
    action: 'select_project',
    payload: { projId: 'proj-b', agentKey: 'proj-b:explicit', scopeType: 'workspace' },
    expectOk: true,
    expect: { viewMode: 'agent', activePanel: 'overview', activeNodeId: null, projId: 'proj-b', agentKey: 'proj-b:explicit', selectedTaskId: null, projectCenterRootTaskId: null, navEpoch: 6 },
  },
  {
    name: 'switch_center_tab switches overview -> members/graph/board WITHOUT bumping navEpoch or clearing messages (zero Session reload)',
    init: { viewMode: 'agent', activePanel: 'overview', agentKey: 'proj-a:explicit', projId: 'proj-a', selectedTaskId: 't-keep', messages: [{ seq: 1 }, { seq: 2 }], navEpoch: 7, panelEpoch: 2, projectCenterRootTaskId: null, expandedProjIds: new Set() },
    action: 'switch_center_tab',
    payload: { panelKind: 'members', rootTaskId: 'root-42' },
    expectOk: true,
    expect: { viewMode: 'agent', activePanel: 'members', agentKey: 'proj-a:explicit', projId: 'proj-a', selectedTaskId: 't-keep', projectCenterRootTaskId: 'root-42', navEpoch: 7, panelEpoch: 3 },
  },
  {
    name: 'unknown nav action is strictly Fail-Closed (false)',
    init: { viewMode: 'agent', activePanel: null, agentKey: 'proj-a:explicit' },
    action: 'nonexistent_route',
    payload: {},
    expectOk: false,
    expect: { viewMode: 'agent', agentKey: 'proj-a:explicit' },
  },
];

for (const row of NAV_MATRIX) {
  const st = { ...row.init };
  const ok = applyUiNavTransition(st, row.action, row.payload);
  assert.equal(ok, row.expectOk, `ok mismatch: ${row.name}`);
  for (const [k, v] of Object.entries(row.expect)) {
    assert.equal(st[k], v, `${row.name} -> state.${k}`);
  }
}
assert.ok(Object.keys(UI_NAV_ACTION_TABLE).length >= 5);

// Table 2: resolveUiViewShell + resolveProjectCenterTabBar + resolveSessionSurface + resolveLiveZoneDefaultOpen + resolveActiveModuleLoadSpec Matrices
const SHELL_MATRIX = [
  { input: { viewMode: 'agent', activePanel: null, agentRole: 'explicit' }, expect: { shell: 'agent_session', showAgentSession: true, showTabPanel: false, showSplitResizer: false, showComposer: true, showReadonlyBar: false } },
  { input: { viewMode: 'agent', activePanel: 'session', agentRole: 'explicit' }, expect: { shell: 'agent_session', showAgentSession: true, showTabPanel: false, showSplitResizer: false, showComposer: true, showReadonlyBar: false } },
  { input: { viewMode: 'agent', activePanel: null, agentRole: 'auditor' }, expect: { shell: 'agent_session', showAgentSession: true, showTabPanel: false, showSplitResizer: false, showComposer: true, showReadonlyBar: false } },
  { input: { viewMode: 'agent', activePanel: null, agentRole: 'implicit' }, expect: { shell: 'agent_session', showAgentSession: true, showTabPanel: false, showSplitResizer: false, showComposer: false, showReadonlyBar: true } },
  { input: { viewMode: 'agent', activePanel: null, agentRole: '' }, expect: { shell: 'agent_session', showAgentSession: true, showTabPanel: false, showSplitResizer: false, showComposer: false, showReadonlyBar: false } },
  { input: { viewMode: 'agent', activePanel: 'overview', agentRole: 'explicit', isMobile: false, centerExpanded: false }, expect: { shell: 'tab_panel_expanded', showAgentSession: false, showTabPanel: true, showSplitResizer: false, showComposer: false, showReadonlyBar: false } },
  { input: { viewMode: 'agent', activePanel: 'board', agentRole: 'implicit', isMobile: false, centerExpanded: false }, expect: { shell: 'tab_panel_expanded', showAgentSession: false, showTabPanel: true, showSplitResizer: false, showComposer: false, showReadonlyBar: false } },
  { input: { viewMode: 'agent', activePanel: 'members', agentRole: 'explicit', isMobile: false, centerExpanded: true }, expect: { shell: 'tab_panel_expanded', showAgentSession: false, showTabPanel: true, showSplitResizer: false, showComposer: false, showReadonlyBar: false } },
  { input: { viewMode: 'agent', activePanel: 'graph', agentRole: 'explicit', isMobile: true, mobilePane: 'center' }, expect: { shell: 'tab_panel_expanded', showAgentSession: false, showTabPanel: true, showSplitResizer: false, showComposer: false, showReadonlyBar: false } },
  { input: { viewMode: 'agent', activePanel: 'overview', agentRole: 'explicit', isMobile: true, mobilePane: 'session' }, expect: { shell: 'tab_panel_expanded', showAgentSession: false, showTabPanel: true, showSplitResizer: false, showComposer: false, showReadonlyBar: false } },
  { input: { viewMode: 'task', activePanel: null, agentRole: 'implicit' }, expect: { shell: 'overview', showOverview: true, showAgentSession: false, showTabPanel: false, showSplitResizer: false } },
];

for (const row of SHELL_MATRIX) {
  const out = resolveUiViewShell(row.input);
  for (const [k, v] of Object.entries(row.expect)) {
    assert.equal(out[k], v, `shell(${JSON.stringify(row.input)}).${k}`);
  }
}

// Desktop Project Center tab bar: all 9 tabs visible inline, ZERO More dropdown
assert.equal(PROJECT_CENTER_TAB_TABLE.length, 9);
const desktopTabs = resolveProjectCenterTabBar({ isMobile: false, activePanel: 'design' });
assert.equal(desktopTabs.layout, 'desktop_full');
assert.equal(desktopTabs.showMoreMenu, false);
assert.equal(desktopTabs.visibleTabs.length, 9);
assert.equal(desktopTabs.moreTabs.length, 0);
assert.deepEqual(
  desktopTabs.visibleTabs.map((t) => t.id),
  ['overview', 'board', 'members', 'graph', 'design', 'bugs', 'tickets', 'patrol', 'browser'],
);

// Mobile Project Center tab bar: primary 4 visible + secondary 5 collapsed into More menu
const mobileTabsPrimary = resolveProjectCenterTabBar({ isMobile: true, activePanel: 'overview' });
assert.equal(mobileTabsPrimary.layout, 'mobile_more');
assert.equal(mobileTabsPrimary.showMoreMenu, true);
assert.deepEqual(mobileTabsPrimary.visibleTabs.map((t) => t.id), ['overview', 'board', 'members', 'graph']);
assert.deepEqual(mobileTabsPrimary.moreTabs.map((t) => t.id), ['design', 'bugs', 'tickets', 'patrol', 'browser']);
assert.equal(mobileTabsPrimary.activeInMore, false);

const mobileTabsSecondary = resolveProjectCenterTabBar({ isMobile: true, activePanel: 'design' });
assert.equal(mobileTabsSecondary.activeInMore, true);
assert.equal(mobileTabsSecondary.activeMoreLabel, 'Design');

// Space-aware measured tab layout: even when isMobile=true (<=960px), if all 9 tabs fit in availableWidth, ZERO More dropdown
const measuredWidths = {
  overview: 66,
  board: 48,
  members: 68,
  graph: 50,
  design: 54,
  bugs: 46,
  tickets: 56,
  patrol: 50,
  browser: 60,
};
const mobileSpaceFitsAll = resolveProjectCenterTabBar({
  isMobile: true,
  activePanel: 'design',
  availableWidth: 800,
  tabWidths: measuredWidths,
});
assert.equal(mobileSpaceFitsAll.layout, 'desktop_full');
assert.equal(mobileSpaceFitsAll.showMoreMenu, false);
assert.equal(mobileSpaceFitsAll.visibleTabs.length, 9);
assert.equal(mobileSpaceFitsAll.moreTabs.length, 0);

// Measured overflow: keep Design visible if it fits, overflow only genuinely non-fitting tail tabs
const mobileNarrowMeasured = resolveProjectCenterTabBar({
  isMobile: true,
  activePanel: 'design',
  availableWidth: 420,
  tabWidths: measuredWidths,
  moreBtnWidth: 68,
});
assert.equal(mobileNarrowMeasured.layout, 'overflow_more');
assert.equal(mobileNarrowMeasured.showMoreMenu, true);
assert.ok(mobileNarrowMeasured.visibleTabs.some((t) => t.id === 'design'), 'Design fits in 420px and must stay inline');
assert.ok(!mobileNarrowMeasured.moreTabs.some((t) => t.id === 'design'), 'Design must not be forced into More when space fits');
assert.equal(mobileNarrowMeasured.activeInMore, false);

const desktopNarrowMeasured = resolveProjectCenterTabBar({
  isMobile: false,
  activePanel: 'browser',
  availableWidth: 460,
  tabWidths: measuredWidths,
  moreBtnWidth: 68,
});
assert.equal(desktopNarrowMeasured.layout, 'overflow_more');
assert.equal(desktopNarrowMeasured.showMoreMenu, true);
assert.ok(desktopNarrowMeasured.visibleTabs.some((t) => t.id === 'design'), 'Design fits in 460px desktop split-pane');
assert.ok(desktopNarrowMeasured.moreTabs.some((t) => t.id === 'browser'), 'Browser overflows 460px into More');
assert.equal(desktopNarrowMeasured.activeInMore, true);
assert.equal(desktopNarrowMeasured.activeMoreLabel, 'Browser');

  // Zero Session reload verification: switch_center_tab preserves messages, navEpoch, and same-agent rerun state
{
  const liveSessionState = {
    viewMode: 'agent',
    activePanel: 'overview',
    projId: 'proj-a',
    agentKey: 'proj-a:explicit',
    navEpoch: 4,
    panelEpoch: 1,
    rerunFromSeq: 3,
    rerunAgentKey: 'proj-a:explicit',
    rerunImages: [{ name: 'keep.png', dataUrl: 'data:image/png;base64,AA==' }],
    messages: [{ seq: 1, data: { content: 'keep me' } }],
    mobileActivePane: 'center',
    mobileMoreMenuOpen: true,
  };
  applyUiNavTransition(liveSessionState, 'switch_center_tab', { panelKind: 'graph' });
  assert.equal(liveSessionState.navEpoch, 4, 'switching Project Center tabs must not bump navEpoch');
  assert.equal(liveSessionState.panelEpoch, 2, 'switching Project Center tabs must bump panelEpoch for stale fetch fencing');
  assert.equal(liveSessionState.messages.length, 1, 'switching Project Center tabs must preserve existing Session messages');
  assert.equal(liveSessionState.mobileMoreMenuOpen, false, 'switching tabs closes mobile More dropdown');
  assert.equal(liveSessionState.rerunFromSeq, 3, 'switching center tabs on same agent keeps rerunFromSeq');
  assert.equal(liveSessionState.rerunAgentKey, 'proj-a:explicit');
  assert.equal(liveSessionState.rerunImages.length, 1);

  // Switching agent clears rerun state immediately for cross-session isolation
  applyUiNavTransition(liveSessionState, 'select_agent', { agentKey: 'proj-a:implicit', projId: 'proj-a' });
  assert.equal(liveSessionState.rerunFromSeq, null, 'switching agent must clear rerunFromSeq');
  assert.equal(liveSessionState.rerunAgentKey, '', 'switching agent must clear rerunAgentKey');
  assert.deepEqual(liveSessionState.rerunImages, [], 'switching agent must clear rerunImages');
}

assert.equal(resolveSessionSurface({ agentRole: 'ceo', hasFocusedTask: false }).showTopDockBar, true);
assert.equal(resolveSessionSurface({ agentRole: 'explicit', hasFocusedTask: false }).showTopDockBar, true);
assert.equal(resolveSessionSurface({ agentRole: 'tech_master', hasFocusedTask: false }).showOwnLiveJournalInFirstScreen, true, 'tech_master must render live journal in first screen like a single-session user-facing agent');
assert.equal(resolveSessionSurface({ agentRole: 'tech_master', hasFocusedTask: false }).showRunningTaskCardsInLiveZone, true, 'tech_master must render running task cards in live zone');
assert.equal(resolveSessionSurface({ agentRole: 'tech_master', hasFocusedTask: false }).showBoardJumpBar, false, 'tech_master must NOT fall back to implicit group overview jump bar');
assert.equal(resolveSessionSurface({ agentRole: 'ceo', hasFocusedTask: false }).showOnlyDelegatedInLiveZone, false);
assert.equal(resolveSessionSurface({ agentRole: 'explicit', hasFocusedTask: false }).showOnlyDelegatedInLiveZone, false);
assert.equal(resolveSessionSurface({ agentRole: 'ceo', hasFocusedTask: false }).showDelegatedTasksInLiveZone, true);
assert.equal(resolveSessionSurface({ agentRole: 'explicit', hasFocusedTask: false }).showDelegatedTasksInLiveZone, true);
assert.equal(resolveSessionSurface({ agentRole: 'ceo', hasFocusedTask: false }).showDelegatedProgressFeedInLiveZone, true);
assert.equal(resolveSessionSurface({ agentRole: 'explicit', hasFocusedTask: false }).showDelegatedProgressFeedInLiveZone, true);
assert.equal(resolveSessionSurface({ agentRole: 'implicit', hasFocusedTask: false }).showDelegatedTasksInLiveZone, false);
assert.equal(resolveSessionSurface({ agentRole: 'implicit', hasFocusedTask: false }).showDelegatedProgressFeedInLiveZone, false);
assert.equal(resolveSessionSurface({ agentRole: 'implicit', hasFocusedTask: false }).showBoardJumpBar, true);
assert.equal(resolveSessionSurface({ agentRole: 'implicit', hasFocusedTask: false }).showTopTaskPillBar, false);
assert.equal(resolveSessionSurface({ agentRole: 'ceo', hasFocusedTask: true }).showTaskCardsInTimeline, false, 'main CEO session must stay pure even if hasFocusedTask is passed');
assert.equal(resolveSessionSurface({ agentRole: 'explicit', hasFocusedTask: true }).showTaskCardsInTimeline, false, 'main Explicit session must stay pure even if hasFocusedTask is passed');
assert.equal(resolveSessionSurface({ agentRole: 'implicit', hasFocusedTask: true }).showTaskCardsInTimeline, true);
assert.equal(resolveSessionSurface({ agentRole: 'implicit', hasFocusedTask: true }).showTopTaskPillBar, false);

assert.equal(resolveLiveZoneDefaultOpen({ waitingCount: 1, isNarrow: true }), true);
assert.equal(resolveLiveZoneDefaultOpen({ waitingCount: 0, isNarrow: true }), true);
assert.equal(resolveLiveZoneDefaultOpen({ waitingCount: 0, isNarrow: false }), true);

assert.equal(resolveActiveModuleLoadSpec({ viewMode: 'global-dashboard', activePanel: 'board' }).includeCompletedSlice, false);
assert.equal(resolveActiveModuleLoadSpec({ viewMode: 'agent', activePanel: 'board' }).includeCompletedSlice, true);
assert.equal(resolveActiveModuleLoadSpec({ viewMode: 'agent', activePanel: 'overview' }).fetchChatHistory, true);
assert.equal(resolveActiveModuleLoadSpec({ viewMode: 'agent', activePanel: 'design' }).fetchChatHistory, true);
assert.equal(resolveActiveModuleLoadSpec({ viewMode: 'agent', activePanel: null }).fetchChatHistory, true);

// Table 3: resolveImplicitSessionFocus Matrix
const impAgent = { key: 'proj-a:implicit', role: 'implicit' };
const expAgent = { key: 'proj-a:explicit', role: 'explicit' };

const resEmptyStateTasks = resolveImplicitSessionFocus(
  impAgent,
  [],
  [
    { taskId: 't-old', agentKey: 'proj-a:implicit', projectId: 'proj-a', status: 'succeeded', updatedAt: '2026-12-09T10:00:00Z' },
    { taskId: 't-live', agentKey: 'proj-a:implicit', projectId: 'proj-a', status: 'running', updatedAt: '2026-12-09T09:00:00Z' },
  ],
  null,
);
assert.equal(resEmptyStateTasks.implicitTasks.length, 2);
assert.equal(resEmptyStateTasks.focusedTask?.taskId, 't-live', 'must prefer live running task over finished task');
assert.equal(resEmptyStateTasks.forceOpenJournal, true, 'must force-open journal stream in implicit session view');
assert.equal(resEmptyStateTasks.isGroupOverview, false, 'single live instance must auto-jump directly into instance session');

const resMultiLiveImplicit = resolveImplicitSessionFocus(
  impAgent,
  [],
  [
    { taskId: 't-live-1', agentKey: 'proj-a:implicit', projectId: 'proj-a', status: 'running', updatedAt: '2026-12-09T10:00:00Z' },
    { taskId: 't-live-2', agentKey: 'proj-a:implicit', projectId: 'proj-a', status: 'running', updatedAt: '2026-12-09T09:30:00Z' },
  ],
  null,
);
assert.equal(resMultiLiveImplicit.implicitTasks.length, 2);
assert.equal(resMultiLiveImplicit.focusedTask, null, 'multiple live instances must show group overview instead of picking an arbitrary instance');
assert.equal(resMultiLiveImplicit.isGroupOverview, true);

const audAgent = { key: 'proj-a:auditor', role: 'auditor' };
const resSingleAuditor = resolveImplicitSessionFocus(
  audAgent,
  [],
  [{ taskId: 't-aud-1', agentKey: 'proj-a:auditor', projectId: 'proj-a', subagentRole: 'auditor', status: 'running', updatedAt: '2026-12-09T10:00:00Z' }],
  null,
);
assert.equal(resSingleAuditor.focusedTask?.taskId, 't-aud-1', 'single live auditor instance must auto-jump directly into instance session');
assert.equal(resSingleAuditor.isGroupOverview, false);

const resMultiAuditor = resolveImplicitSessionFocus(
  audAgent,
  [],
  [
    { taskId: 't-aud-1', agentKey: 'proj-a:auditor', projectId: 'proj-a', subagentRole: 'auditor', status: 'running', updatedAt: '2026-12-09T10:00:00Z' },
    { taskId: 't-aud-2', agentKey: 'proj-a:auditor', projectId: 'proj-a', subagentRole: 'auditor', status: 'running', updatedAt: '2026-12-09T09:50:00Z' },
  ],
  null,
);
assert.equal(resMultiAuditor.focusedTask, null);
assert.equal(resMultiAuditor.isGroupOverview, true);

const resWaitingFocus = resolveImplicitSessionFocus(
  impAgent,
  [{ taskId: 't-wait', agentKey: 'proj-a:implicit', projectId: 'proj-a', status: 'blocked', updatedAt: '2026-12-09T11:00:00Z' }],
  [],
  't-wait',
);
assert.equal(resWaitingFocus.focusedTask?.taskId, 't-wait');
assert.equal(resWaitingFocus.forceOpenJournal, true);

const resExplicit = resolveImplicitSessionFocus(
  expAgent,
  [{ taskId: 't-exp', agentKey: 'proj-a:explicit', projectId: 'proj-a', status: 'running' }],
  [],
  null,
);
assert.equal(resExplicit.focusedTask, null);
assert.equal(resExplicit.forceOpenJournal, false);

const SCROLL_MATRIX = [
  [{ enteredNewSession: true, endedLiveCount: 2, sticky: false }, 'enter_session'],
  [{ enteredNewSession: false, endedLiveCount: 1, sticky: true }, 'live_ended_following'],
  [{ enteredNewSession: false, endedLiveCount: 1, sticky: false }, 'default'],
  [{ enteredNewSession: false, endedLiveCount: 0, sticky: true }, 'default'],
];
for (const [facts, id] of SCROLL_MATRIX) {
  assert.equal(resolveSessionScrollIntent(facts).id, id, JSON.stringify(facts));
}

console.log(
  `PASS: ui-route-table blackbox matrix (${NAV_MATRIX.length} nav rows, ${SHELL_MATRIX.length} shell rows, 3 implicit focus rows)`
);

// Table 4: OVERVIEW_VIEW_ROUTE_TABLE & SSE_WINDOW_EVENT_TABLE & PROVIDER_KIND_TABLE
assert.equal(Object.keys(OVERVIEW_VIEW_ROUTE_TABLE).length, 8);
assert.equal(resolveOverviewViewRoute({ state: { viewMode: 'global-dashboard' } })?.exportName, 'renderGlobalDashboardView');
assert.equal(resolveOverviewViewRoute({ state: { viewMode: 'task', selectedTaskId: null } }), null, 'task route without selectedTaskId must fall through');
assert.equal(resolveOverviewViewRoute({ state: { viewMode: 'task', selectedTaskId: 't-1' } })?.exportName, 'renderTaskView');
assert.equal(SSE_WINDOW_EVENT_TABLE['providers.updated'], 'ha:providers-updated');
assert.equal(SSE_WINDOW_EVENT_TABLE['daemon.update_ready'], 'ha:daemon-update-ready');

assert.equal(Object.keys(PROVIDER_KIND_TABLE).length, 4);
assert.equal(PROVIDER_ROLE_SLOT_TABLE.length, 10);
assert.equal(PROVIDER_ROLE_SLOT_TABLE.filter((s) => s.key === 'tech_master').length, 1, 'tech_master provider role slot must stay registered');
const piDraft = makeEmptyProviderDraft('pi');
assert.equal(piDraft.kind, 'pi');
assert.equal(piDraft.promptMode, 'humanagent');
assert.equal(piDraft.effort, 'medium');
assert.equal(
  makeEmptyProviderDraft('codex-oauth').firstResponseTimeoutMs,
  undefined,
  'before backend schema hydration, frontend must not hardcode a duplicate 30s timeout default',
);
assert.equal(
  makeEmptyProviderDraft('http', { defaultFirstResponseTimeoutMs: 45000 }).firstResponseTimeoutMs,
  45000,
  'provider draft accepts explicit backend config schema timeout directly',
);
assert.equal(
  hydrateUiSchemaFromBackend({ providerDefaults: { firstResponseTimeoutMs: 60000 } }),
  true,
  'ui-schema hydration updates provider timeout default',
);
assert.equal(makeEmptyProviderDraft('agy').firstResponseTimeoutMs, 60000);
assert.equal(
  hydrateProviderDefaultsFromBackend({ defaultFirstResponseTimeoutMs: 30000 }),
  true,
  'GET /api/providers defaultFirstResponseTimeoutMs hydrates provider timeout default',
);
const agyDraft = makeEmptyProviderDraft('agy');
assert.equal(makeEmptyProviderDraft('codex-oauth').firstResponseTimeoutMs, 30000, 'all provider kinds consume the hydrated backend 30 second default');
assert.equal(agyDraft.effort, 'medium');
assert.equal(agyDraft.promptMode, 'humanagent');
assert.equal(agyDraft.firstResponseTimeoutMs, 30000, 'new provider draft consumes the hydrated backend 30 second default');
const legacyProviderDraft = hydrateProviderEditDraft({ id: 'legacy', kind: 'http', firstResponseTimeoutMs: 45000 }, []);
assert.equal(legacyProviderDraft.firstResponseTimeoutMs, 45000, 'provider edit keeps the backend timeout projection in milliseconds');
assert.equal(hydrateProviderEditDraft({ id: 'legacy', kind: 'http', timeoutMs: 90000 }, []).timeoutMs, 90000, 'provider edit keeps its existing request timeout');
const codexPayload = normalizeProviderSavePayload({
  id: 'c1', kind: 'codex-oauth', protocol: 'anthropic', models: ['gpt-5'],
  firstResponseTimeoutMs: 120000, timeoutMs: 90000,
}, {});
assert.equal(codexPayload.protocol, 'codex-responses');
assert.equal(codexPayload.firstResponseTimeoutMs, 120000, 'provider save carries first response timeout in milliseconds');
assert.equal(codexPayload.timeoutMs, 90000, 'provider save preserves the existing request timeout');
const disabledTimeoutPayload = normalizeProviderSavePayload({
  id: 'local-model', kind: 'http', models: [], firstResponseTimeoutMs: 0,
}, {});
assert.equal(disabledTimeoutPayload.firstResponseTimeoutMs, 0, 'explicit zero disables first response timeout');
assert.equal(
  hydrateProviderEditDraft(disabledTimeoutPayload, []).firstResponseTimeoutMs,
  0,
  'save and reload preserves explicit zero instead of restoring the default',
);
console.log('PASS: overview-route + sse-window-events + provider-kind-table blackbox assertions');

// Table 5: dom-action-table (`buildPhaseDispatcher`) & declarative `apiClient` table compilation
const dispatchedLog = [];
const samplePhase = buildPhaseDispatcher([
  ['[data-skip]', () => false],
  ['[data-hit]', (el) => { dispatchedLog.push(el.id); }],
]);
await samplePhase(
  { target: { closest: (sel) => (sel === '[data-skip]' ? { id: 'skip' } : (sel === '[data-hit]' ? { id: 'hit-1' } : null)) } },
  () => { dispatchedLog.push('next'); },
);
assert.deepEqual(dispatchedLog, ['hit-1'], 'returning false from row 1 must fall through to row 2 and stop before next()');

let calledNext = false;
await samplePhase({ target: { closest: () => null } }, () => { calledNext = true; });
assert.equal(calledNext, true, 'unmatched selector must delegate to next()');

for (const method of [
  'execOp', 'execQuery', 'getProjectCenter', 'approveMemory', 'removeMemory', 'reviseMemory', 'reviewMemory',
  'archiveTask', 'stopTask', 'resumeTask', 'reopenBug', 'updateBug', 'createDesign',
  'stopDesign', 'finalizeDesign', 'getMemoryStored', 'getMemoryReconcile', 'listDesigns',
  'getQqbotStatus', 'listPatrolJobs', 'getSecurityVault',
]) {
  assert.equal(typeof apiClient[method], 'function', `apiClient.${method} must be compiled as a function`);
}
console.log('PASS: dom-action-table + declarative apiClient table assertions');

// Table 6: Slow-Network Cross-Project Isolation, ABA Epoch Fencing, Evicted Task Tracking & SSE Route Hydration
assert.equal(Object.keys(UI_NAV_ACTION_TABLE).length, 16, 'all 16 navigation actions must be table-driven');
for (const [actionId, rule] of Object.entries(UI_NAV_ACTION_TABLE)) {
  assert.ok(rule.category, `UI_NAV_ACTION_TABLE.${actionId} must declare category`);
  assert.ok(['clear', 'push', 'preserve', 'pop'].includes(rule.navStackPolicy), `UI_NAV_ACTION_TABLE.${actionId} invalid navStackPolicy: ${rule.navStackPolicy}`);
}

// Unified navStackPolicy + Main Session Purity + Static Zero-Bypass Gates
{

  const navSt = {
    viewMode: 'agent',
    activePanel: 'board',
    scopeType: 'workspace',
    projId: 'proj-a',
    agentKey: 'proj-a:explicit',
    selectedTaskId: null,
    navStack: [],
    workspaces: [{ id: 'w1', name: 'ProjectA', projects: [{ id: 'proj-a', name: 'ProjectA', agents: [{ key: 'proj-a:explicit', name: '交互 Agent', role: 'explicit' }, { key: 'proj-a:implicit', name: '隐式 Agent', role: 'implicit' }] }] }],
    globalProjects: [],
    allTasks: [
      { taskId: 't-imp-a', title: 'Impl Task A', projectId: 'proj-a', agentKey: 'proj-a:implicit', status: 'running' },
      { taskId: 't-sub-b', title: 'Subworker B', projectId: 'proj-a', agentKey: 'proj-a:implicit', status: 'running' },
      { taskId: 't-exp-1', title: 'Explicit Task 1', projectId: 'proj-a', agentKey: 'proj-a:explicit', status: 'waiting' },
    ],
    tasks: [],
    expandedProjIds: new Set(),
  };

  // Board -> drill into implicit worker -> pop returns directly to Board with navStack=[]
  applyUiNavTransition(navSt, 'enter_implicit_session', { agentKey: 'proj-a:implicit', projId: 'proj-a', taskId: 't-imp-a' });
  assert.equal(navSt.activePanel, null);
  assert.equal(navSt.selectedTaskId, 't-imp-a');
  assert.equal(navSt.navStack.length, 1);
  assert.equal(navSt.navStack[0].activePanel, 'board');
  assert.match(navSt.navStack[0].label, /Board/);

  applyUiNavTransition(navSt, 'restore_snapshot', { popTop: true });
  assert.equal(navSt.activePanel, 'board', 'popping back from implicit session must restore Board');
  assert.equal(navSt.navStack.length, 0);

  // Explicit Session -> Implicit A -> Subworker B -> pop -> Implicit A -> pop -> Explicit Session
  applyUiNavTransition(navSt, 'select_agent', { agentKey: 'proj-a:explicit', projId: 'proj-a' });
  assert.equal(navSt.navStack.length, 0);
  applyUiNavTransition(navSt, 'enter_implicit_session', { agentKey: 'proj-a:implicit', projId: 'proj-a', taskId: 't-imp-a' });
  assert.equal(navSt.navStack.length, 1);
  assert.equal(navSt.navStack[0].agentKey, 'proj-a:explicit');
  applyUiNavTransition(navSt, 'enter_implicit_session', { agentKey: 'proj-a:implicit', projId: 'proj-a', taskId: 't-sub-b' });
  assert.equal(navSt.navStack.length, 2);
  assert.equal(navSt.navStack[1].selectedTaskId, 't-imp-a');

  // Sibling task switch in implicit preserves navStack without pushing
  applyUiNavTransition(navSt, 'switch_sibling_task', { agentKey: 'proj-a:implicit', projId: 'proj-a', taskId: 't-imp-a' });
  assert.equal(navSt.selectedTaskId, 't-imp-a');
  assert.equal(navSt.navStack.length, 2, 'switch_sibling_task must preserve navStack without pushing');

  applyUiNavTransition(navSt, 'restore_snapshot', { popTop: true });
  assert.equal(navSt.selectedTaskId, 't-imp-a');
  assert.equal(navSt.navStack.length, 1);
  applyUiNavTransition(navSt, 'restore_snapshot', { popTop: true });
  assert.equal(navSt.agentKey, 'proj-a:explicit');
  assert.equal(navSt.selectedTaskId, null);
  assert.equal(navSt.navStack.length, 0);

  // Direct sidebar entry ALWAYS clears navStack
  applyUiNavTransition(navSt, 'enter_implicit_session', { agentKey: 'proj-a:implicit', projId: 'proj-a', taskId: 't-imp-a' });
  assert.equal(navSt.navStack.length, 1);
  applyUiNavTransition(navSt, 'select_sidebar_task', { agentKey: 'proj-a:implicit', projId: 'proj-a', taskId: 't-sub-b' });
  assert.equal(navSt.navStack.length, 0, 'sidebar task entry must clear navStack');
  assert.equal(navSt.selectedTaskId, 't-sub-b');

  // Main Session Purity: targeting explicit or ceo ALWAYS clears selectedTaskId in Session view
  applyUiNavTransition(navSt, 'enter_implicit_session', { agentKey: 'proj-a:explicit', projId: 'proj-a', taskId: 't-exp-1' });
  assert.equal(navSt.agentKey, 'proj-a:explicit');
  assert.equal(navSt.selectedTaskId, null, 'explicit main session must never bind selectedTaskId');
}
{
  const tasksById = new Map([
    ['ta-1', { taskId: 'ta-1', projectId: 'proj-a', agentKey: 'proj-a:explicit', status: 'running' }],
    ['tb-1', { taskId: 'tb-1', projectId: 'proj-b', agentKey: 'proj-b:explicit', status: 'running' }],
  ]);
  const st = {
    navEpoch: 10,
    activeNodeId: null,
    viewMode: 'agent',
    activePanel: 'board',
    projId: 'proj-a',
    agentKey: 'proj-a:explicit',
    debugSelectedAgentKey: 'proj-a:implicit',
    debugSelectedTaskId: 'ta-1',
    activeDesignId: 'design-a',
    selectedBugIds: new Set(['BUG-1']),
    messages: [{ seq: 1 }],
    queuedPrompts: [{ id: 'q1' }],
    tasksById,
    allTasks: Array.from(tasksById.values()),
    tasks: [tasksById.get('ta-1')],
    expandedProjIds: new Set(),
  };
  const guardProjA = captureNavGuard(st);
  assert.equal(isNavGuardCurrent(st, guardProjA, { checkProject: true, checkAgent: true, checkPanel: true }), true);

  // Switch to proj-b: immediately isolates project/debug state and re-derives proj-b tasks
  applyUiNavTransition(st, 'select_project', { projId: 'proj-b', agentKey: 'proj-b:explicit', scopeType: 'workspace' });
  assert.equal(st.navEpoch, 11);
  assert.equal(st.debugSelectedAgentKey, 'proj-b:explicit', 'debugSelectedAgentKey must follow switched project');
  assert.equal(st.debugSelectedTaskId, null);
  assert.equal(st.activeDesignId, null);
  assert.equal(st.selectedBugIds.size, 0);
  assert.equal(st.messages.length, 0);
  assert.equal(st.queuedPrompts.length, 0);
  assert.deepEqual(st.tasks.map((t) => t.taskId), ['tb-1'], 'tasks must immediately scope to proj-b without waiting for RTT');
  assert.equal(isNavGuardCurrent(st, guardProjA, { checkProject: true }), false);

  // ABA slow-network hazard: user switches back to proj-a before original epoch-10 request finishes
  applyUiNavTransition(st, 'select_project', { projId: 'proj-a', agentKey: 'proj-a:explicit', scopeType: 'workspace' });
  assert.equal(st.navEpoch, 12);
  assert.equal(
    isNavGuardCurrent(st, guardProjA, { checkProject: true, checkAgent: true }),
    false,
    'ABA slow response from epoch 10 must still be rejected at epoch 12',
  );

  // Remote node switch immediately clears node-scoped task maps so local tasks never leak into remote node UI
  applyUiNavTransition(st, 'select_remote_project', {
    nodeId: 'worker-node-2',
    projId: 'remote-proj',
    agentKey: 'remote-proj:explicit',
  });
  assert.equal(st.activeNodeId, 'worker-node-2');
  assert.equal(st.tasksById.size, 0);
  assert.equal(st.allTasks.length, 0);
  assert.equal(st.tasks.length, 0);
}

{
  // Evicted non-terminal tasks leaving activeTasks snapshot are surfaced for terminal hydration
  const st = {
    projId: 'proj-a',
    agentKey: 'proj-a:explicit',
    tasksById: new Map([
      ['t-finishing', { taskId: 't-finishing', projectId: 'proj-a', agentKey: 'proj-a:explicit', status: 'running' }],
      ['t-already-done', { taskId: 't-already-done', projectId: 'proj-a', agentKey: 'proj-a:explicit', status: 'succeeded' }],
    ]),
    allTasks: [],
    tasks: [],
    globalProjects: [],
    workspaces: [],
  };
  const deltaRes = commitUiStateDelta(st, 'state_snapshot', {
    activeTasks: [
      { taskId: 't-still-live', projectId: 'proj-a', agentKey: 'proj-a:explicit', status: 'running' },
    ],
    activeIntakes: [
      { requestId: 'req-1', agentKey: 'proj-a:explicit', projectId: 'proj-a', text: '正在路由', stage: 'routing', attempt: 1 },
    ],
  });
  assert.deepEqual(deltaRes.evictedTaskIds, ['t-finishing'], 'must report previously live tasks evicted from activeTasks');
  assert.equal(deriveScopedTasks(st.allTasks, 'proj-a:explicit', 'proj-a').some((t) => t.taskId === 't-still-live'), true);
  assert.equal(st.activeIntakes.length, 1);
  assert.equal(st.activeIntakes[0].requestId, 'req-1');
}

{
  // Navigation read AbortSignal rotation
  const sig1 = getNavigationReadSignal();
  assert.equal(sig1.aborted, false);
  abortInFlightNavigationReads();
  assert.equal(sig1.aborted, true, 'in-flight navigation read signal must abort immediately on navigation');
  const sig2 = getNavigationReadSignal();
  assert.equal(sig2.aborted, false, 'next navigation epoch must receive a fresh active AbortSignal');
  assert.equal(isAbortError(sig1.reason || Object.assign(new Error('aborted'), { name: 'AbortError' })), true);
}

{
  // SSE delta & window event routing + backend schema hydration
  assert.equal(SSE_DELTA_ACTION_TABLE['chat.message'], 'refresh_chat');
  assert.equal(SSE_DELTA_ACTION_TABLE['intake.updated'], 'patch_task');
  assert.equal(SSE_DELTA_ACTION_TABLE['model.text'], 'refresh_live_journal');
  assert.equal(SSE_DELTA_ACTION_TABLE['bug.updated'], 'refresh_active_module');
  assert.equal(SSE_DELTA_ACTION_TABLE['workspaces.updated'], 'refresh_workspaces');
  assert.equal(resolveSseWindowEvent('design.updated'), 'ha:design-updated');
  assert.equal(
    hydrateUiRoutesFromBackend({
      operationRegistry: {
        events: [
          { event: 'custom.synthetic_event', uiDeltaAction: 'refresh_chat', uiWindowEvent: 'ha:custom-evt' },
        ],
      },
      projectCenterTabs: [
        { id: 'overview', label: 'Overview', group: 'primary', mobilePrimary: true, default: true },
        { id: 'board', label: 'Board', group: 'primary', mobilePrimary: true, default: false },
        { id: 'members', label: 'Members', group: 'primary', mobilePrimary: true, default: false },
        { id: 'graph', label: 'Graph', group: 'primary', mobilePrimary: true, default: false },
        { id: 'design', label: 'Design', group: 'secondary', mobilePrimary: false, default: false },
      ],
      memberBusinessStatuses: { executing: { label: '执行中' } },
      memberRuntimeStatuses: { released: { label: '已释放' } },
    }),
    true,
  );
  assert.equal(resolveSseDeltaAction('custom.synthetic_event'), 'refresh_chat');
  assert.equal(resolveSseWindowEvent('custom.synthetic_event'), 'ha:custom-evt');
  assert.equal(getProjectCenterTabs().length, 5);
  assert.equal(getMemberStatusSchemas().memberBusinessStatuses?.executing?.label, '执行中');
  assert.equal(getMemberStatusSchemas().memberRuntimeStatuses?.released?.label, '已释放');
}

// Table 7: Project Center Overview renderer (`renderProjectCenterOverview`) behavioral contract
{
  const { renderProjectCenterOverview } = await import('../../docs/ui/views/project-overview.js');
  const makeFakeContainer = () => ({
    dataset: {},
    innerHTML: '',
    scrollTop: 0,
    querySelector: () => null,
    querySelectorAll: () => [],
  });

  // Loading state
  const loadEl = makeFakeContainer();
  renderProjectCenterOverview(loadEl, { proj: { id: 'proj-x', name: 'Demo' }, loading: true });
  assert.match(loadEl.innerHTML, /正在加载项目总览/);

  // Explicit error state (never fake progress or fake needsAttention)
  const errEl = makeFakeContainer();
  renderProjectCenterOverview(errEl, { proj: { id: 'proj-x', name: 'Demo' }, error: 'backend unavailable' });
  assert.match(errEl.innerHTML, /加载项目总览失败：backend unavailable/);
  assert.doesNotMatch(errEl.innerHTML, /data-pc-section="needs-attention"/);

  // Real center.overview with empty needsAttention -> Needs Attention section MUST NOT render
  const emptyAttnEl = makeFakeContainer();
  renderProjectCenterOverview(emptyAttnEl, {
    proj: { id: 'proj-x', name: 'Demo', cwd: '/repo/demo' },
    center: {
      projectId: 'proj-x',
      projectName: 'Demo',
      overview: {
        goal: { title: '交付项目中心', currentStage: '阶段 1', source: 'requirements_file', requirementsPath: '/repo/demo/REQ.md' },
        kpis: { inProgress: 2, pendingReview: 1, waiting: 1, needsAttention: 0 },
        executingNow: [
          { taskId: 't-run-1', title: '实现总览壳层', owner: 'proj-x:worker-1', ownerRole: 'worker', currentStep: '正在更新路由表', updatedAt: '2026-12-13T10:00:00Z' },
        ],
        workGoals: [
          { rootTaskId: 'root-1', title: 'Phase 1A Shell', leader: 'proj-x:implicit', doneNodes: 3, totalNodes: 5, currentSummary: '3/5 节点完成', inProgressCount: 1, pendingReviewCount: 1, waitingCount: 0, availableOperations: [] },
        ],
        needsAttention: [],
        recentDeliverables: [
          { taskId: 'd-1', title: '交付 1', deliveryOutcome: 'verified_delivered', reportPath: '/repo/demo/r1.md', summary: '摘要 1', completedAt: '2026-12-13T09:00:00Z', fullContentAvailable: true },
          { taskId: 'd-2', title: '交付 2', deliveryOutcome: 'verified_delivered', reportPath: null, summary: '摘要 2', completedAt: '2026-12-13T08:00:00Z', fullContentAvailable: true },
          { taskId: 'd-3', title: '交付 3', deliveryOutcome: 'verified_delivered', reportPath: null, summary: '摘要 3', completedAt: '2026-12-13T07:00:00Z', fullContentAvailable: true },
          { taskId: 'd-4', title: '历史交付 4', deliveryOutcome: 'verified_delivered', reportPath: null, summary: '摘要 4', completedAt: '2026-12-13T06:00:00Z', fullContentAvailable: true },
        ],
      },
    },
  });
  assert.doesNotMatch(emptyAttnEl.innerHTML, /data-pc-section="goal"/, 'Overview must not pin requirements goal banner at top');
  assert.doesNotMatch(emptyAttnEl.innerHTML, /查看项目需求 →/);
  assert.match(emptyAttnEl.innerHTML, /3 \/ 5/);
  assert.match(emptyAttnEl.innerHTML, /data-pc-open-goal-board="root-1"/);
  assert.doesNotMatch(emptyAttnEl.innerHTML, /data-pc-section="needs-attention"/, 'empty needsAttention must not render Needs Attention section');
  assert.match(emptyAttnEl.innerHTML, /pc-deliverable-history/, 'more than 3 deliverables must collapse older history');

  // Non-empty needsAttention -> renders section with exact kind, question, source task
  const withAttnEl = makeFakeContainer();
  renderProjectCenterOverview(withAttnEl, {
    proj: { id: 'proj-x', name: 'Demo' },
    center: {
      projectId: 'proj-x',
      projectName: 'Demo',
      overview: {
        goal: { title: '交付项目中心', currentStage: '等待确认', source: 'active_root_task', requirementsPath: null },
        kpis: { inProgress: 1, pendingReview: 0, waiting: 1, needsAttention: 1 },
        executingNow: [],
        workGoals: [],
        needsAttention: [
          {
            kind: 'ask_user',
            id: 'ask-1',
            title: '确认配色方案',
            question: '是否保留当前深色主题？',
            sourceTaskId: 't-ask-1',
            initiator: 'proj-x:explicit',
            targetRoute: { view: 'session', panel: null, agentKey: 'proj-x:explicit', taskId: 't-ask-1', designId: null },
          },
        ],
        recentDeliverables: [],
      },
    },
  });
  assert.match(withAttnEl.innerHTML, /data-pc-section="needs-attention"/);
  assert.match(withAttnEl.innerHTML, /data-pc-urgent-role="human"/);
  assert.match(withAttnEl.innerHTML, /需要你裁决/);
  assert.match(withAttnEl.innerHTML, /需要你回复/);
  assert.match(withAttnEl.innerHTML, /处理方/);
  assert.match(withAttnEl.innerHTML, /需提供/);
  assert.match(withAttnEl.innerHTML, /路由至/);
  assert.match(withAttnEl.innerHTML, /data-pc-human-reply-toggle="0"/);
  assert.match(withAttnEl.innerHTML, /是否保留当前深色主题？/);
  assert.match(withAttnEl.innerHTML, /t-ask-1/);

  // CEO 3-tier overview rendering & clean attribution
  const ceoEl = makeFakeContainer();
  renderProjectCenterOverview(ceoEl, {
    proj: { id: 'global', name: '全局 (CEO)' },
    center: {
      projectId: 'global',
      projectName: '全局 (CEO)',
      overview: {
        goal: { title: '全局 (CEO)', currentStage: '等待中', source: 'project_workspace', requirementsPath: null },
        kpis: { inProgress: 1, pendingReview: 1, waiting: 1, needsAttention: 0 },
        executingNow: [],
        workGoals: [],
        historicalGoals: [],
        needsAttention: [],
        recentDeliverables: [],
        tieredOverview: {
          isGlobalCeoScope: true,
          machineName: 'jason',
          counts: { urgent: 1, running: 2, completed: 1, projects: 4, onlineNodes: 2, totalNodes: 2 },
          urgent: [
            {
              urgentKind: 'pending_review',
              kind: 'pending_review',
              id: 't-cross-1',
              sourceTaskId: 't-cross-1',
              title: '收到消息唤醒：[派发协助] 修好登录问题（HA-ERR-EXEC-001）',
              displayTitle: '修好登录问题',
              question: '等待 CEO 复核',
              sourceProjectId: 'proj-alpha',
              sourceProjectName: 'AlphaApp',
              sourceActorLabel: 'AlphaApp · 交互 Agent',
              updatedAt: '2026-12-15T10:00:00Z',
            },
          ],
          runningByProject: [
            {
              projectId: 'proj-beta',
              projectName: 'BetaService',
              inProgressCount: 1,
              pendingReviewCount: 0,
              waitingCount: 1,
              activeTaskCount: 2,
              latestUpdatedAt: '2026-12-15T10:01:00Z',
              activeTasks: [
                {
                  taskId: 't-beta-1',
                  title: '优化调度器',
                  displayTitle: '优化调度器',
                  sourceActorLabel: 'BetaService · 隐式 Agent',
                  currentProgress: '正在跑单测',
                  updatedAt: '2026-12-15T10:01:00Z',
                },
              ],
            },
          ],
          completed: [
            {
              taskId: 't-alpha-done',
              title: '上线版本',
              displayTitle: '上线版本',
              sourceProjectId: 'proj-alpha',
              sourceProjectName: 'AlphaApp',
              sourceActorLabel: 'AlphaApp · 交互 Agent',
              deliveryOutcome: 'verified_delivered',
              summary: '已完成部署',
              completedAt: '2026-12-15T09:00:00Z',
            },
          ],
        },
      },
    },
  });
  assert.doesNotMatch(ceoEl.innerHTML, /data-pc-section="goal"/, 'CEO overview suppresses repetitive goal banner');
  assert.match(ceoEl.innerHTML, /data-pc-tier="urgent"/);
  assert.match(ceoEl.innerHTML, /data-pc-urgent-role="internal"/);
  assert.match(ceoEl.innerHTML, /内部自动裁决 · 只读观测/);
  assert.match(ceoEl.innerHTML, /内部待审/);
  assert.doesNotMatch(ceoEl.innerHTML, /待你验收/, 'internal pending_review must never tell human 待你验收');
  assert.match(ceoEl.innerHTML, /data-pc-open-deliverable-session="t-alpha-done"/);
  assert.match(ceoEl.innerHTML, /data-pc-tier="running"/);
  assert.match(ceoEl.innerHTML, /data-pc-tier="completed"/);
  assert.match(ceoEl.innerHTML, /AlphaApp · 交互 Agent/);
  assert.match(ceoEl.innerHTML, />修好登录问题</);
  assert.doesNotMatch(ceoEl.innerHTML, />收到消息唤醒：/);
  assert.match(ceoEl.innerHTML, /data-pc-open-project="proj-alpha"/);
  assert.match(ceoEl.innerHTML, /data-pc-open-project="proj-beta"/);

  const ceoTabs = resolveProjectCenterTabBar({
    isMobile: false,
    activePanel: 'overview',
    forceCollapseSecondary: true,
  });
  assert.equal(ceoTabs.showMoreMenu, true);
  assert.equal(ceoTabs.moreTabs.some((t) => t.id === 'design'), true);
  assert.equal(ceoTabs.visibleTabs.some((t) => t.id === 'overview'), true);

  // Idle project with historicalGoals -> active=0 and collapsible historical goals section
  const idleHistoricalEl = makeFakeContainer();
  renderProjectCenterOverview(idleHistoricalEl, {
    proj: { id: 'proj-idle', name: 'Idle Demo' },
    center: {
      projectId: 'proj-idle',
      projectName: 'Idle Demo',
      overview: {
        goal: { title: '历史项目总览', currentStage: '空闲', source: 'project_workspace', requirementsPath: null },
        kpis: { inProgress: 0, pendingReview: 0, waiting: 0, needsAttention: 0 },
        executingNow: [],
        workGoals: [],
        historicalGoals: [
          { rootTaskId: 'hist-1', title: '已完成历史目标 1', leader: 'proj-idle:implicit', doneNodes: 4, totalNodes: 4, status: 'succeeded', terminalOutcome: 'succeeded', inProgressCount: 0, pendingReviewCount: 0, waitingCount: 0 },
        ],
        needsAttention: [],
        recentDeliverables: [],
      },
    },
  });
  assert.match(idleHistoricalEl.innerHTML, /活跃工作目标 <span class="pc-section-count">0<\/span>/);
  assert.match(idleHistoricalEl.innerHTML, /当前没有进行中的根目标/);
  assert.match(idleHistoricalEl.innerHTML, /data-pc-section="historical-goals"/);
  assert.match(idleHistoricalEl.innerHTML, /历史工作目标 <span class="pc-section-count">1<\/span>/);
  assert.match(idleHistoricalEl.innerHTML, /已完成历史目标 1/);

  const swarmOverviewEl = makeFakeContainer();
  renderProjectCenterOverview(swarmOverviewEl, {
    proj: { id: 'proj-swarm', name: 'Swarm Demo' },
    center: {
      projectId: 'proj-swarm',
      projectName: 'Swarm Demo',
      overview: {
        goal: { title: 'Swarm 协作测试', currentStage: '执行中', source: 'active_root_task', requirementsPath: null },
        kpis: { inProgress: 1, pendingReview: 0, waiting: 0, needsAttention: 0 },
        executingNow: [],
        workGoals: [],
        historicalGoals: [],
        needsAttention: [],
        recentDeliverables: [],
      },
      swarmBoard: {
        rootTaskId: 'root-swarm-1',
        headSeq: 1,
        messages: [
          {
            seq: 1,
            fromName: 'Worker A',
            fromRole: 'worker',
            kind: 'progress',
            mentions: ['leader'],
            ts: '2026-12-14T08:00:00Z',
            text: '@leader 验证通过\nScreenshot: /tmp/swarm-shot.png | 已验证视觉排版',
          },
        ],
        screenshots: [
          { seq: 1, ts: '2026-12-14T08:00:00Z', fromName: 'Worker A', path: '/tmp/swarm-shot.png', caption: '已验证视觉排版' },
        ],
        roster: [
          { taskId: 'worker-a', title: 'Worker A', role: 'worker', state: 'working', providerId: 'rcc-anthropic', model: 'claude-sonnet' },
        ],
      },
    },
  });
  assert.match(swarmOverviewEl.innerHTML, /data-swarm-board-panel="1"/);
  assert.match(swarmOverviewEl.innerHTML, /\/tmp\/swarm-shot\.png/);
  assert.match(swarmOverviewEl.innerHTML, /已验证视觉排版/);
  assert.match(swarmOverviewEl.innerHTML, /Worker A/);

  // Single-project Overview suppresses top requirements goal banner (moved to Memory Center)
  const reqOverviewEl = makeFakeContainer();
  renderProjectCenterOverview(reqOverviewEl, {
    proj: { id: 'proj-req', name: 'ReqDemo' },
    center: {
      projectId: 'proj-req',
      projectName: 'ReqDemo',
      overview: {
        goal: {
          title: '不应出现在总览顶部',
          currentStage: '执行中',
          source: 'requirements_file',
          requirementsPath: '/repo/.appsdk/requirements.json',
        },
        kpis: { inProgress: 0, pendingReview: 0, waiting: 0, needsAttention: 0 },
        executingNow: [],
        workGoals: [],
        historicalGoals: [],
        needsAttention: [],
        recentDeliverables: [],
      },
    },
  });
  assert.doesNotMatch(reqOverviewEl.innerHTML, /data-pc-section="goal"/, 'Overview must not pin requirements banner at top');
  assert.doesNotMatch(reqOverviewEl.innerHTML, /不应出现在总览顶部/);

  // Memory Center renders project requirements as a default-collapsed <details> below stored memories
  const { renderMemoryApprovalsFromData } = await import('../../docs/ui/views/memory-approvals.js');
  const { state: uiState } = await import('../../docs/ui/state/store.js');
  const prevTab = uiState.memoryCenterTab;
  const prevDoc = globalThis.document;
  if (!globalThis.document) {
    globalThis.document = { activeElement: null };
  }
  try {
    const reqBundle = {
      pendingData: { items: [] },
      reconcileData: { openCount: 0, conflicts: [] },
      storedData: {
        total: 1,
        items: [{ id: 'm1', title: '已入库规则', content: '正文', scope: 'project_memory', projectId: 'proj-req', sourceFile: 'memory/projects/proj-req.md' }],
        projectRequirements: {
          projectId: 'proj-req',
          relPath: '.appsdk/requirements.json',
          path: '/repo/.appsdk/requirements.json',
          cwd: '/repo',
          format: 'appsdk_json',
          title: '项目需求',
          entries: [{ id: 'r1', version: 2, text: '只做核心功能' }],
          markdown: null,
        },
      },
    };
    const memStoredEl = makeFakeContainer();
    uiState.memoryCenterTab = 'stored';
    renderMemoryApprovalsFromData(memStoredEl, 'proj-req', reqBundle, { forceRedraw: true });
    const streamIdx = memStoredEl.innerHTML.indexOf('class="mem-stream"');
    const reqIdx = memStoredEl.innerHTML.indexOf('data-mem-section="project-requirements"');
    assert.ok(streamIdx >= 0 && reqIdx > streamIdx, 'project requirements must render below stored memory stream');
    assert.match(memStoredEl.innerHTML, /<details class="mem-req-collapsible" data-mem-section="project-requirements">/);
    assert.doesNotMatch(memStoredEl.innerHTML, /<details[^>]*data-mem-section="project-requirements"[^>]*\bopen\b/);

    const memPendingEl = makeFakeContainer();
    uiState.memoryCenterTab = 'pending';
    renderMemoryApprovalsFromData(memPendingEl, 'proj-req', reqBundle, { forceRedraw: true });
    assert.doesNotMatch(memPendingEl.innerHTML, /data-mem-section="project-requirements"/);
  } finally {
    uiState.memoryCenterTab = prevTab;
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
  }
}

// Verify narrow-screen Live Zone opens automatically when an active intake/rerun is present
{
  assert.equal(resolveLiveZoneDefaultOpen({ waitingCount: 0, intakeCount: 0, isNarrow: true }), true);
  assert.equal(resolveLiveZoneDefaultOpen({ waitingCount: 0, intakeCount: 1, isNarrow: true }), true);
  assert.equal(resolveSseDeltaAction('swarm.board_message'), 'refresh_active_module');
  assert.equal(resolveSseDeltaAction('task.model_switched'), 'patch_task');

  const memAuditTask = {
    taskId: 't-mem-audit',
    taskCategory: 'memory_audit',
    agentKey: 'proj-x:memory',
    status: 'waiting',
    pendingApproval: { requiresHuman: true, currentApprover: 'human' },
  };
  const normalTask = {
    taskId: 't-std',
    taskCategory: 'standard',
    agentKey: 'proj-x:explicit',
    status: 'waiting',
    pendingApproval: { requiresHuman: true, currentApprover: 'human' },
  };
  assert.equal(isMemoryBackgroundTask(memAuditTask), true);
  assert.equal(
    isMemoryBackgroundTask({ taskId: 't-mem-role', agentKey: 'proj-x:memory' }),
    false,
    'agentKey suffix alone must not decide memory background (typed taskCategory only)',
  );
  assert.equal(isMemoryBackgroundTask({ taskId: 't-diag', taskCategory: 'system_diagnostic' }), true);
  assert.equal(isMemoryBackgroundTask(normalTask), false);
  assert.equal(isHumanApprovalRequired(memAuditTask), false);
  assert.equal(isHumanApprovalRequired(normalTask), true);
}
console.log('PASS: slow-network isolation, ABA epoch fencing, evicted task tracking, SSE hydration & Overview projection assertions');
