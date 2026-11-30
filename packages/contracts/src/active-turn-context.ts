import {
  assertProviderExecutionIdentity,
  assertEvidenceRef,
  assertSameScope,
  assertScope,
  validateWorkAssignment,
  validateWorkResult,
  type AnyProviderExecutionIdentityRef,
  type AdmittedTurn,
  type EvidenceRef,
  type ProviderError,
  type ProviderExecutionIdentityRef,
  type ProviderToolCall,
  type ProviderToolResult,
  type ScopeRef,
  type TaskRuntimeIncarnation,
  type WorkAssignment,
  type WorkResult,
} from './index.js';
import {
  assertReviewAssignmentsMatch,
  assertReviewResultMatchesAssignment,
  validateReviewAssignment,
  validateReviewResult,
  type ReviewAssignment,
  type ReviewResult,
} from './review-data.js';
import { ContractError } from './errors.js';
import { isCanonicalInstant } from './time.js';
import type { CompletionReadInput } from './operation-completion.js';
import type { RecoveryHoldFacts } from './native-reasoning.js';
import {
  validateInspectionExecutableCheck,
  validateInspectionExecutionBinding,
  validateInspectionItemDelivery,
  validateJournalCommitRef,
  type InspectionExecutionBinding,
  type InspectionExecutableCheck,
  type InspectionItemDelivery,
  type JournalCommitRef,
} from './i2-history.js';

/**
 * W1 raw boundary. A Provider produces ordered raw facts. The Runtime owns the
 * business active turn, its acceptance order, and the pause capture body.
 * This module defines the shared types only. It holds no store, registry, codec
 * or runtime state.
 */

/**
 * The active-turn raw boundary identity. Prefixed so the public barrel does not
 * shadow it with the Provider-wide `ProviderExecutionIdentityRef` in index.ts.
 */
export interface ActiveTurnProviderExecutionIdentityRef {
  readonly runtimeId: string;
  readonly executionEpoch: number;
}

export interface ActiveTurnProviderRequestIdentityRef {
  readonly turnId: string;
  readonly requestId: string;
  readonly parentRequestId?: string;
}

export type ContentUnitChannel =
  | 'assistant-text'
  | 'reasoning-text'
  | 'reasoning-summary'
  | 'reasoning-signature'
  | 'tool-arguments';

/** Closed set of provider readback selectors. No arbitrary JSON path or script. */
export type RawAssetView =
  | { readonly kind: 'utf8-text' }
  | { readonly kind: 'text-field'; readonly field: 'text' | 'delta' }
  | { readonly kind: 'content-part'; readonly partIndex: number }
  | { readonly kind: 'arguments' }
  | { readonly kind: 'thinking-field'; readonly field: 'thinking' | 'signature' }
  | { readonly kind: 'reasoning-item'; readonly selector: 'item-text' | 'summary' };

/** A read-only asset descriptor. The digest lives on ref.digest, never duplicated. */
export interface RawAsset {
  readonly ref: EvidenceRef;
  readonly view: RawAssetView;
}

/** The public raw read seam. The Provider readback implements it; the App only assembles it. */
export interface RawContentReadPort {
  read(input: {
    readonly scope: ScopeRef;
    readonly content: RawAsset;
  }): Promise<Uint8Array>;
}

/**
 * Context capacity for one model call. `known` comes from the live model
 * catalog entry matched by the provider-reported response model. An unmatched
 * model stays explicitly unknown; it never borrows a default or list-first
 * entry, and it never falls back to a marketing upper bound.
 */
export type ProviderCallCapacity =
  | {
      readonly state: 'known';
      readonly source: 'rcc-models';
      readonly contextWindow: number;
      readonly maxContextTokens?: number;
      readonly effectiveContextWindowPercent?: number;
    }
  | {
      readonly state: 'unknown';
      readonly reason:
        | 'no-capacity-source'
        | 'no-response-model'
        | 'model-not-in-catalog'
        | 'catalog-unavailable'
        | 'entry-without-capacity';
    };

export type ProviderRawFact<
  TIdentity extends AnyProviderExecutionIdentityRef = ProviderExecutionIdentityRef,
