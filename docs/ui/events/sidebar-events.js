/**
 * Events layer: sole owner of sidebar navigation, project, agent, and workspace interactions.
 * Driven by declarative resizer, drawer, navigation, back, and agent action tables.
 */

import { abortInFlightNavigationReads, apiClient, setDaemonBaseUrl, setActiveRouteBaseUrl } from '../api/client.js';
import { state } from '../state/store.js';
import { findProjectHubAgent } from '../operators/agent-identity.js';
import { restoreNavSnapshot } from '../views/session-view.js';
import {
  applyUiNavTransition,
  isCompactHeaderViewport,
  isSidebarDrawerViewport,
} from '../operators/ui-route-table.js';
import { commitUiStateDelta } from '../operators/ui-state-dag.js';
import { getClientBootstrap, openNativeEndpointPicker, postBridgeCommand } from '../api/bridge.js';
import {
  bindActionTable,
  buildPhaseDispatcher,
  withBusyButton,
} from '../operators/dom-action-table.js';

const openWorkspaceModal = async (...args) => (await import('../components/workspace-modal.js')).openWorkspaceModal(...args);
const openDeleteWorkspaceModal = async (...args) => (await import('../components/workspace-modal.js')).openDeleteWorkspaceModal(...args);

const DENSITY_ORDER = ['normal', 'compact', 'tablet'];
const PHONE_DRAWER_AUTO_CLOSE_SEL = [
  'button[data-select-agent]',
  'button[data-select-remote-agent]',
  'button[data-open-approval-inbox]',
  'button[data-open-global-dashboard]',
  'button[data-open-usage-stats]',
  'button[data-open-remote-monitor]',
  'button[data-open-history]',
  'button[data-open-memory-approvals]',
].join(', ');
const PROJ_GUARD_INNER_SEL = '[data-workspace-live], [data-edit-proj], [data-delete-proj], [data-toggle-proj-expand], [data-pin-workspace], [data-toggle-project-pause], [data-edit-ws], [data-delete-ws]';

function findWorkspaceById(wsId) {
  return state.workspaces.find((w) => w.id === wsId) || null;
}

function findProjectById(projId) {
  for (const p of state.globalProjects) {
    if (p.id === projId) return p;
  }
  for (const ws of state.workspaces) {
    const p = ws.projects.find((x) => x.id === projId);
    if (p) return p;
  }
  return null;
}

function inferProjectScopeForAgent(targetAgentKey) {
  for (const p of state.globalProjects) {
    if (p.agents.some((a) => a.key === targetAgentKey)) return { projId: p.id, scopeType: 'global' };
  }
  for (const ws of state.workspaces) {
    for (const p of ws.projects) {
      if (p.agents.some((a) => a.key === targetAgentKey)) return { projId: p.id, scopeType: 'workspace' };
    }
  }
  return null;
}

