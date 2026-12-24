/**
 * App composition layer: thin table-driven root DOM wiring, view router, and runtime boot.
 * Delegates view routing to OVERVIEW_VIEW_ROUTE_TABLE / UI_VIEW_SHELL_TABLE and sync to runtime-sync.js.
 */

import { resolveBusyInputSecondaryAction } from './operators/composer-submit-chips.js';
import {
  abortInFlightNavigationReads,
  apiClient,
  buildDaemonUrl,
  getDaemonBaseUrl,
  getDaemonToken,
  setDaemonBaseUrl,
  setDaemonToken,
  resolveReachableDaemonBase,
  setActiveRouteBaseUrl,
} from './api/client.js';
import { configureRemoteAuthModal } from './operators/remote-auth-guard.js';
import {
  applyUiNavTransition,
  hydrateUiRoutesFromBackend,
  resolveOverviewViewRoute,
} from './operators/ui-route-table.js';
import { UiPanelOpenTransitionChip } from './operators/inspector-panel-chips.js';
import { createSingleExitRenderer } from './operators/ui-state-dag.js';
import { createRuntimeSyncController } from './operators/runtime-sync.js';
import { createNodePool } from './api/node-pool.js';
import { state, findCurrentSelection } from './state/store.js';
import { findGlobalCeoEntry, findProjectHubAgent } from './operators/agent-identity.js';
import { renderSidebar } from './views/sidebar-view.js';
import { computeStatusSnapshot, selectAgentStatus } from './operators/status-selector.js';
import {
  refreshFocusedTaskJournalStream,
  renderChat,
  renderComposerContextIndicator,
  renderSessionFilterStrip,
  renderTaskPills,
  syncProjectCenterTabBar,
  syncProviderSelector,
  syncSplitShellVisibility,
} from './views/session-view.js';
import { syncTechMasterModeToggle } from './views/session/composer-bar.js';
import { registerDomEvents } from './dom-events.js';
import { installMobileSelectSheet } from './components/mobile-select-sheet.js';
import { syncStartupGateModal } from './components/startup-gate-modal.js';
import { initOtaUpdater } from './operators/ota-updater.js';
import { applyButtonStyle } from './operators/button-style.js';
import { initCeoFloatingBall } from './components/ceo-floating-ball.js';
import {
  isTaskActiveRun,
  isTaskWaiting,
  isUiStatusSchemaHydrated,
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
applyButtonStyle();
// Backend `/api/system/ui-schema` is the ONLY status/route table source. Until it lands the UI
// renders an explicit loading state (`resolveStatusMeta` -> `loading`) and no task data is
// fetched, so no terminal/approval state is ever fabricated from a local default.
let uiSchemaSettled = false;
const uiSchemaLoadPromise = resolveReachableDaemonBase().then(() => apiClient.getUiSchema()).then((schema) => {
  uiSchemaSettled = true;
  if (!schema?.ok) {
    state.uiSchemaLoadError = 'ui-schema 未返回 ok，状态表未加载';
    return false;
  }
  hydrateUiSchemaFromBackend(schema);
  hydrateUiRoutesFromBackend(schema);
  if (Array.isArray(schema.projectCenterTabs)) state.projectCenterTabs = schema.projectCenterTabs;
  if (schema.memberBusinessStatuses) state.memberBusinessStatuses = schema.memberBusinessStatuses;
  if (schema.memberRuntimeStatuses) state.memberRuntimeStatuses = schema.memberRuntimeStatuses;
  state.uiSchemaLoadError = null;
  if (window.__HA_APP_READY__) {
    try {
      appRenderer.schedule(['sidebar', 'main', 'panel'], { immediate: true });
      if (typeof runtimeSync?.refreshAll === 'function') void runtimeSync.refreshAll();
    } catch (err) {
      console.warn('[boot] late ui-schema render failed', err);
    }
  }
  return true;
}).catch((err) => {
  uiSchemaSettled = true;
  state.uiSchemaLoadError = `ui-schema 加载失败：${String(err?.message || err)}`;
  return false;
});
const uiSchemaReady = Promise.race([
  uiSchemaLoadPromise,
  new Promise((resolve) => setTimeout(() => {
    if (!uiSchemaSettled) {
      state.uiSchemaLoadError = '连接后端超时：加载 ui-schema 超过 4 秒。请检查当前节点/网络，或切换 V2 预览/刷新。';
    }
    resolve(false);
  }, 4000)),
]).then((ok) => {
  if (!ok && state.uiSchemaLoadError) {
    window.__HA_APP_BOOT_ERROR__ = state.uiSchemaLoadError;
    window.__HA_SHOW_BOOT_BANNER__?.(state.uiSchemaLoadError);
  }
  return ok;
});
installMobileSelectSheet();
initOtaUpdater({ buttonEl: document.getElementById('ota-restart-update-btn') });

const $ = (id) => document.getElementById(id);
const els = {
  sidebarEl: $('sidebar'), globalProjListEl: $('global-proj-list'), workspaceTreeEl: $('workspace-tree'),
  headerTitleEl: $('header-title'), headerCwdEl: $('header-cwd'), livenessBadgeEl: $('liveness-badge'),
  toggleRuntimeBtn: $('toggle-runtime-btn'), debugBarEl: $('debug-bar'), debugSummaryEl: $('debug-summary'),
  debugPaneEl: $('debug-pane'), taskPillBarEl: $('task-pill-bar'), debugToggleBtn: $('debug-toggle-btn'),
  projectOverviewEl: $('project-overview'), workspaceSplitEl: $('workspace-split'),
  agentTabPanelEl: $('agent-tab-panel'), tabPanelTitleEl: $('tab-panel-title'),
  tabPanelContentEl: $('tab-panel-content'), agentSessionEl: $('agent-session'), chatFeedEl: $('chat-feed'),
  activeTasksEl: $('active-tasks'), chatForm: $('chat-form'), chatInput: $('chat-input'),
  turboModeBtn: $('turbo-mode-btn'), sidePanelEl: $('side-panel'), panelTitleEl: $('panel-title'), panelContentEl: $('panel-content'),
};

const nodePool = createNodePool();

function showOverviewShell(hideAgentControls = true, toggleBtnLabel = null) {
  els.toggleRuntimeBtn.classList.toggle('hidden', hideAgentControls);
  if (toggleBtnLabel) els.toggleRuntimeBtn.textContent = toggleBtnLabel;
  for (const b of document.querySelectorAll('.tool-tab')) b.classList.toggle('hidden', hideAgentControls);
  document.getElementById('pc-more-wrap')?.classList.toggle('hidden', hideAgentControls);
  document.getElementById('task-pill-bar')?.classList.toggle('hidden', hideAgentControls);
  els.debugBarEl.classList.add('hidden');
  els.debugPaneEl?.classList.add('hidden');
  els.headerCwdEl?.classList.add('hidden');
  for (const el of document.querySelectorAll('.corner-bottom')) el.classList.add('hidden');
  els.workspaceSplitEl?.classList.add('hidden');
  els.agentSessionEl.classList.add('hidden');
  els.agentTabPanelEl?.classList.add('hidden');
  els.projectOverviewEl.classList.remove('hidden');
}

let runtimeSync = null;
let ceoFab = null;

function renderView() {
  // Fail-visible status-table state: never let a missing/!ok `ui-schema` hide behind silent defaults.
  if (state.uiSchemaLoadError) {
    els.livenessBadgeEl.textContent = '状态表未加载';
    els.livenessBadgeEl.title = state.uiSchemaLoadError;
  } else if (!isUiStatusSchemaHydrated()) {
    els.livenessBadgeEl.textContent = '状态表加载中…';
    els.livenessBadgeEl.title = '等待 GET /api/system/ui-schema 返回后端状态投影';
  }
  if (state.viewMode !== 'memory-approvals' && state.hasUnflushedMemoryRejections) {
    state.hasUnflushedMemoryRejections = false;
    void apiClient.flushMemoryRejectionReflection();
  }
  const { ws, proj, agent } = findCurrentSelection();
  if (proj && !state.projId) state.projId = proj.id;
  if (agent && !state.agentKey) state.agentKey = agent.key;
  const cwd = ws ? ws.cwd : (proj?.cwd || '');

  const rerunBannerEl = document.getElementById('rerun-banner');
  if (rerunBannerEl) {
    const activeRerunSeq = state.rerunFromSeq ?? state.rerunSeq;
    const showRerun = Boolean(activeRerunSeq && state.rerunAgentKey && state.rerunAgentKey === state.agentKey);
    rerunBannerEl.classList.toggle('hidden', !showRerun);
  }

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
    try { ceoFab?.sync(); } catch (err) { console.warn('[ceo-fab] sync failed:', err); }
    return;
  }

  for (const b of document.querySelectorAll('.tool-tab')) b.classList.remove('hidden');
  els.toggleRuntimeBtn.classList.add('hidden');
  const shell = syncSplitShellVisibility(els);
  const isUserInputAllowed = Boolean(shell?.showComposer);
  const secondaryAction = resolveBusyInputSecondaryAction(state.busyInputMode);
  const steerBtn = document.getElementById('steer-btn');
  if (steerBtn) {
    steerBtn.classList.toggle('hidden', !isUserInputAllowed);
    steerBtn.textContent = secondaryAction.secondaryLabel;
    steerBtn.title = secondaryAction.secondaryTitle;
    steerBtn.dataset.altSubmitTrigger = secondaryAction.secondaryTrigger;
  }
  const sendBtn = document.getElementById('send-btn');
  if (sendBtn) {
    sendBtn.title = secondaryAction.sendTitle;
  }
  const busyBtn = document.getElementById('busy-input-mode-btn');
  if (busyBtn) {
    const isSteer = state.busyInputMode === 'steer';
    busyBtn.textContent = isSteer ? '直转 Steer' : '排队 Q';
    busyBtn.classList.toggle('active-mode', isSteer);
  }
  const roBar = document.getElementById('non-explicit-readonly-bar');

  if (agent) {
    const scopeLabel = state.scopeType === 'global'
      ? (proj?.name || '全局总控处理中心')
      : (ws?.name || String(proj?.name || 'Workspace').replace(/\s*项目$/, ''));
    els.headerTitleEl.textContent = `${scopeLabel} / ${agent.name}`;
    els.headerCwdEl.textContent = cwd ? `路径：${cwd}` : '';
    const statusSnap = computeStatusSnapshot(state.allTasks, state.globalProjects, state.workspaces, state.authoritativeProjection);
    const agentStatus = selectAgentStatus(statusSnap, agent);
    els.livenessBadgeEl.textContent = agentStatus.headerLabel;
    els.livenessBadgeEl.title = `Runtime：${agentStatus.headerLabel} · 巡检：${agent.patrol?.intervalMinutes ?? 20} 分钟`;
    if (roBar && !isUserInputAllowed) {
      const roText = document.getElementById('non-explicit-readonly-text');
      const jumpBtn = document.getElementById('jump-back-explicit-btn');
      const explicitAgent = findProjectHubAgent(proj);
      if (roText) roText.textContent = `只读观测视图 · 所有对话入口统一由 ${explicitAgent?.name || '交互 Agent'} 承接`;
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
  els.debugBarEl.classList.toggle('hidden', !state.debug || !shell?.showAgentSession);
  const hideDebugForSplit = shell.showTabPanel && window.innerWidth < 1680;
  const hideDebugForOverlay = Boolean(els.sidePanelEl && !els.sidePanelEl.classList.contains('hidden'));
  els.debugPaneEl?.classList.toggle(
    'hidden',
    !state.debug || hideDebugForSplit || hideDebugForOverlay || state.activePanel === 'trace' || state.activePanel === 'context' || state.activePanel === 'comm',
  );
  document.getElementById('debug-resizer')?.classList.toggle('hidden', Boolean(els.debugPaneEl?.classList.contains('hidden')));
  els.debugPaneEl?.classList.toggle('collapsed', Boolean(state.debugCollapsed));
  if (els.debugToggleBtn) els.debugToggleBtn.textContent = state.debug ? 'Debug：开' : '打开 Debug';
  syncProviderSelector();
  syncTechMasterModeToggle(agent);
  if (shell?.showAgentSession) {
    renderSessionFilterStrip(document.getElementById('session-filter-strip'));
    renderChat(agent, { chatFeedEl: els.chatFeedEl, activeTasksEl: els.activeTasksEl });
    renderTaskPills(els.taskPillBarEl);
  }
  if (state.debug && agent && window.innerWidth > 960 && !els.debugPaneEl?.classList.contains('hidden')) {
    void lazyRenderDebugPane(els.debugPaneEl, agent, state.selectedTaskId);
  }
  try { ceoFab?.sync(); } catch (err) { console.warn('[ceo-fab] sync failed:', err); }
}

const appRenderer = createSingleExitRenderer({
  renderSidebar: () => {
    renderSidebar(els.globalProjListEl, els.workspaceTreeEl);
    try { ceoFab?.sync(); } catch (err) { console.warn('[ceo-fab] sync failed:', err); }
  },
  renderMain: () => renderView(),
  renderPanel: async () => {
    if (state.viewMode === 'agent' && UiPanelOpenTransitionChip.shouldRefreshOnSync(state.activePanel)) {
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
  renderComposerContextIndicator,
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
  closePanel: async ({ skipHydrate = false } = {}) => {
    await lazyClosePanel(els);
    if (!skipHydrate) runtimeSync.ensureSessionHydrated?.();
    void appRenderer.schedule(['main'], { immediate: true });
  },
  persistLastLocalSelection: () => runtimeSync.persistLastLocalSelection?.(),
  syncSplitShell: () => syncSplitShellVisibility(els),
  syncTabBar: () => syncProjectCenterTabBar(state.activePanel),
});

window.addEventListener('ha:request-session-refresh', () => {
  void appRenderer.schedule(['sidebar', 'main'], { immediate: true });
  void runtimeSync.refreshAll({ includeBackgroundShards: false });
});

let splitResizeRaf = 0;
window.addEventListener('resize', () => {
  if (splitResizeRaf) cancelAnimationFrame(splitResizeRaf);
  splitResizeRaf = requestAnimationFrame(() => {
    splitResizeRaf = 0;
    if (state.viewMode === 'agent') syncSplitShellVisibility(els);
  });
}, { passive: true });

document.addEventListener('click', (ev) => {
  const clampEl = ev.target?.closest?.('.card-clamp-2');
  if (clampEl && !ev.target?.closest?.('a, button, input, textarea, select')) {
    clampEl.classList.toggle('is-expanded');
  }
});

const focusGlobalCeoSession = () => {
  const { proj: globalProj, agent: ceoAgent } = findGlobalCeoEntry(state.globalProjects);
  abortInFlightNavigationReads();
  applyUiNavTransition(state, 'select_agent', {
    agentKey: ceoAgent?.key || 'global:ceo',
    projId: globalProj?.id || 'global',
    scopeType: 'global',
    keepRemoteNode: Boolean(state.activeNodeId),
  });
  void appRenderer.schedule(['sidebar', 'main', 'panel'], { immediate: true });
  void runtimeSync.refreshAll();
};

const ensureUserFacingComposerSession = () => {
  const sel = findCurrentSelection();
  const curRole = String(sel?.agent?.role || '').toLowerCase();
  const isUserFacing = curRole === 'ceo' || curRole === 'explicit' || curRole === 'tech_master';
  if (state.viewMode === 'agent' && isUserFacing && !state.activePanel) return;
  const targetProj = sel?.project || null;
  const explicitAgent = targetProj?.agents?.find((a) => String(a?.role || '').toLowerCase() === 'explicit') || null;
  if (targetProj && explicitAgent) {
    abortInFlightNavigationReads();
    applyUiNavTransition(state, 'select_agent', {
      agentKey: explicitAgent.key,
      projId: targetProj.id,
      scopeType: targetProj.scopeType || 'workspace',
      keepRemoteNode: Boolean(state.activeNodeId),
    });
    void appRenderer.schedule(['sidebar', 'main', 'panel'], { immediate: true });
    return;
  }
  focusGlobalCeoSession();
};

window.__HA_FOCUS_CEO__ = focusGlobalCeoSession;
window.__HA_OPEN_CEO_DRAWER__ = () => {
  ceoFab?.open?.();
};
window.__HA_ENSURE_COMPOSER_SESSION__ = ensureUserFacingComposerSession;

ceoFab = initCeoFloatingBall({
  rootEl: document.getElementById('ha-ceo-fab-root'),
  state,
  apiClient,
  refreshAll: (...args) => runtimeSync.refreshAll(...args),
  onJumpToCeoSession: focusGlobalCeoSession,
});

uiSchemaReady.then(() => {
  try {
    runtimeSync.start();
    window.__HA_APP_READY__ = true;
  } catch (err) {
    window.__HA_APP_BOOT_ERROR__ = `前端初始化失败：${String(err?.message || err)}`;
    window.__HA_SHOW_BOOT_BANNER__?.(window.__HA_APP_BOOT_ERROR__);
    throw err;
  }
});