> =
  | {
      readonly kind: 'content';
      readonly contentUnitId: string;
      readonly channel: ContentUnitChannel;
      readonly update: 'delta' | 'full';
      readonly content: RawAsset;
      readonly complete: boolean;
      readonly replacesUnitIds?: readonly string[];
    }
  | {
      readonly kind: 'content-complete';
      readonly contentUnitId: string;
    }
  | {
      readonly kind: 'tool-call';
      readonly contentUnitId: string;
      readonly call: ProviderToolCall;
      readonly rawArguments: RawAsset;
      readonly complete: true;
    }
  | {
      readonly kind: 'tool-result';
      readonly contentUnitId: string;
      readonly callId: string;
      readonly continuationRef: string;
      readonly result: ProviderToolResult<TIdentity>;
      readonly rawOutput: RawAsset;
      readonly complete: true;
    }
  | {
      readonly kind: 'usage';
      readonly protocol: 'responses' | 'openai' | 'anthropic';
      /** Provider-reported response model; the only key used to match capacity. */
      readonly responseModel: string | null;
      /**
       * Protocol-normalised counters. An absent key means the protocol did not
       * report that counter; 0 is an explicit reported zero. Responses and
       * OpenAI inputTokens include cached input. Anthropic inputTokens is the
       * uncached part: total input = inputTokens + cacheCreationInputTokens +
       * cacheReadInputTokens.
       */
      readonly inputTokens?: number;
      readonly outputTokens?: number;
      readonly cacheReadInputTokens?: number;
      readonly cacheCreationInputTokens?: number;
      readonly capacity: ProviderCallCapacity;
      /** Measured instant window the call duration describes. */
      readonly timing: {
        readonly startedAt: string;
        readonly endedAt: string;
        readonly scope: 'stream-observe-to-terminal';
      };
    }
  | {
      readonly kind: 'request-complete';
      readonly terminal: 'completed' | 'incomplete' | 'failed' | 'cancelled';
      readonly error?: ProviderError;
    };

export interface RawFactEnvelope<
  TIdentity extends AnyProviderExecutionIdentityRef = ProviderExecutionIdentityRef,
> {
  readonly execution: ActiveTurnProviderExecutionIdentityRef;
  readonly scope: ScopeRef;
  readonly request: ActiveTurnProviderRequestIdentityRef;
  readonly producerSeq: number;
  readonly fact: ProviderRawFact<TIdentity>;
}

/** A fact accepted by the Runtime, carrying the Runtime-assigned instance sequence. */
export interface AcceptedRawFact<
  TIdentity extends AnyProviderExecutionIdentityRef = ProviderExecutionIdentityRef,
> {
  readonly seq: number;
  readonly envelope: RawFactEnvelope<TIdentity>;
}

/** The kind of child call a review or execution invocation is bound to. */
export type ChildCallKind = 'execution' | 'review';

export interface ExecutionChildCallBinding {
  readonly kind: 'execution';
  readonly assignment: WorkAssignment;
  readonly inspection?: {
    readonly binding: InspectionExecutionBinding;
    readonly check: InspectionExecutableCheck;
  };
}

export interface ReviewChildCallBinding {
  readonly kind: 'review';
  readonly assignment: ReviewAssignment;
}

/**
 * The typed assignment a dispatched child call is bound to. It is recorded on
 * the invocation before the child runs, so a returned delivery can be matched
 * to the call that was actually dispatched.
 */
export type ChildCallBinding = ExecutionChildCallBinding | ReviewChildCallBinding;

/**
 * A refined execution delivery accepted into the parent active turn. It carries
 * no Provider envelope and never the child raw transcript. It reuses the real
 * child WorkAssignment/WorkResult identity and the persisted refined asset.
 */
export interface AcceptedExecutionChildDelivery {
  readonly kind: 'execution';
  readonly seq: number;
  readonly invocationId: string;
  readonly refinedDelivery: RawAsset;
  readonly assignment: WorkAssignment;
  readonly result: WorkResult;
  readonly inspectionDelivery?: InspectionItemDelivery;
}

