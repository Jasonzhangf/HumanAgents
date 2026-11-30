import {
  assertPlanStepDispatchBinding,
  id,
  isRccAccountsExhaustedError,
  standardTurnEndPublicText,
  validatePlanRevisionRecord,
  type AgentDriver,
  type AgentModelBinding,
  type AgentRoleDisplay,
  type AgentEvent,
  type AgentHandle,
  type Attention,
  type AgentOutput,
  type AdmittedTurn,
  type Checkpoint,
  type CheckpointBoundaryKind,
  type CycleId,
  type DecisionTraceRecord,
  type DurableCheckpointReceipt,
  type EvidenceRef,
  type JournalCommitRef,
  type LifecycleState,
  type NextAction,
  type OperationId,
  type OrganId,
  type PlanRevisionRecord,
  type PlanRevisionStep,
  type PlanStepDispatchBinding,
  type RawAsset,
  type RawFactEnvelope,
  type ProviderCloseResult,
  type ProviderError,
  type ProviderEvent,
  type ProviderRequestLifecycleEvent,
  type ProviderRequestPhase,
  type PreparedRecoveryCapture,
  type ProviderToolCall,
  type ToolExecutionFact,
  type TurnSegmentRecoveryFact,
  type TurnSegmentRecoveryOutcome,
  type ProviderSettleReceipt,
  type ScopeRef,
  type Task,
  type TaskId,
  type TaskInputRequest,
  type RequirementEnvelope,
  type WorkAssignment,
  type WorkResult,
  canonicalJsonStringify,
  validateProviderEvent,
  type PublicOutputBinding,
  type PublicOutputCandidate,
  type PublicOutputJournalPort,
  type PublicOutputPublication,
  type RecoveryAssetsReadback,
} from '../../../contracts/src/index.js';
import type { TaskPlanRevisionConsumerPort } from '../orchestration/task-plan-revisions.js';
import {
  bindAssignmentDelivery,
  type StandardTurnDeliveryBinding,
  type StandardTurnDeliveryReadback,
} from './standard-turn-delivery.js';
import { checkpointCommitId, completeCheckpoint, completeNativeCheckpoint, recallCheckpoint, sameCheckpoint, sameJournalCommitRef } from '../checkpoints/coordinator.js';
import {
  evaluateAndPersistTurnRecovery,
  reconcileHeldTurnEffectsForRecover,
  type ToolEffectLedgerPort,
} from '../checkpoints/effect-ledger-recovery.js';
import type { CommittedCheckpointRecord, LatestCheckpointRecord, NativeCheckpointJournalPort } from '../checkpoints/ports.js';
import type { AdvanceTurnResult } from '../agent-loop/runtime.js';
import { selectRuntimeTaskCurrentState } from './current-state.js';
import type { RuntimeTaskCurrentState, RuntimeTaskCurrentStateFacts, RuntimeTaskCurrentStateFactsPort,
  RuntimeTaskCurrentStatePort, RuntimeTaskCurrentStateRead, RuntimeTaskCurrentStateSelection,
  RuntimeTaskProcessingState, RuntimeTaskCurrentPlan } from './current-state.js';
import { computeReentryDecision, type CheckpointReentryDecision } from '../checkpoints/closure.js';
import type { CheckpointJournalPort } from '../checkpoints/ports.js';
import type { InteractionClosureRecord } from '../checkpoints/closure.js';
import { produceAdmittedTurn, newActiveTurnId, type RuntimeBindingSnapshot } from '../admission/admitted-turn.js';
import { TaskGrantDeniedError } from '../admission/task-grant.js';
import { ActiveTurnContext, RuntimeActiveTurnError, childInvocationId } from '../context/active-turn-context.js';
import type { ActiveTurnJournalPort, ActiveTurnSegmentCaptureExactRead } from '../context/active-turn-journal.js';
import { ActiveTurnRecoveryCapture, type ActiveTurnProviderProducer, type RecoveryCaptureReferences } from '../context/recovery-assets.js';
import type {
  ChildCallAdoptionInput,
  ChildCallPort,
  ChildCallPrepareInput,
  ChildCallReturnInput,
  ChildCallReviewCheckpointInput,
  ChildCallReviewCheckpointReceipt,
  PreparedChildCall,
} from '../orchestration/types.js';
import { publishRequiredAttention, type AttentionPort } from '../control/attention.js';
import type { RequestStopCommand } from '../control/control-command.js';
import { executeStopControl } from '../control/runtime-stop.js';
import {
  StopSettlementCommitError,
  type CheckpointCommitPort,
  type StopSettlementRecovery,
} from '../control/steering.js';
import type { AgentHookStage } from '../agent-io/events.js';
import type { AgentIoEventBudget } from '../agent-io/types.js';
import { BudgetedProviderObservations, DEFAULT_UI_EXECUTION_EVENT_BUDGET } from './execution-budget.js';
import { ContextCommitter, type PublishedContext } from '../context/index.js';
import { createHookRegistry, type AgentHookRegistry } from '../hooks/index.js';
import { AgentRuntime, bindAgentDriver, type AgentRuntimeObservation, type AgentRuntimeClosure } from '../nodes/agent-runtime.js';
import { RUNTIME_NODE_MARKERS } from '../nodes/node-registry.js';
import {
  appendTaskRevision,
  type TaskRevision,
  type TaskRevisionState,
  type TaskUpdateDecision,
  type ImplicitExecutorPlanInput,
  type RequirementAdmissionReceipt,
} from '../admission/index.js';
import type { OrchestrationManager } from '../orchestration/manager.js';
import {
  createRetryCycleManager,
  type AgentRuntimePoolManager,
  type ExecutionAgentPort,
  type ExecutorReviewEvidence,
  type RetryCycleConfigSet,
  type RetryCycleIssue,
  type RetryCycleJournalPort,
} from '../orchestration/index.js';
import type { ExplicitIntakeState } from '../intake/explicit-intake.js';
import type { RequirementInboxState } from '../intake/requirement-inbox.js';
import type { ConfirmationLedgerState, PersistedSubmittedReceipt } from '../explicit-brain/router.js';
import type { DispatchInput } from '../orchestration/types.js';
import { currentColdSegment, resumeColdExecution, type ColdExecutionLifecycleBinding, type PreparedColdExecution,
  type RuntimeColdExecutionProducer, type RuntimeColdExecutionResumeRequest } from './cold-execution-resume.js';
import { classifyErrorPolicy } from '../../../core/src/error-policy.js';
import {
  assertTaskCloseTransition,
  classifyTaskBlocker,
  planBlockedManagerSteps,
  type ManagerLifecycleStep,
  type TaskBlockerCategory,
  type TaskCloseOutcome,
} from '../../../core/src/lifecycle.js';
import { planBlockedRecovery } from '../../../core/src/tool-execution-lifecycle.js';

const STEP_OWNER = 'humanagent.runtime';
type TaskStepPublisher = (input: { readonly state: string; readonly summary: string }) => void;
const taskStepPublishers = new WeakMap<AgentRuntimePoolManager, TaskStepPublisher>();
const NATIVE_START_RETRY_LIMIT = 10;
const NATIVE_START_MAX_ATTEMPTS = NATIVE_START_RETRY_LIMIT + 1;
const NATIVE_START_RETRY_DELAYS_MS = [1_000, 2_000, 4_000, 8_000] as const;

/**
 * The App's closed-turn Planner receives the task's existing runtime pool. This
 * read-only lookup lets that real Planner boundary publish its two observed
 * steps through the pool's task owner without creating a second event bus.
 */
export function taskStepPublisherForPool(
  pool: AgentRuntimePoolManager,
): TaskStepPublisher | undefined {
  return taskStepPublishers.get(pool);
}

export type RuntimeTaskError = {
  readonly code: string;
  readonly ownerId: string;
  readonly message: string;
  readonly retryable: boolean;
  readonly nextAction: string;
  readonly evidenceRefs?: readonly EvidenceRef[];
  readonly cleanupError?: RuntimeTaskError;
};

/** A single cancellable wait before a fresh Provider start attempt. */
export interface RuntimeTransientRetryWaitInput {
  readonly delayMs: number;
  readonly deadlineAt: string;
  readonly attemptNumber: number;
  readonly taskId: TaskId;
  readonly operationId: OperationId;
  readonly executionEpoch: number;
  readonly signal: AbortSignal;
}

export type RuntimeTransientRetryWaiter = (input: RuntimeTransientRetryWaitInput) => Promise<void>;

export type RuntimeTransientRetryStopObligation =
  | 'stopped-checkpoint'
  | 'inspection-stop-settlement'
  | 'provider-close'
  | 'stopped-terminal';

type RuntimeTransientRetryProviderClose = Pick<
  ProviderCloseResult,
  'state' | 'evidenceRefs' | 'ownerId' | 'nextAction'
> & { readonly retained: boolean };

type MutableRuntimeTaskError = Omit<RuntimeTaskError, 'evidenceRefs' | 'cleanupError'> & {
  evidenceRefs?: readonly EvidenceRef[];
  cleanupError?: RuntimeTaskError;
};

export type RuntimeTaskEventKind =
  | 'execution.started'
  | 'provider.model'
  | 'provider.output'
  | 'provider.tool'
  | 'provider.tool-result'
  | 'provider.error'
  | 'execution.settling'
  | 'execution.retry'
  | 'checkpoint.committed'
  | 'execution.terminal'
  | 'attention.opened'
  | 'attention.resolved';

export interface RuntimeTaskEvent {
  readonly eventId: string;
  readonly seq: number;
  readonly occurredAt: string;
  readonly taskId: TaskId;
  readonly operationId: string;
  readonly executionEpoch: number;
  readonly kind: RuntimeTaskEventKind;
  readonly state: string;
  readonly summary: string;
  readonly rawText?: string;
  readonly unprojected?: boolean;
  readonly evidenceRefs: readonly EvidenceRef[];
  /**
   * Real provider-reported turn identity. Only present when the provider
   * reported one; the runtime never synthesizes a turn id.
   */
  readonly turnId?: string;
  readonly requestId?: string;
  readonly parentRequestId?: string;
  /** Provider-reported occurrence time, when the provider reported one. */
  readonly providerOccurredAt?: string;
  readonly ownerId?: string;
  readonly retryable?: boolean;
  readonly nextAction?: string;
  readonly terminalPhase?: 'provider' | 'final';
  readonly callId?: string;
  readonly toolId?: string;
  readonly arguments?: unknown;
  readonly status?: 'succeeded' | 'failed' | 'blocked' | 'cancelled' | 'unknown';
  readonly error?: RuntimeTaskError;
  /** The provider attempt that follows the declared transient-error backoff. */
  readonly attemptNumber?: number;
  /** Total attempts, including the initial attempt and its bounded retries. */
  readonly maxAttempts?: number;
  /** Typed ISO deadline for the current backoff. */
  readonly retryDeadlineAt?: string;
  /** The exact declared wait before the next provider attempt. */
  readonly retryDelayMs?: number;
  /**
   * Provider wire identity, when the provider reported one. This is diagnostic
   * provenance only and never substitutes for the operation identity above.
   */
  readonly externalResponseId?: string;
  /** Provider-reported response model, when the provider reported one. */
  readonly responseModel?: string;
  /** All provider-reported output refs, in provider order. */
  readonly outputRefs?: readonly string[];
  readonly outputRef?: string;
  readonly outputDigest?: string;
  readonly executionFact?: ToolExecutionFact;
  readonly boundPlanRevisionId?: string;
  readonly boundPlanStepId?: string;
}

/**
 * Provider-reported request identity for one request attempt of a task. Every
 * field comes from the provider binding's own lifecycle report.
 */
export interface RuntimeTaskRequestIdentity {
  readonly turnId: string;
  readonly requestId: string;
  readonly parentRequestId?: string;
  readonly phase: ProviderRequestPhase;
  readonly occurredAt: string;
}

export interface RuntimeTaskSnapshot {
  readonly taskId: TaskId;
  readonly title: string;
  readonly directive: string;
  readonly directiveRevision: number;
  readonly executedDirectiveRevision?: number;
  readonly directiveSeq?: number;
  readonly lastExecutionSeq?: number;
  readonly boardOwner?: RuntimeTaskBoardOwner;
  readonly taskKind: 'work' | 'inspection';
  readonly state: LifecycleState;
  readonly currentState: string;
  readonly nextStep: string;
  readonly createdAt?: string;
  readonly updatedAt: string;
  readonly input: string;
  readonly output: string;
  readonly currentNode: string;
  readonly operationId?: string;
  readonly executionRelease?: 'prepared' | 'releasing' | 'released';
  readonly executionEpoch?: number;
  readonly cycleId?: string;
  /** The one open input request that blocks continuation of this task, if any. */
  readonly inputRequest?: TaskInputRequest;
  /** Each question this task already consumed, with the user's exact answer. */
  readonly consumedInputRequests?: readonly {
    readonly request: TaskInputRequest;
    readonly answer: string;
  }[];
  /** Rebuildable committed public-output projection for the current operation/epoch. */
  readonly publicOutput?: PublicOutputPublication;
  readonly orchestrated: boolean;
  readonly planRevision?: PlanRevisionRecord;
  readonly planRevisions?: readonly PlanRevisionRecord[];
  readonly boundPlanRevisionId?: string;
  readonly boundPlanStepId?: string;
  readonly allowedActions: readonly string[];
  readonly recentEvents: readonly RuntimeTaskEvent[];
  readonly events: readonly RuntimeTaskEvent[];
  readonly checkpoint?: {
    readonly checkpointId: string;
    readonly seq: number;
    readonly outcome: string;
    readonly summary: string;
    readonly checkpointKind?: CheckpointBoundaryKind;
    readonly recoveryOutcome?: TurnSegmentRecoveryOutcome;
    readonly recoveryFact?: TurnSegmentRecoveryFact;
    readonly committedAt?: string;
    readonly committedAtUnavailableReason?: string;
    readonly evidenceRefs: readonly EvidenceRef[];
  };
  /**
   * The most recent request identity the provider binding itself reported for
   * this task. It is absent until the binding reports one; the runtime never
   * synthesizes a turn or request id.
   */
  readonly requestIdentity?: RuntimeTaskRequestIdentity;
  readonly error?: RuntimeTaskError;
}

export interface RuntimeTaskDiagnosis {
  readonly taskId: TaskId;
  readonly title: string;
  readonly state: LifecycleState;
  readonly currentState: string;
  readonly nextStep: string;
  readonly allowedActions: readonly string[];
  readonly running: boolean;
  readonly stopping: boolean;
  readonly blockerCategory: TaskBlockerCategory;
  readonly hasVerifiedDeliverable: boolean;
  readonly hasUnknownMutatingEffect: boolean;
  readonly hasPendingStop: boolean;
  readonly recommendedSteps: readonly ManagerLifecycleStep[];
  readonly deliverableSummary?: string;
  readonly publicOutputState?: string;
  readonly checkpoint?: {
    readonly checkpointId: string;
    readonly seq: number;
    readonly outcome: string;
    readonly summary: string;
    readonly recoveryOutcome?: TurnSegmentRecoveryOutcome;
    readonly heldUnknownCalls?: readonly {
      readonly callId: string;
      readonly toolName: string;
      readonly state: string;
    }[];
  };
  readonly error?: RuntimeTaskError;
  readonly recentEvents: readonly {
    readonly kind: string;
    readonly state?: string;
    readonly summary: string;
    readonly occurredAt: string;
  }[];
  readonly inputRequest?: TaskInputRequest;
  readonly blockerResolution?: {
    readonly category: TaskBlockerCategory;
    readonly resolution: string;
    readonly resolvedAt: string;
  };
  readonly closed?: {
    readonly outcome: TaskCloseOutcome;
    readonly reason: string;
    readonly closedAt: string;
  };
}

export interface RuntimeTaskResolveBlockerResult {
  readonly snapshot: RuntimeTaskSnapshot;
  readonly diagnosis: RuntimeTaskDiagnosis;
  readonly resolved: boolean;
  readonly actionTaken: string;
  readonly message: string;
}

export interface RuntimeTaskCloseResult {
  readonly snapshot: RuntimeTaskSnapshot;
  readonly diagnosis: RuntimeTaskDiagnosis;
  readonly outcome: TaskCloseOutcome;
  readonly reason: string;
  readonly closedAt: string;
}

export type RuntimeTaskBoardOwner =
  | { readonly scope: 'ceo'; readonly actorId: 'Alex' }
  | { readonly scope: 'project'; readonly projectId: string; readonly actorId: string };

export interface RuntimeTaskBoardEntry {
  readonly task: RuntimeTaskSnapshot;
  readonly owner: RuntimeTaskBoardOwner;
}

export interface RuntimeTaskBoardHistoryEntry extends RuntimeTaskBoardEntry {
  readonly previousOwner?: RuntimeTaskBoardOwner;
  readonly deletedAt?: string;
}

export interface RuntimeTaskBoard {
  readonly owner: RuntimeTaskBoardOwner;
  readonly current: readonly RuntimeTaskBoardEntry[];
  readonly history: readonly RuntimeTaskBoardHistoryEntry[];
}

/**
 * One real child lifecycle fact produced by the child call port or the native
 * child producer after the owning checkpoint / return / adoption mutation
 * already committed. The runtime observes it to project the same
 * `provider.model` step into the task event stream; it never synthesizes the
 * event itself.
 */
export interface RuntimeChildLifecycleEvent {
  readonly state: 'child.prepared' | 'child.returned' | 'child.adopted' | 'review.checkpointed';
  readonly kind: 'execution' | 'review';
  readonly invocationId: string;
  readonly turnId: string;
}

export type RuntimeChildLifecycleObserver = (event: RuntimeChildLifecycleEvent) => void;

export interface RuntimeExecutionDriver extends AgentDriver {
  close(): Promise<ProviderCloseResult>;
  /**
   * Hands this execution the typed child-call manager that already exists on
   * the task assembly. The coordinator calls it after `createTaskAssembly`
   * returns and before the root model request starts, passing the manager
   * straight from that typed owner: never through business args or metadata.
   * It stays optional so an existing driver with no child capability keeps
   * compiling and running unchanged; the coordinator never mints a manager,
   * driver, pool or assembly just to bind one.
   */
  bindChildCallManager?(
    manager: Pick<OrchestrationManager, 'callChild'>,
    observer?: RuntimeChildLifecycleObserver,
  ): void;
  /** Canonical turn owner; a transport or projection checkpoint cannot replace it. */
  readonly standardTurn?: {
    acceptReviews(refs: readonly JournalCommitRef[]): Promise<void>;
    readCheckpoint(): Promise<CommittedCheckpointRecord>;
    align(): Promise<AdvanceTurnResult>;
    /**
     * Reads the accepted standard-end delivery bundle for the retained
     * assignment. Native succeeded-result assembly requires this capability;
     * a missing reader is an explicit stop, never a fallback to operation refs
     * or drain text.
     */
    readDelivery?(): Promise<StandardTurnDeliveryReadback>;
  };
}

/**
 * The typed execution identity the coordinator allocates for one operation.
 * Everything here is produced by the coordinator's own task execution owner
 * (scope, runtime id, operation, cycle, Harness epoch, assignment, directive
 * input revision) before any external effect, so an execution can be prepared
 * and registered while still unreleased. `role` and `configuredAgentId` are the
 * typed control selection the actual owner supplies; they are never derived
 * from a dispatch label, transcript, task payload or metadata.
 */
export interface RuntimeExecutionAllocation {
  readonly runtimeId: string;
  readonly taskId: TaskId;
  readonly operationId: OperationId;
  readonly executionEpoch: number;
  readonly assignmentId: string;
  readonly scope: ScopeRef;
  readonly inputRefs: readonly string[];
  readonly ownerId: string;
  readonly directiveRevision: number;
  readonly inputRevision: number;
  readonly orchestrated: boolean;
  /**
   * The configured control selection for this execution, when the actual owner
   * bound one. Absent means no selection was supplied, which is not the same as
   * a default selection: the producer resolves it, and a same-role ambiguity
   * stays an explicit failure instead of a substituted route. This is the same
   * role vocabulary as the canonical Config `AgentRole`; contracts carry their
   * own equivalent copy so control-side consumers need not import Config.
   */
  readonly role?: AgentRoleDisplay;
  readonly configuredAgentId?: string;
}

/**
 * The exact input the driver factory receives: the allocated identity, plus
 * the binding/epoch this particular attempt selected. A Retry-10 attempt
 * selects its own binding and epoch, so those two are per-attempt while the
 * rest of the allocation stays the operation's own identity.
 */
export interface RuntimeExecutionPreparationInput extends RuntimeExecutionAllocation {
  readonly attemptBindingId?: string;
  readonly attemptExecutionEpoch: number;
}

/**
 * The release state of an allocated execution. `prepared` is the durable
 * identity that exists before any Provider runs; `released` means the actual
 * admission for that allocation completed and the driver may start. An
 * unreleased allocation must never be reported as a running Provider.
 */
export type RuntimeExecutionRelease =
  | { readonly state: 'prepared' }
  | { readonly state: 'released' };

/** The caller completes real registration/coverage here, outside Provider waits. */
export type RuntimeExecutionAdmission = (allocation: RuntimeExecutionAllocation) => Promise<void>;

export interface RuntimeExecutionDriverInput {
  readonly runtimeId: string;
  readonly taskId: TaskId;
  readonly operationId: OperationId;
  readonly executionEpoch: number;
  readonly assignmentId: string;
  readonly scope: ScopeRef;
  readonly inputRefs: readonly string[];
  readonly ownerId: string;
}

/**
 * The execution driver factory. The returned driver may be produced
 * synchronously, or asynchronously when the producer must resolve the actual
 * Provider for this execution first (configured selection, own probe, own
 * admission). The coordinator awaits the factory exactly once, before the
 * driver starts, so an unresolved selection can never dispatch a late request
 * to a Provider this execution never admitted. A factory that returns a plain
 * driver keeps the existing synchronous behavior.
 */
export type RuntimeExecutionDriverFactory = (
  input: RuntimeExecutionPreparationInput,
) => RuntimeExecutionDriver | Promise<RuntimeExecutionDriver>;

/**
 * The Retry-10 selected-binding driver factory. It is the same seam as
 * `RuntimeExecutionDriverFactory`: a retry attempt selects its own binding and
 * may produce that binding's driver asynchronously before the attempt starts.
 */
export type RuntimeExecutionDriverForBindingFactory = (
  bindingId: string,
  input: RuntimeExecutionPreparationInput,
) => RuntimeExecutionDriver | Promise<RuntimeExecutionDriver>;

export interface RuntimeExecutionCapabilities {
  readonly providerNeutralHarness: {
    readonly state: 'available';
    readonly ownerId: 'humanagent.runtime';
  };
  readonly requestResponseHooks: {
    readonly state: 'available';
    readonly ownerId: 'humanagent.runtime.hooks';
  };
  readonly agentIoRequestLifecycle: {
    readonly state: 'unavailable';
    readonly ownerId: 'humanagent.runtime.agent-io';
    readonly reason: string;
  };
  readonly contextCommitReentry: {
    readonly state: 'available';
    readonly ownerId: 'humanagent.runtime.checkpoints';
  };
  readonly checkpointSettlementCancellation: {
    readonly state: 'available';
    readonly ownerId: 'humanagent.runtime.control';
  };
  readonly eventBus: {
    readonly state: 'unavailable';
    readonly ownerId: 'humanagent.runtime.events';
    readonly reason: string;
  };
}

export interface RuntimeContextCommitResult {
  readonly checkpoint: Checkpoint;
  readonly context: PublishedContext<Checkpoint>;
  readonly reentry: CheckpointReentryDecision;
  readonly recordDigest?: string;
  /** First durable native commit receipt, when the store owns the native protocol. */
  readonly receipt?: DurableCheckpointReceipt;
}

export interface RuntimeExecutionComposition {
  readonly driver: RuntimeExecutionDriver;
  readonly runtime: AgentRuntime;
  readonly capabilities: RuntimeExecutionCapabilities;
  start(): Promise<AgentHandle>;
  submit(prompt: string): Promise<AgentOutput>;
  observe(): AsyncIterable<AgentRuntimeObservation>;
  settle(): Promise<AgentRuntimeClosure>;
  commitCheckpoint(checkpoint: Checkpoint, previous: Checkpoint | null): Promise<RuntimeContextCommitResult>;
  checkpointCommitPort(previous: Checkpoint | null): CheckpointCommitPort;
}

export interface RuntimeTaskJournalPort {
  append(record: RuntimeTaskJournalRecord): void;
  replay(): readonly RuntimeTaskJournalRecord[];
}

export interface RuntimeExplicitBrainJournalState {
  readonly intake: ExplicitIntakeState;
  readonly inbox: RequirementInboxState;
  readonly confirmationLedger: ConfirmationLedgerState;
  readonly dispatchLedger: readonly {
    readonly draftId: string;
    readonly taskId: TaskId;
    readonly operationId: OperationId;
    readonly executionEpoch?: number;
  }[];
  readonly requirementAdmissions?: readonly {
    readonly taskId: TaskId;
    readonly queue: 'interactive' | 'execution' | 'research' | 'maintenance';
    readonly receipt: unknown;
  }[];
  readonly submittedSubmissions: readonly PersistedSubmittedReceipt[];
  readonly decisionTraces?: readonly DecisionTraceRecord[];
  readonly taskInputRevisions?: readonly {
    readonly taskId: TaskId;
    readonly state: TaskRevisionState;
    readonly consumedInputRevision?: number;
  }[];
}

export type RuntimeTaskJournalRecord =
  | {
      readonly kind: 'task.created';
      readonly taskId: TaskId;
      readonly title: string;
      readonly directive: string;
      readonly directiveRevision: number;
      readonly createdAt: string;
      readonly taskCounter: number;
      readonly boardOwner?: RuntimeTaskBoardOwner;
      readonly taskKind?: 'work' | 'inspection';
    }
  | {
      readonly kind: 'task.updated';
      readonly taskId: TaskId;
      readonly title: string;
      readonly directive: string;
      readonly directiveRevision: number;
      readonly updatedAt: string;
    }
  | {
      readonly kind: 'task.deleted';
      readonly taskId: TaskId;
      readonly deletedAt: string;
    }
  | {
      readonly kind: 'task.blocker-resolved';
      readonly taskId: TaskId;
      readonly category: TaskBlockerCategory;
      readonly resolution: string;
      readonly resolvedAt: string;
      readonly operationId?: OperationId;
      readonly executionEpoch?: number;
    }
  | {
      readonly kind: 'task.closed';
      readonly taskId: TaskId;
      readonly outcome: TaskCloseOutcome;
      readonly reason: string;
      readonly closedAt: string;
      readonly deliverableSummary?: string;
    }
  | {
      /** One exact question-answer pair consumed by this task, in ask order. */
      readonly kind: 'task.input-answered';
      readonly taskId: TaskId;
      readonly request: TaskInputRequest;
      readonly answer: string;
      readonly answeredAt: string;
    }
  | {
      readonly kind: 'task.reassigned';
      readonly taskId: TaskId;
      readonly from?: RuntimeTaskBoardOwner;
      readonly to: RuntimeTaskBoardOwner;
      readonly occurredAt: string;
    }
  | {
      readonly kind: 'operation.started';
      readonly operationId: OperationId;
      readonly taskId: TaskId;
      readonly cycleId: CycleId;
      readonly scope: ScopeRef;
      readonly executionEpoch: number;
      readonly operationCounter: number;
      readonly cycleCounter: number;
      readonly startedAt: string;
      readonly input: string;
      readonly orchestrated?: boolean;
    }
  | {
      /**
       * The coordinator-owned execution allocation, persisted before any
       * external effect. It is the durable prepared identity an exact retry
       * reuses, and the exact input the bounded async preparation consumes.
       * `role`/`configuredAgentId` are the typed control selection the actual
       * owner supplied; they are never re-derived from a label or metadata.
       */
      readonly kind: 'operation.prepared';
      readonly allocation: RuntimeExecutionAllocation;
      readonly input: string;
      readonly operationCounter: number;
      readonly cycleCounter: number;
    }
  | {
      readonly kind: 'operation.event';
      readonly operationId: OperationId;
      readonly event: RuntimeTaskEvent;
      readonly taskOutput?: string;
      readonly error?: RuntimeTaskError;
      readonly zeroEffectAdmissionDenial?: true;
    }
  | {
      /**
       * Typed stop-control state for an execution interrupted between native
       * attempts. An append-only successor distinguishes an uncommitted stop
       * from a stopped checkpoint whose inspection/close path is unfinished.
       */
      readonly kind: 'operation.stop-settlement';
      readonly taskId: TaskId;
      readonly operationId: OperationId;
      readonly executionEpoch: number;
      readonly scope: ScopeRef;
      readonly state: 'pending' | 'checkpoint-committed' | 'provider-closed' | 'settled';
      readonly obligations: readonly RuntimeTransientRetryStopObligation[];
      readonly stopControl: NonNullable<TaskRecord['stopControl']>;
      readonly failure: RuntimeTaskError;
      readonly providerClose?: RuntimeTransientRetryProviderClose;
      readonly occurredAt: string;
    }
  | {
      readonly kind: 'explicit-brain.state';
      readonly state: RuntimeExplicitBrainJournalState;
    }
  | {
      readonly kind: 'interaction.closure';
      readonly closure: InteractionClosureRecord;
    };

export class RuntimeTaskControlError extends Error {
  constructor(
    readonly code: string,
    readonly ownerId: string,
    message: string,
    readonly nextAction: string,
  ) {
    super(message);
    this.name = 'RuntimeTaskControlError';
  }
}

const RUNTIME_OWNER = 'humanagent.runtime';

export interface TaskCheckpointStore extends CheckpointJournalPort, CheckpointCommitPort {}

export type RuntimePreparedStopCheckpointCandidate = Omit<Checkpoint, 'recoveryStateRef' | 'evidenceRefs'>;

export interface RuntimePreparedStopSelector {
  readonly taskId: TaskId;
  readonly operationId: OperationId;
  readonly executionEpoch: number;
}

/** Values read from the original durable requested fact. */
export interface RuntimePreparedStopRequested {
  readonly request: JournalCommitRef;
  readonly allocation: RuntimeExecutionAllocation;
  readonly checkpoint: RuntimePreparedStopCheckpointCandidate;
}

export interface RuntimePreparedStopSettled extends RuntimePreparedStopRequested {
  readonly state: 'settled';
  readonly settlement: JournalCommitRef;
  readonly recoveryStateRef: EvidenceRef;
}

export type RuntimePreparedStopReadback =
  | { readonly state: 'absent' }
  | (RuntimePreparedStopRequested & { readonly state: 'pending' })
  | RuntimePreparedStopSettled;

export type RuntimePreparedStopSettleResult = RuntimePreparedStopSettled | {
  readonly state: 'pending';
  readonly request: JournalCommitRef;
  readonly reason: 'preparation-active' | 'resource-unresolved' | 'admission-incomplete' | 'turn-input-incomplete' | 'effects-present';
  readonly evidenceRefs: readonly EvidenceRef[];
};

export interface RuntimePreparedExecutionStopPort {
  request(input: {
    readonly allocation: RuntimeExecutionAllocation;
    readonly checkpoint: RuntimePreparedStopCheckpointCandidate;
  }): Promise<JournalCommitRef>;
  read(selector: RuntimePreparedStopSelector): Promise<RuntimePreparedStopReadback>;
  hasPreparedExecutionHistory(allocation: RuntimeExecutionAllocation): Promise<boolean>;
  settle(selector: RuntimePreparedStopSelector): Promise<RuntimePreparedStopSettleResult>;
}

/** Exact inputs for deriving Provider settlement from committed native facts. */
export type RuntimeTaskProviderSettlementCapture =
  | { readonly version: 1; readonly source: RecoveryAssetsReadback }
  | { readonly version: 2; readonly source: ActiveTurnSegmentCaptureExactRead };

export interface RuntimeTaskProviderSettlementReadInput {
  readonly taskId: TaskId;
  readonly scope: ScopeRef;
  readonly turnId: string;
  /** Exact immutable capture selected by the cold-source tail, never an older allocation. */
  readonly currentSegment: RuntimeTaskProviderSettlementCapture | null;
}

export type RuntimeTaskProviderSettlementRead =
  | {
      readonly state: 'verified';
      readonly receipts: readonly ProviderSettleReceipt[];
    }
  | {
      readonly state: 'unknown';
      readonly reason: string;
    };

/**
 * Owner-bound cold settlement read. The App composition derives a receipt from
 * the committed active-turn terminal, producer drain and resource close. The
 * public recovery request never supplies this evidence.
 */
export interface RuntimeTaskProviderSettlementReadPort {
  read(input: RuntimeTaskProviderSettlementReadInput): Promise<RuntimeTaskProviderSettlementRead>;
}

export type RuntimeInspectionStopCompletion =
  | { readonly state: 'not-applicable' }
  | {
      readonly state: 'complete';
      readonly settlementCommitRefs: readonly JournalCommitRef[];
      readonly cycleClosedCommitRef?: JournalCommitRef;
    }
  | {
      readonly state: 'recovery-required';
      readonly settlementCommitRefs: readonly JournalCommitRef[];
      readonly cycleClosedCommitRef?: JournalCommitRef;
    }
  | { readonly state: 'unknown'; readonly reason: string };

/**
 * Runtime-owned inspection stop settlement. The injected owner reads retained
 * deliveries, commits I2 facts, and returns its own completion result.
 */
export interface RuntimeInspectionStopSettlementPort {
  settleStop(input: {
    readonly checkpoint: CommittedCheckpointRecord;
  }): Promise<RuntimeInspectionStopCompletion>;
  readStopCompletion(input: {
    readonly checkpoint: CommittedCheckpointRecord;
  }): Promise<RuntimeInspectionStopCompletion>;
}

export type RuntimeInspectionStopCompletionReadPort = Pick<RuntimeInspectionStopSettlementPort, 'readStopCompletion'>;

export interface RuntimeTaskHydrateReadSource {
  readonly checkpoint: Pick<CheckpointJournalPort, 'verify' | 'readLatest' | 'readCommitted' | 'readExecutionPosition'>
    & Partial<Pick<NativeCheckpointJournalPort, 'readNativeCheckpoint'>>;
  readonly currentState: Pick<RuntimeTaskCurrentStatePort, 'read'>;
  readonly hasCommittedActiveTurn?: (selector: RuntimePreparedStopSelector) => Promise<boolean>;
}

export interface RuntimeTaskCoordinatorOptions {
  readonly organId: OrganId;
  readonly defaultBoardOwner?: RuntimeTaskBoardOwner;
  readonly createDriver: RuntimeExecutionDriverFactory;
  /** Exact committed settlement read; absence retains the unknown-settlement hold. */
  readonly nativeProviderSettlement?: RuntimeTaskProviderSettlementReadPort;
  /**
   * Cold stop recovery has the durable allocation but no in-memory driver.
   * Bind the App's retained resource owner here; Runtime never re-enters the
   * preparation path merely to obtain a driver for close.
   */
  readonly closeRetainedTransientRetryProvider?: (
    allocation: RuntimeExecutionAllocation,
  ) => Promise<ProviderCloseResult>;
  /**
   * Same App composition's mandatory cold owners (source, grant, incarnation
   * config, original-turn recovery and native v2 composition). Absence keeps a
   * cold resume held; it never fabricates an empty producer.
   */
  readonly coldExecution?: RuntimeColdExecutionProducer;
  readonly admitExecution?: RuntimeExecutionAdmission;
  readonly preparedExecutionStop?: RuntimePreparedExecutionStopPort;
  /**
   * Reads back the files an execution produced, so the quality reviewer is
   * handed the artifact itself. A provider text summary cannot be verified
   * against acceptance criteria that describe file content, which leaves every
   * file-producing assignment stuck on an inconclusive review.
   */
  readonly producedArtifacts?: ProducedArtifactPort;
  /**
   * Optional Retry-10 provider avoidance. When present, provider execution is
   * chosen through a durable retry cycle before each attempt and the selected
   * binding drives the actual provider runtime. Absent config keeps the
   * existing single-binding behavior and never synthesizes an alternate route.
   */
  readonly providerRetry?: {
    readonly config: RetryCycleConfigSet;
    readonly journal: RetryCycleJournalPort;
    readonly createDriverForBinding: RuntimeExecutionDriverForBindingFactory;
  };
  readonly checkpointStoreFor: (taskId: TaskId, cycleId: CycleId) => TaskCheckpointStore;
  readonly effectLedgerFor?: (taskId: TaskId, cycleId: CycleId) => ToolEffectLedgerPort;
  readonly autoResumeOnHydrate?: boolean;
  readonly attentionPort: AttentionPort;
  readonly journal?: RuntimeTaskJournalPort;
  readonly currentStatePort?: RuntimeTaskCurrentStatePort;
  readonly hydrateReadFor?: (scope: ScopeRef) => Promise<RuntimeTaskHydrateReadSource | undefined>;
  /** Actual AgentLoop and native-save facts; unknown never becomes an empty recovery. */
  readonly currentStateFacts?: RuntimeTaskCurrentStateFactsPort;
  readonly publicOutputStoreFor?: (taskId: TaskId, cycleId: CycleId) => PublicOutputJournalPort;
  readonly hookRegistry?: AgentHookRegistry;
  readonly taskIdPrefix?: string;
  readonly now?: () => Date;
  /** Test seam for the same cancellable wait used by production execution. */
  readonly transientRetryWaiter?: RuntimeTransientRetryWaiter;
  /**
   * The declared request budget applied to one provider attempt observed as
   * normalized provider events. Streamed partials are activity only; a
   * continued-but-unclosed content unit exhausts the budget and drives the
   * standard stop control. Absent means `DEFAULT_UI_EXECUTION_EVENT_BUDGET`,
   * the production-calibrated backstop that stays looser than the transport
   * silence judgement so a slow but advancing request is never killed here.
   */
  readonly executionBudget?: Partial<AgentIoEventBudget>;
  readonly checkpointBoundary?: RuntimeCheckpointBoundaryPort;
  /** Runtime-owned I2 settlement for committed stopped checkpoints. */
  readonly inspectionStop?: RuntimeInspectionStopSettlementPort;
  /**
   * Narrow durable boundary for the Runtime-owned active turn. When bound, the
   * coordinator opens a durable admitted turn at admission, registers the real
   * Provider request chain, and records child invocation/delivery facts. When
   * absent the prior behaviour is unchanged.
   */
  readonly activeTurnJournal?: ActiveTurnJournalPort;
  readonly activeTurnJournalFor?: (binding: import('../../../contracts/src/index.js').ActiveTurnBinding) => ActiveTurnJournalPort;
  readonly initialInputStore?: {
    store(input: { readonly binding: import('../../../contracts/src/index.js').ActiveTurnBinding; readonly bytes: Uint8Array }): Promise<RawAsset>;
  };
  readonly recoveryReferencesFor?: (binding: import('../../../contracts/src/index.js').ActiveTurnBinding) => Promise<Pick<RecoveryCaptureReferences, 'completionLookups' | 'recovery'>>;
  /**
   * The verified runtime principal used to derive the task-scoped grant
   * authority. It is a wiring fact, not a control source; it is only supplied
   * to `permissionSnapshotFor` and is never persisted here.
   */
  readonly principalOwner?: string;
  /**
   * Runtime permission/binding snapshot used to open the active turn. It must
   * come from real assembled Runtime inputs. It is required whenever an
   * orchestrated execution is admitted; a missing snapshot stops the active
   * turn open instead of fabricating a permission revision.
   */
  readonly permissionSnapshot?: RuntimeBindingSnapshot;
  /**
   * Derives the real owner and permission revision from the task-scoped grant
   * instead of a static snapshot. When bound, `permissionSnapshot` supplies no
   * authority; the Runtime derives `runtimeId`/`executionEpoch` from the
   * operation and the returned owner/revision from the committed grant.
   */
  readonly permissionSnapshotFor?: (input: {
    readonly taskId: TaskId;
    readonly principalOwner: string;
  }) => Promise<Pick<RuntimeBindingSnapshot, 'ownerRef' | 'permissionRevision'>>;
  /**
   * Stores the refined child delivery asset so a cold read can resolve it. The
   * App assembles the durable store; the Runtime only references it.
   */
  readonly refinedDeliveryStore?: RefinedDeliveryStore;
  readonly executionPlanRevisionPort?: Pick<
    TaskPlanRevisionConsumerPort,
    'publishExecutionPlanRevision' | 'getExecutionPlanRevision' | 'replayExecutionPlanRevisions'
  >;
  readonly roleModelBindings?: Partial<
    Readonly<Record<'orchestration' | 'execution' | 'review', AgentModelBinding>>
  >;
  readonly orchestratorDecisionPort?: OrchestratorDecisionPort;
  readonly createTaskAssembly?: (input: {
    readonly task: Task;
    readonly scope: ScopeRef;
    readonly checkpointJournal: TaskCheckpointStore;
    readonly executionAgent?: ExecutionAgentPort;
    readonly maxAttempts?: number;
    readonly childCallPort?: ChildCallPort;
  }) => RuntimeTaskAssembly;
}

export interface OrchestratorStepCandidate {
  readonly kind: 'explore' | 'plan' | 'execute' | 'review';
  readonly targetAgentRole: 'orchestration' | 'execution' | 'review';
  readonly effectPolicy: 'readonly' | 'mutating';
  readonly objective: string;
}

export interface OrchestratorCompletedStepOutcome {
  readonly planRevisionId: string;
  readonly step: PlanRevisionStep;
  readonly status: 'succeeded' | 'failed' | 'blocked' | 'cancelled';
  readonly summary: string;
  readonly outputText?: string;
  readonly evidenceRefs: readonly EvidenceRef[];
}

export interface OrchestratorDecisionInput {
  readonly phase: 'initial' | 'post-step';
  readonly taskId: string;
  readonly operationId: string;
  readonly executionEpoch: number;
  readonly title: string;
  readonly directive: string;
  readonly input: string;
  readonly predecessorCheckpointId: string | null;
  readonly priorRevisions: readonly PlanRevisionRecord[];
  readonly completedSteps: readonly OrchestratorCompletedStepOutcome[];
  readonly dynamicStepSequence?: readonly OrchestratorStepCandidate[];
}

export type OrchestratorDecisionOutput =
  | {
      readonly decision: 'continue' | 'replan';
      readonly step: OrchestratorStepCandidate;
    }
  | {
      readonly decision: 'complete' | 'blocked';
      readonly step?: undefined;
    };

export interface OrchestratorDecisionPort {
  decide(input: OrchestratorDecisionInput): Promise<OrchestratorDecisionOutput> | OrchestratorDecisionOutput;
}

export function selectProductionOrchestratorStep(
  input: Pick<OrchestratorDecisionInput, 'title' | 'directive' | 'input'>,
): OrchestratorStepCandidate {
  const combined = `${input.title}\n${input.directive}\n${input.input}`;
  const hasReviewIntent =
    /\b(code\s+review|review\s+only|audit\s+only|quality\s+review|security\s+audit|verify\s+compliance)\b/i.test(combined)
    || /(?:代码审查|专项审计|质量审查|仅审查|执行审查)/.test(combined);
  if (hasReviewIntent) {
    return {
      kind: 'review',
      targetAgentRole: 'review',
      effectPolicy: 'readonly',
      objective: input.input,
    };
  }
  const hasPlanOnlyIntent =
    /\b(draft\s+a?\s*plan|design\s+plan\s+only|produce\s+a?\s*plan|plan\s+only|architecture\s+plan)\b/i.test(combined)
    || /(?:仅制定计划|只输出规划|架构规划方案|生成执行计划)/.test(combined);
  if (hasPlanOnlyIntent) {
    return {
      kind: 'plan',
      targetAgentRole: 'orchestration',
      effectPolicy: 'readonly',
      objective: input.input,
    };
  }
  const hasExplicitReadOnlyMarker =
    /\b(read-only|readonly|do\s+not\s+modify|without\s+modifying)\b/i.test(combined)
    || /(?:只读|不修改任何文件|不要修改|严禁修改)/.test(combined);
  const hasMutatingVerb =
    !hasExplicitReadOnlyMarker
    && (
      /\b(file\.write|file\.edit|write\s+file|create\s+file|delete\s+file|modify\s+file|patch\s+file|apply\s+fix|implement|execute\s+the\s+change|execute\s+the\s+planned)\b/i.test(combined)
      || /(?:写入文件|创建文件|修改文件|删除文件|应用补丁)/.test(combined)
    );
  const hasExploreIntent =
    hasExplicitReadOnlyMarker
    || (
      !hasMutatingVerb
      && (
        /\b(file\.search|file\.read|search|find|locate|inspect|explore|summarize|read|list\s+files)\b/i.test(combined)
        || /(?:搜索|查找|检索|读取|查看|定位|探索|汇总)/.test(combined)
      )
    );
  if (hasExploreIntent) {
    return {
      kind: 'explore',
      targetAgentRole: 'execution',
      effectPolicy: 'readonly',
      objective: input.input,
    };
  }
  return {
    kind: 'execute',
    targetAgentRole: 'execution',
    effectPolicy: 'mutating',
    objective: input.input,
  };
}

/**
 * Durable store for refined child delivery assets. `store` returns a read
 * descriptor; `read` resolves the stored bytes by that descriptor.
 */
export interface RefinedDeliveryStore {
  store(input: {
    readonly scope: ScopeRef;
    readonly invocationId: string;
    readonly bytes: Uint8Array;
  }): Promise<RawAsset>;
  read(asset: RawAsset): Promise<Uint8Array>;
}

/** One file an execution wrote or presented, as the reviewer must see it. */
export interface ProducedArtifactFile {
  readonly path: string;
  readonly content: string;
  readonly assetRef?: string;
  readonly digest?: string;
}

export interface ProducedArtifactReadRequest {
  readonly taskId: TaskId;
  readonly operationId: OperationId;
  readonly executionEpoch: number;
  /** Workspace-relative paths the execution wrote, in tool-call order. */
  readonly paths: readonly string[];
  /** Immutable presented file artifacts recorded by the `present` tool. */
  readonly presentedArtifacts?: readonly {
    readonly path: string;
    readonly assetRef: string;
    readonly digest: string;
  }[];
}

/**
 * Reads produced files back for review. The runtime owns which paths count as
 * produced; the assembly owns how they are resolved and bounded.
 */
export interface ProducedArtifactPort {
  read(request: ProducedArtifactReadRequest): Promise<readonly ProducedArtifactFile[]>;
}

export interface RuntimeTaskAssembly {  readonly orchestration: OrchestrationManager;
  readonly runtimePool: AgentRuntimePoolManager;
}

export interface RuntimeCheckpointBoundary {
  readonly checkpoint: Checkpoint;
  readonly previous: Checkpoint | null;
  readonly recordDigest?: string;
}

export interface RuntimeCheckpointBoundaryPort {
  publish(input: RuntimeCheckpointBoundary): Promise<void>;
}

export interface TaskRecord {
  readonly taskId: TaskId;
  title: string;
  directive: string;
  directiveRevision: number;
  directiveSeq?: number;
  lastExecutionSeq?: number;
  boardOwner?: RuntimeTaskBoardOwner;
  taskKind: 'work' | 'inspection';
  deletedAt?: string;
  state: LifecycleState;
  currentState: string;
  nextStep: string;
  input: string;
  output: string;
  currentNode: string;
  createdAt: string;
  updatedAt: string;
  operationId?: OperationId;
  executionEpoch?: number;
  cycleId?: CycleId;
  /**
   * Confirmed `append`/`change` input revisions for this task. `appendTaskRevision`
   * is the single owner of the append-without-overwrite rule; this record only
   * retains its decision and how far the execution cycles have consumed it.
   */
  inputRevisionState?: TaskRevisionState;
  consumedInputRevision?: number;
  /**
   * The one open execution-time input request for this task. The Runtime owns
   * the request identity and the monotonic answer revision; answering it starts
   * the next execution cycle of the same task. There is at most one open
   * request per task, and it is consumed idempotently by its exact answer.
   */
  inputRequest?: TaskInputRequest;
  /** Consumed requests in ask order; the Journal is the only writer. */
  consumedInputRequests?: {
    readonly request: TaskInputRequest;
    readonly answer: string;
  }[];
  allowedActions: string[];
  runtime?: AgentRuntime;
  driver?: RuntimeExecutionDriver;
  /**
   * The durable execution allocation for the current operation, and its
   * release state. `running` only becomes true after the actual admission
   * released the prepared identity, so a task held during preparation is never
   * reported as an executing Provider.
   */
  allocation?: RuntimeExecutionAllocation;
  release?: RuntimeExecutionRelease;
  unstartedPreparedRestore?: {
    readonly allocation?: RuntimeExecutionAllocation;
    readonly operationId?: OperationId;
    readonly executionEpoch?: number;
    readonly lastExecutionSeq?: number;
    readonly cycleId?: CycleId;
    readonly input: string;
    readonly originalInput?: string;
    readonly orchestrated: boolean;
    readonly release?: RuntimeExecutionRelease;
    readonly state: LifecycleState;
    readonly currentState: string;
    readonly nextStep: string;
    readonly allowedActions: readonly string[];
  };
  releasePending?: Promise<RuntimeExecutionRelease>;
  coldBoundaryPending?: boolean;
  advancingTurn?: boolean;
  resolveRelease?: (release: RuntimeExecutionRelease) => void;
  rejectRelease?: (error: unknown) => void;
  composition?: RuntimeExecutionComposition;
  /** Settled closure of the retained cold execution, read by the generation lane. */
  resumedClosure?: AgentRuntimeClosure;
  checkpointBoundary?: ContextCheckpointBoundary;
  taskAssembly?: RuntimeTaskAssembly;
  /** Live Runtime-owned active turn for the current orchestrated execution. */
  activeTurn?: ActiveTurnContext;
  captureOwner?: ActiveTurnRecoveryCapture;
  preparedCapture?: PreparedRecoveryCapture;
  /** The budget observer that currently owns this task's provider stream. */
  budgetObservation?: BudgetedProviderObservations<AgentRuntimeObservation>;
  childTurns?: Map<string, { readonly context: ActiveTurnContext; readonly capture: ActiveTurnRecoveryCapture }>;
  originalInput?: string;
  /** The single Runtime-built assignment for the current orchestrated execution. */
  assignment?: WorkAssignment;
  implicitRequirement?: {
    readonly envelope: RequirementEnvelope;
    readonly admission: RequirementAdmissionReceipt;
  };
  events: RuntimeTaskEvent[];
  requestIdentity?: RuntimeTaskRequestIdentity;
  publicOutput?: PublicOutputPublication;
  checkpoint?: Checkpoint;
  checkpointSeq: number;
  /**
   * First durable native receipt projected with `checkpoint`. Absent for a
   * legacy v1 checkpoint or before cold hydrate reads the native relationship.
   */
  checkpointReceipt?: DurableCheckpointReceipt;
  currentStateCommitRef?: JournalCommitRef;
  currentPlan?: RuntimeTaskCurrentPlan;
  planRevision?: PlanRevisionRecord;
  planRevisions?: PlanRevisionRecord[];
  boundPlanRevisionId?: string;
  boundPlanStepId?: string;
  error?: RuntimeTaskError;
  orchestrated: boolean;
  running: boolean;
  stopping: boolean;
  /** Wakes the current transient-retry wait when execution stop is requested. */
  transientRetryCancel?: () => void;
  /** Recovery facts for a stop interrupted while waiting between native attempts. */
  transientRetryStopRecovery?: {
    readonly failure: RuntimeTaskError;
    readonly scope: ScopeRef;
    readonly providerClose?: RuntimeTransientRetryProviderClose;
  };
  /** One in-process owner for an overlapping retry-stop request. */
  transientRetryStopCompletion?: Promise<void>;
  /**
   * The single typed stop control that owns this task's pending settlement.
   * `retryStop` reuses this reason and actor instead of re-labelling the stop,
   * so an automatic budget stop stays `harness-control` and its
   * `request-budget-exceeded` reason reaches the committed checkpoint.
   */
  stopControl?: {
    readonly reason: string;
    readonly actorKind: 'human-operator' | 'harness-control';
  };
  blockerResolution?: {
    readonly category: TaskBlockerCategory;
    readonly resolution: string;
    readonly resolvedAt: string;
    readonly operationId?: OperationId;
    readonly executionEpoch?: number;
  };
  closedRecord?: {
    readonly outcome: TaskCloseOutcome;
    readonly reason: string;
    readonly closedAt: string;
    readonly deliverableSummary?: string;
  };
  postCommitRecoveryPending?: boolean;
  recoveryPromise?: Promise<RuntimeTaskSnapshot>;
  executionReady?: Promise<boolean>;
  resolveExecutionReady?: (ready: boolean) => void;
}

/** Attach the already-accepted operation identity without starting execution. */
function attachReplayedOperationIdentity(
  task: TaskRecord,
  operation: OperationRecord,
  release: RuntimeExecutionRelease = operation.allocation === undefined
    ? { state: 'released' }
    : { state: 'prepared' },
): void {
  task.operationId = operation.operationId;
  task.executionEpoch = operation.executionEpoch;
  task.input = operation.input;
  task.originalInput = operation.input;
  task.orchestrated = operation.orchestrated;
  task.release = release;
}

export interface OperationRecord {
  readonly operationId: OperationId;
  readonly taskId: TaskId;
  readonly executionEpoch: number;
  readonly input: string;
  readonly orchestrated: boolean;
  planRevision?: PlanRevisionRecord;
  planRevisions?: PlanRevisionRecord[];
  boundPlanRevisionId?: string;
  boundPlanStepId?: string;
  planStepBinding?: PlanStepDispatchBinding;
  orchestratorPrivateContext?: string;
  dynamicStepSequence?: readonly {
    readonly kind: 'explore' | 'plan' | 'execute' | 'review';
    readonly targetAgentRole: 'orchestration' | 'execution' | 'review';
    readonly effectPolicy: 'readonly' | 'mutating';
    readonly objective: string;
  }[];
  zeroEffectAdmissionDenial?: true;
  /** Original in-process preparation error, for diagnostics only. */
  preparationFailure?: { readonly cause: unknown };
  /**
   * The coordinator-owned allocation for this operation, once it has been
   * persisted. An exact retry of the same operation reuses this identity
   * instead of minting a second scope, runtime id or Harness epoch.
   */
  allocation?: RuntimeExecutionAllocation;
  operationCounter?: number;
  cycleCounter?: number;
  startedRecorded?: boolean;
  executionCompletion?: Promise<void>;
  readonly events: RuntimeTaskEvent[];
  seq: number;
}

function sameId(left: { readonly scope: string; readonly value: string } | undefined, right: { readonly scope: string; readonly value: string } | undefined): boolean {
  return left?.scope === right?.scope && left?.value === right?.value;
}


function sameScope(left: ScopeRef, right: ScopeRef): boolean {
  return sameId(left.organId, right.organId)
    && sameId(left.taskId, right.taskId)
    && sameId(left.cycleId, right.cycleId)
    && sameId(left.operationId, right.operationId);
}

/**
 * Sanitizes a locator or invocation identity into the id charset, so a validated
 * Runtime id can be minted from a human-readable reference that carries slashes
 * or colons. The locator itself is preserved verbatim on the evidence ref.
 */
function activeTurnSlug(value: string): string {
  return value.replace(/[^A-Za-z0-9._-]/g, '-');
}

function sameCheckpointBusinessScope(requested: ScopeRef, checkpoint: ScopeRef): boolean {
  return sameId(requested.organId, checkpoint.organId)
    && sameId(requested.taskId, checkpoint.taskId)
    && sameId(requested.cycleId, checkpoint.cycleId)
    && (!checkpoint.operationId || sameId(requested.operationId, checkpoint.operationId));
}

function nextActionForRuntimeState(state: LifecycleState): NextAction {
  switch (state) {
    case 'created':
    case 'waiting':
    case 'admitted':
      return { kind: 'wait' };
    case 'running':
      return { kind: 'continue' };
    case 'settling':
      return { kind: 'stop' };
    case 'blocked':
    case 'failed':
    case 'unknown':
    case 'stale':
      return { kind: 'recover' };
    default:
      return { kind: 'stop' };
  }
}

function toNextActionText(next: NextAction | undefined): string | undefined {
  return next ? `${next.kind}${next.ref ? `:${next.ref}` : ''}` : undefined;
}

function providerErrorProjection(error: ProviderError): RuntimeTaskError {
  return {
    code: error.code,
    ownerId: error.ownerId,
    message: error.message,
    retryable: error.retryable === 'retryable',
    nextAction: toNextActionText(error.nextAction) ?? RUNTIME_OWNER,
    evidenceRefs: error.evidenceRefs,
  };
}

function mapProviderEventKind(kind: ProviderEvent['kind']): RuntimeTaskEventKind {
  switch (kind) {
    case 'model': return 'provider.model';
    case 'output': return 'provider.output';
    case 'tool': return 'provider.tool';
    case 'error': return 'provider.error';
    case 'terminal': return 'execution.terminal';
    case 'attention': return 'attention.opened';
    case 'transport': return 'provider.error';
  }
}

function lifecycleStateLabel(state: LifecycleState): string {
  switch (state) {
    case 'created': return '已创建';
    case 'admitted': return '已准入';
    case 'running': return '运行中';
    case 'settling': return '收拢中';
    case 'succeeded': return '已完成';
    case 'waiting': return '等待决策';
    case 'blocked': return '受阻';
    case 'failed': return '失败';
    case 'cancelled': return '已取消';
    case 'stopped': return '已停止';
    case 'stale': return '过期';
    case 'unknown': return '未知';
  }
}

function taskNextStepText(next: NextAction): string {
  return next.kind === 'continue'
    ? '可发起新的执行'
    : `${next.kind}${next.ref ? `:${next.ref}` : ''}`;
}

function pendingTaskNextStepText(next: NextAction): string {
  return next.kind === 'continue'
    ? '查看任务详情'
    : `${next.kind}${next.ref ? `:${next.ref}` : ''}`;
}

/**
 * The single settled-task presentation rule. A completed task reports its
 * committed result without inventing a stop action; a stopped task reports the
 * committed closure without advertising another stop. Waiting or blocked alone
 * is not a human decision: the row keeps a concrete error/checkpoint action, or
 * points at task detail. Actual stop and retry-stop duties survive this rule.
 */
function settledBlockedAllowedActions(
  record: Pick<TaskRecord, 'allowedActions' | 'error' | 'postCommitRecoveryPending' | 'checkpoint' | 'operationId' | 'executionEpoch' | 'events'>,
): string[] {
  const retainedStopActions = record.allowedActions.filter((action) => action === 'stop' || action === 'retry-stop');
  if (retainedStopActions.length > 0) return retainedStopActions;
  if (record.checkpoint?.recoveryOutcome === 'recovery-hold-effect-unknown') return ['recover', 'stop'];
  const recoveryHeld = record.postCommitRecoveryPending === true
    || record.error?.code === 'execution.context-commit-hook.blocked'
    || record.error?.code?.startsWith('inspection.stop-settlement') === true
    || record.error?.code === 'recovery.facts.corrupt';
  if (recoveryHeld || record.checkpoint === undefined) return [];
  const opId = record.operationId?.value;
  if (opId === undefined) return [];
  const latestFinal = [...record.events].reverse().find((event) =>
    event.kind === 'execution.terminal'
    && event.terminalPhase === 'final'
    && event.operationId === opId);
  if (latestFinal === undefined) return [];
  if (record.executionEpoch !== undefined && latestFinal.executionEpoch !== record.executionEpoch) {
    return [];
  }
  const latestStartedEpoch = [...record.events].reverse().find((event) =>
    event.kind === 'execution.started' && event.operationId === opId)?.executionEpoch;
  if (latestStartedEpoch !== undefined && latestFinal.executionEpoch !== latestStartedEpoch) {
    return [];
  }
  return ['start'];
}

function applySettledTaskProjection(
  record: Pick<TaskRecord, 'state' | 'currentState' | 'nextStep' | 'allowedActions' | 'error' | 'publicOutput' | 'postCommitRecoveryPending' | 'checkpoint' | 'operationId' | 'executionEpoch' | 'events'>,
  fallbackNextStep: string,
): void {
  record.currentState = record.state === 'waiting' ? '等待中' : lifecycleStateLabel(record.state);
  const retainedStopActions = record.allowedActions.filter((action) => action === 'stop' || action === 'retry-stop');
  if (record.state === 'succeeded') {
    record.allowedActions = ['start'];
    record.nextStep = record.publicOutput?.state === 'committed' && record.publicOutput.commits.length > 0
      ? '查看已提交结果'
      : '查看任务详情';
  } else if (record.state === 'stopped') {
    record.allowedActions = ['start'];
    record.nextStep = '已收拢；可发起新的执行';
  } else if (record.state === 'failed' || record.state === 'cancelled') {
    record.allowedActions = retainedStopActions.length > 0 ? retainedStopActions : ['start'];
    record.nextStep = record.error?.nextAction ?? '检查错误 owner 与 next action';
  } else if (record.state === 'blocked') {
    record.allowedActions = settledBlockedAllowedActions(record);
    record.nextStep = record.error?.nextAction ?? fallbackNextStep;
  } else if (record.state === 'waiting') {
    record.allowedActions = retainedStopActions;
    record.nextStep = record.error?.nextAction ?? fallbackNextStep;
  } else {
    record.allowedActions = retainedStopActions;
    record.nextStep = fallbackNextStep;
  }
}

function closedLifecycleLabel(outcome: TaskCloseOutcome): string {
  switch (outcome) {
    case 'succeeded': return '已完成（已关闭）';
    case 'failed': return '已失败（已关闭）';
    case 'cancelled': return '已取消（已关闭）';
    case 'stopped': return '已停止（已关闭）';
  }
}

function taskDeliverableSummary(record: Pick<TaskRecord, 'output' | 'checkpoint' | 'closedRecord'>): string | undefined {
  const closed = record.closedRecord?.deliverableSummary?.trim();
  if (closed) return closed;
  const output = record.output?.trim();
  if (output) return output;
  if (record.checkpoint?.outcome === 'succeeded') {
    const summary = record.checkpoint.summary?.trim();
    if (summary) return summary;
  }
  return undefined;
}

function taskHasVerifiedDeliverable(
  record: Pick<TaskRecord, 'state' | 'output' | 'checkpoint' | 'blockerResolution' | 'closedRecord'>,
): boolean {
  const unknownHeld = record.checkpoint?.recoveryOutcome === 'recovery-hold-effect-unknown'
    && record.blockerResolution === undefined;
  if (unknownHeld) return false;
  if (record.state === 'succeeded') return true;
  return record.checkpoint?.outcome === 'succeeded' && taskDeliverableSummary(record) !== undefined;
}

function applyClosedTaskProjection(
  record: TaskRecord,
  closed: NonNullable<TaskRecord['closedRecord']>,
): void {
  record.state = closed.outcome;
  record.running = false;
  record.stopping = false;
  record.release = undefined;
  record.releasePending = undefined;
  record.postCommitRecoveryPending = false;
  if (closed.outcome !== 'failed') {
    record.error = undefined;
  }
  record.inputRequest = undefined;
  if (closed.outcome === 'succeeded' && !record.output.trim() && closed.deliverableSummary?.trim()) {
    record.output = closed.deliverableSummary.trim();
  }
  record.currentState = closedLifecycleLabel(closed.outcome);
  record.nextStep = closed.reason;
  record.allowedActions = ['start'];
  record.updatedAt = closed.closedAt;
}

function applyBlockerResolutionProjection(
  record: TaskRecord,
  resolved: NonNullable<TaskRecord['blockerResolution']>,
): void {
  if (resolved.operationId !== undefined && record.operationId !== undefined
    && resolved.operationId.value !== record.operationId.value) {
    return;
  }
  if (resolved.executionEpoch !== undefined && record.executionEpoch !== undefined
    && resolved.executionEpoch !== record.executionEpoch) {
    return;
  }
  record.error = undefined;
  record.postCommitRecoveryPending = false;
  record.recoveryPromise = undefined;
  record.release = undefined;
  record.releasePending = undefined;
  record.running = false;
  record.stopping = false;
  if (record.state === 'blocked' || record.state === 'unknown') {
    record.state = 'stopped';
    record.currentState = '阻塞已解除';
    record.nextStep = taskHasVerifiedDeliverable(record)
      ? '阻塞已解除且已有成功产出，可确认关闭为完成或重新派发执行'
      : '阻塞已解除（已停靠为 stopped），可重新派发执行或明确关闭任务';
    record.allowedActions = ['start'];
    record.updatedAt = resolved.resolvedAt;
  }
}

function applyManagerTaskOverrides(record: TaskRecord): void {
  if (record.closedRecord !== undefined) {
    applyClosedTaskProjection(record, record.closedRecord);
    return;
  }
  if (record.blockerResolution !== undefined) {
    applyBlockerResolutionProjection(record, record.blockerResolution);
  }
}

function applyTaskControlJournalRecord(
  task: TaskRecord,
  record: Extract<RuntimeTaskJournalRecord, { readonly kind: 'task.blocker-resolved' | 'task.closed' }>,
): void {
  if (record.kind === 'task.blocker-resolved') {
    task.blockerResolution = {
      category: record.category,
      resolution: record.resolution,
      resolvedAt: record.resolvedAt,
      ...(record.operationId === undefined ? {} : { operationId: record.operationId }),
      ...(record.executionEpoch === undefined ? {} : { executionEpoch: record.executionEpoch }),
    };
    if (!task.operationId) {
      applyBlockerResolutionProjection(task, task.blockerResolution);
    }
    return;
  }
  task.closedRecord = {
    outcome: record.outcome,
    reason: record.reason,
    closedAt: record.closedAt,
    ...(record.deliverableSummary === undefined ? {} : { deliverableSummary: record.deliverableSummary }),
  };
  if (!task.operationId) {
    applyClosedTaskProjection(task, task.closedRecord);
  }
}

function buildTaskDiagnosis(record: TaskRecord): RuntimeTaskDiagnosis {
  const hasUnknownMutatingEffect = record.checkpoint?.recoveryOutcome === 'recovery-hold-effect-unknown'
    && record.blockerResolution === undefined;
  const hasPendingStop = record.stopping || record.allowedActions.includes('retry-stop');
  const deliverableSummary = taskDeliverableSummary(record);
  const hasVerifiedDeliverable = taskHasVerifiedDeliverable(record);
  const blockerCategory = classifyTaskBlocker({
    state: record.state,
    errorCode: record.error?.code,
    errorMessage: record.error?.message,
    recoveryOutcome: hasUnknownMutatingEffect ? record.checkpoint?.recoveryOutcome : undefined,
    postCommitRecoveryPending: record.postCommitRecoveryPending,
    hasPendingInputRequest: record.inputRequest !== undefined,
    currentState: record.currentState,
    allowedActions: record.allowedActions,
  });
  const recommendedSteps = planBlockedManagerSteps({
    state: record.state,
    category: blockerCategory,
    hasVerifiedDeliverable,
  });
  const heldUnknownCalls = record.checkpoint?.recoveryFact?.toolEffects
    .filter((entry) => entry.state === 'dispatched-effect-unknown'
      || record.checkpoint?.recoveryFact?.unknownMutatingCallIds?.includes(entry.callId) === true)
    .map((entry) => ({
      callId: entry.callId,
      toolName: entry.toolName,
      state: entry.state,
    }));
  return {
    taskId: record.taskId,
    title: record.title,
    state: record.state,
    currentState: record.currentState,
    nextStep: record.nextStep,
    allowedActions: record.allowedActions,
    running: record.running,
    stopping: record.stopping,
    blockerCategory,
    hasVerifiedDeliverable,
    hasUnknownMutatingEffect,
    hasPendingStop,
    recommendedSteps,
    ...(deliverableSummary === undefined ? {} : { deliverableSummary }),
    ...(record.publicOutput === undefined ? {} : { publicOutputState: record.publicOutput.state }),
    ...(record.checkpoint === undefined
      ? {}
      : {
          checkpoint: {
            checkpointId: record.checkpoint.id.value,
            seq: record.checkpoint.seq,
            outcome: record.checkpoint.outcome,
            summary: record.checkpoint.summary,
            ...(record.checkpoint.recoveryOutcome === undefined
              ? {}
              : { recoveryOutcome: record.checkpoint.recoveryOutcome }),
            ...(heldUnknownCalls === undefined || heldUnknownCalls.length === 0 ? {} : { heldUnknownCalls }),
          },
        }),
    ...(record.error === undefined ? {} : { error: record.error }),
    recentEvents: record.events.slice(-8).map((event) => ({
      kind: event.kind,
      ...(event.state === undefined ? {} : { state: event.state }),
      summary: event.summary,
      occurredAt: event.occurredAt,
    })),
    ...(record.inputRequest === undefined ? {} : { inputRequest: record.inputRequest }),
    ...(record.blockerResolution === undefined
      ? {}
      : {
          blockerResolution: {
            category: record.blockerResolution.category,
            resolution: record.blockerResolution.resolution,
            resolvedAt: record.blockerResolution.resolvedAt,
          },
        }),
    ...(record.closedRecord === undefined
      ? {}
      : {
          closed: {
            outcome: record.closedRecord.outcome,
            reason: record.closedRecord.reason,
            closedAt: record.closedRecord.closedAt,
          },
        }),
  };
}

/**
 * Mutable projection state rebuilt from task Journal records. It is the exact
 * shape the coordinator's own replay writes, so a cold read-only consumer gets
 * the same inventory and event identity rules without owning a lifecycle.
 */
export interface TaskJournalReplayState {
  taskCounter: number;
  operationCounter: number;
  cycleCounter: number;
  mutationSeq?: number;
  tasks: Map<string, TaskRecord>;
  operations: Map<string, OperationRecord>;
  scopes: Map<string, ScopeRef>;
  deletedTaskIds: Set<string>;
  deletedBoardHistory: Map<string, TaskRecord>;
  boardHistory: RuntimeTaskBoardHistoryEntry[];
}

function applyPersistedTransientRetryStopFact(
  task: TaskRecord,
  record: Extract<RuntimeTaskJournalRecord, { readonly kind: 'operation.stop-settlement' }>,
): void {
  task.stopControl = record.stopControl;
  if (record.state === 'settled') {
    task.transientRetryStopRecovery = undefined;
    task.error = undefined;
    task.postCommitRecoveryPending = false;
    return;
  }
  task.transientRetryStopRecovery = {
    failure: record.failure,
    scope: record.scope,
    ...(record.providerClose === undefined ? {} : { providerClose: record.providerClose }),
  };
  task.error = record.failure;
  task.postCommitRecoveryPending = record.state === 'checkpoint-committed' || record.state === 'provider-closed';
}

/**
 * Removes every operation and scope whose operation belongs to `taskIdValue`.
 * A deleted task owns the custody end of its execution bindings: neither the
 * live coordinator nor a cold replay may keep a stale operation that a rebuild
 * could later silently reuse.
 */
function retireTaskOperationBindings(
  operations: Map<string, OperationRecord>,
  scopes: Map<string, ScopeRef>,
  taskIdValue: string,
): void {
  for (const [key, operation] of operations) {
    if (operation.taskId.value !== taskIdValue) continue;
    operations.delete(key);
    scopes.delete(key);
  }
}

function sameBoardOwner(left: RuntimeTaskBoardOwner | undefined, right: RuntimeTaskBoardOwner | undefined): boolean {
  if (left === undefined || right === undefined) return left === right;
  return left.scope === right.scope
    && left.actorId === right.actorId
    && (left.scope === 'ceo' || (right.scope === 'project' && left.projectId === right.projectId));
}

/**
 * Appends one consumed question-answer pair once. A Journal replay may see the
 * same committed record again after a restart; the exact request id keeps the
 * projection a single ordered history.
 */
function appendConsumedInputRequest(
  history: readonly { readonly request: TaskInputRequest; readonly answer: string }[] | undefined,
  record: { readonly request: TaskInputRequest; readonly answer: string },
): { readonly request: TaskInputRequest; readonly answer: string }[] {
  if (history?.some((entry) => entry.request.requestId === record.request.requestId)) {
    return [...history!];
  }
  return [
    ...(history ?? []),
    { request: record.request, answer: record.answer },
  ];
}

/**
 * Folds task Journal records into projection state. This is the replay rule a
 * cold read-only reader reuses: it restores only identity, inventory, input,
 * output and events. It never claims live running state and never writes.
 */
export function replayTaskJournalRecords(
  state: TaskJournalReplayState,
  records: readonly RuntimeTaskJournalRecord[],
): void {
  const nextSeq = (): number => {
    state.mutationSeq = (state.mutationSeq ?? 0) + 1;
    return state.mutationSeq;
  };
  for (const record of records) {
    switch (record.kind) {
      case 'task.created': {
        state.taskCounter = Math.max(state.taskCounter, record.taskCounter);
        if (state.tasks.has(record.taskId.value)) break;
        state.tasks.set(record.taskId.value, {
          taskId: record.taskId,
          title: record.title,
          directive: record.directive,
          directiveRevision: record.directiveRevision,
          directiveSeq: nextSeq(),
          boardOwner: record.boardOwner,
          taskKind: record.taskKind ?? 'work',
          state: 'created',
          currentState: '已创建',
          nextStep: '选择模式并发起执行',
          input: '',
          output: '',
          currentNode: RUNTIME_NODE_MARKERS.inputReceived,
          createdAt: record.createdAt,
          updatedAt: record.createdAt,
          allowedActions: ['start'],
          events: [],
          checkpointSeq: 0,
          orchestrated: false,
          running: false,
          stopping: false,
        });
        break;
      }
      case 'task.updated': {
        const task = state.tasks.get(record.taskId.value);
        if (task) {
          if (record.directive !== task.directive || record.directiveRevision > task.directiveRevision) {
            task.directiveSeq = nextSeq();
          }
          task.title = record.title;
          task.directive = record.directive;
          task.directiveRevision = record.directiveRevision;
          task.updatedAt = record.updatedAt;
        }
        break;
      }
      case 'task.deleted': {
        state.deletedTaskIds.add(record.taskId.value);
        const task = state.tasks.get(record.taskId.value);
        if (task) {
          task.deletedAt = record.deletedAt;
          state.deletedBoardHistory.set(record.taskId.value, task);
        }
        state.tasks.delete(record.taskId.value);
        retireTaskOperationBindings(state.operations, state.scopes, record.taskId.value);
        break;
      }
      case 'task.input-answered': {
        const task = state.tasks.get(record.taskId.value);
        if (task === undefined) break;
        task.consumedInputRequests = appendConsumedInputRequest(task.consumedInputRequests, record);
        break;
      }
      case 'task.reassigned': {
        const task = state.tasks.get(record.taskId.value);
        const deleted = state.deletedBoardHistory.get(record.taskId.value);
        const priorOwner = task?.boardOwner ?? deleted?.boardOwner;
        if (!sameBoardOwner(priorOwner, record.from)) break;
        if (sameBoardOwner(priorOwner, record.to)) break;
        if (task && priorOwner) state.boardHistory.push({ task: taskSnapshotFromRecord(task, state.scopes), owner: priorOwner, previousOwner: priorOwner });
        if (task) task.boardOwner = record.to;
        if (deleted) deleted.boardOwner = record.to;
        break;
      }
      case 'task.blocker-resolved':
      case 'task.closed': {
        const task = state.tasks.get(record.taskId.value);
        if (task !== undefined) {
          applyTaskControlJournalRecord(task, record);
        }
        break;
      }
      case 'operation.prepared': {
        state.operationCounter = Math.max(state.operationCounter, record.operationCounter);
        state.cycleCounter = Math.max(state.cycleCounter, record.cycleCounter);
        // A late preparation for a task the Journal already deleted must not
        // revive the execution, exactly like the `operation.event` guard below.
        if (!state.tasks.has(record.allocation.taskId.value)
          && state.deletedTaskIds.has(record.allocation.taskId.value)) break;
        const existing = state.operations.get(record.allocation.operationId.value);
        if (existing && existing.allocation !== undefined) {
          if (
            existing.allocation.taskId.value !== record.allocation.taskId.value
            || existing.allocation.operationId.value !== record.allocation.operationId.value
            || existing.allocation.executionEpoch !== record.allocation.executionEpoch
          ) {
            throw new RuntimeTaskControlError(
              'journal.corrupt',
              RUNTIME_OWNER,
              `journal prepared allocation ${record.allocation.operationId.value} does not match its first allocation`,
              'repair or discard the UI runtime journal before restarting',
            );
          }
          break;
        }
        const operation = existing ?? {
          operationId: record.allocation.operationId,
          taskId: record.allocation.taskId,
          executionEpoch: record.allocation.executionEpoch,
          input: record.input,
          orchestrated: record.allocation.orchestrated,
          startedRecorded: false,
          events: [],
          seq: 0,
          allocation: record.allocation,
        };
        operation.allocation = record.allocation;
        if (operation.startedRecorded === undefined) operation.startedRecorded = false;
        state.operations.set(operation.operationId.value, operation);
        state.scopes.set(operation.operationId.value, record.allocation.scope);
        const task = state.tasks.get(record.allocation.taskId.value);
        if (task) {
          if (task.unstartedPreparedRestore === undefined) {
            task.unstartedPreparedRestore = {
              allocation: task.allocation,
              operationId: task.operationId,
              executionEpoch: task.executionEpoch,
              lastExecutionSeq: task.lastExecutionSeq,
              cycleId: task.cycleId,
              input: task.input,
              originalInput: task.originalInput,
              orchestrated: task.orchestrated,
              release: task.release,
              state: task.state,
              currentState: task.currentState,
              nextStep: task.nextStep,
              allowedActions: [...task.allowedActions],
            };
          }
          task.allocation = record.allocation;
          task.operationId = operation.operationId;
          task.executionEpoch = operation.executionEpoch;
          task.lastExecutionSeq = nextSeq();
          task.input = operation.input;
          task.orchestrated = operation.orchestrated;
          task.release = { state: 'prepared' };
        }
        break;
      }
      case 'operation.started': {
        state.operationCounter = Math.max(state.operationCounter, record.operationCounter);
        state.cycleCounter = Math.max(state.cycleCounter, record.cycleCounter);
        // A late start for a task the Journal already deleted must not revive the
        // execution, exactly like the `operation.event` guard below.
        if (!state.tasks.has(record.taskId.value) && state.deletedTaskIds.has(record.taskId.value)) break;
        const existing = state.operations.get(record.operationId.value);
        if (
          existing
          && (existing.taskId.value !== record.taskId.value || existing.executionEpoch !== record.executionEpoch)
        ) {
          throw new RuntimeTaskControlError(
            'journal.corrupt',
            RUNTIME_OWNER,
            `journal operation ${record.operationId.value} identity does not match its first start`,
            'repair or discard the UI runtime journal before restarting',
          );
        }
        const operation = existing ?? {
          operationId: record.operationId,
          taskId: record.taskId,
          executionEpoch: record.executionEpoch,
          input: record.input,
          orchestrated: record.orchestrated === true,
          startedRecorded: true,
          events: [],
          seq: 0,
        };
        operation.startedRecorded = true;
        state.operations.set(record.operationId.value, operation);
        state.scopes.set(record.operationId.value, record.scope);
        const startedTask = state.tasks.get(record.taskId.value);
        if (startedTask) {
          startedTask.cycleId = record.scope.cycleId;
          if (!existing?.allocation) startedTask.lastExecutionSeq = nextSeq();
          startedTask.blockerResolution = undefined;
          startedTask.closedRecord = undefined;
          attachReplayedOperationIdentity(startedTask, operation);
          delete startedTask.unstartedPreparedRestore;
        }
        break;
      }
      case 'operation.event': {
        const operation = state.operations.get(record.operationId.value);
        if (!operation) {
          throw new RuntimeTaskControlError(
            'journal.corrupt',
            RUNTIME_OWNER,
            `journal event ${record.event.eventId} references unknown operation ${record.operationId.value}`,
            'repair or discard the UI runtime journal before restarting',
          );
        }
        operation.startedRecorded = true;
        const eventTask = state.tasks.get(operation.taskId.value);
        if (eventTask?.operationId?.value === operation.operationId.value) {
          delete eventTask.unstartedPreparedRestore;
        }
        if (
          record.event.operationId !== record.operationId.value
          || record.event.taskId.value !== operation.taskId.value
          || record.event.executionEpoch !== operation.executionEpoch
        ) {
          throw new RuntimeTaskControlError(
            'journal.corrupt',
            RUNTIME_OWNER,
            `journal event ${record.event.eventId} identity does not match operation ${record.operationId.value}`,
            'repair or discard the UI runtime journal before restarting',
          );
        }
        const task = state.tasks.get(operation.taskId.value);
        if (!task) {
          if (state.deletedTaskIds.has(operation.taskId.value)) break;
          throw new RuntimeTaskControlError(
            'journal.corrupt',
            RUNTIME_OWNER,
            `journal event ${record.event.eventId} references unknown task ${operation.taskId.value}`,
            'repair or discard the UI runtime journal before restarting',
          );
        }
        operation.events.push(record.event);
        operation.seq = Math.max(operation.seq, record.event.seq);
        task.events.push(record.event);
        task.updatedAt = record.event.occurredAt;
        if (record.event.kind === 'execution.started') {
          attachReplayedOperationIdentity(task, operation);
          task.currentNode = RUNTIME_NODE_MARKERS.providerExecute;
        }
        if (record.taskOutput !== undefined) task.output = record.taskOutput;
        if (record.error) task.error = record.error;
        if (record.zeroEffectAdmissionDenial === true) {
          operation.zeroEffectAdmissionDenial = true;
        }
        if (record.event.kind === 'provider.tool') task.currentNode = RUNTIME_NODE_MARKERS.providerTool;
        if (record.event.kind === 'provider.model') task.currentNode = RUNTIME_NODE_MARKERS.providerModel;
        if (record.event.kind === 'execution.terminal'
          && record.event.state === 'stopped'
          && record.event.terminalPhase === 'final') {
          task.transientRetryStopRecovery = undefined;
          task.postCommitRecoveryPending = false;
        }
        break;
      }
      case 'operation.stop-settlement': {
        const operation = state.operations.get(record.operationId.value);
        if (!operation || !state.tasks.has(record.taskId.value)) break;
        if (operation.taskId.value !== record.taskId.value
          || operation.executionEpoch !== record.executionEpoch
          || !sameScope(operation.allocation?.scope ?? record.scope, record.scope)) {
          throw new RuntimeTaskControlError(
            'journal.corrupt',
            RUNTIME_OWNER,
            `journal stop settlement ${record.operationId.value} identity does not match its operation`,
            'repair or discard the UI runtime journal before restarting',
          );
        }
        const task = state.tasks.get(record.taskId.value)!;
        applyPersistedTransientRetryStopFact(task, record);
        task.updatedAt = record.occurredAt;
        break;
      }
      case 'explicit-brain.state': {
        break;
      }
    }
  }
  for (const task of state.tasks.values()) {
    const currentOp = task.operationId ? state.operations.get(task.operationId.value) : undefined;
    if (
      task.unstartedPreparedRestore !== undefined
      && task.unstartedPreparedRestore.operationId !== undefined
      && currentOp
      && currentOp.startedRecorded === false
      && currentOp.events.length === 0
    ) {
      const restore = task.unstartedPreparedRestore;
      task.allocation = restore.allocation;
      task.operationId = restore.operationId;
      task.executionEpoch = restore.executionEpoch;
      task.lastExecutionSeq = restore.lastExecutionSeq;
      task.cycleId = restore.cycleId;
      task.input = restore.input;
      task.originalInput = restore.originalInput;
      task.orchestrated = restore.orchestrated;
      task.release = restore.release;
      task.state = restore.state;
      task.currentState = restore.currentState;
      task.nextStep = restore.nextStep;
      task.allowedActions = [...restore.allowedActions];
      delete task.unstartedPreparedRestore;
    }
  }
}

/** Durable task projection built only from persisted task Journal records. */
function taskSnapshotFromRecord(record: TaskRecord, scopes: ReadonlyMap<string, ScopeRef>): RuntimeTaskSnapshot {
  return {
    taskId: record.taskId,
    title: record.title,
    directive: record.directive,
    directiveRevision: record.directiveRevision,
    ...(record.allocation?.directiveRevision === undefined
      ? {}
      : { executedDirectiveRevision: record.allocation.directiveRevision }),
    ...(record.directiveSeq === undefined ? {} : { directiveSeq: record.directiveSeq }),
    ...(record.lastExecutionSeq === undefined ? {} : { lastExecutionSeq: record.lastExecutionSeq }),
    boardOwner: record.boardOwner,
    taskKind: record.taskKind,
    state: record.state,
    currentState: record.currentState,
    nextStep: record.nextStep,
    createdAt: record.createdAt,
    updatedAt: record.updatedAt,
    input: record.input,
    output: record.output,
    currentNode: record.currentNode,
    operationId: record.operationId?.value,
    executionEpoch: record.executionEpoch,
    cycleId: record.cycleId?.value
      ?? (record.operationId === undefined ? undefined : scopes.get(record.operationId.value)?.cycleId?.value),
    ...(record.consumedInputRequests === undefined ? {} : { consumedInputRequests: record.consumedInputRequests }),
    publicOutput: record.publicOutput,
    orchestrated: record.orchestrated,
    allowedActions: record.allowedActions,
    recentEvents: record.events.slice(-20),
    events: record.events,
    requestIdentity: record.requestIdentity,
    checkpoint: record.checkpoint
      ? {
          checkpointId: record.checkpoint.id.value,
          seq: record.checkpoint.seq,
          outcome: record.checkpoint.outcome,
          summary: record.checkpoint.summary,
          ...(record.checkpoint.checkpointKind === undefined ? {} : { checkpointKind: record.checkpoint.checkpointKind }),
          ...(record.checkpoint.recoveryOutcome === undefined ? {} : { recoveryOutcome: record.checkpoint.recoveryOutcome }),
          ...(record.checkpoint.recoveryFact === undefined ? {} : { recoveryFact: record.checkpoint.recoveryFact }),
          ...(record.checkpointReceipt === undefined
            ? { committedAtUnavailableReason: 'no durable native checkpoint receipt for this checkpoint identity' }
            : { committedAt: record.checkpointReceipt.committedAt }),
          evidenceRefs: record.checkpoint.evidenceRefs,
        }
      : undefined,
    error: record.error,
  };
}

/**
 * The durable zero-effect admission denial control fact. The refused operation
 * released its prepared slot before any business effect, so the task keeps the
 * blocked denial diagnostics and its operation/epoch history, carries no
 * checkpoint, and is startable again. Unknown or post-admission failures never
 * reach this helper, so their recovery duty survives.
 */
function applyZeroEffectAdmissionDenial(record: TaskRecord): void {
  record.state = 'blocked';
  record.running = false;
  record.stopping = false;
  record.currentState = '执行准入受阻';
  record.nextStep = record.error?.nextAction ?? '确认准入拒绝后再发起新的执行';
  record.release = undefined;
  record.allowedActions = ['start'];
  record.checkpoint = undefined;
  record.checkpointSeq = 0;
  record.checkpointReceipt = undefined;
}

export interface DurableTaskInventoryFailure {
  readonly code: string;
  readonly ownerId: string;
  readonly message: string;
  readonly nextAction: string;
}

export interface DurableTaskInventoryEntry {
  readonly snapshot: RuntimeTaskSnapshot;
  /** The Organ named by this task's actual durable operation scope. */
  readonly organId?: OrganId;
  /**
   * `checkpoint` means a real committed checkpoint confirmed the state.
   * `recovery-required` means the durable record alone cannot confirm a live
   * or terminal state; a persisted running event is never treated as live.
   * `admission-denied` means the current operation carries the durable
   * zero-effect admission denial control fact, so no checkpoint exists and the
   * task is startable again. `unstarted` means no operation was ever allocated.
   */
  readonly durableState: 'checkpoint' | 'admission-denied' | 'unstarted' | 'recovery-required';
}

export interface DurableTaskInventory {
  readonly entries: readonly DurableTaskInventoryEntry[];
  readonly failures: readonly DurableTaskInventoryFailure[];
}

/** Minimal read-only checkpoint surface a durable task read needs. */
export interface DurableTaskCheckpointReadPort {
  readLatest(scope: ScopeRef): Promise<LatestCheckpointRecord | null>;
  /**
   * Exact committed checkpoint by identity; supplies the Journal ordering
   * receipt the shared current-state selection uses. Absent means the caller
   * does not bind a current-state read and keeps checkpoint-only behavior.
   */
  readCommitted?(scope: ScopeRef, checkpointId: Checkpoint['id']): Promise<CommittedCheckpointRecord | null>;
  /** Reads the committed public publication for the same task/cycle binding. */
  readPublicOutputs?(binding: PublicOutputBinding): Promise<PublicOutputPublication>;
}

/** Minimal read-only current-state surface the same shared selection can consume. */
export interface DurableTaskCurrentStateReadPort {
  read(taskScope: ScopeRef): Promise<RuntimeTaskCurrentStateRead>;
}

function reconcileSelectedCurrentError(record: TaskRecord, selection: RuntimeTaskCurrentStateSelection | null): void {
  if (selection?.basis !== 'terminal') return;
  const { processing, retainedDuties } = selection.currentState;
  // Only accepted alignment with known completed stages and no retained error
  // responsibility revokes a replayed error. The stable recovery owner and a
  // continue action alone do not imply either failure or recovery completion.
  if ((selection.lifecycle === 'succeeded' || selection.lifecycle === 'waiting')
    && processing.entryPhase === 'aligned'
    && processing.nextAction.kind === 'continue'
    && processing.firstErrorRef === undefined
    && processing.hardBlockers.length === 0
    && processing.laterErrorRefs.length === 0
    && retainedDuties.length === 0
    && processing.stages.length > 0
    && processing.stages.every((stage) => stage.state === 'succeeded')) {
    record.error = undefined;
  }
}

/**
 * Rebuilds task inventory from task Journal records and reconciles each task's
 * durable state with its authoritative checkpoint. It reuses the coordinator's
 * replay rule and checkpoint scope match but never constructs a coordinator,
 * starts/arms recovery, appends, subscribes or issues a control command. A task
 * whose checkpoint cannot confirm a terminal state stays explicitly
 * `recovery-required` instead of being reported as live running.
 */
export async function projectDurableTaskInventory(input: {
  readonly records: readonly RuntimeTaskJournalRecord[];
  readonly checkpointFor: (taskId: TaskId, cycleId: CycleId) => DurableTaskCheckpointReadPort;
  readonly currentStateFor?: (taskId: TaskId) => DurableTaskCurrentStateReadPort | undefined;
  readonly inspectionStopFor?: (taskId: TaskId, cycleId: CycleId) => RuntimeInspectionStopCompletionReadPort | undefined;
}): Promise<DurableTaskInventory> {
  const state: TaskJournalReplayState = {
    taskCounter: 0,
    operationCounter: 0,
    cycleCounter: 0,
    tasks: new Map(),
    operations: new Map(),
    scopes: new Map(),
    deletedTaskIds: new Set(),
    deletedBoardHistory: new Map(),
    boardHistory: [],
  };
  try {
    replayTaskJournalRecords(state, input.records);
  } catch (error) {
    return {
      entries: [],
      failures: [{
        code: error instanceof RuntimeTaskControlError ? error.code : 'journal.corrupt',
        ownerId: RUNTIME_OWNER,
        message: error instanceof Error ? error.message : String(error),
        nextAction: 'repair or discard the UI runtime journal before reading it',
      }],
    };
  }
  const entries: DurableTaskInventoryEntry[] = [];
  const failures: DurableTaskInventoryFailure[] = [];
  const pushProjectedEntry = (
    record: TaskRecord,
    entry: Omit<DurableTaskInventoryEntry, 'snapshot'>,
  ): void => {
    applyManagerTaskOverrides(record);
    entries.push({
      ...entry,
      snapshot: taskSnapshotFromRecord(record, state.scopes),
    });
  };
  for (const record of state.tasks.values()) {
    if (record.operationId === undefined) {
      pushProjectedEntry(record, { durableState: record.closedRecord || record.blockerResolution ? 'checkpoint' : 'unstarted' });
      continue;
    }
    const operation = state.operations.get(record.operationId.value);
    const scope = state.scopes.get(record.operationId.value);
    if (!operation || !scope?.cycleId) {
      pushProjectedEntry(record, { durableState: record.closedRecord || record.blockerResolution ? 'checkpoint' : 'recovery-required' });
      continue;
    }
    if (operation.zeroEffectAdmissionDenial === true && record.executionEpoch === operation.executionEpoch) {
      applyZeroEffectAdmissionDenial(record);
      pushProjectedEntry(record, {
        organId: scope.organId,
        durableState: 'admission-denied',
      });
      continue;
    }
    try {
      const checkpointRead = input.checkpointFor(record.taskId, scope.cycleId);
      const latest = await checkpointRead.readLatest(scope);
      if (latest && sameCheckpointBusinessScope(scope, latest.checkpoint.scope)) {
        record.checkpoint = latest.checkpoint;
        record.checkpointSeq = latest.checkpoint.seq;
        // The committed checkpoint is the authoritative physical position for
        // this operation. Adopt its epoch so a cold read cannot fall back to the
        // original allocation epoch.
        if (latest.checkpoint.scope.operationId && sameId(latest.checkpoint.scope.operationId, record.operationId)) {
          record.executionEpoch = latest.checkpoint.executionEpoch;
        }
        const committed = checkpointRead.readCommitted
          ? await checkpointRead.readCommitted(latest.checkpoint.scope, latest.checkpoint.id)
          : null;
        let inspectionRecoveryRequired = false;
        const inspectionStop = latest.checkpoint.outcome === 'stopped'
          ? input.inspectionStopFor?.(record.taskId, scope.cycleId)
          : undefined;
        if (inspectionStop) {
          let completion: RuntimeInspectionStopCompletion;
          try {
            completion = committed
              ? await inspectionStop.readStopCompletion({ checkpoint: committed })
              : { state: 'unknown', reason: 'stopped checkpoint exact committed record is absent' };
          } catch (error) {
            completion = {
              state: 'unknown',
              reason: error instanceof Error ? error.message : String(error),
            };
          }
          inspectionRecoveryRequired = completion.state === 'recovery-required' || completion.state === 'unknown';
          if (inspectionRecoveryRequired) {
            record.error = appendInspectionError(record.error, {
              code: 'inspection.stop-settlement.pending',
              ownerId: RUNTIME_OWNER,
              message: completion.state === 'unknown'
                ? completion.reason
                : 'stopped inspection settlement has not reached its durable completion',
              retryable: true,
              nextAction: 'resume inspection stop settlement from the committed stopped checkpoint',
            });
          } else {
            record.error = clearInspectionError(record.error);
          }
        }
        const currentStatePort = input.currentStateFor?.(record.taskId);
        const currentStateRead = committed && currentStatePort
          ? await currentStatePort.read(scope)
          : { state: 'unknown' as const, reason: 'no current-state read is bound to this task' };
        const selection = committed && currentStatePort
          ? selectRuntimeTaskCurrentState({
              checkpointOutcome: latest.checkpoint.outcome,
              scope,
              checkpointCommitRef: committed.commitRef,
              currentState: currentStateRead,
            })
          : null;
        if (!inspectionRecoveryRequired) reconcileSelectedCurrentError(record, selection);
        record.state = inspectionRecoveryRequired ? 'blocked' : selection?.basis === 'terminal'
          ? selection.lifecycle
          : latest.checkpoint.outcome;
        record.running = false;
        record.stopping = false;
        if (inspectionRecoveryRequired) {
          record.currentState = '检查补交待恢复';
          record.nextStep = 'resume inspection stop settlement from the committed stopped checkpoint';
          record.allowedActions = [];
        } else if (selection?.basis === 'terminal') {
          applySettledTaskProjection(record, record.state === 'waiting' || record.state === 'blocked'
            ? pendingTaskNextStepText(latest.checkpoint.next)
            : taskNextStepText(latest.checkpoint.next));
        } else {
          record.currentState = lifecycleStateLabel(record.state);
          record.nextStep = taskNextStepText(latest.checkpoint.next);
          record.allowedActions = record.state === 'succeeded'
            || record.state === 'stopped'
            || record.state === 'failed'
            || record.state === 'cancelled'
            ? ['start']
            : record.state === 'blocked'
              ? settledBlockedAllowedActions(record)
              : [];
        }
        record.currentNode = record.state === 'stopped'
          ? RUNTIME_NODE_MARKERS.checkpointCommit
          : record.currentNode;
        if (selection?.basis === 'terminal' && currentStateRead.state === 'known') {
          record.currentStateCommitRef = currentStateRead.stateCommitRef;
          if (currentStateRead.value.currentPlan) record.currentPlan = currentStateRead.value.currentPlan;
        }
        record.updatedAt = record.events.at(-1)?.occurredAt ?? record.updatedAt;
        if (checkpointRead.readPublicOutputs !== undefined) {
          try {
            record.publicOutput = await checkpointRead.readPublicOutputs({
              scope,
              executionEpoch: latest.checkpoint.scope.operationId
                && sameId(latest.checkpoint.scope.operationId, record.operationId)
                ? latest.checkpoint.executionEpoch
                : operation.executionEpoch,
            });
          } catch {
            record.publicOutput = { state: 'unknown', commits: record.publicOutput?.commits ?? [] };
          }
        }
        pushProjectedEntry(record, {
          organId: scope.organId,
          durableState: inspectionRecoveryRequired ? 'recovery-required' : 'checkpoint',
        });
      } else {
        if (checkpointRead.readPublicOutputs !== undefined) {
          try {
            record.publicOutput = await checkpointRead.readPublicOutputs({
              scope,
              executionEpoch: record.executionEpoch ?? operation.executionEpoch,
            });
          } catch {
            record.publicOutput = { state: 'unknown', commits: record.publicOutput?.commits ?? [] };
          }
        }
        record.state = 'unknown';
        record.running = false;
        record.stopping = false;
        record.currentState = '需要恢复确认';
        record.nextStep = '从权威 checkpoint 恢复状态';
        record.allowedActions = [];
        pushProjectedEntry(record, {
          organId: scope.organId,
          durableState: record.closedRecord || record.blockerResolution ? 'checkpoint' : 'recovery-required',
        });
      }
    } catch (error) {
      failures.push({
        code: 'checkpoint.unreadable',
        ownerId: RUNTIME_OWNER,
        message: error instanceof Error ? error.message : String(error),
        nextAction: 'inspect the task checkpoint journal before reading the task',
      });
      record.state = 'unknown';
      record.running = false;
      record.stopping = false;
      record.currentState = '需要恢复确认';
      record.nextStep = '从权威 checkpoint 恢复状态';
      record.allowedActions = [];
      pushProjectedEntry(record, {
        organId: scope.organId,
        durableState: record.closedRecord || record.blockerResolution ? 'checkpoint' : 'recovery-required',
      });
    }
  }
  return { entries, failures };
}

function providerEventSummary(event: ProviderEvent): string {
  if (event.kind === 'terminal') return `execution ${event.terminalState ?? 'unknown'}`;
  if (event.kind === 'error') return event.error?.message ?? 'provider error';
  if (event.kind === 'output') return typeof event.summary === 'string' && event.summary.trim().length > 0 ? event.summary : '未投影';
  if (event.summary) return event.summary;
  if (event.outputRefs && event.outputRefs.length > 0) return `${event.kind}: ${event.outputRefs.join(', ')}`;
  return event.kind;
}

/** Tools whose successful call writes workspace deliverables. */
const FILE_PRODUCING_TOOL_IDS = new Set<string>(['file.write', 'file.edit']);

/**
 * The workspace-relative path a file-producing tool call targets. Unexecuted
 * `present` calls are excluded so rejected calls never trigger workspace reads;
 * accepted `present` snapshots come only from verified delivery materials.
 */
function producedFilePaths(call: ProviderToolCall | undefined): readonly string[] {
  if (call === undefined || !FILE_PRODUCING_TOOL_IDS.has(call.toolId)) return [];
  const filePath = call.arguments.file_path;
  return typeof filePath === 'string' && filePath.trim() !== '' ? [filePath] : [];
}

/**
 * The workspace-relative paths an observed execution wrote, in call order and
 * without repeats. Only this narrow set counts as produced material: a read or
 * a search call must never be mistaken for the deliverable.
 */
export function producedArtifactPaths(
  events: Iterable<{ readonly providerEvent?: ProviderEvent }>,
): readonly string[] {
  const paths: string[] = [];
  for (const event of events) {
    for (const path of producedFilePaths(event.providerEvent?.toolCall)) {
      if (!paths.includes(path)) paths.push(path);
    }
  }
  return paths;
}

/**
 * Compose the artifact body handed to the reviewer: what the executor reported
 * plus the produced files themselves, so acceptance criteria about file content
 * can actually be checked.
 */
export function producedArtifactBody(output: string, files: readonly ProducedArtifactFile[]): string {
  if (files.length === 0) return output;
  const sections = files.map((file) => `--- file: ${file.path} ---\n${file.content}`);
  return `${output}\n\n--- produced files ---\n${sections.join('\n')}\n`;
}

export interface PresentedMaterialEntry {
  readonly path: string;
  readonly assetRef: string;
  readonly digest: string;
}

interface PresentedMaterialArtifacts {
  readonly paths: readonly string[];
  readonly artifacts: readonly { readonly path: string; readonly assetRef: string; readonly digest: string }[];
  readonly entriesByMaterialIndex: ReadonlyMap<number, readonly PresentedMaterialEntry[]>;
}

export function extractPresentedArtifactsFromMaterials(
  materials: StandardTurnDeliveryBinding['readback']['materials'],
): PresentedMaterialArtifacts {
  const paths: string[] = [];
  const artifacts: { readonly path: string; readonly assetRef: string; readonly digest: string }[] = [];
  const seenSnapshots = new Set<string>();
  const entriesByMaterialIndex = new Map<number, readonly PresentedMaterialEntry[]>();
  const decoder = new TextDecoder('utf-8', { fatal: false });
  for (const [index, material] of materials.entries()) {
    if (material.kind !== 'inspect-tool-report' || material.inspectCompletion.toolId !== 'present') continue;
    let parsed: { readonly artifacts?: unknown };
    try {
      parsed = JSON.parse(decoder.decode(material.bytes)) as { readonly artifacts?: unknown };
    } catch {
      continue;
    }
    const materialEntries: PresentedMaterialEntry[] = [];
    if (Array.isArray(parsed.artifacts)) {
      for (const entry of parsed.artifacts) {
        if (!entry || typeof entry !== 'object') continue;
        const record = entry as { readonly path?: unknown; readonly assetRef?: unknown; readonly digest?: unknown };
        if (typeof record.path !== 'string' || record.path.trim() === '') continue;
        if (typeof record.assetRef === 'string' && record.assetRef.trim() !== ''
          && typeof record.digest === 'string' && record.digest.trim() !== '') {
          const artifactKey = `${record.path}\0${record.assetRef}\0${record.digest}`;
          if (!seenSnapshots.has(artifactKey)) {
            seenSnapshots.add(artifactKey);
            artifacts.push({ path: record.path, assetRef: record.assetRef, digest: record.digest });
          }
          if (!materialEntries.some((existing) => existing.assetRef === record.assetRef && existing.digest === record.digest)) {
            materialEntries.push({ path: record.path, assetRef: record.assetRef, digest: record.digest });
          }
          if (!paths.includes(record.path)) paths.push(record.path);
        }
      }
    }
    if (materialEntries.length > 0) entriesByMaterialIndex.set(index, materialEntries);
  }
  return { paths, artifacts, entriesByMaterialIndex };
}

function matchProducedArtifactsForMaterial(
  entries: readonly PresentedMaterialEntry[],
  producedArtifacts: readonly ProducedArtifactFile[],
): readonly ProducedArtifactFile[] {
  const matched: ProducedArtifactFile[] = [];
  for (const entry of entries) {
    const found = producedArtifacts.find((file) => file.assetRef === entry.assetRef && file.digest === entry.digest);
    if (found !== undefined) matched.push(found);
  }
  return matched;
}

export function composeBoundDeliveryBodies(input: {
  readonly materials: StandardTurnDeliveryBinding['readback']['materials'];
  readonly bodies: readonly string[];
  readonly producedArtifacts: readonly ProducedArtifactFile[];
  readonly targetCount: number;
  readonly presentEntriesByMaterial?: ReadonlyMap<number, readonly PresentedMaterialEntry[]>;
}): readonly string[] {
  const { materials, bodies, producedArtifacts, targetCount, presentEntriesByMaterial } = input;
  if (bodies.length === 0) return [];
  if (!presentEntriesByMaterial || presentEntriesByMaterial.size === 0) {
    return [...bodies];
  }
  const enriched = bodies.map((body, index) => {
    const entries = presentEntriesByMaterial.get(index);
    if (!entries || entries.length === 0) return body;
    const files = matchProducedArtifactsForMaterial(entries, producedArtifacts);
    return producedArtifactBody(body, files);
  });
  if (targetCount === 1 && enriched.length > 1) {
    const summaryFirst = [
      ...materials
        .map((material, index) => ({ kind: material.kind, body: enriched[index] ?? '' }))
        .filter((entry) => entry.kind === 'delivery-text' && entry.body.trim() !== '')
        .map((entry) => entry.body),
      ...materials
        .map((material, index) => ({ kind: material.kind, body: enriched[index] ?? '' }))
        .filter((entry) => entry.kind !== 'delivery-text' && entry.body.trim() !== '')
        .map((entry) => entry.body),
    ];
    if (summaryFirst.length > 0) {
      enriched[0] = summaryFirst.join('\n\n');
    }
  }
  return enriched;
}
function runtimeProviderEventKind(event: ProviderEvent): RuntimeTaskEventKind {
  if (event.kind === 'tool' && event.toolPhase === 'result') return 'provider.tool-result';
  return mapProviderEventKind(event.kind);
}

/**
 * Merges the bound delivery evidence with the existing closure evidence.
 * Evidence identity is the whole canonical ref, so the same source appears once
 * and every distinct source is retained.
 */
function mergeDeliveryEvidence(bound: readonly EvidenceRef[], closure: readonly EvidenceRef[]): EvidenceRef[] {
  const merged: EvidenceRef[] = [];
  const seen = new Set<string>();
  for (const ref of [...bound, ...closure]) {
    const key = canonicalJsonStringify(ref);
    if (seen.has(key)) continue;
    seen.add(key);
    merged.push(ref);
  }
  return merged;
}

function appendOutput(current: string, next: string): string {
  return `${current}${next}`;
}

function errorFromUnknown(error: unknown): RuntimeTaskError {
  if (error && typeof error === 'object' && 'providerError' in error) {
    const providerError = (error as { readonly providerError?: ProviderError }).providerError;
    if (providerError) return providerErrorProjection(providerError);
  }
  if (error instanceof RuntimeTaskControlError) {
    return { code: error.code, ownerId: error.ownerId, message: error.message, retryable: false, nextAction: error.nextAction };
  }
  return {
    code: 'runtime.execution.failure',
    ownerId: RUNTIME_OWNER,
    message: error instanceof Error ? error.message : String(error),
    retryable: false,
    nextAction: 'inspect the runtime error and retry from a new operation',
  };
}

function retryableNativeStartFailure(error: unknown): {
  readonly failure: RuntimeTaskError;
  readonly retryable: boolean;
} {
  const failure = errorFromUnknown(error);
  if (error === null || typeof error !== 'object' || !('providerError' in error)) {
    return { failure, retryable: false };
  }
  const providerError = (error as { readonly providerError?: ProviderError }).providerError;
  const transient429 = providerError?.code === 'http.429' && !isRccAccountsExhaustedError(providerError.message);
  return {
    failure,
    retryable: providerError?.phase === 'start' && (/^http\.5\d\d$/.test(providerError.code) || transient429),
  };
}

function waitForTransientRetryTimer(input: RuntimeTransientRetryWaitInput): Promise<void> {
  if (input.signal.aborted) return Promise.resolve();
  return new Promise((resolve) => {
    const onAbort = () => {
      clearTimeout(timer);
      done();
    };
    const timer = setTimeout(done, input.delayMs);
    function done(): void {
      input.signal.removeEventListener('abort', onAbort);
      resolve();
    }
    input.signal.addEventListener('abort', onAbort, { once: true });
  });
}

function recoveryProjection(recovery: StopSettlementRecovery): RuntimeTaskError {
  return {
    code: recovery.code,
    ownerId: recovery.ownerId,
    message: recovery.message,
    retryable: recovery.retryable,
    nextAction: recovery.nextAction,
  };
}

function appendInspectionError(primary: RuntimeTaskError | undefined, inspection: RuntimeTaskError): RuntimeTaskError {
  if (primary === undefined) return inspection;
  if (primary.code === inspection.code) return primary;
  return {
    ...primary,
    cleanupError: appendInspectionError(primary.cleanupError, inspection),
  };
}

function clearInspectionError(error: RuntimeTaskError | undefined): RuntimeTaskError | undefined {
  if (!error) return undefined;
  const cleanupError = clearInspectionError(error.cleanupError);
  if (error.code === 'inspection.stop-settlement.pending' || error.code === 'inspection.stop-settlement.failed') {
    return cleanupError;
  }
  return { ...error, cleanupError };
}

class RuntimeContextCommitError extends RuntimeTaskControlError {
  readonly cause: unknown;
  constructor(
    readonly committed: RuntimeContextCommitResult,
    cause: unknown,
  ) {
    const projection = errorFromUnknown(cause);
    super(
      'execution.context-commit-hook.blocked',
      projection.ownerId,
      projection.message,
      projection.nextAction,
    );
    this.cause = cause;
  }
}

interface RuntimeExecutionCompositionOptions {
  readonly driver: RuntimeExecutionDriver;
  readonly runtimeId: string;
  readonly taskId: TaskId;
  readonly assignmentId: string;
  readonly operationId: OperationId;
  readonly executionEpoch: number;
  readonly scope: ScopeRef;
  readonly checkpointBoundary: ContextCheckpointBoundary;
  readonly now: () => Date;
  readonly hookRegistry?: AgentHookRegistry;
}

const EXECUTION_CAPABILITIES: RuntimeExecutionCapabilities = {
  providerNeutralHarness: { state: 'available', ownerId: RUNTIME_OWNER },
  requestResponseHooks: { state: 'available', ownerId: 'humanagent.runtime.hooks' },
  agentIoRequestLifecycle: {
    state: 'unavailable',
    ownerId: 'humanagent.runtime.agent-io',
    reason: 'UI execution drivers expose normalized provider events, not AgentIo raw response chunks, durable restart budgets, or settlement publication sinks; the coordinator enforces the declared AgentIoPolicy activity/progress timers over those events instead',
  },
  contextCommitReentry: { state: 'available', ownerId: 'humanagent.runtime.checkpoints' },
  checkpointSettlementCancellation: { state: 'available', ownerId: 'humanagent.runtime.control' },
  eventBus: {
    state: 'unavailable',
    ownerId: 'humanagent.runtime.events',
    reason: 'UiRuntimeService does not provide the EventBusPorts journal, registry, or external-operation owner',
  },
};

/**
 * The native protocol is a distinct capability of the owned store, not an
 * optional fallback. A store exposes it only when it can both commit and read
 * the typed native identity.
 */
function nativeCheckpointPort(store: TaskCheckpointStore): NativeCheckpointJournalPort | null {
  const candidate = store as Partial<NativeCheckpointJournalPort>;
  return typeof candidate.commitNativeCheckpoint === 'function'
    && typeof candidate.readNativeCheckpoint === 'function'
    ? (candidate as NativeCheckpointJournalPort)
    : null;
}

/**
 * Exact durable receipt for one committed checkpoint record. A legacy v1
 * record has no native envelope, so it has no trustworthy commit time. A
 * native record without a matching relationship fails explicitly; it never
 * falls back to the legacy identity.
 */
async function readDurableCheckpointReceipt(
  store: Pick<CheckpointJournalPort, 'readCommitted'> & Partial<Pick<NativeCheckpointJournalPort, 'readNativeCheckpoint'>>,
  exact: CommittedCheckpointRecord,
): Promise<DurableCheckpointReceipt | null> {
  if (exact.commitRef.commitId === checkpointCommitId(exact.checkpoint)) return null;
  if (store.readNativeCheckpoint === undefined) {
    throw new Error('native checkpoint record cannot be verified without a native checkpoint reader');
  }
  const relationship = await store.readNativeCheckpoint({ checkpoint: exact.checkpoint });
  if (relationship === null) {
    throw new Error('native checkpoint record is missing its durable receipt relationship');
  }
  if (relationship.receipt.commitIdentity !== exact.commitRef.commitId
    || relationship.journalSeq !== exact.commitRef.journalSeq
    || relationship.recordDigest !== exact.commitRef.recordDigest) {
    throw new Error('native checkpoint relationship does not match the committed record');
  }
  return relationship.receipt;
}

class ContextCheckpointBoundary {
  constructor(
    private readonly checkpointStore: TaskCheckpointStore,
    private readonly now: () => Date,
  ) {}

  async readCommitted(checkpoint: Checkpoint, previous: Checkpoint | null): Promise<CommittedCheckpointRecord | null> {
    const verification = await this.checkpointStore.verify(checkpoint.scope);
    if (!verification.valid) throw new Error(`checkpoint chain is invalid: ${verification.reason}`);
    const exact = await this.checkpointStore.readCommitted(checkpoint.scope, checkpoint.id);
    if (exact === null) return null;
    if (canonicalJsonStringify(exact.checkpoint) !== canonicalJsonStringify(checkpoint)
      || canonicalJsonStringify(exact.previous) !== canonicalJsonStringify(previous)) {
      throw new Error('prepared-stop exact checkpoint or predecessor does not match');
    }
    await readDurableCheckpointReceipt(this.checkpointStore, exact);
    return exact;
  }

  async publish(
    committed: RuntimeContextCommitResult,
    previous: Checkpoint | null,
    publication?: RuntimeCheckpointBoundaryPort,
  ): Promise<CommittedCheckpointRecord> {
    const exact = await this.readCommitted(committed.checkpoint, previous);
    if (exact === null) throw new Error('prepared-stop committed checkpoint is absent');
    if (committed.recordDigest !== undefined && committed.recordDigest !== exact.commitRef.recordDigest) {
      throw new Error('prepared-stop checkpoint digest does not match');
    }
    if (publication) {
      try {
        await publication.publish({ checkpoint: exact.checkpoint, previous: exact.previous, recordDigest: exact.commitRef.recordDigest });
      } catch (error) {
        throw new RuntimeContextCommitError(committed, error);
      }
    }
    return exact;
  }

  async commit(checkpoint: Checkpoint, previous: Checkpoint | null): Promise<RuntimeContextCommitResult> {
    let recordDigest: string | undefined;
    let receipt: DurableCheckpointReceipt | undefined;
    const committer = new ContextCommitter<Checkpoint>({
      commit: async (prepared) => {
        const native = nativeCheckpointPort(this.checkpointStore);
        if (native !== null) {
          const relationship = await completeNativeCheckpoint(native, {
            ownerId: RUNTIME_OWNER,
            context: {
              scope: prepared.value.scope,
              cycleId: prepared.value.cycleId,
              executionEpoch: prepared.value.executionEpoch,
              directiveRevision: prepared.value.directiveRevision,
            },
            previous,
            checkpoint: prepared.value,
            timeAuthority: {
              source: 'harness',
              owner: 'runtime-checkpoint-control-owner',
              authorityRef: checkpointCommitId(prepared.value),
              sampleCommittedAt: () => this.now().toISOString(),
            },
          });
          if (
            relationship.checkpoint.id.value !== prepared.value.id.value
            || relationship.checkpointSeq !== prepared.value.seq
          ) {
            throw new RuntimeTaskControlError(
              'checkpoint.commit.receipt.mismatch',
              'humanagent.runtime.checkpoints',
              'checkpoint commit receipt does not match the prepared context',
              'inspect the checkpoint journal and retry the operation',
            );
          }
          recordDigest = relationship.recordDigest;
          receipt = relationship.receipt;
          return;
        }
        const completed = await completeCheckpoint(this.checkpointStore, {
          ownerId: RUNTIME_OWNER,
          context: {
            scope: prepared.value.scope,
            cycleId: prepared.value.cycleId,
            executionEpoch: prepared.value.executionEpoch,
            directiveRevision: prepared.value.directiveRevision,
          },
          previous,
          checkpoint: prepared.value,
        });
        if (
          completed.receipt.checkpointId.value !== prepared.value.id.value
          || completed.receipt.seq !== prepared.value.seq
        ) {
          throw new RuntimeTaskControlError(
            'checkpoint.commit.receipt.mismatch',
            'humanagent.runtime.checkpoints',
            'checkpoint commit receipt does not match the prepared context',
            'inspect the checkpoint journal and retry the operation',
          );
        }
        recordDigest = completed.receipt.recordDigest;
      },
    });
    const prepared = committer.prepare({
      id: `context-${checkpoint.id.value}`,
      revision: checkpoint.executionEpoch,
      value: checkpoint,
    });
    const committed = await committer.commit(prepared);
    const published = committer.publish(committed);
    return {
      checkpoint: published.value,
      context: published,
      reentry: computeReentryDecision({ outcome: checkpoint.outcome }),
      ...(recordDigest === undefined ? {} : { recordDigest }),
      ...(receipt === undefined ? {} : { receipt }),
    };
  }
}

class HarnessExecutionComposition implements RuntimeExecutionComposition {
  readonly runtime: AgentRuntime;
  readonly capabilities = EXECUTION_CAPABILITIES;
  private readonly hooks: AgentHookRegistry;

  constructor(private readonly options: RuntimeExecutionCompositionOptions) {
    this.runtime = new AgentRuntime(options.driver, {
      runtimeId: options.runtimeId,
      taskId: options.taskId,
      assignmentId: options.assignmentId,
      organId: options.scope.organId,
      cycleId: options.scope.cycleId,
      operationId: options.operationId,
      executionEpoch: options.executionEpoch,
      ownerRef: RUNTIME_OWNER,
      recoveryRef: `recovery-${options.operationId.value}`,
      waitConditionRef: `recovery-${options.operationId.value}`,
    });
    bindAgentDriver(this.runtime, options.driver);
    this.hooks = options.hookRegistry ?? createHookRegistry(() => undefined, () => options.now().getTime());
  }

  get driver(): RuntimeExecutionDriver {
    return this.options.driver;
  }

  async start(): Promise<AgentHandle> {
    await this.runHook('request.created', 'enter');
    await this.runHook('request.admitted', 'enter');
    await this.runHook('request.before-dispatch', 'enter');
    const handle = await this.runtime.start();
    if (handle.runtimeId !== this.options.runtimeId || handle.executionEpoch !== this.options.executionEpoch) {
      throw new RuntimeTaskControlError(
        'execution.handle.mismatch',
        RUNTIME_OWNER,
        'agent driver returned a handle for another runtime or epoch',
        'reject the adapter response and restart from the owning runtime',
      );
    }
    await this.runHook('request.created', 'exit');
    await this.runHook('request.admitted', 'exit');
    await this.runHook('request.before-dispatch', 'exit');
    await this.runHook('request.dispatched', 'enter');
    await this.runHook('request.dispatched', 'exit');
    return handle;
  }

  async submit(prompt: string): Promise<AgentOutput> {
    await this.runHook('attempt.started', 'enter');
    const output = await this.runtime.submit({ prompt });
    await this.runHook('attempt.started', 'exit');
    return output;
  }

  async *observe(): AsyncIterable<AgentRuntimeObservation> {
    for await (const observation of this.runtime.observe()) {
      if (!observation.accepted) {
        yield observation;
        continue;
      }
      await this.runHook('response.received', 'enter');
      await this.runHook('control.decoded', 'enter');
      yield observation;
      await this.runHook('response.received', 'exit');
      await this.runHook('control.decoded', 'exit');
      await this.runHook('response.decoded', 'enter');
      await this.runHook('response.decoded', 'exit');
    }
  }

  async settle(): Promise<AgentRuntimeClosure> {
    await this.runHook('request.settled', 'enter');
    const closure = await this.runtime.settle();
    await this.runHook('request.settled', 'exit');
    return closure;
  }

  async commitCheckpoint(checkpoint: Checkpoint, previous: Checkpoint | null): Promise<RuntimeContextCommitResult> {
    await this.runHook('result.mapped', 'enter');
    const committed = await this.options.checkpointBoundary.commit(checkpoint, previous);
    try {
      await this.runHook('context.committed', 'enter');
      await this.runHook('context.committed', 'exit');
      await this.runHook('result.mapped', 'exit');
    } catch (error) {
      throw new RuntimeContextCommitError(committed, error);
    }
    return committed;
  }

  checkpointCommitPort(previous: Checkpoint | null): CheckpointCommitPort {
    return {
      commit: async (checkpoint) => {
        try {
          const committed = await this.commitCheckpoint(checkpoint, previous);
          return {
            checkpointId: checkpoint.id,
            committed: true,
            ...(committed.recordDigest === undefined ? {} : { recordDigest: committed.recordDigest }),
            ...(committed.receipt === undefined ? {} : { receipt: committed.receipt }),
          };
        } catch (error) {
          if (error instanceof RuntimeContextCommitError) {
            const recovery = errorFromUnknown(error);
            return {
              checkpointId: error.committed.checkpoint.id,
              committed: true,
              ...(error.committed.recordDigest === undefined ? {} : { recordDigest: error.committed.recordDigest }),
              ...(error.committed.receipt === undefined ? {} : { receipt: error.committed.receipt }),
              recovery: {
                code: 'execution.context-commit-hook.blocked',
                ownerId: recovery.ownerId,
                message: recovery.message,
                retryable: recovery.retryable,
                nextAction: recovery.nextAction,
              },
            };
          }
          throw error;
        }
      },
    };
  }

  private async runHook(stage: AgentHookStage, phase: 'enter' | 'exit'): Promise<void> {
    const results = await this.hooks.runStage(stage, {
      requestId: this.options.operationId.value,
      attemptId: `attempt-${this.options.executionEpoch}`,
      sourceRef: `operation/${this.options.operationId.value}`,
      correlation: this.options.operationId.value,
    }, phase);
    const blocked = results.find((result) => result.blocked);
    if (!blocked) return;
    const nextAction = blocked.result.status === 'failed' || blocked.result.status === 'waiting'
      ? blocked.result.nextAction ?? `inspect hook ${blocked.hookId}`
      : `inspect hook ${blocked.hookId}`;
    throw new RuntimeTaskControlError(
      'execution.hook.blocked',
      blocked.result.ownerId ?? blocked.hookId,
      `execution hook ${blocked.hookId} blocked ${stage} ${phase}`,
      nextAction,
    );
  }
}

export class RuntimeTaskCoordinator {
  private readonly now: () => Date;
  private readonly journal?: RuntimeTaskJournalPort;
  private readonly tasks = new Map<string, TaskRecord>();
  private readonly operations = new Map<string, OperationRecord>();
  private readonly deletedTaskIds = new Set<string>();
  private readonly deletedBoardHistory = new Map<string, TaskRecord>();
  private readonly boardHistory: RuntimeTaskBoardHistoryEntry[] = [];
  private readonly publishedAttentions: Attention[] = [];
  private readonly resolvedAttentions: Attention[] = [];
  private taskCounter = 0;
  private readonly taskIdPrefix: string;
  private operationCounter = 0;
  private cycleCounter = 0;
  private mutationSeq = 0;
  private readonly activeExecutions = new Set<string>();

  constructor(private readonly options: RuntimeTaskCoordinatorOptions) {
    this.now = options.now ?? (() => new Date());
    this.journal = options.journal;
    this.taskIdPrefix = options.taskIdPrefix ?? 'runtime';
    this.replayJournal();
  }

  executionCapabilities(): RuntimeExecutionCapabilities {
    return EXECUTION_CAPABILITIES;
  }

  createTask(input: { readonly title?: string; readonly directive?: string; readonly taskId?: TaskId;
    readonly boardOwner?: RuntimeTaskBoardOwner; readonly taskKind?: 'work' | 'inspection' }): RuntimeTaskSnapshot {
    const title = input.title?.trim() || `任务 ${this.taskCounter + 1}`;
    const directive = input.directive?.trim() || input.title?.trim() || `任务 ${this.taskCounter + 1}`;
    if (input.taskId) {
      const existing = this.tasks.get(input.taskId.value);
      if (existing) {
        if (existing.title !== title || existing.directive !== directive) {
          throw new RuntimeTaskControlError(
            'task.identity.conflict',
            RUNTIME_OWNER,
            'requested task identity already belongs to different task content',
            'inspect the durable requirement dispatch identity',
          );
        }
        return this.snapshot(existing);
      }
    }
    const taskCounter = this.taskCounter + 1;
    const taskId = input.taskId ?? id('task', `ui-task-${this.taskIdPrefix}-${taskCounter}`);
    const timestamp = this.now().toISOString();
    const record: TaskRecord = {
      taskId,
      title,
      directive,
      directiveRevision: 1,
      directiveSeq: ++this.mutationSeq,
      boardOwner: input.boardOwner ?? this.options.defaultBoardOwner,
      taskKind: input.taskKind ?? 'work',
      state: 'created',
      currentState: '已创建',
      nextStep: '选择模式并发起执行',
      input: '',
      output: '',
      currentNode: RUNTIME_NODE_MARKERS.inputReceived,
      createdAt: timestamp,
      updatedAt: timestamp,
      allowedActions: ['start'],
      events: [],
      checkpointSeq: 0,
      orchestrated: false,
      running: false,
      stopping: false,
    };
    this.journal?.append({
      kind: 'task.created',
      taskId,
      title: record.title,
      directive: record.directive,
      directiveRevision: record.directiveRevision,
      ...(record.allocation?.directiveRevision === undefined
        ? {}
        : { executedDirectiveRevision: record.allocation.directiveRevision }),
      createdAt: record.createdAt,
      taskCounter,
      boardOwner: record.boardOwner,
      taskKind: record.taskKind,
    });
    this.taskCounter = taskCounter;
    this.tasks.set(taskId.value, record);
    return this.snapshot(record);
  }

  taskSnapshots(): readonly RuntimeTaskSnapshot[] {
    return [...this.tasks.values()].map((record) => this.snapshot(record));
  }

  reassignTask(taskId: TaskId, owner: RuntimeTaskBoardOwner): RuntimeTaskSnapshot {
    const record = this.requireTask(taskId);
    if (record.release?.state === 'prepared' || record.stopping || record.state === 'running' || record.state === 'settling') {
      throw new RuntimeTaskControlError('task.busy', RUNTIME_OWNER, 'running tasks cannot be reassigned', 'stop the current execution first');
    }
    const from = record.boardOwner;
    if (!sameBoardOwner(from, owner)) {
      this.journal?.append({ kind: 'task.reassigned', taskId, from, to: owner, occurredAt: this.now().toISOString() });
      if (from !== undefined) this.boardHistory.push({ task: this.snapshot(record), owner: from, previousOwner: from });
      record.boardOwner = owner;
      record.updatedAt = this.now().toISOString();
    }
    return this.snapshot(record);
  }

  taskBoard(owner: RuntimeTaskBoardOwner): RuntimeTaskBoard {
    const matches = [...this.tasks.values(), ...this.deletedBoardHistory.values()].filter((task) => task.boardOwner !== undefined && sameBoardOwner(task.boardOwner, owner));
    const current = matches.filter((task) => task.deletedAt === undefined && task.state !== 'succeeded'
      && task.state !== 'failed' && task.state !== 'cancelled' && task.state !== 'stopped');
    const history = matches.filter((task) => task.deletedAt !== undefined || task.state === 'succeeded'
      || task.state === 'failed' || task.state === 'cancelled' || task.state === 'stopped');
    return { owner, current: current.map((task) => ({ task: this.snapshot(task), owner: task.boardOwner! })),
      history: [...history.map((task) => ({ task: this.snapshot(task), owner: task.boardOwner!,
        ...(task.deletedAt === undefined ? {} : { deletedAt: task.deletedAt }) })),
      ...this.boardHistory.filter((entry) => sameBoardOwner(entry.owner, owner))] };
  }

  updateTask(taskId: TaskId, input: { readonly title?: string; readonly directive?: string }): RuntimeTaskSnapshot {
    const record = this.requireTask(taskId);
    if (record.release?.state === 'prepared' || record.stopping || record.state === 'running' || record.state === 'settling') {
      throw new RuntimeTaskControlError('task.busy', RUNTIME_OWNER, 'running tasks cannot be edited', 'stop the current execution first');
    }
    const title = input.title?.trim() ?? record.title;
    const directive = input.directive?.trim() ?? record.directive;
    if (!title) throw new RuntimeTaskControlError('task.title.required', RUNTIME_OWNER, 'task title cannot be empty', 'provide a task title');
    if (!directive) throw new RuntimeTaskControlError('task.directive.required', RUNTIME_OWNER, 'task directive cannot be empty', 'provide a task directive');
    const updatedAt = this.now().toISOString();
    const directiveRevision = directive === record.directive ? record.directiveRevision : record.directiveRevision + 1;
    this.journal?.append({
      kind: 'task.updated',
      taskId,
      title,
      directive,
      directiveRevision,
      updatedAt,
    });
    if (directive !== record.directive) {
      record.directiveSeq = ++this.mutationSeq;
    }
    record.title = title;
    record.directive = directive;
    record.directiveRevision = directiveRevision;
    record.updatedAt = updatedAt;
    return this.snapshot(record);
  }

  /**
   * Update only the display title of a task (at most 50 Unicode code points)
   * without altering its directive or execution identity. Safe to call when
   * a model turn returns a concise taskTitle.
   */
  updateTaskTitle(taskId: TaskId, rawTitle: string): RuntimeTaskSnapshot {
    const record = this.requireTask(taskId);
    const collapsed = rawTitle.replace(/\s+/gu, ' ').trim();
    if (!collapsed) {
      throw new RuntimeTaskControlError('task.title.required', RUNTIME_OWNER, 'task title cannot be empty', 'provide a task title');
    }
    const title = Array.from(collapsed).slice(0, 50).join('');
    if (title === record.title) return this.snapshot(record);
    const updatedAt = this.now().toISOString();
    this.journal?.append({
      kind: 'task.updated',
      taskId,
      title,
      directive: record.directive,
      directiveRevision: record.directiveRevision,
      ...(record.allocation?.directiveRevision === undefined
        ? {}
        : { executedDirectiveRevision: record.allocation.directiveRevision }),
      updatedAt,
    });
    record.title = title;
    record.updatedAt = updatedAt;
    return this.snapshot(record);
  }

  deleteTask(taskId: TaskId): { readonly taskId: TaskId; readonly deleted: true } {
    const record = this.requireTask(taskId);
    if (record.release?.state === 'prepared' || record.stopping || record.state === 'running' || record.state === 'settling') {
      throw new RuntimeTaskControlError('task.busy', RUNTIME_OWNER, 'running tasks cannot be deleted', 'stop the current execution first');
    }
    const deletedAt = this.now().toISOString();
    this.journal?.append({ kind: 'task.deleted', taskId, deletedAt });
    this.deletedTaskIds.add(taskId.value);
    record.deletedAt = deletedAt;
    this.deletedBoardHistory.set(taskId.value, record);
    this.tasks.delete(taskId.value);
    retireTaskOperationBindings(this.operations, this.scopes, taskId.value);
    return { taskId, deleted: true };
  }

  /** Inspect a task's blocker classification, verified deliverable, and allowed manager transitions. */
  diagnoseTask(taskId: TaskId): RuntimeTaskDiagnosis {
    return buildTaskDiagnosis(this.requireTask(taskId));
  }

  /** Diagnose and resolve a non-active blocker after verifying underlying settlement/effect invariants. */
  async resolveTaskBlocker(
    taskId: TaskId,
    input: {
      readonly resolution?: string;
    } = {},
  ): Promise<RuntimeTaskResolveBlockerResult> {
    const record = this.requireTask(taskId);
    const hasLivePreparedRelease = record.release?.state === 'prepared'
      && (record.releasePending !== undefined || record.advancingTurn === true || record.activeTurn !== undefined);
    if (hasLivePreparedRelease || record.stopping || record.running
      || record.activeTurn !== undefined || (record.childTurns !== undefined && record.childTurns.size > 0)
      || record.state === 'admitted' || record.state === 'running' || record.state === 'settling') {
      throw new RuntimeTaskControlError(
        'task.busy',
        RUNTIME_OWNER,
        'active or stopping task cannot resolve blocker until settled',
        'stop and settle the current execution first',
      );
    }
    const initialDiagnosis = buildTaskDiagnosis(record);
    if (initialDiagnosis.blockerCategory === 'awaiting-user-input') {
      return {
        snapshot: this.snapshot(record),
        diagnosis: initialDiagnosis,
        resolved: false,
        actionTaken: 'awaiting-user-input',
        message: '任务正在等待用户补充输入，请先收集并回传用户答案或明确关闭任务。',
      };
    }
    if (initialDiagnosis.blockerCategory === 'effect-unknown-hold') {
      let reconcileError: string | undefined;
      try {
        await this.recoverTask(taskId);
      } catch (failure) {
        reconcileError = failure instanceof Error ? failure.message : String(failure);
      }
      const afterRecover = buildTaskDiagnosis(record);
      if (afterRecover.hasUnknownMutatingEffect || reconcileError !== undefined) {
        return {
          snapshot: this.snapshot(record),
          diagnosis: afterRecover,
          resolved: false,
          actionTaken: reconcileError ? 'reconcile-unavailable-requires-ledger' : 'reconcile-held-unknown-effects',
          message: reconcileError
            ? `无法通过副作用账本核销（${reconcileError}），未知外部副作用不能直接解除；仅允许核销账本或显式关闭为 stopped/cancelled。`
            : '存在未核销的未知外部副作用（recovery-hold-effect-unknown），禁止直接解锁重启；需核销账本或显式关闭为 stopped/cancelled。',
        };
      }
      const resolution = input.resolution?.trim() || '通过副作用账本完成核销并解除阻塞';
      const resolvedAt = this.now().toISOString();
      const journalRecord: Extract<RuntimeTaskJournalRecord, { readonly kind: 'task.blocker-resolved' }> = {
        kind: 'task.blocker-resolved',
        taskId,
        category: initialDiagnosis.blockerCategory,
        resolution,
        resolvedAt,
        ...(record.operationId === undefined ? {} : { operationId: record.operationId }),
        ...(record.executionEpoch === undefined ? {} : { executionEpoch: record.executionEpoch }),
      };
      this.journal?.append(journalRecord);
      applyTaskControlJournalRecord(record, journalRecord);
      applyBlockerResolutionProjection(record, record.blockerResolution!);
      return {
        snapshot: this.snapshot(record),
        diagnosis: buildTaskDiagnosis(record),
        resolved: true,
        actionTaken: 'reconciled-effect-ledger',
        message: resolution,
      };
    }
    if (initialDiagnosis.blockerCategory === 'stop-cleanup-pending') {
      if (record.allowedActions.includes('retry-stop')) {
        try {
          await this.retryStop(taskId);
        } catch (failure) {
          return {
            snapshot: this.snapshot(record),
            diagnosis: buildTaskDiagnosis(record),
            resolved: false,
            actionTaken: 'retry-stop-failed',
            message: failure instanceof Error ? failure.message : String(failure),
          };
        }
      }
      if (record.state !== 'stopped' || record.error?.code === 'provider.close.failed'
        || record.error?.code?.startsWith('inspection.stop-settlement') === true) {
        return {
          snapshot: this.snapshot(record),
          diagnosis: buildTaskDiagnosis(record),
          resolved: false,
          actionTaken: 'stop-cleanup-unresolved',
          message: '停止或资源关闭清理尚未收拢完成，无法跳过底层关闭，请重试停止结算或明确关闭。',
        };
      }
      return {
        snapshot: this.snapshot(record),
        diagnosis: buildTaskDiagnosis(record),
        resolved: true,
        actionTaken: 'settled-stop-cleanup',
        message: '已确认停止清理完成，任务处于 stopped。',
      };
    }
    if (initialDiagnosis.blockerCategory === 'restart-recovery-required') {
      if (record.postCommitRecoveryPending === true || record.error?.code === 'execution.context-commit-hook.blocked') {
        return {
          snapshot: this.snapshot(record),
          diagnosis: initialDiagnosis,
          resolved: false,
          actionTaken: 'post-commit-recovery-pending',
          message: '上下文提交后恢复义务尚未完成，请先恢复或以非完成态关闭任务。',
        };
      }
      if (this.options.currentStateFacts === undefined || record.operationId === undefined) {
        return {
          snapshot: this.snapshot(record),
          diagnosis: initialDiagnosis,
          resolved: false,
          actionTaken: 'facts-unavailable-cannot-unblock',
          message: '缺少底层执行状态事实端口（currentStateFacts），无法确认旧进程或 turn 已释放；禁止解除为可重跑状态，请以 stopped/cancelled 关闭任务。',
        };
      }
      const factsRead = await this.options.currentStateFacts.read({
        taskId,
        scope: this.taskScopeFor(record),
        ...(record.executionEpoch === undefined ? {} : { executionEpoch: record.executionEpoch }),
      });
      if (factsRead.state !== 'known'
        || factsRead.value.turn.phase !== 'aligned'
        || factsRead.value.turn.unresolvedOperationRefs.length > 0) {
        return {
          snapshot: this.snapshot(record),
          diagnosis: initialDiagnosis,
          resolved: false,
          actionTaken: factsRead.state !== 'known' ? 'facts-unknown-cannot-unblock' : 'turn-recovery-still-open',
          message: factsRead.state !== 'known'
            ? `无法核实底层执行状态（${factsRead.reason}），禁止解除为可重跑状态，请先完成恢复确认或以 stopped/cancelled 关闭任务。`
            : `底层执行轮次尚未对齐（phase=${factsRead.value.turn.phase}, unresolved=${factsRead.value.turn.unresolvedOperationRefs.length}），不能解除重启阻塞。`,
        };
      }
    }
    if (initialDiagnosis.blockerCategory === 'review-gate-waiting'
      || initialDiagnosis.blockerCategory === 'orchestration-blocked') {
      const settled = record.checkpoint !== undefined && settledBlockedAllowedActions(record).includes('start');
      if (!settled) {
        return {
          snapshot: this.snapshot(record),
          diagnosis: initialDiagnosis,
          resolved: false,
          actionTaken: 'orchestration-gate-unsettled',
          message: '编排门禁阻塞缺少已收拢的终态 checkpoint 与终态事件证据，无法直接解除为可重跑状态，请以 stopped/cancelled 关闭任务。',
        };
      }
    }
    if (initialDiagnosis.blockerCategory === 'execution-failed'
      || initialDiagnosis.blockerCategory === 'unknown-blocker') {
      const startable = record.checkpoint !== undefined && settledBlockedAllowedActions(record).includes('start');
      if (!startable) {
        return {
          snapshot: this.snapshot(record),
          diagnosis: initialDiagnosis,
          resolved: false,
          actionTaken: 'unsettled-blocker-requires-close',
          message: `阻塞原因（${initialDiagnosis.blockerCategory}）未完成终态收拢或无 checkpoint 证据，禁止解除为可重跑状态，请以 stopped/cancelled/failed 关闭任务。`,
        };
      }
    }
    if (initialDiagnosis.blockerCategory === 'none'
      && record.state !== 'blocked'
      && record.state !== 'unknown') {
      return {
        snapshot: this.snapshot(record),
        diagnosis: initialDiagnosis,
        resolved: true,
        actionTaken: 'already-unblocked',
        message: `任务当前处于 ${record.state}，无需解阻。`,
      };
    }
    const resolvedAt = this.now().toISOString();
    const resolution = input.resolution?.trim()
      || (initialDiagnosis.blockerCategory === 'review-gate-waiting'
        ? '已清理受阻编排门禁（未补审放行）并停靠为 stopped，可关闭或重新派发执行'
        : initialDiagnosis.blockerCategory === 'restart-recovery-required'
          ? '已通过 currentStateFacts 核实执行轮次对齐并释放重启挂起槽位'
          : `已核实终态收拢并解除阻塞类型 ${initialDiagnosis.blockerCategory}`);
    const journalRecord: Extract<RuntimeTaskJournalRecord, { readonly kind: 'task.blocker-resolved' }> = {
      kind: 'task.blocker-resolved',
      taskId,
      category: initialDiagnosis.blockerCategory,
      resolution,
      resolvedAt,
      ...(record.operationId === undefined ? {} : { operationId: record.operationId }),
      ...(record.executionEpoch === undefined ? {} : { executionEpoch: record.executionEpoch }),
    };
    this.journal?.append(journalRecord);
    applyTaskControlJournalRecord(record, journalRecord);
    applyBlockerResolutionProjection(record, record.blockerResolution!);
    return {
      snapshot: this.snapshot(record),
      diagnosis: buildTaskDiagnosis(record),
      resolved: true,
      actionTaken: `resolved:${initialDiagnosis.blockerCategory}`,
      message: resolution,
    };
  }

  /** Transition a settled or resolved task into an explicit closed terminal state. */
  closeTask(
    taskId: TaskId,
    input: {
      readonly outcome: TaskCloseOutcome;
      readonly reason: string;
    },
  ): RuntimeTaskCloseResult {
    const record = this.requireTask(taskId);
    if (record.release?.state === 'prepared' || record.stopping || record.running
      || record.state === 'admitted' || record.state === 'running' || record.state === 'settling') {
      throw new RuntimeTaskControlError(
        'task.busy',
        RUNTIME_OWNER,
        'active or stopping task cannot be closed directly',
        'stop and settle the current execution first',
      );
    }
    const reason = input.reason.trim();
    if (!reason) {
      throw new RuntimeTaskControlError('task.close.reason.required', RUNTIME_OWNER, 'close reason cannot be empty', 'provide a close reason');
    }
    const diagnosis = buildTaskDiagnosis(record);
    let outcome: TaskCloseOutcome;
    try {
      outcome = assertTaskCloseTransition({
        from: record.state,
        outcome: input.outcome,
        hasVerifiedDeliverable: diagnosis.hasVerifiedDeliverable,
        hasPendingStop: diagnosis.hasPendingStop,
        hasUnknownMutatingEffect: diagnosis.hasUnknownMutatingEffect,
      });
    } catch (error) {
      throw new RuntimeTaskControlError(
        'task.close.invalid',
        RUNTIME_OWNER,
        error instanceof Error ? error.message : String(error),
        diagnosis.hasUnknownMutatingEffect
          ? 'reconcile or confirm unknown mutating effects before closing as succeeded'
          : 'diagnose and resolve the task blocker or supply a valid terminal close outcome',
      );
    }
    const closedAt = this.now().toISOString();
    const journalRecord: Extract<RuntimeTaskJournalRecord, { readonly kind: 'task.closed' }> = {
      kind: 'task.closed',
      taskId,
      outcome,
      reason,
      closedAt,
      ...(diagnosis.deliverableSummary === undefined ? {} : { deliverableSummary: diagnosis.deliverableSummary }),
    };
    this.journal?.append(journalRecord);
    applyTaskControlJournalRecord(record, journalRecord);
    applyClosedTaskProjection(record, record.closedRecord!);
    return {
      snapshot: this.snapshot(record),
      diagnosis: buildTaskDiagnosis(record),
      outcome,
      reason,
      closedAt,
    };
  }

  taskSnapshot(taskId: TaskId): RuntimeTaskSnapshot {
    return this.snapshot(this.requireTask(taskId));
  }

  private taskScopeFor(record: TaskRecord): ScopeRef {
    const scope = record.operationId ? this.scopes.get(record.operationId.value) : undefined;
    if (scope) return { ...scope };
    return {
      organId: this.options.organId,
      taskId: record.taskId,
      ...(record.cycleId === undefined ? {} : { cycleId: record.cycleId }),
    };
  }

  private currentTaskFor(
    record: TaskRecord,
    override?: { readonly title?: string; readonly directive?: string; readonly directiveRevision?: number },
  ): Task {
    return {
      id: record.taskId,
      organId: this.options.organId,
      title: override?.title ?? record.title,
      directive: override?.directive ?? record.directive,
      directiveRevision: override?.directiveRevision ?? record.directiveRevision,
      state: record.state,
      memoryScope: 'task',
    };
  }

  private currentProcessingFor(
    record: TaskRecord,
    facts?: RuntimeTaskCurrentStateFacts,
  ): RuntimeTaskProcessingState {
    const errorRef = record.error ? `${record.error.code}@${record.error.ownerId}` : undefined;
    const firstErrorRef = facts?.turn.firstErrorRef ?? errorRef;
    const laterErrorRefs = [...(facts?.turn.laterErrorRefs ?? [])];
    if (errorRef !== undefined && errorRef !== firstErrorRef && !laterErrorRefs.includes(errorRef)) {
      laterErrorRefs.push(errorRef);
    }
    return {
      entryPhase: facts?.turn.phase ?? record.state,
      nextAction: facts?.turn.nextAction ?? record.checkpoint?.next ?? nextActionForRuntimeState(record.state),
      hardBlockers: record.state === 'blocked' && errorRef !== undefined ? [errorRef] : [],
      recoveryResponsibilityRef: facts?.turn.recoveryResponsibilityRef
        ?? record.error?.ownerId
        ?? facts?.turn.ownerRef
        ?? RUNTIME_OWNER,
      ...(firstErrorRef === undefined ? {} : { firstErrorRef }),
      laterErrorRefs,
      stages: facts?.stages.state === 'known' ? facts.stages.stages : [],
    };
  }

  private currentStateFor(
    record: TaskRecord,
    override?: { readonly title?: string; readonly directive?: string; readonly directiveRevision?: number },
    facts?: RuntimeTaskCurrentStateFacts,
  ): RuntimeTaskCurrentState {
    return {
      task: this.currentTaskFor(record, override),
      processing: this.currentProcessingFor(record, facts),
      // A bound turn recovery record is the actual retained-duty owner. A task
      // with no execution turn has a known-empty set because no turn exists.
      retainedDuties: facts === undefined
        ? []
        : facts.turn.unresolvedOperationRefs.map((operationRef) => ({
            operationRef,
            owner: facts.turn.ownerRef,
          })),
      // The transition is derived from the coordinator's own accepted control
      // state, not from other Journal records. An empty list is the owner's
      // actual known-empty source set and keeps the transition content stable
      // across an exact retry.
      sourceCommitRefs: [],
      ...((facts?.currentPlan ?? record.currentPlan) === undefined ? {} : { currentPlan: facts?.currentPlan ?? record.currentPlan }),
    };
  }

  /**
   * Commit one accepted current-state transition through the owner port. A cold
   * coordinator first recovers the exact committed predecessor from the same
   * Organ Journal instead of assuming there is none. On failure the prior
   * committed receipt stays on the record.
   */
  private async persistCurrentState(
    record: TaskRecord,
    transitionId: string,
    taskScope: ScopeRef,
    override?: { readonly title?: string; readonly directive?: string; readonly directiveRevision?: number },
    facts?: RuntimeTaskCurrentStateFacts,
  ): Promise<JournalCommitRef | undefined> {
    const port = this.options.currentStatePort;
    if (!port) return undefined;
    try {
      const ownerFacts = facts ?? await this.readCurrentStateFacts(record, taskScope);
      let expected = record.currentStateCommitRef ?? null;
      if (expected === null) {
        const current = await port.read(taskScope);
        if (current.state === 'known') {
          record.currentStateCommitRef = current.stateCommitRef;
          record.currentPlan = current.value.currentPlan;
          expected = current.stateCommitRef;
        }
      }
      const ref = await port.commit({
        transitionId,
        taskScope,
        expectedStateCommitRef: expected,
        state: this.currentStateFor(record, override, ownerFacts),
      });
      record.currentStateCommitRef = ref;
      if (ownerFacts?.currentPlan) record.currentPlan = ownerFacts.currentPlan;
      return ref;
    } catch (error) {
      const failure = errorFromUnknown(error);
      record.error = record.error
        ? { ...record.error, cleanupError: failure }
        : failure;
      throw error;
    }
  }

  /**
   * Publish a processing/error/recovery transition without failing the primary
   * control flow. A failed append keeps the prior committed state, stays
   * visible in the task error chain, and does not crash unrelated tasks.
   */
  private async tryPersistCurrentState(
    record: TaskRecord,
    transitionId: string,
    taskScope?: ScopeRef,
    override?: { readonly title?: string; readonly directive?: string; readonly directiveRevision?: number },
    facts?: RuntimeTaskCurrentStateFacts,
  ): Promise<RuntimeTaskError | undefined> {
    if (!this.options.currentStatePort) return undefined;
    try {
      await this.persistCurrentState(
        record,
        transitionId,
        taskScope ?? this.taskScopeFor(record),
        override,
        facts,
      );
      return undefined;
    } catch (error) {
      return errorFromUnknown(error);
    }
  }

  private requiresCurrentStateFacts(record: TaskRecord): boolean {
    return record.operationId !== undefined
      && record.executionEpoch !== undefined
      && record.state !== 'created'
      && (record.state !== 'waiting' || record.driver !== undefined || record.coldBoundaryPending === true);
  }

  private async readCurrentStateFacts(
    record: TaskRecord,
    taskScope: ScopeRef,
  ): Promise<RuntimeTaskCurrentStateFacts | undefined> {
    if (!this.requiresCurrentStateFacts(record)) return undefined;
    const source = this.options.currentStateFacts;
    if (!source) {
      throw new RuntimeTaskControlError(
        'runtime.current-state.facts-source-unknown',
        RUNTIME_OWNER,
        'the actual Runtime turn/recovery/stage owner is not bound for this execution',
        'bind the AgentLoop turn transition and native-save stage sources before releasing or acknowledging this transition',
      );
    }
    const read = await source.read({
      taskId: record.taskId,
      scope: taskScope,
      ...(record.executionEpoch === undefined ? {} : { executionEpoch: record.executionEpoch }),
    });
    if (read.state === 'unknown') {
      throw new RuntimeTaskControlError(
        'runtime.current-state.facts-unknown',
        RUNTIME_OWNER,
        read.reason,
        'bind the actual Runtime turn/recovery/stage owner before releasing or acknowledging this transition',
      );
    }
    if (read.value.stages.state === 'unknown') {
      throw new RuntimeTaskControlError(
        'runtime.current-state.stages-unknown',
        RUNTIME_OWNER,
        read.value.stages.reason,
        'bind the actual native-save stage owner before releasing or acknowledging this transition',
      );
    }
    return read.value;
  }

  /**
   * Publish the actual logical-turn transition after the AgentLoop owner
   * accepts it. OF3 supplies the `currentStateFacts` source that reads the
   * retained AgentLoop runtime and native-save progress owner.
   */
  async publishCurrentTurnState(taskId: TaskId): Promise<JournalCommitRef | undefined> {
    const record = this.requireTask(taskId);
    const taskScope = this.taskScopeFor(record);
    const facts = await this.readCurrentStateFacts(record, taskScope);
    if (!facts) {
      throw new RuntimeTaskControlError(
        'runtime.current-state.turn-absent',
        RUNTIME_OWNER,
        'task has no execution-backed logical turn to publish',
        'prepare and release an execution before publishing a turn transition',
      );
    }
    const transitionRef = facts.turn.nextAction.ref ?? facts.turn.recoveryResponsibilityRef ?? '';
    const stateDigest = JSON.stringify(this.currentStateFor(record, undefined, facts));
    return this.persistCurrentState(
      record,
      `turn:${record.taskId.value}:${record.executionEpoch ?? 0}:${facts.turn.phase}:${facts.turn.nextAction.kind}:${transitionRef}:${stateDigest}`,
      taskScope,
      undefined,
      facts,
    );
  }

  /**
   * Records the request identity the provider binding reported for one request
   * attempt. This is the provider's own report, so the runtime can expose the
   * current turn before the first provider event arrives. A lifecycle report for
   * a task this coordinator does not track is out of scope and is ignored; no
   * identity is ever minted here.
   */
  async recordProviderRequestIdentity(event: ProviderRequestLifecycleEvent): Promise<void> {
    const record = this.tasks.get(event.taskId.value);
    if (!record) return;
    record.requestIdentity = {
      turnId: event.turnId,
      requestId: event.requestId,
      ...(event.parentRequestId === undefined ? {} : { parentRequestId: event.parentRequestId }),
      phase: event.phase,
      occurredAt: event.occurredAt,
    };
    const operation = record.operationId === undefined ? undefined : this.operations.get(record.operationId.value);
    const canPush = operation !== undefined
      && !operation.events.some((entry) => entry.kind === 'execution.terminal' && entry.terminalPhase === 'final');
    if (operation !== undefined && record.executionEpoch === operation.executionEpoch && canPush) {
      this.pushEvent(record, operation, 'provider.model', event.phase,
        this.providerRequestPhaseSummary(event.phase),
        event.evidenceRefs,
        STEP_OWNER,
        false,
        event.phase === 'failed' ? 'inspect provider failure' : undefined,
        {
          turn: {
            turnId: event.turnId,
            requestId: event.requestId,
            ...(event.parentRequestId === undefined ? {} : { parentRequestId: event.parentRequestId }),
            occurredAt: event.occurredAt,
          },
        });
    }
    if (record.operationId?.value === event.operationId.value
      && record.executionEpoch === event.executionEpoch) {
      record.budgetObservation?.noteLifecycle(event);
    }
  }

  private providerRequestPhaseSummary(phase: ProviderRequestPhase): string {
    switch (phase) {
      case 'dispatching': return 'provider request dispatching';
      case 'dispatched': return 'provider request dispatched';
      case 'waiting': return 'provider request waiting';
      case 'settled': return 'provider request settled';
      case 'failed': return 'provider request failed';
      case 'cancelled': return 'provider request cancelled';
    }
  }

  /**
   * Publish one real planner/child step on the task's current operation. This
   * is a UI progress event derived from the closed-turn Planner owner; it
   * never writes a control fact and never moves the task state.
   */
  publishTaskStep(
    taskId: TaskId,
    input: { readonly state: string; readonly summary: string },
  ): void {
    const record = this.requireTask(taskId);
    const operation = record.operationId === undefined ? undefined : this.operations.get(record.operationId.value);
    if (operation === undefined
      || record.executionEpoch !== operation.executionEpoch
      || operation.events.some((entry) => entry.kind === 'execution.terminal' && entry.terminalPhase === 'final')) return;
    const latestModelState = [...operation.events].reverse()
      .find((entry) => entry.kind === 'provider.model')?.state;
    if (input.state.startsWith('planner.') && latestModelState === input.state) return;
    this.pushEvent(record, operation, 'provider.model', input.state, input.summary,
      [], STEP_OWNER, false, undefined, {
        turn: { turnId: record.activeTurn?.admittedTurn.turnId },
      });
  }

  /** Required native ingress, separate from best-effort UI lifecycle projection. */
  async registerNativeProviderRequest(taskId: TaskId, input: Parameters<ActiveTurnContext['registerProviderRequest']>[0]) {
    const context = this.requireActiveTurn(taskId, input.execution);
    if (!context.initialInput()) throw new RuntimeActiveTurnError('active-turn.input.missing', 'native dispatch requires a saved original input');
    return context.registerProviderRequest(input);
  }

  async acceptNativeProviderRawFact(taskId: TaskId, envelope: RawFactEnvelope) {
    return this.requireActiveTurn(taskId, envelope.execution).acceptRawFact(envelope);
  }

  bindNativeProviderProducer(taskId: TaskId, execution: { readonly runtimeId: string; readonly executionEpoch: number }, producer: ActiveTurnProviderProducer): void {
    this.requireActiveTurn(taskId, execution);
    const owner = this.tasks.get(taskId.value)?.captureOwner;
    if (!owner) throw new RuntimeActiveTurnError('active-turn.capture.owner-missing', 'native dispatch requires the Runtime capture owner');
    owner.bindProvider(producer);
  }

  /** Child execution receives only its assignment and its own durable context. */
  async openNativeChildTurn(input: {
    readonly assignment: WorkAssignment;
    readonly scope: ScopeRef;
    readonly runtimeId: string;
  }): Promise<{ readonly context: ActiveTurnContext; readonly capture: ActiveTurnRecoveryCapture }> {
    const record = this.requireTask(input.assignment.taskId);
    const parent = record.activeTurn;
    if (!parent || !this.options.activeTurnJournalFor || !this.options.initialInputStore) {
      throw new RuntimeActiveTurnError('active-turn.child.binding-missing', 'native child requires an admitted parent and a turn-scoped journal factory');
    }
    parent.assertProductionOpen();
    const invocation = parent.childInvocations().find((entry) => entry.invocationId === childInvocationId(input.assignment));
    if (!invocation || invocation.binding.kind !== 'execution'
      || JSON.stringify(invocation.binding.assignment) !== JSON.stringify(input.assignment)) {
      throw new RuntimeActiveTurnError('active-turn.child.invocation-missing', 'native child requires its committed invocation assignment');
    }
    const currentTurnRef = `active-turn://${invocation.childTurnId}/binding`;
    const admittedTurn = produceAdmittedTurn({
      runtime: {
        runtimeId: input.runtimeId,
        executionEpoch: input.assignment.executionEpoch,
        ownerRef: RUNTIME_OWNER,
        permissionRevision: parent.admittedTurn.permissionRevision,
      },
      taskId: input.assignment.taskId,
      scope: input.scope,
      assignment: input.assignment,
      directiveRevision: parent.admittedTurn.directiveRevision,
      turnId: invocation.childTurnId,
      currentTurnRef,
      admissionEvidence: [this.operationScopeEvidence(input.scope, invocation.checkpointReceiptRef)],
      recoveryStateRef: this.operationScopeEvidence(input.scope, `recovery/${invocation.childTurnId}`),
    });
    const binding = {
      admittedTurn, assignment: input.assignment,
      execution: { runtimeId: input.runtimeId, executionEpoch: input.assignment.executionEpoch },
      scope: input.scope,
    };
    const context = await ActiveTurnContext.open({ journal: this.options.activeTurnJournalFor(binding), binding, currentTurnRef });
    await context.registerInitialInput(await this.options.initialInputStore.store({
      binding, bytes: new TextEncoder().encode(input.assignment.objective),
    }));
    const capture = this.createRecoveryCaptureOwner(context);
    record.childTurns ??= new Map();
    record.childTurns.set(input.runtimeId, { context, capture });
    return { context, capture };
  }

  private requireActiveTurn(taskId: TaskId, execution: { readonly runtimeId: string; readonly executionEpoch: number }): ActiveTurnContext {
    const context = this.tasks.get(taskId.value)?.activeTurn;
    if (!context || context.executionIdentity().runtimeId !== execution.runtimeId
      || context.executionIdentity().executionEpoch !== execution.executionEpoch) {
      throw new RuntimeActiveTurnError('active-turn.binding.missing', 'native Provider ingress requires the exact admitted Runtime execution');
    }
    return context;
  }

  /**
   * Monotonic live floor for a committed confirmed-control epoch. The App
   * confirmed-control facade commits a conditional transition that carries its
   * own `newExecutionEpoch`; the next fresh allocation must sit strictly above
   * it. This advances only the in-memory Task record epoch, never an old
   * operation, allocation, scope or runtime identity. A repeated receipt with an
   * equal or lower epoch is a no-op.
   */
  synchronizeCommittedExecutionEpoch(taskId: TaskId, committedExecutionEpoch: number): void {
    const record = this.requireTask(taskId);
    if (!Number.isSafeInteger(committedExecutionEpoch) || committedExecutionEpoch <= 0) {
      throw new RuntimeTaskControlError(
        'execution.epoch.invalid',
        RUNTIME_OWNER,
        'committed execution epoch must be a positive integer',
        'supply the committed confirmed-control epoch',
      );
    }
    if (committedExecutionEpoch > (record.executionEpoch ?? 0)) record.executionEpoch = committedExecutionEpoch;
  }

  prepareExecution(taskId: TaskId, input: {
    readonly prompt: string;
    readonly orchestrate?: boolean;
    readonly operationId?: OperationId;
    /**
     * The typed control selection for this execution. It comes from the actual
     * App/configured selection; the runtime never derives role or agent from a
     * dispatch label, task payload, transcript or metadata. On an exact retry
     * the persisted allocation is the authority: no new identity is minted and
     * a caller-supplied selection must not replace the prepared one.
     */
    readonly role?: AgentRoleDisplay;
    readonly configuredAgentId?: string;
    readonly planStepBinding?: PlanStepDispatchBinding;
    readonly orchestratorPrivateContext?: string;
    readonly dynamicStepSequence?: readonly {
      readonly kind: 'explore' | 'plan' | 'execute' | 'review';
      readonly targetAgentRole: 'orchestration' | 'execution' | 'review';
      readonly effectPolicy: 'readonly' | 'mutating';
      readonly objective: string;
    }[];
    readonly implicitRequirement?: {
      readonly envelope: RequirementEnvelope;
      readonly admission: RequirementAdmissionReceipt;
    };
  }): RuntimeExecutionAllocation {
    const record = this.requireTask(taskId);
    const prompt = input.prompt.trim();
    if (!prompt) throw new RuntimeTaskControlError('execution.input.required', RUNTIME_OWNER, 'execution input is required', 'provide a non-empty prompt');
    if (input.orchestrate === true && !this.options.createTaskAssembly) {
      throw new RuntimeTaskControlError(
        'orchestration.unavailable',
        RUNTIME_OWNER,
        'orchestration was requested but no task assembly is bound',
        'bind execution, review, and merge orchestration ports before dispatching a confirmed requirement',
      );
    }
    const expectedExecutionEpoch = (record.executionEpoch ?? 0) + 1;
    let operation = input.operationId ? this.operations.get(input.operationId.value) : undefined;
    let scope = operation ? this.scopes.get(operation.operationId.value) : undefined;
    let allocation: RuntimeExecutionAllocation;
    if (operation) {
      if (
        operation.taskId.value !== taskId.value
        || operation.input !== prompt
        || operation.orchestrated !== (input.orchestrate === true)
        || !scope
      ) {
        throw new RuntimeTaskControlError(
          'operation.identity.conflict',
          RUNTIME_OWNER,
          'requested operation identity already belongs to an execution',
          'inspect the durable requirement dispatch identity',
        );
      }
      const persisted = operation.allocation;
      if (persisted === undefined) {
        throw new RuntimeTaskControlError(
          'operation.prepared.missing',
          RUNTIME_OWNER,
          'reused operation has no persisted execution allocation',
          'inspect the durable requirement dispatch identity',
        );
      }
      if (
        persisted.taskId.value !== taskId.value
        || persisted.operationId.value !== operation.operationId.value
        || persisted.executionEpoch !== operation.executionEpoch
        || persisted.scope.taskId?.value !== scope?.taskId?.value
        || persisted.scope.operationId?.value !== operation.operationId.value
        || persisted.directiveRevision !== record.directiveRevision
        || persisted.role !== input.role
        || persisted.configuredAgentId !== input.configuredAgentId
      ) {
        throw new RuntimeTaskControlError(
          'operation.identity.conflict',
          RUNTIME_OWNER,
          'persisted execution allocation does not match the reused operation',
          'inspect the durable requirement dispatch identity',
        );
      }
      allocation = persisted;
      if (operation.startedRecorded !== false) {
        return allocation;
      }
      if (
        (record.operationId !== undefined
          && record.operationId.value !== operation.operationId.value
          && (record.executionEpoch ?? 0) >= operation.executionEpoch)
        || (record.executionEpoch !== undefined && record.executionEpoch > operation.executionEpoch)
      ) {
        throw new RuntimeTaskControlError(
          'operation.identity.conflict',
          RUNTIME_OWNER,
          'requested operation allocation has been superseded by a newer execution',
          'inspect the current task execution state',
        );
      }
      if (record.running || record.stopping || (record.release?.state === 'prepared' && record.operationId?.value !== operation.operationId.value)) {
        throw new RuntimeTaskControlError('task.busy', RUNTIME_OWNER, 'task already has an active execution', 'stop the current execution first');
      }
      const retryCycleId = scope.cycleId ?? id('cycle', `ui-cycle-${operation.cycleCounter ?? this.cycleCounter}`);
      const retryOperationCounter = operation.operationCounter ?? this.operationCounter;
      const retryCycleCounter = operation.cycleCounter ?? this.cycleCounter;
      this.journal?.append({
        kind: 'operation.started',
        operationId: operation.operationId,
        taskId,
        cycleId: retryCycleId,
        scope,
        executionEpoch: operation.executionEpoch,
        operationCounter: retryOperationCounter,
        cycleCounter: retryCycleCounter,
        startedAt: this.now().toISOString(),
        input: prompt,
        ...(operation.orchestrated ? { orchestrated: true } : {}),
      });
      operation.startedRecorded = true;
      record.blockerResolution = undefined;
      record.closedRecord = undefined;
      record.allocation = allocation;
      record.operationId = operation.operationId;
      record.executionEpoch = operation.executionEpoch;
      record.lastExecutionSeq = ++this.mutationSeq;
    } else {
      if (record.running || record.release?.state === 'prepared') {
        throw new RuntimeTaskControlError('task.busy', RUNTIME_OWNER, 'task already has an active execution', 'stop the current execution first');
      }
      if (!record.allowedActions.includes('start')) {
        throw new RuntimeTaskControlError('task.not.startable', RUNTIME_OWNER, 'task is not in a state that allows starting an execution', record.nextStep);
      }
      const operationCounter = this.operationCounter + 1;
      const cycleCounter = this.cycleCounter + 1;
      const operationId = input.operationId ?? id('operation', `ui-operation-${operationCounter}`);
      const cycleId = id('cycle', `ui-cycle-${cycleCounter}`);
      const executionEpoch = expectedExecutionEpoch;
      const execScope: ScopeRef = { organId: this.options.organId, taskId, cycleId, operationId };
      scope = execScope;
      const startedAt = this.now().toISOString();
      operation = {
        operationId,
        taskId,
        executionEpoch,
        input: prompt,
        orchestrated: input.orchestrate === true,
        ...(input.planStepBinding === undefined ? {} : { planStepBinding: input.planStepBinding }),
        ...(input.orchestratorPrivateContext === undefined ? {} : { orchestratorPrivateContext: input.orchestratorPrivateContext }),
        ...(input.dynamicStepSequence === undefined ? {} : { dynamicStepSequence: input.dynamicStepSequence }),
        operationCounter,
        cycleCounter,
        startedRecorded: false,
        events: [],
        seq: 0,
      };
      allocation = Object.freeze({
        runtimeId: this.runtimeId(operationId),
        taskId,
        operationId,
        executionEpoch,
        assignmentId: `assignment-${operationId.value}`,
        scope: execScope,
        inputRefs: [`task://${taskId.value}/input/${operationCounter}`],
        ownerId: RUNTIME_OWNER,
        directiveRevision: record.directiveRevision,
        inputRevision: record.inputRevisionState?.revisions.at(-1)?.inputRevision ?? record.directiveRevision,
        orchestrated: input.orchestrate === true,
        ...(input.role === undefined ? {} : { role: input.role }),
        ...(input.configuredAgentId === undefined ? {} : { configuredAgentId: input.configuredAgentId }),
      });
      const nextMutationSeq = this.mutationSeq + 1;
      this.journal?.append({
        kind: 'operation.prepared',
        allocation,
        input: prompt,
        operationCounter,
        cycleCounter,
      });
      this.mutationSeq = nextMutationSeq;
      this.operationCounter = operationCounter;
      this.cycleCounter = cycleCounter;
      operation.allocation = allocation;
      this.operations.set(operationId.value, operation);
      this.scopes.set(operationId.value, scope);
      this.journal?.append({
        kind: 'operation.started',
        operationId,
        taskId,
        cycleId,
        scope,
        executionEpoch,
        operationCounter,
        cycleCounter,
        startedAt,
        input: prompt,
        ...(operation.orchestrated ? { orchestrated: true } : {}),
      });
      operation.startedRecorded = true;
      record.blockerResolution = undefined;
      record.closedRecord = undefined;
      record.allocation = allocation;
      record.operationId = operationId;
      record.executionEpoch = executionEpoch;
      record.lastExecutionSeq = nextMutationSeq;
      record.input = prompt;
      record.orchestrated = operation.orchestrated;
    }

    record.originalInput = input.prompt;
    record.release = { state: 'prepared' };
    record.releasePending = undefined;
    record.runtime = undefined;
    record.driver = undefined;
    record.running = false;
    record.stopping = false;
    record.executionReady = new Promise<boolean>((resolve) => {
      record.resolveExecutionReady = resolve;
    });
    record.state = 'waiting';
    record.currentState = '等待执行准入';
    record.currentNode = RUNTIME_NODE_MARKERS.providerExecute;
    record.input = operation.input;
    record.output = '';
    record.publicOutput = undefined;
    record.operationId = operation.operationId;
    record.executionEpoch = operation.executionEpoch;
    record.cycleId = scope?.cycleId;
    record.checkpoint = undefined;
    record.checkpointSeq = 0;
    record.checkpointReceipt = undefined;
    record.composition = undefined;
    record.checkpointBoundary = undefined;
    record.taskAssembly = undefined;
    delete record.assignment;
    record.implicitRequirement = input.implicitRequirement;
    record.nextStep = '完成执行注册与覆盖后释放';
    record.allowedActions = ['stop'];
    record.error = undefined;
    record.stopControl = undefined;
    record.orchestrated = operation.orchestrated;
    record.planRevision = undefined;
    record.planRevisions = undefined;
    record.boundPlanRevisionId = undefined;
    record.boundPlanStepId = undefined;
    record.updatedAt = this.now().toISOString();
    return allocation;
  }

  /** Compatibility entry: allocates synchronously; it does not acknowledge release. */
  startExecution(
    taskId: TaskId,
    input: Parameters<RuntimeTaskCoordinator['prepareExecution']>[1],
  ): { readonly operationId: OperationId; readonly executionEpoch: number } {
    const allocation = this.prepareExecution(taskId, input);
    void this.releaseExecution(taskId, allocation.operationId).catch(() => {});
    return { operationId: allocation.operationId, executionEpoch: allocation.executionEpoch };
  }

  /** Await this entry before reporting release. Admission and factory each run once. */
  releaseExecution(taskId: TaskId, operationId: OperationId): Promise<RuntimeExecutionRelease> {
    const record = this.requireTask(taskId);
    const operation = this.operations.get(operationId.value);
    if (!operation?.allocation || record.operationId?.value !== operationId.value
      || operation.taskId.value !== taskId.value) {
      throw new RuntimeTaskControlError('operation.prepared.missing', RUNTIME_OWNER, 'execution allocation is not current for this task', 'prepare this task execution first');
    }
    if (record.releasePending) return record.releasePending;
    if (record.stopping || record.release?.state !== 'prepared') {
      throw new RuntimeTaskControlError('execution.not.releasable', RUNTIME_OWNER, 'execution is no longer prepared for release', record.nextStep);
    }
    record.executionReady = new Promise<boolean>((resolve) => { record.resolveExecutionReady = resolve; });
    record.error = undefined;
    const pending = new Promise<RuntimeExecutionRelease>((resolve, reject) => {
      record.resolveRelease = resolve;
      record.rejectRelease = reject;
    });
    record.releasePending = pending;
    operation.executionCompletion = this.runExecution(record, operation, operation.allocation.scope, operation.input, operation.allocation);
    return pending;
  }

  private markExecutionReleased(record: TaskRecord, operation: OperationRecord): void {
    this.pushEvent(record, operation, 'execution.started', 'running', 'execution admitted and released', []);
    record.release = { state: 'released' };
    record.running = true;
    record.state = 'running';
    record.currentState = '运行中';
    record.nextStep = '等待模型响应';
    this.activeExecutions.add(operation.operationId.value);
    record.resolveRelease?.(record.release);
    record.resolveRelease = undefined;
    record.rejectRelease = undefined;
    record.releasePending = undefined;
  }

  /**
   * Cold callers select retained business identity only; every control fact
   * (source, grant, incarnation config, original-turn stage, native composition)
   * is supplied by the bound owners. This is a selector, not a second prepare.
   */
  resumeExecution(
    taskId: RuntimeExecutionAllocation['taskId'],
    operationId: RuntimeExecutionAllocation['operationId'],
    request: RuntimeColdExecutionResumeRequest,
  ): Promise<RuntimeExecutionRelease> {
    return this.resumeColdExecutionInternal(taskId, operationId, request);
  }

  hasOperationStarted(operationId: OperationId): boolean {
    return this.operations.get(operationId.value)?.startedRecorded !== false;
  }

  hasStartedTaskExecution(taskId: TaskId): boolean {
    const record = this.tasks.get(taskId.value);
    if (!record) return true;
    if (record.error !== undefined || record.checkpoint !== undefined || record.running || record.stopping || record.events.length > 0) {
      return true;
    }
    if (record.operationId !== undefined) {
      const op = this.operations.get(record.operationId.value);
      if (op && op.startedRecorded === false && op.events.length === 0) return false;
      return true;
    }
    return false;
  }

  private resumeColdExecutionInternal(
    taskId: RuntimeExecutionAllocation['taskId'],
    operationId: RuntimeExecutionAllocation['operationId'],
    request: RuntimeColdExecutionResumeRequest,
    operatorRecovery?: {
      readonly settlements: readonly ProviderSettleReceipt[];
      readonly assertBeforeAdmit?: () => void;
    },
  ): Promise<RuntimeExecutionRelease> {
    return resumeColdExecution({
      tasks: this.tasks,
      operations: this.operations,
      producer: this.options.coldExecution,
      lifecycle: this.coldLifecycle(),
      effectLedgerFor: this.options.effectLedgerFor,
      checkpointStoreFor: this.options.checkpointStoreFor,
      nativeProviderSettlement: this.options.nativeProviderSettlement,
    }, taskId, operationId, request, operatorRecovery);
  }

  /**
   * Explicit operator recovery from a `recovery-hold-effect-unknown` hold.
   * Re-evaluates persisted recovery facts and current Provider settlement. An
   * unknown mutating tool effect stays held unless the ledger already contains
   * a trusted reconciled fact; operator notes and Provider settlement are not
   * external tool-effect confirmation. A safe recovery commits
   * `recovery-auto-resumed` and resumes the same business Turn without replaying
   * the held mutating tool call.
   * Duplicate or concurrent calls for the same held Turn are idempotent.
   */
  async recoverTask(
    taskId: TaskId,
    options?: {
      readonly operatorNote?: string;
      readonly providerSettlements?: readonly ProviderSettleReceipt[];
      readonly assertBeforeRecoveryCommit?: () => void;
    },
  ): Promise<RuntimeTaskSnapshot> {
    const record = this.requireTask(taskId);
    if (record.recoveryPromise) {
      return record.recoveryPromise;
    }
    if (record.running || record.state === 'running' || record.state === 'succeeded') {
      return this.snapshot(record);
    }
    if (!record.operationId) {
      throw new RuntimeTaskControlError(
        'task.recover.no-operation',
        RUNTIME_OWNER,
        `task ${taskId.value} has no operation to recover`,
        record.nextStep,
      );
    }
    const operation = this.operations.get(record.operationId.value);
    const scope = this.scopes.get(record.operationId.value);
    if (!operation || !scope?.cycleId) {
      throw new RuntimeTaskControlError(
        'task.recover.scope-missing',
        RUNTIME_OWNER,
        `task ${taskId.value} has no recoverable operation scope`,
        record.nextStep,
      );
    }
    if (
      !record.allowedActions.includes('recover')
      && record.checkpoint?.recoveryOutcome !== 'recovery-hold-effect-unknown'
      && record.checkpoint?.recoveryOutcome !== 'recovery-auto-resumed'
    ) {
      throw new RuntimeTaskControlError(
        'task.recover.not-allowed',
        RUNTIME_OWNER,
        `task ${taskId.value} is not in a recoverable state (${record.state})`,
        record.nextStep,
      );
    }
    if (!this.options.effectLedgerFor) {
      throw new RuntimeTaskControlError(
        'task.recover.ledger-unbound',
        RUNTIME_OWNER,
        'effect ledger port is not bound for task recovery',
        'bind effectLedgerFor on RuntimeTaskCoordinator',
      );
    }

    const promise = (async (): Promise<RuntimeTaskSnapshot> => {
      try {
        const ledger = this.options.effectLedgerFor!(record.taskId, scope.cycleId!);
        const checkpointStore = this.options.checkpointStoreFor(record.taskId, scope.cycleId!);
        const entries = await ledger.readToolEffectLedgerEntries({ scope });
        const turnId =
          entries[0]?.entry.turnId
          ?? record.activeTurn?.admittedTurn.turnId
          ?? record.requestIdentity?.turnId
          ?? `turn:${operation.operationId.value}`;
        const recoveryStateRef = this.operationScopeEvidence(
          scope,
          `recovery/${operation.operationId.value}`,
        );
        let executionEpoch = record.executionEpoch ?? operation.executionEpoch;
        let currentSegment: RuntimeTaskProviderSettlementCapture | null = null;
        const cold = this.options.coldExecution;
        if (cold?.resolveColdExecutionResumeRequest && operation.allocation) {
          const request = await cold.resolveColdExecutionResumeRequest({ taskId, operationId: operation.operationId });
          const source = await cold.readColdExecutionSource({ allocation: operation.allocation, request });
          currentSegment = currentColdSegment(source);
          executionEpoch = source.segments.at(-1)?.binding.execution.executionEpoch
            ?? (source.initial.kind === 'captured' ? source.initial.body.binding.execution.executionEpoch : source.initial.binding.execution.executionEpoch);
        }
        const nativeSettlement = await this.options.nativeProviderSettlement?.read({
          taskId: record.taskId,
          scope,
          turnId,
          currentSegment,
        });
        const hasUnknownMutatingEffect = entries.some(
          ({ entry }) => entry.effectPolicy === 'mutating' && entry.state === 'dispatched-effect-unknown',
        );
        const operatorInterruptedSettlements: readonly ProviderSettleReceipt[] | undefined =
          this.options.nativeProviderSettlement !== undefined
          && nativeSettlement?.state !== 'verified'
          && currentSegment === null
          && !hasUnknownMutatingEffect
            ? [{
                providerRequestId: operation.operationId.value,
                state: 'stopped',
                verifiedBy: 'lease-process-exit-reconcile',
                verifiedAt: this.now().toISOString(),
              }]
            : undefined;
        // Once the native owner is bound, a caller supplied receipt cannot
        // override its unknown result. Only legacy coordinators without this
        // owner may use the explicit operator receipt path; when an interrupted
        // cold segment has zero un-reconciled mutating effects, explicit
        // operator recover confirms continuing past that interrupted request.
        const providerSettlements = this.options.nativeProviderSettlement === undefined
          ? options?.providerSettlements
          : nativeSettlement?.state === 'verified'
            ? nativeSettlement.receipts
            : operatorInterruptedSettlements ?? [];
        options?.assertBeforeRecoveryCommit?.();
        const decision = await reconcileHeldTurnEffectsForRecover({
          ledger,
          checkpointStore,
          ownerId: RUNTIME_OWNER,
          scope,
          turnId,
          directiveRevision: record.directiveRevision,
          executionEpoch,
          recoveryStateRef,
          providerSettlements,
          operatorNote: options?.operatorNote,
          ...(options?.assertBeforeRecoveryCommit === undefined
            ? {}
            : { assertBeforeWrite: options.assertBeforeRecoveryCommit }),
        });
        if (decision.checkpoint) {
          record.checkpoint = decision.checkpoint.checkpoint;
          record.checkpointSeq = decision.checkpoint.checkpoint.seq;
          const durableReceipt = await readDurableCheckpointReceipt(checkpointStore, decision.checkpoint);
          if (durableReceipt) {
            record.checkpointReceipt = durableReceipt;
          }
        }
        if (decision.outcome === 'recovery-auto-resumed') {
          options?.assertBeforeRecoveryCommit?.();
          record.state = 'waiting';
          record.currentState = '已对账安全副作用，自动恢复中';
          record.nextStep = '在同一业务 Turn 继续执行';
          await this.resumeInterruptedTaskTurn(
            record,
            operation,
            scope,
            operatorInterruptedSettlements,
            options?.assertBeforeRecoveryCommit,
          );
        } else if (decision.outcome === 'recovery-hold-effect-unknown') {
          record.state = 'blocked';
          record.running = false;
          record.stopping = false;
          record.currentState = '存在未确认的外部改动或中断请求，暂不能自动继续';
          record.nextStep = '确认外部变更结果后点击恢复继续，或先停止任务';
          record.allowedActions = ['recover', 'stop'];
        }
        return this.snapshot(record);
      } finally {
        record.recoveryPromise = undefined;
      }
    })();

    record.recoveryPromise = promise;
    return promise;
  }

  private async resumeInterruptedTaskTurn(
    record: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
    operatorInterruptedSettlements?: readonly ProviderSettleReceipt[],
    assertBeforeResume?: () => void,
  ): Promise<void> {
    if (record.running || record.releasePending) return;
    const cold = this.options.coldExecution;
    if (cold?.resolveColdExecutionResumeRequest) {
      const request = await cold.resolveColdExecutionResumeRequest({ taskId: record.taskId, operationId: operation.operationId });
      assertBeforeResume?.();
      await this.resumeColdExecutionInternal(
        record.taskId,
        operation.operationId,
        request,
        operatorInterruptedSettlements === undefined && assertBeforeResume === undefined
          ? undefined
          : {
              settlements: operatorInterruptedSettlements ?? [],
              ...(assertBeforeResume === undefined ? {} : { assertBeforeAdmit: assertBeforeResume }),
            },
      );
      return;
    }
    const allocation: RuntimeExecutionAllocation = operation.allocation ?? {
      taskId: record.taskId,
      operationId: operation.operationId,
      scope,
      runtimeId: this.runtimeId(operation.operationId),
      assignmentId: `assignment-${operation.operationId.value}`,
      executionEpoch: record.executionEpoch ?? operation.executionEpoch,
      inputRevision: 1,
      directiveRevision: record.directiveRevision,
      inputRefs: [`operation://${operation.operationId.value}/input/${record.directiveRevision}`],
      ownerId: RUNTIME_OWNER,
      orchestrated: operation.orchestrated,
    };
    operation.allocation = allocation;
    record.allocation = allocation;
    record.release = { state: 'prepared' };
    record.stopping = false;
    record.error = undefined;
    record.allowedActions = ['stop'];
    void this.releaseExecution(record.taskId, operation.operationId).catch(() => {});
  }

  private createProviderExecutionAgent(
    execute: ExecutionAgentPort['execute'],
  ): ExecutionAgentPort {
    return {
      roleId: 'humanagent.ui-runtime.provider-execution',
      createInstance: (create) => ({ incarnation: create.incarnation, execute, dispose: async () => {} }),
      execute,
    };
  }

  /** Runtime owns the same actual lifecycle and resource transfer for cold resumes. */
  private coldLifecycle(): ColdExecutionLifecycleBinding {
    return {
      assemblyFor: (record, operation, scope) => this.coldAssemblyFor(record, operation, scope),
      releaseToLifecycle: (record, operation, prepared) => this.releaseColdToLifecycle(record, operation, prepared),
    };
  }

  /**
   * Reuses the retained assembly when it exists; otherwise builds one through
   * the same real factory and shared provider-execution executor. It never
   * mints a second pool or a hollow executor.
   */
  private coldAssemblyFor(record: TaskRecord, operation: OperationRecord, scope: ScopeRef): RuntimeTaskAssembly {
    if (record.taskAssembly) return record.taskAssembly;
    if (!this.options.createTaskAssembly) {
      throw new RuntimeTaskControlError(
        'orchestration.unavailable',
        RUNTIME_OWNER,
        'cold execution resume requires the task assembly factory',
        'bind execution, review, and merge orchestration ports before resuming',
      );
    }
    const assembly = this.options.createTaskAssembly({
      task: this.currentTaskFor(record),
      scope,
      checkpointJournal: this.options.checkpointStoreFor(record.taskId, scope.cycleId!),
      // The cold module acquires the retained instance from this assembly, and
      // the retained-handle dispatch executes through that acquired handle. So
      // the shared executor here is the real resumed-attempt driver, not a
      // hollow placeholder.
      executionAgent: this.createProviderExecutionAgent(
        (input) => this.executeResumedProviderAttempt(record, operation, scope, input),
      ),
      maxAttempts: 2,
    });
    record.taskAssembly = assembly;
    return assembly;
  }

  private releaseColdToLifecycle(
    record: TaskRecord,
    operation: OperationRecord,
    prepared: PreparedColdExecution,
  ): Promise<RuntimeExecutionRelease> {
    return prepared.kind === 'generation-ready'
      ? this.runResumedGeneration(record, operation, prepared)
      : this.finishColdBoundary(record, operation, prepared);
  }

  private coldScopeFor(operation: OperationRecord): ScopeRef {
    const scope = operation.allocation?.scope ?? this.scopes.get(operation.operationId.value);
    if (!scope) {
      throw new RuntimeTaskControlError(
        'operation.scope.missing',
        RUNTIME_OWNER,
        'cold resume has no retained execution scope',
        'resolve the exact retained operation allocation before resuming',
      );
    }
    this.scopes.set(operation.operationId.value, scope);
    return scope;
  }

  /**
   * Generation branch. It reuses the already-acquired handle/lease/incarnation
   * and the original business assignment, dispatches through the retained-handle
   * manager entry (no second acquire, no new assignment, no retry begin), then
   * runs the same canonical turn tail as the normal lane. The acquired lease is
   * released exactly once here, whatever the outcome.
   */
  private async runResumedGeneration(
    record: TaskRecord,
    operation: OperationRecord,
    prepared: Extract<PreparedColdExecution, { kind: 'generation-ready' }>,
  ): Promise<RuntimeExecutionRelease> {
    const scope = this.coldScopeFor(operation);
    const assembly = prepared.assembly;
    record.taskAssembly = assembly;
    // The prepared successor segment is the actual physical execution this
    // generation runs under. Adopt its epoch on the task projection before any
    // release action; the operation, allocation and journal event identity keep
    // their original business epoch.
    record.executionEpoch = prepared.segment.binding.execution.executionEpoch;
    // Bind the real resumed driver before dispatch: the retained handle the
    // cold module already acquired executes through the assembly's shared
    // executor, which resolves the driver from this record instead of a second
    // acquire or a stale placeholder.
    record.driver = prepared.driver;
    record.executionReady = new Promise<boolean>((resolve) => { record.resolveExecutionReady = resolve; });
    this.bindChildCallManager(prepared.driver, assembly, record, operation, scope);
    const assignment = prepared.source.assignment;
    const stageNodeId = `stage-${operation.operationId.value}`;
    record.stopping = false;
    record.postCommitRecoveryPending = false;
    record.error = undefined;
    record.allowedActions = ['stop'];
    record.currentNode = RUNTIME_NODE_MARKERS.orchestrationPlan;
    record.nextStep = '编排执行、审查并合并';
    this.markExecutionReleased(record, operation);
    let failure: unknown;
    try {
      assembly.orchestration.planStage({ nodeId: stageNodeId, taskId: record.taskId });
      const dispatchInput: DispatchInput = {
        stageNodeId,
        assignment,
        agentId: 'humanagent.provider-execution',
        scope,
        reviewKinds: ['quality'],
      };
      const dispatched = await assembly.orchestration.dispatchAcquired(dispatchInput, prepared.acquired);
      // C3 accepts the completed review receipts on the retained turn before
      // the native close. Late reviews that land after the close stay the first
      // error; the frozen closure is never rewritten to claim completion.
      await prepared.driver.standardTurn.acceptReviews(dispatched.reviewCommitRefs ?? []);
      if (record.stopping || record.postCommitRecoveryPending || record.state === 'stopped') {
        return { state: 'released' };
      }
      if (dispatched.status !== 'merged' && dispatched.status !== 'succeeded') {
        const problem = dispatched.issue;
        throw new RuntimeTaskControlError(
          'orchestration.dispatch.failed',
          problem?.ownerId ?? RUNTIME_OWNER,
          problem?.reason ?? `resumed orchestration dispatch ended as ${dispatched.status}`,
          problem ? `${problem.nextAction.kind}${problem.nextAction.ref ? `:${problem.nextAction.ref}` : ''}` : 'inspect orchestration assignment',
        );
      }
      record.running = false;
      record.currentState = '收拢中';
      record.nextStep = '等待 checkpoint';
      record.allowedActions = [];
      await this.completeStandardTurn({
        record,
        operation,
        scope,
        standardTurn: prepared.driver.standardTurn,
        expectedExecutionEpoch: prepared.acquired.lease.executionEpoch,
        closeOwned: async () => {
          const closure = record.resumedClosure;
          if (!closure) {
            throw new RuntimeTaskControlError('turn.closure.missing', RUNTIME_OWNER,
              'cold resume settled without a provider closure to close',
              'inspect the resumed provider execution');
          }
          const close = await this.closeForExecution(operation.operationId, prepared.driver, closure.evidenceRefs);
          if (close.state !== 'closed') {
            throw new RuntimeTaskControlError('provider.close.failed', close.ownerId ?? RUNTIME_OWNER,
              `provider close is ${close.state}`, toNextActionText(close.nextAction) ?? 'inspect provider close evidence');
          }
        },
      });
      return { state: 'released' };
    } catch (error) {
      failure = error;
      record.resolveExecutionReady?.(false);
      record.resolveExecutionReady = undefined;
      if (!record.postCommitRecoveryPending && record.state !== 'stopped') {
        const primaryError: MutableRuntimeTaskError | undefined = record.error;
        const effectiveError: MutableRuntimeTaskError = primaryError ?? errorFromUnknown(error);
        const attachCleanupError = (cleanupError: unknown) => {
          const cleanup = errorFromUnknown(cleanupError);
          if (cleanup.code === effectiveError.code && cleanup.message === effectiveError.message) return;
          effectiveError.cleanupError = cleanup;
        };
        if (primaryError !== undefined) attachCleanupError(error);
        record.error = effectiveError;
        record.running = false;
        record.state = 'blocked';
        record.currentState = '执行中断，等待恢复';
        record.nextStep = effectiveError.nextAction;
        record.allowedActions = ['recover', 'stop'];
        let closedProviderEvidenceRefs: readonly EvidenceRef[] = [];
        this.activeExecutions.delete(operation.operationId.value);
        if (!record.stopping) {
          try {
            // Each cold-resumed generation owns its own driver binding and
            // failed-turn capture; unrelated active executions must not suppress it.
            const close = await prepared.driver.close();
            if (close.state !== 'closed') {
              attachCleanupError(new RuntimeTaskControlError(
                'provider.close.failed',
                close.ownerId ?? RUNTIME_OWNER,
                `provider close is ${close.state}`,
                toNextActionText(close.nextAction) ?? 'inspect provider close evidence',
              ));
            } else {
              closedProviderEvidenceRefs = close.evidenceRefs;
            }
          } catch (cleanupError) {
            attachCleanupError(cleanupError);
          }
        }
        await this.tryPersistCurrentState(
          record,
          `turn-pending:${record.taskId.value}:${operation.operationId.value}:${effectiveError.code}`,
          scope,
        );
        this.pushEvent(record, operation, 'provider.error', 'blocked', effectiveError.message,
          [], effectiveError.ownerId, effectiveError.retryable, effectiveError.nextAction, { error: effectiveError });
        this.pushEvent(record, operation, 'execution.terminal', 'blocked', effectiveError.message,
          closedProviderEvidenceRefs, effectiveError.ownerId, effectiveError.retryable, effectiveError.nextAction, { error: effectiveError }, 'final');
      } else {
        this.activeExecutions.delete(operation.operationId.value);
      }
      throw error;
    } finally {
      try {
        await this.releaseColdLease(prepared, scope);
      } catch (cleanup) {
        if (failure !== undefined) {
          throw new AggregateError([failure, cleanup],
            'cold generation failed and its retained lease release also failed');
        }
        throw cleanup;
      }
    }
  }

  /**
   * Boundary branch. The historical boundary retains its exact physical
   * binding; only the real `finishBoundary` completes the remaining retained
   * phases, then the same canonical tail aligns and applies acceptance. No new
   * execution generation, driver, start/observe/settle is created.
   */
  private async finishColdBoundary(
    record: TaskRecord,
    operation: OperationRecord,
    prepared: Extract<PreparedColdExecution, { kind: 'exact-pending-boundary' | 'committed-close-alignment' }>,
  ): Promise<RuntimeExecutionRelease> {
    const scope = this.coldScopeFor(operation);
    // The retained boundary keeps its historical physical epoch. Report that
    // exact epoch instead of the original allocation epoch.
    record.executionEpoch = prepared.execution.executionEpoch;
    record.running = false;
    record.currentState = '收拢中';
    record.nextStep = '等待 checkpoint';
    record.allowedActions = [];
    record.coldBoundaryPending = true;
    try {
      await prepared.finishBoundary();
      await this.completeStandardTurn({
        record,
        operation,
        scope,
        standardTurn: prepared.standardTurn,
        expectedExecutionEpoch: prepared.execution.executionEpoch,
        // `finishBoundary` already completed the once-owned native/Provider close.
        closeOwned: async () => {},
      });
      return { state: 'released' };
    } catch (error) {
      if (!record.postCommitRecoveryPending && record.state !== 'stopped') {
        const boundaryError = errorFromUnknown(error);
        record.error = boundaryError;
        record.running = false;
        record.state = 'blocked';
        record.currentState = '执行中断，等待恢复';
        record.nextStep = boundaryError.nextAction;
        record.allowedActions = ['recover', 'stop'];
      }
      throw error;
    } finally {
      record.coldBoundaryPending = false;
    }
  }

  /**
   * The retained handle executes through the assembly's shared executor. It
   * binds the real resumed driver (installed by the generation lane before
   * dispatch) and runs the same provider attempt body as the normal lane, so
   * the physical report, checkpoint and context all use the real new binding.
   */
  private async executeResumedProviderAttempt(
    record: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
    input: Parameters<ExecutionAgentPort['execute']>[0],
  ): Promise<WorkResult> {
    const driver = record.driver;
    if (!driver) {
      throw new RuntimeTaskControlError(
        'execution.cold.driver.missing',
        RUNTIME_OWNER,
        'cold resume reached its retained handle without the resumed driver binding',
        'resume through the coordinator so the retained handle drives the execution',
      );
    }
    const lease = input.lease;
    const checkpointBoundary = new ContextCheckpointBoundary(
      this.options.checkpointStoreFor(record.taskId, scope.cycleId!),
      this.now,
    );
    record.checkpointBoundary = checkpointBoundary;
    const composition = new HarnessExecutionComposition({
      driver,
      runtimeId: lease.runtimeId,
      taskId: record.taskId,
      assignmentId: input.assignment.assignmentId,
      operationId: operation.operationId,
      executionEpoch: lease.executionEpoch,
      scope,
      checkpointBoundary,
      now: this.now,
      hookRegistry: this.options.hookRegistry,
    });
    record.composition = composition;
    record.driver = driver;
    record.runtime = composition.runtime;
    const outputRef = `operation://${operation.operationId.value}/output`;
    const attempt = await this.executePreparedProviderAttempt(
      record,
      operation,
      scope,
      operation.input,
      outputRef,
      input,
      this.providerAttemptReport(input, input.assignment.attempt, lease.executionEpoch),
      composition,
      composition.runtime,
      (ready) => {
        record.resolveExecutionReady?.(ready);
        record.resolveExecutionReady = undefined;
      },
    );
    record.resumedClosure = attempt.closure;
    return attempt.result;
  }

  /** Owned lease release runs exactly once at the cold endpoint. */
  private async releaseColdLease(
    prepared: Extract<PreparedColdExecution, { kind: 'generation-ready' }>,
    scope: ScopeRef,
  ): Promise<void> {
    const released = await prepared.assembly.runtimePool.release(prepared.acquired.lease, { scope });
    if (released.status === 'blocked') {
      throw new RuntimeTaskControlError(released.issue.code, released.issue.ownerId,
        released.issue.reason, released.issue.nextAction.kind);
    }
  }

  /**
   * The canonical turn tail shared by the normal executed lane and a cold
   * resumed lane. It adopts the real closing checkpoint (never a generic
   * business checkpoint), closes the once-owned Provider, aligns the retained
   * turn, applies acceptance/disposition, and admits the next standard turn only
   * when the retained turn advances.
   */
  private async completeStandardTurn(input: {
    readonly record: TaskRecord;
    readonly operation: OperationRecord;
    readonly scope: ScopeRef;
    readonly standardTurn: NonNullable<RuntimeExecutionDriver['standardTurn']>;
    readonly expectedExecutionEpoch: number;
    readonly closeOwned: () => Promise<void>;
    readonly commitStandardDelivery?: boolean;
  }): Promise<AdvanceTurnResult> {
    const { record, operation, scope, standardTurn } = input;
    const previousCheckpoint = record.checkpoint ?? null;
    const committed = await standardTurn.readCheckpoint();
    if (committed.checkpoint.scope.operationId?.value !== operation.operationId.value
      || committed.checkpoint.executionEpoch !== input.expectedExecutionEpoch) {
      throw new RuntimeTaskControlError('turn.checkpoint.conflict', RUNTIME_OWNER,
        'canonical closing checkpoint belongs to another execution', 'resolve the exact turn checkpoint');
    }
    const checkpointReceipt = await readDurableCheckpointReceipt(
      this.options.checkpointStoreFor(record.taskId, scope.cycleId!),
      committed,
    );
    record.checkpoint = committed.checkpoint;
    record.checkpointSeq = committed.checkpoint.seq;
    record.checkpointReceipt = checkpointReceipt ?? undefined;
    this.pushEvent(record, operation, 'checkpoint.committed', committed.checkpoint.outcome,
      committed.checkpoint.summary, committed.checkpoint.evidenceRefs);
    await input.closeOwned();
    await this.options.checkpointBoundary?.publish({
      checkpoint: committed.checkpoint,
      previous: previousCheckpoint,
      recordDigest: committed.commitRef.recordDigest,
    });
    // The closed-turn Planner is a real lifecycle owner inside align(). Publish
    // its two observed boundaries on the same operation. These are UI steps
    // derived from the actual call, never a second control fact.
    this.publishTaskStep(record.taskId, {
      state: 'planner.aligning',
      summary: '执行完成，正在核对结果',
    });
    const advance = await standardTurn.align();
    this.publishTaskStep(record.taskId, {
      state: 'planner.aligned',
      summary: advance.decision === undefined
        ? `结果核对完成：${advance.state}`
        : `结果核对完成：${advance.state}/${advance.decision}`,
    });
    // The direct native lane owns its public result through the typed accepted
    // delivery. Commit and read it back through the same public-output owner
    // before the turn is accepted as succeeded, so a drain/empty turn can never
    // finish as a success with no delivered body. The orchestrated lane keeps
    // its existing WorkResult delivery binding (`bindAssignmentDelivery`).
    if ((input.commitStandardDelivery === true || !operation.orchestrated) && advance.state === 'terminal' && advance.decision === 'complete') {
      await this.commitStandardTurnDelivery(record, operation, scope, standardTurn,
        input.expectedExecutionEpoch);
    }
    record.advancingTurn = advance.state === 'advancing';
    let terminal: RuntimeTaskEvent | undefined;
    try {
      terminal = await this.applyStandardTurnAdvance(record, operation, scope, advance);
      if (advance.state === 'advancing') await this.startNextStandardTurn(record, operation, advance);
    } finally {
      record.advancingTurn = false;
      // The old operation stays final in the Journal. Notify live consumers
      // after the successor allocation/release exists so they can follow it.
      if (advance.state === 'advancing' && terminal) {
        this.listeners.emit(operation.operationId.value, terminal);
        this.listeners.emit(`task:${record.taskId.value}`, terminal);
      }
    }
    return advance;
  }

  /**
   * Accepts the delivery of a terminal `complete` native turn.
   *
   * A refs-only accepted end (no declared `deliveryText`) must bind its real
   * material bundle to the retained assignment through the existing
   * assignment-level binder: the bundle is non-empty and its business-turn
   * identity, artifact refs, digests, bodies and evidence all agree with the
   * original readback assignment. That binding is the whole delivery gate, so
   * the turn completes without synthesizing any public text.
   *
   * When the accepted end does declare a `deliveryText`, the exact accepted
   * text is published through the canonical public-output owner: the reader
   * exposes exactly one text material bound to this operation/epoch, the
   * immutable body equals the accepted text, and the committed publication
   * reads the exact text back. Only after that does the caller accept
   * succeeded/final. Any failure stops the turn with a specific typed error; it
   * never downgrades to a drain/summary fallback.
   */
  private async commitStandardTurnDelivery(
    record: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
    standardTurn: NonNullable<RuntimeExecutionDriver['standardTurn']>,
    expectedExecutionEpoch: number,
  ): Promise<void> {
    if (standardTurn.readDelivery === undefined) {
      throw new RuntimeTaskControlError('standard-turn-delivery.unavailable', RUNTIME_OWNER,
        'the native standard turn exposes no readDelivery capability to publish its exact body',
        'assemble the runtime delivery reader before accepting a terminal complete turn');
    }
    const readback = await standardTurn.readDelivery();
    // The only public text is `summary.result.text` of a completed end. An
    // accepted end without that text is an asset-only delivery: bind its real
    // material bundle to the retained assignment through the existing
    // assignment-level binder; that binding is the whole gate and generates no
    // public text. The assignment is never rebuilt from the current epoch.
    let publicText: string | undefined;
    try {
      publicText = standardTurnEndPublicText(readback.acceptedEnd);
    } catch (error) {
      if (error instanceof Error && error.message === 'standard-turn-end.missing-public-deliverable') {
        publicText = undefined;
      } else {
        throw error;
      }
    }
    if (publicText === undefined) {
      if ((readback.acceptedEnd.deliveryRefs?.length ?? 0) === 0) {
        throw new RuntimeTaskControlError('standard-turn-end.missing-public-deliverable', RUNTIME_OWNER,
          'a completed turn carries no public result text and no non-text delivery asset',
          'continue the same turn and produce summary.result.text or a non-text delivery asset');
      }
      bindAssignmentDelivery({ assignment: readback.assignment, readback });
      return;
    }
    const textMaterials = readback.materials.filter((material) => material.kind === 'delivery-text');
    if (textMaterials.length !== 1) {
      throw new RuntimeTaskControlError('standard-turn-delivery.text-unresolved', RUNTIME_OWNER,
        `the accepted turn exposes ${textMaterials.length} text deliveries, expected exactly one`,
        'resolve the single accepted text delivery before accepting a terminal complete turn');
    }
    const material = textMaterials[0]!;
    if (material.kind !== 'delivery-text') {
      throw new RuntimeTaskControlError('standard-turn-delivery.text-unresolved', RUNTIME_OWNER,
        'the accepted turn delivery is not a text delivery',
        'resolve the accepted text delivery before accepting a terminal complete turn');
    }
    const endCall = material.acceptedEndCall.envelope.fact;
    if (endCall.kind !== 'tool-call'
      || material.acceptedEndCall.envelope.execution.executionEpoch !== expectedExecutionEpoch
      || material.acceptedEndCall.envelope.request.requestId.length === 0
      || canonicalJsonStringify(material.acceptedEndCall.envelope.scope) !== canonicalJsonStringify(scope)) {
      throw new RuntimeTaskControlError('standard-turn-delivery.source-conflict', RUNTIME_OWNER,
        'the accepted delivery source does not belong to the completing execution',
        'resolve the delivery bound to this exact operation and epoch');
    }
    const exactText = new TextDecoder('utf-8', { fatal: true }).decode(material.bytes);
    if (exactText !== publicText) {
      throw new RuntimeTaskControlError('standard-turn-delivery.text-mismatch', RUNTIME_OWNER,
        'the immutable delivery body does not equal the accepted result text',
        'resolve the immutable body bound to the accepted delivery text');
    }
    const storeFor = this.options.publicOutputStoreFor;
    if (storeFor === undefined) {
      throw new RuntimeTaskControlError('public-output.store-unbound', RUNTIME_OWNER,
        'the native standard turn exposes no canonical public-output store',
        'bind the canonical public-output store before accepting a terminal complete turn');
    }
    const cycleId = scope.cycleId;
    if (cycleId === undefined) {
      throw new RuntimeTaskControlError('public-output.cycle-missing', RUNTIME_OWNER,
        'the accepted delivery scope carries no cycle identity',
        'resolve the execution cycle before accepting a terminal complete turn');
    }
    const binding = this.publicOutputSelection(scope, expectedExecutionEpoch);
    const publicationId = `pub:${operation.operationId.value}:${readback.acceptedEnd.identity.turnId}`;
    const candidate: PublicOutputCandidate = {
      binding,
      sourceId: publicationId,
      text: exactText,
    };
    record.publicOutput = this.pendingPublicOutput(record.publicOutput);
    const committedText = await (async (): Promise<string> => {
      const store = storeFor(record.taskId, cycleId);
      const committed = await store.commitPublicOutput(candidate);
      const publication = await store.readPublicOutputs(binding);
      record.publicOutput = publication;
      const matches = publication.commits.filter((commit) => commit.ref.sourceId === candidate.sourceId);
      const match = matches[0];
      if (matches.length !== 1 || match === undefined
        || match.ref.commitId !== committed.commitId || match.text !== exactText) {
        throw new RuntimeTaskControlError('public-output.readback-mismatch', RUNTIME_OWNER,
          'the canonical public output did not read back exactly one committed delivery text for this turn',
          'inspect the canonical public-output journal for this binding');
      }
      return exactText;
    })().catch((error: unknown) => {
      record.publicOutput = this.unknownPublicOutput(record.publicOutput);
      if (error instanceof RuntimeTaskControlError) throw error;
      throw new RuntimeTaskControlError('public-output.commit-failed', RUNTIME_OWNER,
        error instanceof Error ? error.message : String(error),
        'inspect the canonical public-output journal and retry the same accepted delivery');
    });
    // The user-visible output is the exact committed delivery body, not the
    // Provider drain/summary process text.
    record.output = committedText;
  }

  /**
   * Recovers the retained standard turn of a task that already settled: it
   * closes the owned Provider, aligns the frozen turn and applies the
   * acceptance/disposition. It reuses the same canonical tail body.
   */
  async recoverStandardTurn(taskId: TaskId): Promise<AdvanceTurnResult> {
    const record = this.requireTask(taskId);
    const driver = record.driver;
    const operation = record.operationId ? this.operations.get(record.operationId.value) : undefined;
    const scope = operation ? this.scopes.get(operation.operationId.value) : undefined;
    if (!driver?.standardTurn || !operation || !scope || record.running || record.stopping) {
      throw new RuntimeTaskControlError('turn.recovery.unavailable', RUNTIME_OWNER,
        'no settled retained standard turn is available', 'resolve the actual turn owner before recovery');
    }
    return this.completeStandardTurn({
      record,
      operation,
      scope,
      standardTurn: driver.standardTurn,
      expectedExecutionEpoch: operation.executionEpoch,
      closeOwned: async () => {
        const close = await this.closeForExecution(operation.operationId, driver, []);
        if (close.state !== 'closed') {
          throw new RuntimeTaskControlError('provider.close.failed', close.ownerId ?? RUNTIME_OWNER,
            `provider close is ${close.state}`, toNextActionText(close.nextAction) ?? 'inspect provider close evidence');
        }
      },
    });
  }

  private async applyStandardTurnAdvance(record: TaskRecord, operation: OperationRecord, scope: ScopeRef,
    advance: AdvanceTurnResult): Promise<RuntimeTaskEvent> {
    if (!advance.admission || !advance.alignment || (advance.state !== 'advancing' && advance.state !== 'terminal')) {
      throw new RuntimeTaskControlError('turn.alignment.pending', RUNTIME_OWNER,
        advance.reason, 'recover alignment on the same logical turn');
    }
    const state = advance.state === 'advancing' ? 'waiting' : advance.decision === 'complete' ? 'succeeded' : 'failed';
    record.state = state;
    record.running = false;
    record.error = undefined;
    await this.persistCurrentState(record,
      `turn-aligned:${record.taskId.value}:${operation.operationId.value}:${advance.alignment.planRevisionId}`, scope);
    const terminal = this.pushEvent(record, operation, 'execution.terminal', state, advance.reason,
      record.checkpoint?.evidenceRefs ?? [], undefined, undefined, undefined, undefined, 'final', advance.state === 'advancing');
    this.finalize(record, state);
    if (advance.state === 'advancing') {
      record.advancingTurn = true;
      record.allowedActions = ['start'];
    }
    return terminal;
  }

  private async startNextStandardTurn(record: TaskRecord, operation: OperationRecord, advance: AdvanceTurnResult) {
    if (advance.state !== 'advancing' || !advance.admission || advance.decision !== 'continue') {
      throw new RuntimeTaskControlError('turn.advance.denied', RUNTIME_OWNER,
        'next turn has no durable continue admission', 'resolve the existing turn admission');
    }
    try {
      // The old execution's release/finally must finish before normal prepare
      // installs the next operation's pending release on this same Task record.
      this.startExecution(record.taskId, { prompt: operation.input, orchestrate: operation.orchestrated,
        ...(operation.allocation?.role === undefined ? {} : { role: operation.allocation.role }),
        ...(operation.allocation?.configuredAgentId === undefined ? {} : { configuredAgentId: operation.allocation.configuredAgentId }) });
    } catch (error) {
      record.error = errorFromUnknown(error);
      record.state = 'blocked';
      record.running = false;
      record.allowedActions = [];
      record.nextStep = record.error.nextAction;
      await this.tryPersistCurrentState(record,
        `turn-advance-pending:${record.taskId.value}:${operation.operationId.value}:${record.error.code}`, this.taskScopeFor(record));
    }
  }

  /**
   * Appends a confirmed `append`/`change` requirement as this task's next input
   * revision. `appendTaskRevision` (packages/runtime/src/admission) is the single
   * owner of the append-without-overwrite rule; this method only supplies the
   * task-scoped monotonic revision (the interaction's `inputRevision` is
   * per-interaction, not per-task) and retains its decision. Re-dispatching the
   * same confirmed requirement is idempotent and never appends a second copy.
   */
  appendTaskInput(taskId: TaskId, envelope: RequirementEnvelope): TaskUpdateDecision {
    const record = this.requireTask(taskId);
    if (envelope.taskRef?.value !== taskId.value) {
      throw new RuntimeTaskControlError(
        'task.input.ref-mismatch',
        RUNTIME_OWNER,
        'confirmed intent does not name this task',
        `resubmit the append against task ${taskId.value}`,
      );
    }
    const existing = record.inputRevisionState?.revisions.find(
      (revision) => revision.envelope.requirementId === envelope.requirementId,
    );
    if (existing) {
      return {
        status: 'updated',
        taskId,
        task: record.inputRevisionState!,
        revision: existing.inputRevision,
        ownerId: RUNTIME_OWNER,
        condition: 'task.input.appended',
        nextAction: { kind: 'continue', ref: 'task.input.dispatch' },
        reason: 'task input revision already appended',
      };
    }
    const previous = record.inputRevisionState?.revisions.at(-1);
    const inputRevision = (previous?.inputRevision ?? 0) + 1;
    const decision = appendTaskRevision({
      ...(record.inputRevisionState ? { task: record.inputRevisionState } : {}),
      envelope: { ...envelope, inputRevision },
      ownerId: RUNTIME_OWNER,
    });
    if (decision.status !== 'updated') {
      throw new RuntimeTaskControlError(
        decision.condition ?? 'task.input.blocked',
        decision.ownerId,
        decision.reason,
        `${decision.nextAction.kind}${decision.nextAction.ref ? `:${decision.nextAction.ref}` : ''}`,
      );
    }
    record.inputRevisionState = decision.task;
    record.updatedAt = this.now().toISOString();
    return decision;
  }

  /**
   * The oldest appended input revision that an execution cycle has not consumed
   * yet, or `undefined` when the task's input mailbox is drained. Independent
   * of the interaction-level `inputRevision`, this reflects the task's own
   * input sequence so FIFO order is preserved across multiple appends.
   */
  pendingTaskInput(taskId: TaskId): TaskRevision | undefined {
    const record = this.requireTask(taskId);
    const consumed = record.consumedInputRevision ?? 0;
    return record.inputRevisionState?.revisions.find((revision) => revision.inputRevision > consumed);
  }

  /**
   * Opens the one execution-time input request for this task. The caller
   * supplies the model-owned semantic fact (question/schema/reason/impact) and
   * the exact current execution identity; the Runtime owns the durable public
   * request identity and the monotonic expected answer revision. The task
   * settles into `waiting` with this exact request; it never keeps running
   * silently and never becomes a generic blocked state.
   */
  openTaskInputRequest(input: {
    readonly taskId: TaskId;
    readonly question: string;
    readonly requester?: TaskInputRequest['requester'];
    readonly schemaRef: string;
    readonly reason: string;
    readonly impact: string;
    readonly options?: readonly string[];
    readonly turnId: string;
    readonly operationId: OperationId;
    readonly executionEpoch: number;
    readonly expiresAt?: string;
  }): TaskInputRequest {
    const record = this.requireTask(input.taskId);
    if (record.inputRequest !== undefined) {
      throw new RuntimeTaskControlError(
        'task-input-request.already-open',
        RUNTIME_OWNER,
        `task ${input.taskId.value} already has an open input request`,
        `answer the open request ${record.inputRequest.requestId} first`,
      );
    }
    for (const field of ['question', 'schemaRef', 'reason', 'impact', 'turnId'] as const) {
      if (!input[field] || !input[field].trim()) {
        throw new RuntimeTaskControlError(
          'task-input-request.input-required',
          RUNTIME_OWNER,
          `task input request requires a non-empty ${field}`,
          `provide the exact ${field} for this execution-time request`,
        );
      }
    }
    if (!Number.isSafeInteger(input.executionEpoch) || input.executionEpoch < 1) {
      throw new RuntimeTaskControlError(
        'task-input-request.execution-epoch',
        RUNTIME_OWNER,
        'task input request requires the exact current execution epoch',
        'bind the request to the current execution identity',
      );
    }
    const expectedRevision = (record.inputRevisionState?.revisions.at(-1)?.inputRevision
      ?? record.consumedInputRevision
      ?? 0) + 1;
    const request: TaskInputRequest = {
      requestId: `ui-input-request-${input.taskId.value}-${input.turnId}`,
      taskId: record.taskId,
      schemaRef: input.schemaRef,
      reason: input.reason,
      impact: input.impact,
      question: input.question,
      ...(input.requester === undefined ? {} : { requester: { ...input.requester } }),
      ...(input.options === undefined ? {} : { options: [...input.options] }),
      turnId: input.turnId,
      operationId: input.operationId,
      executionEpoch: input.executionEpoch,
      expectedRevision,
      ...(input.expiresAt === undefined ? {} : { expiresAt: input.expiresAt }),
    };
    record.inputRequest = request;
    record.executionEpoch = input.executionEpoch;
    record.state = 'waiting';
    record.running = false;
    record.stopping = false;
    record.currentState = '等待补充信息';
    record.nextStep = '回答后继续同一任务';
    record.allowedActions = ['start'];
    record.updatedAt = this.now().toISOString();
    return request;
  }

  /** The one open input request of this task, or `undefined` when none. */
  pendingTaskInputRequest(taskId: TaskId): TaskInputRequest | undefined {
    const record = this.requireTask(taskId);
    return record.inputRequest === undefined ? undefined : record.inputRequest;
  }

  /**
   * Consumes the exact answer for this task's open input request.
   *
   * The answer is appended to the same task's monotonic input mailbox that the
   * next execution cycle consumes FIFO, the request is consumed exactly once,
   * and the continuation is the *next* execution cycle of the same task. A
   * foreign task, an unknown request id, an already-consumed request or a
   * stale expected revision is a typed error; it never starts a different
   * task, a new task or a second continuation.
   */
  async answerTaskInputRequest(input: {
    readonly taskId: TaskId;
    readonly requestId: string;
    readonly answer: string;
    readonly expectedRevision: number;
  }): Promise<{
    readonly taskId: TaskId;
    readonly inputRevision: number;
    readonly operationId: OperationId;
    readonly executionEpoch: number;
  }> {
    const record = this.requireTask(input.taskId);
    const pendingRequest = record.inputRequest;
    if (pendingRequest?.requestId === input.requestId && pendingRequest.expectedRevision === input.expectedRevision) {
      // The question can be visible while its operation is still closing.
      // A continuation must not replace this task's execution state during that close.
      const closing = this.operations.get(pendingRequest.operationId.value)?.executionCompletion;
      if (closing !== undefined) await closing;
    }
    const request = record.inputRequest;
    if (request === undefined || request.requestId !== input.requestId) {
      throw new RuntimeTaskControlError(
        'task-input-request.not-found',
        RUNTIME_OWNER,
        `task ${input.taskId.value} has no open input request ${input.requestId}`,
        'answer the exact open input request of this task',
      );
    }
    if (request.taskId.value !== record.taskId.value) {
      throw new RuntimeTaskControlError(
        'task-input-request.task-mismatch',
        RUNTIME_OWNER,
        'the open input request belongs to a different task',
        `answer the request through task ${request.taskId.value}`,
      );
    }
    if (request.expectedRevision !== input.expectedRevision) {
      throw new RuntimeTaskControlError(
        'task-input-request.stale-revision',
        RUNTIME_OWNER,
        `expected answer revision ${request.expectedRevision}, got ${input.expectedRevision}`,
        `resubmit the answer with expectedRevision ${request.expectedRevision}`,
      );
    }
    if (record.state !== 'waiting') {
      throw new RuntimeTaskControlError(
        'task-input-request.execution-not-settled',
        RUNTIME_OWNER,
        'the operation that asked for input did not finish closing',
        record.nextStep,
      );
    }
    const answer = input.answer.trim();
    if (!answer) {
      throw new RuntimeTaskControlError(
        'task-input-request.answer-required',
        RUNTIME_OWNER,
        'the task input answer cannot be empty',
        'provide the exact fact the question asked for',
      );
    }
    const inputRevision = request.expectedRevision;
    const envelope: RequirementEnvelope = {
      requirementId: `input-answer:${request.requestId}`,
      draftId: `input-answer-draft:${request.requestId}`,
      inputRevision,
      intent: 'append',
      taskRef: record.taskId,
      normalizedInput: answer,
      confirmedBy: 'human.user',
      confirmedAt: this.now().toISOString(),
      fifoSeq: inputRevision,
      payloadRef: `task-input-answer://${record.taskId.value}/${request.requestId}`,
    };
    const decision = appendTaskRevision({
      ...(record.inputRevisionState === undefined ? {} : { task: record.inputRevisionState }),
      envelope,
      ownerId: RUNTIME_OWNER,
    });
    if (decision.status !== 'updated') {
      throw new RuntimeTaskControlError(
        decision.condition ?? 'task-input-request.answer-blocked',
        decision.ownerId,
        decision.reason,
        `${decision.nextAction.kind}${decision.nextAction.ref ? `:${decision.nextAction.ref}` : ''}`,
      );
    }
    record.inputRevisionState = decision.task;
    record.inputRequest = undefined;
    record.consumedInputRequests = appendConsumedInputRequest(record.consumedInputRequests, {
      request,
      answer,
    });
    this.journal?.append({
      kind: 'task.input-answered',
      taskId: record.taskId,
      request: request,
      answer,
      answeredAt: this.now().toISOString(),
    });
    // The answer is consumed by the continuation cycle itself, so a second
    // answer or a queued append cannot replay the same revision.
    record.consumedInputRevision = inputRevision;
    const previousOperation = record.operationId === undefined
      ? undefined
      : this.operations.get(record.operationId.value);
    const previousAllocation = previousOperation?.allocation;
    const allocation = this.prepareExecution(record.taskId, {
      prompt: answer,
      orchestrate: previousOperation?.orchestrated === true,
      ...(previousAllocation?.role === undefined ? {} : { role: previousAllocation.role }),
      ...(previousAllocation?.configuredAgentId === undefined
        ? {} : { configuredAgentId: previousAllocation.configuredAgentId }),
    });
    await this.releaseExecution(record.taskId, allocation.operationId);
    return {
      taskId: record.taskId,
      inputRevision,
      operationId: allocation.operationId,
      executionEpoch: allocation.executionEpoch,
    };
  }

  consumeTaskInput(taskId: TaskId, inputRevision: number): void {
    const record = this.requireTask(taskId);
    if (inputRevision < (record.consumedInputRevision ?? 0)) return;
    record.consumedInputRevision = inputRevision;
  }

  exportTaskInputRevisions(): readonly {
    readonly taskId: TaskId;
    readonly state: TaskRevisionState;
    readonly consumedInputRevision?: number;
  }[] {
    return [...this.tasks.values()]
      .filter((record) => record.inputRevisionState !== undefined)
      .map((record) => ({
        taskId: record.taskId,
        state: record.inputRevisionState!,
        ...(record.consumedInputRevision === undefined ? {} : { consumedInputRevision: record.consumedInputRevision }),
      }));
  }

  restoreTaskInputRevisions(entries: readonly {
    readonly taskId: TaskId;
    readonly state: TaskRevisionState;
    readonly consumedInputRevision?: number;
  }[]): void {
    for (const entry of entries) {
      const record = this.tasks.get(entry.taskId.value);
      if (!record) continue;
      record.inputRevisionState = entry.state;
      if (entry.consumedInputRevision !== undefined) record.consumedInputRevision = entry.consumedInputRevision;
    }
  }

  async stop(taskId: TaskId): Promise<{ readonly state: string; readonly operationId?: string }> {
    return this.stopWithReason(taskId, 'operator-stop');
  }

  /**
   * The single standard stop control with the durable stop reason named by the
   * caller. An operator stop and a request-budget stop run this same
   * requestStop -> stopped checkpoint -> settle -> provider close path; a
   * budget stop never fabricates a different terminal mechanism.
   */
  private async stopWithReason(
    taskId: TaskId,
    stopReason: string,
    actorKind: 'human-operator' | 'harness-control' = 'human-operator',
  ): Promise<{ readonly state: string; readonly operationId?: string }> {
    const record = this.requireTask(taskId);
    const heldBlockedStopAllowed =
      !record.running
      && !record.stopping
      && record.state === 'blocked'
      && record.allowedActions.includes('stop')
      && record.checkpoint?.recoveryOutcome === 'recovery-hold-effect-unknown'
      && record.operationId !== undefined
      && record.executionEpoch !== undefined;
    if ((!record.running && record.release?.state !== 'prepared' && !heldBlockedStopAllowed) || record.stopping || !record.operationId || !record.executionEpoch) {
      throw new RuntimeTaskControlError('task.not.running', RUNTIME_OWNER, 'task has no running execution to stop', 'start an execution first');
    }
    if (heldBlockedStopAllowed) {
      return this.stopHeldBlockedTask(record, stopReason, actorKind);
    }
    const transientRetryWasActive = record.transientRetryCancel !== undefined;
    const stopControl = { reason: stopReason, actorKind } as const;
    if (transientRetryWasActive && record.operationId) {
      const operation = this.operations.get(record.operationId.value);
      const scope = this.scopes.get(record.operationId.value);
      if (operation && scope?.cycleId) {
        const failure = record.error ?? {
          code: 'stop.requested',
          ownerId: RUNTIME_OWNER,
          message: 'stop requested while retry backoff was active',
          retryable: false,
          nextAction: 'continue the persisted stop settlement',
        };
        const recovery = { failure, scope };
        this.persistTransientRetryStopSettlement(
          record,
          operation,
          recovery,
          'pending',
          ['stopped-checkpoint', 'inspection-stop-settlement', 'provider-close', 'stopped-terminal'],
          stopControl,
        );
        record.transientRetryStopRecovery = recovery;
      }
    }
    record.stopControl = stopControl;
    record.stopping = true;
    record.transientRetryCancel?.();
    if (transientRetryWasActive) {
      const completion = this.operations.get(record.operationId.value)?.executionCompletion;
      if (completion !== undefined) await completion;
      if (record.state === 'stopped') return { state: 'stopped', operationId: record.operationId.value };
      const failure = record.error;
      throw new RuntimeTaskControlError(
        failure?.code ?? 'stop.failed',
        failure?.ownerId ?? RUNTIME_OWNER,
        failure?.message ?? 'transient retry stop did not settle',
        failure?.cleanupError?.nextAction ?? failure?.nextAction ?? 'inspect the stopped retry checkpoint',
      );
    }
    if (record.release?.state === 'prepared' && !record.releasePending) {
      const state = await this.stopPreparedExecution(record, this.operations.get(record.operationId.value)!);
      return { state: state === 'pending' ? 'settling' : 'stopped', operationId: record.operationId.value };
    }
    const executionReady = await record.executionReady;
    if (!executionReady) {
      if (record.state === 'stopped') return { state: 'stopped', operationId: record.operationId.value };
      if (record.release?.state === 'prepared' && record.stopping) return { state: 'settling', operationId: record.operationId.value };
      throw new RuntimeTaskControlError('task.not.running', RUNTIME_OWNER, 'execution ended before stop control could start', 'start an execution first');
    }
    if (!record.running || !record.runtime || !record.driver || !record.composition || !record.operationId || !record.executionEpoch) {
      throw new RuntimeTaskControlError('task.not.running', RUNTIME_OWNER, 'execution ended before stop control could start', 'start an execution first');
    }
    const operation = this.operations.get(record.operationId.value);
    if (!operation) throw new RuntimeTaskControlError('operation.missing', RUNTIME_OWNER, 'running operation record is missing', 'start a new execution');
    // Recover the actual cycle id from the operation scope captured at start.
    const activeScope = this.scopes.get(record.operationId.value);
    if (!activeScope) throw new RuntimeTaskControlError('operation.scope.missing', RUNTIME_OWNER, 'running operation scope is missing', 'start a new execution');
    this.pushEvent(record, operation, 'execution.settling', 'settling', 'stop requested; settling', []);
    record.state = 'settling';
    record.currentState = '收拢中';
    record.nextStep = '等待 stopped checkpoint';
    record.allowedActions = [];

    const stopScope: ScopeRef = { ...activeScope };
    const recoveryStateRef: EvidenceRef = {
      evidenceId: id('evidence', `recovery-${record.operationId.value}`),
      kind: 'operation',
      source: RUNTIME_OWNER,
      locator: `operation/${record.operationId.value}/recovery`,
      scope: stopScope,
    };
    const command: RequestStopCommand = {
      source: 'control',
      command: 'steer.request-stop',
      actorKind,
      hasStopPermission: true,
      organId: this.options.organId,
      taskId,
      executionEpoch: record.executionEpoch,
      currentState: 'running',
      runtimeId: this.runtimeId(record.operationId),
    };
    try {
      const result = await executeStopControl({
        command,
        driver: record.driver,
        checkpointPort: record.composition.checkpointCommitPort(record.checkpoint ?? null),
        attentionPort: this.options.attentionPort,
        currentOrganId: this.options.organId,
        currentTaskId: taskId,
        currentEpoch: record.executionEpoch,
        operationId: record.operationId,
        scope: stopScope,
        cycleId: activeScope.cycleId!,
        ownerId: RUNTIME_OWNER,
        previousCheckpoint: record.checkpoint ?? null,
        checkpointSeq: record.checkpointSeq + 1,
        directiveRevision: record.directiveRevision,
        stopReason,
        recoveryStateRef,
        runtime: record.runtime,
      });
      if (result.state === 'stopped') {
        record.checkpoint = result.checkpoint;
        record.checkpointSeq = result.checkpoint.seq;
        record.checkpointReceipt = result.receipt;
        this.pushEvent(record, operation, 'checkpoint.committed', 'stopped', 'stopped checkpoint committed', result.checkpoint.evidenceRefs);
        await this.settleInspectionStopAfterCommit(record, operation, result.closure.evidenceRefs, 'regular');
        const close = await this.closeForExecution(operation.operationId, record.driver, result.closure.evidenceRefs);
        if (close.state !== 'closed') {
          throw new RuntimeTaskControlError('provider.close.failed', close.ownerId ?? RUNTIME_OWNER, `provider close is ${close.state}`, toNextActionText(close.nextAction) ?? 'inspect provider close evidence');
        }
        this.pushEvent(record, operation, 'execution.terminal', 'stopped', close.retained ? 'execution stopped; provider retained for active executions' : 'execution stopped; provider closed', [...result.closure.evidenceRefs, ...close.evidenceRefs], undefined, undefined, undefined, undefined, 'final');
        this.finalize(record, 'stopped');
        return { state: 'stopped', operationId: record.operationId.value };
      }
      this.pushEvent(record, operation, 'attention.opened', 'settling', 'stop is awaiting settlement', [], result.ownerId, true, toNextActionText(result.nextAction));
      record.state = 'settling';
      record.currentState = '停止待收拢';
      record.nextStep = toNextActionText(result.nextAction) ?? '重试 stop 收拢或检查错误 owner';
      record.allowedActions = ['retry-stop'];
      record.updatedAt = this.now().toISOString();
      return { state: 'settling', operationId: record.operationId.value };
    } catch (error) {
      if (error instanceof StopSettlementCommitError && error.checkpointCommitted && error.recovery) {
        await this.throwCommittedStopRecovery(record, operation, error, error.recovery);
      }
      const projection = errorFromUnknown(error);
      if (record.postCommitRecoveryPending) {
        // The stopped checkpoint is durable and the attached recovery error is
        // the task's control truth. Do not re-advertise stop for an I2-only
        // recovery obligation.
        throw error instanceof RuntimeTaskControlError
          ? error
          : new RuntimeTaskControlError('inspection.stop-settlement.failed', projection.ownerId, projection.message, projection.nextAction);
      }
      record.error = projection;
      this.pushEvent(record, operation, 'provider.error', 'failed', projection.message, [], projection.ownerId, projection.retryable, projection.nextAction);
      record.state = 'blocked';
      record.currentState = '停止失败，可重试收拢';
      record.nextStep = projection.nextAction;
      record.allowedActions = ['retry-stop'];
      record.updatedAt = this.now().toISOString();
      throw error instanceof RuntimeTaskControlError ? error : new RuntimeTaskControlError('stop.failed', projection.ownerId, projection.message, projection.nextAction);
    }
  }

  private async stopHeldBlockedTask(
    record: TaskRecord,
    stopReason: string,
    actorKind: 'human-operator' | 'harness-control',
  ): Promise<{ readonly state: string; readonly operationId?: string }> {
    const operationId = record.operationId!;
    const operation = this.operations.get(operationId.value);
    const previous = record.checkpoint ?? null;
    const scope = previous?.scope ?? this.scopes.get(operationId.value);
    const cycleId = previous?.cycleId ?? scope?.cycleId;
    if (!operation || !scope || !cycleId) {
      throw new RuntimeTaskControlError(
        'operation.scope.missing',
        RUNTIME_OWNER,
        'held task has no recoverable operation scope to stop',
        'start a new execution',
      );
    }
    const executionEpoch = previous?.executionEpoch ?? record.executionEpoch ?? operation.executionEpoch;
    const seq = Math.max(record.checkpointSeq, previous?.seq ?? 0) + 1;
    const recoveryStateRef: EvidenceRef = {
      evidenceId: id('evidence', `recovery-${operationId.value}`),
      kind: 'operation',
      source: RUNTIME_OWNER,
      locator: `operation/${operationId.value}/recovery`,
      scope,
    };
    const evidenceRefs = previous
      ? [...previous.evidenceRefs, recoveryStateRef]
      : [recoveryStateRef];
    const checkpoint: Checkpoint = {
      id: id('checkpoint', `checkpoint-${record.taskId.value}-${executionEpoch}-${seq}`),
      scope,
      cycleId,
      seq,
      previousCheckpointId: previous?.id ?? null,
      directiveRevision: record.directiveRevision,
      executionEpoch,
      outcome: 'stopped',
      summary: `held execution stopped: ${stopReason}`,
      recoveryStateRef,
      evidenceRefs,
      next: { kind: 'stop', ref: stopReason },
    };
    const store = this.options.checkpointStoreFor(record.taskId, cycleId);
    const boundary = record.checkpointBoundary ?? new ContextCheckpointBoundary(store, this.now);
    record.checkpointBoundary = boundary;
    record.stopControl = { reason: stopReason, actorKind };
    record.stopping = true;
    try {
      const committed = await boundary.commit(checkpoint, previous);
      await boundary.publish(committed, previous, this.options.checkpointBoundary);
      this.recordCommittedCheckpoint(record, committed, 'stopped');
      await this.settleInspectionStopAfterCommit(record, operation, committed.checkpoint.evidenceRefs, 'regular');
      record.error = undefined;
      record.postCommitRecoveryPending = false;
      this.pushEvent(
        record,
        operation,
        'execution.terminal',
        'stopped',
        'held execution stopped by operator',
        committed.checkpoint.evidenceRefs,
        undefined,
        undefined,
        undefined,
        undefined,
        'final',
      );
      this.finalize(record, 'stopped');
      return { state: 'stopped', operationId: operationId.value };
    } catch (error) {
      record.stopping = false;
      throw error;
    }
  }

  async retryStop(taskId: TaskId): Promise<{ readonly state: string; readonly operationId?: string }> {
    const record = this.requireTask(taskId);
    const transientRetryRecovery = record.transientRetryStopRecovery;
    if (transientRetryRecovery && record.operationId) {
      const operation = this.operations.get(record.operationId.value);
      if (!operation) throw new RuntimeTaskControlError('operation.recovery.missing', RUNTIME_OWNER, 'pending stop operation is missing', 'start a new execution');
      try {
        await this.recoverTransientRetryStopOnce(record, operation, transientRetryRecovery);
        return { state: 'stopped', operationId: operation.operationId.value };
      } catch {
        const primary = record.error!;
        throw new RuntimeTaskControlError(
          primary.code,
          primary.ownerId,
          primary.message,
          primary.cleanupError?.nextAction ?? primary.nextAction,
        );
      }
    }
    if (record.stopping && record.release?.state === 'prepared' && record.operationId) {
      const prepared = this.operations.get(record.operationId.value)!;
      const state = await this.stopPreparedExecution(record, prepared);
      return { state: state === 'pending' ? 'settling' : 'stopped', operationId: record.operationId.value };
    }
    if (!record.stopping || !record.operationId || !record.driver || !record.runtime || !record.composition || !record.executionEpoch) {
      throw new RuntimeTaskControlError('task.not.recoverable', RUNTIME_OWNER, 'task has no pending stop recovery', 'start an execution first');
    }
    const operation = this.operations.get(record.operationId.value);
    const activeScope = this.scopes.get(record.operationId.value);
    if (!operation || !activeScope?.cycleId) throw new RuntimeTaskControlError('operation.recovery.missing', RUNTIME_OWNER, 'pending stop operation is missing', 'start a new execution');
    const stopScope: ScopeRef = { ...activeScope };
    const recoveryStateRef: EvidenceRef = {
      evidenceId: id('evidence', `recovery-${record.operationId.value}`),
      kind: 'operation',
      source: RUNTIME_OWNER,
      locator: `operation/${record.operationId.value}/recovery`,
      scope: stopScope,
    };
    const runtimeState = record.runtime.snapshot().state;
    const stopRequestState = runtimeState === 'admitted' || runtimeState === 'running' || runtimeState === 'waiting' || runtimeState === 'blocked'
      ? runtimeState
      : 'blocked';
    // The stop owner is the single identity source: `retryStop` reuses the
    // reason and actor the original stop recorded. It never swaps an automatic
    // budget stop for an operator stop, or vice versa.
    const stopControl = record.stopControl ?? { reason: 'operator-stop', actorKind: 'human-operator' as const };
    const command: RequestStopCommand = {
      source: 'control',
      command: 'steer.request-stop',
      actorKind: stopControl.actorKind,
      hasStopPermission: true,
      organId: this.options.organId,
      taskId,
      executionEpoch: record.executionEpoch,
      currentState: stopRequestState,
      runtimeId: this.runtimeId(record.operationId),
    };
    try {
      const result = await executeStopControl({
        command,
        driver: record.driver,
        checkpointPort: record.composition.checkpointCommitPort(record.checkpoint ?? null),
        attentionPort: this.options.attentionPort,
        currentOrganId: this.options.organId,
        currentTaskId: taskId,
        currentEpoch: record.executionEpoch,
        operationId: record.operationId,
        scope: stopScope,
        cycleId: activeScope.cycleId,
        ownerId: RUNTIME_OWNER,
        previousCheckpoint: record.checkpoint ?? null,
        checkpointSeq: record.checkpointSeq + 1,
        directiveRevision: record.directiveRevision,
        stopReason: stopControl.reason,
        recoveryStateRef,
        runtime: record.runtime,
      });
      if (result.state === 'stopped') {
        record.checkpoint = result.checkpoint;
        record.checkpointSeq = result.checkpoint.seq;
        record.checkpointReceipt = result.receipt;
        this.pushEvent(record, operation, 'checkpoint.committed', 'stopped', 'stopped checkpoint committed', result.checkpoint.evidenceRefs);
        await this.settleInspectionStopAfterCommit(record, operation, result.closure.evidenceRefs, 'regular');
        const close = await this.closeForExecution(operation.operationId, record.driver, result.closure.evidenceRefs);
        if (close.state !== 'closed') {
          throw new RuntimeTaskControlError('provider.close.failed', close.ownerId ?? RUNTIME_OWNER, `provider close is ${close.state}`, toNextActionText(close.nextAction) ?? 'inspect provider close evidence');
        }
        this.pushEvent(record, operation, 'execution.terminal', 'stopped', close.retained ? 'execution stopped; provider retained for active executions' : 'execution stopped; provider closed', [...result.closure.evidenceRefs, ...close.evidenceRefs], undefined, undefined, undefined, undefined, 'final');
        this.finalize(record, 'stopped');
        return { state: 'stopped', operationId: record.operationId.value };
      }
      this.pushEvent(record, operation, 'attention.opened', 'settling', 'stop recovery is awaiting settlement', [], result.ownerId, true, toNextActionText(result.nextAction));
      record.state = 'settling';
      record.currentState = '停止待收拢';
      record.nextStep = toNextActionText(result.nextAction) ?? '重试 stop 收拢或检查错误 owner';
      record.allowedActions = ['retry-stop'];
      record.updatedAt = this.now().toISOString();
      return { state: 'settling', operationId: record.operationId.value };
    } catch (error) {
      if (error instanceof StopSettlementCommitError && error.checkpointCommitted && error.recovery) {
        await this.throwCommittedStopRecovery(record, operation, error, error.recovery);
      }
      const projection = errorFromUnknown(error);
      if (record.postCommitRecoveryPending) {
        throw error instanceof RuntimeTaskControlError
          ? error
          : new RuntimeTaskControlError('inspection.stop-settlement.failed', projection.ownerId, projection.message, projection.nextAction);
      }
      record.error = projection;
      this.pushEvent(record, operation, 'provider.error', 'failed', projection.message, [], projection.ownerId, projection.retryable, projection.nextAction);
      record.state = 'blocked';
      record.currentState = '停止失败，可重试收拢';
      record.nextStep = projection.nextAction;
      record.allowedActions = ['retry-stop'];
      record.updatedAt = this.now().toISOString();
      throw error instanceof RuntimeTaskControlError ? error : new RuntimeTaskControlError('stop.retry.failed', projection.ownerId, projection.message, projection.nextAction);
    }
  }

  eventsSince(operationId: OperationId, lastEventId?: string): readonly RuntimeTaskEvent[] {
    const operation = this.operations.get(operationId.value);
    if (!operation) throw new RuntimeTaskControlError('operation.not.found', RUNTIME_OWNER, 'unknown operation', 'start an execution first');
    if (!lastEventId) return operation.events;
    const index = operation.events.findIndex((event) => event.eventId === lastEventId);
    if (index === -1) return operation.events;
    return operation.events.slice(index + 1);
  }

  operationTask(operationId: OperationId): TaskId {
    const operation = this.operations.get(operationId.value);
    if (!operation) throw new RuntimeTaskControlError('operation.not.found', RUNTIME_OWNER, 'unknown operation', 'start an execution first');
    return operation.taskId;
  }

  subscribe(operationId: OperationId, listener: (event: RuntimeTaskEvent) => void): () => void {
    const operation = this.operations.get(operationId.value);
    if (!operation) throw new RuntimeTaskControlError('operation.not.found', RUNTIME_OWNER, 'unknown operation', 'start an execution first');
    return this.listeners.add(operationId.value, listener);
  }

  subscribeReplay(operationId: OperationId, lastEventId: string | undefined, listener: (event: RuntimeTaskEvent) => void): { readonly replay: readonly RuntimeTaskEvent[]; readonly unsubscribe: () => void } {
    const operation = this.operations.get(operationId.value);
    if (!operation) throw new RuntimeTaskControlError('operation.not.found', RUNTIME_OWNER, 'unknown operation', 'start an execution first');
    const index = lastEventId ? operation.events.findIndex((event) => event.eventId === lastEventId) : -1;
    const replay = index === -1 ? operation.events : operation.events.slice(index + 1);
    const unsubscribe = this.listeners.add(operationId.value, listener);
    return { replay, unsubscribe };
  }

  subscribeTaskReplay(
    taskId: TaskId,
    lastEventId: string | undefined,
    listener: (event: RuntimeTaskEvent) => void,
  ): { readonly replay: readonly RuntimeTaskEvent[]; readonly unsubscribe: () => void } {
    const record = this.tasks.get(taskId.value);
    const events = record?.events ?? [];
    const index = lastEventId ? events.findIndex((event) => event.eventId === lastEventId) : -1;
    const replay = index === -1 ? events : events.slice(index + 1);
    const unsubscribe = this.listeners.add(`task:${taskId.value}`, listener);
    return { replay: [...replay], unsubscribe };
  }

  /** Return the actual Task assembly pool for the independent closed-turn Planner. */
  closedTurnPlannerPool(taskId: TaskId): AgentRuntimePoolManager {
    const pool = this.taskAssembly(taskId).runtimePool;
    taskStepPublishers.set(pool, (input) => this.publishTaskStep(taskId, input));
    return pool;
  }

  /** Observe only an already-instantiated pool; GET never creates an assembly. */
  inspectTaskRuntimePool(taskId: TaskId): ReturnType<AgentRuntimePoolManager['inspect']> | undefined {
    return this.tasks.get(taskId.value)?.taskAssembly?.runtimePool.inspect();
  }

  readTaskCurrentActivityLocations(
    taskId: TaskId,
  ): readonly import('../observation/agent-activity.js').AgentActivityCurrentLocation[] {
    const record = this.tasks.get(taskId.value);
    if (!record?.running || record.release?.state !== 'released') return [];
    const locations: import('../observation/agent-activity.js').AgentActivityCurrentLocation[] = [];
    if (record.allocation && record.allocation.executionEpoch === record.executionEpoch) {
      locations.push({
        instance: { kind: 'native-execution', execution: {
          runtimeId: record.allocation.runtimeId,
          executionEpoch: record.allocation.executionEpoch,
        } },
        assignmentId: record.allocation.assignmentId,
        ...(record.activeTurn === undefined ? {} : { businessTurnId: record.activeTurn.admittedTurn.turnId }),
      });
    }
    for (const runtime of record.taskAssembly?.runtimePool.inspect().runtimes ?? []) {
      if (runtime.state === 'running' && runtime.incarnation?.taskId.value === taskId.value
        && runtime.incarnation.executionEpoch === record.executionEpoch) {
        locations.push({ instance: { kind: 'incarnation', incarnation: runtime.incarnation },
          assignmentId: runtime.incarnation.assignmentId });
      }
    }
    return locations;
  }

  taskAssembly(taskId: TaskId): RuntimeTaskAssembly {
    const assembly = this.requireTask(taskId).taskAssembly;
    if (!assembly) {
      throw new RuntimeTaskControlError(
        'task.assembly.missing',
        RUNTIME_OWNER,
        `task ${taskId.value} has no live orchestration assembly`,
        'start the task through a serve composition that binds orchestration ports',
      );
    }
    return assembly;
  }

  /** The durable active-turn id for a task, once the turn has been opened. */
  activeTurnId(taskId: TaskId): string | undefined {
    return this.tasks.get(taskId.value)?.activeTurn?.admittedTurn.turnId;
  }

  /**
   * Reads the Runtime-owned capture body for a task from durable facts only.
   * This never dispatches a child or replays a side effect.
   */
  activeTurnCapture(taskId: TaskId, pauseId: string): import('../../../contracts/src/index.js').ActiveTurnCaptureBody | undefined {
    const prepared = this.tasks.get(taskId.value)?.preparedCapture;
    return prepared?.body.cut.pauseId === pauseId ? prepared.body : undefined;
  }

  async prepareRecoveryCapture(taskId: TaskId, boundaryId: string, childRuntimeId?: string): Promise<PreparedRecoveryCapture> {
    const record = this.requireTask(taskId);
    if (childRuntimeId !== undefined) {
      const child = record.childTurns?.get(childRuntimeId);
      if (!child) throw new RuntimeActiveTurnError('active-turn.child.binding-missing', 'no native child capture owner matches this runtime');
      return child.capture.prepare(boundaryId);
    }
    if (!record.captureOwner) throw new RuntimeActiveTurnError('active-turn.capture.owner-missing', 'no native capture owner is assembled for this task');
    const prepared = await record.captureOwner.prepare(boundaryId);
    record.preparedCapture = prepared;
    return prepared;
  }

  attentionAudit(): { readonly published: readonly Attention[]; readonly resolved: readonly Attention[] } {
    return { published: this.publishedAttentions, resolved: this.resolvedAttentions };
  }

  private async publishRetryAttention(
    record: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
    issue: RetryCycleIssue,
  ): Promise<void> {
    const attention: Attention = {
      attentionId: `retry-cycle:${operation.operationId.value}:${issue.code}`,
      scope,
      severity: 'blocker',
      state: 'open',
      message: issue.reason,
      evidenceRefs: issue.evidenceRefs,
      ownerId: issue.ownerId,
      nextAction: issue.nextAction,
    };
    await publishRequiredAttention(this.options.attentionPort, attention);
    this.publishedAttentions.push(attention);
    record.error = {
      code: issue.code,
      ownerId: issue.ownerId,
      message: issue.reason,
      retryable: false,
      nextAction: toNextActionText(issue.nextAction) ?? 'recover retry cycle',
      evidenceRefs: issue.evidenceRefs,
    };
    record.nextStep = record.error.nextAction;
    this.pushEvent(
      record,
      operation,
      'attention.opened',
      'blocked',
      issue.reason,
      issue.evidenceRefs,
      issue.ownerId,
      false,
      record.error.nextAction,
      { error: record.error },
    );
  }

  private providerAttemptReport(input: Parameters<ExecutionAgentPort['execute']>[0], attempt: number, executionEpoch: number): {
    readonly taskId: import('../../../contracts/src/index.js').TaskId;
    readonly pipelineNodeId: string;
    readonly agentId: string;
    readonly assignmentId: string;
    readonly attempt: number;
    readonly executionEpoch: number;
    readonly inputRevision: number;
  } {
    return {
      taskId: input.assignment.taskId,
      pipelineNodeId: input.assignment.pipelineNodeId,
      agentId: input.agentId,
      assignmentId: input.assignment.assignmentId,
      attempt,
      executionEpoch,
      inputRevision: input.assignment.inputRevision,
    };
  }

  /**
   * Ends an attempt whose declared request budget is exhausted. The control
   * truth is a typed runtime error plus the standard stop control; the work
   * result only reports that the attempt was cancelled by that stop.
   */
  /**
   * Whether the budget observer still owns a budget stop for this attempt.
   * The check runs before any budget control fact is written. A lane that
   * observes its deadline after another stop (manual, failure cleanup) or
   * another operation/epoch took the task must exit without writing an error,
   * an `execution.settling` event, or issuing a second stop.
   */
  private budgetStopOwnedByAttempt(record: TaskRecord, operation: OperationRecord): boolean {
    if (!record.running || record.stopping || record.postCommitRecoveryPending) return false;
    if (record.state !== 'running' && record.state !== 'admitted') return false;
    if (record.operationId?.value !== operation.operationId.value) return false;
    if (record.executionEpoch !== operation.executionEpoch) return false;
    const runtime = record.runtime;
    if (runtime === undefined) return false;
    if (runtime.snapshot().state === 'stopped') return false;
    return runtime.canStartStopControl(operation.operationId);
  }

  private async stopExhaustedAttempt(
    record: TaskRecord,
    operation: OperationRecord,
    report: ReturnType<RuntimeTaskCoordinator['providerAttemptReport']>,
    input: Parameters<ExecutionAgentPort['execute']>[0],
    reason: string,
  ): Promise<{ readonly result: WorkResult; readonly closure?: AgentRuntimeClosure; readonly producedPaths: readonly string[] }> {
    const message = `request budget exceeded: ${reason}`;
    await this.beginRequestBudgetStop(record, operation, reason);
    return {
      producedPaths: [],
      result: {
        taskId: report.taskId,
        pipelineNodeId: report.pipelineNodeId,
        agentId: report.agentId,
        assignmentId: report.assignmentId,
        attempt: report.attempt,
        executionEpoch: input.assignment.executionEpoch,
        inputRevision: report.inputRevision,
        producedArtifactRefs: [],
        status: 'cancelled',
        summary: `provider execution stopped after ${message}`,
        outputRefs: [],
        evidenceRefs: [],
        nextAction: 'settle',
      },
    };
  }

  /**
   * The control facts of a request-budget stop: a typed runtime error plus the
   * durable settling event, then the standard stop control with the exact stop
   * reason. No payload is truncated and no protocol violation is invented.
   */
  private async beginRequestBudgetStop(
    record: TaskRecord,
    operation: OperationRecord,
    reason: string,
  ): Promise<void> {
    if (!this.budgetStopOwnedByAttempt(record, operation)) return;
    const message = `request budget exceeded: ${reason}`;
    record.error = {
      code: 'execution.request-budget.exceeded',
      ownerId: RUNTIME_OWNER,
      message,
      retryable: false,
      nextAction: 'inspect the unfinished provider request before starting another execution',
      evidenceRefs: [],
    };
    this.pushEvent(record, operation, 'execution.settling', 'settling',
      `${message}; driving the standard stop control`, [], RUNTIME_OWNER, false, record.error.nextAction,
      { error: record.error });
    await this.stopWithReason(record.taskId, 'request-budget-exceeded', 'harness-control');
  }

  private async executePreparedProviderAttempt(
    record: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
    prompt: string,
    outputRef: string,
    input: Parameters<ExecutionAgentPort['execute']>[0],
    report: ReturnType<RuntimeTaskCoordinator['providerAttemptReport']>,
    composition: RuntimeExecutionComposition,
    runtime: AgentRuntime,
    completeExecutionReady?: (ready: boolean) => void,
  ): Promise<{ readonly result: WorkResult & { readonly executorEvidence?: readonly ExecutorReviewEvidence[] }; readonly closure?: AgentRuntimeClosure; readonly producedPaths: readonly string[] }> {
    const coordinator = this;
    let producedOutput = '';
    const executorEvidence: ExecutorReviewEvidence[] = [];
    const acceptedProviderEvidenceRefs: EvidenceRef[] = [];
    let acceptedProviderEventCount = 0;
    let acceptedToolEventCount = 0;
    const producedPaths: string[] = [];
    await composition.start();
    await composition.submit(prompt);
    completeExecutionReady?.(true);
    if (record.stopping || record.postCommitRecoveryPending) {
      return {
        producedPaths: [],
        result: {
          taskId: report.taskId,
          pipelineNodeId: report.pipelineNodeId,
          agentId: report.agentId,
          assignmentId: report.assignmentId,
          attempt: report.attempt,
          executionEpoch: input.assignment.executionEpoch,
          inputRevision: report.inputRevision,
          producedArtifactRefs: [],
          status: 'cancelled',
          summary: 'provider execution was stopped before observation completed',
          outputRefs: [],
          evidenceRefs: [],
          nextAction: 'settle',
        },
      };
    }
    const observations = new BudgetedProviderObservations(
      composition.observe()[Symbol.asyncIterator](),
      { ...DEFAULT_UI_EXECUTION_EVENT_BUDGET, ...this.options.executionBudget },
      () => this.now().getTime(),
    );
    record.budgetObservation = observations;
    try {
      while (true) {
        const exhausted = observations.exhausted();
        if (exhausted !== undefined) {
          if (this.budgetStopOwnedByAttempt(record, operation)) {
            return await this.stopExhaustedAttempt(record, operation, report, input, exhausted);
          }
          break;
        }
        const step = await observations.next();
        if (step.kind === 'deadline') continue;
        if (step.step.done) break;
        const observation = step.step.value;
      if (record.postCommitRecoveryPending) {
        return {
          producedPaths: [],
          result: {
            taskId: report.taskId,
            pipelineNodeId: report.pipelineNodeId,
            agentId: report.agentId,
            assignmentId: report.assignmentId,
            attempt: report.attempt,
            executionEpoch: input.assignment.executionEpoch,
            inputRevision: report.inputRevision,
            producedArtifactRefs: [],
            status: 'blocked',
            summary: 'provider execution reached post-commit recovery',
            outputRefs: [],
            evidenceRefs: [],
            nextAction: 'attention',
            conditionRef: `operation://${operation.operationId.value}/recovery`,
          },
        };
      }
      if (!observation.accepted) {
        coordinator.pushEvent(record, operation, 'provider.error', 'stale', `late event rejected: ${observation.rejection.reason}`, [], RUNTIME_OWNER, false, 'ignore stale execution event');
        continue;
      }
      const event = observation.event as AgentEvent & { readonly providerEvent?: ProviderEvent };
      if (!event.providerEvent) continue;
      observations.note(event.providerEvent);
      acceptedProviderEventCount += 1;
      acceptedProviderEvidenceRefs.push(...event.providerEvent.evidenceRefs);
      if (event.providerEvent.kind === 'output' && event.providerEvent.summary) {
        producedOutput = `${producedOutput}${event.providerEvent.summary}`;
      }
      if (event.providerEvent.kind === 'tool') {
        acceptedToolEventCount += 1;
        executorEvidence.push({
          summary: providerEventSummary(event.providerEvent),
          evidenceRefs: [...event.providerEvent.evidenceRefs],
        });
        for (const producedPath of producedFilePaths(event.providerEvent.toolCall)) {
          if (!producedPaths.includes(producedPath)) producedPaths.push(producedPath);
        }
      }
      await coordinator.recordProviderEvent(record, operation, event.providerEvent);
      }
    } finally {
      if (record.budgetObservation === observations) record.budgetObservation = undefined;
      await observations.close();
    }
    if (record.postCommitRecoveryPending) {
      return {
        producedPaths: [],
        result: {
          taskId: report.taskId,
          pipelineNodeId: report.pipelineNodeId,
          agentId: report.agentId,
          assignmentId: report.assignmentId,
          attempt: report.attempt,
          executionEpoch: input.assignment.executionEpoch,
          inputRevision: report.inputRevision,
          producedArtifactRefs: [],
          status: 'blocked',
          summary: 'provider execution reached post-commit recovery',
          outputRefs: [],
          evidenceRefs: [],
          nextAction: 'attention',
          conditionRef: `operation://${operation.operationId.value}/recovery`,
        },
      };
    }
    if (runtime.snapshot().state === 'stopped' || record.stopping) {
      const closure = runtime.snapshot().closure;
      return {
        closure,
        producedPaths: [],
        result: {
          taskId: report.taskId,
          pipelineNodeId: report.pipelineNodeId,
          agentId: report.agentId,
          assignmentId: report.assignmentId,
          attempt: report.attempt,
          executionEpoch: input.assignment.executionEpoch,
          inputRevision: report.inputRevision,
          producedArtifactRefs: [],
          status: 'cancelled',
          summary: 'provider execution was stopped during observation',
          outputRefs: [],
          evidenceRefs: closure?.evidenceRefs ?? [],
          nextAction: 'settle',
        },
      };
    }
    coordinator.pushEvent(record, operation, 'execution.settling', 'settling', 'execution settling', []);
    record.state = 'settling';
    record.currentState = '收拢中';
    record.nextStep = '等待编排审查和 checkpoint';
    record.allowedActions = [];
    const closure = await composition.settle();
    const nativeDeliveryTurn = record.driver?.standardTurn;
    const deliveryBinding = closure.state === 'succeeded' && nativeDeliveryTurn !== undefined
      ? await this.bindNativeDelivery(input.assignment, nativeDeliveryTurn)
      : undefined;
    const presentedMeta = deliveryBinding !== undefined
      ? extractPresentedArtifactsFromMaterials(deliveryBinding.readback.materials)
      : undefined;
    const producedArtifacts = this.options.producedArtifacts !== undefined
      && (producedPaths.length > 0 || (presentedMeta?.artifacts.length ?? 0) > 0)
      ? await this.options.producedArtifacts.read({
          taskId: report.taskId,
          operationId: operation.operationId,
          executionEpoch: report.executionEpoch,
          paths: [...producedPaths],
          ...(presentedMeta && presentedMeta.artifacts.length > 0
            ? { presentedArtifacts: presentedMeta.artifacts }
            : {}),
        })
      : [];
    if (closure.state === 'succeeded') {
      executorEvidence.push({
        summary: `executor aggregate: observed ${acceptedProviderEventCount} provider event(s) (accepted observations only), ${acceptedToolEventCount} tool event(s); ${acceptedToolEventCount === 0 ? 'no tool execution was observed' : 'tool execution was observed'}; closure ${closure.state}; ${producedArtifacts.length} produced file readback(s)`,
        evidenceRefs: [...acceptedProviderEvidenceRefs, ...closure.evidenceRefs],
      });
    }
    const artifactBody = producedArtifactBody(producedOutput, producedArtifacts);
    const status: WorkResult['status'] = closure.state === 'succeeded'
      ? 'succeeded'
      : closure.state === 'waiting'
        ? 'incomplete'
        : closure.state === 'blocked'
          ? 'blocked'
          : closure.state === 'failed' || closure.state === 'unknown'
            ? 'failed'
            : 'cancelled';
    const nextAction: WorkResult['nextAction'] = closure.state === 'succeeded'
      ? 'review'
      : closure.state === 'waiting'
        ? 'wait'
        : closure.state === 'blocked' || closure.state === 'failed' || closure.state === 'unknown'
          ? 'attention'
          : 'settle';
    const workResult: WorkResult & {
      readonly executorEvidence?: readonly ExecutorReviewEvidence[];
      readonly reviewSubjectBodies?: readonly string[];
    } = {
      taskId: report.taskId,
      pipelineNodeId: report.pipelineNodeId,
      agentId: report.agentId,
      assignmentId: report.assignmentId,
      attempt: report.attempt,
      executionEpoch: input.assignment.executionEpoch,
      inputRevision: report.inputRevision,
      producedArtifactRefs: deliveryBinding !== undefined ? [...deliveryBinding.producedArtifactRefs] : [outputRef],
      producedArtifactBodies: deliveryBinding !== undefined
        ? [...deliveryBinding.producedArtifactBodies]
        : [artifactBody],
      ...(deliveryBinding !== undefined && presentedMeta && presentedMeta.entriesByMaterialIndex.size > 0
        ? {
            reviewSubjectBodies: composeBoundDeliveryBodies({
              materials: deliveryBinding.readback.materials,
              bodies: deliveryBinding.producedArtifactBodies,
              producedArtifacts,
              targetCount: input.assignment.targetRefs.length,
              presentEntriesByMaterial: presentedMeta.entriesByMaterialIndex,
            }),
          }
        : {}),
      executorEvidence,
      status,
      summary: `provider execution ${closure.state}`,
      outputRefs: deliveryBinding !== undefined ? [...deliveryBinding.outputRefs] : [outputRef],
      evidenceRefs: deliveryBinding !== undefined
        ? mergeDeliveryEvidence(deliveryBinding.evidenceRefs, closure.evidenceRefs)
        : closure.evidenceRefs,
      nextAction,
      ...(nextAction === 'wait'
        ? { conditionRef: closure.conditionRef ?? `operation://${operation.operationId.value}/waiting` }
        : {}),
      ...(status === 'failed'
        ? { failureRef: closure.failureRef ?? `operation://${operation.operationId.value}/failed` }
        : {}),
    };
    return { closure, result: workResult, producedPaths };
  }

  /**
   * Reads and binds the accepted standard-end delivery on a native retained
   * turn. The capability must exist; an absent reader stops the succeeded
   * result instead of reusing the operation output ref or drain body.
   */
  private async bindNativeDelivery(
    assignment: WorkAssignment,
    standardTurn: NonNullable<RuntimeExecutionDriver['standardTurn']>,
  ): Promise<StandardTurnDeliveryBinding> {
    if (standardTurn.readDelivery === undefined) {
      throw new RuntimeTaskControlError(
        'standard-turn-delivery.unavailable',
        RUNTIME_OWNER,
        'the native standard turn exposes no readDelivery capability',
        'assemble the runtime delivery reader before native result binding',
      );
    }
    const readback = await standardTurn.readDelivery();
    return bindAssignmentDelivery({ assignment, readback });
  }

  private readonly scopes = new Map<string, ScopeRef>();
  private readonly listeners = new OperationListeners();

  private operationScopeEvidence(scope: ScopeRef, locator: string): EvidenceRef {
    return {
      evidenceId: id('evidence', `active-turn-${activeTurnSlug(locator)}`),
      kind: 'operation',
      source: RUNTIME_OWNER,
      locator,
      scope,
    };
  }

  /**
   * Opens the Runtime-owned durable active turn at admission. The Runtime
   * producer derives every identity from the real assignment, scope and binding
   * snapshot. A missing permission snapshot stops the open; it is never
   * defaulted to a placeholder string.
   */
  private async openActiveTurn(
    record: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
  ): Promise<ActiveTurnContext | undefined> {
    if (!this.options.activeTurnJournal && !this.options.activeTurnJournalFor) return undefined;
    if (record.activeTurn?.admittedTurn.turnId === newActiveTurnId(operation.operationId.value)) return record.activeTurn;
    let snapshot = this.options.permissionSnapshot;
    if (this.options.permissionSnapshotFor) {
      const derived = await this.options.permissionSnapshotFor({
        taskId: record.taskId,
        principalOwner: this.options.principalOwner ?? '',
      });
      if (
        derived === undefined
        || derived.ownerRef.trim() === ''
        || derived.permissionRevision.trim() === ''
      ) {
        throw new RuntimeTaskControlError(
          'active-turn.permission-snapshot.invalid',
          RUNTIME_OWNER,
          'the derived permission snapshot is missing its owner or grant revision',
          'read the committed task grant before admitting an orchestrated execution',
        );
      }
      snapshot = {
        runtimeId: this.runtimeId(operation.operationId),
        executionEpoch: operation.executionEpoch,
        ownerRef: derived.ownerRef,
        permissionRevision: derived.permissionRevision,
      };
    }
    if (!snapshot) {
      throw new RuntimeTaskControlError(
        'active-turn.permission-snapshot.missing',
        'humanagent.runtime.binding',
        'no real Runtime permission/binding snapshot was assembled for this execution',
        'assemble the Runtime binding snapshot before admitting an orchestrated execution',
      );
    }
    if (!scope.cycleId) {
      throw new RuntimeTaskControlError(
        'active-turn.scope.incomplete',
        RUNTIME_OWNER,
        'active turn scope has no cycle identity',
        'start the execution through the standard operation/cycle owner',
      );
    }
    const assignment = this.buildWorkAssignment(record, operation, scope);
    const currentTurnRef = `active-turn://${operation.operationId.value}/binding`;
    const admittedTurn = produceAdmittedTurn({
      runtime: { ...snapshot, runtimeId: this.runtimeId(operation.operationId), executionEpoch: operation.executionEpoch },
      taskId: record.taskId,
      scope,
      assignment,
      directiveRevision: record.directiveRevision,
      turnId: newActiveTurnId(operation.operationId.value),
      currentTurnRef,
      admissionEvidence: [this.operationScopeEvidence(scope, `operation/${operation.operationId.value}/scope`)],
      recoveryStateRef: this.operationScopeEvidence(scope, `recovery/${operation.operationId.value}`),
    });
    const binding: import('../../../contracts/src/index.js').ActiveTurnBinding = {
      admittedTurn,
      assignment,
      execution: { runtimeId: this.runtimeId(operation.operationId), executionEpoch: operation.executionEpoch },
      scope,
    };
    const context = await ActiveTurnContext.open({
      journal: this.options.activeTurnJournalFor?.(binding) ?? this.options.activeTurnJournal!,
      binding,
      currentTurnRef,
    });
    record.activeTurn = context;
    delete record.childTurns;
    delete record.preparedCapture;
    record.assignment = assignment;
    if (this.options.initialInputStore) {
      const initialInput = await this.options.initialInputStore.store({
        binding,
        bytes: new TextEncoder().encode(record.originalInput ?? operation.input),
      });
      await context.registerInitialInput(initialInput);
      record.captureOwner = this.createRecoveryCaptureOwner(context);
    }
    return context;
  }

  private createRecoveryCaptureOwner(context: ActiveTurnContext): ActiveTurnRecoveryCapture {
    return new ActiveTurnRecoveryCapture(context, async () => {
        if (!this.options.recoveryReferencesFor) {
          throw new RuntimeActiveTurnError('active-turn.capture.references-missing', 'capture requires actual completion and recovery reference readers');
        }
        const references = await this.options.recoveryReferencesFor(context.activeBinding);
        const checkpointPath = [...new Set(context.childInvocations().flatMap((invocation) => [
          invocation.checkpointReceiptRef,
          ...(invocation.postReviewCheckpointRef ? [invocation.postReviewCheckpointRef] : []),
        ]))];
        const completionRefs = context.entries().flatMap((entry) => (
          'envelope' in entry && entry.envelope.fact.kind === 'tool-result'
            ? [{ requestId: entry.envelope.request.requestId, producerSeq: entry.envelope.producerSeq }]
            : []
        ));
        return { ...references, checkpointPath, completionRefs };
    }, this.now);
  }

  private buildWorkAssignment(
    record: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
  ): WorkAssignment {
    if (record.assignment) return record.assignment;
    const outputRef = `operation://${operation.operationId.value}/output`;
    return {
      assignmentId: `assignment-${operation.operationId.value}`,
      taskId: record.taskId,
      pipelineNodeId: `stage-${operation.operationId.value}`,
      attempt: 1,
      executionEpoch: operation.executionEpoch,
      inputRevision: record.directiveRevision,
      objective: operation.input,
      targetRefs: [outputRef],
      expectedOutputRefs: [outputRef],
      successCriteria: ['provider execution settles successfully'],
      failureCriteria: ['provider execution fails'],
      incompleteCriteria: ['provider execution requires waiting or recovery'],
      requiredCapabilities: ['provider.execution'],
      mergeGate: 'required',
    };
  }

  private createChildCallPort(
    record: TaskRecord,
    context: ActiveTurnContext,
    scope: ScopeRef,
  ): ChildCallPort {
    const coordinator = this;
    const store = this.options.checkpointStoreFor(record.taskId, scope.cycleId!);
    const operation = record.operationId === undefined ? undefined : this.operations.get(record.operationId.value);
    const pushLifecycleStep = (state: string, summary: string, childCallId?: string): void => {
      const canPushLive = operation !== undefined
        && record.executionEpoch === operation.executionEpoch
        && !operation.events.some((entry) => entry.kind === 'execution.terminal' && entry.terminalPhase === 'final');
      if (record.operationId === undefined || operation === undefined || !canPushLive) return;
      this.pushEvent(
        record,
        operation,
        'provider.model',
        state,
        summary,
        [this.operationScopeEvidence(scope, state)],
        STEP_OWNER,
        false,
        undefined,
        {
          turn: {
            turnId: context.admittedTurn.turnId,
            ...(childCallId === undefined ? {} : { requestId: childCallId }),
          },
        },
      );
    };
    return {
      async prepare(input: ChildCallPrepareInput): Promise<PreparedChildCall> {
        context.assertProductionOpen();
        const committed = await coordinator.commitChildCallCheckpoint(context, store, input);
        pushLifecycleStep('child.prepared',
          input.kind === 'execution'
            ? `child execution ${input.invocationId} prepared`
            : `child review ${input.invocationId} prepared`,
          input.invocationId);
        await context.openChildInvocation({
          invocationId: input.invocationId,
          childTurnId: input.invocationId,
          checkpointReceiptRef: committed.receipt.checkpointId.value,
          binding: input.kind === 'execution'
            ? { kind: 'execution', assignment: input.assignment }
            : { kind: 'review', assignment: input.assignment },
          ...(input.lease === undefined ? {} : { incarnation: input.lease.incarnation }),
        });
        return { invocationId: input.invocationId, checkpointReceiptRef: committed.receipt.checkpointId.value };
      },
      async recordReturn(input: ChildCallReturnInput): Promise<void> {
        const refinedDelivery = await coordinator.storeRefinedDelivery(context, input);
        pushLifecycleStep('child.returned',
          input.kind === 'execution'
            ? `child execution ${input.invocationId} returned`
            : `child review ${input.invocationId} returned`,
          input.invocationId);
        if (input.kind === 'execution') {
          await context.recordChildReturn({
            kind: 'execution',
            invocationId: input.invocationId,
            refinedDelivery,
            assignment: input.assignment,
            result: input.result,
          });
        } else {
          await context.recordChildReturn({
            kind: 'review',
            invocationId: input.invocationId,
            refinedDelivery,
            assignment: input.assignment,
            result: input.result,
          });
        }
      },
      async recordAdoption(input: ChildCallAdoptionInput): Promise<void> {
        context.assertProductionOpen();
        const delivery = context.entries().find((entry) => (
          !('envelope' in entry) && entry.invocationId === input.invocationId && entry.kind === input.kind
        ));
        if (!delivery || 'envelope' in delivery) {
          throw new RuntimeActiveTurnError(
            'active-turn.adoption.unreturned',
            `child invocation ${input.invocationId} has no durable refined delivery to adopt`,
          );
        }
        await context.recordChildAdoption(input.invocationId, delivery);
        pushLifecycleStep('child.adopted',
          input.kind === 'execution'
            ? `child execution ${input.invocationId} adopted`
            : `child review ${input.invocationId} adopted`,
          input.invocationId);
      },
      async recordReviewCheckpoint(input: ChildCallReviewCheckpointInput): Promise<ChildCallReviewCheckpointReceipt> {
        const committed = await coordinator.commitReviewResultCheckpoint(context, store, input);
        pushLifecycleStep('review.checkpointed',
          `child review ${input.invocationId} result checkpointed`,
          input.invocationId);
        await context.recordReviewCheckpoint(input.invocationId, committed.receipt.checkpointId.value);
        return { checkpointReceiptRef: committed.receipt.checkpointId.value };
      },
    };
  }

  private async commitChildCallCheckpoint(
    context: ActiveTurnContext,
    store: TaskCheckpointStore,
    input: ChildCallPrepareInput,
  ) {
    const latest = await recallCheckpoint(store, { ownerId: RUNTIME_OWNER, scope: context.scope() });
    const previous = latest?.checkpoint ?? null;
    const recoveryStateRef = this.operationScopeEvidence(context.scope(), `recovery/${input.invocationId}`);
    const checkpoint: Checkpoint = {
      id: id('checkpoint', `child-call-${activeTurnSlug(input.invocationId)}`),
      scope: context.scope(),
      cycleId: context.admittedTurn.cycleRef,
      seq: (previous?.seq ?? 0) + 1,
      previousCheckpointId: previous?.id ?? null,
      directiveRevision: context.admittedTurn.directiveRevision,
      executionEpoch: context.admittedTurn.executionEpoch,
      outcome: 'waiting',
      summary: `${input.kind} child call ${input.invocationId} dispatched after a durable recovery anchor`,
      recoveryStateRef,
      evidenceRefs: [
        this.operationScopeEvidence(context.scope(), `child-call/${input.invocationId}/intent`),
        this.operationScopeEvidence(context.scope(), `assignment/${input.assignment.assignmentId}`),
      ],
      next: { kind: 'wait', ref: `child-invocation:${input.invocationId}` },
    };
    return completeCheckpoint(store, {
      ownerId: RUNTIME_OWNER,
      context: {
        scope: context.scope(),
        cycleId: context.admittedTurn.cycleRef,
        executionEpoch: context.admittedTurn.executionEpoch,
        directiveRevision: context.admittedTurn.directiveRevision,
      },
      previous,
      checkpoint,
    });
  }

  private async commitReviewResultCheckpoint(
    context: ActiveTurnContext,
    store: TaskCheckpointStore,
    input: ChildCallReviewCheckpointInput,
  ) {
    const latest = await recallCheckpoint(store, { ownerId: RUNTIME_OWNER, scope: context.scope() });
    const previous = latest?.checkpoint ?? null;
    const recoveryStateRef = this.operationScopeEvidence(
      context.scope(),
      `recovery/${input.invocationId}/review-result`,
    );
    const checkpoint: Checkpoint = {
      id: id('checkpoint', `review-result-${activeTurnSlug(input.invocationId)}`),
      scope: context.scope(),
      cycleId: context.admittedTurn.cycleRef,
      seq: (previous?.seq ?? 0) + 1,
      previousCheckpointId: previous?.id ?? null,
      directiveRevision: context.admittedTurn.directiveRevision,
      executionEpoch: context.admittedTurn.executionEpoch,
      outcome: 'waiting',
      summary: `review result ${input.result.resultId} adopted for invocation ${input.invocationId}`,
      recoveryStateRef,
      evidenceRefs: [
        this.operationScopeEvidence(context.scope(), `review-result/${input.invocationId}/result`),
        this.operationScopeEvidence(context.scope(), `assignment/${input.assignment.assignmentId}`),
      ],
      next: { kind: 'wait', ref: `review-result:${input.result.resultId}` },
    };
    return completeCheckpoint(store, {
      ownerId: RUNTIME_OWNER,
      context: {
        scope: context.scope(),
        cycleId: context.admittedTurn.cycleRef,
        executionEpoch: context.admittedTurn.executionEpoch,
        directiveRevision: context.admittedTurn.directiveRevision,
      },
      previous,
      checkpoint,
    });
  }

  private async storeRefinedDelivery(
    context: ActiveTurnContext,
    input: ChildCallReturnInput,
  ): Promise<RawAsset> {
    const store = this.options.refinedDeliveryStore;
    if (!store) {
      throw new RuntimeActiveTurnError(
        'active-turn.delivery-store.missing',
        'no durable refined delivery store is assembled for child returns',
      );
    }
    const payload = input.kind === 'execution'
      ? {
          assignmentId: input.result.assignmentId,
          attempt: input.result.attempt,
          executionEpoch: input.result.executionEpoch,
          status: input.result.status,
          summary: input.result.summary,
          producedArtifactBodies: input.result.producedArtifactBodies ?? [],
        }
      : {
          resultId: input.result.resultId,
          assignmentId: input.result.assignmentId,
          taskId: input.result.taskId,
          workerAgentId: input.result.workerAgentId,
          reviewKind: input.result.reviewKind,
          attempt: input.result.attempt,
          executionEpoch: input.result.executionEpoch,
          inputRevision: input.result.inputRevision,
          subjectRefs: input.result.subjectRefs,
          status: input.result.status,
          findings: input.result.findings,
          evidenceRefs: input.result.evidenceRefs,
        };
    const bytes = new TextEncoder().encode(JSON.stringify(payload));
    return store.store({
      scope: context.scope(),
      invocationId: input.invocationId,
      bytes,
    });
  }

  private async stopPreparedExecution(
    record: TaskRecord,
    operation: OperationRecord,
  ): Promise<'stopped' | 'pending'> {
    const executionReadyResolver = record.resolveExecutionReady;
    let executionReadyPending = executionReadyResolver !== undefined;
    const completeExecutionReady = (ready: boolean): void => {
      if (!executionReadyPending) return;
      executionReadyPending = false;
      executionReadyResolver?.(ready);
      if (record.resolveExecutionReady === executionReadyResolver) {
        record.resolveExecutionReady = undefined;
      }
    };
    try {
      const producer = this.options.preparedExecutionStop;
      if (!producer) throw new RuntimeTaskControlError('execution.prepared-stop.unavailable', RUNTIME_OWNER,
        'prepared execution stop owner is not bound', 'bind the same preparation custody and stop owner');
      const allocation = operation.allocation;
      const scope = this.scopes.get(operation.operationId.value);
      if (!allocation || !sameId(allocation.taskId, record.taskId)
        || !sameId(allocation.operationId, record.operationId) || allocation.executionEpoch !== record.executionEpoch
        || !scope || !sameScope(allocation.scope, scope)
        || allocation.directiveRevision !== record.directiveRevision) {
        throw new Error('prepared-stop retained allocation does not match the current operation');
      }
      const selector: RuntimePreparedStopSelector = {
        taskId: allocation.taskId, operationId: allocation.operationId, executionEpoch: allocation.executionEpoch,
      };
      const store = this.options.checkpointStoreFor(allocation.taskId, allocation.scope.cycleId!);
      const boundary = record.checkpointBoundary ?? new ContextCheckpointBoundary(store, this.now);
      record.checkpointBoundary = boundary;
      let requested = await producer.read(selector);
      if (requested.state === 'absent') {
        const previous = record.checkpoint ?? null;
        const candidate: RuntimePreparedStopCheckpointCandidate = {
          id: id('checkpoint', `checkpoint-${allocation.taskId.value}-${allocation.executionEpoch}-${record.checkpointSeq + 1}`),
          scope: allocation.scope,
          cycleId: allocation.scope.cycleId!,
          seq: record.checkpointSeq + 1,
          previousCheckpointId: previous?.id ?? null,
          directiveRevision: allocation.directiveRevision,
          executionEpoch: allocation.executionEpoch,
          outcome: 'stopped',
          summary: 'execution stopped before provider start',
          next: { kind: 'stop', ref: 'prepared-stop' },
        };
        const request = await producer.request({ allocation, checkpoint: candidate });
        requested = await producer.read(selector);
        if (requested.state === 'absent' || !sameJournalCommitRef(request, requested.request)) {
          throw new Error('prepared-stop request readback does not match');
        }
      }
      if (canonicalJsonStringify(requested.allocation) !== canonicalJsonStringify(allocation)) {
        throw new Error('prepared-stop durable allocation does not match');
      }
      const settled = requested.state === 'settled' ? requested : await producer.settle(selector);
      if (!sameJournalCommitRef(requested.request, settled.request)) throw new Error('prepared-stop settlement request does not match');
      if (settled.state === 'pending') {
        record.state = 'settling';
        record.allowedActions = ['retry-stop'];
        record.nextStep = settled.reason;
        this.pushEvent(record, operation, 'execution.settling', 'settling', settled.reason, settled.evidenceRefs);
        completeExecutionReady(false);
        return 'pending';
      }
      if (canonicalJsonStringify(settled.allocation) !== canonicalJsonStringify(requested.allocation)
        || canonicalJsonStringify(settled.checkpoint) !== canonicalJsonStringify(requested.checkpoint)) {
        throw new Error('prepared-stop settlement changed the frozen candidate');
      }
      const checkpoint: Checkpoint = {
        ...requested.checkpoint, recoveryStateRef: settled.recoveryStateRef, evidenceRefs: [settled.recoveryStateRef],
      };
      let previous: Checkpoint | null = null;
      if (checkpoint.previousCheckpointId !== null) {
        // Ordinary business checkpoints omit operationId; use the store's same stopped-predecessor rule.
        const prior = await store.readCommitted(checkpoint.scope, checkpoint.previousCheckpointId)
          ?? await store.readCommitted({ organId: checkpoint.scope.organId, taskId: checkpoint.scope.taskId, cycleId: checkpoint.scope.cycleId }, checkpoint.previousCheckpointId);
        if (prior === null) throw new Error('prepared-stop frozen predecessor is absent');
        previous = prior.checkpoint;
      }
      const exact = await boundary.readCommitted(checkpoint, previous);
      if (exact !== null) {
        const latest = await store.readLatest(checkpoint.scope);
        if (latest === null || !sameId(latest.checkpoint.id, checkpoint.id)) {
          throw new Error('prepared-stop checkpoint is no longer the latest checkpoint');
        }
      }
      const committed = await boundary.commit(checkpoint, previous);
      await boundary.publish(committed, previous, this.options.checkpointBoundary);
      this.recordCommittedCheckpoint(record, committed, 'stopped');
      await this.settleInspectionStopAfterCommit(record, operation, committed.checkpoint.evidenceRefs, 'prepared');
    } catch (stopFailure) {
      if (!record.postCommitRecoveryPending) {
        record.state = 'settling';
        record.allowedActions = ['retry-stop'];
        record.nextStep = 'retry prepared execution stop with the original allocation';
      }
      completeExecutionReady(false);
      if (operation.preparationFailure) {
        throw new AggregateError([operation.preparationFailure.cause, stopFailure],
          'prepared execution stop failed after preparation failure', { cause: stopFailure });
      }
      throw stopFailure;
    }
    const error = new RuntimeTaskControlError('execution.preparation.stopped', RUNTIME_OWNER,
      'execution stopped before provider start', 'start a new execution');
    record.rejectRelease?.(error);
    record.rejectRelease = undefined;
    record.resolveRelease = undefined;
    completeExecutionReady(false);
    record.release = undefined;
    record.releasePending = undefined;
    this.pushEvent(record, operation, 'execution.terminal', 'stopped', error.message,
      record.checkpoint!.evidenceRefs, error.ownerId, false, error.nextAction, undefined, 'final');
    this.finalize(record, 'stopped');
    return 'stopped';
  }

  /**
   * The single child-manager binding owner. It passes the assembly's already
   * constructed orchestration manager to the driver that is about to run the
   * root model request, and nothing else: a driver without the optional child
   * capability is left untouched, and no driver, pool or assembly is created
   * here. The boundary/readback lanes call nothing at all.
   */
  private bindChildCallManager(
    driver: RuntimeExecutionDriver | undefined,
    assembly: RuntimeTaskAssembly | undefined,
    record: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
  ): void {
    if (driver === undefined || assembly === undefined) return;
    const observer: RuntimeChildLifecycleObserver = (event) => {
      if (record.operationId === undefined || operation === undefined) return;
      const canPushLive = record.executionEpoch === operation.executionEpoch
        && !operation.events.some((entry) => entry.kind === 'execution.terminal' && entry.terminalPhase === 'final');
      if (!canPushLive) return;
      this.pushEvent(
        record,
        operation,
        'provider.model',
        event.state,
        event.kind === 'execution'
          ? `child ${event.state} ${event.invocationId}`
          : `child review ${event.invocationId} ${event.state}`,
        [this.operationScopeEvidence(scope, event.state)],
        STEP_OWNER,
        false,
        undefined,
        { turn: { turnId: event.turnId, requestId: event.invocationId } },
      );
    };
    driver.bindChildCallManager?.(assembly.orchestration, observer);
  }

  private async decideOrchestratorAction(
    record: TaskRecord,
    operation: OperationRecord,
    phaseInput: {
      readonly phase: 'initial' | 'post-step';
      readonly priorRevisions: readonly PlanRevisionRecord[];
      readonly completedSteps: readonly OrchestratorCompletedStepOutcome[];
    },
  ): Promise<OrchestratorDecisionOutput> {
    const decisionInput: OrchestratorDecisionInput = {
      phase: phaseInput.phase,
      taskId: record.taskId.value,
      operationId: operation.operationId.value,
      executionEpoch: operation.executionEpoch,
      title: record.title,
      directive: record.directive,
      input: operation.input,
      predecessorCheckpointId: record.checkpoint?.id.value ?? null,
      priorRevisions: phaseInput.priorRevisions,
      completedSteps: phaseInput.completedSteps,
      dynamicStepSequence: operation.dynamicStepSequence,
    };
    if (this.options.orchestratorDecisionPort) {
      return await this.options.orchestratorDecisionPort.decide(decisionInput);
    }
    if (operation.dynamicStepSequence && operation.dynamicStepSequence.length > 0) {
      const latestCompleted = phaseInput.completedSteps.at(-1);
      if (latestCompleted && latestCompleted.status !== 'succeeded') {
        return { decision: 'blocked' };
      }
      const nextIndex = phaseInput.completedSteps.length;
      if (nextIndex < operation.dynamicStepSequence.length) {
        return {
          decision: 'continue',
          step: operation.dynamicStepSequence[nextIndex]!,
        };
      }
      return { decision: 'complete' };
    }
    if (phaseInput.phase === 'initial') {
      return {
        decision: 'continue',
        step: selectProductionOrchestratorStep(decisionInput),
      };
    }
    const latestCompleted = phaseInput.completedSteps.at(-1);
    if (!latestCompleted || latestCompleted.status !== 'succeeded') {
      return { decision: 'blocked' };
    }
    return { decision: 'complete' };
  }

  private buildIsolatedSubagentStepPrompt(
    record: TaskRecord,
    boundRevision: PlanRevisionRecord,
    boundStep: PlanRevisionStep,
  ): string {
    const ownCheckpointSummary = record.checkpoint?.summary ?? 'none';
    const declaredEvidenceLocators = boundStep.inputEvidenceRefs.map((ref) => ref.locator).join(', ') || 'none';
    return [
      `[Subagent Isolated Context — ${boundStep.contextIsolation.contextRootId}]`,
      `Plan Revision: ${boundRevision.planRevisionId}`,
      `Bound Step: ${boundStep.stepId} (kind=${boundStep.kind}, role=${boundStep.targetAgentRole}, effectPolicy=${boundStep.effectPolicy})`,
      `Explicit Dispatch Template (${record.title}):`,
      boundStep.objective,
      `Subagent Own Checkpoint: ${ownCheckpointSummary}`,
      `Declared Evidence Refs: ${declaredEvidenceLocators}`,
    ].join('\n');
  }

  private async commitSingleOrchestratedPlanRevision(
    record: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
    input: {
      readonly seqNumber: number;
      readonly decision: PlanRevisionRecord['decision'];
      readonly spec: OrchestratorStepCandidate;
      readonly state: PlanRevisionStep['state'];
      readonly outputEvidenceRefs?: readonly EvidenceRef[];
    },
  ): Promise<PlanRevisionRecord> {
    const planRevisionId = `plan-rev:${record.taskId.value}:${operation.operationId.value}:${operation.executionEpoch}:${input.seqNumber}`;
    const stepId = `step:${planRevisionId}:0`;
    const modelBinding: AgentModelBinding = this.options.roleModelBindings?.[input.spec.targetAgentRole] ?? {
      provider: 'configured-provider',
      requestedModel: operation.allocation?.configuredAgentId ?? input.spec.targetAgentRole,
      actualModel: null,
    };
    const contextRootId = `ctx:${record.taskId.value}:${operation.operationId.value}:${operation.executionEpoch}:${input.seqNumber}:0`;
    const step: PlanRevisionStep = {
      stepId,
      kind: input.spec.kind,
      targetAgentRole: input.spec.targetAgentRole,
      objective: input.spec.objective,
      state: input.state,
      effectPolicy: input.spec.effectPolicy,
      modelBinding,
      contextIsolation: {
        contextRootId,
        parentContextId: null,
        inheritsOrchestratorContext: false,
        allowedInputSources: [
          'explicit-dispatch-template',
          'subagent-own-checkpoints',
          'declared-evidence-refs',
        ],
      },
      inputEvidenceRefs: [this.operationScopeEvidence(scope, `plan-step/${stepId}/input`)],
      outputEvidenceRefs: input.outputEvidenceRefs ? [...input.outputEvidenceRefs] : [],
    };
    const predecessorCheckpointId = record.checkpoint?.id.value ?? null;
    const committed = this.options.executionPlanRevisionPort
      ? await this.options.executionPlanRevisionPort.publishExecutionPlanRevision({
          scope: { organId: this.options.organId, taskId: record.taskId },
          record: {
            planRevisionId,
            taskId: record.taskId.value,
            operationId: operation.operationId.value,
            executionEpoch: operation.executionEpoch,
            predecessorCheckpointId,
            decision: input.decision,
            steps: [step],
          },
        })
      : {
          planRevisionId,
          taskId: record.taskId.value,
          operationId: operation.operationId.value,
          executionEpoch: operation.executionEpoch,
          predecessorCheckpointId,
          decision: input.decision,
          steps: [step],
          committedRef: {
            eventKind: 'task-plan-revision.published' as const,
            commitId: `plan-commit:v1:${planRevisionId}`,
            journalSeq: input.seqNumber,
            state: 'committed' as const,
          },
        };
    validatePlanRevisionRecord(committed, {
      taskId: record.taskId.value,
      operationId: operation.operationId.value,
      executionEpoch: operation.executionEpoch,
    });
    return committed;
  }

  private async commitAndBindOrchestratedPlanSteps(
    record: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
  ): Promise<{ readonly boundStep: PlanRevisionStep; readonly isolatedPrompt: string }> {
    const initialDecision = await this.decideOrchestratorAction(record, operation, {
      phase: 'initial',
      priorRevisions: [],
      completedSteps: [],
    });
    if (
      (initialDecision.decision !== 'continue' && initialDecision.decision !== 'replan')
      || initialDecision.step === undefined
    ) {
      throw new RuntimeTaskControlError(
        'orchestration.unbound-plan-step',
        RUNTIME_OWNER,
        `initial orchestrator decision ${initialDecision.decision} did not produce a runnable plan step`,
        'produce an explore, plan, execute, or review step before dispatching execution',
      );
    }
    const committed = await this.commitSingleOrchestratedPlanRevision(record, operation, scope, {
      seqNumber: 1,
      decision: initialDecision.decision,
      spec: initialDecision.step,
      state: 'pending',
    });
    const binding: PlanStepDispatchBinding = operation.planStepBinding ?? {
      boundPlanRevisionId: committed.planRevisionId,
      boundPlanStepId: committed.steps[0]!.stepId,
    };
    let boundStep: PlanRevisionStep;
    try {
      boundStep = assertPlanStepDispatchBinding(committed, binding);
    } catch {
      throw new RuntimeTaskControlError(
        'orchestration.unbound-plan-step',
        RUNTIME_OWNER,
        'execution dispatch is not bound to a committed plan step',
        'bind a valid planRevisionId and stepId before dispatching execution',
      );
    }
    const committedRevisions = [committed];
    operation.planRevisions = committedRevisions;
    operation.planRevision = committed;
    operation.boundPlanRevisionId = binding.boundPlanRevisionId;
    operation.boundPlanStepId = binding.boundPlanStepId;
    record.planRevisions = committedRevisions;
    record.planRevision = committed;
    record.boundPlanRevisionId = binding.boundPlanRevisionId;
    record.boundPlanStepId = binding.boundPlanStepId;
    return {
      boundStep,
      isolatedPrompt: this.buildIsolatedSubagentStepPrompt(record, committed, boundStep),
    };
  }

  private async decideAndCommitPostStepContinuation(
    record: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
    completedSteps: OrchestratorCompletedStepOutcome[],
  ): Promise<
    | { readonly kind: 'continue'; readonly boundStep: PlanRevisionStep; readonly isolatedPrompt: string }
    | { readonly kind: 'complete' }
    | { readonly kind: 'blocked' }
  > {
    const currentRevision = operation.planRevision;
    const currentStep = currentRevision?.steps[0];
    if (!currentRevision || !currentStep) {
      return { kind: 'complete' };
    }
    completedSteps.push({
      planRevisionId: currentRevision.planRevisionId,
      step: currentStep,
      status: 'succeeded',
      summary: `step ${currentStep.stepId} (${currentStep.kind}) completed`,
      outputText: record.output || undefined,
      evidenceRefs: [this.operationScopeEvidence(scope, `plan-step/${currentStep.stepId}/output`)],
    });
    const priorRevisions = operation.planRevisions ?? [currentRevision];
    const postDecision = await this.decideOrchestratorAction(record, operation, {
      phase: 'post-step',
      priorRevisions,
      completedSteps,
    });
    if (
      (postDecision.decision === 'continue' || postDecision.decision === 'replan')
      && postDecision.step !== undefined
    ) {
      const seqNumber = priorRevisions.length + 1;
      const nextCommitted = await this.commitSingleOrchestratedPlanRevision(record, operation, scope, {
        seqNumber,
        decision: postDecision.decision,
        spec: postDecision.step,
        state: 'pending',
      });
      const nextStep = assertPlanStepDispatchBinding(nextCommitted, {
        boundPlanRevisionId: nextCommitted.planRevisionId,
        boundPlanStepId: nextCommitted.steps[0]!.stepId,
      });
      const updatedRevisions = [...priorRevisions, nextCommitted];
      operation.planRevisions = updatedRevisions;
      operation.planRevision = nextCommitted;
      operation.boundPlanRevisionId = nextCommitted.planRevisionId;
      operation.boundPlanStepId = nextStep.stepId;
      record.planRevisions = updatedRevisions;
      record.planRevision = nextCommitted;
      record.boundPlanRevisionId = nextCommitted.planRevisionId;
      record.boundPlanStepId = nextStep.stepId;
      return {
        kind: 'continue',
        boundStep: nextStep,
        isolatedPrompt: this.buildIsolatedSubagentStepPrompt(record, nextCommitted, nextStep),
      };
    }
    if (postDecision.decision === 'blocked') {
      return { kind: 'blocked' };
    }
    return { kind: 'complete' };
  }

  private async commitTerminalOrchestratedPlanRevision(
    record: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
    decision: 'complete' | 'blocked',
    evidenceRefs: readonly EvidenceRef[],
  ): Promise<void> {
    const currentRevision = operation.planRevision;
    const currentStep = currentRevision?.steps[0];
    if (!currentRevision || !currentStep) return;
    const priorRevisions = operation.planRevisions ?? [currentRevision];
    const seqNumber = priorRevisions.length + 1;
    const planRevisionId = `plan-rev:${record.taskId.value}:${operation.operationId.value}:${operation.executionEpoch}:${seqNumber}`;
    const stepId = `step:${planRevisionId}:0`;
    const outputEvidenceRefs: EvidenceRef[] = [
      this.operationScopeEvidence(scope, `plan-step/${stepId}/output`),
      ...evidenceRefs,
    ];
    const committed = await this.commitSingleOrchestratedPlanRevision(record, operation, scope, {
      seqNumber,
      decision,
      spec: {
        kind: currentStep.kind,
        targetAgentRole: currentStep.targetAgentRole,
        effectPolicy: currentStep.effectPolicy,
        objective: currentStep.objective,
      },
      state: decision === 'complete' ? 'completed' : 'failed',
      outputEvidenceRefs,
    });
    const updatedRevisions = [...priorRevisions, committed];
    operation.planRevisions = updatedRevisions;
    operation.planRevision = committed;
    operation.boundPlanRevisionId = committed.planRevisionId;
    operation.boundPlanStepId = committed.steps[0]!.stepId;
    record.planRevisions = updatedRevisions;
    record.planRevision = committed;
    record.boundPlanRevisionId = committed.planRevisionId;
    record.boundPlanStepId = committed.steps[0]!.stepId;
  }

  private async runExecution(
    record: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
    prompt: string,
    allocation: RuntimeExecutionAllocation,
  ): Promise<void> {
    this.scopes.set(operation.operationId.value, scope);
    const executionReadyResolver = record.resolveExecutionReady;
    let executionReadyPending = executionReadyResolver !== undefined;
    const completeExecutionReady = (ready: boolean): void => {
      if (!executionReadyPending) return;
      executionReadyPending = false;
      executionReadyResolver?.(ready);
      if (record.resolveExecutionReady === executionReadyResolver) {
        record.resolveExecutionReady = undefined;
      }
    };
    const runtimeId = this.runtimeId(operation.operationId);
    const evidenceRef: EvidenceRef = {
      evidenceId: id('evidence', `operation-${operation.operationId.value}-scope`),
      kind: 'operation',
      source: RUNTIME_OWNER,
      locator: `operation/${operation.operationId.value}/scope`,
      scope,
    };
    let driver: RuntimeExecutionDriver | undefined;
    let runtime: AgentRuntime | undefined;
    let composition: RuntimeExecutionComposition | undefined;
    let selectedBindingId: string | undefined;
    let selectedExecutionEpoch: number | undefined;
    let retryCycle: ReturnType<typeof createRetryCycleManager> | undefined;
    const closedRetryDrivers = new Map<RuntimeExecutionDriver, ProviderCloseResult>();
    // The admission edge runs before the active turn opens, so a rejected
    // admission writes no turn or business record. `inAdmitExecution` lets the
    // catch below tell that zero-effect denial apart from a failure after the
    // admission already registered a durable recovery obligation.
    let inAdmitExecution = false;
    let stoppingPreparation = false;
    try {
      if (!this.options.admitExecution) {
        throw new RuntimeTaskControlError('execution.admission.missing', RUNTIME_OWNER,
          'execution admission source is not bound', 'bind the actual task admission owner before release');
      }
      inAdmitExecution = true;
      await this.options.admitExecution(allocation);
      inAdmitExecution = false;
      if (record.stopping) {
        stoppingPreparation = true;
        await this.stopPreparedExecution(record, operation);
        return;
      }
      await this.openActiveTurn(record, operation, scope);
      let orchestratedStepPrompt = prompt;
      if (record.orchestrated) {
        const bound = await this.commitAndBindOrchestratedPlanSteps(record, operation, scope);
        orchestratedStepPrompt = bound.isolatedPrompt;
      }
      if (this.options.providerRetry) {
        retryCycle = createRetryCycleManager({
          config: this.options.providerRetry.config,
          journal: this.options.providerRetry.journal,
        });
        const decision = await retryCycle.begin({
          assignmentId: `assignment-${operation.operationId.value}`,
          initialExecutionEpoch: operation.executionEpoch,
          scope,
        });
        if (decision.kind !== 'dispatch') {
          throw new RuntimeTaskControlError(
            'execution.retry.unavailable',
            decision.issue.ownerId,
            decision.issue.reason,
            decision.issue.nextAction.kind,
          );
        }
        selectedBindingId = decision.candidate.binding.bindingId;
        selectedExecutionEpoch = decision.executionEpoch;
      }
      if (!this.options.providerRetry) {
        const checkpointBoundary = new ContextCheckpointBoundary(
          this.options.checkpointStoreFor(record.taskId, scope.cycleId!),
          this.now,
        );
        record.checkpointBoundary = checkpointBoundary;
        const preparationInput: RuntimeExecutionPreparationInput = {
          ...allocation,
          attemptExecutionEpoch: allocation.executionEpoch,
        };
        /**
         * The bounded execution preparation seam. The driver factory may need
         * to resolve the actual Provider for this execution (configured
         * selection, own probe, own admission) before the driver exists, so
         * the coordinator awaits it exactly once before any driver start. A
         * stop that landed while this promise is pending must not start a
         * Provider after the stop.
         */
        const prepared = await this.options.createDriver(preparationInput);
        driver = prepared;
        record.driver = prepared;
        if (record.stopping) {
          stoppingPreparation = true;
          await this.stopPreparedExecution(record, operation);
          return;
        }
        composition = new HarnessExecutionComposition({
          driver,
          runtimeId,
          taskId: record.taskId,
          assignmentId: `assignment-${operation.operationId.value}`,
          operationId: operation.operationId,
          executionEpoch: operation.executionEpoch,
          scope,
          checkpointBoundary,
          now: this.now,
          hookRegistry: this.options.hookRegistry,
        });
        runtime = composition.runtime;
        record.composition = composition;
        record.driver = driver;
        record.runtime = runtime;
        if (driver.standardTurn) {
          // A native standard turn closes through `readClosureFacts`, which
          // requires the Runtime-owned current state to be already committed.
          // The release boundary is the true owner of that publication: it is
          // the first point where the real loop/native facts are bound, and it
          // runs before the release acknowledgement and before start/submit.
          // A missing port or a failed commit keeps the release prepared, so
          // no Provider request and no model execution ever start.
          const releaseStateRef = await this.persistCurrentState(
            record,
            `execution-release:${record.taskId.value}:${operation.operationId.value}:${operation.executionEpoch}`,
            scope,
          );
          if (releaseStateRef === undefined) {
            throw new RuntimeTaskControlError(
              'runtime.current-state.release-port-unknown',
              RUNTIME_OWNER,
              'the native release boundary has no Runtime current-state port',
              'bind the Runtime current-state port before releasing a native execution',
            );
          }
        }
        this.markExecutionReleased(record, operation);
      }
      let closure: AgentRuntimeClosure | undefined;
      // Corrective-retry loop state. The provider prompt is captured once by
      // `prepareExecution`; a corrective attempt must carry the previous
      // attempt's concrete failure reason instead of blindly re-sending the
      // original input.
      let executionPrompt = orchestratedStepPrompt;
      // Side effects committed by the latest provider attempt. Only a clean
      // failure (no tool execution, no produced files, no checkpoint commit)
      // may be re-executed through the same business operation.
      let committedSideEffects = false;
      let firstFailureReason: string | undefined;
      let firstFailureEvidence: readonly EvidenceRef[] = [];
      let firstFailureOwnerId: string | undefined;
      if (record.orchestrated && this.options.createTaskAssembly && driver?.standardTurn === undefined) {
        const outputRef = `operation://${operation.operationId.value}/output`;
        const coordinator = this;
        const activeTurn = await this.openActiveTurn(record, operation, scope);
        const childCallPort = activeTurn === undefined
          ? undefined
          : this.createChildCallPort(record, activeTurn, scope);
        const executeProviderAttempt = async (input: Parameters<ExecutionAgentPort['execute']>[0]): Promise<WorkResult> => {
            const assignmentId = `assignment-${operation.operationId.value}`;
            const initialExecutionEpoch = operation.executionEpoch;
            let attemptBindingId = selectedBindingId;
            let attemptEpoch = selectedExecutionEpoch ?? operation.executionEpoch;
            let attemptNumber = input.assignment.attempt;
            const blockedResult = async (workResult: WorkResult, issue: RetryCycleIssue): Promise<WorkResult> => {
              await coordinator.publishRetryAttention(record, operation, scope, issue);
              closure = {
                state: 'blocked',
                evidenceRefs: [...workResult.evidenceRefs, ...issue.evidenceRefs],
                ownerRef: issue.ownerId,
                nextAction: issue.nextAction,
                conditionRef: issue.nextAction.ref ?? `retry-cycle:${assignmentId}`,
              };
              return {
                ...workResult,
                attempt: input.assignment.attempt,
                executionEpoch: input.assignment.executionEpoch,
                status: 'blocked',
                nextAction: 'attention',
                summary: issue.reason,
                evidenceRefs: [...workResult.evidenceRefs, ...issue.evidenceRefs],
                conditionRef: issue.nextAction.ref ?? `retry-cycle:${assignmentId}`,
              };
            };
            while (true) {
              let attemptComposition: RuntimeExecutionComposition;
              let attemptRuntime: AgentRuntime;
              let attemptDriver: RuntimeExecutionDriver | undefined;
              if (coordinator.options.providerRetry && retryCycle && attemptBindingId) {
                const checkpointBoundary = new ContextCheckpointBoundary(
                  coordinator.options.checkpointStoreFor(record.taskId, scope.cycleId!),
                  coordinator.now,
                );
                record.checkpointBoundary = checkpointBoundary;
                const attemptPreparationInput: RuntimeExecutionPreparationInput = {
                  ...allocation,
                  runtimeId: `retry-${assignmentId}-${attemptEpoch}`,
                  operationId: operation.operationId,
                  executionEpoch: operation.executionEpoch,
                  assignmentId,
                  scope,
                  attemptBindingId,
                  attemptExecutionEpoch: attemptEpoch,
                };
                attemptDriver = await coordinator.options.providerRetry.createDriverForBinding(
                  attemptBindingId,
                  attemptPreparationInput,
                );
                record.driver = attemptDriver;
                coordinator.bindChildCallManager(attemptDriver, record.taskAssembly, record, operation, scope);
                if (record.stopping) {
                  stoppingPreparation = true;
                  await coordinator.stopPreparedExecution(record, operation);
                  return {
                    taskId: input.assignment.taskId,
                    pipelineNodeId: input.assignment.pipelineNodeId,
                    agentId: input.agentId,
                    assignmentId: input.assignment.assignmentId,
                    attempt: input.assignment.attempt,
                    executionEpoch: input.assignment.executionEpoch,
                    inputRevision: input.assignment.inputRevision,
                    producedArtifactRefs: [],
                    status: 'cancelled',
                    summary: 'provider execution was stopped before the retry attempt started',
                    outputRefs: [],
                    evidenceRefs: [],
                    nextAction: 'settle',
                  };
                }
                attemptComposition = new HarnessExecutionComposition({
                  driver: attemptDriver,
                  runtimeId: `retry-${assignmentId}-${attemptEpoch}`,
                  taskId: record.taskId,
                  assignmentId,
                  operationId: operation.operationId,
                  executionEpoch: attemptEpoch,
                  scope,
                  checkpointBoundary,
                  now: coordinator.now,
                  hookRegistry: coordinator.options.hookRegistry,
                });
                attemptRuntime = attemptComposition.runtime;
                record.composition = attemptComposition;
                record.driver = attemptDriver;
                record.runtime = attemptRuntime;
                if (record.release?.state === 'prepared') coordinator.markExecutionReleased(record, operation);
              } else if (attemptNumber > 1) {
                // 纠正尝试必须使用全新的 driver / composition：前一次 attempt
                // 已经 settle，对已 settle 的 composition 再次 start 会失败。
                // 上一轮的 driver 已完成 settle，按 provider-retry 的惯例先将其
                // 关闭并缓存，避免两轮 driver 残留；新轮 driver 绑定子调用
                // 管理器，并在执行尾由 close 统一释放。
                const previousDriver = driver ?? record.driver;
                if (previousDriver !== undefined) {
                  const previousCloseResult = await previousDriver.close();
                  closedRetryDrivers.set(previousDriver, previousCloseResult);
                }
                const retryPreparationInput: RuntimeExecutionPreparationInput = {
                  ...allocation,
                  runtimeId: `${runtimeId}-corrective-${attemptNumber}`,
                  operationId: operation.operationId,
                  executionEpoch: operation.executionEpoch,
                  assignmentId,
                  scope,
                  attemptExecutionEpoch: operation.executionEpoch,
                };
                const retryDriver = await coordinator.options.createDriver(retryPreparationInput);
                coordinator.bindChildCallManager(retryDriver, record.taskAssembly, record, operation, scope);
                const retryBoundary = new ContextCheckpointBoundary(
                  coordinator.options.checkpointStoreFor(record.taskId, scope.cycleId!),
                  coordinator.now,
                );
                const retryComposition = new HarnessExecutionComposition({
                  driver: retryDriver,
                  runtimeId: `${runtimeId}-corrective-${attemptNumber}`,
                  taskId: record.taskId,
                  assignmentId,
                  operationId: operation.operationId,
                  executionEpoch: operation.executionEpoch,
                  scope,
                  checkpointBoundary: retryBoundary,
                  now: coordinator.now,
                  hookRegistry: coordinator.options.hookRegistry,
                });
                attemptDriver = retryDriver;
                attemptComposition = retryComposition;
                attemptRuntime = retryComposition.runtime;
                record.driver = retryDriver;
                record.composition = retryComposition;
                record.runtime = retryComposition.runtime;
                driver = retryDriver;
                runtime = retryComposition.runtime;
                composition = retryComposition;
                if (record.release?.state === 'prepared') coordinator.markExecutionReleased(record, operation);
              } else {
                attemptComposition = composition!;
                attemptRuntime = runtime!;
                attemptDriver = driver;
              }
              const attempt = await coordinator.executePreparedProviderAttempt(
                record,
                operation,
                scope,
                executionPrompt,
                outputRef,
                input,
                coordinator.providerAttemptReport(input, attemptNumber, attemptEpoch),
                attemptComposition,
                attemptRuntime,
                completeExecutionReady,
              );
              closure = attempt.closure;
              let workResult = attempt.result;
              committedSideEffects =
                (workResult.executorEvidence?.length ?? 0) > 0
                || attempt.producedPaths.length > 0
                || record.checkpointReceipt !== undefined;
              if (!coordinator.options.providerRetry || !retryCycle || !attemptBindingId) {
                return workResult;
              }
              if (workResult.status === 'succeeded') {
                await retryCycle.recordSuccess({
                  assignmentId,
                  initialExecutionEpoch,
                  attempt: attemptNumber,
                  executionEpoch: attemptEpoch,
                  bindingId: attemptBindingId,
                  evidenceRefs: workResult.evidenceRefs,
                });
                return {
                  ...workResult,
                  attempt: input.assignment.attempt,
                  executionEpoch: input.assignment.executionEpoch,
                };
              }
              if (workResult.status === 'failed' && closure?.state === 'failed') {
                if (!attemptDriver) {
                  throw new RuntimeTaskControlError(
                    'execution.retry.driver.missing',
                    RUNTIME_OWNER,
                    'settled retry attempt has no provider driver to close',
                    'inspect retry-cycle provider driver construction',
                  );
                }
                const closeResult = await attemptDriver.close();
                closedRetryDrivers.set(attemptDriver, closeResult);
                workResult = {
                  ...workResult,
                  evidenceRefs: [...workResult.evidenceRefs, ...closeResult.evidenceRefs],
                };
                if (closeResult.state !== 'closed') {
                  const unresolved = await retryCycle.recordFailure({
                    assignmentId,
                    initialExecutionEpoch,
                    attempt: attemptNumber,
                    executionEpoch: attemptEpoch,
                    bindingId: attemptBindingId,
                    failureRef: workResult.failureRef ?? `operation://${operation.operationId.value}/failed`,
                    evidenceRefs: workResult.evidenceRefs,
                    settleState: 'unsettled',
                  });
                  if (unresolved.kind === 'dispatch') {
                    throw new RuntimeTaskControlError(
                      'execution.retry.close.inconsistent',
                      RUNTIME_OWNER,
                      'retry cycle selected another binding after provider close was not confirmed',
                      'inspect retry-cycle journal and provider close evidence',
                    );
                  }
                  return blockedResult(workResult, unresolved.issue);
                }
                const failure = await retryCycle.recordFailure({
                  assignmentId,
                  initialExecutionEpoch,
                  attempt: attemptNumber,
                  executionEpoch: attemptEpoch,
                  bindingId: attemptBindingId,
                  failureRef: workResult.failureRef ?? `operation://${operation.operationId.value}/failed`,
                  evidenceRefs: workResult.evidenceRefs,
                  settleState: 'retry-safe',
                });
                if (failure.kind === 'dispatch') {
                  attemptBindingId = failure.candidate.binding.bindingId;
                  attemptEpoch = failure.executionEpoch;
                  attemptNumber = failure.attempt;
                  continue;
                }
                return blockedResult(workResult, failure.issue);
              }
              const failure = await retryCycle.recordFailure({
                assignmentId,
                initialExecutionEpoch,
                attempt: attemptNumber,
                executionEpoch: attemptEpoch,
                bindingId: attemptBindingId,
                failureRef: workResult.failureRef ?? `operation://${operation.operationId.value}/failed`,
                evidenceRefs: workResult.evidenceRefs,
                settleState: closure?.state === 'unknown' ? 'unknown' : closure?.state === 'cancelled' ? 'cancelled' : 'unsettled',
              });
              if (failure.kind === 'dispatch') {
                throw new RuntimeTaskControlError(
                  'execution.retry.unsettled.dispatch',
                  RUNTIME_OWNER,
                  'retry cycle selected a provider after an unsettled attempt',
                  'inspect retry-cycle journal before dispatching another provider',
                );
              }
              return blockedResult(workResult, failure.issue);
            }
        };
        const providerExecutionAgent = this.createProviderExecutionAgent(executeProviderAttempt);
        record.taskAssembly = this.options.createTaskAssembly({
          task: {
            id: record.taskId,
            organId: this.options.organId,
            title: record.title,
            directive: record.directive,
            directiveRevision: record.directiveRevision,
            state: record.state,
            memoryScope: 'task',
          },
          scope,
          checkpointJournal: this.options.checkpointStoreFor(record.taskId, scope.cycleId!),
          executionAgent: providerExecutionAgent,
          maxAttempts: 2,
          ...(childCallPort === undefined ? {} : { childCallPort }),
        });
        this.bindChildCallManager(driver, record.taskAssembly, record, operation, scope);
        const stageNodeId = `stage-${operation.operationId.value}`;
        // Single Runtime assignment construction (shared with the admitted-turn
        // producer); never rebuilt per admission/composition/dispatch.
        const assignment: WorkAssignment = record.assignment ?? this.buildWorkAssignment(record, operation, scope);
        record.currentNode = RUNTIME_NODE_MARKERS.orchestrationPlan;
        record.nextStep = '编排执行、审查并合并';
        record.taskAssembly.orchestration.planStage({ nodeId: stageNodeId, taskId: record.taskId });
        const maxAttempts = 2;
        let attemptNumber = 1;
        let currentAssignment = assignment;
        const runDispatch = (workAssignment: WorkAssignment) => record.taskAssembly!.orchestration.dispatch({
          stageNodeId,
          assignment: workAssignment,
          agentId: 'humanagent.provider-execution',
          scope,
          reviewKinds: ['quality'],
        });
        let dispatched = activeTurn
          ? await activeTurn.runProducer(() => runDispatch(currentAssignment))
          : await runDispatch(currentAssignment);
        // 有界纠正循环：失败、可重试、无已提交副作用且尚未达到尝试上限时，
        // 用携带上一轮失败原因的纠正 prompt 重新派发；否则显式失败并保留首次原因。
        // 每次派发（含最终成功/失败）都先接受评审回执，与单次派发语义一致。
        while (true) {
          // C3 accepts the completed review receipts on the retained turn before
          // the native close. Late reviews that land after the close stay the first
          // error; the frozen closure is never rewritten to claim completion.
          await (driver as RuntimeExecutionDriver | undefined)?.standardTurn?.acceptReviews(dispatched.reviewCommitRefs ?? []);
          if (record.stopping || record.postCommitRecoveryPending || record.state === 'stopped') return;
          if (dispatched.status === 'merged' || dispatched.status === 'succeeded') break;
          const problem = dispatched.issue;
          if (!closure) {
            throw new RuntimeTaskControlError(
              'orchestration.dispatch.failed',
              problem?.ownerId ?? RUNTIME_OWNER,
              problem?.reason ?? `orchestration dispatch ended as ${dispatched.status}`,
              problem ? `${problem.nextAction.kind}${problem.nextAction.ref ? `:${problem.nextAction.ref}` : ''}` : 'inspect orchestration assignment',
            );
          }
          if (closure.state === 'succeeded') {
            // 执行已成功收拢但编排未合并：不再纠正，显式失败。
            const evidenceRefs = [...closure.evidenceRefs, ...(problem?.evidenceRefs ?? [])];
            record.error = {
              code: problem?.code ?? 'orchestration.dispatch.failed',
              ownerId: problem?.ownerId ?? RUNTIME_OWNER,
              message: problem?.reason ?? `orchestration dispatch ended as ${dispatched.status}`,
              retryable: dispatched.status === 'retryable',
              nextAction: problem
                ? `${problem.nextAction.kind}${problem.nextAction.ref ? `:${problem.nextAction.ref}` : ''}`
                : 'inspect orchestration assignment',
              evidenceRefs,
            };
            closure = {
              ...closure,
              state: 'blocked',
              evidenceRefs,
              nextAction: problem?.nextAction ?? { kind: 'recover', ref: `assignment.${currentAssignment.assignmentId}` },
              conditionRef: problem?.conditionRef ?? `assignment.${currentAssignment.assignmentId}`,
            };
            break;
          }
          if (closure.state === 'waiting') {
            break;
          }
          const policy = classifyErrorPolicy({
            layer: 'background',
            attempt: attemptNumber,
            maxAttempts,
            sameCondition: false,
            changedConditionRef: `execution-corrective-retry:${currentAssignment.attempt + 1}`,
            affectsUserPromise: false,
            requiresUserInput: false,
            recoverable: true,
            ownerId: problem?.ownerId ?? RUNTIME_OWNER,
            conditionRef: problem?.conditionRef,
          });
          const recovery = planBlockedRecovery({
            blockedAfter: 'execution',
            sideEffectState: committedSideEffects ? 'confirmed' : 'none',
            retryAllowed: policy.retryAllowed,
          });
          const remediation = dispatched.remediation;
          const shouldRetry = policy.disposition === 'retry'
            && recovery.executionMode === 'execute'
            && attemptNumber < maxAttempts
            && remediation !== undefined
            && !committedSideEffects;
          if (shouldRetry && remediation !== undefined) {
            if (firstFailureReason === undefined) {
              firstFailureReason = problem?.reason ?? `第 ${attemptNumber} 次尝试执行失败`;
              firstFailureOwnerId = problem?.ownerId ?? RUNTIME_OWNER;
              firstFailureEvidence = problem?.evidenceRefs ?? [];
            }
            const retryReason = problem?.reason ?? `第 ${attemptNumber} 次尝试执行失败`;
            executionPrompt = `${orchestratedStepPrompt}

纠正说明：第 ${attemptNumber} 次尝试执行失败，原因：${retryReason}。请根据上一轮失败原因修正后再次执行。`;
            currentAssignment = remediation;
            record.assignment = currentAssignment;
            attemptNumber += 1;
            const retryError: RuntimeTaskError | undefined = problem === undefined ? undefined : {
              code: problem.code,
              ownerId: problem.ownerId,
              message: retryReason,
              retryable: dispatched.status === 'retryable',
              nextAction: toNextActionText(problem.nextAction) ?? `recover:assignment.retry.${currentAssignment.assignmentId}`,
              evidenceRefs: problem.evidenceRefs,
            };
            this.pushEvent(
              record,
              operation,
              'execution.retry',
              'retrying',
              `第 ${attemptNumber} 次尝试（重试原因：${retryReason}）`,
              firstFailureEvidence,
              STEP_OWNER,
              true,
              toNextActionText({ kind: 'recover', ref: `assignment.retry.${currentAssignment.assignmentId}` }),
              retryError === undefined ? undefined : { error: retryError },
            );
            dispatched = activeTurn
              ? await activeTurn.runProducer(() => runDispatch(currentAssignment))
              : await runDispatch(currentAssignment);
            continue;
          }
          if (attemptNumber === 1 && remediation === undefined && !committedSideEffects) {
            break;
          }
          // 尝试上限耗尽、已提交副作用或不可重试：显式失败，保留首次原因与证据。
          const finalReason = firstFailureReason ?? problem?.reason ?? `执行在 ${maxAttempts} 次尝试后未通过`;
          const finalEvidence = firstFailureEvidence.length > 0 ? firstFailureEvidence : (problem?.evidenceRefs ?? []);
          const finalNextAction = problem
            ? `${problem.nextAction.kind}${problem.nextAction.ref ? `:${problem.nextAction.ref}` : ''}`
            : `stop:assignment.escalated.${currentAssignment.assignmentId}`;
          const finalError: RuntimeTaskError = {
            code: problem?.code ?? 'execution.retry.exhausted',
            ownerId: firstFailureOwnerId ?? problem?.ownerId ?? RUNTIME_OWNER,
            message: finalReason,
            retryable: false,
            nextAction: finalNextAction,
            evidenceRefs: finalEvidence,
          };
          record.error = finalError;
          closure = {
            ...closure,
            state: 'blocked',
            evidenceRefs: finalEvidence,
            nextAction: problem?.nextAction ?? { kind: 'stop', ref: `assignment.escalated.${currentAssignment.assignmentId}` },
            conditionRef: problem?.conditionRef ?? `assignment.escalated.${currentAssignment.assignmentId}`,
          };
          // 只有真正进入第二次尝试才投影 execution.retry/retrying；此处的
          // blocked 是终止轨迹。区分不重派发的原因：已提交副作用与达到尝试上限
          // 必须给出不同摘要，不得把前者写成“已达尝试上限”。
          const blockedSummary = committedSideEffects
            ? `存在已提交副作用，未重派发；保留首次失败原因：${finalReason}`
            : attemptNumber >= maxAttempts
              ? `已达尝试上限（${maxAttempts} 次），保留首次失败原因：${finalReason}`
              : `错误策略判定不可纠正重试，保留首次失败原因：${finalReason}`;
          this.pushEvent(
            record,
            operation,
            'execution.retry',
            'blocked',
            blockedSummary,
            finalEvidence,
            finalError.ownerId,
            false,
            finalNextAction,
            { error: finalError },
          );
          break;
        }
        if (closure) {
          await this.commitTerminalOrchestratedPlanRevision(
            record,
            operation,
            scope,
            closure.state === 'succeeded' ? 'complete' : 'blocked',
            closure.evidenceRefs,
          );
        }
      } else {
        // Non-orchestrated lane (no child/orchestration review ports). The real
        // `--mode rcc` serve enters here because `defaultOrchestrate()` returns
        // `{}` when a native driver is bound. The native lane owns its real
        // provider turn through this delivery tail; the bounded corrective
        // retry is a provider-model transport concern and stays here instead of
        // moving into the orchestrated dispatch.
        if (this.options.providerRetry) {
          throw new RuntimeTaskControlError(
            'execution.retry.wiring.invalid',
            RUNTIME_OWNER,
            'provider retry must use the orchestrated provider execution path',
            'bind a task assembly for retry-10 provider execution',
          );
        }
        if (this.options.createTaskAssembly) {
          record.taskAssembly = this.options.createTaskAssembly({
            task: {
              id: record.taskId,
              organId: this.options.organId,
              title: record.title,
              directive: record.directive,
              directiveRevision: record.directiveRevision,
              state: record.state,
              memoryScope: 'task',
            },
            scope,
            checkpointJournal: this.options.checkpointStoreFor(record.taskId, scope.cycleId!),
          });
          if (record.orchestrated) {
            record.taskAssembly.orchestration.planStage({
              nodeId: `stage-${operation.operationId.value}`,
              taskId: record.taskId,
            });
          }
          this.bindChildCallManager(driver, record.taskAssembly, record, operation, scope);
        }
        // The Runtime/composition is started exactly once. A clean retryable
        // provider transport failure (the first real request never reached a
        // tool) escapes `submit()` before any observation, so the same admitted
        // execution can be re-submitted once with a corrective prompt. Reusing
        // the admitted driver/composition is required: a fresh native driver
        // would re-prepare an operation whose control coverage already belongs
        // to this runtime and be rejected.
        await composition!.start();
        let submission = orchestratedStepPrompt;
        let nativeAttemptObserved = false;
        let nativePendingFailure: RuntimeTaskError | undefined;
        let nativePendingAttemptNumber: number | undefined;
        let nativePendingDelayMs: number | undefined;
        let nativePendingMaxAttempts: number | undefined;
        const completedOrchestratedSteps: OrchestratorCompletedStepOutcome[] = [];
        const nativeAttempt = async (): Promise<{
          readonly closure: AgentRuntimeClosure | undefined;
          readonly status: 'succeeded' | 'failed' | 'blocked' | 'cancelled';
        }> => {
          while (true) {
            if (record.stopping && nativePendingFailure !== undefined) {
              if (nativePendingAttemptNumber !== undefined
                && nativePendingDelayMs !== undefined
                && nativePendingMaxAttempts !== undefined) {
                await this.completeTransientRetryStop(
                  record,
                  operation,
                  scope,
                  nativePendingFailure,
                  nativePendingAttemptNumber,
                  nativePendingDelayMs,
                  nativePendingMaxAttempts,
                );
              }
              return { closure: undefined, status: 'cancelled' as const };
            }
            record.transientRetryCancel = undefined;
            await composition!.submit(submission);
            completeExecutionReady(true);
            if (record.stopping || record.postCommitRecoveryPending) {
              return { closure: undefined as AgentRuntimeClosure | undefined, status: 'cancelled' as const };
            }
            nativeAttemptObserved = true;
            const observations = new BudgetedProviderObservations(
              composition!.observe()[Symbol.asyncIterator](),
              { ...DEFAULT_UI_EXECUTION_EVENT_BUDGET, ...this.options.executionBudget },
              () => this.now().getTime(),
            );
            record.budgetObservation = observations;
            try {
              while (true) {
                const exhausted = observations.exhausted();
                if (exhausted !== undefined) {
                  if (this.budgetStopOwnedByAttempt(record, operation)) {
                    await this.beginRequestBudgetStop(record, operation, exhausted);
                  }
                  break;
                }
                const step = await observations.next();
                if (step.kind === 'deadline') continue;
                if (step.step.done) break;
                const observation = step.step.value;
                if (record.postCommitRecoveryPending) return { closure: undefined, status: 'blocked' as const };
                if (!observation.accepted) {
                  this.pushEvent(record, operation, 'provider.error', 'stale', `late event rejected: ${observation.rejection.reason}`, [], RUNTIME_OWNER, false, 'ignore stale execution event');
                  continue;
                }
                const event = observation.event as AgentEvent & { readonly providerEvent?: ProviderEvent };
                if (!event.providerEvent) continue;
                observations.note(event.providerEvent);
                await this.recordProviderEvent(record, operation, event.providerEvent);
              }
            } finally {
              if (record.budgetObservation === observations) record.budgetObservation = undefined;
              await observations.close();
            }
            if (record.postCommitRecoveryPending) return { closure: undefined, status: 'blocked' as const };
            if (runtime!.snapshot().state === 'stopped') {
              this.finalize(record, 'stopped');
              return { closure: undefined, status: 'cancelled' as const };
            }
            if (record.stopping) return { closure: undefined, status: 'cancelled' as const };
            if (record.orchestrated) {
              const stepFollowup = await this.decideAndCommitPostStepContinuation(
                record,
                operation,
                scope,
                completedOrchestratedSteps,
              );
              if (stepFollowup.kind === 'continue') {
                submission = stepFollowup.isolatedPrompt;
                orchestratedStepPrompt = stepFollowup.isolatedPrompt;
                continue;
              }
              if (stepFollowup.kind === 'blocked') {
                await this.commitTerminalOrchestratedPlanRevision(record, operation, scope, 'blocked', []);
                throw new RuntimeTaskControlError(
                  'orchestration.post-step.blocked',
                  RUNTIME_OWNER,
                  'post-step orchestrator decision blocked further execution',
                  'inspect committed PlanRevisionRecord and step evidence',
                );
              }
            }
            break;
          }
          this.pushEvent(record, operation, 'execution.settling', 'settling', 'execution settling', []);
          record.state = 'settling';
          record.running = false;
          record.currentState = '收拢中';
          record.nextStep = '等待 checkpoint';
          record.allowedActions = [];
          const settled = await composition!.settle();
          if (record.orchestrated) {
            await this.commitTerminalOrchestratedPlanRevision(
              record,
              operation,
              scope,
              settled.state === 'succeeded' ? 'complete' : 'blocked',
              settled.evidenceRefs,
            );
          }
          return { closure: settled, status: settled.state === 'succeeded' ? 'succeeded' as const : 'failed' as const };
        };
        const nativeMaxAttempts = NATIVE_START_MAX_ATTEMPTS;
        let nativeAttemptNumber = 1;
        let nativeFirstFailure: RuntimeTaskError | undefined;
        while (true) {
          let outcome: { readonly closure: AgentRuntimeClosure | undefined; readonly status: 'succeeded' | 'failed' | 'blocked' | 'cancelled' };
          try {
            outcome = await nativeAttempt();
          } catch (error) {
            const decision = retryableNativeStartFailure(error);
            const failure = decision.failure;
            const committedSideEffects = record.checkpointReceipt !== undefined
              || operation.events.some((entry) => entry.kind === 'provider.tool' || entry.kind === 'provider.tool-result');
            const nativeRetryDriver = driver ?? record.driver;
            const nativeRetryEligible = nativeRetryDriver?.standardTurn !== undefined
              && decision.retryable
              && !nativeAttemptObserved
              && !committedSideEffects
              && !record.stopping
              && !record.postCommitRecoveryPending;
            if (!nativeRetryEligible) throw error;
            if (nativeAttemptNumber >= nativeMaxAttempts) {
              // 耗尽：保留首次失败原因与证据，投影 blocked 后走既有失败 closure。
              const originalFailure = nativeFirstFailure ?? failure;
              const exhaustedFailure: RuntimeTaskError = { ...originalFailure, retryable: false };
              record.error = exhaustedFailure;
              this.pushEvent(record, operation, 'execution.retry', 'blocked',
                `已达尝试上限（${nativeMaxAttempts} 次），保留首次失败原因：${exhaustedFailure.message}`,
                exhaustedFailure.evidenceRefs ?? [], exhaustedFailure.ownerId, false, exhaustedFailure.nextAction,
                { error: exhaustedFailure, retry: { maxAttempts: nativeMaxAttempts } });
              throw error;
            }
            nativeFirstFailure ??= failure;
            // The first real Provider request already crossed the release
            // boundary. A stop must be able to interrupt the following wait
            // instead of being mistaken for a pre-release cancellation.
            completeExecutionReady(true);
            submission = `${orchestratedStepPrompt}\n\n纠正说明：第 ${nativeAttemptNumber} 次尝试执行失败，原因：${failure.message}。请根据上一轮失败原因修正后再次执行。`;
            const retryDelayMs = NATIVE_START_RETRY_DELAYS_MS[
              Math.min(nativeAttemptNumber - 1, NATIVE_START_RETRY_DELAYS_MS.length - 1)
            ]!;
            const retryStartedAt = this.now();
            const retryDeadlineAt = new Date(retryStartedAt.getTime() + retryDelayMs).toISOString();
            const nextAttemptNumber = nativeAttemptNumber + 1;
            nativePendingFailure = failure;
            nativePendingAttemptNumber = nextAttemptNumber;
            nativePendingDelayMs = retryDelayMs;
            nativePendingMaxAttempts = nativeMaxAttempts;
            this.pushEvent(record, operation, 'execution.retry', 'retrying',
              `第 ${nextAttemptNumber} 次尝试，等待 ${retryDelayMs / 1_000} 秒后开始（重试原因：${failure.message}）`,
              failure.evidenceRefs ?? [],
              STEP_OWNER, true, `recover:execution.retry.${record.taskId.value}`,
              {
                error: failure,
                occurredAt: retryStartedAt.toISOString(),
                retry: { attemptNumber: nextAttemptNumber, maxAttempts: nativeMaxAttempts,
                  retryDeadlineAt, retryDelayMs },
              });
            const retryReady = await this.waitForTransientRetry(record, operation, scope, {
              delayMs: retryDelayMs,
              deadlineAt: retryDeadlineAt,
              attemptNumber: nextAttemptNumber,
            });
            if (!retryReady) {
              if (record.stopping) {
                try {
                  await this.completeTransientRetryStop(
                    record,
                    operation,
                    scope,
                    failure,
                    nativeAttemptNumber + 1,
                    retryDelayMs,
                    nativeMaxAttempts,
                  );
                } catch (stopFailure) {
                  record.error = errorFromUnknown(stopFailure);
                  throw stopFailure;
                }
              }
              return;
            }
            nativeAttemptNumber += 1;
            continue;
          }
          closure = outcome.closure;
          break;
        }
      }
      if (record.postCommitRecoveryPending || !closure) return;
      const settledClosure = closure;
      record.running = false;
      if (record.inputRequest === undefined) {
        record.currentState = '收拢中';
        record.nextStep = '等待 checkpoint';
        record.allowedActions = [];
      }
      const closeDriver = driver ?? record.driver;
      if (!closeDriver) {
        throw new RuntimeTaskControlError(
          'provider.close.driver.missing',
          RUNTIME_OWNER,
          'provider execution closed without a driver to release',
          'inspect the executed provider binding',
        );
      }
      const cachedRetryClose = closedRetryDrivers.get(closeDriver);
      const closeProvider = async (): Promise<Pick<ProviderCloseResult, 'state' | 'evidenceRefs' | 'ownerId' | 'nextAction'> & { readonly retained: boolean }> => {
        if (cachedRetryClose) {
          this.activeExecutions.delete(operation.operationId.value);
          return {
            state: cachedRetryClose.state,
            evidenceRefs: cachedRetryClose.evidenceRefs,
            retained: false,
            ownerId: cachedRetryClose.ownerId,
            nextAction: cachedRetryClose.nextAction,
          };
        }
        return this.closeForExecution(operation.operationId, closeDriver, settledClosure.evidenceRefs);
      };
      if (record.inputRequest !== undefined) {
        const closed = await closeProvider();
        if (closed.state !== 'closed') {
          throw new RuntimeTaskControlError('provider.close.failed', closed.ownerId ?? RUNTIME_OWNER,
            `provider close is ${closed.state}`, toNextActionText(closed.nextAction) ?? 'inspect provider close evidence');
        }
        this.pushEvent(
          record,
          operation,
          'execution.terminal',
          'waiting',
          '等待用户补充信息',
          [...settledClosure.evidenceRefs, ...closed.evidenceRefs],
          undefined,
          undefined,
          undefined,
          undefined,
          'final',
        );
        this.finalize(record, 'waiting');
        record.currentState = '等待补充信息';
        record.nextStep = '回答后继续同一任务';
        record.allowedActions = ['start'];
        return;
      }
      if (closeDriver.standardTurn) {
        // The same canonical tail the cold resumed lane runs: adopt the real
        // closing checkpoint, close the owned Provider, align, then apply the
        // acceptance/disposition and admit the next turn only when it advances.
        await this.completeStandardTurn({
          record,
          operation,
          scope,
          standardTurn: closeDriver.standardTurn,
          expectedExecutionEpoch: operation.executionEpoch,
          commitStandardDelivery: true,
          closeOwned: async () => {
            const closed = await closeProvider();
            if (closed.state !== 'closed') {
              throw new RuntimeTaskControlError('provider.close.failed', closed.ownerId ?? RUNTIME_OWNER, `provider close is ${closed.state}`, toNextActionText(closed.nextAction) ?? 'inspect provider close evidence');
            }
          },
        });
        return;
      }
      await this.commitBusinessCheckpoint(record, scope, closure.state);
      const close = await closeProvider();
      if (close.state !== 'closed') {
        throw new RuntimeTaskControlError('provider.close.failed', close.ownerId ?? RUNTIME_OWNER, `provider close is ${close.state}`, toNextActionText(close.nextAction) ?? 'inspect provider close evidence');
      }
      this.pushEvent(record, operation, 'execution.terminal', closure.state, close.retained ? `execution ${closure.state}; provider retained for active executions` : `execution ${closure.state}; provider closed`, [...closure.evidenceRefs, ...close.evidenceRefs], undefined, undefined, undefined, undefined, 'final');
      this.finalize(record, closure.state);
    } catch (error) {
      if (record.release?.state === 'prepared') {
        if (!stoppingPreparation) operation.preparationFailure ??= { cause: error };
        const projection = errorFromUnknown(error);
        // A denial inside the admission edge runs before any business
        // registration, active turn, driver or Provider call, so it has zero
        // effect: record the exact rejected operation terminal durably, keep
        // its operation and execution epoch in history, and release the
        // prepared slot so a later independent start prepares a new operation
        // instead of staying busy. A failure after the admission registered
        // durable business/turn control is different: the registered recovery
        // obligation must survive, so the prepared slot and its stop action are
        // retained rather than released.
        const code = (error as { readonly code?: unknown } | undefined)?.code;
        const zeroEffectAdmissionDenial = (error instanceof RuntimeTaskControlError && error.code === 'execution.admission.missing')
          || (inAdmitExecution && (
            error instanceof TaskGrantDeniedError
            || code === 'execution-composition.owner-source-missing'
            || code === 'execution-admission-input-conflict'
          ));
        record.error = projection;
        record.state = 'blocked';
        record.running = false;
        record.currentState = '执行准入受阻';
        record.nextStep = projection.nextAction;
        // The denial control fact travels only when the typed judgement says
        // the admission edge refused before any durable business effect, and
        // only when that fact reached the durable Journal. A persistence
        // failure keeps the prepared allocation and its stop action alive,
        // because an unrecorded denial keeps its recovery duty.
        try {
          this.pushEvent(record, operation, 'execution.terminal', 'blocked', projection.message,
            [], projection.ownerId, projection.retryable, projection.nextAction,
            zeroEffectAdmissionDenial
              ? { error: projection, zeroEffectAdmissionDenial: true }
              : { error: projection },
            'final');
          record.rejectRelease?.(error);
        } catch (persistenceError) {
          record.rejectRelease?.(new AggregateError([error, persistenceError],
            'a zero-effect admission denial failed to persist its control fact'));
          record.release = { state: 'prepared' };
          record.allowedActions = record.stopping ? ['retry-stop'] : ['stop'];
          return;
        } finally {
          record.rejectRelease = undefined;
          record.resolveRelease = undefined;
          record.releasePending = undefined;
        }
        if (zeroEffectAdmissionDenial) {
          operation.zeroEffectAdmissionDenial = true;
          record.release = undefined;
          record.allowedActions = record.stopping ? ['retry-stop'] : ['start'];
        } else {
          record.release = { state: 'prepared' };
          record.allowedActions = record.stopping ? ['retry-stop'] : ['stop'];
        }
        return;
      }
      if (record.postCommitRecoveryPending) return;
      const startupFailureBeforeReady = executionReadyPending;
      if (startupFailureBeforeReady) {
        completeExecutionReady(false);
      }
      if (record.stopping && !startupFailureBeforeReady) return;
      if (record.state === 'stopped' || runtime?.snapshot().state === 'stopped') {
        this.finalize(record, 'stopped');
        return;
      }
      const projection: MutableRuntimeTaskError = errorFromUnknown(error);
      if (driver?.standardTurn) {
        // Canonical turn failure retains its own checkpoint/recovery stage. The
        // generic terminal path must not append a second projection checkpoint.
        // The primary typed Provider error already recorded during observe()
        // stays the task error; the settle/close failure is attached as its
        // typed cleanupError instead of overwriting the first cause.
        const primaryError: MutableRuntimeTaskError | undefined = record.error;
        const effectiveError: MutableRuntimeTaskError = primaryError ?? projection;
        record.error = effectiveError;
        record.running = false;
        record.state = 'blocked';
        record.allowedActions = [];
        record.nextStep = effectiveError.nextAction;
        const attachCleanupError = (cleanupError: unknown) => {
          const cleanup = errorFromUnknown(cleanupError);
          if (cleanup.code === effectiveError.code && cleanup.message === effectiveError.message) return;
          effectiveError.cleanupError = cleanup;
        };
        if (primaryError !== undefined) attachCleanupError(error);
        let closedProviderEvidenceRefs: readonly EvidenceRef[] = [];
        try {
          const close = await this.closeForExecution(operation.operationId, driver, []);
          if (close.state !== 'closed' || close.retained) {
            attachCleanupError(new RuntimeTaskControlError('provider.close.failed', close.ownerId ?? RUNTIME_OWNER,
              close.retained ? `provider close retained active executions in state ${close.state}` : `provider close is ${close.state}`,
              toNextActionText(close.nextAction) ?? 'inspect provider close evidence'));
          } else {
            closedProviderEvidenceRefs = close.evidenceRefs;
          }
        } catch (cleanupError) {
          attachCleanupError(cleanupError);
        }
        // The canonical tail commits this turn's checkpoint before align(). If
        // that durable fact exists, the failure is post-commit: keep the exact
        // transport cause, but mark committed-recovery instead of reporting the
        // transport close as if the turn's committed result was lost.
        const committedCheckpoint = record.checkpoint;
        if (committedCheckpoint !== undefined) {
          this.markCommittedCheckpointRecovery(record, effectiveError.nextAction);
        }
        await this.tryPersistCurrentState(record,
          `turn-pending:${record.taskId.value}:${operation.operationId.value}:${effectiveError.code}`, scope);
        if (committedCheckpoint !== undefined) {
          this.pushEvent(record, operation, 'execution.terminal', 'blocked',
            'checkpoint committed; post-commit lifecycle requires recovery',
            [...closedProviderEvidenceRefs, ...committedCheckpoint.evidenceRefs],
            effectiveError.ownerId, true, effectiveError.nextAction, { error: effectiveError }, 'final');
          return;
        }
        this.pushEvent(record, operation, 'execution.terminal', 'blocked', effectiveError.message,
          closedProviderEvidenceRefs, effectiveError.ownerId, effectiveError.retryable, effectiveError.nextAction, { error: effectiveError }, 'final');
        return;
      }
      const businessScope: ScopeRef = { organId: this.options.organId, taskId: record.taskId, cycleId: scope.cycleId };
      const errorEvidenceRef: EvidenceRef = {
        evidenceId: id('evidence', `error-${record.operationId?.value ?? 'none'}-${record.checkpointSeq + 1}`),
        kind: 'operation',
        source: RUNTIME_OWNER,
        locator: `operation/${record.operationId?.value ?? 'none'}/error`,
        scope: businessScope,
      };
      const errorEvidenceRefs = [...operation.events.filter((event) => event.kind === 'provider.error').flatMap((event) => event.evidenceRefs), errorEvidenceRef];
      const committedCheckpoint = record.checkpoint;
      const committedContext = error instanceof RuntimeContextCommitError && committedCheckpoint !== undefined;
      let committedProjection: MutableRuntimeTaskError | undefined;
      if (committedContext && committedCheckpoint) {
        committedProjection = projection;
        record.error = committedProjection;
        this.markCommittedCheckpointRecovery(record, committedProjection.nextAction);
        this.pushEvent(
          record,
          operation,
          'execution.terminal',
          'blocked',
          'checkpoint committed; post-commit lifecycle requires recovery',
          [...errorEvidenceRefs, ...committedCheckpoint.evidenceRefs],
          committedProjection.ownerId,
          true,
          committedProjection.nextAction,
          { error: committedProjection },
          'final',
        );
      } else {
        record.error = projection;
        this.pushEvent(record, operation, 'provider.error', 'failed', projection.message, [], projection.ownerId, projection.retryable, projection.nextAction);
      }
      const outcome: 'failed' | 'blocked' = 'failed';
      const runtimeState = runtime?.snapshot().state ?? 'failed';
      let cleanupEvidenceRefs: readonly EvidenceRef[] = [];
      let cleanupFailure: unknown;
      let abandonedProviderOperation = false;
      if (composition && runtimeState === 'running') {
        try {
          const closure = await composition.settle();
          cleanupEvidenceRefs = closure.evidenceRefs;
          // An ordinary settle cannot complete a fully observed waiting execution:
          // the adapter retains the provider session, so close() would reject with
          // close.pending.executions and mask the real failure. The only
          // contract-sanctioned release is the standard stop control.
          abandonedProviderOperation = closure.state === 'waiting' || closure.state === 'blocked';
        } catch (settleError) {
          cleanupFailure = settleError;
        }
      }
      if (abandonedProviderOperation && cleanupFailure === undefined) {
        try {
          const stopped = await this.stopAbandonedProviderExecution(record, operation, scope);
          cleanupEvidenceRefs = [...cleanupEvidenceRefs, ...stopped.evidenceRefs];
        } catch (stopError) {
          if (record.postCommitRecoveryPending) {
            // The stopped checkpoint is durable and the original failure stays
            // primary. Inspection settlement and Provider cleanup are attached
            // under it by the stop owner, so no second close or failure
            // checkpoint may erase that recovery obligation.
            return;
          }
          cleanupFailure = stopError;
        }
      }
      if (driver) {
        try {
          const close = await this.closeForExecution(operation.operationId, driver, [...errorEvidenceRefs, ...cleanupEvidenceRefs]);
          cleanupEvidenceRefs = [...cleanupEvidenceRefs, ...close.evidenceRefs];
          if (close.state !== 'closed') {
            throw new RuntimeTaskControlError('provider.close.failed', close.ownerId ?? RUNTIME_OWNER, `provider close is ${close.state}`, toNextActionText(close.nextAction) ?? 'inspect provider close evidence');
          }
          // A retained close means another execution still owns the shared
          // provider, so this task's provider was never actually closed. Any
          // pending cleanup failure must survive: the abandoned execution may
          // still be active, so the task stays blocked with retry-stop instead
          // of reporting a clean failure.
          if (!close.retained) cleanupFailure = undefined;
        } catch (cleanupError) {
          cleanupFailure = cleanupError;
        }
      }
      if (committedProjection && committedCheckpoint) {
        if (cleanupFailure) {
          const cleanupProjection: MutableRuntimeTaskError = errorFromUnknown(cleanupFailure);
          if (!cleanupProjection.evidenceRefs?.length && cleanupEvidenceRefs.length > 0) {
            cleanupProjection.evidenceRefs = cleanupEvidenceRefs;
          }
          committedProjection.cleanupError = cleanupProjection;
          record.error = committedProjection;
          this.pushEvent(
            record,
            operation,
            'provider.error',
            'blocked',
            cleanupProjection.message,
            cleanupEvidenceRefs,
            cleanupProjection.ownerId,
            true,
            cleanupProjection.nextAction,
            { error: committedProjection },
          );
        }
        return;
      }
      if (cleanupFailure) {
        const cleanupProjection: MutableRuntimeTaskError = errorFromUnknown(cleanupFailure);
        if (!cleanupProjection.evidenceRefs?.length && cleanupEvidenceRefs.length > 0) {
          cleanupProjection.evidenceRefs = cleanupEvidenceRefs;
        }
        // The runtime owns whether a stop control can still reach the provider
        // session: a `failed`/`unknown` runtime rejects stop (assertStopTarget),
        // RCC v3 rejects stop once the stream is terminal, and a fenced stop
        // claim left active by a failed attention publication is not retryable.
        // Ask the runtime instead of re-deriving admissibility from state, so we
        // never advertise a retry-stop that the stop lifecycle would refuse.
        const stopIsPossible = runtime?.canStartStopControl(operation.operationId) ?? false;
        projection.cleanupError = cleanupProjection;
        record.error = projection;
        record.state = 'blocked';
        record.running = stopIsPossible;
        record.stopping = stopIsPossible;
        record.currentState = '失败收拢未完成';
        record.nextStep = cleanupProjection.nextAction;
        record.allowedActions = stopIsPossible ? ['retry-stop'] : [];
        record.updatedAt = this.now().toISOString();
        this.pushEvent(
          record,
          operation,
          'provider.error',
          'blocked',
          cleanupProjection.message,
          cleanupEvidenceRefs,
          cleanupProjection.ownerId,
          true,
          cleanupProjection.nextAction,
          { error: projection },
        );
        try {
          await this.commitBusinessCheckpoint(record, scope, 'blocked', errorEvidenceRefs);
        } catch (checkpointError) {
          const checkpointProjection = errorFromUnknown(checkpointError);
          record.error = checkpointProjection;
          record.nextStep = checkpointProjection.nextAction;
        }
        return;
      }
      // This task execution has terminated with no residual stop or retry-stop
      // duty (including retained-close and no-driver paths). Clear the
      // runtime-time ['stop'] so the settled projection reports ['start']
      // (or [] once blocked).
      record.allowedActions = [];
      try {
        await this.commitBusinessCheckpoint(record, scope, outcome, errorEvidenceRefs);
      } catch (checkpointError) {
        const checkpointProjection = errorFromUnknown(checkpointError);
        record.error = checkpointProjection;
        this.pushEvent(
          record,
          operation,
          'provider.error',
          'blocked',
          checkpointProjection.message,
          [],
          checkpointProjection.ownerId,
          true,
          checkpointProjection.nextAction,
          { error: checkpointProjection },
        );
        this.finalize(record, 'blocked');
        return;
      }
      this.pushEvent(
        record,
        operation,
        'execution.terminal',
        outcome,
        projection.message,
        [...errorEvidenceRefs, ...cleanupEvidenceRefs],
        projection.ownerId,
        projection.retryable,
        projection.nextAction,
        { error: projection },
        'final',
      );
      this.finalize(record, outcome);
    } finally {
      if (!(record.stopping && record.release?.state === 'prepared')) {
        record.rejectRelease?.(new RuntimeTaskControlError('execution.not.released', RUNTIME_OWNER,
          'execution ended without release', 'inspect execution admission responsibility'));
        record.rejectRelease = undefined;
        record.resolveRelease = undefined;
      }
      completeExecutionReady(false);
      this.activeExecutions.delete(operation.operationId.value);
      delete operation.executionCompletion;
    }
  }

  private async waitForTransientRetry(
    record: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
    input: Pick<RuntimeTransientRetryWaitInput, 'delayMs' | 'deadlineAt' | 'attemptNumber'>,
  ): Promise<boolean> {
    if (!this.transientRetryIdentityCurrent(record, operation, scope)) return false;
    const controller = new AbortController();
    const cancel = () => controller.abort();
    record.transientRetryCancel = cancel;
    const wait = this.options.transientRetryWaiter ?? waitForTransientRetryTimer;
    try {
      const scheduled = wait({
        ...input,
        taskId: record.taskId,
        operationId: operation.operationId,
        executionEpoch: operation.executionEpoch,
        signal: controller.signal,
      }).then(() => true, (error: unknown) => {
        if (controller.signal.aborted) return false;
        throw error;
      });
      await Promise.race([
        scheduled,
        new Promise<false>((resolve) => {
          if (controller.signal.aborted) resolve(false);
          else controller.signal.addEventListener('abort', () => resolve(false), { once: true });
        }),
      ]);
    } finally {
      if (record.transientRetryCancel === cancel) {
        record.transientRetryCancel = undefined;
      }
    }
    return this.transientRetryIdentityCurrent(record, operation, scope) && !controller.signal.aborted;
  }

  /**
   * Completes a stop requested during backoff before any retry request exists.
   * The failed start proved that no Provider session was acquired for the retry,
   * so the checkpoint owner records a stopped execution without inventing a
   * Provider stop receipt or settling an absent session.
   */
  private async completeTransientRetryStop(
    record: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
    failure: RuntimeTaskError,
    cancelledAttemptNumber: number,
    retryDelayMs: number,
    maxAttempts: number,
  ): Promise<void> {
    const stopReason = record.stopControl?.reason ?? 'operator-stop';
    const failureEvidence = failure.evidenceRefs ?? [];
    this.pushEvent(
      record,
      operation,
      'execution.retry',
      'cancelled',
      `已停止等待，第 ${cancelledAttemptNumber} 次请求未发送（上次失败：${failure.message}）`,
      failureEvidence,
      failure.ownerId,
      false,
      'inspect the stopped execution',
      {
        error: failure,
        occurredAt: this.now().toISOString(),
        retry: { retryDelayMs, maxAttempts },
      },
    );
    const recovery = { failure, scope };
    record.transientRetryStopRecovery = recovery;
    try {
      await this.recoverTransientRetryStopOnce(record, operation, recovery);
    } catch {
      // A failed settle is retained below the original Provider failure by the
      // shared recovery owner; the execution tail still has to finish so the
      // public stop call observes that typed blocked state.
    }
  }

  /**
   * Claims the recovery before yielding. Overlapping public retry-stop calls
   * await this exact promise, so only one close/terminal owner can exist for an
   * operation even when both callers entered before the first await resolved.
   */
  private recoverTransientRetryStopOnce(
    record: TaskRecord,
    operation: OperationRecord,
    recovery: NonNullable<TaskRecord['transientRetryStopRecovery']>,
  ): Promise<void> {
    const existing = record.transientRetryStopCompletion;
    if (existing !== undefined) return existing;
    let completion!: Promise<void>;
    completion = this.recoverTransientRetryStop(record, operation, recovery)
      .catch((error: unknown) => {
        this.retainTransientRetryStopFailure(record, operation, recovery, error);
        throw error;
      })
      .finally(() => {
        if (record.transientRetryStopCompletion === completion) {
          record.transientRetryStopCompletion = undefined;
        }
      });
    record.transientRetryStopCompletion = completion;
    return completion;
  }

  private persistTransientRetryStopSettlement(
    record: TaskRecord,
    operation: OperationRecord,
    recovery: NonNullable<TaskRecord['transientRetryStopRecovery']>,
    state: Extract<RuntimeTaskJournalRecord, { readonly kind: 'operation.stop-settlement' }>['state'],
    obligations: readonly RuntimeTransientRetryStopObligation[],
    stopControl: NonNullable<TaskRecord['stopControl']> = record.stopControl
      ?? { reason: 'operator-stop', actorKind: 'human-operator' },
    providerClose?: RuntimeTransientRetryProviderClose,
  ): void {
    this.journal?.append({
      kind: 'operation.stop-settlement',
      taskId: record.taskId,
      operationId: operation.operationId,
      executionEpoch: operation.executionEpoch,
      scope: recovery.scope,
      state,
      obligations: [...obligations],
      stopControl,
      failure: recovery.failure,
      ...(providerClose === undefined ? {} : { providerClose: providerClose }),
      occurredAt: this.now().toISOString(),
    });
  }

  /** Shared stop-owner path for the initial cancellation and its public recovery. */
  private async recoverTransientRetryStop(
    record: TaskRecord,
    operation: OperationRecord,
    recovery: NonNullable<TaskRecord['transientRetryStopRecovery']>,
  ): Promise<void> {
    const scope = recovery.scope;
    const stoppedCheckpoint = record.checkpoint?.outcome === 'stopped'
      && sameCheckpointBusinessScope(scope, record.checkpoint.scope)
      ? record.checkpoint
      : undefined;
    record.checkpointBoundary ??= new ContextCheckpointBoundary(
      this.options.checkpointStoreFor(record.taskId, scope.cycleId!),
      this.now,
    );
    if (!stoppedCheckpoint) {
      await this.commitBusinessCheckpoint(
        record,
        scope,
        'stopped',
        [],
        record.stopControl?.reason ?? 'operator-stop',
      );
    }
    const checkpoint = record.checkpoint!;
    if (recovery.providerClose === undefined) {
      this.persistTransientRetryStopSettlement(
        record,
        operation,
        recovery,
        'checkpoint-committed',
        ['inspection-stop-settlement', 'provider-close', 'stopped-terminal'],
      );
      await this.settleInspectionStopAfterCommit(record, operation, checkpoint.evidenceRefs, 'regular');
    }
    let closed = recovery.providerClose;
    if (closed === undefined) {
      const allocation = operation.allocation;
      let candidate: RuntimeTransientRetryProviderClose;
      const retainedClose = this.options.closeRetainedTransientRetryProvider;
      if (record.driver !== undefined) {
        try {
          if (retainedClose === undefined) {
            candidate = await this.closeForExecution(operation.operationId, record.driver, checkpoint.evidenceRefs);
          } else {
            // The live driver still owns the original acquisition and its
            // prepareCapture/close sequence. Remove only this operation so an
            // unrelated active execution does not suppress this close.
            this.activeExecutions.delete(operation.operationId.value);
            const result = await record.driver.close();
            candidate = {
              state: result.state,
              evidenceRefs: result.evidenceRefs,
              ownerId: result.ownerId,
              nextAction: result.nextAction,
              retained: false,
            };
          }
        } catch (error) {
          const projection = errorFromUnknown(error);
          throw new RuntimeTaskControlError(
            'provider.close.failed',
            projection.ownerId,
            projection.message,
            projection.nextAction,
          );
        }
      } else if (retainedClose !== undefined) {
        if (allocation === undefined) {
          throw new RuntimeTaskControlError(
            'provider.close.allocation.missing',
            RUNTIME_OWNER,
            'stopped retry execution has no durable allocation for provider close',
            'inspect the stopped retry resource',
          );
        }
        try {
          const result = await retainedClose(allocation);
          candidate = {
            state: result.state,
            evidenceRefs: result.evidenceRefs,
            ownerId: result.ownerId,
            nextAction: result.nextAction,
            retained: false,
          };
        } catch (error) {
          if (error instanceof RuntimeTaskControlError) throw error;
          const projection = errorFromUnknown(error);
          throw new RuntimeTaskControlError(
            'provider.close.failed',
            projection.ownerId,
            projection.message,
            projection.nextAction,
          );
        }
      } else {
        throw new RuntimeTaskControlError(
          'provider.close.port.missing',
          RUNTIME_OWNER,
          'cold stopped retry execution has no retained provider close port',
          'bind closeRetainedTransientRetryProvider for the original allocation',
        );
      }
      if (candidate.state !== 'closed' || candidate.retained) {
        throw new RuntimeTaskControlError(
          'provider.close.failed',
          candidate.ownerId ?? RUNTIME_OWNER,
          candidate.retained
            ? `provider close retained active executions in state ${candidate.state}`
            : `provider close is ${candidate.state}`,
          toNextActionText(candidate.nextAction) ?? 'inspect provider close evidence',
        );
      }
      this.persistTransientRetryStopSettlement(
        record,
        operation,
        recovery,
        'provider-closed',
        ['stopped-terminal'],
        undefined,
        candidate,
      );
      record.transientRetryStopRecovery = { ...recovery, providerClose: candidate };
      closed = candidate;
    }
    const hasTerminal = operation.events.some((event) =>
      event.kind === 'execution.terminal'
      && event.state === 'stopped'
      && event.terminalPhase === 'final',
    );
    if (!hasTerminal) {
      this.pushEvent(
        record,
        operation,
        'execution.terminal',
        'stopped',
        `execution stopped during transient retry backoff (${record.stopControl?.reason ?? 'operator-stop'})`,
        [...checkpoint.evidenceRefs, ...closed.evidenceRefs],
        undefined,
        false,
        undefined,
        undefined,
        'final',
      );
    }
    this.persistTransientRetryStopSettlement(record, operation, recovery, 'settled', []);
    record.transientRetryStopRecovery = undefined;
    record.postCommitRecoveryPending = false;
    this.finalize(record, 'stopped');
  }

  private retainTransientRetryStopFailure(
    record: TaskRecord,
    operation: OperationRecord,
    recovery: NonNullable<TaskRecord['transientRetryStopRecovery']>,
    failure: unknown,
  ): void {
    const cleanup = errorFromUnknown(failure);
    const durableRecovery = record.transientRetryStopRecovery?.providerClose !== undefined
      ? record.transientRetryStopRecovery
      : recovery;
    const previousCleanup = durableRecovery.failure.cleanupError;
    const primary: RuntimeTaskError = {
      ...durableRecovery.failure,
      cleanupError: previousCleanup === undefined
        ? cleanup
        : appendInspectionError(cleanup, previousCleanup),
    };
    const checkpointCommitted = record.checkpoint?.outcome === 'stopped'
      && sameCheckpointBusinessScope(durableRecovery.scope, record.checkpoint.scope);
    record.transientRetryStopRecovery = {
      failure: primary,
      scope: durableRecovery.scope,
      ...(durableRecovery.providerClose === undefined ? {} : { providerClose: durableRecovery.providerClose }),
    };
    record.error = primary;
    record.state = 'blocked';
    record.running = false;
    record.stopping = true;
    record.allowedActions = ['retry-stop'];
    record.nextStep = cleanup.nextAction;
    record.updatedAt = this.now().toISOString();
    if (checkpointCommitted) {
      this.markCommittedCheckpointRecovery(record, cleanup.nextAction);
      record.stopping = true;
      record.allowedActions = ['retry-stop'];
      record.currentState = durableRecovery.providerClose !== undefined
        ? '停止与资源已提交，终态待发布'
        : '停止已提交，资源收拢未完成';
    } else {
      record.postCommitRecoveryPending = false;
      record.currentState = '停止未提交，可重试收拢';
    }
    this.persistTransientRetryStopSettlement(
      record,
      operation,
      record.transientRetryStopRecovery,
      durableRecovery.providerClose !== undefined
        ? 'provider-closed'
        : checkpointCommitted ? 'checkpoint-committed' : 'pending',
      durableRecovery.providerClose !== undefined
        ? ['stopped-terminal']
        : checkpointCommitted
          ? ['inspection-stop-settlement', 'provider-close', 'stopped-terminal']
          : ['stopped-checkpoint', 'inspection-stop-settlement', 'provider-close', 'stopped-terminal'],
      undefined,
      durableRecovery.providerClose,
    );
    this.pushEvent(
      record,
      operation,
      'provider.error',
      'blocked',
      cleanup.message,
      cleanup.evidenceRefs ?? [],
      cleanup.ownerId,
      true,
      cleanup.nextAction,
      { error: primary },
    );
  }

  private transientRetryIdentityCurrent(
    record: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
  ): boolean {
    return !record.stopping
      && !record.postCommitRecoveryPending
      && record.operationId?.value === operation.operationId.value
      && record.executionEpoch === operation.executionEpoch
      && record.cycleId?.value === scope.cycleId?.value;
  }

  private async closeForExecution(
    operationId: OperationId,
    driver: RuntimeExecutionDriver,
    evidenceRefs: readonly EvidenceRef[],
  ): Promise<Pick<ProviderCloseResult, 'state' | 'evidenceRefs' | 'ownerId' | 'nextAction'> & { readonly retained: boolean }> {
    this.activeExecutions.delete(operationId.value);
    if (this.activeExecutions.size > 0) {
      return { state: 'closed', evidenceRefs, retained: true };
    }
    const result = await driver.close();
    return {
      state: result.state,
      evidenceRefs: result.evidenceRefs,
      retained: false,
      ownerId: result.ownerId,
      nextAction: result.nextAction,
    };
  }

  /**
   * Releases a provider execution that an ordinary settle left `waiting`/`blocked`.
   * The adapter keeps the session for a non-final settlement, so the failure
   * cleanup must drive the standard stop control (requestStop -> settle) to reach
   * a final `stopped` closure. The stop is resource release only; the task still
   * terminates as `failed` with its original error.
   */
  private async stopAbandonedProviderExecution(
    record: TaskRecord,
    operation: OperationRecord,
    executionScope: ScopeRef,
  ): Promise<{ readonly checkpoint: Checkpoint; readonly evidenceRefs: readonly EvidenceRef[] }> {
    if (!record.runtime || !record.driver || !record.composition || !record.operationId || !record.executionEpoch) {
      throw new RuntimeTaskControlError('task.not.recoverable', RUNTIME_OWNER, 'abandoned provider execution has no bound runtime', 'start a new execution');
    }
    const stopScope: ScopeRef = { ...executionScope };
    const recoveryStateRef: EvidenceRef = {
      evidenceId: id('evidence', `recovery-${record.operationId.value}`),
      kind: 'operation',
      source: RUNTIME_OWNER,
      locator: `operation/${record.operationId.value}/recovery`,
      scope: stopScope,
    };
    const runtimeState = record.runtime.snapshot().state;
    const stopRequestState = runtimeState === 'admitted' || runtimeState === 'running' || runtimeState === 'waiting' || runtimeState === 'blocked'
      ? runtimeState
      : 'blocked';
    const command: RequestStopCommand = {
      source: 'control',
      command: 'steer.request-stop',
      actorKind: 'harness-control',
      hasStopPermission: true,
      organId: this.options.organId,
      taskId: record.taskId,
      executionEpoch: record.executionEpoch,
      currentState: stopRequestState,
      runtimeId: this.runtimeId(record.operationId),
    };
    try {
      const result = await executeStopControl({
        command,
        driver: record.driver,
        checkpointPort: record.composition.checkpointCommitPort(record.checkpoint ?? null),
        attentionPort: this.options.attentionPort,
        currentOrganId: this.options.organId,
        currentTaskId: record.taskId,
        currentEpoch: record.executionEpoch,
        operationId: record.operationId,
        scope: stopScope,
        cycleId: executionScope.cycleId!,
        ownerId: RUNTIME_OWNER,
        previousCheckpoint: record.checkpoint ?? null,
        checkpointSeq: record.checkpointSeq + 1,
        directiveRevision: record.directiveRevision,
        stopReason: 'failure-cleanup',
        recoveryStateRef,
        runtime: record.runtime,
      });
      if (result.state !== 'stopped') {
        throw new RuntimeTaskControlError('stop.failed', result.ownerId, 'abandoned provider execution did not reach stopped', toNextActionText(result.nextAction) ?? 'retry stop settlement');
      }
      record.checkpoint = result.checkpoint;
      record.checkpointSeq = result.checkpoint.seq;
      record.checkpointReceipt = result.receipt;
      this.pushEvent(record, operation, 'checkpoint.committed', 'stopped', 'failure cleanup released the abandoned provider execution', result.checkpoint.evidenceRefs);
      await this.settleInspectionStopAfterCommit(record, operation, result.closure.evidenceRefs, 'abandoned');
      return { checkpoint: result.checkpoint, evidenceRefs: result.closure.evidenceRefs };
    } catch (error) {
      if (error instanceof StopSettlementCommitError && error.checkpointCommitted && error.recovery) {
        await this.throwCommittedStopRecovery(record, operation, error, error.recovery);
      }
      throw error instanceof RuntimeTaskControlError
        ? error
        : new RuntimeTaskControlError('stop.failed', RUNTIME_OWNER, error instanceof Error ? error.message : String(error), 'inspect the provider stop settlement');
    }
  }

  private async recordProviderEvent(record: TaskRecord, operation: OperationRecord, event: ProviderEvent): Promise<void> {
    const executionFact = event.toolResult?.executionFact;
    if (executionFact !== undefined) {
      const result = event.toolResult!;
      const invocation = operation.events.find((candidate) => (
        candidate.kind === 'provider.tool' && candidate.callId === result.callId
      ));
      if (event.taskId.value !== record.taskId.value
        || event.operationId.value !== operation.operationId.value
        || event.executionEpoch !== operation.executionEpoch
        || result.taskId.value !== record.taskId.value
        || result.operationId.value !== operation.operationId.value
        || result.executionEpoch !== operation.executionEpoch) {
        throw new Error('provider tool execution fact does not match the current operation identity');
      }
      if (invocation === undefined
        || invocation.toolId !== result.toolId
        || invocation.requestId === undefined
        || event.requestId !== invocation.requestId) {
        throw new Error('provider tool execution fact does not match its operation-owned request and call');
      }
      // Provider owns binding and route provenance; the invocation event owns
      // the request/call context. Validate the attached public shape and its
      // result envelope before adding the fact to this runtime projection.
      validateProviderEvent(event, executionFact.identity);
    }
    const kind = runtimeProviderEventKind(event);
    const state = event.terminalState ?? (event.error ? 'failed' : event.kind);
    const summary = providerEventSummary(event);
    const error = event.kind === 'error' && event.error ? providerErrorProjection(event.error) : undefined;
    let taskOutput: string | undefined;
    if (event.kind === 'output') {
      if (event.summary !== undefined) {
        record.output = appendOutput(record.output, event.summary);
        taskOutput = record.output;
      }
      record.updatedAt = this.now().toISOString();
    }
    await this.commitAcceptedPublicOutput(record, operation, event);
    const toolProjection = event.toolCall !== undefined
      ? {
        callId: event.toolCall.callId,
        toolId: event.toolCall.toolId,
        arguments: event.toolCall.arguments,
      }
      : event.toolResult !== undefined
        ? {
          callId: event.toolResult.callId,
          toolId: event.toolResult.toolId,
          status: event.toolResult.status,
          ...(event.toolResult.outputRef === undefined ? {} : { outputRef: event.toolResult.outputRef }),
          ...(event.toolResult.outputDigest === undefined ? {} : { outputDigest: event.toolResult.outputDigest }),
          ...(executionFact === undefined ? {} : { executionFact }),
          ...(event.toolResult.error === undefined ? {} : { error: providerErrorProjection(event.toolResult.error) }),
        }
        : undefined;
    const outputRefs = event.outputRefs;
    this.pushEvent(
      record,
      operation,
      kind,
      state,
      summary,
      event.evidenceRefs,
      event.ownerId,
      event.error ? event.error.retryable === 'retryable' : undefined,
      toNextActionText(event.nextAction),
      {
        taskOutput,
        error,
        // The provider binding reported this identity on the event itself. Carry
        // it verbatim; when the provider reported none, no turn id is added.
        turn: {
          ...(event.turnId === undefined ? {} : { turnId: event.turnId }),
          ...(event.requestId === undefined ? {} : { requestId: event.requestId }),
          ...(event.parentRequestId === undefined ? {} : { parentRequestId: event.parentRequestId }),
          ...(event.occurredAt === undefined ? {} : { occurredAt: event.occurredAt }),
        },
        tool: toolProjection,
        ...(event.externalResponseId === undefined ? {} : { externalResponseId: event.externalResponseId }),
        ...(event.responseModel === undefined ? {} : { responseModel: event.responseModel }),
        ...(outputRefs === undefined ? {} : { outputRefs }),
        ...(event.kind === 'output'
          ? (() => {
            const rawText = typeof event.summary === 'string' ? event.summary : '';
            const isWrapperRef = Array.isArray(outputRefs) && outputRefs.length > 0 && outputRefs.every((ref) =>
              ref.includes(':response.function_call_arguments.done:'));
            if (rawText.trim().length > 0) return { unprojected: false };
            if (rawText.length > 0 && !isWrapperRef) return { rawText, unprojected: false };
            return { unprojected: true };
          })()
          : {}),
      },
      event.kind === 'terminal' ? 'provider' : undefined,
    );
    if (event.kind === 'tool') record.currentNode = RUNTIME_NODE_MARKERS.providerTool;
    if (event.kind === 'model') record.currentNode = RUNTIME_NODE_MARKERS.providerModel;
    if (error) record.error = error;
  }

  /**
   * Commits the canonical public output for one accepted Provider event.
   *
   * A native standard-turn execution owns its public result through the typed
   * accepted delivery, so its Provider output/drain stays process observation
   * and is never committed as the canonical body. The split is the real driver
   * lifecycle identity, never event text or metadata. Other execution kinds keep
   * the existing Provider output publication contract.
   */
  private async commitAcceptedPublicOutput(record: TaskRecord, operation: OperationRecord, event: ProviderEvent): Promise<void> {
    if (event.kind !== 'output') return;
    if (record.driver?.standardTurn !== undefined) return;
    const text = event.summary;
    if (text === undefined || text.length === 0) return;
    const storeFor = this.options.publicOutputStoreFor;
    if (storeFor === undefined) return;
    const scope = this.scopes.get(operation.operationId.value);
    const cycleId = scope?.cycleId;
    if (!scope || !cycleId) {
      record.publicOutput = this.unknownPublicOutput(record.publicOutput);
      return;
    }
    const binding: PublicOutputBinding = {
      scope,
      executionEpoch: operation.executionEpoch,
      ...(event.turnId === undefined ? {} : { providerTurnId: event.turnId }),
      ...(event.requestId === undefined ? {} : { requestId: event.requestId }),
    };
    const candidate: PublicOutputCandidate = { binding, sourceId: event.eventId, text };
    record.publicOutput = this.pendingPublicOutput(record.publicOutput);
    try {
      const store = storeFor(record.taskId, cycleId);
      await store.commitPublicOutput(candidate);
      record.publicOutput = await store.readPublicOutputs(this.publicOutputSelection(scope, operation.executionEpoch));
    } catch (error) {
      record.publicOutput = this.unknownPublicOutput(record.publicOutput);
      if (record.error === undefined) {
        record.error = {
          code: 'public-output.commit.failed', ownerId: RUNTIME_OWNER,
          message: error instanceof Error ? error.message : String(error), retryable: false,
          nextAction: 'inspect the public-output journal and retry the same candidate',
        };
      }
    }
  }

  private unknownPublicOutput(current: PublicOutputPublication | undefined): PublicOutputPublication {
    return { state: 'unknown', commits: current?.commits ?? [],
      ...(current?.publicCommitWatermark === undefined ? {} : { publicCommitWatermark: current.publicCommitWatermark }) };
  }

  private pendingPublicOutput(current: PublicOutputPublication | undefined): PublicOutputPublication {
    return { state: 'pending', commits: current?.commits ?? [],
      ...(current?.publicCommitWatermark === undefined ? {} : { publicCommitWatermark: current.publicCommitWatermark }) };
  }

  private publicOutputSelection(scope: ScopeRef, executionEpoch: number): PublicOutputBinding {
    return { scope, executionEpoch };
  }

  private async hydratePublicOutput(task: TaskRecord, scope: ScopeRef, checkpointEpoch?: number): Promise<void> {
    const storeFor = this.options.publicOutputStoreFor;
    if (storeFor === undefined || !scope.cycleId) return;
    // Keep the original business scope. A validated current-operation checkpoint
    // selects its physical epoch; otherwise retain the typed allocation binding.
    const operation = task.operationId === undefined ? undefined : this.operations.get(task.operationId.value);
    const executionEpoch = checkpointEpoch ?? operation?.executionEpoch;
    if (executionEpoch === undefined) {
      task.publicOutput = this.unknownPublicOutput(task.publicOutput);
      return;
    }
    const binding = this.publicOutputSelection(scope, executionEpoch);
    try {
      task.publicOutput = await storeFor(task.taskId, scope.cycleId).readPublicOutputs(binding);
    } catch {
      task.publicOutput = this.unknownPublicOutput(task.publicOutput);
    }
  }

  private async commitBusinessCheckpoint(
    record: TaskRecord,
    executionScope: ScopeRef,
    outcome: string,
    extraEvidenceRefs: readonly EvidenceRef[] = [],
    stopReason?: string,
  ): Promise<void> {
    const checkpointOutcome = (['succeeded', 'waiting', 'blocked', 'failed', 'cancelled', 'stopped', 'unknown'] as const).find((candidate) => candidate === outcome) ?? 'unknown';
    // A checkpoint committed out of band (stop-control cleanup or a child
    // assembly) can be the real predecessor even though this record has not
    // observed it yet. Locate it first, then derive the business scope from the
    // refreshed record: a non-stopped checkpoint must keep the same operation
    // identity as its predecessor, so inheriting from the stale record would
    // link to a predecessor carrying an operation id this scope dropped.
    const store = this.options.checkpointStoreFor(record.taskId, executionScope.cycleId!);
    const observedOperationId = record.checkpoint?.scope.operationId;
    const observedScope: ScopeRef = observedOperationId === undefined
      ? { organId: this.options.organId, taskId: record.taskId, cycleId: executionScope.cycleId }
      : { organId: this.options.organId, taskId: record.taskId, cycleId: executionScope.cycleId, operationId: observedOperationId };
    const latestInStore = await store.readLatest(observedScope) ?? await store.readLatest(executionScope);
    if (latestInStore && latestInStore.checkpoint.seq > record.checkpointSeq) {
      record.checkpoint = latestInStore.checkpoint;
      record.checkpointSeq = latestInStore.checkpoint.seq;
    }
    const inheritedOperationId = record.checkpoint?.scope.operationId;
    const businessScope: ScopeRef = inheritedOperationId === undefined
      ? { organId: this.options.organId, taskId: record.taskId, cycleId: executionScope.cycleId }
      : { organId: this.options.organId, taskId: record.taskId, cycleId: executionScope.cycleId, operationId: inheritedOperationId };
    const alignEvidenceScope = (ref: EvidenceRef): EvidenceRef => {
      if (inheritedOperationId === undefined || ref.scope.operationId !== undefined) return ref;
      if (!sameId(ref.scope.organId, businessScope.organId)
        || !sameId(ref.scope.taskId, businessScope.taskId)
        || !sameId(ref.scope.cycleId, businessScope.cycleId)) return ref;
      return { ...ref, scope: businessScope };
    };
    const recoveryStateRef: EvidenceRef = {
      evidenceId: id('evidence', `recovery-${record.operationId?.value ?? 'none'}-${record.checkpointSeq + 1}`),
      kind: 'operation',
      source: RUNTIME_OWNER,
      locator: `operation/${record.operationId?.value ?? 'none'}/checkpoint-recovery`,
      scope: businessScope,
    };
    const checkpointRef: EvidenceRef = {
      evidenceId: id('evidence', `checkpoint-${record.operationId?.value ?? 'none'}-${record.checkpointSeq + 1}`),
      kind: 'operation',
      source: RUNTIME_OWNER,
      locator: `operation/${record.operationId?.value ?? 'none'}/checkpoint`,
      scope: businessScope,
    };
    const evidence: readonly EvidenceRef[] = [checkpointRef, ...extraEvidenceRefs.map(alignEvidenceScope)];
    const next: NextAction = checkpointOutcome === 'waiting'
      ? { kind: 'wait', ref: `recovery-${record.operationId?.value ?? 'none'}` }
      : checkpointOutcome === 'failed' || checkpointOutcome === 'blocked' || checkpointOutcome === 'unknown'
        ? { kind: 'recover', ref: `task://${record.taskId.value}/recovery` }
        : checkpointOutcome === 'cancelled' || checkpointOutcome === 'stopped'
          ? { kind: 'stop', ref: stopReason ?? `task://${record.taskId.value}/terminal` }
          : { kind: 'continue', ref: `task://${record.taskId.value}/next` };
    const checkpoint: Checkpoint = {
      // The checkpoint sequence is per task, but execution epochs reuse the
      // same task id. Include the epoch so a later execution cannot commit
      // under the same checkpoint identity as an earlier epoch; each epoch
      // still keeps its own root sequence (seq 1, no predecessor).
      id: id('checkpoint', `checkpoint-${record.taskId.value}-${record.executionEpoch ?? 1}-${record.checkpointSeq + 1}`),
      scope: businessScope,
      cycleId: businessScope.cycleId!,
      seq: record.checkpointSeq + 1,
      previousCheckpointId: record.checkpoint?.id ?? null,
      directiveRevision: record.directiveRevision,
      executionEpoch: record.executionEpoch ?? 1,
      outcome: checkpointOutcome,
      summary: `execution ${outcome}`,
      recoveryStateRef,
      evidenceRefs: evidence,
      next,
    };
    if (!record.composition && !record.checkpointBoundary) {
      throw new RuntimeTaskControlError(
        'execution.composition.missing',
        RUNTIME_OWNER,
        'execution composition is missing at checkpoint commit boundary',
        'start a new execution through the UI runtime entry',
      );
    }
    let committed: RuntimeContextCommitResult;
    try {
      committed = record.composition
        ? await record.composition.commitCheckpoint(checkpoint, record.checkpoint ?? null)
        : await record.checkpointBoundary!.commit(checkpoint, record.checkpoint ?? null);
    } catch (error) {
      if (error instanceof RuntimeContextCommitError) {
        this.recordCommittedCheckpoint(record, error.committed, checkpointOutcome);
      }
      throw error;
    }
    const previousCheckpoint = record.checkpoint ?? null;
    this.recordCommittedCheckpoint(record, committed, checkpointOutcome);
    if (this.options.checkpointBoundary) {
      try {
        await this.options.checkpointBoundary.publish({
          checkpoint: committed.checkpoint,
          previous: previousCheckpoint,
          ...(committed.recordDigest === undefined ? {} : { recordDigest: committed.recordDigest }),
        });
      } catch (error) {
        throw new RuntimeContextCommitError(committed, error);
      }
    }
  }

  private recordCommittedCheckpoint(
    record: TaskRecord,
    committed: RuntimeContextCommitResult,
    outcome: Checkpoint['outcome'],
  ): void {
    record.checkpoint = committed.checkpoint;
    record.checkpointSeq = committed.checkpoint.seq;
    record.checkpointReceipt = committed.receipt;
    const operation = record.operationId ? this.operations.get(record.operationId.value) : undefined;
    if (operation) this.pushEvent(record, operation, 'checkpoint.committed', outcome, committed.checkpoint.summary, committed.checkpoint.evidenceRefs);
  }

  private markCommittedCheckpointRecovery(record: TaskRecord, nextAction: string): void {
    record.postCommitRecoveryPending = true;
    record.state = 'blocked';
    record.running = false;
    record.stopping = false;
    record.allowedActions = [];
    record.currentState = 'checkpoint 已提交，等待恢复';
    record.nextStep = nextAction;
    record.currentNode = RUNTIME_NODE_MARKERS.checkpointCommit;
    record.updatedAt = this.now().toISOString();
  }

  private async throwCommittedStopRecovery(
    record: TaskRecord,
    operation: OperationRecord,
    error: StopSettlementCommitError,
    recovery: StopSettlementRecovery,
  ): Promise<never> {
    const projection = recoveryProjection(recovery);
    const committedProjection: MutableRuntimeTaskError = projection;
    record.checkpoint = error.prepared.checkpoint;
    record.checkpointSeq = error.prepared.checkpoint.seq;
    record.checkpointReceipt = error.receipt;
    record.error = committedProjection;
    this.markCommittedCheckpointRecovery(record, committedProjection.nextAction);
    if (this.options.inspectionStop) try {
      const exact = await this.readInspectionStopExact(record);
      await this.settleInspectionStopRecord(record, exact);
    } catch (inspectionFailure) {
      const inspectionProjection = errorFromUnknown(inspectionFailure);
      record.error = appendInspectionError(record.error, {
        ...inspectionProjection,
        code: inspectionProjection.code === 'inspection.stop-settlement.pending'
          ? inspectionProjection.code : 'inspection.stop-settlement.failed',
      });
    }
    this.pushEvent(
      record,
      operation,
      'execution.terminal',
      'blocked',
      'stopped checkpoint committed; post-commit lifecycle requires recovery',
      [...error.prepared.checkpoint.evidenceRefs, ...error.prepared.closure.evidenceRefs],
      committedProjection.ownerId,
      true,
      committedProjection.nextAction,
      { error: record.error },
      'final',
    );
    let cleanupError: RuntimeTaskError | undefined;
    if (record.driver) {
      try {
        const close = await this.closeForExecution(
          operation.operationId,
          record.driver,
          [...error.prepared.checkpoint.evidenceRefs, ...error.prepared.closure.evidenceRefs],
        );
        if (close.state !== 'closed') {
          cleanupError = {
            code: 'provider.close.failed',
            ownerId: close.ownerId ?? RUNTIME_OWNER,
            message: `provider close is ${close.state}`,
            retryable: false,
            nextAction: toNextActionText(close.nextAction) ?? 'inspect provider close evidence',
            evidenceRefs: close.evidenceRefs,
          };
        }
      } catch (failure) {
        cleanupError = errorFromUnknown(failure);
      }
    }
    if (cleanupError) {
      committedProjection.cleanupError = appendInspectionError(record.error?.cleanupError, cleanupError);
      record.error = committedProjection;
      this.pushEvent(
        record,
        operation,
        'provider.error',
        'blocked',
        cleanupError.message,
        cleanupError.evidenceRefs ?? [],
        cleanupError.ownerId,
        true,
        cleanupError.nextAction,
        { error: committedProjection },
      );
    }
    throw new RuntimeTaskControlError(
      'execution.context-commit-hook.blocked',
      projection.ownerId,
      projection.message,
      projection.nextAction,
    );
  }

  private finalize(record: TaskRecord, state: LifecycleState): void {
    record.releasePending = undefined;
    record.release = undefined;
    record.advancingTurn = false;
    record.state = state;
    record.running = false;
    record.stopping = false;
    record.currentState = lifecycleStateLabel(state);
    record.currentNode = state === 'stopped' ? RUNTIME_NODE_MARKERS.checkpointCommit : record.currentNode;
    applySettledTaskProjection(record, '查看任务详情');
    record.updatedAt = this.now().toISOString();
    if (record.operationId) this.scopes.delete(record.operationId.value);
  }

  private async readInspectionStopExact(record: TaskRecord): Promise<CommittedCheckpointRecord> {
    const checkpoint = record.checkpoint;
    if (!checkpoint) {
      throw new RuntimeTaskControlError('inspection.stop-settlement.failed', RUNTIME_OWNER,
        'inspection stop settlement has no committed checkpoint', 'settle the stop before reading its inspection state');
    }
    const scope = checkpoint.scope;
    const store = this.options.checkpointStoreFor(record.taskId, checkpoint.cycleId);
    const exact = await store.readCommitted(scope, checkpoint.id);
    if (exact === null || !sameCheckpoint(exact.checkpoint, checkpoint)) {
      throw new RuntimeTaskControlError('inspection.stop-settlement.failed', RUNTIME_OWNER,
        'stopped checkpoint exact committed record is absent or changed', 'inspect the checkpoint journal before claiming a stop settlement');
    }
    return exact;
  }

  private async settleInspectionStopRecord(record: TaskRecord, exact: CommittedCheckpointRecord): Promise<void> {
    if (this.options.inspectionStop === undefined || exact.checkpoint.outcome !== 'stopped') return;
    try {
      const completion = await this.options.inspectionStop.settleStop({ checkpoint: exact });
      if (completion.state !== 'complete' && completion.state !== 'not-applicable') {
        throw new RuntimeTaskControlError(
          'inspection.stop-settlement.pending',
          RUNTIME_OWNER,
          completion.state === 'unknown'
            ? completion.reason
            : 'stopped inspection settlement has not reached its durable completion',
          'resume inspection stop settlement from the committed stopped checkpoint',
        );
      }
      record.error = clearInspectionError(record.error);
      if (!record.error) record.postCommitRecoveryPending = false;
    } catch (error) {
      const projection = errorFromUnknown(error);
      record.error = appendInspectionError(record.error, {
        ...projection,
        code: projection.code === 'inspection.stop-settlement.pending'
          ? projection.code : 'inspection.stop-settlement.failed',
      });
      record.postCommitRecoveryPending = true;
      if (error instanceof RuntimeTaskControlError) throw error;
      throw new RuntimeTaskControlError('inspection.stop-settlement.failed', projection.ownerId, projection.message, projection.nextAction);
    }
  }

  /**
   * Ordering owner for a committed stopped checkpoint. The stop fact is already
   * durable; I2 settlement failure becomes an attached recovery obligation and
   * never replaces the committed checkpoint, a successful stop, or the original
   * failure that triggered this cleanup.
   */
  private async settleInspectionStopAfterCommit(
    record: TaskRecord,
    operation: OperationRecord,
    evidenceRefs: readonly EvidenceRef[],
    lane: 'regular' | 'prepared' | 'abandoned',
  ): Promise<void> {
    if (this.options.inspectionStop === undefined) return;
    try {
      await this.settleInspectionStopRecord(record, await this.readInspectionStopExact(record));
    } catch (failure) {
      const projection = errorFromUnknown(failure);
      record.postCommitRecoveryPending = true;
      record.error = appendInspectionError(record.error, projection);
      // Provider cleanup stays best effort relative to the committed stop. The
      // prepared lane has no started Provider and keeps producer-owned custody.
      if (lane !== 'prepared') await this.closeOnPostCommitRecovery(record, operation, evidenceRefs);
      this.markCommittedCheckpointRecovery(record, projection.nextAction);
      this.pushEvent(record, operation, 'provider.error', 'blocked', projection.message,
        projection.evidenceRefs ?? [], projection.ownerId, true, projection.nextAction, { error: record.error });
      if (lane === 'prepared') {
        record.rejectRelease?.(failure instanceof Error
          ? failure
          : new RuntimeTaskControlError('inspection.stop-settlement.failed', projection.ownerId, projection.message, projection.nextAction));
        record.rejectRelease = undefined;
        record.resolveRelease = undefined;
      }
      throw failure instanceof RuntimeTaskControlError
        ? failure
        : new RuntimeTaskControlError('inspection.stop-settlement.failed', projection.ownerId, projection.message, projection.nextAction);
    }
  }

  /** Best-effort Provider cleanup that never replaces the committed stop fact. */
  private async closeOnPostCommitRecovery(
    record: TaskRecord,
    operation: OperationRecord,
    evidenceRefs: readonly EvidenceRef[],
  ): Promise<void> {
    if (!record.driver) return;
    try {
      const close = await this.closeForExecution(operation.operationId, record.driver, evidenceRefs);
      if (close.state !== 'closed') {
        record.error = appendInspectionError(record.error, {
          code: 'provider.close.failed',
          ownerId: close.ownerId ?? RUNTIME_OWNER,
          message: `provider close is ${close.state}`,
          retryable: false,
          nextAction: toNextActionText(close.nextAction) ?? 'inspect provider close evidence',
          evidenceRefs: close.evidenceRefs,
        });
      }
    } catch (cleanupFailure) {
      record.error = appendInspectionError(record.error, errorFromUnknown(cleanupFailure));
    }
  }

  private pushEvent(
    record: TaskRecord,
    operation: OperationRecord,
    kind: RuntimeTaskEventKind,
    state: string,
    summary: string,
    evidenceRefs: readonly EvidenceRef[],
    ownerId?: string,
    retryable?: boolean,
    nextAction?: string,
    details?: {
      readonly taskOutput?: string;
      readonly error?: RuntimeTaskError;
      /** Typed control-clock occurrence for retry backoff; never provider time. */
      readonly occurredAt?: string;
      readonly retry?: {
        readonly attemptNumber?: number;
        readonly maxAttempts?: number;
        readonly retryDeadlineAt?: string;
        readonly retryDelayMs?: number;
      };
      /**
       * Real provider-reported request identity and occurrence time. Only the
       * provider binding may produce these; the runtime never invents them.
       */
      readonly turn?: {
        readonly turnId?: string;
        readonly requestId?: string;
        readonly parentRequestId?: string;
        readonly occurredAt?: string;
      };
      readonly tool?: {
        readonly callId: string;
        readonly toolId: string;
        readonly arguments?: unknown;
        readonly status?: 'succeeded' | 'failed' | 'blocked' | 'cancelled' | 'unknown';
        readonly error?: RuntimeTaskError;
        readonly outputRef?: string;
        readonly outputDigest?: string;
        readonly executionFact?: ToolExecutionFact;
      };
      readonly externalResponseId?: string;
      readonly responseModel?: string;
      readonly outputRefs?: readonly string[];
      readonly rawText?: string;
      readonly unprojected?: boolean;
      readonly zeroEffectAdmissionDenial?: true;
    },
    terminalPhase?: 'provider' | 'final',
    deferEmission = false,
  ): RuntimeTaskEvent {
    const nextSeq = operation.seq + 1;
    const event: RuntimeTaskEvent = {
      eventId: `${operation.operationId.value}-${nextSeq}`,
      seq: nextSeq,
      occurredAt: details?.occurredAt ?? this.now().toISOString(),
      taskId: record.taskId,
      operationId: operation.operationId.value,
      executionEpoch: operation.executionEpoch,
      kind,
      state,
      summary,
      evidenceRefs,
      ownerId,
      retryable,
      nextAction,
      ...(details?.error === undefined ? {} : { error: details.error }),
      ...(details?.retry === undefined ? {} : {
        ...(details.retry.attemptNumber === undefined ? {} : { attemptNumber: details.retry.attemptNumber }),
        ...(details.retry.maxAttempts === undefined ? {} : { maxAttempts: details.retry.maxAttempts }),
        ...(details.retry.retryDeadlineAt === undefined ? {} : { retryDeadlineAt: details.retry.retryDeadlineAt }),
        ...(details.retry.retryDelayMs === undefined ? {} : { retryDelayMs: details.retry.retryDelayMs }),
      }),
      ...(terminalPhase === undefined ? {} : { terminalPhase }),
      ...(details?.turn?.turnId === undefined ? {} : { turnId: details.turn.turnId }),
      ...(details?.turn?.requestId === undefined ? {} : { requestId: details.turn.requestId }),
      ...(details?.turn?.parentRequestId === undefined ? {} : { parentRequestId: details.turn.parentRequestId }),
      ...(details?.turn?.occurredAt === undefined ? {} : { providerOccurredAt: details.turn.occurredAt }),
      ...(details?.tool === undefined ? {} : {
        callId: details.tool.callId,
        toolId: details.tool.toolId,
        ...(details.tool.arguments === undefined ? {} : { arguments: details.tool.arguments }),
        ...(details.tool.status === undefined ? {} : { status: details.tool.status }),
        ...(details.tool.error === undefined ? {} : { error: details.tool.error }),
        ...(details.tool.outputRef === undefined ? {} : { outputRef: details.tool.outputRef }),
        ...(details.tool.outputDigest === undefined ? {} : { outputDigest: details.tool.outputDigest }),
        ...(details.tool.executionFact === undefined ? {} : { executionFact: details.tool.executionFact }),
      }),
      ...(details?.externalResponseId === undefined ? {} : { externalResponseId: details.externalResponseId }),
      ...(details?.responseModel === undefined ? {} : { responseModel: details.responseModel }),
      ...(details?.outputRefs === undefined ? {} : { outputRefs: details.outputRefs }),
      ...(details?.rawText === undefined ? {} : { rawText: details.rawText }),
      ...(details?.unprojected === undefined ? {} : { unprojected: details.unprojected }),
      ...(operation.boundPlanRevisionId === undefined ? {} : { boundPlanRevisionId: operation.boundPlanRevisionId }),
      ...(operation.boundPlanStepId === undefined ? {} : { boundPlanStepId: operation.boundPlanStepId }),
    };
    // The Journal is the durability owner. A failed append must leave the
    // in-memory sequence unchanged so a retry rebuilds the same event identity
    // and the Journal can recognize an already committed line as a duplicate.
    this.journal?.append({
      kind: 'operation.event',
      operationId: operation.operationId,
      event,
      taskOutput: details?.taskOutput,
      error: details?.error,
      ...(details?.zeroEffectAdmissionDenial === undefined ? {} : { zeroEffectAdmissionDenial: details.zeroEffectAdmissionDenial }),
    });
    operation.seq = nextSeq;
    operation.events.push(event);
    record.events.push(event);
    record.updatedAt = event.occurredAt;
    if (!deferEmission) {
      this.listeners.emit(operation.operationId.value, event);
      this.listeners.emit(`task:${record.taskId.value}`, event);
    }
    return event;
  }

  private replayJournal(): void {
    let records: readonly RuntimeTaskJournalRecord[];
    try {
      records = this.journal?.replay() ?? [];
    } catch (error) {
      if (
        error instanceof RuntimeTaskControlError
        || (error !== null && typeof error === 'object' && 'code' in error)
      ) {
        throw error;
      }
      throw new RuntimeTaskControlError(
        'journal.corrupt',
        RUNTIME_OWNER,
        error instanceof Error ? error.message : String(error),
        'repair or discard the UI runtime journal before restarting',
      );
    }
    for (const record of records) {
      switch (record.kind) {
        case 'task.created': {
          this.taskCounter = Math.max(this.taskCounter, record.taskCounter);
          if (this.tasks.has(record.taskId.value)) break;
          this.tasks.set(record.taskId.value, {
            taskId: record.taskId,
            title: record.title,
            directive: record.directive,
            directiveRevision: record.directiveRevision,
            directiveSeq: ++this.mutationSeq,
            boardOwner: record.boardOwner,
            taskKind: record.taskKind ?? 'work',
            state: 'created',
            currentState: '已创建',
            nextStep: '选择模式并发起执行',
            input: '',
            output: '',
            currentNode: RUNTIME_NODE_MARKERS.inputReceived,
            createdAt: record.createdAt,
            updatedAt: record.createdAt,
            allowedActions: ['start'],
            events: [],
            checkpointSeq: 0,
            orchestrated: false,
            running: false,
            stopping: false,
          });
          break;
        }
        case 'task.updated': {
          const task = this.tasks.get(record.taskId.value);
          if (task) {
            if (record.directive !== task.directive || record.directiveRevision > task.directiveRevision) {
              task.directiveSeq = ++this.mutationSeq;
            }
            task.title = record.title;
            task.directive = record.directive;
            task.directiveRevision = record.directiveRevision;
            task.updatedAt = record.updatedAt;
          }
          break;
        }
        case 'task.deleted': {
          this.deletedTaskIds.add(record.taskId.value);
          const task = this.tasks.get(record.taskId.value);
          if (task) {
            task.deletedAt = record.deletedAt;
            this.deletedBoardHistory.set(record.taskId.value, task);
          }
          this.tasks.delete(record.taskId.value);
          retireTaskOperationBindings(this.operations, this.scopes, record.taskId.value);
          break;
        }
        case 'task.input-answered': {
          const task = this.tasks.get(record.taskId.value);
          if (task === undefined) break;
          task.consumedInputRequests = appendConsumedInputRequest(task.consumedInputRequests, record);
          break;
        }
        case 'task.reassigned': {
          const task = this.tasks.get(record.taskId.value);
          const deleted = this.deletedBoardHistory.get(record.taskId.value);
          const previousOwner = task?.boardOwner ?? deleted?.boardOwner;
          if (!sameBoardOwner(previousOwner, record.from)) break;
          if (sameBoardOwner(previousOwner, record.to)) break;
          if (task && previousOwner) this.boardHistory.push({ task: this.snapshot(task), owner: previousOwner, previousOwner });
          if (task) task.boardOwner = record.to;
          if (deleted) deleted.boardOwner = record.to;
          break;
        }
        case 'task.blocker-resolved':
        case 'task.closed': {
          const task = this.tasks.get(record.taskId.value);
          if (task !== undefined) {
            applyTaskControlJournalRecord(task, record);
          }
          break;
        }
        case 'operation.prepared': {
          this.operationCounter = Math.max(this.operationCounter, record.operationCounter);
          this.cycleCounter = Math.max(this.cycleCounter, record.cycleCounter);
          // A late preparation for a task the Journal already deleted must not
          // revive the execution, exactly like the `operation.event` guard below.
          if (!this.tasks.has(record.allocation.taskId.value)
            && this.deletedTaskIds.has(record.allocation.taskId.value)) break;
          const existing = this.operations.get(record.allocation.operationId.value);
          if (existing && existing.allocation !== undefined) {
            if (
              existing.allocation.taskId.value !== record.allocation.taskId.value
              || existing.allocation.operationId.value !== record.allocation.operationId.value
              || existing.allocation.executionEpoch !== record.allocation.executionEpoch
            ) {
              throw new RuntimeTaskControlError(
                'journal.corrupt',
                RUNTIME_OWNER,
                `journal prepared allocation ${record.allocation.operationId.value} does not match its first allocation`,
                'repair or discard the UI runtime journal before restarting',
              );
            }
            break;
          }
          const operation = existing ?? {
            operationId: record.allocation.operationId,
            taskId: record.allocation.taskId,
            executionEpoch: record.allocation.executionEpoch,
            input: record.input,
            orchestrated: record.allocation.orchestrated,
            startedRecorded: false,
            events: [],
            seq: 0,
            allocation: record.allocation,
          };
          operation.allocation = record.allocation;
          if (operation.startedRecorded === undefined) operation.startedRecorded = false;
          this.operations.set(operation.operationId.value, operation);
          this.scopes.set(operation.operationId.value, record.allocation.scope);
          const task = this.tasks.get(record.allocation.taskId.value);
          if (task) {
            if (task.unstartedPreparedRestore === undefined) {
              task.unstartedPreparedRestore = {
                allocation: task.allocation,
                operationId: task.operationId,
                executionEpoch: task.executionEpoch,
                lastExecutionSeq: task.lastExecutionSeq,
                cycleId: task.cycleId,
                input: task.input,
                originalInput: task.originalInput,
                orchestrated: task.orchestrated,
                release: task.release,
                state: task.state,
                currentState: task.currentState,
                nextStep: task.nextStep,
                allowedActions: [...task.allowedActions],
              };
            }
            task.allocation = record.allocation;
            task.operationId = operation.operationId;
            task.executionEpoch = operation.executionEpoch;
            task.lastExecutionSeq = ++this.mutationSeq;
            task.cycleId = record.allocation.scope.cycleId;
            task.input = operation.input;
            task.originalInput = operation.input;
            task.orchestrated = operation.orchestrated;
            task.release = { state: 'prepared' };
          }
          break;
        }
        case 'operation.started': {
          this.operationCounter = Math.max(this.operationCounter, record.operationCounter);
          this.cycleCounter = Math.max(this.cycleCounter, record.cycleCounter);
          // A late start for a task the Journal already deleted must not revive the
          // execution, exactly like the `operation.event` guard below.
          if (!this.tasks.has(record.taskId.value) && this.deletedTaskIds.has(record.taskId.value)) break;
          const existing = this.operations.get(record.operationId.value);
          if (
            existing
            && (existing.taskId.value !== record.taskId.value || existing.executionEpoch !== record.executionEpoch)
          ) {
            throw new RuntimeTaskControlError(
              'journal.corrupt',
              RUNTIME_OWNER,
              `journal operation ${record.operationId.value} identity does not match its first start`,
              'repair or discard the UI runtime journal before restarting',
            );
          }
          const operation = existing ?? {
            operationId: record.operationId,
            taskId: record.taskId,
            executionEpoch: record.executionEpoch,
            input: record.input,
            orchestrated: record.orchestrated === true,
            startedRecorded: true,
            events: [],
            seq: 0,
          };
          operation.startedRecorded = true;
          this.operations.set(record.operationId.value, operation);
          this.scopes.set(record.operationId.value, record.scope);
          const task = this.tasks.get(record.taskId.value);
          if (task) {
            task.cycleId = record.scope.cycleId;
            if (!existing?.allocation) task.lastExecutionSeq = ++this.mutationSeq;
            task.blockerResolution = undefined;
            task.closedRecord = undefined;
            attachReplayedOperationIdentity(task, operation);
            delete task.unstartedPreparedRestore;
          }
          break;
        }
        case 'operation.event': {
          const operation = this.operations.get(record.operationId.value);
          if (!operation) {
            throw new RuntimeTaskControlError(
              'journal.corrupt',
              RUNTIME_OWNER,
              `journal event ${record.event.eventId} references unknown operation ${record.operationId.value}`,
              'repair or discard the UI runtime journal before restarting',
            );
          }
          operation.startedRecorded = true;
          if (
            record.event.operationId !== record.operationId.value
            || record.event.taskId.value !== operation.taskId.value
            || record.event.executionEpoch !== operation.executionEpoch
          ) {
            throw new RuntimeTaskControlError(
              'journal.corrupt',
              RUNTIME_OWNER,
              `journal event ${record.event.eventId} identity does not match operation ${record.operationId.value}`,
              'repair or discard the UI runtime journal before restarting',
            );
          }
          const task = this.tasks.get(operation.taskId.value);
          if (!task) {
            if (this.deletedTaskIds.has(operation.taskId.value)) break;
            throw new RuntimeTaskControlError(
              'journal.corrupt',
              RUNTIME_OWNER,
              `journal event ${record.event.eventId} references unknown task ${operation.taskId.value}`,
              'repair or discard the UI runtime journal before restarting',
            );
          }
          operation.events.push(record.event);
          operation.seq = Math.max(operation.seq, record.event.seq);
          task.events.push(record.event);
          if (task.operationId?.value === operation.operationId.value) {
            delete task.unstartedPreparedRestore;
          }
          task.updatedAt = record.event.occurredAt;
          if (record.event.kind === 'execution.started') {
            attachReplayedOperationIdentity(task, operation, { state: 'released' });
            task.currentNode = RUNTIME_NODE_MARKERS.providerExecute;
          }
          if (record.taskOutput !== undefined) task.output = record.taskOutput;
          if (record.error) task.error = record.error;
          if (record.zeroEffectAdmissionDenial === true) {
            operation.zeroEffectAdmissionDenial = true;
          }
          if (record.event.kind === 'provider.tool') task.currentNode = RUNTIME_NODE_MARKERS.providerTool;
          if (record.event.kind === 'provider.model') task.currentNode = RUNTIME_NODE_MARKERS.providerModel;
          if (record.event.kind === 'execution.terminal'
            && record.event.state === 'stopped'
            && record.event.terminalPhase === 'final') {
            task.transientRetryStopRecovery = undefined;
            task.postCommitRecoveryPending = false;
          }
          break;
        }
        case 'operation.stop-settlement': {
          const operation = this.operations.get(record.operationId.value);
          const task = this.tasks.get(record.taskId.value);
          if (!operation || !task) break;
          if (operation.taskId.value !== record.taskId.value
            || operation.executionEpoch !== record.executionEpoch
            || !sameScope(operation.allocation?.scope ?? record.scope, record.scope)) {
            throw new RuntimeTaskControlError(
              'journal.corrupt',
              RUNTIME_OWNER,
              `journal stop settlement ${record.operationId.value} identity does not match its operation`,
              'repair or discard the UI runtime journal before restarting',
            );
          }
          applyPersistedTransientRetryStopFact(task, record);
          task.updatedAt = record.occurredAt;
          break;
        }
        case 'explicit-brain.state': {
          break;
        }
      }
    }
    // Journal replay restores only disposable projection facts. Lifecycle,
    // checkpoint truth, and allowed actions are reconciled from the
    // authoritative checkpoint journal by hydrate().
    for (const task of this.tasks.values()) {
      if (!task.operationId) continue;
      const operation = this.operations.get(task.operationId.value);
      if (operation?.zeroEffectAdmissionDenial === true && task.executionEpoch === operation.executionEpoch) {
        applyZeroEffectAdmissionDenial(task);
        continue;
      }
      task.state = 'unknown';
      task.running = false;
      task.stopping = false;
      task.currentState = '需要恢复确认';
      task.nextStep = '从权威 checkpoint 恢复状态';
      task.allowedActions = [];
    }
  }

  async hydrate(): Promise<void> {
    for (const task of this.tasks.values()) {
      if (!task.operationId) continue;
      let operation = this.operations.get(task.operationId.value);
      let scope = this.scopes.get(task.operationId.value);
      let prefetchedSource: RuntimeTaskHydrateReadSource | undefined;
      let hasPrefetchedSource = false;
      if (
        task.unstartedPreparedRestore !== undefined
        && operation
        && operation.startedRecorded === false
        && operation.events.length === 0
      ) {
        const preparedStop = this.options.preparedExecutionStop;
        const alloc = operation.allocation;
        const hasPreparedStop = preparedStop && alloc && scope?.cycleId
          ? (await preparedStop.hasPreparedExecutionHistory(alloc))
            || (await preparedStop.read({
              taskId: task.taskId,
              operationId: alloc.operationId,
              executionEpoch: alloc.executionEpoch,
            })).state !== 'absent'
          : false;
        let unreleasedPrepared = false;
        if (!hasPreparedStop && preparedStop && scope?.cycleId && this.options.hydrateReadFor) {
          prefetchedSource = await this.options.hydrateReadFor(scope);
          hasPrefetchedSource = true;
          unreleasedPrepared = await this.isUnreleasedPreparedExecution(task, operation, scope, prefetchedSource);
        }
        if (!hasPreparedStop && !unreleasedPrepared && task.unstartedPreparedRestore.operationId !== undefined) {
          const restore = task.unstartedPreparedRestore;
          task.allocation = restore.allocation;
          task.operationId = restore.operationId;
          task.executionEpoch = restore.executionEpoch;
          task.lastExecutionSeq = restore.lastExecutionSeq;
          task.cycleId = restore.cycleId;
          task.input = restore.input;
          task.originalInput = restore.originalInput;
          task.orchestrated = restore.orchestrated;
          task.release = restore.release;
          task.state = restore.state;
          task.currentState = restore.currentState;
          task.nextStep = restore.nextStep;
          task.allowedActions = [...restore.allowedActions];
          delete task.unstartedPreparedRestore;
          if (!task.operationId) continue;
          operation = this.operations.get(task.operationId.value);
          scope = this.scopes.get(task.operationId.value);
          prefetchedSource = undefined;
          hasPrefetchedSource = false;
        }
      }
      if (operation?.zeroEffectAdmissionDenial === true && task.executionEpoch === operation.executionEpoch) {
        applyZeroEffectAdmissionDenial(task);
        continue;
      }
      if (!operation) {
        this.markRecoveryRequired(task);
        continue;
      }
      if (!scope?.cycleId) {
        this.markRecoveryRequired(task);
        continue;
      }
      try {
        const source = hasPrefetchedSource ? prefetchedSource : await this.options.hydrateReadFor?.(scope);
        const store = source ? source.checkpoint : this.options.checkpointStoreFor(task.taskId, scope.cycleId);
        const businessScope: ScopeRef = {
          organId: this.options.organId,
          taskId: task.taskId,
          cycleId: scope.cycleId,
        };
        const latest = await store.readLatest(scope) ?? await store.readLatest(businessScope);
        const pendingTransientStop = task.transientRetryStopRecovery
          && task.operationId?.value === operation.operationId.value
          && task.executionEpoch === operation.executionEpoch
          && task.transientRetryStopRecovery.scope.operationId?.value === operation.operationId.value
          ? task.transientRetryStopRecovery
          : undefined;
        if (pendingTransientStop !== undefined) {
          const stopped = latest !== null
            && latest.checkpoint.outcome === 'stopped'
            && sameCheckpointBusinessScope(scope, latest.checkpoint.scope)
            && latest.checkpoint.scope.operationId?.value === operation.operationId.value;
          if (stopped) {
            const recalled = await recallCheckpoint(store, { ownerId: RUNTIME_OWNER, scope: latest.checkpoint.scope });
            if (!recalled
              || recalled.checkpoint.id.value !== latest.checkpoint.id.value
              || !sameCheckpointBusinessScope(scope, recalled.checkpoint.scope)) {
              this.markRecoveryRequired(task);
              continue;
            }
            task.checkpoint = recalled.checkpoint;
            task.checkpointSeq = recalled.checkpoint.seq;
            const exactRecord = await store.readCommitted(recalled.checkpoint.scope, recalled.checkpoint.id);
            task.checkpointReceipt = exactRecord === null
              ? undefined
              : (await readDurableCheckpointReceipt(store, exactRecord)) ?? undefined;
          } else {
            task.checkpoint = latest !== null && sameCheckpointBusinessScope(scope, latest.checkpoint.scope)
              ? latest.checkpoint
              : undefined;
            task.checkpointSeq = task.checkpoint?.seq ?? 0;
            task.checkpointReceipt = undefined;
          }
          task.error = pendingTransientStop.failure;
          task.state = 'blocked';
          task.running = false;
          task.stopping = true;
          task.allowedActions = ['retry-stop'];
          task.currentState = pendingTransientStop.providerClose !== undefined
            ? '停止与资源已提交，终态待发布'
            : stopped ? '停止已提交，资源收拢未完成' : '停止未提交，可重试收拢';
          task.nextStep = pendingTransientStop.failure.cleanupError?.nextAction
            ?? pendingTransientStop.failure.nextAction;
          task.postCommitRecoveryPending = stopped;
          task.currentNode = RUNTIME_NODE_MARKERS.checkpointCommit;
          task.updatedAt = this.now().toISOString();
          continue;
        }
        if (this.options.effectLedgerFor) {
          let isTerminalCheckpoint =
            latest !== null
            && sameCheckpointBusinessScope(scope, latest.checkpoint.scope)
            && (latest.checkpoint.outcome === 'succeeded'
              || latest.checkpoint.outcome === 'stopped'
              || latest.checkpoint.outcome === 'failed'
              || latest.checkpoint.outcome === 'cancelled');
          if (!isTerminalCheckpoint && latest !== null && sameCheckpointBusinessScope(scope, latest.checkpoint.scope)) {
            const currentStatePort = source ? source.currentState : this.options.currentStatePort;
            if (currentStatePort) {
              const committed = await store.readCommitted(latest.checkpoint.scope, latest.checkpoint.id);
              if (committed && sameCheckpointBusinessScope(scope, committed.checkpoint.scope)) {
                const readScope: ScopeRef = {
                  organId: latest.checkpoint.scope.organId,
                  taskId: latest.checkpoint.scope.taskId,
                  cycleId: scope.cycleId,
                  operationId: scope.operationId,
                };
                const preSelection = selectRuntimeTaskCurrentState({
                  checkpointOutcome: committed.checkpoint.outcome,
                  scope,
                  checkpointCommitRef: committed.commitRef,
                  currentState: await currentStatePort.read(readScope),
                });
                if (
                  preSelection.basis === 'terminal'
                  && (preSelection.lifecycle === 'succeeded'
                    || preSelection.lifecycle === 'stopped'
                    || preSelection.lifecycle === 'cancelled')
                ) {
                  isTerminalCheckpoint = true;
                }
              }
            }
          }
          if (!isTerminalCheckpoint) {
            const ledger = this.options.effectLedgerFor(task.taskId, scope.cycleId);
            const fullStore = this.options.checkpointStoreFor(task.taskId, scope.cycleId);
            let ledgerEntries: Awaited<ReturnType<typeof ledger.readToolEffectLedgerEntries>> | undefined;
            let ledgerReadError: unknown;
            try {
              ledgerEntries = await ledger.readToolEffectLedgerEntries({ scope });
            } catch (err) {
              ledgerReadError = err;
            }
            const hasIncrementalOrRecoveryCheckpoint =
              latest !== null
              && sameCheckpointBusinessScope(scope, latest.checkpoint.scope)
              && (latest.checkpoint.checkpointKind === 'tool-incremental'
                || latest.checkpoint.checkpointKind === 'subagent-incremental'
                || latest.checkpoint.checkpointKind === 'recovery');
            if (
              ledgerReadError !== undefined
              || (ledgerEntries !== undefined && ledgerEntries.length > 0)
              || hasIncrementalOrRecoveryCheckpoint
            ) {
              const turnId =
                ledgerEntries?.[0]?.entry.turnId
                ?? task.activeTurn?.admittedTurn.turnId
                ?? task.requestIdentity?.turnId
                ?? `turn:${operation.operationId.value}`;
              const recoveryStateRef = this.operationScopeEvidence(
                scope,
                `recovery/${operation.operationId.value}`,
              );
              const cold = this.options.coldExecution;
              if (cold?.resolveColdExecutionResumeRequest && operation.allocation) {
                const request = await cold.resolveColdExecutionResumeRequest({ taskId: task.taskId, operationId: operation.operationId });
                const current = await cold.readColdExecutionSource({ allocation: operation.allocation, request });
                task.executionEpoch = current.segments.at(-1)?.binding.execution.executionEpoch
                  ?? (current.initial.kind === 'captured' ? current.initial.body.binding.execution.executionEpoch : current.initial.binding.execution.executionEpoch);
              }
              const decision = await evaluateAndPersistTurnRecovery({
                ledger,
                checkpointStore: fullStore,
                ownerId: RUNTIME_OWNER,
                scope,
                turnId,
                directiveRevision: task.directiveRevision,
                executionEpoch: task.executionEpoch ?? operation.executionEpoch,
                recoveryStateRef,
                // Hydration does not authorize native generation from a cached receipt.
                ...(this.options.nativeProviderSettlement === undefined ? {} : { providerSettlements: [] }),
              });
              if (decision.checkpoint) {
                task.checkpoint = decision.checkpoint.checkpoint;
                task.checkpointSeq = decision.checkpoint.checkpoint.seq;
                const durableReceipt = await readDurableCheckpointReceipt(fullStore, decision.checkpoint);
                task.checkpointReceipt = durableReceipt ?? undefined;
              }
              if (decision.outcome === 'recovery-hold-effect-unknown') {
                task.state = 'blocked';
                task.running = false;
                task.stopping = false;
                task.currentState = '变更副作用待确认';
                task.nextStep = '确认外部变更结果后执行恢复或停止任务';
                task.allowedActions = ['recover', 'stop'];
                continue;
              }
              if (decision.outcome === 'corrupt-blocked') {
                task.state = 'blocked';
                task.running = false;
                task.stopping = false;
                task.currentState = '恢复事实损坏或缺失';
                task.nextStep = decision.error ?? '修复权威恢复日志后再试';
                task.allowedActions = [];
                task.error = {
                  code: 'recovery.facts.corrupt',
                  ownerId: decision.ownerId,
                  message: decision.error ?? 'recovery facts corrupt',
                  retryable: false,
                  nextAction: 'inspect recovery journal',
                  evidenceRefs: [recoveryStateRef],
                };
                continue;
              }
              if (decision.outcome === 'recovery-auto-resumed') {
                task.state = 'waiting';
                task.running = false;
                task.stopping = false;
                task.currentState = '已对账安全副作用，自动恢复中';
                task.nextStep = '在同一业务 Turn 继续执行';
                task.allowedActions = ['stop'];
                if (this.options.autoResumeOnHydrate !== false) {
                  await this.resumeInterruptedTaskTurn(task, operation, scope);
                }
                continue;
              }
            }
          }
        }
        if (!latest || !sameCheckpointBusinessScope(scope, latest.checkpoint.scope)) {
          await this.hydratePublicOutput(task, scope);
          if (await this.isUnreleasedPreparedExecution(task, operation, scope, source)) {
            this.markPreparedExecutionWaiting(task, operation);
          } else if (operation.startedRecorded === false && operation.events.length === 0) {
            this.markRecoveryRequired(task);
            task.release = undefined;
            task.allowedActions = ['start'];
          } else {
            this.markRecoveryRequired(task);
          }
          continue;
        }
        const recalled = await recallCheckpoint(store, { ownerId: RUNTIME_OWNER, scope: latest.checkpoint.scope });
        if (
          !recalled
          || recalled.checkpoint.id.value !== latest.checkpoint.id.value
          || !sameCheckpointBusinessScope(scope, recalled.checkpoint.scope)
        ) {
          this.markRecoveryRequired(task);
          continue;
        }
        const checkpoint = recalled.checkpoint;
        task.checkpoint = checkpoint;
        task.checkpointSeq = checkpoint.seq;
        // Restore the first durable receipt before any recovery early return so
        // a cold snapshot never invents a commit time from a later event.
        const exactRecord = await store.readCommitted(checkpoint.scope, checkpoint.id);
        task.checkpointReceipt = exactRecord === null
          ? undefined
          : (await readDurableCheckpointReceipt(store, exactRecord)) ?? undefined;
        if (this.options.inspectionStop && checkpoint.outcome === 'stopped') {
          try {
            if (!exactRecord) {
              throw new RuntimeTaskControlError('inspection.stop-settlement.failed', RUNTIME_OWNER,
                'stopped checkpoint exact committed record is absent',
                'restore the committed stopped checkpoint before inspection settlement');
            }
            await this.settleInspectionStopRecord(task, exactRecord);
          } catch (failure) {
            const projection = errorFromUnknown(failure);
            task.error = appendInspectionError(task.error, {
              ...projection,
              code: projection.code === 'inspection.stop-settlement.pending'
                ? projection.code : 'inspection.stop-settlement.failed',
            });
            this.markCommittedCheckpointRecovery(task, task.error.nextAction);
            continue;
          }
        }
        // The committed checkpoint is the authoritative physical position for
        // this operation. Adopt its epoch before any later task snapshot read.
        const currentOperationCheckpoint = checkpoint.scope.operationId !== undefined
          && sameId(checkpoint.scope.operationId, task.operationId);
        // A committed confirmed control advances the canonical execution
        // position above the physical checkpoint epoch, so the cold floor is
        // the maximum of the replayed value, the checkpoint epoch for the
        // current operation and the canonical position epoch. This keeps the
        // next fresh allocation strictly above every committed control and
        // never lowers a later value.
        const canonicalPosition = await store.readExecutionPosition({ organId: this.options.organId, taskId: task.taskId });
        const coldFloor = Math.max(
          task.executionEpoch ?? 0,
          canonicalPosition?.executionEpoch ?? 0,
          currentOperationCheckpoint ? checkpoint.executionEpoch : 0,
        );
        if (coldFloor > 0) task.executionEpoch = coldFloor;
        await this.hydratePublicOutput(task, scope,
          currentOperationCheckpoint ? checkpoint.executionEpoch : undefined);
        if (task.error?.code === 'execution.context-commit-hook.blocked') {
          this.markCommittedCheckpointRecovery(task, task.error.nextAction);
          continue;
        }
        const currentStatePort = source ? source.currentState : this.options.currentStatePort;
        let selection: RuntimeTaskCurrentStateSelection | null = null;
        if (currentStatePort) {
          const committed = await store.readCommitted(latest.checkpoint.scope, latest.checkpoint.id);
          if (!committed || !sameCheckpointBusinessScope(scope, committed.checkpoint.scope)) {
            this.markRecoveryRequired(task);
            continue;
          }
          const readScope: ScopeRef = {
            organId: latest.checkpoint.scope.organId,
            taskId: latest.checkpoint.scope.taskId,
            cycleId: scope.cycleId,
            operationId: scope.operationId,
          };
          const currentStateRead = await currentStatePort.read(readScope);
          selection = selectRuntimeTaskCurrentState({
            checkpointOutcome: checkpoint.outcome,
            scope,
            checkpointCommitRef: committed.commitRef,
            currentState: currentStateRead,
          });
          reconcileSelectedCurrentError(task, selection);
          if (selection.basis === 'terminal') {
            task.state = selection.lifecycle;
            task.currentStateCommitRef = currentStateRead.state === 'known'
              ? currentStateRead.stateCommitRef
              : task.currentStateCommitRef;
            if (selection.currentState.currentPlan) {
              task.currentPlan = selection.currentState.currentPlan;
            }
          } else {
            task.state = checkpoint.outcome;
          }
        } else {
          task.state = checkpoint.outcome;
        }
        task.running = false;
        task.stopping = false;
        if (
          task.state === 'succeeded'
          || task.state === 'stopped'
          || task.state === 'failed'
          || task.state === 'cancelled'
        ) {
          task.release = undefined;
          task.releasePending = undefined;
        }
        if (selection?.basis === 'terminal') {
          applySettledTaskProjection(task, task.state === 'waiting' || task.state === 'blocked'
            ? pendingTaskNextStepText(checkpoint.next)
            : taskNextStepText(checkpoint.next));
        } else {
          task.currentState = lifecycleStateLabel(task.state);
          task.nextStep = taskNextStepText(checkpoint.next);
          task.allowedActions = task.state === 'succeeded'
            || task.state === 'stopped'
            || task.state === 'failed'
            || task.state === 'cancelled'
            ? ['start']
            : task.state === 'blocked'
              ? settledBlockedAllowedActions(task)
              : [];
        }
        task.currentNode = task.state === 'stopped' ? RUNTIME_NODE_MARKERS.checkpointCommit : task.currentNode;
        task.updatedAt = task.events.at(-1)?.occurredAt ?? task.updatedAt;
      } catch {
        this.markRecoveryRequired(task);
        continue;
      }
    }
    for (const task of this.tasks.values()) {
      applyManagerTaskOverrides(task);
    }
  }

  private markRecoveryRequired(task: TaskRecord): void {
    task.state = 'blocked';
    task.running = false;
    task.stopping = false;
    task.currentState = '进程已重启或缺少终态 checkpoint';
    task.nextStep = '确认 Provider 资源已释放后再发起新执行';
    task.allowedActions = [];
  }

  private async isUnreleasedPreparedExecution(
    task: TaskRecord,
    operation: OperationRecord,
    scope: ScopeRef,
    source: RuntimeTaskHydrateReadSource | undefined,
  ): Promise<boolean> {
    const allocation = operation.allocation;
    const preparedStop = this.options.preparedExecutionStop;
    if (
      source === undefined
      || source.hasCommittedActiveTurn === undefined
      || preparedStop === undefined
      || allocation === undefined
      || task.release?.state !== 'prepared'
      || operation.events.length !== 0
      || !sameId(allocation.taskId, task.taskId)
      || !sameId(allocation.operationId, operation.operationId)
      || allocation.executionEpoch !== operation.executionEpoch
      || task.executionEpoch !== operation.executionEpoch
      || !sameScope(allocation.scope, scope)
    ) return false;
    const selector: RuntimePreparedStopSelector = {
      taskId: allocation.taskId,
      operationId: allocation.operationId,
      executionEpoch: allocation.executionEpoch,
    };
    const currentState = await source.currentState.read(scope);
    if (currentState.state !== 'unknown') return false;
    const canonicalPosition = await source.checkpoint.readExecutionPosition({
      organId: this.options.organId,
      taskId: task.taskId,
    });
    if ((canonicalPosition?.executionEpoch ?? 0) > allocation.executionEpoch) return false;
    if (await preparedStop.hasPreparedExecutionHistory(allocation)) return false;
    const preparedStopRead = await preparedStop.read(selector);
    if (preparedStopRead.state !== 'absent') return false;
    return !await source.hasCommittedActiveTurn(selector);
  }

  private markPreparedExecutionWaiting(task: TaskRecord, operation: OperationRecord): void {
    task.state = 'waiting';
    task.running = false;
    task.stopping = false;
    task.currentState = '等待执行准入';
    task.nextStep = '完成执行注册与覆盖后释放';
    task.allowedActions = ['stop'];
    task.release = { state: 'prepared' };
    task.releasePending = undefined;
    task.resolveRelease = undefined;
    task.rejectRelease = undefined;
    task.runtime = undefined;
    task.driver = undefined;
    task.advancingTurn = false;
    task.input = operation.input;
    task.originalInput = operation.input;
    task.output = '';
    task.publicOutput = undefined;
    task.error = undefined;
    task.orchestrated = operation.orchestrated;
    task.executionReady = new Promise<boolean>((resolve) => {
      task.resolveExecutionReady = resolve;
    });
    task.updatedAt = this.now().toISOString();
  }

  private snapshot(record: TaskRecord): RuntimeTaskSnapshot {
    return {
      taskId: record.taskId,
      title: record.title,
      directive: record.directive,
      directiveRevision: record.directiveRevision,
      ...(record.allocation?.directiveRevision === undefined
        ? {}
        : { executedDirectiveRevision: record.allocation.directiveRevision }),
      ...(record.directiveSeq === undefined ? {} : { directiveSeq: record.directiveSeq }),
      ...(record.lastExecutionSeq === undefined ? {} : { lastExecutionSeq: record.lastExecutionSeq }),
      boardOwner: record.boardOwner,
      taskKind: record.taskKind,
      state: record.state,
      currentState: record.currentState,
      nextStep: record.nextStep,
      updatedAt: record.updatedAt,
      input: record.input,
      output: record.output,
      currentNode: record.currentNode,
      operationId: record.operationId?.value,
      executionRelease: record.release?.state === 'released' && record.running
        ? 'released'
        : record.advancingTurn === true || (record.release?.state === 'prepared' && record.releasePending !== undefined)
          ? 'releasing'
          : record.release?.state === 'prepared' ? 'prepared' : undefined,
      executionEpoch: record.executionEpoch,
      cycleId: record.cycleId?.value,
      ...(record.inputRequest === undefined ? {} : { inputRequest: record.inputRequest }),
      ...(record.consumedInputRequests === undefined ? {} : { consumedInputRequests: record.consumedInputRequests }),
      publicOutput: record.publicOutput,
      orchestrated: record.orchestrated,
      ...(record.planRevision === undefined ? {} : { planRevision: record.planRevision }),
      ...(record.planRevisions === undefined ? {} : { planRevisions: record.planRevisions }),
      ...(record.boundPlanRevisionId === undefined ? {} : { boundPlanRevisionId: record.boundPlanRevisionId }),
      ...(record.boundPlanStepId === undefined ? {} : { boundPlanStepId: record.boundPlanStepId }),
      allowedActions: record.allowedActions,
      recentEvents: record.events.slice(-20),
      events: record.events,
      requestIdentity: record.requestIdentity,
      checkpoint: record.checkpoint
        ? {
            checkpointId: record.checkpoint.id.value,
            seq: record.checkpoint.seq,
            outcome: record.checkpoint.outcome,
            summary: record.checkpoint.summary,
            ...(record.checkpoint.checkpointKind === undefined ? {} : { checkpointKind: record.checkpoint.checkpointKind }),
            ...(record.checkpoint.recoveryOutcome === undefined ? {} : { recoveryOutcome: record.checkpoint.recoveryOutcome }),
            ...(record.checkpoint.recoveryFact === undefined ? {} : { recoveryFact: record.checkpoint.recoveryFact }),
            ...(record.checkpointReceipt === undefined
              ? { committedAtUnavailableReason: 'no durable native checkpoint receipt for this checkpoint identity' }
              : { committedAt: record.checkpointReceipt.committedAt }),
            evidenceRefs: record.checkpoint.evidenceRefs,
          }
        : undefined,
      error: record.error,
    };
  }

  private requireTask(taskId: TaskId): TaskRecord {
    const record = this.tasks.get(taskId.value);
    if (!record) throw new RuntimeTaskControlError('task.not.found', RUNTIME_OWNER, `unknown task ${taskId.value}`, 'create or select a task');
    return record;
  }

  private runtimeId(operationId: OperationId): string {
    return `ui-runtime-${operationId.value}`;
  }
}

class OperationListeners {
  private readonly byOperation = new Map<string, Set<(event: RuntimeTaskEvent) => void>>();

  add(operationId: string, listener: (event: RuntimeTaskEvent) => void): () => void {
    const listeners = this.byOperation.get(operationId) ?? new Set();
    listeners.add(listener);
    this.byOperation.set(operationId, listeners);
    return () => {
      listeners.delete(listener);
      if (listeners.size === 0) this.byOperation.delete(operationId);
    };
  }

  emit(operationId: string, event: RuntimeTaskEvent): void {
    for (const listener of this.byOperation.get(operationId) ?? []) listener(event);
  }
}
