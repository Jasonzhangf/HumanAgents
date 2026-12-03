import { apiClient } from '../api/client.js';
import { esc, formatOwnerLabel, buildTaskHierarchy, computeProjectStats } from '../operators/task-tree.js';
import { formatTaskTrackingBadge } from '../components/status-badge.js';
import { renderWinTreeNode } from '../components/win-tree.js';

export async function renderProjectOverview(containerEl, proj) {
  containerEl.innerHTML = '<div class="msg system">加载项目总览...</div>';
  const ov = await apiClient.getProjectOverview(proj.id).catch(() => ({}));
  const tasks = Array.isArray(ov.tasks) ? ov.tasks : [];
  const s = computeProjectStats(tasks, ov.stats || {});
  const { roots: rootTrackingTasks, childrenByParent } = buildTaskHierarchy(tasks);

  const renderTrackingNode = (tk, depth = 0, seen = new Set()) => {
    if (seen.has(tk.taskId)) return '';
    const nextSeen = new Set(seen);
    nextSeen.add(tk.taskId);
    const kids = childrenByParent.get(tk.taskId) || [];
    const blockerText = (tk.status === 'blocked' || tk.status === 'failed' || tk.status === 'waiting')
      ? String(tk.pendingApproval?.reason || tk.blockerDiagnosis?.diagnosis || tk.error?.message || tk.waitingQuestion || '').trim()
      : '';
    const defaultExplicitKey = proj.agents?.find((a) => a.role === 'explicit')?.key || '';
    const headHtml = `
      <span style="display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap;flex:1;min-width:0;cursor:pointer;" data-enter-task="${esc(tk.taskId)}" data-agent-key="${esc(tk.agentKey || defaultExplicitKey)}" data-proj-id="${esc(proj.id)}" title="点击进入该任务">
        <strong>${esc(tk.title)}</strong>
        ${kids.length > 0 ? `<span class="board-count-pill">含 ${kids.length} 个子任务</span>` : ''}
      </span>
      ${formatTaskTrackingBadge(tk)}
    `;
    const bodyHtml = `
      <div class="track-row-meta" style="padding-left:22px;">
        <span>负责人：${esc(formatOwnerLabel(tk.currentOwner || tk.agentKey, tk.ownerDisplayName))}</span>
        <span>· 阶段：${esc(tk.semanticStage || tk.status)}</span>
        ${tk.status === 'blocked' ? '<span class="track-blocked-flag">· 阻塞中</span>' : ''}
      </div>
      ${blockerText ? `<div class="track-row-blocker" style="margin-left:22px;">${esc(blockerText.slice(0, 140))}${blockerText.length > 140 ? '…' : ''}</div>` : ''}
    `;
    const childrenHtml = kids.map((c) => renderTrackingNode(c, depth + 1, nextSeen)).join('');
    return renderWinTreeNode({
      cardClass: 'list-row track-task-row',
      headHtml,
      bodyHtml,
      childrenHtml,
      open: true,
    });
  };

  const trackingHtml = rootTrackingTasks.length === 0
    ? '<div class="list-row">暂无任务</div>'
    : `<ul class="win-tree">${rootTrackingTasks.slice(0, 12).map((tk) => renderTrackingNode(tk, 0)).join('')}</ul>`;

  containerEl.innerHTML = `
    <div class="stats-grid">
      <div class="stat-box"><span class="stat-num">${s.total}</span><span class="stat-label">总任务数</span></div>
      <div class="stat-box"><span class="stat-num">${s.succeeded}</span><span class="stat-label">已完成</span></div>
      <div class="stat-box${s.blocked > 0 ? ' stat-warn' : ''}"><span class="stat-num">${s.blocked}</span><span class="stat-label">受阻 / 待反馈</span></div>
      <div class="stat-box${s.failed > 0 ? ' stat-fail' : ''}"><span class="stat-num">${s.failed}</span><span class="stat-label">执行失败</span></div>
      <div class="stat-box"><span class="stat-num">${s.activeAgents}</span><span class="stat-label">在线执行</span></div>
    </div>
    <div class="overview-grid">
      <div class="overview-card"><h3>项目路径与 Worktree</h3><div class="list-row">cwd: ${esc(proj.cwd)}</div>${(ov.worktrees || []).map((w) => `<div class="list-row">${esc(w)}</div>`).join('')}</div>
      <div class="overview-card"><h3>Bug 列表</h3>${(proj.bugs || []).map((b) => `<div class="list-row">${esc(b)}</div>`).join('')}</div>
      <div class="overview-card"><h3>Tickets</h3>${(proj.tickets || []).map((t) => `<div class="list-row">${esc(t)}</div>`).join('')}</div>
      <div class="overview-card"><h3>待办事项</h3>${(proj.todos || []).map((d) => `<div class="list-row">${esc(d)}</div>`).join('')}</div>
      <div class="overview-card"><h3>任务跟踪（状态与负责人）</h3>${trackingHtml}</div>
    </div>
  `;
}
