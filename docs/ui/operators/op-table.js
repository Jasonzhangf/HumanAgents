/**
 * Pure Table-Driven UI Operation & Status Operator (`OP_UI_META[op]` + `*_STATUS_META`).
 *
 * Single frontend source of truth:
 * - Backend FSM operators (`enabled_*_operations`) emit `entity.availableOperations = [{ op, enabled, reason? }]`.
 * - Frontend views declare static display tables (`OP_UI_META` / `*_STATUS_META`) and call
 *   `isOpEnabled` / `renderOpButtons` / `resolveStatusMeta` / `isTaskLive` / `isBugClosed` / `isTicketDone`
 *   — zero hand-written `['created', 'queued', ...].includes(...)` UI branching.
 */

import { hydrateShellGrammarFromSchema } from './shell-tool.js';
import { hydrateProviderDefaultsFromBackend } from './provider-kind-table.js';

export function findOpEntry(entity, opName) {
  const ops = entity?.availableOperations;
  if (!Array.isArray(ops)) return null;
  return ops.find((o) => o && o.op === opName) || null;
}

export function isOpEnabled(entity, opName) {
  const entry = findOpEntry(entity, opName);
  return Boolean(entry && entry.enabled === true);
}

export function getOpDisabledReason(entity, opName) {
  const entry = findOpEntry(entity, opName);
  if (!entry || entry.enabled === true) return '';
  return String(entry.reason || '');
}

