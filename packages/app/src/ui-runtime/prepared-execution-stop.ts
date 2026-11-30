import type { JournalCommitRef } from '../../../contracts/src/i2-history.js';
import {
  canonicalJsonStringify,
  id,
  type Checkpoint,
  type EvidenceRef,
  type OperationId,
  type ProviderBinding,
  type ProviderCloseResult,
  type ScopeRef,
  type TaskId,
} from '../../../contracts/src/index.js';
import type { JournalRecord } from '../../../adapters/jsonl/src/index.js';
import type { JsonlOrganJournal } from '../../../adapters/jsonl/src/index.js';
import { readTaskBusinessRegistration } from '../../../adapters/jsonl/src/task-grants.js';
import { decodeActiveTurnRecords, listTaskActiveTurnBindings } from '../../../adapters/jsonl/src/active-turn.js';
import type { ActiveTurnBinding } from '../../../contracts/src/active-turn-context.js';
import { activeTurnCommitId } from '../../../runtime/src/context/active-turn-journal.js';
import type {
  RuntimeExecutionAllocation,
  RuntimeTaskJournalPort,
} from '../../../runtime/src/ui-runtime/coordinator.js';
import type {
  OperationStopSettlementReceipt,
  OperationStopSettlementRequest,
} from '../../../runtime/src/gateway/ports.js';
import type { AgentProviderComposition } from '../agent-driver-composition.js';
import { AppLifecycleError } from '../errors.js';
import { readPreparedExecutionInput } from '../prepared-execution-input.js';
import {
  executionAdmissionInputDigest,
  type createExecutionAdmission,
} from './execution-admission.js';

const OWNER = 'humanagent.app.prepared-execution-stop';
const PAYLOAD_KIND = 'prepared-execution-stop/v1';

export type PreparedExecutionStopCheckpointCandidate = Omit<Checkpoint, 'recoveryStateRef' | 'evidenceRefs'>;

export type PreparedExecutionStopSelector = {
  readonly taskId: TaskId;
  readonly operationId: OperationId;
  readonly executionEpoch: number;
};

export type PreparedExecutionStopFact =
  | {
      readonly kind: 'requested';
      readonly allocation: RuntimeExecutionAllocation;
      readonly inputDigest: string;
      readonly checkpoint: PreparedExecutionStopCheckpointCandidate;
    }
  | { readonly kind: 'preparation-entered'; readonly allocation: RuntimeExecutionAllocation }
  | {
      readonly kind: 'resource-acquired';
      readonly resource: {
        readonly preparation: JournalCommitRef;
        readonly binding: ProviderBinding;
      };
    }
  | {
      readonly kind: 'resource-closed';
      readonly acquisition: JournalCommitRef;
      readonly receipt: Awaited<ReturnType<AgentProviderComposition['port']['close']>>;
    }
  | {
      readonly kind: 'preparation-left';
      readonly preparation: JournalCommitRef;
      readonly outcome: 'failed' | 'prepared';
    }
  | {
      readonly kind: 'settled';
      readonly request: JournalCommitRef;
      readonly cut: { readonly journalSeq: number; readonly recordDigest: string | null };
      readonly owners: OwnerRefs;
      readonly preparations: readonly JournalCommitRef[];
      readonly resourceClosures: readonly JournalCommitRef[];
    };

export type PreparedExecutionStopReadback =
  | { readonly state: 'absent' }
  | {
      readonly state: 'pending';
      readonly request: JournalCommitRef;
      readonly allocation: RuntimeExecutionAllocation;
      readonly checkpoint: PreparedExecutionStopCheckpointCandidate;
      readonly facts: readonly {
        readonly ref: JournalCommitRef;
        readonly fact: PreparedExecutionStopFact;
      }[];
    }
  | {
      readonly state: 'settled';
      readonly request: JournalCommitRef;
      readonly allocation: RuntimeExecutionAllocation;
      readonly checkpoint: PreparedExecutionStopCheckpointCandidate;
      readonly settlement: JournalCommitRef;
      readonly fact: Extract<PreparedExecutionStopFact, { readonly kind: 'settled' }>;
      readonly recoveryStateRef: EvidenceRef;
    };

export type PreparedExecutionStopSettleResult =
  | Extract<PreparedExecutionStopReadback, { readonly state: 'settled' }>
  | {
      readonly state: 'pending';
      readonly request: JournalCommitRef;
      readonly reason:
        | 'preparation-active'
        | 'resource-unresolved'
        | 'admission-incomplete'
        | 'turn-input-incomplete'
        | 'effects-present';
      readonly evidenceRefs: readonly EvidenceRef[];
    };

/**
 * Opaque capability issued by one producer instance. A lease is meaningful
 * only while the producer still owns its live preparation join.
 */
export class PreparedExecutionStopPreparationLease {
  constructor(
    readonly allocation: RuntimeExecutionAllocation,
    readonly preparation: JournalCommitRef,
  ) {}
}

interface LeaseOwnership {
  readonly producer: PreparedExecutionStop;
  readonly executionKey: string;
}

const leaseOwnership = new WeakMap<PreparedExecutionStopPreparationLease, LeaseOwnership>();

interface FactEntry<F extends PreparedExecutionStopFact = PreparedExecutionStopFact> {
  readonly record: JournalRecord;
  readonly ref: JournalCommitRef;
  readonly fact: F;
}

interface PreparedStopBundle {
  readonly requested: FactEntry<Extract<PreparedExecutionStopFact, { readonly kind: 'requested' }>>;
  readonly preparationEntered: readonly FactEntry<Extract<PreparedExecutionStopFact, { readonly kind: 'preparation-entered' }>>[];
  readonly resourceAcquired: readonly FactEntry<Extract<PreparedExecutionStopFact, { readonly kind: 'resource-acquired' }>>[];
  readonly resourceClosed: readonly FactEntry<Extract<PreparedExecutionStopFact, { readonly kind: 'resource-closed' }>>[];
  readonly preparationLeft: readonly FactEntry<Extract<PreparedExecutionStopFact, { readonly kind: 'preparation-left' }>>[];
  readonly settled: FactEntry<Extract<PreparedExecutionStopFact, { readonly kind: 'settled' }>> | null;
  readonly entries: readonly FactEntry[];
}

interface OwnerRefs {
  readonly registration: JournalCommitRef | null;
  readonly coverage: JournalCommitRef | null;
  readonly parent: JournalCommitRef | null;
  readonly turnBinding: JournalCommitRef | null;
  readonly initialInput: JournalCommitRef | null;
}

interface ActivePreparation {
  readonly lease: PreparedExecutionStopPreparationLease;
  failed: boolean;
}

