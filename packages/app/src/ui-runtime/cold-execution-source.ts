import {
  canonicalJsonStringify,
  type ActiveTurnBinding,
  type CompletionReadInput,
  type JournalCommitRef,
  type OperationId,
  type ScopeRef,
  type TaskId,
  type WorkAssignment,
} from '../../../contracts/src/index.js';
import { JsonlOrganJournal } from '../../../adapters/jsonl/src/index.js';
import { decodeActiveTurnRecords, listTaskActiveTurnBindings } from '../../../adapters/jsonl/src/active-turn.js';
import { JsonlOperationCompletionJournal } from '../../../adapters/jsonl/src/operation-completion.js';
import { ImmutableAssetStore } from '../../../adapters/filesystem/src/index.js';
import type { ColdCurrentFacts } from '../../../runtime/src/ui-runtime/cold-current.js';
import { retryCycleId, type RetryCycleControlRecord, type RetryCycleJournalPort } from '../../../runtime/src/orchestration/retry-cycle.js';
import type { RuntimeExecutionAllocation, RuntimeTaskJournalPort } from '../../../runtime/src/ui-runtime/coordinator.js';
import type { RuntimeColdExecutionResumeRequest } from '../../../runtime/src/ui-runtime/cold-execution-resume.js';
import { AppLifecycleError } from '../errors.js';
import { contextHistoryFromRecord, conditionalReentryFromRecord, closureFromRecord } from '../checkpoint-journal.js';
import { createNativeRecoveryAssets, type NativeRecoveryAssetsReadback } from '../native-recovery-assets.js';
import { readOperationControlFromRecords } from '../operation-control-journal.js';
import { readPreparedExecutionInput, type AdmittedExecutionInput } from '../prepared-execution-input.js';
import { readColdCurrentFromJournal } from './reentry-current-facts.js';

/** Selectors only. The Runtime caller retains the allocation; no new business admission is made. */
export interface RuntimeColdExecutionSourceRequest {
  readonly businessTurnId: string;
}

export type ColdExecutionCapture =
  | { readonly version: 1; readonly source: NativeRecoveryAssetsReadback };

/** Durable floor inputs. Runtime owns validation/selection of the successor epoch. */
export interface ColdExecutionEpochFact {
  readonly owner: 'checkpoint' | 'context' | 'conditional-reentry' | 'closure' | 'operation-control';
  readonly commitRef: JournalCommitRef;
  readonly executionEpoch: number;
}

export interface RuntimeColdExecutionSource {
  readonly allocation: RuntimeExecutionAllocation;
  readonly preparedInput: AdmittedExecutionInput;
  readonly binding: ActiveTurnBinding;
  readonly bindingCommitRef: JournalCommitRef;
  readonly assignment: WorkAssignment;
  readonly scope: ScopeRef;
  readonly captures: readonly ColdExecutionCapture[];
  readonly initialCompletions: readonly CompletionReadInput[];
  readonly current: ColdCurrentFacts;
  readonly durableEpochs: readonly ColdExecutionEpochFact[];
  readonly retryCycle: RetryCycleControlRecord | null;
}

/** Bound once by App composition to actual physical owners, never supplied by the resume consumer. */
export interface ColdExecutionSourceOwners {
  readonly preparedJournal: RuntimeTaskJournalPort;
  readonly journalPath: string;
  readonly journal: JsonlOrganJournal;
  readonly artifactsRoot: string;
  readonly retryJournal: RetryCycleJournalPort;
  readonly principalOwner: string;
}

function missing(reason: string): never {
  throw new AppLifecycleError('cold-execution.source-unavailable', reason,
    'retain the recovery responsibility and resolve the exact physical owner source before resuming',
    'humanagent.app.cold-execution-source');
}

function same(left: unknown, right: unknown): boolean {
  return canonicalJsonStringify(left) === canonicalJsonStringify(right);
}

