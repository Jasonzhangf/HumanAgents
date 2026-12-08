/**
 * Components layer: sole owner of task tracking status badge presentation.
 * Exports formatTaskTrackingBadge for task cards, history, board, and debug views.
 */

import { esc } from '../operators/task-tree.js';
import { isHumanApprovalRequired, resolveExecutionPhase } from '../operators/status-selector.js';
import { state } from '../state/store.js';

export function formatTaskTrackingBadge(tk, allTasks = null) {
  const st = String(tk?.status || '').toLowerCase();
  if (st === 'succeeded') return '<span class="track-badge track-done">✓ 已完成</span>';
  if (st === 'blocked') {
    if (!isHumanApprovalRequired(tk)) {
      return '<span class="track-badge track-muted">⇄ 内部协调中</span>';
    }
    return '<span class="track-badge track-blocked">⚠ 受阻 (Blocked)</span>';
  }
  if (st === 'waiting') {
    if (!isHumanApprovalRequired(tk)) {
      return '<span class="track-badge track-muted">⇄ 内部协调中</span>';
    }
    return '<span class="track-badge track-waiting">⏳ 等待输入</span>';
  }
  if (st === 'failed') return '<span class="track-badge track-failed">✕ 已失败</span>';
  if (st === 'running') {
    const tasksPool = allTasks || state.allTasks || state.tasks || [];
    const phase = resolveExecutionPhase(tk, tasksPool);
    return `<span class="track-badge ${phase.badgeClass}">${phase.icon} ${esc(phase.label)}</span>`;
  }
  if (st === 'ready_for_review') return '<span class="track-badge track-waiting">◎ 待 Agent 验收</span>';
  if (st === 'stopped') return '<span class="track-badge track-muted">■ 已停止</span>';
  return `<span class="track-badge track-muted">○ ${esc(tk?.semanticStage || tk?.status || '待执行')}</span>`;
}
