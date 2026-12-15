//! S5 Turn Verification (`S5_TURN_VERIFICATION`, layer `L2Execution`): pure compile-time-typed
//! `CompositeChip` pipelines.
//!
//! Three chips cover the S5 turn verification lifecycle:
//! - `S5_TOOL_EXEC_GATE`: `AssembleEffectiveSandbox -> FilterAuthorizedToolCalls -> PlanToolBatchExecution`
//!   -> `AdmittedToolBatch`
//! - `S5_STREAM_STEP_ROUTE`: `EvaluateTurnStepGuard -> RouteBackendOrModelStep`
//!   -> `AdmittedStreamStepRoute`
//! - `S5_REVIEW_ACCEPTANCE`: `ValidateReviewSubject -> AdjudicateEngineeringDelivery`
//!   -> `AdmittedReviewAcceptance`
//!
//! All discrete decisions delegate to the shared `appsdk_table_engine` tables:
//! `resolve_effective_role_sandbox_unrestricted_for_project`, `authorize_turn_tool_calls`,
//! `plan_tool_batch_execution`, `TurnOp` / `TURN_TRANSITIONS`, and
//! `adjudicate_engineering_delivery_acceptance`. Pure operators perform zero IO.

use crate::chip::{Chain2, Chain3, ChipEffect, ChipStepMeta, Composite, TypedChip};
use crate::fsm::table_engine::table_is_op_enabled;
use crate::fsm::turn_fsm_op::{TurnLoopState, TurnOp, TurnStepCounters, TURN_TRANSITIONS};
use crate::fsm::{
    authorize_turn_tool_calls, resolve_effective_role_sandbox_unrestricted_for_project,
    DispatchReviewPolicy, RuntimePolicyTableOverride, TurnToolAuthDecision, TurnToolPolicy,
};
use crate::review_op::{
    adjudicate_engineering_delivery_acceptance, AcceptanceConsumer,
    DelegatedChildrenAcceptanceFact, EngineeringAcceptanceFailureKind,
    EngineeringDeliveryAcceptanceFacts, EngineeringDeliveryAcceptanceVerdict,
    ReceiptVerificationFact,
};
use ha_types::{
    AdmittedReviewAcceptance, AdmittedStreamStepRoute, AdmittedToolBatch, ConsoleAgentRole,
    DeliveryOutcome, ProjectScopeId, ReviewAcceptanceDecision, ReviewAcceptanceFailureKind,
    SandboxConfig, StreamStepRoute, ToolCall, ToolResult, TurnStepRef,
};

pub use crate::fsm::turn_tool_policy_op::plan_tool_batch_execution;

// ---------------------------------------------------------------------------
// 1. S5ToolExecGateChip:
//    AssembleEffectiveSandbox -> FilterAuthorizedToolCalls -> PlanToolBatchExecution
// ---------------------------------------------------------------------------

/// Raw tool-batch gate request received before dispatching any model tool calls.
#[derive(Debug, Clone)]
pub struct ToolExecGateRequest {
    pub turn_step: TurnStepRef,
    pub role: ConsoleAgentRole,
    pub project_id: Option<ProjectScopeId>,
    pub base_sandbox: SandboxConfig,
    pub policy_overrides: RuntimePolicyTableOverride,
    pub tool_policy: TurnToolPolicy,
    pub write_scope: Vec<String>,
    pub tool_calls: Vec<ToolCall>,
}

/// Intermediate port after effective sandbox assembly.
#[derive(Debug, Clone)]
pub struct AssembledSandboxContext {
    pub turn_step: TurnStepRef,
    pub effective_sandbox: SandboxConfig,
    pub tool_policy: TurnToolPolicy,
    pub write_scope: Vec<String>,
    pub tool_calls: Vec<ToolCall>,
}

/// Intermediate port after per-call role & write-scope authorization filtering.
#[derive(Debug, Clone)]
pub struct FilteredToolCalls {
    pub turn_step: TurnStepRef,
    pub effective_sandbox: SandboxConfig,
    pub authorized_calls: Vec<(usize, ToolCall)>,
    pub denied_results: Vec<(usize, ToolResult)>,
}

/// Step 1: applies explicit role unrestricted override without weakening `SandboxMode` or `.ssh`/safety locks.
pub struct AssembleEffectiveSandbox;

impl TypedChip<(), ToolExecGateRequest, AssembledSandboxContext, String>
    for AssembleEffectiveSandbox
{
    fn run(&self, _: &(), req: ToolExecGateRequest) -> Result<AssembledSandboxContext, String> {
        let mut effective_sandbox = req.base_sandbox;
        // Preserve explicit `role` override if caller passed a role differing from `snap.agent_key`,
        // without overriding `SandboxMode` to `Unrestricted` (keeps Turbo safety_guard & .ssh locks active).
        if resolve_effective_role_sandbox_unrestricted_for_project(
            req.role,
            req.project_id.as_ref().map(ProjectScopeId::as_str),
            &req.policy_overrides,
        ) {
            effective_sandbox.workspace_path_prompt_exempt = true;
        }
        Ok(AssembledSandboxContext {
            turn_step: req.turn_step,
            effective_sandbox,
            tool_policy: req.tool_policy,
            write_scope: req.write_scope,
            tool_calls: req.tool_calls,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "AssembleEffectiveSandbox",
            "tool_exec_gate_request",
            "assembled_sandbox_context",
            ChipEffect::Pure,
        )]
    }
}

/// Step 2: authorizes each tool call against role surface and design write-scope boundaries.
pub struct FilterAuthorizedToolCalls;

