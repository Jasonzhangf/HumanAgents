import assert from 'node:assert/strict';
import test from 'node:test';
import './hydrate-ui-schema.mjs';
import { createInitialUiStoreState, state } from '../../docs/ui/state/store.js';
import { createRuntimeSyncController } from '../../docs/ui/operators/runtime-sync.js';
import { computeStatusSnapshot } from '../../docs/ui/operators/status-selector.js';
import { renderProjectCard } from '../../docs/ui/views/sidebar-view.js';

test('V1 runtime-sync reconciles snapRes.activeTasks during compact task SSE patch so left sidebar shows all concurrent subagents', async (t) => {
  const globals = ['document', 'window', 'EventSource', 'localStorage'].map((k) => [
    k,
    Object.getOwnPropertyDescriptor(globalThis, k),
  ]);
  const streams = [];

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
    globalThis.localStorage = { getItem: () => '[]', setItem: () => {} };
    globalThis.EventSource = MockStream;
    t.mock.timers.enable({ apis: ['setTimeout'] });

    const testState = createInitialUiStoreState();
    testState.viewMode = 'agent';
    testState.projId = 'proj-rc';
    testState.agentKey = 'proj-rc:explicit';
    testState.activePanel = 'overview';
    testState.expandedProjIds = new Set(['proj-rc']);

    const lead = {
      taskId: 'lead-1',
      projectId: 'proj-rc',
      agentKey: 'proj-rc:implicit',
      currentOwner: 'proj-rc:implicit',
      title: '并发审计主任务',
      status: 'waiting',
      runtimeStatus: 'idle',
      updatedAt: '2026-12-23T03:00:00Z',
    };
    const workers = Array.from({ length: 7 }, (_, i) => ({
      taskId: `w-${i + 1}`,
      parentTaskId: 'lead-1',
      subagentRole: 'worker',
      projectId: 'proj-rc',
      agentKey: 'proj-rc:implicit',
      currentOwner: 'proj-rc:implicit',
      title: `W${i + 1}: 并发子审计`,
      status: 'running',
      runtimeStatus: 'busy',
      updatedAt: `2026-12-23T03:0${i + 1}:00Z`,
      liveStats: { currentTool: { tool: 'rg', intent: `扫描模块 ${i + 1}` } },
    }));
    const allActive = [lead, ...workers];
    const activeIds = allActive.map((x) => x.taskId);

    const proj = {
      id: 'proj-rc',
      name: 'routecodex',
      agents: [
        { key: 'proj-rc:explicit', role: 'explicit', name: '交互 Agent' },
        { key: 'proj-rc:implicit', role: 'implicit', name: '后台编排' },
      ],
    };
    const ws = { id: 'ws-rc', name: 'routecodex', projects: [proj] };
    testState.workspaces = [ws];

    const controller = createRuntimeSyncController({
      state: testState,
      buildDaemonUrl: (p) => p,
      getDaemonToken: () => '',
      setDaemonToken: () => {},
      configureRemoteAuthModal: () => {},
      findCurrentSelection: () => ({ ws, proj, agent: proj.agents[0] }),
      nodePool: { discoverNodes: async () => [], requestNode: async () => ({}) },
      els: {},
      appRenderer: { schedule: async () => {} },
      syncProviderSelector: () => {},
      renderComposerContextIndicator: () => {},
      apiClient: {
        openEventStream: () => {
          const s = new MockStream();
          streams.push(s);
          return s;
        },
        getTaskCompact: async (tid) => ({
          task: tid === 'lead-1' ? lead : null,
          tasksVersion: 20,
        }),
        getStateSnapshot: async () => ({
          ok: true,
          unchanged: false,
          tasksVersion: 21,
          projection: {
            tasksVersion: 21,
            global: { liveCount: 7, activeProjectCount: 1, waitingCount: 0 },
            projects: {
              'proj-rc': { isBusy: true, liveCount: 7, waitingCount: 0, reasoningTasks: [] },
            },
            agents: {
              'proj-rc:implicit': {
                runtimeStatus: 'busy',
                liveCount: 7,
                reasoningCount: 7,
                waitingCount: 0,
                activeTaskIds: activeIds,
              },
            },
          },
          activeTasks: allActive,
          activeIntakes: [],
        }),
        getChatHistory: async () => ({ ok: true, messages: [], tasks: [] }),
        getChatQueue: async () => ({ ok: true, items: [] }),
      },
    });

    controller.syncEventStreamTarget();
    assert.equal(streams.length, 1);
    // Only lead-1 arrives in SSE burst (triggers plan.loadCompactTasks branch, <= 6 tasks).
    streams[0].emit('task.updated', { taskId: 'lead-1', projectId: 'proj-rc' });
    t.mock.timers.tick(500);
    for (let i = 0; i < 6; i += 1) {
      await new Promise((r) => setImmediate(r));
    }

    const idsInStore = new Set((testState.allTasks || []).map((x) => x.taskId));
    assert.ok(idsInStore.has('lead-1'), 'state.allTasks must contain lead-1');
    for (const w of workers) {
      assert.ok(idsInStore.has(w.taskId), `state.allTasks must contain concurrent worker ${w.taskId} from snapRes.activeTasks`);
    }

    const snap = computeStatusSnapshot(testState.allTasks, testState.globalProjects, testState.workspaces, testState.authoritativeProjection);
    const prevExpanded = state.expandedProjIds;
    state.expandedProjIds = new Set(['proj-rc']);
    let html = '';
    try {
      html = renderProjectCard('workspace', proj, snap, ws);
    } finally {
      state.expandedProjIds = prevExpanded;
    }
    assert.ok(html.includes('data-jump-implicit-runtime="lead-1"'), 'sidebar must show lead-1');
    for (const w of workers) {
      assert.ok(html.includes(`data-jump-implicit-runtime="${w.taskId}"`), `sidebar must show ${w.taskId}`);
    }
  } finally {
    for (const s of streams) s.close();
    t.mock.timers.reset();
    for (const [k, desc] of globals) {
      if (desc) Object.defineProperty(globalThis, k, desc);
      else delete globalThis[k];
    }
  }
});

