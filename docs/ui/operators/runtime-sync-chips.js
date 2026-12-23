import { bindTypedChips, chip } from './typed-chip.js';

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
const CROSS_PROJECT_GLOBAL_MODES = ['global-dashboard', 'memory-approvals'];

/**
 * @table:ui object=UiSyncLane kind=ui_sync_lane_specs module=runtime_sync_chips
 * Unified timer lane specification replacing 5 separate ad-hoc timer handles and wrappers.
 */
export const SYNC_LANE_SPEC_TABLE = {
  fastChat: {
    id: 'fastChat',
    defaultDelayMs: 120,
    idleResumeDelayMs: 120,
    busyRetryDelayMs: 140,
    trailingDelayMs: 140,
    respectEditingPause: true,
    replaceExisting: false,
  },
  liveJournal: {
    id: 'liveJournal',
    defaultDelayMs: 260,
    idleResumeDelayMs: 200,
    busyRetryDelayMs: 260,
    trailingDelayMs: 260,
    respectEditingPause: true,
    replaceExisting: false,
  },
  sseDelta: {
    id: 'sseDelta',
    defaultDelayMs: 280,
    idleResumeDelayMs: 220,
    busyRetryDelayMs: 240,
    trailingDelayMs: 260,
    respectEditingPause: true,
    replaceExisting: false,
  },
  backgroundRefresh: {
    id: 'backgroundRefresh',
    defaultDelayMs: 400,
    idleResumeDelayMs: 220,
    busyRetryDelayMs: 350,
    trailingDelayMs: 350,
    respectEditingPause: true,
    replaceExisting: false,
  },
  lowPriorityShards: {
    id: 'lowPriorityShards',
    defaultDelayMs: 120,
    idleResumeDelayMs: 120,
    busyRetryDelayMs: 120,
    trailingDelayMs: 120,
    respectEditingPause: false,
    replaceExisting: true,
  },
};

/**
 * @table:ui object=UiRefreshAdmission kind=ui_refresh_admission module=runtime_sync_chips
 * Ordered admission rules for `refreshAll`: cross-epoch navigation preempts in parallel,
 * while same-epoch requests coalesce onto the trailing edge.
 */
export const UI_REFRESH_ADMISSION_TABLE = [
  {
    id: 'coalesce_same_epoch',
    when: ({ inFlight, inFlightEpoch, currentEpoch }) => Boolean(inFlight && inFlightEpoch === currentEpoch),
    decision: 'coalesce_trailing',
    admit: false,
    queueTrailing: true,
  },
  {
    id: 'preempt_cross_epoch',
    when: ({ inFlight, inFlightEpoch, currentEpoch }) => Boolean(inFlight && inFlightEpoch !== currentEpoch),
    decision: 'admit_preempt',
    admit: true,
    queueTrailing: false,
  },
  {
    id: 'admit_idle',
    when: () => true,
    decision: 'admit_fresh',
    admit: true,
    queueTrailing: false,
  },
];

/**
 * @table:ui object=UiTier1Preload kind=ui_tier1_preload_plan module=runtime_sync_chips
 * Declarative 1-RTT Tier-1 preload matrix keyed by `(hasAgentKey, blockFirstPaintOnChat)`.
 */
export const UI_TIER1_PRELOAD_PLAN_TABLE = [
  {
    id: 'known_agent_1rtt_with_chat',
    hasAgentKey: true,
    blockFirstPaintOnChat: true,
    mode: 'known_agent_1rtt',
    loadChatInTier1: true,
    loadChatAfterDiscovery: false,
    deferFastChatAfterPaint: false,
    deferredFastChatDelayMs: 0,
  },
  {
    id: 'known_agent_1rtt_overview',
    hasAgentKey: true,
    blockFirstPaintOnChat: false,
    mode: 'known_agent_1rtt_overview',
    loadChatInTier1: false,
    loadChatAfterDiscovery: false,
    deferFastChatAfterPaint: true,
    deferredFastChatDelayMs: 160,
  },
  {
    id: 'cold_boot_discover_then_chat',
    hasAgentKey: false,
    blockFirstPaintOnChat: true,
    mode: 'cold_boot_discover_chat',
    loadChatInTier1: false,
    loadChatAfterDiscovery: true,
    deferFastChatAfterPaint: false,
    deferredFastChatDelayMs: 0,
  },
  {
    id: 'cold_boot_overview_only',
    hasAgentKey: false,
    blockFirstPaintOnChat: false,
    mode: 'cold_boot_overview',
    loadChatInTier1: false,
    loadChatAfterDiscovery: false,
    deferFastChatAfterPaint: true,
    deferredFastChatDelayMs: 160,
  },
];

