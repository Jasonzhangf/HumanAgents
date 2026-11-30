import {
  assertSameScope,
  canonicalJsonStringify,
  scopeContains,
  validateTaskIdentityScope,
} from '../../../contracts/src/index.js';
import type {
  AcceptedChildDelivery,
  ActiveTurnBinding,
  ChildInvocationRecord,
  ScopeRef,
  TaskIdentityScope,
} from '../../../contracts/src/index.js';
import type { JournalCommitRef } from '../../../contracts/src/i2-history.js';
import {
  activeTurnCommitId,
  type ActiveTurnJournalAppendRequest,
  type ActiveTurnJournalPort,
  type ActiveTurnJournalRecord,
} from '../../../runtime/src/context/active-turn-journal.js';
import { ActiveTurnContext } from '../../../runtime/src/context/active-turn-context.js';
import { JournalCommitConflictError, JournalIntegrityError, JsonlOrganJournal, type JournalRecord } from './index.js';
import { readTaskBusinessRegistration } from './task-grants.js';

/**
 * Turn-bound typed codec for the Runtime-owned active turn over the existing
 * authoritative Organ Journal. One port instance serves exactly one admitted
 * turn, and it is created only after that turn is admitted.
 *
 * The Organ Journal is a shared chain: checkpoint, public output, operation
 * completion and recovery-assets phase records live in the same file. The codec
 * verifies that chain and decodes only its own tagged records, leaving every
 * other record kind to its owner.
 *
 * The Journal payload is only the encoding carrier; the logical facts stay
 * typed, are keyed by the existing Runtime commit id, and are replayed with
 * integrity validation. The Organ Journal remains the authority and its commit
 * digests remain the tamper boundary. There is no second state store.
 */

const ACTIVE_TURN_PAYLOAD_TYPE = 'active-turn.record';
const ACTIVE_TURN_COMMIT_PREFIX = 'active-turn:';
const ACTIVE_TURN_BINDING_DISCRIMINATOR = 'binding-opened';
const ACTIVE_TURN_KINDS: readonly ActiveTurnJournalRecord['kind'][] = [
  'binding-opened', 'initial-input', 'request', 'accepted-fact', 'child-invocation', 'child-delivery',
];

type ActiveTurnJournalPayload = {
  readonly type: typeof ACTIVE_TURN_PAYLOAD_TYPE;
  readonly record: ActiveTurnJournalRecord;
};

interface ValidatedRecord {
  readonly record: ActiveTurnJournalRecord;
  readonly turnId: string;
  readonly scope: ScopeRef;
}

function nonEmpty(value: unknown, label: string): string {
  if (typeof value !== 'string' || value.trim() === '') throw new JournalIntegrityError(`${label} is required`);
  return value;
}

function assertTurnScope(scope: ScopeRef, binding: { readonly scope: ScopeRef }, label: string): void {
  try {
    assertSameScope(scope, binding.scope);
  } catch (error) {
    throw new JournalIntegrityError(`${label} scope does not match its active turn binding`, { cause: error });
  }
}

function turnIdFromCommitId(commitId: string, discriminator: string, admittedTurnId: string): string {
  const suffix = `:${discriminator}`;
  if (!commitId.startsWith(ACTIVE_TURN_COMMIT_PREFIX) || !commitId.endsWith(suffix)) {
    throw new JournalIntegrityError('active turn commit id does not match its record identity');
  }
  const turnId = commitId.slice(ACTIVE_TURN_COMMIT_PREFIX.length, commitId.length - suffix.length);
  if (turnId === '') throw new JournalIntegrityError('active turn commit id does not carry a turn id');
  if (turnId !== admittedTurnId) {
    throw new JournalIntegrityError(`active turn commit id does not belong to the admitted turn ${admittedTurnId}`);
  }
  return turnId;
}

/** The turn a binding-opened commit id names, or null when it names nothing. */
function bindingOpenedTurnId(commitId: string): string | null {
  const suffix = `:${ACTIVE_TURN_BINDING_DISCRIMINATOR}`;
  if (!commitId.startsWith(ACTIVE_TURN_COMMIT_PREFIX) || !commitId.endsWith(suffix)) return null;
  const turnId = commitId.slice(ACTIVE_TURN_COMMIT_PREFIX.length, commitId.length - suffix.length);
  return turnId === '' ? null : turnId;
}

