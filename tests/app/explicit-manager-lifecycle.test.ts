import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { ResponsesProviderCodec } from '../../packages/adapters/provider/src/index.js';
import { DeterministicMemoryBackend } from '../../packages/adapters/memory/src/index.js';
import { createProviderExplicitBrainInterpreter } from '../../packages/app/src/explicit-brain-runtime.js';
import { acquireDaemonLease } from '../../packages/app/src/supervisor/index.js';
import { AccessControlService } from '../../packages/app/src/ui-runtime/access-control.js';
import { FakeReplayExecutionRuntimePort, FileCheckpointStore, startUiRuntime, UiRuntimeJournal, UiRuntimeService } from '../../packages/app/src/ui-runtime/index.js';
import { ensureControlLayout, resolveRuntimePaths } from '../../packages/config/src/index.js';
import {
  id,
  type Checkpoint,
  type ExecutionRuntimePort,
  type ProviderBinding,
} from '../../packages/contracts/src/index.js';
import { checkpointCommitId } from '../../packages/runtime/src/checkpoints/coordinator.js';
import { MemoryCoordinator } from '../../packages/runtime/src/memory/index.js';
import { projectDurableTaskInventory, RuntimeTaskCoordinator } from '../../packages/runtime/src/ui-runtime/coordinator.js';
import { JsonlOrganJournal } from '../../packages/adapters/jsonl/src/index.js';
import { JsonlInteractionHelperJournal } from '../../packages/adapters/jsonl/src/interaction-helper-journal.js';
import { JsonlInteractionParentTurnJournal } from '../../packages/adapters/jsonl/src/interaction-parent-turn-journal.js';
import { ImmutableAssetStore } from '../../packages/adapters/filesystem/src/index.js';
import { V3ProviderHttpTransport, ProviderAdapter, filesystemProviderEvidenceSink } from '../../packages/adapters/provider/src/index.js';
import { providerRawContentReader } from '../../packages/adapters/provider/src/evidence.js';
import type { ExplicitBrainInputInterpreter } from '../../packages/app/src/explicit-brain-runtime.js';
import type { ExplicitInteractionStepInput, ExplicitInteractionStep } from '../../packages/runtime/src/intake/explicit-intake.js';
import type { InteractionParentProviderExecutionIdentityRef } from '../../packages/contracts/src/index.js';

const organId = id('organ', 'organ-explicit-manager-test');
const binding: ProviderBinding = {
  bindingId: 'binding-explicit-manager-test',
  providerId: 'provider-explicit-manager-test',
  protocol: 'responses',
  endpointRef: 'http://recorded.test',
  modelRef: 'model-explicit-manager-test',
  configDigest: 'sha256:mgr-config',
  capabilityDigest: 'sha256:mgr-cap',
};

function createTestService(
  root: string,
  port: ExecutionRuntimePort,
  explicitBrainInterpreter: ExplicitBrainInputInterpreter = {
    async interpret() { throw new Error('unused'); },
  },
): UiRuntimeService {
  const journal = new UiRuntimeJournal(join(root, 'ui-runtime-journal.jsonl'));
  return new UiRuntimeService({
    mode: 'fake',
    organId,
    binding,
    port,
    checkpointStoreFor: (taskId, cycleId) => new FileCheckpointStore(join(root, `task-${taskId.value}-cycle-${cycleId.value}.jsonl`)),
    attentionPort: {
      async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
      async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
    },
    providerState: 'ready',
    journal,
    closurePort: journal,
    memory: {
      coordinator: new MemoryCoordinator(),
      backend: new DeterministicMemoryBackend(),
      projectKey: 'project-explicit-manager-test',
      roleId: 'execution',
    },
    explicitBrainInterpreter,
    runtimeComposition: { admitExecution: async () => {} },
  });
}

async function waitFor(condition: () => boolean, label: string, timeoutMs = 4_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (condition()) return;
    await new Promise((resolve) => setTimeout(resolve, 15));
  }
  throw new Error(`timed out waiting for ${label}`);
}

