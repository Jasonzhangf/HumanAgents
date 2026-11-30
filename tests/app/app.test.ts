import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { appendFile, mkdir, mkdtemp, open, readdir, readFile, realpath, rm, symlink, writeFile } from 'node:fs/promises';
import { execFileSync, spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { homedir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { ensureControlLayout, formatPairingCommand, loadConfiguration, resolveRuntimePaths, type AgentRole } from '../../packages/config/src/index.js';
import { loadBuiltinPromptSegments } from '../../packages/agent-templates/src/index.js';
import { AppLifecycleError, checkpointEvidenceDigest, closeRuntime, composeAgentDriver, composeMemory, composeMemoryRuntime, composeRuntimeMemory, createJsonlCheckpointClosurePort, createJsonlCheckpointJournal, createJsonlEventJournal, createProjectSourceUpdateOwner, entryCompositionInventory, FakeProviderAgentDriver, fakeExecutionBinding, filesystemTaskEvidence, memoryDriverFactory, openAgentOperation, openRuntime, prepareAgentProvider, probeExecutionRuntime, readCheckpointEvidence, readRunManifest, resumeAgentOperation, resumeRuntime, runAgentOperation, serveCompositionComplete, serveCompositionManifestMatches, settleSessionOutcome, type RuntimeExecutionBinding } from '../../packages/app/src/index.js';
import { id, type AgentClosure, type AgentDriver, type AgentEvent, type AgentInput, type AgentOutput, type AgentStartRequest, type Checkpoint, type EvidenceRef, type ExecutionRuntimePort, type ProviderBinding, type ProviderCloseResult, type ProviderEvent, type ProviderReadiness, type ProviderRecoveryResult, type ProviderSettlement, type ProviderStartReceipt, type ProviderStopReceipt, type ProviderSubmitResult, type OperationId, type StopRequestReceipt } from '../../packages/contracts/src/index.js';
import { canonicalJsonStringify, checkpointCommitIdentityV2 } from '../../packages/contracts/src/index.js';
import { SessionStore } from '../../packages/app/src/session-store.js';
import { FakeAgentDriver } from '../../packages/adapters/testing/src/index.js';
import { DeterministicMemoryBackend, RootedMemoryPersistence } from '../../packages/adapters/memory/src/index.js';
import { JsonlOrganJournal, JournalCommitConflictError, JournalIntegrityError } from '../../packages/adapters/jsonl/src/index.js';
import { checkpointCommitId } from '../../packages/runtime/src/checkpoints/coordinator.js';
import { submitCheckpoint } from '../../packages/runtime/src/checkpoints/submission.js';
import { readCommittedCheckpoint } from '../../packages/app/src/checkpoint-journal.js';
import { createMemoryAnalysisRequestedEvent, memoryAnalysisRequestFromEvent } from '../../packages/runtime/src/memory/index.js';
import { MemoryAgent } from '../../packages/runtime/src/memory/index.js';
import { FakeReplayExecutionRuntimePort, FileCheckpointStore, UiRuntimeService, UiRuntimeJournal } from '../../packages/app/src/ui-runtime/index.js';
import { AccessControlService } from '../../packages/app/src/ui-runtime/access-control.js';
import type { AttentionPort } from '../../packages/runtime/src/index.js';
import { prepareAgentOperation } from '../../packages/app/src/agent-operation.js';
import { closeAgentProvider } from '../../packages/app/src/agent-driver-composition.js';
import { RuntimeTaskCoordinator } from '../../packages/runtime/src/ui-runtime/coordinator.js';
import { TaskIdentityConsumer } from '../../packages/runtime/src/orchestration/task-identity.js';
import { JsonlTaskIdentityJournal } from '../../packages/adapters/jsonl/src/task-identities.js';
import { JsonlTaskGrantJournal } from '../../packages/adapters/jsonl/src/task-grants.js';
import { createJsonlRuntimeTaskCurrentStateJournal } from '../../packages/app/src/runtime-current-state-journal.js';
import { createJsonlNativeSaveProgressPort } from '../../packages/adapters/jsonl/src/native-save-progress.js';
import { createJsonlClosedTurnPlannerCallJournal } from '../../packages/app/src/ui-runtime/planner-call-journal.js';
import { readDaemonLease } from '../../packages/app/src/supervisor/index.js';

const providerBinding: ProviderBinding = {
  bindingId: 'binding-integration',
  providerId: 'provider-integration',
  protocol: 'responses',
  endpointRef: 'endpoint-integration',
  modelRef: 'model-integration',
  configDigest: 'sha256:integration-config',
  capabilityDigest: 'sha256:integration-capability',
};

const readiness: ProviderReadiness = {
  bindingId: providerBinding.bindingId,
  providerId: providerBinding.providerId,
  protocol: providerBinding.protocol,
  state: 'ready',
  capabilityDigest: providerBinding.capabilityDigest,
  checkedAt: '2026-01-01T00:00:00.000Z',
  expiresAt: '2099-01-01T00:00:00.000Z',
  evidenceRefs: [],
};

function executionPort(readinessResult: ProviderReadiness = readiness): ExecutionRuntimePort {
  const identity = { runtimeId: 'runtime-integration', taskId: { scope: 'task' as const, value: 'task-integration' }, operationId: { scope: 'operation' as const, value: 'operation-integration' }, executionEpoch: 1 };
  const evidenceRefs: readonly EvidenceRef[] = [];
  const port: ExecutionRuntimePort = {
    kind: 'humanagent.execution-runtime-port',
    probe: async () => readinessResult,
    capabilities: async () => ({ ...readinessResult, capabilities: ['integration'], version: 'test', digest: providerBinding.capabilityDigest }),
    start: async (): Promise<ProviderStartReceipt> => ({ ...identity, startedAt: '2026-01-01T00:00:00.000Z', evidenceRefs }),
    resume: async (): Promise<ProviderRecoveryResult> => ({ ...identity, checkpointId: { scope: 'checkpoint', value: 'checkpoint-integration' }, recovered: true, staleRejected: false, recoveryStateRef: { evidenceId: { scope: 'evidence', value: 'recovery' }, kind: 'execution', source: 'test', locator: 'recovery', scope: { organId: { scope: 'organ', value: 'organ-integration' }, taskId: identity.taskId, operationId: identity.operationId } }, evidenceRefs }),
    submit: async (): Promise<ProviderSubmitResult> => ({ ...identity, status: 'completed', outputRefs: ['output-integration'], evidenceRefs }),
    observe: async function* (): AsyncIterable<ProviderEvent> { yield { ...identity, eventId: 'event-integration', kind: 'terminal', terminalState: 'succeeded', evidenceRefs }; },
    requestStop: async (): Promise<ProviderStopReceipt> => ({ ...identity, status: 'accepted', receivedAt: '2026-01-01T00:00:00.000Z', evidenceRefs }),
    settle: async (): Promise<ProviderSettlement> => ({ ...identity, state: 'succeeded', evidenceRefs, resourceRelease: { state: 'released', evidenceRefs }, persistence: { state: 'committed', evidenceRefs } }),
    close: async (): Promise<ProviderCloseResult> => ({ bindingId: providerBinding.bindingId, providerId: providerBinding.providerId, protocol: providerBinding.protocol, state: 'closed', evidenceRefs }),
  };
  return port;
}

function runtimeBinding(port = executionPort()): RuntimeExecutionBinding {
  return { binding: { runtimeId: 'runtime-integration', provider: providerBinding }, port };
}

async function createConfiguredWorkspace(prefix: string): Promise<{ root: string; controlRoot: string; workspace: string }> {
  const root = await mkdtemp(join(tmpdir(), prefix));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  return { root, controlRoot, workspace };
}

async function nativePairFixture() {
  const fixture = await createConfiguredWorkspace('native-shared-pair-');
  const upstream = await memoryUpstream('native.preparation.model');
  const configPath = join(fixture.controlRoot, 'config.toml');
  const config = (await readFile(configPath, 'utf8')).replace('driverRef = "fake"', [
    'driverRef = "rcc"',
    'provider.provider = "rcc"',
    'provider.binding = "native-preparation-binding"',
    'provider.protocol = "responses"',
    'provider.model = "native.preparation.model"',
    'provider.route = "native-preparation-route"',
    `provider.baseUrl = "${upstream.baseUrl}"`,
  ].join('\n'));
  await writeFile(configPath, config, 'utf8');
  const paths = await resolveRuntimePaths(fixture);
  const configuration = await loadConfiguration(paths);
  return { ...fixture, upstream, paths, configuration };
}

test('native shared-pair preparation binds final identity without starting and closes its own pair', async () => {
  const fixture = await nativePairFixture();
  const pairs: Awaited<ReturnType<typeof prepareAgentProvider>>[] = [];
  const calls: Pick<Parameters<typeof prepareAgentProvider>[0], 'roleId' | 'configuredAgentId'>[] = [];
  const closed: ProviderCloseResult[] = [];
  try {
    const input = {
      ...fixture, sessionId: 'native-prepared', plan: 'default', prompt: 'prepare only',
      runtimeId: 'native-final-runtime', taskId: id('task', 'native-final-task'),
      operationId: id('operation', 'native-final-operation'), executionEpoch: 7, directiveRevision: 3,
      prepareAgentProvider: async (selected: Pick<Parameters<typeof prepareAgentProvider>[0], 'roleId' | 'configuredAgentId'>) => {
        calls.push(selected);
        const pair = await prepareAgentProvider({ ...selected, agentProviderBindings: fixture.configuration.agentProviderBindings, evidenceRoot: join(fixture.controlRoot, 'pair-evidence') });
        pairs.push(pair);
        const close = pair.port.close.bind(pair.port);
        pair.port.close = async (binding) => { const receipt = await close(binding); closed.push(receipt); return receipt; };
        return pair;
      },
    };
    const prepared = await prepareAgentOperation(input);
    assert.deepEqual(calls, [{ roleId: prepared.agent.roleId, configuredAgentId: prepared.agent.agentId }]);
    assert.equal(pairs.length, 1);
    assert.equal(pairs[0]!.configuredAgentId, prepared.agent.agentId);
    assert.equal(pairs[0]!.binding.modelRef, 'native.preparation.model');
    const binding = prepared.execution.runtime.binding;
    assert.equal(binding.runtimeId, input.runtimeId);
    assert.deepEqual(binding.taskId, input.taskId);
    assert.deepEqual(binding.operationId, input.operationId);
    assert.equal(binding.executionEpoch, 7);
    assert.deepEqual(binding.cycleId, prepared.cycleId);
    assert.deepEqual(binding.organId, prepared.scope.organId);
    assert.equal(binding.assignmentId, 'native-prepared-assignment');
    assert.equal(prepared.execution.runtime.driver, prepared.driver);
    assert.equal(prepared.execution.runtime.snapshot().state, 'created');
    console.log('native preparation identity', JSON.stringify({ ...binding, scope: prepared.scope, directiveRevision: prepared.directiveRevision, selected: calls[0], model: pairs[0]!.binding.modelRef }));
    const controller = await openAgentOperation({ ...input, sessionId: 'native-opened' });
    assert.deepEqual(calls[1], calls[0]);
    assert.equal(pairs.length, 2);
    assert.equal(controller.snapshot().runtimeId, input.runtimeId);
    assert.equal(controller.snapshot().executionEpoch, 7);
    assert.equal(controller.snapshot().state, 'created');
  } finally {
    for (const pair of pairs) await closeAgentProvider(pair);
    await fixture.upstream.close();
    await rm(fixture.root, { recursive: true });
  }
  assert.deepEqual(closed.map((receipt) => receipt.state), ['closed', 'closed']);
  assert.equal(fixture.upstream.wires.filter((wire) => wire.method === 'POST').length, 0);
  console.log('native preparation resources', JSON.stringify({ rootRemoved: fixture.root, closed: closed.map((receipt) => receipt.state), readinessRequests: fixture.upstream.wires.length, generationPosts: 0 }));
});

test('management prompts follow explicit roster authority and do not elevate ordinary agents', async () => {
  const fixture = await nativePairFixture();
  try {
    const configPath = join(fixture.controlRoot, 'config.toml');
    let config = await readFile(configPath, 'utf8');
    config = config
      .replace('templateRef = "builtin/interaction@1.0.0"', 'templateRef = "builtin/interaction@1.1.0"')
      .replace('tools = ["input.receive", "task.query", "proposal.render"]', 'tools = ["task.query"]');
    const internalPath = join(fixture.controlRoot, 'internal.toml');
    const originalInternal = await readFile(internalPath, 'utf8');
    await writeFile(internalPath, originalInternal + '\nceoAgentId = "interaction-default"\n', 'utf8');
    await writeFile(configPath, config, 'utf8');
    const ceoConfiguration = await loadConfiguration(fixture.paths);
    const ceoAgent = ceoConfiguration.agentRoster.find((agent) => agent.agentId === 'interaction-default')!;
    const ceo = await prepareAgentOperation({
      ...fixture,
      configuration: ceoConfiguration,
      sessionId: 'management-ceo-prompt',
      plan: 'default',
      prompt: 'cross-project objective',
      runtimeId: 'management-ceo-runtime',
      taskId: id('task', 'management-ceo-task'),
      operationId: id('operation', 'management-ceo-operation'),
      agent: ceoAgent,
      composed: { driver: new FakeAgentDriver({}) },
      prepareAgentProvider: async () => { throw new Error('fake composed execution must not acquire a provider'); },
    });
    assert.match(ceo.prompt, /# CEO/);
    assert.equal(ceo.prompt.includes('# Project leader'), false);
    assert.match(ceo.prompt, /This prompt does not grant/);

    await writeFile(internalPath, originalInternal, 'utf8');
    const projectLeadConfiguration = await loadConfiguration(fixture.paths);
    const projectLeadAgent = projectLeadConfiguration.agentRoster.find((agent) => agent.agentId === 'interaction-default')!;
    const projectLead = await prepareAgentOperation({
      ...fixture,
      configuration: projectLeadConfiguration,
      sessionId: 'management-project-lead-prompt',
      plan: 'default',
      prompt: 'project objective',
      runtimeId: 'management-project-lead-runtime',
      taskId: id('task', 'management-project-lead-task'),
      operationId: id('operation', 'management-project-lead-operation'),
      agent: projectLeadAgent,
      composed: { driver: new FakeAgentDriver({}) },
      prepareAgentProvider: async () => { throw new Error('fake composed execution must not acquire a provider'); },
    });
    assert.equal(projectLead.prompt.includes('# CEO'), false);
    assert.match(projectLead.prompt, /# Project leader/);
    assert.equal(projectLead.prompt.includes('# Management role'), true);

    const executionConfiguration = await loadConfiguration(fixture.paths);
    const executionAgent = executionConfiguration.agentRoster.find((agent) => agent.roleId === 'execution') ?? {
      agentId: 'execution-default',
      roleId: 'execution',
      templateRef: 'builtin/execution@1.1.0',
      driverRef: 'fake',
      skills: [],
      tools: [],
      permissions: [],
      memoryScopes: ['task'],
      resourceClass: 'foreground',
    };
    const execution = await prepareAgentOperation({
      ...fixture,
      configuration: executionConfiguration,
      sessionId: 'management-ordinary-execution-prompt',
      plan: 'default',
      prompt: 'ordinary worker assignment',
      runtimeId: 'management-ordinary-execution-runtime',
      taskId: id('task', 'management-ordinary-execution-task'),
      operationId: id('operation', 'management-ordinary-execution-operation'),
      agent: executionAgent,
      composed: { driver: new FakeAgentDriver({}) },
      prepareAgentProvider: async () => { throw new Error('fake composed execution must not acquire a provider'); },
    });
    assert.equal(execution.prompt.includes('# Management role'), false);
    assert.equal(execution.prompt.includes('# CEO'), false);
    assert.equal(execution.prompt.includes('# Project leader'), false);
    assert.match(execution.prompt, /# Execution Agent/);

    await writeFile(configPath, config.replace('roleId = "interaction"', 'roleId = "interaction"\nmanagementRole = "ceo"'), 'utf8');
    await assert.rejects(() => loadConfiguration(fixture.paths), /managementRole/);
  } finally {
    await fixture.upstream.close();
    await rm(fixture.root, { recursive: true, force: true });
  }
});

test('native shared-pair preparation closes acquired pairs on template failure and preserves cleanup errors', async () => {
  for (const failClose of [false, true]) {
    const fixture = await nativePairFixture();
    let closeCount = 0;
    let receipt: ProviderCloseResult | undefined;
    const cleanupError = new Error('native pair close evidence failure');
    try {
      const input = {
        ...fixture, configuration: { ...fixture.configuration, promptCatalog: {} },
        sessionId: 'native-template-invalid', plan: 'default', prompt: 'prepare only',
        prepareAgentProvider: async (selected: Pick<Parameters<typeof prepareAgentProvider>[0], 'roleId' | 'configuredAgentId'>) => {
          const pair = await prepareAgentProvider({ ...selected, agentProviderBindings: fixture.configuration.agentProviderBindings, evidenceRoot: join(fixture.controlRoot, 'pair-evidence') });
          const close = pair.port.close.bind(pair.port);
          pair.port.close = async (binding) => {
            closeCount += 1;
            receipt = await close(binding);
            if (failClose) throw cleanupError;
            return receipt;
          };
          return pair;
        },
      };
      await assert.rejects(() => openAgentOperation(input), (error: unknown) => {
        const original = failClose && error instanceof AggregateError ? error.errors[0] : error;
        if (!(original instanceof AppLifecycleError)) throw original;
        assert.equal(original.code, 'template-invalid');
        if (failClose) { if (!(error instanceof AggregateError)) throw error; assert.equal(error.errors[1], cleanupError); }
        return true;
      });
      assert.equal(closeCount, 1);
      assert.equal(receipt?.state, 'closed');
      assert.equal(fixture.upstream.wires.filter((wire) => wire.method === 'POST').length, 0);
      console.log('native preparation failure cleanup', JSON.stringify({ failClose, closeCount, actualClose: receipt?.state, original: 'template-invalid', generationPosts: 0 }));
    } finally {
      await fixture.upstream.close();
      await rm(fixture.root, { recursive: true });
    }
  }
});

test('native CLI shared-pair boundary keeps actual run and recoverable resume unbound', async () => {
  const fixture = await nativePairFixture();
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  const sessionId = 'native-cli-resume';
  try {
    const runtime = await openRuntime({ controlRoot: fixture.controlRoot, workspace: fixture.workspace, plan: 'default', sessionId });
    await new SessionStore(fixture.paths).append(sessionId, { type: 'session.state', state: 'running' }, runtime.lock);
    await runtime.lock.release();
    const first = await runAgentOperation({ ...fixture, sessionId, plan: 'default', prompt: 'seed recoverable checkpoint', composed: { driver: new FakeAgentDriver({ [`${sessionId}-assignment`]: 'failed' }) }, prepareAgentProvider: async () => { throw new Error('composed execution must retain its own driver'); } });
    assert.equal(first.checkpoint.outcome, 'failed');
    // Both entries must fail before any provider wire. The run entry guards the
    // missing control pair at its native admission edge
    // (packages/app/src/cli.ts:1332-1339, error code at :2145); resume without a
    // pair reaches the canonical legacy reentry owner and is rejected there as
    // read-only (packages/runtime/src/checkpoints/submission.ts:562 through
    // packages/app/src/cli.ts:1455-1460).
    for (const [command, expectedFailure] of [
      ['run', /native-control\.session-missing/],
      ['resume', /legacy unbound reentry is read-only/],
    ] as const) {
      await assert.rejects(async () => execFileSync(process.execPath, [cli, command, '--workspace', fixture.workspace, '--control-root', fixture.controlRoot, '--plan', 'default', '--session', command === 'run' ? 'native-cli-run' : sessionId, '--prompt', 'prepare boundary'], { encoding: 'utf8', stdio: 'pipe' }), (error: unknown) => {
        if (!(error instanceof Error && 'stderr' in error && 'status' in error)) throw error;
        assert.ok(error.status !== 0);
        assert.match(String(error.stderr), expectedFailure);
        assert.equal(/rcc-port-unbound/.test(String(error.stderr)), false);
        console.log(`native CLI ${command} actual failure`, String(error.stderr));
        return true;
      });
    }
    assert.equal(fixture.upstream.wires.length, 0);
    const manifest = await readRunManifest(fixture.paths, sessionId);
    assert.equal(manifest.driverRef, 'rcc');
    const runForwarded: Pick<Parameters<typeof prepareAgentProvider>[0], 'roleId' | 'configuredAgentId'>[] = [];
    await assert.rejects(() => runAgentOperation({
      ...fixture, sessionId: 'native-run-forwarding', plan: 'default', prompt: 'forwarding probe',
      prepareAgentProvider: async (selected) => {
        runForwarded.push(selected);
        throw new AppLifecycleError('native-forwarding-probe', 'run reached the selected-agent callback', 'forward the callback through the run wrapper', 'humanagent.app.run-operation');
      },
    }), (error: unknown) => {
      assert.equal(runForwarded.length, 1);
      assert.equal(runForwarded[0]!.configuredAgentId, manifest.agentId);
      if (!(error instanceof AppLifecycleError)) throw error;
      assert.equal(error.code, 'native-forwarding-probe');
      return true;
    });
    // J1a: resume of a legacy unbound checkpoint is read-only, so it rejects at
    // the canonical reentry owner (packages/app/src/run-operation.ts:207 and
    // packages/runtime/src/checkpoints/submission.ts:562) before any provider
    // preparation. A supplied selected-agent callback must never be reached,
    // which keeps the actual run and resume entries unbound.
    const forwarded: Pick<Parameters<typeof prepareAgentProvider>[0], 'roleId' | 'configuredAgentId'>[] = [];
    const resumeInput = {
      paths: fixture.paths,
      configuration: fixture.configuration,
      workspace: fixture.workspace,
      sessionId,
      plan: 'default',
      prompt: 'forwarding probe',
      taskId: manifest.taskId,
      cycleId: manifest.cycleId,
      scope: manifest.scope,
      executionEpoch: manifest.executionEpoch,
      directiveRevision: manifest.directiveRevision,
      agentId: manifest.agentId,
      driverRef: manifest.driverRef,
      prepareAgentProvider: async (selected: Pick<Parameters<typeof prepareAgentProvider>[0], 'roleId' | 'configuredAgentId'>) => {
        forwarded.push(selected);
        throw new AppLifecycleError('native-forwarding-probe', 'resume reached the selected-agent callback', 'forward the callback through the resume wrapper', 'humanagent.app.run-operation');
      },
    };
    await assert.rejects(() => resumeAgentOperation(resumeInput), (error: unknown) => {
      assert.equal(forwarded.length, 0);
      if (!(error instanceof Error)) throw error;
      assert.equal(error.name, 'CheckpointSubmissionError');
      assert.match(error.message, /legacy unbound reentry is read-only/);
      return true;
    });
    assert.equal(fixture.upstream.wires.length, 0);
    console.log('native CLI forwarding', JSON.stringify({ forwarded: forwarded.length, selected: forwarded[0], generationPosts: 0 }));
    const session = await new SessionStore(fixture.paths).open(sessionId);
    console.log('native CLI boundary', JSON.stringify({ providerRequests: fixture.upstream.wires.length, manifestEpoch: manifest.executionEpoch, sessionRecordTypes: session.records.map((record) => record.type) }));
  } finally {
    await fixture.upstream.close();
    await rm(fixture.root, { recursive: true });
  }
});

/**
 * Native CLI durable layout. This is the coordination point with the concurrent
 * CLI caller author (accepted r5/r6 plan): the plan names
 * `join(paths.checkpointsRoot, 'rcc', 'ui-runtime-journal.jsonl')` while the live
 * serve composition writes `join(paths.checkpointsRoot, 'ui-runtime', mode, ...)`.
 * This fixture follows the actual serve layout so the retained Task is the same
 * Task the running instance replays.
 */
function nativeRuntimeLayout(paths: { readonly checkpointsRoot: string }) {
  const modeRoot = join(paths.checkpointsRoot, 'ui-runtime', 'rcc');
  return {
    modeRoot,
    preparedJournalPath: join(modeRoot, 'ui-runtime-journal.jsonl'),
    organJournalPath: join(modeRoot, 'task-control.jsonl'),
  };
}

const nativeProcessFixtureRoot = process.env.HUMANAGENT_TEST_ROOT
  ?? join(tmpdir(), 'humanagent-test-fixtures', 'provider-cli-native-process-r1-20261013');

interface NativeUpstreamWire {
  readonly method: string;
  readonly path: string;
  readonly body: string;
}

function nativeRecord(value: unknown, label: string): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) throw new Error(`native Planner request is missing ${label}`);
  return value as Record<string, unknown>;
}

function nativeText(value: unknown, label: string): string {
  if (typeof value !== 'string' || value.trim().length === 0) throw new Error(`native Planner request is missing ${label}`);
  return value;
}

function nativeLocators(value: unknown): readonly string[] {
  if (!Array.isArray(value)) return [];
  const locators: string[] = [];
  for (const ref of value) {
    const locator = (ref as { readonly locator?: unknown } | null)?.locator;
    if (typeof locator === 'string' && locator.length > 0) locators.push(locator);
  }
  return locators;
}

/**
 * The independent Planner sends its JSON business payload as the first user
 * message. `de9d549f8` now folds the planner instructions before that payload,
 * so the message is `${instructions}\n\n${firstContent}`. Parse both the folded
 * and the legacy forms, and recognize the payload from its actual fields rather
 * than a request ordinal.
 */
function nativePlannerPayload(raw: string): Record<string, unknown> | undefined {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return undefined;
  }
  const input = (parsed as { readonly input?: readonly { readonly type?: string; readonly role?: string;
    readonly content?: readonly { readonly type?: string; readonly text?: string }[] }[] }).input ?? [];
  for (const item of input) {
    if (item.type !== 'message' || item.role !== 'user') continue;
    for (const part of item.content ?? []) {
      if (part.type !== 'input_text' || typeof part.text !== 'string') continue;
      const candidates = part.text.includes('\n\n{')
        ? [part.text, part.text.slice(part.text.lastIndexOf('\n\n{') + 2)]
        : [part.text];
      for (const candidate of candidates) {
        let parsed: unknown;
        try {
          parsed = JSON.parse(candidate);
        } catch {
          continue;
        }
        if (typeof parsed === 'object' && parsed !== null && !Array.isArray(parsed)
          && (parsed as Record<string, unknown>).role === 'planner') {
          return parsed as Record<string, unknown>;
        }
      }
    }
  }
  return undefined;
}

/**
 * The lawful whole-task Planner response, built only from the actual received
 * business payload. The owner still derives the publication id, sequence,
 * digest, source binding, Journal commit and run state; this text carries only
 * the alignment decision and the whole-task snapshot the Planner is asked for.
 */
function nativePlannerFrames(payload: Record<string, unknown>, taskId: string): readonly Record<string, unknown>[] {
  const task = nativeRecord(payload.task, 'the task');
  if (nativeRecord(task.taskId, 'the task id').value !== taskId) throw new Error('native Planner request task id does not match the retained Task');
  const closure = nativeRecord(payload.closure, 'the closure');
  const summary = nativeRecord(closure.summary, 'the closure summary');
  const section = (value: unknown, label: string) => {
    const part = nativeRecord(value, `the closure ${label}`);
    return { text: nativeText(part.text, `the closure ${label} text`), locators: nativeLocators(part.evidenceRefs) };
  };
  const title = nativeText(task.title, 'the task title');
  const directive = nativeText(task.directive, 'the task directive');
  if (payload.priorPlan !== null) throw new Error('native Planner request did not carry the expected null priorPlan');
  const confirmed = nativeRecord(payload.confirmedSource, 'the confirmed source');
  const goal = section(summary.goal, 'goal');
  const actions = section(summary.actions, 'actions');
  const result = section(summary.result, 'result');
  const expectedNextStep = section(summary.expectedNextStep, 'expectedNextStep');
  const refined = (Array.isArray(payload.refinedResults) ? payload.refinedResults : []).map((entry) => {
    const record = nativeRecord(entry, 'a refined result');
    return {
      role: nativeText(record.role, 'a refined result role'),
      assignmentId: nativeText(record.assignmentId, 'a refined result assignment id'),
      status: nativeText(record.status, 'a refined result status'),
      evidenceLocators: nativeLocators(record.evidenceRefs),
    };
  });
  const text = JSON.stringify({
    decision: 'complete',
    snapshot: {
      title,
      summary: `Whole-task plan for "${title}": the directive is "${directive}". The closed turn records the goal "${goal.text}", the actions "${actions.text}", the result "${result.text}", and the expected next step "${expectedNextStep.text}".`,
      completeness: { scope: 'whole-task', status: 'complete' },
      acceptanceCriteria: [{
        criterionId: 'original-directive-satisfied',
        description: `Satisfy the original directive "${directive}" and preserve the confirmed effect cited by the closed turn.`,
      }],
      nodes: [{
        nodeId: 'whole-task',
        kind: 'task',
        title,
        intent: directive,
        definition: {
          directive,
          goal: goal.text,
          actions: actions.text,
          result: result.text,
          expectedNextStep: expectedNextStep.text,
          confirmedSource: {
            requirementId: nativeText(confirmed.requirementId, 'the confirmed requirement id'),
            inputRevision: confirmed.inputRevision,
            draftId: nativeText(confirmed.draftId, 'the confirmed draft id'),
            draftRevisionVersion: confirmed.draftRevisionVersion,
            draftRevisionHash: nativeText(confirmed.draftRevisionHash, 'the confirmed draft revision hash'),
            confirmationRef: nativeText(confirmed.confirmationRef, 'the confirmed confirmation reference'),
            evidenceLocators: nativeLocators(confirmed.evidenceRefs),
          },
          refinedResults: refined,
          evidenceLocators: [...new Set([
            ...goal.locators, ...actions.locators, ...result.locators, ...expectedNextStep.locators,
            ...nativeLocators(confirmed.evidenceRefs), ...refined.flatMap((entry) => entry.evidenceLocators),
          ])],
        },
      }],
      phases: [],
      relations: [],
    },
    reasonText: 'first whole-task plan aligned to the original directive and the confirmed closed turn',
  });
  return [
    { type: 'response.created', response: { id: 'native-planner' } },
    { type: 'response.output_text.done', item_id: 'native-planner-text', text },
    { type: 'response.completed', response: { id: 'native-planner' } },
  ];
}

/**
 * Controlled local upstream for the native CLI run. It answers the real RCC
 * readiness probes and serves the real Responses standard-end sequence: one
 * physical file write, the bound four-part turn end that cites that write's real
 * evidence locator, then a final drain. The wire list is the minimal physical
 * effect counter; the file write is the minimal physical side effect.
 */
async function nativeResponsesUpstream(input: {
  readonly model: string;
  readonly taskId: string;
}): Promise<{ readonly wires: NativeUpstreamWire[]; readonly baseUrl: string; close(): Promise<void> }> {
  const wires: NativeUpstreamWire[] = [];
  const frame = (events: readonly unknown[]) => events.map((event) => `data: ${JSON.stringify(event)}\n\n`).join('');
  const toolCall = (roundId: string, name: string, args: unknown) => [
    { type: 'response.created', response: { id: roundId } },
    { type: 'response.output_item.added', output_index: 0,
      item: { type: 'function_call', call_id: `call-${roundId}`, name, arguments: '' } },
    { type: 'response.output_item.done', output_index: 0,
      item: { type: 'function_call', call_id: `call-${roundId}`, name, arguments: JSON.stringify(args) } },
    { type: 'response.completed', response: { id: roundId } },
  ];
  const server = createServer((request, response) => {
    void (async () => {
      const chunks: Uint8Array[] = [];
      for await (const chunk of request) chunks.push(chunk);
      const path = request.url ?? '';
      const body = Buffer.concat(chunks).toString('utf8');
      wires.push({ method: request.method ?? '', path, body });
      if (path === '/health' || path === '/v1/models') {
        response.writeHead(200, { 'content-type': 'application/json' });
        response.end(JSON.stringify(path === '/health'
          ? { status: 'ok', version: 'native-process' }
          : { data: [{ id: input.model }] }));
        return;
      }
      // The independent Planner is recognized from the actual payload, before
      // the write/end/drain interaction ordinals, so the Planner stage never
      // participates in the write/end/drain request counting.
      const planner = nativePlannerPayload(body);
      if (planner !== undefined) {
        response.writeHead(200, { 'content-type': 'text/event-stream' });
        response.end(frame(nativePlannerFrames(planner, input.taskId)));
        return;
      }
      const posts = wires.filter((wire) => wire.method === 'POST');
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      if (posts.length === 1) {
        response.end(frame(toolCall('native-write', 'file_write',
          { file_path: 'native-process-result.txt', content: 'native process physical effect' })));
        return;
      }
      if (posts.length === 2) {
        const requestBody = JSON.parse(body) as {
          readonly input?: readonly { readonly type?: string; readonly call_id?: string; readonly output?: unknown }[];
        };
        const toolResult = requestBody.input?.find((item) => item.type === 'function_call_output'
          && item.call_id === 'call-native-write');
        if (toolResult === undefined || typeof toolResult.output !== 'string') {
          throw new Error('native wire file-write tool result is missing');
        }
        const footerEntry = toolResult.output.split('\n').find((line) => line.startsWith('- evidenceId='));
        const ref = footerEntry?.match(/^- evidenceId=([^ ]+)/)?.[1];
        if (!ref) throw new Error('native wire file-write evidence footer is missing');
        response.end(frame(toolCall('native-end', 'humanagent_turn_end', { outcome: 'completed', summary: {
          goal: 'Run the native CLI task',
          actions: ['Wrote the native process result'],
          result: { status: 'completed', text: 'Physical file readback is available' },
          nextStep: 'Close this turn',
        }, deliveryRefs: [ref] })));
        return;
      }
      response.end(frame([
        { type: 'response.created', response: { id: 'native-drain' } },
        { type: 'response.output_text.done', item_id: 'native-text', text: 'Native end drained' },
        { type: 'response.completed', response: { id: 'native-drain' } },
      ]));
    })().catch((error: unknown) => {
      response.writeHead(500, { 'content-type': 'text/plain' });
      response.end(String(error));
    });
  });
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  const address = server.address();
  if (address === null || typeof address === 'string') throw new Error('missing native upstream socket address');
  return {
    wires,
    baseUrl: `http://127.0.0.1:${address.port}`,
    close: async () => {
      server.closeIdleConnections?.();
      await new Promise<void>((resolve, reject) => server.close((error) => error ? reject(error) : resolve()));
    },
  };
}

/** Canonical fixture: real workspace, real RCC agent config and a controlled Provider. */
async function nativeProcessFixture(taskId: string) {
  await mkdir(nativeProcessFixtureRoot, { recursive: true });
  const root = await mkdtemp(join(nativeProcessFixtureRoot, 'native-process-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const layout = nativeRuntimeLayout(paths);
  await mkdir(layout.modeRoot, { recursive: true });
  const journal = new JsonlOrganJournal(layout.organJournalPath);
  const upstream = await nativeResponsesUpstream({ model: 'native.process.model', taskId });
  const configPath = join(controlRoot, 'config.toml');
  // The real native consumer selects two configured agents: the default
  // interaction agent and the independent turn Planner's `orchestration` role.
  // Both must reach the same controlled Responses endpoint, model, route and
  // binding. A single unanchored `driverRef = "fake"` replacement only rewrote
  // the first (interaction) block, leaving the Planner on the fake driver, so
  // each selected agent is configured explicitly here.
  const providerLines = [
    'provider.provider = "rcc"',
    'provider.binding = "native-process-binding"',
    'provider.protocol = "responses"',
    'provider.model = "native.process.model"',
    'provider.route = "native-process-route"',
    `provider.baseUrl = "${upstream.baseUrl}"`,
  ];
  const configureAgent = (source: string, agentId: string): string => {
    const marker = `agentId = "${agentId}"`;
    const start = source.indexOf(marker);
    if (start < 0) throw new Error(`native fixture config has no agent ${agentId}`);
    const driverIndex = source.indexOf('driverRef = "fake"', start);
    if (driverIndex < 0) throw new Error(`native fixture agent ${agentId} has no fake driver`);
    return source.slice(0, driverIndex)
      + ['driverRef = "rcc"', ...providerLines].join('\n')
      + source.slice(driverIndex + 'driverRef = "fake"'.length);
  };
  const config = configureAgent(
    configureAgent(await readFile(configPath, 'utf8'), 'interaction-default'),
    'orchestration-default');
  await writeFile(configPath, config, 'utf8');
  const configuration = await loadConfiguration(paths);
  return { root, controlRoot, workspace, paths, layout, journal, upstream, configuration };
}

/**
 * Bounded process fixture for the native CLI run seam. It seeds the real durable
 * state the native caller selects: a retained Task in the existing prepared
 * Journal (via the real coordinator replay contract), the real Task identity and
 * an explicit fixture-owned grant in the same Organ Journal. A real A1 credential
 * issues the paired control-session cookie. The case asserts the real
 * selector-first boundary, that an invalid principal or a foreign-owned grant
 * has zero Provider effects, and that the valid path actually reaches the
 * Provider, the bound standard end and the real disposition. Raw cookies must
 * never appear in stdout/stderr. Released execution or a Provider terminal is not
 * Task completion; the receipt must carry the real Task disposition.
 */
test('native CLI preparation control input', async () => {
  const fixture = await nativeProcessFixture('native-cli-retained-task');
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  const sessionId = 'native-cli-control';
  const legacyTaskId = 'native-cli-control-task';
  const organId = id('organ', 'humanagent-ui');
  const retainedTaskId = id('task', 'native-cli-retained-task');
  const deniedTaskId = id('task', 'native-cli-denied-task');
  const controlFile = join(fixture.root, 'control-session.txt');
  const invalidFile = join(fixture.root, 'control-session-invalid.txt');
  let passed = false;
  const run = (args: readonly string[]) => new Promise<{ code: number | null; stdout: string; stderr: string }>((resolve, reject) => {
    const child = spawn(process.execPath, [cli, ...args], { cwd: process.cwd(), stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk: Uint8Array) => { stdout += String(chunk); });
    child.stderr.on('data', (chunk: Uint8Array) => { stderr += String(chunk); });
    child.once('error', reject);
    child.once('exit', (code) => resolve({ code, stdout, stderr }));
  });
  try {
    // Real fixture-owned A1 credential and paired session. The cookie header is
    // the only control-session-file content; it stays out of business payload.
    const access = await AccessControlService.open({ credentialPath: fixture.paths.webAccessCredentialPath, create: true });
    const challenge = await access.issuePairingChallenge();
    const session = await access.consumePairingCode(challenge.code);
    const cookie = access.sessionCookie(session).split(';')[0]!;
    await writeFile(controlFile, `${cookie}\n`, 'utf8');
    const cookieName = cookie.slice(0, cookie.indexOf('='));
    await writeFile(invalidFile, `${cookieName}=not-a-valid-token\n`, 'utf8');
    const caller = await access.verifyProductPrincipal(cookie);
    assert.equal(caller.state, 'valid');
    if (caller.state !== 'valid') throw new Error('fixture caller principal unavailable');
    // A second, independent credential gives a distinct owner for the foreign grant.
  const otherAccess = await AccessControlService.open({ credentialPath: join(fixture.root, 'other-access.json'), create: true });
    const otherChallenge = await otherAccess.issuePairingChallenge();
    const otherSession = await otherAccess.consumePairingCode(otherChallenge.code);
    const other = await otherAccess.verifyProductPrincipal(otherAccess.sessionCookie(otherSession).split(';')[0]!);
    assert.equal(other.state, 'valid');
    if (other.state !== 'valid') throw new Error('fixture other principal unavailable');
    assert.ok(caller.principal.owner !== other.principal.owner);

    // Seed the real recoverable session/manifest the unchanged cold resume branch selects.
    const runtime = await openRuntime({ controlRoot: fixture.controlRoot, workspace: fixture.workspace, plan: 'default', sessionId });
    await new SessionStore(fixture.paths).append(sessionId, { type: 'session.state', state: 'running' }, runtime.lock);
    await runtime.lock.release();
    const seeded = await runAgentOperation({
      ...fixture,
      sessionId,
      plan: 'default',
      prompt: 'seed control session',
      taskId: id('task', legacyTaskId),
      composed: { driver: new FakeAgentDriver({ [`${sessionId}-assignment`]: 'failed' }) },
      prepareAgentProvider: async () => { throw new Error('composed execution must retain its own driver'); },
    });
    assert.equal(seeded.checkpoint.outcome, 'failed');
    const manifest = await readRunManifest(fixture.paths, sessionId);
    assert.equal(manifest.taskId.value, legacyTaskId);

    // Retained Task replay entity plus the real identity/grant owners, all in the
    // same journals the native caller reads. The production side mints nothing.
    const preparedJournal = new UiRuntimeJournal(fixture.layout.preparedJournalPath);
    const seedCoordinator = new RuntimeTaskCoordinator({
      organId, taskIdPrefix: 'native-process',
      journal: preparedJournal,
      checkpointStoreFor: () => new FileCheckpointStore(join(fixture.layout.modeRoot, 'seed-checkpoint.jsonl')),
      attentionPort: {
        async publish(value) { return { attentionId: value.attentionId, delivered: true }; },
        async resolve(value) { return { attentionId: value.attentionId, delivered: true }; },
      },
      async createDriver() { throw new Error('seed coordinator never releases execution'); },
    });
    const retained = seedCoordinator.createTask({ taskId: retainedTaskId, title: 'retained native task', directive: 'run the retained native task' });
    const denied = seedCoordinator.createTask({ taskId: deniedTaskId, title: 'denied native task', directive: 'run the denied native task' });
    const taskIdentity = new TaskIdentityConsumer(new JsonlTaskIdentityJournal(fixture.journal));
    const grants = new JsonlTaskGrantJournal(fixture.journal);
    for (const [entity, owner] of [[denied, other.principal.owner], [retained, caller.principal.owner]] as const) {
      await taskIdentity.establish({ scope: { organId, taskId: entity.taskId }, source: {
        requirementId: `requirement:${entity.taskId.value}`, inputRevision: 1,
        draftId: `draft:${entity.taskId.value}`, draftRevisionVersion: 1,
        draftRevisionHash: `draft-hash:${entity.taskId.value}`, confirmationRef: `confirmation:${entity.taskId.value}`,
      } });
      await grants.grant({ requestId: `grant:${entity.taskId.value}`, taskId: entity.taskId, owner,
        capability: { actionId: 'task.execute', capabilities: ['provider.execution'], scope: { organId, taskId: entity.taskId } },
        expectedRevision: 0 });
    }
    const taskCount = () => preparedJournal.replay().filter((record) => record.kind === 'task.created').length;
    const grantCount = async () => (await fixture.journal.verify()).records.filter((record) => record.payload?.['kind'] === 'task-grant').length;
    const postWires = () => fixture.upstream.wires.filter((wire) => wire.method === 'POST');
    const nativeRunArgs = (task: string) => ['run', '--workspace', fixture.workspace, '--control-root', fixture.controlRoot, '--plan', 'default', '--session', 'native-cli-native-run', '--task', task, '--prompt', 'native control probe'];

    // 1. An invalid control session fails at the real A1 verifier before any effect.
    const tasksBefore = taskCount();
    const grantsBefore = await grantCount();
    const invalidRun = await run([...nativeRunArgs(retainedTaskId.value), '--control-session-file', invalidFile]);
    assert.ok(invalidRun.code !== 0, 'invalid session must fail before dispatch');
    assert.ok(!/rcc-config-missing/.test(invalidRun.stderr));
    assert.match(invalidRun.stderr, /auth\.session\.invalid/);
    assert.equal(taskCount(), tasksBefore, 'rejected control input creates no replacement Task');
    assert.equal(await grantCount(), grantsBefore, 'rejected control input creates no grant');
    assert.equal(postWires().length, 0);

    // 2. A verified principal with an unknown selector fails selector-first, not
    //    on the legacy rcc-config-missing boundary, and mints no Task/grant.
    const unknownRun = await run([...nativeRunArgs('native-cli-unknown-task'), '--control-session-file', controlFile]);
    assert.ok(unknownRun.code !== 0, 'unknown selector must fail before dispatch');
    assert.ok(!/rcc-config-missing/.test(unknownRun.stderr), 'the native entry is selector-first, not the legacy error');
    assert.equal(taskCount(), tasksBefore, 'unknown selector creates no replacement Task');
    assert.equal(await grantCount(), grantsBefore, 'unknown selector creates no grant');
    assert.equal(postWires().length, 0);

    // 3. A grant owned by another principal cannot authorize the caller.
    const deniedRun = await run([...nativeRunArgs(deniedTaskId.value), '--control-session-file', controlFile]);
    assert.ok(deniedRun.code !== 0, 'a foreign-owned grant must not authorize the caller');
    assert.equal(postWires().length, 0, 'a denied admission has zero Provider effects');

    // 4. The real retained Task with the caller-owned grant reaches the real
    //    Provider, the bound standard end, the real disposition and cleanup.
    const validRun = await run([...nativeRunArgs(retainedTaskId.value), '--control-session-file', controlFile]);
    assert.equal(validRun.code, 0, `valid native run must succeed: ${validRun.stderr}`);
    const posts = postWires();
    assert.ok(posts.length >= 3, 'the native run sends the real write, bound end and drain requests');
    assert.ok(posts[0]!.body.includes('native control probe'), 'the native request retains the immutable prepared input');
    const receiptStart = validRun.stdout.indexOf('{');
    const receiptEnd = validRun.stdout.lastIndexOf('}');
    assert.ok(receiptStart >= 0 && receiptEnd > receiptStart, `the native run prints its receipt: ${validRun.stdout}`);
    const receipt = JSON.parse(validRun.stdout.slice(receiptStart, receiptEnd + 1)) as {
      readonly command?: string; readonly taskId?: string; readonly operationId?: string; readonly state?: string;
      readonly error?: unknown; readonly checkpoint?: { readonly checkpointId?: string; readonly outcome?: string };
      readonly terminal?: { readonly kind?: string; readonly phase?: string; readonly status?: string };
    };
    assert.equal(receipt.command, 'run');
    assert.equal(receipt.taskId, retainedTaskId.value);
    // The receipt must report the real Task disposition, not a Provider terminal
    // or a released execution: the same operation reached final success and
    // carries no failure error.
    assert.equal(receipt.state, 'succeeded', 'the receipt must carry the succeeded Task disposition');
    assert.equal(receipt.error, undefined, 'a succeeded receipt carries no failure error');
    assert.equal(receipt.terminal?.kind, 'execution.terminal');
    assert.equal(receipt.terminal?.phase, 'final');
    const operationId = receipt.operationId;
    assert.ok(typeof operationId === 'string' && operationId.length > 0, 'the receipt carries the real operation id');

    // The terminal event belongs to the receipt's exact operation and is the
    // final success, not any operation's terminal.
    const terminalEvent = preparedJournal.replay().find((record) => record.kind === 'operation.event'
      && record.event.kind === 'execution.terminal' && record.operationId.value === operationId
      && record.event.terminalPhase === 'final');
    assert.ok(terminalEvent, 'the receipt operation must publish its final terminal event');
    if (terminalEvent === undefined || terminalEvent.kind !== 'operation.event') throw new Error('no final terminal event');
    assert.equal(terminalEvent.event.state, 'succeeded', 'the same operation must reach final success');
    const preparedRecord = preparedJournal.replay().find((record) => record.kind === 'operation.prepared'
      && record.allocation.operationId.value === operationId);
    const allocation = preparedRecord?.kind === 'operation.prepared' ? preparedRecord.allocation : undefined;
    assert.ok(allocation, 'the operation allocation with its exact cycle scope is retained');
    if (allocation === undefined) throw new Error('no operation allocation');
    const scope = allocation.scope;

    // Input and wire: the prepared prompt still enters execution, the write
    // result carries its real footer, the end cites exactly that footer, and the
    // drain replays the accepted end tool result.
    const writeResult = posts[1]!.body;
    const footerRef = writeResult.match(/- evidenceId=([^ \\"]+)/)?.[1];
    assert.ok(footerRef, 'the write result carries a real evidence footer');
    assert.ok(posts[2]!.body.includes('humanagent_turn_end'), 'the bound end is requested after the write');
    assert.ok(posts[2]!.body.includes(footerRef!), 'the standard end cites the exact write footer ref');
    assert.ok(posts[2]!.body.includes('call-native-end'), 'the drain request carries the accepted end tool result');

    // Real standard end -> physically committed checkpoint -> five native save
    // phases bound to that same checkpoint, all read from the durable owners.
    const checkpointId = receipt.checkpoint?.checkpointId;
    assert.ok(checkpointId, 'the receipt returns the real checkpoint');
    const checkpoints = createJsonlCheckpointJournal({ filePath: fixture.layout.organJournalPath });
    const committed = scope.cycleId ? await checkpoints.readCommitted(scope, { scope: 'checkpoint', value: checkpointId! }) : null;
    assert.ok(committed, 'the receipt checkpoint must be exactly committed under the same operation scope');
    const readback = await readCommittedCheckpoint({ filePath: fixture.layout.organJournalPath, scope,
      checkpointId: { scope: 'checkpoint', value: checkpointId! } });
    assert.equal(readback.checkpoint.id.value, checkpointId);
    assert.equal(readback.checkpoint.outcome, 'succeeded', 'the clean live standard-turn closing checkpoint commits succeeded');
    const native = await checkpoints.readNativeCheckpoint({ checkpoint: readback.checkpoint });
    assert.ok(native, 'the same checkpoint has its native save relationship');
    const save = [...(await fixture.journal.verify()).records].reverse().map((record) =>
      record.payload?.['progress'] as { readonly progress?: {
        readonly key: { readonly checkpoint: { readonly id: { readonly value: string } } };
        readonly phases: readonly { readonly phase?: string; readonly state?: string }[] } } | undefined)
      .find((entry) => entry?.progress !== undefined)?.progress;
    assert.ok(save, 'the native save progress record is committed');
    assert.equal(save!.key.checkpoint.id.value, checkpointId, 'the native save binds the same checkpoint identity');
    assert.deepEqual([...save!.phases.filter((phase) => phase.state === 'committed').map((phase) => phase.phase)].sort(),
      ['checkpoint', 'closure', 'context-view', 'history-publication', 'recovery-assets'],
      'every one of the five native save phases must commit for this checkpoint');

    // The same post-close independent Planner returned and published, and the
    // duty's exact plan revision is the one current state carries.
    const plannerReturned = [...(await fixture.journal.verify()).records]
      .map((record) => record.payload?.['record'] as { readonly stage?: string; readonly duty?: { readonly dutyKey?: string } } | undefined)
      .find((record) => record?.stage === 'returned' && record.duty?.dutyKey !== undefined);
    assert.ok(plannerReturned, 'the independent Planner must commit a returned stage');
    const planner = await createJsonlClosedTurnPlannerCallJournal({ journal: fixture.journal })
      .read(scope, plannerReturned!.duty!.dutyKey!);
    assert.equal(planner?.record.stage, 'returned', 'the same duty must be read back as returned by the owner');
    if (planner === null || planner === undefined || planner.record.stage !== 'returned') throw new Error('planner not returned');
    assert.equal(planner.record.decision, 'complete');
    assert.ok(planner.record.publication.revisionId.length > 0, 'the Planner response produced the real publication');

    // The old furthest-stage read returns only the returned record and provably
    // cannot deliver the prepared incarnation. The new duty read must keep the
    // prepared identity together with every real stage commit receipt.
    assert.equal('incarnation' in planner.record, false,
      'the furthest-stage read cannot deliver the prepared incarnation');
    const plannerDuties = await createJsonlClosedTurnPlannerCallJournal({ journal: fixture.journal })
      .readTaskDuties(scope);
    const plannerDuty = plannerDuties.find((entry) => entry.dutyKey === plannerReturned!.duty!.dutyKey!);
    assert.ok(plannerDuty, 'the duty read must return the committed Planner duty');
    if (plannerDuty === undefined) throw new Error('planner duty not returned');
    assert.equal(plannerDuty.prepared.record.stage, 'prepared');
    assert.equal(plannerDuty.prepared.record.incarnation.taskId.value, retainedTaskId.value,
      'the duty read preserves the prepared incarnation task identity');
    assert.equal(plannerDuty.prepared.record.incarnation.executionEpoch,
      plannerDuty.prepared.record.execution.executionEpoch,
      'the duty read preserves the prepared allocation epoch');
    assert.ok(plannerDuty.invoked, 'the duty read keeps the committed invocation stage');
    assert.ok(plannerDuty.returned, 'the duty read keeps the committed return stage');
    if (plannerDuty.invoked === undefined || plannerDuty.returned === undefined) throw new Error('planner stages incomplete');
    assert.equal(plannerDuty.invoked.record.preparationCommitRef.commitId, plannerDuty.prepared.commitRef.commitId,
      'the invocation binds the exact committed preparation');
    assert.equal(plannerDuty.returned.record.invocationId, plannerDuty.prepared.record.invocationId,
      'the return binds the exact prepared invocation');
    const dutyCommitRefs = [plannerDuty.prepared.commitRef, plannerDuty.invoked.commitRef, plannerDuty.returned.commitRef];
    assert.equal(new Set(dutyCommitRefs.map((ref) => ref.commitId)).size, 3,
      'each stage keeps its own real commit receipt');
    assert.ok(dutyCommitRefs.every((ref) => ref.commitId.length > 0 && ref.journalSeq > 0 && ref.recordDigest.length > 0),
      'each stage receipt is a real journal commit identity');

    // The append path binds only the invocation id, so it admits an invoked
    // record whose preparationCommitRef points at a foreign commit. The reader
    // must reject that broken stage chain instead of returning a duty.
    const foreignJournal = new JsonlOrganJournal(join(fixture.root, 'foreign-preparation.jsonl'));
    const foreignPlanner = createJsonlClosedTurnPlannerCallJournal({ journal: foreignJournal });
    await foreignPlanner.append(plannerDuty.prepared.record);
    await foreignPlanner.append({
      ...plannerDuty.invoked.record,
      preparationCommitRef: { commitId: 'foreign-preparation-commit', journalSeq: 999, recordDigest: 'foreign-record-digest' },
    });
    await assert.rejects(
      () => foreignPlanner.readTaskDuties(scope),
      (error: unknown) => error instanceof JournalIntegrityError
        && error.message === 'closed-turn planner invocation does not match its committed preparation',
    );

    const current = await createJsonlRuntimeTaskCurrentStateJournal({ journal: fixture.journal }).read({ organId, taskId: retainedTaskId });
    assert.equal(current.state, 'known', 'exact current-state readback uses the same Organ Journal owner');
    if (current.state !== 'known') throw new Error('current state is not known');
    assert.equal(current.value.task.state, 'succeeded', 'the final Task owner must mark this Task succeeded');
    assert.ok(current.value.currentPlan, 'the succeeded Task carries the exact published current plan');
    if (current.value.currentPlan) {
      assert.equal(current.value.currentPlan.revisionId, planner.record.publication.revisionId,
        'the current plan must bind the exact Planner publication revision');
    }
    assert.equal(current.value.processing.entryPhase === 'awaiting-planner-alignment', false,
      'the succeeded Task no longer awaits Planner alignment');
    assert.equal(await readFile(join(fixture.workspace, 'native-process-result.txt'), 'utf8'), 'native process physical effect');

    // The unchanged cold resume branch keeps its own boundary.
    const resumeArgs = ['resume', '--workspace', fixture.workspace, '--control-root', fixture.controlRoot, '--session', sessionId, '--task', legacyTaskId, '--prompt', 'control resume probe'];
    const invalidResume = await run([...resumeArgs, '--control-session-file', invalidFile]);
    assert.ok(invalidResume.code !== 0, 'invalid resume session must fail before dispatch');
    assert.ok(!/rcc-config-missing/.test(invalidResume.stderr));
    assert.match(invalidResume.stderr, /auth\.session\.invalid/);
    const validResume = await run([...resumeArgs, '--control-session-file', controlFile]);
    assert.ok(validResume.code !== 0, 'valid resume session must reach the real native unbound error');
    assert.match(validResume.stderr, /legacy unbound reentry is read-only/);
    const mismatchResume = await run(['resume', '--workspace', fixture.workspace, '--control-root', fixture.controlRoot, '--session', sessionId, '--task', 'native-cli-other-task', '--prompt', 'control resume probe', '--control-session-file', controlFile]);
    assert.ok(mismatchResume.code !== 0, 'mismatched native selector must not rebind the recovered task');
    assert.match(mismatchResume.stderr, /native-control\.task-mismatch/);
    assert.ok(!/rcc-config-missing/.test(mismatchResume.stderr));

    for (const result of [invalidRun, unknownRun, deniedRun, validRun, invalidResume, validResume, mismatchResume]) {
      for (const output of [result.stdout, result.stderr]) {
        assert.equal(output.includes(cookie), false);
        assert.equal(output.includes('not-a-valid-token'), false);
      }
    }
    console.log('native CLI preparation control input', JSON.stringify({
      invalidRun: invalidRun.code,
      unknownRun: unknownRun.code,
      deniedRun: deniedRun.code,
      validRun: validRun.code,
      validResume: validResume.code,
      mismatchResume: mismatchResume.code,
      providerRequests: posts.length,
      state: receipt.state,
    }));
    passed = true;
  } finally {
    await fixture.upstream.close();
    // A failed native run keeps its canonical fixture child for parent handoff.
    if (passed) await rm(fixture.root, { recursive: true });
    else console.log(`native CLI preparation evidence retained: ${fixture.root}`);
  }
});

interface MemoryUpstreamWire {
  readonly method: string;
  readonly path: string;
  readonly body: string;
}

/**
 * Bounded local upstream for the real memory composition producer. It answers
 * the RCC readiness/model probes and returns one SSE curation stream per POST.
 * The curation echoes the business source refs and prompt from the request so
 * the memory owner can validate the admitted operation without a second network
 * fixture.
 */
async function memoryUpstream(model: string): Promise<{
  readonly wires: MemoryUpstreamWire[];
  readonly baseUrl: string;
  deny(): void;
  allow(): void;
  close(): Promise<void>;
}> {
  const wires: MemoryUpstreamWire[] = [];
  let ready = true;
  const server = createServer((request, response) => {
    void (async () => {
      const chunks: Uint8Array[] = [];
      for await (const chunk of request) chunks.push(chunk);
      const path = request.url ?? '';
      const body = Buffer.concat(chunks).toString('utf8');
      wires.push({ method: request.method ?? '', path, body });
      if (path === '/health' || path === '/v1/models') {
        response.writeHead(200, { 'content-type': 'application/json' });
        response.end(JSON.stringify(path === '/health'
          ? { status: ready ? 'ok' : 'not-ready', version: 'memory-local' }
          : { data: [{ id: model }] }));
        return;
      }
      const sent = JSON.parse(body) as { readonly input?: readonly { readonly content?: readonly { readonly text?: string }[] | string }[] };
      const content = sent.input?.[0]?.content;
      const business = JSON.parse(typeof content === 'string' ? content : (content?.[0]?.text ?? '{}')) as {
        readonly sourceRefs?: readonly string[];
        readonly prompt?: unknown;
      };
      const curation = {
        auditPrompt: business.prompt,
        sourceRefs: business.sourceRefs,
        outcome: 'candidate',
        candidateId: 'rcc-memory-candidate',
        matchedMemoryIds: [],
        conflictRefs: [],
        explanation: 'memory local upstream curation',
        nextAction: 'review',
      };
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      response.end([
        { type: 'response.created', response: { id: `response-${model}` } },
        { type: 'response.output_text.done', item_id: 'message-final', text: JSON.stringify(curation) },
        { type: 'response.completed', response: { id: `response-${model}` } },
      ].map((frame) => `data: ${JSON.stringify(frame)}\n\n`).join(''));
    })().catch((error: unknown) => {
      response.writeHead(500);
      response.end(String(error));
    });
  });
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  const address = server.address();
  if (address === null || typeof address === 'string') throw new Error('missing memory upstream socket address');
  return {
    wires,
    baseUrl: `http://127.0.0.1:${address.port}`,
    deny: () => { ready = false; },
    allow: () => { ready = true; },
    close: async () => {
      server.closeIdleConnections?.();
      await new Promise<void>((resolve, reject) => server.close((error) => error ? reject(error) : resolve()));
      assert.equal(server.address(), null);
    },
  };
}

interface ServeAuth {
  cookie: string;
  readonly origin: string;
  request(input: string | URL, init?: RequestInit): Promise<Response>;
  requestJson(input: string | URL, init?: RequestInit): Promise<unknown>;
}

function mutationHeaders(auth: ServeAuth, existing?: HeadersInit): Headers {
  const headers = new Headers(existing ?? {});
  if (auth.cookie) headers.set('cookie', auth.cookie);
  for (const [name, value] of Object.entries({ origin: auth.origin })) {
    if (value) headers.set(name, value);
  }
  return headers;
}

async function requestJson(input: string | URL, init: RequestInit = {}, auth: ServeAuth): Promise<unknown> {
  const response = await auth.request(input, init);
  const text = await response.text();
  try {
    return JSON.parse(text) as unknown;
  } catch {
    return text.slice(0, 1_000);
  }
}

async function authenticateServe(
  controlRoot: string,
  workspace: string,
  baseUrl: string,
  suppliedCode?: string,
): Promise<ServeAuth> {
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  let stdout = '';
  let stderr = '';
  let code = suppliedCode;
  if (code === undefined) {
    const exitCode = await new Promise<number | null>((resolve, reject) => {
      const pair = spawn(process.execPath, [
        cli,
        'pair',
        '--workspace',
        workspace,
        '--control-root',
        controlRoot,
      ], { cwd: process.cwd(), stdio: ['ignore', 'pipe', 'pipe'] });
      pair.stdout.on('data', (chunk: Uint8Array) => { stdout += String(chunk); });
      pair.stderr.on('data', (chunk: Uint8Array) => { stderr += String(chunk); });
      pair.once('error', reject);
      pair.once('exit', (pairExitCode) => resolve(pairExitCode));
    });
    if (exitCode !== 0) throw new Error(`humanagent pair exited ${String(exitCode)}; stderr=${stderr.slice(-800)}`);
    let receipt: { readonly code?: unknown; readonly expiresAt?: unknown } | undefined;
    try {
      receipt = JSON.parse(stdout.trim()) as { readonly code?: unknown; readonly expiresAt?: unknown };
    } catch {
      throw new Error(`humanagent pair did not return JSON: ${stdout.slice(-400)}`);
    }
    if (typeof receipt?.code !== 'string' || receipt.code.length === 0) {
      throw new Error('humanagent pair returned no pairing code');
    }
    code = receipt.code;
  }

  const url = new URL(baseUrl);
  const auth: ServeAuth = {
    cookie: '',
    origin: url.origin,
    request(input, init = {}) {
      const target = new URL(typeof input === 'string' ? input : input.href, baseUrl);
      const headers = mutationHeaders(auth, init.headers);
      if (String(init.method ?? 'GET').toUpperCase() !== 'GET') {
        headers.set('origin', auth.origin);
      }
      return fetch(target, { ...init, headers });
    },
    async requestJson(input, init = {}) {
      return requestJson(input, init, auth);
    },
  };

  const response = await fetch(`${auth.origin}/api/auth/pair`, {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      origin: auth.origin,
    },
    body: JSON.stringify({ code }),
  });
  const text = await response.text();
  if (!response.ok) {
    throw new Error(`serve pairing failed ${response.status}: ${text.slice(0, 600)}`);
  }
  const setCookie = response.headers.get('set-cookie');
  if (!setCookie) throw new Error('serve pairing did not set a session cookie');
  auth.cookie = setCookie.split(';')[0];
  return auth;
}

async function grantTaskExecution(
  auth: ServeAuth,
  baseUrl: string,
  taskId: string,
  requestId: string,
): Promise<void> {
  const grantPath = `${baseUrl}/api/tasks/${encodeURIComponent(taskId)}/control/grant`;
  const read = await auth.request(grantPath);
  assert.equal(read.status, 200);
  const readback = await read.json() as {
    readonly readback: { readonly grant?: { readonly revision?: number } };
  };
  const granted = await auth.request(grantPath, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      requestId,
      expectedRevision: readback.readback.grant?.revision ?? 0,
      capability: { actionId: 'task.execute', capabilities: ['provider.execution'] },
    }),
  });
  assert.equal(granted.status, 200);
  const receipt = await granted.json() as {
    readonly readback: { readonly grant?: { readonly state?: string } };
  };
  assert.equal(receipt.readback.grant?.state, 'granted');
}

async function createMemoryStatusFixture(
  prefix: string,
  evidence: ReadonlyMap<string, string>,
) {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace(prefix);
  await writeFile(join(workspace, 'AGENTS.md'), '# Memory status fixture\n', 'utf8');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const configuration = await loadConfiguration(paths);
  const auditPromptRoot = join(paths.controlRoot, 'memory-audit');
  await mkdir(auditPromptRoot, { recursive: true });
  await writeFile(join(auditPromptRoot, 'project-memory-audit.md'), '# Memory audit\n', 'utf8');
  const taskId = id('task', 'memory-status-task');
  const binding = {
    bindingRef: 'memory-binding:status',
    projectKey: paths.projectKey,
    executionEpoch: 1,
    scope: {
      namespace: 'project' as const,
      projectKey: paths.projectKey,
      organId: id('organ', 'agent-memory-status'),
      taskId,
    },
    taskId,
    mainAgentId: 'memory-status-main',
    actor: {
      actorId: 'memory-agent',
      roleId: 'memory' as const,
      permissions: ['memory.read', 'memory.propose'] as const,
      projectKey: paths.projectKey,
    },
  };
  const compose = () => composeMemoryRuntime({
    paths,
    configuration,
    workspaceCwd: paths.workspaceCwd,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    auditPromptRoot,
    auditPromptRef: 'project-memory-audit',
    autoUpdate: false,
    evidenceSource: {
      read: async ({ evidence: requested }) => {
        const text = evidence.get(requested.locator);
        if (text === undefined) throw new Error(`missing evidence: ${requested.locator}`);
        return { sourceRef: requested.locator, sourceDigest: requested.digest!, text };
      },
    },
    binding,
  });
  const event = (messageId: string, sourceRef: string, text: string, occurredAt: string) => createMemoryAnalysisRequestedEvent({
    messageId,
    streamId: `memory-boundaries:${taskId.value}`,
    scope: binding.scope,
    occurredAt,
    summary: `analyze ${messageId}`,
    evidenceRefs: [{
      evidenceId: id('evidence', messageId),
      kind: 'operation',
      source: 'test',
      locator: sourceRef,
      digest: `sha256:${createHash('sha256').update(text).digest('hex')}`,
      scope: binding.scope,
    }],
    executionEpoch: 1,
    trigger: 'completion',
    candidateCategory: 'project-fact',
  });
  return { root, paths, binding, compose, event };
}

async function writeProjectPatchArtifact(
  artifactsRoot: string,
  patchRef: string,
  target: 'project-agents' | 'project-local-skill',
  replacementContent: string,
  kind: 'project-fact' | 'project-experience' | 'local-skill-update' = target === 'project-local-skill' ? 'local-skill-update' : 'project-fact',
): Promise<string> {
  const bytes = JSON.stringify({
    schemaVersion: 1,
    kind,
    target,
    payload: { type: 'replacement', content: replacementContent },
    evidenceRefs: ['journal://project-a/evidence'],
  });
  await writeFile(join(artifactsRoot, patchRef), bytes, 'utf8');
  return `sha256:${createHash('sha256').update(bytes).digest('hex')}`;
}

function memoryEntryContent(current: string, kind: 'project-fact' | 'project-experience' | 'local-skill-update'): string {
  const entry = `\n\n## Memory Agent ${kind}\n\n- Evidence: journal://project-a/evidence\n`;
  return current.endsWith('\n') ? `${current}${entry.slice(1)}` : `${current}${entry}`;
}

function explicitArgumentsDigest(args: Readonly<Record<string, unknown>>): string {
  return JSON.stringify(args);
}

async function writeMemoryEntryPatchArtifact(
  artifactsRoot: string,
  patchRef: string,
  target: 'project-agents' | 'project-local-skill',
  kind: 'project-fact' | 'project-experience' | 'local-skill-update' = target === 'project-local-skill' ? 'local-skill-update' : 'project-fact',
): Promise<string> {
  const bytes = JSON.stringify({ schemaVersion: 1, kind, target, payload: { type: 'memory-entry' }, evidenceRefs: ['journal://project-a/evidence'] });
  await writeFile(join(artifactsRoot, patchRef), bytes, 'utf8');
  return `sha256:${createHash('sha256').update(bytes).digest('hex')}`;
}

test('runtime memory resolves declared local Skill and keeps undeclared source explicit', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-project-source-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await writeFile(join(workspace, 'AGENTS.md'), '# Project\n', 'utf8');
  const initialConfiguration = await loadConfiguration(paths);
  const unavailable = await composeRuntimeMemory({ paths, configuration: initialConfiguration });
  await assert.rejects(
    () => unavailable.sources.readProject({ projectKey: paths.projectKey, target: 'project-local-skill' }),
    (error: unknown) => (error as { code?: string; nextAction?: string }).code === 'memory-source-unavailable'
      && (error as { nextAction?: string }).nextAction === 'project.json#sources.localSkill',
  );
  const workspaceName = workspace.split('/').at(-1)!;
  await writeFile(join(workspace, 'SKILL.md'), '# Declared Skill\n', 'utf8');
  await writeFile(paths.projectManifest, JSON.stringify({
    schemaVersion: 1,
    projectKey: paths.projectKey,
    workspaceCwd: paths.workspaceCwd,
    sources: { localSkill: { root, name: workspaceName } },
  }), 'utf8');
  const configuration = await loadConfiguration(paths);
  const composed = await composeRuntimeMemory({ paths, configuration });
  const source = await composed.sources.readProject({ projectKey: paths.projectKey, target: 'project-local-skill' });
  assert.equal(source.content, '# Declared Skill\n');
});

test('runtime memory exposes the registered project interaction binding', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-runtime-memory-binding-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const configuration = await loadConfiguration(paths);
  const composed = await composeRuntimeMemory({ paths, configuration });
  const actor = {
    actorId: 'runtime-memory-actor',
    roleId: 'interaction' as const,
    permissions: ['memory.read', 'memory.propose'] as const,
    projectKey: paths.projectKey,
  };

  const view = await composed.interaction.query({
    actor,
    projectKey: paths.projectKey,
    namespace: 'project',
    query: 'missing',
    limit: 5,
  });
  assert.equal(view.entries.length, 0);

  const receipt = await composed.submissions.submitCandidate({
    submissionId: 'submission:runtime-memory-binding',
    requestId: 'request:runtime-memory-binding',
    operationId: id('operation', 'runtime-memory-binding'),
    bindingRef: composed.bindingRef,
    actor,
    projectKey: paths.projectKey,
    requestedKind: 'semantic',
    candidateCategory: 'project-fact',
    contentRef: 'content:runtime-memory-binding',
    contentDigest: 'sha256:runtime-memory-binding',
    evidenceRefs: ['source:runtime-memory-binding'],
    observation: 'default runtime memory binding submission',
    desiredScope: 'project',
    reason: 'regression coverage for composeRuntimeMemory',
    inputDigest: 'sha256:runtime-memory-binding-input',
  });
  assert.equal(receipt.status, 'accepted');
});

test('memory runtime publishes a committed checkpoint boundary and consumes it idempotently', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-runtime-boundary-');
  await writeFile(join(workspace, 'AGENTS.md'), '# Memory boundary\n', 'utf8');
  const runtime = await openRuntime({
    controlRoot,
    workspace,
    plan: 'default',
    sessionId: 'session-memory-runtime-boundary',
  });
  const { paths, configuration } = runtime;
  const mainAgentId = configuration.effective.project?.defaultAgent ?? configuration.agentRoster[0]!.agentId;
  const auditPromptRoot = join(paths.controlRoot, 'memory-audit');
  await mkdir(auditPromptRoot, { recursive: true });
  await writeFile(join(auditPromptRoot, 'project-memory-audit.md'), '# Memory audit\n', 'utf8');
  const compose = () => composeMemoryRuntime({
      paths,
      configuration,
      workspaceCwd: paths.workspaceCwd,
      sessionsRoot: paths.sessionsRoot,
      runNotesRoot: paths.runNotesRoot,
      auditPromptRoot,
      auditPromptRef: 'project-memory-audit',
      autoUpdate: false,
      binding: {
        bindingRef: 'memory-runtime-boundary',
        projectKey: paths.projectKey,
        executionEpoch: 1,
        scope: {
          namespace: 'project',
          projectKey: paths.projectKey,
          organId: id('organ', `agent-${mainAgentId}`),
          taskId: id('task', 'session-memory-runtime-boundary'),
        },
        taskId: id('task', 'session-memory-runtime-boundary'),
        mainAgentId,
        actor: {
          actorId: 'memory-runtime-boundary',
          roleId: 'memory',
          permissions: ['memory.read', 'memory.propose'],
          projectKey: paths.projectKey,
        },
      },
    });
  const memory = await compose();

  try {
    await new SessionStore(paths).append(
      'session-memory-runtime-boundary',
      { type: 'session.state', state: 'running' },
      runtime.lock,
    );
    const result = await runAgentOperation({
      paths,
      configuration,
      workspace,
      sessionId: 'session-memory-runtime-boundary',
      plan: 'default',
      prompt: 'publish a memory boundary',
      memoryBoundaryPublisher: memory.publisher,
    });
    const first = await memory.consume();
    assert.equal(first.committed.length, 1);
    assert.equal(first.committed[0]?.disposition, 'applied');
    const second = await memory.consume();
    assert.equal(second.committed.length, 0);

    const event = (await memory.journal.readEvents({
      streamId: `memory-boundaries:${result.taskId.value}`,
      afterSequence: 0,
      limit: 10,
    }))[0]!;
    const evidenceDigest = checkpointEvidenceDigest(result.checkpoint);
    const followUp = {
      requestId: 'follow-up-memory-runtime-boundary',
      operationId: id('operation', 'follow-up-memory-runtime-boundary'),
      correlationId: 'correlation-memory-runtime-boundary',
      inReplyTo: `memory-analysis-${createHash('sha256')
        .update(`${event.streamId.length}:${event.streamId}${event.messageId.length}:${event.messageId}`)
        .digest('hex')}`,
      bindingRef: 'memory-runtime-boundary',
      actor: {
        actorId: 'memory-runtime-boundary',
        roleId: 'memory' as const,
        permissions: ['memory.read', 'memory.propose'] as const,
        projectKey: paths.projectKey,
      },
      projectKey: paths.projectKey,
      namespace: 'project' as const,
      taskId: result.taskId,
      evidenceRefs: ['humanagent://checkpoint/' + result.checkpoint.id.value],
      evidenceDigests: [evidenceDigest],
      sourceRefs: ['humanagent://checkpoint/' + result.checkpoint.id.value],
      inputDigest: evidenceDigest,
    };
    assert.equal((await memory.composition.agent.followUp(followUp)).status, 'ready');
    const restarted = await compose();
    assert.equal((await restarted.composition.agent.followUp(followUp)).status, 'ready');
    assert.equal((await restarted.consume()).committed.length, 0);
    assert.equal((await restarted.journal.readCursor({
      streamId: `memory-boundaries:${result.taskId.value}`,
      consumerKey: 'memory-runtime-boundary',
    }))?.lastHandledSequence, 1);
    await settleSessionOutcome(runtime, result.checkpoint.outcome, result.checkpoint.id.value);
  } finally {
    try {
      await runtime.lock.release();
    } catch {
      // The successful settlement path already releases the session lock.
    }
    await rm(root, { recursive: true, force: true });
  }
});

test('checkpoint evidence reads a committed checkpoint through a containing task scope', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-checkpoint-evidence-scope-');
  try {
    const paths = await resolveRuntimePaths({ controlRoot, workspace });
    await ensureControlLayout(paths);
    const taskId = id('task', 'checkpoint-evidence-scope');
    const cycleId = id('cycle', 'checkpoint-evidence-scope-cycle-1');
    const operationId = id('operation', 'checkpoint-evidence-scope-operation-1');
    const checkpointScope = {
      organId: id('organ', 'checkpoint-evidence-scope-organ'),
      taskId,
      cycleId,
      operationId,
    };
    const recoveryStateRef: EvidenceRef = {
      evidenceId: id('evidence', 'checkpoint-evidence-scope-recovery'),
      kind: 'operation',
      source: 'test',
      locator: 'humanagent://checkpoint-evidence-scope/recovery',
      scope: checkpointScope,
    };
    const checkpoint = {
      id: id('checkpoint', 'checkpoint-evidence-scope-1'),
      scope: checkpointScope,
      cycleId,
      seq: 1,
      previousCheckpointId: null,
      directiveRevision: 1,
      executionEpoch: 1,
      outcome: 'succeeded' as const,
      summary: 'checkpoint evidence scope regression',
      recoveryStateRef,
      evidenceRefs: [recoveryStateRef],
      next: { kind: 'continue' as const, ref: 'checkpoint-evidence-scope/next' },
    };
    const journal = new JsonlOrganJournal(join(paths.journalRoot, 'checkpoints.jsonl'));
    await journal.append({
      commitId: checkpointCommitId(checkpoint),
      kind: 'checkpoint',
      scope: checkpointScope,
      checkpoint,
    });
    const evidence: EvidenceRef = {
      ...recoveryStateRef,
      evidenceId: id('evidence', 'checkpoint-evidence-scope-locator'),
      locator: 'humanagent://checkpoint/' + checkpoint.id.value,
      digest: checkpointEvidenceDigest(checkpoint),
    };
    const taskScope = { organId: checkpointScope.organId, taskId };
    const read = await readCheckpointEvidence({
      filePath: join(paths.journalRoot, 'checkpoints.jsonl'),
      scope: taskScope,
      evidence,
    });
    assert.equal(read.sourceRef, evidence.locator);
    assert.equal(read.sourceDigest, evidence.digest);

    await assert.rejects(
      () => readCheckpointEvidence({
        filePath: join(paths.journalRoot, 'checkpoints.jsonl'),
        scope: { ...taskScope, cycleId: id('cycle', 'other-cycle') },
        evidence,
      }),
      (error: unknown) => (error as { code?: string }).code === 'checkpoint-evidence-missing',
    );
    await assert.rejects(
      () => readCheckpointEvidence({
        filePath: join(paths.journalRoot, 'checkpoints.jsonl'),
        scope: { organId: checkpointScope.organId, taskId: id('task', 'other-task') },
        evidence,
      }),
      (error: unknown) => (error as { code?: string }).code === 'checkpoint-evidence-missing',
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('committed checkpoint memory boundary emits a typed patch only for auto update', async () => {
  const runCase = async (autoUpdate: boolean) => {
    const { root, controlRoot, workspace } = await createConfiguredWorkspace(`humanagent-app-memory-boundary-auto-${autoUpdate ? 'on' : 'off'}-`);
    await writeFile(join(workspace, 'AGENTS.md'), '# Project\n', 'utf8');
    const paths = await resolveRuntimePaths({ controlRoot, workspace });
    const auditPromptRoot = join(paths.controlRoot, 'memory-audit');
    await mkdir(auditPromptRoot, { recursive: true });
    await writeFile(join(auditPromptRoot, 'project-memory-audit.md'), '# Memory audit\n', 'utf8');
    const runtime = await openRuntime({ controlRoot, workspace, plan: 'default', sessionId: `memory-boundary-auto-${autoUpdate ? 'on' : 'off'}` });
    const { configuration } = runtime;
    const mainAgentId = configuration.effective.project?.defaultAgent ?? configuration.agentRoster[0]!.agentId;
    const sessionId = `memory-boundary-auto-${autoUpdate ? 'on' : 'off'}`;
    const taskId = id('task', sessionId);
    const memory = await composeMemoryRuntime({
      paths,
      configuration,
      workspaceCwd: paths.workspaceCwd,
      sessionsRoot: paths.sessionsRoot,
      runNotesRoot: paths.runNotesRoot,
      auditPromptRoot,
      auditPromptRef: 'project-memory-audit',
      autoUpdate,
      binding: {
        bindingRef: `memory-boundary-auto-${autoUpdate ? 'on' : 'off'}`,
        projectKey: paths.projectKey,
        executionEpoch: 1,
        scope: {
          namespace: 'project',
          projectKey: paths.projectKey,
          organId: id('organ', `agent-${mainAgentId}`),
          taskId,
        },
        taskId,
        mainAgentId,
        actor: {
          actorId: 'memory-agent',
          roleId: 'memory',
          permissions: ['memory.read', 'memory.propose'],
          projectKey: paths.projectKey,
        },
      },
    });
    try {
      await new SessionStore(paths).append(sessionId, { type: 'session.state', state: 'running' }, runtime.lock);
      const result = await runAgentOperation({
        paths,
        configuration,
        workspace,
        sessionId,
        plan: 'default',
        prompt: 'record a project memory boundary',
      });
      const committed = await readCommittedCheckpoint({
        filePath: join(paths.journalRoot, 'checkpoints.jsonl'),
        scope: result.checkpoint.scope,
        checkpointId: result.checkpoint.id,
      });
      await memory.boundaryPublisher.publish({
        checkpoint: committed.checkpoint,
        recordDigest: committed.recordDigest,
        trigger: 'completion',
      });
      const consumed = await memory.consume();
      assert.equal(consumed.committed.length, 1);
      assert.equal(consumed.committed[0]?.disposition, 'applied');
      const boundaryEvents = await memory.journal.readEvents({
        streamId: `memory-boundaries:${result.taskId.value}`,
        afterSequence: 0,
        limit: 10,
      });
      const patch = (boundaryEvents[0]?.payload as { readonly projectPatch?: { readonly patchRef: string; readonly patchDigest: string } } | undefined)?.projectPatch;
      assert.equal(patch !== undefined, autoUpdate);
      const source = await readFile(join(workspace, 'AGENTS.md'), 'utf8');
      const artifacts = await readdir(paths.artifactsRoot);
      assert.equal(source, '# Project\n');
      assert.equal(artifacts.some((name) => name.startsWith('memory-project-patch-')), autoUpdate);
      await settleSessionOutcome(runtime, result.checkpoint.outcome, result.checkpoint.id.value);
      return { source, artifacts };
    } finally {
      try {
        await runtime.lock.release();
      } catch {
        // The successful settlement path already releases the session lock.
      }
      await rm(root, { recursive: true, force: true });
    }
  };

  const proposalOnly = await runCase(false);
  assert.equal(proposalOnly.source, '# Project\n');
  assert.equal(proposalOnly.artifacts.some((name) => name.startsWith('memory-project-patch-')), false);
  const applied = await runCase(true);
  assert.equal(applied.source, '# Project\n');
  assert.equal(applied.artifacts.filter((name) => name.startsWith('memory-project-patch-')).length, 1);
});

async function waitFor(assertion: () => void | Promise<void>, timeoutMs = 3_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  let last: unknown;
  while (Date.now() < deadline) {
    try {
      await assertion();
      return;
    } catch (error) {
      last = error;
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
  }
  if (last instanceof Error) throw last;
  await assertion();
}

async function composeMemoryFixture(input: {
  readonly paths: Awaited<ReturnType<typeof resolveRuntimePaths>>;
  readonly workspace: string;
  readonly projectKey?: string;
  readonly bindingProjectKey?: string;
  readonly evidenceSource?: {
    read(input: {
      readonly projectKey: string;
      readonly scope: { readonly kind: 'task' | 'organ' | 'approved-global'; readonly organId: ReturnType<typeof id<'organ'>>; readonly taskId?: ReturnType<typeof id<'task'>> };
      readonly evidence: EvidenceRef;
    }): Promise<{ readonly sourceRef: string; readonly sourceDigest: string; readonly text: string }>;
  };
  readonly assignmentId?: string;
  readonly agentRuntimeId?: string;
  readonly roleId?: string;
  readonly interactionScopeId?: string;
}) {
  const organId = id('organ', 'memory-composition-organ');
  const taskId = id('task', 'memory-composition-task');
  const scope = { organId: organId, taskId };
  const memoryScope = {
    namespace: 'project' as const,
    projectKey: input.bindingProjectKey ?? input.paths.projectKey,
    organId,
    taskId,
  };
  const actor = {
    actorId: 'memory-composition-actor',
    roleId: 'memory' as const,
    permissions: ['memory.read', 'memory.propose'] as const,
    projectKey: input.paths.projectKey,
  };
  const binding = {
    bindingRef: 'memory-binding:composition',
    projectKey: input.bindingProjectKey ?? input.paths.projectKey,
    executionEpoch: 1,
    scope: memoryScope,
    taskId,
    ...(input.interactionScopeId === undefined ? {} : { interactionScopeId: input.interactionScopeId }),
    mainAgentId: 'main-agent-a',
    actor,
  };
  const auditPromptRoot = join(input.paths.controlRoot, 'memory-audit');
  await mkdir(auditPromptRoot, { recursive: true });
  await writeFile(join(auditPromptRoot, 'audit.md'), '# Memory audit\n', 'utf8');
  const composed = await composeMemory({
    paths: input.paths,
    projectKey: input.projectKey ?? input.paths.projectKey,
    workspaceCwd: input.workspace,
    sessionsRoot: input.paths.sessionsRoot,
    runNotesRoot: input.paths.runNotesRoot,
    localSkillRoot: input.workspace,
    localSkillName: 'project-memory',
    auditPromptRoot,
    auditPromptRef: 'audit',
    autoUpdate: false,
    binding,
    ...(input.assignmentId === undefined ? {} : { assignmentId: input.assignmentId }),
    ...(input.agentRuntimeId === undefined ? {} : { agentRuntimeId: input.agentRuntimeId }),
    ...(input.roleId === undefined ? {} : { roleId: input.roleId }),
    ...(input.evidenceSource === undefined ? {} : { evidenceSource: input.evidenceSource }),
  });
  return { composed, binding, scope, taskId, organId };
}

class CrashSubmitDriver extends FakeAgentDriver {
  async submit(): Promise<never> {
    throw new Error('DSH runtime exited before settle');
  }
}

class CrashStartDriver extends FakeAgentDriver {
  async start(): Promise<never> {
    throw new Error('DSH runtime failed during start');
  }
}

class PlainAgentEventDriver extends FakeAgentDriver {
  private taskId?: AgentEvent['taskId'];

  override async start(input: AgentStartRequest) {
    this.taskId = input.taskId;
    return await super.start(input);
  }

  override async *observe(input: { readonly runtimeId: string }): AsyncIterable<AgentEvent> {
    const taskId = this.taskId!;
    const scope = { organId: id('organ', 'agent-execution-fake'), taskId };
    yield { taskId, executionEpoch: 1, kind: 'model', summary: 'DSH model event', evidenceRefs: [] };
    yield {
      taskId,
      executionEpoch: 1,
      kind: 'output',
      summary: 'DSH output event',
      evidenceRefs: [{
        evidenceId: id('evidence', `${input.runtimeId}-output`),
        kind: 'operation',
        source: 'test-dsh-shaped',
        locator: 'dsh://output',
        scope,
      }],
    };
    yield {
      taskId,
      executionEpoch: 1,
      kind: 'tool',
      summary: 'DSH tool event',
      evidenceRefs: [{
        evidenceId: id('evidence', `${input.runtimeId}-tool`),
        kind: 'tool',
        source: 'test-dsh-shaped',
        locator: 'dsh://tool',
        scope,
      }],
    };
    yield { taskId, executionEpoch: 1, kind: 'error', summary: 'DSH provider error', evidenceRefs: [] };
    yield { taskId, executionEpoch: 1, kind: 'terminal', terminalState: 'succeeded', summary: 'DSH terminal event', evidenceRefs: [] };
  }
}

class CountingCrashSubmitDriver extends CrashSubmitDriver {
  settleCalls = 0;

  override async settle(input: { readonly runtimeId: string; readonly executionEpoch: number }): Promise<AgentClosure> {
    this.settleCalls += 1;
    return await super.settle(input);
  }
}

class RejectPromptDriver extends FakeAgentDriver {
  override async submit(input: AgentInput): Promise<AgentOutput> {
    return {
      taskId: input.taskId,
      executionEpoch: input.executionEpoch,
      assignmentId: input.assignmentId,
      payload: { status: 'failed' },
      outputRefs: [],
      evidenceRefs: [{
        evidenceId: id('evidence', `prompt-rejected-${input.assignmentId}`),
        kind: 'operation',
        source: 'test-reject-prompt',
        locator: `dsh://session/${input.assignmentId}/prompt-rejected`,
        scope: { organId: id('organ', 'agent-execution-fake'), taskId: input.taskId },
      }],
    };
  }
}

class PromptCaptureDriver extends FakeAgentDriver {
  lastPrompt = '';

  override async submit(input: AgentInput): Promise<AgentOutput> {
    this.lastPrompt = String(input.payload.prompt ?? '');
    return super.submit(input);
  }
}

class ObserveErrorCloseDriver extends FakeAgentDriver {
  closeCalls = 0;

  constructor(private readonly closeFails: boolean) { super(); }

  override async *observe(_input: { readonly runtimeId: string }): AsyncIterable<AgentEvent> {
    throw new Error('provider observe failed');
  }

  async close(): Promise<ProviderCloseResult> {
    this.closeCalls += 1;
    if (this.closeFails) throw new Error('provider close transport failed');
    return {
      bindingId: providerBinding.bindingId,
      providerId: providerBinding.providerId,
      protocol: providerBinding.protocol,
      state: 'closed',
      evidenceRefs: [],
    };
  }
}

class StopCloseDriver extends FakeAgentDriver {
  closeCalls = 0;

  constructor(private readonly closeFails: boolean, outcomes: Readonly<Record<string, 'succeeded' | 'waiting' | 'blocked' | 'failed' | 'cancelled' | 'stopped'>>) { super(outcomes); }

  async close(): Promise<ProviderCloseResult> {
    this.closeCalls += 1;
    if (this.closeFails) throw new Error('provider stop close failed');
    return {
      bindingId: providerBinding.bindingId,
      providerId: providerBinding.providerId,
      protocol: providerBinding.protocol,
      state: 'closed',
      evidenceRefs: [],
    };
  }
}

/** A driver that refuses every stop request, while its settle would report `stopped`. */
class RefusedStopDriver extends FakeAgentDriver {
  async requestStop(input: { readonly runtimeId: string; readonly executionEpoch: number; readonly operationId: OperationId }): Promise<StopRequestReceipt> {
    return { requested: false, operationId: input.operationId };
  }
}

class MemoryAnalysisDriver implements AgentDriver {
  readonly kind = 'memory-analysis-composition-test';
  readonly events: string[] = [];
  readonly observations: string[] = [];
  private readonly submissions = new Map<string, AgentInput>();

  async capabilities() {
    return {
      driverKind: this.kind,
      capabilities: ['analysis'],
      version: '1',
    };
  }

  async start(input: import('../../packages/contracts/src/index.js').AgentStartRequest) {
    this.events.push(`start:${input.assignmentId}`);
    return { runtimeId: input.runtimeId, executionEpoch: input.executionEpoch };
  }

  async resume(): Promise<never> {
    throw new Error('unused');
  }

  async submit(input: AgentInput): Promise<AgentOutput> {
    this.events.push(`submit:${input.assignmentId}`);
    this.submissions.set(input.assignmentId, structuredClone(input));
    this.observations.push(String((input.payload as { readonly observation?: unknown }).observation ?? ''));
    return {
      taskId: input.taskId,
      executionEpoch: input.executionEpoch,
      assignmentId: input.assignmentId,
      payload: { status: 'accepted' },
      outputRefs: [],
      evidenceRefs: [],
    };
  }

  async *observe(input: { readonly runtimeId: string }): AsyncIterable<AgentEvent> {
    const submission = this.submissions.get(input.runtimeId);
    if (!submission) throw new Error('unknown memory analysis runtime');
    this.events.push(`observe:${input.runtimeId}`);
    const payload = submission.payload as unknown as {
      readonly prompt: unknown;
      readonly sourceRefs: readonly string[];
    };
    const curation = {
      auditPrompt: payload.prompt,
      sourceRefs: payload.sourceRefs,
      outcome: 'candidate',
      candidateId: 'composition-memory-candidate',
      matchedMemoryIds: [],
      conflictRefs: [],
      explanation: 'composition memory analysis',
      nextAction: 'review',
    };
    yield {
      taskId: submission.taskId,
      executionEpoch: submission.executionEpoch,
      kind: 'provider.output',
      evidenceRefs: [],
      summary: JSON.stringify(curation),
    };
    yield {
      taskId: submission.taskId,
      executionEpoch: submission.executionEpoch,
      kind: 'provider.terminal',
      evidenceRefs: [],
      terminalState: 'succeeded' as const,
    };
  }

  async requestStop() {
    return { requested: true, operationId: id('operation', 'memory-stop') };
  }

  async settle(input: { readonly runtimeId: string; readonly executionEpoch: number }) {
    this.events.push(`settle:${input.runtimeId}`);
    return { state: 'succeeded' as const, evidenceRefs: [] };
  }
}

/**
 * Stands in for the serve RCC port on a memory-role analysis round. It echoes
 * the admitted operation and audit prompt back as a MemoryCurationResult so the
 * provider parse path is exercised without touching RCC.
 */
class MemoryCurationReplayPort implements ExecutionRuntimePort {
  readonly kind = 'humanagent.execution-runtime-port';
  readonly submissions: string[] = [];
  readonly startedRounds: string[] = [];
  readonly startInputs: string[] = [];
  starts = 0;
  private readonly payloads = new Map<string, Record<string, unknown>>();
  private readonly identities = new Map<string, ReturnType<MemoryCurationReplayPort['identity']>>();

  constructor(private readonly binding: ProviderBinding) {}

  private identity(runtimeId: string, taskId: string, operationId: string) {
    return {
      runtimeId,
      taskId: { scope: 'task' as const, value: taskId },
      operationId: { scope: 'operation' as const, value: operationId },
      executionEpoch: 1,
    };
  }

  /** The driver binds runtimeId to the admitted assignment identity. */
  private boundIdentity(input: { readonly runtimeId: string; readonly taskId: { readonly value: string }; readonly operationId: { readonly value: string } }) {
    const identity = this.identity(input.runtimeId, input.taskId.value, input.operationId.value);
    this.identities.set(input.runtimeId, identity);
    return identity;
  }

  async probe(): Promise<ProviderReadiness> { return readiness; }
  async capabilities() {
    return { ...readiness, capabilities: ['responses'], version: 'test', digest: this.binding.capabilityDigest };
  }
  async start(input: import('../../packages/contracts/src/index.js').ProviderStartInput): Promise<ProviderStartReceipt> {
    this.starts += 1;
    this.startedRounds.push(input.runtimeId);
    this.startInputs.push(JSON.stringify({ runtimeId: input.runtimeId, taskId: input.taskId.value, operationId: input.operationId.value, epoch: input.executionEpoch, evidence: input.evidenceRefs.length }));
    this.payloads.set(input.runtimeId, structuredClone(input.payload) as Record<string, unknown>);
    return { ...this.boundIdentity(input), startedAt: '2026-01-01T00:00:00.000Z', evidenceRefs: [] };
  }
  async resume(): Promise<never> { throw new Error('memory rcc replay cannot resume'); }
  async submit(input: import('../../packages/contracts/src/index.js').ProviderSubmitInput): Promise<ProviderSubmitResult> {
    // Provider-level submit is the tool-continuation round, not the first round;
    // the AgentDriver-level submit maps to port.start().
    this.submissions.push(input.runtimeId);
    return { ...this.boundIdentity(input), status: 'accepted', outputRefs: [], evidenceRefs: [] };
  }
  async *observe(input: { readonly runtimeId: string }): AsyncIterable<ProviderEvent> {
    const payload = this.payloads.get(input.runtimeId);
    const identity = this.identities.get(input.runtimeId);
    if (!payload || !identity) {
      throw new Error(`memory rcc replay observed an unknown runtime: ${input.runtimeId}`);
    }
    // A real provider never receives control identity in the business payload.
    // The memory owner binds the operation identity from the admitted control
    // plane, so this replay reports no operation id of its own.
    const curation = {
      auditPrompt: payload.prompt,
      sourceRefs: payload.sourceRefs,
      outcome: 'candidate',
      candidateId: 'rcc-memory-candidate',
      matchedMemoryIds: [],
      conflictRefs: [],
      explanation: 'rcc memory curation replay',
      nextAction: 'review',
    };
    yield {
      ...identity,
      eventId: 'memory-rcc-output',
      kind: 'output' as const,
      summary: JSON.stringify(curation),
      evidenceRefs: [],
    };
    yield {
      ...identity,
      eventId: 'memory-rcc-terminal',
      kind: 'terminal' as const,
      terminalState: 'succeeded' as const,
      evidenceRefs: [],
    };
  }
  async requestStop(input: import('../../packages/contracts/src/index.js').ProviderStopRequest): Promise<ProviderStopReceipt> {
    return { ...this.boundIdentity(input), status: 'accepted', receivedAt: '2026-01-01T00:00:00.000Z', evidenceRefs: [] };
  }
  async settle(input: import('../../packages/contracts/src/index.js').ProviderSettleInput): Promise<ProviderSettlement> {
    return {
      ...this.boundIdentity(input),
      state: 'succeeded',
      evidenceRefs: [],
      resourceRelease: { state: 'released', evidenceRefs: [] },
      persistence: { state: 'committed', evidenceRefs: [] },
    };
  }
  async close(): Promise<ProviderCloseResult> {
    return { bindingId: this.binding.bindingId, providerId: this.binding.providerId, protocol: this.binding.protocol, state: 'closed', evidenceRefs: [] };
  }
}

test('HumanAgent operation identity is stable across driver and provider bindings', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-stable-identity-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const agent = {
    agentId: 'execution-stable',
    roleId: 'execution' as const,
    templateRef: 'builtin/execution@1.0.0',
    skills: ['single-capability-worker'],
    tools: ['search'],
    permissions: ['task.read', 'workspace.read'],
    memoryScopes: ['task'] as const,
    resourceClass: 'foreground',
  };
  const fake = await openAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-stable-fake',
    plan: 'default',
    prompt: 'inspect the configuration',
    agent: { ...agent, driverRef: 'fake' },
    composed: { driver: new FakeAgentDriver() },
  });
  const dsh = await openAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-stable-dsh',
    plan: 'default',
    prompt: 'inspect the configuration',
    agent: { ...agent, driverRef: 'dsh' },
    composed: { driver: new FakeAgentDriver() },
  });
  assert.deepEqual(fake.snapshot().scope.organId, dsh.snapshot().scope.organId);
  assert.equal(fake.snapshot().scope.organId.value, 'agent-execution-stable');

});

test('agent operation assembles external builtin prompt segments before driver submission', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-prompt-assets-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const configuration = await loadConfiguration(paths);
  const prompts = await loadBuiltinPromptSegments(
    'execution',
    join(process.cwd(), 'packages', 'agent-templates', 'templates'),
  );
  const configured = { ...configuration, promptCatalog: { execution: prompts } };
  const driver = new PromptCaptureDriver();
  const operation = await openAgentOperation({
    paths,
    configuration: configured,
    workspace,
    sessionId: 'session-prompt-assets',
    plan: 'default',
    prompt: 'inspect the configuration',
    agent: {
      agentId: 'execution-prompt-assets',
      roleId: 'execution',
      templateRef: 'builtin/execution@1.0.0',
      driverRef: 'fake',
      skills: ['single-capability-worker'],
      tools: ['search'],
      permissions: ['task.read', 'workspace.read'],
      memoryScopes: ['task'],
      resourceClass: 'foreground',
    },
    composed: { driver },
  });
  await operation.start();
  await operation.submit();
  await operation.complete();
  assert.match(driver.lastPrompt, /# Execution Agent/);
  assert.match(driver.lastPrompt, /# Task input/);
  assert.match(driver.lastPrompt, /inspect the configuration/);
});

test('CLI config failures preserve structured owner and next action evidence', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-cli-error-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  await writeFile(join(controlRoot, 'config.toml'), 'misspelled = true\n', 'utf8');
  assert.throws(() => execFileSync(process.execPath, [join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js'), 'doctor', '--workspace', workspace, '--control-root', controlRoot, '--json'], { encoding: 'utf8', stdio: 'pipe' }), (error: any) => {
    const parsed = JSON.parse(error.stderr);
    assert.equal(parsed.error.code, 'config-invalid');
    assert.equal(parsed.error.ownerId, 'config-loader');
    assert.equal(typeof parsed.error.nextAction, 'string');
    return true;
  });
});

test('CLI accepts memory auto update configuration before composing memory', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-cli-memory-auto-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  await appendFile(join(controlRoot, 'config.toml'), '\n[memory.update]\nauto = true\n', 'utf8');
  const output = execFileSync(process.execPath, [
    join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js'),
    'doctor',
    '--workspace',
    workspace,
    '--control-root',
    controlRoot,
  ], { encoding: 'utf8', stdio: 'pipe' });
  const parsed = JSON.parse(output);
  assert.equal(parsed.command, 'doctor');
  assert.equal(parsed.projectKey, paths.projectKey);
});

test('CLI project use declares the project workspace and registers its storage', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-cli-project-use-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  const output = execFileSync(process.execPath, [
    cli,
    'project',
    'use',
    '--workspace',
    workspace,
    '--control-root',
    controlRoot,
  ], { encoding: 'utf8', stdio: 'pipe' });
  const parsed = JSON.parse(output) as {
    readonly command: string;
    readonly workspaceCwd: string;
    readonly projectKey: string;
    readonly declarationPath: string;
  };
  assert.equal(parsed.command, 'project use');
  assert.equal(parsed.workspaceCwd, paths.workspaceCwd);
  assert.equal(parsed.projectKey, paths.projectKey);
  // The config owner canonicalizes the control root (symlink-free realpath), so
  // the declaration lands under the canonical root; /var and /private/var on
  // macOS address the same file.
  assert.equal(parsed.declarationPath, join(paths.controlRoot, 'config.toml'));
  const configText = await readFile(join(paths.controlRoot, 'config.toml'), 'utf8');
  assert.ok(configText.includes(`workspace = ${JSON.stringify(paths.workspaceCwd)}`));
  const manifest = JSON.parse(await readFile(paths.projectManifest, 'utf8')) as {
    readonly projectKey: string;
    readonly workspaceCwd: string;
  };
  assert.equal(manifest.projectKey, paths.projectKey);
  assert.equal(manifest.workspaceCwd, paths.workspaceCwd);
  // The declaration is functional: the config owner resolves the same project
  // again without an explicit --workspace, which is the shortcut's purpose.
  const declared = await resolveRuntimePaths({ controlRoot: paths.controlRoot });
  assert.equal(declared.workspaceCwd, paths.workspaceCwd);
  assert.equal(declared.projectKey, paths.projectKey);
});

test('CLI project use rejects a missing workspace directory', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-cli-project-use-missing-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'missing-workspace');
  assert.throws(() => execFileSync(process.execPath, [
    join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js'),
    'project',
    'use',
    '--workspace',
    workspace,
    '--control-root',
    controlRoot,
    '--json',
  ], { encoding: 'utf8', stdio: 'pipe' }), (error: any) => {
    const parsed = JSON.parse(error.stderr);
    assert.equal(parsed.error.code, 'workspace-selection-invalid');
    assert.equal(typeof parsed.error.nextAction, 'string');
    return true;
  });
});

test('CLI project use rewrites a commented or indented [project] table without duplicating it', async () => {
  for (const header of ['[project] # 选定项目', '  [project]']) {
    const root = await mkdtemp(join(tmpdir(), 'humanagent-app-cli-project-use-existing-'));
    const controlRoot = join(root, 'control');
    const workspace = join(root, 'workspace');
    await mkdir(workspace);
    await mkdir(controlRoot, { recursive: true });
    const configPath = join(controlRoot, 'config.toml');
    // An existing valid config whose project header takes a form the parser
    // accepts (it strips comments and trims lines) but a column-zero regex does
    // not. A regression would append a second [project] table and break loading.
    await writeFile(configPath, [
      'schemaVersion = 1',
      '',
      header,
      'workspace = "/previous/workspace"',
      'reviewRequired = true',
      '',
      '[execution]',
      'maxConcurrentTasks = 3',
      '',
    ].join('\n'), 'utf8');
    const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
    const output = execFileSync(process.execPath, [
      cli, 'project', 'use', '--workspace', workspace, '--control-root', controlRoot,
    ], { encoding: 'utf8', stdio: 'pipe' });
    const parsed = JSON.parse(output) as { readonly workspaceCwd: string; readonly projectKey: string };
    const paths = await resolveRuntimePaths({ controlRoot, workspace });
    assert.equal(parsed.workspaceCwd, paths.workspaceCwd);
    const configText = await readFile(configPath, 'utf8');
    // The parser strips comments and trims lines, so a header may be indented or
    // trailed by a comment; count the project tables accordingly.
    const projectHeaders = configText
      .split(/\r?\n/u)
      .filter((line) => line.replace(/#.*$/u, '').trim() === '[project]');
    assert.equal(projectHeaders.length, 1);
    assert.ok(configText.includes(`workspace = ${JSON.stringify(paths.workspaceCwd)}`));
    assert.ok(configText.includes('reviewRequired = true'));
    assert.ok(configText.includes('maxConcurrentTasks = 3'));
    // The rewritten config stays loadable and declares the selected workspace.
    const declared = await resolveRuntimePaths({ controlRoot });
    assert.equal(declared.workspaceCwd, paths.workspaceCwd);
    assert.equal(declared.projectKey, paths.projectKey);
  }
});

test('CLI project use rewrites a root-level project.workspace assignment in place', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-cli-project-use-dotted-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  await mkdir(controlRoot, { recursive: true });
  const configPath = join(controlRoot, 'config.toml');
  // A root-level dotted assignment parses into the project table, so appending
  // a `[project]` block would declare the same table twice and the next load
  // would fail on a duplicate key.
  await writeFile(configPath, [
    'schemaVersion = 1',
    'project.workspace = "/previous/workspace"',
    '',
    '[execution]',
    'maxConcurrentTasks = 3',
    '',
  ].join('\n'), 'utf8');
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  const output = execFileSync(process.execPath, [
    cli, 'project', 'use', '--workspace', workspace, '--control-root', controlRoot,
  ], { encoding: 'utf8', stdio: 'pipe' });
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  assert.equal((JSON.parse(output) as { readonly workspaceCwd: string }).workspaceCwd, paths.workspaceCwd);
  const configText = await readFile(configPath, 'utf8');
  assert.equal(configText.split(/\r?\n/u).filter((line) => line.replace(/#.*$/u, '').trim() === '[project]').length, 0);
  assert.ok(configText.includes(`project.workspace = ${JSON.stringify(paths.workspaceCwd)}`));
  assert.ok(configText.includes('maxConcurrentTasks = 3'));
  // The rewritten config stays loadable and declares the selected workspace.
  const declared = await resolveRuntimePaths({ controlRoot });
  assert.equal(declared.workspaceCwd, paths.workspaceCwd);
  assert.equal(declared.projectKey, paths.projectKey);
});

test('CLI host failures remain structured', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-cli-host-error-'));
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  assert.throws(() => execFileSync(process.execPath, [join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js'), 'unknown', '--workspace', workspace, '--json'], { encoding: 'utf8', stdio: 'pipe' }), (error: any) => {
    const parsed = JSON.parse(error.stderr);
    assert.equal(parsed.error.code, 'cli.command.invalid');
    assert.equal(parsed.error.ownerId, 'humanagent.cli');
    assert.equal(typeof parsed.error.nextAction, 'string');
    return true;
  });
});

test('CLI version exits before default serve routing', async () => {
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  const output = execFileSync(process.execPath, [cli, '--version'], { encoding: 'utf8', stdio: 'pipe' });
  assert.match(output.trim(), /^\d+\.\d+\.\d+$/);
});

test('CLI serve --help prints help and exits without booting the server', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-cli-help-serve-');
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  const runCli = (args: readonly string[], timeoutMs = 15_000): Promise<{ stdout: string; status: number }> => new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [cli, ...args], { stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => { stdout += chunk.toString(); });
    child.stderr.on('data', (chunk) => { stderr += chunk.toString(); });
    const timer = setTimeout(() => {
      child.kill('SIGTERM');
      reject(new Error(`cli did not exit before the server-boot timeout: ${stderr.slice(0, 400)}`));
    }, timeoutMs);
    child.on('error', (error) => {
      clearTimeout(timer);
      reject(error);
    });
    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({ stdout, status: code ?? -1 });
    });
  });
  try {
    for (const flag of ['--help', '-h']) {
      // A regression would boot serve; keep it off the real default control root and port.
      const run = await runCli([
        'serve', flag,
        '--workspace', workspace,
        '--control-root', controlRoot,
        '--port', '0',
      ]);
      assert.equal(run.status, 0, `serve ${flag} should exit 0`);
      assert.match(run.stdout, /用法：humanagent/);
      // The serve startup banner must not be emitted on the help path.
      assert.ok(!run.stdout.includes('"url":'), `serve ${flag} must not boot the server`);
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('CLI --help inside an option value stays payload, not a help request', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-cli-help-value-');
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  try {
    for (const value of ['-h', '--help']) {
      const output = execFileSync(process.execPath, [
        cli,
        'run',
        '--plan', 'default',
        '--prompt', value,
        '--workspace', workspace,
        '--control-root', controlRoot,
      ], { encoding: 'utf8', stdio: 'pipe' });
      assert.ok(!output.includes('用法：humanagent'), `--prompt ${value} must not print help`);
      assert.match(output, /"command": "run"/);
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('CLI entry uses one typed invalid-prompt error', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-entry-errors-');
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  assert.throws(() => execFileSync(process.execPath, [
    cli,
    'run',
    '--plan',
    'default',
    '--prompt',
    '',
    '--session',
    'entry-invalid-prompt',
    '--workspace',
    workspace,
    '--control-root',
    controlRoot,
    '--json',
  ], { encoding: 'utf8', stdio: 'pipe' }), (error: any) => {
    const parsed = JSON.parse(error.stderr);
    assert.deepEqual(parsed.error, {
      code: 'execution.input.required',
      ownerId: 'humanagent.app',
      nextAction: 'provide a non-empty prompt',
      message: 'request field prompt is required',
    });
    return true;
  });
});

test('CLI defaults to serve and accepts a provider without a mode', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-provider-default-');
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  const child = spawn(process.execPath, [
    cli,
    '--provider',
    'fake',
    '--workspace',
    workspace,
    '--control-root',
    controlRoot,
    '--port',
    '0',
  ], { cwd: process.cwd(), stdio: ['ignore', 'pipe', 'pipe'] });
  let output = '';
  let stderr = '';
  child.stdout.on('data', (chunk: Uint8Array) => { output += String(chunk); });
  child.stderr.on('data', (chunk: Uint8Array) => { stderr += String(chunk); });
  try {
    const launch = await new Promise<{ readonly provider?: string; readonly url?: string }>((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error(`serve startup timed out: ${output}; stderr=${stderr}`)), 5_000);
      child.stdout.on('data', () => {
        try {
          const parsed = JSON.parse(output.trim()) as { readonly provider?: string; readonly url?: string };
          if (!parsed.url) return;
          clearTimeout(timeout);
          resolve(parsed);
        } catch {
          // Wait for the complete startup object.
        }
      });
      child.once('error', reject);
      child.once('exit', (code) => reject(new Error(`serve exited before startup (${String(code)}): ${stderr}`)));
    });
    assert.equal(launch.provider, 'fake');
    assert.match(launch.url ?? '', /^http:\/\/127\.0\.0\.1:/);
  } finally {
    child.kill('SIGTERM');
    if (child.exitCode === null) await new Promise<void>((resolve) => child.once('exit', () => resolve()));
  }
});

test('CLI rejects invalid legacy mode and conflicting provider selections', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-provider-mode-errors-');
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  const assertServeError = (args: readonly string[], expected: { readonly message: string; readonly nextAction: string }): void => {
    assert.throws(() => execFileSync(process.execPath, [
      cli,
      'serve',
      ...args,
      '--workspace',
      workspace,
      '--control-root',
      controlRoot,
      '--json',
    ], { encoding: 'utf8', stdio: 'pipe' }), (error: any) => {
      const parsed = JSON.parse(error.stderr);
      assert.equal(parsed.error.code, 'provider.invalid');
      assert.equal(parsed.error.ownerId, 'humanagent.config');
      assert.equal(parsed.error.message, expected.message);
      assert.equal(parsed.error.nextAction, expected.nextAction);
      return true;
    });
  };

  assertServeError(['--mode', 'fak'], {
    message: 'unknown legacy mode: fak',
    nextAction: 'choose fake or rcc for --mode, or omit the deprecated option',
  });
  assertServeError(['--mode', 'fake', '--provider', 'rcc'], {
    message: 'conflicting provider options: --mode fake and --provider rcc',
    nextAction: 'use one provider selection, or make --mode and --provider agree',
  });
});

test('CLI binds RCC identity to the configured transport endpoint', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-provider-endpoint-');
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  const child = spawn(process.execPath, [
    cli,
    '--provider',
    'rcc',
    '--rcc-base-url',
    'http://127.0.0.1:5555/',
    '--workspace',
    workspace,
    '--control-root',
    controlRoot,
    '--port',
    '0',
  ], { cwd: process.cwd(), stdio: ['ignore', 'pipe', 'pipe'] });
  let output = '';
  let stderr = '';
  child.stdout.on('data', (chunk: Uint8Array) => { output += String(chunk); });
  child.stderr.on('data', (chunk: Uint8Array) => { stderr += String(chunk); });
  try {
    const launch = await new Promise<{ readonly endpointRef?: string }>((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error(`serve startup timed out: ${output}; stderr=${stderr}`)), 5_000);
      child.stdout.on('data', () => {
        try {
          const parsed = JSON.parse(output.trim()) as { readonly endpointRef?: string };
          if (!parsed.endpointRef) return;
          clearTimeout(timeout);
          resolve(parsed);
        } catch {
          // Wait for the complete startup object.
        }
      });
      child.once('error', reject);
      child.once('exit', (code) => reject(new Error(`serve exited before startup (${String(code)}): ${stderr}`)));
    });
    assert.equal(launch.endpointRef, 'rcc-v3:127.0.0.1:5555');
  } finally {
    child.kill('SIGTERM');
    if (child.exitCode === null) await new Promise<void>((resolve) => child.once('exit', () => resolve()));
  }
});

test('CLI serve continues the existing owner and preserves formal restart', async () => {
  const fixture = await createConfiguredWorkspace('humanagent-app-cli-memory-root-');
  const paths = await resolveRuntimePaths({ controlRoot: fixture.controlRoot, workspace: fixture.workspace });
  const controlRoot = paths.controlRoot;
  const workspace = paths.workspaceCwd;
  await ensureControlLayout(paths);
  const configPath = join(controlRoot, 'config.toml');
  await writeFile(
    configPath,
    (await readFile(configPath, 'utf8')).replace('[project]\n', `[project]\nworkspace = ${JSON.stringify(workspace)}\n`),
    'utf8',
  );
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  const sourceRef = 'journal://cli-memory/restart-proof';
  const sourceDigest = 'sha256:cli-memory-restart-proof';
  const home = await mkdtemp(join(tmpdir(), 'humanagent-app-cli-home-'));
  const unrelatedCwd = await mkdtemp(join(tmpdir(), 'humanagent-app-cli-cwd-'));
  const initialCwd = fixture.root;
  const nakedEnv: Record<string, string | undefined> = { ...process.env, HOME: home };
  delete nakedEnv.HUMANAGENT_HOME;

  type ServeProcess = ReturnType<typeof spawn>;
  const serve = async (): Promise<{
    readonly process: ServeProcess;
    readonly stderrText: () => string;
    readonly url: string;
    readonly memoryRoot: string;
    auth: ServeAuth;
  }> => {
    const child = spawn(process.execPath, [
      cli,
      'serve',
      '--workspace',
      'workspace',
      '--control-root',
      'control',
      '--provider',
      'fake',
      '--port',
      '0',
    ], { cwd: initialCwd, stdio: ['pipe', 'pipe', 'pipe'] });
    let stderr = '';
    child.stderr.on('data', (chunk: Uint8Array) => {
      stderr += String(chunk);
    });
    const launched = await new Promise<{ readonly url: string; readonly memoryRoot: string }>((resolve, reject) => {
      let output = '';
      const timeout = setTimeout(() => reject(new Error(`serve startup timed out: ${output}`)), 5_000);
      child.stdout.on('data', (chunk: Uint8Array) => {
        output += String(chunk);
        try {
          const parsed = JSON.parse(output.trim()) as { readonly url?: string; readonly memoryRoot?: string };
          if (parsed.url && parsed.memoryRoot) {
            clearTimeout(timeout);
            resolve({ url: parsed.url, memoryRoot: parsed.memoryRoot });
          }
        } catch {
          // The CLI may print partial JSON while the process is starting.
        }
      });
      child.once('error', reject);
      child.once('exit', (code) => {
        clearTimeout(timeout);
        reject(new Error(`serve exited before startup (${String(code)}): stdout=${output}; stderr=${stderr}`));
      });
    });
    return { process: child, stderrText: () => stderr, auth: undefined as unknown as ServeAuth, ...launched };
  };

  const stop = async (runtime: Awaited<ReturnType<typeof serve>>): Promise<void> => {
    if (runtime.process.exitCode !== null) return;
    runtime.process.kill('SIGTERM');
    await new Promise<void>((resolve) => {
      runtime.process.once('exit', () => resolve());
    });
  };

  const waitForExit = async (child: ServeProcess): Promise<number | null> => {
    if (child.exitCode !== null) return child.exitCode;
    return new Promise((resolve) => child.once('exit', (code) => resolve(code)));
  };

  const runCliProcess = (
    args: readonly string[],
    env: Readonly<Record<string, string | undefined>>,
    cwd: string,
  ): Promise<{ readonly code: number | null; readonly stdout: string; readonly stderr: string }> => new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [cli, ...args], { cwd, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    const timeout = setTimeout(() => {
      child.kill('SIGTERM');
      reject(new Error(`CLI ${args.join(' ')} timed out: stdout=${stdout.slice(-800)}; stderr=${stderr.slice(-800)}`));
    }, 30_000);
    child.stdout.on('data', (chunk: Uint8Array) => { stdout += String(chunk); });
    child.stderr.on('data', (chunk: Uint8Array) => { stderr += String(chunk); });
    child.once('error', (error) => {
      clearTimeout(timeout);
      reject(error);
    });
    child.once('exit', (code) => {
      clearTimeout(timeout);
      resolve({ code, stdout, stderr });
    });
  });

  const readMemoryContext = async (
    runtime: { readonly url: string; readonly auth: ServeAuth; readonly stderrText: () => string },
    taskId: string,
    operationId: string,
  ): Promise<{
    readonly bindingId?: string;
    readonly executionEpoch?: number;
    readonly entries?: readonly { readonly sourceRef: string }[];
  }> => {
    let context: {
      readonly bindingId?: string;
      readonly executionEpoch?: number;
      readonly entries?: readonly { readonly sourceRef: string }[];
    } | undefined;
    await waitFor(async () => {
      const receipt = await runtime.auth.request(`${runtime.url}/api/executions/${encodeURIComponent(operationId)}/memory-context`);
      if (receipt.status !== 200) {
        const task = await runtime.auth.request(`${runtime.url}/api/tasks/${encodeURIComponent(taskId)}`);
        const events = await runtime.auth.request(`${runtime.url}/api/executions/${encodeURIComponent(operationId)}/events`);
        throw new Error(`memory context ${receipt.status}: ${await task.text()}; events=${await events.text()}; stderr=${runtime.stderrText()}`);
      }
      context = await receipt.json() as typeof context;
    });
    assert.ok(context);
    return context as NonNullable<typeof context>;
  };

  const authReady = async (
    runtime: Awaited<ReturnType<typeof serve>>,
    suppliedCode?: string,
  ): Promise<void> => {
    runtime.auth = await authenticateServe(controlRoot, workspace, runtime.url, suppliedCode);
  };

  let restartedPid: number | undefined;
  let first: Awaited<ReturnType<typeof serve>> | undefined;
  let second: Awaited<ReturnType<typeof serve>> | undefined;
  try {
    const productUseRun = await runCliProcess([
      'product',
      'use',
      '--control-root',
      controlRoot,
    ], nakedEnv, unrelatedCwd);
    assert.equal(productUseRun.code, 0, productUseRun.stderr.slice(-800));
    const productUse = JSON.parse(productUseRun.stdout.trim()) as {
      readonly command: string;
      readonly controlRoot: string;
    };
    assert.equal(productUse.command, 'product use');
    assert.equal(productUse.controlRoot, controlRoot);
    const preServePairRun = await runCliProcess(['pair'], nakedEnv, unrelatedCwd);
    assert.equal(preServePairRun.code, 0, preServePairRun.stderr.slice(-800));
    const preServePair = JSON.parse(preServePairRun.stdout.trim()) as {
      readonly command: string;
      readonly code: string;
      readonly expiresAt: string;
    };
    assert.equal(preServePair.command, 'pair');
    assert.equal(typeof preServePair.code, 'string');
    assert.ok(preServePair.code.length > 0);
    assert.equal(await readDaemonLease(paths), undefined, 'pair before serve must not create a daemon lease');

    first = await serve();
    await authReady(first, preServePair.code);
    const originalLease = await readDaemonLease(paths);
    if (!originalLease) throw new Error('first serve did not publish a daemon lease');
    assert.equal(originalLease.readyAt !== undefined, true);
    assert.ok(originalLease.controlEndpoint);

    const created = await first.auth.request(`${first.url}/api/tasks`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ title: 'rooted memory before restart' }),
    });
    assert.equal(created.status, 201);
    const task = await created.json() as { readonly taskId: { readonly value: string } };
    const taskId = task.taskId.value;
    const grantPath = `${first.url}/api/tasks/${encodeURIComponent(taskId)}/control/grant`;
    const grantRead = await first.auth.request(grantPath);
    assert.equal(grantRead.status, 200);
    const grantReadback = await grantRead.json() as {
      readonly readback: { readonly grant?: { readonly revision?: number } };
    };
    const granted = await first.auth.request(grantPath, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        requestId: 'cli-restart-grant',
        expectedRevision: grantReadback.readback.grant?.revision ?? 0,
        capability: { actionId: 'task.execute', capabilities: ['provider.execution'] },
      }),
    });
    assert.equal(granted.status, 200);
    const grantedReceipt = await granted.json() as {
      readonly readback: { readonly grant?: { readonly state?: string } };
    };
    assert.equal(grantedReceipt.readback.grant?.state, 'granted');

    const duplicate = await runCliProcess([], nakedEnv, unrelatedCwd);
    assert.equal(duplicate.code, 0);
    const duplicateReceipt = JSON.parse(duplicate.stdout.trim()) as {
      readonly command: string;
      readonly status: string;
      readonly controlRoot: string;
      readonly workspace: string;
      readonly projectKey: string;
      readonly url: string;
      readonly pairingCommand: string;
    };
    assert.equal(duplicateReceipt.command, 'serve');
    assert.equal(duplicateReceipt.status, 'already-running');
    assert.equal(duplicateReceipt.controlRoot, controlRoot);
    assert.equal(duplicateReceipt.workspace, workspace);
    assert.equal(duplicateReceipt.projectKey, paths.projectKey);
    assert.equal(duplicateReceipt.url, first.url);
    assert.equal(duplicateReceipt.pairingCommand, formatPairingCommand({ controlRoot }));
    const retainedLease = await readDaemonLease(paths);
    if (!retainedLease) throw new Error('ordinary duplicate launch removed the original daemon lease');
    assert.equal(retainedLease.leaseId, originalLease.leaseId);
    assert.equal(retainedLease.generation, originalLease.generation);
    assert.equal(retainedLease.pid, originalLease.pid);
    assert.equal(retainedLease.processStartToken, originalLease.processStartToken);
    assert.deepEqual(retainedLease.controlEndpoint, originalLease.controlEndpoint);
    assert.equal(first.process.exitCode, null, 'ordinary duplicate launch must leave the owner alive');
    const existingSession = await first.auth.request(`${first.url}/api/tasks`);
    assert.equal(existingSession.status, 200, 'ordinary duplicate launch must not invalidate the existing session');

    await stop(first);
    const rooted = await DeterministicMemoryBackend.fromPersistence(new RootedMemoryPersistence({
      project: join(paths.memoryRoot, 'project'),
      global: paths.globalMemoryRoot,
    }));
    await rooted.addContextEntry({
      scope: { kind: 'task', organId: id('organ', 'humanagent-ui'), taskId: id('task', taskId) },
      sourceRef,
      sourceDigest,
      text: 'rooted memory available after CLI restart',
      layer: 'current',
      summary: 'rooted memory available after CLI restart',
    });

    second = await serve();
    await authReady(second);
    assert.equal(second.memoryRoot, first.memoryRoot);
    const secondLease = await readDaemonLease(paths);
    if (!secondLease) throw new Error('second serve did not publish a daemon lease');
    const restartPairRun = await runCliProcess(['pair'], nakedEnv, unrelatedCwd);
    assert.equal(restartPairRun.code, 0, restartPairRun.stderr.slice(-800));
    const restartPair = JSON.parse(restartPairRun.stdout.trim()) as { readonly code: string };

    // The formal restart is naked and runs from an unrelated cwd. It must
    // resolve the declared product/workspace and retain the original owner's
    // already-resolved canonical paths, never the relative launch flags.
    const restart = await runCliProcess(['restart'], nakedEnv, unrelatedCwd);
    assert.equal(restart.code, 0, restart.stderr.slice(-800));
    const completion = JSON.parse(restart.stdout.trim()) as {
      readonly requestId: string;
      readonly controlRoot: string;
      readonly workspace: string;
      readonly projectKey: string;
      readonly previous: { readonly leaseId: string; readonly generation: number; readonly pid: number };
      readonly current: {
        readonly leaseId: string;
        readonly generation: number;
        readonly pid: number;
        readonly controlEndpoint: { readonly host: string; readonly port: number };
      };
    };
    assert.equal(completion.controlRoot, controlRoot);
    assert.equal(completion.workspace, workspace);
    assert.equal(completion.projectKey, paths.projectKey);
    assert.equal(completion.previous.leaseId, secondLease.leaseId);
    assert.equal(completion.previous.generation, secondLease.generation);
    assert.equal(completion.previous.pid, second.process.pid);
    assert.equal(completion.current.generation, secondLease.generation + 1);
    assert.equal(await waitForExit(second.process), 0);

    const replacementLease = await readDaemonLease(paths);
    if (!replacementLease) throw new Error('formal restart did not publish a replacement daemon lease');
    assert.equal(replacementLease.pid, completion.current.pid);
    assert.equal(replacementLease.restart?.requestId, completion.requestId);
    const retainedStartupArgs = replacementLease.startup?.args ?? [];
    assert.equal(retainedStartupArgs.includes('--restart-request'), false);
    assert.equal(retainedStartupArgs.includes(completion.requestId), false);
    assert.equal(retainedStartupArgs.includes('--control-root'), true);
    assert.equal(retainedStartupArgs.includes('--workspace'), true);
    const retainedControlRoot = retainedStartupArgs[retainedStartupArgs.indexOf('--control-root') + 1];
    const retainedWorkspace = retainedStartupArgs[retainedStartupArgs.indexOf('--workspace') + 1];
    assert.equal(retainedControlRoot, controlRoot, 'retained control root must be canonical');
    assert.equal(retainedWorkspace, workspace, 'retained workspace must be canonical');
    restartedPid = replacementLease.pid;

    const endpoint = completion.current.controlEndpoint;
    const restartedUrl = `http://${endpoint.host === '::1' ? '[::1]' : endpoint.host}:${endpoint.port}`;
    const survivingSession = await fetch(`${restartedUrl}/api/auth/session`, {
      headers: { cookie: second.auth.cookie },
    });
    assert.equal(survivingSession.status, 200);
    const survivingSessionBody = await survivingSession.json() as { readonly authenticated?: boolean };
    assert.equal(survivingSessionBody.authenticated, true, 'an existing session must survive formal restart');
    const restartedAuth = await authenticateServe(controlRoot, workspace, restartedUrl, restartPair.code);
    const started = await restartedAuth.request(`${restartedUrl}/api/tasks/${encodeURIComponent(taskId)}/executions`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ mode: 'fake', prompt: 'read rooted memory after formal restart' }),
    });
    const startedText = await started.text();
    assert.equal(started.status, 202, startedText.slice(0, 1_000));
    const operation = JSON.parse(startedText) as { readonly operationId: string; readonly executionEpoch: number };
    const context = await readMemoryContext({ url: restartedUrl, auth: restartedAuth, stderrText: () => '' }, taskId, operation.operationId);
    assert.equal(context.bindingId, `memory-binding:${taskId}`);
    assert.equal(context.executionEpoch, operation.executionEpoch);
    assert.equal(context.entries?.some((entry) => entry.sourceRef === sourceRef), true);
  } finally {
    if (first) await stop(first).catch(() => undefined);
    if (second) await stop(second).catch(() => undefined);
    if (restartedPid !== undefined) {
      try {
        process.kill(restartedPid, 'SIGTERM');
        await waitFor(() => assert.equal((() => {
          try {
            process.kill(restartedPid!, 0);
            return true;
          } catch (error) {
            return (error as { code?: string }).code === 'EPERM';
          }
        })(), false), 5_000);
      } catch {
        // The replacement may already be gone after a failed restart.
      }
    }
    await rm(fixture.root, { recursive: true, force: true });
    await rm(home, { recursive: true, force: true });
    await rm(unrelatedCwd, { recursive: true, force: true });
  }
});

test('CLI serve launch reports the live Cordis plugin composition', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-cli-cordis-composition-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  const child = spawn(process.execPath, [
    cli,
    'serve',
    '--workspace',
    workspace,
    '--control-root',
    controlRoot,
    '--mode',
    'fake',
    '--port',
    '0',
  ], { cwd: process.cwd(), stdio: ['ignore', 'pipe', 'pipe'] });
  let stderr = '';
  child.stderr.on('data', (chunk: Uint8Array) => { stderr += String(chunk); });
  try {
    const launch = await new Promise<{
      readonly url: string;
      readonly plugins: readonly string[];
      readonly composition: {
        readonly complete: boolean;
        readonly components: readonly { readonly component: string; readonly state: string }[];
      };
    }>((resolve, reject) => {
      let output = '';
      const timeout = setTimeout(() => reject(new Error(`serve startup timed out: ${output}; stderr=${stderr}`)), 5_000);
      child.stdout.on('data', (chunk: Uint8Array) => {
        output += String(chunk);
        try {
          const parsed = JSON.parse(output.trim()) as {
            readonly url?: string;
            readonly plugins?: readonly string[];
            readonly composition?: {
              readonly complete: boolean;
              readonly components: readonly { readonly component: string; readonly state: string }[];
            };
          };
          if (parsed.url && parsed.plugins && parsed.composition) {
            clearTimeout(timeout);
            resolve({ url: parsed.url, plugins: parsed.plugins, composition: parsed.composition });
          }
        } catch {
          // The CLI may print partial JSON while the process is starting.
        }
      });
      child.once('error', reject);
      child.once('exit', (code) => {
        clearTimeout(timeout);
        reject(new Error(`serve exited before startup (${String(code)}): ${output}; stderr=${stderr}`));
      });
    });

    assert.deepEqual(launch.plugins, [
      'humanagent.harness-kernel',
      'humanagent.agent-templates',
      'humanagent.fake-provider',
      'humanagent.memory',
      'humanagent.ui',
    ]);
    assert.equal(launch.composition.complete, true);
    for (const component of ['cordis-host', 'fixed-harness-kernel', 'fake-plugin', 'template-plugin', 'memory-plugin', 'ui-plugin']) {
      assert.equal(launch.composition.components.find((candidate) => candidate.component === component)?.state, 'composed');
    }
    const args = { scopeRef: `scope:workspace:${paths.projectKey}`, pathRef: '.' };
    const auth = await authenticateServe(controlRoot, workspace, launch.url);
    const explicitDecisionResponse = await auth.request(`${launch.url}/api/explicit/decision`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        decisionId: 'decision:cli-explicit-runtime',
        interactionId: 'interaction:cli-explicit-runtime',
        kind: 'intent',
        selectedAction: 'answer',
        summary: 'list the configured project workspace',
        evidenceRefs: [],
        toolIntents: [{
          toolIntentId: 'intent:cli-workspace-list',
          toolRef: 'workspace.list',
          arguments: args,
          argumentsDigest: explicitArgumentsDigest(args),
          reasonRefs: [],
          selectedBecause: 'serve composition owns the workspace binding',
        }],
      }),
    });
    assert.equal(explicitDecisionResponse.status, 200);
  } finally {
    child.kill('SIGTERM');
    if (child.exitCode === null) {
      await new Promise<void>((resolve) => child.once('exit', () => resolve()));
    }
  }
});

test('CLI serve prepares the configured builtin memory audit prompt before checkpoint boundary analysis', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-cli-memory-audit-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await writeFile(join(workspace, 'AGENTS.md'), '# Gate 25 project\n', 'utf8');
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  const child = spawn(process.execPath, [
    cli,
    'serve',
    '--workspace',
    workspace,
    '--control-root',
    controlRoot,
    '--mode',
    'fake',
    '--port',
    '0',
  ], {
    cwd: process.cwd(),
    env: Object.fromEntries(Object.entries(process.env).filter(([key]) => key !== 'HUMANAGENT_TEMPLATE_ROOT')),
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let stderr = '';
  child.stderr.on('data', (chunk: Uint8Array) => { stderr += String(chunk); });
  const launched = await new Promise<{ readonly url: string }>((resolve, reject) => {
    let output = '';
    const timeout = setTimeout(() => reject(new Error(`serve startup timed out: ${output}; stderr=${stderr}`)), 5_000);
    child.stdout.on('data', (chunk: Uint8Array) => {
      output += String(chunk);
      try {
        const parsed = JSON.parse(output.trim()) as { readonly url?: string };
        if (!parsed.url) return;
        clearTimeout(timeout);
        resolve({ url: parsed.url });
      } catch {
        // The CLI may print partial JSON while the process is starting.
      }
    });
    child.once('error', reject);
    child.once('exit', (code) => {
      clearTimeout(timeout);
      reject(new Error(`serve exited before startup (${String(code)}): ${output}; stderr=${stderr}`));
    });
  });
  const stop = async (): Promise<void> => {
    if (child.exitCode !== null) return;
    child.kill('SIGTERM');
    await new Promise<void>((resolve) => child.once('exit', () => resolve()));
  };
  try {
    const auth = await authenticateServe(controlRoot, workspace, launched.url);
    const created = await auth.request(`${launched.url}/api/tasks`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ title: 'Gate 25 memory closure', directive: 'prove builtin audit prompt preparation' }),
    });
    assert.equal(created.status, 201);
    const task = await created.json() as { readonly taskId: { readonly value: string } };
    await grantTaskExecution(auth, launched.url, task.taskId.value, 'gate25-memory-audit-grant');
    const started = await auth.request(`${launched.url}/api/tasks/${encodeURIComponent(task.taskId.value)}/executions`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ mode: 'fake', prompt: 'close the memory boundary' }),
    });
    assert.equal(started.status, 202);
    const operation = await started.json() as { readonly operationId: string };
    await waitFor(async () => {
      const detail = await auth.request(`${launched.url}/api/tasks/${encodeURIComponent(task.taskId.value)}`);
      const body = await detail.json() as { readonly state?: string };
      assert.equal(body.state, 'ready');
    }, 5_000);
    const journalPath = join(paths.journalRoot, 'events.jsonl');
    await waitFor(async () => {
      const journal = await readFile(journalPath, 'utf8');
      assert.match(journal, /"kind":"memory.analysis.requested"/);
      assert.match(journal, /"streamId":"memory-boundaries:task:/);
      assert.match(journal, /"completionMode":"journal-atomic"/);
      assert.match(journal, /"type":"memory-agent-state"/);
      assert.match(journal, /"disposition":"applied"/);
      assert.equal(/memory-agent-prompt-unavailable/.test(journal), false);
      assert.equal(/"type":"retry"/.test(journal), false);
    }, 5_000);
    const promptPath = join(controlRoot, 'memory-audit', 'project-memory-audit.md');
    const prompt = await readFile(promptPath, 'utf8');
    const builtinPrompt = await readFile(
      join(process.cwd(), 'packages', 'agent-templates', 'templates', 'builtin', 'memory', 'audit', 'project-memory-audit.md'),
      'utf8',
    );
    assert.equal(prompt, builtinPrompt);
    const journal = await readFile(journalPath, 'utf8');
    const promptDigest = `sha256:${createHash('sha256').update(prompt).digest('hex')}`;
    const candidateSnapshot = await readFile(join(paths.memoryRoot, 'project', 'snapshot.json'), 'utf8');
    assert.equal(candidateSnapshot.includes(promptDigest), true);
    const persistedRecords = journal.trim().split('\n').map((line) =>
      JSON.parse(line) as {
        readonly payload?: {
          readonly type?: string;
          readonly result?: {
            readonly receipt?: { readonly disposition?: string; readonly effectRefs?: readonly string[] };
            readonly cursor?: { readonly lastHandledSequence?: number };
          };
        };
      });
    const consumerCommit = persistedRecords.find((record) => record.payload?.type === 'consumer-commit');
    assert.equal(consumerCommit?.payload?.result?.receipt?.disposition, 'applied');
    assert.equal(consumerCommit?.payload?.result?.receipt?.effectRefs?.some((ref) =>
      ref.startsWith('memory-analysis-request:')), true);
    assert.equal(consumerCommit?.payload?.result?.cursor?.lastHandledSequence, 1);
    assert.equal(operation.operationId.length > 0, true);
  } finally {
    await stop();
    await rm(root, { recursive: true, force: true });
  }
});

test('CLI serve rejects an unknown configured memory audit prompt before publishing a boundary', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-cli-memory-audit-unknown-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await writeFile(join(workspace, 'AGENTS.md'), '# Gate 25 project\n', 'utf8');
  await appendFile(join(controlRoot, 'config.toml'), '\n[memory.audit]\nprompt_ref = "unknown-memory-audit"\n', 'utf8');
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  try {
    const result = await new Promise<{ readonly code: number | null; readonly stdout: string; readonly stderr: string }>((resolve, reject) => {
      const child = spawn(process.execPath, [
        cli,
        'serve',
        '--workspace',
        workspace,
        '--control-root',
        controlRoot,
        '--mode',
        'fake',
        '--port',
        '0',
      ], { cwd: process.cwd(), stdio: ['ignore', 'pipe', 'pipe'] });
      let stdout = '';
      let stderr = '';
      child.stdout.on('data', (chunk: Uint8Array) => { stdout += String(chunk); });
      child.stderr.on('data', (chunk: Uint8Array) => { stderr += String(chunk); });
      child.once('error', reject);
      child.once('exit', (code) => resolve({ code, stdout, stderr }));
    });
    assert.equal(result.code === 0, false);
    assert.equal(result.stdout, '');
    assert.match(result.stderr, /configured memory audit prompt is not a builtin resource: unknown-memory-audit/);
    await assert.rejects(
      async () => readFile(join(paths.journalRoot, 'events.jsonl'), 'utf8'),
      (error: unknown) => (error as { readonly code?: string }).code === 'ENOENT',
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('memory runtime preserves an existing configured audit prompt while keeping its digest observable', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-audit-existing-');
  await writeFile(join(workspace, 'AGENTS.md'), '# Existing audit prompt project\n', 'utf8');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const auditPromptRoot = join(paths.controlRoot, 'memory-audit');
  const auditPrompt = '# Existing custom audit prompt\n\nKeep this content.\n';
  await mkdir(auditPromptRoot, { recursive: true });
  await writeFile(join(auditPromptRoot, 'project-memory-audit.md'), auditPrompt, 'utf8');
  const configuration = await loadConfiguration(paths);
  const runtime = await openRuntime({
    controlRoot,
    workspace,
    plan: 'default',
    sessionId: 'session-existing-memory-audit',
  });
  try {
    const mainAgentId = configuration.effective.project?.defaultAgent ?? configuration.agentRoster[0]!.agentId;
    const memory = await composeMemoryRuntime({
      paths,
      configuration,
      workspaceCwd: paths.workspaceCwd,
      sessionsRoot: paths.sessionsRoot,
      runNotesRoot: paths.runNotesRoot,
      auditPromptRoot,
      auditPromptRef: 'project-memory-audit',
      autoUpdate: false,
      binding: {
        bindingRef: 'memory-runtime-existing-audit',
        projectKey: paths.projectKey,
        executionEpoch: 1,
        scope: {
          namespace: 'project',
          projectKey: paths.projectKey,
          organId: id('organ', `agent-${mainAgentId}`),
          taskId: id('task', 'session-existing-memory-audit'),
        },
        taskId: id('task', 'session-existing-memory-audit'),
        mainAgentId,
        actor: {
          actorId: 'memory-runtime-existing-audit',
          roleId: 'memory',
          permissions: ['memory.read', 'memory.propose'],
          projectKey: paths.projectKey,
        },
      },
    });
    assert.equal(await readFile(join(auditPromptRoot, 'project-memory-audit.md'), 'utf8'), auditPrompt);
    const loadedPrompt = await memory.composition.sources.readPrompt({
      projectKey: paths.projectKey,
      promptRef: 'project-memory-audit',
    });
    assert.equal(loadedPrompt.content, auditPrompt);
  } finally {
    await runtime.lock.release();
    await rm(root, { recursive: true, force: true });
  }
});

test('memory composition binds task and runtime identity to the rooted backend', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-binding-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const { composed, binding, scope, taskId } = await composeMemoryFixture({
    paths,
    workspace,
    assignmentId: 'assignment-memory-composition',
    agentRuntimeId: 'runtime-memory-composition',
    roleId: 'execution',
  });
  const recalled = await composed.coordinator.recall({
    agentRuntimeId: 'runtime-memory-composition',
    roleId: 'execution',
    taskId,
    scope: binding.scope,
    layers: ['current'],
    tokenBudget: 10,
    executionEpoch: 1,
    evidenceRequired: true,
  });
  assert.equal(recalled.status, 'ready');
  if (recalled.status !== 'ready') throw new Error('expected memory recall');
  assert.equal(recalled.value.bindingId, binding.bindingRef);
  assert.deepEqual(scope.taskId, taskId);
});

test('entry composition reports live serve plugins and rejects an incomplete host', () => {
  const snapshot = {
    state: 'ready' as const,
    pluginIds: [
      'humanagent.harness-kernel',
      'humanagent.agent-templates',
      'humanagent.fake-provider',
      'humanagent.memory',
      'humanagent.ui',
    ],
    capabilities: {
      'harness.kernel': 'humanagent.harness-kernel',
      'agent.templates': 'humanagent.agent-templates',
      'provider.execution': 'humanagent.fake-provider',
      'memory.operations': 'humanagent.memory',
      'memory.context': 'humanagent.memory',
      'ui.projection': 'humanagent.ui',
    },
    startedPluginIds: [
      'humanagent.harness-kernel',
      'humanagent.agent-templates',
      'humanagent.fake-provider',
      'humanagent.memory',
      'humanagent.ui',
    ],
  };
  const inventory = entryCompositionInventory(snapshot, 'fake');
  assert.equal(inventory.complete, true);
  assert.equal(serveCompositionComplete(snapshot, 'fake'), true);
  assert.equal(inventory.components.some((component) => component.state === 'unavailable'), false);
  assert.equal(serveCompositionComplete({ ...snapshot, startedPluginIds: snapshot.startedPluginIds.slice(0, -1) }, 'fake'), false);
});

test('serve composition contract is independent from the constructed plugin list', () => {
  const plugin = (pluginId: string, provides: readonly string[]) => ({
    manifest: {
      kind: 'humanagent.plugin' as const,
      pluginId,
      version: '1.0.0',
      apiVersion: 1,
      entry: `builtin:${pluginId}`,
      dependencies: ['humanagent.harness-kernel'],
      provides,
      consumes: ['harness.kernel'],
      permissions: [],
      digest: `builtin:${pluginId}:v1`,
    },
  });
  const complete = [
    plugin('humanagent.fake-provider', ['provider.execution']),
    plugin('humanagent.agent-templates', ['agent.templates']),
    plugin('humanagent.memory', ['memory.operations', 'memory.context']),
    plugin('humanagent.ui', ['ui.projection']),
  ];
  assert.equal(serveCompositionManifestMatches(complete, 'fake'), true);
  assert.equal(serveCompositionManifestMatches(complete.slice(1), 'fake'), false);
  assert.equal(serveCompositionManifestMatches([
    ...complete,
    plugin('humanagent.harness-kernel', ['harness.kernel']),
  ], 'fake'), false);
});

test('memory composition uses the trusted task binding ref for explicit brain memory operations', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-task-tools-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const { composed, binding } = await composeMemoryFixture({
    paths,
    workspace,
    assignmentId: 'assignment-memory-task-tools',
    agentRuntimeId: 'runtime-memory-task-tools',
    roleId: 'memory',
  });

  const view = await composed.interaction.query({
    actor: binding.actor,
    projectKey: binding.projectKey,
    namespace: 'project',
    query: 'missing',
    limit: 5,
  });
  assert.equal(view.entries.length, 0);

  const receipt = await composed.submissions.submitCandidate({
    submissionId: 'submission:memory-task-tools',
    requestId: 'request:memory-task-tools',
    operationId: id('operation', 'memory-task-tools'),
    bindingRef: binding.bindingRef,
    actor: binding.actor,
    projectKey: binding.projectKey,
    taskId: binding.taskId,
    requestedKind: 'semantic',
    candidateCategory: 'project-fact',
    contentRef: 'content:memory-task-tools',
    contentDigest: 'sha256:content-memory-task-tools',
    evidenceRefs: ['source:memory-task-tools'],
    observation: 'task-bound explicit brain memory submission',
    desiredScope: 'project',
    reason: 'regression coverage for the trusted task binding ref',
    inputDigest: 'sha256:input-memory-task-tools',
  });
  assert.equal(receipt.status, 'accepted');
  assert.equal(receipt.nextAction, 'wait-analysis');
});

test('memory composition registers interaction bindings for the interaction port', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-interaction-binding-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const interactionScopeId = 'interaction-memory-composition';
  const auditPromptRoot = join(paths.controlRoot, 'memory-audit');
  await mkdir(auditPromptRoot, { recursive: true });
  await writeFile(join(auditPromptRoot, 'audit.md'), '# Memory audit\n', 'utf8');
  await writeFile(join(workspace, 'AGENTS.md'), '# Project rules\n', 'utf8');
  await mkdir(join(workspace, 'project-memory'), { recursive: true });
  await writeFile(join(workspace, 'project-memory', 'SKILL.md'), '# Project memory\n', 'utf8');
  const actor = {
    actorId: 'interaction-memory-composition-actor',
    roleId: 'interaction' as const,
    permissions: ['memory.read'] as const,
    projectKey: paths.projectKey,
  };
  const composed = await composeMemory({
    paths,
    projectKey: paths.projectKey,
    workspaceCwd: workspace,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    localSkillRoot: workspace,
    localSkillName: 'project-memory',
    auditPromptRoot,
    auditPromptRef: 'audit',
    autoUpdate: false,
    binding: {
      bindingRef: 'memory-binding:interaction-composition',
      projectKey: paths.projectKey,
      executionEpoch: 1,
      scope: {
        namespace: 'project',
        projectKey: paths.projectKey,
        organId: id('organ', 'memory-interaction-composition'),
      },
      interactionScopeId,
      mainAgentId: 'main-agent-a',
      actor,
    },
  });

  const handle = await composed.interaction.open({
    actor,
    projectKey: paths.projectKey,
    namespace: 'project',
  });
  assert.equal(handle.readOnly, true);
  const view = await composed.interaction.query({
    actor,
    projectKey: paths.projectKey,
    namespace: 'project',
    query: 'missing',
    limit: 5,
  });
  assert.equal(view.entries.length, 0);
});

test('memory composition exposes candidate submission without hiding waiting or attention outcomes', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-submission-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const interactionScopeId = 'interaction-memory-submission';
  const auditPromptRoot = join(paths.controlRoot, 'memory-audit');
  await mkdir(auditPromptRoot, { recursive: true });
  await writeFile(join(auditPromptRoot, 'audit.md'), '# Memory audit\n', 'utf8');
  await writeFile(join(workspace, 'AGENTS.md'), '# Project rules\n', 'utf8');
  await mkdir(join(workspace, 'project-memory'), { recursive: true });
  await writeFile(join(workspace, 'project-memory', 'SKILL.md'), '# Project memory\n', 'utf8');
  const actor = {
    actorId: 'interaction-memory-submission-actor',
    roleId: 'interaction' as const,
    permissions: ['memory.propose'] as const,
    projectKey: paths.projectKey,
  };
  const composed = await composeMemory({
    paths,
    projectKey: paths.projectKey,
    workspaceCwd: workspace,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    localSkillRoot: workspace,
    localSkillName: 'project-memory',
    auditPromptRoot,
    auditPromptRef: 'audit',
    autoUpdate: false,
    binding: {
      bindingRef: 'memory-binding:interaction-submission',
      projectKey: paths.projectKey,
      executionEpoch: 1,
      scope: {
        namespace: 'project',
        projectKey: paths.projectKey,
        organId: id('organ', 'memory-interaction-submission'),
      },
      interactionScopeId,
      mainAgentId: 'main-agent-a',
      actor,
    },
  });

  const receipt = await composed.submissions.submitCandidate({
    submissionId: 'submission:memory-composition',
    requestId: 'request:memory-composition',
    operationId: id('operation', 'memory-composition'),
    bindingRef: 'memory-binding:interaction:interaction-memory-submission',
    actor,
    projectKey: paths.projectKey,
    requestedKind: 'semantic',
    candidateCategory: 'project-fact',
    contentRef: 'content:memory-composition',
    contentDigest: 'sha256:content-memory-composition',
    evidenceRefs: ['source:memory-composition'],
    observation: 'composition submission',
    desiredScope: 'project',
    reason: 'test',
    inputDigest: 'sha256:input-memory-composition',
  });
  assert.equal(receipt.status, 'accepted');
  assert.equal(receipt.nextAction, 'wait-analysis');

  await assert.rejects(
    () => composed.submissions.submitCandidate({
      submissionId: 'submission:memory-composition-denied',
      requestId: 'request:memory-composition-denied',
      operationId: id('operation', 'memory-composition-denied'),
      bindingRef: 'memory-binding:missing',
      actor,
      projectKey: paths.projectKey,
      requestedKind: 'semantic',
      candidateCategory: 'project-fact',
      contentRef: 'content:memory-composition-denied',
      contentDigest: 'sha256:content-memory-composition-denied',
      evidenceRefs: ['source:memory-composition-denied'],
      observation: 'composition submission denied',
      desiredScope: 'project',
      reason: 'test',
      inputDigest: 'sha256:input-memory-composition-denied',
    }),
    (error: unknown) => error instanceof AppLifecycleError
      && error.code === 'memory-binding-missing',
  );
});

test('runtime memory explicit submission publishes one durable analysis request and consumes it', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-explicit-submission-');
  await writeFile(join(workspace, 'AGENTS.md'), '# Explicit submission\n', 'utf8');
  const runtime = await openRuntime({
    controlRoot,
    workspace,
    plan: 'default',
    sessionId: 'session-memory-explicit-submission',
  });
  const { paths, configuration } = runtime;
  const taskId = id('task', 'session-memory-explicit-submission');
  const evidenceText = 'explicit submission evidence';
  const evidenceDigest = `sha256:${createHash('sha256').update(evidenceText).digest('hex')}`;
  const evidence: EvidenceRef = {
    evidenceId: id('evidence', 'memory-explicit-submission-evidence'),
    kind: 'operation',
    source: 'test',
    locator: 'humanagent://checkpoint/explicit-submission',
    digest: evidenceDigest,
    scope: {
      organId: id('organ', `agent-${configuration.effective.project?.defaultAgent ?? configuration.agentRoster[0]!.agentId}`),
      taskId,
      cycleId: id('cycle', 'explicit-submission-cycle'),
      operationId: id('operation', 'explicit-submission-operation'),
    },
  };
  const driver = new MemoryAnalysisDriver();
  const evidenceReads: string[] = [];
  const memory = await composeMemoryRuntime({
    paths,
    configuration,
    workspaceCwd: paths.workspaceCwd,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    auditPromptRoot: join(paths.controlRoot, 'memory-audit'),
    auditPromptRef: 'project-memory-audit',
    autoUpdate: false,
    assignmentId: 'explicit-submission-assignment',
    agentRuntimeId: 'explicit-submission-runtime',
    roleId: 'interaction',
    driverFor: () => driver,
    evidenceSource: {
      read: async ({ evidence: requested }) => {
        evidenceReads.push(`${requested.locator}:${requested.scope.taskId?.value ?? 'organ'}`);
        return {
          sourceRef: requested.locator,
          sourceDigest: requested.digest!,
          text: evidenceText,
        };
      },
    },
    binding: {
      bindingRef: 'memory-binding:explicit-submission',
      projectKey: paths.projectKey,
      executionEpoch: 1,
      scope: {
        namespace: 'project',
        projectKey: paths.projectKey,
        organId: evidence.scope.organId,
        taskId,
      },
      taskId,
      mainAgentId: 'explicit-submission-main',
      actor: {
        actorId: 'memory-agent',
        roleId: 'memory',
        permissions: ['memory.read', 'memory.propose'],
        projectKey: paths.projectKey,
      },
    },
  });

  const receipt = await memory.composition.submissions.submitCandidate({
    submissionId: 'submission:explicit',
    requestId: 'request:explicit',
    operationId: id('operation', 'explicit-submission-request'),
    bindingRef: memory.composition.bindingRef,
    actor: {
      actorId: 'main-agent',
      roleId: 'interaction',
      permissions: ['memory.read', 'memory.propose'],
      projectKey: paths.projectKey,
    },
    projectKey: paths.projectKey,
    taskId,
    requestedKind: 'semantic',
    candidateCategory: 'project-fact',
    contentRef: evidence.locator,
    contentDigest: evidence.digest!,
    evidenceRefs: [evidence.locator],
    observation: 'explicit memory submission',
    desiredScope: 'project',
    reason: 'explicit submission must trigger analysis',
    inputDigest: `sha256:${createHash('sha256').update('explicit-submission-input').digest('hex')}`,
  });
  assert.equal(receipt.status, 'accepted');

  const analysisEvents = await memory.journal.readEvents({
    streamId: `memory-boundaries:${taskId.value}`,
    afterSequence: 0,
    limit: 10,
  });
  assert.equal(analysisEvents.length, 1);
  assert.equal(analysisEvents[0]?.kind, 'memory.analysis.requested');
  assert.equal(analysisEvents[0]?.payload?.trigger, 'explicit-submission');
  assert.deepEqual(analysisEvents[0]?.evidenceRefs, [{
    evidenceId: analysisEvents[0]?.evidenceRefs[0]?.evidenceId,
    kind: 'operation',
    source: 'humanagent.app.memory-runtime',
    locator: evidence.locator,
    digest: evidence.digest,
    scope: {
      organId: evidence.scope.organId,
      taskId,
    },
  }]);
  const consumed = await memory.consume();
  assert.equal(consumed.committed.length, 1, JSON.stringify(consumed));
  assert.equal(consumed.committed[0]?.disposition, 'applied');
  assert.deepEqual(evidenceReads, [
    `${evidence.locator}:${taskId.value}`,
    `${evidence.locator}:${taskId.value}`,
    `${evidence.locator}:${taskId.value}`,
  ]);
  assert.deepEqual(driver.events.map((event) => event.split(':')[0]), [
    'start',
    'submit',
    'observe',
    'settle',
  ]);
  await runtime.lock.release();
  await rm(root, { recursive: true, force: true });
});

test('runtime memory recovers an accepted explicit submission when analysis publication fails', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-explicit-recovery-');
  await writeFile(join(workspace, 'AGENTS.md'), '# Explicit recovery\n', 'utf8');
  const runtime = await openRuntime({
    controlRoot,
    workspace,
    plan: 'default',
    sessionId: 'session-memory-explicit-recovery',
  });
  const { paths, configuration } = runtime;
  const taskId = id('task', 'session-memory-explicit-recovery');
  const contentText = 'explicit submission recovery evidence';
  const contentDigest = `sha256:${createHash('sha256').update(contentText).digest('hex')}`;
  const contentRef = 'humanagent://checkpoint/explicit-recovery';
  const organId = id('organ', `agent-${configuration.effective.project?.defaultAgent ?? configuration.agentRoster[0]!.agentId}`);
  let reads = 0;
  let concurrentBarrierReads = 0;
  let releaseConcurrentA: (() => void) | undefined;
  let releaseConcurrentB: (() => void) | undefined;
  let concurrentRaceActive = false;
  const compose = () => composeMemoryRuntime({
    paths,
    configuration,
    workspaceCwd: paths.workspaceCwd,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    auditPromptRoot: join(paths.controlRoot, 'memory-audit'),
    auditPromptRef: 'project-memory-audit',
    autoUpdate: false,
    assignmentId: 'explicit-recovery-assignment',
    agentRuntimeId: 'explicit-recovery-runtime',
    roleId: 'interaction',
    driverFor: () => new MemoryAnalysisDriver(),
    evidenceSource: {
      read: async ({ evidence: requested }) => {
        reads += 1;
        if (reads === 2) throw new Error('injected analysis publication failure');
        if (concurrentRaceActive) {
          concurrentBarrierReads += 1;
          if (concurrentBarrierReads === 1) {
            // A reads before either persists; wait until B also passed readPendingExplicitSubmissionByIdentity!
            await new Promise<void>((resolve) => { releaseConcurrentA = resolve; });
          } else if (concurrentBarrierReads === 2) {
            // B passed readPendingExplicitSubmissionByIdentity while pending file was absent; release A first so A wins link!
            releaseConcurrentA?.();
            await new Promise<void>((resolve) => { releaseConcurrentB = resolve; });
          } else if (concurrentBarrierReads === 3) {
            // A reached explicitSubmissionPublisher AFTER winning link; now release B so B hits EEXIST while A's pending file is alive!
            releaseConcurrentB?.();
            await new Promise((resolve) => setTimeout(resolve, 40));
          }
        }
        return {
          sourceRef: requested.locator,
          sourceDigest: requested.digest!,
          text: contentText,
        };
      },
    },
    binding: {
      bindingRef: 'memory-binding:explicit-recovery',
      projectKey: paths.projectKey,
      executionEpoch: 1,
      scope: {
        namespace: 'project',
        projectKey: paths.projectKey,
        organId,
        taskId,
      },
      taskId,
      mainAgentId: 'explicit-recovery-main',
      actor: {
        actorId: 'memory-agent',
        roleId: 'memory',
        permissions: ['memory.read', 'memory.propose'],
        projectKey: paths.projectKey,
      },
    },
  });
  const submission = {
    submissionId: 'submission:explicit-recovery',
    requestId: 'request:explicit-recovery',
    operationId: id('operation', 'explicit-recovery-request'),
    bindingRef: 'memory-binding:explicit-recovery',
    actor: {
      actorId: 'main-agent',
      roleId: 'interaction' as const,
      permissions: ['memory.read', 'memory.propose'] as const,
      projectKey: paths.projectKey,
    },
    projectKey: paths.projectKey,
    taskId,
    requestedKind: 'semantic' as const,
    candidateCategory: 'project-fact' as const,
    contentRef,
    contentDigest,
    evidenceRefs: [contentRef],
    observation: 'explicit submission recovery',
    desiredScope: 'project' as const,
    reason: 'prove accepted submission remains recoverable',
    inputDigest: `sha256:${createHash('sha256').update('explicit-recovery-input').digest('hex')}`,
  };

  const first = await compose();
  await assert.rejects(
    () => first.composition.submissions.submitCandidate(submission),
    (error: unknown) => error instanceof AppLifecycleError
      && error.code === 'memory-explicit-submission-publication-failed'
      && error.message.includes('durable recovery record'),
  );
  const pendingRoot = join(paths.locksRoot, 'memory-explicit-submissions');
  const pendingFiles = async (): Promise<readonly string[]> => {
    const bindingRoot = join(
      pendingRoot,
      createHash('sha256').update('memory-binding:explicit-recovery').digest('hex'),
    );
    try {
      return (await readdir(bindingRoot)).filter((entry) => entry.endsWith('.json'));
    } catch (error) {
      if ((error as { readonly code?: string }).code === 'ENOENT') return [];
      throw error;
    }
  };
  assert.equal((await pendingFiles()).length, 1);
  assert.equal((await first.journal.readEvents({
    streamId: `memory-boundaries:${taskId.value}`,
    afterSequence: 0,
    limit: 10,
  })).length, 0);

  // Conflicting submission with same submissionId must be rejected WITHOUT deleting A's durable recovery file
  await assert.rejects(
    () => first.composition.submissions.submitCandidate({
      ...submission,
      inputDigest: `sha256:${createHash('sha256').update('conflicting-submission-b').digest('hex')}`,
      observation: 'conflicting retry observation',
    }),
    (error: unknown) => error instanceof AppLifecycleError && error.code === 'memory-explicit-submission-conflict',
  );
  assert.equal((await pendingFiles()).length, 1, 'conflicting retry must preserve original pending recovery record');

  const restarted = await compose();
  assert.equal((await restarted.journal.readEvents({
    streamId: `memory-boundaries:${taskId.value}`,
    afterSequence: 0,
    limit: 10,
  })).length, 1);
  assert.equal((await pendingFiles()).length, 0);
  assert.equal((await restarted.consume()).committed.length, 1);

  // Concurrent conflicting submissions racing on absent pending record must also reject loser on EEXIST
  const racedSubmissionA = {
    ...submission,
    submissionId: 'submission-concurrent-conflict-1',
    requestId: 'request:concurrent-1',
    operationId: id('operation', 'concurrent-conflict-op-1'),
  };
  const racedSubmissionB = {
    ...racedSubmissionA,
    inputDigest: `sha256:${createHash('sha256').update('concurrent-conflicting-b').digest('hex')}`,
    observation: 'concurrent conflicting B',
  };
  concurrentRaceActive = true;
  const racedResults = await Promise.allSettled([
    restarted.composition.submissions.submitCandidate(racedSubmissionA),
    restarted.composition.submissions.submitCandidate(racedSubmissionB),
  ]);
  concurrentRaceActive = false;
  assert.equal(racedResults.filter((r) => r.status === 'fulfilled').length, 1);
  assert.equal(racedResults.filter((r) => r.status === 'rejected').length, 1);
  assert.ok(
    racedResults.some(
      (r) => r.status === 'rejected'
        && r.reason instanceof AppLifecycleError
        && (r.reason.code === 'memory-explicit-submission-recovery-conflict' || r.reason.code === 'memory-explicit-submission-conflict'),
    ),
    'concurrent conflicting submit must fail with conflict rather than overwriting or publishing mismatched intent',
  );

  await runtime.lock.release();
  await rm(root, { recursive: true, force: true });
});

test('runtime memory preserves legacy pending submission timestamp and skips duplicate publish when legacy event committed', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-legacy-pending-');
  await writeFile(join(workspace, 'AGENTS.md'), '# Legacy pending recovery\n', 'utf8');
  const runtime = await openRuntime({
    controlRoot,
    workspace,
    plan: 'default',
    sessionId: 'session-memory-legacy-pending',
  });
  const { paths, configuration } = runtime;
  const taskId = id('task', 'session-memory-legacy-pending');
  const contentText = 'legacy explicit submission recovery evidence';
  const contentDigest = `sha256:${createHash('sha256').update(contentText).digest('hex')}`;
  const contentRef = 'humanagent://checkpoint/legacy-pending';
  const organId = id('organ', `agent-${configuration.effective.project?.defaultAgent ?? configuration.agentRoster[0]!.agentId}`);
  const bindingRef = 'memory-binding:legacy-pending';
  const submissionId = 'submission-legacy-pending-1';
  const originalOccurredAt = '2026-01-15T08:09:10.000Z';
  const evidenceId = id(
    'evidence',
    `memory-submission-${createHash('sha256').update(submissionId).digest('hex')}`,
  );
  const scope = {
    namespace: 'project' as const,
    projectKey: paths.projectKey,
    organId,
    taskId,
  };
  const submission = {
    submissionId,
    requestId: 'request:legacy-pending-1',
    operationId: id('operation', 'legacy-pending-op'),
    bindingRef,
    actor: {
      actorId: 'main-agent',
      roleId: 'interaction' as const,
      permissions: ['memory.read', 'memory.propose'] as const,
      projectKey: paths.projectKey,
    },
    projectKey: paths.projectKey,
    taskId,
    requestedKind: 'semantic' as const,
    candidateCategory: 'project-fact' as const,
    contentRef,
    contentDigest,
    evidenceRefs: [contentRef],
    observation: 'legacy explicit submission recovery',
    desiredScope: 'project' as const,
    reason: 'preserve legacy occurredAt and skip duplicate legacy journal event',
    inputDigest: `sha256:${createHash('sha256').update('legacy-pending-input').digest('hex')}`,
  };

  // Seed legacy URL-encoded pending directory + file AND pre-seed the legacy unhashed messageId journal event
  const streamId = `memory-boundaries:${taskId.value}`;
  const legacyDir = join(paths.locksRoot, 'memory-explicit-submissions', encodeURIComponent(bindingRef));
  const hashedDir = join(paths.locksRoot, 'memory-explicit-submissions', createHash('sha256').update(bindingRef).digest('hex'));
  await mkdir(legacyDir, { recursive: true });
  await writeFile(
    join(legacyDir, `${encodeURIComponent(submissionId)}.json`),
    `${JSON.stringify({
      schemaVersion: 1,
      submissionId,
      bindingRef,
      consumerKey: bindingRef,
      streamId,
      scope,
      occurredAt: originalOccurredAt,
      executionEpoch: 1,
      submission,
    }, null, 2)}\n`,
    'utf8',
  );

  // Also pre-seed the legacy unhashed messageId journal event to confirm replay skips duplicate event
  const eventJournal = createJsonlEventJournal({ filePath: join(paths.journalRoot, 'events.jsonl') });
  const legacyEvent = createMemoryAnalysisRequestedEvent({
    messageId: `memory-submission-${submissionId}`,
    streamId,
    scope,
    occurredAt: originalOccurredAt,
    summary: submission.observation,
    evidenceRefs: [{
      evidenceId,
      kind: 'operation',
      source: 'memory-explicit-submission',
      locator: contentRef,
      digest: contentDigest,
      scope,
    }],
    executionEpoch: 1,
    trigger: 'explicit-submission',
    requestedKind: submission.requestedKind,
    candidateCategory: submission.candidateCategory,
  });
  await eventJournal.appendEvent({
    publisherId: 'memory-agent:legacy-seed',
    event: legacyEvent,
  });

  // Also seed a second legacy pending file without a journal event so recovery publishes with preserved occurredAt
  const preserveSubmissionId = 'submission-legacy-preserve-ts-2';
  await writeFile(
    join(legacyDir, `${encodeURIComponent(preserveSubmissionId)}.json`),
    `${JSON.stringify({
      schemaVersion: 1,
      submissionId: preserveSubmissionId,
      bindingRef,
      consumerKey: bindingRef,
      streamId,
      scope,
      occurredAt: originalOccurredAt,
      executionEpoch: 1,
      submission: {
        ...submission,
        submissionId: preserveSubmissionId,
        requestId: 'request:legacy-pending-2',
        operationId: id('operation', 'legacy-pending-op-2'),
        observation: 'legacy explicit submission preserve timestamp',
      },
    }, null, 2)}\n`,
    'utf8',
  );

  const recovered = await composeMemoryRuntime({
    paths,
    configuration,
    workspaceCwd: paths.workspaceCwd,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    auditPromptRoot: join(paths.controlRoot, 'memory-audit'),
    auditPromptRef: 'project-memory-audit',
    autoUpdate: false,
    assignmentId: 'legacy-pending-assignment',
    agentRuntimeId: 'legacy-pending-runtime',
    roleId: 'interaction',
    driverFor: () => new MemoryAnalysisDriver(),
    evidenceSource: {
      read: async ({ evidence: requested }) => ({
        sourceRef: requested.locator,
        sourceDigest: requested.digest!,
        text: contentText,
      }),
    },
    binding: {
      bindingRef,
      projectKey: paths.projectKey,
      executionEpoch: 1,
      scope,
      taskId,
      mainAgentId: 'legacy-pending-main',
      actor: {
        actorId: 'memory-agent',
        roleId: 'memory',
        permissions: ['memory.read', 'memory.propose'],
        projectKey: paths.projectKey,
      },
    },
  });

  const events = await recovered.journal.readEvents({
    streamId,
    afterSequence: 0,
    limit: 10,
  });
  assert.equal(events.length, 2, 'legacy committed event skips duplicate while recovered un-published legacy pending preserves occurredAt');
  assert.equal(events[0]?.messageId, `memory-submission-${submissionId}`);
  assert.equal(events[0]?.occurredAt, originalOccurredAt);
  assert.equal(
    events[1]?.messageId,
    `memory-submission-${createHash('sha256').update(preserveSubmissionId).digest('hex')}`,
  );
  assert.equal(events[1]?.occurredAt, originalOccurredAt);
  const hashedFiles = await readdir(hashedDir).catch(() => []);
  const legacyFiles = await readdir(legacyDir).catch(() => []);
  assert.equal(hashedFiles.length, 0);
  assert.equal(legacyFiles.length, 0);

  await runtime.lock.release();

  // Upgrade case: legacy pending submission carrying pre-upgrade unhashed `checkpoint:<id>` digest
  // must recover cleanly when read by the real sha256 checkpoint evidence reader.
  const legacyCheckpointScope = {
    organId,
    taskId,
    cycleId: id('cycle', 'legacy-pending-ckpt-cycle-1'),
    operationId: id('operation', 'legacy-pending-ckpt-op-1'),
  };
  const legacyRecRef: EvidenceRef = {
    evidenceId: id('evidence', 'legacy-pending-ckpt-rec-1'),
    kind: 'operation',
    source: 'test',
    locator: 'op/legacy-ckpt-1',
    scope: legacyCheckpointScope,
  };
  const legacyCheckpoint: Checkpoint = {
    id: id('checkpoint', 'legacy-pending-ckpt-1'),
    scope: legacyCheckpointScope,
    cycleId: legacyCheckpointScope.cycleId!,
    seq: 1,
    previousCheckpointId: null,
    directiveRevision: 1,
    executionEpoch: 1,
    outcome: 'succeeded',
    summary: 'legacy checkpoint evidence summary',
    recoveryStateRef: legacyRecRef,
    evidenceRefs: [legacyRecRef],
    next: { kind: 'continue', ref: 'done' },
  };
  const ckptJournal = new JsonlOrganJournal(join(paths.journalRoot, 'checkpoints.jsonl'));
  const committedLegacyCkpt = await ckptJournal.append({
    commitId: `legacy-pending-ckpt-commit-1`,
    kind: 'checkpoint',
    scope: legacyCheckpointScope,
    checkpoint: legacyCheckpoint,
  });
  const legacyDigestSubId = 'submission-legacy-ckpt-digest-3';
  const legacyDigestRef = `humanagent://checkpoint/${legacyCheckpoint.id.value}`;
  const legacyReceiptSubId = 'submission-legacy-receipt-ckpt-digest-4';
  const legacyReceiptRef = `humanagent://checkpoint-receipt/${committedLegacyCkpt.seq}/${legacyCheckpoint.id.value}`;
  await mkdir(legacyDir, { recursive: true });
  await writeFile(
    join(legacyDir, `${encodeURIComponent(legacyDigestSubId)}.json`),
    `${JSON.stringify({
      schemaVersion: 1,
      submissionId: legacyDigestSubId,
      bindingRef,
      consumerKey: bindingRef,
      streamId,
      scope,
      occurredAt: originalOccurredAt,
      executionEpoch: 1,
      submission: {
        ...submission,
        submissionId: legacyDigestSubId,
        requestId: 'request:legacy-pending-3',
        operationId: id('operation', 'legacy-pending-op-3'),
        contentRef: legacyDigestRef,
        contentDigest: `checkpoint:${legacyCheckpoint.id.value}`,
        evidenceRefs: [legacyDigestRef],
        observation: 'legacy unhashed checkpoint digest recovery',
      },
    }, null, 2)}\n`,
    'utf8',
  );
  await writeFile(
    join(legacyDir, `${encodeURIComponent(legacyReceiptSubId)}.json`),
    `${JSON.stringify({
      schemaVersion: 1,
      submissionId: legacyReceiptSubId,
      bindingRef,
      consumerKey: bindingRef,
      streamId,
      scope,
      occurredAt: originalOccurredAt,
      executionEpoch: 1,
      submission: {
        ...submission,
        submissionId: legacyReceiptSubId,
        requestId: 'request:legacy-pending-4',
        operationId: id('operation', 'legacy-pending-op-4'),
        contentRef: legacyReceiptRef,
        contentDigest: `checkpoint:${legacyCheckpoint.id.value}`,
        evidenceRefs: [legacyReceiptRef],
        observation: 'legacy receipt-qualified checkpoint digest recovery',
      },
    }, null, 2)}\n`,
    'utf8',
  );
  const recoveredRealCkpt = await composeMemoryRuntime({
    paths,
    configuration,
    workspaceCwd: paths.workspaceCwd,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    auditPromptRoot: join(paths.controlRoot, 'memory-audit'),
    auditPromptRef: 'project-memory-audit',
    autoUpdate: false,
    assignmentId: 'legacy-pending-ckpt-assignment',
    agentRuntimeId: 'legacy-pending-ckpt-runtime',
    roleId: 'interaction',
    driverFor: () => new MemoryAnalysisDriver(),
    binding: {
      bindingRef,
      projectKey: paths.projectKey,
      executionEpoch: 1,
      scope,
      taskId,
      mainAgentId: 'legacy-pending-main',
      actor: {
        actorId: 'memory-agent',
        roleId: 'memory',
        permissions: ['memory.read', 'memory.propose'],
        projectKey: paths.projectKey,
      },
    },
  });
  const eventsAfterRealCkpt = await recoveredRealCkpt.journal.readEvents({
    streamId,
    afterSequence: 0,
    limit: 10,
  });
  const ckptRecoveredEvent = eventsAfterRealCkpt.find(
    (event) => event.messageId === `memory-submission-${createHash('sha256').update(legacyDigestSubId).digest('hex')}`,
  );
  assert.ok(ckptRecoveredEvent, 'legacy pending submission with pre-upgrade checkpoint:<id> digest recovers cleanly');
  if (!ckptRecoveredEvent) throw new Error('missing recovered checkpoint event');
  assert.equal(ckptRecoveredEvent.evidenceRefs[0]?.digest, checkpointEvidenceDigest(legacyCheckpoint));
  const receiptRecoveredEvent = eventsAfterRealCkpt.find(
    (event) => event.messageId === `memory-submission-${createHash('sha256').update(legacyReceiptSubId).digest('hex')}`,
  );
  assert.ok(receiptRecoveredEvent, 'receipt-qualified legacy pending submission with checkpoint:<id> digest recovers cleanly');
  if (!receiptRecoveredEvent) throw new Error('missing recovered receipt-qualified checkpoint event');
  assert.equal(receiptRecoveredEvent.evidenceRefs[0]?.digest, checkpointEvidenceDigest(legacyCheckpoint));
  assert.deepEqual(await readdir(legacyDir).catch(() => []), []);

  await rm(root, { recursive: true, force: true });
});

test('runtime memory rejects explicit submission evidence without a verifiable digest', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-explicit-evidence-');
  await writeFile(join(workspace, 'AGENTS.md'), '# Explicit evidence\n', 'utf8');
  const runtime = await openRuntime({
    controlRoot,
    workspace,
    plan: 'default',
    sessionId: 'session-memory-explicit-evidence',
  });
  const { paths, configuration } = runtime;
  const taskId = id('task', 'session-memory-explicit-evidence');
  const contentText = 'explicit submission content';
  const contentDigest = `sha256:${createHash('sha256').update(contentText).digest('hex')}`;
  const organId = id('organ', `agent-${configuration.effective.project?.defaultAgent ?? configuration.agentRoster[0]!.agentId}`);
  const interactionScopeId = 'interaction-memory-explicit-evidence';
  const memory = await composeMemoryRuntime({
    paths,
    configuration,
    workspaceCwd: paths.workspaceCwd,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    auditPromptRoot: join(paths.controlRoot, 'memory-audit'),
    auditPromptRef: 'project-memory-audit',
    autoUpdate: false,
    evidenceSource: {
      read: async ({ evidence: requested }) => ({
        sourceRef: requested.locator,
        sourceDigest: requested.digest!,
        text: contentText,
      }),
    },
    binding: {
      bindingRef: 'memory-binding:explicit-evidence',
      projectKey: paths.projectKey,
      executionEpoch: 1,
      scope: {
        namespace: 'project',
        projectKey: paths.projectKey,
        organId,
      },
      interactionScopeId,
      mainAgentId: 'explicit-evidence-main',
      actor: {
        actorId: 'memory-agent',
        roleId: 'memory',
        permissions: ['memory.read', 'memory.propose'],
        projectKey: paths.projectKey,
      },
    },
  });

  await assert.rejects(
    () => memory.composition.submissions.submitCandidate({
      submissionId: 'submission:explicit-evidence',
      requestId: 'request:explicit-evidence',
      operationId: id('operation', 'explicit-evidence-request'),
      bindingRef: memory.composition.bindingRef,
      actor: {
        actorId: 'main-agent',
        roleId: 'interaction',
        permissions: ['memory.read', 'memory.propose'],
        projectKey: paths.projectKey,
      },
      projectKey: paths.projectKey,
      taskId,
      requestedKind: 'semantic',
      candidateCategory: 'project-fact',
      contentRef: 'humanagent://checkpoint/explicit-content',
      contentDigest,
      evidenceRefs: ['journal://unverifiable/evidence'],
      observation: 'explicit evidence submission',
      desiredScope: 'project',
      reason: 'unverifiable evidence must not be dropped',
      inputDigest: `sha256:${createHash('sha256').update('explicit-evidence-input').digest('hex')}`,
    }),
    (error: unknown) => error instanceof AppLifecycleError
      && error.code === 'memory-explicit-submission-evidence-unsupported',
  );
  const events = await memory.journal.readEvents({
    streamId: `memory-boundaries:${taskId.value}`,
    afterSequence: 0,
    limit: 10,
  });
  assert.equal(events.length, 0);
  await runtime.lock.release();
  await rm(root, { recursive: true, force: true });
});

test('memory composition rejects partial runtime bindings explicitly', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-binding-partial-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await assert.rejects(
    () => composeMemoryFixture({
      paths,
      workspace,
      assignmentId: 'assignment-memory-partial',
      agentRuntimeId: 'runtime-memory-partial',
    }),
    (error: unknown) => error instanceof AppLifecycleError
      && error.code === 'memory-binding-incomplete'
      && error.ownerId === 'humanagent.app.memory-composition',
  );
});

test('memory composition rejects mixed task and interaction bindings before registering coordinator state', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-binding-mixed-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await assert.rejects(
    () => composeMemoryFixture({
      paths,
      workspace,
      assignmentId: 'assignment-memory-mixed',
      interactionScopeId: 'interaction-memory-mixed',
    }),
    (error: unknown) => error instanceof AppLifecycleError
      && error.code === 'memory-binding-invalid'
      && error.ownerId === 'humanagent.app.memory-composition',
  );
});

test('memory composition rejects project identity mismatch before opening persistence', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-project-mismatch-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await assert.rejects(
    () => composeMemoryFixture({
      paths,
      workspace,
      projectKey: 'other-project',
    }),
    (error: unknown) => error instanceof AppLifecycleError
      && error.code === 'memory-project-mismatch'
      && error.ownerId === 'humanagent.app.memory-composition',
  );
});

test('memory composition ingests typed evidence before admitting analysis', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-admission-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const evidenceText = 'typed memory composition evidence';
  const { composed, binding, scope } = await composeMemoryFixture({
    paths,
    workspace,
    evidenceSource: {
      read: async ({ evidence }) => ({
        sourceRef: evidence.locator,
        sourceDigest: evidence.digest!,
        text: evidenceText,
      }),
    },
  });
  const evidence: EvidenceRef = {
    evidenceId: id('evidence', 'memory-composition-evidence'),
    kind: 'operation',
    source: 'test',
    locator: 'journal://memory-composition/evidence',
    digest: `sha256:${createHash('sha256').update(evidenceText).digest('hex')}`,
    scope,
  };
  const event = {
    ...createMemoryAnalysisRequestedEvent({
      messageId: 'memory-composition-message',
      streamId: 'memory-composition-stream',
      scope,
      occurredAt: '2026-09-17T00:00:00.000Z',
      summary: 'memory composition analysis',
      evidenceRefs: [evidence],
      executionEpoch: 1,
      trigger: 'completion',
      candidateCategory: 'project-fact',
    }),
    publisherId: 'memory-composition-publisher',
    sequence: 1,
    committedAt: '2026-09-17T00:00:00.000Z',
  };
  const requestOutcome = memoryAnalysisRequestFromEvent(event, binding);
  assert.equal(requestOutcome.status, 'ready');
  if (requestOutcome.status !== 'ready') throw new Error('expected memory analysis request');
  const admitted = await composed.admission.admit({ request: requestOutcome.value, event });
  assert.equal(admitted.status, 'ready', admitted.status === 'attention' ? admitted.issue.message : '');
  assert.equal(await composed.backend.inspect({ sourceRef: evidence.locator }).then((source) => source.sourceDigest), evidence.digest);
});

test('memory composition returns attention when evidence is missing or drifted', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-evidence-attention-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const { composed, binding, scope } = await composeMemoryFixture({ paths, workspace });
  const evidence: EvidenceRef = {
    evidenceId: id('evidence', 'memory-composition-missing-evidence'),
    kind: 'operation',
    source: 'test',
    locator: 'journal://memory-composition/missing-evidence',
    digest: 'sha256:memory-composition-missing-evidence',
    scope,
  };
  const event = {
    ...createMemoryAnalysisRequestedEvent({
      messageId: 'memory-composition-missing-message',
      streamId: 'memory-composition-missing-stream',
      scope,
      occurredAt: '2026-09-17T00:00:00.000Z',
      summary: 'memory composition missing evidence',
      evidenceRefs: [evidence],
      executionEpoch: 1,
      trigger: 'completion',
      candidateCategory: 'project-fact',
    }),
    publisherId: 'memory-composition-publisher',
    sequence: 1,
    committedAt: '2026-09-17T00:00:00.000Z',
  };
  const requestOutcome = memoryAnalysisRequestFromEvent(event, binding);
  assert.equal(requestOutcome.status, 'ready');
  if (requestOutcome.status !== 'ready') throw new Error('expected memory analysis request');
  const admitted = await composed.admission.admit({ request: requestOutcome.value, event });
  assert.equal(admitted.status, 'attention');
  if (admitted.status !== 'attention') throw new Error('expected attention');
  assert.equal(admitted.issue.code, 'memory-agent-source-invalid');

  const driftedEvidenceText = 'drifted memory composition evidence';
  const driftedEvidenceDigest = `sha256:${createHash('sha256').update(driftedEvidenceText).digest('hex')}`;
  const drifted = await composeMemoryFixture({
    paths,
    workspace,
    evidenceSource: {
      read: async ({ evidence }) => ({
        sourceRef: evidence.locator,
        sourceDigest: driftedEvidenceDigest,
        text: 'different evidence text',
      }),
    },
  });
  const driftedEvent = {
    ...event,
    messageId: 'memory-composition-drifted-message',
    evidenceRefs: [{
      ...event.evidenceRefs[0],
      digest: driftedEvidenceDigest,
    }],
  };
  const driftedRequest = memoryAnalysisRequestFromEvent(driftedEvent, drifted.binding);
  assert.equal(driftedRequest.status, 'ready');
  if (driftedRequest.status !== 'ready') throw new Error('expected drifted memory analysis request');
  const driftedAdmission = await drifted.composed.admission.admit({ request: driftedRequest.value, event: driftedEvent });
  assert.equal(driftedAdmission.status, 'attention');
  if (driftedAdmission.status !== 'attention') throw new Error('expected drifted evidence attention');
  assert.equal(driftedAdmission.issue.code, 'memory-agent-source-invalid');
});

test('project source updates require a typed patch reader', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-patch-reader-');
  const current = {
    projectKey: 'project-a',
    target: 'project-agents' as const,
    content: 'current',
    sourceRef: 'project://project-a/AGENTS.md',
    canonicalRef: 'project://project-a/AGENTS.md',
    revision: 'sha256:current',
    digest: `sha256:${createHash('sha256').update('current').digest('hex')}`,
    loadedAt: '2026-09-17T00:00:00.000Z',
  };
  const owner = createProjectSourceUpdateOwner({
    workspaceCwd: workspace,
    localSkillRoot: workspace,
    localSkillName: 'project-memory',
    projectKey: 'project-a',
    locksRoot: join(controlRoot, 'locks'),
  });
  await assert.rejects(
    () => owner.apply({
      current,
      auto: true,
      proposal: {
        target: 'project-agents',
        sourceRef: current.sourceRef,
        expectedRevision: current.revision,
        expectedDigest: current.digest,
        patchRef: 'typed://patch',
        patchDigest: 'sha256:patch',
        evidenceRefs: [],
        ownerRef: 'project-owner',
      },
    }),
    (error: unknown) => error instanceof AppLifecycleError && error.code === 'memory-update-unavailable',
  );
});

test('project source auto updates require a durable publisher', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-publisher-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await writeFile(join(workspace, 'AGENTS.md'), '# Project\n', 'utf8');
  const auditPromptRoot = join(paths.controlRoot, 'memory-audit');
  await mkdir(auditPromptRoot, { recursive: true });
  await writeFile(join(auditPromptRoot, 'project-memory-audit.md'), '# Audit\n', 'utf8');
  const configuration = await loadConfiguration(paths);
  await assert.rejects(
    () => composeMemory({
      paths,
      projectKey: paths.projectKey,
      workspaceCwd: paths.workspaceCwd,
      sessionsRoot: paths.sessionsRoot,
      runNotesRoot: paths.runNotesRoot,
      auditPromptRoot,
      auditPromptRef: 'project-memory-audit',
      autoUpdate: true,
      binding: {
        bindingRef: 'memory-binding:publisher-required',
        projectKey: paths.projectKey,
        executionEpoch: 1,
        scope: {
          namespace: 'project',
          projectKey: paths.projectKey,
          organId: id('organ', 'memory-publisher-required'),
        },
        interactionScopeId: `runtime:${paths.projectKey}`,
        mainAgentId: 'main-agent-a',
        actor: {
          actorId: 'memory-agent',
          roleId: 'memory',
          permissions: ['memory.read', 'memory.propose'],
          projectKey: paths.projectKey,
        },
      },
    }),
    (error: unknown) => error instanceof AppLifecycleError && error.code === 'memory-update-publication-unavailable',
  );
});

test('memory runtime applies immutable project patches and publishes a durable update fact', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-auto-update-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const original = '# Original project rules\n';
  const next = memoryEntryContent(original, 'project-fact');
  await writeFile(join(workspace, 'AGENTS.md'), original, 'utf8');
  const auditPromptRoot = join(paths.controlRoot, 'memory-audit');
  await mkdir(auditPromptRoot, { recursive: true });
  await writeFile(join(auditPromptRoot, 'project-memory-audit.md'), '# Audit\n', 'utf8');
  const patchRef = 'project-agents-next';
  const patchDigest = await writeMemoryEntryPatchArtifact(paths.artifactsRoot, patchRef, 'project-agents');
  const configuration = await loadConfiguration(paths);
  const scope = {
    namespace: 'project' as const,
    projectKey: paths.projectKey,
    organId: id('organ', 'memory-auto-update'),
  };
  const runtime = await composeMemoryRuntime({
    paths,
    configuration,
    workspaceCwd: paths.workspaceCwd,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    auditPromptRoot,
    auditPromptRef: 'project-memory-audit',
    autoUpdate: true,
    binding: {
      bindingRef: 'memory-binding:auto-update',
      projectKey: paths.projectKey,
      executionEpoch: 3,
      scope,
      interactionScopeId: `runtime:${paths.projectKey}`,
      mainAgentId: 'main-agent-a',
      actor: {
        actorId: 'memory-agent',
        roleId: 'memory',
        permissions: ['memory.read', 'memory.propose'],
        projectKey: paths.projectKey,
      },
    },
  });
  const current = await runtime.composition.sources.readProject({
    projectKey: paths.projectKey,
    target: 'project-agents',
  });
  const applied = await runtime.composition.agent.applyProjectUpdate({
    projectKey: paths.projectKey,
    proposal: {
      target: 'project-agents',
      sourceRef: current.sourceRef,
      expectedRevision: current.revision,
      expectedDigest: current.digest,
      patchRef,
      patchDigest,
      evidenceRefs: ['journal://project-a/evidence'],
      ownerRef: 'project-rule-owner',
    },
  });
  assert.equal(applied.status, 'ready');
  if (applied.status !== 'ready') throw new Error('expected automatic source update');
  assert.equal(applied.value.updated, true);
  assert.equal(await readFile(join(workspace, 'AGENTS.md'), 'utf8'), next);
  const events = await runtime.journal.readEvents({
    streamId: `memory-project-source-updates:${paths.projectKey}`,
    afterSequence: 0,
    limit: 10,
  });
  assert.equal(events.length, 1);
  assert.equal(events[0]?.kind, 'memory.project-source.updated');
  assert.equal(events[0]?.payload?.patchDigest, patchDigest);
});

test('memory runtime recovers a committed source update when its durable fact was not published', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-auto-update-recovery-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const original = '# Original project rules\n';
  const next = '# Updated project rules\n';
  await writeFile(join(workspace, 'AGENTS.md'), original, 'utf8');
  const auditPromptRoot = join(paths.controlRoot, 'memory-audit');
  await mkdir(auditPromptRoot, { recursive: true });
  await writeFile(join(auditPromptRoot, 'project-memory-audit.md'), '# Audit\n', 'utf8');
  const patchRef = 'project-agents-recovery';
  const patchDigest = await writeProjectPatchArtifact(paths.artifactsRoot, patchRef, 'project-agents', next);
  const configuration = await loadConfiguration(paths);
  const legacyScope = {
    kind: 'organ' as const,
    organId: id('organ', 'memory-auto-update-recovery'),
  };
  const scope = {
    namespace: 'project' as const,
    projectKey: paths.projectKey,
    organId: legacyScope.organId,
  };
  const owner = createProjectSourceUpdateOwner({
    workspaceCwd: paths.workspaceCwd,
    projectKey: paths.projectKey,
    locksRoot: paths.locksRoot,
    patchReader: {
      read: async () => ({ content: next }),
    },
    projectSourceUpdatePublisher: {
      publish: async () => { throw new Error('journal unavailable'); },
    },
    sourceScope: legacyScope,
    executionEpoch: 1,
  });
  const current = {
    projectKey: paths.projectKey,
    target: 'project-agents' as const,
    content: original,
    sourceRef: `project://${paths.projectKey}/AGENTS.md`,
    canonicalRef: `project://${paths.projectKey}/AGENTS.md`,
    revision: `sha256:${createHash('sha256').update(original).digest('hex')}`,
    digest: `sha256:${createHash('sha256').update(original).digest('hex')}`,
    loadedAt: '2026-09-19T00:00:00.000Z',
  };
  const proposal = {
    target: 'project-agents' as const,
    sourceRef: current.sourceRef,
    expectedRevision: current.revision,
    expectedDigest: current.digest,
    patchRef,
    patchDigest,
    evidenceRefs: ['journal://project-a/evidence'],
    ownerRef: 'project-rule-owner',
  };
  await assert.rejects(
    () => owner.apply({ current, proposal, auto: true }),
    (error: unknown) => error instanceof AppLifecycleError && error.code === 'memory-update-publication-failed',
  );
  assert.equal(await readFile(join(workspace, 'AGENTS.md'), 'utf8'), next);

  const runtime = await composeMemoryRuntime({
    paths,
    configuration,
    workspaceCwd: paths.workspaceCwd,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    auditPromptRoot,
    auditPromptRef: 'project-memory-audit',
    autoUpdate: true,
    binding: {
      bindingRef: 'memory-binding:auto-update-recovery',
      projectKey: paths.projectKey,
      executionEpoch: 1,
      scope,
      interactionScopeId: `runtime:${paths.projectKey}`,
      mainAgentId: 'main-agent-a',
      actor: {
        actorId: 'memory-agent',
        roleId: 'memory',
        permissions: ['memory.read', 'memory.propose'],
        projectKey: paths.projectKey,
      },
    },
  });
  const events = await runtime.journal.readEvents({
    streamId: `memory-project-source-updates:${paths.projectKey}`,
    afterSequence: 0,
    limit: 10,
  });
  assert.equal(events.length, 1);
  assert.equal(events[0]?.payload?.patchDigest, patchDigest);
  await assert.rejects(
    () => readFile(join(paths.locksRoot, 'memory-project-source-update.pending.json'), 'utf8'),
    (error: unknown) => (error as { readonly code?: string }).code === 'ENOENT',
  );
});

test('memory runtime rejects missing or drifted immutable project patches', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-auto-update-invalid-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const original = '# Original project rules\n';
  await writeFile(join(workspace, 'AGENTS.md'), original, 'utf8');
  const auditPromptRoot = join(paths.controlRoot, 'memory-audit');
  await mkdir(auditPromptRoot, { recursive: true });
  await writeFile(join(auditPromptRoot, 'project-memory-audit.md'), '# Audit\n', 'utf8');
  const configuration = await loadConfiguration(paths);
  const runtime = await composeMemoryRuntime({
    paths,
    configuration,
    workspaceCwd: paths.workspaceCwd,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    auditPromptRoot,
    auditPromptRef: 'project-memory-audit',
    autoUpdate: true,
    binding: {
      bindingRef: 'memory-binding:auto-update-invalid',
      projectKey: paths.projectKey,
      executionEpoch: 1,
      scope: {
        namespace: 'project',
        projectKey: paths.projectKey,
        organId: id('organ', 'memory-auto-update-invalid'),
      },
      interactionScopeId: `runtime:${paths.projectKey}`,
      mainAgentId: 'main-agent-a',
      actor: {
        actorId: 'memory-agent',
        roleId: 'memory',
        permissions: ['memory.read', 'memory.propose'],
        projectKey: paths.projectKey,
      },
    },
  });
  const current = await runtime.composition.sources.readProject({
    projectKey: paths.projectKey,
    target: 'project-agents',
  });
  const proposal = {
    target: 'project-agents' as const,
    sourceRef: current.sourceRef,
    expectedRevision: current.revision,
    expectedDigest: current.digest,
    patchRef: 'missing-project-patch',
    patchDigest: `sha256:${'c'.repeat(64)}`,
    evidenceRefs: ['journal://project-a/evidence'],
    ownerRef: 'project-rule-owner',
  };
  const missing = await runtime.composition.agent.applyProjectUpdate({
    projectKey: paths.projectKey,
    proposal,
  });
  assert.equal(missing.status, 'attention');
  assert.equal(missing.status === 'attention' && missing.issue.code, 'memory-agent-update-validation-failed');

  await writeProjectPatchArtifact(paths.artifactsRoot, proposal.patchRef, 'project-agents', '# Different patch\n');
  const drifted = await runtime.composition.agent.applyProjectUpdate({
    projectKey: paths.projectKey,
    proposal,
  });
  assert.equal(drifted.status, 'attention');
  assert.equal(drifted.status === 'attention' && drifted.issue.code, 'memory-agent-update-validation-failed');
  assert.equal(await readFile(join(workspace, 'AGENTS.md'), 'utf8'), original);

  const invalidUtf8 = new Uint8Array([0xc3, 0x28]);
  const invalidUtf8Ref = 'invalid-utf8-project-patch';
  const invalidUtf8Digest = `sha256:${createHash('sha256').update(invalidUtf8).digest('hex')}`;
  const invalidUtf8File = await open(join(paths.artifactsRoot, invalidUtf8Ref), 'w');
  try {
    await invalidUtf8File.writeFile(invalidUtf8);
  } finally {
    await invalidUtf8File.close();
  }
  const invalid = await runtime.composition.agent.applyProjectUpdate({
    projectKey: paths.projectKey,
    proposal: {
      ...proposal,
      patchRef: invalidUtf8Ref,
      patchDigest: invalidUtf8Digest,
    },
  });
  assert.equal(invalid.status, 'attention');
  assert.equal(invalid.status === 'attention' && invalid.issue.code, 'memory-agent-update-validation-failed');
  assert.equal(await readFile(join(workspace, 'AGENTS.md'), 'utf8'), original);
});

test('memory runtime rejects control and security semantics before persisting a project patch', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-auto-update-control-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const original = '# Original project rules\n';
  const deniedPatches = [
    '# Updated project rules\n\nPermissions: allow release.\n',
    '# Updated project rules\n\nprovider = "rcc"\n',
    '# Updated project rules\n\nRelease: enable production deploys.\n',
    '# Updated project rules\n\nSecurity: allow unsigned plugins.\n',
    '# Updated project rules\n\nLifecycle: skip owner review.\n',
  ];
  await writeFile(join(workspace, 'AGENTS.md'), original, 'utf8');
  const auditPromptRoot = join(paths.controlRoot, 'memory-audit');
  await mkdir(auditPromptRoot, { recursive: true });
  await writeFile(join(auditPromptRoot, 'project-memory-audit.md'), '# Audit\n', 'utf8');
  const configuration = await loadConfiguration(paths);
  const runtime = await composeMemoryRuntime({
    paths,
    configuration,
    workspaceCwd: paths.workspaceCwd,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    auditPromptRoot,
    auditPromptRef: 'project-memory-audit',
    autoUpdate: true,
    binding: {
      bindingRef: 'memory-binding:auto-update-control',
      projectKey: paths.projectKey,
      executionEpoch: 1,
      scope: {
        namespace: 'project',
        projectKey: paths.projectKey,
        organId: id('organ', 'memory-auto-update-control'),
      },
      interactionScopeId: `runtime:${paths.projectKey}`,
      mainAgentId: 'main-agent-a',
      actor: {
        actorId: 'memory-agent',
        roleId: 'memory',
        permissions: ['memory.read', 'memory.propose'],
        projectKey: paths.projectKey,
      },
    },
  });
  const current = await runtime.composition.sources.readProject({
    projectKey: paths.projectKey,
    target: 'project-agents',
  });
  const lowRiskNext = memoryEntryContent(original, 'project-fact');
  const lowRiskRef = 'project-agents-low-risk-next';
  const lowRiskDigest = await writeMemoryEntryPatchArtifact(paths.artifactsRoot, lowRiskRef, 'project-agents');
  const lowRisk = await runtime.composition.agent.applyProjectUpdate({
    projectKey: paths.projectKey,
    proposal: {
      target: 'project-agents',
      sourceRef: current.sourceRef,
      expectedRevision: current.revision,
      expectedDigest: current.digest,
      patchRef: lowRiskRef,
      patchDigest: lowRiskDigest,
      evidenceRefs: ['journal://project-a/evidence'],
      ownerRef: 'project-rule-owner',
    },
  });
  assert.equal(lowRisk.status, 'ready');
  assert.equal(lowRisk.status === 'ready' && lowRisk.value.updated, true);
  assert.equal(await readFile(join(workspace, 'AGENTS.md'), 'utf8'), lowRiskNext);

  const reset = await runtime.composition.sources.readProject({
    projectKey: paths.projectKey,
    target: 'project-agents',
  });
  const ownershipNext = '# Project rules\n\nOnly the designated owner may merge to main.\n';
  const ownershipRef = 'project-agents-ownership-next';
  const ownershipDigest = await writeProjectPatchArtifact(
    paths.artifactsRoot,
    ownershipRef,
    'project-agents',
    ownershipNext,
    'project-experience',
  );
  const ownershipRejected = await runtime.composition.agent.applyProjectUpdate({
    projectKey: paths.projectKey,
    proposal: {
      target: 'project-agents',
      sourceRef: reset.sourceRef,
      expectedRevision: reset.revision,
      expectedDigest: reset.digest,
      patchRef: ownershipRef,
      patchDigest: ownershipDigest,
      evidenceRefs: ['journal://project-a/evidence'],
      ownerRef: 'project-rule-owner',
    },
  });
  assert.equal(ownershipRejected.status, 'attention');
  assert.equal(ownershipRejected.status === 'attention' && ownershipRejected.issue.code, 'memory-agent-update-validation-failed');
  assert.equal(await readFile(join(workspace, 'AGENTS.md'), 'utf8'), lowRiskNext);
  await assert.rejects(
    () => readFile(join(paths.locksRoot, 'memory-project-source-update.pending.json'), 'utf8'),
    (error: unknown) => (error as { readonly code?: string }).code === 'ENOENT',
  );

  for (const [index, next] of deniedPatches.entries()) {
    const patchRef = `project-agents-control-next-${index}`;
    const artifact = JSON.stringify({ schemaVersion: 1, kind: 'control', target: 'project-agents', payload: { type: 'replacement', content: next }, evidenceRefs: ['journal://project-a/evidence'] });
    const patchDigest = `sha256:${createHash('sha256').update(artifact).digest('hex')}`;
    await writeFile(join(paths.artifactsRoot, patchRef), artifact, 'utf8');
    const rejected = await runtime.composition.agent.applyProjectUpdate({
      projectKey: paths.projectKey,
      proposal: {
        target: 'project-agents',
        sourceRef: reset.sourceRef,
        expectedRevision: reset.revision,
        expectedDigest: reset.digest,
        patchRef,
        patchDigest,
        evidenceRefs: ['journal://project-a/evidence'],
        ownerRef: 'project-rule-owner',
      },
    });
    assert.equal(rejected.status, 'attention');
    assert.equal(rejected.status === 'attention' && rejected.issue.code, 'memory-agent-update-validation-failed');
    assert.equal(await readFile(join(workspace, 'AGENTS.md'), 'utf8'), lowRiskNext);
    await assert.rejects(
      () => readFile(join(paths.locksRoot, 'memory-project-source-update.pending.json'), 'utf8'),
      (error: unknown) => (error as { readonly code?: string }).code === 'ENOENT',
    );
  }
});

test('project source updates reject source identity drift before writing', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-patch-identity-');
  const current = {
    projectKey: 'project-a',
    target: 'project-agents' as const,
    content: 'current',
    sourceRef: 'project://project-a/AGENTS.md',
    canonicalRef: 'project://project-a/AGENTS.md',
    revision: 'sha256:current',
    digest: `sha256:${createHash('sha256').update('current').digest('hex')}`,
    loadedAt: '2026-09-17T00:00:00.000Z',
  };
  const owner = createProjectSourceUpdateOwner({
    workspaceCwd: workspace,
    localSkillRoot: workspace,
    localSkillName: 'project-memory',
    projectKey: 'project-a',
    locksRoot: join(controlRoot, 'locks'),
    patchReader: {
      read: async () => ({ content: 'next' }),
    },
  });
  const proposal = {
    target: 'project-agents' as const,
    sourceRef: current.sourceRef,
    expectedRevision: current.revision,
    expectedDigest: current.digest,
    patchRef: 'typed://patch',
    patchDigest: 'sha256:patch',
    evidenceRefs: [],
    ownerRef: 'project-owner',
  };
  await assert.rejects(
    () => owner.apply({
      current: { ...current, projectKey: 'other-project' },
      auto: true,
      proposal,
    }),
    (error: unknown) => error instanceof AppLifecycleError && error.code === 'memory-update-conflict',
  );
  await assert.rejects(
    () => owner.apply({
      current: { ...current, target: 'project-local-skill' },
      auto: true,
      proposal,
    }),
    (error: unknown) => error instanceof AppLifecycleError && error.code === 'memory-update-conflict',
  );
});

test('project source updates recheck source digest before commit', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-patch-race-');
  const original = 'current';
  await writeFile(join(workspace, 'AGENTS.md'), original, 'utf8');
  const current = {
    projectKey: 'project-a',
    target: 'project-agents' as const,
    content: original,
    sourceRef: 'project://project-a/AGENTS.md',
    canonicalRef: 'project://project-a/AGENTS.md',
    revision: `sha256:${createHash('sha256').update(original).digest('hex')}`,
    digest: `sha256:${createHash('sha256').update(original).digest('hex')}`,
    loadedAt: '2026-09-17T00:00:00.000Z',
  };
  const owner = createProjectSourceUpdateOwner({
    workspaceCwd: workspace,
    localSkillRoot: workspace,
    localSkillName: 'project-memory',
    projectKey: 'project-a',
    locksRoot: join(controlRoot, 'locks'),
    patchReader: {
      read: async () => {
        await writeFile(join(workspace, 'AGENTS.md'), 'newer', 'utf8');
        return { content: 'next' };
      },
    },
    projectSourceUpdatePublisher: {
      publish: async () => undefined,
    },
    sourceScope: { organId: id('organ', 'memory-patch-conflict') },
    executionEpoch: 1,
  });
  await assert.rejects(
    () => owner.apply({
      current,
      auto: true,
      proposal: {
        target: 'project-agents',
        sourceRef: current.sourceRef,
        expectedRevision: current.revision,
        expectedDigest: current.digest,
        patchRef: 'typed://patch',
        patchDigest: 'sha256:patch',
        evidenceRefs: [],
        ownerRef: 'project-owner',
      },
    }),
    (error: unknown) => error instanceof AppLifecycleError && error.code === 'memory-update-conflict',
  );
  assert.equal(await readFile(join(workspace, 'AGENTS.md'), 'utf8'), 'newer');
  assert.deepEqual((await readdir(workspace)).filter((name) => name.endsWith('.tmp')), []);
});

test('project source updates reject symlinked source roots', async () => {
  const { root, workspace } = await createConfiguredWorkspace('humanagent-app-memory-patch-symlink-');
  const controlRoot = join(root, 'control');
  const actualSkillRoot = join(root, 'actual-skill-root');
  const linkedSkillRoot = join(root, 'linked-skill-root');
  await mkdir(join(actualSkillRoot, 'project-memory'), { recursive: true });
  await writeFile(join(actualSkillRoot, 'project-memory', 'SKILL.md'), 'current', 'utf8');
  await symlink(actualSkillRoot, linkedSkillRoot);
  const current = {
    projectKey: 'project-a',
    target: 'project-local-skill' as const,
    content: 'current',
    sourceRef: 'skill://project/project-a/project-memory/SKILL.md',
    canonicalRef: 'skill://project/project-a/project-memory/SKILL.md',
    revision: 'sha256:current',
    digest: `sha256:${createHash('sha256').update('current').digest('hex')}`,
    loadedAt: '2026-09-17T00:00:00.000Z',
  };
  const owner = createProjectSourceUpdateOwner({
    workspaceCwd: workspace,
    localSkillRoot: linkedSkillRoot,
    localSkillName: 'project-memory',
    projectKey: 'project-a',
    locksRoot: join(controlRoot, 'locks'),
    patchReader: {
      read: async () => ({ content: 'next' }),
    },
    projectSourceUpdatePublisher: {
      publish: async () => undefined,
    },
    sourceScope: { organId: id('organ', 'memory-patch-symlink') },
    executionEpoch: 1,
  });
  await assert.rejects(
    () => owner.apply({
      current,
      auto: true,
      proposal: {
        target: 'project-local-skill',
        sourceRef: current.sourceRef,
        expectedRevision: current.revision,
        expectedDigest: current.digest,
        patchRef: 'typed://patch',
        patchDigest: 'sha256:patch',
        evidenceRefs: [],
        ownerRef: 'project-owner',
      },
    }),
    (error: unknown) => error instanceof AppLifecycleError && error.code === 'memory-path-invalid',
  );
  assert.equal(await readFile(join(actualSkillRoot, 'project-memory', 'SKILL.md'), 'utf8'), 'current');
});

test('app composes a provider-neutral execution port and preserves adapter ownership', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-execution-');
  const port = executionPort();
  const handle = await openRuntime({
    controlRoot,
    workspace,
    plan: 'default',
    sessionId: 'session-execution',
    execution: runtimeBinding(port),
  });
  assert.equal(handle.execution?.port, port);
  assert.equal(handle.execution?.binding.provider.providerId, 'provider-integration');
  const observedReadiness = await probeExecutionRuntime(handle.execution!);
  assert.equal(observedReadiness.state, 'ready');
  const promptDriver = new PromptCaptureDriver();
  await runAgentOperation({
    paths: handle.paths,
    configuration: handle.configuration,
    workspace,
    sessionId: 'session-execution-prompt',
    plan: 'default',
    prompt: 'verify runtime prompt loading',
    composed: { driver: promptDriver },
  });
  assert.match(promptDriver.lastPrompt, /# Interaction Agent/);
  assert.match(promptDriver.lastPrompt, /verify runtime prompt loading/);
  await handle.lock.release();
  const resumed = await resumeRuntime({ controlRoot, workspace, sessionId: 'session-execution', execution: runtimeBinding(port) });
  assert.equal(resumed.execution?.port, port);
  await closeRuntime(resumed, 'checkpoint:execution');
});

test('app rejects an invalid adapter binding before acquiring a session lock', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-execution-invalid-');
  const invalidBinding = { ...runtimeBinding(), binding: { ...runtimeBinding().binding, provider: { ...providerBinding, protocol: 'invalid' as never } } };
  let caught: unknown;
  try {
    await openRuntime({ controlRoot, workspace, plan: 'default', sessionId: 'session-invalid-execution', execution: invalidBinding });
  } catch (error) {
    caught = error;
  }
  assert.equal((caught as { code?: string }).code, 'execution-binding-invalid');
  assert.equal((caught as { ownerId?: string }).ownerId, 'execution-runtime');
  assert.equal(typeof (caught as { nextAction?: string }).nextAction, 'string');
  assert.equal((caught as { cause?: unknown }).cause instanceof Error, true);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const store = new SessionStore(paths);
  await assert.rejects(() => store.open('session-invalid-execution'), /session does not exist/);
});

test('driver composition selects fake or dsh explicitly and never falls back', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-driver-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const fake = composeAgentDriver({
    agent: {
      agentId: 'execution-fake',
      roleId: 'execution',
      templateRef: 'builtin/execution@1.0.0',
      driverRef: 'fake',
      skills: ['single-capability-worker'],
      tools: ['search'],
      permissions: ['task.read', 'workspace.read'],
      memoryScopes: ['task'],
      resourceClass: 'foreground',
    },
    paths,
    runtimeId: 'runtime-fake',
    workspace,
  });
  assert.equal(fake.driver.kind, 'humanagent.fake');
  assert.equal(fake.execution, undefined);

  const dshAgent = {
    agentId: 'execution-dsh',
    roleId: 'execution' as const,
    templateRef: 'builtin/execution@1.0.0',
    driverRef: 'dsh' as const,
    skills: ['single-capability-worker'],
    tools: ['search'],
    permissions: ['task.read', 'workspace.read'],
    memoryScopes: ['task'] as const,
    resourceClass: 'foreground',
  };
  assert.throws(() => composeAgentDriver({ agent: dshAgent, paths, runtimeId: 'runtime-dsh', workspace }), /agent driver is not enabled: dsh/);
});

test('run creates a HumanAgent task, operation, checkpoint, and run manifest', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-run-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const result = await runAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-run',
    plan: 'default',
    prompt: 'inspect the configuration',
  });
  assert.equal(result.taskId.value, 'session-run');
  assert.equal(result.executionEpoch, 1);
  assert.equal(result.checkpoint.outcome, 'succeeded');
  assert.equal(result.receipt.observedKinds.includes('fake.operation'), true);
  assert.equal(result.checkpoint.scope.operationId?.value, result.operationId.value);
  const manifest = await readRunManifest(paths, 'session-run');
  assert.equal(manifest.taskId.value, result.taskId.value);
  assert.equal(manifest.operationId.value, result.operationId.value);
  assert.equal(manifest.driverRef, 'fake');
  const checkpointFile = join(paths.journalRoot, 'checkpoints.jsonl');
  assert.match(await readFile(checkpointFile, 'utf8'), /"outcome":"succeeded"/);
});

test('standalone fake entry shares provider replay output, events, checkpoint evidence, and close with serve fake contract', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-entry-equivalence-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const configuration = await loadConfiguration(paths);
  const sessionId = 'entry-equivalence';
  const runtime = await openRuntime({ controlRoot, workspace, plan: 'default', sessionId });
  const runtimeId = `runtime-${sessionId}`;
  const taskId = id('task', sessionId);
  const operationId = id('operation', `runtime-${runtimeId}-epoch-1`);
  const cycleId = id('cycle', `${sessionId}-cycle-1`);
  const result = await runAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId,
    plan: 'default',
    prompt: 'same fake replay input',
    composed: {
      driver: new FakeProviderAgentDriver({
        binding: fakeExecutionBinding(),
        runtimeId,
        taskId,
        operationId,
        executionEpoch: 1,
        assignmentId: `${sessionId}-assignment`,
        scope: { organId: id('organ', 'agent-interaction-default'), taskId, cycleId, operationId },
        inputRefs: [`humanagent://session/${sessionId}/input/1`],
        stepDelayMs: 0,
      }),
    },
  });
  assert.deepEqual(result.receipt.observedKinds, [
    'provider.model',
    'provider.output',
    'provider.tool',
    'provider.output',
    'provider.terminal',
  ]);
  assert.equal(result.receipt.output.payload.output, 'fake replay: draft output chunk 1fake replay: final output chunk 2');
  assert.equal(result.receipt.providerClose?.state, 'closed');
  assert.equal(result.checkpoint.outcome, 'succeeded');
  assert.equal(result.receipt.providerClose?.evidenceRefs.some((ref) => ref.locator === 'fake/close'), true);
  assert.equal(result.receipt.observedEvents.at(-1)?.kind, 'provider.terminal');
  const inventory = entryCompositionInventory({
    state: 'ready',
    pluginIds: [
      'humanagent.harness-kernel',
      'humanagent.agent-templates',
      'humanagent.fake-provider',
      'humanagent.memory',
      'humanagent.ui',
    ],
    startedPluginIds: [
      'humanagent.harness-kernel',
      'humanagent.agent-templates',
      'humanagent.fake-provider',
      'humanagent.memory',
      'humanagent.ui',
    ],
    capabilities: {
      'harness.kernel': 'humanagent.harness-kernel',
      'agent.templates': 'humanagent.agent-templates',
      'provider.execution': 'humanagent.fake-provider',
      'memory.operations': 'humanagent.memory',
      'memory.context': 'humanagent.memory',
      'ui.projection': 'humanagent.ui',
    },
  }, 'fake');
  assert.equal(inventory.complete, true);
  assert.equal(inventory.components.some((component) => component.component === 'm3-orchestration'), false);
  await settleSessionOutcome(runtime, result.checkpoint.outcome, result.checkpoint.id.value);
});

type EntryScenario = 'success' | 'tool' | 'error' | 'cancel' | 'unknown' | 'close-failure';

interface EntrySemanticEvent {
  readonly kind: string;
  readonly state: string;
  readonly summary?: string;
  readonly terminalPhase?: string;
  readonly terminalState?: string;
  readonly evidenceRefs?: readonly { readonly locator: string }[];
}

interface EntryRunOutput {
  readonly driverRef?: string;
  readonly state?: string;
  readonly outcome?: string;
  readonly semanticEvents?: readonly EntrySemanticEvent[];
  readonly output?: { readonly output?: string };
  readonly providerClose?: { readonly state?: string };
}

interface EntryServeResult {
  readonly driverRef?: string;
  readonly events: readonly EntrySemanticEvent[];
  readonly dashboard: { readonly state: string; readonly output: string };
  readonly finalEvent?: EntrySemanticEvent;
  readonly error?: { readonly code: string; readonly ownerId: string; readonly nextAction: string; readonly message: string };
}

interface EntryScenarioResult {
  readonly run: EntryRunOutput;
  readonly runExit: number;
  readonly serve: EntryServeResult;
}

function isEntryRunOutput(output: EntryRunOutput | { readonly error: { readonly code: string; readonly message: string } }): output is EntryRunOutput {
  return 'outcome' in output;
}

async function runStandaloneEntry(input: {
  readonly cli: string;
  readonly controlRoot: string;
  readonly workspace: string;
  readonly scenario: EntryScenario;
  readonly session: string;
}): Promise<{ readonly exit: number; readonly output: EntryRunOutput | { readonly error: { readonly code: string; readonly message: string } } }> {
  const prompt = `gate18 ${input.scenario} input`;
  try {
    const stdout = execFileSync(process.execPath, [
      input.cli,
      'run',
      '--plan',
      'default',
      '--prompt',
      prompt,
      '--session',
      input.session,
      '--workspace',
      input.workspace,
      '--control-root',
      input.controlRoot,
      '--fake-scenario',
      input.scenario,
      '--fake-step-delay-ms',
      '0',
      '--json',
    ], { encoding: 'utf8', stdio: 'pipe' });
    return { exit: 0, output: JSON.parse(stdout) as EntryRunOutput };
  } catch (error) {
    const failure = error as { readonly status?: number; readonly stdout?: string; readonly stderr?: string };
    if (failure.status !== 1) throw error;
    const output = JSON.parse((failure.stderr ?? '').trim()) as { readonly error: { readonly code: string; readonly message: string } };
    return { exit: failure.status, output };
  }
}

async function runServeEntry(input: {
  readonly cli: string;
  readonly controlRoot: string;
  readonly workspace: string;
  readonly scenario: EntryScenario;
}): Promise<EntryServeResult> {
  const prompt = `gate18 ${input.scenario} input`;

  const serve = spawn(process.execPath, [
    input.cli,
    'serve',
    '--mode',
    'fake',
    '--protocol',
    'responses',
    '--binding',
    'fake-default',
    '--provider',
    'fake-provider',
    '--model',
    'fake.model',
    '--workspace',
    input.workspace,
    '--control-root',
    input.controlRoot,
    '--port',
    '0',
    '--fake-scenario',
    input.scenario,
    '--fake-step-delay-ms',
    '0',
    '--json',
  ], { cwd: process.cwd(), stdio: ['ignore', 'pipe', 'pipe'] });
  let serveStderr = '';
  serve.stderr.on('data', (chunk: Uint8Array) => {
    serveStderr += String(chunk);
  });
  try {
    const launch = await new Promise<{ readonly url: string; readonly driverRef?: string }>((resolve, reject) => {
      let stdout = '';
      const timeout = setTimeout(() => reject(new Error(`serve startup timed out: ${stdout}; ${serveStderr}`)), 5_000);
      serve.stdout.on('data', (chunk: Uint8Array) => {
        stdout += String(chunk);
        try {
          const parsed = JSON.parse(stdout.trim()) as { readonly url?: string; readonly driverRef?: string };
          if (parsed.url) {
            clearTimeout(timeout);
            resolve({ url: parsed.url, ...(parsed.driverRef === undefined ? {} : { driverRef: parsed.driverRef }) });
          }
        } catch {
          // The CLI prints one JSON object incrementally.
        }
      });
      serve.once('error', reject);
      serve.once('exit', (code) => {
        clearTimeout(timeout);
        reject(new Error(`serve exited before startup (${String(code)}): ${stdout}; ${serveStderr}`));
      });
    });
    const auth = await authenticateServe(input.controlRoot, input.workspace, launch.url);

    const created = await auth.request(`${launch.url}/api/tasks`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ title: `gate18 ${input.scenario}`, directive: prompt }),
    });
    assert.equal(created.status, 201);
    const task = await created.json() as { readonly taskId: { readonly value: string } };
    await grantTaskExecution(auth, launch.url, task.taskId.value, `gate18-${input.scenario}-grant`);
    const started = await auth.request(`${launch.url}/api/tasks/${encodeURIComponent(task.taskId.value)}/executions`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ mode: 'fake', prompt }),
    });
    assert.equal(started.status, 202);
    const operation = await started.json() as { readonly operationId: string };

    const events = await readEntryEvents(`${launch.url}/api/executions/${encodeURIComponent(operation.operationId)}/events`, auth);
    const dashboard = await (await auth.request(`${launch.url}/api/tasks/${encodeURIComponent(task.taskId.value)}/dashboard`)).json() as {
      readonly state: string;
      readonly output: string;
      readonly error?: { readonly code: string; readonly ownerId: string; readonly nextAction: string; readonly message: string };
    };
    return {
      driverRef: launch.driverRef,
      events,
      dashboard,
      finalEvent: [...events].reverse().find((event) => event.terminalPhase === 'final'),
      ...(dashboard.error === undefined ? {} : { error: dashboard.error }),
    };
  } finally {
    if (serve.exitCode === null && serve.signalCode === null) {
      const exited = new Promise<void>((resolve) => serve.once('exit', resolve));
      serve.kill('SIGTERM');
      await exited;
    }
  }
}

async function readEntryEvents(url: string, auth?: ServeAuth): Promise<readonly EntrySemanticEvent[]> {
  const response = auth
    ? await auth.request(url, { headers: { accept: 'text/event-stream' } })
    : await fetch(url, { headers: { accept: 'text/event-stream' } });
  assert.equal(response.status, 200);
  const reader = response.body?.getReader();
  if (!reader) throw new Error('serve event stream has no body');
  const decoder = new TextDecoder();
  const events: EntrySemanticEvent[] = [];
  let buffer = '';
  const deadline = Date.now() + 5_000;
  try {
    while (Date.now() < deadline) {
      const read = await Promise.race([
        reader.read(),
        new Promise<never>((_, reject) => setTimeout(() => reject(new Error('serve event stream timed out')), Math.max(1, deadline - Date.now()))),
      ]);
      if (read.done) break;
      buffer += decoder.decode(read.value, { stream: true });
      let boundary = buffer.indexOf('\n\n');
      while (boundary !== -1) {
        const block = buffer.slice(0, boundary);
        buffer = buffer.slice(boundary + 2);
        const data = block.split('\n').find((line) => line.startsWith('data: '));
        if (data) events.push(JSON.parse(data.slice(6)) as EntrySemanticEvent);
        boundary = buffer.indexOf('\n\n');
      }
      const terminal = events.some((event) => event.terminalPhase === 'final');
      const blocked = events.some((event) => event.kind === 'provider.error' && event.state === 'blocked');
      if (terminal || blocked) return events;
    }
  } finally {
    await reader.cancel();
  }
  throw new Error('serve event stream ended before a terminal or blocked semantic event');
}

async function runEntryScenario(input: {
  readonly cli: string;
  readonly controlRoot: string;
  readonly workspace: string;
  readonly scenario: EntryScenario;
  readonly session: string;
}): Promise<EntryScenarioResult> {
  const standalone = await runStandaloneEntry(input);
  const serve = await runServeEntry(input);
  if (!isEntryRunOutput(standalone.output)) {
    throw new Error(`${input.scenario}: standalone failed before semantic events: ${standalone.output.error.message}`);
  }
  return { run: standalone.output, runExit: standalone.exit, serve };
}

function comparableEvents(events: readonly EntrySemanticEvent[] | undefined): readonly {
  readonly kind: string;
  readonly state: string;
  readonly summary: string | null;
  readonly terminalPhase: string | null;
  readonly terminalState: string | null;
  readonly evidenceRefs: readonly string[];
}[] {
  // W2 publishes provider request lifecycle steps only on the serve coordinator
  // path. The standalone `run` path does not use that UI broadcast, so filter
  // all request phases while keeping the underlying provider semantic events
  // comparable. `cancelled` is a request phase, not a semantic execution
  // terminal, so it belongs in this same presentation-only filter.
  const uiProviderSteps = new Set(['dispatching', 'dispatched', 'waiting', 'settled', 'failed', 'cancelled']);
  return (events ?? []).filter((event) => !(event.kind === 'provider.model' && uiProviderSteps.has(event.state))).map((event) => ({
    kind: event.kind,
    state: event.state,
    // The admission summary is entry-owned free text, not a contract field:
    // the standalone projection writes "execution started"
    // (packages/app/src/fake-execution.ts:163) while the serve coordinator
    // writes "execution admitted and released"
    // (packages/runtime/src/ui-runtime/coordinator.ts:2873). The kind, state,
    // terminal fields, and evidence refs of that event remain compared exactly.
    summary: event.kind === 'checkpoint.committed' || event.kind === 'execution.started'
      ? null
      : event.summary ?? null,
    terminalPhase: event.terminalPhase ?? null,
    terminalState: event.terminalState ?? (event.kind === 'execution.terminal' ? event.state : null),
    // Checkpoint records are owned by their entry's journal. Provider, settle,
    // and close evidence remain part of the semantic comparison.
    evidenceRefs: event.kind === 'checkpoint.committed'
      ? []
      : (event.evidenceRefs ?? []).map((ref) => ref.locator),
  }));
}

const expectedEventKinds: Readonly<Record<Exclude<EntryScenario, 'close-failure'>, readonly string[]>> = {
  success: [
    'execution.started',
    'provider.model',
    'provider.output',
    'provider.tool',
    'provider.output',
    'execution.terminal',
    'execution.settling',
    'checkpoint.committed',
    'execution.terminal',
  ],
  tool: [
    'execution.started',
    'provider.tool',
    'provider.output',
    'execution.terminal',
    'execution.settling',
    'checkpoint.committed',
    'execution.terminal',
  ],
  error: [
    'execution.started',
    'provider.model',
    'execution.terminal',
    'execution.settling',
    'checkpoint.committed',
    'execution.terminal',
  ],
  cancel: [
    'execution.started',
    'provider.model',
    'provider.output',
    'execution.terminal',
    'execution.settling',
    'checkpoint.committed',
    'execution.terminal',
  ],
  unknown: [
    'execution.started',
    'provider.model',
    'execution.terminal',
    'execution.settling',
    'checkpoint.committed',
    'execution.terminal',
  ],
};

function assertNormalScenario(input: {
  readonly scenario: Exclude<EntryScenario, 'close-failure'>;
  readonly first: EntryScenarioResult;
  readonly second: EntryScenarioResult;
}): void {
  const { scenario, first, second } = input;
  assert.equal(first.runExit, 0, `${scenario}: run exit`);
  assert.equal(first.run.driverRef, 'fake', `${scenario}: run driverRef`);
  assert.equal(first.serve.driverRef, 'fake', `${scenario}: serve driverRef`);
  assert.deepEqual(
    comparableEvents(first.run.semanticEvents),
    comparableEvents(first.serve.events),
    `${scenario}: same-entry semantic event sequence`,
  );
  assert.deepEqual(
    comparableEvents(first.run.semanticEvents).map((event) => event.kind),
    expectedEventKinds[scenario],
    `${scenario}: standalone event order`,
  );
  assert.deepEqual(
    comparableEvents(first.serve.events).map((event) => event.kind),
    expectedEventKinds[scenario],
    `${scenario}: serve event order`,
  );
  assert.deepEqual(
    comparableEvents(second.run.semanticEvents),
    comparableEvents(first.run.semanticEvents),
    `${scenario}: standalone replay determinism`,
  );
  assert.deepEqual(
    comparableEvents(second.serve.events),
    comparableEvents(first.serve.events),
    `${scenario}: serve replay determinism`,
  );
  assert.equal(first.run.outcome, first.serve.dashboard.state, `${scenario}: checkpoint outcome`);
  assert.equal(first.run.semanticEvents?.at(-1)?.terminalState, first.run.outcome, `${scenario}: terminal state`);
  assert.equal(first.run.output?.output, first.serve.dashboard.output, `${scenario}: output`);
  assert.equal(
    first.run.providerClose?.state,
    first.serve.finalEvent?.summary?.includes('provider closed') ? 'closed' : first.serve.finalEvent?.state,
    `${scenario}: provider close`,
  );
  assert.equal(
    first.run.semanticEvents?.at(-1)?.evidenceRefs?.some((ref) => ref.locator === `fake/settle-${first.run.outcome}`),
    true,
    `${scenario}: settle evidence`,
  );
  assert.equal(
    first.run.semanticEvents?.at(-1)?.evidenceRefs?.some((ref) => ref.locator === 'fake/close'),
    true,
    `${scenario}: close evidence`,
  );
  assert.equal(first.serve.error, undefined, `${scenario}: serve must not report a terminal error`);
}

test('actual run and serve fake entries stay equivalent across the execution matrix', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-real-entry-matrix-');
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  const scenarios: readonly Exclude<EntryScenario, 'close-failure'>[] = ['success', 'tool', 'error', 'cancel', 'unknown'];

  for (const scenario of scenarios) {
    const session = `entry-${scenario}`;
    const first = await runEntryScenario({
      cli,
      controlRoot: join(controlRoot, scenario, 'first'),
      workspace,
      scenario,
      session,
    });
    const second = await runEntryScenario({
      cli,
      controlRoot: join(controlRoot, scenario, 'second'),
      workspace,
      scenario,
      session,
    });
    assertNormalScenario({ scenario, first, second });
  }

  const closeFailure = await runStandaloneEntry({
    cli,
    controlRoot: join(controlRoot, 'close-failure', 'first'),
    workspace,
    scenario: 'close-failure',
    session: 'entry-close-failure',
  });
  assert.equal(closeFailure.exit, 1);
  assert.equal(
    'error' in closeFailure.output ? closeFailure.output.error.code : undefined,
    'agent-operation-recovery-required',
  );
  assert.match('error' in closeFailure.output ? closeFailure.output.error.message : '', /provider close is failed/);
  assert.match('error' in closeFailure.output ? closeFailure.output.error.message : '', /provider close failed/);
  const closeFailureServe = await runServeEntry({
    cli,
    controlRoot: join(controlRoot, 'close-failure', 'first'),
    workspace,
    scenario: 'close-failure',
  });
  assert.equal(closeFailureServe.driverRef, 'fake');
  assert.equal(closeFailureServe.dashboard.state, 'blocked');
  assert.equal(closeFailureServe.dashboard.output, 'fake replay: draft output chunk 1fake replay: final output chunk 2');
  assert.equal(closeFailureServe.error?.code, 'provider.close.failed');
  assert.equal(closeFailureServe.error?.ownerId, 'humanagent.fake-provider');
  assert.equal(closeFailureServe.error?.nextAction, 'recover:fake.close');
  assert.equal(
    closeFailureServe.events.some((event) => event.kind === 'execution.terminal' && event.state === 'succeeded' && event.terminalPhase === 'final'),
    false,
  );
  assert.equal(
    closeFailureServe.events.some((event) => event.kind === 'provider.error' && event.state === 'blocked'),
    true,
  );
});

test('real JSONL checkpoint journal deduplicates retries by stable commit identity and rejects conflicts', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-checkpoint-commit-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const filePath = join(paths.journalRoot, 'checkpoint-commit-identity.jsonl');
  const journal = createJsonlCheckpointJournal({ filePath });
  const scope = {
    organId: id('organ', 'checkpoint-commit-organ'),
    taskId: id('task', 'checkpoint-commit-task'),
    cycleId: id('cycle', 'checkpoint-commit-cycle'),
  };
  const recoveryStateRef: EvidenceRef = {
    evidenceId: id('evidence', 'checkpoint-commit-recovery'),
    kind: 'operation',
    source: 'test',
    locator: 'records/recovery',
    scope,
  };
  const checkpoint = {
    id: id('checkpoint', 'checkpoint-commit-1'),
    scope,
    cycleId: scope.cycleId,
    seq: 1,
    previousCheckpointId: null,
    directiveRevision: 1,
    executionEpoch: 1,
    outcome: 'succeeded' as const,
    summary: 'stable checkpoint commit',
    recoveryStateRef,
    evidenceRefs: [{
      evidenceId: id('evidence', 'checkpoint-commit-evidence'),
      kind: 'operation' as const,
      source: 'test',
      locator: 'records/evidence',
      scope,
    }],
    next: { kind: 'continue' as const, ref: 'next' },
  };
  const request = {
    ownerId: 'checkpoint-owner',
    commitId: checkpointCommitId(checkpoint),
    checkpoint,
  };

  const first = await journal.append(request);
  const retry = await journal.append(request);
  assert.equal(first.seq, 1);
  assert.deepEqual(retry, first);
  assert.equal((await readFile(filePath, 'utf8')).trim().split('\n').length, 1);
  assert.equal((await new JsonlOrganJournal(filePath).findByCommitId(request.commitId))?.seq, 1);

  await assert.rejects(
    () => journal.append({
      ...request,
      checkpoint: { ...checkpoint, summary: 'different checkpoint fact' },
    }),
    (error: unknown) => error instanceof JournalCommitConflictError,
  );
});

test('FileCheckpointStore delegates native checkpoint commits and reads to the canonical journal', async () => {
  const fixtureRoot = process.env.HUMANAGENT_TEST_ROOT
    ?? join(homedir(), '.humanagent', 'test-fixtures', 'provider-checkpoint-native-port-20261016');
  await mkdir(fixtureRoot, { recursive: true });
  const root = await mkdtemp(join(fixtureRoot, 'file-checkpoint-native-port-'));
  try {
    const filePath = join(root, 'checkpoints.jsonl');
    const store = new FileCheckpointStore(filePath);
    const scope = {
      organId: id('organ', 'file-checkpoint-native-port-organ'),
      taskId: id('task', 'file-checkpoint-native-port-task'),
      cycleId: id('cycle', 'file-checkpoint-native-port-cycle'),
    };
    const recoveryStateRef: EvidenceRef = {
      evidenceId: id('evidence', 'file-checkpoint-native-port-recovery'),
      kind: 'operation',
      source: 'test',
      locator: 'records/recovery',
      scope,
    };
    const checkpoint = (
      value: string,
      seq: number,
      previousCheckpointId: Checkpoint['previousCheckpointId'],
      summary: string,
    ): Checkpoint => ({
      id: id('checkpoint', value),
      scope,
      cycleId: scope.cycleId,
      seq,
      previousCheckpointId,
      directiveRevision: 1,
      executionEpoch: 1,
      outcome: 'succeeded',
      summary,
      recoveryStateRef: { ...recoveryStateRef, evidenceId: id('evidence', `${value}-recovery`) },
      evidenceRefs: [{
        evidenceId: id('evidence', `${value}-evidence`),
        kind: 'operation',
        source: 'test',
        locator: `records/${value}`,
        scope,
      }],
      next: { kind: 'continue', ref: 'next' },
    });

    const firstCheckpoint = checkpoint('file-checkpoint-native-port-1', 1, null, 'first durable native checkpoint');
    let samples = 0;
    const firstTimeAuthority = {
      source: 'harness' as const,
      owner: 'runtime-checkpoint-control-owner' as const,
      authorityRef: checkpointCommitId(firstCheckpoint),
      sampleCommittedAt: async () => {
        samples += 1;
        return samples === 1 ? '2026-10-16T08:00:00.000Z' : '2026-10-16T08:05:00.000Z';
      },
    };
    const first = await store.commitNativeCheckpoint({
      ownerId: 'file-checkpoint-native-port-test',
      checkpoint: firstCheckpoint,
      timeAuthority: firstTimeAuthority,
    });
    assert.equal(first.receipt.commitIdentity, await checkpointCommitIdentityV2({ checkpoint: firstCheckpoint }));
    assert.equal(first.receipt.committedAt, '2026-10-16T08:00:00.000Z');
    assert.equal(samples, 1);

    const retry = await store.commitNativeCheckpoint({
      ownerId: 'file-checkpoint-native-port-test',
      checkpoint: firstCheckpoint,
      timeAuthority: {
        ...firstTimeAuthority,
        sampleCommittedAt: async () => {
          samples += 1;
          return '2026-10-16T08:05:00.000Z';
        },
      },
    });
    assert.deepEqual(retry, first);
    assert.equal(samples, 1, 'retry must reuse the first durable clock sample');

    const secondCheckpoint = checkpoint('file-checkpoint-native-port-2', 2, firstCheckpoint.id, 'second durable native checkpoint');
    const second = await store.commitNativeCheckpoint({
      ownerId: 'file-checkpoint-native-port-test',
      checkpoint: secondCheckpoint,
      timeAuthority: {
        source: 'harness',
        owner: 'runtime-checkpoint-control-owner',
        authorityRef: checkpointCommitId(secondCheckpoint),
        sampleCommittedAt: async () => '2026-10-16T07:55:00.000Z',
      },
    });
    assert.equal(second.receipt.committedAt, '2026-10-16T07:55:00.000Z');
    assert.ok(second.journalSeq > first.journalSeq, 'the next checkpoint must get a later Journal sequence even when its UTC clock is earlier');

    const canonicalRead = await createJsonlCheckpointJournal({ filePath }).readNativeCheckpoint({ checkpoint: secondCheckpoint });
    assert.deepEqual(await store.readNativeCheckpoint({ checkpoint: secondCheckpoint }), canonicalRead);

    const legacyCheckpoint = checkpoint('file-checkpoint-native-port-legacy', 3, secondCheckpoint.id, 'legacy v1 checkpoint');
    const legacyCommitId = checkpointCommitId(legacyCheckpoint);
    await store.append({ ownerId: 'file-checkpoint-native-port-test', commitId: legacyCommitId, checkpoint: legacyCheckpoint });
    await assert.rejects(
      () => store.readNativeCheckpoint({ checkpoint: legacyCheckpoint }),
      (error: unknown) => error instanceof AppLifecycleError && error.code === 'checkpoint-native-envelope-missing',
    );
    const legacyReadback = await store.readCommitted(scope, legacyCheckpoint.id);
    assert.equal(legacyReadback?.commitRef.commitId, legacyCommitId);
    assert.equal(legacyReadback?.checkpoint.id.value, legacyCheckpoint.id.value);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('run manifest rejects tampered or cross-session identity fields', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-manifest-integrity-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  await runAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-manifest-integrity',
    plan: 'default',
    prompt: 'inspect the configuration',
  });
  const manifestFile = join(paths.runNotesRoot, 'session-manifest-integrity.manifest.json');
  const original = JSON.parse(await readFile(manifestFile, 'utf8')) as Record<string, any>;
  const mutations: Array<{ readonly label: string; readonly mutate: (value: Record<string, any>) => void }> = [
    { label: 'session', mutate: (value) => { value.sessionId = 'other-session'; } },
    { label: 'agent', mutate: (value) => { value.agentId = ''; } },
    { label: 'driver', mutate: (value) => { value.driverRef = 'remote'; } },
    { label: 'runtime', mutate: (value) => { value.runtimeId = ''; } },
    { label: 'task', mutate: (value) => { value.taskId.value = 'other-task'; } },
    { label: 'operation', mutate: (value) => { value.operationId.value = 'runtime-other-epoch-1'; } },
    { label: 'epoch', mutate: (value) => { value.executionEpoch = 2; } },
    { label: 'revision', mutate: (value) => { value.directiveRevision = 0; } },
    { label: 'cycle', mutate: (value) => { value.cycleId.value = 'other-cycle'; } },
    { label: 'scope organ', mutate: (value) => { value.scope.organId.value = ''; } },
    { label: 'scope task', mutate: (value) => { value.scope.taskId.value = 'other-task'; } },
  ];
  for (const mutation of mutations) {
    const tampered = structuredClone(original);
    mutation.mutate(tampered);
    await writeFile(manifestFile, `${JSON.stringify(tampered, null, 2)}\n`, 'utf8');
    await assert.rejects(() => readRunManifest(paths, 'session-manifest-integrity'), /run manifest/);
  }
});

test('run manifest accepts explicit HumanAgent identities without deriving them from the session', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-manifest-explicit-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const taskId = id('task', 'external-task');
  const operationId = id('operation', 'external-operation');
  const result = await runAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-manifest-explicit',
    plan: 'default',
    prompt: 'inspect the configuration',
    runtimeId: 'runtime-explicit',
    taskId,
    operationId,
  });
  const manifest = await readRunManifest(paths, 'session-manifest-explicit');
  assert.equal(manifest.runtimeId, 'runtime-explicit');
  assert.deepEqual(manifest.taskId, taskId);
  assert.deepEqual(manifest.operationId, operationId);
  assert.equal(result.taskId.value, taskId.value);
  assert.equal(result.operationId.value, operationId.value);
});

test('resume reads the HumanAgent checkpoint and either resumes or waits explicitly', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-resume-op-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const result = await runAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-resume-op',
    plan: 'default',
    prompt: 'inspect the configuration',
  });
  const manifest = await readRunManifest(paths, 'session-resume-op');
  const resumed = await resumeAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-resume-op',
    plan: 'default',
    prompt: 'continue inspection',
    taskId: manifest.taskId,
    cycleId: manifest.cycleId,
    scope: manifest.scope,
    executionEpoch: manifest.executionEpoch,
    directiveRevision: manifest.directiveRevision,
    agentId: manifest.agentId,
    driverRef: manifest.driverRef,
  });
  assert.equal(resumed.recovered?.checkpoint.id.value, result.checkpoint.id.value);
  // A succeeded checkpoint is already terminal, so recovery reports waiting
  // instead of fabricating a new DSH session.
  assert.equal(resumed.execution, undefined);
  assert.match(resumed.waitingReason ?? '', /terminal: succeeded/);
});

test('resume rejects a session whose manifest driver no longer matches configuration', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-resume-driver-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const result = await runAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-resume-driver',
    plan: 'default',
    prompt: 'inspect the configuration',
    composed: { driver: new FakeAgentDriver({ 'session-resume-driver-assignment': 'failed' }) },
  });
  const manifest = await readRunManifest(paths, 'session-resume-driver');
  await assert.rejects(
    () => resumeAgentOperation({
      paths,
      configuration,
      workspace,
      sessionId: 'session-resume-driver',
      plan: 'default',
      prompt: 'continue inspection',
      taskId: manifest.taskId,
      cycleId: manifest.cycleId,
      scope: manifest.scope,
      executionEpoch: manifest.executionEpoch,
      directiveRevision: manifest.directiveRevision,
      agentId: manifest.agentId,
      driverRef: manifest.driverRef === 'fake' ? 'dsh' : 'fake',
    }),
    /run manifest requires driver dsh/,
  );
  assert.equal(result.checkpoint.outcome, 'failed');
});

test('resume with no HumanAgent checkpoint returns a nullable recovery result', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-resume-missing-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const resumed = await resumeAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-resume-missing',
    plan: 'default',
    prompt: 'continue',
    taskId: id('task', 'missing-task'),
    cycleId: id('cycle', 'missing-cycle'),
    scope: { organId: id('organ', 'missing-organ'), taskId: id('task', 'missing-task'), operationId: id('operation', 'missing-operation') },
    executionEpoch: 1,
    directiveRevision: 1,
    agentId: 'execution-fake',
    driverRef: 'fake',
  });
  assert.equal(resumed.recovered, null);
  assert.match(resumed.waitingReason ?? '', /no checkpoint exists/);
});

test('app stop writes a stopped checkpoint only after real settle evidence', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-stop-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const controller = await openAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-stop',
    plan: 'default',
    prompt: 'stop after submit',
    composed: { driver: new FakeAgentDriver({ 'session-stop-assignment': 'stopped' }) },
  });
  await controller.start();
  await controller.submit();
  const stopped = await controller.stop();
  if (stopped.state !== 'stopped') {
    throw new Error(`expected a stopped control result, received ${stopped.state}`);
  }
  assert.equal(stopped.checkpoint.outcome, 'stopped');
  assert.equal(stopped.closure.state, 'stopped');
  assert.equal(stopped.checkpoint.scope.operationId?.value, controller.snapshot().operationId.value);
  const manifest = await readRunManifest(paths, 'session-stop');
  assert.equal(manifest.operationId.value, controller.snapshot().operationId.value);
  const checkpointFile = join(paths.journalRoot, 'checkpoints.jsonl');
  assert.match(await readFile(checkpointFile, 'utf8'), /"outcome":"stopped"/);
  let completionError: unknown;
  try {
    await controller.complete();
  } catch (error) {
    completionError = error;
  }
  assert.match((completionError as Error | undefined)?.message ?? '', /agent operation was stopped/);
});

test('standalone app stop closes a close-capable provider exactly once', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-stop-close-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const driver = new StopCloseDriver(false, { 'session-stop-close-assignment': 'stopped' });
  const controller = await openAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-stop-close',
    plan: 'default',
    prompt: 'stop with provider close',
    composed: { driver },
  });
  await controller.start();
  await controller.submit();

  const stopped = await controller.stop();
  assert.equal(stopped.state, 'stopped');
  assert.equal(driver.closeCalls, 1);
  assert.equal((await controller.closeExecution())?.state, 'closed');
  assert.equal(driver.closeCalls, 1);
});

test('standalone app stop preserves explicit provider close failure after stopped checkpoint commit', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-stop-close-failure-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const driver = new StopCloseDriver(true, { 'session-stop-close-failure-assignment': 'stopped' });
  const controller = await openAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-stop-close-failure',
    plan: 'default',
    prompt: 'stop with provider close failure',
    composed: { driver },
  });
  await controller.start();
  await controller.submit();

  await assert.rejects(
    () => controller.stop(),
    (error: unknown) => error instanceof AppLifecycleError
      && error.code === 'provider-close-failed'
      && error.cause instanceof Error
      && error.cause.message === 'provider stop close failed',
  );
  assert.equal(driver.closeCalls, 1);
  assert.equal(controller.snapshot().state, 'stopped');
  assert.match(await readFile(join(paths.journalRoot, 'checkpoints.jsonl'), 'utf8'), /"outcome":"stopped"/);
});

test('standalone app stop closes the provider when manifest persistence fails after stopped checkpoint commit', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-stop-manifest-failure-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const driver = new StopCloseDriver(false, { 'session-stop-manifest-failure-assignment': 'stopped' });
  const controller = await openAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-stop-manifest-failure',
    plan: 'default',
    prompt: 'stop with manifest failure',
    composed: { driver },
  });
  await controller.start();
  await controller.submit();
  await rm(paths.runNotesRoot, { recursive: true, force: true });
  await writeFile(paths.runNotesRoot, 'manifest path is blocked', 'utf8');

  await assert.rejects(
    () => controller.stop(),
    (error: unknown) => (error as { code?: string }).code === 'EEXIST',
  );
  assert.equal(driver.closeCalls, 1);
  assert.equal(controller.snapshot().state, 'stopped');
  assert.match(await readFile(join(paths.journalRoot, 'checkpoints.jsonl'), 'utf8'), /"outcome":"stopped"/);
});

test('standalone app stop preserves manifest and provider close failures after stopped checkpoint commit', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-stop-finalization-failure-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const driver = new StopCloseDriver(true, { 'session-stop-finalization-failure-assignment': 'stopped' });
  const controller = await openAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-stop-finalization-failure',
    plan: 'default',
    prompt: 'stop with manifest and provider close failure',
    composed: { driver },
  });
  await controller.start();
  await controller.submit();
  await rm(paths.runNotesRoot, { recursive: true, force: true });
  await writeFile(paths.runNotesRoot, 'manifest path is blocked', 'utf8');

  await assert.rejects(
    () => controller.stop(),
    (error: unknown) => error instanceof AppLifecycleError
      && error.code === 'agent-operation-stop-finalization-failed'
      && error.cause instanceof AggregateError
      && error.cause.errors.length === 2
      && /manifest=EEXIST/.test(error.message)
      && /provider close=provider close failed/.test(error.message),
  );
  assert.equal(driver.closeCalls, 1);
  assert.equal(controller.snapshot().state, 'stopped');
  assert.match(await readFile(join(paths.journalRoot, 'checkpoints.jsonl'), 'utf8'), /"outcome":"stopped"/);
});

test('app stop never commits a stopped checkpoint from a refused stop request', async () => {
  // The stop entry must not read a settlement that a refusal never produced.
  // This driver refuses the stop, and its settle would report a stopped
  // closure, so a stop that skips the refusal check would commit `stopped` for
  // an operation that was never stopped.
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-stop-refused-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const driver = new RefusedStopDriver({ 'session-stop-refused-assignment': 'stopped' });
  const controller = await openAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-stop-refused',
    plan: 'default',
    prompt: 'refuse the stop',
    composed: { driver },
  });
  await controller.start();
  await controller.submit();

  const first = await controller.stop();
  assert.equal(first.state, 'settling');
  // A retry must fail the same way. It must not reach the stopped checkpoint by
  // reading a settlement the refused request never produced.
  const second = await controller.stop();
  assert.equal(second.state, 'settling');

  const content = await readFile(join(paths.journalRoot, 'checkpoints.jsonl'), 'utf8').catch(() => '');
  assert.equal(content.includes('"outcome":"stopped"'), false);
});

test('app stop does not commit stopped when settle fails', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-stop-settle-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const controller = await openAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-stop-failed',
    plan: 'default',
    prompt: 'fail during settle',
    composed: { driver: new FakeAgentDriver({ 'session-stop-failed-assignment': 'failed' }) },
  });
  await controller.start();
  await controller.submit();
  const result = await controller.stop();
  assert.equal(result.state, 'settling');
  const checkpointFile = join(paths.journalRoot, 'checkpoints.jsonl');
  const content = await readFile(checkpointFile, 'utf8').catch(() => '');
  assert.equal(content.includes('"outcome":"stopped"'), false);
});

test('provider execution errors still settle then retain successful close evidence', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-provider-error-close-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const configuration = await loadConfiguration(paths);
  const driver = new ObserveErrorCloseDriver(false);
  const result = await runAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-provider-error-close',
    plan: 'default',
    prompt: 'provider observe failure',
    composed: { driver },
  });
  assert.equal(driver.closeCalls, 1);
  assert.equal(result.checkpoint.outcome, 'failed');
  assert.equal(result.receipt.providerClose?.state, 'closed');
  assert.match(result.checkpoint.evidenceRefs[0]?.locator ?? '', /provider%20observe%20failed/);
});

test('provider close failure remains explicit recovery-required after preserving execution failure', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-provider-close-failure-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const configuration = await loadConfiguration(paths);
  const driver = new ObserveErrorCloseDriver(true);
  await assert.rejects(
    () => runAgentOperation({
      paths,
      configuration,
      workspace,
      sessionId: 'session-provider-close-failure',
      plan: 'default',
      prompt: 'provider observe failure',
      composed: { driver },
    }),
    (error: unknown) => error instanceof AppLifecycleError
      && error.code === 'agent-operation-recovery-required'
      && (error.cause as { readonly originalError?: unknown } | undefined)?.originalError instanceof Error
      && ((error.cause as { readonly originalError: Error }).originalError).message === 'provider observe failed'
      && (error.cause as { readonly closeFailure?: unknown } | undefined)?.closeFailure instanceof AppLifecycleError
      && ((error.cause as { readonly closeFailure: AppLifecycleError }).closeFailure).code === 'provider-close-failed',
  );
  assert.equal(driver.closeCalls, 1);
  const checkpointFile = join(paths.journalRoot, 'checkpoints.jsonl');
  assert.match(await readFile(checkpointFile, 'utf8'), /provider%20observe%20failed/);
});

test('resume from a failed checkpoint rejects legacy unbound reentry as read-only', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-resume-epoch-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const first = await runAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-resume-epoch',
    plan: 'default',
    prompt: 'fail once',
    composed: { driver: new FakeAgentDriver({ 'session-resume-epoch-assignment': 'failed' }) },
  });
  assert.equal(first.checkpoint.outcome, 'failed');
  const manifest = await readRunManifest(paths, 'session-resume-epoch');
  await assert.rejects(
    () => resumeAgentOperation({
      paths,
      configuration,
      workspace,
      sessionId: 'session-resume-epoch',
      plan: 'default',
      prompt: 'continue after failure',
      taskId: manifest.taskId,
      cycleId: manifest.cycleId,
      scope: manifest.scope,
      executionEpoch: manifest.executionEpoch,
      directiveRevision: manifest.directiveRevision,
      agentId: manifest.agentId,
      driverRef: manifest.driverRef,
    }),
    (error: unknown) => error instanceof Error
      && error.name === 'CheckpointSubmissionError'
      && /legacy unbound reentry is read-only/.test(error.message),
  );
});

test('legacy resume rejects blocked recovery before committing reentry', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-resume-blocked-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const sessionId = 'session-resume-blocked';
  const taskId = id('task', sessionId);
  const cycleId = id('cycle', `${sessionId}-cycle-1`);
  const operationId = id('operation', `runtime-runtime-${sessionId}-epoch-1`);
  const scope = {
    organId: id('organ', 'agent-interaction-default'),
    taskId,
    cycleId,
    operationId,
  };
  const journal = createJsonlCheckpointJournal({
    filePath: join(paths.journalRoot, 'checkpoints.jsonl'),
  });
  const closurePort = createJsonlCheckpointClosurePort({
    filePath: join(paths.journalRoot, 'checkpoints.jsonl'),
  });
  const recoveryStateRef: EvidenceRef = {
    evidenceId: id('evidence', `recovery-${sessionId}-1`),
    kind: 'operation',
    source: 'test',
    locator: `humanagent://session/${sessionId}/epoch/1`,
    scope,
  };
  const checkpoint = {
    id: id('checkpoint', `${sessionId}-1-1`),
    scope,
    cycleId,
    seq: 1,
    previousCheckpointId: null,
    directiveRevision: 1,
    executionEpoch: 1,
    outcome: 'blocked' as const,
    summary: 'permission revoked',
    recoveryStateRef,
    evidenceRefs: [recoveryStateRef],
    next: { kind: 'recover' as const, ref: recoveryStateRef.locator },
  };
  await submitCheckpoint({
    source: 'harness-control',
    ownerId: 'test',
    checkpoint,
    previous: null,
    journal,
    closurePort,
    permissionRevoked: true,
  });

  await assert.rejects(
    () => resumeAgentOperation({
      paths,
      configuration,
      workspace,
      sessionId,
      plan: 'default',
      prompt: 'must not resume revoked work',
      taskId,
      cycleId,
      scope,
      executionEpoch: 1,
      directiveRevision: 1,
      agentId: 'interaction-default',
      driverRef: 'fake',
    }),
    (error: unknown) => error instanceof Error
      && error.name === 'CheckpointSubmissionError'
      && /legacy unbound reentry is read-only/.test(error.message),
  );
  assert.equal(await closurePort.read(`reentry:${sessionId}:1:2`), null);
});

test('legacy resume rejects unknown checkpoint recovery before committing reentry', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-resume-unknown-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const sessionId = 'session-resume-unknown';
  const taskId = id('task', sessionId);
  const cycleId = id('cycle', `${sessionId}-cycle-1`);
  const operationId = id('operation', `runtime-runtime-${sessionId}-epoch-1`);
  const scope = {
    organId: id('organ', 'agent-interaction-default'),
    taskId,
    cycleId,
    operationId,
  };
  const journal = createJsonlCheckpointJournal({
    filePath: join(paths.journalRoot, 'checkpoints.jsonl'),
  });
  const closurePort = createJsonlCheckpointClosurePort({
    filePath: join(paths.journalRoot, 'checkpoints.jsonl'),
  });
  const recoveryStateRef: EvidenceRef = {
    evidenceId: id('evidence', `recovery-${sessionId}-1`),
    kind: 'operation',
    source: 'test',
    locator: `humanagent://session/${sessionId}/epoch/1`,
    scope,
  };
  const checkpoint = {
    id: id('checkpoint', `${sessionId}-1-1`),
    scope,
    cycleId,
    seq: 1,
    previousCheckpointId: null,
    directiveRevision: 1,
    executionEpoch: 1,
    outcome: 'unknown' as const,
    summary: 'side effect reconciliation required',
    recoveryStateRef,
    evidenceRefs: [recoveryStateRef],
    next: { kind: 'recover' as const, ref: recoveryStateRef.locator },
  };
  await submitCheckpoint({
    source: 'harness-control',
    ownerId: 'test',
    checkpoint,
    previous: null,
    journal,
    closurePort,
    unknownOperations: [operationId],
  });

  await assert.rejects(
    () => resumeAgentOperation({
      paths,
      configuration,
      workspace,
      sessionId,
      plan: 'default',
      prompt: 'must not resume unreconciled work',
      taskId,
      cycleId,
      scope,
      executionEpoch: 1,
      directiveRevision: 1,
      agentId: 'interaction-default',
      driverRef: 'fake',
    }),
    (error: unknown) => error instanceof Error
      && error.name === 'CheckpointSubmissionError'
      && /legacy unbound reentry is read-only/.test(error.message),
  );
  assert.equal(await closurePort.read(`reentry:${sessionId}:1:2`), null);
});

test('CLI resume rejects legacy unbound reentry and leaves the session running', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-cli-resume-state-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const sessionId = 'session-cli-resume-state';
  const runtime = await openRuntime({ controlRoot, workspace, plan: 'default', sessionId });
  await new SessionStore(paths).append(sessionId, { type: 'session.state', state: 'running' }, runtime.lock);
  await runtime.lock.release();
  const first = await runAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId,
    plan: 'default',
    prompt: 'fail once',
    composed: { driver: new FakeAgentDriver({ [`${sessionId}-assignment`]: 'failed' }) },
  });
  assert.equal(first.checkpoint.outcome, 'failed');

  await assert.rejects(
    async () => execFileSync(process.execPath, [
      join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js'),
      'resume',
      '--workspace',
      workspace,
      '--control-root',
      controlRoot,
      '--session',
      sessionId,
      '--prompt',
      'continue after failure',
    ], { encoding: 'utf8', stdio: 'pipe' }),
    (error: unknown) => {
      if (!(error instanceof Error && 'stderr' in error && 'status' in error)) throw error;
      assert.equal(error.status, 1);
      assert.match(String(error.stderr), /legacy unbound reentry is read-only/);
      assert.match(String(error.stderr), /错误：host-error/);
      return true;
    },
  );

  const session = await new SessionStore(paths).open(sessionId);
  assert.equal(session.state, 'running');
  assert.equal(session.records.some((record) => record.type === 'session.closed'), false);
});

test('CLI resume rejects legacy unbound reentry without publishing a rewind', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-cli-resume-memory-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  await writeFile(join(workspace, 'AGENTS.md'), '# HumanAgent test project\n', 'utf8');
  const configuration = await loadConfiguration(paths);
  const auditPromptRoot = join(paths.controlRoot, 'memory-audit');
  await mkdir(auditPromptRoot, { recursive: true });
  await writeFile(join(auditPromptRoot, 'project-memory-audit.md'), '# Memory audit\n', 'utf8');
  const sessionId = 'session-cli-resume-memory';
  const runtime = await openRuntime({ controlRoot, workspace, plan: 'default', sessionId });
  await new SessionStore(paths).append(sessionId, { type: 'session.state', state: 'running' }, runtime.lock);
  await runtime.lock.release();
  const failed = await runAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId,
    plan: 'default',
    prompt: 'fail before rewind',
    composed: { driver: new FakeAgentDriver({ [`${sessionId}-assignment`]: 'failed' }) },
  });
  assert.equal(failed.checkpoint.outcome, 'failed');

  await assert.rejects(
    async () => execFileSync(process.execPath, [
      join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js'),
      'resume',
      '--workspace',
      workspace,
      '--control-root',
      controlRoot,
      '--session',
      sessionId,
      '--prompt',
      'continue after rewind',
      '--memory',
      'memory-cli-resume',
    ], { encoding: 'utf8', stdio: 'pipe' }),
    (error: unknown) => {
      if (!(error instanceof Error && 'stderr' in error && 'status' in error)) throw error;
      assert.equal(error.status, 1);
      assert.match(String(error.stderr), /legacy unbound reentry is read-only/);
      assert.match(String(error.stderr), /错误：host-error/);
      return true;
    },
  );

  const journal = createJsonlEventJournal({ filePath: join(paths.journalRoot, 'events.jsonl') });
  const events = await journal.readEvents({
    streamId: `memory-boundaries:${sessionId}`,
    afterSequence: 0,
    limit: 10,
  });
  assert.equal(events.length, 0, 'read-only legacy reentry must not publish a rewind boundary');
  assert.equal(await journal.readCursor({
    streamId: `memory-boundaries:${sessionId}`,
    consumerKey: 'memory-cli-resume',
  }), null);
});

test('CLI memory driver factory selects the configured memory-role agent and drives start submit observe settle', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-driver-factory-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  await appendFile(join(controlRoot, 'config.toml'), [
    '',
    '[[agents]]',
    'agentId = "memory-default"',
    'roleId = "memory"',
    'templateRef = "builtin/memory@1.0.0"',
    'driverRef = "fake"',
    'skills = ["history-search", "novelty-review", "recurrence-review"]',
    'tools = ["memory.search", "memory.ask", "task.history", "session.history"]',
    'permissions = ["memory.read", "memory.propose"]',
    'memoryScopes = ["task", "organ", "approved-global"]',
    'resourceClass = "background"',
    '',
  ].join('\n'), 'utf8');
  const configuration = await loadConfiguration(paths);
  const factory = memoryDriverFactory({ paths, configuration, workspace });
  assert.ok(factory, 'a configured memory-role agent must yield a driver factory');

  const value = await factory!({
    taskId: id('task', 'memory-driver-factory-task'),
    operationId: id('operation', 'memory-driver-factory-operation'),
    executionEpoch: 3,
    assignmentId: 'memory-analysis:memory-driver-factory-operation',
    scope: {
      namespace: 'project',
      projectKey: 'memory-driver-factory-project',
      organId: id('organ', 'memory-driver-factory-organ'),
      taskId: id('task', 'memory-driver-factory-task'),
    },
  });
  const driver = 'start' in value ? value : value.driver;
  const events: string[] = [];
  const wrapped: typeof driver = {
    ...driver,
    start: async (request) => {
      events.push('start');
      return await driver.start(request);
    },
    submit: async (request) => {
      events.push('submit');
      return await driver.submit(request);
    },
    observe: (request) => (async function* () {
      events.push('observe');
      yield* driver.observe(request);
    })(),
    settle: async (request) => {
      events.push('settle');
      return await driver.settle(request);
    },
  };
  const taskId = id('task', 'memory-driver-factory-task');
  await wrapped.start({
    runtimeId: 'memory-analysis:memory-driver-factory-operation',
    taskId,
    executionEpoch: 3,
    assignmentId: 'memory-analysis:memory-driver-factory-operation',
    organId: id('organ', 'memory-driver-factory-organ'),
    operationId: id('operation', 'memory-driver-factory-operation'),
  });
  await wrapped.submit({
    taskId,
    executionEpoch: 3,
    assignmentId: 'memory-analysis:memory-driver-factory-operation',
    payload: { prompt: 'audit' },
  });
  for await (const _event of wrapped.observe({ runtimeId: 'memory-analysis:memory-driver-factory-operation' })) {
    // Drain the observation stream so the driver reaches its terminal event.
  }
  await wrapped.settle({ runtimeId: 'memory-analysis:memory-driver-factory-operation', executionEpoch: 3 });
  assert.deepEqual(events, ['start', 'submit', 'observe', 'settle']);
  await rm(root, { recursive: true, force: true });
});

test('memory driver factory stays absent when no memory-role agent is configured', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-driver-absent-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  assert.equal(memoryDriverFactory({ paths, configuration, workspace }), undefined);
  await rm(root, { recursive: true, force: true });
});

test('memory driver factory requires a bound serve RCC port for an explicitly configured rcc memory role', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-driver-rcc-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  await appendFile(join(controlRoot, 'config.toml'), [
    '',
    '[[agents]]',
    'agentId = "memory-rcc"',
    'roleId = "memory"',
    'templateRef = "builtin/memory@1.0.0"',
    'driverRef = "rcc"',
    'provider.provider = "rcc"',
    'provider.binding = "memory-rcc-binding"',
    'provider.protocol = "responses"',
    'provider.model = "memory.rcc.model"',
    'provider.route = "memory-rcc-route"',
    'provider.baseUrl = "http://rcc.invalid:4444"',
    'skills = ["history-search", "novelty-review", "recurrence-review"]',
    'tools = ["memory.search", "memory.ask", "task.history", "session.history"]',
    'permissions = ["memory.read", "memory.propose"]',
    'memoryScopes = ["task", "organ", "approved-global"]',
    'resourceClass = "background"',
    '',
  ].join('\n'), 'utf8');
  const configuration = await loadConfiguration(paths);
  const memoryAgent = configuration.agentRoster.find((agent) => agent.roleId === 'memory');
  assert.equal(memoryAgent?.driverRef, 'rcc');

  // An rcc agent without the serve-owned port must fail closed, never degrade to
  // another driver or to a silent deterministic success.
  const unbound = memoryDriverFactory({ paths, configuration, workspace });
  assert.ok(unbound);
  assert.throws(() => unbound!({
    taskId: id('task', 'memory-rcc-unbound-task'),
    operationId: id('operation', 'memory-rcc-unbound-operation'),
    executionEpoch: 1,
    assignmentId: 'memory-analysis:memory-rcc-unbound-operation',
    scope: {
      namespace: 'project',
      projectKey: paths.projectKey,
      organId: id('organ', 'memory-rcc-organ'),
    },
  }), (error: unknown) => error instanceof AppLifecycleError && error.code === 'rcc-config-missing');

  const port = new MemoryCurationReplayPort(fakeExecutionBinding());
  const bound = memoryDriverFactory({
    paths,
    configuration,
    workspace,
    rcc: { port, binding: fakeExecutionBinding(), inputRefs: ['humanagent://memory/project/test'] },
  });
  assert.ok(bound);
  const value = await bound!({
    taskId: id('task', 'memory-rcc-bound-task'),
    operationId: id('operation', 'memory-rcc-bound-operation'),
    executionEpoch: 4,
    assignmentId: 'memory-analysis:memory-rcc-bound-operation',
    scope: {
      namespace: 'project',
      projectKey: paths.projectKey,
      organId: id('organ', 'memory-rcc-organ'),
      taskId: id('task', 'memory-rcc-bound-task'),
    },
  });
  const driver = 'start' in value ? value : value.driver;
  assert.equal(driver.kind, 'humanagent.provider-agent-driver');
  await rm(root, { recursive: true, force: true });
});

test('rcc memory-role driver parses provider output as a MemoryCurationResult and stays a separate execution', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-rcc-curation-');
  await writeFile(join(workspace, 'AGENTS.md'), '# RCC memory project\n', 'utf8');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  await appendFile(join(controlRoot, 'config.toml'), [
    '',
    '[[agents]]',
    'agentId = "memory-rcc"',
    'roleId = "memory"',
    'templateRef = "builtin/memory@1.0.0"',
    'driverRef = "rcc"',
    'skills = ["history-search", "novelty-review", "recurrence-review"]',
    'tools = ["memory.search", "memory.ask", "task.history", "session.history"]',
    'permissions = ["memory.read", "memory.propose"]',
    'memoryScopes = ["task", "organ", "approved-global"]',
    'resourceClass = "background"',
    '',
  ].join('\n'), 'utf8');
  const reloaded = await loadConfiguration(paths);
  const port = new MemoryCurationReplayPort(fakeExecutionBinding());
  const driverFor = memoryDriverFactory({
    paths,
    configuration: reloaded,
    workspace: paths.workspaceCwd,
    rcc: { port, binding: fakeExecutionBinding(), inputRefs: ['humanagent://memory/project/rcc-curation'] },
  });
  assert.ok(driverFor);
  const taskId = id('task', 'session-memory-rcc-curation');
  const operationId = id('operation', 'memory-rcc-curation-operation');
  const organId = id('organ', 'memory-rcc-curation-organ');
  const scope = { namespace: 'project' as const, projectKey: paths.projectKey, organId, taskId };
  const sourceRef = 'humanagent://memory/rcc-curation/source';
  const sourceText = 'rcc curation evidence';
  const sourceDigest = `sha256:${createHash('sha256').update(sourceText).digest('hex')}`;
  const prompt = {
    promptRef: 'project-memory-audit',
    canonicalRef: `humanagent://prompt/${paths.projectKey}/project-memory-audit`,
    revision: '1',
    digest: `sha256:${createHash('sha256').update('# Audit\n').digest('hex')}`,
    loadedAt: '2026-01-01T00:00:00.000Z',
  };
  // The composed rcc driver runs an analysis round on the admitted operation
  // identity and its provider output is the curation the memory owner parses.
  const value = await driverFor!({
    taskId,
    operationId,
    executionEpoch: 1,
    assignmentId: `memory-analysis:${operationId.value}`,
    scope,
  });
  const driver = 'start' in value ? value : value.driver;
  assert.equal(driver.kind, 'humanagent.provider-agent-driver');
  await driver.start({
    runtimeId: `memory-analysis:${operationId.value}`,
    taskId,
    executionEpoch: 1,
    assignmentId: `memory-analysis:${operationId.value}`,
    organId,
    operationId,
  });
  await driver.submit({
    taskId,
    executionEpoch: 1,
    assignmentId: `memory-analysis:${operationId.value}`,
    payload: {
      operationId: operationId.value,
      prompt,
      sourceRefs: [sourceRef],
      sourceDigests: [sourceDigest],
    },
  });
  const observed: string[] = [];
  for await (const event of driver.observe({ runtimeId: `memory-analysis:${operationId.value}` })) {
    if (event.kind === 'provider.output' && event.summary) observed.push(event.summary);
    if (event.terminalState !== undefined) break;
  }
  const closure = await driver.settle({ runtimeId: `memory-analysis:${operationId.value}`, executionEpoch: 1 });
  assert.equal(closure.state, 'succeeded');
  assert.equal(observed.length, 1);
  const curation = JSON.parse(observed[0]!) as Record<string, unknown>;
  assert.equal(curation.outcome, 'candidate');
  assert.equal(curation.candidateId, 'rcc-memory-candidate');
  assert.deepEqual(curation.sourceRefs, [sourceRef]);
  // The provider round carries the admitted memory-analysis identity, never the
  // main operation identity, and the driver never borrows the main epoch.
  assert.deepEqual(port.startedRounds, [`memory-analysis:${operationId.value}`]);
  assert.deepEqual(port.submissions, []);
  await rm(root, { recursive: true, force: true });
});

test('rcc memory-role driver consumes a real curation end to end and exposes model analysis', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-rcc-consume-');
  await writeFile(join(workspace, 'AGENTS.md'), '# RCC memory consume\n', 'utf8');
  const upstream = await memoryUpstream('memory.rcc.model');
  const fixtureRoot = join(homedir(), '.humanagent', 'test-fixtures', 'provider-g-memory-consumer-m4-20261013');
  await mkdir(fixtureRoot, { recursive: true });
  const evidenceRoot = await mkdtemp(join(fixtureRoot, 'memory-evidence-'));
  const runtime = await openRuntime({ controlRoot, workspace, plan: 'default', sessionId: 'session-memory-rcc-consume' });
  const { paths } = runtime;
  let primaryError: unknown;
  const admittedPorts: ExecutionRuntimePort[] = [];
  const closeReceipts: ProviderCloseResult[] = [];
  const compositions: Awaited<ReturnType<typeof prepareAgentProvider>>[] = [];
  const settlements: ProviderSettlement[] = [];
  const lifecycle: string[] = [];
  try {
  await appendFile(join(controlRoot, 'config.toml'), [
    '',
    '[[agents]]',
    'agentId = "memory-rcc"',
    'roleId = "memory"',
    'templateRef = "builtin/memory@1.0.0"',
    'driverRef = "rcc"',
    'provider.provider = "rcc"',
    'provider.binding = "memory-rcc-binding"',
    'provider.protocol = "responses"',
    'provider.model = "memory.rcc.model"',
    'provider.route = "memory-rcc-route"',
    `provider.baseUrl = "${upstream.baseUrl}"`,
    'skills = ["history-search", "novelty-review", "recurrence-review"]',
    'tools = ["memory.search", "memory.ask", "task.history", "session.history"]',
    'permissions = ["memory.read", "memory.propose"]',
    'memoryScopes = ["task", "organ", "approved-global"]',
    'resourceClass = "background"',
    '',
  ].join('\n'), 'utf8');
  const reloaded = await loadConfiguration(paths);
  // Each NEW memory analysis is prepared through the actual production factory
  // callback and admitted on its own composition, so no port is shared between
  // two different analysis operations. The real producer probes the local
  // upstream and the release closes the real adapter port.
  const prepare = async (input: { readonly roleId: AgentRole; readonly configuredAgentId?: string }) => {
    assert.equal(input.roleId, 'memory');
    // The actual memory agent id, not a role-only guess, reaches preparation.
    assert.equal(input.configuredAgentId, 'memory-rcc');
    const composition = await prepareAgentProvider({
      roleId: input.roleId,
      configuredAgentId: input.configuredAgentId,
      agentProviderBindings: reloaded.agentProviderBindings,
      evidenceRoot,
    });
    admittedPorts.push(composition.port);
    compositions.push(composition);
    assert.equal(composition.source, 'rcc');
    assert.equal(composition.binding.modelRef, 'memory.rcc.model');
    const originalSettle = composition.port.settle.bind(composition.port);
    composition.port.settle = async (request) => {
      const receipt = await originalSettle(request);
      settlements.push(receipt);
      lifecycle.push('settle');
      return receipt;
    };
    const originalClose = composition.port.close.bind(composition.port);
    composition.port.close = async (binding: ProviderBinding) => {
      assert.ok(settlements.some((receipt) => receipt.state === 'succeeded'), 'release follows actual settlement');
      const receipt = await originalClose(binding);
      closeReceipts.push(receipt);
      lifecycle.push('close');
      return receipt;
    };
    return composition;
  };
  const driverFor = memoryDriverFactory({
    paths,
    configuration: reloaded,
    workspace: paths.workspaceCwd,
    inputRefs: ['humanagent://memory/project/rcc-consume'],
    prepareAgentProvider: prepare,
  })!;
  const taskId = id('task', 'session-memory-rcc-consume');
  const memory = await composeMemoryRuntime({
    paths,
    configuration: reloaded,
    workspaceCwd: paths.workspaceCwd,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    auditPromptRoot: join(paths.controlRoot, 'memory-audit'),
    auditPromptRef: 'project-memory-audit',
    autoUpdate: false,
    driverFor,
    binding: {
      bindingRef: 'memory-binding:rcc-consume',
      projectKey: paths.projectKey,
      executionEpoch: 1,
      scope: {
        namespace: 'project',
        projectKey: paths.projectKey,
        organId: id('organ', `agent-${reloaded.effective.project?.defaultAgent ?? reloaded.agentRoster[0]!.agentId}`),
        taskId,
      },
      taskId,
      mainAgentId: 'memory-rcc-consume-main',
      actor: { actorId: 'memory-agent', roleId: 'memory', permissions: ['memory.read', 'memory.propose'], projectKey: paths.projectKey },
    },
  });
    await mkdir(join(paths.controlRoot, 'memory-audit'), { recursive: true });
    await writeFile(join(paths.controlRoot, 'memory-audit', 'project-memory-audit.md'), '# Audit\n', 'utf8');
    await new SessionStore(paths).append(
      'session-memory-rcc-consume',
      { type: 'session.state', state: 'running' },
      runtime.lock,
    );
    const resultOne = await runAgentOperation({
      paths,
      configuration: reloaded,
      workspace,
      sessionId: 'session-memory-rcc-consume',
      plan: 'default',
      prompt: 'consume rcc memory curation',
      memoryBoundaryPublisher: memory.publisher,
    });
    const resultTwo = await runAgentOperation({
      paths,
      configuration: reloaded,
      workspace,
      sessionId: 'session-memory-rcc-consume',
      plan: 'default',
      prompt: 'consume a second rcc memory curation',
      memoryBoundaryPublisher: memory.publisher,
    });
    assert.ok(resultTwo.checkpoint.id.value !== resultOne.checkpoint.id.value);
    const posts = () => upstream.wires.filter((wire) => wire.method === 'POST').length;
    const postsBeforeConsume = posts();
    const consumed = await memory.consume();
    assert.equal(consumed.retries.length, 0, JSON.stringify(consumed.retries));
    assert.equal(consumed.committed.length, 2);
    assert.ok(consumed.committed.every((receipt) => receipt.disposition === 'applied'));
    assert.equal(posts(), postsBeforeConsume + 2);
    // Both NEW analysis operations were admitted on their own real ports; the
    // prepare callback received the actual memory agent id, and each later
    // closes its own resource.
    assert.equal(admittedPorts.length, 2);
    assert.ok(admittedPorts[0] !== admittedPorts[1]);
    assert.equal(closeReceipts.length, 2);
    assert.ok(closeReceipts.every((receipt) => receipt.state === 'closed'));
    assert.equal(settlements.length, 2);
    assert.deepEqual(lifecycle, ['settle', 'close', 'settle', 'close']);
    assert.ok(settlements.every((receipt) => receipt.state === 'succeeded'));
    assert.ok(settlements.every((receipt) => receipt.resourceRelease.state === 'released' && receipt.persistence.state === 'committed'));
    for (const receipt of settlements) assert.match(receipt.runtimeId, /^memory-analysis:memory-analysis-/);
    assert.ok(settlements[0]!.operationId.value !== settlements[1]!.operationId.value);
    assert.ok(settlements[0]!.runtimeId !== settlements[1]!.runtimeId);
    assert.ok(settlements.every((receipt) => receipt.taskId.value === taskId.value));
    assert.deepEqual(upstream.wires.filter((wire) => wire.method === 'GET').map((wire) => wire.path),
      ['/health', '/v1/models', '/health', '/v1/models']);
    const modelPosts = upstream.wires.filter((wire) => wire.method === 'POST');
    for (const wire of modelPosts) {
      assert.equal(wire.path, '/v1/responses');
      const sent: { model: string; input: { content: { text: string }[] }[] } = JSON.parse(wire.body);
      assert.equal(sent.model, 'memory.rcc.model');
      const business: { sourceRefs: string[] } = JSON.parse(sent.input[0]!.content[0]!.text);
      assert.ok(business.sourceRefs.length > 0);
    }
    // Provider terminal is not task success: the session is still running until
    // the checkpoint owner settles it explicitly.
    assert.equal((await new SessionStore(paths).open('session-memory-rcc-consume')).state, 'running');
    const state = await memory.reviewState();
    assert.equal(state.analysis.mode, 'model');
    assert.equal(state.analysis.state, 'succeeded');
    assert.equal(state.analysis.operationRef, `memory-analysis:memory-binding:rcc-consume:checkpoint-${resultTwo.checkpoint.id.value}`);
    assert.equal(state.autoUpdate, false);
    assert.equal(state.candidates.length, 2);
    for (const candidate of state.candidates) {
      // The memory owner assigns the durable candidate identity; the provider's
      // candidateId is never authoritative for the report.
      assert.match(candidate.candidateId ?? '', /^memory-analysis:/);
      assert.equal(candidate.state, 'candidate');
      assert.equal(candidate.namespace, 'project');
      assert.equal(candidate.projectKey, paths.projectKey);
      assert.equal(candidate.taskId, taskId.value);
    }
    // A local readiness refusal keeps the accepted candidates and retries the
    // unstarted analysis without dispatching it to the model.
    upstream.deny();
    const resultThree = await runAgentOperation({
      paths,
      configuration: reloaded,
      workspace,
      sessionId: 'session-memory-rcc-consume',
      plan: 'default',
      prompt: 'consume a refused rcc memory curation',
      memoryBoundaryPublisher: memory.publisher,
    });
    const postsBeforeRefusal = posts();
    const refused = await memory.consume();
    assert.equal(refused.committed.length, 0);
    assert.equal(refused.retries.length, 1);
    assert.equal(posts(), postsBeforeRefusal);
    const waiting = await memory.reviewState();
    assert.equal(waiting.analysis.state, 'waiting');
    assert.equal(waiting.candidates.length, 2);
    upstream.allow();
    await new Promise<void>((resolve) => setTimeout(resolve, Math.max(0,
      Date.parse(refused.retries[0]!.nextAttemptAt) - Date.now() + 1)));
    const retried = await memory.consume();
    assert.equal(retried.retries.length, 0, JSON.stringify({ retries: retried.retries, analysis: (await memory.reviewState()).analysis }));
    assert.equal(retried.committed.length, 1);
    assert.equal(posts(), postsBeforeConsume + 3);
    assert.equal(closeReceipts.length, 3);
    assert.ok(closeReceipts.every((receipt) => receipt.state === 'closed'));
    const after = await memory.reviewState();
    assert.equal(after.analysis.state, 'succeeded');
    assert.equal(after.candidates.length, 3);
    console.log(JSON.stringify({ admittedPorts: admittedPorts.length, settlements, closeReceipts,
      probes: upstream.wires.filter((wire) => wire.method === 'GET'), modelPosts: posts(),
      refusal: refused.retries, candidates: after.candidates }));
    await settleSessionOutcome(runtime, resultThree.checkpoint.outcome, resultThree.checkpoint.id.value);
  } catch (error: unknown) {
    primaryError = error;
    throw error;
  } finally {
    let cleanupError: unknown;
    for (const composition of compositions) {
      try {
        assert.equal((await composition.port.close(composition.binding)).state, 'closed');
      } catch (error) {
        cleanupError ??= error;
      }
    }
    try {
      await upstream.close();
    } catch (error) {
      cleanupError = error;
    }
    try {
      await runtime.lock.release();
    } catch {
      // The successful settlement path already released the session lock.
    }
    if (cleanupError === undefined) {
      try {
        await rm(root, { recursive: true, force: true });
        await rm(evidenceRoot, { recursive: true, force: true });
        console.log('Memory cleanup: owned ports closed; listener closed; owned fixture roots removed');
      } catch (error) {
        cleanupError = error;
      }
    }
    if (cleanupError !== undefined) {
      if (primaryError !== undefined) console.error('Memory cleanup failure; original failure preserved', cleanupError);
      else throw cleanupError;
    }
  }
});

test('CLI serve binds the configured memory-role driver into its memory runtime', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-serve-memory-driver-');
  await appendFile(join(controlRoot, 'config.toml'), [
    '',
    '[[agents]]',
    'agentId = "memory-serve"',
    'roleId = "memory"',
    'templateRef = "builtin/memory@1.0.0"',
    'driverRef = "fake"',
    'skills = ["history-search", "novelty-review", "recurrence-review"]',
    'tools = ["memory.search", "memory.ask", "task.history", "session.history"]',
    'permissions = ["memory.read", "memory.propose"]',
    'memoryScopes = ["task", "organ", "approved-global"]',
    'resourceClass = "background"',
    '',
  ].join('\n'), 'utf8');
  const child = spawn(process.execPath, [
    join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js'),
    'serve', '--workspace', workspace, '--control-root', controlRoot, '--mode', 'fake', '--port', '0',
  ], { cwd: process.cwd(), stdio: ['ignore', 'pipe', 'pipe'] });
  let stderr = '';
  child.stderr.on('data', (chunk: Uint8Array) => { stderr += String(chunk); });
  try {
    const launched = await new Promise<{ readonly memoryAnalysisMode?: string }>((resolve, reject) => {
      let output = '';
      const timeout = setTimeout(() => reject(new Error(`serve startup timed out: ${output}; stderr=${stderr}`)), 5_000);
      child.stdout.on('data', (chunk: Uint8Array) => {
        output += String(chunk);
        try {
          const parsed = JSON.parse(output.trim()) as { readonly memoryAnalysisMode?: string };
          if (!parsed.memoryAnalysisMode) return;
          clearTimeout(timeout);
          resolve(parsed);
        } catch {
          // Wait for the complete startup JSON object.
        }
      });
      child.once('error', reject);
      child.once('exit', (code) => reject(new Error(`serve exited before startup (${String(code)}): stderr=${stderr}`)));
    });
    assert.equal(launched.memoryAnalysisMode, 'model');
  } finally {
    child.kill('SIGTERM');
    if (child.exitCode === null) await new Promise<void>((resolve) => child.once('exit', () => resolve()));
    await rm(root, { recursive: true, force: true });
  }
});

test('memory composition connects an injected memory driver to checkpoint analysis', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-composition-driver-');
  await writeFile(join(workspace, 'AGENTS.md'), '# Composition project\n', 'utf8');
  const runtime = await openRuntime({
    controlRoot,
    workspace,
    plan: 'default',
    sessionId: 'session-memory-composition-driver',
  });
  const { paths, configuration } = runtime;
  const taskId = id('task', 'session-memory-composition-driver');
  const driver = new MemoryAnalysisDriver();
  const memory = await composeMemoryRuntime({
    paths,
    configuration,
    workspaceCwd: paths.workspaceCwd,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    auditPromptRoot: join(paths.controlRoot, 'memory-audit'),
    auditPromptRef: 'project-memory-audit',
    autoUpdate: false,
    driverFor: ({ assignmentId }) => {
      assert.match(assignmentId, /^memory-analysis:/);
      return driver;
    },
    binding: {
      bindingRef: 'memory-binding:composition-driver',
      projectKey: paths.projectKey,
      executionEpoch: 1,
      scope: {
        namespace: 'project',
        projectKey: paths.projectKey,
        organId: id('organ', `agent-${configuration.effective.project?.defaultAgent ?? configuration.agentRoster[0]!.agentId}`),
        taskId,
      },
      taskId,
      mainAgentId: 'composition-driver-main',
      actor: {
        actorId: 'memory-agent',
        roleId: 'memory',
        permissions: ['memory.read', 'memory.propose'],
        projectKey: paths.projectKey,
      },
    },
  });
  try {
    await mkdir(join(paths.controlRoot, 'memory-audit'), { recursive: true });
    await writeFile(join(paths.controlRoot, 'memory-audit', 'project-memory-audit.md'), '# Audit\n', 'utf8');
    await new SessionStore(paths).append(
      'session-memory-composition-driver',
      { type: 'session.state', state: 'running' },
      runtime.lock,
    );
    const result = await runAgentOperation({
      paths,
      configuration,
      workspace,
      sessionId: 'session-memory-composition-driver',
      plan: 'default',
      prompt: 'complete composition analysis',
      memoryBoundaryPublisher: memory.publisher,
    });
    const consumed = await memory.consume();
    assert.equal(consumed.committed.length, 1);
    assert.equal(consumed.committed[0]?.disposition, 'applied');
    assert.deepEqual(
      driver.events.map((event) => event.split(':')[0]),
      ['start', 'submit', 'observe', 'settle'],
      JSON.stringify((await memory.reviewState()).analysis),
    );
    const feedback = await memory.journal.readEvents({
      streamId: `memory-feedback:${taskId.value}`,
      afterSequence: 0,
      limit: 10,
    });
    assert.equal(feedback.length, 1);
    assert.equal(feedback[0]?.kind, 'memory.candidate.review-required');
    assert.equal(typeof feedback[0]?.payload?.analysisRef, 'string');
    assert.equal(typeof feedback[0]?.payload?.candidateId, 'string');
    assert.equal('operationId' in (feedback[0]?.payload ?? {}), false);
    assert.equal('nextAction' in (feedback[0]?.payload ?? {}), false);
    const reviewState = await memory.reviewState();
    assert.deepEqual(reviewState.analysis, {
      mode: 'model',
      state: 'succeeded',
      operationRef: `memory-analysis:memory-binding:composition-driver:checkpoint-${result.checkpoint.id.value}`,
    });
    assert.equal(reviewState.autoUpdate, false);
    assert.equal(reviewState.candidates.length, 1);
    assert.equal(reviewState.candidates[0]?.candidateId, feedback[0]?.payload?.candidateId);
    assert.equal(reviewState.candidates[0]?.namespace, 'project');
    assert.equal(reviewState.candidates[0]?.projectKey, paths.projectKey);
    assert.equal(reviewState.candidates[0]?.taskId, taskId.value);
    assert.equal(reviewState.candidates[0]?.sourceRefs.length, 1);
    await settleSessionOutcome(runtime, result.checkpoint.outcome, result.checkpoint.id.value);
  } finally {
    try {
      await runtime.lock.release();
    } catch {
      // The successful settlement path already released the session lock.
    }
    await rm(root, { recursive: true, force: true });
  }
});

test('serve entry publishes a task-scoped checkpoint through the task-bound consumer', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-serve-entry-');
  await writeFile(join(workspace, 'AGENTS.md'), '# Serve entry task memory\n', 'utf8');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const auditPromptRoot = join(paths.controlRoot, 'memory-audit');
  await mkdir(auditPromptRoot, { recursive: true });
  await writeFile(join(auditPromptRoot, 'project-memory-audit.md'), '# Memory audit\n', 'utf8');
  const driver = new MemoryAnalysisDriver();
  const checkpointRoot = join(paths.checkpointsRoot, 'ui-runtime');
  const checkpointFile = (taskId: ReturnType<typeof id<'task'>>, cycleId: ReturnType<typeof id<'cycle'>>) =>
    join(checkpointRoot, 'fake', `task-${taskId.value}-cycle-${cycleId.value}.jsonl`);
  const memory = await composeMemoryRuntime({
    paths,
    configuration,
    workspaceCwd: paths.workspaceCwd,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    auditPromptRoot,
    auditPromptRef: 'project-memory-audit',
    autoUpdate: false,
    driverFor: () => driver,
    taskEvidence: filesystemTaskEvidence({
      journalPath: join(paths.checkpointsRoot, 'ui-runtime', 'fake', 'ui-runtime-journal.jsonl'),
    }),
    checkpointEvidence: {
      readCommitted: ({ checkpoint }) => readCommittedCheckpoint({
        filePath: checkpointFile(checkpoint.scope.taskId!, checkpoint.scope.cycleId!),
        scope: checkpoint.scope,
        checkpointId: checkpoint.id,
      }),
      readEvidence: ({ evidence }) => readCheckpointEvidence({
        filePath: checkpointFile(evidence.scope.taskId!, evidence.scope.cycleId!),
        scope: evidence.scope,
        evidence,
      }),
    },
    binding: {
      bindingRef: `memory-ui:${paths.projectKey}`,
      projectKey: paths.projectKey,
      executionEpoch: 1,
      scope: {
        namespace: 'project',
        projectKey: paths.projectKey,
        organId: id('organ', 'humanagent-ui'),
      },
      interactionScopeId: `runtime:${paths.projectKey}`,
      mainAgentId: 'humanagent-ui',
      actor: {
        actorId: 'memory-agent',
        roleId: 'memory',
        permissions: ['memory.read', 'memory.propose'],
        projectKey: paths.projectKey,
      },
    },
  });
  const attention: AttentionPort = {
    async publish(input) {
      return { attentionId: input.attentionId, delivered: true };
    },
    async resolve(input) {
      return { attentionId: input.attentionId, delivered: true };
    },
  };
  const journalPath = join(checkpointRoot, 'fake', 'ui-runtime-journal.jsonl');
  const journal = new UiRuntimeJournal(journalPath);
  const service = new UiRuntimeService({
    mode: 'fake',
    organId: id('organ', 'humanagent-ui'),
    binding: fakeExecutionBinding(),
    port: new FakeReplayExecutionRuntimePort({ binding: fakeExecutionBinding(), stepDelayMs: 1 }),
    checkpointStoreFor: (taskId, cycleId) => new FileCheckpointStore(checkpointFile(taskId, cycleId)),
    attentionPort: attention,
    providerState: 'ready',
    runtimeComposition: {
      admitExecution: async () => {},
    },
    explicitBrainInterpreter: {
      async interpret() {
        throw new Error('explicit brain is not used in this test');
      },
    },
    journal,
    closurePort: journal,
    memory: {
      coordinator: memory.composition.coordinator,
      backend: memory.composition.backend,
      projectKey: paths.projectKey,
      interaction: memory.composition.interaction,
      bindingRef: memory.composition.bindingRef,
      roleId: 'review',
      reviewState: memory.reviewState,
      checkpointBoundary: {
        // This mirrors the serve CLI checkpoint boundary branch.
        publish: async ({ checkpoint, recordDigest }) => {
          if (checkpoint.scope.taskId !== undefined) {
            await memory.boundaryPublisher.publishTask({ checkpoint, recordDigest: recordDigest!, trigger: 'completion' });
          } else {
            await memory.boundaryPublisher.publish({ checkpoint, recordDigest: recordDigest!, trigger: 'completion' });
          }
          await memory.consume();
        },
      },
    },
  });
  try {
    const task = service.createTask({
      title: 'serve entry task-bound memory',
      directive: 'teach the task-bound memory consumer a reusable serve lesson',
    });
    service.startExecution(task.taskId, { prompt: 'complete through the serve entry boundary' });
    await waitFor(() => {
      const dashboard = service.taskDashboard(task.taskId);
      assert.equal(dashboard.state, 'succeeded', `blocked: ${JSON.stringify(dashboard.error)}`);
    });
    await waitFor(() => assert.deepEqual(
      driver.events.map((event) => event.split(':')[0]),
      ['start', 'submit', 'observe', 'settle'],
      'task-bound memory analysis did not reach the provider driver',
    ));
    const reviewState = await memory.reviewState();
    assert.equal(reviewState.analysis.state, 'succeeded');
    assert.equal(reviewState.candidates.length, 1);
    assert.equal(reviewState.candidates[0]?.taskId, task.taskId.value);
    const taskEvents = await memory.journal.readEvents({
      streamId: `memory-boundaries:task:${task.taskId.value}`,
      afterSequence: 0,
      limit: 10,
    });
    assert.equal(taskEvents.length, 1);
    assert.equal(taskEvents[0]?.kind, 'memory.analysis.requested');
    assert.match(taskEvents[0]?.summary ?? '', /teach the task-bound memory consumer a reusable serve lesson/);
    assert.equal(
      taskEvents[0]?.evidenceRefs.some((ref) => ref.locator.startsWith('humanagent://task/')),
      true,
    );
    const runEvidenceRef = taskEvents[0]?.evidenceRefs.find((ref) => ref.locator.startsWith('fake/'));
    if (!runEvidenceRef) throw new Error('task-bound run evidence ref is missing');
    assert.equal(
      taskEvents[0]?.evidenceRefs.some((ref) => ref.locator.startsWith('humanagent://checkpoint/')),
      true,
    );
    const taskEvidence = filesystemTaskEvidence({ journalPath });
    const resolved = await taskEvidence.readEvidence!({ evidence: runEvidenceRef });
    assert.equal(resolved.sourceRef, runEvidenceRef.locator);
    assert.equal(resolved.sourceDigest, runEvidenceRef.digest);
    assert.match(resolved.text, /fake\//);
    assert.match(
      driver.observations[0] ?? '',
      /teach the task-bound memory consumer a reusable serve lesson/,
    );
    assert.match(driver.observations[0] ?? '', /complete through the serve entry boundary/);
    assert.match(driver.observations[0] ?? '', /fake replay: final output chunk 2/);
    assert.equal(reviewState.analysis.state, 'succeeded');
    assert.equal(reviewState.candidates[0]?.state, 'candidate');
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('task-bound memory evidence stays bound to its own execution across delayed consumption', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-task-evidence-binding-');
  await writeFile(join(workspace, 'AGENTS.md'), '# Task evidence binding\n', 'utf8');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const auditPromptRoot = join(paths.controlRoot, 'memory-audit');
  await mkdir(auditPromptRoot, { recursive: true });
  await writeFile(join(auditPromptRoot, 'project-memory-audit.md'), '# Memory audit\n', 'utf8');
  const originalDirective = 'record the original task-bound directive';
  const originalInput = 'complete the first execution before any task edit';
  const editedDirective = 'the directive was edited after the first execution';
  const editedInput = 'complete a later execution the earlier checkpoint never saw';
  const latestDirective = 'a third edit lands between publish and consume';
  const driver = new MemoryAnalysisDriver();
  const checkpointRoot = join(paths.checkpointsRoot, 'ui-runtime');
  const journalPath = join(checkpointRoot, 'fake', 'ui-runtime-journal.jsonl');
  const checkpointFile = (taskId: ReturnType<typeof id<'task'>>, cycleId: ReturnType<typeof id<'cycle'>>) =>
    join(checkpointRoot, 'fake', `task-${taskId.value}-cycle-${cycleId.value}.jsonl`);
  const taskEvidence = filesystemTaskEvidence({ journalPath });
  const memory = await composeMemoryRuntime({
    paths,
    configuration,
    workspaceCwd: paths.workspaceCwd,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    auditPromptRoot,
    auditPromptRef: 'project-memory-audit',
    autoUpdate: false,
    driverFor: () => driver,
    taskEvidence,
    checkpointEvidence: {
      readCommitted: ({ checkpoint }) => readCommittedCheckpoint({
        filePath: checkpointFile(checkpoint.scope.taskId!, checkpoint.scope.cycleId!),
        scope: checkpoint.scope,
        checkpointId: checkpoint.id,
      }),
      readEvidence: ({ evidence }) => readCheckpointEvidence({
        filePath: checkpointFile(evidence.scope.taskId!, evidence.scope.cycleId!),
        scope: evidence.scope,
        evidence,
      }),
    },
    binding: {
      bindingRef: `memory-ui:${paths.projectKey}`,
      projectKey: paths.projectKey,
      executionEpoch: 1,
      scope: {
        namespace: 'project',
        projectKey: paths.projectKey,
        organId: id('organ', 'humanagent-ui'),
      },
      interactionScopeId: `runtime:${paths.projectKey}`,
      mainAgentId: 'humanagent-ui',
      actor: {
        actorId: 'memory-agent',
        roleId: 'memory',
        permissions: ['memory.read', 'memory.propose'],
        projectKey: paths.projectKey,
      },
    },
  });
  const attention: AttentionPort = {
    async publish(input) {
      return { attentionId: input.attentionId, delivered: true };
    },
    async resolve(input) {
      return { attentionId: input.attentionId, delivered: true };
    },
  };
  // Boundary publication is deferred so the task can be edited and re-executed
  // before the earlier checkpoint's evidence is consumed.
  const deferred: { checkpoint: Checkpoint; recordDigest: string }[] = [];
  const journal = new UiRuntimeJournal(journalPath);
  const service = new UiRuntimeService({
    mode: 'fake',
    organId: id('organ', 'humanagent-ui'),
    binding: fakeExecutionBinding(),
    port: new FakeReplayExecutionRuntimePort({ binding: fakeExecutionBinding(), stepDelayMs: 1 }),
    checkpointStoreFor: (taskId, cycleId) => new FileCheckpointStore(checkpointFile(taskId, cycleId)),
    attentionPort: attention,
    providerState: 'ready',
    runtimeComposition: {
      admitExecution: async () => {},
    },
    explicitBrainInterpreter: {
      async interpret() {
        throw new Error('explicit brain is not used in this test');
      },
    },
    journal,
    closurePort: journal,
    memory: {
      coordinator: memory.composition.coordinator,
      backend: memory.composition.backend,
      projectKey: paths.projectKey,
      interaction: memory.composition.interaction,
      bindingRef: memory.composition.bindingRef,
      roleId: 'review',
      reviewState: memory.reviewState,
      checkpointBoundary: {
        publish: async ({ checkpoint, recordDigest }) => {
          deferred.push({ checkpoint, recordDigest: recordDigest! });
        },
      },
    },
  });
  try {
    const task = service.createTask({ title: 'task evidence binding', directive: originalDirective });
    service.startExecution(task.taskId, { prompt: originalInput });
    await waitFor(() => assert.equal(
      service.taskDashboard(task.taskId).state,
      'succeeded',
      `first execution blocked: ${JSON.stringify(service.taskDashboard(task.taskId).error)}`,
    ));
    assert.equal(deferred.length, 1);
    const firstCheckpoint = deferred[0]!.checkpoint;

    service.updateTask(task.taskId, { directive: editedDirective });
    service.startExecution(task.taskId, { prompt: editedInput });
    await waitFor(() => assert.equal(
      service.taskDashboard(task.taskId).state,
      'succeeded',
      `second execution blocked: ${JSON.stringify(service.taskDashboard(task.taskId).error)}`,
    ));
    assert.equal(deferred.length, 2);
    assert.equal(deferred[1]!.checkpoint.scope.cycleId?.value !== firstCheckpoint.scope.cycleId?.value, true);

    // Publish the earlier checkpoint only now, then edit the task again so the
    // mutable journal holds different content than the published evidence.
    await memory.boundaryPublisher.publishTask({
      checkpoint: firstCheckpoint,
      recordDigest: deferred[0]!.recordDigest,
      trigger: 'completion',
    });
    service.updateTask(task.taskId, { directive: latestDirective });
    const consumed = await memory.consume();
    assert.equal(consumed.retries.length, 0, JSON.stringify(consumed.retries));
    assert.equal(consumed.dlq.length, 0, JSON.stringify(consumed.dlq));
    const taskStreamId = `memory-boundaries:task:${task.taskId.value}`;
    const applied = consumed.committed.filter((receipt) => receipt.streamId === taskStreamId);
    assert.equal(applied.length, 1);
    assert.equal(applied[0]?.disposition, 'applied', applied[0]?.failureRef);

    const taskEvents = await memory.journal.readEvents({
      streamId: taskStreamId,
      afterSequence: 0,
      limit: 10,
    });
    assert.equal(taskEvents.length, 1);
    assert.match(taskEvents[0]?.summary ?? '', /record the original task-bound directive/);
    const evidenceRef = taskEvents[0]?.evidenceRefs.find((ref) => ref.locator.startsWith('humanagent://task/'));
    if (!evidenceRef) throw new Error('task-bound evidence ref is missing');
    // The locator and scope carry the producing execution, not just the task.
    assert.match(evidenceRef.locator, /\/cycle\//);
    assert.equal(evidenceRef.scope.cycleId?.value, firstCheckpoint.scope.cycleId?.value);

    // The published digest still resolves to the first execution's content, so
    // delayed consumption and recovery cannot re-anchor it to later state.
    const reread = await taskEvidence.readTask({ taskId: task.taskId, scope: evidenceRef.scope });
    const rereadText = JSON.stringify({ directive: reread.directive, input: reread.input, output: reread.output });
    assert.equal(`sha256:${createHash('sha256').update(rereadText).digest('hex')}`, evidenceRef.digest);
    assert.equal(reread.directive, originalDirective);
    assert.equal(reread.input, originalInput);
    assert.equal(rereadText.includes(editedDirective), false);
    assert.equal(rereadText.includes(latestDirective), false);
    assert.equal(rereadText.includes(editedInput), false);

    const admitted = await memory.composition.backend.inspect({ sourceRef: evidenceRef.locator });
    assert.equal(admitted.sourceDigest, evidenceRef.digest);
    assert.equal(admitted.text, rereadText);
    const reviewState = await memory.reviewState();
    assert.equal(reviewState.analysis.state, 'succeeded');
    assert.equal(reviewState.candidates.length, 1);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('memory review state restores the latest durable analysis operation after runtime restart', async () => {
  const sourceRef = 'journal://memory-status/restart';
  const sourceText = 'durable memory status restart evidence';
  const fixture = await createMemoryStatusFixture(
    'humanagent-app-memory-status-restart-',
    new Map([[sourceRef, sourceText]]),
  );
  try {
    const first = await fixture.compose();
    await first.journal.appendEvent({
      publisherId: 'memory-boundary-publisher',
      event: fixture.event('memory-status-restart', sourceRef, sourceText, '2026-09-22T00:00:00.000Z'),
    });
    const consumed = await first.consume();
    assert.equal(consumed.committed.length, 1);
    assert.deepEqual((await first.reviewState()).analysis, {
      mode: 'deterministic',
      state: 'succeeded',
      operationRef: 'memory-analysis:memory-binding:status:memory-status-restart',
    });

    const restarted = await fixture.compose();
    assert.deepEqual((await restarted.reviewState()).analysis, {
      mode: 'deterministic',
      state: 'succeeded',
      operationRef: 'memory-analysis:memory-binding:status:memory-status-restart',
    });
  } finally {
    await rm(fixture.root, { recursive: true, force: true });
  }
});

test('memory review state selects a later retry over an earlier success from the same consume batch', async () => {
  const successRef = 'journal://memory-status/success-before-retry';
  const successText = 'successful evidence before retry';
  const missingRef = 'journal://memory-status/retry';
  const fixture = await createMemoryStatusFixture(
    'humanagent-app-memory-status-retry-',
    new Map([[successRef, successText]]),
  );
  try {
    const memory = await fixture.compose();
    await memory.journal.appendEvent({
      publisherId: 'memory-boundary-publisher',
      event: fixture.event('memory-status-success', successRef, successText, '2026-09-22T00:00:00.000Z'),
    });
    await memory.journal.appendEvent({
      publisherId: 'memory-boundary-publisher',
      event: fixture.event('memory-status-retry', missingRef, 'missing evidence', '2026-09-22T00:00:01.000Z'),
    });
    const consumed = await memory.consume();
    assert.equal(consumed.committed.length, 1);
    assert.equal(consumed.retries.length, 1);
    assert.deepEqual((await memory.reviewState()).analysis, {
      mode: 'deterministic',
      state: 'waiting',
      operationRef: 'memory-analysis:memory-binding:status:memory-status-retry',
      failureRef: 'memory-agent-source-unavailable',
    });
    assert.deepEqual((await (await fixture.compose()).reviewState()).analysis, {
      mode: 'deterministic',
      state: 'waiting',
      operationRef: 'memory-analysis:memory-binding:status:memory-status-retry',
      failureRef: 'memory-agent-source-unavailable',
    });
  } finally {
    await rm(fixture.root, { recursive: true, force: true });
  }
});

test('memory review state replaces a historical retry with the terminal receipt for the same operation across restart', async () => {
  const sourceRef = 'journal://memory-status/retry-then-success';
  const sourceText = 'evidence becomes available before retry';
  const evidence = new Map<string, string>();
  const fixture = await createMemoryStatusFixture(
    'humanagent-app-memory-status-retry-success-',
    evidence,
  );
  try {
    const memory = await fixture.compose();
    await memory.journal.appendEvent({
      publisherId: 'memory-boundary-publisher',
      event: fixture.event('memory-status-retry-success', sourceRef, sourceText, '2026-09-22T00:00:00.000Z'),
    });
    const first = await memory.consume();
    assert.equal(first.retries.length, 1);
    assert.equal((await memory.reviewState()).analysis.state, 'waiting');

    evidence.set(sourceRef, sourceText);
    await new Promise<void>((resolve) => setTimeout(resolve, 1_100));
    const recovered = await memory.consume();
    assert.equal(recovered.committed.length, 1);
    assert.equal(recovered.committed[0]?.disposition, 'applied');
    const succeeded = {
      mode: 'deterministic' as const,
      state: 'succeeded' as const,
      operationRef: 'memory-analysis:memory-binding:status:memory-status-retry-success',
    };
    assert.deepEqual((await memory.reviewState()).analysis, succeeded);
    assert.deepEqual((await (await fixture.compose()).reviewState()).analysis, succeeded);
  } finally {
    await rm(fixture.root, { recursive: true, force: true });
  }
});

test('memory review state selects a later blocked operation over an earlier success from the same consume batch', async () => {
  const firstRef = 'journal://memory-status/success-before-blocked';
  const firstText = 'successful evidence before blocked';
  const blockedRef = 'journal://memory-status/blocked';
  const blockedText = 'blocked memory evidence';
  const fixture = await createMemoryStatusFixture(
    'humanagent-app-memory-status-blocked-',
    new Map([[firstRef, firstText], [blockedRef, blockedText]]),
  );
  try {
    const memory = await fixture.compose();
    await memory.journal.appendEvent({
      publisherId: 'memory-boundary-publisher',
      event: fixture.event('memory-status-success', firstRef, firstText, '2026-09-22T00:00:00.000Z'),
    });
    const blockedEvent = await memory.journal.appendEvent({
      publisherId: 'memory-boundary-publisher',
      event: fixture.event('memory-status-blocked', blockedRef, blockedText, '2026-09-22T00:00:01.000Z'),
    });
    const operationRef = 'memory-analysis:memory-binding:status:memory-status-blocked';
    await memory.journal.commitBarrierIntent({
      consumerKey: fixture.binding.bindingRef,
      messageId: blockedEvent.messageId,
      streamId: blockedEvent.streamId,
      handledSequence: blockedEvent.sequence,
      intent: {
        consumerKey: fixture.binding.bindingRef,
        messageId: blockedEvent.messageId,
        disposition: 'applied',
        completionMode: 'operation-barrier',
        internalEffectFacts: ['memory-analysis-request:memory-status-blocked'],
        externalOperationRefs: [operationRef],
      },
    });
    await memory.journal.commitExternalOperation({
      operationRef,
      consumerKey: fixture.binding.bindingRef,
      messageId: blockedEvent.messageId,
      state: 'pending',
    });
    await memory.journal.commitExternalOperation({
      operationRef,
      consumerKey: fixture.binding.bindingRef,
      messageId: blockedEvent.messageId,
      state: 'unknown',
    });
    const consumed = await memory.consume();
    assert.equal(consumed.committed.length, 1);
    assert.equal(consumed.blocked.length, 1);
    assert.deepEqual((await memory.reviewState()).analysis, {
      mode: 'deterministic',
      state: 'unknown',
      operationRef,
      failureRef: 'unknown-side-effect',
    });
    assert.deepEqual((await (await fixture.compose()).reviewState()).analysis, {
      mode: 'deterministic',
      state: 'unknown',
      operationRef,
      failureRef: 'unknown-side-effect',
    });
  } finally {
    await rm(fixture.root, { recursive: true, force: true });
  }
});

test('memory review state restores a durable failed analysis operation after runtime restart', async () => {
  const sourceRef = 'journal://memory-status/failed';
  const sourceText = 'failed memory evidence';
  const fixture = await createMemoryStatusFixture(
    'humanagent-app-memory-status-failed-',
    new Map([[sourceRef, sourceText]]),
  );
  try {
    const memory = await fixture.compose();
    const event = await memory.journal.appendEvent({
      publisherId: 'memory-boundary-publisher',
      event: fixture.event('memory-status-failed', sourceRef, sourceText, '2026-09-22T00:00:00.000Z'),
    });
    const operationRef = 'memory-analysis:memory-binding:status:memory-status-failed';
    await memory.journal.commitExternalOperation({
      operationRef,
      consumerKey: fixture.binding.bindingRef,
      messageId: event.messageId,
      state: 'pending',
    });
    await memory.journal.commitExternalOperation({
      operationRef,
      consumerKey: fixture.binding.bindingRef,
      messageId: event.messageId,
      state: 'failed',
      failureRef: 'memory-agent-analysis-unavailable',
    });
    assert.deepEqual((await (await fixture.compose()).reviewState()).analysis, {
      mode: 'deterministic',
      state: 'failed',
      operationRef,
      failureRef: 'memory-agent-analysis-unavailable',
    });
  } finally {
    await rm(fixture.root, { recursive: true, force: true });
  }
});

test('memory review state exposes a typed terminal failure for interaction-bound model analysis', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-interaction-provider-');
  await writeFile(join(workspace, 'AGENTS.md'), '# Interaction provider analysis\n', 'utf8');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const configuration = await loadConfiguration(paths);
  const auditPromptRoot = join(paths.controlRoot, 'memory-audit');
  await mkdir(auditPromptRoot, { recursive: true });
  await writeFile(join(auditPromptRoot, 'project-memory-audit.md'), '# Memory audit\n', 'utf8');
  const sourceRef = 'journal://memory-status/interaction-provider';
  const sourceText = 'interaction-bound evidence for a model analysis request';
  const driver = new MemoryAnalysisDriver();
  const compose = () => composeMemoryRuntime({
    paths,
    configuration,
    workspaceCwd: paths.workspaceCwd,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    auditPromptRoot,
    auditPromptRef: 'project-memory-audit',
    autoUpdate: false,
    driverFor: () => driver,
    evidenceSource: {
      read: async ({ evidence: requested }) => {
        if (requested.locator !== sourceRef) throw new Error(`missing evidence: ${requested.locator}`);
        return { sourceRef: requested.locator, sourceDigest: requested.digest!, text: sourceText };
      },
    },
    binding: {
      bindingRef: 'memory-binding:interaction-provider',
      projectKey: paths.projectKey,
      executionEpoch: 1,
      scope: {
        namespace: 'project',
        projectKey: paths.projectKey,
        organId: id('organ', 'humanagent-ui'),
      },
      interactionScopeId: `runtime:${paths.projectKey}`,
      mainAgentId: 'humanagent-ui',
      actor: {
        actorId: 'memory-agent',
        roleId: 'memory',
        permissions: ['memory.read', 'memory.propose'],
        projectKey: paths.projectKey,
      },
    },
  });
  try {
    const memory = await compose();
    await memory.journal.appendEvent({
      publisherId: 'memory-boundary-publisher',
      event: createMemoryAnalysisRequestedEvent({
        messageId: 'memory-interaction-provider',
        streamId: `memory-boundaries:interaction:runtime:${paths.projectKey}`,
        scope: { organId: id('organ', 'humanagent-ui') },
        occurredAt: '2026-09-22T00:00:00.000Z',
        summary: 'analyze interaction-bound evidence with a model driver configured',
        evidenceRefs: [{
          evidenceId: id('evidence', 'memory-interaction-provider'),
          kind: 'operation',
          source: 'test',
          locator: sourceRef,
          digest: `sha256:${createHash('sha256').update(sourceText).digest('hex')}`,
          scope: { organId: id('organ', 'humanagent-ui') },
        }],
        executionEpoch: 1,
        trigger: 'completion',
        candidateCategory: 'project-fact',
      }),
    });
    const consumed = await memory.consume();
    assert.equal(consumed.retries.length, 0);
    assert.equal(consumed.committed.length, 1);
    assert.equal(consumed.committed[0]?.disposition, 'rejected');
    assert.equal(consumed.committed[0]?.failureRef, 'memory-agent-analysis-provider-unsupported');
    assert.deepEqual(driver.events, []);
    const expected = {
      mode: 'model' as const,
      state: 'failed' as const,
      operationRef: 'memory-analysis:memory-binding:interaction-provider:memory-interaction-provider',
      failureRef: 'memory-agent-analysis-provider-unsupported',
    };
    assert.deepEqual((await memory.reviewState()).analysis, expected);
    assert.deepEqual((await (await compose()).reviewState()).analysis, expected);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('serve memory composition analyzes task checkpoints through the task-bound provider path', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-memory-serve-task-bound-');
  await writeFile(join(workspace, 'AGENTS.md'), '# Serve task-bound memory\n', 'utf8');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const auditPromptRoot = join(paths.controlRoot, 'memory-audit');
  await mkdir(auditPromptRoot, { recursive: true });
  await writeFile(join(auditPromptRoot, 'project-memory-audit.md'), '# Memory audit\n', 'utf8');
  const driver = new MemoryAnalysisDriver();
  const checkpointRoot = join(paths.controlRoot, 'checkpoints', 'ui-runtime');
  const checkpointFile = (
    taskId: ReturnType<typeof id<'task'>> | undefined,
    cycleId: ReturnType<typeof id<'cycle'>> | undefined,
  ) => taskId === undefined || cycleId === undefined
    ? join(checkpointRoot, 'fake', 'taskless.jsonl')
    : join(checkpointRoot, 'fake', `task-${taskId.value}-cycle-${cycleId.value}.jsonl`);
  const memory = await composeMemoryRuntime({
    paths,
    configuration,
    workspaceCwd: paths.workspaceCwd,
    sessionsRoot: paths.sessionsRoot,
    runNotesRoot: paths.runNotesRoot,
    auditPromptRoot,
    auditPromptRef: 'project-memory-audit',
    autoUpdate: false,
    driverFor: () => driver,
    checkpointEvidence: {
      readCommitted: ({ checkpoint }) => readCommittedCheckpoint({
        filePath: checkpointFile(checkpoint.scope.taskId, checkpoint.scope.cycleId),
        scope: checkpoint.scope,
        checkpointId: checkpoint.id,
      }),
      readEvidence: ({ evidence }) => readCheckpointEvidence({
        filePath: checkpointFile(evidence.scope.taskId, evidence.scope.cycleId),
        scope: evidence.scope,
        evidence,
      }),
    },
    binding: {
      bindingRef: `memory-ui:${paths.projectKey}`,
      projectKey: paths.projectKey,
      executionEpoch: 1,
      scope: {
        namespace: 'project',
        projectKey: paths.projectKey,
        organId: id('organ', 'humanagent-ui'),
      },
      interactionScopeId: `runtime:${paths.projectKey}`,
      mainAgentId: 'humanagent-ui',
      actor: {
        actorId: 'memory-agent',
        roleId: 'memory',
        permissions: ['memory.read', 'memory.propose'],
        projectKey: paths.projectKey,
      },
    },
  });
  try {
    const taskId = id('task', 'serve-task-bound-memory');
    const scope = {
      organId: id('organ', 'humanagent-ui'),
      taskId,
      cycleId: id('cycle', 'serve-task-bound-memory-cycle-1'),
      operationId: id('operation', 'serve-task-bound-memory-operation-1'),
    };
    const recoveryStateRef: EvidenceRef = {
      evidenceId: id('evidence', 'serve-task-bound-memory-recovery'),
      kind: 'operation',
      source: 'test',
      locator: 'journal://serve-task-bound-memory/recovery',
      digest: 'sha256:serve-task-bound-memory-recovery',
      scope,
    };
    const checkpoint = {
      id: id('checkpoint', 'serve-task-bound-memory-checkpoint-1'),
      scope,
      cycleId: scope.cycleId,
      seq: 1,
      previousCheckpointId: null,
      directiveRevision: 1,
      executionEpoch: 1,
      outcome: 'succeeded' as const,
      summary: 'serve task-bound checkpoint committed',
      recoveryStateRef,
      evidenceRefs: [recoveryStateRef],
      next: { kind: 'continue' as const, ref: 'next' },
    };
    const checkpointJournalFile = checkpointFile(scope.taskId, scope.cycleId);
    await mkdir(join(checkpointRoot, 'fake'), { recursive: true });
    const journal = createJsonlCheckpointJournal({ filePath: checkpointJournalFile });
    await journal.append({ ownerId: 'checkpoint-owner', commitId: checkpointCommitId(checkpoint), checkpoint });
    const committed = await readCommittedCheckpoint({
      filePath: checkpointJournalFile,
      scope,
      checkpointId: checkpoint.id,
    });
    await memory.boundaryPublisher.publishTask({
      checkpoint: committed.checkpoint,
      recordDigest: committed.recordDigest,
      trigger: 'completion',
    });
    const consumed = await memory.consume();
    assert.equal(consumed.retries.length, 0, JSON.stringify(consumed));
    assert.equal(consumed.committed.length, 1);
    assert.equal(consumed.committed[0]?.disposition, 'applied');
    assert.deepEqual(driver.events.map((event) => event.split(':')[0]), [
      'start',
      'submit',
      'observe',
      'settle',
    ]);

    const reviewState = await memory.reviewState();
    assert.equal(reviewState.analysis.mode, 'model');
    assert.equal(reviewState.analysis.state, 'succeeded');
    assert.equal(reviewState.candidates.length, 1);
    assert.equal(reviewState.candidates[0]?.state, 'candidate');
    assert.equal(reviewState.candidates[0]?.taskId, taskId.value);

    // A second checkpoint in the same task and a second task must reuse the
    // registered task binding instead of conflicting with the first one.
    const secondCheckpoint = {
      ...checkpoint,
      id: id('checkpoint', 'serve-task-bound-memory-checkpoint-2'),
      seq: 2,
      previousCheckpointId: checkpoint.id,
      summary: 'serve task-bound checkpoint advanced',
    };
    await journal.append({ ownerId: 'checkpoint-owner', commitId: checkpointCommitId(secondCheckpoint), checkpoint: secondCheckpoint });
    const secondCommitted = await readCommittedCheckpoint({
      filePath: checkpointJournalFile,
      scope,
      checkpointId: secondCheckpoint.id,
    });
    await memory.boundaryPublisher.publishTask({
      checkpoint: secondCommitted.checkpoint,
      recordDigest: secondCommitted.recordDigest,
      trigger: 'completion',
    });
    const secondConsumed = await memory.consume();
    assert.equal(secondConsumed.retries.length, 0, JSON.stringify(secondConsumed));
    assert.equal(secondConsumed.committed.length, 1);

    const laterTaskId = id('task', 'serve-task-bound-memory-later');
    const laterScope = {
      organId: scope.organId,
      taskId: laterTaskId,
      cycleId: id('cycle', 'serve-task-bound-memory-later-cycle-1'),
      operationId: id('operation', 'serve-task-bound-memory-later-operation-1'),
    };
    const laterCheckpoint = {
      ...checkpoint,
      id: id('checkpoint', 'serve-task-bound-memory-later-checkpoint-1'),
      scope: laterScope,
      cycleId: laterScope.cycleId,
      summary: 'later serve task checkpoint',
      recoveryStateRef: { ...recoveryStateRef, scope: laterScope },
      evidenceRefs: [{ ...recoveryStateRef, scope: laterScope }],
    };
    const laterJournalFile = checkpointFile(laterScope.taskId, laterScope.cycleId);
    await mkdir(join(checkpointRoot, 'fake'), { recursive: true });
    const laterJournal = createJsonlCheckpointJournal({ filePath: laterJournalFile });
    await laterJournal.append({ ownerId: 'checkpoint-owner', commitId: checkpointCommitId(laterCheckpoint), checkpoint: laterCheckpoint });
    const laterCommitted = await readCommittedCheckpoint({
      filePath: laterJournalFile,
      scope: laterScope,
      checkpointId: laterCheckpoint.id,
    });
    await memory.boundaryPublisher.publishTask({
      checkpoint: laterCommitted.checkpoint,
      recordDigest: laterCommitted.recordDigest,
      trigger: 'completion',
    });
    const laterConsumed = await memory.consume();
    assert.equal(laterConsumed.retries.length, 0, JSON.stringify(laterConsumed));
    assert.equal(laterConsumed.committed.length, 1);
    // Analysis status must come from the aggregate consumer set, not from an
    // arbitrary map entry; both task consumers advanced to the same state.
    const laterReviewState = await memory.reviewState();
    assert.equal(laterReviewState.analysis.mode, 'model');
    assert.equal(laterReviewState.analysis.state, 'succeeded');
    assert.equal(laterReviewState.candidates.length, 3);
    const candidateTasks = new Set(laterReviewState.candidates.map((candidate) => candidate.taskId));
    assert.equal(candidateTasks.has(taskId.value), true);
    assert.equal(candidateTasks.has(laterTaskId.value), true);

    const review = await memory.composition.interaction.review({
      actor: {
        actorId: 'memory-reviewer',
        roleId: 'review',
        permissions: ['memory.review'],
        projectKey: paths.projectKey,
      },
      candidateId: reviewState.candidates[0]!.candidateId,
      decision: 'approve',
      decisionReason: 'serve task-bound analysis candidate is reviewable',
    });
    assert.equal(review.decision, 'approve');

    const tasklessScope = { organId: scope.organId };
    const tasklessCheckpoint = {
      ...checkpoint,
      id: id('checkpoint', 'serve-task-bound-memory-missing-task'),
      scope: tasklessScope,
      recoveryStateRef: { ...recoveryStateRef, scope: tasklessScope },
      evidenceRefs: [{ ...recoveryStateRef, scope: tasklessScope }],
    };
    const tasklessJournalFile = checkpointFile(undefined, tasklessCheckpoint.cycleId);
    const tasklessJournal = createJsonlCheckpointJournal({ filePath: tasklessJournalFile });
    await tasklessJournal.append({
      ownerId: 'checkpoint-owner',
      commitId: checkpointCommitId(tasklessCheckpoint),
      checkpoint: tasklessCheckpoint,
    });
    const tasklessCommitted = await readCommittedCheckpoint({
      filePath: tasklessJournalFile,
      scope: tasklessCheckpoint.scope,
      checkpointId: tasklessCheckpoint.id,
    });
    await assert.rejects(
      () => memory.boundaryPublisher.publishTask({
        checkpoint: tasklessCommitted.checkpoint,
        recordDigest: tasklessCommitted.recordDigest,
        trigger: 'completion',
      }),
      (error: unknown) => error instanceof AppLifecycleError && error.code === 'memory-boundary-task-missing',
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('session outcome settlement commits failed checkpoints without marking them recoverable', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-cli-run-failed-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const sessionId = 'session-cli-run-failed';
  const runtime = await openRuntime({ controlRoot, workspace, plan: 'default', sessionId });
  await new SessionStore(paths).append(sessionId, { type: 'session.state', state: 'running' }, runtime.lock);
  const state = await settleSessionOutcome(runtime, 'failed', 'checkpoint:failed');
  assert.equal(state, 'failed');
  await runtime.lock.release();

  const session = await new SessionStore(paths).open(sessionId);
  assert.equal(session.state, 'failed');
  assert.equal(session.records.at(-1)?.type, 'session.failed');
  assert.equal(session.records.at(-1)?.checkpointRef, 'checkpoint:failed');
});

test('runtime crash preserves original error and rejects legacy unbound resume', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-crash-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const driver = new CountingCrashSubmitDriver();
  const first = await runAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-crash-epoch',
    plan: 'default',
    prompt: 'crash during execution',
    composed: { driver },
  });
  assert.equal(first.checkpoint.outcome, 'failed');
  assert.match(first.checkpoint.evidenceRefs[0]?.locator ?? '', /DSH%20runtime%20exited/);
  assert.equal(first.semanticEvents.some((event) => event.kind === 'execution.started'), false);
  assert.equal(driver.settleCalls >= 1, true);
  const manifest = await readRunManifest(paths, 'session-crash-epoch');
  await assert.rejects(
    () => resumeAgentOperation({
      paths,
      configuration,
      workspace,
      sessionId: 'session-crash-epoch',
      plan: 'default',
      prompt: 'continue after crash',
      taskId: manifest.taskId,
      cycleId: manifest.cycleId,
      scope: manifest.scope,
      executionEpoch: manifest.executionEpoch,
      directiveRevision: manifest.directiveRevision,
      agentId: manifest.agentId,
      driverRef: manifest.driverRef,
    }),
    (error: unknown) => error instanceof Error
      && error.name === 'CheckpointSubmissionError'
      && /legacy unbound reentry is read-only/.test(error.message),
  );
});

test('prompt rejection is committed as a failed checkpoint', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-prompt-rejected-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const result = await runAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-prompt-rejected',
    plan: 'default',
    prompt: 'rejected by provider',
    composed: { driver: new RejectPromptDriver() },
  });
  assert.equal(result.checkpoint.outcome, 'failed');
  assert.match(result.checkpoint.evidenceRefs[0]?.locator ?? '', /prompt-rejected/);
});

test('start failure commits a failed checkpoint without fabricating execution.started', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-start-failure-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const result = await runAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-start-failure',
    plan: 'default',
    prompt: 'fail during start',
    composed: { driver: new CrashStartDriver() },
  });
  assert.equal(result.checkpoint.outcome, 'failed');
  assert.equal(result.semanticEvents.some((event) => event.kind === 'execution.started'), false);
  assert.deepEqual(result.semanticEvents.map((event) => event.kind), [
    'provider.error',
    'checkpoint.committed',
    'execution.terminal',
  ]);
});

test('DSH-shaped plain agent events retain model output tool error and terminal semantics', async () => {
  const { controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-plain-agent-events-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const configuration = await loadConfiguration(paths);
  const result = await runAgentOperation({
    paths,
    configuration,
    workspace,
    sessionId: 'session-plain-agent-events',
    plan: 'default',
    prompt: 'emit plain DSH-shaped events',
    composed: { driver: new PlainAgentEventDriver() },
  });
  assert.deepEqual(result.receipt.observedKinds, ['model', 'output', 'tool', 'error', 'terminal']);
  assert.deepEqual(result.semanticEvents.map((event) => event.kind), [
    'execution.started',
    'provider.model',
    'provider.output',
    'provider.tool',
    'provider.error',
    'execution.terminal',
    'execution.settling',
    'checkpoint.committed',
    'execution.terminal',
  ]);
  assert.deepEqual(
    result.semanticEvents.slice(1, 5).map((event) => event.summary),
    ['DSH model event', 'DSH output event', 'DSH tool event', 'DSH provider error'],
  );
  assert.equal(result.semanticEvents[5]?.terminalPhase, 'provider');
  assert.equal(result.semanticEvents[5]?.state, 'succeeded');
  assert.equal(result.semanticEvents.at(-1)?.terminalPhase, 'final');
  assert.equal(result.semanticEvents.at(-1)?.terminalState, 'succeeded');
});

test('session lifecycle is persisted below control root and keeps agent cwd separate', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const store = new SessionStore(paths);
  const created = await store.create({ sessionId: 'session-1', plan: 'default' });
  assert.equal(created.state, 'created');
  assert.equal(created.path.startsWith(paths.controlRoot), true);
  assert.equal(paths.agentCwd, paths.controlRoot);
  const ready = await store.append('session-1', { type: 'session.state', state: 'ready' });
  assert.equal(ready.state, 'ready');
  const closed = await store.close('session-1', 'checkpoint:1');
  assert.equal(closed.state, 'stopped');
  assert.equal((await store.open('session-1')).state, 'stopped');
});

test('session writes are lock-bound and serialized per session', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-session-write-lock-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const store = new SessionStore(paths);
  const lock = await store.acquire('session-write-lock');
  await store.create({ sessionId: 'session-write-lock', plan: 'default' }, lock);
  const [ready, running] = await Promise.all([
    store.append('session-write-lock', { type: 'session.state', state: 'ready' }, lock),
    store.append('session-write-lock', { type: 'session.state', state: 'running' }, lock),
  ]);
  assert.equal(ready.records.length, 2);
  assert.equal(running.records.length, 3);
  assert.deepEqual(running.records.map((record) => record.seq), [1, 2, 3]);
  const contender = new SessionStore(paths);
  await assert.rejects(() => contender.append('session-write-lock', { type: 'session.state', state: 'stopping' }), /already owned/);
  await lock.release();
});

test('incomplete trailing session line is visible and never treated as a committed record', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-tail-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const store = new SessionStore(paths);
  await store.create({ sessionId: 'session-tail', plan: 'default' });
  await appendFile(join(paths.sessionsRoot, 'session-tail.jsonl'), '{"schemaVersion":1,"sessionId":"session-tail"', 'utf8');
  const opened = await store.open('session-tail');
  assert.equal(opened.recoverableTail, true);
  assert.equal(opened.state, 'created');
  assert.equal(opened.records.length, 1);
});

test('appending after a recoverable tail truncates only the uncommitted tail', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-recover-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const store = new SessionStore(paths);
  await store.create({ sessionId: 'session-recover', plan: 'default' });
  await appendFile(join(paths.sessionsRoot, 'session-recover.jsonl'), '{"uncommitted":', 'utf8');
  const recovered = await store.append('session-recover', { type: 'session.state', state: 'ready' });
  assert.equal(recovered.state, 'ready');
  assert.equal(recovered.recoverableTail, false);
  assert.equal(recovered.records.length, 2);
});

test('a complete final JSON record without a newline is committed and preserved', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-no-newline-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const store = new SessionStore(paths);
  await store.create({ sessionId: 'session-no-newline', plan: 'default' });
  const sessionPath = join(paths.sessionsRoot, 'session-no-newline.jsonl');
  const content = await readFile(sessionPath, 'utf8');
  await writeFile(sessionPath, content.slice(0, -1), 'utf8');
  const opened = await store.open('session-no-newline');
  assert.equal(opened.recoverableTail, false);
  assert.equal(opened.records.length, 1);
  const ready = await store.append('session-no-newline', { type: 'session.state', state: 'ready' });
  assert.equal(ready.records.length, 2);
  assert.equal((await store.open('session-no-newline')).records.length, 2);
});

test('session path never uses workspace persistence', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-path-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  assert.equal(paths.sessionsRoot.startsWith(paths.controlRoot), true);
  assert.equal(paths.sessionsRoot.startsWith(workspace), false);
});

test('session lock is atomic and remains below control root', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-lock-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const store = new SessionStore(paths);
  const lock = await store.acquire('session-lock');
  assert.equal(lock.path.startsWith(paths.controlRoot), true);
  await assert.rejects(() => store.acquire('session-lock'), /already owned/);
  await lock.release();
  const second = await store.acquire('session-lock');
  await second.release();
});

test('session lock rejects path traversal ids', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-lock-id-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const store = new SessionStore(paths);
  await assert.rejects(() => store.acquire('../escape'), /invalid session id/);
});

test('closeRuntime releases its lock after the stopped record is committed', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-close-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const handle = await openRuntime({ controlRoot, workspace, plan: 'default', sessionId: 'session-close' });
  const closed = await closeRuntime(handle, 'checkpoint:close');
  assert.equal(closed.state, 'stopped');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const store = new SessionStore(paths);
  const lock = await store.acquire('session-close');
  await lock.release();
});

test('resumeRuntime reopens an existing non-terminal session without creating a second session', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-resume-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const handle = await openRuntime({ controlRoot, workspace, plan: 'default', sessionId: 'session-resume' });
  await handle.lock.release();
  const resumed = await resumeRuntime({ controlRoot, workspace, sessionId: 'session-resume' });
  assert.equal(resumed.session.state, 'ready');
  await resumed.lock.release();
});

test('session open rejects semantically invalid committed history', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-corrupt-history-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const store = new SessionStore(paths);
  await store.create({ sessionId: 'session-corrupt-history', plan: 'default' });
  const path = join(paths.sessionsRoot, 'session-corrupt-history.jsonl');
  const record = JSON.parse(await readFile(path, 'utf8')) as Record<string, unknown>;
  await writeFile(path, JSON.stringify({ ...record, state: 'bogus' }) + '\n', 'utf8');
  await assert.rejects(() => store.open('session-corrupt-history'), /session record is missing required fields/);
});

test('session history must begin with a created record', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-first-record-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const store = new SessionStore(paths);

  await store.create({ sessionId: 'session-first-state', plan: 'default' });
  const firstStatePath = join(paths.sessionsRoot, 'session-first-state.jsonl');
  const firstState = JSON.parse(await readFile(firstStatePath, 'utf8')) as Record<string, unknown>;
  await writeFile(firstStatePath, JSON.stringify({ ...firstState, type: 'session.state', state: 'ready' }) + '\n', 'utf8');
  await assert.rejects(() => store.open('session-first-state'), /must begin with session.created/);

  await store.create({ sessionId: 'session-first-failed', plan: 'default' });
  const firstFailedPath = join(paths.sessionsRoot, 'session-first-failed.jsonl');
  const firstFailed = JSON.parse(await readFile(firstFailedPath, 'utf8')) as Record<string, unknown>;
  await writeFile(firstFailedPath, JSON.stringify({ ...firstFailed, type: 'session.failed', state: 'failed' }) + '\n', 'utf8');
  await assert.rejects(() => store.open('session-first-failed'), /must begin with session.created/);
});

test('session append enforces lifecycle transitions and terminal record types', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-transition-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const store = new SessionStore(paths);
  await store.create({ sessionId: 'session-transition', plan: 'default' });
  await assert.rejects(() => store.append('session-transition', { type: 'session.state', state: 'stopped' }), /terminal state requires/);
  await assert.rejects(() => store.append('session-transition', { type: 'session.state', state: 'running' }), /invalid session transition/);
  await assert.rejects(() => store.append('session-transition', { type: 'session.closed', state: 'ready' }), /must commit stopped/);
  await assert.rejects(() => store.append('session-transition', { type: 'session.closed', state: 'stopped' }), /cannot close session/);
  const ready = await store.append('session-transition', { type: 'session.state', state: 'ready' });
  assert.equal(ready.state, 'ready');
});

test('an old lock handle cannot remove a replacement owner lock', async () => {
  const root = await mkdtemp(join(tmpdir(), 'humanagent-app-lock-owner-'));
  const controlRoot = join(root, 'control');
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  await ensureControlLayout(paths);
  const store = new SessionStore(paths);
  const first = await store.acquire('session-replaced');
  await rm(first.path, { recursive: true, force: true });
  const second = await store.acquire('session-replaced');
  await assert.rejects(() => first.release(), /owned by another runtime/);
  await second.release();
});

test('ACP opencode driver fails closed outside MVP scope at the real stop entry', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-acp-stop-');
  const configPath = join(controlRoot, 'config.toml');
  const stub = join(process.cwd(), 'tests', 'app', 'acp-stub-server.mjs');

  let config = await readFile(configPath, 'utf8');
  config = config.replace('agentId = "interaction-default"', 'agentId = "interaction-acp-stop"');
  config = config.replace('driverRef = "fake"', 'driverRef = "opencode"');
  config = config.replace('defaultAgent = "interaction-default"', 'defaultAgent = "interaction-acp-stop"');
  config = config.replace('reviewRequired = true', 'reviewRequired = false');
  config = config.replace(
    'stopTimeoutMs = 30000',
    ['stopTimeoutMs = 20000', '', '[execution.opencode]', `command = "${process.execPath}"`, `args = ${JSON.stringify([stub, 'POGS'])}`, 'timeoutMs = 20000', ''].join('\n'),
  );
  await writeFile(configPath, config, 'utf8');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const configuration = await loadConfiguration(paths);
  try {
    await assert.rejects(
      () => openAgentOperation({
        paths,
        configuration,
        workspace,
        sessionId: 'session-acp-stop',
        plan: 'default',
        prompt: 'reply with exactly POGS',
      }),
      (error: unknown) => (error as { code?: string }).code === 'acp-disabled-in-mvp',
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('ACP configuration fails closed for a missing command and an unknown driver', async () => {
  // The host never guesses a runtime path and never falls back to another
  // driver, so both a missing ACP command and an unknown driverRef must be
  // rejected while the configuration is loaded.
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-acp-config-');
  const configPath = join(controlRoot, 'config.toml');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const shipped = await readFile(configPath, 'utf8');
  try {
    await writeFile(configPath, shipped.replace(
      'stopTimeoutMs = 30000',
      ['stopTimeoutMs = 20000', '', '[execution.opencode]', 'timeoutMs = 20000', ''].join('\n'),
    ), 'utf8');
    await assert.rejects(
      () => loadConfiguration(paths),
      (error: unknown) => (error as { code?: string }).code === 'config-invalid',
    );

    await writeFile(configPath, shipped.replace('driverRef = "fake"', 'driverRef = "no-such-driver"'), 'utf8');
    await assert.rejects(
      () => loadConfiguration(paths),
      (error: unknown) => (error as { code?: string }).code === 'config-capability',
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('ACP composition refuses an ACP agent outside MVP scope even without an execution section', async () => {
  // Composition has no fallback: an opencode agent fails closed with acp-disabled-in-mvp
  // instead of falling back to another driver.
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-acp-missing-');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const agent = {
    agentId: 'interaction-acp-missing',
    roleId: 'interaction' as const,
    templateRef: 'builtin/interaction@1.0.0',
    skills: ['input-normalization'],
    tools: ['input.receive'],
    permissions: ['task.read'],
    memoryScopes: ['task'] as const,
    resourceClass: 'foreground' as const,
  };
  try {
    assert.throws(
      () => composeAgentDriver({
        agent: { ...agent, driverRef: 'opencode' },
        paths,
        workspace,
        runtimeId: 'runtime-acp-missing',
      }),
      (error: unknown) => (error as { code?: string }).code === 'acp-disabled-in-mvp',
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('ACP opencode driver fails closed outside MVP scope through the real run entry', async () => {
  const { root, controlRoot, workspace } = await createConfiguredWorkspace('humanagent-app-acp-entry-');
  const configPath = join(controlRoot, 'config.toml');
  const stub = join(process.cwd(), 'tests', 'app', 'acp-stub-server.mjs');
  let config = await readFile(configPath, 'utf8');
  config = config.replace('agentId = "interaction-default"', 'agentId = "interaction-acp"');
  config = config.replace('driverRef = "fake"', 'driverRef = "opencode"');
  config = config.replace('defaultAgent = "interaction-default"', 'defaultAgent = "interaction-acp"');
  config = config.replace('reviewRequired = true', 'reviewRequired = false');
  config = config.replace(
    'stopTimeoutMs = 30000',
    ['stopTimeoutMs = 20000', '', '[execution.opencode]', `command = "${process.execPath}"`, `args = ${JSON.stringify([stub, 'POGS'])}`, 'timeoutMs = 20000', ''].join('\n'),
  );
  await writeFile(configPath, config, 'utf8');
  const paths = await resolveRuntimePaths({ controlRoot, workspace });
  const configuration = await loadConfiguration(paths);
  try {
    await assert.rejects(
      () => runAgentOperation({
        paths,
        configuration,
        workspace,
        sessionId: 'session-acp-entry',
        plan: 'default',
        prompt: 'reply with exactly POGS',
      }),
      (error: unknown) => (error as { code?: string }).code === 'acp-disabled-in-mvp',
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

// The formal stop is the counterpart of the formal restart: it closes the
// recorded serve owner through the verified loopback identity endpoint, starts
// no replacement, and leaves the lease disposed. Running it twice must report
// the already-dead owner instead of pretending to stop something again.
test('CLI stop closes the recorded serve owner and reports the lease as disposed', async () => {
  const fixture = await createConfiguredWorkspace('humanagent-app-cli-stop-');
  const paths = await resolveRuntimePaths({ controlRoot: fixture.controlRoot, workspace: fixture.workspace });
  const controlRoot = paths.controlRoot;
  const workspace = paths.workspaceCwd;
  await ensureControlLayout(paths);
  await writeFile(
    join(controlRoot, 'config.toml'),
    (await readFile(join(controlRoot, 'config.toml'), 'utf8'))
      .replace('[project]\n', `[project]\nworkspace = ${JSON.stringify(workspace)}\n`),
    'utf8',
  );
  const cli = join(process.cwd(), 'dist', 'app', 'app', 'src', 'cli.js');
  const home = await mkdtemp(join(tmpdir(), 'humanagent-app-cli-stop-home-'));
  const env: Record<string, string | undefined> = { ...process.env, HOME: home };
  delete env.HUMANAGENT_HOME;

  const runCli = (args: readonly string[]): Promise<{ readonly code: number | null; readonly stdout: string; readonly stderr: string }> => new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [cli, ...args], { cwd: fixture.root, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    const timeout = setTimeout(() => {
      child.kill('SIGTERM');
      reject(new Error(`CLI ${args.join(' ')} timed out: stdout=${stdout.slice(-800)}; stderr=${stderr.slice(-800)}`));
    }, 60_000);
    child.stdout.on('data', (chunk: Uint8Array) => { stdout += String(chunk); });
    child.stderr.on('data', (chunk: Uint8Array) => { stderr += String(chunk); });
    child.once('error', (error) => { clearTimeout(timeout); reject(error); });
    child.once('exit', (code) => { clearTimeout(timeout); resolve({ code, stdout, stderr }); });
  });

  const serve = spawn(process.execPath, [
    cli,
    'serve',
    '--workspace',
    'workspace',
    '--control-root',
    'control',
    '--provider',
    'fake',
    '--port',
    '0',
  ], { cwd: fixture.root, env, stdio: ['ignore', 'pipe', 'pipe'] });
  let serveStderr = '';
  serve.stderr.on('data', (chunk: Uint8Array) => { serveStderr += String(chunk); });
  await new Promise<void>((resolve, reject) => {
    let output = '';
    const timeout = setTimeout(() => reject(new Error(`serve startup timed out: ${output}; stderr=${serveStderr}`)), 30_000);
    serve.stdout.on('data', (chunk: Uint8Array) => {
      output += String(chunk);
      try {
        const parsed = JSON.parse(output.trim()) as { readonly url?: string };
        if (parsed.url !== undefined) {
          clearTimeout(timeout);
          resolve();
        }
      } catch {
        // The CLI may print partial JSON while the process is starting.
      }
    });
    serve.once('exit', (code) => {
      clearTimeout(timeout);
      reject(new Error(`serve exited before startup (${String(code)}): stderr=${serveStderr}`));
    });
  });
  const exited = new Promise<number | null>((resolve) => { serve.once('exit', (code) => resolve(code)); });

  try {
    const stopped = await runCli(['stop', '--workspace', 'workspace', '--control-root', 'control']);
    assert.equal(stopped.code, 0, `stop stderr=${stopped.stderr}`);
    const receipt = JSON.parse(stopped.stdout) as {
      readonly command: string;
      readonly status: string;
      readonly termination: string;
      readonly disposed: boolean;
    };
    assert.equal(receipt.command, 'stop');
    assert.equal(receipt.status, 'stopped');
    assert.equal(receipt.termination, 'graceful');
    assert.equal(receipt.disposed, true);
    assert.equal(await exited, 0, 'the serve owner exits after the formal stop');

    const again = await runCli(['stop', '--workspace', 'workspace', '--control-root', 'control']);
    assert.equal(again.code, 0, `second stop stderr=${again.stderr}`);
    const againReceipt = JSON.parse(again.stdout) as { readonly status: string; readonly termination: string };
    assert.equal(againReceipt.status, 'not-running');
    assert.equal(againReceipt.termination, 'already-dead');
  } finally {
    if (serve.exitCode === null) serve.kill('SIGTERM');
    await rm(fixture.root, { recursive: true, force: true });
  }
});