/**
 * Physical custody of one acquired Provider resource, held under the
 * deterministic acquisition commit identity. The custody map is the same
 * live-composition entry extended for stop settlement; a custody value is
 * created before the fallible acquisition append and is deleted only after
 * its actual close and its durable closure fact both exist.
 */
interface ProviderCustody {
  readonly lease: PreparedExecutionStopPreparationLease;
  readonly composition: AgentProviderComposition;
  acquisition?: JournalCommitRef;
  receipt?: Awaited<ReturnType<AgentProviderComposition['port']['close']>>;
}

/** Failed preparation retaining unpublished custody, for explicit recovery. */
export class PreparedExecutionStopPreparationFailure extends AggregateError {
  readonly lease: PreparedExecutionStopPreparationLease;
  constructor(lease: PreparedExecutionStopPreparationLease, errors: readonly unknown[]) {
    super([...errors], 'prepared execution preparation and cleanup failed');
    this.lease = lease;
  }
}

function stopError(code: string, message: string, nextAction: string, cause?: unknown): AppLifecycleError {
  return new AppLifecycleError(code, message, nextAction, OWNER, cause);
}

function assertStop(condition: boolean, code: string, message: string, nextAction: string): asserts condition {
  if (!condition) throw stopError(code, message, nextAction);
}

function sameScopedId(left: { readonly scope: string; readonly value: string }, right: { readonly scope: string; readonly value: string }): boolean {
  return left.scope === right.scope && left.value === right.value;
}

function executionKey(allocation: RuntimeExecutionAllocation): string {
  const s = allocation.scope;
  const scopeKey = [s.organId.scope, s.organId.value, s.taskId?.scope ?? '', s.taskId?.value ?? '', s.cycleId?.scope ?? '', s.cycleId?.value ?? '', s.operationId?.scope ?? '', s.operationId?.value ?? ''].join('\0');
  return `${scopeKey}\0${allocation.runtimeId}\0${allocation.executionEpoch}`;
}

function commitIdFor(allocation: RuntimeExecutionAllocation, discriminator: string): string {
  return `prepared-execution-stop:v1:${executionKey(allocation)}:${discriminator}`;
}

function commitRef(record: JournalRecord): JournalCommitRef {
  if (record.commitId === undefined) {
    throw stopError('prepared-execution-stop.record-uncommitted', 'a prepared-stop record has no commit id', 'repair the Organ Journal before retrying the prepared-stop read');
  }
  return { commitId: record.commitId, journalSeq: record.seq, recordDigest: record.recordDigest };
}

function sameRef(left: JournalCommitRef, right: JournalCommitRef): boolean {
  return left.commitId === right.commitId && left.journalSeq === right.journalSeq && left.recordDigest === right.recordDigest;
}

function sameScope(left: ScopeRef, right: ScopeRef): boolean {
  return canonicalJsonStringify(left) === canonicalJsonStringify(right);
}

function sameAllocation(left: RuntimeExecutionAllocation, right: RuntimeExecutionAllocation): boolean {
  return left.operationId.value === right.operationId.value
    && left.assignmentId === right.assignmentId
    && left.executionEpoch === right.executionEpoch
    && left.taskId.value === right.taskId.value;
}

function factOf(record: JournalRecord): PreparedExecutionStopFact | null {
  if (record.kind !== 'event' || record.payload?.kind !== PAYLOAD_KIND) return null;
  const fact = record.payload.fact;
  assertStop(fact !== null && typeof fact === 'object' && !Array.isArray(fact) && typeof (fact as { readonly kind?: unknown }).kind === 'string',
    'prepared-execution-stop.record-corrupt', 'a prepared-stop record has no typed fact payload', 'preserve the Organ Journal and reconcile the corrupt prepared-stop fact');
  return fact as PreparedExecutionStopFact;
}

function factEntry(record: JournalRecord): FactEntry | null {
  const fact = factOf(record);
  return fact === null ? null : { record, ref: commitRef(record), fact };
}

type RequestedEntry = FactEntry<Extract<PreparedExecutionStopFact, { readonly kind: 'requested' }>>;

function findRequested(
  records: readonly JournalRecord[],
  predicate: (entry: RequestedEntry) => boolean,
  conflictMessage = 'the Organ Journal contains more than one prepared-stop request for the same execution',
): RequestedEntry | null {
  const matches = records
    .map(factEntry)
    .filter((entry): entry is RequestedEntry => entry?.fact.kind === 'requested')
    .filter(predicate);
  assertStop(matches.length <= 1, 'prepared-execution-stop.request-conflict', conflictMessage, 'reconcile the duplicate request before reading or settling it');
  return matches[0] ?? null;
}

const findRequestedBySelector = (records: readonly JournalRecord[], selector: PreparedExecutionStopSelector): RequestedEntry | null =>
  findRequested(records, (e) => sameScopedId(e.fact.allocation.taskId, selector.taskId)
    && sameScopedId(e.fact.allocation.operationId, selector.operationId)
    && e.fact.allocation.executionEpoch === selector.executionEpoch);

function findRequestedByCommit(records: readonly JournalRecord[], ref: JournalCommitRef): RequestedEntry | null {
  const record = records.find((candidate) => candidate.commitId === ref.commitId);
  if (record === undefined) return null;
  const entry = factEntry(record);
  assertStop(entry !== null && entry.fact.kind === 'requested' && sameRef(entry.ref, ref),
    'prepared-execution-stop.request-mismatch', 'the prepared-stop request reference does not resolve to its committed request fact',
    'read the original request from the Organ Journal before continuing');
  return entry as RequestedEntry;
}

const findRequestedByOperation = (records: readonly JournalRecord[], taskId: TaskId, operationId: OperationId): RequestedEntry | null =>
  findRequested(records, (e) => sameScopedId(e.fact.allocation.taskId, taskId) && sameScopedId(e.fact.allocation.operationId, operationId),
    'the Organ Journal contains more than one prepared-stop request for the same parent operation');

function byFactKind<K extends PreparedExecutionStopFact['kind']>(
  entries: readonly FactEntry[],
  kind: K,
  predicate: (fact: Extract<PreparedExecutionStopFact, { readonly kind: K }>) => boolean = () => true,
): FactEntry<Extract<PreparedExecutionStopFact, { readonly kind: K }>>[] {
  return entries.filter(
    (entry): entry is FactEntry<Extract<PreparedExecutionStopFact, { readonly kind: K }>> =>
      entry.fact.kind === kind && predicate(entry.fact as Extract<PreparedExecutionStopFact, { readonly kind: K }>),
  );
}

