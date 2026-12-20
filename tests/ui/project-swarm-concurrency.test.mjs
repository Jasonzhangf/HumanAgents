import assert from 'node:assert/strict';
import test from 'node:test';

function setupBrowserGlobals() {
  globalThis.window = {
    localStorage: { getItem: () => null, setItem: () => {} },
    addEventListener: () => {},
    dispatchEvent: () => {},
    __HA_RENDERED_VIEWS: {},
  };
  globalThis.document = {
    getElementById: () => null,
    addEventListener: () => {},
    activeElement: null,
    querySelector: () => null,
  };
}

function makeFakeOverviewContainer() {
  const listeners = new Map();
  let innerHtml = '';
  const els = [];
  const makeBtn = (attrs) => {
    const btn = {
      disabled: false,
      textContent: '',
      getAttribute: (k) => attrs[k] ?? null,
      addEventListener: (ev, fn) => {
        if (!listeners.has(ev)) listeners.set(ev, []);
        listeners.get(ev).push({ btn, fn });
      },
    };
    els.push(btn);
    return btn;
  };
  const hintEl = { textContent: '' };
  const el = {
    dataset: {},
    scrollTop: 0,
    scrollLeft: 0,
    get innerHTML() {
      return innerHtml;
    },
    set innerHTML(val) {
      innerHtml = String(val);
      listeners.clear();
      els.length = 0;
    },
    querySelector: (sel) => {
      if (sel === '[data-pc-swarm-toggle]') {
        if (!innerHtml.includes('data-pc-swarm-toggle="1"')) return null;
        return makeBtn({ 'data-pc-swarm-toggle': '1' });
      }
      if (sel === '[data-pc-swarm-berserk]') {
        if (!innerHtml.includes('data-pc-swarm-berserk="1"')) return null;
        return makeBtn({ 'data-pc-swarm-berserk': '1' });
      }
      if (sel === '[data-pc-swarm-hint]') {
        return hintEl;
      }
      return null;
    },
    querySelectorAll: (sel) => {
      if (sel === '[data-pc-swarm-preset]') {
        return [...innerHtml.matchAll(/data-pc-swarm-preset="(\d+)"/g)]
          .map((m) => makeBtn({ 'data-pc-swarm-preset': m[1] }));
      }
      if (sel === '[data-pc-swarm-step]') {
        return [...innerHtml.matchAll(/data-pc-swarm-step="(-?\d+)"/g)]
          .map((m) => makeBtn({ 'data-pc-swarm-step': m[1] }));
      }
      if (sel.includes('data-pc-swarm-toggle')) {
        return els;
      }
      return [];
    },
    _hintEl: hintEl,
    _triggerClick: async (attrKey, attrVal) => {
      const entry = (listeners.get('click') || []).find((x) => x.btn.getAttribute(attrKey) === attrVal);
      if (!entry) throw new Error(`button not bound for ${attrKey}=${attrVal}`);
      await entry.fn({ currentTarget: entry.btn });
    },
  };
  return el;
}

test('buildSwarmConcurrencyUpdate maps toggle, preset, and step cleanly', async () => {
  setupBrowserGlobals();
  const {
    SWARM_CONCURRENCY_PRESET_TABLE,
    buildSwarmConcurrencyUpdate,
    resolveProjectSwarmConcurrency,
  } = await import('../../docs/ui/views/project-overview.js');

  assert.equal(SWARM_CONCURRENCY_PRESET_TABLE[0].value, 2);
  assert.deepEqual(
    buildSwarmConcurrencyUpdate({ highConcurrency: true, maxConcurrency: 8, globalMaxConcurrency: 16 }, { type: 'toggle' }),
    { highConcurrency: false, maxConcurrency: 2, berserkMode: false },
  );
  assert.deepEqual(
    buildSwarmConcurrencyUpdate({ highConcurrency: false, maxConcurrency: 2, globalMaxConcurrency: 16 }, { type: 'toggle' }),
    { highConcurrency: true, maxConcurrency: 4, berserkMode: false },
  );
  assert.deepEqual(
    buildSwarmConcurrencyUpdate({ highConcurrency: true, maxConcurrency: 4, globalMaxConcurrency: 6 }, { type: 'set', value: 12 }),
    { highConcurrency: true, maxConcurrency: 6, berserkMode: false },
  );
  assert.deepEqual(
    buildSwarmConcurrencyUpdate({ highConcurrency: true, maxConcurrency: 3, berserkMode: true, globalMaxConcurrency: 8 }, { type: 'step', delta: -1 }),
    { highConcurrency: false, maxConcurrency: 2, berserkMode: false },
  );
  assert.deepEqual(
    buildSwarmConcurrencyUpdate({ highConcurrency: false, maxConcurrency: 2, berserkMode: false, globalMaxConcurrency: 16 }, { type: 'toggleBerserk' }),
    { highConcurrency: true, maxConcurrency: 4, berserkMode: true },
  );
  assert.deepEqual(
    buildSwarmConcurrencyUpdate({ highConcurrency: true, maxConcurrency: 6, berserkMode: true, globalMaxConcurrency: 16 }, { type: 'toggleBerserk' }),
    { highConcurrency: true, maxConcurrency: 6, berserkMode: false },
  );
  assert.deepEqual(
    buildSwarmConcurrencyUpdate({ highConcurrency: true, maxConcurrency: 6, berserkMode: true, globalMaxConcurrency: 16 }, { type: 'set', value: 8 }),
    { highConcurrency: true, maxConcurrency: 8, berserkMode: true },
  );

  const resolvedSerial = resolveProjectSwarmConcurrency({ swarmConcurrency: { highConcurrency: true, maxConcurrency: 2, berserkMode: true, globalMaxConcurrency: 8 } }, null);
  assert.equal(resolvedSerial.mode, 'serial');
  assert.equal(resolvedSerial.maxParallelFanout, 1);
  assert.equal(resolvedSerial.berserkMode, false);
});

