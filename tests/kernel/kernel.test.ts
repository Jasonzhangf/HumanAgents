import assert from 'node:assert/strict';
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import {
  AGENT_TEMPLATE_TABLE,
  analyzeTaskBlocker,
  CORE_TOOL_DEFINITIONS,
  createFakeModelStreamer,
  normalizeToolName,
  taskAcquireLeaseOp,
  taskCloseOp,
  taskCreateOp,
  taskHandoffOp,
  anthropicCodecOp,
  buildTaskContract,
  composeAgentSystemPrompt,
  createKernelHttpServer,
  detectDangerousShellCommand,
  ensureDefaultAgentsAndSkills,
  JsonlStore,
  loadWorkspaceContextFiles,
  resolveKernelConfig,
  resolveToolSemantic,
  responsesCodecOp,
  runToolOperator,
  sendAgentMessage,
  SHARED_AGENT_BASE_PROMPT,
  TaskRunner,
  type ModelEvent,
  type ModelRequest,
} from '../../packages/kernel/src/index.js';

test('JsonlStore tolerates truncated trailing crash line and rebuilds snapshot', () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-kernel-store-'));
  try {
    const store = new JsonlStore(root);
    const p = store.journalPath('t1');
    store.append(p, 'task.created', { title: 'Test', directive: 'Do work' });
    store.append(p, 'task.started', {});
    store.append(p, 'model.text', { text: 'hello ' });
    appendFileSync(p, '{"seq":4,"ts":"2026-11-30T00:00:00Z","kind":"corrupt', 'utf8');

    const rebuilt = new JsonlStore(root).rebuildTaskSnapshot('t1');
    assert.ok(rebuilt);
    assert.equal(rebuilt!.title, 'Test');
    assert.equal(rebuilt!.status, 'running');
    assert.equal(rebuilt!.output, 'hello ');
    assert.equal(rebuilt!.turnCount, 1);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('TaskRunner executes tool loop, commits checkpoint, and persists trace', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-kernel-run-'));
  const workspace = mkdtempSync(join(tmpdir(), 'ha-kernel-ws-'));
  try {
    let callCount = 0;
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: workspace,
      endpoints: { default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test' } },
      modelStreamer: async function* (req: ModelRequest): AsyncGenerator<ModelEvent> {
        callCount += 1;
        if (callCount === 1) {
          yield { type: 'tool_call', call: { callId: 'c1', name: 'file.write', arguments: { path: 'out.txt', content: 'abc' } } };
          yield { type: 'completed', text: '', toolCalls: [{ callId: 'c1', name: 'file.write', arguments: { path: 'out.txt', content: 'abc' } }] };
          return;
        }
        assert.equal(req.messages.at(-1)?.role, 'tool');
        assert.equal(req.messages.at(-1)?.content, 'wrote out.txt');
        yield { type: 'text_delta', delta: 'done' };
        yield { type: 'completed', text: 'done', toolCalls: [] };
      },
    });
    const created = runner.createTask({ title: 'Write file', directive: 'Write out.txt' });
    for (let i = 0; i < 40; i++) {
      if (runner.getTask(created.taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 10));
    }
    const snap = runner.getTask(created.taskId)!;
    assert.equal(snap.status, 'succeeded');
    assert.equal(snap.output, 'done');
    assert.equal(snap.checkpoint?.outcome, 'succeeded');
    assert.equal(readFileSync(join(workspace, 'out.txt'), 'utf8'), 'abc');
    const traceEntries = runner.readTrace(created.taskId);
    assert.ok(traceEntries.length >= 2);
    assert.equal(traceEntries.some((e) => e.kind === 'model.request' || e.kind === 'model.delta'), false);
    const steps = runner.getTaskSteps(created.taskId);
    assert.equal(steps.some((s) => s.title === '发出请求等待响应'), false);
    assert.ok(steps.some((s) => s.title === '写入文件' && s.status === 'done' && typeof s.durationMs === 'number'));
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(workspace, { recursive: true, force: true });
  }
});

test('TaskRunner retries transient errors up to 10 times and stops cleanly with ResourceScope cleanup', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-kernel-retry-'));
  const workspace = mkdtempSync(join(tmpdir(), 'ha-kernel-ws2-'));
  try {
    let attempts = 0;
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: workspace,
      retryBaseDelayMs: 5,
      endpoints: { default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test' } },
      modelStreamer: async function* (): AsyncGenerator<ModelEvent> {
        attempts += 1;
        if (attempts <= 3) {
          yield { type: 'error', code: 'provider.503', message: 'unavailable', retryable: true };
          return;
        }
        yield { type: 'completed', text: 'recovered', toolCalls: [] };
      },
    });
    const t = runner.createTask({ title: 'Retry task', directive: 'Retry' });
    for (let i = 0; i < 50; i++) {
      if (runner.getTask(t.taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 10));
    }
    assert.equal(runner.getTask(t.taskId)?.status, 'succeeded');
    assert.equal(runner.getTask(t.taskId)?.retryCount, 3);

    // Stop test
    const runner2 = new TaskRunner({
      dataRoot: root,
      workspaceRoot: workspace,
      endpoints: { default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test' } },
      modelStreamer: async function* (req): AsyncGenerator<ModelEvent> {
        await new Promise((_, reject) => {
          req.signal?.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')));
        });
        yield { type: 'completed', text: '', toolCalls: [] };
      },
    });
    const t2 = runner2.createTask({ title: 'Stop task', directive: 'Hang' });
    await new Promise((r) => setTimeout(r, 20));
    const stopped = await runner2.stop(t2.taskId, 'user-cancel');
    assert.equal(stopped.status, 'stopped');
    assert.equal(stopped.checkpoint?.outcome, 'stopped');
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(workspace, { recursive: true, force: true });
  }
});

test('responsesCodecOp and anthropicCodecOp stream independently over HTTP', async () => {
  const srv = createServer((req, res) => {
    res.writeHead(200, { 'content-type': 'text/event-stream' });
    if (req.url === '/v1/responses') {
      res.end('data: {"type":"response.output_text.delta","delta":"hi-resp"}\n\ndata: {"type":"response.output_item.done","item":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"hi-resp"}]}}\n\ndata: [DONE]\n\n');
    } else if (req.url === '/nodelta/v1/responses') {
      res.end('data: {"type":"response.output_item.done","item":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"hi-nodelta"}]}}\n\ndata: [DONE]\n\n');
    } else if (req.url === '/v1/messages') {
      res.end('data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi-anth"}}\n\ndata: [DONE]\n\n');
    } else {
      res.end();
    }
  });
  await new Promise<void>((r) => srv.listen(0, '127.0.0.1', r));
  const addr = srv.address() as { port: number };
  const baseUrl = `http://127.0.0.1:${addr.port}`;
  try {
    let respText = '';
    for await (const e of responsesCodecOp({
      endpoint: { protocol: 'responses', baseUrl, model: 'gpt-5' },
      messages: [{ role: 'user', content: 'hi' }],
    })) {
      if (e.type === 'text_delta') respText += e.delta;
    }
    assert.equal(respText, 'hi-resp');

    let noDeltaText = '';
    for await (const e of responsesCodecOp({
      endpoint: { protocol: 'responses', baseUrl: `${baseUrl}/nodelta`, model: 'gpt-5' },
      messages: [{ role: 'user', content: 'hi' }],
    })) {
      if (e.type === 'text_delta') noDeltaText += e.delta;
    }
    assert.equal(noDeltaText, 'hi-nodelta');

    let anthText = '';
    for await (const e of anthropicCodecOp({
      endpoint: { protocol: 'anthropic', baseUrl, model: 'claude' },
      messages: [{ role: 'user', content: 'hi' }],
    })) {
      if (e.type === 'text_delta') anthText += e.delta;
    }
    assert.equal(anthText, 'hi-anth');
  } finally {
    srv.close();
  }
});

test('Kernel HTTP router creates, lists, and stops tasks', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-kernel-http-'));
  const workspace = mkdtempSync(join(tmpdir(), 'ha-kernel-ws3-'));
  const runner = new TaskRunner({
    dataRoot: root,
    workspaceRoot: workspace,
    endpoints: { default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test' } },
    modelStreamer: async function* (): AsyncGenerator<ModelEvent> {
      yield { type: 'completed', text: 'http-ok', toolCalls: [] };
    },
  });
  const srv = createKernelHttpServer(runner);
  await new Promise<void>((r) => srv.listen(0, '127.0.0.1', r));
  const addr = srv.address() as { port: number };
  const base = `http://127.0.0.1:${addr.port}`;
  try {
    const created = await fetch(`${base}/api/tasks`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ title: 'HTTP Task', directive: 'Run over HTTP' }),
    }).then((r) => r.json() as Promise<{ task: { taskId: string } }>);
    assert.ok(created.task.taskId);
    const list = await fetch(`${base}/api/tasks`).then((r) => r.json() as Promise<{ tasks: unknown[] }>);
    assert.equal(list.tasks.length, 1);

    const status = await fetch(`${base}/api/dashboard`).then((r) => r.json() as Promise<{ ok: boolean; tasks: unknown[] }>);
    assert.equal(status.ok, true);
    assert.equal(status.tasks.length, 1);

    const qa = await runner.receiveExplicitInput('What is 2+2?');
    assert.equal(qa.decision.kind, 'answer');

    const explicitRes = await fetch(`${base}/api/explicit/inputs`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ input: 'Build the dashboard' }),
    }).then((r) => r.json() as Promise<{ decision: { kind: string } }>);
    assert.equal(explicitRes.decision.kind, 'dispatch');
  } finally {
    srv.close();
    rmSync(root, { recursive: true, force: true });
    rmSync(workspace, { recursive: true, force: true });
  }
});

test('TaskRunner auto-recovers interrupted running tasks with tool history on restart', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-kernel-crash-'));
  const workspace = mkdtempSync(join(tmpdir(), 'ha-kernel-ws-crash-'));
  try {
    const store = new JsonlStore(root);
    const p = store.journalPath('t-crash');
    store.append(p, 'task.created', { title: 'Crash recovery', directive: 'Recover after restart' });
    store.append(p, 'task.queued', {});
    store.append(p, 'task.started', {});
    store.append(p, 'tool.call', { callId: 'c1', name: 'file.write', arguments: { path: 'a.txt', content: '1' } });
    store.append(p, 'tool.result', { callId: 'c1', name: 'file.write', ok: true, output: 'wrote a.txt' });

    const recovered = new TaskRunner({
      dataRoot: root,
      workspaceRoot: workspace,
      endpoints: { default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test' } },
      modelStreamer: async function* (req): AsyncGenerator<ModelEvent> {
        const hasToolResult = req.messages.some((m) => m.role === 'tool' && m.content === 'wrote a.txt');
        assert.equal(hasToolResult, true);
        yield { type: 'completed', text: 'recovered-after-crash', toolCalls: [] };
      },
    });
    for (let i = 0; i < 40; i++) {
      if (recovered.getTask('t-crash')?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 10));
    }
    const snap = recovered.getTask('t-crash')!;
    assert.equal(snap.status, 'succeeded');
    assert.equal(snap.output, 'recovered-after-crash');
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(workspace, { recursive: true, force: true });
  }
});

