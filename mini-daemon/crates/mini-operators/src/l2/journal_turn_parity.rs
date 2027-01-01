// @chip:circuit-pure
//! Wave 2 parity circuits for journal event folding, provider failover routing,
//! and multi-turn loop step control.

use appsdk_chip_compiler::compile_chips;
use appsdk_table_engine::find_rule;
use mini_config::{
    ContextPressureBand, RetryDecisionAction, TaskJournalEventRule, TaskStage, TaskStatus,
    TASK_JOURNAL_EVENT_TABLE,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{
    cmp::{eq, ge},
    flag_lut::{decide_flag_row, FlagRow, FlagRowPolicy, Tagged, ANY, IS, NOT},
    logic::{and, not, or},
    mux::{mux2, require},
    timer::CircuitState,
};

use crate::l0::{eval_context_budget, guard_eval_step, BudgetWire, GuardWire};
use crate::l2::{ReasoningTurnPolicy, DEFAULT_REASONING_TURN_POLICY};

// ---------------------------------------------------------------------------
// 1. JournalFoldChip (`TASK_JOURNAL_EVENT_TABLE` -> status/stage/lease/checkpoint)
// ---------------------------------------------------------------------------

/// Cold policy for `JournalFoldChip`.
#[derive(Debug, Clone, Copy)]
pub struct JournalFoldPolicy {
    pub rules: &'static [TaskJournalEventRule],
    pub preserve_terminal_status: bool,
}

pub const DEFAULT_JOURNAL_FOLD_POLICY: JournalFoldPolicy = JournalFoldPolicy {
    rules: TASK_JOURNAL_EVENT_TABLE,
    preserve_terminal_status: true,
};

/// Input wire for folding one `journal.jsonl` event onto a task state (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JournalFoldRequest<'a> {
    pub event_kind: &'a str,
    pub current_status: TaskStatus,
    pub current_stage: TaskStage,
    pub current_epoch: u64,
}

const _: () = assert!(std::mem::size_of::<JournalFoldRequest<'_>>() <= 64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JournalFoldRuleWire<'a> {
    pub req: JournalFoldRequest<'a>,
    pub matched_rule: Option<&'static TaskJournalEventRule>,
}

/// Output verdict emitted by `JournalFoldChip` (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JournalFoldOutcome {
    pub next_status: TaskStatus,
    pub next_stage: TaskStage,
    pub next_epoch: u64,
    pub lease_bumped: bool,
    pub updates_checkpoint: bool,
    pub known_event: bool,
}

const _: () = assert!(std::mem::size_of::<JournalFoldOutcome>() <= 64);

fn is_terminal_task_status(status: TaskStatus) -> bool {
    or(
        eq(status, TaskStatus::Succeeded),
        or(eq(status, TaskStatus::Stopped), eq(status, TaskStatus::Failed)),
    )
}

fn jfold_lookup_rule<'a>(
    policy: &JournalFoldPolicy,
    req: JournalFoldRequest<'a>,
) -> Result<JournalFoldRuleWire<'a>, String> {
    let trimmed = req.event_kind.trim();
    require(not(trimmed.is_empty()), "JOURNAL_EVENT_KIND_EMPTY").map_err(str::to_string)?;
    let matched_rule = find_rule(policy.rules, |row| eq(row.kind, trimmed))
        .map_err(str::to_string)?;
    Ok(JournalFoldRuleWire { req, matched_rule })
}

fn jfold_apply_projection(
    policy: &JournalFoldPolicy,
    wire: JournalFoldRuleWire<'_>,
) -> Result<JournalFoldOutcome, String> {
    let req = wire.req;
    let is_unlock_stopped = and(
        eq(req.current_status, TaskStatus::Stopped),
        wire.matched_rule.is_some_and(|r| {
            or(eq(r.kind, "task.resumed"), eq(r.kind, "task.queued"))
        }),
    );
    let is_reopen = or(
        wire.matched_rule
            .is_some_and(|r| eq(r.kind, "task.reopened")),
        is_unlock_stopped,
    );
    let lock_terminal = and(
        policy.preserve_terminal_status,
        and(is_terminal_task_status(req.current_status), not(is_reopen)),
    );
    let candidate_status = wire
        .matched_rule
        .and_then(|r| r.target_status)
        .unwrap_or(req.current_status);
    let candidate_stage = wire
        .matched_rule
        .and_then(|r| r.target_stage)
        .unwrap_or(req.current_stage);
    let lease_bumped = wire.matched_rule.is_some_and(|r| r.lease_bump);
    let updates_checkpoint = wire.matched_rule.is_some_and(|r| r.updates_checkpoint);
    let next_epoch = mux2(
        lease_bumped,
        req.current_epoch.saturating_add(1),
        req.current_epoch,
    );
    Ok(JournalFoldOutcome {
        next_status: mux2(lock_terminal, req.current_status, candidate_status),
        next_stage: mux2(lock_terminal, req.current_stage, candidate_stage),
        next_epoch,
        lease_bumped,
        updates_checkpoint,
        known_event: wire.matched_rule.is_some(),
    })
}

