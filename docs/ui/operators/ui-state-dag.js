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
const UI_STATE_DELTA_DAG_TABLE = {
  state_snapshot: {
    replacesActiveTasks: true,
    updatesActiveIntakes: true,
    updatesProjection: true,
    dirtyRegions: ['sidebar', 'main', 'panel'],
  },
  task_patch: {
    upsertsTasks: true,
    updatesActiveIntakes: true,
    updatesProjection: true,
    dirtyRegions: ['sidebar', 'main', 'panel'],
  },
  chat_delta: {
    updatesMessages: true,
    upsertsTasks: true,
    dirtyRegions: ['main'],
  },
  workspaces_sync: {
    updatesWorkspaces: true,
    dirtyRegions: ['sidebar'],
  },
  liveness_sync: {
    updatesLiveness: true,
    updatesProjection: true,
    dirtyRegions: ['sidebar', 'main'],
  },
  background_meta: {
    updatesMeta: true,
    dirtyRegions: ['sidebar'],
  },
  nav_transition: {
    recomputesDerivedTasks: true,
    dirtyRegions: ['sidebar', 'main', 'panel'],
  },
  panel_tab_switch: {
    recomputesDerivedTasks: false,
    dirtyRegions: ['panel'],
  },
  project_center_sync: {
    updatesProjectCenter: true,
    dirtyRegions: ['panel'],
  },
};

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
    || String(prev.runtimeStatus || '') !== String(next.runtimeStatus || '')
    || String(prev.title || '') !== String(next.title || '')
    || String(prev.currentStep || '') !== String(next.currentStep || '')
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
 * @table:ui object=UiAgentTaskScope kind=ui_agent_task_scope module=ui_state_dag
 * Mirrors backend `AGENT_SESSION_TASK_SCOPE_TABLE` so Explicit/CEO hubs never pull in
 * isolated `:tech_master` direct-session tasks (or their shadow children), and vice versa.
 */
export const UI_AGENT_TASK_SCOPE_TABLE = {
  ceo: 'ceo_direct_session',
  explicit: 'hub',
  tech_master: 'isolated_direct_session',
  implicit: 'own_only',
  auditor: 'own_only',
  memory: 'own_only',
  patrol: 'own_only',
};

function isInternalBgRoleKey(agentKey) {
  const role = roleFromAgentKey(agentKey);
  return role === 'auditor' || role === 'memory' || role === 'patrol';
}

function isNonGlobalTask(task) {
  if (!task) return false;
  const pid = String(task.projectId || '').trim();
  if (pid && pid !== 'global') return true;
  for (const raw of [task.agentKey, task.currentOwner]) {
    const s = String(raw || '').trim();
    const idx = s.indexOf(':');
    if (idx > 0 && s.slice(0, idx) !== 'global') return true;
  }
  return false;
}

export function roleFromAgentKey(agentKey) {
  const s = String(agentKey || '').trim();
  const idx = s.lastIndexOf(':');
  return idx >= 0 ? s.slice(idx + 1).toLowerCase() : '';
}

function buildTaskLookupMap(tasks) {
  if (tasks instanceof Map) return tasks;
  const map = new Map();
  for (const t of Array.isArray(tasks) ? tasks : []) {
    if (t?.taskId) map.set(t.taskId, t);
  }
  return map;
}

/**
 * Resolves the owning `:tech_master` agent key when `task` is a direct TechMaster session task
 * or a descendant spawned via `parentTaskId` / `task-` `creatorId` (max depth 16, cycle-safe).
 * `subagentRole === 'tech_master'` subworkers hosted under `:implicit` return `''` unless an
 * ancestor task belongs to a direct `:tech_master` session.
 */
