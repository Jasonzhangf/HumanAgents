// cold: &UiProjectionPolicyTable
import { bindTypedChips, chip } from './typed-chip.js';

export const UI_BOARD_TERMINAL_OUTCOME_TABLE = {
  failed: { label: '失败', cls: 'pc-biz-failed' },
  stopped: { label: '已停止', cls: 'pc-biz-waiting' },
};

// @table:ui object=BoardTerminalKeySource kind=board_terminal_key_source module=board_projection_chips
export const BOARD_TERMINAL_KEY_SOURCE_TABLE = [
  { id: 'terminal_outcome', field: 'terminalOutcome' },
  { id: 'status', field: 'status' },
  { id: 'business_status', field: 'businessStatus' },
];

export function resolveBoardTaskTerminalKey(task) {
  if (!task) return '';
  for (const source of BOARD_TERMINAL_KEY_SOURCE_TABLE) {
    const value = String(task[source.field] || '').trim().toLowerCase();
    if (value && Object.prototype.hasOwnProperty.call(UI_BOARD_TERMINAL_OUTCOME_TABLE, value)) {
      return value;
    }
  }
  return '';
}

export function summarizeBoardTerminalBreakdown(items = []) {
  let done = 0;
  let failed = 0;
  let stopped = 0;
  for (const t of items) {
    const key = resolveBoardTaskTerminalKey(t);
    if (key === 'failed') failed += 1;
    else if (key === 'stopped') stopped += 1;
    else done += 1;
  }
  return { done, failed, stopped, ended: items.length };
}

export function normalizeBoardCountsPure({
  backendCounts = null,
  allTotal = 0,
  mineCount = 0,
  pendingReview = 0,
  doneBreakdown = { done: 0, failed: 0, stopped: 0, ended: 0 },
} = {}) {
  const num = (v, fallback) => (Number.isFinite(Number(v)) ? Number(v) : fallback);
  return {
    all: num(backendCounts?.all, allTotal),
    mine: num(backendCounts?.mine, mineCount),
    pendingReview: num(backendCounts?.pendingReview, pendingReview),
    done: num(backendCounts?.done, doneBreakdown.done),
    failed: num(backendCounts?.failed, doneBreakdown.failed),
    stopped: num(backendCounts?.stopped, doneBreakdown.stopped),
    ended: num(backendCounts?.ended, doneBreakdown.ended),
  };
}

const evaluateBoardProjectionPlan = (input) => normalizeBoardCountsPure(input);

// cold: &UiProjectionPolicyTable
export const UiBoardProjectionChip = bindTypedChips(
  'UiBoardProjectionChip',
  'ui_input',
  'ui_output',
  [
    chip('ValidateUiBoardProjectionChip', 'ui_input', 'ui_mid', 'Pure', 'evaluateBoardProjectionPlan'),
    chip('ProjectUiBoardProjectionChip', 'ui_mid', 'ui_output', 'Pure', 'evaluateBoardProjectionPlan'),
  ],
  { evaluateBoardProjectionPlan },
);
