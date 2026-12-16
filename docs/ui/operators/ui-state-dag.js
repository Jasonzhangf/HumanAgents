/**
 * Single-Entry / Single-Exit (SESE) Frontend State & Render DAG Engine.
 *
 * SESE Architecture:
 *   Single Entry:  commitUiStateDelta(stateObj, action, payload)
 *                    -> driven by `UI_STATE_DELTA_DAG_TABLE`
 *                    -> normalizes ALL task updates into one `state.tasksById` Map
 *                    -> updates `state.authoritativeProjection` from backend `/api/state/snapshot`
 *                    -> returns exact `dirtyRegions` (`sidebar`, `header`, `main`, `panel`)
 *   Single Exit:   createSingleExitRenderer({ renderSidebar, renderMain, renderPanel })
 *                    -> coalesces dirty regions and renders ONE consistent frame per state tick.
 */

import { isTaskTerminal } from './op-table.js';
import { mergeTaskPreservingFullPayload } from './task-result-expand-chips.js';

/**
 * @table:dag object=UiStateDeltaDag module=ui_state_dag
 * Declarative SESE DAG table mapping every frontend state-mutation action to:
 *   - which normalized store slices it updates
 *   - which UI regions become dirty and must be repainted by the single exit renderer
 */
export const UI_STATE_DELTA_DAG_TABLE = Object.freeze({
  state_snapshot: Object.freeze({
    replacesActiveTasks: true,
    updatesActiveIntakes: true,
    updatesProjection: true,
    dirtyRegions: Object.freeze(['sidebar', 'main', 'panel']),
  }),
  task_patch: Object.freeze({
    upsertsTasks: true,
    updatesActiveIntakes: true,
    updatesProjection: true,
    dirtyRegions: Object.freeze(['sidebar', 'main', 'panel']),
  }),
  chat_delta: Object.freeze({
    updatesMessages: true,
    upsertsTasks: true,
    dirtyRegions: Object.freeze(['main']),
  }),
  workspaces_sync: Object.freeze({
    updatesWorkspaces: true,
    dirtyRegions: Object.freeze(['sidebar']),
  }),
  liveness_sync: Object.freeze({
    updatesLiveness: true,
    updatesProjection: true,
    dirtyRegions: Object.freeze(['sidebar', 'main']),
  }),
  background_meta: Object.freeze({
    updatesMeta: true,
    dirtyRegions: Object.freeze(['sidebar']),
  }),
  nav_transition: Object.freeze({
    recomputesDerivedTasks: true,
    dirtyRegions: Object.freeze(['sidebar', 'main', 'panel']),
  }),
  panel_tab_switch: Object.freeze({
    recomputesDerivedTasks: false,
    dirtyRegions: Object.freeze(['panel']),
  }),
  project_center_sync: Object.freeze({
    updatesProjectCenter: true,
    dirtyRegions: Object.freeze(['panel']),
  }),
});

function resolveTaskProjectId(t) {
  if (!t || typeof t !== 'object') return '';
  if (t.projectId) return String(t.projectId);
  const ak = String(t.agentKey || t.currentOwner || '');
  const idx = ak.indexOf(':');
  return idx > 0 ? ak.slice(0, idx) : '';
}

function hasTaskSnapshotChanged(prev, next) {
  if (!prev) return true;
  return prev.updatedAt !== next.updatedAt
    || prev.status !== next.status
    || prev.stage !== next.stage
    || Number(prev.turnCount || 0) !== Number(next.turnCount || 0)
    || Number(prev.ownerEpoch || 0) !== Number(next.ownerEpoch || 0)
    || String(prev.currentOwner || '') !== String(next.currentOwner || '')
    || String(prev.progressNote || '') !== String(next.progressNote || '')
    || String(prev.checkpoint?.checkpointId || '') !== String(next.checkpoint?.checkpointId || '')
    || String(prev.pendingApproval?.approvalId || '') !== String(next.pendingApproval?.approvalId || '');
}

