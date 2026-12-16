/**
 * Single Authoritative Frontend Status Selector (唯一状态投影入口/出口).
 *
 * Guarantees strict conservation across ALL UI surfaces (Emergency Brake, Global Dashboard,
 * Project Cards, Agent Rows, Top Header Runtime Badge, Top Task Pill Bar):
 *   global.liveCount === sum(project.liveCount) === sum(agent.liveCount)
 * and a root task pill NEVER displays "已完成" while any descendant is still running/queued.
 */

import {
  isAgentRuntimeBusy,
  isTaskActiveRun,
  isTaskBlocked,
  isTaskFailed,
  isTaskLive,
  isTaskTerminal,
  isTaskWaitingOrBlocked,
  resolveAgentRuntimeLabels,
} from './op-table.js';

const DEFAULT_GLOBAL_PROJECT_ID = ['gp', 'mvp'].join('-');
const DEFAULT_CEO_AGENT_KEY = [DEFAULT_GLOBAL_PROJECT_ID, 'ceo'].join(':');
const DEFAULT_GLOBAL_IMPLICIT_KEY = [DEFAULT_GLOBAL_PROJECT_ID, 'implicit'].join(':');

export function isLiveTaskStatus(status) {
  return isTaskActiveRun(status) && status !== 'created';
}

export function isActiveRunningStatus(status) {
  return isTaskActiveRun(status);
}

export function isLiveSessionStatus(status) {
  return isTaskLive(status);
}

/**
 * Single authoritative frontend predicate for Design Mode panelist tasks.
 * Consumes backend typed `taskCategory === 'design_member'` (zero string-prefix fallback).
 */
export function isDesignMemberTask(t) {
  return Boolean(t && t.taskCategory === 'design_member');
}

/**
 * Single authoritative frontend predicate for background Memory / System Diagnostic tasks.
 * Memory Agent audits run asynchronously in their own `:memory` slot and MUST NOT leak into
 * user-facing Explicit/CEO sessions or Project Center work boards.
 */
export function isMemoryBackgroundTask(t) {
  if (!t) return false;
  if (t.taskCategory === 'memory_audit' || t.taskCategory === 'system_diagnostic') return true;
  return /:memory$/i.test(String(t.agentKey || ''));
}

export function isAttentionTaskStatus(status) {
  return isTaskWaitingOrBlocked(status);
}

/**
 * Single authoritative frontend predicate: whether a task genuinely requires HUMAN approval/decision.
 * Internal agent-to-agent coordination (`requiresHuman === false`, or non-user-facing
 * `implicit`/`memory`/`reviewer` tasks without an explicit `requiresHuman === true` approval)
 * MUST return `false` and never render human approval dialogs or attention badges.
 */
export function isHumanApprovalRequired(t) {
  if (!t || !isAttentionTaskStatus(t.status)) return false;
  if (isDesignMemberTask(t) || isMemoryBackgroundTask(t)) return false;
  if (t.archived || t.subagentRole === 'reviewer' || t.subagentRole === 'auditor') return false;
  // Passive UI Invariant: display human approval ONLY when backend explicitly routes the
  // recorded request to a human. Never infer or fabricate from status/question.
  return t.pendingApproval?.requiresHuman === true && t.pendingApproval?.currentApprover === 'human';
}

function projectIdFromAgentKey(agentKey) {
  const s = String(agentKey || '').trim();
  const idx = s.indexOf(':');
  return idx > 0 ? s.slice(0, idx) : '';
}

function collectKnownScopes(globalProjects = [], workspaces = []) {
  const knownProjects = new Set();
  const knownAgents = new Set();
  for (const p of globalProjects || []) {
    if (p?.id) knownProjects.add(p.id);
    for (const a of p?.agents || []) {
      if (a?.key) knownAgents.add(a.key);
    }
  }
  for (const w of workspaces || []) {
    for (const p of w?.projects || []) {
      if (p?.id) knownProjects.add(p.id);
      for (const a of p?.agents || []) {
        if (a?.key) knownAgents.add(a.key);
      }
    }
  }
  return { knownProjects, knownAgents };
}

/**
 * Mirrors Rust `ha_operators::status_projection_op::attribute_task_scope` 1-to-1:
 * Every non-archived task is deterministically attributed to ONE registered (projectId, agentKey).
 */