test('renderProjectCenterOverview renders Swarm concurrency quick bar and handles toggle/preset clicks', async () => {
  setupBrowserGlobals();
  const { apiClient } = await import('../../docs/ui/api/client.js');
  const { state } = await import('../../docs/ui/state/store.js');
  const { renderProjectCenterOverview } = await import('../../docs/ui/views/project-overview.js');

  const updates = [];
  const origUpdateProject = apiClient.updateProject;
  apiClient.updateProject = async (projId, payload) => {
    updates.push({ projId, payload });
    return {
      ok: true,
      project: { id: projId, ...payload },
      swarmConcurrency: {
        highConcurrency: payload.highConcurrency,
        maxConcurrency: payload.maxConcurrency,
        berserkMode: Boolean(payload.berserkMode) && Boolean(payload.highConcurrency) && payload.maxConcurrency >= 3,
        globalMaxConcurrency: 16,
        mode: payload.highConcurrency ? 'parallel' : 'serial',
        maxParallelFanout: payload.highConcurrency ? Math.max(1, payload.maxConcurrency - 1) : 1,
      },
    };
  };

  try {
    state.workspaces = [{ id: 'ws-1', projects: [{ id: 'proj-alpha', highConcurrency: true, maxConcurrency: 8 }] }];
    state.globalProjects = [];
    const containerEl = makeFakeOverviewContainer();
    let refreshed = 0;
    renderProjectCenterOverview(containerEl, {
      center: {
        projectId: 'proj-alpha',
        projectName: 'Alpha',
        swarmConcurrency: {
          highConcurrency: true,
          maxConcurrency: 8,
          globalMaxConcurrency: 16,
          mode: 'parallel',
          maxParallelFanout: 7,
        },
        overview: {
          goal: { title: 'Alpha Goal' },
          kpis: {},
          executingNow: [],
          workGoals: [],
          needsAttention: [],
          recentDeliverables: [],
          patrols: [],
        },
      },
      proj: state.workspaces[0].projects[0],
      loading: false,
      error: '',
    }, { refreshCenter: () => { refreshed += 1; } });

    assert.match(containerEl.innerHTML, /data-pc-section="swarm-concurrency"/);
    assert.match(containerEl.innerHTML, /Swarm 并发：开/);
    assert.match(containerEl.innerHTML, /狂暴模式：关/);
    assert.match(containerEl.innerHTML, /最多 7 路并行 Worker/);

    await containerEl._triggerClick('data-pc-swarm-berserk', '1');
    await new Promise((r) => setTimeout(r, 10));

    assert.deepEqual(updates, [{ projId: 'proj-alpha', payload: { highConcurrency: true, maxConcurrency: 8, berserkMode: true } }]);
    assert.equal(state.workspaces[0].projects[0].berserkMode, true);
    assert.match(containerEl.innerHTML, /狂暴模式：开/);

    await containerEl._triggerClick('data-pc-swarm-toggle', '1');
    await new Promise((r) => setTimeout(r, 10));

    assert.deepEqual(updates[1], { projId: 'proj-alpha', payload: { highConcurrency: false, maxConcurrency: 2, berserkMode: false } });
    assert.equal(state.workspaces[0].projects[0].highConcurrency, false);
    assert.equal(state.workspaces[0].projects[0].maxConcurrency, 2);
    assert.equal(state.workspaces[0].projects[0].berserkMode, false);
    assert.match(containerEl.innerHTML, /Swarm 并发：关（仅交互\+隐式）/);
    assert.match(containerEl.innerHTML, /禁止多路 Worker 扇出/);
    assert.ok(refreshed >= 2);
  } finally {
    apiClient.updateProject = origUpdateProject;
  }
});

