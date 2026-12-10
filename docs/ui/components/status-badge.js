/**
 * Components layer: sole owner of task tracking status badge presentation.
 * Exports formatTaskTrackingBadge for task cards, history, board, and debug views.
 */

import { esc } from '../operators/task-tree.js';
import { isHumanApprovalRequired, resolveExecutionPhase } from '../operators/status-selector.js';
import { isTaskRunning, resolveTaskStatusMeta } from '../operators/op-table.js';
import { state } from '../state/store.js';

export function formatTaskTrackingBadge(tk, allTasks = null) {
  if (isTaskRunning(tk)) {
    const tasksPool = allTasks || state.allTasks || state.tasks || [];
    const phase = resolveExecutionPhase(tk, tasksPool);
    return `<span class="track-badge ${phase.badgeClass}">${phase.icon} ${esc(phase.label)}</span>`;
  }
  const meta = resolveTaskStatusMeta(tk);
  if (meta) {
    if (meta.waitingOrBlocked && !isHumanApprovalRequired(tk)) {
      return `<span class="track-badge ${meta.internalTrackCls || 'track-muted'}">${meta.internalTrackText || '⇄ 内部协调中'}</span>`;
    }
    return `<span class="track-badge ${meta.trackCls || 'track-muted'}">${meta.trackText || esc(meta.terminalLabel || tk?.status || '待执行')}</span>`;
  }
  return `<span class="track-badge track-muted">○ ${esc(tk?.semanticStage || tk?.status || '待执行')}</span>`;
}
