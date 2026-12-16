/**
 * AppSDK Four-Slot Pure Decision Circuit for UI Runtime Synchronization (`runtime-sync-chips.js`).
 *
 * Separates 100% pure, zero-DOM, zero-network synchronization planning from `runtime-sync.js`:
 *   1. `UiBootTierPlanChip`: navigation-epoch admission (same-epoch coalesce vs cross-epoch preempt),
 *      1-RTT Tier-1 slice selection, and post-refresh trailing schedule calculation.
 *   2. `UiSseIntakeChip`: declarative SSE delta intake, 8-row active-module lazy relevance filter,
 *      and lifecycle self-healing plans (reconnect, lagged snapshot, visibility, 15s silence watchdog).
 *   3. `UiSseFlushBatchChip`: threshold-governed SSE batch execution mode (`defer`, `noop`,
 *      `compact_task_patch` for <=6 tasks, `full_slice_snapshot` for >6 tasks or slice invalidation,
 *      and `module_or_workspaces_only` for lazy panel invalidation).
 */

import { OVERVIEW_VIEW_MODES } from './ui-route-table.js';

const OVERVIEW_MODE_SET = new Set(OVERVIEW_VIEW_MODES);
const CROSS_PROJECT_GLOBAL_MODES = Object.freeze(['global-dashboard', 'memory-approvals']);

/**
 * @table:ui object=UiSyncLane kind=ui_sync_lane_specs module=runtime_sync_chips
 * Unified timer lane specification replacing 5 separate ad-hoc timer handles and wrappers.
 */
export const SYNC_LANE_SPEC_TABLE = Object.freeze({
  fastChat: Object.freeze({
    id: 'fastChat',
    defaultDelayMs: 120,
    idleResumeDelayMs: 120,
    busyRetryDelayMs: 140,
    trailingDelayMs: 140,
    respectEditingPause: true,
    replaceExisting: false,
  }),
  liveJournal: Object.freeze({
    id: 'liveJournal',
    defaultDelayMs: 260,
    idleResumeDelayMs: 200,
    busyRetryDelayMs: 260,
    trailingDelayMs: 260,
    respectEditingPause: true,
    replaceExisting: false,
  }),
  sseDelta: Object.freeze({
    id: 'sseDelta',
    defaultDelayMs: 280,
    idleResumeDelayMs: 220,
    busyRetryDelayMs: 240,
    trailingDelayMs: 260,
    respectEditingPause: true,
    replaceExisting: false,
  }),
  backgroundRefresh: Object.freeze({
    id: 'backgroundRefresh',
    defaultDelayMs: 400,
    idleResumeDelayMs: 220,
    busyRetryDelayMs: 350,
    trailingDelayMs: 350,
    respectEditingPause: true,
    replaceExisting: false,
  }),
  lowPriorityShards: Object.freeze({
    id: 'lowPriorityShards',
    defaultDelayMs: 120,
    idleResumeDelayMs: 120,
    busyRetryDelayMs: 120,
    trailingDelayMs: 120,
    respectEditingPause: false,
    replaceExisting: true,
  }),
});

/**
 * @table:ui object=UiRefreshAdmission kind=ui_refresh_admission module=runtime_sync_chips
 * Ordered admission rules for `refreshAll`: cross-epoch navigation preempts in parallel,
 * while same-epoch requests coalesce onto the trailing edge.
 */
export const UI_REFRESH_ADMISSION_TABLE = Object.freeze([
  Object.freeze({
    id: 'coalesce_same_epoch',
    when: ({ inFlight, inFlightEpoch, currentEpoch }) => Boolean(inFlight && inFlightEpoch === currentEpoch),
    decision: 'coalesce_trailing',
    admit: false,
    queueTrailing: true,
  }),
  Object.freeze({
    id: 'preempt_cross_epoch',
    when: ({ inFlight, inFlightEpoch, currentEpoch }) => Boolean(inFlight && inFlightEpoch !== currentEpoch),
    decision: 'admit_preempt',
    admit: true,
    queueTrailing: false,
  }),
  Object.freeze({
    id: 'admit_idle',
    when: () => true,
    decision: 'admit_fresh',
    admit: true,
    queueTrailing: false,
  }),
]);

/**
 * @table:ui object=UiTier1Preload kind=ui_tier1_preload_plan module=runtime_sync_chips
 * Declarative 1-RTT Tier-1 preload matrix keyed by `(hasAgentKey, blockFirstPaintOnChat)`.
 */
