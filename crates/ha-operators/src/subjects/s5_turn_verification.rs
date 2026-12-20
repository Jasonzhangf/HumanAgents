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

use crate::fsm::object_coupling_table::SWARM_BOARD_INPUT;
use crate::fsm::turn_fsm_op::{
    evaluate_empty_response_retry, is_turn_op_enabled, TurnLoopState, TurnOp, TurnStepCounters,
    TurnStepDecision,
};
use crate::fsm::{
    authorize_turn_tool_calls, resolve_effective_role_sandbox_unrestricted_for_project,
    DispatchReviewPolicy, RuntimePolicyTableOverride, TurnToolAuthDecision, TurnToolPolicy,
};
use crate::review_op::{
    adjudicate_engineering_delivery_acceptance, AcceptanceConsumer,
    DelegatedChildrenAcceptanceFact, EngineeringAcceptanceFailureKind,
    EngineeringDeliveryAcceptanceFacts, EngineeringDeliveryAcceptanceVerdict,
    ReceiptVerificationFact, ReviewTier,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    AdmittedReviewAcceptance, AdmittedStreamStepRoute, AdmittedToolBatch, ConsoleAgentRole,
    DeliveryOutcome, ProjectScopeId, ReviewAcceptanceDecision, ReviewAcceptanceFailureKind,
    SandboxConfig, StreamStepRoute, ToolCall, ToolResult, TurnStepRef,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

pub use super::s5_tool_sandbox::{
    evaluate_shell_refusal_precedence, s5_tool_sandbox_plan, AdmittedToolAction,
    AdmittedToolExecution, AdmittedToolSemanticMeta, BoundaryClearedTool, CapabilityAttributedTool,
    ClassifiedToolSurface, CodeIntelToolKind, ShellGuardDecision, ShellRefusalPrecedenceFacts,
    ShellRefusalPrecedenceRule, ToolSandboxContext, ToolSandboxRequest, ToolSurfaceKind,
    ToolSurfaceRouteRule, SHELL_REFUSAL_PRECEDENCE_TABLE, TOOL_SURFACE_ROUTE_TABLE,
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
    pub base_sandbox: Box<SandboxConfig>,
    pub policy_overrides: Box<RuntimePolicyTableOverride>,
    pub tool_policy: Box<TurnToolPolicy>,
    pub write_scope: Box<Vec<String>>,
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

/// Cold policy table injected into `s5_tool_exec_gate` via `&S5ToolExecGatePolicyTable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct S5ToolExecGatePolicyTable {
    pub honor_unrestricted_workspace_prompt_exempt: bool,
    pub force_sequential_execution: bool,
}

pub const DEFAULT_S5_TOOL_EXEC_GATE_POLICY_TABLE: S5ToolExecGatePolicyTable =
    S5ToolExecGatePolicyTable {
        honor_unrestricted_workspace_prompt_exempt: true,
        force_sequential_execution: false,
    };

/// Step 1: applies explicit role unrestricted override without weakening `SandboxMode` or `.ssh`/safety locks.
fn assemble_effective_sandbox(
    policy: &S5ToolExecGatePolicyTable,
    req: ToolExecGateRequest,
) -> Result<AssembledSandboxContext, String> {
    let mut effective_sandbox = *req.base_sandbox;
    // Preserve explicit `role` override if caller passed a role differing from `snap.agent_key`,
    // without overriding `SandboxMode` to `Unrestricted` (keeps Turbo safety_guard & .ssh locks active).
    if policy.honor_unrestricted_workspace_prompt_exempt
        && resolve_effective_role_sandbox_unrestricted_for_project(
            req.role,
            req.project_id.as_ref().map(ProjectScopeId::as_str),
            &req.policy_overrides,
        )
    {
        effective_sandbox.workspace_path_prompt_exempt = true;
    }
    Ok(AssembledSandboxContext {
        turn_step: req.turn_step,
        effective_sandbox,
        tool_policy: *req.tool_policy,
        write_scope: *req.write_scope,
        tool_calls: req.tool_calls,
    })
}

/// Step 2: authorizes each tool call against role surface and design write-scope boundaries.
fn filter_authorized_tool_calls(
    _policy: &S5ToolExecGatePolicyTable,
    ctx: AssembledSandboxContext,
) -> Result<FilteredToolCalls, String> {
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

/// Step 3: plans parallel-readonly vs sequential vs all-denied batch execution via `plan_tool_batch_execution`.
fn plan_tool_batch_execution_step(
    policy: &S5ToolExecGatePolicyTable,
    filtered: FilteredToolCalls,
) -> Result<AdmittedToolBatch, String> {
    let planned_mode = plan_tool_batch_execution(&filtered.authorized_calls)?;
    let mode = if policy.force_sequential_execution && !filtered.authorized_calls.is_empty() {
        ha_types::ToolBatchExecutionMode::Sequential
    } else {
        planned_mode
    };
    Ok(AdmittedToolBatch {
        turn_step: filtered.turn_step,
        effective_sandbox: filtered.effective_sandbox,
        mode,
        authorized_calls: filtered.authorized_calls,
        denied_results: filtered.denied_results,
    })
}

/// Compile-time wired S5 tool execution gate chip (`S5ToolExecGate`).
#[compile_chips(typed)]
pub fn s5_tool_exec_gate(
) -> impl CompositeChip<S5ToolExecGatePolicyTable, ToolExecGateRequest, AdmittedToolBatch> {
    StaticChain::bind_chips(
        "S5ToolExecGate",
        "tool_exec_gate_request",
        "admitted_tool_batch",
        [
            Chip::new(
                "AssembleEffectiveSandbox",
                "tool_exec_gate_request",
                "assembled_sandbox_context",
                Effect::Pure,
                assemble_effective_sandbox,
            ),
            Chip::new(
                "FilterAuthorizedToolCalls",
                "assembled_sandbox_context",
                "filtered_tool_calls",
                Effect::Pure,
                filter_authorized_tool_calls,
            ),
            Chip::new(
                "PlanToolBatchExecution",
                "filtered_tool_calls",
                "admitted_tool_batch",
                Effect::Pure,
                plan_tool_batch_execution_step,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 2. S5StreamStepRouteChip: EvaluateTurnStepGuard -> RouteBackendOrModelStep
// ---------------------------------------------------------------------------

/// Stage within one live turn stream step evaluated by `S5_STREAM_STEP_ROUTE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamStepStage {
    /// Entry of one loop iteration: abort check vs AGY/Pi branch vs HTTP prepare/compact.
    Entry {
        is_agy_backend: bool,
        agy_prepared: bool,
        is_pi_backend: bool,
        pi_prepared: bool,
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
pub enum StreamStepStageKind {
    Prepared,
    PostStep,
}

#[derive(Debug, Clone, Copy)]
pub struct StreamStepEntryRouteRule {
    pub aborted: Option<bool>,
    pub is_agy_backend: Option<bool>,
    pub agy_prepared: Option<bool>,
    pub is_pi_backend: Option<bool>,
    pub pi_prepared: Option<bool>,
    pub route: fn() -> (StreamStepRoute, bool),
}

// @table:decisions object=StreamStepEntryRoute module=s5_turn_verification
pub const STEP_ENTRY_ROUTE_TABLE: &[StreamStepEntryRouteRule] = &[
    StreamStepEntryRouteRule {
        aborted: Some(true),
        is_agy_backend: None,
        agy_prepared: None,
        is_pi_backend: None,
        pi_prepared: None,
        route: || (StreamStepRoute::Abort, false),
    },
    StreamStepEntryRouteRule {
        aborted: Some(false),
        is_agy_backend: Some(false),
        agy_prepared: None,
        is_pi_backend: Some(false),
        pi_prepared: None,
        route: || (StreamStepRoute::PrepareAndCompact, true),
    },
    StreamStepEntryRouteRule {
        aborted: Some(false),
        is_agy_backend: Some(true),
        agy_prepared: Some(false),
        is_pi_backend: Some(false),
        pi_prepared: None,
        route: || (StreamStepRoute::AgyBranch { needs_prepare: true }, true),
    },
    StreamStepEntryRouteRule {
        aborted: Some(false),
        is_agy_backend: Some(true),
        agy_prepared: Some(true),
        is_pi_backend: Some(false),
        pi_prepared: None,
        route: || (StreamStepRoute::AgyBranch { needs_prepare: false }, true),
    },
    StreamStepEntryRouteRule {
        aborted: Some(false),
        is_agy_backend: Some(false),
        agy_prepared: None,
        is_pi_backend: Some(true),
        pi_prepared: Some(false),
        route: || (StreamStepRoute::PiBranch { needs_prepare: true }, true),
    },
    StreamStepEntryRouteRule {
        aborted: Some(false),
        is_agy_backend: Some(false),
        agy_prepared: None,
        is_pi_backend: Some(true),
        pi_prepared: Some(true),
        route: || (StreamStepRoute::PiBranch { needs_prepare: false }, true),
    },
];

#[derive(Debug, Clone, Copy)]
pub struct StreamStepRouteRule {
    pub stage: StreamStepStageKind,
    pub aborted: Option<bool>,
    pub step_ended: Option<bool>,
    pub phase_is_aborted: Option<bool>,
    pub phase_is_failed: Option<bool>,
    pub has_tool_calls: Option<bool>,
    pub rotated_checkpoint: Option<bool>,
    pub build: fn(&GuardedTurnStep) -> AdmittedStreamStepRoute,
}

// @table:decisions object=StreamStepRoute module=s5_turn_verification
// Mutually-exclusive routing partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
// Entry stage routes through `STEP_ENTRY_ROUTE_TABLE`.
pub const S5_STREAM_STEP_ROUTE_TABLE: &[StreamStepRouteRule] = &[
    // Prepared: aborted -> Abort
    StreamStepRouteRule {
        stage: StreamStepStageKind::Prepared,
        aborted: Some(true),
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
        stage: StreamStepStageKind::Prepared,
        aborted: Some(false),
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
        stage: StreamStepStageKind::PostStep,
        aborted: None,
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
        stage: StreamStepStageKind::PostStep,
        aborted: None,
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
        stage: StreamStepStageKind::PostStep,
        aborted: None,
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
        stage: StreamStepStageKind::PostStep,
        aborted: Some(true),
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
        stage: StreamStepStageKind::PostStep,
        aborted: Some(false),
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
        stage: StreamStepStageKind::PostStep,
        aborted: Some(false),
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
        stage: StreamStepStageKind::PostStep,
        aborted: Some(false),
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
/// Cold policy table injected into `s5_stream_step_route` via `&S5StreamStepRoutePolicyTable`.
#[derive(Debug, Clone, Copy)]
pub struct S5StreamStepRoutePolicyTable {
    pub entry_rules: &'static [StreamStepEntryRouteRule],
    pub stage_rules: &'static [StreamStepRouteRule],
}

pub const DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE: S5StreamStepRoutePolicyTable =
    S5StreamStepRoutePolicyTable {
        entry_rules: STEP_ENTRY_ROUTE_TABLE,
        stage_rules: S5_STREAM_STEP_ROUTE_TABLE,
    };

fn evaluate_turn_step_guard(
    _policy: &S5StreamStepRoutePolicyTable,
    req: StreamStepRouteRequest,
) -> Result<GuardedTurnStep, String> {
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
                ..
            },
            false,
        )
        | (
            StreamStepStage::Entry {
                is_pi_backend: true,
                pi_prepared: true,
                ..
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
            if is_turn_op_enabled(phase, TurnOp::CompactContext)
                || is_turn_op_enabled(phase, TurnOp::CallModel)
            {
                TurnOp::CompactContext
            } else {
                return Err(format!(
                    "turn phase `{phase:?}` cannot continue live stream loop under TURN_TRANSITIONS"
                ));
            }
        }
    };
    if !is_turn_op_enabled(phase, required_op) {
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

/// Step 2: routes `Entry` via `policy.entry_rules`
/// and `Prepared`/`PostStep` via `policy.stage_rules`.
fn route_backend_or_model_step(
    policy: &S5StreamStepRoutePolicyTable,
    guarded: GuardedTurnStep,
) -> Result<AdmittedStreamStepRoute, String> {
    if let StreamStepStage::Entry {
        is_agy_backend,
        agy_prepared,
        is_pi_backend,
        pi_prepared,
    } = guarded.stage
    {
        if matches!(
            guarded.phase,
            TurnLoopState::Done | TurnLoopState::Failed | TurnLoopState::Aborted | TurnLoopState::Unknown
        ) {
            return Err(format!("cannot enter step in terminal phase {:?}", guarded.phase));
        }
        let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
        let rule = appsdk_table_engine::find_rule(policy.entry_rules, |r| {
            m(r.aborted, guarded.aborted)
                && m(r.is_agy_backend, is_agy_backend)
                && m(r.agy_prepared, agy_prepared)
                && m(r.is_pi_backend, is_pi_backend)
                && m(r.pi_prepared, pi_prepared)
        })
        .map_err(str::to_string)?
        .ok_or_else(|| "STEP_ENTRY_ROUTE_TABLE matched no rule".to_string())?;
        let (route, continue_loop) = (rule.route)();
        return Ok(AdmittedStreamStepRoute {
            turn_step: guarded.turn_step,
            route,
            continue_loop,
        });
    }

    let (stage_kind, step_ended, has_tool_calls, rotated_checkpoint) = match guarded.stage {
        StreamStepStage::Entry { .. } => unreachable!("handled above"),
        StreamStepStage::Prepared => (StreamStepStageKind::Prepared, false, false, false),
        StreamStepStage::PostStep {
            step_ended,
            has_tool_calls,
            rotated_checkpoint,
        } => (
            StreamStepStageKind::PostStep,
            step_ended,
            has_tool_calls,
            rotated_checkpoint,
        ),
    };
    let phase_is_aborted = guarded.phase == TurnLoopState::Aborted;
    let phase_is_failed = guarded.phase == TurnLoopState::Failed;
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);

    let rule = appsdk_table_engine::find_rule(policy.stage_rules, |r| {
        r.stage == stage_kind
            && m(r.aborted, guarded.aborted)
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

/// Compile-time wired S5 live stream step routing chip (`S5StreamStepRoute`).
#[compile_chips(typed)]
pub fn s5_stream_step_route(
) -> impl CompositeChip<S5StreamStepRoutePolicyTable, StreamStepRouteRequest, AdmittedStreamStepRoute, > {
    StaticChain::bind_chips(
        "S5StreamStepRoute",
        "stream_step_route_request",
        "admitted_stream_step_route",
        [
            Chip::new(
                "EvaluateTurnStepGuard",
                "stream_step_route_request",
                "guarded_turn_step",
                Effect::Pure,
                evaluate_turn_step_guard,
            ),
            Chip::new(
                "RouteBackendOrModelStep",
                "guarded_turn_step",
                "admitted_stream_step_route",
                Effect::Pure,
                route_backend_or_model_step,
            ),
        ],
    )
}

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
    pub review_tier: ReviewTier,
    pub dispatch_review_policy: DispatchReviewPolicy,
    pub delivery_outcome: Option<DeliveryOutcome>,
    pub has_code_or_file_changes: bool,
    pub has_live_children_or_delegations: bool,
    pub current_delivery_version: u64,
    pub rejected_rounds: usize,
    pub latest_receipt: Option<Box<ReceiptVerificationFact>>,
    pub delegated_children: Box<DelegatedChildrenAcceptanceFact>,
}

/// Validated review acceptance facts after single-boundary subject normalization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedReviewSubject {
    pub consumer: AcceptanceConsumer,
    pub subject_label: String,
    pub target_task_id: Option<String>,
    pub requires_engineering_review: bool,
    pub review_tier: ReviewTier,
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

/// Cold policy table injected into `s5_review_acceptance` via `&S5ReviewAcceptancePolicyTable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct S5ReviewAcceptancePolicyTable {
    pub require_non_empty_receipt_id: bool,
    pub force_engineering_review_bypass: bool,
}

pub const DEFAULT_S5_REVIEW_ACCEPTANCE_POLICY_TABLE: S5ReviewAcceptancePolicyTable =
    S5ReviewAcceptancePolicyTable {
        require_non_empty_receipt_id: true,
        force_engineering_review_bypass: false,
    };

/// Step 1: validates non-empty subject label, target task identity, and receipt identity.
fn validate_review_subject(
    policy: &S5ReviewAcceptancePolicyTable,
    req: ReviewAcceptanceRequest,
) -> Result<ValidatedReviewSubject, String> {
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
    if policy.require_non_empty_receipt_id {
        if let Some(ref receipt_fact) = req.latest_receipt {
            if receipt_fact.receipt.receipt_id.trim().is_empty() {
                return Err("ReviewReceipt receiptId must not be empty".to_string());
            }
        }
    }
    Ok(ValidatedReviewSubject {
        consumer: req.consumer,
        subject_label,
        target_task_id,
        requires_engineering_review: req.requires_engineering_review,
        review_tier: req.review_tier,
        dispatch_review_policy: req.dispatch_review_policy,
        delivery_outcome: req.delivery_outcome,
        has_code_or_file_changes: req.has_code_or_file_changes,
        has_live_children_or_delegations: req.has_live_children_or_delegations,
        current_delivery_version: req.current_delivery_version,
        rejected_rounds: req.rejected_rounds,
        latest_receipt: req.latest_receipt.map(|b| *b),
        delegated_children: *req.delegated_children,
    })
}

/// Step 2: invokes zero-IO `adjudicate_engineering_delivery_acceptance` and emits `AdmittedReviewAcceptance`.
fn adjudicate_engineering_delivery(
    policy: &S5ReviewAcceptancePolicyTable,
    subj: ValidatedReviewSubject,
) -> Result<AdmittedReviewAcceptance, String> {
    let effective_requires_review =
        subj.requires_engineering_review && !policy.force_engineering_review_bypass;
    let verdict = adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
        consumer: subj.consumer,
        subject_label: &subj.subject_label,
        target_task_id: subj.target_task_id.as_deref(),
        requires_engineering_review: effective_requires_review,
        review_tier: subj.review_tier,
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

/// Compile-time wired S5 engineering delivery acceptance chip (`S5ReviewAcceptance`).
#[compile_chips(typed)]
pub fn s5_review_acceptance(
) -> impl CompositeChip<S5ReviewAcceptancePolicyTable, ReviewAcceptanceRequest, AdmittedReviewAcceptance, > {
    StaticChain::bind_chips(
        "S5ReviewAcceptance",
        "review_acceptance_request",
        "admitted_review_acceptance",
        [
            Chip::new(
                "ValidateReviewSubject",
                "review_acceptance_request",
                "validated_review_subject",
                Effect::Pure,
                validate_review_subject,
            ),
            Chip::new(
                "AdjudicateEngineeringDelivery",
                "validated_review_subject",
                "admitted_review_acceptance",
                Effect::Pure,
                adjudicate_engineering_delivery,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 4. S5BoardDeliveryResolutionChip:
//    ValidateBoardBatchIdentity -> AdjudicateBoardBatchOutcome
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardDeliveryKind {
    Single,
    MonitorBatch,
    CatchupBatch,
    NotBoardDelivery,
}

#[derive(Debug, Clone, Copy)]
struct BoardDeliveryKindRule {
    source_admitted: Option<bool>,
    prefix: Option<&'static str>,
    kind: BoardDeliveryKind,
}

// @table:decisions object=BoardDeliveryKind module=s5_turn_verification
// Mutually-exclusive total partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const BOARD_DELIVERY_KIND_TABLE: &[BoardDeliveryKindRule] = &[
    BoardDeliveryKindRule {
        source_admitted: Some(false),
        prefix: None,
        kind: BoardDeliveryKind::NotBoardDelivery,
    },
    BoardDeliveryKindRule {
        source_admitted: Some(true),
        prefix: Some("board"),
        kind: BoardDeliveryKind::Single,
    },
    BoardDeliveryKindRule {
        source_admitted: Some(true),
        prefix: Some("board-monitor"),
        kind: BoardDeliveryKind::MonitorBatch,
    },
    BoardDeliveryKindRule {
        source_admitted: Some(true),
        prefix: Some("swarm-board-catchup"),
        kind: BoardDeliveryKind::CatchupBatch,
    },
    BoardDeliveryKindRule {
        source_admitted: Some(true),
        prefix: Some("__other__"),
        kind: BoardDeliveryKind::NotBoardDelivery,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParsedBoardDelivery<'a> {
    Single {
        recipient: &'a str,
        root: &'a str,
        seq: u64,
    },
    Batch {
        kind: BoardDeliveryKind,
        recipient: &'a str,
        root: Option<&'a str>,
        through: u64,
    },
}

/// Pure table-driven classifier for structured Swarm Board `task.input` deliveries.
pub fn classify_board_delivery<'a>(
    source: Option<&'a str>,
    delivery_event_id: Option<&'a str>,
) -> Option<ParsedBoardDelivery<'a>> {
    let source_admitted =
        matches!(source, Some("legacy_untagged" | "comm_send")) || source == Some(SWARM_BOARD_INPUT);
    let event_id = delivery_event_id?;
    let (prefix, rest) = event_id.split_once(':')?;
    let normalized_prefix = match prefix {
        "board" | "board-monitor" | "swarm-board-catchup" => prefix,
        _ => "__other__",
    };
    let rule = appsdk_table_engine::find_rule(BOARD_DELIVERY_KIND_TABLE, |r| {
        r.source_admitted.is_none_or(|v| v == source_admitted)
            && r.prefix.is_none_or(|p| p == normalized_prefix)
    })
    .expect("BOARD_DELIVERY_KIND_TABLE is mutually exclusive")
    .expect("BOARD_DELIVERY_KIND_TABLE is total");

    match rule.kind {
        BoardDeliveryKind::NotBoardDelivery => None,
        BoardDeliveryKind::Single => {
            let (batch, recipient) = rest.rsplit_once(':')?;
            let (root, seq) = batch.rsplit_once(':')?;
            Some(ParsedBoardDelivery::Single {
                recipient,
                root,
                seq: seq.parse().ok()?,
            })
        }
        BoardDeliveryKind::MonitorBatch => {
            let (batch, recipient) = rest.rsplit_once(':')?;
            let (root, seq) = batch.rsplit_once(':')?;
            Some(ParsedBoardDelivery::Batch {
                kind: BoardDeliveryKind::MonitorBatch,
                recipient,
                root: Some(root),
                through: seq.parse().ok()?,
            })
        }
        BoardDeliveryKind::CatchupBatch => {
            let (recipient, seq) = rest.rsplit_once(':')?;
            Some(ParsedBoardDelivery::Batch {
                kind: BoardDeliveryKind::CatchupBatch,
                recipient,
                root: None,
                through: seq.parse().ok()?,
            })
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LatestCursorRelation {
    NoPriorCursor,
    StrictlyBelowThrough,
    AtOrAboveThrough,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoardCursorSelection {
    FromZero,
    UseLatest,
    UseLatestStrictlyBelowThroughOrZero,
}

#[derive(Debug, Clone, Copy)]
struct BoardBatchCursorPolicyRule {
    relation: LatestCursorRelation,
    selection: BoardCursorSelection,
}

// @table:decisions object=BoardBatchCursorPolicy module=s5_turn_verification
// Mutually-exclusive total partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const BOARD_BATCH_CURSOR_POLICY_TABLE: &[BoardBatchCursorPolicyRule] = &[
    BoardBatchCursorPolicyRule {
        relation: LatestCursorRelation::NoPriorCursor,
        selection: BoardCursorSelection::FromZero,
    },
    BoardBatchCursorPolicyRule {
        relation: LatestCursorRelation::StrictlyBelowThrough,
        selection: BoardCursorSelection::UseLatest,
    },
    BoardBatchCursorPolicyRule {
        relation: LatestCursorRelation::AtOrAboveThrough,
        selection: BoardCursorSelection::UseLatestStrictlyBelowThroughOrZero,
    },
];

/// Resolves the `since` Board cursor for BOTH `MonitorBatch` and `CatchupBatch` uniformly.
/// When a concurrent delivery already pushed `lastBoardSeq >= through`, rolls back to the
/// most recent prior cursor strictly `< through` (or `0`), preventing empty catch-up false failures.
pub fn resolve_board_batch_since_cursor(prior_cursors_rev: &[u64], through: u64) -> u64 {
    let latest = prior_cursors_rev.first().copied();
    let rel = match latest {
        None => LatestCursorRelation::NoPriorCursor,
        Some(c) if c < through => LatestCursorRelation::StrictlyBelowThrough,
        Some(_) => LatestCursorRelation::AtOrAboveThrough,
    };
    let rule = appsdk_table_engine::find_rule(BOARD_BATCH_CURSOR_POLICY_TABLE, |r| {
        r.relation == rel
    })
    .expect("BOARD_BATCH_CURSOR_POLICY_TABLE is mutually exclusive")
    .expect("BOARD_BATCH_CURSOR_POLICY_TABLE is total");
    match rule.selection {
        BoardCursorSelection::FromZero => 0,
        BoardCursorSelection::UseLatest => latest.expect("StrictlyBelowThrough guarantees Some"),
        BoardCursorSelection::UseLatestStrictlyBelowThroughOrZero => prior_cursors_rev
            .iter()
            .copied()
            .find(|&c| c < through)
            .unwrap_or(0),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardBatchOutcome {
    EmitBatch,
    SkipAlreadyDelivered,
    ErrorMissingHistory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardBatchOutcomeRule {
    pub batch_reaches_through: Option<bool>,
    pub through_already_seen: Option<bool>,
    pub outcome: BoardBatchOutcome,
}

// @table:decisions object=BoardBatchOutcome module=s5_turn_verification
// Mutually-exclusive total partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
pub const BOARD_BATCH_OUTCOME_TABLE: &[BoardBatchOutcomeRule] = &[
    BoardBatchOutcomeRule {
        batch_reaches_through: Some(true),
        through_already_seen: None,
        outcome: BoardBatchOutcome::EmitBatch,
    },
    BoardBatchOutcomeRule {
        batch_reaches_through: Some(false),
        through_already_seen: Some(true),
        outcome: BoardBatchOutcome::SkipAlreadyDelivered,
    },
    BoardBatchOutcomeRule {
        batch_reaches_through: Some(false),
        through_already_seen: Some(false),
        outcome: BoardBatchOutcome::ErrorMissingHistory,
    },
];

/// Input to `evaluate_board_delivery_resolution`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardDeliveryResolutionRequest {
    pub task_id: String,
    pub delivery_task_id: String,
    pub batch_reaches_through: bool,
    pub through_already_seen: bool,
}

/// Table-driven Board delivery recipient check and batch outcome lookup (demoted from empty-cold-slot shell).
pub fn evaluate_board_delivery_resolution_with_table(
    table: &[BoardBatchOutcomeRule],
    req: &BoardDeliveryResolutionRequest,
) -> Result<BoardBatchOutcome, String> {
    if req.task_id.trim().is_empty() || req.delivery_task_id != req.task_id {
        return Err("Board delivery recipient mismatch".to_string());
    }
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(table, |r| {
        m(r.batch_reaches_through, req.batch_reaches_through)
            && m(r.through_already_seen, req.through_already_seen)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "BOARD_BATCH_OUTCOME_TABLE missing rule".to_string())?;
    Ok(rule.outcome)
}

pub fn evaluate_board_delivery_resolution(
    req: &BoardDeliveryResolutionRequest,
) -> Result<BoardBatchOutcome, String> {
    evaluate_board_delivery_resolution_with_table(BOARD_BATCH_OUTCOME_TABLE, req)
}

// ---------------------------------------------------------------------------
// 5. S5CheckpointRotationResponseChip:
//    EvaluateRotationResponseGuard -> DecideCheckpointRotationAction
// ---------------------------------------------------------------------------

/// Input to `S5CheckpointRotationResponseChip`.
#[derive(Debug, Clone)]
pub struct CheckpointRotationResponseRequest {
    pub turn_step: TurnStepRef,
    pub counters: TurnStepCounters,
    pub has_summary_text: bool,
    pub aborted: bool,
    pub is_design_agent: bool,
    pub is_ceo_emergency_pool: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointRotationRouteKind {
    Abort,
    CommitSummary,
    TryFailoverEmptySummary,
    EvaluateEmptyRetry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointRotationAction {
    Abort,
    CommitSummary,
    TryFailoverEmptySummary,
    RetryEmptySummary {
        next_empty_count: u8,
        delay_secs: u64,
    },
    FailTerminalEmptySummary {
        max_retries: u8,
    },
}

/// Intermediate port after checking `TURN_TRANSITIONS` legality for checkpoint rotation responses.
#[derive(Debug, Clone)]
pub struct GuardedCheckpointRotationResponse {
    pub turn_step: TurnStepRef,
    pub counters: TurnStepCounters,
    pub has_summary_text: bool,
    pub aborted: bool,
    pub empty_failover_eligible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointRotationResponseRule {
    pub aborted: Option<bool>,
    pub has_summary_text: Option<bool>,
    pub empty_failover_eligible: Option<bool>,
    pub route: CheckpointRotationRouteKind,
}

// @table:decisions object=CheckpointRotationResponse module=s5_turn_verification
// Mutually-exclusive total partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
pub const CHECKPOINT_ROTATION_RESPONSE_TABLE: &[CheckpointRotationResponseRule] = &[
    CheckpointRotationResponseRule {
        aborted: Some(true),
        has_summary_text: None,
        empty_failover_eligible: None,
        route: CheckpointRotationRouteKind::Abort,
    },
    CheckpointRotationResponseRule {
        aborted: Some(false),
        has_summary_text: Some(true),
        empty_failover_eligible: None,
        route: CheckpointRotationRouteKind::CommitSummary,
    },
    CheckpointRotationResponseRule {
        aborted: Some(false),
        has_summary_text: Some(false),
        empty_failover_eligible: Some(true),
        route: CheckpointRotationRouteKind::TryFailoverEmptySummary,
    },
    CheckpointRotationResponseRule {
        aborted: Some(false),
        has_summary_text: Some(false),
        empty_failover_eligible: Some(false),
        route: CheckpointRotationRouteKind::EvaluateEmptyRetry,
    },
];

fn checkpoint_rotation_action_from_turn_decision(
    decision: TurnStepDecision,
) -> CheckpointRotationAction {
    match decision {
        TurnStepDecision::TryFailoverOnEmptyResponse => {
            CheckpointRotationAction::TryFailoverEmptySummary
        }
        TurnStepDecision::RetryEmptyResponse {
            next_empty_count,
            delay_secs,
            ..
        } => CheckpointRotationAction::RetryEmptySummary {
            next_empty_count,
            delay_secs,
        },
        TurnStepDecision::FailTerminalEmptyResponse { max_retries } => {
            CheckpointRotationAction::FailTerminalEmptySummary { max_retries }
        }
        other => unreachable!("unexpected empty response decision: {other:?}"),
    }
}

/// Refines backup provider lookup result for empty checkpoint-rotation summaries using `TurnStepDecision`.
pub fn resolve_checkpoint_rotation_empty_lookup(
    counters: &TurnStepCounters,
    already_tried: Option<bool>,
) -> CheckpointRotationAction {
    checkpoint_rotation_action_from_turn_decision(TurnStepDecision::empty_lookup_result(
        counters,
        already_tried,
    ))
}

/// Cold policy table injected into `s5_checkpoint_rotation_response` via `&S5CheckpointRotationPolicyTable`.
#[derive(Debug, Clone, Copy)]
pub struct S5CheckpointRotationPolicyTable {
    pub ceo_emergency_max_tried_providers: usize,
    pub empty_nudge_failover_threshold: u8,
    pub allow_design_agent_failover: bool,
    pub response_rules: &'static [CheckpointRotationResponseRule],
}

pub const DEFAULT_S5_CHECKPOINT_ROTATION_POLICY_TABLE: S5CheckpointRotationPolicyTable =
    S5CheckpointRotationPolicyTable {
        ceo_emergency_max_tried_providers: 16,
        empty_nudge_failover_threshold: 2,
        allow_design_agent_failover: false,
        response_rules: CHECKPOINT_ROTATION_RESPONSE_TABLE,
    };

fn evaluate_rotation_response_guard(
    policy: &S5CheckpointRotationPolicyTable,
    req: CheckpointRotationResponseRequest,
) -> Result<GuardedCheckpointRotationResponse, String> {
    let phase = req.counters.phase;
    if phase == TurnLoopState::Unknown {
        return Err("turn loop phase is Unknown; refusing checkpoint rotation response".to_string());
    }
    if req.aborted {
        if !matches!(
            phase,
            TurnLoopState::Done | TurnLoopState::Failed | TurnLoopState::Aborted
        ) && !is_turn_op_enabled(phase, TurnOp::Abort)
        {
            return Err(format!("TURN_TRANSITIONS 拒绝在状态 `{phase:?}` 下中止轮转"));
        }
    } else if req.has_summary_text {
        if !is_turn_op_enabled(phase, TurnOp::RotateCheckpoint) {
            return Err(format!(
                "TURN_TRANSITIONS 拒绝在状态 `{phase:?}` 下提交阶段总结 Checkpoint"
            ));
        }
    } else if !is_turn_op_enabled(phase, TurnOp::Empty)
        && !is_turn_op_enabled(phase, TurnOp::SwitchEmpty)
        && !is_turn_op_enabled(phase, TurnOp::Fail)
    {
        return Err(format!(
            "TURN_TRANSITIONS 拒绝在状态 `{phase:?}` 下处理空阶段总结"
        ));
    }

    let design_permitted = !req.is_design_agent || policy.allow_design_agent_failover;
    let allow_failover_switch = design_permitted
        && (!req.counters.used_failover
            || (req.is_ceo_emergency_pool
                && req.counters.tried_provider_count < policy.ceo_emergency_max_tried_providers));
    let empty_failover_eligible = !req.has_summary_text
        && req.counters.empty_nudge_count >= policy.empty_nudge_failover_threshold
        && allow_failover_switch;

    Ok(GuardedCheckpointRotationResponse {
        turn_step: req.turn_step,
        counters: req.counters,
        has_summary_text: req.has_summary_text,
        aborted: req.aborted,
        empty_failover_eligible,
    })
}

fn decide_checkpoint_rotation_action(
    policy: &S5CheckpointRotationPolicyTable,
    guarded: GuardedCheckpointRotationResponse,
) -> Result<CheckpointRotationAction, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(policy.response_rules, |r| {
        m(r.aborted, guarded.aborted)
            && m(r.has_summary_text, guarded.has_summary_text)
            && m(r.empty_failover_eligible, guarded.empty_failover_eligible)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "CHECKPOINT_ROTATION_RESPONSE_TABLE missing rule".to_string())?;

    Ok(match rule.route {
        CheckpointRotationRouteKind::Abort => CheckpointRotationAction::Abort,
        CheckpointRotationRouteKind::CommitSummary => CheckpointRotationAction::CommitSummary,
        CheckpointRotationRouteKind::TryFailoverEmptySummary => {
            CheckpointRotationAction::TryFailoverEmptySummary
        }
        CheckpointRotationRouteKind::EvaluateEmptyRetry => {
            checkpoint_rotation_action_from_turn_decision(evaluate_empty_response_retry(
                &guarded.counters,
            ))
        }
    })
}

/// Compile-time wired S5 checkpoint rotation response chip (`S5CheckpointRotationResponse`).
#[compile_chips(typed)]
pub fn s5_checkpoint_rotation_response(
) -> impl CompositeChip<S5CheckpointRotationPolicyTable, CheckpointRotationResponseRequest, CheckpointRotationAction, > {
    StaticChain::bind_chips(
        "S5CheckpointRotationResponse",
        "checkpoint_rotation_response_request",
        "checkpoint_rotation_action",
        [
            Chip::new(
                "EvaluateRotationResponseGuard",
                "checkpoint_rotation_response_request",
                "guarded_checkpoint_rotation_response",
                Effect::Pure,
                evaluate_rotation_response_guard,
            ),
            Chip::new(
                "DecideCheckpointRotationAction",
                "guarded_checkpoint_rotation_response",
                "checkpoint_rotation_action",
                Effect::Pure,
                decide_checkpoint_rotation_action,
            ),
        ],
    )
}

#[derive(Debug, Clone, Copy)]
struct AgyImageMimeExtRule {
    mime: &'static str,
    ext: &'static str,
}

// @table:decisions object=AgyImageMimeExt module=s5_turn_verification
// Declarative MIME -> file extension table evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const AGY_IMAGE_MIME_EXT_TABLE: &[AgyImageMimeExtRule] = &[
    AgyImageMimeExtRule { mime: "image/png", ext: "png" },
    AgyImageMimeExtRule { mime: "image/jpeg", ext: "jpg" },
    AgyImageMimeExtRule { mime: "image/jpg", ext: "jpg" },
    AgyImageMimeExtRule { mime: "image/webp", ext: "webp" },
    AgyImageMimeExtRule { mime: "image/gif", ext: "gif" },
    AgyImageMimeExtRule { mime: "image/bmp", ext: "bmp" },
    AgyImageMimeExtRule { mime: "image/avif", ext: "avif" },
    AgyImageMimeExtRule { mime: "image/svg+xml", ext: "svg" },
];

/// Validates an attached image `data_url` and maps its MIME type to a canonical file extension.
pub fn parse_agy_image_attachment<'a>(
    mime_type: &str,
    data_url: &'a str,
) -> Result<(&'static str, &'a str), String> {
    let body = data_url
        .trim()
        .strip_prefix("data:")
        .ok_or_else(|| "图片附件 dataUrl 缺少 `data:` 前缀".to_string())?;
    let (header_mime, b64_payload) = body
        .split_once(";base64,")
        .ok_or_else(|| "图片附件 dataUrl 缺少 `;base64,` 编码标记".to_string())?;
    let payload = b64_payload.trim();
    if payload.is_empty() {
        return Err("图片附件 base64 内容为空".to_string());
    }
    let normalized_mime = if mime_type.trim().is_empty() {
        header_mime.trim().to_ascii_lowercase()
    } else {
        mime_type.trim().to_ascii_lowercase()
    };
    let rule = appsdk_table_engine::find_rule(AGY_IMAGE_MIME_EXT_TABLE, |r| {
        r.mime == normalized_mime
    })
    .expect("AGY_IMAGE_MIME_EXT_TABLE is mutually exclusive")
    .ok_or_else(|| format!("不支持的图片 MIME 类型：{normalized_mime}"))?;
    Ok((rule.ext, payload))
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let tool_insp = s5_tool_exec_gate().inspect();
        assert_eq!(
            tool_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            [
                "AssembleEffectiveSandbox",
                "FilterAuthorizedToolCalls",
                "PlanToolBatchExecution",
            ]
        );
        pipeline_runtime::graph_topology(&tool_insp.graph).unwrap();
        assert_eq!(tool_insp.graph.id, "S5ToolExecGate");

        let stream_insp = s5_stream_step_route().inspect();
        assert_eq!(
            stream_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            ["EvaluateTurnStepGuard", "RouteBackendOrModelStep"]
        );
        pipeline_runtime::graph_topology(&stream_insp.graph).unwrap();
        assert_eq!(stream_insp.graph.id, "S5StreamStepRoute");

        let review_insp = s5_review_acceptance().inspect();
        assert_eq!(
            review_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            ["ValidateReviewSubject", "AdjudicateEngineeringDelivery"]
        );
        pipeline_runtime::graph_topology(&review_insp.graph).unwrap();
        assert_eq!(review_insp.graph.id, "S5ReviewAcceptance");

        let rot_insp = s5_checkpoint_rotation_response().inspect();
        assert_eq!(
            rot_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            [
                "EvaluateRotationResponseGuard",
                "DecideCheckpointRotationAction",
            ]
        );
        pipeline_runtime::graph_topology(&rot_insp.graph).unwrap();
        assert_eq!(rot_insp.graph.id, "S5CheckpointRotationResponse");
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
            project_has_inflight_execution: false,
        });

        let batch = s5_tool_exec_gate()
            .run(
                &DEFAULT_S5_TOOL_EXEC_GATE_POLICY_TABLE,
                ToolExecGateRequest {
                    turn_step: TurnStepRef::new("task-1", 1).unwrap(),
                    role: ConsoleAgentRole::Implicit,
                    project_id: Some(ProjectScopeId::parse("proj-1").unwrap()),
                    base_sandbox: Box::new(SandboxConfig::default()),
                    policy_overrides: Box::new(overrides),
                    tool_policy: Box::new(policy),
                    write_scope: Box::new(vec![]),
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
            project_has_inflight_execution: false,
        });

        // Reviewer cannot call ask.user or write_file -> AllDenied
        let denied_batch = s5_tool_exec_gate()
            .run(
                &DEFAULT_S5_TOOL_EXEC_GATE_POLICY_TABLE,
                ToolExecGateRequest {
                    turn_step: TurnStepRef::new("task-rev", 0).unwrap(),
                    role: ConsoleAgentRole::Implicit,
                    project_id: None,
                    base_sandbox: Box::new(SandboxConfig::default()),
                    policy_overrides: Box::new(RuntimePolicyTableOverride::default()),
                    tool_policy: Box::new(reviewer_policy.clone()),
                    write_scope: Box::new(vec![]),
                    tool_calls: vec![sample_call("c-bad", "ask.user", None)],
                },
            )
            .unwrap();
        assert_eq!(denied_batch.mode, ToolBatchExecutionMode::AllDenied);
        assert!(denied_batch.authorized_calls.is_empty());
        assert_eq!(denied_batch.denied_results.len(), 1);
        assert!(!denied_batch.denied_results[0].1.ok);

        // Mixed authorized read + unauthorized write -> Sequential with 1 authorized + 1 denied
        let mixed_batch = s5_tool_exec_gate()
            .run(
                &DEFAULT_S5_TOOL_EXEC_GATE_POLICY_TABLE,
                ToolExecGateRequest {
                    turn_step: TurnStepRef::new("task-rev", 0).unwrap(),
                    role: ConsoleAgentRole::Implicit,
                    project_id: None,
                    base_sandbox: Box::new(SandboxConfig::default()),
                    policy_overrides: Box::new(RuntimePolicyTableOverride::default()),
                    tool_policy: Box::new(reviewer_policy),
                    write_scope: Box::new(vec![]),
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

        let abort = s5_stream_step_route()
            .run(
                &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
                StreamStepRouteRequest {
                    turn_step: step_ref.clone(),
                    counters: preparing,
                    stage: StreamStepStage::Entry {
                        is_agy_backend: false,
                        agy_prepared: false,
                        is_pi_backend: false,
                        pi_prepared: false,
                    },
                    aborted: true,
                },
            )
            .unwrap();
        assert_eq!(abort.route, StreamStepRoute::Abort);
        assert!(!abort.continue_loop);

        let agy = s5_stream_step_route()
            .run(
                &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
                StreamStepRouteRequest {
                    turn_step: step_ref.clone(),
                    counters: preparing,
                    stage: StreamStepStage::Entry {
                        is_agy_backend: true,
                        agy_prepared: false,
                        is_pi_backend: false,
                        pi_prepared: false,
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

        let pi = s5_stream_step_route()
            .run(
                &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
                StreamStepRouteRequest {
                    turn_step: step_ref.clone(),
                    counters: preparing,
                    stage: StreamStepStage::Entry {
                        is_agy_backend: false,
                        agy_prepared: false,
                        is_pi_backend: true,
                        pi_prepared: false,
                    },
                    aborted: false,
                },
            )
            .unwrap();
        assert_eq!(
            pi.route,
            StreamStepRoute::PiBranch {
                needs_prepare: true
            }
        );

        let prepare = s5_stream_step_route()
            .run(
                &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
                StreamStepRouteRequest {
                    turn_step: step_ref.clone(),
                    counters: preparing,
                    stage: StreamStepStage::Entry {
                        is_agy_backend: false,
                        agy_prepared: false,
                        is_pi_backend: false,
                        pi_prepared: false,
                    },
                    aborted: false,
                },
            )
            .unwrap();
        assert_eq!(prepare.route, StreamStepRoute::PrepareAndCompact);

        let call_model = s5_stream_step_route()
            .run(
                &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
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
        let done = s5_stream_step_route()
            .run(
                &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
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
        let failover = s5_stream_step_route()
            .run(
                &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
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

        let tools_cont = s5_stream_step_route()
            .run(
                &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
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
        let bad_unknown = s5_stream_step_route()
            .run(
                &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
                StreamStepRouteRequest {
                    turn_step: step_ref,
                    counters: TurnStepCounters {
                        phase: TurnLoopState::Unknown,
                        ..Default::default()
                    },
                    stage: StreamStepStage::Entry {
                        is_agy_backend: false,
                        agy_prepared: false,
                        is_pi_backend: false,
                        pi_prepared: false,
                    },
                    aborted: false,
                },
            )
            .unwrap_err();
        assert!(bad_unknown.contains("Unknown"), "{bad_unknown}");
    }

    #[test]
    fn review_acceptance_chip_validates_subject_and_receipt_freshness() {
        let blank = s5_review_acceptance()
            .run(
                &DEFAULT_S5_REVIEW_ACCEPTANCE_POLICY_TABLE,
                ReviewAcceptanceRequest {
                    consumer: AcceptanceConsumer::TaskCloseSucceeded,
                    subject_label: "   ".into(),
                    target_task_id: Some("t-eng".into()),
                    requires_engineering_review: true,
                    review_tier: ReviewTier::L1ConsolidatedRoot,
                    dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                    delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                    has_code_or_file_changes: true,
                    has_live_children_or_delegations: false,
                    current_delivery_version: 1,
                    rejected_rounds: 0,
                    latest_receipt: None,
                    delegated_children: Box::new(DelegatedChildrenAcceptanceFact::NotApplicable),
                },
            )
            .unwrap_err();
        assert!(blank.contains("subjectLabel"), "{blank}");

        // Zero-version (unreviewed baseline when current > 0) or future receipt is denied via ENGINEERING_DELIVERY_ACCEPTANCE_TABLE.
        let stale = s5_review_acceptance()
            .run(
                &DEFAULT_S5_REVIEW_ACCEPTANCE_POLICY_TABLE,
                ReviewAcceptanceRequest {
                    consumer: AcceptanceConsumer::TaskCloseSucceeded,
                    subject_label: "任务 `t-eng`".into(),
                    target_task_id: Some("t-eng".into()),
                    requires_engineering_review: true,
                    review_tier: ReviewTier::L1ConsolidatedRoot,
                    dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                    delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                    has_code_or_file_changes: true,
                    has_live_children_or_delegations: false,
                    current_delivery_version: 2,
                    rejected_rounds: 0,
                    latest_receipt: Some(Box::new(ReceiptVerificationFact {
                        receipt: sample_receipt("t-rev", "t-eng", "ok", 0, "/tmp/review.md"),
                        report_fact: ReviewReportFileFact::Valid {
                            path: "/tmp/review.md".into(),
                            bytes: 256,
                        },
                    })),
                    delegated_children: Box::new(DelegatedChildrenAcceptanceFact::NotApplicable),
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

        // Post-ok closeout wrap-up (`ver = 1 <= current = 2`) and exact `ver = 2` receipts are allowed.
        for ver in [1u64, 2u64] {
            let ok = s5_review_acceptance()
                .run(
                    &DEFAULT_S5_REVIEW_ACCEPTANCE_POLICY_TABLE,
                    ReviewAcceptanceRequest {
                        consumer: AcceptanceConsumer::TaskCloseSucceeded,
                        subject_label: "任务 `t-eng`".into(),
                        target_task_id: Some("t-eng".into()),
                        requires_engineering_review: true,
                        review_tier: ReviewTier::L1ConsolidatedRoot,
                        dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                        delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                        has_code_or_file_changes: true,
                        has_live_children_or_delegations: false,
                        current_delivery_version: 2,
                        rejected_rounds: 0,
                        latest_receipt: Some(Box::new(ReceiptVerificationFact {
                            receipt: sample_receipt("t-rev", "t-eng", "ok", ver, "/tmp/review.md"),
                            report_fact: ReviewReportFileFact::Valid {
                                path: "/tmp/review.md".into(),
                                bytes: 256,
                            },
                        })),
                        delegated_children: Box::new(DelegatedChildrenAcceptanceFact::NotApplicable),
                    },
                )
                .unwrap();
            assert!(ok.is_allowed(), "ver={ver} should remain allowed post-ok");
        }
    }

    #[test]
    fn board_delivery_classification_cursor_policy_and_resolution_chip_work_uniformly() {
        assert_eq!(
            classify_board_delivery(Some("swarm_board"), Some("board:root1:25:task1")),
            Some(ParsedBoardDelivery::Single {
                recipient: "task1",
                root: "root1",
                seq: 25,
            })
        );
        assert_eq!(
            classify_board_delivery(Some("swarm_board"), Some("board-monitor:root1:25:task1")),
            Some(ParsedBoardDelivery::Batch {
                kind: BoardDeliveryKind::MonitorBatch,
                recipient: "task1",
                root: Some("root1"),
                through: 25,
            })
        );
        assert_eq!(
            classify_board_delivery(Some("comm_send"), Some("swarm-board-catchup:task1:25")),
            Some(ParsedBoardDelivery::Batch {
                kind: BoardDeliveryKind::CatchupBatch,
                recipient: "task1",
                root: None,
                through: 25,
            })
        );
        assert_eq!(
            classify_board_delivery(Some("unknown"), Some("board-monitor:root1:25:task1")),
            None
        );

        // Cursor rollback works identically whether MonitorBatch or CatchupBatch:
        assert_eq!(resolve_board_batch_since_cursor(&[], 25), 0);
        assert_eq!(resolve_board_batch_since_cursor(&[24, 10], 25), 24);
        assert_eq!(resolve_board_batch_since_cursor(&[25, 19], 25), 19);
        assert_eq!(resolve_board_batch_since_cursor(&[27, 25, 18], 25), 18);
        assert_eq!(resolve_board_batch_since_cursor(&[25], 25), 0);

        // Table-driven Board delivery outcome lookup is mutually exclusive and total:
        assert_eq!(
            evaluate_board_delivery_resolution(&BoardDeliveryResolutionRequest {
                task_id: "task-1".into(),
                delivery_task_id: "task-1".into(),
                batch_reaches_through: true,
                through_already_seen: false,
            })
            .unwrap(),
            BoardBatchOutcome::EmitBatch
        );
        assert_eq!(
            evaluate_board_delivery_resolution(&BoardDeliveryResolutionRequest {
                task_id: "task-1".into(),
                delivery_task_id: "task-1".into(),
                batch_reaches_through: false,
                through_already_seen: true,
            })
            .unwrap(),
            BoardBatchOutcome::SkipAlreadyDelivered
        );
        assert_eq!(
            evaluate_board_delivery_resolution(&BoardDeliveryResolutionRequest {
                task_id: "task-1".into(),
                delivery_task_id: "task-1".into(),
                batch_reaches_through: false,
                through_already_seen: false,
            })
            .unwrap(),
            BoardBatchOutcome::ErrorMissingHistory
        );
        assert!(evaluate_board_delivery_resolution(&BoardDeliveryResolutionRequest {
            task_id: "task-1".into(),
            delivery_task_id: "task-other".into(),
            batch_reaches_through: true,
            through_already_seen: false,
        })
        .unwrap_err()
        .contains("mismatch"));
    }

    #[test]
    fn checkpoint_rotation_response_chip_retries_fails_over_and_terminates_explicitly() {
        let step_ref = TurnStepRef::new("task-rot", 2).unwrap();
        let calling = TurnStepCounters {
            phase: TurnLoopState::CallingModel,
            ..Default::default()
        };

        assert_eq!(
            s5_checkpoint_rotation_response()
                .run(
                    &DEFAULT_S5_CHECKPOINT_ROTATION_POLICY_TABLE,
                    CheckpointRotationResponseRequest {
                        turn_step: step_ref.clone(),
                        counters: calling,
                        has_summary_text: true,
                        aborted: false,
                        is_design_agent: false,
                        is_ceo_emergency_pool: false,
                    }
                )
                .unwrap(),
            CheckpointRotationAction::CommitSummary
        );

        assert_eq!(
            s5_checkpoint_rotation_response()
                .run(
                    &DEFAULT_S5_CHECKPOINT_ROTATION_POLICY_TABLE,
                    CheckpointRotationResponseRequest {
                        turn_step: step_ref.clone(),
                        counters: calling,
                        has_summary_text: false,
                        aborted: false,
                        is_design_agent: false,
                        is_ceo_emergency_pool: false,
                    }
                )
                .unwrap(),
            CheckpointRotationAction::RetryEmptySummary {
                next_empty_count: 1,
                delay_secs: 1,
            }
        );

        let third_empty = TurnStepCounters {
            empty_nudge_count: 2,
            ..calling
        };
        assert_eq!(
            s5_checkpoint_rotation_response()
                .run(
                    &DEFAULT_S5_CHECKPOINT_ROTATION_POLICY_TABLE,
                    CheckpointRotationResponseRequest {
                        turn_step: step_ref.clone(),
                        counters: third_empty,
                        has_summary_text: false,
                        aborted: false,
                        is_design_agent: false,
                        is_ceo_emergency_pool: false,
                    }
                )
                .unwrap(),
            CheckpointRotationAction::TryFailoverEmptySummary
        );
        assert_eq!(
            resolve_checkpoint_rotation_empty_lookup(&third_empty, Some(false)),
            CheckpointRotationAction::TryFailoverEmptySummary
        );
        assert_eq!(
            resolve_checkpoint_rotation_empty_lookup(&third_empty, None),
            CheckpointRotationAction::RetryEmptySummary {
                next_empty_count: 3,
                delay_secs: 4,
            }
        );

        let exhausted = TurnStepCounters {
            empty_nudge_count: crate::fsm::turn_fsm_op::MAX_EMPTY_RESPONSE_RETRIES,
            used_failover: true,
            ..calling
        };
        assert_eq!(
            s5_checkpoint_rotation_response()
                .run(
                    &DEFAULT_S5_CHECKPOINT_ROTATION_POLICY_TABLE,
                    CheckpointRotationResponseRequest {
                        turn_step: step_ref,
                        counters: exhausted,
                        has_summary_text: false,
                        aborted: false,
                        is_design_agent: false,
                        is_ceo_emergency_pool: false,
                    }
                )
                .unwrap(),
            CheckpointRotationAction::FailTerminalEmptySummary {
                max_retries: crate::fsm::turn_fsm_op::MAX_EMPTY_RESPONSE_RETRIES,
            }
        );
    }

    #[test]
    fn agy_image_mime_ext_table_parses_supported_images_and_rejects_invalid_inputs() {
        assert_eq!(
            parse_agy_image_attachment("IMAGE/PNG", "data:image/png;base64,AA==").unwrap(),
            ("png", "AA==")
        );
        assert_eq!(
            parse_agy_image_attachment("", "data:image/jpeg;base64, /9j/4AAQ ").unwrap(),
            ("jpg", "/9j/4AAQ")
        );
        assert_eq!(
            parse_agy_image_attachment("image/svg+xml", "data:image/svg+xml;base64,PHN2Zz4=").unwrap(),
            ("svg", "PHN2Zz4=")
        );
        assert!(parse_agy_image_attachment("text/plain", "data:text/plain;base64,QQ==")
            .unwrap_err()
            .contains("MIME"));
        assert!(parse_agy_image_attachment("image/png", "https://example.com/a.png")
            .unwrap_err()
            .contains("data:"));
        assert!(parse_agy_image_attachment("image/png", "data:image/png;base64,   ")
            .unwrap_err()
            .contains("为空"));
    }
}


// ---------------------------------------------------------------------------
// 5. S5ReviewTierPlanChip: declarative review-tier + delegated-children gate plan
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewTierPlanMode {
    TaskPaths,
    PendingEdits,
    RemoteReceipt,
    TicketLinked,
    TicketDefault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReviewTierDelegationFacts {
    pub scope_exempt: bool,
    pub has_live_children_or_delegations: bool,
    pub pending_edits: bool,
    pub has_own_edits: bool,
    pub has_receipts: bool,
    pub has_direct_eng_children: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewTierPlanRequest {
    pub mode: ReviewTierPlanMode,
    pub has_recorded_paths: bool,
    pub touches_high_risk_surface: bool,
    pub is_docs_or_config_only: bool,
    pub changed_file_count_le_3: bool,
    pub has_mechanical_verification: bool,
    pub precomputed_tier: ReviewTier,
    pub delegation: ReviewTierDelegationFacts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewTierPlanDecision {
    pub tier: ReviewTier,
    pub evaluate_delegated_children: bool,
}

#[derive(Debug, Clone, Copy)]
struct ReviewTierModeRule {
    mode: ReviewTierPlanMode,
    route: ReviewTierModeRoute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReviewTierModeRoute {
    EvaluateFacts,
    PendingEdits,
    RemoteReceipt,
    Precomputed,
    DefaultL1,
}

// @table:decisions object=ReviewTierMode module=s5_turn_verification
const REVIEW_TIER_MODE_TABLE: &[ReviewTierModeRule] = &[
    ReviewTierModeRule { mode: ReviewTierPlanMode::TaskPaths, route: ReviewTierModeRoute::EvaluateFacts },
    ReviewTierModeRule { mode: ReviewTierPlanMode::PendingEdits, route: ReviewTierModeRoute::PendingEdits },
    ReviewTierModeRule { mode: ReviewTierPlanMode::RemoteReceipt, route: ReviewTierModeRoute::RemoteReceipt },
    ReviewTierModeRule { mode: ReviewTierPlanMode::TicketLinked, route: ReviewTierModeRoute::Precomputed },
    ReviewTierModeRule { mode: ReviewTierPlanMode::TicketDefault, route: ReviewTierModeRoute::DefaultL1 },
];

// @table:decisions object=ReviewDelegationGate module=s5_turn_verification
const REVIEW_DELEGATION_GATE_TABLE: &[ReviewDelegationGateRule] = &[
    ReviewDelegationGateRule { required_mask: 0b111111, evaluate: true },
];

#[derive(Debug, Clone, Copy)]
struct ReviewDelegationGateRule {
    required_mask: u8,
    evaluate: bool,
}

/// Typed cold policy slot for `S5ReviewTierPlan`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct S5ReviewTierPlanPolicyTable;

fn plan_review_tier_step(
    _policy: &S5ReviewTierPlanPolicyTable,
    req: ReviewTierPlanRequest,
) -> Result<(ReviewTierPlanRequest, ReviewTier), String> {
    let rule = appsdk_table_engine::find_rule(REVIEW_TIER_MODE_TABLE, |r| r.mode == req.mode)
        .map_err(str::to_string)?
        .ok_or_else(|| "REVIEW_TIER_MODE_TABLE missing mode".to_string())?;
    let tier = match rule.route {
        ReviewTierModeRoute::EvaluateFacts => crate::review_op::evaluate_review_tier(
            crate::review_op::ReviewTierFacts {
                has_recorded_paths: req.has_recorded_paths,
                touches_high_risk_surface: req.touches_high_risk_surface,
                is_docs_or_config_only: req.is_docs_or_config_only,
                changed_file_count_le_3: req.changed_file_count_le_3,
                has_mechanical_verification: req.has_mechanical_verification,
            },
        )?,
        ReviewTierModeRoute::PendingEdits => ReviewTier::L1ConsolidatedRoot,
        ReviewTierModeRoute::RemoteReceipt => ReviewTier::L2MandatoryFull,
        ReviewTierModeRoute::Precomputed => req.precomputed_tier,
        ReviewTierModeRoute::DefaultL1 => ReviewTier::L1ConsolidatedRoot,
    };
    Ok((req, tier))
}

fn decide_review_delegation_step(
    _policy: &S5ReviewTierPlanPolicyTable,
    (req, tier): (ReviewTierPlanRequest, ReviewTier),
) -> Result<ReviewTierPlanDecision, String> {
    let d = req.delegation;
    let mask = (u8::from(!d.scope_exempt))
        | (u8::from(!d.has_live_children_or_delegations) << 1)
        | (u8::from(!d.pending_edits) << 2)
        | (u8::from(!d.has_own_edits) << 3)
        | (u8::from(!d.has_receipts) << 4)
        | (u8::from(d.has_direct_eng_children) << 5);
    let evaluate = appsdk_table_engine::find_rule(REVIEW_DELEGATION_GATE_TABLE, |r| {
        mask & r.required_mask == r.required_mask
    })
    .map_err(str::to_string)?
    .is_some_and(|r| r.evaluate);
    Ok(ReviewTierPlanDecision {
        tier,
        evaluate_delegated_children: evaluate,
    })
}

/// Compile-time wired review-tier + delegation gate chip (`S5ReviewTierPlan`).
#[compile_chips(typed)]
pub fn s5_review_tier_plan() -> impl CompositeChip<S5ReviewTierPlanPolicyTable, ReviewTierPlanRequest, ReviewTierPlanDecision> {
    StaticChain::bind_chips(
        "S5ReviewTierPlan",
        "review_tier_plan_request",
        "review_tier_plan_decision",
        [
            Chip::new(
                "PlanReviewTier",
                "review_tier_plan_request",
                "planned_review_tier",
                Effect::Pure,
                plan_review_tier_step,
            ),
            Chip::new(
                "EvaluateReviewDelegationGate",
                "planned_review_tier",
                "review_tier_plan_decision",
                Effect::Pure,
                decide_review_delegation_step,
            ),
        ],
    )
}

pub use super::s5_turn_settlement::*;

#[cfg(test)]
mod review_tier_plan_tests {
    use super::*;

    #[test]
    fn s5_review_tier_plan_delegation_gate_requires_direct_eng_children() {
        let base_req = |has_direct_eng_children: bool| ReviewTierPlanRequest {
            mode: ReviewTierPlanMode::TicketDefault,
            has_recorded_paths: false,
            touches_high_risk_surface: false,
            is_docs_or_config_only: false,
            changed_file_count_le_3: true,
            has_mechanical_verification: false,
            precomputed_tier: ReviewTier::L1ConsolidatedRoot,
            delegation: ReviewTierDelegationFacts {
                scope_exempt: false,
                has_live_children_or_delegations: false,
                pending_edits: false,
                has_own_edits: false,
                has_receipts: false,
                has_direct_eng_children,
            },
        };
        let without_children = s5_review_tier_plan()
            .run(&S5ReviewTierPlanPolicyTable, base_req(false))
            .expect("plan without children");
        assert!(
            !without_children.evaluate_delegated_children,
            "tasks without direct engineering children must NOT evaluate delegated children"
        );
        let with_children = s5_review_tier_plan()
            .run(&S5ReviewTierPlanPolicyTable, base_req(true))
            .expect("plan with children");
        assert!(
            with_children.evaluate_delegated_children,
            "tasks with direct engineering children and no own edits/receipts must evaluate delegated children"
        );
    }
}
