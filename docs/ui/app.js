import { apiClient } from './api/client.js';
import { MAIN_TAB_PANELS, state, findCurrentSelection } from './state/store.js';
import {
  esc,
  normalizeText,
  formatOwnerLabel,
  resolveRootTaskId,
  isLiveTaskStatus,
} from './operators/task-tree.js';
import {
  formatElapsed,
  formatInlineMd,
  renderMarkdown,
  renderExpandableMd,
} from './operators/checkpoint-view.js';
import { formatTaskTrackingBadge } from './components/status-badge.js';
import {
  renderWinTreeNode,
  renderPlanChecklistHtml,
  renderEditedFilesCard,
  renderCheckpoint3LayerItem,
} from './components/win-tree.js';
import { renderTaskHistoryView } from './views/task-history-view.js';
import { renderProjectOverview } from './views/project-overview.js';
import { renderGlobalDashboardView } from './views/global-dashboard.js';
import { renderMemoryApprovalsView } from './views/memory-approvals.js';
import { renderBoardView } from './views/board-view.js';
import { renderDebugPane } from './views/debug-pane.js';
import {
  renderDiffLines,
  openChangesModal,
  selectChangesModalFile,
  closeChangesModal,
} from './components/changes-modal.js';

const sidebarEl = document.getElementById('sidebar');
const globalProjListEl = document.getElementById('global-proj-list');
const workspaceTreeEl = document.getElementById('workspace-tree');
const headerTitleEl = document.getElementById('header-title');
const headerCwdEl = document.getElementById('header-cwd');
const livenessBadgeEl = document.getElementById('liveness-badge');
const toggleRuntimeBtn = document.getElementById('toggle-runtime-btn');
const debugBarEl = document.getElementById('debug-bar');
const debugSummaryEl = document.getElementById('debug-summary');
const debugPaneEl = document.getElementById('debug-pane');
const taskPillBarEl = document.getElementById('task-pill-bar');
const debugToggleBtn = document.getElementById('debug-toggle-btn');
const projectOverviewEl = document.getElementById('project-overview');
const agentTabPanelEl = document.getElementById('agent-tab-panel');
const tabPanelTitleEl = document.getElementById('tab-panel-title');
const tabPanelContentEl = document.getElementById('tab-panel-content');
const agentSessionEl = document.getElementById('agent-session');
const chatFeedEl = document.getElementById('chat-feed');
const activeTasksEl = document.getElementById('active-tasks');
const chatForm = document.getElementById('chat-form');
const chatInput = document.getElementById('chat-input');
const turboModeBtn = document.getElementById('turbo-mode-btn');
const sidePanelEl = document.getElementById('side-panel');
const panelTitleEl = document.getElementById('panel-title');
const panelContentEl = document.getElementById('panel-content');

state.expandedProjIds = new Set();
state.waitingDrafts = new Map();
state.debug = true;
state.debugLocked = false;
state.debugShowDiff = true;
state.debugStickToBottom = true;
state.sessionStickToBottom = true;
state.selectedUserSeq = null;
state.selectedRequestId = null;
state.debugReqIndex = null;
state.rerunFromSeq = null;

function currentNavLabel() {
  const { proj, agent } = findCurrentSelection();
  if (state.selectedTaskId) {
    const t = state.tasks.find((x) => x.taskId === state.selectedTaskId)
      || state.allTasks.find((x) => x.taskId === state.selectedTaskId);
    if (t) return `${(t.title || t.taskId).slice(0, 16)}${(t.title || '').length > 16 ? '…' : ''}`;
  }
  if (agent) return `${proj?.name ? `${proj.name} / ` : ''}${agent.name}`;
  if (proj) return proj.name;
  return 'CEO';
}

function pushNavSnapshot() {
  const snap = {
    label: currentNavLabel(),
    viewMode: state.viewMode,
    scopeType: state.scopeType,
    projId: state.projId,
    agentKey: state.agentKey,
    selectedTaskId: state.selectedTaskId,
    historyScope: state.historyScope,
  };
  const last = state.navStack[state.navStack.length - 1];
  if (
    last
    && last.viewMode === snap.viewMode
    && last.agentKey === snap.agentKey
    && last.selectedTaskId === snap.selectedTaskId
    && last.projId === snap.projId
  ) {
    return;
  }
  state.navStack.push(snap);
  if (state.navStack.length > 24) state.navStack.shift();
}

function restoreNavSnapshot(targetIndex) {
  if (state.navStack.length === 0) {
    state.selectedTaskId = null;
    void refreshAll();
    return;
  }
  const idx = typeof targetIndex === 'number'
    ? Math.max(0, Math.min(targetIndex, state.navStack.length - 1))
    : state.navStack.length - 1;
  const snap = state.navStack[idx];
  state.navStack = state.navStack.slice(0, idx);
  state.viewMode = snap.viewMode || 'agent';
  state.scopeType = snap.scopeType || 'workspace';
  state.projId = snap.projId;
  state.agentKey = snap.agentKey;
  state.selectedTaskId = snap.selectedTaskId;
  state.historyScope = snap.historyScope || null;
  state.openPillTaskId = null;
  state.debugLocked = false;
  closePanel();
  void refreshAll();
}

function renderNavBreadcrumbBar() {
  if (state.navStack.length === 0 && !state.selectedTaskId) return '';
  const prev = state.navStack[state.navStack.length - 1];
  const backLabel = prev ? `← 返回上一级（${prev.label}）` : '← 返回上一级';
  const crumbs = state.navStack.map((item, idx) =>
    `<button type="button" class="nav-crumb" data-nav-index="${idx}">${esc(item.label)}</button><span class="nav-sep">›</span>`,
  ).join('');
  return `<div class="nav-breadcrumb-bar">
    <button type="button" class="nav-back-btn" data-nav-back="1">${esc(backLabel)}</button>
    <div class="nav-crumb-trail">${crumbs}<span class="nav-crumb current">${esc(currentNavLabel())}</span></div>
  </div>`;
}

// esc and findCurrentSelection are imported from ./operators/task-tree.js and ./state/store.js

function taskBelongsToProject(t, p, isGlobal) {
  if (isGlobal) return true;
  if (t.projectId) return t.projectId === p.id;
  if (t.agentKey && t.agentKey.startsWith(`${p.id}:`)) return true;
  if (t.currentOwner && t.currentOwner.startsWith(`${p.id}:`)) return true;
  if (p.cwd && t.workspaceCwd && t.workspaceCwd === p.cwd) return true;
  return false;
}

function renderProjectCard(scopeType, p) {
  const isProjSel = state.viewMode === 'project' && state.projId === p.id;
  const isGlobal = scopeType === 'global';
  const isExpanded = isGlobal || state.expandedProjIds.has(p.id);
  const isHistorySel = state.viewMode === 'history' && ((isGlobal && state.historyScope?.kind === 'ceo') || (!isGlobal && state.historyScope?.kind === 'project' && state.historyScope?.projId === p.id));
  const isMemSel = state.viewMode === 'memory-approvals' && ((isGlobal && state.memoryApprovalProjId === null) || (!isGlobal && state.memoryApprovalProjId === p.id));
  const projLiveCount = typeof p.liveTaskCount === 'number'
    ? p.liveTaskCount
    : state.allTasks.filter((t) =>
        ['running', 'queued'].includes(t.status) && taskBelongsToProject(t, p, isGlobal),
      ).length;
  const historyBtn = isGlobal
    ? `<button type="button" class="history-row ${isHistorySel ? 'active' : ''}" data-open-history="ceo" data-proj-id="${esc(p.id)}"><span>任务历史</span><span class="muted">总控汇报</span></button>`
    : `<button type="button" class="history-row ${isHistorySel ? 'active' : ''}" data-open-history="project" data-proj-id="${esc(p.id)}"><span>任务历史</span><span class="muted">已完成</span></button>`;
  const memApprovalBtn = isGlobal
    ? `<button type="button" class="history-row ${isMemSel ? 'active' : ''}" data-open-memory-approvals="global"><span>记忆审批</span><span class="muted">待审入库</span></button>`
    : `<button type="button" class="history-row ${isMemSel ? 'active' : ''}" data-open-memory-approvals="${esc(p.id)}"><span>记忆审批</span><span class="muted">项目语义</span></button>`;
  return `
    <div class="proj-node ${isProjSel ? 'selected-proj' : ''} ${isExpanded ? 'expanded' : 'collapsed'}">
      <div class="proj-row" data-select-proj="${esc(p.id)}" data-scope-type="${scopeType}">
        <span class="proj-row-title">${isGlobal ? '' : `<span class="proj-caret">${isExpanded ? '▾' : '▸'}</span>`}<span>${esc(p.name)}</span></span>
        <span class="subtle-btn" title="运行中任务数">${esc(projLiveCount)}</span>
      </div>
      ${isExpanded ? `
      <div class="agent-stack">
        ${p.agents.map((a) => {
          const isImplicit = a.role === 'implicit' || a.key.endsWith(':implicit');
          const agentOwnedTasks = state.allTasks.filter((t) =>
            (t.agentKey === a.key || t.currentOwner === a.key) && taskBelongsToProject(t, p, isGlobal),
          );
          const liveAgentTasks = agentOwnedTasks
            .filter((t) => ['running', 'queued', 'waiting', 'blocked'].includes(t.status))
            .sort((x, y) => {
              const xBusy = ['running', 'queued'].includes(x.status) ? 0 : 1;
              const yBusy = ['running', 'queued'].includes(y.status) ? 0 : 1;
              if (xBusy !== yBusy) return xBusy - yBusy;
              return String(y.updatedAt || '').localeCompare(String(x.updatedAt || ''));
            });
          const liveRtCount = typeof a.liveTaskCount === 'number'
            ? a.liveTaskCount
            : agentOwnedTasks.filter((t) => ['running', 'queued'].includes(t.status)).length;
          const isAct = state.viewMode === 'agent' && state.agentKey === a.key && (!isImplicit || !state.selectedTaskId);
          const baseRtStatus = a.runtimeStatus || (a.live ? 'idle' : 'offline');
          const rtStatus = baseRtStatus === 'offline'
            ? 'offline'
            : (liveRtCount > 0 ? 'busy' : baseRtStatus);
          const statusLabel = rtStatus === 'offline'
            ? '离线'
            : (liveRtCount > 0 ? `忙碌 (${liveRtCount})` : (rtStatus === 'busy' ? '忙碌' : '空闲'));
          const nestedRts = isImplicit && liveAgentTasks.length > 0
            ? `<div class="implicit-rt-list">${liveAgentTasks.map((rt) => {
                const rtAct = state.viewMode === 'agent' && state.agentKey === a.key && state.selectedTaskId === rt.taskId;
                const rtBusy = ['running', 'queued'].includes(rt.status);
                const dotCls = rtBusy ? 'rt-dot live' : 'rt-dot ok';
                const rtStatusText = rtBusy ? '忙碌' : (rt.status === 'waiting' ? '等待' : '受阻');
                const briefRaw = String(rt.checkpoint?.summary || rt.directive || '').replace(/\s+/g, ' ').trim();
                const briefText = briefRaw.length > 26 ? `${briefRaw.slice(0, 26)}…` : briefRaw;
                const roleTag = rt.subagentRole ? `[${rt.subagentRole}] ` : '';
                return `<button type="button" class="implicit-rt-row ${rtAct ? 'active' : ''}" data-jump-implicit-runtime="${esc(rt.taskId)}" data-agent-key="${esc(a.key)}" data-proj-id="${esc(p.id)}" data-scope-type="${scopeType}" title="${esc(rt.title)} — ${esc(briefRaw)}">
                  <div class="implicit-rt-main">
                    <span class="${dotCls}"></span>
                    <span class="implicit-rt-title">${esc(roleTag)}${esc((rt.title || rt.taskId).slice(0, 14))}${(rt.title || '').length > 14 ? '…' : ''}</span>
                    <span class="muted">${esc(rtStatusText)}</span>
                  </div>
                  ${briefText ? `<div class="implicit-rt-brief">${esc(briefText)}</div>` : ''}
                </button>`;
              }).join('')}</div>`
            : '';
          return `<button type="button" class="agent-row ${rtStatus !== 'offline' ? 'live' : ''} ${isAct ? 'active' : ''}" data-select-agent="${esc(a.key)}" data-proj-id="${esc(p.id)}" data-scope-type="${scopeType}">
            <span>${esc(a.name)}</span>
            <span class="rt-badge-${esc(rtStatus)}">${esc(statusLabel)}</span>
          </button>${nestedRts}`;
        }).join('')}
        ${historyBtn}
        ${memApprovalBtn}
      </div>` : ''}
    </div>
  `;
}

function renderSidebar() {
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
  globalProjListEl.innerHTML = state.globalProjects.map((p) => renderProjectCard('global', p)).join('') + dashCard;
  workspaceTreeEl.innerHTML = state.workspaces.map((ws) => `
    <div class="ws-block">
      <div class="ws-head">
        <span class="ws-name">${esc(ws.name)}</span>
        <button type="button" class="subtle-btn" data-add-proj="${esc(ws.id)}">+ 项目</button>
      </div>
      <div class="ws-cwd">${esc(ws.cwd)}</div>
      <div class="proj-list">
        ${ws.projects.map((p) => renderProjectCard('workspace', p)).join('')}
      </div>
    </div>
  `).join('');
}

// formatInlineMd, renderMarkdown, normalizeText, renderExpandableMd imported from ./operators/

