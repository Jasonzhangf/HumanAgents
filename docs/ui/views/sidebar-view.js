import { state } from '../state/store.js';
import { esc } from '../operators/task-tree.js';

export function taskBelongsToProject(t, p, isGlobal) {
  if (isGlobal) {
    if (!t.projectId) return true;
    if (t.projectId === p.id) return true;
    if (t.agentKey && t.agentKey.startsWith(`${p.id}:`)) return true;
    if (t.currentOwner && t.currentOwner.startsWith(`${p.id}:`)) return true;
    return false;
  }
  if (t.projectId) return t.projectId === p.id;
  if (t.agentKey && t.agentKey.startsWith(`${p.id}:`)) return true;
  if (t.currentOwner && t.currentOwner.startsWith(`${p.id}:`)) return true;
  if (p.cwd && t.workspaceCwd && t.workspaceCwd === p.cwd) return true;
  return false;
}

export function renderProjectCard(scopeType, p) {
  const isProjSel = state.viewMode === 'project' && state.projId === p.id;
  const isGlobal = scopeType === 'global';
  if (!state.collapsedProjIds) state.collapsedProjIds = new Set();
  if (!state.prevBusyProjIds) state.prevBusyProjIds = new Set();
  const isHistorySel = state.viewMode === 'history' && ((isGlobal && state.historyScope?.kind === 'ceo') || (!isGlobal && state.historyScope?.kind === 'project' && state.historyScope?.projId === p.id));
  const isMemSel = state.viewMode === 'memory-approvals' && ((isGlobal && state.memoryApprovalProjId === null) || (!isGlobal && state.memoryApprovalProjId === p.id));
  const projTasks = state.allTasks.filter((t) => taskBelongsToProject(t, p, isGlobal));
  const projLiveFromTasks = projTasks.filter((t) => ['running', 'queued'].includes(t.status)).length;
  const projWaitingCount = projTasks.filter((t) => ['waiting', 'blocked'].includes(t.status)).length;
  const projLiveCount = state.allTasks.length > 0
    ? projLiveFromTasks
    : (typeof p.liveTaskCount === 'number' ? p.liveTaskCount : 0);
  const isBusyProj = projLiveCount > 0 || projWaitingCount > 0;
  // Auto-expand whenever a project transitions into busy state; idle projects stay collapsible/collapsed.
  if (!isGlobal) {
    if (isBusyProj && !state.prevBusyProjIds.has(p.id)) {
      state.collapsedProjIds.delete(p.id);
    }
    if (isBusyProj) state.prevBusyProjIds.add(p.id);
    else state.prevBusyProjIds.delete(p.id);
  }
  const isExpanded = isGlobal
    || (isBusyProj && !state.collapsedProjIds.has(p.id))
    || state.expandedProjIds.has(p.id);
  const historyBtn = isGlobal
    ? `<button type="button" class="history-row ${isHistorySel ? 'active' : ''}" data-open-history="ceo" data-proj-id="${esc(p.id)}"><span>任务历史</span><span class="muted">总控汇报</span></button>`
    : `<button type="button" class="history-row ${isHistorySel ? 'active' : ''}" data-open-history="project" data-proj-id="${esc(p.id)}"><span>任务历史</span><span class="muted">已完成</span></button>`;
  const memApprovalBtn = isGlobal
    ? `<button type="button" class="history-row ${isMemSel ? 'active' : ''}" data-open-memory-approvals="global"><span>记忆审批</span><span class="muted">待审入库</span></button>`
    : `<button type="button" class="history-row ${isMemSel ? 'active' : ''}" data-open-memory-approvals="${esc(p.id)}"><span>记忆审批</span><span class="muted">项目语义</span></button>`;
  const projStatusPill = projLiveCount > 0
    ? `<span class="proj-busy-badge" title="运行中任务数"><span class="pulse-dot"></span>忙碌 ${esc(projLiveCount)}</span>`
    : (projWaitingCount > 0
      ? `<span class="proj-busy-badge waiting" title="待确认/受阻任务数">待审 ${esc(projWaitingCount)}</span>`
      : `<span class="subtle-btn muted" title="当前空闲">空闲</span>`);
  const projActionsHtml = !isGlobal
    ? `<span style="display:inline-flex;align-items:center;gap:4px;">
        <button type="button" class="subtle-btn" data-edit-proj="${esc(p.id)}" title="编辑项目" style="padding:1px 5px;font-size:10.5px;">编辑</button>
        <button type="button" class="subtle-btn" data-delete-proj="${esc(p.id)}" title="移除项目" style="padding:1px 5px;font-size:10.5px;">移除</button>
        ${projStatusPill}
      </span>`
    : projStatusPill;
  return `
    <div class="proj-node ${isProjSel ? 'selected-proj' : ''} ${isBusyProj ? 'is-busy' : ''} ${isExpanded ? 'expanded' : 'collapsed'}">
      <div class="proj-row" data-select-proj="${esc(p.id)}" data-scope-type="${scopeType}" data-is-expanded="${isExpanded ? '1' : '0'}">
        <span class="proj-row-title">${isGlobal ? '' : `<span class="proj-caret">${isExpanded ? '▾' : '▸'}</span>`}<span>${esc(p.name)}</span></span>
        ${projActionsHtml}
      </div>
      ${isExpanded ? `
      <div class="agent-stack">
        ${p.agents.map((a) => {
          const isImplicit = a.role === 'implicit';
          const agentOwnedTasks = projTasks.filter((t) =>
            t.agentKey === a.key || t.currentOwner === a.key,
          );
          const liveAgentTasks = agentOwnedTasks
            .filter((t) => ['running', 'queued', 'waiting', 'blocked'].includes(t.status))
            .sort((x, y) => {
              const xBusy = ['running', 'queued'].includes(x.status) ? 0 : 1;
              const yBusy = ['running', 'queued'].includes(y.status) ? 0 : 1;
              if (xBusy !== yBusy) return xBusy - yBusy;
              return String(y.updatedAt || '').localeCompare(String(x.updatedAt || ''));
            });
          const liveRtCount = state.allTasks.length > 0
            ? agentOwnedTasks.filter((t) => ['running', 'queued'].includes(t.status)).length
            : (typeof a.liveTaskCount === 'number' ? a.liveTaskCount : 0);
          const isAct = state.viewMode === 'agent' && state.agentKey === a.key && (!isImplicit || !state.selectedTaskId);
          const baseRtStatus = a.runtimeStatus || (a.live ? 'idle' : 'offline');
          const rtStatus = liveRtCount > 0
            ? 'busy'
            : (baseRtStatus === 'offline' ? 'offline' : 'idle');
          const statusLabel = rtStatus === 'offline'
            ? '离线'
            : (liveRtCount > 0 ? `忙碌 (${liveRtCount})` : '空闲');
          const nestedRts = liveAgentTasks.length > 0
            ? `<div class="implicit-rt-list">${liveAgentTasks.map((rt) => {
                const rtAct = state.viewMode === 'agent' && state.agentKey === a.key && state.selectedTaskId === rt.taskId;
                const rtBusy = ['running', 'queued'].includes(rt.status);
                const dotCls = rtBusy ? 'rt-dot live' : 'rt-dot ok';
                const rtStatusText = rtBusy ? '忙碌' : (rt.status === 'waiting' ? '等待' : '受阻');
                const briefRaw = String(rt.checkpoint?.summary || rt.directive || '').replace(/\s+/g, ' ').trim();
                const briefText = briefRaw.length > 26 ? `${briefRaw.slice(0, 26)}…` : briefRaw;
                const roleTag = rt.subagentRole ? `[${rt.subagentRole}] ` : '';
                return `<div class="implicit-rt-row-wrap">
                  <button type="button" class="implicit-rt-row ${rtAct ? 'active' : ''}" data-jump-implicit-runtime="${esc(rt.taskId)}" data-agent-key="${esc(a.key)}" data-proj-id="${esc(p.id)}" data-scope-type="${scopeType}" title="${esc(rt.title)} — ${esc(briefRaw)}">
                    <div class="implicit-rt-main">
                      <span class="${dotCls}"></span>
                      <span class="implicit-rt-title">${esc(roleTag)}${esc((rt.title || rt.taskId).slice(0, 13))}${(rt.title || '').length > 13 ? '…' : ''}</span>
                      <span class="muted">${esc(rtStatusText)}</span>
                    </div>
                    ${briefText ? `<div class="implicit-rt-brief">${esc(briefText)}</div>` : ''}
                  </button>
                  <button type="button" class="rt-stop-btn mini" data-stop-runtime-task="${esc(rt.taskId)}" title="停止该 Runtime 并级联停止其全部子 Agent">■</button>
                </div>`;
              }).join('')}</div>`
            : '';
          const agentStopBtn = (liveRtCount > 0 || liveAgentTasks.length > 0)
            ? `<button type="button" class="rt-stop-btn" data-stop-agent="${esc(a.key)}" title="停止 ${esc(a.name)} 及其全部子 Agent 推理">■ 停</button>`
            : '';
          return `<div class="agent-row-wrap">
            <button type="button" class="agent-row ${rtStatus !== 'offline' ? 'live' : ''} ${isAct ? 'active' : ''}" data-select-agent="${esc(a.key)}" data-proj-id="${esc(p.id)}" data-scope-type="${scopeType}">
              <span>${esc(a.name)}</span>
              <span class="rt-badge-${esc(rtStatus)}">${esc(statusLabel)}</span>
            </button>
            ${agentStopBtn}
          </div>${nestedRts}`;
        }).join('')}
        ${historyBtn}
        ${memApprovalBtn}
      </div>` : ''}
    </div>
  `;
}

