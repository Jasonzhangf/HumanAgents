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

  const res = ov.resources || {};
  const dag = ov.dagSummary || {};
  const highConcurrency = res.highConcurrency !== false;
  const maxConcurrency = Number(res.projectMaxConcurrency || proj.maxConcurrency || 8);
  const globalMax = Number(res.globalMaxConcurrency || 32);
  const availableSlots = Number(res.availableSlots ?? 0);
  const bottlenecks = Array.isArray(dag.bottlenecks) ? dag.bottlenecks : [];
  const blockedByFailure = Array.isArray(dag.blockedByFailure) ? dag.blockedByFailure : [];
  const dagStatusHtml = `
    <form id="proj-concurrency-form" style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;margin-bottom:8px;">
      <label style="display:inline-flex;align-items:center;gap:4px;font-size:12px;">
        <input type="checkbox" id="proj-high-concurrency" ${highConcurrency ? 'checked' : ''} />
        <span>高并发 DAG 模式</span>
      </label>
      <label style="display:inline-flex;align-items:center;gap:4px;font-size:12px;">
        <span>项目上限</span>
        <input type="number" id="proj-max-concurrency" min="1" max="${globalMax}" value="${maxConcurrency}" style="width:56px;padding:3px 6px;border-radius:5px;border:1px solid var(--divider);background:var(--bg);color:var(--text);" />
      </label>
      <button type="submit" class="subtle-btn">保存并发配置</button>
      <span class="muted" style="font-size:11.5px;">可用槽位：${availableSlots} / 全局上限 ${globalMax}</span>
    </form>
    ${bottlenecks.length > 0 ? `<div class="list-row">关键瓶颈：${bottlenecks.slice(0, 3).map((b) => `${esc(b.title)}（阻塞 ${b.downstreamCount} 个下游）`).join(' · ')}</div>` : '<div class="list-row muted">当前无关键 DAG 瓶颈</div>'}
    ${blockedByFailure.length > 0 ? `<div class="list-row" style="color:var(--danger);">上游失败阻塞：${blockedByFailure.map((b) => esc(b.title)).join('、')}</div>` : ''}
  `;

  containerEl.innerHTML = `
    <div class="stats-grid">
      <div class="stat-box"><span class="stat-num">${s.total}</span><span class="stat-label">总任务数</span></div>
      <div class="stat-box"><span class="stat-num">${s.succeeded}</span><span class="stat-label">已完成</span></div>
      <div class="stat-box${s.blocked > 0 ? ' stat-warn' : ''}"><span class="stat-num">${s.blocked}</span><span class="stat-label">受阻 / 待反馈</span></div>
      <div class="stat-box${s.failed > 0 ? ' stat-fail' : ''}"><span class="stat-num">${s.failed}</span><span class="stat-label">执行失败</span></div>
      <div class="stat-box"><span class="stat-num">${s.activeAgents}</span><span class="stat-label">在线执行</span></div>
    </div>
    <div class="overview-grid">
      <div class="overview-card"><h3>并发调度与 DAG 瓶颈</h3>${dagStatusHtml}</div>
      <div class="overview-card"><h3>项目路径与 Worktree</h3><div class="list-row">cwd: ${esc(proj.cwd)}</div>${(ov.worktrees || []).map((w) => `<div class="list-row">${esc(w)}</div>`).join('')}</div>
      <div class="overview-card"><h3>Bug 列表</h3>${(proj.bugs || []).map((b) => `<div class="list-row">${esc(b)}</div>`).join('')}</div>
      <div class="overview-card"><h3>Tickets</h3>${(proj.tickets || []).map((t) => `<div class="list-row">${esc(t)}</div>`).join('')}</div>
      <div class="overview-card"><h3>待办事项</h3>${(proj.todos || []).map((d) => `<div class="list-row">${esc(d)}</div>`).join('')}</div>
      <div class="overview-card"><h3>任务跟踪（状态与负责人）</h3>${trackingHtml}</div>
    </div>
  `;

  document.getElementById('proj-concurrency-form')?.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const hc = Boolean(document.getElementById('proj-high-concurrency')?.checked);
    const mc = Number(document.getElementById('proj-max-concurrency')?.value || maxConcurrency);
    await apiClient.setProjectConcurrency(proj.id, { highConcurrency: hc, maxConcurrency: mc });
    await renderProjectOverview(containerEl, proj);
  });
}
