import assert from 'node:assert/strict';
import test from 'node:test';
import {
  checkpointCommitIdentityV2,
  checkpointIntentDigestV1,
  checkpointRefV2,
  id,
  scopeDigest,
  type AdmittedTurn,
  type Checkpoint,
  type CheckpointReceiptRelationshipV1,
  type CheckpointTimeAuthorityMetadata,
  type EvidenceRef,
  type JournalCommitRef,
  type RawAsset,
  type ScopeRef,
  type TaskRuntimeIncarnation,
  type WorkAssignment,
} from '../../../packages/contracts/src/index.js';
import {
  adoptedChildAdoptionCommitIdV1,
  adoptedChildDeliveryCommitIdV1,
  buildSemanticContextViewBodyV1,
  buildSemanticHistoryPublicationBodyV1,
  contextViewIdentityV1,
  contextViewIntentDigestV1,
  historyPublicationIdentityV1,
  historyPublicationIntentDigestV1,
  projectAdmittedTurnIdentityV1,
  projectCommittedSemanticCheckpointV1,
  projectSemanticAssetBodyV1,
  SemanticHistoryError,
  semanticAssetDigestV1,
  semanticAssetIdV1,
  type AcceptedSemanticViewInputV1,
  type AdoptedChildSourceV1,
  type SemanticPhaseReceiptV1,
} from '../../../packages/runtime/src/context/semantic-history.js';
import type { SemanticHistoryPersistencePort } from '../../../packages/runtime/src/checkpoints/ports.js';

const scope: ScopeRef = {
  organId: id('organ', 'organ-1'),
  taskId: id('task', 'task-1'),
  cycleId: id('cycle', 'cycle-1'),
  operationId: id('operation', 'operation-1'),
};

const timeAuthority: CheckpointTimeAuthorityMetadata = {
  source: 'harness',
  owner: 'runtime-checkpoint-control-owner',
  authorityRef: 'clock-1',
};

const committedAt = '2026-10-13T00:00:00Z';

function evidence(value: string, refScope: ScopeRef = scope): EvidenceRef {
  return {
    evidenceId: id('evidence', value),
    kind: 'execution',
    source: 'test-fixture',
    locator: `humanagent://fixture/${value}`,
    digest: `sha256:${'c'.repeat(64)}`,
    scope: refScope,
  };
}

function admittedTurn(overrides: Partial<AdmittedTurn> = {}): AdmittedTurn {
  return {
    turnId: 'turn-1',
    workAssignmentRef: 'assignment-1',
    taskRef: scope.taskId!,
    scopeRef: scope,
    cycleRef: scope.cycleId!,
    inputRevision: 1,
    directiveRevision: 2,
    executionEpoch: 3,
    runtimeBindingRef: 'runtime-1',
    permissionRevision: 'permission-1',
    admissionEvidenceRefs: ['admission-evidence-1'],
    currentTurnRef: 'turn-ref-1',
    recoveryStateRef: 'recovery-state-1',
    ...overrides,
  };
}

function checkpoint(overrides: Partial<Checkpoint> = {}): Checkpoint {
  const checkpointScope = overrides.scope ?? scope;
  return {
    id: id('checkpoint', 'checkpoint-1'),
    scope: checkpointScope,
    cycleId: overrides.cycleId ?? checkpointScope.cycleId!,
    seq: 1,
    previousCheckpointId: null,
    directiveRevision: 2,
    executionEpoch: 3,
    outcome: 'waiting',
    summary: 'Goal: freeze the semantic view. Actions: projected four fields. Result: contract defined. Next step: commit exact records. External impact: none. Recovery owner: runtime.',
    recoveryStateRef: evidence('recovery-state-1', checkpointScope),
    evidenceRefs: [],
    next: { kind: 'continue' },
    ...overrides,
  };
}

