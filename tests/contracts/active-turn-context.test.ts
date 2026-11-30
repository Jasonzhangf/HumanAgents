import assert from 'node:assert/strict';
import test from 'node:test';
import {
  ContractError,
  id,
  validateAcceptedRawFact,
  validateRawFactEnvelope,
  type AcceptedChildDelivery,
  type AcceptedReviewChildDelivery,
  type ActiveTurnProviderExecutionIdentityRef,
  type ActiveTurnProviderRequestIdentityRef,
  type ActiveTurnCaptureBody,
  type AdmittedTurn,
  type BusinessPayload,
  type EvidenceRef,
  type ProviderRawFact,
  type ProviderExecutionIdentityRef,
  type ProviderRequestIdentityRef,
  type ProviderToolResult,
  type RawAsset,
  type RawFactEnvelope,
  type ReviewAssignment,
  type ReviewFinding,
  type ReviewResult,
  type ScopeRef,
  type WorkAssignment,
  type WorkResult,
} from '@humanagent/contracts';
import { originalBusinessTurnRefFromBinding } from '../../packages/contracts/src/active-turn-segments.js';
import { ContractError as SourceContractError } from '../../packages/contracts/src/errors.js';
import {
  type InspectionExecutableCheck,
  type InspectionExecutionBinding,
  type InspectionItemDelivery,
} from '../../packages/contracts/src/i2-history.js';

const organId = id('organ', 'organ-a');
const taskId = id('task', 'task-a');
const cycleId = id('cycle', 'cycle-a');
const operationId = id('operation', 'operation-a');
const scope: ScopeRef = { organId, taskId, cycleId, operationId };
const assignment: WorkAssignment = {
  assignmentId: 'assignment-a', taskId, pipelineNodeId: 'node-a', attempt: 1, executionEpoch: 3, inputRevision: 1,
  objective: 'inspect fixture', targetRefs: [], expectedOutputRefs: [],
  successCriteria: ['done'], failureCriteria: ['bad'], incompleteCriteria: ['partial'], requiredCapabilities: [], mergeGate: 'not-required',
};
const admittedTurn: AdmittedTurn = {
  turnId: 'turn-a', workAssignmentRef: 'assignment-a', taskRef: taskId, scopeRef: scope, cycleRef: cycleId,
  inputRevision: 1, directiveRevision: 1, executionEpoch: 3, runtimeBindingRef: 'runtime-binding-a', permissionRevision: 'p1',
  admissionEvidenceRefs: [], currentTurnRef: 'turn-a', recoveryStateRef: 'recovery-a',
};
const execution = { runtimeId: 'runtime-a', executionEpoch: 3 } as const;

function evidence(label: string, digest = `sha256:${'a'.repeat(64)}`): EvidenceRef {
  return { evidenceId: id('evidence', label), kind: 'execution', source: 'fixture', locator: label, digest, scope };
}

function rawAsset(label: string): RawAsset {
  return { ref: evidence(label), view: { kind: 'utf8-text' } };
}

function envelope(producerSeq: number, fact: ProviderRawFact, overrides: Partial<RawFactEnvelope> = {}): RawFactEnvelope {
  return {
    execution,
    scope,
    request: { turnId: 'provider-turn-a', requestId: 'request-a' },
    producerSeq,
    fact,
    ...overrides,
  };
}

const assistantDelta = envelope(1, {
  kind: 'content', contentUnitId: 'unit-text', channel: 'assistant-text', update: 'delta', content: rawAsset('text-delta'), complete: false,
});
const assistantFull = envelope(2, {
  kind: 'content', contentUnitId: 'unit-text', channel: 'assistant-text', update: 'full', content: rawAsset('text-full'), complete: true,
});
const toolCall = envelope(3, {
  kind: 'tool-call', contentUnitId: 'unit-call', call: { callId: 'call-a', toolId: 'tool-a', arguments: { x: 1 }, continuationRef: 'cont-a' }, rawArguments: rawAsset('call-args'), complete: true,
});

function toolResult(overrides: Partial<ProviderToolResult> = {}): ProviderToolResult {
  return {
    runtimeId: execution.runtimeId, taskId, operationId, executionEpoch: execution.executionEpoch,
    toolId: 'tool-a', callId: 'call-a', status: 'succeeded', outputRefs: ['tool-output-a'], evidenceRefs: [evidence('tool-result')],
    ...overrides,
  };
}
const toolResultFact = envelope(4, {
  kind: 'tool-result', contentUnitId: 'unit-result', callId: 'call-a', continuationRef: 'cont-a',
  result: toolResult(), rawOutput: rawAsset('raw-output'), complete: true,
});
const requestComplete = envelope(5, { kind: 'request-complete', terminal: 'completed' });