impl TypedChip<(), AssembledSandboxContext, FilteredToolCalls, String>
    for FilterAuthorizedToolCalls
{
    fn run(&self, _: &(), ctx: AssembledSandboxContext) -> Result<FilteredToolCalls, String> {
        let decisions =
            authorize_turn_tool_calls(&ctx.tool_calls, &ctx.tool_policy, &ctx.write_scope);
        let mut authorized_calls = Vec::with_capacity(decisions.len());
        let mut denied_results = Vec::new();
        for (idx, decision) in decisions {
            match decision {
                TurnToolAuthDecision::Allowed(call) => authorized_calls.push((idx, call)),
                TurnToolAuthDecision::Denied(tr) => denied_results.push((idx, tr)),
            }
        }
        Ok(FilteredToolCalls {
            turn_step: ctx.turn_step,
            effective_sandbox: ctx.effective_sandbox,
            authorized_calls,
            denied_results,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "FilterAuthorizedToolCalls",
            "assembled_sandbox_context",
            "filtered_tool_calls",
            ChipEffect::Pure,
        )]
    }
}

/// Step 3: plans parallel-readonly vs sequential vs all-denied batch execution via `plan_tool_batch_execution`.
pub struct PlanToolBatchExecution;

impl TypedChip<(), FilteredToolCalls, AdmittedToolBatch, String> for PlanToolBatchExecution {
    fn run(&self, _: &(), filtered: FilteredToolCalls) -> Result<AdmittedToolBatch, String> {
        let mode = plan_tool_batch_execution(&filtered.authorized_calls)?;
        Ok(AdmittedToolBatch {
            turn_step: filtered.turn_step,
            effective_sandbox: filtered.effective_sandbox,
            mode,
            authorized_calls: filtered.authorized_calls,
            denied_results: filtered.denied_results,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "PlanToolBatchExecution",
            "filtered_tool_calls",
            "admitted_tool_batch",
            ChipEffect::Pure,
        )]
    }
}

pub type S5ToolExecGateChip = Composite<
    Chain3<
        AssembleEffectiveSandbox,
        FilterAuthorizedToolCalls,
        PlanToolBatchExecution,
        AssembledSandboxContext,
        FilteredToolCalls,
    >,
>;

/// Single authoritative S5 tool execution gate chip.
pub static S5_TOOL_EXEC_GATE: S5ToolExecGateChip = Composite::new(
    "S5ToolExecGate",
    Chain3::new(
        AssembleEffectiveSandbox,
        FilterAuthorizedToolCalls,
        PlanToolBatchExecution,
    ),
);

// ---------------------------------------------------------------------------
// 2. S5StreamStepRouteChip: EvaluateTurnStepGuard -> RouteBackendOrModelStep
// ---------------------------------------------------------------------------

/// Stage within one live turn stream step evaluated by `S5_STREAM_STEP_ROUTE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamStepStage {
    /// Entry of one loop iteration: abort check vs AGY branch vs HTTP prepare/compact.
    Entry {
        is_agy_backend: bool,
        agy_prepared: bool,
    },
    /// After HTTP context preparation succeeded: abort check vs model invocation.
    Prepared,
    /// After model output / model error / checkpoint rotation: finalize vs continue/rotate/tools.
    PostStep {
        step_ended: bool,
        has_tool_calls: bool,
        rotated_checkpoint: bool,
    },
}

/// Input to `S5_STREAM_STEP_ROUTE`.
#[derive(Debug, Clone)]
pub struct StreamStepRouteRequest {
    pub turn_step: TurnStepRef,
    pub counters: TurnStepCounters,
    pub stage: StreamStepStage,
    pub aborted: bool,
}

