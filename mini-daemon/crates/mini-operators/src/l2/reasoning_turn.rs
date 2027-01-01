// @chip:circuit-pure
//! L2 reasoning-turn scenario circuit:
//! `context_plan` -> `model_route` -> `tool_dispatch` -> `settlement_checkpoint`.

use appsdk_chip_compiler::compile_chips;
use appsdk_table_engine::find_rule;
use mini_config::{
    ContextPressureBand, DeclarativeBundle, PermissionRow, RetryDecisionAction, TaskAction,
    TaskEvent, TaskStatus, ToolSchemaV2Spec, PERMISSION_MATRIX, TOOL_SCHEMA_V2_MANIFEST,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{
    cmp::{eq, ge, gt},
    logic::{and, not, or},
    mux::mux2,
};

use crate::l0::{
    eval_context_budget, fsm_reduce_step, guard_eval_step, perm_authorize_matrix,
    perm_check_host_safety, perm_check_special_gates, scope_check_boundary, BudgetPolicy,
    BudgetWire, FsmPolicy, GuardPolicy, GuardWire, PermissionPolicy, PermissionWire, ScopePolicy,
    ScopeWire, DEFAULT_BUDGET_POLICY, DEFAULT_GUARD_POLICY, DEFAULT_PERMISSION_POLICY,
    DEFAULT_SCOPE_POLICY, TASK_FSM_POLICY,
};

/// Cold policy for `ReasoningTurnChip`, constructible from const defaults or `&DeclarativeBundle`.
#[derive(Debug, Clone, Copy)]
pub struct ReasoningTurnPolicy {
    pub scope: ScopePolicy,
    pub permission: PermissionPolicy,
    pub budget: BudgetPolicy,
    pub guard: GuardPolicy,
    pub task_fsm: FsmPolicy<TaskStatus, TaskEvent, TaskAction>,
    pub tools: &'static [ToolSchemaV2Spec],
    pub permissions: &'static [PermissionRow],
    pub failover_attempt_threshold: u32,
}

pub const DEFAULT_REASONING_TURN_POLICY: ReasoningTurnPolicy = ReasoningTurnPolicy {
    scope: DEFAULT_SCOPE_POLICY,
    permission: DEFAULT_PERMISSION_POLICY,
    budget: DEFAULT_BUDGET_POLICY,
    guard: DEFAULT_GUARD_POLICY,
    task_fsm: TASK_FSM_POLICY,
    tools: TOOL_SCHEMA_V2_MANIFEST,
    permissions: PERMISSION_MATRIX,
    failover_attempt_threshold: 4,
};

impl ReasoningTurnPolicy {
    /// Derive hot-reloaded numeric thresholds from a live `DeclarativeBundle`.
    pub fn from_bundle(bundle: &DeclarativeBundle) -> Self {
        let mut policy = DEFAULT_REASONING_TURN_POLICY;
        policy.budget.compact_threshold_percent = bundle.reasoning_dag.compact_threshold_percent;
        policy.budget.max_output_tokens = bundle.reasoning_dag.max_output_tokens as u32;
        policy.budget.min_fitted_output_tokens =
            bundle.tunables.turn_loop.min_fitted_output_tokens as u32;
        policy.budget.safety_margin_tokens =
            bundle.tunables.turn_loop.output_cap_safety_margin_tokens as u32;
        policy.guard.observing_failure_threshold =
            bundle.tunables.plugin_host.observing_failure_threshold;
        policy.guard.observation_window_ms = bundle.tunables.plugin_host.observation_window_ms;
        policy.guard.poison_crash_threshold =
            bundle.tunables.storage_and_boot.poison_pill_crash_threshold;
        policy.guard.poison_retry_threshold =
            bundle.tunables.storage_and_boot.poison_pill_retry_threshold;
        policy.failover_attempt_threshold =
            (bundle.tunables.turn_loop.transient_retries_before_failover as u32).saturating_add(1);
        policy
    }
}

/// Selected backend route class for a reasoning turn step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelRouteTarget {
    PrimaryBackend,
    FallbackBackend,
    QuarantineStop,
}

