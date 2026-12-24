/**
 * Operators layer: thin host I/O actuator for UI runtime snapshot synchronization,
 * driven by the pure four-slot decision chips in `runtime-sync-chips.js`.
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
import {
  SYNC_LANE_SPEC_TABLE,
  UiBootTierPlanChip,
  UiSseFlushBatchChip,
  UiSseIntakeChip,
  applySseIntakePlanToLedger,
  createSyncCircuitLedger,
  hasPendingSseDeltaWork,
} from './runtime-sync-chips.js';
import { MAIN_TAB_PANELS } from '../state/store.js';
import { isAbortError } from '../api/client.js';
import { SESSION_HISTORY_WINDOW_POLICY } from './op-table.js';
import { isSystemPermissionGranted, isTaskRuntimeBusy } from './op-table.js';
import { commitUiStateDelta } from './ui-state-dag.js';
import { formatElapsed, formatElapsedChinese } from './checkpoint-view.js';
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
  renderComposerContextIndicator,
  refreshLiveJournal,
  syncStartupGateModal,
  openVaultModal,
  openSettingsModal,
}) {
  const ledger = createSyncCircuitLedger();
  const LAST_SELECTION_STORAGE_KEY = 'ha_last_selection_v1';
  const manualRefreshBtn = document.getElementById('manual-refresh-btn');
  const setPendingUpdateHint = (hasNewData) => {
    manualRefreshBtn?.classList.toggle('has-pending-updates', Boolean(hasNewData));
  };

  const readCurrentSelection = () => (
    typeof findCurrentSelection === 'function'
      ? findCurrentSelection()
      : { ws: null, proj: null, agent: null }
  );

  const isSessionCurrentlyVisible = () => {
    const { agent } = readCurrentSelection();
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
        activePanel: state.activePanel ?? null,
      }));
    } catch {}
  };

  const readLastLocalSelection = () => {
    if (state.activeNodeId) return null;
    try {
      const params = new URLSearchParams(window.location.search || '');
      const urlProj = String(params.get('project') || '').trim();
      const urlAgent = String(params.get('agent') || '').trim();
      if (urlProj || urlAgent) {
        const derivedProj = urlProj || (urlAgent.includes(':') ? urlAgent.split(':')[0] : 'global') || 'global';
        const derivedAgent = urlAgent || (derivedProj === 'global' ? 'global:ceo' : `${derivedProj}:explicit`);
        return {
          source: 'url',
          projId: derivedProj,
          agentKey: derivedAgent,
          scopeType: derivedProj === 'global' ? 'global' : 'workspace',
          hasExplicitPanel: false,
          activePanel: null,
        };
      }
    } catch {}
    try {
      const parsed = JSON.parse(localStorage.getItem(LAST_SELECTION_STORAGE_KEY) || 'null');
      if (parsed && typeof parsed.agentKey === 'string' && parsed.agentKey && typeof parsed.projId === 'string' && parsed.projId) {
        const hasExplicitPanel = Object.prototype.hasOwnProperty.call(parsed, 'activePanel');
        return {
          source: 'storage',
          projId: parsed.projId,
          agentKey: parsed.agentKey,
          scopeType: parsed.scopeType || (parsed.projId === 'global' ? 'global' : 'workspace'),
          hasExplicitPanel,
          activePanel: hasExplicitPanel ? (parsed.activePanel ?? null) : null,
        };
      }
    } catch {}
    return null;
  };

  const flushPendingRejectionsOnLeave = () => {
    if (!state.hasUnflushedMemoryRejections) return;
    state.hasUnflushedMemoryRejections = false;
    if (typeof navigator !== 'undefined' && typeof navigator.sendBeacon === 'function') {
      const payload = new Blob(
        [JSON.stringify({ op: 'flush_rejection_reflection' })],
        { type: 'application/json' },
      );
      navigator.sendBeacon(buildDaemonUrl('/api/op/memory/global'), payload);
    } else {
      void apiClient.flushMemoryRejectionReflection();
    }
  };

  function syncSessionsMap(agentKey, sessions) {
    if (!agentKey || !Array.isArray(sessions)) return false;
    if (!(state.sessionsByAgent instanceof Map)) state.sessionsByAgent = new Map();
    const prev = state.sessionsByAgent.get(agentKey);
    const prevSig = Array.isArray(prev)
      ? prev.map((s) => `${s.sessionId}:${s.title}:${s.updatedAt}:${s.messageCount}:${s.hasLiveTask ? 1 : 0}`).join('|')
      : '';
    const nextSig = sessions
      .map((s) => `${s.sessionId}:${s.title}:${s.updatedAt}:${s.messageCount}:${s.hasLiveTask ? 1 : 0}`)
      .join('|');
    state.sessionsByAgent.set(agentKey, sessions);
    return prevSig !== nextSig;
  }

  function hydrateAllAgentSessions(guard = null) {
    return apiClient.getAgentSessions({ limit: 30 }).then((res) => {
      if (guard && !isNavGuardCurrent(state, guard)) return;
      if (!res || res.aborted || !res.byAgent || typeof res.byAgent !== 'object') return;
      let changed = false;
      for (const [ak, list] of Object.entries(res.byAgent)) {
        if (syncSessionsMap(ak, list)) changed = true;
      }
      if (changed) void appRenderer.schedule(['sidebar', 'main']);
    }).catch((err) => { console.warn('[runtime-sync] background refresh failed', err); });
  }

  function commitHydratedChatResponse(agentKey, chatRes, dirtySet = null) {
    if (!chatRes || chatRes.aborted || !agentKey) return;
    const commitPlan = UiBootTierPlanChip.evaluateChatCommit({
      agentKey,
      activeAgentKey: state.agentKey || '',
      hydratedChatAgentKey: state.hydratedChatAgentKey || null,
      unchanged: Boolean(chatRes.unchanged),
      hasDirtySet: Boolean(dirtySet),
    });
    if (commitPlan.action === 'drop_stale_agent') return;
    if (Array.isArray(chatRes.sessions)) {
      const sessionsChanged = syncSessionsMap(agentKey, chatRes.sessions);
      if (sessionsChanged && dirtySet) {
        dirtySet.add('sidebar');
        dirtySet.add('main');
      }
    }
    if (agentKey === state.agentKey && chatRes.sessionId) {
      const nextSid = String(chatRes.sessionId).trim();
      if (nextSid && state.activeSessionId !== nextSid) {
        state.activeSessionId = nextSid;
        if (dirtySet) {
          dirtySet.add('sidebar');
          dirtySet.add('main');
        }
      }
    }
    if (!state.chatHistoryMetaByAgent) state.chatHistoryMetaByAgent = new Map();
    const prevMeta = state.chatHistoryMetaByAgent.get(agentKey) || {};
    state.chatHistoryMetaByAgent.set(agentKey, {
      ...prevMeta,
      hasMoreBefore: Boolean(chatRes.hasMoreBefore),
      oldestSeq: Number(chatRes.oldestSeq || chatRes.messages?.[0]?.seq || prevMeta.oldestSeq || 0),
      sessionBoundaryTs: chatRes.sessionBoundaryTs || null,
    });
    if (commitPlan.action === 'commit_chat_delta') {
      const incoming = Array.isArray(chatRes.messages) ? chatRes.messages.slice() : [];
      const nowMs = Date.now();
      const recentServerUsers = incoming
        .filter((m) => m?.data?.role === 'user')
        .slice(-5)
        .map((m) => String(m?.data?.content || '').trim());
      const queuedTexts = (state.queuedPrompts || [])
        .filter((q) => !q?.agentKey || q.agentKey === agentKey)
        .map((q) => String(q?.text || '').trim());
      const pendingOptimistics = (state.messages || []).filter((m) => {
        if (!m?._optimistic || m._optimisticAgentKey !== agentKey) return false;
        if (nowMs - Number(m._optimisticAt || 0) >= 30000) return false;
        const txt = String(m?.data?.content || '').trim();
        return txt && !recentServerUsers.includes(txt) && !queuedTexts.includes(txt);
      });
      const mergedMessages = pendingOptimistics.length > 0
        ? [...incoming, ...pendingOptimistics]
        : incoming;
      const res = commitUiStateDelta(state, 'chat_delta', {
        messages: mergedMessages,
        tasks: chatRes.tasks || [],
      });
      state.hydratedChatAgentKey = agentKey;
      if (dirtySet) {
        for (const r of res.dirtyRegions) dirtySet.add(r);
      }
    }
    if (chatRes.contextBudget && typeof chatRes.contextBudget === 'object') {
      if (!(state.contextBudgetByAgent instanceof Map)) state.contextBudgetByAgent = new Map();
      state.contextBudgetByAgent.set(agentKey, chatRes.contextBudget);
      if (agentKey === state.agentKey && typeof renderComposerContextIndicator === 'function') {
        renderComposerContextIndicator({ key: agentKey });
      }
    }
  }

  async function hydrateEvictedTerminalTasks(evictedIds, guard) {
    if (!Array.isArray(evictedIds) || evictedIds.length === 0) return false;
    const bounded = evictedIds.slice(0, 12);
    const settled = await Promise.all(
      bounded.map((tid) => apiClient.getTaskCompact(tid).catch((err) => (console.warn('[runtime-sync] request failed', err), null))),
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

  const LANE_EXECUTOR_TABLE = {
    fastChat: () => flushFastChat(),
    liveJournal: () => flushLiveJournal(),
    sseDelta: () => flushSseDelta(),
    backgroundRefresh: () => refreshAll({ includeBackgroundShards: false }),
    lowPriorityShards: (guard) => runLowPriorityBackgroundShards(guard),
  };

  function cancelLaneTimer(laneKey) {
    const slot = ledger.lanes[laneKey];
    if (slot?.timer) {
      clearTimeout(slot.timer);
      slot.timer = null;
    }
  }

  function scheduleLane(laneKey, delayMs = null, guard = null) {
    const spec = SYNC_LANE_SPEC_TABLE[laneKey];
    const slot = ledger.lanes[laneKey];
    const exec = LANE_EXECUTOR_TABLE[laneKey];
    if (!spec || !slot || !exec) return;
    if (slot.timer) {
      if (!spec.replaceExisting) return;
      clearTimeout(slot.timer);
      slot.timer = null;
    }
    if (guard !== null) slot.guard = guard;
    const waitMs = typeof delayMs === 'number' ? delayMs : spec.defaultDelayMs;
    slot.timer = setTimeout(() => {
      slot.timer = null;
      if (spec.respectEditingPause && isGlobalBackgroundRefreshPaused()) {
        onGlobalEditingIdle(() => scheduleLane(laneKey, spec.idleResumeDelayMs, slot.guard));
        return;
      }
      const activeGuard = slot.guard;
      slot.guard = null;
      void exec(activeGuard);
    }, waitMs);
  }

  function enactIntakePlan(plan, { parsed = null } = {}) {
    if (!plan || plan.matchedRule === 'none') return;
    if (
      plan.addJournalTaskId
      && plan.addJournalTaskId !== '*'
      && (parsed?.kind === 'task.started' || parsed?.kind === 'task.reopened')
    ) {
      state.focusedJournalHtmlByTask?.delete?.(plan.addJournalTaskId);
    }
    applySseIntakePlanToLedger(ledger, plan);
    if (plan.dirtyProjectId) {
      if (!(state.dirtyProjectCenterIds instanceof Set)) {
        state.dirtyProjectCenterIds = new Set();
      }
      state.dirtyProjectCenterIds.add(plan.dirtyProjectId);
    }
    if (plan.invalidateChatAgentKey) {
      const target = plan.invalidateChatAgentKey === '*' ? null : plan.invalidateChatAgentKey;
      apiClient.invalidateChatCache?.(target);
    }
    if (plan.patchLiveActivity) {
      const data = parsed?.data || parsed || {};
      const tid = String(data.taskId || '').trim();
      const patched = patchTaskLiveActivityInState(
        state,
        tid,
        data.lastActivityAt || data.liveStats?.lastActivityAt || null,
        data.liveStats || null,
        data.lastExecutionAt || data.liveStats?.lastExecutionAt || null,
      );
      if (patched) void appRenderer.schedule(['main']);
    }
    if (plan.refreshAnchorSidebar) void refreshAnchorSidebar();
    if (plan.flushMemoryRejections) flushPendingRejectionsOnLeave();
    if (plan.probeHealth) void apiClient.getHealth?.().catch((err) => { console.warn('[runtime-sync] background refresh failed', err); });
    for (const s of plan.schedules) {
      scheduleLane(s.lane, s.delayMs);
    }
  }

  async function flushFastChat() {
    const slot = ledger.lanes.fastChat;
    if (slot.inFlight) {
      scheduleLane('fastChat', SYNC_LANE_SPEC_TABLE.fastChat.busyRetryDelayMs);
      return;
    }
    const needsChat = ledger.pending.chat;
    const needsQueue = ledger.pending.chatQueue;
    ledger.pending.chat = false;
    ledger.pending.chatQueue = false;
    if (!needsChat && !needsQueue) return;

    const guard = captureNavGuard(state);
    if (!guard.agentKey) return;
    slot.inFlight = true;
    const dirty = new Set();
    try {
      const loadSpec = resolveActiveModuleLoadSpec({ viewMode: state.viewMode, activePanel: state.activePanel });
      const reqSessionId = state.activeSessionId || '';
      const [chatRes, queueRes] = await Promise.all([
        (needsChat && loadSpec.fetchChatHistory)
          ? apiClient.getChatHistory(guard.agentKey, { activeTasksOnly: true, taskLimit: 60, limit: SESSION_HISTORY_WINDOW_POLICY.initialTailLimit, sessionId: reqSessionId }).catch((err) => (console.warn('[runtime-sync] request failed', err), null))
          : Promise.resolve(null),
        needsQueue
          ? apiClient.getChatQueue(guard.agentKey, reqSessionId || null).catch((err) => (console.warn('[runtime-sync] request failed', err), null))
          : Promise.resolve(null),
      ]);
      if (!isNavGuardCurrent(state, guard, { checkAgent: true })) return;
      commitHydratedChatResponse(guard.agentKey, chatRes, dirty);
      if (queueRes && !queueRes.aborted) {
        state.queuedPrompts = Array.isArray(queueRes.items) ? queueRes.items : [];
        if (queueRes.busyInputMode) state.busyInputMode = queueRes.busyInputMode;
        if (queueRes.memoryAuditTriggerMode) state.memoryAuditTriggerMode = queueRes.memoryAuditTriggerMode;
        dirty.add('main');
      }
      if (dirty.size > 0) {
        setPendingUpdateHint(false);
        await appRenderer.schedule(dirty, { immediate: true });
      }
    } finally {
      slot.inFlight = false;
      if (ledger.pending.chat || ledger.pending.chatQueue) {
        scheduleLane('fastChat', SYNC_LANE_SPEC_TABLE.fastChat.trailingDelayMs);
      }
    }
  }

  async function flushLiveJournal() {
    const slot = ledger.lanes.liveJournal;
    if (slot.inFlight) {
      scheduleLane('liveJournal', SYNC_LANE_SPEC_TABLE.liveJournal.busyRetryDelayMs);
      return;
    }
    const targetIds = Array.from(ledger.pending.journalTaskIds);
    ledger.pending.journalTaskIds.clear();
    if (targetIds.length === 0) return;

    slot.inFlight = true;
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
      slot.inFlight = false;
      if (ledger.pending.journalTaskIds.size > 0) {
        scheduleLane('liveJournal', SYNC_LANE_SPEC_TABLE.liveJournal.trailingDelayMs);
      }
    }
  }

  async function flushSseDelta() {
    const slot = ledger.lanes.sseDelta;
    const taskIds = Array.from(ledger.pending.taskIds);
    const loadSpec = resolveActiveModuleLoadSpec({ viewMode: state.viewMode, activePanel: state.activePanel });
    const plan = UiSseFlushBatchChip.evaluate({
      sseDeltaInFlight: slot.inFlight,
      refreshInFlight: ledger.refresh.inFlight,
      refreshInFlightEpoch: ledger.refresh.inFlightEpoch,
      currentEpoch: Number(state.navEpoch || 0),
      taskIdsCount: taskIds.length,
      needsWorkspaces: ledger.pending.workspaces,
      needsActiveSlice: ledger.pending.activeSlice,
      needsActiveModule: ledger.pending.activeModule,
      fetchChatHistory: Boolean(loadSpec.fetchChatHistory),
      sessionVisible: isSessionCurrentlyVisible(),
      hasAgentKey: Boolean(state.agentKey),
      isOverviewViewMode: OVERVIEW_VIEW_MODES.includes(state.viewMode),
    });

    if (plan.mode === 'defer') {
      scheduleLane('sseDelta', plan.rescheduleMs);
      return;
    }
    if (plan.consumePending) {
      ledger.pending.taskIds.clear();
      ledger.pending.workspaces = false;
      ledger.pending.activeSlice = false;
      ledger.pending.activeModule = false;
    }
    if (plan.mode === 'noop') return;

    slot.inFlight = true;
    const refreshAtStart = ledger.refresh.runSeq;
    const guard = captureNavGuard(state);
    const dirty = new Set();
    try {
      if (plan.loadWorkspaces) {
        const wsRes = await apiClient.getWorkspaces().catch((err) => (console.warn('[runtime-sync] request failed', err), null));
        if (!isNavGuardCurrent(state, guard)) return;
        if (wsRes && !wsRes.aborted) {
          const res = commitUiStateDelta(state, 'workspaces_sync', {
            globalProjects: wsRes.globalProjects || [],
            workspaces: wsRes.workspaces || [],
          });
          for (const r of res.dirtyRegions) dirty.add(r);
        }
      }

      const restorePendingOnRefreshPreempt = () => {
        for (const tid of taskIds) ledger.pending.taskIds.add(tid);
        if (plan.loadWorkspaces) ledger.pending.workspaces = true;
        if (plan.dirtyPanelOnModule) ledger.pending.activeModule = true;
        if (plan.mode === 'full_slice_snapshot') ledger.pending.activeSlice = true;
      };
      const sinceVersion = state.authoritativeProjection?.tasksVersion;
      if (plan.loadCompactTasks) {
        const [results, snapRes] = await Promise.all([
          Promise.all(taskIds.map((tid) => apiClient.getTaskCompact(tid).catch((err) => (console.warn('[runtime-sync] request failed', err), null)))),
          apiClient.getStateSnapshot({ sinceVersion, activeLimit: 150 }).catch((err) => (console.warn('[runtime-sync] request failed', err), null)),
        ]);
        if (!isNavGuardCurrent(state, guard)) return;
        if (refreshAtStart !== ledger.refresh.runSeq) {
          restorePendingOnRefreshPreempt();
          return;
        }
        const patched = [];
        let maxVer = Number(state.tasksVersion || 0);
        for (const r of results) {
          if (r?.task?.taskId) patched.push(r.task);
          if (Number(r?.tasksVersion || 0) > maxVer) maxVer = Number(r.tasksVersion);
        }
        const mergedVer = Math.max(maxVer, Number(snapRes?.tasksVersion || 0));
        if (snapRes?.ok && !snapRes.unchanged && Array.isArray(snapRes.activeTasks)) {
          const snapCommit = commitUiStateDelta(state, 'state_snapshot', {
            activeTasks: snapRes.activeTasks,
            activeIntakes: Array.isArray(snapRes.activeIntakes) ? snapRes.activeIntakes : [],
            projection: snapRes.projection || null,
            tasksVersion: mergedVer,
          });
          for (const r of snapCommit.dirtyRegions) dirty.add(r);
          if (patched.length > 0) {
            const patchRes = commitUiStateDelta(state, 'task_patch', {
              tasks: patched,
              tasksVersion: mergedVer,
            });
            for (const r of patchRes.dirtyRegions) dirty.add(r);
          }
          const patchedIds = new Set(patched.map((t) => t.taskId));
          const remainingEvicted = snapCommit.evictedTaskIds.filter((id) => !patchedIds.has(id));
          if (remainingEvicted.length > 0) {
            const hydrated = await hydrateEvictedTerminalTasks(remainingEvicted, guard);
            if (!isNavGuardCurrent(state, guard)) return;
            if (hydrated) {
              dirty.add('sidebar');
              dirty.add('main');
              dirty.add('panel');
            }
          }
        } else if (patched.length > 0 || (snapRes?.ok && !snapRes.unchanged)) {
          const res = commitUiStateDelta(state, 'task_patch', {
            tasks: patched,
            ...(Array.isArray(snapRes?.activeIntakes) ? { activeIntakes: snapRes.activeIntakes } : {}),
            projection: snapRes?.projection || null,
            tasksVersion: mergedVer,
          });
          for (const r of res.dirtyRegions) dirty.add(r);
        }
      } else if (plan.loadStateSnapshot) {
        const snapRes = await apiClient.getStateSnapshot({ sinceVersion, activeLimit: 150 }).catch((err) => (console.warn('[runtime-sync] request failed', err), null));
        if (!isNavGuardCurrent(state, guard)) return;
        if (refreshAtStart !== ledger.refresh.runSeq) {
          restorePendingOnRefreshPreempt();
          return;
        }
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

      if (plan.loadVisibleChat && guard.agentKey) {
        const chatRes = await apiClient.getChatHistory(guard.agentKey, { activeTasksOnly: true, taskLimit: 60, limit: SESSION_HISTORY_WINDOW_POLICY.initialTailLimit, sessionId: state.activeSessionId || '' }).catch((err) => (console.warn('[runtime-sync] request failed', err), null));
        if (!isNavGuardCurrent(state, guard, { checkAgent: true })) return;
        commitHydratedChatResponse(guard.agentKey, chatRes, dirty);
      }

      if (plan.dirtyPanelOnModule) dirty.add('panel');
      if (plan.dirtyMainOnModule) dirty.add('main');

      if (dirty.size > 0) {
        setPendingUpdateHint(false);
        await appRenderer.schedule(dirty, { immediate: true });
      }
    } finally {
      slot.inFlight = false;
      if (hasPendingSseDeltaWork(ledger)) {
        scheduleLane('sseDelta', plan.trailingRescheduleMs);
      }
    }
  }

  async function refreshRemoteNodeSnapshot(nodeId, { forceLoading = false } = {}) {
    const id = String(nodeId || '').trim();
    if (!id || ledger.remoteInFlight.has(id)) return;
    ledger.remoteInFlight.add(id);
    const prev = state.remoteNodeSnapshots[id];
    const hasPrevData = Boolean(prev && (Array.isArray(prev.workspaces) || Array.isArray(prev.globalProjects)));
    if (forceLoading || !hasPrevData) {
      state.remoteNodeSnapshots[id] = { loading: true };
      void appRenderer.schedule(['sidebar']);
    }
    try {
      const [wsRes, tasksRes] = await Promise.all([
        nodePool.requestNode(id, '/api/workspaces'),
        nodePool.requestNode(id, '/api/tasks?statusGroup=active&limit=120').catch((err) => (console.warn('[runtime-sync] request failed', err), { tasks: [] })),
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
      ledger.remoteInFlight.delete(id);
      void appRenderer.schedule(['sidebar']);
    }
  }

  function runLowPriorityBackgroundShards(guard) {
    if (!guard || !isNavGuardCurrent(state, guard)) return;

    const needInitialProviders = !Array.isArray(state.providers) || state.providers.length === 0;
    void Promise.all([
      needInitialProviders ? apiClient.getRuntimeStatus().catch((err) => (console.warn('[runtime-sync] request failed', err), null)) : Promise.resolve(null),
      apiClient.getProviders().catch((err) => (console.warn('[runtime-sync] request failed', err), null)),
    ]).then(([rtStatusRes, providersRes]) => {
      if (!isNavGuardCurrent(state, guard)) return;
      if (providersRes && !providersRes.aborted) {
        if (providersRes.subagentDefaults && typeof providersRes.subagentDefaults === 'object') {
          state.roleRouting = providersRes.subagentDefaults;
        }
        if (Array.isArray(providersRes.pool)) {
          state.providerPool = providersRes.pool;
        }
        if (providersRes.defaultProvider) {
          state.defaultProvider = providersRes.defaultProvider;
        }
        if (typeof providersRes.defaultModel === 'string') {
          state.defaultModel = providersRes.defaultModel;
        }
        if (providersRes.projectOverrides && typeof providersRes.projectOverrides === 'object') {
          state.projectProviderOverrides = providersRes.projectOverrides;
        }
      }
      if (rtStatusRes && !rtStatusRes.aborted) syncProviderSelector(rtStatusRes);
      else if (providersRes && !providersRes.aborted) syncProviderSelector();
    });

    void Promise.all([
      apiClient.getZTermMachines().catch((err) => (console.warn('[runtime-sync] request failed', err), null)),
      apiClient.getClusterStatus().catch((err) => (console.warn('[runtime-sync] request failed', err), null)),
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

    void hydrateAllAgentSessions(guard);

    void Promise.all([
      apiClient.getMemoryPending({ summaryOnly: true }).catch((err) => (console.warn('[runtime-sync] request failed', err), null)),
      nodePool.discoverNodes().catch((err) => (console.warn('[runtime-sync] request failed', err), [])),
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
  }

  const SSE_SPECIAL_EVENT_HANDLER_TABLE = {
    'session.updated': ({ parsed }) => {
      const ak = String(parsed?.data?.agentKey || '').trim();
      if (!ak) {
        void hydrateAllAgentSessions();
        return;
      }
      void apiClient.getAgentSessions({ agentKey: ak, limit: 30 }).then((res) => {
        if (res && !res.aborted && Array.isArray(res.sessions)) {
          syncSessionsMap(ak, res.sessions);
          void appRenderer.schedule(['sidebar', 'main']);
        }
      }).catch((err) => { console.warn('[runtime-sync] background refresh failed', err); });
    },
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
  };

  function advanceSseCursor(rawSeq) {
    const num = Number(rawSeq);
    if (Number.isFinite(num) && num > ledger.sse.lastSeq) {
      ledger.sse.lastSeq = num;
    }
  }

  function syncEventStreamTarget({ forceReconnect = false } = {}) {
    if (typeof EventSource === 'undefined') return;
    const baseTargetUrl = buildDaemonUrl('/api/events');
    const baseChanged = ledger.sse.activeBaseUrl !== baseTargetUrl;
    if (baseChanged) {
      ledger.sse.activeBaseUrl = baseTargetUrl;
      ledger.sse.lastSeq = 0;
      ledger.sse.everOpened = false;
    }
    if (
      !forceReconnect
      && !baseChanged
      && ledger.sse.activeStream
      && ledger.sse.activeStream.readyState !== 2
    ) {
      return;
    }
    if (ledger.sse.reconnectTimer) {
      clearTimeout(ledger.sse.reconnectTimer);
      ledger.sse.reconnectTimer = null;
    }
    if (ledger.sse.activeStream) {
      try { ledger.sse.activeStream.close(); } catch {}
      ledger.sse.activeStream = null;
    }
    const streamPath = ledger.sse.lastSeq > 0
      ? `/api/events?sinceSeq=${encodeURIComponent(String(ledger.sse.lastSeq))}`
      : '/api/events';
    ledger.sse.activeUrl = buildDaemonUrl(streamPath);
    const sse = apiClient.openEventStream(streamPath);
    ledger.sse.activeStream = sse;

    sse.onopen = () => {
      if (ledger.sse.activeStream !== sse) return;
      ledger.sse.lastActivityAt = Date.now();
      const wasReconnect = ledger.sse.everOpened;
      ledger.sse.everOpened = true;
      enactIntakePlan(UiSseIntakeChip.evaluateLifecycle({
        signal: 'sse_open',
        wasReconnect,
        hasIncrementalCursor: ledger.sse.lastSeq > 0,
        hidden: Boolean(document.hidden),
      }));
    };

    sse.addEventListener('snapshot', (ev) => {
      if (ledger.sse.activeStream !== sse) return;
      ledger.sse.lastActivityAt = Date.now();
      if (ev?.lastEventId) advanceSseCursor(ev.lastEventId);
      let isLagged = false;
      if (ev?.data) {
        try {
          const snap = JSON.parse(ev.data);
          advanceSseCursor(snap?.latestSeq ?? snap?.seq);
          isLagged = Boolean(snap?.resync || snap?.lagged);
        } catch {}
      }
      enactIntakePlan(UiSseIntakeChip.evaluateLifecycle({
        signal: 'sse_snapshot',
        hidden: Boolean(document.hidden),
        isLagged,
        refreshInFlight: ledger.refresh.inFlight,
      }));
    });

    sse.addEventListener('update', (ev) => {
      if (ledger.sse.activeStream !== sse) return;
      ledger.sse.lastActivityAt = Date.now();
      if (ev?.lastEventId) advanceSseCursor(ev.lastEventId);
      if (!ev?.data) return;
      try {
        const parsed = JSON.parse(ev.data);
        advanceSseCursor(parsed?.seq);
        const kind = String(parsed?.kind || '');
        if (kind === 'stream.caught_up') {
          if (Number(parsed?.replayed || 0) === 0) setPendingUpdateHint(false);
          return;
        }
        if (!document.hidden) setPendingUpdateHint(true);
        const data = parsed?.data || parsed || {};
        const deltaAction = resolveSseDeltaAction(kind);
        if (deltaAction) {
          const eventSid = String(parsed?.data?.sessionId || '').trim();
          const activeSid = String(state.activeSessionId || 'main').trim();
          const eventAk = String(parsed?.data?.agentKey || '').trim();
          if (
            kind === 'chat.message'
            && eventSid
            && eventAk
            && eventAk === state.agentKey
            && eventSid !== activeSid
          ) {
            void apiClient.getAgentSessions({ agentKey: eventAk, limit: 30 }).then((res) => {
              if (res && !res.aborted && Array.isArray(res.sessions)) {
                syncSessionsMap(eventAk, res.sessions);
                void appRenderer.schedule(['sidebar', 'main']);
              }
            }).catch((err) => { console.warn('[runtime-sync] background refresh failed', err); });
          } else {
            const intakePlan = UiSseIntakeChip.evaluate({
              hidden: Boolean(document.hidden),
              deltaAction,
              kind,
              taskId: parsed?.data?.taskId || parsed?.taskId || '',
              eventAgentKey: eventAk,
              activeAgentKey: state.agentKey || '',
              eventProjectId: parsed?.data?.projectId || '',
              activeProjectId: state.projId || 'global',
              activePanel: state.activePanel,
              viewMode: state.viewMode,
              invalidateChatSession: Boolean(
                parsed?.data?.rollbackBeforeSeq
                || parsed?.data?.cleared
                || parsed?.data?.newSession
                || parsed?.data?.isCompactionSummary,
              ),
              hasLiveActivity: Boolean(data.lastExecutionAt || data.lastActivityAt || data.liveStats),
            });
            enactIntakePlan(intakePlan, { parsed });
          }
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
      if (ledger.sse.activeStream !== sse) return;
      if (els.livenessBadgeEl) els.livenessBadgeEl.textContent = '重连中';
      if (sse.readyState === 2) {
        ledger.sse.activeStream = null;
        if (!ledger.sse.reconnectTimer) {
          ledger.sse.reconnectTimer = setTimeout(() => {
            ledger.sse.reconnectTimer = null;
            syncEventStreamTarget({ forceReconnect: true });
          }, 1500);
        }
      }
      enactIntakePlan(UiSseIntakeChip.evaluateLifecycle({
        signal: 'sse_error',
        nowMs: Date.now(),
        lastAuthProbeAt: ledger.sse.lastAuthProbeAt,
      }));
    };
  }

  async function refreshAnchorSidebar(includeDirectory = false) {
    if (!state.activeNodeId || ledger.anchor.inFlight) return;
    ledger.anchor.inFlight = true;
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
      ledger.anchor.inFlight = false;
    }
  }

  async function refreshAll({ includeBackgroundShards = true } = {}) {
    syncEventStreamTarget();
    const currentEpoch = Number(state.navEpoch || 0);
    const admission = UiBootTierPlanChip.evaluate({
      inFlight: ledger.refresh.inFlight,
      inFlightEpoch: ledger.refresh.inFlightEpoch,
      currentEpoch,
      hasAgentKey: Boolean(state.agentKey),
      fetchChatHistory: false,
      sessionVisible: false,
    });
    if (!admission.admit) {
      if (admission.queueTrailing) {
        ledger.refresh.queued = true;
        const activePromise = ledger.refresh.inFlightPromise;
        if (activePromise) {
          await activePromise;
          if (Number(state.navEpoch || 0) === currentEpoch && !ledger.refresh.inFlight) {
            cancelLaneTimer('backgroundRefresh');
            return refreshAll({ includeBackgroundShards });
          }
        }
      }
      return;
    }

    const runId = ++ledger.refresh.runSeq;
    ledger.refresh.inFlight = true;
    ledger.refresh.inFlightEpoch = currentEpoch;
    let resolveInFlightPromise = null;
    ledger.refresh.inFlightPromise = new Promise((resolve) => {
      resolveInFlightPromise = resolve;
    });
    let usedSavedHint = false;
    if (!state.agentKey && !state.projId && !state.activeNodeId) {
      const savedSel = readLastLocalSelection();
      const restorePlan = UiBootTierPlanChip.evaluatePersistedRestore({
        savedSelection: savedSel,
        validMainTabPanels: MAIN_TAB_PANELS,
      });
      if (savedSel) {
        state.projId = savedSel.projId;
        state.agentKey = savedSel.agentKey;
        state.scopeType = savedSel.scopeType || 'global';
        state.activePanel = restorePlan.nextActivePanel;
        if (restorePlan.shouldExpandProject && state.projId) {
          state.collapsedProjIds?.delete?.(state.projId);
          state.expandedProjIds?.add?.(state.projId);
        }
        usedSavedHint = true;
      } else {
        state.activePanel = restorePlan.nextActivePanel;
      }
    }
    const startGuard = captureNavGuard(state);
    const loadSpec = resolveActiveModuleLoadSpec({ viewMode: state.viewMode, activePanel: state.activePanel });
    const tierPlan = UiBootTierPlanChip.evaluate({
      inFlight: false,
      inFlightEpoch: -1,
      currentEpoch,
      hasAgentKey: Boolean(state.agentKey),
      fetchChatHistory: Boolean(loadSpec.fetchChatHistory),
      sessionVisible: isSessionCurrentlyVisible(),
    });

    try {
      let wsRes = null;
      let chatRes = null;
      let queueRes = null;
      let liveRes = null;
      let snapRes = null;
      let fetchedAgentKey = state.agentKey || null;

      if (fetchedAgentKey) {
        const reqSid = state.activeSessionId || '';
        [wsRes, chatRes, queueRes, liveRes, snapRes] = await Promise.all([
          apiClient.getWorkspaces(),
          tierPlan.loadChatInTier1
            ? apiClient.getChatHistory(fetchedAgentKey, { activeTasksOnly: true, taskLimit: 60, limit: SESSION_HISTORY_WINDOW_POLICY.initialTailLimit, sessionId: reqSid }).catch((err) => (console.warn('[runtime-sync] request failed', err), null))
            : Promise.resolve(null),
          tierPlan.loadChatInTier1
            ? apiClient.getChatQueue(fetchedAgentKey, reqSid || null).catch((err) => (console.warn('[runtime-sync] request failed', err), null))
            : Promise.resolve(null),
          apiClient.getLiveness(),
          apiClient.getStateSnapshot({ activeLimit: loadSpec.taskLimit }),
        ]);
      } else {
        [wsRes, liveRes, snapRes] = await Promise.all([
          apiClient.getWorkspaces(),
          apiClient.getLiveness(),
          apiClient.getStateSnapshot({ activeLimit: loadSpec.taskLimit }),
        ]);
        if (runId !== ledger.refresh.runSeq || !isNavGuardCurrent(state, startGuard)) return;
        commitUiStateDelta(state, 'workspaces_sync', {
          globalProjects: wsRes?.globalProjects || [],
          workspaces: wsRes?.workspaces || [],
        });
        const sel = readCurrentSelection();
        if (!state.agentKey && sel.agent) state.agentKey = sel.agent.key;
        if (!state.projId && sel.proj) state.projId = sel.proj.id;
        if (sel.scopeType) state.scopeType = sel.scopeType;
        fetchedAgentKey = state.agentKey || null;
        if (tierPlan.loadChatAfterDiscovery && fetchedAgentKey) {
          const reqSid = state.activeSessionId || '';
          [chatRes, queueRes] = await Promise.all([
            apiClient.getChatHistory(fetchedAgentKey, { activeTasksOnly: true, taskLimit: 60, limit: SESSION_HISTORY_WINDOW_POLICY.initialTailLimit, sessionId: reqSid }).catch((err) => (console.warn('[runtime-sync] request failed', err), null)),
            apiClient.getChatQueue(fetchedAgentKey, reqSid || null).catch((err) => (console.warn('[runtime-sync] request failed', err), null)),
          ]);
        }
      }

      if (
        runId !== ledger.refresh.runSeq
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

      const sel = readCurrentSelection();
      let savedHintFellBack = false;
      if (usedSavedHint && (sel.proj?.id !== state.projId || sel.agent?.key !== state.agentKey)) {
        state.projId = sel.proj?.id || null;
        state.agentKey = sel.agent?.key || null;
        state.scopeType = sel.scopeType || 'global';
        state.hydratedChatAgentKey = null;
        fetchedAgentKey = state.agentKey;
        chatRes = null;
        queueRes = null;
        savedHintFellBack = true;
      }
      if (!state.agentKey && sel.agent) state.agentKey = sel.agent.key;
      if (!state.projId && sel.proj) state.projId = sel.proj.id;
      persistLastLocalSelection();
      if (savedHintFellBack && state.agentKey) {
        ledger.pending.chat = true;
        ledger.pending.chatQueue = true;
        scheduleLane('fastChat', 0);
      } else if (tierPlan.loadChatInTier1 && state.agentKey && (!chatRes || chatRes.aborted)) {
        ledger.pending.chat = true;
        scheduleLane('fastChat', SYNC_LANE_SPEC_TABLE.fastChat.busyRetryDelayMs);
      } else if (tierPlan.deferFastChatAfterPaint && state.agentKey) {
        ledger.pending.chat = true;
        ledger.pending.chatQueue = true;
        scheduleLane('fastChat', tierPlan.deferredFastChatDelayMs);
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
        commitHydratedChatResponse(fetchedAgentKey, chatRes, null);
      }
      if (queueRes && !queueRes.aborted) {
        state.queuedPrompts = Array.isArray(queueRes.items) ? queueRes.items : [];
        if (queueRes.busyInputMode) state.busyInputMode = queueRes.busyInputMode;
        if (queueRes.memoryAuditTriggerMode) state.memoryAuditTriggerMode = queueRes.memoryAuditTriggerMode;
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
      scheduleLane('lowPriorityShards', SYNC_LANE_SPEC_TABLE.lowPriorityShards.defaultDelayMs, activeGuard);
    } catch (err) {
      if (isAbortError(err) || runId !== ledger.refresh.runSeq) return;
      if (els.livenessBadgeEl) {
        const nodeHint = state.activeNodeId ? `（远端节点 ${state.activeNodeId}）` : '';
        els.livenessBadgeEl.textContent = `连接异常${nodeHint}: ${err?.message || err}`;
      }
    } finally {
      if (runId === ledger.refresh.runSeq) {
        const trailingPlan = UiBootTierPlanChip.evaluateTrailing({
          refreshQueued: ledger.refresh.queued,
          currentEpoch: Number(state.navEpoch || 0),
          startEpoch: startGuard.navEpoch,
          hasPendingSse: hasPendingSseDeltaWork(ledger),
        });
        if (trailingPlan.clearInFlight) ledger.refresh.inFlight = false;
        if (trailingPlan.clearQueued) ledger.refresh.queued = false;
        ledger.refresh.inFlightPromise = null;
        resolveInFlightPromise?.();
        for (const s of trailingPlan.schedules) {
          scheduleLane(s.lane, s.delayMs);
        }
      } else {
        resolveInFlightPromise?.();
      }
    }
  }

  function ensureSessionHydrated() {
    const hasLoadedMeta = Boolean(
      state.agentKey
        && state.chatHistoryMetaByAgent instanceof Map
        && state.chatHistoryMetaByAgent.has(state.agentKey),
    );
    const plan = UiBootTierPlanChip.evaluateSessionHydration({
      agentKey: state.agentKey || '',
      hydratedChatAgentKey: state.hydratedChatAgentKey || null,
      hasLoadedMeta,
      pendingChat: ledger.pending.chat,
      pendingChatQueue: ledger.pending.chatQueue,
      refreshInFlight: ledger.refresh.inFlight,
      refreshInFlightEpoch: ledger.refresh.inFlightEpoch,
      currentEpoch: Number(state.navEpoch || 0),
    });
    if (plan.action !== 'hydrate_now') return;
    ledger.pending.chat = true;
    ledger.pending.chatQueue = true;
    cancelLaneTimer('fastChat');
    void flushFastChat();
  }

  function start() {
    setInterval(() => {
      if (document.hidden) return;
      const hasActiveWork = (state.activeIntakes?.length > 0)
        || Boolean(state.pendingIntakeStartedAt)
        || (state.allTasks || []).some((t) => t && !t.archived && isTaskRuntimeBusy(t))
        || Boolean(document.querySelector('.live-activity-timer[data-last-activity-at]'));
      if (!hasActiveWork) return;
      for (const el of document.querySelectorAll('.live-timer[data-started-at]')) {
        const ts = el.getAttribute('data-started-at');
        if (!ts) continue;
        el.textContent = el.getAttribute('data-timer-format') === 'zh'
          ? formatElapsedChinese(ts)
          : formatElapsed(ts);
      }
      tickLiveActivityTimers();
    }, 200);

    setInterval(() => {
      enactIntakePlan(UiSseIntakeChip.evaluateLifecycle({
        signal: 'watchdog_tick',
        hidden: Boolean(document.hidden),
        editingPaused: isGlobalBackgroundRefreshPaused(),
        hasActiveNodeId: Boolean(state.activeNodeId),
        refreshInFlight: ledger.refresh.inFlight,
        sseDeltaInFlight: ledger.lanes.sseDelta.inFlight,
        nowMs: Date.now(),
        lastSseActivityAt: ledger.sse.lastActivityAt,
      }));
    }, 5_000);

    manualRefreshBtn?.addEventListener('click', async () => {
      setPendingUpdateHint(false);
      manualRefreshBtn.disabled = true;
      manualRefreshBtn.textContent = '刷新中…';
      try {
        window.dispatchEvent(new CustomEvent('ha:check-daemon-release'));
        await refreshAll();
        if (typeof refreshLiveJournal === 'function') {
          await refreshLiveJournal(null);
        }
      } finally {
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

    document.addEventListener('visibilitychange', () => {
      if (document.visibilityState === 'hidden') {
        enactIntakePlan(UiSseIntakeChip.evaluateLifecycle({
          signal: 'visibility_hidden',
          hasUnflushedMemoryRejections: Boolean(state.hasUnflushedMemoryRejections),
        }));
      } else if (document.visibilityState === 'visible') {
        enactIntakePlan(UiSseIntakeChip.evaluateLifecycle({ signal: 'visibility_visible' }));
      }
    });
    window.addEventListener('pagehide', flushPendingRejectionsOnLeave);
    window.addEventListener('beforeunload', () => {
      flushPendingRejectionsOnLeave();
      if (ledger.sse.activeStream) {
        try { ledger.sse.activeStream.close(); } catch {}
        ledger.sse.activeStream = null;
      }
    });

    void refreshAll().then(async () => {
      const params = new URLSearchParams(window.location.search || '');
      const hasSetupParam = params.get('setup') === 'permissions';
      if (!hasSetupParam && Boolean(window.__HA_CLIENT_BOOTSTRAP__?.capabilities?.remoteUiOnly)) return;
      const perms = await apiClient.getDaemonPermissions().catch((err) => (console.warn('[runtime-sync] request failed', err), null));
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

  return {
    refreshAll,
    refreshRemoteNodeSnapshot,
    syncEventStreamTarget,
    ensureSessionHydrated,
    persistLastLocalSelection,
    start,
  };
}