export function registerSidebarEvents(ctx) {
  const { els, nodePool, refreshAll, refreshRemoteNodeSnapshot, renderView, renderSidebar, renderPanel, closePanel } = ctx;
  const { sidebarEl } = els;
  const sidebarBackdrop = document.getElementById('sidebar-backdrop');
  const debugPaneEl = document.getElementById('debug-pane');

  const activeResizers = [];
  const bindHorizontalResizer = ({ handleEl, targetEl, side, minW, maxW, maxViewportRatio, defaultW, storageKey }) => {
    if (!handleEl || !targetEl || handleEl.dataset.resizerBound === '1') return;
    handleEl.dataset.resizerBound = '1';
    const effectiveMaxW = () => Math.max(minW, Math.min(maxW, Math.floor((window.innerWidth || 1440) * maxViewportRatio)));
    const applyResponsiveSavedWidth = () => {
      if (isSidebarDrawerViewport(window.innerWidth) || targetEl.classList.contains('collapsed') || targetEl.classList.contains('is-expanded')) {
        targetEl.style.width = '';
        return;
      }
      try {
        const saved = Number(localStorage.getItem(storageKey) || '');
        targetEl.style.width = Number.isFinite(saved) && saved >= minW
          ? `${Math.round(Math.max(minW, Math.min(effectiveMaxW(), saved)))}px`
          : '';
      } catch {
        targetEl.style.width = '';
      }
    };
    applyResponsiveSavedWidth();
    activeResizers.push(applyResponsiveSavedWidth);
    handleEl.addEventListener('dblclick', () => {
      targetEl.style.width = '';
      try { localStorage.removeItem(storageKey); } catch {}
    });
    handleEl.addEventListener('pointerdown', (ev) => {
      if (ev.button !== 0 || isSidebarDrawerViewport(window.innerWidth)) return;
      ev.preventDefault();
      const startX = ev.clientX;
      const startW = targetEl.getBoundingClientRect().width || defaultW;
      handleEl.classList.add('is-dragging');
      document.body.classList.add('is-col-resizing');
      targetEl.style.transition = 'none';
      let lastW = startW;
      const onMove = (mv) => {
        const delta = side === 'left' ? (mv.clientX - startX) : (startX - mv.clientX);
        lastW = Math.round(Math.max(minW, Math.min(effectiveMaxW(), startW + delta)));
        targetEl.style.width = `${lastW}px`;
      };
      const onUp = () => {
        for (const evt of ['pointermove', 'pointerup', 'pointercancel']) window.removeEventListener(evt, evt === 'pointermove' ? onMove : onUp);
        handleEl.classList.remove('is-dragging');
        document.body.classList.remove('is-col-resizing');
        targetEl.style.transition = '';
        try { localStorage.setItem(storageKey, String(lastW)); } catch {}
      };
      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', onUp);
      window.addEventListener('pointercancel', onUp);
    });
  };

  for (const spec of [
    { handleEl: document.getElementById('sidebar-resizer'), targetEl: sidebarEl, side: 'left', minW: 176, maxW: 480, maxViewportRatio: 0.34, defaultW: 260, storageKey: 'ha.sidebarWidth' },
    { handleEl: document.getElementById('debug-resizer'), targetEl: debugPaneEl, side: 'right', minW: 240, maxW: 680, maxViewportRatio: 0.42, defaultW: 360, storageKey: 'ha.debugWidth' },
  ]) {
    bindHorizontalResizer(spec);
  }

  let resizeRaf = 0;
  window.addEventListener('resize', () => {
    if (resizeRaf) cancelAnimationFrame(resizeRaf);
    resizeRaf = requestAnimationFrame(() => {
      resizeRaf = 0;
      for (const fn of activeResizers) fn();
    });
  }, { passive: true });

  const isDrawerViewport = () => isSidebarDrawerViewport(window.innerWidth);
  const isCompactDensityViewport = () => isCompactHeaderViewport(window.innerWidth);
  const setSidebarOpen = (open) => {
    if (!isDrawerViewport()) {
      sidebarEl?.classList.remove('open');
      sidebarBackdrop?.classList.add('hidden');
      return;
    }
    sidebarEl?.classList.remove('collapsed');
    sidebarEl?.classList.toggle('open', open);
    sidebarBackdrop?.classList.toggle('hidden', !open);
  };
  const toggleSidebarAction = () => {
    if (isDrawerViewport()) setSidebarOpen(!sidebarEl?.classList.contains('open'));
    else {
      sidebarEl?.classList.remove('open');
      sidebarBackdrop?.classList.add('hidden');
      sidebarEl?.classList.toggle('collapsed');
    }
  };
  document.getElementById('toggle-sidebar-btn')?.addEventListener('click', toggleSidebarAction);
  document.getElementById('header-title')?.addEventListener('click', () => {
    if (isDrawerViewport()) toggleSidebarAction();
  });

  const applyUiDensity = (mode, persist = true) => {
    const valid = DENSITY_ORDER.includes(mode) ? mode : 'normal';
    if (valid === 'normal') document.documentElement.removeAttribute('data-ui-density');
    else document.documentElement.setAttribute('data-ui-density', valid);
    if (persist) { try { localStorage.setItem('ha.uiDensity', valid); } catch {} }
  };
  let initialDensity = isCompactDensityViewport() ? 'compact' : 'normal';
  try {
    const saved = localStorage.getItem('ha.uiDensity');
    if (saved && DENSITY_ORDER.includes(saved)) initialDensity = saved;
  } catch {}
  applyUiDensity(initialDensity, false);
  const footer = document.getElementById('android-drawer-footer');
  const { platform, capabilities } = getClientBootstrap();
  const android = platform === 'android' || (platform === 'web' && window.HumanAgentAndroid);
  if (footer && (android || platform === 'harmony')) {
    const bind = (id, action) => {
      const button = document.getElementById(id);
      if (!action) return button?.remove();
      button?.addEventListener('click', () => {
        setSidebarOpen(false);
        try {
          if (action() === false) window.alert(`${button.textContent}失败，请检查客户端连接。`);
        } catch (error) {
          window.alert(`${button.textContent}失败：${error.message}`);
        }
      });
    };
    bind('android-switch-node-btn', capabilities.supportsEndpointSwitcher && openNativeEndpointPicker);
    bind('android-check-update-btn', android && (() => postBridgeCommand({ action: 'checkUpdate' })));
    bind('android-reload-btn', () => window.location.reload());
    footer.classList.remove('hidden');
  }

  sidebarBackdrop?.addEventListener('click', () => setSidebarOpen(false));
  window.addEventListener('resize', () => {
    if (isDrawerViewport()) sidebarEl?.classList.remove('collapsed');
    else { sidebarEl?.classList.remove('open'); sidebarBackdrop?.classList.add('hidden'); }
  });

  const activateRemoteNode = (nodeId) => {
    const transport = nodePool.resolveNodeTransport(nodeId);
    state.expandedRemoteNodes.add(nodeId);
    setActiveRouteBaseUrl(transport.baseUrl);
  };

  const SIDEBAR_DRAWER_ACTION_TABLE = [
    ['button[data-pin-workspace]', (btn, ev) => {
      ev.preventDefault();
      ev.stopPropagation();
      const pinKey = btn.getAttribute('data-pin-workspace');
      if (!pinKey) return;
      if (!state.pinnedWorkspaceIds) {
        try {
          const raw = JSON.parse(localStorage.getItem('ha.pinnedWorkspaces') || '[]');
          state.pinnedWorkspaceIds = new Set(Array.isArray(raw) ? raw : []);
        } catch {
          state.pinnedWorkspaceIds = new Set();
        }
      }
      state.pinnedWorkspaceIds.has(pinKey) ? state.pinnedWorkspaceIds.delete(pinKey) : state.pinnedWorkspaceIds.add(pinKey);
      try { localStorage.setItem('ha.pinnedWorkspaces', JSON.stringify(Array.from(state.pinnedWorkspaceIds))); } catch {}
      renderSidebar();
    }],
    ['button[data-reset-daemon-node]', async () => {
      abortInFlightNavigationReads();
      setActiveRouteBaseUrl('');
      setDaemonBaseUrl('');
      applyUiNavTransition(state, 'reset_daemon_node');
      renderSidebar();
      renderView();
      await refreshAll();
    }],
    ['button[data-toggle-remote-node]', async (btn) => {
      if (!nodePool) return false;
      const nodeId = btn.getAttribute('data-toggle-remote-node');
      if (!nodeId) return;
      if (!state.collapsedRemoteNodes) state.collapsedRemoteNodes = new Set();
      if (state.expandedRemoteNodes.has(nodeId)) {
        state.expandedRemoteNodes.delete(nodeId);
        state.collapsedRemoteNodes.add(nodeId);
        renderSidebar();
        return;
      }
      state.collapsedRemoteNodes.delete(nodeId);
      state.expandedRemoteNodes.add(nodeId);
      if (typeof refreshRemoteNodeSnapshot === 'function') {
        await refreshRemoteNodeSnapshot(nodeId);
      } else {
        state.remoteNodeSnapshots[nodeId] = { loading: true };
        renderSidebar();
        try {
          const wsRes = await nodePool.requestNode(nodeId, '/api/workspaces');
          state.remoteNodeSnapshots[nodeId] = { globalProjects: wsRes.globalProjects || [], workspaces: wsRes.workspaces || [], updatedAt: Date.now() };
        } catch (err) {
          state.remoteNodeSnapshots[nodeId] = { error: err?.message || '远端不可达' };
        }
        renderSidebar();
      }
    }],
    ['button[data-edit-node-nickname]', async (btn) => {
      const nodeId = btn.getAttribute('data-edit-node-nickname');
      const cur = btn.getAttribute('data-current-nickname') || '';
      const next = window.prompt(`为机器 ${nodeId} 设置别名（用于 machine.workspace 寻址，留空则恢复默认名）：`, cur);
      if (next === null) return;
      await apiClient.updateNodeNickname(nodeId, next.trim()).catch((e) => window.alert(`保存别名失败：${e?.message || e}`));
      await refreshAll();
    }],
    ['button[data-add-remote-ws]', (btn) => {
      const nodeId = nodePool && btn.getAttribute('data-add-remote-ws');
      if (!nodeId) return false;
      activateRemoteNode(nodeId);
      state.activeNodeId = nodeId;
      openWorkspaceModal({
        mode: 'create-ws',
        onSaved: async () => { await refreshAll(); await refreshRemoteNodeSnapshot?.(nodeId); },
      });
    }],
    ['button[data-add-remote-proj]', (btn) => {
      const nodeId = nodePool && btn.getAttribute('data-remote-node-id');
      const wsId = btn.getAttribute('data-add-remote-proj');
      if (!nodeId || !wsId) return false;
      activateRemoteNode(nodeId);
      state.activeNodeId = nodeId;
      openWorkspaceModal({
        mode: 'create-proj',
        wsId,
        onSaved: async () => { await refreshAll(); await refreshRemoteNodeSnapshot?.(nodeId); },
      });
    }],
    ['button[data-delete-remote-ws]', (btn, e) => {
      e.stopPropagation();
      const nodeId = nodePool && btn.getAttribute('data-remote-node-id');
      const wsId = btn.getAttribute('data-delete-remote-ws');
      if (!nodeId || !wsId) return false;
      const wsName = btn.getAttribute('data-remote-ws-name') || wsId;
      const wsCwd = btn.getAttribute('data-remote-ws-cwd') || '';
      activateRemoteNode(nodeId);
      state.activeNodeId = nodeId;
      void openDeleteWorkspaceModal({
        ws: { id: wsId, name: wsName, cwd: wsCwd },
        remoteNodeId: nodeId,
        onDeleted: async () => {
          await refreshAll();
          await refreshRemoteNodeSnapshot?.(nodeId);
        },
      });
    }],
    ['button[data-toggle-remote-agent]', (btn) => {
      const toggleKey = btn.getAttribute('data-toggle-remote-agent');
      if (!toggleKey) return;
      if (!state.collapsedRemoteAgents) state.collapsedRemoteAgents = new Set();
      state.collapsedRemoteAgents.has(toggleKey) ? state.collapsedRemoteAgents.delete(toggleKey) : state.collapsedRemoteAgents.add(toggleKey);
      renderSidebar();
    }],
    ['button[data-jump-remote-task]', async (btn) => {
      const taskId = nodePool && btn.getAttribute('data-jump-remote-task');
      const nodeId = btn.getAttribute('data-remote-node-id');
      if (!nodeId || !taskId) return false;
      abortInFlightNavigationReads();
      activateRemoteNode(nodeId);
      applyUiNavTransition(state, 'jump_remote_task', {
        nodeId,
        scopeType: btn.getAttribute('data-scope-type') || 'workspace',
        projId: btn.getAttribute('data-remote-proj-id') || null,
        agentKey: btn.getAttribute('data-agent-key') || null,
        taskId,
      });
      if (els.chatFeedEl) delete els.chatFeedEl.dataset.lastHtml;
      setSidebarOpen(false);
      closePanel();
      renderSidebar();
      renderView();
      await refreshAll();
    }],
    ['button[data-toggle-proj-expand]', (btn, ev) => {
      ev.preventDefault();
      ev.stopPropagation();
      const pid = btn.getAttribute('data-toggle-proj-expand');
      if (!pid) return;
      if (!state.collapsedProjIds) state.collapsedProjIds = new Set();
      if (btn.getAttribute('data-is-expanded') === '1') {
        state.expandedProjIds.delete(pid);
        state.collapsedProjIds.add(pid);
      } else {
        state.collapsedProjIds.delete(pid);
        state.expandedProjIds.add(pid);
      }
      renderSidebar();
    }],
    ['button[data-select-remote-proj]', async (btn) => {
      const nodeId = nodePool && btn.getAttribute('data-remote-node-id');
      const projId = btn.getAttribute('data-select-remote-proj');
      if (!nodeId || !projId) return false;
      abortInFlightNavigationReads();
      activateRemoteNode(nodeId);
      applyUiNavTransition(state, 'select_remote_project', {
        nodeId,
        scopeType: 'workspace',
        projId,
        agentKey: btn.getAttribute('data-remote-explicit-key') || null,
      });
      els.sidePanelEl?.classList.add('hidden');
      setSidebarOpen(false);
      renderSidebar();
      renderView();
      renderPanel?.();
      await refreshAll();
    }],
    ['button[data-select-remote-agent]', async (btn) => {
      const nodeId = nodePool && btn.getAttribute('data-remote-node-id');
      if (!nodeId) return false;
      abortInFlightNavigationReads();
      activateRemoteNode(nodeId);
      applyUiNavTransition(state, 'select_remote_agent', {
        nodeId,
        scopeType: btn.getAttribute('data-scope-type') || 'workspace',
        projId: btn.getAttribute('data-remote-proj-id') || null,
        agentKey: btn.getAttribute('data-select-remote-agent') || null,
      });
      if (els.chatFeedEl) delete els.chatFeedEl.dataset.lastHtml;
      setSidebarOpen(false);
      closePanel();
      renderSidebar();
      renderView();
      await refreshAll();
    }],
  ];

  sidebarEl?.addEventListener('click', (ev) => {
    if (isDrawerViewport() && ev.target.closest(PHONE_DRAWER_AUTO_CLOSE_SEL)) setSidebarOpen(false);
  });
  bindActionTable(sidebarEl, SIDEBAR_DRAWER_ACTION_TABLE, {
    onUnmatched: (ev) => {
      if (ev.target.closest('[data-workspace-live], .workspace-live-item')) return false;
      const localSelect = ev.target.closest('[data-select-agent], [data-select-proj], [data-add-proj]');
      if (localSelect && !localSelect.hasAttribute('data-remote-node-id') && state.activeNodeId) {
        if (localSelect.hasAttribute('data-add-proj')) state.activeNodeId = null;
        setActiveRouteBaseUrl('');
      }
      return false;
    },
  });

  document.getElementById('add-global-proj-btn')?.addEventListener('click', () => {
    openWorkspaceModal({ mode: 'create-proj', wsId: 'global', onSaved: async () => { await refreshAll(); } });
  });
  document.getElementById('add-ws-btn')?.addEventListener('click', () => {
    openWorkspaceModal({
      mode: 'create-ws',
      onSaved: async (data) => {
        for (const p of (data?.workspace?.projects || [])) state.expandedProjIds.add(p.id);
        await refreshAll();
      },
    });
  });

  const switchOverviewMode = (mode, extra = {}) => () => {
    abortInFlightNavigationReads();
    applyUiNavTransition(state, 'switch_overview', { viewMode: mode, ...extra });
    setSidebarOpen(false);
    closePanel();
    renderSidebar();
    renderView();
  };

  const NAVIGATION_ACTION_TABLE = [
    ['[data-promote-cluster-ceo]', async (btn) => {
      if (!window.confirm('确认将本机切换为全局主节点？原主节点将自动降级为本地节点。')) return;
      await withBusyButton(btn, null, async () => {
        try {
          await apiClient.promoteClusterCeo();
          await refreshAll();
        } catch (err) {
          window.alert(`切换主节点失败：${err?.message || err}`);
        }
      }, { restore: true });
    }],
    ['[data-open-global-dashboard]', switchOverviewMode('global-dashboard')],
    ['[data-open-usage-stats]', switchOverviewMode('usage-stats')],
    ['[data-open-remote-monitor]', switchOverviewMode('remote-monitor')],
    ['[data-open-memory-approvals]', (btn) => {
      const scope = btn.getAttribute('data-open-memory-approvals');
      const memoryApprovalProjId = scope === 'global' ? null : scope;
      switchOverviewMode('memory-approvals', {
        memoryApprovalProjId,
        ...(scope && scope !== 'global' ? { projId: scope } : {}),
      })();
    }],
    ['[data-open-history]', (btn) => {
      const kind = btn.getAttribute('data-open-history');
      const projId = btn.getAttribute('data-proj-id');
      const historyScope = { kind: kind === 'ceo' ? 'ceo' : 'project', projId };
      switchOverviewMode('history', {
        historyScope,
        ...(projId ? { projId } : {}),
      })();
    }],
    ['[data-back-to-session]', () => {
      if (Array.isArray(state.navStack) && state.navStack.length > 0) {
        restoreNavSnapshot(undefined, { closePanel, refreshAll });
        return;
      }
      abortInFlightNavigationReads();
      applyUiNavTransition(state, 'open_agent_session', { keepRemoteNode: Boolean(state.activeNodeId) });
      closePanel();
      renderSidebar();
      renderView();
    }],
    ['[data-edit-ws]', (btn, e) => {
      e.stopPropagation();
      if (state.activeNodeId) {
        activateRemoteNode?.(null);
        state.activeNodeId = null;
      }
      const ws = findWorkspaceById(btn.getAttribute('data-edit-ws'));
      if (ws) void openWorkspaceModal({ mode: 'edit-ws', ws, onSaved: async () => { await refreshAll(); } });
    }],
    ['[data-delete-ws]', (btn, e) => {
      e.stopPropagation();
      const wsId = btn.getAttribute('data-delete-ws');
      const ws = findWorkspaceById(wsId);
      if (!ws) return;
      if (state.activeNodeId) {
        activateRemoteNode?.(null);
        state.activeNodeId = null;
      }
      void openDeleteWorkspaceModal({
        ws,
        onDeleted: async () => {
          if (ws.projects.some((p) => p.id === state.projId)) {
            state.projId = null;
            state.agentKey = null;
          }
          await refreshAll();
        },
      });
    }],
    ['[data-edit-proj]', (btn, e) => {
      e.stopPropagation();
      const proj = findProjectById(btn.getAttribute('data-edit-proj'));
      if (proj) openWorkspaceModal({ mode: 'edit-proj', proj, onSaved: async () => { await refreshAll(); } });
    }],
    ['[data-delete-proj]', async (btn, e) => {
      e.stopPropagation();
      const projId = btn.getAttribute('data-delete-proj');
      const proj = findProjectById(projId);
      if (proj && window.confirm(`确定移除项目「${proj.name}」吗？（不会删除磁盘文件）`)) {
        await apiClient.deleteProject(projId);
        if (state.projId === projId) { state.projId = null; state.agentKey = null; }
        await refreshAll();
      }
    }],
  ];

  const PROJECT_ACTION_TABLE = [
    ['[data-workspace-live][aria-expanded]', (btn) => {
      const pid = btn.getAttribute('data-workspace-live');
      state.liveWorkspaceProjectId = state.liveWorkspaceProjectId === pid ? null : pid;
      renderSidebar();
    }],
    ['[data-select-proj]', async (projBtn, e) => {
      if (e.target.closest(PROJ_GUARD_INNER_SEL)) return false;
      const pid = projBtn.getAttribute('data-select-proj');
      const scope = projBtn.getAttribute('data-scope-type') || 'workspace';
      if (scope !== 'global') {
        if (!state.collapsedProjIds) state.collapsedProjIds = new Set();
        state.collapsedProjIds.delete(pid);
        state.expandedProjIds.add(pid);
      }
      const proj = findProjectById(pid);
      const keepCurrentAgent = state.projId === pid && proj?.agents?.some((a) => a.key === state.agentKey);
      const defaultAgent = findProjectHubAgent(proj);
      const switchedProject = state.projId !== pid;
      abortInFlightNavigationReads();
      setActiveRouteBaseUrl('');
      applyUiNavTransition(state, 'select_project', {
        projId: pid,
        scopeType: scope,
        agentKey: keepCurrentAgent ? state.agentKey : (defaultAgent?.key || state.agentKey),
      });
      els.sidePanelEl?.classList.add('hidden');
      if (switchedProject && els.tabPanelContentEl) {
        delete els.tabPanelContentEl.dataset.lastBoardHtml;
        delete els.tabPanelContentEl.dataset.lastOverviewHtml;
        delete els.tabPanelContentEl.dataset.lastMembersHtml;
        delete els.tabPanelContentEl.dataset.lastGraphHtml;
        delete els.tabPanelContentEl.dataset.renderedPanelKind;
        delete els.tabPanelContentEl.dataset.renderedScopeKey;
      }
      if (els.chatFeedEl) delete els.chatFeedEl.dataset.lastHtml;
      setSidebarOpen(false);
      renderSidebar();
      renderView();
      renderPanel?.();
      await refreshAll();
    }],
  ];

  const BACK_ACTION_TABLE = [
    ['button[data-nav-back]', () => restoreNavSnapshot(undefined, { closePanel, refreshAll })],
    ['button[data-nav-index]', (btn) => restoreNavSnapshot(Number(btn.getAttribute('data-nav-index')), { closePanel, refreshAll })],
  ];

  const selectLocalActivity = (btn) => {
    if (!state.activeNodeId || !btn.closest('[data-local-project]')) return undefined;
    setActiveRouteBaseUrl('');
    commitUiStateDelta(state, 'workspaces_sync', {
      globalProjects: state.localGlobalProjects, workspaces: state.localWorkspaces,
    });
    // Let the normal navigation transition clear the remote task and message state.
    return null;
  };

  const AGENTS_ACTION_TABLE = [
    ['[data-task-view-back]', (_btn, e) => {
      e.preventDefault();
      if (Array.isArray(state.navStack) && state.navStack.length > 0) {
        restoreNavSnapshot(undefined, { closePanel, refreshAll });
        return;
      }
      abortInFlightNavigationReads();
      applyUiNavTransition(state, 'open_agent_session', {
        viewMode: state.agentKey ? 'agent' : 'project',
        keepRemoteNode: Boolean(state.activeNodeId),
      });
      closePanel();
      renderSidebar();
      renderView();
      void refreshAll();
    }],
    ['[data-open-agent-session]', (btn, e) => {
      e.preventDefault();
      const targetTaskId = btn.getAttribute('data-task-id') || null;
      abortInFlightNavigationReads();
      applyUiNavTransition(
        state,
        targetTaskId ? 'enter_implicit_session' : 'drill_agent_session',
        {
          agentKey: btn.getAttribute('data-open-agent-session') || state.agentKey,
          projId: btn.getAttribute('data-proj-id') || state.projId,
          taskId: targetTaskId,
          keepRemoteNode: Boolean(state.activeNodeId),
        },
      );
      if (els.chatFeedEl) delete els.chatFeedEl.dataset.lastHtml;
      closePanel();
      renderSidebar();
      renderView();
      void refreshAll();
    }],
    ['[data-open-task-tree]', (btn, e) => {
      e.preventDefault();
      abortInFlightNavigationReads();
      applyUiNavTransition(state, 'open_task_tree', {
        agentKey: btn.getAttribute('data-agent-key') || state.agentKey,
        projId: btn.getAttribute('data-proj-id') || state.projId,
        taskId: btn.getAttribute('data-open-task-tree'),
        keepRemoteNode: Boolean(state.activeNodeId),
      });
      closePanel();
      renderSidebar();
      renderView();
      void refreshAll();
    }],
    ['[data-enter-task]', (btn, e) => {
      if (e.target.closest('button:not([data-enter-task])')) return false;
      e.preventDefault();
      abortInFlightNavigationReads();
      applyUiNavTransition(state, 'enter_implicit_session', {
        agentKey: btn.getAttribute('data-agent-key') || state.agentKey,
        projId: btn.getAttribute('data-proj-id') || state.projId,
        taskId: btn.getAttribute('data-enter-task'),
        keepRemoteNode: Boolean(state.activeNodeId),
      });
      if (els.chatFeedEl) delete els.chatFeedEl.dataset.lastHtml;
      closePanel({ skipHydrate: true });
      renderSidebar();
      renderView();
      void refreshAll();
    }],
    ['[data-switch-sibling-task]', (btn) => {
      abortInFlightNavigationReads();
      applyUiNavTransition(state, 'switch_sibling_task', {
        agentKey: btn.getAttribute('data-agent-key') || state.agentKey,
        projId: btn.getAttribute('data-proj-id') || state.projId,
        scopeType: btn.getAttribute('data-scope-type') || state.scopeType || 'workspace',
        taskId: btn.getAttribute('data-switch-sibling-task'),
        keepRemoteNode: Boolean(state.activeNodeId),
      });
      if (els.chatFeedEl) delete els.chatFeedEl.dataset.lastHtml;
      closePanel({ skipHydrate: true });
      renderSidebar();
      renderView();
      void refreshAll();
    }],
    ['[data-jump-implicit-runtime]', (btn) => {
      state.liveWorkspaceProjectId = null;
      const fromSidebar = Boolean(btn.closest('#sidebar'));
      abortInFlightNavigationReads();
      const targetAgentKey = btn.getAttribute('data-agent-key');
      let targetProjId = btn.getAttribute('data-proj-id') || '';
      let targetScope = btn.getAttribute('data-scope-type') || 'workspace';
      if (!targetProjId && targetAgentKey) {
        const inferred = inferProjectScopeForAgent(targetAgentKey);
        if (inferred) { targetProjId = inferred.projId; targetScope = inferred.scopeType; }
      }
      applyUiNavTransition(state, fromSidebar ? 'select_sidebar_task' : 'enter_implicit_session', {
        nodeId: selectLocalActivity(btn),
        agentKey: targetAgentKey,
        projId: targetProjId,
        scopeType: targetScope,
        taskId: btn.getAttribute('data-jump-implicit-runtime'),
        keepRemoteNode: Boolean(state.activeNodeId),
      });
      if (els.chatFeedEl) delete els.chatFeedEl.dataset.lastHtml;
      setSidebarOpen(false);
      closePanel({ skipHydrate: true });
      renderSidebar();
      renderView();
      void refreshAll();
    }],
    ['[data-select-session]', async (btn) => {
      const sid = String(btn.getAttribute('data-select-session') || 'main').trim() || 'main';
      const targetAgentKey = btn.getAttribute('data-agent-key') || state.agentKey;
      const targetProjId = btn.getAttribute('data-proj-id') || state.projId;
      const targetScope = btn.getAttribute('data-scope-type') || state.scopeType || 'workspace';
      if (!targetAgentKey) return;
      abortInFlightNavigationReads();
      setActiveRouteBaseUrl('');
      try {
        await apiClient.selectAgentSession(targetAgentKey, sid);
      } catch (err) {
        console.warn('[sidebar] selectAgentSession failed:', err);
      }
      applyUiNavTransition(state, 'select_agent', {
        nodeId: selectLocalActivity(btn),
        agentKey: targetAgentKey,
        projId: targetProjId,
        scopeType: targetScope,
      });
      state.activeSessionId = sid;
      state.hydratedChatAgentKey = null;
      apiClient.invalidateChatCache?.(targetAgentKey);
      if (els.chatFeedEl) delete els.chatFeedEl.dataset.lastHtml;
      setSidebarOpen(false);
      closePanel({ skipHydrate: true });
      renderSidebar();
      renderView();
      void refreshAll();
    }],
    ['[data-create-session]', async (btn) => {
      const targetAgentKey = btn.getAttribute('data-create-session') || state.agentKey;
      const kind = btn.getAttribute('data-session-kind') || undefined;
      const targetProjId = btn.getAttribute('data-proj-id') || state.projId;
      const targetScope = btn.getAttribute('data-scope-type') || state.scopeType || 'workspace';
      if (!targetAgentKey) return;
      abortInFlightNavigationReads();
      setActiveRouteBaseUrl('');
      try {
        const res = await apiClient.createAgentSession(targetAgentKey, { kind });
        const newSid = res?.sessionId || res?.session?.sessionId;
        if (Array.isArray(res?.sessions)) {
          if (!(state.sessionsByAgent instanceof Map)) state.sessionsByAgent = new Map();
          state.sessionsByAgent.set(targetAgentKey, res.sessions);
        }
        applyUiNavTransition(state, 'select_agent', {
          nodeId: selectLocalActivity(btn),
          agentKey: targetAgentKey,
          projId: targetProjId,
          scopeType: targetScope,
        });
        if (newSid) state.activeSessionId = newSid;
        state.hydratedChatAgentKey = null;
        apiClient.invalidateChatCache?.(targetAgentKey);
        if (els.chatFeedEl) delete els.chatFeedEl.dataset.lastHtml;
        setSidebarOpen(false);
        closePanel({ skipHydrate: true });
        renderSidebar();
        renderView();
        void refreshAll();
      } catch (err) {
        window.alert(`新建会话失败：${err?.message || err}`);
      }
    }],
    ['[data-archive-session]', async (btn, e) => {
      e.stopPropagation();
      const sid = btn.getAttribute('data-archive-session');
      const targetAgentKey = btn.getAttribute('data-agent-key') || state.agentKey;
      if (!sid || !targetAgentKey) return;
      try {
        const res = await apiClient.archiveAgentSession(targetAgentKey, sid);
        if (state.agentKey === targetAgentKey && state.activeSessionId === sid) {
          state.activeSessionId = res?.nextSessionId || 'main';
          state.hydratedChatAgentKey = null;
          apiClient.invalidateChatCache?.(targetAgentKey);
          if (els.chatFeedEl) delete els.chatFeedEl.dataset.lastHtml;
        }
        const listRes = await apiClient.getAgentSessions({ agentKey: targetAgentKey, limit: 30 }).catch((err) => (console.warn('[sidebar] refresh sessions failed', err), null));
        if (Array.isArray(listRes?.sessions)) {
          if (!(state.sessionsByAgent instanceof Map)) state.sessionsByAgent = new Map();
          state.sessionsByAgent.set(targetAgentKey, listRes.sessions);
        }
        renderSidebar();
        renderView();
        void refreshAll();
      } catch (err) {
        window.alert(`归档会话失败：${err?.message || err}`);
      }
    }],
    ['[data-select-agent]', (agentBtn) => {
      state.liveWorkspaceProjectId = null;
      const fromSidebar = Boolean(agentBtn.closest('#sidebar'));
      const nextAgentKey = agentBtn.getAttribute('data-select-agent');
      const shouldPush = !fromSidebar && (agentBtn.hasAttribute('data-nav-push') || state.viewMode !== 'agent' || state.agentKey !== nextAgentKey);
      abortInFlightNavigationReads();
      setActiveRouteBaseUrl('');
      applyUiNavTransition(state, shouldPush ? 'drill_agent_session' : 'select_agent', {
        nodeId: selectLocalActivity(agentBtn),
        agentKey: nextAgentKey,
        projId: agentBtn.getAttribute('data-proj-id'),
        scopeType: agentBtn.getAttribute('data-scope-type') || 'workspace',
      });
      state.activeSessionId = null;
      state.hydratedChatAgentKey = null;
      Object.assign(state, { debugSelectedAgentKey: nextAgentKey, debugSelectedTaskId: null, debugPaneMode: 'callchain' });
      const dbgSummary = document.getElementById('debug-summary');
      if (dbgSummary) dbgSummary.textContent = '上下文';
      if (els.chatFeedEl) delete els.chatFeedEl.dataset.lastHtml;
      if (els.tabPanelContentEl) {
        delete els.tabPanelContentEl.dataset.lastBoardHtml;
        delete els.tabPanelContentEl.dataset.lastOverviewHtml;
        delete els.tabPanelContentEl.dataset.lastMembersHtml;
        delete els.tabPanelContentEl.dataset.lastGraphHtml;
        delete els.tabPanelContentEl.dataset.renderedPanelKind;
        delete els.tabPanelContentEl.dataset.renderedScopeKey;
      }
      setSidebarOpen(false);
      els.sidePanelEl?.classList.add('hidden');
      els.agentTabPanelEl?.classList.add('hidden');
      closePanel({ skipHydrate: true });
      renderSidebar();
      renderView();
      window.dispatchEvent(new CustomEvent('ha:agent-changed', { detail: { agentKey: nextAgentKey } }));
      void refreshAll();
    }],
    ['[data-add-proj]', (btn) => {
      openWorkspaceModal({
        mode: 'create-proj',
        wsId: btn.getAttribute('data-add-proj'),
        onSaved: async (data) => {
          if (data?.id) state.expandedProjIds.add(data.id);
          await refreshAll();
        },
      });
    }],
  ];

  document.addEventListener('input', (e) => {
    const inp = e.target?.closest?.('[data-session-filter-input]');
    if (!inp) return;
    state.sessionFilterQuery = String(inp.value || '');
    renderView();
  });

  return {
    navigation: buildPhaseDispatcher(NAVIGATION_ACTION_TABLE),
    project: buildPhaseDispatcher(PROJECT_ACTION_TABLE),
    back: buildPhaseDispatcher(BACK_ACTION_TABLE),
    agents: buildPhaseDispatcher(AGENTS_ACTION_TABLE),
  };
}