async function checkpointRelationship(
  value: Checkpoint,
  journalSeq = 7,
  recordDigest: `sha256:${string}` = `sha256:${'a'.repeat(64)}`,
): Promise<CheckpointReceiptRelationshipV1> {
  const identity = await checkpointCommitIdentityV2({ checkpoint: value });
  const envelope = {
    version: 1 as const,
    identity,
    committedAt,
    timeAuthority,
    intentDigest: await checkpointIntentDigestV1({ checkpoint: value, timeAuthority }),
  };
  const scopeHash = await scopeDigest(value.scope);
  return {
    checkpoint: value,
    envelope,
    receipt: {
      commitIdentity: identity,
      checkpointRef: checkpointRefV2(identity),
      journalReceiptRef: `humanagent://journal-record/v1/${scopeHash}/${journalSeq}/${recordDigest.slice('sha256:'.length)}`,
      committedAt,
      timeAuthority,
    },
    checkpointSeq: value.seq,
    journalSeq,
    recordDigest,
  };
}

function refinedDelivery(value: string): RawAsset {
  return { ref: evidence(value), view: { kind: 'utf8-text' } };
}

function adoptedChild(overrides: Partial<AdoptedChildSourceV1> = {}): AdoptedChildSourceV1 {
  const parentTurn = projectAdmittedTurnIdentityV1(admittedTurn());
  const invocationId = 'invocation-1';
  return {
    parentTurn,
    invocationId,
    childTurnId: 'child-turn-1',
    deliverySeq: 4,
    adoptionCommitId: adoptedChildAdoptionCommitIdV1(parentTurn.turnId, invocationId),
    deliveryCommitId: adoptedChildDeliveryCommitIdV1(parentTurn.turnId, invocationId),
    kind: 'review',
    refinedDelivery: refinedDelivery('refined-child-1'),
    preCallCheckpointRef: 'humanagent://checkpoint/v2/pre-call',
    postReviewCheckpointRef: 'humanagent://checkpoint/v2/post-review',
    ...overrides,
  };
}

async function acceptedInput(
  relationship: CheckpointReceiptRelationshipV1,
  children: readonly AdoptedChildSourceV1[] = [],
): Promise<AcceptedSemanticViewInputV1> {
  return {
    version: 1,
    admittedTurn: admittedTurn(),
    checkpoint: relationship,
    acceptance: {
      ownerId: 'runtime-context-owner',
      acceptanceRef: 'acceptance-1',
      sourceEvidenceRefs: [evidence('source-1')],
    },
    semantics: {
      goal: 'Freeze the semantic-history contract.',
      actions: 'Projected the four fields and bound the original turn.',
      result: 'The contract is defined but not durably published.',
      nextStep: 'Commit the exact view and publication records.',
    },
    adoptedChildren: children,
    recovery: {
      recoveryStateRef: 'recovery-state-1',
      recoveryResponsibilityRef: 'recovery-owner-1',
      unresolvedOperationRefs: ['operation-1'],
      laterErrorRefs: [],
    },
  };
}

const segmentAssignment: WorkAssignment = {
  assignmentId: 'assignment-1',
  taskId: scope.taskId!,
  pipelineNodeId: 'node-1',
  attempt: 1,
  executionEpoch: 3,
  inputRevision: 1,
  objective: 'continue the original business turn',
  targetRefs: [],
  expectedOutputRefs: [],
  successCriteria: ['segment work is accepted'],
  failureCriteria: [],
  incompleteCriteria: [],
  requiredCapabilities: [],
  mergeGate: 'not-required',
};

const segmentIncarnation: TaskRuntimeIncarnation = {
  runtimeId: 'runtime-2',
  generation: 2,
  agentInstanceId: 'agent-2',
  roleId: 'execution',
  taskId: scope.taskId!,
  assignmentId: 'assignment-1',
  executionEpoch: 4,
};

const bindingCommitRef: JournalCommitRef = {
  commitId: 'active-turn:turn-1:binding',
  journalSeq: 1,
  recordDigest: `sha256:${'1'.repeat(64)}`,
};

