import {
  canonicalJsonStringify,
  checkpointCommitIdentityV2,
  scopeDigest,
  type AdmittedTurn,
  type AdmittedTurnIdentity,
  type CanonicalUtcInstant,
  type Checkpoint,
  type CheckpointCommitIdentityV2,
  type CheckpointReceiptRelationshipV1,
  type CheckpointTimeAuthorityMetadata,
  type EvidenceRef,
  type JournalCommitRef,
  type RawAsset,
  type RecoveryHoldFacts,
  type ScopeRef,
} from '../../../contracts/src/index.js';
import type { NativeSegmentSaveSourceV2 } from '../../../contracts/src/active-turn-segments.js';
import { activeTurnCommitId } from './active-turn-journal.js';

/**
 * Runtime-local semantic-history contract. It owns the accepted-view input
 * shape, the two durable phase identities and their fixed intent encodings, the
 * explicit four-part projection, and the committed output D consumes.
 *
 * This module is a pure contract boundary. It does not write a Journal, asset
 * store or checkpoint. A caller must still commit the exact records and verify
 * their receipts through the App persistence owner.
 */

export type SemanticHistoryDigestV1 = `sha256:${string}`;
export type SemanticContextViewIdentityV1 = `context-view:v1:${string}`;
export type SemanticHistoryPublicationIdentityV1 = `history-publication:v1:${string}`;

export class SemanticHistoryError extends Error {
  constructor(readonly code: string, message: string) {
    super(message);
    this.name = 'SemanticHistoryError';
  }
}

function fail(code: string, message: string): never {
  throw new SemanticHistoryError(code, message);
}

function sameAdmittedTurnIdentity(left: AdmittedTurnIdentity, right: AdmittedTurnIdentity): boolean {
  return left.turnId === right.turnId
    && left.workAssignmentRef === right.workAssignmentRef
    && left.taskRef.scope === right.taskRef.scope
    && left.taskRef.value === right.taskRef.value
    && sameScopeRef(left.scopeRef, right.scopeRef)
    && left.cycleRef.scope === right.cycleRef.scope
    && left.cycleRef.value === right.cycleRef.value
    && left.inputRevision === right.inputRevision
    && left.directiveRevision === right.directiveRevision
    && left.executionEpoch === right.executionEpoch
    && left.runtimeBindingRef === right.runtimeBindingRef
    && left.permissionRevision === right.permissionRevision;
}

function sameScopedIdValue(
  left: { readonly scope: string; readonly value: string } | undefined,
  right: { readonly scope: string; readonly value: string } | undefined,
): boolean {
  return left?.scope === right?.scope && left?.value === right?.value;
}

function sameScopeRef(left: ScopeRef, right: ScopeRef): boolean {
  return sameScopedIdValue(left.organId, right.organId)
    && sameScopedIdValue(left.taskId, right.taskId)
    && sameScopedIdValue(left.cycleId, right.cycleId)
    && sameScopedIdValue(left.operationId, right.operationId);
}

function scopeTuple(scope: ScopeRef): readonly (string | null)[] {
  return [
    scope.organId.value,
    scope.taskId?.value ?? null,
    scope.cycleId?.value ?? null,
    scope.operationId?.value ?? null,
  ];
}

function admittedTurnIdentityTuple(turn: AdmittedTurnIdentity): readonly unknown[] {
  return [
    turn.turnId,
    turn.workAssignmentRef,
    [turn.taskRef.scope, turn.taskRef.value],
    scopeTuple(turn.scopeRef),
    [turn.cycleRef.scope, turn.cycleRef.value],
    turn.inputRevision,
    turn.directiveRevision,
    turn.executionEpoch,
    turn.runtimeBindingRef,
    turn.permissionRevision,
  ];
}

function journalCommitRefTuple(ref: JournalCommitRef): readonly unknown[] {
  return [ref.commitId, ref.journalSeq, ref.recordDigest];
}

function nativeSegmentSaveSourceTuple(source: NativeSegmentSaveSourceV2): readonly unknown[] {
  return [
    admittedTurnIdentityTuple(projectAdmittedTurnIdentityV1(source.originalAdmittedTurn)),
    canonicalJsonStringify(source.originalBusinessTurnRef),
    canonicalJsonStringify(source.opened),
    journalCommitRefTuple(source.openedCommitRef),
  ];
}

function semanticHistoryKeyTupleV1(key: SemanticHistoryKeyV1): readonly unknown[] {
  return ['semantic-history-key/v1', admittedTurnIdentityTuple(key.turn), key.checkpointIdentity];
}

function evidenceRefTuple(evidence: EvidenceRef): readonly unknown[] {
  return [
    evidence.evidenceId.scope,
    evidence.evidenceId.value,
    evidence.kind,
    evidence.source,
    evidence.locator,
    evidence.digest ?? null,
    scopeTuple(evidence.scope),
  ];
}

