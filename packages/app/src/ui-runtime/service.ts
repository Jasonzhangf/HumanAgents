import { randomUUID } from 'node:crypto';
import { existsSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  DEFAULT_IMPLICIT_ORCHESTRATION_MAX_RUNTIMES,
  MemberRosterError,
  RESERVED_MANAGER_NAME,
  createMemberFromTemplate,
  defaultRoleTemplate,
  isAllowedWorkerRole,
  removeMemberRecord,
  updateMemberRecord,
  type MemberRoleTemplate,
  type ProjectMemberRecord,
  type ProjectMemberRole,
} from '../../../config/src/index.js';
import {
  createFileControlDomainRosterStore,
  createJournalSharedControlDomainRosterStore,
  type ControlDomainRosterSnapshot,
  type ControlDomainRosterStore,
} from './control-domain-roster-store.js';
import {
  AddressingError,
  dispatchByRole,
  formatCanonicalAgentAddress,
  resolveAgentAddress,
  type CanonicalAddressEntry,
} from '../../../runtime/src/communication/index.js';
import type { ProviderTransportSource } from '../../../adapters/provider/src/index.js';
import { providerRawContentReader } from '../../../adapters/provider/src/evidence.js';
import {
  assertSameScope,
  assertNotExpired,
  ContractError,
  id,
  type Attention,
  type ExplicitTurnPartialResult,
  type ExplicitTurnEndRequestRelation,
  type AgentMemoryContext,
  type AgentMemoryContextInjectionPort,
  type AgentMemoryContextRequest,
  type AgentCapabilities,
  type AgentClosure,
  type AgentDriver,
  type AgentEvent,
  type AgentHandle,
  type AgentInput,
  type AgentOutput,
  type AgentResumeRequest,
  type AgentStartRequest,
  type CycleId,
  type ExecutionRuntimePort,
  type EvidenceRef,
  type ProductTaskToolEvent,
  validateCodeSearchReport,
  validateProductPendingDecision,
  type Checkpoint,
  type Occurrence,
  type OccurrenceTaskBinding,
  type MemoryActorContext,
  type CanonicalMemoryScope,
  type MemoryComparisonView,
  type MemoryDetailView,
  type MemoryInteractionPort,
  type MemoryNamespace,
  type MemoryReviewReceipt,
  type MemoryView,
  type MemoryScope,
  type OrganHealthSnapshot,
  type OperationId,
  type OrganId,
  type RawAsset,
  type ScopeRef,
  type ProviderBinding,
  type ProviderCloseResult,
  type ProviderReadiness,
  type ProviderEvent,
  type StopRequestReceipt,
  type TaskId,
  type TaskFlowBinding,
  canonicalJsonStringify,
  type AuthorizedRequirement,
  type DraftRevision,
  type DraftRevisionInput,
  type DraftRejectClosure,
  type ExecutionPolicyDefinition,
  type Subscription,
  type SubscriptionControlReceipt,
  type SubscriptionControlRequest,
  type SubscriptionState,
  type InteractionDecision,
  type InteractionHistoryQuery,
  type InteractionHistoryResult,
  type InteractionProviderSettlementReceipt,
  type WorkResult,
  type ContextReplacement,
  type ContextView,
  type JournalCommitRef,
  type PlanRevisionRecord,
  type TaskIdentityScope,
  type TaskIdentityRecord,
  type ProductReadMode,
} from '../../../contracts/src/index.js';
import type {
  InteractionParentCommittedFact,
  InteractionParentCommittedRequest,
} from '../../../runtime/src/explicit-brain/index.js';
import type { InteractionParentTurnRawJournalPort, InteractionParentOpenedTurnScopeReadPort } from '../../../runtime/src/explicit-brain/interaction-parent-turn-raw.js';
import { JsonlInteractionParentTurnJournal } from '../../../adapters/jsonl/src/interaction-parent-turn-journal.js';
import { DraftRevisionError } from '../../../core/src/draft-revision.js';
import { directTaskCreateIdentitySource } from '../../../core/src/task-identity.js';
import type { AttentionPort } from '../../../runtime/src/control/attention.js';
import { loadBuiltinAgentTemplate, managementRoleForAgent, type MemoryContextPolicy } from '../../../agent-templates/src/index.js';
import type { CheckpointJournalPort } from '../../../runtime/src/checkpoints/ports.js';
import type { CheckpointCommitPort } from '../../../runtime/src/control/steering.js';
import { submitInteractionClosure, type SubmittedInteractionClosure } from '../../../runtime/src/checkpoints/submission.js';
import type { CheckpointClosurePort } from '../../../runtime/src/checkpoints/ports.js';
import {
  ExplicitIntake,
  type ConfirmRequirementDraft,
  type ConfirmedRequirementDraft,
  type ExplicitInput,
  type ExplicitInputWorkspace,
  type ExplicitIntakeState,
  type ExplicitInteractionStep,
  type ExplicitInteractionStepInput,
  type ExplicitInteractionSnapshot,
  type ExplicitInteractionPartial,
  type MatchResult,
  type Proposal,
  type StatusQueryReceipt,
} from '../../../runtime/src/intake/explicit-intake.js';
import {
  RequirementInbox,
  type InboxReceipt,
  type RequirementInboxState,
  type RequirementTerminalOutcome,
} from '../../../runtime/src/intake/requirement-inbox.js';
import {
  type ConfirmationLedgerState,
  ConfirmationLedger,
  ExecutionPolicyCompiler,
  ExplicitBrainRouterError,
  type PersistedSubmittedReceipt,
  type PersistedFinalSubmitReceipt,
  RequirementSubmissionOwner,
  type RequirementSubmitReceipt,
} from '../../../runtime/src/explicit-brain/router.js';
import {
  nextPolicySlotAfter,
  SubscriptionControlError,
  SubscriptionControlPort,
  type SubscriptionSnapshot,
} from '../../../runtime/src/subscriptions/index.js';
import type { OccurrenceClaimRecord } from '../../../runtime/src/subscriptions/ports.js';
import { ExplicitIntakeError, IntakeError } from '../../../runtime/src/intake/errors.js';
import {
  ADMISSION_QUEUE_KINDS,
  ImplicitBrainFifo,
  RequirementAdmissionError,
  admitRequirement,
  classifyConfirmedRequirement,
  defaultAdmissionQueueConfig,
  type AdmissionQueueKind,
  type RequirementAdmissionReceipt,
} from '../../../runtime/src/admission/index.js';
import {
  projectTaskGrantAuthority,
  type TaskGrantPort,
} from '../../../runtime/src/admission/task-grant.js';
import type { RequirementEnvelope } from '../../../contracts/src/index.js';
import {
  RuntimeTaskControlError,
  RuntimeTaskCoordinator,
  RuntimeTaskEvent,
  projectDurableTaskInventory,
  producedArtifactBody,
  producedArtifactPaths,
  selectProductionOrchestratorStep,
  type RuntimeCheckpointBoundaryPort,
  type DurableTaskInventoryEntry,
  type RuntimeExecutionDriver,
  type RuntimeExecutionDriverInput,
  type RuntimeExecutionAllocation,
  type RuntimeExecutionRelease,
  type RuntimeExplicitBrainJournalState,
  type RuntimeExecutionCapabilities,
  type RuntimeTaskCoordinatorOptions,
  type RuntimeTaskAssembly,
  type RuntimeTaskSnapshot,
  type RuntimeChildLifecycleObserver,
  type RuntimeTaskBoard,
  type RuntimeTaskBoardOwner,
  type RuntimeTaskProviderSettlementReadPort,
} from '../../../runtime/src/ui-runtime/coordinator.js';
import type { RuntimeColdExecutionResumeRequest } from '../../../runtime/src/ui-runtime/cold-execution-resume.js';
import type {
  RuntimeInspectionStopCompletionReadPort,
  RuntimeTaskCloseResult,
  RuntimeTaskDiagnosis,
  RuntimeTaskResolveBlockerResult,
} from '../../../runtime/src/ui-runtime/coordinator.js';
import type { TaskCloseOutcome } from '../../../core/src/lifecycle.js';
import { createDefaultExecutionComposition,
  type ServiceCheckpointReentryRequest,
  type ServiceContextCorrectionRequest,
} from './execution-composition.js';
import type {
  CommittedTaskCheckpointReentryReceipt,
  CommittedTaskContextCorrectionReceipt,
} from './reentry-current-facts.js';
import { TASK_EXECUTION_ACTION_ID } from './task-control.js';
import type { OrchestrationManager } from '../../../runtime/src/orchestration/manager.js';
import { TaskIdentityConsumer } from '../../../runtime/src/orchestration/task-identity.js';
import { TaskPlanRevisionConsumer } from '../../../runtime/src/orchestration/task-plan-revisions.js';
import { JsonlTaskPlanRevisionJournal } from '../../../adapters/jsonl/src/task-plan-revisions.js';
import { JsonlTaskIdentityJournal } from '../../../adapters/jsonl/src/task-identities.js';
import { createJsonlActiveTurnJournal, createJsonlActiveTurnSegmentJournal, decodeActiveTurnRecords, listTaskActiveTurnBindings } from '../../../adapters/jsonl/src/active-turn.js';
import { childToolEventRecords, childToolSources, type ChildToolReadSource } from './child-tool-read.js';
import { JsonlOperationCompletionJournal } from '../../../adapters/jsonl/src/operation-completion.js';
import { ImmutableAssetStore } from '../../../adapters/filesystem/src/index.js';
import { createNativeRecoveryAssets } from '../native-recovery-assets.js';
import { createCheckpointHistoryReader, type CheckpointHistoryReadInput } from './checkpoint-history.js';
import { createProductionInspectionStopPort } from './inspection-composition.js';
import type {
  RuntimeCheckpointAssetBodyProjection,
  RuntimeCheckpointAssetSelector,
  RuntimeCheckpointAssetTarget,
  RuntimeCheckpointDetailProjection,
  RuntimeCheckpointReadProjection,
} from '../../../ui/contracts/checkpoint-history.js';
import type { CheckpointHistoryReader } from './checkpoint-history.js';
import { createJsonlRuntimeTaskCurrentStateJournal } from '../runtime-current-state-journal.js';
import { createTaskPlanHistoryReader, type TaskPlanHistoryCurrentRead } from './task-plan-history.js';
import type { RuntimeTaskPlanHistoryProjection } from '../../../ui/contracts/task-plan-history.js';
// The declared silence budget is owned by the agent-io policy. The dashboard
// reports it as the budget it was measured against; it is never restated here.
import { DEFAULT_AGENT_IO_POLICY } from '../../../runtime/src/agent-io/types.js';
import { projectRuntimeTaskHistory } from './turn-history.js';
import { buildSemanticObservation } from '../../../context-events/src/index.js';
import {
  MemoryCoordinator,
  MemoryCoordinatorError,
  createMemoryInteractionPort,
  type MemoryContextReceipt,
  type MemoryIssue,
} from '../../../runtime/src/memory/index.js';
import {
  OrganHealthManager,
  OrganHealthError,
  healthEvidenceRefs,
} from '../../../runtime/src/health/index.js';
import {
  DecisionTraceJournal,
  ExplicitBrainDecisionError,
  ExplicitBrainTerminalOutputError,
} from '../../../runtime/src/explicit-brain/index.js';
import type {
  ExplicitBrainAgentTarget,
  ExplicitBrainInputInterpreter,
  ExplicitBrainInterpretation,
  ExplicitBrainRequestCandidate,
} from '../explicit-brain-runtime.js';
import type { MemoryReviewState } from '../memory-runtime.js';
import { DeterministicMemoryBackend } from '../../../adapters/memory/src/index.js';
import type { AgentHookRegistry } from '../../../runtime/src/hooks/index.js';
import { validatePersistedToolExecutionFact } from './tool-fact-validation.js';
import {
  ProviderAgentDriver,
  ProviderAdapterError,
  filesystemProviderEvidenceSink,
  type ProviderToolExecutionPort,
  type ProviderEvidenceSink,
} from '../../../adapters/provider/src/index.js';
import {
  type RuntimeDashboardProjection,
  type PublicOutputPublicationProjection,
  type RuntimeLivenessInput,
  type RuntimeSseEvent,
  type RuntimeStatusProjection,
  type RuntimeTaskDashboardProjection,
  type RuntimeTaskErrorProjection,
  type RuntimeTaskEventProjection,
  type RuntimeTaskListProjection,
  type RuntimeProjectReadProjection,
  type RuntimeProjectTaskReadRow,
  type RuntimeRawEventProjection,
  type RuntimeRawRecordBody,
  type RuntimeRawRecordProjection,
  type RuntimeStoredRecordRef,
  type RuntimeSystemReadProjection,
  type RuntimeTaskRecordsProjection,
  type RuntimeTaskRowProjection,
  type RuntimeReadResult,
  type RuntimeMode,
  type RuntimeReadScope,
  type RuntimeReadFailure,
  type RuntimeContextHistoryProjection,
  type RuntimeCommitRefProjection,
  type RuntimeContextReplacementProjection,
  type RuntimeBusinessCycleHistoryProjection,
  type RuntimeBusinessCycleEntryProjection,
  type RuntimeInspectionOccurrenceHistoryProjection,
  type RuntimeInspectionOccurrenceEntryProjection,
  type RuntimeInspectionComparisonProjection,
  type RuntimeMilestoneReviewHistoryProjection,
  type RuntimePoolAvailabilityProjection,
  type TaskDetailProjection,
  type OrganHealthProjection,
  type OrganHealthDimensionProjection,
} from '../../../ui/contracts/runtime.js';
import {
  projectRuntimeDashboard,
  projectRuntimeStatus,
  projectRuntimeSemanticObservation,
  projectRuntimeContextHistory,
  projectRuntimeTaskDashboard,
  projectRuntimeTaskWaitingStatus,
  projectRuntimeTaskList,
  runtimeTaskStateLabel,
  sanitizeSummaryOutput,
  sanitizeUserVisibleOutput,
} from '../../../ui/projection/runtime.js';
import {
  projectMainTopic,
  REMOVABLE_INTERACTION_STATES,
  REMOVABLE_TASK_STATES,
  type MainTopicProjection,
} from '../../../ui/projection/main-topic.js';
import {
  projectMemoryInteraction,
  projectPipelineObservation,
  projectTaskDetail,
  type AgentDebugRole,
  type ObservationAgentDebugInput,
  type ObservationAgentDebugRoleInput,
  type ObservationAgentFrameSource,
  type ObservationHandoffSource,
  type ObservationNodeSource,
  type ObservationNodeToolStepSource,
  type ObservationScopeSource,
  type PipelineObservationWithDebugProjection as PipelineObservationProjection,
} from '../../../ui/projection/index.js';
import { UiProjectionError } from '../../../ui/contracts/models.js';
import type { RuntimeTaskSnapshotInput } from '../../../ui/projection/runtime.js';
import type { RuntimeSemanticObservationEnvelope } from '../../../ui/contracts/runtime.js';
import { nodeRegistry, type PipelineNodeDefinition } from '../../../runtime/src/nodes/node-registry.js';
import type {
  AgentRoleDisplay,
  AgentRoleId,
  LifecycleState,
  ProductBoardIndex,
  ProductPendingDecision,
  PublicOutputBinding,
  PublicOutputJournalPort,
  PublicOutputPublication,
} from '../../../contracts/src/index.js';
import { UiRuntimeApiError, type UiRuntimeApiErrorBody } from './errors.js';
import { canStartProviderRequest } from '../provider-admission.js';
import { readProducedArtifacts, RESPONSES_FILE_SEARCH_TOOL } from '../provider-tool-execution.js';
import { JsonlOrganJournal } from '../../../adapters/jsonl/src/index.js';
import {
  FileCheckpointStore,
  openUiRuntimeOrganJournal,
  readUiRuntimeTaskJournal,
  uiRuntimeControlJournalPath,
  uiRuntimeModeRoot,
  uiRuntimeTaskCheckpointPath,
  type UiRuntimeJournal,
  type UiRuntimeJournalRecord,
} from './journal.js';
import {
  createI2HistoryReader,
  type I2HistoryReadPorts,
  type I2HistoryReader,
} from './i2-history.js';
import { createJsonlI2JournalPort } from '../i2-journal.js';
import { readTaskAgentActivity, type DecodedTaskAgentActivitySelectionQuery,
  type AssembleTaskAgentActivityRemainingSourcesOptions } from './agent-activity-read.js';
import {
  composeProductBoardIndex,
  composeProductSessionRead,
  composeProductSessionMessages,
  inspectionDisplayFactFromProjection,
  productSelectionScope,
  type ProductBoardScope,
  type ProductInteractionFact,
  type ProductInspectionDisplayFact,
  type ProductMessageFact,
  type ProductMemoryReadFacts,
  type ProductReadSelection,
  type ProductSessionRead,
  type ProductTaskEventFact,
} from './product-session-read.js';
import { productResultText, selectProductOutput, type ProductOutputView } from './product-output-read.js';
import {
  composeProductRelations,
  type ProductRelationsRead,
  type ProductTaskRelationFact,
} from './product-relations.js';
import {
  ConfigurationError,
  resolveProjectInput,
  resolveProjectSourceManifest,
  type ConfiguredProjectCatalog,
  type ConfiguredProjectReadSource,
  type RuntimePaths,
} from '../../../config/src/index.js';
import { type ExecutionAgentPort, type RetryCycleConfigSet } from '../../../runtime/src/orchestration/index.js';
import { createJsonlRetryCycleJournalPort, retryCycleJournalFilePath } from '../retry-cycle-journal.js';
import { createJsonlCheckpointJournal, createJsonlContextHistoryPort, createJsonlSemanticHistoryReader } from '../checkpoint-journal.js';
import { AppLifecycleError } from '../errors.js';
import { readRunManifest } from '../run-manifest.js';
import { SessionStore } from '../session-store.js';
import {
  createExplicitBrainRuntime,
  type ExplicitBrainRuntime,
} from '../explicit-brain-runtime.js';
import {
  occurrenceTerminalProduction,
  OccurrenceTerminalError,
  type CommittedExecutionCheckpoint,
} from './occurrence-terminal.js';
import type { OccurrenceTerminalProduction } from './occurrence-consumer.js';
import type { UiRuntimeScheduledOccurrenceAdmission } from './scheduler.js';
import { projectCallUsage, type CallUsageInput, type CallUsageRead } from './call-usage-read.js';

const APP_OWNER = 'humanagent.app';
const CHECKPOINT_ASSET_OWNER = 'humanagent.app.ui-runtime.checkpoint-asset';
const TASK_PLAN_HISTORY_OWNER = 'humanagent.app.ui-runtime.task-plan-history';
const RUNTIME_OWNER = 'humanagent.runtime';
const PROVIDER_EXECUTION_CAPABILITY = 'provider.execution';
// Keep the confirmed FIFO entry observable through real HTTP reads (status and
// task list) before the background drain starts consuming it. A macrotask-only
// delay is too short for a second localhost request to sample the queued state.
const QUEUED_VISIBILITY_WINDOW_MS = 100;

export type RuntimeExecutionMode = 'once' | 'scheduled' | 'recurring';

/**
 * Read-only display projection of one persisted execution plan.
 *
 * `state` is the durable `SubscriptionState` verbatim; the projection never
 * invents a second vocabulary, so a terminal plan keeps its real cause.
 *
 * `canPause`/`canResume`/`canCancelFuture` restate the guards the control owner
 * enforces in `decideSubscriptionControl`: pause requires `active`, resume
 * requires `suspended`, and cancel-future is refused only when the plan is
 * already `cancelled`. They are advisory display facts; the port re-checks them
 * inside its own transaction, so a stale client action still gets the durable
 * typed rejection and this projection never becomes a control truth.
 *
 * `nextDueAt` is the next committed policy slot after the durable
 * `currentOccurrenceOrdinal`, named by the same slot owner `dueTimes`/`schedule`
 * use. It is omitted when the committed schedule has no further slot.
 */
export interface RuntimeTaskPlanProjection {
  readonly subscriptionId: string;
  readonly state: SubscriptionState;
  readonly executionMode: RuntimeExecutionMode;
  readonly nextDueAt?: string;
  readonly canPause: boolean;
  readonly canResume: boolean;
  readonly canCancelFuture: boolean;
}

type RuntimeTaskResumeTarget = {
  readonly taskId: string;
  readonly operationId: string;
};

type RuntimeTaskDashboardView = RuntimeTaskDashboardProjection & {
  readonly history: {
    readonly events: readonly RuntimeTaskEventProjection[];
    readonly hasMore: boolean;
    readonly total: number;
    readonly omitted: number;
    readonly gap: boolean;
  };
  readonly statusSections: {
    readonly business: string;
    readonly waiting: string;
    readonly connection: string;
  };
  /** The persisted plan this task belongs to; absent when the task has no plan. */
  readonly plan?: RuntimeTaskPlanProjection;
  readonly orchestrated?: boolean;
  readonly planRevision?: PlanRevisionRecord;
  readonly planRevisions?: readonly PlanRevisionRecord[];
  /** App-owned exact live continuation candidate; absent for durable-only reads or unsafe states. */
  readonly resumeTarget?: RuntimeTaskResumeTarget;
  readonly resumeIssue?: Pick<UiRuntimeApiErrorBody, 'code' | 'message' | 'nextAction'>;
};

const LIFECYCLE_STATES = new Set([
  'created',
  'admitted',
  'running',
  'settling',
  'succeeded',
  'waiting',
  'blocked',
  'failed',
  'cancelled',
  'stopped',
  'unknown',
  'stale',
]);

export interface TaskCheckpointStore extends CheckpointJournalPort, CheckpointCommitPort {}

/**
 * The task/cycle Organ Journal store the app assembles. It carries checkpoints
 * and durable public-output records on the same file, so the public-output
 * port is resolved from the same store rather than a second journal.
 */
export type PublicOutputCheckpointStore = TaskCheckpointStore & PublicOutputJournalPort;

export interface UiRuntimeMemoryComposition {
  readonly coordinator: MemoryCoordinator;
  readonly backend: DeterministicMemoryBackend;
  readonly projectKey: string;
  readonly roleId?: string;
  readonly tokenBudget?: number;
  readonly interaction?: MemoryInteractionPort;
  readonly bindingRef?: string;
  readonly checkpointBoundary?: RuntimeCheckpointBoundaryPort;
  readonly reviewState?: () => Promise<MemoryReviewState>;
  readonly reconcileTaskScope?: (input: { readonly taskScope: ScopeRef }) => Promise<void>;
}

/**
 * The five execution ports the single Runtime coordinator consumes. The native
 * launch assembly supplies them from one `createDefaultExecutionComposition`;
 * a pure-library fixture supplies only `admitExecution`.
 */
type ServiceExecutionPorts = Pick<
  RuntimeTaskCoordinatorOptions,
  'admitExecution' | 'createDriver' | 'coldExecution' | 'currentStatePort' | 'currentStateFacts' | 'preparedExecutionStop'
  | 'inspectionStop' | 'executionPlanRevisionPort' | 'roleModelBindings' | 'orchestratorDecisionPort'
  | 'closeRetainedTransientRetryProvider'
> & {
  /**
   * The one canonical cold-resume selector. The launch execution composition
   * binds it from the retained allocation and the canonical source owners, so
   * the public consumer never supplies a business turn or a predecessor. It is
   * an App adapter port, not a Runtime coordinator option.
   */
  readonly resolveColdExecutionResumeRequest?: (input: {
    readonly taskId: TaskId;
    readonly operationId: OperationId;
  }) => Promise<RuntimeColdExecutionResumeRequest>;
  /**
   * The two confirmed-control facades bound to the physical owners. The
   * assembly owns `filePath`, `journal` and `principalOwner`; the public
   * consumer supplies only the confirmed business intent and reads the real
   * C1 receipt back.
   */
  readonly executeConfirmedTaskContextCorrection?: (
    request: ServiceContextCorrectionRequest,
  ) => Promise<CommittedTaskContextCorrectionReceipt>;
  readonly executeConfirmedTaskCheckpointReentry?: (
    request: ServiceCheckpointReentryRequest,
  ) => Promise<CommittedTaskCheckpointReentryReceipt>;
};

/**
 * The original coordinator callbacks the native composition needs. They are
 * captured before the coordinator exists and only delegate lazily, so the
 * composition never executes a callback during construction.
 */
type ServiceCoordinatorCallbacks = Pick<
  RuntimeTaskCoordinator,
  'publishCurrentTurnState' | 'closedTurnPlannerPool' | 'recordProviderRequestIdentity'
  | 'openTaskInputRequest' | 'updateTaskTitle'
>;

/**
 * The public cold-resume receipt. It carries only the identities the bound
 * selector and the Runtime snapshot actually read back; it never invents a
 * capture, receipt or control field.
 */
export interface UiRuntimeExecutionResumeReceipt {
  readonly state: RuntimeExecutionRelease['state'];
  readonly taskId: string;
  readonly operationId: string;
  readonly businessTurnId: string;
  readonly executionEpoch?: number;
}

type CurrentExecutionView = Pick<RuntimeTaskSnapshot,
  'taskId' | 'operationId' | 'executionEpoch' | 'state' | 'allowedActions' | 'nextStep' | 'error'>;

export interface UiRuntimeGrantExecutionReceipt {
  readonly state: 'not-applicable' | 'current' | 'released' | 'blocked';
  readonly selector?: Pick<RuntimeTaskSnapshot, 'taskId' | 'operationId' | 'executionEpoch'>;
  readonly current?: CurrentExecutionView;
  readonly apiError?: UiRuntimeApiErrorBody;
}

export interface ExplicitProviderSettlementReadInput {
  readonly interactionId: string;
  readonly inputRevision: number;
  readonly turnId: string;
}

/**
 * App boundary over the Runtime exact-read owner. The formal composition binds
 * one parent Journal and interaction scope; the public client can only name the
 * declared interaction, revision and logical turn. An absent Journal owner is
 * explicit, so no route fabricates an empty receipt.
 */
export interface ExplicitProviderSettlementReadPort {
  read(input: ExplicitProviderSettlementReadInput): Promise<InteractionParentCommittedFact<InteractionProviderSettlementReceipt>>;
}

export interface ProductSessionReadScope {
  readonly projectKey: string;
  readonly mode: 'fake' | 'rcc';
  readonly taskId?: string;
  readonly sessionId?: string;
}

export type ProductReadRequestScope = ProductBoardScope | ProductSessionReadScope;

export type InteractionProviderRequestReadValue = {
  readonly surface: 'runtime-interaction-provider-request';
  readonly scope: { readonly kind: 'interaction'; readonly projectKey: string; readonly mode: RuntimeMode; readonly interactionId: string; readonly inputRevision: number };
  readonly origin: { readonly turnId: string; readonly executionEpoch: number; readonly requestId: string; readonly parentRequestId?: string };
  readonly evidenceRefs: readonly EvidenceRef[];
  readonly content: readonly unknown[];
};

export type ProductSessionReadWithDebug = ProductSessionRead & {
  readonly toolEvents?: readonly ProductTaskToolEvent[];
  /** Standard per-call usage. It is top-level and never depends on debug. */
  readonly usage: CallUsageRead | null;
  readonly usageFailure?: RuntimeReadFailure;
  readonly debug?: {
    readonly request?: RuntimeReadResult<InteractionProviderRequestReadValue>;
  };
};

export interface UiRuntimeTaskControlTarget {
  readonly projectKey: string;
  readonly mode: RuntimeMode;
}

export interface UiRuntimeServiceOptions {
  readonly mode: 'fake' | 'rcc';
  readonly agentRoster?: readonly Pick<import('../../../config/src/index.js').AgentConfig, 'agentId' | 'roleId' | 'managementRole'>[];
  readonly maxConcurrentTasks?: number;
  readonly implicitOrchestrationMaxRuntimes?: number;
  readonly onImplicitOrchestrationLimitChange?: (limit: number) => void;
  readonly controlStateRoot?: string;
  readonly machineName?: string;
  readonly organId: OrganId;
  readonly principalOwner?: string;
  readonly binding: ProviderBinding;
  readonly port: ExecutionRuntimePort;
  readonly checkpointStoreFor: (taskId: TaskId, cycleId: CycleId) => PublicOutputCheckpointStore;
  readonly effectLedgerFor?: RuntimeTaskCoordinatorOptions['effectLedgerFor'];
  readonly autoResumeOnHydrate?: boolean;
  readonly attentionPort: AttentionPort;
  readonly providerState: string;
  readonly providerReadiness?: ProviderReadiness;
  /**
   * The single task-scoped execution authority. When bound, a confirmed Task is
   * only materialized and acknowledged: execution auto-starts only after the
   * verified origin holds a `granted` task grant. The explicit `fake` launch
   * binds none and keeps its fixture simulation.
   */
  readonly taskGrantPort?: TaskGrantPort;
  readonly providerSource?: ProviderTransportSource;
  readonly providerError?: RuntimeTaskErrorProjection;
  readonly hookRegistry?: AgentHookRegistry;
  readonly journal?: UiRuntimeJournal;
  readonly interactionJournal?: UiRuntimeJournal;
  readonly closurePort: CheckpointClosurePort;
  readonly now?: () => Date;
  /**
   * Explicit override of the UI runtime execution budget. Absent keeps
   * `DEFAULT_UI_EXECUTION_EVENT_BUDGET`, the production-calibrated backstop.
   * Fixtures and accelerated-clock tests must pass their own values instead of
   * relying on the production defaults.
   */
  readonly executionBudget?: Partial<import('../../../runtime/src/agent-io/types.js').AgentIoEventBudget>;
  readonly projectKey?: string;
  readonly workspaceRoot?: string;
  readonly providerTools?: import('../../../contracts/src/index.js').ProviderToolDefinition[];
  readonly providerToolExecutor?: ProviderToolExecutionPort;
  /**
   * Upper bound on provider tool rounds per execution. Real long-horizon tasks
   * need more than a couple of rounds, so the bound is an explicit assembly
   * decision rather than an adapter default.
   */
  readonly providerToolRoundLimit?: number;
  readonly toolOutputStore?: import('../provider-tool-execution.js').UiRuntimeToolOutputStore;
  readonly childToolOutputStore?: Pick<import('../provider-tool-execution.js').UiRuntimeToolOutputStore, 'readReport'>;
  readonly explicitBrainAgentMessage?: (input: {
    readonly recipientRef: string;
    readonly messageRef: string;
    readonly messageClass: 'control' | 'data' | 'observation';
  }) => Promise<unknown>;
  readonly explicitBrainAgentQuery?: (input: { readonly agentRef: string; readonly scopeRef: string }) => Promise<unknown>;
  readonly explicitBrainAgentTargets?: readonly ExplicitBrainAgentTarget[];
  readonly explicitBrainInterpreter: ExplicitBrainServiceInterpreter;
  /** Read-only exact Provider settlement receipt over the composition-bound parent Journal. */
  readonly explicitProviderSettlementRead?: ExplicitProviderSettlementReadPort;
  /** Exact committed settlement proof for the same native recovery journal. */
  readonly nativeProviderSettlement?: RuntimeTaskProviderSettlementReadPort;
  /** The composition-bound parent Journal; bound reads reuse this instance instead of opening a second authority. */
  readonly interactionParentJournal?: InteractionParentTurnRawJournalPort & InteractionParentOpenedTurnScopeReadPort;
  /** Collector-owned committed per-call usage facts for the existing authorized product session read. */
  readonly callUsage?: {
    readonly read: (input: {
      readonly projectKey: string;
      readonly mode: ProductReadMode;
      readonly interactionId?: string;
      readonly taskId?: string;
      readonly occurrenceTaskIds?: readonly string[];
    }) => Promise<readonly CallUsageInput[] | RuntimeReadResult<readonly CallUsageInput[]>>;
  };
  /**
   * The existing Task identity owner over the same control Organ Journal the
   * runtime already persists. The service never opens its own journal or mints
   * identity from snapshot/log/model metadata; it only binds the confirmed
   * typed requirement source to the Task it just created or reused. Absent on
   * a genuine typed new-task create, the dispatch fails instead of fabricating
   * an identity.
   */
  readonly taskIdentity?: TaskIdentityConsumer;
  readonly memory: UiRuntimeMemoryComposition;
  /**
   * The single owner of persisted execution plans (subscriptions). The app
   * assembly injects the durable port; the service only wires the confirmed
   * revision's execution policy into it.
   */
  readonly subscriptionControl?: SubscriptionControlPort;
  /** Canonical RuntimePaths for the serve-bound project. */
  readonly runtimePaths?: RuntimePaths;
  /** Declared physical native Journal for the bound runtime's readonly history. */
  readonly executionJournalPath?: string;
  /** Read-only I2 history authority; absent reports explicit unavailable. */
  readonly i2History?: I2HistoryReadPorts;
  /** Config-owned resolver for declared projects in the current control root. */
  readonly projectCatalog?: () => Promise<ConfiguredProjectCatalog>;
  readonly providerRetryConfig?: {
    readonly config: RetryCycleConfigSet;
    readonly journalRoot: string;
  };
  readonly runtimeComposition?: {
    readonly hydrateReadFor?: RuntimeTaskCoordinatorOptions['hydrateReadFor'];
    readonly createTaskAssembly?: (input: {
      readonly task: import('../../../contracts/src/index.js').Task;
      readonly scope: import('../../../contracts/src/index.js').ScopeRef;
      readonly checkpointJournal: TaskCheckpointStore;
      readonly executionAgent?: ExecutionAgentPort;
      readonly maxAttempts?: number;
      readonly childCallPort?: import('../../../runtime/src/orchestration/types.js').ChildCallPort;
    }) => RuntimeTaskAssembly;
    /**
     * Pure-library fixtures and fake contracts bind the real admission owner
     * directly on the original coordinator. Production launch uses
     * `createExecutionPorts` instead so it never opens a second coordinator.
     */
    readonly admitExecution?: RuntimeTaskCoordinatorOptions['admitExecution'];
    readonly executionPlanRevisionPort?: RuntimeTaskCoordinatorOptions['executionPlanRevisionPort'];
    readonly roleModelBindings?: RuntimeTaskCoordinatorOptions['roleModelBindings'];
    readonly orchestratorDecisionPort?: RuntimeTaskCoordinatorOptions['orchestratorDecisionPort'];
    /** Same cancellable transient-retry wait contract used by the coordinator. */
    readonly transientRetryWaiter?: RuntimeTaskCoordinatorOptions['transientRetryWaiter'];
    /**
     * Launch assembly of the full native execution ports. It is called exactly
     * once, before the coordinator is constructed; the supplied callbacks only
     * delegate lazily to that same coordinator.
     */
    readonly createExecutionPorts?: (coordinator: ServiceCoordinatorCallbacks) => ServiceExecutionPorts;
    /**
     * The configured native Provider selection the launch composition needs to
     * build its real execution driver. Absent for fake mode and pure fixtures.
     */
    readonly prepareAgentProvider?: Parameters<typeof createDefaultExecutionComposition>[0]['prepareAgentProvider'];
  };
  /**
   * Narrow durable boundary for the Runtime-owned active turn. The App
   * assembles the port; the Runtime owns the facts. When absent the prior
   * behaviour is unchanged.
   */
  readonly activeTurnJournal?: import('../../../runtime/src/context/active-turn-journal.js').ActiveTurnJournalPort;
  readonly activeTurnJournalFor?: import('../../../runtime/src/ui-runtime/coordinator.js').RuntimeTaskCoordinatorOptions['activeTurnJournalFor'];
  readonly initialInputStore?: import('../../../runtime/src/ui-runtime/coordinator.js').RuntimeTaskCoordinatorOptions['initialInputStore'];
  readonly recoveryReferencesFor?: import('../../../runtime/src/ui-runtime/coordinator.js').RuntimeTaskCoordinatorOptions['recoveryReferencesFor'];
  /** Native raw writes and acceptance must refer to the same actual execution. */
  readonly rawEvidence?: ProviderEvidenceSink;
  /**
   * Real Runtime permission/binding snapshot used to open the active turn.
   * Required whenever `activeTurnJournal` is bound; a missing snapshot stops
   * the active turn open instead of fabricating a permission revision.
   */
  readonly permissionSnapshot?: import('../../../runtime/src/admission/admitted-turn.js').RuntimeBindingSnapshot;
  /**
   * Durable store for refined child delivery assets. Required when the active
   * turn journal is bound so a cold read can resolve a child delivery.
   */
  readonly refinedDeliveryStore?: import('../../../runtime/src/ui-runtime/coordinator.js').RefinedDeliveryStore;
}

interface ExplicitBrainRequestCandidateContext {
  readonly candidates: readonly ExplicitBrainRequestCandidate[];
  readonly targets: ReadonlyMap<string, {
    readonly candidate: ExplicitBrainRequestCandidate;
    readonly snapshot: ExplicitInteractionSnapshot;
    readonly task: RuntimeTaskSnapshot | undefined;
  }>;
}

const EXPLICIT_REQUEST_CANDIDATE_LIMIT = 32;
const EXPLICIT_REQUEST_SUMMARY_LIMIT = 1000;

type ExplicitBrainServiceInterpretation =
  | (ExplicitBrainInterpretation & {
      readonly requestRelation?: ExplicitTurnEndRequestRelation;
    })
  | ExplicitTurnPartialResult;
type ExplicitBrainServiceInterpreter = {
  interpret(input: Parameters<ExplicitBrainInputInterpreter['interpret']>[0] & {
    readonly requestCandidates?: readonly ExplicitBrainRequestCandidate[];
    readonly resumePartialRef?: string;
  }): Promise<ExplicitBrainServiceInterpretation>;
};

export interface ExplicitBrainReceipt {
  /**
   * Present on the typed final-submit path; the legacy confirmation path keeps
   * its historical shape (only `requirement`).
   */
  readonly status?: 'submitted' | 'duplicate';
  readonly requirement:
    | (AuthorizedRequirement & { readonly status: 'submitted' | 'duplicate' })
    | RequirementSubmitReceipt;
}

/**
 * The new-task form's single authorization submit. When it carries an
 * execution policy the runtime takes the typed draft-revision path: it creates
 * or refines the exact revision, confirms it, and submits it once. Without an
 * execution policy the legacy confirmation path is unchanged.
 */
export interface ExplicitInputSubmission extends Omit<ExplicitInput, 'workspace'> {
  /**
   * Requested project target carried by the input. A raw absolute directory is
   * resolved through the config owner into the recorded `ExplicitInputWorkspace`
   * target (canonical directory plus projectKey); an already-resolved target is
   * passed through. Absent keeps the serve-bound default workspace.
   */
  readonly workspace?: string | ExplicitInputWorkspace;
  /**
   * Requested project directory carried by the HTTP transport before config
   * resolution. The server passes the raw string here; in-process callers may
   * pass the resolved target on `workspace` instead.
   */
  readonly workspaceRequest?: string;
}

export interface ConfirmExplicitRequirementInput extends ConfirmRequirementDraft {
  readonly requestKind?: 'new-task-create' | 'existing-task-change';
  readonly taskRef?: TaskId;
  readonly executionPolicy?: ExecutionPolicyDefinition;
  readonly goal?: string;
  readonly scope?: string;
  readonly constraints?: readonly string[];
  readonly deliverables?: readonly string[];
  readonly idempotencyKey?: string;
  readonly draftRevisionVersion?: number;
  readonly draftRevisionHash?: string;
}

export interface RefineExplicitDraftInput {
  readonly draftId: string;
  readonly baseRevisionVersion: number;
  readonly requestedRevisionHash: string;
  readonly fields: Readonly<Record<string, unknown>>;
  readonly instructionRef?: string;
  readonly idempotencyKey?: string;
}

export interface ExplicitBrainDispatchReceipt {
  readonly requirement: InboxReceipt;
  readonly taskId: TaskId;
  readonly operationId?: OperationId;
  readonly executionEpoch?: number;
}

type ExplicitBrainDispatchAttempt =
  | { readonly kind: 'dispatched'; readonly receipt: ExplicitBrainDispatchReceipt }
  | { readonly kind: 'retired'; readonly outcome: RequirementTerminalOutcome }
  | { readonly kind: 'empty' };

interface DispatchLedgerEntry {
  readonly draftId: string;
  readonly taskId: TaskId;
  readonly operationId: OperationId;
  readonly executionEpoch?: number;
}

interface BoundMemoryContext {
  readonly executionEpoch: number;
  readonly receipt: MemoryContextReceipt;
}

interface RequirementAdmissionObservation {
  readonly taskId: TaskId;
  readonly queue: AdmissionQueueKind;
  readonly receipt: RequirementAdmissionReceipt;
}

function requirementAdmissionObservation(input: {
  readonly taskId: TaskId;
  readonly queue: AdmissionQueueKind;
  readonly receipt: unknown;
}): RequirementAdmissionObservation {
  return {
    taskId: input.taskId,
    queue: input.queue,
    receipt: validateRequirementAdmissionReceipt(input.receipt),
  };
}

function durableRequirementAdmissionsFromRecords(
  records: readonly UiRuntimeJournalRecord[],
): ReadonlyMap<string, RequirementAdmissionObservation> {
  const admissions = new Map<string, RequirementAdmissionObservation>();
  for (const record of records) {
    if (record.kind !== 'explicit-brain.state' || record.state.requirementAdmissions === undefined) continue;
    admissions.clear();
    for (const admission of record.state.requirementAdmissions) {
      admissions.set(admission.taskId.value, requirementAdmissionObservation(admission));
    }
  }
  return admissions;
}

interface QueuedRequirementObservation {
  readonly requirementId: string;
  readonly draftId: string;
  readonly fifoSeq: number;
  readonly normalizedInput: string;
  readonly queue: AdmissionQueueKind;
}

function validateRequirementAdmissionReceipt(value: unknown): RequirementAdmissionReceipt {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw new UiRuntimeApiError(
      'ui-runtime.journal.invalid-admission',
      APP_OWNER,
      'persisted requirement admission receipt is not an object',
      'repair the UI runtime journal before restoring the requirement admission projection',
      500,
    );
  }
  const receipt = value as Partial<RequirementAdmissionReceipt>;
  const classified = receipt.classified;
  const decision = receipt.decision;
  if (
    !classified
    || !ADMISSION_QUEUE_KINDS.includes(classified.queue)
    || !decision
    || !['admitted', 'waiting', 'blocked'].includes(decision.status)
    || decision.queue !== classified.queue
  ) {
    throw new UiRuntimeApiError(
      'ui-runtime.journal.invalid-admission',
      APP_OWNER,
      'persisted requirement admission receipt has an invalid classified queue or decision',
      'repair the UI runtime journal before restoring the requirement admission projection',
      500,
    );
  }
  return receipt as RequirementAdmissionReceipt;
}

export interface MemoryContextPending {
  readonly state: 'pending';
  readonly operationId: string;
  readonly ownerId: string;
  readonly nextAction: string;
}

function observationNodeState(state: string): LifecycleState {
  if (LIFECYCLE_STATES.has(state)) return state as RuntimeTaskSnapshot['state'];
  return 'unknown';
}

/** A pipeline node plus whether the runtime actually reported a fact for it. */
interface ObservationNodeFacts {
  readonly node: Omit<ObservationNodeSource, 'childScopeRef'>;
  readonly projected: boolean;
}

/**
 * Observation facts are derived from `RuntimeTaskSnapshot` only. A node the runtime reports no fact
 * for stays `created` with an explicit unprojected summary and zero evidence: the observation
 * surface never invents queue depth, admission outcome, memory curation or tool content.
 */
function observationNodeFacts(
  definition: PipelineNodeDefinition,
  task: RuntimeTaskSnapshot,
  toolSteps: readonly ObservationNodeToolStepSource[],
  admission: RequirementAdmissionObservation | undefined,
  publicOutput: PublicOutputPublicationProjection | undefined = toPublicOutputProjection(task.publicOutput),
): ObservationNodeFacts {
  const inputRef = `task://${task.taskId.value}/input`;
  const base = {
    nodeId: definition.nodeId,
    title: definition.title,
    kind: definition.kind,
    owner: agentIdForRole(definition.ownerRole),
    ownerAgentRole: definition.ownerRole,
    iteration: task.executionEpoch ?? 1,
    updatedAt: task.updatedAt,
    inputRefs: [] as readonly string[],
    outputRefs: [] as readonly string[],
    evidenceRefs: task.events.flatMap((event) => event.evidenceRefs),
  };
  const unprojected = {
    ...base,
    state: 'created' as const,
    summary: `运行时尚未投影「${definition.title}」的事实。`,
    inputRefs: [] as readonly string[],
    outputRefs: [] as readonly string[],
    evidenceRefs: [] as readonly EvidenceRef[],
  };
  switch (definition.nodeId) {
    case 'sensory.inbox':
      return task.input
        ? { node: { ...base, state: 'succeeded', summary: task.input, inputRefs: [inputRef] }, projected: true }
        : { node: unprojected, projected: false };
    case 'explicit.normalize':
      return task.input
        ? {
          node: { ...base, state: 'succeeded', summary: task.directive, inputRefs: [inputRef], outputRefs: [`task://${task.taskId.value}/directive@${task.directiveRevision}`] },
          projected: true,
        }
        : { node: unprojected, projected: false };
    case 'task.correlate-or-create':
      return task.input
        ? {
          node: { ...base, state: 'succeeded', summary: `已关联任务 ${task.taskId.value}`, outputRefs: [`task://${task.taskId.value}`] },
          projected: true,
        }
        : { node: unprojected, projected: false };
    case 'implicit.classify':
      return admission
        ? {
          node: {
            ...base,
            state: 'succeeded',
            summary: `已分类为 ${admission.queue} 队列（${admission.receipt.decision.condition}）。`,
            outputRefs: [`task://${task.taskId.value}/queue/${admission.queue}`],
            activity: [{
              activityRef: `task://${task.taskId.value}/admission/${admission.receipt.decision.queue}`,
              summary: admission.receipt.decision.reason,
              occurredAt: task.updatedAt,
            }],
          },
          projected: true,
        }
        : { node: unprojected, projected: false };
    case 'interactive.queue':
    case 'execution.queue':
    case 'research.queue':
    case 'maintenance.queue': {
      const queue = definition.nodeId.slice(0, -'.queue'.length) as AdmissionQueueKind;
      if (!admission) return { node: unprojected, projected: false };
      const selected = admission.queue === queue;
      return {
        node: {
          ...base,
          state: selected ? 'admitted' : 'created',
          summary: selected
            ? `已选择 ${queue} 队列并完成准入：${admission.receipt.decision.reason}`
            : `本次需求分类为 ${admission.queue}，未选择 ${queue} 队列。`,
          outputRefs: selected ? [`task://${task.taskId.value}/queue/${queue}`] : [],
          activity: [{
            activityRef: `task://${task.taskId.value}/queue/${queue}/classification`,
            summary: selected
              ? `selected=${queue}; condition=${admission.receipt.decision.condition}`
              : `selected=${admission.queue}; condition=${admission.receipt.decision.condition}`,
            occurredAt: task.updatedAt,
          }],
        },
        projected: true,
      };
    }
    case 'resource.admission':
      return task.state === 'created'
        ? { node: unprojected, projected: false }
        : { node: { ...base, state: 'succeeded', summary: `任务状态 ${task.state}，已越过准入` }, projected: true };
    case 'pipeline.execute':
      return task.operationId === undefined
        ? { node: unprojected, projected: false }
        : {
          node: {
            ...base,
            state: task.state,
            summary: task.output || task.currentState,
            // The provider binding's own turn identity. `requestIdentity` is the
            // request the binding reported before the first event arrived; the
            // newest event turn id is the durable record of the same identity.
            ...(latestTurnId(task) === undefined ? {} : { turnId: latestTurnId(task)! }),
            inputRefs: [`operation://${task.operationId}/input`],
            outputRefs: task.output ? [`operation://${task.operationId}/output`] : [],
            evidenceRefs: task.events.flatMap((event) => event.evidenceRefs).slice(-5),
            toolSteps,
          },
          projected: true,
        };
    case 'settle':
      return task.checkpoint
        ? {
          node: {
            ...base,
            state: observationNodeState(task.checkpoint.outcome),
            summary: task.checkpoint.summary,
            outputRefs: [`checkpoint://${task.checkpoint.checkpointId}`],
            evidenceRefs: task.checkpoint.evidenceRefs,
          },
          projected: true,
        }
        : { node: unprojected, projected: false };
    case 'task.output':
      return publicOutput?.state === 'committed' && publicOutput.commits.length > 0
        ? {
          node: {
            ...base,
            state: task.state,
            summary: publicOutput.commits.map((commit) => commit.text).join(''),
            outputRefs: [`task://${task.taskId.value}/output`],
          },
          projected: true,
        }
        : { node: unprojected, projected: false };
    case 'memory.agent':
      // Memory analysis has its own durable owner and projection. A task or
      // orchestration state alone does not prove that this task's Memory
      // operation was requested, running, or completed.
      return { node: unprojected, projected: false };
    default:
      // The four routing queues and implicit classification have no runtime observable yet.
      return { node: unprojected, projected: false };
  }
}

function agentIdForRole(role: AgentRoleDisplay): string {
  return `agent-${role}`;
}

/**
 * One ownership frame per registry owner role. Frames carry no invented state: a frame declares which
 * agent owns which nodes, the display string states exactly where the ownership comes from, and the
 * iteration is the round counter of the nodes it owns (`executionEpoch`, `1` before any execution).
 */
function agentFrames(roles: readonly AgentRoleDisplay[], iteration: number): ObservationAgentFrameSource[] {
  return [...new Set(roles)].map((role) => ({
    agentId: agentIdForRole(role),
    role,
    stateDisplay: '归属来自流水线注册表',
    iteration,
  }));
}

/**
 * The node the runtime reports as current, translated to the registry node that carries the same
 * fact. `provider.tool`/`provider.model` are provider sub-steps of `pipeline.execute`.
 */
function currentNodeOfPipeline(task: RuntimeTaskSnapshot): string | undefined {
  switch (task.currentNode) {
    case 'input.received':
      return 'sensory.inbox';
    case 'provider.execute':
    case 'provider.tool':
    case 'provider.model':
    case 'orchestration.plan':
      return 'pipeline.execute';
    case 'checkpoint.commit':
      return 'settle';
    default:
      return undefined;
  }
}

/**
 * Handoffs only exist between agents whose downstream node already carries a runtime fact, and they
 * carry the evidence the upstream node projected.
 */
function observationHandoffs(
  nodes: readonly ObservationNodeSource[],
  projectedNodeIds: ReadonlySet<string>,
): ObservationHandoffSource[] {
  const byNodeId = new Map(nodes.map((node) => [node.nodeId, node]));
  const handoff = (handoffId: string, fromNodeId: string, toNodeId: string): ObservationHandoffSource => {
    const from = byNodeId.get(fromNodeId);
    const to = byNodeId.get(toNodeId);
    return {
      handoffId,
      fromNodeId,
      toNodeId,
      carrySummary: from?.summary ?? '',
      payloadPreview: `${fromNodeId} → ${toNodeId}：携带 ${from?.evidenceRefs.length ?? 0} 条 evidence`,
      notCarried: `${fromNodeId} 未投影的事实不传递给 ${toNodeId}`,
      occurredAt: from?.updatedAt,
    };
  };
  const carried = (nodeId: string): boolean => projectedNodeIds.has(nodeId);
  const handoffs: ObservationHandoffSource[] = [];
  if (carried('explicit.normalize') && carried('sensory.inbox')) {
    handoffs.push(handoff(`handoff-sensory-inbox-to-normalize`, 'sensory.inbox', 'explicit.normalize'));
  }
  if (carried('explicit.normalize') && carried('pipeline.execute')) {
    handoffs.push(handoff(`handoff-normalize-to-pipeline`, 'explicit.normalize', 'pipeline.execute'));
  }
  if (carried('pipeline.execute') && carried('settle')) {
    handoffs.push(handoff(`handoff-pipeline-to-settle`, 'pipeline.execute', 'settle'));
  }
  if (carried('settle') && carried('task.output')) {
    handoffs.push(handoff(`handoff-settle-to-output`, 'settle', 'task.output'));
  }
  if (carried('settle') && carried('memory.agent')) {
    handoffs.push(handoff(`handoff-settle-to-memory`, 'settle', 'memory.agent'));
  }
  return handoffs;
}

/**
 * The real provider turn identity of a task, taken from the runtime events the
 * provider binding stamped, or from the identity the binding reported for the
 * in-flight request. It is undefined when the provider never reported one.
 */
function latestTurnId(task: RuntimeTaskSnapshot): string | undefined {
  const fromEvents = task.events.reduce<string | undefined>((found, event) => event.turnId ?? found, undefined);
  return fromEvents ?? task.requestIdentity?.turnId;
}

/**
 * Tool-call history from `provider.tool` events only: the step id, the owner that reported the call,
 * its status and the returned content. Model-private reasoning is never part of an event, so it can
 * never reach this projection.
 */
function observationToolSteps(task: RuntimeTaskSnapshot): ObservationNodeToolStepSource[] {
  const calls = new Map<string, RuntimeTaskEvent>();
  for (const event of task.events.filter((item) => item.kind === 'provider.tool')) {
    const key = event.callId ?? `${event.eventId}`;
    if (!calls.has(key)) calls.set(key, event);
  }
  const resultsByCall = new Map<string, RuntimeTaskEvent>();
  for (const event of task.events.filter((item) => item.kind === 'provider.tool-result')) {
    const key = event.callId ?? event.eventId;
    if (!resultsByCall.has(key)) resultsByCall.set(key, event);
  }
  const steps: ObservationNodeToolStepSource[] = [];
  for (const [key, call] of calls) {
    const result = resultsByCall.get(key);
    const status = result ? resultStatus(result) : 'unknown';
    const name = result?.toolId ?? call.toolId ?? '未标注工具';
    const stepId = call.callId ?? result?.callId ?? call.eventId;
    const durationMs = result
      ? Math.max(0, Date.parse(result.occurredAt) - Date.parse(call.occurredAt))
      : undefined;
    const returned = result
      ? [
          `status=${status}`,
          result.outputRef ? `outputRef=${result.outputRef}` : result.outputDigest ? `outputDigest=${result.outputDigest}` : 'output=missing',
          call.arguments === undefined ? '' : `arguments=${JSON.stringify(call.arguments)}`,
          result.error ? `error=${result.error.code}: ${result.error.message}` : '',
          Number.isFinite(durationMs) ? `durationMs=${durationMs}` : '',
          result.evidenceRefs.length > 0 ? `evidenceRefs=${result.evidenceRefs.length}` : '',
        ].filter(Boolean).join(' · ')
      : [
          'status=unknown',
          `call=${call.summary.trim() || call.eventId}`,
          call.arguments === undefined ? '' : `arguments=${JSON.stringify(call.arguments)}`,
        ].filter(Boolean).join(' · ');
    if (!stepId.trim() || !name.trim()) continue;
    steps.push({
      stepId,
      name,
      status,
      returned,
      occurredAt: call.occurredAt,
      ...(call.turnId === undefined ? {} : { turnId: call.turnId }),
    });
  }
  return steps;
}

interface ObservationAgentDebugRuntimeContext {
  readonly binding?: ProviderBinding;
  readonly availableToolNames?: readonly string[];
  readonly memoryContext?: MemoryContextReceipt;
  readonly memoryCandidates?: readonly {
    readonly candidateId: string;
    readonly state: string;
    readonly taskId?: string;
    readonly summary: string;
    readonly sourceRefs: readonly string[];
  }[];
  readonly interactionTraces?: readonly import('../../../contracts/src/index.js').DecisionTraceRecord[];
  readonly roleOverrides?: Partial<Record<AgentRoleId, ObservationAgentDebugRoleInput>>;
}

function buildObservationAgentDebugInput(
  task: RuntimeTaskSnapshot,
  toolSteps: readonly ObservationNodeToolStepSource[],
  admission: RequirementAdmissionObservation | undefined,
  publicOutput: PublicOutputPublicationProjection | undefined,
  debugContext?: ObservationAgentDebugRuntimeContext,
): ObservationAgentDebugInput {
  const byRole: Partial<Record<AgentRoleId, ObservationAgentDebugRoleInput>> = {};
  const taskStartInstant = task.events[0]?.occurredAt ?? task.updatedAt;
  const taskEndInstant = task.updatedAt;

  // 1. interaction
  const interactionTraces = debugContext?.interactionTraces ?? [];
  if (task.input || task.directive || interactionTraces.length > 0) {
    const traceCalls = interactionTraces
      .filter((trace) => trace.tool !== undefined)
      .map((trace, index) => {
        const tool = trace.tool!;
        const failed =
          trace.execution?.settlement.state === 'failed'
          || trace.execution?.admission === 'rejected'
          || trace.execution?.admission === 'capability-denied'
          || trace.execution?.admission === 'permission-denied';
        return {
          callId: tool.toolIntentId || `interaction-tool-${index + 1}`,
          toolName: tool.toolRef,
          state: failed ? ('failed' as const) : ('succeeded' as const),
          durationMs: 0,
          redactedInputSummary: tool.selectedBecause.slice(0, 256),
          outputRef: trace.execution?.resultRef ?? null,
          errorMessage: trace.execution?.failureRef ?? null,
        };
      });
    const turnId = `turn:interaction:${task.taskId.value}:r${task.directiveRevision || 1}`;
    const contextRootId = `ctx:interaction:${task.taskId.value}:r${task.directiveRevision || 1}`;
    byRole.interaction = {
      agentRole: 'interaction',
      invocationStatus: 'completed',
      latestInvocation: {
        invocationId: `inv:interaction:${turnId}`,
        agentRole: 'interaction',
        sourceNodeId: 'explicit.normalize',
        taskId: task.taskId.value,
        operationId: task.operationId ?? null,
        turnId,
        executionEpoch: task.executionEpoch ?? 1,
        boundPlanRevisionId: null,
        boundPlanStepId: null,
        parentInvocationId: null,
        contextIsolation: {
          contextRootId,
          parentContextId: null,
          inheritsOrchestratorContext: false,
        },
      },
      invocationHistoryCount: Math.max(1, task.directiveRevision || 1),
      turn: {
        state: 'collected',
        turnId,
        round: task.directiveRevision || 1,
        lifecycleState: 'completed',
        startedAt: taskStartInstant,
        completedAt: taskStartInstant,
        durationMs: 0,
      },
      context: {
        state: 'collected',
        contextRootId,
        inheritsOrchestratorContext: false,
        messageCount: (task.input ? 1 : 0) + (task.directive ? 1 : 0),
        charCount: (task.input?.length ?? 0) + (task.directive?.length ?? 0),
        injectedRefs: [
          ...(task.input ? [`task://${task.taskId.value}/input`] : []),
          ...(task.directive ? [`task://${task.taskId.value}/directive@${task.directiveRevision || 1}`] : []),
        ],
        compacted: false,
        omissionReason: null,
      },
      model: {
        state: 'invoked-without-model',
        provider: null,
        requestedModel: null,
        actualModel: null,
        retryCount: 0,
        tokenUsage: { state: 'not-applicable', reason: 'no-model-call' },
      },
      tools:
        traceCalls.length > 0
          ? {
              availableToolsState: 'collected',
              availableTools: Array.from(new Set(traceCalls.map((call) => call.toolName))),
              callsState: 'collected',
              calls: traceCalls,
            }
          : {
              availableToolsState: 'invoked-without-tools',
              availableTools: [],
              callsState: 'invoked-without-tools',
              calls: [],
            },
      error: { state: 'none' },
    };
  }

  // 2. orchestration
  const orchestratorFailed =
    task.error !== undefined
    && (task.error.ownerId === 'humanagent.runtime.implicit-orchestrator'
      || task.error.code.startsWith('orchestrator.')
      || task.error.code.startsWith('orchestration.'));
  const planRevisions = task.planRevisions ?? (task.planRevision ? [task.planRevision] : []);
  const latestPlanRev = planRevisions[planRevisions.length - 1];
  const latestPlanStep = latestPlanRev?.steps[0];
  const orchestrationInvoked =
    orchestratorFailed
    || admission !== undefined
    || task.orchestrated === true
    || planRevisions.length > 0
    || task.state !== 'created';
  if (orchestratorFailed && task.error) {
    const turnId = `turn:orchestration:${task.taskId.value}:e${task.executionEpoch ?? 1}`;
    const contextRootId = `ctx:orchestration:${task.taskId.value}:e${task.executionEpoch ?? 1}`;
    byRole.orchestration = {
      agentRole: 'orchestration',
      invocationStatus: 'failed',
      latestInvocation: {
        invocationId: `inv:orchestration:${turnId}`,
        agentRole: 'orchestration',
        sourceNodeId: 'task.correlate-or-create',
        taskId: task.taskId.value,
        operationId: task.operationId ?? null,
        turnId,
        executionEpoch: task.executionEpoch ?? 1,
        boundPlanRevisionId: latestPlanRev?.planRevisionId ?? null,
        boundPlanStepId: latestPlanStep?.stepId ?? null,
        parentInvocationId: null,
        contextIsolation: {
          contextRootId,
          parentContextId: null,
          inheritsOrchestratorContext: false,
        },
      },
      invocationHistoryCount: Math.max(1, planRevisions.length),
      turn: {
        state: 'collected',
        turnId,
        round: Math.max(1, planRevisions.length),
        lifecycleState: 'failed',
        startedAt: taskStartInstant,
        completedAt: taskEndInstant,
        durationMs: Math.max(0, Date.parse(taskEndInstant) - Date.parse(taskStartInstant)),
      },
      // The planner failed, so its debug context was not recorded. Report
      // data-not-collected even when a prior plan revision exists; a failed
      // planner must not be represented as a collected context.
      context: {
        state: 'data-not-collected',
        contextRootId,
        inheritsOrchestratorContext: false,
        messageCount: null,
        charCount: null,
        injectedRefs: [],
        compacted: null,
        omissionReason: 'not-recorded-by-runtime',
      },
      model: {
        state: 'invoked-without-model',
        provider: null,
        requestedModel: null,
        actualModel: null,
        retryCount: 0,
        tokenUsage: { state: 'not-applicable', reason: 'no-model-call' },
      },
      tools: {
        availableToolsState: 'invoked-without-tools',
        availableTools: [],
        callsState: 'invoked-without-tools',
        calls: [],
      },
      error: {
        state: 'present',
        code: task.error.code,
        message: task.error.message,
        owner: task.error.ownerId,
        retryable: task.error.retryable,
        readonlyNextActionHint: task.error.nextAction || '只读核对 Planner 决策 JSON 结构并在新轮次重新提交',
      },
    };
  } else if (orchestrationInvoked) {
    const orchRunning = task.state === 'running' && task.currentNode === 'orchestration.plan';
    const turnId = `turn:orchestration:${task.taskId.value}:r${planRevisions.length || 1}`;
    const contextRootId =
      latestPlanStep?.contextIsolation.contextRootId
      ?? `ctx:orchestration:${task.taskId.value}:r${planRevisions.length || 1}`;
    byRole.orchestration = {
      agentRole: 'orchestration',
      invocationStatus: orchRunning ? 'active' : 'completed',
      latestInvocation: {
        invocationId: `inv:orchestration:${turnId}`,
        agentRole: 'orchestration',
        sourceNodeId: 'task.correlate-or-create',
        taskId: task.taskId.value,
        operationId: task.operationId ?? null,
        turnId,
        executionEpoch: task.executionEpoch ?? 1,
        boundPlanRevisionId: latestPlanRev?.planRevisionId ?? null,
        boundPlanStepId: latestPlanStep?.stepId ?? null,
        parentInvocationId: null,
        contextIsolation: {
          contextRootId,
          parentContextId: null,
          inheritsOrchestratorContext: false,
        },
      },
      invocationHistoryCount: Math.max(1, planRevisions.length),
      turn: {
        state: 'collected',
        turnId,
        round: Math.max(1, planRevisions.length),
        lifecycleState: orchRunning ? 'running' : 'completed',
        startedAt: taskStartInstant,
        completedAt: orchRunning ? null : taskEndInstant,
        durationMs: orchRunning ? null : Math.max(0, Date.parse(taskEndInstant) - Date.parse(taskStartInstant)),
      },
      context: {
        state: 'collected',
        contextRootId,
        inheritsOrchestratorContext: false,
        messageCount: 1 + planRevisions.length,
        charCount:
          (task.directive?.length ?? 0) +
          planRevisions.reduce((acc, rev) => acc + (rev.steps[0]?.objective.length ?? 0), 0),
        injectedRefs: [
          ...(admission ? [`task://${task.taskId.value}/admission/${admission.queue}`] : []),
          ...planRevisions.map((rev) => `task://${task.taskId.value}/plan/${rev.planRevisionId}`),
          ...(admission === undefined && planRevisions.length === 0 && task.directive
            ? [`task://${task.taskId.value}/directive@${task.directiveRevision || 1}`]
            : []),
        ],
        compacted: false,
        omissionReason: null,
      },
      model: {
        state: 'invoked-without-model',
        provider: null,
        requestedModel: null,
        actualModel: null,
        retryCount: 0,
        tokenUsage: { state: 'not-applicable', reason: 'no-model-call' },
      },
      tools: {
        availableToolsState: 'invoked-without-tools',
        availableTools: [],
        callsState: 'invoked-without-tools',
        calls: [],
      },
      error: { state: 'none' },
    };
  }

  // 3. execution
  const nonOrchEvents = task.events.filter(
    (event) => event.ownerId !== 'humanagent.runtime.implicit-orchestrator',
  );
  const executionInvoked =
    !orchestratorFailed && (task.operationId !== undefined || nonOrchEvents.length > 0);
  if (executionInvoked) {
    const execRunning = task.state === 'running' || task.state === 'settling';
    const execFailed =
      (task.state === 'failed' || task.state === 'blocked')
      && !orchestratorFailed
      && task.error !== undefined;
    const startedAt = nonOrchEvents[0]?.occurredAt ?? taskStartInstant;
    const completedAt = execRunning
      ? null
      : (nonOrchEvents[nonOrchEvents.length - 1]?.occurredAt ?? taskEndInstant);
    const modelEvents = nonOrchEvents.filter(
      (event) => event.kind === 'provider.model' || event.kind === 'provider.output',
    );
    const retryEventsCount = nonOrchEvents.filter((event) => event.kind === 'execution.retry').length;
    const hasModelCall = modelEvents.length > 0 || task.requestIdentity !== undefined;
    const binding = debugContext?.binding;
    const memoryReceipt = debugContext?.memoryContext;
    const hasContextFacts = Boolean(task.directive || task.input || memoryReceipt);
    const rawToolCalls = new Map<string, RuntimeTaskEvent>();
    for (const event of nonOrchEvents.filter((item) => item.kind === 'provider.tool')) {
      const key = event.callId ?? event.eventId;
      if (!rawToolCalls.has(key)) rawToolCalls.set(key, event);
    }
    const rawToolResults = new Map<string, RuntimeTaskEvent>();
    for (const event of nonOrchEvents.filter((item) => item.kind === 'provider.tool-result')) {
      const key = event.callId ?? event.eventId;
      if (!rawToolResults.has(key)) rawToolResults.set(key, event);
    }
    const availableToolNames = Array.from(
      new Set([...(debugContext?.availableToolNames ?? []), ...toolSteps.map((step) => step.name)]),
    );
    const turnId = latestTurnId(task) ?? `turn:execution:${task.operationId ?? task.taskId.value}`;
    const contextRootId =
      latestPlanStep?.contextIsolation.contextRootId
      ?? `ctx:execution:${task.operationId ?? task.taskId.value}:${task.executionEpoch ?? 1}`;
    const boundPlanRevisionId = task.boundPlanRevisionId ?? latestPlanRev?.planRevisionId ?? null;
    const boundPlanStepId = task.boundPlanStepId ?? latestPlanStep?.stepId ?? null;
    byRole.execution = {
      agentRole: 'execution',
      invocationStatus: execRunning ? 'active' : execFailed ? 'failed' : 'completed',
      latestInvocation: {
        invocationId: `inv:execution:${turnId}`,
        agentRole: 'execution',
        sourceNodeId: 'pipeline.execute',
        taskId: task.taskId.value,
        operationId: task.operationId ?? null,
        turnId,
        executionEpoch: task.executionEpoch ?? 1,
        boundPlanRevisionId: boundPlanRevisionId && boundPlanStepId ? boundPlanRevisionId : null,
        boundPlanStepId: boundPlanRevisionId && boundPlanStepId ? boundPlanStepId : null,
        parentInvocationId: null,
        contextIsolation: {
          contextRootId,
          parentContextId: null,
          inheritsOrchestratorContext: false,
        },
      },
      invocationHistoryCount: Math.max(1, retryEventsCount + 1),
      turn: {
        state: 'collected',
        turnId,
        round: Math.max(1, retryEventsCount + 1),
        lifecycleState: execRunning ? 'running' : execFailed ? 'failed' : 'completed',
        startedAt,
        completedAt,
        durationMs: completedAt ? Math.max(0, Date.parse(completedAt) - Date.parse(startedAt)) : null,
      },
      context: hasContextFacts
        ? {
            state: 'collected',
            contextRootId,
            inheritsOrchestratorContext: false,
            messageCount: (task.directive || task.input ? 1 : 0) + (memoryReceipt?.entries.length ?? 0),
            charCount: (task.directive?.length ?? task.input?.length ?? 0),
            injectedRefs: [
              ...(task.directive || task.input
                ? [`operation://${task.operationId ?? task.taskId.value}/input`]
                : []),
              ...(memoryReceipt?.entries ?? []).map((entry) => entry.sourceRef),
            ],
            compacted: (memoryReceipt?.omitted.length ?? 0) > 0,
            omissionReason:
              memoryReceipt && memoryReceipt.omitted.length > 0
                ? memoryReceipt.omitted.map((item) => item.reason).join('; ')
                : null,
          }
        : { state: 'data-not-collected', contextRootId },
      model: hasModelCall
        ? binding
          ? {
              state: 'collected',
              provider: binding.providerId,
              requestedModel: binding.modelRef,
              actualModel: nonOrchEvents.find((ev) => ev.responseModel)?.responseModel ?? binding.modelRef,
              retryCount: retryEventsCount,
              tokenUsage: {
                state: 'data-not-collected',
                reason: 'provider-protocol-omitted',
              },
            }
          : {
              state: 'data-not-collected',
              provider: null,
              requestedModel: null,
              actualModel: null,
              retryCount: retryEventsCount,
              tokenUsage: {
                state: 'data-not-collected',
                reason: 'provider-protocol-omitted',
              },
            }
        : {
            state: 'invoked-without-model',
            provider: null,
            requestedModel: null,
            actualModel: null,
            retryCount: 0,
            tokenUsage: { state: 'not-applicable', reason: 'no-model-call' },
          },
      tools:
        toolSteps.length > 0
          ? {
              availableToolsState: 'collected',
              availableTools: availableToolNames,
              callsState: 'collected',
              calls: toolSteps.map((step) => {
                const rawCall = rawToolCalls.get(step.stepId);
                const rawResult = rawToolResults.get(step.stepId);
                const callStartedAt = rawCall?.occurredAt ?? step.occurredAt ?? startedAt;
                const callEndedAt = rawResult?.occurredAt ?? step.occurredAt;
                const rawArgsText =
                  rawCall?.arguments !== undefined ? JSON.stringify(rawCall.arguments) : step.name;
                return {
                  callId: step.stepId,
                  toolName: step.name,
                  state:
                    step.status === 'failed'
                      ? ('failed' as const)
                      : ('succeeded' as const),
                  durationMs: callEndedAt
                    ? Math.max(0, Date.parse(callEndedAt) - Date.parse(callStartedAt))
                    : null,
                  redactedInputSummary: rawArgsText.slice(0, 256),
                  outputRef: rawResult?.outputRef ?? null,
                  errorMessage: rawResult?.error
                    ? `${rawResult.error.code}: ${rawResult.error.message}`
                    : null,
                };
              }),
            }
          : availableToolNames.length > 0
            ? {
                availableToolsState: 'collected',
                availableTools: availableToolNames,
                callsState: 'invoked-without-tools',
                calls: [],
              }
            : {
                availableToolsState: 'invoked-without-tools',
                availableTools: [],
                callsState: 'invoked-without-tools',
                calls: [],
              },
      error:
        execFailed && task.error
          ? {
              state: 'present',
              code: task.error.code,
              message: task.error.message,
              owner: task.error.ownerId,
              retryable: task.error.retryable,
              readonlyNextActionHint:
                task.error.nextAction || '只读查看 Provider 或工具错误证据后在新操作中重试',
            }
          : { state: 'none' },
    };
  }

  // 4. review
  const reviewStep = planRevisions
    .flatMap((rev) => rev.steps)
    .find((step) => step.targetAgentRole === 'review' && step.state !== 'pending');
  const reviewInvoked =
    task.checkpoint !== undefined
    || (publicOutput?.state === 'committed' && publicOutput.commits.length > 0)
    || reviewStep !== undefined;
  if (reviewInvoked) {
    const reviewFailed = reviewStep?.state === 'failed';
    const turnId = task.checkpoint
      ? `turn:review:${task.checkpoint.checkpointId}`
      : `turn:review:${task.taskId.value}`;
    const contextRootId =
      reviewStep?.contextIsolation.contextRootId ?? `ctx:review:${task.taskId.value}`;
    byRole.review = {
      agentRole: 'review',
      invocationStatus: task.state === 'settling' ? 'active' : reviewFailed ? 'failed' : 'completed',
      latestInvocation: {
        invocationId: `inv:review:${turnId}`,
        agentRole: 'review',
        sourceNodeId: 'settle',
        taskId: task.taskId.value,
        operationId: task.operationId ?? null,
        turnId,
        executionEpoch: task.executionEpoch ?? 1,
        boundPlanRevisionId: null,
        boundPlanStepId: null,
        parentInvocationId: null,
        contextIsolation: {
          contextRootId,
          parentContextId: null,
          inheritsOrchestratorContext: false,
        },
      },
      invocationHistoryCount: 1,
      turn: {
        state: 'collected',
        turnId,
        round: 1,
        lifecycleState: task.state === 'settling' ? 'running' : reviewFailed ? 'failed' : 'completed',
        startedAt: taskEndInstant,
        completedAt: task.state === 'settling' ? null : taskEndInstant,
        durationMs: task.state === 'settling' ? null : 0,
      },
      context: {
        state: 'collected',
        contextRootId,
        inheritsOrchestratorContext: false,
        messageCount: (task.checkpoint ? 1 : 0) + (publicOutput?.commits.length ?? 0),
        charCount: (task.checkpoint?.summary.length ?? 0),
        injectedRefs: [
          ...(task.checkpoint ? [`checkpoint://${task.checkpoint.checkpointId}`] : []),
          ...(publicOutput && publicOutput.commits.length > 0
            ? [`task://${task.taskId.value}/output`]
            : []),
          ...(reviewStep ? [`task://${task.taskId.value}/review/${reviewStep.stepId}`] : []),
        ],
        compacted: false,
        omissionReason: null,
      },
      model: {
        state: 'invoked-without-model',
        provider: null,
        requestedModel: null,
        actualModel: null,
        retryCount: 0,
        tokenUsage: { state: 'not-applicable', reason: 'no-model-call' },
      },
      tools: {
        availableToolsState: 'invoked-without-tools',
        availableTools: [],
        callsState: 'invoked-without-tools',
        calls: [],
      },
      error: reviewFailed
        ? {
            state: 'present',
            code: 'review.step.failed',
            message: reviewStep?.objective || '审核未通过',
            owner: 'humanagent.runtime.review',
            retryable: false,
            readonlyNextActionHint: '只读核对审核结论与 checkpoint 证据，无需在观测面触发重试',
          }
        : { state: 'none' },
    };
  }

  // 5. memory
  const memoryCandidates = (debugContext?.memoryCandidates ?? []).filter(
    (candidate) => candidate.taskId === task.taskId.value,
  );
  const rejectedCandidate = memoryCandidates.find((candidate) => candidate.state === 'rejected');
  const memoryRejected = rejectedCandidate !== undefined;
  const memoryInvoked = memoryRejected || memoryCandidates.length > 0;
  if (memoryRejected && rejectedCandidate) {
    const turnId = `turn:memory:${rejectedCandidate.candidateId}`;
    const contextRootId = `ctx:memory:${task.taskId.value}`;
    byRole.memory = {
      agentRole: 'memory',
      invocationStatus: 'rejected',
      latestInvocation: {
        invocationId: `inv:memory:${turnId}`,
        agentRole: 'memory',
        sourceNodeId: 'memory.agent',
        taskId: task.taskId.value,
        operationId: task.operationId ?? null,
        turnId,
        executionEpoch: task.executionEpoch ?? 1,
        boundPlanRevisionId: null,
        boundPlanStepId: null,
        parentInvocationId: null,
        contextIsolation: {
          contextRootId,
          parentContextId: null,
          inheritsOrchestratorContext: false,
        },
      },
      invocationHistoryCount: memoryCandidates.length,
      turn: {
        state: 'collected',
        turnId,
        round: 1,
        lifecycleState: 'rejected',
        startedAt: taskEndInstant,
        completedAt: taskEndInstant,
        durationMs: 0,
      },
      context: {
        state: 'collected',
        contextRootId,
        inheritsOrchestratorContext: false,
        messageCount: memoryCandidates.length,
        charCount: rejectedCandidate.summary.length,
        injectedRefs: [
          `memory-candidate://${rejectedCandidate.candidateId}`,
          ...rejectedCandidate.sourceRefs,
        ],
        compacted: false,
        omissionReason: 'rejected-by-memory-gate',
      },
      model: {
        state: 'invoked-without-model',
        provider: null,
        requestedModel: null,
        actualModel: null,
        retryCount: 0,
        tokenUsage: { state: 'not-applicable', reason: 'no-model-call' },
      },
      tools: {
        availableToolsState: 'invoked-without-tools',
        availableTools: [],
        callsState: 'invoked-without-tools',
        calls: [],
      },
      error: {
        state: 'present',
        code: 'memory.candidate.rejected',
        message: rejectedCandidate.summary || '经验候选未通过准入或被拒绝',
        owner: 'humanagent.runtime.memory',
        retryable: false,
        readonlyNextActionHint: '只读核对被拒经验候选的证据引用与去重规则，无需在观测面触发写操作',
      },
    };
  } else if (memoryInvoked) {
    const turnId = `turn:memory:${task.taskId.value}`;
    const contextRootId = `ctx:memory:${task.taskId.value}`;
    byRole.memory = {
      agentRole: 'memory',
      invocationStatus: 'completed',
      latestInvocation: {
        invocationId: `inv:memory:${turnId}`,
        agentRole: 'memory',
        sourceNodeId: 'memory.agent',
        taskId: task.taskId.value,
        operationId: task.operationId ?? null,
        turnId,
        executionEpoch: task.executionEpoch ?? 1,
        boundPlanRevisionId: null,
        boundPlanStepId: null,
        parentInvocationId: null,
        contextIsolation: {
          contextRootId,
          parentContextId: null,
          inheritsOrchestratorContext: false,
        },
      },
      invocationHistoryCount: memoryCandidates.length,
      turn: {
        state: 'collected',
        turnId,
        round: 1,
        lifecycleState: 'completed',
        startedAt: taskEndInstant,
        completedAt: taskEndInstant,
        durationMs: 0,
      },
      context: {
        state: 'collected',
        contextRootId,
        inheritsOrchestratorContext: false,
        messageCount: memoryCandidates.length,
        charCount: memoryCandidates.reduce((acc, candidate) => acc + candidate.summary.length, 0),
        injectedRefs: memoryCandidates.flatMap((candidate) => [
          `memory-candidate://${candidate.candidateId}`,
          ...candidate.sourceRefs,
        ]),
        compacted: false,
        omissionReason: null,
      },
      model: {
        state: 'invoked-without-model',
        provider: null,
        requestedModel: null,
        actualModel: null,
        retryCount: 0,
        tokenUsage: { state: 'not-applicable', reason: 'no-model-call' },
      },
      tools: {
        availableToolsState: 'invoked-without-tools',
        availableTools: [],
        callsState: 'invoked-without-tools',
        calls: [],
      },
      error: { state: 'none' },
    };
  }

  if (debugContext?.roleOverrides) {
    for (const [role, override] of Object.entries(debugContext.roleOverrides) as [
      AgentRoleId,
      ObservationAgentDebugRoleInput | undefined,
    ][]) {
      if (override) {
        byRole[role] = override;
      }
    }
  }

  return {
    byRole,
  };
}

function observationProjection(
  task: RuntimeTaskSnapshot,
  selectedNodeId?: string,
  scopeRef?: string,
  admission?: RequirementAdmissionObservation,
  publicOutput?: PublicOutputPublicationProjection,
  debugContext?: ObservationAgentDebugRuntimeContext,
): PipelineObservationProjection {
  const rootScopeRef = `task://${task.taskId.value}/observation`;
  const providerScopeRef = `${rootScopeRef}/pipeline.execute`;
  if (scopeRef !== undefined && scopeRef !== rootScopeRef && scopeRef !== providerScopeRef) {
    throw new UiRuntimeApiError(
      'observation.scope.not-found',
      APP_OWNER,
      `unknown observation scope: ${scopeRef}`,
      'select an existing observation scope',
      404,
    );
  }
  const inProviderScope = scopeRef === providerScopeRef;
  const toolSteps = observationToolSteps(task);
  const registry = nodeRegistry();
  const projectedNodeIds = new Set<string>();
  const nodes: ObservationNodeSource[] = registry.map((definition) => {
    const facts = observationNodeFacts(definition, task, toolSteps, admission, publicOutput);
    if (facts.projected) projectedNodeIds.add(definition.nodeId);
    return definition.nodeId === 'pipeline.execute'
      ? { ...facts.node, childScopeRef: providerScopeRef }
      : facts.node;
  });
  const providerNodes: ObservationNodeSource[] = task.events.map((event) => ({
    nodeId: `event-${event.seq}`,
    title: `${event.kind} #${event.seq}`,
    kind: event.kind,
    state: observationNodeState(event.state),
    owner: agentIdForRole('execution'),
    ownerAgentRole: 'execution',
    summary: event.summary,
    inputRefs: [],
    outputRefs: event.kind === 'provider.output' ? event.evidenceRefs.map((ref) => ref.locator) : [],
    evidenceRefs: event.evidenceRefs,
    updatedAt: event.occurredAt,
    ...(event.turnId === undefined ? {} : { turnId: event.turnId }),
  }));
  const scopes: Record<string, ObservationScopeSource> = {
    [rootScopeRef]: {
      scopeRef: rootScopeRef,
      title: '任务处理流水',
      summary: '十三个流水线节点的只读记录；无运行时事实的节点保持未投影。',
      purpose: 'pipeline-registry',
      projectionSeq: String(task.events.length),
      currentNodeId: currentNodeOfPipeline(task),
      agents: agentFrames(registry.map((definition) => definition.ownerRole), task.executionEpoch ?? 1),
      handoffs: observationHandoffs(nodes, projectedNodeIds),
      nodes,
    },
    [providerScopeRef]: {
      scopeRef: providerScopeRef,
      title: '流水线执行事件',
      summary: 'Provider 执行期间的规范化事件，不包含原始 transport frame。',
      purpose: 'execution-events',
      projectionSeq: String(task.events.length),
      agents: agentFrames(['execution'], task.executionEpoch ?? 1),
      nodes: providerNodes,
    },
  };
  const agentDebug = buildObservationAgentDebugInput(
    task,
    toolSteps,
    admission,
    publicOutput,
    debugContext,
  );
  return projectPipelineObservation({
    source: {
      state: task.state === 'failed' || task.state === 'blocked'
        ? 'error'
        : task.state === 'running' || task.state === 'settling'
          ? 'running'
          : task.state === 'stale'
            ? 'stale'
            : task.state === 'waiting'
              ? 'waiting'
              : 'ready',
      label: runtimeTaskStateLabel(task.state),
      detail: task.nextStep,
      updatedAt: task.updatedAt,
    },
    scopes,
    scopeStack: inProviderScope ? [rootScopeRef, providerScopeRef] : [rootScopeRef],
    selectedNodeId,
    taskId: task.taskId.value,
    agentDebug,
  });
}

function projectObservationBoundary(
  task: RuntimeTaskSnapshot,
  selectedNodeId?: string,
  scopeRef?: string,
  admission?: RequirementAdmissionObservation,
  publicOutput?: PublicOutputPublicationProjection,
  debugContext?: ObservationAgentDebugRuntimeContext,
): PipelineObservationProjection {
  try {
    return observationProjection(task, selectedNodeId, scopeRef, admission, publicOutput, debugContext);
  } catch (error) {
    if (error instanceof UiProjectionError) {
      const unknownScope = error.message.startsWith('unknown observation scope');
      throw new UiRuntimeApiError(
        unknownScope ? 'observation.scope.not-found' : 'observation.node.not-found',
        APP_OWNER,
        error.message,
        unknownScope ? 'select an existing observation scope' : 'select an existing observation node',
        404,
      );
    }
    throw error;
  }
}

/**
 * Build the liveness facts from real runtime signals only.
 *
 * The newest real activity instant is the latest of
 *   - the request identity the provider binding itself reported for this task,
 *     and
 *   - the newest runtime event's own occurrence time.
 * `record.updatedAt` is deliberately not a source: the UI-driven paths also
 * write it, so it would let a browser refresh reset a real silence measurement.
 *
 * `active` comes from the lifecycle state, not from any internal running flag.
 * A task whose lifecycle still says `running` is exactly the stalled case this
 * projection must surface.
 */
function runtimeLivenessInput(
  task: RuntimeTaskSnapshot,
  observedAt: string,
): RuntimeLivenessInput {
  const requestIdentityAt = task.requestIdentity?.occurredAt;
  const newestEvent = task.events.length === 0 ? undefined : task.events[task.events.length - 1];
  let lastActivityAt = requestIdentityAt;
  let lastActivitySource = requestIdentityAt === undefined ? undefined : 'provider.request-identity';
  // The runtime's own record of the newest event wins a tie, because that is the
  // instant the runtime observed the activity it recorded.
  if (newestEvent !== undefined && (lastActivityAt === undefined || Date.parse(newestEvent.occurredAt) >= Date.parse(lastActivityAt))) {
    lastActivityAt = newestEvent.occurredAt;
    lastActivitySource = `runtime.event.${newestEvent.kind}`;
  }
  return {
    active: task.state === 'running' || task.state === 'settling',
    ...(lastActivityAt === undefined ? {} : { lastActivityAt, lastActivitySource }),
    silenceBudgetMs: DEFAULT_AGENT_IO_POLICY.maxSilentDurationMs,
    observedAt,
  };
}

/**
 * The runtime snapshot carries the contracts publication; the UI projection
 * consumes the flattened shape. This is the single boundary converting between
 * them, so no raw runtime type leaks into the projection.
 */
function toPublicOutputProjection(
  publication: PublicOutputPublication | undefined,
): PublicOutputPublicationProjection | undefined {
  if (publication === undefined) return undefined;
  return {
    state: publication.state,
    commits: publication.commits.map((commit) => ({
      commitId: commit.ref.commitId,
      journalSeq: commit.ref.journalSeq,
      recordDigest: commit.ref.recordDigest,
      text: commit.text,
    })),
    ...(publication.publicCommitWatermark === undefined ? {} : { publicCommitWatermark: publication.publicCommitWatermark }),
  };
}

/**
 * The runtime snapshot carries the contracts publication; the UI projection
 * consumes the flattened shape. This is the single boundary that converts
 * between them so no raw runtime type leaks into the projection.
 */
function toRuntimeTaskSnapshotInput(task: RuntimeTaskSnapshot): RuntimeTaskSnapshotInput {
  const projected = { ...task, publicOutput: toPublicOutputProjection(task.publicOutput) };
  const recovery = task.checkpoint?.recoveryFact;
  const waitingForProvider = task.state === 'blocked'
    && recovery?.recoveryOutcome === 'recovery-hold-effect-unknown'
    && recovery.providerSettleReceipt.state === 'unknown'
    && !recovery.toolEffects.some((effect) =>
      effect.effectPolicy === 'mutating' && effect.state === 'dispatched-effect-unknown');
  if (!waitingForProvider) return projected;
  const nextStep = '点击“恢复继续”接续上次进度；如仍无法继续，请先点“停止任务”。';
  return {
    ...projected,
    currentState: '上次回复被中断，等待继续',
    nextStep,
    error: {
      code: 'cold-execution.provider-settlement-unverified',
      ownerId: 'humanagent.runtime.cold-execution',
      message: '上一轮等待模型回复时被中断（已完成的操作均已保留）。点击“恢复继续”可尝试从断点接续；若无法恢复，可先点“停止任务”。',
      retryable: false,
      nextAction: nextStep,
    },
  };
}

type ParentExecutionFact = Pick<RuntimeTaskSnapshotInput,
  'state' | 'currentState' | 'nextStep' | 'updatedAt' | 'output' | 'allowedActions'
  | 'checkpoint' | 'error' | 'operationId' | 'executionEpoch'
> & {
  readonly publicOutput?: {
    readonly state: string;
    readonly commits: readonly unknown[];
  };
};

function hasOwnExecutionOrFailure(
  source: Pick<RuntimeTaskSnapshotInput, 'state' | 'operationId' | 'executionEpoch' | 'error'>,
): boolean {
  return source.error !== undefined
    || source.operationId !== undefined
    || source.executionEpoch !== undefined
    || (source.state !== 'created' && source.state !== 'admitted' && source.state !== 'waiting');
}

function isActiveExecutionState(state: LifecycleState): boolean {
  return state === 'running' || state === 'settling';
}

function currentChildExecution<T extends Pick<RuntimeTaskSnapshotInput, 'taskId' | 'state' | 'updatedAt'>>(
  children: readonly T[],
): T | undefined {
  let current: T | undefined;
  for (const child of children) {
    if (
      current === undefined
      || (isActiveExecutionState(child.state) && !isActiveExecutionState(current.state))
      || (
        isActiveExecutionState(child.state) === isActiveExecutionState(current.state)
        && child.updatedAt >= current.updatedAt
      )
    ) {
      current = child;
    }
  }
  return current;
}

function parentExecutionNextStep(child: ParentExecutionFact): string {
  if (child.state !== 'succeeded') return child.nextStep;
  return child.publicOutput?.state === 'committed' && child.publicOutput.commits.length > 0
    ? '查看已提交结果'
    : '查看任务详情';
}

function parentExecutionCorePatch(child: ParentExecutionFact): Pick<ParentExecutionFact,
  'state' | 'currentState' | 'nextStep' | 'updatedAt' | 'output' | 'allowedActions'
  | 'checkpoint' | 'error' | 'operationId' | 'executionEpoch'
> {
  return {
    state: child.state,
    currentState: child.currentState,
    nextStep: parentExecutionNextStep(child),
    updatedAt: child.updatedAt,
    output: child.output,
    allowedActions: child.state === 'succeeded' ? [] : child.allowedActions,
    checkpoint: child.checkpoint,
    error: child.error,
    operationId: child.operationId,
    executionEpoch: child.executionEpoch,
  };
}

function parentExecutionPatch(
  child: RuntimeTaskSnapshotInput,
): Pick<RuntimeTaskSnapshotInput,
  'state' | 'currentState' | 'nextStep' | 'updatedAt' | 'output' | 'publicOutput'
  | 'allowedActions' | 'checkpoint' | 'error' | 'operationId' | 'executionEpoch'
> {
  return {
    ...parentExecutionCorePatch(child),
    publicOutput: child.publicOutput,
  };
}

function projectParentExecutions(
  snapshots: readonly RuntimeTaskSnapshotInput[],
): readonly RuntimeTaskSnapshotInput[] {
  const byId = new Map(snapshots.map((snapshot) => [snapshot.taskId.value, snapshot]));
  const childrenByParent = new Map<string, RuntimeTaskSnapshotInput[]>();
  for (const snapshot of snapshots) {
    const parentTaskId = snapshot.executionLineage?.parentTaskId;
    if (parentTaskId === undefined) continue;
    const parent = byId.get(parentTaskId.value);
    if (parent === undefined || parent.executionLineage !== undefined || hasOwnExecutionOrFailure(parent)) {
      continue;
    }
    const children = childrenByParent.get(parentTaskId.value) ?? [];
    children.push(snapshot);
    childrenByParent.set(parentTaskId.value, children);
  }
  return snapshots.map((snapshot) => {
    const children = childrenByParent.get(snapshot.taskId.value);
    if (children === undefined) return snapshot;
    const child = currentChildExecution(children);
    return child === undefined ? snapshot : { ...snapshot, ...parentExecutionPatch(child) };
  });
}

function projectParentRuntimeSnapshot(
  parent: RuntimeTaskSnapshot,
  child: RuntimeTaskSnapshot,
): RuntimeTaskSnapshot {
  if (hasOwnExecutionOrFailure(parent)) return parent;
  const { checkpoint: _projectedCheckpoint, ...executionPatch } = parentExecutionCorePatch(child);
  return {
    ...parent,
    ...executionPatch,
    checkpoint: child.checkpoint,
    publicOutput: child.publicOutput,
    currentNode: child.currentNode,
    recentEvents: child.recentEvents,
    events: child.events,
  };
}

function executionLineageByChildId(
  snapshots: readonly RuntimeTaskSnapshotInput[],
  identities: ReadonlyMap<string, TaskIdentityRecord>,
  subscriptions: readonly SubscriptionSnapshot[],
): Map<string, NonNullable<RuntimeTaskSnapshotInput['executionLineage']>> {
  const childIds = new Set(subscriptions.flatMap((plan) => plan.claims.map((claim) => claim.taskId.value)));
  const parents = new Map<string, RuntimeTaskSnapshotInput[]>();
  for (const snapshot of snapshots) {
    const requirementId = identities.get(snapshot.taskId.value)?.source.requirementId;
    if (requirementId === undefined || childIds.has(snapshot.taskId.value)) continue;
    const matches = parents.get(requirementId) ?? [];
    matches.push(snapshot);
    parents.set(requirementId, matches);
  }
  const lineage = new Map<string, NonNullable<RuntimeTaskSnapshotInput['executionLineage']>>();
  for (const plan of subscriptions) {
    const matches = parents.get(plan.subscription.goalId);
    if (matches?.length !== 1) continue;
    for (const claim of plan.claims) {
      lineage.set(claim.taskId.value, {
        parentTaskId: matches[0]!.taskId,
        subscriptionId: plan.subscription.subscriptionId,
        occurrenceId: claim.occurrenceId,
      });
    }
  }
  return lineage;
}

/**
 * The current operation/epoch binding for a task, or `undefined` when the task
 * has no active operation. `harnessTurnId` stays absent because this legacy
 * execution slice never claims a Harness turn.
 */
/**
 * The coordinator ABI owner lands `readonly cycleId?: string` on the runtime
 * snapshot. This reader dereferences it through the structural extension so
 * the app tree stays buildable before that runtime ABI composes.
 */
type RuntimeTaskSnapshotWithCycle = RuntimeTaskSnapshot & { readonly cycleId?: string };

function publicOutputBindingFor(task: RuntimeTaskSnapshotWithCycle, organId: OrganId): PublicOutputBinding | undefined {
  if (task.operationId === undefined || task.cycleId === undefined || task.executionEpoch === undefined) {
    return undefined;
  }
  return {
    scope: {
      organId,
      taskId: task.taskId,
      cycleId: id('cycle', task.cycleId),
      operationId: id('operation', task.operationId),
    },
    executionEpoch: task.executionEpoch,
  };
}

function runtimeTaskDashboard(
  task: RuntimeTaskSnapshot,
  mode: 'fake' | 'rcc',
  liveness?: RuntimeLivenessInput,
  authoritativePublication?: PublicOutputPublicationProjection,
): RuntimeTaskDashboardView {
  // Public result availability is derived from committed publication only; the
  // internal execution output is not publication evidence.
  const projected = projectRuntimeTaskDashboard({
    ...toRuntimeTaskSnapshotInput(task),
    ...(authoritativePublication === undefined ? {} : { publicOutput: authoritativePublication }),
    ...(liveness === undefined ? {} : { liveness }),
  }, mode);
  const history = task.events;
  const omitted = Math.max(0, history.length - task.recentEvents.length);
  const stateLabel = projected.stateLabel;
  const hasCheckpoint = task.checkpoint !== undefined;
  const resultAvailable = projected.publicOutput !== undefined && projected.publicOutput.commits.length > 0;
  const requestedStopWithoutReceipt = (task.state === 'stopped' || task.state === 'cancelled') && !hasCheckpoint;
  return {
    ...projected,
    orchestrated: task.orchestrated,
    ...(task.planRevision === undefined ? {} : { planRevision: task.planRevision }),
    ...(task.planRevisions === undefined ? {} : { planRevisions: task.planRevisions }),
    history: {
      events: history.slice(),
      hasMore: omitted > 0,
      total: history.length,
      omitted,
      gap: omitted > 0,
    },
    statusSections: {
      business: resultAvailable
        ? `${stateLabel} · 结果可用`
        : requestedStopWithoutReceipt
          ? '停止 / 取消请求已受理 · 尚未收拢'
        : task.state === 'succeeded'
          ? '已完成 · 结果不可用'
          : hasCheckpoint
            ? `${stateLabel} · checkpoint 已提交`
            : stateLabel,
      waiting: projectRuntimeTaskWaitingStatus(projected),
      connection: '由浏览器 SSE 连接状态呈现',
    },
  };
}

function resultStatus(event: RuntimeTaskEvent): ObservationNodeToolStepSource['status'] {
  if (event.status === 'succeeded' || event.status === 'failed' || event.status === 'blocked' || event.status === 'cancelled') return event.status;
  if (event.error) return 'failed';
  if (event.kind === 'provider.tool-result') return 'succeeded';
  return 'unknown';
}

type DraftFieldValues = {
  readonly goal: string;
  readonly scope: string;
  readonly constraints: readonly string[];
  readonly deliverables: readonly string[];
};

type DraftFieldOverrides = {
  readonly goal?: unknown;
  readonly scope?: unknown;
  readonly constraints?: unknown;
  readonly deliverables?: unknown;
};

function draftFieldValues(current: DraftFieldValues, fields: DraftFieldOverrides): DraftFieldValues {
  return {
    goal: typeof fields.goal === 'string' ? fields.goal : current.goal,
    scope: typeof fields.scope === 'string' ? fields.scope : current.scope,
    constraints: Array.isArray(fields.constraints)
      ? fields.constraints.filter((entry): entry is string => typeof entry === 'string')
      : current.constraints,
    deliverables: Array.isArray(fields.deliverables)
      ? fields.deliverables.filter((entry): entry is string => typeof entry === 'string')
      : current.deliverables,
  };
}

function hasExplicitDraftFields(fields: DraftFieldOverrides): boolean {
  return fields.goal !== undefined
    || fields.scope !== undefined
    || fields.constraints !== undefined
    || fields.deliverables !== undefined;
}

/**
 * Build the execution input for a revision edit from the user-facing fields.
 * Callers that submit structured text fields (goal/scope/constraints/
 * deliverables) do not repeat the same content in a technical field. Policy
 * binding uses the core's policy-only refinement path instead.
 */
function normalizedInputForDraftFields(
  current: DraftFieldValues,
  fields: Readonly<Record<string, unknown>>,
): string {
  if (typeof fields.normalizedInput === 'string') return fields.normalizedInput;
  return canonicalJsonStringify(draftFieldValues(current, fields));
}

/**
 * The task title is a human-readable projection of the exact execution input.
 * Only the four-field template generated above has a separate readable goal;
 * legacy plain text remains the title without truncation or summarization.
 */
function taskTitleForNormalizedInput(normalizedInput: string): string {
  try {
    const parsed: unknown = JSON.parse(normalizedInput);
    if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) return normalizedInput;
    const record = parsed as Record<string, unknown>;
    const keys = Object.keys(record).sort();
    if (keys.length !== 4
      || keys[0] !== 'constraints'
      || keys[1] !== 'deliverables'
      || keys[2] !== 'goal'
      || keys[3] !== 'scope'
      || typeof record.goal !== 'string'
      || typeof record.scope !== 'string'
      || !Array.isArray(record.constraints)
      || !record.constraints.every((entry) => typeof entry === 'string')
      || !Array.isArray(record.deliverables)
      || !record.deliverables.every((entry) => typeof entry === 'string')) {
      return normalizedInput;
    }
    return record.goal;
  } catch {
    return normalizedInput;
  }
}

function apiError(error: unknown): UiRuntimeApiError {
  if (error instanceof UiRuntimeApiError) return error;
  if (error instanceof IntakeError) {
    return new UiRuntimeApiError(error.name, error.owner, error.message, error.nextAction, 409);
  }
  if (error instanceof DraftRevisionError) {
    // The draft-revision owner keeps the original failure code and message so a
    // stale revision is rejected with a readable, structured error instead of a
    // generic 500.
    return new UiRuntimeApiError(
      `explicit-draft.${error.code}`,
      'humanagent.core.draft-revision',
      error.message,
      error.code === 'stale-revision' || error.code === 'confirmation-stale' || error.code === 'revision-hash-mismatch'
        ? 'reload the current draft revision and confirm the exact version'
        : 'inspect the draft revision before retrying',
      409,
    );
  }
  if (error instanceof SubscriptionControlError) {
    return new UiRuntimeApiError(
      `execution-plan.${error.code}`,
      RUNTIME_OWNER,
      error.message,
      'inspect the persisted execution plan before resubmitting',
      error.code === 'not-found' ? 404 : 409,
    );
  }
  if (error instanceof RequirementAdmissionError) {
    const { decision } = error;
    return new UiRuntimeApiError(
      `implicit-admission.${decision.status}`,
      decision.ownerId,
      decision.reason,
      `${decision.nextAction.kind}${decision.nextAction.ref ? `:${decision.nextAction.ref}` : ''}`,
      409,
    );
  }
  if (error instanceof ExplicitBrainRouterError) {
    return new UiRuntimeApiError(
      error.code,
      'explicit-brain-router',
      error.message,
      error.code === 'confirmation-required' || error.code === 'confirmation-stale'
        ? 'confirm the current requirement draft'
        : 'inspect the explicit brain route or submission',
      409,
    );
  }
  if (error instanceof ExplicitBrainDecisionError) {
    return new UiRuntimeApiError(
      'explicit-brain.decision-rejected',
      'humanagent.runtime.explicit-brain',
      error.message,
      'inspect the explicit brain tool admission and scoped runtime owner',
      409,
    );
  }
  if (error instanceof ExplicitBrainTerminalOutputError && error.closed) {
    return new UiRuntimeApiError(
      'explicit-brain.invalid-terminal-output',
      'humanagent.runtime.explicit-brain',
      `${error.message} (interaction ${error.interactionId})`,
      `inspect the preserved raw Provider output for interaction ${error.interactionId}, then resubmit the explicit input`,
      409,
      error.evidenceRefs,
      error,
    );
  }
  if (error instanceof ExplicitBrainTerminalOutputError) {
    return new UiRuntimeApiError(
      'explicit-brain.terminal-output-recovery-pending',
      'humanagent.runtime.explicit-brain',
      `${error.message} (interaction ${error.interactionId})`,
      `inspect the interaction state for interaction ${error.interactionId} and recover the failed terminal output before resubmitting`,
      409,
      error.evidenceRefs,
      error,
    );
  }
  if (error instanceof RuntimeTaskControlError) {
    const status = error.code.endsWith('.not.found') || error.code === 'task-input-request.not-found'
      ? 404
      : error.code === 'execution.input.required' ? 400 : 409;
    return new UiRuntimeApiError(error.code, error.ownerId, error.message, error.nextAction, status);
  }
  if (error instanceof AppLifecycleError) {
    // App lifecycle refusals (for example a missing cold-execution source) are
    // typed conflicts: the durable recovery responsibility is retained and the
    // original cause is preserved so the caller can inspect the exact truth.
    return new UiRuntimeApiError(
      error.code,
      error.ownerId,
      error.message,
      error.nextAction,
      409,
      undefined,
      error.cause,
    );
  }
  if (error instanceof ConfigurationError) {
    // A rejected workspace input is a client error, not a runtime fault: keep
    // the config owner's code and recovery instruction instead of collapsing
    // them into a generic 500.
    return new UiRuntimeApiError(error.code, error.ownerId, error.message, error.nextAction, 400);
  }
  if (error instanceof MemoryCoordinatorError) {
    const bindingMissing = error.message.startsWith('memory-binding-missing')
      || error.message.startsWith('memory interaction binding is not registered');
    const sourceMissing = error.message.startsWith('memory source is unavailable')
      || error.message.includes('memory source is not visible in the bound scope');
    const code = bindingMissing
      ? 'memory-binding-missing'
      : sourceMissing
        ? 'memory-source-not-found'
        : /^memory-[a-z-]+/u.exec(error.message)?.[0] ?? 'memory-interaction.invalid';
    return new UiRuntimeApiError(
      code,
      'memory-coordinator',
      error.message,
      code === 'memory-binding-missing'
        ? 'refresh the memory binding'
        : code === 'memory-source-not-found'
          ? 'select an existing memory detail'
        : 'inspect the memory interaction request and retry',
      bindingMissing || sourceMissing ? 404 : 409,
    );
  }
  if (error instanceof OrganHealthError) {
    return new UiRuntimeApiError(
      error.code,
      error.ownerId,
      error.message,
      error.nextAction,
      409,
    );
  }
  if (error instanceof ProviderAdapterError) {
    const providerError = error.providerError;
    return new UiRuntimeApiError(
      providerError.code,
      providerError.ownerId,
      providerError.message,
      providerError.nextAction ? `${providerError.nextAction.kind}${providerError.nextAction.ref ? `:${providerError.nextAction.ref}` : ''}` : 'inspect provider evidence',
      409,
      providerError.evidenceRefs,
      // The adapter's own message states the phase that failed; the failure it
      // wrapped is the original error the human needs. It is passed through
      // unchanged and stays absent when the adapter reported no original error.
      error.cause,
    );
  }
  return new UiRuntimeApiError(
    'ui-runtime.unexpected',
    APP_OWNER,
    error instanceof Error ? error.message : String(error),
    'inspect the runtime error and retry from a new operation',
    500,
    undefined,
    error instanceof Error ? error.cause : undefined,
  );
}

function interactionClosurePersistenceError(error: unknown): UiRuntimeApiError {
  return new UiRuntimeApiError(
    'interaction-closure.persistence-failed',
    'humanagent.runtime.explicit-intake',
    `rejected interaction was not durably projected: ${error instanceof Error ? error.message : String(error)}`,
    'confirm the runtime journal is writable, then retry the rejection',
    503,
  );
}

/**
 * The single owner of the confirmed-execution-plan subscription id convention.
 * `persistAuthorizedExecutionPlan` mints the id and the scheduled occurrence
 * dispatch resolves the requirement back from it.
 */
function subscriptionIdForRequirement(requirementId: string): string {
  return `subscription:${requirementId}`;
}

/**
 * Owner evidence for one task's committed identity and execution-lineage
 * facts. The locators name the committed control Journal records, not the
 * live task list. The relation projection accepts these exact refs only when
 * the fact itself is present; absence of a fact never becomes an edge.
 */
function relationEvidenceForTask(organId: OrganId, snapshot: RuntimeTaskSnapshotInput): readonly EvidenceRef[] {
  const scope: ScopeRef = { organId, taskId: snapshot.taskId };
  const identity = snapshot.identitySource;
  const lineage = snapshot.executionLineage;
  const evidence: EvidenceRef[] = [];
  if (identity !== undefined) {
    evidence.push({
      evidenceId: id('evidence', `identity-${snapshot.taskId.value}`),
      kind: 'operation',
      source: 'humanagent.app.task-identity',
      locator: `journal://task-control/${snapshot.taskId.value}/identity/${identity.confirmationRef}`,
      scope,
    });
  }
  if (lineage !== undefined) {
    evidence.push({
      evidenceId: id('evidence', `lineage-${snapshot.taskId.value}`),
      kind: 'operation',
      source: 'humanagent.runtime.subscriptions',
      locator: `journal://subscriptions/${lineage.subscriptionId}/occurrences/${lineage.occurrenceId}`,
      scope,
    });
  }
  return evidence;
}

/**
 * Read-only display projection of one persisted execution plan.
 *
 * `state` is the durable `SubscriptionState` verbatim: the projection never
 * invents a second vocabulary, so a terminal plan keeps its real cause.
 *
 * `canPause`/`canResume`/`canCancelFuture` restate the guards the control owner
 * enforces in `decideSubscriptionControl`: pause requires `active`, resume
 * requires `suspended`, and cancel-future is refused only when the plan is
 * already `cancelled`. They are advisory display facts; the port re-checks them
 * inside its own transaction, so a stale client action still gets the durable
 * typed rejection and this projection never becomes a control truth.
 *
 * `nextDueAt` is the next committed policy slot after the durable
 * `currentOccurrenceOrdinal`, named by the same slot owner `dueTimes`/`schedule`
 * use. It is omitted when the committed schedule has no further slot.
 */
function projectExecutionPlan(snapshot: SubscriptionSnapshot): RuntimeTaskPlanProjection {
  const subscription = snapshot.subscription;
  const next = nextPolicySlotAfter(snapshot.policy, subscription.currentOccurrenceOrdinal);
  return {
    subscriptionId: subscription.subscriptionId,
    state: subscription.state,
    executionMode: snapshot.policy.executionMode,
    ...(next === undefined ? {} : { nextDueAt: next.dueAt }),
    canPause: subscription.state === 'active',
    canResume: subscription.state === 'suspended',
    canCancelFuture: subscription.state !== 'cancelled',
  };
}

function bindingFromOccurrenceClaim(claim: OccurrenceClaimRecord): OccurrenceTaskBinding {
  return {
    occurrenceId: claim.occurrenceId,
    subscriptionId: claim.subscriptionId,
    scheduleRevision: claim.scheduleRevision,
    occurrenceOrdinal: claim.occurrenceOrdinal,
    taskId: claim.taskId,
    operationId: claim.operationId,
    executionEpoch: claim.executionEpoch,
    inputArtifactDigest: claim.inputArtifactDigest,
  };
}

/**
 * Upper bound on how long the scheduled-occurrence dispatch waits for the real
 * execution terminal. A provider that never terminates must not pin the patrol
 * forever; the wait fails explicitly and the occurrence stays claimed with its
 * durable recovery responsibility instead of being reported as settled.
 */
const SCHEDULED_OCCURRENCE_TERMINAL_TIMEOUT_MS = 30 * 60_000;

export interface TaskContextHistoryQuery {
  readonly projectKey: string;
  readonly mode: RuntimeMode;
  readonly limit: number;
  readonly cursor?: string;
  readonly agentRuntimeId?: string;
  readonly contextViewRef?: string;
}

export interface TaskCheckpointHistoryQuery {
  readonly projectKey: string;
  readonly mode: RuntimeMode;
  readonly limit: number;
  readonly cursor?: string;
  readonly viewed?: CheckpointHistoryReadInput['viewed'];
  readonly directiveRevision?: number;
  readonly executionEpoch?: number;
  readonly cycleId?: CycleId;
  readonly occurrenceRef?: string;
}

/**
 * Exact checkpoint and asset role a body read addresses. The caller never
 * supplies a descriptor, locator, digest or scope; those come from the
 * canonical committed checkpoint.
 */
export interface TaskCheckpointAssetBodyQuery {
  readonly projectKey: TaskCheckpointHistoryQuery['projectKey'];
  readonly mode: TaskCheckpointHistoryQuery['mode'];
  readonly viewed: RuntimeCheckpointAssetTarget;
  readonly selector: RuntimeCheckpointAssetSelector;
}

/** Read-only I2 history queries. Scope is the exact task; there is no write path. */
export interface I2HistoryScopeInput {
  readonly projectKey?: string;
  readonly mode?: RuntimeMode;
}

export interface I2HistoryListQuery extends I2HistoryScopeInput {
  readonly limit: number;
  readonly cursor?: string;
}

export interface I2HistoryViewedQuery extends I2HistoryListQuery {
  readonly viewed?: string;
}

export interface I2HistoryReviewQuery extends I2HistoryListQuery {
  readonly cycleId?: string;
  readonly milestoneId?: string;
}

interface ResolvedTaskHistoryJournals {
  readonly source: ConfiguredProjectReadSource;
  readonly organId: OrganId;
  readonly files: readonly string[];
}

function unknownProjectFailure(projectKey: string): RuntimeReadFailure {
  return {
    code: 'project.unknown',
    ownerId: APP_OWNER,
    message: `no configured project: ${projectKey}`,
    nextAction: 'list configured projects and retry with a declared projectKey',
  };
}

function unknownTaskFailure(taskId: TaskId, projectKey: string, mode: RuntimeMode): RuntimeReadFailure {
  return {
    code: 'task.not-found',
    ownerId: APP_OWNER,
    message: `no durable task ${taskId.value} in ${projectKey}/${mode}`,
    nextAction: 'select an existing task scope',
  };
}

/**
 * Reasoning plan history answers only for a task whose committed typed identity
 * names its Organ in the source/mode's canonical control Journal. When no
 * identity is committed the caller sees this typed failure; it never receives
 * an empty history, the latest publication, or the scheduling plan.
 */
function taskIdentityAuthorityFailure(
  taskId: TaskId,
  projectKey: string,
  mode: RuntimeMode,
  conflict: boolean,
): RuntimeReadFailure {
  return conflict
    ? {
      code: 'task-plan-history.identity-conflict',
      ownerId: TASK_PLAN_HISTORY_OWNER,
      message: `task ${taskId.value} in ${projectKey}/${mode} has conflicting committed Task identity Organ authority`,
      nextAction: 'resolve the conflicting Task identity records before reading plan history for this scope',
    }
    : {
      code: 'task-plan-history.scope-unavailable',
      ownerId: TASK_PLAN_HISTORY_OWNER,
      message: `task ${taskId.value} in ${projectKey}/${mode} has no committed Task identity scope in its canonical Journal`,
      nextAction: 'establish the Task identity before reading reasoning plan history for this scope',
    };
}

function taskPlanHistoryReadFailure(taskId: TaskId, message: string): RuntimeReadFailure {
  return {
    code: 'task-plan-history.read-failed',
    ownerId: TASK_PLAN_HISTORY_OWNER,
    message,
    nextAction: 'restore the canonical task control Journal read for this task scope',
  };
}

function readFailureFromError(error: unknown): RuntimeReadFailure {
  if (error instanceof UiRuntimeApiError) {
    return { code: error.code, ownerId: error.ownerId, message: error.message, nextAction: error.nextAction };
  }
  if (error instanceof RuntimeTaskControlError) {
    return { code: error.code, ownerId: error.ownerId, message: error.message, nextAction: error.nextAction };
  }
  if (error instanceof AppLifecycleError) {
    return { code: error.code, ownerId: error.ownerId, message: error.message, nextAction: error.nextAction };
  }
  return {
    code: 'read.failed',
    ownerId: APP_OWNER,
    message: error instanceof Error ? error.message : String(error),
    nextAction: 'inspect the runtime read failure and retry',
  };
}

function i2UnavailableFailure(): RuntimeReadFailure {
  return {
    code: 'i2.history.unavailable',
    ownerId: APP_OWNER,
    message: 'no I2 history authority is bound to this runtime',
    nextAction: 'assemble the runtime with the Organ Journal I2 history port',
  };
}

const HISTORY_ENUMERATION_LIMIT = 10_000;

/**
 * Opaque cursor for the task-scoped context/checkpoint history reads. `f` is the
 * resolved cycle-journal index, `i` the item position inside that journal, and
 * `fp` a fingerprint of the project/mode/task/filter identity so a cursor can
 * never be replayed against a different scope or filter set.
 */
interface HistoryCursor {
  readonly f: number;
  readonly i: number;
  readonly fp: string;
}

function encodeHistoryCursor(cursor: HistoryCursor): string {
  return JSON.stringify({ v: 1, f: cursor.f, i: cursor.i, fp: cursor.fp });
}

function decodeHistoryCursor(value: string): HistoryCursor | undefined {
  let parsed: unknown;
  try {
    parsed = JSON.parse(value) as unknown;
  } catch {
    return undefined;
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return undefined;
  const candidate = parsed as { readonly f?: unknown; readonly i?: unknown; readonly fp?: unknown };
  if (!Number.isSafeInteger(candidate.f) || (candidate.f as number) < 0) return undefined;
  if (!Number.isSafeInteger(candidate.i) || (candidate.i as number) < 0) return undefined;
  if (typeof candidate.fp !== 'string') return undefined;
  return { f: candidate.f as number, i: candidate.i as number, fp: candidate.fp };
}

function historyFingerprint(parts: readonly (string | number)[]): string {
  return JSON.stringify(parts);
}

function toRuntimeCommitRef(ref: JournalCommitRef): RuntimeCommitRefProjection {
  return { commitId: ref.commitId, journalSeq: ref.journalSeq, recordDigest: ref.recordDigest };
}

function toRuntimeReplacement(replacement: ContextReplacement): RuntimeContextReplacementProjection {
  return {
    replacementId: replacement.replacementId,
    executionEpoch: replacement.executionEpoch,
    fromContextViewRef: replacement.fromContextViewRef,
    toContextViewRef: replacement.toContextViewRef,
    toContextDigest: replacement.toContextDigest,
    deltaIds: [...replacement.deltaIds],
    reason: replacement.reason,
    replacementDigest: replacement.replacementDigest,
  };
}

function historyCursorFailure(family: 'context-history' | 'checkpoints', kind: 'invalid' | 'scope' | 'not-found'): RuntimeReadFailure {
  if (kind === 'invalid') {
    return {
      code: `${family}.cursor-invalid`,
      ownerId: APP_OWNER,
      message: 'history cursor is not a decoded history cursor',
      nextAction: `request the first ${family} page without a cursor`,
    };
  }
  if (kind === 'scope') {
    return {
      code: `${family}.cursor-scope-mismatch`,
      ownerId: APP_OWNER,
      message: 'history cursor belongs to a different project/mode/task scope or filter set',
      nextAction: `use a cursor returned for the same ${family} scope`,
    };
  }
  return {
    code: `${family}.cursor-not-found`,
    ownerId: APP_OWNER,
    message: 'history cursor does not point at a current entry in this task scope',
    nextAction: `request the first ${family} page again`,
  };
}

function journalRecordTaskId(record: UiRuntimeJournalRecord): string | undefined {
  switch (record.kind) {
    case 'task.created':
    case 'task.updated':
    case 'task.deleted':
    case 'task.blocker-resolved':
    case 'task.closed':
    case 'task.reassigned':
    case 'operation.started':
      return record.taskId.value;
    case 'operation.event':
      return record.event.taskId.value;
    default:
      return undefined;
  }
}

/** Modes with a real UI runtime Journal layout. `dsh` has no durable reader here. */
const READABLE_RUNTIME_MODES: readonly RuntimeMode[] = ['fake', 'rcc'];

function taskRowsOf(inputs: readonly RuntimeTaskSnapshotInput[], mode: RuntimeMode): RuntimeTaskRowProjection[] {
  const list = projectRuntimeTaskList({ mode, tasks: inputs });
  return [...list.running, ...list.waiting, ...list.completed, ...list.stopped, ...list.draft, ...list.failed];
}

function taskRowOf(input: RuntimeTaskSnapshotInput, mode: RuntimeMode): RuntimeTaskRowProjection {
  const row = taskRowsOf([input], mode)[0];
  if (row === undefined) throw new Error('task row projection returned no row');
  return row;
}

interface RecordsCursor {
  readonly view: 'actions' | 'raw';
  readonly ref: RuntimeStoredRecordRef;
}

function encodeRecordsCursor(cursor: RecordsCursor): string {
  return JSON.stringify(cursor);
}

function decodeRecordsCursor(value: string): RecordsCursor | undefined {
  let parsed: unknown;
  try {
    parsed = JSON.parse(value) as unknown;
  } catch {
    return undefined;
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return undefined;
  const candidate = parsed as { readonly view?: unknown; readonly ref?: unknown };
  if (candidate.view !== 'actions' && candidate.view !== 'raw') return undefined;
  if (!candidate.ref || typeof candidate.ref !== 'object' || Array.isArray(candidate.ref)) return undefined;
  return candidate as RecordsCursor;
}

function sameStoredRef(left: RuntimeStoredRecordRef, right: RuntimeStoredRecordRef): boolean {
  return left.projectKey === right.projectKey
    && left.mode === right.mode
    && left.taskId.scope === right.taskId.scope
    && left.taskId.value === right.taskId.value
    && left.source === right.source
    && left.ordinal === right.ordinal
    && left.operationId === right.operationId
    && left.executionEpoch === right.executionEpoch
    && left.checkpointId === right.checkpointId;
}

function rawEventProjection(event: RuntimeTaskEvent): RuntimeRawEventProjection {
  return {
    seq: event.seq,
    kind: event.kind,
    state: event.state,
    summary: event.summary,
    occurredAt: event.occurredAt,
    evidenceRefs: event.evidenceRefs,
    ...(event.callId === undefined ? {} : { callId: event.callId }),
    ...(event.toolId === undefined ? {} : { toolId: event.toolId }),
    ...(event.arguments === undefined ? {} : { arguments: event.arguments }),
    ...(event.status === undefined ? {} : { status: event.status }),
    ...(event.error === undefined ? {} : { error: event.error }),
    ...(event.outputRef === undefined ? {} : { outputRef: event.outputRef }),
    ...(event.outputDigest === undefined ? {} : { outputDigest: event.outputDigest }),
    ...(event.ownerId === undefined ? {} : { ownerId: event.ownerId }),
    ...(event.retryable === undefined ? {} : { retryable: event.retryable }),
    ...(event.nextAction === undefined ? {} : { nextAction: event.nextAction }),
    ...(event.terminalPhase === undefined ? {} : { terminalPhase: event.terminalPhase }),
    eventId: event.eventId,
    operationId: event.operationId,
    executionEpoch: event.executionEpoch,
    ...(event.turnId === undefined ? {} : { turnId: event.turnId }),
    ...(event.requestId === undefined ? {} : { requestId: event.requestId }),
    ...(event.parentRequestId === undefined ? {} : { parentRequestId: event.parentRequestId }),
    ...(event.providerOccurredAt === undefined ? {} : { providerOccurredAt: event.providerOccurredAt }),
  };
}

interface RawRecordBuild {
  readonly body: RuntimeRawRecordBody;
  readonly occurredAt: string;
  readonly evidenceRefs: readonly EvidenceRef[];
  readonly operationId?: string;
  readonly executionEpoch?: number;
}

function rawBuildForJournalRecord(record: UiRuntimeJournalRecord): RawRecordBuild | undefined {
  switch (record.kind) {
    case 'task.created':
      return {
        body: { kind: 'task.created', title: record.title, directive: record.directive, directiveRevision: record.directiveRevision },
        occurredAt: record.createdAt,
        evidenceRefs: [],
      };
    case 'task.updated':
      return {
        body: { kind: 'task.updated', title: record.title, directive: record.directive, directiveRevision: record.directiveRevision },
        occurredAt: record.updatedAt,
        evidenceRefs: [],
      };
    case 'task.deleted':
      return { body: { kind: 'task.deleted', deletedAt: record.deletedAt }, occurredAt: record.deletedAt, evidenceRefs: [] };
    case 'task.blocker-resolved':
      return {
        body: {
          kind: 'task.blocker-resolved',
          category: record.category,
          resolution: record.resolution,
          resolvedAt: record.resolvedAt,
        },
        occurredAt: record.resolvedAt,
        evidenceRefs: [],
      };
    case 'task.closed':
      return {
        body: {
          kind: 'task.closed',
          outcome: record.outcome,
          reason: record.reason,
          closedAt: record.closedAt,
        },
        occurredAt: record.closedAt,
        evidenceRefs: [],
      };
    case 'task.reassigned':
      return {
        body: {
          kind: 'task.reassigned',
          ...(record.from === undefined ? {} : { from: record.from }),
          to: record.to,
        },
        occurredAt: record.occurredAt,
        evidenceRefs: [],
      };
    case 'operation.started':
      return {
        body: {
          kind: 'operation.started',
          operationId: record.operationId.value,
          executionEpoch: record.executionEpoch,
          input: record.input,
          orchestrated: record.orchestrated === true,
        },
        occurredAt: record.startedAt,
        evidenceRefs: [],
        operationId: record.operationId.value,
        executionEpoch: record.executionEpoch,
      };
    case 'operation.event':
      return {
        body: { kind: 'operation.event', event: rawEventProjection(record.event) },
        occurredAt: record.event.occurredAt,
        evidenceRefs: record.event.evidenceRefs,
        operationId: record.operationId.value,
        executionEpoch: record.event.executionEpoch,
      };
    default:
      return undefined;
  }
}

interface PagedRecords<T> {
  readonly items: readonly T[];
  readonly hasMore: boolean;
  readonly nextCursor?: string;
  readonly failure?: RuntimeReadFailure;
}

function paginateRecords<T extends { readonly ref: RuntimeStoredRecordRef }>(
  all: readonly T[],
  cursor: RecordsCursor | undefined,
  limit: number,
  view: 'actions' | 'raw',
): PagedRecords<T> {
  let start = 0;
  if (cursor !== undefined) {
    const index = all.findIndex((item) => sameStoredRef(item.ref, cursor.ref));
    if (index < 0) {
      return {
        items: [],
        hasMore: false,
        failure: {
          code: 'records.cursor-not-found',
          ownerId: APP_OWNER,
          message: 'records cursor does not point at a current record in this task scope',
          nextAction: 'request the first records page again',
        },
      };
    }
    start = index + 1;
  }
  const items = all.slice(start, start + limit);
  const hasMore = start + items.length < all.length;
  const last = items.at(-1);
  return {
    items,
    hasMore,
    ...(hasMore && last !== undefined ? { nextCursor: encodeRecordsCursor({ view, ref: last.ref }) } : {}),
  };
}

/**
 * Assemble the canonical checkpoint history reader for one project source and
 * mode. History reads and asset body reads share this single assembly so both
 * resolve committed checkpoints and evidence through the same owners.
 */
function checkpointHistoryReaderAssembly(
  runtimePaths: RuntimePaths | undefined,
  source: ConfiguredProjectReadSource,
  mode: RuntimeMode,
  journal: JsonlOrganJournal,
): CheckpointHistoryReader {
  const filePath = uiRuntimeControlJournalPath(uiRuntimeModeRoot(source.checkpointsRoot, mode));
  const checkpoints = createJsonlCheckpointJournal({ filePath, journal });
  // Match the native launch/CLI evidence root beneath the Config-owned project root.
  const artifactsRoot = join(source.projectRoot, 'artifacts', 'ui-provider-evidence');
  const assets = new ImmutableAssetStore(artifactsRoot);
  return createCheckpointHistoryReader({
    checkpoints, native: checkpoints,
    contexts: createJsonlContextHistoryPort({ filePath, journal }),
    semantic: createJsonlSemanticHistoryReader({ filePath, journal, artifactsRoot,
      activeTurnJournalFor: (turnId) => createJsonlActiveTurnJournal({ journal, turnId }),
      segmentJournalFor: (businessTurnId) => createJsonlActiveTurnSegmentJournal({ journal, businessTurnId }),
      rawContent: providerRawContentReader(filesystemProviderEvidenceSink(assets)),
    }),
    capture: createNativeRecoveryAssets({ journalPath: filePath, journal, assetRoot: artifactsRoot,
      completionJournal: new JsonlOperationCompletionJournal({ journal }) }),
  });
}

function sameTypedId(
  left: { readonly scope: string; readonly value: string } | undefined,
  right: { readonly scope: string; readonly value: string } | undefined,
): boolean {
  return left?.scope === right?.scope && left?.value === right?.value;
}

/**
 * Select the exact committed asset a body read addresses. A capture read needs
 * the committed capture descriptor; an adopted-child read needs exactly one
 * committed delivery matching the full triple. Zero or multiple matches are an
 * explicit failure, never a first-item or latest-delivery substitution.
 */
function checkpointAssetForSelector(
  viewed: RuntimeCheckpointDetailProjection,
  selector: RuntimeCheckpointAssetSelector,
  taskScope: TaskIdentityScope,
): RuntimeReadResult<RawAsset> {
  if (selector.kind === 'capture') {
    if (viewed.capture.state !== 'known') {
      return { ok: false, failure: {
        code: 'checkpoint-asset.unavailable',
        ownerId: CHECKPOINT_ASSET_OWNER,
        message: `checkpoint has no committed capture asset: ${viewed.capture.reason}`,
        nextAction: 'read a checkpoint that has a committed capture',
      } };
    }
    return { ok: true, value: viewed.capture.capture };
  }
  if (viewed.semantic.state !== 'known') {
    return { ok: false, failure: {
      code: 'checkpoint-asset.unavailable',
      ownerId: CHECKPOINT_ASSET_OWNER,
      message: `checkpoint has no committed adopted children: ${viewed.semantic.reason}`,
      nextAction: 'read a checkpoint with committed semantic publication',
    } };
  }
  const matches = viewed.semantic.adoptedChildren.filter((child) => child.invocationId === selector.invocationId
    && child.childTurnId === selector.childTurnId && child.deliverySeq === selector.deliverySeq);
  if (matches.length !== 1) {
    return { ok: false, failure: {
      code: matches.length === 0 ? 'checkpoint-asset.not-found' : 'checkpoint-asset.ambiguous',
      ownerId: CHECKPOINT_ASSET_OWNER,
      message: matches.length === 0
        ? `no committed adopted delivery for invocation ${selector.invocationId}, child turn ${selector.childTurnId}, delivery ${selector.deliverySeq} in task ${taskScope.taskId.value}`
        : `${matches.length} committed adopted deliveries match invocation ${selector.invocationId}, child turn ${selector.childTurnId}, delivery ${selector.deliverySeq} in task ${taskScope.taskId.value}`,
      nextAction: 'supply the exact committed invocation, child turn and delivery sequence of one adopted delivery',
    } };
  }
  return { ok: true, value: matches[0]!.refinedDelivery };
}

function addressingRoleForConfiguredAgent(roleId: string): CanonicalAddressEntry['role'] {
  switch (roleId) {
    case 'review': return 'reviewer';
    case 'execution': return 'executor';
    case 'architect':
    case 'reviewer':
    case 'tester':
    case 'specialist':
    case 'executor':
      return roleId;
    default:
      return 'specialist';
  }
}

export class UiRuntimeService {
  private readResources?: { readonly runtimePaths: RuntimePaths; readonly projectCatalog: () => Promise<ConfiguredProjectCatalog> };
  private implicitOrchestrationLimit: number;
  private implicitConcurrencyCustomized = false;
  private readonly machineName: string;
  private readonly controlRosterStore: ControlDomainRosterStore;
  private readonly hasFileControlRosterStore: boolean;

  private defaultManagerMember(projectKey: string): ProjectMemberRecord {
    return {
      memberId: `manager-${this.machineName}-${projectKey}`,
      name: RESERVED_MANAGER_NAME,
      role: 'manager',
      systemPrompt: 'HumanAgent project manager system boundary',
      rolePrompt: 'Jenny project manager',
    };
  }

  private ensureMembersList(
    projects: Record<string, ProjectMemberRecord[]>,
    projectKey: string,
  ): ProjectMemberRecord[] {
    const key = projectKey.trim() || (this.options.projectKey ?? 'default');
    let members = projects[key];
    if (!members) {
      members = [this.defaultManagerMember(key)];
      projects[key] = members;
    } else if (!members.some((member) => member.role === 'manager' || member.name === RESERVED_MANAGER_NAME)) {
      members.unshift(this.defaultManagerMember(key));
    }
    return members;
  }

  private allReservedWorkerNames(projects: Record<string, readonly ProjectMemberRecord[]>): Set<string> {
    const names = new Set<string>();
    for (const members of Object.values(projects)) {
      for (const member of members) {
        if (member.role === 'manager' || member.name === RESERVED_MANAGER_NAME) continue;
        names.add(member.name);
      }
    }
    for (const agent of this.options.agentRoster ?? []) {
      const mgmt = managementRoleForAgent(agent);
      if (mgmt === 'ceo' || mgmt === 'project-lead') continue;
      names.add(agent.agentId);
    }
    return names;
  }

  private allMemberIds(projects: Record<string, readonly ProjectMemberRecord[]>): Set<string> {
    const ids = new Set<string>();
    for (const members of Object.values(projects)) {
      for (const member of members) {
        ids.add(member.memberId);
      }
    }
    return ids;
  }

  private syncPersistedConcurrencyLimit(): number | undefined {
    const persisted = this.controlRosterStore.readSnapshot().implicitOrchestrationMaxRuntimes;
    if (persisted === undefined) return undefined;
    const changed = persisted !== this.implicitOrchestrationLimit || !this.implicitConcurrencyCustomized;
    this.implicitOrchestrationLimit = persisted;
    this.implicitConcurrencyCustomized = true;
    if (changed) {
      this.options.onImplicitOrchestrationLimitChange?.(persisted);
    }
    return persisted;
  }

  private effectiveExecutionConcurrencyLimit(): number | undefined {
    const persisted = this.syncPersistedConcurrencyLimit();
    if (persisted !== undefined) {
      return persisted;
    }
    if (this.implicitConcurrencyCustomized || this.options.implicitOrchestrationMaxRuntimes !== undefined) {
      return this.implicitOrchestrationLimit;
    }
    return this.options.maxConcurrentTasks ?? this.implicitOrchestrationLimit;
  }

  getImplicitOrchestrationLimit(): number {
    this.syncPersistedConcurrencyLimit();
    return this.implicitOrchestrationLimit;
  }

  setImplicitOrchestrationLimit(limit: number): number {
    if (!Number.isSafeInteger(limit) || limit < 1) {
      throw new UiRuntimeApiError(
        'settings.concurrency.invalid',
        APP_OWNER,
        'implicitOrchestrationMaxRuntimes must be a positive safe integer',
        'provide an integer >= 1',
        400,
      );
    }
    const previousLimit = this.implicitOrchestrationLimit;
    const previousCustomized = this.implicitConcurrencyCustomized;
    this.implicitOrchestrationLimit = limit;
    this.implicitConcurrencyCustomized = true;
    try {
      this.controlRosterStore.update((draft) => {
        (draft as { implicitOrchestrationMaxRuntimes?: number }).implicitOrchestrationMaxRuntimes = limit;
      });
    } catch (error) {
      this.implicitOrchestrationLimit = previousLimit;
      this.implicitConcurrencyCustomized = previousCustomized;
      throw error;
    }
    this.options.onImplicitOrchestrationLimitChange?.(this.implicitOrchestrationLimit);
    return this.implicitOrchestrationLimit;
  }

  private mergedRosterMembers(
    project: string,
    storedMembers: readonly ProjectMemberRecord[],
  ): readonly {
    readonly memberId?: string;
    readonly memberName: string;
    readonly agentId: string;
    readonly role: CanonicalAddressEntry['role'];
    readonly roleId: string;
    readonly systemPrompt?: string;
    readonly rolePrompt?: string;
    readonly provider?: string;
    readonly model?: string;
  }[] {
    const boundProject = this.options.projectKey ?? 'default';
    const configured = project === boundProject ? (this.options.agentRoster ?? []) : [];
    const configuredManager = configured.find((agent) => managementRoleForAgent(agent) === 'project-lead');
    const dynamicManager = storedMembers.find((member) => member.role === 'manager' || member.name === RESERVED_MANAGER_NAME);
    const dynamicWorkers = storedMembers.filter((member) => member.role !== 'manager' && member.name !== RESERVED_MANAGER_NAME);
    const result: {
      readonly memberId?: string;
      readonly memberName: string;
      readonly agentId: string;
      readonly role: CanonicalAddressEntry['role'];
      readonly roleId: string;
      readonly systemPrompt?: string;
      readonly rolePrompt?: string;
      readonly provider?: string;
      readonly model?: string;
    }[] = [];
    const seenNames = new Set<string>();
    if (dynamicManager) {
      seenNames.add(dynamicManager.name);
      result.push({
        memberId: dynamicManager.memberId,
        memberName: dynamicManager.name,
        agentId: configuredManager?.agentId ?? dynamicManager.memberId,
        role: 'manager',
        roleId: 'manager',
        systemPrompt: dynamicManager.systemPrompt,
        rolePrompt: dynamicManager.rolePrompt,
      });
    } else if (configuredManager) {
      seenNames.add(RESERVED_MANAGER_NAME);
      result.push({
        memberName: RESERVED_MANAGER_NAME,
        agentId: configuredManager.agentId,
        role: 'manager',
        roleId: 'manager',
      });
    }
    for (const worker of dynamicWorkers) {
      if (seenNames.has(worker.name)) continue;
      seenNames.add(worker.name);
      result.push({
        memberId: worker.memberId,
        memberName: worker.name,
        agentId: worker.memberId,
        role: worker.role,
        roleId: worker.role,
        systemPrompt: worker.systemPrompt,
        rolePrompt: worker.rolePrompt,
        ...(worker.provider ? { provider: worker.provider } : {}),
        ...(worker.model ? { model: worker.model } : {}),
      });
    }
    for (const agent of configured) {
      const mgmt = managementRoleForAgent(agent);
      if (mgmt === 'ceo' || mgmt === 'project-lead') continue;
      if (seenNames.has(agent.agentId)) continue;
      seenNames.add(agent.agentId);
      result.push({
        memberName: agent.agentId,
        agentId: agent.agentId,
        role: addressingRoleForConfiguredAgent(agent.roleId),
        roleId: agent.roleId,
      });
    }
    return result;
  }

  private canonicalAddressEntries(defaultProject = this.options.projectKey ?? 'default'): readonly CanonicalAddressEntry[] {
    const snapshot = this.controlRosterStore.readSnapshot();
    const projectSet = { ...snapshot.projects };
    this.ensureMembersList(projectSet, defaultProject);
    const entries: CanonicalAddressEntry[] = [
      {
        canonicalAddress: formatCanonicalAgentAddress({ machine: this.machineName, name: 'CEO' }),
        machine: this.machineName,
        name: 'CEO',
        role: 'ceo',
      },
    ];
    for (const [project, members] of Object.entries(projectSet)) {
      for (const member of this.mergedRosterMembers(project, members)) {
        entries.push({
          canonicalAddress: formatCanonicalAgentAddress({
            machine: this.machineName,
            project,
            name: member.memberName,
          }),
          machine: this.machineName,
          project,
          name: member.memberName,
          role: member.role,
        });
      }
    }
    return entries;
  }

  listProjectMembers(projectKey?: string): {
    readonly machine: string;
    readonly project: string;
    readonly members: readonly ProjectMemberRecord[];
  } {
    const project = projectKey?.trim() || (this.options.projectKey ?? 'default');
    const snapshot = this.controlRosterStore.readSnapshot();
    const members = this.ensureMembersList(snapshot.projects, project);
    return {
      machine: this.machineName,
      project,
      members: members.map((member) => ({ ...member })),
    };
  }

  addProjectMember(input: {
    readonly projectKey?: string;
    readonly role?: Exclude<ProjectMemberRole, 'manager'>;
    readonly template?: MemberRoleTemplate;
    readonly name?: string;
    readonly memberId?: string;
    readonly provider?: string;
    readonly model?: string;
  }): ProjectMemberRecord {
    const project = input.projectKey?.trim() || (this.options.projectKey ?? 'default');
    try {
      return this.controlRosterStore.update((draft) => {
        const members = this.ensureMembersList(draft.projects, project);
        const reservedNames = this.allReservedWorkerNames(draft.projects);
        const existingMemberIds = this.allMemberIds(draft.projects);
        const rawTemplateRole = (input.template as { readonly role?: unknown } | undefined)?.role ?? input.role ?? 'executor';
        if (!isAllowedWorkerRole(rawTemplateRole)) {
          if (rawTemplateRole === 'manager') {
            throw new MemberRosterError('member.manager-immutable', 'only Jenny may hold the manager role');
          }
          throw new MemberRosterError('member.invalid-role', `unsupported worker role: ${String(rawTemplateRole)}`);
        }
        const template = input.template ?? defaultRoleTemplate(rawTemplateRole);
        const created = createMemberFromTemplate({
          existingMembers: members,
          reservedNames,
          existingMemberIds,
          template,
          ...(input.name === undefined ? {} : { name: input.name }),
          memberId: input.memberId?.trim() || `member-${randomUUID()}`,
          ...(input.provider === undefined ? {} : { provider: input.provider }),
          ...(input.model === undefined ? {} : { model: input.model }),
        });
        members.push(created);
        return { ...created };
      });
    } catch (error) {
      if (error instanceof MemberRosterError) {
        const status = error.code === 'member.duplicate-name'
          || error.code === 'member.duplicate-id'
          || error.code === 'member.name-pool-exhausted'
          || error.code === 'member.manager-immutable'
          ? 409
          : 400;
        throw new UiRuntimeApiError(error.code, APP_OWNER, error.message, 'choose an available member name and valid template', status);
      }
      throw error;
    }
  }

  updateProjectMember(input: {
    readonly projectKey?: string;
    readonly memberId: string;
    readonly role?: ProjectMemberRole;
    readonly systemPrompt?: string;
    readonly rolePrompt?: string;
    readonly provider?: string;
    readonly model?: string;
  }): ProjectMemberRecord {
    const project = input.projectKey?.trim() || (this.options.projectKey ?? 'default');
    try {
      return this.controlRosterStore.update((draft) => {
        const current = this.ensureMembersList(draft.projects, project);
        const result = updateMemberRecord({
          existingMembers: current,
          memberId: input.memberId,
          patch: {
            ...(input.role === undefined ? {} : { role: input.role }),
            ...(input.systemPrompt === undefined ? {} : { systemPrompt: input.systemPrompt }),
            ...(input.rolePrompt === undefined ? {} : { rolePrompt: input.rolePrompt }),
            ...(input.provider === undefined ? {} : { provider: input.provider }),
            ...(input.model === undefined ? {} : { model: input.model }),
          },
        });
        draft.projects[project] = result.members;
        return { ...result.updated };
      });
    } catch (error) {
      if (error instanceof MemberRosterError) {
        const status = error.code === 'member.not-found' ? 404 : error.code === 'member.manager-immutable' ? 409 : 400;
        throw new UiRuntimeApiError(error.code, APP_OWNER, error.message, 'provide valid editable member fields', status);
      }
      throw error;
    }
  }

  removeProjectMember(input: {
    readonly projectKey?: string;
    readonly memberId: string;
  }): ProjectMemberRecord {
    const project = input.projectKey?.trim() || (this.options.projectKey ?? 'default');
    try {
      return this.controlRosterStore.update((draft) => {
        const current = this.ensureMembersList(draft.projects, project);
        const result = removeMemberRecord({
          existingMembers: current,
          memberId: input.memberId,
        });
        draft.projects[project] = result.members;
        return { ...result.removed };
      });
    } catch (error) {
      if (error instanceof MemberRosterError) {
        const status = error.code === 'member.not-found' ? 404 : error.code === 'member.manager-immutable' ? 409 : 400;
        throw new UiRuntimeApiError(error.code, APP_OWNER, error.message, 'only non-manager workers may be removed', status);
      }
      throw error;
    }
  }

  resolveCanonicalAddress(input: {
    readonly projectKey?: string;
    readonly token: string;
    readonly connectedMachines?: readonly string[];
  }): CanonicalAddressEntry {
    const project = input.projectKey?.trim() || (this.options.projectKey ?? 'default');
    try {
      return resolveAgentAddress({
        token: input.token,
        currentMachine: this.machineName,
        currentProject: project,
        entries: this.canonicalAddressEntries(project),
        connectedMachines: new Set([this.machineName, ...(input.connectedMachines ?? [])]),
      });
    } catch (error) {
      if (error instanceof AddressingError) {
        const status = error.code === 'addressing.missing'
          ? 404
          : error.code === 'addressing.remote-disconnected'
            ? 503
            : error.code === 'addressing.ambiguous' || error.code === 'addressing.duplicate-ceo' || error.code === 'addressing.cross-project-forbidden'
              ? 409
              : 400;
        throw new UiRuntimeApiError(error.code, APP_OWNER, error.message, 'provide a valid canonical or unambiguous local address', status);
      }
      throw error;
    }
  }

  dispatchMemberByRole(input: {
    readonly projectKey?: string;
    readonly role?: CanonicalAddressEntry['role'];
    readonly explicitTarget?: string;
    readonly connectedMachines?: readonly string[];
  }): { readonly target: CanonicalAddressEntry; readonly reason: 'explicit' | 'role-match' | 'jenny-fallback' } {
    const project = input.projectKey?.trim() || (this.options.projectKey ?? 'default');
    try {
      return dispatchByRole({
        currentMachine: this.machineName,
        currentProject: project,
        entries: this.canonicalAddressEntries(project),
        ...(input.role === undefined ? {} : { role: input.role }),
        ...(input.explicitTarget === undefined ? {} : { explicitTarget: input.explicitTarget }),
        connectedMachines: new Set([this.machineName, ...(input.connectedMachines ?? [])]),
      });
    } catch (error) {
      if (error instanceof AddressingError) {
        const status = error.code === 'addressing.missing' ? 404 : error.code === 'addressing.remote-disconnected' ? 503 : 400;
        throw new UiRuntimeApiError(error.code, APP_OWNER, error.message, 'specify an existing member or valid role', status);
      }
      throw error;
    }
  }

  bindReadResources(input: { readonly runtimePaths: RuntimePaths; readonly projectCatalog: () => Promise<ConfiguredProjectCatalog> }): void {
    this.readResources = input;
  }

  async taskPlanHistory(taskId: TaskId, projectKey: string, mode: RuntimeMode): Promise<RuntimeReadResult<RuntimeTaskPlanHistoryProjection>> {
    const source = await this.findProjectSource(projectKey);
    if (source === undefined) return { ok: false, failure: unknownProjectFailure(projectKey) };
    return this.taskPlanHistoryFor(source, mode, taskId);
  }

  /**
   * Resolve the exact serve-bound Task from Config-owned RuntimePaths and the
   * live coordinator snapshot. A scope from the request is only compared here;
   * it never becomes the source of the returned project/mode.
   */
  async verifyControllableTaskTarget(
    taskId: TaskId,
    projectKey: string,
    mode: RuntimeMode,
  ): Promise<UiRuntimeTaskControlTarget> {
    const source = this.boundProjectSource();
    if (source === undefined || !this.isBoundScope(projectKey, mode)) {
      throw new UiRuntimeApiError(
        'task-control.target.not-bound',
        APP_OWNER,
        `task control target ${projectKey}/${mode} is outside the serve-bound scope`,
        'open the formal task navigation for the active project and mode',
        409,
      );
    }
    try {
      const task = this.taskDetail(taskId);
      if (task.taskId.value !== taskId.value) {
        throw new UiRuntimeApiError(
          'task-control.target.not-bound',
          APP_OWNER,
          `task control target ${taskId.value} is not the live Task`,
          'open the formal task navigation for the active live Task',
          409,
        );
      }
    } catch (error) {
      if (error instanceof UiRuntimeApiError) throw error;
      throw new UiRuntimeApiError(
        'task-control.target.not-bound',
        APP_OWNER,
        `task control target ${taskId.value} is not a live Task in ${source.projectKey}/${this.mode}`,
        'open the formal task navigation for the active live Task',
        409,
        undefined,
        error,
      );
    }
    return { projectKey: source.projectKey, mode: this.mode };
  }

  /**
   * Resolve the exact committed Organ/Task identity for a confirmed control
   * request. The serve-bound target and Config-owned Journal remain the only
   * identity sources; the request never supplies an Organ or control path.
   */
  async resolveConfirmedTaskControlScope(
    taskId: TaskId,
    projectKey: string,
    mode: RuntimeMode,
  ): Promise<TaskIdentityScope> {
    const target = await this.verifyControllableTaskTarget(taskId, projectKey, mode);
    const source = this.boundProjectSource();
    if (source === undefined) {
      throw new UiRuntimeApiError(
        'task-control.scope.unavailable',
        APP_OWNER,
        `task control scope ${target.projectKey}/${target.mode} has no Config-owned canonical Journal`,
        'start the runtime through the serve entry that resolves configuration',
        503,
      );
    }
    const identity = await this.canonicalTaskIdentityScope(openUiRuntimeOrganJournal(
      uiRuntimeControlJournalPath(uiRuntimeModeRoot(source.checkpointsRoot, target.mode)),
    ), taskId);
    if (!identity.ok) {
      throw new UiRuntimeApiError(
        'task-control.scope.unavailable',
        identity.failure.ownerId,
        identity.failure.message,
        identity.failure.nextAction,
        503,
      );
    }
    return identity.value;
  }

  private readonly mode: 'fake' | 'rcc';
  private readonly coordinator: RuntimeTaskCoordinator;
  private readonly requirementInbox = new RequirementInbox();
  private readonly explicitIntake = new ExplicitIntake();
  private readonly explicitStepListeners = new Map<string, Set<(step: ExplicitInteractionStep) => void>>();
  private readonly explicitInterpretations = new Map<string, Promise<ExplicitInteractionSnapshot>>();
  private readonly explicitPartialContinuations = new Map<string, Promise<ExplicitInteractionSnapshot>>();
  private readonly inFlightTaskContinuations = new Map<string, Promise<unknown>>();
  private readonly activeContinuationParentGuards = new Map<string, () => void>();
  private readonly taskContinuationReceipts = new Map<string, {
    readonly expectedOperationId?: string;
    readonly expectedExecutionEpoch?: number;
    readonly result: {
      readonly snapshot: RuntimeTaskSnapshotInput;
      readonly continuation: 'released' | 'in-progress' | 'complete' | 'blocked';
      readonly action?: 'recover' | 'resume' | 'start';
      readonly operationId?: string;
      readonly executionEpoch?: number;
    };
  }>();
  private readonly confirmationLedger = new ConfirmationLedger();
  private readonly requirementSubmissions: RequirementSubmissionOwner;
  private readonly subscriptionControl?: SubscriptionControlPort;
  private readonly dispatchLedger = new Map<string, DispatchLedgerEntry>();
  private readonly requirementAdmissions = new Map<string, RequirementAdmissionObservation>();
  private readonly queuedRequirements = new Map<string, QueuedRequirementObservation>();
  private readonly memory: UiRuntimeMemoryComposition;
  private readonly memoryInjection: MemoryContextCapture;
  private readonly memoryInteraction: MemoryInteractionPort;
  private readonly healthManager: OrganHealthManager;
  private readonly memoryContexts = new Map<string, BoundMemoryContext>();
  private readonly explicitBrainRuntime?: ExplicitBrainRuntime;
  private readonly explicitBrainInterpreter: ExplicitBrainServiceInterpreter;
  private readonly explicitBrainTraceRecords: import('../../../contracts/src/index.js').DecisionTraceRecord[] = [];
  private readonly hiddenMainTopicRoundKeys = new Set<string>();
  private readonly explicitBrainTraceJournal: DecisionTraceJournal;
  private dispatchTail: Promise<void> = Promise.resolve();
  private implicitConsumerEnabled = false;
  private implicitConsumerScheduled = false;
  private implicitConsumerTimer: ReturnType<typeof setTimeout> | undefined;
  private implicitConsumptionRun: Promise<void> | undefined;
  private implicitConsumerIssue: UiRuntimeApiError | undefined;
  private implicitTerminalIssue: UiRuntimeApiError | undefined;
  private implicitTerminalRequirement: Pick<RequirementEnvelope, 'requirementId' | 'draftId' | 'fifoSeq'> | undefined;
  private implicitConsumerRequirement: Pick<RequirementEnvelope, 'requirementId' | 'draftId' | 'fifoSeq'> | undefined;
  private readonly implicitWatchedOperations = new Set<string>();
  private readonly implicitBrain: ImplicitBrainFifo;
  private readonly i2Reader?: I2HistoryReader;
  private readonly resolveColdExecutionResumeRequest?: ServiceExecutionPorts['resolveColdExecutionResumeRequest'];
  private readonly contextCorrectionPort?: ServiceExecutionPorts['executeConfirmedTaskContextCorrection'];
  private readonly checkpointReentryPort?: ServiceExecutionPorts['executeConfirmedTaskCheckpointReentry'];
  private readonly nativeDriverBound: boolean;
  private connected = true;

  constructor(private readonly options: UiRuntimeServiceOptions) {
    this.memory = options.memory;
    this.machineName = options.machineName?.trim() || 'local';
    const fileControlRoot = options.controlStateRoot?.trim() || options.runtimePaths?.controlRoot;
    this.hasFileControlRosterStore = Boolean(fileControlRoot);
    this.controlRosterStore = fileControlRoot
      ? createFileControlDomainRosterStore(fileControlRoot)
      : createJournalSharedControlDomainRosterStore(
        options.interactionJournal ?? options.journal,
        () => this.persistExplicitBrainState(),
      );
    const snapshot = this.controlRosterStore.readSnapshot();
    if (snapshot.implicitOrchestrationMaxRuntimes !== undefined) {
      this.implicitOrchestrationLimit = snapshot.implicitOrchestrationMaxRuntimes;
      this.implicitConcurrencyCustomized = true;
    } else {
      this.implicitOrchestrationLimit = options.implicitOrchestrationMaxRuntimes ?? DEFAULT_IMPLICIT_ORCHESTRATION_MAX_RUNTIMES;
    }
    this.subscriptionControl = options.subscriptionControl;
    this.explicitBrainInterpreter = options.explicitBrainInterpreter;
    this.explicitBrainTraceJournal = new DecisionTraceJournal({
      load: () => this.explicitBrainTraceRecords,
      persist: (record) => {
        this.explicitBrainTraceRecords.push(record);
        this.persistExplicitBrainState();
      },
    });
    this.memoryInjection = new MemoryContextCapture(this.memory.backend);
    this.healthManager = new OrganHealthManager({
      organId: options.organId,
      probe: {
        probe: () => options.port.probe(options.binding),
      },
      now: () => this.now(),
    });
    if (this.memory.interaction) {
      this.memoryInteraction = this.memory.interaction;
    } else {
      const interactionBinding = this.memory.coordinator.bindInteraction({
        interactionScopeId: `runtime:${this.memory.projectKey}`,
        projectKey: this.memory.projectKey,
        backendRef: 'memory://deterministic',
        indexVersion: this.memory.backend.indexVersion,
        operations: this.memory.backend,
        injection: this.memory.backend,
      });
      this.memoryInteraction = createMemoryInteractionPort({
        coordinator: this.memory.coordinator,
        bindingFor: ({ projectKey, namespace }) => (
          projectKey === this.memory.projectKey
            ? {
                projectKey,
                namespace,
                bindingRef: this.memory.bindingRef ?? interactionBinding.bindingId,
              }
            : undefined
        ),
        now: () => this.now().toISOString(),
      });
    }
    this.requirementSubmissions = new RequirementSubmissionOwner(
      this.confirmationLedger,
      this.requirementInbox,
      {
        submit: async (envelope) => ({ requirementId: envelope.requirementId }),
      },
      () => this.persistExplicitBrainState(),
      (receipt) => this.commitSubmittedRequestNumber(receipt),
    );
    this.mode = options.mode;
    // The native launch assembly builds its execution ports once, before this
    // coordinator exists. The callbacks it receives only delegate lazily to the
    // coordinator assigned below, so nothing runs during construction.
    const executionPorts = options.runtimeComposition?.createExecutionPorts?.({
      publishCurrentTurnState: (taskId) => this.coordinator.publishCurrentTurnState(taskId),
      closedTurnPlannerPool: (taskId) => this.coordinator.closedTurnPlannerPool(taskId),
      recordProviderRequestIdentity: (event) => this.coordinator.recordProviderRequestIdentity(event),
      openTaskInputRequest: (input) => this.coordinator.openTaskInputRequest(input),
      updateTaskTitle: (taskId, title) => this.coordinator.updateTaskTitle(taskId, title),
    });
    this.resolveColdExecutionResumeRequest = executionPorts?.resolveColdExecutionResumeRequest;
    this.contextCorrectionPort = executionPorts?.executeConfirmedTaskContextCorrection;
    this.checkpointReentryPort = executionPorts?.executeConfirmedTaskCheckpointReentry;
    const nativeDriverBound = executionPorts?.createDriver !== undefined;
    this.nativeDriverBound = nativeDriverBound;
    this.coordinator = new RuntimeTaskCoordinator({
      organId: options.organId,
      defaultBoardOwner: this.defaultBoardOwner(),
      ...(options.principalOwner === undefined ? {} : { principalOwner: options.principalOwner }),
      checkpointStoreFor: options.checkpointStoreFor,
      publicOutputStoreFor: options.checkpointStoreFor,
      ...(options.effectLedgerFor === undefined ? {} : { effectLedgerFor: options.effectLedgerFor }),
      ...(options.nativeProviderSettlement === undefined ? {} : {
        nativeProviderSettlement: options.nativeProviderSettlement,
      }),
      ...(options.autoResumeOnHydrate === undefined ? {} : { autoResumeOnHydrate: options.autoResumeOnHydrate }),
      attentionPort: options.attentionPort,
      journal: options.journal,
      hookRegistry: options.hookRegistry,
      taskIdPrefix: randomUUID(),
      now: options.now,
      ...(options.executionBudget === undefined ? {} : { executionBudget: options.executionBudget }),
      createDriver: (input) => this.createMemoryBoundDriver(input),
      ...(options.providerRetryConfig === undefined || executionPorts !== undefined
        ? {}
        : {
            providerRetry: {
              config: options.providerRetryConfig.config,
              journal: createJsonlRetryCycleJournalPort({
                filePath: retryCycleJournalFilePath({ journalRoot: options.providerRetryConfig.journalRoot }),
              }),
              createDriverForBinding: (bindingId, input) => nativeDriverBound
                ? this.nativeRetryBindingSelectionUnavailable(bindingId)
                : this.createMemoryBoundDriverForBinding(bindingId, input),
            },
          }),
      ...(options.runtimeComposition === undefined ? {} : {
        ...(options.runtimeComposition.hydrateReadFor === undefined ? {} : {
          hydrateReadFor: options.runtimeComposition.hydrateReadFor,
        }),
        ...(options.runtimeComposition.createTaskAssembly === undefined ? {} : {
          createTaskAssembly: (input) => options.runtimeComposition!.createTaskAssembly!({
            task: input.task,
            scope: input.scope,
            checkpointJournal: input.checkpointJournal,
            ...(input.executionAgent === undefined ? {} : { executionAgent: input.executionAgent }),
            ...(input.maxAttempts === undefined ? {} : { maxAttempts: input.maxAttempts }),
            ...(input.childCallPort === undefined ? {} : { childCallPort: input.childCallPort }),
          }),
        }),
      }),
      ...(executionPorts === undefined ? {} : executionPorts),
      ...(options.runtimeComposition?.admitExecution === undefined ? {} : {
        admitExecution: options.runtimeComposition.admitExecution,
      }),
      ...(options.runtimeComposition?.executionPlanRevisionPort === undefined ? {} : {
        executionPlanRevisionPort: options.runtimeComposition.executionPlanRevisionPort,
      }),
      ...(options.runtimeComposition?.roleModelBindings === undefined ? {} : {
        roleModelBindings: options.runtimeComposition.roleModelBindings,
      }),
      ...(options.runtimeComposition?.transientRetryWaiter === undefined ? {} : {
        transientRetryWaiter: options.runtimeComposition.transientRetryWaiter,
      }),
      orchestratorDecisionPort: this.wrapOrchestratorDecisionPort(
        options.runtimeComposition?.orchestratorDecisionPort
          ?? executionPorts?.orchestratorDecisionPort
          ?? this.createDefaultOrchestratorDecisionPort(),
      ),
      ...(options.workspaceRoot === undefined && options.toolOutputStore === undefined ? {} : {
        producedArtifacts: {
          read: (request) => readProducedArtifacts(
            options.workspaceRoot,
            request.paths,
            {
              ...(request.presentedArtifacts === undefined ? {} : { presentedArtifacts: request.presentedArtifacts }),
              ...(options.toolOutputStore === undefined ? {} : { toolOutputStore: options.toolOutputStore }),
            },
          ),
        },
      }),
      ...(this.memory.checkpointBoundary === undefined ? {} : { checkpointBoundary: this.memory.checkpointBoundary }),
      ...(options.activeTurnJournal === undefined ? {} : { activeTurnJournal: options.activeTurnJournal }),
      ...(options.activeTurnJournalFor === undefined ? {} : { activeTurnJournalFor: options.activeTurnJournalFor }),
      ...(options.initialInputStore === undefined ? {} : { initialInputStore: options.initialInputStore }),
      ...(options.recoveryReferencesFor === undefined ? {} : { recoveryReferencesFor: options.recoveryReferencesFor }),
      ...(options.permissionSnapshot === undefined ? {} : { permissionSnapshot: options.permissionSnapshot }),
      ...(options.taskGrantPort === undefined || options.principalOwner === undefined ? {} : {
        permissionSnapshotFor: async ({ taskId }) => {
          const readback = await options.taskGrantPort!.readTaskGrant(taskId);
          const authority = projectTaskGrantAuthority({ readback, principalOwner: options.principalOwner! });
          return { ownerRef: authority.owner, permissionRevision: authority.permissionRevision };
        },
      }),
      ...(options.refinedDeliveryStore === undefined ? {} : { refinedDeliveryStore: options.refinedDeliveryStore }),
    });
    this.implicitBrain = new ImplicitBrainFifo({
      inbox: this.requirementInbox,
      maxConcurrentTasks: options.maxConcurrentTasks,
      consumerId: RUNTIME_OWNER,
      ownerId: RUNTIME_OWNER,
      admit: (input) => {
        this.implicitConsumerRequirement = {
          requirementId: input.envelope.requirementId,
          draftId: input.envelope.draftId,
          fifoSeq: input.envelope.fifoSeq,
        };
        return this.classifyAndAdmitConfirmedRequirement(input.envelope);
      },
      retireHead: (input) => this.retireMissingTaskRefHead(input.envelope),
      dispatchRequirement: (input) => this.dispatchConfirmedRequirementThroughCoordinator(
        input.envelope,
        input.admission,
        input.scope,
        input.inputRevision,
      ),
    });
    if (options.workspaceRoot !== undefined && options.projectKey !== undefined) {
      this.explicitBrainRuntime = createExplicitBrainRuntime({
        workspaceRoot: options.workspaceRoot,
        projectKey: options.projectKey,
        traces: this.explicitBrainTraceJournal,
        ...(options.explicitBrainAgentTargets === undefined ? {} : { agentTargets: options.explicitBrainAgentTargets }),
        ...(options.explicitBrainAgentQuery === undefined ? {} : { queryAgent: options.explicitBrainAgentQuery }),
        ...(options.explicitBrainAgentMessage === undefined ? {} : { sendAgentMessage: options.explicitBrainAgentMessage }),
      });
    }
    this.i2Reader = options.i2History === undefined ? undefined : createI2HistoryReader(options.i2History);
  }

  semanticObservation(taskId: TaskId): RuntimeSemanticObservationEnvelope {
    try {
      const task = this.coordinatorOrQueuedTaskSnapshot(taskId);
      const semantic = buildSemanticObservation({
        scope: {
          organId: this.options.organId,
          taskId: task.taskId,
          ...(task.operationId === undefined || task.executionEpoch === undefined ? {} : { operationId: id('operation', task.operationId) }),
        },
        projectionVersion: 'runtime-semantic-v1',
        sourceWatermark: task.events.length,
        ...(task.publicOutput?.publicCommitWatermark === undefined
          ? {}
          : { publicCommitWatermark: task.publicOutput.publicCommitWatermark }),
        ...(task.publicOutput === undefined ? {} : { publicOutput: task.publicOutput }),
        events: task.events,
        capabilities: [{ capability: 'runtime-task-events', state: task.events.length > 0 ? 'available' : 'unavailable', ...(task.events.length > 0 ? {} : { reason: 'task has no runtime task events yet' }) }],
      });
      return projectRuntimeSemanticObservation({ taskId, semantic });
    } catch (error) {
      throw apiError(error);
    }
  }

  /**
   * Resolves an explicit task read scope before projecting semantic history.
   * No scope keeps the legacy live Coordinator read. A complete foreign scope
   * reads only that project's durable inventory and canonical Task identity.
   */
  async scopedSemanticObservation(
    taskId: TaskId,
    rawProjectKey?: string,
    mode?: RuntimeMode,
  ): Promise<RuntimeSemanticObservationEnvelope> {
    if (rawProjectKey === undefined && mode === undefined) return this.semanticObservation(taskId);
    const resolved = await this.resolveTaskReadScope(taskId, rawProjectKey, mode);
    if (resolved.kind === 'bound') return this.semanticObservation(taskId);
    const { source, entry } = resolved;

    let organId = entry.organId;
    if (organId === undefined) {
      const identity = await this.canonicalTaskIdentityScope(openUiRuntimeOrganJournal(
        uiRuntimeControlJournalPath(uiRuntimeModeRoot(source.checkpointsRoot, resolved.mode)),
      ), taskId);
      if (!identity.ok) {
        throw new UiRuntimeApiError(
          'task.identity.missing',
          identity.failure.ownerId,
          identity.failure.message,
          identity.failure.nextAction,
          503,
        );
      }
      organId = identity.value.organId;
    }

    const semantic = buildSemanticObservation({
      scope: {
        organId,
        taskId,
        ...(entry.snapshot.operationId === undefined
          ? {}
          : { operationId: id('operation', entry.snapshot.operationId) }),
      },
      projectionVersion: 'runtime-semantic-v1',
      sourceWatermark: entry.snapshot.events.length,
      ...(entry.snapshot.publicOutput?.publicCommitWatermark === undefined
        ? {}
        : { publicCommitWatermark: entry.snapshot.publicOutput.publicCommitWatermark }),
      ...(entry.snapshot.publicOutput === undefined ? {} : { publicOutput: entry.snapshot.publicOutput }),
      events: entry.snapshot.events,
      capabilities: [{
        capability: 'runtime-task-events',
        state: entry.snapshot.events.length > 0 ? 'available' : 'unavailable',
        ...(entry.snapshot.events.length > 0 ? {} : { reason: 'task has no runtime task events yet' }),
      }],
    });
    return projectRuntimeSemanticObservation({ taskId, semantic });
  }

  /** True when this scope reads the serve-bound live Coordinator. */
  isBoundReadScope(projectKey?: string, mode?: RuntimeMode): boolean {
    return projectKey === undefined && mode === undefined
      || (projectKey !== undefined && mode !== undefined && this.isBoundScope(projectKey, mode));
  }

  private async resolveTaskReadScope(
    taskId: TaskId,
    rawProjectKey?: string,
    mode?: RuntimeMode,
  ): Promise<
    | { readonly kind: 'bound'; readonly source: ConfiguredProjectReadSource | undefined; readonly mode: RuntimeMode }
    | {
      readonly kind: 'durable';
      readonly source: ConfiguredProjectReadSource;
      readonly mode: RuntimeMode;
      readonly entry: DurableTaskInventoryEntry;
      readonly admissions: ReadonlyMap<string, RequirementAdmissionObservation>;
    }
  > {
    if (rawProjectKey === undefined && mode === undefined) {
      return { kind: 'bound', source: this.boundProjectSource(), mode: this.mode };
    }
    const projectKey = rawProjectKey?.trim();
    if (!projectKey || (mode !== 'fake' && mode !== 'rcc')) {
      throw new UiRuntimeApiError(
        'read.scope.invalid',
        APP_OWNER,
        'task observation requires both projectKey and mode',
        'send projectKey=<declared projectKey>&mode=fake|rcc, or omit both for the bound read',
        400,
      );
    }
    const source = await this.findProjectSource(projectKey);
    if (source === undefined) {
      throw new UiRuntimeApiError(
        'project.unknown',
        APP_OWNER,
        `no configured project: ${projectKey}`,
        'list configured projects and retry with a declared projectKey',
        404,
      );
    }
    if (this.isBoundScope(source.projectKey, mode)) {
      return { kind: 'bound', source, mode };
    }
    const inventory = await this.readDurableInventory(source, mode);
    if (inventory.failures.length > 0) {
      const failure = inventory.failures[0]!;
      throw new UiRuntimeApiError(failure.code, failure.ownerId, failure.message, failure.nextAction, 503);
    }
    const entry = inventory.entries.find((candidate) => candidate.snapshot.taskId.value === taskId.value);
    if (entry === undefined) {
      const failure = unknownTaskFailure(taskId, source.projectKey, mode);
      throw new UiRuntimeApiError(failure.code, failure.ownerId, failure.message, failure.nextAction, 404);
    }
    return { kind: 'durable', source, mode, entry, admissions: inventory.admissions };
  }

  private createDefaultOrchestratorDecisionPort(): NonNullable<RuntimeTaskCoordinatorOptions['orchestratorDecisionPort']> {
    return {
      decide: (decisionInput) => {
        if (decisionInput.dynamicStepSequence && decisionInput.dynamicStepSequence.length > 0) {
          const latestCompleted = decisionInput.completedSteps.at(-1);
          if (latestCompleted && latestCompleted.status !== 'succeeded') {
            return { decision: 'blocked' };
          }
          const nextIndex = decisionInput.completedSteps.length;
          if (nextIndex < decisionInput.dynamicStepSequence.length) {
            return {
              decision: 'continue',
              step: decisionInput.dynamicStepSequence[nextIndex]!,
            };
          }
          return { decision: 'complete' };
        }
        if (decisionInput.phase === 'initial') {
          return {
            decision: 'continue',
            step: selectProductionOrchestratorStep(decisionInput),
          };
        }
        const latestCompleted = decisionInput.completedSteps.at(-1);
        if (!latestCompleted || latestCompleted.status !== 'succeeded') {
          return { decision: 'blocked' };
        }
        return { decision: 'complete' };
      },
    };
  }

  private wrapOrchestratorDecisionPort(
    port: NonNullable<RuntimeTaskCoordinatorOptions['orchestratorDecisionPort']>,
  ): NonNullable<RuntimeTaskCoordinatorOptions['orchestratorDecisionPort']> {
    return {
      decide: async (decisionInput) => {
        let output: Awaited<ReturnType<typeof port.decide>>;
        try {
          output = await port.decide(decisionInput);
        } catch (error) {
          if (error instanceof RuntimeTaskControlError) throw error;
          throw new RuntimeTaskControlError(
            'orchestrator.decision.invalid-schema',
            'humanagent.runtime.implicit-orchestrator',
            error instanceof Error ? error.message : String(error),
            'inspect the orchestrator decision output and retry the turn',
          );
        }
        const validDecisions = new Set(['continue', 'replan', 'complete', 'blocked']);
        const raw = output as unknown as Record<string, unknown> | null | undefined;
        if (!raw || typeof raw !== 'object' || typeof raw.decision !== 'string' || !validDecisions.has(raw.decision)) {
          throw new RuntimeTaskControlError(
            'orchestrator.decision.invalid-schema',
            'humanagent.runtime.implicit-orchestrator',
            'orchestrator decision output is missing a valid decision field',
            'return a structured OrchestratorDecisionOutput matching the PlanRevisionRecord schema',
          );
        }
        if (raw.decision === 'continue' || raw.decision === 'replan') {
          const step = raw.step as Record<string, unknown> | undefined;
          const validKinds = new Set(['explore', 'plan', 'execute', 'review']);
          const validRoles = new Set(['interaction', 'orchestration', 'execution', 'review', 'memory']);
          const validEffects = new Set(['readonly', 'mutating']);
          if (
            !step
            || typeof step !== 'object'
            || typeof step.kind !== 'string'
            || !validKinds.has(step.kind)
            || typeof step.targetAgentRole !== 'string'
            || !validRoles.has(step.targetAgentRole)
            || typeof step.effectPolicy !== 'string'
            || !validEffects.has(step.effectPolicy)
            || typeof step.objective !== 'string'
            || step.objective.trim().length === 0
          ) {
            throw new RuntimeTaskControlError(
              'orchestrator.decision.invalid-schema',
              'humanagent.runtime.implicit-orchestrator',
              `orchestrator decision '${raw.decision}' did not include a valid step candidate`,
              'return a valid step candidate with kind, targetAgentRole, effectPolicy, and non-empty objective',
            );
          }
        }
        return output;
      },
    };
  }

  private async buildObservationDebugContextForTask(
    task: RuntimeTaskSnapshot,
  ): Promise<ObservationAgentDebugRuntimeContext> {
    let memoryCandidates: ObservationAgentDebugRuntimeContext['memoryCandidates'] | undefined;
    if (this.memory.reviewState !== undefined) {
      try {
        const review = await this.memory.reviewState();
        memoryCandidates = review.candidates.map((candidate) => ({
          candidateId: candidate.candidateId,
          state: candidate.state,
          ...(candidate.taskId === undefined ? {} : { taskId: candidate.taskId }),
          summary: candidate.summary,
          sourceRefs: candidate.sourceRefs,
        }));
      } catch {
        memoryCandidates = undefined;
      }
    }
    const memoryContext = task.operationId
      ? this.memoryContexts.get(task.operationId)?.receipt
      : undefined;
    const interactionTraces = this.explicitBrainTraceRecords.filter(
      (trace) =>
        trace.semantic.taskRef === task.taskId.value
        || trace.semantic.taskRef === `task:${task.taskId.value}`
        || trace.semantic.scopeRef.includes(task.taskId.value),
    );
    return {
      binding: this.options.binding,
      availableToolNames: (this.options.providerTools ?? []).map((tool) => tool.toolId),
      ...(memoryContext === undefined ? {} : { memoryContext }),
      ...(memoryCandidates === undefined ? {} : { memoryCandidates }),
      ...(interactionTraces.length === 0 ? {} : { interactionTraces }),
    };
  }

  private normalizeScopedObservationAgentActivity(
    task: RuntimeTaskSnapshot,
    activity: Awaited<ReturnType<UiRuntimeService['taskAgentActivityFor']>>,
  ): Awaited<ReturnType<UiRuntimeService['taskAgentActivityFor']>> {
    if (!activity.ok) return activity;
    const isTerminal =
      task.state === 'succeeded'
      || task.state === 'failed'
      || task.state === 'stopped'
      || task.state === 'cancelled';
    const hasPoolAssembly = this.coordinator.inspectTaskRuntimePool(task.taskId) !== undefined;
    const filteredUnavailable = hasPoolAssembly
      ? activity.value.unavailableSources
      : activity.value.unavailableSources.filter((source) => source.sourceId !== 'runtime-pool');
    if (!isTerminal || activity.value.unknown.length === 0) {
      if (filteredUnavailable.length === activity.value.unavailableSources.length) {
        return activity;
      }
      return {
        ok: true,
        value: {
          ...activity.value,
          unavailableSources: filteredUnavailable,
        },
      };
    }
    const settledFromUnknown = activity.value.unknown.map((entry) => ({
      ...entry,
      currency: 'historical' as const,
      currencyLabel: '历史记录',
    }));
    return {
      ok: true,
      value: {
        ...activity.value,
        historical: [...activity.value.historical, ...settledFromUnknown],
        unknown: [],
        unavailableSources: filteredUnavailable,
      },
    };
  }

  private narrowObservationAgentDebugInspections(
    projection: PipelineObservationProjection,
    activity: Awaited<ReturnType<UiRuntimeService['taskAgentActivityFor']>>,
  ): PipelineObservationProjection['agentDebugInspections'] {
    if (!activity.ok) {
      if (
        activity.failure.code === 'agent-activity.invalid-selection'
        || activity.failure.code === 'agent-activity.selection-not-found'
        || activity.failure.code === 'agent-activity.conflicting-agent-role-selection'
      ) {
        throw new UiRuntimeApiError(
          'agent-activity.invalid-agent-role-selection',
          'humanagent.app.ui-runtime.agent-activity',
          activity.failure.message,
          activity.failure.nextAction,
          400,
        );
      }
      return projection.agentDebugInspections;
    }
    if (activity.value.mode !== 'selected' || activity.value.selected === undefined) {
      return projection.agentDebugInspections;
    }
    const selectedRoles = new Set<string>();
    for (const record of activity.value.selected) {
      const role = record.instance.kind === 'incarnation'
        ? record.instance.roleId
        : activity.value.selectedRole;
      if (role !== undefined) selectedRoles.add(role);
    }
    if (selectedRoles.size === 0) return projection.agentDebugInspections;
    if (selectedRoles.size > 1) {
      throw new UiRuntimeApiError(
        'agent-activity.invalid-agent-role-selection',
        'humanagent.app.ui-runtime.agent-activity',
        'the selected agent instance has conflicting canonical roles',
        'select one exact agent instance with one canonical role',
        400,
      );
    }
    const [role] = selectedRoles;
    const matched = projection.agentDebugInspections.filter((inspection) => inspection.agentRole === role);
    if (matched.length !== 1) {
      throw new UiRuntimeApiError(
        'agent-activity.invalid-agent-role-selection',
        'humanagent.app.ui-runtime.agent-activity',
        `the selected agent instance role ${String(role)} is not canonical`,
        'select an agent instance with one canonical role',
        400,
      );
    }
    return matched;
  }

  async scopedObservation(
    taskId: TaskId,
    selectedNodeId?: string,
    scopeRef?: string,
    rawProjectKey?: string,
    mode?: RuntimeMode,
    agentSelection?: DecodedTaskAgentActivitySelectionQuery,
  ): Promise<PipelineObservationProjection> {
    const resolved = await this.resolveTaskReadScope(taskId, rawProjectKey, mode);
    if (resolved.kind === 'bound') {
      const task = this.coordinatorOrQueuedTaskSnapshot(taskId);
      const debugContext = await this.buildObservationDebugContextForTask(task);
      const projection = projectObservationBoundary(
        task,
        selectedNodeId,
        scopeRef,
        this.requirementAdmissions.get(taskId.value),
        await this.authoritativePublicOutputForTask(taskId),
        debugContext,
      );
      const rawActivity = await this.taskAgentActivityFor(resolved.source, resolved.mode, taskId, agentSelection);
      const agentActivity = this.normalizeScopedObservationAgentActivity(task, rawActivity);
      return {
        ...projection,
        agentDebugInspections: this.narrowObservationAgentDebugInspections(projection, agentActivity),
        agentActivity,
      };
    }
    const debugContext = await this.buildObservationDebugContextForTask(resolved.entry.snapshot);
    const projection = projectObservationBoundary(
      resolved.entry.snapshot,
      selectedNodeId,
      scopeRef,
      resolved.admissions.get(taskId.value),
      toPublicOutputProjection(resolved.entry.snapshot.publicOutput),
      debugContext,
    );
    const rawActivity = await this.taskAgentActivityFor(resolved.source, resolved.mode, taskId, agentSelection);
    const agentActivity = this.normalizeScopedObservationAgentActivity(resolved.entry.snapshot, rawActivity);
    return {
      ...projection,
      agentDebugInspections: this.narrowObservationAgentDebugInspections(projection, agentActivity),
      agentActivity,
    };
  }

  async executeExplicitDecision(decision: InteractionDecision): Promise<readonly unknown[]> {
    if (this.explicitBrainRuntime === undefined) {
      throw new UiRuntimeApiError(
        'explicit-brain.runtime-unavailable',
        'humanagent.runtime.explicit-brain',
        'explicit brain operational tools are not connected to a workspace runtime',
        'start the UI runtime with a project workspace binding',
        503,
      );
    }
    try {
      return await this.explicitBrainRuntime.execute(decision);
    } catch (error) {
      throw apiError(error);
    }
  }

  memoryContextReceipt(operationId: OperationId): MemoryContextReceipt {
    const context = this.memoryContexts.get(operationId.value);
    if (!context) {
      throw new UiRuntimeApiError(
        'memory-binding-missing',
        'memory-coordinator',
        `memory context is missing for operation: ${operationId.value}`,
        'start an execution before requesting memory context',
        404,
      );
    }
    const currentEpoch = this.coordinator.taskSnapshot(context.receipt.taskId).executionEpoch;
    if (currentEpoch !== undefined && currentEpoch !== context.executionEpoch) {
      throw new UiRuntimeApiError(
        'memory-binding-mismatch',
        'memory-coordinator',
        `memory context execution epoch ${context.executionEpoch} is stale for task ${context.receipt.taskId.value}`,
        'use the latest execution memory context',
        409,
      );
    }
    return context.receipt;
  }

  memoryContextStatus(operationId: OperationId): {
    readonly httpStatus: 200 | 202;
    readonly body: MemoryContextReceipt | MemoryContextPending;
  } {
    const receipt = this.memoryContexts.get(operationId.value);
    if (receipt) return { httpStatus: 200, body: this.memoryContextReceipt(operationId) };
    let task: RuntimeTaskSnapshot;
    try {
      task = this.coordinator.taskSnapshot(this.coordinator.operationTask(operationId));
    } catch {
      throw new UiRuntimeApiError(
        'memory-binding-missing',
        'memory-coordinator',
        `memory context is missing for operation: ${operationId.value}`,
        'start an execution before requesting memory context',
        404,
      );
    }
    let terminal: RuntimeTaskSnapshot['events'][number] | undefined;
    for (let index = task.events.length - 1; index >= 0; index -= 1) {
      const event = task.events[index]!;
      if (event.operationId === operationId.value && event.terminalPhase === 'final') {
        terminal = event;
        break;
      }
    }
    if (terminal && (terminal.state === 'failed' || terminal.state === 'blocked')) {
      throw new UiRuntimeApiError(
        terminal.state === 'blocked' ? 'memory-context-blocked' : 'memory-context-failed',
        terminal.ownerId ?? RUNTIME_OWNER,
        terminal.summary,
        terminal.nextAction ?? 'inspect the execution failure',
        terminal.state === 'blocked' ? 409 : 500,
        terminal.evidenceRefs,
      );
    }
    if (terminal) {
      throw new UiRuntimeApiError(
        'memory-context-unavailable',
        'memory-coordinator',
        `memory context is unavailable for terminal operation: ${operationId.value}`,
        'start a new execution and request its memory context',
        409,
      );
    }
    return {
      httpStatus: 202,
      body: {
        state: 'pending',
        operationId: operationId.value,
        ownerId: 'memory-coordinator',
        nextAction: 'wait for the execution memory binding to complete',
      },
    };
  }

  /**
   * Task-scoped tool output read. The descriptor is looked up through the
   * (taskId, operationId, executionEpoch, seq) event identity — never through a
   * bare callId — and the report is re-verified against its sha256 digest before
   * it is returned. The response carries only the report body, never artifact
   * file paths on the host.
   */
  async toolOutput(taskId: TaskId, operationId: OperationId, executionEpoch: number, seq: number,
    scope?: { readonly projectKey: string; readonly mode: RuntimeMode; readonly roleId?: string; readonly configuredAgentId?: string },
  ): Promise<unknown> {
    const resolved = await this.resolveTaskReadScope(taskId, scope?.projectKey, scope?.mode);
    const task = resolved.kind === 'bound' ? this.coordinatorOrQueuedTaskSnapshot(taskId) : resolved.entry.snapshot;
    const parentEvent = task.events.find((candidate) => (
      candidate.operationId === operationId.value
      && candidate.executionEpoch === executionEpoch
      && candidate.seq === seq
    ));
    let childSelection: ProductTaskToolEvent | undefined;
    let event: RuntimeTaskEvent | undefined = parentEvent;
    if (event === undefined && resolved.kind === 'bound') {
      const source = resolved.source;
      const projectKey = scope?.projectKey ?? source?.projectKey;
      const mode = scope?.mode ?? resolved.mode;
      if (projectKey !== undefined && (mode === 'fake' || mode === 'rcc')) {
        const selection = this.productSelectionForRequest({ projectKey, mode, taskId: taskId.value });
        const childEvents = await this.productChildToolEvents(selection);
        const childMatches = childEvents.filter((candidate) => candidate.operationId === operationId.value
          && candidate.executionEpoch === executionEpoch
          && candidate.seq === seq);
        if (childMatches.length > 1) {
          throw new UiRuntimeApiError('tool-output.binding-ambiguous', RUNTIME_OWNER,
            'the selected child event has more than one committed child binding',
            'repair the authoritative child invocation and binding records', 409);
        }
        const child = childMatches[0];
        if (child !== undefined) {
          childSelection = child;
          if (scope?.configuredAgentId !== undefined) {
            throw new UiRuntimeApiError('tool-output.binding-unavailable', RUNTIME_OWNER,
              'a child tool event has no unique recorded member allocation',
              'restore the authoritative member allocation before selecting this member', 409);
          }
          if (scope?.roleId !== undefined && child.execution?.role !== scope.roleId) {
            throw new UiRuntimeApiError('tool-output.scope-mismatch', RUNTIME_OWNER,
              'the selected child event is outside the requested role',
              'select a child event in the requested role scope', 404);
          }
          event = {
            eventId: child.eventId,
            seq: child.seq,
            // The public child projection omits time when the accepted fact
            // carries none. This internal copy is never returned; it only
            // satisfies descriptor validation, which does not consume time.
            occurredAt: child.occurredAt ?? '',
            taskId: child.scope.taskId,
            operationId: child.operationId,
            executionEpoch: child.executionEpoch,
            kind: child.kind as RuntimeTaskEvent['kind'],
            state: child.state,
            summary: child.summary,
            evidenceRefs: child.evidenceRefs,
            ...(child.turnId === undefined ? {} : { turnId: child.turnId }),
            ...(child.requestId === undefined ? {} : { requestId: child.requestId }),
            ...(child.parentRequestId === undefined ? {} : { parentRequestId: child.parentRequestId }),
            ...(child.callId === undefined ? {} : { callId: child.callId }),
            ...(child.toolId === undefined ? {} : { toolId: child.toolId }),
            ...(child.arguments === undefined ? {} : { arguments: child.arguments }),
            ...(child.status === undefined ? {} : { status: child.status }),
            ...(child.error === undefined ? {} : { error: child.error as RuntimeTaskEvent['error'] }),
            ...(child.outputRef === undefined ? {} : { outputRef: child.outputRef }),
            ...(child.outputDigest === undefined ? {} : { outputDigest: child.outputDigest }),
            ...(child.executionFact === undefined ? {} : { executionFact: child.executionFact }),
          };
        }
      }
    }
    if (event === undefined) {
      throw new UiRuntimeApiError(
        'tool-output.event-not-found',
        RUNTIME_OWNER,
        `no event ${seq} on operation ${operationId.value} for task ${taskId.value}`,
        'select a recorded tool result event',
        404,
      );
    }
    if ((scope?.roleId !== undefined || scope?.configuredAgentId !== undefined) && childSelection === undefined) {
      const journal = resolved.kind === 'bound' ? this.options.journal?.replay()
        : readUiRuntimeTaskJournal(resolved.source.checkpointsRoot, resolved.mode).records;
      const allocations = (journal ?? []).flatMap(record => record.kind === 'operation.prepared'
        && record.allocation.taskId.value === taskId.value
        && record.allocation.operationId.value === operationId.value
        && record.allocation.executionEpoch === executionEpoch ? [record.allocation] : []);
      const allocation = allocations.length === 1 ? allocations[0] : undefined;
      if (allocation === undefined || (scope.roleId !== undefined && allocation.role === undefined)
        || (scope.configuredAgentId !== undefined && allocation.configuredAgentId === undefined)) {
        throw new UiRuntimeApiError('tool-output.binding-unavailable', RUNTIME_OWNER,
          'the selected event has no unique recorded role/member allocation', 'select an event with a recorded execution allocation', 409);
      }
      if ((scope.roleId !== undefined && allocation.role !== scope.roleId)
        || (scope.configuredAgentId !== undefined && allocation.configuredAgentId !== scope.configuredAgentId)) {
        throw new UiRuntimeApiError('tool-output.scope-mismatch', RUNTIME_OWNER,
          'the selected event is outside the requested role/member', 'select an event in the requested role/member scope', 404);
      }
    }
    if (resolved.kind !== 'bound') {
      throw new UiRuntimeApiError('tool-output.reader-unavailable', RUNTIME_OWNER,
        'no tool report store is bound for the selected project and mode', 'read through an instance bound to this project and mode', 501);
    }
    if (event.toolId === undefined || event.status !== 'succeeded' || event.outputRef === undefined || event.outputDigest === undefined) {
      throw new UiRuntimeApiError(
        'tool-output.not-available',
        RUNTIME_OWNER,
        'the event is not a succeeded tool result with an immutable output descriptor',
        'select a succeeded file.search result event',
        409,
      );
    }
    try {
      validatePersistedToolExecutionFact(event, { taskId, operationId, executionEpoch });
    } catch (error) {
      throw new UiRuntimeApiError(
        'tool-output.fact-integrity',
        RUNTIME_OWNER,
        error instanceof Error ? error.message : 'the persisted tool execution fact is not related to the selected event',
        'repair or discard the UI runtime journal before restarting',
        409,
        undefined,
        error,
      );
    }
    const outputStore = childSelection === undefined ? this.options.toolOutputStore : this.options.childToolOutputStore;
    if (outputStore === undefined) {
      throw new UiRuntimeApiError(
        'tool-output.reader-unavailable',
        RUNTIME_OWNER,
        'the tool output report store is not bound',
        'restart the runtime with the provider tool report store',
        501,
      );
    }
    let report: unknown;
    try {
      report = await outputStore.readReport({
        outputRef: event.outputRef,
        outputDigest: event.outputDigest,
      });
    } catch (error) {
      throw new UiRuntimeApiError(
        'tool-output.report-missing-or-changed',
        RUNTIME_OWNER,
        error instanceof Error ? error.message : 'the tool output report could not be verified against its digest',
        'inspect the report store for the descriptor',
        409,
      );
    }
    if (event.toolId === RESPONSES_FILE_SEARCH_TOOL.toolId && event.executionFact !== undefined) {
      try {
        validateCodeSearchReport(report);
      } catch (error) {
        throw new UiRuntimeApiError(
          'tool-output.report-unqualified',
          RUNTIME_OWNER,
          error instanceof Error ? error.message : 'the file.search report is not qualified',
          'inspect the persisted file.search report contract',
          409,
          undefined,
          error,
        );
      }
    }
    return report;
  }

  /** Read one provider evidence asset through its recorded task event identity. */
  async taskProviderEvidence(
    taskId: TaskId,
    input: { readonly projectKey: string; readonly mode: RuntimeMode; readonly operationId: OperationId; readonly executionEpoch: number; readonly seq: number; readonly evidenceId: string },
  ): Promise<RuntimeReadResult<{
    readonly surface: 'runtime-provider-evidence';
    readonly scope: Extract<RuntimeReadScope, { readonly kind: 'task' }>;
    readonly origin: { readonly operationId: string; readonly executionEpoch: number; readonly seq: number; readonly eventId: string; readonly kind: string; readonly requestId?: string; readonly parentRequestId?: string; readonly turnId?: string };
    readonly evidenceRef: EvidenceRef;
    readonly content: unknown;
  }>> {
    const source = await this.findProjectSource(input.projectKey);
    if (source === undefined) return { ok: false, failure: unknownProjectFailure(input.projectKey) };
    const read = readUiRuntimeTaskJournal(source.checkpointsRoot, input.mode);
    if (read.failure !== undefined) return { ok: false, failure: read.failure };
    const record = read.records.find((candidate) => candidate.kind === 'operation.event'
      && candidate.operationId.value === input.operationId.value
      && candidate.event.executionEpoch === input.executionEpoch
      && candidate.event.seq === input.seq
      && journalRecordTaskId(candidate) === taskId.value);
    if (record === undefined || record.kind !== 'operation.event') {
      return { ok: false, failure: { code: 'provider-evidence.event-not-found', ownerId: APP_OWNER, message: 'the provider evidence event is not in the selected task scope', nextAction: 'select a recorded provider event from this task' } };
    }
    const evidence = record.event.evidenceRefs.find((ref) => ref.evidenceId.value === input.evidenceId);
    if (evidence === undefined || evidence.kind !== 'external') {
      return { ok: false, failure: { code: 'provider-evidence.not-found', ownerId: APP_OWNER, message: 'the selected evidence is not attached to this task event', nextAction: 'select an evidence reference shown by the event' } };
    }
    try {
      const bytes = await filesystemProviderEvidenceSink(new ImmutableAssetStore(join(source.projectRoot, 'artifacts', 'ui-provider-evidence'))).read(evidence);
      const text = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
      let content: unknown = text;
      try { content = JSON.parse(text); } catch { /* provider payload may be plain text */ }
      return { ok: true, value: {
        surface: 'runtime-provider-evidence',
        scope: { kind: 'task', projectKey: input.projectKey, mode: input.mode, taskId },
        origin: { operationId: input.operationId.value, executionEpoch: input.executionEpoch, seq: input.seq, eventId: record.event.eventId, kind: record.event.kind, ...(record.event.requestId === undefined ? {} : { requestId: record.event.requestId }), ...(record.event.parentRequestId === undefined ? {} : { parentRequestId: record.event.parentRequestId }), ...(record.event.turnId === undefined ? {} : { turnId: record.event.turnId }) },
        evidenceRef: evidence,
        content,
      } };
    } catch (error) {
      return { ok: false, failure: { code: 'provider-evidence.unavailable', ownerId: APP_OWNER, message: error instanceof Error ? error.message : 'provider evidence could not be read', nextAction: 'repair or restore the committed provider evidence asset' } };
    }
  }

  /** Resolve one no-Task request through its committed interaction turn and raw evidence. */
  async interactionProviderRequest(
    input: { readonly projectKey: string; readonly mode: RuntimeMode; readonly interactionId: string; readonly inputRevision: number; readonly turnId: string; readonly executionEpoch: number; readonly requestId: string; evidenceId?: string },
  ): Promise<RuntimeReadResult<InteractionProviderRequestReadValue>> {
    if (input.executionEpoch < 1 || !Number.isSafeInteger(input.executionEpoch) || input.inputRevision < 1 || !Number.isSafeInteger(input.inputRevision)) {
      return { ok: false, failure: { code: 'interaction-request.identity-invalid', ownerId: APP_OWNER, message: 'interaction revision and execution epoch must be positive integers', nextAction: 'select an exact recorded interaction request' } };
    }
    let bound: Awaited<ReturnType<UiRuntimeService['interactionParentReadSource']>>;
    try {
      bound = await this.interactionParentReadSource(input);
    } catch (error) {
      if (error instanceof UiRuntimeApiError && error.code === 'project.unknown') {
        return { ok: false, failure: unknownProjectFailure(input.projectKey) };
      }
      throw error;
    }
    const { controlJournal, journal } = bound;
    const source = bound.source;
    if (source === undefined) return { ok: false, failure: unknownProjectFailure(input.projectKey) };
    const opened = await journal.readScopeOpenedTurns({ organId: this.options.organId, interactionScopeId: `runtime:${input.projectKey}` });
    const turnEntry = opened.find(({ fact }) => fact.turn.interactionId === input.interactionId
      && fact.turn.inputRevision === input.inputRevision && fact.turn.turnId === input.turnId);
    const turn = turnEntry?.fact.turn;
    if (turn === undefined) return { ok: false, failure: { code: 'interaction-request.turn-not-found', ownerId: APP_OWNER, message: 'the interaction turn is not present in the selected project revision', nextAction: 'select a recorded interaction turn' } };
    const snapshot = await journal.readTurnSnapshot(turn);
    const committedRequests = snapshot.requests.filter(({ fact }) => fact.request.requestId === input.requestId
      && fact.phase !== 'dispatching');
    const request = committedRequests.at(-1);
    if (request !== undefined && request.execution.executionEpoch !== input.executionEpoch) {
      return { ok: false, failure: { code: 'interaction-request.epoch-mismatch', ownerId: APP_OWNER, message: 'the selected request belongs to a different execution epoch', nextAction: 'select the execution epoch recorded for this request' } };
    }
    if (request === undefined || !snapshot.turnInput) {
      return { ok: false, failure: { code: 'interaction-request.request-not-found', ownerId: APP_OWNER, message: 'the request or execution epoch is not committed for this interaction turn', nextAction: 'select the exact request identity recorded in this turn' } };
    }
    const requestRecords = committedRequests.filter(({ execution }) => execution.executionEpoch === request.execution.executionEpoch);
    const selectedEvidence = (ref: EvidenceRef): boolean => input.evidenceId === undefined || ref.evidenceId.value === input.evidenceId;
    const wireRefs = requestRecords.flatMap(({ fact }) => fact.evidenceRefs ?? []).filter(selectedEvidence);
    const evidenceRefs = wireRefs;
    if (evidenceRefs.length === 0) return { ok: false, failure: { code: 'interaction-request.evidence-not-found', ownerId: APP_OWNER, message: input.evidenceId === undefined ? 'the exact request has no accepted wire evidence' : 'the selected evidence is not attached to this exact interaction request', nextAction: input.evidenceId === undefined ? 'select a request with committed provider evidence' : 'select an evidence reference shown by the exact request' } };
    try {
      const sink = filesystemProviderEvidenceSink(new ImmutableAssetStore(join(source.projectRoot, 'artifacts', 'ui-provider-evidence')));
      const wireContent = await Promise.all(wireRefs.map(async (ref) => {
        assertSameScope(request.fact.scope, ref.scope);
        const bytes = await sink.read(ref);
        const text = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
        try { return JSON.parse(text); } catch { return text; }
      }));
      return { ok: true, value: {
        surface: 'runtime-interaction-provider-request',
        scope: { kind: 'interaction', projectKey: input.projectKey, mode: input.mode, interactionId: input.interactionId, inputRevision: input.inputRevision },
        origin: { turnId: request.fact.request.turnId, executionEpoch: request.execution.executionEpoch, requestId: request.fact.request.requestId, ...(request.fact.parentRequestId === undefined ? {} : { parentRequestId: request.fact.parentRequestId }) },
        evidenceRefs,
        content: wireContent,
      } };
    } catch (error) {
      return { ok: false, failure: { code: 'interaction-request.evidence-unavailable', ownerId: APP_OWNER, message: error instanceof Error ? error.message : 'interaction request evidence could not be read', nextAction: 'restore the referenced immutable provider evidence asset' } };
    }
  }

  private async interactionParentReadSource(input: {
    readonly projectKey: string;
    readonly mode: RuntimeMode;
  }): Promise<{
    readonly source: NonNullable<ReturnType<UiRuntimeService['boundProjectSource']>>;
    readonly controlJournal?: JsonlOrganJournal;
    readonly journal: InteractionParentTurnRawJournalPort & InteractionParentOpenedTurnScopeReadPort;
  }> {
    const source = this.isBoundScope(input.projectKey, input.mode)
      ? this.boundProjectSource()
      : await this.findProjectSource(input.projectKey);
    if (source === undefined) throw new UiRuntimeApiError(
      'project.unknown',
      APP_OWNER,
      `project ${input.projectKey} is not declared in the control root`,
      'select a declared project',
      404,
    );
    const journalPath = uiRuntimeControlJournalPath(uiRuntimeModeRoot(source.checkpointsRoot, input.mode));
    const boundJournal = this.isBoundScope(input.projectKey, input.mode) ? this.options.interactionParentJournal : undefined;
    const controlJournal = boundJournal === undefined ? new JsonlOrganJournal(journalPath) : undefined;
    return {
      source,
      controlJournal,
      journal: boundJournal ?? new JsonlInteractionParentTurnJournal(controlJournal!),
    };
  }

  private async latestInteractionProviderRequest(input: {
    readonly projectKey: string;
    readonly mode: RuntimeMode;
    readonly interactionId: string;
  }): Promise<RuntimeReadResult<InteractionProviderRequestReadValue>> {
    let bound: Awaited<ReturnType<UiRuntimeService['interactionParentReadSource']>>;
    try {
      bound = await this.interactionParentReadSource(input);
    } catch (error) {
      if (error instanceof UiRuntimeApiError && error.code === 'project.unknown') {
        return { ok: false, failure: unknownProjectFailure(input.projectKey) };
      }
      throw error;
    }
    const opened = await bound.journal.readScopeOpenedTurns({
      organId: this.options.organId,
      interactionScopeId: `runtime:${input.projectKey}`,
    });
    let selected: {
      readonly turn: Parameters<InteractionParentTurnRawJournalPort['readTurnSnapshot']>[0];
      readonly request: InteractionParentCommittedRequest;
    } | undefined;
    for (const committed of opened.filter(({ fact }) => fact.turn.interactionId === input.interactionId)) {
      const snapshot = await bound.journal.readTurnSnapshot(committed.fact.turn);
      for (const request of snapshot.requests) {
        if (request.fact.phase !== 'dispatched' || request.fact.evidenceRefs === undefined || request.fact.evidenceRefs.length === 0) continue;
        selected = { turn: committed.fact.turn, request };
      }
    }
    if (selected === undefined) {
      return { ok: false, failure: { code: 'interaction-request.request-not-found', ownerId: APP_OWNER, message: 'the selected session has no committed request evidence', nextAction: 'send a model request for this session before reading debug context' } };
    }
    const request = selected.request;
    return this.interactionProviderRequest({
      projectKey: input.projectKey,
      mode: input.mode,
      interactionId: input.interactionId,
      inputRevision: selected.turn.inputRevision,
      turnId: selected.turn.turnId,
      executionEpoch: request.execution.executionEpoch,
      requestId: request.fact.request.requestId,
    });
  }

  private now(): Date {
    return this.options.now?.() ?? new Date();
  }

  private memoryActor(): MemoryActorContext {
    const configuredRole = this.memory.roleId;
    const roleId: MemoryActorContext['roleId'] = configuredRole === 'review'
      || configuredRole === 'orchestration'
      || configuredRole === 'memory'
      || configuredRole === 'system'
      ? configuredRole
      : 'interaction';
    const permissions: MemoryActorContext['permissions'] = roleId === 'review'
      ? ['memory.read', 'memory.review']
      : ['memory.read'];
    return {
      actorId: 'ui-memory-interaction',
      roleId,
      permissions,
      projectKey: this.memory.projectKey,
    };
  }

  async memorySummary(input: {
    readonly namespace?: MemoryNamespace;
    readonly query?: string;
    readonly limit?: number;
  } = {}) {
    try {
      const reviewState = await this.memory.reviewState?.();
      const boundaryMessages = [
        ...(reviewState?.boundaryAttentions ?? [])
          .filter((attention) => attention.state !== 'resolved')
          .map((attention) => `${attention.message}; ${attention.nextAction?.ref ?? 'review the canonical task Journal'}`),
        ...(reviewState?.boundaryError === undefined ? [] : [
          `Memory diagnostic was not persisted/read: ${reviewState.boundaryError.code}: ${reviewState.boundaryError.message}; ${reviewState.boundaryError.nextAction}`,
        ]),
      ];
      const boundaryDetail = boundaryMessages.join('\n');
      const namespace = input.namespace ?? 'project';
      const query = input.query?.trim();
      const view = query
        ? await this.memoryInteraction.query({
            actor: this.memoryActor(),
            projectKey: this.memory.projectKey,
            namespace,
            query,
            limit: input.limit ?? 20,
          })
        : {
            handle: await this.memoryInteraction.open({
              actor: this.memoryActor(),
              projectKey: this.memory.projectKey,
              namespace,
            }),
            entries: [],
            indexVersion: this.memory.backend.indexVersion,
            omitted: [],
          };
      return projectMemoryInteraction({
        source: {
          state: boundaryMessages.length > 0 ? 'degraded' : 'ready',
          label: 'Memory Interaction',
          detail: boundaryDetail || 'typed projection from the deterministic memory backend',
        },
        scope: this.memory.projectKey,
        summary: boundaryDetail || (query
          ? view.entries.length === 0
            ? '当前没有匹配的长期记忆'
            : `当前有 ${view.entries.length} 条匹配记录`
          : '未指定过滤条件'),
        indexState: view.indexVersion ?? this.memory.backend.indexVersion,
        entries: view.entries.map((entry) => ({
          id: entry.memoryId,
          sourceRef: entry.sourceRefs[0] ?? entry.memoryId,
          scope: entry.sourceScopeRef,
          summary: entry.summary,
          digest: entry.sourceDigests[0] ?? '',
          evidenceRefs: [],
        })),
        skillCandidates: (reviewState?.candidates ?? []).map((candidate) => ({
          candidateId: candidate.candidateId,
          pattern: `${candidate.category} · ${candidate.kind}`,
          proposedRule: candidate.summary,
          uniqueness: 'pending-review',
          repeatability: 'observed',
          value: candidate.namespace,
          state: candidate.state,
          evidenceRefs: [],
          namespace: candidate.namespace,
          projectKey: candidate.projectKey,
          taskId: candidate.taskId,
          sourceRefs: candidate.sourceRefs,
          sourceDigests: candidate.sourceDigests,
        })),
        inspectEnabled: true,
        compareEnabled: true,
        analysis: reviewState?.analysis ?? { mode: 'deterministic', state: 'idle' },
        autoUpdate: reviewState?.autoUpdate ?? false,
      });
    } catch (error) {
      throw apiError(error);
    }
  }

  async memoryQuery(input: {
    readonly namespace?: MemoryNamespace;
    readonly query: string;
    readonly limit?: number;
  }): Promise<MemoryView> {
    try {
      return await this.memoryInteraction.query({
        actor: this.memoryActor(),
        projectKey: this.memory.projectKey,
        namespace: input.namespace ?? 'project',
        query: input.query,
        limit: input.limit ?? 20,
      });
    } catch (error) {
      throw apiError(error);
    }
  }

  async memoryInspect(input: {
    readonly sourceRef: string;
    readonly sourceDigest: string;
  }): Promise<MemoryDetailView> {
    try {
      return await this.memoryInteraction.inspect({
        actor: this.memoryActor(),
        sourceRef: input.sourceRef,
        sourceDigest: input.sourceDigest,
      });
    } catch (error) {
      throw apiError(error);
    }
  }

  async memoryCompare(input: {
    readonly leftRef: string;
    readonly rightRef: string;
  }): Promise<MemoryComparisonView> {
    try {
      return await this.memoryInteraction.compare({
        actor: this.memoryActor(),
        leftRef: input.leftRef,
        rightRef: input.rightRef,
      });
    } catch (error) {
      throw apiError(error);
    }
  }

  async reviewSkillCandidate(input: {
    readonly candidateId: string;
    readonly decision: 'approve' | 'reject' | 'defer';
    readonly decisionReason: string;
  }): Promise<MemoryReviewReceipt> {
    try {
      return await this.memoryInteraction.review({
        actor: this.memoryActor(),
        candidateId: input.candidateId,
        decision: input.decision,
        decisionReason: input.decisionReason,
      });
    } catch (error) {
      throw apiError(error);
    }
  }

  async healthProbe(): Promise<OrganHealthProjection> {
    try {
      return this.projectHealth(await this.healthManager.probe());
    } catch (error) {
      throw apiError(error);
    }
  }

  async healthSnapshot(): Promise<OrganHealthProjection> {
    try {
      return this.projectHealth(await this.healthManager.snapshot());
    } catch (error) {
      throw apiError(error);
    }
  }

  private projectHealth(snapshot: OrganHealthSnapshot): OrganHealthProjection {
    let stale = false;
    try {
      assertNotExpired(snapshot.expiresAt, this.now());
    } catch {
      stale = true;
    }
    return {
      surface: 'organ-health',
      organId: snapshot.organId,
      lifecycleState: this.status().state,
      healthState: snapshot.overall,
      checkedAt: snapshot.checkedAt,
      expiresAt: snapshot.expiresAt,
      stale,
      dimensions: snapshot.functions.map((fn) => ({
        dimension: 'readiness',
        status: fn.status,
        evidenceRefs: fn.evidenceRefs,
        measurements: fn.measurements,
      })),
      evidenceRefs: healthEvidenceRefs(snapshot),
    };
  }

  private createMemoryBoundDriver(input: RuntimeExecutionDriverInput): RuntimeExecutionDriver {
    return this.createMemoryBoundDriverForBinding(this.options.binding.bindingId, input);
  }

  /**
   * The native execution factory selects its Provider through the configured
   * `prepareAgentProvider` rather than a Retry-10 binding id, so the legacy
   * per-binding driver cannot serve a configured retry path without bypassing
   * native. Surface that exact gap instead of silently ignoring the declared
   * retry config or falling back to the old driver.
   */
  private nativeRetryBindingSelectionUnavailable(bindingId: string): never {
    throw new RuntimeTaskControlError(
      'execution.retry.native-binding-selection-unavailable',
      'humanagent.app.ui-runtime',
      `the configured native execution factory has no binding-selection entry for retry candidate ${bindingId}`,
      'select the declared retry candidate through the native Provider factory before dispatch',
    );
  }

  private findProviderRetryBinding(bindingId: string): ProviderBinding | undefined {
    return this.options.providerRetryConfig?.config.candidates.find((candidate) => candidate.binding.bindingId === bindingId)?.binding;
  }

  private createMemoryBoundDriverForBinding(bindingId: string, input: RuntimeExecutionDriverInput): RuntimeExecutionDriver {
    const binding = this.findProviderRetryBinding(bindingId) ?? this.options.binding;
    const driver = new ProviderAgentDriver({
      port: this.options.port,
      binding,
      runtimeId: input.runtimeId,
      taskId: input.taskId,
      operationId: input.operationId,
      executionEpoch: input.executionEpoch,
      assignmentId: input.assignmentId,
      scope: input.scope,
      inputRefs: input.inputRefs,
      ownerId: input.ownerId,
      onRequestLifecycle: (event) => this.coordinator.recordProviderRequestIdentity(event),
      ...(this.options.rawEvidence === undefined ? {} : {
        rawEvidence: this.options.rawEvidence,
        registerRequest: (registration: Parameters<RuntimeTaskCoordinator['registerNativeProviderRequest']>[1]) =>
          this.coordinator.registerNativeProviderRequest(input.taskId, registration),
        acceptRawFact: (envelope: import('../../../contracts/src/index.js').RawFactEnvelope) =>
          this.coordinator.acceptNativeProviderRawFact(input.taskId, envelope),
      }),
      ...(this.options.providerTools === undefined ? {} : { tools: this.options.providerTools }),
      ...(this.options.providerToolExecutor === undefined ? {} : { executeTool: this.options.providerToolExecutor }),
      ...(this.options.providerToolRoundLimit === undefined ? {} : { maxToolRounds: this.options.providerToolRoundLimit }),
    });
    return new MemoryBoundExecutionDriver(driver, input, this.memory, this.memoryInjection, (bound) => {
      this.memoryContexts.set(input.operationId.value, bound);
    });
  }

  private createImplicitSubtaskExecutionAgent(): ExecutionAgentPort {
    const activeDrivers = new Map<string, ProviderAgentDriver>();
    const execute = async (input: Parameters<ExecutionAgentPort['execute']>[0]): Promise<WorkResult> => {
        const runtimeId = `implicit-executor-${input.assignment.assignmentId}-${input.attempt}-${input.executionEpoch}`;
        const operationId = id('operation', `implicit-${input.assignment.assignmentId}-${input.attempt}`);
        const scope = { ...input.scope, operationId };
        const nativeTurn = this.options.rawEvidence === undefined ? undefined : await this.coordinator.openNativeChildTurn({
          assignment: input.assignment, scope, runtimeId,
        });
        const driver = new ProviderAgentDriver({
          port: this.options.port,
          binding: this.options.binding,
          runtimeId,
          taskId: input.assignment.taskId,
          operationId,
          executionEpoch: input.executionEpoch,
          assignmentId: input.assignment.assignmentId,
          scope,
          inputRefs: [...input.assignment.targetRefs, input.assignment.objective],
          ownerId: RUNTIME_OWNER,
          onRequestLifecycle: (event) => this.coordinator.recordProviderRequestIdentity(event),
          ...(nativeTurn === undefined ? {} : {
            rawEvidence: this.options.rawEvidence!,
            registerRequest: (registration: Parameters<RuntimeTaskCoordinator['registerNativeProviderRequest']>[1]) =>
              nativeTurn.context.registerProviderRequest(registration),
            acceptRawFact: (envelope: import('../../../contracts/src/index.js').RawFactEnvelope) =>
              nativeTurn.context.acceptRawFact(envelope),
          }),
          ...(this.options.providerTools === undefined ? {} : { tools: this.options.providerTools }),
          ...(this.options.providerToolExecutor === undefined ? {} : { executeTool: this.options.providerToolExecutor }),
          ...(this.options.providerToolRoundLimit === undefined ? {} : { maxToolRounds: this.options.providerToolRoundLimit }),
        });
        activeDrivers.set(input.assignment.assignmentId, driver);
        let started = false;
        const events: Array<AgentEvent & { readonly providerEvent?: ProviderEvent }> = [];
        try {
          await driver.start({
            runtimeId,
            taskId: input.assignment.taskId,
            executionEpoch: input.executionEpoch,
            assignmentId: input.assignment.assignmentId,
            organId: input.scope.organId,
            ...(input.scope.cycleId === undefined ? {} : { cycleId: input.scope.cycleId }),
            operationId,
          });
          started = true;
          await driver.submit({
            taskId: input.assignment.taskId,
            executionEpoch: input.executionEpoch,
            assignmentId: input.assignment.assignmentId,
            payload: { prompt: input.assignment.objective },
          });
          for await (const event of driver.observe({ runtimeId })) {
            events.push(event);
            if (event.terminalState !== undefined) break;
          }
        } catch (error) {
          if (started) {
            try {
              await driver.settle({ runtimeId, executionEpoch: input.executionEpoch });
            } catch (settlementError) {
              throw new Error(
                `implicit executor failed and settlement also failed: ${settlementError instanceof Error ? settlementError.message : String(settlementError)}`,
                { cause: error },
              );
            }
          }
          throw error;
        }
        await driver.settle({ runtimeId, executionEpoch: input.executionEpoch });
        const settlement = driver.settlement();
        if (!settlement) throw new Error('implicit executor did not expose settlement');
        const producedOutput = events
          .filter((event) => event.providerEvent?.kind === 'output' && event.summary !== undefined)
          .map((event) => event.summary ?? '')
          .join('');
        const status: WorkResult['status'] = settlement.state === 'succeeded'
          ? 'succeeded'
          : settlement.state === 'waiting'
            ? 'incomplete'
            : settlement.state === 'blocked'
              ? 'blocked'
              : settlement.state === 'failed' || settlement.state === 'unknown'
                ? 'failed'
                : 'cancelled';
        const nextAction: WorkResult['nextAction'] = status === 'succeeded'
          ? 'review'
          : status === 'incomplete'
            ? 'wait'
            : status === 'blocked' || status === 'failed'
              ? 'attention'
              : 'settle';
        const evidenceRefs = [
          ...events.flatMap((event) => event.evidenceRefs),
          ...settlement.evidenceRefs,
        ];
        const scopedEvidenceRefs = [
          ...new Map(
            evidenceRefs.map((ref) => [ref.evidenceId.value, { ...ref, scope: { ...input.scope } }]),
          ).values(),
        ];
        const outputRefs = input.assignment.expectedOutputRefs.length > 0
          ? [...input.assignment.expectedOutputRefs]
          : [...input.assignment.targetRefs];
        const producedPaths = producedArtifactPaths(events);
        const producedFiles = this.options.workspaceRoot === undefined || producedPaths.length === 0
          ? []
          : await readProducedArtifacts(this.options.workspaceRoot, producedPaths);
        const artifactBody = producedArtifactBody(producedOutput, producedFiles);
        return {
          taskId: input.assignment.taskId,
          pipelineNodeId: input.assignment.pipelineNodeId,
          agentId: input.agentId,
          assignmentId: input.assignment.assignmentId,
          attempt: input.assignment.attempt,
          executionEpoch: input.executionEpoch,
          inputRevision: input.assignment.inputRevision,
          producedArtifactRefs: outputRefs,
          producedArtifactBodies: outputRefs.map(() => artifactBody),
          status,
          summary: producedOutput.trim() === ''
            ? `implicit executor ${input.agentId} ${status}`
            : `implicit executor ${input.agentId} ${status}: ${producedOutput.trim()}`,
          outputRefs,
          evidenceRefs: scopedEvidenceRefs,
          nextAction,
          ...(status === 'incomplete'
            ? { conditionRef: settlement.nextAction?.ref ?? `operation://${operationId.value}/waiting` }
            : {}),
          ...(status === 'failed'
            ? { failureRef: settlement.nextAction?.ref ?? `operation://${operationId.value}/failed` }
            : {}),
        };
    };
    return {
      roleId: 'ui-runtime-implicit-executor',
      createInstance: (create) => ({ incarnation: create.incarnation, execute, dispose: async () => {} }),
      execute,
    };
  }

  status(): RuntimeStatusProjection {
    const providerState = this.options.providerState;
    const runtimeState = !this.connected
      ? 'disconnected'
      : providerState === 'ready'
        ? 'ready'
        : providerState === 'degraded'
          ? 'degraded'
          : providerState === 'unknown'
            ? 'unknown'
            : 'unavailable';
    return projectRuntimeStatus({
      mode: this.mode,
      state: runtimeState,
      connected: this.connected,
      providerState,
      providerError: this.options.providerError,
      detail: this.mode === 'fake' ? '固定 replay，不访问 RCC' : '真实 RCC 4444 Provider 执行',
      modes: [
        { mode: 'fake', enabled: true, state: 'ready', detail: '固定 replay' },
        { mode: 'rcc', enabled: true, state: this.mode === 'rcc' ? runtimeState : 'ready', detail: 'RCC 4444' },
        { mode: 'dsh', enabled: false, state: 'disabled', detail: 'DSH 接入完成后开放' },
      ],
      implicitScheduling: this.implicitSchedulingProjection() ?? this.queuedRequirementProjection(),
      ...(this.options.projectKey === undefined ? {} : { projectKey: this.options.projectKey }),
    });
  }

  createTask(input: { readonly title?: string; readonly directive?: string; readonly boardOwner?: RuntimeTaskBoardOwner; readonly taskKind?: 'work' | 'inspection' }): RuntimeTaskSnapshotInput {
    return toRuntimeTaskSnapshotInput(this.coordinator.createTask(input));
  }

  taskBoard(owner: RuntimeTaskBoardOwner): RuntimeTaskBoard {
    const board = this.coordinator.taskBoard(owner);
    const queued = this.queuedTaskSnapshots()
      .map((task) => this.queuedRuntimeTaskSnapshot(task.taskId))
      .filter((task): task is RuntimeTaskSnapshot => task?.boardOwner !== undefined && this.sameBoardOwner(task.boardOwner, owner))
      .map((task) => ({ task: task!, owner: task.boardOwner! }));
    return { ...board, current: [...board.current, ...queued] };
  }

  reassignTask(taskId: TaskId, owner: RuntimeTaskBoardOwner): RuntimeTaskSnapshotInput {
    return toRuntimeTaskSnapshotInput(this.coordinator.reassignTask(taskId, owner));
  }

  /**
   * Create the Task of the public new-task entry together with its confirmed
   * Task identity.
   *
   * The closed-turn Planner reads exactly this owner before it may publish the
   * first whole-task plan, so a Task created without it can close its turn and
   * still never reach a terminal state. Submitting the new-task entry is the
   * user's confirmation for the new Task, so the create binds the committed
   * create input at its directive revision as the actual confirmed source. The
   * source values come from the Task this call just committed, never from a
   * request body, so an entry can only describe the exact Task it created. The
   * create is refused before any Task exists when the identity owner is absent,
   * because such a Task could never align a closed turn.
   */
  async createTaskWithConfirmedIdentity(
    input: { readonly title?: string; readonly directive?: string },
  ): Promise<RuntimeTaskSnapshotInput> {
    const taskIdentity = this.options.taskIdentity;
    if (taskIdentity === undefined) {
      throw new UiRuntimeApiError(
        'task-identity.owner-missing',
        APP_OWNER,
        'the new-task entry cannot create a Task without the Task identity owner',
        'assemble the Task identity consumer over the runtime control journal',
        500,
      );
    }
    const created = this.coordinator.createTask(input);
    await taskIdentity.establish({
      scope: { organId: this.options.organId, taskId: created.taskId },
      source: directTaskCreateIdentitySource({
        taskId: created.taskId.value,
        title: created.title,
        directive: created.directive,
        directiveRevision: created.directiveRevision,
      }),
    });
    return toRuntimeTaskSnapshotInput(created);
  }

  updateTask(taskId: TaskId, input: { readonly title?: string; readonly directive?: string }): RuntimeTaskSnapshotInput {
    try {
      return toRuntimeTaskSnapshotInput(this.coordinator.updateTask(taskId, input));
    } catch (error) {
      throw apiError(error);
    }
  }

  async deleteTask(taskId: TaskId): Promise<{ readonly taskId: string; readonly deleted: true }> {
    // Resolve the durable plan link before the delete removes the task record.
    const snapshot = await this.executionPlanSnapshotForTask(taskId);
    let deleted: { readonly taskId: string; readonly deleted: true };
    try {
      deleted = { taskId: this.coordinator.deleteTask(taskId).taskId.value, deleted: true };
    } catch (error) {
      throw apiError(error);
    }
    if (snapshot !== undefined) await this.cancelOrphanedExecutionPlan(taskId, snapshot);
    return deleted;
  }

  diagnoseTask(taskId: TaskId): RuntimeTaskDiagnosis {
    try {
      return this.coordinator.diagnoseTask(taskId);
    } catch (error) {
      throw apiError(error);
    }
  }

  async resolveTaskBlocker(
    taskId: TaskId,
    options?: {
      readonly resolution?: string;
    },
  ): Promise<RuntimeTaskResolveBlockerResult> {
    const preDiagnosis = this.diagnoseTask(taskId);
    const planSnapshot = preDiagnosis.blockerCategory === 'review-gate-waiting'
      || preDiagnosis.blockerCategory === 'orchestration-blocked'
      ? await this.executionPlanSnapshotForTask(taskId)
      : undefined;
    let resolved: RuntimeTaskResolveBlockerResult;
    try {
      resolved = await this.coordinator.resolveTaskBlocker(taskId, options);
    } catch (error) {
      throw apiError(error);
    }
    if (resolved.resolved && planSnapshot !== undefined) {
      await this.cancelOrphanedExecutionPlan(taskId, planSnapshot);
    }
    return resolved;
  }

  async closeTask(
    taskId: TaskId,
    input: {
      readonly outcome: TaskCloseOutcome;
      readonly reason: string;
    },
  ): Promise<RuntimeTaskCloseResult> {
    const planSnapshot = await this.executionPlanSnapshotForTask(taskId);
    let closed: RuntimeTaskCloseResult;
    try {
      closed = this.coordinator.closeTask(taskId, input);
    } catch (error) {
      throw apiError(error);
    }
    if (planSnapshot !== undefined && (input.outcome === 'cancelled' || input.outcome === 'stopped' || input.outcome === 'failed')) {
      await this.cancelOrphanedExecutionPlan(taskId, planSnapshot);
    }
    return closed;
  }

  async bulkTaskAction(taskIds: readonly TaskId[], action: 'delete' | 'stop'): Promise<{
    readonly action: 'delete' | 'stop';
    readonly results: readonly {
      readonly taskId: string;
      readonly state: 'succeeded' | 'failed';
      readonly error?: { readonly code: string; readonly ownerId: string; readonly message: string; readonly nextAction: string };
    }[];
  }> {
    const results: {
      readonly taskId: string;
      readonly state: 'succeeded' | 'failed';
      readonly error?: { readonly code: string; readonly ownerId: string; readonly message: string; readonly nextAction: string };
    }[] = [];
    for (const taskId of taskIds) {
      try {
        if (action === 'delete') await this.deleteTask(taskId);
        else await this.stop(taskId);
        results.push({ taskId: taskId.value, state: 'succeeded' });
      } catch (error) {
        const projected = apiError(error);
        results.push({
          taskId: taskId.value,
          state: 'failed',
          error: {
            code: projected.code,
            ownerId: projected.ownerId,
            message: projected.message,
            nextAction: projected.nextAction,
          },
        });
      }
    }
    return { action, results };
  }

  executionCapabilities(): RuntimeExecutionCapabilities {
    return this.coordinator.executionCapabilities();
  }

  runtimeComposition(): UiRuntimeServiceOptions['runtimeComposition'] {
    return this.options.runtimeComposition;
  }

  taskAssembly(taskId: TaskId): RuntimeTaskAssembly {
    return this.coordinator.taskAssembly(taskId);
  }

  /** The Runtime-owned active-turn id for a task, once the turn is opened. */
  activeTurnId(taskId: TaskId): string | undefined {
    return this.coordinator.activeTurnId(taskId);
  }

  /**
   * Read-only capture of the Runtime-owned active turn from durable facts. It
   * never dispatches a child or replays a side effect.
   */
  activeTurnCapture(
    taskId: TaskId,
    pauseId: string,
  ): import('../../../contracts/src/index.js').ActiveTurnCaptureBody | undefined {
    return this.coordinator.activeTurnCapture(taskId, pauseId);
  }

  prepareRecoveryCapture(taskId: TaskId, boundaryId: string, childRuntimeId?: string): Promise<import('../../../contracts/src/index.js').PreparedRecoveryCapture> {
    return this.coordinator.prepareRecoveryCapture(taskId, boundaryId, childRuntimeId);
  }

  private withRequirementAdmission(task: RuntimeTaskSnapshot): RuntimeTaskSnapshotInput {
    const admission = this.requirementAdmissions.get(task.taskId.value);
    if (!admission) return toRuntimeTaskSnapshotInput(task);
    const state = task.state === 'created'
      ? 'queued'
      : task.state === 'admitted'
        ? 'admitted'
        : task.state === 'running' || task.state === 'settling'
          ? 'executing'
          : task.state === 'succeeded'
            ? 'completed'
            : task.state === 'blocked' || task.state === 'waiting' || task.state === 'failed'
              ? 'blocked'
              : 'queued';
    return {
      ...toRuntimeTaskSnapshotInput(task),
      requirementQueue: admission.queue,
      requirementAdmission: state,
      requirementAdmissionLabel: `需求${state} · ${admission.queue} 队列`,
    };
  }

  private queuedRequirementProjection(): RuntimeStatusProjection['implicitScheduling'] {
    return this.projectQueuedRequirement(this.queuedPendingRequirements());
  }

  private queuedBacklogProjection(headIssue: UiRuntimeApiError | undefined): RuntimeStatusProjection['implicitScheduling'] {
    const headDraftId = this.implicitConsumerRequirement?.draftId;
    const queued = this.queuedPendingRequirements().filter((candidate) => candidate.draftId !== headDraftId);
    const projection = this.projectQueuedRequirement(queued);
    if (!projection) return undefined;
    const head = this.implicitConsumerRequirement;
    if (!headIssue || !head) return projection;
    return {
      ...projection,
      message: `${projection.message} 前序需求 ${head.requirementId} 状态：${headIssue.code}。`,
    };
  }

  private queuedPendingRequirements(): readonly QueuedRequirementObservation[] {
    const pendingState = this.requirementInbox.exportState();
    const queued: QueuedRequirementObservation[] = [];
    for (const draftId of pendingState.pendingDraftIds) {
      const observation = this.queuedRequirements.get(draftId);
      if (observation) queued.push(observation);
    }
    return queued;
  }

  private projectQueuedRequirement(queued: readonly QueuedRequirementObservation[]): RuntimeStatusProjection['implicitScheduling'] {
    const first = queued[0];
    if (!first) return undefined;
    return {
      state: 'queued',
      code: 'explicit-brain.requirement-queued',
      ownerId: RUNTIME_OWNER,
      message: `已确认需求正在 ${first.queue} 队列等待准入。`,
      nextAction: 'wait for implicit admission to dispatch the queued requirement',
      requirementId: first.requirementId,
      draftId: first.draftId,
      fifoSeq: first.fifoSeq,
    };
  }

  private queuedTaskSnapshots(): readonly RuntimeTaskSnapshotInput[] {
    const coordinatorTaskIds = new Set(this.coordinator.taskSnapshots().map((task) => task.taskId.value));
    return this.queuedPendingRequirements().flatMap((candidate) => {
      const taskId = id('task', `ui-task-implicit-${candidate.draftId}`);
      // Once dispatch materializes the coordinator task under the same stable id,
      // the real task supersedes the synthetic queued row so listTasks has no
      // duplicate and the row link resolves to the coordinator task.
      if (coordinatorTaskIds.has(taskId.value)) return [];
      const envelope = this.requirementInbox.find(candidate.draftId);
      return [{
        taskId,
        title: envelope?.title ?? candidate.normalizedInput,
        state: 'created' as const,
        requirementQueue: candidate.queue,
        requirementAdmission: 'queued' as const,
        requirementAdmissionLabel: `需求排队中 · ${candidate.queue} 队列`,
        currentState: '排队中',
        nextStep: 'wait for implicit admission to dispatch the queued requirement',
        updatedAt: envelope?.confirmedAt ?? this.now().toISOString(),
        input: candidate.normalizedInput,
        output: '',
        currentNode: 'implicit.classify',
        allowedActions: [],
        recentEvents: [],
      }];
    });
  }

  private queuedTaskSnapshot(taskId: TaskId): RuntimeTaskSnapshotInput | undefined {
    return this.queuedTaskSnapshots().find((candidate) => candidate.taskId.value === taskId.value);
  }

  /**
   * A queued requirement has no coordinator task yet, so read surfaces that
   * need the coordinator snapshot shape get an explicit zero-fact projection:
   * the requirement exists, but nothing has been admitted or executed.
   */
  private queuedRuntimeTaskSnapshot(taskId: TaskId): RuntimeTaskSnapshot | undefined {
    const queued = this.queuedTaskSnapshot(taskId);
    if (!queued) return undefined;
    return {
      taskId: queued.taskId,
      title: queued.title,
      directive: queued.input,
      directiveRevision: 1,
      boardOwner: this.defaultBoardOwner(),
      taskKind: 'work',
      state: queued.state,
      currentState: queued.currentState,
      nextStep: queued.nextStep,
      updatedAt: queued.updatedAt,
      input: queued.input,
      output: queued.output,
      currentNode: queued.currentNode,
      orchestrated: false,
      allowedActions: queued.allowedActions,
      recentEvents: [],
      events: [],
    };
  }

  private defaultBoardOwner(): RuntimeTaskBoardOwner {
    return this.options.projectKey === undefined
      ? { scope: 'ceo', actorId: 'Alex' }
      : { scope: 'project', projectId: this.options.projectKey, actorId: 'Jenny' };
  }

  private sameBoardOwner(left: RuntimeTaskBoardOwner, right: RuntimeTaskBoardOwner): boolean {
    return left.scope === right.scope
      && left.actorId === right.actorId
      && (left.scope === 'ceo' || (right.scope === 'project' && left.projectId === right.projectId));
  }

  private coordinatorOrQueuedTaskSnapshot(taskId: TaskId): RuntimeTaskSnapshot {
    try {
      return this.coordinator.taskSnapshot(taskId);
    } catch (error) {
      if (error instanceof RuntimeTaskControlError && error.code === 'task.not.found') {
        const queued = this.queuedRuntimeTaskSnapshot(taskId);
        if (queued) return queued;
      }
      throw error;
    }
  }

  private hasStartedOrQueuedTaskExecution(task: RuntimeTaskSnapshot): boolean {
    if (!hasOwnExecutionOrFailure(task)) return false;
    try {
      this.coordinator.taskSnapshot(task.taskId);
      return this.coordinator.hasStartedTaskExecution(task.taskId);
    } catch {
      return true;
    }
  }

  private async taskSnapshotWithParentExecutionTarget(
    taskId: TaskId,
  ): Promise<{ readonly task: RuntimeTaskSnapshot; readonly executionTaskId?: TaskId }> {
    const parent = this.coordinatorOrQueuedTaskSnapshot(taskId);
    if (this.hasStartedOrQueuedTaskExecution(parent)) return { task: parent, executionTaskId: parent.taskId };
    const taskIdentity = this.options.taskIdentity;
    if (taskIdentity === undefined || this.subscriptionControl === undefined) {
      return { task: parent, executionTaskId: parent.taskId };
    }
    const snapshots = this.coordinator.taskSnapshots();
    const identities = new Map<string, TaskIdentityRecord>();
    await Promise.all(snapshots.map(async (snapshot) => {
      const identity = await taskIdentity.read({ organId: this.options.organId, taskId: snapshot.taskId });
      if (identity !== undefined) identities.set(snapshot.taskId.value, identity);
    }));
    const lineage = executionLineageByChildId(
      snapshots.map((snapshot) => toRuntimeTaskSnapshotInput(snapshot)),
      identities,
      await this.subscriptionControl.list(),
    );
    const children = snapshots.filter((snapshot) =>
      lineage.get(snapshot.taskId.value)?.parentTaskId.value === taskId.value);
    const child = currentChildExecution(children);
    return child === undefined
      ? { task: parent, executionTaskId: parent.taskId }
      : { task: projectParentRuntimeSnapshot(parent, child),
        ...(children.length === 1 ? { executionTaskId: child.taskId } : {}) };
  }

  private async taskSnapshotWithParentExecution(taskId: TaskId): Promise<RuntimeTaskSnapshot> {
    return (await this.taskSnapshotWithParentExecutionTarget(taskId)).task;
  }

  listTasks(): RuntimeTaskListProjection {
    return projectRuntimeTaskList({
      mode: this.mode,
      tasks: this.taskListSnapshots(),
    });
  }

  private taskListSnapshots(): readonly RuntimeTaskSnapshotInput[] {
    return [
      ...this.queuedTaskSnapshots(),
      ...this.coordinator.taskSnapshots().map((task) => this.withRequirementAdmission(task)),
    ];
  }

  /**
   * Public task-list read composition. The synchronous `listTasks` stays free of
   * Journal I/O for internal callers (for example admission counts); the HTTP
   * read boundary composes the exact committed Task identity per row here. A row
   * without a committed identity omits `identitySource`. A failed identity read
   * keeps its typed error instead of degrading into an omitted (matching) row.
   */
  async listTasksWithIdentitySource(): Promise<RuntimeTaskListProjection> {
    return projectRuntimeTaskList({ mode: this.mode, tasks: await this.snapshotsWithIdentitySource() });
  }

  private explicitInteractionTaskRefs(
    interactions: ExplicitIntakeState['interactions'],
    snapshots: readonly RuntimeTaskSnapshotInput[],
  ): ReadonlyMap<string, TaskId> {
    const finalReceipts = this.requirementSubmissions.finalReceipts();
    const taskRefs = new Map<string, TaskId>();
    for (const interaction of interactions) {
      const direct = this.explicitInteractionTaskRef(interaction);
      const revision = interaction.revision;
      const receipts = revision === undefined ? [] : finalReceipts.filter(({ requestIdentity, requirement }) =>
        requestIdentity === 'new-task-create'
        && requirement.draftId === revision.draftId
        && requirement.inputRevision === revision.inputRevision
        && requirement.draftRevisionVersion === revision.revisionVersion
        && requirement.draftRevisionHash === revision.revisionHash
        && interaction.confirmations?.some((confirmation) =>
          confirmation.interactionId === interaction.interactionId
          && confirmation.draftId === requirement.draftId
          && confirmation.draftRevisionVersion === requirement.draftRevisionVersion
          && confirmation.draftRevisionHash === requirement.draftRevisionHash
          && confirmation.confirmationRef === requirement.confirmationRef
          && confirmation.payloadRef === requirement.payloadRef));
      const parents = snapshots.filter((snapshot) => snapshot.executionLineage === undefined
        && receipts.some(({ requirement }) => {
          const source = snapshot.identitySource;
          return source !== undefined
            && source.requirementId === requirement.requirementId
            && source.draftId === requirement.draftId
            && source.inputRevision === requirement.inputRevision
            && source.draftRevisionVersion === requirement.draftRevisionVersion
            && source.draftRevisionHash === requirement.draftRevisionHash
            && source.confirmationRef === requirement.confirmationRef;
        }));
      if (receipts.length > 1 || parents.length > 1) continue;
      const submitted = parents[0]?.taskId;
      // A confirmed new-task submission can retain a matched older task in
      // confirmation.taskRef after draft reorganization. Only its exact
      // committed TaskIdentity establishes the new task's conversation source.
      const taskId = receipts.length === 1 ? submitted : direct;
      if (taskId !== undefined) taskRefs.set(interaction.interactionId, taskId);
    }
    return taskRefs;
  }

  private isInteractionHiddenInFlow(
    interaction: ExplicitIntakeState['interactions'][number],
    taskId: TaskId | undefined,
    snapshots: readonly RuntimeTaskSnapshotInput[],
  ): boolean {
    const linkedTask = taskId === undefined
      ? undefined
      : snapshots.find((snapshot) => snapshot.taskId.value === taskId.value);
    const removable = linkedTask !== undefined
      ? REMOVABLE_TASK_STATES.has(linkedTask.state)
      : REMOVABLE_INTERACTION_STATES.has(interaction.state);
    if (!removable) return false;
    return this.hiddenMainTopicRoundKeys.has(`interaction:${interaction.interactionId}`);
  }

  private isTaskHiddenInFlow(
    taskValueId: string,
    interactions: readonly ExplicitIntakeState['interactions'][number][],
    snapshots: readonly RuntimeTaskSnapshotInput[],
  ): boolean {
    const task = snapshots.find((snapshot) => snapshot.taskId.value === taskValueId);
    if (task !== undefined && !REMOVABLE_TASK_STATES.has(task.state)) return false;
    const taskRefs = this.explicitInteractionTaskRefs(interactions, snapshots);
    const linked = interactions.filter((interaction) => taskRefs.get(interaction.interactionId)?.value === taskValueId);
    if (linked.length === 0) return this.hiddenMainTopicRoundKeys.has(`task:${taskValueId}`);
    return linked.every((interaction) => this.isInteractionHiddenInFlow(interaction, taskRefs.get(interaction.interactionId), snapshots));
  }

  private projectExplicitStepsForMainTopic(
    steps: readonly ExplicitInteractionStep[],
  ): NonNullable<Parameters<typeof projectMainTopic>[0]['interactions'][number]['steps']> {
    const mechanical = new Set(['内置工具已调用', '内置工具已返回', '模型正在思考', '模型正在输出']);
    const firstReasoning = new Set<string>();
    const projected: Array<NonNullable<Parameters<typeof projectMainTopic>[0]['interactions'][number]['steps']>[number]> = [];
    for (const step of steps) {
      if (step.kind === 'response.reasoning') {
        const key = JSON.stringify([step.requestId, step.turnId]);
        if (firstReasoning.has(key)) continue;
        firstReasoning.add(key);
      }
      const rawSummary = typeof step.summary === 'string'
        && (step.unprojected === false || (step.unprojected !== true && (step.kind !== 'response.streaming' && mechanical.has(step.summary) ? false : !mechanical.has(step.summary))))
        ? step.summary
        : '';
      projected.push({
        seq: step.seq,
        kind: step.kind,
        occurredAt: step.occurredAt,
        ...(step.unprojected === undefined ? {} : { unprojected: step.unprojected }),
        ...(step.requestId === undefined ? {} : { requestId: step.requestId }),
        ...(step.turnId === undefined ? {} : { turnId: step.turnId }),
        summary: step.unprojected === true ? '' : rawSummary,
        ...(step.tool === undefined ? {} : { tool: step.tool }),
      });
    }
    return projected;
  }

  private projectTaskEventsForMainTopic(
    rawEvents: readonly RuntimeTaskEvent[],
  ): NonNullable<Parameters<typeof projectMainTopic>[0]['tasks'][number]['events']> {
    const projected: Array<NonNullable<Parameters<typeof projectMainTopic>[0]['tasks'][number]['events']>[number]> = [];
    for (const event of rawEvents) {
      if (!['execution.started', 'execution.terminal', 'execution.retry', 'provider.model',
        'provider.output', 'provider.tool', 'provider.tool-result', 'provider.error'].includes(event.kind)) continue;
      if (event.kind === 'provider.output') {
        const unprojected = event.unprojected === true
          || (event.unprojected === undefined
            && event.summary === '未投影'
            && Array.isArray(event.outputRefs) && event.outputRefs.length > 0);
        const rawText = typeof event.rawText === 'string' && event.rawText.length > 0
          ? event.rawText
          : (typeof event.summary === 'string' ? event.summary : '');
        const text = !unprojected ? rawText : '';
        projected.push({
          eventId: event.eventId, seq: event.seq, occurredAt: event.occurredAt,
          taskId: event.taskId, operationId: event.operationId, executionEpoch: event.executionEpoch,
          kind: event.kind, state: event.state, summary: text,
          ...(unprojected ? { unprojected: true } : {}),
          evidenceRefs: event.evidenceRefs,
          ...(event.requestId === undefined ? {} : { requestId: event.requestId }),
          ...(event.turnId === undefined ? {} : { turnId: event.turnId }),
        });
        continue;
      }
      projected.push({
        eventId: event.eventId, seq: event.seq, occurredAt: event.occurredAt,
        taskId: event.taskId, operationId: event.operationId, executionEpoch: event.executionEpoch,
        kind: event.kind, state: event.state,
        summary: event.kind === 'execution.retry' ? event.summary : '', evidenceRefs: event.evidenceRefs,
        ...(event.requestId === undefined ? {} : { requestId: event.requestId }),
        ...(event.turnId === undefined ? {} : { turnId: event.turnId }),
        ...(event.callId === undefined ? {} : { callId: event.callId }),
        ...(event.toolId === undefined ? {} : { toolId: event.toolId }),
        ...(event.arguments === undefined ? {} : { arguments: event.arguments }),
        ...(event.outputRef === undefined ? {} : { outputRef: event.outputRef }),
        ...(event.outputDigest === undefined ? {} : { outputDigest: event.outputDigest }),
        ...(event.status === undefined ? {} : { status: event.status }),
        ...(event.error === undefined ? {} : { error: event.error }),
        ...(event.attemptNumber === undefined ? {} : { attemptNumber: event.attemptNumber }),
        ...(event.maxAttempts === undefined ? {} : { maxAttempts: event.maxAttempts }),
        ...(event.retryDeadlineAt === undefined ? {} : { retryDeadlineAt: event.retryDeadlineAt }),
        ...(event.retryDelayMs === undefined ? {} : { retryDelayMs: event.retryDelayMs }),
        ...(event.terminalPhase === undefined ? {} : { terminalPhase: event.terminalPhase }),
      });
    }
    return projected;
  }

  /** Rebuild the Jenny conversation from persisted interactions and task facts. */
  async readMainTopic(): Promise<MainTopicProjection> {
    const snapshots = await this.snapshotsWithIdentitySource();
    const coordinatorSnapshots = new Map(this.coordinator.taskSnapshots().map((snapshot) => [snapshot.taskId.value, snapshot]));
    const createdAtByTaskId = new Map<string, string>();
    for (const record of (this.options.journal?.replay() ?? [])) {
      if (record.kind === 'task.created'
        && typeof record.createdAt === 'string'
        && record.createdAt !== '1970-01-01T00:00:00.000Z') {
        createdAtByTaskId.set(record.taskId.value, record.createdAt);
      }
    }
    const interactions = this.explicitIntake.exportState().interactions;
    const taskRefs = this.explicitInteractionTaskRefs(interactions, snapshots);
    const interactionFacts = interactions.map((interaction) => {
      const taskId = taskRefs.get(interaction.interactionId);
      const draft = interaction.draft;
      const changeTarget = draft?.matchedTasks.find((match) => match.relation === 'current')?.taskId.value;
      return {
        interactionId: interaction.interactionId,
        rawInput: interaction.rawInput,
        state: interaction.state,
        steps: this.projectExplicitStepsForMainTopic(interaction.steps),
        ...(interaction.occurredAt === undefined ? {} : { occurredAt: interaction.occurredAt }),
        ...(interaction.reply === undefined ? {} : { reply: interaction.reply }),
        ...(interaction.partial === undefined ? {} : { partial: interaction.partial }),
        ...(interaction.failure === undefined ? {} : {
          failureSummary: interaction.failure.summary,
          failure: {
            code: interaction.failure.code,
            message: interaction.failure.message,
            ...(interaction.failure.occurredAt === undefined ? {} : { occurredAt: interaction.failure.occurredAt }),
            ...(interaction.failure.checkpointRef === undefined ? {} : { checkpointRef: interaction.failure.checkpointRef }),
          },
        }),
        ...(interaction.roundCheckpointRef === undefined ? {} : { roundCheckpointRef: interaction.roundCheckpointRef }),
        ...(interaction.clarifications === undefined ? {} : { clarifications: interaction.clarifications }),
        ...(interaction.draft?.proposal === undefined ? {} : { draftProposal: interaction.draft.proposal }),
        ...(interaction.state === 'awaiting-confirmation' && draft !== undefined ? { draftReview: {
          state: 'awaiting-confirmation' as const, intent: draft.proposedIntent,
          ...(changeTarget === undefined ? {} : { taskId: changeTarget }),
        } } : {}),
        ...(taskId === undefined ? {} : { taskId }),
      };
    });
    const taskFacts = await Promise.all(snapshots.map(async (snapshot) => {
      let execution: RuntimeTaskSnapshot | undefined;
      let controlTaskId: TaskId | undefined;
      let dashboard: ReturnType<typeof projectRuntimeTaskDashboard>;
      let detailReadError: { message: string } | undefined;
      try {
        const resolved = await this.taskSnapshotWithParentExecutionTarget(snapshot.taskId);
        execution = resolved.task;
        controlTaskId = resolved.executionTaskId;
        dashboard = await this.taskDashboardWithPublication(snapshot.taskId, execution);
      } catch (error) {
        dashboard = projectRuntimeTaskDashboard(snapshot, this.mode);
        detailReadError = { message: error instanceof Error ? error.message : String(error) };
      }
      const durable = coordinatorSnapshots.get(snapshot.taskId.value);
      const sources = interactions.filter((interaction) => taskRefs.get(interaction.interactionId)?.value === snapshot.taskId.value);
      const sourceInteraction = sources.length === 1 ? sources[0] : undefined;
      const events = this.projectTaskEventsForMainTopic(detailReadError === undefined ? execution?.events ?? [] : []);
      const rawOperationId = execution?.operationId ?? snapshot.operationId;
      const operationId = controlTaskId !== undefined && typeof rawOperationId === 'string' && rawOperationId.length > 0
        ? id('operation', rawOperationId)
        : undefined;
      const executionEpoch = controlTaskId !== undefined
        ? (execution?.executionEpoch ?? snapshot.executionEpoch)
        : undefined;
      const durableCreatedAt = durable?.createdAt && durable.createdAt !== '1970-01-01T00:00:00.000Z'
        ? durable.createdAt
        : undefined;
      const startedAt = createdAtByTaskId.get(snapshot.taskId.value)
        ?? durableCreatedAt
        ?? durable?.events[0]?.occurredAt
        ?? execution?.events[0]?.occurredAt;
      const checkpoint = dashboard.checkpoint ?? execution?.checkpoint;
      const latestSummary = checkpoint?.summary?.trim()
        || (dashboard.output.trim() ? dashboard.output.trim() : undefined)
        || (dashboard.error?.message ? `${dashboard.stateLabel}：${dashboard.error.message}` : undefined);
      return {
        taskId: snapshot.taskId,
        ...(controlTaskId === undefined ? {} : { controlTaskId }),
        ...(operationId === undefined ? {} : { operationId }),
        ...(executionEpoch === undefined ? {} : { executionEpoch }),
        allowedActions: controlTaskId === undefined ? [] : dashboard.allowedActions,
        ...(snapshot.executionLineage === undefined ? {} : { parentTaskId: snapshot.executionLineage.parentTaskId }),
        title: dashboard.taskTitle,
        state: dashboard.state,
        stateLabel: dashboard.stateLabel,
        currentNode: dashboard.currentNode,
        nextStep: dashboard.nextStep,
        output: dashboard.output,
        updatedAt: snapshot.updatedAt,
        ...(startedAt === undefined ? {} : { startedAt }),
        ...(latestSummary === undefined ? {} : { latestSummary }),
        ...(checkpoint === undefined ? {} : { checkpoint: {
          checkpointId: checkpoint.checkpointId,
          outcome: checkpoint.outcome,
          summary: checkpoint.summary,
        } }),
        events,
        ...(detailReadError === undefined ? {} : { detailReadError }),
        ...(dashboard.error === undefined ? {} : { error: dashboard.error }),
        ...(durable?.inputRequest === undefined ? {} : { inputRequest: durable.inputRequest }),
        ...(durable?.consumedInputRequests === undefined ? {} : { consumedInputRequests: durable.consumedInputRequests }),
        ...(sourceInteraction === undefined ? {} : { sourceInteractionId: sourceInteraction.interactionId }),
      };
    }));
    const workspaceCwd = this.options.workspaceRoot ?? this.options.runtimePaths?.workspaceCwd ?? '';
    return projectMainTopic({
      projectKey: this.options.projectKey ?? 'project',
      projectName: basename(workspaceCwd) || this.options.projectKey || 'project',
      workspaceCwd,
      mode: this.mode,
      interactions: interactionFacts,
      tasks: taskFacts,
      hiddenRoundKeys: [...this.hiddenMainTopicRoundKeys],
    });
  }

  /**
   * Hide finished conversation rounds from `/api/main-topic` without mutating
   * Organ Journal, checkpoints, or underlying runtime tasks. Active or blocked
   * rounds must be stopped or completed first.
   */
  async removeMainTopicHistory(
    input: { readonly roundKey: string } | { readonly action: 'clear-history' },
  ): Promise<{ readonly removedRoundKeys: readonly string[]; readonly projection: MainTopicProjection }> {
    const current = await this.readMainTopic();
    const removedRoundKeys: string[] = [];
    const persistWithRollback = (keys: readonly string[]): void => {
      const previous = new Set(this.hiddenMainTopicRoundKeys);
      for (const key of keys) this.hiddenMainTopicRoundKeys.add(key);
      try {
        this.persistExplicitBrainState();
      } catch (error) {
        this.hiddenMainTopicRoundKeys.clear();
        for (const key of previous) this.hiddenMainTopicRoundKeys.add(key);
        throw error;
      }
    };
    if ('action' in input && input.action === 'clear-history') {
      for (const round of current.rounds) {
        if (round.removable !== true) continue;
        removedRoundKeys.push(round.roundKey);
      }
      if (removedRoundKeys.length > 0) persistWithRollback(removedRoundKeys);
      return { removedRoundKeys, projection: await this.readMainTopic() };
    }
    const roundKey = 'roundKey' in input ? input.roundKey : '';
    const round = current.rounds.find((candidate) => candidate.roundKey === roundKey);
    if (round === undefined) {
      throw new UiRuntimeApiError(
        'main-topic.round-not-found',
        APP_OWNER,
        `conversation round not found: ${roundKey}`,
        'refresh the conversation and select an existing round',
        404,
      );
    }
    if (round.removable !== true) {
      throw new UiRuntimeApiError(
        'main-topic.round-active',
        APP_OWNER,
        `conversation round ${roundKey} is still active or awaiting resolution`,
        'stop or complete the active task before removing it from conversation history',
        409,
      );
    }
    persistWithRollback([round.roundKey]);
    return { removedRoundKeys: [round.roundKey], projection: await this.readMainTopic() };
  }

  private async snapshotsWithIdentitySource(): Promise<readonly RuntimeTaskSnapshotInput[]> {
    const snapshots = this.taskListSnapshots();
    const taskIdentity = this.options.taskIdentity;
    const identities = new Map<string, TaskIdentityRecord>();
    const enriched = taskIdentity === undefined
      ? snapshots
      : await Promise.all(snapshots.map(async (snapshot): Promise<RuntimeTaskSnapshotInput> => {
        const identity = await taskIdentity.read({ organId: this.options.organId, taskId: snapshot.taskId });
        if (identity !== undefined) identities.set(snapshot.taskId.value, identity);
        return identity === undefined
          ? snapshot
          : {
            ...snapshot,
            identitySource: identity.source,
            ...(identity.title === undefined ? {} : { semanticTitle: identity.title }),
            ...(identity.taskFlow === undefined ? {} : { taskFlow: identity.taskFlow }),
          };
      }));
    const withExecutionFacts = await this.withExecutionReadFacts(enriched, identities,
      await this.subscriptionControl?.list() ?? [], this.boundProjectSource(), this.options.checkpointStoreFor);
    return projectParentExecutions(withExecutionFacts);
  }

  dashboard(): RuntimeDashboardProjection {
    return this.dashboardFromSnapshots(this.taskListSnapshots());
  }

  async dashboardWithIdentitySource(): Promise<RuntimeDashboardProjection> {
    return this.dashboardFromSnapshots(await this.snapshotsWithIdentitySource());
  }

  private dashboardFromSnapshots(tasks: readonly RuntimeTaskSnapshotInput[]): RuntimeDashboardProjection {
    const interactions = this.explicitIntake.exportState().interactions;
    const taskTitles = new Map(tasks.map((task) => [task.taskId.value, task.title]));
    // Recent inputs are the persisted explicit interactions, not task rows.
    // The interaction owner records `occurredAt` and the verified principal
    // actor when the real HTTP entry decoded them. Absence stays absent: an
    // interaction with no event time is not shown with a fake task time, and an
    // interaction with no human actor is never relabeled human.
    const taskRefs = this.explicitInteractionTaskRefs(interactions, tasks);
    const recentInputs = interactions
      .filter((interaction) => interaction.occurredAt !== undefined
        && !this.isInteractionHiddenInFlow(interaction, taskRefs.get(interaction.interactionId), tasks))
      .sort((left, right) => (right.occurredAt ?? '').localeCompare(left.occurredAt ?? ''))
      .slice(0, 5)
      .map((interaction) => {
        const taskRef = taskRefs.get(interaction.interactionId);
        return {
          text: interaction.rawInput,
          receivedAt: interaction.occurredAt!,
          ...(taskRef === undefined ? {} : { taskId: taskRef }),
          ...(taskRef === undefined ? {} : { taskTitle: taskTitles.get(taskRef.value) ?? taskRef.value }),
          source: interaction.actor?.kind === 'human' ? 'human' as const : 'task' as const,
        };
      });
    return projectRuntimeDashboard({
      mode: this.mode,
      tasks,
      recentInputs,
    });
  }

  private explicitInteractionTaskRef(
    interaction: ExplicitIntakeState['interactions'][number],
  ): TaskId | undefined {
    return interaction.confirmation?.taskRef
      ?? (interaction.draft === undefined ? undefined : this.dispatchLedger.get(interaction.draft.draftId)?.taskId)
      ?? (interaction.revision === undefined ? undefined : this.dispatchLedger.get(interaction.revision.draftId)?.taskId);
  }

  private explicitInteractionFacts(
    selection: ProductReadSelection,
    snapshots: readonly RuntimeTaskSnapshotInput[],
  ): readonly ProductInteractionFact[] {
    const interactions = this.explicitIntake.exportState().interactions;
    const taskRefs = this.explicitInteractionTaskRefs(interactions, snapshots);
    return interactions.map((interaction) => {
      const taskRef = taskRefs.get(interaction.interactionId);
      return {
        interactionId: interaction.interactionId,
        state: interaction.state,
        rawInput: interaction.rawInput,
        ...(interaction.occurredAt === undefined ? {} : { occurredAt: interaction.occurredAt }),
        ...(taskRef === undefined ? {} : { taskRef }),
      };
    }).filter((fact) => selection.taskId === undefined
      || fact.taskRef?.value === selection.taskId.value);
  }

  private explicitInteractionMessages(
    selection: ProductReadSelection,
    organId: OrganId,
    snapshots: readonly RuntimeTaskSnapshotInput[],
  ): readonly ProductMessageFact[] {
    const scope = productSelectionScope(selection);
    const interactions = this.explicitIntake.exportState().interactions;
    const taskRefs = this.explicitInteractionTaskRefs(interactions, snapshots);
    return interactions.flatMap((interaction) => {
      const recordedTaskRef = taskRefs.get(interaction.interactionId);
      if (this.isInteractionHiddenInFlow(interaction, recordedTaskRef, snapshots)) {
        return [];
      }
      // A task session only carries interactions the owner actually bound to
      // that task. An unbound draft, clarification or status query stays in the
      // project overview; the selected task id is never a fallback owner.
      if (selection.taskId !== undefined
        && recordedTaskRef?.value !== selection.taskId.value) {
        return [];
      }
      const taskId = recordedTaskRef;
      const targetRef: ProductMessageFact['targetRef'] = recordedTaskRef !== undefined
        ? {
            kind: 'interaction',
            taskRef: recordedTaskRef,
            scope: { kind: 'task', projectKey: selection.projectKey, mode: selection.mode, taskId: recordedTaskRef },
          }
        : {
            kind: 'session',
            sessionRef: { sourceKind: 'explicit-intake', sourceRef: interaction.interactionId },
            scope,
          };
      const inputMessage: ProductMessageFact = {
        ref: {
          eventId: interaction.interactionId,
          sourceId: 'explicit-intake',
          scope: { organId, ...(taskId === undefined ? {} : { taskId }) },
        },
        targetRef,
        actor: interaction.actor ?? {
          kind: 'unknown',
          sourceKind: 'explicit-intake',
          sourceRef: interaction.interactionId,
        },
        ...(interaction.occurredAt === undefined
          ? { occurredAtUnavailableReason: 'the explicit intake owner did not persist an event time' }
          : { occurredAt: interaction.occurredAt }),
        text: interaction.rawInput,
        evidenceRefs: [],
      };
      const publicMessage = (suffix: string, text: string, occurredAt?: string): ProductMessageFact => ({
        ref: { ...inputMessage.ref, eventId: `${interaction.interactionId}:${suffix}` },
        targetRef: {
          kind: 'session',
          sessionRef: { sourceKind: 'explicit-intake', sourceRef: interaction.interactionId },
          ...(taskId === undefined ? {} : { taskRef: taskId }),
          scope: targetRef.scope,
        },
        actor: { kind: 'agent', sourceKind: 'explicit-intake', sourceRef: interaction.interactionId },
        ...(occurredAt === undefined
          ? { occurredAtUnavailableReason: 'the explicit intake owner did not persist a message event time' }
          : { occurredAt }),
        text,
        evidenceRefs: [],
      });
      const messages = [inputMessage];
      for (const { seq, kind, occurredAt, requestId, turnId, tool } of interaction.steps) {
        if ((kind !== 'tool.started' && kind !== 'tool.finished') || !requestId || !turnId || !tool) continue;
        const { callId, kind: toolKind, status, errorCode, detail } = tool;
        messages.push({
          ...publicMessage(`step:${seq}`, kind === 'tool.started' ? '内置工具已调用' : '内置工具已返回', occurredAt),
          explicitToolStep: {
            kind, requestId, turnId,
            tool: { callId, kind: toolKind, ...(status === undefined ? {} : { status }),
              ...(errorCode === undefined ? {} : { errorCode }),
              ...(detail === undefined ? {} : { detail }) },
          },
        });
      }
      for (const [index, exchange] of (interaction.clarifications ?? []).entries()) {
        messages.push(publicMessage(`clarification:${index}`, exchange.question));
        if (exchange.answer !== undefined) {
          messages.push({
            ...publicMessage(`clarification:${index}:answer`, exchange.answer),
            actor: { kind: 'unknown', sourceKind: 'explicit-intake', sourceRef: interaction.interactionId },
          });
        }
      }
      if (interaction.reply !== undefined) messages.push(publicMessage('reply', interaction.reply));
      return messages;
    });
  }

  private productSelectionFor(scope: ProductBoardScope): ProductReadSelection {
    if (scope.kind === 'task') {
      if (scope.mode !== this.mode) {
        throw new UiRuntimeApiError(
          'product-read.mode-mismatch',
          APP_OWNER,
          `task scope mode ${scope.mode} is not the serve-bound mode ${this.mode}`,
          'read the product board with the bound project mode',
          409,
        );
      }
      return { projectKey: scope.projectKey, mode: scope.mode, taskId: scope.taskId };
    }
    return { projectKey: scope.projectKey, mode: this.mode };
  }

  private productSelectionForRequest(scope: ProductReadRequestScope): ProductReadSelection {
    if ('kind' in scope) return this.productSelectionFor(scope);
    if (scope.mode !== this.mode) {
      throw new UiRuntimeApiError(
        'product-read.mode-mismatch',
        APP_OWNER,
        `read scope mode ${scope.mode} is not the serve-bound mode ${this.mode}`,
        'read the product board with the bound project mode',
        409,
      );
    }
    return {
      projectKey: scope.projectKey,
      mode: scope.mode,
      ...(scope.taskId === undefined ? {} : { taskId: id('task', scope.taskId) }),
    };
  }

  private async productMemoryRead(): Promise<RuntimeReadResult<ProductMemoryReadFacts>> {
    const reviewState = this.memory.reviewState;
    if (reviewState === undefined) {
      return { ok: false, failure: {
        code: 'memory.review-state-unavailable',
        ownerId: APP_OWNER,
        message: 'the bound memory composition has no review-state reader',
        nextAction: 'bind the memory review-state reader before enumerating the memory board',
      } };
    }
    try {
      const review = await reviewState();
      return { ok: true, value: {
        analysisState: review.analysis.state,
        candidateCount: review.candidates.length,
      } };
    } catch (error) {
      return { ok: false, failure: {
        code: 'memory.review-state-failed',
        ownerId: APP_OWNER,
        message: `memory review-state read failed: ${error instanceof Error ? error.message : String(error)}`,
        nextAction: 'restore the memory review-state reader before enumerating the memory board',
      } };
    }
  }

  private async productInspectionFacts(
    selected: readonly RuntimeTaskSnapshotInput[],
  ): Promise<RuntimeReadResult<readonly ProductInspectionDisplayFact[]>> {
    const i2 = this.i2Reader;
    if (i2 === undefined) {
      return {
        ok: false,
        failure: {
          code: 'inspection.i2-history-unavailable',
          ownerId: APP_OWNER,
          message: 'the serve-bound runtime has no I2 history reader bound',
          nextAction: 'bind the canonical I2 history reader before enumerating inspection history',
        },
      };
    }
    try {
      const histories = await Promise.all(selected.map((snapshot) => i2.listInspectionOccurrences({
        taskScope: { organId: this.options.organId, taskId: snapshot.taskId },
        limit: 10000,
      })));
      return {
        ok: true,
        value: histories.flatMap((history) => history.entries.map((occurrence) =>
          inspectionDisplayFactFromProjection(occurrence, history.taskScope.taskId))),
      };
    } catch (error) {
      return {
        ok: false,
        failure: {
          code: 'inspection.i2-history-read-failed',
          ownerId: APP_OWNER,
          message: `inspection occurrence read failed: ${error instanceof Error ? error.message : String(error)}`,
          nextAction: 'restore the canonical I2 history read before enumerating inspection history',
        },
      };
    }
  }

  /**
   * Read child tool facts from the Runtime-owned active-turn journals. A child
   * is eligible only when its committed parent invocation carries the acquired
   * incarnation and exactly one child binding matches that full identity.
   */
  private async productChildToolEvents(
    selection: ProductReadSelection,
  ): Promise<readonly ProductTaskToolEvent[]> {
    const selectedTaskId = selection.taskId;
    const { mode } = selection;
    if (selectedTaskId === undefined || (mode !== 'fake' && mode !== 'rcc')) return [];
    const source = await this.findProjectSource(selection.projectKey);
    if (source === undefined) return [];
    const controlPath = uiRuntimeControlJournalPath(uiRuntimeModeRoot(source.checkpointsRoot, selection.mode));
    const controlJournal = openUiRuntimeOrganJournal(controlPath);
    const taskScope = await this.canonicalTaskIdentityScope(controlJournal, selectedTaskId, 'tool-observation');
    if (!taskScope.ok) {
      const { code, ownerId, message, nextAction } = taskScope.failure;
      if (code === 'tool-observation.scope-unavailable') return [];
      throw new UiRuntimeApiError(code, ownerId, message, nextAction, code === 'tool-observation.scope-mismatch' ? 409 : 503);
    }
    const committed = await controlJournal.replay();
    const bindings = await listTaskActiveTurnBindings({ journal: { replay: async () => committed }, scope: taskScope.value });
    const turns: ChildToolReadSource[] = bindings.map(({ binding }) => ({
      binding,
      records: decodeActiveTurnRecords(committed, binding.admittedTurn.turnId),
    }));
    const parentRecords = turns.flatMap(({ records }) => records);
    const selected = childToolSources(parentRecords, turns, selectedTaskId.value);
    return childToolEventRecords(selected).map((event) => ({
      ...event,
      scope: { kind: 'task', projectKey: selection.projectKey, mode, taskId: selectedTaskId },
      occurredAtUnavailableReason: 'child active-turn raw facts do not carry a public event timestamp',
    }));
  }

  private async productBoardReadFacts(
    selection: ProductReadSelection,
    relationRead?: {
      readonly snapshots: readonly RuntimeTaskSnapshotInput[];
      readonly preserveExecutionRows: true;
    },
  ): Promise<{
    readonly input: Parameters<typeof composeProductBoardIndex>[0];
    readonly snapshots: readonly RuntimeTaskSnapshotInput[];
  }> {
    const observedAt = this.now().toISOString();
    const snapshots = relationRead?.snapshots ?? await this.snapshotsWithIdentitySource();
    const source = this.boundProjectSource();
    const selectedTaskId = selection.taskId;
    // The list projection folds a child execution into its parent's display
    // row. Relation endpoints still need one exact interaction ref per Task,
    // so the relation read keeps every committed row while the UI keeps its
    // grouped presentation.
    const taskListTasks = relationRead === undefined
      ? snapshots
      : snapshots.map((snapshot) => {
        const flat = { ...snapshot };
        delete flat.executionLineage;
        return flat;
      });
    const taskList: RuntimeReadResult<RuntimeTaskListProjection> = {
      ok: true,
      value: projectRuntimeTaskList({ mode: this.mode, tasks: taskListTasks }),
    };
    const selected = selectedTaskId === undefined
      ? snapshots
      : snapshots.filter((snapshot) => snapshot.taskId.value === selectedTaskId.value);
    const agentActivity = await Promise.all(selected.map((snapshot) =>
      this.taskAgentActivityFor(source, this.mode, snapshot.taskId)));
    return {
      snapshots,
      input: {
        selection,
        observedAt,
        taskList,
        agentActivity,
        interactions: { ok: true, value: this.explicitInteractionFacts(selection, snapshots) },
        inspections: await this.productInspectionFacts(selected),
        memory: await this.productMemoryRead(),
      },
    };
  }

  /**
   * Public product board read. It only composes the A1 board module from the
   * existing task-list, per-task agent activity, explicit interaction,
   * inspection-occurrence history and memory readers. An absent reader stays
   * an explicit source-unavailable failure instead of pretending the board is
   * empty.
   */
  async productBoardIndex(scope: ProductBoardScope): Promise<ProductBoardIndex> {
    return composeProductBoardIndex((await this.productBoardReadFacts(this.productSelectionFor(scope))).input);
  }

  /**
   * Public product session read for one exact project/task scope. The board is
   * composed once from the same facts; interaction messages carry the
   * owner-decoded actor/time from explicit intake, never a task input or update
   * time.
   */
  async productSessionRead(
    scope: ProductReadRequestScope,
    options: { readonly debugRequest?: boolean; readonly roleId?: string; readonly configuredAgentId?: string } = {},
  ): Promise<ProductSessionReadWithDebug> {
    const selection = this.productSelectionForRequest(scope);
    if ((options.roleId !== undefined || options.configuredAgentId !== undefined) && selection.taskId === undefined) {
      throw new UiRuntimeApiError('tool-output.task-scope-required', APP_OWNER,
        'role/member tool reads require an exact task', 'send taskId with the role/member selection', 400);
    }
    const toolEvents: ProductTaskToolEvent[] = [];
    let unboundToolEvents = false;
    if (selection.taskId !== undefined) {
      const task = this.coordinatorOrQueuedTaskSnapshot(selection.taskId);
      // Legacy task/session consumers without tool facts keep their existing
      // read contract. Returning tool facts requires the declared binding.
      if ((options.roleId !== undefined || options.configuredAgentId !== undefined
        || task.events.some(event => event.kind === 'provider.tool' || event.kind === 'provider.tool-result'))
        && !this.isBoundScope(selection.projectKey, selection.mode)) {
        throw new UiRuntimeApiError('product-read.scope-not-bound', APP_OWNER,
          'product task read is outside the serve-bound project/mode', 'use the instance bound to this task scope', 409);
      }
      const records = this.options.journal?.replay() ?? [];
      for (const event of task.events) {
        if (event.kind !== 'provider.tool' && event.kind !== 'provider.tool-result') continue;
        const allocations = records.flatMap(record => record.kind === 'operation.prepared'
          && record.allocation.taskId.value === selection.taskId!.value
          && record.allocation.operationId.value === event.operationId
          && record.allocation.executionEpoch === event.executionEpoch ? [record.allocation] : []);
        const allocation = allocations.length === 1 ? allocations[0] : undefined;
        if (options.roleId !== undefined || options.configuredAgentId !== undefined) {
          if (allocation === undefined || (options.roleId !== undefined && allocation.role === undefined)
            || (options.configuredAgentId !== undefined && allocation.configuredAgentId === undefined)) {
            unboundToolEvents = true;
            continue;
          }
          if ((options.roleId !== undefined && allocation.role !== options.roleId)
            || (options.configuredAgentId !== undefined && allocation.configuredAgentId !== options.configuredAgentId)) continue;
        }
        toolEvents.push({
          ...rawEventProjection(event),
          ...(event.executionFact === undefined ? {} : { executionFact: event.executionFact }),
          scope: { kind: 'task', projectKey: selection.projectKey, mode: selection.mode, taskId: selection.taskId },
          ...(allocation === undefined ? {} : { execution: {
            runtimeId: allocation.runtimeId, assignmentId: allocation.assignmentId,
            ...(allocation.role === undefined ? {} : { role: allocation.role }),
            ...(allocation.configuredAgentId === undefined ? {} : { configuredAgentId: allocation.configuredAgentId }),
          } }),
        });
      }
      if (options.configuredAgentId === undefined && this.isBoundScope(selection.projectKey, selection.mode)) {
        const childEvents = await this.productChildToolEvents(selection);
        toolEvents.push(...childEvents.filter(event => options.roleId === undefined || event.execution?.role === options.roleId));
      }
    }
    if (unboundToolEvents && toolEvents.length === 0) {
      throw new UiRuntimeApiError('tool-output.binding-unavailable', RUNTIME_OWNER,
        'no matching tool event has a unique recorded role/member allocation', 'restore the authoritative allocation before selecting this role/member', 409);
    }
    const facts = await this.productBoardReadFacts(selection);
    const boardIndex = composeProductBoardIndex(facts.input);
    const selectedTaskId = selection.taskId;
    const allInteractions = this.explicitIntake.exportState().interactions;
    const hiddenSelectedTask = selectedTaskId !== undefined
      && this.isTaskHiddenInFlow(selectedTaskId.value, allInteractions, facts.snapshots);
    const visibleToolEvents = hiddenSelectedTask ? [] : toolEvents;
    const taskEvents: readonly ProductTaskEventFact[] = selectedTaskId === undefined || hiddenSelectedTask
      ? []
      : facts.snapshots
          .filter((snapshot) => snapshot.taskId.value === selectedTaskId.value)
          .map((snapshot) => ({ taskId: snapshot.taskId, events: snapshot.recentEvents.filter(event =>
            event.kind !== 'provider.tool' && event.kind !== 'provider.tool-result') }));
    const messages = [...composeProductSessionMessages({
      selection,
      organId: this.options.organId,
      messages: this.explicitInteractionMessages(selection, this.options.organId, facts.snapshots),
      taskEvents,
    }), ...visibleToolEvents.map(toolEvent => ({
      ref: { eventId: toolEvent.eventId, sourceId: 'runtime-task-event', scope: { organId: this.options.organId, taskId: toolEvent.scope.taskId } },
      targetRef: { kind: 'interaction' as const, taskRef: toolEvent.scope.taskId, scope: toolEvent.scope },
      actor: { kind: 'unknown' as const, sourceKind: 'runtime-task-event', sourceRef: toolEvent.kind },
      ...(toolEvent.occurredAt === undefined ? { occurredAtUnavailableReason: toolEvent.occurredAtUnavailableReason } : { occurredAt: toolEvent.occurredAt }),
      text: toolEvent.summary, evidenceRefs: toolEvent.evidenceRefs, toolEvent,
    }))];
    const sessionId = 'kind' in scope ? undefined : scope.sessionId;
    const occurrenceTaskIds = selectedTaskId === undefined ? [] : facts.snapshots
      .filter(snapshot => snapshot.executionLineage?.parentTaskId.value === selectedTaskId.value)
      .map(snapshot => snapshot.taskId.value);
    const usage = await this.productCallUsageRead({
      projectKey: selection.projectKey,
      mode: selection.mode,
      ...(selectedTaskId !== undefined ? { taskId: selectedTaskId.value } : {}),
      ...(occurrenceTaskIds.length ? { occurrenceTaskIds } : {}),
      ...(selectedTaskId === undefined && sessionId !== undefined ? { interactionId: sessionId } : {}),
    });
    const result: ProductSessionReadWithDebug = {
      boardIndex,
      ...(selectedTaskId === undefined ? {} : { toolEvents: visibleToolEvents }),
      ...(usage.ok ? { usage: usage.value } : { usage: null, usageFailure: usage.failure }),
      messages: sessionId === undefined
        ? messages
        : messages.filter((message) =>
          (message.targetRef.kind === 'session'
            && message.targetRef.sessionRef.sourceRef === sessionId)
          || (message.ref.sourceId === 'explicit-intake' && message.ref.eventId === sessionId)),
    };
    if (!options.debugRequest || selectedTaskId !== undefined) return result;
    const debugTaskRefs = this.explicitInteractionTaskRefs(allInteractions, facts.snapshots);
    const visibleInteractions = allInteractions.filter((interaction) =>
      !this.isInteractionHiddenInFlow(interaction, debugTaskRefs.get(interaction.interactionId), facts.snapshots));
    const currentInteraction = sessionId === undefined
      ? visibleInteractions.at(-1)
      : visibleInteractions.find((interaction) => interaction.interactionId === sessionId);
    if (currentInteraction === undefined) {
      return { ...result, debug: {
        request: { ok: false, failure: {
          code: 'interaction-request.session-not-found',
          ownerId: APP_OWNER,
          message: 'the selected session has no explicit interaction',
          nextAction: 'select the current explicit interaction session',
        } },
      } };
    }
    const debug = await this.latestInteractionProviderRequest({
      projectKey: selection.projectKey,
      mode: selection.mode,
      interactionId: currentInteraction.interactionId,
    });
    return {
      ...result,
      debug: { request: debug },
    };
  }

  private async productCallUsageRead(input: {
    readonly projectKey: string;
    readonly mode: ProductReadMode;
    readonly interactionId?: string;
    readonly taskId?: string;
    readonly occurrenceTaskIds?: readonly string[];
  }): Promise<RuntimeReadResult<CallUsageRead>> {
    if (this.options.callUsage === undefined) {
      return { ok: false, failure: {
        code: 'call-usage.reader-unavailable', ownerId: APP_OWNER,
        message: 'committed per-call usage facts are not bound',
        nextAction: 'bind the collector-owned usage fact reader',
      } };
    }
    try {
      const rows = await this.options.callUsage.read(input);
      if ('ok' in rows && !rows.ok) return rows;
      return { ok: true, value: projectCallUsage('value' in rows ? rows.value : rows) };
    } catch (error) {
      return { ok: false, failure: {
        code: 'call-usage.read-failed', ownerId: APP_OWNER,
        message: error instanceof Error ? error.message : 'committed per-call usage facts could not be read',
        nextAction: 'repair the collector-owned usage fact reader',
      } };
    }
  }

  async productPendingDecision(scope: ProductReadRequestScope): Promise<ProductPendingDecision | null> {
    const selection = this.productSelectionForRequest(scope);
    const viewOwner = this.defaultBoardOwner();
    const runtimeTasks = this.coordinator.taskSnapshots().filter(task =>
      task.boardOwner === undefined || this.sameBoardOwner(task.boardOwner, viewOwner));
    // The execution-time input request is the first pending decision: the task
    // settled into a visible waiting state and the user must answer it before
    // the same task can continue. It is read from the Runtime's own open
    // request, never re-derived from a log or an internal identifier.
    for (const task of runtimeTasks) {
      if (selection.taskId !== undefined && task.taskId.value !== selection.taskId.value) continue;
      const request = task.inputRequest;
      if (task.state !== 'waiting' || request === undefined) continue;
      return this.taskInputRequestDecision(task.taskId, task.title, request, selection);
    }
    // The new-task flow surfaces a user-facing parent Task and executes a child
    // occurrence. The Runtime opens the request on that child, so the parent
    // detail page must still receive the exact same typed request under its own
    // identity; the answer facade resolves the child that owns the request.
    const childIds = new Set<string>();
    if (selection.taskId !== undefined) {
      const snapshots = await this.snapshotsWithIdentitySource();
      for (const snapshot of snapshots) {
        if (snapshot.executionLineage?.parentTaskId.value === selection.taskId.value) childIds.add(snapshot.taskId.value);
      }
      const child = runtimeTasks.find((task) =>
        childIds.has(task.taskId.value) && task.state === 'waiting' && task.inputRequest !== undefined);
      if (child?.inputRequest !== undefined) {
        const title = runtimeTasks.find(task => task.taskId.value === selection.taskId?.value)?.title ?? child.title;
        return this.taskInputRequestDecision(selection.taskId, title, child.inputRequest, selection);
      }
    }
    const port = this.options.taskGrantPort;
    // Without the durable grant readback no task can be proven grant-blocked.
    if (port === undefined) return null;
    const candidates = selection.taskId === undefined ? runtimeTasks : [
      ...runtimeTasks.filter(task => task.taskId.value === selection.taskId?.value),
      ...runtimeTasks.filter(task => childIds.has(task.taskId.value)),
    ];
    for (const task of candidates) {
      // A retained prepared operation is the real admission wait. A waiting
      // row without that custody, or with any recorded grant fact, is not a
      // pending grant decision.
      if (task.state !== 'waiting' || task.executionRelease !== 'prepared') continue;
      const readback = await port.readTaskGrant(task.taskId);
      if (readback.grant !== null) continue;
      const target = {
        kind: 'interaction' as const,
        taskRef: task.taskId,
        scope: {
          kind: 'task' as const,
          projectKey: selection.projectKey,
          mode: selection.mode,
          taskId: task.taskId,
        },
      };
      const decision: ProductPendingDecision = {
        kind: 'task-grant',
        target,
        ...(selection.taskId !== undefined && task.taskId.value !== selection.taskId.value
          ? { parentTaskId: selection.taskId }
          : {}),
        presentation: {
          ...this.taskDecisionPresentation(
            runtimeTasks.find(candidate => candidate.taskId.value === selection.taskId?.value)?.title ?? task.title,
            selection,
          ),
          requesterName: 'HumanAgent · 任务执行控制',
        },
        question: '是否批准继续执行这个任务？',
        actions: ['grant'],
        state: 'waiting',
        readback: { grant: readback.grant, commit: readback.commit },
        recoveryOwner: 'humanagent.app.ui-runtime.task-control',
      };
      validateProductPendingDecision(decision);
      return decision;
    }
    return null;
  }

  /**
   * A public input-request decision bound to the exact task identity the reader
   * selected. When the open request lives on a child occurrence, the request is
   * presented under the user-facing task; the answer facade resolves the child.
   */
  private taskInputRequestDecision(
    facingTaskId: TaskId,
    taskTitle: string,
    request: Extract<ProductPendingDecision, { readonly kind: 'task-input-request' }>['request'],
    selection: ProductReadSelection,
  ): ProductPendingDecision {
    const target = {
      kind: 'interaction' as const,
      taskRef: facingTaskId,
      scope: {
        kind: 'task' as const,
        projectKey: selection.projectKey,
        mode: selection.mode,
        taskId: facingTaskId,
      },
    };
    const projectedRequest = request.taskId.value === facingTaskId.value
      ? request
      : { ...request, taskId: facingTaskId };
    const decision: ProductPendingDecision = {
      kind: 'task-input-request',
      target,
      request: projectedRequest,
      presentation: this.taskDecisionPresentation(taskTitle, selection),
      question: request.question,
      actions: ['answer'],
      state: 'waiting',
      recoveryOwner: 'humanagent.runtime',
    };
    validateProductPendingDecision(decision);
    return decision;
  }

  private taskDecisionPresentation(taskTitle: string, selection: ProductReadSelection) {
    const workspace = this.options.workspaceRoot ?? this.options.runtimePaths?.workspaceCwd ?? '';
    const owner = this.defaultBoardOwner();
    return {
      taskTitle: taskTitle.trim() || '当前任务',
      ...(owner.scope === 'project' ? { projectName: basename(workspace) || selection.projectKey } : {}),
      recipientName: owner.scope === 'ceo' ? 'Alex · CEO' : owner.actorId,
    };
  }

  /**
   * The runtime task that owns an open input request. A user-facing parent Task
   * resolves to its current child occurrence; every other Task is its own owner.
   * Only an exact committed lineage edge or a direct match counts, so an
   * unrelated request can never be answered through this task.
   */
  private async taskInputRequestRuntimeOwner(taskId: TaskId, requestId: string): Promise<TaskId> {
    const runtimeTasks = this.coordinator.taskSnapshots();
    const direct = runtimeTasks.find((task) =>
      task.taskId.value === taskId.value && task.inputRequest?.requestId === requestId);
    if (direct !== undefined) return taskId;
    const snapshots = await this.snapshotsWithIdentitySource();
    const owner = runtimeTasks.find((task) =>
      task.inputRequest?.requestId === requestId
      && snapshots.some((snapshot) =>
        snapshot.taskId.value === task.taskId.value
        && snapshot.executionLineage?.parentTaskId.value === taskId.value));
    return owner?.taskId ?? taskId;
  }

  /**
   * Public product relation read for one exact project/task scope. It derives
   * exact requirement/occurrence targets from the board, combines the typed
   * identity source and committed execution lineage of each task, and projects
   * only evidence-backed edges through the R module.
   */
  async productRelations(scope: ProductBoardScope): Promise<ProductRelationsRead> {
    const selection = this.productSelectionFor(scope);
    const focused = selection.taskId;
    const snapshots = await this.snapshotsWithIdentitySource();
    const facts = await this.productBoardReadFacts({
      projectKey: selection.projectKey,
      mode: selection.mode,
    }, {
      snapshots,
      preserveExecutionRows: true,
    });
    const read = composeProductSessionRead({ ...facts.input, organId: this.options.organId });
    // A task focus keeps the focus task, the children whose committed lineage
    // points at it and the upstream parent it was executed under. Unrelated
    // tasks stay out of the focused read.
    const focusedTaskIds = new Set<string>();
    if (focused !== undefined) {
      focusedTaskIds.add(focused.value);
      const focusSnapshot = snapshots.find((snapshot) => snapshot.taskId.value === focused.value);
      const parentTaskId = focusSnapshot?.executionLineage?.parentTaskId;
      if (parentTaskId !== undefined) focusedTaskIds.add(parentTaskId.value);
      for (const snapshot of snapshots) {
        if (snapshot.executionLineage?.parentTaskId.value === focused.value) {
          focusedTaskIds.add(snapshot.taskId.value);
        }
      }
    }
    const targeted = focused === undefined
      ? snapshots
      : snapshots.filter((snapshot) => focusedTaskIds.has(snapshot.taskId.value));
    const tasks: ProductTaskRelationFact[] = targeted.map((snapshot) => ({
      taskId: snapshot.taskId,
      ...(snapshot.identitySource === undefined ? {} : { identitySource: snapshot.identitySource }),
      ...(snapshot.executionLineage === undefined ? {} : { executionLineage: snapshot.executionLineage }),
      evidenceRefs: relationEvidenceForTask(this.options.organId, snapshot),
    }));
    return composeProductRelations({
      read,
      tasks,
      ...(focused === undefined ? {} : { focusTaskId: focused }),
    });
  }

  /**
   * Public committed result for one task. It is selected from the existing
   * authoritative publication reader, so task.output, provider text and
   * checkpoints never enter the public body.
   */
  async productPublicOutput(taskId: TaskId): Promise<ProductOutputView> {
    return selectProductOutput(await this.authoritativePublicOutputForTask(taskId));
  }

  /** Resolve the original task and at most one execution in the serve-bound project. */
  private async explicitTaskTarget(interaction: ExplicitInteractionSnapshot, rawTaskId: string) {
    if (interaction.workspace !== undefined && this.options.projectKey !== undefined
      && interaction.workspace.projectKey !== this.options.projectKey) {
      throw new UiRuntimeApiError('explicit-brain.workspace-outside-serve-scope', APP_OWNER,
        'task is outside the serve-bound project', 'use the project owning this conversation', 403);
    }
    const taskId = id('task', rawTaskId);
    const task = this.coordinatorOrQueuedTaskSnapshot(taskId);
    const boundProjectKey = this.options.projectKey;
    const taskBelongsToBoundProject = (candidate: RuntimeTaskSnapshot): boolean => {
      // Unassigned tasks retain their existing visibility rule. A bound project
      // only excludes tasks with an explicit Board in another project.
      if (boundProjectKey === undefined || candidate.boardOwner === undefined) return true;
      return candidate.boardOwner.scope === 'project'
        && candidate.boardOwner.projectId === boundProjectKey;
    };
    const rejectOutOfScopeTask = (): never => {
      throw new UiRuntimeApiError(
        'explicit-brain.task-outside-serve-scope',
        APP_OWNER,
        'task is outside the serve-bound project Board',
        'use a task from the serve-bound project',
        403,
      );
    };
    if (!taskBelongsToBoundProject(task)) rejectOutOfScopeTask();
    let execution = task;
    if (!this.hasStartedOrQueuedTaskExecution(task) && this.options.taskIdentity !== undefined && this.subscriptionControl !== undefined) {
      const snapshots = this.coordinator.taskSnapshots();
      const identities = new Map<string, TaskIdentityRecord>();
      await Promise.all(snapshots.map(async (snapshot) => {
        const identity = await this.options.taskIdentity!.read({ organId: this.options.organId, taskId: snapshot.taskId });
        if (identity !== undefined) identities.set(snapshot.taskId.value, identity);
      }));
      const lineage = executionLineageByChildId(snapshots.map(toRuntimeTaskSnapshotInput), identities,
        await this.subscriptionControl.list());
      const children = snapshots.filter(snapshot => lineage.get(snapshot.taskId.value)?.parentTaskId.value === taskId.value);
      if (children.some(child => !taskBelongsToBoundProject(child))) rejectOutOfScopeTask();
      if (children.length > 1) return { task, ambiguous: children.map(child => child.taskId.value) };
      if (children[0] !== undefined) execution = children[0];
    }
    if (!taskBelongsToBoundProject(execution)) rejectOutOfScopeTask();
    return { task, execution };
  }

  private explicitTaskBlocker(task: RuntimeTaskSnapshot) {
    if (task.checkpoint?.recoveryOutcome === 'recovery-hold-effect-unknown') {
      return {
        code: task.error?.code ?? 'task.recovery.effect-unknown',
        reason: task.error?.message ?? task.currentState,
        nextStep: task.nextStep,
      };
    }
    if (task.error !== undefined) return { code: task.error.code, reason: task.error.message, nextStep: task.nextStep };
    if (task.state === 'blocked') {
      return { code: 'task.blocked', reason: task.currentState || '任务处于阻塞状态', nextStep: task.nextStep };
    }
    return undefined;
  }

  private explicitTaskResultReader(
    interaction: ExplicitInteractionSnapshot,
    readSelectors?: Map<string, { readonly executionTaskId: string; readonly expectedOperationId?: string; readonly expectedExecutionEpoch?: number }>,
  ): (taskId: string) => Promise<unknown> {
    return async (rawTaskId) => {
      const { task, execution, ambiguous } = await this.explicitTaskTarget(interaction, rawTaskId);
      if (execution === undefined) return { taskId: rawTaskId, title: task.title, status: task.state,
        publicationState: 'ambiguous', executionTaskIds: ambiguous, commits: [], resultAvailable: false };
      const selector = {
        executionTaskId: execution.taskId.value,
        ...(execution.operationId === undefined ? {} : { expectedOperationId: execution.operationId }),
        ...(execution.executionEpoch === undefined ? {} : { expectedExecutionEpoch: execution.executionEpoch }),
      };
      readSelectors?.set(rawTaskId, selector);
      readSelectors?.set(execution.taskId.value, selector);
      const binding = publicOutputBindingFor(execution, this.options.organId);
      const result = selectProductOutput(await this.authoritativePublicOutputForTask(execution.taskId), binding);
      return { taskId: rawTaskId, title: task.title, executionTaskId: execution.taskId.value, status: execution.state,
        publicationState: result.publication?.state ?? 'unavailable', ...result, blocker: this.explicitTaskBlocker(execution) };
    };
  }

  private explicitTaskDiagnoser(
    interaction: ExplicitInteractionSnapshot,
    readSelectors?: Map<string, { readonly executionTaskId: string; readonly expectedOperationId?: string; readonly expectedExecutionEpoch?: number }>,
  ): (taskId: string) => Promise<unknown> {
    return async (rawTaskId) => {
      const { task, execution, ambiguous } = await this.explicitTaskTarget(interaction, rawTaskId);
      if (execution === undefined) {
        return {
          taskId: rawTaskId,
          title: task.title,
          status: task.state,
          ambiguous: true,
          executionTaskIds: ambiguous,
        };
      }
      readSelectors?.set(rawTaskId, {
        executionTaskId: execution.taskId.value,
        ...(execution.operationId === undefined ? {} : { expectedOperationId: execution.operationId }),
        ...(execution.executionEpoch === undefined ? {} : { expectedExecutionEpoch: execution.executionEpoch }),
      });
      readSelectors?.set(execution.taskId.value, {
        executionTaskId: execution.taskId.value,
        ...(execution.operationId === undefined ? {} : { expectedOperationId: execution.operationId }),
        ...(execution.executionEpoch === undefined ? {} : { expectedExecutionEpoch: execution.executionEpoch }),
      });
      const diagnosis = this.diagnoseTask(execution.taskId);
      const binding = publicOutputBindingFor(execution, this.options.organId);
      const outputView = selectProductOutput(await this.authoritativePublicOutputForTask(execution.taskId), binding);
      return {
        taskId: rawTaskId,
        executionTaskId: execution.taskId.value,
        title: diagnosis.title,
        status: diagnosis.state,
        currentState: diagnosis.currentState,
        nextStep: diagnosis.nextStep,
        allowedActions: diagnosis.allowedActions,
        blockerCategory: diagnosis.blockerCategory,
        hasVerifiedDeliverable: diagnosis.hasVerifiedDeliverable,
        hasUnknownMutatingEffect: diagnosis.hasUnknownMutatingEffect,
        hasPendingStop: diagnosis.hasPendingStop,
        recommendedSteps: diagnosis.recommendedSteps,
        ...(diagnosis.deliverableSummary === undefined ? {} : { deliverableSummary: diagnosis.deliverableSummary }),
        publicationState: outputView.publication?.state ?? diagnosis.publicOutputState ?? 'unavailable',
        resultAvailable: outputView.resultAvailable,
        ...(diagnosis.checkpoint === undefined
          ? {}
          : {
              checkpointOutcome: diagnosis.checkpoint.outcome,
              checkpointSummary: diagnosis.checkpoint.summary,
              ...(diagnosis.checkpoint.recoveryOutcome === undefined
                ? {}
                : { recoveryOutcome: diagnosis.checkpoint.recoveryOutcome }),
              ...(diagnosis.checkpoint.heldUnknownCalls === undefined
                ? {}
                : { heldUnknownCalls: diagnosis.checkpoint.heldUnknownCalls }),
            }),
        ...(diagnosis.error === undefined ? {} : { error: diagnosis.error }),
        recentEvents: diagnosis.recentEvents,
        ...(diagnosis.inputRequest === undefined ? {} : { inputRequest: diagnosis.inputRequest }),
        ...(diagnosis.blockerResolution === undefined ? {} : { blockerResolution: diagnosis.blockerResolution }),
        ...(diagnosis.closed === undefined ? {} : { closed: diagnosis.closed }),
      };
    };
  }

  private async explicitChildExecutionsByParentId(
    snapshots: readonly RuntimeTaskSnapshot[],
  ): Promise<Map<string, RuntimeTaskSnapshot[]>> {
    const byParentId = new Map<string, RuntimeTaskSnapshot[]>();
    if (this.options.taskIdentity === undefined || this.subscriptionControl === undefined) return byParentId;
    const identities = new Map<string, TaskIdentityRecord>();
    await Promise.all(snapshots.map(async (snapshot) => {
      const identity = await this.options.taskIdentity!.read({ organId: this.options.organId, taskId: snapshot.taskId });
      if (identity !== undefined) identities.set(snapshot.taskId.value, identity);
    }));
    const lineage = executionLineageByChildId(
      snapshots.map(toRuntimeTaskSnapshotInput),
      identities,
      await this.subscriptionControl.list(),
    );
    for (const snapshot of snapshots) {
      const parentId = lineage.get(snapshot.taskId.value)?.parentTaskId.value;
      if (parentId === undefined) continue;
      const list = byParentId.get(parentId) ?? [];
      list.push(snapshot);
      byParentId.set(parentId, list);
    }
    return byParentId;
  }

  private isExplicitTaskContinuationAuthorized(
    interaction: ExplicitInteractionSnapshot,
    resolvedTask?: RuntimeTaskSnapshot,
    resolvedExecution?: RuntimeTaskSnapshot,
    allTasks: readonly RuntimeTaskSnapshot[] = this.coordinator.taskSnapshots(),
    childExecutionsByParentId?: ReadonlyMap<string, readonly RuntimeTaskSnapshot[]>,
  ): boolean {
    return this.isExplicitTaskCommandAuthorized('continue', interaction, resolvedTask, resolvedExecution, allTasks, childExecutionsByParentId);
  }

  private isExplicitTaskManagerActionAuthorized(
    interaction: ExplicitInteractionSnapshot,
    resolvedTask?: RuntimeTaskSnapshot,
    resolvedExecution?: RuntimeTaskSnapshot,
    allTasks: readonly RuntimeTaskSnapshot[] = this.coordinator.taskSnapshots(),
    action: 'organize' | 'dispatch' | 'resolve_blocker' | 'close' | 'remove' = 'resolve_blocker',
    childExecutionsByParentId?: ReadonlyMap<string, readonly RuntimeTaskSnapshot[]>,
  ): boolean {
    return this.isExplicitTaskCommandAuthorized(action, interaction, resolvedTask, resolvedExecution, allTasks, childExecutionsByParentId);
  }

  private isExplicitTaskCommandAuthorized(
    mode: 'continue' | 'organize' | 'dispatch' | 'resolve_blocker' | 'close' | 'remove',
    interaction: ExplicitInteractionSnapshot,
    resolvedTask?: RuntimeTaskSnapshot,
    resolvedExecution?: RuntimeTaskSnapshot,
    allTasks: readonly RuntimeTaskSnapshot[] = this.coordinator.taskSnapshots(),
    childExecutionsByParentId?: ReadonlyMap<string, readonly RuntimeTaskSnapshot[]>,
  ): boolean {
    const utterances = [
      interaction.rawInput.trim(),
      ...(interaction.clarifications ?? []).map((entry) => entry.answer?.trim() ?? ''),
    ].filter(Boolean);
    if (utterances.length === 0) return false;
    const latestUtterance = utterances.at(-1)!;
    const negativeOrMeta = /\b(?:do\s+not|don't|does\s+not|doesn't|did\s+not|didn't|will\s+not|won't|would\s+not|wouldn't|could\s+not|couldn't|can't|cannot|should\s+not|shouldn't|never|avoid|skip|should\s+i|should\s+we|whether\s+to|could\s+we|would\s+you|explain|describe|how\s+to|not\s+(?:asking|telling|wanting|going)\b|\bnot\s+(?:continue|resume|close|remove|delete|resolve))\b|不要|禁止|严禁|不许|不允许|不准|切勿|请勿|绝不|千万别|千万不要|不想|无意|不打算|不建议|不认为|不觉得|不能让|不让|别让|没让你|不得(?!已|不)|别(?:再)?(?:继续|恢复|接续|重跑|解阻|解除|关闭|取消|移除|删除)|先不(?:要)?(?:继续|恢复|关闭|移除|删除)|无需(?:继续|恢复|解阻|关闭|移除|删除)|无须(?:继续|恢复|解阻|关闭|移除|删除)|不用(?:继续|恢复|解阻|关闭|移除|删除)|不会(?:继续|恢复)|不能(?:继续|恢复)|不可(?:继续|恢复)|不该(?:继续|恢复)|是不是该|要不要|是否需要|怎么(?:继续|恢复|解阻|关闭)|如何(?:继续|恢复|解阻|关闭)|解释|(?:说明|讲一下|说说).*(?:原因|理由)|的原因(?:[。！!.\s]|$)/i;
    if (mode === 'continue' && /\b(?:cancel|stop)\b/i.test(latestUtterance)) return false;
    if (negativeOrMeta.test(latestUtterance)) return false;
    const unquotedLatest = latestUtterance.replace(/["'“「][^"'”」]+["'”」]/g, ' "" ');
    const conditionalOrDeferred = /\b(?:if|unless|when|whenever|once|until|provided(?:\s+that)?|assuming(?:\s+that)?|pending|subject\s+to|contingent\s+(?:on|upon)|depending\s+(?:on|upon)|wait(?:ing)?\s+(?:for|until|on)|on\s+condition(?:\s+(?:of|that))?|must\s+(?:approve|sign|review|confirm)|sign[\s-]+off|tentative(?:ly)?|may(?:be)?|might|perhaps|probably|tomorrow|tonight|later|next\s+(?:week|month|day|morning|afternoon|evening|mon(?:day)?|tue(?:sday)?|wed(?:nesday)?|thu(?:rsday)?|fri(?:day)?|sat(?:urday)?|sun(?:day)?)|this\s+(?:morning|afternoon|evening|weekend|week|month|mon(?:day)?|tue(?:sday)?|wed(?:nesday)?|thu(?:rsday)?|fri(?:day)?|sat(?:urday)?|sun(?:day)?)|on\s+(?:mon(?:day)?|tue(?:sday)?|wed(?:nesday)?|thu(?:rsday)?|fri(?:day)?|sat(?:urday)?|sun(?:day)?|the\s+weekend)|at\s+\d+(?::\d+)?\s*(?:am|pm|a\.m\.|p\.m\.|hrs?|o'clock)?|in\s+\d+\s*(?:sec(?:ond)?s?|min(?:ute)?s?|hours?|days?|weeks?)|afterwards|after\s+(?!all\b(?:\s*[,.;!?。！？]|$))\S+|only\s+(?:after|if|when|once)|before\s+(?:continuing|resuming|running|starting|(?:i|we|you)\s+(?:continue|resume|run|start))|hold(?:ing)?\s+(?:off|until)|not\s+yet)\b|(?:只有当|仅当|除非|一旦|如果|若|倘若|假如|要是|万一|只要|取决于|视情况|待(?:批准|审批|确认|签字|审核|通过|完成)|先(?:等|看)|暂定|或许|可能|明天|后天|大后天|稍后|待会|过会|晚点|今晚|下周|下个月|本周|这周|周[一二三四五六日天]|星期[一二三四五六日天]|\d+点(?:半|\d+分)?(?:再|继续|执行)|\d+\s*(?:秒|分钟|小时|天)后|先不|暂不|暂缓)|等(?:我|你|他|她|客户|大家|到|一?下).*(?:再|批准|审批|同意|确认|签字|签署|通过)|(?:批准|审批|同意|确认|签字|签署|核准|授权|说完|审核|通过)(?:了?(?:之后|后)(?:再|才)?|了?(?:再|才))/i;
    if (conditionalOrDeferred.test(unquotedLatest)) return false;
    const conditionalTargetZh = '(?:(?:之前|刚才|上次|该|本|这(?:个|条)|那(?:个|条)|原|旧)?(?:的)?(?:\\s*""\\s*|任务(?:\\s+[A-Za-z0-9:_-]+)?(?:\\s*""\\s*)?)|[A-Za-z0-9:_-]+)';
    const conditionalExecutionClauseZh = new RegExp(
      `^(?:(?:你|请|麻烦|帮我|需要)\\s*)*(?:(?:(?:检查|核对|确认|看看?|查一下)(?:一下)?\\s*${conditionalTargetZh}?\\s*(?:是否|有没有)(?:已(?:经)?)?(?:被)?执行(?:过)?[，,\\s]{0,6}没有的话)|(?:${conditionalTargetZh}\\s*(?:尚未|还没|未|没)执行的话))[，,\\s]*(?:需要|要|请|就|立即|直接)+(?:继续执行|重新(?:进行|执行|跑)|恢复(?:执行|运行)|接续执行)(?:\\s*${conditionalTargetZh})?(?:[，,\\s]*(?:并)?(?:汇报|反馈|告知|给出|返回)(?:结果|进展|情况))?[。！!.\\s]*$`,
    );
    const unsupportedConditionalSuffix = unquotedLatest.includes('的话')
      && !conditionalExecutionClauseZh.test(unquotedLatest);
    if (unsupportedConditionalSuffix) return false;
    const unparsedAfterQuote = /(?:["”」]|['’](?!(?:[stmd]|ll|re|ve)\b))[\s,;:.!?，。；：、]+(?!(?:please|pls|now|immediately|today|asap)(?:[\s,.!?。！？]*$))[A-Za-z\u4e00-\u9fff]/i;
    if (unparsedAfterQuote.test(latestUtterance)) return false;
    const imperativePayloadHeader = latestUtterance.match(/^(?:你|我(?:现在)?|请|麻烦|帮我)?(?:重新(?:进行|执行|跑)|再(?:次|重新)?(?:进行|执行|跑)|继续(?:执行)?|恢复(?:执行)?|接续|重跑|解阻|解决(?:一下)?阻塞|解除阻塞|排查(?:并|后)?恢复|处理阻塞|整理并?派发|派发|关闭|取消|移除|删除)(?:[^：\n]{0,24})(?:任务|工作|流程|执行)[：:]/);
    const questionCheckText = imperativePayloadHeader !== null ? imperativePayloadHeader[0] : latestUtterance;
    const explicitQuestion = /[?？]\s*$/.test(questionCheckText)
      || /^(?:what|why|how|when|where|who|which|should|could|would|can|do|does|did|is|are|may|might)\b/i.test(questionCheckText)
      || /^(?:什么是|什么叫|怎么理解|如何理解|为什么|是否|能否|可否)|吗[？?]?\s*$/.test(questionCheckText);
    if (explicitQuestion) return false;
    const boundaryChar = (ch: string | undefined): boolean => ch === undefined || !/[A-Za-z0-9_\-\u4e00-\u9fff]/.test(ch);
    const hasExactMention = (haystack: string, needle: string, minLength: number): boolean => {
      if (needle.length < minLength) return false;
      let from = 0;
      while (true) {
        const idx = haystack.indexOf(needle, from);
        if (idx < 0) return false;
        const prev = idx > 0 ? haystack[idx - 1] : undefined;
        const next = haystack[idx + needle.length];
        if (boundaryChar(prev) && boundaryChar(next)) return true;
        from = idx + 1;
      }
    };
    const genericEnTargets = new Set(['it', 'this', 'that', 'now', 'please']);
    const genericZhTargets = new Set(['吧', '吗', '了', '呢', '一下', '它', '这个', '那个', '本任务', '该任务', '原任务', '旧任务']);
    const resolvedIds = resolvedTask === undefined
      ? undefined
      : new Set([resolvedTask.taskId.value, ...(resolvedExecution ? [resolvedExecution.taskId.value] : [])]);
    const resolvedTitles = resolvedTask === undefined
      ? []
      : [resolvedTask.title.trim().toLowerCase(), ...(resolvedExecution ? [resolvedExecution.title.trim().toLowerCase()] : [])];
    const resolvedTargetValues = resolvedTask === undefined
      ? []
      : [resolvedTask.taskId.value, resolvedTask.title, resolvedExecution?.taskId.value, resolvedExecution?.title]
          .filter((value): value is string => typeof value === 'string' && value.trim().length > 0)
          .map((value) => value.trim().toLowerCase());

    let sawExplicitTarget = false;
    let sawExplicitTaskIdMention = false;
    let preflightTargetPool: readonly RuntimeTaskSnapshot[] = allTasks;
    for (let index = utterances.length - 1; index >= 0; index -= 1) {
      const utterance = utterances[index]!;
      if (negativeOrMeta.test(utterance)) continue;
      const explicitTaskIdMatches = Array.from(new Set([
        ...[...utterance.matchAll(/\b(?:scheduled-task|ui-task(?:-[a-z]+)?|task)-[A-Za-z0-9_-]+\b/g)].map((match) => match[0]),
        ...allTasks
          .map((candidate) => candidate.taskId.value)
          .filter((taskIdValue) => hasExactMention(utterance, taskIdValue, 1)),
      ]));
      const lowerUtterance = utterance.toLowerCase();
      const matchedKnownTitles = allTasks
        .map((candidate) => candidate.title.trim())
        .filter((title) => hasExactMention(lowerUtterance, title.toLowerCase(), 4));
      const commandUtterance = utterance.replace(/^(?:after\s+all,\s+|anyway,\s+)/i, '');
      const rawEnTarget = commandUtterance.match(/^(?:please\s+)?(?:continue|resume|unblock|resolve|dispatch|close|cancel|remove|delete)\s+(?:(?:the|this|that|my|previous|blocked|failed|stopped|paused|old|retained)\s+)*(?:task|job|run|execution)\s+["'“「]?([^"'”」.?？!\n]+)/i)?.[1]?.trim();
      const namedEnTarget = rawEnTarget && rawEnTarget.length >= 2 && !genericEnTargets.has(rawEnTarget.toLowerCase())
        ? rawEnTarget
        : undefined;
      const isRestatedExecutionPayload = /^(?:你|我|请|麻烦|帮我)?(?:重新(?:进行|执行|跑)|再(?:次|重新)?(?:进行|执行|跑)|继续|恢复)(?:[^：\n]{0,16})(?:本|该|这(?:个|条)|那(?:个|条)|原|旧)(?:的)?任务(?:的)?执行[：:]/.test(utterance);
      const rawZhTarget = isRestatedExecutionPayload
        ? undefined
        : utterance.match(/^(?:你|请|麻烦|帮我)?(?:继续|恢复|接续|重跑|解阻|解除阻塞|解决阻塞|关闭|取消|移除|删除|派发)(?:执行)?(?:之前|刚才|上次|该|本|这(?:个|条)|那(?:个|条)|原|旧)?(?:的)?(?:任务|工作|流程)(?:[：:\s"'“「]+|(?:为|是)[：:\s"'“「]*|(?=["'“「A-Za-z0-9\u4e00-\u9fff]))([^\n"'”」。！？?!]+)/)?.[1]?.trim();
      const trimmedZhTarget = rawZhTarget?.replace(/[，,]\s*(?:并)?(?:汇报|反馈|告知|给出|返回)(?:结果|进展|情况).*$/, '').trim();
      const namedZhTarget = trimmedZhTarget && trimmedZhTarget.length >= 2 && !genericZhTargets.has(trimmedZhTarget)
        ? trimmedZhTarget
        : undefined;

      if (explicitTaskIdMatches.length === 0 && matchedKnownTitles.length === 0
        && namedEnTarget === undefined && namedZhTarget === undefined) {
        continue;
      }
      sawExplicitTarget = true;
      if (explicitTaskIdMatches.length > 0) {
        sawExplicitTaskIdMention = true;
        preflightTargetPool = allTasks.filter((candidate) => explicitTaskIdMatches.includes(candidate.taskId.value));
        if (resolvedIds !== undefined && !explicitTaskIdMatches.some((taskId) => resolvedIds.has(taskId))) return false;
      } else {
        const titleKeys = new Set<string>([
          ...matchedKnownTitles.map((title) => title.toLowerCase()),
          ...(namedEnTarget === undefined ? [] : [namedEnTarget.toLowerCase()]),
          ...(namedZhTarget === undefined ? [] : [namedZhTarget.toLowerCase()]),
        ]);
        preflightTargetPool = allTasks.filter((candidate) => titleKeys.has(candidate.title.trim().toLowerCase()));
      }
      const continuableTasks = allTasks.filter((candidate) =>
        ['created', 'blocked', 'failed', 'stopped', 'cancelled', 'waiting'].includes(candidate.state));
      if (resolvedTask !== undefined && matchedKnownTitles.length > 0) {
        const longestMatchLength = Math.max(...matchedKnownTitles.map((title) => title.length));
        const dominantTitles = new Set(matchedKnownTitles.filter((title) => title.length === longestMatchLength).map((title) => title.toLowerCase()));
        if (!resolvedTitles.some((title) => dominantTitles.has(title))) return false;
        if (explicitTaskIdMatches.length === 0) {
          const matchingContinuable = continuableTasks.filter((candidate) =>
            dominantTitles.has(candidate.title.trim().toLowerCase()));
          const matchingPool = matchingContinuable.length > 0
            ? matchingContinuable
            : allTasks.filter((candidate) => dominantTitles.has(candidate.title.trim().toLowerCase()));
          if (resolvedIds !== undefined
            ? matchingPool.some((candidate) => !resolvedIds.has(candidate.taskId.value))
            : matchingPool.length > 1) {
            return false;
          }
        }
      }
      if (resolvedTask !== undefined && namedEnTarget !== undefined) {
        if (!resolvedTargetValues.includes(namedEnTarget.toLowerCase())) return false;
        if (explicitTaskIdMatches.length === 0 && !resolvedIds?.has(namedEnTarget)) {
          const namedLower = namedEnTarget.toLowerCase();
          const matchingContinuable = continuableTasks.filter((candidate) =>
            candidate.title.trim().toLowerCase() === namedLower);
          const matchingPool = matchingContinuable.length > 0
            ? matchingContinuable
            : allTasks.filter((candidate) => candidate.title.trim().toLowerCase() === namedLower);
          if (matchingPool.some((candidate) => !resolvedIds!.has(candidate.taskId.value))) return false;
        }
      }
      if (resolvedTask !== undefined && namedZhTarget !== undefined) {
        if (!resolvedTargetValues.includes(namedZhTarget.toLowerCase())) return false;
        if (explicitTaskIdMatches.length === 0 && !resolvedIds?.has(namedZhTarget)) {
          const namedLower = namedZhTarget.toLowerCase();
          const matchingContinuable = continuableTasks.filter((candidate) =>
            candidate.title.trim().toLowerCase() === namedLower);
          const matchingPool = matchingContinuable.length > 0
            ? matchingContinuable
            : allTasks.filter((candidate) => candidate.title.trim().toLowerCase() === namedLower);
          if (matchingPool.some((candidate) => !resolvedIds!.has(candidate.taskId.value))) return false;
        }
      }
      if (resolvedTask === undefined && explicitTaskIdMatches.length === 0) {
        const titleKeys = new Set<string>([
          ...matchedKnownTitles.map((title) => title.toLowerCase()),
          ...(namedEnTarget === undefined ? [] : [namedEnTarget.toLowerCase()]),
          ...(namedZhTarget === undefined ? [] : [namedZhTarget.toLowerCase()]),
        ]);
        const matchingContinuable = continuableTasks.filter((candidate) =>
          titleKeys.has(candidate.title.trim().toLowerCase()));
        const matchingPool = matchingContinuable.length > 0
          ? matchingContinuable
          : allTasks.filter((candidate) => titleKeys.has(candidate.title.trim().toLowerCase()));
        if (new Set(matchingPool.map((candidate) => candidate.taskId.value)).size > 1) return false;
      }
      break;
    }

    if (!sawExplicitTarget) {
      const targetPool = mode === 'continue'
        ? allTasks.filter((candidate) => ['blocked', 'failed', 'stopped', 'cancelled', 'waiting'].includes(candidate.state))
        : allTasks.filter((candidate) => candidate.state !== 'running' && candidate.state !== 'settling' && candidate.state !== 'admitted');
      if (resolvedIds !== undefined) {
        const continuableOnly = allTasks.filter((candidate) =>
          ['blocked', 'failed', 'stopped', 'cancelled', 'waiting'].includes(candidate.state));
        if (continuableOnly.some((candidate) => !resolvedIds.has(candidate.taskId.value))
          && mode === 'continue') {
          return false;
        }
        if (mode !== 'continue' && targetPool.some((candidate) => !resolvedIds.has(candidate.taskId.value))
          && targetPool.length > 1) {
          return false;
        }
      } else if (mode === 'continue' && new Set(targetPool.map((candidate) => candidate.taskId.value)).size > 1) {
        return false;
      }
    }
    const latestCommand = latestUtterance.replace(/^(?:after\s+all,\s+|anyway,\s+)/i, '');
    const isQuestionUtterance = /[？?]\s*$/.test(latestUtterance)
      || /(?:为什么|为何|怎么没|怎会|能否告知|请告诉我|想知道|查明.*原因|请说明.*原因)/.test(latestUtterance);
    const bareCommand = /^(?:你|请|麻烦|帮我)?(?:继续|恢复|接续|重跑|继续执行|重新(?:进行|执行|跑))(?:吧|一下|它|本(?:条)?任务|原(?:来|先)?的?任务|旧(?:的)?任务|之前(?:的)?任务|刚才(?:的)?任务)?(?:[，,]\s*(?:并)?(?:汇报|反馈|告知|给出|返回)(?:结果|进展|情况))?[。！!.\s]*$/i;
    const directedZh = /^(?:你|我(?:现在)?|请|麻烦|帮我)?(?:继续|恢复|接续|重跑|重新(?:进行|执行|跑)|再(?:次|重新)?(?:进行|执行|跑))(?:执行|处理|进行)?(?:之前|刚才|上次|本|该|这(?:个|条)|那(?:个|条)|原|旧|未完成|阻塞|失败|停止|中断)?(?:的)?(?:任务|执行|评估|工作|流程)|^(?:请|麻烦|帮我)?(?:让|把)(?:它|本任务|旧(?:的)?任务|之前(?:的)?任务|这(?:个|条)任务)(?:继续|恢复|重新)(?:执行|跑)?/;
    const conditionalNotExecutedZh = !isQuestionUtterance
      && !/(?:不要|不用|不需要|别|勿|先不|暂不)(?:继续|恢复|接续|重跑|重新(?:进行|执行|跑))/i.test(unquotedLatest)
      && conditionalExecutionClauseZh.test(unquotedLatest);
    const sequentialContinueZh = !isQuestionUtterance
      && !conditionalNotExecutedZh
      && !/(?:不要|不用|不需要|别|勿|先不|暂不)(?:继续|恢复|接续|重跑|重新(?:进行|执行|跑))/i.test(unquotedLatest)
      && /^(?:(?:你|请|麻烦|帮我|需要|先)\s*)*(?:排查并?解阻|排查|诊断|检查|核对|查看|看看?|查一下|解阻|解决(?:一下)?阻塞|解除阻塞|恢复)\s*(?:一下)?\s*(?:(?:之前|刚才|上次|该|本|这(?:个|条)|那(?:个|条)|原|旧)?(?:的)?(?:任务(?:\s+[A-Za-z0-9:_-]+)?|阻塞(?:原因)?|错误|原因|状态|情况|进度|结果)|[A-Za-z0-9:_-]+)?\s*[，,；;]\s*(?:并|然后|并且|接着)?(?:你|请|麻烦|帮我|需要|要)?(?:继续执行|重新(?:进行|执行|跑)|恢复并?执行)(?:之前|刚才|上次|本|该|这(?:个|条)|那(?:个|条)|原|旧|未完成|阻塞|失败|停止)?(?:的)?(?:任务|执行|评估|工作|流程)?(?:[，,\s]*(?:并)?(?:汇报|反馈|告知|给出|返回)(?:结果|进展|情况))?[。！!.\s]*$/.test(unquotedLatest);
    const bareEn = /^(?:please\s+)?(?:continue|resume)(?:\s+(?:(?:the|this|that|my|previous|blocked|failed|stopped)\s+)*(?:task|job|run|execution|it))?(?:\s*(?:,|and)\s*(?:report|return|summarize)\s+(?:the\s+)?(?:result|results|outcome))?[!.\s]*$/i;
    const directedEn = /^(?:please\s+)?(?:continue|resume|re-?run|restart)\s+(?:(?:the|this|that|my|previous|blocked|failed|stopped|paused|old|retained)\s+)*(?:task|job|run|execution)\b/i;
    const hasTaskIdRef = sawExplicitTaskIdMention || /\b(?:scheduled-task|ui-task(?:-[a-z]+)?|task)-[A-Za-z0-9_-]+\b/.test(utterances.join(' '));
    const unconditionalContinue = bareCommand.test(latestUtterance) || bareEn.test(latestCommand)
      || directedZh.test(latestUtterance) || sequentialContinueZh || directedEn.test(latestCommand)
      || (hasTaskIdRef && (/^(?:你|请|麻烦|帮我)?(?:继续|恢复|接续|重跑|重新(?:执行|跑))/i.test(latestUtterance)
        || /^(?:please\s+)?(?:continue|resume|re-?run|restart)\b/i.test(latestCommand)));
    const ownExecutedEvidence = (candidate: RuntimeTaskSnapshot): boolean =>
      candidate.state === 'succeeded'
      || candidate.operationId !== undefined
      || (candidate.events?.length ?? 0) > 0
      || this.hasStartedOrQueuedTaskExecution(candidate);
    const hasExecutedEvidence = (candidate: RuntimeTaskSnapshot): boolean =>
      ownExecutedEvidence(candidate)
      || (childExecutionsByParentId?.get(candidate.taskId.value) ?? []).some((child) => ownExecutedEvidence(child));
    if (
      conditionalNotExecutedZh
      && ((resolvedTask !== undefined || resolvedExecution !== undefined)
        ? ((resolvedTask !== undefined && hasExecutedEvidence(resolvedTask))
          || (resolvedExecution !== undefined && hasExecutedEvidence(resolvedExecution)))
        : (sawExplicitTarget
          ? (preflightTargetPool.length === 0 || preflightTargetPool.some((candidate) => hasExecutedEvidence(candidate)))
          : !preflightTargetPool.some((candidate) => !hasExecutedEvidence(candidate))))
    ) {
      return false;
    }
    const conditionalAuthorized = conditionalNotExecutedZh;
    const hasContinueIntent = unconditionalContinue || conditionalAuthorized;
    if (mode === 'continue') return hasContinueIntent;

    const targetRefZh = '(?:之前|刚才|上次|本|该|这(?:个|条)|那(?:个|条)|原|旧)?(?:的)?(?:已?(?:阻塞|关闭|完成|失败)(?:的)?)?(?:任务|执行|流程)';
    const objectRefZh = `(?:它|${targetRefZh})`;
    const resolveZh = new RegExp(`(?:解阻|解决(?:一下)?阻塞|解除阻塞|排查(?:阻塞|原因)?并?(?:恢复|解决)|处理阻塞|恢复并?(?:执行|关闭|重新))\\s*${targetRefZh}|^(?:请|麻烦|帮我)?(?:把|将)${objectRefZh}(?:解阻|解除阻塞|恢复)`);
    const resolveEn = /\b(?:unblock|resolve(?:\s+the)?\s+blocker|diagnose\s+and\s+(?:recover|resume|resolve))\s+(?:(?:the|this|that|my|previous|blocked|failed|stopped|completed)\s+)*(?:task|job|run|execution)\b/i;
    const dispatchZh = new RegExp(`(?:派发|重新派发|启动)\\s*${targetRefZh}|^(?:请|麻烦|帮我)?(?:把|将)${objectRefZh}(?:派发|重新派发|启动)`);
    const dispatchEn = /\b(?:dispatch|re-?dispatch)\s+(?:(?:the|this|that|my|previous|blocked|failed|stopped|created)\s+)*(?:task|job|run|execution)\b/i;
    const organizeZh = new RegExp(`(?:整理|拆分|调整|修改)\\s*${targetRefZh}|^(?:请|麻烦|帮我)?(?:把|将)${objectRefZh}(?:整理|拆分|调整|修改)`);
    const organizeEn = /\b(?:organize|re-?organize|refine|split)\s+(?:(?:the|this|that|my|previous|blocked|failed|stopped|created)\s+)*(?:task|job|run|execution)\b/i;
    const closeZh = new RegExp(`(?:关闭|关掉|结项|收口|取消|停止)\\s*${targetRefZh}|^(?:请|麻烦|帮我)?(?:把|将)${objectRefZh}(?:解阻(?:并|后)|解除阻塞(?:并|后)|恢复(?:并|后))?(?:关闭|关掉|结项|收口|取消|停止)`);
    const closeEn = /\b(?:close|cancel|stop)\s+(?:(?:the|this|that|my|previous|blocked|failed|stopped|completed)\s+)*(?:task|job|run|execution)\b/i;
    const removeZh = new RegExp(`(?:移除|删除|删掉|清理)\\s*${targetRefZh}|^(?:请|麻烦|帮我)?(?:把|将)${objectRefZh}(?:移除|删除|删掉|清理)`);
    const removeEn = /\b(?:remove|delete)\s+(?:(?:the|this|that|my|previous|blocked|failed|stopped|completed|closed|cancelled)\s+)*(?:task|job|run|execution)\b/i;

    if (mode === 'resolve_blocker') {
      return hasContinueIntent
        || resolveZh.test(latestUtterance) || resolveEn.test(latestCommand)
        || closeZh.test(latestUtterance) || closeEn.test(latestCommand)
        || (hasTaskIdRef && (/(?:解阻|解除|排查阻塞|恢复并)/.test(latestUtterance) || /\b(?:unblock|resolve)\b/i.test(latestCommand)));
    }
    if (mode === 'dispatch') {
      return hasContinueIntent
        || dispatchZh.test(latestUtterance) || dispatchEn.test(latestCommand)
        || (hasTaskIdRef && (/(?:派发|重新派发|重跑|继续|恢复)/.test(latestUtterance) || /\b(?:dispatch|re-?dispatch|resume|continue)\b/i.test(latestCommand)));
    }
    if (mode === 'organize') {
      return organizeZh.test(latestUtterance) || organizeEn.test(latestCommand)
        || (hasTaskIdRef && (/(?:整理|拆分|调整|修改)/.test(latestUtterance) || /\b(?:organize|refine|split)\b/i.test(latestCommand)));
    }
    if (mode === 'close') {
      return closeZh.test(latestUtterance) || closeEn.test(latestCommand)
        || (hasTaskIdRef && (/(?:关闭|关掉|结项|收口|取消|停止)/.test(latestUtterance) || /\b(?:close|cancel|stop)\b/i.test(latestCommand)));
    }
    return removeZh.test(latestUtterance) || removeEn.test(latestCommand)
      || (hasTaskIdRef && (/(?:移除|删除|删掉|清理)/.test(latestUtterance) || /\b(?:remove|delete)\b/i.test(latestCommand)));
  }

  private explicitTaskResumer(
    interaction: ExplicitInteractionSnapshot,
    readSelectors?: Map<string, { readonly executionTaskId: string; readonly expectedOperationId?: string; readonly expectedExecutionEpoch?: number }>,
  ): (taskId: string) => Promise<unknown> {
    return async (rawTaskId) => {
      const { task, execution, ambiguous } = await this.explicitTaskTarget(interaction, rawTaskId);
      if (execution === undefined) {
        return {
          taskId: rawTaskId,
          title: task.title,
          status: task.state,
          continuation: 'blocked',
          publicationState: 'ambiguous',
          executionTaskIds: ambiguous,
          resultAvailable: false,
          blocker: {
            code: 'task.continue.ambiguous',
            reason: '存在多个关联执行记录，需明确指定执行任务标识',
            nextStep: '指定 exact taskId 或停止多余执行',
          },
        };
      }
      const allTasks = this.coordinator.taskSnapshots();
      const childExecutionsByParentId = await this.explicitChildExecutionsByParentId(allTasks);
      if (!this.isExplicitTaskContinuationAuthorized(interaction, task, execution, allTasks, childExecutionsByParentId)) {
        throw new UiRuntimeApiError(
          'task.continue.unauthorized',
          RUNTIME_OWNER,
          '当前请求未授权恢复或继续执行该任务。',
          '请先明确确认继续目标任务后重试',
          403,
        );
      }
      const selector = readSelectors?.get(rawTaskId) ?? readSelectors?.get(execution.taskId.value);
      if (selector !== undefined && (
        selector.executionTaskId !== execution.taskId.value
        || selector.expectedOperationId !== execution.operationId
        || selector.expectedExecutionEpoch !== execution.executionEpoch
      )) {
        return {
          taskId: rawTaskId,
          title: task.title,
          executionTaskId: execution.taskId.value,
          status: execution.state,
          continuation: 'blocked',
          blocker: {
            code: 'task.continue.stale-source',
            reason: '该任务的执行轮次在读取结果后已发生变化，当前操作已过期，请刷新后查看最新状态。',
            nextStep: execution.nextStep || '重新读取任务结果后再试',
          },
        };
      }
      if (['running', 'settling', 'admitted'].includes(execution.state)) {
        return {
          taskId: rawTaskId,
          title: task.title,
          executionTaskId: execution.taskId.value,
          status: execution.state,
          continuation: 'in-progress',
          publicationState: 'pending',
        };
      }
      if (execution.state === 'waiting' && execution.inputRequest !== undefined) {
        return {
          taskId: rawTaskId,
          title: task.title,
          executionTaskId: execution.taskId.value,
          status: execution.state,
          continuation: 'blocked',
          blocker: this.explicitTaskBlocker(execution) ?? {
            code: 'task.input-request.pending',
            reason: execution.currentState || '任务正在等待用户补充输入',
            nextStep: execution.nextStep || '先回答原问题或处理等待条件后再继续',
          },
        };
      }
      if (execution.state === 'succeeded') {
        const binding = publicOutputBindingFor(execution, this.options.organId);
        const result = selectProductOutput(await this.authoritativePublicOutputForTask(execution.taskId), binding);
        return {
          taskId: rawTaskId,
          title: task.title,
          executionTaskId: execution.taskId.value,
          status: execution.state,
          continuation: 'complete',
          publicationState: result.publication?.state ?? 'unavailable',
          resultAvailable: result.resultAvailable,
        };
      }
      try {
        const outcome = await this.continueTaskWithReceipt(execution.taskId, {
          ...(selector === undefined
            ? {}
            : selector.expectedOperationId === undefined
              ? { requireNoOperation: true }
              : { expectedOperationId: selector.expectedOperationId }),
          ...(selector?.expectedExecutionEpoch === undefined ? {} : { expectedExecutionEpoch: selector.expectedExecutionEpoch }),
          idempotencyKey: `explicit:${interaction.interactionId}:${interaction.inputRevision ?? 1}:${execution.taskId.value}`,
        });
        const updated = outcome.snapshot;
        if (outcome.continuation === 'complete' || updated.state === 'succeeded') {
          const binding = publicOutputBindingFor(this.coordinator.taskSnapshot(updated.taskId), this.options.organId);
          const result = selectProductOutput(await this.authoritativePublicOutputForTask(updated.taskId), binding);
          return {
            taskId: rawTaskId,
            title: task.title,
            executionTaskId: updated.taskId.value,
            status: updated.state,
            continuation: 'complete',
            publicationState: result.publication?.state ?? 'unavailable',
            resultAvailable: result.resultAvailable,
          };
        }
        if (outcome.continuation === 'blocked') {
          return {
            taskId: rawTaskId,
            title: task.title,
            executionTaskId: updated.taskId.value,
            status: updated.state,
            continuation: 'blocked',
            blocker: this.explicitTaskBlocker(this.coordinator.taskSnapshot(updated.taskId)) ?? {
              code: 'task.continue.not-released',
              reason: `继续执行未释放新轮次（当前状态：${updated.state}）`,
              nextStep: updated.nextStep || '查看任务详情后再试',
            },
          };
        }
        return {
          taskId: rawTaskId,
          title: task.title,
          executionTaskId: updated.taskId.value,
          status: updated.state,
          continuation: outcome.continuation,
        };
      } catch (error) {
        const latest = this.coordinator.taskSnapshot(execution.taskId);
        return {
          taskId: rawTaskId,
          title: task.title,
          executionTaskId: execution.taskId.value,
          status: latest.state,
          continuation: 'blocked',
          blocker: this.explicitTaskBlocker(latest) ?? {
            code: error instanceof UiRuntimeApiError ? error.code : 'task.continue.rejected',
            reason: error instanceof Error ? error.message : String(error),
            nextStep: latest.nextStep || '查看原任务受阻原因并处理后再继续',
          },
        };
      }
    };
  }

  private async resolveAuthorizedExplicitExecution(
    mode: 'continue' | 'organize' | 'dispatch' | 'resolve_blocker' | 'close' | 'remove',
    interaction: ExplicitInteractionSnapshot,
    rawTaskId: string,
    readSelectors?: Map<string, { readonly executionTaskId: string; readonly expectedOperationId?: string; readonly expectedExecutionEpoch?: number }>,
    turnCreatedTaskIds?: Set<string>,
    allowContinueVerifiedClose = false,
  ): Promise<
    | { readonly kind: 'ambiguous'; readonly response: Record<string, unknown> }
    | { readonly kind: 'stale'; readonly response: Record<string, unknown> }
    | {
        readonly kind: 'ready';
        readonly task: RuntimeTaskSnapshot;
        readonly execution: RuntimeTaskSnapshot;
        readonly selector?: { readonly executionTaskId: string; readonly expectedOperationId?: string; readonly expectedExecutionEpoch?: number };
      }
  > {
    const { task, execution, ambiguous } = await this.explicitTaskTarget(interaction, rawTaskId);
    if (execution === undefined) {
      return {
        kind: 'ambiguous',
        response: {
          taskId: rawTaskId,
          title: task.title,
          status: task.state,
          continuation: 'blocked',
          publicationState: 'ambiguous',
          executionTaskIds: ambiguous,
          resultAvailable: false,
          blocker: {
            code: 'task.manage.ambiguous',
            reason: '存在多个关联执行记录，需明确指定执行任务标识',
            nextStep: '指定 exact taskId 或清理多余执行',
          },
        },
      };
    }
    const turnCreated = turnCreatedTaskIds?.has(execution.taskId.value) === true
      && execution.operationId === undefined;
    const allTasks = this.coordinator.taskSnapshots();
    const childExecutionsByParentId = await this.explicitChildExecutionsByParentId(allTasks);
    const authorized = turnCreated
      || this.isExplicitTaskCommandAuthorized(mode, interaction, task, execution, allTasks, childExecutionsByParentId)
      || (allowContinueVerifiedClose
        && this.isExplicitTaskCommandAuthorized('continue', interaction, task, execution, allTasks, childExecutionsByParentId)
        && this.coordinator.diagnoseTask(execution.taskId).hasVerifiedDeliverable);
    if (!authorized) {
      throw new UiRuntimeApiError(
        mode === 'continue' ? 'task.continue.unauthorized' : 'task.manage.unauthorized',
        RUNTIME_OWNER,
        mode === 'continue' ? '当前请求未授权恢复或继续执行该任务。' : `当前请求未授权执行 ${mode} 操作。`,
        '请先明确确认目标任务及对应管理操作后重试',
        403,
      );
    }
    const selector = readSelectors?.get(rawTaskId) ?? readSelectors?.get(execution.taskId.value);
    if (selector !== undefined && (
      selector.executionTaskId !== execution.taskId.value
      || selector.expectedOperationId !== execution.operationId
      || selector.expectedExecutionEpoch !== execution.executionEpoch
    )) {
      return {
        kind: 'stale',
        response: {
          taskId: rawTaskId,
          title: task.title,
          executionTaskId: execution.taskId.value,
          status: execution.state,
          continuation: 'blocked',
          blocker: {
            code: 'task.continue.stale-source',
            reason: '该任务的执行轮次在读取结果后已发生变化，当前操作已过期，请重新诊断后再试。',
            nextStep: execution.nextStep || '重新读取任务状态后再试',
          },
        },
      };
    }
    return { kind: 'ready', task, execution, selector };
  }

  private explicitTaskOrganizer(
    interaction: ExplicitInteractionSnapshot,
    readSelectors?: Map<string, { readonly executionTaskId: string; readonly expectedOperationId?: string; readonly expectedExecutionEpoch?: number }>,
    turnCreatedTaskIds?: Set<string>,
  ): (input: { readonly taskId?: string; readonly title?: string; readonly directive?: string }) => Promise<unknown> {
    return async (input) => {
      if (input.taskId !== undefined) {
        const resolved = await this.resolveAuthorizedExplicitExecution('organize', interaction, input.taskId, readSelectors, turnCreatedTaskIds);
        if (resolved.kind !== 'ready') return resolved.response;
        const updated = this.updateTask(resolved.execution.taskId, {
          ...(input.title === undefined ? {} : { title: input.title }),
          ...(input.directive === undefined ? {} : { directive: input.directive }),
        });
        const snap = this.coordinator.taskSnapshot(updated.taskId);
        return {
          taskId: updated.taskId.value,
          executionTaskId: updated.taskId.value,
          title: snap.title,
          directive: snap.directive,
          status: snap.state,
          actionTaken: 'updated',
        };
      }
      const allTasks = this.coordinator.taskSnapshots();
      const childExecutionsByParentId = await this.explicitChildExecutionsByParentId(allTasks);
      if (!this.isExplicitTaskCommandAuthorized('organize', interaction, undefined, undefined, allTasks, childExecutionsByParentId)) {
        throw new UiRuntimeApiError(
          'task.manage.unauthorized',
          RUNTIME_OWNER,
          '当前请求未授权直接整理创建新任务。',
          '请明确要求整理或创建任务后重试',
          403,
        );
      }
      const created = await this.createTask({
        title: input.title!,
        directive: input.directive!,
      });
      const createdSnap = this.coordinator.taskSnapshot(created.taskId);
      readSelectors?.set(created.taskId.value, { executionTaskId: created.taskId.value });
      turnCreatedTaskIds?.add(created.taskId.value);
      return {
        taskId: created.taskId.value,
        executionTaskId: created.taskId.value,
        title: createdSnap.title,
        directive: createdSnap.directive,
        status: createdSnap.state,
        actionTaken: 'created',
      };
    };
  }

  private explicitTaskBlockerResolver(
    interaction: ExplicitInteractionSnapshot,
    readSelectors?: Map<string, { readonly executionTaskId: string; readonly expectedOperationId?: string; readonly expectedExecutionEpoch?: number }>,
  ): (input: { readonly taskId: string; readonly resolution?: string }) => Promise<unknown> {
    return async (input) => {
      const resolved = await this.resolveAuthorizedExplicitExecution('resolve_blocker', interaction, input.taskId, readSelectors);
      if (resolved.kind !== 'ready') return resolved.response;
      const outcome = await this.resolveTaskBlocker(resolved.execution.taskId, {
        ...(input.resolution === undefined ? {} : { resolution: input.resolution }),
      });
      readSelectors?.set(input.taskId, {
        executionTaskId: resolved.execution.taskId.value,
        ...(outcome.snapshot.operationId === undefined ? {} : { expectedOperationId: outcome.snapshot.operationId }),
        ...(outcome.snapshot.executionEpoch === undefined ? {} : { expectedExecutionEpoch: outcome.snapshot.executionEpoch }),
      });
      readSelectors?.set(resolved.execution.taskId.value, {
        executionTaskId: resolved.execution.taskId.value,
        ...(outcome.snapshot.operationId === undefined ? {} : { expectedOperationId: outcome.snapshot.operationId }),
        ...(outcome.snapshot.executionEpoch === undefined ? {} : { expectedExecutionEpoch: outcome.snapshot.executionEpoch }),
      });
      return {
        taskId: input.taskId,
        executionTaskId: resolved.execution.taskId.value,
        title: outcome.snapshot.title,
        status: outcome.snapshot.state,
        resolved: outcome.resolved,
        actionTaken: outcome.actionTaken,
        message: outcome.message,
        blockerCategory: outcome.diagnosis.blockerCategory,
        hasVerifiedDeliverable: outcome.diagnosis.hasVerifiedDeliverable,
        nextStep: outcome.snapshot.nextStep,
        allowedActions: outcome.snapshot.allowedActions,
      };
    };
  }

  private explicitTaskDispatcher(
    interaction: ExplicitInteractionSnapshot,
    readSelectors?: Map<string, { readonly executionTaskId: string; readonly expectedOperationId?: string; readonly expectedExecutionEpoch?: number }>,
    turnCreatedTaskIds?: Set<string>,
  ): (input: { readonly taskId: string; readonly prompt?: string }) => Promise<unknown> {
    return async (input) => {
      const resolved = await this.resolveAuthorizedExplicitExecution('dispatch', interaction, input.taskId, readSelectors, turnCreatedTaskIds);
      if (resolved.kind !== 'ready') return resolved.response;
      const { task, execution, selector } = resolved;
      if (['running', 'settling', 'admitted'].includes(execution.state)) {
        return {
          taskId: input.taskId,
          executionTaskId: execution.taskId.value,
          title: task.title,
          status: execution.state,
          continuation: 'in-progress',
        };
      }
      if (execution.state === 'created' || (input.prompt !== undefined && execution.allowedActions.includes('start'))) {
        await this.startExecution(execution.taskId, {
          prompt: input.prompt?.trim() || execution.input || execution.directive,
        });
        const startedSnap = this.coordinator.taskSnapshot(execution.taskId);
        return {
          taskId: input.taskId,
          executionTaskId: execution.taskId.value,
          title: startedSnap.title,
          status: startedSnap.state,
          continuation: 'released',
        };
      }
      const outcome = await this.continueTaskWithReceipt(execution.taskId, {
        ...(selector === undefined
          ? {}
          : selector.expectedOperationId === undefined
            ? { requireNoOperation: true }
            : { expectedOperationId: selector.expectedOperationId }),
        ...(selector?.expectedExecutionEpoch === undefined ? {} : { expectedExecutionEpoch: selector.expectedExecutionEpoch }),
        idempotencyKey: `explicit-dispatch:${interaction.interactionId}:${interaction.inputRevision ?? 1}:${execution.taskId.value}`,
      });
      return {
        taskId: input.taskId,
        executionTaskId: outcome.snapshot.taskId.value,
        title: outcome.snapshot.title,
        status: outcome.snapshot.state,
        continuation: outcome.continuation,
      };
    };
  }

  private explicitTaskCloser(
    interaction: ExplicitInteractionSnapshot,
    readSelectors?: Map<string, { readonly executionTaskId: string; readonly expectedOperationId?: string; readonly expectedExecutionEpoch?: number }>,
    turnCreatedTaskIds?: Set<string>,
  ): (input: { readonly taskId: string; readonly outcome: TaskCloseOutcome; readonly reason: string }) => Promise<unknown> {
    return async (input) => {
      const resolved = await this.resolveAuthorizedExplicitExecution(
        'close',
        interaction,
        input.taskId,
        readSelectors,
        turnCreatedTaskIds,
        input.outcome === 'succeeded',
      );
      if (resolved.kind !== 'ready') return resolved.response;
      const closed = await this.closeTask(resolved.execution.taskId, {
        outcome: input.outcome,
        reason: input.reason,
      });
      return {
        taskId: input.taskId,
        executionTaskId: resolved.execution.taskId.value,
        title: closed.snapshot.title,
        status: closed.snapshot.state,
        outcome: closed.outcome,
        reason: closed.reason,
        closedAt: closed.closedAt,
        ...(closed.diagnosis.deliverableSummary === undefined
          ? {}
          : { deliverableSummary: closed.diagnosis.deliverableSummary }),
      };
    };
  }

  private explicitTaskRemover(
    interaction: ExplicitInteractionSnapshot,
    readSelectors?: Map<string, { readonly executionTaskId: string; readonly expectedOperationId?: string; readonly expectedExecutionEpoch?: number }>,
    turnCreatedTaskIds?: Set<string>,
  ): (taskId: string) => Promise<unknown> {
    return async (rawTaskId) => {
      const resolved = await this.resolveAuthorizedExplicitExecution('remove', interaction, rawTaskId, readSelectors, turnCreatedTaskIds);
      if (resolved.kind !== 'ready') return resolved.response;
      const diagnosis = this.diagnoseTask(resolved.execution.taskId);
      if (diagnosis.hasUnknownMutatingEffect
        || diagnosis.state === 'blocked'
        || diagnosis.state === 'unknown'
        || ['admitted', 'running', 'settling'].includes(diagnosis.state)) {
        throw new RuntimeTaskControlError(
          'task.remove.requires-resolution-or-close',
          RUNTIME_OWNER,
          `任务当前处于 ${diagnosis.state}（${diagnosis.blockerCategory}），未解阻或未关闭前不能直接移除`,
          '先调用 task.resolve_blocker 解除阻塞或调用 task.close 关闭任务后再移除',
        );
      }
      const deleted = await this.deleteTask(resolved.execution.taskId);
      return {
        taskId: rawTaskId,
        executionTaskId: deleted.taskId,
        title: resolved.execution.title,
        status: 'deleted',
        deleted: true,
      };
    };
  }

  private explicitProjectSnapshotReader(interaction: ExplicitInteractionSnapshot):
    ((members?: readonly string[]) => Promise<unknown>) | undefined {
    const projectKey = this.options.projectKey;
    const roster = this.options.agentRoster;
    if (projectKey === undefined || roster === undefined
      || roster.filter(agent => managementRoleForAgent(agent) === 'project-lead').length !== 1
      || (interaction.workspace !== undefined && interaction.workspace.projectKey !== projectKey)) return undefined;

    const declared = roster.filter(agent => managementRoleForAgent(agent) !== 'ceo').map(agent => ({
      agent,
      memberRef: managementRoleForAgent(agent) === 'project-lead' ? this.defaultBoardOwner().actorId : agent.agentId,
    }));
    if (new Set(declared.map(member => member.memberRef)).size !== declared.length) return undefined;
    return async (requested) => {
      const selected = requested === undefined ? declared : requested.map(ref => {
        const matches = declared.filter(member => member.memberRef === ref);
        if (matches.length !== 1) {
          throw new UiRuntimeApiError('project.snapshot.member-unavailable', APP_OWNER,
            'member is absent or ambiguous in the authorized project roster', 'select an exact member from the project snapshot', 404);
        }
        return matches[0]!;
      });
      const observedAt = this.now().toISOString();
      const tasks = this.coordinator.taskSnapshots();
      const allocations = (this.options.journal?.replay() ?? []).flatMap(record =>
        record.kind === 'operation.prepared' ? [record.allocation] : []);
      const active = allocations.flatMap(allocation => {
        const task = tasks.find(task => task.taskId.value === allocation.taskId.value
          && task.operationId === allocation.operationId.value && task.executionEpoch === allocation.executionEpoch
          && (task.boardOwner === undefined || (task.boardOwner.scope === 'project' && task.boardOwner.projectId === projectKey))
          && (task.state === 'running' || task.state === 'settling'));
        return task === undefined ? [] : [{ allocation, task }];
      });
      const paths = this.readResources?.runtimePaths ?? this.options.runtimePaths;
      const sessionFacts = paths?.projectKey === projectKey && active.length > 0 ? await (async () => {
        try {
          const sessions = await new SessionStore(paths).list();
          return { sessions: await Promise.allSettled(sessions.map(async session => ({
            session, run: await readRunManifest(paths, session.sessionId),
          }))) };
        } catch {
          return { failure: 'session-store-unavailable' };
        }
      })() : { failure: 'session-source-unavailable' };
      const actor = interaction.actor;
      const requesterTasks = new Set<string>();
      let requesterSource: 'available' | 'identity-unavailable' | 'task-source-unavailable' =
        'identity-unavailable';
      if (actor?.kind === 'human' && actor.sourceKind === 'product-principal'
        && actor.sourceRef === this.options.principalOwner) {
        try {
          requesterSource = 'task-source-unavailable';
          const snapshots = await this.snapshotsWithIdentitySource();
          const identities = new Map(snapshots.map(task => [task.taskId.value, task.identitySource]));
          const interactions = this.explicitIntake.exportState().interactions.filter(candidate =>
            candidate.actor?.kind === 'human' && candidate.actor.sourceKind === 'product-principal'
            && candidate.actor.sourceRef === actor.sourceRef
            && candidate.confirmation?.intent === 'create'
            && (candidate.workspace === undefined || candidate.workspace.projectKey === projectKey));
          const refs = this.explicitInteractionTaskRefs(interactions, snapshots);
          for (const candidate of interactions) {
            const taskId = refs.get(candidate.interactionId)?.value;
            const source = taskId === undefined ? undefined : identities.get(taskId);
            const confirmation = candidate.confirmation;
            if (taskId !== undefined && source !== undefined && confirmation !== undefined
              && source.draftId === confirmation.draftId && source.inputRevision === confirmation.inputRevision
              && source.confirmationRef === confirmation.confirmationRef) requesterTasks.add(taskId);
          }
          for (const snapshot of snapshots) {
            const parentId = snapshot.executionLineage?.parentTaskId.value;
            if (parentId !== undefined && requesterTasks.has(parentId)) requesterTasks.add(snapshot.taskId.value);
          }
          if (this.options.taskIdentity !== undefined) requesterSource = 'available';
        } catch {
          requesterSource = 'task-source-unavailable';
        }
      }
      const currentTasks = new Map(this.coordinator.taskSnapshots().map(task => [task.taskId.value, task]));
      const sessionReadFailed = sessionFacts.sessions?.some(result => result.status === 'rejected'
        && (!(result.reason instanceof AppLifecycleError) || result.reason.code !== 'run-manifest-missing'));
      const summarize = (task: RuntimeTaskSnapshot) => ({
        taskId: task.taskId.value, title: task.title, state: task.state, updatedAt: task.updatedAt,
        requesterRelation: requesterTasks.has(task.taskId.value) ? 'same-requester' : 'unverified',
      });
      const members = selected.map(({ agent, memberRef }) => {
        const board = this.taskBoard({ scope: 'project', projectId: projectKey, actorId: memberRef });
        const executions = active.filter(({ allocation }) => allocation.configuredAgentId === agent.agentId).map(({ allocation, task }) => {
          const stillCurrent = currentTasks.get(task.taskId.value);
          if (stillCurrent === undefined || stillCurrent.operationId !== task.operationId || stillCurrent.executionEpoch !== task.executionEpoch
            || (stillCurrent.boardOwner !== undefined && (stillCurrent.boardOwner.scope !== 'project' || stillCurrent.boardOwner.projectId !== projectKey))
            || (stillCurrent.state !== 'running' && stillCurrent.state !== 'settling')) return undefined;
          const events = stillCurrent.recentEvents.filter(event => event.operationId === allocation.operationId.value
            && event.executionEpoch === allocation.executionEpoch);
          const activity = events.at(-1);
          const turns = new Set(events.flatMap(event => event.turnId === undefined ? [] : [event.turnId]));
          const matchingSessions = sessionFacts.sessions?.flatMap(result => result.status === 'fulfilled'
            && result.value.run.agentId === agent.agentId
            && result.value.run.scope.organId.value === this.options.organId.value
            && result.value.run.runtimeId === allocation.runtimeId
            && result.value.run.operationId.value === allocation.operationId.value
            && result.value.run.executionEpoch === allocation.executionEpoch
            && result.value.run.taskId.value === task.taskId.value ? [result.value.session] : []);
          const session = matchingSessions?.length === 1 ? matchingSessions[0] : undefined;
          return {
            ...summarize(stillCurrent), runtimeId: allocation.runtimeId, executionEpoch: allocation.executionEpoch,
            operationId: allocation.operationId.value, assignmentId: allocation.assignmentId,
            ...(turns.size === 1 ? { turnId: [...turns][0] } : {}),
            activity: activity === undefined ? null : { kind: activity.kind, state: activity.state, occurredAt: activity.occurredAt },
            session: session === undefined ? { state: 'unknown', reason: sessionFacts.failure
              ?? (matchingSessions?.length ? 'multiple-session-bindings'
                : sessionReadFailed ? 'session-binding-read-failed' : 'no-current-session-binding') } : {
              sessionId: session.sessionId, state: session.state, observedAt: session.records.at(-1)?.occurredAt,
            },
          };
        }).filter(entry => entry !== undefined);
        return {
          memberRef, configuredAgentId: agent.agentId, role: agent.roleId,
          status: executions.length > 0 ? 'busy' : 'unknown',
          ...(executions.length > 0 ? {} : { statusReason: 'member-runtime-presence-unbound' }),
          board: { current: board.current.map(entry => summarize(entry.task)), history: board.history.map(entry => summarize(entry.task)) },
          executions,
        };
      });
      return { projectKey, observedAt, members, requesterSource, coverage: 'configured-roster-and-bound-task-executions',
        unassigned: tasks.filter(task => task.boardOwner === undefined).map(summarize) };
    };
  }

  taskDashboard(taskId: TaskId, authoritativePublication?: PublicOutputPublicationProjection): RuntimeTaskDashboardView {
    try {
      const task = this.coordinatorOrQueuedTaskSnapshot(taskId);
      return runtimeTaskDashboard(task, this.mode, runtimeLivenessInput(task, this.now().toISOString()), authoritativePublication);
    } catch (error) {
      throw apiError(error);
    }
  }

  /**
   * Publish the exact retained-operation action only after the same source
   * selector used by the public resume boundary proves that this task/operation
   * pair has a unique committed predecessor. Reading a dashboard never resumes.
   */
  private async taskDashboardResumeAction(
    task: RuntimeTaskSnapshot,
    executionTaskId: TaskId | undefined,
  ): Promise<Pick<RuntimeTaskDashboardView, 'resumeTarget' | 'resumeIssue'>> {
    const source = this.boundProjectSource();
    const resolveRequest = this.resolveColdExecutionResumeRequest;
    if (resolveRequest === undefined || task.operationId === undefined) return {};
    if ((task.state !== 'waiting' && task.state !== 'blocked') || task.inputRequest !== undefined
      || task.executionRelease === 'released'
      || task.checkpoint?.recoveryOutcome === 'recovery-hold-effect-unknown') return {};
    if (executionTaskId === undefined) return { resumeIssue: {
      code: 'task.execution.ambiguous',
      message: '同一项目的这项任务有多条执行记录，无法确定要继续哪一条。',
      nextAction: '在任务列表中展开这项任务，选择要继续的执行。',
    } };
    try {
      if (source !== undefined) {
        await this.verifyControllableTaskTarget(executionTaskId, source.projectKey, this.mode);
      }
      await resolveRequest({ taskId: executionTaskId, operationId: id('operation', task.operationId) });
      return { resumeTarget: { taskId: executionTaskId.value, operationId: task.operationId } };
    } catch {
      return {};
    }
  }

  /**
   * The task dashboard plus the persisted plan this task belongs to, when it has
   * one. The plan is a durable read, so the HTTP read model is composed here and
   * the synchronous `taskDashboard` stays free of journal I/O for the internal
   * callers that only need task state.
   */
  async taskDashboardWithPlan(taskId: TaskId, agentSelection?: DecodedTaskAgentActivitySelectionQuery): Promise<RuntimeTaskDashboardView> {
    try {
      const { task, executionTaskId } = await this.taskSnapshotWithParentExecutionTarget(taskId);
      const withPublication = await this.taskDashboardWithPublication(taskId, task);
      const plan = await this.executionPlanForTask(taskId);
      const identity = await this.options.taskIdentity?.read({ organId: this.options.organId, taskId });
      const resumeAction = await this.taskDashboardResumeAction(task, executionTaskId);
      return {
        ...withPublication,
        ...(identity?.title === undefined ? {} : { semanticTitle: identity.title }),
        ...(plan === undefined ? {} : { plan }),
        ...resumeAction,
        taskPlanHistory: await this.boundTaskPlanHistory(taskId),
        agentActivity: await this.taskAgentActivityFor(this.boundProjectSource(), this.mode, taskId, agentSelection),
      };
    } catch (error) {
      throw apiError(error);
    }
  }

  // Main Topic needs published output and state, not plan/activity reads. Both
  // consumers project the same scoped execution snapshot with public output.
  private async taskDashboardWithPublication(taskId: TaskId, task: RuntimeTaskSnapshot): Promise<RuntimeTaskDashboardView> {
    const withCheckpoint = await this.withExactTaskCycleCheckpointRead(task);
    const publicOutput = await this.authoritativePublicOutputForTask(taskId);
    return runtimeTaskDashboard(withCheckpoint, this.mode,
      runtimeLivenessInput(withCheckpoint, this.now().toISOString()), publicOutput);
  }

  private async taskAgentActivityFor(
    source: ConfiguredProjectReadSource | undefined,
    mode: RuntimeMode,
    taskId: TaskId,
    selection?: DecodedTaskAgentActivitySelectionQuery,
  ): ReturnType<typeof readTaskAgentActivity> {
    if (selection !== undefined && !selection.ok) return { ok: false, failure: selection.failure };
    if (source === undefined) return { ok: false, failure: {
      code: 'agent-activity.scope-unavailable', ownerId: 'humanagent.app.ui-runtime.agent-activity',
      message: 'the serve-bound project has no configured runtime paths',
      nextAction: 'bind the canonical project runtime paths',
    } };
    const filePath = uiRuntimeControlJournalPath(uiRuntimeModeRoot(source.checkpointsRoot, mode));
    const controlJournal = openUiRuntimeOrganJournal(filePath);
    const bound = this.isBoundScope(source.projectKey, mode);
    const live: AssembleTaskAgentActivityRemainingSourcesOptions['live'] = bound ? {
      snapshot: this.coordinatorOrQueuedTaskSnapshot(taskId),
      inspectPool: () => this.coordinator.inspectTaskRuntimePool(taskId),
      currentLocations: this.coordinator.readTaskCurrentActivityLocations(taskId),
    } : undefined;
    return readTaskAgentActivity({
      taskId, query: selection?.ok ? selection.value : { taskId },
      taskJournal: readUiRuntimeTaskJournal(source.checkpointsRoot, mode), controlJournal,
      i2Journal: bound && this.options.i2History !== undefined
        ? this.options.i2History.journal : createJsonlI2JournalPort({ filePath, journal: controlJournal }),
      ...(live === undefined ? {} : { live }),
    });
  }

  /**
   * Reasoning plan history for the serve-bound project/mode. The bound
   * Dashboard GET carries no project/mode query, so the source is the
   * Config-derived bound source rather than a request value.
   */
  private async boundTaskPlanHistory(
    taskId: TaskId,
  ): Promise<RuntimeReadResult<RuntimeTaskPlanHistoryProjection>> {
    const source = this.boundProjectSource();
    if (source === undefined) {
      return { ok: false, failure: taskPlanHistoryReadFailure(taskId, 'the serve-bound project has no configured runtime paths') };
    }
    return this.taskPlanHistoryFor(source, this.mode, taskId);
  }

  /**
   * Reasoning plan history and the exact Runtime-accepted current selection for
   * one declared task scope.
   *
   * The Organ authority is the committed typed Task identity in that
   * source/mode's one canonical control Journal. It is never borrowed from this
   * instance's Organ, a workspace name, or another project's Journal. When that
   * authority is absent or conflicting the read returns a typed failure; it
   * never degrades to the latest publication, the scheduling plan, or an empty
   * history. `current` comes from the committed Runtime current-state, so a
   * task that accepted v2 reports v2 even after v3 is published.
   */
  private async taskPlanHistoryFor(
    source: ConfiguredProjectReadSource,
    mode: RuntimeMode,
    taskId: TaskId,
  ): Promise<RuntimeReadResult<RuntimeTaskPlanHistoryProjection>> {
    const scope = { kind: 'task' as const, projectKey: source.projectKey, mode, taskId };
    const journal = openUiRuntimeOrganJournal(
      uiRuntimeControlJournalPath(uiRuntimeModeRoot(source.checkpointsRoot, mode)),
    );
    let taskScope: TaskIdentityScope;
    try {
      const identities = await new JsonlTaskIdentityJournal(journal).replay();
      const matches = identities.filter((identity) => identity.scope.taskId.value === taskId.value);
      const organIds = new Set(matches.map((identity) => identity.scope.organId.value));
      if (matches.length === 0 || organIds.size !== 1) {
        return {
          ok: false,
          failure: taskIdentityAuthorityFailure(taskId, source.projectKey, mode, organIds.size > 1),
        };
      }
      taskScope = matches[0]!.scope;
    } catch (error) {
      return {
        ok: false,
        failure: taskPlanHistoryReadFailure(
          taskId,
          `committed Task identity read failed: ${error instanceof Error ? error.message : String(error)}`,
        ),
      };
    }
    const plans = new TaskPlanRevisionConsumer(new JsonlTaskPlanRevisionJournal(journal));
    let current: TaskPlanHistoryCurrentRead;
    try {
      const accepted = await createJsonlRuntimeTaskCurrentStateJournal({ journal }).read(taskScope);
      current = accepted.state === 'unknown'
        ? { state: 'unknown', reason: accepted.reason }
        : accepted.value.currentPlan === undefined
          ? {
            state: 'unknown',
            reason: 'the committed Runtime current-state has no accepted TaskPlan selection',
          }
          : { state: 'known', value: accepted.value.currentPlan };
    } catch (error) {
      return {
        ok: false,
        failure: taskPlanHistoryReadFailure(
          taskId,
          `committed Runtime current-state read failed: ${error instanceof Error ? error.message : String(error)}`,
        ),
      };
    }
    return createTaskPlanHistoryReader(plans).read({ scope, taskScope, current });
  }

  /**
   * Reads the committed public publication for a task's current operation from
   * the authoritative task/cycle Organ Journal. The synchronous `taskDashboard`
   * stays free of journal I/O for internal callers, so the async HTTP read model
   * composes the durable read here. A read failure degrades to `unknown` while
   * retaining any already confirmed publication for the current binding.
   */
  private async authoritativePublicOutputForTask(taskId: TaskId): Promise<PublicOutputPublicationProjection | undefined> {
    const task = this.coordinatorOrQueuedTaskSnapshot(taskId);
    const binding = publicOutputBindingFor(task, this.options.organId);
    if (binding === undefined || binding.scope.cycleId === undefined) return undefined;
    const pending = task.publicOutput?.state === 'pending';
    try {
      const publication = await this.options.checkpointStoreFor(task.taskId, binding.scope.cycleId).readPublicOutputs(binding);
      const projected = toPublicOutputProjection(publication);
      return pending && projected !== undefined ? { ...projected, state: 'pending' } : projected;
    } catch {
      const retained = toPublicOutputProjection(task.publicOutput);
      return {
        state: 'unknown',
        commits: retained?.commits ?? [],
        ...(retained?.publicCommitWatermark === undefined ? {} : { publicCommitWatermark: retained.publicCommitWatermark }),
      };
    }
  }

  /**
   * The persisted plan a task belongs to, as a read-only display projection.
   * Absent when the task has no persisted plan.
   */
  async executionPlanForTask(taskId: TaskId): Promise<RuntimeTaskPlanProjection | undefined> {
    const snapshot = await this.executionPlanSnapshotForTask(taskId);
    return snapshot === undefined ? undefined : projectExecutionPlan(snapshot);
  }

  /**
   * The single production caller of the persisted plan control edge.
   *
   * The caller names the plan and the intent; `expectedPolicyRevision` is read
   * from the authoritative snapshot here and is never declared by the caller, and
   * the port re-checks it inside its own transaction. `expectedScheduleRevision`
   * is deliberately NOT sent: it is optional for these actions, and the schedule
   * revision moves on every applied control, so sending the freshly read value
   * would make an honest retry of the same request look like a `conflict`
   * instead of the durable `duplicate` the port already knows how to report. The
   * state guards inside the transaction (`invalid-state`) still decide whether the
   * transition is legal.
   */
  async controlExecutionPlan(
    subscriptionId: string,
    input: {
      readonly action: 'pause' | 'resume' | 'cancel-future';
      readonly idempotencyKey: string;
      readonly requestedAt: string;
    },
  ): Promise<SubscriptionControlReceipt> {
    const port = this.subscriptionControl;
    if (!port) {
      throw new UiRuntimeApiError(
        'execution-plan.control-unavailable',
        RUNTIME_OWNER,
        'execution plan control is not wired to the UI runtime',
        'start the UI runtime with the durable subscription control port',
        503,
      );
    }
    const snapshot = await this.subscriptionSnapshot(port, subscriptionId);
    if (snapshot === undefined) {
      throw new UiRuntimeApiError(
        'execution-plan.not-found',
        RUNTIME_OWNER,
        `no persisted execution plan: ${subscriptionId}`,
        'read the persisted execution plans before controlling one',
        404,
      );
    }
    try {
      return await port.control({
        subscriptionId,
        action: input.action,
        expectedPolicyRevision: snapshot.policy.policyRevision,
        idempotencyKey: input.idempotencyKey,
        requestedAt: input.requestedAt,
      });
    } catch (error) {
      if (error instanceof ContractError) {
        throw new UiRuntimeApiError(
          'execution-plan.invalid-request',
          RUNTIME_OWNER,
          error.message,
          'send a supported action, a non-empty idempotencyKey and a canonical requestedAt instant',
          400,
        );
      }
      throw apiError(error);
    }
  }

  /**
   * Resolve the persisted plan a task belongs to from durable links only. Two
   * links exist and no third registry is added:
   *   - a scheduled occurrence task is bound by the `OccurrenceClaimRecord.taskId`
   *     the scheduler claimed it with;
   *   - a confirmed requirement's own task is bound by the dispatch ledger entry,
   *     whose requirement id names the plan.
   */
  private async executionPlanSnapshotForTask(taskId: TaskId): Promise<SubscriptionSnapshot | undefined> {
    const port = this.subscriptionControl;
    if (!port) return undefined;
    for (const entry of this.dispatchLedger.values()) {
      if (entry.taskId.value !== taskId.value) continue;
      const envelope = this.requirementInbox.find(entry.draftId);
      if (!envelope) continue;
      const snapshot = await this.subscriptionSnapshot(port, subscriptionIdForRequirement(envelope.requirementId));
      if (snapshot !== undefined) return snapshot;
    }
    const identity = await this.options.taskIdentity?.read({ organId: this.options.organId, taskId });
    for (const snapshot of await port.list()) {
      if (snapshot.claims.some((claim) => claim.taskId.value === taskId.value)
        || (identity !== undefined && snapshot.subscription.goalId === identity.source.requirementId)) return snapshot;
    }
    return undefined;
  }

  /**
   * A deleted task must not leave a plan behind that keeps dispatching. The
   * mechanism is the plan's own control edge (`cancel-future`), not a second
   * lifecycle: a plan that is not `active` or `suspended` cannot dispatch, since
   * `assertOccurrenceClaimable` requires `active`, so those states are left as
   * they are and their durable cause is not overwritten.
   *
   * The task is deleted first, so a rejected delete (`task.busy`,
   * `task.not.found`) never destroys a schedule. The two journals have no shared
   * transaction, so a control failure after a successful delete is reported
   * explicitly instead of being swallowed.
   */
  private async cancelOrphanedExecutionPlan(taskId: TaskId, snapshot: SubscriptionSnapshot): Promise<void> {
    const port = this.subscriptionControl;
    if (!port) return;
    if (snapshot.subscription.state !== 'active' && snapshot.subscription.state !== 'suspended') return;
    const idempotencyKey = `plan-orphan-cancel:${taskId.value}`;
    try {
      await port.control({
        subscriptionId: snapshot.subscription.subscriptionId,
        action: 'cancel-future',
        expectedPolicyRevision: snapshot.policy.policyRevision,
        idempotencyKey,
        requestedAt: this.now().toISOString(),
      });
    } catch (error) {
      throw new UiRuntimeApiError(
        'execution-plan.orphan-cancel-failed',
        RUNTIME_OWNER,
        `task ${taskId.value} was deleted but its execution plan ${snapshot.subscription.subscriptionId} is still live: ${error instanceof Error ? error.message : String(error)}`,
        `cancel the orphaned plan through POST /api/plans/${encodeURIComponent(snapshot.subscription.subscriptionId)}/control`,
        409,
        undefined,
        error,
      );
    }
  }

  taskDetail(taskId: TaskId): TaskDetailProjection {
    try {
      return this.taskDetailProjection(this.coordinatorOrQueuedTaskSnapshot(taskId));
    } catch (error) {
      throw apiError(error);
    }
  }

  private taskDetailProjection(task: RuntimeTaskSnapshot): TaskDetailProjection {
    return projectTaskDetail({
        source: {
          state: task.state === 'failed' || task.state === 'blocked'
            ? 'error'
            : task.state === 'waiting'
              ? 'waiting'
              : task.state === 'running' || task.state === 'settling'
                ? 'running'
                : task.state === 'stopped'
                  ? 'stopped'
                  : task.state === 'stale'
                    ? 'stale'
                    : 'ready',
          label: runtimeTaskStateLabel(task.state),
          detail: task.nextStep,
          updatedAt: task.updatedAt,
        },
        task: {
          id: task.taskId,
          organId: this.options.organId,
          title: task.title,
          directive: task.directive,
          directiveRevision: task.directiveRevision,
          state: task.state,
          memoryScope: 'task',
        },
        currentState: task.currentState,
        priorInput: task.input,
        // `investigation` and `output` keep the legacy TaskDetail surface for
        // existing consumers. They are not committed public results: the real
        // unified public result is `productPublicOutput`. `task.output` is the
        // runtime's internal execution value and must never be rendered as the
        // public body.
        investigation: task.publicOutput === undefined || task.publicOutput.commits.length === 0
          ? []
          : task.events
              .map((event) => event.summary)
              .filter((summary) => summary.trim() !== '')
              .slice(-5),
        proposal: task.nextStep,
        nextAction: task.nextStep,
        requiredDecisions: task.state === 'waiting' && task.executionRelease === 'prepared'
          ? ['批准继续执行任务']
          : [],
        customInputAllowed: task.state === 'waiting',
        output: task.publicOutput === undefined || task.publicOutput.commits.length === 0
          ? undefined
          : {
            taskId: task.taskId,
            state: task.state === 'succeeded' || task.state === 'failed' || task.state === 'waiting'
              ? task.state
              : 'partial',
            summary: productResultText(selectProductOutput(toPublicOutputProjection(task.publicOutput))),
            result: {},
            artifactRefs: [],
            evidenceRefs: task.events.flatMap((event) => event.evidenceRefs),
          },
        observationRef: `task://${task.taskId.value}/observation`,
      });
  }

  async taskDetailWithIdentitySource(taskId: TaskId): Promise<TaskDetailProjection> {
    try {
      return this.taskDetailProjection(await this.taskSnapshotWithParentExecution(taskId));
    } catch (error) {
      throw apiError(error);
    }
  }

  observation(taskId: TaskId, selectedNodeId?: string, scopeRef?: string): PipelineObservationProjection {
    try {
      const task = this.coordinatorOrQueuedTaskSnapshot(taskId);
      const memoryContext = task.operationId
        ? this.memoryContexts.get(task.operationId)?.receipt
        : undefined;
      const interactionTraces = this.explicitBrainTraceRecords.filter(
        (trace) =>
          trace.semantic.taskRef === task.taskId.value
          || trace.semantic.taskRef === `task:${task.taskId.value}`
          || trace.semantic.scopeRef.includes(task.taskId.value),
      );
      return projectObservationBoundary(
        task,
        selectedNodeId,
        scopeRef,
        this.requirementAdmissions.get(task.taskId.value),
        toPublicOutputProjection(task.publicOutput),
        {
          binding: this.options.binding,
          availableToolNames: (this.options.providerTools ?? []).map((tool) => tool.toolId),
          ...(memoryContext === undefined ? {} : { memoryContext }),
          ...(interactionTraces.length === 0 ? {} : { interactionTraces }),
        },
      );
    } catch (error) {
      throw apiError(error);
    }
  }

  /**
   * The public trace of one task. It projects the runtime's own events, so every
   * entry carries the turn identity and occurrence time the provider binding
   * reported; a task with no provider event yet returns an empty real page
   * instead of a synthesized trace.
   */
  history(taskId: TaskId, query: InteractionHistoryQuery): InteractionHistoryResult {
    try {
      const task = this.coordinatorOrQueuedTaskSnapshot(taskId);
      return projectRuntimeTaskHistory(task, query);
    } catch (error) {
      if (error instanceof ContractError) {
        throw new UiRuntimeApiError(
          'history.query.invalid',
          APP_OWNER,
          error.message,
          'send a valid history query',
          400,
        );
      }
      throw apiError(error);
    }
  }

  // ---- Public scoped history reads (I4/I5) ----------------------------------

  private async resolveProjectCatalog(): Promise<ConfiguredProjectCatalog> {
    const resolver = this.readResources?.projectCatalog ?? this.options.projectCatalog;
    if (resolver === undefined) {
      throw new UiRuntimeApiError(
        'read.catalog-unavailable',
        APP_OWNER,
        'the UI runtime was started without a configured project catalog',
        'start the runtime through the serve entry that resolves configuration',
        503,
      );
    }
    return resolver();
  }

  private async findProjectSource(projectKey: string): Promise<ConfiguredProjectReadSource | undefined> {
    const catalog = await this.resolveProjectCatalog();
    const declared = catalog.projects.find((project) => project.projectKey === projectKey);
    if (declared !== undefined) return declared;
    const bound = this.boundProjectSource();
    if (bound?.projectKey !== projectKey) return undefined;
    const paths = this.readResources?.runtimePaths ?? this.options.runtimePaths;
    if (paths === undefined) return bound;
    try {
      const manifest = await resolveProjectSourceManifest(paths);
      return manifest.displayName === undefined ? bound : { ...bound, displayName: manifest.displayName };
    } catch {
      return bound;
    }
  }

  /**
   * Canonical source for the serve-bound project, derived from Config-owned
   * RuntimePaths. It keeps the bound project readable even if the manifest
   * catalog fails; it never scans a workspace for persistent state.
   */
  private boundProjectSource(): ConfiguredProjectReadSource | undefined {
    const paths = this.readResources?.runtimePaths ?? this.options.runtimePaths;
    if (paths === undefined || this.options.projectKey === undefined || paths.projectKey !== this.options.projectKey) return undefined;
    return {
      projectKey: paths.projectKey,
      workspaceCwd: paths.workspaceCwd,
      projectRoot: paths.projectRoot,
      checkpointsRoot: paths.checkpointsRoot,
    };
  }

  private isBoundScope(projectKey: string, mode: RuntimeMode): boolean {
    return this.options.projectKey === projectKey && this.mode === mode;
  }

  /**
   * The committed Task identities for one declared project/mode scope, read from
   * that scope's own canonical control Journal. A row in this scope never
   * borrows another instance's Organ: the replay is resolved from the same
   * `checkpointsRoot`/mode as the row. A missing identity leaves the row
   * unbound (absence, not a claim); a corrupt/unreadable identity Journal is
   * surfaced as a typed failure so it never degrades into a default binding.
   */
  private async scopeCommittedIdentities(
    source: ConfiguredProjectReadSource,
    mode: RuntimeMode,
  ): Promise<{ readonly byTaskId: ReadonlyMap<string, TaskIdentityRecord>; readonly failure?: RuntimeReadFailure }> {
    try {
      const journal = openUiRuntimeOrganJournal(
        uiRuntimeControlJournalPath(uiRuntimeModeRoot(source.checkpointsRoot, mode)),
      );
      const identities = await new JsonlTaskIdentityJournal(journal).replay();
      return { byTaskId: new Map(identities.map((identity) => [identity.scope.taskId.value, identity])) };
    } catch (error) {
      return {
        byTaskId: new Map(),
        failure: {
          code: 'read.identity-failed',
          ownerId: TASK_PLAN_HISTORY_OWNER,
          message: `committed Task identity read failed for ${source.projectKey}/${mode}: ${error instanceof Error ? error.message : String(error)}`,
          nextAction: 'restore the canonical task control Journal read for this scope',
        },
      };
    }
  }

  /** Row snapshot enriched with this scope's own committed identity and task-flow binding. */
  private snapshotWithScopeIdentity(
    snapshot: RuntimeTaskSnapshot,
    identity: TaskIdentityRecord | undefined,
  ): RuntimeTaskSnapshotInput {
    return {
      ...toRuntimeTaskSnapshotInput(snapshot),
      ...(identity === undefined
        ? {}
        : {
          identitySource: identity.source,
          ...(identity.title === undefined ? {} : { semanticTitle: identity.title }),
          ...(identity.taskFlow === undefined ? {} : { taskFlow: identity.taskFlow }),
        }),
    };
  }

  private async liveProjectRows(source: ConfiguredProjectReadSource, mode: RuntimeMode): Promise<{
    readonly rows: RuntimeProjectTaskReadRow[];
    readonly failure?: RuntimeReadFailure;
  }> {
    const { byTaskId, failure: identityFailure } = await this.scopeCommittedIdentities(source, mode);
    const subscriptions = await this.scopeSubscriptions(source, mode, byTaskId);
    const snapshots = await this.withExecutionReadFacts(this.coordinator.taskSnapshots().map((snapshot) =>
      this.snapshotWithScopeIdentity(snapshot, byTaskId.get(snapshot.taskId.value))), byTaskId, subscriptions.snapshots,
      source, this.options.checkpointStoreFor);
    const rows = taskRowsOf(snapshots, mode).map((task) => ({
      scope: { kind: 'task' as const, projectKey: source.projectKey, mode, taskId: task.taskId },
      task,
      basis: 'live-runtime' as const,
    }));
    const failure = identityFailure ?? subscriptions.failure;
    return failure === undefined ? { rows } : { rows, failure };
  }

  private async scopeSubscriptions(
    source: ConfiguredProjectReadSource,
    mode: RuntimeMode,
    identities: ReadonlyMap<string, TaskIdentityRecord>,
  ): Promise<{ snapshots: readonly SubscriptionSnapshot[]; failure?: RuntimeReadFailure }> {
    const identity = identities.values().next().value as TaskIdentityRecord | undefined;
    if (identity === undefined) return { snapshots: [] };
    try {
      const path = join(uiRuntimeModeRoot(source.checkpointsRoot, mode), 'subscriptions.jsonl');
      const port = new SubscriptionControlPort(new JsonlOrganJournal(path), { organId: identity.scope.organId }, path);
      return { snapshots: await port.list() };
    } catch (error) {
      return { snapshots: [], failure: {
        code: 'read.subscription-failed', ownerId: TASK_PLAN_HISTORY_OWNER,
        message: `subscription read failed: ${error instanceof Error ? error.message : String(error)}`,
        nextAction: 'restore the canonical subscription Journal read for this scope',
      } };
    }
  }

  private async withExecutionReadFacts(
    snapshots: readonly RuntimeTaskSnapshotInput[],
    identities: ReadonlyMap<string, TaskIdentityRecord>,
    subscriptions: readonly SubscriptionSnapshot[],
    liveSource?: ConfiguredProjectReadSource,
    checkpointStoreFor: (taskId: TaskId, cycleId: CycleId) => PublicOutputCheckpointStore = this.options.checkpointStoreFor,
  ): Promise<readonly RuntimeTaskSnapshotInput[]> {
    const lineage = executionLineageByChildId(snapshots, identities, subscriptions);
    return await Promise.all(snapshots.map(async (snapshot) => {
      const relation = lineage.get(snapshot.taskId.value);
      const target = liveSource === undefined ? undefined
        : await this.verifyControllableTaskTarget(snapshot.taskId, liveSource.projectKey, this.mode);
      const controlTarget = target === undefined ? undefined : { projectKey: target.projectKey, mode: this.options.mode };
      const withCheckpoint = await this.withExactTaskCycleCheckpointRead(snapshot, checkpointStoreFor);
      return {
        ...withCheckpoint,
        ...(relation === undefined ? {} : { executionLineage: relation }),
        ...(controlTarget === undefined ? {} : { controlTarget }),
      };
    }));
  }

  /**
   * A cold hydration reads the canonical control journal. Historical execution
   * checkpoints may instead be in the task's exact per-cycle journal. Read that
   * same task/cycle and operation epoch back without treating occurrence success
   * as public publication or crossing into another execution identity.
   */
  private async withExactTaskCycleCheckpointRead<
    T extends Pick<RuntimeTaskSnapshotInput, 'taskId' | 'state' | 'currentState' | 'nextStep' | 'operationId' | 'executionEpoch' | 'checkpoint' | 'error' | 'allowedActions'>,
  >(
    task: T,
    checkpointStoreFor: (taskId: TaskId, cycleId: CycleId) => PublicOutputCheckpointStore = this.options.checkpointStoreFor,
  ): Promise<T> {
    if (task.checkpoint !== undefined) return task;
    const cycleIdValue = (task as T & RuntimeTaskSnapshotWithCycle).cycleId;
    if (cycleIdValue === undefined || task.operationId === undefined || task.executionEpoch === undefined) return task;
    const cycleId = id('cycle', cycleIdValue);
    const taskScope: ScopeRef = { organId: this.options.organId, taskId: task.taskId, cycleId };
    const operationScope: ScopeRef = { ...taskScope, operationId: id('operation', task.operationId) };
    const store = checkpointStoreFor(task.taskId, cycleId);
    const latest = await store.readLatest(operationScope) ?? await store.readLatest(taskScope);
    if (latest === null) return task;
    const scope = latest.checkpoint.scope;
    const sameTaskCycle = scope.organId.value === taskScope.organId.value
      && scope.taskId?.value === task.taskId.value
      && scope.cycleId?.value === cycleId.value;
    const sameOperation = scope.operationId === undefined || scope.operationId.value === task.operationId;
    if (!sameTaskCycle || !sameOperation || latest.checkpoint.executionEpoch !== task.executionEpoch) return task;

    const checkpoint: NonNullable<RuntimeTaskSnapshotInput['checkpoint']> = {
      checkpointId: latest.checkpoint.id.value,
      seq: latest.checkpoint.seq,
      outcome: latest.checkpoint.outcome,
      summary: latest.checkpoint.summary,
    };
    const coldRecoveryClaim = task.state === 'blocked'
      && task.currentState === '进程已重启或缺少终态 checkpoint';
    if (!coldRecoveryClaim) return { ...task, checkpoint } as T;
    if (latest.checkpoint.outcome !== 'succeeded') {
      return {
        ...task,
        currentState: runtimeTaskStateLabel(latest.checkpoint.outcome as LifecycleState),
        nextStep: task.error?.nextAction ?? task.nextStep,
        checkpoint,
      } as T;
    }
    return {
      ...task,
      state: 'succeeded',
      currentState: runtimeTaskStateLabel('succeeded'),
      nextStep: '查看任务详情',
      allowedActions: ['start'],
      checkpoint,
      error: undefined,
    } as T;
  }

  private async readDurableInventory(
    source: ConfiguredProjectReadSource,
    mode: RuntimeMode,
  ): Promise<{
    readonly entries: readonly DurableTaskInventoryEntry[];
    readonly failures: readonly RuntimeReadFailure[];
    readonly admissions: ReadonlyMap<string, RequirementAdmissionObservation>;
  }> {
    const read = readUiRuntimeTaskJournal(source.checkpointsRoot, mode);
    if (read.failure !== undefined) return { entries: [], failures: [read.failure], admissions: new Map() };
    const inventory = await projectDurableTaskInventory({
      records: read.records,
      checkpointFor: (taskId, cycleId) => new FileCheckpointStore(
        uiRuntimeControlJournalPath(uiRuntimeModeRoot(source.checkpointsRoot, mode)),
      ),
      currentStateFor: () => createJsonlRuntimeTaskCurrentStateJournal({
        journal: openUiRuntimeOrganJournal(uiRuntimeControlJournalPath(uiRuntimeModeRoot(source.checkpointsRoot, mode))),
      }),
      inspectionStopFor: () => this.inspectionStopFor(source, mode),
    });
    return {
      entries: inventory.entries,
      failures: inventory.failures,
      admissions: durableRequirementAdmissionsFromRecords(read.records),
    };
  }

  private inspectionStopFor(
    source: ConfiguredProjectReadSource,
    mode: RuntimeMode,
  ): RuntimeInspectionStopCompletionReadPort | undefined {
    if (mode !== 'fake' && mode !== 'rcc') return undefined;
    const filePath = uiRuntimeControlJournalPath(uiRuntimeModeRoot(source.checkpointsRoot, mode));
    const journal = openUiRuntimeOrganJournal(filePath);
    const taskIdentity = new TaskIdentityConsumer(new JsonlTaskIdentityJournal(journal));
    const plans = new TaskPlanRevisionConsumer(new JsonlTaskPlanRevisionJournal(journal));
    const checkpoints = createJsonlCheckpointJournal({ filePath, journal });
    const artifactRoot = join(source.projectRoot, 'artifacts', 'ui-provider-evidence');
    const i2Journal = createJsonlI2JournalPort({ filePath, journal });
    const stop = createProductionInspectionStopPort({
      journal,
      journalPath: filePath,
      artifactRoot,
      taskIdentity,
      i2Journal,
      plans,
      checkpoints,
      clock: { now: this.now },
    });
    return { readStopCompletion: stop.readStopCompletion };
  }

  private async projectReadRows(
    source: ConfiguredProjectReadSource,
  ): Promise<{ rows: RuntimeProjectTaskReadRow[]; failures: RuntimeReadFailure[] }> {
    const rows: RuntimeProjectTaskReadRow[] = [];
    const failures: RuntimeReadFailure[] = [];
    for (const mode of READABLE_RUNTIME_MODES) {
      if (this.isBoundScope(source.projectKey, mode)) {
        const live = await this.liveProjectRows(source, mode);
        rows.push(...live.rows);
        if (live.failure !== undefined) failures.push(live.failure);
        continue;
      }
      const inventory = await this.readDurableInventory(source, mode);
      for (const failure of inventory.failures) failures.push(failure);
      const { byTaskId, failure: identityFailure } = await this.scopeCommittedIdentities(source, mode);
      if (identityFailure !== undefined) failures.push(identityFailure);
      const subscriptions = await this.scopeSubscriptions(source, mode, byTaskId);
      if (subscriptions.failure !== undefined) failures.push(subscriptions.failure);
      const snapshots = await this.withExecutionReadFacts(inventory.entries.map((entry) =>
        this.snapshotWithScopeIdentity(entry.snapshot, byTaskId.get(entry.snapshot.taskId.value))), byTaskId, subscriptions.snapshots,
        undefined, (taskId, cycleId) => new FileCheckpointStore(
          uiRuntimeTaskCheckpointPath(source.checkpointsRoot, mode, taskId, cycleId),
        ));
      for (const task of taskRowsOf(snapshots, mode)) {
        rows.push({
          scope: { kind: 'task', projectKey: source.projectKey, mode, taskId: task.taskId },
          task,
          basis: 'durable-history',
        });
      }
    }
    return { rows, failures };
  }

  private projectProjection(
    source: ConfiguredProjectReadSource,
    rows: readonly RuntimeProjectTaskReadRow[],
    failures: readonly RuntimeReadFailure[],
  ): RuntimeProjectReadProjection {
    return {
      surface: 'runtime-project',
      scope: { kind: 'project', projectKey: source.projectKey },
      label: source.displayName ?? basename(source.workspaceCwd),
      workspaceCwd: source.workspaceCwd,
      observedAt: this.now().toISOString(),
      tasks: rows,
      taskCount: rows.length,
      complete: failures.length === 0,
      failures,
    };
  }

  /** Public project read: one declared project's saved task inventory across modes. */
  async projectRead(projectKey: string): Promise<RuntimeReadResult<RuntimeProjectReadProjection>> {
    const source = await this.findProjectSource(projectKey);
    if (source === undefined) return { ok: false, failure: unknownProjectFailure(projectKey) };
    const { rows, failures } = await this.projectReadRows(source);
    return { ok: true, value: this.projectProjection(source, rows, failures) };
  }

  async projectRoster(projectKey: string): Promise<RuntimeReadResult<{
    readonly machine: string;
    readonly projectKey: string;
    readonly rosterState: 'configured' | 'not-initialized';
    readonly members: readonly {
      readonly memberId?: string;
      readonly memberName: string;
      readonly agentId: string;
      readonly roleId: string;
      readonly canonicalAddress: string;
      readonly systemPrompt?: string;
      readonly rolePrompt?: string;
      readonly provider?: string;
      readonly model?: string;
      readonly sessions: readonly { readonly sessionId: string; readonly state: string }[];
    }[];
  }>> {
    const source = await this.findProjectSource(projectKey);
    if (source === undefined) return { ok: false, failure: unknownProjectFailure(projectKey) };
    const boundProject = this.options.projectKey ?? 'default';
    const roster = source.projectKey === boundProject ? this.options.agentRoster : undefined;
    const storeSnapshot = this.controlRosterStore.readSnapshot();
    const storedMembers = storeSnapshot.projects[source.projectKey] ?? [];
    if ((!roster || roster.length === 0) && storedMembers.length === 0) {
      return { ok: true, value: { machine: this.machineName, projectKey: source.projectKey, rosterState: 'not-initialized', members: [] } };
    }
    const baseMembers = this.mergedRosterMembers(source.projectKey, storedMembers).map((member) => ({
      ...(member.memberId ? { memberId: member.memberId } : {}),
      memberName: member.memberName,
      agentId: member.agentId,
      roleId: member.roleId,
      canonicalAddress: formatCanonicalAgentAddress({ machine: this.machineName, project: source.projectKey, name: member.memberName }),
      ...(member.systemPrompt ? { systemPrompt: member.systemPrompt } : {}),
      ...(member.rolePrompt ? { rolePrompt: member.rolePrompt } : {}),
      ...(member.provider ? { provider: member.provider } : {}),
      ...(member.model ? { model: member.model } : {}),
      sessions: [],
    }));
    return {
      ok: true,
      value: {
        machine: this.machineName,
        projectKey: source.projectKey,
        rosterState: 'configured',
        members: baseMembers,
      },
    };
  }

  /**
   * Public system read: every visible configured project in the current control
   * root. `taskCount` is the sum of the returned project rows, never the current
   * instance `listTasks()` total. An explicitly requested bound project remains
   * available through projectRead, but system inventory does not add it back
   * after the catalog has excluded it.
   */
  async systemRead(): Promise<RuntimeSystemReadProjection> {
    const catalog = await this.resolveProjectCatalog();
    const failures: RuntimeReadFailure[] = catalog.failures.map((failure) => ({
      code: failure.code,
      ownerId: failure.ownerId,
      message: failure.message,
      nextAction: failure.nextAction,
    }));
    const projects: RuntimeProjectReadProjection[] = [];
    const sources = [...catalog.projects];
    const seenProjectKeys = new Set<string>();
    for (const source of sources) {
      if (seenProjectKeys.has(source.projectKey)) continue;
      seenProjectKeys.add(source.projectKey);
      const { rows, failures: projectFailures } = await this.projectReadRows(source);
      projects.push(this.projectProjection(source, rows, projectFailures));
      failures.push(...projectFailures);
    }
    return {
      surface: 'runtime-system',
      scope: { kind: 'system' },
      observedAt: this.now().toISOString(),
      runtime: this.status(),
      coverage: 'configured-projects-in-current-control-root',
      projects,
      taskCount: projects.reduce((total, project) => total + project.taskCount, 0),
      complete: failures.length === 0,
      failures,
    };
  }

  /**
   * Scoped task dashboard. The serve-bound project/mode uses the live runtime
   * facts; any other scope reads only durable history, so a persisted running
   * event is never reported as the current live execution.
   */
  async scopedTaskDashboard(
    taskId: TaskId,
    projectKey: string,
    mode: 'fake' | 'rcc',
    agentSelection?: DecodedTaskAgentActivitySelectionQuery,
  ): Promise<RuntimeReadResult<RuntimeTaskDashboardView>> {
    if (this.isBoundScope(projectKey, mode)) {
      try {
        return { ok: true, value: await this.taskDashboardWithPlan(taskId, agentSelection) };
      } catch (error) {
        return { ok: false, failure: readFailureFromError(error) };
      }
    }
    const source = await this.findProjectSource(projectKey);
    if (source === undefined) return { ok: false, failure: unknownProjectFailure(projectKey) };
    const inventory = await this.readDurableInventory(source, mode);
    const entry = inventory.entries.find((candidate) => candidate.snapshot.taskId.value === taskId.value);
    if (entry === undefined) {
      if (inventory.failures.length > 0) return { ok: false, failure: inventory.failures[0]! };
      return { ok: false, failure: unknownTaskFailure(taskId, projectKey, mode) };
    }
    const identities = await this.scopeCommittedIdentities(source, mode);
    if (identities.failure !== undefined) return { ok: false, failure: identities.failure };
    const identity = identities.byTaskId.get(taskId.value);
    return {
      ok: true,
      value: {
        ...runtimeTaskDashboard(entry.snapshot, mode),
        ...(identity?.title === undefined ? {} : { semanticTitle: identity.title }),
        taskPlanHistory: await this.taskPlanHistoryFor(source, mode, taskId),
        agentActivity: await this.taskAgentActivityFor(source, mode, taskId, agentSelection),
      },
    };
  }

  private async rawRecordsForTask(
    source: ConfiguredProjectReadSource,
    mode: RuntimeMode,
    taskId: TaskId,
    records: readonly UiRuntimeJournalRecord[],
  ): Promise<RuntimeRawRecordProjection[]> {
    const taskRecords = records
      .map((record, ordinal) => ({ record, ordinal }))
      .filter(({ record }) => journalRecordTaskId(record) === taskId.value);
    const raw: RuntimeRawRecordProjection[] = [];
    const checkpointCommittedAt = new Map<string, string>();
    let taskUpdatedAt: string | undefined;
    for (const { record } of taskRecords) {
      if (record.kind === 'task.created') taskUpdatedAt = record.createdAt;
      else if (record.kind === 'task.updated') taskUpdatedAt = record.updatedAt;
      else if (record.kind === 'operation.event') {
        taskUpdatedAt = record.event.occurredAt;
        if (record.event.kind === 'checkpoint.committed') checkpointCommittedAt.set(record.operationId.value, record.event.occurredAt);
      }
    }
    for (const { record, ordinal } of taskRecords) {
      const built = rawBuildForJournalRecord(record);
      if (built === undefined) continue;
      raw.push({
        ref: {
          projectKey: source.projectKey,
          mode,
          taskId,
          source: 'task-journal',
          ordinal,
          ...(built.operationId === undefined ? {} : { operationId: built.operationId }),
          ...(built.executionEpoch === undefined ? {} : { executionEpoch: built.executionEpoch }),
        },
        occurredAt: built.occurredAt,
        body: built.body,
        evidenceRefs: built.evidenceRefs,
      });
    }
    // The request's canonical control Journal is replayed once. It carries
    // every task's checkpoints, public output, grants and identity records, so
    // ordinals are taken from that replay before filtering and only checkpoint
    // records whose real scope matches this task/operation/epoch are projected.
    const controlJournal = await openUiRuntimeOrganJournal(
      uiRuntimeControlJournalPath(uiRuntimeModeRoot(source.checkpointsRoot, mode)),
    ).replay();
    const taskOperations = new Map<string, { readonly scope: ScopeRef; readonly executionEpoch: number }>();
    for (const { record } of taskRecords) {
      if (record.kind !== 'operation.started') continue;
      taskOperations.set(record.operationId.value, { scope: record.scope, executionEpoch: record.executionEpoch });
    }
    controlJournal.forEach((checkpointRecord, ordinal) => {
      if (checkpointRecord.kind !== 'checkpoint' || checkpointRecord.checkpoint === undefined) return;
      const checkpoint = checkpointRecord.checkpoint;
      if (checkpoint.scope.taskId === undefined || checkpoint.scope.taskId.value !== taskId.value) return;
      const operation = taskOperations.get(checkpoint.scope.operationId?.value ?? '');
      if (operation === undefined) return;
      if (checkpoint.scope.cycleId?.value !== operation.scope.cycleId?.value) return;
      if (checkpoint.executionEpoch !== operation.executionEpoch) return;
      const operationId = operation.scope.operationId?.value ?? '';
      const occurredAt = checkpointCommittedAt.get(operationId) ?? taskUpdatedAt;
      if (occurredAt === undefined) return;
      raw.push({
        ref: {
          projectKey: source.projectKey,
          mode,
          taskId,
          source: 'checkpoint-journal',
          ordinal,
          operationId,
          executionEpoch: checkpoint.executionEpoch,
          checkpointId: checkpoint.id.value,
        },
        occurredAt,
        body: {
          kind: 'checkpoint',
          checkpointId: checkpoint.id.value,
          seq: checkpoint.seq,
          outcome: checkpoint.outcome,
          summary: checkpoint.summary,
          evidenceRefs: checkpoint.evidenceRefs,
        },
        evidenceRefs: checkpoint.evidenceRefs,
      });
    });
    return raw;
  }

  private actionRecordsForTask(
    snapshot: RuntimeTaskSnapshot,
    projectKey: string,
    mode: RuntimeMode,
    taskId: TaskId,
    records: readonly UiRuntimeJournalRecord[],
  ): RuntimeTaskRecordsProjection['actions'] {
    const refByEvent = new Map<string, RuntimeStoredRecordRef>();
    records.forEach((record, ordinal) => {
      if (record.kind !== 'operation.event') return;
      refByEvent.set(`${record.operationId.value}:${record.event.seq}`, {
        projectKey,
        mode,
        taskId,
        source: 'task-journal',
        ordinal,
        operationId: record.operationId.value,
        executionEpoch: record.event.executionEpoch,
      });
    });
    const history = projectRuntimeTaskHistory(snapshot, { limit: Math.min(Math.max(snapshot.events.length, 1), 500) });
    if (!history.ok) return [];
    const actions: RuntimeTaskRecordsProjection['actions'][number][] = [];
    for (const entry of history.page.items) {
      const rawRef = refByEvent.get(`${entry.operationId.value}:${entry.seq}`);
      if (rawRef === undefined) continue;
      actions.push({ entry, rawRef });
    }
    return actions;
  }

  /**
   * Public scoped records read. `raw` returns the durable record bodies in
   * replay order with a stable per-source ordinal; `actions` returns the typed
   * interaction trace with the same `rawRef` origin. The cursor binds the exact
   * project/mode/task/view scope and the last returned record, so filtering
   * never renumbers the prefix and a foreign cursor is rejected.
   */
  async taskRecords(taskId: TaskId, input: {
    readonly projectKey: string;
    readonly mode: RuntimeMode;
    readonly view: 'actions' | 'raw';
    readonly limit: number;
    readonly cursor?: string;
  }): Promise<RuntimeReadResult<RuntimeTaskRecordsProjection>> {
    const source = await this.findProjectSource(input.projectKey);
    if (source === undefined) return { ok: false, failure: unknownProjectFailure(input.projectKey) };
    if (input.view !== 'actions' && input.view !== 'raw') {
      return {
        ok: false,
        failure: {
          code: 'records.view.invalid',
          ownerId: APP_OWNER,
          message: `records view must be actions or raw: ${String(input.view)}`,
          nextAction: 'request view=actions or view=raw',
        },
      };
    }
    let cursor: RecordsCursor | undefined;
    if (input.cursor !== undefined) {
      cursor = decodeRecordsCursor(input.cursor);
      if (cursor === undefined) {
        return {
          ok: false,
          failure: {
            code: 'records.cursor-invalid',
            ownerId: APP_OWNER,
            message: 'records cursor is not a decoded stored-record ref',
            nextAction: 'request the first records page without a cursor',
          },
        };
      }
      if (cursor.view !== input.view) {
        return {
          ok: false,
          failure: {
            code: 'records.cursor-scope-mismatch',
            ownerId: APP_OWNER,
            message: `records cursor belongs to the ${cursor.view} view`,
            nextAction: 'use a cursor returned for the same view',
          },
        };
      }
      const ref = cursor.ref;
      if (ref.projectKey !== input.projectKey || ref.mode !== input.mode || ref.taskId.scope !== 'task' || ref.taskId.value !== taskId.value) {
        return {
          ok: false,
          failure: {
            code: 'records.cursor-scope-mismatch',
            ownerId: APP_OWNER,
            message: 'records cursor belongs to a different project/mode/task scope',
            nextAction: 'use a cursor returned for the same task scope',
          },
        };
      }
    }
    const read = readUiRuntimeTaskJournal(source.checkpointsRoot, input.mode);
    if (read.failure !== undefined) return { ok: false, failure: read.failure };
    const scope = { kind: 'task' as const, projectKey: input.projectKey, mode: input.mode, taskId };
    if (input.view === 'raw') {
      const raw = await this.rawRecordsForTask(source, input.mode, taskId, read.records);
      if (raw.length === 0) return { ok: false, failure: unknownTaskFailure(taskId, input.projectKey, input.mode) };
      const page = paginateRecords(raw.map((record) => ({ ref: record.ref, record })), cursor, input.limit, 'raw');
      if (page.failure !== undefined) return { ok: false, failure: page.failure };
      return {
        ok: true,
        value: {
          surface: 'runtime-task-records',
          scope,
          observedAt: this.now().toISOString(),
          actions: [],
          raw: page.items.map((item) => item.record),
          ...(page.nextCursor === undefined ? {} : { nextCursor: page.nextCursor }),
          hasMore: page.hasMore,
        },
      };
    }
    const inventory = await this.readDurableInventory(source, input.mode);
    const entry = inventory.entries.find((candidate) => candidate.snapshot.taskId.value === taskId.value);
    const actions = entry === undefined
      ? []
      : this.actionRecordsForTask(entry.snapshot, input.projectKey, input.mode, taskId, read.records);
    if (actions.length === 0 && entry === undefined && inventory.failures.length > 0) {
      return { ok: false, failure: inventory.failures[0]! };
    }
    const page = paginateRecords(actions.map((action) => ({ ref: action.rawRef, action })), cursor, input.limit, 'actions');
    if (page.failure !== undefined) return { ok: false, failure: page.failure };
    return {
      ok: true,
      value: {
        surface: 'runtime-task-records',
        scope,
        observedAt: this.now().toISOString(),
        actions: page.items.map((item) => item.action),
        raw: [],
        ...(page.nextCursor === undefined ? {} : { nextCursor: page.nextCursor }),
        hasMore: page.hasMore,
      },
    };
  }

  /**
   * Resolves one task's durable history scope: the declared project source, the
   * task's own cycle journals (from its real operation records) and the organ
   * identity recorded there. A task that never existed fails explicitly; a task
   * that exists but has no committed cycle is a legal empty history.
   */
  private async resolveTaskHistoryJournals(
    taskId: TaskId,
    projectKey: string,
    mode: RuntimeMode,
  ): Promise<({ ok: true } & ResolvedTaskHistoryJournals) | { ok: false; failure: RuntimeReadFailure }> {
    const source = await this.findProjectSource(projectKey);
    if (source === undefined) return { ok: false, failure: unknownProjectFailure(projectKey) };
    const read = readUiRuntimeTaskJournal(source.checkpointsRoot, mode);
    if (read.failure !== undefined) return { ok: false, failure: read.failure };
    const taskRecords = read.records.filter((record) => journalRecordTaskId(record) === taskId.value);
    const live = this.isBoundScope(projectKey, mode)
      && this.coordinator.taskSnapshots().some((snapshot) => snapshot.taskId.value === taskId.value);
    const exists = taskRecords.some((record) => record.kind === 'task.created') || live;
    if (!exists) return { ok: false, failure: unknownTaskFailure(taskId, projectKey, mode) };
    const cycles: { readonly cycleId: CycleId; readonly organId: OrganId }[] = [];
    for (const record of taskRecords) {
      if (record.kind !== 'operation.started' || record.cycleId === undefined) continue;
      if (cycles.some((entry) => entry.cycleId.value === record.cycleId!.value)) continue;
      cycles.push({ cycleId: record.cycleId, organId: record.scope.organId });
    }
    const files = cycles.map((entry) => uiRuntimeTaskCheckpointPath(source.checkpointsRoot, mode, taskId, entry.cycleId));
    if (this.isBoundScope(projectKey, mode) && this.options.executionJournalPath !== undefined) {
      files.push(this.options.executionJournalPath);
    }
    // The App-owned task identity, plan history, and cold record reads all use
    // this canonical control Journal. It stays last in the read order so its
    // committed head stays authoritative, while the native cycle files keep
    // their existing per-cycle history.
    files.push(uiRuntimeControlJournalPath(uiRuntimeModeRoot(source.checkpointsRoot, mode)));
    return { ok: true, source, organId: cycles[0]?.organId ?? this.options.organId, files };
  }

  /**
   * Public scoped context history read. It resolves the task's own cycle
   * journals from the durable UI runtime journal and reads each through the
   * same JSONL context-history port the producer commits to. `currentContextCommitRef`
   * is the actual typed context head; a `contextViewRef` selects an older view
   * without moving the head. A read never appends or advances control state.
   */
  async taskContextHistory(
    taskId: TaskId,
    input: TaskContextHistoryQuery,
  ): Promise<RuntimeReadResult<RuntimeContextHistoryProjection>> {
    const resolved = await this.resolveTaskHistoryJournals(taskId, input.projectKey, input.mode);
    if (!resolved.ok) return { ok: false, failure: resolved.failure };
    const fingerprint = historyFingerprint([
      'context-history',
      input.projectKey,
      input.mode,
      taskId.value,
      input.agentRuntimeId ?? '',
      input.contextViewRef ?? '',
    ]);
    let cursor: HistoryCursor | undefined;
    if (input.cursor !== undefined) {
      cursor = decodeHistoryCursor(input.cursor);
      if (cursor === undefined) return { ok: false, failure: historyCursorFailure('context-history', 'invalid') };
      if (cursor.fp !== fingerprint) return { ok: false, failure: historyCursorFailure('context-history', 'scope') };
    }
    try {
      const scope: ScopeRef = { organId: resolved.organId, taskId };
      const ordered: {
        readonly f: number;
        readonly i: number;
        readonly view: ContextView;
        readonly replacement: ContextReplacement | null;
      }[] = [];
      let head: JournalCommitRef | null = null;
      for (let f = 0; f < resolved.files.length; f += 1) {
        const port = createJsonlContextHistoryPort({ filePath: resolved.files[f]! });
        const result = await port.readContextHistory({
          scope,
          limit: HISTORY_ENUMERATION_LIMIT,
          ...(input.agentRuntimeId === undefined ? {} : { agentRuntimeId: input.agentRuntimeId }),
        });
        if (result.currentContextCommitRef) head = result.currentContextCommitRef;
        const replacementByView = new Map(
          result.replacements.map((replacement) => [replacement.toContextViewRef, replacement]),
        );
        result.views.forEach((view, i) => {
          ordered.push({ f, i, view, replacement: replacementByView.get(view.contextViewRef) ?? null });
        });
      }
      const selected = input.contextViewRef === undefined
        ? ordered
        : ordered.filter((entry) => entry.view.contextViewRef === input.contextViewRef);
      let start = 0;
      if (cursor !== undefined) {
        const index = selected.findIndex((entry) => entry.f === cursor!.f && entry.i === cursor!.i);
        if (index < 0) return { ok: false, failure: historyCursorFailure('context-history', 'not-found') };
        start = index + 1;
      }
      const page = selected.slice(start, start + input.limit);
      const hasMore = start + page.length < selected.length;
      const last = page.at(-1);
      const value = projectRuntimeContextHistory({
        mode: input.mode,
        taskId,
        ...(head ? { currentContextCommitRef: toRuntimeCommitRef(head) } : {}),
        views: page.map((entry) => ({
          contextViewRef: entry.view.contextViewRef,
          executionEpoch: entry.view.executionEpoch,
          contextDigest: entry.view.contextDigest,
          checkpointId: entry.view.checkpoint.checkpointId.value,
          activeRefs: [...entry.view.activeRefs],
          omittedRefs: [...entry.view.omittedRefs],
        })),
        replacements: page
          .filter((entry) => entry.replacement !== null)
          .map((entry) => toRuntimeReplacement(entry.replacement as ContextReplacement)),
        ...(hasMore && last !== undefined
          ? { nextCursor: encodeHistoryCursor({ f: last.f, i: last.i, fp: fingerprint }) }
          : {}),
      });
      return { ok: true, value };
    } catch (error) {
      return { ok: false, failure: readFailureFromError(error) };
    }
  }

  /** Resolve only the committed Task identity in this source's canonical control Journal. */
  private async canonicalTaskIdentityScope(
    journal: JsonlOrganJournal,
    taskId: TaskId,
    family: 'checkpoint-history' | 'i2-history' | 'tool-observation' = 'checkpoint-history',
  ): Promise<RuntimeReadResult<TaskIdentityScope>> {
    try {
      const identities = (await new JsonlTaskIdentityJournal(journal).replay())
        .filter((identity) => identity.scope.taskId.value === taskId.value);
      if (identities.length === 0 || new Set(identities.map((identity) => identity.scope.organId.value)).size !== 1) {
        const targetLabel = family === 'i2-history' ? 'I2 history' : family === 'tool-observation' ? 'tool activity' : 'checkpoint history';
        return { ok: false, failure: {
          code: identities.length === 0 ? `${family}.scope-unavailable` : `${family}.scope-mismatch`,
          ownerId: APP_OWNER,
          message: `task ${taskId.value} has no unique committed Task identity in this canonical Journal`,
          nextAction: `restore the canonical Task identity before reading this task ${targetLabel}`,
        } };
      }
      return { ok: true, value: identities[0]!.scope };
    } catch (error) {
      return { ok: false, failure: readFailureFromError(error) };
    }
  }

  /**
   * Canonical readonly checkpoint composition. The canonical committed Journal
   * stays the only source of checkpoint identity and asset descriptors; the
   * reader never derives them from a UI request.
   */
  async taskCheckpointHistory(
    taskId: TaskId,
    input: TaskCheckpointHistoryQuery,
  ): Promise<RuntimeReadResult<RuntimeCheckpointReadProjection>> {
    const source = await this.findProjectSource(input.projectKey);
    if (source === undefined) return { ok: false, failure: unknownProjectFailure(input.projectKey) };
    const filePath = uiRuntimeControlJournalPath(uiRuntimeModeRoot(source.checkpointsRoot, input.mode));
    const journal = openUiRuntimeOrganJournal(filePath);
    const identity = await this.canonicalTaskIdentityScope(journal, taskId);
    if (!identity.ok) return identity;
    try {
      return await checkpointHistoryReaderAssembly(this.options.runtimePaths, source, input.mode, journal).read({
        scope: { kind: 'task', projectKey: input.projectKey, mode: input.mode, taskId },
        taskScope: identity.value,
        list: { limit: input.limit,
          ...(input.cursor === undefined ? {} : { cursor: input.cursor }),
          ...(input.directiveRevision === undefined ? {} : { directiveRevision: input.directiveRevision }),
          ...(input.executionEpoch === undefined ? {} : { executionEpoch: input.executionEpoch }),
          ...(input.cycleId === undefined ? {} : { cycleId: input.cycleId }),
          ...(input.occurrenceRef === undefined ? {} : { occurrenceRef: input.occurrenceRef }),
        },
        ...(input.viewed === undefined ? {} : { viewed: input.viewed }),
      });
    } catch (error) {
      return { ok: false, failure: readFailureFromError(error) };
    }
  }

  /**
   * Read the actual body of one committed checkpoint asset. The method reads the
   * canonical committed checkpoint first and only then reads the exact asset the
   * committed descriptor names, so no caller can select an arbitrary file.
   */
  async taskCheckpointAssetBody(
    taskId: TaskId,
    input: TaskCheckpointAssetBodyQuery,
  ): Promise<RuntimeReadResult<RuntimeCheckpointAssetBodyProjection>> {
    const source = await this.findProjectSource(input.projectKey);
    if (source === undefined) return { ok: false, failure: unknownProjectFailure(input.projectKey) };
    const filePath = uiRuntimeControlJournalPath(uiRuntimeModeRoot(source.checkpointsRoot, input.mode));
    const journal = openUiRuntimeOrganJournal(filePath);
    const identity = await this.canonicalTaskIdentityScope(journal, taskId);
    if (!identity.ok) return identity;
    const artifactsRoot = join(source.projectRoot, 'artifacts', 'ui-provider-evidence');
    try {
      const history = await checkpointHistoryReaderAssembly(this.options.runtimePaths, source, input.mode, journal).read({
        scope: { kind: 'task', projectKey: input.projectKey, mode: input.mode, taskId },
        taskScope: identity.value,
        list: { limit: 1 },
        viewed: {
          checkpointId: input.viewed.checkpointId,
          commitRef: { ...input.viewed.commitRef },
        },
      });
      if (!history.ok) return history;
      const viewed = history.value.viewed;
      if (viewed === null) {
        return { ok: false, failure: {
          code: 'checkpoint-asset.viewed-unavailable',
          ownerId: CHECKPOINT_ASSET_OWNER,
          message: `checkpoint ${input.viewed.checkpointId.value} has no canonical committed detail in this task`,
          nextAction: 'supply the exact committed checkpoint receipt and restore the canonical checkpoint detail reader',
        } };
      }
      const scope: Extract<RuntimeReadScope, { readonly kind: 'task' }> = {
        kind: 'task', projectKey: input.projectKey, mode: input.mode, taskId,
      };
      const asset = checkpointAssetForSelector(viewed, input.selector, identity.value);
      if (!asset.ok) return asset;
      // Reject a descriptor whose own task scope is not the canonical identity of
      // this task. The scope kept on the descriptor is the authority for the read.
      const assetTaskScope = asset.value.ref.scope;
      if (!sameTypedId(assetTaskScope.organId, identity.value.organId)
        || !sameTypedId(assetTaskScope.taskId, identity.value.taskId)) {
        return { ok: false, failure: {
          code: 'checkpoint-asset.scope-mismatch',
          ownerId: CHECKPOINT_ASSET_OWNER,
          message: `checkpoint asset belongs to task ${assetTaskScope.taskId?.value ?? '(unscoped)'} in ${assetTaskScope.organId.value}, not to ${taskId.value} in ${identity.value.organId.value}`,
          nextAction: 'read the asset from the task scope that owns it',
        } };
      }
      const bytes = await providerRawContentReader(filesystemProviderEvidenceSink(new ImmutableAssetStore(artifactsRoot))).read({
        scope: assetTaskScope, content: asset.value,
      });
      return { ok: true, value: {
        surface: 'runtime-checkpoint-asset-body',
        scope,
        checkpoint: viewed.identity,
        selector: input.selector,
        asset: asset.value,
        text: new TextDecoder('utf-8', { fatal: true }).decode(bytes),
      } };
    } catch (error) {
      return { ok: false, failure: readFailureFromError(error) };
    }
  }

  /**
   * Read-only I2 history reads. Every method resolves the exact task scope and
   * reads the injected I2 authority; none of them commit, publish, retry, steer
   * or advance the current position. `current` comes only from the
   * owner-provided resolver, never from committed history or an event count.
   */
  async taskBusinessCycles(
    taskId: TaskId,
    input: I2HistoryViewedQuery,
  ): Promise<RuntimeReadResult<RuntimeBusinessCycleHistoryProjection>> {
    return this.readI2(taskId, input, (reader, taskScope, scope) => reader.listBusinessCycles({
      taskScope,
      ...(scope === undefined ? {} : { scope }),
      limit: input.limit,
      ...(input.cursor === undefined ? {} : { cursor: input.cursor }),
      ...(input.viewed === undefined ? {} : { viewed: input.viewed }),
    }));
  }

  async taskBusinessCycle(
    taskId: TaskId,
    cycleId: string,
    scopeInput?: I2HistoryScopeInput,
  ): Promise<RuntimeReadResult<RuntimeBusinessCycleEntryProjection>> {
    return this.readI2(taskId, scopeInput, (reader, taskScope, scope) => reader.readBusinessCycle({
      taskScope,
      ...(scope === undefined ? {} : { scope }),
      cycleId,
    }));
  }

  async taskMilestoneReviews(
    taskId: TaskId,
    input: I2HistoryReviewQuery,
  ): Promise<RuntimeReadResult<RuntimeMilestoneReviewHistoryProjection>> {
    return this.readI2(taskId, input, (reader, taskScope, scope) => reader.listMilestoneReviews({
      taskScope,
      ...(scope === undefined ? {} : { scope }),
      limit: input.limit,
      ...(input.cursor === undefined ? {} : { cursor: input.cursor }),
      ...(input.cycleId === undefined ? {} : { cycleId: input.cycleId }),
      ...(input.milestoneId === undefined ? {} : { milestoneId: input.milestoneId }),
    }));
  }

  async taskInspectionOccurrences(
    taskId: TaskId,
    input: I2HistoryViewedQuery,
  ): Promise<RuntimeReadResult<RuntimeInspectionOccurrenceHistoryProjection>> {
    return this.readI2(taskId, input, (reader, taskScope, scope) => reader.listInspectionOccurrences({
      taskScope,
      ...(scope === undefined ? {} : { scope }),
      limit: input.limit,
      ...(input.cursor === undefined ? {} : { cursor: input.cursor }),
      ...(input.viewed === undefined ? {} : { viewed: input.viewed }),
    }));
  }

  async taskInspectionOccurrence(
    taskId: TaskId,
    occurrenceId: string,
    scopeInput?: I2HistoryScopeInput,
  ): Promise<RuntimeReadResult<RuntimeInspectionOccurrenceEntryProjection>> {
    return this.readI2(taskId, scopeInput, (reader, taskScope, scope) => reader.readInspectionOccurrence({
      taskScope,
      ...(scope === undefined ? {} : { scope }),
      occurrenceId,
    }));
  }

  async taskInspectionComparison(
    taskId: TaskId,
    left: string,
    right: string,
    scopeInput?: I2HistoryScopeInput,
  ): Promise<RuntimeReadResult<RuntimeInspectionComparisonProjection>> {
    return this.readI2(taskId, scopeInput, (reader, taskScope, scope) => reader.compareInspections({
      taskScope,
      ...(scope === undefined ? {} : { scope }),
      left,
      right,
    }));
  }

  private async readI2<T>(
    taskId: TaskId,
    scopeInput: I2HistoryScopeInput | undefined,
    run: (
      reader: I2HistoryReader,
      taskScope: ScopeRef,
      scope: Extract<RuntimeReadScope, { readonly kind: 'task' }> | undefined,
    ) => Promise<T>,
  ): Promise<RuntimeReadResult<T>> {
    const rawProjectKey = scopeInput?.projectKey;
    const rawMode = scopeInput?.mode;
    if (rawProjectKey === undefined && rawMode === undefined) {
      const reader = this.i2Reader;
      if (reader === undefined) return { ok: false, failure: i2UnavailableFailure() };
      const taskScope: ScopeRef = { organId: this.options.organId, taskId };
      try {
        return { ok: true, value: await run(reader, taskScope, undefined) };
      } catch (error) {
        return { ok: false, failure: readFailureFromError(error) };
      }
    }
    const projectKey = rawProjectKey?.trim();
    if (!projectKey || (rawMode !== 'fake' && rawMode !== 'rcc')) {
      return {
        ok: false,
        failure: {
          code: 'read.scope.invalid',
          ownerId: APP_OWNER,
          message: 'scoped I2 history requires both projectKey and mode=fake|rcc',
          nextAction: 'send projectKey=<declared projectKey>&mode=fake|rcc, or omit both for the legacy route',
        },
      };
    }
    try {
      const source = await this.findProjectSource(projectKey);
      if (source === undefined) return { ok: false, failure: unknownProjectFailure(projectKey) };
      const canonicalProjectKey = source.projectKey;
      const filePath = uiRuntimeControlJournalPath(uiRuntimeModeRoot(source.checkpointsRoot, rawMode));
      const journal = openUiRuntimeOrganJournal(filePath);
      const identity = await this.canonicalTaskIdentityScope(journal, taskId, 'i2-history');
      if (!identity.ok) return identity;
      const currentPosition = this.isBoundScope(canonicalProjectKey, rawMode)
        ? this.options.i2History?.currentPosition
        : undefined;
      const reader = createI2HistoryReader({
        journal: createJsonlI2JournalPort({ filePath, journal }),
        ...(currentPosition === undefined ? {} : { currentPosition }),
      });
      const scope: Extract<RuntimeReadScope, { readonly kind: 'task' }> = {
        kind: 'task',
        projectKey: canonicalProjectKey,
        mode: rawMode,
        taskId,
      };
      return { ok: true, value: await run(reader, identity.value, scope) };
    } catch (error) {
      return { ok: false, failure: readFailureFromError(error) };
    }
  }

  private canStartProviderExecution(status: RuntimeStatusProjection): boolean {
    if (!this.connected) return false;
    const readiness = this.options.providerReadiness;
    if (readiness !== undefined) {
      return canStartProviderRequest(this.options.providerSource ?? 'rcc', readiness);
    }
    return status.state === 'ready' || status.state === 'degraded';
  }

  async releaseExecution(taskId: TaskId, operationId: OperationId): ReturnType<RuntimeTaskCoordinator['releaseExecution']> {
    // Waiting for an independent grant must retain the prepared allocation.
    // The coordinator still performs the full TG1 admission on actual release.
    if (!await this.executionAutoStartAllowed(taskId)) {
      throw new UiRuntimeApiError('execution-composition.owner-source-missing', APP_OWNER,
        'verified TG1 owner is absent; no Provider factory can run',
        'grant this Task before releasing its prepared operation', 409);
    }
    const released = await this.coordinator.releaseExecution(taskId, operationId);
    this.watchExecutionForImplicitWakeup(operationId);
    return released;
  }

  async releaseGrantedTaskExecution(taskId: TaskId): Promise<UiRuntimeGrantExecutionReceipt> {
    const view = (snapshot: RuntimeTaskSnapshot): CurrentExecutionView => {
      const { taskId, operationId, executionEpoch, state, allowedActions, nextStep, error } = snapshot;
      return { taskId, operationId, executionEpoch, state, allowedActions, nextStep, error };
    };
    let before: RuntimeTaskSnapshot;
    try {
      before = this.coordinator.taskSnapshot(taskId);
    } catch (error) {
      return { state: 'blocked', apiError: apiError(error).toBody() };
    }
    if (before.operationId === undefined) return { state: 'not-applicable' };
    const selector = { taskId, operationId: before.operationId, executionEpoch: before.executionEpoch };
    if (before.error !== undefined || before.state === 'blocked' || before.state === 'failed') {
      return { state: 'blocked', selector, current: view(before) };
    }
    if (before.state !== 'waiting') return { state: 'current', selector, current: view(before) };
    // Snapshot selects the current allocation; only the coordinator can decide
    // whether it is prepared and releasable. Never prepare or retry here.
    let state: 'released' | 'blocked' = 'released';
    let failure: UiRuntimeApiErrorBody | undefined;
    try {
      await this.releaseExecution(taskId, id('operation', before.operationId));
    } catch (error) {
      state = 'blocked';
      failure = apiError(error).toBody();
    }
    let after: RuntimeTaskSnapshot;
    try {
      after = this.coordinator.taskSnapshot(taskId);
    } catch (error) {
      return { state: 'blocked', selector, apiError: failure ?? apiError(error).toBody() };
    }
    if (after.operationId !== selector.operationId || after.executionEpoch !== selector.executionEpoch) {
      return { state: 'blocked', selector, apiError: failure ?? new UiRuntimeApiError(
        'execution.operation.changed', APP_OWNER, 'current execution changed while releasing the selected allocation',
        'read the current Task before issuing another control request', 409,
      ).toBody() };
    }
    return { state, selector, current: view(after), ...(failure === undefined ? {} : { apiError: failure }) };
  }

  async startExecution(
    taskId: TaskId,
    input: {
      readonly prompt: string;
      readonly orchestrate?: boolean;
      readonly expectedOperationId?: string;
      readonly expectedExecutionEpoch?: number;
      readonly requireNoOperation?: boolean;
    },
  ): Promise<{ readonly operationId: OperationId; readonly executionEpoch: number }> {
    try {
      const status = this.status();
      if (!this.canStartProviderExecution(status)) {
        const providerError = this.options.providerError;
        throw new UiRuntimeApiError(
          providerError?.code ?? `provider.readiness.${status.providerState}`,
          providerError?.ownerId ?? 'humanagent.provider-adapter',
          providerError?.message ?? `provider readiness is ${status.providerState}`,
          providerError?.nextAction ?? 'inspect provider readiness',
          409,
        );
      }
      this.activeContinuationParentGuards.get(taskId.value)?.();
      this.assertExpectedContinuationSource(taskId, input);
      const allocation = this.coordinator.prepareExecution(taskId, input);
      if (this.mode === 'fake') {
        const owner = this.options.principalOwner;
        if (owner !== undefined) {
          await this.grantTaskExecutionIfMissing(taskId, `fake-execution:${taskId.value}`, owner);
        }
      }
      this.activeContinuationParentGuards.get(taskId.value)?.();
      // Wait for the real admission/release edge before reporting the start, so
      // a denied start returns its typed error instead of a false 202. The
      // driver/Provider factory is created only after admission authorizes.
      await this.coordinator.releaseExecution(taskId, allocation.operationId);
      this.watchExecutionForImplicitWakeup(allocation.operationId);
      return { operationId: allocation.operationId, executionEpoch: allocation.executionEpoch };
    } catch (error) {
      throw apiError(error);
    }
  }

  /**
   * Open the one execution-time input request for this task.
   *
   * The implicit execution supplies only the model-owned semantic fact; this
   * facade binds it to the exact task and execution identity, lets the Runtime
   * mint the public request id and expected answer revision, and settles the
   * task into a visible waiting state. The request is the only public fact the
   * Dashboard and Task Detail read to render the answer control.
   */
  openTaskInputRequest(input: {
    readonly taskId: TaskId;
    readonly question: string;
    readonly schemaRef: string;
    readonly reason: string;
    readonly impact: string;
    readonly options?: readonly string[];
    readonly turnId: string;
    readonly operationId: string;
    readonly executionEpoch: number;
    readonly expiresAt?: string;
  }): import('../../../contracts/src/index.js').TaskInputRequest {
    try {
      return this.coordinator.openTaskInputRequest({
        taskId: input.taskId,
        question: input.question,
        schemaRef: input.schemaRef,
        reason: input.reason,
        impact: input.impact,
        ...(input.options === undefined ? {} : { options: input.options }),
        turnId: input.turnId,
        operationId: id('operation', input.operationId),
        executionEpoch: input.executionEpoch,
        ...(input.expiresAt === undefined ? {} : { expiresAt: input.expiresAt }),
      });
    } catch (error) {
      throw apiError(error);
    }
  }

  /**
   * Consume the exact answer for this task's open input request and continue
   * the same task with its next execution cycle. A foreign task, unknown or
   * already-consumed request, stale expected revision or empty answer is a
   * typed refusal; it never creates a task or starts a second continuation.
   */
  async answerTaskInputRequest(input: {
    readonly taskId: TaskId;
    readonly requestId: string;
    readonly answer: string;
    readonly expectedRevision: number;
  }): Promise<{
    readonly taskId: TaskId;
    readonly requestId: string;
    readonly inputRevision: number;
    readonly continuation: { readonly operationId: OperationId; readonly executionEpoch: number };
  }> {
    try {
      // A user-facing parent Task receives its child's relayed request. Resolve
      // the exact runtime owner before consuming the answer, so the typed
      // decision always continues the task that opened the request.
      const runtimeTaskId = await this.taskInputRequestRuntimeOwner(input.taskId, input.requestId);
      const result = await this.coordinator.answerTaskInputRequest({
        taskId: runtimeTaskId,
        requestId: input.requestId,
        answer: input.answer,
        expectedRevision: input.expectedRevision,
      });
      return {
        taskId: result.taskId,
        requestId: input.requestId,
        inputRevision: result.inputRevision,
        continuation: {
          operationId: result.operationId,
          executionEpoch: result.executionEpoch,
        },
      };
    } catch (error) {
      throw apiError(error);
    }
  }

  /**
   * Public confirmed-control facade for a Context correction. The bound App
   * assembly owns the journal path and principal; the caller supplies only the
   * confirmed business intent. After the real committed receipt is read back,
   * the Coordinator advances its live execution-epoch floor so the next fresh
   * allocation sits strictly above the committed transition.
   */
  async executeConfirmedTaskContextCorrection(
    request: ServiceContextCorrectionRequest,
  ): Promise<CommittedTaskContextCorrectionReceipt> {
    const callback = this.contextCorrectionPort;
    if (callback === undefined) {
      throw new RuntimeTaskControlError(
        'confirmed-control.context-correction-unbound',
        RUNTIME_OWNER,
        'the confirmed Context correction facade is not bound',
        'bind the launch execution composition before committing a confirmed correction',
      );
    }
    const receipt = await callback(request);
    this.synchronizeCommittedExecutionEpoch(request.taskScope.taskId, receipt.record.newExecutionEpoch);
    return receipt;
  }

  /**
   * Public confirmed-control facade for a checkpoint reentry (rewind or
   * forward). It mirrors the Context correction: the assembly owns the journal
   * path and principal, and the committed receipt advances the live epoch floor.
   */
  async executeConfirmedTaskCheckpointReentry(
    request: ServiceCheckpointReentryRequest,
  ): Promise<CommittedTaskCheckpointReentryReceipt> {
    const callback = this.checkpointReentryPort;
    if (callback === undefined) {
      throw new RuntimeTaskControlError(
        'confirmed-control.checkpoint-reentry-unbound',
        RUNTIME_OWNER,
        'the confirmed checkpoint reentry facade is not bound',
        'bind the launch execution composition before committing a confirmed reentry',
      );
    }
    const receipt = await callback(request);
    this.synchronizeCommittedExecutionEpoch(request.taskScope.taskId, receipt.record.newExecutionEpoch);
    return receipt;
  }

  private synchronizeCommittedExecutionEpoch(taskId: TaskId | undefined, committedExecutionEpoch: number): void {
    if (taskId === undefined) {
      throw new RuntimeTaskControlError(
        'confirmed-control.task-scope-missing',
        RUNTIME_OWNER,
        'the committed confirmed control carries no task scope',
        'supply the confirmed organ and task scope',
      );
    }
    this.coordinator.synchronizeCommittedExecutionEpoch(taskId, committedExecutionEpoch);
  }

  /**
   * Public cold-resume selector for one retained operation. The App adapter
   * checks Provider readiness and that the retained task exists, then delegates
   * business identity to the one canonical source selector. Runtime retains the
   * task-scoped admission/grant decision and the recovery responsibility on
   * every refusal: this method never mints a task, operation, effect or
   * fabricated capture, and reports success only after an actual release.
   */
  async resumeExecution(
    taskId: TaskId,
    input: {
      readonly operationId: OperationId;
      readonly expectedOperationId?: string;
      readonly expectedExecutionEpoch?: number;
      readonly requireNoOperation?: boolean;
    },
  ): Promise<UiRuntimeExecutionResumeReceipt> {
    try {
      const status = this.status();
      if (!this.canStartProviderExecution(status)) {
        const providerError = this.options.providerError;
        throw new UiRuntimeApiError(
          providerError?.code ?? `provider.readiness.${status.providerState}`,
          providerError?.ownerId ?? 'humanagent.provider-adapter',
          providerError?.message ?? `provider readiness is ${status.providerState}`,
          providerError?.nextAction ?? 'inspect provider readiness',
          409,
        );
      }
      // The retained task must exist before any selector runs; a missing task is
      // an explicit refusal, not a new allocation.
      this.activeContinuationParentGuards.get(taskId.value)?.();
      this.assertExpectedContinuationSource(taskId, input);
      const resolveRequest = this.resolveColdExecutionResumeRequest;
      if (resolveRequest === undefined) {
        throw new RuntimeTaskControlError(
          'cold-execution.selector-unbound',
          RUNTIME_OWNER,
          'the canonical cold execution resume selector is not bound',
          'bind resolveColdExecutionResumeRequest in the launch execution composition before resuming',
        );
      }
      const request = await resolveRequest({ taskId, operationId: input.operationId });
      this.activeContinuationParentGuards.get(taskId.value)?.();
      this.assertExpectedContinuationSource(taskId, input);
      this.watchExecutionForImplicitWakeup(input.operationId);
      const release = await this.coordinator.resumeExecution(taskId, input.operationId, request);
      if (release.state !== 'released') {
        throw new RuntimeTaskControlError(
          'cold-execution.resume-not-released',
          RUNTIME_OWNER,
          'the retained operation was not released; no Provider may start',
          'retain the recovery responsibility and resolve the original owner binding before resuming',
        );
      }
      const snapshot = this.coordinator.taskSnapshot(taskId);
      return {
        state: release.state,
        taskId: snapshot.taskId.value,
        operationId: input.operationId.value,
        businessTurnId: request.businessTurnId,
        ...(snapshot.executionEpoch === undefined ? {} : { executionEpoch: snapshot.executionEpoch }),
      };
    } catch (error) {
      throw apiError(error);
    }
  }

  /**
   * The production seam between the durable occurrence consumer and the real
   * execution coordinator. It creates or reuses the task for the immutable
   * occurrence binding, starts exactly the operation the occurrence was claimed
   * with, waits for the real terminal, and returns the durable terminal
   * production for the consumer's own lifecycle scope.
   *
   * There is no second verification truth: the returned verification and
   * checkpoint are derived from the checkpoint the coordinator really committed.
   */
  async admitScheduledOccurrence(input: {
    readonly claim: OccurrenceClaimRecord;
  }): Promise<UiRuntimeScheduledOccurrenceAdmission> {
    try {
      const prepared = await this.prepareScheduledOccurrence(bindingFromOccurrenceClaim(input.claim));
      const granted = prepared.terminalReuse
        || await this.executionAutoStartAllowed(prepared.task.taskId);
      return {
        state: granted ? 'ready' : 'waiting',
        taskId: prepared.task.taskId,
        operationId: prepared.allocation.operationId,
        executionEpoch: prepared.allocation.executionEpoch,
        message: prepared.terminalReuse
          ? 'scheduled occurrence already has an executed terminal effect ready for settlement'
          : granted
            ? 'scheduled occurrence has its exact child execution grant'
            : 'scheduled occurrence is prepared and waiting for its exact child execution grant',
        ...(this.options.projectKey === undefined
          ? {}
          : { controlTarget: { projectKey: this.options.projectKey, mode: this.mode } }),
      };
    } catch (error) {
      throw apiError(error);
    }
  }

  async executeScheduledOccurrence(input: {
    readonly occurrence: Occurrence;
    readonly policy: ExecutionPolicyDefinition;
    readonly claim: OccurrenceClaimRecord;
    readonly binding: OccurrenceTaskBinding;
    readonly scope: ScopeRef;
    readonly previousCheckpoint: Checkpoint | null;
  }): Promise<OccurrenceTerminalProduction> {
    try {
      const prepared = await this.prepareScheduledOccurrence(input.binding);
      const task = prepared.task;
      const started = prepared.allocation;
      if (!prepared.terminalReuse) {
        const status = this.status();
        if (!this.canStartProviderExecution(status)) {
          const providerError = this.options.providerError;
          throw new UiRuntimeApiError(
            providerError?.code ?? `provider.readiness.${status.providerState}`,
            providerError?.ownerId ?? 'humanagent.provider-adapter',
            providerError?.message ?? `provider readiness is ${status.providerState}`,
            providerError?.nextAction ?? 'inspect provider readiness',
            409,
          );
        }
        if (!await this.executionAutoStartAllowed(task.taskId)) {
          throw new UiRuntimeApiError(
            'scheduled-occurrence.grant-pending',
            APP_OWNER,
            `scheduled occurrence ${input.binding.occurrenceId} is prepared but has no exact child execution grant`,
            `grant task ${task.taskId.value} through its scoped control entry before retrying the occurrence`,
            409,
          );
        }
        const current = this.coordinator.taskSnapshot(task.taskId);
        if (current.state === 'waiting') await this.releaseExecution(task.taskId, started.operationId);
      }
      await this.awaitScheduledOccurrenceTerminal(started.operationId);
      const snapshot = this.coordinator.taskSnapshot(task.taskId);
      const committed = snapshot.checkpoint;
      if (committed === undefined) {
        throw new UiRuntimeApiError(
          'scheduled-occurrence.checkpoint-missing',
          RUNTIME_OWNER,
          `execution ${started.operationId.value} terminated without a committed checkpoint`,
          'inspect the execution terminal evidence before retrying the occurrence',
          409,
        );
      }
      return occurrenceTerminalProduction({
        binding: input.binding,
        claim: input.claim,
        policy: input.policy,
        scope: input.scope,
        previousCheckpoint: input.previousCheckpoint,
        committed: committed as CommittedExecutionCheckpoint,
      });
    } catch (error) {
      if (error instanceof OccurrenceTerminalError) {
        throw new UiRuntimeApiError(error.code, RUNTIME_OWNER, error.message, 'inspect the committed execution checkpoint', 409);
      }
      throw apiError(error);
    }
  }

  private async prepareScheduledOccurrence(binding: OccurrenceTaskBinding): Promise<{
    readonly task: RuntimeTaskSnapshot;
    readonly allocation: Pick<RuntimeExecutionAllocation, 'operationId' | 'executionEpoch'>;
    readonly terminalReuse: boolean;
  }> {
    const envelope = await this.scheduledOccurrenceEnvelope(binding);
    const prompt = envelope.normalizedInput;
    const title = `计划执行 ${binding.occurrenceId}`;
    const existing = this.coordinator.taskSnapshots().find((task) => task.taskId.value === binding.taskId.value);
    if (existing !== undefined && (existing.title !== title || existing.directive !== prompt)) {
      throw new UiRuntimeApiError(
        'scheduled-occurrence.task-identity-conflict',
        RUNTIME_OWNER,
        `occurrence task ${binding.taskId.value} already belongs to different task content`,
        'inspect the persisted occurrence task identity before dispatching it',
        409,
      );
    }
    const task = existing ?? this.coordinator.createTask({ taskId: binding.taskId, title, directive: prompt });
    await this.establishScheduledOccurrenceIdentity(binding, task.taskId, envelope);
    const principalOwner = this.options.principalOwner;
    if (principalOwner !== undefined && (this.mode === 'fake' || envelope.confirmedBy === principalOwner)) {
      await this.grantTaskExecutionIfMissing(
        task.taskId,
        `scheduled-occurrence:${binding.occurrenceId}:${task.taskId.value}`,
        principalOwner,
      );
    }
    const current = this.coordinator.taskSnapshot(task.taskId);
    if (
      current.state === 'succeeded'
      || current.state === 'failed'
      || current.state === 'stopped'
      || current.state === 'cancelled'
    ) {
      if (
        current.operationId !== binding.operationId.value
        || current.executionEpoch !== binding.executionEpoch
        || this.coordinator.operationTask(binding.operationId).value !== current.taskId.value
      ) {
        throw new UiRuntimeApiError(
          'scheduled-occurrence.execution-identity-conflict',
          RUNTIME_OWNER,
          `retained execution ${current.operationId ?? 'unknown'}@${current.executionEpoch ?? 'unknown'} does not match occurrence binding ${binding.operationId.value}@${binding.executionEpoch}`,
          'inspect the persisted occurrence claim before dispatching it',
          409,
        );
      }
      return {
        task: current,
        allocation: {
          operationId: id('operation', current.operationId),
          executionEpoch: current.executionEpoch,
        },
        terminalReuse: true,
      };
    }
    const allocation = this.coordinator.prepareExecution(task.taskId, {
      prompt,
      operationId: binding.operationId,
      ...this.defaultOrchestrate(),
    });
    if (allocation.operationId.value !== binding.operationId.value
      || allocation.executionEpoch !== binding.executionEpoch) {
      throw new UiRuntimeApiError(
        'scheduled-occurrence.execution-identity-conflict',
        RUNTIME_OWNER,
        `started execution ${allocation.operationId.value}@${allocation.executionEpoch} does not match occurrence binding ${binding.operationId.value}@${binding.executionEpoch}`,
        'inspect the persisted occurrence claim before dispatching it',
        409,
      );
    }
    return { task: this.coordinator.taskSnapshot(task.taskId), allocation, terminalReuse: false };
  }

  private async establishScheduledOccurrenceIdentity(
    binding: OccurrenceTaskBinding,
    taskId: TaskId,
    envelope: RequirementEnvelope,
  ): Promise<void> {
    const taskIdentity = this.options.taskIdentity;
    if (taskIdentity === undefined) return;
    const source = this.typedFinalRequirementFor(envelope);
    if (source === undefined) {
      throw new UiRuntimeApiError(
        'scheduled-occurrence.identity-source-missing',
        APP_OWNER,
        `scheduled occurrence ${binding.occurrenceId} has no exact typed requirement source`,
        'inspect the confirmed requirement and execution plan before dispatching the occurrence',
        409,
      );
    }
    await taskIdentity.establish({
      scope: { organId: this.options.organId, taskId },
      source: {
        requirementId: source.requirementId,
        inputRevision: source.inputRevision,
        draftId: source.draftId,
        draftRevisionVersion: source.draftRevisionVersion,
        draftRevisionHash: source.draftRevisionHash,
        confirmationRef: source.confirmationRef,
      },
      ...(envelope.title === undefined ? {} : { title: envelope.title }),
      ...(envelope.taskFlow === undefined ? {} : { taskFlow: envelope.taskFlow }),
    });
  }

  /**
   * The real business input for one execution plan. The plan carries only the
   * requirement identity, so the confirmed requirement envelope is the single
   * source of the prompt; a plan whose requirement is gone fails closed instead
   * of running a synthetic prompt.
   */
  private async scheduledOccurrenceEnvelope(binding: OccurrenceTaskBinding): Promise<RequirementEnvelope> {
    const plan = this.subscriptionControl === undefined ? undefined
      : await this.subscriptionSnapshot(this.subscriptionControl, binding.subscriptionId);
    const requirementId = plan?.subscription.goalId;
    const envelope = this.requirementInbox
      .exportState()
      .envelopes
      .find((candidate) => candidate.requirementId === requirementId);
    if (envelope === undefined || !envelope.normalizedInput.trim()) {
      throw new UiRuntimeApiError(
        'scheduled-occurrence.requirement-missing',
        RUNTIME_OWNER,
        `no confirmed requirement is retained for execution plan ${binding.subscriptionId}`,
        'inspect the persisted execution plan before dispatching it',
        409,
      );
    }
    return envelope;
  }

  private awaitScheduledOccurrenceTerminal(operationId: OperationId): Promise<void> {
    return new Promise<void>((resolve, reject) => {
      let settled = false;
      let unsubscribe: () => void = () => {};
      const finish = (): void => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        unsubscribe();
        resolve();
      };
      const timer = setTimeout(() => {
        if (settled) return;
        settled = true;
        unsubscribe();
        reject(new UiRuntimeApiError(
          'scheduled-occurrence.terminal-timeout',
          RUNTIME_OWNER,
          `execution ${operationId.value} did not reach a terminal state within ${SCHEDULED_OCCURRENCE_TERMINAL_TIMEOUT_MS}ms`,
          'inspect the running execution and the provider before retrying the occurrence',
          504,
        ));
      }, SCHEDULED_OCCURRENCE_TERMINAL_TIMEOUT_MS);
      if (typeof timer.unref === 'function') timer.unref();
      const isFinalTerminal = (event: RuntimeSseEvent): boolean =>
        event.kind === 'execution.terminal' && event.terminalPhase === 'final';
      try {
        const subscription = this.coordinator.subscribeReplay(operationId, undefined, (event) => {
          if (isFinalTerminal(event)) finish();
        });
        unsubscribe = subscription.unsubscribe;
        if (subscription.replay.some(isFinalTerminal)) finish();
      } catch (error) {
        clearTimeout(timer);
        reject(error);
      }
    });
  }

  async stop(taskId: TaskId): Promise<{ readonly state: string; readonly operationId?: string }> {
    try {
      return await this.coordinator.stop(taskId);
    } catch (error) {
      throw apiError(error);
    }
  }

  async retryStop(taskId: TaskId): Promise<{ readonly state: string; readonly operationId?: string }> {
    try {
      return await this.coordinator.retryStop(taskId);
    } catch (error) {
      throw apiError(error);
    }
  }

  private assertExpectedContinuationSource(
    taskId: TaskId,
    options?: {
      readonly expectedOperationId?: string;
      readonly expectedExecutionEpoch?: number;
      readonly requireNoOperation?: boolean;
    },
  ): RuntimeTaskSnapshot {
    const executionSnapshot = this.coordinator.taskSnapshot(taskId);
    if (options?.requireNoOperation === true
      && (executionSnapshot.operationId !== undefined || executionSnapshot.executionEpoch !== undefined)) {
      throw new UiRuntimeApiError(
        'task.continue.stale-source',
        RUNTIME_OWNER,
        '该任务的执行轮次已变化，当前操作已过期，请刷新后查看最新状态。',
        '刷新任务状态后再试',
        409,
      );
    }
    if (options?.expectedOperationId !== undefined
      && executionSnapshot.operationId !== options.expectedOperationId) {
      throw new UiRuntimeApiError(
        'task.continue.stale-source',
        RUNTIME_OWNER,
        '该任务的执行轮次已变化，当前操作已过期，请刷新后查看最新状态。',
        '刷新任务状态后再试',
        409,
      );
    }
    if (options?.expectedExecutionEpoch !== undefined
      && executionSnapshot.executionEpoch !== options.expectedExecutionEpoch) {
      throw new UiRuntimeApiError(
        'task.continue.stale-source',
        RUNTIME_OWNER,
        '该任务的执行轮次已变化，当前操作已过期，请刷新后查看最新状态。',
        '刷新任务状态后再试',
        409,
      );
    }
    return executionSnapshot;
  }

  private async resolveContinuationParentTaskId(
    taskId: TaskId,
    executionId: TaskId,
    explicitParentTaskId?: string,
  ): Promise<TaskId> {
    let authoritativeParentId: TaskId | undefined = taskId.value !== executionId.value ? taskId : undefined;
    if (authoritativeParentId === undefined) {
      const taskIdentity = this.options.taskIdentity;
      if (taskIdentity !== undefined && this.subscriptionControl !== undefined) {
        const snapshots = this.coordinator.taskSnapshots();
        const identities = new Map<string, TaskIdentityRecord>();
        await Promise.all(snapshots.map(async (snapshot) => {
          const identity = await taskIdentity.read({ organId: this.options.organId, taskId: snapshot.taskId });
          if (identity !== undefined) identities.set(snapshot.taskId.value, identity);
        }));
        const lineage = executionLineageByChildId(
          snapshots.map((snapshot) => toRuntimeTaskSnapshotInput(snapshot)),
          identities,
          await this.subscriptionControl.list(),
        );
        authoritativeParentId = lineage.get(executionId.value)?.parentTaskId;
      }
    }
    if (explicitParentTaskId !== undefined && explicitParentTaskId !== executionId.value) {
      if (authoritativeParentId === undefined || explicitParentTaskId !== authoritativeParentId.value) {
        throw new UiRuntimeApiError(
          'task.continue.parent-mismatch',
          RUNTIME_OWNER,
          '指定的父任务与该执行记录的归属不一致。',
          '请从原任务或刷新后的执行卡片重试',
          409,
        );
      }
    }
    return authoritativeParentId ?? executionId;
  }

  async recoverTask(
    taskId: TaskId,
    options?: {
      readonly operatorNote?: string;
      readonly expectedOperationId?: string;
      readonly expectedExecutionEpoch?: number;
      readonly requireNoOperation?: boolean;
    },
  ): Promise<RuntimeTaskSnapshotInput> {
    try {
      this.activeContinuationParentGuards.get(taskId.value)?.();
      this.assertExpectedContinuationSource(taskId, options);
      const recovered = await this.coordinator.recoverTask(taskId, {
        ...options,
        assertBeforeRecoveryCommit: () => this.activeContinuationParentGuards.get(taskId.value)?.(),
      });
      return toRuntimeTaskSnapshotInput(recovered);
    } catch (error) {
      throw apiError(error);
    }
  }

  /**
   * Continue an existing task using whichever host-sanctioned control action
   * matches its current durable state (`recover`, `resume`, or `start`).
   */
  async continueTask(
    taskId: TaskId,
    options?: {
      readonly expectedOperationId?: string;
      readonly expectedExecutionEpoch?: number;
      readonly idempotencyKey?: string;
      readonly parentTaskId?: string;
    },
  ): Promise<RuntimeTaskSnapshotInput> {
    return (await this.continueTaskWithReceipt(taskId, options)).snapshot;
  }

  private async continueTaskWithReceipt(
    taskId: TaskId,
    options?: {
      readonly expectedOperationId?: string;
      readonly expectedExecutionEpoch?: number;
      readonly requireNoOperation?: boolean;
      readonly idempotencyKey?: string;
      readonly parentTaskId?: string;
    },
  ): Promise<{
    readonly snapshot: RuntimeTaskSnapshotInput;
    readonly continuation: 'released' | 'in-progress' | 'complete' | 'blocked';
    readonly action?: 'recover' | 'resume' | 'start';
    readonly operationId?: string;
    readonly executionEpoch?: number;
  }> {
    try {
      const preAsyncSnapshots = new Map(
        this.coordinator.taskSnapshots().map((snapshot) => [
          snapshot.taskId.value,
          {
            state: snapshot.state,
            ...(snapshot.operationId === undefined ? {} : { operationId: snapshot.operationId }),
            ...(snapshot.executionEpoch === undefined ? {} : { executionEpoch: snapshot.executionEpoch }),
          },
        ]),
      );
      const resolved = await this.taskSnapshotWithParentExecutionTarget(taskId);
      if (resolved.executionTaskId === undefined) {
        throw new UiRuntimeApiError(
          'task.execution.ambiguous',
          RUNTIME_OWNER,
          '同一项目的这项任务有多条执行记录，无法确定要继续哪一条。',
          '在任务列表中展开这项任务，选择要继续的执行。',
          409,
        );
      }
      const executionId = resolved.executionTaskId;
      let resolvedParentIdForGuard: TaskId | undefined = options?.parentTaskId?.trim()
        ? id('task', options.parentTaskId.trim())
        : undefined;
      const assertPreAsyncParentUnchanged = (): void => {
        const watchedParents = new Map<string, TaskId>();
        if (executionId.value !== taskId.value) watchedParents.set(taskId.value, taskId);
        if (resolvedParentIdForGuard !== undefined && resolvedParentIdForGuard.value !== executionId.value) {
          watchedParents.set(resolvedParentIdForGuard.value, resolvedParentIdForGuard);
        }
        for (const [parentKey, parentTaskId] of watchedParents) {
          const preTarget = preAsyncSnapshots.get(parentKey);
          if (preTarget === undefined) continue;
          const currentTarget = this.coordinatorOrQueuedTaskSnapshot(parentTaskId);
          if (currentTarget.operationId !== preTarget.operationId
            || currentTarget.executionEpoch !== preTarget.executionEpoch
            || currentTarget.state !== preTarget.state) {
            throw new UiRuntimeApiError(
              'task.continue.stale-source',
              RUNTIME_OWNER,
              '该任务的执行轮次已变化，当前操作已过期，请刷新后查看最新状态。',
              '刷新任务状态后再试',
              409,
            );
          }
        }
      };
      assertPreAsyncParentUnchanged();
      const source = this.boundProjectSource();
      if (source !== undefined) {
        await this.verifyControllableTaskTarget(executionId, source.projectKey, this.mode);
      }
      const resolvedParentId = await this.resolveContinuationParentTaskId(taskId, executionId, options?.parentTaskId);
      resolvedParentIdForGuard = resolvedParentId;
      assertPreAsyncParentUnchanged();
      while (true) {
        const pending = this.inFlightTaskContinuations.get(executionId.value);
        if (pending === undefined) break;
        await pending.catch(() => {});
      }
      const idempotencyKey = options?.idempotencyKey?.trim();
      const cacheKey = idempotencyKey ? `${executionId.value}:${idempotencyKey}` : undefined;
      if (cacheKey !== undefined) {
        const cached = this.taskContinuationReceipts.get(cacheKey);
        if (cached !== undefined) {
          if (cached.expectedOperationId !== options?.expectedOperationId
            || cached.expectedExecutionEpoch !== options?.expectedExecutionEpoch) {
            throw new UiRuntimeApiError(
              'task.continue.stale-source',
              RUNTIME_OWNER,
              '该任务的执行轮次已变化，当前操作已过期，请刷新后查看最新状态。',
              '刷新任务状态后再试',
              409,
            );
          }
          return cached.result;
        }
      }
      const run = (async () => {
        this.activeContinuationParentGuards.set(executionId.value, assertPreAsyncParentUnchanged);
        try {
          const checkReadyToContinue = (expected?: {
          readonly expectedOperationId?: string;
          readonly expectedExecutionEpoch?: number;
          readonly requireNoOperation?: boolean;
        }): {
          readonly dashboard: ReturnType<UiRuntimeService['taskDashboard']>;
          readonly executionSnapshot: RuntimeTaskSnapshot;
        } => {
          assertPreAsyncParentUnchanged();
          const executionSnapshot = this.assertExpectedContinuationSource(executionId, expected);
          const dashboard = this.taskDashboard(executionId);
          if (dashboard.state === 'succeeded') {
            throw new UiRuntimeApiError(
              'task.already.succeeded',
              RUNTIME_OWNER,
              '已完成的任务不能从恢复继续入口重复发起；如需再次执行，请提交新请求。',
              '发起新请求以重新执行该任务',
              409,
            );
          }
          return { dashboard, executionSnapshot };
        };
        const preSync = preAsyncSnapshots.get(executionId.value);
        const preRequireNoOperation = options?.requireNoOperation === true
          || (options?.expectedOperationId === undefined
            && options?.expectedExecutionEpoch === undefined
            && preSync !== undefined
            && preSync.operationId === undefined
            && preSync.executionEpoch === undefined);
        const initialExpected = options?.expectedOperationId === undefined
          && options?.expectedExecutionEpoch === undefined
          && options?.requireNoOperation !== true
          && preSync !== undefined
          ? (preRequireNoOperation
            ? { requireNoOperation: true }
            : {
                ...(preSync.operationId === undefined ? {} : { expectedOperationId: preSync.operationId }),
                ...(preSync.executionEpoch === undefined ? {} : { expectedExecutionEpoch: preSync.executionEpoch }),
              })
          : options;
        const initial = checkReadyToContinue(initialExpected);
        const noOperationYet = (options?.expectedOperationId === undefined
          && options?.expectedExecutionEpoch === undefined
          && initial.executionSnapshot.operationId === undefined
          && initial.executionSnapshot.executionEpoch === undefined)
          || preRequireNoOperation;
        const effectiveExpected = {
          ...(noOperationYet ? { requireNoOperation: true } : {}),
          ...(options?.expectedOperationId === undefined
            ? (initial.executionSnapshot.operationId === undefined ? {} : { expectedOperationId: initial.executionSnapshot.operationId })
            : { expectedOperationId: options.expectedOperationId }),
          ...(options?.expectedExecutionEpoch === undefined && initial.executionSnapshot.executionEpoch === undefined
            ? {}
            : { expectedExecutionEpoch: options?.expectedExecutionEpoch ?? initial.executionSnapshot.executionEpoch }),
        };
        if (['running', 'settling', 'admitted'].includes(initial.dashboard.state)) {
          return {
            snapshot: toRuntimeTaskSnapshotInput(initial.executionSnapshot),
            continuation: 'in-progress' as const,
          };
        }
        if (initial.executionSnapshot.state === 'waiting' && initial.executionSnapshot.inputRequest !== undefined) {
          throw new UiRuntimeApiError(
            'task.input-request.pending',
            RUNTIME_OWNER,
            initial.executionSnapshot.currentState || '任务正在等待用户补充输入',
            initial.executionSnapshot.nextStep || '先回答原问题或处理等待条件后再继续',
            409,
          );
        }
        if (initial.dashboard.allowedActions.includes('recover')) {
          const recovered = await this.recoverTask(executionId, effectiveExpected);
          assertPreAsyncParentUnchanged();
          const recoveryOutcome = this.coordinator.taskSnapshot(executionId).checkpoint?.recoveryOutcome;
          const continuation = recovered.state === 'succeeded'
            ? ('complete' as const)
            : ['running', 'settling', 'admitted', 'waiting'].includes(recovered.state)
              && recoveryOutcome !== 'recovery-hold-effect-unknown'
              ? ('released' as const)
              : ('blocked' as const);
          return {
            snapshot: recovered,
            continuation,
            action: 'recover' as const,
            ...(recovered.operationId === undefined ? {} : { operationId: recovered.operationId }),
            ...(recovered.executionEpoch === undefined ? {} : { executionEpoch: recovered.executionEpoch }),
          };
        }
        const resumeAction = await this.taskDashboardResumeAction(initial.executionSnapshot, executionId);
        const refreshed = checkReadyToContinue(effectiveExpected);
        if (['running', 'settling', 'admitted'].includes(refreshed.dashboard.state)) {
          return {
            snapshot: toRuntimeTaskSnapshotInput(refreshed.executionSnapshot),
            continuation: 'in-progress' as const,
          };
        }
        if (resumeAction.resumeIssue !== undefined) {
          throw new UiRuntimeApiError(
            resumeAction.resumeIssue.code,
            RUNTIME_OWNER,
            resumeAction.resumeIssue.message,
            resumeAction.resumeIssue.nextAction,
            409,
          );
        }
        if (resumeAction.resumeTarget !== undefined) {
          const receipt = await this.resumeExecution(
            id('task', resumeAction.resumeTarget.taskId),
            {
              operationId: id('operation', resumeAction.resumeTarget.operationId),
              ...effectiveExpected,
            },
          );
          return {
            snapshot: toRuntimeTaskSnapshotInput(this.coordinator.taskSnapshot(executionId)),
            continuation: 'released' as const,
            action: 'resume' as const,
            operationId: receipt.operationId,
            ...(receipt.executionEpoch === undefined ? {} : { executionEpoch: receipt.executionEpoch }),
          };
        }
        if (refreshed.dashboard.allowedActions.includes('start')) {
          checkReadyToContinue(effectiveExpected);
          const snap = this.coordinator.taskSnapshot(executionId);
          const parent = snap.taskId.value === resolvedParentId.value
            ? snap
            : this.coordinator.taskSnapshot(resolvedParentId);
          const baselineSeq = snap.lastExecutionSeq ?? snap.directiveSeq ?? 0;
          const parentChanged = parent.taskId.value !== snap.taskId.value
            && parent.directiveSeq !== undefined
            && parent.directiveSeq > baselineSeq;
          const childChangedBySeq = snap.lastExecutionSeq !== undefined
            && snap.directiveSeq !== undefined
            && snap.directiveSeq > snap.lastExecutionSeq;
          const childChanged = childChangedBySeq
            || (snap.executedDirectiveRevision !== undefined
              && snap.directiveRevision > snap.executedDirectiveRevision);
          const directiveChanged = parentChanged || childChanged;
          const useParentDirective = parentChanged
            && (!childChanged || (parent.directiveSeq ?? 0) >= (snap.directiveSeq ?? 0));
          const currentDirective = useParentDirective
            ? ((parent.directive && parent.directive.trim()) || (snap.directive && snap.directive.trim()))
            : ((snap.directive && snap.directive.trim()) || (parent.directive && parent.directive.trim()));
          const prompt = directiveChanged
            ? (currentDirective || (snap.input && snap.input.trim()) || parent.input)
            : ((snap.input && snap.input.trim()) || currentDirective || parent.input);
          const receipt = await this.startExecution(executionId, {
            prompt,
            ...(snap.orchestrated === undefined ? {} : { orchestrate: snap.orchestrated }),
            ...effectiveExpected,
          });
          return {
            snapshot: toRuntimeTaskSnapshotInput(this.coordinator.taskSnapshot(executionId)),
            continuation: 'released' as const,
            action: 'start' as const,
            operationId: receipt.operationId.value,
            executionEpoch: receipt.executionEpoch,
          };
        }
        throw new UiRuntimeApiError(
          'task.not.continuable',
          RUNTIME_OWNER,
          `任务当前状态（${refreshed.dashboard.stateLabel}）不允许继续执行。`,
          refreshed.dashboard.nextStep || '查看任务详情',
          409,
        );
        } finally {
          if (this.activeContinuationParentGuards.get(executionId.value) === assertPreAsyncParentUnchanged) {
            this.activeContinuationParentGuards.delete(executionId.value);
          }
        }
      })();
      this.inFlightTaskContinuations.set(executionId.value, run);
      try {
        const result = await run;
        if (cacheKey !== undefined) {
          this.taskContinuationReceipts.set(cacheKey, {
            expectedOperationId: options?.expectedOperationId,
            expectedExecutionEpoch: options?.expectedExecutionEpoch,
            result,
          });
          if (this.taskContinuationReceipts.size > 256) {
            const oldestKey = this.taskContinuationReceipts.keys().next().value;
            if (oldestKey !== undefined) this.taskContinuationReceipts.delete(oldestKey);
          }
        }
        return result;
      } finally {
        if (this.inFlightTaskContinuations.get(executionId.value) === run) {
          this.inFlightTaskContinuations.delete(executionId.value);
        }
      }
    } catch (error) {
      throw apiError(error);
    }
  }

  eventsSince(operationId: OperationId, lastEventId?: string): readonly RuntimeSseEvent[] {
    try {
      return this.coordinator.eventsSince(operationId, lastEventId);
    } catch (error) {
      throw apiError(error);
    }
  }

  operationTask(operationId: OperationId): TaskId {
    try {
      return this.coordinator.operationTask(operationId);
    } catch (error) {
      throw apiError(error);
    }
  }

  subscribe(operationId: OperationId, listener: (event: RuntimeSseEvent) => void): () => void {
    try {
      return this.coordinator.subscribe(operationId, listener);
    } catch (error) {
      throw apiError(error);
    }
  }

  subscribeReplay(
    operationId: OperationId,
    lastEventId: string | undefined,
    listener: (event: RuntimeSseEvent) => void,
  ): { readonly replay: readonly RuntimeSseEvent[]; readonly unsubscribe: () => void } {
    try {
      return this.coordinator.subscribeReplay(operationId, lastEventId, listener);
    } catch (error) {
      throw apiError(error);
    }
  }

  /**
   * Task-scoped SSE binding: validate the queued or coordinated task and attach
   * to the task's durable event stream. Registering before the operation is
   * allocated keeps later turns and operation changes on the same stream.
   */
  subscribeTaskEvents(
    taskId: TaskId,
    lastEventId: string | undefined,
    listener: (event: RuntimeSseEvent) => void,
  ): { readonly replay: readonly RuntimeSseEvent[]; readonly unsubscribe: () => void } {
    try {
      this.coordinatorOrQueuedTaskSnapshot(taskId);
      return this.coordinator.subscribeTaskReplay(taskId, lastEventId, listener);
    } catch (error) {
      throw apiError(error);
    }
  }

  markDisconnected(): void {
    this.connected = false;
  }

  markConnected(): void {
    this.connected = true;
    this.scheduleImplicitConsumption();
  }

  attentionAudit(): { readonly published: readonly Attention[]; readonly resolved: readonly Attention[] } {
    return this.coordinator.attentionAudit();
  }

  async hydrate(): Promise<void> {
    await this.coordinator.hydrate();
    const stateRecord = await (this.options.interactionJournal ?? this.options.journal)?.findLastRecordMatching(
      (record): record is Extract<UiRuntimeJournalRecord, { readonly kind: 'explicit-brain.state' }> =>
        record.kind === 'explicit-brain.state',
    );
    const state = (stateRecord as { readonly state: unknown } | undefined)?.state;
    if (!state) return;
    const restored = state as RuntimeExplicitBrainJournalState;
    this.explicitIntake.restoreState(restored.intake);
    this.requirementInbox.restoreState(restored.inbox);
    this.confirmationLedger.restoreState(restored.confirmationLedger);
    this.requirementSubmissions.restoreSubmittedReceipts(restored.submittedSubmissions ?? []);
    this.requirementSubmissions.restoreFinalReceipts(
      (restored as RuntimeExplicitBrainJournalState & {
        readonly finalSubmissions?: readonly PersistedFinalSubmitReceipt[];
      }).finalSubmissions ?? [],
    );
    this.hiddenMainTopicRoundKeys.clear();
    const extraState = restored as RuntimeExplicitBrainJournalState & {
      readonly hiddenRoundKeys?: readonly string[];
      readonly implicitOrchestrationLimit?: number;
      readonly projectMembersByProject?: Record<string, readonly ProjectMemberRecord[]>;
    };
    for (const roundKey of extraState.hiddenRoundKeys ?? []) {
      if (typeof roundKey === 'string' && roundKey.length > 0) this.hiddenMainTopicRoundKeys.add(roundKey);
    }
    if (!this.hasFileControlRosterStore) {
      const currentSnapshot = this.controlRosterStore.readSnapshot();
      const restoredProjects = extraState.projectMembersByProject;
      const restoredLimit = extraState.implicitOrchestrationLimit;
      if (
        (restoredProjects && typeof restoredProjects === 'object' && Object.keys(currentSnapshot.projects).length === 0)
        || (typeof restoredLimit === 'number' && Number.isSafeInteger(restoredLimit) && restoredLimit >= 1 && currentSnapshot.implicitOrchestrationMaxRuntimes === undefined)
      ) {
        const journalKey = this.options.interactionJournal ?? this.options.journal;
        const syncOnly = createJournalSharedControlDomainRosterStore(journalKey);
        syncOnly.update((draft) => {
          if (draft.implicitOrchestrationMaxRuntimes === undefined && typeof restoredLimit === 'number' && Number.isSafeInteger(restoredLimit) && restoredLimit >= 1) {
            (draft as { implicitOrchestrationMaxRuntimes?: number }).implicitOrchestrationMaxRuntimes = restoredLimit;
          }
          if (restoredProjects && typeof restoredProjects === 'object') {
            for (const [projectKey, members] of Object.entries(restoredProjects)) {
              if (!draft.projects[projectKey] && Array.isArray(members)) {
                draft.projects[projectKey] = members.map((member) => ({ ...member }));
              }
            }
          }
        });
      }
      const synced = this.controlRosterStore.readSnapshot();
      if (synced.implicitOrchestrationMaxRuntimes !== undefined) {
        this.implicitOrchestrationLimit = synced.implicitOrchestrationMaxRuntimes;
        this.implicitConcurrencyCustomized = true;
      }
    } else {
      const fileSnapshot = this.controlRosterStore.readSnapshot();
      if (fileSnapshot.implicitOrchestrationMaxRuntimes !== undefined) {
        this.implicitOrchestrationLimit = fileSnapshot.implicitOrchestrationMaxRuntimes;
        this.implicitConcurrencyCustomized = true;
      }
    }
    this.explicitBrainTraceRecords.length = 0;
    this.explicitBrainTraceRecords.push(...(restored.decisionTraces ?? []).map((record) => record));
    this.dispatchLedger.clear();
    for (const entry of restored.dispatchLedger ?? []) {
      this.dispatchLedger.set(entry.draftId, entry);
    }
    this.requirementAdmissions.clear();
    for (const admission of restored.requirementAdmissions ?? []) {
      this.requirementAdmissions.set(admission.taskId.value, requirementAdmissionObservation(admission));
    }
    this.coordinator.restoreTaskInputRevisions(restored.taskInputRevisions ?? []);
    this.queuedRequirements.clear();
    const restoredInbox = this.requirementInbox.exportState();
    for (const draftId of restoredInbox.pendingDraftIds) {
      const envelope = restoredInbox.envelopes.find((candidate) => candidate.draftId === draftId);
      if (!envelope) continue;
      this.queuedRequirements.set(draftId, {
        requirementId: envelope.requirementId,
        draftId: envelope.draftId,
        fifoSeq: envelope.fifoSeq,
        normalizedInput: envelope.normalizedInput,
        queue: classifyConfirmedRequirement(envelope),
      });
    }
  }

  startImplicitConsumer(): void {
    this.implicitConsumerEnabled = true;
    for (const task of this.coordinator.taskSnapshots()) {
      if (this.isTaskOccupyingExecutionSlot(task) && task.operationId) {
        this.watchExecutionForImplicitWakeup(id('operation', task.operationId));
      }
    }
    this.scheduleImplicitConsumption();
  }

  /**
   * Retires the runtime's background FIFO ownership: new implicit consumption is
   * disabled, the visibility timer is cancelled, and any already-running drain
   * cycle is awaited before the caller settles active executions.
   */
  async quiesceImplicitConsumption(): Promise<void> {
    this.implicitConsumerEnabled = false;
    if (this.implicitConsumerTimer !== undefined) {
      clearTimeout(this.implicitConsumerTimer);
      this.implicitConsumerTimer = undefined;
    }
    this.implicitConsumerScheduled = false;
    // A timer that already fired before the flag flipped can still be draining;
    // its loop observes the disabled flag and stops after the current dispatch.
    await this.implicitConsumptionRun;
    await this.dispatchTail;
  }

  implicitSchedulingIssue(): UiRuntimeApiError | undefined {
    return this.implicitConsumerIssue ?? this.implicitTerminalIssue;
  }

  async receiveExplicitInput(input: ExplicitInputSubmission, inputRevision = 1): Promise<string> {
    try {
      const resolved = await this.resolveExplicitInputWorkspace(input);
      const interactionId = await this.explicitIntake.receive(resolved, inputRevision);
      this.persistExplicitBrainState();
      return interactionId;
    } catch (error) {
      if (error instanceof ExplicitIntakeError
        && (error.code === 'idempotency-conflict' || error.code === 'idempotency-scope-incomplete')) {
        throw new UiRuntimeApiError(
          `explicit-brain.${error.code}`,
          error.owner,
          error.message,
          error.nextAction,
          409,
        );
      }
      throw apiError(error);
    }
  }

  /**
   * Resolve an input's requested workspace through the config owner and keep
   * the conversation inside the serve-bound project scope. Absent workspace
   * keeps the existing default (the serve-bound workspace). A workspace whose
   * projectKey differs from the serve-bound project is a typed rejection: one
   * serve executes one project, so the input would otherwise be recorded for a
   * project this runtime does not own.
   */
  private async resolveExplicitInputWorkspace(input: ExplicitInputSubmission): Promise<ExplicitInput> {
    const requested = input.workspaceRequest === undefined ? input.workspace : input.workspaceRequest;
    const { workspace: _workspace, workspaceRequest: _workspaceRequest, ...plain } = input;
    if (requested === undefined) {
      if (input.idempotencyKey === undefined) return plain;
      const workspaceCwd = this.options.workspaceRoot ?? this.options.runtimePaths?.workspaceCwd;
      const projectKey = this.options.projectKey ?? this.options.runtimePaths?.projectKey;
      if (workspaceCwd === undefined || projectKey === undefined) {
        throw new UiRuntimeApiError(
          'explicit-brain.idempotency-scope-unavailable',
          APP_OWNER,
          'the stable receive key cannot be bound without the serve-bound workspace',
          'start the runtime with its project workspace before accepting stable submissions',
          503,
        );
      }
      return { ...plain, workspace: { workspaceCwd, projectKey } };
    }
    const target = typeof requested === 'string'
      ? await this.resolveRequestedWorkspace(requested)
      : requested;
    const boundKey = this.options.projectKey;
    if (boundKey !== undefined && target.projectKey !== boundKey) {
      throw new UiRuntimeApiError(
        'explicit-brain.workspace-outside-serve-scope',
        APP_OWNER,
        `input workspace ${target.workspaceCwd} (projectKey ${target.projectKey}) is outside the serve-bound project ${boundKey}`,
        `start humanagent serve for that workspace, or send the input without a workspace to target the serve-bound project`,
        409,
      );
    }
    return { ...plain, workspace: target };
  }

  private async resolveRequestedWorkspace(workspace: string): Promise<ExplicitInputWorkspace> {
    const controlRoot = this.options.runtimePaths?.controlRoot;
    if (controlRoot === undefined) {
      throw new UiRuntimeApiError(
        'explicit-brain.workspace-unavailable',
        APP_OWNER,
        'this runtime has no control-root binding to resolve an input workspace',
        'start the runtime through the serve entry before sending a workspace-carrying input',
        503,
      );
    }
    const target = await resolveProjectInput({ controlRoot, workspace });
    return { workspaceCwd: target.workspaceCwd, projectKey: target.projectKey };
  }

  async inspectExplicitInteraction(interactionId: string): Promise<ExplicitInteractionSnapshot> {
    try {
      return await this.explicitIntake.inspect(interactionId);
    } catch (error) {
      throw apiError(error);
    }
  }

  /**
   * Replay-and-live subscription for the explicit-brain step stream. The
   * replay is the durable step list already recorded for this interaction;
   * later real steps are pushed through the same listener. No timer or
   * synthesized event enters this stream.
   */
  async subscribeExplicitSteps(
    interactionId: string,
    listener: (step: ExplicitInteractionStep) => void,
  ): Promise<{ readonly replay: readonly ExplicitInteractionStep[]; readonly unsubscribe: () => void }> {
    const snapshot = await this.explicitIntake.inspect(interactionId);
    const listeners = this.explicitStepListeners.get(interactionId) ?? new Set();
    listeners.add(listener);
    this.explicitStepListeners.set(interactionId, listeners);
    return {
      replay: [...snapshot.steps],
      unsubscribe: () => {
        listeners.delete(listener);
        if (listeners.size === 0) this.explicitStepListeners.delete(interactionId);
      },
    };
  }

  private recordExplicitStep(interactionId: string, step: ExplicitInteractionStepInput): void {
    const recorded = this.explicitIntake.recordStep(interactionId, step);
    for (const listener of this.explicitStepListeners.get(interactionId) ?? []) listener(recorded);
  }

  async readExplicitProviderSettlement(
    input: ExplicitProviderSettlementReadInput,
  ): Promise<InteractionParentCommittedFact<InteractionProviderSettlementReceipt>> {
    const port = this.options.explicitProviderSettlementRead;
    if (port === undefined) {
      throw new UiRuntimeApiError(
        'explicit-provider-settlement.unavailable',
        APP_OWNER,
        'this runtime has no composition-bound explicit provider settlement read port',
        'start the runtime through the formal composition that binds the parent Journal',
        503,
      );
    }
    try {
      return await port.read(input);
    } catch (error) {
      throw apiError(error);
    }
  }

  async interpretExplicitInput(input: { readonly interactionId: string }): Promise<ExplicitInteractionSnapshot> {
    try {
      const existing = this.explicitInterpretations.get(input.interactionId);
      if (existing !== undefined) return await existing;
      let inFlight!: Promise<ExplicitInteractionSnapshot>;
      inFlight = (async () => {
        let snapshot = await this.explicitIntake.inspect(input.interactionId);
        if (snapshot.state === 'matching' && snapshot.partial?.resumed) {
          return await this.continueExplicitPartial({ ...input, partialRef: snapshot.partial.partialRef });
        }
        if (snapshot.state === 'received') {
          const beforeBegin = this.explicitIntake.snapshotInteractionRecord(input.interactionId);
          this.explicitIntake.beginMatchingSync(input.interactionId);
          try {
            this.persistExplicitBrainState();
          } catch (persistError) {
            this.explicitIntake.restoreInteractionRecord(input.interactionId, beforeBegin);
            throw persistError;
          }
          snapshot = await this.explicitIntake.inspect(input.interactionId);
        }
        if (snapshot.state !== 'matching') {
          throw new UiRuntimeApiError(
            'explicit-brain.interpretation-state-invalid',
            'humanagent.runtime.explicit-brain',
            `explicit input cannot be interpreted from ${snapshot.state}`,
            'inspect the current interaction state before retrying interpretation',
            409,
          );
        }
        return await this.settleExplicitInterpretation(snapshot);
      })().finally(() => {
        if (this.explicitInterpretations.get(input.interactionId) === inFlight) {
          this.explicitInterpretations.delete(input.interactionId);
        }
      });
      this.explicitInterpretations.set(input.interactionId, inFlight);
      return await inFlight;
    } catch (error) {
      throw apiError(error);
    }
  }

  async continueExplicitPartial(input: {
    readonly interactionId: string;
    readonly partialRef: string;
  }): Promise<ExplicitInteractionSnapshot> {
    try {
      const snapshot = await this.explicitIntake.inspect(input.interactionId);
      if (snapshot.partial === undefined || snapshot.partial.partialRef !== input.partialRef) {
        throw new UiRuntimeApiError(
          'explicit-brain.partial-invalid',
          'humanagent.runtime.explicit-brain',
          'the supplied partial reference is not the current resumable explicit turn',
          'read the current interaction and continue its partial reference',
          409,
        );
      }
      const existing = this.explicitPartialContinuations.get(input.interactionId);
      if (existing !== undefined) return await existing;
      if (snapshot.partial.resumed && snapshot.state !== 'matching' && snapshot.state !== 'partial') return snapshot;
      const beforeResume = this.explicitIntake.snapshotInteractionRecord(input.interactionId);
      if (this.explicitIntake.resumePartial(input.interactionId, input.partialRef)) {
        try {
          this.persistExplicitBrainState();
        } catch (persistError) {
          this.explicitIntake.restoreInteractionRecord(input.interactionId, beforeResume);
          throw persistError;
        }
      }
      const execution = (async () => {
        try {
          return await this.settleExplicitInterpretation(await this.explicitIntake.inspect(input.interactionId));
        } catch (error) {
          const beforeAbort = this.explicitIntake.exportState();
          try {
            if (this.explicitIntake.abortPartialResume(input.interactionId)) this.persistExplicitBrainState();
          } catch {
            this.explicitIntake.restoreState(beforeAbort);
          }
          throw error;
        }
      })();
      const tracked = execution.finally(() => {
        this.explicitPartialContinuations.delete(input.interactionId);
      });
      this.explicitPartialContinuations.set(input.interactionId, tracked);
      return await tracked;
    } catch (error) {
      throw apiError(error);
    }
  }

  private async settleExplicitInterpretation(snapshot: ExplicitInteractionSnapshot): Promise<ExplicitInteractionSnapshot> {
    const taskSnapshots = this.coordinator.taskSnapshots();
    const taskCandidates = taskSnapshots.map((task) => ({
      taskId: task.taskId.value,
      title: task.title,
      status: task.state,
      currentInput: task.input || task.directive,
    }));
    const requestCandidateContext = await this.explicitRequestCandidateContext(snapshot, taskSnapshots);
    const childExecutionsByParentId = await this.explicitChildExecutionsByParentId(taskSnapshots);
    const hasContinuableCandidate = taskCandidates.some((c) => ['blocked', 'failed', 'stopped', 'cancelled', 'waiting'].includes(c.status))
      || requestCandidateContext.candidates.some((c) => c.taskId !== undefined);
    const allowsContinuation = hasContinuableCandidate
      && this.isExplicitTaskContinuationAuthorized(snapshot, undefined, undefined, taskSnapshots, childExecutionsByParentId);
    const allowsOrganize = this.isExplicitTaskCommandAuthorized('organize', snapshot, undefined, undefined, taskSnapshots, childExecutionsByParentId);
    const allowsResolve = this.isExplicitTaskCommandAuthorized('resolve_blocker', snapshot, undefined, undefined, taskSnapshots, childExecutionsByParentId);
    const allowsDispatch = (hasContinuableCandidate || taskCandidates.some((c) => c.status === 'created'))
      && this.isExplicitTaskCommandAuthorized('dispatch', snapshot, undefined, undefined, taskSnapshots, childExecutionsByParentId);
    const allowsClose = allowsContinuation
      || this.isExplicitTaskCommandAuthorized('close', snapshot, undefined, undefined, taskSnapshots, childExecutionsByParentId);
    const allowsRemove = this.isExplicitTaskCommandAuthorized('remove', snapshot, undefined, undefined, taskSnapshots, childExecutionsByParentId);
    const readSelectors = new Map<string, { readonly executionTaskId: string; readonly expectedOperationId?: string; readonly expectedExecutionEpoch?: number }>();
    const turnCreatedTaskIds = new Set<string>();
    if (snapshot.failure !== undefined && this.explicitIntake.clearActiveFailure(snapshot.interactionId)) {
      const beforeClear = snapshot.failure;
      try {
        this.persistExplicitBrainState();
      } catch {
        // Keep best-effort state consistent if retry clearing cannot append before interpret.
        void beforeClear;
      }
    }
    const interpreterInput = {
      interactionId: snapshot.interactionId,
      inputRevision: this.explicitIntake.inputRevision(snapshot.interactionId),
      sourceRef: snapshot.sourceRef,
      rawInput: snapshot.rawInput,
      clarifications: snapshot.clarifications ?? [],
      taskCandidates,
      requestCandidates: requestCandidateContext.candidates,
      readTaskResult: this.explicitTaskResultReader(snapshot, readSelectors),
      diagnoseTask: this.explicitTaskDiagnoser(snapshot, readSelectors),
      ...(allowsOrganize ? { organizeTask: this.explicitTaskOrganizer(snapshot, readSelectors, turnCreatedTaskIds) } : {}),
      ...(allowsDispatch ? { dispatchTask: this.explicitTaskDispatcher(snapshot, readSelectors, turnCreatedTaskIds) } : {}),
      ...(allowsResolve ? { resolveTaskBlocker: this.explicitTaskBlockerResolver(snapshot, readSelectors) } : {}),
      ...(allowsClose ? { closeTask: this.explicitTaskCloser(snapshot, readSelectors, turnCreatedTaskIds) } : {}),
      ...(allowsRemove ? { removeTask: this.explicitTaskRemover(snapshot, readSelectors, turnCreatedTaskIds) } : {}),
      ...(allowsContinuation ? { resumeTask: this.explicitTaskResumer(snapshot, readSelectors) } : {}),
      readProjectSnapshot: this.explicitProjectSnapshotReader(snapshot),
      onStep: (step: ExplicitInteractionStepInput) => this.recordExplicitStep(snapshot.interactionId, step),
      ...(snapshot.workspace === undefined ? {} : {
        workspaceCwd: snapshot.workspace.workspaceCwd,
        projectKey: snapshot.workspace.projectKey,
      }),
      ...(snapshot.partial === undefined ? {} : { resumePartialRef: snapshot.partial.partialRef }),
    };
    let interpreted: Awaited<ReturnType<ExplicitBrainInputInterpreter['interpret']>>;
    try {
      interpreted = await this.explicitBrainInterpreter.interpret(interpreterInput);
    } catch (error) {
      const code = (error as { readonly code?: string } | undefined)?.code ?? 'explicit-brain.interpret-failed';
      if (code === 'explicit-brain.interaction-scope-busy') {
        throw error;
      }
      const message = error instanceof Error ? error.message : String(error);
      const cleanSummary = sanitizeSummaryOutput(message).trim();
      const current = await this.explicitIntake.inspect(snapshot.interactionId).catch(() => snapshot);
      if (current.state === 'matching') {
        const beforeFailure = this.explicitIntake.exportState();
        try {
          this.explicitIntake.recordFailure(snapshot.interactionId, {
            code,
            message: cleanSummary || '请求执行出现异常',
            summary: cleanSummary ? `处理未完成：${cleanSummary}` : '处理未完成',
          });
          const commitRef = this.persistExplicitBrainState();
          if (commitRef !== undefined) {
            const committedFailure = this.explicitIntake.exportState();
            try {
              this.explicitIntake.recordRoundCheckpoint(snapshot.interactionId, commitRef);
              this.persistExplicitBrainState();
            } catch {
              this.explicitIntake.restoreState(committedFailure);
            }
          }
        } catch {
          this.explicitIntake.restoreState(beforeFailure);
        }
      }
      if (cleanSummary !== message.trim()) {
        const visibleMessage = cleanSummary || '请求执行出现异常';
        if (error instanceof UiRuntimeApiError) {
          throw error.withMessage(visibleMessage);
        }
        if (error instanceof AppLifecycleError) {
          throw new AppLifecycleError(error.code, visibleMessage, error.nextAction, error.ownerId, error.cause);
        }
        const cause = error instanceof Error ? error.cause : undefined;
        const sanitized = new Error(visibleMessage, cause === undefined ? undefined : { cause });
        if (error instanceof Error && typeof (error as { code?: unknown }).code === 'string') {
          Object.assign(sanitized, { code: (error as { code?: string }).code });
        }
        throw sanitized;
      }
      throw error;
    }
    if (interpreted.kind === 'partial') {
      this.commitExplicitIntakeSuccess(
        () => this.explicitIntake.recordPartial(snapshot.interactionId, interpreted),
        undefined,
        { requireDurableCommit: true },
      );
      return await this.explicitIntake.inspect(snapshot.interactionId);
    }
    if (interpreted.requestRelation?.kind === 'continue' && interpreted.requestRelation.action === 'resume-dispatch') {
      const target = await this.validateExplicitRequestRelation(snapshot, interpreted.requestRelation, requestCandidateContext);
      return await this.resumeRelatedExplicitDraft(snapshot, interpreted, target);
    }
    if (interpreted.kind === 'clarification') {
      const target = await this.validateExplicitRequestRelation(snapshot, interpreted.requestRelation, requestCandidateContext);
      this.recordExplicitRequestRelation(snapshot.interactionId, interpreted.requestRelation, target);
      await this.explicitIntake.requestClarification(
        snapshot.interactionId,
        interpreted.question,
        interpreted.options,
      );
      this.persistExplicitBrainState();
      return await this.explicitIntake.inspect(snapshot.interactionId);
    }
    const relationTarget = await this.validateExplicitRequestRelation(snapshot, interpreted.requestRelation, requestCandidateContext);
    // A general answer ends before task matching or requirement recording.
    if (interpreted.kind === 'answer') {
      this.recordExplicitRequestRelation(snapshot.interactionId, interpreted.requestRelation, relationTarget);
      this.commitExplicitIntakeSuccess(() => this.explicitIntake.completeAnswer(snapshot.interactionId, interpreted.answer), snapshot.interactionId);
      return await this.explicitIntake.inspect(snapshot.interactionId);
    }
    const matched = interpreted.matchedTaskId === undefined
      ? undefined
      : this.coordinator.taskSnapshots().find((task) => task.taskId.value === interpreted.matchedTaskId);
    if (interpreted.matchedTaskId !== undefined && matched === undefined) {
      throw new UiRuntimeApiError(
        'explicit-brain.task-match-invalid',
        'humanagent.runtime.explicit-brain',
        `interaction agent selected an unknown task: ${interpreted.matchedTaskId}`,
        'retry interpretation using one of the current task candidates',
        409,
      );
    }
    if (relationTarget !== undefined && relationTarget.snapshot.state === 'partial') {
      throw new UiRuntimeApiError(
        'explicit-brain.request-relation-action-required',
        'humanagent.runtime.explicit-brain',
        'a partial request can only continue through its exact partial reference',
        'continue the selected interaction with its current partialRef',
        409,
      );
    }
    if (interpreted.kind === 'requirement' && interpreted.intent === 'create' && matched !== undefined) {
      throw new UiRuntimeApiError(
        'explicit-brain.task-match-conflict',
        'humanagent.runtime.explicit-brain',
        'create cannot select an existing task',
        'retry interpretation as append or change, or omit the existing task match for a new task',
        409,
      );
    }
    if (interpreted.kind === 'requirement'
      && (interpreted.intent === 'append' || interpreted.intent === 'change')
      && matched === undefined) {
      throw new UiRuntimeApiError(
        'explicit-brain.task-match-required',
        'humanagent.runtime.explicit-brain',
        `${interpreted.intent} requires a current task match`,
        'retry interpretation with a current task or clarify the intended task',
        409,
      );
    }
    if (interpreted.kind === 'requirement' && relationTarget !== undefined
      && ((interpreted.intent === 'create' && relationTarget.candidate.taskId !== undefined)
        || ((interpreted.intent === 'append' || interpreted.intent === 'change')
          && relationTarget.candidate.taskId !== matched?.taskId.value))) {
      throw new UiRuntimeApiError(
        'explicit-brain.request-relation-action-conflict',
        'humanagent.runtime.explicit-brain',
        'request relation target does not match the selected requirement action',
        'select the exact continuation target and its existing Task, or create an independent request',
        409,
      );
    }
    const matchResult = {
      normalizedInput: interpreted.normalizedInput,
      matchedTasks: matched === undefined ? [] : [{ taskId: matched.taskId, relation: 'current' as const, status: matched.state }],
      knownFacts: interpreted.knownFacts,
    };
    this.recordExplicitRequestRelation(snapshot.interactionId, interpreted.requestRelation, relationTarget);
    if (interpreted.kind === 'status-query') {
      // The status-only success fact, its request number and the counter
      // advance belong to the same explicit-brain.state save. A status query
      // has no requirement draft, so begin the status-check directly from
      // matching. The failed-append rollback then cannot leave stale task
      // material in the public snapshot.
      this.commitExplicitIntakeSuccess(() => {
        this.explicitIntake.beginStatusCheck(snapshot.interactionId);
        return this.explicitIntake.completeStatusOnly(snapshot.interactionId, interpreted.answer);
      }, snapshot.interactionId);
    } else {
      this.explicitIntake.recordMatch(snapshot.interactionId, matchResult);
      await this.explicitIntake.propose(snapshot.interactionId, {
        proposedIntent: interpreted.intent,
        proposal: interpreted.proposal,
        decisionRefs: interpreted.decisionRefs,
      });
      // The reviewable draft exists now, so mint the typed revision before
      // confirmation. The public GET can then project it for editing.
      await this.ensureTypedDraftRevision(snapshot.interactionId, {
        title: interpreted.structuredProposal.title,
        taskFlow: interpreted.taskFlow,
      });
      this.persistExplicitBrainState();
    }
    return await this.explicitIntake.inspect(snapshot.interactionId);
  }

  private async explicitRequestCandidateContext(
    current: ExplicitInteractionSnapshot,
    taskSnapshots = this.coordinator.taskSnapshots(),
  ): Promise<ExplicitBrainRequestCandidateContext> {
    const acceptedInteractions = this.explicitIntake.exportState().interactions
      .filter((entry) => entry.workspace?.projectKey === current.workspace?.projectKey
        || (entry.workspace === undefined && current.workspace === undefined));
    const currentIndex = acceptedInteractions.findIndex((entry) => entry.interactionId === current.interactionId);
    if (currentIndex < 0) return { candidates: [], targets: new Map() };
    const acceptedBeforeCurrent = acceptedInteractions.slice(0, currentIndex);
    const relationTaskIds = new Map<string, string>();
    for (const entry of acceptedBeforeCurrent) {
      const relation = entry.requestRelation;
      if (relation?.kind === 'continue' && relation.taskId !== undefined) {
        relationTaskIds.set(relation.targetInteractionId, relation.taskId);
      }
    }
    const taskRefs = this.explicitInteractionTaskRefs(acceptedBeforeCurrent, await this.snapshotsWithIdentitySource());
    const interactions = acceptedBeforeCurrent
      .slice(-EXPLICIT_REQUEST_CANDIDATE_LIMIT);
    const previousId = interactions.at(-1)?.interactionId;
    const candidates: ExplicitBrainRequestCandidate[] = [];
    const targets = new Map<string, { candidate: ExplicitBrainRequestCandidate; snapshot: ExplicitInteractionSnapshot; task: RuntimeTaskSnapshot | undefined }>();
    for (const entry of interactions) {
      const snapshot: ExplicitInteractionSnapshot = {
        ...entry,
        steps: entry.steps ?? [],
        history: entry.history ?? [],
      };
      const taskId = taskRefs.get(entry.interactionId)?.value
        ?? entry.draft?.matchedTasks.find((task) => task.relation === 'current')?.taskId.value
        ?? (entry.draft === undefined ? undefined : this.dispatchLedger.get(entry.draft.draftId)?.taskId.value)
        ?? (entry.revision === undefined ? undefined : this.dispatchLedger.get(entry.revision.draftId)?.taskId.value)
        ?? relationTaskIds.get(entry.interactionId);
      const task = taskId === undefined ? undefined : taskSnapshots.find((candidate) => candidate.taskId.value === taskId);
      const requestId = task?.inputRequest?.requestId;
      const candidate: ExplicitBrainRequestCandidate = {
        candidateId: `request-${entry.interactionId}`,
        candidateKind: entry.interactionId === previousId ? 'previous' : 'historical',
        interactionId: entry.interactionId,
        ...(entry.requestNumber === undefined ? {} : { requestNumber: entry.requestNumber }),
        state: entry.state,
        summary: (entry.draft?.normalizedInput ?? entry.rawInput).slice(0, EXPLICIT_REQUEST_SUMMARY_LIMIT),
        ...(taskId === undefined ? {} : { taskId }),
        ...(entry.state === 'awaiting-clarification' && entry.clarifications?.at(-1)?.answer === undefined
          ? { openClarification: {
              question: entry.clarifications?.at(-1)?.question ?? entry.reply ?? '',
              ...(entry.clarifications?.at(-1)?.options === undefined ? {} : { options: entry.clarifications!.at(-1)!.options }),
            } }
          : {}),
        ...(task?.inputRequest === undefined || requestId === undefined ? {} : { openTaskInputRequest: {
            requestId,
            expectedRevision: task.inputRequest.expectedRevision,
            question: task.inputRequest.question,
            ...(task.inputRequest.options === undefined ? {} : { options: task.inputRequest.options }),
          } }),
      };
      candidates.push(candidate);
      targets.set(candidate.candidateId, { candidate, snapshot, task });
    }
    return { candidates, targets };
  }

  private async validateExplicitRequestRelation(
    current: ExplicitInteractionSnapshot,
    relation: ExplicitTurnEndRequestRelation | undefined,
    candidateContext: ExplicitBrainRequestCandidateContext,
  ): Promise<{ readonly candidate: ExplicitBrainRequestCandidate; readonly snapshot: ExplicitInteractionSnapshot; readonly task: RuntimeTaskSnapshot | undefined } | undefined> {
    if (relation === undefined || relation.kind === 'new') return undefined;
    const target = candidateContext.targets.get(relation.candidateId);
    if (target === undefined || target.candidate.interactionId === current.interactionId) {
      throw new UiRuntimeApiError(
        'explicit-brain.request-relation-invalid',
        'humanagent.runtime.explicit-brain',
        'request relation does not identify a current same-scope interaction candidate',
        'retry interpretation using a candidate from the current request context',
        409,
      );
    }
    const fresh = (await this.explicitRequestCandidateContext(current)).targets.get(relation.candidateId);
    const binding = (entry: typeof target): string => canonicalJsonStringify({
      interactionId: entry.snapshot.interactionId,
      inputRevision: entry.snapshot.inputRevision,
      state: entry.snapshot.state,
      draftId: entry.snapshot.draft?.draftId,
      draftInputRevision: entry.snapshot.draft?.inputRevision,
      revisionVersion: entry.snapshot.revision?.revisionVersion,
      revisionHash: entry.snapshot.revision?.revisionHash,
      confirmationRef: entry.snapshot.confirmation?.confirmationRef,
      taskId: entry.candidate.taskId,
      requestId: entry.candidate.openTaskInputRequest?.requestId,
      expectedRevision: entry.candidate.openTaskInputRequest?.expectedRevision,
    });
    if (fresh === undefined || binding(fresh) !== binding(target)) {
      throw new UiRuntimeApiError(
        'explicit-brain.request-relation-stale',
        'humanagent.runtime.explicit-brain',
        'request relation target changed after candidate construction',
        'reload the current interaction and retry against its current state',
        409,
      );
    }
    return fresh;
  }

  private async resumeRelatedExplicitDraft(
    current: ExplicitInteractionSnapshot,
    interpreted: ExplicitBrainInterpretation,
    target: { readonly candidate: ExplicitBrainRequestCandidate; readonly snapshot: ExplicitInteractionSnapshot; readonly task: RuntimeTaskSnapshot | undefined } | undefined,
  ): Promise<ExplicitInteractionSnapshot> {
    const original = target?.snapshot;
    const revision = original === undefined ? undefined : this.explicitIntake.currentDraftRevision(original.interactionId);
    const savedCreateDraft = original !== undefined
      && (original.requestKind === 'new-task-create' || original.requestKind === 'new-task-preview')
      && original.draft !== undefined
      && revision !== undefined
      && revision.draftId === original.draft.draftId
      && revision.inputRevision === original.draft.inputRevision
      && revision.inputRevision === original.inputRevision
      && revision.proposedIntent === 'create'
      && revision.title !== undefined;
    if (interpreted.kind !== 'answer' || !savedCreateDraft) {
      throw new UiRuntimeApiError(
        'explicit-brain.request-relation-resume-invalid',
        'humanagent.runtime.explicit-brain',
        'resume-dispatch requires an action-only answer without a requirement proposal',
        'submit changed requirements through the normal confirmation path',
        409,
      );
    }
    const submitted = revision === undefined ? undefined : this.requirementSubmissions.finalReceipts().find(({ requestIdentity, requirement }) =>
      requestIdentity === 'new-task-create'
      && requirement.draftId === revision.draftId
      && requirement.inputRevision === revision.inputRevision
      && requirement.draftRevisionVersion === revision.revisionVersion
      && requirement.draftRevisionHash === revision.revisionHash
      && original?.confirmations?.some(confirmation => confirmation.confirmationRef === requirement.confirmationRef
        && confirmation.draftId === revision.draftId
        && confirmation.draftRevisionVersion === revision.revisionVersion
        && confirmation.draftRevisionHash === revision.revisionHash));
    if (target !== undefined && original !== undefined
      && (original.state === 'confirmed' || original.state === 'dispatched')
      && submitted !== undefined) {
      const status = target.task === undefined ? '已提交'
        : target.task.state === 'succeeded' ? '已完成'
        : target.task.state === 'running' || target.task.state === 'settling' ? '正在执行'
        : runtimeTaskStateLabel(target.task.state);
      this.recordExplicitRequestRelation(current.interactionId, interpreted.requestRelation, target);
      this.commitExplicitIntakeSuccess(() => this.explicitIntake.completeAnswer(current.interactionId,
        `“${target.task?.title ?? revision?.title ?? '原任务'}”${status}。`), current.interactionId);
      return await this.explicitIntake.inspect(current.interactionId);
    }
    const exactUnchangedDraft = original !== undefined
      && (original.requestKind === 'new-task-create' || original.requestKind === 'new-task-preview')
      && (original.state === 'awaiting-confirmation' || original.state === 'awaiting-intent')
      && original.confirmation === undefined
      && original.draft !== undefined
      && revision !== undefined
      && revision.state === 'draft'
      && revision.proposedIntent === 'create'
      && revision.inputRevision === original.inputRevision
      && revision.title !== undefined
      && revision.proposal === original.draft.proposal
      && revision.normalizedInput === original.draft.normalizedInput;
    if (target === undefined || !exactUnchangedDraft) {
      throw new UiRuntimeApiError(
        'explicit-brain.request-relation-resume-invalid',
        'humanagent.runtime.explicit-brain',
        'resume-dispatch requires the exact unchanged, unsubmitted create draft and cannot carry new scope or goal content',
        'select a normal continuation action for changed requirements or submit the original draft explicitly',
        409,
      );
    }
    const actor = original.actor;
    const confirmedBy = actor?.kind === 'human'
      && actor.sourceKind === 'product-principal'
      && actor.sourceRef.length > 0
      && (this.options.principalOwner === undefined || actor.sourceRef === this.options.principalOwner)
      ? actor.sourceRef
      : undefined;
    if (confirmedBy === undefined) {
      throw new UiRuntimeApiError(
        'explicit-brain.request-relation-resume-actor-invalid',
        'humanagent.runtime.explicit-brain',
        'resume-dispatch requires the original interaction’s verified product-principal actor',
        'confirm the original draft through an interaction received from the configured product principal',
        403,
      );
    }
    this.recordExplicitRequestRelation(current.interactionId, interpreted.requestRelation, target);
    const receipt = await this.confirmExplicitRequirement({
      interactionId: original!.interactionId,
      draftId: original!.draft!.draftId,
      inputRevision: original!.draft!.inputRevision,
      confirmationRef: `resume-dispatch:${current.interactionId}:${original!.interactionId}:${revision!.revisionVersion}`,
      confirmedBy,
      confirmedAt: current.occurredAt ?? new Date().toISOString(),
      payloadRef: `interaction://${original!.interactionId}/draft/${revision!.draftId}/revision/${revision!.revisionVersion}`,
      draftRevisionVersion: revision!.revisionVersion,
      draftRevisionHash: revision!.revisionHash,
      idempotencyKey: `resume-dispatch:${original!.interactionId}:${revision!.revisionVersion}:${revision!.revisionHash}`,
    });
    const status = target.task?.state === 'succeeded' ? '已完成'
      : target.task?.state === 'failed' ? '执行失败'
      : target.task?.state === 'running' || target.task?.state === 'settling' ? '正在执行'
      : receipt.status === 'duplicate' ? '已提交' : '已续接提交';
    this.commitExplicitIntakeSuccess(() => this.explicitIntake.completeAnswer(current.interactionId,
      `“${target.task?.title ?? revision!.title}”${status}。`), current.interactionId);
    return await this.explicitIntake.inspect(current.interactionId);
  }

  private recordExplicitRequestRelation(
    currentInteractionId: string,
    relation: ExplicitTurnEndRequestRelation | undefined,
    target: { readonly candidate: ExplicitBrainRequestCandidate; readonly snapshot: ExplicitInteractionSnapshot } | undefined,
  ): void {
    if (relation?.kind === 'new') {
      this.explicitIntake.recordNewRequestRelation(currentInteractionId);
      return;
    }
    if (relation?.kind !== 'continue' || target === undefined) return;
    this.explicitIntake.recordRequestRelation(currentInteractionId, relation, {
      candidateKind: target.candidate.candidateKind,
      targetInteractionId: target.snapshot.interactionId,
      ...(target.candidate.taskId === undefined ? {} : { taskId: target.candidate.taskId }),
      ...(target.candidate.openTaskInputRequest === undefined
        ? {}
        : { requestId: target.candidate.openTaskInputRequest.requestId }),
    });
  }

  async answerExplicitClarification(input: {
    readonly interactionId: string;
    readonly answer: string;
    readonly expectedQuestion?: string;
    readonly expectedClarificationIndex?: number;
  }): Promise<ExplicitInteractionSnapshot> {
    try {
      await this.explicitIntake.answerClarification(input.interactionId, input.answer, {
        ...(input.expectedQuestion === undefined ? {} : { expectedQuestion: input.expectedQuestion }),
        ...(input.expectedClarificationIndex === undefined ? {} : { expectedClarificationIndex: input.expectedClarificationIndex }),
      });
      this.persistExplicitBrainState();
      return await this.explicitIntake.inspect(input.interactionId);
    } catch (error) {
      throw apiError(error);
    }
  }

  async rejectExplicitInteraction(interactionId: string, reason: string): Promise<SubmittedInteractionClosure> {
    const previousState = this.explicitIntake.exportState();
    let intakeTransitioned = false;
    try {
      await this.explicitIntake.reject(interactionId, reason);
      intakeTransitioned = true;
      const scope = { organId: id('organ', this.options.organId.value) };
      const submitted = await submitInteractionClosure({
        ownerId: 'humanagent.runtime.explicit-intake',
        closureId: `interaction-closure-${interactionId}`,
        scope,
        reason,
        evidenceRefs: [{
          evidenceId: id('evidence', `interaction-rejection-${interactionId}`),
          kind: 'operation',
          source: 'humanagent.runtime.explicit-intake',
          locator: `interaction/${interactionId}/rejection`,
          scope,
        }],
        closurePort: this.options.closurePort,
        next: { kind: 'wait', ref: 'rejected-interaction-closed' },
      });
      this.persistExplicitBrainState();
      return submitted;
    } catch (error) {
      if (intakeTransitioned) {
        this.explicitIntake.restoreState(previousState);
        throw interactionClosurePersistenceError(error);
      }
      throw apiError(error);
    }
  }

  async beginExplicitMatching(interactionId: string): Promise<void> {
    try {
      await this.explicitIntake.beginMatching(interactionId);
      this.persistExplicitBrainState();
    } catch (error) {
      throw apiError(error);
    }
  }

  async recordExplicitMatch(interactionId: string, result: MatchResult): Promise<void> {
    try {
      await this.explicitIntake.recordMatch(interactionId, result);
      this.persistExplicitBrainState();
    } catch (error) {
      throw apiError(error);
    }
  }

  async proposeExplicitRequirement(interactionId: string, proposal: Proposal): Promise<void> {
    try {
      await this.explicitIntake.propose(interactionId, proposal);
      this.persistExplicitBrainState();
    } catch (error) {
      throw apiError(error);
    }
  }

  /**
   * Apply a typed field edit to the current draft revision. The intake owns the
   * revision invariant: a stale base version/hash is rejected and the current
   * revision is left untouched. The app only validates and forwards.
   */
  async refineExplicitDraft(interactionId: string, input: RefineExplicitDraftInput): Promise<ExplicitInteractionSnapshot> {
    try {
      const instructionRef = input.instructionRef ?? 'user-edit';
      const current = this.explicitIntake.currentDraftRevision(interactionId);
      if (current === undefined) {
        throw new UiRuntimeApiError(
          'explicit-brain.typed-revision-required',
          'humanagent.runtime.explicit-intake',
          `interaction has no typed draft revision to refine: ${interactionId}`,
          'generate the reviewable draft before editing it',
          409,
        );
      }
      const fields = {
        ...input.fields,
        normalizedInput: normalizedInputForDraftFields(current, input.fields),
      };
      const idempotencyKey = input.idempotencyKey ?? `refine:${input.draftId}:${input.baseRevisionVersion}:${input.requestedRevisionHash}:${canonicalJsonStringify(fields)}`;
      await this.explicitIntake.refineDraft(interactionId, {
        draftId: input.draftId,
        baseRevisionVersion: input.baseRevisionVersion,
        requestedRevisionHash: input.requestedRevisionHash,
        fields,
        instructionRef,
        idempotencyKey,
      });
      this.persistExplicitBrainState();
      return await this.explicitIntake.inspect(interactionId);
    } catch (error) {
      throw apiError(error);
    }
  }

  /**
   * Regenerate the reviewable draft ("重新整理"). Re-runs the explicit-brain
   * interpreter and applies the regenerated content to the current typed
   * revision as a refinement, so the caller observes a new revision identity.
   * When the interpreter returns the same execution input, the current revision
   * stays authoritative and no new revision is minted.
   */
  async regenerateExplicitDraft(interactionId: string, instruction?: string): Promise<ExplicitInteractionSnapshot> {
    try {
      const snapshot = await this.explicitIntake.inspect(interactionId);
      if (snapshot.state !== 'awaiting-confirmation' && snapshot.state !== 'awaiting-intent') {
        throw new UiRuntimeApiError(
          'explicit-brain.regeneration-state-invalid',
          'humanagent.runtime.explicit-brain',
          `explicit draft cannot be regenerated from ${snapshot.state}`,
          'inspect the current interaction state before regenerating the draft',
          409,
        );
      }
      const correction = instruction?.trim();
      const revision = this.explicitIntake.currentDraftRevision(interactionId);
      const taskCandidates = this.coordinator.taskSnapshots().map((task) => ({
        taskId: task.taskId.value,
        title: task.title,
        status: task.state,
        currentInput: task.input || task.directive,
      }));
      const interpreted = await this.explicitBrainInterpreter.interpret({
        interactionId: snapshot.interactionId,
        inputRevision: this.explicitIntake.inputRevision(snapshot.interactionId),
        sourceRef: snapshot.sourceRef,
        rawInput: correction === undefined || correction === ''
          ? snapshot.rawInput
          : `${snapshot.rawInput}\n\nUser correction: ${correction}`,
        clarifications: snapshot.clarifications ?? [],
        taskCandidates,
        readTaskResult: this.explicitTaskResultReader(snapshot),
        readProjectSnapshot: this.explicitProjectSnapshotReader(snapshot),
        onStep: (step) => this.recordExplicitStep(snapshot.interactionId, step),
        ...(snapshot.workspace === undefined ? {} : {
          workspaceCwd: snapshot.workspace.workspaceCwd,
          projectKey: snapshot.workspace.projectKey,
        }),
      });
      if (interpreted.kind !== 'requirement') {
        throw new UiRuntimeApiError(
          'explicit-brain.regeneration-not-a-requirement',
          'humanagent.runtime.explicit-brain',
          'regeneration only applies to requirement drafts',
          'answer the clarification or submit a new input instead',
          409,
        );
      }
      await this.explicitIntake.propose(interactionId, {
        proposedIntent: interpreted.intent,
        proposal: interpreted.proposal,
        decisionRefs: interpreted.decisionRefs,
      });
      const titleChanged = revision !== undefined && interpreted.structuredProposal.title !== revision.title;
      const inputChanged = revision !== undefined && interpreted.normalizedInput !== revision.normalizedInput;
      const taskFlowChanged = revision !== undefined && interpreted.taskFlow !== undefined
        && (interpreted.taskFlow.kind !== revision.taskFlow?.kind
          || interpreted.taskFlow.definitionVersion !== revision.taskFlow?.definitionVersion);
      if (revision !== undefined && (inputChanged || titleChanged || taskFlowChanged)) {
        await this.explicitIntake.refineDraft(interactionId, {
          draftId: revision.draftId,
          baseRevisionVersion: revision.revisionVersion,
          requestedRevisionHash: revision.revisionHash,
          fields: {
            ...(inputChanged ? {
              goal: interpreted.proposal,
              scope: interpreted.normalizedInput,
              normalizedInput: interpreted.normalizedInput,
              proposal: interpreted.proposal,
              proposedIntent: interpreted.intent,
              knownFacts: interpreted.knownFacts,
            } : {}),
            title: interpreted.structuredProposal.title,
            ...(interpreted.taskFlow === undefined ? {} : { taskFlow: interpreted.taskFlow }),
          },
          instructionRef: `regenerate:${snapshot.sourceRef}`,
          idempotencyKey: `regenerate:${interactionId}:${revision.revisionVersion}:${canonicalJsonStringify({
            normalizedInput: interpreted.normalizedInput,
            title: interpreted.structuredProposal.title,
            taskFlow: interpreted.taskFlow,
          })}`,
        });
      }
      this.persistExplicitBrainState();
      return await this.explicitIntake.inspect(interactionId);
    } catch (error) {
      throw apiError(error);
    }
  }

  /**
   * Formal draft rejection ("放弃"). Drives the typed reject through the router
   * owner so the closure is durable and the interaction can never be submitted,
   * and returns the closure receipt (reason + terminal revision identity).
   */
  async rejectExplicitDraftRevision(
    interactionId: string,
    input: { readonly reason: string; readonly rejectionId?: string; readonly closedAt?: string },
  ): Promise<DraftRejectClosure> {
    try {
      const closure = await this.requirementSubmissions.rejectDraftRevision(this.explicitIntake, {
        interactionId,
        reason: input.reason,
        ...(input.rejectionId === undefined ? {} : { rejectionId: input.rejectionId }),
        ...(input.closedAt === undefined ? {} : { closedAt: input.closedAt }),
      });
      this.persistExplicitBrainState();
      return closure;
    } catch (error) {
      throw apiError(error);
    }
  }

  async completeExplicitStatusQuery(interactionId: string): Promise<StatusQueryReceipt> {
    try {
      let receipt: StatusQueryReceipt | undefined;
      this.commitExplicitIntakeSuccess(() => {
        this.explicitIntake.beginStatusCheck(interactionId);
        receipt = this.explicitIntake.completeStatusOnly(interactionId);
      });
      return receipt!;
    } catch (error) {
      throw apiError(error);
    }
  }

  async confirmExplicitRequirement(input: ConfirmExplicitRequirementInput): Promise<ExplicitBrainReceipt> {
    try {
      // A typed draft revision, an execution policy that requests one, or an
      // explicit typed request kind must final-submit through the exact revision
      // path. The legacy path stays for interactions that do not declare one.
      if (this.requiresTypedFinalSubmit(input)) {
        return await this.confirmTypedExplicitRequirement(input);
      }
      const confirmed: ConfirmedRequirementDraft = await this.explicitIntake.prepareConfirmation(input);
      this.confirmationLedger.registerDraft({
        interactionId: confirmed.interactionId,
        draftId: confirmed.draftId,
        inputRevision: confirmed.inputRevision,
        normalizedInput: confirmed.normalizedInput,
        intent: confirmed.intent,
        taskRef: confirmed.taskRef,
        payloadRef: confirmed.payloadRef,
      });
      this.confirmationLedger.confirm({
        interactionId: confirmed.interactionId,
        draftId: confirmed.draftId,
        inputRevision: confirmed.inputRevision,
        confirmationRef: confirmed.confirmationRef,
        confirmedBy: confirmed.confirmedBy,
        confirmedAt: confirmed.confirmedAt,
      });
      const requirement = await this.requirementSubmissions.submit({
        interactionId: confirmed.interactionId,
        draftId: confirmed.draftId,
        confirmationRef: confirmed.confirmationRef,
        inputRevision: confirmed.inputRevision,
      });
      this.projectConfirmedRequirement(confirmed.draftId);
      this.persistExplicitBrainState();
      this.scheduleImplicitConsumption();
      return { requirement };
    } catch (error) {
      throw apiError(error);
    }
  }

  private requiresTypedFinalSubmit(input: ConfirmExplicitRequirementInput): boolean {
    if (input.requestKind === 'new-task-create' || input.requestKind === 'existing-task-change') return true;
    if (input.executionPolicy !== undefined) return true;
    if (input.interactionId === undefined) return false;
    return this.explicitIntake.currentDraftRevision(input.interactionId) !== undefined;
  }

  /**
   * The typed final-submit path: exact revision confirmation plus one
   * `submitFinal` authorization. The execution policy, when present, is
   * compiled and persisted as exactly one subscription.
   */
  private async confirmTypedExplicitRequirement(
    input: ConfirmExplicitRequirementInput,
  ): Promise<ExplicitBrainReceipt> {
    const interactionId = input.interactionId;
    if (interactionId === undefined) {
      throw new UiRuntimeApiError(
        'explicit-brain.interaction-required',
        'humanagent.runtime.explicit-brain',
        'typed final submit requires the owning interaction identity',
        'confirm the exact interaction that owns the draft revision',
        409,
      );
    }
    // Bind the caller to the draft and input revision that existed when this
    // request arrived. Policy refinement may mint a typed revision with a new
    // internal draft id, but it must never replace the caller's identity before
    // this check.
    const arrivalSnapshot = await this.explicitIntake.inspect(interactionId);
    const arrivalDraft = arrivalSnapshot.draft;
    const requestKind = input.requestKind ?? 'new-task-create';
    const existingTaskChange = requestKind === 'existing-task-change';
    if (existingTaskChange && input.taskRef === undefined) {
      throw new UiRuntimeApiError(
        'explicit-brain.missing-existing-task-target',
        RUNTIME_OWNER,
        'existing-task-change requires the explicit selected taskRef',
        'select and pass the task target before confirming the change',
        400,
      );
    }
    if (existingTaskChange) {
      // Validate the exact selected target against the interaction-arrival
      // draft before any revision mint, registration, confirmation, or
      // enqueue. A wrong target fails closed with no side effect and leaves
      // the same draft resubmittable with the exact target.
      const draftTaskRef = arrivalDraft?.matchedTasks.find((task) => task.relation === 'current')?.taskId;
      if (draftTaskRef === undefined || draftTaskRef.value !== input.taskRef!.value) {
        throw new UiRuntimeApiError(
          'explicit-brain.task-target-mismatch',
          RUNTIME_OWNER,
          `existing-task-change target ${input.taskRef!.value} does not match the confirmed draft revision target ${draftTaskRef?.value ?? 'missing'}`,
          'select the task that owns the confirmed draft revision before submitting the change',
          409,
        );
      }
      if (input.draftRevisionVersion === undefined || input.draftRevisionHash === undefined) {
        throw new UiRuntimeApiError(
          'explicit-brain.missing-draft-revision-binding',
          RUNTIME_OWNER,
          'existing-task-change requires both draftRevisionVersion and draftRevisionHash',
          'reload the reviewable revision and pass both its version and hash',
          400,
        );
      }
    }
    const arrivalMatches = arrivalDraft !== undefined
      && input.draftId === arrivalDraft.draftId
      && input.inputRevision === arrivalDraft.inputRevision;
    const confirmedReplayMatches = arrivalSnapshot.state === 'confirmed'
      && arrivalSnapshot.confirmation !== undefined
      && input.inputRevision === arrivalSnapshot.confirmation.inputRevision
      && input.confirmationRef === arrivalSnapshot.confirmation.confirmationRef
      && input.confirmedBy === arrivalSnapshot.confirmation.confirmedBy
      && input.confirmedAt === arrivalSnapshot.confirmation.confirmedAt
      && input.payloadRef === arrivalSnapshot.confirmation.payloadRef;
    if (!arrivalMatches && !confirmedReplayMatches) {
      throw new DraftRevisionError({
        code: 'confirmation-stale',
        message: `confirmation addresses draft ${input.draftId} input revision ${input.inputRevision}, but the interaction-arrival draft is ${arrivalDraft?.draftId ?? 'missing'} input revision ${arrivalDraft?.inputRevision ?? 'missing'}`,
        draftId: arrivalDraft?.draftId ?? input.draftId,
        expectedRevisionVersion: input.inputRevision,
        actualRevisionVersion: arrivalDraft?.inputRevision,
      });
    }
    // Read the request-arrival typed revision before any policy refinement.
    let revision = this.explicitIntake.currentDraftRevision(interactionId);
    if (existingTaskChange && revision === undefined) {
      throw new UiRuntimeApiError(
        'explicit-brain.typed-revision-required',
        'humanagent.runtime.explicit-intake',
        `interaction has no reviewable typed draft revision to confirm: ${interactionId}`,
        'generate the reviewable draft before final submission',
        409,
      );
    }
    if (existingTaskChange
      && (revision!.revisionVersion !== input.draftRevisionVersion
        || revision!.revisionHash !== input.draftRevisionHash)) {
      throw new DraftRevisionError({
        code: 'confirmation-stale',
        message: 'confirmation is not bound to the current draft revision',
        draftId: revision!.draftId,
        expectedRevisionVersion: input.draftRevisionVersion,
        expectedRevisionHash: input.draftRevisionHash,
        actualRevisionVersion: revision!.revisionVersion,
        actualRevisionHash: revision!.revisionHash,
      });
    }
    if (!existingTaskChange && revision === undefined) {
      revision = await this.ensureTypedDraftRevision(interactionId, {
        executionPolicy: input.executionPolicy,
        goal: input.goal,
        scope: input.scope,
        constraints: input.constraints,
        deliverables: input.deliverables,
      });
    }
    if (revision === undefined) {
      throw new UiRuntimeApiError(
        'explicit-brain.typed-revision-required',
        'humanagent.runtime.explicit-intake',
        `interaction has no reviewable typed draft revision to confirm: ${interactionId}`,
        'generate the reviewable draft before final submission',
        409,
      );
    }
    if ((input.draftRevisionVersion !== undefined && input.draftRevisionVersion !== revision.revisionVersion)
      || (input.draftRevisionHash !== undefined && input.draftRevisionHash !== revision.revisionHash)) {
      throw new DraftRevisionError({
        code: 'confirmation-stale',
        message: 'confirmation is not bound to the current draft revision',
        draftId: revision.draftId,
        ...(input.draftRevisionVersion === undefined ? {} : { expectedRevisionVersion: input.draftRevisionVersion }),
        ...(input.draftRevisionHash === undefined ? {} : { expectedRevisionHash: input.draftRevisionHash }),
        actualRevisionVersion: revision.revisionVersion,
        actualRevisionHash: revision.revisionHash,
      });
    }
    let bindExecutionPolicy = false;
    if (input.executionPolicy !== undefined) {
      if (existingTaskChange && revision.executionPolicy === undefined) {
        throw new UiRuntimeApiError(
          'explicit-brain.existing-task-change-revision-immutable',
          RUNTIME_OWNER,
          'existing-task-change cannot mint a policy revision after the caller confirmed the exact revision',
          'refine the reviewable draft before confirmation or omit the execution policy',
          409,
        );
      }
      if (revision.executionPolicy !== undefined
        && canonicalJsonStringify(revision.executionPolicy) !== canonicalJsonStringify(input.executionPolicy)) {
        // The execution type is part of the immutable revision. A revision that
        // already fixed a different policy cannot be silently rebound at submit
        // time; the caller must submit against a revision created with the policy.
        throw new UiRuntimeApiError(
          'execution-plan.policy-immutable',
          RUNTIME_OWNER,
          `draft revision already carries a different execution policy: ${revision.draftId}`,
          'create the reviewable draft with the intended execution policy before final submission',
          409,
        );
      }
      bindExecutionPolicy = revision.executionPolicy === undefined;
    }
    const currentFields = draftFieldValues(revision, {});
    const confirmationFields = draftFieldValues(currentFields, input);
    const bindTemplate = !existingTaskChange
      && !confirmedReplayMatches
      && hasExplicitDraftFields(input)
      && canonicalJsonStringify(confirmationFields) !== canonicalJsonStringify(currentFields);
    if (bindExecutionPolicy || bindTemplate) {
      // Interpretation mints the reviewable draft before confirmation. Bind
      // only the missing typed inputs in one revision; an omitted input keeps
      // the value already carried by the draft.
      revision = await this.refineDraftWithConfirmationBindings(
        interactionId,
        revision,
        input,
        bindExecutionPolicy ? input.executionPolicy : undefined,
        bindTemplate ? confirmationFields : undefined,
      );
      this.persistExplicitBrainState();
    }

    const draftRevisionVersion = existingTaskChange ? input.draftRevisionVersion! : revision.revisionVersion;
    const draftRevisionHash = existingTaskChange ? input.draftRevisionHash! : revision.revisionHash;
    this.confirmationLedger.registerRevision({
      interactionId,
      draftId: revision.draftId,
      inputRevision: revision.inputRevision,
      draftRevisionVersion,
      draftRevisionHash,
      normalizedInput: revision.normalizedInput,
      intent: revision.proposedIntent,
      payloadRef: input.payloadRef,
      requestKind,
      ...(input.taskRef === undefined ? {} : { taskRef: input.taskRef }),
      ...(revision.taskFlow === undefined ? {} : { taskFlow: revision.taskFlow }),
      ...(revision.title === undefined ? {} : { title: revision.title }),
    });
    const confirmation = await this.explicitIntake.confirmDraftRevision({
      interactionId,
      draftId: revision.draftId,
      draftRevisionVersion,
      draftRevisionHash,
      confirmationRef: input.confirmationRef,
      confirmedBy: input.confirmedBy,
      confirmedAt: input.confirmedAt,
      payloadRef: input.payloadRef,
    });
    this.confirmationLedger.confirmRevision(confirmation);

    // Making the confirmed requirement visible to the FIFO consumer and
    // persisting the execution plan it owns must be one step for that consumer.
    // Otherwise a drain can observe the requirement while its plan is still
    // missing, read the missing plan as "this requirement owns no future
    // execution", and dispatch a scheduled requirement immediately. The
    // dispatch lock is the single owner of FIFO consumption, so holding it
    // across both writes keeps the requirement out of the immediate path.
    const submitted = await this.withDispatchLock(async () => {
      const idempotencyKey = input.idempotencyKey ?? `final-submit:${revision.draftId}:${draftRevisionVersion}:${input.confirmationRef}`;
      const receipt = await this.requirementSubmissions.submitFinal(requestKind === 'existing-task-change'
        ? {
            interactionId,
            taskId: input.taskRef!,
            draftId: revision.draftId,
            inputRevision: revision.inputRevision,
            draftRevisionVersion,
            draftRevisionHash,
            confirmationRef: input.confirmationRef,
            idempotencyKey,
            requestKind: 'existing-task-change',
          }
        : {
            interactionId,
            draftId: revision.draftId,
            inputRevision: revision.inputRevision,
            draftRevisionVersion,
            draftRevisionHash,
            confirmationRef: input.confirmationRef,
            idempotencyKey,
            requestKind: 'new-task-create',
          });
      if (revision.executionPolicy !== undefined) {
        await this.persistAuthorizedExecutionPlan(receipt.requirement, revision.executionPolicy);
      }
      return receipt;
    });
    this.projectConfirmedRequirement(revision.draftId);
    this.persistExplicitBrainState();
    this.scheduleImplicitConsumption();
    return {
      status: submitted.status,
      requirement: {
        status: submitted.status,
        ...submitted.requirement,
      },
    };
  }

  /**
   * Bind the submit-time execution policy to the current typed revision. The
   * revision owner mints the new version; the app only names the base revision
   * and the changed policy, so the immutable revision structure stays with its
   * owner. The task body remains the human-readable normalized input.
   */
  private async refineDraftWithConfirmationBindings(
    interactionId: string,
    current: DraftRevision,
    input: ConfirmExplicitRequirementInput,
    executionPolicy?: ExecutionPolicyDefinition,
    normalizedTemplate?: DraftFieldValues,
  ): Promise<DraftRevision> {
    const fields: Record<string, unknown> = {
      ...(input.goal === undefined ? {} : { goal: input.goal }),
      ...(input.scope === undefined ? {} : { scope: input.scope }),
      ...(input.constraints === undefined ? {} : { constraints: input.constraints }),
      ...(input.deliverables === undefined ? {} : { deliverables: input.deliverables }),
      ...(normalizedTemplate === undefined ? {} : {
        normalizedInput: normalizedInputForDraftFields(normalizedTemplate, normalizedTemplate),
      }),
      ...(executionPolicy === undefined ? {} : { executionPolicy }),
    };
    const idempotencyKey = `final-submit-binding:${interactionId}:${current.draftId}:${current.revisionVersion}:${canonicalJsonStringify({
      ...(normalizedTemplate === undefined ? {} : {
        normalizedInput: normalizedInputForDraftFields(normalizedTemplate, normalizedTemplate),
      }),
      ...(executionPolicy === undefined ? {} : { executionPolicy }),
    })}`;
    return await this.explicitIntake.refineDraft(interactionId, {
      draftId: current.draftId,
      baseRevisionVersion: current.revisionVersion,
      requestedRevisionHash: current.revisionHash,
      fields,
      instructionRef: `final-submit-binding:${interactionId}`,
      idempotencyKey,
    });
  }

  /**
   * The single writer of a typed draft revision. The draft-generation path
   * calls this as soon as the reviewable draft exists, so the public surface
   * can project and edit the revision before confirmation. The final-submit
   * path reuses the same implementation only when no revision exists yet, so a
   * submit that carries the execution policy still bakes that policy into the
   * one immutable revision. `undefined` means the interaction is not a typed
   * draft (no draft requestKind), so the legacy draft path stays in force.
   */
  private async ensureTypedDraftRevision(
    interactionId: string,
    options: {
      readonly executionPolicy?: ExecutionPolicyDefinition;
      readonly taskFlow?: TaskFlowBinding;
      readonly title?: string;
      readonly goal?: string;
      readonly scope?: string;
      readonly constraints?: readonly string[];
      readonly deliverables?: readonly string[];
    } = {},
  ): Promise<DraftRevision | undefined> {
    const alreadyCreated = this.explicitIntake.currentDraftRevision(interactionId);
    if (alreadyCreated !== undefined) return alreadyCreated;
    const snapshot = await this.explicitIntake.inspect(interactionId);
    const draft = snapshot.draft;
    if (!draft) return undefined;
    const currentFields = draftFieldValues({
      goal: draft.proposal,
      scope: draft.normalizedInput,
      constraints: [],
      deliverables: [],
    }, {});
    const templateFields = draftFieldValues(currentFields, options);
    const templateChanged = canonicalJsonStringify(templateFields) !== canonicalJsonStringify(currentFields);
    try {
      await this.explicitIntake.createDraft(interactionId, {
        goal: templateFields.goal,
        scope: templateFields.scope,
        constraints: templateFields.constraints,
        deliverables: templateFields.deliverables,
        normalizedInput: templateChanged
          ? normalizedInputForDraftFields(templateFields, {})
          : draft.normalizedInput,
        proposedIntent: draft.proposedIntent,
        proposal: draft.proposal,
        matchedTasks: draft.matchedTasks,
        knownFacts: draft.knownFacts,
        decisionRefs: draft.decisionRefs,
        ...(options.executionPolicy === undefined ? {} : { executionPolicy: options.executionPolicy }),
        ...(options.taskFlow === undefined ? {} : { taskFlow: options.taskFlow }),
        ...(options.title === undefined ? {} : { title: options.title }),
      });
    } catch (error) {
      // A concurrent caller may have created the revision first. Reuse that
      // exact revision instead of failing the racing caller.
      if (error instanceof ExplicitIntakeError && error.code === 'draft-already-created') {
        return this.explicitIntake.currentDraftRevision(interactionId);
      }
      // An untyped interaction keeps its legacy draft: the runtime refuses to
      // mint a typed revision without a typed draft requestKind.
      if (error instanceof ExplicitIntakeError && error.code === 'typed-request-kind-required') {
        return undefined;
      }
      throw error;
    }
    return this.explicitIntake.currentDraftRevision(interactionId);
  }

  /**
   * Compile the confirmed revision's execution policy and persist exactly one
   * subscription. Repeating or racing the same revision reuses the durable
   * subscription identity instead of creating a second plan.
   */
  private async persistAuthorizedExecutionPlan(
    requirement: AuthorizedRequirement,
    definition: ExecutionPolicyDefinition,
  ): Promise<void> {
    const port = this.subscriptionControl;
    if (!port) {
      throw new UiRuntimeApiError(
        'execution-plan.persist-unavailable',
        RUNTIME_OWNER,
        'execution plan persistence is not wired to the UI runtime',
        'start the UI runtime with the durable subscription control port',
        503,
      );
    }
    const compiled = new ExecutionPolicyCompiler().compile(requirement, definition);
    const subscriptionId = subscriptionIdForRequirement(requirement.requirementId);
    const existing = await this.subscriptionSnapshot(port, subscriptionId);
    if (existing) {
      if (existing.policyHash !== compiled.policyHash) {
        throw new UiRuntimeApiError(
          'execution-plan.policy-conflict',
          RUNTIME_OWNER,
          `subscription already exists with a different policy: ${subscriptionId}`,
          'inspect the persisted execution plan before resubmitting',
          409,
        );
      }
      return;
    }
    const subscription: Subscription = {
      subscriptionId,
      goalId: requirement.requirementId,
      scheduleRevision: 1,
      state: 'active',
      busyPolicy: definition.busyPolicy,
      currentOccurrenceOrdinal: 0,
    };
    try {
      await port.create(subscription, compiled.definition, subscriptionId);
    } catch (error) {
      if (error instanceof SubscriptionControlError && error.code === 'conflict') {
        const raced = await this.subscriptionSnapshot(port, subscriptionId);
        if (raced && raced.policyHash === compiled.policyHash) return;
      }
      throw error;
    }
  }

  private async subscriptionSnapshot(
    port: SubscriptionControlPort,
    subscriptionId: string,
  ): Promise<SubscriptionSnapshot | undefined> {
    try {
      return await port.snapshot(subscriptionId);
    } catch (error) {
      if (error instanceof SubscriptionControlError && error.code === 'not-found') return undefined;
      throw error;
    }
  }

  private projectConfirmedRequirement(draftId: string): void {
    const envelope = this.requirementInbox.find(draftId);
    if (!envelope) return;
    this.queuedRequirements.set(envelope.draftId, {
      requirementId: envelope.requirementId,
      draftId: envelope.draftId,
      fifoSeq: envelope.fifoSeq,
      normalizedInput: envelope.normalizedInput,
      queue: classifyConfirmedRequirement(envelope),
    });
  }

  /** Prevent future execution plans from entering the immediate FIFO path. */
  private async checkExecutionPolicyGate(
    envelope: RequirementEnvelope,
  ): Promise<boolean> {
    const port = this.subscriptionControl;
    if (port === undefined) return false;
    const subscriptionId = subscriptionIdForRequirement(envelope.requirementId);
    let snapshot: SubscriptionSnapshot | undefined;
    try {
      snapshot = await port.snapshot(subscriptionId);
    } catch (error) {
      if (!(error instanceof SubscriptionControlError) || error.code !== 'not-found') throw error;
    }
    // A persisted policy owns the requirement's execution responsibility for
    // every mode, including once. The immediate FIFO path is only for a
    // requirement with no execution policy.
    return snapshot !== undefined;
  }

  /**
   * Complete a policy-backed requirement without preparing an immediate FIFO
   * operation. The durable Subscription is the execution owner; this branch
   * retains only the business Task anchor and its exact committed identity.
   */
  private async completePolicyAnchoredDispatch(
    consumed: RequirementEnvelope,
    prepared: DispatchLedgerEntry,
    acknowledge = true,
  ): Promise<ExplicitBrainDispatchReceipt> {
    const existingTask = this.coordinator.taskSnapshots().find((task) => task.taskId.value === prepared.taskId.value);
    const task = existingTask ?? (consumed.taskRef
      ? this.coordinator.taskSnapshot(consumed.taskRef)
      : this.coordinator.createTask({
          taskId: prepared.taskId,
          title: consumed.title ?? taskTitleForNormalizedInput(consumed.normalizedInput),
          directive: consumed.normalizedInput,
        }));
    const isTaskInputUpdate = consumed.taskRef !== undefined
      && (consumed.intent === 'append' || consumed.intent === 'change');
    if (isTaskInputUpdate) {
      this.coordinator.appendTaskInput(task.taskId, consumed);
      if (consumed.title !== undefined && consumed.title.trim().length > 0) {
        this.coordinator.updateTaskTitle(task.taskId, consumed.title);
      }
    } else if (consumed.intent === 'create') await this.establishNewTaskIdentity(consumed, task.taskId);
    await this.explicitIntake.markDraftDispatched(consumed.draftId);
    this.persistExplicitBrainState();
    const requirement: InboxReceipt = {
      requirementId: consumed.requirementId,
      draftId: consumed.draftId,
      fifoSeq: consumed.fifoSeq,
    };
    if (acknowledge) {
      await this.requirementInbox.acknowledge({
        consumerId: RUNTIME_OWNER,
        requirementId: consumed.requirementId,
      });
      this.persistExplicitBrainState();
      this.dispatchLedger.delete(consumed.draftId);
      this.persistExplicitBrainState();
      this.implicitConsumerRequirement = undefined;
    }
    return { requirement, taskId: task.taskId };
  }

  async dispatchNextExplicitRequirement(): Promise<ExplicitBrainDispatchReceipt> {
    for (;;) {
      const attempt = await this.dispatchNextExplicitRequirementInternal();
      if (attempt.kind === 'dispatched') return attempt.receipt;
      if (attempt.kind === 'retired') {
        throw new UiRuntimeApiError(
          'explicit-brain.requirement-retired',
          RUNTIME_OWNER,
          attempt.outcome.message,
          `inspect retired requirement ${attempt.outcome.requirementId} draft ${attempt.outcome.draftId} and resubmit against a current task`,
          409,
        );
      }
      if (attempt.kind === 'empty') {
        throw new UiRuntimeApiError(
          'explicit-brain.inbox.empty',
          RUNTIME_OWNER,
          'requirement inbox has no pending entry',
          'wait for a confirmed requirement',
          409,
        );
      }
    }
  }

  private async withDispatchLock<T>(work: () => Promise<T>): Promise<T> {
    let release!: () => void;
    const previous = this.dispatchTail;
    this.dispatchTail = new Promise<void>((resolve) => { release = resolve; });
    await previous;
    try {
      return await work();
    } finally {
      release();
    }
  }

  private async dispatchNextExplicitRequirementInternal(): Promise<ExplicitBrainDispatchAttempt> {
    return this.withDispatchLock(async () => {
    let consumed: RequirementEnvelope | null = null;
    let dispatchEntry: DispatchLedgerEntry | undefined;
    let inboxBeforeRetire: RequirementInboxState | undefined;
    let retired = false;
    try {
      consumed = await this.requirementInbox.peekNext({ consumerId: RUNTIME_OWNER });
      if (!consumed) return { kind: 'empty' };
      this.implicitConsumerRequirement = {
        requirementId: consumed.requirementId,
        draftId: consumed.draftId,
        fifoSeq: consumed.fifoSeq,
      };
      const taskRef = consumed.taskRef;
      if (taskRef && !this.coordinator.taskSnapshots().some((task) => task.taskId.value === taskRef.value)) {
        inboxBeforeRetire = this.requirementInbox.exportState();
        const outcome = await this.requirementInbox.retire({
          consumerId: RUNTIME_OWNER,
          requirementId: consumed.requirementId,
          code: 'task.not.found',
          message: `confirmed append target is not in the local task store: ${taskRef.value}`,
          retiredAt: this.now().toISOString(),
        });
        retired = true;
        this.persistExplicitBrainState();
        this.implicitTerminalRequirement = {
          requirementId: outcome.requirementId,
          draftId: outcome.draftId,
          fifoSeq: outcome.fifoSeq,
        };
        this.implicitTerminalIssue = new UiRuntimeApiError(
          'explicit-brain.requirement-retired',
          RUNTIME_OWNER,
          outcome.message,
          'inspect the retired requirement and resubmit against a current task',
          409,
        );
        return { kind: 'retired', outcome };
      }
      const existingDispatch = this.dispatchLedger.get(consumed.draftId);
      if (existingDispatch) dispatchEntry = existingDispatch;
      else {
        const admission = this.classifyAndAdmitConfirmedRequirement(consumed);
        dispatchEntry = {
          draftId: consumed.draftId,
          taskId: consumed.taskRef ?? id('task', `ui-task-implicit-${consumed.draftId}`),
          operationId: id('operation', `ui-operation-implicit-${consumed.draftId}`),
        };
        this.requirementAdmissions.set(dispatchEntry.taskId.value, {
          taskId: dispatchEntry.taskId,
          queue: admission.classified.queue,
          receipt: admission,
        });
        this.queuedRequirements.delete(consumed.draftId);
        this.dispatchLedger.set(consumed.draftId, dispatchEntry);
        this.persistExplicitBrainState();
      }
      if (await this.checkExecutionPolicyGate(consumed)) {
        const receipt = await this.completePolicyAnchoredDispatch(consumed, dispatchEntry);
        return {
          kind: 'dispatched',
          receipt,
        };
      }
      return {
        kind: 'dispatched',
        receipt: await this.completePreparedDispatch(consumed, dispatchEntry),
      };
    } catch (error) {
      if (retired && inboxBeforeRetire) {
        this.requirementInbox.restoreState(inboxBeforeRetire);
      } else if (consumed) {
        this.requirementInbox.restoreAcknowledged({
          consumerId: RUNTIME_OWNER,
          requirementId: consumed.requirementId,
        });
        if (dispatchEntry) this.dispatchLedger.set(consumed.draftId, dispatchEntry);
      }
      throw apiError(error);
    }
    });
  }

  private async dispatchConfirmedRequirementThroughCoordinator(
    envelope: RequirementEnvelope,
    admission: RequirementAdmissionReceipt,
    scope: ScopeRef,
    inputRevision: number,
  ): Promise<import('../../../runtime/src/admission/index.js').ImplicitRequirementDispatchResult> {
    this.implicitConsumerRequirement = {
      requirementId: envelope.requirementId,
      draftId: envelope.draftId,
      fifoSeq: envelope.fifoSeq,
    };
    const existingDispatch = this.dispatchLedger.get(envelope.draftId);
    let dispatchEntry = existingDispatch;
    if (!dispatchEntry) {
      dispatchEntry = {
        draftId: envelope.draftId,
        taskId: envelope.taskRef ?? id('task', `ui-task-implicit-${envelope.draftId}`),
        operationId: id('operation', `ui-operation-implicit-${envelope.draftId}`),
      };
      this.requirementAdmissions.set(dispatchEntry.taskId.value, {
        taskId: dispatchEntry.taskId,
        queue: admission.classified.queue,
        receipt: admission,
      });
      this.queuedRequirements.delete(envelope.draftId);
      this.dispatchLedger.set(envelope.draftId, dispatchEntry);
      this.persistExplicitBrainState();
    }
    if (await this.checkExecutionPolicyGate(envelope)) {
      const receipt = await this.completePolicyAnchoredDispatch(envelope, dispatchEntry, false);
      return {
        status: 'succeeded',
        envelope,
        admission,
        ownerId: RUNTIME_OWNER,
        scope,
        inputRevision,
        taskId: receipt.taskId,
        evidenceRefs: [],
      };
    }
    const receipt = await this.completePreparedDispatch(envelope, dispatchEntry, false);
    return {
      status: 'succeeded',
      envelope,
      admission,
      ownerId: RUNTIME_OWNER,
      scope,
      ...(receipt.executionEpoch === undefined ? {} : { executionEpoch: receipt.executionEpoch }),
      inputRevision,
      taskId: receipt.taskId,
      ...(receipt.operationId === undefined ? {} : { operationId: receipt.operationId.value }),
      evidenceRefs: [],
    };
  }

  /**
   * A real Task submission only confirms intent, so the task-scoped grant is
   * the single execution authority: an ungranted Task retains its prepared
   * operation without auto-starting. The explicit `fake` launch binds no
   * real grant port and keeps its historical fixture simulation.
   */
  private async executionAutoStartAllowed(taskId: TaskId): Promise<boolean> {
    const port = this.options.taskGrantPort;
    if (port === undefined) return true;
    const readback = await port.readTaskGrant(taskId);
    return readback.grant?.state === 'granted'
      && (this.options.principalOwner === undefined || readback.grant.owner === this.options.principalOwner);
  }

  private async grantTaskExecutionIfMissing(taskId: TaskId, requestId: string, owner: string): Promise<void> {
    const port = this.options.taskGrantPort;
    if (port === undefined) return;
    const readback = await port.readTaskGrant(taskId);
    if (readback.grant !== null) return;
    const scope: ScopeRef = { organId: this.options.organId, taskId };
    await port.grant({
      requestId,
      taskId,
      owner,
      capability: {
        actionId: TASK_EXECUTION_ACTION_ID,
        capabilities: [PROVIDER_EXECUTION_CAPABILITY],
        scope,
      },
      expectedRevision: 0,
    });
  }

  /**
   * Default prepareExecution wrapping. A native driver already owns the real
   * pipeline.execute assignment, so only non-native assemblies orchestrate.
   */
  private defaultOrchestrate(): { orchestrate?: true } {
    return this.options.runtimeComposition?.createTaskAssembly !== undefined
      ? { orchestrate: true }
      : {};
  }

  private async completePreparedDispatch(
    consumed: RequirementEnvelope,
    prepared: DispatchLedgerEntry,
    acknowledge = true,
  ): Promise<ExplicitBrainDispatchReceipt> {
    const existingTask = this.coordinator.taskSnapshots().find((task) => task.taskId.value === prepared.taskId.value);
    const task = existingTask ?? (consumed.taskRef
      ? this.coordinator.taskSnapshot(consumed.taskRef)
      : this.coordinator.createTask({
          taskId: prepared.taskId,
          title: consumed.title ?? taskTitleForNormalizedInput(consumed.normalizedInput),
          directive: consumed.normalizedInput,
        }));
    const admission = this.requirementAdmissions.get(prepared.taskId.value)?.receipt;
    const implicitRequirement = admission === undefined
      ? undefined
      : { envelope: consumed, admission };
    const operationId = prepared.operationId;
    let executionEpoch = prepared.executionEpoch;
    const isTaskInputUpdate = consumed.taskRef !== undefined
      && (consumed.intent === 'append' || consumed.intent === 'change');
    // A genuine new-task create binds the confirmed typed requirement source to
    // the Task before any execution may start. Existing-task append/change keeps
    // the Task's original immutable identity; legacy non-typed submits have no
    // typed final receipt and receive no fabricated identity.
    if (!isTaskInputUpdate && consumed.intent === 'create') {
      await this.establishNewTaskIdentity(consumed, task.taskId);
    } else if (isTaskInputUpdate && consumed.title !== undefined && consumed.title.trim().length > 0) {
      this.coordinator.updateTaskTitle(task.taskId, consumed.title);
    }
    // A genuine new-task create is the user's single explicit confirmation.
    // When the real task-scoped grant authority is bound and this task has no
    // durable grant yet, bind the verified principal's default execution grant
    // so the confirmed create can auto-start. Existing-task append/change and
    // every already-granted task keep the existing grant decision untouched.
    if (!isTaskInputUpdate && consumed.intent === 'create'
      && this.options.taskGrantPort !== undefined
      && this.options.principalOwner !== undefined
      && (this.mode === 'fake' || consumed.confirmedBy === this.options.principalOwner)) {
      await this.grantTaskExecutionIfMissing(
        task.taskId,
        `confirmation:${consumed.requirementId}:${task.taskId.value}`,
        this.options.principalOwner,
      );
    }
    // Confirmation only confirms intent. Execution auto-starts only when the
    // bound task-scoped grant already authorizes the verified origin; otherwise
    // the materialized Task waits for an independent, granted start.
    const autoStart = await this.executionAutoStartAllowed(task.taskId);
    if (isTaskInputUpdate) {
      // Route `append`/`change` intents to this task's input mailbox instead of
      // overwriting its directive with a fresh execution. `appendTaskRevision`
      // is the single owner of the append-without-overwrite rule; the revision
      // is retained and consumed by the next execution cycle.
      this.coordinator.appendTaskInput(task.taskId, consumed);
      this.persistExplicitBrainState();
      const current = this.coordinator.taskSnapshot(task.taskId);
      if (executionEpoch === undefined) {
        if (this.isTaskOccupyingExecutionSlot(current) || current.executionRelease === 'prepared') {
          // The target is busy. Do not start a conflicting execution (that used
          // to surface as task.busy); keep the confirmed requirement pending in
          // the FIFO so the running task's terminal wake consumes the appended
          // input on the next execution cycle instead.
          throw new RequirementAdmissionError({
            status: 'waiting',
            queue: 'interactive',
            ownerId: 'runtime-coordinator',
            condition: 'task.input.pending',
            nextAction: { kind: 'wait', ref: 'task.input.pending' },
            reason: `append queued behind the running execution of task ${task.taskId.value}`,
          });
        }
        const pending = this.coordinator.pendingTaskInput(task.taskId);
        const prompt = pending ? pending.envelope.normalizedInput : consumed.normalizedInput;
        // A change/append to a settled task is its own execution cycle. Prepare
        // it as the grant-gated occurrence even before authorization, so the
        // task-scoped grant releases exactly this change instead of the
        // requirement silently stopping after the mailbox append. The revision
        // is consumed by the prepared cycle; release only starts it once the
        // grant authorizes the origin.
        const settled = current.executionEpoch !== undefined;
        if (settled || autoStart) {
          const execution = this.coordinator.prepareExecution(task.taskId, {
            prompt,
            ...this.defaultOrchestrate(),
            operationId,
            ...(implicitRequirement === undefined ? {} : { implicitRequirement }),
          });
          executionEpoch = execution.executionEpoch;
          if (pending) this.coordinator.consumeTaskInput(task.taskId, pending.inputRevision);
          if (autoStart) {
            await this.coordinator.releaseExecution(task.taskId, execution.operationId);
          }
        }
      }
      const started: DispatchLedgerEntry = {
        ...prepared,
        operationId,
        executionEpoch,
      };
      this.dispatchLedger.set(consumed.draftId, started);
      this.persistExplicitBrainState();
    } else if (executionEpoch === undefined) {
      if (
        task.operationId === operationId.value
        && task.executionEpoch !== undefined
        && this.coordinator.hasOperationStarted(operationId)
      ) {
        executionEpoch = task.executionEpoch;
      } else {
        const execution = this.coordinator.prepareExecution(task.taskId, {
          prompt: consumed.normalizedInput,
          ...this.defaultOrchestrate(),
          operationId,
          ...(implicitRequirement === undefined ? {} : { implicitRequirement }),
        });
        executionEpoch = execution.executionEpoch;
      }
      // A retry may find the identical operation already released or terminal.
      // Only a prepared allocation owes another release; releasing an already
      // released cycle would strand the confirmed FIFO entry.
      if (autoStart && executionEpoch !== undefined
        && this.coordinator.taskSnapshot(task.taskId).executionRelease === 'prepared') {
        await this.coordinator.releaseExecution(task.taskId, operationId);
      }
      const started: DispatchLedgerEntry = {
        ...prepared,
        operationId,
        executionEpoch,
      };
      this.dispatchLedger.set(consumed.draftId, started);
      this.persistExplicitBrainState();
    }
    // Allocation alone does not start execution. Only a released operation is watched.
    if (autoStart && executionEpoch !== undefined) this.watchExecutionForImplicitWakeup(operationId);
    await this.explicitIntake.markDraftDispatched(consumed.draftId);
    this.persistExplicitBrainState();
    const requirement: InboxReceipt = {
      requirementId: consumed.requirementId,
      draftId: consumed.draftId,
      fifoSeq: consumed.fifoSeq,
    };
    if (acknowledge) {
      await this.requirementInbox.acknowledge({
        consumerId: RUNTIME_OWNER,
        requirementId: consumed.requirementId,
      });
      this.persistExplicitBrainState();
      this.dispatchLedger.delete(consumed.draftId);
      this.persistExplicitBrainState();
      this.implicitConsumerRequirement = undefined;
    }
    return {
      requirement,
      taskId: task.taskId,
      ...(executionEpoch === undefined ? {} : { operationId, executionEpoch }),
    };
  }

  /**
   * Bind the exact typed final-submit source to a genuine new-task create.
   *
   * The requirement envelope does not carry the typed revision hash or
   * confirmation reference, so the source can only come from the existing
   * `RequirementSubmissionOwner` typed receipt. The match is bound to the
   * requirement's FIFO identity, so a retry that reuses the same Task and the
   * same source resolves the same receipt. A legacy non-typed submit has no
   * typed receipt and keeps its prior scope with no identity.
   */
  private async establishNewTaskIdentity(consumed: RequirementEnvelope, taskId: TaskId): Promise<void> {
    const source = this.typedFinalRequirementFor(consumed);
    if (source === undefined) return;
    const taskIdentity = this.options.taskIdentity;
    if (taskIdentity === undefined) {
      throw new UiRuntimeApiError(
        'explicit-brain.task-identity-owner-missing',
        APP_OWNER,
        `typed new-task requirement ${consumed.requirementId} cannot be established without the Task identity owner`,
        'assemble the Task identity consumer over the runtime control journal',
        500,
      );
    }
    await taskIdentity.establish({
      scope: { organId: this.options.organId, taskId },
      source: {
        requirementId: source.requirementId,
        inputRevision: source.inputRevision,
        draftId: source.draftId,
        draftRevisionVersion: source.draftRevisionVersion,
        draftRevisionHash: source.draftRevisionHash,
        confirmationRef: source.confirmationRef,
      },
      ...(consumed.title === undefined ? {} : { title: consumed.title }),
      ...(consumed.taskFlow === undefined ? {} : { taskFlow: consumed.taskFlow }),
    });
  }

  /**
   * The exact typed final-submit receipt for this consumed requirement, or
   * `undefined` when this is a legacy non-typed submission. The receipt is the
   * only owner of the revision hash and confirmation reference, so a partial
   * identity match is an explicit source conflict rather than a silent default.
   */
  private typedFinalRequirementFor(consumed: RequirementEnvelope): AuthorizedRequirement | undefined {
    const candidates = this.requirementSubmissions.finalReceipts()
      .map((receipt) => receipt.requirement)
      .filter((requirement) => requirement.requirementId === consumed.requirementId
        && requirement.draftId === consumed.draftId
        && requirement.inputRevision === consumed.inputRevision);
    if (candidates.length === 0) {
      if (this.confirmationLedger.currentRevision(consumed.draftId) === undefined) return undefined;
      throw new UiRuntimeApiError(
        'explicit-brain.task-identity-source-missing', APP_OWNER,
        `requirement ${consumed.requirementId} has no exact typed final-submit source for this FIFO entry`,
        'inspect the final-submit receipt before retrying dispatch', 409,
      );
    }
    const exact = candidates.find((requirement) => requirement.fifoSeq === consumed.fifoSeq
      && requirement.payloadRef === consumed.payloadRef);
    if (exact === undefined) {
      throw new UiRuntimeApiError(
        'explicit-brain.task-identity-source-conflict',
        APP_OWNER,
        `requirement ${consumed.requirementId} has no exact typed final-submit source for this FIFO entry`,
        'inspect the persisted final-submit receipt before retrying dispatch',
        409,
      );
    }
    return exact;
  }

  private providerAdmissionInputs() {
    const status = this.status();
    const providerRequestable = this.canStartProviderExecution(status);
    const health = status.state === 'ready'
      ? 'healthy' as const
      : status.state === 'degraded'
        ? 'degraded' as const
        : status.state === 'unknown'
          ? 'unknown' as const
          : 'unhealthy' as const;
    const availableCapabilities = providerRequestable
      ? [PROVIDER_EXECUTION_CAPABILITY]
      : [];
    const unknownHealthRequestable = status.state === 'unknown' && providerRequestable;
    return { health, availableCapabilities, unknownHealthRequestable };
  }

  private isTaskOccupyingExecutionSlot(task: RuntimeTaskSnapshot): boolean {
    return task.state === 'running' || task.state === 'settling' || task.executionRelease === 'releasing';
  }

  private classifyAndAdmitConfirmedRequirement(envelope: RequirementEnvelope): RequirementAdmissionReceipt {
    const { health, availableCapabilities, unknownHealthRequestable } = this.providerAdmissionInputs();
    const queue = classifyConfirmedRequirement(envelope);
    const tasks = this.coordinator.taskSnapshots();
    const isTaskInputUpdate = envelope.taskRef !== undefined
      && (envelope.intent === 'append' || envelope.intent === 'change');
    const runningTasks = tasks.filter((task) => this.isTaskOccupyingExecutionSlot(task));
    return admitRequirement({
      envelope,
      queue: defaultAdmissionQueueConfig(
        queue,
        queue === 'execution' ? this.effectiveExecutionConcurrencyLimit() : this.options.maxConcurrentTasks,
      ),
      registeredQueues: ADMISSION_QUEUE_KINDS,
      queueLoad: {
        // An append/change to an already-running task does not occupy a new
        // pipeline slot — it goes to that task's input mailbox and is consumed
        // on the task's next execution cycle. Exclude the target task's own
        // running status so it is admitted and deferral happens downstream;
        // other running/settling tasks still consume the shared pipeline slot.
        running: isTaskInputUpdate
          ? runningTasks.filter((task) => task.taskId.value !== envelope.taskRef!.value).length
          : runningTasks.length,
        queued: tasks.filter((task) => task.state === 'created' || task.state === 'admitted').length,
      },
      requiredCapabilities: [PROVIDER_EXECUTION_CAPABILITY],
      availableCapabilities,
      health,
      unknownHealthRequestable,
      requiredInputRefs: [envelope.payloadRef],
      providedInputRefs: [envelope.payloadRef],
      checkpoint: { recoverable: true },
      ownerId: 'runtime-coordinator',
    });
  }

  private scheduleImplicitConsumption(): void {
    if (!this.implicitConsumerEnabled || this.implicitConsumerScheduled) return;
    this.implicitConsumerScheduled = true;
    // Drain after a short visibility window, not on the next macrotask, so the
    // confirming HTTP response is written and a following status/task read can
    // still observe the requirement as a genuine queued FIFO entry.
    this.implicitConsumerTimer = setTimeout(() => {
      this.implicitConsumerTimer = undefined;
      this.implicitConsumerScheduled = false;
      const run = this.consumePendingRequirements();
      this.implicitConsumptionRun = run;
      void run.then(
        () => {
          if (this.implicitConsumptionRun === run) this.implicitConsumptionRun = undefined;
        },
        (error: unknown) => {
          this.implicitConsumerIssue = apiError(error);
          if (this.implicitConsumptionRun === run) this.implicitConsumptionRun = undefined;
        },
      );
    }, QUEUED_VISIBILITY_WINDOW_MS);
  }

  private async consumePendingRequirements(): Promise<void> {
    while (this.implicitConsumerEnabled) {
      try {
        const { health, availableCapabilities, unknownHealthRequestable } = this.providerAdmissionInputs();
        // Share the explicit dispatch mutex so a manual /api/explicit/dispatch-next
        // cannot interleave with the background FIFO drain on the same head.
        const attempt = await this.withDispatchLock(() => this.implicitBrain.drainNext({
          queueLoad: {
            running: this.coordinator.taskSnapshots().filter((task) => this.isTaskOccupyingExecutionSlot(task)).length,
            queued: this.coordinator.taskSnapshots().filter((task) => task.state === 'created' || task.state === 'admitted').length,
          },
          requiredCapabilities: [PROVIDER_EXECUTION_CAPABILITY],
          availableCapabilities,
          health,
          unknownHealthRequestable,
          requiredInputRefs: ['task://pending'],
          providedInputRefs: ['task://pending'],
          checkpoint: { recoverable: true },
        }));
        if (attempt.kind === 'retired') {
          this.implicitConsumerIssue = undefined;
          continue;
        }
        if (attempt.kind === 'empty') {
          this.implicitConsumerIssue = undefined;
          this.implicitConsumerRequirement = undefined;
          return;
        }
        this.implicitConsumerIssue = undefined;
        if (attempt.kind === 'succeeded' && attempt.envelope) {
          this.dispatchLedger.delete(attempt.envelope.draftId);
          this.implicitConsumerRequirement = undefined;
          this.persistExplicitBrainState();
        }
      } catch (error) {
        const issue = apiError(error);
        this.implicitConsumerIssue = issue;
        if (issue.code === 'implicit-admission.waiting' || issue.code === 'implicit-admission.blocked') return;
        throw issue;
      }
    }
  }

  private async retireMissingTaskRefHead(head: RequirementEnvelope): Promise<boolean> {
    if (!head.taskRef || this.coordinator.taskSnapshots().some((task) => task.taskId.value === head.taskRef!.value)) {
      return false;
    }
    const outcome = await this.requirementInbox.retire({
      consumerId: RUNTIME_OWNER,
      requirementId: head.requirementId,
      code: 'task.not.found',
      message: `confirmed append target is not in the local task store: ${head.taskRef.value}`,
      retiredAt: this.now().toISOString(),
    });
    this.persistExplicitBrainState();
    this.implicitTerminalRequirement = {
      requirementId: outcome.requirementId,
      draftId: outcome.draftId,
      fifoSeq: outcome.fifoSeq,
    };
    this.implicitTerminalIssue = new UiRuntimeApiError(
      'explicit-brain.requirement-retired',
      RUNTIME_OWNER,
      outcome.message,
      'inspect the retired requirement and resubmit against a current task',
      409,
    );
    return true;
  }

  private watchExecutionForImplicitWakeup(operationId: OperationId): void {
    if (this.implicitWatchedOperations.has(operationId.value)) return;
    this.implicitWatchedOperations.add(operationId.value);
    let unsubscribe: () => void = () => {};
    const finish = (): void => {
      if (!this.implicitWatchedOperations.delete(operationId.value)) return;
      unsubscribe();
      const taskId = this.coordinator.operationTask(operationId);
      const task = this.coordinator.taskSnapshot(taskId);
      if (task.operationId !== undefined && task.operationId !== operationId.value
        && this.isTaskOccupyingExecutionSlot(task)) {
        this.watchExecutionForImplicitWakeup(id('operation', task.operationId));
        return;
      }
      // A same-operation final may arrive just before finalize clears its
      // running state. Keep its normal deferred FIFO wake.
      this.scheduleImplicitConsumption();
    };
    const subscription = this.coordinator.subscribeReplay(operationId, undefined, (event) => {
      if (event.kind !== 'execution.terminal' || event.terminalPhase !== 'final') return;
      finish();
    });
    unsubscribe = subscription.unsubscribe;
    if (subscription.replay.some((event) => event.kind === 'execution.terminal' && event.terminalPhase === 'final')) finish();
  }

  /**
   * A retirement is the current scheduling terminal only while it is still the
   * latest FIFO event. nextFifoSeq advances on every append, so an outcome at
   * fifoSeq is current exactly when fifoSeq + 1 === nextFifoSeq and no newer
   * head is pending. Once a newer requirement has been enqueued, the earlier
   * outcome is journal history, not the current head state, and must no longer
   * project blocked/explicit-brain.requirement-retired.
   */
  private isCurrentFifoTerminal(state: RequirementInboxState): boolean {
    const terminal = state.terminalOutcomes?.at(-1);
    return terminal !== undefined
      && state.pendingDraftIds.length === 0
      && terminal.fifoSeq + 1 === state.nextFifoSeq;
  }

  private implicitSchedulingProjection(): import('../../../ui/contracts/runtime.js').RuntimeStatusProjection['implicitScheduling'] {
    const inboxState = this.requirementInbox.exportState();
    const terminalIsCurrent = this.isCurrentFifoTerminal(inboxState);
    const terminalOutcomeAtHead = terminalIsCurrent ? inboxState.terminalOutcomes?.at(-1) : undefined;
    const headIssue = this.implicitConsumerIssue ?? this.implicitTerminalIssue;
    // Requirements behind a blocked, waiting, or retired FIFO head are still
    // confirmed and undelivered; project that backlog instead of only the head.
    // Any other head issue (for example a dispatch or persistence failure) is a
    // real failure terminal: it must stay the primary projection with its own
    // code/message/nextAction so the failure is never hidden by the queued
    // projection of a later requirement, even when an earlier retirement left a
    // stale terminal outcome behind.
    const headIsBacklogTerminal = headIssue === undefined
      || headIssue.code === 'implicit-admission.waiting'
      || headIssue.code === 'implicit-admission.blocked'
      || headIssue.code === 'explicit-brain.requirement-retired';
    if (headIsBacklogTerminal && (headIssue || terminalOutcomeAtHead)) {
      const queuedBacklog = this.queuedBacklogProjection(headIssue);
      if (queuedBacklog) return queuedBacklog;
    }
    if (this.implicitConsumerIssue) {
      const pendingState = this.requirementInbox.exportState();
      const pendingDraftId = pendingState.pendingDraftIds[0];
      const pending = pendingDraftId
        ? pendingState.envelopes.find((envelope) => envelope.draftId === pendingDraftId)
        : undefined;
      const requirement = this.implicitConsumerRequirement ?? pending;
      if (!requirement) return undefined;
      return {
        state: this.implicitConsumerIssue.code === 'implicit-admission.waiting'
          ? 'waiting'
          : this.implicitConsumerIssue.code === 'implicit-admission.blocked'
            ? 'blocked'
            : 'failed',
        code: this.implicitConsumerIssue.code,
        ownerId: this.implicitConsumerIssue.ownerId,
        message: this.implicitConsumerIssue.message,
        nextAction: this.implicitConsumerIssue.nextAction,
        requirementId: requirement.requirementId,
        draftId: requirement.draftId,
        fifoSeq: requirement.fifoSeq,
      };
    }
    if (terminalIsCurrent && this.implicitTerminalIssue && this.implicitTerminalRequirement) {
      return {
        state: 'blocked',
        code: this.implicitTerminalIssue.code,
        ownerId: this.implicitTerminalIssue.ownerId,
        message: this.implicitTerminalIssue.message,
        nextAction: this.implicitTerminalIssue.nextAction,
        requirementId: this.implicitTerminalRequirement.requirementId,
        draftId: this.implicitTerminalRequirement.draftId,
        fifoSeq: this.implicitTerminalRequirement.fifoSeq,
      };
    }
    if (terminalOutcomeAtHead) {
      return {
        state: 'blocked',
        code: 'explicit-brain.requirement-retired',
        ownerId: RUNTIME_OWNER,
        message: terminalOutcomeAtHead.message,
        nextAction: 'inspect the retired requirement and resubmit against a current task',
        requirementId: terminalOutcomeAtHead.requirementId,
        draftId: terminalOutcomeAtHead.draftId,
        fifoSeq: terminalOutcomeAtHead.fifoSeq,
      };
    }
    return undefined;
  }

  /**
   * Commit a terminal success fact and its request number as one durable save.
   * The mutation, the explicit-brain.state append and the rollback all run in
   * one synchronous block, so a failed append restores only this interaction's
   * uncommitted transition: a success another interaction committed earlier is
   * already inside the captured state and is not reverted.
   */
  private commitExplicitIntakeSuccess<T>(
    mutate: () => T,
    roundCheckpointInteractionId?: string,
    options?: { readonly requireDurableCommit?: boolean },
  ): T {
    const previous = this.explicitIntake.exportState();
    let result: T;
    let commitRef: string | undefined;
    try {
      result = mutate();
      commitRef = this.persistExplicitBrainState();
      if (options?.requireDurableCommit === true && commitRef === undefined) {
        throw new UiRuntimeApiError(
          'explicit-brain.journal-required',
          RUNTIME_OWNER,
          '当前服务未绑定持久化日志，无法保存部分轮次状态。',
          '请为服务配置持久化日志后重试',
          503,
        );
      }
    } catch (error) {
      this.explicitIntake.restoreState(previous);
      throw error;
    }
    if (commitRef !== undefined && roundCheckpointInteractionId !== undefined) {
      const committed = this.explicitIntake.exportState();
      try {
        this.explicitIntake.recordRoundCheckpoint(roundCheckpointInteractionId, commitRef);
        this.persistExplicitBrainState();
      } catch {
        // The primary outcome append succeeded; keep committed live state and return
        // the committed result rather than failing the caller after commit.
        this.explicitIntake.restoreState(committed);
      }
    }
    return result;
  }

  /**
   * Allocate the user-facing request number in the same save as the
   * authoritative requirement submission receipt. The submission owner has
   * already recorded the receipt when this callback runs, so one journal
   * append carries both facts. A failed append rolls the allocation back and
   * rethrows so the submission is not reported as accepted.
   */
  private commitSubmittedRequestNumber(receipt: PersistedSubmittedReceipt): void {
    const previous = this.explicitIntake.exportState();
    try {
      this.explicitIntake.assignRequestNumber(receipt.interactionId);
      this.persistExplicitBrainState();
    } catch (error) {
      this.explicitIntake.restoreState(previous);
      throw error;
    }
  }

  private persistExplicitBrainState(): string | undefined {
    const controlSnapshot = !this.hasFileControlRosterStore
      ? this.controlRosterStore.readSnapshot()
      : undefined;
    const state: RuntimeExplicitBrainJournalState & {
      readonly finalSubmissions?: readonly PersistedFinalSubmitReceipt[];
      readonly hiddenRoundKeys?: readonly string[];
      readonly implicitOrchestrationLimit?: number;
      readonly projectMembersByProject?: Record<string, readonly ProjectMemberRecord[]>;
    } = {
      intake: this.explicitIntake.exportState(),
      inbox: this.requirementInbox.exportState(),
      confirmationLedger: this.confirmationLedger.exportState(),
      dispatchLedger: [...this.dispatchLedger.values()].map((entry) => entry),
      requirementAdmissions: [...this.requirementAdmissions.values()].map((admission) => admission),
      submittedSubmissions: this.requirementSubmissions.submittedReceipts() as readonly PersistedSubmittedReceipt[],
      finalSubmissions: this.requirementSubmissions.finalReceipts(),
      hiddenRoundKeys: [...this.hiddenMainTopicRoundKeys],
      ...(controlSnapshot?.implicitOrchestrationMaxRuntimes === undefined
        ? {}
        : { implicitOrchestrationLimit: controlSnapshot.implicitOrchestrationMaxRuntimes }),
      ...(controlSnapshot && Object.keys(controlSnapshot.projects).length > 0
        ? { projectMembersByProject: controlSnapshot.projects }
        : {}),
      decisionTraces: this.explicitBrainTraceRecords.map((record) => record),
      taskInputRevisions: this.coordinator.exportTaskInputRevisions().map((entry) => entry),
    };
    const targetJournal = this.options.interactionJournal ?? this.options.journal;
    targetJournal?.append({
      kind: 'explicit-brain.state',
      state,
    });
    return targetJournal?.lastCommitRef?.();
  }
}

function memoryFailure(error: MemoryIssue): UiRuntimeApiError {
  return new UiRuntimeApiError(
    error.code,
    error.ownerId,
    error.message,
    `${error.nextAction.kind}${error.nextAction.ref ? `:${error.nextAction.ref}` : ''}`,
    error.code === 'memory-binding-missing' ? 404 : 409,
  );
}

function memoryScope(input: RuntimeExecutionDriverInput, projectKey: string): CanonicalMemoryScope {
  return {
    namespace: 'project',
    projectKey,
    organId: input.scope.organId,
    taskId: input.taskId,
  };
}

function builtinTemplateRoot(): string {
  const configured = process.env.HUMANAGENT_TEMPLATE_ROOT?.trim();
  if (configured) return configured;
  const moduleRoot = dirname(fileURLToPath(import.meta.url));
  const candidates = [
    join(moduleRoot, '../../../agent-templates/templates'),
    join(process.cwd(), 'packages', 'agent-templates', 'templates'),
  ];
  const root = candidates.find((candidate) => existsSync(join(candidate, 'builtin', 'prompt-registry.json')));
  if (!root) {
    throw new UiRuntimeApiError(
      'memory-context-policy-unavailable',
      APP_OWNER,
      'execution agent template root is not configured',
      'configure the locked builtin template root before starting an execution',
      409,
    );
  }
  return root;
}

async function loadExecutionMemoryContextPolicy(): Promise<MemoryContextPolicy> {
  try {
    const manifest = await loadBuiltinAgentTemplate(builtinTemplateRoot(), 'execution', '1.1.0');
    return manifest.memoryContextPolicy;
  } catch (error) {
    if (error instanceof UiRuntimeApiError) throw error;
    throw new UiRuntimeApiError(
      'memory-context-policy-unavailable',
      APP_OWNER,
      `execution agent template policy could not be loaded: ${error instanceof Error ? error.message : String(error)}`,
      'repair the locked builtin execution template before starting an execution',
      409,
    );
  }
}

export class MemoryContextCapture implements AgentMemoryContextInjectionPort {
  private readonly contexts = new Map<string, AgentMemoryContext>();

  constructor(private readonly backend: DeterministicMemoryBackend) {}

  async recall(input: AgentMemoryContextRequest): Promise<AgentMemoryContext> {
    const context = await this.backend.recall(input);
    this.contexts.set(`${input.agentRuntimeId}:${context.contextId}`, context);
    return context;
  }

  async attach(input: { readonly agentRuntimeId: string; readonly context: AgentMemoryContext }): Promise<{ readonly contextId: string; readonly attached: boolean }> {
    return this.backend.attach(input);
  }

  take(agentRuntimeId: string, contextId: string): AgentMemoryContext | undefined {
    const key = `${agentRuntimeId}:${contextId}`;
    const context = this.contexts.get(key);
    if (context) this.contexts.delete(key);
    return context;
  }
}

export class MemoryBoundExecutionDriver implements AgentDriver {
  readonly kind: string;
  private binding?: {
    readonly context: AgentMemoryContext;
    readonly receipt: MemoryContextReceipt;
  };

  /**
   * Forwards the native standard-turn lifecycle. The coordinator uses this
   * presence to choose the native lane instead of opening a second coordinator
   * active turn for the same business turn.
   */
  get standardTurn(): RuntimeExecutionDriver['standardTurn'] {
    return (this.driver as Partial<RuntimeExecutionDriver>).standardTurn;
  }

  constructor(
    private readonly driver: AgentDriver & { close(): Promise<ProviderCloseResult> },
    private readonly input: RuntimeExecutionDriverInput,
    private readonly composition: UiRuntimeMemoryComposition,
    private readonly injection: MemoryContextCapture,
    private readonly onBound: (bound: BoundMemoryContext) => void,
  ) {
    this.kind = driver.kind;
  }

  async capabilities(): Promise<AgentCapabilities> {
    return this.driver.capabilities();
  }

  async start(input: AgentStartRequest): Promise<AgentHandle> {
    await this.bindMemory();
    return this.driver.start(input);
  }

  async resume(input: AgentResumeRequest): Promise<AgentHandle> {
    await this.bindMemory();
    return this.driver.resume(input);
  }

  submit(input: AgentInput): Promise<AgentOutput> {
    return this.driver.submit(input);
  }

  observe(input: { readonly runtimeId: string }): AsyncIterable<AgentEvent> {
    return this.driver.observe(input);
  }

  requestStop(input: { readonly runtimeId: string; readonly executionEpoch: number; readonly operationId: OperationId }): Promise<StopRequestReceipt> {
    return this.driver.requestStop(input);
  }

  settle(input: { readonly runtimeId: string; readonly executionEpoch: number }): Promise<AgentClosure> {
    return this.driver.settle(input);
  }

  /**
   * Hands the inner driver the child-call manager that already exists on this
   * task's assembly. This wrapper only forwards the typed manager; it never
   * builds a manager, pool, driver or assembly of its own.
   */
  bindChildCallManager(manager: Pick<OrchestrationManager, 'callChild'>, observer?: RuntimeChildLifecycleObserver): void {
    (this.driver as Partial<RuntimeExecutionDriver & { bindChildCallManager?: (manager: Pick<OrchestrationManager, 'callChild'>, observer?: RuntimeChildLifecycleObserver) => void }>)
      .bindChildCallManager?.(manager, observer);
  }

  close(): Promise<ProviderCloseResult> {
    return this.driver.close();
  }

  private async bindMemory(): Promise<void> {
    if (this.binding) return;
    const backendRef = `memory://${this.composition.projectKey}`;
    const scope = memoryScope(this.input, this.composition.projectKey);
    try {
      this.composition.coordinator.bindTask({
        taskId: this.input.taskId,
        assignmentId: this.input.assignmentId,
        executionEpoch: this.input.executionEpoch,
        projectKey: this.composition.projectKey,
        scope,
        backendRef,
        indexVersion: this.composition.backend.indexVersion,
        operations: this.composition.backend,
        injection: this.injection,
        ownerId: APP_OWNER,
      });
    } catch (error) {
      if (error instanceof MemoryCoordinatorError) {
        throw new UiRuntimeApiError(
          'memory-binding-mismatch',
          'memory-coordinator',
          error.message,
          'start a new task or refresh memory binding',
          409,
        );
      }
      throw error;
    }
    const runtimeBinding = this.composition.coordinator.bindRuntime({
      agentRuntimeId: this.input.runtimeId,
      taskId: this.input.taskId,
      assignmentId: this.input.assignmentId,
      roleId: this.composition.roleId ?? 'execution',
      executionEpoch: this.input.executionEpoch,
    });
    if (runtimeBinding.status !== 'ready') throw memoryFailure(runtimeBinding.issue);
    const policy = await loadExecutionMemoryContextPolicy();
    const request: AgentMemoryContextRequest = {
      agentRuntimeId: this.input.runtimeId,
      roleId: this.composition.roleId ?? 'execution',
      taskId: this.input.taskId,
      scope,
      layers: policy.allowedLayers,
      tokenBudget: this.composition.tokenBudget ?? 4096,
      executionEpoch: this.input.executionEpoch,
      evidenceRequired: true,
    };
    const recalled = await this.composition.coordinator.recall(request);
    if (recalled.status !== 'ready') throw memoryFailure(recalled.issue);
    const context = this.injection.take(this.input.runtimeId, recalled.value.contextId);
    if (!context) {
      throw new UiRuntimeApiError(
        'memory-context-unavailable',
        'memory-coordinator',
        'memory context was not captured from the bound injection port',
        'recall memory context before attaching it',
        409,
      );
    }
    const attached = await this.composition.coordinator.attach({
      agentRuntimeId: this.input.runtimeId,
      taskId: this.input.taskId,
      scope,
      executionEpoch: this.input.executionEpoch,
      context,
    });
    if (attached.status !== 'ready') throw memoryFailure(attached.issue);
    this.binding = {
      context,
      receipt: recalled.value,
    };
    this.onBound({
      executionEpoch: recalled.value.executionEpoch,
      receipt: recalled.value,
    });
  }

}
