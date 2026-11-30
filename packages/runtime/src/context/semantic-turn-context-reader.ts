import {
  type ActiveTurnProviderRequestIdentityRef,
  type BusinessPayload,
  type ContentUnitChannel,
  type EvidenceRef,
  type ProviderToolStatus,
  type RawAsset,
  type RawContentReadPort,
  type ScopeRef,
  type WorkAssignment,
} from '../../../contracts/src/index.js';
import type { SemanticHistoryPersistencePort } from '../checkpoints/ports.js';
import type { DeadEndRecord } from '../checkpoints/closure.js';
import {
  type CommittedSemanticCheckpoint,
  type SemanticHistoryExactLookupV1,
} from './semantic-history.js';
import {
  materializeLiveAcceptedPrefix,
  type ActiveTurnLivePrefix,
  type ActiveTurnLivePrefixWatermark,
  type ActiveTurnProductionObligationRef,
  type ResolvedLiveAcceptedPrefix,
} from './active-turn-live-prefix.js';
import {
  type ActiveTurnFoldBinding,
  type ResolvedActiveTurnCore,
  type ResolvedAdoptedChildDelivery,
} from './active-turn-materializer.js';
import {
  buildSemanticTurnContext,
  type AdoptedChildSemanticDelivery,
  type CommittedSemanticCheckpointProjection,
  type RefinedChildSemanticDelivery,
  type SemanticTurnContext,
  type SemanticTurnInputEntry,
} from './semantic-turn-context.js';

/**
 * D-M semantic turn context reader.
 *
 * It resolves the real request input for one model boundary from three sources:
 *
 * 1. The exact committed semantic checkpoints of completed prior business
 *    turns, addressed by the lookup refs T-a/A selected. It reads history by
 *    exact ref only and never treats the current business turn's checkpoint as
 *    completed prior history.
 * 2. The live accepted prefix of the current business turn, materialized from
 *    the committed projection without closing admission or draining producers.
 * 3. The current assignment, rules and request-scoped orientation.
 *
 * It holds no store, no latest selector and no mutable shared context. Two
 * reader calls share nothing but the injected ports.
 */
export class SemanticTurnContextReaderError extends Error {
  constructor(readonly code: string, message: string) {
    super(message);
    this.name = 'SemanticTurnContextReaderError';
  }
}

/**
 * Request-scoped active-reasoning filter. It is derived by the App journal owner
 * from the committed active reasoning lineage; the reader only applies it to the
 * already-materialized current turn and never selects history itself.
 *
 * `omittedRefs` are the exact context refs the active lineage no longer carries.
 * `verifiedDeadEnds` are conclusions that remain valid for the active lineage.
 */
export interface SemanticReasoningLineageFilterV1 {
  readonly omittedRefs: readonly string[];
  readonly verifiedDeadEnds?: readonly DeadEndRecord[];
}

/**
 * One ordered current-turn unit. It preserves the real accepted bytes and the
 * originating request/call identity so a later codec can encode the wire shape
 * without re-deriving selectors or synthesizing output.
 */
export type SemanticCurrentTurnUnit =
  | {
      readonly kind: 'initial-input';
      readonly content: RawAsset;
      readonly bytes: Uint8Array;
    }
  | {
      readonly kind: 'content';
      readonly request: ActiveTurnProviderRequestIdentityRef;
      readonly contentUnitId: string;
      readonly channel: ContentUnitChannel;
      readonly bytes: Uint8Array;
      readonly complete: boolean;
    }
  | {
      readonly kind: 'tool-call';
      readonly request: ActiveTurnProviderRequestIdentityRef;
      readonly callId: string;
      readonly toolId: string;
      readonly continuationRef: string;
      readonly arguments: BusinessPayload;
      readonly rawArguments: Uint8Array;
    }
  | {
      readonly kind: 'tool-result';
      readonly request: ActiveTurnProviderRequestIdentityRef;
      readonly callId: string;
      readonly toolId: string;
      readonly continuationRef: string;
      readonly status: ProviderToolStatus;
      readonly rawOutput: Uint8Array;
      /** The accepted result refs, cloned from the fact so the reader shares no mutable reference. */
      readonly evidenceRefs: readonly EvidenceRef[];
      /** The parent-scoped accepted raw-output citation. Its scope is the accepted envelope's own scope, so it is the citation the model may legally use in a parent-scoped summary. */
      readonly rawOutputRef: EvidenceRef;
    };

