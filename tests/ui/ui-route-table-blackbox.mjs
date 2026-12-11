import assert from 'node:assert/strict';
import {
  UI_NAV_ACTION_TABLE,
  OVERVIEW_VIEW_ROUTE_TABLE,
  SSE_WINDOW_EVENT_TABLE,
  applyUiNavTransition,
  resolveUiViewShell,
  resolveImplicitSessionFocus,
  resolveSessionScrollIntent,
  resolveOverviewViewRoute,
} from '../../docs/ui/operators/ui-route-table.js';
import {
  PROVIDER_KIND_TABLE,
  PROVIDER_ROLE_SLOT_TABLE,
  makeEmptyProviderDraft,
  normalizeProviderSavePayload,
} from '../../docs/ui/operators/provider-kind-table.js';
import { buildPhaseDispatcher } from '../../docs/ui/operators/dom-action-table.js';
import { apiClient } from '../../docs/ui/api/client.js';

// Table 1: UI_NAV_ACTION_TABLE Transition Matrix
const NAV_MATRIX = [
  {
    name: 'enter_implicit_session clears stale board panel, enters agent viewMode, and keeps taskId',
    init: { viewMode: 'agent', activePanel: 'board', agentKey: 'proj-a:explicit', selectedTaskId: null, expandedProjIds: new Set() },
    action: 'enter_implicit_session',
    payload: { agentKey: 'proj-a:implicit', projId: 'proj-a', taskId: 'task-imp-1', scopeType: 'workspace' },
    expectOk: true,
    expect: { viewMode: 'agent', activePanel: null, agentKey: 'proj-a:implicit', selectedTaskId: 'task-imp-1', sessionStickToBottom: true },
  },
  {
    name: 'open_task_tree enters pure task viewMode without session',
    init: { viewMode: 'agent', activePanel: 'tickets', agentKey: 'proj-a:explicit', selectedTaskId: null, expandedProjIds: new Set() },
    action: 'open_task_tree',
    payload: { agentKey: 'proj-a:implicit', projId: 'proj-a', taskId: 'task-imp-2' },
    expectOk: true,
    expect: { viewMode: 'agent' === 'task' ? 'agent' : 'task', activePanel: null, selectedTaskId: 'task-imp-2' },
  },
  {
    name: 'select_agent clears stale panel, remote node, messages/tasks, and bumps navEpoch',
    init: { viewMode: 'task', activePanel: 'board', activeNodeId: 'remote-1', agentKey: 'proj-a:implicit', selectedTaskId: 'task-imp-1', messages: [{ seq: 1 }], tasks: [{ taskId: 'task-imp-1' }], navEpoch: 2, expandedProjIds: new Set() },
    action: 'select_agent',
    payload: { agentKey: 'proj-b:explicit', projId: 'proj-b' },
    expectOk: true,
    expect: { viewMode: 'agent', activePanel: null, activeNodeId: null, agentKey: 'proj-b:explicit', projId: 'proj-b', selectedTaskId: null, navEpoch: 3 },
  },
  {
    name: 'select_project switches projId, opens board, clears remote node and stale tasks, bumps navEpoch',
    init: { viewMode: 'agent', activePanel: null, activeNodeId: 'remote-1', agentKey: 'proj-a:explicit', projId: 'proj-a', selectedTaskId: 't1', messages: [{ seq: 1 }], tasks: [{ taskId: 't1' }], navEpoch: 5, expandedProjIds: new Set() },
    action: 'select_project',
    payload: { projId: 'proj-b', agentKey: 'proj-b:explicit', scopeType: 'workspace' },
    expectOk: true,
    expect: { viewMode: 'agent', activePanel: 'board', activeNodeId: null, projId: 'proj-b', agentKey: 'proj-b:explicit', selectedTaskId: null, navEpoch: 6 },
  },
  {
    name: 'unknown nav action is strictly Fail-Closed (false)',
    init: { viewMode: 'agent', activePanel: null, agentKey: 'proj-a:explicit' },
    action: 'nonexistent_route',
    payload: {},
    expectOk: false,
    expect: { viewMode: 'agent', agentKey: 'proj-a:explicit' },
  },
];

for (const row of NAV_MATRIX) {
  const st = { ...row.init };
  const ok = applyUiNavTransition(st, row.action, row.payload);
  assert.equal(ok, row.expectOk, `ok mismatch: ${row.name}`);
  for (const [k, v] of Object.entries(row.expect)) {
    assert.equal(st[k], v, `${row.name} -> state.${k}`);
  }
}
assert.ok(Object.keys(UI_NAV_ACTION_TABLE).length >= 5);

// Table 2: resolveUiViewShell Matrix
const SHELL_MATRIX = [
  { input: { viewMode: 'agent', activePanel: null, agentRole: 'explicit' }, expect: { shell: 'agent_session', showAgentSession: true, showTabPanel: false, showComposer: true, showReadonlyBar: false } },
  { input: { viewMode: 'agent', activePanel: null, agentRole: 'implicit' }, expect: { shell: 'agent_session', showAgentSession: true, showTabPanel: false, showComposer: false, showReadonlyBar: true } },
  { input: { viewMode: 'agent', activePanel: 'board', agentRole: 'implicit' }, expect: { shell: 'tab_panel', showAgentSession: false, showTabPanel: true, showComposer: false } },
  { input: { viewMode: 'task', activePanel: null, agentRole: 'implicit' }, expect: { shell: 'overview', showOverview: true, showAgentSession: false, showTabPanel: false } },
];

for (const row of SHELL_MATRIX) {
  const out = resolveUiViewShell(row.input);
  for (const [k, v] of Object.entries(row.expect)) {
    assert.equal(out[k], v, `shell(${JSON.stringify(row.input)}).${k}`);
  }
}

