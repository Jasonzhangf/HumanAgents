/**
 * Views layer: sole owner of task history hierarchy presentation and scoped history loading.
 * Exports renderTaskHistoryTreeNode and renderTaskHistoryView for the history main view.
 */

import { apiClient } from '../api/client.js';
import { state, resolveProjectName, resolveProjectAgentKey } from '../state/store.js';
import { esc, formatOwnerLabel, buildTaskHierarchy, isTerminalTaskStatus } from '../operators/task-tree.js';
import { formatTaskTrackingBadge } from '../components/status-badge.js';
import { renderWinTreeNode } from '../components/win-tree.js';
import { captureFoldState, restoreFoldState } from '../operators/fold-state.js';
import { isTaskBlocked, isTaskFailed, isOpEnabled } from '../operators/op-table.js';
import { captureNavGuard, isNavGuardCurrent } from '../operators/ui-route-table.js';
import { renderTaskExecutionStatsBarHtml } from '../operators/task-stats-format.js';

let historyRenderSeq = 0;

export function renderTaskHistoryTreeNode(t, childrenByParent, depth = 0, seen = new Set()) {
  if (seen.has(t.taskId)) return '';
  const nextSeen = new Set(seen);
  nextSeen.add(t.taskId);
  const kids = childrenByParent.get(t.taskId) || [];
  const ownerLabel = formatOwnerLabel(t.currentOwner || t.agentKey || '', t.ownerDisplayName);
  const creatorLabel = formatOwnerLabel(t.creatorId || '');
  const tsStart = t.createdAt ? String(t.createdAt).slice(0, 16).replace('T', ' ') : '';
  const isLive = !isTerminalTaskStatus(t);
  const endMs = isLive ? Date.now() : Date.parse(t.updatedAt || t.createdAt || '');
  const elapsedMs = Math.max(0, endMs - Date.parse(t.createdAt || ''));
  const elapsedText = Number.isFinite(elapsedMs) && elapsedMs > 0 ? `${(elapsedMs / 1000).toFixed(1)}s` : '';
  const isBlockedOrFailed = isTaskBlocked(t) || isTaskFailed(t);
  const outcomeRaw = String(
    isBlockedOrFailed
      ? (t.pendingApproval?.reason || t.blockerDiagnosis?.diagnosis || t.error?.message || t.checkpoint?.title || '')
      : (t.progressNote || t.checkpoint?.title || t.directive || ''),
  ).replace(/\s+/g, ' ').trim();
  const outcomeBrief = outcomeRaw.length > 90 ? `${outcomeRaw.slice(0, 89)}…` : outcomeRaw;
  const targetAgentKey = t.agentKey || resolveProjectAgentKey(t.projectId, 'implicit') || state.agentKey || '';
  const targetProjId = t.projectId || state.projId || '';
  const headHtml = `
    <span style="display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap;flex:1;min-width:0;">
      <strong>${esc(t.title)}</strong>
      <span class="board-role-pill">${esc(t.subagentRole || ownerLabel)}</span>
      ${kids.length > 0 ? `<span class="board-count-pill">含 ${kids.length} 个子任务</span>` : ''}
    </span>
    ${formatTaskTrackingBadge(t)}
  `;
  const canArchive = t.availableOperations ? isOpEnabled(t, 'archive') : true;
  const canRemove = t.availableOperations ? isOpEnabled(t, 'remove') : true;
  const historyStatsHtml = renderTaskExecutionStatsBarHtml(t, { compact: true, showLiveTimer: isLive });
  const bodyHtml = `
    <div class="track-row-meta" style="padding-left:22px;">
      <span>派发：${esc(creatorLabel)} → 责任人：${esc(ownerLabel)}</span>
      ${tsStart ? `<span>· ${esc(tsStart)}</span>` : ''}
      ${elapsedText ? `<span>· ${isLive ? '已运行' : '用时'} ${esc(elapsedText)}</span>` : ''}
    </div>
    ${historyStatsHtml ? `<div style="margin:4px 0 2px 22px;">${historyStatsHtml}</div>` : ''}
    ${outcomeBrief ? `<div class="${isBlockedOrFailed ? 'track-row-blocker' : 'muted'}" style="font-size:11.5px;margin-left:22px;">${esc(outcomeBrief)}</div>` : ''}
    <div class="task-actions" style="margin-top:4px;padding-left:22px;">
      <button type="button" class="subtle-btn" data-enter-task="${esc(t.taskId)}" data-agent-key="${esc(targetAgentKey)}" data-proj-id="${esc(targetProjId)}">查看关联 Session →</button>
      <button type="button" class="subtle-btn" data-trace-task="${esc(t.taskId)}">轨迹</button>
      ${canArchive ? `<button type="button" class="subtle-btn" data-archive-task="${esc(t.taskId)}">归档</button>` : ''}
      ${canRemove ? `<button type="button" class="subtle-btn" data-remove-task="${esc(t.taskId)}">移除</button>` : ''}
    </div>
  `;
  const childrenHtml = kids.map((c) => renderTaskHistoryTreeNode(c, childrenByParent, depth + 1, nextSeen)).join('');
  return renderWinTreeNode({
    cardClass: depth === 0 ? `sub-card board-chain-card${isLive ? ' live-history-card' : ''}` : 'board-tree-child',
    dataAttr: `data-history-task-id="${esc(t.taskId)}"`,
    headHtml,
    bodyHtml,
    childrenHtml,
    open: true,
  });
}