test('turn.end supports compressed checkpoint, rollback with failedAttempt memory, tool semantics, and PM contract', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-kernel-rb-'));
  const workspace = mkdtempSync(join(tmpdir(), 'ha-kernel-ws-rb-'));
  try {
    let turn = 0;
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: workspace,
      endpoints: { default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test' } },
      modelStreamer: async function* (req: ModelRequest): AsyncGenerator<ModelEvent> {
        const sys = req.messages.find((m) => m.role === 'system')?.content ?? '';
        if (sys.includes('Explicit Brain') || sys.includes('Convert the directive into')) {
          yield { type: 'completed', text: JSON.stringify({ kind: 'dispatch', title: 'Rollback Test', directive: 'Try and rollback once' }), toolCalls: [] };
          return;
        }
        turn += 1;
        if (turn === 1) {
          yield {
            type: 'tool_call',
            call: {
              callId: 'end-1',
              name: 'turn.end',
              arguments: {
                summary: 'bad approach at node-a',
                outcome: 'rollback',
                nodeId: 'node-a',
                rollback: { shouldRollback: true, targetNodeId: 'node-root', reason: 'wrong path' },
              },
            },
          };
          yield {
            type: 'completed',
            text: '',
            toolCalls: [{
              callId: 'end-1',
              name: 'turn.end',
              arguments: {
                summary: 'bad approach at node-a',
                outcome: 'rollback',
                nodeId: 'node-a',
                rollback: { shouldRollback: true, targetNodeId: 'node-root', reason: 'wrong path' },
              },
            }],
          };
          return;
        }
        assert.ok(sys.includes('Failed Attempt Memories'), 'second turn must receive failed attempt memory');
        assert.ok(sys.includes('wrong path'), 'second turn must receive rollback reason');
        yield {
          type: 'tool_call',
          call: {
            callId: 'end-2',
            name: 'turn.end',
            arguments: { summary: 'completed cleanly after rollback', outcome: 'succeeded', nodeId: 'node-final', keyFacts: ['fixed'] },
          },
        };
        yield {
          type: 'completed',
          text: 'done',
          toolCalls: [{
            callId: 'end-2',
            name: 'turn.end',
            arguments: { summary: 'completed cleanly after rollback', outcome: 'succeeded', nodeId: 'node-final', keyFacts: ['fixed'] },
          }],
        };
      },
    });

    const dispatched = await runner.receiveExplicitInput('Implement and verify feature');
    assert.ok(dispatched.task);
    const taskId = dispatched.task!.taskId;
    for (let i = 0; i < 40; i++) {
      if (runner.getTask(taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 10));
    }
    const snap = runner.getTask(taskId)!;
    assert.equal(snap.status, 'succeeded');
    assert.ok(snap.contract?.contractId.startsWith('contract-'));
    assert.equal(snap.failedAttempts?.length, 1);
    assert.equal(snap.failedAttempts?.[0]?.reason, 'wrong path');
    assert.equal(runner.getLatestCheckpoint(taskId)?.compressed?.summary, 'completed cleanly after rollback');

    const explicitSem = resolveToolSemantic({ name: 'file.write', semantic: { title: '自定义标题', action: '自定义动作' } });
    assert.equal(explicitSem.title, '自定义标题');
    const parsedSem = resolveToolSemantic({ name: 'file.write', arguments: { path: 'a.ts' }, ok: true });
    assert.equal(parsedSem.title, '写入文件');
    assert.equal(parsedSem.action, '写入 a.ts');

    const contract = buildTaskContract({ title: 'T', directive: 'D' });
    assert.ok(contract.acceptanceCriteria.length >= 1);
    const diag = analyzeTaskBlocker({ ...snap, status: 'blocked', error: { code: 'x', message: 'max tool rounds reached', retryable: false } });
    assert.equal(diag.action, 'rollback_and_retry');

    runner.store.append(runner.store.journalPath(snap.taskId), 'pm.diagnosis', { diagnosis: '工具循环未收敛', guidance: '请补充范围', action: 'escalate_to_user' });
    const withDiag = runner.store.rebuildTaskSnapshot(snap.taskId)!;
    assert.equal(withDiag.blockerDiagnosis?.diagnosis, '工具循环未收敛');
    assert.equal(withDiag.blockerDiagnosis?.guidance, '请补充范围');
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(workspace, { recursive: true, force: true });
  }
});

test('WorkspaceStore, comm permissions, and structured 5-layer Debug context work end-to-end', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-kernel-ws-store-'));
  const workspace = mkdtempSync(join(tmpdir(), 'ha-kernel-ws-dir-'));
  try {
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: workspace,
      endpoints: { default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test' } },
      modelStreamer: async function* (): AsyncGenerator<ModelEvent> {
        yield { type: 'completed', text: 'ws-ok', toolCalls: [] };
      },
    });
    const list = runner.workspaces.list();
    assert.ok(list.globalProjects.length >= 1);
    assert.equal(list.globalProjects[0]?.cwd, workspace);
    assert.equal(list.workspaces.length, 0);

    const createdWs = runner.workspaces.createWorkspace({ name: 'demo', cwd: workspace });
    const proj = runner.workspaces.createProject(createdWs.id, 'sub-proj');
    assert.equal(proj.agents.length, 3);
    // Newly created agents default to IDLE (online)
    assert.equal(proj.agents.every((a) => a.live === true && a.runtimeStatus === 'idle'), true);
    assert.equal(runner.getAgentRuntimeStatus(proj.agents[0]!.key), 'idle');

    // Stopping runtime transitions agent to OFFLINE; activating returns to IDLE
    const stopped = runner.workspaces.setAgentRuntime(proj.agents[0]!.key, 'sleep');
    assert.equal(stopped.live, false);
    assert.equal(runner.getAgentRuntimeStatus(proj.agents[0]!.key), 'offline');
    const activated = runner.workspaces.setAgentRuntime(proj.agents[0]!.key, 'activate');
    assert.equal(activated.live, true);
    assert.equal(runner.getAgentRuntimeStatus(proj.agents[0]!.key), 'idle');

    const sent = sendAgentMessage({
      store: runner.store,
      workspaces: runner.workspaces,
      fromAgentKey: `${proj.id}:explicit`,
      toAgentKey: `${proj.id}:implicit`,
      subject: 'dispatch',
      body: 'run step 1',
    });
    assert.equal(sent.ok, true);
    assert.equal(runner.workspaces.readInbox(`${proj.id}:implicit`).length, 1);

    assert.throws(() => {
      sendAgentMessage({
        store: runner.store,
        workspaces: runner.workspaces,
        fromAgentKey: `${proj.id}:implicit`,
        toAgentKey: 'gp-mvp:ceo',
        subject: 'bypass',
        body: 'nope',
      });
    }, /permission denied/);

    const task = runner.createTask({ title: 'Ctx task', directive: 'Inspect context layers', autoDispatch: false });
    const layers = runner.getStructuredContext(task.taskId);
    assert.equal(layers.length, 5);
    assert.deepEqual(layers.map((l) => l.order), [1, 2, 3, 4, 5]);
    assert.ok(layers.every((l) => l.bytes > 0));
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(workspace, { recursive: true, force: true });
  }
});

test('Checkpoint pruning on rollback, malformed tool JSON hint, auto blocker recovery, per-agent isolation, and patrol tick', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-kernel-gaps-'));
  const workspace = mkdtempSync(join(tmpdir(), 'ha-kernel-ws-gaps-'));
  try {
    // 1. Malformed tool JSON schema hint
    const badRes = await runToolOperator(
      { taskId: 't0', workspaceRoot: workspace, signal: new AbortController().signal, emit: () => ({ seq: 1, ts: '', kind: '', data: {} }), trace: () => ({ seq: 1, ts: '', kind: '', data: {} }), registerCleanup: () => {} },
      { callId: 'c-bad', name: 'file.write', arguments: { raw: '{bad json' } },
    );
    assert.equal(badRes.ok, false);
    assert.ok(badRes.output.includes('Expected JSON object matching schema'));

    // 2. Multi-checkpoint pruning on rollback
    const store = new JsonlStore(join(root, 'prune'));
    const jPath = store.journalPath('t-prune');
    store.append(jPath, 'task.created', { title: 'Prune', directive: 'Prune test' });
    store.append(jPath, 'checkpoint', { checkpointId: 'ckpt-1', nodeId: 'n1', outcome: 'succeeded', summary: 'ok1', turnCount: 1, recoveryState: { lastSeq: 2 } });
    store.append(jPath, 'checkpoint', { checkpointId: 'ckpt-2', nodeId: 'n2', outcome: 'blocked', summary: 'bad2', turnCount: 2, recoveryState: { lastSeq: 3 } });
    store.append(jPath, 'checkpoint', { checkpointId: 'ckpt-3', outcome: 'rollback', summary: 'rb', turnCount: 2, rollback: { shouldRollback: true, targetCheckpointId: 'ckpt-1', targetNodeId: 'n1', reason: 'bad2' }, recoveryState: { lastSeq: 4 } });
    const prunedSnap = store.rebuildTaskSnapshot('t-prune')!;
    assert.equal(prunedSnap.checkpoints?.length, 1);
    assert.equal(prunedSnap.checkpoints?.[0]?.checkpointId, 'ckpt-1');

    // 3. Auto blocker recovery + per-agent isolation + patrol tick
    let round = 0;
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: workspace,
      endpoints: { default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test' } },
      modelStreamer: async function* (req: ModelRequest): AsyncGenerator<ModelEvent> {
        const sys = req.messages.find((m) => m.role === 'system')?.content ?? '';
        if (sys.includes('Explicit Brain') || sys.includes('Convert the directive into')) {
          yield { type: 'completed', text: JSON.stringify({ kind: 'dispatch', title: 'AutoRecover', directive: 'Recover from max rounds' }), toolCalls: [] };
          return;
        }
        round += 1;
        if (round === 1) {
          yield { type: 'tool_call', call: { callId: 'r-1', name: 'turn.end', arguments: { outcome: 'blocked', summary: 'max tool rounds in turn 1' } } };
          yield { type: 'completed', text: '', toolCalls: [{ callId: 'r-1', name: 'turn.end', arguments: { outcome: 'blocked', summary: 'max tool rounds in turn 1' } }] };
          return;
        }
        assert.ok(sys.includes('Failed Attempt Memories'));
        if (round <= 26) {
          yield { type: 'tool_call', call: { callId: `r-${round}`, name: 'file.read', arguments: { path: 'missing.txt' } } };
          yield { type: 'completed', text: '', toolCalls: [{ callId: `r-${round}`, name: 'file.read', arguments: { path: 'missing.txt' } }] };
          return;
        }
        yield { type: 'completed', text: 'auto-recovered-ok', toolCalls: [] };
      },
    });

    const ws = runner.workspaces.createWorkspace({ name: 'gaps-ws', cwd: workspace });
    const implicitKey = `${ws.projects[0]!.id}:implicit`;
    assert.equal(runner.workspaces.list().workspaces.length, 1);
    assert.equal(runner.workspaces.list().globalProjects[0]?.cwd, workspace);
    assert.equal(runner.workspaces.findAgent(implicitKey)?.agent.live, true);
    assert.equal(runner.getAgentRuntimeStatus(implicitKey), 'idle');
    const res = await runner.receiveExplicitInput('Recover from max rounds', { agentKey: implicitKey });
    assert.equal(runner.workspaces.findAgent(implicitKey)?.agent.live, true);
    assert.ok(runner.readChatHistory(50, implicitKey).length >= 2);
    const taskId = res.task!.taskId;
    for (let i = 0; i < 60; i++) {
      if (runner.getTask(taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 15));
    }
    const finalSnap = runner.getTask(taskId)!;
    assert.equal(finalSnap.status, 'succeeded');
    assert.equal(finalSnap.autoRecoveryCount, 1);
    assert.equal(finalSnap.output, 'auto-recovered-ok');

    // 4. Patrol tick
    const wt = runner.createTask({ title: 'Waiting task', directive: 'Wait', autoDispatch: false });
    runner.store.append(runner.store.journalPath(wt.taskId), 'task.waiting', { question: 'Need info?' });
    runner['refresh'](wt.taskId);
    const triggered = runner.runPatrolTick(new Date(Date.now() + 120 * 60_000));
    assert.ok(triggered >= 1);
    assert.ok(runner.workspaces.readInbox(implicitKey).length >= 1);
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(workspace, { recursive: true, force: true });
  }
});

