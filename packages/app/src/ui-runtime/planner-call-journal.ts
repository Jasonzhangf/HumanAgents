import {
  JournalCommitConflictError,
  JournalIntegrityError,
  type JournalRecord,
  type JsonlOrganJournal,
} from '../../../adapters/jsonl/src/index.js';
import { OrganJournalTable } from '../../../adapters/jsonl/src/table.js';
import {
  canonicalJsonStringify,
  validateTaskIdentityRecord,
  type JournalCommitRef,
  type ScopeRef,
} from '../../../contracts/src/index.js';
import type {
  ClosedTurnPlannerCallCommittedRecord,
  ClosedTurnPlannerCallInvocationRecord,
  ClosedTurnPlannerCallJournalPort,
  ClosedTurnPlannerCallPreparationRecord,
  ClosedTurnPlannerCallRecord,
  ClosedTurnPlannerCallReturnRecord,
  ClosedTurnPlannerCallStage,
} from '../../../runtime/src/orchestration/closed-turn-planner-call.js';

/**
 * App-owned serialization for the Runtime closed-turn Planner call records.
 *
 * The Runtime owner defines the typed preparation/invocation/return records and
 * keeps them as control truth in the existing Organ Journal. This codec is the
 * only place that turns those records into a Journal payload and back. It adds
 * no second store, no business metadata and no UI event log.
 */
export const CLOSED_TURN_PLANNER_CALL_PAYLOAD = 'closed-turn-planner-call';
export const CLOSED_TURN_PLANNER_CALL_SCHEMA_VERSION = 1;

interface ClosedTurnPlannerCallPayload {
  readonly type: typeof CLOSED_TURN_PLANNER_CALL_PAYLOAD;
  readonly schemaVersion: typeof CLOSED_TURN_PLANNER_CALL_SCHEMA_VERSION;
  readonly record: ClosedTurnPlannerCallRecord;
}

const STAGE_ORDER: Readonly<Record<ClosedTurnPlannerCallStage, number>> = {
  prepared: 0,
  invoked: 1,
  returned: 2,
};

export interface ClosedTurnPlannerCallCommittedStage<
  TRecord extends ClosedTurnPlannerCallRecord = ClosedTurnPlannerCallRecord,
> {
  readonly record: TRecord;
  readonly commitRef: JournalCommitRef;
}

/** All committed stages of one Planner duty, with each stage's real commit receipt. */
export interface ClosedTurnPlannerCallTaskDutyRead {
  readonly dutyKey: string;
  readonly prepared: ClosedTurnPlannerCallCommittedStage<ClosedTurnPlannerCallPreparationRecord>;
  readonly invoked?: ClosedTurnPlannerCallCommittedStage<ClosedTurnPlannerCallInvocationRecord>;
  readonly returned?: ClosedTurnPlannerCallCommittedStage<ClosedTurnPlannerCallReturnRecord>;
}

export interface ClosedTurnPlannerCallJournalReader extends ClosedTurnPlannerCallJournalPort {
  readTaskDuties(scope: ScopeRef): Promise<readonly ClosedTurnPlannerCallTaskDutyRead[]>;
}

function nonEmpty(value: unknown, label: string): asserts value is string {
  if (typeof value !== 'string' || value.trim().length === 0) {
    throw new JournalIntegrityError(`${label} must be a non-empty string`);
  }
}

function receipt(record: JournalRecord): JournalCommitRef {
  if (record.commitId === undefined) {
    throw new JournalIntegrityError('closed-turn planner call record has no commit identity');
  }
  return { commitId: record.commitId, journalSeq: record.seq, recordDigest: record.recordDigest };
}

/** Product task identity ignores cycle/operation detail; the duty key carries the rest. */
function inTask(recordScope: ScopeRef, filter: ScopeRef): boolean {
  return recordScope.organId.value === filter.organId.value
    && recordScope.taskId?.value !== undefined
    && recordScope.taskId.value === filter.taskId?.value;
}

function readPayload(record: JournalRecord): ClosedTurnPlannerCallPayload | undefined {
  if (record.kind !== 'event') return undefined;
  const payload = record.payload;
  if (!payload || payload.type !== CLOSED_TURN_PLANNER_CALL_PAYLOAD) return undefined;
  return payload as unknown as ClosedTurnPlannerCallPayload;
}

function stageOf(record: ClosedTurnPlannerCallRecord): ClosedTurnPlannerCallStage {
  return record.stage;
}