function payloadOf(record: JournalRecord): ActiveTurnJournalRecord {
  if (record.kind !== 'event') throw new JournalIntegrityError('active turn journal record must be an event');
  const payload = record.payload;
  if (payload === undefined
    || payload.type !== ACTIVE_TURN_PAYLOAD_TYPE
    || typeof payload.record !== 'object'
    || payload.record === null
    || Array.isArray(payload.record)) {
    throw new JournalIntegrityError('active turn journal record has no active-turn payload');
  }
  return payload.record as unknown as ActiveTurnJournalRecord;
}

function isActiveTurnCarrier(
  record: JournalRecord,
): record is ActiveTurnCarrierRecord {
  return record.kind === 'event'
    && record.payload?.type === ACTIVE_TURN_PAYLOAD_TYPE
    && typeof record.commitId === 'string'
    && record.commitId.trim() !== '';
}

type ActiveTurnCarrierRecord = JournalRecord & {
  readonly kind: 'event';
  readonly commitId: string;
  readonly payload: Record<string, unknown>;
};

function assertOwnedKind(kind: string): asserts kind is ActiveTurnJournalRecord['kind'] {
  if (!ACTIVE_TURN_KINDS.includes(kind as ActiveTurnJournalRecord['kind'])) {
    throw new JournalIntegrityError(`active turn record kind is not owned by this codec: ${kind}`);
  }
}

function isBoundTurnCarrier(record: ActiveTurnCarrierRecord, admittedTurnId: string): boolean {
  return record.commitId.startsWith(`${ACTIVE_TURN_COMMIT_PREFIX}${admittedTurnId}:`);
}

function bindingOfRecord(record: ActiveTurnJournalRecord, admittedTurnId: string): ActiveTurnBinding {
  if (record.kind !== 'binding-opened') throw new JournalIntegrityError('active turn binding record is required');
  if (record.binding.admittedTurn.turnId !== admittedTurnId) {
    throw new JournalIntegrityError(`active turn binding does not belong to the admitted turn ${admittedTurnId}`);
  }
  return record.binding;
}

/**
 * One child-invocation snapshot names its transition through the typed decision
 * fields it carries, never through a single field-presence precedence. A
 * selection snapshot may retain the already committed post-review association,
 * and a review-checkpoint snapshot may still carry no selection, so the exact
 * permitted commit id is a bounded set. The commit id itself is validated
 * against that set instead of inferring the transition from key text.
 */
type InvocationTransition = 'invocation' | 'adopted' | 'not-selected' | 'review-checkpoint';

function permittedInvocationTransitions(
  record: ChildInvocationRecord,
): readonly { readonly transition: InvocationTransition; readonly discriminator: string }[] {
  const adopted = record.adoptedResultSeq !== undefined;
  const notSelected = record.notSelectedResultSeq !== undefined;
  const permitted: { transition: InvocationTransition; discriminator: string }[] = [];
  if (adopted && !notSelected) permitted.push({ transition: 'adopted', discriminator: `adopted:${record.invocationId}` });
  if (notSelected && !adopted) permitted.push({ transition: 'not-selected', discriminator: `not-selected:${record.invocationId}` });
  if (record.postReviewCheckpointRef !== undefined) {
    permitted.push({ transition: 'review-checkpoint', discriminator: `review-checkpoint:${record.invocationId}` });
  }
  if (!adopted && !notSelected && record.postReviewCheckpointRef === undefined) {
    permitted.push({ transition: 'invocation', discriminator: `invocation:${record.invocationId}` });
  }
  return permitted;
}

/**
 * Fold of the child facts retained before one child-invocation snapshot. The
 * latest snapshot per invocation carries every committed decision; the delivery
 * map carries each invocation's exact durable return.
 */
interface ChildInvocationFold {
  readonly latest: Map<string, ChildInvocationRecord>;
  readonly deliveries: Map<string, AcceptedChildDelivery>;
}

function emptyChildInvocationFold(): ChildInvocationFold {
  return { latest: new Map(), deliveries: new Map() };
}

/**
 * Validate one child-invocation snapshot against its exact permitted transition
 * identity and the retained preceding facts. The commit id must name one of the
 * transitions the typed decision fields permit. The snapshot must keep its
 * opening binding and every committed decision, and adoption, non-selection and
 * the post-review association each require their matching durable return.
 */