test('explicit manager diagnose -> resolve_blocker -> close -> delete persists cleanly across cold restart', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-mgr-lifecycle-'));
  try {
    // Seed a blocked task whose checkpoint already holds a verified succeeded summary
    // (mirroring orchestration.dispatch.failed: review gate is waiting).
    const taskId = id('task', 'mgr-blocked-1');
    const opId = id('operation', 'mgr-op-1');
    const cycleId = id('cycle', 'ui-cycle-1');
    const scope = { organId, taskId, cycleId, operationId: opId };
    const store = new FileCheckpointStore(join(root, `task-${taskId.value}-cycle-${cycleId.value}.jsonl`));
    const checkpoint: Checkpoint = {
      id: id('checkpoint', 'ckpt-mgr-1'),
      scope,
      cycleId,
      seq: 1,
      previousCheckpointId: null,
      directiveRevision: 1,
      executionEpoch: 1,
      outcome: 'succeeded',
      summary: '已完成目录结构与分层评估报告，建议拆分 core 与 runtime 边界。',
      recoveryStateRef: {
        evidenceId: id('evidence', 'ev-mgr-1'),
        kind: 'operation',
        source: 'humanagent.runtime',
        locator: 'op/mgr-1',
        scope,
      },
      evidenceRefs: [],
      next: { kind: 'continue', ref: 'done' },
    };
    await store.commit(checkpoint);

    const journal = new UiRuntimeJournal(join(root, 'ui-runtime-journal.jsonl'));
    journal.append({
      kind: 'task.created',
      taskId,
      taskCounter: 1,
      title: '评估目录结构',
      directive: '评估目录结构并提出建议',
      directiveRevision: 1,
      createdAt: '2026-11-30T01:00:00.000Z',
    });
    journal.append({
      kind: 'operation.started',
      taskId,
      operationId: opId,
      cycleId,
      scope,
      executionEpoch: 1,
      operationCounter: 1,
      cycleCounter: 1,
      startedAt: '2026-11-30T01:00:01.000Z',
      input: '评估目录结构并提出建议',
    });
    journal.append({
      kind: 'operation.event',
      operationId: opId,
      event: {
        eventId: 'ev-block-1',
        kind: 'execution.terminal',
        state: 'blocked',
        terminalPhase: 'final',
        summary: 'review gate is waiting',
        occurredAt: '2026-11-30T01:00:10.000Z',
        taskId,
        operationId: opId.value,
        executionEpoch: 1,
        seq: 1,
        evidenceRefs: [],
      },
      error: {
        code: 'orchestration.dispatch.failed',
        ownerId: 'humanagent.runtime',
        message: 'review gate is waiting',
        retryable: false,
        nextAction: 'recover:review:assignment-1',
      },
    });

    const service1 = createTestService(root, new FakeReplayExecutionRuntimePort({ binding }));
    await service1.hydrate();
    // Simulate active orchestration review-gate error projection on the hydrated record.
    const diag1 = service1.diagnoseTask(taskId);
    assert.equal(diag1.hasVerifiedDeliverable, true);
    assert.ok(diag1.deliverableSummary?.includes('目录结构与分层评估报告'));

    // Force an un-resolved restart-recovery-required blocker scenario on a fresh uncheckpointed op.
    const rawRestartTaskId = id('task', 'mgr-raw-restart-1');
    const rawOpId = id('operation', 'mgr-raw-op-1');
    const rawCycleId = id('cycle', 'ui-cycle-2');
    const rawScope = { organId, taskId: rawRestartTaskId, cycleId: rawCycleId, operationId: rawOpId };
    journal.append({
      kind: 'task.created',
      taskId: rawRestartTaskId,
      taskCounter: 2,
      title: '重启待恢复任务',
      directive: '执行目录评估',
      directiveRevision: 1,
      createdAt: '2026-11-30T01:01:00.000Z',
    });
    journal.append({
      kind: 'operation.started',
      taskId: rawRestartTaskId,
      operationId: rawOpId,
      cycleId: rawCycleId,
      scope: rawScope,
      executionEpoch: 1,
      operationCounter: 2,
      cycleCounter: 2,
      startedAt: '2026-11-30T01:01:01.000Z',
      input: '执行目录评估',
    });

    const service2 = createTestService(root, new FakeReplayExecutionRuntimePort({ binding }));
    await service2.hydrate();
    // Raw cold restart MUST still preserve allowedActions == [] before explicit resolution!
    const rawRestartDash = service2.taskDashboard(rawRestartTaskId);
    assert.equal(rawRestartDash.state, 'blocked');
    assert.deepEqual(rawRestartDash.allowedActions, []);
    const rawDiag = service2.diagnoseTask(rawRestartTaskId);
    assert.equal(rawDiag.blockerCategory, 'restart-recovery-required');

    // Without currentStateFacts, restart-recovery-required MUST refuse automatic unblock (fail closed)!
    const refusedWithoutFacts = await service2.resolveTaskBlocker(rawRestartTaskId, { resolution: 'no facts port' });
    assert.equal(refusedWithoutFacts.resolved, false);
    assert.equal(refusedWithoutFacts.actionTaken, 'facts-unavailable-cannot-unblock');

    // When currentStateFacts verifies aligned turn with zero unresolved operations, resolution succeeds & persists!
    const coordWithFacts = new RuntimeTaskCoordinator({
      organId,
      createDriver: async () => { throw new Error('unused'); },
      attentionPort: {
        async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
        async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
      },
      journal,
      checkpointStoreFor: (tid, cid) => new FileCheckpointStore(join(root, `task-${tid.value}-cycle-${cid.value}.jsonl`)),
      currentStateFacts: {
        async read({ scope }) {
          return {
            state: 'known',
            value: {
              turn: {
                phase: 'aligned',
                nextAction: { kind: 'continue', ref: 'ready' },
                ownerRef: scope.organId.value,
                laterErrorRefs: [],
                unresolvedOperationRefs: [],
              },
              stages: { state: 'known', stages: [] },
            },
          };
        },
      },
    });
    await coordWithFacts.hydrate();
    const resolved = await coordWithFacts.resolveTaskBlocker(rawRestartTaskId, { resolution: '已核对无活跃进程，解除重启卡点' });
    assert.equal(resolved.resolved, true);
    assert.equal(resolved.snapshot.state, 'stopped');
    assert.deepEqual(resolved.snapshot.allowedActions, ['start']);

    const serviceAfterResolveRestart = createTestService(root, new FakeReplayExecutionRuntimePort({ binding }));
    await serviceAfterResolveRestart.hydrate();
    assert.equal(serviceAfterResolveRestart.taskDashboard(rawRestartTaskId).state, 'stopped');
    assert.deepEqual(serviceAfterResolveRestart.taskDashboard(rawRestartTaskId).allowedActions, ['start']);

    // Closing the verified task as succeeded persists across cold hydrate and durable inventory!
    const closed = await serviceAfterResolveRestart.closeTask(taskId, {
      outcome: 'succeeded',
      reason: '已核实目录结构评估正文并交付用户',
    });
    assert.equal(closed.outcome, 'succeeded');
    assert.equal(closed.snapshot.state, 'succeeded');

    const closedRaw = await serviceAfterResolveRestart.closeTask(rawRestartTaskId, {
      outcome: 'cancelled',
      reason: '已有替代评估完成，关闭旧任务',
    });
    assert.equal(closedRaw.outcome, 'cancelled');

    const serviceCold = createTestService(root, new FakeReplayExecutionRuntimePort({ binding }));
    await serviceCold.hydrate();
    assert.equal(serviceCold.taskDashboard(taskId).state, 'succeeded');
    assert.equal(serviceCold.taskDashboard(rawRestartTaskId).state, 'cancelled');

    const inventory = await projectDurableTaskInventory({
      records: new UiRuntimeJournal(join(root, 'ui-runtime-journal.jsonl')).replay(),
      checkpointFor: (tid, cid) => new FileCheckpointStore(join(root, `task-${tid.value}-cycle-${cid.value}.jsonl`)),
    });
    const invClosed = inventory.entries.find((e) => e.snapshot.taskId.value === taskId.value);
    const invCancelled = inventory.entries.find((e) => e.snapshot.taskId.value === rawRestartTaskId.value);
    assert.equal(invClosed?.snapshot.state, 'succeeded');
    assert.equal(invCancelled?.snapshot.state, 'cancelled');

    // Remove closed task cleanly.
    const removed = await serviceCold.deleteTask(rawRestartTaskId);
    assert.equal(removed.deleted, true);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('effect-unknown-hold cannot be silently closed as succeeded without confirmation', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-mgr-hold-'));
  try {
    const taskId = id('task', 'mgr-hold-1');
    const opId = id('operation', 'mgr-hold-op-1');
    const cycleId = id('cycle', 'ui-cycle-1');
    const scope = { organId, taskId, cycleId, operationId: opId };
    const checkpoint: Checkpoint = {
      id: id('checkpoint', 'ckpt-hold-1'),
      scope,
      cycleId,
      seq: 1,
      previousCheckpointId: null,
      directiveRevision: 1,
      executionEpoch: 1,
      outcome: 'blocked',
      recoveryOutcome: 'recovery-hold-effect-unknown',
      summary: 'mutating effect state unknown',
      recoveryStateRef: {
        evidenceId: id('evidence', 'ev-hold-1'),
        kind: 'operation',
        source: 'humanagent.runtime',
        locator: 'op/hold-1',
        scope,
      },
      evidenceRefs: [],
      next: { kind: 'recover', ref: 'recover:unknown-effect' },
    };
    const committed = {
      checkpoint,
      previous: null,
      commitRef: { commitId: checkpointCommitId(checkpoint), journalSeq: 1, recordDigest: 'hold', scope },
    };
    const records = [
      { kind: 'task.created' as const, taskId, taskCounter: 1, title: '未知副作用任务', directive: 'do write', directiveRevision: 1, createdAt: '2026-11-30T01:00:00.000Z' },
      { kind: 'operation.started' as const, taskId, operationId: opId, cycleId, scope, executionEpoch: 1, operationCounter: 1, cycleCounter: 1, startedAt: '2026-11-30T01:00:01.000Z', input: 'do write' },
    ];
    const coord = new RuntimeTaskCoordinator({
      organId,
      createDriver: async () => { throw new Error('unused'); },
      attentionPort: {
        async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
        async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
      },
      journal: { replay: () => records, append: () => {}, latest: () => undefined } as never,
      checkpointStoreFor: () => ({
        readLatest: async () => committed,
        readCommitted: async () => committed,
        verify: async () => ({ valid: true }),
        readExecutionPosition: async () => null,
      }) as never,
    });
    await coord.hydrate();

    const diag = coord.diagnoseTask(taskId);
    assert.equal(diag.blockerCategory, 'effect-unknown-hold');
    assert.equal(diag.hasUnknownMutatingEffect, true);

    // Must reject closing as succeeded while unknown mutating effects are unconfirmed.
    assert.throws(() => coord.closeTask(taskId, { outcome: 'succeeded', reason: 'forced' }), /close/);

    // resolveTaskBlocker without confirmUnknownEffectsHandled must not silently unlock.
    const unconfirmed = await coord.resolveTaskBlocker(taskId);
    assert.equal(unconfirmed.resolved, false);

    // Closing explicitly as stopped is allowed as safe cancellation/stoppath.
    const stoppedClose = coord.closeTask(taskId, { outcome: 'stopped', reason: '人工终止未知副作用任务' });
    assert.equal(stoppedClose.outcome, 'stopped');
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('authorization accepts Chinese manager/continuation inputs while rejecting unrelated/negative/question inputs and executes diagnose -> resolve -> close over HTTP Responses SSE', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-mgr-http-'));
  let turnIndex = 0;
  const toolOutputs: string[] = [];
  const server = createServer(async (req, res) => {
    if (req.method === 'GET') {
      res.writeHead(200, { 'content-type': 'application/json', connection: 'close' });
      res.end(JSON.stringify({ data: [{ id: 'model-explicit-manager-test' }], status: 'ok' }));
      return;
    }
    let rawBody = '';
    for await (const chunk of req) rawBody += chunk.toString();
    const parsed = JSON.parse(rawBody) as {
      readonly tools?: readonly { readonly name?: string }[];
      readonly input?: readonly { readonly type?: string; readonly output?: string }[];
    };
    if (parsed.tools === undefined) {
      res.writeHead(200, { 'content-type': 'text/event-stream', connection: 'close' });
      res.end([
        { type: 'response.created', response: { id: 'drain' } },
        { type: 'response.output_text.done', item_id: 'drain-text', text: 'transport drained' },
        { type: 'response.completed', response: { id: 'drain' } },
      ].map((frame) => `data: ${JSON.stringify(frame)}\n\n`).join(''));
      return;
    }
    for (const item of parsed.input ?? []) {
      if (item.type === 'function_call_output' && typeof item.output === 'string') toolOutputs.push(item.output);
    }
    turnIndex += 1;
    res.writeHead(200, { 'content-type': 'text/event-stream', connection: 'close' });
    if (turnIndex === 1) {
      res.end([
        { type: 'response.created', response: { id: 'resp-m-1' } },
        // First verify guard: calling resolve_blocker before diagnose/read_result must be rejected cleanly.
        {
          type: 'response.output_item.done',
          output_index: 0,
          item: {
            type: 'function_call',
            id: 'fc-res-early',
            call_id: 'call-res-early',
            name: 'task_resolve_blocker',
            arguments: JSON.stringify({ taskId: 'mgr-flow-1', resolution: 'too early' }),
          },
        },
        {
          type: 'response.output_item.done',
          output_index: 1,
          item: {
            type: 'function_call',
            id: 'fc-diag',
            call_id: 'call-diag',
            name: 'task_diagnose',
            arguments: JSON.stringify({ taskId: 'mgr-flow-1' }),
          },
        },
        { type: 'response.completed', response: { id: 'resp-m-1' } },
      ].map((f) => `data: ${JSON.stringify(f)}\n\n`).join(''));
      return;
    }
    if (turnIndex === 2) {
      res.end([
        { type: 'response.created', response: { id: 'resp-m-2' } },
        {
          type: 'response.output_item.done',
          output_index: 0,
          item: {
            type: 'function_call',
            id: 'fc-res',
            call_id: 'call-res',
            name: 'task_resolve_blocker',
            arguments: JSON.stringify({ taskId: 'mgr-flow-1', resolution: '解除阻塞准备关闭' }),
          },
        },
        {
          type: 'response.output_item.done',
          output_index: 1,
          item: {
            type: 'function_call',
            id: 'fc-close',
            call_id: 'call-close',
            name: 'task_close',
            arguments: JSON.stringify({ taskId: 'mgr-flow-1', outcome: 'cancelled', reason: '已完成问题排查并关闭任务' }),
          },
        },
        { type: 'response.completed', response: { id: 'resp-m-2' } },
      ].map((f) => `data: ${JSON.stringify(f)}\n\n`).join(''));
      return;
    }
    res.end([
      { type: 'response.created', response: { id: 'resp-m-3' } },
      {
        type: 'response.output_item.done',
        output_index: 0,
        item: {
          type: 'function_call',
          id: 'fc-end',
          call_id: 'call-end',
          name: 'humanagent_turn_end',
          arguments: JSON.stringify({
            kind: 'simple',
            decision: {
              kind: 'answer',
              normalizedInput: '继续执行本任务，汇报结果',
              knownFacts: ['已诊断并解除阻塞，任务已关闭为 stopped'],
              decisionRefs: ['decision:mgr-closed'],
              answer: '已诊断原任务阻塞并完成关闭处理。',
            },
            checkpointRecord: { index: { action: '诊断解阻并关闭任务', result: '已关闭为 stopped' } },
          }),
        },
      },
      { type: 'response.completed', response: { id: 'resp-m-3' } },
    ].map((f) => `data: ${JSON.stringify(f)}\n\n`).join(''));
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('missing port');
  const baseUrl = `http://127.0.0.1:${address.port}`;

  try {
    const paths = await resolveRuntimePaths({ controlRoot: join(root, 'control'), workspace: process.cwd() });
    await ensureControlLayout(paths);
    const lease = await acquireDaemonLease(paths);
    const localBinding: ProviderBinding = { ...binding, endpointRef: baseUrl };
    const evidence = filesystemProviderEvidenceSink(new ImmutableAssetStore(join(root, 'assets')));
    const organJournal = new JsonlOrganJournal(join(root, 'organ.jsonl'));
    const parentJournal = new JsonlInteractionParentTurnJournal(organJournal);
    const helpers = new JsonlInteractionHelperJournal(organJournal);
    const port = new ProviderAdapter<InteractionParentProviderExecutionIdentityRef>({
      binding: localBinding,
      routeRef: 'model-explicit-manager-test',
      codec: new ResponsesProviderCodec(),
      evidence,
      transport: new V3ProviderHttpTransport<InteractionParentProviderExecutionIdentityRef>({
        binding: localBinding,
        baseUrl,
        source: 'http',
        evidence,
      }),
    });
    const interpreter = createProviderExplicitBrainInterpreter({
      organId,
      interactionScopeId: 'explicit-mgr-http',
      binding: localBinding,
      port,
      parentJournal,
      checkpointJournal: helpers,
      helperJournal: helpers,
      lease,
      turnHelperJournal: helpers,
      rawEvidence: evidence,
      rawContent: providerRawContentReader(evidence),
      clock: { now: () => new Date().toISOString() },
      helperFactory: async () => { throw new Error('unused'); },
      templateRoot: join(process.cwd(), 'packages/agent-templates/templates'),
    });

    const serviceJournal = new UiRuntimeJournal(join(root, 'ui-runtime-journal.jsonl'));
    const blockedTaskId = id('task', 'mgr-flow-1');
    const opId = id('operation', 'mgr-flow-op-1');
    const cycleId = id('cycle', 'ui-cycle-1');
    const scope = { organId, taskId: blockedTaskId, cycleId, operationId: opId };
    serviceJournal.append({
      kind: 'task.created',
      taskId: blockedTaskId,
      taskCounter: 1,
      title: '评估 humanagent 目录结构与分层合理性',
      directive: '检查目录结构和层次划分',
      directiveRevision: 1,
      createdAt: '2026-11-30T02:00:00.000Z',
    });
    serviceJournal.append({
      kind: 'operation.started',
      taskId: blockedTaskId,
      operationId: opId,
      cycleId,
      scope,
      executionEpoch: 1,
      operationCounter: 1,
      cycleCounter: 1,
      startedAt: '2026-11-30T02:00:01.000Z',
      input: '检查目录结构和层次划分',
    });

    const service = new UiRuntimeService({
      mode: 'fake',
      organId,
      binding: localBinding,
      port: new FakeReplayExecutionRuntimePort({ binding: localBinding }),
      checkpointStoreFor: (tid, cid) => new FileCheckpointStore(join(root, `task-${tid.value}-cycle-${cid.value}.jsonl`)),
      attentionPort: {
        async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
        async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
      },
      providerState: 'ready',
      journal: serviceJournal,
      closurePort: serviceJournal,
      memory: {
        coordinator: new MemoryCoordinator(),
        backend: new DeterministicMemoryBackend(),
        projectKey: 'project-mgr-http',
        roleId: 'execution',
      },
      explicitBrainInterpreter: interpreter,
      runtimeComposition: { admitExecution: async () => {} },
    });
    await service.hydrate();

    const svcAny = service as unknown as {
      isExplicitTaskContinuationAuthorized(
        interaction: { readonly rawInput: string },
        resolvedTask?: unknown,
        resolvedExecution?: unknown,
        allTasks?: unknown,
        childExecutionsByParentId?: unknown,
      ): boolean;
      isExplicitTaskManagerActionAuthorized(
        interaction: { readonly rawInput: string },
        resolvedTask?: unknown,
        resolvedExecution?: unknown,
        allTasks?: unknown,
        action?: 'organize' | 'dispatch' | 'resolve_blocker' | 'close' | 'remove',
        childExecutionsByParentId?: unknown,
      ): boolean;
    };
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: '继续执行本任务，汇报结果' }), true);
    const condInput = { rawInput: '你需要检查任务是否已经被执行,没有的话要重新执行' };
    const unexecutedSnap = { taskId: id('task', 'unexecuted-cond'), title: '未执行检查任务', state: 'created', events: [] };
    const diagBlocked = service.diagnoseTask(blockedTaskId);
    const executedBlockedSnap = {
      taskId: blockedTaskId,
      title: diagBlocked.title,
      state: diagBlocked.state,
      operationId: opId.value,
      events: diagBlocked.recentEvents,
    };
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized(condInput, undefined, unexecutedSnap, [unexecutedSnap]), true);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized(condInput, undefined, unexecutedSnap, [unexecutedSnap], 'resolve_blocker'), true);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized(condInput, undefined, unexecutedSnap, [unexecutedSnap], 'dispatch'), true);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized(condInput, undefined, unexecutedSnap, [unexecutedSnap], 'close'), false);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized(condInput, undefined, executedBlockedSnap, [executedBlockedSnap]), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized(condInput, undefined, executedBlockedSnap, [executedBlockedSnap], 'resolve_blocker'), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized(condInput, undefined, executedBlockedSnap, [executedBlockedSnap], 'dispatch'), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized(condInput, undefined, { taskId: blockedTaskId, title: diagBlocked.title, state: 'succeeded', events: [] }, [unexecutedSnap], 'resolve_blocker'), false);
    const targetedExecutedCond = { rawInput: `检查任务 ${blockedTaskId.value} 是否已经被执行，没有的话要继续执行` };
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized(targetedExecutedCond, undefined, undefined, [executedBlockedSnap, unexecutedSnap]), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized(targetedExecutedCond, undefined, undefined, [executedBlockedSnap, unexecutedSnap], 'dispatch'), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized(targetedExecutedCond, undefined, executedBlockedSnap, [executedBlockedSnap, unexecutedSnap], 'dispatch'), false);
    const targetedUnexecutedCond = { rawInput: `检查任务 ${unexecutedSnap.taskId.value} 是否已经被执行，没有的话要继续执行` };
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized(targetedUnexecutedCond, undefined, undefined, [executedBlockedSnap, unexecutedSnap], 'dispatch'), true);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized(targetedUnexecutedCond, undefined, unexecutedSnap, [executedBlockedSnap, unexecutedSnap], 'dispatch'), true);
    const parentId = id('task', 'parent-draft-only');
    const parentSnap = { taskId: parentId, title: '父草稿任务', state: 'created', events: [] };
    const parentCond = { rawInput: `检查任务 ${parentId.value} 是否已经被执行，没有的话要继续执行` };
    const childMap = new Map([[parentId.value, [executedBlockedSnap]]]);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized(parentCond, undefined, undefined, [parentSnap, executedBlockedSnap], childMap), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized(parentCond, undefined, undefined, [parentSnap, executedBlockedSnap], 'dispatch', childMap), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized(parentCond, undefined, undefined, [parentSnap, executedBlockedSnap], 'resolve_blocker', childMap), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized({ rawInput: '不需要重新执行这个任务' }), false);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: '任务为什么没有重新执行？' }), false);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: '请告诉我为什么还没重新执行任务。' }), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized({ rawInput: '请告诉我为什么还没重新执行任务。' }, undefined, undefined, undefined, 'resolve_blocker'), false);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: '请说明任务没执行的话要重新执行的原因。' }), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized({ rawInput: '请说明任务没执行的话要重新执行的原因。' }, undefined, undefined, undefined, 'resolve_blocker'), false);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: '如果没有执行，就重新执行' }), false);
    // Scoped authority check: continuation authorizes resolve/dispatch, NEVER destructive remove or cancel-close!
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized({ rawInput: '继续执行本任务，汇报结果' }, undefined, undefined, undefined, 'remove'), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized({ rawInput: '继续执行本任务，汇报结果' }, undefined, undefined, undefined, 'close'), false);
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized({
        rawInput: '你重新进行本任务的执行：你检查下~/code/humanagent 这个项目的目录结构和层次划分是否合理，有什么建议？',
      }),
      true,
    );
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized({ rawInput: '把这个阻塞任务解阻并关闭' }, undefined, undefined, undefined, 'resolve_blocker'), true);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized({ rawInput: '把这个阻塞任务解阻并关闭' }, undefined, undefined, undefined, 'close'), true);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized({ rawInput: '把这个阻塞任务解阻并关闭' }, undefined, undefined, undefined, 'remove'), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized({ rawInput: '移除已关闭的任务 mgr-flow-1' }, undefined, undefined, undefined, 'remove'), true);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: '今天天气如何' }), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized({ rawInput: '今天天气如何' }), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized({ rawInput: '不要关闭这个任务' }, undefined, undefined, undefined, 'close'), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized({ rawInput: 'Should I close the billing task?' }, undefined, undefined, undefined, 'close'), false);

    // Continuation request runs diagnose -> resolve_blocker, and refuses non-succeeded close without explicit close authority.
    const receivedId = await service.receiveExplicitInput({
      sourceRef: 'ui:mgr-test',
      rawInput: '解阻并关闭任务 mgr-flow-1',
      channel: 'business',
    });
    const steps: ExplicitInteractionStep[] = [];
    const subscription = await service.subscribeExplicitSteps(receivedId, (step) => steps.push(step));
    const settled = await service.interpretExplicitInput({ interactionId: receivedId });
    subscription.unsubscribe();

    assert.equal(settled.state, 'answered');
    assert.equal(toolOutputs.some((raw) => raw.includes('task.resolve_blocker.read-required')), true);
    assert.equal(service.taskDashboard(blockedTaskId).state, 'cancelled');
    assert.equal(service.diagnoseTask(blockedTaskId).closed?.outcome, 'cancelled');
    assert.equal(steps.some((step) => step.tool?.kind === 'diagnose-task'), true);
    assert.equal(steps.some((step) => step.tool?.kind === 'resolve-blocker'), true);
    assert.equal(steps.some((step) => step.tool?.kind === 'close-task'), true);

    // Direct regression checks for P1 hardening:
    // remove refuses unresolved blocked tasks and succeeds after explicit close.
    const blockedCoordTask = id('task', 'blocked-remove-check');
    serviceJournal.append({
      kind: 'task.created',
      taskId: blockedCoordTask,
      taskCounter: 99,
      title: '阻断删除验证任务',
      directive: 'blocked before remove',
      directiveRevision: 1,
      createdAt: '2026-11-30T03:00:00.000Z',
    });
    serviceJournal.append({
      kind: 'operation.started',
      taskId: blockedCoordTask,
      operationId: id('operation', 'blocked-remove-op'),
      cycleId: id('cycle', 'ui-cycle-99'),
      scope: { organId, taskId: blockedCoordTask, cycleId: id('cycle', 'ui-cycle-99'), operationId: id('operation', 'blocked-remove-op') },
      executionEpoch: 1,
      operationCounter: 99,
      cycleCounter: 99,
      startedAt: '2026-11-30T03:00:01.000Z',
      input: 'blocked before remove',
    });
    const removeCheckService = createTestService(root, new FakeReplayExecutionRuntimePort({ binding: localBinding }));
    await removeCheckService.hydrate();
    const svcRemoveCheck = removeCheckService as unknown as {
      explicitTaskRemover(interaction: { readonly rawInput: string }): (taskId: string) => Promise<unknown>;
    };
    const remover = svcRemoveCheck.explicitTaskRemover({ rawInput: `移除任务 ${blockedCoordTask.value}` });
    await assert.rejects(
      () => remover(blockedCoordTask.value),
      (err: unknown) => err instanceof Error
        && /task\.remove\.requires-resolution-or-close|未解阻或未关闭/.test(`${(err as { code?: string }).code ?? ''} ${err.message}`),
    );
    await removeCheckService.closeTask(blockedCoordTask, { outcome: 'stopped', reason: 'close before remove' });
    const removedClosed = await remover(blockedCoordTask.value) as { readonly deleted?: boolean };
    assert.equal(removedClosed.deleted, true);

    // Waiting task with NO operationId diagnosed during a continue-only request must NOT be closable as cancelled!
    const waitingCreated = await removeCheckService.createTask({ title: '等待队列检查', directive: 'stay created' });
    const svcCloserCheck = removeCheckService as unknown as {
      explicitTaskDiagnoser(interaction: { readonly rawInput: string }, readSelectors?: Map<string, unknown>): (taskId: string) => Promise<unknown>;
      explicitTaskCloser(interaction: { readonly rawInput: string }, readSelectors?: Map<string, unknown>, turnCreatedTaskIds?: Set<string>): (input: { readonly taskId: string; readonly outcome: 'cancelled'; readonly reason: string }) => Promise<unknown>;
    };
    const inspectMap = new Map<string, unknown>();
    const createdSet = new Set<string>();
    const continueInteraction = { rawInput: '继续执行本任务，汇报结果' };
    await svcCloserCheck.explicitTaskDiagnoser(continueInteraction, inspectMap)(waitingCreated.taskId.value);
    await assert.rejects(
      () => svcCloserCheck.explicitTaskCloser(continueInteraction, inspectMap, createdSet)({
        taskId: waitingCreated.taskId.value,
        outcome: 'cancelled',
        reason: 'unauthorized cancel',
      }),
      (err: unknown) => err instanceof Error && (err as { readonly code?: string }).code === 'task.manage.unauthorized',
    );

    // Targetless conditional continuation:
    // 1) arbitrary conditionals ('失败的话'/'如果失败了') must remain unauthorized;
    // 2) preflight with an unexecuted candidate + unrelated succeeded task allows inspection/continuation;
    // 3) execution check inspects BOTH resolvedTask (plus child siblings) and resolvedExecution.
    const svcAuthCheck = removeCheckService as unknown as {
      isExplicitTaskContinuationAuthorized(
        interaction: { readonly rawInput: string },
        resolvedTask?: unknown,
        resolvedExecution?: unknown,
        allTasks?: unknown,
        childExecutionsByParentId?: unknown,
      ): boolean;
    };
    const succeededOther = { taskId: id('task', 'succeeded-unrelated'), title: '已完结任务', state: 'succeeded', events: [] };
    const unexecutedSnap2 = { taskId: waitingCreated.taskId, title: waitingCreated.title, state: waitingCreated.state, events: [] };
    const blockedSnap2 = {
      taskId: blockedCoordTask,
      title: '阻断删除验证任务',
      state: 'blocked',
      operationId: 'blocked-remove-op',
      events: [],
    };
    const mixedAllTasks = [succeededOther, unexecutedSnap2];
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '失败的话，继续执行任务' }, undefined, undefined, mixedAllTasks), false);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '检查任务是否有审批，没有的话要重新执行' }, undefined, undefined, mixedAllTasks), false);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '检查任务是否执行，没有的话要重新执行，审批通过才执行' }, undefined, undefined, mixedAllTasks), false);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '任务未执行的话就继续执行，审批通过了才执行。' }, undefined, undefined, mixedAllTasks), false);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '他说“任务未执行的话就继续执行”。' }, undefined, undefined, mixedAllTasks), false);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '禁止任务未执行的话就继续执行。' }, undefined, undefined, mixedAllTasks), false);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '不得让任务未执行的话就继续执行。' }, undefined, undefined, mixedAllTasks), false);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '不允许任务未执行的话就继续执行。' }, undefined, undefined, mixedAllTasks), false);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '他说任务未执行的话就继续执行。' }, undefined, undefined, mixedAllTasks), false);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '任务未执行的话就继续执行是不对的。' }, undefined, undefined, mixedAllTasks), false);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '他说，继续执行任务。' }, undefined, undefined, [unexecutedSnap2]), false);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '这种做法，继续执行任务，是错误的。' }, undefined, undefined, [unexecutedSnap2]), false);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '检查人员说，继续执行任务。' }, undefined, undefined, [unexecutedSnap2]), false);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '检查结果表明，继续执行任务。' }, undefined, undefined, [unexecutedSnap2]), false);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '检查阻塞，然后继续执行任务。' }, undefined, undefined, [unexecutedSnap2]), true);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '如果失败了，继续执行任务' }, undefined, undefined, mixedAllTasks), false);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '你需要检查任务是否已经被执行，没有的话要重新执行' }, undefined, undefined, mixedAllTasks), true);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '你需要检查任务是否已经被执行，没有的话要重新执行' }, blockedSnap2, unexecutedSnap2, [blockedSnap2, unexecutedSnap2]), false);
    const executedSiblingMap = new Map([[unexecutedSnap2.taskId.value, [blockedSnap2]]]);
    assert.equal(svcAuthCheck.isExplicitTaskContinuationAuthorized({ rawInput: '你需要检查任务是否已经被执行，没有的话要重新执行' }, unexecutedSnap2, unexecutedSnap2, [unexecutedSnap2], executedSiblingMap), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized({ rawInput: '任务未执行的话，就继续执行任务，并关闭任务' }, blockedSnap2, blockedSnap2, [blockedSnap2], 'close'), false);
    assert.equal(svcAny.isExplicitTaskManagerActionAuthorized({ rawInput: '任务未执行的话，就继续执行任务，并关闭任务' }, blockedSnap2, blockedSnap2, [blockedSnap2], 'continue' as never), false);
    const shortExecutedTask = { taskId: id('task', 'ab'), title: '短标识已执行任务', state: 'succeeded', events: [] };
    assert.equal(
      svcAuthCheck.isExplicitTaskContinuationAuthorized(
        { rawInput: '检查任务 ab 是否执行，没有的话要重新执行' },
        undefined,
        undefined,
        [shortExecutedTask, unexecutedSnap2],
      ),
      false,
    );

    // Also verify HTTP routes /diagnose, /resolve-blocker, /close directly via startUiRuntime.
    const httpRoot = join(root, 'http-server');
    const runtime = await startUiRuntime({
      mode: 'fake',
      organId,
      binding,
      accessControl: await AccessControlService.open({ credentialPath: join(httpRoot, 'access.json'), create: true }),
      port: new FakeReplayExecutionRuntimePort({ binding }),
      productRoot: join(httpRoot, 'product'),
      checkpointRoot: join(httpRoot, 'checkpoints'),
      evidenceRoot: join(httpRoot, 'evidence'),
      uiRoot: join(process.cwd(), 'packages/ui/static'),
      projectKey: 'project-mgr-http-server',
      workspaceRoot: httpRoot,
      explicitBrainTemplateRoot: join(process.cwd(), 'packages/agent-templates/templates'),
      memory: {
        coordinator: new MemoryCoordinator(),
        backend: new DeterministicMemoryBackend(),
        projectKey: 'project-mgr-http-server',
        roleId: 'execution',
      },
    });
    try {
      const created = await runtime.service.createTask({ title: 'HTTP 生命周期测试', directive: 'run http check' });
      const diagResp = await fetch(`${runtime.server.url}/api/tasks/${created.taskId.value}/diagnose`);
      assert.equal(diagResp.status, 200);
      const diagJson = await diagResp.json() as { readonly blockerCategory?: string };
      assert.equal(diagJson.blockerCategory, 'none');

      const resolveResp = await fetch(`${runtime.server.url}/api/tasks/${created.taskId.value}/resolve-blocker`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ resolution: 'HTTP route check' }),
      });
      assert.equal(resolveResp.status, 200);

      const closeResp = await fetch(`${runtime.server.url}/api/tasks/${created.taskId.value}/close`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ outcome: 'cancelled', reason: 'HTTP route verification' }),
      });
      assert.equal(closeResp.status, 200);
      const closeJson = await closeResp.json() as { readonly outcome?: string; readonly snapshot?: { readonly state?: string } };
      assert.equal(closeJson.outcome, 'cancelled');
      assert.equal(closeJson.snapshot?.state, 'cancelled');
    } finally {
      await runtime.server.close();
      await runtime.close();
    }
  } finally {
    server.closeIdleConnections?.();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await rm(root, { recursive: true, force: true });
  }
});