function renderMessageHtml(m) {
  const role = m.data?.role || 'system';
  const content = m.data?.content || '';
  const seq = m.seq;
  const canAct = (role === 'user' || role === 'assistant') && typeof seq === 'number';
  const actionsHtml = canAct
    ? `<div class="msg-actions">
        <button type="button" class="subtle-btn" data-copy-seq="${seq}">复制</button>
        <button type="button" class="subtle-btn" data-fork-seq="${seq}">分叉</button>
        ${role === 'user' ? `<button type="button" class="subtle-btn" data-rerun-seq="${seq}">重跑</button>` : ''}
        <button type="button" class="subtle-btn" data-remove-seq="${seq}">移除</button>
      </div>`
    : '';
  const taskAttr = m.data?.taskId ? ` data-task-id="${esc(m.data.taskId)}"` : '';
  const userSeq = role === 'user' && typeof seq === 'number'
    ? seq
    : (typeof m.data?.userMsgSeq === 'number' ? m.data.userMsgSeq : null);
  const seqAttr = typeof seq === 'number' ? ` data-msg-seq="${seq}"` : '';
  const userSeqAttr = userSeq !== null ? ` data-user-seq="${userSeq}"` : '';
  const reqIdAttr = typeof m.data?.requestId === 'string' && m.data.requestId
    ? ` data-request-id="${esc(m.data.requestId)}"`
    : '';
  const isBoundMsg = Boolean(
    state.debugLocked && (
      (state.selectedRequestId && m.data?.requestId === state.selectedRequestId) ||
      (state.selectedUserSeq !== null && userSeq === state.selectedUserSeq) ||
      (state.selectedTaskId && !state.selectedUserSeq && m.data?.taskId === state.selectedTaskId)
    ),
  );
  const focusClass = isBoundMsg ? ' selected-focus' : '';
  const linkedTask = m.data?.isTaskConclusion && m.data?.taskId ? state.tasks.find((t) => t.taskId === m.data.taskId) : null;
  const conclusionBadge = linkedTask
    ? `<div class="task-meta" style="margin-bottom:4px;">任务结论 · ${esc(linkedTask.title)}（${esc(linkedTask.taskId)}）</div>`
    : '';
  const msgImages = Array.isArray(m.data?.images) ? m.data.images : [];
  const imagesHtml = msgImages.length > 0
    ? `<div class="msg-images">${msgImages.map((img) => `<a class="msg-image-link" href="${esc(img.dataUrl || '')}" target="_blank" rel="noopener"><img class="msg-image-thumb" src="${esc(img.dataUrl || '')}" alt="${esc(img.name || 'image')}" /></a>`).join('')}</div>`
    : '';
  return `<div class="msg ${esc(role)}${focusClass}"${taskAttr}${seqAttr}${userSeqAttr}${reqIdAttr}>${conclusionBadge}${imagesHtml}<div class="md-body">${renderMarkdown(content)}</div>${actionsHtml}</div>`;
}

function captureWaitingInputFocus(container) {
  if (!container) return null;
  const active = document.activeElement;
  if (!active || active.tagName !== 'INPUT' || !container.contains(active)) return null;
  const form = active.closest('form[data-waiting-task]');
  if (!form) return null;
  const taskId = form.getAttribute('data-waiting-task');
  if (!taskId) return null;
  state.waitingDrafts.set(taskId, active.value);
  return {
    taskId,
    selectionStart: active.selectionStart,
    selectionEnd: active.selectionEnd,
  };
}

function restoreWaitingInputFocus(container, focusInfo) {
  if (!container) return;
  for (const form of container.querySelectorAll('form[data-waiting-task]')) {
    const tid = form.getAttribute('data-waiting-task');
    const inp = form.querySelector('input');
    if (tid && inp && state.waitingDrafts.has(tid)) {
      inp.value = state.waitingDrafts.get(tid);
    }
  }
  if (!focusInfo) return;
  const target = container.querySelector(`form[data-waiting-task="${CSS.escape(focusInfo.taskId)}"] input`);
  if (!target) return;
  target.focus({ preventScroll: true });
  if (typeof focusInfo.selectionStart === 'number' && typeof focusInfo.selectionEnd === 'number') {
    try { target.setSelectionRange(focusInfo.selectionStart, focusInfo.selectionEnd); } catch {}
  }
}

function renderChat(agent) {
  const scrollEl = document.getElementById('session-scroll');
  if (scrollEl && !scrollEl.dataset.scrollBound) {
    scrollEl.dataset.scrollBound = '1';
    scrollEl.addEventListener('scroll', () => {
      state.sessionStickToBottom = (scrollEl.scrollHeight - scrollEl.scrollTop - scrollEl.clientHeight) < 80;
    });
  }
  const nearBottom = state.sessionStickToBottom;
  if (state.messages.length === 0 && state.tasks.length === 0 && !state.pendingIntakeStartedAt) {
    const emptyMsg = agent && (agent.runtimeStatus === 'offline' || !agent.live)
      ? `${agent.name} 当前处于离线（OFFLINE）状态。点击右上角「启动 Runtime」或发送消息即可恢复至空闲（IDLE）。`
      : '空闲就绪（IDLE）：可直接提问，或下达复杂任务自动建档执行。';
    chatFeedEl.innerHTML = `<div class="msg system">${esc(emptyMsg)}</div>`;
    if (activeTasksEl) activeTasksEl.innerHTML = '';
    return;
  }
  const isImplicitView = Boolean(agent && (agent.role === 'implicit' || agent.key.endsWith(':implicit')));
  if (isImplicitView && !state.selectedTaskId && state.tasks.length > 0) {
    state.selectedTaskId = state.tasks[0].taskId;
  }
  const focusedTask = state.selectedTaskId
    ? (state.tasks.find((t) => t.taskId === state.selectedTaskId)
      || state.allTasks.find((t) => t.taskId === state.selectedTaskId)
      || null)
    : null;
  const navBarHtml = renderNavBreadcrumbBar();
  const visibleTasks = focusedTask
    ? [focusedTask]
    : state.tasks.slice(0, 12);
  const visibleMessages = focusedTask
    ? state.messages.filter((m) => !m.data?.taskId || m.data.taskId === focusedTask.taskId)
    : state.messages;
  const implicitRtBarHtml = isImplicitView
    ? `<div class="implicit-rt-bar">
        <span class="muted">隐式 Runtime（1 Runtime = 1 任务）：</span>
        ${state.tasks.slice(0, 8).map((rt) => `
          <button type="button" class="subtle-btn ${state.selectedTaskId === rt.taskId ? 'active-rt' : ''}" data-jump-implicit-runtime="${esc(rt.taskId)}" data-agent-key="${esc(agent.key)}" data-proj-id="${esc(state.projId || '')}" data-scope-type="${esc(state.scopeType || 'workspace')}">
            ${esc((rt.title || rt.taskId).slice(0, 14))}${(rt.title || '').length > 14 ? '…' : ''} · ${esc(rt.semanticStage || rt.status)}
          </button>
        `).join('')}
        ${agent.key.endsWith(':implicit') ? `<button type="button" class="subtle-btn" data-select-agent="${esc(agent.key.replace(/:implicit$/, ':explicit'))}" data-proj-id="${esc(state.projId || '')}" data-scope-type="${esc(state.scopeType || 'workspace')}">← 返回显式 Agent</button>` : ''}
      </div>`
    : '';
  const taskById = new Map(visibleTasks.map((t) => [t.taskId, t]));
  const tasksWithSpokenConclusion = new Set(
    visibleMessages
      .filter((m) => m.data?.role === 'assistant' && m.data?.isTaskConclusion && m.data?.taskId)
      .map((m) => m.data.taskId),
  );
  const isLiveTaskStatus = (s) => ['created', 'queued', 'running', 'waiting', 'blocked', 'ready_for_review'].includes(s);
  const visibleIds = new Set(visibleTasks.map((t) => t.taskId));
  const timelineTasks = focusedTask
    ? visibleTasks
    : visibleTasks.filter((t) => isLiveTaskStatus(t.status) && (!t.parentTaskId || !visibleIds.has(t.parentTaskId)));
  const historyTasks = focusedTask
    ? []
    : visibleTasks.filter((t) => !isLiveTaskStatus(t.status) && (!t.parentTaskId || !visibleIds.has(t.parentTaskId)));
  let latestHistoryTaskId = null;
  let latestHistoryTs = -1;
  for (const ht of historyTasks) {
    const ts = Date.parse(ht.updatedAt || ht.createdAt || '') || 0;
    if (ts >= latestHistoryTs) {
      latestHistoryTs = ts;
      latestHistoryTaskId = ht.taskId;
    }
  }
  const timeline = [
    ...visibleMessages.map((m, idx) => {
      let sortMs = Date.parse(m.ts || '') || 0;
      const linkedTask = m.data?.taskId ? taskById.get(m.data.taskId) : null;
      if (linkedTask) {
        const createdMs = Date.parse(linkedTask.createdAt || '') || 0;
        const updatedMs = Date.parse(linkedTask.updatedAt || linkedTask.createdAt || '') || createdMs;
        if (m.data?.role === 'system' && String(m.data?.content || '').startsWith('已建档任务合同')) {
          sortMs = Math.min(sortMs, createdMs - 1);
        } else if (m.data?.role === 'assistant' && m.data?.isTaskConclusion) {
          sortMs = Math.max(sortMs, updatedMs + 1);
        }
      }
      return {
        kind: 'message',
        sortMs,
        order: idx,
        html: renderMessageHtml(m),
      };
    }),
    ...timelineTasks.map((t, idx) => ({
      kind: 'task',
      sortMs: Date.parse(t.createdAt || '') || 0,
      order: idx,
      html: renderTaskCardHtml(t, tasksWithSpokenConclusion.has(t.taskId), { expandLatestSummary: Boolean(focusedTask) }),
    })),
  ].sort((a, b) => {
    if (a.sortMs !== b.sortMs) return a.sortMs - b.sortMs;
    if (a.kind !== b.kind) return a.kind === 'message' ? -1 : 1;
    return a.order - b.order;
  });
  const historyTierHtml = !focusedTask
    ? `<section class="history-tier-section">
        <div class="history-tier-head">
          <span>历史会话（Session History · ${historyTasks.length}）</span>
          <form class="archive-search-form" data-archive-search-form="session">
            <input type="search" class="archive-search-input" placeholder="搜索已归档会话并恢复..." value="${esc(state.archiveSearchQuery || '')}" />
            <button type="submit" class="subtle-btn">搜归档</button>
          </form>
        </div>
        <div class="archive-search-results" data-archive-results="session"></div>
        ${historyTasks.length > 0
          ? `<div class="history-tier-list">${historyTasks.map((t) => renderTaskCardHtml(t, tasksWithSpokenConclusion.has(t.taskId), { expandLatestSummary: t.taskId === latestHistoryTaskId })).join('')}</div>`
          : '<div class="muted" style="font-size:11.5px;">暂无已结束的历史会话</div>'}
      </section>`
    : '';
  const itemsHtml = navBarHtml + implicitRtBarHtml + timeline.map((item) => item.html).join('') + historyTierHtml;
  const alreadyPersisted = Boolean(
    state.pendingText && state.messages.some(
      (m) => m.data?.role === 'user'
        && String(m.data?.content || '').trim() === state.pendingText.trim()
        && Date.parse(m.ts || '') >= (state.pendingIntakeStartedAt - 5000),
    ),
  );
  const pendingHtml = state.pendingIntakeStartedAt
    ? `${state.pendingText && !alreadyPersisted ? `<div class="msg user"><div>${esc(state.pendingText)}</div></div>` : ''}
       <div class="msg system" style="display:flex;align-items:center;gap:6px;"><span class="pulse-dot"></span><span>正在解析并路由请求...</span><span class="live-timer" data-started-at="${new Date(state.pendingIntakeStartedAt).toISOString()}">0.0s</span></div>`
    : '';
  const chatFocus = captureWaitingInputFocus(chatFeedEl);
  chatFeedEl.innerHTML = itemsHtml + pendingHtml;
  restoreWaitingInputFocus(chatFeedEl, chatFocus);
  if (activeTasksEl) activeTasksEl.innerHTML = '';
  if (scrollEl && !chatFocus && (nearBottom || state.pendingIntakeStartedAt)) {
    scrollEl.scrollTop = scrollEl.scrollHeight;
  }
}

// formatElapsed imported from ./operators/checkpoint-view.js

// renderDiffLines imported from ./components/changes-modal.js

function renderStepItem(s) {
  if (s.action === 'model.text') {
    return `<div class="step-narrative md-body">${renderMarkdown(s.title || '')}</div>`;
  }
  const dot = s.status === 'running'
    ? '<span class="pulse-dot"></span>'
    : (s.status === 'failed' ? '<span class="step-dot fail"></span>' : '<span class="step-dot ok"></span>');
  const catIcon = s.category === 'write'
    ? '✎'
    : s.category === 'search'
      ? '⌕'
      : s.category === 'read'
        ? '📄'
        : '›';
  const stepCls = s.status === 'failed'
    ? 'failed'
    : (s.category === 'write' && s.status === 'done' ? 'write-ok' : s.status);
  const timeHtml = s.status === 'running'
    ? `<span class="live-timer" data-started-at="${esc(s.ts)}">${formatElapsed(s.ts)}</span>`
    : (typeof s.durationMs === 'number' ? `<span>${s.durationMs}ms</span>` : '');
  const labelText = s.action && s.action !== s.title ? `${s.title} · ${s.action}` : s.title;
  const pathHtml = s.targetPath ? `<span class="task-step-path">${esc(s.targetPath)}</span>` : '';
  const sumHtml = s.summary
    ? `<div class="task-step-summary">${pathHtml ? `${pathHtml} · ` : ''}${esc(s.summary)}</div>`
    : (pathHtml ? `<div class="task-step-summary">${pathHtml}</div>` : '');
  const diffHtml = s.diff
    ? `<details><summary>查看变更 DIFF</summary><div class="diff-block">${renderDiffLines(s.diff)}</div></details>`
    : '';
  const previewText = s.preview || s.output;
  const outHtml = !s.diff && previewText
    ? `<details><summary>${s.category === 'read' ? '查看读取内容' : '查看输出'}</summary><pre>${esc(previewText)}</pre></details>`
    : '';
  return `<div class="task-step ${esc(stepCls)}"><div class="task-step-row"><span style="display:flex;align-items:center;gap:6px;">${dot}<span class="step-cat-icon">${catIcon}</span><span>${esc(labelText)}</span></span>${timeHtml}</div>${sumHtml}${diffHtml}${outHtml}</div>`;
}