// Table 3: resolveImplicitSessionFocus Matrix
const impAgent = { key: 'proj-a:implicit', role: 'implicit' };
const expAgent = { key: 'proj-a:explicit', role: 'explicit' };

const resEmptyStateTasks = resolveImplicitSessionFocus(
  impAgent,
  [],
  [
    { taskId: 't-old', agentKey: 'proj-a:implicit', projectId: 'proj-a', status: 'succeeded', updatedAt: '2026-12-09T10:00:00Z' },
    { taskId: 't-live', agentKey: 'proj-a:implicit', projectId: 'proj-a', status: 'running', updatedAt: '2026-12-09T09:00:00Z' },
  ],
  null,
);
assert.equal(resEmptyStateTasks.implicitTasks.length, 2);
assert.equal(resEmptyStateTasks.focusedTask?.taskId, 't-live', 'must prefer live running task over finished task');
assert.equal(resEmptyStateTasks.forceOpenJournal, true, 'must force-open journal stream in implicit session view');

const resWaitingFocus = resolveImplicitSessionFocus(
  impAgent,
  [{ taskId: 't-wait', agentKey: 'proj-a:implicit', projectId: 'proj-a', status: 'blocked', updatedAt: '2026-12-09T11:00:00Z' }],
  [],
  't-wait',
);
assert.equal(resWaitingFocus.focusedTask?.taskId, 't-wait');
assert.equal(resWaitingFocus.forceOpenJournal, true);

const resExplicit = resolveImplicitSessionFocus(
  expAgent,
  [{ taskId: 't-exp', agentKey: 'proj-a:explicit', projectId: 'proj-a', status: 'running' }],
  [],
  null,
);
assert.equal(resExplicit.focusedTask, null);
assert.equal(resExplicit.forceOpenJournal, false);

const SCROLL_MATRIX = [
  [{ enteredNewSession: true, endedLiveCount: 2, sticky: false }, 'enter_session'],
  [{ enteredNewSession: false, endedLiveCount: 1, sticky: true }, 'live_ended_following'],
  [{ enteredNewSession: false, endedLiveCount: 1, sticky: false }, 'default'],
  [{ enteredNewSession: false, endedLiveCount: 0, sticky: true }, 'default'],
];
for (const [facts, id] of SCROLL_MATRIX) {
  assert.equal(resolveSessionScrollIntent(facts).id, id, JSON.stringify(facts));
}

console.log(
  `PASS: ui-route-table blackbox matrix (${NAV_MATRIX.length} nav rows, ${SHELL_MATRIX.length} shell rows, 3 implicit focus rows)`
);

// Table 4: OVERVIEW_VIEW_ROUTE_TABLE & SSE_WINDOW_EVENT_TABLE & PROVIDER_KIND_TABLE
assert.equal(Object.keys(OVERVIEW_VIEW_ROUTE_TABLE).length, 8);
assert.equal(resolveOverviewViewRoute({ state: { viewMode: 'global-dashboard' } })?.exportName, 'renderGlobalDashboardView');
assert.equal(resolveOverviewViewRoute({ state: { viewMode: 'task', selectedTaskId: null } }), null, 'task route without selectedTaskId must fall through');
assert.equal(resolveOverviewViewRoute({ state: { viewMode: 'task', selectedTaskId: 't-1' } })?.exportName, 'renderTaskView');
assert.equal(SSE_WINDOW_EVENT_TABLE['providers.updated'], 'ha:providers-updated');
assert.equal(SSE_WINDOW_EVENT_TABLE['daemon.update_ready'], 'ha:daemon-update-ready');

assert.equal(Object.keys(PROVIDER_KIND_TABLE).length, 3);
assert.equal(PROVIDER_ROLE_SLOT_TABLE.length, 9);
const agyDraft = makeEmptyProviderDraft('agy');
assert.equal(agyDraft.effort, 'medium');
assert.equal(agyDraft.promptMode, 'humanagent');
const codexPayload = normalizeProviderSavePayload({ id: 'c1', kind: 'codex-oauth', protocol: 'anthropic', models: ['gpt-5'] }, {});
assert.equal(codexPayload.protocol, 'codex-responses');
console.log('PASS: overview-route + sse-window-events + provider-kind-table blackbox assertions');

// Table 5: dom-action-table (`buildPhaseDispatcher`) & declarative `apiClient` table compilation
const dispatchedLog = [];
const samplePhase = buildPhaseDispatcher([
  ['[data-skip]', () => false],
  ['[data-hit]', (el) => { dispatchedLog.push(el.id); }],
]);
await samplePhase(
  { target: { closest: (sel) => (sel === '[data-skip]' ? { id: 'skip' } : (sel === '[data-hit]' ? { id: 'hit-1' } : null)) } },
  () => { dispatchedLog.push('next'); },
);
assert.deepEqual(dispatchedLog, ['hit-1'], 'returning false from row 1 must fall through to row 2 and stop before next()');

let calledNext = false;
await samplePhase({ target: { closest: () => null } }, () => { calledNext = true; });
assert.equal(calledNext, true, 'unmatched selector must delegate to next()');

for (const method of [
  'execOp', 'execQuery', 'approveMemory', 'removeMemory', 'reviseMemory', 'reviewMemory',
  'archiveTask', 'stopTask', 'resumeTask', 'reopenBug', 'updateBug', 'createDesign',
  'stopDesign', 'finalizeDesign', 'getMemoryStored', 'getMemoryReconcile', 'listDesigns',
  'getQqbotStatus', 'listPatrolJobs', 'getSecurityVault',
]) {
  assert.equal(typeof apiClient[method], 'function', `apiClient.${method} must be compiled as a function`);
}
console.log('PASS: dom-action-table + declarative apiClient table assertions');