function collectBundle(
  records: readonly JournalRecord[],
  requested: FactEntry<Extract<PreparedExecutionStopFact, { readonly kind: 'requested' }>>,
): PreparedStopBundle {
  const entries = records.map(factEntry).filter((entry): entry is FactEntry => entry !== null);
  const preparationEntered = byFactKind(entries, 'preparation-entered', (f) => sameAllocation(f.allocation, requested.fact.allocation));
  const prepIds = new Set(preparationEntered.map((e) => e.ref.commitId));
  const resourceAcquired = byFactKind(entries, 'resource-acquired', (f) => prepIds.has(f.resource.preparation.commitId));
  const acqIds = new Set(resourceAcquired.map((e) => e.ref.commitId));
  const resourceClosed = byFactKind(entries, 'resource-closed', (f) => acqIds.has(f.acquisition.commitId));
  const preparationLeft = byFactKind(entries, 'preparation-left', (f) => prepIds.has(f.preparation.commitId));
  const settled = byFactKind(entries, 'settled', (f) => f.request.commitId === requested.ref.commitId);
  assertStop(settled.length <= 1, 'prepared-execution-stop.settlement-conflict',
    'the Organ Journal contains more than one settlement for the same prepared-stop request', 'reconcile the duplicate settlement before reading it');
  return {
    requested, preparationEntered, resourceAcquired, resourceClosed, preparationLeft,
    settled: settled[0] ?? null,
    entries: [requested, ...preparationEntered, ...resourceAcquired, ...resourceClosed, ...preparationLeft, ...settled]
      .sort((left, right) => left.ref.journalSeq - right.ref.journalSeq),
  };
}

function evidenceFor(ref: JournalCommitRef, scope: ScopeRef): EvidenceRef {
  return {
    evidenceId: id('evidence', `prepared-stop-${ref.commitId}`),
    kind: 'operation',
    source: OWNER,
    locator: ref.commitId,
    digest: ref.recordDigest,
    scope,
  };
}

function pending(
  request: JournalCommitRef,
  reason: Extract<PreparedExecutionStopSettleResult, { readonly state: 'pending' }>['reason'],
  refs: readonly JournalCommitRef[],
  scope: ScopeRef,
): Extract<PreparedExecutionStopSettleResult, { readonly state: 'pending' }> {
  return { state: 'pending', request, reason, evidenceRefs: refs.map((ref) => evidenceFor(ref, scope)) };
}

function findRegistration(
  records: readonly JournalRecord[],
  allocation: RuntimeExecutionAllocation,
): JournalCommitRef | null {
  const requestRef = `execution:${allocation.operationId.value}`;
  for (const record of records) {
    if (record.kind !== 'event' || record.commitId === undefined
      || record.payload?.kind !== 'task-business-registration') continue;
    const read = readTaskBusinessRegistration({ records, commitId: record.commitId });
    if (read !== null
      && sameScopedId(read.registration.taskId, allocation.taskId)
      && read.registration.requestRef === requestRef) {
      return read.commit;
    }
  }
  return null;
}

function activeTurnMatches(
  binding: ActiveTurnBinding,
  allocation: RuntimeExecutionAllocation,
): boolean {
  return binding.execution.runtimeId === allocation.runtimeId
    && binding.execution.executionEpoch === allocation.executionEpoch
    && binding.assignment.assignmentId === allocation.assignmentId
    && sameScope(binding.scope, allocation.scope);
}

function runExclusive<T>(
  gates: Map<string, Promise<void>>,
  key: string,
  action: () => Promise<T>,
): Promise<T> {
  const previous = gates.get(key) ?? Promise.resolve();
  let release!: () => void;
  const current = new Promise<void>((resolve) => { release = resolve; });
  const tail = previous.then(() => current);
  gates.set(key, tail);
  return previous.then(async () => {
    try {
      return await action();
    } finally {
      release();
      if (gates.get(key) === tail) gates.delete(key);
    }
  });
}

export class PreparedExecutionStop {
  private readonly journal: JsonlOrganJournal;
  private readonly taskJournal: RuntimeTaskJournalPort;
  private readonly admission: Pick<ReturnType<typeof createExecutionAdmission>, 'gateway'>;
  private readonly gates = new Map<string, Promise<void>>();
  private readonly activePreparations = new Map<string, ActivePreparation>();
  private readonly liveCustody = new Map<string, ProviderCustody>();

  constructor(input: {
    readonly journal: JsonlOrganJournal;
    readonly taskJournal: RuntimeTaskJournalPort;
    readonly admission: Pick<ReturnType<typeof createExecutionAdmission>, 'gateway'>;
  }) {
    this.journal = input.journal;
    this.taskJournal = input.taskJournal;
    this.admission = input.admission;
  }

  private settledResult(
    allocation: RuntimeExecutionAllocation,
    checkpoint: PreparedExecutionStopCheckpointCandidate,
    settled: FactEntry<Extract<PreparedExecutionStopFact, { readonly kind: 'settled' }>>,
  ): Extract<PreparedExecutionStopReadback, { readonly state: 'settled' }> {
    return {
      state: 'settled',
      request: settled.fact.request,
      allocation,
      checkpoint,
      settlement: settled.ref,
      fact: settled.fact,
      recoveryStateRef: evidenceFor(settled.ref, allocation.scope),
    };
  }

  private assertLease(
    lease: PreparedExecutionStopPreparationLease,
    requireActive = true,
  ): LeaseOwnership {
    const ownership = leaseOwnership.get(lease);
    assertStop(ownership !== undefined && ownership.producer === this, 'prepared-execution-stop.lease-invalid',
      'the preparation lease was not issued by this producer', 'use the exact lease handed to the active preparation callback');
    if (requireActive) {
      const active = this.activePreparations.get(ownership.executionKey);
      assertStop(active !== undefined && active.lease === lease, 'prepared-execution-stop.lease-inactive',
        'the preparation lease is no longer joined to a live preparation', 'retain the Provider resource only through the active preparation callback');
    }
    return ownership;
  }

  private async appendFact(scope: ScopeRef, commitId: string, fact: PreparedExecutionStopFact): Promise<JournalCommitRef> {
    return await this.journal.transaction(
      () => ({ commitId }),
      async (plan, append) => commitRef(await append({
        commitId: plan.commitId, kind: 'event', scope,
        payload: { kind: PAYLOAD_KIND, fact } satisfies { readonly kind: typeof PAYLOAD_KIND; readonly fact: PreparedExecutionStopFact },
      })),
    );
  }

  private readClosedReceipt(records: readonly JournalRecord[], acquisition: JournalCommitRef): ProviderCloseResult | null {
    const entries = records.map(factEntry).filter((entry): entry is FactEntry => entry !== null);
    return byFactKind(entries, 'resource-closed', (f) => sameRef(f.acquisition, acquisition))[0]?.fact.receipt ?? null;
  }