export interface SemanticTurnContextReaderInput {
  /** The exact committed-history read seam. It is never a store or a mirror. */
  readonly history: Pick<SemanticHistoryPersistencePort, 'readCommittedSemanticCheckpoint'>;
  /** The exact prior-completed-turn lookups T-a/A selected. Order is history order. */
  readonly priorCompletedTurns: readonly SemanticHistoryExactLookupV1[];
  /** The current business turn's live read boundary and its raw reader. */
  readonly live: {
    readonly prefix: ActiveTurnLivePrefix;
    readonly rawContent: RawContentReadPort;
  };
  readonly runtimeId: string;
  readonly scope: ScopeRef;
  readonly assignment: WorkAssignment;
  readonly rules?: readonly string[];
  /** Request-scoped orientation. It is transient and never enters canonical history. */
  readonly orientation?: string;
  /** Active-reasoning filter derived by the App journal owner. */
  readonly reasoningLineage?: SemanticReasoningLineageFilterV1;
}

export interface ResolvedSemanticTurnContext {
  readonly context: SemanticTurnContext<SemanticCurrentTurnUnit>;
  readonly watermark: ActiveTurnLivePrefixWatermark;
  readonly obligations: readonly ActiveTurnProductionObligationRef[];
  readonly instructions?: { readonly text: string };
  /** Verified negative conclusions retained for the active reasoning lineage. */
  readonly verifiedDeadEnds?: readonly DeadEndRecord[];
}

/**
 * Projects a committed checkpoint into cross-turn history by field. It takes
 * only the four semantics, description, trusted time and evidence refs. The
 * committed checkpoint carries no separate claims/constraints, so none are
 * added; its recovery, save receipts, native commit identity and turn control
 * fields never enter the projection.
 */
async function projectCommittedCheckpoint(
  committed: CommittedSemanticCheckpoint,
  rawContent: RawContentReadPort,
): Promise<CommittedSemanticCheckpointProjection> {
  const checkpointId = committed.save.checkpoint.checkpoint.id;
  const adoptedChildren: AdoptedChildSemanticDelivery[] = [];
  for (const adopted of committed.adoptedChildren) {
    const bytes = await rawContent.read({ scope: adopted.refinedDelivery.ref.scope, content: adopted.refinedDelivery });
    adoptedChildren.push({
      childTurnId: adopted.childTurnId,
      scope: adopted.refinedDelivery.ref.scope,
      content: adopted.refinedDelivery,
      bytes: new Uint8Array(bytes),
    });
  }
  return {
    checkpointId: { scope: checkpointId.scope, value: checkpointId.value },
    scope: committed.scope,
    executionEpoch: committed.turn.executionEpoch,
    description: committed.description,
    committedAt: committed.time,
    goal: committed.semantics.goal,
    did: committed.semantics.actions,
    result: committed.semantics.result,
    next: committed.semantics.nextStep,
    claims: [],
    constraints: [],
    evidenceRefs: [...committed.evidenceRefs],
    adoptedChildren,
  };
}

function mapAdoptedDelivery(entry: ResolvedAdoptedChildDelivery): RefinedChildSemanticDelivery {
  const accepted = entry.accepted;
  return {
    childTurnId: entry.invocation.childTurnId,
    scope: accepted.refinedDelivery.ref.scope,
    assignmentId: accepted.assignment.assignmentId,
    executionEpoch: accepted.assignment.executionEpoch,
    evidenceRefs: [...accepted.result.evidenceRefs],
    content: accepted.refinedDelivery,
    bytes: new Uint8Array(entry.bytes),
  };
}

/**
 * Maps a resolved live prefix into ordered current-turn entries. The initial
 * input is first; folded content units and tool call/result entries follow in
 * acceptance order; only an actually adopted child delivery becomes a refined
 * child entry. `request-complete` and `content-complete` are control facts and
 * are not request content.
 */
