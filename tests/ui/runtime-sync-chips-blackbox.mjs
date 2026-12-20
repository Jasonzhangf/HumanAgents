import test from 'node:test';
import assert from 'node:assert/strict';

import {
  SYNC_LANE_SPEC_TABLE,
  UI_REFRESH_ADMISSION_TABLE,
  UI_SSE_ACTIVE_MODULE_RELEVANCE_TABLE,
  UI_SSE_DELTA_ROUTE_TABLE,
  UI_SSE_FLUSH_CONFIG_TABLE,
  UI_SSE_FLUSH_MODE_TABLE,
  UI_SSE_LIFECYCLE_INTAKE_TABLE,
  UI_TIER1_PRELOAD_PLAN_TABLE,
  UiBootTierPlanChip,
  UiSseFlushBatchChip,
  UiSseIntakeChip,
  applySseIntakePlanToLedger,
  createSyncCircuitLedger,
  hasPendingSseDeltaWork,
} from '../../docs/ui/operators/runtime-sync-chips.js';
import { createRuntimeSyncController } from '../../docs/ui/operators/runtime-sync.js';
import { createInitialUiStoreState } from '../../docs/ui/state/store.js';

test('UiBootTierPlanChip: adjudicates same-epoch coalesce vs cross-epoch preempt and 4 Tier-1 preload modes', () => {
  const sameEpoch = UiBootTierPlanChip.evaluate({
    inFlight: true,
    inFlightEpoch: 4,
    currentEpoch: 4,
    hasAgentKey: true,
    fetchChatHistory: true,
    sessionVisible: true,
  });
  assert.equal(sameEpoch.admit, false);
  assert.equal(sameEpoch.decision, 'coalesce_trailing');
  assert.equal(sameEpoch.queueTrailing, true);

  const crossEpoch = UiBootTierPlanChip.evaluate({
    inFlight: true,
    inFlightEpoch: 4,
    currentEpoch: 5,
    hasAgentKey: true,
    fetchChatHistory: true,
    sessionVisible: true,
  });
  assert.equal(crossEpoch.admit, true);
  assert.equal(crossEpoch.decision, 'admit_preempt');
  assert.equal(crossEpoch.preloadMode, 'known_agent_1rtt');
  assert.equal(crossEpoch.loadChatInTier1, true);
  assert.equal(crossEpoch.deferFastChatAfterPaint, false);

  const knownAgentPanelView = UiBootTierPlanChip.evaluate({
    inFlight: false,
    currentEpoch: 5,
    hasAgentKey: true,
    fetchChatHistory: true,
    sessionVisible: false,
  });
  assert.equal(knownAgentPanelView.preloadMode, 'known_agent_1rtt_overview');
  assert.equal(knownAgentPanelView.loadChatInTier1, false);
  assert.equal(knownAgentPanelView.deferFastChatAfterPaint, true);
  assert.equal(knownAgentPanelView.deferredFastChatDelayMs, 160);

  const coldBootSession = UiBootTierPlanChip.evaluate({
    inFlight: false,
    currentEpoch: 0,
    hasAgentKey: false,
    fetchChatHistory: true,
    sessionVisible: true,
  });
  assert.equal(coldBootSession.preloadMode, 'cold_boot_discover_chat');
  assert.equal(coldBootSession.loadChatInTier1, false);
  assert.equal(coldBootSession.loadChatAfterDiscovery, true);

  const coldBootOverview = UiBootTierPlanChip.evaluate({
    inFlight: false,
    currentEpoch: 0,
    hasAgentKey: false,
    fetchChatHistory: false,
    sessionVisible: false,
  });
  assert.equal(coldBootOverview.preloadMode, 'cold_boot_overview');
  assert.equal(coldBootOverview.deferFastChatAfterPaint, false);

  const trailingCross = UiBootTierPlanChip.evaluateTrailing({
    refreshQueued: true,
    currentEpoch: 9,
    startEpoch: 7,
    hasPendingSse: true,
  });
  assert.deepEqual(trailingCross.schedules, [
    { lane: 'backgroundRefresh', delayMs: 10 },
    { lane: 'sseDelta', delayMs: 60 },
  ]);

  const trailingSame = UiBootTierPlanChip.evaluateTrailing({
    refreshQueued: true,
    currentEpoch: 7,
    startEpoch: 7,
    hasPendingSse: false,
  });
  assert.deepEqual(trailingSame.schedules, [
    { lane: 'backgroundRefresh', delayMs: 350 },
  ]);
});