test('Control layout defaults CEO agentCwd to dataRoot and restores legacy sessions/<projectKey> workspaces', () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-kernel-layout-'));
  const existingWs = mkdtempSync(join(tmpdir(), 'ha-legacy-proj-'));
  try {
    const legacyDir = join(root, 'sessions', '-tmp-legacy-proj');
    mkdirSync(join(legacyDir, 'journal'), { recursive: true });
    writeFileSync(join(legacyDir, 'project.json'), JSON.stringify({
      schemaVersion: 1,
      projectKey: '-tmp-legacy-proj',
      workspaceCwd: existingWs,
      workspaceAlias: 'LegacyApp',
    }));
    const deadDir = join(root, 'sessions', '-tmp-dead-proj');
    mkdirSync(deadDir, { recursive: true });
    writeFileSync(join(deadDir, 'project.json'), JSON.stringify({
      schemaVersion: 1,
      projectKey: '-tmp-dead-proj',
      workspaceCwd: join(root, 'does-not-exist'),
    }));

    const cfg = resolveKernelConfig({ dataRoot: root });
    assert.equal(cfg.agentCwd, root);
    assert.equal(cfg.port, 10086);
    assert.equal(cfg.host, '127.0.0.1');
    assert.equal(cfg.providerMode, 'rcc');
    assert.equal(existsSync(join(root, 'internal.toml')), true);
    assert.equal(existsSync(join(root, 'logs')), true);
    assert.equal(existsSync(join(root, 'sessions')), true);

    writeFileSync(join(root, 'config.toml'), [
      '[serve]',
      'port = 19086',
      'host = "0.0.0.0"',
      '[provider]',
      'provider = "fake"',
      'baseUrl = "http://127.0.0.1:5555"',
      'model = "custom-model"',
      'protocol = "anthropic"',
      'timeoutMs = 45000',
      '[execution]',
      'maxConcurrentTasks = 2',
      '',
    ].join('\n'));
    const driven = resolveKernelConfig({ dataRoot: root });
    assert.equal(driven.port, 19086);
    assert.equal(driven.host, '0.0.0.0');
    assert.equal(driven.providerMode, 'fake');
    assert.equal(driven.defaultEndpoint.baseUrl, 'http://127.0.0.1:5555');
    assert.equal(driven.defaultEndpoint.model, 'custom-model');
    assert.equal(driven.defaultEndpoint.protocol, 'anthropic');
    assert.equal(driven.defaultEndpoint.timeoutMs, 45000);
    assert.equal(driven.maxConcurrentTasks, 2);

    const overridden = resolveKernelConfig({ dataRoot: root, port: 10086, provider: 'rcc', model: 'override-model' });
    assert.equal(overridden.port, 10086);
    assert.equal(overridden.providerMode, 'rcc');
    assert.equal(overridden.defaultEndpoint.model, 'override-model');

    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: cfg.agentCwd,
      endpoints: { default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test' } },
    });
    const reg = runner.workspaces.list();
    assert.equal(reg.globalProjects[0]?.cwd, root);
    assert.equal(reg.workspaces.length, 1);
    assert.equal(reg.workspaces[0]?.name, 'LegacyApp');
    assert.equal(reg.workspaces[0]?.cwd, existingWs);

    const created = runner.workspaces.createWorkspace({ name: 'NewProj', cwd: existingWs });
    assert.ok(created.id.startsWith('ws-'));
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(existingWs, { recursive: true, force: true });
  }
});

test('Shared AgentTemplate prompt composition and session/board/ticket local persistence survive restart', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-kernel-session-persist-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-ws-persist-'));
  try {
    for (const role of ['ceo', 'explicit', 'implicit', 'memory'] as const) {
      const prompt = composeAgentSystemPrompt(role, 'execution');
      assert.ok(prompt.includes(SHARED_AGENT_BASE_PROMPT));
    }
    assert.notEqual(composeAgentSystemPrompt('explicit', 'execution'), composeAgentSystemPrompt('implicit', 'execution'));

    const runner1 = new TaskRunner({
      dataRoot: root,
      workspaceRoot: root,
      sandbox: { mode: 'workspace-write', network: true, allowEnvKeys: [] },
      endpoints: { default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test' } },
      modelStreamer: async function* (): AsyncGenerator<ModelEvent> {
        yield { type: 'completed', text: JSON.stringify({ kind: 'answer', answer: 'persisted-ok' }), toolCalls: [] };
      },
    });
    const ws = runner1.workspaces.createWorkspace({ name: 'PersistApp', cwd: wsDir });
    const explicitKey = `${ws.projects[0]!.id}:explicit`;
    await runner1.receiveExplicitInput('hello?', { agentKey: explicitKey });
    runner1.workspaces.addBoardItem(explicitKey, '持久化待办');
    runner1.workspaces.addTicket(explicitKey, 'TK-PERSIST');

    const sessionFile = runner1.workspaces.sessionPath(explicitKey);
    assert.ok(sessionFile.includes(join('sessions', wsDir.replace(/[^a-zA-Z0-9._-]/g, '-'), 'agents', 'explicit', 'session.jsonl')));
    assert.equal(existsSync(sessionFile), true);

    const runner2 = new TaskRunner({
      dataRoot: root,
      workspaceRoot: root,
      sandbox: { mode: 'workspace-write', network: true, allowEnvKeys: [] },
      endpoints: { default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test' } },
    });
    const history = runner2.readChatHistory(50, explicitKey);
    assert.ok(history.length >= 2);
    const proj = runner2.workspaces.findAgent(explicitKey)!.project;
    assert.ok(proj.todos.includes('持久化待办'));
    assert.ok(proj.tickets.includes('TK-PERSIST'));
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Sandbox config and tool-ops enforce symlink containment, control protection, read-only, and Seatbelt bash confinement', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-sandbox-root-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-sandbox-ws-'));
  const outsideDir = mkdtempSync(join(tmpdir(), 'ha-sandbox-outside-'));
  try {
    writeFileSync(join(root, 'config.toml'), '[sandbox]\nmode = "read-only"\nnetwork = false\nallowEnvKeys = "CUSTOM_SAFE_VAR"\n');
    const roCfg = resolveKernelConfig({ dataRoot: root });
    assert.equal(roCfg.sandbox.mode, 'read-only');
    assert.equal(roCfg.sandbox.network, false);
    assert.deepEqual(roCfg.sandbox.allowEnvKeys, ['CUSTOM_SAFE_VAR']);

    const roRes = await runToolOperator(
      { taskId: 'sb-ro', workspaceRoot: wsDir, sandbox: roCfg.sandbox, signal: new AbortController().signal, emit: () => {}, trace: () => {}, registerCleanup: () => {} },
      { callId: 'c1', name: 'file.write', arguments: { path: 'a.txt', content: 'x' } },
    );
    assert.equal(roRes.ok, false);
    assert.match(roRes.output, /read-only/);

    // Symlink escape protection
    symlinkSync(outsideDir, join(wsDir, 'escape-link'));
    const symRes = await runToolOperator(
      { taskId: 'sb-sym', workspaceRoot: wsDir, sandbox: { mode: 'workspace-write', network: false, allowEnvKeys: [] }, signal: new AbortController().signal, emit: () => {}, trace: () => {}, registerCleanup: () => {} },
      { callId: 'c2', name: 'file.write', arguments: { path: 'escape-link/pwn.txt', content: 'x' } },
    );
    assert.equal(symRes.ok, false);
    assert.match(symRes.output, /SANDBOX_PATH_APPROVAL_REQUIRED/);

    // Control file protection
    const ctrlRes = await runToolOperator(
      { taskId: 'sb-ctrl', workspaceRoot: wsDir, sandbox: { mode: 'workspace-write', network: false, allowEnvKeys: [] }, signal: new AbortController().signal, emit: () => {}, trace: () => {}, registerCleanup: () => {} },
      { callId: 'c3', name: 'file.write', arguments: { path: 'internal.toml', content: 'hack' } },
    );
    assert.equal(ctrlRes.ok, false);
    assert.match(ctrlRes.output, /protects control file/);

    // Workspace-write bash.exec Seatbelt & env sanitization
    process.env.SECRET_SHOULD_NOT_LEAK = 'top-secret';
    const bashOk = await runToolOperator(
      { taskId: 'sb-bash-ok', workspaceRoot: wsDir, sandbox: { mode: 'workspace-write', network: false, allowEnvKeys: [] }, signal: new AbortController().signal, emit: () => {}, trace: () => {}, registerCleanup: () => {} },
      { callId: 'c4', name: 'bash.exec', arguments: { command: 'echo ok > inside.txt && echo "secret=$SECRET_SHOULD_NOT_LEAK"' } },
    );
    assert.equal(bashOk.ok, true);
    assert.match(bashOk.output, /secret=$/);
    assert.equal(readFileSync(join(wsDir, 'inside.txt'), 'utf8').trim(), 'ok');

    if (process.platform === 'darwin' && existsSync('/usr/bin/sandbox-exec')) {
      const outsideFile = join(outsideDir, 'blocked.txt');
      const bashDeny = await runToolOperator(
        { taskId: 'sb-bash-deny', workspaceRoot: wsDir, sandbox: { mode: 'workspace-write', network: false, allowEnvKeys: [] }, signal: new AbortController().signal, emit: () => {}, trace: () => {}, registerCleanup: () => {} },
        { callId: 'c5', name: 'bash.exec', arguments: { command: `touch ${outsideFile}` } },
      );
      assert.equal(bashDeny.ok, false);
      assert.equal(existsSync(outsideFile), false);
    }

    // CEO all-project scope + one-time path approval & persistence for workspace agents
    let step = 0;
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: root,
      sandbox: { mode: 'workspace-write', network: true, allowEnvKeys: [] },
      endpoints: { default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test' } },
      modelStreamer: async function* (req: ModelRequest): AsyncGenerator<ModelEvent> {
        step += 1;
        const targetOutside = join(outsideDir, 'approved.txt');
        if (step === 1) {
          yield { type: 'tool_call', call: { callId: 'p1', name: 'file.write', arguments: { path: targetOutside, content: 'granted-ok' } } };
          yield { type: 'completed', text: '', toolCalls: [{ callId: 'p1', name: 'file.write', arguments: { path: targetOutside, content: 'granted-ok' } }] };
          return;
        }
        if (step === 2) {
          yield { type: 'tool_call', call: { callId: 'p2', name: 'file.write', arguments: { path: targetOutside, content: 'granted-ok' } } };
          yield { type: 'completed', text: '', toolCalls: [{ callId: 'p2', name: 'file.write', arguments: { path: targetOutside, content: 'granted-ok' } }] };
          return;
        }
        assert.ok(req.messages.at(-1)?.content.includes('wrote'));
        yield { type: 'completed', text: 'path-granted-done', toolCalls: [] };
      },
    });
    const ws = runner.workspaces.createWorkspace({ name: 'ScopedApp', cwd: wsDir });
    assert.ok(runner.workspaces.getAllowedPathsForAgent('gp-mvp:ceo').some((p) => p.includes(wsDir)));
    const impKey = `${ws.projects[0]!.id}:implicit`;
    assert.deepEqual(runner.workspaces.getAllowedPathsForAgent(impKey), []);

    const t = runner.createTask({ title: 'Grant path', directive: 'Write outside', agentKey: impKey, workspaceCwd: wsDir });
    for (let i = 0; i < 60; i++) {
      if (runner.getTask(t.taskId)?.status === 'waiting') break;
      await new Promise((r) => setTimeout(r, 15));
    }
    assert.equal(runner.getTask(t.taskId)?.status, 'waiting');
    runner.appendInput(t.taskId, '允许');
    for (let i = 0; i < 60; i++) {
      if (runner.getTask(t.taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 15));
    }
    assert.equal(runner.getTask(t.taskId)?.status, 'succeeded');
    assert.equal(readFileSync(join(outsideDir, 'approved.txt'), 'utf8'), 'granted-ok');

    // Persisted across restart
    const runnerReloaded = new TaskRunner({
      dataRoot: root,
      workspaceRoot: root,
      sandbox: { mode: 'workspace-write', network: true, allowEnvKeys: [] },
      endpoints: { default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test' } },
    });
    assert.ok(runnerReloaded.workspaces.getAllowedPathsForAgent(impKey).some((p) => p.includes('approved.txt')));
  } finally {
    delete process.env.SECRET_SHOULD_NOT_LEAK;
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
    rmSync(outsideDir, { recursive: true, force: true });
  }
});