/** Read-only source resolution; does not acquire, admit, calculate a successor epoch or start a driver. */
export async function readColdExecutionSource(
  owners: ColdExecutionSourceOwners,
  input: { readonly allocation: RuntimeExecutionAllocation; readonly request: RuntimeColdExecutionSourceRequest },
): Promise<RuntimeColdExecutionSource> {
  const { allocation, request } = input;
  const preparedInput = readPreparedExecutionInput(owners.preparedJournal, allocation);
  const verification = await owners.journal.verify();
  if (!verification.valid) missing(verification.error ?? 'Organ Journal verification failed');
  const records = verification.records;
  const taskScope = { organId: allocation.scope.organId, taskId: allocation.taskId };

  const bindings = (await listTaskActiveTurnBindings({ journal: owners.journal, scope: taskScope }))
    .filter((entry) => entry.binding.admittedTurn.turnId === request.businessTurnId);
  if (bindings.length !== 1) missing('the original active-turn binding is missing or ambiguous');
  const { binding, commitRef: bindingCommitRef } = bindings[0]!;

  const activeRecords = decodeActiveTurnRecords(records, request.businessTurnId);
  const initialInputRecord = activeRecords.find((record) => record.kind === 'initial-input');
  if (!initialInputRecord || initialInputRecord.kind !== 'initial-input') {
    missing('the original initial-input asset is missing');
  }

  if (!same(binding.scope, allocation.scope) || !same(binding.assignment.taskId, allocation.taskId)
    || binding.assignment.assignmentId !== allocation.assignmentId
    || binding.assignment.inputRevision !== preparedInput.inputRevision
    || binding.admittedTurn.turnId !== request.businessTurnId
    || !same(allocation.scope.operationId, allocation.operationId)) {
    missing('the original assignment, scope or input revision does not match the retained allocation');
  }

  const rawInput = await new ImmutableAssetStore(owners.artifactsRoot).readEvidence(initialInputRecord.content.ref);
  if (new TextDecoder('utf-8', { fatal: true }).decode(rawInput) !== preparedInput.input['prompt']) {
    missing('the original immutable input differs from the retained prepared input');
  }

  const coldCurrent = await readColdCurrentFromJournal(
    owners.journal,
    { allocation, businessTurnId: request.businessTurnId },
    owners.principalOwner,
  );
  if (coldCurrent.state !== 'known') missing(coldCurrent.reason);
  const current: ColdCurrentFacts = coldCurrent;

  const currentContext = current.kind === 'checkpoint-bound' ? current.current.context : current.context;
  const currentPositionEpoch = current.kind === 'checkpoint-bound' ? current.current.position.executionEpoch : current.position.executionEpoch;
  if (!same(currentContext.scope, binding.scope)
    || currentContext.agentRuntimeId !== binding.execution.runtimeId
    || currentPositionEpoch !== binding.execution.executionEpoch
    || currentContext.loopCheckpoint.executionEpoch !== binding.execution.executionEpoch) {
    missing('the canonical current context does not match the committed active turn binding');
  }

  const completion = new JsonlOperationCompletionJournal({ journal: owners.journal });
  const native = createNativeRecoveryAssets({ journalPath: owners.journalPath,
    journal: owners.journal, assetRoot: owners.artifactsRoot, completionJournal: completion });
  const initialCompletions = await completion.discoverExactExecution({
    execution: {
      ...binding.execution,
      taskId: allocation.taskId,
      operationId: allocation.operationId,
      organId: binding.scope.organId,
      ...(binding.scope.cycleId === undefined ? {} : { cycleId: binding.scope.cycleId }),
    },
  });

  const captures: ColdExecutionCapture[] = [];
  const captureReceiptRecord = records.find((record) =>
    record.kind === 'event'
    && record.payload?.type === 'native-recovery-assets'
    && (record.payload.version ?? 1) === 1
    && (record.payload.receipt as { readonly turnId?: unknown } | undefined)?.turnId === request.businessTurnId
    && typeof record.commitId === 'string');
  if (captureReceiptRecord?.commitId) {
    captures.push({ version: 1, source: await native.readRecoveryAssetsExact(captureReceiptRecord.commitId) });
  }

  const control = readOperationControlFromRecords(records, { scope: taskScope,
    agentRuntimeId: binding.execution.runtimeId, harnessExecutionEpoch: binding.execution.executionEpoch });
  if (control.state !== 'complete') missing(control.reason);
  const durableEpochs: ColdExecutionEpochFact[] = [];
  for (const record of records) {
    if (record.scope.organId.value !== taskScope.organId.value || record.scope.taskId?.value !== taskScope.taskId.value) continue;
    const addEpoch = (owner: ColdExecutionEpochFact['owner'], executionEpoch: number): void => {
      if (!record.commitId) missing('a durable floor source has no commit identity');
      durableEpochs.push({ owner, executionEpoch,
        commitRef: { commitId: record.commitId, journalSeq: record.seq, recordDigest: record.recordDigest } });
    };
    if (record.kind === 'checkpoint' && record.checkpoint) {
      addEpoch('checkpoint', record.checkpoint.executionEpoch);
    }
    const context = contextHistoryFromRecord(record);
    if (context) addEpoch('context', context.loopCheckpoint.executionEpoch);
    const transition = conditionalReentryFromRecord(record);
    if (transition) addEpoch('conditional-reentry', transition.newExecutionEpoch);
    const closure = closureFromRecord(record);
    if (closure && 'closureKind' in closure && closure.closureKind === 'checkpoint' && closure.recoveryBinding) {
      addEpoch('closure', closure.recoveryBinding.coreClosure.executionEpoch);
    }
    if (record.payload?.['kind'] === 'operation-control-coverage/v1') {
      const epoch = record.payload['harnessExecutionEpoch'];
      if (typeof epoch === 'number') addEpoch('operation-control', epoch);
    }
  }
  control.operations.forEach((operation, index) => durableEpochs.push({ owner: 'operation-control',
    commitRef: control.operationCommits[index]!, executionEpoch: operation.binding.harnessExecutionEpoch }));
  const retryCycle = await owners.retryJournal.loadCycle(retryCycleId({
    assignmentId: binding.assignment.assignmentId, initialExecutionEpoch: allocation.executionEpoch,
  }));
  if (retryCycle && (retryCycle.assignmentId !== binding.assignment.assignmentId
    || retryCycle.initialExecutionEpoch !== allocation.executionEpoch)) {
    missing('the durable retry cycle does not match the retained assignment and initial epoch');
  }
  return { allocation, preparedInput, binding, bindingCommitRef, assignment: binding.assignment, scope: binding.scope,
    captures, initialCompletions, current, durableEpochs, retryCycle };
}