export const UI_TIER1_PRELOAD_PLAN_TABLE = Object.freeze([
  Object.freeze({
    id: 'known_agent_1rtt_with_chat',
    hasAgentKey: true,
    blockFirstPaintOnChat: true,
    mode: 'known_agent_1rtt',
    loadChatInTier1: true,
    loadChatAfterDiscovery: false,
    deferFastChatAfterPaint: false,
    deferredFastChatDelayMs: 0,
  }),
  Object.freeze({
    id: 'known_agent_1rtt_overview',
    hasAgentKey: true,
    blockFirstPaintOnChat: false,
    mode: 'known_agent_1rtt_overview',
    loadChatInTier1: false,
    loadChatAfterDiscovery: false,
    deferFastChatAfterPaint: true,
    deferredFastChatDelayMs: 160,
  }),
  Object.freeze({
    id: 'cold_boot_discover_then_chat',
    hasAgentKey: false,
    blockFirstPaintOnChat: true,
    mode: 'cold_boot_discover_chat',
    loadChatInTier1: false,
    loadChatAfterDiscovery: true,
    deferFastChatAfterPaint: false,
    deferredFastChatDelayMs: 0,
  }),
  Object.freeze({
    id: 'cold_boot_overview_only',
    hasAgentKey: false,
    blockFirstPaintOnChat: false,
    mode: 'cold_boot_overview',
    loadChatInTier1: false,
    loadChatAfterDiscovery: false,
    deferFastChatAfterPaint: true,
    deferredFastChatDelayMs: 160,
  }),
]);

/**
 * @table:ui object=UiPostRefreshTrailing kind=ui_post_refresh_trailing module=runtime_sync_chips
 * Trailing-edge recovery parameters when an admitted `refreshAll` finishes.
 */
export const UI_POST_REFRESH_TRAILING_TABLE = Object.freeze({
  crossEpochRefreshDelayMs: 10,
  sameEpochRefreshDelayMs: 350,
  pendingSseCatchupDelayMs: 60,
});

/**
 * @table:ui object=UiSseModuleRelevance kind=ui_sse_module_relevance module=runtime_sync_chips
 * Ordered lazy-panel relevance table replacing the 65-line procedural `if (kind.startsWith(...))` chain.
 * Only schedules module/slice invalidation when the active panel or overview mode actually displays that domain.
 */
export const UI_SSE_ACTIVE_MODULE_RELEVANCE_TABLE = Object.freeze([
  Object.freeze({
    id: 'bug_events',
    matchPrefix: 'bug.',
    matchExact: null,
    needsActiveSlice: false,
    panels: Object.freeze(['bugs']),
    viewModes: Object.freeze(['global-dashboard']),
    includeOverviewModes: false,
    delayMs: 300,
  }),
  Object.freeze({
    id: 'patrol_events',
    matchPrefix: 'patrol.',
    matchExact: null,
    needsActiveSlice: false,
    panels: Object.freeze(['patrol']),
    viewModes: Object.freeze([]),
    includeOverviewModes: false,
    delayMs: 300,
  }),
  Object.freeze({
    id: 'inbox_events',
    matchPrefix: null,
    matchExact: 'inbox.updated',
    needsActiveSlice: false,
    panels: Object.freeze(['inbox']),
    viewModes: Object.freeze([]),
    includeOverviewModes: false,
    delayMs: 300,
  }),
  Object.freeze({
    id: 'memory_reconcile_events',
    matchPrefix: 'memory.reconcile.',
    matchExact: null,
    needsActiveSlice: false,
    panels: Object.freeze([]),
    viewModes: Object.freeze(['memory-approvals']),
    includeOverviewModes: false,
    delayMs: 300,
  }),
  Object.freeze({
    id: 'design_events',
    matchPrefix: 'design.',
    matchExact: null,
    needsActiveSlice: false,
    panels: Object.freeze(['design', 'board', 'overview']),
    viewModes: Object.freeze([]),
    includeOverviewModes: false,
    delayMs: 300,
  }),
  Object.freeze({
    id: 'swarm_board_events',
    matchPrefix: null,
    matchExact: 'swarm.board_message',
    needsActiveSlice: false,
    panels: Object.freeze(['overview', 'board']),
    viewModes: Object.freeze([]),
    includeOverviewModes: false,
    delayMs: 300,
  }),
  Object.freeze({
    id: 'ticket_events',
    matchPrefix: 'ticket.',
    matchExact: null,
    needsActiveSlice: true,
    panels: Object.freeze(['tickets', 'board', 'overview']),
    viewModes: Object.freeze([]),
    includeOverviewModes: true,
    delayMs: 300,
  }),
  Object.freeze({
    id: 'fallback_runtime_module',
    matchPrefix: null,
    matchExact: null,
    needsActiveSlice: true,
    panels: null,
    viewModes: null,
    includeOverviewModes: true,
    alwaysActiveModule: true,
    delayMs: 300,
  }),
]);

