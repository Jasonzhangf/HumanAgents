import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {
  attributeTaskScope,
  computeStatusSnapshot,
  selectProjectStatus,
  selectAgentStatus,
  selectTaskTreeStatus,
} from '../../docs/ui/operators/status-selector.js';

const ROOT = path.resolve(new URL('../../', import.meta.url).pathname);

test('gate_single_ui_status_projection_conservation_and_tree_pill_consistency', () => {
  const globalProjects = [
    {
      id: 'gp-mvp',
      name: '全局 MVP 总控',
      agents: [
        { key: 'gp-mvp:ceo', role: 'ceo', live: true, runtimeStatus: 'idle' },
        { key: 'gp-mvp:implicit', role: 'implicit', live: true, runtimeStatus: 'idle' },
      ],
    },
  ];
  const workspaces = [
    {
      id: 'ws-rc',
      name: 'routecodex',
      projects: [
        {
          id: 'proj-rc',
          name: 'routecodex',
          agents: [
            { key: 'proj-rc:explicit', role: 'explicit', live: true, runtimeStatus: 'idle' },
            { key: 'proj-rc:implicit', role: 'implicit', live: true, runtimeStatus: 'idle' },
          ],
        },
      ],
    },
  ];

  const allTasks = [
    {
      taskId: 'task-parent-done',
      title: '审计重构后 ontology',
      status: 'succeeded',
      semanticStage: '已完成',
      projectId: 'gp-mvp',
      agentKey: 'gp-mvp:implicit',
      currentOwner: 'gp-mvp:implicit',
    },
    {
      taskId: 'task-r3b-live',
      parentTaskId: 'task-parent-done',
      title: 'R3-B: 复核 gate',
      status: 'running',
      semanticStage: '执行中',
      projectId: 'proj-deleted-ghost',
      agentKey: 'gp-mvp:implicit',
      currentOwner: 'gp-mvp:implicit',
    },
    {
      taskId: 'task-rc-queued',
      title: 'routecodex queued',
      status: 'queued',
      projectId: 'proj-rc',
      agentKey: 'proj-rc:implicit',
      currentOwner: 'proj-rc:implicit',
    },
  ];

  // 0. Fail-Closed Zero Client Fallback when backend authoritativeProjection is absent
  const unhydratedSnap = computeStatusSnapshot(allTasks, globalProjects, workspaces, null);
  assert.equal(unhydratedSnap.fromBackendProjection, false);
  assert.equal(unhydratedSnap.globalLiveCount, 0, 'client must refuse local live-count re-aggregation when backend projection is absent');

  // 1. Single-exit backend authoritativeProjection conservation: global === sum(projects) === sum(agents)
  const authoritativeProjection = {
    tasksVersion: 42,
    global: { liveCount: 2, waitingCount: 0, activeProjectCount: 2 },
    projects: {
      'gp-mvp': { liveCount: 1, waitingCount: 0, isBusy: true },
      'proj-rc': { liveCount: 1, waitingCount: 0, isBusy: true },
    },
    agents: {
      'gp-mvp:ceo': { liveCount: 0, reasoningCount: 0, waitingCount: 0, runtimeStatus: 'idle', activeTaskIds: [] },
      'gp-mvp:implicit': { liveCount: 1, reasoningCount: 1, waitingCount: 0, runtimeStatus: 'busy', activeTaskIds: ['task-r3b-live'] },
      'proj-rc:explicit': { liveCount: 0, reasoningCount: 0, waitingCount: 0, runtimeStatus: 'idle', activeTaskIds: [] },
      'proj-rc:implicit': { liveCount: 1, reasoningCount: 0, waitingCount: 0, runtimeStatus: 'idle', activeTaskIds: ['task-rc-queued'] },
    },
  };
  const snap = computeStatusSnapshot(allTasks, globalProjects, workspaces, authoritativeProjection);
  assert.equal(snap.fromBackendProjection, true);

  const sumProjLive = Array.from(snap.projectLive.values()).reduce((a, b) => a + b, 0);
  const sumAgentLive = Array.from(snap.agentLive.values()).reduce((a, b) => a + b, 0);
  assert.equal(snap.globalLiveCount, 2);
  assert.equal(sumProjLive, snap.globalLiveCount, 'globalLiveCount must equal sum of project live counts');
  assert.equal(sumAgentLive, snap.globalLiveCount, 'globalLiveCount must equal sum of agent live counts');

  // 2. Ghost-project task attributed to gp-mvp:implicit => gp-mvp and gp-mvp:implicit BOTH show BUSY (never IDLE!)
  const gpStatus = selectProjectStatus(snap, 'gp-mvp');
  assert.equal(gpStatus.liveCount, 1);
  assert.equal(gpStatus.isBusy, true);
  const gpImpStatus = selectAgentStatus(snap, globalProjects[0].agents[1]);
  assert.equal(gpImpStatus.runtimeStatus, 'busy');
  assert.equal(gpImpStatus.shortLabel, '忙碌 (1)');
  assert.equal(gpImpStatus.headerLabel, '忙碌 (BUSY · 1)');

  // 3. Task tree pill NEVER reports "已完成" while a descendant (R3-B) is running
  const treeStatus = selectTaskTreeStatus(allTasks[0], allTasks);
  assert.equal(treeStatus.effectiveStatus, 'running');
  assert.equal(treeStatus.isLive, true);
  assert.equal(treeStatus.liveDescendantCount, 1);

  // 4. Static single-entry check: app.js, sidebar-view.js, and session/* subviews must all import status-selector.js
  for (const rel of [
    'docs/ui/app.js',
    'docs/ui/views/sidebar-view.js',
    'docs/ui/views/session/task-header.js',
    'docs/ui/views/session/message-list.js',
  ]) {
    const src = fs.readFileSync(path.join(ROOT, rel), 'utf8');
    assert.ok(
      src.includes('operators/status-selector.js'),
      `${rel} must consume single status selector docs/ui/operators/status-selector.js`,
    );
  }

  // 5. Non-explicit agents (Implicit / Memory) must hide #chat-form in UI
  const appSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/app.js'), 'utf8');
  assert.ok(
    appSrc.includes('isUserInputAllowed') && appSrc.includes('non-explicit-readonly-bar'),
    'app.js must hide chat composer and show read-only banner for non-explicit agents',
  );

  // 6. Sidebar must flash waiting-approval items and distinguish queued from running
  const sidebarSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/views/sidebar-view.js'), 'utf8');
  const cssSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/styles.css'), 'utf8');
  assert.ok(
    sidebarSrc.includes('needs-attention') && sidebarSrc.includes('排队中') && sidebarSrc.includes('待审批'),
    'sidebar-view.js must mark waiting items with needs-attention and distinguish queued vs running',
  );
  assert.ok(
    cssSrc.includes('ha-attention-flash'),
    'styles.css must define pulsing flash animation for waiting-approval items',
  );

  // 7. Strict Inference-Only Busy Law: delegated parent / waiting / timer-waiting are idle; active inference is busy
  const rcExpAgent = workspaces[0].projects[0].agents.find((a) => a.role === 'explicit');
  const rcImpAgent = workspaces[0].projects[0].agents.find((a) => a.role === 'implicit');
  assert.equal(selectAgentStatus(snap, rcExpAgent).runtimeStatus, 'idle', 'delegated explicit not reasoning must be idle');
  assert.equal(selectAgentStatus(snap, rcImpAgent).runtimeStatus, 'idle', 'queued/timer-waiting implicit without active inference must be idle');

  const inferSnap = computeStatusSnapshot(
    [
      {
        taskId: 't-imp-infer',
        title: 'Actively running inference',
        status: 'running',
        projectId: 'proj-rc',
        agentKey: 'proj-rc:implicit',
        currentOwner: 'proj-rc:implicit',
      },
    ],
    globalProjects,
    workspaces,
    {
      tasksVersion: 43,
      global: { liveCount: 1, waitingCount: 0, activeProjectCount: 1 },
      projects: { 'proj-rc': { liveCount: 1, waitingCount: 0, isBusy: true } },
      agents: {
        'proj-rc:implicit': { liveCount: 1, reasoningCount: 1, waitingCount: 0, runtimeStatus: 'busy', activeTaskIds: ['t-imp-infer'] },
      },
    },
  );
  assert.equal(selectAgentStatus(inferSnap, rcImpAgent).runtimeStatus, 'busy', 'implicit actively doing inference must be busy');

  // 8. Unregistered-project implicit subagent MUST fall back to gp-mvp:implicit, NEVER gp-mvp:ceo
  const knownProjects = new Set(['gp-mvp', 'proj-rc']);
  const knownAgents = new Set(['gp-mvp:ceo', 'gp-mvp:implicit', 'proj-rc:explicit', 'proj-rc:implicit']);
  const attributed = attributeTaskScope(
    {
      taskId: 't-orphan-worker',
      title: 'D2 worker from removed project',
      status: 'running',
      subagentRole: 'worker',
      projectId: 'proj-removed-old',
      agentKey: 'proj-removed-old:implicit',
      currentOwner: 'proj-removed-old:implicit',
    },
    knownProjects,
    knownAgents,
  );
  assert.deepEqual(attributed, { projectId: 'gp-mvp', agentKey: 'gp-mvp:implicit' });

  // 9. Authoritative backend activeTaskIds order is preserved without client-side re-aggregation
  const standbyLead = {
    taskId: 't-lead-standby',
    title: 'Standby Lead Task',
    status: 'waiting',
    projectId: 'proj-rc',
    agentKey: 'proj-rc:implicit',
    currentOwner: 'proj-rc:implicit',
    updatedAt: '2026-12-15T10:00:00Z',
  };
  const activeWorker = {
    taskId: 't-worker-run',
    parentTaskId: 't-lead-standby',
    title: 'Worker slice',
    status: 'running',
    subagentRole: 'worker',
    projectId: 'proj-rc',
    agentKey: 'proj-rc:implicit',
    currentOwner: 'proj-rc:implicit',
    updatedAt: '2026-12-15T10:01:00Z',
  };
  const standbySnap = computeStatusSnapshot(
    [standbyLead, activeWorker],
    globalProjects,
    workspaces,
    {
      tasksVersion: 44,
      global: { liveCount: 1, waitingCount: 0, activeProjectCount: 1 },
      projects: { 'proj-rc': { liveCount: 1, waitingCount: 0, isBusy: true } },
      agents: {
        'proj-rc:implicit': { liveCount: 1, reasoningCount: 0, waitingCount: 0, runtimeStatus: 'idle', activeTaskIds: ['t-lead-standby', 't-worker-run'] },
      },
    },
  );
  const rcImpStatus = selectAgentStatus(standbySnap, rcImpAgent);
  assert.equal(rcImpStatus.runtimeStatus, 'idle', 'standby Lead must not mutate backend runtimeStatus');
  assert.equal(rcImpStatus.liveCount, 1, 'liveCount must strictly reflect backend projection');
  assert.deepEqual(
    rcImpStatus.activeTasks.map((t) => t.taskId),
    ['t-lead-standby', 't-worker-run'],
    'selectAgentStatus must preserve authoritative backend activeTaskIds ordering verbatim',
  );
});