test('Session history + checkpoint context continuity, resume/start after stop, steering, and per-agent queue', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-ctx-resume-steer-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-ctx-ws-'));
  try {
    let sawHistoryInIntake = false;
    let sawPriorCkptInExec = false;
    let sawSteerInput = false;
    let firstStopResolved = false;

    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: root,
      sandbox: { mode: 'workspace-write', network: true, allowEnvKeys: [] },
      endpoints: { default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test' } },
      modelStreamer: async function* (req: ModelRequest): AsyncGenerator<ModelEvent> {
        const sys = req.messages.find((m) => m.role === 'system')?.content ?? '';
        const lastUser = [...req.messages].reverse().find((m) => m.role === 'user')?.content ?? '';
        if (sys.includes('Decide how to handle the user input')) {
          if (req.messages.some((m) => m.role === 'assistant' && m.content.includes('first-qa-reply'))) {
            sawHistoryInIntake = true;
          }
          const payload = lastUser.includes('?')
            ? JSON.stringify({ kind: 'answer', answer: 'first-qa-reply' })
            : JSON.stringify({ kind: 'dispatch', title: lastUser.slice(0, 20), directive: lastUser });
          yield { type: 'completed', text: payload, toolCalls: [] };
          return;
        }
        if (sys.includes('Prior Session Checkpoints:')) sawPriorCkptInExec = true;
        if (req.messages.some((m) => m.role === 'user' && m.content.includes('steer-to-new-goal'))) {
          sawSteerInput = true;
          yield { type: 'completed', text: 'steered-done', toolCalls: [] };
          return;
        }
        if (lastUser.includes('hang-until-stopped') && !firstStopResolved) {
          firstStopResolved = true;
          await new Promise((_, reject) => req.signal?.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError'))));
          return;
        }
        yield { type: 'completed', text: `done:${lastUser}`, toolCalls: [] };
      },
    });

    const agentKey = 'gp-mvp:ceo';
    // 1. First QA + second QA checks session history continuity
    await runner.receiveExplicitInput('what is alpha?', { agentKey });
    await runner.receiveExplicitInput('follow up?', { agentKey });
    assert.equal(sawHistoryInIntake, true);

    // 2. First task commits checkpoint; second task sees Prior Session Checkpoints
    const d1 = await runner.receiveExplicitInput('run task one', { agentKey });
    for (let i = 0; i < 60; i++) {
      if (runner.getTask(d1.task!.taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 15));
    }
    const d2 = await runner.receiveExplicitInput('run task two', { agentKey });
    for (let i = 0; i < 60; i++) {
      if (runner.getTask(d2.task!.taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 15));
    }
    assert.equal(sawPriorCkptInExec, true);

    // 3. Stop + Resume (checkpoint continuation) + Start (fresh task)
    const d3 = await runner.receiveExplicitInput('hang-until-stopped', { agentKey });
    for (let i = 0; i < 60; i++) {
      if (runner.getTask(d3.task!.taskId)?.status === 'running') break;
      await new Promise((r) => setTimeout(r, 10));
    }
    const steered = await runner.receiveExplicitInput('steer-to-new-goal', { agentKey, mode: 'steer' });
    assert.equal(steered.decision.kind, 'steered');
    for (let i = 0; i < 60; i++) {
      if (runner.getTask(d3.task!.taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 15));
    }
    assert.equal(sawSteerInput, true);
    assert.equal(runner.getTask(d3.task!.taskId)?.output, 'steered-done');

    // Restart creates a fresh taskId
    const restarted = runner.restartTask(d3.task!.taskId);
    assert.notEqual(restarted.taskId, d3.task!.taskId);
    for (let i = 0; i < 60; i++) {
      if (runner.getTask(restarted.taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 15));
    }
    assert.equal(runner.getTask(restarted.taskId)?.status, 'succeeded');
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('CEO independence, session remove/fork/rerun from first input, and debug request/response layers', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-ceo-session-ops-'));
  try {
    let runCount = 0;
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: root,
      sandbox: { mode: 'workspace-write', network: true, allowEnvKeys: [] },
      endpoints: { default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test' } },
      modelStreamer: async function* (req: ModelRequest): AsyncGenerator<ModelEvent> {
        const lastUser = [...req.messages].reverse().find((m) => m.role === 'user')?.content ?? '';
        runCount += 1;
        yield { type: 'completed', text: JSON.stringify({ kind: 'answer', answer: `ans-${runCount}:${lastUser}` }), toolCalls: [] };
      },
    });

    const legacyCeoWsDir = join(root, 'workspace');
    mkdirSync(join(root, 'sessions', '-tmp-ceo-ws'), { recursive: true });
    mkdirSync(legacyCeoWsDir, { recursive: true });
    writeFileSync(join(root, 'sessions', '-tmp-ceo-ws', 'project.json'), JSON.stringify({
      schemaVersion: 1,
      projectKey: '-tmp-ceo-ws',
      workspaceCwd: legacyCeoWsDir,
    }));

    const reg = runner.workspaces.list();
    assert.equal(reg.globalProjects.length, 1);
    assert.equal(reg.workspaces.length, 0);
    assert.ok(runner.workspaces.getAllowedPathsForAgent('gp-mvp:ceo').includes(legacyCeoWsDir));

    const ceoKey = 'gp-mvp:ceo';
    await runner.receiveExplicitInput('first request?', { agentKey: ceoKey });
    await runner.receiveExplicitInput('second request?', { agentKey: ceoKey });
    const history1 = runner.readChatHistory(50, ceoKey);
    const firstUser = history1.find((e) => e.data?.role === 'user')!;
    const secondUser = [...history1].reverse().find((e) => e.data?.role === 'user')!;

    // Remove second user message
    const afterRemove = runner.removeSessionMessage(ceoKey, secondUser.seq);
    assert.equal(afterRemove.some((e) => e.seq === secondUser.seq), false);

    // Re-run from first user input with optional edit
    await runner.rerunSessionFrom(ceoKey, firstUser.seq, 'edited first request?');
    const afterRerun = runner.readChatHistory(50, ceoKey);
    assert.equal(afterRerun.length, 2);
    assert.ok(String(afterRerun[1]?.data?.content).includes('ans-3:edited first request?'));

    // Fork at message -> marks & opens fresh session inheriting context without duplicating sidebar project
    const forked = runner.forkSessionAt(ceoKey, afterRerun[1]!.seq);
    assert.equal(forked.messages.length, 1);
    assert.ok(String(forked.messages[0]?.data?.inheritedContext).includes('edited first request?'));
    assert.equal(runner.workspaces.list().globalProjects.length, 1);
    assert.equal(runner.workspaces.list().workspaces.length, 0);

    // Debug requests recorded with layered context
    const debugReqs = runner.getAgentDebugRequests(ceoKey);
    assert.ok(debugReqs.length >= 3);
    const lastDbg = debugReqs.at(-1)!.data as { layers?: unknown[]; response?: string };
    assert.ok(Array.isArray(lastDbg.layers) && lastDbg.layers.length >= 3);
    const respText = typeof lastDbg.response === 'string'
      ? lastDbg.response
      : String((lastDbg.response as { text?: unknown } | undefined)?.text ?? '');
    assert.ok(respText.includes('ans-3'));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('tool semantics classify read/write/search/command and produce real diffs for file.write and file.edit', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-tool-sem-'));
  try {
    const ctx = {
      taskId: 't-sem',
      workspaceRoot: root,
      signal: new AbortController().signal,
      trace: () => {},
      emit: () => {},
      registerCleanup: () => {},
    };

    const writeNew = await runToolOperator(ctx, {
      callId: 'c1',
      name: 'file.write',
      arguments: { path: 'hello.txt', content: 'line1\nline2' },
    });
    assert.equal(writeNew.ok, true);
    assert.equal(writeNew.semantic?.category, 'write');
    assert.equal(writeNew.semantic?.targetPath, 'hello.txt');
    assert.ok(writeNew.semantic?.diff?.includes('+ line1'));
    assert.ok(writeNew.semantic?.diff?.includes('+ line2'));

    const writeOverwrite = await runToolOperator(ctx, {
      callId: 'c2',
      name: 'file.write',
      arguments: { path: 'hello.txt', content: 'line1\nline2-updated' },
    });
    assert.equal(writeOverwrite.ok, true);
    assert.equal(writeOverwrite.semantic?.category, 'write');
    assert.ok(writeOverwrite.semantic?.diff?.includes('- line2'));
    assert.ok(writeOverwrite.semantic?.diff?.includes('+ line2-updated'));

    const editRes = await runToolOperator(ctx, {
      callId: 'c3',
      name: 'file.edit',
      arguments: { path: 'hello.txt', target: 'line1', replacement: 'line1-edited' },
    });
    assert.equal(editRes.ok, true);
    assert.equal(editRes.semantic?.category, 'write');
    assert.equal(editRes.semantic?.targetPath, 'hello.txt');
    assert.ok(editRes.semantic?.diff?.includes('- line1'));
    assert.ok(editRes.semantic?.diff?.includes('+ line1-edited'));

    const readRes = await runToolOperator(ctx, {
      callId: 'c4',
      name: 'file.read',
      arguments: { path: 'hello.txt' },
    });
    assert.equal(readRes.ok, true);
    assert.equal(readRes.semantic?.category, 'read');
    assert.equal(readRes.semantic?.targetPath, 'hello.txt');
    assert.ok(readRes.semantic?.preview?.includes('line1-edited'));

    const bashRead = resolveToolSemantic({ name: 'bash.exec', arguments: { command: 'cat hello.txt' }, output: 'line1-edited\nline2', ok: true });
    assert.equal(bashRead.category, 'read');
    assert.equal(bashRead.title.includes('执行命令'), false);
    assert.equal(bashRead.title, '查看 hello.txt');
    assert.equal(bashRead.summary?.includes('输出 2 行'), false);
    assert.equal(readRes.semantic?.summary?.includes('行'), false);
    assert.equal(writeNew.semantic?.summary?.includes('B）'), false);
    assert.equal(resolveToolSemantic({ name: 'bash.exec', arguments: { command: 'echo ok > out.txt' }, output: '', ok: true }).category, 'write');
    assert.equal(resolveToolSemantic({ name: 'bash.exec', arguments: { command: 'rg line1 .' }, output: 'hello.txt:1:line1', ok: true }).category, 'search');
    assert.equal(resolveToolSemantic({ name: 'bash.exec', arguments: { command: 'pnpm test' }, output: 'ok', ok: true }).category, 'command');

    const shellAlias = await runToolOperator(ctx, { callId: 'c-shell', name: 'shell', arguments: { command: 'echo aliased' } });
    assert.equal(shellAlias.ok, true);
    assert.equal(shellAlias.output, 'aliased');
    const bashAlias = await runToolOperator(ctx, { callId: 'c-bash-alias', name: 'bash', arguments: { command: 'echo bash-ok' } });
    assert.equal(bashAlias.ok, true);
    assert.equal(bashAlias.output, 'bash-ok');
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('Persistent CAS ownerEpoch lock detects stale conflicts and recovers interrupted tasks from resumeCheckpointId', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-cas-recovery-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-cas-ws-'));
  try {
    const store = new JsonlStore(root);
    const created = taskCreateOp(store, {
      taskId: 't-cas-1',
      title: 'CAS 断点恢复测试',
      directive: '执行多阶段构建并从断点恢复',
      projectId: 'proj-a',
      creatorId: 'proj-a:explicit',
      initialOwner: 'proj-a:implicit',
      workspaceCwd: wsDir,
      requiresCreatorClose: true,
    });
    assert.equal(created.ownerEpoch, 1);
    assert.equal(created.currentOwner, 'proj-a:implicit');
    assert.equal(created.requiresCreatorClose, true);

    // Concurrent stale expectedEpoch must fail with TASK_CAS_CONFLICT
    const handed = taskHandoffOp(store, {
      taskId: 't-cas-1',
      fromActorId: 'proj-a:implicit',
      toOwner: 'proj-a:explicit',
      expectedEpoch: 1,
      stage: 'blocked_escalated',
      reason: 'need review',
    });
    assert.equal(handed.ownerEpoch, 2);
    assert.throws(
      () =>
        taskHandoffOp(store, {
          taskId: 't-cas-1',
          fromActorId: 'proj-a:implicit',
          toOwner: 'proj-a:implicit',
          expectedEpoch: 1, // stale epoch!
          stage: 'executing',
        }),
      /TASK_CAS_CONFLICT/,
    );

    // Hand back to implicit, commit a stable checkpoint, acquire activeLease, and simulate mid-turn crash
    const resumedToImplicit = taskHandoffOp(store, {
      taskId: 't-cas-1',
      fromActorId: 'proj-a:explicit',
      toOwner: 'proj-a:implicit',
      expectedEpoch: 2,
      stage: 'executing',
    });
    assert.equal(resumedToImplicit.ownerEpoch, 3);

    store.append(store.journalPath('t-cas-1'), 'checkpoint', {
      checkpointId: 'ckpt-step-1',
      outcome: 'rollback',
      summary: '已完成第一阶段代码扫描',
      turnCount: 1,
      recoveryState: { lastSeq: 3 },
    });
    // Non-rollback stable checkpoint cursor
    store.append(store.journalPath('t-cas-1'), 'checkpoint', {
      checkpointId: 'ckpt-stable-2',
      outcome: 'blocked',
      summary: '稳定断点 2',
      turnCount: 2,
      recoveryState: { lastSeq: 4 },
    });
    const leased = taskAcquireLeaseOp(store, {
      taskId: 't-cas-1',
      holder: 'proj-a:implicit',
      expectedEpoch: 3,
    });
    assert.equal(leased.snapshot.ownerEpoch, 4);
    assert.ok(leased.snapshot.activeLease);
    assert.equal(leased.snapshot.resumeCheckpointId, 'ckpt-stable-2');

    // Simulate partial tool side effect before sudden process crash (activeLease never released)
    store.append(store.journalPath('t-cas-1'), 'tool.result', {
      callId: 'crash-tool-1',
      name: 'file.write',
      ok: true,
      output: 'wrote partial.txt',
    });

    let sawRecoveryPrompt = false;
    const ep = { protocol: 'responses' as const, baseUrl: 'http://fake', model: 'fake' };
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      autoCreatorReview: false,
      endpoints: { default: ep },
      modelStreamer: async function* (req: ModelRequest): AsyncGenerator<ModelEvent> {
        const joined = req.messages.map((m) => m.content).join('\n');
        if (joined.includes('[断点恢复提示]') && joined.includes('ckpt-stable-2')) {
          sawRecoveryPrompt = true;
        }
        yield { type: 'completed', text: '已从稳定断点 2 恢复完成', toolCalls: [] };
      },
    });

    for (let i = 0; i < 40; i += 1) {
      const cur = runner.getTask('t-cas-1');
      if (cur?.status === 'ready_for_review') break;
      await new Promise((r) => setTimeout(r, 20));
    }

    const recovered = runner.getTask('t-cas-1')!;
    assert.equal(sawRecoveryPrompt, true, 'Resumed run must inject interrupted-turn recovery prompt');
    assert.equal(recovered.status, 'ready_for_review');
    assert.equal(recovered.currentOwner, 'proj-a:explicit');
    assert.ok((recovered.ownerEpoch ?? 0) >= 6);
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Three-tier task.close authority rejects executor self-close and supports nested sub-task homomorphism', () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-authority-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-authority-ws-'));
  try {
    const ep = { protocol: 'responses' as const, baseUrl: 'http://fake', model: 'fake' };
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      autoCreatorReview: false,
      endpoints: { default: ep },
      modelStreamer: createFakeModelStreamer(),
    });
    const ws = runner.workspaces.createWorkspace({ name: 'auth-ws', cwd: wsDir });
    const proj = ws.projects[0]!;
    const explicitKey = `${proj.id}:explicit`;
    const implicitKey = `${proj.id}:implicit`;

    // Parent task created by explicit, assigned to implicit
    const parent = runner.createTask({
      title: '父级重构任务',
      directive: '拆分模块并验证',
      projectId: proj.id,
      creatorId: explicitKey,
      initialOwner: implicitKey,
      agentKey: implicitKey,
      requiresCreatorClose: true,
      autoDispatch: false,
    });

    // Nested sub-task created by implicit, assigned to worker
    const subTask = runner.createTask({
      title: '子模块提取',
      directive: '提取子模块',
      projectId: proj.id,
      parentTaskId: parent.taskId,
      creatorId: implicitKey,
      initialOwner: `${proj.id}:worker-1`,
      agentKey: `${proj.id}:worker-1`,
      requiresCreatorClose: true,
      autoDispatch: false,
    });

    // Worker cannot close sub-task
    assert.throws(
      () => runner.closeTask({ taskId: subTask.taskId, callerId: `${proj.id}:worker-1` }),
      /TASK_CLOSE_FORBIDDEN/,
    );
    // Implicit IS the creator of subTask -> allowed to close subTask!
    const closedSub = runner.closeTask({ taskId: subTask.taskId, callerId: implicitKey, summary: '子任务已验收' });
    assert.equal(closedSub.status, 'succeeded');
    assert.equal(closedSub.stage, 'closed');
    assert.equal(closedSub.closedBy, implicitKey);

    // Implicit is ONLY executor on parent task -> FORBIDDEN from closing parent task!
    assert.throws(
      () => runner.closeTask({ taskId: parent.taskId, callerId: implicitKey }),
      /TASK_CLOSE_FORBIDDEN/,
    );

    // Explicit (creator & project manager) closes parent task cleanly
    const closedParent = runner.closeTask({ taskId: parent.taskId, callerId: explicitKey, summary: '父任务验收通过' });
    assert.equal(closedParent.status, 'succeeded');
    assert.equal(closedParent.stage, 'closed');
    assert.equal(closedParent.closedBy, explicitKey);
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Standard Explicit-Implicit wiring handles ask.user, Explicit comprehension relay, and creator review close', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-wiring-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-wiring-ws-'));
  try {
    const ep = { protocol: 'responses' as const, baseUrl: 'http://fake', model: 'fake' };
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: ep },
      modelStreamer: createFakeModelStreamer(),
    });
    const ws = runner.workspaces.createWorkspace({ name: 'wiring-ws', cwd: wsDir });
    const proj = ws.projects[0]!;
    const explicitKey = `${proj.id}:explicit`;
    const implicitKey = `${proj.id}:implicit`;

    assert.equal(AGENT_TEMPLATE_TABLE.implicit.allowedTools.includes('ask.user'), false);
    assert.equal(AGENT_TEMPLATE_TABLE.explicit.allowedTools.includes('ask.user'), true);

    // 1. User dispatches task with [ask] through Explicit Agent
    const dispatched = await runner.receiveExplicitInput('执行需要确认的架构重构 [ask]', { agentKey: explicitKey });
    const taskId = dispatched.task!.taskId;

    for (let i = 0; i < 40; i += 1) {
      if (runner.getTask(taskId)?.status === 'waiting') break;
      await new Promise((r) => setTimeout(r, 20));
    }

    const waitingSnap = runner.getTask(taskId)!;
    assert.equal(waitingSnap.status, 'waiting');
    assert.equal(waitingSnap.stage, 'waiting_user');
    assert.equal(waitingSnap.currentOwner, 'user');
    assert.equal(waitingSnap.proxyAgent, explicitKey);
    assert.ok((waitingSnap.pendingAsk?.options?.length ?? 0) >= 2);

    // 2. User answers -> Explicit Agent comprehends & relays back to Implicit -> Implicit finishes -> Explicit closes!
    await runner.receiveExplicitInput('JSON 格式', { taskId, agentKey: explicitKey });

    for (let i = 0; i < 50; i += 1) {
      if (runner.getTask(taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 20));
    }

    const finalSnap = runner.getTask(taskId)!;
    assert.equal(finalSnap.status, 'succeeded');
    assert.equal(finalSnap.stage, 'closed');
    assert.equal(finalSnap.closedBy, explicitKey);
    assert.equal(finalSnap.creatorId, explicitKey);
    assert.ok(finalSnap.output.includes('已根据补充信息完成任务：JSON 格式'));
    assert.equal(runner.listTasks().length, 1, 'handoff ask flow must stay on the single original taskId');
    assert.equal(implicitKey.endsWith(':implicit'), true);
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Memory Agent persists pending approvals across restarts (Inbox + Todo), supports approve/remove, and Patrol runs outside 8-slot pool', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-mem-patrol-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-mem-patrol-ws-'));
  try {
    // Verify 100% parity between AGENT_TEMPLATE_TABLE.allowedTools and CORE_TOOL_DEFINITIONS
    const definedTools = new Set(CORE_TOOL_DEFINITIONS.flatMap((t) => [t.name, normalizeToolName(t.name)]));
    for (const tpl of Object.values(AGENT_TEMPLATE_TABLE)) {
      for (const tool of tpl.allowedTools) {
        assert.equal(
          definedTools.has(tool) || definedTools.has(normalizeToolName(tool)),
          true,
          `Role ${tpl.role} declares unimplemented tool: ${tool}`,
        );
      }
    }

    const ep = { protocol: 'responses' as const, baseUrl: 'http://fake', model: 'fake' };
    const runner1 = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: ep },
      modelStreamer: createFakeModelStreamer(),
    });
    const ws = runner1.workspaces.createWorkspace({ name: 'alpha', cwd: wsDir });
    const proj = ws.projects[0]!;
    const explicitKey = `${proj.id}:explicit`;

    // Run task that triggers post-execution Memory Agent scan (default summary + pending approval candidate)
    const out = await runner1.receiveExplicitInput('整理模块架构规范 [memory-approve]', { agentKey: explicitKey });
    const taskId = out.task!.taskId;
    for (let i = 0; i < 50; i += 1) {
      if (runner1.getTask(taskId)?.status === 'succeeded' && runner1.getPendingMemoryView(proj.id).items.length > 0) break;
      await new Promise((r) => setTimeout(r, 25));
    }

    // Routine project-default memory is already in project memory store
    const defMems = runner1.workspaces.listProjectMemories(proj.id);
    assert.ok(defMems.some((m) => m.source === 'project_default'));

    // Also propose a second candidate to test remove vs approve
    const secondCand = runner1.workspaces.proposeMemoryApproval({
      projectId: proj.id,
      category: 'risk',
      title: '临时噪声记忆条目',
      content: '用户移除后应彻底消失且不入库',
      createdBy: `${proj.id}:memory`,
    });

    // Simulate process restart: unapproved items MUST still be in Inbox & Todo grouped by project x category!
    const runner2 = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: ep },
      modelStreamer: createFakeModelStreamer(),
    });

    const pendingAfterRestart = runner2.getPendingMemoryView(proj.id);
    assert.equal(pendingAfterRestart.items.length, 2);
    assert.equal(pendingAfterRestart.grouped.length, 1);
    assert.equal(pendingAfterRestart.grouped[0]!.projectId, proj.id);
    assert.ok(pendingAfterRestart.grouped[0]!.categories.length >= 2);

    const explicitInbox = runner2.workspaces.readInbox(explicitKey) as Array<{ kind?: string }>;
    assert.ok(explicitInbox.some((i) => i.kind === 'memory.pending_approval'), 'Pending memory must stay visible in Explicit Inbox');

    // Approve first candidate -> enters project memory store & disappears from pending
    const firstId = pendingAfterRestart.items.find((c) => c.candidateId !== secondCand.candidateId)!.candidateId;
    const approved = runner2.approveMemory(firstId);
    assert.equal(approved.candidate.status, 'approved');
    assert.ok(runner2.workspaces.listProjectMemories(proj.id).some((m) => m.candidateId === firstId && m.source === 'user_approved'));

    // Remove second candidate -> disappears permanently & NEVER enters project memory store
    const removed = runner2.removeMemory(secondCand.candidateId);
    assert.equal(removed.status, 'removed');
    assert.equal(runner2.getPendingMemoryView(proj.id).items.length, 0);
    assert.equal(
      runner2.workspaces.listProjectMemories(proj.id).some((m) => m.candidateId === secondCand.candidateId),
      false,
      'Removed memory must never enter project memory store',
    );

    // Occupy all 8 main execution slots with [hang] tasks across distinct agents and verify Patrol still runs!
    const hangingIds: string[] = [];
    for (let i = 0; i < 8; i += 1) {
      const p = runner2.workspaces.createProject(ws.id, `busy-${i}`);
      const t = runner2.createTask({
        title: `占槽任务-${i}`,
        directive: '[hang]',
        projectId: p.id,
        agentKey: `${p.id}:implicit`,
        autoDispatch: true,
      });
      hangingIds.push(t.taskId);
    }
    await new Promise((r) => setTimeout(r, 30));
    assert.equal(runner2.status().activeCount, 8, 'All 8 main execution slots must be busy');

    const triggeredPatrols = runner2.runPatrolTick(new Date(Date.now() + 120 * 60_000));
    assert.ok(triggeredPatrols > 0, 'Patrol scheduler must run outside the saturated 8-slot pool');

    for (const id of hangingIds) {
      await runner2.stop(id, 'test-cleanup');
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test("anthropicCodecOp merges consecutive tool messages into a single user turn content array", async () => {
  const origFetch = globalThis.fetch;
  let capturedBody: Record<string, unknown> | undefined;
  globalThis.fetch = (async (_url: unknown, init?: { body?: string }) => {
    capturedBody = init?.body ? JSON.parse(init.body) : undefined;
    return new Response(
      JSON.stringify({ content: [{ type: "text", text: "merged-ok" }] }),
      { status: 200, headers: { "content-type": "application/json" } },
    );
  }) as typeof fetch;
  try {
    const events = [];
    for await (const evt of anthropicCodecOp({
      endpoint: { protocol: "anthropic", baseUrl: "http://mock-anthropic.local", model: "claude-test" },
      stream: false,
      messages: [
        { role: "system", content: "sys" },
        { role: "user", content: "run two tools" },
        {
          role: "assistant",
          content: "",
          toolCalls: [
            { callId: "tu-1", name: "file.read", arguments: { path: "a.txt" } },
            { callId: "tu-2", name: "file.read", arguments: { path: "b.txt" } },
          ],
        },
        { role: "tool", toolCallId: "tu-1", content: "content-a" },
        { role: "tool", toolCallId: "tu-2", content: "content-b" },
      ],
    })) {
      events.push(evt);
    }
    assert.ok(capturedBody);
    const msgs = capturedBody!.messages as Array<{ role: string; content: unknown }>;
    assert.equal(msgs.length, 3, "Consecutive tool outputs must merge into one user message");
    assert.equal(msgs[2]!.role, "user");
    assert.equal(Array.isArray(msgs[2]!.content), true);
    assert.equal((msgs[2]!.content as unknown[]).length, 2);
    assert.ok(events.some((e) => e.type === "completed" && e.text === "merged-ok"));
  } finally {
    globalThis.fetch = origFetch;
  }
});

test('removeTaskCheckpoint and removeTaskEntry dynamically sync subsequent context and debug view', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-dyn-remove-'));
  const workspace = mkdtempSync(join(tmpdir(), 'ha-dyn-remove-ws-'));
  try {
    let step = 0;
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: workspace,
      endpoints: { default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test' } },
      async *modelStreamer() {
        step += 1;
        if (step === 1) {
          yield {
            type: 'tool_call',
            call: {
              callId: 'c-end',
              name: 'turn.end',
              arguments: { outcome: 'succeeded', purpose: '测试动态移除', process: '1) 第一步; 2) 第二步', result: '完成' },
            },
          };
          yield { type: 'completed', text: '', toolCalls: [] };
          return;
        }
        yield { type: 'text_delta', delta: 'ok' };
        yield { type: 'completed', text: 'ok', toolCalls: [] };
      },
    });
    const task = runner.createTask({ title: '动态移除测试', directive: '测试动态移除', agentKey: 'gp-mvp:ceo' });
    for (let i = 0; i < 50; i += 1) {
      if (runner.getTask(task.taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 10));
    }
    const ckptId = runner.getLatestCheckpoint(task.taskId)?.checkpointId;
    assert.ok(ckptId);
    assert.equal(runner.getDebugContextView('gp-mvp:ceo', task.taskId).checkpoints.length, 1);

    const updated = runner.removeTaskCheckpoint(task.taskId, ckptId!);
    assert.equal(updated?.checkpoints?.length ?? 0, 0);
    assert.equal(runner.getLatestCheckpoint(task.taskId), undefined);
    assert.equal(runner.getDebugContextView('gp-mvp:ceo', task.taskId).checkpoints.length, 0);
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(workspace, { recursive: true, force: true });
  }
});

