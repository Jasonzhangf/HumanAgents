import assert from 'node:assert/strict';
import test from 'node:test';
import './hydrate-ui-schema.mjs';
import { renderLiveDelegatedFeedHtml } from '../../docs/ui/components/live-delegated-feed.js';
import {
  UiJournalStreamFoldChip,
  UiSessionLiveZoneAndTimelineChip,
} from '../../docs/ui/operators/session-stream-chips.js';

const nowIso = new Date().toISOString();

test('TechMaster and Explicit render running child subagent under waiting root task', () => {
  for (const role of ['tech_master', 'explicit']) {
    const agent = {
      key: `proj-1:${role}`,
      role,
      name: role === 'tech_master' ? '技术大师 TechMaster' : '交互 Agent',
    };
    const proj = { id: 'proj-1', name: 'server' };
    const root = {
      taskId: `root-${role}`,
      projectId: 'proj-1',
      title: 'Parent investigation',
      status: 'waiting',
      runtimeStatus: 'idle',
      agentKey: agent.key,
      currentOwner: agent.key,
      updatedAt: nowIso,
      createdAt: nowIso,
    };
    const child = {
      taskId: `child-${role}`,
      rootTaskId: root.taskId,
      parentTaskId: root.taskId,
      projectId: 'proj-1',
      title: 'Background shadow worker eval',
      status: 'running',
      runtimeStatus: 'busy',
      subagentRole: role === 'tech_master' ? 'tech_master' : 'worker',
      agentKey: 'proj-1:implicit',
      currentOwner: 'proj-1:implicit',
      creatorId: agent.key,
      updatedAt: nowIso,
      createdAt: nowIso,
      lastActivityAt: nowIso,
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
    const html = renderLiveDelegatedFeedHtml(plan.delegatedLivePool, [root, child], { agent, proj });
    assert.ok(html.length > 0, `${role}: live delegated feed HTML must not be empty`);
    assert.match(html, /Background shadow worker eval/, `${role}: must render child subagent title`);
    assert.match(html, /pulse-dot/, `${role}: must render pulsing dot for running child subagent`);
  }
});

test('TechMaster and Explicit surface own waitingOnManagedExec task as active live summary', () => {
  for (const role of ['tech_master', 'explicit']) {
    const agent = {
      key: `proj-1:${role}`,
      role,
      name: role === 'tech_master' ? '技术大师 TechMaster' : '交互 Agent',
    };
    const proj = { id: 'proj-1', name: 'server' };
    const taskExec = {
      taskId: 't-exec',
      projectId: 'proj-1',
      title: 'Run candidate benchmark suite',
      status: 'waiting',
      runtimeStatus: 'idle',
      waitingOnManagedExec: true,
      runningManagedExecCount: 1,
      semanticStage: '等待后台命令完成',
      agentKey: agent.key,
      currentOwner: agent.key,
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
    assert.equal(plan.liveJournalTask?.taskId, 't-exec', `${role}: must select waitingOnManagedExec as liveJournalTask`);
    assert.equal(plan.hasBusyInLiveZone, true, `${role}: live zone must be marked busy`);
    const summary = UiJournalStreamFoldChip.deriveLiveSummary(
      [],
      plan.liveJournalStreamState,
      plan.liveJournalTask,
    );
    assert.equal(summary.isActive, true, `${role}: live summary must be active`);
    assert.equal(summary.iconKey, 'spinner', `${role}: live summary must use spinner icon`);
    assert.match(summary.headline, /等待后台命令完成|后台命令执行中/, `${role}: headline must describe background command`);
  }
});

test('delegated child waiting on managed_exec stays rendered under waiting root', () => {
  const agent = { key: 'proj-1:tech_master', role: 'tech_master', name: '技术大师 TechMaster' };
  const proj = { id: 'proj-1', name: 'server' };
  const root = {
    taskId: 't-root',
    projectId: 'proj-1',
    title: 'Parent investigation',
    status: 'waiting',
    runtimeStatus: 'idle',
    agentKey: agent.key,
    currentOwner: agent.key,
    updatedAt: nowIso,
    createdAt: nowIso,
  };
  const child = {
    taskId: 't-child-exec',
    rootTaskId: 't-root',
    parentTaskId: 't-root',
    projectId: 'proj-1',
    title: 'Shadow verification command',
    status: 'waiting',
    runtimeStatus: 'idle',
    waitingOnManagedExec: true,
    runningManagedExecCount: 1,
    semanticStage: '等待后台命令完成',
    subagentRole: 'tech_master',
    agentKey: 'proj-1:implicit',
    currentOwner: 'proj-1:implicit',
    creatorId: agent.key,
    updatedAt: nowIso,
    createdAt: nowIso,
    lastActivityAt: nowIso,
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
  assert.ok(plan.delegatedLivePool.some((t) => t.taskId === 't-child-exec'));
  const html = renderLiveDelegatedFeedHtml(plan.delegatedLivePool, [root, child], { agent, proj });
  assert.match(html, /Shadow verification command/);
});
