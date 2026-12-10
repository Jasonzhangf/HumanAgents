/**
 * Pure Task Breakdown & Dispatch Relationship View (`state.viewMode === 'task'`).
 *
 * Strict Object Separation:
 * - Task View shows ONLY the Task Object: goal, status, parent/child dispatch tree (DAG),
 *   plan breakdown, ticket/bug anchors, checkpoint conclusion, and table-driven operations.
 * - ZERO chat feed, ZERO composer, ZERO session messages mixed in.
 * - Jumping to an executor's conversation uses an explicit `进入执行会话 →` link
 *   (`data-open-agent-session`) which transitions to pure `state.viewMode = 'agent'`.
 */

import { state } from '../state/store.js';
import { esc, formatOwnerLabel, formatTimelineTime } from '../operators/task-tree.js';
import { renderOpButtons, isTaskBlocked, isTaskFailed } from '../operators/op-table.js';
import { formatTaskTrackingBadge } from '../components/status-badge.js';
import { renderLastActivitySpanHtml } from '../operators/task-activity.js';

const STATUS_LABEL_TABLE = {
  created: { label: '已创建', cls: 'is-muted' },
  queued: { label: '排队中', cls: 'is-muted' },
  running: { label: '执行中', cls: 'is-ok' },
  waiting: { label: '等待确认', cls: 'is-warn' },
  blocked: { label: '受阻', cls: 'is-fail' },
  ready_for_review: { label: '待验收', cls: 'is-warn' },
  succeeded: { label: '已完成', cls: 'is-ok' },
  stopped: { label: '已停止', cls: 'is-muted' },
  failed: { label: '已失败', cls: 'is-fail' },
};

const PLAN_STEP_LABEL = {
  pending: '待执行',
  in_progress: '进行中',
  edited: '已修订',
  done: '已完成',
  skipped: '已跳过',
  removed: '已移除',
};

function findTaskById(taskId) {
  if (!taskId) return null;
  for (const list of [state.allTasks, state.tasks]) {
    if (!Array.isArray(list)) continue;
    const hit = list.find((t) => t && t.taskId === taskId);
    if (hit) return hit;
  }
  return null;
}

function buildChildrenIndex(allTasks) {
  const byParent = new Map();
  for (const t of allTasks) {
    if (!t || !t.parentTaskId) continue;
    const arr = byParent.get(t.parentTaskId) || [];
    arr.push(t);
    byParent.set(t.parentTaskId, arr);
  }
  for (const arr of byParent.values()) {
    arr.sort((a, b) => String(a.createdAt || '').localeCompare(String(b.createdAt || '')));
  }
  return byParent;
}

function renderDispatchTreeHtml(rootId, byParent, allTasks, seen = new Set()) {
  const kids = byParent.get(rootId) || [];
  if (kids.length === 0) return '';
  return `<ul class="task-dispatch-tree-list">${kids.map((child) => {
    if (seen.has(child.taskId)) return '';
    const nextSeen = new Set(seen);
    nextSeen.add(child.taskId);
    const ownerKey = child.currentOwner || child.agentKey || '';
    const ownerLabel = formatOwnerLabel(ownerKey);
    const roleTag = child.subagentRole ? `${child.subagentRole} · ${ownerLabel}` : ownerLabel;
    const badge = formatTaskTrackingBadge(child);
    const summaryRaw = String(child.checkpoint?.summary || child.progressNote || '').replace(/\s+/g, ' ').trim();
    const summary = summaryRaw.length > 140 ? `${summaryRaw.slice(0, 139)}…` : summaryRaw;
    const nested = renderDispatchTreeHtml(child.taskId, byParent, allTasks, nextSeen);
    const activity = renderLastActivitySpanHtml(child, allTasks, { prefix: '最近 ', compact: true });
    return `
      <li class="task-dispatch-tree-node">
        <div class="task-dispatch-row">
          <div class="task-dispatch-main">
            <span class="board-role-pill">${esc(roleTag)}</span>
            <button type="button" class="link-btn task-dispatch-title-btn" data-enter-task="${esc(child.taskId)}" data-agent-key="${esc(ownerKey)}" data-proj-id="${esc(child.projectId || '')}">${esc(child.title || child.taskId)}</button>
            ${badge}
            ${activity}
          </div>
          <div class="task-dispatch-actions">
            <button type="button" class="subtle-btn" data-enter-task="${esc(child.taskId)}" data-agent-key="${esc(ownerKey)}" data-proj-id="${esc(child.projectId || '')}">查看任务</button>
            ${ownerKey ? `<button type="button" class="subtle-btn" data-open-agent-session="${esc(ownerKey)}" data-proj-id="${esc(child.projectId || '')}">进入会话 →</button>` : ''}
          </div>
        </div>
        ${summary ? `<div class="task-dispatch-summary muted">${esc(summary)}</div>` : ''}
        ${nested}
      </li>
    `;
  }).join('')}</ul>`;
}