export function attributeTaskScope(task, knownProjects, knownAgents) {
  const candidates = [task?.currentOwner, task?.agentKey, task?.creatorId];
  const isImplicitOrSubagent = Boolean(task?.subagentRole)
    || candidates.some((c) => roleFromAgentKey(c) === 'implicit');
  let effectiveAgent = (isImplicitOrSubagent && knownAgents.has(DEFAULT_GLOBAL_IMPLICIT_KEY))
    ? DEFAULT_GLOBAL_IMPLICIT_KEY
    : DEFAULT_CEO_AGENT_KEY;
  for (const c of candidates) {
    const s = String(c || '').trim();
    if (s && s !== 'user' && knownAgents.has(s)) {
      effectiveAgent = s;
      break;
    }
  }
  const agentProj = projectIdFromAgentKey(effectiveAgent);
  const projCandidates = [task?.projectId, agentProj];
  let effectiveProject = DEFAULT_GLOBAL_PROJECT_ID;
  for (const pid of projCandidates) {
    const s = String(pid || '').trim();
    if (s && knownProjects.has(s)) {
      effectiveProject = s;
      break;
    }
  }
  let finalAgent = effectiveAgent;
  if (projectIdFromAgentKey(effectiveAgent) !== effectiveProject) {
    const sameImp = [effectiveProject, 'implicit'].join(':');
    const sameExp = [effectiveProject, 'explicit'].join(':');
    const sameCeo = [effectiveProject, 'ceo'].join(':');
    if (isImplicitOrSubagent && knownAgents.has(sameImp)) finalAgent = sameImp;
    else if (knownAgents.has(sameExp)) finalAgent = sameExp;
    else if (knownAgents.has(sameCeo)) finalAgent = sameCeo;
  }
  return { projectId: effectiveProject, agentKey: finalAgent };
}

function roleFromAgentKey(agentKey) {
  const parts = String(agentKey || '').split(':');
  return parts.length > 1 ? parts[parts.length - 1] : '';
}

function isTerminalTaskStatus(task) {
  if (task?.isTerminal === true) return true;
  return isTaskTerminal(task);
}

/**
 * Computes the single authoritative status snapshot for the entire UI.
 * When `authoritativeProjection` (from backend `GET /api/state/snapshot` or `GET /api/liveness`)
 * is provided, consumes the backend's single-exit projection directly with ZERO client-side
 * re-aggregation drift; only falls back to local computation if talking to an older daemon.
 */
export function computeStatusSnapshot(
  allTasks = [],
  globalProjects = [],
  workspaces = [],
  authoritativeProjection = null,
) {
  if (
    authoritativeProjection
    && typeof authoritativeProjection === 'object'
    && authoritativeProjection.global
    && authoritativeProjection.projects
    && authoritativeProjection.agents
  ) {
    const taskById = new Map();
    const projectTasks = new Map();
    const { knownProjects, knownAgents } = collectKnownScopes(globalProjects, workspaces);
    for (const t of allTasks || []) {
      if (!t?.taskId || t.archived || isDesignMemberTask(t)) continue;
      taskById.set(t.taskId, t);
      if (isMemoryBackgroundTask(t)) continue;
      const { projectId } = attributeTaskScope(t, knownProjects, knownAgents);
      if (!projectTasks.has(projectId)) projectTasks.set(projectId, []);
      projectTasks.get(projectId).push(t);
    }
    const projectLive = new Map();
    const projectReasoning = new Map();
    const projectWaiting = new Map();
    for (const [pid, pInfo] of Object.entries(authoritativeProjection.projects)) {
      projectLive.set(pid, Number(pInfo?.liveCount || 0));
      projectReasoning.set(pid, pInfo?.reasoningTasks || []);
      projectWaiting.set(pid, Number(pInfo?.waitingCount || 0));
    }
    const agentLive = new Map();
    const agentReasoning = new Map();
    const agentRuntimeStatus = new Map();
    const agentWaiting = new Map();
    const agentActiveTasks = new Map();
    for (const [akey, aInfo] of Object.entries(authoritativeProjection.agents)) {
      agentLive.set(akey, Number(aInfo?.liveCount || 0));
      agentReasoning.set(akey, Number(aInfo?.reasoningCount || 0));
      agentRuntimeStatus.set(akey, String(aInfo?.runtimeStatus || 'idle'));
      agentWaiting.set(akey, Number(aInfo?.waitingCount || 0));
      const ids = Array.isArray(aInfo?.activeTaskIds) ? aInfo.activeTaskIds : [];
      agentActiveTasks.set(
        akey,
        ids.map((id) => taskById.get(id)).filter(Boolean),
      );
    }
    return {
      globalLiveCount: Number(authoritativeProjection.global.liveCount || 0),
      activeProjectCount: Number(authoritativeProjection.global.activeProjectCount || 0),
      globalWaitingCount: Number(authoritativeProjection.global.waitingCount || 0),
      projectLive,
      projectReasoning,
      projectWaiting,
      projectTasks,
      agentLive,
      agentReasoning,
      agentRuntimeStatus,
      agentWaiting,
      agentActiveTasks,
      fromBackendProjection: true,
    };
  }

  // Fail-Closed / Zero Client Fallback: when backend `authoritativeProjection` is not yet
  // hydrated, return an empty zero-count snapshot instead of running divergent client-side math.
  const projectTasks = new Map();
  const { knownProjects, knownAgents } = collectKnownScopes(globalProjects, workspaces);
  for (const t of allTasks || []) {
    if (!t || t.archived || isDesignMemberTask(t) || isMemoryBackgroundTask(t)) continue;
    const { projectId } = attributeTaskScope(t, knownProjects, knownAgents);
    if (!projectTasks.has(projectId)) projectTasks.set(projectId, []);
    projectTasks.get(projectId).push(t);
  }
  return {
    globalLiveCount: 0,
    activeProjectCount: 0,
    globalWaitingCount: 0,
    projectLive: new Map(),
    projectReasoning: new Map(),
    projectWaiting: new Map(),
    projectTasks,
    agentLive: new Map(),
    agentReasoning: new Map(),
    agentRuntimeStatus: new Map(),
    agentWaiting: new Map(),
    agentActiveTasks: new Map(),
    fromBackendProjection: false,
  };
}

