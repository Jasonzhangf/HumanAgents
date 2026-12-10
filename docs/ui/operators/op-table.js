/**
 * Pure Table-Driven UI Operation & Status Operator (`OP_UI_META[op]` + `*_STATUS_META`).
 *
 * Single frontend source of truth:
 * - Backend FSM operators (`enabled_*_operations`) emit `entity.availableOperations = [{ op, enabled, reason? }]`.
 * - Frontend views declare static display tables (`OP_UI_META` / `*_STATUS_META`) and call
 *   `isOpEnabled` / `renderOpButtons` / `resolveStatusMeta` / `isTaskLive` / `isBugClosed` / `isTicketDone`
 *   — zero hand-written `['created', 'queued', ...].includes(...)` UI branching.
 */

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

function escapeAttr(val) {
  return String(val ?? '')
    .replace(/&/g, '&amp;')
    .replace(/"/g, '&quot;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;');
}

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
    activeRun: true,
    queued: false,
    live: true,
    liveOrReview: true,
    waitingOrBlocked: false,
    reopenable: false,
    terminal: false,
  },
  queued: {
    dot: '<span class="step-dot"></span>',
    borderClass: '',
    terminalLabel: '排队中',
    cardCls: 'live',
    activeRun: true,
    queued: true,
    live: true,
    liveOrReview: true,
    waitingOrBlocked: false,
    reopenable: false,
    terminal: false,
  },
  created: {
    dot: '<span class="step-dot"></span>',
    borderClass: '',
    terminalLabel: '已创建',
    cardCls: 'live',
    activeRun: true,
    queued: true,
    live: true,
    liveOrReview: true,
    waitingOrBlocked: false,
    reopenable: false,
    terminal: false,
  },
  waiting: {
    dot: '<span class="step-dot"></span>',
    borderClass: '',
    terminalLabel: '等待确认',
    cardCls: 'idle',
    activeRun: false,
    queued: false,
    live: true,
    liveOrReview: true,
    waitingOrBlocked: true,
    reopenable: false,
    terminal: false,
  },
  blocked: {
    dot: '<span class="step-dot fail"></span>',
    borderClass: 'failed',
    terminalLabel: '已阻塞',
    cardCls: 'fail',
    activeRun: false,
    queued: false,
    live: true,
    liveOrReview: true,
    waitingOrBlocked: true,
    reopenable: false,
    terminal: false,
  },
  ready_for_review: {
    dot: '<span class="step-dot ok"></span>',
    borderClass: '',
    terminalLabel: '✓ 已交回待验收',
    cardCls: 'idle',
    activeRun: false,
    queued: false,
    live: false,
    liveOrReview: true,
    waitingOrBlocked: false,
    reopenable: false,
    terminal: false,
  },
  succeeded: {
    dot: '<span class="step-dot ok"></span>',
    borderClass: 'succeeded',
    terminalLabel: '✓ 已完成',
    cardCls: 'done',
    activeRun: false,
    queued: false,
    live: false,
    liveOrReview: false,
    waitingOrBlocked: false,
    reopenable: false,
    terminal: true,
  },
  failed: {
    dot: '<span class="step-dot fail"></span>',
    borderClass: 'failed',
    terminalLabel: '✕ 已失败',
    cardCls: 'fail',
    activeRun: false,
    queued: false,
    live: false,
    liveOrReview: false,
    waitingOrBlocked: false,
    reopenable: true,
    terminal: true,
  },
  stopped: {
    dot: '<span class="step-dot"></span>',
    borderClass: '',
    terminalLabel: '■ 已停止',
    cardCls: 'idle',
    activeRun: false,
    queued: false,
    live: false,
    liveOrReview: false,
    waitingOrBlocked: false,
    reopenable: true,
    terminal: true,
  },
});

// @table:ui object=Bug kind=bug_status_meta module=ui
export const BUG_STATUS_META = Object.freeze({
  open: { pending: true, closed: false, dispatchable: true },
  reopened: { pending: true, closed: false, dispatchable: true },
  in_progress: { pending: false, closed: false, dispatchable: false },
  resolved: { pending: false, closed: true, dispatchable: false },
  closed: { pending: false, closed: true, dispatchable: false },
});