function renderFailedBranch(taskId, f) {
  const detailBtn = f.detailRef?.detailId
    ? `<button type="button" class="subtle-btn" data-detail-task="${esc(taskId)}" data-detail-id="${esc(f.detailRef.detailId)}">查看详情</button>`
    : '';
  return `
    <div class="failed-branch" data-failed-ckpt="${esc(f.checkpointId)}">
      <div class="ckpt-node-head"><span>↳ 失败分支 · ${esc(f.reason || '探索回退')}</span>${detailBtn}</div>
      ${f.purpose ? `<div class="ckpt-field"><span class="ckpt-field-label">目的</span>${esc(f.purpose)}</div>` : ''}
      ${f.summary ? `<div class="ckpt-field"><span class="ckpt-field-label">结果</span>${esc(f.summary)}</div>` : ''}
      ${f.detailRef?.detailId ? `<div class="ckpt-detail-box" data-detail-box="${esc(f.detailRef.detailId)}" hidden></div>` : ''}
    </div>
  `;
}

// changes modal helpers imported from ./components/changes-modal.js

// renderEditedFilesCard, renderCheckpoint3LayerItem imported from ./components/win-tree.js

function renderCheckpointTree(t, expandLatestSummary = false) {
  const checkpoints = Array.isArray(t.checkpoints) && t.checkpoints.length > 0
    ? t.checkpoints
    : (t.checkpoint && t.checkpoint.outcome !== 'rollback' ? [t.checkpoint] : []);
  const failedAttempts = Array.isArray(t.failedAttempts) ? t.failedAttempts : [];
  if (checkpoints.length === 0 && failedAttempts.length === 0) return '';
  const renderedFailIds = new Set();
  const nodesHtml = checkpoints.map((c, idx) => {
    const isLast = idx === checkpoints.length - 1;
    const branches = failedAttempts.filter((f) => f.parentCheckpointId === c.checkpointId);
    for (const b of branches) renderedFailIds.add(b.checkpointId);
    const branchesHtml = branches.map((b) => renderFailedBranch(t.taskId, b)).join('');
    return `${renderCheckpoint3LayerItem(t.taskId, c, { openLevel2: Boolean(expandLatestSummary && isLast) })}${branchesHtml}`;
  }).join('');
  const orphanBranches = failedAttempts
    .filter((f) => !renderedFailIds.has(f.checkpointId))
    .map((f) => renderFailedBranch(t.taskId, f))
    .join('');
  const elapsedMs = Math.max(0, Date.parse(t.updatedAt || t.createdAt) - Date.parse(t.createdAt));
  const elapsedText = `${(elapsedMs / 1000).toFixed(1)}s`;
  return `
    <div class="checkpoint-tree-wrap">
      <div class="ckpt-tree-meta">已用时 ${esc(elapsedText)} · ${checkpoints.length} 个检查点${failedAttempts.length > 0 ? ` · ${failedAttempts.length} 个失败分支` : ''}</div>
      <div class="checkpoint-tree">${nodesHtml}${orphanBranches}</div>
    </div>
  `;
}

function renderTaskConclusion(t, checkpoints, steps) {
  const goal = t.title || t.directive || '完成当前任务';
  const processes = checkpoints
    .map((c) => c.compressed?.process)
    .filter(Boolean);
  const doneText = processes.length > 0
    ? processes.join(' → ')
    : (steps.filter((s) => s.title !== '发出请求等待响应').map((s) => s.title).slice(0, 4).join('、') || '完成模型推理与状态核验');
  const rawResult = t.checkpoint?.compressed?.result
    || t.checkpoint?.compressed?.summary
    || t.checkpoint?.summary
    || t.output
    || t.error?.message
    || t.semanticStage
    || '已完成';
  return `
    <div class="task-conclusion">
      <div class="task-conclusion-row"><span class="task-conclusion-label">目标</span><span>${esc(goal)}</span></div>
      <div class="task-conclusion-row"><span class="task-conclusion-label">做了什么</span><div style="flex:1;min-width:0;" class="md-body">${renderMarkdown(doneText)}</div></div>
      <div class="task-conclusion-row"><span class="task-conclusion-label">结果</span><div style="flex:1;min-width:0;">${renderExpandableMd(rawResult, 180)}</div></div>
    </div>
  `;
}


// formatOwnerLabel, resolveRootTaskId imported from ./operators/task-tree.js

function getSubtasksForRoot(rootTaskId, pool = null) {
  const merged = new Map();
  for (const item of (Array.isArray(pool) ? pool : [])) merged.set(item.taskId, item);
  for (const item of (Array.isArray(state.allTasks) ? state.allTasks : [])) if (!merged.has(item.taskId)) merged.set(item.taskId, item);
  for (const item of (Array.isArray(state.tasks) ? state.tasks : [])) if (!merged.has(item.taskId)) merged.set(item.taskId, item);
  const all = Array.from(merged.values());
  return all.filter((item) => item.taskId !== rootTaskId && resolveRootTaskId(item, merged) === rootTaskId);
}

function renderSubtasksHtml(subtasks, rootTaskId = null) {
  if (!Array.isArray(subtasks) || subtasks.length === 0) return '';
  const subIds = new Set(subtasks.map((s) => s.taskId));
  const byParent = new Map();
  for (const s of subtasks) {
    const pid = (s.parentTaskId && subIds.has(s.parentTaskId)) ? s.parentTaskId : '__root__';
    const arr = byParent.get(pid) || [];
    arr.push(s);
    byParent.set(pid, arr);
  }
  const renderNode = (sub, seen = new Set()) => {
    if (seen.has(sub.taskId)) return '';
    const nextSeen = new Set(seen);
    nextSeen.add(sub.taskId);
    const owner = formatOwnerLabel(sub.currentOwner || sub.agentKey || '');
    const roleTag = sub.subagentRole || owner;
    const ckptTitleRaw = String(sub.checkpoint?.title || sub.checkpoint?.summary || '').replace(/\s+/g, ' ').trim();
    const ckptTitle50 = ckptTitleRaw.length > 50 ? `${ckptTitleRaw.slice(0, 49)}…` : ckptTitleRaw;
    const kids = byParent.get(sub.taskId) || [];
    const headContent = `
      <span style="display:inline-flex;align-items:center;gap:6px;flex:1;min-width:0;">
        <span class="board-role-pill">${esc(roleTag)}</span>
        <strong style="overflow:hidden;text-overflow:ellipsis;">${esc(sub.title)}</strong>
      </span>
      <span style="display:inline-flex;align-items:center;gap:6px;flex-shrink:0;">
        ${formatTaskTrackingBadge(sub)}
        <button type="button" class="subtle-btn" data-ckpt-task="${esc(sub.taskId)}">Checkpoint</button>
        <button type="button" class="subtle-btn" data-open-drawer-task="${esc(sub.taskId)}">详情</button>
      </span>
    `;
    const bodyMeta = ckptTitle50 ? `<div class="muted" style="font-size:11px;padding-left:22px;">${esc(ckptTitle50)}</div>` : '';
    if (kids.length > 0) {
      return `
        <li class="win-tree-item" data-subtask-id="${esc(sub.taskId)}">
          <div class="board-tree-child">
            <details class="win-tree-fold" open>
              <summary class="win-tree-summary">${headContent}</summary>
              ${bodyMeta}
              <ul class="win-tree-children">${kids.map((k) => renderNode(k, nextSeen)).join('')}</ul>
            </details>
          </div>
        </li>
      `;
    }
    return `
      <li class="win-tree-item" data-subtask-id="${esc(sub.taskId)}">
        <div class="board-tree-child">
          <div class="win-tree-leaf-row"><span class="win-tree-leaf-dot">·</span>${headContent}</div>
          ${bodyMeta}
        </div>
      </li>
    `;
  };
  const topSubs = byParent.get('__root__') || subtasks;
  return `
    <div class="task-subtasks">
      <details class="win-tree-fold" open>
        <summary class="win-tree-summary task-subtasks-head">派发子任务树（${subtasks.length}）</summary>
        <ul class="win-tree-children">${topSubs.map((s) => renderNode(s)).join('')}</ul>
      </details>
    </div>
  `;
}

// renderPlanChecklistHtml imported from ./components/win-tree.js

function renderTaskCardHtml(t, hasSpokenConclusion = false, opts = {}) {
  const expandLatestSummary = Boolean(opts.expandLatestSummary);
  const isRunning = ['created', 'queued', 'running'].includes(t.status);
  const isActivelyRunning = t.status === 'running';
  const borderClass = t.status === 'succeeded' ? 'succeeded' : (t.status === 'failed' || t.status === 'blocked') ? 'failed' : (isActivelyRunning ? 'active-run' : '');
  const retryHtml = t.retryCount > 0 ? `<div class="task-meta">已自动退避重试 ${t.retryCount} 次</div>` : '';
  const rawReason = t.error?.message
    || t.blockerDiagnosis?.diagnosis
    || t.checkpoint?.recoveryState?.lastError
    || (t.status === 'blocked' || t.status === 'failed' ? t.checkpoint?.summary : '');
  const normalizedReason = normalizeText(rawReason);
  const guidance = t.blockerDiagnosis?.guidance ? ` · ${t.blockerDiagnosis.guidance}` : '';
  const errHtml = (normalizedReason || t.status === 'blocked' || t.status === 'failed')
    ? `<div class="task-error">${esc(normalizedReason || '任务受阻，请点击「只读观测」查看详情')}${esc(guidance)}</div>`
    : '';
  const steps = Array.isArray(t.steps) ? t.steps : [];
  const checkpoints = Array.isArray(t.checkpoints) && t.checkpoints.length > 0
    ? t.checkpoints
    : (t.checkpoint && t.checkpoint.outcome !== 'rollback' ? [t.checkpoint] : []);
  const showLiveSteps = steps.length > 0 && (isRunning || t.status === 'waiting' || checkpoints.length === 0);
  const stepsHtml = showLiveSteps
    ? `<div class="task-steps">${steps.map((s) => renderStepItem(s)).join('')}</div>`
    : '';
  const hasCkpts = checkpoints.length > 0;
  const conclusionHtml = (!isRunning && t.status !== 'waiting' && !hasCkpts) ? renderTaskConclusion(t, checkpoints, steps) : '';
  const editedFilesHtml = (!isRunning && t.status !== 'waiting' && !hasCkpts) ? renderEditedFilesCard(checkpoints) : '';
  const ckptTreeHtml = (!isRunning && t.status !== 'waiting') ? renderCheckpointTree(t, expandLatestSummary) : '';
  const ownerMetaHtml = t.currentOwner
    ? `<div class="task-meta">当前负责人：${esc(formatOwnerLabel(t.currentOwner))}${t.ownerEpoch ? ` · 锁版本 #${t.ownerEpoch}` : ''}${t.progressNote ? ` · ${esc(t.progressNote.slice(0, 60))}` : ''}</div>`
    : '';
  const askOpts = Array.isArray(t.pendingAsk?.options) ? t.pendingAsk.options : [];
  const askOptsHtml = askOpts.length > 0
    ? `<div class="ask-options">${askOpts.map((o) => `<button type="button" class="subtle-btn ask-opt-chip" data-ask-task="${esc(t.taskId)}" data-ask-opt="${esc(o.label)}">${esc(o.label)}</button>`).join('')}</div>`
    : '';
  const approval = t.pendingApproval || null;
  const showApprovalCard = t.status === 'blocked' || (approval && approval.kind === 'permission');
  const approvalChainText = approval && Array.isArray(approval.escalationChain) && approval.escalationChain.length > 0
    ? approval.escalationChain.map((layer) => (layer === 'human' ? '人类审批' : formatOwnerLabel(layer))).join(' → ')
    : '';
  const approvalCardHtml = showApprovalCard
    ? `<div class="task-approval-card" data-approval-task="${esc(t.taskId)}">
        <div class="approval-head">
          <strong>${approval?.kind === 'permission' ? '权限受阻 · 待审批' : '任务受阻 · 待审批'}</strong>
          <span class="muted">发起人：${esc(formatOwnerLabel(approval?.originInitiator || t.creatorId || 'gp-mvp:ceo'))}</span>
        </div>
        <div class="approval-reason">${esc(approval?.reason || normalizedReason || t.waitingQuestion || '需要上级或人类审批后才能继续执行')}</div>
        ${approvalChainText ? `<div class="approval-chain">上报链路：${esc(approvalChainText)}</div>` : ''}
        <div class="approval-actions">
          <input type="text" class="approval-note-input" placeholder="审批说明或拒绝原因（可选）..." />
          <button type="button" class="send-btn" data-approve-task="${esc(t.taskId)}">批准并继续</button>
          <button type="button" class="subtle-btn danger-btn" data-reject-task="${esc(t.taskId)}">拒绝并关闭</button>
        </div>
      </div>`
    : '';
  const waitingHtml = t.status === 'waiting'
    ? `<div class="task-waiting">
        <div>需要补充信息：${esc(t.waitingQuestion || t.pendingAsk?.question || '请补充信息')}</div>
        ${approvalChainText ? `<div class="approval-chain">发起人：${esc(formatOwnerLabel(approval?.originInitiator || t.creatorId || 'gp-mvp:ceo'))} · 上报链路：${esc(approvalChainText)}</div>` : ''}
        ${askOptsHtml}
        <form class="waiting-form" data-waiting-task="${esc(t.taskId)}">
          <input type="text" placeholder="选择上方选项或直接输入回答继续执行..." required />
          <button type="submit" class="send-btn">提交</button>
          <button type="button" class="subtle-btn danger-btn" data-reject-task="${esc(t.taskId)}">拒绝并关闭</button>
        </form>
      </div>`
    : '';
  const canStop = ['created', 'queued', 'running', 'waiting'].includes(t.status);
  const canResume = ['stopped', 'blocked', 'failed'].includes(t.status);
  const stageDot = isRunning
    ? '<span class="pulse-dot"></span>'
    : (t.status === 'succeeded' ? '<span class="step-dot ok"></span>' : ((t.status === 'failed' || t.status === 'blocked') ? '<span class="step-dot fail"></span>' : ''));
  const stageTimer = isRunning ? `<span class="live-timer" data-started-at="${esc(t.createdAt)}">${formatElapsed(t.createdAt)}</span>` : '';
  const subtasksHtml = renderSubtasksHtml(getSubtasksForRoot(t.taskId, opts.taskPool), t.taskId);
  const planChecklistHtml = renderPlanChecklistHtml(t.planSteps);
  const isFocus = state.selectedTaskId === t.taskId ? ' selected-focus' : '';
  const isLiveTask = ['created', 'queued', 'running', 'waiting', 'blocked', 'ready_for_review'].includes(t.status);
  const canEnterDirect = isLiveTask && state.selectedTaskId !== t.taskId;
  return `
    <article class="task-card ${borderClass}${isFocus}" data-task-id="${esc(t.taskId)}">
      <div class="task-head" ${canEnterDirect ? `data-enter-task="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || state.agentKey || '')}" data-proj-id="${esc(t.projectId || state.projId || '')}" title="点击直接进入该任务"` : ''}>
        <span class="task-title">${esc(t.title)}</span>
        <span class="task-stage">${stageDot}<span>${esc(t.semanticStage || '处理中')}</span>${stageTimer}${canEnterDirect && isRunning ? '<span class="enter-hint">进入 ›</span>' : ''}</span>
      </div>
      ${ownerMetaHtml}
      ${retryHtml}
      ${planChecklistHtml}
      ${subtasksHtml}
      ${conclusionHtml}
      ${editedFilesHtml}
      ${stepsHtml}
      ${ckptTreeHtml}
      ${t.output && !isRunning && t.status !== 'waiting' && !hasSpokenConclusion && !conclusionHtml && !hasCkpts ? `<div class="task-output"><div class="md-body">${renderMarkdown(t.output)}</div></div>` : ''}
      ${!showApprovalCard ? errHtml : ''}
      ${approvalCardHtml}
      ${waitingHtml}
      <div class="task-actions">
        ${canEnterDirect ? `<button type="button" class="send-btn" data-enter-task="${esc(t.taskId)}" data-agent-key="${esc(t.agentKey || state.agentKey || '')}" data-proj-id="${esc(t.projectId || state.projId || '')}">${showApprovalCard || t.status === 'waiting' ? '进入审批 / 反馈 →' : '查看隐式执行 →'}</button>` : ''}
        <button type="button" class="subtle-btn" data-trace-task="${esc(t.taskId)}">只读观测</button>
        <button type="button" class="subtle-btn" data-ckpt-task="${esc(t.taskId)}">Checkpoint</button>
        ${t.status === 'ready_for_review' ? `<button type="button" class="send-btn" data-close-task="${esc(t.taskId)}">验收关闭</button>` : ''}
        ${canStop ? `<button type="button" class="subtle-btn" data-stop-task="${esc(t.taskId)}">停止任务</button>` : ''}
        ${canResume ? `<button type="button" class="subtle-btn" data-resume-task="${esc(t.taskId)}">继续执行</button><button type="button" class="subtle-btn" data-start-task="${esc(t.taskId)}">重新开始</button>` : ''}
        ${!isLiveTask ? `<button type="button" class="subtle-btn" data-archive-task="${esc(t.taskId)}">归档</button>` : ''}
        <button type="button" class="subtle-btn" data-remove-task="${esc(t.taskId)}">移除</button>
      </div>
    </article>
  `;
}

