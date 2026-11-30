import { join } from 'node:path';
import { createHash, randomUUID } from 'node:crypto';
import { link, mkdir, open, readdir, readFile, rename, rm } from 'node:fs/promises';
import type { RuntimePaths, LoadedConfiguration } from '../../config/src/index.js';
import type {
  EventConsumerBinding,
  EventBusPorts,
  TrustedEventPublisher,
} from '../../runtime/src/events/index.js';
import { consumeEvents, publishEvent } from '../../runtime/src/events/index.js';
import {
  canonicalJsonStringify,
  id,
  validateMemorySubmission,
  type Checkpoint,
  type EvidenceRef,
  type JournalCommitRef,
  type MemoryScope,
  type MemorySubmission,
  type ScopeRef,
} from '../../contracts/src/index.js';
import {
  createMemoryAnalysisRequestedEvent,
  createMemoryProjectSourceUpdatedEvent,
  createMemoryTaskAnalysisEventHandler,
  type MemoryAnalysisTrigger,
  type MemoryAnalysisWakeBinding,
  type MemoryTaskAnalysisWakeBinding,
} from '../../runtime/src/memory/index.js';
import { createJsonlEventJournal, type JsonlEventJournal } from './event-journal.js';
import { JsonlOrganJournal, type JournalRecord } from '../../adapters/jsonl/src/index.js';
import {
  baseExecutionPositionFromRecords,
  checkpointClosureEvidenceText,
  checkpointClosureEvidenceDigest,
  checkpointClosureEvidenceLocator,
  checkpointEvidenceDigest,
  checkpointEvidenceLocator,
  checkpointEvidenceText,
  conditionalReentryFromRecord,
  closureFromRecord,
  contextCorrectionFromRecord,
  createJsonlCheckpointClosurePort,
  exactJournalRecord,
  foldExecutionPositionFromRecords,
  readCheckpointEvidence,
  readCommittedCheckpoint,
} from './checkpoint-journal.js';
import type { ClosureRecord } from '../../runtime/src/checkpoints/closure.js';
import type { MemoryAnalysisInputs, MemoryRewindChain } from '../../runtime/src/memory/index.js';
import {
  composeMemory,
  createMemoryBoundaryPatchProducer,
  type MemoryComposition,
  type MemoryCompositionInput,
  type MemoryEvidenceSourcePort,
} from './memory-composition.js';
import { AppLifecycleError } from './errors.js';
import { prepareBuiltinAuditPrompt } from '../../agent-templates/src/index.js';

const OWNER = 'humanagent.app.memory-runtime';
const PUBLISHER_ID = 'memory-boundary-publisher';
const EXPLICIT_SUBMISSION_PENDING_ROOT = 'memory-explicit-submissions';
const CHECKPOINT_RECEIPT_EVIDENCE_PREFIX = 'humanagent://checkpoint-receipt/';

interface PendingExplicitSubmission {
  readonly schemaVersion: 1;
  readonly submission: MemorySubmission;
  readonly bindingRef: string;
  readonly consumerKey: string;
  readonly streamId: string;
  readonly scope: ScopeRef;
  readonly executionEpoch: number;
  readonly occurredAt: string;
}

export interface MemoryRuntimeInput extends Omit<MemoryCompositionInput, 'paths' | 'projectKey'> {
  readonly paths: RuntimePaths;
  readonly configuration: LoadedConfiguration;
  readonly checkpointEvidence?: MemoryRuntimeCheckpointEvidencePort;
  readonly taskEvidence?: MemoryRuntimeTaskEvidencePort;
}

export interface MemoryRuntimeTaskEvidence {
  readonly directive: string;
  readonly input: string;
  readonly output: string;
  readonly evidenceRefs: readonly EvidenceRef[];
}

export interface MemoryRuntimeTaskEvidencePort {
  readTask(input: {
    readonly taskId: import('../../contracts/src/index.js').TaskId;
    readonly scope: ScopeRef;
  }): Promise<MemoryRuntimeTaskEvidence>;
  readEvidence?(input: {
    readonly evidence: EvidenceRef;
  }): Promise<{ readonly sourceRef: string; readonly sourceDigest: string; readonly text: string }>;
}

/**
 * Reads task directive/input/output evidence from the app-owned UI runtime
 * journal. Only the business content a reviewer needs is carried; no control
 * identity (operation, assignment, retry, health, continuation) is read.
 *
 * The reader is bound to the checkpoint's execution identity: the directive is
 * the revision in effect when that cycle started, and input/output come only
 * from that cycle's own operation records. Later task edits and later
 * executions therefore cannot rewrite the evidence of an earlier checkpoint,
 * so the published digest stays resolvable across delayed consumption and
 * recovery.
 */
export function filesystemTaskEvidence(input: {
  readonly journalPath: string;
}): MemoryRuntimeTaskEvidencePort {
  return {
    async readTask({ taskId, scope }) {
      const cycleId = scope.cycleId;
      if (cycleId === undefined) {
        throw new AppLifecycleError(
          'memory-task-evidence-invalid',
          `task evidence scope is missing the execution cycle for task ${taskId.value}`,
          'publish task evidence under the committed checkpoint execution scope',
          OWNER,
        );
      }
      let content: string;
      try {
        content = await readFile(input.journalPath, 'utf8');
      } catch (error) {
        throw new AppLifecycleError(
          'memory-task-evidence-missing',
          `task evidence journal is unavailable for task ${taskId.value}: ${error instanceof Error ? error.message : String(error)}`,
          'ensure the serve UI runtime has written its task journal before publishing a task memory boundary',
          OWNER,
        );
      }
      let latestDirective = '';
      let directive = '';
      let executionOperationId: string | undefined;
      let taskInput: string | undefined;
      let output = '';
      const runEvidenceRefs: EvidenceRef[] = [];
      for (const line of content.split('\n')) {
        const trimmed = line.trim();
        if (!trimmed) continue;
        let record: Record<string, unknown>;
        try {
          record = JSON.parse(trimmed) as Record<string, unknown>;
        } catch {
          throw new AppLifecycleError(
            'memory-task-evidence-corrupt',
            `task evidence journal is corrupt for task ${taskId.value}`,
            'preserve the UI runtime journal and repair its committed history',
            OWNER,
          );
        }
        if (record.kind === 'task.created' || record.kind === 'task.updated') {
          if ((record.taskId as { readonly value?: string } | undefined)?.value !== taskId.value) continue;
          if (typeof record.directive === 'string') latestDirective = record.directive;
          continue;
        }
        if (record.kind === 'operation.started') {
          if (executionOperationId !== undefined) continue;
          if ((record.taskId as { readonly value?: string } | undefined)?.value !== taskId.value) continue;
          if ((record.cycleId as { readonly value?: string } | undefined)?.value !== cycleId.value) continue;
          if (scope.operationId !== undefined
            && (record.operationId as { readonly value?: string } | undefined)?.value !== scope.operationId.value) continue;
          executionOperationId = (record.operationId as { readonly value?: string } | undefined)?.value;
          taskInput = typeof record.input === 'string' ? record.input : undefined;
          // The directive this execution actually ran under, not the latest edit.
          directive = latestDirective;
          continue;
        }
        if (record.kind !== 'operation.event' || executionOperationId === undefined) continue;
        if ((record.operationId as { readonly value?: string } | undefined)?.value !== executionOperationId) continue;
        if (typeof record.taskOutput === 'string' && record.taskOutput.trim()) {
          output = record.taskOutput;
        }
        const event = record.event as { readonly evidenceRefs?: readonly unknown[] } | undefined;
        if (event?.evidenceRefs !== undefined) {
          for (const candidate of event.evidenceRefs) {
            const normalized = normalizeRunEvidence(candidate);
            if (normalized !== undefined) runEvidenceRefs.push(normalized);
          }
        }
      }
      if (executionOperationId === undefined || taskInput === undefined) {
        throw new AppLifecycleError(
          'memory-task-evidence-unresolved',
          `task evidence execution is unavailable for cycle ${cycleId.value} of task ${taskId.value}`,
          'ensure the serve UI runtime has written that execution to its task journal before publishing its memory boundary',
          OWNER,
        );
      }
      return {
        directive,
        input: taskInput,
        output,
        evidenceRefs: runEvidenceRefs,
      };
    },
    async readEvidence({ evidence }) {
      let content: string;
      try {
        content = await readFile(input.journalPath, 'utf8');
      } catch (error) {
        throw new AppLifecycleError(
          'memory-run-evidence-missing',
          `run evidence journal is unavailable: ${error instanceof Error ? error.message : String(error)}`,
          'ensure the serve UI runtime has written its task journal before publishing its memory boundary',
          OWNER,
        );
      }
      let matched: EvidenceRef | undefined;
      for (const line of content.split('\n')) {
        const trimmed = line.trim();
        if (!trimmed) continue;
        let record: Record<string, unknown>;
        try {
          record = JSON.parse(trimmed) as Record<string, unknown>;
        } catch {
          continue;
        }
        if (record.kind !== 'operation.event') continue;
        const event = record.event as { readonly evidenceRefs?: readonly unknown[] } | undefined;
        if (event?.evidenceRefs === undefined) continue;
        for (const candidate of event.evidenceRefs) {
          const normalized = normalizeRunEvidence(candidate);
          if (normalized !== undefined && normalized.locator === evidence.locator) {
            matched = normalized;
            break;
          }
        }
        if (matched !== undefined) break;
      }
      if (matched === undefined) {
        throw new AppLifecycleError(
          'memory-run-evidence-missing',
          `run evidence is unavailable for ${evidence.locator}`,
          'ensure the serve UI runtime journal contains the operation event that produced this evidence',
          OWNER,
        );
      }
      return {
        sourceRef: matched.locator,
        sourceDigest: matched.digest!,
        text: runEvidenceText(matched),
      };
    },
  };
}

export interface MemoryRuntimeCheckpointEvidencePort {
  readCommitted(input: {
    readonly checkpoint: Checkpoint;
  }): Promise<{ readonly checkpoint: Checkpoint; readonly recordDigest: string }>;
  readCommittedAt?(input: {
    readonly scope: ScopeRef;
    readonly commitRef: JournalCommitRef;
  }): Promise<{ readonly checkpoint: Checkpoint; readonly recordDigest: string }>;
  readEvidence(input: {
    readonly evidence: EvidenceRef;
    readonly allowLegacyCheckpointDigest?: boolean;
  }): Promise<{ readonly sourceRef: string; readonly sourceDigest: string; readonly text: string }>;
}

/**
 * Canonical journal-backed checkpoint evidence port.
 *
 * Committed checkpoints and closure records live in the same authoritative
 * Organ Journal. The port reads both from one exact file path. A caller that
 * still has an explicitly bound legacy per-cycle evidence kind may supply
 * `fallbackFilePathFor`; the fallback is selected by the evidence locator, not
 * by catching a failed canonical read.
 */
export function createJournalCheckpointEvidencePort(input: {
  readonly filePath: string;
  readonly fallbackFilePathFor?: (scope: ScopeRef) => string;
}): MemoryRuntimeCheckpointEvidencePort {
  if (!input.filePath.trim()) {
    throw new AppLifecycleError(
      'checkpoint-journal-invalid',
      'checkpoint evidence journal path is required',
      'provide the canonical checkpoint journal path before composing memory evidence',
      OWNER,
    );
  }
  const closurePrefix = 'humanagent://checkpoint-closure/';
  const checkpointPrefix = 'humanagent://checkpoint/';
  return {
    async readCommitted({ checkpoint }) {
      return readCommittedCheckpoint({
        filePath: input.filePath,
        scope: checkpoint.scope,
        checkpointId: checkpoint.id,
      });
    },
    async readCommittedAt({ scope, commitRef }) {
      const records = await verifiedJournalRecords(input.filePath);
      const record = records.find((candidate) => candidate.seq === commitRef.journalSeq);
      if (
        record === undefined
        || record.kind !== 'checkpoint'
        || record.checkpoint === undefined
        || record.commitId !== commitRef.commitId
        || record.recordDigest !== commitRef.recordDigest
        || !sameOrganTaskScope(scope, record.checkpoint.scope)
      ) {
        throw new AppLifecycleError(
          'checkpoint-evidence-receipt-mismatch',
          `checkpoint receipt does not identify one committed task record: ${commitRef.journalSeq}`,
          'read the exact committed checkpoint receipt before publishing the rewind group',
          OWNER,
        );
      }
      return { checkpoint: record.checkpoint, recordDigest: record.recordDigest };
    },
    async readEvidence({ evidence, allowLegacyCheckpointDigest }) {
      const isReceiptQualified = evidence.locator.startsWith(CHECKPOINT_RECEIPT_EVIDENCE_PREFIX);
      const isCanonical = isReceiptQualified
        || evidence.locator.startsWith(closurePrefix)
        || evidence.locator.startsWith(checkpointPrefix);
      const filePath = isCanonical
        ? input.filePath
        : input.fallbackFilePathFor?.(evidence.scope) ?? input.filePath;
      if (isReceiptQualified) {
        const match = /^([0-9]+)\/(.+)$/.exec(
          evidence.locator.slice(CHECKPOINT_RECEIPT_EVIDENCE_PREFIX.length),
        );
        const journalSeq = match === null ? Number.NaN : Number(match[1]);
        const checkpointId = match?.[2];
        const records = await verifiedJournalRecords(filePath);
        const record = Number.isSafeInteger(journalSeq)
          ? records.find((candidate) => candidate.seq === journalSeq)
          : undefined;
        const digest = record?.checkpoint === undefined
          ? undefined
          : checkpointEvidenceDigest(record.checkpoint);
        const legacyReceiptMatch = allowLegacyCheckpointDigest === true
          && checkpointId !== undefined
          && record?.checkpoint?.id.value === checkpointId
          && evidence.digest === `checkpoint:${checkpointId}`;
        if (
          record === undefined
          || record.kind !== 'checkpoint'
          || record.checkpoint === undefined
          || checkpointId === undefined
          || record.checkpoint.id.value !== checkpointId
          || (digest !== evidence.digest && !legacyReceiptMatch)
          || !sameOrganTaskScope(evidence.scope, record.checkpoint.scope)
        ) {
          throw new AppLifecycleError(
            'checkpoint-evidence-missing',
            `checkpoint receipt evidence is unavailable or drifted: ${evidence.locator}`,
            'refresh the rewind group from the authoritative journal receipt',
            'app-checkpoint-journal',
          );
        }
        return {
          sourceRef: evidence.locator,
          sourceDigest: digest!,
          text: checkpointEvidenceText(record.checkpoint),
        };
      }
      if (evidence.locator.startsWith(closurePrefix)) {
        const closureId = evidence.locator.slice(closurePrefix.length);
        const closure = await createJsonlCheckpointClosurePort({ filePath }).read(closureId);
        if (!closure) {
          throw new AppLifecycleError(
            'checkpoint-closure-evidence-missing',
            `checkpoint closure evidence is unavailable: ${evidence.locator}`,
            'commit the closure before publishing the memory boundary',
            'app-checkpoint-journal',
          );
        }
        return {
          sourceRef: checkpointClosureEvidenceLocator(closureId),
          sourceDigest: checkpointClosureEvidenceDigest(closure),
          text: checkpointClosureEvidenceText(closure),
        };
      }
      return readCheckpointEvidence({
        filePath,
        scope: evidence.scope,
        evidence,
      });
    },
  };
}

export interface MemoryRuntimeRewindEvidence {
  readonly evidence: EvidenceRef;
  readonly fingerprint: string;
}

export interface MemoryRuntimeRewindGroup {
  readonly reentries: readonly ClosureRecord[];
  readonly steps: readonly MemoryRuntimeRewindGroupStep[];
  readonly recoveryCheckpoint: Checkpoint;
  readonly recoveryCheckpointRecordDigest: string;
  readonly recoveryCheckpointCommitRef: JournalCommitRef;
  readonly actualPaths?: readonly EvidenceRef[];
  readonly declaredPaths?: readonly EvidenceRef[];
  readonly corrections?: readonly MemoryRuntimeRewindEvidence[];
  readonly errors?: readonly MemoryRuntimeRewindEvidence[];
  readonly successEvidence?: readonly EvidenceRef[];
}

