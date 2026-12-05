import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {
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
    // Parent already succeeded, but child R3-B is STILL running with an unregistered projectId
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

  const snap = computeStatusSnapshot(allTasks, globalProjects, workspaces);

  // 1. Strict conservation: global === sum(projects) === sum(agents)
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

  // 4. Static single-entry check: app.js, sidebar-view.js, session-view.js must all import status-selector.js
  for (const rel of [
    'docs/ui/app.js',
    'docs/ui/views/sidebar-view.js',
    'docs/ui/views/session-view.js',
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

  // 7. Explicit delegated parent (not reasoning) must show idle, while Implicit holding a waiting ticket MUST stay busy
  const delegatedTasks = [
    {
      taskId: 't-exp-parent',
      title: 'Explicit delegated parent',
      status: 'running',
      activeLease: null,
      projectId: 'proj-rc',
      agentKey: 'proj-rc:explicit',
      currentOwner: 'proj-rc:explicit',
    },
    {
      taskId: 't-imp-child',
      parentTaskId: 't-exp-parent',
      title: 'Implicit held waiting ticket',
      status: 'waiting',
      projectId: 'proj-rc',
      agentKey: 'proj-rc:implicit',
      currentOwner: 'proj-rc:implicit',
    },
  ];
  const delSnap = computeStatusSnapshot(delegatedTasks, globalProjects, workspaces);
  const rcExpAgent = workspaces[0].projects[0].agents.find((a) => a.role === 'explicit');
  const rcImpAgent = workspaces[0].projects[0].agents.find((a) => a.role === 'implicit');
  assert.equal(selectAgentStatus(delSnap, rcExpAgent).runtimeStatus, 'idle', 'delegated explicit not reasoning must be idle');
  assert.equal(selectAgentStatus(delSnap, rcImpAgent).runtimeStatus, 'idle', 'implicit waiting without active inference must be idle');

  // 6. Timer-waiting task is NOT busy; active inference (request/response/tool) IS busy.
  const timerSnap = computeStatusSnapshot([
    {
      taskId: 't-imp-timer',
      title: 'Waiting on built-in timer',
      status: 'running',
      runtimeStatus: 'idle',
      waitingOnTimer: true,
      projectId: 'proj-rc',
      agentKey: 'proj-rc:implicit',
      currentOwner: 'proj-rc:implicit',
    },
  ], globalProjects, workspaces);
  assert.equal(selectAgentStatus(timerSnap, rcImpAgent).runtimeStatus, 'idle', 'implicit waiting on timer must NOT be busy');

  const inferSnap = computeStatusSnapshot([
    {
      taskId: 't-imp-infer',
      title: 'Actively running inference',
      status: 'running',
      runtimeStatus: 'busy',
      waitingOnTimer: false,
      projectId: 'proj-rc',
      agentKey: 'proj-rc:implicit',
      currentOwner: 'proj-rc:implicit',
    },
  ], globalProjects, workspaces);
  assert.equal(selectAgentStatus(inferSnap, rcImpAgent).runtimeStatus, 'busy', 'implicit actively doing inference must be busy');

  // 7. Unregistered-project implicit subagent MUST fall back to gp-mvp:implicit, NEVER gp-mvp:ceo.
  const orphanSubSnap = computeStatusSnapshot([
    {
      taskId: 't-orphan-worker',
      title: 'D2 worker from removed project',
      status: 'running',
      runtimeStatus: 'busy',
      subagentRole: 'worker',
      projectId: 'proj-removed-old',
      agentKey: 'proj-removed-old:implicit',
      currentOwner: 'proj-removed-old:implicit',
    },
  ], globalProjects, workspaces);
  const ceoAgent = globalProjects[0].agents.find((a) => a.role === 'ceo');
  const globalImpAgent = globalProjects[0].agents.find((a) => a.role === 'implicit');
  assert.equal(selectAgentStatus(orphanSubSnap, ceoAgent).runtimeStatus, 'idle', 'CEO must NEVER inherit orphan implicit subagents');
  assert.equal(selectAgentStatus(orphanSubSnap, globalImpAgent).runtimeStatus, 'busy', 'orphan implicit subagent must attribute to gp-mvp:implicit');
});