function renderTasks() {
  renderChat(findCurrentSelection().agent);
}

setInterval(() => {
  for (const el of document.querySelectorAll('.live-timer[data-started-at]')) {
    const ts = el.getAttribute('data-started-at');
    if (ts) el.textContent = formatElapsed(ts);
  }
}, 200);

// renderProjectOverview, renderTaskHistoryView, renderMemoryApprovalsView, renderGlobalDashboardView are imported from ./views/*

function renderView() {
  const { ws, proj, agent } = findCurrentSelection();
  if (proj && !state.projId) state.projId = proj.id;
  if (agent && !state.agentKey) state.agentKey = agent.key;

  const cwd = ws ? ws.cwd : (proj?.cwd || '');

  if (state.viewMode === 'global-dashboard') {
    headerTitleEl.textContent = '全局 Dashboard · 全项目运行总览';
    livenessBadgeEl.textContent = '跨项目聚合视图';
    headerCwdEl.textContent = '独立于 CEO 自身任务与项目 Board';
    toggleRuntimeBtn.classList.add('hidden');
    for (const b of document.querySelectorAll('.tool-tab')) b.classList.add('hidden');
    debugBarEl.classList.add('hidden');
    debugPaneEl?.classList.add('hidden');
    agentSessionEl.classList.add('hidden');
    agentTabPanelEl?.classList.add('hidden');
    projectOverviewEl.classList.remove('hidden');
    if (taskPillBarEl) taskPillBarEl.innerHTML = '';
    void renderGlobalDashboardView(projectOverviewEl, renderTaskCardHtml);
    return;
  }

  if (state.viewMode === 'memory-approvals') {
    headerTitleEl.textContent = state.memoryApprovalProjId ? `${proj?.name || state.memoryApprovalProjId} / 记忆审批` : '全局 / 记忆审批中心';
    livenessBadgeEl.textContent = '独立记忆审批入口';
    headerCwdEl.textContent = cwd ? `路径：${cwd}` : '';
    toggleRuntimeBtn.classList.add('hidden');
    for (const b of document.querySelectorAll('.tool-tab')) b.classList.add('hidden');
    debugBarEl.classList.add('hidden');
    debugPaneEl?.classList.add('hidden');
    agentSessionEl.classList.add('hidden');
    agentTabPanelEl?.classList.add('hidden');
    projectOverviewEl.classList.remove('hidden');
    renderTaskPills();
    void renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId);
    return;
  }

  if (state.viewMode === 'history') {
    const isCeo = state.historyScope?.kind === 'ceo';
    headerTitleEl.textContent = isCeo ? '全局 / CEO / 任务历史（总控汇报）' : `${ws ? ws.name + ' / ' : ''}${proj?.name || ''} / 任务历史`;
    livenessBadgeEl.textContent = isCeo ? '总控正式历史入口' : '项目已完成任务历史';
    headerCwdEl.textContent = cwd ? `路径：${cwd}` : '';
    toggleRuntimeBtn.classList.add('hidden');
    for (const b of document.querySelectorAll('.tool-tab')) b.classList.add('hidden');
    debugBarEl.classList.add('hidden');
    debugPaneEl?.classList.add('hidden');
    agentSessionEl.classList.add('hidden');
    agentTabPanelEl?.classList.add('hidden');
    projectOverviewEl.classList.remove('hidden');
    renderTaskPills();
    void renderTaskHistoryView(projectOverviewEl, state.historyScope);
    return;
  }

  if (state.viewMode === 'project' && proj) {
    headerTitleEl.textContent = `${ws ? ws.name + ' / ' : '全局 / '}${proj.name}`;
    const busyCount = proj.agents.filter((a) => a.runtimeStatus === 'busy').length;
    const idleCount = proj.agents.filter((a) => (a.runtimeStatus || (a.live ? 'idle' : 'offline')) === 'idle').length;
    livenessBadgeEl.textContent = `忙碌 ${busyCount} · 空闲 ${idleCount}`;
    headerCwdEl.textContent = cwd ? `路径：${cwd}` : '';
    toggleRuntimeBtn.classList.remove('hidden');
    toggleRuntimeBtn.textContent = '进入默认 Agent 会话';
    for (const b of document.querySelectorAll('.tool-tab')) {
      const p = b.dataset.panel;
      b.classList.toggle('hidden', p !== 'session' && p !== 'tickets' && p !== 'board');
      if (p === 'session') b.textContent = '项目总览';
      if (p === 'tickets') b.textContent = `Tickets（${proj.tickets?.length ?? 0}）`;
      if (p === 'board') b.textContent = `待办事项（${proj.todos?.length ?? 0}）`;
    }
    debugBarEl.classList.add('hidden');
    agentSessionEl.classList.add('hidden');
    if (MAIN_TAB_PANELS.has(state.activePanel)) {
      projectOverviewEl.classList.add('hidden');
      agentTabPanelEl?.classList.remove('hidden');
    } else {
      agentTabPanelEl?.classList.add('hidden');
      projectOverviewEl.classList.remove('hidden');
      void renderProjectOverview(projectOverviewEl, proj);
    }
    return;
  }

  projectOverviewEl.classList.add('hidden');
  if (MAIN_TAB_PANELS.has(state.activePanel)) {
    agentSessionEl.classList.add('hidden');
    agentTabPanelEl?.classList.remove('hidden');
  } else {
    agentTabPanelEl?.classList.add('hidden');
    agentSessionEl.classList.remove('hidden');
  }
  toggleRuntimeBtn.classList.remove('hidden');
  headerCwdEl.textContent = cwd ? `挂接路径：${cwd}` : '';

  for (const b of document.querySelectorAll('.tool-tab')) {
    const p = b.dataset.panel;
    b.classList.remove('hidden');
    if (p === 'session') b.textContent = 'Session';
    if (p === 'board') b.textContent = 'Board';
    if (p === 'tickets') b.textContent = 'Ticket';
  }

  if (agent) {
    headerTitleEl.textContent = `${ws ? ws.name + ' / ' : '全局 / '}${proj?.name || ''} / ${agent.name}`;
    const ownLiveCount = state.tasks.filter((t) =>
      ['running', 'queued'].includes(t.status) && (t.agentKey === agent.key || t.currentOwner === agent.key),
    ).length;
    const baseRtSt = agent.runtimeStatus || (agent.live ? 'idle' : 'offline');
    const rtSt = baseRtSt === 'offline' ? 'offline' : (ownLiveCount > 0 ? 'busy' : baseRtSt);
    const rtText = rtSt === 'busy'
      ? (ownLiveCount > 0 ? `忙碌 (${ownLiveCount})` : '忙碌 (BUSY)')
      : (rtSt === 'idle' ? '空闲 (IDLE)' : '离线 (OFFLINE)');
    livenessBadgeEl.textContent = `Runtime：${rtText} · 巡检：${agent.patrol?.intervalMinutes ?? 20} 分钟`;
    toggleRuntimeBtn.textContent = rtSt === 'offline' ? '启动 Runtime' : '停止 Runtime';
    chatInput.placeholder = rtSt !== 'offline'
      ? `向 ${agent.name} 发送指令（简单问题直接回答，复杂任务优先匹配近期会话或新建执行）...`
      : `向 ${agent.name} 发送指令并拉起 Runtime...`;
  }
  debugBarEl.classList.toggle('hidden', !state.debug);
  debugPaneEl?.classList.toggle('hidden', !state.debug || state.viewMode !== 'agent');
  const ownTasks = agent
    ? state.tasks.filter((t) => t.agentKey === agent.key || t.currentOwner === agent.key)
    : state.tasks;
  const focusTask = state.debugLocked
    ? (state.selectedTaskId ? state.tasks.find((t) => t.taskId === state.selectedTaskId) : null)
    : ((state.selectedTaskId ? state.tasks.find((t) => t.taskId === state.selectedTaskId) : null)
      || ownTasks.find((t) => ['running', 'queued', 'waiting'].includes(t.status))
      || ownTasks[0]);
  const latestTaskId = focusTask?.taskId || null;
  debugSummaryEl.textContent = state.debugLocked
    ? `Debug · 已锁定${state.selectedUserSeq !== null ? `请求 #${state.selectedUserSeq}` : (latestTaskId ? `任务 ${latestTaskId}` : '当前轮次')}`
    : (latestTaskId
      ? `Debug · 当前焦点任务 ${latestTaskId} 上下文分层就绪`
      : `Debug · ${agent?.name || '当前会话'} 上下文分层就绪`);
  renderChat(agent);
  renderTaskPills();
  const hasRunning = state.tasks.some((t) => t.status === 'running');
  document.getElementById('steer-btn')?.classList.toggle('hidden', !hasRunning);
  if (state.debug && state.viewMode === 'agent' && agent) {
    void renderDebugPane(debugPaneEl, agent, latestTaskId);
  }
}

