/**
 * Single Authoritative Frontend Status Selector (唯一状态投影入口/出口).
 *
 * Guarantees strict conservation across ALL UI surfaces (Emergency Brake, Global Dashboard,
 * Project Cards, Agent Rows, Top Header Runtime Badge, Top Task Pill Bar):
 *   global.liveCount === sum(project.liveCount) === sum(agent.liveCount)
 * and a root task pill NEVER displays "已完成" while any descendant is still running/queued.
 */

const DEFAULT_GLOBAL_PROJECT_ID = ['gp', 'mvp'].join('-');
const DEFAULT_CEO_AGENT_KEY = [DEFAULT_GLOBAL_PROJECT_ID, 'ceo'].join(':');
const DEFAULT_GLOBAL_IMPLICIT_KEY = [DEFAULT_GLOBAL_PROJECT_ID, 'implicit'].join(':');

export function isLiveTaskStatus(status) {
  return status === 'running' || status === 'queued';
}

export function isActiveRunningStatus(status) {
  return status === 'created' || status === 'queued' || status === 'running';
}

export function isLiveSessionStatus(status) {
  return status === 'created' || status === 'queued' || status === 'running' || status === 'waiting' || status === 'blocked';
}

/**
 * Single authoritative frontend predicate for Design Mode panelist tasks.
 * Consumes backend typed `taskCategory === 'design_member'` with legacy `design:` fallback.
 */
export function isDesignMemberTask(t) {
  if (!t) return false;
  return t.taskCategory === 'design_member' || String(t.agentKey || '').startsWith('design:');
}

export function isAttentionTaskStatus(status) {
  return status === 'waiting' || status === 'blocked';
}

/**
 * Single authoritative frontend predicate: whether a task genuinely requires HUMAN approval/decision.
 * Internal agent-to-agent coordination (`requiresHuman === false`, or non-user-facing
 * `implicit`/`memory`/`reviewer` tasks without an explicit `requiresHuman === true` approval)
 * MUST return `false` and never render human approval dialogs or attention badges.
 */
export function isHumanApprovalRequired(t) {
  if (!t || !isAttentionTaskStatus(t.status)) return false;
  if (isDesignMemberTask(t)) return false;
  if (t.archived || t.subagentRole === 'reviewer' || t.subagentRole === 'auditor') return false;
  // Passive UI Invariant: display human approval ONLY when backend explicitly recorded
  // `pendingApproval.requiresHuman === true`. Never infer or fabricate from status/question.
  return t.pendingApproval?.requiresHuman === true;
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
  const st = String(task?.status || '').toLowerCase();
  return st === 'succeeded' || st === 'failed' || st === 'stopped' || st === 'cancelled' || st === 'closed';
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
      const { projectId } = attributeTaskScope(t, knownProjects, knownAgents);
      if (!projectTasks.has(projectId)) projectTasks.set(projectId, []);
      projectTasks.get(projectId).push(t);
    }
    const projectLive = new Map();
    const projectWaiting = new Map();
    for (const [pid, pInfo] of Object.entries(authoritativeProjection.projects)) {
      projectLive.set(pid, Number(pInfo?.liveCount || 0));
      projectWaiting.set(pid, Number(pInfo?.waitingCount || 0));
    }
    const agentLive = new Map();
    const agentWaiting = new Map();
    const agentActiveTasks = new Map();
    for (const [akey, aInfo] of Object.entries(authoritativeProjection.agents)) {
      agentLive.set(akey, Number(aInfo?.liveCount || 0));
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
      projectWaiting,
      projectTasks,
      agentLive,
      agentWaiting,
      agentActiveTasks,
      fromBackendProjection: true,
    };
  }

  const { knownProjects, knownAgents } = collectKnownScopes(globalProjects, workspaces);
  const projectLive = new Map();
  const projectWaiting = new Map();
  const projectTasks = new Map();
  const agentLive = new Map();
  const agentWaiting = new Map();
  const agentActiveTasks = new Map();
  let globalLiveCount = 0;
  let globalWaitingCount = 0;

  const parentsWithOpenChild = new Set();
  for (const t of allTasks || []) {
    if (!t || t.archived || isTerminalTaskStatus(t)) continue;
    if (t.parentTaskId) {
      parentsWithOpenChild.add(t.parentTaskId);
    }
  }

  for (const t of allTasks || []) {
    if (!t || t.archived) continue;
    if (isDesignMemberTask(t)) continue;
    const { projectId, agentKey } = attributeTaskScope(t, knownProjects, knownAgents);
    if (!projectTasks.has(projectId)) projectTasks.set(projectId, []);
    projectTasks.get(projectId).push(t);

    if (isTerminalTaskStatus(t)) continue;

    const live = isLiveTaskStatus(t.status);
    const wait = isAttentionTaskStatus(t.status);
    const role = roleFromAgentKey(agentKey);
    const isExplicitOrCeo = role === 'explicit' || role === 'ceo';
    const isWorkerOrPatrol = role === 'implicit' || role === 'patrol' || role === 'memory';
    const isReasoning = Boolean(t.activeLease) || t.runtimeStatus === 'busy';
    const waitingOnTimer = Boolean(t.waitingOnTimer) && !isReasoning;
    const delegatedExplicitNotReasoning = isExplicitOrCeo && parentsWithOpenChild.has(t.taskId) && !isReasoning;
    // Busy strictly means actively executing inference (request / response / tool execution).
    // Tasks parked waiting on a built-in timer are NOT busy.
    const countsAsLive = waitingOnTimer
      ? false
      : (isWorkerOrPatrol ? (live || isReasoning) : (live && !delegatedExplicitNotReasoning));

    if (countsAsLive) {
      globalLiveCount += 1;
      projectLive.set(projectId, (projectLive.get(projectId) || 0) + 1);
      agentLive.set(agentKey, (agentLive.get(agentKey) || 0) + 1);
      if (!agentActiveTasks.has(agentKey)) agentActiveTasks.set(agentKey, []);
      agentActiveTasks.get(agentKey).push(t);
    }
    const isHumanWait = isHumanApprovalRequired(t);
    if (isHumanWait) {
      // Strict User-Interaction Boundary: non-explicit agents (Implicit / Memory) NEVER
      // flash or interact directly with the user. Route all waiting/approval attention to
      // the root user-facing Explicit / CEO agent (`pendingApproval.originInitiator` or project Explicit/CEO).
      const rawOrigin = String(t?.pendingApproval?.originInitiator || t?.proxyAgent || '').trim();
      let attnAgent = agentKey;
      if (rawOrigin && knownAgents.has(rawOrigin)) {
        attnAgent = rawOrigin;
      }
      const attnProjRaw = projectIdFromAgentKey(attnAgent) || projectId;
      const attnProj = knownProjects.has(attnProjRaw) ? attnProjRaw : projectId;
      const attnRole = roleFromAgentKey(attnAgent);
      if (attnRole !== 'ceo' && attnRole !== 'explicit') {
        const expCandidate = [attnProj, 'explicit'].join(':');
        const ceoCandidate = [attnProj, 'ceo'].join(':');
        if (knownAgents.has(expCandidate)) attnAgent = expCandidate;
        else if (knownAgents.has(ceoCandidate)) attnAgent = ceoCandidate;
        else attnAgent = DEFAULT_CEO_AGENT_KEY;
      }
      const finalAttnProj = knownProjects.has(projectIdFromAgentKey(attnAgent))
        ? projectIdFromAgentKey(attnAgent)
        : attnProj;
      globalWaitingCount += 1;
      projectWaiting.set(finalAttnProj, (projectWaiting.get(finalAttnProj) || 0) + 1);
      agentWaiting.set(attnAgent, (agentWaiting.get(attnAgent) || 0) + 1);
      if (!agentActiveTasks.has(attnAgent)) agentActiveTasks.set(attnAgent, []);
      if (!agentActiveTasks.get(attnAgent).includes(t)) {
        agentActiveTasks.get(attnAgent).push(t);
      }
    }
  }

  const activeProjectIds = new Set();
  for (const [pid, cnt] of projectLive.entries()) {
    if (cnt > 0) activeProjectIds.add(pid);
  }
  // Also include any project whose Explicit, Implicit, Patrol, or Memory agent reports
  // runtimeStatus === 'busy' so sidebar badges and top active-project count always agree.
  for (const p of globalProjects || []) {
    if (p?.id && (p.agents || []).some((a) => a?.runtimeStatus === 'busy')) {
      activeProjectIds.add(p.id);
    }
  }
  for (const w of workspaces || []) {
    for (const p of w?.projects || []) {
      if (p?.id && (p.agents || []).some((a) => a?.runtimeStatus === 'busy')) {
        activeProjectIds.add(p.id);
      }
    }
  }
  const activeProjectCount = activeProjectIds.size;

  return {
    globalLiveCount,
    activeProjectCount,
    globalWaitingCount,
    projectLive,
    projectWaiting,
    projectTasks,
    agentLive,
    agentWaiting,
    agentActiveTasks,
  };
}

