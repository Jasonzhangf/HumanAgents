import assert from 'node:assert/strict';
import test from 'node:test';
import './hydrate-ui-schema.mjs';
import {
  resolveJournalStreamState,
  resolveTaskTimelineBannerMeta,
} from '../../docs/ui/operators/op-table.js';
import {
  UiSessionLiveZoneAndTimelineChip,
} from '../../docs/ui/operators/session-stream-chips.js';

const nowIso = new Date().toISOString();

test('resolveJournalStreamState marks waitingOnManagedExec task as pulsing background_exec', () => {
  const state = resolveJournalStreamState({
    taskId: 't-bg',
    status: 'waiting',
    waitingOnManagedExec: true,
    runningManagedExecCount: 1,
    semanticStage: '等待后台命令完成',
  });
  assert.equal(state.key, 'background_exec');
  assert.equal(state.isStreaming, true);
  assert.equal(state.showPulse, true);
});

test('resolveTaskTimelineBannerMeta marks waitingOnManagedExec task as pulsing background work', () => {
  const banner = resolveTaskTimelineBannerMeta({
    taskId: 't-bg',
    status: 'waiting',
    waitingOnManagedExec: true,
    runningManagedExecCount: 1,
    semanticStage: '等待后台命令完成',
  });
  assert.equal(banner.key, 'background_exec');
  assert.match(banner.dotHtml, /pulse-dot/);
  assert.match(banner.label, /等待后台命令完成|后台命令执行中/);
});

test('waiting own root task never suppresses running child subagent in live zone', () => {
  const agent = { key: 'proj-1:tech_master', role: 'tech_master', name: '技术大师 TechMaster' };
  const proj = { id: 'proj-1', name: 'server' };
  const root = {
    taskId: 't-root',
    projectId: 'proj-1',
    title: 'Web search investigation',
    status: 'waiting',
    runtimeStatus: 'idle',
    agentKey: 'proj-1:tech_master',
    currentOwner: 'proj-1:tech_master',
    updatedAt: nowIso,
    createdAt: nowIso,
  };
  const child = {
    taskId: 't-child',
    rootTaskId: 't-root',
    parentTaskId: 't-root',
    projectId: 'proj-1',
    title: '[Dry-Run] skill:web-search@v0002',
    status: 'running',
    runtimeStatus: 'busy',
    subagentRole: 'tech_master',
    agentKey: 'proj-1:implicit',
    currentOwner: 'proj-1:implicit',
    creatorId: 'proj-1:tech_master',
    updatedAt: nowIso,
    createdAt: nowIso,
  };
  const plan = UiSessionLiveZoneAndTimelineChip.evaluate({
    agent,
    proj,
    messages: [],
    tasks: [root],
    allTasks: [root, child],
    globalProjects: [proj],
    workspaces: [{ id: 'ws-1', projects: [proj] }],
  });
  assert.ok(
    plan.delegatedLiveTasks.some((t) => t.taskId === 't-child'),
    'running child subagent under waiting root task must remain in delegatedLiveTasks',
  );
  assert.ok(
    plan.delegatedLivePool.some((t) => t.taskId === 't-child'),
    'running child subagent under waiting root task must remain in delegatedLivePool',
  );
  assert.equal(plan.delegatedCount, 1);
  assert.equal(plan.hasBusyInLiveZone, true);
});

test('own task waiting on managed_exec stays visible and active in live zone', () => {
  const agent = { key: 'proj-1:tech_master', role: 'tech_master', name: '技术大师 TechMaster' };
  const proj = { id: 'proj-1', name: 'server' };
  const taskExec = {
    taskId: 't-exec',
    projectId: 'proj-1',
    title: 'Full candidate recapture',
    status: 'waiting',
    runtimeStatus: 'idle',
    waitingOnManagedExec: true,
    runningManagedExecCount: 1,
    semanticStage: '等待后台命令完成',
    agentKey: 'proj-1:tech_master',
    currentOwner: 'proj-1:tech_master',
    updatedAt: nowIso,
    createdAt: nowIso,
  };
  const plan = UiSessionLiveZoneAndTimelineChip.evaluate({
    agent,
    proj,
    messages: [],
    tasks: [taskExec],
    allTasks: [taskExec],
    globalProjects: [proj],
    workspaces: [{ id: 'ws-1', projects: [proj] }],
  });
  assert.ok(
    plan.ownRunningTasks.some((t) => t.taskId === 't-exec'),
    'own waitingOnManagedExec task must be in ownRunningTasks',
  );
  assert.ok(
    plan.unifiedRunning.some((t) => t.taskId === 't-exec'),
    'own waitingOnManagedExec task must be in unifiedRunning',
  );
  assert.equal(plan.liveJournalTask?.taskId, 't-exec');
  assert.equal(plan.hasBusyInLiveZone, true);
  assert.equal(plan.liveJournalStreamState?.key, 'background_exec');
});
