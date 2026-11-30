import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { createServer } from 'node:http';
import { mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { ProviderAdapter, ResponsesProviderCodec, V3ProviderHttpTransport, filesystemProviderEvidenceSink } from '../../packages/adapters/provider/src/index.js';
import { providerRawContentReader } from '../../packages/adapters/provider/src/evidence.js';
import { ImmutableAssetStore } from '../../packages/adapters/filesystem/src/index.js';
import { JsonlInteractionHelperJournal } from '../../packages/adapters/jsonl/src/interaction-helper-journal.js';
import { JsonlInteractionParentTurnJournal } from '../../packages/adapters/jsonl/src/interaction-parent-turn-journal.js';
import { JsonlOrganJournal } from '../../packages/adapters/jsonl/src/index.js';
import { DeterministicMemoryBackend } from '../../packages/adapters/memory/src/index.js';
import { AppLifecycleError } from '../../packages/app/src/index.js';
import { ScopedConversationBackend, scopedSessionFromUiRuntime } from '../../packages/app/src/conversation-scope-backend.js';
import {
  createProviderExplicitBrainInterpreter,
  type ExplicitBrainInputInterpreter,
  type ExplicitBrainInterpretationInput,
} from '../../packages/app/src/explicit-brain-runtime.js';
import { acquireDaemonLease } from '../../packages/app/src/supervisor/index.js';
import { appChildInvocationId, appChildOperationId } from '../../packages/app/src/ui-runtime/child-producer.js';
import { AccessControlService } from '../../packages/app/src/ui-runtime/access-control.js';
import { FakeReplayExecutionRuntimePort, FileCheckpointStore, startUiRuntime, UiRuntimeJournal, UiRuntimeService } from '../../packages/app/src/ui-runtime/index.js';
import { ensureControlLayout, resolveRuntimePaths } from '../../packages/config/src/index.js';
import {
  id,
  type Checkpoint,
  type ExecutionRuntimePort,
  type InteractionParentProviderExecutionIdentityRef,
  type ProviderBinding,
} from '../../packages/contracts/src/index.js';
import { checkpointCommitId } from '../../packages/runtime/src/checkpoints/coordinator.js';
import type { ExplicitInteractionStepInput } from '../../packages/runtime/src/intake/explicit-intake.js';
import { MemoryCoordinator } from '../../packages/runtime/src/memory/index.js';
import { projectDurableTaskInventory, RuntimeTaskCoordinator } from '../../packages/runtime/src/ui-runtime/coordinator.js';
import { projectMainTopic } from '../../packages/ui/projection/main-topic.js';
import { sanitizeSummaryOutput } from '../../packages/ui/projection/runtime.js';

const organId = id('organ', 'organ-continue-test');
const binding: ProviderBinding = {
  bindingId: 'binding-continue-test',
  providerId: 'provider-continue-test',
  protocol: 'responses',
  endpointRef: 'http://recorded.test',
  modelRef: 'model-continue-test',
  configDigest: 'sha256:continue-config',
  capabilityDigest: 'sha256:continue-cap',
};

const unusedInterpreter: ExplicitBrainInputInterpreter = {
  async interpret() {
    throw new Error('unused interpreter');
  },
};

function createTestService(
  root: string,
  port: ExecutionRuntimePort,
  explicitBrainInterpreter: ExplicitBrainInputInterpreter = unusedInterpreter,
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
      projectKey: 'project-continue-test',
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

test('settled blocked checkpoint allows start across live and cold replay while unsettled mid-close blocked stays ineligible', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-continue-blocked-'));
  try {
    // 1. Unsettled blocked checkpoint without final execution.terminal must NOT grant start in inventory or hydration.
    const unsettledTaskId = id('task', 'unsettled-blocked');
    const unsettledOpId = id('operation', 'unsettled-op');
    const unsettledCycleId = id('cycle', 'ui-cycle-1');
    const unsettledScope = { organId, taskId: unsettledTaskId, cycleId: unsettledCycleId, operationId: unsettledOpId };
    const unsettledRecords = [
      { kind: 'task.created' as const, taskId: unsettledTaskId, taskCounter: 1, title: '未收拢阻塞任务', directive: 'do work', directiveRevision: 1, createdAt: '2026-11-29T01:00:00.000Z' },
      { kind: 'operation.started' as const, taskId: unsettledTaskId, operationId: unsettledOpId, cycleId: unsettledCycleId, scope: unsettledScope, operationCounter: 1, cycleCounter: 1, executionEpoch: 1, startedAt: '2026-11-29T01:00:01.000Z', input: 'do work' },
    ];
    const unsettledCheckpoint: Checkpoint = {
      id: id('checkpoint', 'ckpt-unsettled'),
      scope: unsettledScope,
      cycleId: unsettledCycleId,
      seq: 1,
      previousCheckpointId: null,
      directiveRevision: 1,
      executionEpoch: 1,
      outcome: 'blocked',
      summary: 'checkpoint committed before provider close',
      recoveryStateRef: { evidenceId: id('evidence', 'rec-1'), kind: 'operation', source: 'humanagent.runtime', locator: 'op/rec', scope: unsettledScope },
      evidenceRefs: [],
      next: { kind: 'recover', ref: 'recovery' },
    };
    const committed = {
      checkpoint: unsettledCheckpoint,
      previous: null,
      commitRef: { commitId: checkpointCommitId(unsettledCheckpoint), journalSeq: 1, recordDigest: 'fixture', scope: unsettledScope },
    };
    const coldInventory = await projectDurableTaskInventory({
      records: unsettledRecords,
      checkpointFor: () => ({ readLatest: async () => committed, readCommitted: async () => committed }),
    });
    assert.deepEqual(coldInventory.entries[0]?.snapshot.allowedActions, []);

    const coldCoord = new RuntimeTaskCoordinator({
      organId,
      createDriver: async () => { throw new Error('unused'); },
      attentionPort: {
        async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
        async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
      },
      journal: {
        replay: () => unsettledRecords,
        append: () => {},
        latest: () => undefined,
      } as never,
      checkpointStoreFor: () => ({
        readLatest: async () => committed,
        readCommitted: async () => committed,
        verify: async () => ({ valid: true }),
        readExecutionPosition: async () => null,
      }) as never,
    });
    await coldCoord.hydrate();
    assert.deepEqual(coldCoord.taskSnapshot(unsettledTaskId).allowedActions, []);

    // 2. Settled blocked checkpoint with final execution.terminal grants start on live + cold replay,
    // and continueTask rejects succeeded tasks.
    const blockedPort = new FakeReplayExecutionRuntimePort({
      binding,
      stepDelayMs: 5,
      replay: [
        { kind: 'model', state: 'model', summary: 'model started' },
        { kind: 'terminal', state: 'blocked', summary: 'review gate is waiting', terminalState: 'blocked' },
      ],
    });
    const service = createTestService(root, blockedPort);
    const created = service.createTask({ title: '可继续的阻塞任务', directive: '继续执行评估' });
    await service.startExecution(created.taskId, { prompt: '继续执行评估' });
    await waitFor(
      () => service.taskDashboard(created.taskId).state === 'blocked' && service.taskDashboard(created.taskId).checkpoint !== undefined,
      'task to enter committed blocked state',
    );

    const blockedDashboard = service.taskDashboard(created.taskId);
    assert.equal(blockedDashboard.state, 'blocked');
    assert.deepEqual(blockedDashboard.allowedActions, ['start']);

    const succeedingService = createTestService(root, new FakeReplayExecutionRuntimePort({ binding, stepDelayMs: 5 }));
    await succeedingService.hydrate();
    const hydratedDashboard = succeedingService.taskDashboard(created.taskId);
    assert.equal(hydratedDashboard.state, 'blocked');
    assert.deepEqual(hydratedDashboard.allowedActions, ['start']);

    const continued = await succeedingService.continueTask(created.taskId);
    assert.equal(continued.executionEpoch, 2);
    await waitFor(() => succeedingService.taskDashboard(created.taskId).state === 'succeeded', 'continued epoch to succeed');

    await assert.rejects(
      () => succeedingService.continueTask(created.taskId),
      /已完成的任务不能从恢复继续入口重复发起/,
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('task.resume requires prior task.read_result, ordinary unrelated input never gets resumeTask', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-task-resume-tool-'));
  let requestCount = 0;
  const resumedTaskIds: string[] = [];
  const toolOutputs: string[] = [];
  const server = createServer(async (request, response) => {
    if (request.method === 'GET') {
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ data: [{ id: 'model-continue-test' }], status: 'ok' }));
      return;
    }
    const chunks: Buffer[] = [];
    for await (const chunk of request) chunks.push(Buffer.from(chunk));
    const wire = JSON.parse(Buffer.concat(chunks).toString('utf8')) as {
      tools?: readonly { name?: string }[];
      input?: readonly { type?: string; output?: string }[];
    };
    if (wire.tools === undefined) {
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      response.end([
        { type: 'response.created', response: { id: 'drain' } },
        { type: 'response.output_text.done', item_id: 'drain-text', text: 'transport drained' },
        { type: 'response.completed', response: { id: 'drain' } },
      ].map((frame) => `data: ${JSON.stringify(frame)}\n\n`).join(''));
      return;
    }
    for (const item of wire.input ?? []) {
      if (item.type === 'function_call_output' && typeof item.output === 'string') toolOutputs.push(item.output);
    }
    requestCount += 1;
    response.writeHead(200, { 'content-type': 'text/event-stream' });
    if (requestCount === 1) {
      // First call task_resume without reading result -> must be rejected with task.resume.read-required.
      assert.equal(wire.tools?.some((tool) => tool.name === 'task_resume'), true);
      response.end([
        { type: 'response.created', response: { id: 'resp-1' } },
        {
          type: 'response.output_item.done',
          output_index: 0,
          item: {
            type: 'function_call',
            id: 'fc-premature-resume',
            call_id: 'call-premature-resume',
            name: 'task_resume',
            arguments: JSON.stringify({ taskId: 'task-blocked-1' }),
          },
        },
        { type: 'response.completed', response: { id: 'resp-1' } },
      ].map((frame) => `data: ${JSON.stringify(frame)}\n\n`).join(''));
      return;
    }
    if (requestCount === 2) {
      response.end([
        { type: 'response.created', response: { id: 'resp-2' } },
        {
          type: 'response.output_item.done',
          output_index: 0,
          item: {
            type: 'function_call',
            id: 'fc-read',
            call_id: 'call-read-1',
            name: 'task_read_result',
            arguments: JSON.stringify({ taskId: 'task-blocked-1' }),
          },
        },
        { type: 'response.completed', response: { id: 'resp-2' } },
      ].map((frame) => `data: ${JSON.stringify(frame)}\n\n`).join(''));
      return;
    }
    if (requestCount === 3) {
      response.end([
        { type: 'response.created', response: { id: 'resp-3' } },
        {
          type: 'response.output_item.done',
          output_index: 0,
          item: {
            type: 'function_call',
            id: 'fc-resume',
            call_id: 'call-resume-1',
            name: 'task_resume',
            arguments: JSON.stringify({ taskId: 'task-blocked-1' }),
          },
        },
        { type: 'response.completed', response: { id: 'resp-3' } },
      ].map((frame) => `data: ${JSON.stringify(frame)}\n\n`).join(''));
      return;
    }
    response.end([
      { type: 'response.created', response: { id: 'resp-4' } },
      {
        type: 'response.output_item.done',
        output_index: 0,
        item: {
          type: 'function_call',
          id: 'fc-end',
          call_id: 'call-end-1',
          name: 'humanagent_turn_end',
          arguments: JSON.stringify({
            kind: 'simple',
            decision: {
              kind: 'answer',
              normalizedInput: '继续执行任务',
              knownFacts: ['task-blocked-1 已恢复继续执行'],
              decisionRefs: ['task-blocked-1'],
              answer: '已为你继续执行任务 task-blocked-1。',
            },
            checkpointRecord: { index: { action: '恢复继续旧任务', result: '已继续执行' } },
          }),
        },
      },
      { type: 'response.completed', response: { id: 'resp-4' } },
    ].map((frame) => `data: ${JSON.stringify(frame)}\n\n`).join(''));
  });

  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('missing server port');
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
    const transport = new V3ProviderHttpTransport<InteractionParentProviderExecutionIdentityRef>({
      binding: localBinding,
      baseUrl,
      source: 'http',
      evidence,
    });
    const port = new ProviderAdapter<InteractionParentProviderExecutionIdentityRef>({
      binding: localBinding,
      routeRef: 'model-continue-test',
      codec: new ResponsesProviderCodec(),
      evidence,
      transport,
    });
    const interpreter = createProviderExplicitBrainInterpreter({
      organId,
      interactionScopeId: 'continue-test',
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
      helperFactory: async () => { throw new Error('business execution is forbidden'); },
      templateRoot: join(process.cwd(), 'packages/agent-templates/templates'),
    });
    const steps: ExplicitInteractionStepInput[] = [];
    const request: ExplicitBrainInterpretationInput = {
      interactionId: 'int-resume-1',
      inputRevision: 1,
      sourceRef: 'ui:1',
      rawInput: '继续之前的任务',
      clarifications: [],
      taskCandidates: [{
        taskId: 'task-blocked-1',
        title: '旧阻塞任务',
        status: 'blocked',
        currentInput: '继续评估目录结构',
      }],
      readTaskResult: async (taskId) => ({
        taskId,
        title: '旧阻塞任务',
        status: 'blocked',
        publicationState: 'committed',
        resultAvailable: false,
      }),
      resumeTask: async (taskId) => {
        resumedTaskIds.push(taskId);
        return {
          taskId,
          title: '旧阻塞任务',
          status: 'running',
          continuation: 'released',
          resultAvailable: true,
        };
      },
      onStep: (step) => {
        steps.push(step);
      },
    };
    const output = await interpreter.interpret(request);
    assert.equal(toolOutputs.some((raw) => raw.includes('task.resume.read-required')), true);
    assert.deepEqual(resumedTaskIds, ['task-blocked-1']);
    assert.equal(output.kind, 'answer');
    assert.equal(
      steps.some((step) => step.kind === 'tool.finished' && step.tool?.kind === 'resume-task' && step.tool?.detail?.kind === 'task-result' && step.tool.detail.continuation === 'released'),
      true,
    );

    // Ordinary unrelated input in UiRuntimeService must NOT bind resumeTask even if a blocked task exists.
    const serviceRoot = join(root, 'unrelated-service');
    let unrelatedResumeTask: unknown = 'unset';
    const unrelatedService = createTestService(
      serviceRoot,
      new FakeReplayExecutionRuntimePort({
        binding,
        stepDelayMs: 5,
        replay: [{ kind: 'terminal', state: 'blocked', summary: 'waiting', terminalState: 'blocked' }],
      }),
      {
        interpret: async (input) => {
          unrelatedResumeTask = input.resumeTask;
          return {
            kind: 'answer',
            normalizedInput: input.rawInput,
            knownFacts: [],
            decisionRefs: [],
            answer: '与旧任务无关的回答',
          };
        },
      },
    );
    const blockedTask = unrelatedService.createTask({ title: '旧阻塞任务', directive: 'd' });
    await unrelatedService.startExecution(blockedTask.taskId, { prompt: 'd' });
    await waitFor(() => unrelatedService.taskDashboard(blockedTask.taskId).state === 'blocked', 'blocked task');
    const unrelatedId = await unrelatedService.receiveExplicitInput({
      sourceRef: 'ui:unrelated',
      rawInput: '今天天气如何',
      channel: 'business',
    });
    await unrelatedService.interpretExplicitInput({ interactionId: unrelatedId });
    assert.equal(unrelatedResumeTask, undefined);
  } finally {
    server.closeIdleConnections?.();
    await new Promise<void>((resolve, reject) => server.close((error) => (error ? reject(error) : resolve())));
    await rm(root, { recursive: true, force: true });
  }
});