/// Intermediate port after `TURN_TRANSITIONS` guard validation.
#[derive(Debug, Clone)]
pub struct GuardedTurnStep {
    pub turn_step: TurnStepRef,
    pub phase: TurnLoopState,
    pub stage: StreamStepStage,
    pub aborted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StageKind {
    Entry,
    Prepared,
    PostStep,
}

#[derive(Debug, Clone, Copy)]
struct StreamStepRouteRule {
    stage: StageKind,
    aborted: Option<bool>,
    is_agy: Option<bool>,
    agy_prepared: Option<bool>,
    step_ended: Option<bool>,
    phase_is_aborted: Option<bool>,
    phase_is_failed: Option<bool>,
    has_tool_calls: Option<bool>,
    rotated_checkpoint: Option<bool>,
    build: fn(&GuardedTurnStep) -> AdmittedStreamStepRoute,
}

// @table:decisions object=StreamStepRoute module=s5_turn_verification
// Mutually-exclusive routing partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const S5_STREAM_STEP_ROUTE_TABLE: &[StreamStepRouteRule] = &[
    // Entry: aborted -> Abort
    StreamStepRouteRule {
        stage: StageKind::Entry,
        aborted: Some(true),
        is_agy: None,
        agy_prepared: None,
        step_ended: None,
        phase_is_aborted: None,
        phase_is_failed: None,
        has_tool_calls: None,
        rotated_checkpoint: None,
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::Abort,
            continue_loop: false,
        },
    },
    // Entry: AGY backend needing context prepare
    StreamStepRouteRule {
        stage: StageKind::Entry,
        aborted: Some(false),
        is_agy: Some(true),
        agy_prepared: Some(false),
        step_ended: None,
        phase_is_aborted: None,
        phase_is_failed: None,
        has_tool_calls: None,
        rotated_checkpoint: None,
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::AgyBranch {
                needs_prepare: true,
            },
            continue_loop: true,
        },
    },
    // Entry: AGY backend with already-prepared request
    StreamStepRouteRule {
        stage: StageKind::Entry,
        aborted: Some(false),
        is_agy: Some(true),
        agy_prepared: Some(true),
        step_ended: None,
        phase_is_aborted: None,
        phase_is_failed: None,
        has_tool_calls: None,
        rotated_checkpoint: None,
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::AgyBranch {
                needs_prepare: false,
            },
            continue_loop: true,
        },
    },
    // Entry: HTTP SSE prepare/compact
    StreamStepRouteRule {
        stage: StageKind::Entry,
        aborted: Some(false),
        is_agy: Some(false),
        agy_prepared: None,
        step_ended: None,
        phase_is_aborted: None,
        phase_is_failed: None,
        has_tool_calls: None,
        rotated_checkpoint: None,
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::PrepareAndCompact,
            continue_loop: true,
        },
    },
    // Prepared: aborted -> Abort
    StreamStepRouteRule {
        stage: StageKind::Prepared,
        aborted: Some(true),
        is_agy: None,
        agy_prepared: None,
        step_ended: None,
        phase_is_aborted: None,
        phase_is_failed: None,
        has_tool_calls: None,
        rotated_checkpoint: None,
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::Abort,
            continue_loop: false,
        },
    },
    // Prepared: invoke model streaming codec
    StreamStepRouteRule {
        stage: StageKind::Prepared,
        aborted: Some(false),
        is_agy: None,
        agy_prepared: None,
        step_ended: None,
        phase_is_aborted: None,
        phase_is_failed: None,
        has_tool_calls: None,
        rotated_checkpoint: None,
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::ModelCall,
            continue_loop: true,
        },
    },
    // PostStep: ended in Aborted state -> Abort
    StreamStepRouteRule {
        stage: StageKind::PostStep,
        aborted: None,
        is_agy: None,
        agy_prepared: None,
        step_ended: Some(true),
        phase_is_aborted: Some(true),
        phase_is_failed: None,
        has_tool_calls: None,
        rotated_checkpoint: None,
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::Abort,
            continue_loop: false,
        },
    },
    // PostStep: ended in Failed state -> FailTerminal
    StreamStepRouteRule {
        stage: StageKind::PostStep,
        aborted: None,
        is_agy: None,
        agy_prepared: None,
        step_ended: Some(true),
        phase_is_aborted: Some(false),
        phase_is_failed: Some(true),
        has_tool_calls: None,
        rotated_checkpoint: None,
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::FailTerminal,
            continue_loop: false,
        },
    },
    // PostStep: ended cleanly (Finalizing / Done) -> SuccessFinalize
    StreamStepRouteRule {
        stage: StageKind::PostStep,
        aborted: None,
        is_agy: None,
        agy_prepared: None,
        step_ended: Some(true),
        phase_is_aborted: Some(false),
        phase_is_failed: Some(false),
        has_tool_calls: None,
        rotated_checkpoint: None,
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::SuccessFinalize,
            continue_loop: false,
        },
    },
    // PostStep: not ended, aborted before next step -> Abort
    StreamStepRouteRule {
        stage: StageKind::PostStep,
        aborted: Some(true),
        is_agy: None,
        agy_prepared: None,
        step_ended: Some(false),
        phase_is_aborted: None,
        phase_is_failed: None,
        has_tool_calls: None,
        rotated_checkpoint: None,
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::Abort,
            continue_loop: false,
        },
    },
    // PostStep: not ended, not aborted, tool batch continuation (no checkpoint rotation)
    StreamStepRouteRule {
        stage: StageKind::PostStep,
        aborted: Some(false),
        is_agy: None,
        agy_prepared: None,
        step_ended: Some(false),
        phase_is_aborted: None,
        phase_is_failed: None,
        has_tool_calls: Some(true),
        rotated_checkpoint: Some(false),
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::ToolBatchContinuation,
            continue_loop: true,
        },
    },
    // PostStep: not ended, not aborted, retry / backoff / failover / checkpoint rotation
    StreamStepRouteRule {
        stage: StageKind::PostStep,
        aborted: Some(false),
        is_agy: None,
        agy_prepared: None,
        step_ended: Some(false),
        phase_is_aborted: None,
        phase_is_failed: None,
        has_tool_calls: Some(false),
        rotated_checkpoint: None,
        build: |g| {
            let failing_over = g.phase == TurnLoopState::FailingOver;
            AdmittedStreamStepRoute {
                turn_step: g.turn_step.clone(),
                route: StreamStepRoute::RetryBackoffOrRotate {
                    reset_codec_session: failing_over,
                    reset_agy_request: failing_over,
                },
                continue_loop: true,
            }
        },
    },
    // PostStep: not ended, not aborted, checkpoint rotated (even if tool calls were pending)
    StreamStepRouteRule {
        stage: StageKind::PostStep,
        aborted: Some(false),
        is_agy: None,
        agy_prepared: None,
        step_ended: Some(false),
        phase_is_aborted: None,
        phase_is_failed: None,
        has_tool_calls: Some(true),
        rotated_checkpoint: Some(true),
        build: |g| {
            let failing_over = g.phase == TurnLoopState::FailingOver;
            AdmittedStreamStepRoute {
                turn_step: g.turn_step.clone(),
                route: StreamStepRoute::RetryBackoffOrRotate {
                    reset_codec_session: true,
                    reset_agy_request: failing_over,
                },
                continue_loop: true,
            }
        },
    },
];

/// Step 1: validates `TurnLoopState` and required `TurnOp` legality against `TURN_TRANSITIONS`.
pub struct EvaluateTurnStepGuard;

impl TypedChip<(), StreamStepRouteRequest, GuardedTurnStep, String> for EvaluateTurnStepGuard {
    fn run(&self, _: &(), req: StreamStepRouteRequest) -> Result<GuardedTurnStep, String> {
        let phase = req.counters.phase;
        if phase == TurnLoopState::Unknown {
            return Err("turn loop phase is Unknown; refusing stream step routing".to_string());
        }
        let required_op = match (req.stage, req.aborted) {
            (
                StreamStepStage::PostStep {
                    step_ended: true, ..
                },
                _,
            ) => TurnOp::Finalize,
            (_, true) => {
                if matches!(
                    phase,
                    TurnLoopState::Done | TurnLoopState::Failed | TurnLoopState::Aborted
                ) {
                    TurnOp::Finalize
                } else {
                    TurnOp::Abort
                }
            }
            (
                StreamStepStage::Entry {
                    is_agy_backend: true,
                    agy_prepared: true,
                },
                false,
            )
            | (StreamStepStage::Prepared, false) => TurnOp::CallModel,
            (StreamStepStage::Entry { .. }, false) => TurnOp::CompactContext,
            (
                StreamStepStage::PostStep {
                    step_ended: false, ..
                },
                false,
            ) => {
                // Continuing to the next iteration must land in a state where either `CompactContext`
                // or `CallModel` is legal under `TURN_TRANSITIONS`.
                if table_is_op_enabled(phase, TurnOp::CompactContext, TURN_TRANSITIONS)
                    || table_is_op_enabled(phase, TurnOp::CallModel, TURN_TRANSITIONS)
                {
                    TurnOp::CompactContext
                } else {
                    return Err(format!(
                        "turn phase `{phase:?}` cannot continue live stream loop under TURN_TRANSITIONS"
                    ));
                }
            }
        };
        if !table_is_op_enabled(phase, required_op, TURN_TRANSITIONS) {
            return Err(format!(
                "TURN_TRANSITIONS 拒绝在状态 `{phase:?}` 下执行 `{required_op:?}`"
            ));
        }
        Ok(GuardedTurnStep {
            turn_step: req.turn_step,
            phase,
            stage: req.stage,
            aborted: req.aborted,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "EvaluateTurnStepGuard",
            "stream_step_route_request",
            "guarded_turn_step",
            ChipEffect::Pure,
        )]
    }
}