/**
 * @table:ui object=UiSseDeltaRoute kind=ui_sse_delta_route module=runtime_sync_chips
 * Declarative routing table from backend `deltaAction` category to dirty-ledger intents & timer lanes.
 */
export const UI_SSE_DELTA_ROUTE_TABLE = Object.freeze({
  patch_task: Object.freeze({
    action: 'patch_task',
    sseDelayMs: 250,
    fallbackActiveSliceWhenMissingTaskId: true,
  }),
  refresh_chat: Object.freeze({
    action: 'refresh_chat',
    fastChatDelayMs: 100,
    commInboxSseDelayMs: 220,
  }),
  refresh_live_journal: Object.freeze({
    action: 'refresh_live_journal',
    liveJournalDelayMs: 260,
    wildcardWhenMissingTaskId: true,
  }),
  refresh_chat_queue: Object.freeze({
    action: 'refresh_chat_queue',
    fastChatDelayMs: 120,
  }),
  refresh_active_module: Object.freeze({
    action: 'refresh_active_module',
    defaultSseDelayMs: 300,
  }),
  refresh_workspaces: Object.freeze({
    action: 'refresh_workspaces',
    sseDelayMs: 320,
  }),
});

/**
 * @table:ui object=UiSseLifecycleIntake kind=ui_sse_lifecycle_intake module=runtime_sync_chips
 * Declarative lifecycle & watchdog self-healing table (`sse_open`, `sse_snapshot`, `visibility`, `watchdog`, `sse_error`).
 */
export const UI_SSE_LIFECYCLE_INTAKE_TABLE = Object.freeze({
  sse_reconnect_open: Object.freeze({
    setFlags: Object.freeze({ activeSlice: true, chat: true, activeModule: true }),
    schedules: Object.freeze([
      Object.freeze({ lane: 'sseDelta', delayMs: 60 }),
      Object.freeze({ lane: 'fastChat', delayMs: 60 }),
    ]),
  }),
  sse_snapshot_lagged: Object.freeze({
    setFlags: Object.freeze({ activeSlice: true, chat: true, activeModule: true }),
    schedules: Object.freeze([
      Object.freeze({ lane: 'sseDelta', delayMs: 60 }),
      Object.freeze({ lane: 'fastChat', delayMs: 60 }),
    ]),
  }),
  sse_snapshot_normal: Object.freeze({
    setFlags: Object.freeze({ activeSlice: true, chat: true, activeModule: false }),
    schedules: Object.freeze([
      Object.freeze({ lane: 'sseDelta', delayMs: 250 }),
      Object.freeze({ lane: 'fastChat', delayMs: 200 }),
    ]),
  }),
  visibility_visible: Object.freeze({
    setFlags: Object.freeze({ activeSlice: true, chat: true, activeModule: true }),
    schedules: Object.freeze([
      Object.freeze({ lane: 'sseDelta', delayMs: 50 }),
      Object.freeze({ lane: 'fastChat', delayMs: 50 }),
    ]),
  }),
  watchdog_silence_heal: Object.freeze({
    setFlags: Object.freeze({ activeSlice: true, chat: true, activeModule: false }),
    schedules: Object.freeze([
      Object.freeze({ lane: 'sseDelta', delayMs: 60 }),
      Object.freeze({ lane: 'fastChat', delayMs: 60 }),
    ]),
  }),
});

/**
 * @table:ui object=UiSseFlushConfig kind=ui_sse_flush_config module=runtime_sync_chips
 * Tunable cold-config thresholds for SSE batch coalescing, watchdog silence healing, and auth probing.
 */
export const UI_SSE_FLUSH_CONFIG_TABLE = Object.freeze({
  compactPatchMaxTasks: 6,
  deferRescheduleMs: 240,
  trailingRescheduleMs: 260,
  silenceThresholdMs: 15_000,
  authProbeIntervalMs: 10_000,
});

/**
 * @table:ui object=UiSseFlushMode kind=ui_sse_flush_mode module=runtime_sync_chips
 * Ordered execution-mode decision table for `flushSseDelta`.
 */
export const UI_SSE_FLUSH_MODE_TABLE = Object.freeze([
  Object.freeze({
    id: 'defer_busy',
    mode: 'defer',
    consumePending: false,
    when: (hot) => Boolean(hot.sseDeltaInFlight || (hot.refreshInFlight && hot.refreshInFlightEpoch === hot.currentEpoch)),
  }),
  Object.freeze({
    id: 'noop_empty',
    mode: 'noop',
    consumePending: true,
    when: (hot) => hot.taskIdsCount === 0 && !hot.needsWorkspaces && !hot.needsActiveSlice && !hot.needsActiveModule,
  }),
  Object.freeze({
    id: 'full_slice_snapshot',
    mode: 'full_slice_snapshot',
    consumePending: true,
    when: (hot, cfg) => Boolean(hot.needsActiveSlice || hot.taskIdsCount > cfg.compactPatchMaxTasks),
  }),
  Object.freeze({
    id: 'compact_task_patch',
    mode: 'compact_task_patch',
    consumePending: true,
    when: (hot, cfg) => Boolean(!hot.needsActiveSlice && hot.taskIdsCount > 0 && hot.taskIdsCount <= cfg.compactPatchMaxTasks),
  }),
  Object.freeze({
    id: 'module_or_workspaces_only',
    mode: 'module_or_workspaces_only',
    consumePending: true,
    when: () => true,
  }),
]);

