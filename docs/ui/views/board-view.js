/**
 * Views layer: sole owner of Project Center Board (Dual Scope: Project Board & Task/Leader Board,
 * Filter Bar with real counts, Kanban 4-column board, and List table view).
 * Strictly consumes backend `/api/projects/{id}/center` board projection & `availableOperations`
 * (zero `legacyFallback`, zero frontend permission guessing).
 */

import { apiClient } from '../api/client.js';
import { state, resolveProjectName } from '../state/store.js';
import {
  esc,
  formatOwnerLabel,
  sortNewestFirst,
  ensureProjectCenterViewStyles,
} from '../operators/task-tree.js';
import {
  renderBoardKanbanCardHtml,
  renderBoardListRowHtml,
} from '../components/task-card.js';
import {
  openTaskDetailDrawer,
  resolveTaskFromCenterOrPool,
} from '../components/task-detail-drawer.js';
import { formatTaskTrackingBadge } from '../components/status-badge.js';
import { isDesignMemberTask, isHumanApprovalRequired } from '../operators/status-selector.js';
import { withPreservedScroll } from '../operators/scroll-preserve.js';
import { captureFoldState, restoreFoldState } from '../operators/fold-state.js';
import { deferIfEditing } from '../operators/render-guard.js';
import { bindActionTable } from '../operators/dom-action-table.js';
import {
  renderSwarmBoardPanelHtml,
  bindSwarmBoardHandlers,
} from '../components/swarm-board-panel.js';
import {
  isBoardLaneInProgress,
  isBoardLanePending,
  isTaskReadyForReview,
  resolveBoardLane,
  isDesignRunning,
  isDesignWaitingHuman,
  isDesignActive,
  resolveDesignStatusDisplay,
} from '../operators/op-table.js';

export const BOARD_COLUMN_SPECS = Object.freeze([
  Object.freeze({ key: 'pending',        label: '待执行', emptyText: '暂无待执行任务' }),
  Object.freeze({ key: 'in_progress',    label: '执行中', emptyText: '暂无执行中任务' }),
  Object.freeze({ key: 'pending_review', label: '待审查', emptyText: '暂无待审查任务' }),
  Object.freeze({ key: 'done',           label: '已结束', emptyText: '暂无已结束任务' }),
]);

export const BOARD_FILTER_SPECS = Object.freeze([
  Object.freeze({ id: 'all',           label: '全部任务', countKey: 'all' }),
  Object.freeze({ id: 'mine',          label: '我的任务', countKey: 'mine' }),
  Object.freeze({ id: 'pendingReview', label: '待审查',   countKey: 'pendingReview' }),
  Object.freeze({ id: 'done',          label: '已结束',   countKey: 'ended' }),
]);

const TERMINAL_OUTCOME_BADGE_TABLE = Object.freeze({
  failed: Object.freeze({ label: '失败', cls: 'pc-biz-failed' }),
  stopped: Object.freeze({ label: '已停止', cls: 'pc-biz-waiting' }),
});

function resolveTaskTerminalKey(task) {
  if (!task) return '';
  const outcome = String(task.terminalOutcome || '').trim().toLowerCase();
  if (outcome === 'failed' || outcome === 'stopped') return outcome;
  const st = String(task.status || '').trim().toLowerCase();
  if (st === 'failed' || st === 'stopped') return st;
  const biz = String(task.businessStatus || '').trim().toLowerCase();
  if (biz === 'failed' || biz === 'stopped') return biz;
  return '';
}

function summarizeTerminalBreakdown(items = []) {
  let done = 0;
  let failed = 0;
  let stopped = 0;
  for (const t of items) {
    const key = resolveTaskTerminalKey(t);
    if (key === 'failed') failed += 1;
    else if (key === 'stopped') stopped += 1;
    else done += 1;
  }
  return { done, failed, stopped, ended: items.length };
}

function renderBoardKanbanCardWithTerminalBadge(task, opts) {
  const html = renderBoardKanbanCardHtml(task, opts);
  const termKey = resolveTaskTerminalKey(task);
  const badge = TERMINAL_OUTCOME_BADGE_TABLE[termKey];
  if (!badge) return html;
  const badgeHtml = `<span class="pc-status-badge ${esc(badge.cls)} pc-terminal-outcome-badge" data-terminal-outcome="${esc(termKey)}">${esc(badge.label)}</span>`;
  return html.replace(/(<div class="pc-kanban-card-title">[\s\S]*?<\/div>)/, `$1<div class="pc-terminal-badge-row">${badgeHtml}</div>`);
}