/// Step 2: selects the concrete `StreamStepRoute` via `S5_STREAM_STEP_ROUTE_TABLE` (`appsdk_table_engine::find_rule`).
pub struct RouteBackendOrModelStep;

impl TypedChip<(), GuardedTurnStep, AdmittedStreamStepRoute, String>
    for RouteBackendOrModelStep
{
    fn run(&self, _: &(), guarded: GuardedTurnStep) -> Result<AdmittedStreamStepRoute, String> {
        let (stage_kind, is_agy, agy_prepared, step_ended, has_tool_calls, rotated_checkpoint) =
            match guarded.stage {
                StreamStepStage::Entry {
                    is_agy_backend,
                    agy_prepared,
                } => (StageKind::Entry, is_agy_backend, agy_prepared, false, false, false),
                StreamStepStage::Prepared => {
                    (StageKind::Prepared, false, false, false, false, false)
                }
                StreamStepStage::PostStep {
                    step_ended,
                    has_tool_calls,
                    rotated_checkpoint,
                } => (
                    StageKind::PostStep,
                    false,
                    false,
                    step_ended,
                    has_tool_calls,
                    rotated_checkpoint,
                ),
            };
        let phase_is_aborted = guarded.phase == TurnLoopState::Aborted;
        let phase_is_failed = guarded.phase == TurnLoopState::Failed;
        let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);

        let rule = appsdk_table_engine::find_rule(S5_STREAM_STEP_ROUTE_TABLE, |r| {
            r.stage == stage_kind
                && m(r.aborted, guarded.aborted)
                && m(r.is_agy, is_agy)
                && m(r.agy_prepared, agy_prepared)
                && m(r.step_ended, step_ended)
                && m(r.phase_is_aborted, phase_is_aborted)
                && m(r.phase_is_failed, phase_is_failed)
                && m(r.has_tool_calls, has_tool_calls)
                && m(r.rotated_checkpoint, rotated_checkpoint)
        })
        .map_err(str::to_string)?
        .ok_or_else(|| "S5_STREAM_STEP_ROUTE_TABLE matched no rule".to_string())?;

        Ok((rule.build)(&guarded))
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "RouteBackendOrModelStep",
            "guarded_turn_step",
            "admitted_stream_step_route",
            ChipEffect::Pure,
        )]
    }
}

pub type S5StreamStepRouteChip =
    Composite<Chain2<EvaluateTurnStepGuard, RouteBackendOrModelStep, GuardedTurnStep>>;

/// Single authoritative S5 live stream step routing chip.
pub static S5_STREAM_STEP_ROUTE: S5StreamStepRouteChip = Composite::new(
    "S5StreamStepRoute",
    Chain2::new(EvaluateTurnStepGuard, RouteBackendOrModelStep),
);

// ---------------------------------------------------------------------------
// 3. S5ReviewAcceptanceChip:
//    ValidateReviewSubject -> AdjudicateEngineeringDelivery
// ---------------------------------------------------------------------------

/// Owned zero-IO input to `S5_REVIEW_ACCEPTANCE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewAcceptanceRequest {
    pub consumer: AcceptanceConsumer,
    pub subject_label: String,
    pub target_task_id: Option<String>,
    pub requires_engineering_review: bool,
    pub dispatch_review_policy: DispatchReviewPolicy,
    pub delivery_outcome: Option<DeliveryOutcome>,
    pub has_code_or_file_changes: bool,
    pub has_live_children_or_delegations: bool,
    pub current_delivery_version: u64,
    pub rejected_rounds: usize,
    pub latest_receipt: Option<ReceiptVerificationFact>,
    pub delegated_children: DelegatedChildrenAcceptanceFact,
}

/// Validated review acceptance facts after single-boundary subject normalization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedReviewSubject {
    pub consumer: AcceptanceConsumer,
    pub subject_label: String,
    pub target_task_id: Option<String>,
    pub requires_engineering_review: bool,
    pub dispatch_review_policy: DispatchReviewPolicy,
    pub delivery_outcome: Option<DeliveryOutcome>,
    pub has_code_or_file_changes: bool,
    pub has_live_children_or_delegations: bool,
    pub current_delivery_version: u64,
    pub rejected_rounds: usize,
    pub latest_receipt: Option<ReceiptVerificationFact>,
    pub delegated_children: DelegatedChildrenAcceptanceFact,
}