function acceptanceTuple(acceptance: SemanticViewAcceptanceV1): readonly unknown[] {
  return [
    acceptance.ownerId,
    acceptance.acceptanceRef,
    acceptance.sourceEvidenceRefs.map(evidenceRefTuple),
  ];
}

function assetDescriptorTuple(descriptor: SemanticAssetDescriptorV1): readonly unknown[] {
  return [descriptor.assetId, descriptor.digest, descriptor.locator, descriptor.size];
}

function checkpointBindingTuple(relationship: CheckpointReceiptRelationshipV1): readonly unknown[] {
  return [
    [relationship.checkpoint.id.scope, relationship.checkpoint.id.value],
    scopeTuple(relationship.checkpoint.scope),
    relationship.envelope.version,
    relationship.envelope.identity,
    relationship.envelope.committedAt,
    relationship.envelope.timeAuthority.source,
    relationship.envelope.timeAuthority.owner,
    relationship.envelope.timeAuthority.authorityRef,
    relationship.envelope.intentDigest,
    relationship.receipt.commitIdentity,
    relationship.receipt.checkpointRef,
    relationship.receipt.journalReceiptRef,
    relationship.receipt.committedAt,
    relationship.receipt.timeAuthority.source,
    relationship.receipt.timeAuthority.owner,
    relationship.receipt.timeAuthority.authorityRef,
    relationship.checkpointSeq,
    relationship.journalSeq,
    relationship.recordDigest,
  ];
}

function adoptedChildTuple(child: AdoptedChildSourceV1): readonly unknown[] {
  return [
    admittedTurnIdentityTuple(child.parentTurn),
    child.invocationId,
    child.childTurnId,
    child.deliverySeq,
    child.adoptionCommitId,
    child.deliveryCommitId,
    child.kind,
    [child.refinedDelivery.ref.evidenceId.scope, child.refinedDelivery.ref.evidenceId.value,
      child.refinedDelivery.ref.kind, child.refinedDelivery.ref.source, child.refinedDelivery.ref.locator,
      child.refinedDelivery.ref.digest ?? null, scopeTuple(child.refinedDelivery.ref.scope),
      child.refinedDelivery.view],
    child.preCallCheckpointRef,
    child.postReviewCheckpointRef ?? null,
  ];
}

function adoptedChildTupleV2(child: AdoptedChildSourceV2): readonly unknown[] {
  return [child.segmentId, ...adoptedChildTuple(child)];
}

function recoveryTuple(recovery: SemanticHistoryRecoveryV1): readonly unknown[] {
  return [
    recovery.recoveryStateRef,
    recovery.recoveryResponsibilityRef,
    recovery.unresolvedOperationRefs,
    recovery.firstErrorRef ?? null,
    recovery.laterErrorRefs,
  ];
}

function contextViewReceiptTuple(input: SemanticHistoryPublicationIntentInputV1['contextView']): readonly unknown[] {
  return [
    input.identity,
    input.receipt.phase,
    input.receipt.journalReceiptRef,
    input.receipt.journalSeq,
    input.receipt.recordDigest,
  ];
}

async function sha256Hex(value: string): Promise<string> {
  const bytes = new TextEncoder().encode(value);
  const digest = await globalThis.crypto.subtle.digest('SHA-256', bytes);
  return Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, '0')).join('');
}

async function sha256Digest(value: string): Promise<SemanticHistoryDigestV1> {
  return `sha256:${await sha256Hex(value)}`;
}

export type SemanticPhase = 'context-view' | 'history-publication';

export interface FourPartSemanticViewV1 {
  readonly goal: string;
  readonly actions: string;
  readonly result: string;
  readonly nextStep: string;
}

export interface SemanticViewAcceptanceV1 {
  readonly ownerId: string;
  readonly acceptanceRef: string;
  readonly sourceEvidenceRefs: readonly EvidenceRef[];
}

export interface SemanticHistoryRecoveryV1 {
  readonly recoveryStateRef: AdmittedTurn['recoveryStateRef'];
  readonly recoveryResponsibilityRef: RecoveryHoldFacts['recoveryResponsibilityRef'];
  readonly unresolvedOperationRefs: RecoveryHoldFacts['unresolvedOperationRefs'];
  readonly firstErrorRef?: RecoveryHoldFacts['firstErrorRef'];
  readonly laterErrorRefs: RecoveryHoldFacts['laterErrorRefs'];
}

export interface SemanticAssetDescriptorV1 {
  readonly assetId: string;
  readonly digest: SemanticHistoryDigestV1;
  readonly locator: string;
  readonly size: number;
}

export interface SemanticAssetBodyV1 {
  readonly version: 1;
  readonly semantics: FourPartSemanticViewV1;
}