/**
 * @table:ui object=UiPersistedSelectionRestore kind=ui_persisted_selection_restore module=runtime_sync_chips
 * Ordered rules governing reload / cold-boot restoration of `activePanel` and sidebar project expansion.
 */
const UI_PERSISTED_SELECTION_RESTORE_TABLE = [
  {
    id: 'url_override',
    when: ({ savedSelection }) => Boolean(savedSelection && savedSelection.source === 'url'),
    resolvePanel: () => null,
    expandNonGlobalProject: true,
  },
  {
    id: 'saved_valid_tab_panel',
    when: ({ savedSelection, validMainTabPanels }) => Boolean(
      savedSelection
        && savedSelection.hasExplicitPanel
        && typeof savedSelection.activePanel === 'string'
        && savedSelection.activePanel
        && validMainTabPanels?.has?.(savedSelection.activePanel),
    ),
    resolvePanel: ({ savedSelection }) => savedSelection.activePanel,
    expandNonGlobalProject: true,
  },
  {
    id: 'saved_session_or_legacy',
    when: ({ savedSelection }) => Boolean(savedSelection && savedSelection.agentKey && savedSelection.projId),
    resolvePanel: () => null,
    expandNonGlobalProject: true,
  },
  {
    id: 'cold_boot_no_selection',
    when: () => true,
    resolvePanel: () => 'overview',
    expandNonGlobalProject: false,
  },
];

/**
 * @table:ui object=UiSessionHydrationPolicy kind=ui_session_hydration_policy module=runtime_sync_chips
 * Ordered rules deciding whether `ensureSessionHydrated()` fetches chat history or defers to an active refresh.
 */
const UI_SESSION_HYDRATION_POLICY_TABLE = [
  {
    id: 'no_agent',
    action: 'skip',
    when: ({ agentKey }) => !agentKey,
  },
  {
    id: 'active_same_epoch_refresh',
    action: 'defer_to_active_refresh',
    when: ({ refreshInFlight, refreshInFlightEpoch, currentEpoch }) => Boolean(
      refreshInFlight && Number(refreshInFlightEpoch) === Number(currentEpoch),
    ),
  },
  {
    id: 'messages_not_hydrated_for_agent',
    action: 'hydrate_now',
    when: ({ agentKey, hydratedChatAgentKey }) => Boolean(agentKey && hydratedChatAgentKey !== agentKey),
  },
  {
    id: 'missing_meta_or_pending',
    action: 'hydrate_now',
    when: ({ hasLoadedMeta, pendingChat, pendingChatQueue }) => Boolean(
      !hasLoadedMeta || pendingChat || pendingChatQueue,
    ),
  },
  {
    id: 'already_hydrated',
    action: 'skip',
    when: () => true,
  },
];

/**
 * @table:ui object=UiChatCommitPolicy kind=ui_chat_commit_policy module=runtime_sync_chips
 * Ordered rules deciding how `commitHydratedChatResponse()` handles fresh vs HTTP 304 cached replies.
 */
const UI_CHAT_COMMIT_POLICY_TABLE = [
  {
    id: 'stale_or_missing_agent',
    action: 'drop_stale_agent',
    when: ({ agentKey, activeAgentKey }) => Boolean(!agentKey || (activeAgentKey && agentKey !== activeAgentKey)),
  },
  {
    id: 'unhydrated_agent_or_fresh',
    action: 'commit_chat_delta',
    when: ({ agentKey, hydratedChatAgentKey, unchanged, hasDirtySet }) => Boolean(
      hydratedChatAgentKey !== agentKey || !unchanged || !hasDirtySet,
    ),
  },
  {
    id: 'unchanged_already_hydrated',
    action: 'meta_only',
    when: () => true,
  },
];