export const BOARD_LIST_COLUMNS = Object.freeze([
  '工作内容',
  '负责人',
  '状态',
  '当前进展',
  '依赖',
  '交付',
]);

function bucketLegacyTasksByBackendLane(tasks) {
  const columns = { pending: [], in_progress: [], pending_review: [], done: [] };
  const list = Array.isArray(tasks) ? tasks.filter((t) => t && !isDesignMemberTask(t)) : [];
  for (const t of sortNewestFirst(list)) {
    const lane = resolveBoardLane(t);
    if (!lane || lane === 'archived') continue;
    if (lane === 'completed') {
      columns.done.push(t);
    } else if (lane === 'ready_for_review' || isTaskReadyForReview(t)) {
      columns.pending_review.push(t);
    } else if (isBoardLaneInProgress(t)) {
      columns.in_progress.push(t);
    } else if (isBoardLanePending(t)) {
      columns.pending.push(t);
    }
  }
  return columns;
}

/**
 * Normalize backend `center.board` projection (or derive lane buckets strictly from backend `boardLane`
 * when center projection is unavailable).
 */
export function normalizeBoardProjection(boardData, fallbackTasks = [], opts = {}) {
  const viewerAgentKey = String(opts.viewerAgentKey || '').trim();
  if (boardData && typeof boardData === 'object' && boardData.columns && typeof boardData.columns === 'object') {
    const columns = {
      pending: Array.isArray(boardData.columns.pending) ? boardData.columns.pending : [],
      in_progress: Array.isArray(boardData.columns.in_progress) ? boardData.columns.in_progress : [],
      pending_review: Array.isArray(boardData.columns.pending_review) ? boardData.columns.pending_review : [],
      done: Array.isArray(boardData.columns.done) ? boardData.columns.done : [],
    };
    const allItems = [...columns.pending, ...columns.in_progress, ...columns.pending_review, ...columns.done];
    const doneBreakdown = summarizeTerminalBreakdown(columns.done);
    const counts = {
      all: Number.isFinite(Number(boardData.counts?.all)) ? Number(boardData.counts.all) : allItems.length,
      mine: Number.isFinite(Number(boardData.counts?.mine))
        ? Number(boardData.counts.mine)
        : (viewerAgentKey ? allItems.filter((t) => isMyTask(t, viewerAgentKey)).length : 0),
      pendingReview: Number.isFinite(Number(boardData.counts?.pendingReview))
        ? Number(boardData.counts.pendingReview)
        : columns.pending_review.length,
      done: Number.isFinite(Number(boardData.counts?.done))
        ? Number(boardData.counts.done)
        : doneBreakdown.done,
      failed: Number.isFinite(Number(boardData.counts?.failed))
        ? Number(boardData.counts.failed)
        : doneBreakdown.failed,
      stopped: Number.isFinite(Number(boardData.counts?.stopped))
        ? Number(boardData.counts.stopped)
        : doneBreakdown.stopped,
      ended: Number.isFinite(Number(boardData.counts?.ended))
        ? Number(boardData.counts.ended)
        : doneBreakdown.ended,
    };
    const rootTaskId = boardData.rootTaskId || opts.rootTaskId || null;
    return {
      scope: boardData.scope === 'task' || Boolean(rootTaskId) ? 'task' : 'project',
      rootTaskId,
      goalTitle: boardData.goalTitle || null,
      leader: boardData.leader || opts.defaultLeader || '',
      counts,
      columns,
    };
  }

  const columns = bucketLegacyTasksByBackendLane(fallbackTasks);
  const allItems = [...columns.pending, ...columns.in_progress, ...columns.pending_review, ...columns.done];
  const doneBreakdown = summarizeTerminalBreakdown(columns.done);
  const rootTaskId = opts.rootTaskId || null;
  const rootMatch = rootTaskId ? allItems.find((t) => t.taskId === rootTaskId) : null;
  return {
    scope: rootTaskId ? 'task' : 'project',
    rootTaskId,
    goalTitle: rootMatch?.title || null,
    leader: rootMatch?.owner || rootMatch?.currentOwner || opts.defaultLeader || '',
    counts: {
      all: allItems.length,
      mine: viewerAgentKey ? allItems.filter((t) => isMyTask(t, viewerAgentKey)).length : 0,
      pendingReview: columns.pending_review.length,
      done: doneBreakdown.done,
      failed: doneBreakdown.failed,
      stopped: doneBreakdown.stopped,
      ended: doneBreakdown.ended,
    },
    columns,
  };
}