export interface AdoptedChildSourceV1 {
  readonly parentTurn: AdmittedTurnIdentity;
  readonly invocationId: string;
  readonly childTurnId: string;
  readonly deliverySeq: number;
  readonly adoptionCommitId: string;
  readonly deliveryCommitId: string;
  readonly kind: 'execution' | 'review';
  readonly refinedDelivery: RawAsset;
  readonly preCallCheckpointRef: string;
  readonly postReviewCheckpointRef?: string;
}

/**
 * Resumed-segment child adoption. It reuses the v1 durable delivery/adoption
 * selectors and adds the exact segment selector the child record lives in. It
 * never copies the child raw or creates a second adoption store.
 */
export interface AdoptedChildSourceV2 extends AdoptedChildSourceV1 {
  readonly segmentId: string;
}

export interface AcceptedSemanticViewInputV1 {
  readonly version: 1;
  readonly admittedTurn: AdmittedTurn;
  readonly checkpoint: CheckpointReceiptRelationshipV1;
  readonly acceptance: SemanticViewAcceptanceV1;
  readonly semantics: FourPartSemanticViewV1;
  readonly adoptedChildren: readonly AdoptedChildSourceV1[];
  readonly recovery: SemanticHistoryRecoveryV1;
}

/**
 * Accepted view for a resumed execution segment. It keeps the original
 * immutable admission inside the segment source and binds the current
 * segment's checkpoint. The current recovery facts are read from the segment
 * source; they are not required to equal the original admission recovery state.
 */
export interface AcceptedSemanticViewInputV2 {
  readonly version: 2;
  readonly segment: NativeSegmentSaveSourceV2;
  readonly checkpoint: CheckpointReceiptRelationshipV1;
  readonly acceptance: SemanticViewAcceptanceV1;
  readonly semantics: FourPartSemanticViewV1;
  readonly adoptedChildren: readonly AdoptedChildSourceV2[];
  readonly recovery: SemanticHistoryRecoveryV1;
}

export type AcceptedSemanticViewInput = AcceptedSemanticViewInputV1 | AcceptedSemanticViewInputV2;

export interface SemanticHistoryKeyInputV1 {
  readonly turn: AdmittedTurnIdentity;
  readonly checkpoint: Pick<Checkpoint, 'id' | 'scope'>;
}

export interface SemanticHistoryKeyV1 {
  readonly version: 'semantic-history-key/v1';
  readonly turn: AdmittedTurnIdentity;
  readonly checkpointIdentity: CheckpointCommitIdentityV2;
}

export interface SemanticContextViewIntentInputV1 {
  readonly turn: AdmittedTurnIdentity;
  readonly checkpoint: CheckpointReceiptRelationshipV1;
  readonly acceptance: SemanticViewAcceptanceV1;
  readonly semanticAsset: SemanticAssetDescriptorV1;
  readonly adoptedChildren: readonly AdoptedChildSourceV1[];
  readonly evidenceRefs: readonly EvidenceRef[];
  readonly recovery: SemanticHistoryRecoveryV1;
}

export interface SemanticContextViewIntentInputV2 {
  readonly segment: NativeSegmentSaveSourceV2;
  readonly checkpoint: CheckpointReceiptRelationshipV1;
  readonly acceptance: SemanticViewAcceptanceV1;
  readonly semanticAsset: SemanticAssetDescriptorV1;
  readonly adoptedChildren: readonly AdoptedChildSourceV2[];
  readonly evidenceRefs: readonly EvidenceRef[];
  readonly recovery: SemanticHistoryRecoveryV1;
}

export interface SemanticContextViewBodyV1 {
  readonly kind: 'native-semantic-context-view';
  readonly version: 1;
  readonly identity: SemanticContextViewIdentityV1;
  readonly intentDigest: SemanticHistoryDigestV1;
  readonly committedAt: CanonicalUtcInstant;
  readonly timeAuthority: CheckpointTimeAuthorityMetadata;
  readonly turn: AdmittedTurnIdentity;
  readonly checkpoint: CheckpointReceiptRelationshipV1;
  readonly acceptance: SemanticViewAcceptanceV1;
  readonly semanticAsset: SemanticAssetDescriptorV1;
  readonly adoptedChildren: readonly AdoptedChildSourceV1[];
  readonly evidenceRefs: readonly EvidenceRef[];
  readonly recovery: SemanticHistoryRecoveryV1;
}

export interface SemanticContextViewBodyV2 {
  readonly kind: 'native-semantic-context-view';
  readonly version: 2;
  readonly identity: SemanticContextViewIdentityV1;
  readonly intentDigest: SemanticHistoryDigestV1;
  readonly committedAt: CanonicalUtcInstant;
  readonly timeAuthority: CheckpointTimeAuthorityMetadata;
  readonly turn: AdmittedTurnIdentity;
  readonly segment: NativeSegmentSaveSourceV2;
  readonly checkpoint: CheckpointReceiptRelationshipV1;
  readonly acceptance: SemanticViewAcceptanceV1;
  readonly semanticAsset: SemanticAssetDescriptorV1;
  readonly adoptedChildren: readonly AdoptedChildSourceV2[];
  readonly evidenceRefs: readonly EvidenceRef[];
  readonly recovery: SemanticHistoryRecoveryV1;
}