test('failed interpretInteraction persists committed failure checkpoint, GET stays read-only, legacy omits uncheckpointed badge', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-round-failure-ckpt-'));
  try {
    const scopeRoot = join(root, 'scopes');
    await mkdir(scopeRoot, { recursive: true });
    let fail = true;
    const service = createTestService(root, new FakeReplayExecutionRuntimePort({ binding }), {
      interpret: async () => {
        if (fail) throw new Error('provider timed out during explicit turn');
        return {
          kind: 'answer',
          normalizedInput: '请继续评估目录结构',
          knownFacts: [],
          decisionRefs: [],
          answer: '已完成结构评估',
        };
      },
    });
    const scope = { kind: 'alex' } as const;
    const backend = new ScopedConversationBackend({
      descriptors: [{
        scope,
        scopeKey: 'alex',
        canonicalAddress: 'agent://alex',
        agentId: 'alex',
        role: 'ceo',
      }],
      sessions: new Map([['alex', scopedSessionFromUiRuntime(service)]]),
      stateRoot: scopeRoot,
    });
    const receipt = await backend.receiveInput(scope, {
      sourceRef: 'ui:fail-1',
      rawInput: '请继续评估目录结构',
      channel: 'business',
    });
    const interactionId = receipt.value.interactionId;
    await assert.rejects(
      () => backend.interpretInteraction(scope, interactionId),
      /provider timed out during explicit turn/,
    );

    const alexBeforeRead = await readFile(join(scopeRoot, 'alex.json'), 'utf8');
    const response = await backend.readMainTopic(scope);
    const alexAfterRead = await readFile(join(scopeRoot, 'alex.json'), 'utf8');
    assert.equal(alexAfterRead, alexBeforeRead, 'GET /api/main-topic must remain strictly read-only');

    const round = response.value.rounds?.find((item) => item.interactionId === interactionId);
    if (!round) throw new Error('expected explicit round to be projected');
    assert.equal(round.summary?.source, 'failure-excerpt');
    assert.match(round.summary?.text ?? '', /provider timed out during explicit turn/);
    assert.equal(round.checkpoint?.outcome, 'failed');
    assert.match(round.checkpoint?.ref ?? '', /^explicit-journal:seq:\d+:[a-f0-9]+$/);

    const alexState = JSON.parse(alexBeforeRead) as { checkpointRefs?: string[] };
    assert.equal(alexState.checkpointRefs?.includes(round.checkpoint!.ref!), true);

    // Retry preserves prior roundHistory while recording the succeeding round outcome.
    fail = false;
    await backend.interpretInteraction(scope, interactionId);
    const inspected = await service.inspectExplicitInteraction(interactionId);
    assert.equal(inspected.roundHistory?.map((entry) => entry.outcome).join(','), 'failed,answered');

    // Legacy interaction without a committed checkpointRef produces no fabricated checkpoint.
    const legacyProjection = projectMainTopic({
      projectKey: 'legacy-proj',
      projectName: 'legacy',
      workspaceCwd: '/tmp/legacy',
      mode: 'fake',
      interactions: [{
        interactionId: 'legacy-1',
        state: 'answered',
        rawInput: 'hello',
        reply: 'world',
        steps: [],
      }],
      tasks: [],
    });
    assert.equal(legacyProjection.rounds[0]?.summary?.text, 'world');
    assert.equal(legacyProjection.rounds[0]?.checkpoint, undefined);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('stale epoch-1 terminal with epoch-2 blocked checkpoint denies start on durable inventory and hydrate', async () => {
  const staleTaskId = id('task', 'task-stale-epoch-blocked');
  const staleOpId = id('operation', 'op-stale-epoch');
  const staleCycleId = id('cycle', 'cycle-1');
  const staleScope = {
    organId,
    taskId: staleTaskId,
    cycleId: staleCycleId,
    operationId: staleOpId,
  };
  const epoch2Checkpoint: Checkpoint = {
    id: id('checkpoint', 'ckpt-epoch-2-blocked'),
    scope: staleScope,
    cycleId: staleCycleId,
    seq: 1,
    previousCheckpointId: null,
    directiveRevision: 1,
    executionEpoch: 2,
    outcome: 'blocked',
    summary: 'epoch 2 blocked without epoch 2 final terminal',
    recoveryStateRef: { evidenceId: id('evidence', 'rec-epoch-2'), kind: 'operation', source: 'humanagent.runtime', locator: 'op/rec', scope: staleScope },
    evidenceRefs: [],
    next: { kind: 'recover', ref: 'recovery' },
  };
  const staleRecords = [
    { kind: 'task.created' as const, taskId: staleTaskId, title: 'epoch mismatch task', directive: 'eval', directiveRevision: 1, createdAt: '2026-11-29T01:00:00.000Z', taskCounter: 1 },
    {
      kind: 'operation.prepared' as const,
      allocation: { runtimeId: 'rt-1', taskId: staleTaskId, operationId: staleOpId, executionEpoch: 1, assignmentId: 'assign-1', scope: staleScope, inputRefs: ['in-1'], ownerId: 'humanagent.runtime', directiveRevision: 1, inputRevision: 1, orchestrated: false },
      input: 'eval',
      operationCounter: 1,
      cycleCounter: 1,
    },
    { kind: 'operation.started' as const, taskId: staleTaskId, operationId: staleOpId, cycleId: staleCycleId, scope: staleScope, executionEpoch: 1, operationCounter: 1, cycleCounter: 1, startedAt: new Date(500).toISOString(), input: 'eval', orchestrated: false },
    {
      kind: 'operation.event' as const,
      operationId: staleOpId,
      event: { eventId: 'ev-ep1-started', seq: 1, occurredAt: new Date(500).toISOString(), taskId: staleTaskId, operationId: staleOpId.value, executionEpoch: 1, kind: 'execution.started' as const, state: 'running' as const, summary: 'ep1 started', evidenceRefs: [] },
    },
    {
      kind: 'operation.event' as const,
      operationId: staleOpId,
      event: { eventId: 'ev-ep1-final', seq: 2, occurredAt: new Date(600).toISOString(), taskId: staleTaskId, operationId: staleOpId.value, executionEpoch: 1, kind: 'execution.terminal' as const, state: 'blocked' as const, terminalPhase: 'final' as const, summary: 'ep1 blocked', evidenceRefs: [] },
    },
  ];
  const committedEpoch2 = {
    checkpoint: epoch2Checkpoint,
    previous: null,
    commitRef: { commitId: checkpointCommitId(epoch2Checkpoint), journalSeq: 1, recordDigest: 'fixture', scope: staleScope },
  };
  const inventory = await projectDurableTaskInventory({
    records: staleRecords,
    checkpointFor: () => ({ readLatest: async () => committedEpoch2, readCommitted: async () => committedEpoch2 }),
  });
  assert.deepEqual(inventory.entries[0]?.snapshot.allowedActions, []);

  const coord = new RuntimeTaskCoordinator({
    organId,
    createDriver: async () => { throw new Error('unused'); },
    attentionPort: {
      async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
      async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
    },
    journal: { replay: () => staleRecords, append: () => {}, latest: () => undefined } as never,
    checkpointStoreFor: () => ({
      readLatest: async () => committedEpoch2,
      readCommitted: async () => committedEpoch2,
      verify: async () => ({ valid: true }),
      readExecutionPosition: async () => null,
    }) as never,
  });
  await coord.hydrate();
  assert.deepEqual(coord.taskSnapshot(staleTaskId).allowedActions, []);
});

test('retry keyword question omits resumeTask and retained waiting operation resumes accurately', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-finding2-3-'));
  try {
    let seenResumeTask: unknown = 'unset';
    const service = createTestService(
      root,
      new FakeReplayExecutionRuntimePort({
        binding,
        stepDelayMs: 5,
        replay: [{ kind: 'terminal', state: 'blocked', summary: 'blocked', terminalState: 'blocked' }],
      }),
      {
        interpret: async (input) => {
          seenResumeTask = input.resumeTask;
          return {
            kind: 'answer',
            normalizedInput: input.rawInput,
            knownFacts: [],
            decisionRefs: [],
            answer: 'Retry policy explains backoff intervals.',
          };
        },
      },
    );
    const blocked = service.createTask({ title: '评估目录结构', directive: 'd' });
    await service.startExecution(blocked.taskId, { prompt: 'd' });
    await waitFor(() => service.taskDashboard(blocked.taskId).state === 'blocked', 'blocked');

    const questionId = await service.receiveExplicitInput({
      sourceRef: 'ui:question',
      rawInput: 'What is a retry policy?',
      channel: 'business',
    });
    await service.interpretExplicitInput({ interactionId: questionId });
    assert.equal(seenResumeTask, undefined, 'ordinary technical question mentioning retry must not bind resumeTask');
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('retained waiting execution without inputRequest invokes resume selector and post-release waiting stays released', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-finding3-waiting-'));
  try {
    // 1. Blocked task that releases epoch 2 via startExecution and immediately asks a question (`waiting`):
    //    `task.resume` must report `continuation: 'released'` from the release receipt, not `'blocked'`.
    const blockedServiceRoot = join(root, 'blocked-to-waiting');
    await mkdir(blockedServiceRoot, { recursive: true });
    let blockedToWaitingService: UiRuntimeService | undefined;
    let triggerWaitingOnRelease = false;
    class BlockedThenWaitingPort extends FakeReplayExecutionRuntimePort {
      private lastStart?: Parameters<FakeReplayExecutionRuntimePort['start']>[0];
      override async start(input: Parameters<FakeReplayExecutionRuntimePort['start']>[0]) {
        this.lastStart = input;
        return super.start(input);
      }
      override async submit(input: Parameters<FakeReplayExecutionRuntimePort['submit']>[0]) {
        const result = await super.submit(input);
        const started = this.lastStart;
        if (triggerWaitingOnRelease && started !== undefined) {
          blockedToWaitingService?.openTaskInputRequest({
            taskId: started.taskId,
            operationId: started.operationId.value,
            executionEpoch: started.executionEpoch,
            turnId: 'turn-ep2-wait',
            question: '请确认继续范围',
            schemaRef: 'schema:test',
            reason: 'need scope',
            impact: 'scope',
          });
        }
        return result;
      }
    }
    const customPort = new BlockedThenWaitingPort({
      binding,
      stepDelayMs: 5,
      replay: [{ kind: 'terminal', state: 'blocked', summary: 'blocked before retry', terminalState: 'blocked' }],
    });
    const blockedToWaitingJournal = new UiRuntimeJournal(join(blockedServiceRoot, 'ui-runtime-journal.jsonl'));
    blockedToWaitingService = new UiRuntimeService({
      mode: 'fake',
      organId,
      binding,
      port: customPort,
      checkpointStoreFor: (taskId, cycleId) => new FileCheckpointStore(join(blockedServiceRoot, `task-${taskId.value}-cycle-${cycleId.value}.jsonl`)),
      attentionPort: {
        async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
        async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
      },
      providerState: 'ready',
      journal: blockedToWaitingJournal,
      closurePort: blockedToWaitingJournal,
      memory: {
        coordinator: new MemoryCoordinator(),
        backend: new DeterministicMemoryBackend(),
        projectKey: 'project-continue-test',
        roleId: 'execution',
      },
      explicitBrainInterpreter: {
        async interpret(input) {
          const targetId = input.taskCandidates[0]!.taskId;
          await input.readTaskResult?.(targetId);
          const resumed = await input.resumeTask?.(targetId) as { readonly continuation?: string; readonly action?: string } | undefined;
          assert.equal(resumed?.continuation, 'released', 'release receipt must drive released outcome even when state moves to waiting');
          assert.equal('action' in (resumed ?? {}), false, 'model tool result must omit internal control action');
          return {
            kind: 'answer',
            normalizedInput: input.rawInput,
            knownFacts: [],
            decisionRefs: [targetId],
            answer: '已释放新执行轮次并进入等待确认。',
          };
        },
      },
      runtimeComposition: { admitExecution: async () => {} },
    });
    const created = blockedToWaitingService.createTask({ title: '发布后立即等待的任务', directive: 'd' });
    await blockedToWaitingService.startExecution(created.taskId, { prompt: 'd' });
    await waitFor(() => blockedToWaitingService!.taskDashboard(created.taskId).state === 'blocked', 'initial blocked');
    triggerWaitingOnRelease = true;
    const interactId = await blockedToWaitingService.receiveExplicitInput({
      sourceRef: 'ui:blocked-to-wait',
      rawInput: `继续 ${created.taskId.value}`,
      channel: 'business',
    });
    await blockedToWaitingService.interpretExplicitInput({ interactionId: interactId });
    await blockedToWaitingService.stop(created.taskId).catch(() => {});
    await waitFor(
      () => ['stopped', 'succeeded', 'failed', 'blocked', 'waiting'].includes(blockedToWaitingService!.taskDashboard(created.taskId).state),
      'epoch 2 settled before cleanup',
    );
    await new Promise((resolve) => setTimeout(resolve, 60));

    // 2. Waiting execution WITHOUT inputRequest consults resolveColdExecutionResumeRequest instead of blindly rejecting `waiting`.
    const waitingTaskId = id('task', 'task-retained-waiting');
    const waitingOpId = id('operation', 'op-retained-waiting');
    const waitingCycleId = id('cycle', 'cycle-1');
    const waitingScope = { organId, taskId: waitingTaskId, cycleId: waitingCycleId, operationId: waitingOpId };
    const waitingJournal = new UiRuntimeJournal(join(root, 'ui-runtime-journal.jsonl'));
    waitingJournal.append({ kind: 'task.created', taskId: waitingTaskId, title: '可恢复等待任务', directive: 'd', directiveRevision: 1, createdAt: '2026-11-29T01:00:00.000Z', taskCounter: 1 });
    waitingJournal.append({
      kind: 'operation.prepared',
      allocation: { runtimeId: 'rt-w', taskId: waitingTaskId, operationId: waitingOpId, executionEpoch: 1, assignmentId: 'a-w', scope: waitingScope, inputRefs: ['i-w'], ownerId: 'humanagent.runtime', directiveRevision: 1, inputRevision: 1, orchestrated: false },
      input: 'd',
      operationCounter: 1,
      cycleCounter: 1,
    });
    waitingJournal.append({
      kind: 'operation.started',
      taskId: waitingTaskId,
      operationId: waitingOpId,
      cycleId: waitingCycleId,
      scope: waitingScope,
      executionEpoch: 1,
      operationCounter: 1,
      cycleCounter: 1,
      startedAt: '2026-11-29T01:00:01.000Z',
      input: 'd',
      orchestrated: false,
    });
    let resumeSelectorCalled = 0;
    const waitingService = new UiRuntimeService({
      mode: 'fake',
      organId,
      binding,
      projectKey: 'project-continue-test',
      port: new FakeReplayExecutionRuntimePort({ binding }),
      checkpointStoreFor: (taskId, cycleId) => new FileCheckpointStore(join(root, `task-${taskId.value}-cycle-${cycleId.value}.jsonl`)),
      attentionPort: {
        async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
        async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
      },
      providerState: 'ready',
      journal: waitingJournal,
      closurePort: waitingJournal,
      memory: {
        coordinator: new MemoryCoordinator(),
        backend: new DeterministicMemoryBackend(),
        projectKey: 'project-continue-test',
        roleId: 'execution',
      },
      explicitBrainInterpreter: {
        async interpret(input) {
          await input.readTaskResult?.(waitingTaskId.value);
          const resumed = await input.resumeTask?.(waitingTaskId.value) as { readonly continuation?: string; readonly action?: string } | undefined;
          assert.equal(resumed?.continuation, 'released');
          assert.equal('action' in (resumed ?? {}), false, 'model tool result must omit internal control action');
          return {
            kind: 'answer',
            normalizedInput: input.rawInput,
            knownFacts: [],
            decisionRefs: [waitingTaskId.value],
            answer: '已恢复保留操作。',
          };
        },
      },
      runtimeComposition: {
        admitExecution: async () => {},
        createExecutionPorts: () => ({
          createDriver: () => { throw new Error('unused'); },
          resolveColdExecutionResumeRequest: async ({ taskId, operationId }) => {
            resumeSelectorCalled += 1;
            return {
              organId,
              taskId,
              operationId,
              runtimeId: 'rt-w',
              assignmentId: 'a-w',
              scope: waitingScope,
              inputRefs: ['i-w'],
              input: 'd',
              ownerId: 'humanagent.runtime',
              businessTurnId: 'turn-w-1',
              predecessorCommit: { kind: 'input-request', requestId: 'req-w-1', question: 'prev', expectedRevision: 1, answer: 'ok' },
            } as never;
          },
        }),
      },
    });
    await waitingService.hydrate();
    waitingService.resumeExecution = async (taskId, input) => ({
      state: 'released',
      taskId: taskId.value,
      operationId: input.operationId.value,
      businessTurnId: 'turn-w-1',
      executionEpoch: 1,
    });
    const directId = await waitingService.receiveExplicitInput({
      sourceRef: 'ui:resume-retained-2',
      rawInput: `继续 ${waitingTaskId.value}`,
      channel: 'business',
    });
    await waitingService.interpretExplicitInput({ interactionId: directId });
    assert.ok(resumeSelectorCalled >= 1);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('partial ref stays journal-backed, split append preserves committed answer, failure append never masks primary error, and cold read never writes', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-finding4-5-6-'));
  try {
    const scopeRoot = join(root, 'scopes');
    await mkdir(scopeRoot, { recursive: true });
    const journal = new UiRuntimeJournal(join(root, 'ui-runtime-journal.jsonl'));
    let mode: 'fail-second-append' | 'fail-failure-append' = 'fail-second-append';
    const origAppend = journal.append.bind(journal);
    journal.append = ((record) => {
      if (record.kind === 'explicit-brain.state' && record.state) {
        const serialized = JSON.stringify(record.state);
        if (mode === 'fail-second-append' && serialized.includes('explicit-journal:seq:') && serialized.includes('已回答完成')) {
          // 1st append (outcome = answered) succeeded; 2nd append (attaching roundCheckpointRef) fails.
          throw new Error('injected second append failure');
        }
        if (mode === 'fail-failure-append' && serialized.includes('处理未完成')) {
          throw new Error('injected failure append error');
        }
      }
      return origAppend(record);
    }) as typeof journal.append;

    let failInterpret = false;
    const service = new UiRuntimeService({
      mode: 'fake',
      organId,
      binding,
      port: new FakeReplayExecutionRuntimePort({ binding }),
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
        projectKey: 'project-continue-test',
        roleId: 'execution',
      },
      explicitBrainInterpreter: {
        async interpret() {
          if (failInterpret) throw new Error('original primary interpret timeout');
          return {
            kind: 'answer',
            normalizedInput: 'q1',
            knownFacts: [],
            decisionRefs: [],
            answer: '已回答完成',
          };
        },
      },
      runtimeComposition: { admitExecution: async () => {} },
    });

    // Cold read with prebound session + empty store must NOT write anything to stateRoot.
    const scope = { kind: 'alex' } as const;
    const preboundBackend = new ScopedConversationBackend({
      descriptors: [{ scope, scopeKey: 'alex', canonicalAddress: 'agent://alex', agentId: 'alex', role: 'ceo' }],
      sessions: new Map([['alex', scopedSessionFromUiRuntime(service)]]),
      stateRoot: scopeRoot,
    });
    await preboundBackend.readMainTopic(scope);
    await assert.rejects(() => readFile(join(scopeRoot, 'alex.json'), 'utf8'), /ENOENT/);

    // Cold read with createSession + empty store must NOT invoke createSession or write stateRoot.
    let createCalls = 0;
    const factoryBackend = new ScopedConversationBackend({
      descriptors: [{ scope, scopeKey: 'alex', canonicalAddress: 'agent://alex', agentId: 'alex', role: 'ceo' }],
      createSession: () => { createCalls += 1; return scopedSessionFromUiRuntime(service); },
      stateRoot: scopeRoot,
    });
    await factoryBackend.readMainTopic(scope);
    assert.equal(createCalls, 0);
    await assert.rejects(() => readFile(join(scopeRoot, 'alex.json'), 'utf8'), /ENOENT/);

    // Outcome append succeeds + 2nd ref-attach append fails -> interpretExplicitInput resolves cleanly
    // without failing the caller, and live state remains `answered`.
    const answerId = await service.receiveExplicitInput({ sourceRef: 'ui:1', rawInput: 'q1', channel: 'business' });
    const answerResult = await service.interpretExplicitInput({ interactionId: answerId });
    assert.equal(answerResult.state, 'answered', 'committed answer must stay answered and return cleanly when ref-attach append fails');

    // Primary interpret failure must NOT be replaced by secondary failure append error.
    mode = 'fail-failure-append';
    failInterpret = true;
    const failId = await service.receiveExplicitInput({ sourceRef: 'ui:2', rawInput: 'q2', channel: 'business' });
    await assert.rejects(() => service.interpretExplicitInput({ interactionId: failId }), /original primary interpret timeout/);

    // Finding 9 + 10 projection invariants: matching failure propagates statusFacts.error,
    // and unlinked task rounds sort by immutable start time across live updates.
    const projection = projectMainTopic({
      projectKey: 'proj',
      projectName: 'proj',
      workspaceCwd: '/tmp/proj',
      mode: 'fake',
      interactions: [{
        interactionId: 'i-newer',
        rawInput: '第二轮请求',
        occurredAt: '2026-11-29T00:00:20.000Z',
        state: 'matching',
        failureSummary: 'provider timed out',
        failure: { code: 'explicit-brain.interpret-failed', message: 'provider timed out' },
        steps: [],
      }],
      tasks: [{
        taskId: id('task', 't-older-unlinked'),
        title: '更早启动的独立任务',
        state: 'blocked',
        stateLabel: '受阻',
        currentNode: 'provider.execute',
        nextStep: '恢复继续',
        output: '',
        startedAt: '2026-11-29T00:00:10.000Z',
        updatedAt: '2026-11-29T00:00:30.000Z',
        events: [{
          eventId: 'ev-older-1',
          seq: 1,
          occurredAt: '2026-11-29T00:00:10.000Z',
          taskId: id('task', 't-older-unlinked'),
          operationId: 'op-older',
          executionEpoch: 1,
          kind: 'execution.started',
          state: 'running',
          summary: 'started',
          evidenceRefs: [],
        }],
      }],
    });
    const matchingTurn = projection.turns.find((turn) => turn.interactionId === 'i-newer' && turn.role === 'jenny');
    assert.equal(matchingTurn?.statusFacts?.error?.code, 'explicit-brain.interpret-failed');
    assert.equal(matchingTurn?.statusFacts?.error?.message, 'provider timed out');
    assert.deepEqual(projection.rounds.map((round) => round.roundKey), [
      'task:t-older-unlinked',
      'interaction:i-newer',
    ]);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('review #3 edge cases: target mismatch, negative phrasing, held recover, partial without journal, stale ref, failure clearing', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-review3-edges-'));
  try {
    // 1. Authorization rejects negative phrasing, question phrasing, and mismatched named task titles.
    const service = createTestService(root, new FakeReplayExecutionRuntimePort({
      binding,
      stepDelayMs: 5,
      replay: [{ kind: 'terminal', state: 'blocked', summary: 'blocked', terminalState: 'blocked' }],
    }), {
      interpret: async (input) => {
        const payroll = input.taskCandidates.find((t) => t.title === 'Payroll Migration')!;
        if (input.rawInput === 'Resume the task Billing Audit.') {
          // Even if resumeTask is bound (because Billing Audit exists), calling it on Payroll Migration MUST fail!
          await assert.rejects(async () => {
            await input.readTaskResult?.(payroll.taskId);
            await input.resumeTask?.(payroll.taskId);
          }, /task\.continue\.unauthorized|未授权/);
        }
        return { kind: 'answer', normalizedInput: input.rawInput, knownFacts: [], decisionRefs: [], answer: 'ok' };
      },
    });
    const billing = service.createTask({ title: 'Billing Audit', directive: 'billing' });
    const payroll = service.createTask({ title: 'Payroll Migration', directive: 'payroll' });
    await service.startExecution(billing.taskId, { prompt: 'billing' });
    await service.startExecution(payroll.taskId, { prompt: 'payroll' });
    await waitFor(() => service.taskDashboard(payroll.taskId).state === 'blocked', 'payroll blocked');

    const svcAny = service as unknown as {
      isExplicitTaskContinuationAuthorized(
        interaction: { readonly rawInput: string; readonly clarifications?: readonly { readonly answer?: string }[] },
        resolvedTask?: unknown,
        resolvedExecution?: unknown,
      ): boolean;
      continueTaskWithReceipt(taskId: ReturnType<typeof id<'task'>>): Promise<{ readonly continuation: string }>;
      recoverTask: typeof service.recoverTask;
      taskDashboard: typeof service.taskDashboard;
    };
    const payrollSnap = (service as unknown as { coordinator: RuntimeTaskCoordinator }).coordinator.taskSnapshot(payroll.taskId);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: 'Do not resume the task Billing Audit.' }), false);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: 'Should I resume the task Billing Audit?' }), false);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: 'Resume the task Billing Audit.' }, payrollSnap, payrollSnap), false);

    // 2. recoverTask returning recovery-hold-effect-unknown must yield continuation: 'blocked', not 'released'.
    const origDashboard = svcAny.taskDashboard.bind(service);
    const origRecover = svcAny.recoverTask.bind(service);
    svcAny.taskDashboard = () => ({ ...origDashboard(payroll.taskId), state: 'blocked', allowedActions: ['recover'] });
    svcAny.recoverTask = async () => {
      const snap = (service as unknown as { coordinator: RuntimeTaskCoordinator }).coordinator.taskSnapshot(payroll.taskId);
      (snap as { checkpoint?: unknown }).checkpoint = {
        ...(snap.checkpoint ?? {
          id: id('checkpoint', 'ckpt-hold'),
          scope: { organId, taskId: payroll.taskId, cycleId: id('cycle', 'c1'), operationId: id('operation', 'op-h') },
          cycleId: id('cycle', 'c1'),
          seq: 1,
          previousCheckpointId: null,
          directiveRevision: 1,
          executionEpoch: 1,
          summary: 'held',
          recoveryStateRef: { evidenceId: id('evidence', 'ev-h'), kind: 'operation', source: 'humanagent.runtime', locator: 'op/h', scope: { organId, taskId: payroll.taskId, cycleId: id('cycle', 'c1'), operationId: id('operation', 'op-h') } },
          evidenceRefs: [],
          next: { kind: 'recover', ref: 'hold' },
        }),
        outcome: 'blocked',
        recoveryOutcome: 'recovery-hold-effect-unknown',
      };
      return {
        ...origDashboard(payroll.taskId),
        state: 'blocked',
        checkpoint: { checkpointId: 'ckpt-hold', outcome: 'blocked', summary: 'held' },
      } as never;
    };
    const heldReceipt = await svcAny.continueTaskWithReceipt(payroll.taskId);
    assert.equal(heldReceipt.continuation, 'blocked');
    svcAny.taskDashboard = origDashboard;
    svcAny.recoverTask = origRecover;

    // 3. Partial turn without a bound journal must reject instead of returning an unjournaled partialRef.
    const noJournalService = new UiRuntimeService({
      mode: 'fake',
      organId,
      binding,
      port: new FakeReplayExecutionRuntimePort({ binding }),
      checkpointStoreFor: (taskId, cycleId) => new FileCheckpointStore(join(root, `nj-${taskId.value}-${cycleId.value}.jsonl`)),
      closurePort: { append() {}, latest() { return undefined; }, replay() { return []; } } as never,
      attentionPort: {
        async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
        async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
      },
      providerState: 'ready',
      memory: {
        coordinator: new MemoryCoordinator(),
        backend: new DeterministicMemoryBackend(),
        projectKey: 'project-continue-test',
        roleId: 'execution',
      },
      explicitBrainInterpreter: {
        async interpret(input) {
          return {
            kind: 'partial',
            partialRef: `partial:${input.interactionId}`,
            interactionId: input.interactionId,
            inputRevision: input.inputRevision,
            turnId: 'nj-turn',
            failedAttempt: 3,
            maxAttempts: 3,
            userMessage: '未完成',
            recoverable: true,
            errors: [{ path: 'goal', message: 'missing' }],
          };
        },
      },
      runtimeComposition: { admitExecution: async () => {} },
    });
    const njId = await noJournalService.receiveExplicitInput({ sourceRef: 'ui:nj', rawInput: 'test', channel: 'business' });
    await assert.rejects(() => noJournalService.interpretExplicitInput({ interactionId: njId }), /explicit-brain\.journal-required|持久化日志/);

    // 4. Stale partial roundCheckpointRef is cleared when a later failure occurs, and retry clears failure before clarification.
    let phase: 'partial' | 'fail-retry-without-ref' | 'clarify' = 'partial';
    const partialJournal = new UiRuntimeJournal(join(root, 'partial-fail-journal.jsonl'));
    const origAppend = partialJournal.append.bind(partialJournal);
    partialJournal.append = ((record) => {
      if (phase === 'fail-retry-without-ref' && record.kind === 'explicit-brain.state' && record.state) {
        const str = JSON.stringify(record.state);
        if (str.includes('explicit-journal:seq:') && str.includes('continued failure boom')) {
          throw new Error('fail attaching failure ref');
        }
      }
      return origAppend(record);
    }) as typeof partialJournal.append;
    const retryService = new UiRuntimeService({
      mode: 'fake',
      organId,
      binding,
      port: new FakeReplayExecutionRuntimePort({ binding }),
      checkpointStoreFor: (taskId, cycleId) => new FileCheckpointStore(join(root, `pf-${taskId.value}-${cycleId.value}.jsonl`)),
      attentionPort: {
        async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
        async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
      },
      providerState: 'ready',
      journal: partialJournal,
      closurePort: partialJournal,
      memory: {
        coordinator: new MemoryCoordinator(),
        backend: new DeterministicMemoryBackend(),
        projectKey: 'project-continue-test',
        roleId: 'execution',
      },
      explicitBrainInterpreter: {
        async interpret(input) {
          if (phase === 'partial') {
            return {
              kind: 'partial',
              partialRef: `partial:${input.interactionId}`,
              interactionId: input.interactionId,
              inputRevision: input.inputRevision,
              turnId: 'pf-turn',
              failedAttempt: 3,
              maxAttempts: 3,
              userMessage: '部分完成',
              recoverable: true,
              errors: [{ path: 'goal', message: 'missing' }],
            };
          }
          if (phase === 'fail-retry-without-ref') throw new Error('continued failure boom');
          return {
            kind: 'clarification',
            normalizedInput: input.rawInput,
            knownFacts: [],
            decisionRefs: [],
            question: '请确认具体范围？',
          };
        },
      },
      runtimeComposition: { admitExecution: async () => {} },
    });
    const scope = { kind: 'alex' } as const;
    const scopeRoot = join(root, 'pf-scopes');
    await mkdir(scopeRoot, { recursive: true });
    const backend = new ScopedConversationBackend({
      descriptors: [{ scope, scopeKey: 'alex', canonicalAddress: 'agent://alex', agentId: 'alex', role: 'ceo' }],
      sessions: new Map([['alex', scopedSessionFromUiRuntime(retryService)]]),
      stateRoot: scopeRoot,
    });
    const pfId = (await backend.receiveInput(scope, { sourceRef: 'ui:pf', rawInput: 'hello', channel: 'business' })).value.interactionId;
    await backend.interpretInteraction(scope, pfId);
    const partialSnap = await retryService.inspectExplicitInteraction(pfId);
    assert.equal(partialSnap.roundCheckpointRef, undefined, 'C07 partial must not claim a semantic round checkpoint');
    const topicAfterPartial = await backend.readMainTopic(scope);
    const partialRound = topicAfterPartial.value.rounds?.find((r) => r.interactionId === pfId);
    assert.equal(partialRound?.checkpoint, undefined, 'C07 partial round must not project 已做 checkpoint badge');

    phase = 'fail-retry-without-ref';
    await assert.rejects(() => backend.continueInteraction(scope, pfId, `partial:${pfId}`), /continued failure boom/);
    const afterFailedContinue = await retryService.inspectExplicitInteraction(pfId);
    assert.equal(afterFailedContinue.roundCheckpointRef, undefined, 'failed continuation must clear prior partial roundCheckpointRef');
    const topicAfterFail = await backend.readMainTopic(scope);
    const roundAfterFail = topicAfterFail.value.rounds?.find((r) => r.interactionId === pfId);
    assert.equal(roundAfterFail?.checkpoint, undefined, 'failed continuation without checkpoint ref must not project checkpoint');

    phase = 'clarify';
    await backend.continueInteraction(scope, pfId, `partial:${pfId}`);
    const topicAfterClarify = await backend.readMainTopic(scope);
    const clarifyTurn = topicAfterClarify.value.turns.find((t) => t.interactionId === pfId && t.role === 'jenny' && t.statusFacts !== undefined);
    assert.equal(clarifyTurn?.statusFacts?.error, undefined, 'prior failure must not settle subsequent clarification turn');

    // 5. Additional review #4 checks:
    // (a) Question/negation/substring title mismatch & latest clarification refusal
    const shortBilling = service.createTask({ title: 'Billing', directive: 'short billing' });
    const shortBillingSnap = (service as unknown as { coordinator: RuntimeTaskCoordinator }).coordinator.taskSnapshot(shortBilling.taskId);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: `Can I resume the task ${billing.taskId.value}?` }), false);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: `I will not resume the task ${billing.taskId.value}.` }), false);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: 'Resume the task Billing Audit.' }, shortBillingSnap, shortBillingSnap), false);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: 'Resume job Billing Audit.' }, shortBillingSnap, shortBillingSnap), false);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: 'Resume blocked job Billing Audit.' }, shortBillingSnap, shortBillingSnap), false);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: 'I am not asking you to resume job Billing.' }, shortBillingSnap, shortBillingSnap), false);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: 'Please explain how to resume job Billing.' }, shortBillingSnap, shortBillingSnap), false);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({
      rawInput: 'Continue',
      clarifications: [{ answer: 'Continue' }, { answer: 'Do not resume it' }],
    }), false);

    // Stale expectedQuestion / expectedClarificationIndex on answerExplicitClarification must be rejected with 409 invalid-state.
    let clarifyStep = 0;
    const clarifyGuardService = new UiRuntimeService({
      mode: 'fake',
      organId,
      binding,
      port: new FakeReplayExecutionRuntimePort({ binding }),
      checkpointStoreFor: (taskId, cycleId) => new FileCheckpointStore(join(root, `cl-${taskId.value}-${cycleId.value}.jsonl`)),
      closurePort: new UiRuntimeJournal(join(root, 'cl-journal.jsonl')),
      journal: new UiRuntimeJournal(join(root, 'cl-journal.jsonl')),
      attentionPort: {
        async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
        async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
      },
      providerState: 'ready',
      memory: {
        coordinator: new MemoryCoordinator(),
        backend: new DeterministicMemoryBackend(),
        projectKey: 'project-continue-test',
        roleId: 'execution',
      },
      explicitBrainInterpreter: {
        async interpret(input) {
          clarifyStep += 1;
          if (clarifyStep === 1) {
            return {
              kind: 'clarification',
              normalizedInput: input.rawInput,
              knownFacts: [],
              decisionRefs: [],
              question: 'Question 1?',
            };
          }
          if (clarifyStep === 2) {
            return {
              kind: 'clarification',
              normalizedInput: input.rawInput,
              knownFacts: [],
              decisionRefs: [],
              question: 'Question 2?',
            };
          }
          return { kind: 'answer', normalizedInput: input.rawInput, knownFacts: [], decisionRefs: [], answer: 'done' };
        },
      },
      runtimeComposition: { admitExecution: async () => {} },
    });
    const guardInteractionId = await clarifyGuardService.receiveExplicitInput({
      sourceRef: 'ui:clarify-guard',
      rawInput: 'Ambiguous request',
      channel: 'business',
    });
    await clarifyGuardService.interpretExplicitInput({ interactionId: guardInteractionId });
    await clarifyGuardService.answerExplicitClarification({
      interactionId: guardInteractionId,
      answer: 'Answer 1',
      expectedQuestion: 'Question 1?',
      expectedClarificationIndex: 0,
    });
    await clarifyGuardService.interpretExplicitInput({ interactionId: guardInteractionId });
    await assert.rejects(
      () => clarifyGuardService.answerExplicitClarification({
        interactionId: guardInteractionId,
        answer: 'Late answer for Q1',
        expectedQuestion: 'Question 1?',
        expectedClarificationIndex: 0,
      }),
      (err: unknown) => err instanceof Error
        && /clarification question has already changed/.test(err.message)
        && (err as { httpStatus?: number }).httpStatus === 409,
    );
    await clarifyGuardService.answerExplicitClarification({
      interactionId: guardInteractionId,
      answer: 'Answer 2',
      expectedQuestion: 'Question 2?',
      expectedClarificationIndex: 1,
    });

    // Review #6 checks:
    // (a) No-space Chinese task target (`继续任务导出对账清单`), clarification `继续` preserving target, and ambiguous bare `继续` refusal
    const reconTask = service.createTask({ title: '导出对账清单', directive: 'export recon' });
    const weeklyTask = service.createTask({ title: '发布周报', directive: 'publish weekly' });
    await service.startExecution(reconTask.taskId, { prompt: 'export recon' });
    await service.startExecution(weeklyTask.taskId, { prompt: 'publish weekly' });
    await waitFor(() => service.taskDashboard(reconTask.taskId).state === 'blocked'
      && service.taskDashboard(weeklyTask.taskId).state === 'blocked', 'both Chinese tasks blocked');
    const reconSnap = (service as unknown as { coordinator: RuntimeTaskCoordinator }).coordinator.taskSnapshot(reconTask.taskId);
    const weeklySnap = (service as unknown as { coordinator: RuntimeTaskCoordinator }).coordinator.taskSnapshot(weeklyTask.taskId);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: '继续任务导出对账清单' }, reconSnap, reconSnap), true);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: '继续任务导出对账清单' }, weeklySnap, weeklySnap), false);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({
      rawInput: '继续任务导出对账清单',
      clarifications: [{ answer: '继续' }],
    }, weeklySnap, weeklySnap), false);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({
      rawInput: '继续任务导出对账清单',
      clarifications: [{ answer: '继续' }],
    }, reconSnap, reconSnap), true);
    assert.equal(svcAny.isExplicitTaskContinuationAuthorized({ rawInput: '继续' }, reconSnap, reconSnap), false);

    // (b) Stale continuation source selector rejection + idempotency + updated directive revision on continue
    await service.updateTask(reconTask.taskId, { directive: 'Updated Recon Directive V2' });
    const ep1Snap = (service as unknown as { coordinator: RuntimeTaskCoordinator }).coordinator.taskSnapshot(reconTask.taskId);
    const firstContinue = await service.continueTask(reconTask.taskId, {
      expectedOperationId: ep1Snap.operationId!,
      expectedExecutionEpoch: ep1Snap.executionEpoch,
      idempotencyKey: 'cont-key-1',
    });
    const dedupedContinue = await service.continueTask(reconTask.taskId, {
      expectedOperationId: ep1Snap.operationId!,
      expectedExecutionEpoch: ep1Snap.executionEpoch,
      idempotencyKey: 'cont-key-1',
    });
    assert.equal(dedupedContinue.operationId, firstContinue.operationId, 'same idempotencyKey must coalesce duplicate continue');
    await waitFor(() => service.taskDashboard(reconTask.taskId).state === 'blocked', 'recon ep2 settled blocked');
    const ep2Snap = (service as unknown as { coordinator: RuntimeTaskCoordinator }).coordinator.taskSnapshot(reconTask.taskId);
    assert.equal(ep2Snap.executionEpoch, (ep1Snap.executionEpoch ?? 1) + 1);
    assert.equal(ep2Snap.input, 'Updated Recon Directive V2', 'continue after directive edit must run latest directive instead of stale input');
    await assert.rejects(
      () => service.continueTask(reconTask.taskId, {
        expectedOperationId: ep1Snap.operationId!,
        expectedExecutionEpoch: ep1Snap.executionEpoch,
        idempotencyKey: 'delayed-tab-2',
      }),
      (err: unknown) => err instanceof Error
        && (err as { httpStatus?: number }).httpStatus === 409
        && (err as { code?: string }).code === 'task.continue.stale-source',
    );
    assert.equal(
      (service as unknown as { coordinator: RuntimeTaskCoordinator }).coordinator.taskSnapshot(reconTask.taskId).executionEpoch,
      ep2Snap.executionEpoch,
      'rejected stale continue must not allocate a third execution',
    );

    // (c) task.resume model-facing tool result excludes internal control selectors (operationId, executionEpoch, action)
    const trRoot = join(root, 'tool-result-sub');
    await mkdir(trRoot, { recursive: true });
    let resumedToolResult: Record<string, unknown> | undefined;
    const toolResultService = createTestService(trRoot, new FakeReplayExecutionRuntimePort({
      binding,
      stepDelayMs: 5,
      replay: [{ kind: 'terminal', state: 'blocked', summary: 'blocked once', terminalState: 'blocked' }],
    }), {
      interpret: async (input) => {
        if (input.rawInput.includes('继续任务导出对账清单')) {
          const target = input.taskCandidates.find((c) => c.title === '导出对账清单')!;
          await input.readTaskResult?.(target.taskId);
          resumedToolResult = await input.resumeTask?.(target.taskId) as Record<string, unknown>;
        }
        return { kind: 'answer', normalizedInput: input.rawInput, knownFacts: [], decisionRefs: [], answer: 'resumed ok' };
      },
    });
    const trTask = toolResultService.createTask({ title: '导出对账清单', directive: 'export recon' });
    await toolResultService.startExecution(trTask.taskId, { prompt: 'export recon' });
    await waitFor(() => toolResultService.taskDashboard(trTask.taskId).state === 'blocked', 'toolResultService blocked');
    const trIntId = await toolResultService.receiveExplicitInput({ sourceRef: 'ui:tr', rawInput: '继续任务导出对账清单', channel: 'business' });
    await toolResultService.interpretExplicitInput({ interactionId: trIntId });
    assert.ok(resumedToolResult, 'task.resume tool must return result');
    assert.equal('operationId' in resumedToolResult!, false, 'model tool result must exclude internal operationId');
    assert.equal('executionEpoch' in resumedToolResult!, false, 'model tool result must exclude internal executionEpoch');
    assert.equal('action' in resumedToolResult!, false, 'model tool result must exclude internal control action');

    // (b) Duplicate concurrent interpretExplicitInput calls on the SAME interactionId must coalesce
    //     synchronously without entering the interpreter more than once.
    let sameIdInterpretCalls = 0;
    let releaseBusyTurn!: () => void;
    const busyGate = new Promise<void>((resolve) => { releaseBusyTurn = resolve; });
    const busyService = new UiRuntimeService({
      mode: 'fake',
      organId,
      binding,
      port: new FakeReplayExecutionRuntimePort({ binding }),
      checkpointStoreFor: (taskId, cycleId) => new FileCheckpointStore(join(root, `busy-${taskId.value}-${cycleId.value}.jsonl`)),
      closurePort: new UiRuntimeJournal(join(root, 'busy-journal.jsonl')),
      journal: new UiRuntimeJournal(join(root, 'busy-journal.jsonl')),
      attentionPort: {
        async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
        async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
      },
      providerState: 'ready',
      memory: {
        coordinator: new MemoryCoordinator(),
        backend: new DeterministicMemoryBackend(),
        projectKey: 'project-continue-test',
        roleId: 'execution',
      },
      explicitBrainInterpreter: {
        async interpret(input) {
          if (input.rawInput === 'first') {
            sameIdInterpretCalls += 1;
            await busyGate;
            return { kind: 'answer', normalizedInput: 'first', knownFacts: [], decisionRefs: [], answer: 'done' };
          }
          const busyErr = Object.assign(new Error('scope busy'), { code: 'explicit-brain.interaction-scope-busy' });
          throw busyErr;
        },
      },
      runtimeComposition: { admitExecution: async () => {} },
    });
    const busyId1 = await busyService.receiveExplicitInput({ sourceRef: 'ui:b1', rawInput: 'first', channel: 'business' });
    const busyId2 = await busyService.receiveExplicitInput({ sourceRef: 'ui:b2', rawInput: 'second', channel: 'business' });
    const firstPromise = busyService.interpretExplicitInput({ interactionId: busyId1 });
    const dupPromiseA = busyService.interpretExplicitInput({ interactionId: busyId1 });
    const dupPromiseB = busyService.interpretExplicitInput({ interactionId: busyId1 });
    await assert.rejects(() => busyService.interpretExplicitInput({ interactionId: busyId2 }), /scope busy/);
    assert.equal((await busyService.inspectExplicitInteraction(busyId2)).failure, undefined, 'busy error must not set active round failure');
    releaseBusyTurn();
    const [r1, r2, r3] = await Promise.all([firstPromise, dupPromiseA, dupPromiseB]);
    assert.equal(sameIdInterpretCalls, 1, 'concurrent duplicate calls on same interaction must coalesce onto single interpret invocation');
    assert.equal(r1.state, 'answered');
    assert.equal(r2.state, 'answered');
    assert.equal(r3.state, 'answered');

    // (c) Unlinked blocked task must produce non-empty messageRefs and keep card visible in Main Topic
    const unlinkedBlocked = projectMainTopic({
      projectKey: 'proj',
      projectName: 'proj',
      workspaceCwd: '/tmp/proj',
      mode: 'fake',
      interactions: [],
      tasks: [{
        taskId: id('task', 'unlinked-blocked-1'),
        title: '独立阻塞任务',
        state: 'blocked',
        stateLabel: '已受阻',
        currentNode: 'provider.execute',
        nextStep: '继续',
        output: '',
        updatedAt: '2026-11-29T00:00:30.000Z',
        checkpoint: { checkpointId: 'ckpt-u1', outcome: 'blocked', summary: 'blocked summary' },
        allowedActions: ['start'],
      }],
    });
    assert.equal(unlinkedBlocked.rounds[0]?.messageRefs.length, 1);
    assert.equal(unlinkedBlocked.rounds[0]?.lane, 'active');

    // (d) Service-level unlinked task keeps immutable createdAt ordering across child updates
    let tick = 10;
    const orderJournal = new UiRuntimeJournal(join(root, 'order-journal.jsonl'));
    const orderService = new UiRuntimeService({
      mode: 'fake',
      organId,
      binding,
      now: () => new Date(Date.UTC(2026, 10, 29, 0, 0, tick)),
      port: new FakeReplayExecutionRuntimePort({ binding, stepDelayMs: 5 }),
      checkpointStoreFor: (taskId, cycleId) => new FileCheckpointStore(join(root, `ord-${taskId.value}-${cycleId.value}.jsonl`)),
      closurePort: orderJournal,
      journal: orderJournal,
      attentionPort: {
        async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
        async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
      },
      providerState: 'ready',
      memory: {
        coordinator: new MemoryCoordinator(),
        backend: new DeterministicMemoryBackend(),
        projectKey: 'project-continue-test',
        roleId: 'execution',
      },
      explicitBrainInterpreter: {
        async interpret(input) {
          return { kind: 'answer', normalizedInput: input.rawInput, knownFacts: [], decisionRefs: [], answer: 'ok' };
        },
      },
      runtimeComposition: { admitExecution: async () => {} },
    });
    const oldParent = orderService.createTask({ title: 'T10 Unlinked Task', directive: 'd' });
    tick = 20;
    const midInteract = await orderService.receiveExplicitInput({ sourceRef: 'ui:ord-mid', rawInput: 'T20 round', channel: 'business' });
    await orderService.interpretExplicitInput({ interactionId: midInteract });
    tick = 30;
    await orderService.startExecution(oldParent.taskId, { prompt: 'd' });
    await waitFor(() => orderService.taskDashboard(oldParent.taskId).state === 'succeeded', 'unlinked parent succeeded at T30');
    const orderedTopic = await orderService.readMainTopic();
    assert.deepEqual(
      orderedTopic.rounds.map((r) => r.roundKey),
      [`task:${oldParent.taskId.value}`, `interaction:${midInteract}`],
      'service readMainTopic must preserve task.created immutable order even when execution finishes at T30 after T20 round',
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('strict continuation hardening rejects duplicate-titled ambiguity, blocks async epoch-advance race & selector conflicts, prefers updated parent directive on child continue, and strips internal markers from failure summaries', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-continue-strict-'));
  try {
    const journal = new UiRuntimeJournal(join(root, 'journal.jsonl'));
    let resumeLookupGate: (() => void) | undefined;
    let enteredResumeGate: (() => void) | undefined;
    const waitEnteredGate = new Promise<void>((resolve) => {
      enteredResumeGate = resolve;
    });

    const service = new UiRuntimeService({
      mode: 'fake',
      organId,
      binding,
      port: new FakeReplayExecutionRuntimePort({
        binding,
        stepDelayMs: 5,
        replay: [{ kind: 'terminal', state: 'blocked', summary: 'blocked once', terminalState: 'blocked' }],
      }),
      checkpointStoreFor: (taskId, cycleId) => new FileCheckpointStore(join(root, `ckpt-${taskId.value}-${cycleId.value}.jsonl`)),
      closurePort: journal,
      journal,
      attentionPort: {
        async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
        async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
      },
      providerState: 'ready',
      memory: {
        coordinator: new MemoryCoordinator(),
        backend: new DeterministicMemoryBackend(),
        projectKey: 'project-continue-strict',
        roleId: 'execution',
      },
      explicitBrainInterpreter: {
        async interpret(input) {
          if (input.rawInput.includes('trigger-marker-failure')) {
            throw new Error('<thinking>outer <thinking>inner</thinking>PRIVATE</thinking> boom provider-p1-tool-result-output-provider-tool-result-call-1');
          }
          return { kind: 'answer', normalizedInput: input.rawInput, knownFacts: [], decisionRefs: [], answer: 'ok' };
        },
      },
      runtimeComposition: { admitExecution: async () => {} },
    });

    // 1. Duplicate same-titled failed/blocked tasks must fail BOTH bare continue and title-only continue
    const dupA = service.createTask({ title: 'Billing Audit', directive: 'run a' });
    const dupB = service.createTask({ title: 'Billing Audit', directive: 'run b' });
    const svcAny = service as unknown as {
      coordinator: RuntimeTaskCoordinator;
      taskDashboardResumeAction: (executionSnapshot: unknown, executionId: unknown) => Promise<{ readonly resumeIssue?: unknown; readonly resumeTarget?: unknown }>;
      isExplicitTaskContinuationAuthorized: (interaction: unknown, resolvedTask?: unknown, resolvedExecution?: unknown, allTasks?: readonly unknown[]) => boolean;
      continueTaskWithReceipt: (
        taskId: ReturnType<typeof id>,
        options?: {
          readonly expectedOperationId?: string;
          readonly expectedExecutionEpoch?: number;
          readonly idempotencyKey?: string;
          readonly parentTaskId?: string;
        },
      ) => Promise<{ readonly snapshot: { readonly directive: string }; readonly operationId?: string; readonly executionEpoch?: number }>;
    };
    await service.startExecution(dupA.taskId, { prompt: 'run a' });
    await waitFor(() => service.taskDashboard(dupA.taskId).state === 'blocked', 'dupA blocked');
    await service.startExecution(dupB.taskId, { prompt: 'run b' });
    await waitFor(() => service.taskDashboard(dupB.taskId).state === 'blocked', 'dupB blocked');

    const snapA = svcAny.coordinator.taskSnapshot(dupA.taskId);
    const snapB = svcAny.coordinator.taskSnapshot(dupB.taskId);
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized({ interactionId: 'i-bare', rawInput: '继续' }, snapA, snapA, [snapA, snapB]),
      false,
      'bare continue must refuse when two distinct continuable tasks share the same title',
    );
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized({ interactionId: 'i-title', rawInput: 'resume task Billing Audit' }, snapA, snapA, [snapA, snapB]),
      false,
      'title-only resume must refuse when two distinct continuable tasks share the same title',
    );
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized({ interactionId: 'i-exact', rawInput: `resume task ${dupB.taskId.value}` }, snapB, snapB, [snapA, snapB]),
      true,
      'exact taskId must authorize the matching task even when titles collide',
    );

    // 2. Concurrent epoch advance during async taskDashboardResumeAction (both explicit selectors and selectorless) + selector mismatch on idempotency replay
    const racedTask = service.createTask({ title: 'Raced Task', directive: 'initial' });
    const alloc1 = await service.startExecution(racedTask.taskId, { prompt: 'initial' });
    await waitFor(() => service.taskDashboard(racedTask.taskId).state === 'blocked', 'raced epoch 1 blocked');
    const origResumeAction = svcAny.taskDashboardResumeAction.bind(service);
    let interceptOnce = true;
    svcAny.taskDashboardResumeAction = async (snapshot, execId) => {
      if (interceptOnce && (execId as { value?: string })?.value === racedTask.taskId.value) {
        interceptOnce = false;
        enteredResumeGate?.();
        await new Promise<void>((resolve) => {
          resumeLookupGate = resolve;
        });
      }
      return origResumeAction(snapshot, execId);
    };
    const stalePromise = service.continueTask(racedTask.taskId, {
      idempotencyKey: 'race-selectorless-key',
    });
    await waitEnteredGate;
    const alloc2 = await service.startExecution(racedTask.taskId, { prompt: 'concurrent epoch 2' });
    await waitFor(() => service.taskDashboard(racedTask.taskId).state === 'blocked', 'raced epoch 2 blocked');
    resumeLookupGate?.();
    await assert.rejects(
      () => stalePromise,
      (error: unknown) => (error as { code?: string }).code === 'task.continue.stale-source',
    );
    const freshSuccess = await service.continueTask(racedTask.taskId, {
      expectedOperationId: alloc2.operationId.value,
      expectedExecutionEpoch: alloc2.executionEpoch,
      idempotencyKey: 'shared-receipt-key',
    });
    assert.equal(freshSuccess.executionEpoch, 3);
    await waitFor(() => service.taskDashboard(racedTask.taskId).state === 'blocked', 'raced epoch 3 settled');
    await assert.rejects(
      () => service.continueTask(racedTask.taskId, {
        expectedOperationId: alloc1.operationId.value,
        expectedExecutionEpoch: alloc1.executionEpoch,
        idempotencyKey: 'shared-receipt-key',
      }),
      (error: unknown) => (error as { code?: string }).code === 'task.continue.stale-source',
    );

    // 3. Unrelated parentTaskId hint must reject task.continue.parent-mismatch, while real lineage resolves parent directive even when called via childTaskId
    const parentTask = service.createTask({ title: 'Parent', directive: 'old directive' });
    const unrelatedChild = service.createTask({ title: 'Child', directive: 'own child directive' });
    await service.startExecution(unrelatedChild.taskId, { prompt: 'own child directive' });
    await waitFor(() => service.taskDashboard(unrelatedChild.taskId).state === 'blocked', 'unrelated child blocked');
    await service.updateTask(parentTask.taskId, { directive: 'updated parent directive' });
    await assert.rejects(
      () => svcAny.continueTaskWithReceipt(unrelatedChild.taskId, {
        parentTaskId: parentTask.taskId.value,
        idempotencyKey: 'unrelated-parent-key',
      }),
      (error: unknown) => (error as { code?: string }).code === 'task.continue.parent-mismatch',
    );
    assert.equal(svcAny.coordinator.taskSnapshot(unrelatedChild.taskId).input, 'own child directive');

    // Linked child via taskIdentity + subscriptionControl prefers updated parent directive
    const lineageParent = service.createTask({ title: 'Lineage Parent', directive: 'old lineage directive' });
    const lineageChild = service.createTask({ title: 'Lineage Child', directive: 'old lineage directive' });
    await service.startExecution(lineageChild.taskId, { prompt: 'old lineage directive' });
    await waitFor(() => service.taskDashboard(lineageChild.taskId).state === 'blocked', 'lineage child blocked');
    await service.updateTask(lineageParent.taskId, { directive: 'updated lineage directive' });
    const mutableService = service as unknown as { options: { taskIdentity?: unknown }; subscriptionControl?: unknown };
    mutableService.options.taskIdentity = {
      read: async ({ taskId: readId }: { readonly taskId: { readonly value: string } }) =>
        readId.value === lineageParent.taskId.value
          ? { taskId: lineageParent.taskId, source: { requirementId: 'req-lineage-1' } }
          : undefined,
    };
    mutableService.subscriptionControl = {
      list: async () => [{
        subscription: { subscriptionId: 'sub-lineage-1', goalId: 'req-lineage-1', scheduleRevision: 1, state: 'active', busyPolicy: 'skip', currentOccurrenceOrdinal: 1 },
        claims: [{ taskId: lineageChild.taskId, occurrenceId: 'occ-1' }],
      }],
    };
    await svcAny.continueTaskWithReceipt(lineageChild.taskId, { idempotencyKey: 'linked-child-key' });
    assert.equal(svcAny.coordinator.taskSnapshot(lineageChild.taskId).input, 'updated lineage directive');
    await waitFor(() => service.taskDashboard(lineageChild.taskId).state === 'blocked', 'lineage child continued');

    // 3b. Linked child with higher own directiveRevision (4) still picks up parent's updated rev 3
    await service.updateTask(lineageChild.taskId, { directive: 'child rev 2' });
    await service.startExecution(lineageChild.taskId, { prompt: 'child rev 2' });
    await waitFor(() => service.taskDashboard(lineageChild.taskId).state === 'blocked', 'child rev 2 blocked');
    await service.updateTask(lineageChild.taskId, { directive: 'child rev 3' });
    await service.startExecution(lineageChild.taskId, { prompt: 'child rev 3' });
    await waitFor(() => service.taskDashboard(lineageChild.taskId).state === 'blocked', 'child rev 3 blocked');
    await service.updateTask(lineageChild.taskId, { directive: 'child rev 4' });
    await service.startExecution(lineageChild.taskId, { prompt: 'child rev 4' });
    await waitFor(() => service.taskDashboard(lineageChild.taskId).state === 'blocked', 'child rev 4 blocked');
    await service.updateTask(lineageParent.taskId, { directive: 'parent rev 3 overrides child rev 4' });
    assert.equal(svcAny.coordinator.taskSnapshot(lineageParent.taskId).directiveRevision, 3);
    assert.equal(svcAny.coordinator.taskSnapshot(lineageChild.taskId).executedDirectiveRevision, 4);
    await svcAny.continueTaskWithReceipt(lineageChild.taskId, { idempotencyKey: 'linked-child-override-key' });
    assert.equal(svcAny.coordinator.taskSnapshot(lineageChild.taskId).input, 'parent rev 3 overrides child rev 4');
    await waitFor(() => service.taskDashboard(lineageChild.taskId).state === 'blocked', 'lineage child rev 3 override settled');

    // 3c. Foreign parentTaskId must reject BEFORE idempotency cache hit (409 task.continue.parent-mismatch)
    await assert.rejects(
      () => svcAny.continueTaskWithReceipt(lineageChild.taskId, {
        parentTaskId: parentTask.taskId.value,
        idempotencyKey: 'linked-child-override-key',
      }),
      (error: unknown) => (error as { code?: string }).code === 'task.continue.parent-mismatch',
    );

    // 3d. Selectorless continue on a brand-new task (0 prior ops) rejects stale-source if epoch 1 starts mid-flight
    const brandNewTask = service.createTask({ title: 'Brand New', directive: 'brand new directive' });
    let brandNewEnteredGate: (() => void) | undefined;
    const waitBrandNewEntered = new Promise<void>((resolve) => {
      brandNewEnteredGate = resolve;
    });
    let releaseBrandNewGate: (() => void) | undefined;
    let interceptBrandNew = true;
    const prevResumeAction = svcAny.taskDashboardResumeAction.bind(service);
    svcAny.taskDashboardResumeAction = async (snapshot, execId) => {
      if (interceptBrandNew && (execId as { value?: string })?.value === brandNewTask.taskId.value) {
        interceptBrandNew = false;
        brandNewEnteredGate?.();
        await new Promise<void>((resolve) => {
          releaseBrandNewGate = resolve;
        });
      }
      return prevResumeAction(snapshot, execId);
    };
    const zeroOpStalePromise = service.continueTask(brandNewTask.taskId, {
      idempotencyKey: 'brand-new-race-key',
    });
    await waitBrandNewEntered;
    await service.startExecution(brandNewTask.taskId, { prompt: 'raced op 1 on brand new task' });
    await waitFor(() => service.taskDashboard(brandNewTask.taskId).state === 'blocked', 'brand new epoch 1 blocked');
    releaseBrandNewGate?.();
    await assert.rejects(
      () => zeroOpStalePromise,
      (error: unknown) => (error as { code?: string }).code === 'task.continue.stale-source',
    );

    // 3e. Zero-op race BEFORE first async taskSnapshotWithParentExecutionTarget await also rejects stale-source
    const preLookupTask = service.createTask({ title: 'Pre Lookup Race', directive: 'initial' });
    let enteredResolveTarget: (() => void) | undefined;
    const waitEnteredResolve = new Promise<void>((resolve) => {
      enteredResolveTarget = resolve;
    });
    let releaseResolveTarget: (() => void) | undefined;
    let interceptResolveOnce = true;
    const origResolveTarget = (svcAny as unknown as {
      taskSnapshotWithParentExecutionTarget: (tid: ReturnType<typeof id>) => Promise<unknown>;
    }).taskSnapshotWithParentExecutionTarget.bind(service);
    (svcAny as unknown as {
      taskSnapshotWithParentExecutionTarget: (tid: ReturnType<typeof id>) => Promise<unknown>;
    }).taskSnapshotWithParentExecutionTarget = async (tid) => {
      if (interceptResolveOnce && tid.value === preLookupTask.taskId.value) {
        interceptResolveOnce = false;
        enteredResolveTarget?.();
        await new Promise<void>((resolve) => {
          releaseResolveTarget = resolve;
        });
      }
      return origResolveTarget(tid);
    };
    const earlyRacePromise = service.continueTask(preLookupTask.taskId, {
      idempotencyKey: 'early-zero-op-race',
    });
    await waitEnteredResolve;
    await service.startExecution(preLookupTask.taskId, { prompt: 'early concurrent op 1' });
    await waitFor(() => service.taskDashboard(preLookupTask.taskId).state === 'blocked', 'preLookup epoch 1 blocked');
    releaseResolveTarget?.();
    await assert.rejects(
      () => earlyRacePromise,
      (error: unknown) => (error as { code?: string }).code === 'task.continue.stale-source',
    );

    // 3g. Conditional continuation phrasings must NOT grant continuation authority
    const alphaReport = service.createTask({ title: 'Alpha report', directive: 'run alpha' });
    await service.startExecution(alphaReport.taskId, { prompt: 'run alpha' });
    await waitFor(() => service.taskDashboard(alphaReport.taskId).state === 'blocked', 'alpha report blocked');
    const alphaSnap = svcAny.coordinator.taskSnapshot(alphaReport.taskId);
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized(
        { interactionId: 'i-cond-1', rawInput: 'Continue task "Alpha report" only after I approve.' },
        alphaSnap,
        alphaSnap,
        [alphaSnap],
      ),
      false,
    );
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized(
        { interactionId: 'i-cond-2', rawInput: '等我批准后再继续 Alpha report 任务' },
        alphaSnap,
        alphaSnap,
        [alphaSnap],
      ),
      false,
    );
    const task123 = svcAny.coordinator.createTask({ taskId: id('task', 'task-123'), title: 'Task 123', directive: 'run 123' });
    await service.startExecution(task123.taskId, { prompt: 'run 123' });
    await waitFor(() => service.taskDashboard(task123.taskId).state === 'blocked', 'task-123 blocked');
    const task123Snap = svcAny.coordinator.taskSnapshot(task123.taskId);
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized(
        { interactionId: 'i-cond-3', rawInput: 'Resume task-123 tomorrow' },
        task123Snap,
        task123Snap,
        [task123Snap],
      ),
      false,
    );
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized(
        { interactionId: 'i-cond-4', rawInput: 'Resume task-123 if the customer signs off.' },
        task123Snap,
        task123Snap,
        [task123Snap],
      ),
      false,
    );
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized(
        { interactionId: 'i-cond-5', rawInput: 'Resume task-123 at 5 pm.' },
        task123Snap,
        task123Snap,
        [task123Snap],
      ),
      false,
    );
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized(
        { interactionId: 'i-cond-6', rawInput: 'Resume task-123 on Monday.' },
        task123Snap,
        task123Snap,
        [task123Snap],
      ),
      false,
    );
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized(
        { interactionId: 'i-cond-7', rawInput: 'Continue task "Alpha report"; subject to approval.' },
        alphaSnap,
        alphaSnap,
        [alphaSnap],
      ),
      false,
    );
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized(
        { interactionId: 'i-cond-8', rawInput: 'Resume "Alpha report", waiting for review.' },
        alphaSnap,
        alphaSnap,
        [alphaSnap],
      ),
      false,
    );
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized(
        { interactionId: 'i-cond-9', rawInput: "Continue task 'Payroll'; legal must sign off first" },
        alphaSnap,
        alphaSnap,
        [alphaSnap],
      ),
      false,
    );
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized(
        { interactionId: 'i-cond-10', rawInput: 'Continue task ui-task-123. After lunch.' },
        task123Snap,
        task123Snap,
        [task123Snap],
      ),
      false,
    );
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized(
        { interactionId: 'i-cond-11', rawInput: 'Resume task-123 after all approvals.' },
        task123Snap,
        task123Snap,
        [task123Snap],
      ),
      false,
    );
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized(
        { interactionId: 'i-cond-12', rawInput: 'Resume task-123 after all.' },
        task123Snap,
        task123Snap,
        [task123Snap],
      ),
      true,
    );
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized(
        { interactionId: 'i-cond-13', rawInput: 'Resume task-123, after all.' },
        task123Snap,
        task123Snap,
        [task123Snap],
      ),
      true,
    );
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized(
        { interactionId: 'i-cond-14', rawInput: 'After all, resume task-123.' },
        task123Snap,
        task123Snap,
        [task123Snap],
      ),
      true,
    );
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized(
        { interactionId: 'i-cond-15', rawInput: 'After all approvals, resume task-123.' },
        task123Snap,
        task123Snap,
        [task123Snap],
      ),
      false,
    );
    assert.equal(
      svcAny.isExplicitTaskContinuationAuthorized(
        { interactionId: 'i-cond-16', rawInput: 'After all, resume the task Quarterly cleanup.' },
        task123Snap,
        task123Snap,
        [task123Snap],
      ),
      false,
    );

    // 3g-b. Parent zero-op race: if parent itself gains an op during lineage lookup, child continue rejects 409 stale-source
    // even when caller supplies child's expectedOperationId and expectedExecutionEpoch.
    const parentRaced = service.createTask({ title: 'Parent Zero Op Race', directive: 'parent run' });
    const childRaced = service.createTask({ title: 'Child Target Of Raced Parent', directive: 'child run' });
    await service.startExecution(childRaced.taskId, { prompt: 'child run' });
    await waitFor(() => service.taskDashboard(childRaced.taskId).state === 'blocked', 'childRaced blocked');
    const childRacedSnap = svcAny.coordinator.taskSnapshot(childRaced.taskId);
    const prevTaskIdentity = mutableService.options.taskIdentity;
    const prevSubControl = mutableService.subscriptionControl;
    let enteredParentLookup: (() => void) | undefined;
    const waitParentLookup = new Promise<void>((resolve) => {
      enteredParentLookup = resolve;
    });
    let releaseParentLookup: (() => void) | undefined;
    let interceptParentOnce = true;
    mutableService.options.taskIdentity = {
      read: async ({ taskId: readId }: { readonly taskId: { readonly value: string } }) => {
        if (interceptParentOnce && readId.value === parentRaced.taskId.value) {
          interceptParentOnce = false;
          enteredParentLookup?.();
          await new Promise<void>((resolve) => {
            releaseParentLookup = resolve;
          });
        }
        if (readId.value === parentRaced.taskId.value) {
          return { taskId: parentRaced.taskId, source: { requirementId: 'req-parent-race-1' } };
        }
        return undefined;
      },
    };
    mutableService.subscriptionControl = {
      list: async () => [{
        subscription: { subscriptionId: 'sub-parent-race-1', goalId: 'req-parent-race-1', scheduleRevision: 1, state: 'active', busyPolicy: 'skip', currentOccurrenceOrdinal: 1 },
        claims: [{ taskId: childRaced.taskId, occurrenceId: 'occ-parent-race-1' }],
      }],
    };
    const parentRacePromise = service.continueTask(parentRaced.taskId, {
      expectedOperationId: childRacedSnap.operationId,
      expectedExecutionEpoch: childRacedSnap.executionEpoch,
      idempotencyKey: 'parent-zero-op-race-key',
    });
    await waitParentLookup;
    await service.startExecution(parentRaced.taskId, { prompt: 'parent op 1 during lookup' });
    await waitFor(() => service.taskDashboard(parentRaced.taskId).state === 'blocked', 'parentRaced epoch 1 settled');
    releaseParentLookup?.();
    await assert.rejects(
      () => parentRacePromise,
      (error: unknown) => (error as { code?: string }).code === 'task.continue.stale-source',
    );
    mutableService.options.taskIdentity = prevTaskIdentity;
    mutableService.subscriptionControl = prevSubControl;

    // 3g-c. task.read_result pins target execution across parent->child transition before task.resume
    const pinParent = service.createTask({ title: 'Pin Parent', directive: 'pin parent' });
    const pinChild = service.createTask({ title: 'Pin Child', directive: 'pin child' });
    await service.startExecution(pinChild.taskId, { prompt: 'pin child' });
    await waitFor(() => service.taskDashboard(pinChild.taskId).state === 'blocked', 'pinChild blocked');
    const pinPrevTaskIdentity = mutableService.options.taskIdentity;
    const pinPrevSubControl = mutableService.subscriptionControl;
    mutableService.options.taskIdentity = {
      read: async ({ taskId: readId }: { readonly taskId: { readonly value: string } }) =>
        readId.value === pinParent.taskId.value
          ? { taskId: pinParent.taskId, source: { requirementId: 'req-pin-1' } }
          : undefined,
    };
    mutableService.subscriptionControl = {
      list: async () => [{
        subscription: { subscriptionId: 'sub-pin-1', goalId: 'req-pin-1', scheduleRevision: 1, state: 'active', busyPolicy: 'skip', currentOccurrenceOrdinal: 1 },
        claims: [{ taskId: pinChild.taskId, occurrenceId: 'occ-pin-1' }],
      }],
    };
    const pinReadSelectors = new Map<string, { readonly executionTaskId: string; readonly expectedOperationId?: string; readonly expectedExecutionEpoch?: number }>();
    const pinInteraction = {
      interactionId: 'int-pin-1',
      inputRevision: 1,
      sourceRef: 'ui:pin',
      rawInput: `Continue ${pinParent.taskId.value}`,
      receivedAt: '2026-11-29T00:00:00.000Z',
      state: 'matching',
    };
    const pinReader = (svcAny as unknown as { explicitTaskResultReader: (i: unknown, m: unknown) => (id: string) => Promise<unknown> })
      .explicitTaskResultReader(pinInteraction, pinReadSelectors);
    const pinResumer = (svcAny as unknown as { explicitTaskResumer: (i: unknown, m: unknown) => (id: string) => Promise<unknown> })
      .explicitTaskResumer(pinInteraction, pinReadSelectors);
    await pinReader(pinParent.taskId.value);
    await service.startExecution(pinParent.taskId, { prompt: 'pin parent own exec after read' });
    await waitFor(() => service.taskDashboard(pinParent.taskId).state === 'blocked', 'pinParent own exec settled');
    const pinResumeResult = await pinResumer(pinParent.taskId.value) as { readonly continuation: string; readonly blocker?: { readonly code?: string } };
    assert.equal(pinResumeResult.continuation, 'blocked');
    assert.equal(pinResumeResult.blocker?.code, 'task.continue.stale-source');
    mutableService.options.taskIdentity = pinPrevTaskIdentity;
    mutableService.subscriptionControl = pinPrevSubControl;

    // 3g-d. Parent race while child cold-resume selector is awaiting must reject even when both selectors match child
    const coldParentRace = service.createTask({ title: 'Cold Parent Race', directive: 'cold parent' });
    const coldChildRace = service.createTask({ title: 'Cold Child Race', directive: 'cold child' });
    await service.startExecution(coldChildRace.taskId, { prompt: 'cold child' });
    await waitFor(() => service.taskDashboard(coldChildRace.taskId).state === 'blocked', 'coldChildRace blocked');
    const coldChildSnap = svcAny.coordinator.taskSnapshot(coldChildRace.taskId);
    const coldChildOp = svcAny.coordinator.taskSnapshots().find((s) => s.taskId.value === coldChildRace.taskId.value);
    assert.ok(coldChildOp?.operationId);
    const prevColdResolver = (svcAny as unknown as { resolveColdExecutionResumeRequest?: unknown }).resolveColdExecutionResumeRequest;
    const prevColdTaskId = mutableService.options.taskIdentity;
    const prevColdSubControl = mutableService.subscriptionControl;
    const prevColdResumeAction = svcAny.taskDashboardResumeAction;
    mutableService.options.taskIdentity = {
      read: async ({ taskId: readId }: { readonly taskId: { readonly value: string } }) =>
        readId.value === coldParentRace.taskId.value
          ? { taskId: coldParentRace.taskId, source: { requirementId: 'req-cold-parent-race' } }
          : undefined,
    };
    mutableService.subscriptionControl = {
      list: async () => [{
        subscription: { subscriptionId: 'sub-cold-parent-race', goalId: 'req-cold-parent-race', scheduleRevision: 1, state: 'active', busyPolicy: 'skip', currentOccurrenceOrdinal: 1 },
        claims: [{ taskId: coldChildRace.taskId, occurrenceId: 'occ-cold-parent-race' }],
      }],
    };
    svcAny.taskDashboardResumeAction = async () => ({
      resumeTarget: { taskId: coldChildRace.taskId.value, operationId: coldChildOp!.operationId! },
    });
    let enteredColdSelector: (() => void) | undefined;
    const waitColdSelector = new Promise<void>((resolve) => {
      enteredColdSelector = resolve;
    });
    let releaseColdSelector: (() => void) | undefined;
    (svcAny as unknown as {
      resolveColdExecutionResumeRequest: () => Promise<unknown>;
    }).resolveColdExecutionResumeRequest = async () => {
      enteredColdSelector?.();
      await new Promise<void>((resolve) => {
        releaseColdSelector = resolve;
      });
      return { businessTurnId: 'turn-cold-race' };
    };
    const coldRacePromise = service.continueTask(coldParentRace.taskId, {
      expectedOperationId: coldChildSnap.operationId,
      expectedExecutionEpoch: coldChildSnap.executionEpoch,
      idempotencyKey: 'cold-parent-race-key',
    });
    await waitColdSelector;
    await service.startExecution(coldParentRace.taskId, { prompt: 'parent started during cold selector' });
    await waitFor(() => service.taskDashboard(coldParentRace.taskId).state === 'blocked', 'coldParentRace settled');
    releaseColdSelector?.();
    await assert.rejects(
      () => coldRacePromise,
      (error: unknown) => (error as { code?: string }).code === 'task.continue.stale-source',
    );
    // Same cold-resume parent race via Dashboard's child-targeted URL (parentTaskId passed separately)
    let enteredChildTargetedSelector: (() => void) | undefined;
    const waitChildTargetedSelector = new Promise<void>((resolve) => {
      enteredChildTargetedSelector = resolve;
    });
    let releaseChildTargetedSelector: (() => void) | undefined;
    (svcAny as unknown as {
      resolveColdExecutionResumeRequest: () => Promise<unknown>;
    }).resolveColdExecutionResumeRequest = async () => {
      enteredChildTargetedSelector?.();
      await new Promise<void>((resolve) => {
        releaseChildTargetedSelector = resolve;
      });
      return { businessTurnId: 'turn-cold-child-race' };
    };
    const dashboardChildParentRace = service.createTask({ title: 'Dashboard Race Parent', directive: 'dash p' });
    const dashboardChildTarget = service.createTask({ title: 'Dashboard Race Child', directive: 'dash c' });
    await service.startExecution(dashboardChildTarget.taskId, { prompt: 'dash c' });
    await waitFor(() => service.taskDashboard(dashboardChildTarget.taskId).state === 'blocked', 'dashboardChildTarget blocked');
    const dashChildSnap = svcAny.coordinator.taskSnapshot(dashboardChildTarget.taskId);
    const dashOp = svcAny.coordinator.taskSnapshots().find((s) => s.taskId.value === dashboardChildTarget.taskId.value);
    assert.ok(dashOp?.operationId);
    mutableService.options.taskIdentity = {
      read: async ({ taskId: readId }: { readonly taskId: { readonly value: string } }) =>
        readId.value === dashboardChildParentRace.taskId.value
          ? { taskId: dashboardChildParentRace.taskId, source: { requirementId: 'req-dash-parent-race' } }
          : undefined,
    };
    mutableService.subscriptionControl = {
      list: async () => [{
        subscription: { subscriptionId: 'sub-dash-parent-race', goalId: 'req-dash-parent-race', scheduleRevision: 1, state: 'active', busyPolicy: 'skip', currentOccurrenceOrdinal: 1 },
        claims: [{ taskId: dashboardChildTarget.taskId, occurrenceId: 'occ-dash-parent-race' }],
      }],
    };
    svcAny.taskDashboardResumeAction = async () => ({
      resumeTarget: { taskId: dashboardChildTarget.taskId.value, operationId: dashOp!.operationId! },
    });
    const dashboardChildRacePromise = service.continueTask(dashboardChildTarget.taskId, {
      parentTaskId: dashboardChildParentRace.taskId.value,
      expectedOperationId: dashChildSnap.operationId,
      expectedExecutionEpoch: dashChildSnap.executionEpoch,
      idempotencyKey: 'dashboard-child-parent-race-key',
    });
    await waitChildTargetedSelector;
    await service.startExecution(dashboardChildParentRace.taskId, { prompt: 'dash parent started mid-selector' });
    await waitFor(() => service.taskDashboard(dashboardChildParentRace.taskId).state === 'blocked', 'dashboardChildParentRace settled');
    releaseChildTargetedSelector?.();
    await assert.rejects(
      () => dashboardChildRacePromise,
      (error: unknown) => (error as { code?: string }).code === 'task.continue.stale-source',
    );
    (svcAny as unknown as { resolveColdExecutionResumeRequest?: unknown }).resolveColdExecutionResumeRequest = prevColdResolver;
    svcAny.taskDashboardResumeAction = prevColdResumeAction;
    mutableService.options.taskIdentity = prevColdTaskId;
    mutableService.subscriptionControl = prevColdSubControl;

    // 3h. Child producer invocationId & operationId match child-run-composition SHA-256 hash
    const sampleParentExec = {
      runtimeId: 'runtime-example',
      taskId: id('task', 'task-example'),
      operationId: id('operation', 'operation-example'),
      executionEpoch: 1,
    };
    const childInvocation = appChildInvocationId({
      turnId: 'turn-example',
      parentExecution: sampleParentExec,
      providerRequestId: 'request-example',
      toolCallId: 'call-example',
    });
    assert.match(
      childInvocation,
      /^invocation:child:[0-9a-f]{64}$/,
      'appChildInvocationId must produce SHA-256 hex digest',
    );
    assert.equal(
      appChildOperationId(childInvocation).value,
      `child-${createHash('sha256').update(childInvocation).digest('hex')}`,
    );

    // 4. Failure summary strips internal markers AND <thinking> private content (including thrown error body)
    const failInteract = await service.receiveExplicitInput({ sourceRef: 'ui:marker-fail', rawInput: 'trigger-marker-failure', channel: 'business' });
    await assert.rejects(
      () => service.interpretExplicitInput({ interactionId: failInteract }),
      (error: unknown) => {
        const text = error instanceof Error ? error.message : String(error);
        return !text.includes('PRIVATE') && !text.includes('inner') && !text.includes('<thinking>') && text.includes('boom');
      },
    );
    const failedTopic = await service.readMainTopic();
    const failRound = failedTopic.rounds.find((r) => r.roundKey === `interaction:${failInteract}`);
    const summaryText = failRound?.summary?.text ?? '';
    assert.ok(summaryText.length > 0, 'failed interaction produces round summary');
    assert.equal(summaryText.includes('<thinking>'), false, 'round failure summary must strip thinking tags');
    assert.equal(summaryText.includes('PRIVATE'), false, 'round failure summary must strip nested private thinking body');
    assert.equal(summaryText.includes('inner'), false, 'round failure summary must strip inner thinking body');
    assert.equal(summaryText.includes('boom'), true, 'round failure summary preserves visible failure text');
    assert.equal(summaryText.includes('provider-p1-tool-result-output'), false, 'round failure summary must strip internal tool result IDs');
    const failedStatusTurn = failedTopic.turns.find((t) => t.interactionId === failInteract && t.statusFacts?.error);
    assert.equal(failedStatusTurn?.statusFacts?.error?.message?.includes('PRIVATE'), false, 'statusFacts.error.message must strip thinking blocks');
    assert.equal(failedStatusTurn?.statusFacts?.error?.message?.includes('inner'), false, 'statusFacts.error.message must strip nested thinking blocks');

    // 4a-1. Mismatched nested <think>/<thinking> close must not leak inner private text
    assert.equal(
      sanitizeSummaryOutput('<think>PRIVATE <thinking>inner</thinking> LEAK</think>boom').trim(),
      'boom',
    );
    assert.equal(
      sanitizeSummaryOutput('<thinking>PRIVATE <think>inner</think> LEAK</thinking>ok').trim(),
      'ok',
    );
    assert.equal(
      sanitizeSummaryOutput('<think class="trace" />after').trim(),
      'after',
    );
    assert.equal(
      sanitizeSummaryOutput('<think/>after1 <thinking/>after2').trim(),
      'after1 after2',
    );

    // 4a-2. Un-stubbed interpret HTTP error response preserves & sanitizes deep nested cause chains
    const httpErrRoot = await mkdtemp(join(tmpdir(), 'humanagent-http-cause-sanitize-'));
    let throwTypedCause = false;
    const runtimeHttpSanitize = await startUiRuntime({
      mode: 'fake',
      organId,
      binding,
      accessControl: await AccessControlService.open({ credentialPath: join(httpErrRoot, 'access.json'), create: true }),
      port: new FakeReplayExecutionRuntimePort({ binding, stepDelayMs: 1 }),
      productRoot: join(httpErrRoot, 'product'),
      checkpointRoot: join(httpErrRoot, 'checkpoints'),
      evidenceRoot: join(httpErrRoot, 'evidence'),
      uiRoot: join(process.cwd(), 'packages/ui/static'),
      projectKey: 'project-http-cause-sanitize',
      workspaceRoot: httpErrRoot,
      explicitBrainInterpreter: {
        async interpret() {
          const deepCause = new Error('<thinking>DEEP_SECRET</thinking>deep visible');
          const midCause = new Error('<think>MID_SECRET</think>mid visible', { cause: deepCause });
          if (throwTypedCause) {
            const { UiRuntimeApiError } = await import('../../packages/app/src/ui-runtime/errors.js');
            throw new UiRuntimeApiError(
              'explicit-brain.typed-fail',
              'explicit-brain',
              '<think>TYPED_SECRET</think>typed top visible',
              'retry later',
              502,
              undefined,
              midCause,
            );
          }
          throw new Error('<think>TOP_SECRET</think>top visible', { cause: midCause });
        },
      },
      memory: {
        coordinator: new MemoryCoordinator(),
        backend: new DeterministicMemoryBackend(),
        projectKey: 'project-http-cause-sanitize',
        roleId: 'execution',
      },
    });
    try {
      const httpInputRes = await fetch(`${runtimeHttpSanitize.server.url}/api/explicit/inputs`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ sourceRef: 'ui:http-cause', rawInput: 'trigger deep cause', channel: 'business' }),
      });
      assert.equal(httpInputRes.status, 201);
      const { interactionId: httpInteractId } = await httpInputRes.json() as { readonly interactionId: string };
      const httpInterpretRes = await fetch(`${runtimeHttpSanitize.server.url}/api/explicit/interactions/${encodeURIComponent(httpInteractId)}/interpret`, {
        method: 'POST',
      });
      assert.equal(httpInterpretRes.status, 500);
      const errBody = await httpInterpretRes.json() as {
        readonly error: {
          readonly message: string;
          readonly cause?: { readonly message: string; readonly cause?: { readonly message: string } };
        };
      };
      assert.equal(errBody.error.message, 'top visible');
      assert.equal(errBody.error.cause?.message, 'mid visible');
      assert.equal(errBody.error.cause?.cause?.message, 'deep visible');

      throwTypedCause = true;
      const typedInputRes = await fetch(`${runtimeHttpSanitize.server.url}/api/explicit/inputs`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ sourceRef: 'ui:http-typed-cause', rawInput: 'trigger typed deep cause', channel: 'business' }),
      });
      assert.equal(typedInputRes.status, 201);
      const { interactionId: typedInteractId } = await typedInputRes.json() as { readonly interactionId: string };
      const typedInterpretRes = await fetch(`${runtimeHttpSanitize.server.url}/api/explicit/interactions/${encodeURIComponent(typedInteractId)}/interpret`, {
        method: 'POST',
      });
      assert.equal(typedInterpretRes.status, 502);
      const typedErrBody = await typedInterpretRes.json() as {
        readonly error: {
          readonly message: string;
          readonly cause?: { readonly message: string; readonly cause?: { readonly message: string } };
        };
      };
      assert.equal(typedErrBody.error.message, 'typed top visible');
      assert.equal(typedErrBody.error.cause?.message, 'mid visible');
      assert.equal(typedErrBody.error.cause?.cause?.message, 'deep visible');
    } finally {
      await runtimeHttpSanitize.server.close();
      await rm(httpErrRoot, { recursive: true, force: true });
    }

    // 4a-3. Failed operation.prepared or operation.started append preserves consistency without reusing committed opId
    const coordFailRoot = await mkdtemp(join(tmpdir(), 'humanagent-coord-append-fail-'));
    try {
      const coordSvc = createTestService(
        coordFailRoot,
        new FakeReplayExecutionRuntimePort({
          binding,
          stepDelayMs: 5,
          replay: [{ kind: 'terminal', state: 'blocked', summary: 'v1 blocked', terminalState: 'blocked' }],
        }),
      );
      const coordSvcAny = coordSvc as unknown as {
        coordinator: RuntimeTaskCoordinator;
        journal?: UiRuntimeJournal;
      };
      const failTask = coordSvc.createTask({ title: 'Fail Prepared Append', directive: 'v1' });
      const siblingTask = coordSvc.createTask({ title: 'Sibling Op Identity Task', directive: 'sibling' });
      await coordSvc.startExecution(failTask.taskId, { prompt: 'v1' });
      await waitFor(() => coordSvc.taskDashboard(failTask.taskId).state === 'blocked', 'failTask epoch 1 blocked');
      await coordSvc.updateTask(failTask.taskId, { directive: 'v2' });
      const beforeFailSnap = coordSvcAny.coordinator.taskSnapshot(failTask.taskId);
      const innerJournal = (coordSvcAny.coordinator as unknown as { journal: UiRuntimeJournal }).journal;
      const origAppend = innerJournal.append.bind(innerJournal);
      let failKind: 'operation.prepared' | 'operation.started' | undefined = 'operation.prepared';
      (innerJournal as unknown as { append: (rec: { readonly kind: string }) => void }).append = (rec) => {
        if (rec.kind === failKind) throw new Error(`disk full on ${failKind}`);
        return origAppend(rec as never);
      };
      await assert.rejects(
        () => coordSvc.startExecution(failTask.taskId, { prompt: 'v2' }),
        /disk full on operation\.prepared/,
      );
      const afterFailSnap = coordSvcAny.coordinator.taskSnapshot(failTask.taskId);
      assert.equal(afterFailSnap.lastExecutionSeq, beforeFailSnap.lastExecutionSeq);
      assert.equal(afterFailSnap.operationId, beforeFailSnap.operationId);
      assert.equal((afterFailSnap.directiveSeq ?? 0) > (afterFailSnap.lastExecutionSeq ?? 0), true);

      failKind = 'operation.started';
      await assert.rejects(
        () => coordSvc.startExecution(failTask.taskId, { prompt: 'v2' }),
        /disk full on operation\.started/,
      );
      const afterStartedFail = coordSvcAny.coordinator.taskSnapshot(failTask.taskId);
      assert.equal(afterStartedFail.operationId, beforeFailSnap.operationId);
      assert.equal(afterStartedFail.executionRelease, undefined);
      const failedStartedOpId = innerJournal.replay()
        .filter((rec): rec is Extract<ReturnType<UiRuntimeJournal['replay']>[number], { readonly kind: 'operation.prepared' }> =>
          rec.kind === 'operation.prepared' && rec.allocation.taskId.value === failTask.taskId.value)
        .at(-1)?.allocation.operationId.value;
      assert.ok(failedStartedOpId && failedStartedOpId !== beforeFailSnap.operationId);
      if (!failedStartedOpId) throw new Error('expected failedStartedOpId');
      // Cold hydrate after operation.started append failure keeps prior epoch-1 startable state AND lets failedStartedOpId complete on retry
      const coldAfterStartedFail = createTestService(
        coordFailRoot,
        new FakeReplayExecutionRuntimePort({
          binding,
          stepDelayMs: 5,
          replay: [{ kind: 'terminal', state: 'blocked', summary: 'v1 blocked', terminalState: 'blocked' }],
        }),
      );
      await coldAfterStartedFail.hydrate();
      const coldFailSnap = (coldAfterStartedFail as unknown as { coordinator: RuntimeTaskCoordinator }).coordinator.taskSnapshot(failTask.taskId);
      assert.equal(coldFailSnap.operationId, beforeFailSnap.operationId);
      assert.equal(coldFailSnap.state, 'blocked');
      assert.deepEqual(coldFailSnap.allowedActions, ['start']);
      assert.equal(
        (coldAfterStartedFail as unknown as { coordinator: RuntimeTaskCoordinator }).coordinator.hasOperationStarted(id('operation', failedStartedOpId)),
        false,
      );

      failKind = undefined;
      const siblingReceipt = await coordSvc.startExecution(siblingTask.taskId, { prompt: 'sibling' });
      assert.equal(siblingReceipt.operationId.value !== failedStartedOpId, true);
      const retryFailTaskReceipt = await coordSvc.startExecution(failTask.taskId, { prompt: 'v2' });
      assert.equal(retryFailTaskReceipt.operationId.value !== failedStartedOpId, true);
      assert.equal(retryFailTaskReceipt.operationId.value !== siblingReceipt.operationId.value, true);
      await waitFor(() => coordSvc.taskDashboard(siblingTask.taskId).state === 'blocked', 'sibling settled');
      await waitFor(() => coordSvc.taskDashboard(failTask.taskId).state === 'blocked', 'retried failTask settled');

      // 4a-3b. Stale parent during async recovery reads (both verify AND readCommitted inside commitIdempotentCheckpoint) aborts BEFORE writing any fact or checkpoint
      let recoverStale = false;
      let flipOnReadCommitted = false;
      const recoverWrites: string[] = [];
      let recoveredStored: { readonly checkpoint: Checkpoint; readonly commitRef: { readonly commitId: string }; readonly previous: null } | null = null;
      const raceCoord = new RuntimeTaskCoordinator({
        organId,
        createDriver: async () => { throw new Error('unused'); },
        attentionPort: {
          async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
          async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
        },
        effectLedgerFor: () => ({
          readToolEffectLedgerEntries: async () => [],
          appendTurnSegmentRecoveryFact: async () => { recoverWrites.push('fact'); },
          readLatestTurnSegmentRecoveryFact: async () => null,
        }) as never,
        checkpointStoreFor: () => ({
          async verify() {
            await Promise.resolve();
            if (!flipOnReadCommitted) recoverStale = true;
            return { valid: true };
          },
          readLatest: async () => null,
          async readCommitted() {
            await Promise.resolve();
            if (flipOnReadCommitted) recoverStale = true;
            return recoveredStored;
          },
          append: async ({ checkpoint, commitId }: { readonly checkpoint: Checkpoint; readonly commitId: string }) => {
            recoverWrites.push(`checkpoint:${checkpoint.outcome}`);
            recoveredStored = { checkpoint, commitRef: { commitId }, previous: null };
            return { checkpointId: checkpoint.id, seq: checkpoint.seq };
          },
        }) as never,
      });
      const heldRaceTask = raceCoord.createTask({ title: 'Held Recover Race', directive: 'recover' });
      raceCoord.prepareExecution(heldRaceTask.taskId, { prompt: 'recover' });
      const raceTaskRec = (raceCoord as unknown as {
        tasks: Map<string, { state: string; release: unknown; allowedActions: string[]; operationId: { scope: string; value: string }; executionEpoch: number }>;
      }).tasks.get(heldRaceTask.taskId.value)!;
      Object.assign(raceTaskRec, { state: 'blocked', release: undefined, allowedActions: ['recover', 'stop'] });
      await assert.rejects(
        () => raceCoord.recoverTask(heldRaceTask.taskId, {
          providerSettlements: [],
          assertBeforeRecoveryCommit: () => {
            if (recoverStale) throw new Error('stale-parent-during-recover');
          },
        }),
        /stale-parent-during-recover/,
      );
      assert.deepEqual(recoverWrites, [], 'stale parent invalidated during async recovery reads must abort before writing fact or checkpoint');

      recoverStale = false;
      flipOnReadCommitted = true;
      await assert.rejects(
        () => raceCoord.recoverTask(heldRaceTask.taskId, {
          providerSettlements: [],
          assertBeforeRecoveryCommit: () => {
            if (recoverStale) throw new Error('stale-parent-during-commit-read');
          },
        }),
        /stale-parent-during-commit-read/,
      );
      assert.equal(recoverWrites.some((w) => w.startsWith('checkpoint:')), false, 'stale parent during commitIdempotentCheckpoint readCommitted must abort before appending checkpoint');

      // Prototype-based CheckpointStore retains readCommitted/verify methods through guardCheckpointStore wrapper
      class ProtoCheckpointStore {
        private stored: { readonly checkpoint: Checkpoint; readonly commitRef: { readonly commitId: string }; readonly previous: null } | null = null;
        async verify() { return { valid: true as const }; }
        async readLatest() { return null; }
        async readCommitted() { return this.stored; }
        async listCommitted() { return { checkpoints: [] }; }
        async readExecutionPosition() { return null; }
        async readCheckpointRecoveryBinding() { return null; }
        async append({ checkpoint, commitId }: { readonly checkpoint: Checkpoint; readonly commitId: string }) {
          recoverWrites.push(`proto:${checkpoint.outcome}`);
          this.stored = { checkpoint, commitRef: { commitId }, previous: null };
          return { checkpointId: checkpoint.id, seq: checkpoint.seq };
        }
      }
      const protoStore = new ProtoCheckpointStore();
      const protoCoord = new RuntimeTaskCoordinator({
        organId,
        createDriver: async () => { throw new Error('unused'); },
        attentionPort: {
          async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
          async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
        },
        effectLedgerFor: () => ({
          readToolEffectLedgerEntries: async () => [{
            entry: {
              callId: 'mut-1',
              boundPlanStepId: 'step-1',
              toolName: 'write_file',
              effectPolicy: 'mutating',
              idempotencyKey: 'mut-1',
              argsDigest: 'sha256:mut',
              state: 'dispatched-effect-unknown',
              outputArtifactRef: null,
            },
          }],
          appendTurnSegmentRecoveryFact: async () => { recoverWrites.push('proto-fact'); },
          readLatestTurnSegmentRecoveryFact: async () => null,
        }) as never,
        checkpointStoreFor: () => protoStore as never,
      });
      const protoTask = protoCoord.createTask({ title: 'Proto Store Recover', directive: 'recover' });
      protoCoord.prepareExecution(protoTask.taskId, { prompt: 'recover' });
      const protoTaskRec = (protoCoord as unknown as {
        tasks: Map<string, { state: string; release: unknown; allowedActions: string[] }>;
      }).tasks.get(protoTask.taskId.value)!;
      Object.assign(protoTaskRec, { state: 'blocked', release: undefined, allowedActions: ['recover', 'stop'] });
      recoverStale = false;
      const protoRes = await protoCoord.recoverTask(protoTask.taskId, {
        providerSettlements: [],
        assertBeforeRecoveryCommit: () => { if (recoverStale) throw new Error('stale'); },
      });
      assert.equal(protoRes.state, 'blocked');
      assert.equal(protoRes.checkpoint?.recoveryOutcome, 'recovery-hold-effect-unknown');
      assert.equal(recoverWrites.includes('proto:blocked'), true);

      // 4a-3c. First execution operation.started append failure + cold hydrate restores startable state and allows exact operationId retry without task.busy
      const firstFailRoot = await mkdtemp(join(tmpdir(), 'humanagent-first-start-fail-'));
      try {
        const firstSvc = createTestService(
          firstFailRoot,
          new FakeReplayExecutionRuntimePort({ binding, stepDelayMs: 5 }),
        );
        const firstSvcAny = firstSvc as unknown as { coordinator: RuntimeTaskCoordinator };
        const firstTask = firstSvc.createTask({ title: 'First Start Append Fail', directive: 'first run' });
        const firstJournal = (firstSvcAny.coordinator as unknown as { journal: UiRuntimeJournal }).journal;
        const origFirstAppend = firstJournal.append.bind(firstJournal);
        let failFirstOpStart = true;
        (firstJournal as unknown as { append: (rec: { readonly kind: string }) => void }).append = (rec) => {
          if (failFirstOpStart && rec.kind === 'operation.started') {
            failFirstOpStart = false;
            throw new Error('disk full on first operation.started');
          }
          return origFirstAppend(rec as never);
        };
        const firstOpId = id('operation', 'first-start-fail-op-1');
        assert.throws(
          () => firstSvcAny.coordinator.prepareExecution(firstTask.taskId, { prompt: 'first run', operationId: firstOpId }),
          /disk full on first operation\.started/,
        );
        const coldFirst = createTestService(
          firstFailRoot,
          new FakeReplayExecutionRuntimePort({ binding, stepDelayMs: 5 }),
        );
        await coldFirst.hydrate();
        const coldFirstCoord = (coldFirst as unknown as { coordinator: RuntimeTaskCoordinator }).coordinator;
        const coldFirstSnap = coldFirstCoord.taskSnapshot(firstTask.taskId);
        assert.equal(coldFirstSnap.operationId, firstOpId.value);
        assert.equal(coldFirstSnap.executionRelease, undefined);
        assert.equal(coldFirstSnap.state, 'blocked');
        assert.deepEqual(coldFirstSnap.allowedActions, ['start']);
        assert.equal(coldFirstCoord.hasOperationStarted(firstOpId), false);
        const retriedAlloc = coldFirstCoord.prepareExecution(firstTask.taskId, { prompt: 'first run', operationId: firstOpId });
        assert.equal(retriedAlloc.operationId.value, firstOpId.value);
        assert.equal(coldFirstCoord.hasOperationStarted(firstOpId), true);
        await coldFirstCoord.releaseExecution(firstTask.taskId, firstOpId);
        await waitFor(() => coldFirst.taskDashboard(firstTask.taskId).state === 'succeeded', 'retried first execution succeeded');

        // Superseded exact retry: after a newer op B advances to epoch 2, retrying an older unstarted op A rejects and never overwrites B
        const superRoot = join(firstFailRoot, 'superseded');
        await mkdir(superRoot, { recursive: true });
        const superSvc = createTestService(
          superRoot,
          new FakeReplayExecutionRuntimePort({
            binding,
            stepDelayMs: 5,
            replay: [{ kind: 'terminal', state: 'blocked', summary: 'B settled', terminalState: 'blocked' }],
          }),
        );
        const superSvcAny = superSvc as unknown as { coordinator: RuntimeTaskCoordinator };
        const superTask = superSvc.createTask({ title: 'Superseded Op Task', directive: 'run' });
        const superJournal = (superSvcAny.coordinator as unknown as { journal: UiRuntimeJournal }).journal;
        const origSuperAppend = superJournal.append.bind(superJournal);
        let failOpAStart = true;
        (superJournal as unknown as { append: (rec: { readonly kind: string; readonly operationId?: { readonly value: string } }) => void }).append = (rec) => {
          if (failOpAStart && rec.kind === 'operation.started' && rec.operationId?.value === 'op-superseded-A') {
            failOpAStart = false;
            throw new Error('disk full on op A started');
          }
          return origSuperAppend(rec as never);
        };
        const opA = id('operation', 'op-superseded-A');
        assert.throws(
          () => superSvcAny.coordinator.prepareExecution(superTask.taskId, { prompt: 'run A', operationId: opA }),
          /disk full on op A started/,
        );
        await superSvc.startExecution(superTask.taskId, { prompt: 'run B epoch 1' });
        await waitFor(() => superSvc.taskDashboard(superTask.taskId).state === 'blocked', 'op B epoch 1 settled');
        // While newer epoch 2 execution is prepared (awaiting admission/release), rejected stale retry A must NOT overwrite originalInput
        const preparedEpoch2 = superSvcAny.coordinator.prepareExecution(superTask.taskId, { prompt: 'run C epoch 2' });
        assert.throws(
          () => superSvcAny.coordinator.prepareExecution(superTask.taskId, { prompt: 'run A', operationId: opA }),
          (err: unknown) => (err as { code?: string }).code === 'operation.identity.conflict',
        );
        const superTasksMap = (superSvcAny.coordinator as unknown as {
          tasks: Map<string, { originalInput?: string; input: string }>;
        }).tasks;
        assert.equal(superTasksMap.get(superTask.taskId.value)?.originalInput, 'run C epoch 2');
        await superSvcAny.coordinator.releaseExecution(superTask.taskId, preparedEpoch2.operationId);
        const opB = preparedEpoch2;
        await waitFor(() => superSvc.taskDashboard(superTask.taskId).state === 'blocked', 'op C epoch 2 settled');
        assert.throws(
          () => superSvcAny.coordinator.prepareExecution(superTask.taskId, { prompt: 'run A', operationId: opA }),
          (err: unknown) => (err as { code?: string }).code === 'operation.identity.conflict',
        );
        const coldSuper = createTestService(
          join(firstFailRoot, 'superseded'),
          new FakeReplayExecutionRuntimePort({ binding, stepDelayMs: 5 }),
        );
        await coldSuper.hydrate();
        const coldSuperCoord = (coldSuper as unknown as { coordinator: RuntimeTaskCoordinator }).coordinator;
        assert.throws(
          () => coldSuperCoord.prepareExecution(superTask.taskId, { prompt: 'run A', operationId: opA }),
          (err: unknown) => (err as { code?: string }).code === 'operation.identity.conflict',
        );
        assert.equal(coldSuperCoord.taskSnapshot(superTask.taskId).operationId, opB.operationId.value);
        assert.equal(coldSuperCoord.taskSnapshot(superTask.taskId).executionEpoch, opB.executionEpoch);

        // Hydrated parent with unstarted prepared op + two children exposes ambiguity on BOTH continue and explicit task.read_result
        const ambParent = coldSuperCoord.createTask({ title: 'Amb Unstarted Parent', directive: 'amb' });
        const ambChild1 = coldSuperCoord.createTask({ title: 'Amb Child 1', directive: 'c1' });
        const ambChild2 = coldSuperCoord.createTask({ title: 'Amb Child 2', directive: 'c2' });
        (coldSuperCoord as unknown as {
          tasks: Map<string, { operationId?: { scope: 'operation'; value: string }; executionEpoch?: number }>;
          operations: Map<string, { operationId: { scope: 'operation'; value: string }; taskId: typeof ambParent.taskId; executionEpoch: number; input: string; orchestrated: boolean; startedRecorded?: boolean; events: unknown[]; seq: number }>;
        }).operations.set('unstarted-parent-op', {
          operationId: id('operation', 'unstarted-parent-op'),
          taskId: ambParent.taskId,
          executionEpoch: 1,
          input: 'amb',
          orchestrated: false,
          startedRecorded: false,
          events: [],
          seq: 0,
        });
        (coldSuperCoord as unknown as {
          tasks: Map<string, { operationId?: { scope: 'operation'; value: string }; executionEpoch?: number; state: string }>;
        }).tasks.set(ambParent.taskId.value, {
          ...((coldSuperCoord as unknown as { tasks: Map<string, Record<string, unknown>> }).tasks.get(ambParent.taskId.value)!),
          operationId: id('operation', 'unstarted-parent-op'),
          executionEpoch: 1,
          state: 'waiting',
        } as never);
        const coldSuperMutable = coldSuper as unknown as {
          options: { taskIdentity?: unknown };
          subscriptionControl?: unknown;
          explicitTaskResultReader: (i: { interactionId: string; rawInput: string }) => (idStr: string) => Promise<{ publicationState?: string; executionTaskIds?: string[] }>;
        };
        coldSuperMutable.options.taskIdentity = {
          read: async ({ taskId: tid }: { readonly taskId: { readonly value: string } }) =>
            tid.value === ambParent.taskId.value ? { taskId: ambParent.taskId, source: { requirementId: 'req-amb-unstarted' } } : undefined,
        };
        coldSuperMutable.subscriptionControl = {
          list: async () => [{
            subscription: { subscriptionId: 'sub-amb-unstarted', goalId: 'req-amb-unstarted', scheduleRevision: 1, state: 'active', busyPolicy: 'skip', currentOccurrenceOrdinal: 1 },
            claims: [
              { taskId: ambChild1.taskId, occurrenceId: 'occ-amb-1' },
              { taskId: ambChild2.taskId, occurrenceId: 'occ-amb-2' },
            ],
          }],
        };
        const ambRead = await coldSuperMutable.explicitTaskResultReader({
          interactionId: 'i-amb-read',
          rawInput: 'resume',
        })(ambParent.taskId.value);
        assert.equal(ambRead.publicationState, 'ambiguous');
        assert.deepEqual(ambRead.executionTaskIds, [ambChild1.taskId.value, ambChild2.taskId.value]);
      } finally {
        await rm(firstFailRoot, { recursive: true, force: true });
      }
    } finally {
      await rm(coordFailRoot, { recursive: true, force: true });
    }

    // 4a-4. Failed C07 resumePartial/beginMatching persistence rolls back only the failing interaction
    const c07PersistRoot = await mkdtemp(join(tmpdir(), 'humanagent-c07-persist-fail-'));
    try {
      const c07Service = createTestService(
        c07PersistRoot,
        new FakeReplayExecutionRuntimePort({ binding, stepDelayMs: 1 }),
        {
          async interpret(input) {
            return { kind: 'answer', normalizedInput: input.rawInput, knownFacts: [], decisionRefs: [], answer: 'unexpected interpret' };
          },
        },
      );
      const c07IntId = await c07Service.receiveExplicitInput({ sourceRef: 'ui:c07-persist', rawInput: 'c07 partial', channel: 'business' });
      const c07OtherId = await c07Service.receiveExplicitInput({ sourceRef: 'ui:c07-other', rawInput: 'other concurrent', channel: 'business' });
      const c07Any = c07Service as unknown as {
        explicitIntake: {
          beginMatching: (id: string) => Promise<void>;
          inputRevision: (id: string) => number;
          recordPartial: (id: string, input: {
            readonly kind: 'partial';
            readonly partialRef: string;
            readonly interactionId: string;
            readonly inputRevision: number;
            readonly turnId: string;
            readonly failedAttempt: number;
            readonly maxAttempts: number;
            readonly recoverable: true;
            readonly errors: readonly { readonly path: string; readonly message: string }[];
            readonly userMessage: string;
          }) => void;
          inspect: (id: string) => Promise<{ readonly state: string; readonly partial?: { readonly partialRef: string; readonly resumed?: boolean } }>;
        };
        persistExplicitBrainState: () => void;
      };
      await c07Any.explicitIntake.beginMatching(c07IntId);
      c07Any.explicitIntake.recordPartial(c07IntId, {
        kind: 'partial',
        partialRef: 'partial-rollback-1',
        interactionId: c07IntId,
        inputRevision: c07Any.explicitIntake.inputRevision(c07IntId),
        turnId: 'turn-rollback-1',
        failedAttempt: 1,
        maxAttempts: 2,
        recoverable: true,
        errors: [{ path: 'answer', message: 'incomplete' }],
        userMessage: 'partial step',
      });
      const origPersist = c07Any.persistExplicitBrainState.bind(c07Any);
      let failPersist = true;
      c07Any.persistExplicitBrainState = () => {
        if (failPersist) throw new Error('disk full on explicit state persist');
        origPersist();
      };
      await assert.rejects(
        () => c07Service.continueExplicitPartial({ interactionId: c07IntId, partialRef: 'partial-rollback-1' }),
        /disk full on explicit state persist/,
      );
      const afterPartialFail = await c07Any.explicitIntake.inspect(c07IntId);
      assert.equal(afterPartialFail.state, 'partial');
      assert.equal(Boolean(afterPartialFail.partial?.resumed), false);
      // Concurrent beginMatching interleaving: first save succeeds while second fails save -> durable state stays consistent
      failPersist = false;
      const c07ThirdId = await c07Service.receiveExplicitInput({ sourceRef: 'ui:c07-third', rawInput: 'third begin fail', channel: 'business' });
      let persistCount = 0;
      c07Any.persistExplicitBrainState = () => {
        persistCount += 1;
        if (persistCount === 2) throw new Error('disk full on explicit state persist');
        origPersist();
      };
      const [concFirst, concSecond] = await Promise.allSettled([
        c07Service.interpretExplicitInput({ interactionId: c07OtherId }),
        c07Service.interpretExplicitInput({ interactionId: c07ThirdId }),
      ]);
      assert.equal(concFirst.status, 'fulfilled');
      assert.equal(concSecond.status, 'rejected');
      assert.equal((await c07Any.explicitIntake.inspect(c07ThirdId)).state, 'received');
      assert.equal((await c07Any.explicitIntake.inspect(c07OtherId)).state, 'answered');
      const replayedExplicitJournal = new UiRuntimeJournal(join(c07PersistRoot, 'ui-runtime-journal.jsonl'))
        .replay()
        .filter((rec): rec is Extract<ReturnType<UiRuntimeJournal['replay']>[number], { readonly kind: 'explicit-brain.state' }> => rec.kind === 'explicit-brain.state');
      const lastPersistedThird = replayedExplicitJournal.at(-1)?.state.intake.interactions.find((i) => i.interactionId === c07ThirdId);
      assert.equal(lastPersistedThird?.state, 'received', 'durable state must not persist failed beginMatching transition');
      failPersist = false;
      await assert.rejects(
        () => c07Service.interpretExplicitInput({ interactionId: c07IntId }),
        /explicit input cannot be interpreted from partial/,
      );
    } finally {
      await rm(c07PersistRoot, { recursive: true, force: true });
    }

    // 4b. Legacy operation.started replay without operation.prepared (executedDirectiveRevision === undefined) keeps child's newer directive
    const legacyReplayDir = join(root, 'legacy-started-only');
    await mkdir(legacyReplayDir, { recursive: true });
    const legacyParentId = id('task', 'legacy-parent-1');
    const legacyChildId = id('task', 'legacy-child-1');
    const legacyOpId = id('operation', 'legacy-op-1');
    const legacyCycleId = id('cycle', 'legacy-cycle-1');
    const legacyStartedJournal = new UiRuntimeJournal(join(legacyReplayDir, 'journal.jsonl'));
    legacyStartedJournal.append({ kind: 'task.created', taskId: legacyParentId, taskCounter: 1, title: 'Legacy Parent', directive: 'parent initial', directiveRevision: 1, createdAt: '2026-11-29T00:00:00.000Z' });
    legacyStartedJournal.append({ kind: 'task.created', taskId: legacyChildId, taskCounter: 2, title: 'Legacy Child', directive: 'child initial', directiveRevision: 1, createdAt: '2026-11-29T00:00:01.000Z' });
    legacyStartedJournal.append({ kind: 'operation.started', taskId: legacyChildId, operationId: legacyOpId, cycleId: legacyCycleId, scope: { organId, taskId: legacyChildId, cycleId: legacyCycleId, operationId: legacyOpId }, operationCounter: 1, cycleCounter: 1, executionEpoch: 1, startedAt: '2026-11-29T00:00:02.000Z', input: 'child initial' });
    legacyStartedJournal.append({ kind: 'task.updated', taskId: legacyParentId, title: 'Legacy Parent', directive: 'older parent rev 2', directiveRevision: 2, updatedAt: '2026-11-29T00:00:03.000Z' });
    legacyStartedJournal.append({ kind: 'task.updated', taskId: legacyChildId, title: 'Legacy Child', directive: 'newer child rev 2', directiveRevision: 2, updatedAt: '2026-11-29T00:00:04.000Z' });
    const legacyCkptStore = new FileCheckpointStore(join(legacyReplayDir, `ckpt-${legacyChildId.value}-${legacyCycleId.value}.jsonl`));
    await legacyCkptStore.commit({
      id: id('checkpoint', 'ckpt-legacy-started-only'),
      scope: { organId, taskId: legacyChildId, cycleId: legacyCycleId, operationId: legacyOpId },
      cycleId: legacyCycleId,
      seq: 1,
      previousCheckpointId: null,
      directiveRevision: 1,
      executionEpoch: 1,
      outcome: 'blocked',
      summary: 'legacy started-only blocked',
      recoveryStateRef: { evidenceId: id('evidence', 'legacy-rec'), kind: 'operation', source: 'humanagent.runtime', locator: 'op/rec', scope: { organId, taskId: legacyChildId, cycleId: legacyCycleId, operationId: legacyOpId } },
      evidenceRefs: [],
      next: { kind: 'wait', ref: 'legacy' },
    });
    const legacyStartedService = new UiRuntimeService({
      mode: 'fake',
      organId,
      binding,
      port: new FakeReplayExecutionRuntimePort({
        binding,
        stepDelayMs: 5,
        replay: [{ kind: 'terminal', state: 'blocked', summary: 'replayed legacy child', terminalState: 'blocked' }],
      }),
      checkpointStoreFor: (tid, cid) => tid.value === legacyChildId.value && cid.value === legacyCycleId.value
        ? legacyCkptStore
        : new FileCheckpointStore(join(legacyReplayDir, `ckpt-${tid.value}-${cid.value}.jsonl`)),
      closurePort: legacyStartedJournal,
      journal: legacyStartedJournal,
      attentionPort: {
        async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
        async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
      },
      providerState: 'ready',
      memory: {
        coordinator: new MemoryCoordinator(),
        backend: new DeterministicMemoryBackend(),
        projectKey: 'project-legacy-started-only',
        roleId: 'execution',
      },
      explicitBrainInterpreter: {
        async interpret(input) {
          return { kind: 'answer', normalizedInput: input.rawInput, knownFacts: [], decisionRefs: [], answer: 'ok' };
        },
      },
      runtimeComposition: { admitExecution: async () => {} },
    });
    const legacyMutable = legacyStartedService as unknown as {
      options: { taskIdentity?: unknown };
      subscriptionControl?: unknown;
      coordinator: RuntimeTaskCoordinator;
      continueTaskWithReceipt: (tid: ReturnType<typeof id>, opts?: { readonly idempotencyKey?: string }) => Promise<unknown>;
    };
    legacyMutable.options.taskIdentity = {
      read: async ({ taskId: readId }: { readonly taskId: { readonly value: string } }) =>
        readId.value === legacyParentId.value
          ? { taskId: legacyParentId, source: { requirementId: 'req-legacy-started' } }
          : undefined,
    };
    legacyMutable.subscriptionControl = {
      list: async () => [{
        subscription: { subscriptionId: 'sub-legacy-started', goalId: 'req-legacy-started', scheduleRevision: 1, state: 'active', busyPolicy: 'skip', currentOccurrenceOrdinal: 1 },
        claims: [{ taskId: legacyChildId, occurrenceId: 'occ-legacy-started' }],
      }],
    };
    await (legacyMutable.coordinator as unknown as { hydrate: () => Promise<void> }).hydrate();
    // Manually settle final execution.terminal on the legacy checkpoint so start action is allowed
    legacyStartedJournal.append({
      kind: 'operation.event',
      operationId: legacyOpId,
      event: {
        eventId: 'evt-legacy-term',
        seq: 1,
        occurredAt: '2026-11-29T00:00:02.500Z',
        taskId: legacyChildId,
        operationId: legacyOpId.value,
        executionEpoch: 1,
        kind: 'execution.terminal',
        state: 'blocked',
        summary: 'legacy blocked',
        evidenceRefs: [],
        terminalPhase: 'final',
        unprojected: true,
      },
    });
    const legacyStartedServiceReopened = new UiRuntimeService({
      mode: 'fake',
      organId,
      binding,
      port: new FakeReplayExecutionRuntimePort({
        binding,
        stepDelayMs: 5,
        replay: [{ kind: 'terminal', state: 'blocked', summary: 'replayed legacy child', terminalState: 'blocked' }],
      }),
      checkpointStoreFor: (tid, cid) => tid.value === legacyChildId.value && cid.value === legacyCycleId.value
        ? legacyCkptStore
        : new FileCheckpointStore(join(legacyReplayDir, `ckpt-${tid.value}-${cid.value}.jsonl`)),
      closurePort: legacyStartedJournal,
      journal: new UiRuntimeJournal(join(legacyReplayDir, 'journal.jsonl')),
      attentionPort: {
        async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
        async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
      },
      providerState: 'ready',
      memory: {
        coordinator: new MemoryCoordinator(),
        backend: new DeterministicMemoryBackend(),
        projectKey: 'project-legacy-started-only',
        roleId: 'execution',
      },
      explicitBrainInterpreter: {
        async interpret(input) {
          return { kind: 'answer', normalizedInput: input.rawInput, knownFacts: [], decisionRefs: [], answer: 'ok' };
        },
      },
      runtimeComposition: { admitExecution: async () => {} },
    });
    const legacyReopenedMutable = legacyStartedServiceReopened as unknown as typeof legacyMutable;
    legacyReopenedMutable.options.taskIdentity = legacyMutable.options.taskIdentity;
    legacyReopenedMutable.subscriptionControl = legacyMutable.subscriptionControl;
    await (legacyReopenedMutable.coordinator as unknown as { hydrate: () => Promise<void> }).hydrate();
    await legacyReopenedMutable.continueTaskWithReceipt(legacyChildId, { idempotencyKey: 'legacy-started-only-key' });
    assert.equal(legacyReopenedMutable.coordinator.taskSnapshot(legacyChildId).input, 'newer child rev 2');
    await waitFor(() => legacyStartedServiceReopened.taskDashboard(legacyChildId).state === 'blocked', 'legacy started-only continued settled');

    // 3f (run last so shared journal stays monotonic with service).
    // Cold restart preserves child's newer own directive instead of reverting to older parent revision.
    await service.updateTask(lineageChild.taskId, { directive: 'child newer after parent rev 3' });
    await service.startExecution(lineageChild.taskId, { prompt: 'child newer after parent rev 3' });
    await waitFor(() => service.taskDashboard(lineageChild.taskId).state === 'blocked', 'child newer settled before restart');
    const coldJournalAfterChild = new UiRuntimeJournal(join(root, 'journal.jsonl'));
    const coldServiceAfterChild = new UiRuntimeService({
      mode: 'fake',
      organId,
      binding,
      port: new FakeReplayExecutionRuntimePort({
        binding,
        stepDelayMs: 5,
        replay: [{ kind: 'terminal', state: 'blocked', summary: 'cold blocked', terminalState: 'blocked' }],
      }),
      checkpointStoreFor: (tid, cid) => new FileCheckpointStore(join(root, `ckpt-${tid.value}-${cid.value}.jsonl`)),
      closurePort: coldJournalAfterChild,
      journal: coldJournalAfterChild,
      attentionPort: {
        async publish(input) { return { attentionId: input.attentionId, delivered: true }; },
        async resolve(input) { return { attentionId: input.attentionId, delivered: true }; },
      },
      providerState: 'ready',
      memory: {
        coordinator: new MemoryCoordinator(),
        backend: new DeterministicMemoryBackend(),
        projectKey: 'project-continue-strict',
        roleId: 'execution',
      },
      explicitBrainInterpreter: {
        async interpret(input) {
          return { kind: 'answer', normalizedInput: input.rawInput, knownFacts: [], decisionRefs: [], answer: 'ok' };
        },
      },
      runtimeComposition: { admitExecution: async () => {} },
    });
    const coldMutable = coldServiceAfterChild as unknown as {
      options: { taskIdentity?: unknown };
      subscriptionControl?: unknown;
      coordinator: RuntimeTaskCoordinator;
      continueTaskWithReceipt: (
        tid: ReturnType<typeof id>,
        opts?: { readonly idempotencyKey?: string },
      ) => Promise<unknown>;
    };
    coldMutable.options.taskIdentity = mutableService.options.taskIdentity;
    coldMutable.subscriptionControl = mutableService.subscriptionControl;
    await (coldMutable.coordinator as unknown as { hydrate: () => Promise<void> }).hydrate();
    await coldMutable.continueTaskWithReceipt(lineageChild.taskId, { idempotencyKey: 'cold-restart-keep-child-key' });
    assert.equal(coldMutable.coordinator.taskSnapshot(lineageChild.taskId).input, 'child newer after parent rev 3');
    await waitFor(() => coldServiceAfterChild.taskDashboard(lineageChild.taskId).state === 'blocked', 'cold continued settled');
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('ambiguous task.read_result does not authorize task.resume after target resolves to a child', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-ambiguous-read-'));
  let requestCount = 0;
  let resumeCalls = 0;
  const toolOutputs: string[] = [];
  const server = createServer(async (request, response) => {
    if (request.method === 'GET') {
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ data: [{ id: 'model-continue-test' }], status: 'ok' }));
      return;
    }
    const chunks: Buffer[] = [];
    for await (const chunk of request) chunks.push(Buffer.from(chunk));
    const wire = JSON.parse(Buffer.concat(chunks).toString('utf8')) as {
      tools?: readonly { name?: string }[];
      input?: readonly { type?: string; output?: string }[];
    };
    if (wire.tools === undefined) {
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      response.end([
        { type: 'response.created', response: { id: 'drain' } },
        { type: 'response.output_text.done', item_id: 'drain-text', text: 'transport drained' },
        { type: 'response.completed', response: { id: 'drain' } },
      ].map((frame) => `data: ${JSON.stringify(frame)}\n\n`).join(''));
      return;
    }
    for (const item of wire.input ?? []) {
      if (item.type === 'function_call_output' && typeof item.output === 'string') toolOutputs.push(item.output);
    }
    requestCount += 1;
    response.writeHead(200, { 'content-type': 'text/event-stream' });
    if (requestCount === 1) {
      response.end([
        { type: 'response.created', response: { id: 'resp-amb-1' } },
        {
          type: 'response.output_item.done',
          output_index: 0,
          item: {
            type: 'function_call',
            id: 'fc-amb-read',
            call_id: 'call-amb-read',
            name: 'task_read_result',
            arguments: JSON.stringify({ taskId: 'parent-amb-1' }),
          },
        },
        { type: 'response.completed', response: { id: 'resp-amb-1' } },
      ].map((frame) => `data: ${JSON.stringify(frame)}\n\n`).join(''));
      return;
    }
    if (requestCount === 2) {
      response.end([
        { type: 'response.created', response: { id: 'resp-amb-2' } },
        {
          type: 'response.output_item.done',
          output_index: 0,
          item: {
            type: 'function_call',
            id: 'fc-amb-resume',
            call_id: 'call-amb-resume',
            name: 'task_resume',
            arguments: JSON.stringify({ taskId: 'parent-amb-1' }),
          },
        },
        { type: 'response.completed', response: { id: 'resp-amb-2' } },
      ].map((frame) => `data: ${JSON.stringify(frame)}\n\n`).join(''));
      return;
    }
    response.end([
      { type: 'response.created', response: { id: 'resp-amb-3' } },
      {
        type: 'response.output_item.done',
        output_index: 0,
        item: {
          type: 'function_call',
          id: 'fc-amb-end',
          call_id: 'call-amb-end',
          name: 'humanagent_turn_end',
          arguments: JSON.stringify({
            kind: 'simple',
            decision: {
              kind: 'answer',
              normalizedInput: '继续 parent-amb-1',
              knownFacts: ['task.read_result was ambiguous'],
              decisionRefs: ['decision:ambiguous-read-required'],
              answer: '需要先重新读取具体执行记录。',
            },
            checkpointRecord: { index: { action: '核对目标任务', result: '需要具体指定' } },
          }),
        },
      },
      { type: 'response.completed', response: { id: 'resp-amb-3' } },
    ].map((frame) => `data: ${JSON.stringify(frame)}\n\n`).join(''));
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('missing server port');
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
    const transport = new V3ProviderHttpTransport<InteractionParentProviderExecutionIdentityRef>({
      binding: localBinding,
      baseUrl,
      source: 'http',
      evidence,
    });
    const port = new ProviderAdapter<InteractionParentProviderExecutionIdentityRef>({
      binding: localBinding,
      routeRef: 'model-continue-test',
      codec: new ResponsesProviderCodec(),
      evidence,
      transport,
    });
    const interpreter = createProviderExplicitBrainInterpreter({
      organId,
      interactionScopeId: 'ambiguous-read-test',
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
      helperFactory: async () => { throw new Error('business execution is forbidden'); },
      templateRoot: join(process.cwd(), 'packages/agent-templates/templates'),
    });
    let resolvedAmbiguity = false;
    const output = await interpreter.interpret({
      interactionId: 'int-amb-1',
      inputRevision: 1,
      sourceRef: 'ui:amb-1',
      rawInput: '继续 parent-amb-1',
      clarifications: [],
      taskCandidates: [{
        taskId: 'parent-amb-1',
        title: '模糊父任务',
        status: 'blocked',
        currentInput: 'run parent',
      }],
      readTaskResult: async () => resolvedAmbiguity
        ? { taskId: 'parent-amb-1', executionTaskId: 'child-amb-1', status: 'blocked', publicationState: 'committed', resultAvailable: false }
        : { taskId: 'parent-amb-1', status: 'blocked', publicationState: 'ambiguous', executionTaskIds: ['child-amb-1', 'child-amb-2'], resultAvailable: false },
      resumeTask: async () => {
        resumeCalls += 1;
        return { taskId: 'parent-amb-1', status: 'running', continuation: 'released' };
      },
      onStep: () => {},
    });
    assert.equal(output.kind, 'answer');
    assert.equal(resumeCalls, 0, 'ambiguous read must not unlock task.resume');
    assert.equal(toolOutputs.some((raw) => raw.includes('task.resume.read-required')), true);
  } finally {
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await rm(root, { recursive: true, force: true });
  }
});