/// Compiled L2 journal event fold circuit (`JournalFoldChip`).
#[compile_chips(typed)]
pub fn journal_fold_chip<'a>(
) -> impl CompositeChip<JournalFoldPolicy, JournalFoldRequest<'a>, JournalFoldOutcome> {
    StaticChain::bind_chips(
        "JournalFoldChip",
        "journal_fold_request",
        "journal_fold_outcome",
        [
            Chip::new(
                "LookupJournalEventRule",
                "journal_fold_request",
                "matched_journal_rule",
                Effect::Pure,
                jfold_lookup_rule,
            ),
            Chip::new(
                "ApplyJournalProjection",
                "matched_journal_rule",
                "journal_fold_outcome",
                Effect::Pure,
                jfold_apply_projection,
            ),
        ],
    )
}

/// Direct pure helper folding a `journal.jsonl` event kind onto `(TaskStatus, TaskStage, owner_epoch)`.
pub fn fold_journal_event_to_status(
    policy: &JournalFoldPolicy,
    event_kind: &str,
    current_status: TaskStatus,
    current_stage: TaskStage,
    current_epoch: u64,
) -> Result<JournalFoldOutcome, String> {
    journal_fold_chip().run(
        policy,
        JournalFoldRequest {
            event_kind,
            current_status,
            current_stage,
            current_epoch,
        },
    )
}

// ---------------------------------------------------------------------------
// 2. ProviderRouteChip (primary + ordered fallback_providers + breaker)
// ---------------------------------------------------------------------------

/// One candidate slot in a provider failover chain (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCandidate<'a> {
    pub provider_id: &'a str,
    pub model: &'a str,
    pub enabled: bool,
    pub breaker_phase: CircuitState,
    pub failure_streak: u8,
}

const _: () = assert!(std::mem::size_of::<ProviderCandidate<'_>>() <= 64);

/// Cold policy governing provider failover selection and breaker threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderRoutePolicy {
    pub max_failure_streak: u8,
    pub allow_half_open_probe: bool,
    pub allow_fallback: bool,
}

pub const DEFAULT_PROVIDER_ROUTE_POLICY: ProviderRoutePolicy = ProviderRoutePolicy {
    max_failure_streak: 3,
    allow_half_open_probe: true,
    allow_fallback: true,
};

/// Input wire carrying primary + ordered fallback provider pool.
#[derive(Debug, Clone, Copy)]
pub struct ProviderRouteRequest<'a> {
    pub candidates: &'a [ProviderCandidate<'a>],
    pub preferred_index: usize,
    pub attempt: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct ProviderRouteScannedWire<'a> {
    pub req: ProviderRouteRequest<'a>,
    pub selected: Option<(usize, ProviderCandidate<'a>)>,
}

/// Selected provider decision emitted by `ProviderRouteChip` (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderRouteOutcome<'a> {
    pub provider_id: &'a str,
    pub model: &'a str,
    pub selected_index: usize,
    pub is_fallback: bool,
    pub remaining_healthy: usize,
}

const _: () = assert!(std::mem::size_of::<ProviderRouteOutcome<'_>>() <= 64);

fn candidate_is_routable(policy: &ProviderRoutePolicy, cand: &ProviderCandidate<'_>) -> bool {
    let phase_ok = or(
        eq(cand.breaker_phase, CircuitState::Closed),
        and(
            policy.allow_half_open_probe,
            eq(cand.breaker_phase, CircuitState::HalfOpen),
        ),
    );
    let streak_ok = not(ge(cand.failure_streak, policy.max_failure_streak));
    let non_empty_id = not(cand.provider_id.trim().is_empty());
    and(non_empty_id, and(cand.enabled, and(phase_ok, streak_ok)))
}

fn prov_select_candidate<'a>(
    policy: &ProviderRoutePolicy,
    req: ProviderRouteRequest<'a>,
) -> Result<ProviderRouteScannedWire<'a>, String> {
    let preferred_ok = req
        .candidates
        .get(req.preferred_index)
        .filter(|c| candidate_is_routable(policy, c))
        .copied()
        .map(|c| (req.preferred_index, c));
    let fallback_ok = policy
        .allow_fallback
        .then(|| {
            req.candidates
                .iter()
                .enumerate()
                .find(|(idx, c)| and(*idx != req.preferred_index, candidate_is_routable(policy, c)))
                .map(|(idx, c)| (idx, *c))
        })
        .flatten();
    let selected = preferred_ok.or(fallback_ok);
    Ok(ProviderRouteScannedWire { req, selected })
}