function renderTaskPills() {
  if (!taskPillBarEl) return;
  const { agent } = findCurrentSelection();
  const isImplicitView = Boolean(agent && (agent.role === 'implicit' || agent.key.endsWith(':implicit')));
  const isLiveStatus = (s) => ['created', 'queued', 'running', 'waiting', 'blocked'].includes(s);
  let scopedTasks = state.tasks;
  if (state.viewMode === 'agent' && isImplicitView && state.selectedTaskId) {
    scopedTasks = state.tasks.filter(
      (t) => t.taskId === state.selectedTaskId || t.parentTaskId === state.selectedTaskId,
    );
  }
  const liveAgents = scopedTasks.filter((t) => isLiveStatus(t.status)).slice(0, 6);
  if (liveAgents.length === 0) {
    taskPillBarEl.innerHTML = '';
    return;
  }
  const pillsHtml = liveAgents.map((t) => {
    const isRunningNow = t.status === 'running';
    const dot = isRunningNow
      ? '<span class="pulse-dot"></span>'
      : (t.status === 'blocked' ? '<span class="step-dot fail"></span>' : '<span class="step-dot"></span>');
    const timer = isRunningNow ? `<span class="live-timer" data-started-at="${esc(t.createdAt)}">${formatElapsed(t.createdAt)}</span>` : '';
    const ownerLabel = formatOwnerLabel(t.currentOwner || t.agentKey);
    const roleTag = t.subagentRole ? `[${t.subagentRole}] ` : `[${ownerLabel}] `;
    const shortTitle = t.title.length > 14 ? `${t.title.slice(0, 14)}…` : t.title;
    return `<button type="button" class="task-pill ${esc(t.status)}" data-pill-task="${esc(t.taskId)}">${dot}<span>${esc(roleTag)}${esc(shortTitle)}</span><span class="muted">${esc(t.semanticStage || t.status)}</span>${timer}</button>`;
  }).join('');
  const openTask = state.openPillTaskId ? scopedTasks.find((t) => t.taskId === state.openPillTaskId) : null;
  const prevPopover = taskPillBarEl.querySelector('.task-pill-popover');
  const isSameOpen = Boolean(openTask && prevPopover && prevPopover.getAttribute('data-popover-task') === openTask.taskId);
  const prevScrollTop = prevPopover ? prevPopover.scrollTop : 0;
  if (!isSameOpen) state.pillStickToBottom = true;
  const popoverHtml = openTask
    ? `<div class="task-pill-popover" data-popover-task="${esc(openTask.taskId)}">
        ${renderTaskCardHtml(openTask, false)}
        <button type="button" class="send-btn" data-open-drawer-task="${esc(openTask.taskId)}">查看执行详情与会话 ›</button>
      </div>`
    : '';
  const pillFocus = captureWaitingInputFocus(taskPillBarEl);
  taskPillBarEl.innerHTML = pillsHtml + popoverHtml;
  restoreWaitingInputFocus(taskPillBarEl, pillFocus);
  const newPopover = taskPillBarEl.querySelector('.task-pill-popover');
  if (newPopover) {
    if ((isSameOpen && !state.pillStickToBottom) || pillFocus) {
      newPopover.scrollTop = prevScrollTop;
    } else {
      newPopover.scrollTop = newPopover.scrollHeight;
    }
    newPopover.addEventListener('scroll', () => {
      state.pillStickToBottom = (newPopover.scrollHeight - newPopover.scrollTop - newPopover.clientHeight) < 40;
    });
  }
}

// renderRegistryTree and renderDebugPane are imported from ./views/debug-pane.js

function parseTraceSemantic(entry) {
  const d = entry?.data || {};
  if (d.semantic && d.semantic.title) {
    return {
      title: d.semantic.title,
      action: d.semantic.action || '',
      summary: d.semantic.summary || (typeof d.output === 'string' && d.ok === false ? d.output : undefined),
    };
  }
  if (entry.kind === 'model.request') return { title: '发出模型请求', action: `调用模型 ${d.model || '默认'}（上下文 ${d.messageCount ?? 0} 条消息）` };
  if (entry.kind === 'model.delta') return { title: '接收模型流式输出', action: `增量片段 ${d.bytes ?? 0} 字节` };
  if (entry.kind === 'tool.ask_user') return { title: '向用户发起确认询问', action: d.question || '等待补充信息' };
  if (entry.kind === 'tool.turn_end') return { title: d.shouldRollback ? '记录失败探索并回退重算' : '汇总本轮结论并收口检查点', action: d.outcome ? `结果状态：${d.outcome}` : '提交检查点' };
  if (entry.kind === 'turn.detail') return { title: '保存本轮完整可展开详情', action: d.result || d.purpose || '写入轮次详情记录' };
  if (d.name) {
    const argsStr = d.arguments ? JSON.stringify(d.arguments) : '';
    return {
      title: `${d.ok === false ? '调用失败：' : '调用工具：'}${d.name}`,
      action: argsStr || String(d.name),
      summary: typeof d.output === 'string' ? d.output.slice(0, 160) : undefined,
    };
  }
  return { title: '运行记录', action: JSON.stringify(d) };
}

async function openPanel(kind, taskId) {
  state.activePanel = kind;
  if (taskId) state.selectedTaskId = taskId;
  const isMainTab = MAIN_TAB_PANELS.has(kind);
  const targetTitleEl = isMainTab && tabPanelTitleEl ? tabPanelTitleEl : panelTitleEl;
  const targetContentEl = isMainTab && tabPanelContentEl ? tabPanelContentEl : panelContentEl;
  if (isMainTab && agentTabPanelEl) {
    sidePanelEl.classList.add('hidden');
    agentSessionEl.classList.add('hidden');
    projectOverviewEl.classList.add('hidden');
    agentTabPanelEl.classList.remove('hidden');
    if (state.debugOpen && state.viewMode === 'agent') debugPaneEl?.classList.remove('hidden');
    for (const b of document.querySelectorAll('.tool-tab')) b.classList.toggle('active', b.dataset.panel === kind);
  } else {
    sidePanelEl.classList.remove('hidden');
    debugPaneEl?.classList.add('hidden');
  }
  const { agent } = findCurrentSelection();
  const targetTaskId = state.selectedTaskId || state.tasks[0]?.taskId;

  if (kind === 'trace') {
    panelTitleEl.textContent = '只读观测';
    if (!targetTaskId) { panelContentEl.innerHTML = '<div class="msg system">暂无任务轨迹</div>'; return; }
    const res = await fetch(`/api/tasks/${encodeURIComponent(targetTaskId)}/trace`).then((r) => r.json());
    const entries = Array.isArray(res.entries) ? res.entries : [];
    panelContentEl.innerHTML = entries.length === 0
      ? '<div class="msg system">暂无步骤轨迹</div>'
      : entries.map((e) => {
          const sem = parseTraceSemantic(e);
          return `<div class="trace-item">
            <div><strong>#${e.seq} ${esc(sem.title)}</strong> · ${esc(sem.action)}</div>
            ${sem.summary ? `<div class="msg system">${esc(sem.summary)}</div>` : ''}
            <details><summary>技术详情</summary><pre>${esc(JSON.stringify(e.data))}</pre></details>
          </div>`;
        }).join('');
    panelContentEl.scrollTop = panelContentEl.scrollHeight;
    return;
  }

  if (kind === 'context') {
    panelTitleEl.textContent = '上下文管理 · 请求与分层解析';
    if (!agent) { panelContentEl.innerHTML = '<div class="msg system">当前未选中 Agent</div>'; return; }
    const q = targetTaskId ? `?taskId=${encodeURIComponent(targetTaskId)}` : '';
    const res = await fetch(`/api/agents/${encodeURIComponent(agent.key)}/debug-context${q}`).then((r) => r.json());
    const taskLayers = Array.isArray(res.taskLayers) ? res.taskLayers : [];
    const requests = Array.isArray(res.requests) ? res.requests : [];
    if (taskLayers.length === 0 && requests.length === 0) {
      panelContentEl.innerHTML = '<div class="msg system">当前会话暂无请求或任务上下文</div>';
      return;
    }
    const collapseBar = `<div style="display:flex;justify-content:flex-end;"><button type="button" class="subtle-btn" id="collapse-all-ctx-btn">全部折叠</button></div>`;
    const taskLayersHtml = taskLayers.map((l) => `
      <div class="ctx-layer">
        <div class="ctx-head">
          <strong>#${l.order} ${esc(l.layer)}</strong>
          <span class="task-meta">${esc(l.role)} · ${l.bytes} B</span>
        </div>
        <div class="task-meta">${esc(l.summary)}</div>
        <details><summary>展开下一层内容</summary><pre>${esc(l.content)}</pre></details>
      </div>
    `).join('');
    const reqsHtml = requests.slice().reverse().map((r, idx) => {
      const d = r.data || {};
      const rLayers = Array.isArray(d.layers) ? d.layers : [];
      return `
        <details class="ctx-req-node">
          <summary>#${requests.length - idx} [${esc(d.phase || 'call')}] ${esc(d.model || '')} · ${rLayers.length} 层</summary>
          <div class="ctx-req-body">
            ${rLayers.map((l) => `
              <details class="sub-card">
                <summary>#${l.order} ${esc(l.layer)}（${esc(l.role)}）</summary>
                <pre>${esc(l.content)}</pre>
              </details>
            `).join('')}
            <details class="sub-card">
              <summary>模型响应结果</summary>
              <pre>${esc(d.response || '')}</pre>
            </details>
          </div>
        </details>
      `;
    }).join('');
    panelContentEl.innerHTML = collapseBar + taskLayersHtml + reqsHtml;
    document.getElementById('collapse-all-ctx-btn')?.addEventListener('click', () => {
      for (const d of panelContentEl.querySelectorAll('details')) d.open = false;
    });
    return;
  }

  if (kind === 'checkpoints') {
    panelTitleEl.textContent = 'Checkpoint 与失败记忆（三层管理）';
    const task = targetTaskId ? state.tasks.find((t) => t.taskId === targetTaskId) : null;
    const searchBarHtml = `
      <form class="ckpt-search-bar" id="panel-ckpt-search-form" style="display:flex;flex-wrap:wrap;gap:6px;margin-bottom:10px;">
        <input type="search" name="q" placeholder="搜索 Checkpoint 关键词..." class="approval-note-input" style="flex:1;min-width:140px;" />
        <input type="date" name="before" title="筛选某天之前" class="approval-note-input" style="width:130px;" />
        <select name="sort" class="approval-note-input" style="width:92px;">
          <option value="desc">最新优先</option>
          <option value="asc">最早优先</option>
        </select>
        <button type="submit" class="send-btn">搜索</button>
      </form>
      <div id="panel-ckpt-list"></div>
    `;
    panelContentEl.innerHTML = searchBarHtml;
    const listEl = document.getElementById('panel-ckpt-list');
    const renderItems = (items, fails = []) => {
      if (!listEl) return;
      const failHtml = fails.map((f) => `<div class="sub-card"><strong>失败尝试记忆（${esc(f.reason)}）</strong><span>${esc(f.summary)}</span></div>`).join('');
      const nodes = items.map((c, idx) => renderCheckpoint3LayerItem(c.taskId || targetTaskId || '', c, { openLevel2: idx === 0 })).join('');
      listEl.innerHTML = (failHtml + nodes) || '<div class="msg system">暂无匹配 Checkpoint</div>';
    };
    if (task) {
      const ckpts = (task.checkpoints && task.checkpoints.length > 0 ? task.checkpoints : (task.checkpoint ? [task.checkpoint] : []))
        .map((c) => ({ ...c, taskId: task.taskId }));
      renderItems([...ckpts].reverse(), task.failedAttempts || []);
    } else {
      const qs = new URLSearchParams({ sort: 'desc' });
      if (agent?.key) qs.set('agentKey', agent.key);
      const res = await fetch(`/api/checkpoints/search?${qs.toString()}`).then((r) => r.json()).catch(() => ({ checkpoints: [] }));
      renderItems(Array.isArray(res.checkpoints) ? res.checkpoints : []);
    }
    const formEl = document.getElementById('panel-ckpt-search-form');
    formEl?.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const fd = new FormData(formEl);
      const qs = new URLSearchParams();
      if (agent?.key) qs.set('agentKey', agent.key);
      const q = String(fd.get('q') || '').trim();
      const before = String(fd.get('before') || '').trim();
      const sort = String(fd.get('sort') || 'desc');
      if (q) qs.set('q', q);
      if (before) qs.set('before', before);
      qs.set('sort', sort);
      const res = await fetch(`/api/checkpoints/search?${qs.toString()}`).then((r) => r.json()).catch(() => ({ checkpoints: [] }));
      renderItems(Array.isArray(res.checkpoints) ? res.checkpoints : []);
    });
    return;
  }

  if (!agent) return;
  const agentState = await fetch(`/api/agents/${encodeURIComponent(agent.key)}/state`).then((r) => r.json());
  const sessionHeader = `<div class="sub-card"><strong>Session 单位</strong><span>${esc(agentState.sessionId || agent.key)}</span></div>`;
  if (kind === 'board') {
    renderBoardView({ targetTitleEl, targetContentEl, agent, agentState, sessionHeader, openPanel });
  } else if (kind === 'tickets') {
    targetTitleEl.textContent = `Ticket · ${agent.name}`;
    targetContentEl.innerHTML = [
      sessionHeader,
      `<form class="waiting-form" id="panel-ticket-form"><input type="text" placeholder="新增 Ticket..." required /><button type="submit" class="send-btn">建单</button></form>`,
      ...((agentState.tickets || []).map((t) => `<div class="sub-card">${esc(t)}</div>`)),
    ].join('');
    document.getElementById('panel-ticket-form')?.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const input = ev.target.querySelector('input');
      const ticket = input.value.trim();
      if (!ticket) return;
      await fetch(`/api/agents/${encodeURIComponent(agent.key)}/tickets`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ ticket }) });
      await openPanel('tickets');
    });
  } else if (kind === 'inbox') {
    targetTitleEl.textContent = `收件箱与通讯投递 · ${agent.name}`;
    const allAgents = [
      ...state.globalProjects.flatMap((p) => p.agents.map((a) => ({ label: `全局 / ${p.name} / ${a.name}`, key: a.key }))),
      ...state.workspaces.flatMap((w) => w.projects.flatMap((p) => p.agents.map((a) => ({ label: `${w.name} / ${p.name} / ${a.name}`, key: a.key })))),
    ].filter((a) => a.key !== agent.key);
    const items = agentState.inbox || [];
    targetContentEl.innerHTML = [
      sessionHeader,
      `<form class="sub-card" id="panel-comm-form">
        <strong>向其他 Agent 投递消息</strong>
        <select id="comm-target" style="background:var(--surface);color:var(--text);border:none;border-radius:6px;padding:6px;">${allAgents.map((a) => `<option value="${esc(a.key)}">${esc(a.label)}</option>`).join('')}</select>
        <input id="comm-body" type="text" placeholder="输入消息内容..." style="background:var(--surface);color:var(--text);border:none;border-radius:6px;padding:6px;" required />
        <button type="submit" class="send-btn">投递</button>
        <div id="comm-feedback" class="task-meta"></div>
      </form>`,
      ...(items.filter((m) => m.kind !== 'memory.pending_approval').length === 0
        ? ['<div class="msg system">收件箱为空</div>']
        : items.filter((m) => m.kind !== 'memory.pending_approval').map((m) => `<div class="sub-card"><strong>${esc(m.data?.subject || (m.kind === 'patrol.tick' ? '周期巡检回执' : '消息'))}</strong><span>${esc(m.data?.body || m.data?.prompt || '')}</span></div>`)),
    ].join('');
    document.getElementById('panel-comm-form')?.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const toAgentKey = document.getElementById('comm-target')?.value;
      const body = document.getElementById('comm-body')?.value?.trim();
      const fb = document.getElementById('comm-feedback');
      if (!toAgentKey || !body) return;
      const res = await fetch(`/api/agents/${encodeURIComponent(agent.key)}/comm`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ toAgentKey, subject: '控制台投递', body }),
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        if (fb) fb.textContent = `权限拒绝：${data.error || res.status}`;
        return;
      }
      await openPanel('inbox');
    });
  } else if (kind === 'patrol') {
    targetTitleEl.textContent = `巡检配置 · ${agent.name}`;
    const p = agentState.agent?.patrol || {};
    targetContentEl.innerHTML = `${sessionHeader}<div class="sub-card"><strong>定时器：每 ${p.intervalMinutes ?? 20} 分钟</strong><span>${esc(p.prompt || '')}</span></div>`;
  } else if (kind === 'comm') {
    panelTitleEl.textContent = '通讯与权限边界';
    const paths = agentState.allowedPaths || [];
    const scopeDesc = agent.role === 'ceo' ? 'CEO 全项目权限（新路径申请一次后持久化）' : `默认限制在当前 cwd（${agentState.project?.cwd || ''}），可追加授权路径`;
    panelContentEl.innerHTML = [
      sessionHeader,
      `<div class="sub-card"><strong>报告渠道</strong><span>${esc(agent.reportChannel)}</span></div>`,
      `<div class="sub-card"><strong>允许工具</strong><span>${esc((agent.allowedTools || []).join(' · '))}</span></div>`,
      `<div class="sub-card"><strong>沙箱路径策略</strong><span>${esc(scopeDesc)}</span></div>`,
      `<form class="waiting-form" id="panel-path-form"><input type="text" placeholder="+ 添加授权路径（如 /Volumes/...）" required /><button type="submit" class="send-btn">+ 路径</button></form>`,
      ...paths.map((p) => `<div class="sub-card"><span>${esc(p)}</span></div>`),
    ].join('');
    document.getElementById('panel-path-form')?.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const input = ev.target.querySelector('input');
      const pathVal = input.value.trim();
      if (!pathVal) return;
      await fetch(`/api/agents/${encodeURIComponent(agent.key)}/paths`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ path: pathVal }),
      });
      await openPanel('comm');
    });
  }
}