const EMPTY_INTAKE_PLAN = Object.freeze({
  matchedRule: 'none',
  addTaskId: null,
  addJournalTaskId: null,
  dirtyProjectId: null,
  invalidateChatAgentKey: null,
  patchLiveActivity: false,
  refreshAnchorSidebar: false,
  flushMemoryRejections: false,
  probeHealth: false,
  nextAuthProbeAt: null,
  setFlags: Object.freeze({
    workspaces: false,
    activeSlice: false,
    activeModule: false,
    chat: false,
    chatQueue: false,
  }),
  schedules: Object.freeze([]),
});

export function createSyncCircuitLedger(nowMs = Date.now()) {
  return {
    refresh: {
      runSeq: 0,
      inFlight: false,
      inFlightEpoch: -1,
      queued: false,
    },
    lanes: {
      fastChat: { timer: null, inFlight: false, guard: null },
      liveJournal: { timer: null, inFlight: false, guard: null },
      sseDelta: { timer: null, inFlight: false, guard: null },
      backgroundRefresh: { timer: null, inFlight: false, guard: null },
      lowPriorityShards: { timer: null, inFlight: false, guard: null },
    },
    anchor: {
      inFlight: false,
    },
    pending: {
      workspaces: false,
      activeSlice: false,
      activeModule: false,
      chat: false,
      chatQueue: false,
      taskIds: new Set(),
      journalTaskIds: new Set(),
    },
    remoteInFlight: new Set(),
    sse: {
      activeStream: null,
      activeUrl: '',
      everOpened: false,
      lastActivityAt: nowMs,
      lastAuthProbeAt: 0,
    },
  };
}

export function hasPendingSseDeltaWork(ledger) {
  const p = ledger?.pending;
  if (!p) return false;
  return Boolean(p.taskIds.size > 0 || p.workspaces || p.activeSlice || p.activeModule);
}

export function applySseIntakePlanToLedger(ledger, plan) {
  if (!ledger || !plan) return;
  const f = plan.setFlags;
  if (f) {
    if (f.workspaces) ledger.pending.workspaces = true;
    if (f.activeSlice) ledger.pending.activeSlice = true;
    if (f.activeModule) ledger.pending.activeModule = true;
    if (f.chat) ledger.pending.chat = true;
    if (f.chatQueue) ledger.pending.chatQueue = true;
  }
  if (plan.addTaskId) ledger.pending.taskIds.add(plan.addTaskId);
  if (plan.addJournalTaskId) ledger.pending.journalTaskIds.add(plan.addJournalTaskId);
  if (typeof plan.nextAuthProbeAt === 'number') {
    ledger.sse.lastAuthProbeAt = plan.nextAuthProbeAt;
  }
}

/**
 * Pure evaluator for `UiBootTierPlanChip`.
 */
export function evaluateBootTierPlan(hotInput = {}, coldOverride = null) {
  const admissionTable = coldOverride?.admissionTable || UI_REFRESH_ADMISSION_TABLE;
  const preloadTable = coldOverride?.preloadTable || UI_TIER1_PRELOAD_PLAN_TABLE;

  const inFlight = Boolean(hotInput.inFlight);
  const inFlightEpoch = Number(hotInput.inFlightEpoch ?? -1);
  const currentEpoch = Number(hotInput.currentEpoch ?? 0);
  const hasAgentKey = Boolean(hotInput.hasAgentKey);
  const fetchChatHistory = Boolean(hotInput.fetchChatHistory);
  const sessionVisible = Boolean(hotInput.sessionVisible);
  const blockFirstPaintOnChat = Boolean(fetchChatHistory && sessionVisible);

  const admissionRow = admissionTable.find((row) => row.when({ inFlight, inFlightEpoch, currentEpoch }))
    || UI_REFRESH_ADMISSION_TABLE[UI_REFRESH_ADMISSION_TABLE.length - 1];

  const preloadRow = preloadTable.find(
    (row) => row.hasAgentKey === hasAgentKey && row.blockFirstPaintOnChat === blockFirstPaintOnChat,
  ) || UI_TIER1_PRELOAD_PLAN_TABLE[UI_TIER1_PRELOAD_PLAN_TABLE.length - 1];

  return Object.freeze({
    admissionId: admissionRow.id,
    decision: admissionRow.decision,
    admit: admissionRow.admit,
    queueTrailing: admissionRow.queueTrailing,
    blockFirstPaintOnChat,
    preloadId: preloadRow.id,
    preloadMode: preloadRow.mode,
    loadChatInTier1: preloadRow.loadChatInTier1,
    loadChatAfterDiscovery: preloadRow.loadChatAfterDiscovery,
    deferFastChatAfterPaint: Boolean(preloadRow.deferFastChatAfterPaint && fetchChatHistory),
    deferredFastChatDelayMs: preloadRow.deferredFastChatDelayMs,
  });
}

