import assert from 'node:assert/strict';
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import {
  analyzeTaskBlocker,
  anthropicCodecOp,
  buildTaskContract,
  composeAgentSystemPrompt,
  createKernelHttpServer,
  JsonlStore,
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
    assert.ok(runner.readTrace(created.taskId).length >= 2);
    const steps = runner.getTaskSteps(created.taskId);
    assert.ok(steps.some((s) => s.title === '发出请求等待响应' && s.status === 'done'));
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
    assert.equal(proj.agents.every((a) => a.live === false), true);

    const activated = runner.workspaces.setAgentRuntime(proj.agents[0]!.key, 'activate');
    assert.equal(activated.live, true);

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
    assert.equal(runner.workspaces.findAgent(implicitKey)?.agent.live, false);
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
    assert.ok(typeof lastDbg.response === 'string' && lastDbg.response.includes('ans-3'));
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