test('Unbounded tool loop (60+ rounds), spoken chat conclusion on turn.end, and full two-tier tool semantics', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-unbounded-sum-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-unbounded-ws-'));
  try {
    // 1. Verify two-tier tool semantics: file extraction vs verbatim full command vs internal tool explanation
    const simpleRead = resolveToolSemantic({
      name: 'bash.exec',
      arguments: { command: 'cd /tmp && cat docs/report.md' },
      output: 'hello',
      ok: true,
    });
    assert.equal(simpleRead.category, 'read');
    assert.equal(simpleRead.title, '查看 docs/report.md');
    assert.equal(simpleRead.targetPath, 'docs/report.md');

    const longCompoundCmd =
      'ls -la workspace/ontology-refactor-audit-20261201.md && python3 -c "import json, sys; print(len(sys.argv))" --verify-all-52-entries';
    const compoundSem = resolveToolSemantic({
      name: 'bash.exec',
      arguments: { command: longCompoundCmd },
      output: '1',
      ok: true,
    });
    assert.equal(compoundSem.title, '执行命令');
    assert.equal(
      compoundSem.action,
      longCompoundCmd,
      'Unparsed compound command must display full command parameter without 72-char truncation',
    );

    const handoffSem = resolveToolSemantic({
      name: 'task.handoff',
      arguments: { taskId: 'task-99', toOwner: 'proj-1:explicit', stage: 'ready_for_review', reason: '已完成核验' },
      output: JSON.stringify({ taskId: 'task-99', currentOwner: 'proj-1:explicit', ownerEpoch: 3, stage: 'ready_for_review' }),
      ok: true,
    });
    assert.equal(handoffSem.title, '原子移交任务负责人');
    assert.ok(handoffSem.action.includes('显式 Agent') && handoffSem.action.includes('待创建者验收'));
    assert.ok(handoffSem.summary?.includes('显式 Agent') && handoffSem.summary?.includes('#3'));

    const memPropSem = resolveToolSemantic({
      name: 'memory.propose_approval',
      arguments: { category: 'architecture', title: '持久化原子锁规则', content: '通过 journal CAS 恢复断点' },
      output: JSON.stringify({ candidateId: 'mcand-01' }),
      ok: true,
    });
    assert.equal(memPropSem.title, '提交待审批记忆条目');
    assert.ok(memPropSem.action.includes('架构演进') && memPropSem.action.includes('持久化原子锁规则'));
    assert.ok(memPropSem.summary?.includes('mcand-01'));

    // 2. Verify unbounded 60-round tool loop + >12 file writes all retained + CEO turn.end speaks full userSummary into chat!
    let turnCall = 0;
    const fullMarkdownConclusion = [
      '### 核查结论总结',
      '- **核心结论**：已完成全部 60 轮工具核验，无任何人工轮次上限截断。',
      '- **关键文件变更**：共生成并校验 first-step.txt 与 final-step.txt。',
      '- **产物路径**：docs/verification/final-audit.md',
    ].join('\n');

    const ep = { protocol: 'responses' as const, baseUrl: 'http://fake', model: 'fake' };
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: ep },
      modelStreamer: async function* (req: ModelRequest): AsyncGenerator<ModelEvent> {
        const sys = req.messages.find((m) => m.role === 'system')?.content ?? '';
        if (sys.includes('Decide how to handle the user input')) {
          yield {
            type: 'completed',
            text: JSON.stringify({ kind: 'dispatch', title: '继续核查', directive: '执行 60 轮工具调用并输出完整结论' }),
            toolCalls: [],
          };
          return;
        }
        turnCall += 1;
        if (turnCall === 1) {
          const c = { callId: 'w-first', name: 'file.write', arguments: { path: 'first-step.txt', content: 'step-1' } };
          yield { type: 'tool_call', call: c };
          yield { type: 'completed', text: '', toolCalls: [c] };
          return;
        }
        if (turnCall <= 59) {
          const c = { callId: `r-${turnCall}`, name: 'file.read', arguments: { path: 'first-step.txt' } };
          yield { type: 'tool_call', call: c };
          yield { type: 'completed', text: '', toolCalls: [c] };
          return;
        }
        if (turnCall === 60) {
          const c = { callId: 'w-last', name: 'file.write', arguments: { path: 'final-step.txt', content: 'step-60' } };
          yield { type: 'tool_call', call: c };
          yield { type: 'completed', text: '', toolCalls: [c] };
          return;
        }
        // Round 61: finish via turn.end with empty assistant text (exact reproduction of live gpt-5.4 screenshot!)
        const endCall = {
          callId: 'end-61',
          name: 'turn.end',
          arguments: {
            outcome: 'succeeded',
            purpose: '完成全量 60 步核验',
            process: '1) 写入首步文件; 2) 连续核验 58 轮; 3) 写入末步文件',
            summary: '60 轮核验完成',
            userSummary: fullMarkdownConclusion,
          },
        };
        yield { type: 'tool_call', call: endCall };
        yield { type: 'completed', text: '', toolCalls: [endCall] };
      },
    });

    const dispatched = await runner.receiveExplicitInput('继续', { agentKey: 'gp-mvp:ceo' });
    const taskId = dispatched.task!.taskId;
    for (let i = 0; i < 100; i += 1) {
      if (runner.getTask(taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 20));
    }

    const finished = runner.getTask(taskId)!;
    assert.equal(finished.status, 'succeeded');
    const fileChanges = finished.checkpoint?.compressed?.fileChanges ?? [];
    assert.equal(fileChanges.length, 2, 'Early file changes before step 12 must NOT be dropped on 60-step turns');
    assert.ok(fileChanges.some((f) => f.path === 'first-step.txt'));
    assert.ok(fileChanges.some((f) => f.path === 'final-step.txt'));

    const ceoHistory = runner.readChatHistory(50, 'gp-mvp:ceo');
    const assistantConclusion = ceoHistory.find((m) => m.data?.role === 'assistant' && m.data?.taskId === taskId);
    assert.ok(assistantConclusion, 'CEO chat session must contain an explicit assistant conclusion message');
    assert.equal(assistantConclusion!.data.content, fullMarkdownConclusion);
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Global/Local AGENTS.md, standard SKILL.md discovery (skill-creator + internal-tools), and Ontology tool schemas load into context and debug budget', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-ctx-root-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-ctx-ws-'));
  try {
    ensureDefaultAgentsAndSkills(root);
    assert.equal(existsSync(join(root, 'AGENTS.md')), true);
    assert.equal(existsSync(join(root, 'skills', 'skill-creator', 'SKILL.md')), true);
    assert.equal(existsSync(join(root, 'skills', 'internal-tools', 'SKILL.md')), true);

    writeFileSync(join(wsDir, 'AGENTS.md'), '# Local Workspace Manual\n- Never break local invariant X.\n', 'utf8');
    mkdirSync(join(wsDir, '.agents', 'skills', 'custom-deploy'), { recursive: true });
    writeFileSync(
      join(wsDir, '.agents', 'skills', 'custom-deploy', 'SKILL.md'),
      '---\nname: custom-deploy\ndescription: Custom local deployment playbook.\n---\n# Custom Deploy\n',
      'utf8',
    );

    const loaded = loadWorkspaceContextFiles(root, wsDir);
    assert.ok(loaded.agentsDocs.some((d) => d.scope === 'global' && d.content.includes('Operating Manual') || d.content.includes('operating manual')));
    assert.ok(loaded.agentsDocs.some((d) => d.scope === 'local' && d.content.includes('Never break local invariant X')));
    assert.ok(loaded.skills.some((s) => s.name === 'skill-creator' && s.scope === 'global'));
    assert.ok(loaded.skills.some((s) => s.name === 'internal-tools' && s.scope === 'global'));
    assert.ok(loaded.skills.some((s) => s.name === 'custom-deploy' && s.scope === 'local'));

    // Verify Ontology-aligned tool schema clarity (every parameter has a description)
    for (const tool of CORE_TOOL_DEFINITIONS) {
      assert.ok(tool.description.length > 20, `tool ${tool.name} must have a clear description`);
      const props = (tool.parameters.properties ?? {}) as Record<string, { description?: string }>;
      for (const [paramName, paramSchema] of Object.entries(props)) {
        assert.ok(
          typeof paramSchema.description === 'string' && paramSchema.description.length > 5,
          `tool ${tool.name}.${paramName} must document its parameter clearly`,
        );
      }
    }

    // Verify runner injects AGENTS.md + Skills into model system prompt and Debug contextBudget
    let seenSystemPrompt = '';
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: { protocol: 'responses', baseUrl: 'http://fake', model: 'fake-model', timeoutMs: 5000 } },
      modelStreamer: async function* (req) {
        if (req.messages[0]?.role === 'system') seenSystemPrompt = req.messages[0].content;
        if (req.messages[0]?.content.includes('JSON ONLY')) {
          const text = JSON.stringify({ kind: 'dispatch', title: '核验上下文', directive: '核验 AGENTS.md 与 Skills' });
          yield { type: 'completed', text, toolCalls: [] };
          return;
        }
        const call = {
          callId: 'end-ctx',
          name: 'turn.end',
          arguments: { outcome: 'succeeded', summary: '已核验', userSummary: '已完成核验' },
        };
        yield { type: 'tool_call', call };
        yield { type: 'completed', text: '', toolCalls: [call] };
      },
    });
    const res = await runner.receiveExplicitInput('帮我核验上下文', { agentKey: 'gp-mvp:ceo' });
    const taskId = res.task!.taskId;
    for (let i = 0; i < 60; i += 1) {
      if (runner.getTask(taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 20));
    }
    assert.ok(seenSystemPrompt.includes('Self-Evolution Rule'));
    assert.ok(seenSystemPrompt.includes('Never break local invariant X'));
    assert.ok(seenSystemPrompt.includes('skill-creator'));
    assert.ok(seenSystemPrompt.includes('internal-tools'));
    assert.ok(seenSystemPrompt.includes('custom-deploy'));

    const debugView = runner.getDebugContextView('gp-mvp:ceo', taskId);
    assert.ok(debugView.staticSections.agentsMd.length >= 2);
    assert.ok(debugView.staticSections.skills.length >= 3);
    assert.ok(debugView.contextBudget.agentsMdTokens > 0);
    assert.ok(debugView.contextBudget.skillsTokens > 0);
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Large failing heredoc shell error returns clean stderr without echoing 12KB command, and unrestricted mode allows external file.write/read', async () => {
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-heredoc-ws-'));
  const extDir = mkdtempSync(join(tmpdir(), 'ha-heredoc-ext-'));
  try {
    const padding = '# '.concat('x'.repeat(200), '\n').repeat(60); // ~12KB heredoc body
    const scriptPath = join(extDir, 'fail_heredoc.py');
    const cmd = `cat > ${JSON.stringify(scriptPath)} <<'PYEOF'\n${padding}print("%d" % "not_a_number")\nPYEOF\npython3 ${JSON.stringify(scriptPath)}`;
    const ctxUnrestricted = {
      taskId: 't-hd',
      workspaceRoot: wsDir,
      sandbox: { mode: 'unrestricted' as const, network: true, allowEnvKeys: [] },
      signal: new AbortController().signal,
      emit: () => undefined,
      trace: () => undefined,
      registerCleanup: () => undefined,
    };

    const res = await runToolOperator(ctxUnrestricted, {
      callId: 'c-hd',
      name: 'shell',
      arguments: { command: cmd },
    });
    assert.equal(res.ok, false);
    assert.ok(res.output.includes('Command failed (exit code 1):'), `expected exit code header, got: ${res.output.slice(0, 120)}`);
    assert.ok(res.output.includes('TypeError'), `expected real Python stderr TypeError, got: ${res.output.slice(0, 200)}`);
    assert.equal(res.output.includes('PYEOF'), false, 'error output must NOT echo the giant heredoc command');

    // Unrestricted mode allows file.write/file.read outside workspaceRoot (e.g. /tmp/...)
    const extFile = join(extDir, 'outside.txt');
    const wUnres = await runToolOperator(ctxUnrestricted, {
      callId: 'c-w1',
      name: 'file.write',
      arguments: { path: extFile, content: 'hello-external' },
    });
    assert.equal(wUnres.ok, true);
    const rUnres = await runToolOperator(ctxUnrestricted, {
      callId: 'c-r1',
      name: 'file.read',
      arguments: { path: extFile },
    });
    assert.equal(rUnres.ok, true);
    assert.equal(rUnres.output, 'hello-external');

    // workspace-write mode still blocks external paths
    const wStrict = await runToolOperator(
      { ...ctxUnrestricted, sandbox: { mode: 'workspace-write' as const, network: true, allowEnvKeys: [] } },
      { callId: 'c-w2', name: 'file.write', arguments: { path: extFile, content: 'blocked' } },
    );
    assert.equal(wStrict.ok, false);
    assert.ok(wStrict.output.includes('SANDBOX_PATH_APPROVAL_REQUIRED'));
  } finally {
    rmSync(wsDir, { recursive: true, force: true });
    rmSync(extDir, { recursive: true, force: true });
  }
});

