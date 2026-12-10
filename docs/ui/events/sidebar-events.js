/**
 * Events layer: sole owner of sidebar navigation, project, agent, and workspace interactions.
 * Exports registerSidebarEvents for the top-level DOM event registrar.
 */

import { apiClient, setDaemonBaseUrl, setActiveRouteBaseUrl } from '../api/client.js';
import { state } from '../state/store.js';
const openWorkspaceModal = async (...args) => (await import('../components/workspace-modal.js')).openWorkspaceModal(...args);
import { pushNavSnapshot, restoreNavSnapshot } from '../views/session-view.js';
import { applyUiNavTransition } from '../operators/ui-route-table.js';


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

export function registerSidebarEvents(ctx) {
  const { els, nodePool, refreshAll, refreshRemoteNodeSnapshot, renderView, renderSidebar, closePanel } = ctx;
  const { sidebarEl } = els;

  const sidebarBackdrop = document.getElementById('sidebar-backdrop');
  const debugPaneEl = document.getElementById('debug-pane');

  // === Draggable & Viewport-Adaptive Column Resizers (Left Sidebar & Right Debug Pane) ===
  const activeResizers = [];
  const bindHorizontalResizer = ({ handleEl, targetEl, side, minW, maxW, maxViewportRatio, defaultW, storageKey }) => {
    if (!handleEl || !targetEl || handleEl.dataset.resizerBound === '1') return;
    handleEl.dataset.resizerBound = '1';
    const effectiveMaxW = () => {
      const vw = window.innerWidth || 1440;
      const ratioCap = Math.floor(vw * maxViewportRatio);
      return Math.max(minW, Math.min(maxW, ratioCap));
    };
    const applyResponsiveSavedWidth = () => {
      if (window.innerWidth <= 759) {
        targetEl.style.width = '';
        return;
      }
      if (targetEl.classList.contains('collapsed')) {
        targetEl.style.width = '';
        return;
      }
      try {
        const raw = localStorage.getItem(storageKey);
        if (!raw) {
          targetEl.style.width = '';
          return;
        }
        const saved = Number(raw);
        if (Number.isFinite(saved) && saved >= minW) {
          const clamped = Math.round(Math.max(minW, Math.min(effectiveMaxW(), saved)));
          targetEl.style.width = `${clamped}px`;
        } else {
          targetEl.style.width = '';
        }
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
      if (ev.button !== 0 || window.innerWidth <= 759) return;
      ev.preventDefault();
      const startX = ev.clientX;
      const startW = targetEl.getBoundingClientRect().width || defaultW;
      handleEl.classList.add('is-dragging');
      document.body.classList.add('is-col-resizing');
      targetEl.style.transition = 'none';
      let lastW = startW;
      const onMove = (mv) => {
        const delta = side === 'left' ? (mv.clientX - startX) : (startX - mv.clientX);
        const nextW = Math.round(Math.max(minW, Math.min(effectiveMaxW(), startW + delta)));
        lastW = nextW;
        targetEl.style.width = `${nextW}px`;
      };
      const onUp = () => {
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', onUp);
        window.removeEventListener('pointercancel', onUp);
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

  bindHorizontalResizer({
    handleEl: document.getElementById('sidebar-resizer'),
    targetEl: sidebarEl,
    side: 'left',
    minW: 176,
    maxW: 480,
    maxViewportRatio: 0.34,
    defaultW: 260,
    storageKey: 'ha.sidebarWidth',
  });
  bindHorizontalResizer({
    handleEl: document.getElementById('debug-resizer'),
    targetEl: debugPaneEl,
    side: 'right',
    minW: 240,
    maxW: 680,
    maxViewportRatio: 0.42,
    defaultW: 360,
    storageKey: 'ha.debugWidth',
  });
  let resizeRaf = 0;
  window.addEventListener('resize', () => {
    if (resizeRaf) cancelAnimationFrame(resizeRaf);
    resizeRaf = requestAnimationFrame(() => {
      resizeRaf = 0;
      for (const fn of activeResizers) fn();
    });
  }, { passive: true });
  const isPhoneViewport = () => window.innerWidth <= 759;
  const setSidebarOpen = (open) => {
    if (!isPhoneViewport()) {
      sidebarEl?.classList.remove('open');
      sidebarBackdrop?.classList.add('hidden');
      return;
    }
    sidebarEl?.classList.remove('collapsed');
    sidebarEl?.classList.toggle('open', open);
    sidebarBackdrop?.classList.toggle('hidden', !open);
  };
  const toggleSidebarAction = () => {
    if (isPhoneViewport()) {
      setSidebarOpen(!sidebarEl?.classList.contains('open'));
    } else {
      sidebarEl?.classList.remove('open');
      sidebarBackdrop?.classList.add('hidden');
      sidebarEl?.classList.toggle('collapsed');
    }
  };
  document.getElementById('toggle-sidebar-btn')?.addEventListener('click', toggleSidebarAction);
  document.getElementById('header-title')?.addEventListener('click', () => {
    if (isPhoneViewport()) toggleSidebarAction();
  });

  // UI font-size / tablet-compact density toggle (normal -> compact -> tablet)
  const DENSITY_ORDER = ['normal', 'compact', 'tablet'];
  const DENSITY_LABELS = { normal: '字号·标准', compact: '字号·小', tablet: '字号·极小' };
  const densityBtn = document.getElementById('ui-density-btn');
  const applyUiDensity = (mode, persist = true) => {
    const valid = DENSITY_ORDER.includes(mode) ? mode : 'normal';
    if (valid === 'normal') {
      document.documentElement.removeAttribute('data-ui-density');
    } else {
      document.documentElement.setAttribute('data-ui-density', valid);
    }
    if (densityBtn) {
      densityBtn.textContent = DENSITY_LABELS[valid];
      densityBtn.classList.toggle('active', valid !== 'normal');
    }
    if (persist) {
      try { localStorage.setItem('ha.uiDensity', valid); } catch {}
    }
  };
  let initialDensity = 'normal';
  try {
    const saved = localStorage.getItem('ha.uiDensity');
    if (saved && DENSITY_ORDER.includes(saved)) {
      initialDensity = saved;
    } else if (isPhoneViewport()) {
      initialDensity = 'compact';
    }
  } catch {
    if (isPhoneViewport()) initialDensity = 'compact';
  }
  applyUiDensity(initialDensity, false);
  densityBtn?.addEventListener('click', () => {
    const cur = document.documentElement.getAttribute('data-ui-density') || 'normal';
    const next = DENSITY_ORDER[(DENSITY_ORDER.indexOf(cur) + 1) % DENSITY_ORDER.length];
    applyUiDensity(next, true);
  });

  // Expose low-frequency Android client actions inside the slide-over drawer (zero permanent vertical bar)
  const androidFooter = document.getElementById('android-drawer-footer');
  const isAndroidClient = typeof window !== 'undefined'
    && (Boolean(window.HumanAgentAndroid) || window.__HA_CLIENT_BOOTSTRAP__?.platform === 'android');
  if (androidFooter && isAndroidClient) {
    androidFooter.classList.remove('hidden');
    const postAndroidCmd = (action) => {
      if (typeof window.HumanAgentAndroid?.postCommand === 'function') {
        window.HumanAgentAndroid.postCommand(JSON.stringify({ action }));
      } else if (typeof window.HumanAgentAndroid?.[action] === 'function') {
        window.HumanAgentAndroid[action]();
      }
    };
    document.getElementById('android-switch-node-btn')?.addEventListener('click', () => {
      setSidebarOpen(false);
      postAndroidCmd('openEndpointPicker');
    });
    document.getElementById('android-check-update-btn')?.addEventListener('click', () => {
      setSidebarOpen(false);
      postAndroidCmd('checkUpdate');
    });
    document.getElementById('android-reload-btn')?.addEventListener('click', () => {
      setSidebarOpen(false);
      window.location.reload();
    });
  }
  sidebarBackdrop?.addEventListener('click', () => setSidebarOpen(false));
  window.addEventListener('resize', () => {
    if (isPhoneViewport()) {
      sidebarEl?.classList.remove('collapsed');
    } else {
      sidebarEl?.classList.remove('open');
      sidebarBackdrop?.classList.add('hidden');
    }
  });
  sidebarEl?.addEventListener('click', (ev) => {
    if (isPhoneViewport() && ev.target.closest('button[data-select-agent], button[data-select-remote-agent], button[data-open-approval-inbox], button[data-open-global-dashboard], button[data-open-usage-stats], button[data-open-remote-monitor], button[data-open-history], button[data-open-memory-approvals]')) {
      setSidebarOpen(false);
    }
  });
  sidebarEl?.addEventListener('click', async (ev) => {
    const pinWsBtn = ev.target.closest('button[data-pin-workspace]');
    if (pinWsBtn) {
      ev.preventDefault();
      ev.stopPropagation();
      const pinKey = pinWsBtn.getAttribute('data-pin-workspace');
      if (pinKey) {
        if (!state.pinnedWorkspaceIds) {
          try {
            const raw = JSON.parse(localStorage.getItem('ha.pinnedWorkspaces') || '[]');
            state.pinnedWorkspaceIds = new Set(Array.isArray(raw) ? raw : []);
          } catch {
            state.pinnedWorkspaceIds = new Set();
          }
        }
        if (state.pinnedWorkspaceIds.has(pinKey)) {
          state.pinnedWorkspaceIds.delete(pinKey);
        } else {
          state.pinnedWorkspaceIds.add(pinKey);
        }
        try {
          localStorage.setItem('ha.pinnedWorkspaces', JSON.stringify(Array.from(state.pinnedWorkspaceIds)));
        } catch {}
        renderSidebar();
      }
      return;
    }

    const resetBtn = ev.target.closest('button[data-reset-daemon-node]');
    if (resetBtn) {
      state.activeNodeId = null;
      setActiveRouteBaseUrl('');
      setDaemonBaseUrl('');
      state.agentKey = null;
      state.projId = null;
      await refreshAll();
      return;
    }

    const toggleNodeBtn = ev.target.closest('button[data-toggle-remote-node]');
    if (toggleNodeBtn && nodePool) {
      const nodeId = toggleNodeBtn.getAttribute('data-toggle-remote-node');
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
          state.remoteNodeSnapshots[nodeId] = {
            globalProjects: wsRes.globalProjects || [],
            workspaces: wsRes.workspaces || [],
            updatedAt: Date.now(),
          };
        } catch (err) {
          state.remoteNodeSnapshots[nodeId] = { error: err?.message || '远端不可达' };
        }
        renderSidebar();
      }
      return;
    }

    const editNickBtn = ev.target.closest('button[data-edit-node-nickname]');
    if (editNickBtn) {
      const nodeId = editNickBtn.getAttribute('data-edit-node-nickname');
      const cur = editNickBtn.getAttribute('data-current-nickname') || '';
      const next = window.prompt(`为机器 ${nodeId} 设置别名（用于 machine.workspace 寻址，留空则恢复默认名）：`, cur);
      if (next === null) return;
      await apiClient.updateNodeNickname(nodeId, next.trim()).catch((e) => window.alert(`保存别名失败：${e?.message || e}`));
      await refreshAll();
      return;
    }

    const addRemoteWsBtn = ev.target.closest('button[data-add-remote-ws]');
    if (addRemoteWsBtn && nodePool) {
      const nodeId = addRemoteWsBtn.getAttribute('data-add-remote-ws');
      if (!nodeId) return;
      const transport = nodePool.resolveNodeTransport(nodeId);
      state.activeNodeId = nodeId;
      state.expandedRemoteNodes.add(nodeId);
      setActiveRouteBaseUrl(transport.baseUrl);
      openWorkspaceModal({
        mode: 'create-ws',
        onSaved: async () => {
          await refreshAll();
          if (typeof refreshRemoteNodeSnapshot === 'function') await refreshRemoteNodeSnapshot(nodeId);
        },
      });
      return;
    }

    const addRemoteProjBtn = ev.target.closest('button[data-add-remote-proj]');
    if (addRemoteProjBtn && nodePool) {
      const nodeId = addRemoteProjBtn.getAttribute('data-remote-node-id');
      const wsId = addRemoteProjBtn.getAttribute('data-add-remote-proj');
      if (!nodeId || !wsId) return;
      const transport = nodePool.resolveNodeTransport(nodeId);
      state.activeNodeId = nodeId;
      setActiveRouteBaseUrl(transport.baseUrl);
      openWorkspaceModal({
        mode: 'create-proj',
        wsId,
        onSaved: async () => {
          await refreshAll();
          if (typeof refreshRemoteNodeSnapshot === 'function') await refreshRemoteNodeSnapshot(nodeId);
        },
      });
      return;
    }

    const toggleRemoteAgentBtn = ev.target.closest('button[data-toggle-remote-agent]');
    if (toggleRemoteAgentBtn) {
      const toggleKey = toggleRemoteAgentBtn.getAttribute('data-toggle-remote-agent');
      if (!toggleKey) return;
      if (!state.collapsedRemoteAgents) state.collapsedRemoteAgents = new Set();
      if (state.collapsedRemoteAgents.has(toggleKey)) state.collapsedRemoteAgents.delete(toggleKey);
      else state.collapsedRemoteAgents.add(toggleKey);
      renderSidebar();
      return;
    }

    const jumpRemoteTaskBtn = ev.target.closest('button[data-jump-remote-task]');
    if (jumpRemoteTaskBtn && nodePool) {
      const taskId = jumpRemoteTaskBtn.getAttribute('data-jump-remote-task');
      const nodeId = jumpRemoteTaskBtn.getAttribute('data-remote-node-id');
      const agentKey = jumpRemoteTaskBtn.getAttribute('data-agent-key') || null;
      const projId = jumpRemoteTaskBtn.getAttribute('data-remote-proj-id') || null;
      const scopeType = jumpRemoteTaskBtn.getAttribute('data-scope-type') || 'workspace';
      if (!nodeId || !taskId) return;
      const transport = nodePool.resolveNodeTransport(nodeId);
      state.activeNodeId = nodeId;
      state.expandedRemoteNodes.add(nodeId);
      setActiveRouteBaseUrl(transport.baseUrl);
      state.viewMode = 'agent';
      state.scopeType = scopeType;
      state.projId = projId;
      state.agentKey = agentKey;
      state.selectedTaskId = taskId;
      await refreshAll();
      return;
    }

    const toggleExpandBtn = ev.target.closest('button[data-toggle-proj-expand]');
    if (toggleExpandBtn) {
      ev.preventDefault();
      ev.stopPropagation();
      const pid = toggleExpandBtn.getAttribute('data-toggle-proj-expand');
      if (pid) {
        if (!state.collapsedProjIds) state.collapsedProjIds = new Set();
        const currentlyExpanded = toggleExpandBtn.getAttribute('data-is-expanded') === '1';
        if (currentlyExpanded) {
          state.expandedProjIds.delete(pid);
          state.collapsedProjIds.add(pid);
        } else {
          state.collapsedProjIds.delete(pid);
          state.expandedProjIds.add(pid);
        }
        renderSidebar();
      }
      return;
    }

    const remoteProjBtn = ev.target.closest('button[data-select-remote-proj]');
    if (remoteProjBtn && nodePool) {
      const nodeId = remoteProjBtn.getAttribute('data-remote-node-id');
      const projId = remoteProjBtn.getAttribute('data-select-remote-proj');
      const explicitKey = remoteProjBtn.getAttribute('data-remote-explicit-key') || null;
      if (!nodeId || !projId) return;
      const transport = nodePool.resolveNodeTransport(nodeId);
      state.activeNodeId = nodeId;
      state.expandedRemoteNodes.add(nodeId);
      setActiveRouteBaseUrl(transport.baseUrl);
      state.navStack = [];
      state.viewMode = 'agent';
      state.scopeType = 'workspace';
      state.projId = projId;
      state.agentKey = explicitKey;
      state.selectedTaskId = null;
      state.activePanel = 'board';
      els.sidePanelEl?.classList.add('hidden');
      setSidebarOpen(false);
      await refreshAll();
      return;
    }

    const remoteAgentBtn = ev.target.closest('button[data-select-remote-agent]');
    if (remoteAgentBtn && nodePool) {
      const nodeId = remoteAgentBtn.getAttribute('data-remote-node-id');
      const agentKey = remoteAgentBtn.getAttribute('data-select-remote-agent') || null;
      const projId = remoteAgentBtn.getAttribute('data-remote-proj-id') || null;
      const scopeType = remoteAgentBtn.getAttribute('data-scope-type') || 'workspace';
      if (!nodeId) return;
      const transport = nodePool.resolveNodeTransport(nodeId);
      state.activeNodeId = nodeId;
      state.expandedRemoteNodes.add(nodeId);
      setActiveRouteBaseUrl(transport.baseUrl);
      state.viewMode = 'agent';
      state.scopeType = scopeType;
      state.projId = projId;
      state.agentKey = agentKey;
      state.selectedTaskId = null;
      await refreshAll();
      return;
    }

    // Clicking any local agent/project switches focus seamlessly back to local Daemon
    const localSelect = ev.target.closest('[data-select-agent], [data-select-proj], [data-add-proj]');
    if (localSelect && !localSelect.hasAttribute('data-remote-node-id') && state.activeNodeId) {
      state.activeNodeId = null;
      setActiveRouteBaseUrl('');
    }
  });
  document.getElementById('add-global-proj-btn')?.addEventListener('click', () => {
    openWorkspaceModal({
      mode: 'create-proj',
      wsId: 'global',
      onSaved: async () => { await refreshAll(); },
    });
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


  async function navigation(e, next) {
    if (e.target.closest('[data-promote-cluster-ceo]')) {
      const btn = e.target.closest('[data-promote-cluster-ceo]');
      if (!window.confirm('确认将本机切换为全局主节点？原主节点将自动降级为本地节点。')) return;
      btn.disabled = true;
      try {
        await apiClient.promoteClusterCeo();
        await refreshAll();
      } catch (err) {
        window.alert(`切换主节点失败：${err?.message || err}`);
      } finally {
        btn.disabled = false;
      }
      return;
    }
    if (e.target.closest('[data-open-global-dashboard]')) {
      state.viewMode = 'global-dashboard';
      state.selectedTaskId = null;
      setSidebarOpen(false);
      closePanel();
      renderSidebar();
      renderView();
      return;
    }
    if (e.target.closest('[data-open-usage-stats]')) {
      state.viewMode = 'usage-stats';
      state.selectedTaskId = null;
      setSidebarOpen(false);
      closePanel();
      renderSidebar();
      renderView();
      return;
    }
    if (e.target.closest('[data-open-remote-monitor]')) {
      state.viewMode = 'remote-monitor';
      state.selectedTaskId = null;
      setSidebarOpen(false);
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
      setSidebarOpen(false);
      closePanel();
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
      setSidebarOpen(false);
      closePanel();
      renderSidebar();
      renderView();
      return;
    }
    if (e.target.closest('[data-back-to-session]')) {
      state.viewMode = 'agent';
      state.historyScope = null;
      closePanel();
      renderSidebar();
      renderView();
      return;
    }
    const editWsBtn = e.target.closest('[data-edit-ws]');
    if (editWsBtn) {
      e.stopPropagation();
      const ws = findWorkspaceById(editWsBtn.getAttribute('data-edit-ws'));
      if (ws) openWorkspaceModal({ mode: 'edit-ws', ws, onSaved: async () => { await refreshAll(); } });
      return;
    }
    const deleteWsBtn = e.target.closest('[data-delete-ws]');
    if (deleteWsBtn) {
      e.stopPropagation();
      const wsId = deleteWsBtn.getAttribute('data-delete-ws');
      const ws = findWorkspaceById(wsId);
      if (ws && window.confirm(`确定移除 Workspace「${ws.name}」及其下项目列表吗？（不会删除磁盘文件）`)) {
        await apiClient.deleteWorkspace(wsId);
        if (ws.projects.some((p) => p.id === state.projId)) {
          state.projId = null;
          state.agentKey = null;
        }
        await refreshAll();
      }
      return;
    }
    const editProjBtn = e.target.closest('[data-edit-proj]');
    if (editProjBtn) {
      e.stopPropagation();
      const proj = findProjectById(editProjBtn.getAttribute('data-edit-proj'));
      if (proj) openWorkspaceModal({ mode: 'edit-proj', proj, onSaved: async () => { await refreshAll(); } });
      return;
    }
    const deleteProjBtn = e.target.closest('[data-delete-proj]');
    if (deleteProjBtn) {
      e.stopPropagation();
      const projId = deleteProjBtn.getAttribute('data-delete-proj');
      const proj = findProjectById(projId);
      if (proj && window.confirm(`确定移除项目「${proj.name}」吗？（不会删除磁盘文件）`)) {
        await apiClient.deleteProject(projId);
        if (state.projId === projId) {
          state.projId = null;
          state.agentKey = null;
        }
        await refreshAll();
      }
      return;
    }
    return next?.(e);
  }

  async function project(e, next) {
    const projBtn = e.target.closest('[data-select-proj]');
    if (projBtn && !e.target.closest('[data-edit-proj], [data-delete-proj], [data-toggle-proj-expand], [data-pin-workspace], [data-toggle-project-pause], [data-edit-ws], [data-delete-ws]')) {
      const pid = projBtn.getAttribute('data-select-proj');
      const scope = projBtn.getAttribute('data-scope-type') || 'workspace';
      if (scope !== 'global') {
        if (!state.collapsedProjIds) state.collapsedProjIds = new Set();
        state.collapsedProjIds.delete(pid);
        state.expandedProjIds.add(pid);
      }
      const proj = findProjectById(pid);
      const defaultAgent = proj?.agents?.find((a) => a.role === 'explicit' || a.role === 'ceo')
        || proj?.agents?.[0]
        || null;
      const switchedProject = state.projId !== pid;
      state.navStack = [];
      setActiveRouteBaseUrl('');
      applyUiNavTransition(state, 'select_project', {
        projId: pid,
        scopeType: scope,
        agentKey: defaultAgent?.key || state.agentKey,
      });
      els.sidePanelEl?.classList.add('hidden');
      if (switchedProject && els.tabPanelContentEl) {
        delete els.tabPanelContentEl.dataset.lastBoardHtml;
        delete els.tabPanelContentEl.dataset.renderedPanelKind;
      }
      if (els.chatFeedEl) delete els.chatFeedEl.dataset.lastHtml;
      setSidebarOpen(false);
      renderSidebar();
      renderView();
      await refreshAll();
      return;
    }
    return next?.(e);
  }

  async function back(e, next) {
    if (e.target.closest('button[data-nav-back]')) {
      restoreNavSnapshot(undefined, { closePanel, refreshAll });
      return;
    }
    const navCrumbBtn = e.target.closest('button[data-nav-index]');
    if (navCrumbBtn) {
      restoreNavSnapshot(Number(navCrumbBtn.getAttribute('data-nav-index')), { closePanel, refreshAll });
      return;
    }
    return next?.(e);
  }

  async function agents(e, next) {
    const taskBackBtn = e.target.closest('[data-task-view-back]');
    if (taskBackBtn) {
      e.preventDefault();
      state.viewMode = state.agentKey ? 'agent' : 'project';
      state.selectedTaskId = null;
      closePanel();
      void refreshAll();
      return;
    }
    const openSessionBtn = e.target.closest('[data-open-agent-session]');
    if (openSessionBtn) {
      e.preventDefault();
      const targetAgentKey = openSessionBtn.getAttribute('data-open-agent-session') || state.agentKey;
      const targetProjId = openSessionBtn.getAttribute('data-proj-id') || state.projId;
      const targetTaskId = openSessionBtn.getAttribute('data-task-id') || null;
      pushNavSnapshot();
      applyUiNavTransition(
        state,
        targetTaskId ? 'enter_implicit_session' : 'open_agent_session',
        { agentKey: targetAgentKey, projId: targetProjId, taskId: targetTaskId },
      );
      closePanel();
      void refreshAll();
      return;
    }
    const openTaskTreeBtn = e.target.closest('[data-open-task-tree]');
    if (openTaskTreeBtn) {
      e.preventDefault();
      const targetTaskId = openTaskTreeBtn.getAttribute('data-open-task-tree');
      const targetAgentKey = openTaskTreeBtn.getAttribute('data-agent-key') || state.agentKey;
      const targetProjId = openTaskTreeBtn.getAttribute('data-proj-id') || state.projId;
      pushNavSnapshot();
      applyUiNavTransition(state, 'open_task_tree', {
        agentKey: targetAgentKey,
        projId: targetProjId,
        taskId: targetTaskId,
      });
      closePanel();
      void refreshAll();
      return;
    }
    const enterTaskBtn = e.target.closest('[data-enter-task]');
    if (enterTaskBtn && !e.target.closest('button:not([data-enter-task])')) {
      e.preventDefault();
      const targetTaskId = enterTaskBtn.getAttribute('data-enter-task');
      const rawAgentKey = enterTaskBtn.getAttribute('data-agent-key') || state.agentKey;
      const targetProjId = enterTaskBtn.getAttribute('data-proj-id') || state.projId;
      pushNavSnapshot();
      applyUiNavTransition(state, 'enter_implicit_session', {
        agentKey: rawAgentKey,
        projId: targetProjId,
        taskId: targetTaskId,
      });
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
      applyUiNavTransition(state, 'enter_implicit_session', {
        agentKey: targetAgentKey,
        projId: targetProjId,
        scopeType: targetScope,
        taskId: targetTaskId,
      });
      setSidebarOpen(false);
      closePanel();
      void refreshAll();
      return;
    }
    const agentBtn = e.target.closest('[data-select-agent]');
    if (agentBtn) {
      const fromSidebar = Boolean(agentBtn.closest('#sidebar'));
      const nextAgentKey = agentBtn.getAttribute('data-select-agent');
      const wantsNavPush = agentBtn.hasAttribute('data-nav-push');
      if (!fromSidebar && (wantsNavPush || state.viewMode !== 'agent' || state.agentKey !== nextAgentKey)) {
        pushNavSnapshot();
      } else if (fromSidebar) {
        state.navStack = [];
      }
      setActiveRouteBaseUrl('');
      applyUiNavTransition(state, 'select_agent', {
        agentKey: nextAgentKey,
        projId: agentBtn.getAttribute('data-proj-id'),
        scopeType: agentBtn.getAttribute('data-scope-type') || 'workspace',
      });
      state.debugSelectedAgentKey = nextAgentKey;
      state.debugSelectedTaskId = null;
      state.debugPaneMode = 'callchain';
      const dbgSummary = document.getElementById('debug-summary');
      if (dbgSummary) dbgSummary.textContent = '上下文';
      if (els.chatFeedEl) delete els.chatFeedEl.dataset.lastHtml;
      if (els.tabPanelContentEl) {
        delete els.tabPanelContentEl.dataset.lastBoardHtml;
        delete els.tabPanelContentEl.dataset.renderedPanelKind;
      }
      setSidebarOpen(false);
      els.sidePanelEl?.classList.add('hidden');
      els.agentTabPanelEl?.classList.add('hidden');
      closePanel();
      renderSidebar();
      renderView();
      window.dispatchEvent(new CustomEvent('ha:agent-changed', { detail: { agentKey: nextAgentKey } }));
      void refreshAll();
      return;
    }
    const addProjBtn = e.target.closest('[data-add-proj]');
    if (addProjBtn) {
      const wsId = addProjBtn.getAttribute('data-add-proj');
      openWorkspaceModal({
        mode: 'create-proj',
        wsId,
        onSaved: async (data) => {
          if (data?.id) state.expandedProjIds.add(data.id);
          await refreshAll();
        },
      });
      return;
    }
    return next?.(e);
  }

  return { navigation, project, back, agents };
}
