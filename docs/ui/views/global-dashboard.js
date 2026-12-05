import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { esc } from '../operators/task-tree.js';
import { formatTaskTrackingBadge } from '../components/status-badge.js';
import { renderTaskCardHtml as defaultRenderTaskCardHtml } from '../components/task-card.js';

export async function renderGlobalDashboardView(containerEl, renderTaskCardHtml = defaultRenderTaskCardHtml) {
  const alreadyMounted = Boolean(containerEl.querySelector('.global-dashboard-root'));
  if (!alreadyMounted) {
    containerEl.innerHTML = '<div class="msg system">加载全局 Dashboard...</div>';
  }
  const prevScrollTop = alreadyMounted ? containerEl.scrollTop : 0;
  const cardRenderer = typeof renderTaskCardHtml === 'function'
    ? renderTaskCardHtml
    : defaultRenderTaskCardHtml;
  const [dashRes, approvalsRes, clusterRes] = await Promise.all([
    apiClient.getTasks(),
    apiClient.getApprovals(null),
    apiClient.getClusterStatus(),
  ]);
  if (clusterRes) state.clusterStatus = clusterRes;
  const cluster = clusterRes || state.clusterStatus || null;
  const allTasks = Array.isArray(dashRes.tasks) ? dashRes.tasks : state.allTasks;
  const approvals = Array.isArray(approvalsRes.approvals) ? approvalsRes.approvals : [];
  const liveTasks = allTasks.filter((t) => ['created', 'queued', 'running', 'ready_for_review'].includes(t.status));
  const isLocalActiveCeo = cluster?.role === 'active_ceo';
  const peerList = cluster?.peers ? Object.values(cluster.peers) : [];
  const remoteTickets = cluster?.remoteTickets ? Object.values(cluster.remoteTickets) : [];
  const clusterNodeCards = cluster
    ? [
        `<div class="overview-card">
          <div class="board-chain-head">
            <strong>本机节点 · ${esc(cluster.localNodeId || '本机')}</strong>
            <span class="subtle-btn">${isLocalActiveCeo ? '全局主节点' : '本地节点'}</span>
          </div>
          <div class="muted" style="font-size:12px;margin:4px 0;">
            ${isLocalActiveCeo
              ? '当前由本机担任全局主节点，统一承接用户对话与跨机任务调度。'
              : `当前由远端节点 ${esc(cluster.activeCeoNodeId || '未知')} 担任全局主节点，本机负责本地项目执行与状态同步。`}
          </div>
          ${!isLocalActiveCeo
            ? `<div class="task-actions"><button type="button" class="send-btn" data-promote-cluster-ceo="1">切换本机为全局主节点</button></div>`
            : ''}
        </div>`,
        ...peerList.map((peer) => {
          const peerRoleLabel = peer.role === 'active_ceo' ? '全局主节点' : '本地节点';
          const peerStateLabel = peer.online ? '在线' : '离线';
          const peerProjects = Array.isArray(peer.projects) && peer.projects.length > 0
            ? peer.projects.map((rp) => `<div class="muted" style="font-size:12px;margin-top:3px;">• ${esc(rp.name)}（运行中 ${rp.liveTasks || 0} · 待审 ${rp.waitingTasks || 0}）</div>`).join('')
            : '<div class="muted" style="font-size:12px;margin-top:3px;">暂无已同步项目</div>';
          return `<div class="overview-card">
            <div class="board-chain-head">
              <strong>远端节点 · ${esc(peer.nodeId)}</strong>
              <span class="muted">${esc(peerRoleLabel)} · ${esc(peerStateLabel)}</span>
            </div>
            <div class="muted" style="font-size:11px;margin:4px 0;">只读状态快照 · 运行中 ${peer.liveTasks || 0} · 待审 ${peer.waitingTasks || 0} · 未关闭任务单 ${peer.openTickets || 0}</div>
            ${peerProjects}
          </div>`;
        }),
      ].join('')
    : '<div class="msg system">暂无多机节点信息</div>';
  const remoteTicketSection = remoteTickets.length > 0
    ? `<div class="debug-section-title" style="margin-top:14px;">跨机器派发任务单（${remoteTickets.length}）</div>
       <div class="history-list">${remoteTickets.map((rt) => {
         const stText = rt.status === 'completed' ? '已完成' : (rt.status === 'blocked' ? '受阻待决策' : (rt.status === 'accepted' ? '执行中' : '已派发'));
         const noteText = rt.blockReason || rt.summary || rt.directive || '';
         return `<div class="overview-card">
           <div class="board-chain-head">
             <strong>${esc(rt.title || rt.ticketId)}</strong>
             <span class="muted">${esc(rt.targetNodeId)} · ${esc(stText)}</span>
           </div>
           ${noteText ? `<div class="muted" style="font-size:12px;margin-top:4px;">${esc(noteText)}</div>` : ''}
         </div>`;
       }).join('')}</div>`
    : '';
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
    ? liveTasks.map((t) => cardRenderer(t, false)).join('')
    : '<div class="msg system">当前无运行中的跨项目任务</div>';
  if (state.viewMode !== 'global-dashboard') return;
  containerEl.innerHTML = `<div class="global-dashboard-root">
    <div class="history-head">
      <div>
        <h3 style="margin:0;font-size:16px;">全局 Dashboard · 跨项目运行总览</h3>
        <div class="task-meta">汇总全部工作区与 CEO 的在线任务、受阻审批与项目并发（与 CEO 自身 Board/Ticket 严格分离）</div>
      </div>
      <button type="button" class="subtle-btn" data-back-to-session="true">返回会话</button>
    </div>
    <div class="debug-section-title">零、多机节点与远端项目（只读）</div>
    <div class="history-list">${clusterNodeCards}</div>
    ${remoteTicketSection}
    <div class="debug-section-title" style="margin-top:14px;">一、跨项目受阻与待审批（${approvals.length}）</div>
    <div class="history-list">${approvalCards}</div>
    <div class="debug-section-title" style="margin-top:14px;">二、跨项目在线运行任务（${liveTasks.length}）</div>
    <div class="history-list">${liveCards}</div>
    <div class="debug-section-title" style="margin-top:14px;">三、各项目状态总览（${allProjects.length}）</div>
    <div class="history-list">${projCards}</div>
  </div>`;
  if (alreadyMounted) {
    containerEl.scrollTop = prevScrollTop;
  }
}