function closePanel() {
  state.activePanel = null;
  sidePanelEl.classList.add('hidden');
  agentTabPanelEl?.classList.add('hidden');
  if (state.viewMode === 'agent') {
    agentSessionEl.classList.remove('hidden');
    if (state.debugOpen) debugPaneEl?.classList.remove('hidden');
  } else if (state.viewMode === 'project') {
    projectOverviewEl.classList.remove('hidden');
  }
  for (const b of document.querySelectorAll('.tool-tab')) b.classList.toggle('active', b.dataset.panel === 'session');
}

let refreshInFlight = false;
let refreshQueued = false;

async function refreshAll() {
  if (refreshInFlight) {
    refreshQueued = true;
    return;
  }
  refreshInFlight = true;
  try {
    const wsRes = await fetch('/api/workspaces').then((r) => r.json());
    state.globalProjects = Array.isArray(wsRes.globalProjects) ? wsRes.globalProjects : [];
    state.workspaces = Array.isArray(wsRes.workspaces) ? wsRes.workspaces : [];
    const { proj, agent } = findCurrentSelection();
    if (proj && !state.projId) state.projId = proj.id;
    if (agent && !state.agentKey) state.agentKey = agent.key;

    const historyUrl = state.agentKey ? `/api/chat/history?agentKey=${encodeURIComponent(state.agentKey)}` : '/api/chat/history';
    const [historyRes, liveRes, allTasksRes] = await Promise.all([
      fetch(historyUrl).then((r) => r.json()),
      fetch('/api/liveness').then((r) => r.json()),
      fetch('/api/tasks').then((r) => r.json()).catch(() => ({ tasks: [] })),
    ]);
    state.messages = Array.isArray(historyRes.messages) ? historyRes.messages : [];
    state.tasks = Array.isArray(historyRes.tasks) ? historyRes.tasks : [];
    state.allTasks = Array.isArray(allTasksRes?.tasks) ? allTasksRes.tasks : (Array.isArray(allTasksRes) ? allTasksRes : []);
    state.sandboxMode = liveRes.sandboxMode || 'turbo';
    if (turboModeBtn) {
      const isTurbo = state.sandboxMode === 'turbo' || state.sandboxMode === 'unrestricted';
      turboModeBtn.classList.toggle('active', isTurbo);
      turboModeBtn.textContent = isTurbo ? '🛡️ Turbo' : '🔒 审批模式';
      turboModeBtn.title = isTurbo
        ? 'Turbo 模式（默认）：除批量删除与危险命令外全部默认允许；点击切换为标准审批模式'
        : '标准审批模式：工作区外路径需授权；点击切换回 Turbo 模式';
    }
    livenessBadgeEl.textContent = `忙碌 ${liveRes.activeCount ?? 0} · 并发上限 ${liveRes.maxConcurrent ?? 32}`;
    renderSidebar();
    renderView();
    if (state.activePanel && (!sidePanelEl.classList.contains('hidden') || (agentTabPanelEl && !agentTabPanelEl.classList.contains('hidden')))) {
      await openPanel(state.activePanel, state.selectedTaskId);
    }
  } finally {
    refreshInFlight = false;
    if (refreshQueued) {
      refreshQueued = false;
      void refreshAll();
    }
  }
}

document.getElementById('toggle-sidebar-btn').addEventListener('click', () => sidebarEl.classList.toggle('open'));
document.getElementById('close-panel-btn').addEventListener('click', closePanel);
document.getElementById('back-to-session-tab-btn')?.addEventListener('click', closePanel);
document.getElementById('open-context-btn').addEventListener('click', () => void openPanel('context'));
document.getElementById('corner-ckpt-btn').addEventListener('click', () => void openPanel('checkpoints'));
document.getElementById('corner-trace-btn').addEventListener('click', () => void openPanel('trace'));
document.getElementById('corner-comm-btn').addEventListener('click', () => void openPanel('comm'));
turboModeBtn?.addEventListener('click', async () => {
  const nextMode = (state.sandboxMode === 'turbo' || state.sandboxMode === 'unrestricted') ? 'workspace-write' : 'turbo';
  await fetch('/api/runtime/mode', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ mode: nextMode }),
  }).catch(() => undefined);
  await refreshAll();
});
debugToggleBtn.addEventListener('click', () => {
  state.debug = !state.debug;
  debugToggleBtn.textContent = `Debug：${state.debug ? '开' : '关'}`;
  renderView();
});

document.getElementById('add-global-proj-btn')?.addEventListener('click', async () => {
  await fetch('/api/workspaces/global/projects', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ name: `全局项目 ${state.globalProjects.length + 1}` }) });
  await refreshAll();
});

document.getElementById('cancel-rerun-btn')?.addEventListener('click', () => {
  state.rerunFromSeq = null;
  document.getElementById('rerun-banner')?.classList.add('hidden');
});

document.getElementById('add-ws-btn').addEventListener('click', async () => {
  const idx = state.workspaces.length + 1;
  const res = await fetch('/api/workspaces', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ name: `workspace-${idx}`, cwd: `/tmp/workspace-${idx}` }) });
  const data = await res.json().catch(() => null);
  for (const p of (data?.workspace?.projects || [])) state.expandedProjIds.add(p.id);
  await refreshAll();
});

toggleRuntimeBtn.addEventListener('click', async () => {
  const { proj, agent } = findCurrentSelection();
  if (state.viewMode === 'project' && proj) {
    state.viewMode = 'agent';
    state.agentKey = proj.agents[0]?.key || null;
    closePanel();
    await refreshAll();
    return;
  }
  if (!agent) return;
  await fetch(`/api/agents/${encodeURIComponent(agent.key)}/runtime`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ action: agent.live ? 'sleep' : 'activate' }),
  });
  await refreshAll();
});

for (const b of document.querySelectorAll('.tool-tab')) {
  b.addEventListener('click', () => {
    for (const x of document.querySelectorAll('.tool-tab')) x.classList.toggle('active', x === b);
    if (b.dataset.panel === 'session') closePanel();
    else void openPanel(b.dataset.panel);
  });
}

function autoGrowChatInput() {
  if (!chatInput) return;
  chatInput.style.height = 'auto';
  const lineHeight = parseFloat(getComputedStyle(chatInput).lineHeight) || 20;
  const maxHeight = Math.round(lineHeight * 10 + 8);
  const nextHeight = Math.min(chatInput.scrollHeight, maxHeight);
  chatInput.style.height = `${nextHeight}px`;
  chatInput.style.overflowY = chatInput.scrollHeight > maxHeight ? 'auto' : 'hidden';
}

chatInput?.addEventListener('input', autoGrowChatInput);

document.getElementById('steer-btn')?.addEventListener('click', async () => {
  const input = chatInput.value.trim();
  if (!input) return;
  chatInput.value = '';
  autoGrowChatInput();
  const { agent } = findCurrentSelection();
  await fetch('/api/chat', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ input, mode: 'steer', ...(agent ? { agentKey: agent.key } : {}) }),
  });
  await refreshAll();
});

const imageFileInput = document.getElementById('image-file-input');
const attachImageBtn = document.getElementById('attach-image-btn');
const composerAttachmentsEl = document.getElementById('composer-attachments');
let pendingImages = [];

function renderPendingImages() {
  if (!composerAttachmentsEl) return;
  if (pendingImages.length === 0) {
    composerAttachmentsEl.classList.add('hidden');
    composerAttachmentsEl.innerHTML = '';
    return;
  }
  composerAttachmentsEl.classList.remove('hidden');
  composerAttachmentsEl.innerHTML = pendingImages.map((img) => `
    <div class="attachment-chip" title="${esc(img.name || 'image')}">
      <img src="${esc(img.dataUrl)}" alt="${esc(img.name || 'image')}" />
      <span class="attachment-name">${esc(img.name || 'image')}</span>
      <button type="button" class="attachment-remove" data-remove-attachment="${esc(img.id)}" aria-label="移除图片">×</button>
    </div>
  `).join('');
}