test('MVP default Turbo mode allows normal file/shell work while blocking bulk deletions and dangerous commands', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-turbo-cfg-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-turbo-ws-'));
  const extDir = mkdtempSync(join(tmpdir(), 'ha-turbo-ext-'));
  try {
    const cfg = resolveKernelConfig({ dataRoot: root });
    assert.equal(cfg.sandbox.mode, 'turbo');

    const ctxTurbo = {
      taskId: 't-turbo',
      workspaceRoot: wsDir,
      sandbox: { mode: 'turbo' as const, network: true, allowEnvKeys: [] },
      signal: new AbortController().signal,
      emit: () => undefined,
      trace: () => undefined,
      registerCleanup: () => undefined,
    };

    // Normal external file write & normal shell commands are allowed by default in Turbo mode
    const extFile = join(extDir, 'turbo-ok.txt');
    const w = await runToolOperator(ctxTurbo, { callId: 't1', name: 'file.write', arguments: { path: extFile, content: 'turbo-ok' } });
    assert.equal(w.ok, true);
    const sOk = await runToolOperator(ctxTurbo, { callId: 't2', name: 'shell', arguments: { command: 'echo turbo-shell-ok' } });
    assert.equal(sOk.ok, true);
    assert.equal(sOk.output, 'turbo-shell-ok');

    // Heredoc body containing dangerous text as Python comment must NOT false-positive
    assert.equal(detectDangerousShellCommand("cat <<'EOF'\n# example: rm -rf /\nEOF\necho safe"), null);

    // Bulk deletions & dangerous commands MUST be blocked in Turbo mode
    for (const badCmd of [
      'rm -rf /',
      'rm -rf ~',
      'rm -rf *',
      'find . -name "*.tmp" -delete',
      'tmux kill-server',
      'killall node',
      'git push --force origin main',
      'sudo rm -rf /tmp/foo',
    ]) {
      const blocked = await runToolOperator(ctxTurbo, { callId: 't-bad', name: 'shell', arguments: { command: badCmd } });
      assert.equal(blocked.ok, false, `expected Turbo mode to block: ${badCmd}`);
      assert.ok(blocked.output.includes('TURBO_DANGEROUS_COMMAND_APPROVAL_REQUIRED'), `unexpected output for ${badCmd}: ${blocked.output}`);
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
    rmSync(extDir, { recursive: true, force: true });
  }
});