test('UiSseIntakeChip: declarative 8-row active-module lazy filter, 6 delta routes, and watchdog lifecycle rules', () => {
  const crossProjFiltered = UiSseIntakeChip.evaluate({
    hidden: false,
    deltaAction: 'refresh_active_module',
    kind: 'bug.updated',
    eventProjectId: 'proj-other',
    activeProjectId: 'proj-cur',
    activePanel: 'bugs',
    viewMode: 'agent',
  });
  assert.equal(crossProjFiltered.matchedRule, 'refresh_active_module:cross_project_filtered');
  assert.equal(crossProjFiltered.dirtyProjectId, 'proj-other');
  assert.equal(crossProjFiltered.schedules.length, 0);

  const globalDashAdmitted = UiSseIntakeChip.evaluate({
    hidden: false,
    deltaAction: 'refresh_active_module',
    kind: 'bug.updated',
    eventProjectId: 'proj-other',
    activeProjectId: 'proj-cur',
    activePanel: null,
    viewMode: 'global-dashboard',
  });
  assert.equal(globalDashAdmitted.matchedRule, 'refresh_active_module:bug_events');
  assert.equal(globalDashAdmitted.setFlags.activeModule, true);
  assert.equal(globalDashAdmitted.setFlags.activeSlice, false);
  assert.deepEqual(globalDashAdmitted.schedules, [{ lane: 'sseDelta', delayMs: 300 }]);

  const patrolLazySkip = UiSseIntakeChip.evaluate({
    hidden: false,
    deltaAction: 'refresh_active_module',
    kind: 'patrol.wakeup',
    eventProjectId: 'proj-cur',
    activeProjectId: 'proj-cur',
    activePanel: 'overview',
    viewMode: 'agent',
  });
  assert.equal(patrolLazySkip.matchedRule, 'refresh_active_module:patrol_events');
  assert.equal(patrolLazySkip.setFlags.activeModule, false);
  assert.equal(patrolLazySkip.schedules.length, 0);

  const ticketOnBugs = UiSseIntakeChip.evaluate({
    hidden: false,
    deltaAction: 'refresh_active_module',
    kind: 'ticket.created',
    eventProjectId: 'proj-cur',
    activeProjectId: 'proj-cur',
    activePanel: 'bugs',
    viewMode: 'agent',
  });
  assert.equal(ticketOnBugs.setFlags.activeSlice, true);
  assert.equal(ticketOnBugs.setFlags.activeModule, false);
  assert.deepEqual(ticketOnBugs.schedules, [{ lane: 'sseDelta', delayMs: 300 }]);

  const commOnInbox = UiSseIntakeChip.evaluate({
    hidden: false,
    deltaAction: 'refresh_chat',
    kind: 'comm.message',
    eventAgentKey: 'agent-a',
    activeAgentKey: 'agent-a',
    activePanel: 'inbox',
    viewMode: 'agent',
    invalidateChatSession: true,
  });
  assert.equal(commOnInbox.invalidateChatAgentKey, 'agent-a');
  assert.equal(commOnInbox.setFlags.chat, true);
  assert.equal(commOnInbox.setFlags.activeModule, true);
  assert.deepEqual(commOnInbox.schedules, [
    { lane: 'fastChat', delayMs: 100 },
    { lane: 'sseDelta', delayMs: 220 },
  ]);

  const watchdogQuiet = UiSseIntakeChip.evaluateLifecycle({
    signal: 'watchdog_tick',
    hidden: false,
    editingPaused: false,
    hasActiveNodeId: true,
    refreshInFlight: false,
    sseDeltaInFlight: false,
    nowMs: 20_000,
    lastSseActivityAt: 10_000,
  });
  assert.equal(watchdogQuiet.matchedRule, 'watchdog_anchor_only');
  assert.equal(watchdogQuiet.refreshAnchorSidebar, true);
  assert.equal(watchdogQuiet.schedules.length, 0);

  const watchdogHeal = UiSseIntakeChip.evaluateLifecycle({
    signal: 'watchdog_tick',
    hidden: false,
    editingPaused: false,
    hasActiveNodeId: false,
    refreshInFlight: false,
    sseDeltaInFlight: false,
    nowMs: 30_000,
    lastSseActivityAt: 10_000,
  });
  assert.equal(watchdogHeal.matchedRule, 'watchdog_silence_heal');
  assert.equal(watchdogHeal.setFlags.activeSlice, true);
  assert.equal(watchdogHeal.setFlags.chat, true);
  assert.deepEqual(watchdogHeal.schedules, [
    { lane: 'sseDelta', delayMs: 60 },
    { lane: 'fastChat', delayMs: 60 },
  ]);

  const errProbe1 = UiSseIntakeChip.evaluateLifecycle({
    signal: 'sse_error',
    nowMs: 15_000,
    lastAuthProbeAt: 0,
  });
  assert.equal(errProbe1.probeHealth, true);
  assert.equal(errProbe1.nextAuthProbeAt, 15_000);

  const errProbeThrottled = UiSseIntakeChip.evaluateLifecycle({
    signal: 'sse_error',
    nowMs: 20_000,
    lastAuthProbeAt: 15_000,
  });
  assert.equal(errProbeThrottled.probeHealth, false);
  assert.equal(errProbeThrottled.nextAuthProbeAt, null);
});