/**
 * @table:ui object=UiPostRefreshTrailing kind=ui_post_refresh_trailing module=runtime_sync_chips
 * Trailing-edge recovery parameters when an admitted `refreshAll` finishes.
 */
const UI_POST_REFRESH_TRAILING_TABLE = {
  crossEpochRefreshDelayMs: 10,
  sameEpochRefreshDelayMs: 350,
  pendingSseCatchupDelayMs: 60,
};

/**
 * @table:ui object=UiSseModuleRelevance kind=ui_sse_module_relevance module=runtime_sync_chips
 * Ordered lazy-panel relevance table replacing the 65-line procedural `if (kind.startsWith(...))` chain.
 * Only schedules module/slice invalidation when the active panel or overview mode actually displays that domain.
 */
export const UI_SSE_ACTIVE_MODULE_RELEVANCE_TABLE = [
  {
    id: 'bug_events',
    matchPrefix: 'bug.',
    matchExact: null,
    needsActiveSlice: false,
    panels: ['bugs'],
    viewModes: ['global-dashboard'],
    includeOverviewModes: false,
    delayMs: 300,
  },
  {
    id: 'patrol_events',
    matchPrefix: 'patrol.',
    matchExact: null,
    needsActiveSlice: false,
    panels: ['patrol'],
    viewModes: [],
    includeOverviewModes: false,
    delayMs: 300,
  },
  {
    id: 'inbox_events',
    matchPrefix: null,
    matchExact: 'inbox.updated',
    needsActiveSlice: false,
    panels: ['inbox'],
    viewModes: [],
    includeOverviewModes: false,
    delayMs: 300,
  },
  {
    id: 'memory_reconcile_events',
    matchPrefix: 'memory.reconcile.',
    matchExact: null,
    needsActiveSlice: false,
    panels: [],
    viewModes: ['memory-approvals'],
    includeOverviewModes: false,
    delayMs: 300,
  },
  {
    id: 'design_events',
    matchPrefix: 'design.',
    matchExact: null,
    needsActiveSlice: false,
    panels: ['design', 'board', 'overview'],
    viewModes: [],
    includeOverviewModes: false,
    delayMs: 300,
  },
  {
    id: 'swarm_board_events',
    matchPrefix: null,
    matchExact: 'swarm.board_message',
    needsActiveSlice: false,
    panels: ['overview', 'board'],
    viewModes: [],
    includeOverviewModes: false,
    delayMs: 300,
  },
  {
    id: 'ticket_events',
    matchPrefix: 'ticket.',
    matchExact: null,
    needsActiveSlice: true,
    panels: ['tickets', 'board', 'overview'],
    viewModes: [],
    includeOverviewModes: true,
    delayMs: 300,
  },
  {
    id: 'fallback_runtime_module',
    matchPrefix: null,
    matchExact: null,
    needsActiveSlice: true,
    panels: null,
    viewModes: null,
    includeOverviewModes: true,
    alwaysActiveModule: true,
    delayMs: 300,
  },
];

/**
 * @table:ui object=UiSseDeltaRoute kind=ui_sse_delta_route module=runtime_sync_chips
 * Declarative routing table from backend `deltaAction` category to dirty-ledger intents & timer lanes.
 */
export const UI_SSE_DELTA_ROUTE_TABLE = {
  patch_task: {
    action: 'patch_task',
    sseDelayMs: 250,
    fallbackActiveSliceWhenMissingTaskId: true,
  },
  refresh_chat: {
    action: 'refresh_chat',
    fastChatDelayMs: 100,
    commInboxSseDelayMs: 220,
  },
  refresh_live_journal: {
    action: 'refresh_live_journal',
    liveJournalDelayMs: 260,
    wildcardWhenMissingTaskId: true,
  },
  refresh_chat_queue: {
    action: 'refresh_chat_queue',
    fastChatDelayMs: 120,
  },
  refresh_active_module: {
    action: 'refresh_active_module',
    defaultSseDelayMs: 300,
  },
  refresh_workspaces: {
    action: 'refresh_workspaces',
    sseDelayMs: 320,
  },
};

