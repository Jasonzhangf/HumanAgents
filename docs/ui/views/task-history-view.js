import { apiClient } from '../api/client.js';
import { state, resolveProjectName, resolveProjectAgentKey } from '../state/store.js';
import { esc, formatOwnerLabel, buildTaskHierarchy, isTerminalTaskStatus } from '../operators/task-tree.js';
import { formatTaskTrackingBadge } from '../components/status-badge.js';
import { renderWinTreeNode } from '../components/win-tree.js';

export function renderTaskHistoryTreeNode(t, childrenByParent, depth = 0, seen = new Set()) {
  if (seen.has(t.taskId)) return '';
  const nextSeen = new Set(seen);
  nextSeen.add(t.taskId);
  const kids = childrenByParent.get(t.taskId) || [];
  const ownerLabel = formatOwnerLabel(t.currentOwner || t.agentKey || '', t.ownerDisplayName);
  const creatorLabel = formatOwnerLabel(t.creatorId || '');
  const tsStart = t.createdAt ? String(t.createdAt).slice(0, 16).replace('T', ' ') : '';
  const elapsedMs = Math.max(0, Date.parse(t.updatedAt || t.createdAt || '') - Date.parse(t.createdAt || ''));
  const elapsedText = Number.isFinite(elapsedMs) && elapsedMs > 0 ? `${(elapsedMs / 1000).toFixed(1)}s` : '';
  const outcomeRaw = String(
    (t.status === 'blocked' || t.status === 'failed')
      ? (t.pendingApproval?.reason || t.blockerDiagnosis?.diagnosis || t.error?.message || t.checkpoint?.title || '')
      : (t.checkpoint?.title || t.directive || ''),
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
  const bodyHtml = `
    <div class="track-row-meta" style="padding-left:22px;">
      <span>派发：${esc(creatorLabel)} → 责任人：${esc(ownerLabel)}</span>
      ${tsStart ? `<span>· ${esc(tsStart)}</span>` : ''}
      ${elapsedText ? `<span>· 用时 ${esc(elapsedText)}</span>` : ''}
    </div>
    ${outcomeBrief ? `<div class="${(t.status === 'blocked' || t.status === 'failed') ? 'track-row-blocker' : 'muted'}" style="font-size:11.5px;margin-left:22px;">${esc(outcomeBrief)}</div>` : ''}
    <div class="task-actions" style="margin-top:4px;padding-left:22px;">
      <button type="button" class="subtle-btn" data-enter-task="${esc(t.taskId)}" data-agent-key="${esc(targetAgentKey)}" data-proj-id="${esc(targetProjId)}">查看关联 Session →</button>
      <button type="button" class="subtle-btn" data-trace-task="${esc(t.taskId)}">只读观测</button>
      <button type="button" class="subtle-btn" data-archive-task="${esc(t.taskId)}">归档</button>
      <button type="button" class="subtle-btn" data-remove-task="${esc(t.taskId)}">移除</button>
    </div>
  `;
  const childrenHtml = kids.map((c) => renderTaskHistoryTreeNode(c, childrenByParent, depth + 1, nextSeen)).join('');
  return renderWinTreeNode({
    cardClass: depth === 0 ? 'sub-card board-chain-card' : 'board-tree-child',
    dataAttr: `data-history-task-id="${esc(t.taskId)}"`,
    headHtml,
    bodyHtml,
    childrenHtml,
    open: true,
  });
}

export async function renderTaskHistoryView(containerEl, scope) {
  containerEl.innerHTML = '<div class="msg system">加载任务历史...</div>';
  const isCeo = scope?.kind === 'ceo';
  let allPool = [];
  let titleText = 'CEO · 任务历史（任务与子任务）';
  if (isCeo) {
    const res = await apiClient.getTasks();
    allPool = Array.isArray(res.tasks) ? res.tasks : state.tasks;
  } else {
    const projId = scope?.projId || state.projId;
    const ov = projId ? await apiClient.getProjectOverview(projId).catch(() => ({})) : {};
    allPool = Array.isArray(ov.tasks) ? ov.tasks : [];
    const projName = resolveProjectName(projId, ov.project?.name);
    titleText = `${projName} · 任务历史（任务与子任务）`;
  }
  const donePool = allPool.filter((t) => isTerminalTaskStatus(t));
  const { roots: rootTasks, childrenByParent } = buildTaskHierarchy(donePool);
  const childCount = donePool.length - rootTasks.length;
  const headerHtml = `
    <div class="history-head">
      <div>
        <h3 style="margin:0;font-size:16px;">${esc(titleText)}</h3>
        <div class="task-meta">共 ${rootTasks.length} 条主任务 · ${childCount} 条子任务（仅展示任务接收、派发与完结状态；查看 Agent 运行会话与 Checkpoint 请点击「查看关联 Session」）</div>
      </div>
      <button type="button" class="subtle-btn" data-back-to-session="true">返回会话</button>
    </div>
  `;
  const listHtml = rootTasks.length === 0
    ? '<div class="msg system">暂无已完结任务</div>'
    : `<ul class="win-tree history-list">${rootTasks.map((t) => renderTaskHistoryTreeNode(t, childrenByParent, 0)).join('')}</ul>`;
  containerEl.innerHTML = headerHtml + listHtml;
}
