/**
 * App composition layer: thin table-driven root DOM wiring, view router, and runtime boot.
 * Delegates view routing to OVERVIEW_VIEW_ROUTE_TABLE / UI_VIEW_SHELL_TABLE and sync to runtime-sync.js.
 */

import {
  abortInFlightNavigationReads,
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
  applyUiNavTransition,
  hydrateUiRoutesFromBackend,
  resolveUiViewShell,
  resolveOverviewViewRoute,
} from './operators/ui-route-table.js';
import { createSingleExitRenderer } from './operators/ui-state-dag.js';
import { createRuntimeSyncController } from './operators/runtime-sync.js';
import { createNodePool } from './api/node-pool.js';
import { state, findCurrentSelection } from './state/store.js';
import { renderSidebar } from './views/sidebar-view.js';
import { computeStatusSnapshot, selectAgentStatus } from './operators/status-selector.js';
import {
  refreshFocusedTaskJournalStream,
  renderChat,
  renderTaskPills,
  syncProviderSelector,
} from './views/session-view.js';
import { registerDomEvents } from './dom-events.js';
import { installMobileSelectSheet } from './components/mobile-select-sheet.js';
import { syncStartupGateModal } from './components/startup-gate-modal.js';
import { initOtaUpdater } from './operators/ota-updater.js';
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
const lazyRenderDebugPane = async (...args) => (await loadChunk('./views/debug-pane.js')).renderDebugPane(...args);
const lazyOpenSettingsModal = async (...args) => (await loadChunk('./components/settings-modal.js')).openSettingsModal(...args);
const lazyOpenVaultModal = async (...args) => (await loadChunk('./components/vault-modal.js')).openVaultModal(...args);