function assertRecord(record: ClosedTurnPlannerCallRecord): void {
  if ((record as { kind?: string } | undefined)?.kind === 'initial-task-planner-call') {
    throw new JournalIntegrityError('unsupported abandoned initial-task-planner-call duty; reconcile its owner without rewriting history');
  }
  if (!record || typeof record !== 'object'
    || record.kind !== 'closed-turn-planner-call') {
    throw new JournalIntegrityError('closed-turn planner call record has an unknown kind');
  }
  if (record.stage !== 'prepared' && record.stage !== 'invoked' && record.stage !== 'returned') {
    throw new JournalIntegrityError('closed-turn planner call record has an unknown stage');
  }
  nonEmpty(record.duty?.dutyKey, 'closed-turn planner call duty key');
  nonEmpty(record.duty?.inputDigest, 'closed-turn planner call input digest');
  nonEmpty(record.invocationId, 'closed-turn planner call invocation id');
  if (record.duty.scope.taskId === undefined || record.duty.scope.organId.value.trim().length === 0) {
    throw new JournalIntegrityError('closed-turn planner call duty requires an organ/task scope');
  }
  if (record.duty.taskId.value !== record.duty.scope.taskId.value) {
    throw new JournalIntegrityError('closed-turn planner call duty task does not match its scope');
  }
  nonEmpty(record.duty.closureRef, 'closed-turn planner closure reference');
  if (record.duty.predecessorRevisionId === null) {
    validateTaskIdentityRecord(record.duty.identity);
    if (record.duty.identity.scope.taskId.value !== record.duty.taskId.value
      || record.duty.identity.scope.organId.value !== record.duty.scope.organId.value) {
      throw new JournalIntegrityError('first closed Planner identity does not match its duty');
    }
  } else {
    nonEmpty(record.duty.predecessorRevisionId, 'closed-turn planner predecessor revision');
  }
  if (record.stage === 'returned' && !['continue', 'complete', 'failed'].includes(record.decision)) {
    throw new JournalIntegrityError('closed-turn Planner return requires an alignment decision');
  }
}

function sameRecord(left: ClosedTurnPlannerCallRecord, right: ClosedTurnPlannerCallRecord): boolean {
  return canonicalJsonStringify(left as unknown) === canonicalJsonStringify(right as unknown);
}

function commitIdFor(dutyKey: string, stage: ClosedTurnPlannerCallStage): string {
  return `closed-turn-planner-call:${dutyKey}:${stage}`;
}

function matchingRecords(records: readonly JournalRecord[], scope: ScopeRef, dutyKey: string): readonly JournalRecord[] {
  return records.filter((record) => {
    if (!inTask(record.scope, scope)) return false;
    const payload = readPayload(record);
    if (!payload) return false;
    assertRecord(payload.record);
    return payload.record.duty.dutyKey === dutyKey;
  });
}

function assertSingleDuty(records: readonly JournalRecord[], dutyKey: string): void {
  const digests = new Set<string>();
  for (const record of records) {
    const payload = readPayload(record);
    if (!payload) continue;
    digests.add(payload.record.duty.inputDigest);
  }
  if (digests.size > 1) {
    throw new JournalIntegrityError(`closed-turn planner call duty ${dutyKey} has conflicting input digests`);
  }
}

function furthest(records: readonly JournalRecord[]): JournalRecord {
  let selected: JournalRecord | undefined;
  let selectedOrder = -1;
  for (const record of records) {
    const payload = readPayload(record);
    if (!payload) continue;
    const order = STAGE_ORDER[stageOf(payload.record)];
    if (order === selectedOrder) {
      throw new JournalIntegrityError('closed-turn planner call duty has duplicate committed stages');
    }
    if (order > selectedOrder) {
      selected = record;
      selectedOrder = order;
    }
  }
  if (!selected) throw new JournalIntegrityError('closed-turn planner call duty has no committed stage');
  return selected;
}

interface ClosedTurnPlannerCallStageSlots {
  readonly prepared?: ClosedTurnPlannerCallCommittedStage<ClosedTurnPlannerCallPreparationRecord>;
  readonly invoked?: ClosedTurnPlannerCallCommittedStage<ClosedTurnPlannerCallInvocationRecord>;
  readonly returned?: ClosedTurnPlannerCallCommittedStage<ClosedTurnPlannerCallReturnRecord>;
}

/** Places each committed stage under its typed slot and rejects duplicate stages. */
function committedStages(records: readonly JournalRecord[]): ClosedTurnPlannerCallStageSlots {
  let prepared: ClosedTurnPlannerCallCommittedStage<ClosedTurnPlannerCallPreparationRecord> | undefined;
  let invoked: ClosedTurnPlannerCallCommittedStage<ClosedTurnPlannerCallInvocationRecord> | undefined;
  let returned: ClosedTurnPlannerCallCommittedStage<ClosedTurnPlannerCallReturnRecord> | undefined;
  for (const record of records) {
    const payload = readPayload(record);
    if (!payload) continue;
    const stageRecord = payload.record;
    if (stageRecord.stage === 'prepared') {
      if (prepared) throw new JournalIntegrityError('closed-turn planner call duty has duplicate committed stages');
      prepared = { record: stageRecord, commitRef: receipt(record) };
    } else if (stageRecord.stage === 'invoked') {
      if (invoked) throw new JournalIntegrityError('closed-turn planner call duty has duplicate committed stages');
      invoked = { record: stageRecord, commitRef: receipt(record) };
    } else {
      if (returned) throw new JournalIntegrityError('closed-turn planner call duty has duplicate committed stages');
      returned = { record: stageRecord, commitRef: receipt(record) };
    }
  }
  return { prepared, invoked, returned };
}

/**
 * Reads one duty's committed stage chain. The preparation is mandatory and every
 * later stage must bind the exact committed preparation receipt. Source
 * integrity errors propagate; a broken duty is never reported as an empty read.
 */
