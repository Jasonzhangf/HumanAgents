import type { JsonlOrganJournal, JournalRecord } from '../../../adapters/jsonl/src/index.js';
import { canonicalJsonStringify, type ScopeRef } from '../../../contracts/src/index.js';
import type { ActiveTurnProviderExecutionIdentityRef } from '../../../contracts/src/active-turn-context.js';
import type { RuntimeTaskProviderSettlementReadPort } from '../../../runtime/src/ui-runtime/coordinator.js';
import type { PreparedExecutionStopFact } from './prepared-execution-stop.js';

function same(left: unknown, right: unknown): boolean {
  return canonicalJsonStringify(left) === canonicalJsonStringify(right);
}

/** Close custody is separate from the native capture; follow its exact commit links. */
function resourceCloses(records: readonly JournalRecord[], scope: ScopeRef,
  execution: ActiveTurnProviderExecutionIdentityRef): readonly JournalRecord[] {
  const facts = records.flatMap((record) => {
    if (record.payload?.['kind'] !== 'prepared-execution-stop/v1' || !same(record.scope, scope)) return [];
    return [{ record, fact: record.payload['fact'] as PreparedExecutionStopFact }];
  });
  const exact = (ref: { commitId: string; journalSeq: number; recordDigest: string }) => facts.find(({ record }) =>
    record.commitId === ref.commitId && record.seq === ref.journalSeq && record.recordDigest === ref.recordDigest);
  return facts.flatMap(({ record, fact }) => {
    if (fact.kind !== 'resource-closed' || fact.receipt.state !== 'closed') return [];
    const acquisition = exact(fact.acquisition);
    if (acquisition?.fact.kind !== 'resource-acquired') return [];
    const preparation = exact(acquisition.fact.resource.preparation);
    if (preparation?.fact.kind !== 'preparation-entered') return [];
    const allocation = preparation.fact.allocation;
    const binding = acquisition.fact.resource.binding;
    return allocation.runtimeId === execution.runtimeId && allocation.executionEpoch === execution.executionEpoch
      && same(allocation.scope, scope) && same(allocation.taskId, scope.taskId)
      && same(allocation.operationId, scope.operationId)
      && binding.bindingId === fact.receipt.bindingId && binding.providerId === fact.receipt.providerId
      && binding.protocol === fact.receipt.protocol && preparation.record.seq < acquisition.record.seq
      && acquisition.record.seq < record.seq ? [record] : [];
  });
}

/** Cold-resumed v2 segments use driver-owned close when prepared-execution-stop never took custody. */
function hasPreparationCustody(records: readonly JournalRecord[], scope: ScopeRef,
  execution: ActiveTurnProviderExecutionIdentityRef): boolean {
  return records.some((record) => {
    if (record.payload?.['kind'] !== 'prepared-execution-stop/v1' || !same(record.scope, scope)) return false;
    const fact = record.payload['fact'] as PreparedExecutionStopFact | undefined;
    if (fact?.kind !== 'preparation-entered') return false;
    const allocation = fact.allocation;
    return allocation.runtimeId === execution.runtimeId && allocation.executionEpoch === execution.executionEpoch
      && same(allocation.scope, scope) && same(allocation.taskId, scope.taskId)
      && same(allocation.operationId, scope.operationId);
  });
}

type DrainedRequestTerminalRecord = {
  readonly seq: number;
  readonly phase: 'failed' | 'stopped';
};

function requestTerminalInJournal(
  records: readonly JournalRecord[],
  scope: ScopeRef,
  beforeSeq: number,
  version: 1 | 2,
  request: unknown,
): DrainedRequestTerminalRecord | undefined {
  const expectedType = version === 1 ? 'active-turn.record' : 'active-turn.segment-record';
  let latest: { readonly seq: number; readonly phase: string } | undefined;
  for (const record of records) {
    if (record.seq >= beforeSeq || !same(record.scope, scope)) continue;
    const payload = record.payload as Record<string, unknown> | undefined;
    if (payload?.['type'] !== expectedType) continue;
    const body = payload['record'] as Record<string, unknown> | undefined;
    if (body?.['kind'] !== 'request') continue;
    const reqRecord = body['record'] as Record<string, unknown> | undefined;
    if (!same(reqRecord?.['request'], request)) continue;
    const phase = reqRecord?.['phase'];
    if (typeof phase === 'string') latest = { seq: record.seq, phase };
  }
  if (latest?.phase === 'failed' || latest?.phase === 'cancelled' || latest?.phase === 'stopped') {
    return { seq: latest.seq, phase: latest.phase === 'cancelled' ? 'stopped' : latest.phase };
  }
  return undefined;
}

function acceptedFactJournalSeq(
  records: readonly JournalRecord[],
  scope: ScopeRef,
  beforeSeq: number,
  version: 1 | 2,
  envelope: unknown,
): number | undefined {
  const expectedType = version === 1 ? 'active-turn.record' : 'active-turn.segment-record';
  let latestSeq: number | undefined;
  for (const record of records) {
    if (record.seq >= beforeSeq || !same(record.scope, scope)) continue;
    const payload = record.payload as Record<string, unknown> | undefined;
    if (payload?.['type'] !== expectedType) continue;
    const body = payload['record'] as Record<string, unknown> | undefined;
    if (body?.['kind'] !== 'accepted-fact') continue;
    const entry = body['entry'] as Record<string, unknown> | undefined;
    if (same(entry?.['envelope'], envelope)) latestSeq = record.seq;
  }
  return latestSeq;
}