export interface MemoryRuntimeRewindGroupStep {
  readonly reentry: ClosureRecord;
  readonly reentryScope: ScopeRef;
  readonly failedCheckpoint: Checkpoint;
  readonly failedCheckpointCommitRef: JournalCommitRef;
  readonly rewindCheckpoint: Checkpoint;
  readonly rewindCheckpointCommitRef: JournalCommitRef;
}

export interface MemoryRuntimeRewindGroupReceipt {
  readonly messageId: string;
  readonly streamId: string;
}

export interface MemoryRuntimeBoundaryPublisher {
  publish(input: {
    readonly checkpoint: Checkpoint;
    readonly recordDigest: string;
    readonly trigger: MemoryAnalysisTrigger;
    readonly relatedCheckpoints?: readonly Checkpoint[];
    readonly rewind?: {
      readonly failedCheckpoint: Checkpoint;
      readonly failedCheckpointRecordDigest: string;
      readonly selectedCheckpoint?: Checkpoint;
      readonly selectedCheckpointRecordDigest?: string;
      readonly recoveryCheckpoint: Checkpoint;
      readonly recoveryCheckpointRecordDigest: string;
      readonly reentry: ClosureRecord;
      readonly actualPaths?: readonly EvidenceRef[];
      readonly declaredPaths?: readonly EvidenceRef[];
      readonly corrections?: readonly MemoryRuntimeRewindEvidence[];
      readonly errors?: readonly MemoryRuntimeRewindEvidence[];
      readonly successEvidence?: readonly EvidenceRef[];
    };
  }): Promise<void>;
  publishTask(input: {
    readonly checkpoint: Checkpoint;
    readonly recordDigest: string;
    readonly trigger: MemoryAnalysisTrigger;
  }): Promise<void>;
  publishRewindGroup(input: {
    readonly checkpoint: Checkpoint;
    readonly recordDigest: string;
    readonly rewind: MemoryRuntimeRewindGroup;
  }): Promise<MemoryRuntimeRewindGroupReceipt>;
}

export interface MemoryRuntimeEventConsumer {
  consume(input?: { readonly limit?: number }): Promise<Awaited<ReturnType<typeof consumeEvents>>>;
}

export interface MemoryAnalysisStatus {
  readonly mode: 'model' | 'deterministic';
  readonly state: 'idle' | 'running' | 'succeeded' | 'waiting' | 'failed' | 'unknown';
  readonly operationRef?: string;
  readonly failureRef?: string;
  readonly consumerKey?: string;
  readonly committedAt?: string;
}

export interface MemoryReviewCandidateState {
  readonly candidateId: string;
  readonly state: 'candidate' | 'approved' | 'rejected';
  readonly namespace: 'project' | 'global';
  readonly projectKey: string;
  readonly taskId?: string;
  readonly category: import('../../contracts/src/index.js').MemoryCandidateCategory;
  readonly kind: import('../../contracts/src/index.js').MemoryKind;
  readonly summary: string;
  readonly sourceRefs: readonly string[];
  readonly sourceDigests: readonly string[];
  readonly evidenceRefs: readonly string[];
}

export interface MemoryReviewState {
  readonly analysis: MemoryAnalysisStatus;
  readonly autoUpdate: boolean;
  readonly candidates: readonly MemoryReviewCandidateState[];
  readonly boundaryAttentions?: readonly import('../../contracts/src/index.js').Attention[];
  readonly boundaryError?: AppLifecycleError;
}

export interface MemoryRuntime {
  readonly composition: MemoryComposition;
  readonly journal: JsonlEventJournal;
  readonly ports: EventBusPorts;
  readonly publisher: {
    prepareProjectPatch(input: {
      readonly event: ReturnType<typeof createMemoryAnalysisRequestedEvent>;
      readonly checkpoint: Checkpoint;
    }): Promise<ReturnType<typeof createMemoryAnalysisRequestedEvent>>;
    publish(input: {
      readonly event: ReturnType<typeof createMemoryAnalysisRequestedEvent>;
      readonly checkpoint: Checkpoint;
      readonly recordDigest: string;
    }): Promise<void>;
  };
  readonly boundaryPublisher: MemoryRuntimeBoundaryPublisher;
  readonly consume: MemoryRuntimeEventConsumer['consume'];
  readonly reviewState: () => Promise<MemoryReviewState>;
}

function sameScope(left: ScopeRef, right: ScopeRef): boolean {
  return left.organId.value === right.organId.value
    && left.taskId?.value === right.taskId?.value
    && left.cycleId?.value === right.cycleId?.value
    && left.operationId?.value === right.operationId?.value;
}

function bindingScope(binding: MemoryAnalysisWakeBinding): ScopeRef {
  if (binding.scope.namespace !== 'project') {
    throw new AppLifecycleError(
      'memory-boundary-scope-invalid',
      'memory boundary events require a project-scoped binding',
      'configure the memory binding with project scope',
      OWNER,
    );
  }
  return {
    organId: binding.scope.organId,
    ...(binding.taskId === undefined ? {} : { taskId: binding.taskId }),
  };
}

function sameEvidence(left: EvidenceRef, right: EvidenceRef): boolean {
  return left.locator === right.locator
    && left.digest === right.digest
    && sameScope(left.scope, right.scope);
}

function isScopedId(value: unknown, kind: string): value is { readonly scope: string; readonly value: string } {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false;
  const candidate = value as { readonly scope?: unknown; readonly value?: unknown };
  return candidate.scope === kind && typeof candidate.value === 'string' && candidate.value.trim().length > 0;
}

function isScopeRef(value: unknown): value is ScopeRef {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false;
  const candidate = value as {
    readonly organId?: unknown;
    readonly taskId?: unknown;
    readonly cycleId?: unknown;
    readonly operationId?: unknown;
  };
  return isScopedId(candidate.organId, 'organ')
    && (candidate.taskId === undefined || isScopedId(candidate.taskId, 'task'))
    && (candidate.cycleId === undefined || isScopedId(candidate.cycleId, 'cycle'))
    && (candidate.operationId === undefined || isScopedId(candidate.operationId, 'operation'));
}

function explicitSubmissionPendingRoot(locksRoot: string, bindingRef: string): string {
  return join(
    locksRoot,
    EXPLICIT_SUBMISSION_PENDING_ROOT,
    createHash('sha256').update(bindingRef).digest('hex'),
  );
}

function legacyExplicitSubmissionPendingRoot(locksRoot: string, bindingRef: string): string {
  return join(
    locksRoot,
    EXPLICIT_SUBMISSION_PENDING_ROOT,
    encodeURIComponent(bindingRef),
  );
}

function explicitSubmissionPendingPath(input: {
  readonly locksRoot: string;
  readonly bindingRef: string;
  readonly submissionId: string;
}): string {
  return join(
    explicitSubmissionPendingRoot(input.locksRoot, input.bindingRef),
    `${createHash('sha256').update(input.submissionId).digest('hex')}.json`,
  );
}

function legacyExplicitSubmissionPendingPath(input: {
  readonly locksRoot: string;
  readonly bindingRef: string;
  readonly submissionId: string;
}): string {
  return join(
    legacyExplicitSubmissionPendingRoot(input.locksRoot, input.bindingRef),
    `${encodeURIComponent(input.submissionId)}.json`,
  );
}

function validatePendingExplicitSubmission(value: unknown): PendingExplicitSubmission {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new AppLifecycleError(
      'memory-explicit-submission-recovery-invalid',
      'pending explicit memory submission is invalid',
      'preserve the pending submission and inspect its durable record',
      OWNER,
    );
  }
  const pending = value as Partial<PendingExplicitSubmission>;
  try {
    if (pending.schemaVersion !== 1) throw new Error('schema version is invalid');
    validateMemorySubmission(pending.submission as MemorySubmission);
    if (typeof pending.bindingRef !== 'string' || !pending.bindingRef.trim()) throw new Error('bindingRef is required');
    if (typeof pending.consumerKey !== 'string' || !pending.consumerKey.trim()) throw new Error('consumerKey is required');
    if (typeof pending.streamId !== 'string' || !pending.streamId.trim()) throw new Error('streamId is required');
    if (!isScopeRef(pending.scope)) throw new Error('scope is invalid');
    if (!Number.isSafeInteger(pending.executionEpoch) || pending.executionEpoch! < 1) throw new Error('executionEpoch is invalid');
    if (typeof pending.occurredAt !== 'string' || !Number.isFinite(Date.parse(pending.occurredAt))) {
      throw new Error('occurredAt is invalid');
    }
  } catch (error) {
    throw new AppLifecycleError(
      'memory-explicit-submission-recovery-invalid',
      `pending explicit memory submission is invalid: ${error instanceof Error ? error.message : String(error)}`,
      'preserve the pending submission and inspect its durable record',
      OWNER,
    );
  }
  return pending as PendingExplicitSubmission;
}

async function syncDirectory(path: string): Promise<void> {
  const directory = await open(path, 'r');
  try {
    await directory.sync();
  } finally {
    await directory.close();
  }
}

function assertMatchingPendingExplicitSubmission(
  existing: PendingExplicitSubmission,
  incoming: PendingExplicitSubmission,
): void {
  const sameIntent = existing.schemaVersion === incoming.schemaVersion
    && existing.bindingRef === incoming.bindingRef
    && existing.consumerKey === incoming.consumerKey
    && existing.streamId === incoming.streamId
    && existing.executionEpoch === incoming.executionEpoch
    && sameScope(existing.scope, incoming.scope)
    && canonicalJsonStringify(existing.submission) === canonicalJsonStringify(incoming.submission);
  if (!sameIntent) {
    throw new AppLifecycleError(
      'memory-explicit-submission-recovery-conflict',
      `pending explicit memory submission identity conflicts with durable state: ${incoming.submission.submissionId}`,
      'preserve the pending submission and inspect its durable record',
      OWNER,
    );
  }
}

async function persistPendingExplicitSubmission(input: {
  readonly locksRoot: string;
  readonly pending: PendingExplicitSubmission;
}): Promise<PendingExplicitSubmission> {
  const root = explicitSubmissionPendingRoot(input.locksRoot, input.pending.bindingRef);
  await mkdir(root, { recursive: true });
  const path = explicitSubmissionPendingPath({
    locksRoot: input.locksRoot,
    bindingRef: input.pending.bindingRef,
    submissionId: input.pending.submission.submissionId,
  });
  const existing = await loadPendingExplicitSubmission(path);
  if (existing) {
    assertMatchingPendingExplicitSubmission(existing, input.pending);
    return existing;
  }
  const temp = `${path}.${process.pid}.${randomUUID()}.tmp`;
  const handle = await open(temp, 'wx');
  try {
    await handle.writeFile(`${JSON.stringify(input.pending)}\n`, 'utf8');
    await handle.sync();
  } finally {
    await handle.close();
  }
  try {
    await link(temp, path);
    await rm(temp);
    await syncDirectory(root);
    return input.pending;
  } catch (error) {
    await rm(temp, { force: true }).catch(() => undefined);
    if ((error as { readonly code?: string }).code === 'EEXIST') {
      const raced = await loadPendingExplicitSubmission(path);
      if (raced) {
        assertMatchingPendingExplicitSubmission(raced, input.pending);
        return raced;
      }
    }
    throw error;
  }
}

async function loadPendingExplicitSubmission(path: string): Promise<PendingExplicitSubmission | undefined> {
  try {
    return validatePendingExplicitSubmission(JSON.parse(await readFile(path, 'utf8')));
  } catch (error) {
    if ((error as { readonly code?: string }).code === 'ENOENT') return undefined;
    if (error instanceof AppLifecycleError) throw error;
    throw new AppLifecycleError(
      'memory-explicit-submission-recovery-invalid',
      `pending explicit memory submission cannot be read: ${error instanceof Error ? error.message : String(error)}`,
      'preserve the pending submission and inspect its durable record',
      OWNER,
    );
  }
}

async function readPendingExplicitSubmission(path: string): Promise<PendingExplicitSubmission> {
  const pending = await loadPendingExplicitSubmission(path);
  if (!pending) {
    throw new AppLifecycleError(
      'memory-explicit-submission-recovery-missing',
      `pending explicit memory submission is missing: ${path}`,
      'preserve the accepted submission and inspect its durable record',
      OWNER,
    );
  }
  return pending;
}

async function clearPendingExplicitSubmission(input: {
  readonly locksRoot: string;
  readonly bindingRef: string;
  readonly submissionId: string;
}): Promise<void> {
  const candidates = [
    { root: explicitSubmissionPendingRoot(input.locksRoot, input.bindingRef), path: explicitSubmissionPendingPath(input) },
    { root: legacyExplicitSubmissionPendingRoot(input.locksRoot, input.bindingRef), path: legacyExplicitSubmissionPendingPath(input) },
  ];
  for (const candidate of candidates) {
    try {
      await rm(candidate.path);
      await syncDirectory(candidate.root);
    } catch (error) {
      if ((error as { readonly code?: string }).code !== 'ENOENT') throw error;
    }
  }
}

function assertPendingExplicitSubmissionBinding(input: {
  readonly pending: PendingExplicitSubmission;
  readonly binding: MemoryRuntimeInput['binding'];
  readonly consumer: EventConsumerBinding;
}): void {
  if (
    input.pending.bindingRef !== input.binding.bindingRef
    || input.pending.consumerKey !== input.consumer.consumerKey
    || input.pending.streamId !== input.consumer.streamIds[0]
    || input.pending.executionEpoch !== input.binding.executionEpoch
    || !sameScope(input.pending.scope, input.consumer.scope)
  ) {
    throw new AppLifecycleError(
      'memory-explicit-submission-recovery-binding-mismatch',
      'pending explicit memory submission does not match the active wake binding',
      'recover the submission with its original memory binding',
      OWNER,
    );
  }
}

function legacyCheckpointIdForLocator(locator: string): string | undefined {
  if (locator.startsWith('humanagent://checkpoint/')) {
    return locator.slice('humanagent://checkpoint/'.length);
  }
  if (locator.startsWith(CHECKPOINT_RECEIPT_EVIDENCE_PREFIX)) {
    const match = /^([0-9]+)\/(.+)$/.exec(locator.slice(CHECKPOINT_RECEIPT_EVIDENCE_PREFIX.length));
    return match?.[2];
  }
  return undefined;
}

function matchesLegacyCheckpointDigest(
  submission: MemorySubmission,
  content: { readonly sourceRef: string; readonly sourceDigest: string; readonly text: string },
  textDigest: string,
): boolean {
  if (content.sourceDigest !== textDigest) return false;
  const checkpointId = legacyCheckpointIdForLocator(submission.contentRef);
  if (checkpointId !== undefined) {
    if (submission.contentDigest !== `checkpoint:${checkpointId}`) return false;
    try {
      const parsed = JSON.parse(content.text) as { readonly id?: { readonly value?: unknown } };
      return parsed.id?.value === checkpointId;
    } catch {
      return false;
    }
  }
  if (submission.contentRef.startsWith('humanagent://checkpoint-closure/')) {
    const closureId = submission.contentRef.slice('humanagent://checkpoint-closure/'.length);
    if (submission.contentDigest !== content.text) return false;
    try {
      const parsed = JSON.parse(content.text) as { readonly closureId?: unknown };
      return parsed.closureId === closureId;
    } catch {
      return false;
    }
  }
  return false;
}