test('Rust code-intel tools (code.symbols, code.calls, code.value_flow, code.query) and code.search cover TS/JS, Rust, Python, C++, and Markdown/text', async () => {
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-code-intel-'));
  try {
    mkdirSync(join(wsDir, 'src'), { recursive: true });
    mkdirSync(join(wsDir, 'docs'), { recursive: true });

    // TS/JS
    writeFileSync(
      join(wsDir, 'src', 'engine.ts'),
      [
        'export function computeScore(base: number): number {',
        '  let total = base + 1;',
        '  total += helperBonus(total);',
        '  return total;',
        '}',
        'function helperBonus(v: number): number {',
        '  return externalAdjust(v);',
        '}',
      ].join('\n'),
      'utf8',
    );
    // Rust
    writeFileSync(
      join(wsDir, 'src', 'lib.rs'),
      [
        'pub fn run_step(mut count: i32) -> i32 {',
        '    count += 1;',
        '    count',
        '}',
      ].join('\n'),
      'utf8',
    );
    // Python
    writeFileSync(
      join(wsDir, 'src', 'worker.py'),
      [
        'class Pipeline:',
        '    def execute(self, payload):',
        '        state = payload',
        '        return state',
      ].join('\n'),
      'utf8',
    );
    // C++
    writeFileSync(
      join(wsDir, 'src', 'solver.cpp'),
      [
        '#include "solver.hpp"',
        'class Solver {',
        'public:',
        '  int step(int x) { return x + 1; }',
        '};',
        'int runSolver(int x) {',
        '  return x * 2;',
        '}',
      ].join('\n'),
      'utf8',
    );
    // Non-code Markdown & TOML
    writeFileSync(
      join(wsDir, 'docs', 'design.md'),
      '# Architecture\n\n`computeScore` drives the scoring pipeline and `runSolver` handles C++ math.\n',
      'utf8',
    );
    writeFileSync(join(wsDir, 'config.toml'), 'feature_flag = "computeScore"\n', 'utf8');

    const ctx = {
      taskId: 't-ci',
      workspaceRoot: wsDir,
      sandbox: { mode: 'turbo' as const, network: true, allowEnvKeys: [] },
      signal: new AbortController().signal,
      emit: () => undefined,
      trace: () => undefined,
      registerCleanup: () => undefined,
    };

    // 1. code.symbols across all 4 languages
    const symRes = await runToolOperator(ctx, { callId: 'ci-1', name: 'code.symbols', arguments: { scope: 'src' } });
    assert.equal(symRes.ok, true, symRes.output);
    const symJson = JSON.parse(symRes.output);
    const names = new Set((symJson.declarations as Array<{ name: string }>).map((d) => d.name));
    assert.ok(names.has('computeScore'));
    assert.ok(names.has('run_step'));
    assert.ok(names.has('Pipeline'));
    assert.ok(names.has('Solver'));
    assert.ok(names.has('runSolver'));

    // 2. code.calls (known + unresolved dynamic/external edge)
    const callRes = await runToolOperator(ctx, {
      callId: 'ci-2',
      name: 'code.calls',
      arguments: { entryFile: 'src/engine.ts', entrySymbol: 'computeScore', direction: 'callees', maxDepth: 2, scope: 'src' },
    });
    assert.equal(callRes.ok, true, callRes.output);
    const callJson = JSON.parse(callRes.output);
    assert.ok(callJson.known.some((e: { toSymbol: string }) => e.toSymbol === 'helperBonus'));
    assert.ok(callJson.unresolved.some((e: { toSymbol: string }) => e.toSymbol === 'externalAdjust'));

    // 3. code.value_flow (write + read)
    const vfRes = await runToolOperator(ctx, {
      callId: 'ci-3',
      name: 'code.value_flow',
      arguments: { anchorFile: 'src/engine.ts', anchorSymbol: 'total', direction: 'both', scope: 'src' },
    });
    assert.equal(vfRes.ok, true, vfRes.output);
    const vfJson = JSON.parse(vfRes.output);
    assert.ok(vfJson.counts.write >= 2);
    assert.ok(vfJson.counts.return >= 1);

    // 4. code.query (1-shot composite + Markdown textMatches)
    const qRes = await runToolOperator(ctx, {
      callId: 'ci-4',
      name: 'code.query',
      arguments: { symbol: 'computeScore', includeText: true, maxDepth: 2 },
    });
    assert.equal(qRes.ok, true, qRes.output);
    const qJson = JSON.parse(qRes.output);
    assert.ok(qJson.declarations.length >= 1);
    assert.ok(qJson.callees.length >= 1);
    assert.ok(qJson.textMatches.some((h: { file: string; kind: string }) => h.file === 'docs/design.md' && h.kind === 'markdown'));
    assert.ok(qJson.textMatches.some((h: { file: string }) => h.file === 'config.toml'));

    // 5. code.search on non-code Markdown heading
    const sRes = await runToolOperator(ctx, {
      callId: 'ci-5',
      name: 'code.search',
      arguments: { query: 'Architecture' },
    });
    assert.equal(sRes.ok, true, sRes.output);
    const sJson = JSON.parse(sRes.output);
    assert.ok(sJson.hits.some((h: { file: string; kind: string }) => h.file === 'docs/design.md' && h.kind === 'markdown-heading'));
  } finally {
    rmSync(wsDir, { recursive: true, force: true });
  }
});