export type SemanticContextViewBody = SemanticContextViewBodyV1 | SemanticContextViewBodyV2;

export interface SemanticContextViewBodyInputV1 {
  readonly accepted: AcceptedSemanticViewInputV1;
  readonly semanticAsset: SemanticAssetDescriptorV1;
  readonly committedAt: CanonicalUtcInstant;
  readonly timeAuthority: CheckpointTimeAuthorityMetadata;
}

export interface SemanticContextViewBodyInputV2 {
  readonly accepted: AcceptedSemanticViewInputV2;
  readonly semanticAsset: SemanticAssetDescriptorV1;
  readonly committedAt: CanonicalUtcInstant;
  readonly timeAuthority: CheckpointTimeAuthorityMetadata;
}

export interface SemanticPhaseReceiptV1 {
  readonly phase: SemanticPhase;
  readonly commitIdentity: string;
  readonly journalReceiptRef: string;
  readonly journalSeq: number;
  readonly recordDigest: SemanticHistoryDigestV1;
  readonly committedAt: CanonicalUtcInstant;
  readonly timeAuthority: CheckpointTimeAuthorityMetadata;
}

export interface SemanticHistoryPublicationIntentInputV1 {
  readonly turn: AdmittedTurnIdentity;
  readonly checkpoint: CheckpointReceiptRelationshipV1;
  readonly contextView: {
    readonly identity: SemanticContextViewIdentityV1;
    readonly receipt: SemanticPhaseReceiptV1;
  };
}

export interface SemanticHistoryPublicationIntentInputV2 {
  readonly turn: AdmittedTurnIdentity;
  readonly segment: NativeSegmentSaveSourceV2;
  readonly checkpoint: CheckpointReceiptRelationshipV1;
  readonly contextView: {
    readonly identity: SemanticContextViewIdentityV1;
    readonly receipt: SemanticPhaseReceiptV1;
  };
}

export interface SemanticHistoryPublicationBodyV1 {
  readonly kind: 'native-semantic-history-publication';
  readonly version: 1;
  readonly identity: SemanticHistoryPublicationIdentityV1;
  readonly intentDigest: SemanticHistoryDigestV1;
  readonly committedAt: CanonicalUtcInstant;
  readonly timeAuthority: CheckpointTimeAuthorityMetadata;
  readonly turn: AdmittedTurnIdentity;
  readonly checkpoint: CheckpointReceiptRelationshipV1;
  readonly contextView: {
    readonly identity: SemanticContextViewIdentityV1;
    readonly receipt: SemanticPhaseReceiptV1;
  };
}

export interface SemanticHistoryPublicationBodyV2 {
  readonly kind: 'native-semantic-history-publication';
  readonly version: 2;
  readonly identity: SemanticHistoryPublicationIdentityV1;
  readonly intentDigest: SemanticHistoryDigestV1;
  readonly committedAt: CanonicalUtcInstant;
  readonly timeAuthority: CheckpointTimeAuthorityMetadata;
  readonly turn: AdmittedTurnIdentity;
  readonly segment: NativeSegmentSaveSourceV2;
  readonly checkpoint: CheckpointReceiptRelationshipV1;
  readonly contextView: {
    readonly identity: SemanticContextViewIdentityV1;
    readonly receipt: SemanticPhaseReceiptV1;
  };
}

export type SemanticHistoryPublicationBody = SemanticHistoryPublicationBodyV1 | SemanticHistoryPublicationBodyV2;

export interface SemanticHistoryPublicationBodyInputV1 {
  readonly turn: AdmittedTurnIdentity;
  readonly checkpoint: CheckpointReceiptRelationshipV1;
  readonly contextView: {
    readonly identity: SemanticContextViewIdentityV1;
    readonly receipt: SemanticPhaseReceiptV1;
  };
  readonly committedAt: CanonicalUtcInstant;
  readonly timeAuthority: CheckpointTimeAuthorityMetadata;
}

export interface SemanticHistoryPublicationBodyInputV2 {
  readonly turn: AdmittedTurnIdentity;
  readonly segment: NativeSegmentSaveSourceV2;
  readonly checkpoint: CheckpointReceiptRelationshipV1;
  readonly contextView: {
    readonly identity: SemanticContextViewIdentityV1;
    readonly receipt: SemanticPhaseReceiptV1;
  };
  readonly committedAt: CanonicalUtcInstant;
  readonly timeAuthority: CheckpointTimeAuthorityMetadata;
}

export interface SemanticHistoryExactLookupV1 {
  readonly scope: ScopeRef;
  readonly checkpoint: Pick<Checkpoint, 'id' | 'scope'>;
  readonly publicationReceiptRef: string;
}