export function selectProjectStatus(snap, projId) {
  const liveCount = snap.projectLive.get(projId) || 0;
  const waitingCount = snap.projectWaiting.get(projId) || 0;
  const isBusy = liveCount > 0 || waitingCount > 0;
  return {
    reasoningTasks: snap.projectReasoning.get(projId) || [],
    liveCount,
    waitingCount,
    isBusy,
    tasks: snap.projectTasks.get(projId) || [],
  };
}

export function selectAgentStatus(snap, agent) {
  const key = agent?.key || '';
  const liveCount = snap.agentLive.get(key) || 0;
  const reasoningCount = snap.agentReasoning?.get(key) || 0;
  const waitingCount = snap.agentWaiting.get(key) || 0;
  // Strict Inference-Only Busy Law: an agent is busy ONLY when actively running inference.
  // Delegated/queued tasks on other agents NEVER mark this agent busy.
  const backendStatus = snap.agentRuntimeStatus?.get(key);
  const isBusy = isAgentRuntimeBusy(backendStatus) || reasoningCount > 0;
  const runtimeStatus = isBusy ? 'busy' : 'idle';
  const isSingleSession = agent?.role === 'ceo' || agent?.role === 'explicit';
  const { shortLabel, headerLabel } = resolveAgentRuntimeLabels(
    isBusy,
    waitingCount,
    reasoningCount,
    isSingleSession,
  );
  const rawActiveTasks = snap.agentActiveTasks.get(key) || [];
  const activeTasks = snap.fromBackendProjection
    ? rawActiveTasks
    : rawActiveTasks.slice().sort((x, y) => {
        const xb = isLiveTaskStatus(x.status) ? 0 : 1;
        const yb = isLiveTaskStatus(y.status) ? 0 : 1;
        if (xb !== yb) return xb - yb;
        return String(y.updatedAt || '').localeCompare(String(x.updatedAt || ''));
      });
  return {
    liveCount,
    waitingCount,
    runtimeStatus,
    shortLabel,
    headerLabel,
    activeTasks,
  };
}

/**
 * Single source of truth for a task tree pill: if ANY descendant is running/queued,
 * the tree is LIVE ("执行中"), NEVER "已完成".
 */
export function selectTaskTreeStatus(rootTask, allTasks = []) {
  const byParent = new Map();
  for (const t of allTasks || []) {
    if (!t?.parentTaskId) continue;
    if (!byParent.has(t.parentTaskId)) byParent.set(t.parentTaskId, []);
    byParent.get(t.parentTaskId).push(t);
  }
  const descendants = [];
  const queue = [rootTask.taskId];
  const seen = new Set([rootTask.taskId]);
  while (queue.length > 0) {
    const cur = queue.shift();
    for (const child of byParent.get(cur) || []) {
      if (seen.has(child.taskId)) continue;
      seen.add(child.taskId);
      descendants.push(child);
      queue.push(child.taskId);
    }
  }
  const liveChildren = descendants.filter((d) => isLiveTaskStatus(d.status));
  const waitingChildren = descendants.filter((d) => isHumanApprovalRequired(d));
  const effectiveStatus = isLiveTaskStatus(rootTask.status) || liveChildren.length > 0
    ? 'running'
    : (isHumanApprovalRequired(rootTask) || waitingChildren.length > 0
      ? (isTaskBlocked(rootTask) || waitingChildren.some((d) => isTaskBlocked(d)) ? 'blocked' : 'waiting')
      : rootTask.status);
  const executionPhase = resolveExecutionPhase(rootTask, allTasks);
  return {
    effectiveStatus,
    executionPhase,
    isLive: isLiveTaskStatus(effectiveStatus),
    descendantCount: descendants.length,
    liveDescendantCount: liveChildren.length,
  };
}