async function verifyAndReadExplicitSubmissionEvidence(input: {
  readonly submission: MemorySubmission;
  readonly scope: ScopeRef;
  readonly evidenceSource: MemoryEvidenceSourcePort;
  readonly allowLegacyCheckpointDigest?: boolean;
}): Promise<{ readonly evidence: EvidenceRef }> {
  const unsupportedEvidence = input.submission.evidenceRefs.find((ref) => ref !== input.submission.contentRef);
  if (unsupportedEvidence !== undefined) {
    throw new AppLifecycleError(
      'memory-explicit-submission-evidence-unsupported',
      `explicit submission evidence cannot be verified without a digest: ${unsupportedEvidence}`,
      'submit only the verified contentRef until the evidence source can provide a digest',
      OWNER,
    );
  }
  const contentEvidence: EvidenceRef = {
    evidenceId: id('evidence', `memory-submission-${createHash('sha256').update(input.submission.submissionId).digest('hex')}`),
    kind: 'operation',
    source: OWNER,
    locator: input.submission.contentRef,
    digest: input.submission.contentDigest,
    scope: input.scope,
  };
  const content = await input.evidenceSource.read({
    projectKey: input.submission.projectKey,
    scope: input.scope.taskId === undefined
      ? { kind: 'organ', organId: input.scope.organId }
      : { kind: 'task', organId: input.scope.organId, taskId: input.scope.taskId },
    evidence: contentEvidence,
    ...(input.allowLegacyCheckpointDigest === true ? { allowLegacyCheckpointDigest: true } : {}),
  });
  const textDigest = `sha256:${createHash('sha256').update(content.text).digest('hex')}`;
  const exactDigestMatch = content.sourceDigest === input.submission.contentDigest
    && textDigest === input.submission.contentDigest;
  const legacyDigestMatch = input.allowLegacyCheckpointDigest === true
    && matchesLegacyCheckpointDigest(input.submission, content, textDigest);
  if (
    content.sourceRef !== input.submission.contentRef
    || !content.text.trim()
    || (!exactDigestMatch && !legacyDigestMatch)
  ) {
    throw new AppLifecycleError(
      'memory-explicit-submission-evidence-invalid',
      `explicit submission content digest or identity drifted: ${input.submission.contentRef}`,
      'refresh the submitted content evidence before requesting memory analysis',
      OWNER,
    );
  }
  return {
    evidence: legacyDigestMatch
      ? { ...contentEvidence, digest: content.sourceDigest }
      : contentEvidence,
  };
}

async function publishPendingExplicitSubmission(input: {
  readonly pending: PendingExplicitSubmission;
  readonly evidenceSource: MemoryEvidenceSourcePort;
  readonly ports: EventBusPorts;
}): Promise<void> {
  const { submission, scope, executionEpoch, occurredAt, streamId } = input.pending;
  const { evidence: contentEvidence } = await verifyAndReadExplicitSubmissionEvidence({
    submission,
    scope,
    evidenceSource: input.evidenceSource,
    allowLegacyCheckpointDigest: true,
  });
  const hashedMessageId = `memory-submission-${createHash('sha256').update(submission.submissionId).digest('hex')}`;
  const legacyMessageId = `memory-submission-${submission.submissionId}`;
  const existingLegacy = legacyMessageId === hashedMessageId
    ? null
    : await input.ports.journal.readEvent({ streamId, messageId: legacyMessageId }).catch(() => null);
  if (existingLegacy !== null) {
    return;
  }
  const event = createMemoryAnalysisRequestedEvent({
    messageId: hashedMessageId,
    streamId,
    scope,
    occurredAt,
    summary: submission.observation,
    evidenceRefs: [contentEvidence],
    executionEpoch,
    trigger: 'explicit-submission',
    requestedKind: submission.requestedKind,
    candidateCategory: submission.candidateCategory,
  });
  await publishEvent(input.ports, { publisherId: PUBLISHER_ID, event });
}

async function validateExplicitSubmissionEvidence(input: {
  readonly submission: MemorySubmission;
  readonly scope: ScopeRef;
  readonly evidenceSource: MemoryEvidenceSourcePort;
  readonly allowLegacyCheckpointDigest?: boolean;
}): Promise<void> {
  await verifyAndReadExplicitSubmissionEvidence(input);
}

function explicitSubmissionScope(input: {
  readonly binding: MemoryRuntimeInput['binding'];
  readonly submission: MemorySubmission;
  readonly consumer: EventConsumerBinding;
}): ScopeRef {
  if (input.binding.interactionScopeId === undefined && input.submission.taskId === undefined) {
    throw new AppLifecycleError(
      'memory-explicit-submission-scope-missing',
      'task-bound memory submission is missing its task identity',
      'refresh the trusted task binding before submitting memory',
      OWNER,
    );
  }
  if (input.binding.interactionScopeId === undefined && input.submission.taskId?.value !== input.binding.taskId?.value) {
    throw new AppLifecycleError(
      'memory-explicit-submission-scope-mismatch',
      'memory submission task does not match the wake binding',
      'submit through the trusted task binding',
      OWNER,
    );
  }
  return input.consumer.scope;
}

function createPendingExplicitSubmission(input: {
  readonly binding: MemoryRuntimeInput['binding'];
  readonly submission: MemorySubmission;
  readonly consumer: EventConsumerBinding;
}): PendingExplicitSubmission {
  return {
    schemaVersion: 1,
    submission: input.submission,
    bindingRef: input.binding.bindingRef,
    consumerKey: input.consumer.consumerKey,
    streamId: input.consumer.streamIds[0]!,
    scope: explicitSubmissionScope(input),
    executionEpoch: input.binding.executionEpoch,
    occurredAt: new Date().toISOString(),
  };
}

async function readPendingExplicitSubmissionByIdentity(input: {
  readonly locksRoot: string;
  readonly bindingRef: string;
  readonly submissionId: string;
}): Promise<PendingExplicitSubmission> {
  const primary = explicitSubmissionPendingPath(input);
  try {
    return await readPendingExplicitSubmission(primary);
  } catch (error) {
    const code = (error as { readonly cause?: { readonly code?: string }; readonly code?: string }).cause?.code
      ?? (error as { readonly code?: string }).code;
    if (code !== 'ENOENT' && code !== 'memory-explicit-submission-recovery-missing') throw error;
    return await readPendingExplicitSubmission(legacyExplicitSubmissionPendingPath(input));
  }
}

async function recoverPendingExplicitSubmissions(input: {
  readonly locksRoot: string;
  readonly binding: MemoryRuntimeInput['binding'];
  readonly consumer: EventConsumerBinding;
  readonly submit: (pending: PendingExplicitSubmission) => Promise<unknown>;
}): Promise<void> {
  const roots = [
    explicitSubmissionPendingRoot(input.locksRoot, input.binding.bindingRef),
    legacyExplicitSubmissionPendingRoot(input.locksRoot, input.binding.bindingRef),
  ];
  const seenSubmissionIds = new Set<string>();
  for (const root of new Set(roots)) {
    let entries;
    try {
      entries = await readdir(root, { withFileTypes: true });
    } catch (error) {
      if ((error as { readonly code?: string }).code === 'ENOENT') continue;
      throw error;
    }
    for (const entry of entries) {
      if (!entry.isFile() || !entry.name.endsWith('.json')) continue;
      const pending = await readPendingExplicitSubmission(join(root, entry.name));
      assertPendingExplicitSubmissionBinding({
        pending,
        binding: input.binding,
        consumer: input.consumer,
      });
      if (seenSubmissionIds.has(pending.submission.submissionId)) continue;
      seenSubmissionIds.add(pending.submission.submissionId);
      await input.submit(pending);
    }
  }
}

function checkpointEvidenceRef(checkpoint: Checkpoint): EvidenceRef {
  return {
    evidenceId: id('evidence', `checkpoint-${checkpoint.id.value}`),
    kind: 'operation',
    source: OWNER,
    locator: checkpointEvidenceLocator(checkpoint),
    digest: checkpointEvidenceDigest(checkpoint),
    scope: checkpoint.scope,
  };
}

/**
 * Receipt-qualified checkpoint evidence. The plain locator carries only the
 * checkpoint id, so two actual checkpoints of one id across cycles collapse
 * into one identity. The committed journal sequence and commit id separate the
 * real receipts while the digest still binds the exact committed checkpoint.
 */
function checkpointReceiptEvidenceRef(input: {
  readonly commitRef: JournalCommitRef;
  readonly checkpoint: Checkpoint;
  readonly role: string;
}): EvidenceRef {
  if (!Number.isSafeInteger(input.commitRef.journalSeq)) {
    throw new AppLifecycleError(
      'memory-boundary-rewind-checkpoint-receipt-invalid',
      `${input.role} checkpoint receipt has no committed journal sequence: ${input.checkpoint.id.value}`,
      'bind the rewind group to a committed checkpoint journal receipt',
      OWNER,
    );
  }
  return {
    evidenceId: id('evidence', `${input.role}-checkpoint-${input.commitRef.journalSeq}`),
    kind: 'operation',
    source: OWNER,
    locator: `${CHECKPOINT_RECEIPT_EVIDENCE_PREFIX}${input.commitRef.journalSeq}/${input.checkpoint.id.value}`,
    digest: checkpointEvidenceDigest(input.checkpoint),
    scope: input.checkpoint.scope,
  };
}

function taskEvidenceRef(input: {
  readonly evidenceId: string;
  readonly locator: string;
  readonly text: string;
  readonly scope: ScopeRef;
}): EvidenceRef {
  return {
    evidenceId: id('evidence', input.evidenceId),
    kind: 'operation',
    source: OWNER,
    locator: input.locator,
    digest: `sha256:${createHash('sha256').update(input.text).digest('hex')}`,
    scope: input.scope,
  };
}

interface TaskEvidenceContent {
  readonly directive: string;
  readonly input: string;
  readonly output: string;
}

function taskEvidenceContent(evidence: MemoryRuntimeTaskEvidence): string {
  return JSON.stringify({
    directive: evidence.directive,
    input: evidence.input,
    output: evidence.output,
  });
}

function runEvidenceText(evidence: EvidenceRef): string {
  return JSON.stringify({
    evidenceId: evidence.evidenceId.value,
    kind: evidence.kind,
    source: evidence.source,
    locator: evidence.locator,
  });
}

function runEvidenceDigest(evidence: EvidenceRef): string {
  return `sha256:${createHash('sha256').update(runEvidenceText(evidence)).digest('hex')}`;
}

function runEvidenceScope(value: unknown): ScopeRef | undefined {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
  const scope = value as Record<string, unknown>;
  const scopedId = (key: string, expectedScope: string): { readonly scope: string; readonly value: string } | undefined => {
    const candidate = scope[key];
    if (!candidate || typeof candidate !== 'object' || Array.isArray(candidate)) return undefined;
    const id = candidate as Record<string, unknown>;
    return id.scope === expectedScope && typeof id.value === 'string' && id.value.trim().length > 0
      ? { scope: expectedScope, value: id.value }
      : undefined;
  };
  const organId = scopedId('organId', 'organ');
  if (organId === undefined) return undefined;
  const taskId = scope.taskId === undefined ? undefined : scopedId('taskId', 'task');
  const cycleId = scope.cycleId === undefined ? undefined : scopedId('cycleId', 'cycle');
  const operationId = scope.operationId === undefined ? undefined : scopedId('operationId', 'operation');
  if (
    (scope.taskId !== undefined && taskId === undefined)
    || (scope.cycleId !== undefined && cycleId === undefined)
    || (scope.operationId !== undefined && operationId === undefined)
  ) {
    return undefined;
  }
  return {
    organId: organId as ScopeRef['organId'],
    ...(taskId === undefined ? {} : { taskId: taskId as NonNullable<ScopeRef['taskId']> }),
    ...(cycleId === undefined ? {} : { cycleId: cycleId as NonNullable<ScopeRef['cycleId']> }),
    ...(operationId === undefined ? {} : { operationId: operationId as NonNullable<ScopeRef['operationId']> }),
  };
}

function normalizeRunEvidence(value: unknown): EvidenceRef | undefined {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
  const candidate = value as Record<string, unknown>;
  const evidenceId = candidate.evidenceId as { readonly scope?: string; readonly value?: string } | undefined;
  const kind = candidate.kind;
  const scope = runEvidenceScope(candidate.scope);
  if (
    evidenceId?.scope !== 'evidence'
    || typeof evidenceId.value !== 'string'
    || (kind !== 'execution' && kind !== 'tool' && kind !== 'operation' && kind !== 'external')
    || typeof candidate.source !== 'string'
    || typeof candidate.locator !== 'string'
    || scope === undefined
  ) {
    return undefined;
  }
  const base: EvidenceRef = {
    evidenceId: { scope: 'evidence', value: evidenceId.value },
    kind,
    source: candidate.source,
    locator: candidate.locator,
    scope,
  };
  return typeof candidate.digest === 'string' && candidate.digest.trim().length > 0
    ? { ...base, digest: candidate.digest }
    : { ...base, digest: runEvidenceDigest(base) };
}

async function readTaskEvidenceText(input: {
  readonly taskEvidence: MemoryRuntimeTaskEvidencePort | undefined;
  readonly evidence: EvidenceRef;
}): Promise<{ readonly sourceRef: string; readonly sourceDigest: string; readonly text: string }> {
  if (input.taskEvidence === undefined) {
    throw new AppLifecycleError(
      'memory-task-evidence-unavailable',
      `task evidence reader is not configured: ${input.evidence.locator}`,
      'compose the runtime memory boundary with the UI runtime task journal reader',
      OWNER,
    );
  }
  const taskId = input.evidence.scope.taskId;
  if (taskId === undefined) {
    throw new AppLifecycleError(
      'memory-task-evidence-invalid',
      `task evidence scope is missing a task id: ${input.evidence.locator}`,
      'publish task evidence under the committed checkpoint task scope',
      OWNER,
    );
  }
  const task = await input.taskEvidence.readTask({
    taskId,
    scope: input.evidence.scope,
  });
  return {
    sourceRef: input.evidence.locator,
    sourceDigest: input.evidence.digest!,
    text: taskEvidenceContent(task),
  };
}

function closureEvidenceRef(closure: ClosureRecord, scope: ScopeRef): EvidenceRef {
  const closureId = 'closureId' in closure ? closure.closureId : closure.deadEndRef;
  const evidenceId = `checkpoint-closure-${createHash('sha256').update(closureId).digest('hex').slice(0, 24)}`;
  return {
    evidenceId: id('evidence', evidenceId),
    kind: 'operation',
    source: OWNER,
    locator: checkpointClosureEvidenceLocator(closureId),
    digest: checkpointClosureEvidenceDigest(closure),
    scope,
  };
}

function sameOrganTaskScope(left: ScopeRef, right: ScopeRef): boolean {
  return left.organId.value === right.organId.value
    && left.taskId?.value === right.taskId?.value;
}

/**
 * Identity of one whole committed interval. It is derived from the organ/task
 * scope, the recovery checkpoint id and the exact recovery receipt, so the
 * same actual interval always replays to one event while genuinely different
 * evidence keeps its own identity.
 */
export function rewindGroupMessageId(input: {
  readonly scope: ScopeRef;
  readonly recoveryCheckpoint: Checkpoint;
  readonly recoveryCheckpointCommitRef: JournalCommitRef;
}): string {
  const identity = JSON.stringify([
    input.scope.organId.scope,
    input.scope.organId.value,
    input.scope.taskId?.scope,
    input.scope.taskId?.value,
    input.scope.cycleId?.scope,
    input.scope.cycleId?.value,
    input.scope.operationId?.scope,
    input.scope.operationId?.value,
    input.recoveryCheckpoint.id.scope,
    input.recoveryCheckpoint.id.value,
    input.recoveryCheckpointCommitRef.journalSeq,
    input.recoveryCheckpointCommitRef.commitId,
  ]);
  return `rewind-group-${createHash('sha256').update(identity).digest('hex')}`;
}

function memoryScopeForEvidence(evidence: EvidenceRef): MemoryScope {
  return evidence.scope.taskId === undefined
    ? { kind: 'organ', organId: evidence.scope.organId }
    : { kind: 'task', organId: evidence.scope.organId, taskId: evidence.scope.taskId };
}

async function resolvePublisherEvidence(input: {
  readonly evidence: EvidenceRef;
  readonly evidenceSource: MemoryEvidenceSourcePort;
  readonly projectKey: string;
  readonly boundaryScope: ScopeRef;
  readonly role: string;
}): Promise<{ readonly sourceRef: string; readonly sourceDigest: string }> {
  if (!input.evidence.digest?.trim()) {
    throw new AppLifecycleError(
      'memory-boundary-rewind-evidence-incomplete',
      `${input.role} evidence is missing a digest: ${input.evidence.locator}`,
      'publish the exact committed locator and digest through the rewind boundary',
      OWNER,
    );
  }
  if (!sameOrganTaskScope(input.boundaryScope, input.evidence.scope)) {
    throw new AppLifecycleError(
      'memory-boundary-rewind-evidence-scope-mismatch',
      `${input.role} evidence does not belong to the committed task/organ boundary: ${input.evidence.locator}`,
      'read the evidence from the same committed task and organ before publishing the rewind boundary',
      OWNER,
    );
  }
  let source: { readonly sourceRef: string; readonly sourceDigest: string; readonly text: string };
  try {
    source = await input.evidenceSource.read({
      projectKey: input.projectKey,
      scope: memoryScopeForEvidence(input.evidence),
      evidence: input.evidence,
    });
  } catch (error) {
    if (error instanceof AppLifecycleError) throw error;
    throw new AppLifecycleError(
      'memory-boundary-rewind-evidence-unavailable',
      `${input.role} evidence is unavailable: ${input.evidence.locator}: ${error instanceof Error ? error.message : String(error)}`,
      'read the exact committed owner record again before publishing the rewind boundary',
      OWNER,
    );
  }
  const textDigest = `sha256:${createHash('sha256').update(source.text).digest('hex')}`;
  if (
    source.sourceRef !== input.evidence.locator
    || source.sourceDigest !== input.evidence.digest
    || textDigest !== source.sourceDigest
    || !source.text.trim()
  ) {
    throw new AppLifecycleError(
      'memory-boundary-rewind-evidence-mismatch',
      `${input.role} evidence identity or digest does not match the committed source: ${input.evidence.locator}`,
      'read the exact committed owner record and publish its unchanged locator and digest',
      OWNER,
    );
  }
  return { sourceRef: source.sourceRef, sourceDigest: source.sourceDigest };
}