function isMyTask(task, viewerAgentKey) {
  if (!task || !viewerAgentKey) return false;
  return task.owner === viewerAgentKey
    || task.currentOwner === viewerAgentKey
    || task.agentKey === viewerAgentKey
    || task.issuer === viewerAgentKey
    || task.creatorId === viewerAgentKey;
}

/**
 * Filter normalized board columns according to the active filter pill (`all | mine | pendingReview | done`).
 */
export function filterBoardColumns(boardProjection, { filter = 'all', viewerAgentKey = '' } = {}) {
  const src = boardProjection?.columns || { pending: [], in_progress: [], pending_review: [], done: [] };
  const activeFilter = BOARD_FILTER_SPECS.some((f) => f.id === filter) ? filter : 'all';
  if (activeFilter === 'all') {
    return {
      pending: [...(src.pending || [])],
      in_progress: [...(src.in_progress || [])],
      pending_review: [...(src.pending_review || [])],
      done: [...(src.done || [])],
    };
  }
  if (activeFilter === 'pendingReview') {
    return {
      pending: [],
      in_progress: [],
      pending_review: [...(src.pending_review || [])],
      done: [],
    };
  }
  if (activeFilter === 'done') {
    return {
      pending: [],
      in_progress: [],
      pending_review: [],
      done: [...(src.done || [])],
    };
  }
  // 'mine'
  const matchMine = (t) => isMyTask(t, viewerAgentKey);
  return {
    pending: (src.pending || []).filter(matchMine),
    in_progress: (src.in_progress || []).filter(matchMine),
    pending_review: (src.pending_review || []).filter(matchMine),
    done: (src.done || []).filter(matchMine),
  };
}

function flattenColumns(columns) {
  return [
    ...(columns.in_progress || []),
    ...(columns.pending_review || []),
    ...(columns.pending || []),
    ...(columns.done || []),
  ];
}

function renderHumanApprovalBanner(approvals, projId) {
  const humanApprovals = (Array.isArray(approvals) ? approvals : []).filter(isHumanApprovalRequired);
  if (humanApprovals.length === 0) return '';
  return `
    <section class="sub-card" data-board-approvals="1" style="border-color:rgba(245,158,11,0.4);">
      <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;margin-bottom:8px;">
        <strong style="font-size:13px;">需要你处理的审批 / 裁决（${humanApprovals.length}）</strong>
        <button type="button" class="subtle-btn" data-open-approval-inbox="1" style="font-size:11.5px;padding:2px 8px;">打开统一审批收件箱 →</button>
      </div>
      <div style="display:flex;flex-direction:column;gap:8px;">
        ${humanApprovals.slice(0, 6).map((apTask) => {
          const ap = apTask.pendingApproval;
          const reason = ap?.reason || apTask.pendingAsk?.question || apTask.waitingQuestion || '';
          return `<div class="sub-card" data-approval-task="${esc(apTask.taskId)}" style="padding:8px 10px;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
              <strong>${esc(apTask.title)}</strong>
              ${formatTaskTrackingBadge(apTask)}
            </div>
            ${reason ? `<div class="muted" style="font-size:11.5px;margin-top:4px;white-space:pre-wrap;">${esc(reason)}</div>` : ''}
            <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;margin-top:6px;">
              <button type="button" class="subtle-btn" data-board-open-task="${esc(apTask.taskId)}">查看任务详情</button>
              <button type="button" class="subtle-btn" data-enter-task="${esc(apTask.taskId)}" data-agent-key="${esc(apTask.proxyAgent || apTask.agentKey || '')}" data-proj-id="${esc(apTask.projectId || projId || '')}">进入会话处理 →</button>
            </div>
          </div>`;
        }).join('')}
      </div>
    </section>`;
}