export function esc(val) {
  return String(val ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

export const escapeAttr = esc;

/**
 * Renders action buttons strictly by looking up `entity.availableOperations` against a static UI table.
 * Each entry in `uiTable` supports:
 *   { op, label, cls?, id?, title?, attrs?, showDisabled?, disabled? }
 */
export function renderOpButtons(entity, uiTable = []) {
  const html = [];
  for (const spec of uiTable) {
    if (!spec || !spec.op) continue;
    const entry = findOpEntry(entity, spec.op);
    const enabled = entry ? entry.enabled === true : false;
    if (!enabled && !spec.showDisabled) continue;
    const reason = !enabled ? String(entry?.reason || '') : '';
    const isDisabled = !enabled || Boolean(spec.disabled);
    const cls = spec.cls || 'subtle-btn';
    const idAttr = spec.id ? ` id="${escapeAttr(spec.id)}"` : '';
    const titleVal = reason || spec.title || '';
    const titleAttr = titleVal ? ` title="${escapeAttr(titleVal)}"` : '';
    const extraAttrs = spec.attrs ? ` ${spec.attrs}` : '';
    html.push(
      `<button type="button" class="${escapeAttr(cls)}"${idAttr}${extraAttrs}${isDisabled ? ' disabled' : ''}${titleAttr}>${escapeAttr(spec.label)}</button>`
    );
  }
  return html.join('');
}

/**
 * Pure declarative status-to-display table lookup (Fail-Visible on unknown status).
 */
export function resolveStatusMeta(status, table) {
  if (status && table && Object.prototype.hasOwnProperty.call(table, status)) {
    return table[status];
  }
  const raw = status == null || status === '' ? 'empty' : String(status);
  return {
    dot: '<span class="step-dot fail"></span>',
    borderClass: 'failed',
    terminalLabel: `⚠ 未知状态 (${raw})`,
    cardCls: 'idle',
    unknown: true,
  };
}

function statusOf(entityOrStatus) {
  if (entityOrStatus && typeof entityOrStatus === 'object') {
    return String(entityOrStatus.status || '');
  }
  return String(entityOrStatus || '');
}

// @table:ui object=Task kind=task_status_meta module=ui
export const TASK_STATUS_META = Object.freeze({
  running: {
    dot: '<span class="pulse-dot"></span>',
    borderClass: 'active-run',
    terminalLabel: '运行中',
    cardCls: 'live',
    debugCls: 'running',
    shortLabel: '运行',
    sidebarLabel: '忙碌',
    trackCls: 'track-running',
    trackText: '运行中',
    headerText: '运行中',
    headerCls: 'is-running',
    priorityHint: null,
    activeRun: true,
    queued: false,
    live: true,
    liveOrReview: true,
    waitingOrBlocked: false,
    reopenable: false,
    terminal: false,
    modelSwitchable: false,
  },
  queued: {
    dot: '<span class="step-dot"></span>',
    borderClass: '',
    terminalLabel: '排队中',
    cardCls: 'live',
    debugCls: 'queued',
    shortLabel: '排队',
    sidebarLabel: '排队中',
    trackCls: 'track-muted',
    trackText: '○ 排队中',
    headerText: '排队中',
    headerCls: 'is-queued',
    priorityHint: null,
    activeRun: true,
    queued: true,
    live: true,
    liveOrReview: true,
    waitingOrBlocked: false,
    reopenable: false,
    terminal: false,
    modelSwitchable: false,
  },
  created: {
    dot: '<span class="step-dot"></span>',
    borderClass: '',
    terminalLabel: '已创建',
    cardCls: 'live',
    debugCls: 'queued',
    shortLabel: '待跑',
    sidebarLabel: '待启动',
    trackCls: 'track-muted',
    trackText: '○ 待执行',
    headerText: '待执行',
    headerCls: 'is-queued',
    priorityHint: null,
    activeRun: true,
    queued: false,
    live: true,
    liveOrReview: true,
    waitingOrBlocked: false,
    reopenable: false,
    terminal: false,
    modelSwitchable: true,
  },
  waiting: {
    dot: '<span class="step-dot"></span>',
    borderClass: '',
    terminalLabel: '等待确认',
    cardCls: 'idle',
    debugCls: 'waiting',
    shortLabel: '待审',
    sidebarLabel: '待审批',
    sidebarInternalLabel: '待命中',
    trackCls: 'track-waiting',
    trackText: '⏳ 等待输入',
    internalTrackCls: 'track-muted',
    internalTrackText: '⇄ 内部协调中',
    headerText: '等待输入',
    headerCls: 'is-waiting',
    priorityHint: null,
    activeRun: false,
    queued: false,
    live: true,
    liveOrReview: true,
    waitingOrBlocked: true,
    reopenable: false,
    terminal: false,
    modelSwitchable: true,
  },
  blocked: {
    dot: '<span class="step-dot fail"></span>',
    borderClass: 'failed',
    terminalLabel: '已阻塞',
    cardCls: 'fail',
    debugCls: 'waiting',
    shortLabel: '待审',
    sidebarLabel: '受阻待审',
    trackCls: 'track-blocked',
    trackText: '⚠ 受阻 (Blocked)',
    internalTrackCls: 'track-muted',
    internalTrackText: '⇄ 内部协调中',
    headerText: '受阻',
    headerCls: 'is-blocked',
    priorityHint: 'P0',
    activeRun: false,
    queued: false,
    live: true,
    liveOrReview: true,
    waitingOrBlocked: true,
    reopenable: false,
    terminal: false,
    modelSwitchable: true,
  },
  ready_for_review: {
    dot: '<span class="step-dot ok"></span>',
    borderClass: '',
    terminalLabel: '✓ 已交回待验收',
    cardCls: 'idle',
    debugCls: 'waiting',
    shortLabel: '待验',
    sidebarLabel: '待验收',
    trackCls: 'track-waiting',
    trackText: '◎ 待 Agent 验收',
    headerText: '待验收',
    headerCls: 'is-waiting',
    priorityHint: null,
    activeRun: false,
    queued: false,
    live: false,
    liveOrReview: true,
    waitingOrBlocked: false,
    reopenable: false,
    terminal: false,
    modelSwitchable: false,
  },
  succeeded: {
    dot: '<span class="step-dot ok"></span>',
    borderClass: 'succeeded',
    terminalLabel: '✓ 已完成',
    cardCls: 'done',
    debugCls: 'ok',
    shortLabel: '完成',
    sidebarLabel: '已完成',
    trackCls: 'track-done',
    trackText: '✓ 已完成',
    headerText: '已完成',
    headerCls: 'is-done',
    priorityHint: null,
    activeRun: false,
    queued: false,
    live: false,
    liveOrReview: false,
    waitingOrBlocked: false,
    reopenable: false,
    terminal: true,
    modelSwitchable: true,
  },
  failed: {
    dot: '<span class="step-dot fail"></span>',
    borderClass: 'failed',
    terminalLabel: '✕ 已失败',
    cardCls: 'fail',
    debugCls: 'fail',
    shortLabel: '失败',
    sidebarLabel: '已失败',
    trackCls: 'track-failed',
    trackText: '✕ 已失败',
    headerText: '已失败',
    headerCls: 'is-failed',
    priorityHint: 'P1',
    activeRun: false,
    queued: false,
    live: false,
    liveOrReview: false,
    waitingOrBlocked: false,
    reopenable: true,
    terminal: true,
    modelSwitchable: true,
  },
  stopped: {
    dot: '<span class="step-dot"></span>',
    borderClass: '',
    terminalLabel: '■ 已停止',
    cardCls: 'idle',
    debugCls: 'muted',
    shortLabel: '已停',
    sidebarLabel: '已停止',
    trackCls: 'track-muted',
    trackText: '■ 已停止',
    headerText: '已停止',
    headerCls: 'is-stopped',
    priorityHint: null,
    activeRun: false,
    queued: false,
    live: false,
    liveOrReview: false,
    waitingOrBlocked: false,
    reopenable: true,
    terminal: true,
    modelSwitchable: true,
  },
});

// @table:ui object=CircuitBreaker kind=circuit_status_meta module=ui
const CIRCUIT_STATUS_META = Object.freeze({
  healthy:   { label: '健康',     color: '#4ade80', border: 'rgba(74,222,128,0.4)' },
  degraded:  { label: '降级',     color: '#fbbf24', border: 'rgba(251,191,36,0.4)' },
  open:      { label: '熔断',     color: '#f87171', border: 'rgba(248,113,113,0.45)' },
  half_open: { label: '半开探测', color: '#38bdf8', border: 'rgba(56,189,248,0.4)' },
  closed:    { label: '正常',     color: '#34d399', border: 'rgba(52,211,153,0.35)' },
  unknown:   { label: '待探测',   color: '',        border: '', muted: true },
});

// @table:ui object=Bug kind=bug_status_meta module=ui
export const BUG_STATUS_META = Object.freeze({
  open:        { pending: true,  closed: false, label: '待处理' },
  reopened:    { pending: true,  closed: false, label: '已重开' },
  in_progress: { pending: false, closed: false, label: '处理中' },
  resolved:    { pending: false, closed: true,  label: '已解决' },
  closed:      { pending: false, closed: true,  label: '已关闭' },
});

// @table:ui object=Ticket kind=ticket_status_meta module=ui
export const TICKET_STATUS_META = Object.freeze({
  open:        { done: false, failed: false, cardCls: 'live', label: '待处理', badgeCls: 'track-waiting' },
  triaged:     { done: false, failed: false, cardCls: 'idle', label: '已分诊', badgeCls: 'track-muted' },
  in_progress: { done: false, failed: false, cardCls: 'live', label: '进行中', badgeCls: 'track-running' },
  blocked:     { done: false, failed: true,  cardCls: 'fail', label: '受阻',   badgeCls: 'track-blocked' },
  failed:      { done: false, failed: true,  cardCls: 'fail', label: '失败',   badgeCls: 'track-failed' },
  rejected:    { done: true,  failed: true,  cardCls: 'fail', label: '已驳回', badgeCls: 'track-failed' },
  resolved:    { done: true,  failed: false, cardCls: 'done', label: '已解决', badgeCls: 'track-done' },
  closed:      { done: true,  failed: false, cardCls: 'done', label: '已关闭', badgeCls: 'track-muted' },
  succeeded:   { done: true,  failed: false, cardCls: 'done', label: '已完成', badgeCls: 'track-done' },
});

// @table:ui object=PlanStep kind=plan_step_status_meta module=ui
const PLAN_STEP_STATUS_META = Object.freeze({
  pending:     { openOnTerminal: true,  inProgress: false, icon: '<span class="plan-icon pending" aria-label="待执行">○</span>', badge: '' },
  in_progress: { openOnTerminal: true,  inProgress: true,  icon: '<span class="plan-icon spinner" aria-label="执行中"><i></i><i></i><i></i><i></i></span>', badge: '' },
  edited:      { openOnTerminal: true,  inProgress: false, icon: '<span class="plan-icon pending" aria-label="待执行">○</span>', badge: '' },
  done:        { openOnTerminal: false, inProgress: false, icon: '<span class="plan-icon done" aria-label="已完成">✓</span>', badge: '' },
  skipped:     { openOnTerminal: false, inProgress: false, icon: '<span class="plan-icon removed" aria-label="任务已结束">–</span>', badge: '<span class="plan-tag removed">已结束</span>' },
  removed:     { openOnTerminal: false, inProgress: false, icon: '<span class="plan-icon removed" aria-label="已移除">×</span>', badge: '<span class="plan-tag removed">已移除</span>' },
  failed:      { openOnTerminal: false, inProgress: false, icon: '<span class="plan-icon failed" aria-label="失败">!</span>', badge: '' },
});

// @table:ui object=Approval kind=approval_item_meta module=ui
const APPROVAL_ITEM_META = Object.freeze({
  permission: { category: 'permission', label: '权限申请' },
  decision:   { category: 'decision',   label: '方案裁决' },
  feedback:   { category: 'task',       label: '任务确认' },
  task:       { category: 'task',       label: '任务确认' },
});

export function classifyApprovalItemKind(item) {
  const key = String(item?.kind || '').trim().toLowerCase();
  return APPROVAL_ITEM_META[key]?.category || APPROVAL_ITEM_META.task.category;
}

// @table:ui object=AgentRole kind=agent_role_meta module=ui
const AGENT_ROLE_META = Object.freeze({
  ceo:      Object.freeze({ shortLabel: 'CEO',  isUserFacing: true,  isUserFacingSession: true,  isSingleSession: true,  pinnedModel: false }),
  explicit: Object.freeze({ shortLabel: '显式', isUserFacing: true,  isUserFacingSession: true,  isSingleSession: true,  pinnedModel: false }),
  implicit: Object.freeze({ shortLabel: '隐式', isUserFacing: false, isUserFacingSession: false, isSingleSession: false, pinnedModel: false }),
  auditor:  Object.freeze({ shortLabel: '审计', isUserFacing: false, isUserFacingSession: true,  isSingleSession: false, pinnedModel: true }),
  memory:   Object.freeze({ shortLabel: '记忆', isUserFacing: false, isUserFacingSession: false, isSingleSession: false, pinnedModel: false }),
  reviewer: Object.freeze({ shortLabel: '审查', isUserFacing: false, isUserFacingSession: false, isSingleSession: false, pinnedModel: false }),
  patrol:   Object.freeze({ shortLabel: '巡检', isUserFacing: false, isUserFacingSession: false, isSingleSession: false, pinnedModel: false }),
});

function roleKeyOf(agentOrRole) {
  if (!agentOrRole) return '';
  if (typeof agentOrRole === 'string') return agentOrRole.trim().toLowerCase();
  return String(agentOrRole.role || agentOrRole.ownerRole || '').trim().toLowerCase();
}

function resolveAgentRoleMeta(agentOrRole) {
  const key = roleKeyOf(agentOrRole);
  return AGENT_ROLE_META[key] || AGENT_ROLE_META.memory;
}

export function isUserFacingAgent(agentOrRole) {
  return Boolean(AGENT_ROLE_META[roleKeyOf(agentOrRole)]?.isUserFacing);
}

export function isUserFacingSessionAgent(agentOrRole) {
  return Boolean(AGENT_ROLE_META[roleKeyOf(agentOrRole)]?.isUserFacingSession);
}

export function isSingleSessionAgent(agentOrRole) {
  return Boolean(AGENT_ROLE_META[roleKeyOf(agentOrRole)]?.isSingleSession);
}

export function isPinnedModelAgent(agentOrRole) {
  return Boolean(AGENT_ROLE_META[roleKeyOf(agentOrRole)]?.pinnedModel);
}

export function resolveAgentRoleShortLabel(agentOrRole) {
  return resolveAgentRoleMeta(agentOrRole).shortLabel;
}

// @table:ui object=ClusterRole kind=cluster_role_meta module=ui
const CLUSTER_ROLE_META = Object.freeze({
  active_ceo:      Object.freeze({ isActiveCeo: true,  label: '全局主节点', shortLabel: '主节点' }),
  local_president: Object.freeze({ isActiveCeo: false, label: '本地节点',   shortLabel: '本地节点' }),
});

export function resolveClusterRoleMeta(roleOrCluster) {
  const key = typeof roleOrCluster === 'string'
    ? roleOrCluster.trim().toLowerCase()
    : String(roleOrCluster?.role || '').trim().toLowerCase();
  return CLUSTER_ROLE_META[key] || null;
}

export function resolveClusterRoleLabel(roleOrCluster, { short = false, emptyOnUnknown = false } = {}) {
  const meta = resolveClusterRoleMeta(roleOrCluster);
  if (!meta) return emptyOnUnknown ? '' : CLUSTER_ROLE_META.local_president.label;
  return short ? meta.shortLabel : meta.label;
}

// @table:ui object=RoleScope kind=role_visibility_meta module=ui
const ROLE_VISIBILITY_META = Object.freeze({
  ceo:      { canSeeForeignProjects: true,  canRouteCrossProject: true,  canQueryForeignProjectScope: true,  crossProjectCoordPolicy: 'unrestricted' },
  explicit: { canSeeForeignProjects: false, canRouteCrossProject: false, canQueryForeignProjectScope: false, crossProjectCoordPolicy: 'resource_conflict_or_explicit_user_request_only' },
  implicit: { canSeeForeignProjects: false, canRouteCrossProject: false, canQueryForeignProjectScope: false, crossProjectCoordPolicy: 'forbidden' },
  memory:   { canSeeForeignProjects: false, canRouteCrossProject: false, canQueryForeignProjectScope: false, crossProjectCoordPolicy: 'forbidden' },
  patrol:   { canSeeForeignProjects: false, canRouteCrossProject: false, canQueryForeignProjectScope: false, crossProjectCoordPolicy: 'forbidden' },
  auditor:  { canSeeForeignProjects: false, canRouteCrossProject: false, canQueryForeignProjectScope: false, crossProjectCoordPolicy: 'forbidden' },
});

function lookupRoleVisibilityMeta(role) {
  const key = String(role || '').toLowerCase();
  return liveSchemaTables.roleVisibility[key] || ROLE_VISIBILITY_META[key] || ROLE_VISIBILITY_META.implicit;
}

export function isCrossProjectScopeAgent(agent) {
  if (typeof agent?.canQueryForeignProjectScope === 'boolean') {
    return agent.canQueryForeignProjectScope;
  }
  if (typeof agent?.canSeeForeignProjects === 'boolean') {
    return agent.canSeeForeignProjects;
  }
  const meta = lookupRoleVisibilityMeta(agent?.role);
  return Boolean(meta.canQueryForeignProjectScope ?? meta.canSeeForeignProjects);
}

/**
 * Single authoritative Design query scope projection consumer.
 * Consumes backend-projected `agent.designQueryProjectId` when present; otherwise
 * falls back to backend-hydrated `roleVisibility` scope metadata.
 */
export function resolveDesignQueryScope(agent, fallbackProjectId = '') {
  if (typeof agent?.designQueryProjectId === 'string') {
    return agent.designQueryProjectId;
  }
  if (isCrossProjectScopeAgent(agent)) {
    return '';
  }
  return String(fallbackProjectId || '');
}

function taskStatusEntry(taskOrStatus) {
  const st = statusOf(taskOrStatus);
  return liveSchemaTables.taskStatuses[st] || TASK_STATUS_META[st] || null;
}

function bugStatusEntry(bugOrStatus) {
  const st = statusOf(bugOrStatus).toLowerCase();
  return liveSchemaTables.bugStatuses[st] || BUG_STATUS_META[st] || null;
}

function ticketStatusEntry(ticketOrStatus) {
  const st = statusOf(ticketOrStatus).toLowerCase();
  return liveSchemaTables.ticketStatuses[st] || TICKET_STATUS_META[st] || null;
}

export function isTaskActiveRun(taskOrStatus) {
  return Boolean(taskStatusEntry(taskOrStatus)?.activeRun);
}

export function isTaskQueued(taskOrStatus) {
  return Boolean(taskStatusEntry(taskOrStatus)?.queued);
}

export function isTaskLive(taskOrStatus) {
  return Boolean(taskStatusEntry(taskOrStatus)?.live);
}

export function isTaskLiveOrReview(taskOrStatus) {
  return Boolean(taskStatusEntry(taskOrStatus)?.liveOrReview);
}

export function isTaskWaitingOrBlocked(taskOrStatus) {
  return Boolean(taskStatusEntry(taskOrStatus)?.waitingOrBlocked);
}

export function isTaskReopenable(taskOrStatus) {
  return Boolean(taskStatusEntry(taskOrStatus)?.reopenable);
}

export function canSwitchTaskModel(task) {
  return isOpEnabled(task, 'switch_model');
}

export function resolveTaskCardStatusClass(taskOrStatus) {
  return taskStatusEntry(taskOrStatus)?.cardCls || 'idle';
}

export function isBugClosed(bugOrStatus) {
  return Boolean(bugStatusEntry(bugOrStatus)?.closed);
}

export function isBugPending(bugOrStatus) {
  return Boolean(bugStatusEntry(bugOrStatus)?.pending);
}

export function isBugDispatchable(bug) {
  return isOpEnabled(bug, 'dispatch_ticket');
}

export function resolveBugStatusLabel(bugOrStatus) {
  const st = statusOf(bugOrStatus).toLowerCase();
  return bugStatusEntry(st)?.label || st || '待处理';
}

export function isTicketDone(ticketOrStatus) {
  return Boolean(ticketStatusEntry(ticketOrStatus)?.done);
}

export function isTicketFailed(ticketOrStatus) {
  return Boolean(ticketStatusEntry(ticketOrStatus)?.failed);
}

export function resolveTicketCardClass(ticketOrStatus) {
  return ticketStatusEntry(ticketOrStatus)?.cardCls || 'idle';
}

export function resolveTicketStatusBadge(ticketOrStatus) {
  const st = statusOf(ticketOrStatus).toLowerCase();
  const row = ticketStatusEntry(st);
  if (row) return [row.label, row.badgeCls];
  return [st || '待处理', 'track-muted'];
}

export function isPlanStepInProgress(stepOrStatus) {
  return Boolean(PLAN_STEP_STATUS_META[statusOf(stepOrStatus)]?.inProgress);
}

export function resolvePlanStepStatus(rawStatus, isTerminalTask, terminalSucceeded) {
  const raw = String(rawStatus || 'pending');
  if (isTerminalTask && PLAN_STEP_STATUS_META[raw]?.openOnTerminal) {
    return terminalSucceeded ? 'done' : 'skipped';
  }
  return raw;
}

// @table:protocols object=DesignStatus module=ui_op_table
export const DESIGN_STATUS_META = Object.freeze({
  running:          { running: true,  waitingHuman: false, active: true,  cls: 'is-running', dot: '<span class="pulse-dot"></span>',       label: 'Design 运行中',  btnText: '查看进度 →' },
  paused_for_human: { running: false, waitingHuman: true,  active: true,  cls: 'is-waiting', dot: '<span class="step-dot"></span>',        label: '等待人类介入',   btnText: '介入讨论 →' },
  ready:            { running: false, waitingHuman: true,  active: true,  cls: 'is-ready',   dot: '<span class="step-dot"></span>',        label: '已建群 · 待启动', btnText: '进入 Design →' },
  approved:         { running: false, waitingHuman: false, active: false, cls: 'is-done',    dot: '<span class="step-dot ok"></span>',     label: '已完成 · 已定稿', btnText: '查看方案 →' },
  completed:        { running: false, waitingHuman: false, active: false, cls: 'is-done',    dot: '<span class="step-dot"></span>',        label: '已结束',         btnText: '查看方案 →' },
  failed:           { running: false, waitingHuman: false, active: false, cls: 'is-failed',  dot: '<span class="step-dot fail"></span>',   label: '已失败停机',     btnText: '查看详情 →' },
  stopped:          { running: false, waitingHuman: false, active: false, cls: 'is-done',    dot: '<span class="step-dot"></span>',        label: '已停止',         btnText: '查看方案 →' },
  rejected:         { running: false, waitingHuman: false, active: false, cls: 'is-failed',  dot: '<span class="step-dot fail"></span>',   label: '已驳回',         btnText: '查看详情 →' },
  cancelled:        { running: false, waitingHuman: false, active: false, cls: 'is-done',    dot: '<span class="step-dot"></span>',        label: '已取消',         btnText: '查看方案 →' },
  closed:           { running: false, waitingHuman: false, active: false, cls: 'is-done',    dot: '<span class="step-dot"></span>',        label: '已关闭',         btnText: '查看方案 →' },
});

// @table:ui object=Memory kind=memory_status_meta module=ui
export const MEMORY_STATUS_META = Object.freeze({
  pending:  { pending: true,  approved: false, rejected: false, label: '待审批', badgeCls: 'is-waiting' },
  revising: { pending: true,  approved: false, rejected: false, label: '修订中', badgeCls: 'is-waiting' },
  approved: { pending: false, approved: true,  rejected: false, label: '已通过', badgeCls: 'is-done' },
  rejected: { pending: false, approved: false, rejected: true,  label: '已驳回', badgeCls: 'is-failed' },
});

const liveSchemaTables = {
  hydrated: false,
  taskStatuses: { ...TASK_STATUS_META },
  bugStatuses: { ...BUG_STATUS_META },
  ticketStatuses: { ...TICKET_STATUS_META },
  designStatuses: { ...DESIGN_STATUS_META },
  memoryStatuses: { ...MEMORY_STATUS_META },
  roleVisibility: { ...ROLE_VISIBILITY_META },
  sliceContracts: {},
};

/**
 * Hydrate frontend status tables directly from backend `GET /api/system/ui-schema`
 * so backend FSM definitions remain the single source of truth.
 */
export function hydrateUiSchemaFromBackend(schema) {
  if (!schema || typeof schema !== 'object') return false;
  const mergeMap = (target, incoming) => {
    if (!incoming || typeof incoming !== 'object') return;
    for (const [k, v] of Object.entries(incoming)) {
      if (v && typeof v === 'object') {
        target[k] = { ...(target[k] || {}), ...v };
      }
    }
  };
  mergeMap(liveSchemaTables.taskStatuses, schema.taskStatuses);
  mergeMap(liveSchemaTables.bugStatuses, schema.bugStatuses);
  mergeMap(liveSchemaTables.ticketStatuses, schema.ticketStatuses);
  mergeMap(liveSchemaTables.designStatuses, schema.designStatuses);
  mergeMap(liveSchemaTables.memoryStatuses, schema.memoryStatuses);
  mergeMap(liveSchemaTables.roleVisibility, schema.roleVisibility);
  if (schema.sliceContracts && typeof schema.sliceContracts === 'object') {
    liveSchemaTables.sliceContracts = { ...schema.sliceContracts };
  }
  if (schema.shellGrammar) {
    hydrateShellGrammarFromSchema(schema.shellGrammar);
  }
  if (schema.providerDefaults) {
    hydrateProviderDefaultsFromBackend(schema.providerDefaults);
  }
  liveSchemaTables.hydrated = true;
  return true;
}

export function isTaskStatus(taskOrStatus, expected) {
  return statusOf(taskOrStatus) === expected;
}

export function isTaskRunning(taskOrStatus) {
  return statusOf(taskOrStatus) === 'running';
}

export function isTaskCreated(taskOrStatus) {
  return statusOf(taskOrStatus) === 'created';
}

export function isTaskBlocked(taskOrStatus) {
  return statusOf(taskOrStatus) === 'blocked';
}

export function isTaskWaiting(taskOrStatus) {
  return statusOf(taskOrStatus) === 'waiting';
}

export function isTaskReadyForReview(taskOrStatus) {
  return statusOf(taskOrStatus) === 'ready_for_review';
}

export function isTaskSucceeded(taskOrStatus) {
  const st = statusOf(taskOrStatus);
  return st === 'succeeded' || st === 'completed';
}

export function isTaskFailed(taskOrStatus) {
  return statusOf(taskOrStatus) === 'failed';
}

export function isTaskStopped(taskOrStatus) {
  return statusOf(taskOrStatus) === 'stopped';
}

export function isTaskTerminal(taskOrStatus) {
  return Boolean(liveSchemaTables.taskStatuses[statusOf(taskOrStatus)]?.terminal);
}

export function resolveDesignStatusDisplay(designOrStatus) {
  const st = statusOf(designOrStatus);
  const entry = liveSchemaTables.designStatuses[st] || DESIGN_STATUS_META[st];
  if (entry) return entry;
  return {
    running: false,
    waitingHuman: false,
    active: false,
    cls: 'is-done',
    dot: '<span class="step-dot"></span>',
    label: st ? `已结束 (${st})` : '已结束',
    btnText: '查看方案 →',
  };
}

export function isDesignRunning(designOrStatus) {
  const st = statusOf(designOrStatus);
  return Boolean((liveSchemaTables.designStatuses[st] || DESIGN_STATUS_META[st])?.running);
}

export function isDesignWaitingHuman(designOrStatus) {
  const st = statusOf(designOrStatus);
  return Boolean((liveSchemaTables.designStatuses[st] || DESIGN_STATUS_META[st])?.waitingHuman);
}

export function isDesignStatus(designOrStatus, expected) {
  return statusOf(designOrStatus) === expected;
}

export function isBugInProgress(bugOrStatus) {
  return statusOf(bugOrStatus) === 'in_progress';
}

// @table:ui object=SystemPermission kind=permission_status_meta module=ui
const SYSTEM_PERMISSION_STATUS_META = Object.freeze({
  granted:     { granted: true,  label: '已授权' },
  unavailable: { granted: false, label: '未就绪' },
  denied:      { granted: false, label: '未授权' },
  missing:     { granted: false, label: '未授权' },
});

export function resolveSystemPermissionMeta(itemOrStatus) {
  const st = statusOf(itemOrStatus);
  return SYSTEM_PERMISSION_STATUS_META[st] || { granted: false, label: '未授权' };
}

export function isSystemPermissionGranted(itemOrStatus) {
  return Boolean(resolveSystemPermissionMeta(itemOrStatus).granted);
}

// @table:ui object=RemoteDispatch kind=remote_dispatch_status_meta module=ui
const REMOTE_DISPATCH_STATUS_META = Object.freeze({
  completed: { label: '已完成', pillCls: 'muted' },
  blocked:   { label: '受阻',   pillCls: 'warn'  },
  accepted:  { label: '执行中', pillCls: 'muted' },
});

export function resolveRemoteDispatchMeta(itemOrStatus) {
  const st = statusOf(itemOrStatus);
  return REMOTE_DISPATCH_STATUS_META[st] || { label: '已派发', pillCls: 'muted' };
}

// @table:ui object=QrSession kind=qr_session_status_meta module=ui
const QR_SESSION_STATUS_META = Object.freeze({
  waiting_scan: { waitingScan: true,  polling: true,  scanned: false, failed: false },
  starting:     { waitingScan: false, polling: true,  scanned: false, failed: false },
  scanned:      { waitingScan: false, polling: false, scanned: true,  failed: false },
  error:        { waitingScan: false, polling: false, scanned: false, failed: true  },
});

export function resolveQrSessionMeta(qrOrStatus) {
  const st = statusOf(qrOrStatus);
  return QR_SESSION_STATUS_META[st] || { waitingScan: false, polling: false, scanned: false, failed: false };
}

// @table:ui object=HealthReport kind=health_report_status_meta module=ui
const HEALTH_REPORT_STATUS_META = Object.freeze({
  critical: { critical: true,  warning: false, borderStyle: 'border-color:rgba(248,113,113,0.55);', color: '#f87171' },
  warning:  { critical: false, warning: true,  borderStyle: 'border-color:rgba(251,191,36,0.5);',   color: '#fbbf24' },
  ok:       { critical: false, warning: false, borderStyle: '',                                      color: '#4ade80' },
});

export function resolveHealthReportMeta(reportOrStatus) {
  const st = statusOf(reportOrStatus);
  return HEALTH_REPORT_STATUS_META[st] || HEALTH_REPORT_STATUS_META.ok;
}

export function resolveTaskStatusMeta(taskOrStatus) {
  const st = statusOf(taskOrStatus);
  return liveSchemaTables.taskStatuses[st] || TASK_STATUS_META[st] || null;
}

export function resolveDebugStatusClass(taskOrStatus) {
  return resolveTaskStatusMeta(taskOrStatus)?.debugCls || 'muted';
}

export function resolveDebugStatusLabel(taskOrStatus) {
  return resolveTaskStatusMeta(taskOrStatus)?.shortLabel || statusOf(taskOrStatus) || '未知';
}

export function resolveSidebarChildStatusLabel(taskOrStatus) {
  const meta = resolveTaskStatusMeta(taskOrStatus);
  if (
    taskOrStatus
    && typeof taskOrStatus === 'object'
    && meta?.sidebarInternalLabel
    && !taskOrStatus.pendingApproval?.requiresHuman
    && !taskOrStatus.pendingAsk
  ) {
    const stage = String(taskOrStatus.semanticStage || '').trim();
    return stage && stage !== meta.sidebarLabel ? stage : meta.sidebarInternalLabel;
  }
  return meta?.sidebarLabel || '待审';
}

export function resolveCircuitStatusMeta(state) {
  const st = String(state || 'unknown').toLowerCase();
  return CIRCUIT_STATUS_META[st] || CIRCUIT_STATUS_META.unknown;
}

export function resolvePlanStepDisplayMeta(status) {
  const st = String(status || 'pending').toLowerCase();
  return PLAN_STEP_STATUS_META[st] || PLAN_STEP_STATUS_META.pending;
}

// @table:ui object=AgentRuntime kind=agent_runtime_status_meta module=ui
const AGENT_RUNTIME_STATUS_META = Object.freeze({
  busy:    { isBusy: true,  label: '忙碌' },
  idle:    { isBusy: false, label: '空闲' },
  offline: { isBusy: false, label: '离线' },
});

export function isAgentRuntimeBusy(agentOrStatus) {
  const st = typeof agentOrStatus === 'string'
    ? agentOrStatus.toLowerCase()
    : String(agentOrStatus?.runtimeStatus || '').toLowerCase();
  return Boolean(AGENT_RUNTIME_STATUS_META[st]?.isBusy);
}

// @table:ui object=TaskRuntimeExecution kind=task_runtime_execution_meta module=ui
const TASK_RUNTIME_EXECUTION_META = Object.freeze({
  busy:        Object.freeze({ isExecuting: true }),
  running:     Object.freeze({ isExecuting: true }),
  live:        Object.freeze({ isExecuting: true }),
  idle:        Object.freeze({ isExecuting: false }),
  released:    Object.freeze({ isExecuting: false }),
  not_started: Object.freeze({ isExecuting: false }),
  offline:     Object.freeze({ isExecuting: false }),
});

/**
 * Single authoritative predicate for whether a task currently holds an active executing runtime.
 * Consumes backend `runtimeStatus` (`busy`/`idle`/`offline`) when present; falls back to
 * `isTaskRunning` (`status === 'running'`) only when `runtimeStatus` is omitted.
 */
export function isTaskRuntimeBusy(taskOrStatus) {
  if (!taskOrStatus) return false;
  if (typeof taskOrStatus === 'object') {
    const rt = String(taskOrStatus.runtimeStatus || '').trim().toLowerCase();
    if (rt && Object.prototype.hasOwnProperty.call(TASK_RUNTIME_EXECUTION_META, rt)) {
      return TASK_RUNTIME_EXECUTION_META[rt].isExecuting;
    }
    return isTaskRunning(taskOrStatus);
  }
  const key = String(taskOrStatus).trim().toLowerCase();
  if (Object.prototype.hasOwnProperty.call(TASK_RUNTIME_EXECUTION_META, key)) {
    return TASK_RUNTIME_EXECUTION_META[key].isExecuting;
  }
  return isTaskRunning(key);
}

// @table:ui object=JournalStreamState kind=journal_stream_state_meta module=ui
const JOURNAL_STREAM_STATE_TABLE = Object.freeze({
  executing: Object.freeze({
    key: 'executing',
    isStreaming: true,
    showPulse: true,
    activityMode: 'live',
    sessionTitle: '执行过程（实时）',
    traceTitle: '执行过程（实时）',
    traceZoneLabel: 'Live 区 · 正在推理',
  }),
  queued: Object.freeze({
    key: 'queued',
    isStreaming: false,
    showPulse: false,
    activityMode: 'static',
    sessionTitle: '执行过程（排队待执行）',
    traceTitle: '执行过程（排队待执行）',
    traceZoneLabel: '排队区 · 等待执行槽位',
  }),
  released: Object.freeze({
    key: 'released',
    isStreaming: false,
    showPulse: false,
    activityMode: 'static',
    sessionTitle: '执行过程（已停止 · 运行时已释放）',
    traceTitle: '执行过程（已停止 · 运行时已释放）',
    traceZoneLabel: '空闲区 · 运行时已释放（任务未完成）',
  }),
  closed: Object.freeze({
    key: 'closed',
    isStreaming: false,
    showPulse: false,
    activityMode: 'static',
    sessionTitle: '执行过程（已收拢回流）',
    traceTitle: '执行过程（已收拢）',
    traceZoneLabel: 'Stable 区 · 已收拢',
  }),
});

export function resolveJournalStreamState(task) {
  if (isTaskRuntimeBusy(task)) {
    return JOURNAL_STREAM_STATE_TABLE.executing;
  }
  if (isTaskQueued(task) || isTaskCreated(task)) {
    return JOURNAL_STREAM_STATE_TABLE.queued;
  }
  if (isTaskWaitingOrBlocked(task) || isTaskReadyForReview(task)) {
    return JOURNAL_STREAM_STATE_TABLE.released;
  }
  return JOURNAL_STREAM_STATE_TABLE.closed;
}

// @table:ui object=TaskTimelineBanner kind=task_timeline_banner_meta module=ui
const TASK_TIMELINE_BANNER_TABLE = Object.freeze({
  executing: Object.freeze({
    key: 'executing',
    dotHtml: '<span class="pulse-dot"></span>',
    label: '执行中',
  }),
  waiting_human: Object.freeze({
    key: 'waiting_human',
    dotHtml: '<span class="step-dot fail"></span>',
    label: '待审批',
  }),
  queued: Object.freeze({
    key: 'queued',
    dotHtml: '<span class="step-dot"></span>',
    label: '排队待执行',
  }),
  released: Object.freeze({
    key: 'released',
    dotHtml: '<span class="step-dot"></span>',
    label: '运行时已释放（任务待续）',
  }),
});

export function resolveTaskTimelineBannerMeta(task, requiresHuman = false) {
  if (isTaskRuntimeBusy(task)) {
    return TASK_TIMELINE_BANNER_TABLE.executing;
  }
  if (requiresHuman) {
    return TASK_TIMELINE_BANNER_TABLE.waiting_human;
  }
  if (isTaskQueued(task) || isTaskCreated(task)) {
    return TASK_TIMELINE_BANNER_TABLE.queued;
  }
  const stage = String(task?.semanticStage || '').trim();
  const base = TASK_TIMELINE_BANNER_TABLE.released;
  return {
    ...base,
    label: stage ? `${stage} · 运行时已释放` : base.label,
  };
}

// @table:ui object=AgentRuntimeLabel kind=agent_runtime_label_table module=ui
const AGENT_RUNTIME_LABEL_TABLE = Object.freeze([
  {
    id: 'busy_waiting_single',
    isBusy: true,
    hasWaiting: true,
    isSingleSession: true,
    shortLabel: (_r, w) => `忙碌 · 待审 ${w}`,
    headerLabel: (_r, w) => `忙碌 (BUSY · 待审 ${w})`,
  },
  {
    id: 'busy_waiting_multi',
    isBusy: true,
    hasWaiting: true,
    isSingleSession: false,
    shortLabel: (r, w) => `忙碌 ${r || 1} · 待审 ${w}`,
    headerLabel: (r, w) => `忙碌 (BUSY · ${r || 1} / 待审 ${w})`,
  },
  {
    id: 'busy_only_single',
    isBusy: true,
    hasWaiting: false,
    isSingleSession: true,
    shortLabel: () => '忙碌',
    headerLabel: () => '忙碌 (BUSY)',
  },
  {
    id: 'busy_only_multi',
    isBusy: true,
    hasWaiting: false,
    isSingleSession: false,
    shortLabel: (r) => `忙碌 (${r || 1})`,
    headerLabel: (r) => `忙碌 (BUSY · ${r || 1})`,
  },
  {
    id: 'idle_waiting',
    isBusy: false,
    hasWaiting: true,
    isSingleSession: null,
    shortLabel: (_r, w) => `待审 (${w})`,
    headerLabel: (_r, w) => `待审 (WAITING · ${w})`,
  },
  {
    id: 'idle_clean',
    isBusy: false,
    hasWaiting: false,
    isSingleSession: null,
    shortLabel: () => '空闲',
    headerLabel: () => '空闲 (IDLE)',
  },
]);

export function resolveAgentRuntimeLabels(isBusy, waitingCount, reasoningCount, isSingleSession) {
  const hasWaiting = Number(waitingCount || 0) > 0;
  const row = AGENT_RUNTIME_LABEL_TABLE.find(
    (r) => r.isBusy === Boolean(isBusy)
      && r.hasWaiting === hasWaiting
      && (r.isSingleSession === null || r.isSingleSession === Boolean(isSingleSession)),
  ) || AGENT_RUNTIME_LABEL_TABLE[AGENT_RUNTIME_LABEL_TABLE.length - 1];
  return {
    shortLabel: row.shortLabel(reasoningCount, waitingCount),
    headerLabel: row.headerLabel(reasoningCount, waitingCount),
  };
}

// @table:ui object=BoardLane kind=board_lane_bucket module=ui
const BOARD_LANE_BUCKET_TABLE = Object.freeze({
  running:          { inProgress: true,  pending: false, waitCheck: null },
  ready_for_review: { inProgress: false, pending: true,  waitCheck: null },
  waiting:          { inProgress: false, pending: false, waitCheck: 'waiting' },
  completed:        { inProgress: false, pending: false, waitCheck: null },
  archived:         { inProgress: false, pending: false, waitCheck: null },
});

export function resolveBoardLane(task) {
  const lane = String(task?.boardLane || '');
  return Object.prototype.hasOwnProperty.call(BOARD_LANE_BUCKET_TABLE, lane) ? lane : '';
}

export function isBoardLaneInProgress(task) {
  const lane = resolveBoardLane(task);
  const row = BOARD_LANE_BUCKET_TABLE[lane];
  if (!row) return false;
  if (row.waitCheck === 'waiting') return isTaskWaitingOrBlocked(task);
  return row.inProgress;
}

export function isBoardLanePending(task) {
  const lane = resolveBoardLane(task);
  const row = BOARD_LANE_BUCKET_TABLE[lane];
  if (!row) return false;
  if (row.waitCheck === 'waiting') return isTaskQueued(task) || isTaskCreated(task);
  return row.pending;
}

// @table:ui object=SessionTimeline kind=item_order_meta module=ui
const TIMELINE_ITEM_ORDER_TABLE = Object.freeze({
  user:        Object.freeze({ tieRank: 0 }),
  task_stable: Object.freeze({ tieRank: 1 }),
  system:      Object.freeze({ tieRank: 2 }),
  assistant:   Object.freeze({ tieRank: 3 }),
  task_live:   Object.freeze({ tieRank: 4 }),
});

function resolveTimelineTieRank(item) {
  if (!item) return 3;
  if (item.kind === 'task') {
    const key = item.isLive ? 'task_live' : 'task_stable';
    return TIMELINE_ITEM_ORDER_TABLE[key].tieRank;
  }
  const role = String(item.role || 'system');
  const row = TIMELINE_ITEM_ORDER_TABLE[role] || TIMELINE_ITEM_ORDER_TABLE.system;
  return row.tieRank;
}

export function sortTimelineItems(items) {
  return [...(items || [])].sort((a, b) => {
    if (a.sortMs !== b.sortMs) return a.sortMs - b.sortMs;
    const ra = resolveTimelineTieRank(a);
    const rb = resolveTimelineTieRank(b);
    if (ra !== rb) return ra - rb;
    return (a.order || 0) - (b.order || 0);
  });
}

export function formatTimelineTimestamp(ts, mode = 'time24') {
  if (!ts) return '';
  const d = ts instanceof Date ? ts : new Date(ts);
  if (Number.isNaN(d.getTime())) {
    return mode === 'smartToday' ? String(ts).slice(0, 16) : '';
  }
  const pad = (n) => String(n).padStart(2, '0');
  const yyyy = d.getFullYear();
  const mm = pad(d.getMonth() + 1);
  const dd = pad(d.getDate());
  const hh = pad(d.getHours());
  const min = pad(d.getMinutes());
  const sec = pad(d.getSeconds());
  if (mode === 'smartToday') {
    const now = new Date();
    const sameDay = yyyy === now.getFullYear()
      && d.getMonth() === now.getMonth()
      && d.getDate() === now.getDate();
    return sameDay ? `今日 ${hh}:${min}:${sec}` : `${mm}-${dd} ${hh}:${min}`;
  }
  if (mode === 'full') return `${yyyy}-${mm}-${dd} ${hh}:${min}:${sec}`;
  if (mode === 'dateMinute') return `${mm}-${dd} ${hh}:${min}`;
  return `${hh}:${min}:${sec}`;
}

export function filterTimelineMessages(messages, focusedTask, { isInternal, isBlank } = {}) {
  const base = (messages || []).filter((m) => {
    if (typeof isInternal === 'function' && isInternal(m)) return false;
    if (typeof isBlank === 'function' && isBlank(m)) return false;
    return true;
  });
  if (!focusedTask) return base;
  return base.filter((m) => !m.data?.taskId || m.data.taskId === focusedTask.taskId);
}

// @table:ui object=BugDispatchGate kind=auto_dispatch_phase_meta module=ui
export const AUTO_DISPATCH_PHASE_META = Object.freeze({
  cooldown:           Object.freeze({ bg: 'rgba(14,165,233,0.14)',  border: 'rgba(14,165,233,0.4)',  fg: '#67e8f9' }),
  awaiting_triage:    Object.freeze({ bg: 'rgba(139,92,246,0.15)',  border: 'rgba(139,92,246,0.42)', fg: '#c4b5fd' }),
  ready:              Object.freeze({ bg: 'rgba(34,197,94,0.14)',   border: 'rgba(34,197,94,0.4)',   fg: '#86efac' }),
  full:               Object.freeze({ bg: 'rgba(16,185,129,0.12)',  border: 'rgba(16,185,129,0.35)', fg: '#6ee7b7' }),
  degraded_throttled: Object.freeze({ bg: 'rgba(245,158,11,0.15)',  border: 'rgba(245,158,11,0.45)', fg: '#fcd34d' }),
  outage_paused:      Object.freeze({ bg: 'rgba(239,68,68,0.15)',   border: 'rgba(239,68,68,0.45)',  fg: '#fca5a5' }),
  no_candidates:      Object.freeze({ bg: 'rgba(148,163,184,0.12)', border: 'rgba(148,163,184,0.3)', fg: '#cbd5e1' }),
});

export function resolveAutoDispatchPhaseMeta(phase) {
  const key = String(phase || '').trim().toLowerCase();
  if (key && Object.prototype.hasOwnProperty.call(AUTO_DISPATCH_PHASE_META, key)) {
    return AUTO_DISPATCH_PHASE_META[key];
  }
  return AUTO_DISPATCH_PHASE_META.no_candidates;
}

export const REVIEW_ADVICE_META = Object.freeze({
  running: { cls: 'is-running', listCls: 'is-running', listTag: '审计中', badge: '<span class="mem-review-dot"></span>独立 Reviewer 并发审计中...' },
  reject: { cls: 'is-reject', listCls: 'is-reject', listTag: '建议拒绝', badge: '独立审计建议：直接拒绝（无价值 / 流水账）' },
  revise: { cls: 'is-running', listCls: 'is-running', listTag: '建议重整', badge: '独立审计建议：打回记忆 Agent 重整' },
  approve: { cls: 'is-approve', listCls: 'is-approve', listTag: '建议通过', badge: '独立审计建议：通过（待人工确认入库）' },
});

export function fmtBytesGB(bytes) {
  const n = Number(bytes || 0);
  if (!Number.isFinite(n) || n <= 0) return '0 GB';
  return `${(n / (1024 ** 3)).toFixed(1)} GB`;
}

export function fmtPct(v) {
  const n = Number(v);
  if (!Number.isFinite(n)) return '—';
  return `${n.toFixed(1)}%`;
}

export function renderGaugeBar(pct, warnAt = 75, critAt = 90) {
  const v = Math.max(0, Math.min(100, Number(pct || 0)));
  const color = v >= critAt ? '#f87171' : (v >= warnAt ? '#fbbf24' : '#22c55e');
  return `<div style="width:100%;height:6px;border-radius:999px;background:rgba(255,255,255,0.08);overflow:hidden;">
    <div style="width:${v > 0 ? Math.max(2, v) : 0}%;height:100%;background:${color};transition:width 0.3s ease;"></div>
  </div>`;
}

export const TICKET_KIND_FORM_META = Object.freeze({
  simple:     Object.freeze({ kind: 'simple',     label: '简单任务（免挂单）',       requireBugIds: false }),
  fast:       Object.freeze({ kind: 'fast',       label: '快速执行（免挂单）',       requireBugIds: false }),
  search:     Object.freeze({ kind: 'search',     label: '只读调研（免挂单）',       requireBugIds: false }),
  discussion: Object.freeze({ kind: 'discussion', label: '方案讨论（免挂单）',       requireBugIds: false }),
  bug:        Object.freeze({ kind: 'bug',        label: 'Bug 修复（必挂 Bug 单号）', requireBugIds: true }),
  feature:    Object.freeze({ kind: 'feature',    label: '功能需求（必挂 Feat 单号）', requireBugIds: true }),
});

export function resolveTicketKindFormMeta(kind) {
  const norm = String(kind || 'simple').trim().toLowerCase();
  if (Object.prototype.hasOwnProperty.call(TICKET_KIND_FORM_META, norm)) {
    return TICKET_KIND_FORM_META[norm];
  }
  return TICKET_KIND_FORM_META.simple;
}

// @table:ui object=LiveStreamBubble kind=bubble_role_meta module=ui
export const LIVE_STREAM_BUBBLE_ROLE_TABLE = Object.freeze({
  assistant_ask: Object.freeze({
    bubbleCls: 'live-stream-bubble is-assistant',
    tagCls: 'live-stream-bubble-tag is-assistant',
    defaultLabel: '模型发起确认 / 选项提问',
  }),
  human_input: Object.freeze({
    bubbleCls: 'live-stream-steer is-human',
    tagCls: 'live-stream-steer-tag is-human',
    defaultLabel: '用户输入 / 补充',
  }),
  internal_wakeup: Object.freeze({
    bubbleCls: 'live-stream-bubble is-internal',
    tagCls: 'live-stream-steer-tag is-internal',
    defaultLabel: '系统 / Agent 唤醒',
  }),
});

export function resolveLiveStreamBubbleMeta(entryKind, inputMeta = null) {
  if (entryKind === 'task.waiting') {
    return LIVE_STREAM_BUBBLE_ROLE_TABLE.assistant_ask;
  }
  if (inputMeta?.isHumanOrigin) {
    return LIVE_STREAM_BUBBLE_ROLE_TABLE.human_input;
  }
  return LIVE_STREAM_BUBBLE_ROLE_TABLE.internal_wakeup;
}

// @table:ui object=SessionHistoryWindow kind=history_window_policy module=ui
export const SESSION_HISTORY_WINDOW_POLICY = Object.freeze({
  initialTailLimit: 12,
  chunkSize: 15,
  autoPrependBatches: 2,
  autoPrependDelayMs: 60,
  scrollTopTriggerPx: 140,
  maxCachedMessages: 240,
});

// @table:ui object=MemoryScope kind=memory_scope_approve_label_meta module=ui
export const MEMORY_SCOPE_APPROVE_LABEL_META = Object.freeze({
  erp_skill:       Object.freeze({ approveLabel: '批准并更新 Skill 文档', showTargetFile: true }),
  global_memory:   Object.freeze({ approveLabel: '批准入库',              showTargetFile: false }),
  user_preference: Object.freeze({ approveLabel: '批准入库',              showTargetFile: false }),
  project_memory:  Object.freeze({ approveLabel: '批准入库',              showTargetFile: false }),
});

export function resolveMemoryScopeApproveMeta(scope) {
  const key = String(scope || '').trim().toLowerCase();
  if (key && Object.prototype.hasOwnProperty.call(MEMORY_SCOPE_APPROVE_LABEL_META, key)) {
    return MEMORY_SCOPE_APPROVE_LABEL_META[key];
  }
  return MEMORY_SCOPE_APPROVE_LABEL_META.global_memory;
}

// @table:ui object=SessionMessage kind=session_message_action_meta module=ui
const SESSION_MESSAGE_ACTION_META = Object.freeze({
  user:      Object.freeze({ canRerun: true }),
  assistant: Object.freeze({ canRerun: false }),
  system:    Object.freeze({ canRerun: false }),
});

export function canRerunSessionMessage(planOrRole) {
  const role = typeof planOrRole === 'string'
    ? planOrRole.trim().toLowerCase()
    : String(planOrRole?.role || '').trim().toLowerCase();
  return Boolean(SESSION_MESSAGE_ACTION_META[role]?.canRerun);
}

/**
 * Shared `.mem-review-advice` card renderer for approval-inbox and memory-approvals.
 */
export function renderReviewAdviceHtml(advice, {
  isRunning = false,
  cls = '',
  style = '',
  headStyle = '',
  headActionsHtml = '',
  bodyHtml = '',
  bodyStyle = '',
  extraHtml = '',
} = {}) {
  if (!advice) return '';
  const verdictKey = isRunning ? 'running' : (advice.verdict || 'approve');
  const resolved = resolveStatusMeta(verdictKey, REVIEW_ADVICE_META);
  const meta = resolved.unknown ? REVIEW_ADVICE_META.approve : resolved;
  const cardCls = cls || meta.cls || meta.listCls || '';
  const styleAttr = style ? ` style="${escapeAttr(style)}"` : '';
  const headStyleAttr = headStyle ? ` style="${escapeAttr(headStyle)}"` : '';
  const bodyStyleAttr = bodyStyle ? ` style="${escapeAttr(bodyStyle)}"` : '';
  return `
    <div class="mem-review-advice ${escapeAttr(cardCls)}"${styleAttr}>
      <div class="mem-review-head"${headStyleAttr}>
        <span class="mem-review-badge">${meta.badge}</span>
        ${headActionsHtml}
      </div>
      ${bodyHtml ? `<div class="mem-review-body md-body"${bodyStyleAttr}>${bodyHtml}</div>` : ''}
      ${extraHtml}
    </div>`;
}

/**
 * Shared `.changes-modal` shell renderer (backdrop + dialog + header + body).
 */
export function renderModalShellHtml({
  backdropAttrs = '',
  dialogCls = 'ws-modal-dialog',
  dialogStyle = '',
  headerStyle = '',
  title = '',
  titleHtml = '',
  headerActionsHtml = '',
  closeAttrs = '',
  closeLabel = '关闭',
  bodyHtml = '',
} = {}) {
  const backdropAttrStr = backdropAttrs ? ` ${backdropAttrs}` : '';
  const dialogStyleAttr = dialogStyle ? ` style="${escapeAttr(dialogStyle)}"` : '';
  const headerStyleAttr = headerStyle ? ` style="${escapeAttr(headerStyle)}"` : '';
  const resolvedTitleHtml = titleHtml || `<strong>${esc(title)}</strong>`;
  const resolvedActionsHtml = headerActionsHtml
    || (closeAttrs ? `<button type="button" class="subtle-btn" ${closeAttrs}>${esc(closeLabel)}</button>` : '');
  return `
    <div class="changes-modal-backdrop"${backdropAttrStr}></div>
    <div class="${escapeAttr(dialogCls)}"${dialogStyleAttr}>
      <div class="changes-modal-header"${headerStyleAttr}>
        ${resolvedTitleHtml}
        ${resolvedActionsHtml}
      </div>
      ${bodyHtml}
    </div>`;
}