test('V1 sidebar-view deduplicates implicit reviewer subagents and renders live tool/step brief', () => {
  const prevLs = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  const prevExpanded = state.expandedProjIds;
  try {
    globalThis.localStorage = { getItem: () => '[]', setItem: () => {} };
    state.expandedProjIds = new Set(['proj-rc']);
    const lead = {
      taskId: 'lead-1',
      projectId: 'proj-rc',
      agentKey: 'proj-rc:implicit',
      title: '并发审计主任务',
      status: 'waiting',
      runtimeStatus: 'idle',
      directive: '初始指令文本',
      updatedAt: '2026-12-23T03:00:00Z',
    };
    const workers = Array.from({ length: 7 }, (_, i) => ({
      taskId: `w-${i + 1}`,
      parentTaskId: 'lead-1',
      subagentRole: 'worker',
      projectId: 'proj-rc',
      agentKey: 'proj-rc:implicit',
      title: `W${i + 1}: 并发子审计`,
      status: 'running',
      runtimeStatus: 'busy',
      directive: '旧指令占位',
      liveStats: {
        currentTool: { tool: 'rg', intent: `检索符号-${i + 1}` },
      },
      updatedAt: `2026-12-23T03:0${i + 1}:00Z`,
    }));
    const reviewer = {
      taskId: 'rev-1',
      parentTaskId: 'lead-1',
      subagentRole: 'reviewer',
      projectId: 'proj-rc',
      agentKey: 'proj-rc:implicit',
      title: '独立复核报告',
      status: 'running',
      runtimeStatus: 'busy',
      liveStats: {
        lastStepLabel: '核验源码证据行号',
      },
      updatedAt: '2026-12-23T03:08:00Z',
    };
    const allTasks = [lead, ...workers, reviewer];
    const proj = {
      id: 'proj-rc',
      name: 'routecodex',
      agents: [
        { key: 'proj-rc:explicit', role: 'explicit', name: '交互 Agent' },
        { key: 'proj-rc:implicit', role: 'implicit', name: '后台编排' },
      ],
    };
    const ws = { id: 'ws-rc', name: 'routecodex', projects: [proj] };
    const snap = computeStatusSnapshot(allTasks, [], [ws], {
      tasksVersion: 30,
      global: { liveCount: 8, activeProjectCount: 1, waitingCount: 0 },
      projects: {
        'proj-rc': { isBusy: true, liveCount: 8, waitingCount: 0, reasoningTasks: [] },
      },
      agents: {
        'proj-rc:implicit': {
          runtimeStatus: 'busy',
          liveCount: 8,
          reasoningCount: 8,
          waitingCount: 0,
          activeTaskIds: allTasks.map((x) => x.taskId),
        },
      },
    });

    const html = renderProjectCard('workspace', proj, snap, ws);
    assert.equal(
      (html.match(/data-jump-implicit-runtime="rev-1"/g) || []).length,
      1,
      'implicit reviewer subagent must render EXACTLY ONCE (no duplicate peer group)',
    );
    assert.ok(!html.includes('独立 Reviewer'), 'must NOT emit duplicate 独立 Reviewer peer group');
    assert.equal((html.match(/is-subagent/g) || []).length, 8, 'all 8 subagents must be indented under lead-1');
    assert.ok(html.includes('rg · 检索符号-1'), 'sidebar brief must prefer live currentTool over static directive');
    assert.ok(html.includes('核验源码证据行号'), 'sidebar brief must show liveStats.lastStepLabel');
  } finally {
    state.expandedProjIds = prevExpanded;
    if (prevLs) Object.defineProperty(globalThis, 'localStorage', prevLs);
    else delete globalThis.localStorage;
  }
});
