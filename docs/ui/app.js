/**
 * App composition layer: sole owner of root DOM setup, view routing shell, and UI startup wiring.
 * No exports; boots the shared state, views, event coordinators, and node connection pool.
 */

import { apiClient } from './api/client.js';
import { resolveUiViewShell } from './operators/ui-route-table.js';
import { createSingleExitRenderer } from './operators/ui-state-dag.js';
import { createNodePool } from './api/node-pool.js';
import { state, findCurrentSelection } from './state/store.js';
import { formatElapsed } from './operators/checkpoint-view.js';
import { tickLiveActivityTimers } from './operators/task-activity.js';
import { renderSidebar } from './views/sidebar-view.js';
import { computeStatusSnapshot, selectAgentStatus } from './operators/status-selector.js';
import { renderChat, renderTaskPills, syncProviderSelector } from './views/session-view.js';
import { registerDomEvents } from './dom-events.js';
import { installMobileSelectSheet } from './components/mobile-select-sheet.js';
import { initOtaUpdater } from './operators/ota-updater.js';
import { createAppSyncCoordinator } from './operators/app-sync.js';
import {
  isTaskActiveRun,
  isTaskWaiting,
  hydrateUiSchemaFromBackend,
} from './operators/op-table.js';

const _chunkCache = new Map();
function loadChunk(spec) {
  if (!_chunkCache.has(spec)) _chunkCache.set(spec, import(spec));
  return _chunkCache.get(spec);
}
const lazyOpenPanel = async (...args) => (await loadChunk('./views/inspector-panels.js')).openPanel(...args);
const lazyClosePanel = async (...args) => (await loadChunk('./views/inspector-panels.js')).closePanel(...args);
const lazyRenderTaskHistory = async (...args) => (await loadChunk('./views/task-history-view.js')).renderTaskHistoryView(...args);
const lazyRenderProjectOverview = async (...args) => (await loadChunk('./views/project-overview.js')).renderProjectOverview(...args);
const lazyRenderGlobalDashboard = async (...args) => (await loadChunk('./views/global-dashboard.js')).renderGlobalDashboardView(...args);
const lazyRenderUsageStats = async (...args) => (await loadChunk('./views/stats-view.js')).renderUsageStatsView(...args);
const lazyRenderRemoteMonitor = async (...args) => (await loadChunk('./views/remote-monitor-view.js')).renderRemoteMonitorView(...args);
const lazyRenderMemoryApprovals = async (...args) => (await loadChunk('./views/memory-approvals.js')).renderMemoryApprovalsView(...args);
const lazyRenderApprovalInbox = async (...args) => (await loadChunk('./views/approval-inbox.js')).renderApprovalInboxView(...args);
const lazyRenderDebugPane = async (...args) => (await loadChunk('./views/debug-pane.js')).renderDebugPane(...args);
const lazyOpenSettingsModal = async (...args) => (await loadChunk('./components/settings-modal.js')).openSettingsModal(...args);
const lazyOpenVaultModal = async (...args) => (await loadChunk('./components/vault-modal.js')).openVaultModal(...args);
const lazyRenderTaskView = async (el, taskId) => (await loadChunk('./views/task-view.js')).renderTaskView(el, taskId);

window.__HA_APP_BOOTED__ = true;
void apiClient.getUiSchema().then((schema) => {
  if (schema?.ok) hydrateUiSchemaFromBackend(schema);
});
installMobileSelectSheet();
initOtaUpdater({ buttonEl: document.getElementById('ota-restart-update-btn') });

const $ = (id) => document.getElementById(id);
const els = {
  sidebarEl: $('sidebar'), globalProjListEl: $('global-proj-list'), workspaceTreeEl: $('workspace-tree'),
  headerTitleEl: $('header-title'), headerCwdEl: $('header-cwd'), livenessBadgeEl: $('liveness-badge'),
  toggleRuntimeBtn: $('toggle-runtime-btn'), debugBarEl: $('debug-bar'), debugSummaryEl: $('debug-summary'),
  debugPaneEl: $('debug-pane'), taskPillBarEl: $('task-pill-bar'), debugToggleBtn: $('debug-toggle-btn'),
  projectOverviewEl: $('project-overview'), agentTabPanelEl: $('agent-tab-panel'), tabPanelTitleEl: $('tab-panel-title'),
  tabPanelContentEl: $('tab-panel-content'), agentSessionEl: $('agent-session'), chatFeedEl: $('chat-feed'),
  activeTasksEl: $('active-tasks'), chatForm: $('chat-form'), chatInput: $('chat-input'),
  turboModeBtn: $('turbo-mode-btn'), sidePanelEl: $('side-panel'), panelTitleEl: $('panel-title'), panelContentEl: $('panel-content'),
};

