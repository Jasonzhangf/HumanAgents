import { ContractError } from './errors.js';
import type { CheckpointControlInputIdentity } from './checkpoint-controls.js';
import type { JournalCommitRef } from './i2-history.js';
import type { TaskRuntimeIncarnation } from './framework.js';
import type { CompletionReadInput } from './operation-completion.js';
import type { RecoveryHoldFacts } from './native-reasoning.js';
import type { AdmittedTurn, EvidenceRef, ScopeRef, WorkAssignment } from './index.js';
import type {
  AcceptedTurnEntry,
  ActiveTurnBinding,
  ActiveTurnCaptureBody,
  ActiveTurnProviderExecutionIdentityRef,
  ActiveTurnProviderRequestIdentityRef,
  ChildInvocationRecord,
  ProviderProducerDrainResult,
  RawAsset,
  RuntimeRequestRecord,
  TurnCaptureCut,
} from './active-turn-context.js';

/**
 * Same-business-turn execution segments. v1 `ActiveTurnCaptureBody` binds one
 * business admission to one execution epoch, and its validators reject
 * cross-epoch entries. A resumed epoch therefore appends a new immutable
 * segment record instead of rewriting the original binding or relabeling raw.
 *
 * This module defines the shared types, validators and commit discriminator
 * only. The physical commit, exact-turn decode and immutable recovery-asset
 * backing stay with the Journal (J1) owner; D owns no second store.
 */

/** Version of the appended segment record set. Distinct from capture body v1. */
export const ACTIVE_TURN_SEGMENT_SCHEMA_VERSION = 2;

/** Identity of one immutable execution segment within a single business turn. */
export interface ActiveTurnSegmentIdentity {
  readonly businessTurnId: string;
  readonly segmentId: string;
  readonly executionEpoch: number;
}

/**
 * The original immutable business admission a resumed segment continues. It
 * points at the original `binding-opened` commit and the original execution
 * identity; it never creates a new `AdmittedTurn`.
 */
export interface OriginalBusinessTurnRef {
  readonly businessTurnId: string;
  /** Commit receipt of the original `binding-opened` record. Never rewritten. */
  readonly bindingCommitRef: JournalCommitRef;
  /** Original execution identity; the first segment keeps this epoch. */
  readonly execution: ActiveTurnProviderExecutionIdentityRef;
}

/**
 * Durable anchor of a predecessor segment that was opened and appended records
 * but never committed a v2 recovery-assets receipt. `openedCommitRef` is the real
 * `segment-opened` commit of that segment; `recordsThroughCommitRef` is its last
 * committed record, or the opened commit itself when it committed no record yet.
 * The anchor is a location, not a capture: it carries no pause, drain or freeze
 * fact, and it never claims the segment was saved.
 */
export interface ActiveTurnSegmentInterruptedAnchor {
  readonly openedCommitRef: JournalCommitRef;
  readonly recordsThroughCommitRef: JournalCommitRef;
}

/**
 * Durable anchor of an original turn that opened and appended records but never
 * committed a v1 capture. `bindingCommitRef` is the real `binding-opened` commit;
 * `recordsThroughCommitRef` is the last committed `active-turn:<businessTurnId>:*`
 * record. The anchor is a location, not a capture, and never claims a save.
 */
export interface ActiveTurnInitialOpenAnchor {
  readonly bindingCommitRef: JournalCommitRef;
  readonly recordsThroughCommitRef: JournalCommitRef;
}

/**
 * Exact predecessor link: the segment this one resumes, closed by exactly one
 * real fact. Field presence expresses the exclusive-or, so the captured branch
 * keeps its original byte shape and gains no discriminator. The runtime validator,
 * not the `never` fields, rejects a record that carries more than one fact or none.
 */
export type ActiveTurnSegmentPredecessorRef =
  | {
      readonly segmentId: string;
      /** Exact J1 recovery-assets receipt that closed the predecessor segment. */
      readonly recoveryAssetsReceiptRef: string;
      readonly interrupted?: never;
      readonly initialOpen?: never;
    }
  | {
      readonly segmentId: string;
      readonly recoveryAssetsReceiptRef?: never;
      /** Durable anchor of an opened but unsaved predecessor segment. */
      readonly interrupted: ActiveTurnSegmentInterruptedAnchor;
      readonly initialOpen?: never;
    }
  | {
      readonly segmentId: string;
      readonly recoveryAssetsReceiptRef?: never;
      readonly interrupted?: never;
      /** Durable anchor of the original turn that was never captured. */
      readonly initialOpen: ActiveTurnInitialOpenAnchor;
    };

