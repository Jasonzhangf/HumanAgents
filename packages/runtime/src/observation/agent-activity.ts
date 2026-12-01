import {
  validateTaskAgentActivitySelectionQuery,
  type AcceptedChildDelivery,
  type ActiveTurnBinding,
  type ChildInvocationRecord,
  type EvidenceRef,
  type JournalCommitRef,
  type MilestoneReviewResultRecord,
  type ReviewAssignment,
  type TaskActualExecutionContainingLocation,
  type TaskActualExecutionGraphSnapshot,
  type TaskAgentActivityOwnershipRecord,
  type TaskAgentActivitySelectionOutcome,
  type TaskAgentActivitySelectionQuery,
  type TaskAgentActivityUnavailableSource,
  type TaskExecutionInstanceIdentity,
  type TaskFlowGuidance,
  type TaskId,
  type TaskIdentityScope,
  type TurnClosureReference,
  type WorkAssignment,
} from '../../../contracts/src/index.js';
import type {
  ClosedTurnPlannerCallInvocationRecord,
  ClosedTurnPlannerCallPreparationRecord,
  ClosedTurnPlannerCallReturnRecord,
} from '../orchestration/closed-turn-planner-call.js';
import type { RuntimeExecutionAllocation } from '../ui-runtime/coordinator.js';
import type { AgentRuntimePoolManager } from '../orchestration/runtime-pool.js';

const SELECTOR_OWNER_ID = 'runtime.observation.agent-activity';

type PoolRuntime = ReturnType<AgentRuntimePoolManager['inspect']>['runtimes'][number];

export interface AgentActivitySourceEvidence {
  readonly sourceId: string;
  readonly ownerId: string;
  readonly commitRefs: readonly JournalCommitRef[];
  readonly evidenceRefs: readonly EvidenceRef[];
  readonly boundLive: boolean | undefined;
  readonly terminalCommitRefs: readonly JournalCommitRef[];
}

export interface AgentActivityCurrentLocation {
  readonly instance: TaskExecutionInstanceIdentity;
  readonly assignmentId: TaskAgentActivityOwnershipRecord['assignmentId'];
  readonly businessTurnId?: TaskAgentActivityOwnershipRecord['businessTurnId'];
  readonly segmentId?: TaskAgentActivityOwnershipRecord['segmentId'];
  readonly nodeId?: TaskAgentActivityOwnershipRecord['nodeId'];
}

export interface AgentActivityCurrentAuthority {
  readonly taskId: TaskId;
  readonly executionEpoch: number;
  readonly locations: readonly AgentActivityCurrentLocation[];
}

export interface AgentActivityNativeSource extends AgentActivitySourceEvidence {
  readonly allocation: RuntimeExecutionAllocation;
  readonly objective: WorkAssignment['objective'];
}

export interface AgentActivityActiveSource extends AgentActivitySourceEvidence {
  readonly binding: ActiveTurnBinding;
  readonly bindingCommitRef: JournalCommitRef;
}

export interface AgentActivityChildSource extends AgentActivitySourceEvidence {
  readonly record: ChildInvocationRecord;
  readonly commitRef: JournalCommitRef;
  readonly assignment: WorkAssignment | ReviewAssignment;
  readonly objective: WorkAssignment['objective'];
  readonly parentLocation: AgentActivityCurrentLocation;
}

export interface AgentActivityPoolSource extends AgentActivitySourceEvidence {
  readonly runtime: PoolRuntime;
  readonly objective: WorkAssignment['objective'];
}

export interface AgentActivityGraphChildInvocationSource extends AgentActivitySourceEvidence {
  readonly record: ChildInvocationRecord;
  readonly commitRef: JournalCommitRef;
  readonly containingLocation: TaskActualExecutionContainingLocation;
  readonly objective?: WorkAssignment['objective'];
  readonly parentLocation?: AgentActivityCurrentLocation;
}