fn map_failure_kind(kind: EngineeringAcceptanceFailureKind) -> ReviewAcceptanceFailureKind {
    match kind {
        EngineeringAcceptanceFailureKind::MissingReviewGateFacts => {
            ReviewAcceptanceFailureKind::MissingReviewGateFacts
        }
        EngineeringAcceptanceFailureKind::DecisionTableMismatch => {
            ReviewAcceptanceFailureKind::DecisionTableMismatch
        }
        EngineeringAcceptanceFailureKind::LiveChildrenInFlight => {
            ReviewAcceptanceFailureKind::LiveChildrenInFlight
        }
        EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve => {
            ReviewAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve
        }
        EngineeringAcceptanceFailureKind::MissingReceipt => {
            ReviewAcceptanceFailureKind::MissingReceipt
        }
        EngineeringAcceptanceFailureKind::SelfSignedReceipt => {
            ReviewAcceptanceFailureKind::SelfSignedReceipt
        }
        EngineeringAcceptanceFailureKind::MismatchedReviewedTask => {
            ReviewAcceptanceFailureKind::MismatchedReviewedTask
        }
        EngineeringAcceptanceFailureKind::CircuitBreakerTripped => {
            ReviewAcceptanceFailureKind::CircuitBreakerTripped
        }
        EngineeringAcceptanceFailureKind::LatestVerdictRejected => {
            ReviewAcceptanceFailureKind::LatestVerdictRejected
        }
        EngineeringAcceptanceFailureKind::StaleDeliveryVersion => {
            ReviewAcceptanceFailureKind::StaleDeliveryVersion
        }
        EngineeringAcceptanceFailureKind::InvalidReportFile => {
            ReviewAcceptanceFailureKind::InvalidReportFile
        }
    }
}

fn unmap_failure_kind(kind: ReviewAcceptanceFailureKind) -> EngineeringAcceptanceFailureKind {
    match kind {
        ReviewAcceptanceFailureKind::MissingReviewGateFacts => {
            EngineeringAcceptanceFailureKind::MissingReviewGateFacts
        }
        ReviewAcceptanceFailureKind::DecisionTableMismatch => {
            EngineeringAcceptanceFailureKind::DecisionTableMismatch
        }
        ReviewAcceptanceFailureKind::LiveChildrenInFlight => {
            EngineeringAcceptanceFailureKind::LiveChildrenInFlight
        }
        ReviewAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve => {
            EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve
        }
        ReviewAcceptanceFailureKind::MissingReceipt => {
            EngineeringAcceptanceFailureKind::MissingReceipt
        }
        ReviewAcceptanceFailureKind::SelfSignedReceipt => {
            EngineeringAcceptanceFailureKind::SelfSignedReceipt
        }
        ReviewAcceptanceFailureKind::MismatchedReviewedTask => {
            EngineeringAcceptanceFailureKind::MismatchedReviewedTask
        }
        ReviewAcceptanceFailureKind::CircuitBreakerTripped => {
            EngineeringAcceptanceFailureKind::CircuitBreakerTripped
        }
        ReviewAcceptanceFailureKind::LatestVerdictRejected => {
            EngineeringAcceptanceFailureKind::LatestVerdictRejected
        }
        ReviewAcceptanceFailureKind::StaleDeliveryVersion => {
            EngineeringAcceptanceFailureKind::StaleDeliveryVersion
        }
        ReviewAcceptanceFailureKind::InvalidReportFile => {
            EngineeringAcceptanceFailureKind::InvalidReportFile
        }
    }
}

/// Converts an `AdmittedReviewAcceptance` back to the operator's `EngineeringDeliveryAcceptanceVerdict`.
pub fn admitted_review_to_verdict(
    admitted: &AdmittedReviewAcceptance,
) -> EngineeringDeliveryAcceptanceVerdict {
    match &admitted.decision {
        ReviewAcceptanceDecision::Allowed { verified_receipt } => {
            EngineeringDeliveryAcceptanceVerdict::Allow {
                verified_receipt: verified_receipt.clone(),
            }
        }
        ReviewAcceptanceDecision::Denied { kind, reason } => {
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: unmap_failure_kind(*kind),
                reason: reason.clone(),
            }
        }
    }
}

/// Step 1: validates non-empty subject label, target task identity, and receipt identity.
pub struct ValidateReviewSubject;

impl TypedChip<(), ReviewAcceptanceRequest, ValidatedReviewSubject, String>
    for ValidateReviewSubject
{
    fn run(&self, _: &(), req: ReviewAcceptanceRequest) -> Result<ValidatedReviewSubject, String> {
        let subject_label = req.subject_label.trim().to_string();
        if subject_label.is_empty() {
            return Err("review subjectLabel must not be empty".to_string());
        }
        let target_task_id = match req.target_task_id {
            Some(raw) => {
                let clean = raw.trim().to_string();
                if clean.is_empty() {
                    return Err("targetTaskId must not be blank".to_string());
                }
                Some(clean)
            }
            None => None,
        };
        if let Some(ref receipt_fact) = req.latest_receipt {
            if receipt_fact.receipt.receipt_id.trim().is_empty() {
                return Err("ReviewReceipt receiptId must not be empty".to_string());
            }
        }
        Ok(ValidatedReviewSubject {
            consumer: req.consumer,
            subject_label,
            target_task_id,
            requires_engineering_review: req.requires_engineering_review,
            dispatch_review_policy: req.dispatch_review_policy,
            delivery_outcome: req.delivery_outcome,
            has_code_or_file_changes: req.has_code_or_file_changes,
            has_live_children_or_delegations: req.has_live_children_or_delegations,
            current_delivery_version: req.current_delivery_version,
            rejected_rounds: req.rejected_rounds,
            latest_receipt: req.latest_receipt,
            delegated_children: req.delegated_children,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "ValidateReviewSubject",
            "review_acceptance_request",
            "validated_review_subject",
            ChipEffect::Pure,
        )]
    }
}

/// Step 2: invokes zero-IO `adjudicate_engineering_delivery_acceptance` and emits `AdmittedReviewAcceptance`.
pub struct AdjudicateEngineeringDelivery;