// A child refined delivery has no Provider envelope. It reuses the real child
// WorkAssignment/WorkResult identity and the persisted refined asset.
const childAssignment: WorkAssignment = { ...assignment, assignmentId: 'assignment-child', pipelineNodeId: 'node-child' };
const childResult: WorkResult = {
  taskId, pipelineNodeId: 'node-child', agentId: 'agent-child', assignmentId: 'assignment-child', attempt: 1, executionEpoch: 3, inputRevision: 1,
  producedArtifactRefs: [], status: 'succeeded', summary: 'refined child delivery',
  outputRefs: [], evidenceRefs: [evidence('child-result')], nextAction: 'settle',
};
const childDelivery: AcceptedChildDelivery = {
  kind: 'execution',
  seq: 6,
  invocationId: 'invocation-b',
  refinedDelivery: rawAsset('refined-delivery'),
  assignment: childAssignment,
  result: childResult,
};

const baseBody: ActiveTurnCaptureBody = {
  version: 1,
  binding: { admittedTurn, assignment, execution, scope },
  initialInput: { ref: evidence('initial-input'), view: { kind: 'text-field', field: 'text' } },
  entries: [
    { seq: 1, envelope: assistantDelta },
    { seq: 2, envelope: assistantFull },
    { seq: 3, envelope: toolCall },
    { seq: 4, envelope: toolResultFact },
    { seq: 5, envelope: requestComplete },
    childDelivery,
  ],
  requests: [{ request: { turnId: 'provider-turn-a', requestId: 'request-a' }, scope, phase: 'settled' }],
  childInvocations: [
    // Dispatch checkpoint receipt, no adopted result yet.
    { invocationId: 'invocation-a', childTurnId: 'turn-child', checkpointReceiptRef: 'checkpoint-receipt-a', binding: { kind: 'execution', assignment } },
    // Parent received the refined delivery at seq 6 and adopted it.
    { invocationId: 'invocation-b', childTurnId: 'turn-child-b', checkpointReceiptRef: 'checkpoint-receipt-b', binding: { kind: 'execution', assignment: childAssignment }, adoptedResultSeq: 6 },
  ],
  checkpointPath: ['checkpoint-a', 'checkpoint-b'],
  cut: { pauseId: 'pause-a', lastSeq: 6, producersDrained: true, frozenAt: '2026-10-12T00:00:00.000Z' },
  completionRefs: [{ requestId: 'request-a', producerSeq: 4, effectRef: 'effect-a' }],
};

function inspectionBody(
  binding: ActiveTurnCaptureBody['childInvocations'][number]['binding'],
): ActiveTurnCaptureBody {
  return {
    ...baseBody,
    childInvocations: [
      { invocationId: 'invocation-a', childTurnId: 'turn-child', checkpointReceiptRef: 'checkpoint-receipt-a', binding },
      baseBody.childInvocations[1]!,
    ],
  };
}

const inspectionBinding: InspectionExecutionBinding = {
  occurrence: { scope: { organId, taskId }, occurrenceId: 'occurrence-a' },
  executionScope: scope,
  cycleId: 'cycle-a',
  executionEpoch: 3,
  definition: { definitionId: 'definition-a', definitionVersion: 'v1' },
  definitionCommitRef: { commitId: 'commit-definition', journalSeq: 1, recordDigest: 'sha256:definition' },
  definitionDigest: 'sha256:inspection-definition',
  cycleOpenedCommitRef: { commitId: 'commit-cycle-open', journalSeq: 2, recordDigest: 'sha256:cycle-open' },
  scheduleOccurrenceRef: null,
};
const inspectionCheck: InspectionExecutableCheck = {
  checkId: 'check-a',
  criterion: 'Observe the child result',
  inputRefs: [],
};
const inspectionDelivery: InspectionItemDelivery = {
  checkId: inspectionCheck.checkId,
  resultId: 'inspection-result:invocation-a',
  attempt: assignment.attempt,
  outcome: { status: 'completed', judgment: 'satisfies' },
  evidenceRefs: [evidence('inspection-delivery')],
  completedAt: '2026-10-17T00:00:00.000Z',
};

test('valid raw fact envelopes and a frozen capture body validate', () => {
  for (const item of [assistantDelta, assistantFull, toolCall, toolResultFact, requestComplete]) {
    assert.doesNotThrow(() => validateRawFactEnvelope(item));
  }
  assert.doesNotThrow(() => validateAcceptedRawFact({ seq: 1, envelope: assistantDelta }));
});