Object.assign(state, {
  expandedProjIds: new Set(), waitingDrafts: new Map(), debug: true, debugCollapsed: false,
  debugAgentKey: null, debugSelectedAgentKey: null, debugSelectedTaskId: null, debugScopeOverride: null,
  debugSessionFilter: 'all', debugLocked: true, debugShowDiff: true, debugStickToBottom: false,
  sessionStickToBottom: true, selectedUserSeq: null, selectedRequestId: null, debugReqIndex: null, rerunFromSeq: null,
});
const nodePool = createNodePool();

function showOverviewShell(hideAgentControls = true) {
  els.toggleRuntimeBtn.classList.toggle('hidden', hideAgentControls);
  for (const b of document.querySelectorAll('.tool-tab')) b.classList.toggle('hidden', hideAgentControls);
  els.debugBarEl.classList.add('hidden');
  els.debugPaneEl?.classList.add('hidden');
  els.agentSessionEl.classList.add('hidden');
  els.agentTabPanelEl?.classList.add('hidden');
  els.projectOverviewEl.classList.remove('hidden');
}

let refreshAllRef = async () => {};

function renderView() {
  if (state.viewMode !== 'memory-approvals' && state.hasUnflushedMemoryRejections) {
    state.hasUnflushedMemoryRejections = false;
    void apiClient.flushMemoryRejectionReflection();
  }
  const { ws, proj, agent } = findCurrentSelection();
  if (proj && !state.projId) state.projId = proj.id;
  if (agent && !state.agentKey) state.agentKey = agent.key;
  const cwd = ws ? ws.cwd : (proj?.cwd || '');

  if (state.viewMode === 'global-dashboard') {
    els.headerTitleEl.textContent = '全局 Dashboard · 全项目运行总览';
    els.livenessBadgeEl.textContent = '跨项目聚合视图';
    els.headerCwdEl.textContent = '独立于 CEO 自身任务与项目 Board';
    showOverviewShell(true);
    void lazyRenderGlobalDashboard(els.projectOverviewEl);
    return;
  }
  if (state.viewMode === 'usage-stats') {
    els.headerTitleEl.textContent = '监控与用量 Dashboard · Token / CPU / 磁盘 / Provider 探活';
    els.livenessBadgeEl.textContent = '实时资源 · Token · Provider 健康';
    els.headerCwdEl.textContent = '实时展示本机 CPU、磁盘、内存、GPU、低功耗模式、Provider 探活与 Token 用量';
    showOverviewShell(true);
    void lazyRenderUsageStats(els.projectOverviewEl);
    return;
  }
  if (state.viewMode === 'remote-monitor') {
    els.headerTitleEl.textContent = '远程节点监控 · 实时 CPU / GPU / 低功耗控制';
    els.livenessBadgeEl.textContent = '跨机实时监控 · 低功耗限流保活';
    els.headerCwdEl.textContent = '统一展示本机与所有远程 Agent 的实时 CPU、GPU、内存、磁盘占用与低功耗模式配置';
    showOverviewShell(true);
    void lazyRenderRemoteMonitor(els.projectOverviewEl);
    return;
  }
  if (state.viewMode === 'approval-inbox') {
    els.headerTitleEl.textContent = '审批收件箱 · 全项目 Ticket 统一审批';
    els.livenessBadgeEl.textContent = '单链单审批 · 一次提交';
    els.headerCwdEl.textContent = '按项目与 Ticket 分组展示，支持单单多条逐项勾选后一次性审批';
    showOverviewShell(true);
    void lazyRenderApprovalInbox(els.projectOverviewEl);
    return;
  }
  if (state.viewMode === 'memory-approvals') {
    const wsLabel = ws?.name || String(proj?.name || 'Workspace').replace(/\s*项目$/, '');
    els.headerTitleEl.textContent = state.memoryApprovalProjId ? `${wsLabel} / 记忆中心` : '全局总控处理中心 / 记忆中心';
    els.livenessBadgeEl.textContent = '记忆中心';
    els.headerCwdEl.textContent = cwd ? `路径：${cwd}` : '';
    showOverviewShell(true);
    void lazyRenderMemoryApprovals(els.projectOverviewEl, state.memoryApprovalProjId);
    return;
  }
  if (state.viewMode === 'history') {
    const isCeoHistory = state.historyScope?.kind === 'ceo';
    const wsLabel = ws?.name || String(proj?.name || 'Workspace').replace(/\s*项目$/, '');
    els.headerTitleEl.textContent = isCeoHistory ? '全局总控处理中心 / CEO 任务历史' : `${wsLabel} / 任务历史`;
    els.livenessBadgeEl.textContent = isCeoHistory ? '总控进行中与历史任务' : 'Workspace 进行中与历史任务';
    els.headerCwdEl.textContent = cwd ? `路径：${cwd}` : '';
    showOverviewShell(true);
    void lazyRenderTaskHistory(els.projectOverviewEl, state.historyScope);
    return;
  }
  if (state.viewMode === 'task' && state.selectedTaskId) {
    const tObj = (state.allTasks || []).find((x) => x.taskId === state.selectedTaskId)
      || (state.tasks || []).find((x) => x.taskId === state.selectedTaskId);
    els.headerTitleEl.textContent = `任务拆解 · ${tObj?.title || state.selectedTaskId}`;
    els.livenessBadgeEl.textContent = '纯任务派发关系视图（不含会话）';
    els.headerCwdEl.textContent = cwd ? `路径：${cwd}` : '';
    showOverviewShell(true);
    void lazyRenderTaskView(els.projectOverviewEl, state.selectedTaskId);
    return;
  }

  for (const b of document.querySelectorAll('.tool-tab')) b.classList.remove('hidden');

  if (state.viewMode === 'project' && proj) {
    const wsLabel = ws?.name || String(proj.name || '').replace(/\s*项目$/, '');
    els.headerTitleEl.textContent = wsLabel;
    els.headerCwdEl.textContent = cwd ? `路径：${cwd}` : '';
    els.livenessBadgeEl.textContent = 'Workspace 总览';
    els.toggleRuntimeBtn.classList.remove('hidden');
    els.toggleRuntimeBtn.textContent = '进入显式 Agent';
    showOverviewShell(false);
    void lazyRenderProjectOverview(els.projectOverviewEl, proj, refreshAllRef);
    return;
  }

  els.toggleRuntimeBtn.classList.add('hidden');
  els.projectOverviewEl.classList.add('hidden');
  const shell = resolveUiViewShell({
    viewMode: state.viewMode,
    activePanel: state.activePanel,
    agentRole: agent?.role || '',
  });
  els.agentTabPanelEl?.classList.toggle('hidden', !shell.showTabPanel);
  els.agentSessionEl.classList.toggle('hidden', !shell.showAgentSession);
  const isUserInputAllowed = shell.showComposer;
  const hasRunning = isUserInputAllowed && state.tasks.some((t) => isTaskActiveRun(t) || isTaskWaiting(t));
  const steerBtn = document.getElementById('steer-btn');
  if (steerBtn) steerBtn.classList.toggle('hidden', !hasRunning);
  const busyBtn = document.getElementById('busy-input-mode-btn');
  if (busyBtn) {
    const st = state.busyInputMode === 'steer';
    busyBtn.textContent = st ? '直转 Steer' : '排队 Q';
    busyBtn.classList.toggle('active-mode', st);
  }
  els.chatForm?.classList.toggle('hidden', !shell.showComposer);
  const roBar = document.getElementById('non-explicit-readonly-bar');
  if (roBar) roBar.classList.toggle('hidden', !shell.showReadonlyBar);

  if (agent) {
    const scopeLabel = state.scopeType === 'global'
      ? (proj?.name || '全局总控处理中心')
      : (ws?.name || String(proj?.name || 'Workspace').replace(/\s*项目$/, ''));
    els.headerTitleEl.textContent = state.activePanel === 'board'
      ? `${scopeLabel} · Board`
      : `${scopeLabel} / ${agent.name}`;
    els.headerCwdEl.textContent = cwd ? `路径：${cwd}` : '';
    const statusSnap = computeStatusSnapshot(
      state.allTasks,
      state.globalProjects,
      state.workspaces,
      state.authoritativeProjection,
    );
    const agentStatus = selectAgentStatus(statusSnap, agent);
    els.livenessBadgeEl.textContent = `Runtime：${agentStatus.headerLabel} · 巡检：${agent.patrol?.intervalMinutes ?? 20} 分钟`;
    if (roBar && !isUserInputAllowed) {
      const roText = document.getElementById('non-explicit-readonly-text');
      const jumpBtn = document.getElementById('jump-back-explicit-btn');
      const explicitAgent = (proj?.agents || []).find((a) => a.role === 'ceo' || a.role === 'explicit');
      if (roText) roText.textContent = `只读观测视图 · 所有对话入口统一由 ${explicitAgent?.name || '显式 Agent'} 承接`;
      if (jumpBtn && explicitAgent) {
        jumpBtn.onclick = () => {
          state.viewMode = 'agent';
          state.agentKey = explicitAgent.key;
          state.selectedTaskId = null;
          void refreshAllRef();
        };
      }
    }
  }
  els.debugBarEl.classList.toggle('hidden', !state.debug);
  els.debugPaneEl?.classList.toggle('hidden', !state.debug || state.activePanel === 'trace' || state.activePanel === 'context' || state.activePanel === 'comm');
  els.debugPaneEl?.classList.toggle('collapsed', Boolean(state.debugCollapsed));
  if (els.debugToggleBtn) els.debugToggleBtn.textContent = state.debug ? 'Debug：开' : '打开 Debug';
  syncProviderSelector();
  renderChat(agent, { chatFeedEl: els.chatFeedEl, activeTasksEl: els.activeTasksEl });
  renderTaskPills(els.taskPillBarEl);
  if (state.debug && agent && window.innerWidth > 960) {
    void lazyRenderDebugPane(els.debugPaneEl, agent, state.selectedTaskId);
  }
}