test('UiSseFlushBatchChip: cold-table replacement control proof flips 3-task batch from compact patch to full slice snapshot', () => {
  const baseHot = {
    sseDeltaInFlight: false,
    refreshInFlight: false,
    refreshInFlightEpoch: -1,
    currentEpoch: 2,
    taskIdsCount: 3,
    needsWorkspaces: false,
    needsActiveSlice: false,
    needsActiveModule: false,
    fetchChatHistory: true,
    sessionVisible: true,
    hasAgentKey: true,
    isOverviewViewMode: false,
  };

  const defaultPlan = UiSseFlushBatchChip.evaluate(baseHot);
  assert.equal(defaultPlan.mode, 'compact_task_patch');
  assert.equal(defaultPlan.loadCompactTasks, true);
  assert.equal(defaultPlan.loadStateSnapshot, true);
  assert.equal(defaultPlan.loadVisibleChat, true);

  const overriddenPlan = UiSseFlushBatchChip.evaluate(baseHot, {
    flushConfig: Object.freeze({ ...UI_SSE_FLUSH_CONFIG_TABLE, compactPatchMaxTasks: 2 }),
  });
  assert.equal(overriddenPlan.mode, 'full_slice_snapshot');
  assert.equal(overriddenPlan.loadCompactTasks, false);
  assert.equal(overriddenPlan.loadStateSnapshot, true);

  const sameEpochDefer = UiSseFlushBatchChip.evaluate({
    ...baseHot,
    refreshInFlight: true,
    refreshInFlightEpoch: 2,
    currentEpoch: 2,
  });
  assert.equal(sameEpochDefer.mode, 'defer');
  assert.equal(sameEpochDefer.consumePending, false);

  const crossEpochProceed = UiSseFlushBatchChip.evaluate({
    ...baseHot,
    refreshInFlight: true,
    refreshInFlightEpoch: 1,
    currentEpoch: 2,
  });
  assert.equal(crossEpochProceed.mode, 'compact_task_patch');
  assert.equal(crossEpochProceed.consumePending, true);

  const ledger = createSyncCircuitLedger(1000);
  assert.equal(hasPendingSseDeltaWork(ledger), false);
  applySseIntakePlanToLedger(ledger, UiSseIntakeChip.evaluate({
    hidden: false,
    deltaAction: 'patch_task',
    kind: 'task.updated',
    taskId: 't-1',
  }));
  assert.equal(hasPendingSseDeltaWork(ledger), true);
  assert.deepEqual(Array.from(ledger.pending.taskIds), ['t-1']);
});

