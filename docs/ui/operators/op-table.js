/**
 * Pure Table-Driven UI Operation Operator (`OP_UI_META[op]` x backend `availableOperations`).
 *
 * Single frontend source of truth:
 * - Backend FSM operators (`enabled_*_operations`) emit `entity.availableOperations = [{ op, enabled, reason? }]`.
 * - Frontend views declare a tiny static display table (`{ op, label, cls, id, attrs, title }`) and call
 *   `isOpEnabled` / `getOpReason` / `renderOpButtons` — zero hand-written `status === '...'` UI branching.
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
 * Any unrecognized status renders an explicit warning badge instead of silent blank output.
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
    unknown: true,
  };
}

export const TASK_STATUS_META = Object.freeze({
  running: {
    dot: '<span class="pulse-dot"></span>',
    borderClass: 'active-run',
    terminalLabel: '运行中',
  },
  queued: {
    dot: '<span class="step-dot"></span>',
    borderClass: '',
    terminalLabel: '排队中',
  },
  created: {
    dot: '<span class="step-dot"></span>',
    borderClass: '',
    terminalLabel: '已创建',
  },
  waiting: {
    dot: '<span class="step-dot"></span>',
    borderClass: '',
    terminalLabel: '等待确认',
  },
  blocked: {
    dot: '<span class="step-dot fail"></span>',
    borderClass: 'failed',
    terminalLabel: '已阻塞',
  },
  ready_for_review: {
    dot: '<span class="step-dot ok"></span>',
    borderClass: '',
    terminalLabel: '✓ 已交回待验收',
  },
  succeeded: {
    dot: '<span class="step-dot ok"></span>',
    borderClass: 'succeeded',
    terminalLabel: '✓ 已完成',
  },
  failed: {
    dot: '<span class="step-dot fail"></span>',
    borderClass: 'failed',
    terminalLabel: '✕ 已失败',
  },
  stopped: {
    dot: '<span class="step-dot"></span>',
    borderClass: '',
    terminalLabel: '■ 已停止',
  },
});
