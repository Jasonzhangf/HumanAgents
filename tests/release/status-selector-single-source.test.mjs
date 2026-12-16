import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {
  attributeTaskScope,
  computeStatusSnapshot,
  resolveExecutionPhase,
  selectProjectStatus,
  selectAgentStatus,
  selectTaskTreeStatus,
} from '../../docs/ui/operators/status-selector.js';
import {
  canSwitchTaskModel,
  classifyApprovalItemKind,
  resolveSidebarChildStatusLabel,
} from '../../docs/ui/operators/op-table.js';
import { renderProjectCard } from '../../docs/ui/views/sidebar-view.js';
import { state } from '../../docs/ui/state/store.js';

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
      treeEffectiveStatus: 'running',
      treeDescendantCount: 1,
      treeLiveDescendantCount: 1,
      executionPhase: 'executing',
      semanticStage: '已完成',
      projectId: 'gp-mvp',
      attributedProjectId: 'gp-mvp',
      agentKey: 'gp-mvp:implicit',
      attributedAgentKey: 'gp-mvp:implicit',
      currentOwner: 'gp-mvp:implicit',
    },
    {
      taskId: 'task-r3b-live',
      parentTaskId: 'task-parent-done',
      title: 'R3-B: 复核 gate',
      status: 'running',
      treeEffectiveStatus: 'running',
      treeDescendantCount: 0,
      treeLiveDescendantCount: 0,
      executionPhase: 'executing',
      semanticStage: '执行中',
      projectId: 'proj-deleted-ghost',
      attributedProjectId: 'gp-mvp',
      agentKey: 'gp-mvp:implicit',
      attributedAgentKey: 'gp-mvp:implicit',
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

  // 6. Behavioral UI rendering: sidebar ProjectCard marks waiting-approval items with `needs-attention`
  //    and renders child status labels exclusively from `resolveSidebarChildStatusLabel`
  const prevWorkspaces = state.workspaces;
  const prevAllTasks = state.allTasks;
  const prevAuthoritative = state.authoritativeProjection;
  const prevPaused = state.pausedProjects;
  const prevPendingMemory = state.pendingMemoryByProject;
  const prevExpanded = state.expandedProjIds;
  try {
    const sidebarProj = {
      id: 'proj-sb',
      name: 'Sidebar Behavior',
      cwd: '/tmp/proj-sb',
      agents: [
        { key: 'proj-sb:explicit', name: '显式 Agent', role: 'explicit' },
        { key: 'proj-sb:implicit', name: '隐式编排 Agent', role: 'implicit' },
        { key: 'proj-sb:auditor', name: '深度审计 Auditor', role: 'auditor' },
      ],
    };
    const sidebarTasks = [
      {
        taskId: 'sb-wait-exp',
        title: '等待审批请求',
        projectId: 'proj-sb',
        agentKey: 'proj-sb:explicit',
        currentOwner: 'proj-sb:explicit',
        status: 'waiting',
        waitingForHuman: true,
        updatedAt: '2026-12-15T01:00:00Z',
      },
      {
        taskId: 'sb-wrk-run',
        title: '运行中子任务',
        projectId: 'proj-sb',
        agentKey: 'proj-sb:implicit',
        currentOwner: 'proj-sb:implicit',
        subagentRole: 'worker',
        status: 'running',
        updatedAt: '2026-12-15T01:01:00Z',
      },
      {
        taskId: 'sb-wrk-queue',
        title: '排队子任务',
        projectId: 'proj-sb',
        agentKey: 'proj-sb:implicit',
        currentOwner: 'proj-sb:implicit',
        subagentRole: 'worker',
        status: 'queued',
        updatedAt: '2026-12-15T01:02:00Z',
      },
      {
        taskId: 'sb-wrk-created',
        title: '待启动子任务',
        projectId: 'proj-sb',
        agentKey: 'proj-sb:implicit',
        currentOwner: 'proj-sb:implicit',
        subagentRole: 'worker',
        status: 'created',
        updatedAt: '2026-12-15T01:03:00Z',
      },
      {
        taskId: 'sb-rev-wait',
        title: '独立待审任务',
        projectId: 'proj-sb',
        agentKey: 'proj-sb:implicit',
        currentOwner: 'proj-sb:implicit',
        subagentRole: 'reviewer',
        status: 'waiting',
        updatedAt: '2026-12-15T01:04:00Z',
      },
      {
        taskId: 'sb-aud-done',
        title: '深度审计完成',
        projectId: 'proj-sb',
        agentKey: 'proj-sb:auditor',
        currentOwner: 'proj-sb:auditor',
        subagentRole: 'auditor',
        status: 'succeeded',
        updatedAt: '2026-12-15T01:05:00Z',
      },
    ];
    const sbWorkspaces = [{ id: 'ws-sb', name: 'Sidebar', projects: [sidebarProj] }];
    const sbProjection = {
      tasksVersion: 50,
      global: { liveCount: 4, waitingCount: 2, activeProjectCount: 1 },
      projects: { 'proj-sb': { liveCount: 4, waitingCount: 2, isBusy: true } },
      agents: {
        'proj-sb:explicit': {
          liveCount: 1,
          reasoningCount: 0,
          waitingCount: 1,
          runtimeStatus: 'waiting',
          activeTaskIds: ['sb-wait-exp'],
        },
        'proj-sb:implicit': {
          liveCount: 3,
          reasoningCount: 1,
          waitingCount: 0,
          runtimeStatus: 'busy',
          activeTaskIds: ['sb-wrk-run', 'sb-wrk-queue', 'sb-wrk-created'],
        },
        'proj-sb:auditor': {
          liveCount: 0,
          reasoningCount: 0,
          waitingCount: 0,
          runtimeStatus: 'idle',
          activeTaskIds: [],
        },
      },
    };
    const sbSnap = computeStatusSnapshot(sidebarTasks, [], sbWorkspaces, sbProjection);
    state.workspaces = sbWorkspaces;
    state.allTasks = sidebarTasks;
    state.authoritativeProjection = sbProjection;
    state.pausedProjects = {};
    state.pendingMemoryByProject = new Map([['proj-sb', 2]]);
    state.expandedProjIds = new Set([...(prevExpanded || []), 'proj-sb']);

    const cardHtml = renderProjectCard('workspace', sidebarProj, sbSnap);
    assert.ok(cardHtml.includes('proj-busy-badge waiting'), 'rendered sidebar HTML must show waiting badge');
    assert.ok(cardHtml.includes('needs-attention'), 'rendered sidebar HTML must flag waiting items with needs-attention');
    assert.ok(cardHtml.includes('sb-wrk-run') && cardHtml.includes('忙碌'), 'running child renders 忙碌');
    assert.ok(cardHtml.includes('sb-wrk-queue') && cardHtml.includes('排队中'), 'queued child renders 排队中');
    assert.ok(cardHtml.includes('sb-wrk-created') && cardHtml.includes('待启动'), 'created child renders 待启动');
    assert.ok(cardHtml.includes('sb-rev-wait') && cardHtml.includes('待命中'), 'internal waiting reviewer child renders 待命中');
    assert.ok(!cardHtml.includes('sb-aud-done') && !cardHtml.includes('proj-sb:auditor'), 'idle/completed auditor must not occupy sidebar');
  } finally {
    state.workspaces = prevWorkspaces;
    state.allTasks = prevAllTasks;
    state.authoritativeProjection = prevAuthoritative;
    state.pausedProjects = prevPaused;
    state.pendingMemoryByProject = prevPendingMemory;
    state.expandedProjIds = prevExpanded;
  }
  assert.equal(resolveSidebarChildStatusLabel({ status: 'running' }), '忙碌');
  assert.equal(resolveSidebarChildStatusLabel({ status: 'queued' }), '排队中');
  assert.equal(resolveSidebarChildStatusLabel({ status: 'created' }), '待启动');
  assert.equal(resolveSidebarChildStatusLabel({ status: 'waiting' }), '待命中');
  assert.equal(resolveSidebarChildStatusLabel({ status: 'waiting', pendingApproval: { requiresHuman: true } }), '待审批');
  assert.equal(resolveSidebarChildStatusLabel({ status: 'succeeded' }), '已完成');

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

  // 8. Pure backend projection consumption: attributeTaskScope consumes backend-projected
  //    `attributedProjectId` / `attributedAgentKey` directly (zero client-side re-attribution)
  const attributed = attributeTaskScope({
    taskId: 't-orphan-worker',
    title: 'D2 worker from removed project',
    status: 'running',
    subagentRole: 'worker',
    projectId: 'proj-removed-old',
    attributedProjectId: 'gp-mvp',
    agentKey: 'proj-removed-old:implicit',
    attributedAgentKey: 'gp-mvp:implicit',
    currentOwner: 'proj-removed-old:implicit',
  });
  assert.deepEqual(attributed, { projectId: 'gp-mvp', agentKey: 'gp-mvp:implicit' });

  // 8b. P1-2 ablation invariants: zero client-side BFS / Chinese prefix heuristics / fail-open switch_model / options-length guessing
  assert.equal(resolveExecutionPhase({ executionPhase: 'rework' }).phase, 'rework');
  assert.equal(resolveExecutionPhase({ title: '[审计打回整改] fake title without backend phase' }).phase, 'executing');
  assert.equal(canSwitchTaskModel({ status: 'created' }), false, 'canSwitchTaskModel must fail-closed without backend availableOperations');
  assert.equal(canSwitchTaskModel({ availableOperations: [{ op: 'switch_model', enabled: true }] }), true);
  assert.equal(classifyApprovalItemKind({ kind: 'feedback', options: ['A', 'B'] }), 'task', 'classifyApprovalItemKind must not guess kind from options.length');
  assert.equal(classifyApprovalItemKind({ kind: 'permission' }), 'permission');

  const selectorSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/operators/status-selector.js'), 'utf8');
  assert.ok(!selectorSrc.includes('while (queue.length'), 'status-selector.js must not run client-side BFS');
  assert.ok(!selectorSrc.includes('审计打回整改') && !selectorSrc.includes('isRejectedReviewerTask'), 'status-selector.js must not contain Chinese title prefix or rejected-reviewer heuristics');
  assert.ok(!selectorSrc.includes('isTerminalTaskStatus'), 'status-selector.js must not contain dead isTerminalTaskStatus');

  const inboxSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/views/approval-inbox.js'), 'utf8');
  assert.ok(!inboxSrc.includes('sandbox: path outside workspace'), 'approval-inbox.js must consume backend targetPath instead of parsing English error prefixes');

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
