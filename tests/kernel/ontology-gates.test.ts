import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import {
  AGENT_TEMPLATE_TABLE,
  TaskRunner,
  buildDebugRequestDiff,
  createFakeModelStreamer,
  intakeOp,
} from '../../packages/kernel/src/index.js';
import type { ModelEvent, ModelRequest } from '../../packages/kernel/src/types.js';

const FAKE_EP = { protocol: 'responses' as const, baseUrl: 'http://fake', model: 'fake' };

test('Gate 1 (gate-context-isolation): implicit buildModelContext excludes unrelated tasks and explicit session summaries', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-gate-ctx-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-gate-ctx-ws-'));
  try {
    const capturedImplicitRequests: ModelRequest[] = [];
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: FAKE_EP },
      modelStreamer: async function* (req) {
        if (req.messages[0]?.content.includes('Implicit Orchestration')) {
          capturedImplicitRequests.push(req);
        }
        yield* createFakeModelStreamer()(req);
      },
    });
    const ws = runner.workspaces.createWorkspace({ name: 'ctx-ws', cwd: wsDir });
    const proj = ws.projects[0]!;
    const explicitKey = `${proj.id}:explicit`;

    // Task A finishes and produces a distinct summary
    const resA = await runner.receiveExplicitInput('执行前置任务A SECRET_TASK_A_TOKEN', { agentKey: explicitKey });
    for (let i = 0; i < 40; i += 1) {
      if (runner.getTask(resA.task!.taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 20));
    }

    // Task B runs on implicit agent — its model context must NOT contain Task A's summary
    const resB = await runner.receiveExplicitInput('执行独立任务B', { agentKey: explicitKey });
    for (let i = 0; i < 40; i += 1) {
      if (runner.getTask(resB.task!.taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 20));
    }

    assert.ok(capturedImplicitRequests.length >= 1, 'expected at least 1 implicit model request');
    const lastReq = capturedImplicitRequests.at(-1)!;
    const allContent = lastReq.messages.map((m) => m.content).join('\n');
    assert.equal(allContent.includes('SECRET_TASK_A_TOKEN'), false, 'implicit context must not leak unrelated task summary');
    assert.equal(allContent.includes('Session Checkpoints'), false, 'implicit context must not inject explicit session checkpoint summary');
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Gate 2 (gate-explicit-ask-boundary): ask.user belongs only to explicit/CEO and implicit hands off same taskId', async () => {
  assert.equal(AGENT_TEMPLATE_TABLE.implicit.allowedTools.includes('ask.user'), false);
  assert.equal(AGENT_TEMPLATE_TABLE.explicit.allowedTools.includes('ask.user'), true);
  assert.equal(AGENT_TEMPLATE_TABLE.ceo.allowedTools.includes('ask.user'), true);

  const root = mkdtempSync(join(tmpdir(), 'ha-gate-ask-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-gate-ask-ws-'));
  try {
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: FAKE_EP },
      modelStreamer: createFakeModelStreamer(),
    });
    const ws = runner.workspaces.createWorkspace({ name: 'ask-ws', cwd: wsDir });
    const explicitKey = `${ws.projects[0]!.id}:explicit`;
    const dispatched = await runner.receiveExplicitInput('执行需要确认的任务 [ask]', { agentKey: explicitKey });
    const taskId = dispatched.task!.taskId;

    for (let i = 0; i < 40; i += 1) {
      if (runner.getTask(taskId)?.status === 'waiting') break;
      await new Promise((r) => setTimeout(r, 20));
    }
    assert.equal(runner.getTask(taskId)?.status, 'waiting');
    assert.equal(runner.listTasks().length, 1, 'waiting_user handoff must stay on single taskId');
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Gate 3 (gate-explicit-multitask-route): intakeOp supports route_task and receiveExplicitInput appends without creating duplicate task', async () => {
  const decision = await intakeOp({
    text: '把刚才那个任务的输出改成 YAML',
    endpoint: FAKE_EP,
    modelStreamer: async function* (): AsyncGenerator<ModelEvent> {
      const payload = JSON.stringify({
        kind: 'route_task',
        taskId: 'task-existing-1',
        action: 'append',
        directive: '补充要求：输出格式改为 YAML',
      });
      yield { type: 'completed', text: payload, toolCalls: [] };
    },
  });
  assert.equal(decision.kind, 'route_task');
  if (decision.kind === 'route_task') {
    assert.equal(decision.taskId, 'task-existing-1');
    assert.equal(decision.action, 'append');
  }

  const root = mkdtempSync(join(tmpdir(), 'ha-gate-route-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-gate-route-ws-'));
  try {
    let createdTaskId = '';
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: FAKE_EP },
      modelStreamer: async function* (req) {
        const userText = [...req.messages].reverse().find((m) => m.role === 'user')?.content ?? '';
        if (req.messages[0]?.content.includes('Explicit Brain') && userText.includes('追问已有任务') && createdTaskId) {
          const payload = JSON.stringify({
            kind: 'route_task',
            taskId: createdTaskId,
            action: 'append',
            directive: '追加到已有任务执行',
          });
          yield { type: 'completed', text: payload, toolCalls: [] };
          return;
        }
        yield* createFakeModelStreamer()(req);
      },
    });
    const ws = runner.workspaces.createWorkspace({ name: 'route-ws', cwd: wsDir });
    const explicitKey = `${ws.projects[0]!.id}:explicit`;

    const first = await runner.receiveExplicitInput('创建初始任务', { agentKey: explicitKey });
    createdTaskId = first.task!.taskId;
    for (let i = 0; i < 40; i += 1) {
      if (runner.getTask(createdTaskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 20));
    }

    const routed = await runner.receiveExplicitInput('追问已有任务：继续补充细节', { agentKey: explicitKey });
    assert.equal(routed.task?.taskId, createdTaskId, 'follow-up routed to existing taskId');
    assert.equal(runner.listTasks().length, 1, 'route_task must not create a duplicate second task');
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Gate 4 (gate-explicit-recovery-audit): restart/recovery triggers explicit audit, resumes implicit tasks, and posts status report', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-gate-rec-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-gate-rec-ws-'));
  try {
    const runner1 = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: FAKE_EP },
      modelStreamer: createFakeModelStreamer(),
    });
    const ws = runner1.workspaces.createWorkspace({ name: 'rec-ws', cwd: wsDir });
    const explicitKey = `${ws.projects[0]!.id}:explicit`;
    const implicitKey = `${ws.projects[0]!.id}:implicit`;
    const stoppedTask = runner1.createTask({
      title: '中断待恢复任务',
      directive: '继续完成中断任务',
      projectId: ws.projects[0]!.id,
      creatorId: explicitKey,
      managerId: explicitKey,
      initialOwner: implicitKey,
      agentKey: implicitKey,
      autoDispatch: false,
    });
    await runner1.stop(stoppedTask.taskId, 'simulated_restart');

    const runner2 = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: FAKE_EP },
      modelStreamer: createFakeModelStreamer(),
    });
    const report = await runner2.runExplicitRecoveryAudit(explicitKey, 'startup');
    assert.ok(report.auditedTaskIds.includes(stoppedTask.taskId), 'recovery audit must inspect unclosed stopped task');
    assert.ok(report.resumedTaskIds.includes(stoppedTask.taskId), 'recovery audit must resume stalled implicit task');
    const history = runner2.readChatHistory(50, explicitKey);
    assert.equal(
      history.some((m) => String(m.data?.content ?? '').includes('恢复审视报告')),
      true,
      'recovery audit must report status to explicit session',
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Gate 5 (gate-explicit-supervision-interrupt): implicit idle/stopped/blocked/error interrupts explicit and allows task.inspect/task.resume', async () => {
  assert.equal(AGENT_TEMPLATE_TABLE.explicit.allowedTools.includes('task.inspect'), true);
  assert.equal(AGENT_TEMPLATE_TABLE.explicit.allowedTools.includes('task.resume'), true);
  assert.equal(AGENT_TEMPLATE_TABLE.ceo.allowedTools.includes('task.inspect'), true);
  assert.equal(AGENT_TEMPLATE_TABLE.ceo.allowedTools.includes('task.resume'), true);

  const root = mkdtempSync(join(tmpdir(), 'ha-gate-int-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-gate-int-ws-'));
  try {
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: FAKE_EP },
      modelStreamer: createFakeModelStreamer(),
    });
    const ws = runner.workspaces.createWorkspace({ name: 'int-ws', cwd: wsDir });
    const explicitKey = `${ws.projects[0]!.id}:explicit`;
    const implicitKey = `${ws.projects[0]!.id}:implicit`;
    const task = runner.createTask({
      title: '需要监督的任务',
      directive: '执行任务',
      projectId: ws.projects[0]!.id,
      creatorId: explicitKey,
      managerId: explicitKey,
      initialOwner: implicitKey,
      agentKey: implicitKey,
      autoDispatch: false,
    });

    await runner.triggerExplicitInterrupt(explicitKey, {
      kind: 'implicit_idle',
      taskId: task.taskId,
      detail: '隐式 Agent 长时间无新步骤进展',
    });

    const inbox = runner.store.replay(runner.workspaces.inboxPath(explicitKey));
    assert.equal(
      inbox.some((e) => e.kind === 'explicit.interrupt' && e.data?.taskId === task.taskId && e.data?.interruptKind === 'implicit_idle'),
      true,
      'explicit inbox must record interrupt event',
    );
    assert.ok(
      ['IDLE_LISTENING', 'SUPERVISING', 'REPORTING'].includes(runner.getExplicitAgentState(explicitKey)),
      'explicit state machine must transition through supervising flow',
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Gate 6 (gate-request-debug-inspector): debug.exchange records unique requestId, request/response pair, and consecutive request diff', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-gate-dbg-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-gate-dbg-ws-'));
  try {
    let turn = 0;
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: FAKE_EP },
      modelStreamer: async function* () {
        turn += 1;
        if (turn === 1) {
          const call = { callId: 'c1', name: 'board.read', arguments: {} };
          yield { type: 'tool_call', call };
          yield { type: 'completed', text: 'checking board', toolCalls: [call] };
          return;
        }
        yield { type: 'completed', text: 'done', toolCalls: [] };
      },
    });
    const ws = runner.workspaces.createWorkspace({ name: 'dbg-ws', cwd: wsDir });
    const explicitKey = `${ws.projects[0]!.id}:explicit`;
    const task = runner.createTask({
      title: 'Debug 请求序列测试',
      directive: '测试两轮请求',
      projectId: ws.projects[0]!.id,
      creatorId: explicitKey,
      managerId: explicitKey,
      initialOwner: explicitKey,
      agentKey: explicitKey,
      autoDispatch: true,
    });
    for (let i = 0; i < 40; i += 1) {
      if (runner.getTask(task.taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 20));
    }

    const reqs = runner.getAgentDebugRequests(explicitKey, 20);
    assert.ok(reqs.length >= 2, `expected >= 2 debug requests, got ${reqs.length}`);
    const r1 = reqs[0]!.data as Record<string, unknown>;
    const r2 = reqs[1]!.data as Record<string, unknown>;
    assert.equal(typeof r1.requestId, 'string');
    assert.equal(typeof r2.requestId, 'string');
    assert.notEqual(r1.requestId, r2.requestId);
    assert.ok(r1.request && typeof r1.request === 'object', 'expected structured request object');
    assert.ok(r1.response && typeof r1.response === 'object', 'expected structured response object');

    const diff = buildDebugRequestDiff(reqs[0]!, reqs[1]!);
    assert.ok(diff.added.length >= 1, 'consecutive requests must produce non-empty diff');
    const dbgView = runner.getDebugContextView(explicitKey, task.taskId);
    assert.ok(dbgView.checkpoints.length >= 1, 'completed task must have committed checkpoint');
    assert.equal(dbgView.liveTurn.length, 0, 'after checkpoint commit with no new steps, liveTurn must be 0');
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});