function validateChildInvocationTransition(
  commitId: string,
  record: ChildInvocationRecord,
  commitIdFor: (discriminator: string) => string,
  fold: ChildInvocationFold,
): void {
  const matched = permittedInvocationTransitions(record)
    .find((candidate) => commitIdFor(candidate.discriminator) === commitId);
  if (matched === undefined) {
    throw new JournalIntegrityError('active turn child invocation commit id does not match its decision');
  }
  const { transition } = matched;
  const prior = fold.latest.get(record.invocationId);
  if (transition === 'invocation') {
    if (prior !== undefined) {
      // The same-key exact retry reuses the committed opening snapshot.
      if (canonicalJsonStringify(prior) === canonicalJsonStringify(record)) return;
      throw new JournalIntegrityError(`active turn child invocation ${record.invocationId} is already opened`);
    }
    fold.latest.set(record.invocationId, record);
    return;
  }
  if (prior === undefined) {
    throw new JournalIntegrityError(`active turn child invocation ${record.invocationId} transition requires its opening record`);
  }
  if (canonicalJsonStringify(prior.binding) !== canonicalJsonStringify(record.binding)) {
    throw new JournalIntegrityError(`active turn child invocation ${record.invocationId} cannot change its binding`);
  }
  if (prior.adoptedResultSeq !== undefined && record.adoptedResultSeq !== prior.adoptedResultSeq) {
    throw new JournalIntegrityError(`active turn child invocation ${record.invocationId} cannot change its adopted decision`);
  }
  if (prior.notSelectedResultSeq !== undefined && record.notSelectedResultSeq !== prior.notSelectedResultSeq) {
    throw new JournalIntegrityError(`active turn child invocation ${record.invocationId} cannot change its non-selection decision`);
  }
  if (prior.postReviewCheckpointRef !== undefined && record.postReviewCheckpointRef !== prior.postReviewCheckpointRef) {
    throw new JournalIntegrityError(`active turn child invocation ${record.invocationId} cannot change its post-review association`);
  }
  const delivery = fold.deliveries.get(record.invocationId);
  if (transition === 'adopted') {
    if (prior.notSelectedResultSeq !== undefined) {
      throw new JournalIntegrityError(`active turn child invocation ${record.invocationId} cannot adopt after a non-selection`);
    }
    if (delivery === undefined || delivery.seq !== record.adoptedResultSeq) {
      throw new JournalIntegrityError(`active turn child invocation ${record.invocationId} adoption requires its retained delivery`);
    }
  }
  if (transition === 'not-selected') {
    if (prior.adoptedResultSeq !== undefined) {
      throw new JournalIntegrityError(`active turn child invocation ${record.invocationId} cannot not-select after an adoption`);
    }
    if (delivery === undefined || delivery.seq !== record.notSelectedResultSeq) {
      throw new JournalIntegrityError(`active turn child invocation ${record.invocationId} non-selection requires its retained delivery`);
    }
  }
  if (transition === 'review-checkpoint' && (delivery === undefined || delivery.kind !== 'review')) {
    throw new JournalIntegrityError(`active turn child invocation ${record.invocationId} post-review checkpoint requires its retained review return`);
  }
  fold.latest.set(record.invocationId, record);
}

function validateSharedRecordIdentity(
  commitId: string,
  typed: Exclude<ActiveTurnJournalRecord, { readonly kind: 'binding-opened' | 'initial-input' }>,
  ownerLabel: string,
  binding: { readonly scope: ScopeRef; readonly execution: { readonly runtimeId: string; readonly executionEpoch: number } },
  fold: ChildInvocationFold,
  commitIdFor: (discriminator: string) => string,
  checkCommitId: (commitId: string, discriminator: string) => void,
): void {
  if (typed.kind === 'request') {
    checkCommitId(commitId, `request:${typed.record.request.requestId}:${typed.record.phase}`);
    assertTurnScope(typed.record.scope, binding, `${ownerLabel} request`);
  } else if (typed.kind === 'accepted-fact') {
    checkCommitId(commitId, `fact:${typed.entry.envelope.request.requestId}:${typed.entry.envelope.producerSeq}`);
    assertTurnScope(typed.entry.envelope.scope, binding, `${ownerLabel} accepted fact`);
    if (typed.entry.envelope.execution.runtimeId !== binding.execution.runtimeId
      || typed.entry.envelope.execution.executionEpoch !== binding.execution.executionEpoch) {
      throw new JournalIntegrityError(`${ownerLabel} accepted fact execution does not match its binding`);
    }
  } else if (typed.kind === 'child-invocation') {
    validateChildInvocationTransition(commitId, typed.record, commitIdFor, fold);
  } else {
    fold.deliveries.set(typed.entry.invocationId, typed.entry);
    checkCommitId(commitId, `delivery:${typed.entry.invocationId}`);
  }
}

