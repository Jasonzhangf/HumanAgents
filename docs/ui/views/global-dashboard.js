import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { esc } from '../operators/task-tree.js';
import { formatTaskTrackingBadge } from '../components/status-badge.js';

export async function renderGlobalDashboardView(containerEl, renderTaskCardHtml) {
  containerEl.innerHTML = '<div class="msg system">加载全局 Dashboard...</div>';
  const [dashRes, approvalsRes] = await Promise.all([
    apiClient.getTasks(),
    apiClient.getApprovals(null),
  ]);
  const allTasks = Array.isArray(dashRes.tasks) ? dashRes.tasks : state.allTasks;
  const approvals = Array.isArray(approvalsRes.approvals) ? approvalsRes.approvals : [];
  const liveTasks = allTasks.filter((t) => ['created', 'queued', 'running', 'ready_for_review'].includes(t.status));
  const allProjects = [
    ...state.globalProjects.map((p) => ({ scope: 'global', wsName: 'CEO 全局', p })),
    ...state.workspaces.flatMap((w) => w.projects.map((p) => ({ scope: 'workspace', wsName: w.name, p }))),
  ];
  const projCards = allProjects.map(({ scope, wsName, p }) => {
    const pLive = typeof p.liveTaskCount === 'number'
      ? p.liveTaskCount
      : allTasks.filter((t) => ['running', 'queued'].includes(t.status) && t.projectId === p.id).length;
    const defaultAgent = p.agents[0]?.key || '';
    return `<div class="overview-card">
      <div class="board-chain-head">
        <strong>${esc(wsName)} / ${esc(p.name)}</strong>
        <span class="muted">运行中 ${pLive} · Tickets ${(p.tickets || []).length}</span>
      </div>
      <div class="muted" style="font-size:11px;margin:4px 0;">${esc(p.cwd)}</div>
      <div class="task-actions">
        <button type="button" class="subtle-btn" data-select-agent="${esc(defaultAgent)}" data-proj-id="${esc(p.id)}" data-scope-type="${esc(scope)}">进入项目会话 →</button>
      </div>
    </div>`;
  }).join('');
  const approvalCards = approvals.length > 0
    ? approvals.map((t) => {
        const ap = t.pendingApproval;
        const reason = ap?.reason || t.waitingQuestion || t.error?.message || '受阻待审批';
        return `<div class="overview-card" data-approval-task="${esc(t.taskId)}">
          <div class="board-chain-head"><strong>${esc(t.title)}</strong>${formatTaskTrackingBadge(t)}</div>
          <div class="muted" style="font-size:12px;margin:4px 0;">${esc(reason)}</div>
          <div class="approval-actions">
            <button type="button" class="send-btn" data-approve-task="${esc(t.taskId)}">批准并继续</button>
            <button type="button" class="subtle-btn danger-btn" data-reject-task="${esc(t.taskId)}">拒绝并关闭</button>
            <button type="button" class="subtle-btn" data-enter-task="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || '')}" data-proj-id="${esc(t.projectId || '')}">直达处理 →</button>
          </div>
        </div>`;
      }).join('')
    : '<div class="msg system">当前无跨项目受阻或待审批任务</div>';
  const liveCards = liveTasks.length > 0
    ? liveTasks.map((t) => renderTaskCardHtml(t, false)).join('')
    : '<div class="msg system">当前无运行中的跨项目任务</div>';
  containerEl.innerHTML = `
    <div class="history-head">
      <div>
        <h3 style="margin:0;font-size:16px;">全局 Dashboard · 跨项目运行总览</h3>
        <div class="task-meta">汇总全部工作区与 CEO 的在线任务、受阻审批与项目并发（与 CEO 自身 Board/Ticket 严格分离）</div>
      </div>
      <button type="button" class="subtle-btn" data-back-to-session="true">返回会话</button>
    </div>
    <div class="debug-section-title">一、跨项目受阻与待审批（${approvals.length}）</div>
    <div class="history-list">${approvalCards}</div>
    <div class="debug-section-title" style="margin-top:14px;">二、跨项目在线运行任务（${liveTasks.length}）</div>
    <div class="history-list">${liveCards}</div>
    <div class="debug-section-title" style="margin-top:14px;">三、各项目状态总览（${allProjects.length}）</div>
    <div class="history-list">${projCards}</div>
  `;
}
