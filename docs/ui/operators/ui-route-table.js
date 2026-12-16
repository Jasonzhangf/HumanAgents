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
 * Space-aware layout shows every tab that fits in the available header width and only moves
 * genuinely overflowing tabs into `More` (with `isMobile` fallback when unmeasured).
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
    measureOverflow: false,
    showMoreMenu: false,
  }),
  overflow_more: Object.freeze({
    layout: 'overflow_more',
    collapseSecondary: false,
    measureOverflow: true,
    showMoreMenu: true,
  }),
  mobile_more: Object.freeze({
    layout: 'mobile_more',
    collapseSecondary: true,
    measureOverflow: false,
    showMoreMenu: true,
  }),
});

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

export function resolveAgentRoleFromKey(agentKey) {
  const s = String(agentKey || '').trim();
  const idx = s.lastIndexOf(':');
  return idx >= 0 ? s.slice(idx + 1).toLowerCase() : '';
}

export function isUserFacingMainSessionRole(role) {
  const key = String(role || '').trim().toLowerCase();
  return Boolean(key && UI_AGENT_ROLE_SURFACE_TABLE[key]?.userFacingSession);
}

function findSelectionFromState(stateObj) {
  if (!stateObj || typeof stateObj !== 'object') return { ws: null, proj: null, agent: null };
  const gpList = Array.isArray(stateObj.globalProjects) ? stateObj.globalProjects : [];
  const wsList = Array.isArray(stateObj.workspaces) ? stateObj.workspaces : [];
  let ws = null;
  let proj = null;
  if (stateObj.projId) {
    proj = gpList.find((p) => p?.id === stateObj.projId) || null;
    if (!proj) {
      for (const w of wsList) {
        const hit = (w?.projects || []).find((p) => p?.id === stateObj.projId);
        if (hit) {
          ws = w;
          proj = hit;
          break;
        }
      }
    }
  }
  let agent = proj?.agents?.find((a) => a?.key === stateObj.agentKey) || null;
  if (!agent && stateObj.agentKey) {
    for (const gp of gpList) {
      const hit = (gp?.agents || []).find((a) => a?.key === stateObj.agentKey);
      if (hit) {
        if (!proj) proj = gp;
        agent = hit;
        break;
      }
    }
    if (!agent) {
      for (const w of wsList) {
        for (const p of w?.projects || []) {
          const hit = (p?.agents || []).find((a) => a?.key === stateObj.agentKey);
          if (hit) {
            if (!ws) ws = w;
            if (!proj) proj = p;
            agent = hit;
            break;
          }
        }
        if (agent) break;
      }
    }
  }
  return { ws, proj, agent };
}

export function deriveNavLabel(stateObj) {
  if (!stateObj || typeof stateObj !== 'object') return 'CEO';
  if (stateObj.viewMode === 'global-dashboard') return '全局 Dashboard';
  if (stateObj.viewMode === 'approval-inbox') return '审批收件箱';
  if (stateObj.viewMode === 'memory-approvals') return '记忆中心';
  if (stateObj.viewMode === 'history') return '任务历史';
  const { ws, proj, agent } = findSelectionFromState(stateObj);
  if (stateObj.viewMode === 'agent' && stateObj.activePanel && TAB_PANEL_KIND_SET.has(stateObj.activePanel)) {
    const scopeLabel = stateObj.scopeType === 'global'
      ? (proj?.name || '全局总控')
      : (ws?.name || String(proj?.name || '项目').replace(/\s*项目$/, ''));
    const tabRow = getProjectCenterTabs().find((t) => t.id === stateObj.activePanel);
    return `${scopeLabel} · ${tabRow?.label || stateObj.activePanel}`;
  }
  if (stateObj.selectedTaskId) {
    const t = (stateObj.tasks || []).find((x) => x?.taskId === stateObj.selectedTaskId)
      || (stateObj.allTasks || []).find((x) => x?.taskId === stateObj.selectedTaskId);
    if (t) return `${(t.title || t.taskId).slice(0, 16)}${(t.title || '').length > 16 ? '…' : ''}`;
    return String(stateObj.selectedTaskId).slice(0, 16);
  }
  if (agent) return `${proj?.name ? `${proj.name} / ` : ''}${agent.name}`;
  const role = resolveAgentRoleFromKey(stateObj.agentKey);
  if (role === 'explicit') return `${proj?.name ? `${proj.name} / ` : ''}显式 Agent`;
  if (role === 'implicit') return `${proj?.name ? `${proj.name} / ` : ''}隐式 Agent`;
  if (role === 'ceo') return 'CEO';
  if (proj) return proj.name;
  return 'CEO';
}