export function evaluatePostRefreshTrailing(hotInput = {}, coldOverride = null) {
  const trailingCfg = coldOverride?.trailingTable || UI_POST_REFRESH_TRAILING_TABLE;
  const refreshQueued = Boolean(hotInput.refreshQueued);
  const currentEpoch = Number(hotInput.currentEpoch ?? 0);
  const startEpoch = Number(hotInput.startEpoch ?? 0);
  const hasPendingSse = Boolean(hotInput.hasPendingSse);

  const schedules = [];
  if (refreshQueued) {
    schedules.push(Object.freeze({
      lane: 'backgroundRefresh',
      delayMs: currentEpoch !== startEpoch
        ? trailingCfg.crossEpochRefreshDelayMs
        : trailingCfg.sameEpochRefreshDelayMs,
    }));
  }
  if (hasPendingSse) {
    schedules.push(Object.freeze({
      lane: 'sseDelta',
      delayMs: trailingCfg.pendingSseCatchupDelayMs,
    }));
  }
  return Object.freeze({
    clearInFlight: true,
    clearQueued: refreshQueued,
    schedules: Object.freeze(schedules),
  });
}

/**
 * Pure active-module relevance lookup against `UI_SSE_ACTIVE_MODULE_RELEVANCE_TABLE`.
 */
export function resolveActiveModuleRelevance({
  kind = '',
  eventProjectId = '',
  activeProjectId = 'global',
  activePanel = null,
  viewMode = 'agent',
} = {}, relevanceTable = UI_SSE_ACTIVE_MODULE_RELEVANCE_TABLE) {
  const evProj = String(eventProjectId || '').trim();
  const curProj = String(activeProjectId || 'global').trim() || 'global';
  const dirtyProjectId = evProj || curProj;

  if (evProj && evProj !== curProj && !CROSS_PROJECT_GLOBAL_MODES.includes(viewMode)) {
    return Object.freeze({
      matchedRule: 'cross_project_filtered',
      dirtyProjectId,
      needsActiveSlice: false,
      needsActiveModule: false,
      delayMs: null,
    });
  }

  const eventKind = String(kind || '');
  const row = relevanceTable.find((r) => {
    if (r.matchExact) return eventKind === r.matchExact;
    if (r.matchPrefix) return eventKind.startsWith(r.matchPrefix);
    return true;
  }) || relevanceTable[relevanceTable.length - 1];

  const activeModuleMatched = Boolean(
    row.alwaysActiveModule
    || (Array.isArray(row.panels) && activePanel && row.panels.includes(activePanel))
    || (Array.isArray(row.viewModes) && viewMode && row.viewModes.includes(viewMode))
    || (row.includeOverviewModes && OVERVIEW_MODE_SET.has(viewMode)),
  );
  const needsActiveSlice = Boolean(row.needsActiveSlice);
  const shouldSchedule = Boolean(needsActiveSlice || activeModuleMatched);

  return Object.freeze({
    matchedRule: row.id,
    dirtyProjectId,
    needsActiveSlice,
    needsActiveModule: activeModuleMatched,
    delayMs: shouldSchedule ? row.delayMs : null,
  });
}

/**
 * Pure evaluator for `UiSseIntakeChip` (delta events).
 */