function validateRecordIdentity(
  commitId: string,
  typed: ActiveTurnJournalRecord,
  admittedTurnId: string,
  binding: ActiveTurnBinding,
  fold: ChildInvocationFold,
): ValidatedRecord {
  if (typed.kind === 'binding-opened') {
    turnIdFromCommitId(commitId, 'binding-opened', admittedTurnId);
    return { record: typed, turnId: admittedTurnId, scope: bindingOfRecord(typed, admittedTurnId).scope };
  }
  if (typed.kind === 'initial-input') {
    const turnId = turnIdFromCommitId(commitId, 'initial-input', admittedTurnId);
    assertTurnScope(typed.content.ref.scope, binding, 'active turn initial input');
    return { record: typed, turnId, scope: binding.scope };
  }
  validateSharedRecordIdentity(
    commitId, typed, 'active turn', binding, fold,
    (d) => activeTurnCommitId(admittedTurnId, d),
    (cid, d) => { turnIdFromCommitId(cid, d, admittedTurnId); },
  );
  return { record: typed, turnId: admittedTurnId, scope: binding.scope };
}

interface ValidatedRecords {
  readonly records: ActiveTurnJournalRecord[];
  /** Child facts retained after the last validated record, for the next append. */
  readonly fold: ChildInvocationFold;
}

function validateRecords(
  records: readonly JournalRecord[],
  admittedTurnId: string,
  binding: ActiveTurnBinding,
): ValidatedRecords {
  const owned: ActiveTurnJournalRecord[] = [];
  const fold = emptyChildInvocationFold();
  for (const record of records) {
    if (!isActiveTurnCarrier(record) || !isBoundTurnCarrier(record, admittedTurnId)) continue;
    const typed = payloadOf(record);
    assertOwnedKind(typed.kind);
    const validated = validateRecordIdentity(record.commitId, typed, admittedTurnId, binding, fold);
    owned.push(validated.record);
  }
  return { records: owned, fold };
}

/**
 * The bound turn's binding is the only one this port needs. Other turns'
 * bindings belong to their own ports, so they are left untouched here.
 */
function bindingOf(records: readonly JournalRecord[], admittedTurnId: string): ActiveTurnBinding {
  const expectedCommitId = activeTurnCommitId(admittedTurnId, ACTIVE_TURN_BINDING_DISCRIMINATOR);
  let found: ActiveTurnBinding | undefined;
  for (const record of records) {
    if (!isActiveTurnCarrier(record)) continue;
    if (record.commitId !== expectedCommitId) continue;
    const typed = payloadOf(record);
    if (typed.kind !== 'binding-opened') throw new JournalIntegrityError('active turn binding commit id does not match its record');
    if (found) throw new JournalIntegrityError(`duplicate active turn binding: ${admittedTurnId}`);
    found = bindingOfRecord(typed, admittedTurnId);
  }
  if (!found) throw new JournalIntegrityError(`active turn binding is not committed: ${admittedTurnId}`);
  return found;
}

/** The physical receipt of one committed binding-opened record. */
function taskBindingCommitRef(record: ActiveTurnCarrierRecord): JournalCommitRef {
  return { commitId: record.commitId, journalSeq: record.seq, recordDigest: record.recordDigest };
}

export interface JsonlActiveTurnJournalOptions {
  readonly filePath?: string;
  /** Actual shared Organ Journal object; preferred over a second path handle. */
  readonly journal?: JsonlOrganJournal;
  readonly turnId: string;
}

/**
 * Pure decoder over supplied, already-verified records for one admitted turn.
 * It selects only its own payload kind, derives the binding from the committed
 * record, and never locks, replays or awaits a producer.
 */
export function decodeActiveTurnRecords(
  records: readonly JournalRecord[],
  admittedTurnId: string,
): readonly ActiveTurnJournalRecord[] {
  return validateRecords(records, admittedTurnId, bindingOf(records, admittedTurnId)).records;
}

/**
 * The physical commit receipts of one already-admitted turn, selected from
 * records the caller already decoded and verified for that turn. It reads only
 * the bound turn's committed envelopes, so every returned reference comes from
 * an actual record and never from a derived string.
 */
export function selectActiveTurnCommitRefs(
  records: readonly JournalRecord[],
  admittedTurnId: string,
): readonly JournalCommitRef[] {
  const turnId = nonEmpty(admittedTurnId, 'active turn commit refs turnId');
  const refs: JournalCommitRef[] = [];
  for (const record of records) {
    if (!isActiveTurnCarrier(record) || !isBoundTurnCarrier(record, turnId)) continue;
    refs.push(taskBindingCommitRef(record));
  }
  return refs;
}

