/**
 * App composition layer: sole owner of root DOM setup, refresh scheduling, and UI startup wiring.
 * No exports; boots the shared state, views, event coordinators, and node connection pool.
 */

import {
  apiClient,
  buildDaemonUrl,
  getDaemonBaseUrl,
  getDaemonToken,
  setDaemonBaseUrl,
  setDaemonToken,
  setActiveRouteBaseUrl,
} from './api/client.js';
import { configureRemoteAuthModal } from './operators/remote-auth-guard.js';
import {
  resolveUiViewShell,
  resolveActiveModuleLoadSpec,
  resolveSseDeltaAction,
} from './operators/ui-route-table.js';
import {
  commitUiStateDelta,
  createSingleExitRenderer,
} from './operators/ui-state-dag.js';
import { createNodePool } from './api/node-pool.js';
import { state, findCurrentSelection } from './state/store.js';
import { formatElapsed } from './operators/checkpoint-view.js';
import { tickLiveActivityTimers } from './operators/task-activity.js';
import { renderSidebar } from './views/sidebar-view.js';
import { computeStatusSnapshot, selectAgentStatus } from './operators/status-selector.js';
import { renderChat, renderTaskPills, syncProviderSelector } from './views/session-view.js';
import { registerDomEvents } from './dom-events.js';
import { installMobileSelectSheet } from './components/mobile-select-sheet.js';
import { isGlobalBackgroundRefreshPaused, onGlobalEditingIdle } from './operators/render-guard.js';
import { initOtaUpdater } from './operators/ota-updater.js';
import {
  isTaskActiveRun,
  isTaskWaitingOrBlocked,
  hydrateUiSchemaFromBackend,
} from './operators/op-table.js';

// On-demand lazy chunk loader: secondary views, inspector panels, debug pane, and modals
// are fetched only when opened, keeping initial mobile cold-start minimal.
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

async function lazyRenderTaskView(el, taskId) {
  const m = await import('./views/task-view.js');
  return m.renderTaskView(el, taskId);
}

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
    void lazyRenderProjectOverview(els.projectOverviewEl, proj, refreshAll);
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
  const hasRunning = isUserInputAllowed && state.tasks.some((t) => isTaskActiveRun(t) || isTaskWaitingOrBlocked(t) && t.status === 'waiting');
  const steerBtn = document.getElementById('steer-btn');
  if (steerBtn) steerBtn.classList.toggle('hidden', !hasRunning);
  const busyBtn = document.getElementById('busy-input-mode-btn');
  if (busyBtn) { const st = state.busyInputMode === 'steer'; busyBtn.textContent = st ? '直转 Steer' : '排队 Q'; busyBtn.classList.toggle('active-mode', st); }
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
          void refresh();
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
  // Skip loading/fetching the hidden debug pane on narrow mobile viewports (<= 960px)
  if (state.debug && agent && window.innerWidth > 960) {
    void lazyRenderDebugPane(els.debugPaneEl, agent, state.selectedTaskId);
  }
}

let refreshInFlight = false;
let refreshQueued = false;
let sseRefreshTimer = null;
let sseDeltaTimer = null;
let sseDeltaInFlight = false;
const pendingSseTaskIds = new Set();
let pendingSseNeedsActiveSlice = false;
let pendingSseNeedsActiveModule = false;

function isCompletedOrArchivedLane(t) {
  if (!t) return false;
  if (t.archived) return true;
  const lane = String(t.boardLane || '').toLowerCase();
  if (lane === 'completed' || lane === 'archived') return true;
  const st = String(t.status || '').toLowerCase();
  return st === 'succeeded' || st === 'failed' || st === 'stopped' || st === 'cancelled' || st === 'closed';
}

function mergeActiveTaskSlice(prevAllTasks, freshActiveTasks) {
  const byId = new Map();
  for (const t of Array.isArray(freshActiveTasks) ? freshActiveTasks : []) {
    if (t?.taskId) byId.set(t.taskId, t);
  }
  // Preserve already-loaded completed tasks (e.g. Board slices) so refreshing active tasks
  // never wipes lazy-loaded completed history, while dropping stale active entries that finished.
  for (const old of Array.isArray(prevAllTasks) ? prevAllTasks : []) {
    if (!old?.taskId || byId.has(old.taskId)) continue;
    if (isCompletedOrArchivedLane(old)) {
      byId.set(old.taskId, old);
    }
  }
  return Array.from(byId.values());
}