export function evaluateSseDeltaIntake(hotInput = {}, coldOverride = null) {
  const routeTable = coldOverride?.deltaRouteTable || UI_SSE_DELTA_ROUTE_TABLE;
  const relevanceTable = coldOverride?.relevanceTable || UI_SSE_ACTIVE_MODULE_RELEVANCE_TABLE;

  if (hotInput.hidden) return EMPTY_INTAKE_PLAN;
  const deltaAction = String(hotInput.deltaAction || '');
  const route = routeTable[deltaAction];
  if (!route) return EMPTY_INTAKE_PLAN;

  const kind = String(hotInput.kind || '');
  const taskId = String(hotInput.taskId || '').trim();
  const eventAgentKey = String(hotInput.eventAgentKey || '').trim();
  const activeAgentKey = String(hotInput.activeAgentKey || '').trim();
  const activePanel = hotInput.activePanel || null;
  const viewMode = hotInput.viewMode || 'agent';

  if (route.action === 'patch_task') {
    const hasTid = Boolean(taskId);
    const refreshJournalOnRetry = kind === 'task.retry' && hasTid;
    const schedules = [Object.freeze({ lane: 'sseDelta', delayMs: route.sseDelayMs })];
    if (refreshJournalOnRetry) {
      schedules.push(Object.freeze({ lane: 'liveJournal', delayMs: 260 }));
    }
    return Object.freeze({
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'patch_task',
      addTaskId: hasTid ? taskId : null,
      addJournalTaskId: refreshJournalOnRetry ? taskId : null,
      patchLiveActivity: Boolean(hasTid && hotInput.hasLiveActivity),
      setFlags: Object.freeze({
        ...EMPTY_INTAKE_PLAN.setFlags,
        activeSlice: !hasTid && Boolean(route.fallbackActiveSliceWhenMissingTaskId),
      }),
      schedules: Object.freeze(schedules),
    });
  }

  if (route.action === 'refresh_chat') {
    const invalidateTarget = hotInput.invalidateChatSession
      ? (eventAgentKey || activeAgentKey || '*')
      : null;
    const matchesActiveAgent = !eventAgentKey || !activeAgentKey || eventAgentKey === activeAgentKey;
    const alsoRefreshInbox = kind === 'comm.message' && activePanel === 'inbox';
    const schedules = [];
    if (matchesActiveAgent) {
      schedules.push(Object.freeze({ lane: 'fastChat', delayMs: route.fastChatDelayMs }));
    }
    if (alsoRefreshInbox) {
      schedules.push(Object.freeze({ lane: 'sseDelta', delayMs: route.commInboxSseDelayMs }));
    }
    return Object.freeze({
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'refresh_chat',
      invalidateChatAgentKey: invalidateTarget,
      setFlags: Object.freeze({
        ...EMPTY_INTAKE_PLAN.setFlags,
        chat: matchesActiveAgent,
        activeModule: alsoRefreshInbox,
      }),
      schedules: Object.freeze(schedules),
    });
  }

  if (route.action === 'refresh_live_journal') {
    const journalTarget = taskId || (route.wildcardWhenMissingTaskId ? '*' : null);
    return Object.freeze({
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'refresh_live_journal',
      addJournalTaskId: journalTarget,
      patchLiveActivity: Boolean(taskId && hotInput.hasLiveActivity),
      schedules: Object.freeze([Object.freeze({ lane: 'liveJournal', delayMs: route.liveJournalDelayMs })]),
    });
  }

  if (route.action === 'refresh_chat_queue') {
    return Object.freeze({
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'refresh_chat_queue',
      setFlags: Object.freeze({
        ...EMPTY_INTAKE_PLAN.setFlags,
        chatQueue: true,
      }),
      schedules: Object.freeze([Object.freeze({ lane: 'fastChat', delayMs: route.fastChatDelayMs })]),
    });
  }

  if (route.action === 'refresh_active_module') {
    const rel = resolveActiveModuleRelevance({
      kind,
      eventProjectId: hotInput.eventProjectId,
      activeProjectId: hotInput.activeProjectId,
      activePanel,
      viewMode,
    }, relevanceTable);
    return Object.freeze({
      ...EMPTY_INTAKE_PLAN,
      matchedRule: `refresh_active_module:${rel.matchedRule}`,
      dirtyProjectId: rel.dirtyProjectId,
      setFlags: Object.freeze({
        ...EMPTY_INTAKE_PLAN.setFlags,
        activeSlice: rel.needsActiveSlice,
        activeModule: rel.needsActiveModule,
      }),
      schedules: rel.delayMs != null
        ? Object.freeze([Object.freeze({ lane: 'sseDelta', delayMs: rel.delayMs })])
        : EMPTY_INTAKE_PLAN.schedules,
    });
  }

  if (route.action === 'refresh_workspaces') {
    return Object.freeze({
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'refresh_workspaces',
      setFlags: Object.freeze({
        ...EMPTY_INTAKE_PLAN.setFlags,
        workspaces: true,
        activeSlice: true,
      }),
      schedules: Object.freeze([Object.freeze({ lane: 'sseDelta', delayMs: route.sseDelayMs })]),
    });
  }

  return EMPTY_INTAKE_PLAN;
}

/**
 * Pure evaluator for `UiSseIntakeChip` lifecycle & watchdog signals.
 */