test('sidebar-view renderProjectCard displays serial vs parallel Swarm concurrency pill', async () => {
  setupBrowserGlobals();
  const { renderProjectCard } = await import('../../docs/ui/views/sidebar-view.js');
  const { computeStatusSnapshot } = await import('../../docs/ui/operators/status-selector.js');
  const { state } = await import('../../docs/ui/state/store.js');
  state.expandedProjIds = new Set();
  state.collapsedProjIds = new Set();
  state.pinnedWorkspaceIds = new Set();
  state.workspaces = [
    {
      id: 'ws-serial',
      name: 'SerialRepo',
      machineId: 'local',
      projects: [{ id: 'proj-serial', name: 'SerialRepo', highConcurrency: false, maxConcurrency: 2, berserkMode: false, agents: [] }],
    },
    {
      id: 'ws-fast',
      name: 'FastRepo',
      machineId: 'local',
      projects: [{ id: 'proj-fast', name: 'FastRepo', highConcurrency: true, maxConcurrency: 6, berserkMode: false, agents: [] }],
    },
    {
      id: 'ws-berserk',
      name: 'BerserkRepo',
      machineId: 'local',
      projects: [{ id: 'proj-berserk', name: 'BerserkRepo', highConcurrency: true, maxConcurrency: 8, berserkMode: true, agents: [] }],
    },
  ];
  state.globalProjects = [];
  const statusSnap = computeStatusSnapshot([], [], state.workspaces, null);
  const serialHtml = renderProjectCard(
    'workspace',
    state.workspaces[0].projects[0],
    statusSnap,
    state.workspaces[0],
  );
  assert.match(serialHtml, /proj-concurrency-pill is-serial is-compact/);
  assert.match(serialHtml, /限2/);

  const parallelCollapsedHtml = renderProjectCard(
    'workspace',
    state.workspaces[1].projects[0],
    statusSnap,
    state.workspaces[1],
  );
  assert.doesNotMatch(parallelCollapsedHtml, /Swarm 6/);
  assert.doesNotMatch(parallelCollapsedHtml, /proj-concurrency-pill is-serial/);

  state.expandedProjIds.add('proj-fast');
  const parallelExpandedHtml = renderProjectCard(
    'workspace',
    state.workspaces[1].projects[0],
    statusSnap,
    state.workspaces[1],
  );
  assert.match(parallelExpandedHtml, /ws-meta-inline/);
  assert.match(parallelExpandedHtml, /Swarm 6/);

  const berserkCollapsedHtml = renderProjectCard(
    'workspace',
    state.workspaces[2].projects[0],
    statusSnap,
    state.workspaces[2],
  );
  assert.match(berserkCollapsedHtml, /proj-concurrency-pill is-berserk is-compact/);
  assert.match(berserkCollapsedHtml, /狂暴8/);

  state.expandedProjIds.add('proj-berserk');
  const berserkExpandedHtml = renderProjectCard(
    'workspace',
    state.workspaces[2].projects[0],
    statusSnap,
    state.workspaces[2],
  );
  assert.match(berserkExpandedHtml, /proj-concurrency-pill is-berserk/);
  assert.match(berserkExpandedHtml, /狂暴 8/);
});