/**
 * @table:ui object=UiSseLifecycleIntake kind=ui_sse_lifecycle_intake module=runtime_sync_chips
 * Declarative lifecycle & watchdog self-healing table (`sse_open`, `sse_snapshot`, `visibility`, `watchdog`, `sse_error`).
 */
export const UI_SSE_LIFECYCLE_INTAKE_TABLE = {
  sse_reconnect_open: {
    setFlags: { activeSlice: true, chat: true, activeModule: true },
    schedules: [
      { lane: 'sseDelta', delayMs: 60 },
      { lane: 'fastChat', delayMs: 60 },
    ],
  },
  sse_snapshot_lagged: {
    setFlags: { activeSlice: true, chat: true, activeModule: true },
    schedules: [
      { lane: 'sseDelta', delayMs: 60 },
      { lane: 'fastChat', delayMs: 60 },
    ],
  },
  sse_snapshot_normal: {
    setFlags: { activeSlice: true, chat: true, activeModule: false },
    schedules: [
      { lane: 'sseDelta', delayMs: 250 },
      { lane: 'fastChat', delayMs: 200 },
    ],
  },
  visibility_visible: {
    setFlags: { activeSlice: true, chat: true, activeModule: true },
    schedules: [
      { lane: 'sseDelta', delayMs: 50 },
      { lane: 'fastChat', delayMs: 50 },
    ],
  },
  watchdog_silence_heal: {
    setFlags: { activeSlice: true, chat: true, activeModule: false },
    schedules: [
      { lane: 'sseDelta', delayMs: 60 },
      { lane: 'fastChat', delayMs: 60 },
    ],
  },
};

/**
 * @table:ui object=UiSseFlushConfig kind=ui_sse_flush_config module=runtime_sync_chips
 * Tunable cold-config thresholds for SSE batch coalescing, watchdog silence healing, and auth probing.
 */
export const UI_SSE_FLUSH_CONFIG_TABLE = {
  compactPatchMaxTasks: 6,
  deferRescheduleMs: 240,
  trailingRescheduleMs: 260,
  silenceThresholdMs: 15_000,
  authProbeIntervalMs: 10_000,
};

/**
 * @table:ui object=UiSseFlushMode kind=ui_sse_flush_mode module=runtime_sync_chips
 * Ordered execution-mode decision table for `flushSseDelta`.
 */
export const UI_SSE_FLUSH_MODE_TABLE = [
  {
    id: 'defer_busy',
    mode: 'defer',
    consumePending: false,
    when: (hot) => Boolean(hot.sseDeltaInFlight || (hot.refreshInFlight && hot.refreshInFlightEpoch === hot.currentEpoch)),
  },
  {
    id: 'noop_empty',
    mode: 'noop',
    consumePending: true,
    when: (hot) => hot.taskIdsCount === 0 && !hot.needsWorkspaces && !hot.needsActiveSlice && !hot.needsActiveModule,
  },
  {
    id: 'full_slice_snapshot',
    mode: 'full_slice_snapshot',
    consumePending: true,
    when: (hot, cfg) => Boolean(hot.needsActiveSlice || hot.taskIdsCount > cfg.compactPatchMaxTasks),
  },
  {
    id: 'compact_task_patch',
    mode: 'compact_task_patch',
    consumePending: true,
    when: (hot, cfg) => Boolean(!hot.needsActiveSlice && hot.taskIdsCount > 0 && hot.taskIdsCount <= cfg.compactPatchMaxTasks),
  },
  {
    id: 'module_or_workspaces_only',
    mode: 'module_or_workspaces_only',
    consumePending: true,
    when: () => true,
  },
];

const EMPTY_INTAKE_PLAN = {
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
  setFlags: {
    workspaces: false,
    activeSlice: false,
    activeModule: false,
    chat: false,
    chatQueue: false,
  },
  schedules: [],
};