export function evaluateSseLifecycleIntake(hotInput = {}, coldOverride = null) {
  const lifecycleTable = coldOverride?.lifecycleTable || UI_SSE_LIFECYCLE_INTAKE_TABLE;
  const cfg = coldOverride?.flushConfig || UI_SSE_FLUSH_CONFIG_TABLE;
  const signal = String(hotInput.signal || '');

  if (signal === 'sse_open') {
    if (!hotInput.wasReconnect || hotInput.hidden) return EMPTY_INTAKE_PLAN;
    const spec = lifecycleTable.sse_reconnect_open;
    return Object.freeze({
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'sse_reconnect_open',
      setFlags: Object.freeze({ ...EMPTY_INTAKE_PLAN.setFlags, ...spec.setFlags }),
      schedules: spec.schedules,
    });
  }

  if (signal === 'sse_snapshot') {
    if (hotInput.hidden) return EMPTY_INTAKE_PLAN;
    const isLagged = Boolean(hotInput.isLagged);
    if (hotInput.refreshInFlight && !isLagged) return EMPTY_INTAKE_PLAN;
    const key = isLagged ? 'sse_snapshot_lagged' : 'sse_snapshot_normal';
    const spec = lifecycleTable[key];
    return Object.freeze({
      ...EMPTY_INTAKE_PLAN,
      matchedRule: key,
      setFlags: Object.freeze({ ...EMPTY_INTAKE_PLAN.setFlags, ...spec.setFlags }),
      schedules: spec.schedules,
    });
  }

  if (signal === 'visibility_hidden') {
    return Object.freeze({
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'visibility_hidden',
      flushMemoryRejections: Boolean(hotInput.hasUnflushedMemoryRejections),
    });
  }

  if (signal === 'visibility_visible') {
    const spec = lifecycleTable.visibility_visible;
    return Object.freeze({
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'visibility_visible',
      setFlags: Object.freeze({ ...EMPTY_INTAKE_PLAN.setFlags, ...spec.setFlags }),
      schedules: spec.schedules,
    });
  }

  if (signal === 'watchdog_tick') {
    if (hotInput.hidden || hotInput.editingPaused) return EMPTY_INTAKE_PLAN;
    const refreshAnchorSidebar = Boolean(hotInput.hasActiveNodeId);
    const silenceMs = Number(hotInput.nowMs || 0) - Number(hotInput.lastSseActivityAt || 0);
    const canHeal = !hotInput.refreshInFlight && !hotInput.sseDeltaInFlight && silenceMs >= cfg.silenceThresholdMs;
    if (!canHeal) {
      return Object.freeze({
        ...EMPTY_INTAKE_PLAN,
        matchedRule: refreshAnchorSidebar ? 'watchdog_anchor_only' : 'watchdog_idle',
        refreshAnchorSidebar,
      });
    }
    const spec = lifecycleTable.watchdog_silence_heal;
    return Object.freeze({
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'watchdog_silence_heal',
      refreshAnchorSidebar,
      setFlags: Object.freeze({ ...EMPTY_INTAKE_PLAN.setFlags, ...spec.setFlags }),
      schedules: spec.schedules,
    });
  }

  if (signal === 'sse_error') {
    const nowMs = Number(hotInput.nowMs || 0);
    const lastProbeAt = Number(hotInput.lastAuthProbeAt || 0);
    const shouldProbe = nowMs - lastProbeAt >= cfg.authProbeIntervalMs;
    return Object.freeze({
      ...EMPTY_INTAKE_PLAN,
      matchedRule: shouldProbe ? 'sse_error_probe' : 'sse_error_throttled',
      probeHealth: shouldProbe,
      nextAuthProbeAt: shouldProbe ? nowMs : null,
    });
  }

  return EMPTY_INTAKE_PLAN;
}

/**
 * Pure evaluator for `UiSseFlushBatchChip`.
 */