function renderDesignZoneHtml(designs, designsError) {
  if (designsError) {
    return `<section class="board-zone board-zone-design" aria-label="Design 协同设计"><div class="sub-card">读取 Design 失败：${esc(designsError)} <button type="button" class="subtle-btn" data-board-retry-design="1">重试</button></div></section>`;
  }
  const list = Array.isArray(designs) ? designs : [];
  if (list.length === 0) return '';
  const active = list.filter(isDesignActive);
  if (active.length === 0) return '';
  return `
    <section class="sub-card board-zone-design" aria-label="进行中的 Design 协同设计">
      <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:6px;">
        <strong style="font-size:12.5px;">Design 协同设计（进行中 ${active.length}）</strong>
        <span class="muted" style="font-size:11.5px;">运行 ${list.filter(isDesignRunning).length} · 待介入 ${list.filter(isDesignWaitingHuman).length}</span>
      </div>
      <div style="display:flex;flex-direction:column;gap:6px;">
        ${active.slice(0, 4).map((d) => {
          const base = resolveDesignStatusDisplay(d);
          const title = String(d?.title || d?.goal || d?.designId || '未命名设计').replace(/\s+/g, ' ').trim();
          return `<div class="board-design-row ${base.cls}" data-jump-design="${esc(d.designId)}" data-project-id="${esc(d.projectId || '')}">
            <div class="board-design-main">
              <div class="board-design-title-line">${base.dot}<strong class="board-design-title">${esc(title)}</strong></div>
              <div class="board-design-sub"><span class="board-design-status ${base.cls}">${esc(base.label)}</span></div>
            </div>
            <button type="button" class="subtle-btn" data-jump-design="${esc(d.designId)}" data-project-id="${esc(d.projectId || '')}">${esc(base.btnText)}</button>
          </div>`;
        }).join('')}
      </div>
    </section>`;
}

/**
 * Pure HTML builder for Project Center Board (Kanban + List + Dual Scope + Filter Bar).
 */