fn prov_finalize_route<'a>(
    policy: &ProviderRoutePolicy,
    wire: ProviderRouteScannedWire<'a>,
) -> Result<ProviderRouteOutcome<'a>, String> {
    let (selected_index, cand) = wire
        .selected
        .ok_or_else(|| "PROVIDER_POOL_EXHAUSTED".to_string())?;
    let remaining_healthy = wire
        .req
        .candidates
        .iter()
        .filter(|c| candidate_is_routable(policy, c))
        .count();
    Ok(ProviderRouteOutcome {
        provider_id: cand.provider_id,
        model: cand.model,
        selected_index,
        is_fallback: selected_index != wire.req.preferred_index,
        remaining_healthy,
    })
}

/// Compiled L2 provider failover routing circuit (`ProviderRouteChip`).
#[compile_chips(typed)]
pub fn provider_route_chip<'a>(
) -> impl CompositeChip<ProviderRoutePolicy, ProviderRouteRequest<'a>, ProviderRouteOutcome<'a>> {
    StaticChain::bind_chips(
        "ProviderRouteChip",
        "provider_route_request",
        "provider_route_outcome",
        [
            Chip::new(
                "FilterHealthyProviders",
                "provider_route_request",
                "filtered_provider_pool",
                Effect::Pure,
                prov_select_candidate,
            ),
            Chip::new(
                "SelectProviderRoute",
                "filtered_provider_pool",
                "provider_route_outcome",
                Effect::Pure,
                prov_finalize_route,
            ),
        ],
    )
}

/// Convenience helper for selecting a healthy provider/model or returning `PROVIDER_POOL_EXHAUSTED`.
pub fn select_provider_route<'a>(
    policy: &ProviderRoutePolicy,
    candidates: &'a [ProviderCandidate<'a>],
    preferred_index: usize,
    attempt: u32,
) -> Result<ProviderRouteOutcome<'a>, String> {
    provider_route_chip().run(
        policy,
        ProviderRouteRequest {
            candidates,
            preferred_index,
            attempt,
        },
    )
}

// ---------------------------------------------------------------------------
// 3. TurnLoopStepChip (multi-turn control word driven by FlagRow + Budget + Guard)
// ---------------------------------------------------------------------------

/// Multi-turn loop control word emitted by `TurnLoopStepChip`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TurnLoopAction {
    CallModel,
    ExecuteTools,
    CompactCheckpoint,
    AwaitHuman,
    CompleteTurn,
    YieldRetry,
    AbortStopped,
}

/// Fact vector: `[stop_requested, quarantine_retry, transient_retry, rotate_checkpoint, ask_user, turn_ended, has_tool_calls]`.
// @table:decisions id=mini_operators.turn_loop_step_flags hit=unique object=Turn
pub const TURN_LOOP_STEP_FLAGS: &[FlagRow<TurnLoopAction, 7>] = &[
    FlagRow { when: [IS, ANY, ANY, ANY, ANY, ANY, ANY], out: TurnLoopAction::AbortStopped },
    FlagRow { when: [NOT, IS, ANY, ANY, ANY, ANY, ANY], out: TurnLoopAction::AbortStopped },
    FlagRow { when: [NOT, NOT, IS, ANY, ANY, ANY, ANY], out: TurnLoopAction::YieldRetry },
    FlagRow { when: [NOT, NOT, NOT, IS, ANY, ANY, ANY], out: TurnLoopAction::CompactCheckpoint },
    FlagRow { when: [NOT, NOT, NOT, NOT, IS, ANY, ANY], out: TurnLoopAction::AwaitHuman },
    FlagRow { when: [NOT, NOT, NOT, NOT, NOT, IS, ANY], out: TurnLoopAction::CompleteTurn },
    FlagRow { when: [NOT, NOT, NOT, NOT, NOT, NOT, IS], out: TurnLoopAction::ExecuteTools },
    FlagRow { when: [NOT, NOT, NOT, NOT, NOT, NOT, NOT], out: TurnLoopAction::CallModel },
];

/// Compact input request for `TurnLoopStepChip` (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnLoopStepRequest {
    pub context_window_tokens: u32,
    pub used_tokens: u32,
    pub requested_output_tokens: u32,
    pub prev_prefix_bytes: u32,
    pub curr_prefix_bytes: u32,
    pub attempt: u32,
    pub transient_error: bool,
    pub dynamic_tail_only: bool,
    pub stop_requested: bool,
    pub ask_user_called: bool,
    pub turn_end_called: bool,
    pub has_pending_tool_calls: bool,
}

