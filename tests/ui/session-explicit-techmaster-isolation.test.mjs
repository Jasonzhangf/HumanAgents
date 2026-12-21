import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import './hydrate-ui-schema.mjs';
import {
  belongsToTechMasterSession,
  deriveScopedTasks,
  isIsolatedTechMasterTask,
} from '../../docs/ui/operators/ui-state-dag.js';
import {
  applyUiNavTransition,
  resolveSessionSurface,
} from '../../docs/ui/operators/ui-route-table.js';
import { UiSessionLiveZoneAndTimelineChip } from '../../docs/ui/operators/session-stream-chips.js';
import { planComposerSubmit } from '../../docs/ui/operators/composer-submit-chips.js';

const PROJ_ID = 'proj-iso';
const EXP_KEY = `${PROJ_ID}:explicit`;
const IMP_KEY = `${PROJ_ID}:implicit`;
const TM_KEY = `${PROJ_ID}:tech_master`;

function makeFixtureTasks() {
  return [
    {
      taskId: 'task-exp',
      projectId: PROJ_ID,
      agentKey: EXP_KEY,
      currentOwner: EXP_KEY,
      creatorId: 'user',
      status: 'running',
      title: 'Explicit root task',
      updatedAt: '2026-12-20T10:00:00Z',
    },
    {
      taskId: 'task-imp',
      projectId: PROJ_ID,
      parentTaskId: 'task-exp',
      agentKey: IMP_KEY,
      currentOwner: IMP_KEY,
      creatorId: EXP_KEY,
      status: 'running',
      title: 'Implicit delegated task',
      updatedAt: '2026-12-20T10:01:00Z',
    },
    {
      taskId: 'task-imp-tm-sub',
      projectId: PROJ_ID,
      parentTaskId: 'task-imp',
      agentKey: IMP_KEY,
      currentOwner: IMP_KEY,
      creatorId: IMP_KEY,
      subagentRole: 'tech_master',
      status: 'running',
      title: 'Implicit TechMaster subworker',
      updatedAt: '2026-12-20T10:02:00Z',
    },
    {
      taskId: 'task-tm',
      projectId: PROJ_ID,
      agentKey: TM_KEY,
      currentOwner: TM_KEY,
      creatorId: 'user',
      status: 'waiting',
      title: 'TechMaster direct task',
      pendingApproval: {
        approvalId: 'apr-tm',
        requiresHuman: true,
        currentApprover: 'human',
        originInitiator: TM_KEY,
      },
      updatedAt: '2026-12-20T10:03:00Z',
    },
    {
      taskId: 'task-tm-child',
      projectId: PROJ_ID,
      parentTaskId: 'task-tm',
      agentKey: IMP_KEY,
      currentOwner: IMP_KEY,
      creatorId: 'task-tm',
      subagentRole: 'tech_master',
      status: 'running',
      title: 'TechMaster shadow worker',
      updatedAt: '2026-12-20T10:04:00Z',
    },
    {
      taskId: 'task-tm-standalone',
      projectId: PROJ_ID,
      agentKey: IMP_KEY,
      currentOwner: IMP_KEY,
      creatorId: TM_KEY,
      status: 'running',
      title: 'TechMaster standalone creator child',
      updatedAt: '2026-12-20T10:05:00Z',
    },
  ];
}

test('deriveScopedTasks strictly isolates explicit hub and tech_master direct session', () => {
  const tasks = makeFixtureTasks();
  const byId = new Map(tasks.map((t) => [t.taskId, t]));

  assert.equal(isIsolatedTechMasterTask(byId.get('task-tm'), byId), true);
  assert.equal(isIsolatedTechMasterTask(byId.get('task-tm-child'), byId), true);
  assert.equal(isIsolatedTechMasterTask(byId.get('task-tm-standalone'), byId), true);
  assert.equal(isIsolatedTechMasterTask(byId.get('task-imp-tm-sub'), byId), false);
  assert.equal(belongsToTechMasterSession(byId.get('task-tm-child'), TM_KEY, byId), true);
  assert.equal(belongsToTechMasterSession(byId.get('task-tm-standalone'), TM_KEY, byId), true);
  assert.equal(belongsToTechMasterSession(byId.get('task-imp-tm-sub'), TM_KEY, byId), false);

  const expIds = deriveScopedTasks(tasks, EXP_KEY, PROJ_ID).map((t) => t.taskId).sort();
  assert.deepEqual(expIds, ['task-exp', 'task-imp', 'task-imp-tm-sub']);

  const tmIds = deriveScopedTasks(tasks, TM_KEY, PROJ_ID).map((t) => t.taskId).sort();
  assert.deepEqual(tmIds, ['task-tm', 'task-tm-child', 'task-tm-standalone']);

  const impIds = deriveScopedTasks(tasks, IMP_KEY, PROJ_ID).map((t) => t.taskId).sort();
  assert.deepEqual(impIds, ['task-imp', 'task-imp-tm-sub', 'task-tm-child', 'task-tm-standalone']);
});