/// Compact input request for `ReasoningTurnChip` (`<= 128` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReasoningTurnRequest<'a> {
    pub actor: &'a str,
    pub project_id: &'a str,
    pub channel: &'a str,
    pub requested_tool: &'a str,
    pub tool_payload: &'a str,
    pub context_window_tokens: u32,
    pub used_tokens: u32,
    pub now_ms: u64,
    pub last_fired_ms: u64,
    pub prev_prefix_bytes: u32,
    pub curr_prefix_bytes: u32,
    pub requested_output_tokens: u32,
    pub attempt: u32,
    pub dynamic_tail_only: bool,
    pub has_tool_call: bool,
    pub task_status: TaskStatus,
    pub task_event: TaskEvent,
}

const _: () = assert!(std::mem::size_of::<ReasoningTurnRequest<'_>>() <= 128);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReasoningTurnContextWire<'a> {
    pub req: ReasoningTurnRequest<'a>,
    pub usage_percent: u8,
    pub pressure_band: ContextPressureBand,
    pub rotate_checkpoint: bool,
    pub bp_prefix_pinned: bool,
    pub fitted_output_tokens: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReasoningTurnRouteWire<'a> {
    pub ctx: ReasoningTurnContextWire<'a>,
    pub route_target: ModelRouteTarget,
    pub retry_action: RetryDecisionAction,
    pub retry_delay_ms: u64,
    pub cooldown_ready: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReasoningTurnToolWire<'a> {
    pub route: ReasoningTurnRouteWire<'a>,
    pub tool_allowed: bool,
    pub tool_ends_turn: bool,
    pub plugin_route: &'static str,
}

/// Final deterministic settlement output for one reasoning turn step (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReasoningTurnOutcome {
    pub usage_percent: u8,
    pub pressure_band: ContextPressureBand,
    pub rotate_checkpoint: bool,
    pub bp_prefix_pinned: bool,
    pub fitted_output_tokens: u32,
    pub route_target: ModelRouteTarget,
    pub retry_action: RetryDecisionAction,
    pub retry_delay_ms: u64,
    pub tool_allowed: bool,
    pub tool_ends_turn: bool,
    pub plugin_route: &'static str,
    pub next_task_status: TaskStatus,
    pub next_task_action: TaskAction,
}

const _: () = assert!(std::mem::size_of::<ReasoningTurnOutcome>() <= 64);

fn rt_context_plan<'a>(
    policy: &ReasoningTurnPolicy,
    req: ReasoningTurnRequest<'a>,
) -> Result<ReasoningTurnContextWire<'a>, String> {
    let scope_wire = ScopeWire::new(req.actor, req.project_id, req.channel, false);
    scope_check_boundary(&policy.scope, scope_wire)?;
    let budget_in = BudgetWire::new(
        u64::from(req.context_window_tokens),
        u64::from(req.used_tokens),
        req.requested_output_tokens,
        req.prev_prefix_bytes,
        req.curr_prefix_bytes,
        req.dynamic_tail_only,
    );
    let budget_out = eval_context_budget(&policy.budget, budget_in)?;
    Ok(ReasoningTurnContextWire {
        req,
        usage_percent: budget_out.usage_percent,
        pressure_band: budget_out.pressure_band,
        rotate_checkpoint: budget_out.rotate_checkpoint,
        bp_prefix_pinned: budget_out.bp_prefix_pinned,
        fitted_output_tokens: budget_out.fitted_output_tokens,
    })
}

fn rt_model_route<'a>(
    policy: &ReasoningTurnPolicy,
    ctx: ReasoningTurnContextWire<'a>,
) -> Result<ReasoningTurnRouteWire<'a>, String> {
    let last_fired = gt(ctx.req.last_fired_ms, 0).then_some(ctx.req.last_fired_ms);
    let guard_in = GuardWire::new(
        ctx.req.now_ms,
        ctx.req.now_ms,
        last_fired,
        ctx.req.attempt.max(1),
        0,
        false,
    );
    let guard_out = guard_eval_step(&policy.guard, guard_in)?;
    let is_quarantine = eq(guard_out.retry_action, RetryDecisionAction::QuarantineTask);
    let is_failover = or(
        eq(guard_out.retry_action, RetryDecisionAction::FailoverBackend),
        ge(ctx.req.attempt, policy.failover_attempt_threshold),
    );
    let route_target = mux2(
        is_quarantine,
        ModelRouteTarget::QuarantineStop,
        mux2(
            is_failover,
            ModelRouteTarget::FallbackBackend,
            ModelRouteTarget::PrimaryBackend,
        ),
    );
    Ok(ReasoningTurnRouteWire {
        ctx,
        route_target,
        retry_action: guard_out.retry_action,
        retry_delay_ms: guard_out.retry_delay_ms,
        cooldown_ready: guard_out.cooldown_ready,
    })
}