function belongsToCeoScope(t) {
  const pid = String(t?.attributedProjectId || t?.projectId || '');
  const ak = String(t?.agentKey || '');
  const globalIds = new Set((state.globalProjects || []).map((gp) => gp.id));
  if (!pid || globalIds.has(pid)) return true;
  for (const gid of globalIds) {
    if (ak.startsWith(`${gid}:`)) return true;
  }
  return false;
}

export async function renderTaskHistoryView(containerEl, scopeInput, opts = {}) {
  const mySeq = ++historyRenderSeq;
  const scope = scopeInput?.scope || scopeInput || {};
  const isCeo = scope?.kind === 'ceo';
  const projId = scope?.projId || state.projId;
  const scopeKey = isCeo ? 'ceo' : `project:${projId || ''}`;
  const guard = captureNavGuard(state, { viewMode: 'history' });
  const isLoadMore = Boolean(opts?.loadMore);
  if (containerEl.dataset.historyScopeKey !== scopeKey) {
    containerEl.dataset.historyScopeKey = scopeKey;
    containerEl.dataset.lastHtml = '';
    containerEl._historySlice = { scopeKey, activeItems: [], doneItems: [], doneTotal: 0, doneHasMore: false };
    containerEl.innerHTML = '<div class="msg system">加载任务列表...</div>';
  }
  const slice = containerEl._historySlice && containerEl._historySlice.scopeKey === scopeKey
    ? containerEl._historySlice
    : { scopeKey, activeItems: [], doneItems: [], doneTotal: 0, doneHasMore: false };
  containerEl._historySlice = slice;

  const prevScroll = containerEl.scrollTop;
  const prevFolds = captureFoldState(containerEl);

  const pageSize = 25;
  const doneOffset = isLoadMore ? slice.doneItems.length : 0;
  const taskFilterProj = isCeo ? {} : (projId ? { projectId: projId } : {});
  const [activeRes, doneRes] = await Promise.all([
    isLoadMore
      ? Promise.resolve(null)
      : apiClient.getTasks({ ...taskFilterProj, statusGroup: 'active', limit: 60 }).catch(() => null),
    apiClient.getTasks({ ...taskFilterProj, statusGroup: 'completed', limit: pageSize, offset: doneOffset }).catch(() => null),
  ]);
  if (
    mySeq !== historyRenderSeq
    || activeRes?.aborted
    || doneRes?.aborted
    || !isNavGuardCurrent(state, guard, { checkViewMode: true })
    || containerEl.dataset.historyScopeKey !== scopeKey
  ) {
    return;
  }

  let titleText = 'CEO · 任务列表（进行中与历史）';
  if (!isCeo) {
    const projName = resolveProjectName(projId);
    titleText = `${projName} · 任务列表（进行中与历史）`;
  }

  const filterScope = (list) => (isCeo ? list.filter((t) => belongsToCeoScope(t)) : list);
  if (!isLoadMore) {
    const rawActive = Array.isArray(activeRes?.tasks)
      ? activeRes.tasks
      : (Array.isArray(state.allTasks) ? state.allTasks.filter((t) => !isTerminalTaskStatus(t) && (isCeo ? belongsToCeoScope(t) : t.projectId === projId)) : []);
    slice.activeItems = filterScope(rawActive);
    slice.doneItems = filterScope(Array.isArray(doneRes?.tasks) ? doneRes.tasks : []);
  } else if (Array.isArray(doneRes?.tasks)) {
    const existingIds = new Set(slice.doneItems.map((t) => t?.taskId).filter(Boolean));
    for (const item of filterScope(doneRes.tasks)) {
      if (item?.taskId && !existingIds.has(item.taskId)) {
        existingIds.add(item.taskId);
        slice.doneItems.push(item);
      }
    }
  }
  const doneTotal = Number.isFinite(Number(doneRes?.total)) ? Number(doneRes.total) : slice.doneItems.length;
  const doneHasMore = Boolean(doneRes?.hasMore) && slice.doneItems.length < doneTotal;
  slice.doneTotal = doneTotal;
  slice.doneHasMore = doneHasMore;

  const sortByUpdatedDesc = (a, b) => Date.parse(b.updatedAt || b.createdAt || '') - Date.parse(a.updatedAt || a.createdAt || '');
  const activePool = [...slice.activeItems].sort(sortByUpdatedDesc);
  const donePool = [...slice.doneItems].sort(sortByUpdatedDesc);

  const activeTree = buildTaskHierarchy(activePool);
  const doneTree = buildTaskHierarchy(donePool);

  const headerHtml = `
    <div class="history-head">
      <div>
        <h3 style="margin:0;font-size:16px;">${esc(titleText)}</h3>
        <div class="task-meta">进行中 ${activePool.length} · 已完结 ${doneTotal > donePool.length ? `${donePool.length}/${doneTotal}` : donePool.length}</div>
      </div>
      <button type="button" class="subtle-btn" data-back-to-session="true">返回会话</button>
    </div>
  `;

  const activeSectionHtml = activeTree.roots.length > 0
    ? `
      <div class="history-section-head active">
        <span>进行中 / 待处理（${activePool.length}）</span>
      </div>
      <ul class="win-tree history-list">${activeTree.roots.map((t) => renderTaskHistoryTreeNode(t, activeTree.childrenByParent, 0)).join('')}</ul>
    `
    : '';

  const doneSectionHtml = `
    <div class="history-section-head">
      <span>已完结历史（${doneTotal > donePool.length ? `已加载 ${donePool.length} / 共 ${doneTotal}` : donePool.length}）</span>
    </div>
    ${doneTree.roots.length === 0
      ? '<div class="msg system">暂无已完结任务</div>'
      : `<ul class="win-tree history-list">${doneTree.roots.map((t) => renderTaskHistoryTreeNode(t, doneTree.childrenByParent, 0)).join('')}</ul>`}
    ${doneHasMore
      ? `<div style="margin:10px 0 18px;display:flex;justify-content:center;">
          <button type="button" class="subtle-btn" data-history-load-more="1">加载更多历史任务（已加载 ${donePool.length} / 共 ${doneTotal}）</button>
        </div>`
      : ''}
  `;

  const nextHtml = headerHtml + activeSectionHtml + doneSectionHtml;
  if (containerEl.dataset.lastHtml === nextHtml) return;
  containerEl.dataset.lastHtml = nextHtml;
  containerEl.innerHTML = nextHtml;
  restoreFoldState(containerEl, prevFolds);
  containerEl.scrollTop = prevScroll;

  containerEl._latestHistoryScope = scopeInput;
  if (containerEl.dataset.historyLoadMoreBound !== '1') {
    containerEl.dataset.historyLoadMoreBound = '1';
    containerEl.addEventListener('click', (ev) => {
      const btn = ev.target?.closest?.('[data-history-load-more]');
      if (!btn) return;
      btn.disabled = true;
      btn.textContent = '加载更多历史任务中…';
      void renderTaskHistoryView(containerEl, containerEl._latestHistoryScope || scopeInput, { loadMore: true });
    });
  }
}