export interface CommittedSemanticCheckpointV1 {
  readonly version: 1;
  readonly turn: AdmittedTurnIdentity;
  readonly scope: ScopeRef;
  readonly nativeCommitIdentity: CheckpointCommitIdentityV2;
  readonly time: CanonicalUtcInstant;
  readonly description: string;
  readonly semantics: FourPartSemanticViewV1;
  readonly save: {
    readonly checkpoint: CheckpointReceiptRelationshipV1;
    readonly contextView: SemanticPhaseReceiptV1;
    readonly historyPublication: SemanticPhaseReceiptV1;
  };
  readonly evidenceRefs: readonly EvidenceRef[];
  readonly adoptedChildren: readonly AdoptedChildSourceV1[];
  readonly recovery: SemanticHistoryRecoveryV1;
}

export interface CommittedSemanticCheckpointV2 {
  readonly version: 2;
  readonly turn: AdmittedTurnIdentity;
  readonly segment: NativeSegmentSaveSourceV2;
  readonly scope: ScopeRef;
  readonly nativeCommitIdentity: CheckpointCommitIdentityV2;
  readonly time: CanonicalUtcInstant;
  readonly description: string;
  readonly semantics: FourPartSemanticViewV1;
  readonly save: {
    readonly checkpoint: CheckpointReceiptRelationshipV1;
    readonly contextView: SemanticPhaseReceiptV1;
    readonly historyPublication: SemanticPhaseReceiptV1;
  };
  readonly evidenceRefs: readonly EvidenceRef[];
  readonly adoptedChildren: readonly AdoptedChildSourceV2[];
  readonly recovery: SemanticHistoryRecoveryV1;
}

export type CommittedSemanticCheckpoint = CommittedSemanticCheckpointV1 | CommittedSemanticCheckpointV2;

export interface CommittedSemanticCheckpointInputV1 {
  readonly turn: AdmittedTurnIdentity;
  readonly checkpoint: CheckpointReceiptRelationshipV1;
  readonly contextView: SemanticPhaseReceiptV1;
  readonly historyPublication: SemanticPhaseReceiptV1;
  readonly semantics: FourPartSemanticViewV1;
  readonly evidenceRefs: readonly EvidenceRef[];
  readonly adoptedChildren: readonly AdoptedChildSourceV1[];
  readonly recovery: SemanticHistoryRecoveryV1;
}

export interface CommittedSemanticCheckpointInputV2 {
  readonly turn: AdmittedTurnIdentity;
  readonly segment: NativeSegmentSaveSourceV2;
  readonly checkpoint: CheckpointReceiptRelationshipV1;
  readonly contextView: SemanticPhaseReceiptV1;
  readonly historyPublication: SemanticPhaseReceiptV1;
  readonly semantics: FourPartSemanticViewV1;
  readonly evidenceRefs: readonly EvidenceRef[];
  readonly adoptedChildren: readonly AdoptedChildSourceV2[];
  readonly recovery: SemanticHistoryRecoveryV1;
}

/** Explicit projection of the immutable semantic asset body. */
export function projectSemanticAssetBodyV1(semantics: FourPartSemanticViewV1): SemanticAssetBodyV1 {
  return {
    version: 1,
    semantics: {
      goal: semantics.goal,
      actions: semantics.actions,
      result: semantics.result,
      nextStep: semantics.nextStep,
    },
  };
}

/** Deterministic asset bytes. The body carries only version and the four fields. */
export function encodeSemanticAssetBodyV1(semantics: FourPartSemanticViewV1): Uint8Array {
  return new TextEncoder().encode(canonicalJsonStringify(projectSemanticAssetBodyV1(semantics)));
}

export async function semanticAssetDigestV1(semantics: FourPartSemanticViewV1): Promise<SemanticHistoryDigestV1> {
  return await sha256Digest(canonicalJsonStringify(projectSemanticAssetBodyV1(semantics)));
}

/** Stable asset id derived from the actual content digest. */
export function semanticAssetIdV1(digest: SemanticHistoryDigestV1): string {
  return `semantic-view-v1-${digest.slice('sha256:'.length)}`;
}

export function adoptedChildAdoptionCommitIdV1(parentTurnId: string, invocationId: string): string {
  return activeTurnCommitId(parentTurnId, `adopted:${invocationId}`);
}

export function adoptedChildDeliveryCommitIdV1(parentTurnId: string, invocationId: string): string {
  return activeTurnCommitId(parentTurnId, `delivery:${invocationId}`);
}

