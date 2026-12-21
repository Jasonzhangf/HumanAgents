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
  isSingleSessionAgent,
  isTaskActiveRun,
  isTaskLive,
  isTaskReadyForReview,
  isTaskWaitingOrBlocked,
  resolveAgentRuntimeLabels,
} from './op-table.js';
import {
  getAgentRoleDisplayName,
  isCeoRole,
  isGlobalProjectId,
  parseAgentKeyIdentity,
} from './agent-identity.js';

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
 * Consumes backend typed `taskCategory` (`memory_audit` / `system_diagnostic`) written by
 * `KernelRuntime::run_daily_memory_audit`; zero `agentKey` string-suffix heuristic.
 * Memory Agent audits run asynchronously in their own slot and MUST NOT leak into
 * user-facing Explicit/CEO sessions or Project Center work boards.
 */
export function isMemoryBackgroundTask(t) {
  if (!t) return false;
  return t.taskCategory === 'memory_audit' || t.taskCategory === 'system_diagnostic';
}

function isAttentionTaskStatus(status) {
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

/**
 * Pure consumer of backend-projected task scope (`attributedProjectId`, `attributedAgentKey`).
 * Backend `ha_operators::status_projection_op::attribute_task_scope` is the single authority.
 */
export function attributeTaskScope(task) {
  const projectId = String(task?.attributedProjectId || task?.projectId || '').trim();
  const agentKey = String(task?.attributedAgentKey || task?.currentOwner || task?.agentKey || '').trim();
  return { projectId, agentKey };
}

/**
 * Computes the single authoritative status snapshot for the entire UI.
 * Consumes backend `authoritativeProjection` (from `GET /api/state/snapshot` or `GET /api/liveness`)
 * directly with ZERO client-side re-aggregation drift.
 */
export function computeStatusSnapshot(
  allTasks = [],
  _globalProjects = [],
  _workspaces = [],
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
    for (const t of allTasks || []) {
      if (!t?.taskId || t.archived || isDesignMemberTask(t)) continue;
      taskById.set(t.taskId, t);
      if (isMemoryBackgroundTask(t)) continue;
      const { projectId } = attributeTaskScope(t);
      if (!projectId) continue;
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
  for (const t of allTasks || []) {
    if (!t || t.archived || isDesignMemberTask(t) || isMemoryBackgroundTask(t)) continue;
    const { projectId } = attributeTaskScope(t);
    if (!projectId) continue;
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
  const isSingleSession = isSingleSessionAgent(agent);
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

// @table:ui object=ExecutionPhase kind=execution_phase_meta module=ui
const EXECUTION_PHASE_META = {
  planning:  { phase: 'planning',  label: '计划中',     icon: '✎', badgeClass: 'track-planning' },
  auditing:  { phase: 'auditing',  label: '深度审计中', icon: '◎', badgeClass: 'track-reviewing' },
  reviewing: { phase: 'reviewing', label: 'Review 中',  icon: '◎', badgeClass: 'track-reviewing' },
  rework:    { phase: 'rework',    label: '打回重做中', icon: '↺', badgeClass: 'track-rework' },
  executing: { phase: 'executing', label: '执行中',     icon: '●', badgeClass: 'track-running' },
};

/**
 * Pure consumer of backend-projected `treeEffectiveStatus`, `treeDescendantCount`,
 * `treeLiveDescendantCount`, and `executionPhase` (zero client-side BFS).
 */
export function selectTaskTreeStatus(rootTask) {
  const effectiveStatus = rootTask?.treeEffectiveStatus || rootTask?.status || '';
  const descendantCount = Number(rootTask?.treeDescendantCount || 0);
  const liveDescendantCount = Number(rootTask?.treeLiveDescendantCount || 0);
  return {
    effectiveStatus,
    executionPhase: resolveExecutionPhase(rootTask),
    isLive: isLiveTaskStatus(effectiveStatus),
    descendantCount,
    liveDescendantCount,
  };
}

/**
 * Mirrors backend `REVIEW_OWNER_HUMAN_WAIT_SCOPE_TABLE` (5 disjoint rows, 16 cells).
 * Determines whether a human-waiting task on the review owner actually belongs to
 * (or supersedes) a `ReadyForReview` task.
 */
// @table:decisions object=ReviewOwnerHumanWaitScope module=status_selector
export const REVIEW_OWNER_HUMAN_WAIT_SCOPE_TABLE = [
  { isSameTaskOrLineage: true, isSameTicket: null, isOwnerSharedMainSession: null, humanWaitCreatedAtOrAfterReview: null, relation: 'blocks_review_wakeup' },
  { isSameTaskOrLineage: false, isSameTicket: true, isOwnerSharedMainSession: null, humanWaitCreatedAtOrAfterReview: null, relation: 'blocks_review_wakeup' },
  { isSameTaskOrLineage: false, isSameTicket: false, isOwnerSharedMainSession: true, humanWaitCreatedAtOrAfterReview: true, relation: 'blocks_review_wakeup' },
  { isSameTaskOrLineage: false, isSameTicket: false, isOwnerSharedMainSession: false, humanWaitCreatedAtOrAfterReview: null, relation: 'unrelated_does_not_block' },
  { isSameTaskOrLineage: false, isSameTicket: false, isOwnerSharedMainSession: true, humanWaitCreatedAtOrAfterReview: false, relation: 'unrelated_does_not_block' },
];

export function evaluateReviewOwnerHumanWaitScope(facts) {
  const m = (expected, actual) => expected === null || expected === actual;
  const hit = REVIEW_OWNER_HUMAN_WAIT_SCOPE_TABLE.find((r) => (
    m(r.isSameTaskOrLineage, Boolean(facts.isSameTaskOrLineage))
    && m(r.isSameTicket, Boolean(facts.isSameTicket))
    && m(r.isOwnerSharedMainSession, Boolean(facts.isOwnerSharedMainSession))
    && m(r.humanWaitCreatedAtOrAfterReview, Boolean(facts.humanWaitCreatedAtOrAfterReview))
  ));
  return hit ? hit.relation : 'unrelated_does_not_block';
}

function hasAncestorTaskId(task, targetId, byId) {
  const visited = new Set();
  let cur = task;
  for (let i = 0; i < 16 && cur; i += 1) {
    const pid = String(cur.parentTaskId || '').trim();
    if (!pid || visited.has(pid)) return false;
    if (pid === targetId) return true;
    visited.add(pid);
    cur = byId.get(pid) || null;
  }
  return false;
}

/**
 * Resolves the active human-approval task on `task.currentOwner` when `task` is in
 * `ready_for_review` and the review owner is waiting on a human decision covering it.
 */
export function resolveReviewOwnerWaitingApproval(task, allTasks = []) {
  if (!task || task.archived || task.stage === 'closed' || !isTaskReadyForReview(task)) {
    return null;
  }
  const ownerKey = String(task.currentOwner || '').trim();
  if (!ownerKey) return null;
  const list = Array.isArray(allTasks) ? allTasks : [];
  const byId = new Map();
  for (const item of list) {
    if (item?.taskId) byId.set(item.taskId, item);
  }
  const reviewMs = Date.parse(task.updatedAt || task.createdAt || '') || 0;
  const ckptId = String(task.checkpoint?.checkpointId || '').trim();
  const wakePrefix = `review:${task.taskId}:${task.ownerEpoch ?? 0}:`;
  for (const ownerTask of list) {
    if (!ownerTask || ownerTask.archived || ownerTask.stage === 'closed') continue;
    if (ownerTask.agentKey !== ownerKey && ownerTask.currentOwner !== ownerKey) continue;
    if (!isHumanApprovalRequired(ownerTask)) continue;
    const approvalMs = Date.parse(ownerTask.pendingApproval?.createdAt || ownerTask.updatedAt || '') || 0;
    const consumedDelivery = Array.isArray(ownerTask.consumedDeliveryIds)
      && ownerTask.consumedDeliveryIds.some((cid) => (
        (ckptId && cid === ckptId) || String(cid || '').startsWith(wakePrefix)
      ));
    const relation = evaluateReviewOwnerHumanWaitScope({
      isSameTaskOrLineage: ownerTask.taskId === task.taskId || hasAncestorTaskId(task, ownerTask.taskId, byId),
      isSameTicket: Boolean(task.ticketId && ownerTask.ticketId === task.ticketId),
      isOwnerSharedMainSession: !ownerTask.parentTaskId && !ownerTask.subagentRole && ownerTask.agentKey === ownerKey,
      humanWaitCreatedAtOrAfterReview: consumedDelivery || (approvalMs > 0 && reviewMs > 0 && approvalMs >= reviewMs),
    });
    if (relation === 'blocks_review_wakeup') {
      const parsedOwner = parseAgentKeyIdentity(ownerKey);
      const ownerLabel = getAgentRoleDisplayName(ownerKey) || ownerKey;
      const ownerProjId = parsedOwner.projectId || (isCeoRole(ownerKey) ? 'global' : '');
      const ownerScopeType = isGlobalProjectId(ownerProjId) ? 'global' : 'workspace';
      const approvalId = String(ownerTask.pendingApproval?.approvalId || '').trim();
      return {
        ownerKey,
        ownerLabel,
        ownerTaskId: ownerTask.taskId,
        approvalId,
        ownerProjId,
        ownerScopeType,
        badgeText: '待你审批',
        hintText: `验收方 ${ownerLabel} 正在等你审批`,
      };
    }
  }
  return null;
}

/**
 * Pure declarative lookup of backend-projected `task.executionPhase` (zero client-side BFS or Chinese title heuristics).
 */
export function resolveExecutionPhase(task) {
  const phase = String(task?.executionPhase || '').trim().toLowerCase();
  return EXECUTION_PHASE_META[phase] || EXECUTION_PHASE_META.executing;
}
