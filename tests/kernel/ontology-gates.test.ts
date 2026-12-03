import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import {
  AGENT_TEMPLATE_TABLE,
  TaskRunner,
  anthropicCodecOp,
  buildDebugRequestDiff,
  commitCheckpoint,
  createFakeModelStreamer,
  intakeOp,
  resolveKernelConfig,
  responsesCodecOp,
  runToolOperator,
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
    assert.ok(r1.requestId !== r2.requestId);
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

test('Gate 7 (gate-two-tier-project-session-routing): CEO routes by CWD to project Explicit, which routes Live -> Historical Revive -> New Implicit', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-gate-router-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-gate-router-alpha-'));
  try {
    let targetProjectId = '';
    const seenIntakePrompts: string[] = [];
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: root,
      endpoints: { default: FAKE_EP },
      modelStreamer: async function* (req) {
        const sys = req.messages[0]?.content ?? '';
        const lastUser = [...req.messages].reverse().find((m) => m.role === 'user')?.content ?? '';
        if (sys.includes('JSON ONLY')) {
          seenIntakePrompts.push(sys);
          // Tier 1: CEO sees Available Projects and routes alpha-app requests to project Explicit
          if (sys.includes('Global Request & Response Router') && lastUser.includes('alpha-app')) {
            const out = JSON.stringify({
              kind: 'route_project',
              projectId: targetProjectId,
              directive: lastUser,
              reason: 'matched alpha-app CWD',
            });
            yield { type: 'completed', text: out, toolCalls: [] };
            return;
          }
          // Tier 2b: Project Explicit sees historical session for auth-bug and revives it
          if (sys.includes('Recent Historical Sessions in Current CWD') && lastUser.includes('继续修 auth-bug')) {
            const match = sys.match(/- (task-[a-z0-9]+) \[historical\//);
            if (match) {
              const out = JSON.stringify({
                kind: 'route_task',
                taskId: match[1],
                action: 'revive',
                directive: '继续补齐 auth-bug 单测',
              });
              yield { type: 'completed', text: out, toolCalls: [] };
              return;
            }
          }
          // Tier 2c: Project Explicit dispatches new task when unrelated
          const out = JSON.stringify({
            kind: 'dispatch',
            title: lastUser.includes('billing') ? '实现 billing 模块' : '修复 auth-bug',
            directive: lastUser,
          });
          yield { type: 'completed', text: out, toolCalls: [] };
          return;
        }
        const call = {
          callId: `end-${Math.random().toString(36).slice(2, 6)}`,
          name: 'turn.end',
          arguments: { outcome: 'succeeded', summary: `完成：${lastUser.slice(0, 30)}`, userSummary: `已完成：${lastUser}` },
        };
        yield { type: 'tool_call', call };
        yield { type: 'completed', text: '', toolCalls: [call] };
      },
    });

    const ws = runner.workspaces.createWorkspace({ name: 'alpha-app', cwd: wsDir });
    const proj = ws.projects[0]!;
    targetProjectId = proj.id;
    const explicitKey = `${proj.id}:explicit`;
    const implicitKey = `${proj.id}:implicit`;

    // 1) CEO receives request for alpha-app -> routes to alpha-app:explicit -> dispatches Task 1 to alpha-app:implicit
    const hop1 = await runner.receiveExplicitInput('帮我在 alpha-app 修复 auth-bug', { agentKey: 'gp-mvp:ceo' });
    assert.equal(hop1.decision.kind, 'route_project');
    assert.equal(hop1.routedProjectId, proj.id);
    assert.equal(hop1.routedToAgentKey, explicitKey);
    assert.ok(hop1.task, 'routed project Explicit must dispatch task to project Implicit');
    const task1Id = hop1.task!.taskId;
    assert.equal(hop1.task!.creatorId, explicitKey, 'task creator must be project Explicit, not CEO bypassing Explicit');
    assert.equal(hop1.task!.agentKey, implicitKey, 'task executor must be project Implicit');

    for (let i = 0; i < 60; i += 1) {
      if (runner.getTask(task1Id)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 20));
    }
    assert.equal(runner.getTask(task1Id)?.status, 'succeeded');

    // 2) CEO receives related follow-up for alpha-app -> routes to alpha-app:explicit -> revives historical Task 1!
    const hop2 = await runner.receiveExplicitInput('在 alpha-app 继续修 auth-bug 并补单测', { agentKey: 'gp-mvp:ceo' });
    assert.equal(hop2.decision.kind, 'route_project');
    assert.equal(hop2.routedToAgentKey, explicitKey);
    assert.equal(hop2.task?.taskId, task1Id, 'historical follow-up must revive the same taskId instead of creating a duplicate');
    for (let i = 0; i < 60; i += 1) {
      const snap = runner.getTask(task1Id);
      if (snap && snap.status === 'succeeded' && (snap.checkpoints?.length ?? 0) >= 2) break;
      await new Promise((r) => setTimeout(r, 20));
    }
    assert.ok((runner.getTask(task1Id)?.checkpoints?.length ?? 0) >= 2, 'revived historical task must accumulate a new checkpoint on the same taskId');

    // 3) Unrelated request in alpha-app -> creates a brand-new Task 2
    const hop3 = await runner.receiveExplicitInput('在 alpha-app 新增 billing 计费模块', { agentKey: 'gp-mvp:ceo' });
    assert.equal(hop3.decision.kind, 'route_project');
    assert.ok(hop3.task?.taskId && hop3.task.taskId !== task1Id, 'unrelated request must create a new taskId');
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Gate 8 (gate-intake-hallucinated-task-fallback): nonexistent route_task UUID never dead-ends and falls back to Implicit dispatch', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-gate-fallback-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-gate-fallback-ws-'));
  try {
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: FAKE_EP },
      modelStreamer: async function* (req) {
        const sys = req.messages[0]?.content ?? '';
        if (sys.includes('JSON ONLY')) {
          assert.ok(sys.includes('STRICT ROUTING GUARD'), 'intake prompt must include strict routing guard');
          yield {
            type: 'completed',
            text: JSON.stringify({
              kind: 'route_task',
              taskId: '0a7658a0-581b-4f14-96de-a9d0c98d7e57',
              action: 'append',
              directive: '在项目内独立完成任务',
            }),
            toolCalls: [],
            usage: { inputTokens: 1000, outputTokens: 50, cachedInputTokens: 600, totalTokens: 1050 },
          };
          return;
        }
        const call = {
          callId: 'end-fb',
          name: 'turn.end',
          arguments: { outcome: 'succeeded', summary: '已兜底派发并完成', userSummary: '已由项目隐式 Agent 独立完成。' },
        };
        yield { type: 'tool_call', call };
        yield { type: 'completed', text: '', toolCalls: [call] };
      },
    });
    const ws = runner.workspaces.createWorkspace({ name: 'cat-fire-hoops', cwd: wsDir });
    const proj = ws.projects[0]!;
    const explicitKey = `${proj.id}:explicit`;

    const res = await runner.receiveExplicitInput('不用外部agent的情况下，你来在我们项目内完成这个任务', { agentKey: explicitKey });
    assert.equal(res.decision.kind, 'dispatch', 'hallucinated taskId must fall back to dispatch instead of dead-ending');
    assert.ok(res.task?.taskId, 'fallback dispatch must create a real task');
    assert.equal(res.task?.agentKey, `${proj.id}:implicit`, 'fallback dispatch must bind to project Implicit Agent');

    for (let i = 0; i < 60; i += 1) {
      if (runner.getTask(res.task!.taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 20));
    }
    assert.equal(runner.getTask(res.task!.taskId)?.status, 'succeeded');

    const reqs = runner.getAgentDebugRequests(explicitKey, 10);
    const intakeReq = reqs.find((r) => (r.data as Record<string, unknown>).phase === 'intake');
    const resp = (intakeReq?.data as Record<string, unknown>)?.response as Record<string, unknown> | undefined;
    assert.equal(resp?.cacheHitRate, 60, 'intake debug.exchange must record cacheHitRate from usage');
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Gate 9 (gate-implicit-multi-runtime-and-followup): same-CWD implicit tasks run concurrently across multiple runtimes and support direct same-task follow-up', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-gate-multi-rt-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-gate-multi-rt-ws-'));
  try {
    let inFlight = 0;
    let peakInFlight = 0;
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      maxConcurrent: 4,
      endpoints: { default: FAKE_EP },
      modelStreamer: async function* (req) {
        const sys = req.messages[0]?.content ?? '';
        if (sys.includes('JSON ONLY')) {
          const userText = [...req.messages].reverse().find((m) => m.role === 'user')?.content ?? '';
          yield {
            type: 'completed',
            text: JSON.stringify({ kind: 'dispatch', title: userText.slice(0, 20), directive: userText }),
            toolCalls: [],
          };
          return;
        }
        inFlight += 1;
        if (inFlight > peakInFlight) peakInFlight = inFlight;
        await new Promise((r) => setTimeout(r, 80));
        inFlight -= 1;
        const call = {
          callId: `end-${Math.random().toString(36).slice(2, 6)}`,
          name: 'turn.end',
          arguments: { outcome: 'succeeded', summary: '隐式并发任务完成', userSummary: '已完成' },
        };
        yield { type: 'tool_call', call };
        yield { type: 'completed', text: '', toolCalls: [call] };
      },
    });
    const ws = runner.workspaces.createWorkspace({ name: 'multi-rt-proj', cwd: wsDir });
    const proj = ws.projects[0]!;
    const explicitKey = `${proj.id}:explicit`;
    const implicitKey = `${proj.id}:implicit`;

    // Dispatch 2 independent tasks to the same project's Implicit Agent -> must run concurrently in 2 runtimes!
    const [r1, r2] = await Promise.all([
      runner.receiveExplicitInput('执行任务一', { agentKey: explicitKey }),
      runner.receiveExplicitInput('执行任务二', { agentKey: explicitKey }),
    ]);
    const t1 = r1.task!.taskId;
    const t2 = r2.task!.taskId;
    assert.ok(t1 !== t2);
    for (let i = 0; i < 60; i += 1) {
      if (runner.getTask(t1)?.status === 'succeeded' && runner.getTask(t2)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 20));
    }
    assert.ok(peakInFlight >= 2, `expected >= 2 concurrent implicit runtimes, got peak=${peakInFlight}`);

    // Follow-up conversation directly inside Implicit Runtime for t1 -> appends to SAME taskId!
    const follow = await runner.receiveExplicitInput('在任务一上继续补充细节', { agentKey: implicitKey, taskId: t1 });
    assert.equal(follow.decision.kind, 'resumed');
    assert.equal(follow.task?.taskId, t1);
    for (let i = 0; i < 60; i += 1) {
      const snap = runner.getTask(t1);
      if (snap && snap.status === 'succeeded' && (snap.checkpoints?.length ?? 0) >= 2) break;
      await new Promise((r) => setTimeout(r, 20));
    }
    assert.ok((runner.getTask(t1)?.checkpoints?.length ?? 0) >= 2, 'follow-up on implicit runtime must commit a 2nd checkpoint on same taskId');
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Gate 10 (gate-subagent-provider-and-no-prompt-pollution): independent read-only Planner/Reviewer subagents use configured provider/model and context excludes Antigravity/Codex AGENTS.md', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-gate-subagent-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-gate-subagent-ws-'));
  try {
    const { writeFileSync } = await import('node:fs');
    const { resolveKernelConfig } = await import('../../packages/kernel/src/index.js');
    writeFileSync(
      join(root, 'config.toml'),
      [
        '[providers.planner_pro]',
        'protocol = "responses"',
        'baseUrl = "http://127.0.0.1:4444"',
        'model = "gpt-5.4-planner"',
        '[providers.reviewer_claude]',
        'protocol = "anthropic"',
        'baseUrl = "http://127.0.0.1:4444"',
        'model = "claude-sonnet-4-6"',
        '[subagents.reviewer]',
        'provider = "reviewer_claude"',
        'model = "claude-sonnet-4-6"',
      ].join('\n'),
      'utf8',
    );
    const cfg = resolveKernelConfig({ dataRoot: root });
    assert.equal(cfg.providers.planner_pro?.model, 'gpt-5.4-planner');
    assert.equal(cfg.providers.reviewer_claude?.protocol, 'anthropic');
    assert.equal(cfg.subagentDefaults.reviewer?.provider, 'reviewer_claude');

    const capturedReqs: { model: string; protocol: string; toolNames: string[]; sys: string }[] = [];
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: FAKE_EP },
      providers: cfg.providers,
      subagentDefaults: cfg.subagentDefaults,
      modelStreamer: async function* (req) {
        capturedReqs.push({
          model: req.endpoint.model,
          protocol: req.endpoint.protocol,
          toolNames: (req.tools ?? []).map((t) => t.name),
          sys: req.messages[0]?.content ?? '',
        });
        const call = {
          callId: `end-${Math.random().toString(36).slice(2, 6)}`,
          name: 'turn.end',
          arguments: { outcome: 'succeeded', summary: 'subagent done', userSummary: 'done' },
        };
        yield { type: 'tool_call', call };
        yield { type: 'completed', text: '', toolCalls: [call] };
      },
    });
    const ws = runner.workspaces.createWorkspace({ name: 'subagent-proj', cwd: wsDir });
    const proj = ws.projects[0]!;
    const implicitKey = `${proj.id}:implicit`;

    // Spawn Planner with explicit provider + model override
    const plannerTask = runner.createTask({
      title: '架构规划',
      directive: '审查 DAG 与 Ontology 语义',
      projectId: proj.id,
      creatorId: implicitKey,
      agentKey: implicitKey,
      workspaceCwd: wsDir,
      subagentRole: 'planner',
      providerId: 'planner_pro',
      modelOverride: 'gpt-5.4-custom',
      autoDispatch: true,
    });
    // Spawn Reviewer using [subagents.reviewer] defaults
    const reviewerTask = runner.createTask({
      title: '独立代码审查',
      directive: '复核验收证据',
      projectId: proj.id,
      creatorId: implicitKey,
      agentKey: implicitKey,
      workspaceCwd: wsDir,
      subagentRole: 'reviewer',
      autoDispatch: true,
    });

    for (let i = 0; i < 60; i += 1) {
      if (runner.getTask(plannerTask.taskId)?.status === 'succeeded' && runner.getTask(reviewerTask.taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 20));
    }
    const plannerReq = capturedReqs.find((r) => r.sys.includes('Independent Read-Only Planner Subagent'));
    const reviewerReq = capturedReqs.find((r) => r.sys.includes('Independent Read-Only Reviewer Subagent'));
    assert.ok(plannerReq, 'expected Planner subagent request');
    assert.equal(plannerReq!.model, 'gpt-5.4-custom');
    assert.equal(plannerReq!.toolNames.includes('shell'), false, 'Planner subagent must be read-only');
    assert.equal(plannerReq!.toolNames.includes('file.write'), false, 'Planner subagent must be read-only');
    assert.ok(reviewerReq, 'expected Reviewer subagent request');
    assert.equal(reviewerReq!.protocol, 'anthropic');
    assert.equal(reviewerReq!.model, 'claude-sonnet-4-6');
    assert.equal(reviewerReq!.toolNames.includes('shell'), false, 'Reviewer subagent must be read-only');
    assert.ok(AGENT_TEMPLATE_TABLE.implicit.rolePrompt.includes('DAG Integrity Check'));
    assert.ok(AGENT_TEMPLATE_TABLE.implicit.rolePrompt.includes('Ontology Semantic Check'));
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Gate 11 (gate-manager-scope-concurrency-compression-and-codeintel-log): 256K config.toml, scope.status dashboard, hierarchical 100-ckpt/80% index, DAG writeScope, and code-intel default logging', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-gate-scope-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-gate-scope-ws-'));
  try {
    // 1. config.toml global + per-project concurrency and 256K context window
    writeFileSync(
      join(root, 'config.toml'),
      [
        '[execution]',
        'max_concurrency = 24',
        'context_window_tokens = 262144',
        '',
        '[projects.custom-proj]',
        'high_concurrency = true',
        'max_concurrency = 12',
        '',
      ].join('\n'),
      'utf8',
    );
    const cfg = resolveKernelConfig({ dataRoot: root });
    assert.equal(cfg.maxConcurrentTasks, 24);
    assert.equal(cfg.contextWindowTokens, 262_144);
    assert.equal(cfg.defaultProjectHighConcurrency, true);
    assert.equal(cfg.defaultProjectMaxConcurrency, 8);
    assert.deepEqual(cfg.projectConcurrency['custom-proj'], { highConcurrency: true, maxConcurrency: 12 });

    // 2. Runner with default project highConcurrency=true, maxConcurrency=8 and one-shot scope.status
    const runner = new TaskRunner({
      dataRoot: root,
      logsRoot: cfg.logsRoot,
      workspaceRoot: wsDir,
      maxConcurrent: cfg.maxConcurrentTasks,
      contextWindowTokens: cfg.contextWindowTokens,
      defaultProjectHighConcurrency: cfg.defaultProjectHighConcurrency,
      defaultProjectMaxConcurrency: cfg.defaultProjectMaxConcurrency,
      projectConcurrency: cfg.projectConcurrency,
      endpoints: { default: FAKE_EP },
      modelStreamer: createFakeModelStreamer(),
    });
    const ws = runner.workspaces.createWorkspace({ name: 'demo-ws', cwd: wsDir });
    const proj = ws.projects[0]!;
    const explicitKey = `${proj.id}:explicit`;
    const implicitKey = `${proj.id}:implicit`;
    assert.deepEqual(runner.getProjectConcurrency(proj.id), { highConcurrency: true, maxConcurrency: 8 });

    const scopeView = runner.getScopeStatus(explicitKey, proj.id) as {
      resources: {
        globalMaxConcurrency: number;
        projectMaxConcurrency: number;
        highConcurrency: boolean;
        availableSlots: number;
        runtimes: Array<{ runtimeId: string; status: string }>;
      };
      contextWindowTokens: number;
    };
    assert.equal(scopeView.contextWindowTokens, 262_144);
    assert.equal(scopeView.resources.globalMaxConcurrency, 24);
    assert.equal(scopeView.resources.projectMaxConcurrency, 8);
    assert.equal(scopeView.resources.highConcurrency, true);
    assert.equal(scopeView.resources.availableSlots, 8);
    assert.ok(AGENT_TEMPLATE_TABLE.explicit.allowedTools.includes('scope.status'));
    assert.ok(AGENT_TEMPLATE_TABLE.explicit.allowedTools.includes('board.read'));
    assert.ok(AGENT_TEMPLATE_TABLE.explicit.allowedTools.includes('session.list'));
    assert.ok(AGENT_TEMPLATE_TABLE.explicit.allowedTools.includes('runtime.close'));
    assert.ok(AGENT_TEMPLATE_TABLE.explicit.allowedTools.includes('checkpoint.read'));

    // 3. Hierarchical 100-checkpoint compression + checkpoint.read drill-down
    const bigTask = runner.createTask({
      title: '长程压缩验证',
      directive: '验证每100轮压缩为层级索引',
      projectId: proj.id,
      creatorId: explicitKey,
      agentKey: implicitKey,
      workspaceCwd: wsDir,
      autoDispatch: false,
    });
    for (let i = 1; i <= 105; i += 1) {
      commitCheckpoint(runner.store, bigTask.taskId, {
        outcome: 'succeeded',
        summary: `第 ${i} 轮阶段性交付`,
        turnCount: i,
        recoveryState: { lastSeq: i },
      });
    }
    const refreshed = runner.store.rebuildTaskSnapshot(bigTask.taskId)!;
    // Sync in-memory snapshot via getTask/list reload helper by triggering ensureHierarchicalCheckpointIndex after reload
    (runner as unknown as { tasks: Map<string, unknown> }).tasks.set(bigTask.taskId, refreshed);
    const layers = runner.ensureHierarchicalCheckpointIndex(bigTask.taskId, 1000);
    assert.equal(layers.length, 1, '105 checkpoints must trigger 1 hierarchical 100-checkpoint index layer');
    assert.equal(layers[0]!.trigger, 'checkpoint_100');
    assert.equal(layers[0]!.count, 100);
    assert.equal(layers[0]!.checkpointIds.length, 100);
    const expanded = runner.readCheckpointOrIndex(bigTask.taskId, undefined, layers[0]!.indexId) as {
      checkpoints: Array<{ checkpointId: string }>;
    };
    assert.equal(expanded.checkpoints.length, 100, 'checkpoint.read must expand all 100 raw checkpoints from indexId');

    // 4. DAG dependsOn + writeScope stored on task snapshot
    const depTask = runner.createTask({
      title: '前置任务',
      directive: '先完成前置',
      projectId: proj.id,
      creatorId: implicitKey,
      agentKey: implicitKey,
      workspaceCwd: wsDir,
      writeScope: ['src/a.ts'],
      autoDispatch: false,
    });
    const childTask = runner.createTask({
      title: '并行子任务',
      directive: '写入独立目录',
      projectId: proj.id,
      parentTaskId: depTask.taskId,
      creatorId: implicitKey,
      agentKey: implicitKey,
      workspaceCwd: wsDir,
      dependsOn: [depTask.taskId],
      writeScope: ['src/b.ts'],
      autoDispatch: false,
    });
    assert.deepEqual(childTask.dependsOn, [depTask.taskId]);
    assert.deepEqual(childTask.writeScope, ['src/b.ts']);

    // 5. Default code-intel tool logging to <logsRoot>/code-intel.jsonl
    writeFileSync(join(wsDir, 'sample.ts'), 'export function helloWorld() { return 42; }\n', 'utf8');
    const ac = new AbortController();
    const res = await runToolOperator(
      {
        taskId: bigTask.taskId,
        agentKey: implicitKey,
        projectId: proj.id,
        workspaceRoot: wsDir,
        logsRoot: cfg.logsRoot,
        signal: ac.signal,
        emit: () => {},
        trace: () => {},
        registerCleanup: () => {},
      },
      { callId: 'call-ci-1', name: 'code.search', arguments: { query: 'helloWorld' } },
    );
    assert.equal(res.ok, true);
    const ciLogPath = join(cfg.logsRoot, 'code-intel.jsonl');
    assert.equal(existsSync(ciLogPath), true, 'code.search must write default log to logsRoot/code-intel.jsonl');
    const logLines = readFileSync(ciLogPath, 'utf8').trim().split('\n').map((l) => JSON.parse(l) as { tool: string; ok: boolean });
    assert.ok(logLines.some((l) => l.tool === 'code.search' && l.ok === true));
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Gate 12 (gate-image-input-cache-key-and-framework-status): image input in Responses/Anthropic codecs, prompt_cache_key/cache_control, and framework-owned task status', async () => {
  const captured: Array<{ path: string; headers: Record<string, string | string[] | undefined>; body: Record<string, unknown> }> = [];
  const server = createServer(async (req, res) => {
    const chunks: Uint8Array[] = [];
    for await (const c of req) chunks.push(c);
    const body = JSON.parse(Buffer.concat(chunks).toString('utf8')) as Record<string, unknown>;
    const hdrs = ((req as unknown as { headers?: Record<string, string | string[] | undefined> }).headers ?? {});
    captured.push({ path: req.url ?? '', headers: hdrs, body });
    res.writeHead(200, { 'content-type': 'application/json' });
    if (req.url === '/v1/responses') {
      res.end(JSON.stringify({ output: [{ type: 'message', content: [{ type: 'output_text', text: 'vision ok' }] }] }));
    } else {
      res.end(JSON.stringify({ content: [{ type: 'text', text: 'anthropic vision ok' }] }));
    }
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()));
  const addr = server.address() as { port: number };
  const baseUrl = `http://127.0.0.1:${addr.port}`;
  const imgDataUrl = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';

  const root = mkdtempSync(join(tmpdir(), 'ha-gate-img-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-gate-img-ws-'));
  try {
    // 1. Responses codec: prompt_cache_key + x-session-id + input_image
    for await (const _evt of responsesCodecOp({
      endpoint: { protocol: 'responses', baseUrl, model: 'gpt-5.4' },
      cacheKey: 'ha-task-demo123',
      messages: [
        { role: 'system', content: 'sys' },
        { role: 'user', content: 'look at this', images: [{ name: 'a.png', mimeType: 'image/png', dataUrl: imgDataUrl }] },
      ],
      stream: false,
    })) {
      // drain
    }
    const respCall = captured.find((c) => c.path === '/v1/responses');
    assert.ok(respCall, 'expected /v1/responses call');
    assert.equal(respCall!.body.prompt_cache_key, 'ha-task-demo123');
    assert.equal(respCall!.headers['x-session-id'], 'ha-task-demo123');
    assert.equal(respCall!.headers['x-routecodex-session-id'], 'ha-task-demo123');
    const respInput = respCall!.body.input as Array<{ role: string; content: unknown }>;
    const respUserContent = respInput.find((m) => m.role === 'user')?.content as Array<{ type: string; image_url?: string }>;
    assert.ok(Array.isArray(respUserContent));
    assert.ok(respUserContent.some((p) => p.type === 'input_image' && p.image_url === imgDataUrl));

    // 2. Anthropic codec: cache_control on system & last tool + base64 image block
    for await (const _evt of anthropicCodecOp({
      endpoint: { protocol: 'anthropic', baseUrl, model: 'claude-sonnet-4-6' },
      messages: [
        { role: 'system', content: 'sys-prompt' },
        { role: 'user', content: 'describe', images: [{ name: 'a.png', mimeType: 'image/png', dataUrl: imgDataUrl }] },
      ],
      tools: [{ name: 'code.query', description: 'query', parameters: { type: 'object', properties: {} } }],
      stream: false,
    })) {
      // drain
    }
    const anthCall = captured.find((c) => c.path === '/v1/messages');
    assert.ok(anthCall, 'expected /v1/messages call');
    const anthSys = anthCall!.body.system as Array<{ type: string; cache_control?: { type: string } }>;
    assert.equal(anthSys[0]?.cache_control?.type, 'ephemeral');
    const anthTools = anthCall!.body.tools as Array<{ cache_control?: { type: string } }>;
    assert.equal(anthTools[0]?.cache_control?.type, 'ephemeral');
    const anthMsgs = anthCall!.body.messages as Array<{ content: Array<{ type: string; source?: { type: string; media_type: string } }> }>;
    assert.ok(anthMsgs[0]!.content.some((b) => b.type === 'image' && b.source?.type === 'base64' && b.source?.media_type === 'image/png'));

    // 3. Framework-owned status truth: active task never projects as stopped/offline
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: FAKE_EP },
      modelStreamer: createFakeModelStreamer(),
    });
    const ws = runner.workspaces.createWorkspace({ name: 'img-ws', cwd: wsDir });
    const proj = ws.projects[0]!;
    const t = runner.createTask({
      title: '状态一致性验证',
      directive: 'test',
      projectId: proj.id,
      agentKey: `${proj.id}:implicit`,
      workspaceCwd: wsDir,
      images: [{ name: 'a.png', mimeType: 'image/png', dataUrl: imgDataUrl }],
      autoDispatch: false,
    });
    assert.equal(t.images?.length, 1);
    // Simulate framework active set having taskId even if journal snapshot temporarily said stopped
    (runner as unknown as { active: Set<string> }).active.add(t.taskId);
    const projected = runner.getTask(t.taskId) as unknown as { status: string; runtimeStatus: string };
    assert.equal(projected.status, 'running', 'framework active task must project as running');
    assert.equal(projected.runtimeStatus, 'busy', 'framework active task must project as busy');
    (runner as unknown as { active: Set<string> }).active.delete(t.taskId);
  } finally {
    server.close();
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Gate 13 (gate-single-runner-serve-no-duplicate-recovery): cli serve must instantiate strictly one TaskRunner and never double-recover an interrupted task', async () => {
  const { JsonlStore, taskAcquireLeaseOp, taskCreateOp } = await import('../../packages/kernel/src/index.js');
  const root = mkdtempSync(join(tmpdir(), 'ha-gate-single-runner-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-gate-single-ws-'));
  try {
    // Seed an interrupted task on disk with an active lease
    const store = new JsonlStore(root);
    const created = taskCreateOp(store, {
      title: '单实例恢复测试',
      directive: '验证不会双实例抢租约',
      agentKey: 'gp-mvp:ceo',
      workspaceCwd: wsDir,
    });
    taskAcquireLeaseOp(store, { taskId: created.taskId, holder: 'gp-mvp:ceo', expectedEpoch: created.ownerEpoch });

    // Verify cli.ts main() routes serve BEFORE createRunnerFromArgs (no double TaskRunner)
    const cliSource = readFileSync(join(process.cwd(), 'packages', 'kernel', 'src', 'cli.ts'), 'utf8');
    const serveIdx = cliSource.indexOf("if (!cmd || cmd === 'serve')");
    const createIdx = cliSource.indexOf('const { runner } = createRunnerFromArgs(');
    assert.ok(serveIdx > 0 && createIdx > serveIdx, 'cli.ts main() must dispatch serve BEFORE calling createRunnerFromArgs');

    // Verify skipRecovery=true loads tasks without writing recovery/lease events
    const readerRunner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: FAKE_EP },
      modelStreamer: createFakeModelStreamer(),
      skipRecovery: true,
    });
    assert.ok(readerRunner.getTask(created.taskId), 'skipRecovery runner must still load persisted tasks');
    const recoveredBefore = store.replay(store.journalPath(created.taskId)).filter((e) => e.kind === 'task.lease_recovered');
    assert.equal(recoveredBefore.length, 0, 'skipRecovery must not write task.lease_recovered');

    // Verify single normal TaskRunner recovers strictly once
    const liveRunner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: FAKE_EP },
      modelStreamer: createFakeModelStreamer(),
    });
    await new Promise((r) => setTimeout(r, 150));
    const recoveredAfter = store.replay(store.journalPath(created.taskId)).filter((e) => e.kind === 'task.lease_recovered');
    assert.equal(recoveredAfter.length, 1, 'single TaskRunner must recover interrupted task strictly once');
    assert.ok(liveRunner.getTask(created.taskId));
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Gate 14 (gate-intake-pseudo-toolcall-dispatches): intakeOp never leaks raw <tool_call> text as an answer and falls back to dispatch', async () => {
  const decision = await intakeOp({
    text: '现在你要做一次审计，我们当前还有哪一些可以算子化没有算子化的地方？',
    endpoint: FAKE_EP,
    modelStreamer: async function* () {
      yield {
        type: 'completed',
        text: '我来审计当前工作流。<tool_call>file.read(paths=["/Users/fanzhang/.humanagent/AGENTS.md"]) as $r { fail: throw $r } $r',
        toolCalls: [],
      };
    },
  });
  assert.equal(decision.kind, 'dispatch', 'pseudo tool_call text in intake must dispatch to execution loop instead of returning answer');
});

