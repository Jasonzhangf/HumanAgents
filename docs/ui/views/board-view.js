/**
 * Views layer: sole owner of board task hierarchy and card presentation.
 * Exports renderBoardView for the board main view and task selection flow.
 */

import { apiClient } from '../api/client.js';
import { state, resolveProjectAgentKey } from '../state/store.js';
import {
  esc,
  formatOwnerLabel,
  buildTaskHierarchy,
  isLiveTaskStatus,
  formatTimelineTime,
  sortNewestFirst,
} from '../operators/task-tree.js';
import { formatTaskTrackingBadge } from '../components/status-badge.js';
import { renderWinTreeNode, renderPlanChecklistHtml } from '../components/win-tree.js';

export function renderBoardView({ targetTitleEl, targetContentEl, agent, agentState, sessionHeader, openPanel }) {
  targetTitleEl.textContent = `Board · ${agent.name}`;
  const projId = state.projId;
  const isImplicitFocused = Boolean(
    agent.role === 'implicit' && state.selectedTaskId,
  );
  const rawScoped = Array.isArray(agentState.tasks) ? agentState.tasks : state.tasks;
  const allKnown = Array.isArray(state.allTasks) && state.allTasks.length > 0 ? state.allTasks : rawScoped;
  const poolMap = new Map();
  for (const t of rawScoped) poolMap.set(t.taskId, t);
  if (!isImplicitFocused && projId) {
    for (const t of allKnown) {
      if (t.projectId === projId || t.agentKey === agent.key) {
        if (!poolMap.has(t.taskId)) poolMap.set(t.taskId, t);
      }
    }
  }
  let addedDescendant = true;
  while (addedDescendant) {
    addedDescendant = false;
    for (const t of allKnown) {
      if (t.parentTaskId && poolMap.has(t.parentTaskId) && !poolMap.has(t.taskId)) {
        poolMap.set(t.taskId, t);
        addedDescendant = true;
      }
    }
  }
  const mergedTasks = Array.from(poolMap.values());
  const scopedTasks = isImplicitFocused
    ? mergedTasks.filter((t) => t.taskId === state.selectedTaskId || t.parentTaskId === state.selectedTaskId)
    : mergedTasks;
  const { roots: rootTasks, childrenByParent } = buildTaskHierarchy(scopedTasks);
  const isLiveSt = (st) => ['running', 'queued', 'waiting', 'blocked'].includes(st);
  const hasLiveDescendant = (t, seen = new Set()) => {
    if (seen.has(t.taskId)) return false;
    seen.add(t.taskId);
    const kids = childrenByParent.get(t.taskId) || [];
    return kids.some((c) => isLiveSt(c.status) || hasLiveDescendant(c, seen));
  };
  const inProgressTasks = sortNewestFirst(
    rootTasks.filter((t) => ['running', 'waiting', 'blocked'].includes(t.status) || hasLiveDescendant(t)),
  );
  const pendingTasks = sortNewestFirst(
    rootTasks.filter((t) => !inProgressTasks.includes(t) && ['queued', 'created', 'ready_for_review'].includes(t.status)),
  );
  const completedTasks = sortNewestFirst(
    rootTasks.filter((t) => !inProgressTasks.includes(t) && !pendingTasks.includes(t)),
  );

  const renderBoardTreeNode = (t, depth = 0, visited = new Set()) => {
    if (visited.has(t.taskId)) return '';
    const nextVisited = new Set(visited);
    nextVisited.add(t.taskId);
    const children = sortNewestFirst(childrenByParent.get(t.taskId) || []);
    const brief = String(t.checkpoint?.title || t.checkpoint?.summary || t.directive || '').replace(/\s+/g, ' ').trim();
    const targetImplicitKey = t.agentKey || resolveProjectAgentKey(t.projectId, 'implicit') || agent.key;
    const isLiveNode = isLiveTaskStatus(t);
    const timeLabel = formatTimelineTime(t.updatedAt || t.createdAt);
    const childrenHtml = children.map((c) => renderBoardTreeNode(c, depth + 1, nextVisited)).join('');

    if (depth > 0) {
      const roleLabel = t.subagentRole || formatOwnerLabel(t.currentOwner || t.agentKey, t.ownerDisplayName);
      const modelBadge = t.providerId || t.modelOverride ? ` · ${t.providerId || 'default'}${t.modelOverride ? `/${t.modelOverride}` : ''}` : '';
      const headHtml = `
        <span style="display:inline-flex;align-items:center;gap:6px;flex:1;min-width:0;">
          <span class="board-role-pill">${esc(roleLabel)}</span>
          <strong style="overflow:hidden;text-overflow:ellipsis;">${esc(t.title)}</strong>
          ${modelBadge ? `<span class="muted" style="font-size:10.5px;">${esc(modelBadge)}</span>` : ''}
        </span>
        <span style="display:inline-flex;align-items:center;gap:6px;flex-shrink:0;">
          ${timeLabel ? `<span class="timeline-time-pill">${esc(timeLabel)}</span>` : ''}
          ${formatTaskTrackingBadge(t)}
          <button type="button" class="subtle-btn" data-open-callchain-task="${esc(t.taskId)}">调用链</button>
          <button type="button" class="subtle-btn" data-jump-implicit-runtime="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || targetImplicitKey)}" data-proj-id="${esc(t.projectId || projId || '')}">${isLiveNode ? '进入 Runtime →' : '查看'}</button>
        </span>
      `;
      const bodyHtml = `
        ${brief ? `<div class="muted" style="font-size:11px;padding-left:22px;">${esc(brief.slice(0, 88))}${brief.length > 88 ? '…' : ''}</div>` : ''}
        ${renderPlanChecklistHtml(t.planSteps, isLiveTaskStatus(t.status), t.status)}
      `;
      return renderWinTreeNode({ cardClass: 'board-tree-child', headHtml, bodyHtml, childrenHtml, open: true });
    }

    const ownerRole = formatOwnerLabel(t.currentOwner || t.agentKey, t.ownerDisplayName);
    const rootHead = `
      <span style="display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap;flex:1;min-width:0;">
        <strong>${esc(t.title)}</strong>
        <span class="board-role-pill">${esc(ownerRole)}</span>
        ${children.length > 0 ? `<span class="board-count-pill">含 ${children.length} 个派发子任务</span>` : ''}
      </span>
      <span style="display:inline-flex;align-items:center;gap:6px;flex-shrink:0;">
        ${timeLabel ? `<span class="timeline-time-pill">${esc(timeLabel)}</span>` : ''}
        ${formatTaskTrackingBadge(t)}
      </span>
    `;
    const rootBody = `
      ${brief ? `<div class="muted" style="font-size:11.5px;padding-left:22px;">${esc(brief.slice(0, 100))}${brief.length > 100 ? '…' : ''}</div>` : ''}
      <div class="board-chain-flow" style="padding-left:22px;">
        <span>派发：${esc(formatOwnerLabel(t.creatorId))} → 责任人：${esc(ownerRole)}</span>
        <button type="button" class="subtle-btn" data-open-callchain-task="${esc(t.taskId)}">调用链</button>
        <button type="button" class="subtle-btn" data-jump-implicit-runtime="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || targetImplicitKey)}" data-proj-id="${esc(t.projectId || projId || '')}">${isLiveNode ? '进入 Runtime →' : '查看会话 →'}</button>
        ${!isLiveNode ? `<button type="button" class="subtle-btn" data-archive-task="${esc(t.taskId)}">归档</button>` : ''}
      </div>
      ${renderPlanChecklistHtml(t.planSteps, isLiveNode, t.status)}
    `;
    return renderWinTreeNode({ cardClass: 'sub-card board-chain-card', headHtml: rootHead, bodyHtml: rootBody, childrenHtml, open: true });
  };

  const historyBoardHtml = `
    <div class="debug-section-title" style="margin-top:12px;">二、历史时间线（最新在上 → 历史在下 · ${completedTasks.length}）</div>
    ${completedTasks.length > 0
      ? `<ul class="win-tree timeline-list">${completedTasks.slice(0, 20).map((t) => renderBoardTreeNode(t, 0)).join('')}</ul>`
      : '<div class="muted">暂无未归档历史记录</div>'}
    <div class="debug-section-title" style="margin-top:10px;">搜索已归档任务（恢复）</div>
    <form class="waiting-form archive-search-form" data-archive-search-form="board">
      <input type="search" class="archive-search-input" placeholder="输入关键词搜索已归档任务..." />
      <button type="submit" class="send-btn">搜索</button>
    </form>
    <div class="archive-search-results" data-archive-results="board"></div>
  `;

  const pendingApprovals = Array.isArray(agentState.approvals) ? agentState.approvals : [];
  const approvalsSectionHtml = [
    `<div class="debug-section-title">受阻与待审批（需处理）（${pendingApprovals.length}）</div>`,
    ...(pendingApprovals.length > 0
      ? pendingApprovals.map((apTask) => {
          const ap = apTask.pendingApproval;
          const reason = ap?.reason || apTask.waitingQuestion || apTask.error?.message || '等待审批或补充信息';
          const chain = ap && Array.isArray(ap.escalationChain)
            ? ap.escalationChain.map((l) => (l === 'human' ? '人类审批' : formatOwnerLabel(l))).join(' → ')
            : '';
          return `<div class="sub-card board-chain-card" data-approval-task="${esc(apTask.taskId)}">
            <div class="board-chain-head">
              <strong>${esc(apTask.title)}</strong>
              ${formatTaskTrackingBadge(apTask)}
            </div>
            <div class="muted" style="font-size:11.5px;">${esc(reason)}</div>
            ${chain ? `<div class="approval-chain">上报链路：${esc(chain)}</div>` : ''}
            <div class="approval-actions" style="margin-top:4px;">
              <button type="button" class="send-btn" data-approve-task="${esc(apTask.taskId)}">批准并继续</button>
              <button type="button" class="subtle-btn danger-btn" data-reject-task="${esc(apTask.taskId)}">拒绝并关闭</button>
              <button type="button" class="subtle-btn" data-enter-task="${esc(apTask.taskId)}" data-agent-key="${esc(apTask.agentKey || state.agentKey || '')}" data-proj-id="${esc(apTask.projectId || projId || '')}">直达审批 / 反馈 →</button>
            </div>
          </div>`;
        })
      : ['<div class="muted">当前无待审批或受阻项</div>']),
  ];

  const nextBoardHtml = [
    sessionHeader,
    ...approvalsSectionHtml,
    `<div class="debug-section-title">一、在线任务 · 进行中的任务树（${inProgressTasks.length}）</div>`,
    inProgressTasks.length > 0 ? `<ul class="win-tree">${inProgressTasks.map((t) => renderBoardTreeNode(t, 0)).join('')}</ul>` : '<div class="muted">暂无进行中的任务</div>',
    `<div class="debug-section-title">待进行 / 待验收任务（${pendingTasks.length}）</div>`,
    pendingTasks.length > 0 ? `<ul class="win-tree">${pendingTasks.map((t) => renderBoardTreeNode(t, 0)).join('')}</ul>` : '<div class="muted">暂无待进行任务</div>',
    historyBoardHtml,
    `<div class="debug-section-title">Board 待办清单</div>`,
    `<form class="waiting-form" id="panel-board-form"><input type="text" placeholder="新增待办事项..." required /><button type="submit" class="send-btn">添加</button></form>`,
    ...((agentState.board?.todos || []).map((t) => `<div class="sub-card">${esc(t)}</div>`)),
  ].join('');

  if (targetContentEl.dataset.lastBoardHtml === nextBoardHtml) {
    return;
  }
  const prevBoardScroll = targetContentEl.scrollTop || 0;
  targetContentEl.innerHTML = nextBoardHtml;
  targetContentEl.dataset.lastBoardHtml = nextBoardHtml;
  targetContentEl.scrollTop = prevBoardScroll;

  document.getElementById('panel-board-form')?.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const input = ev.target.querySelector('input');
    const item = input.value.trim();
    if (!item) return;
    await apiClient.addBoardTodo(agent.key, item);
    delete targetContentEl.dataset.lastBoardHtml;
    await openPanel('board');
  });
}