export function captureNavSnapshotFromState(stateObj, labelOverride = '') {
  return {
    label: String(labelOverride || '').trim() || deriveNavLabel(stateObj),
    activeNodeId: stateObj?.activeNodeId || null,
    viewMode: stateObj?.viewMode || 'agent',
    scopeType: stateObj?.scopeType || 'workspace',
    projId: stateObj?.projId || null,
    agentKey: stateObj?.agentKey || null,
    selectedTaskId: stateObj?.selectedTaskId || null,
    activePanel: stateObj?.activePanel || null,
    historyScope: stateObj?.historyScope || null,
  };
}

export function isSameNavSnapshot(a, b) {
  if (!a || !b) return false;
  return (a.activeNodeId || null) === (b.activeNodeId || null)
    && (a.viewMode || 'agent') === (b.viewMode || 'agent')
    && (a.scopeType || 'workspace') === (b.scopeType || 'workspace')
    && (a.projId || null) === (b.projId || null)
    && (a.agentKey || null) === (b.agentKey || null)
    && (a.selectedTaskId || null) === (b.selectedTaskId || null)
    && (a.activePanel || null) === (b.activePanel || null)
    && JSON.stringify(a.historyScope || null) === JSON.stringify(b.historyScope || null);
}

/**
 * @table:ui object=UiNavAction module=ui_route_table
 * Declarative navigation transition table: every UI entry point dispatches through one row here.
 */