  async request(input: {
    readonly allocation: RuntimeExecutionAllocation;
    readonly checkpoint: PreparedExecutionStopCheckpointCandidate;
  }): Promise<JournalCommitRef> {
    const inputDigest = executionAdmissionInputDigest(input.allocation, readPreparedExecutionInput(this.taskJournal, input.allocation));
    return await runExclusive(this.gates, executionKey(input.allocation), async () => {
      const commitId = commitIdFor(input.allocation, 'requested');
      return await this.journal.transaction(
        ({ records }) => {
          const entries = records.map(factEntry).filter((entry): entry is FactEntry => entry !== null);
          const existing = byFactKind(entries, 'requested').find((e) => e.ref.commitId === commitId);
          if (existing !== undefined) {
            assertStop(sameAllocation(existing.fact.allocation, input.allocation)
              && existing.fact.inputDigest === inputDigest
              && canonicalJsonStringify(existing.fact.checkpoint) === canonicalJsonStringify(input.checkpoint),
              'prepared-execution-stop.request-conflict',
              'the prepared-stop request conflicts with the committed checkpoint or immutable input identity',
              'retry with the original checkpoint and retained allocation input');
            return { kind: 'existing' as const, ref: existing.ref };
          }
          const sameSelector = findRequestedBySelector(records, {
            taskId: input.allocation.taskId,
            operationId: input.allocation.operationId,
            executionEpoch: input.allocation.executionEpoch,
          });
          assertStop(sameSelector === null || sameAllocation(sameSelector.fact.allocation, input.allocation),
            'prepared-execution-stop.request-conflict',
            'the prepared-stop request identity already belongs to another allocation',
            'retry with the original retained allocation');
          return { kind: 'append' as const, commitId };
        },
        async (plan, append) => plan.kind === 'existing' ? plan.ref : commitRef(await append({
          commitId: plan.commitId, kind: 'event', scope: input.allocation.scope,
          payload: {
            kind: PAYLOAD_KIND,
            fact: { kind: 'requested', allocation: input.allocation, inputDigest, checkpoint: input.checkpoint } satisfies PreparedExecutionStopFact,
          },
        })),
      );
    });
  }

  async read(selector: PreparedExecutionStopSelector): Promise<PreparedExecutionStopReadback> {
    const requested = findRequestedBySelector(await this.journal.replay(), selector);
    if (requested === null) return { state: 'absent' };
    const bundle = collectBundle(await this.journal.replay(), requested);
    if (bundle.settled !== null) return this.settledResult(requested.fact.allocation, requested.fact.checkpoint, bundle.settled);
    return {
      state: 'pending', request: requested.ref, allocation: requested.fact.allocation,
      checkpoint: requested.fact.checkpoint, facts: bundle.entries.map((entry) => ({ ref: entry.ref, fact: entry.fact })),
    };
  }

  async hasPreparedExecutionHistory(allocation: RuntimeExecutionAllocation): Promise<boolean> {
    const records = await this.journal.replay();
    if (findRegistration(records, allocation) !== null) return true;
    const entries = records.map(factEntry).filter((entry): entry is FactEntry => entry !== null);
    return byFactKind(entries, 'preparation-entered', (f) => sameAllocation(f.allocation, allocation)).length > 0;
  }

  async settle(selector: PreparedExecutionStopSelector): Promise<PreparedExecutionStopSettleResult> {
    const requested = findRequestedBySelector(await this.journal.replay(), selector);
    assertStop(requested !== null, 'prepared-execution-stop.absent',
      'no durable prepared-stop request exists for the selected execution', 'persist the prepared-stop request before settling it');
    const key = executionKey(requested.fact.allocation);
    const retained = this.activePreparations.get(key);
    if (retained !== undefined && retained.failed) await this.retryFailedPreparation(retained.lease);
    return await runExclusive(this.gates, key, async () => {
      const records = await this.journal.replay();
      const currentRequested = findRequestedByCommit(records, requested.ref);
      assertStop(currentRequested !== null, 'prepared-execution-stop.request-missing',
        'the prepared-stop request disappeared during settlement', 'recover the Organ Journal before retrying settlement');
      const alloc = currentRequested.fact.allocation;
      const bundle = collectBundle(records, currentRequested);
      if (bundle.settled !== null) return this.settledResult(alloc, currentRequested.fact.checkpoint, bundle.settled);
      if (this.activePreparations.has(key) || this.hasUnpublishedCustody(alloc) !== null
        || bundle.preparationEntered.length !== bundle.preparationLeft.length) {
        return pending(currentRequested.ref, 'preparation-active', bundle.preparationEntered.map((e) => e.ref), alloc.scope);
      }
      const unclosed = bundle.resourceAcquired.filter((acq) =>
        !bundle.resourceClosed.some((closed) => closed.fact.acquisition.commitId === acq.ref.commitId));
      if (unclosed.length > 0) {
        return pending(currentRequested.ref, 'resource-unresolved', unclosed.map((e) => e.ref), alloc.scope);
      }
      let owners = await this.resolveOwners(alloc, records);
      const ownerRefs = [owners.registration, owners.coverage, owners.parent, owners.turnBinding, owners.initialInput]
        .filter((ref): ref is JournalCommitRef => ref !== null);
      if ((owners.registration !== null && (owners.coverage === null || owners.parent === null))
        || (owners.coverage !== null && owners.parent === null)) {
        return pending(currentRequested.ref, 'admission-incomplete', ownerRefs, alloc.scope);
      }
      if (owners.turnBinding !== null) {
        return pending(currentRequested.ref, owners.initialInput === null ? 'turn-input-incomplete' : 'effects-present', ownerRefs, alloc.scope);
      }
      if (owners.parent !== null) {
        const control = await this.admission.gateway.readControl({
          scope: alloc.scope, agentRuntimeId: alloc.runtimeId, harnessExecutionEpoch: alloc.executionEpoch,
        });
        if (control.state !== 'complete') return pending(currentRequested.ref, 'admission-incomplete', ownerRefs, alloc.scope);
        if (control.operations.length !== 1) return pending(currentRequested.ref, 'effects-present', ownerRefs, alloc.scope);
        await this.cancelParentControl(alloc, owners.parent);
        owners = await this.resolveOwners(alloc, await this.journal.replay());
      }
      return await this.commitSettlement(selector, currentRequested.ref, owners, bundle);
    });
  }