// @table:ui object=Ticket kind=ticket_status_meta module=ui
export const TICKET_STATUS_META = Object.freeze({
  open: { done: false, failed: false, cardCls: 'live' },
  triaged: { done: false, failed: false, cardCls: 'idle' },
  in_progress: { done: false, failed: false, cardCls: 'live' },
  blocked: { done: false, failed: true, cardCls: 'fail' },
  failed: { done: false, failed: true, cardCls: 'fail' },
  rejected: { done: true, failed: true, cardCls: 'fail' },
  resolved: { done: true, failed: false, cardCls: 'done' },
  closed: { done: true, failed: false, cardCls: 'done' },
  succeeded: { done: true, failed: false, cardCls: 'done' },
});

// @table:ui object=PlanStep kind=plan_step_status_meta module=ui
export const PLAN_STEP_STATUS_META = Object.freeze({
  pending: { openOnTerminal: true },
  in_progress: { openOnTerminal: true },
  edited: { openOnTerminal: true },
  done: { openOnTerminal: false },
  skipped: { openOnTerminal: false },
  removed: { openOnTerminal: false },
});

export function isTaskActiveRun(taskOrStatus) {
  return Boolean(TASK_STATUS_META[statusOf(taskOrStatus)]?.activeRun);
}

export function isTaskQueued(taskOrStatus) {
  return Boolean(TASK_STATUS_META[statusOf(taskOrStatus)]?.queued);
}

export function isTaskLive(taskOrStatus) {
  return Boolean(TASK_STATUS_META[statusOf(taskOrStatus)]?.live);
}

export function isTaskLiveOrReview(taskOrStatus) {
  return Boolean(TASK_STATUS_META[statusOf(taskOrStatus)]?.liveOrReview);
}

export function isTaskWaitingOrBlocked(taskOrStatus) {
  return Boolean(TASK_STATUS_META[statusOf(taskOrStatus)]?.waitingOrBlocked);
}

export function isTaskReopenable(taskOrStatus) {
  return Boolean(TASK_STATUS_META[statusOf(taskOrStatus)]?.reopenable);
}

export function resolveTaskCardStatusClass(taskOrStatus) {
  return TASK_STATUS_META[statusOf(taskOrStatus)]?.cardCls || 'idle';
}

export function isBugClosed(bugOrStatus) {
  return Boolean(BUG_STATUS_META[statusOf(bugOrStatus)]?.closed);
}

export function isBugPending(bugOrStatus) {
  return Boolean(BUG_STATUS_META[statusOf(bugOrStatus)]?.pending);
}

export function isBugDispatchable(bugOrStatus) {
  return Boolean(BUG_STATUS_META[statusOf(bugOrStatus)]?.dispatchable);
}

export function isTicketDone(ticketOrStatus) {
  return Boolean(TICKET_STATUS_META[statusOf(ticketOrStatus)]?.done);
}

export function isTicketFailed(ticketOrStatus) {
  return Boolean(TICKET_STATUS_META[statusOf(ticketOrStatus)]?.failed);
}

export function resolveTicketCardClass(ticketOrStatus) {
  return TICKET_STATUS_META[statusOf(ticketOrStatus)]?.cardCls || 'idle';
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
  running:          { running: true,  waitingHuman: false, active: true  },
  paused_for_human: { running: false, waitingHuman: true,  active: true  },
  ready:            { running: false, waitingHuman: true,  active: true  },
  approved:         { running: false, waitingHuman: false, active: false },
  completed:        { running: false, waitingHuman: false, active: false },
  stopped:          { running: false, waitingHuman: false, active: false },
  rejected:         { running: false, waitingHuman: false, active: false },
  cancelled:        { running: false, waitingHuman: false, active: false },
  closed:           { running: false, waitingHuman: false, active: false },
});

export function isDesignRunning(designOrStatus) {
  const st = typeof designOrStatus === 'object' ? String(designOrStatus?.status || '') : String(designOrStatus || '');
  return Boolean(DESIGN_STATUS_META[st]?.running);
}

export function isDesignWaitingHuman(designOrStatus) {
  const st = typeof designOrStatus === 'object' ? String(designOrStatus?.status || '') : String(designOrStatus || '');
  return Boolean(DESIGN_STATUS_META[st]?.waitingHuman);
}

export function isDesignActive(designOrStatus) {
  const st = typeof designOrStatus === 'object' ? String(designOrStatus?.status || '') : String(designOrStatus || '');
  return Boolean(DESIGN_STATUS_META[st]?.active);
}