export function evaluateSseFlushBatch(hotInput = {}, coldOverride = null) {
  const cfg = coldOverride?.flushConfig || UI_SSE_FLUSH_CONFIG_TABLE;
  const modeTable = coldOverride?.flushModeTable || UI_SSE_FLUSH_MODE_TABLE;

  const normalized = {
    sseDeltaInFlight: Boolean(hotInput.sseDeltaInFlight),
    refreshInFlight: Boolean(hotInput.refreshInFlight),
    refreshInFlightEpoch: Number(hotInput.refreshInFlightEpoch ?? -1),
    currentEpoch: Number(hotInput.currentEpoch ?? 0),
    taskIdsCount: Number(hotInput.taskIdsCount ?? 0),
    needsWorkspaces: Boolean(hotInput.needsWorkspaces),
    needsActiveSlice: Boolean(hotInput.needsActiveSlice),
    needsActiveModule: Boolean(hotInput.needsActiveModule),
    fetchChatHistory: Boolean(hotInput.fetchChatHistory),
    sessionVisible: Boolean(hotInput.sessionVisible),
    hasAgentKey: Boolean(hotInput.hasAgentKey),
    isOverviewViewMode: Boolean(hotInput.isOverviewViewMode),
  };

  const row = modeTable.find((r) => r.when(normalized, cfg))
    || modeTable[modeTable.length - 1];

  if (row.mode === 'defer') {
    return Object.freeze({
      ruleId: row.id,
      mode: 'defer',
      consumePending: false,
      rescheduleMs: cfg.deferRescheduleMs,
      loadWorkspaces: false,
      loadCompactTasks: false,
      loadStateSnapshot: false,
      loadVisibleChat: false,
      dirtyPanelOnModule: false,
      dirtyMainOnModule: false,
      trailingRescheduleMs: cfg.trailingRescheduleMs,
    });
  }

  if (row.mode === 'noop') {
    return Object.freeze({
      ruleId: row.id,
      mode: 'noop',
      consumePending: true,
      rescheduleMs: 0,
      loadWorkspaces: false,
      loadCompactTasks: false,
      loadStateSnapshot: false,
      loadVisibleChat: false,
      dirtyPanelOnModule: false,
      dirtyMainOnModule: false,
      trailingRescheduleMs: cfg.trailingRescheduleMs,
    });
  }

  const loadVisibleChat = Boolean(
    normalized.fetchChatHistory && normalized.sessionVisible && normalized.hasAgentKey,
  );
  return Object.freeze({
    ruleId: row.id,
    mode: row.mode,
    consumePending: row.consumePending,
    rescheduleMs: 0,
    loadWorkspaces: normalized.needsWorkspaces,
    loadCompactTasks: row.mode === 'compact_task_patch',
    loadStateSnapshot: row.mode === 'compact_task_patch' || row.mode === 'full_slice_snapshot',
    loadVisibleChat,
    dirtyPanelOnModule: normalized.needsActiveModule,
    dirtyMainOnModule: Boolean(normalized.needsActiveModule && normalized.isOverviewViewMode),
    trailingRescheduleMs: cfg.trailingRescheduleMs,
  });
}

export const UiBootTierPlanChip = Object.freeze({
  id: 'UiBootTierPlanChip',
  consumes: Object.freeze(['NavEpochState', 'ModuleLoadSpec', 'SessionVisibility']),
  produces: Object.freeze(['BootRefreshAdmissionPlan', 'Tier1PreloadPlan', 'PostRefreshTrailingPlan']),
  effect: 'Pure',
  tables: Object.freeze({
    UI_REFRESH_ADMISSION_TABLE,
    UI_TIER1_PRELOAD_PLAN_TABLE,
    UI_POST_REFRESH_TRAILING_TABLE,
  }),
  evaluate: evaluateBootTierPlan,
  evaluateTrailing: evaluatePostRefreshTrailing,
});

export const UiSseIntakeChip = Object.freeze({
  id: 'UiSseIntakeChip',
  consumes: Object.freeze(['SseRawDeltaSignal', 'ActiveViewContext', 'LifecycleWatchdogSignal']),
  produces: Object.freeze(['SseIntakePlan']),
  effect: 'Pure',
  tables: Object.freeze({
    UI_SSE_ACTIVE_MODULE_RELEVANCE_TABLE,
    UI_SSE_DELTA_ROUTE_TABLE,
    UI_SSE_LIFECYCLE_INTAKE_TABLE,
  }),
  evaluate: evaluateSseDeltaIntake,
  evaluateLifecycle: evaluateSseLifecycleIntake,
});

export const UiSseFlushBatchChip = Object.freeze({
  id: 'UiSseFlushBatchChip',
  consumes: Object.freeze(['PendingSseLedgerSnapshot', 'NavEpochState', 'ModuleLoadSpec']),
  produces: Object.freeze(['SseFlushBatchPlan']),
  effect: 'Pure',
  tables: Object.freeze({
    UI_SSE_FLUSH_CONFIG_TABLE,
    UI_SSE_FLUSH_MODE_TABLE,
  }),
  evaluate: evaluateSseFlushBatch,
});

export const UI_RUNTIME_SYNC_CHIP_CHAIN = Object.freeze([
  UiBootTierPlanChip,
  UiSseIntakeChip,
  UiSseFlushBatchChip,
]);

export function inspectRuntimeSyncCircuit() {
  return Object.freeze({
    id: 'UiRuntimeSyncCircuit',
    effect: 'Pure',
    lanes: Object.keys(SYNC_LANE_SPEC_TABLE),
    chips: UI_RUNTIME_SYNC_CHIP_CHAIN.map((chip) => Object.freeze({
      id: chip.id,
      effect: chip.effect,
      consumes: chip.consumes,
      produces: chip.produces,
      tableNames: Object.keys(chip.tables),
    })),
  });
}