function upsertCompactTasksInState(compactTasks) {
  if (!Array.isArray(compactTasks) || compactTasks.length === 0) return false;
  const allMap = new Map();
  for (const t of Array.isArray(state.allTasks) ? state.allTasks : []) {
    if (t?.taskId) allMap.set(t.taskId, t);
  }
  const curTasksMap = new Map();
  for (const t of Array.isArray(state.tasks) ? state.tasks : []) {
    if (t?.taskId) curTasksMap.set(t.taskId, t);
  }
  for (const tk of compactTasks) {
    if (!tk?.taskId) continue;
    allMap.set(tk.taskId, tk);
    if (
      curTasksMap.has(tk.taskId)
      || (state.agentKey && (tk.agentKey === state.agentKey || tk.currentOwner === state.agentKey))
      || (state.projId && tk.projectId === state.projId)
    ) {
      curTasksMap.set(tk.taskId, tk);
    }
  }
  state.allTasks = Array.from(allMap.values());
  state.tasks = Array.from(curTasksMap.values());
  return true;
}

function scheduleSseDeltaFlush(delayMs = 350) {
  if (sseDeltaTimer) return;
  sseDeltaTimer = setTimeout(() => {
    sseDeltaTimer = null;
    if (isGlobalBackgroundRefreshPaused()) {
      onGlobalEditingIdle(() => scheduleSseDeltaFlush(250));
      return;
    }
    void flushSseDelta();
  }, delayMs);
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

async function flushSseDelta() {
  if (sseDeltaInFlight || refreshInFlight) {
    scheduleSseDeltaFlush(350);
    return;
  }
  const taskIds = Array.from(pendingSseTaskIds);
  const needsActiveSlice = pendingSseNeedsActiveSlice || taskIds.length > 6;
  const needsActiveModule = pendingSseNeedsActiveModule;
  pendingSseTaskIds.clear();
  pendingSseNeedsActiveSlice = false;
  pendingSseNeedsActiveModule = false;
  if (taskIds.length === 0 && !needsActiveSlice && !needsActiveModule) return;

  sseDeltaInFlight = true;
  const deltaEpoch = Number(state.navEpoch || 0);
  const deltaAgentKey = state.agentKey;
  const dirty = new Set();
  try {
    if (!needsActiveSlice && taskIds.length > 0) {
      const [results, snapRes] = await Promise.all([
        Promise.all(taskIds.map((tid) => apiClient.getTaskCompact(tid).catch(() => null))),
        apiClient.getStateSnapshot({ sinceVersion: state.tasksVersion || null, activeLimit: 150 }),
      ]);
      if (Number(state.navEpoch || 0) !== deltaEpoch) return;
      const patched = [];
      let maxVer = Number(state.tasksVersion || 0);
      for (const r of results) {
        if (r?.task?.taskId) patched.push(r.task);
        if (Number(r?.tasksVersion || 0) > maxVer) maxVer = Number(r.tasksVersion);
      }
      if (patched.length > 0 || (snapRes?.ok && !snapRes.unchanged)) {
        const res = commitUiStateDelta(state, 'task_patch', {
          tasks: patched,
          projection: snapRes?.projection || null,
          tasksVersion: Math.max(maxVer, Number(snapRes?.tasksVersion || 0)),
        });
        for (const r of res.dirtyRegions) dirty.add(r);
      }
    } else if (needsActiveSlice) {
      const snapRes = await apiClient.getStateSnapshot({
        sinceVersion: state.tasksVersion || null,
        activeLimit: 150,
      });
      if (Number(state.navEpoch || 0) !== deltaEpoch) return;
      if (snapRes?.ok && !snapRes.unchanged) {
        const res = commitUiStateDelta(state, 'state_snapshot', {
          activeTasks: snapRes.activeTasks || [],
          projection: snapRes.projection || null,
          tasksVersion: Number(snapRes.tasksVersion || 0),
        });
        for (const r of res.dirtyRegions) dirty.add(r);
      } else if (!snapRes) {
        const sliceRes = await apiClient.getTasks({
          statusGroup: 'active',
          limit: 150,
          sinceVersion: state.tasksVersion || null,
        });
        if (Number(state.navEpoch || 0) !== deltaEpoch) return;
        if (!sliceRes?.unchanged) {
          const res = commitUiStateDelta(state, 'state_snapshot', {
            activeTasks: sliceRes.tasks || [],
            tasksVersion: Number(sliceRes.tasksVersion || 0),
          });
          for (const r of res.dirtyRegions) dirty.add(r);
        }
      }
    }

    const loadSpec = resolveActiveModuleLoadSpec({
      viewMode: state.viewMode,
      activePanel: state.activePanel,
    });
    if (loadSpec.fetchChatHistory && deltaAgentKey) {
      const chatRes = await apiClient.getChatHistory(deltaAgentKey, {
        activeTasksOnly: true,
        taskLimit: 60,
      }).catch(() => null);
      if (Number(state.navEpoch || 0) !== deltaEpoch || state.agentKey !== deltaAgentKey) return;
      if (chatRes && !chatRes.unchanged) {
        const res = commitUiStateDelta(state, 'chat_delta', {
          messages: chatRes.messages || [],
          tasks: chatRes.tasks || [],
        });
        for (const r of res.dirtyRegions) dirty.add(r);
      }
    }

    if (needsActiveModule) dirty.add('panel');
    if (dirty.size > 0) {
      setPendingUpdateHint(false);
      await appRenderer.schedule(dirty, { immediate: true });
    }
  } finally {
    sseDeltaInFlight = false;
    if (pendingSseTaskIds.size > 0 || pendingSseNeedsActiveSlice || pendingSseNeedsActiveModule) {
      scheduleSseDeltaFlush(350);
    }
  }
}

function scheduleBackgroundRefresh(delayMs = 500) {
  if (sseRefreshTimer) return;
  sseRefreshTimer = setTimeout(() => {
    sseRefreshTimer = null;
    // Defer background DOM refresh while the user is composing Chinese/CJK IME or actively
    // typing/selecting inside any dynamically re-rendered view (Board, Approval Inbox, Memory,
    // Session forms, Inspector tabs, modals) so live SSE updates never destroy focus or keystrokes.
    if (isGlobalBackgroundRefreshPaused()) {
      onGlobalEditingIdle(() => scheduleBackgroundRefresh(250));
      return;
    }
    void refreshAll({ includeBackgroundShards: false });
  }, delayMs);
}

async function refreshAll({ includeBackgroundShards = true } = {}) {
  if (refreshInFlight) {
    refreshQueued = true;
    return;
  }
  refreshInFlight = true;
  const refreshStartEpoch = Number(state.navEpoch || 0);
  try {
    let wsRes;
    try {
      wsRes = await apiClient.getWorkspaces();
    } catch (err) {
      if (state.activeNodeId || getDaemonBaseUrl()) {
        state.activeNodeId = null;
        setActiveRouteBaseUrl('');
        setDaemonBaseUrl('');
        wsRes = await apiClient.getWorkspaces();
      } else {
        throw err;
      }
    }
    state.globalProjects = wsRes.globalProjects || [];
    state.workspaces = wsRes.workspaces || [];
    if (!state.activeNodeId) {
      state.localGlobalProjects = state.globalProjects;
      state.localWorkspaces = state.workspaces;
    } else {
      const prevSnap = state.remoteNodeSnapshots[state.activeNodeId] || {};
      state.remoteNodeSnapshots[state.activeNodeId] = {
        ...prevSnap,
        globalProjects: state.globalProjects,
        workspaces: state.workspaces,
      };
      const anchorWs = await apiClient.getAnchorWorkspaces().catch(() => null);
      if (anchorWs) {
        state.localGlobalProjects = anchorWs.globalProjects || [];
        state.localWorkspaces = anchorWs.workspaces || [];
      }
    }
    const sel = findCurrentSelection();
    if (!state.agentKey && sel.agent) state.agentKey = sel.agent.key;
    if (!state.projId && sel.proj) state.projId = sel.proj.id;

    // Stage 1 (Critical First-Paint Slice, table-driven via UI_MODULE_LOAD_TABLE):
    // Fetch ONLY active tasks slice + liveness (+ current chat if viewing Session) so mobile paints immediately
    // without downloading 1,500+ historical completed tasks.
    const fetchedAgentKey = state.agentKey;
    const loadSpec = resolveActiveModuleLoadSpec({
      viewMode: state.viewMode,
      activePanel: state.activePanel,
    });
    const [chatRes, liveRes, snapRes] = await Promise.all([
      loadSpec.fetchChatHistory
        ? apiClient.getChatHistory(fetchedAgentKey, { activeTasksOnly: true, taskLimit: 60 })
        : Promise.resolve(null),
      apiClient.getLiveness(),
      apiClient.getStateSnapshot({ activeLimit: loadSpec.taskLimit }),
    ]);
    // Discard stale in-flight response if the user switched project/agent while fetching
    if (Number(state.navEpoch || 0) !== refreshStartEpoch || state.agentKey !== fetchedAgentKey) {
      refreshQueued = true;
      return;
    }
    const activeTasksList = snapRes?.ok && Array.isArray(snapRes.activeTasks)
      ? snapRes.activeTasks
      : (await apiClient.getTasks({ statusGroup: loadSpec.taskStatusGroup, limit: loadSpec.taskLimit })).tasks || [];
    commitUiStateDelta(state, 'liveness_sync', {
      liveness: liveRes,
      projection: snapRes?.projection || liveRes?.projection || null,
      tasksVersion: Number(snapRes?.tasksVersion || liveRes?.tasksVersion || 0),
    });
    commitUiStateDelta(state, 'state_snapshot', {
      activeTasks: activeTasksList,
      projection: snapRes?.projection || liveRes?.projection || null,
      tasksVersion: Number(snapRes?.tasksVersion || liveRes?.tasksVersion || 0),
    });
    if (chatRes) {
      commitUiStateDelta(state, 'chat_delta', {
        messages: chatRes.messages || [],
        tasks: chatRes.tasks || [],
      });
    }
    if (state.activeNodeId) {
      state.remoteNodeSnapshots[state.activeNodeId] = {
        globalProjects: state.globalProjects,
        workspaces: state.workspaces,
        tasks: state.allTasks,
        updatedAt: Date.now(),
      };
    }
    syncStartupGateModal(liveRes?.startupGate);
    if (els.turboModeBtn) {
      const isTurbo = state.runtimeMode === 'turbo';
      els.turboModeBtn.classList.toggle('active', isTurbo);
      els.turboModeBtn.textContent = isTurbo ? 'Turbo' : '手动确认';
    }
    if (els.debugToggleBtn) els.debugToggleBtn.textContent = `Debug：${state.debug ? '开' : '关'}`;
    // Hydrate non-sensitive cached account summary BEFORE first sidebar paint so desktop/mobile
    // never flash "账号未登录 / Daemon 未连接" while async status fetches are in flight.
    if (!state.ztermInfo) {
      try {
        const cachedRaw = localStorage.getItem('ha_cached_zterm_info_v1');
        if (cachedRaw) {
          const parsed = JSON.parse(cachedRaw);
          if (parsed && typeof parsed === 'object') state.ztermInfo = parsed;
        }
      } catch { /* ignore storage errors */ }
    }
    await appRenderer.schedule(['sidebar', 'main', 'panel'], { immediate: true });

    if (!includeBackgroundShards) {
      setPendingUpdateHint(false);
      return;
    }

    // Stage 2 (Deferred Background Shards): load provider status, 119KB memory badges, and remote cluster nodes
    // asynchronously AFTER first paint so mobile cold-start is never blocked by slow/heavy endpoints.
    const shardAgentKey = state.agentKey;
    void Promise.all([
      apiClient.getRuntimeStatus().catch(() => null),
      apiClient.getChatQueue(shardAgentKey).catch(() => null),
      apiClient.getProviders().catch(() => null),
    ]).then(([rtStatusRes, queueRes, providersRes]) => {
      if (providersRes?.subagentDefaults && typeof providersRes.subagentDefaults === 'object') {
        state.roleRouting = providersRes.subagentDefaults;
      }
      if (rtStatusRes) syncProviderSelector(rtStatusRes);
      else if (providersRes) syncProviderSelector();
      if (queueRes) {
        state.queuedPrompts = Array.isArray(queueRes.items) ? queueRes.items : [];
        if (queueRes.busyInputMode) state.busyInputMode = queueRes.busyInputMode;
        const { agent: curAgent } = findCurrentSelection();
        if (state.viewMode === 'agent' && curAgent) {
          renderChat(curAgent, { chatFeedEl: els.chatFeedEl, activeTasksEl: els.activeTasksEl });
        }
      }
    });

    // Fast shard: fetch ZTerm account status & cluster role independently of slow remote node probes
    // so the sidebar login card updates immediately and never gets blocked by remote timeouts or clobbered to null.
    void Promise.all([
      apiClient.getZTermMachines().catch(() => null),
      apiClient.getClusterStatus().catch(() => null),
    ]).then(([ztermRes, clusterRes]) => {
      let changed = false;
      if (ztermRes) {
        state.ztermInfo = ztermRes;
        changed = true;
        try {
          localStorage.setItem('ha_cached_zterm_info_v1', JSON.stringify({
            loggedIn: Boolean(ztermRes.loggedIn),
            daemonAvailable: Boolean(ztermRes.daemonAvailable),
            user: ztermRes.user?.username ? { username: ztermRes.user.username } : null,
            machines: Array.isArray(ztermRes.machines)
              ? ztermRes.machines.map((m) => ({ hasHumanAgent: Boolean(m.hasHumanAgent), online: Boolean(m.online) }))
              : [],
          }));
        } catch { /* ignore storage errors */ }
      }
      if (clusterRes) {
        state.clusterStatus = clusterRes;
        changed = true;
      }
      if (changed) {
        renderSidebar(els.globalProjListEl, els.workspaceTreeEl);
      }
    });

    void Promise.all([
      apiClient.getMemoryPending().catch(() => null),
      nodePool.discoverNodes().catch(() => []),
    ]).then(([memPendingRes, clusterNodes]) => {
      const memItems = Array.isArray(memPendingRes?.items)
        ? memPendingRes.items
        : (Array.isArray(memPendingRes?.grouped) ? memPendingRes.grouped.flatMap((g) => (Array.isArray(g.items) ? g.items : [])) : []);
      const defaultGlobalProjId = state.globalProjects?.[0]?.id || 'global';
      const memByProj = new Map();
      let globalMemCount = 0;
      for (const item of memItems) {
        if (item?.scope !== 'project_memory' || !item?.projectId || item.projectId === defaultGlobalProjId) globalMemCount += 1;
        else memByProj.set(item.projectId, (memByProj.get(item.projectId) || 0) + 1);
      }
      Object.assign(state, {
        clusterNodes: Array.isArray(clusterNodes) ? clusterNodes : [],
        pendingMemoryTotal: globalMemCount,
        pendingMemoryByProject: memByProj,
      });
      setPendingUpdateHint(false);
      renderSidebar(els.globalProjListEl, els.workspaceTreeEl);
      if (state.expandedRemoteNodes?.size > 0) {
        for (const nid of state.expandedRemoteNodes) {
          if (!state.remoteNodeSnapshots?.[nid]) {
            void refreshRemoteNodeSnapshot(nid);
          }
        }
      }
    });
  } catch (err) {
    if (els.livenessBadgeEl) els.livenessBadgeEl.textContent = `连接异常: ${err?.message || err}`;
  } finally {
    refreshInFlight = false;
    if (refreshQueued) {
      refreshQueued = false;
      const delayMs = Number(state.navEpoch || 0) !== refreshStartEpoch ? 10 : 450;
      scheduleBackgroundRefresh(delayMs);
    }
  }
}

setInterval(() => {
  if (document.hidden) return;
  for (const el of document.querySelectorAll('.live-timer[data-started-at]')) {
    const ts = el.getAttribute('data-started-at');
    if (ts) el.textContent = formatElapsed(ts);
  }
  tickLiveActivityTimers();
}, 200);

const remoteSnapshotInFlight = new Set();

async function refreshRemoteNodeSnapshot(nodeId, { forceLoading = false } = {}) {
  const id = String(nodeId || '').trim();
  if (!id || remoteSnapshotInFlight.has(id)) return;
  remoteSnapshotInFlight.add(id);
  const prev = state.remoteNodeSnapshots[id];
  const hasPrevData = Boolean(prev && (Array.isArray(prev.workspaces) || Array.isArray(prev.globalProjects)));
  if (forceLoading || !hasPrevData) {
    state.remoteNodeSnapshots[id] = { loading: true };
    renderSidebar(els.globalProjListEl, els.workspaceTreeEl);
  }
  try {
    const [wsRes, tasksRes] = await Promise.all([
      nodePool.requestNode(id, '/api/workspaces'),
      nodePool.requestNode(id, '/api/tasks?statusGroup=active&limit=120').catch(() => ({ tasks: [] })),
    ]);
    state.remoteNodeSnapshots[id] = {
      globalProjects: wsRes?.globalProjects || [],
      workspaces: wsRes?.workspaces || [],
      tasks: Array.isArray(tasksRes?.tasks) ? tasksRes.tasks : [],
      updatedAt: Date.now(),
    };
  } catch (err) {
    const msg = err?.message || '远端不可达';
    if (hasPrevData) {
      state.remoteNodeSnapshots[id] = { ...prev, staleError: msg };
    } else {
      state.remoteNodeSnapshots[id] = { error: msg };
    }
  } finally {
    remoteSnapshotInFlight.delete(id);
    renderSidebar(els.globalProjListEl, els.workspaceTreeEl);
  }
}

async function refreshExpandedRemoteNodes({ excludeActive = false } = {}) {
  const targets = new Set(state.expandedRemoteNodes || []);
  if (!excludeActive && state.activeNodeId) targets.add(state.activeNodeId);
  if (excludeActive && state.activeNodeId) targets.delete(state.activeNodeId);
  if (targets.size === 0) return;
  await Promise.allSettled(
    Array.from(targets).map((nodeId) => refreshRemoteNodeSnapshot(nodeId)),
  );
}

registerDomEvents({
  els,
  nodePool,
  refreshAll,
  refreshRemoteNodeSnapshot,
  renderView,
  renderSidebar: () => renderSidebar(els.globalProjListEl, els.workspaceTreeEl),
  renderChat: (agent) => renderChat(agent, { chatFeedEl: els.chatFeedEl, activeTasksEl: els.activeTasksEl }),
  renderTaskPills: () => renderTaskPills(els.taskPillBarEl),
  openPanel: (kind, taskId) => lazyOpenPanel(kind, taskId, els),
  closePanel: () => lazyClosePanel(els),
});

const manualRefreshBtn = document.getElementById('manual-refresh-btn');
const setPendingUpdateHint = (hasNewData) => {
  if (!manualRefreshBtn) return;
  manualRefreshBtn.classList.toggle('has-pending-updates', Boolean(hasNewData));
};
manualRefreshBtn?.addEventListener('click', async () => {
  setPendingUpdateHint(false);
  if (manualRefreshBtn) {
    manualRefreshBtn.disabled = true;
    manualRefreshBtn.textContent = '刷新中…';
  }
  try {
    await refreshAll();
  } finally {
    if (manualRefreshBtn) {
      manualRefreshBtn.disabled = false;
      manualRefreshBtn.textContent = '↻ 刷新';
    }
  }
});

const sse = apiClient.openEventStream('/api/events');
sse.addEventListener('snapshot', () => {
  if (!document.hidden) {
    pendingSseNeedsActiveSlice = true;
    scheduleSseDeltaFlush(400);
  }
});
sse.addEventListener('update', (ev) => {
  if (!document.hidden) setPendingUpdateHint(true);
  if (!ev?.data) return;
  try {
    const parsed = JSON.parse(ev.data);
    const kind = String(parsed?.kind || '');
    const deltaAction = resolveSseDeltaAction(kind);
    if (!document.hidden && deltaAction) {
      if (deltaAction === 'patch_task') {
        const tid = String(parsed?.data?.taskId || parsed?.taskId || '').trim();
        if (tid) pendingSseTaskIds.add(tid);
        else pendingSseNeedsActiveSlice = true;
        scheduleSseDeltaFlush(350);
      } else if (deltaAction === 'refresh_active_module') {
        pendingSseNeedsActiveSlice = true;
        pendingSseNeedsActiveModule = true;
        scheduleSseDeltaFlush(450);
      }
    }
    if (kind === 'providers.updated') {
      window.dispatchEvent(new CustomEvent('ha:providers-updated', { detail: parsed?.data || {} }));
    }
    if (kind === 'daemon.update_ready') {
      window.dispatchEvent(new CustomEvent('ha:daemon-update-ready', { detail: parsed?.data || {} }));
    }
    if (kind === 'vault.credential_required' && parsed?.data) {
      const payload = parsed.data;
      void lazyOpenVaultModal({
        deviceKey: payload.deviceKey || '',
        machineName: payload.machineName || '',
        username: payload.username || '',
        credentialKind: payload.credentialKind || 'sudo',
        reason: payload.reason || '',
        screenshotDataUrl: payload.screenshotDataUrl || '',
        onSaved: () => { void refreshAll(); },
      });
    }
  } catch { /* ignore non-JSON SSE update */ }
});
let lastSseAuthProbeAt = 0;
configureRemoteAuthModal({
  getToken: () => getDaemonToken(),
  onRetry: () => { void refreshAll(); },
  onSaveToken: (tok) => {
    setDaemonToken(tok);
    void refreshAll();
  },
});
sse.onerror = () => {
  els.livenessBadgeEl.textContent = '重连中';
  const now = Date.now();
  if (now - lastSseAuthProbeAt >= 10_000) {
    lastSseAuthProbeAt = now;
    void apiClient.getRuntimeStatus().catch(() => {});
  }
};
const flushPendingRejectionsOnLeave = () => {
  if (!state.hasUnflushedMemoryRejections) return;
  state.hasUnflushedMemoryRejections = false;
  if (typeof navigator !== 'undefined' && typeof navigator.sendBeacon === 'function') {
    navigator.sendBeacon(buildDaemonUrl('/api/memory/rejection-reflection/flush'));
  } else {
    void apiClient.flushMemoryRejectionReflection();
  }
};
document.addEventListener('visibilitychange', () => {
  if (document.visibilityState === 'hidden') {
    flushPendingRejectionsOnLeave();
  }
});
window.addEventListener('pagehide', flushPendingRejectionsOnLeave);
window.addEventListener('beforeunload', () => {
  flushPendingRejectionsOnLeave();
  sse.close();
});

void refreshAll().then(async () => {
  const params = new URLSearchParams(window.location.search || '');
  const hasSetupParam = params.get('setup') === 'permissions';
  const isRemoteUiOnly = Boolean(window.__HA_CLIENT_BOOTSTRAP__?.capabilities?.remoteUiOnly);
  // Remote mobile clients (e.g. Android) should open directly on CEO without popping up host macOS TCC setup.
  if (!hasSetupParam && isRemoteUiOnly) return;
  const perms = await apiClient.getDaemonPermissions().catch(() => null);
  const pendingRequiredCount = Array.isArray(perms?.items)
    ? perms.items.filter((it) => it?.required && it?.status !== 'granted').length
    : (perms?.pendingSystemCount || 0);
  // Never pop up the permissions modal once all required permissions are already granted,
  // even if `?setup=permissions` remained in the browser address bar.
  if (pendingRequiredCount === 0) {
    if (hasSetupParam && typeof window.history?.replaceState === 'function') {
      params.delete('setup');
      const qs = params.toString();
      const cleanUrl = `${window.location.pathname}${qs ? `?${qs}` : ''}${window.location.hash || ''}`;
      window.history.replaceState(null, '', cleanUrl);
    }
    return;
  }
  // Never stack the Settings permissions modal on top of the global startup-gate modal.
  if (document.getElementById('startup-gate-modal')) return;
  if (hasSetupParam || (perms && !perms.setupCompleted)) {
    void lazyOpenSettingsModal({ tab: 'permissions', initialPerms: perms, onChanged: refreshAll });
  }
});

// Unified click-to-expand toggle for all 2-line clamped card previews across Board/Bug/Ticket/Inbox/Patrol.
document.addEventListener('click', (ev) => {
  const clampEl = ev.target?.closest?.('.card-clamp-2');
  if (!clampEl) return;
  if (ev.target?.closest?.('a, button, input, textarea, select')) return;
  clampEl.classList.toggle('is-expanded');
});

function syncStartupGateModal(gate) {
  const existing = document.getElementById('startup-gate-modal');
  if (!gate || !gate.paused) {
    if (existing) existing.remove();
    return;
  }
  const reasonText = gate.reason
    || `检测到 ${gate.windowMinutes || 5} 分钟内连续重启 ${gate.recentRestarts || 10} 次，为防止重启风暴已暂停自动推理。是否继续推理？`;
  const pendingCount = Array.isArray(gate.pendingTaskIds) ? gate.pendingTaskIds.length : 0;
  if (existing) {
    const descEl = existing.querySelector('.startup-gate-desc');
    if (descEl && descEl.textContent !== reasonText) descEl.textContent = reasonText;
    return;
  }
  const overlay = document.createElement('div');
  overlay.id = 'startup-gate-modal';
  overlay.className = 'modal-overlay';
  overlay.style.cssText = 'position:fixed;inset:0;z-index:9999;background:rgba(0,0,0,0.68);display:flex;align-items:center;justify-content:center;padding:16px;';
  overlay.innerHTML = `
    <div class="ws-modal-dialog" style="max-width:480px;width:100%;padding:20px;gap:14px;">
      <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
        <h3 style="margin:0;font-size:16px;color:#fbbf24;">检测到频繁重启 · 是否继续推理？</h3>
        <span class="inbox-count-pill">待恢复 ${pendingCount} 项</span>
      </div>
      <div class="startup-gate-desc" style="font-size:13.5px;line-height:1.6;color:var(--text);"></div>
      <div class="startup-gate-err" style="display:none;font-size:12px;color:#f87171;"></div>
      <div style="display:flex;justify-content:flex-end;gap:10px;margin-top:4px;">
        <button type="button" class="subtle-btn" data-startup-gate-choice="pause">暂不推理（保持空闲）</button>
        <button type="button" class="send-btn" data-startup-gate-choice="resume">继续推理</button>
      </div>
    </div>
  `;
  overlay.querySelector('.startup-gate-desc').textContent = reasonText;
  overlay.addEventListener('click', async (ev) => {
    const btn = ev.target.closest('button[data-startup-gate-choice]');
    if (!btn) return;
    const allow = btn.getAttribute('data-startup-gate-choice') === 'resume';
    const pauseBtn = overlay.querySelector('button[data-startup-gate-choice="pause"]');
    const resumeBtn = overlay.querySelector('button[data-startup-gate-choice="resume"]');
    const errEl = overlay.querySelector('.startup-gate-err');
    if (errEl) {
      errEl.style.display = 'none';
      errEl.textContent = '';
    }
    for (const b of overlay.querySelectorAll('button')) b.disabled = true;
    btn.textContent = allow ? '正在恢复推理...' : '保持空闲中...';
    try {
      await apiClient.resolveStartupGate(allow);
      overlay.remove();
      void refreshAll();
    } catch (err) {
      const latest = await apiClient.getStartupGate().catch(() => null);
      if (latest && latest.gate && !latest.gate.paused) {
        overlay.remove();
        void refreshAll();
        return;
      }
      if (pauseBtn) { pauseBtn.disabled = false; pauseBtn.textContent = '暂不推理（保持空闲）'; }
      if (resumeBtn) { resumeBtn.disabled = false; resumeBtn.textContent = '继续推理'; }
      if (errEl) {
        errEl.textContent = `恢复请求超时或失败：${err?.message || err}，请重试。`;
        errEl.style.display = 'block';
      }
    }
  });
  document.body.appendChild(overlay);
}