/** Explicit AdmittedTurn identity projection; never a whole-object spread. */
export function projectAdmittedTurnIdentityV1(turn: AdmittedTurn): AdmittedTurnIdentity {
  return {
    turnId: turn.turnId,
    workAssignmentRef: turn.workAssignmentRef,
    taskRef: { scope: turn.taskRef.scope, value: turn.taskRef.value },
    scopeRef: {
      organId: { scope: turn.scopeRef.organId.scope, value: turn.scopeRef.organId.value },
      ...(turn.scopeRef.taskId === undefined ? {} : { taskId: { scope: turn.scopeRef.taskId.scope, value: turn.scopeRef.taskId.value } }),
      ...(turn.scopeRef.cycleId === undefined ? {} : { cycleId: { scope: turn.scopeRef.cycleId.scope, value: turn.scopeRef.cycleId.value } }),
      ...(turn.scopeRef.operationId === undefined ? {} : { operationId: { scope: turn.scopeRef.operationId.scope, value: turn.scopeRef.operationId.value } }),
    },
    cycleRef: { scope: turn.cycleRef.scope, value: turn.cycleRef.value },
    inputRevision: turn.inputRevision,
    directiveRevision: turn.directiveRevision,
    executionEpoch: turn.executionEpoch,
    runtimeBindingRef: turn.runtimeBindingRef,
    permissionRevision: turn.permissionRevision,
  };
}

export async function semanticHistoryKeyV1(input: SemanticHistoryKeyInputV1): Promise<SemanticHistoryKeyV1> {
  const checkpointIdentity = await checkpointCommitIdentityV2({ checkpoint: input.checkpoint });
  return {
    version: 'semantic-history-key/v1',
    turn: input.turn,
    checkpointIdentity,
  };
}

export async function contextViewIdentityV1(input: SemanticHistoryKeyInputV1): Promise<SemanticContextViewIdentityV1> {
  const key = await semanticHistoryKeyV1(input);
  return `context-view:v1:${await sha256Hex(canonicalJsonStringify(semanticHistoryKeyTupleV1(key)))}`;
}

export async function historyPublicationIdentityV1(input: SemanticHistoryKeyInputV1): Promise<SemanticHistoryPublicationIdentityV1> {
  const key = await semanticHistoryKeyV1(input);
  return `history-publication:v1:${await sha256Hex(canonicalJsonStringify(semanticHistoryKeyTupleV1(key)))}`;
}

export async function contextViewIntentDigestV1(
  input: SemanticContextViewIntentInputV1,
): Promise<SemanticHistoryDigestV1> {
  const key = await semanticHistoryKeyV1({ turn: input.turn, checkpoint: input.checkpoint.checkpoint });
  const tuple = [
    'humanagent.semantic-context-view-intent.v1',
    semanticHistoryKeyTupleV1(key),
    acceptanceTuple(input.acceptance),
    assetDescriptorTuple(input.semanticAsset),
    checkpointBindingTuple(input.checkpoint),
    input.adoptedChildren.map(adoptedChildTuple),
    input.evidenceRefs.map(evidenceRefTuple),
    recoveryTuple(input.recovery),
  ];
  return await sha256Digest(canonicalJsonStringify(tuple));
}

export async function historyPublicationIntentDigestV1(
  input: SemanticHistoryPublicationIntentInputV1,
): Promise<SemanticHistoryDigestV1> {
  const key = await semanticHistoryKeyV1({ turn: input.turn, checkpoint: input.checkpoint.checkpoint });
  const tuple = [
    'humanagent.semantic-history-publication-intent.v1',
    semanticHistoryKeyTupleV1(key),
    checkpointBindingTuple(input.checkpoint),
    contextViewReceiptTuple(input.contextView),
  ];
  return await sha256Digest(canonicalJsonStringify(tuple));
}

export async function contextViewIntentDigestV2(
  input: SemanticContextViewIntentInputV2,
): Promise<SemanticHistoryDigestV1> {
  const turn = projectAdmittedTurnIdentityV1(input.segment.originalAdmittedTurn);
  const key = await semanticHistoryKeyV1({ turn, checkpoint: input.checkpoint.checkpoint });
  const tuple = [
    'humanagent.semantic-context-view-intent.v2',
    semanticHistoryKeyTupleV1(key),
    nativeSegmentSaveSourceTuple(input.segment),
    acceptanceTuple(input.acceptance),
    assetDescriptorTuple(input.semanticAsset),
    checkpointBindingTuple(input.checkpoint),
    input.adoptedChildren.map(adoptedChildTupleV2),
    input.evidenceRefs.map(evidenceRefTuple),
    recoveryTuple(input.recovery),
  ];
  return await sha256Digest(canonicalJsonStringify(tuple));
}

export async function historyPublicationIntentDigestV2(
  input: SemanticHistoryPublicationIntentInputV2,
): Promise<SemanticHistoryDigestV1> {
  const key = await semanticHistoryKeyV1({ turn: input.turn, checkpoint: input.checkpoint.checkpoint });
  const tuple = [
    'humanagent.semantic-history-publication-intent.v2',
    semanticHistoryKeyTupleV1(key),
    nativeSegmentSaveSourceTuple(input.segment),
    checkpointBindingTuple(input.checkpoint),
    contextViewReceiptTuple(input.contextView),
  ];
  return await sha256Digest(canonicalJsonStringify(tuple));
}