async function resolveCommittedRewindCheckpoint(input: {
  readonly checkpoint: Checkpoint;
  readonly recordDigest: string;
  readonly checkpointEvidence: MemoryRuntimeCheckpointEvidencePort;
  readonly boundaryScope: ScopeRef;
  readonly role: string;
}): Promise<{ readonly checkpoint: Checkpoint; readonly recordDigest: string }> {
  if (!sameOrganTaskScope(input.boundaryScope, input.checkpoint.scope)) {
    throw new AppLifecycleError(
      'memory-boundary-rewind-evidence-scope-mismatch',
      `${input.role} checkpoint does not belong to the committed task/organ boundary: ${input.checkpoint.id.value}`,
      'read the checkpoint from the same committed task and organ before publishing the rewind boundary',
      OWNER,
    );
  }
  const committed = await input.checkpointEvidence.readCommitted({ checkpoint: input.checkpoint });
  if (committed.recordDigest !== input.recordDigest) {
    throw new AppLifecycleError(
      'memory-boundary-rewind-checkpoint-digest-mismatch',
      `${input.role} checkpoint record digest does not match its committed record: ${input.checkpoint.id.value}`,
      'read the exact committed checkpoint record before publishing the rewind boundary',
      OWNER,
    );
  }
  if (
    committed.checkpoint.id.value !== input.checkpoint.id.value
    || !sameScope(committed.checkpoint.scope, input.checkpoint.scope)
  ) {
    throw new AppLifecycleError(
      'memory-boundary-rewind-checkpoint-identity-mismatch',
      `${input.role} checkpoint identity does not match its committed record: ${input.checkpoint.id.value}`,
      'publish the exact committed checkpoint identity through the rewind boundary',
      OWNER,
    );
  }
  return committed;
}

export interface PublishRewindMemoryBoundaryFromJournalInput {
  readonly memory: Pick<MemoryRuntime, 'boundaryPublisher' | 'consume'>;
  readonly checkpointJournalPath: string;
  readonly taskScope: ScopeRef;
  readonly failedCheckpointId: Checkpoint['id'];
  readonly recoveryCheckpointId: Checkpoint['id'];
  readonly failedCheckpointCommitRef?: JournalCommitRef;
  readonly recoveryCheckpointCommitRef?: JournalCommitRef;
  readonly reentryClosureId: string;
  readonly declaredPaths?: readonly EvidenceRef[];
  readonly corrections?: readonly MemoryRuntimeRewindEvidence[];
  readonly errors?: readonly MemoryRuntimeRewindEvidence[];
}

export interface ReconcileCommittedReentryMemoryBoundariesInput {
  readonly memory: Pick<MemoryRuntime, 'boundaryPublisher' | 'consume'>;
  readonly checkpointJournalPath: string;
  readonly taskScope: ScopeRef;
}

export interface ReconcileCommittedReentryMemoryBoundaryGroup {
  readonly messageId: string;
  readonly streamId: string;
  readonly recoveryCheckpointId: string;
  readonly reentryClosureIds: readonly string[];
}

export interface ReconcileCommittedReentryMemoryBoundaryIssue {
  readonly code: string;
  readonly message: string;
  readonly reentryClosureIds: readonly string[];
}

export interface ReconcileCommittedReentryMemoryBoundariesResult {
  readonly groups: readonly ReconcileCommittedReentryMemoryBoundaryGroup[];
  readonly incomplete: readonly ReconcileCommittedReentryMemoryBoundaryIssue[];
  readonly issues: readonly ReconcileCommittedReentryMemoryBoundaryIssue[];
  readonly consumed: Awaited<ReturnType<MemoryRuntime['consume']>>;
}

export async function reconcileCommittedReentryMemoryBoundaries(
  input: ReconcileCommittedReentryMemoryBoundariesInput,
): Promise<ReconcileCommittedReentryMemoryBoundariesResult> {
  const records = await verifiedJournalRecords(input.checkpointJournalPath);
  const groups: ReconcileCommittedReentryMemoryBoundaryGroup[] = [];
  const incomplete: ReconcileCommittedReentryMemoryBoundaryIssue[] = [];
  const issues: ReconcileCommittedReentryMemoryBoundaryIssue[] = [];
  let index = 0;
  while (index < records.length) {
    const firstRecord = records[index]!;
    const firstReentry = sameOrganTaskScope(firstRecord.scope, input.taskScope)
      ? reentryFromJournalRecord(firstRecord)
      : null;
    if (firstReentry === null) {
      index += 1;
      continue;
    }
    const cluster: JournalReentryEntry[] = [];
    let recoveryIndex = -1;
    let cursor = index;
    while (cursor < records.length) {
      const candidate = records[cursor]!;
      if (!sameOrganTaskScope(candidate.scope, input.taskScope)) {
        cursor += 1;
        continue;
      }
      const reentry = reentryFromJournalRecord(candidate);
      if (reentry !== null) {
        cluster.push({ record: candidate, reentry });
        cursor += 1;
        continue;
      }
      if (candidate.kind === 'checkpoint' && candidate.checkpoint !== undefined) {
        recoveryIndex = cursor;
        break;
      }
      cursor += 1;
    }
    const reentryClosureIds = cluster.map((entry) => entry.reentry.closureId);
    if (recoveryIndex < 0) {
      incomplete.push({
        code: 'memory-boundary-reentry-recovery-missing',
        message: `reentry segment has no following committed recovery checkpoint: ${reentryClosureIds.join(',')}`,
        reentryClosureIds,
      });
      break;
    }
    const recoveryRecord = records[recoveryIndex]!;
    const recoveryCheckpoint = recoveryRecord.checkpoint!;
    const last = cluster.at(-1)!;
    // Recovery is the first actual checkpoint after the interval and must sit
    // strictly above the last committed transition floor.
    if (recoveryCheckpoint.executionEpoch <= last.reentry.newExecutionEpoch) {
      incomplete.push({
        code: 'memory-boundary-reentry-recovery-not-reached',
        message: `first following checkpoint does not advance past the reentry epoch: ${recoveryCheckpoint.id.value}`,
        reentryClosureIds,
      });
      index = recoveryIndex + 1;
      continue;
    }
    try {
      const groupRecords = records.filter((record) =>
        record.seq >= cluster[0]!.record.seq
        && record.seq <= recoveryRecord.seq
        && sameOrganTaskScope(record.scope, input.taskScope));
      const steps: CommittedReentryStep[] = [];
      for (const entry of cluster) {
        steps.push(await resolveCommittedReentryStep({
          records,
          taskScope: input.taskScope,
          entry,
        }));
      }
      const displaced = steps[0]!.active;
      const actualPathEvidence = [
        ...steps.flatMap((step) => [
          checkpointReceiptEvidenceRef({
            commitRef: step.activeReceipt,
            checkpoint: step.active.checkpoint,
            role: 'actual-path-active',
          }),
          checkpointReceiptEvidenceRef({
            commitRef: step.targetReceipt,
            checkpoint: step.target.checkpoint,
            role: 'actual-path-target',
          }),
        ]),
        checkpointReceiptEvidenceRef({
          commitRef: journalCommitRefOf(recoveryRecord),
          checkpoint: recoveryCheckpoint,
          role: 'actual-path-recovery',
        }),
      ];
      const actualPathLocators = new Set<string>();
      const actualPaths = actualPathEvidence.filter((evidence) => {
        if (actualPathLocators.has(evidence.locator)) return false;
        actualPathLocators.add(evidence.locator);
        return true;
      });
      const declaredPaths = steps.map((step) => selectedCheckpointClosureEvidence({
        records,
        checkpoint: step.target.checkpoint,
      }));
      // Corrections and reentries are separate facts; the committed closure
      // evidence identifies the real path change per step.
      const corrections = steps.map((step) => ({
        evidence: closureEvidenceRef(step.reentry, step.reentryScope),
        fingerprint: step.reentry.closureId,
      }));
      const errors = committedRewindErrors({
        records: groupRecords,
        taskScope: input.taskScope,
        failed: displaced,
      });
      const receipt = await input.memory.boundaryPublisher.publishRewindGroup({
        checkpoint: recoveryCheckpoint,
        recordDigest: recoveryRecord.recordDigest,
        rewind: {
          reentries: cluster.map((entry) => entry.reentry),
          steps: steps.map((step) => ({
            reentry: step.reentry,
            reentryScope: step.reentryScope,
            failedCheckpoint: step.active.checkpoint,
            failedCheckpointCommitRef: step.activeReceipt,
            rewindCheckpoint: step.target.checkpoint,
            rewindCheckpointCommitRef: step.targetReceipt,
          })),
          recoveryCheckpoint,
          recoveryCheckpointRecordDigest: recoveryRecord.recordDigest,
          recoveryCheckpointCommitRef: journalCommitRefOf(recoveryRecord),
          actualPaths,
          declaredPaths,
          corrections,
          errors,
          successEvidence: [checkpointReceiptEvidenceRef({
            commitRef: journalCommitRefOf(recoveryRecord),
            checkpoint: recoveryCheckpoint,
            role: 'recovery-success',
          })],
        },
      });
      groups.push({
        ...receipt,
        recoveryCheckpointId: recoveryCheckpoint.id.value,
        reentryClosureIds,
      });
    } catch (error) {
      issues.push({
        code: error instanceof AppLifecycleError ? error.code : 'memory-boundary-reentry-reconcile-failed',
        message: error instanceof Error ? error.message : String(error),
        reentryClosureIds,
      });
    }
    index = recoveryIndex + 1;
  }
  return {
    groups,
    incomplete,
    issues,
    consumed: await input.memory.consume(),
  };
}

async function verifiedJournalRecords(filePath: string): Promise<readonly JournalRecord[]> {
  const verification = await new JsonlOrganJournal(filePath).verify();
  if (!verification.valid) {
    throw new AppLifecycleError(
      'checkpoint-journal-corrupt',
      verification.error ?? 'checkpoint journal is invalid',
      'preserve the checkpoint journal and repair its committed history before publishing a memory boundary',
      'app-checkpoint-journal',
    );
  }
  return verification.records;
}

type JournalReentryRecord = Extract<ClosureRecord, { readonly closureKind: 'reentry' }>;

interface JournalReentryEntry {
  readonly record: JournalRecord;
  readonly reentry: JournalReentryRecord;
}

interface CommittedReentryStep {
  readonly reentry: JournalReentryRecord;
  readonly reentryScope: ScopeRef;
  readonly active: { readonly checkpoint: Checkpoint; readonly recordDigest: string };
  readonly activeReceipt: JournalCommitRef;
  readonly target: { readonly checkpoint: Checkpoint; readonly recordDigest: string };
  readonly targetReceipt: JournalCommitRef;
}

function reentryFromJournalRecord(record: JournalRecord): JournalReentryRecord | null {
  const closure = closureFromRecord(record);
  return closure !== null && 'closureKind' in closure && closure.closureKind === 'reentry'
    ? closure
    : null;
}

function journalCommitRefOf(record: JournalRecord): JournalCommitRef {
  if (record.commitId === undefined || !record.recordDigest.trim()) {
    throw new AppLifecycleError(
      'memory-boundary-journal-receipt-missing',
      `journal record ${record.seq} has no committed receipt`,
      'publish only committed journal records in a rewind group',
      OWNER,
    );
  }
  return {
    commitId: record.commitId,
    journalSeq: record.seq,
    recordDigest: record.recordDigest,
  };
}

function sameJournalCommitRef(left: JournalCommitRef, right: JournalCommitRef): boolean {
  return left.commitId === right.commitId
    && left.journalSeq === right.journalSeq
    && left.recordDigest === right.recordDigest;
}

/**
 * One transition is legal only against the canonical control position of its
 * own strict prefix. Interleaved coverage/context/current-state records move
 * that position through `foldExecutionPositionFromRecords`; the physical
 * neighbour never decides the relation.
 */
async function resolveCommittedReentryStep(input: {
  readonly records: readonly JournalRecord[];
  readonly taskScope: ScopeRef;
  readonly entry: JournalReentryEntry;
}): Promise<CommittedReentryStep> {
  // Strict prefix: the position immediately before this transition, so the
  // transition itself is not folded twice.
  const prefix = input.records.filter((record) => record.seq < input.entry.record.seq);
  const base = baseExecutionPositionFromRecords(prefix, input.taskScope);
  if (base === null) {
    throw new AppLifecycleError(
      'memory-boundary-reentry-prefix-base-missing',
      `reentry has no committed bound checkpoint in its task prefix: ${input.entry.reentry.closureId}`,
      'preserve the missing prefix base and repair the committed reentry history before reconciliation',
      OWNER,
    );
  }
  const before = foldExecutionPositionFromRecords(prefix, input.taskScope, base);
  const activeRecord = exactJournalRecord(input.records, before.checkpointCommitRef);
  if (activeRecord.kind !== 'checkpoint' || activeRecord.checkpoint === undefined) {
    throw new AppLifecycleError(
      'memory-boundary-reentry-prefix-base-missing',
      `reentry prefix position has no committed checkpoint payload: ${input.entry.reentry.closureId}`,
      'preserve the exact active checkpoint before reconciling the reentry',
      OWNER,
    );
  }
  const active = {
    checkpoint: activeRecord.checkpoint,
    recordDigest: activeRecord.recordDigest,
  };
  const activeReceipt = journalCommitRefOf(activeRecord);
  const correction = contextCorrectionFromRecord(input.entry.record);
  if (correction !== null) {
    if (
      !sameJournalCommitRef(correction.basis.expectedControlReceipt, before.controlCommitRef)
      || correction.previousExecutionEpoch !== before.executionEpoch
    ) {
      throw new AppLifecycleError(
        'memory-boundary-reentry-step-position-mismatch',
        `context correction ${correction.closureId} does not follow the committed control position of its step`,
        'reconcile the exact committed step position before publishing the reentry group',
        OWNER,
      );
    }
    return {
      reentry: input.entry.reentry,
      reentryScope: input.entry.record.scope,
      active,
      activeReceipt,
      target: active,
      targetReceipt: activeReceipt,
    };
  }
  const transition = conditionalReentryFromRecord(input.entry.record);
  if (transition === null) {
    throw new AppLifecycleError(
      'memory-boundary-reentry-invalid',
      `committed transition is not a readable reentry: ${input.entry.reentry.closureId}`,
      'commit the exact reentry closure before reconciling the task history',
      OWNER,
    );
  }
  if (
    !sameJournalCommitRef(transition.expectedCurrentControlCommitRef, before.controlCommitRef)
    || transition.previousExecutionEpoch !== before.executionEpoch
  ) {
    throw new AppLifecycleError(
      'memory-boundary-reentry-step-position-mismatch',
      `conditional reentry ${transition.closureId} does not follow the committed control position of its step`,
      'reconcile the exact committed step position before publishing the reentry group',
      OWNER,
    );
  }
  const targetRecord = exactJournalRecord(input.records, transition.sourceCheckpointCommitRef);
  if (
    targetRecord.kind !== 'checkpoint'
    || targetRecord.checkpoint === undefined
    || targetRecord.checkpoint.id.value !== transition.checkpointId.value
    || !sameOrganTaskScope(targetRecord.checkpoint.scope, input.taskScope)
  ) {
    throw new AppLifecycleError(
      'memory-boundary-reentry-target-invalid',
      `reentry target receipt does not identify its committed checkpoint: ${transition.closureId}`,
      'preserve the exact committed reentry target receipt',
      OWNER,
    );
  }
  return {
    reentry: input.entry.reentry,
    reentryScope: input.entry.record.scope,
    active,
    activeReceipt,
    target: {
      checkpoint: targetRecord.checkpoint,
      recordDigest: targetRecord.recordDigest,
    },
    targetReceipt: journalCommitRefOf(targetRecord),
  };
}

