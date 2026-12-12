/**
 * Operators layer: sole owner of UI runtime snapshot synchronization, SSE delta coalescing,
 * remote node snapshot hydration, and initial permissions setup check.
 */

import {
  SSE_WINDOW_EVENT_TABLE,
  resolveActiveModuleLoadSpec,
  resolveSseDeltaAction,
} from './ui-route-table.js';
import { commitUiStateDelta } from './ui-state-dag.js';
import { formatElapsed } from './checkpoint-view.js';
import { tickLiveActivityTimers } from './task-activity.js';
import { isGlobalBackgroundRefreshPaused, onGlobalEditingIdle } from './render-guard.js';

export function createRuntimeSyncController({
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
  renderChat,
  syncStartupGateModal,
  openVaultModal,
  openSettingsModal,
}) {
  let refreshInFlight = false;
  let refreshQueued = false;
  let sseRefreshTimer = null;
  let sseDeltaTimer = null;
  let sseDeltaInFlight = false;
  let pendingSseNeedsActiveSlice = false;
  let pendingSseNeedsActiveModule = false;
  let pendingSseNeedsChatQueue = false;
  const pendingSseTaskIds = new Set();
  const remoteSnapshotInFlight = new Set();

  const manualRefreshBtn = document.getElementById('manual-refresh-btn');
  const setPendingUpdateHint = (hasNewData) => {
    manualRefreshBtn?.classList.toggle('has-pending-updates', Boolean(hasNewData));
  };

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

  async function flushSseDelta() {
    if (sseDeltaInFlight || refreshInFlight) {
      scheduleSseDeltaFlush(350);
      return;
    }
    const taskIds = Array.from(pendingSseTaskIds);
    const needsActiveSlice = pendingSseNeedsActiveSlice || taskIds.length > 6;
    const needsActiveModule = pendingSseNeedsActiveModule;
    const needsChatQueue = pendingSseNeedsChatQueue;
    pendingSseTaskIds.clear();
    pendingSseNeedsActiveSlice = false;
    pendingSseNeedsActiveModule = false;
    pendingSseNeedsChatQueue = false;
    if (taskIds.length === 0 && !needsActiveSlice && !needsActiveModule && !needsChatQueue) return;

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
        const snapRes = await apiClient.getStateSnapshot({ sinceVersion: state.tasksVersion || null, activeLimit: 150 });
        if (Number(state.navEpoch || 0) !== deltaEpoch) return;
        if (snapRes?.ok && !snapRes.unchanged) {
          const res = commitUiStateDelta(state, 'state_snapshot', {
            activeTasks: snapRes.activeTasks || [],
            projection: snapRes.projection || null,
            tasksVersion: Number(snapRes.tasksVersion || 0),
          });
          for (const r of res.dirtyRegions) dirty.add(r);
        }
      }

      const loadSpec = resolveActiveModuleLoadSpec({ viewMode: state.viewMode, activePanel: state.activePanel });
      if (loadSpec.fetchChatHistory && deltaAgentKey) {
        const chatRes = await apiClient.getChatHistory(deltaAgentKey, { activeTasksOnly: true, taskLimit: 60 }).catch(() => null);
        if (Number(state.navEpoch || 0) !== deltaEpoch || state.agentKey !== deltaAgentKey) return;
        if (chatRes) {
          if (!state.chatHistoryMetaByAgent) state.chatHistoryMetaByAgent = new Map();
          const prevMeta = state.chatHistoryMetaByAgent.get(deltaAgentKey) || {};
          state.chatHistoryMetaByAgent.set(deltaAgentKey, {
            ...prevMeta,
            hasMoreBefore: Boolean(chatRes.hasMoreBefore),
            oldestSeq: Number(chatRes.oldestSeq || chatRes.messages?.[0]?.seq || prevMeta.oldestSeq || 0),
          });
          if (!chatRes.unchanged) {
            const res = commitUiStateDelta(state, 'chat_delta', {
              messages: chatRes.messages || [],
              tasks: chatRes.tasks || [],
            });
            for (const r of res.dirtyRegions) dirty.add(r);
          }
        }
      }

      if (needsChatQueue && deltaAgentKey) {
        const queueRes = await apiClient.getChatQueue(deltaAgentKey).catch(() => null);
        if (Number(state.navEpoch || 0) !== deltaEpoch || state.agentKey !== deltaAgentKey) return;
        if (queueRes) {
          state.queuedPrompts = Array.isArray(queueRes.items) ? queueRes.items : [];
          if (queueRes.busyInputMode) state.busyInputMode = queueRes.busyInputMode;
          dirty.add('main');
        }
      }

      if (needsActiveModule) dirty.add('panel');
      if (dirty.size > 0) {
        setPendingUpdateHint(false);
        await appRenderer.schedule(dirty, { immediate: true });
      }
    } finally {
      sseDeltaInFlight = false;
      if (pendingSseTaskIds.size > 0 || pendingSseNeedsActiveSlice || pendingSseNeedsActiveModule || pendingSseNeedsChatQueue) {
        scheduleSseDeltaFlush(350);
      }
    }
  }

  function scheduleBackgroundRefresh(delayMs = 500) {
    if (sseRefreshTimer) return;
    sseRefreshTimer = setTimeout(() => {
      sseRefreshTimer = null;
      if (isGlobalBackgroundRefreshPaused()) {
        onGlobalEditingIdle(() => scheduleBackgroundRefresh(250));
        return;
      }
      void refreshAll({ includeBackgroundShards: false });
    }, delayMs);
  }

  async function refreshRemoteNodeSnapshot(nodeId, { forceLoading = false } = {}) {
    const id = String(nodeId || '').trim();
    if (!id || remoteSnapshotInFlight.has(id)) return;
    remoteSnapshotInFlight.add(id);
    const prev = state.remoteNodeSnapshots[id];
    const hasPrevData = Boolean(prev && (Array.isArray(prev.workspaces) || Array.isArray(prev.globalProjects)));
    if (forceLoading || !hasPrevData) {
      state.remoteNodeSnapshots[id] = { loading: true };
      void appRenderer.schedule(['sidebar']);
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
      state.remoteNodeSnapshots[id] = hasPrevData ? { ...prev, staleError: msg } : { error: msg };
    } finally {
      remoteSnapshotInFlight.delete(id);
      void appRenderer.schedule(['sidebar']);
    }
  }

  async function refreshAll({ includeBackgroundShards = true } = {}) {
    if (refreshInFlight) { refreshQueued = true; return; }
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
      commitUiStateDelta(state, 'workspaces_sync', {
        globalProjects: wsRes.globalProjects || [],
        workspaces: wsRes.workspaces || [],
      });
      if (!state.activeNodeId) {
        state.localGlobalProjects = state.globalProjects;
        state.localWorkspaces = state.workspaces;
      } else {
        state.remoteNodeSnapshots[state.activeNodeId] = {
          ...(state.remoteNodeSnapshots[state.activeNodeId] || {}),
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

      const fetchedAgentKey = state.agentKey;
      const loadSpec = resolveActiveModuleLoadSpec({ viewMode: state.viewMode, activePanel: state.activePanel });
      const [chatRes, queueRes, liveRes, snapRes] = await Promise.all([
        loadSpec.fetchChatHistory ? apiClient.getChatHistory(fetchedAgentKey, { activeTasksOnly: true, taskLimit: 60 }) : Promise.resolve(null),
        loadSpec.fetchChatHistory && fetchedAgentKey ? apiClient.getChatQueue(fetchedAgentKey).catch(() => null) : Promise.resolve(null),
        apiClient.getLiveness(),
        apiClient.getStateSnapshot({ activeLimit: loadSpec.taskLimit }),
      ]);
      if (Number(state.navEpoch || 0) !== refreshStartEpoch || state.agentKey !== fetchedAgentKey) {
        refreshQueued = true;
        return;
      }
      if (!snapRes?.ok) throw new Error('后端状态投影接口 /api/state/snapshot 不可用');
      const projection = snapRes.projection || liveRes?.projection || null;
      const tasksVersion = Number(snapRes.tasksVersion || liveRes?.tasksVersion || 0);
      commitUiStateDelta(state, 'liveness_sync', { liveness: liveRes, projection, tasksVersion });
      commitUiStateDelta(state, 'state_snapshot', {
        activeTasks: Array.isArray(snapRes.activeTasks) ? snapRes.activeTasks : [],
        projection,
        tasksVersion,
      });
      if (chatRes) {
        if (!state.chatHistoryMetaByAgent) state.chatHistoryMetaByAgent = new Map();
        const prevMeta = state.chatHistoryMetaByAgent.get(fetchedAgentKey) || {};
        state.chatHistoryMetaByAgent.set(fetchedAgentKey, {
          ...prevMeta,
          hasMoreBefore: Boolean(chatRes.hasMoreBefore),
          oldestSeq: Number(chatRes.oldestSeq || chatRes.messages?.[0]?.seq || prevMeta.oldestSeq || 0),
        });
        commitUiStateDelta(state, 'chat_delta', { messages: chatRes.messages || [], tasks: chatRes.tasks || [] });
      }
      if (queueRes) {
        state.queuedPrompts = Array.isArray(queueRes.items) ? queueRes.items : [];
        if (queueRes.busyInputMode) state.busyInputMode = queueRes.busyInputMode;
      }
      if (state.activeNodeId) {
        state.remoteNodeSnapshots[state.activeNodeId] = {
          globalProjects: state.globalProjects,
          workspaces: state.workspaces,
          tasks: state.allTasks,
          updatedAt: Date.now(),
        };
      }
      syncStartupGateModal(liveRes?.startupGate, { apiClient, refreshAll });
      if (els.turboModeBtn) {
        const isTurbo = state.runtimeMode === 'turbo';
        els.turboModeBtn.classList.toggle('active', isTurbo);
        els.turboModeBtn.textContent = isTurbo ? 'Turbo' : '手动确认';
      }
      if (els.debugToggleBtn) els.debugToggleBtn.textContent = `Debug：${state.debug ? '开' : '关'}`;
      if (!state.ztermInfo) {
        try {
          const parsed = JSON.parse(localStorage.getItem('ha_cached_zterm_info_v1') || 'null');
          if (parsed && typeof parsed === 'object') state.ztermInfo = parsed;
        } catch {}
      }
      await appRenderer.schedule(['sidebar', 'main', 'panel'], { immediate: true });
      if (!includeBackgroundShards) { setPendingUpdateHint(false); return; }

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
          if (state.viewMode === 'agent' && curAgent) renderChat(curAgent);
        }
      });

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
          } catch {}
        }
        if (clusterRes) { state.clusterStatus = clusterRes; changed = true; }
        if (changed) void appRenderer.schedule(['sidebar']);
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
        commitUiStateDelta(state, 'background_meta', {
          clusterNodes: Array.isArray(clusterNodes) ? clusterNodes : [],
          pendingMemoryTotal: globalMemCount,
          pendingMemoryByProject: memByProj,
        });
        setPendingUpdateHint(false);
        void appRenderer.schedule(['sidebar']);
        if (state.expandedRemoteNodes?.size > 0) {
          for (const nid of state.expandedRemoteNodes) {
            if (!state.remoteNodeSnapshots?.[nid]) void refreshRemoteNodeSnapshot(nid);
          }
        }
      });
    } catch (err) {
      if (els.livenessBadgeEl) els.livenessBadgeEl.textContent = `连接异常: ${err?.message || err}`;
    } finally {
      refreshInFlight = false;
      if (refreshQueued) {
        refreshQueued = false;
        scheduleBackgroundRefresh(Number(state.navEpoch || 0) !== refreshStartEpoch ? 10 : 450);
      }
    }
  }

  function start() {
    setInterval(() => {
      if (document.hidden) return;
      for (const el of document.querySelectorAll('.live-timer[data-started-at]')) {
        const ts = el.getAttribute('data-started-at');
        if (ts) el.textContent = formatElapsed(ts);
      }
      tickLiveActivityTimers();
    }, 200);

    manualRefreshBtn?.addEventListener('click', async () => {
      setPendingUpdateHint(false);
      manualRefreshBtn.disabled = true;
      manualRefreshBtn.textContent = '刷新中…';
      try { await refreshAll(); } finally {
        manualRefreshBtn.disabled = false;
        manualRefreshBtn.textContent = '↻ 刷新';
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
          } else if (deltaAction === 'refresh_chat_queue') {
            pendingSseNeedsChatQueue = true;
            scheduleSseDeltaFlush(200);
          }
        }
        const customWinEvent = SSE_WINDOW_EVENT_TABLE[kind];
        if (customWinEvent) {
          window.dispatchEvent(new CustomEvent(customWinEvent, { detail: parsed?.data || {} }));
        }
        if (kind === 'vault.credential_required' && parsed?.data) {
          const p = parsed.data;
          void openVaultModal({
            deviceKey: p.deviceKey || '',
            machineName: p.machineName || '',
            username: p.username || '',
            credentialKind: p.credentialKind || 'sudo',
            reason: p.reason || '',
            screenshotDataUrl: p.screenshotDataUrl || '',
            onSaved: () => { void refreshAll(); },
          });
        }
      } catch {}
    });

    let lastSseAuthProbeAt = 0;
    configureRemoteAuthModal({
      getToken: () => getDaemonToken(),
      onRetry: () => { void refreshAll(); },
      onSaveToken: (tok) => { setDaemonToken(tok); void refreshAll(); },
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
      if (document.visibilityState === 'hidden') flushPendingRejectionsOnLeave();
    });
    window.addEventListener('pagehide', flushPendingRejectionsOnLeave);
    window.addEventListener('beforeunload', () => {
      flushPendingRejectionsOnLeave();
      sse.close();
    });

    void refreshAll().then(async () => {
      const params = new URLSearchParams(window.location.search || '');
      const hasSetupParam = params.get('setup') === 'permissions';
      if (!hasSetupParam && Boolean(window.__HA_CLIENT_BOOTSTRAP__?.capabilities?.remoteUiOnly)) return;
      const perms = await apiClient.getDaemonPermissions().catch(() => null);
      const pendingRequiredCount = Array.isArray(perms?.items)
        ? perms.items.filter((it) => it?.required && it?.status !== 'granted').length
        : (perms?.pendingSystemCount || 0);
      if (pendingRequiredCount === 0) {
        if (hasSetupParam && typeof window.history?.replaceState === 'function') {
          params.delete('setup');
          const qs = params.toString();
          window.history.replaceState(null, '', `${window.location.pathname}${qs ? `?${qs}` : ''}${window.location.hash || ''}`);
        }
        return;
      }
      if (document.getElementById('startup-gate-modal')) return;
      if (hasSetupParam || (perms && !perms.setupCompleted)) {
        void openSettingsModal({ tab: 'permissions', initialPerms: perms, onChanged: refreshAll });
      }
    });
  }

  return { refreshAll, refreshRemoteNodeSnapshot, start };
}