function mapActiveTurnCore(
  resolved: ResolvedActiveTurnCore<ActiveTurnFoldBinding>,
  includeInitialInput: boolean,
): readonly SemanticTurnInputEntry<SemanticCurrentTurnUnit>[] {
  const items: Array<{ readonly seq: number; readonly entry: SemanticTurnInputEntry<SemanticCurrentTurnUnit> }> = [];
  if (includeInitialInput) {
    items.push({
      seq: Number.MIN_SAFE_INTEGER,
      entry: {
        kind: 'message',
        message: {
          kind: 'initial-input',
          content: resolved.initialInput.content,
          bytes: new Uint8Array(resolved.initialInput.bytes),
        },
      },
    });
  }
  for (const unit of resolved.contentUnits) {
    // A replaced unit is superseded in its request and channel. The fold keeps
    // its raw fact and bytes, but the canonical current turn must exclude the
    // stale text so only the replacement reaches the provider request.
    if (unit.supersededBy !== undefined) continue;
    items.push({
      seq: unit.firstSeq,
      entry: {
        kind: 'message',
        message: {
          kind: 'content',
          request: unit.request,
          contentUnitId: unit.contentUnitId,
          channel: unit.channel,
          bytes: new Uint8Array(unit.bytes),
          complete: unit.complete,
        },
      },
    });
  }
  for (const entry of resolved.entries) {
    if (entry.kind === 'tool-call') {
      const fact = entry.accepted.envelope.fact;
      items.push({
        seq: entry.accepted.seq,
        entry: {
          kind: 'message',
          message: {
            kind: 'tool-call',
            request: entry.accepted.envelope.request,
            callId: fact.call.callId,
            toolId: fact.call.toolId,
            continuationRef: fact.call.continuationRef,
            arguments: fact.call.arguments,
            rawArguments: new Uint8Array(entry.rawArguments),
          },
        },
      });
    } else if (entry.kind === 'tool-result') {
      const fact = entry.accepted.envelope.fact;
      items.push({
        seq: entry.accepted.seq,
        entry: {
          kind: 'message',
          message: {
            kind: 'tool-result',
            request: entry.accepted.envelope.request,
            callId: fact.callId,
            toolId: fact.result.toolId,
            continuationRef: fact.continuationRef,
            status: fact.result.status,
            evidenceRefs: [...fact.result.evidenceRefs],
            rawOutput: new Uint8Array(entry.rawOutput),
            rawOutputRef: fact.rawOutput.ref,
          },
        },
      });
    } else if (entry.kind === 'adopted-child-delivery') {
      items.push({
        seq: entry.accepted.seq,
        entry: { kind: 'refined-child', delivery: mapAdoptedDelivery(entry) },
      });
    }
  }
  items.sort((left, right) => left.seq - right.seq);
  return items.map((item) => item.entry);
}

function mapActiveTurn(
  resolved: ResolvedLiveAcceptedPrefix,
): readonly SemanticTurnInputEntry<SemanticCurrentTurnUnit>[] {
  return mapActiveTurnCore(resolved, true);
}

function omittedToolUnit(
  unit: Extract<SemanticCurrentTurnUnit, { kind: 'tool-call' | 'tool-result' }>,
  omitted: ReadonlySet<string>,
): boolean {
  if (omitted.has(unit.callId) || omitted.has(unit.continuationRef)) return true;
  if (unit.kind !== 'tool-result') return false;
  if (omitted.has(unit.rawOutputRef.evidenceId.value) || omitted.has(unit.rawOutputRef.locator)) return true;
  return unit.evidenceRefs.some((ref) => omitted.has(ref.evidenceId.value) || omitted.has(ref.locator));
}

function omittedDelivery(
  delivery: RefinedChildSemanticDelivery,
  omitted: ReadonlySet<string>,
): boolean {
  if (omitted.has(delivery.childTurnId) || omitted.has(delivery.assignmentId)) return true;
  if (omitted.has(delivery.content.ref.evidenceId.value) || omitted.has(delivery.content.ref.locator)) return true;
  return delivery.evidenceRefs.some((ref) => omitted.has(ref.evidenceId.value) || omitted.has(ref.locator));
}

function failLineage(code: string, message: string): never {
  throw new SemanticTurnContextReaderError(`semantic-turn-context.reasoning-lineage.${code}`, message);
}

/**
 * An open production duty may never be hidden by a reasoning-lineage filter. A
 * request or child that is still owed keeps its raw current-turn state and is
 * reported through the existing obligations instead of being silently dropped.
 */