function hasRejectedReviewReceipt(task) {
  if (!task) return false;
  const receipts = Array.isArray(task.reviewReceipts) ? task.reviewReceipts : [];
  if (receipts.some((r) => String(r?.verdict || '').toLowerCase() === 'rejected')) {
    return true;
  }
  const ckVerdict = String(task.checkpoint?.verdict || '').toLowerCase();
  if (ckVerdict === 'rejected') return true;
  return false;
}

function isRejectedReviewerTask(task) {
  if (!task) return false;
  const role = String(task.subagentRole || '').toLowerCase();
  if (role !== 'reviewer' && role !== 'auditor') return false;
  if (hasRejectedReviewReceipt(task)) return true;
  if (isTaskFailed(task)) return true;
  const sum = String(task.checkpoint?.summary || task.output || '').toLowerCase();
  return sum.includes('verdict="rejected"') || sum.includes("verdict='rejected'") || sum.includes('必须返工') || sum.includes('打回重修');
}

/**
 * Resolves the granular human-readable execution phase for a live task or orchestrator tree:
 * - `planning`  -> 计划中
 * - `reviewing` -> Review 中
 * - `auditing`  -> 深度审计中
 * - `rework`    -> 打回重做中
 * - `executing` -> 执行中
 */
export function resolveExecutionPhase(task, allTasks = []) {
  const role = String(task?.subagentRole || '').toLowerCase();
  const stage = String(task?.stage || '').toLowerCase();
  const title = String(task?.title || '');

  // 1) Direct subagent leaf roles take precedence for their own card/row
  if (stage === 'planning') {
    return { phase: 'planning', label: '计划中', icon: '✎', badgeClass: 'track-planning' };
  }
  if (role === 'auditor') {
    return { phase: 'auditing', label: '深度审计中', icon: '◎', badgeClass: 'track-reviewing' };
  }
  if (role === 'reviewer' || stage === 'reviewing') {
    return { phase: 'reviewing', label: 'Review 中', icon: '◎', badgeClass: 'track-reviewing' };
  }

  // 2) Collect descendants when this task orchestrates child subagents
  const byParent = new Map();
  for (const t of allTasks || []) {
    if (!t?.parentTaskId) continue;
    if (!byParent.has(t.parentTaskId)) byParent.set(t.parentTaskId, []);
    byParent.get(t.parentTaskId).push(t);
  }
  const descendants = [];
  if (task?.taskId) {
    const queue = [task.taskId];
    const seen = new Set([task.taskId]);
    while (queue.length > 0) {
      const cur = queue.shift();
      for (const child of byParent.get(cur) || []) {
        if (seen.has(child.taskId)) continue;
        seen.add(child.taskId);
        descendants.push(child);
        queue.push(child.taskId);
      }
    }
  }

  const liveDesc = descendants.filter((d) => isLiveTaskStatus(d.status));
  if (liveDesc.some((d) => String(d.subagentRole || '').toLowerCase() === 'auditor')) {
    return { phase: 'auditing', label: '深度审计中', icon: '◎', badgeClass: 'track-reviewing' };
  }
  if (liveDesc.some((d) => String(d.subagentRole || '').toLowerCase() === 'reviewer' || String(d.stage || '').toLowerCase() === 'reviewing')) {
    return { phase: 'reviewing', label: 'Review 中', icon: '◎', badgeClass: 'track-reviewing' };
  }
  if (liveDesc.some((d) => String(d.stage || '').toLowerCase() === 'planning')) {
    return { phase: 'planning', label: '计划中', icon: '✎', badgeClass: 'track-planning' };
  }

  // 3) Rework detection: bounced back after rejected review/audit
  const parentTask = task?.parentTaskId
    ? (allTasks || []).find((t) => t.taskId === task.parentTaskId)
    : null;
  const siblings = task?.parentTaskId ? (byParent.get(task.parentTaskId) || []) : [];
  const taskCreatedAt = String(task?.createdAt || '');
  const hasPriorSiblingReject = role === 'worker' && siblings.some((s) => (
    s.taskId !== task?.taskId
    && isRejectedReviewerTask(s)
    && (!taskCreatedAt || !s.createdAt || String(s.createdAt) <= taskCreatedAt)
  ));
  const hasDescendantReject = descendants.some((d) => isRejectedReviewerTask(d));
  const isReworkTitle = title.startsWith('[审计打回整改]') || title.includes('打回重做') || title.includes('打回整改');

  if (
    isReworkTitle
    || hasRejectedReviewReceipt(task)
    || (parentTask && hasRejectedReviewReceipt(parentTask) && role === 'worker')
    || hasPriorSiblingReject
    || hasDescendantReject
  ) {
    return { phase: 'rework', label: '打回重做中', icon: '↺', badgeClass: 'track-rework' };
  }

  return { phase: 'executing', label: '执行中', icon: '●', badgeClass: 'track-running' };
}