export function selectProjectStatus(snap, projId) {
  const liveCount = snap.projectLive.get(projId) || 0;
  const waitingCount = snap.projectWaiting.get(projId) || 0;
  const isBusy = liveCount > 0 || waitingCount > 0;
  return {
    liveCount,
    waitingCount,
    isBusy,
    tasks: snap.projectTasks.get(projId) || [],
  };
}

export function selectAgentStatus(snap, agent) {
  const key = agent?.key || '';
  const liveCount = snap.agentLive.get(key) || 0;
  const waitingCount = snap.agentWaiting.get(key) || 0;
  const runtimeStatus = liveCount > 0 ? 'busy' : 'idle';
  const isSingleSession = agent?.role === 'ceo' || agent?.role === 'explicit';
  const shortLabel = liveCount > 0 && waitingCount > 0
    ? (isSingleSession ? `忙碌 · 待审 ${waitingCount}` : `忙碌 ${liveCount} · 待审 ${waitingCount}`)
    : (liveCount > 0
      ? (isSingleSession ? '忙碌' : `忙碌 (${liveCount})`)
      : (waitingCount > 0 ? `待审 (${waitingCount})` : '空闲'));
  const headerLabel = liveCount > 0 && waitingCount > 0
    ? (isSingleSession ? `忙碌 (BUSY · 待审 ${waitingCount})` : `忙碌 (BUSY · ${liveCount} / 待审 ${waitingCount})`)
    : (liveCount > 0
      ? (isSingleSession ? '忙碌 (BUSY)' : `忙碌 (BUSY · ${liveCount})`)
      : (waitingCount > 0 ? `待审 (WAITING · ${waitingCount})` : '空闲 (IDLE)'));
  const activeTasks = (snap.agentActiveTasks.get(key) || []).slice().sort((x, y) => {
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
      ? (rootTask.status === 'blocked' || waitingChildren.some((d) => d.status === 'blocked') ? 'blocked' : 'waiting')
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
  if (String(task.status || '').toLowerCase() === 'failed') return true;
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
  if (role === 'planner' || stage === 'planning') {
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
  if (liveDesc.some((d) => String(d.subagentRole || '').toLowerCase() === 'planner' || String(d.stage || '').toLowerCase() === 'planning')) {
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
