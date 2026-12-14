/**
 * Single-owner Table-Driven UI Navigation & View Decision Tree.
 *
 * Replaces scattered ad-hoc `viewMode` / `activePanel` / `selectedTaskId` / `agentKey` mutations
 * across sidebar-events, task-card, app.js, and message-list with pure declarative tables:
 *   1. `UI_NAV_ACTION_TABLE`: click/intent -> atomic state transition (always increments `navEpoch`,
 *      clears stale cross-project state, and re-derives project-scoped tasks synchronously).
 *   2. `UI_VIEW_SHELL_TABLE`: `(viewMode, activePanel, agentRole)` -> exact visible shell regions.
 *   3. `SSE_DELTA_ACTION_TABLE` & `SSE_WINDOW_EVENT_TABLE`: hydrated from `/api/system/ui-schema`
 *      (`ha_config::RUNTIME_EVENTS_TABLE`) so backend SSE broadcasts and frontend routing never drift.
 */

import { isLiveSessionStatus } from './status-selector.js';
import { deriveScopedTasks } from './ui-state-dag.js';

export const TAB_PANEL_KINDS = Object.freeze([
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

/**
 * @table:ui object=UiProjectCenterTab kind=project_center_tabs module=ui_route_table
 * Authoritative ordered Project Center tabs; hydrated live from `/api/system/ui-schema` (`projectCenterTabs`).
 * Desktop shows all 9 tabs directly; mobile keeps primary 4 visible and collapses secondary 5 into `More`.
 */
export const PROJECT_CENTER_TAB_TABLE = Object.freeze([
  Object.freeze({ id: 'overview', label: 'Overview', group: 'primary', mobilePrimary: true, default: true }),
  Object.freeze({ id: 'board', label: 'Board', group: 'primary', mobilePrimary: true, default: false }),
  Object.freeze({ id: 'members', label: 'Members', group: 'primary', mobilePrimary: true, default: false }),
  Object.freeze({ id: 'graph', label: 'Graph', group: 'primary', mobilePrimary: true, default: false }),
  Object.freeze({ id: 'design', label: 'Design', group: 'secondary', mobilePrimary: false, default: false }),
  Object.freeze({ id: 'bugs', label: 'Bugs', group: 'secondary', mobilePrimary: false, default: false }),
  Object.freeze({ id: 'tickets', label: 'Tickets', group: 'secondary', mobilePrimary: false, default: false }),
  Object.freeze({ id: 'patrol', label: 'Patrol', group: 'secondary', mobilePrimary: false, default: false }),
  Object.freeze({ id: 'browser', label: 'Browser', group: 'secondary', mobilePrimary: false, default: false }),
]);

export const PROJECT_CENTER_TAB_LAYOUT_TABLE = Object.freeze({
  desktop_full: Object.freeze({
    layout: 'desktop_full',
    collapseSecondary: false,
    showMoreMenu: false,
  }),
  mobile_more: Object.freeze({
    layout: 'mobile_more',
    collapseSecondary: true,
    showMoreMenu: true,
  }),
});

export const PROJECT_CENTER_TAB_LAYOUT_RULES = Object.freeze([
  Object.freeze({ id: 'desktop_full', when: Object.freeze({ isMobile: false }), planKey: 'desktop_full' }),
  Object.freeze({ id: 'mobile_more', when: Object.freeze({ isMobile: true }), planKey: 'mobile_more' }),
]);

export const OVERVIEW_VIEW_MODES = Object.freeze([
  'global-dashboard',
  'usage-stats',
  'remote-monitor',
  'approval-inbox',
  'memory-approvals',
  'history',
  'task',
  'project',
]);

/**
 * @table:ui object=UiNavAction module=ui_route_table
 * Declarative navigation transition table: every UI entry point dispatches through one row here.
 */
export const UI_NAV_ACTION_TABLE = Object.freeze({
  select_agent: Object.freeze({
    viewMode: 'agent',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: false,
    stickBottom: true,
    resetDebugSelection: true,
    clearRemoteNode: true,
  }),
  select_project: Object.freeze({
    viewMode: 'agent',
    clearPanel: false,
    defaultPanel: 'overview',
    clearHistoryScope: true,
    keepSelectedTask: false,
    stickBottom: false,
    resetDebugSelection: true,
    clearRemoteNode: true,
    resetCenterScope: true,
    mobilePane: 'center',
  }),
  select_remote_project: Object.freeze({
    viewMode: 'agent',
    clearPanel: false,
    defaultPanel: 'overview',
    clearHistoryScope: true,
    keepSelectedTask: false,
    stickBottom: false,
    resetDebugSelection: true,
    clearRemoteNode: false,
    resetCenterScope: true,
    mobilePane: 'center',
  }),
  select_remote_agent: Object.freeze({
    viewMode: 'agent',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: false,
    stickBottom: true,
    resetDebugSelection: true,
    clearRemoteNode: false,
  }),
  jump_remote_task: Object.freeze({
    viewMode: 'agent',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: true,
    stickBottom: true,
    resetDebugSelection: true,
    clearRemoteNode: false,
  }),
  reset_daemon_node: Object.freeze({
    viewMode: 'agent',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: false,
    stickBottom: true,
    resetDebugSelection: true,
    clearRemoteNode: true,
    resetSelection: true,
  }),
  enter_implicit_session: Object.freeze({
    viewMode: 'agent',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: true,
    stickBottom: true,
    resetDebugSelection: true,
  }),
  open_agent_session: Object.freeze({
    viewMode: 'agent',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: false,
    stickBottom: true,
    resetDebugSelection: true,
  }),
  open_task_tree: Object.freeze({
    viewMode: 'task',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: true,
    stickBottom: false,
    resetDebugSelection: false,
  }),
  open_panel: Object.freeze({
    viewMode: 'agent',
    clearPanel: false,
    clearHistoryScope: true,
    keepSelectedTask: false,
    stickBottom: false,
    resetDebugSelection: false,
    mobilePane: 'center',
  }),
  switch_center_tab: Object.freeze({
    viewMode: 'agent',
    clearPanel: false,
    clearHistoryScope: false,
    keepSelectedTask: true,
    stickBottom: false,
    resetDebugSelection: false,
    preserveNavEpoch: true,
    mobilePane: 'center',
  }),
  switch_overview: Object.freeze({
    viewMode: null,
    clearPanel: true,
    clearHistoryScope: false,
    keepSelectedTask: false,
    stickBottom: false,
    resetDebugSelection: false,
  }),
  restore_snapshot: Object.freeze({
    viewMode: null,
    clearPanel: false,
    clearHistoryScope: false,
    keepSelectedTask: true,
    stickBottom: false,
    resetDebugSelection: false,
  }),
});

/**
 * Pure transition operator driven by `UI_NAV_ACTION_TABLE`.
 * Returns `true` if a known action was applied, `false` (Fail-Closed) otherwise.
 */
export function applyUiNavTransition(stateObj, actionId, payload = {}) {
  const rule = UI_NAV_ACTION_TABLE[actionId];
  if (!rule || !stateObj) return false;

  const prevNodeId = stateObj.activeNodeId || null;
  const prevAgentKey = stateObj.agentKey || null;
  const prevProjId = stateObj.projId || null;
  if (rule.preserveNavEpoch) {
    stateObj.panelEpoch = Number(stateObj.panelEpoch || 0) + 1;
  } else {
    stateObj.navEpoch = Number(stateObj.navEpoch || 0) + 1;
    stateObj.panelEpoch = Number(stateObj.panelEpoch || 0) + 1;
  }

  if (payload.nodeId !== undefined) {
    stateObj.activeNodeId = payload.nodeId || null;
  } else if (rule.clearRemoteNode && !payload.keepRemoteNode) {
    stateObj.activeNodeId = null;
  }

  if (rule.resetSelection) {
    stateObj.projId = null;
    stateObj.agentKey = null;
    stateObj.navStack = [];
  }

  const nextViewMode = payload.viewMode || rule.viewMode;
  if (nextViewMode) stateObj.viewMode = nextViewMode;

  if (rule.clearPanel) {
    stateObj.activePanel = null;
    if ('projectCenterExpanded' in stateObj) stateObj.projectCenterExpanded = false;
    if ('mobileActivePane' in stateObj) stateObj.mobileActivePane = 'session';
  } else if (payload.panelKind !== undefined) {
    stateObj.activePanel = payload.panelKind || null;
  } else if (rule.defaultPanel) {
    stateObj.activePanel = rule.defaultPanel;
  }

  if (payload.rootTaskId !== undefined) {
    stateObj.projectCenterRootTaskId = payload.rootTaskId || null;
  } else if (rule.resetCenterScope) {
    stateObj.projectCenterRootTaskId = null;
    if ('projectCenterExpanded' in stateObj) stateObj.projectCenterExpanded = false;
  }
  if (payload.mobilePane !== undefined) {
    stateObj.mobileActivePane = payload.mobilePane;
  } else if (rule.mobilePane && 'mobileActivePane' in stateObj) {
    stateObj.mobileActivePane = rule.mobilePane;
  }
  if ('mobileMoreMenuOpen' in stateObj) {
    stateObj.mobileMoreMenuOpen = false;
  }

  if (payload.historyScope !== undefined) {
    stateObj.historyScope = payload.historyScope;
  } else if (rule.clearHistoryScope) {
    stateObj.historyScope = null;
  }
  if (payload.memoryApprovalProjId !== undefined) {
    stateObj.memoryApprovalProjId = payload.memoryApprovalProjId;
  }

  if (rule.stickBottom) {
    stateObj.sessionStickToBottom = true;
    stateObj.sessionStickyBottom = true;
    stateObj.debugStickToBottom = true;
  }

  if (payload.agentKey !== undefined && !rule.resetSelection) {
    stateObj.agentKey = payload.agentKey;
  }
  if (payload.projId !== undefined && !rule.resetSelection) {
    stateObj.projId = payload.projId;
    if (payload.projId && stateObj.expandedProjIds && typeof stateObj.expandedProjIds.add === 'function') {
      stateObj.expandedProjIds.add(payload.projId);
    }
  }
  if (payload.scopeType) stateObj.scopeType = payload.scopeType;

  if (rule.keepSelectedTask) {
    if (payload.taskId !== undefined) stateObj.selectedTaskId = payload.taskId || null;
  } else {
    stateObj.selectedTaskId = null;
  }

  stateObj.openPillTaskId = null;
  stateObj.openTopDockTab = null;
  stateObj.debugLocked = false;

  const nodeChanged = (stateObj.activeNodeId || null) !== prevNodeId;
  const projChanged = (stateObj.projId || null) !== prevProjId;
  const agentChanged = (stateObj.agentKey || null) !== prevAgentKey;

  if (rule.resetDebugSelection || nodeChanged || projChanged || agentChanged) {
    stateObj.selectedUserSeq = null;
    stateObj.selectedRequestId = null;
    stateObj.debugReqIndex = null;
    if ('debugSelectedAgentKey' in stateObj) {
      stateObj.debugSelectedAgentKey = stateObj.agentKey || null;
    }
    if ('debugSelectedTaskId' in stateObj) {
      stateObj.debugSelectedTaskId = stateObj.selectedTaskId || null;
    }
  }

  // Isolate node-scoped & project/agent-scoped transient state immediately so slow-network latency
  // never leaves previous node/project data visible on screen.
  if (nodeChanged) {
    stateObj.messages = [];
    stateObj.tasks = [];
    stateObj.allTasks = [];
    stateObj.queuedPrompts = [];
    stateObj.activeDesignId = null;
    stateObj.pendingIntakeStartedAt = null;
    stateObj.pendingText = null;
    if (stateObj.tasksById instanceof Map) stateObj.tasksById.clear();
    if (stateObj.selectedBugIds instanceof Set) stateObj.selectedBugIds.clear();
  } else {
    if (agentChanged) {
      stateObj.messages = [];
      stateObj.queuedPrompts = [];
      stateObj.pendingIntakeStartedAt = null;
      stateObj.pendingText = null;
    }
    if (projChanged) {
      stateObj.activeDesignId = null;
      if ('projectCenterRootTaskId' in stateObj && payload.rootTaskId === undefined) {
        stateObj.projectCenterRootTaskId = null;
      }
      if (stateObj.selectedBugIds instanceof Set) stateObj.selectedBugIds.clear();
      if (stateObj.activePanel === 'board') {
        stateObj.boardClearedOnSwitch = true;
      }
    }
    if (agentChanged || projChanged) {
      const knownAll = stateObj.tasksById instanceof Map
        ? Array.from(stateObj.tasksById.values())
        : (Array.isArray(stateObj.allTasks) ? stateObj.allTasks : []);
      stateObj.tasks = knownAll.length > 0
        ? deriveScopedTasks(knownAll, stateObj.agentKey, stateObj.projId)
        : [];
    }
  }

  return true;
}

/**
 * Captures an immutable navigation generation token before starting an async fetch/render flow.
 */
export function captureNavGuard(stateObj, extra = {}) {
  return Object.freeze({
    navEpoch: Number(stateObj?.navEpoch || 0),
    panelEpoch: Number(stateObj?.panelEpoch || 0),
    activeNodeId: stateObj?.activeNodeId || null,
    projId: extra.projId !== undefined ? (extra.projId || null) : (stateObj?.projId || null),
    agentKey: extra.agentKey !== undefined ? (extra.agentKey || null) : (stateObj?.agentKey || null),
    viewMode: extra.viewMode !== undefined ? (extra.viewMode || null) : (stateObj?.viewMode || null),
    activePanel: extra.activePanel !== undefined ? (extra.activePanel || null) : (stateObj?.activePanel || null),
    rootTaskId: extra.rootTaskId !== undefined ? (extra.rootTaskId || null) : (stateObj?.projectCenterRootTaskId || null),
  });
}

/**
 * Pure generation fencing check after `await` completes: rejects any late slow-network response
 * whose navigation epoch, panel epoch, node, project, agent, viewMode, or panel has since moved on.
 */
export function isNavGuardCurrent(stateObj, guard, {
  checkEpoch = true,
  checkPanelEpoch = false,
  checkNode = true,
  checkProject = false,
  checkAgent = false,
  checkViewMode = false,
  checkPanel = false,
  checkRootTask = false,
} = {}) {
  if (!stateObj || !guard) return false;
  if (checkEpoch && Number(stateObj.navEpoch || 0) !== guard.navEpoch) return false;
  if (checkPanelEpoch && Number(stateObj.panelEpoch || 0) !== guard.panelEpoch) return false;
  if (checkNode && (stateObj.activeNodeId || null) !== guard.activeNodeId) return false;
  if (checkProject && (stateObj.projId || null) !== guard.projId) return false;
  if (checkAgent && (stateObj.agentKey || null) !== guard.agentKey) return false;
  if (checkViewMode && (stateObj.viewMode || null) !== guard.viewMode) return false;
  if (checkPanel && (stateObj.activePanel || null) !== guard.activePanel) return false;
  if (checkRootTask && (stateObj.projectCenterRootTaskId || null) !== guard.rootTaskId) return false;
  return true;
}

/**
 * Single clean unique-match lookup over declarative `{ id, when, ... }` rows.
 * Rejects ambiguous multi-row overlap or unmatched facts instead of silently falling through.
 */
function selectUniqueDecisionRow(rows, facts) {
  let matched = null;
  for (const row of rows) {
    const ok = Object.entries(row.when).every(([k, v]) => facts[k] === v);
    if (!ok) continue;
    if (matched) {
      throw new Error(`Ambiguous UI decision table match: ${matched.id} vs ${row.id}`);
    }
    matched = row;
  }
  if (!matched) {
    throw new Error(`Unmatched UI decision table facts: ${JSON.stringify(facts)}`);
  }
  return matched;
}

export const UI_AGENT_ROLE_SURFACE_TABLE = Object.freeze({
  ceo: Object.freeze({ interactiveComposer: true, userFacingSession: true }),
  explicit: Object.freeze({ interactiveComposer: true, userFacingSession: true }),
  auditor: Object.freeze({ interactiveComposer: true, userFacingSession: false }),
  implicit: Object.freeze({ interactiveComposer: false, userFacingSession: false }),
  memory: Object.freeze({ interactiveComposer: false, userFacingSession: false }),
  patrol: Object.freeze({ interactiveComposer: false, userFacingSession: false }),
});

function lookupAgentRoleSurface(agentRole) {
  const key = String(agentRole || '').toLowerCase();
  if (!key) return { hasRole: false, interactiveComposer: false, userFacingSession: false };
  const row = UI_AGENT_ROLE_SURFACE_TABLE[key] || UI_AGENT_ROLE_SURFACE_TABLE.implicit;
  return {
    hasRole: true,
    interactiveComposer: Boolean(row.interactiveComposer),
    userFacingSession: Boolean(row.userFacingSession),
  };
}

/**
 * @table:ui object=UiViewShell kind=ui_view_shell module=ui_route_table
 * Pure table resolving which top-level shell regions are visible for
 * `(viewMode, activePanel, agentRole, isMobile, mobilePane, centerExpanded)`.
 */
export const UI_VIEW_SHELL_TABLE = Object.freeze({
  overview: Object.freeze({
    shell: 'overview',
    showOverview: true,
    showTabPanel: false,
    showAgentSession: false,
    showSplitResizer: false,
    showComposer: false,
    showReadonlyBar: false,
  }),
  split_pane_interactive: Object.freeze({
    shell: 'split_pane',
    showOverview: false,
    showTabPanel: true,
    showAgentSession: true,
    showSplitResizer: true,
    showComposer: true,
    showReadonlyBar: false,
  }),
  split_pane_readonly: Object.freeze({
    shell: 'split_pane',
    showOverview: false,
    showTabPanel: true,
    showAgentSession: true,
    showSplitResizer: true,
    showComposer: false,
    showReadonlyBar: true,
  }),
  split_pane_unselected: Object.freeze({
    shell: 'split_pane',
    showOverview: false,
    showTabPanel: true,
    showAgentSession: true,
    showSplitResizer: true,
    showComposer: false,
    showReadonlyBar: false,
  }),
  tab_panel_expanded: Object.freeze({
    shell: 'tab_panel_expanded',
    showOverview: false,
    showTabPanel: true,
    showAgentSession: false,
    showSplitResizer: false,
    showComposer: false,
    showReadonlyBar: false,
  }),
  mobile_center: Object.freeze({
    shell: 'mobile_center',
    showOverview: false,
    showTabPanel: true,
    showAgentSession: false,
    showSplitResizer: false,
    showComposer: false,
    showReadonlyBar: false,
  }),
  mobile_session_interactive: Object.freeze({
    shell: 'mobile_session',
    showOverview: false,
    showTabPanel: false,
    showAgentSession: true,
    showSplitResizer: false,
    showComposer: true,
    showReadonlyBar: false,
  }),
  mobile_session_readonly: Object.freeze({
    shell: 'mobile_session',
    showOverview: false,
    showTabPanel: false,
    showAgentSession: true,
    showSplitResizer: false,
    showComposer: false,
    showReadonlyBar: true,
  }),
  mobile_session_unselected: Object.freeze({
    shell: 'mobile_session',
    showOverview: false,
    showTabPanel: false,
    showAgentSession: true,
    showSplitResizer: false,
    showComposer: false,
    showReadonlyBar: false,
  }),
  agent_session_interactive: Object.freeze({
    shell: 'agent_session',
    showOverview: false,
    showTabPanel: false,
    showAgentSession: true,
    showSplitResizer: false,
    showComposer: true,
    showReadonlyBar: false,
  }),
  agent_session_readonly: Object.freeze({
    shell: 'agent_session',
    showOverview: false,
    showTabPanel: false,
    showAgentSession: true,
    showSplitResizer: false,
    showComposer: false,
    showReadonlyBar: true,
  }),
  agent_session_unselected: Object.freeze({
    shell: 'agent_session',
    showOverview: false,
    showTabPanel: false,
    showAgentSession: true,
    showSplitResizer: false,
    showComposer: false,
    showReadonlyBar: false,
  }),
});

export const UI_VIEW_SHELL_RULES = Object.freeze([
  Object.freeze({
    id: 'overview',
    when: Object.freeze({ isOverview: true }),
    planKey: 'overview',
  }),
  Object.freeze({
    id: 'tab_panel_expanded',
    when: Object.freeze({ isOverview: false, isTabPanel: true, isMobile: false, centerExpanded: true }),
    planKey: 'tab_panel_expanded',
  }),
  Object.freeze({
    id: 'split_pane_interactive',
    when: Object.freeze({ isOverview: false, isTabPanel: true, isMobile: false, centerExpanded: false, hasRole: true, interactiveComposer: true }),
    planKey: 'split_pane_interactive',
  }),
  Object.freeze({
    id: 'split_pane_readonly',
    when: Object.freeze({ isOverview: false, isTabPanel: true, isMobile: false, centerExpanded: false, hasRole: true, interactiveComposer: false }),
    planKey: 'split_pane_readonly',
  }),
  Object.freeze({
    id: 'split_pane_unselected',
    when: Object.freeze({ isOverview: false, isTabPanel: true, isMobile: false, centerExpanded: false, hasRole: false }),
    planKey: 'split_pane_unselected',
  }),
  Object.freeze({
    id: 'mobile_center',
    when: Object.freeze({ isOverview: false, isTabPanel: true, isMobile: true, mobilePaneIsSession: false }),
    planKey: 'mobile_center',
  }),
  Object.freeze({
    id: 'mobile_session_interactive',
    when: Object.freeze({ isOverview: false, isTabPanel: true, isMobile: true, mobilePaneIsSession: true, hasRole: true, interactiveComposer: true }),
    planKey: 'mobile_session_interactive',
  }),
  Object.freeze({
    id: 'mobile_session_readonly',
    when: Object.freeze({ isOverview: false, isTabPanel: true, isMobile: true, mobilePaneIsSession: true, hasRole: true, interactiveComposer: false }),
    planKey: 'mobile_session_readonly',
  }),
  Object.freeze({
    id: 'mobile_session_unselected',
    when: Object.freeze({ isOverview: false, isTabPanel: true, isMobile: true, mobilePaneIsSession: true, hasRole: false }),
    planKey: 'mobile_session_unselected',
  }),
  Object.freeze({
    id: 'agent_session_interactive',
    when: Object.freeze({ isOverview: false, isTabPanel: false, hasRole: true, interactiveComposer: true }),
    planKey: 'agent_session_interactive',
  }),
  Object.freeze({
    id: 'agent_session_readonly',
    when: Object.freeze({ isOverview: false, isTabPanel: false, hasRole: true, interactiveComposer: false }),
    planKey: 'agent_session_readonly',
  }),
  Object.freeze({
    id: 'agent_session_unselected',
    when: Object.freeze({ isOverview: false, isTabPanel: false, hasRole: false }),
    planKey: 'agent_session_unselected',
  }),
]);

export function resolveUiViewShell({
  viewMode = 'agent',
  activePanel = null,
  agentRole = '',
  isMobile = false,
  mobilePane = 'center',
  centerExpanded = false,
} = {}) {
  const roleSurface = lookupAgentRoleSurface(agentRole);
  const row = selectUniqueDecisionRow(UI_VIEW_SHELL_RULES, {
    isOverview: OVERVIEW_VIEW_MODES.includes(viewMode),
    isTabPanel: Boolean(activePanel && TAB_PANEL_KINDS.includes(activePanel)),
    isMobile: Boolean(isMobile),
    mobilePaneIsSession: mobilePane === 'session',
    centerExpanded: Boolean(centerExpanded),
    hasRole: roleSurface.hasRole,
    interactiveComposer: roleSurface.interactiveComposer,
  });
  return { ...UI_VIEW_SHELL_TABLE[row.planKey] };
}

/**
 * Resolves the authoritative task list and focused task for an Implicit Agent session.
 * Merges `stateTasks` (`chat/history` tasks) with `allTasks` matching the implicit agent or project
 * so entering an Implicit Agent session NEVER renders a blank feed with only top pills.
 */
export function resolveImplicitSessionFocus(agent, stateTasks = [], allTasks = [], selectedTaskId = null) {
  if (!agent || agent.role !== 'implicit') {
    const focused = selectedTaskId
      ? (stateTasks.find((t) => t?.taskId === selectedTaskId)
        || allTasks.find((t) => t?.taskId === selectedTaskId)
        || null)
      : null;
    return { implicitTasks: stateTasks, focusedTask: focused, forceOpenJournal: false };
  }

  const byId = new Map();
  for (const t of stateTasks || []) {
    if (t?.taskId) byId.set(t.taskId, t);
  }
  const agentKey = String(agent.key || '');
  const splitIdx = agentKey.lastIndexOf(':');
  const projPrefix = (splitIdx > 0 && agentKey.slice(splitIdx + 1) === 'implicit')
    ? agentKey.slice(0, splitIdx)
    : '';
  for (const t of allTasks || []) {
    if (!t?.taskId || byId.has(t.taskId)) continue;
    const matchesKey = t.agentKey === agentKey || t.currentOwner === agentKey;
    const taskKey = String(t.agentKey || '');
    const taskRole = taskKey.includes(':') ? taskKey.slice(taskKey.lastIndexOf(':') + 1) : '';
    const matchesProjImplicit = Boolean(
      projPrefix
      && t.projectId === projPrefix
      && (taskRole === 'implicit' || Boolean(t.subagentRole)),
    );
    if (matchesKey || matchesProjImplicit) {
      byId.set(t.taskId, t);
    }
  }

  const implicitTasks = Array.from(byId.values()).sort((a, b) => {
    const aLive = isLiveSessionStatus(a.status) ? 0 : 1;
    const bLive = isLiveSessionStatus(b.status) ? 0 : 1;
    if (aLive !== bLive) return aLive - bLive;
    const ta = Date.parse(a.updatedAt || a.createdAt || '') || 0;
    const tb = Date.parse(b.updatedAt || b.createdAt || '') || 0;
    return tb - ta;
  });

  const focusedTask = (selectedTaskId
    ? (byId.get(selectedTaskId) || (allTasks || []).find((t) => t?.taskId === selectedTaskId) || null)
    : null)
    || implicitTasks[0]
    || null;

  return {
    implicitTasks,
    focusedTask,
    // In Implicit Agent session view, ALWAYS expand the focused task's journal stream so the
    // session conversation (directives, reasoning, model text, tool calls) is immediately visible.
    forceOpenJournal: Boolean(focusedTask),
  };
}

/**
 * @table:ui object=UiSessionSurface kind=ui_session_surface module=ui_route_table
 * Single-owner surface contract separating Session (pure conversation) from Board (all task cards).
 */
export const UI_SESSION_SURFACE_TABLE = Object.freeze({
  user_facing_session: Object.freeze({
    showMessages: true,
    showTaskCardsInTimeline: false,
    showRunningTaskCardsInLiveZone: true,
    showOnlyDelegatedInLiveZone: true,
    showOwnLiveJournalInFirstScreen: true,
    allowEnterOwnRootTask: false,
    showHumanApprovalCards: true,
    showBoardJumpBar: false,
    showTopDockBar: true,
    showTopTaskPillBar: false,
  }),
  focused_task_session: Object.freeze({
    showMessages: true,
    showTaskCardsInTimeline: true,
    showRunningTaskCardsInLiveZone: false,
    showOnlyDelegatedInLiveZone: false,
    showOwnLiveJournalInFirstScreen: false,
    allowEnterOwnRootTask: true,
    showHumanApprovalCards: true,
    showBoardJumpBar: false,
    showTopDockBar: false,
    showTopTaskPillBar: true,
  }),
  implicit_overview_session: Object.freeze({
    showMessages: true,
    showTaskCardsInTimeline: false,
    showRunningTaskCardsInLiveZone: false,
    showOnlyDelegatedInLiveZone: false,
    showOwnLiveJournalInFirstScreen: false,
    allowEnterOwnRootTask: true,
    showHumanApprovalCards: true,
    showBoardJumpBar: true,
    showTopDockBar: false,
    showTopTaskPillBar: true,
  }),
});

export const UI_SESSION_SURFACE_RULES = Object.freeze([
  Object.freeze({
    id: 'focused_task_session',
    when: Object.freeze({ hasFocusedTask: true }),
    planKey: 'focused_task_session',
  }),
  Object.freeze({
    id: 'user_facing_session',
    when: Object.freeze({ hasFocusedTask: false, userFacingSession: true }),
    planKey: 'user_facing_session',
  }),
  Object.freeze({
    id: 'implicit_overview_session',
    when: Object.freeze({ hasFocusedTask: false, userFacingSession: false }),
    planKey: 'implicit_overview_session',
  }),
]);

/**
 * Resolve the exact rendering policy for a Session view from `UI_SESSION_SURFACE_TABLE`.
 */
export function resolveSessionSurface({ agentRole = '', hasFocusedTask = false } = {}) {
  const roleSurface = lookupAgentRoleSurface(agentRole);
  const row = selectUniqueDecisionRow(UI_SESSION_SURFACE_RULES, {
    hasFocusedTask: Boolean(hasFocusedTask),
    userFacingSession: roleSurface.userFacingSession,
  });
  return UI_SESSION_SURFACE_TABLE[row.planKey];
}

/**
 * Pure table-driven lookup for whether a task card offers "进入会话 →" inside the current Session.
 */
export function canEnterTaskFromSession(task, { selectedTaskId = null, currentAgentKey = '', currentAgentRole = '' } = {}) {
  if (!task || selectedTaskId === task.taskId) return false;
  const surface = resolveSessionSurface({ agentRole: currentAgentRole, hasFocusedTask: Boolean(selectedTaskId) });
  if (!surface.allowEnterOwnRootTask && task.agentKey && task.agentKey === currentAgentKey && !task.parentTaskId) {
    return false;
  }
  return true;
}

/**
 * Pure table-driven lookup for whether the breadcrumb bar should display the Explicit sibling root crumb.
 */
export function shouldShowExplicitRootCrumb({ explicitKey = '', currentAgentKey = '', currentAgentRole = '', isImplicit = false, selectedTaskId = null, ancestorCount = 0 } = {}) {
  if (!explicitKey) return false;
  if (isImplicit) return true;
  if (!selectedTaskId) return false;
  const surface = resolveSessionSurface({ agentRole: currentAgentRole, hasFocusedTask: false });
  return surface.allowEnterOwnRootTask || currentAgentKey !== explicitKey || ancestorCount > 0;
}

/**
 * @table:ui object=UiLiveZoneFold kind=ui_live_zone_fold module=ui_route_table
 * Declarative default fold state for Session `.live-zone` across viewport widths.
 */
export const LIVE_ZONE_FOLD_TABLE = Object.freeze({
  has_waiting_approval: Object.freeze({ defaultOpen: true }),
  narrow_running_only: Object.freeze({ defaultOpen: false }),
  wide_running_only: Object.freeze({ defaultOpen: true }),
});

export const LIVE_ZONE_FOLD_RULES = Object.freeze([
  Object.freeze({
    id: 'has_waiting_approval',
    when: Object.freeze({ hasWaiting: true }),
    planKey: 'has_waiting_approval',
  }),
  Object.freeze({
    id: 'narrow_running_only',
    when: Object.freeze({ hasWaiting: false, isNarrow: true }),
    planKey: 'narrow_running_only',
  }),
  Object.freeze({
    id: 'wide_running_only',
    when: Object.freeze({ hasWaiting: false, isNarrow: false }),
    planKey: 'wide_running_only',
  }),
]);

export function resolveLiveZoneDefaultOpen({ waitingCount = 0, isNarrow = false } = {}) {
  const row = selectUniqueDecisionRow(LIVE_ZONE_FOLD_RULES, {
    hasWaiting: Number(waitingCount || 0) > 0,
    isNarrow: Boolean(isNarrow),
  });
  return LIVE_ZONE_FOLD_TABLE[row.planKey].defaultOpen;
}

/**
 * @table:ui object=UiChildKindLabel kind=ui_child_kind_labels module=ui_route_table
 * Distinguishes spawned `SubWorker` (`worker`/`planner`/`reviewer`) from implicit `子分支`.
 */
export const CHILD_KIND_LABEL_TABLE = Object.freeze({
  subworker: Object.freeze({ unit: 'SubWorker' }),
  branch: Object.freeze({ unit: '子分支' }),
});

export function formatChildGroupBadge(subtasks = [], isLiveFn = () => false) {
  if (!Array.isArray(subtasks) || subtasks.length === 0) return '';
  const hasSubworker = subtasks.some((st) => Boolean(st?.subagentRole));
  const unit = hasSubworker ? CHILD_KIND_LABEL_TABLE.subworker.unit : CHILD_KIND_LABEL_TABLE.branch.unit;
  const liveCount = subtasks.filter((st) => isLiveFn(st)).length;
  return liveCount > 0
    ? `${liveCount}/${subtasks.length} 活跃 ${unit}`
    : `${subtasks.length} 已结 ${unit}`;
}

/**
 * @table:ui object=UiTopDockTab kind=ui_top_dock_tabs module=ui_route_table
 * Fixed-size top dock buttons (`任务区` & `Board区`) that expand downward in Session view.
 */
export const TOP_DOCK_TAB_TABLE = Object.freeze([
  Object.freeze({ id: 'tasks', label: '任务', emptyText: '当前暂无任务' }),
  Object.freeze({ id: 'board', label: 'Board', emptyText: '当前暂无运行中或待审批任务' }),
]);

/**
 * @table:ui object=UiModuleLoad module=ui_route_table
 * Modular, sliced first-paint loading policy per active view/panel.
 * Prevents mobile/remote cold-start from blocking on full 1,500+ task history payloads.
 */
export const UI_MODULE_LOAD_TABLE = Object.freeze({
  session: Object.freeze({
    fetchChatHistory: true,
    taskStatusGroup: 'active',
    taskLimit: 120,
    includeCompletedSlice: false,
  }),
  board: Object.freeze({
    fetchChatHistory: true,
    taskStatusGroup: 'active',
    taskLimit: 150,
    includeCompletedSlice: true,
    completedSliceLimit: 30,
  }),
  overview: Object.freeze({
    fetchChatHistory: false,
    taskStatusGroup: 'active',
    taskLimit: 150,
    includeCompletedSlice: false,
  }),
  tab_panel: Object.freeze({
    fetchChatHistory: true,
    taskStatusGroup: 'active',
    taskLimit: 120,
    includeCompletedSlice: false,
  }),
});

export const UI_MODULE_LOAD_RULES = Object.freeze([
  Object.freeze({
    id: 'overview',
    when: Object.freeze({ isOverview: true }),
    planKey: 'overview',
  }),
  Object.freeze({
    id: 'board',
    when: Object.freeze({ isOverview: false, isBoardPanel: true }),
    planKey: 'board',
  }),
  Object.freeze({
    id: 'tab_panel',
    when: Object.freeze({ isOverview: false, isBoardPanel: false, isTabPanel: true }),
    planKey: 'tab_panel',
  }),
  Object.freeze({
    id: 'session',
    when: Object.freeze({ isOverview: false, isBoardPanel: false, isTabPanel: false }),
    planKey: 'session',
  }),
]);

export function resolveActiveModuleLoadSpec({ viewMode = 'agent', activePanel = null } = {}) {
  const row = selectUniqueDecisionRow(UI_MODULE_LOAD_RULES, {
    isOverview: OVERVIEW_VIEW_MODES.includes(viewMode),
    isBoardPanel: activePanel === 'board',
    isTabPanel: Boolean(activePanel && TAB_PANEL_KINDS.includes(activePanel)),
  });
  return UI_MODULE_LOAD_TABLE[row.planKey];
}

/**
 * @table:ui object=UiSseDelta module=ui_route_table
 * Incremental SSE refresh routing table mirrored 1-to-1 with `ha_config::RUNTIME_EVENTS_TABLE`
 * and live-hydrated via `hydrateUiRoutesFromBackend(/api/system/ui-schema)`.
 */
export const SSE_DELTA_ACTION_TABLE = Object.freeze({
  'task.queued': 'patch_task',
  'task.completed': 'patch_task',
  'task.created': 'patch_task',
  'task.updated': 'patch_task',
  'task.started': 'patch_task',
  'task.resumed': 'patch_task',
  'task.reopened': 'patch_task',
  'task.stopped': 'patch_task',
  'task.closed': 'patch_task',
  'task.retry': 'patch_task',
  'task.escalation': 'patch_task',
  'task.stalled': 'patch_task',
  'task.stall_self_wake': 'patch_task',
  'task.state_anomaly': 'patch_task',
  'task.child_abnormal': 'patch_task',
  'task.review_wakeup': 'patch_task',
  'timer.fired': 'patch_task',
  'model.text': 'refresh_live_journal',
  'tool.started': 'refresh_live_journal',
  'tool.completed': 'refresh_live_journal',
  'chat.message': 'refresh_chat',
  'comm.message': 'refresh_chat',
  'qqbot.inbound': 'refresh_chat',
  'chat.queue.updated': 'refresh_chat_queue',
  'approval.audit.started': 'refresh_active_module',
  'approval.audit.completed': 'refresh_active_module',
  'dag.reevaluated': 'refresh_active_module',
  'ticket.created': 'refresh_active_module',
  'ticket.updated': 'refresh_active_module',
  'bug.created': 'refresh_active_module',
  'bug.updated': 'refresh_active_module',
  'bug.reopened': 'refresh_active_module',
  'design.updated': 'refresh_active_module',
  'design.approved': 'refresh_active_module',
  'inbox.updated': 'refresh_active_module',
  'memory.reconcile.started': 'refresh_active_module',
  'memory.reconcile.completed': 'refresh_active_module',
  'memory.reconcile.resolved': 'refresh_active_module',
  'policy_table.updated': 'refresh_active_module',
  'policy_table.reset': 'refresh_active_module',
  'patrol.jobs_updated': 'refresh_active_module',
  'patrol.sources_updated': 'refresh_active_module',
  'patrol.silence_updated': 'refresh_active_module',
  'patrol.wakeup': 'refresh_active_module',
  'runtime.pause_updated': 'refresh_active_module',
  'runtime.agent_stopped': 'refresh_active_module',
  'runtime.emergency_stop': 'refresh_active_module',
  'runtime.resumed_all': 'refresh_active_module',
  'runtime.startup_gate_updated': 'refresh_active_module',
  'workspace.updated': 'refresh_workspaces',
  'workspaces.updated': 'refresh_workspaces',
  'cluster.updated': 'refresh_workspaces',
});

/**
 * @table:ui object=UiSseWindowEvent module=ui_route_table
 * Declarative forwarding table from backend SSE event kinds to browser CustomEvents.
 */
export const SSE_WINDOW_EVENT_TABLE = Object.freeze({
  'providers.updated': 'ha:providers-updated',
  'provider.health': 'ha:providers-updated',
  'design.updated': 'ha:design-updated',
  'design.approved': 'ha:design-updated',
  'daemon.update_ready': 'ha:daemon-update-ready',
});

const liveSseRouteTables = {
  hydrated: false,
  deltaActions: { ...SSE_DELTA_ACTION_TABLE },
  windowEvents: { ...SSE_WINDOW_EVENT_TABLE },
  projectCenterTabs: [...PROJECT_CENTER_TAB_TABLE],
  memberBusinessStatuses: null,
  memberRuntimeStatuses: null,
};

export function getProjectCenterTabs() {
  return liveSseRouteTables.projectCenterTabs;
}

export function getMemberStatusSchemas() {
  return {
    memberBusinessStatuses: liveSseRouteTables.memberBusinessStatuses,
    memberRuntimeStatuses: liveSseRouteTables.memberRuntimeStatuses,
  };
}

export function resolveProjectCenterTabBar({
  isMobile = false,
  activePanel = 'overview',
  tabs = null,
} = {}) {
  const orderedTabs = Array.isArray(tabs) && tabs.length > 0 ? tabs : getProjectCenterTabs();
  const row = selectUniqueDecisionRow(PROJECT_CENTER_TAB_LAYOUT_RULES, {
    isMobile: Boolean(isMobile),
  });
  const plan = PROJECT_CENTER_TAB_LAYOUT_TABLE[row.planKey];
  if (!plan.collapseSecondary) {
    return {
      layout: plan.layout,
      showMoreMenu: false,
      visibleTabs: orderedTabs,
      moreTabs: [],
      activeInMore: false,
      activeMoreLabel: '',
    };
  }
  const visibleTabs = orderedTabs.filter((t) => Boolean(t?.mobilePrimary || t?.group === 'primary'));
  const moreTabs = orderedTabs.filter((t) => !(t?.mobilePrimary || t?.group === 'primary'));
  const activeMore = moreTabs.find((t) => t.id === activePanel) || null;
  return {
    layout: plan.layout,
    showMoreMenu: moreTabs.length > 0,
    visibleTabs,
    moreTabs,
    activeInMore: Boolean(activeMore),
    activeMoreLabel: activeMore?.label || '',
  };
}

export function hydrateUiRoutesFromBackend(schema) {
  if (!schema || typeof schema !== 'object') return false;
  let hydratedAny = false;
  if (Array.isArray(schema.runtimeEvents)) {
    const nextDelta = { ...SSE_DELTA_ACTION_TABLE };
    const nextWin = { ...SSE_WINDOW_EVENT_TABLE };
    for (const row of schema.runtimeEvents) {
      if (!row || typeof row.event !== 'string') continue;
      if (typeof row.uiDeltaAction === 'string' && row.uiDeltaAction) {
        nextDelta[row.event] = row.uiDeltaAction;
      }
      if (typeof row.uiWindowEvent === 'string' && row.uiWindowEvent) {
        nextWin[row.event] = row.uiWindowEvent;
      }
    }
    liveSseRouteTables.deltaActions = nextDelta;
    liveSseRouteTables.windowEvents = nextWin;
    hydratedAny = true;
  }
  if (Array.isArray(schema.projectCenterTabs) && schema.projectCenterTabs.length > 0) {
    const normalized = schema.projectCenterTabs
      .filter((t) => t && typeof t.id === 'string' && TAB_PANEL_KINDS.includes(t.id))
      .map((t) => Object.freeze({
        id: t.id,
        label: String(t.label || t.id),
        group: t.group === 'secondary' ? 'secondary' : 'primary',
        mobilePrimary: t.mobilePrimary !== undefined ? Boolean(t.mobilePrimary) : (t.group !== 'secondary'),
        default: Boolean(t.default),
      }));
    if (normalized.length > 0) {
      liveSseRouteTables.projectCenterTabs = normalized;
      hydratedAny = true;
    }
  }
  if (schema.memberBusinessStatuses && typeof schema.memberBusinessStatuses === 'object') {
    liveSseRouteTables.memberBusinessStatuses = schema.memberBusinessStatuses;
    hydratedAny = true;
  }
  if (schema.memberRuntimeStatuses && typeof schema.memberRuntimeStatuses === 'object') {
    liveSseRouteTables.memberRuntimeStatuses = schema.memberRuntimeStatuses;
    hydratedAny = true;
  }
  if (hydratedAny) liveSseRouteTables.hydrated = true;
  return hydratedAny;
}

export function resolveSseDeltaAction(eventKind) {
  return liveSseRouteTables.deltaActions[String(eventKind || '')] || null;
}

export function resolveSseWindowEvent(eventKind) {
  return liveSseRouteTables.windowEvents[String(eventKind || '')] || null;
}

/**
 * @table:ui object=UiSessionScroll kind=ui_session_scroll_policy module=ui_route_table
 * Single declarative policy for Session scroll anchoring. First matching row wins.
 */
export const SESSION_SCROLL_POLICY_TABLE = Object.freeze([
  Object.freeze({
    id: 'enter_session',
    when: Object.freeze({ enteredNewSession: true }),
    setAnchor: false,
    clearAnchor: true,
    followBottom: true,
  }),
  Object.freeze({
    id: 'live_ended_following',
    when: Object.freeze({ enteredNewSession: false, liveEnded: true, sticky: true }),
    setAnchor: true,
    clearAnchor: false,
    followBottom: false,
  }),
  Object.freeze({
    id: 'default',
    when: Object.freeze({ enteredNewSession: false, liveEnded: true, sticky: false }),
    setAnchor: false,
    clearAnchor: false,
    followBottom: false,
  }),
  Object.freeze({
    id: 'default',
    when: Object.freeze({ enteredNewSession: false, liveEnded: false }),
    setAnchor: false,
    clearAnchor: false,
    followBottom: false,
  }),
]);

/** Ordered DOM lookup table for the summary start: spoken conclusion first, then task card. */
export const SESSION_SUMMARY_ANCHOR_SELECTORS = Object.freeze([
  '.msg[data-conclusion-task="{id}"]',
  '.task-card[data-task-id="{id}"]',
]);

/** Max wait for the summary element to appear after a live run closes. */
export const SESSION_SUMMARY_ANCHOR_WAIT_MS = 8000;

export function resolveSessionScrollIntent({ enteredNewSession = false, endedLiveCount = 0, sticky = true } = {}) {
  return selectUniqueDecisionRow(SESSION_SCROLL_POLICY_TABLE, {
    enteredNewSession: Boolean(enteredNewSession),
    liveEnded: endedLiveCount > 0,
    sticky: Boolean(sticky),
  });
}

const resolveWorkspaceLabel = (ws, proj) => ws?.name || String(proj?.name || 'Workspace').replace(/\s*项目$/, '');

/**
 * @table:ui object=UiOverviewRoute module=ui_route_table
 * Declarative overview view routing table replacing the 8-way imperative branch chain in app.js.
 */
export const OVERVIEW_VIEW_ROUTE_TABLE = Object.freeze({
  'global-dashboard': Object.freeze({
    moduleSpec: './views/global-dashboard.js',
    exportName: 'renderGlobalDashboardView',
    hideAgentControls: true,
    resolveHeader: () => ({
      title: '全局 Dashboard · 全项目运行总览',
      badge: '跨项目聚合视图',
      cwd: '独立于 CEO 自身任务与项目 Board',
    }),
    resolveArgs: ({ containerEl }) => [containerEl],
  }),
  'usage-stats': Object.freeze({
    moduleSpec: './views/stats-view.js',
    exportName: 'renderUsageStatsView',
    hideAgentControls: true,
    resolveHeader: () => ({
      title: '监控与用量 Dashboard · Token / CPU / 磁盘 / Provider 探活',
      badge: '实时资源 · Token · Provider 健康',
      cwd: '实时展示本机 CPU、磁盘、内存、GPU、低功耗模式、Provider 探活与 Token 用量',
    }),
    resolveArgs: ({ containerEl }) => [containerEl],
  }),
  'remote-monitor': Object.freeze({
    moduleSpec: './views/remote-monitor-view.js',
    exportName: 'renderRemoteMonitorView',
    hideAgentControls: true,
    resolveHeader: () => ({
      title: '远程节点监控 · 实时 CPU / GPU / 低功耗控制',
      badge: '跨机实时监控 · 低功耗限流保活',
      cwd: '统一展示本机与所有远程 Agent 的实时 CPU、GPU、内存、磁盘占用与低功耗模式配置',
    }),
    resolveArgs: ({ containerEl }) => [containerEl],
  }),
  'approval-inbox': Object.freeze({
    moduleSpec: './views/approval-inbox.js',
    exportName: 'renderApprovalInboxView',
    hideAgentControls: true,
    resolveHeader: () => ({
      title: '审批收件箱 · 全项目 Ticket 统一审批',
      badge: '单链单审批 · 一次提交',
      cwd: '按项目与 Ticket 分组展示，支持单单多条逐项勾选后一次性审批',
    }),
    resolveArgs: ({ containerEl }) => [containerEl],
  }),
  'memory-approvals': Object.freeze({
    moduleSpec: './views/memory-approvals.js',
    exportName: 'renderMemoryApprovalsView',
    hideAgentControls: true,
    resolveHeader: ({ state, ws, proj, cwd }) => ({
      title: state.memoryApprovalProjId ? `${resolveWorkspaceLabel(ws, proj)} / 记忆中心` : '全局总控处理中心 / 记忆中心',
      badge: '记忆中心',
      cwd: cwd ? `路径：${cwd}` : '',
    }),
    resolveArgs: ({ containerEl, state }) => [containerEl, state.memoryApprovalProjId],
  }),
  history: Object.freeze({
    moduleSpec: './views/task-history-view.js',
    exportName: 'renderTaskHistoryView',
    hideAgentControls: true,
    resolveHeader: ({ state, ws, proj, cwd }) => {
      const isCeo = state.historyScope?.kind === 'ceo';
      return {
        title: isCeo ? '全局总控处理中心 / CEO 任务历史' : `${resolveWorkspaceLabel(ws, proj)} / 任务历史`,
        badge: isCeo ? 'CEO 进行中与历史任务' : 'Workspace 进行中与历史任务',
        cwd: cwd ? `路径：${cwd}` : '',
      };
    },
    resolveArgs: ({ containerEl, state }) => [containerEl, state.historyScope],
  }),
  task: Object.freeze({
    when: ({ state }) => Boolean(state.selectedTaskId),
    moduleSpec: './views/task-view.js',
    exportName: 'renderTaskView',
    hideAgentControls: true,
    resolveHeader: ({ state, cwd }) => {
      const tObj = (state.allTasks || []).find((x) => x.taskId === state.selectedTaskId)
        || (state.tasks || []).find((x) => x.taskId === state.selectedTaskId);
      return {
        title: `任务拆解 · ${tObj?.title || state.selectedTaskId}`,
        badge: '纯任务派发关系视图（不含会话）',
        cwd: cwd ? `路径：${cwd}` : '',
      };
    },
    resolveArgs: ({ containerEl, state }) => [containerEl, state.selectedTaskId],
  }),
  project: Object.freeze({
    when: ({ proj }) => Boolean(proj),
    moduleSpec: './views/project-overview.js',
    exportName: 'renderProjectOverview',
    hideAgentControls: false,
    toggleBtnLabel: '进入显式 Agent',
    resolveHeader: ({ ws, proj, cwd }) => ({
      title: resolveWorkspaceLabel(ws, proj),
      badge: 'Workspace 总览',
      cwd: cwd ? `路径：${cwd}` : '',
    }),
    resolveArgs: ({ containerEl, proj, refreshAll }) => [containerEl, proj, refreshAll],
  }),
});

export function resolveOverviewViewRoute(ctx) {
  const route = OVERVIEW_VIEW_ROUTE_TABLE[ctx?.state?.viewMode];
  if (!route) return null;
  if (route.when && !route.when(ctx)) return null;
  return route;
}