/**
 * A refined review delivery accepted into the parent active turn. The reviewer
 * return stays a ReviewResult; it is never converted to a WorkResult. It
 * reuses the real ReviewAssignment/ReviewResult identity and the persisted
 * refined asset.
 */
export interface AcceptedReviewChildDelivery {
  readonly kind: 'review';
  readonly seq: number;
  readonly invocationId: string;
  readonly refinedDelivery: RawAsset;
  readonly assignment: ReviewAssignment;
  readonly result: ReviewResult;
}

export type AcceptedChildDelivery = AcceptedExecutionChildDelivery | AcceptedReviewChildDelivery;

/**
 * One Runtime-accepted entry: a Provider raw fact or a refined child delivery.
 * The raw fact carries the producing execution identity, so this stays generic
 * over the neutral identity union while the default preserves the Task-bound shape.
 */
export type AcceptedTurnEntry<
  TIdentity extends AnyProviderExecutionIdentityRef = ProviderExecutionIdentityRef,
> = AcceptedRawFact<TIdentity> | AcceptedChildDelivery;

export type RuntimeRequestLifecyclePhase = 'dispatching' | 'dispatched' | 'waiting' | 'settled' | 'failed' | 'cancelled';

export interface RuntimeRequestRecord {
  readonly request: ActiveTurnProviderRequestIdentityRef;
  readonly parentRequestId?: string;
  readonly scope: ScopeRef;
  readonly phase: RuntimeRequestLifecyclePhase;
  /** Immutable evidence attached to the observed lifecycle phase, never control state. */
  readonly evidenceRefs?: readonly EvidenceRef[];
}

/** Required acknowledgement before native Provider dispatch. */
export interface NativeRequestRegistration {
  readonly execution: ActiveTurnProviderExecutionIdentityRef;
  readonly record: RuntimeRequestRecord;
}

/** Returned only after this producer's admitted work actually finished. */
export interface ProviderProducerDrainResult {
  readonly execution: ActiveTurnProviderExecutionIdentityRef;
  readonly boundaryId: string;
  readonly requests: readonly {
    readonly request: ActiveTurnProviderRequestIdentityRef;
    readonly lastProducerSeq: number;
  }[];
}

export interface ChildInvocationRecord {
  readonly invocationId: string;
  readonly childTurnId: string;
  /** The pre-call checkpoint that anchors recovery before the child runs. */
  readonly checkpointReceiptRef: string;
  /** The typed assignment the dispatched child call is bound to. */
  readonly binding: ChildCallBinding;
  /**
   * The actual acquired execution instance when the producer received a real
   * pool lease. Legacy records without this field keep the relation unknown.
   */
  readonly incarnation?: TaskRuntimeIncarnation;
  /**
   * Set only after the parent receives the matching refined delivery and selects
   * it for adopted semantic context. Mutually exclusive with
   * `notSelectedResultSeq`.
   */
  readonly adoptedResultSeq?: number;
  /**
   * Set only after the parent makes a terminal decision not to select this exact
   * retained delivery for adopted semantic context. It references the same
   * accepted child delivery entry, so the returned delivery stays immutable
   * evidence. Mutually exclusive with `adoptedResultSeq`.
   */
  readonly notSelectedResultSeq?: number;
  /**
   * Set only for a review invocation after the review-result checkpoint is
   * durably committed. It is a separate reference from the pre-call
   * `checkpointReceiptRef`, so the dispatch checkpoint is never read back as the
   * persisted review result.
   */
  readonly postReviewCheckpointRef?: string;
}

export interface TurnCaptureCut {
  readonly pauseId: string;
  readonly lastSeq: number;
  readonly producersDrained: true;
  readonly frozenAt: string;
}

export interface CompletionRef {
  readonly requestId: string;
  readonly producerSeq: number;
  readonly effectRef?: string;
}

/** The accepted plan revision committed for one active turn. */
export interface TurnPlanBinding {
  readonly revisionId: string;
  readonly revisionCommitRef: JournalCommitRef;
}

