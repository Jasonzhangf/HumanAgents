import { canonicalJsonStringify } from '../../../contracts/src/index.js';
import { validateJournalCommitRef, type JournalCommitRef } from '../../../contracts/src/i2-history.js';
import type { NativeSegmentSaveSourceV2 } from '../../../contracts/src/active-turn-segments.js';
import type {
  AdmittedTurnIdentity,
  Checkpoint,
  CheckpointTimeAuthorityMetadata,
  DurablePhaseOutcome,
  EvidenceRef,
  RecoveryHoldFacts,
} from '../../../contracts/src/index.js';

import {
  projectAdmittedTurnIdentityV1,
  type AcceptedSemanticViewInputV1,
  type AdoptedChildSourceV2,
  type FourPartSemanticViewV1,
  type SemanticHistoryExactLookupV1,
  type SemanticHistoryKeyInputV1,
  type SemanticHistoryRecoveryV1,
  type SemanticViewAcceptanceV1,
} from '../context/semantic-history.js';

export type { NativeSegmentSaveSourceV2 } from '../../../contracts/src/active-turn-segments.js';

/** The five durable native save phases, in their only valid execution order. */
export const NATIVE_SAVE_PHASES = [
  'recovery-assets',
  'checkpoint',
  'closure',
  'context-view',
  'history-publication',
] as const;

export type NativeSavePhase = (typeof NATIVE_SAVE_PHASES)[number];

/**
 * Exact identity of one v1 native save. A save is recovered by this key alone;
 * no latest-window selection is allowed. It carries no `version` field so the
 * existing v1 records and readers keep their original bytes and semantics.
 */
export interface NativeSaveKeyV1 {
  readonly turn: AdmittedTurnIdentity;
  readonly boundaryId: string;
  readonly checkpoint: Pick<Checkpoint, 'id' | 'scope'>;
}

/**
 * Exact identity of one resumed-segment native save. It adds the explicit
 * version-2 segment discriminator so two segments of the same original
 * business turn stay distinct even when they share a boundary string. The
 * original turn identity stays the immutable admission; the segment carries
 * only its id and the actual opened commit receipt.
 */
export interface NativeSegmentSaveKeyV2 {
  readonly version: 2;
  readonly turn: AdmittedTurnIdentity;
  readonly segment: {
    readonly segmentId: string;
    readonly openedCommitRef: JournalCommitRef;
  };
  readonly boundaryId: string;
  readonly checkpoint: Pick<Checkpoint, 'id' | 'scope'>;
}

export type NativeSaveKey = NativeSaveKeyV1 | NativeSegmentSaveKeyV2;

export type NativeSaveDigest = `sha256:${string}`;

/** Fields every native save intent fixes before phase work starts. */
interface NativeSaveIntentCommon {
  readonly ownerId: string;
  readonly recoveryResponsibilityRef: RecoveryHoldFacts['recoveryResponsibilityRef'];
  readonly inputIntentDigest: string;
  readonly unresolvedOperationRefs: RecoveryHoldFacts['unresolvedOperationRefs'];
  readonly rawTurnRefs: RecoveryHoldFacts['rawTurnRefs'];
  readonly firstErrorRef?: RecoveryHoldFacts['firstErrorRef'];
  readonly laterErrorRefs: RecoveryHoldFacts['laterErrorRefs'];
}

/**
 * Control record persisted before v1 phase work starts. It fixes the turn,
 * boundary, checkpoint, owner, recovery responsibility and input intent so a
 * retry cannot mint a new identity from current time or current state.
 */
export interface NativeSaveIntentV1 extends NativeSaveIntentCommon {
  readonly key: NativeSaveKeyV1;
  readonly recoveryAssets: NativeRecoveryAssetsSelectors;
  readonly checkpoint: NativeCheckpointSelectors;
  readonly closure: NativeClosureSelectors;
  readonly contextView: NativeContextViewSelectors;
  readonly historyPublication: NativeHistoryPublicationSelectors;
}

/**
 * Control record persisted before resumed-segment phase work starts. It carries
 * the actual source bundle A read from the Journal, and only the inputs that
 * already exist before the save. The context-view and history-publication
 * selectors derive from this key plus actual prior-phase readbacks; no future
 * checkpoint relationship, publication receipt or progress sequence is fixed
 * here.
 */
export interface NativeSegmentSaveIntentV2 extends NativeSaveIntentCommon {
  readonly key: NativeSegmentSaveKeyV2;
  readonly source: NativeSegmentSaveSourceV2;
  readonly recoveryAssets: NativeSegmentRecoveryAssetsSelectorsV2;
  readonly checkpoint: NativeCheckpointSelectors;
  readonly closure: NativeClosureSelectors;
  readonly contextView: NativeSegmentContextViewSelectorsV2;
}

export type NativeSaveIntent = NativeSaveIntentV1 | NativeSegmentSaveIntentV2;

export function isNativeSegmentSaveIntentV2(intent: NativeSaveIntent): intent is NativeSegmentSaveIntentV2 {
  return 'version' in intent.key && intent.key.version === 2;
}

/**
 * Resumed-segment recovery-assets input. It points at the canonical source
 * bundle and the current producer cut; it never copies grant, permission or
 * registration truth.
 */
export interface NativeSegmentRecoveryAssetsSelectorsV2 {
  readonly source: NativeSegmentSaveSourceV2;
  readonly boundaryId: string;
  /** Actual producer cut selector owned by the capture producer, not a mirror. */
  readonly captureRef: string;
}

