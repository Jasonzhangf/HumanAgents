/**
 * Operators layer: sole owner of UI runtime snapshot synchronization, SSE delta coalescing,
 * dynamic node EventSource routing, generation-fenced 1-RTT project switches, and live journal sync.
 */

import {
  OVERVIEW_VIEW_MODES,
  captureNavGuard,
  isNavGuardCurrent,
  resolveActiveModuleLoadSpec,
  resolveSseDeltaAction,
  resolveSseWindowEvent,
  resolveUiViewShell,
} from './ui-route-table.js';
import { isAbortError } from '../api/client.js';
import { isSystemPermissionGranted, isTaskRuntimeBusy } from './op-table.js';
import { commitUiStateDelta } from './ui-state-dag.js';
import { formatElapsed } from './checkpoint-view.js';
import { patchTaskLiveActivityInState, tickLiveActivityTimers } from './task-activity.js';
import { isGlobalBackgroundRefreshPaused, onGlobalEditingIdle } from './render-guard.js';

export function createRuntimeSyncController({
  apiClient,
  buildDaemonUrl,
  getDaemonToken,
  setDaemonToken,
  configureRemoteAuthModal,
  state,
  findCurrentSelection,
  nodePool,
  els,
  appRenderer,
  syncProviderSelector,
  renderChat,
  refreshLiveJournal,
  syncStartupGateModal,
  openVaultModal,
  openSettingsModal,
}) {
  let refreshRunSeq = 0;
  let refreshInFlight = false;
  let refreshInFlightEpoch = -1;
  let refreshQueued = false;
  let sseRefreshTimer = null;
  let sseDeltaTimer = null;
  let sseDeltaInFlight = false;
  let fastChatTimer = null;
  let fastChatInFlight = false;
  let liveJournalTimer = null;
  let liveJournalInFlight = false;
  let backgroundShardsTimer = null;
  let anchorRefreshInFlight = false;

  let pendingSseNeedsWorkspaces = false;
  let pendingSseNeedsActiveSlice = false;
  let pendingSseNeedsActiveModule = false;
  let pendingSseNeedsChat = false;
  let pendingSseNeedsChatQueue = false;
  const pendingSseTaskIds = new Set();
  const pendingSseJournalTaskIds = new Set();
  const remoteSnapshotInFlight = new Set();

  let activeSse = null;
  let activeSseUrl = '';
  let sseEverOpened = false;
  let lastSseActivityAt = Date.now();
  let lastSseAuthProbeAt = 0;

  const LAST_SELECTION_STORAGE_KEY = 'ha_last_selection_v1';
  const manualRefreshBtn = document.getElementById('manual-refresh-btn');
  const setPendingUpdateHint = (hasNewData) => {
    manualRefreshBtn?.classList.toggle('has-pending-updates', Boolean(hasNewData));
  };

  const isSessionCurrentlyVisible = () => {
    const { agent } = findCurrentSelection();
    const shell = resolveUiViewShell({
      viewMode: state.viewMode,
      activePanel: state.activePanel,
      agentRole: agent?.role || '',
    });
    return Boolean(shell?.showAgentSession);
  };

  const persistLastLocalSelection = () => {
    if (state.activeNodeId || !state.agentKey || !state.projId) return;
    try {
      localStorage.setItem(LAST_SELECTION_STORAGE_KEY, JSON.stringify({
        projId: state.projId,
        agentKey: state.agentKey,
        scopeType: state.scopeType || 'global',
      }));
    } catch {}
  };

  const readLastLocalSelection = () => {
    if (state.activeNodeId) return null;
    try {
      const parsed = JSON.parse(localStorage.getItem(LAST_SELECTION_STORAGE_KEY) || 'null');
      if (parsed && typeof parsed.agentKey === 'string' && parsed.agentKey && typeof parsed.projId === 'string' && parsed.projId) {
        return parsed;
      }
    } catch {}
    return null;
  };

  async function hydrateEvictedTerminalTasks(evictedIds, guard) {
    if (!Array.isArray(evictedIds) || evictedIds.length === 0) return false;
    const bounded = evictedIds.slice(0, 12);
    const settled = await Promise.all(
      bounded.map((tid) => apiClient.getTaskCompact(tid).catch(() => null)),
    );
    if (!isNavGuardCurrent(state, guard)) return false;
    const tasks = [];
    let maxVer = Number(state.tasksVersion || 0);
    for (const item of settled) {
      if (item?.task?.taskId) tasks.push(item.task);
      if (Number(item?.tasksVersion || 0) > maxVer) maxVer = Number(item.tasksVersion);
    }
    if (tasks.length === 0) return false;
    commitUiStateDelta(state, 'task_patch', { tasks, tasksVersion: maxVer });
    return true;
  }

  function scheduleFastChatFlush(delayMs = 120) {
    if (fastChatTimer) return;
    fastChatTimer = setTimeout(() => {
      fastChatTimer = null;
      if (isGlobalBackgroundRefreshPaused()) {
        onGlobalEditingIdle(() => scheduleFastChatFlush(120));
        return;
      }
      void flushFastChat();
    }, delayMs);
  }

  async function flushFastChat() {
    if (fastChatInFlight) {
      scheduleFastChatFlush(140);
      return;
    }
    const needsChat = pendingSseNeedsChat;
    const needsQueue = pendingSseNeedsChatQueue;
    pendingSseNeedsChat = false;
    pendingSseNeedsChatQueue = false;
    if (!needsChat && !needsQueue) return;

    const guard = captureNavGuard(state);
    if (!guard.agentKey) return;
    fastChatInFlight = true;
    const dirty = new Set();
    try {
      const loadSpec = resolveActiveModuleLoadSpec({ viewMode: state.viewMode, activePanel: state.activePanel });
      const [chatRes, queueRes] = await Promise.all([
        (needsChat && loadSpec.fetchChatHistory)
          ? apiClient.getChatHistory(guard.agentKey, { activeTasksOnly: true, taskLimit: 60, limit: 30 }).catch(() => null)
          : Promise.resolve(null),
        needsQueue
          ? apiClient.getChatQueue(guard.agentKey).catch(() => null)
          : Promise.resolve(null),
      ]);
      if (!isNavGuardCurrent(state, guard, { checkAgent: true })) return;
      if (chatRes && !chatRes.aborted) {
        const hadHydratedSession = Boolean(
          state.chatHistoryMetaByAgent instanceof Map
            && state.chatHistoryMetaByAgent.has(guard.agentKey)
            && Array.isArray(state.messages)
            && state.messages.length > 0,
        );
        if (!state.chatHistoryMetaByAgent) state.chatHistoryMetaByAgent = new Map();
        const prevMeta = state.chatHistoryMetaByAgent.get(guard.agentKey) || {};
        state.chatHistoryMetaByAgent.set(guard.agentKey, {
          ...prevMeta,
          hasMoreBefore: Boolean(chatRes.hasMoreBefore),
          oldestSeq: Number(chatRes.oldestSeq || chatRes.messages?.[0]?.seq || prevMeta.oldestSeq || 0),
          sessionBoundaryTs: chatRes.sessionBoundaryTs || null,
        });
        if (!chatRes.unchanged || !hadHydratedSession) {
          const res = commitUiStateDelta(state, 'chat_delta', {
            messages: chatRes.messages || [],
            tasks: chatRes.tasks || [],
          });
          for (const r of res.dirtyRegions) dirty.add(r);
        }
      }
      if (queueRes && !queueRes.aborted) {
        state.queuedPrompts = Array.isArray(queueRes.items) ? queueRes.items : [];
        if (queueRes.busyInputMode) state.busyInputMode = queueRes.busyInputMode;
        dirty.add('main');
      }
      if (dirty.size > 0) {
        setPendingUpdateHint(false);
        await appRenderer.schedule(dirty, { immediate: true });
      }
    } finally {
      fastChatInFlight = false;
      if (pendingSseNeedsChat || pendingSseNeedsChatQueue) {
        scheduleFastChatFlush(140);
      }
    }
  }

  function scheduleLiveJournalFlush(delayMs = 260) {
    if (liveJournalTimer) return;
    liveJournalTimer = setTimeout(() => {
      liveJournalTimer = null;
      if (isGlobalBackgroundRefreshPaused()) {
        onGlobalEditingIdle(() => scheduleLiveJournalFlush(200));
        return;
      }
      void flushLiveJournal();
    }, delayMs);
  }

  async function flushLiveJournal() {
    if (liveJournalInFlight) {
      scheduleLiveJournalFlush(260);
      return;
    }
    const targetIds = Array.from(pendingSseJournalTaskIds);
    pendingSseJournalTaskIds.clear();
    if (targetIds.length === 0) return;

    liveJournalInFlight = true;
    const guard = captureNavGuard(state);
    try {
      const wildcard = targetIds.includes('*');
      if (typeof refreshLiveJournal === 'function') {
        await refreshLiveJournal(wildcard ? null : targetIds, guard);
      }
      if (!isNavGuardCurrent(state, guard)) return;
      if (state.activePanel === 'trace') {
        const traceEl = document.querySelector('#side-panel:not(.hidden) [data-trace-task]');
        const traceTid = traceEl?.getAttribute('data-trace-task') || '';
        if (wildcard || (traceTid && targetIds.includes(traceTid))) {
          await appRenderer.schedule(['panel'], { immediate: true });
        }
      }
      setPendingUpdateHint(false);
    } finally {
      liveJournalInFlight = false;
      if (pendingSseJournalTaskIds.size > 0) {
        scheduleLiveJournalFlush(260);
      }
    }
  }

  function scheduleSseDeltaFlush(delayMs = 280) {
    if (sseDeltaTimer) return;
    sseDeltaTimer = setTimeout(() => {
      sseDeltaTimer = null;
      if (isGlobalBackgroundRefreshPaused()) {
        onGlobalEditingIdle(() => scheduleSseDeltaFlush(220));
        return;
      }
      void flushSseDelta();
    }, delayMs);
  }

  async function flushSseDelta() {
    const curEpoch = Number(state.navEpoch || 0);
    if (sseDeltaInFlight || (refreshInFlight && refreshInFlightEpoch === curEpoch)) {
      scheduleSseDeltaFlush(240);
      return;
    }
    const taskIds = Array.from(pendingSseTaskIds);
    const needsWorkspaces = pendingSseNeedsWorkspaces;
    const needsActiveSlice = pendingSseNeedsActiveSlice || taskIds.length > 6;
    const needsActiveModule = pendingSseNeedsActiveModule;
    pendingSseTaskIds.clear();
    pendingSseNeedsWorkspaces = false;
    pendingSseNeedsActiveSlice = false;
    pendingSseNeedsActiveModule = false;
    if (taskIds.length === 0 && !needsWorkspaces && !needsActiveSlice && !needsActiveModule) return;

    sseDeltaInFlight = true;
    const refreshAtStart = refreshRunSeq;
    const guard = captureNavGuard(state);
    const dirty = new Set();
    try {
      if (needsWorkspaces) {
        const wsRes = await apiClient.getWorkspaces().catch(() => null);
        if (!isNavGuardCurrent(state, guard)) return;
        if (wsRes && !wsRes.aborted) {
          const res = commitUiStateDelta(state, 'workspaces_sync', {
            globalProjects: wsRes.globalProjects || [],
            workspaces: wsRes.workspaces || [],
          });
          for (const r of res.dirtyRegions) dirty.add(r);
        }
      }

      // A compact task may advance tasksVersion without delivering the projection.
      const sinceVersion = state.authoritativeProjection?.tasksVersion;
      if (!needsActiveSlice && taskIds.length > 0) {
        const [results, snapRes] = await Promise.all([
          Promise.all(taskIds.map((tid) => apiClient.getTaskCompact(tid).catch(() => null))),
          apiClient.getStateSnapshot({ sinceVersion, activeLimit: 150 }).catch(() => null),
        ]);
        if (refreshAtStart !== refreshRunSeq || !isNavGuardCurrent(state, guard)) return;
        const patched = [];
        let maxVer = Number(state.tasksVersion || 0);
        for (const r of results) {
          if (r?.task?.taskId) patched.push(r.task);
          if (Number(r?.tasksVersion || 0) > maxVer) maxVer = Number(r.tasksVersion);
        }
        if (patched.length > 0 || (snapRes?.ok && !snapRes.unchanged)) {
          const res = commitUiStateDelta(state, 'task_patch', {
            tasks: patched,
            ...(Array.isArray(snapRes?.activeIntakes) ? { activeIntakes: snapRes.activeIntakes } : {}),
            projection: snapRes?.projection || null,
            tasksVersion: Math.max(maxVer, Number(snapRes?.tasksVersion || 0)),
          });
          for (const r of res.dirtyRegions) dirty.add(r);
        }
      } else if (needsActiveSlice) {
        const snapRes = await apiClient.getStateSnapshot({ sinceVersion, activeLimit: 150 }).catch(() => null);
        if (refreshAtStart !== refreshRunSeq || !isNavGuardCurrent(state, guard)) return;
        if (snapRes?.ok && !snapRes.unchanged) {
          const res = commitUiStateDelta(state, 'state_snapshot', {
            activeTasks: snapRes.activeTasks || [],
            activeIntakes: Array.isArray(snapRes.activeIntakes) ? snapRes.activeIntakes : [],
            projection: snapRes.projection || null,
            tasksVersion: Number(snapRes.tasksVersion || 0),
          });
          for (const r of res.dirtyRegions) dirty.add(r);
          if (res.evictedTaskIds.length > 0) {
            const hydrated = await hydrateEvictedTerminalTasks(res.evictedTaskIds, guard);
            if (!isNavGuardCurrent(state, guard)) return;
            if (hydrated) {
              dirty.add('sidebar');
              dirty.add('main');
              dirty.add('panel');
            }
          }
        }
      }

      const loadSpec = resolveActiveModuleLoadSpec({ viewMode: state.viewMode, activePanel: state.activePanel });
      if (loadSpec.fetchChatHistory && isSessionCurrentlyVisible() && guard.agentKey) {
        const chatRes = await apiClient.getChatHistory(guard.agentKey, { activeTasksOnly: true, taskLimit: 60, limit: 30 }).catch(() => null);
        if (!isNavGuardCurrent(state, guard, { checkAgent: true })) return;
        if (chatRes && !chatRes.aborted) {
          const hadHydratedSession = Boolean(
            state.chatHistoryMetaByAgent instanceof Map
              && state.chatHistoryMetaByAgent.has(guard.agentKey)
              && Array.isArray(state.messages)
              && state.messages.length > 0,
          );
          if (!state.chatHistoryMetaByAgent) state.chatHistoryMetaByAgent = new Map();
          const prevMeta = state.chatHistoryMetaByAgent.get(guard.agentKey) || {};
          state.chatHistoryMetaByAgent.set(guard.agentKey, {
            ...prevMeta,
            hasMoreBefore: Boolean(chatRes.hasMoreBefore),
            oldestSeq: Number(chatRes.oldestSeq || chatRes.messages?.[0]?.seq || prevMeta.oldestSeq || 0),
            sessionBoundaryTs: chatRes.sessionBoundaryTs || null,
          });
          if (!chatRes.unchanged || !hadHydratedSession) {
            const res = commitUiStateDelta(state, 'chat_delta', {
              messages: chatRes.messages || [],
              tasks: chatRes.tasks || [],
            });
            for (const r of res.dirtyRegions) dirty.add(r);
          }
        }
      }

      if (needsActiveModule) {
        dirty.add('panel');
        if (OVERVIEW_VIEW_MODES.includes(state.viewMode)) {
          dirty.add('main');
        }
      }
      if (dirty.size > 0) {
        setPendingUpdateHint(false);
        await appRenderer.schedule(dirty, { immediate: true });
      }
    } finally {
      sseDeltaInFlight = false;
      if (
        pendingSseTaskIds.size > 0
        || pendingSseNeedsWorkspaces
        || pendingSseNeedsActiveSlice
        || pendingSseNeedsActiveModule
      ) {
        scheduleSseDeltaFlush(260);
      }
    }
  }

  function scheduleBackgroundRefresh(delayMs = 400) {
    if (sseRefreshTimer) return;
    sseRefreshTimer = setTimeout(() => {
      sseRefreshTimer = null;
      if (isGlobalBackgroundRefreshPaused()) {
        onGlobalEditingIdle(() => scheduleBackgroundRefresh(220));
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

  function scheduleLowPriorityBackgroundShards(guard) {
    if (backgroundShardsTimer) {
      clearTimeout(backgroundShardsTimer);
      backgroundShardsTimer = null;
    }
    backgroundShardsTimer = setTimeout(() => {
      backgroundShardsTimer = null;
      if (!isNavGuardCurrent(state, guard)) return;

      const needInitialProviders = !Array.isArray(state.providers) || state.providers.length === 0;
      void Promise.all([
        needInitialProviders ? apiClient.getRuntimeStatus().catch(() => null) : Promise.resolve(null),
        apiClient.getProviders().catch(() => null),
      ]).then(([rtStatusRes, providersRes]) => {
        if (!isNavGuardCurrent(state, guard)) return;
        if (providersRes && !providersRes.aborted && providersRes.subagentDefaults && typeof providersRes.subagentDefaults === 'object') {
          state.roleRouting = providersRes.subagentDefaults;
        }
        if (rtStatusRes && !rtStatusRes.aborted) syncProviderSelector(rtStatusRes);
        else if (providersRes && !providersRes.aborted) syncProviderSelector();
      });

      void Promise.all([
        apiClient.getZTermMachines().catch(() => null),
        apiClient.getClusterStatus().catch(() => null),
      ]).then(([ztermRes, clusterRes]) => {
        if (!isNavGuardCurrent(state, guard)) return;
        let changed = false;
        if (ztermRes && !ztermRes.aborted) {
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
        if (clusterRes && !clusterRes.aborted) {
          state.clusterStatus = clusterRes;
          changed = true;
        }
        if (changed) void appRenderer.schedule(['sidebar']);
      });

      void Promise.all([
        apiClient.getMemoryPending({ summaryOnly: true }).catch(() => null),
        nodePool.discoverNodes().catch(() => []),
      ]).then(([memPendingRes, clusterNodes]) => {
        if (!isNavGuardCurrent(state, guard)) return;
        if (memPendingRes?.aborted) return;
        const memByProj = new Map();
        let globalMemCount = 0;
        if (memPendingRes?.summaryOnly) {
          globalMemCount = Number(memPendingRes.globalTotal || 0);
          const rawByProj = memPendingRes.byProject && typeof memPendingRes.byProject === 'object' ? memPendingRes.byProject : {};
          for (const [pid, cnt] of Object.entries(rawByProj)) {
            const n = Number(cnt || 0);
            if (pid && n > 0) memByProj.set(pid, n);
          }
        } else {
          const memItems = Array.isArray(memPendingRes?.items)
            ? memPendingRes.items
            : (Array.isArray(memPendingRes?.grouped) ? memPendingRes.grouped.flatMap((g) => (Array.isArray(g.items) ? g.items : [])) : []);
          const defaultGlobalProjId = state.globalProjects?.[0]?.id || 'global';
          for (const item of memItems) {
            if (item?.scope !== 'project_memory' || !item?.projectId || item.projectId === defaultGlobalProjId) globalMemCount += 1;
            else memByProj.set(item.projectId, (memByProj.get(item.projectId) || 0) + 1);
          }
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
    }, 120);
  }

  function syncEventStreamTarget() {
    if (typeof EventSource === 'undefined') return;
    const targetUrl = buildDaemonUrl('/api/events');
    if (activeSse && activeSseUrl === targetUrl) return;
    if (activeSse) {
      try { activeSse.close(); } catch {}
      activeSse = null;
    }
    activeSseUrl = targetUrl;
    sseEverOpened = false;
    const sse = apiClient.openEventStream('/api/events');
    activeSse = sse;

    sse.onopen = () => {
      if (activeSse !== sse) return;
      lastSseActivityAt = Date.now();
      const wasReconnect = sseEverOpened;
      sseEverOpened = true;
      if (wasReconnect && !document.hidden) {
        pendingSseNeedsActiveSlice = true;
        pendingSseNeedsChat = true;
        pendingSseNeedsActiveModule = true;
        scheduleSseDeltaFlush(60);
        scheduleFastChatFlush(60);
      }
    };

    sse.addEventListener('snapshot', (ev) => {
      if (activeSse !== sse) return;
      lastSseActivityAt = Date.now();
      if (document.hidden) return;
      let isLagged = false;
      if (ev?.data) {
        try { isLagged = Boolean(JSON.parse(ev.data)?.lagged); } catch {}
      }
      if (refreshInFlight && !isLagged) return;
      pendingSseNeedsActiveSlice = true;
      pendingSseNeedsChat = true;
      if (isLagged) pendingSseNeedsActiveModule = true;
      scheduleSseDeltaFlush(isLagged ? 60 : 250);
      scheduleFastChatFlush(isLagged ? 60 : 200);
    });

    const SSE_DELTA_ACTION_HANDLER_TABLE = Object.freeze({
      patch_task: ({ parsed }) => {
        const tid = String(parsed?.data?.taskId || parsed?.taskId || '').trim();
        if (tid) pendingSseTaskIds.add(tid);
        else pendingSseNeedsActiveSlice = true;
        scheduleSseDeltaFlush(250);
      },
      refresh_chat: ({ kind, parsed }) => {
        const evAgent = String(parsed?.data?.agentKey || '').trim();
        if (
          parsed?.data?.rollbackBeforeSeq
          || parsed?.data?.cleared
          || parsed?.data?.newSession
          || parsed?.data?.isCompactionSummary
        ) {
          apiClient.invalidateChatCache?.(evAgent || state.agentKey || null);
        }
        if (!evAgent || !state.agentKey || evAgent === state.agentKey) {
          pendingSseNeedsChat = true;
          scheduleFastChatFlush(100);
        }
        if (kind === 'comm.message' && state.activePanel === 'inbox') {
          pendingSseNeedsActiveModule = true;
          scheduleSseDeltaFlush(220);
        }
      },
      refresh_live_journal: ({ parsed }) => {
        const data = parsed?.data || parsed || {};
        const tid = String(data.taskId || '').trim();
        if (tid && (data.lastActivityAt || data.liveStats)) {
          const patched = patchTaskLiveActivityInState(
            state,
            tid,
            data.lastActivityAt || data.liveStats?.lastActivityAt || null,
            data.liveStats || null,
          );
          if (patched) {
            void appRenderer.schedule(['main']);
          }
        }
        pendingSseJournalTaskIds.add(tid || '*');
        scheduleLiveJournalFlush(260);
      },
      refresh_chat_queue: () => {
        pendingSseNeedsChatQueue = true;
        scheduleFastChatFlush(120);
      },
      refresh_active_module: ({ kind, parsed }) => {
        const evProj = String(parsed?.data?.projectId || '').trim();
        const activeProj = state.projId || 'global';
        if (!(state.dirtyProjectCenterIds instanceof Set)) {
          state.dirtyProjectCenterIds = new Set();
        }
        state.dirtyProjectCenterIds.add(evProj || activeProj);
        if (evProj && evProj !== activeProj && !['global-dashboard', 'memory-approvals'].includes(state.viewMode)) {
          return;
        }
        const panel = state.activePanel;
        const vm = state.viewMode;
        if (kind.startsWith('bug.')) {
          if (panel === 'bugs' || vm === 'global-dashboard') {
            pendingSseNeedsActiveModule = true;
            scheduleSseDeltaFlush(300);
          }
          return;
        }
        if (kind.startsWith('patrol.')) {
          if (panel === 'patrol') {
            pendingSseNeedsActiveModule = true;
            scheduleSseDeltaFlush(300);
          }
          return;
        }
        if (kind === 'inbox.updated') {
          if (panel === 'inbox') {
            pendingSseNeedsActiveModule = true;
            scheduleSseDeltaFlush(300);
          }
          return;
        }
        if (kind.startsWith('memory.reconcile.')) {
          if (vm === 'memory-approvals') {
            pendingSseNeedsActiveModule = true;
            scheduleSseDeltaFlush(300);
          }
          return;
        }
        if (kind.startsWith('design.')) {
          if (panel === 'design' || panel === 'board' || panel === 'overview') {
            pendingSseNeedsActiveModule = true;
            scheduleSseDeltaFlush(300);
          }
          return;
        }
        if (kind === 'swarm.board_message') {
          if (panel === 'overview' || panel === 'board') {
            pendingSseNeedsActiveModule = true;
            scheduleSseDeltaFlush(300);
          }
          return;
        }
        if (kind.startsWith('ticket.')) {
          pendingSseNeedsActiveSlice = true;
          if (panel === 'tickets' || panel === 'board' || panel === 'overview' || OVERVIEW_VIEW_MODES.includes(vm)) {
            pendingSseNeedsActiveModule = true;
          }
          scheduleSseDeltaFlush(300);
          return;
        }
        pendingSseNeedsActiveSlice = true;
        pendingSseNeedsActiveModule = true;
        scheduleSseDeltaFlush(300);
      },
      refresh_workspaces: () => {
        pendingSseNeedsWorkspaces = true;
        pendingSseNeedsActiveSlice = true;
        scheduleSseDeltaFlush(320);
      },
    });

    const SSE_SPECIAL_EVENT_HANDLER_TABLE = Object.freeze({
      'vault.credential_required': ({ parsed }) => {
        const p = parsed?.data;
        if (!p) return;
        void openVaultModal({
          deviceKey: p.deviceKey || '',
          machineName: p.machineName || '',
          username: p.username || '',
          credentialKind: p.credentialKind || 'sudo',
          reason: p.reason || '',
          screenshotDataUrl: p.screenshotDataUrl || '',
          onSaved: () => { void refreshAll(); },
        });
      },
    });

    sse.addEventListener('update', (ev) => {
      if (activeSse !== sse) return;
      lastSseActivityAt = Date.now();
      if (!document.hidden) setPendingUpdateHint(true);
      if (!ev?.data) return;
      try {
        const parsed = JSON.parse(ev.data);
        const kind = String(parsed?.kind || '');
        const deltaAction = resolveSseDeltaAction(kind);
        if (!document.hidden && deltaAction) {
          const deltaHandler = SSE_DELTA_ACTION_HANDLER_TABLE[deltaAction];
          if (deltaHandler) deltaHandler({ kind, parsed });
        }
        const customWinEvent = resolveSseWindowEvent(kind);
        if (customWinEvent) {
          window.dispatchEvent(new CustomEvent(customWinEvent, { detail: parsed?.data || {} }));
        }
        const specialHandler = SSE_SPECIAL_EVENT_HANDLER_TABLE[kind];
        if (specialHandler) specialHandler({ kind, parsed });
      } catch {}
    });

    sse.onerror = () => {
      if (activeSse !== sse) return;
      if (els.livenessBadgeEl) els.livenessBadgeEl.textContent = '重连中';
      const now = Date.now();
      if (now - lastSseAuthProbeAt >= 10_000) {
        lastSseAuthProbeAt = now;
        void apiClient.getHealth().catch(() => {});
      }
    };
  }

  async function refreshAnchorSidebar(includeDirectory = false) {
    if (!state.activeNodeId || anchorRefreshInFlight) return;
    anchorRefreshInFlight = true;
    try {
      const sinceVersion = state.localSidebarSnapshot?.tasksVersion;
      const local = await apiClient.getAnchorSnapshot({ sinceVersion });
      if (!state.activeNodeId || !local?.ok || (local.unchanged && !includeDirectory)) return;
      if (includeDirectory || sinceVersion == null) {
        const directory = await apiClient.getAnchorWorkspaces();
        if (!state.activeNodeId || directory.aborted) return;
        state.localGlobalProjects = directory.globalProjects || [];
        state.localWorkspaces = directory.workspaces || [];
      }
      if (!local.unchanged) state.localSidebarSnapshot = local;
      void appRenderer.schedule(['sidebar']);
    } catch (err) {
      if (!isAbortError(err)) console.warn('本机工作区状态读取失败', err);
    } finally {
      anchorRefreshInFlight = false;
    }
  }

  async function refreshAll({ includeBackgroundShards = true } = {}) {
    syncEventStreamTarget();
    const currentEpoch = Number(state.navEpoch || 0);
    // If an in-flight refresh belongs to the SAME navigation epoch, coalesce onto its trailing edge.
    // If the user navigated to a new project/agent/node (`currentEpoch !== refreshInFlightEpoch`),
    // preempt immediately in parallel instead of blocking behind the dead slow-network request!
    if (refreshInFlight && refreshInFlightEpoch === currentEpoch) {
      refreshQueued = true;
      return;
    }

    const runId = ++refreshRunSeq;
    refreshInFlight = true;
    refreshInFlightEpoch = currentEpoch;
    let usedSavedHint = false;
    if (!state.agentKey && !state.projId && !state.activeNodeId) {
      const savedSel = readLastLocalSelection();
      if (savedSel) {
        state.projId = savedSel.projId;
        state.agentKey = savedSel.agentKey;
        state.scopeType = savedSel.scopeType || 'global';
        usedSavedHint = true;
      }
    }
    const startGuard = captureNavGuard(state);
    const loadSpec = resolveActiveModuleLoadSpec({ viewMode: state.viewMode, activePanel: state.activePanel });
    const sessionVisibleOnStart = isSessionCurrentlyVisible();
    const blockFirstPaintOnChat = Boolean(loadSpec.fetchChatHistory && sessionVisibleOnStart);

    try {
      let wsRes = null;
      let chatRes = null;
      let queueRes = null;
      let liveRes = null;
      let snapRes = null;
      let fetchedAgentKey = state.agentKey || null;

      if (fetchedAgentKey) {
        // 1-RTT Fast Path: selection is already known (or restored from localStorage), fetch critical Tier-1 slices concurrently.
        [wsRes, chatRes, queueRes, liveRes, snapRes] = await Promise.all([
          apiClient.getWorkspaces(),
          blockFirstPaintOnChat
            ? apiClient.getChatHistory(fetchedAgentKey, { activeTasksOnly: true, taskLimit: 60, limit: 30 }).catch(() => null)
            : Promise.resolve(null),
          blockFirstPaintOnChat
            ? apiClient.getChatQueue(fetchedAgentKey).catch(() => null)
            : Promise.resolve(null),
          apiClient.getLiveness(),
          apiClient.getStateSnapshot({ activeLimit: loadSpec.taskLimit }),
        ]);
      } else {
        // Fresh profile / E2E cold-boot: fetch workspaces, liveness, and state snapshot concurrently in 1 RTT!
        [wsRes, liveRes, snapRes] = await Promise.all([
          apiClient.getWorkspaces(),
          apiClient.getLiveness(),
          apiClient.getStateSnapshot({ activeLimit: loadSpec.taskLimit }),
        ]);
        if (runId !== refreshRunSeq || !isNavGuardCurrent(state, startGuard)) return;
        commitUiStateDelta(state, 'workspaces_sync', {
          globalProjects: wsRes?.globalProjects || [],
          workspaces: wsRes?.workspaces || [],
        });
        const sel = findCurrentSelection();
        if (!state.agentKey && sel.agent) state.agentKey = sel.agent.key;
        if (!state.projId && sel.proj) state.projId = sel.proj.id;
        if (sel.scopeType) state.scopeType = sel.scopeType;
        fetchedAgentKey = state.agentKey || null;
        if (blockFirstPaintOnChat && fetchedAgentKey) {
          [chatRes, queueRes] = await Promise.all([
            apiClient.getChatHistory(fetchedAgentKey, { activeTasksOnly: true, taskLimit: 60, limit: 30 }).catch(() => null),
            apiClient.getChatQueue(fetchedAgentKey).catch(() => null),
          ]);
        }
      }

      if (
        runId !== refreshRunSeq
        || !isNavGuardCurrent(state, startGuard)
        || (fetchedAgentKey && state.agentKey && state.agentKey !== fetchedAgentKey)
      ) {
        return;
      }

      if (wsRes) {
        commitUiStateDelta(state, 'workspaces_sync', {
          globalProjects: wsRes.globalProjects || [],
          workspaces: wsRes.workspaces || [],
        });
      }

      if (!state.activeNodeId) {
        state.localGlobalProjects = state.globalProjects;
        state.localWorkspaces = state.workspaces;
      } else {
        state.remoteNodeSnapshots[state.activeNodeId] = {
          ...(state.remoteNodeSnapshots[state.activeNodeId] || {}),
          globalProjects: state.globalProjects,
          workspaces: state.workspaces,
        };
        void refreshAnchorSidebar(true);
      }

      const sel = findCurrentSelection();
      if (usedSavedHint && (sel.proj?.id !== state.projId || sel.agent?.key !== state.agentKey)) {
        state.projId = sel.proj?.id || null;
        state.agentKey = sel.agent?.key || null;
        state.scopeType = sel.scopeType || 'global';
        fetchedAgentKey = state.agentKey;
        chatRes = null;
        queueRes = null;
      }
      if (!state.agentKey && sel.agent) state.agentKey = sel.agent.key;
      if (!state.projId && sel.proj) state.projId = sel.proj.id;
      persistLastLocalSelection();
      if (!blockFirstPaintOnChat && loadSpec.fetchChatHistory && state.agentKey) {
        pendingSseNeedsChat = true;
        pendingSseNeedsChatQueue = true;
        scheduleFastChatFlush(160);
      }

      if (!snapRes?.ok) throw new Error('后端状态投影接口 /api/state/snapshot 不可用');
      const projection = snapRes.projection || liveRes?.projection || null;
      const tasksVersion = Number(snapRes.tasksVersion || liveRes?.tasksVersion || 0);
      commitUiStateDelta(state, 'liveness_sync', { liveness: liveRes, projection, tasksVersion });
      const snapCommit = commitUiStateDelta(state, 'state_snapshot', {
        activeTasks: Array.isArray(snapRes.activeTasks) ? snapRes.activeTasks : [],
        activeIntakes: Array.isArray(snapRes.activeIntakes) ? snapRes.activeIntakes : [],
        projection,
        tasksVersion,
      });
      if (chatRes && !chatRes.aborted) {
        const targetAk = fetchedAgentKey;
        if (targetAk) {
          if (!state.chatHistoryMetaByAgent) state.chatHistoryMetaByAgent = new Map();
          const prevMeta = state.chatHistoryMetaByAgent.get(targetAk) || {};
          state.chatHistoryMetaByAgent.set(targetAk, {
            ...prevMeta,
            hasMoreBefore: Boolean(chatRes.hasMoreBefore),
            oldestSeq: Number(chatRes.oldestSeq || chatRes.messages?.[0]?.seq || prevMeta.oldestSeq || 0),
            sessionBoundaryTs: chatRes.sessionBoundaryTs || null,
          });
        }
        commitUiStateDelta(state, 'chat_delta', { messages: chatRes.messages || [], tasks: chatRes.tasks || [] });
      }
      if (queueRes && !queueRes.aborted) {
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

      const activeGuard = captureNavGuard(state);
      await appRenderer.schedule(['sidebar', 'main', 'panel'], { immediate: true });
      if (snapCommit.evictedTaskIds.length > 0) {
        void hydrateEvictedTerminalTasks(snapCommit.evictedTaskIds, activeGuard).then((hydrated) => {
          if (hydrated && isNavGuardCurrent(state, activeGuard)) {
            void appRenderer.schedule(['sidebar', 'main', 'panel']);
          }
        });
      }
      if (!includeBackgroundShards) {
        setPendingUpdateHint(false);
        return;
      }
      scheduleLowPriorityBackgroundShards(activeGuard);
    } catch (err) {
      if (isAbortError(err) || runId !== refreshRunSeq) return;
      if (els.livenessBadgeEl) {
        const nodeHint = state.activeNodeId ? `（远端节点 ${state.activeNodeId}）` : '';
        els.livenessBadgeEl.textContent = `连接异常${nodeHint}: ${err?.message || err}`;
      }
    } finally {
      if (runId === refreshRunSeq) {
        refreshInFlight = false;
        if (refreshQueued) {
          refreshQueued = false;
          scheduleBackgroundRefresh(Number(state.navEpoch || 0) !== startGuard.navEpoch ? 10 : 350);
        }
        if (
          pendingSseTaskIds.size > 0
          || pendingSseNeedsWorkspaces
          || pendingSseNeedsActiveSlice
          || pendingSseNeedsActiveModule
        ) {
          scheduleSseDeltaFlush(60);
        }
      }
    }
  }

  function ensureSessionHydrated() {
    if (!state.agentKey) return;
    const hasLoadedMeta = Boolean(state.chatHistoryMetaByAgent instanceof Map && state.chatHistoryMetaByAgent.has(state.agentKey));
    if (!hasLoadedMeta || pendingSseNeedsChat || pendingSseNeedsChatQueue) {
      pendingSseNeedsChat = true;
      pendingSseNeedsChatQueue = true;
      if (fastChatTimer) {
        clearTimeout(fastChatTimer);
        fastChatTimer = null;
      }
      void flushFastChat();
    }
  }

  function start() {
    setInterval(() => {
      if (document.hidden) return;
      const hasActiveWork = (state.activeIntakes?.length > 0)
        || Boolean(state.pendingIntakeStartedAt)
        || (state.allTasks || []).some((t) => t && !t.archived && isTaskRuntimeBusy(t));
      if (!hasActiveWork) return;
      for (const el of document.querySelectorAll('.live-timer[data-started-at]')) {
        const ts = el.getAttribute('data-started-at');
        if (ts) el.textContent = formatElapsed(ts);
      }
      tickLiveActivityTimers();
    }, 200);

    // Lightweight 15s SSE silence watchdog: uses O(1) `sinceVersion` + ETag 304 checks (~45B when idle)
    // so proxy-buffered or dropped SSE packets self-heal automatically on slow mobile/tunnel networks.
    setInterval(() => {
      if (document.hidden || isGlobalBackgroundRefreshPaused()) return;
      // The focused stream carries no activity events for the local workspace tree.
      if (state.activeNodeId) void refreshAnchorSidebar();
      if (refreshInFlight || sseDeltaInFlight) return;
      if (Date.now() - lastSseActivityAt < 15_000) return;
      pendingSseNeedsActiveSlice = true;
      pendingSseNeedsChat = true;
      scheduleSseDeltaFlush(60);
      scheduleFastChatFlush(60);
    }, 5_000);

    manualRefreshBtn?.addEventListener('click', async () => {
      setPendingUpdateHint(false);
      manualRefreshBtn.disabled = true;
      manualRefreshBtn.textContent = '刷新中…';
      try { await refreshAll(); } finally {
        manualRefreshBtn.disabled = false;
        manualRefreshBtn.textContent = '↻ 刷新';
      }
    });

    configureRemoteAuthModal({
      getToken: () => getDaemonToken(),
      onRetry: () => { void refreshAll(); },
      onSaveToken: (tok) => { setDaemonToken(tok); void refreshAll(); },
    });

    syncEventStreamTarget();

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
      } else if (document.visibilityState === 'visible') {
        pendingSseNeedsActiveSlice = true;
        pendingSseNeedsChat = true;
        pendingSseNeedsActiveModule = true;
        scheduleSseDeltaFlush(50);
        scheduleFastChatFlush(50);
      }
    });
    window.addEventListener('pagehide', flushPendingRejectionsOnLeave);
    window.addEventListener('beforeunload', () => {
      flushPendingRejectionsOnLeave();
      if (activeSse) {
        try { activeSse.close(); } catch {}
        activeSse = null;
      }
    });

    void refreshAll().then(async () => {
      const params = new URLSearchParams(window.location.search || '');
      const hasSetupParam = params.get('setup') === 'permissions';
      if (!hasSetupParam && Boolean(window.__HA_CLIENT_BOOTSTRAP__?.capabilities?.remoteUiOnly)) return;
      const perms = await apiClient.getDaemonPermissions().catch(() => null);
      const pendingRequiredCount = Array.isArray(perms?.items)
        ? perms.items.filter((it) => it?.required && !isSystemPermissionGranted(it)).length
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

  return { refreshAll, refreshRemoteNodeSnapshot, syncEventStreamTarget, ensureSessionHydrated, start };
}