/** The Runtime-owned business identity of one active turn. */
export interface ActiveTurnBinding {
  readonly admittedTurn: AdmittedTurn;
  readonly assignment: WorkAssignment;
  readonly execution: ActiveTurnProviderExecutionIdentityRef;
  readonly scope: ScopeRef;
  readonly acceptedPlan?: TurnPlanBinding;
}

/**
 * The immutable active-turn capture body. F2 saves this body. W2 completion
 * truth is referenced through completionRefs, never copied here.
 */
export interface ActiveTurnCaptureBody {
  readonly version: 1;
  readonly binding: ActiveTurnBinding;
  readonly initialInput: RawAsset;
  readonly entries: readonly AcceptedTurnEntry[];
  readonly requests: readonly RuntimeRequestRecord[];
  readonly childInvocations: readonly ChildInvocationRecord[];
  readonly checkpointPath: readonly string[];
  readonly cut: TurnCaptureCut;
  readonly completionRefs: readonly CompletionRef[];
}

/** Production control proof kept beside, rather than inside, raw content. */
export interface PreparedRecoveryCapture {
  readonly body: ActiveTurnCaptureBody;
  readonly controlRecordCount: number;
  readonly producerDrains: readonly ProviderProducerDrainResult[];
  readonly completionLookups: readonly CompletionReadInput[];
  readonly recovery: RecoveryHoldFacts;
}

export interface RecoveryAssetsReceipt {
  readonly commitIdentity: string;
  readonly journalReceiptRef: string;
  readonly commitFactDigest: string;
  readonly journalSeq: number;
  readonly recordDigest: string;
  readonly turnId: string;
  readonly boundaryId: string;
  readonly capture: RawAsset;
}

export interface RecoveryAssetsReadback {
  readonly receipt: RecoveryAssetsReceipt;
  readonly prepared: PreparedRecoveryCapture;
}


function assertNonEmptyString(value: unknown, label: string): asserts value is string {
  if (typeof value !== 'string' || value.trim() === '') throw new ContractError(`${label} must be a non-empty string`);
}

function assertPositiveSafeInteger(value: unknown, label: string): asserts value is number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1) throw new ContractError(`${label} must be a positive safe integer`);
}

function assertNonNegativeSafeInteger(value: unknown, label: string): asserts value is number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) throw new ContractError(`${label} must be a non-negative safe integer`);
}

function assertPlainObject(value: unknown, label: string): asserts value is Record<string, unknown> {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) throw new ContractError(`${label} must be an object`);
}

const FORBIDDEN_BOUNDARY_FIELDS = ['payload', 'metadata', 'summary', 'eventId'] as const;

function assertNoBusinessMirror(value: Record<string, unknown>, label: string): void {
  for (const field of FORBIDDEN_BOUNDARY_FIELDS) {
    if (Object.prototype.hasOwnProperty.call(value, field)) throw new ContractError(`${label} cannot carry ${field}`);
  }
}

function assertRawAsset(value: unknown, label: string): asserts value is RawAsset {
  assertPlainObject(value, label);
  assertEvidenceRef(value.ref as EvidenceRef);
  assertPlainObject(value.view, `${label} view`);
  const kind = value.view.kind;
  if (kind === 'content-part') assertNonNegativeSafeInteger(value.view.partIndex, `${label} view partIndex`);
  else if (kind === 'utf8-text' || kind === 'arguments') return;
  else if (kind === 'text-field' && (value.view.field === 'text' || value.view.field === 'delta')) return;
  else if (kind === 'thinking-field' && (value.view.field === 'thinking' || value.view.field === 'signature')) return;
  else if (kind === 'reasoning-item' && (value.view.selector === 'item-text' || value.view.selector === 'summary')) return;
  else throw new ContractError(`${label} view kind is invalid`);
}

function assertProviderExecution(value: unknown, label: string): asserts value is ActiveTurnProviderExecutionIdentityRef {
  assertPlainObject(value, label);
  assertNonEmptyString(value.runtimeId, `${label} runtimeId`);
  assertPositiveSafeInteger(value.executionEpoch, `${label} executionEpoch`);
}