export function createSyncCircuitLedger(nowMs = Date.now()) {
  return {
    refresh: {
      runSeq: 0,
      inFlight: false,
      inFlightEpoch: -1,
      inFlightPromise: null,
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
      activeBaseUrl: '',
      everOpened: false,
      lastSeq: 0,
      reconnectTimer: null,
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
function evaluateBootTierPlan(hotInput = {}, coldOverride = null) {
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

  return {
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
  };
}

function evaluatePostRefreshTrailing(hotInput = {}, coldOverride = null) {
  const trailingCfg = coldOverride?.trailingTable || UI_POST_REFRESH_TRAILING_TABLE;
  const refreshQueued = Boolean(hotInput.refreshQueued);
  const currentEpoch = Number(hotInput.currentEpoch ?? 0);
  const startEpoch = Number(hotInput.startEpoch ?? 0);
  const hasPendingSse = Boolean(hotInput.hasPendingSse);

  const schedules = [];
  if (refreshQueued) {
    schedules.push({
      lane: 'backgroundRefresh',
      delayMs: currentEpoch !== startEpoch
        ? trailingCfg.crossEpochRefreshDelayMs
        : trailingCfg.sameEpochRefreshDelayMs,
    });
  }
  if (hasPendingSse) {
    schedules.push({
      lane: 'sseDelta',
      delayMs: trailingCfg.pendingSseCatchupDelayMs,
    });
  }
  return {
    clearInFlight: true,
    clearQueued: refreshQueued,
    schedules: schedules,
  };
}

/**
 * Pure active-module relevance lookup against `UI_SSE_ACTIVE_MODULE_RELEVANCE_TABLE`.
 */
function resolveActiveModuleRelevance({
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
    return {
      matchedRule: 'cross_project_filtered',
      dirtyProjectId,
      needsActiveSlice: false,
      needsActiveModule: false,
      delayMs: null,
    };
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

  return {
    matchedRule: row.id,
    dirtyProjectId,
    needsActiveSlice,
    needsActiveModule: activeModuleMatched,
    delayMs: shouldSchedule ? row.delayMs : null,
  };
}

/**
 * Pure evaluator for `UiSseIntakeChip` (delta events).
 */
function evaluateSseDeltaIntake(hotInput = {}, coldOverride = null) {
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
    const refreshJournalOnTaskTransition = (
      kind === 'task.retry' || kind === 'task.started' || kind === 'task.reopened'
    ) && hasTid;
    const schedules = [{ lane: 'sseDelta', delayMs: route.sseDelayMs }];
    if (refreshJournalOnTaskTransition) {
      schedules.push({ lane: 'liveJournal', delayMs: 260 });
    }
    return {
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'patch_task',
      addTaskId: hasTid ? taskId : null,
      addJournalTaskId: refreshJournalOnTaskTransition ? taskId : null,
      patchLiveActivity: Boolean(hasTid && hotInput.hasLiveActivity),
      setFlags: {
        ...EMPTY_INTAKE_PLAN.setFlags,
        activeSlice: !hasTid && Boolean(route.fallbackActiveSliceWhenMissingTaskId),
      },
      schedules: schedules,
    };
  }

  if (route.action === 'refresh_chat') {
    const invalidateTarget = hotInput.invalidateChatSession
      ? (eventAgentKey || activeAgentKey || '*')
      : null;
    const matchesActiveAgent = !eventAgentKey || !activeAgentKey || eventAgentKey === activeAgentKey;
    const alsoRefreshInbox = kind === 'comm.message' && activePanel === 'inbox';
    const schedules = [];
    if (matchesActiveAgent) {
      schedules.push({ lane: 'fastChat', delayMs: route.fastChatDelayMs });
    }
    if (alsoRefreshInbox) {
      schedules.push({ lane: 'sseDelta', delayMs: route.commInboxSseDelayMs });
    }
    return {
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'refresh_chat',
      invalidateChatAgentKey: invalidateTarget,
      setFlags: {
        ...EMPTY_INTAKE_PLAN.setFlags,
        chat: matchesActiveAgent,
        activeModule: alsoRefreshInbox,
      },
      schedules: schedules,
    };
  }

  if (route.action === 'refresh_live_journal') {
    const journalTarget = taskId || (route.wildcardWhenMissingTaskId ? '*' : null);
    return {
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'refresh_live_journal',
      addJournalTaskId: journalTarget,
      patchLiveActivity: Boolean(taskId && hotInput.hasLiveActivity),
      schedules: [{ lane: 'liveJournal', delayMs: route.liveJournalDelayMs }],
    };
  }

  if (route.action === 'refresh_chat_queue') {
    return {
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'refresh_chat_queue',
      setFlags: {
        ...EMPTY_INTAKE_PLAN.setFlags,
        chatQueue: true,
      },
      schedules: [{ lane: 'fastChat', delayMs: route.fastChatDelayMs }],
    };
  }

  if (route.action === 'refresh_active_module') {
    const rel = resolveActiveModuleRelevance({
      kind,
      eventProjectId: hotInput.eventProjectId,
      activeProjectId: hotInput.activeProjectId,
      activePanel,
      viewMode,
    }, relevanceTable);
    return {
      ...EMPTY_INTAKE_PLAN,
      matchedRule: `refresh_active_module:${rel.matchedRule}`,
      dirtyProjectId: rel.dirtyProjectId,
      setFlags: {
        ...EMPTY_INTAKE_PLAN.setFlags,
        activeSlice: rel.needsActiveSlice,
        activeModule: rel.needsActiveModule,
      },
      schedules: rel.delayMs != null
        ? [{ lane: 'sseDelta', delayMs: rel.delayMs }]
        : EMPTY_INTAKE_PLAN.schedules,
    };
  }

  if (route.action === 'refresh_workspaces') {
    return {
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'refresh_workspaces',
      setFlags: {
        ...EMPTY_INTAKE_PLAN.setFlags,
        workspaces: true,
        activeSlice: true,
      },
      schedules: [{ lane: 'sseDelta', delayMs: route.sseDelayMs }],
    };
  }

  return EMPTY_INTAKE_PLAN;
}

/**
 * Pure evaluator for `UiSseIntakeChip` lifecycle & watchdog signals.
 */
function evaluateSseLifecycleIntake(hotInput = {}, coldOverride = null) {
  const lifecycleTable = coldOverride?.lifecycleTable || UI_SSE_LIFECYCLE_INTAKE_TABLE;
  const cfg = coldOverride?.flushConfig || UI_SSE_FLUSH_CONFIG_TABLE;
  const signal = String(hotInput.signal || '');

  if (signal === 'sse_open') {
    if (!hotInput.wasReconnect || hotInput.hidden) return EMPTY_INTAKE_PLAN;
    if (hotInput.hasIncrementalCursor) {
      return {
        ...EMPTY_INTAKE_PLAN,
        matchedRule: 'sse_incremental_resume',
      };
    }
    const spec = lifecycleTable.sse_reconnect_open;
    return {
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'sse_reconnect_open',
      setFlags: { ...EMPTY_INTAKE_PLAN.setFlags, ...spec.setFlags },
      schedules: spec.schedules,
    };
  }

  if (signal === 'sse_snapshot') {
    if (hotInput.hidden) return EMPTY_INTAKE_PLAN;
    const isLagged = Boolean(hotInput.isLagged);
    if (hotInput.refreshInFlight && !isLagged) return EMPTY_INTAKE_PLAN;
    const key = isLagged ? 'sse_snapshot_lagged' : 'sse_snapshot_normal';
    const spec = lifecycleTable[key];
    return {
      ...EMPTY_INTAKE_PLAN,
      matchedRule: key,
      setFlags: { ...EMPTY_INTAKE_PLAN.setFlags, ...spec.setFlags },
      schedules: spec.schedules,
    };
  }

  if (signal === 'visibility_hidden') {
    return {
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'visibility_hidden',
      flushMemoryRejections: Boolean(hotInput.hasUnflushedMemoryRejections),
    };
  }

  if (signal === 'visibility_visible') {
    const spec = lifecycleTable.visibility_visible;
    return {
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'visibility_visible',
      setFlags: { ...EMPTY_INTAKE_PLAN.setFlags, ...spec.setFlags },
      schedules: spec.schedules,
    };
  }

  if (signal === 'watchdog_tick') {
    if (hotInput.hidden || hotInput.editingPaused) return EMPTY_INTAKE_PLAN;
    const refreshAnchorSidebar = Boolean(hotInput.hasActiveNodeId);
    const silenceMs = Number(hotInput.nowMs || 0) - Number(hotInput.lastSseActivityAt || 0);
    const canHeal = !hotInput.refreshInFlight && !hotInput.sseDeltaInFlight && silenceMs >= cfg.silenceThresholdMs;
    if (!canHeal) {
      return {
        ...EMPTY_INTAKE_PLAN,
        matchedRule: refreshAnchorSidebar ? 'watchdog_anchor_only' : 'watchdog_idle',
        refreshAnchorSidebar,
      };
    }
    const spec = lifecycleTable.watchdog_silence_heal;
    return {
      ...EMPTY_INTAKE_PLAN,
      matchedRule: 'watchdog_silence_heal',
      refreshAnchorSidebar,
      setFlags: { ...EMPTY_INTAKE_PLAN.setFlags, ...spec.setFlags },
      schedules: spec.schedules,
    };
  }

  if (signal === 'sse_error') {
    const nowMs = Number(hotInput.nowMs || 0);
    const lastProbeAt = Number(hotInput.lastAuthProbeAt || 0);
    const shouldProbe = nowMs - lastProbeAt >= cfg.authProbeIntervalMs;
    return {
      ...EMPTY_INTAKE_PLAN,
      matchedRule: shouldProbe ? 'sse_error_probe' : 'sse_error_throttled',
      probeHealth: shouldProbe,
      nextAuthProbeAt: shouldProbe ? nowMs : null,
    };
  }

  return EMPTY_INTAKE_PLAN;
}

/**
 * Pure evaluator for `UiSseFlushBatchChip`.
 */
function evaluateSseFlushBatch(hotInput = {}, coldOverride = null) {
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
    return {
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
    };
  }

  if (row.mode === 'noop') {
    return {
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
    };
  }

  const loadVisibleChat = Boolean(
    normalized.fetchChatHistory && normalized.sessionVisible && normalized.hasAgentKey,
  );
  return {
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
  };
}

function evaluatePersistedRestore(hotInput = {}, coldOverride = null) {
  const table = coldOverride?.persistedRestoreTable || UI_PERSISTED_SELECTION_RESTORE_TABLE;
  const savedSelection = hotInput.savedSelection || null;
  const rawTabs = hotInput.validMainTabPanels;
  const validMainTabPanels = rawTabs instanceof Set
    ? rawTabs
    : new Set(Array.isArray(rawTabs) ? rawTabs : []);
  const row = table.find((r) => r.when({ savedSelection, validMainTabPanels }))
    || table[table.length - 1];
  const isNonGlobal = Boolean(
    savedSelection
      && savedSelection.projId
      && savedSelection.projId !== 'global'
      && savedSelection.scopeType !== 'global',
  );
  return {
    matchedRule: row.id,
    nextActivePanel: row.resolvePanel({ savedSelection, validMainTabPanels }),
    shouldExpandProject: Boolean(row.expandNonGlobalProject && isNonGlobal),
  };
}

function evaluateSessionHydration(hotInput = {}, coldOverride = null) {
  const table = coldOverride?.sessionHydrationTable || UI_SESSION_HYDRATION_POLICY_TABLE;
  const ctx = {
    agentKey: String(hotInput.agentKey || '').trim(),
    hydratedChatAgentKey: hotInput.hydratedChatAgentKey || null,
    hasLoadedMeta: Boolean(hotInput.hasLoadedMeta),
    pendingChat: Boolean(hotInput.pendingChat),
    pendingChatQueue: Boolean(hotInput.pendingChatQueue),
    refreshInFlight: Boolean(hotInput.refreshInFlight),
    refreshInFlightEpoch: Number(hotInput.refreshInFlightEpoch ?? -1),
    currentEpoch: Number(hotInput.currentEpoch ?? 0),
  };
  const row = table.find((r) => r.when(ctx)) || table[table.length - 1];
  return {
    matchedRule: row.id,
    action: row.action,
  };
}

function evaluateChatCommit(hotInput = {}, coldOverride = null) {
  const table = coldOverride?.chatCommitTable || UI_CHAT_COMMIT_POLICY_TABLE;
  const ctx = {
    agentKey: String(hotInput.agentKey || '').trim(),
    activeAgentKey: String(hotInput.activeAgentKey || '').trim(),
    hydratedChatAgentKey: hotInput.hydratedChatAgentKey || null,
    unchanged: Boolean(hotInput.unchanged),
    hasDirtySet: Boolean(hotInput.hasDirtySet),
  };
  const row = table.find((r) => r.when(ctx)) || table[table.length - 1];
  return {
    matchedRule: row.id,
    action: row.action,
  };
}

// cold: &UiProjectionPolicyTable
export const UiBootTierPlanChip = bindTypedChips('UiBootTierPlanChip', 'ui_input', 'ui_output', [chip('ValidateUiBootTierPlanChip', 'ui_input', 'ui_mid', 'Pure', 'evaluateBootTierPlan'), chip('ProjectUiBootTierPlanChip', 'ui_mid', 'ui_output', 'Pure', 'evaluateBootTierPlan')], {
  id: 'UiBootTierPlanChip',
  consumes: ['NavEpochState', 'ModuleLoadSpec', 'SessionVisibility'],
  produces: ['BootRefreshAdmissionPlan', 'Tier1PreloadPlan', 'PostRefreshTrailingPlan'],
  effect: 'Pure',
  tables: {
    UI_REFRESH_ADMISSION_TABLE,
    UI_TIER1_PRELOAD_PLAN_TABLE,
    UI_POST_REFRESH_TRAILING_TABLE,
    UI_PERSISTED_SELECTION_RESTORE_TABLE,
    UI_SESSION_HYDRATION_POLICY_TABLE,
    UI_CHAT_COMMIT_POLICY_TABLE,
  },
  evaluate: evaluateBootTierPlan,
  evaluateTrailing: evaluatePostRefreshTrailing,
  evaluatePersistedRestore,
  evaluateSessionHydration,
  evaluateChatCommit,});

// cold: &UiProjectionPolicyTable
export const UiSseIntakeChip = bindTypedChips('UiSseIntakeChip', 'ui_input', 'ui_output', [chip('ValidateUiSseIntakeChip', 'ui_input', 'ui_mid', 'Pure', 'evaluateSseDeltaIntake'), chip('ProjectUiSseIntakeChip', 'ui_mid', 'ui_output', 'Pure', 'evaluateSseDeltaIntake')], {
  id: 'UiSseIntakeChip',
  consumes: ['SseRawDeltaSignal', 'ActiveViewContext', 'LifecycleWatchdogSignal'],
  produces: ['SseIntakePlan'],
  effect: 'Pure',
  tables: {
    UI_SSE_ACTIVE_MODULE_RELEVANCE_TABLE,
    UI_SSE_DELTA_ROUTE_TABLE,
    UI_SSE_LIFECYCLE_INTAKE_TABLE,
  },
  evaluate: evaluateSseDeltaIntake,
  evaluateLifecycle: evaluateSseLifecycleIntake,});

// cold: &UiProjectionPolicyTable
export const UiSseFlushBatchChip = bindTypedChips('UiSseFlushBatchChip', 'ui_input', 'ui_output', [chip('ValidateUiSseFlushBatchChip', 'ui_input', 'ui_mid', 'Pure', 'evaluateSseFlushBatch'), chip('ProjectUiSseFlushBatchChip', 'ui_mid', 'ui_output', 'Pure', 'evaluateSseFlushBatch')], {
  id: 'UiSseFlushBatchChip',
  consumes: ['PendingSseLedgerSnapshot', 'NavEpochState', 'ModuleLoadSpec'],
  produces: ['SseFlushBatchPlan'],
  effect: 'Pure',
  tables: {
    UI_SSE_FLUSH_CONFIG_TABLE,
    UI_SSE_FLUSH_MODE_TABLE,
  },
  evaluate: evaluateSseFlushBatch,});