/** Canonical cold-resume request selector. */
export async function resolveColdExecutionResumeRequest(
  owners: ColdExecutionSourceOwners,
  input: {
    readonly taskId: TaskId;
    readonly operationId: OperationId;
  },
): Promise<RuntimeColdExecutionResumeRequest> {
  if (!input.taskId?.value || !input.operationId?.value) {
    missing('the taskId and operationId are required to resolve a cold execution resume request');
  }
  const preparedRecords = owners.preparedJournal.replay().filter(
    (record): record is Extract<ReturnType<typeof owners.preparedJournal.replay>[number], { kind: 'operation.prepared' }> =>
      record.kind === 'operation.prepared'
      && record.allocation.taskId.value === input.taskId.value
      && record.allocation.operationId.value === input.operationId.value,
  );
  if (preparedRecords.length !== 1) {
    missing('the retained execution has no single prepared allocation for the task and operation');
  }
  const allocation = preparedRecords[0]!.allocation;
  const taskScope = { organId: allocation.scope.organId, taskId: allocation.taskId };
  const taskBindings = await listTaskActiveTurnBindings({
    journal: owners.journal,
    scope: taskScope,
  });
  const preparedInput = readPreparedExecutionInput(owners.preparedJournal, allocation);
  const matching = taskBindings.filter((entry) => {
    return same(entry.binding.scope, allocation.scope)
      && entry.binding.assignment.assignmentId === allocation.assignmentId
      && same(entry.binding.assignment.taskId, allocation.taskId)
      && entry.binding.assignment.inputRevision === preparedInput.inputRevision;
  });
  if (matching.length !== 1) {
    missing('the retained execution allocation has no single committed active-turn binding');
  }
  const businessTurnId = matching[0]!.binding.admittedTurn.turnId;
  await readColdExecutionSource(owners, {
    allocation,
    request: { businessTurnId },
  });
  return { businessTurnId };
}