/** Real binding of one execution segment. The incarnation is the actual handle. */
export interface ActiveTurnSegmentBinding {
  readonly businessTurnRef: OriginalBusinessTurnRef;
  readonly assignment: WorkAssignment;
  readonly execution: ActiveTurnProviderExecutionIdentityRef;
  readonly incarnation: TaskRuntimeIncarnation;
  readonly scope: ScopeRef;
}

/**
 * The complete typed segment-open intent. D-S builds it from the immutable
 * first capture and the committed chain after every read-only check, then hands
 * it to the current-authority admission. The admission registers this exact
 * work and derives the intent identity; the intent never carries a fabricated
 * grant or registration commit.
 */
export interface ActiveTurnSegmentOpenIntent {
  readonly businessTurnRef: OriginalBusinessTurnRef;
  readonly segmentId: string;
  /** Real chain tail (or the derived initial segment) and its exact receipt. */
  readonly predecessor: ActiveTurnSegmentPredecessorRef;
  readonly binding: ActiveTurnSegmentBinding;
  /** The unique original input asset; never a second copy. */
  readonly initialInput: RawAsset;
}

/**
 * Exact read of one segment's recovery-assets receipt. A failed or unknown
 * receipt keeps the recovery obligation; the consumer never chooses the latest
 * state or replays an effect.
 */
export type ActiveTurnSegmentRecoveryReceiptRead =
  | { readonly status: 'exact'; readonly recoveryAssetsReceiptRef: string }
  | { readonly status: 'interrupted'; readonly anchor: ActiveTurnSegmentInterruptedAnchor }
  | { readonly status: 'initial-open'; readonly anchor: ActiveTurnInitialOpenAnchor }
  | { readonly status: 'failed'; readonly reason: string }
  | { readonly status: 'unknown'; readonly reason: string };

/** The appendable record that opens one resumed execution segment. */
export interface ResumedTurnSegmentOpened {
  readonly kind: 'segment-opened';
  readonly segmentId: string;
  readonly businessTurnRef: OriginalBusinessTurnRef;
  readonly predecessor: ActiveTurnSegmentPredecessorRef;
  readonly binding: ActiveTurnSegmentBinding;
  /** Exact durable grant commit that admitted the work. */
  readonly authorityCommitRef: JournalCommitRef;
  /** Exact business reservation commit; a distinct fact from the grant commit. */
  readonly businessRegistrationCommitRef: JournalCommitRef;
  /** Stable identity of this segment-open work; binds business turn + segment. */
  readonly requestRef: string;
  /** Intent identity registered for this segment; its requestRef equals requestRef. */
  readonly inputIdentity: CheckpointControlInputIdentity;
}

/**
 * Narrow segment capture v2. It holds only the new epoch's entries, references
 * the unique original input asset and keeps the exact predecessor receipt link.
 * It never copies or relabels the old segment's raw.
 */
export interface ActiveTurnSegmentCaptureV2 {
  readonly version: typeof ACTIVE_TURN_SEGMENT_SCHEMA_VERSION;
  /** Locates this segment within the business turn; part of the commit identity. */
  readonly segmentId: string;
  readonly businessTurnRef: OriginalBusinessTurnRef;
  readonly binding: ActiveTurnSegmentBinding;
  /** References the unique original input asset; never a second copy. */
  readonly initialInput: RawAsset;
  readonly entries: readonly AcceptedTurnEntry[];
  readonly requests: readonly RuntimeRequestRecord[];
  readonly childInvocations: readonly ChildInvocationRecord[];
  readonly cut: TurnCaptureCut;
  readonly predecessor: ActiveTurnSegmentPredecessorRef;
}

/**
 * Narrow prepared segment capture. It reuses the real control proof of the
 * prepared v1 capture (record count, producer drains, completion lookups,
 * recovery holds) for the current segment. It never copies completion results or
 * alignment facts.
 */