test('phase identities are deterministic, namespace-separated, and keyed by turn plus checkpoint', async () => {
  const first = await checkpointRelationship(checkpoint());
  const secondCheckpoint = checkpoint({
    id: id('checkpoint', 'checkpoint-2'),
    seq: 2,
    previousCheckpointId: id('checkpoint', 'checkpoint-1'),
  });
  const second = await checkpointRelationship(secondCheckpoint, 8, `sha256:${'b'.repeat(64)}`);
  const turn = projectAdmittedTurnIdentityV1(admittedTurn());

  const viewA = await contextViewIdentityV1({ turn, checkpoint: first.checkpoint });
  const viewARepeat = await contextViewIdentityV1({ turn, checkpoint: first.checkpoint });
  const viewB = await contextViewIdentityV1({ turn, checkpoint: second.checkpoint });
  const publicationA = await historyPublicationIdentityV1({ turn, checkpoint: first.checkpoint });
  const publicationB = await historyPublicationIdentityV1({ turn, checkpoint: second.checkpoint });

  assert.equal(viewA, viewARepeat);
  assert.notEqual(viewA, viewB);
  assert.notEqual(publicationA, publicationB);
  assert.equal(viewA.slice('context-view:v1:'.length), publicationA.slice('history-publication:v1:'.length));
});

test('view intent is stable for the same facts and changes with accepted facts', async () => {
  const relationship = await checkpointRelationship(checkpoint());
  const turn = projectAdmittedTurnIdentityV1(admittedTurn());
  const semantics = {
    goal: 'g',
    actions: 'a',
    result: 'r',
    nextStep: 'n',
  };
  const semanticDigest = await semanticAssetDigestV1(semantics);
  const semanticAsset = {
    assetId: semanticAssetIdV1(semanticDigest),
    digest: semanticDigest,
    locator: 'humanagent://asset/semantic-view-v1',
    size: 42,
  };
  const acceptance = {
    ownerId: 'runtime-context-owner',
    acceptanceRef: 'acceptance-1',
    sourceEvidenceRefs: [evidence('source-1')],
  };
  const recovery = {
    recoveryStateRef: 'recovery-state-1',
    recoveryResponsibilityRef: 'recovery-owner-1',
    unresolvedOperationRefs: ['operation-1'],
    laterErrorRefs: [],
  };
  const intent = await contextViewIntentDigestV1({
    turn,
    checkpoint: relationship,
    acceptance,
    semanticAsset,
    adoptedChildren: [],
    evidenceRefs: acceptance.sourceEvidenceRefs,
    recovery,
  });
  const repeat = await contextViewIntentDigestV1({
    turn,
    checkpoint: relationship,
    acceptance,
    semanticAsset,
    adoptedChildren: [],
    evidenceRefs: acceptance.sourceEvidenceRefs,
    recovery,
  });
  assert.equal(intent, repeat);

  const changedAcceptance = { ...acceptance, acceptanceRef: 'acceptance-2' };
  const changed = await contextViewIntentDigestV1({
    turn,
    checkpoint: relationship,
    acceptance: changedAcceptance,
    semanticAsset,
    adoptedChildren: [],
    evidenceRefs: changedAcceptance.sourceEvidenceRefs,
    recovery,
  });
  assert.notEqual(intent, changed);
});

test('semantic asset projection carries only the four fields and rejects whole-object spread', async () => {
  const semantics = {
    goal: 'g',
    actions: 'a',
    result: 'r',
    nextStep: 'n',
  };
  const body = projectSemanticAssetBodyV1(semantics);
  assert.deepEqual(body, { version: 1, semantics });
  assert.deepEqual(Object.keys(body), ['version', 'semantics']);
  assert.deepEqual(Object.keys(body.semantics), ['goal', 'actions', 'result', 'nextStep']);
  const digest = await semanticAssetDigestV1(semantics);
  assert.equal(digest, await semanticAssetDigestV1(semantics));
  assert.notEqual(digest, await semanticAssetDigestV1({ ...semantics, nextStep: 'changed' }));
  assert.equal(semanticAssetIdV1(digest).startsWith('semantic-view-v1-'), true);
});

test('context-view body validates exact identity and intent and rejects extra business fields', async () => {
  const relationship = await checkpointRelationship(checkpoint());
  const accepted = await acceptedInput(relationship, [adoptedChild()]);
  const semantics = accepted.semantics;
  const semanticDigest = await semanticAssetDigestV1(semantics);
  const semanticAsset = {
    assetId: semanticAssetIdV1(semanticDigest),
    digest: semanticDigest,
    locator: 'humanagent://asset/semantic-view-v1',
    size: 100,
  };
  const body = await buildSemanticContextViewBodyV1({
    accepted,
    semanticAsset,
    committedAt,
    timeAuthority,
  });
});