export function renderTaskView(container, taskId) {
  if (!container) return;
  const allTasks = Array.isArray(state.allTasks) && state.allTasks.length > 0
    ? state.allTasks
    : (state.tasks || []);
  const task = findTaskById(taskId);
  if (!task) {
    container.innerHTML = `
      <div class="task-pure-view" style="padding:20px;">
        <div style="display:flex;align-items:center;gap:10px;margin-bottom:14px;">
          <button type="button" class="subtle-btn" data-task-view-back="1">← 返回</button>
          <span class="muted">未找到该任务（${esc(taskId || '')}）</span>
        </div>
      </div>
    `;
    return;
  }

  const stMeta = STATUS_LABEL_TABLE[task.status] || { label: task.status || '未知', cls: 'is-muted' };
  const ownerKey = task.currentOwner || task.agentKey || '';
  const ownerLabel = formatOwnerLabel(ownerKey);
  const creatorLabel = task.creatorId ? formatOwnerLabel(task.creatorId) : '用户';
  const parentTask = task.parentTaskId ? findTaskById(task.parentTaskId) : null;
  const byParent = buildChildrenIndex(allTasks);
  const dispatchTreeHtml = renderDispatchTreeHtml(task.taskId, byParent, allTasks, new Set([task.taskId]));
  const childCount = (byParent.get(task.taskId) || []).length;

  const opButtonsHtml = renderOpButtons(task, [
    { op: 'stop', label: '停止任务', cls: 'subtle-btn danger-btn', attrs: `data-stop-task="${esc(task.taskId)}"` },
    { op: 'resume', label: '恢复执行', cls: 'send-btn', attrs: `data-resume-task="${esc(task.taskId)}"` },
    { op: 'reopen', label: '重新打开', cls: 'subtle-btn', attrs: `data-reopen-task="${esc(task.taskId)}"` },
    { op: 'close', label: '关闭任务', cls: 'subtle-btn', attrs: `data-close-task="${esc(task.taskId)}"` },
  ]);

  const planSteps = Array.isArray(task.planSteps) ? task.planSteps : [];
  const planHtml = planSteps.length > 0
    ? `<section class="task-pure-section">
        <div class="task-pure-section-head">执行清单（${planSteps.length} 步）</div>
        <ul class="task-pure-plan-list">
          ${planSteps.map((s) => `<li class="task-pure-plan-item is-${esc(s.status || 'pending')}">
            <span class="task-pure-plan-badge">${esc(PLAN_STEP_LABEL[s.status] || s.status || '待执行')}</span>
            <span>${esc(s.title || '')}</span>
          </li>`).join('')}
        </ul>
      </section>`
    : '';

  const conclusionText = String(task.checkpoint?.summary || task.output || '').trim();
  const conclusionHtml = conclusionText
    ? `<section class="task-pure-section">
        <div class="task-pure-section-head">当前结论 / Checkpoint 摘要</div>
        <div class="task-pure-body">${esc(conclusionText)}</div>
      </section>`
    : '';

  const errorHtml = (isTaskFailed(task) || isTaskBlocked(task)) && task.error?.message
    ? `<section class="task-pure-section is-error">
        <div class="task-pure-section-head">异常 / 阻塞信息</div>
        <div class="task-pure-body">${esc(task.error.message)}</div>
      </section>`
    : '';

  container.innerHTML = `
    <div class="task-pure-view" data-pure-task-id="${esc(task.taskId)}">
      <div class="task-pure-head">
        <div class="task-pure-head-left">
          <button type="button" class="subtle-btn" data-task-view-back="1">← 返回</button>
          <span class="task-pure-status-pill ${stMeta.cls}">${esc(stMeta.label)}</span>
          <h2 class="task-pure-title">${esc(task.title || task.taskId)}</h2>
        </div>
        <div class="task-pure-head-actions">
          ${ownerKey ? `<button type="button" class="send-btn" data-open-agent-session="${esc(ownerKey)}" data-proj-id="${esc(task.projectId || '')}">进入执行会话（${esc(ownerLabel)}）→</button>` : ''}
          ${opButtonsHtml}
          <button type="button" class="subtle-btn" data-ckpt-task="${esc(task.taskId)}">Checkpoint</button>
          <button type="button" class="subtle-btn" data-trace-task="${esc(task.taskId)}">只读观测</button>
        </div>
      </div>

      <div class="task-pure-meta-bar">
        <span>派发方：<strong>${esc(creatorLabel)}</strong></span>
        <span>当前责任人：<strong>${esc(ownerLabel)}</strong></span>
        ${task.taskKind ? `<span>类型：<code>${esc(task.taskKind)}</code></span>` : ''}
        ${task.subagentRole ? `<span>角色：<code>${esc(task.subagentRole)}</code></span>` : ''}
        ${task.ticketId ? `<span>关联 Ticket：<code>${esc(task.ticketId)}</code></span>` : ''}
        ${task.updatedAt ? `<span>更新：${esc(formatTimelineTime(task.updatedAt))}</span>` : ''}
      </div>

      ${parentTask ? `
        <section class="task-pure-section">
          <div class="task-pure-section-head">上游父任务</div>
          <div class="task-dispatch-row">
            <div class="task-dispatch-main">
              <button type="button" class="link-btn task-dispatch-title-btn" data-enter-task="${esc(parentTask.taskId)}" data-agent-key="${esc(parentTask.currentOwner || parentTask.agentKey || '')}" data-proj-id="${esc(parentTask.projectId || '')}">${esc(parentTask.title || parentTask.taskId)}</button>
              ${formatTaskTrackingBadge(parentTask)}
            </div>
            <div class="task-dispatch-actions">
              <button type="button" class="subtle-btn" data-enter-task="${esc(parentTask.taskId)}" data-agent-key="${esc(parentTask.currentOwner || parentTask.agentKey || '')}" data-proj-id="${esc(parentTask.projectId || '')}">打开父任务</button>
            </div>
          </div>
        </section>
      ` : ''}

      <section class="task-pure-section">
        <div class="task-pure-section-head">任务目标与指令</div>
        <div class="task-pure-body">${esc(task.directive || '（无详细指令）')}</div>
      </section>

      ${errorHtml}
      ${conclusionHtml}
      ${planHtml}

      <section class="task-pure-section">
        <div class="task-pure-section-head">下游派发关系树（直属子任务 ${childCount}）</div>
        ${dispatchTreeHtml || '<div class="muted" style="font-size:12.5px;">暂无下游派发子任务（叶子执行任务）</div>'}
      </section>
    </div>
  `;
}
