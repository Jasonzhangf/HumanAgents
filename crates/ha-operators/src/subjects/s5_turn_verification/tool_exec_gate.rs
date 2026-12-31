// @chip:circuit-pure
use ha_types::chip_chain::{Chain3, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use super::*;
use pipeline_runtime::operators::{logic, mux};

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
    // without overriding `SandboxMode` (Turbo itself is the explicit dangerously-bypass mode).
    let honor_unrestricted = logic::and(
        policy.honor_unrestricted_workspace_prompt_exempt,
        resolve_effective_role_sandbox_unrestricted_for_project(
            req.role,
            req.project_id.as_ref().map(ProjectScopeId::as_str),
            &req.policy_overrides,
        ),
    );
    effective_sandbox.workspace_path_prompt_exempt = logic::or(
        effective_sandbox.workspace_path_prompt_exempt,
        honor_unrestricted,
    );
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
    let decisions = authorize_turn_tool_calls(&ctx.tool_calls, &ctx.tool_policy, &ctx.write_scope);
    let mut authorized_calls = Vec::with_capacity(decisions.len());
    let mut denied_results = Vec::new();
    for (idx, decision) in decisions {
        let TurnToolAuthDecision::Denied(tr) = decision else {
            let TurnToolAuthDecision::Allowed(call) = decision else {
                continue;
            };
            authorized_calls.push((idx, call));
            continue;
        };
        denied_results.push((idx, tr));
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
    let force_sequential = logic::and(
        policy.force_sequential_execution,
        logic::not(filtered.authorized_calls.is_empty()),
    );
    let mode = mux::mux2(
        force_sequential,
        ha_types::ToolBatchExecutionMode::Sequential,
        planned_mode,
    );
    Ok(AdmittedToolBatch::mint(
        __mint_seal(),
        AdmittedToolBatchInput {
            turn_step: filtered.turn_step,
            effective_sandbox: filtered.effective_sandbox,
            mode,
            authorized_calls: filtered.authorized_calls,
            denied_results: filtered.denied_results,
        },
    ))
}

pub const CHIP_CHAIN_S5_TOOL_EXEC_GATE: ChipChainSpec<3> = ChipChainSpec::new(
    "S5ToolExecGate",
    "tool_exec_gate_request",
    "admitted_tool_batch",
    [
        ChipStepSpec::new("AssembleEffectiveSandbox", "tool_exec_gate_request", "assembled_sandbox_context", Effect::Pure),
        ChipStepSpec::new("FilterAuthorizedToolCalls", "assembled_sandbox_context", "filtered_tool_calls", Effect::Pure),
        ChipStepSpec::new("PlanToolBatchExecution", "filtered_tool_calls", "admitted_tool_batch", Effect::Pure),
    ],
);

/// Compile-time wired S5 tool execution gate chip (`S5ToolExecGate`).

pub fn s5_tool_exec_gate(
) -> impl CompositeChip<S5ToolExecGatePolicyTable, ToolExecGateRequest, AdmittedToolBatch> {
    Chain3::new(
        &CHIP_CHAIN_S5_TOOL_EXEC_GATE,
        assemble_effective_sandbox,
        filter_authorized_tool_calls,
        plan_tool_batch_execution_step,
    )
}