/** The cold-source owner supplies the exact typed capture, including v2. */
export function createNativeProviderSettlementReader(input: {
  readonly journal: Pick<JsonlOrganJournal, 'verify'>;
  readonly now: () => Date;
}): RuntimeTaskProviderSettlementReadPort {
  return {
    async read(readInput) {
      const unknown = (reason: string) => ({ state: 'unknown' as const, reason });
      const capture = readInput.currentSegment;
      if (capture === null) return unknown('the cold source tail has no committed recovery-assets receipt; an older completed stream cannot settle the newer attempt');
      const { body, producerDrains } = capture.source.prepared;
      const receipt = capture.source.receipt;
      const businessTurnId = capture.version === 1 ? capture.source.receipt.turnId : capture.source.receipt.businessTurnId;
      const execution = body.binding.execution;
      if (businessTurnId !== readInput.turnId || !same(body.binding.scope, readInput.scope)
        || !same(body.binding.assignment.taskId, readInput.taskId)
        || receipt.boundaryId !== body.cut.pauseId) return unknown('the exact capture does not match the selected business turn, scope and boundary');
      const drains = producerDrains.filter((drain) => same(drain.execution, execution) && drain.boundaryId === receipt.boundaryId);
      if (drains.length !== 1) return unknown('no unique exact producer drain is committed for the current segment');
      const drain = drains[0]!;
      if (drain.requests.length === 0) return unknown('the exact producer drain carries no request');
      const verification = await input.journal.verify();
      if (!verification.valid) throw new Error(`native Provider settlement read requires a verified Organ Journal: ${verification.error ?? 'unknown'}`);
      const carrier = verification.records.find((record) => record.commitId === receipt.commitIdentity
        && record.seq === receipt.journalSeq && record.recordDigest === receipt.recordDigest);
      if (!carrier || !same(carrier.scope, readInput.scope)) return unknown('the exact capture receipt has no matching committed Journal carrier');
      const accepted = body.entries.filter((entry) => 'envelope' in entry);
      const prefixes = drain.requests.map((request, index) => {
        const matching = accepted.filter((entry) => same(entry.envelope.execution, execution)
          && same(entry.envelope.scope, readInput.scope) && same(entry.envelope.request, request.request)
          && entry.envelope.producerSeq === request.lastProducerSeq);
        const closed = requestTerminalInJournal(
          verification.records,
          readInput.scope,
          receipt.journalSeq,
          capture.version,
          request.request,
        );
        if (matching.length === 1) {
          const last = matching[0]!;
          const lastJournalSeq = acceptedFactJournalSeq(
            verification.records,
            readInput.scope,
            receipt.journalSeq,
            capture.version,
            last.envelope,
          );
          if (lastJournalSeq === undefined) return undefined;
          return { request, index, last, lastJournalSeq, closed };
        }
        if (request.lastProducerSeq === 0 && matching.length === 0 && closed !== undefined) {
          return { request, index, last: undefined, lastJournalSeq: undefined, closed };
        }
        return undefined;
      });
      if (prefixes.some((prefix) => prefix === undefined)) return unknown('a drained Provider request prefix is incomplete at its exact final sequence');
      const terminal = prefixes.reduce((latest, candidate) => {
        if (!latest) return candidate;
        const candidateSeq = Math.max(candidate!.closed?.seq ?? -1, candidate!.lastJournalSeq ?? -1);
        const latestSeq = Math.max(latest.closed?.seq ?? -1, latest.lastJournalSeq ?? -1);
        if (candidateSeq !== latestSeq) return candidateSeq > latestSeq ? candidate : latest;
        return candidate!.index > latest.index ? candidate : latest;
      })!;
      const completedTerminal = terminal.last?.envelope.fact.kind === 'request-complete'
        && terminal.last.envelope.fact.terminal === 'completed';
      const closedTerminal = terminal.closed !== undefined;
      if (!completedTerminal && !closedTerminal) {
        return unknown('the latest drained request does not end in an authoritative completed terminal');
      }
      const closes = resourceCloses(verification.records, readInput.scope, execution)
        .filter((record) => record.seq > receipt.journalSeq);
      const requirePreparedStopClose = capture.version === 1
        || hasPreparationCustody(verification.records, readInput.scope, execution);
      if (requirePreparedStopClose && closes.length !== 1) {
        return unknown('no unique matching committed resource close follows the current capture');
      }
      return {
        state: 'verified',
        receipts: [{
          providerRequestId: terminal.request.request.requestId,
          state: completedTerminal ? 'settled' : 'stopped',
          verifiedBy: completedTerminal ? 'response-stream-eof' : 'provider-adapter-stop-ack',
          verifiedAt: input.now().toISOString(),
        }],
      };
    },
  };
}