function ensureTasksById(stateObj) {
  if (!(stateObj.tasksById instanceof Map)) {
    stateObj.tasksById = new Map();
    for (const t of Array.isArray(stateObj.allTasks) ? stateObj.allTasks : []) {
      if (t?.taskId) stateObj.tasksById.set(t.taskId, t);
    }
  }
  return stateObj.tasksById;
}

/**
 * Pure scoped task derivation from `allTasks` for `(agentKey, projId)`.
 * Keeps `state.tasks` strictly isolated to the active project/agent immediately on switch.
 */
export function deriveScopedTasks(allTasks = [], agentKey = '', projId = '') {
  const activeAgentKey = String(agentKey || '');
  const activeProjId = String(projId || '');
  if (!activeAgentKey && !activeProjId) return [];
  const activeRole = activeAgentKey.includes(':')
    ? activeAgentKey.slice(activeAgentKey.lastIndexOf(':') + 1)
    : '';
  return (Array.isArray(allTasks) ? allTasks : []).filter((t) => {
    if (!t || t.archived) return false;
    if (activeAgentKey && (t.agentKey === activeAgentKey || t.currentOwner === activeAgentKey)) {
      return true;
    }
    if (activeProjId && t.projectId === activeProjId && activeRole !== 'implicit') {
      return true;
    }
    return false;
  });
}

function syncDerivedTaskLists(stateObj) {
  const byId = ensureTasksById(stateObj);
  stateObj.allTasks = Array.from(byId.values());
  const activeAgentKey = String(stateObj.agentKey || '');
  const activeProjId = String(stateObj.projId || '');
  if (activeAgentKey || activeProjId) {
    stateObj.tasks = deriveScopedTasks(stateObj.allTasks, activeAgentKey, activeProjId);
  } else {
    stateObj.tasks = [];
  }
}

/**
 * Single-Entry state mutator driven strictly by `UI_STATE_DELTA_DAG_TABLE`.
 * Returns `{ applied: boolean, dirtyRegions: Set<string>, evictedTaskIds: string[] }` (Fail-Closed on unknown action).
 */