test('sidebar-view renderProjectCard keeps self-paused implicit agent visible and omits bare pause misclick button when active', async () => {
  setupBrowserGlobals();
  const { renderProjectCard } = await import('../../docs/ui/views/sidebar-view.js');
  const { computeStatusSnapshot } = await import('../../docs/ui/operators/status-selector.js');
  const { state } = await import('../../docs/ui/state/store.js');
  state.activeNodeId = null;
  state.expandedProjIds = new Set(['proj-imp']);
  state.collapsedProjIds = new Set();
  state.pinnedWorkspaceIds = new Set();
  state.workspaces = [
    {
      id: 'ws-imp',
      name: 'ImpRepo',
      machineId: 'local',
      projects: [{
        id: 'proj-imp',
        name: 'ImpRepo',
        highConcurrency: true,
        maxConcurrency: 8,
        agents: [
          { key: 'proj-imp:explicit', name: '交互 Agent', role: 'explicit' },
          { key: 'proj-imp:implicit', name: '隐式 Agent', role: 'implicit' },
        ],
      }],
    },
  ];
  state.globalProjects = [];

  // Case 1: Idle self-paused implicit agent MUST remain visible with 已暂停 + ▶ resume button
  state.liveness = {
    pauseState: {
      pausedProjects: {},
      pausedAgents: { 'proj-imp:implicit': [] },
    },
  };
  const idleSnap = computeStatusSnapshot([], [], state.workspaces, null);
  const pausedIdleHtml = renderProjectCard(
    'workspace',
    state.workspaces[0].projects[0],
    idleSnap,
    state.workspaces[0],
  );
  assert.match(pausedIdleHtml, /隐式 Agent/);
  assert.match(pausedIdleHtml, /已暂停/);
  assert.match(pausedIdleHtml, /data-toggle-agent-pause="proj-imp:implicit" data-next-paused="0"/);

  // Case 2: Active unpaused implicit agent renders ■ 停 without a bare ⏸ misclick button
  state.liveness = { pauseState: { pausedProjects: {}, pausedAgents: {} } };
  const activeTasks = [{
    taskId: 'task-imp-run-1',
    title: '后台制作任务',
    projectId: 'proj-imp',
    agentKey: 'proj-imp:implicit',
    currentOwner: 'proj-imp:implicit',
    status: 'running',
    stage: 'executing',
  }];
  const busySnap = computeStatusSnapshot(activeTasks, [], state.workspaces, {
    global: { liveCount: 1, activeProjectCount: 1, waitingCount: 0 },
    projects: { 'proj-imp': { liveCount: 1, waitingCount: 0 } },
    agents: {
      'proj-imp:implicit': {
        liveCount: 1,
        reasoningCount: 1,
        runtimeStatus: 'busy',
        waitingCount: 0,
        activeTaskIds: ['task-imp-run-1'],
      },
    },
  });
  const activeHtml = renderProjectCard(
    'workspace',
    state.workspaces[0].projects[0],
    busySnap,
    state.workspaces[0],
  );
  assert.match(activeHtml, /隐式 Agent/);
  assert.match(activeHtml, /data-stop-agent="proj-imp:implicit"/);
  // Zero per-Agent pause buttons on ANY agent (explicit, implicit, CEO)
  assert.doesNotMatch(activeHtml, /data-toggle-agent-pause="[^"]+" data-next-paused="1"/);

  // Case 3: Project-level & Global/CEO pause buttons sit outside `.proj-icon-actions` with long-press marker
  const iconActionsChunk = activeHtml.match(/<span class="proj-icon-actions">[\s\S]*?<\/span>/)?.[0] || '';
  assert.doesNotMatch(iconActionsChunk, /data-toggle-project-pause/, 'project pause button must NOT live inside hover-only .proj-icon-actions');
  assert.match(activeHtml, /<button[^>]*data-toggle-project-pause="proj-imp"[^>]*data-next-paused="1"[^>]*data-long-press-pause="1"/);

  const globalProj = {
    id: 'global',
    name: '全局控制台',
    agents: [{ key: 'global:ceo', name: 'CEO', role: 'ceo' }],
  };
  state.expandedProjIds = new Set(['global']);
  const globalHtml = renderProjectCard('global', globalProj, idleSnap, null);
  assert.doesNotMatch(globalHtml, /data-toggle-agent-pause="[^"]+" data-next-paused="1"/);
  assert.match(globalHtml, /data-toggle-project-pause="global"[^>]*data-next-paused="1"[^>]*data-long-press-pause="1"/);
  const globalIconChunk = globalHtml.match(/<span class="proj-icon-actions">[\s\S]*?<\/span>/)?.[0] || '';
  assert.equal(globalIconChunk, '', 'global project row should not wrap pause inside .proj-icon-actions');

  // Case 4: Paused project renders single-click ▶ resume button without long-press guard
  state.liveness = { pauseState: { pausedProjects: { 'proj-imp': [] }, pausedAgents: {} } };
  const pausedProjHtml = renderProjectCard(
    'workspace',
    state.workspaces[0].projects[0],
    idleSnap,
    state.workspaces[0],
  );
  assert.match(pausedProjHtml, /data-toggle-project-pause="proj-imp" data-next-paused="0"/);
  assert.doesNotMatch(pausedProjHtml, /data-toggle-project-pause="proj-imp" data-next-paused="0"[^>]*data-long-press-pause/);
});

