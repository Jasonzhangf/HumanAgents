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
import { isDesignMemberTask, isHumanApprovalRequired } from '../operators/status-selector.js';
import { withPreservedScroll } from '../operators/scroll-preserve.js';
import { captureFoldState, restoreFoldState } from '../operators/fold-state.js';
import { deferIfEditing } from '../operators/render-guard.js';
import { commitUiStateDelta } from '../operators/ui-state-dag.js';
import {
  isBoardLaneInProgress,
  isBoardLanePending,
  isDesignRunning,
  isDesignWaitingHuman,
  isDesignActive,
  resolveDesignStatusDisplay,
  isTaskWaitingOrBlocked,
  isTaskQueued,
  isTaskSucceeded,
  isTaskRunning,
  isTaskFailed,
  isTicketDone,
  isTicketFailed,
} from '../operators/op-table.js';
import {
  isTaskOpEnabled,
  resolveBoardLane,
  renderLastActivitySpanHtml,
  renderStallBadgeHtml,
  renderStallDiagnosisBannerHtml,
} from '../operators/task-activity.js';

export function renderBoardView(renderArgs) {
  const {
    targetTitleEl,
    targetContentEl,
    agent,
    agentState,
    currentAddr = '',
    designs = [],
    proj = null,
    completedSliceMeta = null,
    openPanel,
    closePanel,
  } = renderArgs;
  const projId = proj?.id || state.projId;
  const isGlobalCeoBoard = agent.role === 'ceo';
  const projDisplayName = isGlobalCeoBoard
    ? '全局总控 (CEO)'
    : String(resolveProjectName(projId, proj?.name) || agent.name).replace(/\s*项目$/, '');
  targetTitleEl.textContent = `Board · ${projDisplayName}`;
  const isImplicitFocused = Boolean(
    agent.role === 'implicit' && state.selectedTaskId,
  );
  const rawScoped = Array.isArray(agentState.tasks) ? agentState.tasks : state.tasks;
  const allKnown = (Array.isArray(state.allTasks) && state.allTasks.length > 0 ? state.allTasks : rawScoped)
    .filter((t) => !isDesignMemberTask(t));
  const poolMap = new Map();
  for (const t of rawScoped) {
    if (!isDesignMemberTask(t)) poolMap.set(t.taskId, t);
  }
  const belongsToCurrentProject = (t) => {
    if (!t || !projId) return false;
    if (t.projectId === projId || t.agentKey === agent.key) return true;
    if (String(t.agentKey || '').startsWith(`${projId}:`)) return true;
    if (String(t.currentOwner || '').startsWith(`${projId}:`)) return true;
    if (proj?.cwd && t.workspaceCwd && t.workspaceCwd === proj.cwd) return true;
    return false;
  };
  if (isGlobalCeoBoard) {
    for (const t of allKnown) {
      if (!poolMap.has(t.taskId)) poolMap.set(t.taskId, t);
    }
  } else if (!isImplicitFocused && projId) {
    for (const t of allKnown) {
      if (belongsToCurrentProject(t)) {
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
  const isInProgressBucket = isBoardLaneInProgress;
  const isPendingBucket = isBoardLanePending;
  const activeScoped = scopedTasks.filter((t) => {
    const lane = resolveBoardLane(t);
    return lane !== 'archived' && lane !== 'completed';
  });
  const liveIds = new Set(activeScoped.filter(isInProgressBucket).map((t) => t.taskId));
  const pendingIds = new Set(activeScoped.filter(isPendingBucket).map((t) => t.taskId));
  // Strict single-bucket partition backed by backend `boardLane` FSM classification:
  // A completed/closed parent NEVER enters `inProgressTasks` just because it has a running child —
  // the running child itself is promoted to `inProgressTasks`, while the completed parent
  // stays cleanly in `completedTasks` (zero duplicate cards, zero "已完成" under "在线运行中").
  const inProgressTasks = sortNewestFirst(
    activeScoped.filter((t) => isInProgressBucket(t) && (!t.parentTaskId || !liveIds.has(t.parentTaskId))),
  );
  const pendingTasks = sortNewestFirst(
    activeScoped.filter((t) => isPendingBucket(t) && (!t.parentTaskId || (!liveIds.has(t.parentTaskId) && !pendingIds.has(t.parentTaskId)))),
  );
  const nowDate = new Date();
  const todayStartMs = new Date(nowDate.getFullYear(), nowDate.getMonth(), nowDate.getDate()).getTime();
  const weekStartMs = nowDate.getTime() - (7 * 24 * 60 * 60 * 1000);
  const parseTsMs = (iso) => {
    const ms = Date.parse(String(iso || ''));
    return Number.isFinite(ms) ? ms : 0;
  };
  const allCompletedPool = sortNewestFirst(
    scopedTasks.filter((t) => resolveBoardLane(t) === 'completed'),
  );
  const completedTs = (t) => Math.max(parseTsMs(t.updatedAt), parseTsMs(t.createdAt));
  // Mutually exclusive completed time blocks: Today / Past 7 Days (excl. today) / Older (> 7d)
  const todayCompletedTasks = allCompletedPool.filter((t) => completedTs(t) >= todayStartMs);
  const weekCompletedTasks = allCompletedPool.filter((t) => {
    const ts = completedTs(t);
    return ts < todayStartMs && ts >= weekStartMs;
  });
  const olderCompletedTasks = allCompletedPool.filter((t) => completedTs(t) < weekStartMs);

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
          <button type="button" class="subtle-btn" data-jump-implicit-runtime="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || targetImplicitKey)}" data-proj-id="${esc(t.projectId || projId || '')}">${isLiveNode ? '进入会话 →' : '查看会话 →'}</button>
          ${(!isLiveNode && isTaskSucceeded(t) && t.subagentRole === 'auditor') ? `<button type="button" class="subtle-btn danger-btn" data-audit-rework-task="${esc(t.taskId)}">打回整改</button>` : ''}
        </span>
      `;
      const bodyHtml = `
        ${brief ? `<div class="muted card-clamp-2" style="font-size:11px;padding-left:22px;" title="点击展开或收起全文">${esc(brief)}</div>` : ''}
        ${renderPlanChecklistHtml(t.planSteps, isLiveTaskStatus(t.status), t.status)}
      `;
      return renderWinTreeNode({ cardClass: 'board-tree-child', foldKey: `board-node:${t.taskId}`, headHtml, bodyHtml, childrenHtml, open: openNode });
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
    const checkHtml = opts.selectableForReview
      ? `<input type="checkbox" class="board-review-checkbox" data-board-batch-check="task:${esc(t.taskId)}" onclick="event.stopPropagation()" aria-label="选择任务 ${esc(t.title)} 参与独立 Review" style="margin-right:4px;cursor:pointer;" />`
      : '';
    const liveLastActHtml = isLiveNode
      ? renderLastActivitySpanHtml(t, allKnown, { prefix: '最近执行 ', compact: true })
      : '';
    const liveStallBadgeHtml = isLiveNode ? renderStallBadgeHtml(t, allKnown) : '';
    const liveStallBannerHtml = isLiveNode ? renderStallDiagnosisBannerHtml(t, allKnown, { compact: true }) : '';
    const rootHead = `
      <span class="board-node-title-row">
        ${checkHtml}
        ${projBadgeHtml}
        <strong class="board-node-title">${esc(t.title)}</strong>
        <span class="board-role-pill">${esc(ownerRole)}</span>
        ${children.length > 0 ? `<span class="board-count-pill">含 ${children.length} 个派发子任务</span>` : ''}
      </span>
      <span class="board-node-meta-row">
        ${liveStallBadgeHtml}
        ${liveLastActHtml}
        ${timeLabel ? `<span class="timeline-time-pill">${esc(timeLabel)}</span>` : ''}
        ${formatTaskTrackingBadge(t)}
      </span>
    `;
    const rootBody = `
      ${liveStallBannerHtml}
      ${brief ? `<div class="muted card-clamp-2" style="font-size:11.5px;padding-left:22px;" title="点击展开或收起全文">${esc(brief)}</div>` : ''}
      ${internalFlowHint}
      <div class="board-chain-flow" style="padding-left:22px;">
        <span>派发：${esc(formatOwnerLabel(t.creatorId))} → 责任人：${esc(ownerRole)}</span>
        <button type="button" class="subtle-btn" data-open-callchain-task="${esc(t.taskId)}">调用链</button>
        <button type="button" class="subtle-btn" data-jump-implicit-runtime="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || targetImplicitKey)}" data-proj-id="${esc(t.projectId || projId || '')}">${isLiveNode ? '进入会话 →' : '查看会话 →'}</button>
        ${isTaskOpEnabled(t, 'audit', !isLiveNode && t.subagentRole !== 'auditor') ? `<button type="button" class="subtle-btn" data-audit-task="${esc(t.taskId)}" title="按该任务关联的 Bug/Feature 锚点发起独立 Review；无关联则单独按任务 Review">独立 Review</button>` : ''}
        ${(!isLiveNode && isTaskSucceeded(t) && t.subagentRole === 'auditor') ? `<button type="button" class="subtle-btn danger-btn" data-audit-rework-task="${esc(t.taskId)}" title="按本次审计意见打回项目负责人继续整改">按审计意见打回整改</button>` : ''}
        ${isTaskOpEnabled(t, 'archive', !isLiveNode) ? `<button type="button" class="subtle-btn" data-archive-task="${esc(t.taskId)}">归档</button>` : ''}
      </div>
      ${renderPlanChecklistHtml(t.planSteps, isLiveNode, t.status)}
    `;
    return renderWinTreeNode({ cardClass: 'sub-card board-chain-card', foldKey: `board-node:${t.taskId}`, headHtml: rootHead, bodyHtml: rootBody, childrenHtml, open: openNode });
  };

  const renderScopedTaskListHtml = (tasks, { groupKeyPrefix, countSuffix, listClass = 'win-tree', emptyText, nodeOpts = {} }) => {
    if (!Array.isArray(tasks) || tasks.length === 0) {
      return `<div class="muted" style="font-size:12px;">${esc(emptyText)}</div>`;
    }
    if (!isGlobalCeoBoard) {
      return `<ul class="${listClass}">${tasks.map((t) => renderBoardTreeNode(t, 0, new Set(), nodeOpts)).join('')}</ul>`;
    }
    const groups = new Map();
    for (const t of tasks) {
      const pid = t.projectId || 'global';
      if (!groups.has(pid)) groups.set(pid, []);
      groups.get(pid).push(t);
    }
    return Array.from(groups.entries()).map(([pid, list]) => {
      const pname = resolveProjectName(pid);
      return `<details open class="sub-card" data-fold-key="${esc(groupKeyPrefix)}:${esc(pid)}" style="margin-bottom:8px;">
        <summary style="cursor:pointer;display:flex;align-items:center;justify-content:space-between;gap:8px;font-weight:600;font-size:12.5px;">
          <span>项目：${esc(pname)}</span>
          <span class="board-count-pill">${list.length} ${esc(countSuffix)}</span>
        </summary>
        <ul class="${listClass}" style="margin-top:8px;">${list.map((t) => renderBoardTreeNode(t, 0, new Set(), nodeOpts)).join('')}</ul>
      </details>`;
    }).join('');
  };

  const renderCompletedBlockHtml = ({ blockKey, title, tasks, defaultOpen, emptyText, includeArchiveSearch = false }) => {
    const stateKey = `boardBlockOpen_${blockKey}`;
    const isOpen = targetContentEl.dataset[stateKey]
      ? targetContentEl.dataset[stateKey] === '1'
      : defaultOpen;
    const blockIds = new Set(tasks.map((t) => t.taskId));
    const rootTasks = tasks.filter((t) => !t.parentTaskId || !blockIds.has(t.parentTaskId));
    const sliced = rootTasks.slice(0, 40);
    const bodyListHtml = renderScopedTaskListHtml(sliced, {
      groupKeyPrefix: `board-done-grp:${blockKey}`,
      countSuffix: '项已完成',
      listClass: 'win-tree timeline-list',
      emptyText,
      nodeOpts: { defaultOpen: false, selectableForReview: true },
    });
    const reviewBarHtml = sliced.length > 0
      ? `<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;margin-bottom:8px;padding:6px 8px;border-radius:8px;background:rgba(56,189,248,0.06);border:1px solid rgba(56,189,248,0.2);">
          <button type="button" class="subtle-btn" data-board-batch-select-all="1" style="font-size:11.5px;padding:3px 8px;">全选本块</button>
          <button type="button" class="subtle-btn" data-board-batch-clear="1" style="font-size:11.5px;padding:3px 8px;">取消</button>
          <button type="button" class="send-btn" data-board-batch-audit="1" style="font-size:11.5px;padding:3px 10px;">独立 Review 已选</button>
          <button type="button" class="subtle-btn" data-board-review-block="1" style="font-size:11.5px;padding:3px 8px;">一键 Review 本块</button>
          <span class="muted" data-board-batch-status="1" style="font-size:11.5px;white-space:pre-wrap;">以任务关联的 Bug/Feature 为锚点发起 Review；未关联的任务将单独列出</span>
        </div>`
      : '';
    const archiveSearchHtml = includeArchiveSearch
      ? `<div class="debug-section-title" style="margin-top:10px;">搜索已归档任务（恢复）</div>
        <form class="waiting-form archive-search-form" data-archive-search-form="board">
          <input type="search" class="archive-search-input" placeholder="输入关键词搜索已归档任务..." />
          <button type="submit" class="send-btn">搜索</button>
        </form>
        <div class="archive-search-results" data-archive-results="board"></div>`
      : '';
    return `
      <details class="sub-card board-completed-fold" data-board-completed-block="${esc(blockKey)}" data-fold-key="board-completed:${esc(blockKey)}"${isOpen ? ' open' : ''} style="margin-top:8px;">
        <summary style="cursor:pointer;display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;font-weight:600;font-size:13px;">
          <span>${esc(title)}（${tasks.length}）</span>
          <span class="board-count-pill">${tasks.length} 项</span>
        </summary>
        <div style="margin-top:8px;">
          ${reviewBarHtml}
          ${bodyListHtml}
          ${archiveSearchHtml}
        </div>
      </details>
    `;
  };

  const designList = Array.isArray(designs) ? designs : [];
  const runningDesigns = designList.filter((d) => isDesignRunning(d));
  const waitingDesigns = designList.filter((d) => isDesignWaitingHuman(d));
  const activeDesigns = designList.filter((d) => isDesignActive(d));
  const completedDesigns = designList.filter((d) => !isDesignActive(d));
  const hasDesigns = designList.length > 0;
  const designStatusMeta = (d) => {
    const base = resolveDesignStatusDisplay(d);
    const curRound = Number(d?.currentRound || (Array.isArray(d?.rounds) ? d.rounds.length : 0) || 0);
    const maxRounds = Number(d?.maxRounds || 0);
    const roundLabel = curRound > 0 ? `第 ${curRound}${maxRounds > 0 ? `/${maxRounds}` : ''} 轮` : '';
    const showRound = (isDesignRunning(d) || isDesignWaitingHuman(d)) && roundLabel;
    return {
      cls: base.cls,
      dot: base.dot,
      label: showRound ? `${base.label} · ${roundLabel}` : base.label,
      btnText: base.btnText,
    };
  };
  const renderDesignRowHtml = (d) => {
    const meta = designStatusMeta(d);
    const title = String(d?.title || d?.goal || d?.designId || '未命名设计').replace(/\s+/g, ' ').trim();
    const shortTitle = title.length > 72 ? `${title.slice(0, 72)}…` : title;
    const timeLabel = formatTimelineTime(d?.updatedAt || d?.createdAt);
    const projPill = (isGlobalCeoBoard && d?.projectId)
      ? `<span class="board-count-pill">${esc(resolveProjectName(d.projectId))}</span>`
      : '';
    return `
      <div class="board-design-row ${meta.cls}" data-jump-design="${esc(d.designId)}">
        <div class="board-design-main">
          <div class="board-design-title-line">
            ${meta.dot}
            ${projPill}
            <strong class="board-design-title" title="${esc(title)}">${esc(shortTitle)}</strong>
          </div>
          <div class="board-design-sub">
            <span class="board-design-status ${meta.cls}">${esc(meta.label)}</span>
            ${timeLabel ? `<span class="timeline-time-pill">${esc(timeLabel)}</span>` : ''}
          </div>
        </div>
        <button type="button" class="subtle-btn" data-jump-design="${esc(d.designId)}">${esc(meta.btnText)}</button>
      </div>
    `;
  };
  const designZoneHtml = hasDesigns
    ? `
      <section class="board-zone board-zone-design" aria-label="Design 协同设计">
        <div class="debug-section-title" style="margin-top:14px;">二、Design 协同设计（运行中 ${runningDesigns.length} · 待介入 ${waitingDesigns.length} · 已完成 ${completedDesigns.length}）</div>
        <div class="sub-card board-design-card" style="margin-top:8px;">
          ${activeDesigns.length > 0
            ? `<div class="board-design-group">
                <div class="board-design-group-label">进行中（${activeDesigns.length}）</div>
                ${activeDesigns.map(renderDesignRowHtml).join('')}
              </div>`
            : ''}
          ${completedDesigns.length > 0
            ? `<details class="board-design-completed-fold" data-fold-key="board-design-completed"${activeDesigns.length === 0 ? ' open' : ''}>
                <summary class="board-design-group-label" style="cursor:pointer;">已完成（${completedDesigns.length}）</summary>
                <div class="board-design-group" style="margin-top:6px;">
                  ${completedDesigns.slice(0, 12).map(renderDesignRowHtml).join('')}
                </div>
              </details>`
            : ''}
        </div>
      </section>
    `
    : '';

  const completedSectionNum = hasDesigns ? '三' : '二';
  const sliceTotal = Math.max(allCompletedPool.length, Number(completedSliceMeta?.total || 0));
  const hasMoreCompletedSlice = Boolean(completedSliceMeta?.hasMore) || sliceTotal > allCompletedPool.length;
  const loadMoreCompletedHtml = hasMoreCompletedSlice
    ? `<div class="board-slice-loader-row">
        <button type="button" class="subtle-btn" data-board-load-more-completed="1" data-offset="${allCompletedPool.length}" data-project-id="${esc(completedSliceMeta?.projectId || '')}">
          加载更多历史已完成（已加载 ${allCompletedPool.length} / 共 ${sliceTotal}）
        </button>
      </div>`
    : '';
  const completedZoneHtml = `
    <section class="board-zone board-zone-completed" aria-label="已完成区">
      <div class="debug-section-title" style="margin-top:14px;">${completedSectionNum}、已完成区（按时间分块 · 独立 Review 入口 · 已加载 ${allCompletedPool.length}${sliceTotal > allCompletedPool.length ? ` / 共 ${sliceTotal}` : ''}）</div>
      ${renderCompletedBlockHtml({
        blockKey: 'today',
        title: '今日已完成',
        tasks: todayCompletedTasks,
        defaultOpen: inProgressTasks.length === 0 && pendingTasks.length === 0 && todayCompletedTasks.length > 0,
        emptyText: '今日暂无已完成任务',
      })}
      ${renderCompletedBlockHtml({
        blockKey: '7d',
        title: '7日内已完成',
        tasks: weekCompletedTasks,
        defaultOpen: false,
        emptyText: '近 7 日内暂无已完成任务',
      })}
      ${renderCompletedBlockHtml({
        blockKey: 'older',
        title: '过去已完成',
        tasks: olderCompletedTasks,
        defaultOpen: false,
        emptyText: '7 日前暂无已完成任务',
        includeArchiveSearch: true,
      })}
      ${loadMoreCompletedHtml}
    </section>
  `;

  const pendingApprovals = Array.isArray(agentState.approvals) ? agentState.approvals : [];
  const humanApprovals = pendingApprovals.filter((t) => isHumanApprovalRequired(t));

  const renderHumanApprovalCard = (apTask) => {
    const ap = apTask.pendingApproval;
    const askOpts = Array.isArray(apTask.pendingAsk?.options) ? apTask.pendingAsk.options : [];
    const hasAskOpts = askOpts.length > 0;
    const isPermission = ap?.kind === 'permission' && !hasAskOpts;
    const reason = apTask.pendingAsk?.question || ap?.reason || apTask.waitingQuestion || '';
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
    const auditRunning = Boolean(audit && isTaskRunning(audit));
    const auditFailed = Boolean(audit && isTaskFailed(audit));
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
          <textarea class="waiting-reply-textarea" rows="2" placeholder="${isMultiSelect ? '可选：输入额外自定义选项或补充说明（Enter 换行，Cmd/Ctrl+Enter 或点提交）...' : '或直接输入自定义裁决（Enter 换行，Cmd/Ctrl+Enter 或点提交）...'}"${isMultiSelect ? '' : ' required'}>${esc(savedDraft)}</textarea>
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
      return `<details open class="sub-card" data-fold-key="board-ap-grp:${esc(pid)}" style="margin-bottom:10px;border-color:rgba(96,165,250,0.3);">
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

  const approvalsSectionHtml = humanApprovals.length > 0
    ? [
      `<div class="debug-section-title" style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
        <span>需要你处理的审批 / 裁决（${humanApprovals.length}）</span>
        <button type="button" class="subtle-btn" data-open-approval-inbox="1" style="font-size:11.5px;padding:2px 8px;">打开统一审批收件箱 →</button>
      </div>`,
      ...renderGroupedHumanApprovals(),
    ]
    : [];

  const openTickets = sortNewestFirst(
    (Array.isArray(agentState?.tickets) ? agentState.tickets : []).filter((tk) => {
      const st = String(tk?.status || '').toLowerCase();
      return !isTicketDone(st) && !isTicketFailed(st) && !String(tk?.linkedTaskId || '').trim();
    }),
    (tk) => tk.updatedAt || tk.createdAt,
  );
  const openTicketsBlockHtml = openTickets.length > 0
    ? `<details class="sub-card" data-fold-key="board-online:open-tickets" open style="margin-top:8px;">
        <summary style="cursor:pointer;display:flex;align-items:center;justify-content:space-between;gap:8px;font-weight:600;font-size:13px;">
          <span>待分诊 / 待派发结构化 Ticket（${openTickets.length}）</span>
          <span class="board-count-pill">${openTickets.length} 单</span>
        </summary>
        <div style="margin-top:8px;display:flex;flex-direction:column;gap:6px;">
          ${openTickets.slice(0, 12).map((tk) => `
            <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;padding:6px 8px;border-radius:6px;background:rgba(15,23,42,0.4);border:1px solid rgba(148,163,184,0.16);font-size:12px;">
              <span style="display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap;">
                <code>${esc(tk.ticketId)}</code>
                <strong>${esc(tk.title || '')}</strong>
                ${tk.kind ? `<span class="timeline-time-pill">${esc(tk.kind)}</span>` : ''}
              </span>
              <button type="button" class="subtle-btn" data-jump-tickets="1">打开 Ticket 账本 →</button>
            </div>
          `).join('')}
        </div>
      </details>`
    : '';

  const onlineZoneHtml = `
    <section class="board-zone board-zone-online" aria-label="正在运行区">
      <div class="debug-section-title" style="margin-top:12px;">一、正在运行与待进行（运行中 ${inProgressTasks.length} · 待进行 ${pendingTasks.length}${openTickets.length > 0 ? ` · 待分诊工单 ${openTickets.length}` : ''}）</div>
      <details class="sub-card" data-board-online-block="running" data-fold-key="board-online:running" open style="margin-top:8px;">
        <summary style="cursor:pointer;display:flex;align-items:center;justify-content:space-between;gap:8px;font-weight:600;font-size:13px;">
          <span>在线运行中（${inProgressTasks.length}）</span>
          <span class="board-count-pill">${inProgressTasks.length} 项</span>
        </summary>
        <div style="margin-top:8px;">
          ${renderScopedTaskListHtml(inProgressTasks, {
            groupKeyPrefix: 'board-online-run-grp',
            countSuffix: '项运行中',
            listClass: 'win-tree',
            emptyText: '暂无进行中的任务',
            nodeOpts: { defaultOpen: true },
          })}
        </div>
      </details>
      <details class="sub-card" data-board-online-block="pending" data-fold-key="board-online:pending"${pendingTasks.length > 0 ? ' open' : ''} style="margin-top:8px;">
        <summary style="cursor:pointer;display:flex;align-items:center;justify-content:space-between;gap:8px;font-weight:600;font-size:13px;">
          <span>待进行 / 待 Agent 验收（${pendingTasks.length}）</span>
          <span class="board-count-pill">${pendingTasks.length} 项</span>
        </summary>
        <div style="margin-top:8px;">
          ${renderScopedTaskListHtml(pendingTasks, {
            groupKeyPrefix: 'board-online-pend-grp',
            countSuffix: '项待进行',
            listClass: 'win-tree',
            emptyText: '暂无待进行任务',
            nodeOpts: { defaultOpen: true },
          })}
        </div>
      </details>
      ${openTicketsBlockHtml}
    </section>
  `;

  const boardHeroBarHtml = `
    <div class="board-hero-bar sub-card">
      <div class="board-hero-kpis">
        ${humanApprovals.length > 0 ? `<span class="board-kpi-pill is-attention">待审批 <strong>${humanApprovals.length}</strong></span>` : ''}
        <span class="board-kpi-pill${inProgressTasks.length > 0 ? ' is-live' : ''}">${inProgressTasks.length > 0 ? '<span class="pulse-dot"></span>' : ''}运行中 <strong>${inProgressTasks.length}</strong></span>
        ${pendingTasks.length > 0 ? `<span class="board-kpi-pill">待进行 <strong>${pendingTasks.length}</strong></span>` : ''}
        ${openTickets.length > 0 ? `<span class="board-kpi-pill">待分诊工单 <strong>${openTickets.length}</strong></span>` : ''}
        ${runningDesigns.length > 0 ? `<span class="board-kpi-pill is-design-live"><span class="pulse-dot"></span>Design <strong>运行 ${runningDesigns.length}</strong></span>` : ''}
        ${waitingDesigns.length > 0 ? `<span class="board-kpi-pill">Design <strong>待介入 ${waitingDesigns.length}</strong></span>` : ''}
        ${hasDesigns && runningDesigns.length === 0 && waitingDesigns.length === 0 ? `<span class="board-kpi-pill">Design <strong>${completedDesigns.length}</strong></span>` : ''}
        <span class="board-kpi-pill">今日完成 <strong>${todayCompletedTasks.length}</strong></span>
      </div>
      <div class="board-hero-actions">
        ${currentAddr ? `<span class="agent-addr-pill" title="当前项目入口寻址">${esc(currentAddr)}</span>` : ''}
        <button type="button" class="send-btn" data-enter-explicit-session="1" style="font-size:11.5px;padding:4px 10px;">进入 ${esc(agent.name)} 会话 →</button>
      </div>
    </div>
  `;

  const nextBoardHtml = [
    boardHeroBarHtml,
    ...approvalsSectionHtml,
    onlineZoneHtml,
    designZoneHtml,
    completedZoneHtml,
    `<div class="debug-section-title" style="margin-top:14px;">Board 待办清单</div>`,
    `<form class="waiting-form" id="panel-board-form"><input type="text" placeholder="新增待办事项..." required /><button type="submit" class="send-btn">添加</button></form>`,
    ...((agentState.board?.todos || []).map((t) => `<div class="sub-card">${esc(t)}</div>`)),
  ].join('');

  if (targetContentEl.dataset.renderedPanelKind === 'board' && targetContentEl.dataset.lastBoardHtml === nextBoardHtml) {
    return;
  }
  if (deferIfEditing(targetContentEl, () => renderBoardView(renderArgs))) {
    return;
  }
  withPreservedScroll(targetContentEl, () => {
    const prevFolds = captureFoldState(targetContentEl);
    targetContentEl.innerHTML = nextBoardHtml;
    restoreFoldState(targetContentEl, prevFolds);
    targetContentEl.dataset.renderedPanelKind = 'board';
    targetContentEl.dataset.lastBoardHtml = nextBoardHtml;
  });

  if (targetContentEl.dataset.boardEntryBound !== '1') {
    targetContentEl.dataset.boardEntryBound = '1';
    targetContentEl.addEventListener('click', async (ev) => {
      const loadMoreBtn = ev.target?.closest?.('[data-board-load-more-completed]');
      if (loadMoreBtn) {
        ev.preventDefault();
        if (loadMoreBtn.disabled) return;
        const offset = Number(loadMoreBtn.getAttribute('data-offset') || 0);
        const sliceProjId = loadMoreBtn.getAttribute('data-project-id') || '';
        loadMoreBtn.disabled = true;
        loadMoreBtn.textContent = '正在加载下一分片…';
        try {
          const res = await apiClient.getTasks({
            projectId: sliceProjId,
            statusGroup: 'completed',
            offset,
            limit: 40,
          });
          const incoming = Array.isArray(res?.tasks) ? res.tasks : [];
          if (incoming.length > 0) {
            commitUiStateDelta(state, 'task_patch', { tasks: incoming });
          }
          const latestArgs = targetContentEl._lastBoardRenderArgs;
          if (latestArgs) {
            delete targetContentEl.dataset.lastBoardHtml;
            renderBoardView({
              ...latestArgs,
              completedSliceMeta: {
                projectId: sliceProjId,
                total: Number(res?.total || (offset + incoming.length)),
                hasMore: Boolean(res?.hasMore),
              },
            });
          }
        } catch {
          loadMoreBtn.disabled = false;
          loadMoreBtn.textContent = '加载失败，点击重试';
        }
        return;
      }
      const enterSessBtn = ev.target?.closest?.('[data-enter-explicit-session]');
      if (enterSessBtn) {
        ev.preventDefault();
        if (typeof targetContentEl._boardClosePanel === 'function') {
          targetContentEl._boardClosePanel();
        }
        return;
      }
      const jumpTicketsEl = ev.target?.closest?.('[data-jump-tickets]');
      if (jumpTicketsEl) {
        ev.preventDefault();
        if (typeof targetContentEl._boardOpenPanel === 'function') {
          void targetContentEl._boardOpenPanel('tickets');
        }
        return;
      }
      const jumpDesignEl = ev.target?.closest?.('[data-jump-design]');
      if (jumpDesignEl) {
        const designId = jumpDesignEl.getAttribute('data-jump-design');
        if (designId) {
          ev.preventDefault();
          state.activeDesignId = designId;
          if (typeof targetContentEl._boardOpenPanel === 'function') {
            void targetContentEl._boardOpenPanel('design');
          }
        }
      }
    });
  }
  targetContentEl._lastBoardRenderArgs = renderArgs;
  targetContentEl._boardOpenPanel = openPanel;
  targetContentEl._boardClosePanel = closePanel;

  targetContentEl.querySelectorAll('[data-board-completed-block]').forEach((blockEl) => {
    blockEl.addEventListener('toggle', () => {
      const k = blockEl.getAttribute('data-board-completed-block');
      if (k) targetContentEl.dataset[`boardBlockOpen_${k}`] = blockEl.open ? '1' : '0';
    });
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