  private async cancelParentControl(allocation: RuntimeExecutionAllocation, parent: JournalCommitRef): Promise<void> {
    const query = { scope: allocation.scope, agentRuntimeId: allocation.runtimeId, harnessExecutionEpoch: allocation.executionEpoch };
    const control = await this.admission.gateway.readControl(query);
    assertStop(control.state === 'complete', 'prepared-execution-stop.control-unknown',
      `operation control coverage is unknown: ${control.state === 'complete' ? '' : control.reason}`,
      'complete the physical operation-control coverage before cancelling the admitted parent');
    const index = control.operations.findIndex((op) => sameScopedId(op.intent.operationId, allocation.operationId));
    assertStop(index >= 0 && sameRef(control.operationCommits[index]!, parent), 'prepared-execution-stop.parent-stale',
      'the admitted parent control advanced beyond the settled parent commit', 're-read the actual parent control before cancelling the admitted parent');
    const status = control.operations[index]!.status;
    if (status === 'accepted') await this.admission.gateway.requestCancel(allocation.operationId);
    if (status === 'accepted' || status === 'cancel_requested') await this.admission.gateway.settleCancellation(allocation.operationId);
    const snapshot = await this.admission.gateway.readControl(query);
    assertStop(snapshot.state === 'complete' && snapshot.operations.length === 1
      && sameScopedId(snapshot.operations[0]!.intent.operationId, allocation.operationId)
      && snapshot.operations[0]!.status === 'cancelled',
      'prepared-execution-stop.cancel-readback-missing',
      `the admitted parent did not read back as cancelled (prior status: ${status})`,
      'recover the operation control and read the actual cancelled parent before settling');
  }

  private async commitSettlement(
    selector: PreparedExecutionStopSelector,
    request: JournalCommitRef,
    owners: OwnerRefs,
    bundle: PreparedStopBundle,
  ): Promise<PreparedExecutionStopSettleResult> {
    const allocation = bundle.requested.fact.allocation;
    const last = (await this.journal.replay()).at(-1);
    const cut = { journalSeq: last?.seq ?? 0, recordDigest: last?.recordDigest ?? null };
    const fact: Extract<PreparedExecutionStopFact, { readonly kind: 'settled' }> = {
      kind: 'settled', request, cut, owners,
      preparations: bundle.preparationEntered.map((e) => e.ref),
      resourceClosures: bundle.resourceClosed.map((e) => e.ref),
    };
    await this.journal.transaction(
      ({ records: current }) => {
        const existingRequested = findRequestedByCommit(current, request);
        assertStop(existingRequested !== null, 'prepared-execution-stop.request-missing',
          'the prepared-stop request disappeared before settlement append', 'recover the Organ Journal before retrying settlement');
        const existingSettlement = collectBundle(current, existingRequested).settled;
        if (existingSettlement !== null) return { kind: 'existing' as const, ref: existingSettlement.ref };
        const currentLast = current.at(-1);
        assertStop((currentLast?.seq ?? 0) === cut.journalSeq && (currentLast?.recordDigest ?? null) === cut.recordDigest,
          'prepared-execution-stop.retry', 'the Organ Journal advanced while the prepared-stop settlement was being prepared', 'retry settlement against the verified prefix');
        return { kind: 'append' as const, commitId: commitIdFor(allocation, 'settled') };
      },
      async (plan, append) => plan.kind === 'existing' ? plan.ref : commitRef(await append({
        commitId: plan.commitId, kind: 'event', scope: allocation.scope,
        payload: { kind: PAYLOAD_KIND, fact } satisfies { readonly kind: typeof PAYLOAD_KIND; readonly fact: PreparedExecutionStopFact },
      })),
    );
    const readback = await this.read(selector);
    assertStop(readback.state === 'settled', 'prepared-execution-stop.settlement-readback-missing',
      'the prepared-stop settlement was appended but cannot be read back', 'recover the Organ Journal and read the exact settlement before publication');
    return readback;
  }

  async withPreparation<T>(
    allocation: RuntimeExecutionAllocation,
    prepare: (lease: PreparedExecutionStopPreparationLease) => Promise<T>,
  ): Promise<T> {
    const key = executionKey(allocation);
    let lease!: PreparedExecutionStopPreparationLease;
    await runExclusive(this.gates, key, async () => {
      const requested = findRequestedBySelector(await this.journal.replay(), {
        taskId: allocation.taskId, operationId: allocation.operationId, executionEpoch: allocation.executionEpoch,
      });
      assertStop(requested === null, 'prepared-execution-stop.preparation-after-stop',
        'the durable stop request was committed before preparation entry', 'do not advance preparation after a stop request; settle the retained allocation instead');
      assertStop(!this.activePreparations.has(key), 'prepared-execution-stop.preparation-active',
        'a preparation join is already active for this execution', 'join the existing preparation lifecycle before starting another');
      const entered = await this.journal.transaction(
        ({ records }) => {
          const entries = records.map(factEntry).filter((entry): entry is FactEntry => entry !== null);
          assertStop(byFactKind(entries, 'preparation-entered', (f) => sameAllocation(f.allocation, allocation)).length === 0,
            'prepared-execution-stop.preparation-retained', 'a prior preparation entry has no live join and cannot be replayed',
            'resolve the retained preparation through its actual owner before retrying');
          return { commitId: commitIdFor(allocation, 'preparation-entered') };
        },
        async (plan, append) => commitRef(await append({
          commitId: plan.commitId, kind: 'event', scope: allocation.scope,
          payload: { kind: PAYLOAD_KIND, fact: { kind: 'preparation-entered', allocation } satisfies PreparedExecutionStopFact },
        })),
      );
      lease = new PreparedExecutionStopPreparationLease(allocation, entered);
      leaseOwnership.set(lease, { producer: this, executionKey: key });
      this.activePreparations.set(key, { lease, failed: false });
    });

    try {
      const result = await prepare(lease);
      const cleanup = await this.finishPreparation(lease, 'prepared');
      if (cleanup !== null) {
        this.activePreparations.get(key)!.failed = true;
        throw new PreparedExecutionStopPreparationFailure(lease, [cleanup]);
      }
      return result;
    } catch (error) {
      const active = this.activePreparations.get(key);
      if (active !== undefined && !active.failed) {
        active.failed = true;
        const cleanup = await this.attemptFailedCleanup(lease);
        if (cleanup !== null) throw new PreparedExecutionStopPreparationFailure(lease, [error, cleanup]);
      }
      throw error;
    }
  }