const appRenderer = createSingleExitRenderer({
  renderSidebar: () => renderSidebar(els.globalProjListEl, els.workspaceTreeEl),
  renderMain: () => renderView(),
  renderPanel: async () => {
    if (state.viewMode === 'agent' && state.activePanel) {
      await lazyOpenPanel(state.activePanel, state.selectedTaskId, els);
    }
  },
});

const syncCoordinator = createAppSyncCoordinator({
  els,
  nodePool,
  appRenderer,
  renderChat,
  syncProviderSelector,
  lazyOpenVaultModal,
  lazyOpenSettingsModal,
});
refreshAllRef = syncCoordinator.refreshAll;

setInterval(() => {
  if (document.hidden) return;
  for (const el of document.querySelectorAll('.live-timer[data-started-at]')) {
    const ts = el.getAttribute('data-started-at');
    if (ts) el.textContent = formatElapsed(ts);
  }
  tickLiveActivityTimers();
}, 200);

registerDomEvents({
  els,
  nodePool,
  refreshAll: syncCoordinator.refreshAll,
  refreshRemoteNodeSnapshot: syncCoordinator.refreshRemoteNodeSnapshot,
  renderView: () => { void appRenderer.schedule(['main'], { immediate: true }); },
  renderSidebar: () => { void appRenderer.schedule(['sidebar'], { immediate: true }); },
  renderChat: (agent) => renderChat(agent, { chatFeedEl: els.chatFeedEl, activeTasksEl: els.activeTasksEl }),
  renderTaskPills: () => renderTaskPills(els.taskPillBarEl),
  openPanel: (kind, taskId) => lazyOpenPanel(kind, taskId, els),
  closePanel: () => lazyClosePanel(els),
});

document.addEventListener('click', (ev) => {
  const clampEl = ev.target?.closest?.('.card-clamp-2');
  if (!clampEl) return;
  if (ev.target?.closest?.('a, button, input, textarea, select')) return;
  clampEl.classList.toggle('is-expanded');
});

syncCoordinator.start();