export async function buildSemanticContextViewBodyV1(
  input: SemanticContextViewBodyInputV1,
): Promise<SemanticContextViewBodyV1> {
  const turn = projectAdmittedTurnIdentityV1(input.accepted.admittedTurn);
  const identity = await contextViewIdentityV1({ turn, checkpoint: input.accepted.checkpoint.checkpoint });
  const evidenceRefs = input.accepted.acceptance.sourceEvidenceRefs;
  const intentDigest = await contextViewIntentDigestV1({
    turn,
    checkpoint: input.accepted.checkpoint,
    acceptance: input.accepted.acceptance,
    semanticAsset: input.semanticAsset,
    adoptedChildren: input.accepted.adoptedChildren,
    evidenceRefs,
    recovery: input.accepted.recovery,
  });
  return {
    kind: 'native-semantic-context-view',
    version: 1,
    identity,
    intentDigest,
    committedAt: input.committedAt,
    timeAuthority: {
      source: input.timeAuthority.source,
      owner: input.timeAuthority.owner,
      authorityRef: input.timeAuthority.authorityRef,
    },
    turn,
    checkpoint: input.accepted.checkpoint,
    acceptance: {
      ownerId: input.accepted.acceptance.ownerId,
      acceptanceRef: input.accepted.acceptance.acceptanceRef,
      sourceEvidenceRefs: [...input.accepted.acceptance.sourceEvidenceRefs],
    },
    semanticAsset: { ...input.semanticAsset },
    adoptedChildren: [...input.accepted.adoptedChildren],
    evidenceRefs: [...evidenceRefs],
    recovery: {
      recoveryStateRef: input.accepted.recovery.recoveryStateRef,
      recoveryResponsibilityRef: input.accepted.recovery.recoveryResponsibilityRef,
      unresolvedOperationRefs: [...input.accepted.recovery.unresolvedOperationRefs],
      ...(input.accepted.recovery.firstErrorRef === undefined ? {} : { firstErrorRef: input.accepted.recovery.firstErrorRef }),
      laterErrorRefs: [...input.accepted.recovery.laterErrorRefs],
    },
  };
}

export async function buildSemanticHistoryPublicationBodyV1(
  input: SemanticHistoryPublicationBodyInputV1,
): Promise<SemanticHistoryPublicationBodyV1> {
  const identity = await historyPublicationIdentityV1({ turn: input.turn, checkpoint: input.checkpoint.checkpoint });
  const intentDigest = await historyPublicationIntentDigestV1({
    turn: input.turn,
    checkpoint: input.checkpoint,
    contextView: input.contextView,
  });
  return {
    kind: 'native-semantic-history-publication',
    version: 1,
    identity,
    intentDigest,
    committedAt: input.committedAt,
    timeAuthority: {
      source: input.timeAuthority.source,
      owner: input.timeAuthority.owner,
      authorityRef: input.timeAuthority.authorityRef,
    },
    turn: input.turn,
    checkpoint: input.checkpoint,
    contextView: {
      identity: input.contextView.identity,
      receipt: { ...input.contextView.receipt, timeAuthority: { ...input.contextView.receipt.timeAuthority } },
    },
  };
}

export async function buildSemanticContextViewBodyV2(
  input: SemanticContextViewBodyInputV2,
): Promise<SemanticContextViewBodyV2> {
  const turn = projectAdmittedTurnIdentityV1(input.accepted.segment.originalAdmittedTurn);
  const identity = await contextViewIdentityV1({ turn, checkpoint: input.accepted.checkpoint.checkpoint });
  const evidenceRefs = input.accepted.acceptance.sourceEvidenceRefs;
  const intentDigest = await contextViewIntentDigestV2({
    segment: input.accepted.segment,
    checkpoint: input.accepted.checkpoint,
    acceptance: input.accepted.acceptance,
    semanticAsset: input.semanticAsset,
    adoptedChildren: input.accepted.adoptedChildren,
    evidenceRefs,
    recovery: input.accepted.recovery,
  });
  return {
    kind: 'native-semantic-context-view',
    version: 2,
    identity,
    intentDigest,
    committedAt: input.committedAt,
    timeAuthority: {
      source: input.timeAuthority.source,
      owner: input.timeAuthority.owner,
      authorityRef: input.timeAuthority.authorityRef,
    },
    turn,
    segment: input.accepted.segment,
    checkpoint: input.accepted.checkpoint,
    acceptance: {
      ownerId: input.accepted.acceptance.ownerId,
      acceptanceRef: input.accepted.acceptance.acceptanceRef,
      sourceEvidenceRefs: [...input.accepted.acceptance.sourceEvidenceRefs],
    },
    semanticAsset: { ...input.semanticAsset },
    adoptedChildren: [...input.accepted.adoptedChildren],
    evidenceRefs: [...evidenceRefs],
    recovery: {
      recoveryStateRef: input.accepted.recovery.recoveryStateRef,
      recoveryResponsibilityRef: input.accepted.recovery.recoveryResponsibilityRef,
      unresolvedOperationRefs: [...input.accepted.recovery.unresolvedOperationRefs],
      ...(input.accepted.recovery.firstErrorRef === undefined ? {} : { firstErrorRef: input.accepted.recovery.firstErrorRef }),
      laterErrorRefs: [...input.accepted.recovery.laterErrorRefs],
    },
  };
}