  async takeProvider(lease: PreparedExecutionStopPreparationLease, composition: AgentProviderComposition): Promise<JournalCommitRef> {
    const ownership = this.assertLease(lease);
    return await runExclusive(this.gates, ownership.executionKey, async () => {
      const commitId = commitIdFor(lease.allocation, `resource-acquired:${composition.binding.bindingId}`);
      const existingCustody = this.liveCustody.get(commitId);
      assertStop(existingCustody === undefined || (existingCustody.composition === composition && existingCustody.lease === lease),
        'prepared-execution-stop.custody-conflict', 'a different Provider composition already retains this acquisition identity',
        'resolve the existing retained resource through its actual owner before retrying');
      const custody = existingCustody ?? { lease, composition };
      this.liveCustody.set(commitId, custody);
      return await this.commitAcquisition(lease, commitId, custody);
    });
  }

  async retryFailedPreparation(lease: PreparedExecutionStopPreparationLease): Promise<void> {
    const ownership = leaseOwnership.get(lease);
    assertStop(ownership?.producer === this && this.activePreparations.get(ownership.executionKey)?.failed === true,
      'prepared-execution-stop.lease-inactive', 'cleanup retry requires the retained lease of an exited failed preparation',
      'wait for preparation failure before explicitly retrying cleanup');
    const cleanup = await this.attemptFailedCleanup(lease);
    if (cleanup !== null) throw new PreparedExecutionStopPreparationFailure(lease, [cleanup]);
  }

  private async attemptFailedCleanup(lease: PreparedExecutionStopPreparationLease): Promise<unknown | null> {
    try {
      const ownership = this.assertLease(lease);
      await runExclusive(this.gates, ownership.executionKey, async () => {
        for (const [commitId, custody] of [...this.liveCustody.entries()]) {
          if (custody.lease !== lease) continue;
          await this.closePhysical(custody);
          if (custody.acquisition === undefined) await this.commitAcquisition(lease, commitId, custody);
          await this.commitClosure(lease, custody.acquisition!, custody);
          this.liveCustody.delete(commitId);
        }
        await this.commitLeft(lease, 'failed');
        this.activePreparations.delete(ownership.executionKey);
        leaseOwnership.delete(lease);
      });
      return null;
    } catch (error) {
      return error;
    }
  }

  private async closePhysical(custody: ProviderCustody): Promise<ProviderCloseResult> {
    if (custody.receipt !== undefined) return custody.receipt;
    const receipt = await custody.composition.port.close(custody.composition.binding);
    if (receipt.state !== 'closed') {
      throw stopError('prepared-execution-stop.close-incomplete',
        `provider ${custody.composition.binding.bindingId} close returned ${receipt.state}`,
        'complete the actual Provider close before releasing ownership', receipt.error);
    }
    custody.receipt = receipt;
    return receipt;
  }

  private async commitAcquisition(
    lease: PreparedExecutionStopPreparationLease, commitId: string, custody: ProviderCustody,
  ): Promise<JournalCommitRef> {
    const ref = await this.appendFact(lease.allocation.scope, commitId, {
      kind: 'resource-acquired', resource: { preparation: lease.preparation, binding: custody.composition.binding },
    });
    custody.acquisition = ref;
    return ref;
  }

  private async commitClosure(
    lease: PreparedExecutionStopPreparationLease, acquisition: JournalCommitRef, custody: ProviderCustody,
  ): Promise<JournalCommitRef> {
    const receipt = await this.closePhysical(custody);
    return await this.appendFact(lease.allocation.scope, commitIdFor(lease.allocation, `resource-closed:${acquisition.commitId}`), {
      kind: 'resource-closed', acquisition, receipt,
    });
  }

  private async commitLeft(lease: PreparedExecutionStopPreparationLease, outcome: 'failed' | 'prepared'): Promise<void> {
    await this.journal.transaction(
      ({ records }) => {
        const commitId = commitIdFor(lease.allocation, 'preparation-left');
        const existing = records.find((record) => record.commitId === commitId);
        if (existing === undefined) return { kind: 'append' as const, commitId };
        const entry = factEntry(existing);
        assertStop(entry?.fact.kind === 'preparation-left' && sameRef(entry.fact.preparation, lease.preparation)
          && (entry.fact.outcome === 'prepared' || entry.fact.outcome === 'failed'),
          'prepared-execution-stop.preparation-mismatch',
          'the existing preparation-left does not resolve to this exact preparation',
          'reconcile the durable preparation before releasing its lease');
        return { kind: 'existing' as const };
      },
      async (plan, append) => {
        if (plan.kind === 'existing') return;
        await append({
          commitId: plan.commitId, kind: 'event', scope: lease.allocation.scope,
          payload: { kind: PAYLOAD_KIND, fact: { kind: 'preparation-left', preparation: lease.preparation, outcome } satisfies PreparedExecutionStopFact },
        });
      },
    );
  }

  private hasUnpublishedCustody(allocation: RuntimeExecutionAllocation): ProviderCustody | null {
    for (const custody of this.liveCustody.values()) {
      if (sameAllocation(custody.lease.allocation, allocation) && custody.acquisition === undefined) return custody;
    }
    return null;
  }