export function resolveIsolatedTechMasterOwner(task, tasksOrMap = null) {
  const byId = buildTaskLookupMap(tasksOrMap);
  const visited = new Set();
  let cur = task;
  for (let i = 0; i < 16 && cur; i += 1) {
    const tid = cur.taskId || '';
    if (tid) {
      if (visited.has(tid)) break;
      visited.add(tid);
    }
    for (const raw of [cur.agentKey, cur.currentOwner, cur.creatorId]) {
      const ak = String(raw || '').trim();
      if (ak && roleFromAgentKey(ak) === 'tech_master') {
        return ak;
      }
    }
    const parentId = String(cur.parentTaskId || '').trim();
    const creatorId = String(cur.creatorId || '').trim();
    const nextId = parentId || (creatorId.startsWith('task-') ? creatorId : '');
    cur = nextId ? byId.get(nextId) || null : null;
  }
  return '';
}

export function isIsolatedTechMasterTask(task, tasksOrMap = null) {
  return Boolean(resolveIsolatedTechMasterOwner(task, tasksOrMap));
}

export function belongsToDirectSession(task, ownerAgentKey, tasksOrMap = null) {
  const targetKey = String(ownerAgentKey || '').trim();
  if (!task || !targetKey) return false;
  if (
    task.agentKey === targetKey
    || task.currentOwner === targetKey
    || task.creatorId === targetKey
  ) {
    return true;
  }
  const byId = buildTaskLookupMap(tasksOrMap);
  const visited = new Set();
  let cur = task;
  for (let i = 0; i < 16 && cur; i += 1) {
    const tid = cur.taskId || '';
    if (tid) {
      if (visited.has(tid)) break;
      visited.add(tid);
    }
    const parentId = String(cur.parentTaskId || '').trim();
    const creatorId = String(cur.creatorId || '').trim();
    const nextId = parentId || (creatorId.startsWith('task-') ? creatorId : '');
    if (!nextId) break;
    const anc = byId.get(nextId) || null;
    if (!anc) break;
    if (
      anc.agentKey === targetKey
      || anc.currentOwner === targetKey
      || anc.creatorId === targetKey
    ) {
      return true;
    }
    cur = anc;
  }
  return false;
}

export function belongsToTechMasterSession(task, techMasterKey, tasksOrMap = null) {
  return belongsToDirectSession(task, techMasterKey, tasksOrMap);
}

/**
 * Pure scoped task derivation from `allTasks` for `(agentKey, projId)`.
 * Keeps `state.tasks` strictly isolated to the active session lane immediately on switch.
 */
export function deriveScopedTasks(allTasks = [], agentKey = '', projId = '') {
  const activeAgentKey = String(agentKey || '').trim();
  const activeProjId = String(projId || '').trim();
  if (!activeAgentKey && !activeProjId) return [];
  const activeRole = roleFromAgentKey(activeAgentKey);
  const scopeMode = UI_AGENT_TASK_SCOPE_TABLE[activeRole] || (activeAgentKey ? 'own_only' : 'hub');
  const list = Array.isArray(allTasks) ? allTasks : [];
  const byId = buildTaskLookupMap(list);
  return list.filter((t) => {
    if (!t || t.archived) return false;
    if (scopeMode === 'ceo_direct_session') {
      if (isNonGlobalTask(t) || isInternalBgRoleKey(t.agentKey)) return false;
      return belongsToDirectSession(t, activeAgentKey, byId);
    }
    if (scopeMode === 'isolated_direct_session') {
      return belongsToTechMasterSession(t, activeAgentKey, byId);
    }
    if (scopeMode === 'own_only') {
      return Boolean(activeAgentKey && (t.agentKey === activeAgentKey || t.currentOwner === activeAgentKey));
    }
    // Hub (`explicit`): own actor matches + project tasks excluding isolated TechMaster and background roles.
    if (activeAgentKey && (t.agentKey === activeAgentKey || t.currentOwner === activeAgentKey)) {
      return true;
    }
    if (
      activeProjId
      && t.projectId === activeProjId
      && !isIsolatedTechMasterTask(t, byId)
      && !isInternalBgRoleKey(t.agentKey)
    ) {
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