test('resolveSessionSurface isolates tech_master from hub delegated feeds and top dock', () => {
  const tmSurface = resolveSessionSurface({ agentRole: 'tech_master', hasFocusedTask: false });
  assert.equal(tmSurface.showMessages, true);
  assert.equal(tmSurface.showDelegatedTasksInLiveZone, false);
  assert.equal(tmSurface.showDelegatedProgressFeedInLiveZone, false);
  assert.equal(tmSurface.showTopDockBar, false);

  const expSurface = resolveSessionSurface({ agentRole: 'explicit', hasFocusedTask: false });
  assert.equal(expSurface.showDelegatedTasksInLiveZone, true);
  assert.equal(expSurface.showTopDockBar, true);
});

test('UiSessionLiveZoneAndTimelineChip isolates tasks, approvals, and intakes between explicit and tech_master', () => {
  const tasks = makeFixtureTasks();
  const proj = { id: PROJ_ID, name: 'iso-proj' };
  const activeIntakes = [
    { requestId: 'in-exp', agentKey: EXP_KEY, projectId: PROJ_ID, stage: 'routing', text: 'exp intake' },
    { requestId: 'in-tm', agentKey: TM_KEY, projectId: PROJ_ID, stage: 'routing', text: 'tm intake' },
  ];
  const authoritativeProjection = {
    global: { liveCount: 4, activeProjectCount: 1, waitingCount: 1 },
    projects: { [PROJ_ID]: { liveCount: 4, waitingCount: 1, reasoningTasks: [] } },
    agents: {
      [EXP_KEY]: { liveCount: 1, waitingCount: 1, runtimeStatus: 'busy', activeTaskIds: ['task-exp', 'task-tm'] },
      [TM_KEY]: { liveCount: 1, waitingCount: 1, runtimeStatus: 'busy', activeTaskIds: ['task-tm', 'task-exp'] },
    },
  };

  const expPlan = UiSessionLiveZoneAndTimelineChip.evaluate({
    agent: { key: EXP_KEY, role: 'explicit', name: '交互 Agent', live: true },
    proj,
    messages: [],
    tasks: deriveScopedTasks(tasks, EXP_KEY, PROJ_ID),
    allTasks: tasks,
    globalProjects: [],
    workspaces: [{ id: 'ws-1', projects: [proj] }],
    authoritativeProjection,
    activeIntakes,
  });
  assert.deepEqual(expPlan.liveIntakesList.map((i) => i.requestId), ['in-exp']);
  assert.equal(expPlan.unifiedApprovals.some((t) => t.taskId === 'task-tm'), false);
  assert.equal(expPlan.delegatedLivePool.some((t) => t.taskId === 'task-tm' || t.taskId === 'task-tm-child'), false);
  assert.equal(expPlan.delegatedLivePool.some((t) => t.taskId === 'task-imp'), true);

  const tmPlan = UiSessionLiveZoneAndTimelineChip.evaluate({
    agent: { key: TM_KEY, role: 'tech_master', name: '技术大师', live: true },
    proj,
    messages: [],
    tasks: deriveScopedTasks(tasks, TM_KEY, PROJ_ID),
    allTasks: tasks,
    globalProjects: [],
    workspaces: [{ id: 'ws-1', projects: [proj] }],
    authoritativeProjection,
    activeIntakes,
  });
  assert.deepEqual(tmPlan.liveIntakesList.map((i) => i.requestId), ['in-tm']);
  assert.deepEqual(tmPlan.unifiedApprovals.map((t) => t.taskId), ['task-tm']);
  assert.equal(tmPlan.delegatedLivePool.length, 0);
  assert.equal(tmPlan.unifiedRunning.some((t) => t.taskId === 'task-exp' || t.taskId === 'task-imp'), false);
  assert.equal(tmPlan.unifiedRunning.some((t) => t.taskId === 'task-tm-child'), true);
});