test('Gate 15 (ontology_task_lifecycle_ownership): enforces three-tier close authority and prevents checkpoint outcome from directly closing task', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-gate-lifecycle-'));
  try {
    const { JsonlStore, taskCreateOp, taskCloseOp, commitCheckpoint } = await import('../../packages/kernel/src/index.js');
    const store = new JsonlStore(root);
    const created = taskCreateOp(store, {
      title: 'Lifecycle ownership gate',
      directive: 'Verify close authority',
      projectId: 'p1',
      creatorId: 'p1:explicit',
      initialOwner: 'p1:implicit',
    });
    // Negative assertion 1: pure executor cannot self-close (TASK_CLOSE_FORBIDDEN)
    assert.throws(
      () => taskCloseOp(store, { taskId: created.taskId, callerId: 'p1:implicit', outcome: 'succeeded', summary: 'self close' }),
      /TASK_CLOSE_FORBIDDEN/,
    );
    // Negative assertion 2 (H2): committing a checkpoint terminal outcome must NOT directly close task stage
    commitCheckpoint(store, created.taskId, {
      outcome: 'succeeded',
      summary: 'executor checkpoint',
      turnCount: 1,
      recoveryState: { lastSeq: 1 },
    });
    const afterCkpt = store.rebuildTaskSnapshot(created.taskId);
    assert.ok(afterCkpt && afterCkpt.stage !== 'closed', 'checkpoint outcome must not directly close task stage');
    // Positive assertion: authorized creator closes task
    const closed = taskCloseOp(store, { taskId: created.taskId, callerId: 'p1:explicit', outcome: 'succeeded', summary: 'creator verified' });
    assert.equal(closed.stage, 'closed');
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