test('createRuntimeSyncController integration: >6 task burst coalesces to 1 snapshot, lazy panels avoid redundant fetches, and cross-epoch refreshAll preempts', async (t) => {
  const globals = ['document', 'window', 'EventSource', 'localStorage'].map((k) => [
    k,
    Object.getOwnPropertyDescriptor(globalThis, k),
  ]);
  const streams = [];
  const compactCalls = [];
  const snapshotCalls = [];
  const renderCalls = [];

  class MockStream extends EventTarget {
    closed = false;
    close() { this.closed = true; }
    emit(kind, data) {
      const ev = new Event('update');
      ev.data = JSON.stringify({ kind, data });
      this.dispatchEvent(ev);
    }
  }

  try {
    globalThis.document = {
      hidden: false,
      visibilityState: 'visible',
      getElementById: () => null,
      querySelector: () => null,
      querySelectorAll: () => [],
      addEventListener: () => {},
    };
    globalThis.window = {
      innerWidth: 1440,
      location: { search: '', pathname: '/', hash: '' },
      dispatchEvent: () => {},
      addEventListener: () => {},
    };
    globalThis.localStorage = { getItem: () => null, setItem: () => {} };
    globalThis.EventSource = MockStream;
    t.mock.timers.enable({ apis: ['setTimeout'] });

    const state = createInitialUiStoreState();
    state.viewMode = 'agent';
    state.projId = 'proj-alpha';
    state.agentKey = 'agent-alpha-main';
    state.activePanel = 'overview';

    let slowWorkspaceResolver = null;
    let workspaceCallIdx = 0;

    const controller = createRuntimeSyncController({
      state,
      buildDaemonUrl: (p) => `/mock-node-a${p}`,
      getDaemonToken: () => '',
      setDaemonToken: () => {},
      configureRemoteAuthModal: () => {},
      findCurrentSelection: () => ({
        ws: { id: 'ws-1', name: 'Alpha' },
        proj: { id: state.projId, name: 'Alpha', agents: [{ key: state.agentKey, role: 'auditor' }] },
        agent: { key: state.agentKey, role: 'auditor' },
      }),
      nodePool: { discoverNodes: async () => [], requestNode: async () => ({}) },
      els: {},
      apiClient: {
        openEventStream: () => {
          const s = new MockStream();
          streams.push(s);
          return s;
        },
        getTaskCompact: async (tid) => {
          compactCalls.push(tid);
          return {
            task: { taskId: tid, projectId: 'proj-alpha', title: tid, status: 'running' },
            tasksVersion: 10,
          };
        },
        getStateSnapshot: async (opts) => {
          snapshotCalls.push(opts);
          return {
            ok: true,
            unchanged: false,
            tasksVersion: 11,
            activeTasks: Array.from({ length: 7 }, (_, i) => ({
              taskId: `burst-${i + 1}`,
              projectId: 'proj-alpha',
              title: `Burst ${i + 1}`,
              status: 'running',
            })),
            activeIntakes: [],
            projection: { tasksVersion: 11 },
          };
        },
        getWorkspaces: () => {
          workspaceCallIdx += 1;
          if (workspaceCallIdx === 1) {
            return new Promise((resolve) => { slowWorkspaceResolver = resolve; });
          }
          return Promise.resolve({
            globalProjects: [],
            workspaces: [{ id: 'ws-1', projects: [{ id: 'proj-beta', name: 'Beta', agents: [{ key: 'agent-beta-main', role: 'auditor' }] }] }],
          });
        },
        getLiveness: async () => ({ ok: true, tasksVersion: 12 }),
        getChatHistory: async () => ({ ok: true, messages: [], tasks: [] }),
        getChatQueue: async () => ({ ok: true, items: [] }),
        getProviders: async () => ({ ok: true }),
        getRuntimeStatus: async () => ({ ok: true }),
        getZTermMachines: async () => ({ ok: true }),
        getClusterStatus: async () => ({ ok: true }),
        getMemoryPending: async () => ({ summaryOnly: true, globalTotal: 0, byProject: {} }),
      },
      appRenderer: {
        schedule: async (regions) => {
          renderCalls.push(Array.from(regions));
        },
      },
      syncProviderSelector: () => {},
      syncStartupGateModal: () => {},
      openVaultModal: () => {},
      openSettingsModal: () => {},
    });

    controller.syncEventStreamTarget();

    // 1. Lazy panel skip: bug.updated while activePanel === 'overview' does NOT trigger network or panel render
    streams[0].emit('bug.updated', { projectId: 'proj-alpha' });
    t.mock.timers.tick(500);
    await Promise.resolve();
    assert.equal(state.dirtyProjectCenterIds.has('proj-alpha'), true);
    assert.equal(compactCalls.length, 0);
    assert.equal(snapshotCalls.length, 0);
    assert.equal(renderCalls.length, 0);

    // 2. Burst of 7 task.updated events coalesces into 1 full_slice_snapshot (0 getTaskCompact calls!)
    for (let i = 1; i <= 7; i += 1) {
      streams[0].emit('task.updated', { taskId: `burst-${i}` });
    }
    t.mock.timers.tick(500);
    await new Promise((r) => setImmediate(r));
    assert.equal(compactCalls.length, 0, '>6 task burst must coalesce to snapshot instead of N getTaskCompact calls');
    assert.equal(snapshotCalls.length, 1);
    assert.equal(state.tasksVersion, 11);
    assert.equal(state.allTasks.length, 7);

    // 3. Cross-epoch preemption: epoch 0 refreshAll stalls on slow network, epoch 1 preempts and finishes first
    state.navEpoch = 0;
    const staleRefresh = controller.refreshAll({ includeBackgroundShards: false });
    state.navEpoch = 1;
    state.projId = 'proj-beta';
    state.agentKey = 'agent-beta-main';
    await controller.refreshAll({ includeBackgroundShards: false });
    assert.equal(state.projId, 'proj-beta');

    // Late resolution of epoch 0 is fenced and cannot clobber epoch 1 state
    slowWorkspaceResolver({
      globalProjects: [],
      workspaces: [{ id: 'ws-stale', projects: [{ id: 'proj-stale', name: 'Stale', agents: [] }] }],
    });
    await staleRefresh;
    assert.equal(state.projId, 'proj-beta');
    assert.equal(state.workspaces[0]?.id, 'ws-1');

    // 4. UiSseIntakeChip schedules liveJournal on task.started and task.reopened
    for (const kind of ['task.started', 'task.reopened']) {
      const intake = UiSseIntakeChip.evaluate({
        hidden: false,
        deltaAction: 'patch_task',
        kind,
        taskId: 't-live-1',
        activeAgentKey: 'agent-beta-main',
        activeProjectId: 'proj-beta',
      });
      assert.equal(intake.addJournalTaskId, 't-live-1');
      assert.ok(intake.schedules.some((s) => s.lane === 'liveJournal'), `${kind} must schedule liveJournal`);
    }

    // 5. Same-epoch refreshAll coalescing awaits the active refresh and runs a trailing pass
    let resolveAlphaSnap = null;
    let snapCallNum = 0;
    const prevGetStateSnapshot = controller;
    void prevGetStateSnapshot;
    const coalescedState = createInitialUiStoreState();
    coalescedState.viewMode = 'agent';
    coalescedState.projId = 'proj-alpha';
    coalescedState.agentKey = 'agent-alpha-exp';
    coalescedState.navEpoch = 2;
    const c2 = createRuntimeSyncController({
      state: coalescedState,
      buildDaemonUrl: (p) => `/mock-node-a${p}`,
      getDaemonToken: () => '',
      setDaemonToken: () => {},
      configureRemoteAuthModal: () => {},
      findCurrentSelection: () => ({
        ws: { id: 'ws-1', name: 'Alpha' },
        proj: { id: 'proj-alpha', name: 'Alpha', agents: [{ key: 'agent-alpha-exp', role: 'explicit' }] },
        agent: { key: 'agent-alpha-exp', role: 'explicit' },
      }),
      nodePool: { discoverNodes: async () => [], requestNode: async () => ({}) },
      els: {},
      apiClient: {
        openEventStream: () => new MockStream(),
        getWorkspaces: async () => ({ globalProjects: [], workspaces: [{ id: 'ws-1', projects: [{ id: 'proj-alpha', name: 'Alpha', agents: [{ key: 'agent-alpha-exp', role: 'explicit' }] }] }] }),
        getChatHistory: async () => ({ ok: true, messages: [], tasks: [] }),
        getChatQueue: async () => ({ ok: true, items: [] }),
        getLiveness: async () => ({ ok: true, tasksVersion: snapCallNum >= 2 ? 22 : 20 }),
        getStateSnapshot: () => {
          snapCallNum += 1;
          if (snapCallNum === 1) {
            return new Promise((resolve) => { resolveAlphaSnap = resolve; });
          }
          return Promise.resolve({
            ok: true,
            unchanged: false,
            tasksVersion: 22,
            activeTasks: [{ taskId: 't-post-send', projectId: 'proj-alpha', agentKey: 'agent-alpha-exp', title: '新任务', status: 'running', runtimeStatus: 'busy' }],
            activeIntakes: [],
            projection: { tasksVersion: 22 },
          });
        },
        getProviders: async () => ({ ok: true }),
        getRuntimeStatus: async () => ({ ok: true }),
        getZTermMachines: async () => ({ ok: true }),
        getClusterStatus: async () => ({ ok: true }),
        getMemoryPending: async () => ({ summaryOnly: true, globalTotal: 0, byProject: {} }),
      },
      appRenderer: { schedule: async () => {} },
      syncProviderSelector: () => {},
      syncStartupGateModal: () => {},
      openVaultModal: () => {},
      openSettingsModal: () => {},
    });

    const firstInFlight = c2.refreshAll({ includeBackgroundShards: false });
    const postSendRefresh = c2.refreshAll({ includeBackgroundShards: false });
    let postSendSettledEarly = false;
    void postSendRefresh.then(() => { postSendSettledEarly = true; });
    await Promise.resolve();
    assert.equal(postSendSettledEarly, false, 'same-epoch refreshAll after chat.send must wait for active refresh and re-sync');

    resolveAlphaSnap({
      ok: true,
      unchanged: false,
      tasksVersion: 20,
      activeTasks: [],
      activeIntakes: [],
      projection: { tasksVersion: 20 },
    });
    await Promise.all([firstInFlight, postSendRefresh]);
    assert.equal(snapCallNum, 2, 'coalesced post-send refresh must execute trailing snapshot fetch');
    assert.equal(coalescedState.tasks.some((x) => x.taskId === 't-post-send'), true);
  } finally {
    streams.forEach((s) => s.close());
    t.mock.timers.reset();
    for (const [k, desc] of globals) {
      if (desc) Object.defineProperty(globalThis, k, desc);
      else delete globalThis[k];
    }
  }
});