test('requiresLongPressPause and bindLongPressPauseGuard block short taps and scroll drags while firing after hold', async (t) => {
  setupBrowserGlobals();
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const {
    requiresLongPressPause,
    bindLongPressPauseGuard,
    LONG_PRESS_PAUSE_POLICY,
  } = await import('../../docs/ui/operators/dom-action-table.js');

  assert.equal(LONG_PRESS_PAUSE_POLICY.holdMs, 700);

  const makeFakeRoot = () => {
    const handlers = new Map();
    return {
      addEventListener: (ev, fn) => handlers.set(ev, fn),
      removeEventListener: (ev) => handlers.delete(ev),
      emit: (ev, eventObj) => handlers.get(ev)?.(eventObj),
    };
  };
  const makeFakeBtn = (attrs) => {
    const classes = new Set();
    const map = { ...attrs };
    return {
      disabled: false,
      dataset: {},
      classList: {
        add: (c) => classes.add(c),
        remove: (c) => classes.delete(c),
        contains: (c) => classes.has(c),
      },
      hasAttribute: (k) => Object.prototype.hasOwnProperty.call(map, k),
      getAttribute: (k) => map[k] ?? null,
      setAttribute: (k, v) => { map[k] = String(v); },
      closest: (sel) => (sel === 'button' ? map._self : null),
      contains: (other) => other === map._self,
    };
  };

  const pauseBtn = makeFakeBtn({
    'data-toggle-project-pause': 'proj-1',
    'data-next-paused': '1',
    'data-long-press-pause': '1',
    'data-long-press-ms': '700',
  });
  pauseBtn._self = pauseBtn;
  const setSelf = (b) => { b.closest = (sel) => (sel === 'button' ? b : null); b.contains = (o) => o === b; };
  setSelf(pauseBtn);

  const resumeBtn = makeFakeBtn({
    'data-toggle-project-pause': 'proj-1',
    'data-next-paused': '0',
  });
  setSelf(resumeBtn);

  const brakeBtn = makeFakeBtn({
    'data-emergency-stop-all': '1',
    'data-long-press-pause': '1',
  });
  setSelf(brakeBtn);

  assert.equal(requiresLongPressPause(pauseBtn), true);
  assert.equal(requiresLongPressPause(brakeBtn), true);
  assert.equal(requiresLongPressPause(resumeBtn), false);

  const root = makeFakeRoot();
  let triggerCount = 0;
  const guard = bindLongPressPauseGuard(root, {
    onTrigger: () => { triggerCount += 1; },
  });

  // 1. Short tap (300ms < 700ms) -> cancelled, flashes hint, zero triggers
  root.emit('pointerdown', { target: pauseBtn, pointerType: 'touch', pointerId: 1, clientX: 100, clientY: 100, stopPropagation: () => {} });
  assert.equal(pauseBtn.classList.contains('is-holding'), true);
  t.mock.timers.tick(300);
  root.emit('pointerup', { target: pauseBtn, pointerType: 'touch', pointerId: 1, type: 'pointerup' });
  t.mock.timers.tick(500);
  assert.equal(triggerCount, 0);
  assert.equal(pauseBtn.classList.contains('is-holding'), false);
  assert.equal(pauseBtn.classList.contains('is-hold-hint'), true);

  // 2. Scroll / move > 10px -> cancelled silently, zero triggers
  root.emit('pointerdown', { target: pauseBtn, pointerType: 'touch', pointerId: 2, clientX: 100, clientY: 100, stopPropagation: () => {} });
  t.mock.timers.tick(200);
  root.emit('pointermove', { target: pauseBtn, pointerId: 2, clientX: 100, clientY: 120 });
  t.mock.timers.tick(600);
  assert.equal(triggerCount, 0);
  assert.equal(pauseBtn.classList.contains('is-holding'), false);

  // 3. Full 700ms hold -> triggers once and marks dataset.longPressFired
  root.emit('pointerdown', { target: pauseBtn, pointerType: 'touch', pointerId: 3, clientX: 100, clientY: 100, stopPropagation: () => {} });
  t.mock.timers.tick(700);
  assert.equal(triggerCount, 1);
  assert.equal(pauseBtn.dataset.longPressFired, '1');
  assert.equal(pauseBtn.classList.contains('is-holding'), false);

  guard.dispose();
});