window.__HA_APP_BOOTED__ = true;
void apiClient.getUiSchema().then((schema) => {
  if (schema?.ok) {
    hydrateUiSchemaFromBackend(schema);
    hydrateUiRoutesFromBackend(schema);
  }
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

function showOverviewShell(hideAgentControls = true, toggleBtnLabel = null) {
  els.toggleRuntimeBtn.classList.toggle('hidden', hideAgentControls);
  if (toggleBtnLabel) els.toggleRuntimeBtn.textContent = toggleBtnLabel;
  for (const b of document.querySelectorAll('.tool-tab')) b.classList.toggle('hidden', hideAgentControls);
  els.debugBarEl.classList.add('hidden');
  els.debugPaneEl?.classList.add('hidden');
  els.agentSessionEl.classList.add('hidden');
  els.agentTabPanelEl?.classList.add('hidden');
  els.projectOverviewEl.classList.remove('hidden');
}

let runtimeSync = null;

function renderView() {
  if (state.viewMode !== 'memory-approvals' && state.hasUnflushedMemoryRejections) {
    state.hasUnflushedMemoryRejections = false;
    void apiClient.flushMemoryRejectionReflection();
  }
  const { ws, proj, agent } = findCurrentSelection();
  if (proj && !state.projId) state.projId = proj.id;
  if (agent && !state.agentKey) state.agentKey = agent.key;
  const cwd = ws ? ws.cwd : (proj?.cwd || '');

  const overviewRoute = resolveOverviewViewRoute({
    state, ws, proj, cwd,
    containerEl: els.projectOverviewEl,
    refreshAll: (...a) => runtimeSync.refreshAll(...a),
  });
  if (overviewRoute) {
    const hdr = overviewRoute.resolveHeader({ state, ws, proj, cwd });
    els.headerTitleEl.textContent = hdr.title;
    els.livenessBadgeEl.textContent = hdr.badge;
    els.headerCwdEl.textContent = hdr.cwd;
    showOverviewShell(overviewRoute.hideAgentControls, overviewRoute.toggleBtnLabel);
    const args = overviewRoute.resolveArgs({
      state, proj, containerEl: els.projectOverviewEl,
      refreshAll: (...a) => runtimeSync.refreshAll(...a),
    });
    void loadChunk(overviewRoute.moduleSpec).then((m) => m[overviewRoute.exportName](...args));
    return;
  }

  for (const b of document.querySelectorAll('.tool-tab')) b.classList.remove('hidden');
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
  document.getElementById('steer-btn')?.classList.toggle('hidden', !hasRunning);
  const busyBtn = document.getElementById('busy-input-mode-btn');
  if (busyBtn) {
    const isSteer = state.busyInputMode === 'steer';
    busyBtn.textContent = isSteer ? '直转 Steer' : '排队 Q';
    busyBtn.classList.toggle('active-mode', isSteer);
  }
  els.chatForm?.classList.toggle('hidden', !shell.showComposer);
  const roBar = document.getElementById('non-explicit-readonly-bar');
  roBar?.classList.toggle('hidden', !shell.showReadonlyBar);

  if (agent) {
    const scopeLabel = state.scopeType === 'global'
      ? (proj?.name || '全局总控处理中心')
      : (ws?.name || String(proj?.name || 'Workspace').replace(/\s*项目$/, ''));
    els.headerTitleEl.textContent = state.activePanel === 'board' ? `${scopeLabel} · Board` : `${scopeLabel} / ${agent.name}`;
    els.headerCwdEl.textContent = cwd ? `路径：${cwd}` : '';
    const statusSnap = computeStatusSnapshot(state.allTasks, state.globalProjects, state.workspaces, state.authoritativeProjection);
    const agentStatus = selectAgentStatus(statusSnap, agent);
    els.livenessBadgeEl.textContent = `Runtime：${agentStatus.headerLabel} · 巡检：${agent.patrol?.intervalMinutes ?? 20} 分钟`;
    if (roBar && !isUserInputAllowed) {
      const roText = document.getElementById('non-explicit-readonly-text');
      const jumpBtn = document.getElementById('jump-back-explicit-btn');
      const explicitAgent = (proj?.agents || []).find((a) => a.role === 'ceo' || a.role === 'explicit');
      if (roText) roText.textContent = `只读观测视图 · 所有对话入口统一由 ${explicitAgent?.name || '显式 Agent'} 承接`;
      if (jumpBtn && explicitAgent) {
        jumpBtn.onclick = () => {
          abortInFlightNavigationReads();
          applyUiNavTransition(state, 'select_agent', {
            agentKey: explicitAgent.key,
            projId: proj?.id || state.projId,
            scopeType: state.scopeType,
            keepRemoteNode: Boolean(state.activeNodeId),
          });
          void appRenderer.schedule(['sidebar', 'main', 'panel'], { immediate: true });
          void runtimeSync.refreshAll();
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

runtimeSync = createRuntimeSyncController({
  apiClient,
  buildDaemonUrl,
  getDaemonBaseUrl,
  getDaemonToken,
  setDaemonBaseUrl,
  setDaemonToken,
  setActiveRouteBaseUrl,
  configureRemoteAuthModal,
  state,
  findCurrentSelection,
  nodePool,
  els,
  appRenderer,
  syncProviderSelector,
  renderChat: (agent) => renderChat(agent, { chatFeedEl: els.chatFeedEl, activeTasksEl: els.activeTasksEl }),
  refreshLiveJournal: refreshFocusedTaskJournalStream,
  syncStartupGateModal,
  openVaultModal: lazyOpenVaultModal,
  openSettingsModal: lazyOpenSettingsModal,
});

registerDomEvents({
  els,
  nodePool,
  refreshAll: runtimeSync.refreshAll,
  refreshRemoteNodeSnapshot: runtimeSync.refreshRemoteNodeSnapshot,
  renderView: () => { void appRenderer.schedule(['main'], { immediate: true }); },
  renderSidebar: () => { void appRenderer.schedule(['sidebar'], { immediate: true }); },
  renderPanel: () => { void appRenderer.schedule(['panel'], { immediate: true }); },
  renderChat: (agent) => renderChat(agent, { chatFeedEl: els.chatFeedEl, activeTasksEl: els.activeTasksEl }),
  renderTaskPills: () => renderTaskPills(els.taskPillBarEl),
  openPanel: (kind, taskId) => lazyOpenPanel(kind, taskId, els),
  closePanel: () => lazyClosePanel(els),
});

document.addEventListener('click', (ev) => {
  const clampEl = ev.target?.closest?.('.card-clamp-2');
  if (clampEl && !ev.target?.closest?.('a, button, input, textarea, select')) {
    clampEl.classList.toggle('is-expanded');
  }
});

runtimeSync.start();