export function commitUiStateDelta(stateObj, action, payload = {}) {
  const rule = UI_STATE_DELTA_DAG_TABLE[action];
  if (!rule || !stateObj) {
    return { applied: false, dirtyRegions: new Set(), evictedTaskIds: [] };
  }
  const byId = ensureTasksById(stateObj);
  let tasksMutated = false;
  const evictedTaskIds = [];

  if (rule.updatesWorkspaces) {
    if (Array.isArray(payload.globalProjects)) stateObj.globalProjects = payload.globalProjects;
    if (Array.isArray(payload.workspaces)) stateObj.workspaces = payload.workspaces;
  }

  if (rule.updatesLiveness && payload.liveness) {
    stateObj.liveness = payload.liveness;
    if (payload.liveness.mode) stateObj.runtimeMode = payload.liveness.mode;
  }

  if (rule.updatesProjection && payload.projection && typeof payload.projection === 'object') {
    stateObj.authoritativeProjection = payload.projection;
    if (Number(payload.projection.tasksVersion || 0) > Number(stateObj.tasksVersion || 0)) {
      stateObj.tasksVersion = Number(payload.projection.tasksVersion);
    }
  }
  if (Number(payload.tasksVersion || 0) > Number(stateObj.tasksVersion || 0)) {
    stateObj.tasksVersion = Number(payload.tasksVersion);
  }

  const mutatedProjectIds = new Set();
  if (rule.replacesActiveTasks && Array.isArray(payload.activeTasks)) {
    const freshIds = new Set();
    for (const t of payload.activeTasks) {
      if (!t?.taskId) continue;
      freshIds.add(t.taskId);
      if (hasTaskSnapshotChanged(byId.get(t.taskId), t)) {
        const pid = resolveTaskProjectId(t);
        if (pid) mutatedProjectIds.add(pid);
      }
      byId.set(t.taskId, mergeTaskPreservingFullPayload(byId.get(t.taskId), t));
    }
    // Remove stale non-terminal entries that left the active slice, while recording their IDs so
    // `runtime-sync` can immediately hydrate their settled terminal state (e.g. Board '今日已完成')
    // instead of letting newly finished tasks vanish until manual reload.
    for (const [tid, prev] of Array.from(byId.entries())) {
      if (freshIds.has(tid)) continue;
      if (!prev?.archived && !isTaskTerminal(prev)) {
        const pid = resolveTaskProjectId(prev);
        if (pid) mutatedProjectIds.add(pid);
        byId.delete(tid);
        evictedTaskIds.push(tid);
      }
    }
    tasksMutated = true;
  }

  if (rule.updatesActiveIntakes && Array.isArray(payload.activeIntakes)) {
    stateObj.activeIntakes = payload.activeIntakes;
  }

  if (rule.upsertsTasks && Array.isArray(payload.tasks)) {
    for (const t of payload.tasks) {
      if (t?.taskId) {
        if (hasTaskSnapshotChanged(byId.get(t.taskId), t)) {
          const pid = resolveTaskProjectId(t) || resolveTaskProjectId(byId.get(t.taskId));
          if (pid) mutatedProjectIds.add(pid);
        }
        byId.set(t.taskId, mergeTaskPreservingFullPayload(byId.get(t.taskId), t));
        tasksMutated = true;
      }
    }
  }

  if (rule.updatesMessages && Array.isArray(payload.messages)) {
    stateObj.messages = payload.messages;
  }

  if (rule.updatesMeta && payload && typeof payload === 'object') {
    Object.assign(stateObj, payload);
  }

  if (rule.updatesProjectCenter && payload && payload.cacheKey) {
    if (!(stateObj.projectCenterCache instanceof Map)) {
      stateObj.projectCenterCache = new Map();
    }
    stateObj.projectCenterCache.set(payload.cacheKey, payload.entry || null);
  }

  if (tasksMutated || rule.recomputesDerivedTasks) {
    syncDerivedTaskLists(stateObj);
    if (tasksMutated && mutatedProjectIds.size > 0) {
      if (!(stateObj.dirtyProjectCenterIds instanceof Set)) {
        stateObj.dirtyProjectCenterIds = new Set();
      }
      for (const pid of mutatedProjectIds) {
        stateObj.dirtyProjectCenterIds.add(pid);
      }
    }
  }

  const dirtyRegions = new Set(rule.dirtyRegions);
  const activeProjId = stateObj.projId || 'global';
  if (
    tasksMutated
    && dirtyRegions.has('panel')
    && mutatedProjectIds.size > 0
    && !mutatedProjectIds.has(activeProjId)
    && ['overview', 'board', 'members', 'graph'].includes(String(stateObj.activePanel || ''))
  ) {
    dirtyRegions.delete('panel');
  }

  return {
    applied: true,
    dirtyRegions,
    evictedTaskIds,
  };
}

/**
 * Single-Exit UI Renderer: coalesces dirty regions across synchronous/async delta commits
 * into one atomic UI render pass (Sidebar -> Main/Header -> Active Panel).
 */
export function createSingleExitRenderer({ renderSidebar, renderMain, renderPanel }) {
  const pendingRegions = new Set();
  let scheduled = false;

  const flushNow = async () => {
    scheduled = false;
    const regions = new Set(pendingRegions);
    pendingRegions.clear();
    if (regions.size === 0) return;
    if (regions.has('sidebar') && typeof renderSidebar === 'function') {
      renderSidebar();
    }
    if (regions.has('main') && typeof renderMain === 'function') {
      renderMain();
    }
    if (regions.has('panel') && typeof renderPanel === 'function') {
      await renderPanel();
    }
  };

  return {
    schedule(dirtyRegions = ['sidebar', 'main', 'panel'], { immediate = false } = {}) {
      for (const r of dirtyRegions) pendingRegions.add(r);
      if (immediate) {
        return flushNow();
      }
      if (!scheduled) {
        scheduled = true;
        queueMicrotask(() => {
          void flushNow();
        });
      }
      return Promise.resolve();
    },
    flushNow,
  };
}