function committedCheckpointRecord(input: {
  readonly records: readonly JournalRecord[];
  readonly taskScope: ScopeRef;
  readonly checkpointId: Checkpoint['id'];
  readonly executionEpoch?: number;
  readonly role: string;
}): { readonly checkpoint: Checkpoint; readonly recordDigest: string; readonly record: JournalRecord } {
  const candidates = input.records.filter((record) =>
    record.kind === 'checkpoint'
    && record.checkpoint !== undefined
    && record.checkpoint.id.scope === input.checkpointId.scope
    && record.checkpoint.id.value === input.checkpointId.value
    && sameOrganTaskScope(record.checkpoint.scope, input.taskScope)
    && (input.executionEpoch === undefined || record.checkpoint.executionEpoch === input.executionEpoch));
  if (candidates.length === 0) {
    throw new AppLifecycleError(
      'memory-boundary-reentry-target-missing',
      `${input.role} checkpoint is not committed for the task: ${input.checkpointId.value}`,
      'commit the exact reentry target before reconciling the task history',
      OWNER,
    );
  }
  if (candidates.length > 1) {
    throw new AppLifecycleError(
      'memory-boundary-reentry-target-ambiguous',
      `${input.role} checkpoint identity is committed more than once for the task: ${input.checkpointId.value}`,
      'provide one exact committed target receipt before reconciling the task history',
      OWNER,
    );
  }
  const record = candidates[0]!;
  return {
    checkpoint: record.checkpoint!,
    recordDigest: record.recordDigest,
    record,
  };
}

function committedReentryTarget(input: {
  readonly records: readonly JournalRecord[];
  readonly taskScope: ScopeRef;
  readonly reentry: JournalReentryRecord;
}): { readonly checkpoint: Checkpoint; readonly recordDigest: string; readonly record: JournalRecord } {
  const sourceRef = 'sourceCheckpointCommitRef' in input.reentry
    ? input.reentry.sourceCheckpointCommitRef
    : undefined;
  if (sourceRef !== undefined) {
    const record = exactJournalRecord(input.records, sourceRef);
    if (
      record.kind !== 'checkpoint'
      || record.checkpoint === undefined
      || record.checkpoint.id.value !== input.reentry.checkpointId.value
      || !sameOrganTaskScope(record.checkpoint.scope, input.taskScope)
    ) {
      throw new AppLifecycleError(
        'memory-boundary-reentry-target-invalid',
        `reentry target receipt does not identify its committed checkpoint: ${input.reentry.closureId}`,
        'preserve the exact committed reentry target receipt',
        OWNER,
      );
    }
    return {
      checkpoint: record.checkpoint,
      recordDigest: record.recordDigest,
      record,
    };
  }
  return committedCheckpointRecord({
    records: input.records,
    taskScope: input.taskScope,
    checkpointId: input.reentry.checkpointId,
    executionEpoch: input.reentry.checkpointExecutionEpoch,
    role: 'reentry target',
  });
}

function committedCheckpointInTask(input: {
  readonly records: readonly JournalRecord[];
  readonly taskScope: ScopeRef;
  readonly checkpointId: Checkpoint['id'];
  readonly role: string;
  readonly commitRef?: JournalCommitRef;
  readonly executionEpoch?: number;
}): { readonly checkpoint: Checkpoint; readonly recordDigest: string } {
  if (input.commitRef !== undefined) {
    const record = exactJournalRecord(input.records, input.commitRef);
    if (record.kind !== 'checkpoint' || record.checkpoint === undefined) {
      throw new AppLifecycleError(
        'memory-boundary-rewind-invalid',
        `${input.role} exact receipt is not a committed checkpoint: ${input.commitRef.commitId}`,
        'bind the rewind boundary to an exact committed checkpoint receipt',
        OWNER,
      );
    }
    if (record.checkpoint.id.value !== input.checkpointId.value) {
      throw new AppLifecycleError(
        'memory-boundary-rewind-invalid',
        `${input.role} exact receipt checkpoint does not match the requested id: ${input.checkpointId.value}`,
        'bind the rewind boundary to the exact committed checkpoint id and receipt',
        OWNER,
      );
    }
    if (!sameOrganTaskScope(record.checkpoint.scope, input.taskScope)) {
      throw new AppLifecycleError(
        'memory-boundary-rewind-invalid',
        `${input.role} exact receipt checkpoint is outside the task scope: ${input.checkpointId.value}`,
        'bind the rewind boundary to a checkpoint committed for the same organ and task',
        OWNER,
      );
    }
    return { checkpoint: record.checkpoint, recordDigest: record.recordDigest };
  }
  const candidates = input.records.filter((candidate) =>
    candidate.kind === 'checkpoint'
    && candidate.checkpoint !== undefined
    && candidate.checkpoint.id.value === input.checkpointId.value
    && sameOrganTaskScope(candidate.checkpoint.scope, input.taskScope)
    && (input.executionEpoch === undefined || candidate.checkpoint.executionEpoch === input.executionEpoch));
  if (candidates.length === 0) {
    throw new AppLifecycleError(
      'memory-boundary-rewind-invalid',
      `${input.role} checkpoint is not committed for the task: ${input.checkpointId.value}`,
      'commit the exact failed, selected, or recovery checkpoint before publishing the rewind boundary',
      OWNER,
    );
  }
  if (candidates.length > 1) {
    throw new AppLifecycleError(
      'memory-boundary-rewind-ambiguous',
      `${input.role} checkpoint id is committed in multiple cycles for the task: ${input.checkpointId.value}`,
      `provide the exact ${input.role} checkpoint commit receipt so the rewind boundary binds one committed cycle`,
      OWNER,
    );
  }
  const record = candidates[0]!;
  return { checkpoint: record.checkpoint!, recordDigest: record.recordDigest };
}

function addRewindEvidence(
  entries: MemoryRuntimeRewindEvidence[],
  entry: MemoryRuntimeRewindEvidence,
): void {
  if (!entries.some((candidate) => candidate.evidence.locator === entry.evidence.locator)) {
    entries.push(entry);
  }
}

function committedRewindCorrections(input: {
  readonly records: readonly JournalRecord[];
  readonly taskScope: ScopeRef;
  readonly reentry: ClosureRecord;
  readonly reentryScope: ScopeRef;
}): readonly MemoryRuntimeRewindEvidence[] {
  const corrections: MemoryRuntimeRewindEvidence[] = [{
    evidence: closureEvidenceRef(input.reentry, input.reentryScope),
    fingerprint: 'closureId' in input.reentry ? input.reentry.closureId : input.reentry.deadEndRef,
  }];
  for (const record of input.records) {
    const correction = contextCorrectionFromRecord(record) ?? conditionalReentryFromRecord(record);
    if (correction === null || !sameOrganTaskScope(record.scope, input.taskScope)) continue;
    addRewindEvidence(corrections, {
      evidence: closureEvidenceRef(correction, record.scope),
      fingerprint: correction.closureId,
    });
  }
  return corrections;
}

function committedRewindErrors(input: {
  readonly records: readonly JournalRecord[];
  readonly taskScope: ScopeRef;
  readonly failed: { readonly checkpoint: Checkpoint; readonly recordDigest: string };
}): readonly MemoryRuntimeRewindEvidence[] {
  const errors: MemoryRuntimeRewindEvidence[] = [];
  if (input.failed.checkpoint.outcome === 'failed') {
    addRewindEvidence(errors, {
      evidence: checkpointEvidenceRef(input.failed.checkpoint),
      fingerprint: input.failed.checkpoint.id.value,
    });
  }
  for (const record of input.records) {
    const closure = closureFromRecord(record);
    if (closure === null || 'closureKind' in closure || !sameOrganTaskScope(record.scope, input.taskScope)) continue;
    addRewindEvidence(errors, {
      evidence: closureEvidenceRef(closure, record.scope),
      fingerprint: closure.deadEndRef,
    });
  }
  return errors;
}

function selectedCheckpointClosureEvidence(input: {
  readonly records: readonly JournalRecord[];
  readonly checkpoint: Checkpoint;
}): EvidenceRef {
  for (const record of [...input.records].reverse()) {
    const closure = closureFromRecord(record);
    if (closure === null || !('closureKind' in closure) || closure.closureKind !== 'checkpoint') continue;
    if (closure.checkpointId.value !== input.checkpoint.id.value) continue;
    if (!sameScope(record.scope, input.checkpoint.scope)) continue;
    return closureEvidenceRef(closure, record.scope);
  }
  throw new AppLifecycleError(
    'memory-boundary-rewind-declared-path-missing',
    `selected checkpoint has no committed closure for declared path evidence: ${input.checkpoint.id.value}`,
    'commit the selected checkpoint closure before publishing the rewind boundary',
    OWNER,
  );
}

/**
 * Publishes one journal-verified rewind boundary through the existing Memory
 * boundary publisher and consumes it through the existing Memory event
 * consumer. Missing committed facts fail closed; the function never invents an
 * error entry, path, or candidate.
 */
export async function publishRewindMemoryBoundaryFromJournal(
  input: PublishRewindMemoryBoundaryFromJournalInput,
): Promise<Awaited<ReturnType<MemoryRuntime['consume']>>> {
  const records = await verifiedJournalRecords(input.checkpointJournalPath);
  const failed = committedCheckpointInTask({
    records,
    taskScope: input.taskScope,
    checkpointId: input.failedCheckpointId,
    role: 'failed',
    ...(input.failedCheckpointCommitRef === undefined ? {} : { commitRef: input.failedCheckpointCommitRef }),
  });
  const recovery = committedCheckpointInTask({
    records,
    taskScope: input.taskScope,
    checkpointId: input.recoveryCheckpointId,
    role: 'recovery',
    ...(input.recoveryCheckpointCommitRef === undefined ? {} : { commitRef: input.recoveryCheckpointCommitRef }),
  });
  const reentry = await createJsonlCheckpointClosurePort({ filePath: input.checkpointJournalPath })
    .read(input.reentryClosureId);
  if (reentry === null || !('closureKind' in reentry) || reentry.closureKind !== 'reentry') {
    throw new AppLifecycleError(
      'memory-boundary-rewind-invalid',
      `committed reentry closure is unavailable: ${input.reentryClosureId}`,
      'commit the exact reentry closure before publishing the rewind boundary',
      OWNER,
    );
  }
  const selectedSourceCommitRef = 'sourceCheckpointCommitRef' in reentry
    ? reentry.sourceCheckpointCommitRef
    : undefined;
  const selected = committedCheckpointInTask({
    records,
    taskScope: input.taskScope,
    checkpointId: reentry.checkpointId,
    role: 'selected destination',
    ...(selectedSourceCommitRef === undefined
      ? { executionEpoch: reentry.checkpointExecutionEpoch }
      : { commitRef: selectedSourceCommitRef }),
  });
  if (recovery.checkpoint.executionEpoch <= reentry.previousExecutionEpoch) {
    throw new AppLifecycleError(
      'memory-boundary-rewind-invalid',
      `recovery checkpoint does not advance past the reentry previous epoch: ${recovery.checkpoint.id.value}`,
      'commit the recovery checkpoint on the reentry successor epoch',
      OWNER,
    );
  }
  const reentryScope = selected.checkpoint.scope;
  const actualPaths = [
    checkpointEvidenceRef(selected.checkpoint),
    checkpointEvidenceRef(recovery.checkpoint),
  ];
  const declaredPaths = input.declaredPaths ?? [selectedCheckpointClosureEvidence({
    records,
    checkpoint: selected.checkpoint,
  })];
  const corrections = input.corrections ?? committedRewindCorrections({
    records,
    taskScope: input.taskScope,
    reentry,
    reentryScope,
  });
  const errors = input.errors ?? committedRewindErrors({
    records,
    taskScope: input.taskScope,
    failed,
  });
  await input.memory.boundaryPublisher.publish({
    checkpoint: recovery.checkpoint,
    recordDigest: recovery.recordDigest,
    trigger: 'rewind',
    relatedCheckpoints: [failed.checkpoint],
    rewind: {
      failedCheckpoint: failed.checkpoint,
      failedCheckpointRecordDigest: failed.recordDigest,
      selectedCheckpoint: selected.checkpoint,
      selectedCheckpointRecordDigest: selected.recordDigest,
      recoveryCheckpoint: recovery.checkpoint,
      recoveryCheckpointRecordDigest: recovery.recordDigest,
      reentry,
      actualPaths,
      declaredPaths,
      corrections,
      errors,
      successEvidence: [checkpointEvidenceRef(recovery.checkpoint)],
    },
  });
  return await input.memory.consume();
}

function mergeEvidenceRefs(...groups: readonly (readonly EvidenceRef[])[]): EvidenceRef[] {
  const byLocator = new Map<string, EvidenceRef>();
  for (const group of groups) {
    for (const evidence of group) {
      const existing = byLocator.get(evidence.locator);
      if (existing !== undefined && (existing.digest !== evidence.digest || !sameScope(existing.scope, evidence.scope))) {
        throw new AppLifecycleError(
          'memory-boundary-rewind-evidence-conflict',
          `rewind evidence locator has conflicting committed identity: ${evidence.locator}`,
          'preserve one exact committed locator, digest and scope in the rewind boundary',
          OWNER,
        );
      }
      if (existing === undefined) byLocator.set(evidence.locator, evidence);
    }
  }
  return [...byLocator.values()];
}

function uniqueRefs(...groups: readonly (readonly string[])[]): string[] {
  const seen = new Set<string>();
  const result: string[] = [];
  for (const group of groups) {
    for (const ref of group) {
      if (seen.has(ref)) continue;
      seen.add(ref);
      result.push(ref);
    }
  }
  return result;
}

function rewindAnalysisInputs(input: {
  readonly failedCheckpoint: Checkpoint;
  readonly rewindCheckpoint: Checkpoint;
  readonly recoveryCheckpoint: Checkpoint;
  readonly reentry: ClosureRecord;
  readonly corrections: readonly { readonly sourceRef: string; readonly sourceDigest: string; readonly fingerprint: string }[];
  readonly errors: readonly { readonly sourceRef: string; readonly sourceDigest: string; readonly fingerprint: string }[];
  readonly actualPathRefs: readonly string[];
  readonly declaredPathRefs: readonly string[];
  readonly successEvidenceRefs: readonly string[];
}): MemoryRewindChain {
  if (!('closureKind' in input.reentry) || input.reentry.closureKind !== 'reentry') {
    throw new AppLifecycleError(
      'memory-boundary-reentry-invalid',
      'rewind boundary requires a committed reentry closure',
      'commit the reentry fact before publishing the rewind boundary',
      OWNER,
    );
  }
  const reentryId = input.reentry.closureId;
  const reentryFactRef = checkpointClosureEvidenceLocator(reentryId);
  return {
    failedBranchRef: checkpointEvidenceLocator(input.failedCheckpoint),
    rewindCheckpointRef: checkpointEvidenceLocator(input.rewindCheckpoint),
    recoveryCheckpointRef: checkpointEvidenceLocator(input.recoveryCheckpoint),
    reentryFactRef,
    successfulBranchRefs: input.successEvidenceRefs.length === 0 ? [] : [reentryFactRef],
    successEvidenceRefs: [...input.successEvidenceRefs],
    absoluteJournalRefs: uniqueRefs(
      [
        checkpointEvidenceLocator(input.failedCheckpoint),
        checkpointEvidenceLocator(input.rewindCheckpoint),
        checkpointEvidenceLocator(input.recoveryCheckpoint),
        reentryFactRef,
      ],
      input.actualPathRefs,
      input.declaredPathRefs,
      input.successEvidenceRefs,
      input.corrections.map((entry) => entry.sourceRef),
      input.errors.map((entry) => entry.sourceRef),
    ),
  };
}