  async settleParentStop(request: OperationStopSettlementRequest): Promise<OperationStopSettlementReceipt> {
    const records = await this.journal.replay();
    const requested = findRequestedByOperation(records, request.intent.taskId, request.intent.operationId);
    assertStop(requested !== null, 'prepared-execution-stop.absent',
      'no durable prepared-stop request exists for the admitted parent operation', 'persist the prepared-stop request before settling the admitted parent');
    const alloc = requested.fact.allocation;
    assertStop(sameScopedId(alloc.taskId, request.intent.taskId) && sameScopedId(alloc.operationId, request.intent.operationId)
      && request.intent.inputDigest === requested.fact.inputDigest && alloc.inputRefs.includes(request.intent.inputRef)
      && sameScope(request.intent.requestedScope, alloc.scope) && sameScope(request.route.effectiveScope, alloc.scope)
      && sameScopedId(request.route.operationId, alloc.operationId),
      'prepared-execution-stop.request-mismatch', 'the stop settlement request identity does not match its durable prepared allocation',
      'settle only the exact retained admitted parent operation');
    const bundle = collectBundle(records, requested);
    const unclosed = bundle.resourceAcquired.filter((acq) => !bundle.resourceClosed.some((c) => c.fact.acquisition.commitId === acq.ref.commitId));
    assertStop(!this.activePreparations.has(executionKey(alloc)) && this.hasUnpublishedCustody(alloc) === null
      && bundle.preparationEntered.length === bundle.preparationLeft.length && unclosed.length === 0,
      'prepared-execution-stop.resource-unresolved', 'the prepared stop cannot settle while a preparation or Provider resource is unresolved',
      'close every acquired Provider resource before settling the admitted parent');
    const control = await this.admission.gateway.readControl({
      scope: alloc.scope, agentRuntimeId: alloc.runtimeId, harnessExecutionEpoch: alloc.executionEpoch,
    });
    assertStop(control.state === 'complete', 'prepared-execution-stop.control-unknown',
      `operation control coverage is unknown: ${control.state === 'complete' ? '' : control.reason}`,
      'complete the physical operation-control coverage before settling the admitted parent');
    const index = control.operations.findIndex((op) => sameScopedId(op.intent.operationId, alloc.operationId));
    assertStop(index >= 0, 'prepared-execution-stop.parent-missing',
      'the exact admitted parent is absent from operation control', 're-admit the parent through its actual owner before settling');
    assertStop(control.operations.length === 1, 'prepared-execution-stop.control-unbounded',
      'operation control coverage contains operations beyond the exact admitted parent',
      'settle child or additional operations through their own owners before the parent');
    const record = control.operations[index]!;
    const operationCommit = control.operationCommits[index]!;
    const registration = findRegistration(records, alloc);
    assertStop(registration !== null && sameRef(record.binding.admissionCommitRef, registration) && record.status === 'cancel_requested',
      'prepared-execution-stop.admission-mismatch', 'the parent must be cancellation-requested under its exact durable business registration',
      'request cancellation through the admitted parent Gateway before settlement');
    assertStop(record.binding.agentRuntimeId === alloc.runtimeId && record.binding.harnessExecutionEpoch === alloc.executionEpoch
      && sameScopedId(record.binding.parentOperationId, alloc.operationId) && sameScope(record.binding.scope, alloc.scope),
      'prepared-execution-stop.admission-mismatch', 'the operation-control binding does not match the retained admitted allocation',
      'repair the admission binding before settling the admitted parent');
    assertStop(record.executionEpoch === request.executionEpoch, 'prepared-execution-stop.stale-epoch',
      'the stop settlement epoch is not the current Gateway operation epoch', 'settle the admitted parent at its current operation epoch');
    assertStop(canonicalJsonStringify(record.intent) === canonicalJsonStringify(request.intent)
      && canonicalJsonStringify(record.registration) === canonicalJsonStringify(request.registration)
      && canonicalJsonStringify(record.route) === canonicalJsonStringify(request.route),
      'prepared-execution-stop.intent-mismatch', 'the stop settlement request does not match the durable admitted control',
      'settle only the exact durable admitted parent control');
    assertStop(request.owner === record.registration.owner, 'prepared-execution-stop.owner-mismatch',
      'the stop settlement owner does not match the admitted parent registration owner', 'settle with the exact registration owner');
    assertStop(canonicalJsonStringify(request.lease ?? null) === canonicalJsonStringify(record.lease ?? null),
      'prepared-execution-stop.lease-mismatch', 'the stop settlement lease does not match the admitted parent lease',
      'settle with the exact admitted lease or none');
    const activeBindings = await listTaskActiveTurnBindings({ journal: this.journal, scope: { organId: alloc.scope.organId, taskId: alloc.taskId } });
    const turn = activeBindings.find((entry) => activeTurnMatches(entry.binding, alloc));
    if (turn !== undefined) {
      decodeActiveTurnRecords(records, turn.binding.admittedTurn.turnId);
      throw stopError('prepared-execution-stop.turn-open', 'the admitted parent has an opened turn owned by another settlement path',
        'settle the opened turn through its actual initial-input or driver owner first');
    }
    return {
      receiptId: `prepared-stop-settle:${alloc.operationId.value}:${request.executionEpoch}`,
      operationId: request.intent.operationId, taskId: request.intent.taskId,
      executionEpoch: request.executionEpoch, owner: request.owner,
      ...(request.lease === undefined ? {} : { leaseId: request.lease.leaseId }),
      stopped: true, sideEffectState: 'none',
      evidenceRefs: [requested.ref, ...bundle.resourceClosed.map((e) => e.ref), control.coverageCommitRef, operationCommit]
        .map((ref) => evidenceFor(ref, alloc.scope)),
    };
  }

  async closeProvider(acquisition: JournalCommitRef): Promise<JournalCommitRef> {
    const records = await this.journal.replay();
    const acqRecord = records.find((r) => r.commitId === acquisition.commitId);
    assertStop(acqRecord !== undefined, 'prepared-execution-stop.acquisition-missing',
      'the Provider acquisition reference is absent from the Organ Journal', 'read the actual acquisition fact before closing its Provider resource');
    const acqEntry = factEntry(acqRecord);
    assertStop(acqEntry !== null && acqEntry.fact.kind === 'resource-acquired' && sameRef(acqEntry.ref, acquisition),
      'prepared-execution-stop.acquisition-mismatch', 'the Provider acquisition reference does not resolve to its exact acquisition fact',
      'read the actual acquisition fact before closing its Provider resource');
    const acquired = acqEntry as FactEntry<Extract<PreparedExecutionStopFact, { readonly kind: 'resource-acquired' }>>;
    const prepRecord = records.find((r) => r.commitId === acquired.fact.resource.preparation.commitId);
    const prepEntry = prepRecord === undefined ? null : factEntry(prepRecord);
    assertStop(prepEntry !== null && prepEntry.fact.kind === 'preparation-entered' && sameRef(prepEntry.ref, acquired.fact.resource.preparation),
      'prepared-execution-stop.preparation-mismatch', 'the Provider acquisition does not reference its exact preparation entry',
      'reconcile the acquisition and preparation records before closing');
    const prepared = prepEntry as FactEntry<Extract<PreparedExecutionStopFact, { readonly kind: 'preparation-entered' }>>;
    return await runExclusive(this.gates, executionKey(prepared.fact.allocation), async () => {
      const existing = this.readClosedReceipt(await this.journal.replay(), acquisition);
      if (existing !== null) {
        const entries = (await this.journal.replay()).map(factEntry).filter((e): e is FactEntry => e !== null);
        return byFactKind(entries, 'resource-closed', (f) => f.acquisition.commitId === acquisition.commitId)[0]!.ref;
      }
      const custody = this.liveCustody.get(acquisition.commitId);
      assertStop(custody !== undefined, 'prepared-execution-stop.close-unresolved',
        'the live Provider composition is not owned by this producer instance',
        'join the original preparation owner or retain the unresolved resource responsibility');
      custody.acquisition ??= acquisition;
      const receipt = await this.closePhysical(custody);
      const commitId = commitIdFor(prepared.fact.allocation, `resource-closed:${acquisition.commitId}`);
      const ref = await this.journal.transaction(
        ({ records: current }) => {
          const closed = current.map(factEntry).find((e) => e?.fact.kind === 'resource-closed' && e.ref.commitId === commitId);
          return closed != null ? { kind: 'existing' as const, ref: closed.ref } : { kind: 'append' as const, commitId };
        },
        async (plan, append) => plan.kind === 'existing' ? plan.ref : commitRef(await append({
          commitId: plan.commitId, kind: 'event', scope: prepared.fact.allocation.scope,
          payload: { kind: PAYLOAD_KIND, fact: { kind: 'resource-closed', acquisition, receipt } satisfies PreparedExecutionStopFact },
        })),
      );
      this.liveCustody.delete(acquisition.commitId);
      return ref;
    });
  }