async function addImageFiles(fileList) {
  const files = Array.from(fileList || []).filter((f) => f && String(f.type || '').startsWith('image/'));
  for (const file of files) {
    if (pendingImages.length >= 8) break;
    if (file.size > 10 * 1024 * 1024) continue;
    const dataUrl = await new Promise((resolve) => {
      const reader = new FileReader();
      reader.onload = () => resolve(typeof reader.result === 'string' ? reader.result : '');
      reader.onerror = () => resolve('');
      reader.readAsDataURL(file);
    });
    if (!dataUrl || !dataUrl.startsWith('data:image/')) continue;
    pendingImages.push({
      id: `img-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
      name: file.name || `pasted-${pendingImages.length + 1}.png`,
      mimeType: file.type || 'image/png',
      dataUrl,
      sizeBytes: file.size,
    });
  }
  renderPendingImages();
}

attachImageBtn?.addEventListener('click', () => {
  imageFileInput?.click();
});
imageFileInput?.addEventListener('change', async (e) => {
  const target = e.target;
  if (target?.files?.length) {
    await addImageFiles(target.files);
    target.value = '';
  }
});
composerAttachmentsEl?.addEventListener('click', (e) => {
  const btn = e.target.closest('button[data-remove-attachment]');
  if (!btn) return;
  const id = btn.getAttribute('data-remove-attachment');
  pendingImages = pendingImages.filter((img) => img.id !== id);
  renderPendingImages();
});
chatInput?.addEventListener('paste', async (e) => {
  const items = Array.from(e.clipboardData?.items || []);
  const imgFiles = items.filter((it) => it.type?.startsWith('image/')).map((it) => it.getAsFile()).filter(Boolean);
  if (imgFiles.length > 0) {
    e.preventDefault();
    await addImageFiles(imgFiles);
  }
});
chatForm?.addEventListener('dragover', (e) => {
  e.preventDefault();
});
chatForm?.addEventListener('drop', async (e) => {
  const files = e.dataTransfer?.files;
  if (files && files.length > 0) {
    e.preventDefault();
    await addImageFiles(files);
  }
});

chatForm.addEventListener('submit', async (e) => {
  e.preventDefault();
  const input = chatInput.value.trim();
  const imagesToSend = pendingImages.slice();
  if (!input && imagesToSend.length === 0) return;
  chatInput.value = '';
  pendingImages = [];
  renderPendingImages();
  autoGrowChatInput();
  const { agent } = findCurrentSelection();
  state.pendingIntakeStartedAt = Date.now();
  state.pendingText = input || `（已附 ${imagesToSend.length} 张图片）`;
  renderChat(agent);
  try {
    if (state.rerunFromSeq !== null && agent) {
      const seq = state.rerunFromSeq;
      state.rerunFromSeq = null;
      document.getElementById('rerun-banner')?.classList.add('hidden');
      await fetch(`/api/agents/${encodeURIComponent(agent.key)}/session/rerun`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ seq, input }),
      });
      await refreshAll();
      return;
    }
    const isImplicitFocused = Boolean(agent && (agent.role === 'implicit' || agent.key.endsWith(':implicit')) && state.selectedTaskId);
    const res = await fetch('/api/chat', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        input,
        ...(imagesToSend.length > 0 ? { images: imagesToSend } : {}),
        ...(agent ? { agentKey: agent.key } : {}),
        ...(isImplicitFocused ? { taskId: state.selectedTaskId } : {}),
      }),
    });
    if (!res.ok) {
      const errBody = await res.json().catch(() => ({ error: `HTTP ${res.status}` }));
      state.messages.push({ data: { role: 'system', content: `请求失败：${errBody.error || res.status}` } });
      renderChat(agent);
      return;
    }
    await refreshAll();
  } finally {
    state.pendingIntakeStartedAt = null;
    state.pendingText = null;
  }
});

document.addEventListener('input', (e) => {
  const form = e.target.closest?.('form[data-waiting-task]');
  if (!form) return;
  const tid = form.getAttribute('data-waiting-task');
  if (tid && e.target instanceof HTMLInputElement) {
    state.waitingDrafts.set(tid, e.target.value);
  }
});

async function submitWaitingAnswer(taskId, input) {
  if (!taskId || !input) return;
  state.waitingDrafts.delete(taskId);
  const targetTask = state.tasks.find((t) => t.taskId === taskId);
  const targetAgentKey = targetTask?.pendingAsk?.askedBy
    || targetTask?.proxyAgent
    || targetTask?.creatorId
    || findCurrentSelection().agent?.key;
  await fetch('/api/chat', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ input, taskId, ...(targetAgentKey ? { agentKey: targetAgentKey } : {}) }),
  });
  await refreshAll();
}

document.addEventListener('submit', async (e) => {
  const form = e.target.closest('form[data-waiting-task]');
  if (!form) return;
  e.preventDefault();
  const taskId = form.getAttribute('data-waiting-task');
  const input = form.querySelector('input')?.value?.trim();
  await submitWaitingAnswer(taskId, input);
});

document.addEventListener('click', async (e) => {
  const debugNavBtn = e.target.closest('button[data-debug-nav]');
  if (debugNavBtn) {
    const dir = debugNavBtn.getAttribute('data-debug-nav');
    const total = Number(debugPaneEl?.dataset.reqTotal || '0');
    if (total > 0) {
      const curRaw = Number(debugPaneEl?.dataset.reqIdx ?? '-1');
      const cur = curRaw >= 0 ? curRaw : (state.debugReqIndex === null ? total - 1 : Math.min(state.debugReqIndex, total - 1));
      state.debugLocked = true;
      state.debugReqIndex = dir === 'prev' ? Math.max(0, cur - 1) : Math.min(total - 1, cur + 1);
      const sel = findCurrentSelection();
      if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
    }
    return;
  }
  const debugTurnBtn = e.target.closest('button[data-debug-turn-idx]');
  if (debugTurnBtn) {
    const idx = Number(debugTurnBtn.getAttribute('data-debug-turn-idx'));
    if (!Number.isNaN(idx) && idx >= 0) {
      state.debugLocked = true;
      state.debugReqIndex = idx;
      const sel = findCurrentSelection();
      if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
    }
    return;
  }
  const followLatestBtn = e.target.closest('button[data-debug-follow-latest]');
  if (followLatestBtn) {
    state.debugLocked = false;
    state.selectedUserSeq = null;
    state.selectedRequestId = null;
    state.selectedTaskId = null;
    state.debugReqIndex = null;
    const sel = findCurrentSelection();
    renderChat(sel.agent);
    if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, null);
    return;
  }
  const debugDiffBtn = e.target.closest('button[data-debug-diff-toggle]');
  if (debugDiffBtn) {
    state.debugShowDiff = !state.debugShowDiff;
    const sel = findCurrentSelection();
    if (sel.agent) void renderDebugPane(sel.agent, state.selectedTaskId);
    return;
  }
  const askOptBtn = e.target.closest('button[data-ask-opt][data-ask-task]');
  if (askOptBtn) {
    const tid = askOptBtn.getAttribute('data-ask-task');
    const opt = askOptBtn.getAttribute('data-ask-opt');
    await submitWaitingAnswer(tid, opt);
    return;
  }
  const pillBtn = e.target.closest('button[data-pill-task]');
  if (pillBtn) {
    const tid = pillBtn.getAttribute('data-pill-task');
    state.selectedTaskId = tid;
    state.openPillTaskId = state.openPillTaskId === tid ? null : tid;
    renderTaskPills();
    const { agent } = findCurrentSelection();
    if (state.debug && agent) void renderDebugPane(debugPaneEl, agent, tid);
    return;
  }
  const openDrawerBtn = e.target.closest('button[data-open-drawer-task]');
  if (openDrawerBtn) {
    const tid = openDrawerBtn.getAttribute('data-open-drawer-task');
    const target = state.tasks.find((t) => t.taskId === tid) || state.allTasks.find((t) => t.taskId === tid);
    pushNavSnapshot();
    state.openPillTaskId = null;
    state.viewMode = 'agent';
    state.selectedTaskId = tid;
    if (target?.agentKey) state.agentKey = target.agentKey;
    if (target?.projectId) state.projId = target.projectId;
    closePanel();
    void refreshAll();
    return;
  }
  const approveMemBtn = e.target.closest('button[data-approve-mem]');
  if (approveMemBtn) {
    const cid = approveMemBtn.getAttribute('data-approve-mem');
    if (cid) {
      approveMemBtn.disabled = true;
      approveMemBtn.textContent = '入库中...';
      await fetch(`/api/memory/${encodeURIComponent(cid)}/approve`, { method: 'POST' });
      if (state.viewMode === 'memory-approvals') {
        await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId);
      } else {
        await refreshAll();
      }
    }
    return;
  }
  const removeMemBtn = e.target.closest('button[data-remove-mem]');
  if (removeMemBtn) {
    const cid = removeMemBtn.getAttribute('data-remove-mem');
    if (cid) {
      removeMemBtn.disabled = true;
      await fetch(`/api/memory/${encodeURIComponent(cid)}/remove`, { method: 'POST' });
      if (state.viewMode === 'memory-approvals') {
        await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId);
      } else {
        await refreshAll();
      }
    }
    return;
  }
  const openGlobalDashBtn = e.target.closest('[data-open-global-dashboard]');
  if (openGlobalDashBtn) {
    state.viewMode = 'global-dashboard';
    state.selectedTaskId = null;
    sidebarEl.classList.remove('open');
    closePanel();
    renderSidebar();
    renderView();
    return;
  }
  const openMemBtn = e.target.closest('[data-open-memory-approvals]');
  if (openMemBtn) {
    const scope = openMemBtn.getAttribute('data-open-memory-approvals');
    state.viewMode = 'memory-approvals';
    state.memoryApprovalProjId = scope === 'global' ? null : scope;
    if (scope && scope !== 'global') state.projId = scope;
    sidebarEl.classList.remove('open');
    renderSidebar();
    renderView();
    return;
  }
  const openHistoryBtn = e.target.closest('[data-open-history]');
  if (openHistoryBtn) {
    const kind = openHistoryBtn.getAttribute('data-open-history');
    const projId = openHistoryBtn.getAttribute('data-proj-id');
    state.viewMode = 'history';
    state.historyScope = { kind: kind === 'ceo' ? 'ceo' : 'project', projId };
    if (projId) state.projId = projId;
    sidebarEl.classList.remove('open');
    renderSidebar();
    renderView();
    return;
  }
  const backSessionBtn = e.target.closest('[data-back-to-session]');
  if (backSessionBtn) {
    state.viewMode = 'agent';
    state.historyScope = null;
    renderSidebar();
    renderView();
    return;
  }
  const projBtn = e.target.closest('[data-select-proj]');
  if (projBtn) {
    const pid = projBtn.getAttribute('data-select-proj');
    const scope = projBtn.getAttribute('data-scope-type') || 'workspace';
    if (scope !== 'global') {
      if (state.expandedProjIds.has(pid)) {
        state.expandedProjIds.delete(pid);
        renderSidebar();
        return;
      }
      state.expandedProjIds.add(pid);
    }
    state.viewMode = 'project';
    state.projId = pid;
    state.scopeType = scope;
    sidebarEl.classList.remove('open');
    renderSidebar();
    renderView();
    return;
  }
  const toggleEditCkptBtn = e.target.closest('button[data-toggle-edit-ckpt]');
  if (toggleEditCkptBtn) {
    e.preventDefault();
    e.stopPropagation();
    const cid = toggleEditCkptBtn.getAttribute('data-toggle-edit-ckpt');
    const node = toggleEditCkptBtn.closest('.ckpt-node');
    const details = node?.querySelector('details.ckpt-3layer');
    if (details) details.open = true;
    const form = node?.querySelector(`form[data-edit-ckpt-form="${cid}"]`);
    if (form) form.hidden = !form.hidden;
    return;
  }
  const removeCkptDirectBtn = e.target.closest('button[data-remove-ckpt-task][data-remove-ckpt-id]');
  if (removeCkptDirectBtn) {
    e.preventDefault();
    e.stopPropagation();
    const tid = removeCkptDirectBtn.getAttribute('data-remove-ckpt-task');
    const cid = removeCkptDirectBtn.getAttribute('data-remove-ckpt-id');
    removeCkptDirectBtn.disabled = true;
    await fetch(`/api/tasks/${encodeURIComponent(tid)}/checkpoints/${encodeURIComponent(cid)}/remove`, { method: 'POST' });
    await refreshAll();
    return;
  }
  const archiveTaskBtn = e.target.closest('button[data-archive-task]');
  if (archiveTaskBtn) {
    const tid = archiveTaskBtn.getAttribute('data-archive-task');
    archiveTaskBtn.disabled = true;
    await fetch(`/api/tasks/${encodeURIComponent(tid)}/archive`, { method: 'POST' });
    await refreshAll();
    return;
  }
  const unarchiveTaskBtn = e.target.closest('button[data-unarchive-task]');
  if (unarchiveTaskBtn) {
    const tid = unarchiveTaskBtn.getAttribute('data-unarchive-task');
    unarchiveTaskBtn.disabled = true;
    await fetch(`/api/tasks/${encodeURIComponent(tid)}/unarchive`, { method: 'POST' });
    await refreshAll();
    return;
  }
  const navBackBtn = e.target.closest('button[data-nav-back]');
  if (navBackBtn) {
    restoreNavSnapshot();
    return;
  }
  const navCrumbBtn = e.target.closest('button[data-nav-index]');
  if (navCrumbBtn) {
    restoreNavSnapshot(Number(navCrumbBtn.getAttribute('data-nav-index')));
    return;
  }
  const approveTaskBtn = e.target.closest('button[data-approve-task]');
  if (approveTaskBtn) {
    const tid = approveTaskBtn.getAttribute('data-approve-task');
    const card = approveTaskBtn.closest('[data-approval-task]');
    const note = card?.querySelector('.approval-note-input')?.value?.trim() || '';
    approveTaskBtn.disabled = true;
    await fetch(`/api/tasks/${encodeURIComponent(tid)}/approval`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ decision: 'approve', actor: state.agentKey || 'human', note }),
    });
    await refreshAll();
    return;
  }
  const rejectTaskBtn = e.target.closest('button[data-reject-task]');
  if (rejectTaskBtn) {
    const tid = rejectTaskBtn.getAttribute('data-reject-task');
    const card = rejectTaskBtn.closest('[data-approval-task], .task-card');
    const note = card?.querySelector('.approval-note-input')?.value?.trim() || '';
    rejectTaskBtn.disabled = true;
    await fetch(`/api/tasks/${encodeURIComponent(tid)}/approval`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ decision: 'reject', actor: state.agentKey || 'human', note }),
    });
    await refreshAll();
    return;
  }
  const enterTaskBtn = e.target.closest('[data-enter-task]');
  if (enterTaskBtn && !e.target.closest('button:not([data-enter-task])')) {
    const targetTaskId = enterTaskBtn.getAttribute('data-enter-task');
    const targetAgentKey = enterTaskBtn.getAttribute('data-agent-key') || state.agentKey;
    const targetProjId = enterTaskBtn.getAttribute('data-proj-id') || state.projId;
    pushNavSnapshot();
    state.viewMode = 'agent';
    state.historyScope = null;
    state.sessionStickToBottom = true;
    state.debugStickToBottom = true;
    if (targetAgentKey) state.agentKey = targetAgentKey;
    if (targetProjId) {
      state.projId = targetProjId;
      state.expandedProjIds.add(targetProjId);
    }
    state.selectedTaskId = targetTaskId;
    state.openPillTaskId = null;
    state.debugLocked = false;
    closePanel();
    void refreshAll();
    return;
  }
  const jumpImplicitBtn = e.target.closest('[data-jump-implicit-runtime]');
  if (jumpImplicitBtn) {
    pushNavSnapshot();
    const targetTaskId = jumpImplicitBtn.getAttribute('data-jump-implicit-runtime');
    const targetAgentKey = jumpImplicitBtn.getAttribute('data-agent-key');
    let targetProjId = jumpImplicitBtn.getAttribute('data-proj-id') || '';
    let targetScope = jumpImplicitBtn.getAttribute('data-scope-type') || 'workspace';
    if (!targetProjId && targetAgentKey) {
      for (const p of state.globalProjects) {
        if (p.agents.some((a) => a.key === targetAgentKey)) {
          targetProjId = p.id;
          targetScope = 'global';
        }
      }
      for (const ws of state.workspaces) {
        for (const p of ws.projects) {
          if (p.agents.some((a) => a.key === targetAgentKey)) {
            targetProjId = p.id;
            targetScope = 'workspace';
          }
        }
      }
    }
    if (targetProjId) state.expandedProjIds.add(targetProjId);
    state.viewMode = 'agent';
    state.historyScope = null;
    state.sessionStickToBottom = true;
    state.debugStickToBottom = true;
    if (targetAgentKey) state.agentKey = targetAgentKey;
    if (targetProjId) state.projId = targetProjId;
    state.scopeType = targetScope;
    state.selectedTaskId = targetTaskId;
    state.debugLocked = false;
    state.selectedUserSeq = null;
    state.selectedRequestId = null;
    state.debugReqIndex = null;
    sidebarEl.classList.remove('open');
    closePanel();
    void refreshAll();
    return;
  }
  const agentBtn = e.target.closest('[data-select-agent]');
  if (agentBtn) {
    state.viewMode = 'agent';
    state.historyScope = null;
    state.sessionStickToBottom = true;
    state.debugStickToBottom = true;
    state.agentKey = agentBtn.getAttribute('data-select-agent');
    state.projId = agentBtn.getAttribute('data-proj-id');
    state.scopeType = agentBtn.getAttribute('data-scope-type') || 'workspace';
    state.selectedTaskId = null;
    state.debugLocked = false;
    state.selectedUserSeq = null;
    state.selectedRequestId = null;
    state.debugReqIndex = null;
    sidebarEl.classList.remove('open');
    void refreshAll();
    return;
  }
  const addProjBtn = e.target.closest('[data-add-proj]');
  if (addProjBtn) {
    const wsId = addProjBtn.getAttribute('data-add-proj');
    const res = await fetch(`/api/workspaces/${encodeURIComponent(wsId)}/projects`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ name: '新项目' }) });
    const data = await res.json().catch(() => null);
    if (data?.project?.id) state.expandedProjIds.add(data.project.id);
    await refreshAll();
    return;
  }
  const stopBtn = e.target.closest('button[data-stop-task]');
  if (stopBtn) {
    await fetch(`/api/tasks/${encodeURIComponent(stopBtn.getAttribute('data-stop-task'))}/stop`, { method: 'POST' });
    await refreshAll();
    return;
  }
  const resumeBtn = e.target.closest('button[data-resume-task]');
  if (resumeBtn) {
    await fetch(`/api/tasks/${encodeURIComponent(resumeBtn.getAttribute('data-resume-task'))}/resume`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}' });
    await refreshAll();
    return;
  }
  const startBtn = e.target.closest('button[data-start-task]');
  if (startBtn) {
    await fetch(`/api/tasks/${encodeURIComponent(startBtn.getAttribute('data-start-task'))}/start`, { method: 'POST' });
    await refreshAll();
    return;
  }
  const traceBtn = e.target.closest('button[data-trace-task]');
  if (traceBtn) {
    await openPanel('trace', traceBtn.getAttribute('data-trace-task'));
    return;
  }
  const ckptBtn = e.target.closest('button[data-ckpt-task]');
  if (ckptBtn) {
    await openPanel('checkpoints', ckptBtn.getAttribute('data-ckpt-task'));
    return;
  }
  const closeChangesBtn = e.target.closest('[data-close-changes-modal]');
  if (closeChangesBtn) {
    closeChangesModal();
    return;
  }
  const selectChangeFileBtn = e.target.closest('button[data-select-change-path]');
  if (selectChangeFileBtn) {
    selectChangesModalFile(selectChangeFileBtn.getAttribute('data-select-change-path'));
    return;
  }
  const toggleChangesBtn = e.target.closest('button[data-toggle-changes]');
  if (toggleChangesBtn) {
    const card = toggleChangesBtn.closest('.edited-files-card');
    const diffsEl = card?.querySelector('.edited-files-diffs');
    if (diffsEl) diffsEl.hidden = !diffsEl.hidden;
    const raw = card?.getAttribute('data-changes-payload');
    if (raw) {
      try {
        const files = JSON.parse(decodeURIComponent(raw));
        openChangesModal(files, files[0]?.path);
      } catch {}
    }
    return;
  }
  const openChangeRow = e.target.closest('.edited-files-row[data-open-change-path]');
  if (openChangeRow) {
    const card = openChangeRow.closest('.edited-files-card');
    const raw = card?.getAttribute('data-changes-payload');
    if (raw) {
      try {
        const files = JSON.parse(decodeURIComponent(raw));
        openChangesModal(files, openChangeRow.getAttribute('data-open-change-path'));
      } catch {}
    }
    return;
  }
  const removeCkptBtn = e.target.closest('button[data-remove-ckpt-id]');
  if (removeCkptBtn) {
    const taskId = removeCkptBtn.getAttribute('data-remove-ckpt-task');
    const ckptId = removeCkptBtn.getAttribute('data-remove-ckpt-id');
    if (taskId && ckptId) {
      await fetch(`/api/tasks/${encodeURIComponent(taskId)}/checkpoints/${encodeURIComponent(ckptId)}/remove`, { method: 'POST' });
      await refreshAll();
    }
    return;
  }
  const removeTaskBtn = e.target.closest('button[data-remove-task]');
  if (removeTaskBtn) {
    const taskId = removeTaskBtn.getAttribute('data-remove-task');
    if (taskId) {
      await fetch(`/api/tasks/${encodeURIComponent(taskId)}/remove`, { method: 'POST' });
      await refreshAll();
    }
    return;
  }
  const detailBtn = e.target.closest('button[data-detail-task]');
  if (detailBtn) {
    const taskId = detailBtn.getAttribute('data-detail-task');
    const detailId = detailBtn.getAttribute('data-detail-id');
    const box = document.querySelector(`[data-detail-box="${CSS.escape(detailId)}"]`);
    if (!box) return;
    if (!box.hidden) {
      box.hidden = true;
      return;
    }
    const res = await fetch(`/api/tasks/${encodeURIComponent(taskId)}/detail/${encodeURIComponent(detailId)}`).then((r) => r.json()).catch(() => null);
    const d = res?.detail;
    if (!d) {
      box.innerHTML = '<div>未找到该轮详细流水</div>';
    } else {
      const stepsList = Array.isArray(d.steps) && d.steps.length > 0
        ? `<div class="task-steps">${d.steps.map((s) => renderStepItem(s)).join('')}</div>`
        : '';
      box.innerHTML = `${d.detail ? `<div class="md-body">${renderMarkdown(d.detail)}</div>` : ''}${stepsList}`;
    }
    box.hidden = false;
    return;
  }
  const copyBtn = e.target.closest('button[data-copy-seq]');
  if (copyBtn) {
    const seq = Number(copyBtn.getAttribute('data-copy-seq'));
    const msg = state.messages.find((m) => m.seq === seq);
    if (msg?.data?.content && navigator.clipboard) {
      await navigator.clipboard.writeText(String(msg.data.content)).catch(() => {});
      copyBtn.textContent = '已复制';
      setTimeout(() => { copyBtn.textContent = '复制'; }, 1200);
    }
    return;
  }
  const removeBtn = e.target.closest('button[data-remove-seq]');
  if (removeBtn) {
    const seq = Number(removeBtn.getAttribute('data-remove-seq'));
    const { agent } = findCurrentSelection();
    if (agent) {
      await fetch(`/api/agents/${encodeURIComponent(agent.key)}/session/remove`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ seq }) });
      await refreshAll();
    }
    return;
  }
  const forkBtn = e.target.closest('button[data-fork-seq]');
  if (forkBtn) {
    const seq = Number(forkBtn.getAttribute('data-fork-seq'));
    const { agent } = findCurrentSelection();
    if (agent) {
      await fetch(`/api/agents/${encodeURIComponent(agent.key)}/session/fork`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ seq }) });
      await refreshAll();
    }
    return;
  }
  const rerunBtn = e.target.closest('button[data-rerun-seq]');
  if (rerunBtn) {
    const seq = Number(rerunBtn.getAttribute('data-rerun-seq'));
    const msg = state.messages.find((m) => m.seq === seq);
    if (msg?.data?.content) {
      state.rerunFromSeq = seq;
      chatInput.value = String(msg.data.content);
      autoGrowChatInput();
      chatInput.focus();
      const banner = document.getElementById('rerun-banner');
      const bannerText = document.getElementById('rerun-banner-text');
      if (banner && bannerText) {
        bannerText.textContent = `重跑自 #${seq}（可直接发送或编辑后发送）`;
        banner.classList.remove('hidden');
      }
    }
    return;
  }
  if (!e.target.closest('button, a, input, textarea, select, summary, form')) {
    const focusHolder = e.target.closest('.subtask-row[data-subtask-id], .task-card[data-task-id], .msg[data-user-seq], .msg[data-msg-seq], .msg[data-task-id]');
    if (focusHolder) {
      const clickedTid = focusHolder.getAttribute('data-subtask-id') || focusHolder.getAttribute('data-task-id') || null;
      const userSeqRaw = focusHolder.getAttribute('data-user-seq');
      const clickedUserSeq = userSeqRaw !== null && userSeqRaw !== '' && !Number.isNaN(Number(userSeqRaw))
        ? Number(userSeqRaw)
        : null;
      const clickedReqId = focusHolder.getAttribute('data-request-id') || null;
      const clickedTask = clickedTid
        ? (state.tasks.find((t) => t.taskId === clickedTid) || state.allTasks.find((t) => t.taskId === clickedTid))
        : null;
      if (
        clickedTid &&
        e.target.closest('.task-head') &&
        clickedTask?.agentKey &&
        clickedTask.agentKey.endsWith(':implicit') &&
        state.agentKey !== clickedTask.agentKey
      ) {
        const targetProjId = clickedTask.projectId || state.projId;
        if (targetProjId) state.expandedProjIds.add(targetProjId);
        state.viewMode = 'agent';
        state.historyScope = null;
        state.agentKey = clickedTask.agentKey;
        if (targetProjId) state.projId = targetProjId;
        state.selectedTaskId = clickedTid;
        state.debugLocked = true;
        state.selectedUserSeq = null;
        state.selectedRequestId = null;
        state.debugReqIndex = null;
        void refreshAll();
        return;
      }
      state.debugLocked = true;
      state.selectedTaskId = clickedTid;
      state.selectedUserSeq = clickedUserSeq;
      state.selectedRequestId = clickedReqId;
      state.debugReqIndex = null;
      debugSummaryEl.textContent = clickedUserSeq !== null
        ? `Debug · 已锁定请求 #${clickedUserSeq}${clickedTid ? ` (${clickedTid})` : ''}`
        : (clickedTid ? `Debug · 已锁定任务 ${clickedTid}` : 'Debug · 已锁定当前请求');
      const { agent } = findCurrentSelection();
      renderChat(agent);
      if (state.debug && agent) void renderDebugPane(debugPaneEl, agent, clickedTid);
    }
  }
});