fn rt_tool_dispatch<'a>(
    policy: &ReasoningTurnPolicy,
    route: ReasoningTurnRouteWire<'a>,
) -> Result<ReasoningTurnToolWire<'a>, String> {
    let req = route.ctx.req;
    let check_needed = req.has_tool_call;
    let tool_opt = find_rule(policy.tools, |t| eq(t.name, req.requested_tool.trim()))
        .map_err(str::to_string)?;
    let safety_res = mux2(
        check_needed,
        perm_check_host_safety(&policy.permission, req.tool_payload).is_ok(),
        true,
    );
    let perm_wire = PermissionWire::new(req.actor, req.channel, req.requested_tool, false, false);
    let perm_allowed = or(
        not(check_needed),
        and(
            safety_res,
            perm_check_special_gates(&policy.permission, perm_wire)
                .and_then(|w| perm_authorize_matrix(&policy.permission, w))
                .is_ok(),
        ),
    );
    let tool_allowed = or(
        not(check_needed),
        and(tool_opt.is_some(), perm_allowed),
    );
    let tool_ends_turn = and(check_needed, tool_opt.is_some_and(|t| t.ends_turn));
    let plugin_route = tool_opt.map(|t| t.plugin_route).unwrap_or("none");
    Ok(ReasoningTurnToolWire {
        route,
        tool_allowed,
        tool_ends_turn,
        plugin_route,
    })
}

fn rt_settlement_checkpoint(
    policy: &ReasoningTurnPolicy,
    tool_wire: ReasoningTurnToolWire<'_>,
) -> Result<ReasoningTurnOutcome, String> {
    let req = tool_wire.route.ctx.req;
    let fsm_out = fsm_reduce_step(&policy.task_fsm, req.actor, req.task_status, req.task_event)?;
    let rotate_checkpoint = or(
        tool_wire.route.ctx.rotate_checkpoint,
        eq(fsm_out.action, TaskAction::CommitCheckpoint),
    );
    Ok(ReasoningTurnOutcome {
        usage_percent: tool_wire.route.ctx.usage_percent,
        pressure_band: tool_wire.route.ctx.pressure_band,
        rotate_checkpoint,
        bp_prefix_pinned: tool_wire.route.ctx.bp_prefix_pinned,
        fitted_output_tokens: tool_wire.route.ctx.fitted_output_tokens,
        route_target: tool_wire.route.route_target,
        retry_action: tool_wire.route.retry_action,
        retry_delay_ms: tool_wire.route.retry_delay_ms,
        tool_allowed: tool_wire.tool_allowed,
        tool_ends_turn: tool_wire.tool_ends_turn,
        plugin_route: tool_wire.plugin_route,
        next_task_status: fsm_out.to,
        next_task_action: fsm_out.action,
    })
}

/// Compiled L2 reasoning-turn scenario circuit (`ReasoningTurnChip`).
#[compile_chips(typed)]
pub fn reasoning_turn_chip<'a>(
) -> impl CompositeChip<ReasoningTurnPolicy, ReasoningTurnRequest<'a>, ReasoningTurnOutcome> {
    StaticChain::bind_chips(
        "ReasoningTurnChip",
        "reasoning_turn_request",
        "reasoning_turn_outcome",
        [
            Chip::new(
                "PlanTurnContext",
                "reasoning_turn_request",
                "planned_turn_context",
                Effect::Pure,
                rt_context_plan,
            ),
            Chip::new(
                "RouteTurnModel",
                "planned_turn_context",
                "routed_turn_model",
                Effect::Pure,
                rt_model_route,
            ),
            Chip::new(
                "DispatchTurnTool",
                "routed_turn_model",
                "dispatched_turn_tool",
                Effect::Pure,
                rt_tool_dispatch,
            ),
            Chip::new(
                "SettleTurnCheckpoint",
                "dispatched_turn_tool",
                "reasoning_turn_outcome",
                Effect::Pure,
                rt_settlement_checkpoint,
            ),
        ],
    )
}