impl TypedChip<(), ValidatedReviewSubject, AdmittedReviewAcceptance, String>
    for AdjudicateEngineeringDelivery
{
    fn run(
        &self,
        _: &(),
        subj: ValidatedReviewSubject,
    ) -> Result<AdmittedReviewAcceptance, String> {
        let verdict = adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
            consumer: subj.consumer,
            subject_label: &subj.subject_label,
            target_task_id: subj.target_task_id.as_deref(),
            requires_engineering_review: subj.requires_engineering_review,
            dispatch_review_policy: subj.dispatch_review_policy,
            delivery_outcome: subj.delivery_outcome,
            has_code_or_file_changes: subj.has_code_or_file_changes,
            has_live_children_or_delegations: subj.has_live_children_or_delegations,
            current_delivery_version: subj.current_delivery_version,
            rejected_rounds: subj.rejected_rounds,
            latest_receipt: subj.latest_receipt,
            delegated_children: subj.delegated_children,
        });
        let decision = match verdict {
            EngineeringDeliveryAcceptanceVerdict::Allow { verified_receipt } => {
                ReviewAcceptanceDecision::Allowed { verified_receipt }
            }
            EngineeringDeliveryAcceptanceVerdict::Deny { kind, reason } => {
                ReviewAcceptanceDecision::Denied {
                    kind: map_failure_kind(kind),
                    reason,
                }
            }
        };
        Ok(AdmittedReviewAcceptance {
            subject_label: subj.subject_label,
            target_task_id: subj.target_task_id,
            delivery_outcome: subj.delivery_outcome,
            current_delivery_version: subj.current_delivery_version,
            decision,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "AdjudicateEngineeringDelivery",
            "validated_review_subject",
            "admitted_review_acceptance",
            ChipEffect::Pure,
        )]
    }
}

pub type S5ReviewAcceptanceChip = Composite<
    Chain2<ValidateReviewSubject, AdjudicateEngineeringDelivery, ValidatedReviewSubject>,
>;

