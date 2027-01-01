// @chip:circuit-pure
//! L0 retry backoff, error-storm breaker, cooldown, and observation-window guard chip.
//!
//! Uses `pipeline_runtime::operators::{timer, ring_dedup, arith, cmp, logic, mux}`.

use mini_config::{RetryDecisionAction, TRANSIENT_RETRY_BACKOFF};
use pipeline_runtime::operators::{
    arith::{clamp_u32, streak_step},
    cmp::{ge, gt},
    logic::{and, not, or},
    mux::mux2,
    ring_dedup::watermark_hysteresis_gate,
    timer::{
        circuit_breaker_step, cooldown_gate, deadline_remaining_ms, retry_backoff_fold,
        time_window, CircuitBreakerConfig, CircuitBreakerEvent, CircuitBreakerOut,
        CircuitBreakerState, CircuitState, RetryBackoffOut, RetryBackoffRow,
    },
};

/// Cold policy governing retry backoff, breaker thresholds, cooldown, and observation window.
#[derive(Debug, Clone, Copy)]
pub struct GuardPolicy {
    pub retry_rows: &'static [RetryBackoffRow<RetryDecisionAction>],
    pub breaker_cfg: CircuitBreakerConfig,
    pub cooldown_ms: u64,
    pub observation_window_ms: u64,
    pub observing_failure_threshold: u32,
    pub startup_storm_threshold: u32,
    pub poison_crash_threshold: u32,
    pub poison_retry_threshold: u32,
}

pub const DEFAULT_GUARD_POLICY: GuardPolicy = GuardPolicy {
    retry_rows: TRANSIENT_RETRY_BACKOFF,
    breaker_cfg: CircuitBreakerConfig {
        failure_threshold: 3,
        success_threshold: 2,
        open_timeout_ms: 30_000,
    },
    cooldown_ms: 5_000,
    observation_window_ms: 300_000,
    observing_failure_threshold: 3,
    startup_storm_threshold: 3,
    poison_crash_threshold: 3,
    poison_retry_threshold: 10,
};

/// Compact `Copy` wire for single-step guard evaluation (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardWire {
    pub now_ms: u64,
    pub anchor_ms: u64,
    pub last_fired_ms: Option<u64>,
    pub attempt: u32,
    pub consecutive_failures: u32,
    pub in_observation: bool,
    pub should_rollback: bool,
    pub cooldown_ready: bool,
    pub window_expired: bool,
    pub retry_action: RetryDecisionAction,
    pub retry_delay_ms: u64,
}

const _: () = assert!(std::mem::size_of::<GuardWire>() <= 64);

impl GuardWire {
    pub const fn new(
        now_ms: u64,
        anchor_ms: u64,
        last_fired_ms: Option<u64>,
        attempt: u32,
        consecutive_failures: u32,
        in_observation: bool,
    ) -> Self {
        Self {
            now_ms,
            anchor_ms,
            last_fired_ms,
            attempt,
            consecutive_failures,
            in_observation,
            should_rollback: false,
            cooldown_ready: false,
            window_expired: false,
            retry_action: RetryDecisionAction::RetrySameBackend,
            retry_delay_ms: 0,
        }
    }
}

/// Evaluate retry backoff via `timer::retry_backoff_fold`.
pub fn guard_eval_retry(
    policy: &GuardPolicy,
    attempt: u32,
) -> Result<RetryBackoffOut<RetryDecisionAction>, &'static str> {
    let clamped = clamp_u32(attempt.max(1), 1, u32::MAX);
    retry_backoff_fold(policy.retry_rows, clamped)
}

/// Single-step pure circuit-breaker transition.
pub fn guard_step_breaker(
    policy: &GuardPolicy,
    state: CircuitBreakerState,
    event: CircuitBreakerEvent,
    now_ms: u64,
) -> CircuitBreakerOut {
    circuit_breaker_step(state, policy.breaker_cfg, event, now_ms)
}

/// Evaluate cooldown + observation-window rollback trigger + retry backoff in one pure step.
pub fn guard_eval_step(policy: &GuardPolicy, mut wire: GuardWire) -> Result<GuardWire, String> {
    let win = time_window(wire.now_ms, wire.anchor_ms, policy.observation_window_ms, false);
    let cooldown_ready = cooldown_gate(wire.now_ms, wire.last_fired_ms, policy.cooldown_ms);
    let hit_fail_threshold = ge(wire.consecutive_failures, policy.observing_failure_threshold);
    let rollback_now = and(wire.in_observation, hit_fail_threshold);
    let retry_out = guard_eval_retry(policy, wire.attempt).map_err(str::to_string)?;

    wire.cooldown_ready = cooldown_ready;
    wire.window_expired = win.expired;
    wire.should_rollback = rollback_now;
    wire.retry_action = retry_out.action;
    wire.retry_delay_ms = retry_out.delay_ms;
    Ok(wire)
}

/// Evaluate whether an observation window can seal a plugin as LKG (window elapsed AND zero rollback trigger).
pub fn guard_can_seal_lkg(policy: &GuardPolicy, wire: GuardWire) -> bool {
    let win = time_window(wire.now_ms, wire.anchor_ms, policy.observation_window_ms, false);
    let below_threshold = not(ge(wire.consecutive_failures, policy.observing_failure_threshold));
    and(wire.in_observation, and(win.expired, below_threshold))
}

/// Pure helper evaluating startup-storm condition and hysteresis latch.
pub fn guard_startup_storm(
    policy: &GuardPolicy,
    recent_crash_count: u32,
    currently_latched: bool,
) -> bool {
    let high = u64::from(policy.startup_storm_threshold);
    let low = high.saturating_sub(1).min(1);
    watermark_hysteresis_gate(currently_latched, u64::from(recent_crash_count), low, high)
}

/// Pure helper checking if a task exceeds either poison-pill crash or retry thresholds.
pub fn guard_is_poison_pill(policy: &GuardPolicy, crash_count: u32, retry_count: u32) -> bool {
    or(
        ge(crash_count, policy.poison_crash_threshold),
        ge(retry_count, policy.poison_retry_threshold),
    )
}

/// Pure helper computing deadline expiration and remaining ms.
pub fn guard_deadline_check(now_ms: u64, deadline_ms: u64) -> (bool, u64) {
    deadline_remaining_ms(now_ms, deadline_ms)
}

/// Pure helper updating consecutive failure streak (`failed` increments, `reset` zeroes).
pub fn guard_next_failure_streak(current: u8, failed: bool, reset: bool) -> u8 {
    streak_step(current, failed, reset)
}

/// Pure helper deciding if a circuit breaker state permits execution.
pub fn guard_breaker_allows(state: CircuitBreakerState) -> bool {
    not(gt(
        u8::from(state.phase == CircuitState::Open),
        0,
    ))
}

/// Convenience helper returning `true` when rollback trigger fires for observation window.
pub fn guard_should_rollback_observing(
    policy: &GuardPolicy,
    failures_in_window: u32,
) -> bool {
    mux2(
        ge(failures_in_window, policy.observing_failure_threshold),
        true,
        false,
    )
}