export interface AgentActivityGraphChildDeliverySource extends AgentActivitySourceEvidence {
  readonly delivery: AcceptedChildDelivery;
  readonly commitRef: JournalCommitRef;
  readonly containingLocation?: TaskActualExecutionContainingLocation;
}

export interface AgentActivityReviewSource extends AgentActivitySourceEvidence {
  readonly record: MilestoneReviewResultRecord;
  readonly commitRef: JournalCommitRef;
  readonly objective: WorkAssignment['objective'];
}

export interface AgentActivityPlannerSource extends AgentActivitySourceEvidence {
  readonly prepared: ClosedTurnPlannerCallPreparationRecord;
  readonly preparationCommitRef: JournalCommitRef;
  readonly invoked?: ClosedTurnPlannerCallInvocationRecord;
  readonly invocationCommitRef?: JournalCommitRef;
  readonly returned?: ClosedTurnPlannerCallReturnRecord;
  readonly returnCommitRef?: JournalCommitRef;
  readonly closure?: TurnClosureReference;
}

export interface SelectTaskAgentActivityInput {
  readonly taskId: TaskId;
  readonly query: TaskAgentActivitySelectionQuery;
  readonly currentAuthority?: AgentActivityCurrentAuthority;
  readonly nativeAllocations: readonly AgentActivityNativeSource[];
  readonly activeTurns: readonly AgentActivityActiveSource[];
  readonly childInvocations: readonly AgentActivityChildSource[];
  readonly runtimePoolLeases: readonly AgentActivityPoolSource[];
  readonly milestoneReviews: readonly AgentActivityReviewSource[];
  readonly plannerCalls?: readonly AgentActivityPlannerSource[];
  readonly unavailableSources: readonly TaskAgentActivityUnavailableSource[];
}

export interface SelectTaskActualExecutionGraphInput {
  readonly taskScope: TaskIdentityScope;
  readonly guidance?: TaskFlowGuidance;
  readonly nativeAllocations: readonly AgentActivityNativeSource[];
  readonly activeTurns: readonly AgentActivityActiveSource[];
  readonly rawChildInvocations: readonly AgentActivityGraphChildInvocationSource[];
  readonly childDeliveries: readonly AgentActivityGraphChildDeliverySource[];
  readonly businessClosures: readonly { readonly closure: TurnClosureReference; readonly commitRef: JournalCommitRef }[];
  readonly milestoneReviews: readonly AgentActivityReviewSource[];
  readonly plannerCalls: readonly AgentActivityPlannerSource[];
  readonly currentAuthority?: AgentActivityCurrentAuthority;
  readonly unavailableSources: readonly TaskAgentActivityUnavailableSource[];
}

export function selectTaskAgentActivity(input: SelectTaskAgentActivityInput): TaskAgentActivitySelectionOutcome {
  try {
    validateTaskAgentActivitySelectionQuery(input.query, input.taskId);
  } catch (error) {
    return {
      ok: false,
      failure: {
        code: 'agent-activity.invalid-selection',
        ownerId: SELECTOR_OWNER_ID,
        message: error instanceof Error ? error.message : String(error),
        nextAction: 'correct the selection query and retry',
      },
    };
  }
  return {
    ok: true,
    value: {
      taskId: input.taskId,
      mode: 'catalog',
      current: [],
      historical: [],
      unknown: [],
      unavailableSources: [...input.unavailableSources],
    },
  };
}

export function selectTaskActualExecutionGraph(input: SelectTaskActualExecutionGraphInput): TaskActualExecutionGraphSnapshot {
  return {
    taskScope: input.taskScope,
    ...(input.guidance === undefined ? {} : { guidance: input.guidance }),
    history: {
      status: 'not-recorded',
      reason: 'no-recorded-facts',
      ...(input.unavailableSources.length === 0 ? {} : { unavailable: [...input.unavailableSources] }),
    },
  };
}