export function renderBoardViewHtml(model, uiState = {}) {
  const board = model.board;
  const viewMode = uiState.viewMode === 'list' ? 'list' : 'kanban';
  const activeFilter = BOARD_FILTER_SPECS.some((f) => f.id === uiState.filter) ? uiState.filter : 'all';
  const filteredColumns = filterBoardColumns(board, {
    filter: activeFilter,
    viewerAgentKey: model.viewerAgentKey || '',
  });
  const flatTasks = flattenColumns(filteredColumns);
  const leaders = Array.isArray(model.leaders) ? model.leaders : [];
  const leaderRootIds = new Set(leaders.map((l) => l.rootTaskId));
  const leaderLabel = board.leader ? formatOwnerLabel(board.leader) : '默认执行负责人';

  const scopeBannerHtml = board.scope === 'task' && board.rootTaskId
    ? `<div class="pc-scope-banner" data-board-scope="task" data-board-root-task="${esc(board.rootTaskId)}">
        <div class="pc-scope-title-group">
          <button type="button" class="subtle-btn" data-board-scope-clear="1">← 返回项目看板</button>
          <span class="board-count-pill">目标看板</span>
          <span class="pc-scope-title">${esc(board.goalTitle || board.rootTaskId)}</span>
          <span class="board-role-pill">Leader：${esc(leaderLabel)}</span>
        </div>
        <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
          <button type="button" class="subtle-btn" data-board-open-graph="${esc(board.rootTaskId)}">查看目标依赖图 →</button>
        </div>
      </div>`
    : `<div class="pc-scope-banner" data-board-scope="project">
        <div class="pc-scope-title-group">
          <span class="board-count-pill">项目全局看板</span>
          <span class="pc-scope-title">${esc(model.projDisplayName || '项目看板')}</span>
          ${board.leader ? `<span class="board-role-pill">执行负责人：${esc(leaderLabel)}</span>` : ''}
        </div>
        ${leaders.length > 0
          ? `<div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
              <label class="muted" style="font-size:11.5px;">切换目标看板：</label>
              <select class="pc-pill-btn" data-board-leader-select="1" aria-label="切换目标看板">
                <option value="">全部项目任务</option>
                ${leaders.map((l) => `<option value="${esc(l.rootTaskId)}"${board.rootTaskId === l.rootTaskId ? ' selected' : ''}>${esc(l.title || l.rootTaskId)} (${esc(formatOwnerLabel(l.leader))})</option>`).join('')}
              </select>
            </div>`
          : ''}
      </div>`;

  const endedTotal = Number(board.counts?.ended ?? board.columns.done.length);
  const endedDone = Number(board.counts?.done ?? 0);
  const endedFailed = Number(board.counts?.failed ?? 0);
  const endedStopped = Number(board.counts?.stopped ?? 0);
  const heroKpisHtml = `
    <div class="board-hero-bar sub-card">
      <div class="board-hero-kpis">
        <span class="board-kpi-pill${board.columns.in_progress.length > 0 ? ' is-live' : ''}">${board.columns.in_progress.length > 0 ? '<span class="pulse-dot"></span>' : ''}执行中 <strong>${board.columns.in_progress.length}</strong></span>
        <span class="board-kpi-pill">待执行 <strong>${board.columns.pending.length}</strong></span>
        <span class="board-kpi-pill">待审查 <strong>${board.columns.pending_review.length}</strong></span>
        <span class="board-kpi-pill" data-board-ended-kpi="1">已结束 <strong>${endedTotal}</strong> <span class="board-ended-breakdown">（成功 ${endedDone} / 失败 ${endedFailed} / 已停止 ${endedStopped}）</span></span>
      </div>
      <div class="board-hero-actions">
        ${model.currentAddr ? `<span class="agent-addr-pill" title="当前项目入口寻址">${esc(model.currentAddr)}</span>` : ''}
        ${model.agentName ? `<button type="button" class="send-btn" data-enter-explicit-session="1" style="font-size:11.5px;padding:4px 10px;">进入 ${esc(model.agentName)} 会话 →</button>` : ''}
      </div>
    </div>`;

  const toolbarHtml = `
    <div class="pc-toolbar" data-board-toolbar="1">
      <div class="pc-filter-pills" role="tablist" aria-label="任务筛选">
        ${BOARD_FILTER_SPECS.map((f) => {
          const count = Number(board.counts?.[f.countKey] ?? 0);
          return `<button type="button" role="tab" class="pc-pill-btn${activeFilter === f.id ? ' active' : ''}" data-board-filter="${esc(f.id)}" aria-selected="${activeFilter === f.id ? 'true' : 'false'}">
            <span>${esc(f.label)}</span>
            <span class="pc-pill-count">${count}</span>
          </button>`;
        }).join('')}
      </div>
      <div class="pc-mode-switch" role="group" aria-label="视图模式切换">
        <button type="button" class="pc-mode-btn${viewMode === 'kanban' ? ' active' : ''}" data-board-mode="kanban" aria-pressed="${viewMode === 'kanban' ? 'true' : 'false'}">看板</button>
        <button type="button" class="pc-mode-btn${viewMode === 'list' ? ' active' : ''}" data-board-mode="list" aria-pressed="${viewMode === 'list' ? 'true' : 'false'}">列表</button>
      </div>
    </div>`;

  const cardOpts = {
    readOnly: Boolean(uiState.readOnly),
    memberBusinessStatuses: model.memberBusinessStatuses,
    memberRuntimeStatuses: model.memberRuntimeStatuses,
  };

  const kanbanHtml = `
    <div class="pc-kanban-grid" data-board-view="kanban">
      ${BOARD_COLUMN_SPECS.map((col) => {
        const items = filteredColumns[col.key] || [];
        const colBreakdown = col.key === 'done'
          ? (activeFilter === 'mine'
            ? summarizeTerminalBreakdown(items)
            : { done: endedDone, failed: endedFailed, stopped: endedStopped })
          : null;
        const colBreakdownHtml = colBreakdown
          ? `<span class="board-ended-breakdown" data-board-col-breakdown="1">（成功 ${colBreakdown.done} / 失败 ${colBreakdown.failed} / 已停止 ${colBreakdown.stopped}）</span>`
          : '';
        return `<section class="pc-kanban-col" data-board-col="${esc(col.key)}" aria-label="${esc(col.label)}">
          <header class="pc-kanban-col-head">
            <span>${esc(col.label)}${colBreakdownHtml}</span>
            <span class="board-count-pill">${items.length}</span>
          </header>
          <div class="pc-kanban-col-body">
            ${items.length > 0
              ? items.map((t) => renderBoardKanbanCardWithTerminalBadge(t, {
                  ...cardOpts,
                  canFocusScope: board.scope === 'project' && (leaderRootIds.has(t.taskId) || !t.parentTaskId),
                })).join('')
              : `<div class="muted" style="font-size:12px;padding:8px 2px;">${esc(col.emptyText)}</div>`}
          </div>
        </section>`;
      }).join('')}
    </div>`;

  const listHtml = `
    <div class="pc-table-wrap" data-board-view="list">
      <table class="pc-list-table">
        <thead>
          <tr>${BOARD_LIST_COLUMNS.map((col) => `<th>${esc(col)}</th>`).join('')}</tr>
        </thead>
        <tbody>
          ${flatTasks.length > 0
            ? flatTasks.map((t) => renderBoardListRowHtml(t, cardOpts)).join('')
            : `<tr><td colspan="${BOARD_LIST_COLUMNS.length}" class="muted" style="text-align:center;padding:18px;">当前筛选条件下暂无任务</td></tr>`}
        </tbody>
      </table>
    </div>`;

  const loadingBannerHtml = model.loading
    ? '<div class="muted" style="font-size:12px;padding:4px 2px;">正在同步项目看板投影…</div>'
    : (model.error ? `<div class="task-error" style="font-size:12px;">加载项目看板失败：${esc(model.error)}</div>` : '');

  const todos = Array.isArray(model.todos) ? model.todos : [];
  const todoSectionHtml = model.showTodoForm
    ? `<details class="sub-card" data-fold-key="board-todos" style="margin-top:4px;">
        <summary style="cursor:pointer;font-size:12.5px;font-weight:600;">Board 待办清单（${todos.length}）</summary>
        <div style="margin-top:8px;display:flex;flex-direction:column;gap:6px;">
          <form class="waiting-form" id="panel-board-form"><input type="text" placeholder="新增待办事项..." required /><button type="submit" class="send-btn">添加</button></form>
          ${todos.map((item) => `<div class="sub-card">${esc(item)}</div>`).join('')}
        </div>
      </details>`
    : '';

  const swarmBoardHtml = renderSwarmBoardPanelHtml(model.swarmBoard, {
    projectId: model.projId || '',
    foldKey: `board-swarm:${model.projId || 'global'}`,
    showComposer: !uiState.readOnly,
  });

  return `
    <div class="pc-view-shell" data-pc-board-shell="1">
      ${heroKpisHtml}
      ${scopeBannerHtml}
      ${loadingBannerHtml}
      ${renderHumanApprovalBanner(model.approvals, model.projId)}
      ${toolbarHtml}
      ${viewMode === 'list' ? listHtml : kanbanHtml}
      ${swarmBoardHtml}
      ${renderDesignZoneHtml(model.designs, model.designsError)}
      ${todoSectionHtml}
    </div>`;
}