  async closePreparationProvider(
    lease: PreparedExecutionStopPreparationLease, composition: AgentProviderComposition,
  ): Promise<ProviderCloseResult> {
    const acquisitionCommitId = commitIdFor(lease.allocation, `resource-acquired:${composition.binding.bindingId}`);
    const custody = this.liveCustody.get(acquisitionCommitId);
    assertStop(custody === undefined || (custody.composition === composition && custody.lease === lease),
      'prepared-execution-stop.custody-conflict', 'a different Provider composition retains this acquisition identity',
      'resolve the retained resource through its actual owner before closing');
    const acqRecord = (await this.journal.replay()).find((r) => r.commitId === acquisitionCommitId);
    assertStop(acqRecord !== undefined, 'prepared-execution-stop.acquisition-missing',
      'the preparation has no committed Provider acquisition to close', 'retain the actual Provider custody until its acquisition fact is durable');
    const acquisition = commitRef(acqRecord);
    await this.closeProvider(acquisition);
    const receipt = this.readClosedReceipt(await this.journal.replay(), acquisition);
    assertStop(receipt !== null, 'prepared-execution-stop.close-missing',
      'the Provider close did not commit its durable closed receipt', 'recover the Organ Journal and read the actual closure before returning');
    return receipt;
  }

  async closeRetainedTransientRetryProvider(allocation: RuntimeExecutionAllocation): Promise<ProviderCloseResult> {
    readPreparedExecutionInput(this.taskJournal, allocation);
    const entries = (await this.journal.replay()).map(factEntry).filter((e): e is FactEntry => e !== null);
    const preparations = byFactKind(entries, 'preparation-entered', (f) => sameAllocation(f.allocation, allocation));
    assertStop(preparations.length > 0, 'prepared-execution-stop.close-unresolved',
      'the cold stop has no durable preparation entry for its exact allocation', 'retain the original Provider close obligation and recover its actual owner');
    assertStop(preparations.length === 1, 'prepared-execution-stop.preparation-conflict',
      'the Organ Journal contains more than one preparation for the cold stop allocation', 'reconcile the duplicate preparation before closing the original Provider');
    const acquisitions = byFactKind(entries, 'resource-acquired', (f) => sameRef(f.resource.preparation, preparations[0]!.ref));
    assertStop(acquisitions.length > 0, 'prepared-execution-stop.close-unresolved',
      'the cold stop preparation has no durable Provider acquisition', 'retain the Provider close obligation until its original binding is durable');
    assertStop(acquisitions.length === 1, 'prepared-execution-stop.acquisition-conflict',
      'the cold stop preparation owns more than one Provider acquisition', 'reconcile each original binding through its actual resource owner');
    const acquisition = acquisitions[0]!;
    let receipt = this.readClosedReceipt(await this.journal.replay(), acquisition.ref);
    if (receipt === null) {
      const custody = this.liveCustody.get(acquisition.ref.commitId);
      assertStop(custody === undefined || (sameAllocation(custody.lease.allocation, allocation)
        && canonicalJsonStringify(custody.composition.binding) === canonicalJsonStringify(acquisition.fact.resource.binding)),
        'prepared-execution-stop.custody-conflict', 'the retained live composition does not match the original cold-stop binding',
        'close only the actual original binding through its live owner');
      await this.closeProvider(acquisition.ref);
      receipt = this.readClosedReceipt(await this.journal.replay(), acquisition.ref);
    }
    assertStop(receipt !== null, 'prepared-execution-stop.close-missing',
      'the cold stop has no durable closure for its original Provider acquisition', 'retain the Provider close obligation and recover the actual closure');
    return receipt;
  }

  private async finishPreparation(lease: PreparedExecutionStopPreparationLease, outcome: 'failed' | 'prepared'): Promise<unknown | null> {
    if (this.hasUnpublishedCustody(lease.allocation) !== null) {
      return stopError('prepared-execution-stop.custody-unresolved',
        'the preparation retains an unpublished Provider resource and cannot commit preparation-left',
        'recover the retained custody through its actual owner before finishing the preparation');
    }
    try {
      const ownership = this.assertLease(lease, false);
      await runExclusive(this.gates, ownership.executionKey, async () => {
        await this.commitLeft(lease, outcome);
        this.activePreparations.delete(ownership.executionKey);
        leaseOwnership.delete(lease);
      });
      return null;
    } catch (error) {
      return error;
    }
  }

  private async resolveOwners(allocation: RuntimeExecutionAllocation, records: readonly JournalRecord[]): Promise<OwnerRefs> {
    const registration = findRegistration(records, allocation);
    let coverage: JournalCommitRef | null = null;
    let parent: JournalCommitRef | null = null;
    const control = await this.admission.gateway.readControl({
      scope: allocation.scope, agentRuntimeId: allocation.runtimeId, harnessExecutionEpoch: allocation.executionEpoch,
    });
    if (control.state === 'complete') {
      coverage = control.coverageCommitRef;
      const index = control.operations.findIndex((op) => sameScopedId(op.intent.operationId, allocation.operationId));
      if (index >= 0) {
        const op = control.operations[index]!;
        assertStop(op.binding.agentRuntimeId === allocation.runtimeId && op.binding.harnessExecutionEpoch === allocation.executionEpoch
          && sameScopedId(op.binding.parentOperationId, allocation.operationId),
          'prepared-execution-stop.admission-mismatch', 'the operation-control binding does not match the retained execution allocation',
          'repair the admission binding before settling the prepared execution');
        parent = control.operationCommits[index] ?? null;
      }
    }
    const activeBindings = await listTaskActiveTurnBindings({ journal: this.journal, scope: { organId: allocation.scope.organId, taskId: allocation.taskId } });
    const binding = activeBindings.find((entry) => activeTurnMatches(entry.binding, allocation));
    const turnBinding = binding?.commitRef ?? null;
    const initialInputRecord = binding === undefined ? undefined : records.find((c) => c.commitId === activeTurnCommitId(binding.binding.admittedTurn.turnId, 'initial-input'));
    return { registration, coverage, parent, turnBinding, initialInput: initialInputRecord === undefined ? null : commitRef(initialInputRecord) };
  }
}