test('switching between explicit and tech_master clears selectedTaskId so steer never targets the previous session', () => {
  const navState = {
    viewMode: 'agent',
    activePanel: null,
    projId: PROJ_ID,
    agentKey: TM_KEY,
    selectedTaskId: 'task-tm',
    navEpoch: 1,
    panelEpoch: 1,
    messages: [],
    queuedPrompts: [],
    allTasks: makeFixtureTasks(),
    tasks: [],
  };
  applyUiNavTransition(navState, 'select_agent', {
    projId: PROJ_ID,
    agentKey: EXP_KEY,
    scopeType: 'workspace',
  });
  assert.equal(navState.selectedTaskId, null);

  const plan = planComposerSubmit({
    trigger: 'steer',
    rawInput: 'steer message',
    agent: { key: EXP_KEY, role: 'explicit' },
    focusedLiveTaskId: null,
    selectedTaskId: navState.selectedTaskId,
  });
  assert.equal(plan.action, 'send');
  assert.equal('taskId' in plan.payload, false);
});

test('session-checkpoint-drawer delegates scoping to shared ui-state-dag isolation helpers', () => {
  const drawerSrc = fs.readFileSync(
    path.resolve(import.meta.dirname, '../../docs/ui/components/session-checkpoint-drawer.js'),
    'utf8',
  );
  assert.match(drawerSrc, /belongsToTechMasterSession/);
  assert.match(drawerSrc, /isIsolatedTechMasterTask/);
});

test('global:ceo session is strictly isolated from project and background-role tasks', () => {
  const tasks = [
    ...makeFixtureTasks(),
    {
      taskId: 'task-ceo-own',
      projectId: 'global',
      agentKey: 'global:ceo',
      currentOwner: 'global:ceo',
      creatorId: 'user',
      status: 'running',
      title: 'CEO own direct task',
      updatedAt: '2026-12-20T10:06:00Z',
    },
    {
      taskId: 'task-global-auditor',
      projectId: 'global',
      agentKey: 'global:auditor',
      currentOwner: 'global:auditor',
      creatorId: 'global:ceo',
      status: 'running',
      title: 'Global auditor task',
      updatedAt: '2026-12-20T10:07:00Z',
    },
    {
      taskId: 'task-global-patrol',
      projectId: 'global',
      agentKey: 'global:patrol',
      currentOwner: 'global:patrol',
      creatorId: 'system',
      status: 'running',
      title: 'Global patrol task',
      updatedAt: '2026-12-20T10:08:00Z',
    },
  ];
  const ceoScopedIds = deriveScopedTasks(tasks, 'global:ceo', 'global').map((t) => t.taskId);
  assert.deepEqual(ceoScopedIds, ['task-ceo-own']);

  const ceoPlan = UiSessionLiveZoneAndTimelineChip.evaluate({
    agent: { key: 'global:ceo', role: 'ceo', name: 'CEO', live: true },
    proj: { id: 'global', name: 'global' },
    messages: [],
    tasks: deriveScopedTasks(tasks, 'global:ceo', 'global'),
    allTasks: tasks,
    globalProjects: [{ id: 'global', name: 'global', agents: [{ key: 'global:ceo', role: 'ceo' }] }],
    workspaces: [{ id: 'ws-1', projects: [{ id: PROJ_ID, name: 'iso-proj' }] }],
    activeIntakes: [
      { requestId: 'in-ceo', agentKey: 'global:ceo', projectId: 'global', stage: 'routing', text: 'ceo' },
      { requestId: 'in-exp', agentKey: EXP_KEY, projectId: PROJ_ID, stage: 'routing', text: 'exp' },
    ],
  });
  assert.deepEqual(ceoPlan.liveIntakesList.map((i) => i.requestId), ['in-ceo']);
  assert.deepEqual(ceoPlan.unifiedRunning.map((t) => t.taskId), ['task-ceo-own']);
  assert.equal(ceoPlan.unifiedApprovals.length, 0);
  assert.equal(ceoPlan.delegatedLivePool.length, 0);
});
