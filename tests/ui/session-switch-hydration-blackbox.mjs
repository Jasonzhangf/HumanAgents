import test from 'node:test';
import assert from 'node:assert/strict';

import './hydrate-ui-schema.mjs';
import { createRuntimeSyncController } from '../../docs/ui/operators/runtime-sync.js';
import { applyUiNavTransition } from '../../docs/ui/operators/ui-route-table.js';
import { createInitialUiStoreState, state as sharedState } from '../../docs/ui/state/store.js';
import { registerRuntimeControls } from '../../docs/ui/events/session/task-action-events.js';
import { syncProjectCenterTabBar } from '../../docs/ui/views/session/task-header.js';

function createMockElement(tag = 'div', attrs = {}) {
  const listeners = new Map();
  const classes = new Set();
  const attrMap = new Map(Object.entries(attrs).map(([k, v]) => [k, String(v)]));
  const dataset = {};
  for (const [k, v] of attrMap.entries()) {
    if (k.startsWith('data-')) {
      const camel = k.slice(5).replace(/-([a-z])/g, (_, c) => c.toUpperCase());
      dataset[camel] = v;
    }
  }
  return {
    tagName: tag.toUpperCase(),
    dataset,
    textContent: '',
    innerHTML: '',
    title: '',
    disabled: false,
    clientWidth: 0,
    classList: {
      add: (...cs) => cs.forEach((c) => classes.add(c)),
      remove: (...cs) => cs.forEach((c) => classes.delete(c)),
      toggle: (c, force) => {
        const next = force === undefined ? !classes.has(c) : Boolean(force);
        if (next) classes.add(c);
        else classes.delete(c);
        return next;
      },
      contains: (c) => classes.has(c),
    },
    getAttribute: (k) => (attrMap.has(k) ? attrMap.get(k) : null),
    setAttribute: (k, v) => attrMap.set(k, String(v)),
    hasAttribute: (k) => attrMap.has(k),
    addEventListener: (type, fn) => {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    click: () => {
      for (const fn of listeners.get('click') || []) fn({ target: null, stopPropagation() {}, preventDefault() {} });
    },
    querySelectorAll: () => [],
    querySelector: () => null,
    getBoundingClientRect: () => ({ width: 80, height: 28 }),
  };
}

function createStorage() {
  const map = new Map();
  return {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => map.set(k, String(v)),
    removeItem: (k) => map.delete(k),
    dump: () => Object.fromEntries(map.entries()),
  };
}

function withMockBrowser(fn) {
  return async (t) => {
    const savedGlobals = ['document', 'window', 'localStorage', 'EventSource'].map((k) => [
      k,
      Object.getOwnPropertyDescriptor(globalThis, k),
    ]);
    const storage = createStorage();
    const elementsById = new Map();
    const toolTabs = [
      createMockElement('button', { 'data-panel': 'session', role: 'tab', 'aria-pressed': 'true' }),
      createMockElement('button', { 'data-panel': 'overview', role: 'tab', 'aria-selected': 'false' }),
      createMockElement('button', { 'data-panel': 'board', role: 'tab', 'aria-selected': 'false' }),
    ];
    const mockDocument = {
      hidden: false,
      visibilityState: 'visible',
      getElementById: (id) => elementsById.get(id) || null,
      querySelector: () => null,
      querySelectorAll: (sel) => {
        if (sel === '.tool-tab[data-panel]' || sel === '.tool-tab') return toolTabs;
        return [];
      },
      addEventListener: () => {},
    };
    const mockWindow = {
      innerWidth: 1280,
      innerHeight: 800,
      location: { search: '', pathname: '/', hash: '' },
      dispatchEvent: () => {},
      addEventListener: () => {},
      history: { replaceState: () => {} },
    };
    class MockStream extends EventTarget {
      close() {}
    }

    globalThis.document = mockDocument;
    globalThis.window = mockWindow;
    globalThis.localStorage = storage;
    globalThis.EventSource = MockStream;
    try {
      await fn({ t, storage, elementsById, toolTabs, mockDocument, mockWindow });
    } finally {
      for (const [k, desc] of savedGlobals) {
        if (desc) Object.defineProperty(globalThis, k, desc);
        else delete globalThis[k];
      }
    }
  };
}

const SAMPLE_WORKSPACES = {
  globalProjects: [
    {
      id: 'global',
      name: '全局总控处理中心',
      agents: [
        { key: 'global:ceo', role: 'ceo', name: 'CEO' },
        { key: 'global:tech_master', role: 'tech_master', name: '技术大师 TechMaster' },
      ],
    },
  ],
  workspaces: [
    {
      id: 'ws-nn',
      name: 'NNAnything',
      projects: [
        {
          id: 'proj-cb4a27fd',
          name: 'NNAnything',
          agents: [
            { key: 'proj-cb4a27fd:explicit', role: 'explicit', name: '交互 Agent' },
            { key: 'proj-cb4a27fd:tech_master', role: 'tech_master', name: '技术大师 TechMaster' },
          ],
        },
      ],
    },
    {
      id: 'ws-fi',
      name: 'FIClash',
      projects: [
        {
          id: 'proj-48522357',
          name: 'FIClash',
          agents: [
            { key: 'proj-48522357:explicit', role: 'explicit', name: '交互 Agent' },
            { key: 'proj-48522357:tech_master', role: 'tech_master', name: '技术大师 TechMaster' },
          ],
        },
      ],
    },
  ],
};

function makeSelectionFinder(state) {
  return () => {
    const all = [
      ...(state.globalProjects || []).map((p) => ({ scopeType: 'global', ws: null, p })),
      ...(state.workspaces || []).flatMap((w) => (w.projects || []).map((p) => ({ scopeType: 'workspace', ws: w, p }))),
    ];
    const entry = all.find((x) => x.p.id === state.projId) || all[0];
    if (!entry) return { scopeType: 'global', ws: null, proj: null, agent: null };
    const agent = (entry.p.agents || []).find((a) => a.key === state.agentKey) || entry.p.agents?.[0] || null;
    return { scopeType: entry.scopeType, ws: entry.ws, proj: entry.p, agent };
  };
}

test('Scenario 1: reload from TechMaster Session restores Session (activePanel=null), expands project, and hydrates chat', withMockBrowser(async ({ storage }) => {
  for (const saved of [
    { projId: 'proj-cb4a27fd', agentKey: 'proj-cb4a27fd:tech_master', scopeType: 'workspace', activePanel: null },
    { projId: 'proj-cb4a27fd', agentKey: 'proj-cb4a27fd:tech_master', scopeType: 'workspace' }, // legacy without activePanel
  ]) {
    storage.setItem('ha_last_selection_v1', JSON.stringify(saved));
    const state = createInitialUiStoreState();
    const chatCalls = [];
    const controller = createRuntimeSyncController({
      state,
      buildDaemonUrl: (p) => p,
      getDaemonToken: () => '',
      setDaemonToken: () => {},
      configureRemoteAuthModal: () => {},
      findCurrentSelection: makeSelectionFinder(state),
      nodePool: { discoverNodes: async () => [], requestNode: async () => ({}) },
      els: {},
      appRenderer: { schedule: async () => {} },
      syncProviderSelector: () => {},
      renderComposerContextIndicator: () => {},
      refreshLiveJournal: async () => {},
      syncStartupGateModal: () => {},
      openVaultModal: async () => {},
      openSettingsModal: async () => {},
      apiClient: {
        getWorkspaces: async () => SAMPLE_WORKSPACES,
        getLiveness: async () => ({ ok: true, mode: 'turbo', tasksVersion: 1 }),
        getStateSnapshot: async () => ({ ok: true, tasksVersion: 1, activeTasks: [], activeIntakes: [] }),
        getChatHistory: async (agentKey) => {
          chatCalls.push(agentKey);
          return {
            messages: [{ seq: 621, kind: 'chat.message', data: { role: 'assistant', content: 'restored msg' } }],
            tasks: [],
            hasMoreBefore: true,
            oldestSeq: 621,
          };
        },
        getChatQueue: async () => ({ items: [] }),
        getProviders: async () => ({ pool: [] }),
        getZTermMachines: async () => ({ loggedIn: false }),
        getClusterStatus: async () => ({}),
        getMemoryPending: async () => ({ summaryOnly: true, globalTotal: 0, byProject: {} }),
        openEventStream: () => new EventTarget(),
      },
    });

    await controller.refreshAll({ includeBackgroundShards: false });
    assert.equal(state.activePanel, null, 'must restore Session view instead of Overview');
    assert.equal(state.expandedProjIds.has('proj-cb4a27fd'), true, 'must expand restored workspace project');
    assert.deepEqual(chatCalls, ['proj-cb4a27fd:tech_master']);
    assert.equal(state.messages.length, 1);
    assert.equal(state.hydratedChatAgentKey, 'proj-cb4a27fd:tech_master');
  }
}));

test('Scenario 2: switching away and returning via Session tab re-hydrates cached 304 messages and fences navEpoch/panelEpoch', withMockBrowser(async ({ toolTabs }) => {
  const prevState = { ...sharedState };
  const fresh = createInitialUiStoreState();
  for (const k of Object.keys(fresh)) sharedState[k] = fresh[k];
  try {
  const state = sharedState;
  state.globalProjects = SAMPLE_WORKSPACES.globalProjects;
  state.workspaces = SAMPLE_WORKSPACES.workspaces;
  state.projId = 'proj-cb4a27fd';
  state.agentKey = 'proj-cb4a27fd:tech_master';
  state.scopeType = 'workspace';
  state.activePanel = null;

  const chatCalls = [];
  let returnUnchanged = false;
  const controller = createRuntimeSyncController({
    state,
    buildDaemonUrl: (p) => p,
    getDaemonToken: () => '',
    setDaemonToken: () => {},
    configureRemoteAuthModal: () => {},
    findCurrentSelection: makeSelectionFinder(state),
    nodePool: { discoverNodes: async () => [], requestNode: async () => ({}) },
    els: {},
    appRenderer: { schedule: async () => {} },
    syncProviderSelector: () => {},
    renderComposerContextIndicator: () => {},
    refreshLiveJournal: async () => {},
    syncStartupGateModal: () => {},
    openVaultModal: async () => {},
    openSettingsModal: async () => {},
    apiClient: {
      getWorkspaces: async () => SAMPLE_WORKSPACES,
      getLiveness: async () => ({ ok: true, mode: 'turbo', tasksVersion: 2 }),
      getStateSnapshot: async () => ({ ok: true, tasksVersion: 2, activeTasks: [], activeIntakes: [] }),
      getChatHistory: async (agentKey) => {
        chatCalls.push(agentKey);
        if (agentKey === 'proj-cb4a27fd:tech_master') {
          return {
            unchanged: returnUnchanged,
            messages: [{ seq: 621, kind: 'chat.message', data: { role: 'assistant', content: 'nn msg' } }],
            tasks: [],
            hasMoreBefore: true,
            oldestSeq: 621,
          };
        }
        return { messages: [], tasks: [], hasMoreBefore: false, oldestSeq: 0 };
      },
      getChatQueue: async () => ({ items: [] }),
      openEventStream: () => new EventTarget(),
    },
  });

  await controller.refreshAll({ includeBackgroundShards: false });
  assert.equal(state.messages.length, 1);

  applyUiNavTransition(state, 'select_agent', {
    agentKey: 'proj-48522357:tech_master',
    projId: 'proj-48522357',
    scopeType: 'workspace',
  });
  assert.equal(state.messages.length, 0);
  assert.equal(state.hydratedChatAgentKey, null);

  // Return to NNAnything in Overview panel, then click Session tab with 304 cached response.
  applyUiNavTransition(state, 'select_project', {
    projId: 'proj-cb4a27fd',
    agentKey: 'proj-cb4a27fd:tech_master',
    scopeType: 'workspace',
  });
  assert.equal(state.activePanel, 'overview');

  returnUnchanged = true;
  chatCalls.length = 0;
  const beforePanelEpoch = state.panelEpoch;
  let persistCount = 0;
  registerRuntimeControls({
    els: { toggleRuntimeBtn: null },
    refreshAll: async () => {},
    openPanel: async () => {},
    closePanel: async () => {
      state.activePanel = null;
      controller.ensureSessionHydrated();
    },
    syncTabBar: () => {},
    persistLastLocalSelection: () => { persistCount += 1; },
  });

  toolTabs[0].click(); // Session tab
  await new Promise((r) => setTimeout(r, 20));
  assert.ok(state.panelEpoch > beforePanelEpoch, 'clicking Session tab must bump panelEpoch synchronously');
  assert.equal(state.activePanel, null);
  assert.ok(persistCount >= 1, 'clicking Session tab must persist selection');
  assert.deepEqual(chatCalls, ['proj-cb4a27fd:tech_master'], 'must re-hydrate even when chatHistoryMetaByAgent already has an entry');
  assert.equal(state.messages.length, 1, 'must commit 304 cached messages when hydratedChatAgentKey is null');
  } finally {
    Object.assign(sharedState, prevState);
  }
}));

test('Scenario 3: stale saved hint falls back to global:ceo and still fetches chat history', withMockBrowser(async ({ storage, t }) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  storage.setItem('ha_last_selection_v1', JSON.stringify({
    projId: 'proj-deleted',
    agentKey: 'proj-deleted:tech_master',
    scopeType: 'workspace',
    activePanel: null,
  }));
  const state = createInitialUiStoreState();
  const chatCalls = [];
  const controller = createRuntimeSyncController({
    state,
    buildDaemonUrl: (p) => p,
    getDaemonToken: () => '',
    setDaemonToken: () => {},
    configureRemoteAuthModal: () => {},
    findCurrentSelection: makeSelectionFinder(state),
    nodePool: { discoverNodes: async () => [], requestNode: async () => ({}) },
    els: {},
    appRenderer: { schedule: async () => {} },
    syncProviderSelector: () => {},
    renderComposerContextIndicator: () => {},
    refreshLiveJournal: async () => {},
    syncStartupGateModal: () => {},
    openVaultModal: async () => {},
    openSettingsModal: async () => {},
    apiClient: {
      getWorkspaces: async () => ({ globalProjects: SAMPLE_WORKSPACES.globalProjects, workspaces: [] }),
      getLiveness: async () => ({ ok: true, mode: 'turbo', tasksVersion: 1 }),
      getStateSnapshot: async () => ({ ok: true, tasksVersion: 1, activeTasks: [], activeIntakes: [] }),
      getChatHistory: async (agentKey) => {
        chatCalls.push(agentKey);
        return agentKey === 'global:ceo'
          ? { messages: [{ seq: 1, kind: 'chat.message', data: { role: 'assistant', content: 'ceo msg' } }], tasks: [] }
          : { messages: [], tasks: [] };
      },
      getChatQueue: async () => ({ items: [] }),
      openEventStream: () => new EventTarget(),
    },
  });

  await controller.refreshAll({ includeBackgroundShards: false });
  t.mock.timers.tick(50);
  for (let i = 0; i < 10; i += 1) await Promise.resolve();
  assert.equal(state.agentKey, 'global:ceo');
  assert.ok(chatCalls.includes('global:ceo'), 'must fetch chat history for fallback global:ceo');
  assert.equal(state.messages.length, 1);
}));

test('Scenario 4: syncProjectCenterTabBar keeps Session aria-selected and aria-pressed consistent', withMockBrowser(async ({ toolTabs }) => {
  syncProjectCenterTabBar('overview');
  assert.equal(toolTabs[0].getAttribute('aria-selected'), 'false');
  assert.equal(toolTabs[0].getAttribute('aria-pressed'), 'false');
  assert.equal(toolTabs[1].getAttribute('aria-selected'), 'true');

  syncProjectCenterTabBar(null);
  assert.equal(toolTabs[0].getAttribute('aria-selected'), 'true');
  assert.equal(toolTabs[0].getAttribute('aria-pressed'), 'true');
  assert.equal(toolTabs[1].getAttribute('aria-selected'), 'false');
}));
