// @chip:circuit-pure
//! L1 turn-step composite sub-circuit: `context_budget` -> `guard_circuit` -> `tool_mask_resolve`.

use appsdk_chip_compiler::compile_chips;
use appsdk_table_engine::find_rule;
use mini_config::{
    ContextPressureBand, PermissionRow, RetryDecisionAction, ToolSchemaV2Spec, PERMISSION_MATRIX,
    TOOL_SCHEMA_V2_MANIFEST,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{
    cmp::{eq, gt},
    logic::{and, not},
    mux::mux2,
};

use crate::l0::{
    eval_context_budget, guard_eval_step, BudgetPolicy, BudgetWire, GuardPolicy, GuardWire,
    DEFAULT_BUDGET_POLICY, DEFAULT_GUARD_POLICY,
};

/// Cold policy bundle injected into `TurnStepSubChip`.
#[derive(Debug, Clone, Copy)]
pub struct TurnStepPolicy {
    pub budget: BudgetPolicy,
    pub guard: GuardPolicy,
    pub tools: &'static [ToolSchemaV2Spec],
    pub permissions: &'static [PermissionRow],
}

pub const DEFAULT_TURN_STEP_POLICY: TurnStepPolicy = TurnStepPolicy {
    budget: DEFAULT_BUDGET_POLICY,
    guard: DEFAULT_GUARD_POLICY,
    tools: TOOL_SCHEMA_V2_MANIFEST,
    permissions: PERMISSION_MATRIX,
};

/// Compact request wire for `TurnStepSubChip` (`<= 128` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnStepRequest<'a> {
    pub actor_role: &'a str,
    pub channel: &'a str,
    pub requested_tool: &'a str,
    pub context_window_tokens: u32,
    pub used_tokens: u32,
    pub requested_output_tokens: u32,
    pub prev_prefix_bytes: u32,
    pub curr_prefix_bytes: u32,
    pub dynamic_tail_only: bool,
    pub now_ms: u64,
    pub last_fired_ms: u64,
    pub attempt: u32,
    pub consecutive_failures: u32,
    pub in_observation: bool,
}

const _: () = assert!(std::mem::size_of::<TurnStepRequest<'_>>() <= 128);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnStepBudgetWire<'a> {
    pub req: TurnStepRequest<'a>,
    pub budget: BudgetWire,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnStepGuardWire<'a> {
    pub budgeted: TurnStepBudgetWire<'a>,
    pub guard: GuardWire,
}

/// Compact outcome produced by `TurnStepSubChip` (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnStepOutcome {
    pub usage_percent: u8,
    pub pressure_band: ContextPressureBand,
    pub rotate_checkpoint: bool,
    pub bp_prefix_pinned: bool,
    pub fitted_output_tokens: u32,
    pub retry_action: RetryDecisionAction,
    pub retry_delay_ms: u64,
    pub cooldown_ready: bool,
    pub should_rollback: bool,
    pub tool_allowed: bool,
    pub tool_ends_turn: bool,
    pub plugin_route: &'static str,
}

const _: () = assert!(std::mem::size_of::<TurnStepOutcome>() <= 64);

fn turn_step_budget<'a>(
    policy: &TurnStepPolicy,
    req: TurnStepRequest<'a>,
) -> Result<TurnStepBudgetWire<'a>, String> {
    let budget_in = BudgetWire::new(
        u64::from(req.context_window_tokens),
        u64::from(req.used_tokens),
        req.requested_output_tokens,
        req.prev_prefix_bytes,
        req.curr_prefix_bytes,
        req.dynamic_tail_only,
    );
    let budget = eval_context_budget(&policy.budget, budget_in)?;
    Ok(TurnStepBudgetWire { req, budget })
}

fn turn_step_guard<'a>(
    policy: &TurnStepPolicy,
    budgeted: TurnStepBudgetWire<'a>,
) -> Result<TurnStepGuardWire<'a>, String> {
    let last_fired = gt(budgeted.req.last_fired_ms, 0).then_some(budgeted.req.last_fired_ms);
    let guard_in = GuardWire::new(
        budgeted.req.now_ms,
        budgeted.req.now_ms,
        last_fired,
        budgeted.req.attempt.max(1),
        budgeted.req.consecutive_failures,
        budgeted.req.in_observation,
    );
    let guard = guard_eval_step(&policy.guard, guard_in)?;
    Ok(TurnStepGuardWire { budgeted, guard })
}

fn turn_step_resolve_tool_mask(
    policy: &TurnStepPolicy,
    guarded: TurnStepGuardWire<'_>,
) -> Result<TurnStepOutcome, String> {
    let req = guarded.budgeted.req;
    let tool_opt = find_rule(policy.tools, |t| eq(t.name, req.requested_tool.trim()))
        .map_err(str::to_string)?;
    let perm_opt = find_rule(policy.permissions, |p| {
        and(
            eq(p.actor, req.actor_role.trim()),
            and(
                eq(p.channel, req.channel.trim()),
                eq(p.target, req.requested_tool.trim()),
            ),
        )
    })
    .map_err(str::to_string)?;

    let tool_exists = tool_opt.is_some();
    let explicit_deny = perm_opt.is_some_and(|p| eq(p.effect, "deny"));
    let tool_allowed = and(tool_exists, not(explicit_deny));
    let tool_ends_turn = tool_opt.is_some_and(|t| t.ends_turn);
    let plugin_route = tool_opt.map(|t| t.plugin_route).unwrap_or("unrouted");

    Ok(TurnStepOutcome {
        usage_percent: guarded.budgeted.budget.usage_percent,
        pressure_band: guarded.budgeted.budget.pressure_band,
        rotate_checkpoint: guarded.budgeted.budget.rotate_checkpoint,
        bp_prefix_pinned: guarded.budgeted.budget.bp_prefix_pinned,
        fitted_output_tokens: guarded.budgeted.budget.fitted_output_tokens,
        retry_action: guarded.guard.retry_action,
        retry_delay_ms: guarded.guard.retry_delay_ms,
        cooldown_ready: guarded.guard.cooldown_ready,
        should_rollback: guarded.guard.should_rollback,
        tool_allowed: mux2(tool_allowed, true, false),
        tool_ends_turn,
        plugin_route,
    })
}

/// Compiled L1 turn-step sub-circuit (`TurnStepSubChip`).
#[compile_chips(typed)]
pub fn turn_step_sub_chip<'a>(
) -> impl CompositeChip<TurnStepPolicy, TurnStepRequest<'a>, TurnStepOutcome> {
    StaticChain::bind_chips(
        "TurnStepSubChip",
        "turn_step_request",
        "turn_step_outcome",
        [
            Chip::new(
                "EvalContextBudget",
                "turn_step_request",
                "budgeted_turn_step",
                Effect::Pure,
                turn_step_budget,
            ),
            Chip::new(
                "EvalGuardCircuit",
                "budgeted_turn_step",
                "guarded_turn_step",
                Effect::Pure,
                turn_step_guard,
            ),
            Chip::new(
                "ResolveToolMask",
                "guarded_turn_step",
                "turn_step_outcome",
                Effect::Pure,
                turn_step_resolve_tool_mask,
            ),
        ],
    )
}