export const UI_NAV_ACTION_TABLE = Object.freeze({
  select_agent: Object.freeze({
    category: 'direct_session',
    navStackPolicy: 'clear',
    viewMode: 'agent',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: false,
    stickBottom: true,
    resetDebugSelection: true,
    clearRemoteNode: true,
  }),
  select_sidebar_task: Object.freeze({
    category: 'direct_session',
    navStackPolicy: 'clear',
    viewMode: 'agent',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: true,
    stickBottom: true,
    resetDebugSelection: true,
    clearRemoteNode: false,
  }),
  select_project: Object.freeze({
    category: 'project_center',
    navStackPolicy: 'clear',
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
    category: 'project_center',
    navStackPolicy: 'clear',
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
    category: 'direct_session',
    navStackPolicy: 'clear',
    viewMode: 'agent',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: false,
    stickBottom: true,
    resetDebugSelection: true,
    clearRemoteNode: false,
  }),
  jump_remote_task: Object.freeze({
    category: 'direct_session',
    navStackPolicy: 'clear',
    viewMode: 'agent',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: true,
    stickBottom: true,
    resetDebugSelection: true,
    clearRemoteNode: false,
  }),
  reset_daemon_node: Object.freeze({
    category: 'direct_session',
    navStackPolicy: 'clear',
    viewMode: 'agent',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: false,
    stickBottom: true,
    resetDebugSelection: true,
    clearRemoteNode: true,
    resetSelection: true,
  }),
  switch_overview: Object.freeze({
    category: 'global_overview',
    navStackPolicy: 'clear',
    viewMode: null,
    clearPanel: true,
    clearHistoryScope: false,
    keepSelectedTask: false,
    stickBottom: false,
    resetDebugSelection: false,
  }),
  enter_implicit_session: Object.freeze({
    category: 'drill_session',
    navStackPolicy: 'push',
    viewMode: 'agent',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: true,
    stickBottom: true,
    resetDebugSelection: true,
  }),
  drill_agent_session: Object.freeze({
    category: 'drill_session',
    navStackPolicy: 'push',
    viewMode: 'agent',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: false,
    stickBottom: true,
    resetDebugSelection: true,
  }),
  open_task_tree: Object.freeze({
    category: 'drill_task_tree',
    navStackPolicy: 'push',
    viewMode: 'task',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: true,
    stickBottom: false,
    resetDebugSelection: false,
  }),
  switch_sibling_task: Object.freeze({
    category: 'in_session_switch',
    navStackPolicy: 'preserve',
    viewMode: 'agent',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: true,
    stickBottom: true,
    resetDebugSelection: true,
  }),
  open_agent_session: Object.freeze({
    category: 'session_tab',
    navStackPolicy: 'preserve',
    viewMode: 'agent',
    clearPanel: true,
    clearHistoryScope: true,
    keepSelectedTask: false,
    stickBottom: true,
    resetDebugSelection: true,
  }),
  open_panel: Object.freeze({
    category: 'project_center',
    navStackPolicy: 'preserve',
    viewMode: 'agent',
    clearPanel: false,
    clearHistoryScope: true,
    keepSelectedTask: false,
    stickBottom: false,
    resetDebugSelection: false,
    mobilePane: 'center',
  }),
  switch_center_tab: Object.freeze({
    category: 'project_center',
    navStackPolicy: 'preserve',
    viewMode: 'agent',
    clearPanel: false,
    clearHistoryScope: false,
    keepSelectedTask: true,
    stickBottom: false,
    resetDebugSelection: false,
    preserveNavEpoch: true,
    mobilePane: 'center',
  }),
  restore_snapshot: Object.freeze({
    category: 'nav_return',
    navStackPolicy: 'pop',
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

  const originSnap = rule.navStackPolicy === 'push'
    ? captureNavSnapshotFromState(stateObj, payload.originLabel)
    : null;

  let poppedSnap = null;
  if (
    rule.navStackPolicy === 'pop'
    && Array.isArray(stateObj.navStack)
    && stateObj.navStack.length > 0
    && (payload.popTop === true || typeof payload.popIndex === 'number')
  ) {
    const idx = typeof payload.popIndex === 'number'
      ? Math.max(0, Math.min(payload.popIndex, stateObj.navStack.length - 1))
      : stateObj.navStack.length - 1;
    poppedSnap = stateObj.navStack[idx];
    stateObj.navStack = stateObj.navStack.slice(0, idx);
  }

  const effectivePayload = poppedSnap
    ? {
        nodeId: payload.nodeId !== undefined ? payload.nodeId : (poppedSnap.activeNodeId ?? null),
        viewMode: payload.viewMode !== undefined ? payload.viewMode : (poppedSnap.viewMode || 'agent'),
        scopeType: payload.scopeType !== undefined ? payload.scopeType : (poppedSnap.scopeType || 'workspace'),
        projId: payload.projId !== undefined ? payload.projId : poppedSnap.projId,
        agentKey: payload.agentKey !== undefined ? payload.agentKey : poppedSnap.agentKey,
        taskId: payload.taskId !== undefined ? payload.taskId : (poppedSnap.selectedTaskId || null),
        panelKind: payload.panelKind !== undefined ? payload.panelKind : (poppedSnap.activePanel || null),
        historyScope: payload.historyScope !== undefined ? payload.historyScope : (poppedSnap.historyScope || null),
        keepRemoteNode: payload.keepRemoteNode,
        rootTaskId: payload.rootTaskId,
        mobilePane: payload.mobilePane,
        memoryApprovalProjId: payload.memoryApprovalProjId,
      }
    : payload;

  const prevNodeId = stateObj.activeNodeId || null;
  const prevAgentKey = stateObj.agentKey || null;
  const prevProjId = stateObj.projId || null;
  if (rule.preserveNavEpoch) {
    stateObj.panelEpoch = Number(stateObj.panelEpoch || 0) + 1;
  } else {
    stateObj.navEpoch = Number(stateObj.navEpoch || 0) + 1;
    stateObj.panelEpoch = Number(stateObj.panelEpoch || 0) + 1;
  }

  if (effectivePayload.nodeId !== undefined) {
    stateObj.activeNodeId = effectivePayload.nodeId || null;
  } else if (rule.clearRemoteNode && !effectivePayload.keepRemoteNode) {
    stateObj.activeNodeId = null;
  }

  if (rule.resetSelection) {
    stateObj.projId = null;
    stateObj.agentKey = null;
    stateObj.navStack = [];
  }

  if (rule.navStackPolicy === 'clear') {
    stateObj.navStack = [];
  }

  const nextViewMode = effectivePayload.viewMode || rule.viewMode;
  if (nextViewMode) stateObj.viewMode = nextViewMode;

  if (rule.clearPanel) {
    stateObj.activePanel = null;
    if ('projectCenterExpanded' in stateObj) stateObj.projectCenterExpanded = false;
    if ('mobileActivePane' in stateObj) stateObj.mobileActivePane = 'session';
  } else if (effectivePayload.panelKind !== undefined) {
    stateObj.activePanel = effectivePayload.panelKind || null;
  } else if (rule.defaultPanel) {
    stateObj.activePanel = rule.defaultPanel;
  }

  if (effectivePayload.rootTaskId !== undefined) {
    stateObj.projectCenterRootTaskId = effectivePayload.rootTaskId || null;
  } else if (rule.resetCenterScope) {
    stateObj.projectCenterRootTaskId = null;
    if ('projectCenterExpanded' in stateObj) stateObj.projectCenterExpanded = false;
  }
  if (effectivePayload.mobilePane !== undefined) {
    stateObj.mobileActivePane = effectivePayload.mobilePane;
  } else if (rule.mobilePane && 'mobileActivePane' in stateObj) {
    stateObj.mobileActivePane = rule.mobilePane;
  }
  if ('mobileMoreMenuOpen' in stateObj) {
    stateObj.mobileMoreMenuOpen = false;
  }

  if (effectivePayload.historyScope !== undefined) {
    stateObj.historyScope = effectivePayload.historyScope;
  } else if (rule.clearHistoryScope) {
    stateObj.historyScope = null;
  }
  if (effectivePayload.memoryApprovalProjId !== undefined) {
    stateObj.memoryApprovalProjId = effectivePayload.memoryApprovalProjId;
  }

  if (rule.stickBottom) {
    stateObj.sessionStickToBottom = true;
    stateObj.sessionStickyBottom = true;
    stateObj.debugStickToBottom = true;
  }

  if (effectivePayload.agentKey !== undefined && !rule.resetSelection) {
    stateObj.agentKey = effectivePayload.agentKey;
  }
  if (effectivePayload.projId !== undefined && !rule.resetSelection) {
    stateObj.projId = effectivePayload.projId;
    if (effectivePayload.projId && stateObj.expandedProjIds && typeof stateObj.expandedProjIds.add === 'function') {
      stateObj.expandedProjIds.add(effectivePayload.projId);
    }
  }
  if (effectivePayload.scopeType) stateObj.scopeType = effectivePayload.scopeType;

  if (rule.keepSelectedTask) {
    if (effectivePayload.taskId !== undefined) stateObj.selectedTaskId = effectivePayload.taskId || null;
  } else {
    stateObj.selectedTaskId = null;
  }

  // Strict Main Session Purity: user-facing main sessions (explicit / ceo) in Session view
  // ALWAYS render their own session conversation, NEVER hijacked into a focused task card view.
  if (
    stateObj.viewMode === 'agent'
    && !stateObj.activePanel
    && isUserFacingMainSessionRole(resolveAgentRoleFromKey(stateObj.agentKey))
  ) {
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

  if (nodeChanged || projChanged || agentChanged) {
    stateObj.rerunFromSeq = null;
    if ('rerunSeq' in stateObj) stateObj.rerunSeq = null;
    stateObj.rerunAgentKey = '';
    stateObj.rerunImages = [];
    if ('pendingRerunSeq' in stateObj) stateObj.pendingRerunSeq = null;
    if ('pendingRerunAgentKey' in stateObj) stateObj.pendingRerunAgentKey = '';
  }

  // Isolate node-scoped & project/agent-scoped transient state immediately so slow-network latency
  // never leaves previous node/project data visible on screen.
  if (nodeChanged) {
    stateObj.messages = [];
    stateObj.authoritativeProjection = null;
    stateObj.tasksVersion = 0;
    stateObj.focusedTaskLoad = null;
    stateObj.tasks = [];
    stateObj.allTasks = [];
    stateObj.activeIntakes = [];
    stateObj.queuedPrompts = [];
    stateObj.composerTargetRef = null;
    stateObj.activeDesignId = null;
    stateObj.pendingIntakeStartedAt = null;
    stateObj.pendingText = null;
    if (stateObj.tasksById instanceof Map) stateObj.tasksById.clear();
    if (stateObj.selectedBugIds instanceof Set) stateObj.selectedBugIds.clear();
  } else {
    if (agentChanged) {
      stateObj.messages = [];
      stateObj.queuedPrompts = [];
      stateObj.composerTargetRef = null;
      stateObj.pendingIntakeStartedAt = null;
      stateObj.pendingText = null;
    }
    if (projChanged) {
      stateObj.activeDesignId = null;
      if ('projectCenterRootTaskId' in stateObj && effectivePayload.rootTaskId === undefined) {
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

  if (rule.navStackPolicy === 'push' && originSnap) {
    if (!Array.isArray(stateObj.navStack)) stateObj.navStack = [];
    const afterSnap = captureNavSnapshotFromState(stateObj);
    const last = stateObj.navStack[stateObj.navStack.length - 1];
    if (!isSameNavSnapshot(originSnap, afterSnap) && (!last || !isSameNavSnapshot(last, originSnap))) {
      stateObj.navStack.push(originSnap);
      if (stateObj.navStack.length > 24) stateObj.navStack.shift();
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

export const UI_AGENT_ROLE_SURFACE_TABLE = Object.freeze({
  ceo: Object.freeze({ interactiveComposer: true, userFacingSession: true }),
  explicit: Object.freeze({ interactiveComposer: true, userFacingSession: true }),
  auditor: Object.freeze({ interactiveComposer: true, userFacingSession: false }),
  implicit: Object.freeze({ interactiveComposer: false, userFacingSession: false }),
  memory: Object.freeze({ interactiveComposer: false, userFacingSession: false }),
  patrol: Object.freeze({ interactiveComposer: false, userFacingSession: false }),
});

const OVERVIEW_VIEW_MODE_SET = new Set(OVERVIEW_VIEW_MODES);
const TAB_PANEL_KIND_SET = new Set(TAB_PANEL_KINDS);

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

export function resolveUiViewShell({
  viewMode = 'agent',
  activePanel = null,
  agentRole = '',
} = {}) {
  if (OVERVIEW_VIEW_MODE_SET.has(viewMode)) {
    return { ...UI_VIEW_SHELL_TABLE.overview };
  }
  const roleSurface = lookupAgentRoleSurface(agentRole);
  const suffix = !roleSurface.hasRole
    ? 'unselected'
    : (roleSurface.interactiveComposer ? 'interactive' : 'readonly');
  const isTabPanel = Boolean(activePanel && activePanel !== 'session' && TAB_PANEL_KIND_SET.has(activePanel));
  if (isTabPanel) {
    return { ...UI_VIEW_SHELL_TABLE.tab_panel_expanded };
  }
  return { ...UI_VIEW_SHELL_TABLE[`agent_session_${suffix}`] };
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

  const focusedTask = selectedTaskId
    ? (byId.get(selectedTaskId) || (allTasks || []).find((t) => t?.taskId === selectedTaskId) || null)
    : (implicitTasks[0] || null);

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
    showDelegatedTasksInLiveZone: true,
    showDelegatedProgressFeedInLiveZone: true,
    showOnlyDelegatedInLiveZone: false,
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
    showDelegatedTasksInLiveZone: false,
    showDelegatedProgressFeedInLiveZone: false,
    showOnlyDelegatedInLiveZone: false,
    showOwnLiveJournalInFirstScreen: false,
    allowEnterOwnRootTask: true,
    showHumanApprovalCards: true,
    showBoardJumpBar: false,
    showTopDockBar: false,
    showTopTaskPillBar: false,
  }),
  implicit_overview_session: Object.freeze({
    showMessages: true,
    showTaskCardsInTimeline: false,
    showRunningTaskCardsInLiveZone: false,
    showDelegatedTasksInLiveZone: false,
    showDelegatedProgressFeedInLiveZone: false,
    showOnlyDelegatedInLiveZone: false,
    showOwnLiveJournalInFirstScreen: false,
    allowEnterOwnRootTask: true,
    showHumanApprovalCards: true,
    showBoardJumpBar: true,
    showTopDockBar: false,
    showTopTaskPillBar: false,
  }),
});

/**
 * @table:ui object=UiLiveDelegatedAction kind=ui_live_delegated_actions module=ui_route_table
 * Declarative primary actions, secondary menu navigation items, and server-governed task ops
 * for delegated progress items inside Explicit/CEO Session `.live-zone`.
 */
export const LIVE_DELEGATED_ACTION_TABLE = Object.freeze({
  primary: Object.freeze([
    Object.freeze({ id: 'ask_explicit', label: '询问显式', cls: 'subtle-btn live-delegated-action-btn' }),
    Object.freeze({ id: 'instruct_explicit', label: '指示处理', cls: 'subtle-btn live-delegated-action-btn' }),
    Object.freeze({ id: 'enter_session', label: '查看会话', cls: 'subtle-btn live-delegated-action-btn' }),
  ]),
  menuNav: Object.freeze([
    Object.freeze({ id: 'open_graph', label: '查看拓扑图', cls: 'subtle-btn live-delegated-menu-item' }),
    Object.freeze({ id: 'open_detail', label: '查看详情', cls: 'subtle-btn live-delegated-menu-item' }),
  ]),
  taskOps: Object.freeze([
    Object.freeze({ op: 'stop', label: '停止任务', cls: 'subtle-btn danger-btn live-delegated-menu-item', attrName: 'data-stop-task' }),
    Object.freeze({ op: 'resume', label: '继续执行', cls: 'subtle-btn live-delegated-menu-item', attrName: 'data-resume-task' }),
    Object.freeze({ op: 'reopen', label: '重新打开', cls: 'subtle-btn live-delegated-menu-item', attrName: 'data-reopen-task' }),
    Object.freeze({ op: 'close', label: '验收关闭', cls: 'send-btn live-delegated-menu-item', attrName: 'data-close-task' }),
    Object.freeze({ op: 'remove', label: '移除', cls: 'subtle-btn danger-btn live-delegated-menu-item', attrName: 'data-remove-task' }),
  ]),
});

/**
 * Resolve the exact rendering policy for a Session view from `UI_SESSION_SURFACE_TABLE`.
 */
export function resolveSessionSurface({ agentRole = '', hasFocusedTask = false } = {}) {
  const roleSurface = lookupAgentRoleSurface(agentRole);
  if (roleSurface.userFacingSession) {
    return UI_SESSION_SURFACE_TABLE.user_facing_session;
  }
  if (hasFocusedTask) return UI_SESSION_SURFACE_TABLE.focused_task_session;
  return UI_SESSION_SURFACE_TABLE.implicit_overview_session;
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
 * Deprecated synthetic root crumb predicate (always false: only genuine navStack entries render).
 */
export function shouldShowExplicitRootCrumb() {
  return false;
}

/**
 * @table:ui object=UiLiveZoneFold kind=ui_live_zone_fold module=ui_route_table
 * Declarative default fold state for Session `.live-zone` across viewport widths.
 */
export const LIVE_ZONE_FOLD_TABLE = Object.freeze({
  has_waiting_approval: Object.freeze({ defaultOpen: true }),
  has_active_intake: Object.freeze({ defaultOpen: true }),
  narrow_running_only: Object.freeze({ defaultOpen: false }),
  wide_running_only: Object.freeze({ defaultOpen: true }),
});

export function resolveLiveZoneDefaultOpen({ waitingCount = 0, intakeCount = 0, isNarrow = false } = {}) {
  if (Number(waitingCount || 0) > 0) return LIVE_ZONE_FOLD_TABLE.has_waiting_approval.defaultOpen;
  if (Number(intakeCount || 0) > 0) return LIVE_ZONE_FOLD_TABLE.has_active_intake.defaultOpen;
  return isNarrow
    ? LIVE_ZONE_FOLD_TABLE.narrow_running_only.defaultOpen
    : LIVE_ZONE_FOLD_TABLE.wide_running_only.defaultOpen;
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

export function resolveActiveModuleLoadSpec({ viewMode = 'agent', activePanel = null } = {}) {
  if (OVERVIEW_VIEW_MODE_SET.has(viewMode)) return UI_MODULE_LOAD_TABLE.overview;
  if (activePanel === 'board') return UI_MODULE_LOAD_TABLE.board;
  if (activePanel && TAB_PANEL_KIND_SET.has(activePanel)) return UI_MODULE_LOAD_TABLE.tab_panel;
  return UI_MODULE_LOAD_TABLE.session;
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
  'task.model_switched': 'patch_task',
  'task.retry': 'patch_task',
  'task.escalation': 'patch_task',
  'task.stalled': 'patch_task',
  'task.stall_self_wake': 'patch_task',
  'task.state_anomaly': 'patch_task',
  'task.child_abnormal': 'patch_task',
  'task.review_wakeup': 'patch_task',
  'timer.fired': 'patch_task',
  'intake.updated': 'patch_task',
  'model.text': 'refresh_live_journal',
  'tool.started': 'refresh_live_journal',
  'tool.completed': 'refresh_live_journal',
  'chat.message': 'refresh_chat',
  'comm.message': 'refresh_chat',
  'qqbot.inbound': 'refresh_chat',
  'chat.queue.updated': 'refresh_chat_queue',
  'swarm.board_message': 'refresh_active_module',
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
  forceCollapseSecondary = false,
  tabs = null,
  availableWidth = null,
  tabWidths = null,
  moreBtnWidth = 68,
  dividerWidth = 7,
  tabGap = 3,
} = {}) {
  const orderedTabs = Array.isArray(tabs) && tabs.length > 0 ? tabs : getProjectCenterTabs();
  if (forceCollapseSecondary) {
    const visibleTabs = orderedTabs.filter((t) => Boolean(t?.mobilePrimary || t?.group === 'primary'));
    const moreTabs = orderedTabs.filter((t) => !(t?.mobilePrimary || t?.group === 'primary'));
    const activeMore = moreTabs.find((t) => t.id === activePanel) || null;
    if (activeMore) {
      visibleTabs.push(activeMore);
      moreTabs.splice(moreTabs.indexOf(activeMore), 1);
    }
    return {
      layout: 'collapsed_secondary',
      showMoreMenu: moreTabs.length > 0,
      visibleTabs,
      moreTabs,
      activeInMore: false,
      activeMoreLabel: '',
    };
  }
  const hasMeasurement = typeof availableWidth === 'number'
    && Number.isFinite(availableWidth)
    && availableWidth > 0
    && Boolean(tabWidths && typeof tabWidths === 'object');

  let allFit = false;
  let totalWidth = 0;
  if (hasMeasurement) {
    let prevGroup = null;
    for (let i = 0; i < orderedTabs.length; i++) {
      const t = orderedTabs[i];
      const w = Math.ceil(Number(tabWidths[t.id] || 64));
      const grp = t.group === 'secondary' ? 'secondary' : 'primary';
      if (i > 0) {
        totalWidth += tabGap;
        if (prevGroup === 'primary' && grp === 'secondary') {
          totalWidth += dividerWidth + tabGap;
        }
      }
      totalWidth += w;
      prevGroup = grp;
    }
    allFit = totalWidth <= availableWidth;
  }

  const planKey = hasMeasurement
    ? (allFit ? 'desktop_full' : 'overflow_more')
    : (isMobile ? 'mobile_more' : 'desktop_full');
  const plan = PROJECT_CENTER_TAB_LAYOUT_TABLE[planKey];

  if (plan.measureOverflow) {
    const budget = Math.max(0, availableWidth - moreBtnWidth - tabGap);
    const visibleTabs = [];
    const moreTabs = [];
    let used = 0;
    let prevGroup = null;
    let overflowed = false;
    for (let i = 0; i < orderedTabs.length; i++) {
      const t = orderedTabs[i];
      const w = Math.ceil(Number(tabWidths[t.id] || 64));
      const grp = t.group === 'secondary' ? 'secondary' : 'primary';
      let extra = 0;
      if (visibleTabs.length > 0) {
        extra += tabGap;
        if (prevGroup === 'primary' && grp === 'secondary') {
          extra += dividerWidth + tabGap;
        }
      }
      if (!overflowed && (visibleTabs.length === 0 || used + extra + w <= budget)) {
        visibleTabs.push(t);
        used += extra + w;
        prevGroup = grp;
      } else {
        overflowed = true;
        moreTabs.push(t);
      }
    }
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
export const SESSION_SCROLL_POLICY_TABLE = Object.freeze({
  enter_session: Object.freeze({
    id: 'enter_session',
    setAnchor: false,
    clearAnchor: true,
    followBottom: true,
  }),
  live_ended_following: Object.freeze({
    id: 'live_ended_following',
    setAnchor: true,
    clearAnchor: false,
    followBottom: false,
  }),
  default: Object.freeze({
    id: 'default',
    setAnchor: false,
    clearAnchor: false,
    followBottom: false,
  }),
});

/** Ordered DOM lookup table for the summary start: spoken conclusion first, then task card. */
export const SESSION_SUMMARY_ANCHOR_SELECTORS = Object.freeze([
  '.msg[data-conclusion-task="{id}"]',
  '.task-card[data-task-id="{id}"]',
]);

/** Max wait for the summary element to appear after a live run closes. */
export const SESSION_SUMMARY_ANCHOR_WAIT_MS = 8000;

export function resolveSessionScrollIntent({ enteredNewSession = false, endedLiveCount = 0, sticky = true } = {}) {
  if (enteredNewSession) return SESSION_SCROLL_POLICY_TABLE.enter_session;
  if (endedLiveCount > 0 && sticky) return SESSION_SCROLL_POLICY_TABLE.live_ended_following;
  return SESSION_SCROLL_POLICY_TABLE.default;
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

/**
 * @table:ui object=UiResponsiveLayout kind=ui_responsive_layout module=ui_route_table
 * Single source of truth for phone-card-unit width, tab strips, and automatic sidebar drawer collapse.
 */
export const UI_RESPONSIVE_LAYOUT_TABLE = Object.freeze({
  cardUnitPx: 320,
  cardGapPx: 12,
  sidebarDrawerMaxWidthPx: 1024,
  compactHeaderMaxWidthPx: 759,
  splitCollapseMaxWidthPx: 1024,
});

export function isSidebarDrawerViewport(viewportWidth = 1440) {
  const w = Number(viewportWidth);
  return Number.isFinite(w) && w > 0 && w <= UI_RESPONSIVE_LAYOUT_TABLE.sidebarDrawerMaxWidthPx;
}

export function isCompactHeaderViewport(viewportWidth = 1440) {
  const w = Number(viewportWidth);
  return Number.isFinite(w) && w > 0 && w <= UI_RESPONSIVE_LAYOUT_TABLE.compactHeaderMaxWidthPx;
}

export function resolveResponsiveLayoutMode(viewportWidth = 1440, availableContentWidth = null) {
  const vw = Number(viewportWidth);
  const safeVw = Number.isFinite(vw) && vw > 0 ? vw : 1440;
  const sidebarIsDrawer = isSidebarDrawerViewport(safeVw);
  const compactHeader = isCompactHeaderViewport(safeVw);
  const splitCollapsed = safeVw <= UI_RESPONSIVE_LAYOUT_TABLE.splitCollapseMaxWidthPx;
  const unit = UI_RESPONSIVE_LAYOUT_TABLE.cardUnitPx;
  const gap = UI_RESPONSIVE_LAYOUT_TABLE.cardGapPx;
  const avail = Number(availableContentWidth);
  const contentW = Number.isFinite(avail) && avail > 0
    ? avail
    : Math.max(unit, safeVw - (sidebarIsDrawer ? 24 : 260));
  const estimatedCardCols = Math.max(1, Math.floor((contentW + gap) / (unit + gap)));
  return {
    sidebarIsDrawer,
    compactHeader,
    splitCollapsed,
    cardUnitPx: unit,
    cardGapPx: gap,
    estimatedCardCols,
  };
}