/// Single authoritative S5 engineering delivery acceptance chip.
pub static S5_REVIEW_ACCEPTANCE: S5ReviewAcceptanceChip = Composite::new(
    "S5ReviewAcceptance",
    Chain2::new(ValidateReviewSubject, AdjudicateEngineeringDelivery),
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chip::{verify_port_wiring, CompositeChip};
    use crate::fsm::resolve_turn_tool_policy;
    use crate::fsm::TurnToolPolicyInput;
    use crate::review_op::ReviewReportFileFact;
    use crate::tool_ops::detect_dangerous_file_write;
    use ha_types::{ReviewReceipt, SandboxMode, ToolBatchExecutionMode};
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::path::Path;

    fn sample_call(id: &str, name: &str, path: Option<&str>) -> ToolCall {
        let mut arguments = BTreeMap::new();
        if let Some(p) = path {
            arguments.insert("path".to_string(), json!(p));
        }
        ToolCall {
            call_id: id.to_string(),
            name: name.to_string(),
            arguments,
        }
    }

    fn sample_receipt(
        reviewer_task_id: &str,
        reviewed_task_id: &str,
        verdict: &str,
        version: u64,
        report_path: &str,
    ) -> ReviewReceipt {
        ReviewReceipt {
            receipt_id: "rcpt-1".into(),
            review_ticket_id: None,
            reviewer_task_id: reviewer_task_id.into(),
            reviewed_task_id: Some(reviewed_task_id.into()),
            reviewed_delivery_version: Some(version),
            reviewer_agent_key: "p1:implicit".into(),
            reviewer_provider: None,
            reviewer_model: None,
            verdict: verdict.into(),
            summary: "checked".into(),
            report_path: Some(report_path.into()),
            issued_at: "2026-12-15T00:00:00Z".into(),
        }
    }

    #[test]
    fn inspect_and_port_wiring_match_all_s5_chips() {
        let tool_steps = S5_TOOL_EXEC_GATE.inspect();
        assert_eq!(
            tool_steps.iter().map(|s| s.name).collect::<Vec<_>>(),
            [
                "AssembleEffectiveSandbox",
                "FilterAuthorizedToolCalls",
                "PlanToolBatchExecution",
            ]
        );
        verify_port_wiring(&tool_steps).unwrap();
        assert_eq!(S5_TOOL_EXEC_GATE.name(), "S5ToolExecGate");

        let stream_steps = S5_STREAM_STEP_ROUTE.inspect();
        assert_eq!(
            stream_steps.iter().map(|s| s.name).collect::<Vec<_>>(),
            ["EvaluateTurnStepGuard", "RouteBackendOrModelStep"]
        );
        verify_port_wiring(&stream_steps).unwrap();
        assert_eq!(S5_STREAM_STEP_ROUTE.name(), "S5StreamStepRoute");

        let review_steps = S5_REVIEW_ACCEPTANCE.inspect();
        assert_eq!(
            review_steps.iter().map(|s| s.name).collect::<Vec<_>>(),
            ["ValidateReviewSubject", "AdjudicateEngineeringDelivery"]
        );
        verify_port_wiring(&review_steps).unwrap();
        assert_eq!(S5_REVIEW_ACCEPTANCE.name(), "S5ReviewAcceptance");
    }

    #[test]
    fn dagpipe_graph_arcs_match_s5_chip_ports() {
        let graph: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../docs/dagpipe/graphs/s5-turn-verification.graph.json"
        ))
        .unwrap();
        let nodes = graph["nodes"].as_array().unwrap();
        let edges = graph["edges"].as_array().unwrap();
        assert_eq!(nodes.len(), 9);
        assert_eq!(edges.len(), 8);

        for (idx, edge) in edges.iter().enumerate() {
            assert_eq!(edge["from"], nodes[idx]["id"]);
            assert_eq!(edge["to"], nodes[idx + 1]["id"]);
            assert_eq!(edge["arc_id"], nodes[idx]["output"]["id"]);
            assert_eq!(edge["arc_id"], nodes[idx + 1]["inputs"][0]);
        }

        let stream_steps = S5_STREAM_STEP_ROUTE.inspect();
        for (node, step) in nodes[0..2].iter().zip(&stream_steps) {
            assert_eq!(node["inputs"][0], step.input_port, "node {}", node["id"]);
            assert_eq!(node["output"]["id"], step.output_port, "node {}", node["id"]);
        }

        let tool_steps = S5_TOOL_EXEC_GATE.inspect();
        for (node, step) in nodes[3..6].iter().zip(&tool_steps) {
            assert_eq!(node["inputs"][0], step.input_port, "node {}", node["id"]);
            assert_eq!(node["output"]["id"], step.output_port, "node {}", node["id"]);
        }

        let review_steps = S5_REVIEW_ACCEPTANCE.inspect();
        for (node, step) in nodes[7..9].iter().zip(&review_steps) {
            assert_eq!(node["inputs"][0], step.input_port, "node {}", node["id"]);
            assert_eq!(node["output"]["id"], step.output_port, "node {}", node["id"]);
        }
    }

    #[test]
    fn tool_exec_gate_preserves_safety_guard_and_ssh_lock_under_unrestricted_role() {
        let mut overrides = RuntimePolicyTableOverride::default();
        overrides
            .role_sandbox_unrestricted
            .insert("implicit".to_string(), true);

        let policy = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Implicit,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: false,
        });

        let batch = S5_TOOL_EXEC_GATE
            .run(
                &(),
                ToolExecGateRequest {
                    turn_step: TurnStepRef::new("task-1", 1).unwrap(),
                    role: ConsoleAgentRole::Implicit,
                    project_id: Some(ProjectScopeId::parse("proj-1").unwrap()),
                    base_sandbox: SandboxConfig::default(),
                    policy_overrides: overrides,
                    tool_policy: policy,
                    write_scope: vec![],
                    tool_calls: vec![
                        sample_call("c1", "read_file", Some("src/lib.rs")),
                        sample_call("c2", "code.search", Some("src")),
                    ],
                },
            )
            .unwrap();

        assert!(batch.effective_sandbox.workspace_path_prompt_exempt);
        assert_eq!(batch.effective_sandbox.mode, SandboxMode::Turbo);
        assert!(batch.effective_sandbox.safety_guard.enabled);
        assert!(batch
            .effective_sandbox
            .safety_guard
            .write_locked_dirs
            .iter()
            .any(|d| d == "~/.ssh"));
        assert!(
            detect_dangerous_file_write(
                Path::new(&format!(
                    "{}/.ssh/authorized_keys",
                    std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())
                )),
                &batch.effective_sandbox.safety_guard,
            )
            .is_some(),
            ".ssh write lock must remain enforced even when role sandbox unrestricted is enabled"
        );
        assert_eq!(batch.mode, ToolBatchExecutionMode::ParallelReadonly);
        assert_eq!(batch.authorized_calls.len(), 2);
        assert!(batch.denied_results.is_empty());
    }

    #[test]
    fn tool_exec_gate_filters_unauthorized_calls_and_plans_sequential_or_all_denied() {
        let reviewer_policy = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Implicit,
            subagent_role: Some(ha_types::SubagentRole::Reviewer),
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
        });

        // Reviewer cannot call ask.user or write_file -> AllDenied
        let denied_batch = S5_TOOL_EXEC_GATE
            .run(
                &(),
                ToolExecGateRequest {
                    turn_step: TurnStepRef::new("task-rev", 0).unwrap(),
                    role: ConsoleAgentRole::Implicit,
                    project_id: None,
                    base_sandbox: SandboxConfig::default(),
                    policy_overrides: RuntimePolicyTableOverride::default(),
                    tool_policy: reviewer_policy.clone(),
                    write_scope: vec![],
                    tool_calls: vec![sample_call("c-bad", "ask.user", None)],
                },
            )
            .unwrap();
        assert_eq!(denied_batch.mode, ToolBatchExecutionMode::AllDenied);
        assert!(denied_batch.authorized_calls.is_empty());
        assert_eq!(denied_batch.denied_results.len(), 1);
        assert!(!denied_batch.denied_results[0].1.ok);

        // Mixed authorized read + unauthorized write -> Sequential with 1 authorized + 1 denied
        let mixed_batch = S5_TOOL_EXEC_GATE
            .run(
                &(),
                ToolExecGateRequest {
                    turn_step: TurnStepRef::new("task-rev", 0).unwrap(),
                    role: ConsoleAgentRole::Implicit,
                    project_id: None,
                    base_sandbox: SandboxConfig::default(),
                    policy_overrides: RuntimePolicyTableOverride::default(),
                    tool_policy: reviewer_policy,
                    write_scope: vec![],
                    tool_calls: vec![
                        sample_call("c-ok", "read_file", Some("README.md")),
                        sample_call("c-deny", "write_file", Some("README.md")),
                    ],
                },
            )
            .unwrap();
        assert_eq!(mixed_batch.mode, ToolBatchExecutionMode::Sequential);
        assert_eq!(mixed_batch.authorized_calls.len(), 1);
        assert_eq!(mixed_batch.authorized_calls[0].0, 0);
        assert_eq!(mixed_batch.denied_results.len(), 1);
        assert_eq!(mixed_batch.denied_results[0].0, 1);
    }

    #[test]
    fn stream_step_route_covers_all_routes_and_rejects_illegal_turn_phase() {
        let preparing = TurnStepCounters::default();
        let step_ref = TurnStepRef::new("t-stream", 0).unwrap();

        let abort = S5_STREAM_STEP_ROUTE
            .run(
                &(),
                StreamStepRouteRequest {
                    turn_step: step_ref.clone(),
                    counters: preparing,
                    stage: StreamStepStage::Entry {
                        is_agy_backend: false,
                        agy_prepared: false,
                    },
                    aborted: true,
                },
            )
            .unwrap();
        assert_eq!(abort.route, StreamStepRoute::Abort);
        assert!(!abort.continue_loop);

        let agy = S5_STREAM_STEP_ROUTE
            .run(
                &(),
                StreamStepRouteRequest {
                    turn_step: step_ref.clone(),
                    counters: preparing,
                    stage: StreamStepStage::Entry {
                        is_agy_backend: true,
                        agy_prepared: false,
                    },
                    aborted: false,
                },
            )
            .unwrap();
        assert_eq!(
            agy.route,
            StreamStepRoute::AgyBranch {
                needs_prepare: true
            }
        );

        let prepare = S5_STREAM_STEP_ROUTE
            .run(
                &(),
                StreamStepRouteRequest {
                    turn_step: step_ref.clone(),
                    counters: preparing,
                    stage: StreamStepStage::Entry {
                        is_agy_backend: false,
                        agy_prepared: false,
                    },
                    aborted: false,
                },
            )
            .unwrap();
        assert_eq!(prepare.route, StreamStepRoute::PrepareAndCompact);

        let call_model = S5_STREAM_STEP_ROUTE
            .run(
                &(),
                StreamStepRouteRequest {
                    turn_step: step_ref.clone(),
                    counters: preparing,
                    stage: StreamStepStage::Prepared,
                    aborted: false,
                },
            )
            .unwrap();
        assert_eq!(call_model.route, StreamStepRoute::ModelCall);

        let finalizing = TurnStepCounters {
            phase: TurnLoopState::Finalizing,
            ..Default::default()
        };
        let done = S5_STREAM_STEP_ROUTE
            .run(
                &(),
                StreamStepRouteRequest {
                    turn_step: step_ref.clone(),
                    counters: finalizing,
                    stage: StreamStepStage::PostStep {
                        step_ended: true,
                        has_tool_calls: false,
                        rotated_checkpoint: false,
                    },
                    aborted: false,
                },
            )
            .unwrap();
        assert_eq!(done.route, StreamStepRoute::SuccessFinalize);
        assert!(!done.continue_loop);

        let failing_over = TurnStepCounters {
            phase: TurnLoopState::FailingOver,
            ..Default::default()
        };
        let failover = S5_STREAM_STEP_ROUTE
            .run(
                &(),
                StreamStepRouteRequest {
                    turn_step: step_ref.clone(),
                    counters: failing_over,
                    stage: StreamStepStage::PostStep {
                        step_ended: false,
                        has_tool_calls: false,
                        rotated_checkpoint: false,
                    },
                    aborted: false,
                },
            )
            .unwrap();
        assert_eq!(
            failover.route,
            StreamStepRoute::RetryBackoffOrRotate {
                reset_codec_session: true,
                reset_agy_request: true,
            }
        );
        assert!(failover.continue_loop);

        let tools_cont = S5_STREAM_STEP_ROUTE
            .run(
                &(),
                StreamStepRouteRequest {
                    turn_step: step_ref.clone(),
                    counters: preparing,
                    stage: StreamStepStage::PostStep {
                        step_ended: false,
                        has_tool_calls: true,
                        rotated_checkpoint: false,
                    },
                    aborted: false,
                },
            )
            .unwrap();
        assert_eq!(tools_cont.route, StreamStepRoute::ToolBatchContinuation);

        // Unknown / ExecutingTools at Entry must be rejected by TURN_TRANSITIONS guard.
        let bad_unknown = S5_STREAM_STEP_ROUTE
            .run(
                &(),
                StreamStepRouteRequest {
                    turn_step: step_ref,
                    counters: TurnStepCounters {
                        phase: TurnLoopState::Unknown,
                        ..Default::default()
                    },
                    stage: StreamStepStage::Entry {
                        is_agy_backend: false,
                        agy_prepared: false,
                    },
                    aborted: false,
                },
            )
            .unwrap_err();
        assert!(bad_unknown.contains("Unknown"), "{bad_unknown}");
    }

    #[test]
    fn review_acceptance_chip_validates_subject_and_receipt_freshness() {
        let blank = S5_REVIEW_ACCEPTANCE
            .run(
                &(),
                ReviewAcceptanceRequest {
                    consumer: AcceptanceConsumer::TaskCloseSucceeded,
                    subject_label: "   ".into(),
                    target_task_id: Some("t-eng".into()),
                    requires_engineering_review: true,
                    dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                    delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                    has_code_or_file_changes: true,
                    has_live_children_or_delegations: false,
                    current_delivery_version: 1,
                    rejected_rounds: 0,
                    latest_receipt: None,
                    delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
                },
            )
            .unwrap_err();
        assert!(blank.contains("subjectLabel"), "{blank}");

        // Self-signed or stale receipt is denied via ENGINEERING_DELIVERY_ACCEPTANCE_TABLE.
        let stale = S5_REVIEW_ACCEPTANCE
            .run(
                &(),
                ReviewAcceptanceRequest {
                    consumer: AcceptanceConsumer::TaskCloseSucceeded,
                    subject_label: "任务 `t-eng`".into(),
                    target_task_id: Some("t-eng".into()),
                    requires_engineering_review: true,
                    dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                    delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                    has_code_or_file_changes: true,
                    has_live_children_or_delegations: false,
                    current_delivery_version: 2,
                    rejected_rounds: 0,
                    latest_receipt: Some(ReceiptVerificationFact {
                        receipt: sample_receipt("t-rev", "t-eng", "ok", 1, "/tmp/review.md"),
                        report_fact: ReviewReportFileFact::Valid {
                            path: "/tmp/review.md".into(),
                            bytes: 256,
                        },
                    }),
                    delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
                },
            )
            .unwrap();
        assert!(!stale.is_allowed());
        assert!(matches!(
            stale.decision,
            ReviewAcceptanceDecision::Denied {
                kind: ReviewAcceptanceFailureKind::StaleDeliveryVersion,
                ..
            }
        ));

        // Fresh receipt with valid .md report is allowed.
        let ok = S5_REVIEW_ACCEPTANCE
            .run(
                &(),
                ReviewAcceptanceRequest {
                    consumer: AcceptanceConsumer::TaskCloseSucceeded,
                    subject_label: "任务 `t-eng`".into(),
                    target_task_id: Some("t-eng".into()),
                    requires_engineering_review: true,
                    dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                    delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                    has_code_or_file_changes: true,
                    has_live_children_or_delegations: false,
                    current_delivery_version: 2,
                    rejected_rounds: 0,
                    latest_receipt: Some(ReceiptVerificationFact {
                        receipt: sample_receipt("t-rev", "t-eng", "ok", 2, "/tmp/review.md"),
                        report_fact: ReviewReportFileFact::Valid {
                            path: "/tmp/review.md".into(),
                            bytes: 256,
                        },
                    }),
                    delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
                },
            )
            .unwrap();
        assert!(ok.is_allowed());
    }
}