function assertOmittedUnitsAreSettled(input: {
  readonly activeTurn: readonly SemanticTurnInputEntry<SemanticCurrentTurnUnit>[];
  readonly obligations: readonly ActiveTurnProductionObligationRef[];
  readonly omitted: ReadonlySet<string>;
}): void {
  const openRequests = new Set<string>();
  for (const obligation of input.obligations) {
    const identity = obligation.kind === 'request' ? obligation.requestId : obligation.invocationId;
    if (input.omitted.has(identity)) {
      failLineage('unresolved-obligation', `open ${obligation.kind} obligation ${identity} cannot be omitted from the active turn`);
    }
    if (obligation.kind === 'request') openRequests.add(obligation.requestId);
  }
  for (const entry of input.activeTurn) {
    if (entry.kind !== 'message') continue;
    const unit = entry.message;
    if (unit.kind !== 'tool-call' && unit.kind !== 'tool-result') continue;
    if (!omittedToolUnit(unit, input.omitted)) continue;
    if (openRequests.has(unit.request.requestId)) {
      failLineage('unresolved-obligation', `tool ${unit.callId} of open request ${unit.request.requestId} cannot be omitted`);
    }
  }
}

/**
 * Removes exactly the confirmed wrong refs from the already-materialized current
 * turn. A settled tool result and its same-call tool call leave together; the
 * original user input and every other accepted unit stay in order. The Raw fact
 * ledger is untouched because this is a request projection, not a Journal write.
 */
function applyReasoningLineageFilter(
  activeTurn: readonly SemanticTurnInputEntry<SemanticCurrentTurnUnit>[],
  obligations: readonly ActiveTurnProductionObligationRef[],
  filter: SemanticReasoningLineageFilterV1 | undefined,
): readonly SemanticTurnInputEntry<SemanticCurrentTurnUnit>[] {
  if (filter === undefined || filter.omittedRefs.length === 0) return activeTurn;
  const omitted = new Set(filter.omittedRefs);
  assertOmittedUnitsAreSettled({ activeTurn, obligations, omitted });
  const omittedCalls = new Set<string>();
  for (const entry of activeTurn) {
    if (entry.kind !== 'message') continue;
    const unit = entry.message;
    if (unit.kind !== 'tool-call' && unit.kind !== 'tool-result') continue;
    if (omittedToolUnit(unit, omitted)) omittedCalls.add(unit.callId);
  }
  const retained: SemanticTurnInputEntry<SemanticCurrentTurnUnit>[] = [];
  for (const entry of activeTurn) {
    if (entry.kind === 'refined-child') {
      if (!omittedDelivery(entry.delivery, omitted)) retained.push(entry);
      continue;
    }
    const unit = entry.message;
    if (unit.kind === 'initial-input') retained.push(entry);
    else if (unit.kind === 'content') { if (!omitted.has(unit.contentUnitId)) retained.push(entry); }
    else if (!omittedCalls.has(unit.callId)) retained.push(entry);
  }
  return retained;
}

function retainedCheckpoints(
  checkpoints: readonly CommittedSemanticCheckpointProjection[],
  filter: SemanticReasoningLineageFilterV1 | undefined,
): readonly CommittedSemanticCheckpointProjection[] {
  if (filter === undefined || filter.omittedRefs.length === 0) return checkpoints;
  const omitted = new Set(filter.omittedRefs);
  const retained: CommittedSemanticCheckpointProjection[] = [];
  for (const checkpoint of checkpoints) {
    if (omitted.has(checkpoint.checkpointId.value)) continue;
    const evidenceRefs = checkpoint.evidenceRefs.filter((ref) =>
      !omitted.has(ref.evidenceId.value) && !omitted.has(ref.locator));
    retained.push({ ...checkpoint, evidenceRefs });
  }
  return retained;
}

function retainedDeadEnds(
  filter: SemanticReasoningLineageFilterV1 | undefined,
): readonly DeadEndRecord[] {
  if (filter?.verifiedDeadEnds === undefined) return [];
  const omitted = new Set(filter.omittedRefs);
  const retained: DeadEndRecord[] = [];
  for (const deadEnd of filter.verifiedDeadEnds) {
    if (omitted.has(deadEnd.deadEndRef)) continue;
    const evidenceRefs = deadEnd.evidenceRefs
      .filter((ref) => !omitted.has(ref.evidenceId.value) && !omitted.has(ref.locator));
    if (evidenceRefs.length === 0) continue;
    retained.push({
      deadEndRef: deadEnd.deadEndRef,
      scope: deadEnd.scope,
      failedPathRefs: [...deadEnd.failedPathRefs],
      conclusion: deadEnd.conclusion,
      invalidatedAssumptions: [...deadEnd.invalidatedAssumptions],
      evidenceRefs,
      ...(deadEnd.suggestedAlternatives === undefined
        ? {} : { suggestedAlternatives: [...deadEnd.suggestedAlternatives] }),
    });
  }
  return retained;
}