function normalizeRenderBoardArgs(arg1, arg2, arg3) {
  if (arg1 && typeof arg1 === 'object' && ('innerHTML' in arg1 || typeof arg1.querySelector === 'function')) {
    const data = arg2 && typeof arg2 === 'object' ? arg2 : {};
    const callbacks = arg3 && typeof arg3 === 'object' ? arg3 : {};
    return {
      targetContentEl: arg1,
      targetTitleEl: data.targetTitleEl || null,
      center: data.center || data,
      boardData: data.boardData || data.center?.board || data.board || null,
      rootTaskId: data.rootTaskId || data.center?.rootTaskId || null,
      proj: data.proj || (data.projectId ? { id: data.projectId, name: data.projectName } : null),
      agent: data.agent || null,
      agentState: data.agentState || null,
      viewerAgentKey: data.viewerAgentKey || data.agent?.key || state.agentKey || '',
      loading: Boolean(data.loading),
      error: data.error || '',
      ...callbacks,
    };
  }
  return arg1 || {};
}

export function renderBoardView(arg1, arg2, arg3) {
  const renderArgs = normalizeRenderBoardArgs(arg1, arg2, arg3);
  const {
    targetTitleEl,
    targetContentEl,
    agent = null,
    agentState = null,
    currentAddr = '',
    designs = [],
    designsError = '',
    proj = null,
    center = null,
    boardData = null,
    rootTaskId = null,
    viewerAgentKey = '',
    loading = false,
    error = '',
    openPanel = null,
    closePanel = null,
    openTaskDetail = null,
    onSelectTask = null,
    onChangeScope = null,
    onScopeChange = null,
    openScopedGraph = null,
    onOpenGraph = null,
    openDoc = null,
    onOpenDoc = null,
    openAgentSession = null,
    onEnterSession = null,
    refreshCenter = null,
  } = renderArgs;

  if (!targetContentEl) return;
  ensureProjectCenterViewStyles();

  const projId = proj?.id || center?.projectId || state.projId || '';
  const isGlobalCeoBoard = agent?.role === 'ceo';
  const projDisplayName = isGlobalCeoBoard
    ? '全局总控 (CEO)'
    : String(center?.projectName || resolveProjectName(projId, proj?.name) || agent?.name || '项目').replace(/\s*项目$/, '');
  if (targetTitleEl) {
    targetTitleEl.textContent = `Board · ${projDisplayName}`;
  }

  const effectiveViewerKey = viewerAgentKey || agent?.key || state.agentKey || '';
  const effectiveRootTaskId = rootTaskId || center?.board?.rootTaskId || center?.rootTaskId || null;
  const fallbackTasks = Array.isArray(agentState?.tasks) && agentState.tasks.length > 0
    ? agentState.tasks
    : (Array.isArray(state.tasks) ? state.tasks : []);

  const boardProjection = normalizeBoardProjection(
    boardData || center?.board || null,
    fallbackTasks,
    {
      rootTaskId: effectiveRootTaskId,
      viewerAgentKey: effectiveViewerKey,
      defaultLeader: agent?.key || '',
    },
  );

  const activeFilter = targetContentEl.dataset.boardFilter || 'all';
  const viewMode = targetContentEl.dataset.boardViewMode || 'kanban';
  const model = {
    projId,
    projDisplayName,
    agentName: agent?.name || '',
    currentAddr,
    viewerAgentKey: effectiveViewerKey,
    board: boardProjection,
    swarmBoard: center?.swarmBoard || null,
    leaders: Array.isArray(center?.graph?.leaders) ? center.graph.leaders : [],
    approvals: Array.isArray(agentState?.approvals) ? agentState.approvals : [],
    designs,
    designsError,
    loading,
    error,
    todos: Array.isArray(agentState?.board?.todos) ? agentState.board.todos : [],
    showTodoForm: Boolean(agent?.key && agentState?.board),
    memberBusinessStatuses: renderArgs.memberBusinessStatuses || null,
    memberRuntimeStatuses: renderArgs.memberRuntimeStatuses || null,
  };

  const nextBoardHtml = renderBoardViewHtml(model, { filter: activeFilter, viewMode });

  if (targetContentEl.dataset.renderedPanelKind === 'board' && targetContentEl.dataset.lastBoardHtml === nextBoardHtml) {
    return;
  }
  if (deferIfEditing(targetContentEl, () => renderBoardView(renderArgs))) return;

  withPreservedScroll(targetContentEl, () => {
    const prevFolds = captureFoldState(targetContentEl);
    targetContentEl.innerHTML = nextBoardHtml;
    restoreFoldState(targetContentEl, prevFolds);
    targetContentEl.dataset.renderedPanelKind = 'board';
    targetContentEl.dataset.lastBoardHtml = nextBoardHtml;
  });

  const handleOpenTask = (taskId, focusTab = 'summary') => {
    const taskObj = resolveTaskFromCenterOrPool(taskId, center, null, fallbackTasks);
    const cb = openTaskDetail || onSelectTask;
    if (typeof cb === 'function') {
      cb(taskId, { ...(taskObj || { taskId }), focusTab });
      return;
    }
    openTaskDetailDrawer(taskObj || taskId, {
      center,
      projectId: projId,
      cwd: proj?.cwd || '',
      focusTab,
      openDoc: openDoc || onOpenDoc || ((p, cwd) => openPanel?.('doc', { path: p, cwd })),
      openAgentSession: openAgentSession || onEnterSession,
      openScopedBoard: (tid) => (onChangeScope || onScopeChange)?.(tid),
      openScopedGraph: openScopedGraph || onOpenGraph,
      refreshCenter,
    });
  };

  const handleChangeScope = (nextRootId) => {
    const cb = onChangeScope || onScopeChange;
    if (typeof cb === 'function') {
      cb(nextRootId || null);
      return;
    }
    delete targetContentEl.dataset.lastBoardHtml;
    renderBoardView({ ...renderArgs, rootTaskId: nextRootId || null });
  };

  targetContentEl._boardCtx = {
    renderArgs,
    handleOpenTask,
    handleChangeScope,
    openScopedGraph: openScopedGraph || onOpenGraph,
    openPanel,
    closePanel,
    agent,
  };

  if (targetContentEl.dataset.boardEntryBound !== '1') {
    targetContentEl.dataset.boardEntryBound = '1';
    bindActionTable(targetContentEl, [
      ['[data-board-filter]', (btn, ev) => {
        ev.preventDefault();
        const nextFilter = btn.getAttribute('data-board-filter') || 'all';
        targetContentEl.dataset.boardFilter = nextFilter;
        delete targetContentEl.dataset.lastBoardHtml;
        const latest = targetContentEl._boardCtx?.renderArgs;
        if (latest) renderBoardView(latest);
      }],
      ['[data-board-mode]', (btn, ev) => {
        ev.preventDefault();
        const nextMode = btn.getAttribute('data-board-mode') === 'list' ? 'list' : 'kanban';
        targetContentEl.dataset.boardViewMode = nextMode;
        delete targetContentEl.dataset.lastBoardHtml;
        const latest = targetContentEl._boardCtx?.renderArgs;
        if (latest) renderBoardView(latest);
      }],
      ['[data-board-scope-clear]', (_btn, ev) => {
        ev.preventDefault();
        targetContentEl._boardCtx?.handleChangeScope?.(null);
      }],
      ['[data-board-focus-root]', (btn, ev) => {
        ev.preventDefault();
        ev.stopPropagation();
        const tid = btn.getAttribute('data-board-focus-root');
        if (tid) targetContentEl._boardCtx?.handleChangeScope?.(tid);
      }],
      ['[data-board-open-graph]', (btn, ev) => {
        ev.preventDefault();
        const tid = btn.getAttribute('data-board-open-graph');
        const ctx = targetContentEl._boardCtx;
        if (typeof ctx?.openScopedGraph === 'function') {
          ctx.openScopedGraph(tid || null);
        } else {
          void ctx?.openPanel?.('graph', tid || null);
        }
      }],
      ['[data-board-card-action]', () => false],
      ['[data-board-open-task]', (el, ev) => {
        if (ev.target?.closest?.('[data-board-card-action], button[data-close-task], button[data-stop-task], button[data-resume-task], button[data-reopen-task], button[data-archive-task], button[data-audit-task]')) {
          return false;
        }
        ev.preventDefault();
        const tid = el.getAttribute('data-board-open-task');
        if (tid) targetContentEl._boardCtx?.handleOpenTask?.(tid);
      }],
      ['[data-enter-explicit-session]', (_btn, ev) => {
        ev.preventDefault();
        targetContentEl._boardCtx?.closePanel?.();
      }],
      ['[data-jump-design]', (el, ev) => {
        const designId = el.getAttribute('data-jump-design');
        if (!designId) return false;
        ev.preventDefault();
        state.activeDesignId = designId;
        const projectId = el.getAttribute('data-project-id') || '';
        void targetContentEl._boardCtx?.openPanel?.('design', { designId, projectId });
      }],
      ['[data-board-retry-design]', (_el, ev) => {
        ev.preventDefault();
        void targetContentEl._boardCtx?.openPanel?.('board', null);
      }],
    ]);

    targetContentEl.addEventListener('change', (ev) => {
      const sel = ev.target?.closest?.('[data-board-leader-select]');
      if (!sel) return;
      targetContentEl._boardCtx?.handleChangeScope?.(sel.value || null);
    });
  }

  bindSwarmBoardHandlers(targetContentEl, {
    projectId: projId,
    rootTaskId: center?.swarmBoard?.rootTaskId || effectiveRootTaskId || '',
    refreshFn: refreshCenter,
    onSelectTask: (tid) => handleOpenTask(tid),
  });

  const todoForm = targetContentEl.querySelector('#panel-board-form');
  if (todoForm && todoForm.dataset.bound !== '1') {
    todoForm.dataset.bound = '1';
    todoForm.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const input = todoForm.querySelector('input');
      const item = String(input?.value || '').trim();
      const ctx = targetContentEl._boardCtx;
      if (!item || !ctx?.agent?.key) return;
      await apiClient.addBoardTodo(ctx.agent.key, item);
      delete targetContentEl.dataset.lastBoardHtml;
      if (typeof ctx.openPanel === 'function') await ctx.openPanel('board');
    });
  }
}