const _: () = assert!(std::mem::size_of::<TurnLoopStepRequest>() <= 64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnLoopMeasuredWire {
    pub req: TurnLoopStepRequest,
    pub usage_percent: u8,
    pub pressure_band: ContextPressureBand,
    pub rotate_checkpoint: bool,
    pub bp_prefix_pinned: bool,
    pub fitted_output_tokens: u32,
    pub retry_action: RetryDecisionAction,
    pub retry_delay_ms: u64,
}

/// Output control word & telemetry emitted by `TurnLoopStepChip` (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnLoopStepOutcome {
    pub action: TurnLoopAction,
    pub usage_percent: u8,
    pub pressure_band: ContextPressureBand,
    pub rotate_checkpoint: bool,
    pub bp_prefix_pinned: bool,
    pub fitted_output_tokens: u32,
    pub retry_action: RetryDecisionAction,
    pub retry_delay_ms: u64,
}

const _: () = assert!(std::mem::size_of::<TurnLoopStepOutcome>() <= 64);

fn tloop_measure_budget_guard(
    policy: &ReasoningTurnPolicy,
    req: TurnLoopStepRequest,
) -> Result<TurnLoopMeasuredWire, String> {
    let budget_in = BudgetWire::new(
        u64::from(req.context_window_tokens),
        u64::from(req.used_tokens),
        req.requested_output_tokens,
        req.prev_prefix_bytes,
        req.curr_prefix_bytes,
        req.dynamic_tail_only,
    );
    let budget_out = eval_context_budget(&policy.budget, budget_in)?;
    let guard_in = GuardWire::new(0, 0, None, req.attempt.max(1), 0, false);
    let guard_out = guard_eval_step(&policy.guard, guard_in)?;
    Ok(TurnLoopMeasuredWire {
        req,
        usage_percent: budget_out.usage_percent,
        pressure_band: budget_out.pressure_band,
        rotate_checkpoint: budget_out.rotate_checkpoint,
        bp_prefix_pinned: budget_out.bp_prefix_pinned,
        fitted_output_tokens: budget_out.fitted_output_tokens,
        retry_action: guard_out.retry_action,
        retry_delay_ms: guard_out.retry_delay_ms,
    })
}

fn tloop_select_control_word(
    _policy: &ReasoningTurnPolicy,
    wire: TurnLoopMeasuredWire,
) -> Result<TurnLoopStepOutcome, String> {
    let quarantine_retry = and(
        wire.req.transient_error,
        eq(wire.retry_action, RetryDecisionAction::QuarantineTask),
    );
    let transient_retry = and(wire.req.transient_error, not(quarantine_retry));
    let action = decide_flag_row(
        &FlagRowPolicy {
            rules: TURN_LOOP_STEP_FLAGS,
        },
        Tagged {
            value: [
                wire.req.stop_requested,
                quarantine_retry,
                transient_retry,
                wire.rotate_checkpoint,
                wire.req.ask_user_called,
                wire.req.turn_end_called,
                wire.req.has_pending_tool_calls,
            ],
            payload: (),
        },
    )?
    .value;
    Ok(TurnLoopStepOutcome {
        action,
        usage_percent: wire.usage_percent,
        pressure_band: wire.pressure_band,
        rotate_checkpoint: wire.rotate_checkpoint,
        bp_prefix_pinned: wire.bp_prefix_pinned,
        fitted_output_tokens: wire.fitted_output_tokens,
        retry_action: wire.retry_action,
        retry_delay_ms: wire.retry_delay_ms,
    })
}

/// Compiled L2 multi-turn loop step circuit (`TurnLoopStepChip`).
#[compile_chips(typed)]
pub fn turn_loop_step_chip(
) -> impl CompositeChip<ReasoningTurnPolicy, TurnLoopStepRequest, TurnLoopStepOutcome> {
    StaticChain::bind_chips(
        "TurnLoopStepChip",
        "turn_loop_step_request",
        "turn_loop_step_outcome",
        [
            Chip::new(
                "MeasureTurnBudgetGuard",
                "turn_loop_step_request",
                "measured_turn_loop_step",
                Effect::Pure,
                tloop_measure_budget_guard,
            ),
            Chip::new(
                "SelectTurnLoopAction",
                "measured_turn_loop_step",
                "turn_loop_step_outcome",
                Effect::Pure,
                tloop_select_control_word,
            ),
        ],
    )
}

/// Default policy alias re-exported for `TurnLoopStepChip` callers.
pub const DEFAULT_TURN_LOOP_STEP_POLICY: ReasoningTurnPolicy = DEFAULT_REASONING_TURN_POLICY;