async function resolvePriorCompletedTurns(
  history: Pick<SemanticHistoryPersistencePort, 'readCommittedSemanticCheckpoint'>,
  lookups: readonly SemanticHistoryExactLookupV1[],
  currentTurnId: string,
  rawContent: RawContentReadPort,
): Promise<readonly CommittedSemanticCheckpointProjection[]> {
  const semanticCheckpoints: CommittedSemanticCheckpointProjection[] = [];
  for (const lookup of lookups) {
    const committed = await history.readCommittedSemanticCheckpoint(lookup);
    if (committed === null) {
      throw new SemanticTurnContextReaderError(
        'semantic-turn-context.history.missing',
        `exact committed checkpoint ${lookup.publicationReceiptRef} was not found`,
      );
    }
    if (committed.turn.turnId === currentTurnId) {
      throw new SemanticTurnContextReaderError(
        'semantic-turn-context.history.current-turn',
        `checkpoint ${lookup.publicationReceiptRef} belongs to the current business turn and is not completed prior history`,
      );
    }
    semanticCheckpoints.push(await projectCommittedCheckpoint(committed, rawContent));
  }
  return semanticCheckpoints;
}

function buildResolvedSemanticTurnContext(input: {
  readonly runtimeId: string;
  readonly scope: ScopeRef;
  readonly assignment: WorkAssignment;
  readonly rules?: readonly string[];
  readonly orientation?: string;
}, contextInput: {
  readonly semanticCheckpoints: readonly CommittedSemanticCheckpointProjection[];
  readonly activeTurn: readonly SemanticTurnInputEntry<SemanticCurrentTurnUnit>[];
  readonly watermark: ActiveTurnLivePrefixWatermark;
  readonly obligations: readonly ActiveTurnProductionObligationRef[];
  readonly verifiedDeadEnds: readonly DeadEndRecord[];
}): ResolvedSemanticTurnContext {
  const context = buildSemanticTurnContext<SemanticCurrentTurnUnit>({
    runtimeId: input.runtimeId,
    scope: input.scope,
    assignment: input.assignment,
    ...(input.rules === undefined ? {} : { rules: input.rules }),
    semanticCheckpoints: contextInput.semanticCheckpoints,
    activeTurn: contextInput.activeTurn,
  });

  return {
    context,
    watermark: {
      lastAcceptedSeq: contextInput.watermark.lastAcceptedSeq,
      controlRecordCount: contextInput.watermark.controlRecordCount,
    },
    obligations: [...contextInput.obligations],
    ...(input.orientation === undefined ? {} : { instructions: { text: input.orientation } }),
    ...(contextInput.verifiedDeadEnds.length === 0 ? {} : { verifiedDeadEnds: contextInput.verifiedDeadEnds }),
  };
}
export async function readSemanticTurnContext(
  input: SemanticTurnContextReaderInput,
): Promise<ResolvedSemanticTurnContext> {
  const currentTurnId = input.live.prefix.binding.admittedTurn.turnId;
  const semanticCheckpoints = await resolvePriorCompletedTurns(
    input.history,
    input.priorCompletedTurns,
    currentTurnId,
    input.live.rawContent,
  );

  const resolved = await materializeLiveAcceptedPrefix({
    prefix: input.live.prefix,
    rawContent: input.live.rawContent,
  });
  const activeTurn = applyReasoningLineageFilter(
    mapActiveTurn(resolved), input.live.prefix.obligations, input.reasoningLineage);

  return buildResolvedSemanticTurnContext(input, {
    semanticCheckpoints: retainedCheckpoints(semanticCheckpoints, input.reasoningLineage),
    activeTurn,
    watermark: {
      lastAcceptedSeq: resolved.cut.lastAcceptedSeq,
      controlRecordCount: resolved.cut.controlRecordCount,
    },
    obligations: input.live.prefix.obligations,
    verifiedDeadEnds: retainedDeadEnds(input.reasoningLineage),
  });
}