function assertProviderRequestIdentity(value: unknown, label: string): asserts value is ActiveTurnProviderRequestIdentityRef {
  assertPlainObject(value, label);
  assertNonEmptyString(value.turnId, `${label} turnId`);
  assertNonEmptyString(value.requestId, `${label} requestId`);
  if (value.parentRequestId !== undefined) {
    assertNonEmptyString(value.parentRequestId, `${label} parentRequestId`);
    if (value.parentRequestId === value.requestId) throw new ContractError(`${label} parentRequestId cannot equal requestId`);
  }
}

const CONTENT_CHANNELS: readonly ContentUnitChannel[] = [
  'assistant-text', 'reasoning-text', 'reasoning-summary', 'reasoning-signature', 'tool-arguments',
];

function validateRawFact(fact: unknown, label: string): asserts fact is ProviderRawFact<AnyProviderExecutionIdentityRef> {
  assertPlainObject(fact, label);
  switch (fact.kind) {
    case 'usage': {
      if (fact.protocol !== 'responses' && fact.protocol !== 'openai' && fact.protocol !== 'anthropic') {
        throw new ContractError(`${label} protocol is invalid`);
      }
      if (fact.responseModel !== null) assertNonEmptyString(fact.responseModel, `${label} responseModel`);
      for (const key of ['inputTokens', 'outputTokens', 'cacheReadInputTokens', 'cacheCreationInputTokens'] as const) {
        const value = fact[key];
        if (value !== undefined) assertNonNegativeSafeInteger(value, `${label} ${key}`);
      }
      const capacity = fact.capacity;
      assertPlainObject(capacity, `${label} capacity`);
      if (capacity.state === 'known') {
        if (capacity.source !== 'rcc-models') throw new ContractError(`${label} capacity source is invalid`);
        if (typeof capacity.contextWindow !== 'number' || !Number.isSafeInteger(capacity.contextWindow) || capacity.contextWindow <= 0) {
          throw new ContractError(`${label} contextWindow must be a positive safe integer`);
        }
        for (const key of ['maxContextTokens', 'effectiveContextWindowPercent'] as const) {
          const value = capacity[key];
          if (value !== undefined && (typeof value !== 'number' || !Number.isFinite(value) || value <= 0)) {
            throw new ContractError(`${label} capacity ${key} must be a positive number`);
          }
        }
        if (typeof capacity.effectiveContextWindowPercent === 'number' && capacity.effectiveContextWindowPercent > 100) {
          throw new ContractError(`${label} effectiveContextWindowPercent cannot exceed 100`);
        }
      } else if (capacity.state === 'unknown') {
        if (typeof capacity.reason !== 'string' || !['no-capacity-source', 'no-response-model', 'model-not-in-catalog', 'catalog-unavailable', 'entry-without-capacity'].includes(capacity.reason)) {
          throw new ContractError(`${label} capacity reason is invalid`);
        }
      } else {
        throw new ContractError(`${label} capacity state is invalid`);
      }
      const timing = fact.timing;
      assertPlainObject(timing, `${label} timing`);
      if (timing.scope !== 'stream-observe-to-terminal') throw new ContractError(`${label} timing scope is invalid`);
      for (const key of ['startedAt', 'endedAt'] as const) {
        if (!isCanonicalInstant(timing[key])) throw new ContractError(`${label} timing ${key} must be a canonical instant`);
      }
      return;
    }
    case 'content': {
      assertNonEmptyString(fact.contentUnitId, `${label} contentUnitId`);
      if (!CONTENT_CHANNELS.includes(fact.channel as ContentUnitChannel)) throw new ContractError(`${label} channel is invalid`);
      if (fact.update !== 'delta' && fact.update !== 'full') throw new ContractError(`${label} update is invalid`);
      assertRawAsset(fact.content, `${label} content`);
      if (typeof fact.complete !== 'boolean') throw new ContractError(`${label} complete must be a boolean`);
      if (fact.replacesUnitIds !== undefined) {
        if (fact.update !== 'full') throw new ContractError(`${label} replacesUnitIds requires update full`);
        if (!Array.isArray(fact.replacesUnitIds) || fact.replacesUnitIds.length === 0) throw new ContractError(`${label} replacesUnitIds must be a non-empty array`);
        for (const unitId of fact.replacesUnitIds) assertNonEmptyString(unitId, `${label} replacesUnitIds entry`);
      }
      return;
    }
    case 'content-complete': {
      assertNonEmptyString(fact.contentUnitId, `${label} contentUnitId`);
      return;
    }
    case 'tool-call': {
      assertNonEmptyString(fact.contentUnitId, `${label} contentUnitId`);
      assertPlainObject(fact.call, `${label} call`);
      assertNonEmptyString(fact.call.callId, `${label} call.callId`);
      assertNonEmptyString(fact.call.toolId, `${label} call.toolId`);
      assertNonEmptyString(fact.call.continuationRef, `${label} call.continuationRef`);
      assertRawAsset(fact.rawArguments, `${label} rawArguments`);
      if (fact.complete !== true) throw new ContractError(`${label} tool call must be complete`);
      return;
    }
    case 'tool-result': {
      assertNonEmptyString(fact.contentUnitId, `${label} contentUnitId`);
      assertNonEmptyString(fact.callId, `${label} callId`);
      assertNonEmptyString(fact.continuationRef, `${label} continuationRef`);
      assertPlainObject(fact.result, `${label} result`);
      // The tool result carries the producing execution identity. Validate it with
      // the single contract identity validator so a taskless helper result (full
      // helper identity, no task/cycle) and a legacy Task result both pass, while a
      // half-formed or mixed identity is rejected before the fact is accepted.
      assertProviderExecutionIdentity(fact.result as unknown as AnyProviderExecutionIdentityRef);
      assertNonEmptyString(fact.result.callId, `${label} result.callId`);
      if (fact.result.callId !== fact.callId) throw new ContractError(`${label} result.callId must match callId`);
      assertRawAsset(fact.rawOutput, `${label} rawOutput`);
      if (fact.complete !== true) throw new ContractError(`${label} tool result must be complete`);
      return;
    }
    case 'request-complete': {
      if (fact.terminal !== 'completed' && fact.terminal !== 'incomplete' && fact.terminal !== 'failed' && fact.terminal !== 'cancelled') {
        throw new ContractError(`${label} terminal is invalid`);
      }
      if (fact.error !== undefined) {
        assertPlainObject(fact.error, `${label} error`);
        assertNonEmptyString(fact.error.code, `${label} error.code`);
      }
      return;
    }
    default:
      throw new ContractError(`${label} kind is invalid`);
  }
}