function containsScope(container: ScopeRef, candidate: ScopeRef): boolean {
  return container.organId.value === candidate.organId.value
    && (container.taskId === undefined || container.taskId.value === candidate.taskId?.value)
    && (container.cycleId === undefined || container.cycleId.value === candidate.cycleId?.value)
    && (container.operationId === undefined || container.operationId.value === candidate.operationId?.value);
}

function validateMemoryBoundary(input: {
  readonly event: ReturnType<typeof createMemoryAnalysisRequestedEvent>;
  readonly recordDigest: string;
  readonly committed: { readonly checkpoint: Checkpoint; readonly recordDigest: string };
  readonly evidence?: EvidenceRef;
}): void {
  const committedEvidence = input.evidence ?? {
    evidenceId: id('evidence', `checkpoint-${input.committed.checkpoint.id.value}`),
    kind: 'operation' as const,
    source: OWNER,
    locator: checkpointEvidenceLocator(input.committed.checkpoint),
    digest: checkpointEvidenceDigest(input.committed.checkpoint),
    scope: input.committed.checkpoint.scope,
  };
  const expectedEvidence: EvidenceRef = {
    evidenceId: input.event.evidenceRefs[0]!.evidenceId,
    kind: 'operation',
    source: input.event.evidenceRefs[0]!.source,
    locator: committedEvidence.locator,
    digest: committedEvidence.digest!,
    scope: committedEvidence.scope,
  };
  if (!sameScope(input.event.scope, input.committed.checkpoint.scope)
    && !containsScope(input.event.scope, input.committed.checkpoint.scope)) {
    throw new AppLifecycleError(
      'memory-boundary-scope-mismatch',
      'memory analysis event scope does not match the committed checkpoint',
      'publish the boundary from the authoritative checkpoint owner',
      OWNER,
    );
  }
  if (input.event.evidenceRefs.length !== 1 || !sameEvidence(input.event.evidenceRefs[0]!, expectedEvidence)) {
    throw new AppLifecycleError(
      'memory-boundary-evidence-mismatch',
      'memory analysis event evidence does not match the committed checkpoint',
      'rebuild the event from the committed checkpoint evidence',
      OWNER,
    );
  }
  if (input.recordDigest !== input.committed.recordDigest) {
    throw new AppLifecycleError(
      'memory-boundary-digest-mismatch',
      'memory analysis record digest does not match the committed checkpoint record',
      'publish the boundary with the authoritative checkpoint record digest',
      OWNER,
    );
  }
}

function consumerBinding(binding: MemoryAnalysisWakeBinding): EventConsumerBinding {
  const scope = bindingScope(binding);
  const scopeRef = binding.interactionScopeId === undefined
    ? `memory:${binding.projectKey}:${scope.organId.value}:${binding.taskId!.value}`
    : `memory:${binding.projectKey}:interaction:${binding.interactionScopeId}`;
  const streamId = binding.interactionScopeId === undefined
    ? `memory-boundaries:${binding.taskId!.value}`
    : `memory-boundaries:interaction:${binding.interactionScopeId}`;
  return {
    consumerKey: binding.bindingRef,
    consumerOwner: 'memory-agent',
    scopeRef,
    contractVersion: 'memory-analysis-v1',
    scope,
    streamIds: [streamId],
    allowedClasses: ['data'],
    retryLimit: 3,
    ...(binding.interactionScopeId === undefined ? { currentEpoch: binding.executionEpoch } : {}),
  };
}

function taskConsumerBinding(binding: MemoryTaskAnalysisWakeBinding): EventConsumerBinding {
  return {
    consumerKey: binding.bindingRef,
    consumerOwner: 'memory-agent',
    scopeRef: `memory:${binding.projectKey}:${binding.scope.organId.value}:${binding.taskId.value}`,
    contractVersion: 'memory-analysis-v1',
    scope: {
      organId: binding.scope.organId,
      taskId: binding.taskId,
    },
    streamIds: [`memory-boundaries:task:${binding.taskId.value}`],
    allowedClasses: ['data'],
    retryLimit: 3,
    currentEpoch: binding.executionEpoch,
  };
}

function publisherBinding(binding: MemoryAnalysisWakeBinding): TrustedEventPublisher {
  if (binding.scope.namespace !== 'project') {
    throw new AppLifecycleError(
      'memory-boundary-scope-invalid',
      'memory boundary events require a project-scoped publisher binding',
      'configure the memory binding with a project scope',
      OWNER,
    );
  }
  return {
    publisherId: PUBLISHER_ID,
    kind: 'harness',
    ownerId: OWNER,
    // Task-bound boundary events carry the exact execution that produced the
    // checkpoint, so the publisher authority is organ-scoped while consumer
    // delivery remains task-scoped.
    scope: { organId: binding.scope.organId },
    allowedClasses: ['data'],
    capabilities: [
      'memory.analysis.requested',
      'memory.candidate.created',
      'memory.candidate.review-required',
      'memory.feedback',
      'memory.attention',
      'memory.project-source.updated',
    ],
  };
}

async function projectMemoryAnalysisStatus(
  journal: JsonlEventJournal,
  consumer: EventConsumerBinding,
  mode: MemoryAnalysisStatus['mode'],
): Promise<MemoryAnalysisStatus> {
  const streamId = consumer.streamIds[0];
  if (streamId === undefined) {
    return { mode, state: 'idle', consumerKey: consumer.consumerKey };
  }
  const cursor = await journal.readCursor({ streamId, consumerKey: consumer.consumerKey });
  const pending = await journal.readEvents({
    streamId,
    afterSequence: cursor?.lastHandledSequence ?? 0,
    limit: 1,
  });
  const event = pending[0] ?? (cursor === null
    ? undefined
    : (await journal.readEvents({
        streamId,
        afterSequence: Math.max(0, cursor.lastHandledSequence - 1),
        limit: 1,
      }))[0]);
  if (event === undefined) {
    return { mode, state: 'idle', consumerKey: consumer.consumerKey };
  }

  const operationRef = `memory-analysis:${consumer.consumerKey}:${event.messageId}`;
  const scope = { consumerKey: consumer.consumerKey, committedAt: event.committedAt };
  const [retry, externalOperation, receipt] = await Promise.all([
    journal.readRetryObligation({
      streamId,
      consumerKey: consumer.consumerKey,
      messageId: event.messageId,
    }),
    journal.readExternalOperation({
      operationRef,
      consumerKey: consumer.consumerKey,
      messageId: event.messageId,
    }),
    journal.readReceipt({
      consumerKey: consumer.consumerKey,
      messageId: event.messageId,
    }),
  ]);
  if (receipt !== null) {
    return receipt.disposition === 'applied'
      ? { mode, state: 'succeeded', operationRef, ...scope }
      : {
          mode,
          state: 'failed',
          operationRef,
          ...scope,
          ...(receipt.failureRef === undefined ? {} : { failureRef: receipt.failureRef }),
        };
  }
  if (externalOperation?.state === 'unknown') {
    return { mode, state: 'unknown', operationRef, failureRef: 'unknown-side-effect', ...scope };
  }
  if (externalOperation?.state === 'failed') {
    return {
      mode,
      state: 'failed',
      operationRef,
      ...scope,
      ...(externalOperation.failureRef === undefined ? {} : { failureRef: externalOperation.failureRef }),
    };
  }
  if (externalOperation?.state === 'settled' || externalOperation?.state === 'reconciled') {
    return { mode, state: 'succeeded', operationRef, ...scope };
  }
  if (retry?.state === 'pending') {
    return { mode, state: 'waiting', operationRef, failureRef: retry.failureRef, ...scope };
  }
  if (retry !== null) {
    return { mode, state: 'failed', operationRef, failureRef: retry.failureRef, ...scope };
  }
  return { mode, state: 'running', operationRef, ...scope };
}

function latestMemoryAnalysisStatus(
  mode: MemoryAnalysisStatus['mode'],
  statuses: readonly MemoryAnalysisStatus[],
): MemoryAnalysisStatus {
  const ranked = statuses
    .map((status, index) => ({ status, index }))
    .filter(({ status }) => status.committedAt !== undefined)
    .sort((left, right) => {
      const byTime = (right.status.committedAt ?? '').localeCompare(left.status.committedAt ?? '');
      return byTime !== 0 ? byTime : right.index - left.index;
    });
  const latest = ranked[0]?.status ?? statuses[0];
  if (latest === undefined) return { mode, state: 'idle' };
  return {
    mode,
    state: latest.state,
    ...(latest.operationRef === undefined ? {} : { operationRef: latest.operationRef }),
    ...(latest.failureRef === undefined ? {} : { failureRef: latest.failureRef }),
  };
}