/**
 * Resumed-segment context-view input. It fixes only pre-save semantic inputs.
 * A reads the actual checkpoint relationship during the phase and then builds
 * the version-2 accepted view; the relationship is never pre-created here.
 */
export interface NativeSegmentContextViewSelectorsV2 {
  readonly source: NativeSegmentSaveSourceV2;
  readonly acceptance: SemanticViewAcceptanceV1;
  readonly semantics: FourPartSemanticViewV1;
  readonly adoptedChildren: readonly AdoptedChildSourceV2[];
  readonly recovery: SemanticHistoryRecoveryV1;
}

export interface NativeRecoveryAssetsSelectors {
  readonly turnId: string;
  readonly boundaryId: string;
  /** Actual producer cut selector owned by the capture producer, not a mirror. */
  readonly captureRef: string;
}

export interface NativeCheckpointSelectors {
  readonly checkpoint: Checkpoint;
  readonly timeAuthority: CheckpointTimeAuthorityMetadata;
  readonly previousCheckpointId: Checkpoint['previousCheckpointId'];
  readonly acceptedAt: string;
}

export interface NativeClosureSelectors {
  readonly closureId: string;
  readonly checkpoint: Pick<Checkpoint, 'id' | 'scope'>;
  readonly source: 'agent-tool' | 'harness-control' | 'recovery';
  readonly closureSummary: string;
  readonly closureEvidenceRefs: readonly EvidenceRef[];
}

export interface NativeContextViewSelectors {
  readonly key: SemanticHistoryKeyInputV1;
  readonly accepted: AcceptedSemanticViewInputV1;
}

export interface NativeHistoryPublicationSelectors {
  readonly key: SemanticHistoryKeyInputV1;
  readonly exactLookup: SemanticHistoryExactLookupV1;
}

/**
 * Durable progress projection of one native save. It records which phases are
 * committed and the original recovery responsibility; it is never a second
 * source of phase truth.
 */
export interface NativeSaveProgress {
  readonly intentCommitRef: JournalCommitRef;
  readonly key: NativeSaveKey;
  readonly intentDigest: string;
  readonly phases: readonly DurablePhaseOutcome[];
  readonly firstErrorRef?: string;
  readonly laterErrorRefs: readonly string[];
  readonly unresolvedOperationRefs: readonly string[];
}

export type NativeSaveProgressReadback =
  | { readonly state: 'found'; readonly progress: NativeSaveProgress }
  | { readonly state: 'absent'; readonly verifiedThrough: JournalCommitRef | null }
  | { readonly state: 'unknown'; readonly recoveryRef: string };

/**
 * Progress persistence boundary. `absent` must be a verified exact absence;
 * an unreadable or corrupt progress record is `unknown`.
 */
export interface NativeSaveProgressPort {
  begin(intent: NativeSaveIntent): Promise<JournalCommitRef>;

  /** Legacy records without the complete immutable input remain held. */
  readIntentExact?(key: NativeSaveKey): Promise<
    | { readonly state: 'found'; readonly intent: NativeSaveIntent; readonly commitRef: JournalCommitRef }
    | { readonly state: 'absent'; readonly verifiedThrough: JournalCommitRef | null }
    | { readonly state: 'unknown'; readonly recoveryRef: string }
  >;

  readExact(key: NativeSaveKey): Promise<NativeSaveProgressReadback>;

  recordProgress(progress: NativeSaveProgress): Promise<JournalCommitRef>;
}

export interface NativeSavePhaseReceipt {
  readonly phase: NativeSavePhase;
  readonly commitIdentity: string;
  readonly journalReceiptRef: string;
  readonly journalSeq: number;
  readonly recordDigest: string;
  readonly committedAt: string;
  readonly intentDigest: string;
  readonly timeAuthority: CheckpointTimeAuthorityMetadata;
}

/**
 * One typed phase endpoint. Each stage owner implements commit and an exact
 * readback keyed by the same native save intent; a readback must never fall
 * back to the latest record.
 */
export interface NativeSaveStagePort {
  commit(input: NativeSaveIntent): Promise<NativeSavePhaseReceipt>;

  readExact(input: NativeSaveIntent): Promise<NativeSavePhaseReceipt | null>;
}

export type NativeSavePorts = { readonly [Phase in NativeSavePhase]: NativeSaveStagePort };

async function sha256Hex(value: string): Promise<string> {
  return value;
}

/** The one canonical v2 key encoder. */
export async function nativeSegmentSaveKeyDigestV2(key: NativeSegmentSaveKeyV2): Promise<NativeSaveDigest> {
  if (key.version !== 2) throw new Error('native segment save key version must be 2');
  return `sha256:${await sha256Hex(canonicalJsonStringify({ domain: 'humanagent.native-segment-save-key.v2', key }))}`;
}

/** The one canonical v2 intent digest. */
export async function nativeSegmentSaveIntentDigestV2(
  intent: NativeSegmentSaveIntentV2,
): Promise<NativeSaveDigest> {
  return `sha256:${await sha256Hex(canonicalJsonStringify({
    domain: 'humanagent.native-segment-save-intent.v2',
    key: intent.key,
    source: intent.source,
    recoveryAssets: intent.recoveryAssets,
    checkpoint: intent.checkpoint,
    closure: intent.closure,
    contextView: intent.contextView,
    ownerId: intent.ownerId,
    recoveryResponsibilityRef: intent.recoveryResponsibilityRef,
    unresolvedOperationRefs: intent.unresolvedOperationRefs,
    rawTurnRefs: intent.rawTurnRefs,
    firstErrorRef: intent.firstErrorRef ?? null,
    laterErrorRefs: intent.laterErrorRefs,
  }))}`;
}
