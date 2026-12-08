/**
 * Views layer: sole owner of board task hierarchy and card presentation.
 * Exports renderBoardView for the board main view and task selection flow.
 */

import { apiClient } from '../api/client.js';
import { state, resolveProjectAgentKey, resolveProjectName } from '../state/store.js';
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
import { isHumanApprovalRequired } from '../operators/status-selector.js';
import { withPreservedScroll } from '../operators/scroll-preserve.js';
import { deferIfEditing } from '../operators/render-guard.js';

export function renderBoardView({ targetTitleEl, targetContentEl, agent, agentState, sessionHeader, openPanel }) {
  targetTitleEl.textContent = `Board · ${agent.name}`;
  const projId = state.projId;
  const isGlobalCeoBoard = agent.role === 'ceo';
  const isImplicitFocused = Boolean(
    agent.role === 'implicit' && state.selectedTaskId,
  );
  const rawScoped = Array.isArray(agentState.tasks) ? agentState.tasks : state.tasks;
  const allKnown = Array.isArray(state.allTasks) && state.allTasks.length > 0 ? state.allTasks : rawScoped;
  const poolMap = new Map();
  for (const t of rawScoped) poolMap.set(t.taskId, t);
  if (isGlobalCeoBoard) {
    for (const t of allKnown) {
      if (!poolMap.has(t.taskId)) poolMap.set(t.taskId, t);
    }
  } else if (!isImplicitFocused && projId) {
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
  const { childrenByParent } = buildTaskHierarchy(scopedTasks);
  const liveStatusSet = new Set(['running', 'waiting', 'blocked']);
  const pendingStatusSet = new Set(['queued', 'created', 'ready_for_review']);
  const activeScoped = scopedTasks.filter((t) => !t.archived);
  const liveIds = new Set(activeScoped.filter((t) => liveStatusSet.has(t.status)).map((t) => t.taskId));
  const pendingIds = new Set(activeScoped.filter((t) => pendingStatusSet.has(t.status)).map((t) => t.taskId));
  // Strict single-bucket partition by each task's OWN status:
  // A succeeded parent NEVER enters `inProgressTasks` just because it has a running child —
  // the running child itself is promoted to `inProgressTasks`, while the succeeded parent
  // stays cleanly in `completedTasks` (zero duplicate cards, zero "已完成" under "在线运行中").
  const inProgressTasks = sortNewestFirst(
    activeScoped.filter((t) => liveStatusSet.has(t.status) && (!t.parentTaskId || !liveIds.has(t.parentTaskId))),
  );
  const pendingTasks = sortNewestFirst(
    activeScoped.filter((t) => pendingStatusSet.has(t.status) && (!t.parentTaskId || (!liveIds.has(t.parentTaskId) && !pendingIds.has(t.parentTaskId)))),
  );
  const nowDate = new Date();
  const todayStartMs = new Date(nowDate.getFullYear(), nowDate.getMonth(), nowDate.getDate()).getTime();
  const weekStartMs = nowDate.getTime() - (7 * 24 * 60 * 60 * 1000);
  const parseTsMs = (iso) => {
    const ms = Date.parse(String(iso || ''));
    return Number.isFinite(ms) ? ms : 0;
  };
  const allCompletedPool = sortNewestFirst(
    scopedTasks.filter((t) => !t.archived && ['succeeded', 'failed', 'stopped'].includes(t.status)),
  );
  const todayCompletedCount = allCompletedPool.filter((t) => Math.max(parseTsMs(t.updatedAt), parseTsMs(t.createdAt)) >= todayStartMs).length;
  const weekCompletedCount = allCompletedPool.filter((t) => Math.max(parseTsMs(t.updatedAt), parseTsMs(t.createdAt)) >= weekStartMs).length;
  const explicitHistoryWindow = targetContentEl.dataset.boardHistoryWindow;
  const historyWindow = explicitHistoryWindow
    || (todayCompletedCount > 0 ? 'today' : (weekCompletedCount > 0 ? '7d' : 'all'));
  const completedTasks = allCompletedPool.filter((t) => {
    if (historyWindow === 'all') return true;
    const ts = Math.max(parseTsMs(t.updatedAt), parseTsMs(t.createdAt));
    return historyWindow === '7d' ? ts >= weekStartMs : ts >= todayStartMs;
  });

  const renderBoardTreeNode = (t, depth = 0, visited = new Set(), opts = {}) => {
    if (visited.has(t.taskId)) return '';
    const nextVisited = new Set(visited);
    nextVisited.add(t.taskId);
    const children = sortNewestFirst(childrenByParent.get(t.taskId) || []);
    const brief = String(t.checkpoint?.title || t.checkpoint?.summary || t.directive || '').replace(/\s+/g, ' ').trim();
    const targetImplicitKey = t.agentKey || resolveProjectAgentKey(t.projectId, 'implicit') || agent.key;
    const isLiveNode = isLiveTaskStatus(t);
    // Completed/terminal nodes ALWAYS default to collapsed (even inside a running parent tree);
    // incomplete/live nodes default to expanded unless explicitly collapsed by opts.
    const openNode = opts.defaultOpen === false ? false : isLiveNode;
    const timeLabel = formatTimelineTime(t.updatedAt || t.createdAt);
    const childrenHtml = children.map((c) => renderBoardTreeNode(c, depth + 1, nextVisited, opts)).join('');

    if (depth > 0) {
      const roleLabel = t.subagentRole || formatOwnerLabel(t.currentOwner || t.agentKey, t.ownerDisplayName);
      const modelBadge = t.providerId || t.modelOverride ? ` · ${t.providerId || 'default'}${t.modelOverride ? `/${t.modelOverride}` : ''}` : '';
      const headHtml = `
        <span class="board-node-title-row">
          <span class="board-role-pill">${esc(roleLabel)}</span>
          <strong class="board-node-title">${esc(t.title)}</strong>
          ${modelBadge ? `<span class="muted" style="font-size:10.5px;">${esc(modelBadge)}</span>` : ''}
        </span>
        <span class="board-node-meta-row">
          ${timeLabel ? `<span class="timeline-time-pill">${esc(timeLabel)}</span>` : ''}
          ${formatTaskTrackingBadge(t)}
          <button type="button" class="subtle-btn" data-open-callchain-task="${esc(t.taskId)}">调用链</button>
          <button type="button" class="subtle-btn" data-jump-implicit-runtime="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || targetImplicitKey)}" data-proj-id="${esc(t.projectId || projId || '')}">${isLiveNode ? '进入 Runtime →' : '查看'}</button>
          ${(!isLiveNode && t.status === 'succeeded' && t.subagentRole === 'auditor') ? `<button type="button" class="subtle-btn danger-btn" data-audit-rework-task="${esc(t.taskId)}">打回整改</button>` : ''}
        </span>
      `;
      const bodyHtml = `
        ${brief ? `<div class="muted card-clamp-2" style="font-size:11px;padding-left:22px;" title="点击展开或收起全文">${esc(brief)}</div>` : ''}
        ${renderPlanChecklistHtml(t.planSteps, isLiveTaskStatus(t.status), t.status)}
      `;
      return renderWinTreeNode({ cardClass: 'board-tree-child', headHtml, bodyHtml, childrenHtml, open: openNode });
    }

    const ownerRole = formatOwnerLabel(t.currentOwner || t.agentKey, t.ownerDisplayName);
    const internalAp = t.pendingApproval
      && t.pendingApproval.requiresHuman === false
      && t.pendingApproval.currentApprover
      && t.pendingApproval.currentApprover !== 'human'
      ? t.pendingApproval
      : null;
    const internalFlowHint = internalAp
      ? `<div class="muted" style="font-size:11px;padding-left:22px;">内部审批（非人工）：${esc(formatOwnerLabel(internalAp.requestedBy || t.agentKey))} → ${esc(formatOwnerLabel(internalAp.currentApprover))} 自动处理中</div>`
      : '';
    const projBadgeHtml = (isGlobalCeoBoard && t.projectId)
      ? `<span class="board-count-pill">${esc(resolveProjectName(t.projectId))}</span>`
      : '';
    const rootHead = `
      <span class="board-node-title-row">
        ${projBadgeHtml}
        <strong class="board-node-title">${esc(t.title)}</strong>
        <span class="board-role-pill">${esc(ownerRole)}</span>
        ${children.length > 0 ? `<span class="board-count-pill">含 ${children.length} 个派发子任务</span>` : ''}
      </span>
      <span class="board-node-meta-row">
        ${timeLabel ? `<span class="timeline-time-pill">${esc(timeLabel)}</span>` : ''}
        ${formatTaskTrackingBadge(t)}
      </span>
    `;
    const rootBody = `
      ${brief ? `<div class="muted card-clamp-2" style="font-size:11.5px;padding-left:22px;" title="点击展开或收起全文">${esc(brief)}</div>` : ''}
      ${internalFlowHint}
      <div class="board-chain-flow" style="padding-left:22px;">
        <span>派发：${esc(formatOwnerLabel(t.creatorId))} → 责任人：${esc(ownerRole)}</span>
        <button type="button" class="subtle-btn" data-open-callchain-task="${esc(t.taskId)}">调用链</button>
        <button type="button" class="subtle-btn" data-jump-implicit-runtime="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || targetImplicitKey)}" data-proj-id="${esc(t.projectId || projId || '')}">${isLiveNode ? '进入 Runtime →' : '查看会话 →'}</button>
        ${(!isLiveNode && t.status === 'succeeded' && t.subagentRole === 'auditor') ? `<button type="button" class="subtle-btn danger-btn" data-audit-rework-task="${esc(t.taskId)}" title="按本次审计意见打回项目负责人继续整改">按审计意见打回整改</button>` : ''}
        ${!isLiveNode ? `<button type="button" class="subtle-btn" data-archive-task="${esc(t.taskId)}">归档</button>` : ''}
      </div>
      ${renderPlanChecklistHtml(t.planSteps, isLiveNode, t.status)}
    `;
    return renderWinTreeNode({ cardClass: 'sub-card board-chain-card', headHtml: rootHead, bodyHtml: rootBody, childrenHtml, open: openNode });
  };

  const renderCompletedGroupedHtml = () => {
    const sliced = completedTasks.slice(0, 40);
    if (sliced.length === 0) {
      return `<div class="muted">${historyWindow === 'today' ? '今日暂无已完成任务（可切换「近 7 天」或「全部历史」查看）' : '该时间范围内暂无已完成任务'}</div>`;
    }
    if (!isGlobalCeoBoard) {
      return `<ul class="win-tree timeline-list">${sliced.map((t) => renderBoardTreeNode(t, 0, new Set(), { defaultOpen: false })).join('')}</ul>`;
    }
    const groups = new Map();
    for (const t of sliced) {
      const pid = t.projectId || 'global';
      if (!groups.has(pid)) groups.set(pid, []);
      groups.get(pid).push(t);
    }
    return Array.from(groups.entries()).map(([pid, list]) => {
      const pname = resolveProjectName(pid);
      return `<details class="sub-card" style="margin-bottom:8px;">
        <summary style="cursor:pointer;display:flex;align-items:center;justify-content:space-between;gap:8px;font-weight:600;font-size:13px;">
          <span>${esc(pname)}</span>
          <span class="board-count-pill">${list.length} 项已完成</span>
        </summary>
        <ul class="win-tree timeline-list" style="margin-top:8px;">${list.map((t) => renderBoardTreeNode(t, 0, new Set(), { defaultOpen: false })).join('')}</ul>
      </details>`;
    }).join('');
  };

  const completedFoldOpen = targetContentEl.dataset.boardCompletedOpen === '1';
  const historyBoardHtml = `
    <details class="sub-card board-completed-fold" data-board-completed-fold="1"${completedFoldOpen ? ' open' : ''} style="margin-top:12px;">
      <summary style="cursor:pointer;display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;font-weight:600;font-size:13px;">
        <span>二、已完成与历史任务（默认折叠 · ${completedTasks.length}）</span>
        <span class="dash-seg-toggle" role="tablist" aria-label="已完成时间范围">
          <button type="button" class="dash-seg-btn${historyWindow === 'today' ? ' is-active' : ''}" data-board-history-window="today">今日 (${todayCompletedCount})</button>
          <button type="button" class="dash-seg-btn${historyWindow === '7d' ? ' is-active' : ''}" data-board-history-window="7d">近 7 天 (${weekCompletedCount})</button>
          <button type="button" class="dash-seg-btn${historyWindow === 'all' ? ' is-active' : ''}" data-board-history-window="all">全部历史 (${allCompletedPool.length})</button>
        </span>
      </summary>
      <div style="margin-top:10px;">
        ${completedTasks.length > 0 ? `<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;margin-bottom:8px;padding:6px 8px;border-radius:8px;background:rgba(56,189,248,0.06);border:1px solid rgba(56,189,248,0.2);">
          <button type="button" class="subtle-btn" data-board-batch-select-all="1" style="font-size:11.5px;padding:3px 8px;">全选本页</button>
          <button type="button" class="subtle-btn" data-board-batch-clear="1" style="font-size:11.5px;padding:3px 8px;">取消全选</button>
          <button type="button" class="send-btn" data-board-batch-audit="1" style="font-size:11.5px;padding:3px 10px;">批量并发独立 Review</button>
          <span class="muted" data-board-batch-status="1" style="font-size:11.5px;">勾选已完成任务后可批量并发发起独立 Review</span>
        </div>` : ''}
        ${renderCompletedGroupedHtml()}
        <div class="debug-section-title" style="margin-top:10px;">搜索已归档任务（恢复）</div>
        <form class="waiting-form archive-search-form" data-archive-search-form="board">
          <input type="search" class="archive-search-input" placeholder="输入关键词搜索已归档任务..." />
          <button type="submit" class="send-btn">搜索</button>
        </form>
        <div class="archive-search-results" data-archive-results="board"></div>
      </div>
    </details>
  `;

  const pendingApprovals = Array.isArray(agentState.approvals) ? agentState.approvals : [];
  const humanApprovals = pendingApprovals.filter((t) => isHumanApprovalRequired(t));

  const renderHumanApprovalCard = (apTask) => {
    const ap = apTask.pendingApproval;
    const askOpts = Array.isArray(apTask.pendingAsk?.options) ? apTask.pendingAsk.options : [];
    const hasAskOpts = askOpts.length > 0;
    const isPermission = ap?.kind === 'permission' && !hasAskOpts;
    const reason = apTask.pendingAsk?.question || ap?.reason || apTask.waitingQuestion || apTask.error?.message || '等待审批或补充信息';
    const cardProjName = resolveProjectName(apTask.projectId || '');
    const sourceAgentLabel = formatOwnerLabel(ap?.requestedBy || apTask.proxyAgent || apTask.agentKey || '');
    const kindBanner = hasAskOpts
      ? `<div class="muted" style="font-size:11.5px;color:#fcd34d;margin:2px 0;">需要你裁决以下 ${askOpts.length} 个方案（点击任意选项直接提交）：</div>`
      : (isPermission
        ? `<div class="muted" style="font-size:11.5px;color:#93c5fd;margin:2px 0;">权限申请${ap?.toolName ? ` · 工具：${esc(ap.toolName)}` : ''}${ap?.path ? ` · 路径：${esc(ap.path)}` : ''}</div>`
        : '');
    const isMultiSelect = Boolean(apTask.pendingAsk?.multiSelect);
    const multiSelSet = state.askMultiSelectedByTask?.get?.(apTask.taskId) || new Set();
    const savedDraft = String(state.waitingDrafts?.get?.(apTask.taskId) || '');
    const audit = apTask.auditAdvice || null;
    const auditRunning = audit && audit.status === 'running';
    const auditFailed = audit && audit.status === 'failed';
    const auditDone = audit && !auditRunning && !auditFailed && Boolean(String(audit.advice || '').trim());
    const auditHtml = auditRunning
      ? `<div class="muted" style="margin-top:8px;padding:8px 10px;border-radius:8px;border:1px solid rgba(56,189,248,0.35);background:rgba(56,189,248,0.08);font-size:12px;">🔍 独立 Reviewer 正在核查代码与事实并生成裁决建议，请稍候...</div>`
      : (auditDone
        ? `<div style="margin-top:8px;padding:9px 11px;border-radius:8px;border:1px solid rgba(56,189,248,0.45);background:rgba(56,189,248,0.09);font-size:12px;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:4px;">
              <strong style="color:#7dd3fc;">🔍 独立审计建议</strong>
              <button type="button" class="subtle-btn" style="padding:2px 8px;font-size:11.5px;" data-inbox-apply-audit="${esc(apTask.taskId)}" data-audit-advice="${esc(encodeURIComponent(audit.advice))}">填入「其他」并打回</button>
            </div>
            <div style="white-space:pre-wrap;line-height:1.5;color:#e2e8f0;">${esc(audit.advice)}</div>
          </div>`
        : (auditFailed
          ? `<div class="muted" style="margin-top:8px;padding:8px 10px;border-radius:8px;border:1px solid rgba(248,113,113,0.4);background:rgba(248,113,113,0.08);font-size:12px;">⚠️ 独立审计未完成：${esc(audit.advice || '未知错误')}</div>`
          : ''));
    const auditBtnHtml = `<button type="button" class="subtle-btn" data-inbox-audit-task="${esc(apTask.taskId)}"${auditRunning ? ' disabled' : ''}>${auditRunning ? '独立审计中...' : (auditDone ? '重新独立审计' : '独立审计')}</button>`;
    const askMenuHtml = hasAskOpts
      ? `<div class="ask-choice-menu" role="menu" aria-label="请选择裁决方案" style="margin-top:6px;">${askOpts.map((o, idx) => {
          const label = String(o?.label || '');
          const isCustom = label.includes('自定义') || label.startsWith('其他');
          if (isMultiSelect && !isCustom) {
            const checked = multiSelSet.has(label);
            return `<button type="button" class="ask-choice-item${checked ? ' is-selected' : ''}" data-ask-task="${esc(apTask.taskId)}" data-ask-opt="${esc(label)}" data-ask-multi-toggle="true" aria-pressed="${checked ? 'true' : 'false'}">
              <span class="ask-choice-idx">${checked ? '☑' : '☐'}</span>
              <span class="ask-choice-label">${esc(label)}</span>
              <span class="ask-choice-arrow">${checked ? '✓' : '+'}</span>
            </button>`;
          }
          return `<button type="button" class="ask-choice-item${isCustom ? ' ask-choice-custom' : ''}" data-ask-task="${esc(apTask.taskId)}" data-ask-opt="${esc(label)}"${isCustom ? ' data-ask-custom="true"' : ''}>
            <span class="ask-choice-idx">${idx + 1}</span>
            <span class="ask-choice-label">${esc(label)}</span>
            <span class="ask-choice-arrow">${isCustom ? '✎' : '›'}</span>
          </button>`;
        }).join('')}</div>
        <form class="waiting-form" data-waiting-task="${esc(apTask.taskId)}" data-ask-multi="${isMultiSelect ? '1' : '0'}" style="margin-top:6px;">
          <input type="text" value="${esc(savedDraft)}" placeholder="${isMultiSelect ? '可选：输入额外自定义选项或补充说明...' : '或直接输入自定义裁决（输入即默认选最后一项）...'}"${isMultiSelect ? '' : ' required'} />
          ${isMultiSelect
            ? `<button type="button" class="send-btn" data-ask-multi-submit="${esc(apTask.taskId)}">提交已选${multiSelSet.size > 0 ? ` (${multiSelSet.size})` : ''}</button>`
            : '<button type="submit" class="send-btn">提交</button>'}
        </form>`
      : '';
    const actionButtonsHtml = hasAskOpts
      ? `${auditBtnHtml}
         <button type="button" class="subtle-btn danger-btn" data-reject-task="${esc(apTask.taskId)}">拒绝并关闭</button>
         <button type="button" class="subtle-btn" data-enter-task="${esc(apTask.taskId)}" data-agent-key="${esc(apTask.proxyAgent || apTask.pendingAsk?.askedBy || apTask.agentKey || state.agentKey || '')}" data-proj-id="${esc(apTask.projectId || projId || '')}">查看详情 / 会话 →</button>`
      : `${auditBtnHtml}
         <button type="button" class="send-btn" data-approve-task="${esc(apTask.taskId)}">批准并继续</button>
         <button type="button" class="subtle-btn danger-btn" data-reject-task="${esc(apTask.taskId)}">拒绝并关闭</button>
         <button type="button" class="subtle-btn" data-enter-task="${esc(apTask.taskId)}" data-agent-key="${esc(apTask.proxyAgent || apTask.agentKey || state.agentKey || '')}" data-proj-id="${esc(apTask.projectId || projId || '')}">直达审批 / 反馈 →</button>`;
    return `<div class="sub-card board-chain-card" data-approval-task="${esc(apTask.taskId)}">
      <div class="board-chain-head">
        <strong>${esc(apTask.title)}</strong>
        ${formatTaskTrackingBadge(apTask)}
      </div>
      <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;margin:2px 0 4px 0;font-size:11.5px;">
        <span class="badge" style="background:rgba(34,197,94,0.14);color:#86efac;border-color:rgba(34,197,94,0.35);">项目：${esc(cardProjName)}</span>
        ${sourceAgentLabel ? `<span class="badge">来源：${esc(sourceAgentLabel)}</span>` : ''}
      </div>
      ${kindBanner}
      <div class="muted card-clamp-2" style="font-size:11.5px;white-space:pre-wrap;" title="点击展开或收起全文">${esc(reason)}</div>
      ${auditHtml}
      ${askMenuHtml}
      <div class="approval-actions" style="margin-top:6px;">
        ${actionButtonsHtml}
      </div>
    </div>`;
  };

  const renderGroupedHumanApprovals = () => {
    if (humanApprovals.length === 0) {
      return ['<div class="muted">当前无需你处理的审批项</div>'];
    }
    const groups = new Map();
    for (const t of humanApprovals) {
      const pid = t.projectId || 'global';
      if (!groups.has(pid)) groups.set(pid, []);
      groups.get(pid).push(t);
    }
    if (!isGlobalCeoBoard && groups.size <= 1) {
      return humanApprovals.map(renderHumanApprovalCard);
    }
    return Array.from(groups.entries()).map(([pid, list]) => {
      const pname = resolveProjectName(pid);
      return `<details open class="sub-card" style="margin-bottom:10px;border-color:rgba(96,165,250,0.3);">
        <summary style="cursor:pointer;display:flex;align-items:center;justify-content:space-between;gap:8px;font-weight:600;font-size:13px;padding:2px 0;">
          <span>项目：${esc(pname)}</span>
          <span class="board-count-pill">${list.length} 项待审批</span>
        </summary>
        <div style="display:flex;flex-direction:column;gap:8px;margin-top:8px;">
          ${list.map(renderHumanApprovalCard).join('')}
        </div>
      </details>`;
    });
  };

  const approvalsSectionHtml = [
    `<div class="debug-section-title" style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
      <span>需要你处理的审批 / 裁决（${humanApprovals.length}）</span>
      <button type="button" class="subtle-btn" data-open-approval-inbox="1" style="font-size:11.5px;padding:2px 8px;">打开统一审批收件箱 →</button>
    </div>`,
    ...renderGroupedHumanApprovals(),
  ];

  const findProjectNode = (pid) => {
    if (!pid) return null;
    for (const gp of state.globalProjects || []) {
      if (gp.id === pid) return gp;
    }
    for (const ws of state.workspaces || []) {
      for (const p of ws.projects || []) {
        if (p.id === pid) return p;
      }
    }
    return null;
  };
  const currentProjectNode = (!isGlobalCeoBoard && projId) ? findProjectNode(projId) : null;
  const autoAuditEnabled = Boolean(currentProjectNode?.autoAuditEnabled);
  const autoAuditBugThreshold = Number.isFinite(Number(currentProjectNode?.autoAuditBugThreshold))
    ? Number(currentProjectNode.autoAuditBugThreshold)
    : 2;
  const autoDispatchBugsEnabled = Boolean(currentProjectNode?.autoDispatchBugsEnabled);
  const autoDispatchIdleThreshold = Number.isFinite(Number(currentProjectNode?.autoDispatchIdleThreshold))
    ? Number(currentProjectNode.autoDispatchIdleThreshold)
    : 3;

  const projectReviewBarHtml = (!isGlobalCeoBoard && projId)
    ? `<div class="sub-card" style="display:flex;flex-direction:column;gap:8px;padding:8px 10px;">
        <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
          <span class="muted" style="font-size:12px;">独立 Reviewer 审查本项目最新提交（架构一致性、代码冗余与整改建议）</span>
          <button type="button" class="send-btn" data-project-code-review="${esc(projId)}" style="padding:4px 12px;font-size:12px;">项目 Review</button>
        </div>
        <div style="display:flex;align-items:center;gap:14px;flex-wrap:wrap;padding-top:6px;border-top:1px solid rgba(148,163,184,0.16);font-size:12px;" data-project-automation-bar="${esc(projId)}">
          <label style="display:inline-flex;align-items:center;gap:6px;cursor:pointer;">
            <input type="checkbox" data-proj-auto-audit="${esc(projId)}"${autoAuditEnabled ? ' checked' : ''} />
            <span>自动审计</span>
          </label>
          <label style="display:inline-flex;align-items:center;gap:4px;color:#94a3b8;">
            <span>活跃 Bug ≤</span>
            <input type="number" min="0" max="100" value="${esc(String(autoAuditBugThreshold))}" data-proj-auto-audit-threshold="${esc(projId)}" style="width:52px;padding:2px 6px;border-radius:6px;border:1px solid rgba(148,163,184,0.3);background:rgba(15,23,42,0.65);color:#e2e8f0;font-size:12px;" />
            <span>时触发</span>
          </label>
          <span style="color:rgba(148,163,184,0.35);">|</span>
          <label style="display:inline-flex;align-items:center;gap:6px;cursor:pointer;">
            <input type="checkbox" data-proj-auto-dispatch="${esc(projId)}"${autoDispatchBugsEnabled ? ' checked' : ''} />
            <span>空闲自动派发 Bug</span>
          </label>
          <label style="display:inline-flex;align-items:center;gap:4px;color:#94a3b8;">
            <span>运行任务 &lt;</span>
            <input type="number" min="1" max="32" value="${esc(String(autoDispatchIdleThreshold))}" data-proj-auto-dispatch-threshold="${esc(projId)}" style="width:52px;padding:2px 6px;border-radius:6px;border:1px solid rgba(148,163,184,0.3);background:rgba(15,23,42,0.65);color:#e2e8f0;font-size:12px;" />
            <span>时派给显式 Agent</span>
          </label>
          <span class="muted" data-proj-auto-status="${esc(projId)}" style="font-size:11px;margin-left:auto;">${(autoAuditEnabled || autoDispatchBugsEnabled) ? '已开启' : '默认关闭'}</span>
        </div>
      </div>`
    : '';

  const nextBoardHtml = [
    sessionHeader,
    projectReviewBarHtml,
    ...approvalsSectionHtml,
    `<div class="debug-section-title">一、在线运行中（${inProgressTasks.length}）</div>`,
    inProgressTasks.length > 0 ? `<ul class="win-tree">${inProgressTasks.map((t) => renderBoardTreeNode(t, 0, new Set(), { defaultOpen: true })).join('')}</ul>` : '<div class="muted">暂无进行中的任务</div>',
    `<div class="debug-section-title">待进行 / 待 Agent 验收（${pendingTasks.length}）</div>`,
    pendingTasks.length > 0 ? `<ul class="win-tree">${pendingTasks.map((t) => renderBoardTreeNode(t, 0, new Set(), { defaultOpen: true })).join('')}</ul>` : '<div class="muted">暂无待进行任务</div>',
    historyBoardHtml,
    `<div class="debug-section-title">Board 待办清单</div>`,
    `<form class="waiting-form" id="panel-board-form"><input type="text" placeholder="新增待办事项..." required /><button type="submit" class="send-btn">添加</button></form>`,
    ...((agentState.board?.todos || []).map((t) => `<div class="sub-card">${esc(t)}</div>`)),
  ].join('');

  if (targetContentEl.dataset.renderedPanelKind === 'board' && targetContentEl.dataset.lastBoardHtml === nextBoardHtml) {
    return;
  }
  if (deferIfEditing(targetContentEl, () => renderBoardView({ targetTitleEl, targetContentEl, agent, agentState, projId, isGlobalCeoBoard }))) {
    return;
  }
  withPreservedScroll(targetContentEl, () => {
    targetContentEl.innerHTML = nextBoardHtml;
    targetContentEl.dataset.renderedPanelKind = 'board';
    targetContentEl.dataset.lastBoardHtml = nextBoardHtml;
  });

  const completedFoldEl = targetContentEl.querySelector('[data-board-completed-fold]');
  completedFoldEl?.addEventListener('toggle', () => {
    targetContentEl.dataset.boardCompletedOpen = completedFoldEl.open ? '1' : '0';
  });

  targetContentEl.querySelectorAll('[data-board-history-window]').forEach((btn) => {
    btn.addEventListener('click', (ev) => {
      ev.preventDefault();
      ev.stopPropagation();
      const nextWin = btn.getAttribute('data-board-history-window') || 'today';
      targetContentEl.dataset.boardCompletedOpen = '1';
      if (targetContentEl.dataset.boardHistoryWindow === nextWin && completedFoldEl?.open) return;
      targetContentEl.dataset.boardHistoryWindow = nextWin;
      delete targetContentEl.dataset.lastBoardHtml;
      renderBoardView({ targetTitleEl, targetContentEl, agent, agentState, sessionHeader, openPanel });
    });
  });

  targetContentEl.querySelectorAll('button[data-project-code-review]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const pid = btn.getAttribute('data-project-code-review');
      if (!pid) return;
      btn.disabled = true;
      btn.textContent = '启动项目 Review 中...';
      try {
        const res = await apiClient.reviewProject(pid);
        const rtTask = res?.task?.snapshot || res?.task;
        if (rtTask?.taskId) {
          btn.textContent = '已启动独立 Review（见侧栏独立 Reviewer）';
          setTimeout(() => {
            btn.disabled = false;
            btn.textContent = '项目 Review';
          }, 3000);
        } else {
          btn.disabled = false;
          btn.textContent = '项目 Review';
        }
      } catch {
        btn.disabled = false;
        btn.textContent = '项目 Review';
      }
    });
  });

  targetContentEl.querySelectorAll('[data-project-automation-bar]').forEach((bar) => {
    const pid = bar.getAttribute('data-project-automation-bar');
    if (!pid) return;
    const auditCb = bar.querySelector(`[data-proj-auto-audit="${pid}"]`);
    const auditNum = bar.querySelector(`[data-proj-auto-audit-threshold="${pid}"]`);
    const dispCb = bar.querySelector(`[data-proj-auto-dispatch="${pid}"]`);
    const dispNum = bar.querySelector(`[data-proj-auto-dispatch-threshold="${pid}"]`);
    const statusEl = bar.querySelector(`[data-proj-auto-status="${pid}"]`);
    const saveAutomation = async () => {
      const payload = {
        autoAuditEnabled: Boolean(auditCb?.checked),
        autoAuditBugThreshold: Math.max(0, Math.min(100, Number.parseInt(auditNum?.value || '2', 10) || 0)),
        autoDispatchBugsEnabled: Boolean(dispCb?.checked),
        autoDispatchIdleThreshold: Math.max(1, Math.min(32, Number.parseInt(dispNum?.value || '3', 10) || 3)),
      };
      if (statusEl) statusEl.textContent = '保存中...';
      try {
        const res = await apiClient.updateProject(pid, payload);
        const updated = res?.project;
        if (updated) {
          const target = findProjectNode(pid);
          if (target) {
            target.autoAuditEnabled = Boolean(updated.autoAuditEnabled);
            target.autoAuditBugThreshold = Number(updated.autoAuditBugThreshold ?? payload.autoAuditBugThreshold);
            target.autoDispatchBugsEnabled = Boolean(updated.autoDispatchBugsEnabled);
            target.autoDispatchIdleThreshold = Number(updated.autoDispatchIdleThreshold ?? payload.autoDispatchIdleThreshold);
          }
        }
        if (statusEl) {
          statusEl.textContent = (payload.autoAuditEnabled || payload.autoDispatchBugsEnabled)
            ? '已保存 · 已开启'
            : '已保存 · 已关闭';
        }
      } catch (err) {
        if (statusEl) statusEl.textContent = `保存失败：${err?.message || 'error'}`;
      }
    };
    auditCb?.addEventListener('change', saveAutomation);
    auditNum?.addEventListener('change', saveAutomation);
    dispCb?.addEventListener('change', saveAutomation);
    dispNum?.addEventListener('change', saveAutomation);
  });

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