const sse = new EventSource('/api/events');
sse.addEventListener('snapshot', () => { void refreshAll(); });
sse.addEventListener('update', () => { void refreshAll(); });
sse.onerror = () => { livenessBadgeEl.textContent = '重连中'; };
window.addEventListener('beforeunload', () => { sse.close(); });
setInterval(() => {
  const hasActive = state.tasks.some((t) => ['created', 'queued', 'running'].includes(t.status));
  if (hasActive || sse.readyState !== EventSource.OPEN) {
    void refreshAll();
  }
}, 2000);

document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    closeChangesModal();
  }
});

document.addEventListener('submit', async (e) => {
  const editCkptForm = e.target.closest('form[data-edit-ckpt-form]');
  if (editCkptForm) {
    e.preventDefault();
    const tid = editCkptForm.getAttribute('data-edit-ckpt-task');
    const cid = editCkptForm.getAttribute('data-edit-ckpt-form');
    const title = editCkptForm.querySelector('[name="title"]')?.value?.trim() || '';
    const summary = editCkptForm.querySelector('[name="summary"]')?.value?.trim() || '';
    const detail = editCkptForm.querySelector('[name="detail"]')?.value?.trim() || '';
    await fetch(`/api/tasks/${encodeURIComponent(tid)}/checkpoints/${encodeURIComponent(cid)}/edit`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ title, summary, detail }),
    });
    editCkptForm.hidden = true;
    await refreshAll();
    return;
  }
  const form = e.target.closest('form[data-archive-search-form]');
  if (!form) return;
  e.preventDefault();
  const scope = form.getAttribute('data-archive-search-form') || 'session';
  const input = form.querySelector('.archive-search-input');
  const q = input?.value?.trim() || '';
  state.archiveSearchQuery = q;
  const resultsEl = form.parentElement?.parentElement?.querySelector(`[data-archive-results="${scope}"]`)
    || document.querySelector(`[data-archive-results="${scope}"]`);
  if (!resultsEl) return;
  if (!q) {
    resultsEl.innerHTML = '';
    return;
  }
  const qs = new URLSearchParams({ q });
  if (state.agentKey) qs.set('agentKey', state.agentKey);
  const res = await fetch(`/api/tasks/archived?${qs.toString()}`).then((r) => r.json()).catch(() => ({ tasks: [] }));
  const items = Array.isArray(res.tasks) ? res.tasks : [];
  resultsEl.innerHTML = items.length === 0
    ? '<div class="muted" style="font-size:11.5px;">未找到匹配的已归档任务</div>'
    : items.map((t) => `
        <div class="sub-card" style="display:flex;justify-content:space-between;align-items:center;gap:8px;">
          <div style="min-width:0;flex:1;">
            <strong>${esc(t.title)}</strong>
            <div class="muted" style="font-size:11px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${esc(t.checkpoint?.summary || t.directive || t.taskId)}</div>
          </div>
          <button type="button" class="send-btn" data-unarchive-task="${esc(t.taskId)}">恢复</button>
        </div>
      `).join('');
});

void refreshAll();