export type TaskActiveTurnBindingEntry = {
  readonly binding: ActiveTurnBinding;
  readonly commitRef: JournalCommitRef;
};

/**
 * Task-scoped enumeration over the same verified Organ Journal. It reads the
 * codec's own committed binding-opened carriers without naming one turn, and
 * it never appends or prepares a capture.
 */
export async function listTaskActiveTurnBindings(input: {
  readonly journal: Pick<JsonlOrganJournal, 'replay'>;
  readonly scope: TaskIdentityScope;
}): Promise<readonly TaskActiveTurnBindingEntry[]> {
  validateTaskIdentityScope(input.scope);
  const committed = await input.journal.replay();
  const bindings: TaskActiveTurnBindingEntry[] = [];
  for (const record of committed) {
    if (!isActiveTurnCarrier(record)) continue;
    const typed = payloadOf(record);
    if (typed.kind !== 'binding-opened') continue;
    const turnId = bindingOpenedTurnId(record.commitId);
    if (turnId === null) {
      throw new JournalIntegrityError('active turn binding commit id does not match its record');
    }
    const binding = bindingOfRecord(typed, turnId);
    if (!scopeContains(input.scope, binding.scope)) continue;
    bindings.push({ binding, commitRef: taskBindingCommitRef(record) });
  }
  return bindings;
}

/**
 * One instance per admitted turn over the shared Organ Journal. `turnId` is
 * required because two independent turns may share one journal file, and a
 * file-wide replay would hand one turn the initial input or raw facts of
 * another. There is deliberately no latest or default turn fallback.
 */
export class JsonlActiveTurnJournal implements ActiveTurnJournalPort {
  private readonly journal: JsonlOrganJournal;
  private readonly turnId: string;

  constructor(input: JsonlActiveTurnJournalOptions) {
    this.turnId = nonEmpty(input.turnId, 'active turn journal turnId');
    if (input.journal !== undefined) {
      this.journal = input.journal;
    } else {
      if (input.filePath === undefined || !input.filePath.trim()) {
        throw new JournalIntegrityError('active turn journal requires a path or shared journal');
      }
      this.journal = new JsonlOrganJournal(input.filePath);
    }
  }

  async append(input: ActiveTurnJournalAppendRequest): Promise<void> {
    if (!input.commitId.trim()) throw new JournalIntegrityError('active turn append commit id is required');
    const record = input.record;
    assertOwnedKind(record.kind);
    await this.journal.transaction(
      ({ records }) => {
        const existing = records.find((candidate) => candidate.commitId === input.commitId);
        if (existing !== undefined) {
          // Exact old-commit retry wins over the retirement fence: a late writer
          // may re-commit its own committed identity but may never append a new one.
          if (!isActiveTurnCarrier(existing)) throw new JournalCommitConflictError(input.commitId, existing);
          const stored = payloadOf(existing);
          if (canonicalJsonStringify(stored) !== canonicalJsonStringify(record)) {
            throw new JournalCommitConflictError(input.commitId, existing);
          }
          return { kind: 'existing' as const };
        }
        const binding = record.kind === 'binding-opened'
          ? bindingOfRecord(record, this.turnId)
          : bindingOf(records, this.turnId);
        const { fold } = validateRecords(records, this.turnId, binding);
        const validated = validateRecordIdentity(input.commitId, record, this.turnId, binding, fold);
        return { kind: 'append' as const, scope: validated.scope };
      },
      async (plan, append) => {
        if (plan.kind === 'existing') return;
        const payload: ActiveTurnJournalPayload = { type: ACTIVE_TURN_PAYLOAD_TYPE, record };
        await append({
          commitId: input.commitId,
          kind: 'event',
          scope: plan.scope,
          payload,
        });
      },
    );
  }

  async replay(): Promise<readonly ActiveTurnJournalRecord[]> {
    const records = await this.journal.replay();
    return validateRecords(records, this.turnId, bindingOf(records, this.turnId)).records;
  }

  /**
   * Task-scoped enumeration over the same verified Organ Journal. It reads the
   * codec's own committed binding-opened carriers without limiting this port
   * instance to one turn, and it never appends or prepares a capture.
   */
  listTaskBindings(scope: TaskIdentityScope): Promise<readonly TaskActiveTurnBindingEntry[]> {
    return listTaskActiveTurnBindings({ journal: this.journal, scope });
  }
}

export function createJsonlActiveTurnJournal(input: JsonlActiveTurnJournalOptions): ActiveTurnJournalPort {
  return new JsonlActiveTurnJournal(input);
}