test('raw fact envelope rejects non-positive producerSeq and missing request identity', () => {
  assert.throws(() => validateRawFactEnvelope({ ...assistantDelta, producerSeq: 0 }), ContractError);
  assert.throws(() => validateRawFactEnvelope({ ...assistantDelta, producerSeq: 1.5 }), ContractError);
  assert.throws(() => validateRawFactEnvelope({ ...assistantDelta, request: { turnId: '', requestId: 'request-a' } }), ContractError);
  assert.throws(() => validateRawFactEnvelope({ ...assistantDelta, request: { turnId: 'provider-turn-a', requestId: 'request-a', parentRequestId: 'request-a' } }), ContractError);
});

test('delta, full and complete stay distinct in the content fact', () => {
  assert.throws(
    () => validateRawFactEnvelope(envelope(1, {
      kind: 'content', contentUnitId: 'unit-text', channel: 'assistant-text', update: 'delta', content: rawAsset('text-delta'), complete: false, replacesUnitIds: ['unit-other'],
    })),
    ContractError,
  );
  assert.doesNotThrow(() => validateRawFactEnvelope(envelope(2, {
    kind: 'content', contentUnitId: 'unit-text', channel: 'assistant-text', update: 'full', content: rawAsset('text-full'), complete: true, replacesUnitIds: ['unit-part-0'],
  })));
  assert.throws(
    () => validateRawFactEnvelope({ ...assistantDelta, fact: { ...assistantDelta.fact, complete: 'yes' } } as unknown as RawFactEnvelope),
    ContractError,
  );
  // A completion boundary with no new content carries no asset.
  assert.doesNotThrow(() => validateRawFactEnvelope(envelope(6, { kind: 'content-complete', contentUnitId: 'unit-text' })));
});

test('tool result keeps exact call identity and a raw output asset', () => {
  assert.throws(
    () => validateRawFactEnvelope({ ...toolResultFact, fact: { ...toolResultFact.fact, callId: 'call-other' } }),
    ContractError,
  );
  assert.throws(
    () => validateRawFactEnvelope({ ...toolResultFact, fact: { ...toolResultFact.fact, rawOutput: { ref: evidence('raw-output') } } }),
    ContractError,
  );
  assert.throws(
    () => validateRawFactEnvelope({ ...toolResultFact, fact: { ...toolResultFact.fact, result: { ...toolResult(), callId: 'call-other' } } }),
    ContractError,
  );
});

test('request terminal is a provider boundary and never a business turn closure', () => {
  assert.doesNotThrow(() => validateRawFactEnvelope(requestComplete));
  assert.throws(
    () => validateRawFactEnvelope({ ...requestComplete, fact: { kind: 'request-complete', terminal: 'done' } }),
    ContractError,
  );
  assert.throws(
    () => validateRawFactEnvelope({ ...requestComplete, fact: { kind: 'request-complete', terminal: 'failed', error: { code: '' } } }),
    ContractError,
  );
});

test('business payload separation: no control key is accepted as a business field', () => {
  const payload = { continuation: 'x' } as unknown as BusinessPayload;
  // The raw boundary holds only assets and identities, never a business payload.
  assert.equal(Object.prototype.hasOwnProperty.call(assistantDelta.fact, 'payload'), false);
  assert.throws(() => validateRawFactEnvelope({ ...assistantDelta, payload } as unknown as RawFactEnvelope), ContractError);
});

test('public consumer names the active-turn raw identity apart from the Provider-wide identity', () => {
  // The Provider-wide identity keeps its full scope shape.
  const providerExecution: ProviderExecutionIdentityRef = { runtimeId: 'runtime-a', taskId, operationId, executionEpoch: 3 };
  const providerRequest: ProviderRequestIdentityRef = { turnId: 'provider-turn-a', requestId: 'request-a' };

  // A public consumer must be able to name the narrow raw-fact identity, not the Provider-wide one.
  const rawExecution: ActiveTurnProviderExecutionIdentityRef = assistantDelta.execution;
  const rawRequest: ActiveTurnProviderRequestIdentityRef = assistantDelta.request;

  assert.equal(rawExecution.executionEpoch, providerExecution.executionEpoch);
  assert.equal(rawRequest.requestId, providerRequest.requestId);

  // @ts-expect-error the narrow raw fact identity cannot satisfy the Provider-wide identity
  const rawIsNotProviderWide: ProviderExecutionIdentityRef = rawExecution;
  void rawIsNotProviderWide;
});

test('initial-open anchor derives businessTurnRef from binding', () => {
  const bindingCommitRef = { commitId: 'commit-binding-a', journalSeq: 6, recordDigest: 'sha256:' + 'b'.repeat(64) };
  const businessTurnRef = originalBusinessTurnRefFromBinding(bindingCommitRef, baseBody.binding);
  assert.equal(businessTurnRef.businessTurnId, admittedTurn.turnId);
  assert.equal(businessTurnRef.bindingCommitRef.journalSeq, bindingCommitRef.journalSeq);
  assert.equal(businessTurnRef.execution.executionEpoch, execution.executionEpoch);
});