export async function composeMemoryRuntime(input: MemoryRuntimeInput): Promise<MemoryRuntime> {
  const analysisMode: MemoryAnalysisStatus['mode'] = input.driver !== undefined || input.driverFor !== undefined
    ? 'model'
    : 'deterministic';
  const templateRoot = (globalThis as {
    readonly process?: { readonly env?: { readonly HUMANAGENT_TEMPLATE_ROOT?: string } };
  }).process?.env?.HUMANAGENT_TEMPLATE_ROOT;
  if (!templateRoot) {
    throw new AppLifecycleError(
      'memory-audit-prompt-unavailable',
      'builtin template root is not configured',
      'configure the locked builtin template root before composing memory',
      OWNER,
    );
  }
  await prepareBuiltinAuditPrompt({
    templateRoot,
    promptRef: input.auditPromptRef,
    destinationRoot: input.auditPromptRoot,
  });
  const checkpointFile = join(input.paths.journalRoot, 'checkpoints.jsonl');
  const checkpointEvidence: MemoryRuntimeCheckpointEvidencePort = input.checkpointEvidence
    ?? createJournalCheckpointEvidencePort({ filePath: checkpointFile });
  const journal = createJsonlEventJournal({
    filePath: join(input.paths.journalRoot, 'events.jsonl'),
  });
  const publisher = publisherBinding(input.binding);
  const consumer = consumerBinding(input.binding);
  const taskConsumers = new Map<string, {
    readonly binding: MemoryTaskAnalysisWakeBinding;
    readonly consumer: EventConsumerBinding;
    readonly handler: ReturnType<typeof createMemoryTaskAnalysisEventHandler>;
  }>();
  const registry = {
    resolvePublisher: async (publisherId: string) => publisherId === publisher.publisherId ? publisher : null,
    resolveConsumer: async (consumerKey: string) => consumerKey === consumer.consumerKey
      ? consumer
      : taskConsumers.get(consumerKey)?.consumer ?? null,
  };
  const ports: EventBusPorts = {
    journal,
    publishers: registry,
    consumers: registry,
    externalOperations: journal,
    barrierIntents: journal,
  };
  const explicitSubmissionEvidenceSource: MemoryEvidenceSourcePort = input.evidenceSource ?? {
    read: async ({ evidence, allowLegacyCheckpointDigest }) => {
      if (evidence.locator.startsWith('humanagent://task/')) {
        return readTaskEvidenceText({ taskEvidence: input.taskEvidence, evidence });
      }
      if (
        evidence.locator.startsWith('humanagent://checkpoint/')
        || evidence.locator.startsWith(CHECKPOINT_RECEIPT_EVIDENCE_PREFIX)
        || evidence.locator.startsWith('humanagent://checkpoint-closure/')
      ) {
        return checkpointEvidence.readEvidence({
          evidence,
          ...(allowLegacyCheckpointDigest === true ? { allowLegacyCheckpointDigest: true } : {}),
        });
      }
      if (input.taskEvidence?.readEvidence !== undefined) {
        return input.taskEvidence.readEvidence({ evidence });
      }
      return checkpointEvidence.readEvidence({
        evidence,
        ...(allowLegacyCheckpointDigest === true ? { allowLegacyCheckpointDigest: true } : {}),
      });
    },
  };
  let recoverPendingSubmissions: (() => Promise<void>) | undefined;
  const projectSourceUpdatePublisher = {
    publish: async (update: {
      readonly receipt: import('../../runtime/src/memory/index.js').MemorySourceUpdateReceipt;
      readonly scope: ScopeRef;
      readonly executionEpoch: number;
      readonly occurredAt: string;
    }) => {
      const identity = JSON.stringify({
        projectKey: input.paths.projectKey,
        target: update.receipt.target,
        previousDigest: update.receipt.previousDigest,
        nextDigest: update.receipt.nextDigest,
        patchRef: update.receipt.patchRef,
        patchDigest: update.receipt.patchDigest,
      });
      const messageId = `memory-project-source-update-${createHash('sha256').update(identity).digest('hex')}`;
      const event = createMemoryProjectSourceUpdatedEvent({
        messageId,
        streamId: `memory-project-source-updates:${input.paths.projectKey}`,
        scope: update.scope,
        occurredAt: update.occurredAt,
        executionEpoch: update.executionEpoch,
        target: update.receipt.target,
        sourceRef: update.receipt.sourceRef,
        previousRevision: update.receipt.previousRevision,
        previousDigest: update.receipt.previousDigest,
        nextRevision: update.receipt.nextRevision,
        nextDigest: update.receipt.nextDigest,
        patchRef: update.receipt.patchRef,
        patchDigest: update.receipt.patchDigest,
        sourceEvidenceRefs: update.receipt.evidenceRefs,
      });
      await publishEvent(ports, { publisherId: PUBLISHER_ID, event });
    },
  };
  const composition = await composeMemory({
    ...input,
    paths: input.paths,
    projectKey: input.paths.projectKey,
    feedbackPublisher: {
      publish: async (event) => {
        await publishEvent(ports, { publisherId: PUBLISHER_ID, event });
      },
    },
    // Analysis admission reads every committed boundary ref through this
    // source, so a task-scoped boundary must resolve its task evidence here
    // too; the task reader is the only owner of `humanagent://task/` locators.
    evidenceSource: explicitSubmissionEvidenceSource,
    externalOperations: journal,
    state: journal,
    projectSourceUpdatePublisher,
    explicitSubmissionPublisher: async ({ submission }) => {
      if (!recoverPendingSubmissions) {
        throw new AppLifecycleError(
          'memory-explicit-submission-recovery-unavailable',
          'explicit submission recovery owner is not initialized',
          'compose the runtime memory recovery owner before submitting memory',
          OWNER,
        );
      }
      const pending = await readPendingExplicitSubmissionByIdentity({
        locksRoot: input.paths.locksRoot,
        bindingRef: input.binding.bindingRef,
        submissionId: submission.submissionId,
      });
      assertPendingExplicitSubmissionBinding({
        pending,
        binding: input.binding,
        consumer,
      });
      try {
        await publishPendingExplicitSubmission({
          pending,
          evidenceSource: explicitSubmissionEvidenceSource,
          ports,
        });
      } catch (error) {
        throw new AppLifecycleError(
          error instanceof AppLifecycleError ? error.code : 'memory-explicit-submission-publication-failed',
          `explicit memory submission was accepted with a durable recovery record, but analysis was not requested: ${error instanceof Error ? error.message : String(error)}`,
          'restart the runtime to reconcile the explicit memory submission',
          OWNER,
        );
      }
      await clearPendingExplicitSubmission({
        locksRoot: input.paths.locksRoot,
        bindingRef: input.binding.bindingRef,
        submissionId: submission.submissionId,
      });
    },
    explicitSubmissionPreparer: async (submission) => {
      const existingPending = await readPendingExplicitSubmissionByIdentity({
        locksRoot: input.paths.locksRoot,
        bindingRef: input.binding.bindingRef,
        submissionId: submission.submissionId,
      }).catch(() => undefined);
      if (existingPending !== undefined) {
        assertPendingExplicitSubmissionBinding({
          pending: existingPending,
          binding: input.binding,
          consumer,
        });
        await validateExplicitSubmissionEvidence({
          submission,
          scope: existingPending.scope,
          evidenceSource: explicitSubmissionEvidenceSource,
          allowLegacyCheckpointDigest: true,
        });
        if (canonicalJsonStringify(existingPending.submission) !== canonicalJsonStringify(submission)) {
          throw new AppLifecycleError(
            'memory-explicit-submission-conflict',
            `pending explicit memory submission already exists for submissionId ${submission.submissionId} with different content`,
            'preserve the existing pending submission until recovery completes or submit with a new submissionId',
            OWNER,
          );
        }
        return;
      }
      const pending = createPendingExplicitSubmission({
        binding: input.binding,
        submission,
        consumer,
      });
      await validateExplicitSubmissionEvidence({
        submission,
        scope: pending.scope,
        evidenceSource: explicitSubmissionEvidenceSource,
      });
      await persistPendingExplicitSubmission({
        locksRoot: input.paths.locksRoot,
        pending,
      });
    },
    explicitSubmissionAborter: async (submission) => {
      const existingPending = await readPendingExplicitSubmissionByIdentity({
        locksRoot: input.paths.locksRoot,
        bindingRef: input.binding.bindingRef,
        submissionId: submission.submissionId,
      }).catch(() => undefined);
      if (
        existingPending !== undefined
        && canonicalJsonStringify(existingPending.submission) !== canonicalJsonStringify(submission)
      ) {
        return;
      }
      await clearPendingExplicitSubmission({
        locksRoot: input.paths.locksRoot,
        bindingRef: input.binding.bindingRef,
        submissionId: submission.submissionId,
      });
    },
  });
  recoverPendingSubmissions = async () => {
    await recoverPendingExplicitSubmissions({
      locksRoot: input.paths.locksRoot,
      binding: input.binding,
      consumer,
      submit: (pending) => composition.submissions.submitCandidate(pending.submission),
    });
  };
  await recoverPendingSubmissions();
  const produceBoundaryPatch = createMemoryBoundaryPatchProducer({
    autoUpdate: input.autoUpdate,
    artifactsRoot: input.paths.artifactsRoot,
    projectKey: input.paths.projectKey,
    sources: composition.sources,
  });
  const prepareBoundaryEvent = async (event: ReturnType<typeof createMemoryAnalysisRequestedEvent>) => {
    const payload = event.payload as unknown as {
      readonly trigger: MemoryAnalysisTrigger;
      readonly requestedKind?: 'episodic' | 'semantic' | 'procedural';
      readonly candidateCategory: import('../../contracts/src/index.js').MemoryCandidateCategory;
      readonly sessionRef?: string;
      readonly analysisInputs?: MemoryAnalysisInputs;
    };
    const patch = await produceBoundaryPatch({
      messageId: event.messageId,
      summary: event.summary,
      candidateCategory: payload.candidateCategory,
      evidenceRefs: event.evidenceRefs.map((evidence) => evidence.locator),
    });
    if (!patch) return event;
    return createMemoryAnalysisRequestedEvent({
      messageId: event.messageId,
      streamId: event.streamId,
      scope: event.scope,
      occurredAt: event.occurredAt,
      summary: event.summary,
      evidenceRefs: event.evidenceRefs,
      executionEpoch: event.executionEpoch!,
      trigger: payload.trigger,
      requestedKind: payload.requestedKind,
      candidateCategory: payload.candidateCategory,
      ...(payload.sessionRef === undefined ? {} : { sessionRef: payload.sessionRef }),
      ...(payload.analysisInputs === undefined ? {} : { analysisInputs: payload.analysisInputs }),
      projectPatch: patch,
    });
  };
  const registerTaskConsumer = (checkpoint: Checkpoint) => {
    if (checkpoint.scope.taskId === undefined) {
      throw new AppLifecycleError(
        'memory-boundary-task-missing',
        `checkpoint ${checkpoint.id.value} cannot be published as task-bound memory`,
        'commit the checkpoint with its task scope before requesting task memory analysis',
        OWNER,
      );
    }
    const bindingRef = `memory-binding:${checkpoint.scope.taskId.value}`;
    const registered = taskConsumers.get(bindingRef);
    const taskBinding = registered !== undefined
      && registered.binding.executionEpoch === checkpoint.executionEpoch
      ? registered.binding
      : composition.taskBindingFor({
          taskId: checkpoint.scope.taskId,
          assignmentId: `memory-analysis:${checkpoint.scope.taskId.value}:${checkpoint.executionEpoch}`,
          executionEpoch: checkpoint.executionEpoch,
        });
    const taskConsumer = taskConsumerBinding(taskBinding);
    const taskHandler = composition.taskEventHandlerFor({ binding: taskBinding });
    taskConsumers.set(taskConsumer.consumerKey, {
      binding: taskBinding,
      consumer: taskConsumer,
      handler: taskHandler,
    });
    return { taskBinding, taskConsumer, taskHandler };
  };
  const stableOccurredAt = async (streamId: string, messageId: string): Promise<string> => {
    const existing = await journal.readEvent({ streamId, messageId });
    return existing?.occurredAt ?? new Date().toISOString();
  };
  return {
    composition,
    journal,
    ports,
    publisher: {
      prepareProjectPatch: async ({ event }) => prepareBoundaryEvent(event),
      publish: async ({ event, checkpoint, recordDigest }) => {
        const committed = await checkpointEvidence.readCommitted({ checkpoint });
        validateMemoryBoundary({ event, recordDigest, committed });
        await publishEvent(ports, { publisherId: PUBLISHER_ID, event });
      },
    },
    boundaryPublisher: {
      publish: async ({ checkpoint, recordDigest, trigger, relatedCheckpoints = [], rewind }) => {
        const committed = await checkpointEvidence.readCommitted({ checkpoint });
        const related = await Promise.all(relatedCheckpoints.map((candidate) =>
          checkpointEvidence.readCommitted({ checkpoint: candidate })));
        const primaryEvidence = checkpointEvidenceRef(committed.checkpoint);
        if (trigger === 'rewind' && rewind === undefined) {
          throw new AppLifecycleError(
            'memory-boundary-rewind-incomplete',
            'rewind boundary is missing the committed failed/recovery/reentry chain',
            'publish the rewind boundary from the checkpoint and reentry owners',
            OWNER,
          );
        }
        let eventEvidenceRefs: EvidenceRef[] = [
          primaryEvidence,
          ...related.map((candidate) => checkpointEvidenceRef(candidate.checkpoint)),
        ];
        let analysisInputs: MemoryAnalysisInputs | undefined;
        if (rewind !== undefined) {
          if (rewind.selectedCheckpoint === undefined || rewind.selectedCheckpointRecordDigest === undefined) {
            throw new AppLifecycleError(
              'memory-boundary-rewind-incomplete',
              'rewind boundary is missing the selected destination checkpoint and its committed record digest',
              'publish the selected destination read from the committed checkpoint owner',
              OWNER,
            );
          }
          if (rewind.actualPaths === undefined || rewind.actualPaths.length === 0) {
            throw new AppLifecycleError(
              'memory-boundary-rewind-incomplete',
              'rewind boundary is missing the actual old/new path evidence',
              'publish committed actual path refs from the checkpoint owner',
              OWNER,
            );
          }
          if (rewind.declaredPaths === undefined || rewind.declaredPaths.length === 0) {
            throw new AppLifecycleError(
              'memory-boundary-rewind-incomplete',
              'rewind boundary is missing the declared Task and accepted-plan evidence',
              'publish committed declared path refs from the Task and plan owner',
              OWNER,
            );
          }
          if (rewind.corrections === undefined || rewind.corrections.length === 0) {
            throw new AppLifecycleError(
              'memory-boundary-rewind-incomplete',
              'rewind boundary is missing correction evidence',
              'publish committed correction refs from the path owner',
              OWNER,
            );
          }
          if (rewind.errors === undefined) {
            throw new AppLifecycleError(
              'memory-boundary-rewind-incomplete',
              'rewind boundary is missing error evidence',
              'publish committed error refs from the path owner',
              OWNER,
            );
          }
          const boundaryScope = committed.checkpoint.scope;
          const failed = await resolveCommittedRewindCheckpoint({
            checkpoint: rewind.failedCheckpoint,
            recordDigest: rewind.failedCheckpointRecordDigest,
            checkpointEvidence,
            boundaryScope,
            role: 'failed',
          });
          const selected = await resolveCommittedRewindCheckpoint({
            checkpoint: rewind.selectedCheckpoint,
            recordDigest: rewind.selectedCheckpointRecordDigest,
            checkpointEvidence,
            boundaryScope,
            role: 'selected destination',
          });
          const recovery = await resolveCommittedRewindCheckpoint({
            checkpoint: rewind.recoveryCheckpoint,
            recordDigest: rewind.recoveryCheckpointRecordDigest,
            checkpointEvidence,
            boundaryScope,
            role: 'recovery',
          });
          if (selected.checkpoint.id.value === failed.checkpoint.id.value) {
            throw new AppLifecycleError(
              'memory-boundary-rewind-destination-invalid',
              'rewind selected destination must differ from the failed checkpoint',
              'select the real recovery destination before publishing the rewind boundary',
              OWNER,
            );
          }
          if (selected.checkpoint.id.value === recovery.checkpoint.id.value) {
            throw new AppLifecycleError(
              'memory-boundary-rewind-destination-invalid',
              'rewind selected destination must differ from the recovery checkpoint',
              'select the real recovery destination before publishing the rewind boundary',
              OWNER,
            );
          }
          if (!('closureKind' in rewind.reentry) || rewind.reentry.closureKind !== 'reentry') {
            throw new AppLifecycleError(
              'memory-boundary-reentry-invalid',
              'rewind boundary requires a committed reentry closure',
              'commit the reentry fact before publishing the rewind boundary',
              OWNER,
            );
          }
          if (rewind.reentry.checkpointId.value !== selected.checkpoint.id.value) {
            throw new AppLifecycleError(
              'memory-boundary-reentry-destination-mismatch',
              'reentry closure does not reference the selected rewind destination',
              'publish the reentry closure and selected destination from the same committed checkpoint owner',
              OWNER,
            );
          }
          const failedEvidence = checkpointEvidenceRef(failed.checkpoint);
          const selectedEvidence = checkpointEvidenceRef(selected.checkpoint);
          const recoveryEvidence = checkpointEvidenceRef(recovery.checkpoint);
          const reentryEvidence = closureEvidenceRef(rewind.reentry, selected.checkpoint.scope);
          for (const [role, evidence] of [
            ['primary', primaryEvidence],
            ['failed', failedEvidence],
            ['selected destination', selectedEvidence],
            ['recovery', recoveryEvidence],
            ['reentry', reentryEvidence],
          ] as const) {
            await resolvePublisherEvidence({
              evidence,
              evidenceSource: explicitSubmissionEvidenceSource,
              projectKey: input.paths.projectKey,
              boundaryScope,
              role,
            });
          }
          const actual = await Promise.all(rewind.actualPaths.map((evidence) => resolvePublisherEvidence({
            evidence,
            evidenceSource: explicitSubmissionEvidenceSource,
            projectKey: input.paths.projectKey,
            boundaryScope,
            role: 'actual path',
          })));
          const declared = await Promise.all(rewind.declaredPaths.map((evidence) => resolvePublisherEvidence({
            evidence,
            evidenceSource: explicitSubmissionEvidenceSource,
            projectKey: input.paths.projectKey,
            boundaryScope,
            role: 'declared path',
          })));
          const success = await Promise.all((rewind.successEvidence ?? []).map((evidence) => resolvePublisherEvidence({
            evidence,
            evidenceSource: explicitSubmissionEvidenceSource,
            projectKey: input.paths.projectKey,
            boundaryScope,
            role: 'success',
          })));
          const resolveCorrection = async (
            entry: MemoryRuntimeRewindEvidence,
            role: 'correction' | 'error',
          ): Promise<{
            readonly evidence: EvidenceRef;
            readonly sourceRef: string;
            readonly sourceDigest: string;
            readonly fingerprint: string;
          }> => {
            if (!entry.fingerprint.trim()) {
              throw new AppLifecycleError(
                'memory-boundary-rewind-evidence-incomplete',
                `${role} fingerprint is required: ${entry.evidence.locator}`,
                'publish an explicit correction/error fingerprint with its committed evidence',
                OWNER,
              );
            }
            const resolved = await resolvePublisherEvidence({
              evidence: entry.evidence,
              evidenceSource: explicitSubmissionEvidenceSource,
              projectKey: input.paths.projectKey,
              boundaryScope,
              role,
            });
            return {
              evidence: entry.evidence,
              sourceRef: resolved.sourceRef,
              sourceDigest: resolved.sourceDigest,
              fingerprint: entry.fingerprint,
            };
          };
          const corrections = await Promise.all(rewind.corrections.map((entry) =>
            resolveCorrection(entry, 'correction')));
          const errors = await Promise.all(rewind.errors.map((entry) =>
            resolveCorrection(entry, 'error')));
          const actualPathRefs = rewind.actualPaths.map((evidence) => evidence.locator);
          const declaredPathRefs = rewind.declaredPaths.map((evidence) => evidence.locator);
          const successEvidenceRefs = (rewind.successEvidence ?? []).map((evidence) => evidence.locator);
          const actualPathSet = new Set(actualPathRefs);
          if (declaredPathRefs.some((ref) => actualPathSet.has(ref))) {
            throw new AppLifecycleError(
              'memory-boundary-rewind-path-identity-conflict',
              'actual and declared path evidence cannot use the same committed locator',
              'publish actual path refs and declared Task/plan refs from their separate owners',
              OWNER,
            );
          }
          eventEvidenceRefs = mergeEvidenceRefs(
            [
              primaryEvidence,
              ...related.map((candidate) => checkpointEvidenceRef(candidate.checkpoint)),
            ],
            [failedEvidence, selectedEvidence, recoveryEvidence, reentryEvidence],
            rewind.actualPaths,
            rewind.declaredPaths,
            rewind.successEvidence ?? [],
            corrections.map((entry) => entry.evidence),
            errors.map((entry) => entry.evidence),
          );
          analysisInputs = {
            corrections: corrections.map((entry) => ({
              sourceRef: entry.sourceRef,
              sourceDigest: entry.sourceDigest,
              fingerprint: entry.fingerprint,
            })),
            errors: errors.map((entry) => ({
              sourceRef: entry.sourceRef,
              sourceDigest: entry.sourceDigest,
              fingerprint: entry.fingerprint,
            })),
            rewindChains: [rewindAnalysisInputs({
              failedCheckpoint: failed.checkpoint,
              rewindCheckpoint: selected.checkpoint,
              recoveryCheckpoint: recovery.checkpoint,
              reentry: rewind.reentry,
              corrections,
              errors,
              actualPathRefs,
              declaredPathRefs,
              successEvidenceRefs,
            })],
            actualPathRefs,
            declaredPathRefs,
          };
        }
        const streamId = consumer.streamIds[0]!;
        const messageId = `checkpoint-${committed.checkpoint.id.value}-${trigger}`;
        const event = createMemoryAnalysisRequestedEvent({
          messageId,
          streamId,
          scope: consumer.scope,
          occurredAt: await stableOccurredAt(streamId, messageId),
          summary: trigger === 'rewind' && related.length > 0
            ? `checkpoint ${committed.checkpoint.id.value} reentered at ${related[0]!.checkpoint.id.value}`
            : `checkpoint ${committed.checkpoint.outcome} for task ${committed.checkpoint.scope.taskId?.value ?? 'unknown'}`,
          evidenceRefs: eventEvidenceRefs,
          executionEpoch: committed.checkpoint.executionEpoch,
          trigger,
          requestedKind: trigger === 'rewind' ? 'procedural' : 'semantic',
          candidateCategory: trigger === 'completion' || trigger === 'rewind' ? 'project-experience' : 'project-fact',
          ...(analysisInputs === undefined ? {} : { analysisInputs }),
          ...(trigger !== 'rewind'
            && input.binding.interactionScopeId === undefined
            && committed.checkpoint.scope.taskId
            ? { sessionRef: committed.checkpoint.scope.taskId.value }
            : {}),
        });
        const preparedEvent = await prepareBoundaryEvent(event);
        validateMemoryBoundary({
          event: { ...preparedEvent, evidenceRefs: [primaryEvidence] },
          recordDigest,
          committed,
        });
        await publishEvent(ports, { publisherId: PUBLISHER_ID, event: preparedEvent });
      },
      publishTask: async ({ checkpoint, recordDigest, trigger }) => {
        const committed = await checkpointEvidence.readCommitted({ checkpoint });
        const { taskBinding, taskConsumer } = registerTaskConsumer(committed.checkpoint);
        const primaryEvidence = checkpointEvidenceRef(committed.checkpoint);
        const executionScope = committed.checkpoint.scope;
        const cycleId = executionScope.cycleId;
        if (cycleId === undefined) {
          throw new AppLifecycleError(
            'memory-boundary-task-cycle-missing',
            `checkpoint ${committed.checkpoint.id.value} cannot bind task evidence without its execution cycle`,
            'commit the checkpoint with its cycle scope before publishing task memory analysis',
            OWNER,
          );
        }
        // The locator and scope carry the exact execution that produced this
        // checkpoint, so a later task edit or a later execution can neither
        // resolve nor overwrite this boundary's evidence.
        const executionSuffix = executionScope.operationId === undefined
          ? `cycle/${cycleId.value}`
          : `cycle/${cycleId.value}/operation/${executionScope.operationId.value}`;
        const taskEvidenceRecord = input.taskEvidence === undefined
          ? undefined
          : await input.taskEvidence.readTask({
              taskId: taskBinding.taskId,
              scope: executionScope,
            });
        const taskEvidenceText = taskEvidenceRecord === undefined
          ? undefined
          : taskEvidenceContent(taskEvidenceRecord);
        const taskEvidence = taskEvidenceRecord === undefined || taskEvidenceText === undefined
          ? undefined
          : taskEvidenceRef({
              evidenceId: `task-${taskBinding.taskId.value}-${cycleId.value}`,
              locator: `humanagent://task/${taskBinding.taskId.value}/${executionSuffix}`,
              text: taskEvidenceText,
              scope: executionScope,
            });
        const runEvidenceRefs = (taskEvidenceRecord?.evidenceRefs ?? []).map((evidence) => ({
          ...evidence,
          scope: executionScope,
        }));
        const streamId = taskConsumer.streamIds[0]!;
        const messageId = `checkpoint-${committed.checkpoint.id.value}-${trigger}`;
        const event = createMemoryAnalysisRequestedEvent({
          messageId,
          streamId,
          scope: executionScope,
          occurredAt: await stableOccurredAt(streamId, messageId),
          summary: taskEvidenceText === undefined
            ? `checkpoint ${committed.checkpoint.outcome} for task ${taskBinding.taskId.value}`
            : `checkpoint ${committed.checkpoint.outcome} for task ${taskBinding.taskId.value}: ${taskEvidenceText}`,
          evidenceRefs: taskEvidence === undefined
            ? [primaryEvidence, ...runEvidenceRefs]
            : [primaryEvidence, taskEvidence, ...runEvidenceRefs],
          executionEpoch: committed.checkpoint.executionEpoch,
          trigger,
          requestedKind: trigger === 'rewind' ? 'procedural' : 'semantic',
          candidateCategory: trigger === 'completion' || trigger === 'rewind' ? 'project-experience' : 'project-fact',
        });
        const preparedEvent = await prepareBoundaryEvent(event);
        validateMemoryBoundary({
          event: { ...preparedEvent, evidenceRefs: [primaryEvidence] },
          recordDigest,
          committed,
        });
        await publishEvent(ports, { publisherId: PUBLISHER_ID, event: preparedEvent });
      },
      publishRewindGroup: async ({ checkpoint, recordDigest, rewind }) => {
        if (rewind.reentries.length === 0) {
          throw new AppLifecycleError(
            'memory-boundary-rewind-incomplete',
            'rewind group is missing committed reentry facts',
            'publish the committed reentry group before requesting rewind analysis',
            OWNER,
          );
        }
        if (rewind.actualPaths === undefined || rewind.actualPaths.length === 0) {
          throw new AppLifecycleError(
            'memory-boundary-rewind-incomplete',
            'rewind group is missing the actual old/new path evidence',
            'publish committed actual path refs from the checkpoint owner',
            OWNER,
          );
        }
        if (rewind.declaredPaths === undefined || rewind.declaredPaths.length === 0) {
          throw new AppLifecycleError(
            'memory-boundary-rewind-incomplete',
            'rewind group is missing the declared Task and accepted-plan evidence',
            'publish committed declared path refs from the Task and plan owner',
            OWNER,
          );
        }
        if (rewind.corrections === undefined || rewind.corrections.length === 0) {
          throw new AppLifecycleError(
            'memory-boundary-rewind-incomplete',
            'rewind group is missing correction evidence',
            'publish committed correction refs from the path owner',
            OWNER,
          );
        }
        if (rewind.errors === undefined) {
          throw new AppLifecycleError(
            'memory-boundary-rewind-incomplete',
            'rewind group is missing error evidence',
            'publish committed error refs from the path owner',
            OWNER,
          );
        }
        if (rewind.steps.length === 0 || rewind.steps.length !== rewind.reentries.length) {
          throw new AppLifecycleError(
            'memory-boundary-rewind-incomplete',
            'rewind group steps do not match its committed transition facts',
            'publish one typed step per committed transition before requesting rewind analysis',
            OWNER,
          );
        }
        const committed = checkpointEvidence.readCommittedAt === undefined
          ? await checkpointEvidence.readCommitted({ checkpoint })
          : await checkpointEvidence.readCommittedAt({
              scope: checkpoint.scope,
              commitRef: rewind.recoveryCheckpointCommitRef,
            });
        if (
          committed.checkpoint.id.value !== checkpoint.id.value
          || committed.recordDigest !== rewind.recoveryCheckpointRecordDigest
        ) {
          throw new AppLifecycleError(
            'memory-boundary-rewind-checkpoint-mismatch',
            'rewind group recovery checkpoint does not match the published boundary',
            'publish the recovery checkpoint read from the same committed record',
            OWNER,
          );
        }
        const lastReentry = rewind.reentries.at(-1)!;
        if (
          !('closureKind' in lastReentry)
          || lastReentry.closureKind !== 'reentry'
          || committed.checkpoint.executionEpoch <= lastReentry.newExecutionEpoch
        ) {
          throw new AppLifecycleError(
            'memory-boundary-reentry-group-epoch-mismatch',
            `recovery checkpoint does not advance past the reentry floor: ${committed.checkpoint.id.value}`,
            'publish the group only after the first actual recovery checkpoint passes the last transition',
            OWNER,
          );
        }
        for (const [position, step] of rewind.steps.entries()) {
          const reentry = rewind.reentries[position]!;
          if (
            !('closureKind' in step.reentry)
            || step.reentry.closureKind !== 'reentry'
            || !('closureKind' in reentry)
            || reentry.closureKind !== 'reentry'
            || reentry.closureId !== step.reentry.closureId
          ) {
            throw new AppLifecycleError(
              'memory-boundary-reentry-invalid',
              `rewind group step ${position} is not the matching committed reentry fact`,
              'publish one exact committed reentry per step before requesting rewind analysis',
              OWNER,
            );
          }
        }
        const { taskBinding, taskConsumer } = registerTaskConsumer(committed.checkpoint);
        // The group spans multiple committed cycles of one Task. Its event
        // boundary is the shared Task scope; each historical evidence keeps
        // its own execution scope.
        const boundaryScope: ScopeRef = {
          organId: committed.checkpoint.scope.organId,
          taskId: taskBinding.taskId,
        };
        const primaryEvidence = checkpointReceiptEvidenceRef({
          commitRef: rewind.recoveryCheckpointCommitRef,
          checkpoint: committed.checkpoint,
          role: 'rewind-group-primary',
        });
        const stepEvidence = rewind.steps.map((step) => ({
          active: checkpointReceiptEvidenceRef({
            commitRef: step.failedCheckpointCommitRef,
            checkpoint: step.failedCheckpoint,
            role: 'rewind-group-step-active',
          }),
          target: checkpointReceiptEvidenceRef({
            commitRef: step.rewindCheckpointCommitRef,
            checkpoint: step.rewindCheckpoint,
            role: 'rewind-group-step-target',
          }),
        }));
        const reentryEvidence = rewind.reentries.map((reentry, position) =>
          closureEvidenceRef(reentry, rewind.steps[position]!.reentryScope));
        await resolvePublisherEvidence({
          evidence: primaryEvidence,
          evidenceSource: explicitSubmissionEvidenceSource,
          projectKey: input.paths.projectKey,
          boundaryScope,
          role: 'primary',
        });
        await Promise.all(stepEvidence.flatMap((entry) => [entry.active, entry.target]).map((evidence) =>
          resolvePublisherEvidence({
            evidence,
            evidenceSource: explicitSubmissionEvidenceSource,
            projectKey: input.paths.projectKey,
            boundaryScope,
            role: 'step checkpoint',
          })));
        await Promise.all(reentryEvidence.map((evidence) => resolvePublisherEvidence({
          evidence,
          evidenceSource: explicitSubmissionEvidenceSource,
          projectKey: input.paths.projectKey,
          boundaryScope,
          role: 'reentry',
        })));
        await Promise.all(rewind.actualPaths.map((evidence) => resolvePublisherEvidence({
          evidence,
          evidenceSource: explicitSubmissionEvidenceSource,
          projectKey: input.paths.projectKey,
          boundaryScope,
          role: 'actual path',
        })));
        await Promise.all(rewind.declaredPaths.map((evidence) => resolvePublisherEvidence({
          evidence,
          evidenceSource: explicitSubmissionEvidenceSource,
          projectKey: input.paths.projectKey,
          boundaryScope,
          role: 'declared path',
        })));
        await Promise.all((rewind.successEvidence ?? []).map((evidence) => resolvePublisherEvidence({
          evidence,
          evidenceSource: explicitSubmissionEvidenceSource,
          projectKey: input.paths.projectKey,
          boundaryScope,
          role: 'success',
        })));
        const resolveCorrection = async (
          entry: MemoryRuntimeRewindEvidence,
          role: 'correction' | 'error',
        ): Promise<{
          readonly evidence: EvidenceRef;
          readonly sourceRef: string;
          readonly sourceDigest: string;
          readonly fingerprint: string;
        }> => {
          if (!entry.fingerprint.trim()) {
            throw new AppLifecycleError(
              'memory-boundary-rewind-evidence-incomplete',
              `${role} fingerprint is required: ${entry.evidence.locator}`,
              'publish an explicit correction/error fingerprint with its committed evidence',
              OWNER,
            );
          }
          const resolved = await resolvePublisherEvidence({
            evidence: entry.evidence,
            evidenceSource: explicitSubmissionEvidenceSource,
            projectKey: input.paths.projectKey,
            boundaryScope,
            role,
          });
          return {
            evidence: entry.evidence,
            sourceRef: resolved.sourceRef,
            sourceDigest: resolved.sourceDigest,
            fingerprint: entry.fingerprint,
          };
        };
        const corrections = await Promise.all(rewind.corrections.map((entry) =>
          resolveCorrection(entry, 'correction')));
        const errors = await Promise.all(rewind.errors.map((entry) =>
          resolveCorrection(entry, 'error')));
        const actualPathRefs = rewind.actualPaths.map((evidence) => evidence.locator);
        const declaredPathRefs = rewind.declaredPaths.map((evidence) => evidence.locator);
        const successEvidenceRefs = (rewind.successEvidence ?? []).map((evidence) => evidence.locator);
        const actualPathSet = new Set(actualPathRefs);
        if (declaredPathRefs.some((ref) => actualPathSet.has(ref))) {
          throw new AppLifecycleError(
            'memory-boundary-rewind-path-identity-conflict',
            'actual and declared path evidence cannot use the same committed locator',
            'publish actual path refs and declared Task/plan refs from their separate owners',
            OWNER,
          );
        }
        const eventEvidenceRefs = mergeEvidenceRefs(
          [
            primaryEvidence,
            ...stepEvidence.flatMap((entry) => [entry.active, entry.target]),
          ],
          reentryEvidence,
          rewind.actualPaths,
          rewind.declaredPaths,
          rewind.successEvidence ?? [],
          corrections.map((entry) => entry.evidence),
          errors.map((entry) => entry.evidence),
        );
        const rewindChains: MemoryRewindChain[] = rewind.steps.map((_, position) => {
          const failedBranchRef = stepEvidence[position]!.active.locator;
          const rewindCheckpointRef = stepEvidence[position]!.target.locator;
          const recoveryCheckpointRef = primaryEvidence.locator;
          const reentryFactRef = reentryEvidence[position]!.locator;
          return {
            failedBranchRef,
            rewindCheckpointRef,
            recoveryCheckpointRef,
            reentryFactRef,
            successfulBranchRefs: successEvidenceRefs.length === 0 ? [] : [reentryFactRef],
            successEvidenceRefs: [...successEvidenceRefs],
            absoluteJournalRefs: uniqueRefs(
              [failedBranchRef, rewindCheckpointRef, recoveryCheckpointRef, reentryFactRef],
              actualPathRefs,
              declaredPathRefs,
              successEvidenceRefs,
              corrections.map((entry) => entry.sourceRef),
              errors.map((entry) => entry.sourceRef),
            ),
          };
        });
        const analysisInputs: MemoryAnalysisInputs = {
          corrections: corrections.map((entry) => ({
            sourceRef: entry.sourceRef,
            sourceDigest: entry.sourceDigest,
            fingerprint: entry.fingerprint,
          })),
          errors: errors.map((entry) => ({
            sourceRef: entry.sourceRef,
            sourceDigest: entry.sourceDigest,
            fingerprint: entry.fingerprint,
          })),
          rewindChains,
          actualPathRefs,
          declaredPathRefs,
        };
        const streamId = taskConsumer.streamIds[0]!;
        const messageId = rewindGroupMessageId({
          scope: boundaryScope,
          recoveryCheckpoint: committed.checkpoint,
          recoveryCheckpointCommitRef: rewind.recoveryCheckpointCommitRef,
        });
        const event = createMemoryAnalysisRequestedEvent({
          messageId,
          streamId,
          scope: boundaryScope,
          occurredAt: await stableOccurredAt(streamId, messageId),
          summary: `checkpoint ${committed.checkpoint.id.value} reentered group of ${rewind.reentries.length}`,
          evidenceRefs: eventEvidenceRefs,
          executionEpoch: committed.checkpoint.executionEpoch,
          trigger: 'rewind',
          requestedKind: 'procedural',
          candidateCategory: 'project-experience',
          analysisInputs,
        });
        const preparedEvent = await prepareBoundaryEvent(event);
        validateMemoryBoundary({
          event: { ...preparedEvent, evidenceRefs: [primaryEvidence] },
          recordDigest,
          committed,
          evidence: primaryEvidence,
        });
        await publishEvent(ports, { publisherId: PUBLISHER_ID, event: preparedEvent });
        return { messageId, streamId };
      },
    },
    consume: async (consumeInput = {}) => {
      const consumed = await consumeEvents(
        ports,
        {
          consumerKey: input.binding.bindingRef,
          limit: consumeInput.limit ?? 10,
        },
        composition.eventHandler,
        composition.barrierDriver,
      );
      const taskResults = await Promise.all([...taskConsumers.values()].map((entry) => consumeEvents(
        ports,
        {
          consumerKey: entry.consumer.consumerKey,
          limit: consumeInput.limit ?? 10,
        },
        entry.handler,
      )));
      return taskResults.reduce(
        (aggregate, result) => ({
          ...aggregate,
          committed: [...aggregate.committed, ...result.committed],
          retries: [...aggregate.retries, ...result.retries],
          dlq: [...aggregate.dlq, ...result.dlq],
          blocked: [...aggregate.blocked, ...result.blocked],
          cursors: [...aggregate.cursors, ...result.cursors],
        }),
        consumed,
      );
    },
    reviewState: async () => {
      const snapshot = await composition.persistence.load();
      const consumerStatuses = await Promise.all([
        projectMemoryAnalysisStatus(journal, consumer, analysisMode),
        ...[...taskConsumers.values()].map((entry) => projectMemoryAnalysisStatus(journal, entry.consumer, analysisMode)),
      ]);
      return {
        analysis: latestMemoryAnalysisStatus(analysisMode, consumerStatuses),
        autoUpdate: input.autoUpdate,
        candidates: (snapshot?.candidates ?? []).map((candidate) => ({
          candidateId: candidate.candidateId ?? candidate.submission.submissionId,
          state: candidate.state,
          namespace: candidate.submission.desiredScope,
          projectKey: candidate.submission.projectKey,
          ...(candidate.submission.taskId === undefined ? {} : { taskId: candidate.submission.taskId.value }),
          category: candidate.submission.candidateCategory,
          kind: candidate.submission.requestedKind,
          summary: candidate.submission.observation,
          sourceRefs: [candidate.submission.contentRef],
          sourceDigests: [candidate.submission.contentDigest],
          evidenceRefs: [...candidate.submission.evidenceRefs],
        })),
      };
    },
  };
}