export function renderSidebar(globalProjListEl, workspaceTreeEl) {
  const globalLiveCount = state.allTasks.filter((t) => ['running', 'queued'].includes(t.status)).length;
  const globalBlockedCount = state.allTasks.filter((t) => ['blocked', 'waiting'].includes(t.status)).length;
  const isDashSel = state.viewMode === 'global-dashboard';
  const dashCard = `
    <div class="proj-node ${isDashSel ? 'selected-proj' : ''}" style="margin-top:6px;">
      <button type="button" class="history-row ${isDashSel ? 'active' : ''}" data-open-global-dashboard="1">
        <span><strong>全局 Dashboard</strong></span>
        <span class="muted">${globalLiveCount > 0 ? `运行 ${globalLiveCount}` : (globalBlockedCount > 0 ? `待审 ${globalBlockedCount}` : '全项目总览')}</span>
      </button>
    </div>
  `;
  const zt = state.ztermInfo || null;
  const ztLoggedIn = Boolean(zt?.loggedIn);
  const ztMachines = Array.isArray(zt?.machines) ? zt.machines : [];
  const ztOnlineCnt = ztMachines.filter((m) => m.online).length;
  const accountCard = `
    <div class="account-entry-card ${ztLoggedIn ? 'logged-in' : ''}">
      <div class="account-entry-info">
        <span class="acct-dot ${ztLoggedIn ? 'ok' : (zt?.daemonAvailable ? 'warn' : 'off')}"></span>
        <div class="account-entry-text">
          <div class="account-entry-title">${ztLoggedIn ? esc(zt?.user?.username || '已登录账号') : '账号未登录'}</div>
          <div class="muted" style="font-size:10px;">${ztLoggedIn ? `跨机在线 ${ztOnlineCnt}/${ztMachines.length}` : (zt?.daemonAvailable ? '点击登录跨机互联' : 'Daemon 未连接')}</div>
        </div>
      </div>
      <button type="button" class="subtle-btn" data-open-account-modal="1">${ztLoggedIn ? '账号' : '登录'}</button>
    </div>
  `;
  const brakePanel = `
    <div class="agent-stop-panel ${globalLiveCount > 0 ? 'has-live' : ''}">
      <div class="agent-stop-panel-meta">
        <span class="agent-stop-title">推理急停控制</span>
        <span class="muted">${globalLiveCount > 0 ? `活跃 ${globalLiveCount}` : '全部空闲'}</span>
      </div>
      <button type="button" class="brake-all-btn ${globalLiveCount > 0 ? 'hot' : ''}" data-emergency-stop-all="1" title="全局急停刹车：立即停止 CEO、所有项目显式/隐式 Agent 及全部子 Agent 推理">
        ■ 停止全部推理
      </button>
    </div>
  `;
  const nextGlobalHtml = accountCard + brakePanel + state.globalProjects.map((p) => renderProjectCard('global', p)).join('') + dashCard;
  if (globalProjListEl.dataset.lastHtml !== nextGlobalHtml) {
    globalProjListEl.dataset.lastHtml = nextGlobalHtml;
    globalProjListEl.innerHTML = nextGlobalHtml;
  }
  const nextWsHtml = state.workspaces.map((ws) => `
    <div class="ws-block">
      <div class="ws-head">
        <span class="ws-name">${esc(ws.name)}${ws.machineId ? ` <span class="subtle-btn" style="font-size:10px;padding:0 5px;" title="跨机器 Workspace（${esc(ws.machineId)}）">@${esc(ws.machineName || ws.machineId)}</span>` : ''}</span>
        <span style="display:inline-flex;align-items:center;gap:4px;">
          <button type="button" class="subtle-btn" data-add-proj="${esc(ws.id)}">+ 项目</button>
          <button type="button" class="subtle-btn" data-edit-ws="${esc(ws.id)}" title="编辑 Workspace">编辑</button>
          <button type="button" class="subtle-btn" data-delete-ws="${esc(ws.id)}" title="移除 Workspace">移除</button>
        </span>
      </div>
      <div class="ws-cwd">${esc(ws.cwd)}</div>
      <div class="proj-list">
        ${ws.projects.map((p) => renderProjectCard('workspace', p)).join('')}
      </div>
    </div>
  `).join('');
  if (workspaceTreeEl.dataset.lastHtml !== nextWsHtml) {
    workspaceTreeEl.dataset.lastHtml = nextWsHtml;
    workspaceTreeEl.innerHTML = nextWsHtml;
  }
}