test('Debug context API binds 1:1 to clicked userSeq/requestId, isolates Q&A from old task checkpoints, and computes structured Request/Response diff across turns', async () => {
  const root = mkdtempSync(join(tmpdir(), 'ha-debug-bind-'));
  const wsDir = mkdtempSync(join(tmpdir(), 'ha-debug-bind-ws-'));
  let server: ReturnType<typeof createKernelHttpServer> | undefined;
  try {
    let callNum = 0;
    const runner = new TaskRunner({
      dataRoot: root,
      workspaceRoot: wsDir,
      endpoints: { default: { protocol: 'anthropic', baseUrl: 'http://127.0.0.1:1', model: 'fake-model' } },
      async *modelStreamer() {
        callNum += 1;
        if (callNum === 1) {
          yield {
            type: 'tool_call',
            call: {
              callId: 'c-old-end',
              name: 'turn.end',
              arguments: { outcome: 'succeeded', purpose: 'Old task', process: 'run', result: 'Old task checkpoint must not leak' },
            },
          };
          yield { type: 'completed', text: '', toolCalls: [] };
          return;
        }
        if (callNum === 2) {
          const txt = JSON.stringify({ kind: 'answer', answer: 'First QA answer: 2' });
          yield { type: 'text_delta', delta: txt };
          yield { type: 'completed', text: txt, toolCalls: [] };
          return;
        }
        const txt = JSON.stringify({ kind: 'answer', answer: 'Second QA answer: 4' });
        yield { type: 'text_delta', delta: txt };
        yield { type: 'completed', text: txt, toolCalls: [] };
      },
    });

    // Seed an existing task with a checkpoint on gp-mvp:ceo to ensure Q&A binding does not leak it
    const oldTask = runner.createTask({
      title: 'Old Task With Checkpoint',
      directive: 'old directive',
      projectId: 'gp-mvp',
      agentKey: 'gp-mvp:ceo',
    });
    for (let i = 0; i < 50; i += 1) {
      if (runner.getTask(oldTask.taskId)?.status === 'succeeded') break;
      await new Promise((r) => setTimeout(r, 10));
    }
    assert.ok(runner.getLatestCheckpoint(oldTask.taskId), 'old task must have a committed checkpoint');

    await runner.receiveExplicitInput('What is 1+1?', { agentKey: 'gp-mvp:ceo' });
    await runner.receiveExplicitInput('What is 2+2?', { agentKey: 'gp-mvp:ceo' });

    const history = runner.readChatHistory(50, 'gp-mvp:ceo');
    const userMsgs = history.filter((m) => m.data.role === 'user');
    const assistantMsgs = history.filter((m) => m.data.role === 'assistant');
    assert.equal(userMsgs.length, 2);
    assert.equal(assistantMsgs.length, 2);
    assert.equal(assistantMsgs[0]!.data.userMsgSeq, userMsgs[0]!.seq);
    assert.equal(assistantMsgs[1]!.data.userMsgSeq, userMsgs[1]!.seq);
    assert.ok(typeof assistantMsgs[0]!.data.requestId === 'string');

    server = createKernelHttpServer(runner);
    await new Promise<void>((resolve) => server!.listen(0, '127.0.0.1', resolve));
    const addr = server.address();
    const port = typeof addr === 'object' && addr ? addr.port : 0;

    // Query bound to first Q&A userSeq
    const r1 = await fetch(`http://127.0.0.1:${port}/api/agents/${encodeURIComponent('gp-mvp:ceo')}/debug-context?userSeq=${userMsgs[0]!.seq}`).then((r) => r.json()) as {
      selectedIndex: number;
      binding: { boundType: string; userSeq: number | null; selectedRequestId: string | null };
      requests: Array<{ data: { requestId?: string; userMsgSeq?: number; request?: unknown; response?: unknown }; diffWithPrev: { requestAdded?: string[]; responseChanged?: string[] } | null }>;
      view: { checkpoints: unknown[]; liveTurn: unknown[] };
    };
    assert.equal(r1.binding.boundType, 'qa_request');
    assert.equal(r1.binding.userSeq, userMsgs[0]!.seq);
    assert.equal(r1.requests.length, 3);
    assert.equal(r1.selectedIndex, 1);
    assert.equal(r1.view.checkpoints.length, 0, 'Q&A debug view must not leak unrelated old task checkpoints');
    assert.ok(r1.requests[1]!.data.request);
    assert.ok(r1.requests[1]!.data.response);
    assert.equal(r1.requests[0]!.diffWithPrev, null);

    // Query bound to second Q&A userSeq -> selectedIndex=2 with structured Request & Response diff
    const r2 = await fetch(`http://127.0.0.1:${port}/api/agents/${encodeURIComponent('gp-mvp:ceo')}/debug-context?userSeq=${userMsgs[1]!.seq}`).then((r) => r.json()) as typeof r1;
    assert.equal(r2.binding.boundType, 'qa_request');
    assert.equal(r2.selectedIndex, 2);
    assert.ok(r2.requests[2]!.diffWithPrev, 'second Q&A turn must include diffWithPrev');
    assert.ok((r2.requests[2]!.diffWithPrev!.requestAdded?.length ?? 0) > 0, 'diff must highlight added request context');
    assert.ok((r2.requests[2]!.diffWithPrev!.responseChanged?.length ?? 0) > 0, 'diff must highlight response change');
  } finally {
    if (server) await new Promise<void>((resolve) => server!.close(() => resolve()));
    rmSync(root, { recursive: true, force: true });
    rmSync(wsDir, { recursive: true, force: true });
  }
});
