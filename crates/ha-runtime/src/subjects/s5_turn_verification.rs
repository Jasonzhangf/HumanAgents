//! S5 Turn Verification runtime Subject (`S5_TURN_VERIFICATION`, layer `L2Execution`).
//!
//! Orchestrates tool execution gate admission (`S5_TOOL_EXEC_GATE`), live stream step
//! routing (`S5_STREAM_STEP_ROUTE`), and delivery review acceptance (`S5_REVIEW_ACCEPTANCE`)
//! while leaving trace, turn, and review persistence in `turn_loop/` and `review_gate.rs`.

use crate::KernelRuntime;
use ha_operators::fsm::{TurnStepCounters, TurnToolPolicy};
use ha_operators::review_op::{
    EngineeringAcceptanceFailureKind, EngineeringDeliveryAcceptanceVerdict,
};
use ha_operators::subjects::s5_turn_verification::{
    admitted_review_to_verdict, s5_review_acceptance, s5_stream_step_route, s5_tool_exec_gate,
    ReviewAcceptanceRequest, StreamStepRouteRequest, StreamStepStage, ToolExecGateRequest,
    DEFAULT_S5_REVIEW_ACCEPTANCE_POLICY_TABLE, DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
    DEFAULT_S5_TOOL_EXEC_GATE_POLICY_TABLE,
};
use ha_types::{
    AdmittedReviewAcceptance, AdmittedStreamStepRoute, AdmittedToolBatch, ConsoleAgentRole,
    ProjectScopeId, TaskSnapshot, ToolCall, TurnStepRef,
};
use pipeline_runtime::ontology::CompositeChip;
use std::path::Path;

/// Admits one tool-call batch through `S5_TOOL_EXEC_GATE`
/// (`AssembleEffectiveSandbox -> FilterAuthorizedToolCalls -> PlanToolBatchExecution`).
#[allow(clippy::too_many_arguments)]
pub fn admit_tool_exec_gate(
    rt: &KernelRuntime,
    task_id: &str,
    step_index: usize,
    snap: &TaskSnapshot,
    holder: &str,
    role: ConsoleAgentRole,
    ws_root: &Path,
    tool_policy: &TurnToolPolicy,
    tool_calls: Vec<ToolCall>,
) -> Result<AdmittedToolBatch, String> {
    let view = rt.resolve_effective_permission_view(
        snap.agent_key.as_deref().or(Some(holder)),
        snap.project_id.as_deref(),
        Some(ws_root),
        snap.subagent_role,
        tool_policy.is_design_agent,
        &snap.write_scope,
        &snap.approved_extra_paths,
    );
    let req = ToolExecGateRequest {
        turn_step: TurnStepRef::new(task_id, step_index)?,
        role,
        project_id: ProjectScopeId::parse_optional(snap.project_id.as_deref()),
        base_sandbox: view.effective_sandbox,
        policy_overrides: rt.get_runtime_policy_overrides(),
        tool_policy: tool_policy.clone(),
        write_scope: snap.write_scope.clone(),
        tool_calls,
    };
    s5_tool_exec_gate().run(&DEFAULT_S5_TOOL_EXEC_GATE_POLICY_TABLE, req)
}

/// Evaluates `S5_STREAM_STEP_ROUTE` (`EvaluateTurnStepGuard -> RouteBackendOrModelStep`)
/// for one stage of a live inference step.
pub fn route_stream_step(
    task_id: &str,
    counters: &TurnStepCounters,
    stage: StreamStepStage,
    aborted: bool,
) -> Result<AdmittedStreamStepRoute, String> {
    let req = StreamStepRouteRequest {
        turn_step: TurnStepRef::new(task_id, counters.step_index)?,
        counters: *counters,
        stage,
        aborted,
    };
    s5_stream_step_route().run(&DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE, req)
}

/// Adjudicates pre-collected delivery review facts through `S5_REVIEW_ACCEPTANCE`
/// (`ValidateReviewSubject -> AdjudicateEngineeringDelivery`).
pub fn admit_review_acceptance(
    req: ReviewAcceptanceRequest,
) -> Result<AdmittedReviewAcceptance, String> {
    s5_review_acceptance().run(&DEFAULT_S5_REVIEW_ACCEPTANCE_POLICY_TABLE, req)
}

/// Evaluates `S5_REVIEW_ACCEPTANCE` and projects the result into
/// `EngineeringDeliveryAcceptanceVerdict` for `review_gate.rs` callers.
pub fn adjudicate_review_acceptance(
    req: ReviewAcceptanceRequest,
) -> EngineeringDeliveryAcceptanceVerdict {
    match admit_review_acceptance(req) {
        Ok(admitted) => admitted_review_to_verdict(&admitted),
        Err(reason) => EngineeringDeliveryAcceptanceVerdict::Deny {
            kind: EngineeringAcceptanceFailureKind::MissingReviewGateFacts,
            reason,
        },
    }
}

/// Runtime bridge (`select_admitted_tool_call`) dispatching one authorized tool call
/// through `S5ToolSandboxPlan` (`ClassifyToolSurface -> AttributeReadonlyAndCapability ->
/// EnforceWorkspaceAndSafetyBoundary -> SynthesizeToolExecutionPlan`).
pub fn plan_tool_sandbox_execution(
    ws_root: &Path,
    sandbox: &ha_types::SandboxConfig,
    shell_timeout_ms: Option<u64>,
    call: &ToolCall,
    call_index: usize,
) -> Result<ha_operators::subjects::s5_turn_verification::AdmittedToolExecution, String> {
    let canonical_ws_repo = std::fs::canonicalize(ws_root)
        .unwrap_or_else(|_| ws_root.to_path_buf())
        .display()
        .to_string();
    plan_tool_sandbox_execution_with_canonical_repo(
        ws_root,
        canonical_ws_repo,
        sandbox,
        shell_timeout_ms,
        call,
        call_index,
    )
}

pub fn plan_tool_sandbox_execution_with_canonical_repo(
    ws_root: &Path,
    canonical_ws_repo: String,
    sandbox: &ha_types::SandboxConfig,
    shell_timeout_ms: Option<u64>,
    call: &ToolCall,
    call_index: usize,
) -> Result<ha_operators::subjects::s5_turn_verification::AdmittedToolExecution, String> {
    use ha_operators::subjects::s5_turn_verification::{
        s5_tool_sandbox_plan, ToolSandboxContext, ToolSandboxRequest,
    };
    let ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
        ws_root,
        canonical_ws_repo,
        sandbox,
        shell_timeout_ms,
        call,
    );
    s5_tool_sandbox_plan().run(&ctx, ToolSandboxRequest { call_index })
}