function taskDutyRead(records: readonly JournalRecord[], dutyKey: string): ClosedTurnPlannerCallTaskDutyRead {
  assertSingleDuty(records, dutyKey);
  const { prepared, invoked, returned } = committedStages(records);
  if (!prepared) {
    throw new JournalIntegrityError('closed-turn planner call duty is missing its committed preparation');
  }
  if (returned && !invoked) {
    throw new JournalIntegrityError('closed-turn planner return requires its committed invocation');
  }
  if (invoked) {
    if (invoked.record.invocationId !== prepared.record.invocationId
      || invoked.record.preparationCommitRef.commitId !== prepared.commitRef.commitId
      || invoked.record.preparationCommitRef.journalSeq !== prepared.commitRef.journalSeq
      || invoked.record.preparationCommitRef.recordDigest !== prepared.commitRef.recordDigest) {
      throw new JournalIntegrityError('closed-turn planner invocation does not match its committed preparation');
    }
  }
  if (returned && returned.record.invocationId !== prepared.record.invocationId) {
    throw new JournalIntegrityError('closed-turn planner return does not match its committed invocation');
  }
  return { dutyKey, prepared, invoked, returned };
}

/**
 * Serializes the Runtime typed call records into the same authoritative Organ
 * Journal. Each stage is one transaction keyed by the duty and stage, so an
 * identical retry reads back the exact committed record and a changed record
 * under the same identity conflicts instead of overwriting it.
 */
export function createJsonlClosedTurnPlannerCallJournal(input: {
  readonly journal: JsonlOrganJournal;
}): ClosedTurnPlannerCallJournalReader {
  const { journal } = input;
  const table = new OrganJournalTable<ClosedTurnPlannerCallRecord>({
    journal,
    recordType: CLOSED_TURN_PLANNER_CALL_PAYLOAD,
    decode: (record) => {
      const payload = readPayload(record);
      if (!payload) return undefined;
      assertRecord(payload.record);
      return payload.record;
    },
    encode: (record) => ({ schemaVersion: CLOSED_TURN_PLANNER_CALL_SCHEMA_VERSION, record }),
  });

  async function read(scope: ScopeRef, dutyKey: string): Promise<ClosedTurnPlannerCallCommittedRecord | null> {
    nonEmpty(dutyKey, 'closed-turn planner call duty key');
    const matches = matchingRecords(await journal.readRecords(), scope, dutyKey);
    if (matches.length === 0) return null;
    assertSingleDuty(matches, dutyKey);
    const selected = furthest(matches);
    const payload = readPayload(selected);
    if (!payload) throw new JournalIntegrityError('closed-turn planner call record has no payload');
    assertRecord(payload.record);
    return { record: payload.record, commitRef: receipt(selected) };
  }

  async function readTaskDuties(scope: ScopeRef): Promise<readonly ClosedTurnPlannerCallTaskDutyRead[]> {
    const groups = new Map<string, JournalRecord[]>();
    for (const record of await journal.readRecords()) {
      if (!inTask(record.scope, scope)) continue;
      const payload = readPayload(record);
      if (!payload) continue;
      assertRecord(payload.record);
      const group = groups.get(payload.record.duty.dutyKey);
      if (group) group.push(record);
      else groups.set(payload.record.duty.dutyKey, [record]);
    }
    return [...groups.entries()].map(([dutyKey, group]) => taskDutyRead(group, dutyKey));
  }

  async function append(record: ClosedTurnPlannerCallRecord): Promise<JournalCommitRef> {
    assertRecord(record);
    const { dutyKey } = record.duty;
    const { stage, invocationId } = record;
    const commitId = commitIdFor(dutyKey, stage);
    const scope = record.duty.scope;
    const prior = matchingRecords(await table.verifiedRecords(), scope, dutyKey);
    const existing = prior.find((c) => c.commitId === commitId);
    if (existing) {
      const payload = readPayload(existing);
      if (!payload || !sameRecord(payload.record, record)) throw new JournalCommitConflictError(commitId, existing);
      return receipt(existing);
    }
    assertSingleDuty(prior, dutyKey);
    const slots = committedStages(prior);
    if (stage === 'prepared' && (slots.prepared || slots.invoked || slots.returned)) throw new JournalCommitConflictError(commitId, prior[0]!);
    if (stage === 'invoked' && (!slots.prepared || slots.invoked || slots.returned || slots.prepared.record.invocationId !== invocationId)) {
      throw new JournalIntegrityError('closed-turn planner invocation requires matching committed preparation');
    }
    if (stage === 'returned' && (!slots.invoked || slots.returned || slots.invoked.record.invocationId !== invocationId)) {
      throw new JournalIntegrityError('closed-turn planner return requires matching committed invocation');
    }
    await table.appendIdempotent({
      scope, commitId, item: record, sameItem: sameRecord, conflictMessage: commitId,
    });
    const found = await table.findByCommitId(commitId);
    if (!found) throw new JournalIntegrityError(`missing committed planner call ${commitId}`);
    return receipt(found.record);
  }

  return { append, read, readTaskDuties };
}