export interface PreparedActiveTurnSegmentCaptureV2 {
  readonly body: ActiveTurnSegmentCaptureV2;
  readonly controlRecordCount: number;
  readonly producerDrains: readonly ProviderProducerDrainResult[];
  readonly completionLookups: readonly CompletionReadInput[];
  readonly recovery: RecoveryHoldFacts;
}

/** Exact read of the immutable first (v1) capture plus its binding commit. */
export interface ActiveTurnInitialSegmentCapture {
  readonly bindingCommitRef: JournalCommitRef;
  readonly body: ActiveTurnCaptureBody;
}

/** Exact read of the immutable first (v1) capture, tagged for the source union. */
export interface ActiveTurnCapturedInitialSource extends ActiveTurnInitialSegmentCapture {
  readonly kind: 'captured';
}

/**
 * Root source for a turn that opened in v1 but never captured. The binding and
 * initial input come from the exact active-turn prefix; the anchor locates that
 * prefix in the Journal and is never a synthetic capture.
 */
export interface ActiveTurnInitialOpenSegmentSource {
  readonly kind: 'initial-open';
  readonly anchor: ActiveTurnInitialOpenAnchor;
  readonly binding: ActiveTurnBinding;
  readonly initialInput: RawAsset;
}

/** Explicit source of one business turn's initial segment. */
export type ActiveTurnInitialSegmentSource =
  | ActiveTurnCapturedInitialSource
  | ActiveTurnInitialOpenSegmentSource;

/**
 * Initial segment form carried by the ordered chain read. The captured branch
 * carries only the body because the chain's `businessTurnRef` already names the
 * binding commit. The initial-open branch carries its full source because no
 * v1 capture exists.
 */
export type ActiveTurnSegmentChainInitial =
  | { readonly kind: 'captured'; readonly body: ActiveTurnCaptureBody }
  | ActiveTurnInitialOpenSegmentSource;

/**
 * Canonical source bundle for one resumed-segment native save. It is a read
 * result assembled by the App/Journal owner, not a grant, permission or second
 * admission record. Native save and semantic history must import this same
 * type so neither owner duplicates the shared v2 source shape.
 */
export interface NativeSegmentSaveSourceV2 {
  readonly originalAdmittedTurn: AdmittedTurn;
  readonly originalBusinessTurnRef: OriginalBusinessTurnRef;
  readonly opened: ResumedTurnSegmentOpened;
  readonly openedCommitRef: JournalCommitRef;
}

/** Immutable cold read of one business turn's ordered segment chain. */
export interface ActiveTurnSegmentChainRead {
  readonly businessTurnRef: OriginalBusinessTurnRef;
  readonly initial: ActiveTurnSegmentChainInitial;
  readonly segments: readonly ResumedTurnSegmentOpened[];
}

/**
 * Durable commit identity for one record inside a segment. The segment id is
 * part of the identity so different epochs cannot collide on request ids or
 * producer sequences that repeat across epochs.
 */
export function activeTurnSegmentCommitId(segmentId: string, discriminator: string): string {
  if (!segmentId.trim()) throw new ContractError('segment commit id requires a segment id');
  if (!discriminator.trim()) throw new ContractError('segment commit id requires a discriminator');
  return `active-turn-segment:${segmentId}:${discriminator}`;
}

/**
 * Derive the original business turn reference from the immutable v1 binding.
 * This is the identity source for the initial segment; it never writes a
 * second `binding-opened` record. The initial segment id is the original
 * business turn id, so the first resumed segment precede-links it directly.
 */
export function originalBusinessTurnRef(
  bindingCommitRef: JournalCommitRef,
  body: ActiveTurnCaptureBody,
): OriginalBusinessTurnRef {
  return {
    businessTurnId: body.binding.admittedTurn.turnId,
    bindingCommitRef: { ...bindingCommitRef },
    execution: { ...body.binding.execution },
  };
}

/**
 * Derive the original business turn reference from an exact v1 binding read.
 * The binding commit is the real `binding-opened` receipt; this function never
 * writes a second admission or capture.
 */
export function originalBusinessTurnRefFromBinding(
  bindingCommitRef: JournalCommitRef,
  binding: ActiveTurnBinding,
): OriginalBusinessTurnRef {
  return {
    businessTurnId: binding.admittedTurn.turnId,
    bindingCommitRef: { ...bindingCommitRef },
    execution: { ...binding.execution },
  };
}