export async function buildSemanticHistoryPublicationBodyV2(
  input: SemanticHistoryPublicationBodyInputV2,
): Promise<SemanticHistoryPublicationBodyV2> {
  const identity = await historyPublicationIdentityV1({ turn: input.turn, checkpoint: input.checkpoint.checkpoint });
  const intentDigest = await historyPublicationIntentDigestV2({
    turn: input.turn,
    segment: input.segment,
    checkpoint: input.checkpoint,
    contextView: input.contextView,
  });
  return {
    kind: 'native-semantic-history-publication',
    version: 2,
    identity,
    intentDigest,
    committedAt: input.committedAt,
    timeAuthority: {
      source: input.timeAuthority.source,
      owner: input.timeAuthority.owner,
      authorityRef: input.timeAuthority.authorityRef,
    },
    turn: input.turn,
    segment: input.segment,
    checkpoint: input.checkpoint,
    contextView: {
      identity: input.contextView.identity,
      receipt: { ...input.contextView.receipt, timeAuthority: { ...input.contextView.receipt.timeAuthority } },
    },
  };
}


export async function projectCommittedSemanticCheckpointV1(
  input: CommittedSemanticCheckpointInputV1,
): Promise<CommittedSemanticCheckpointV1> {
  if (input.contextView.journalReceiptRef === input.historyPublication.journalReceiptRef
    || input.contextView.journalSeq === input.historyPublication.journalSeq) {
    fail('semantic-history.phase.shared-receipt', 'context-view and history-publication must be different durable records');
  }
  return {
    version: 1,
    turn: input.turn,
    scope: input.checkpoint.checkpoint.scope,
    nativeCommitIdentity: input.checkpoint.envelope.identity,
    time: input.checkpoint.envelope.committedAt,
    description: input.checkpoint.checkpoint.summary,
    semantics: {
      goal: input.semantics.goal,
      actions: input.semantics.actions,
      result: input.semantics.result,
      nextStep: input.semantics.nextStep,
    },
    save: {
      checkpoint: input.checkpoint,
      contextView: input.contextView,
      historyPublication: input.historyPublication,
    },
    evidenceRefs: [...input.evidenceRefs],
    adoptedChildren: [...input.adoptedChildren],
    recovery: {
      recoveryStateRef: input.recovery.recoveryStateRef,
      recoveryResponsibilityRef: input.recovery.recoveryResponsibilityRef,
      unresolvedOperationRefs: [...input.recovery.unresolvedOperationRefs],
      ...(input.recovery.firstErrorRef === undefined ? {} : { firstErrorRef: input.recovery.firstErrorRef }),
      laterErrorRefs: [...input.recovery.laterErrorRefs],
    },
  };
}

export async function projectCommittedSemanticCheckpointV2(
  input: CommittedSemanticCheckpointInputV2,
): Promise<CommittedSemanticCheckpointV2> {
  if (input.contextView.journalReceiptRef === input.historyPublication.journalReceiptRef
    || input.contextView.journalSeq === input.historyPublication.journalSeq) {
    fail('semantic-history.phase.shared-receipt', 'context-view and history-publication must be different durable records');
  }
  return {
    version: 2,
    turn: input.turn,
    segment: input.segment,
    scope: input.checkpoint.checkpoint.scope,
    nativeCommitIdentity: input.checkpoint.envelope.identity,
    time: input.checkpoint.envelope.committedAt,
    description: input.checkpoint.checkpoint.summary,
    semantics: {
      goal: input.semantics.goal,
      actions: input.semantics.actions,
      result: input.semantics.result,
      nextStep: input.semantics.nextStep,
    },
    save: {
      checkpoint: input.checkpoint,
      contextView: input.contextView,
      historyPublication: input.historyPublication,
    },
    evidenceRefs: [...input.evidenceRefs],
    adoptedChildren: [...input.adoptedChildren],
    recovery: {
      recoveryStateRef: input.recovery.recoveryStateRef,
      recoveryResponsibilityRef: input.recovery.recoveryResponsibilityRef,
      unresolvedOperationRefs: [...input.recovery.unresolvedOperationRefs],
      ...(input.recovery.firstErrorRef === undefined ? {} : { firstErrorRef: input.recovery.firstErrorRef }),
      laterErrorRefs: [...input.recovery.laterErrorRefs],
    },
  };
}