export function validateRawFactEnvelope(input: unknown): asserts input is RawFactEnvelope<AnyProviderExecutionIdentityRef> {
  assertPlainObject(input, 'raw fact envelope');
  assertNoBusinessMirror(input, 'raw fact envelope');
  assertProviderExecution(input.execution, 'raw fact execution');
  assertPlainObject(input.scope, 'raw fact scope');
  assertScope(input.scope.organId as ScopeRef['organId'], 'organ');
  assertProviderRequestIdentity(input.request, 'raw fact request');
  assertPositiveSafeInteger(input.producerSeq, 'raw fact producerSeq');
  validateRawFact(input.fact, 'raw fact');
  // A tool-result fact must belong to the same runtime instance and epoch as its
  // envelope. Otherwise a result produced by another execution could be durably
  // persisted under this request's acceptance order.
  if (input.fact.kind === 'tool-result'
    && (input.fact.result.runtimeId !== input.execution.runtimeId
      || input.fact.result.executionEpoch !== input.execution.executionEpoch)) {
    throw new ContractError('raw fact tool result execution does not match envelope execution');
  }
}

export function validateAcceptedRawFact(input: unknown): asserts input is AcceptedRawFact<AnyProviderExecutionIdentityRef> {
  assertPlainObject(input, 'accepted raw fact');
  assertPositiveSafeInteger(input.seq, 'accepted raw fact seq');
  validateRawFactEnvelope(input.envelope);
}

