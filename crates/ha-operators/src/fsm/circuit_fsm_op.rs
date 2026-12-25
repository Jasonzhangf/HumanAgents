// @chip:circuit-pure
//! Pure FSM Operator for Provider Circuit Breaker (`CircuitState`: `Unknown | Healthy | Degraded | Open | HalfOpen`).

use ha_types::circuit_ops::{when, mux2_lazy};
use super::table_engine::ontology_guard_allow;
use crate::provider_health_op::CircuitState;
use ha_config::ha_ontology;
use pipeline_runtime::ontology::{TransitionRule, Transitions};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CircuitOp {
    RouteRequest,
    RecordSuccess,
    RecordFailure,
    ProbeCooldown,
    ResetToUnknown,
}

pub(crate) const ALL_CIRCUIT_OPS: &[CircuitOp] = &[
    CircuitOp::RouteRequest,
    CircuitOp::RecordSuccess,
    CircuitOp::RecordFailure,
    CircuitOp::ProbeCooldown,
    CircuitOp::ResetToUnknown,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CircuitTransitionFacts {
    pub threshold_reached: bool,
    pub cooldown_expired: bool,
}

// @table:transitions id=circuit-breaker.fsm initial=Unknown terminal= object=CircuitBreaker
const fn circuit_fact(
    op: CircuitOp,
    threshold_reached: bool,
    cooldown_expired: bool,
) -> CircuitFactOp {
    CircuitFactOp {
        op,
        threshold_reached,
        cooldown_expired,
    }
}

const fn circuit_transition(
    from: CircuitState,
    op: CircuitFactOp,
    to: CircuitState,
) -> TransitionRule<CircuitState, CircuitFactOp, ()> {
    TransitionRule {
        from,
        op,
        to,
        guard: ontology_guard_allow,
    }
}

pub const CIRCUIT_TRANSITIONS: &[TransitionRule<CircuitState, CircuitFactOp, ()>] = &[
    circuit_transition(CircuitState::Unknown, circuit_fact(CircuitOp::RouteRequest, false, false), CircuitState::Unknown),
    circuit_transition(CircuitState::Unknown, circuit_fact(CircuitOp::RouteRequest, false, true), CircuitState::Unknown),
    circuit_transition(CircuitState::Unknown, circuit_fact(CircuitOp::RouteRequest, true, false), CircuitState::Unknown),
    circuit_transition(CircuitState::Unknown, circuit_fact(CircuitOp::RouteRequest, true, true), CircuitState::Unknown),
    circuit_transition(CircuitState::Unknown, circuit_fact(CircuitOp::RecordSuccess, false, false), CircuitState::Healthy),
    circuit_transition(CircuitState::Unknown, circuit_fact(CircuitOp::RecordSuccess, false, true), CircuitState::Healthy),
    circuit_transition(CircuitState::Unknown, circuit_fact(CircuitOp::RecordSuccess, true, false), CircuitState::Healthy),
    circuit_transition(CircuitState::Unknown, circuit_fact(CircuitOp::RecordSuccess, true, true), CircuitState::Healthy),
    circuit_transition(CircuitState::Unknown, circuit_fact(CircuitOp::RecordFailure, false, false), CircuitState::Degraded),
    circuit_transition(CircuitState::Unknown, circuit_fact(CircuitOp::RecordFailure, false, true), CircuitState::Degraded),
    circuit_transition(CircuitState::Unknown, circuit_fact(CircuitOp::RecordFailure, true, false), CircuitState::Open),
    circuit_transition(CircuitState::Unknown, circuit_fact(CircuitOp::RecordFailure, true, true), CircuitState::HalfOpen),
    circuit_transition(CircuitState::Unknown, circuit_fact(CircuitOp::ResetToUnknown, false, false), CircuitState::Unknown),
    circuit_transition(CircuitState::Unknown, circuit_fact(CircuitOp::ResetToUnknown, false, true), CircuitState::Unknown),
    circuit_transition(CircuitState::Unknown, circuit_fact(CircuitOp::ResetToUnknown, true, false), CircuitState::Unknown),
    circuit_transition(CircuitState::Unknown, circuit_fact(CircuitOp::ResetToUnknown, true, true), CircuitState::Unknown),
    circuit_transition(CircuitState::Healthy, circuit_fact(CircuitOp::RouteRequest, false, false), CircuitState::Healthy),
    circuit_transition(CircuitState::Healthy, circuit_fact(CircuitOp::RouteRequest, false, true), CircuitState::Healthy),
    circuit_transition(CircuitState::Healthy, circuit_fact(CircuitOp::RouteRequest, true, false), CircuitState::Healthy),
    circuit_transition(CircuitState::Healthy, circuit_fact(CircuitOp::RouteRequest, true, true), CircuitState::Healthy),
    circuit_transition(CircuitState::Healthy, circuit_fact(CircuitOp::RecordSuccess, false, false), CircuitState::Healthy),
    circuit_transition(CircuitState::Healthy, circuit_fact(CircuitOp::RecordSuccess, false, true), CircuitState::Healthy),
    circuit_transition(CircuitState::Healthy, circuit_fact(CircuitOp::RecordSuccess, true, false), CircuitState::Healthy),
    circuit_transition(CircuitState::Healthy, circuit_fact(CircuitOp::RecordSuccess, true, true), CircuitState::Healthy),
    circuit_transition(CircuitState::Healthy, circuit_fact(CircuitOp::RecordFailure, false, false), CircuitState::Degraded),
    circuit_transition(CircuitState::Healthy, circuit_fact(CircuitOp::RecordFailure, false, true), CircuitState::Degraded),
    circuit_transition(CircuitState::Healthy, circuit_fact(CircuitOp::RecordFailure, true, false), CircuitState::Open),
    circuit_transition(CircuitState::Healthy, circuit_fact(CircuitOp::RecordFailure, true, true), CircuitState::HalfOpen),
    circuit_transition(CircuitState::Healthy, circuit_fact(CircuitOp::ResetToUnknown, false, false), CircuitState::Unknown),
    circuit_transition(CircuitState::Healthy, circuit_fact(CircuitOp::ResetToUnknown, false, true), CircuitState::Unknown),
    circuit_transition(CircuitState::Healthy, circuit_fact(CircuitOp::ResetToUnknown, true, false), CircuitState::Unknown),
    circuit_transition(CircuitState::Healthy, circuit_fact(CircuitOp::ResetToUnknown, true, true), CircuitState::Unknown),
    circuit_transition(CircuitState::Degraded, circuit_fact(CircuitOp::RouteRequest, false, false), CircuitState::Degraded),
    circuit_transition(CircuitState::Degraded, circuit_fact(CircuitOp::RouteRequest, false, true), CircuitState::Degraded),
    circuit_transition(CircuitState::Degraded, circuit_fact(CircuitOp::RouteRequest, true, false), CircuitState::Degraded),
    circuit_transition(CircuitState::Degraded, circuit_fact(CircuitOp::RouteRequest, true, true), CircuitState::Degraded),
    circuit_transition(CircuitState::Degraded, circuit_fact(CircuitOp::RecordSuccess, false, false), CircuitState::Healthy),
    circuit_transition(CircuitState::Degraded, circuit_fact(CircuitOp::RecordSuccess, false, true), CircuitState::Healthy),
    circuit_transition(CircuitState::Degraded, circuit_fact(CircuitOp::RecordSuccess, true, false), CircuitState::Healthy),
    circuit_transition(CircuitState::Degraded, circuit_fact(CircuitOp::RecordSuccess, true, true), CircuitState::Healthy),
    circuit_transition(CircuitState::Degraded, circuit_fact(CircuitOp::RecordFailure, false, false), CircuitState::Degraded),
    circuit_transition(CircuitState::Degraded, circuit_fact(CircuitOp::RecordFailure, false, true), CircuitState::Degraded),
    circuit_transition(CircuitState::Degraded, circuit_fact(CircuitOp::RecordFailure, true, false), CircuitState::Open),
    circuit_transition(CircuitState::Degraded, circuit_fact(CircuitOp::RecordFailure, true, true), CircuitState::HalfOpen),
    circuit_transition(CircuitState::Degraded, circuit_fact(CircuitOp::ResetToUnknown, false, false), CircuitState::Unknown),
    circuit_transition(CircuitState::Degraded, circuit_fact(CircuitOp::ResetToUnknown, false, true), CircuitState::Unknown),
    circuit_transition(CircuitState::Degraded, circuit_fact(CircuitOp::ResetToUnknown, true, false), CircuitState::Unknown),
    circuit_transition(CircuitState::Degraded, circuit_fact(CircuitOp::ResetToUnknown, true, true), CircuitState::Unknown),
    circuit_transition(CircuitState::Open, circuit_fact(CircuitOp::RecordSuccess, false, false), CircuitState::Healthy),
    circuit_transition(CircuitState::Open, circuit_fact(CircuitOp::RecordSuccess, false, true), CircuitState::Healthy),
    circuit_transition(CircuitState::Open, circuit_fact(CircuitOp::RecordSuccess, true, false), CircuitState::Healthy),
    circuit_transition(CircuitState::Open, circuit_fact(CircuitOp::RecordSuccess, true, true), CircuitState::Healthy),
    circuit_transition(CircuitState::Open, circuit_fact(CircuitOp::RecordFailure, false, false), CircuitState::Degraded),
    circuit_transition(CircuitState::Open, circuit_fact(CircuitOp::RecordFailure, false, true), CircuitState::Degraded),
    circuit_transition(CircuitState::Open, circuit_fact(CircuitOp::RecordFailure, true, false), CircuitState::Open),
    circuit_transition(CircuitState::Open, circuit_fact(CircuitOp::RecordFailure, true, true), CircuitState::HalfOpen),
    circuit_transition(CircuitState::Open, circuit_fact(CircuitOp::ProbeCooldown, false, false), CircuitState::Open),
    circuit_transition(CircuitState::Open, circuit_fact(CircuitOp::ProbeCooldown, false, true), CircuitState::HalfOpen),
    circuit_transition(CircuitState::Open, circuit_fact(CircuitOp::ProbeCooldown, true, false), CircuitState::Open),
    circuit_transition(CircuitState::Open, circuit_fact(CircuitOp::ProbeCooldown, true, true), CircuitState::HalfOpen),
    circuit_transition(CircuitState::Open, circuit_fact(CircuitOp::ResetToUnknown, false, false), CircuitState::Unknown),
    circuit_transition(CircuitState::Open, circuit_fact(CircuitOp::ResetToUnknown, false, true), CircuitState::Unknown),
    circuit_transition(CircuitState::Open, circuit_fact(CircuitOp::ResetToUnknown, true, false), CircuitState::Unknown),
    circuit_transition(CircuitState::Open, circuit_fact(CircuitOp::ResetToUnknown, true, true), CircuitState::Unknown),
    circuit_transition(CircuitState::HalfOpen, circuit_fact(CircuitOp::RouteRequest, false, false), CircuitState::HalfOpen),
    circuit_transition(CircuitState::HalfOpen, circuit_fact(CircuitOp::RouteRequest, false, true), CircuitState::HalfOpen),
    circuit_transition(CircuitState::HalfOpen, circuit_fact(CircuitOp::RouteRequest, true, false), CircuitState::HalfOpen),
    circuit_transition(CircuitState::HalfOpen, circuit_fact(CircuitOp::RouteRequest, true, true), CircuitState::HalfOpen),
    circuit_transition(CircuitState::HalfOpen, circuit_fact(CircuitOp::RecordSuccess, false, false), CircuitState::Healthy),
    circuit_transition(CircuitState::HalfOpen, circuit_fact(CircuitOp::RecordSuccess, false, true), CircuitState::Healthy),
    circuit_transition(CircuitState::HalfOpen, circuit_fact(CircuitOp::RecordSuccess, true, false), CircuitState::Healthy),
    circuit_transition(CircuitState::HalfOpen, circuit_fact(CircuitOp::RecordSuccess, true, true), CircuitState::Healthy),
    circuit_transition(CircuitState::HalfOpen, circuit_fact(CircuitOp::RecordFailure, false, false), CircuitState::Degraded),
    circuit_transition(CircuitState::HalfOpen, circuit_fact(CircuitOp::RecordFailure, false, true), CircuitState::Degraded),
    circuit_transition(CircuitState::HalfOpen, circuit_fact(CircuitOp::RecordFailure, true, false), CircuitState::Open),
    circuit_transition(CircuitState::HalfOpen, circuit_fact(CircuitOp::RecordFailure, true, true), CircuitState::HalfOpen),
    circuit_transition(CircuitState::HalfOpen, circuit_fact(CircuitOp::ResetToUnknown, false, false), CircuitState::Unknown),
    circuit_transition(CircuitState::HalfOpen, circuit_fact(CircuitOp::ResetToUnknown, false, true), CircuitState::Unknown),
    circuit_transition(CircuitState::HalfOpen, circuit_fact(CircuitOp::ResetToUnknown, true, false), CircuitState::Unknown),
    circuit_transition(CircuitState::HalfOpen, circuit_fact(CircuitOp::ResetToUnknown, true, true), CircuitState::Unknown),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CircuitFactOp {
    pub op: CircuitOp,
    pub threshold_reached: bool,
    pub cooldown_expired: bool,
}

const ALL_CIRCUIT_STATES: &[CircuitState] = &[
    CircuitState::Unknown,
    CircuitState::Healthy,
    CircuitState::Degraded,
    CircuitState::Open,
    CircuitState::HalfOpen,
];

const fn rule_matches_const(
    rule: &TransitionRule<CircuitState, CircuitFactOp, ()>,
    state: CircuitState,
    op: CircuitOp,
    threshold_reached: bool,
    cooldown_expired: bool,
) -> bool {
    let st_eq = (rule.from as u8) == (state as u8);
    let op_eq = (rule.op.op as u8) == (op as u8);
    let tr_eq = rule.op.threshold_reached == threshold_reached;
    let cd_eq = rule.op.cooldown_expired == cooldown_expired;
    st_eq && op_eq && tr_eq && cd_eq
}

const fn count_circuit_ontology_edges() -> usize {
    let mut n = 0;
    let mut si = 0;
    while si < ALL_CIRCUIT_STATES.len() {
        let mut oi = 0;
        while oi < ALL_CIRCUIT_OPS.len() {
            let mut ti = 0;
            while ti < 2 {
                let mut ci = 0;
                while ci < 2 {
                    let mut ri = 0;
                    while ri < CIRCUIT_TRANSITIONS.len() {
                        n += rule_matches_const(
                            &CIRCUIT_TRANSITIONS[ri],
                            ALL_CIRCUIT_STATES[si],
                            ALL_CIRCUIT_OPS[oi],
                            ti == 1,
                            ci == 1,
                        ) as usize;
                        ri += 1;
                    }
                    ci += 1;
                }
                ti += 1;
            }
            oi += 1;
        }
        si += 1;
    }
    n
}

const CIRCUIT_ONTOLOGY_LEN: usize = count_circuit_ontology_edges();

const fn compile_circuit_ontology_transitions(
) -> [TransitionRule<CircuitState, CircuitFactOp, ()>; CIRCUIT_ONTOLOGY_LEN + 1] {
    let mut out = [const {
        TransitionRule {
            from: CircuitState::Unknown,
            op: CircuitFactOp {
                op: CircuitOp::RouteRequest,
                threshold_reached: false,
                cooldown_expired: false,
            },
            to: CircuitState::Unknown,
            guard: ontology_guard_allow,
        }
    }; CIRCUIT_ONTOLOGY_LEN + 1];
    let mut k = 0;
    let mut si = 0;
    while si < ALL_CIRCUIT_STATES.len() {
        let mut oi = 0;
        while oi < ALL_CIRCUIT_OPS.len() {
            let mut ti = 0;
            while ti < 2 {
                let mut ci = 0;
                while ci < 2 {
                    let tr = ti == 1;
                    let cd = ci == 1;
                    let mut ri = 0;
                    while ri < CIRCUIT_TRANSITIONS.len() {
                        let matched = rule_matches_const(
                            &CIRCUIT_TRANSITIONS[ri],
                            ALL_CIRCUIT_STATES[si],
                            ALL_CIRCUIT_OPS[oi],
                            tr,
                            cd,
                        );
                        let idx = [CIRCUIT_ONTOLOGY_LEN, k][(k < CIRCUIT_ONTOLOGY_LEN) as usize];
                        let previous = out[idx];
                        let candidate = TransitionRule {
                            from: ALL_CIRCUIT_STATES[si],
                            op: CircuitFactOp {
                                op: ALL_CIRCUIT_OPS[oi],
                                threshold_reached: tr,
                                cooldown_expired: cd,
                            },
                            to: CIRCUIT_TRANSITIONS[ri].to,
                            guard: ontology_guard_allow,
                        };
                        out[idx] = [previous, candidate][matched as usize];
                        k += matched as usize;
                        ri += 1;
                    }
                    ci += 1;
                }
                ti += 1;
            }
            oi += 1;
        }
        si += 1;
    }
    out
}

const CIRCUIT_ONTOLOGY_TRANSITIONS_BUF: [TransitionRule<
    CircuitState,
    CircuitFactOp,
    (),
>; CIRCUIT_ONTOLOGY_LEN + 1] = compile_circuit_ontology_transitions();

pub(crate) fn circuit_transitions(
) -> &'static Transitions<'static, CircuitState, CircuitFactOp, ()> {
    static TRANSITIONS: OnceLock<Transitions<'static, CircuitState, CircuitFactOp, ()>> =
        OnceLock::new();
    TRANSITIONS.get_or_init(|| {
        ha_ontology()
            .transitions(
                "RuntimeGovernanceState",
                &CIRCUIT_ONTOLOGY_TRANSITIONS_BUF[..CIRCUIT_ONTOLOGY_LEN],
            )
            .expect("RuntimeGovernanceState circuit transition table must bind cleanly against ha_ontology()")
    })
}

fn circuit_deny_reason(state: CircuitState, op: CircuitOp) -> &'static str {
    let mut reason = "";
    when(
        matches!((state, op), (CircuitState::Open, CircuitOp::RouteRequest)),
        || reason = "熔断器处于打开（open）冷却期，禁止路由请求",
    );
    when(
        matches!(
            (state, op),
            (
                CircuitState::Unknown
                    | CircuitState::Healthy
                    | CircuitState::Degraded
                    | CircuitState::HalfOpen,
                CircuitOp::ProbeCooldown
            )
        ),
        || reason = "仅熔断打开态需要冷却探测转入半开态",
    );
    reason
}

fn rule_matches(
    rule: &TransitionRule<CircuitState, CircuitFactOp, ()>,
    state: CircuitState,
    op: CircuitOp,
    facts: CircuitTransitionFacts,
) -> bool {
    rule.from == state
        && rule.op
            == CircuitFactOp {
                op,
                threshold_reached: facts.threshold_reached,
                cooldown_expired: facts.cooldown_expired,
            }
}

/// Checks whether `(state, op)` is enabled in `rules` through the shared AppSDK Table Engine.
/// Any overlapping conflict across fact combinations returns `Err("TABLE_RULE_AMBIGUOUS")`.
pub fn check_circuit_op_enabled_with_rules(
    rules: &[TransitionRule<CircuitState, CircuitFactOp, ()>],
    state: CircuitState,
    op: CircuitOp,
) -> Result<bool, &'static str> {
    let is_builtin = std::ptr::eq(rules, CIRCUIT_TRANSITIONS);
    mux2_lazy(
        is_builtin,
        || {
            let table = circuit_transitions();
            let mut any_match = false;
            for threshold_reached in [false, true] {
                for cooldown_expired in [false, true] {
                    let result = table.transition(
                        state,
                        CircuitFactOp {
                            op,
                            threshold_reached,
                            cooldown_expired,
                        },
                        &(),
                    );
                    when(result.is_ok(), || any_match = true);
                    let Some(code) = result.err() else {
                        continue;
                    };
                    let Some(()) = (code == "ONTOLOGY_TRANSITION_MISSING").then_some(()) else {
                        return Err(code);
                    };
                }
            }
            Ok(any_match)
        },
        || {
            let mut any_match = false;
            for threshold_reached in [false, true] {
                for cooldown_expired in [false, true] {
                    let facts = CircuitTransitionFacts {
                        threshold_reached,
                        cooldown_expired,
                    };
                    let matched = appsdk_table_engine::find_rule(rules, |rule| {
                        rule_matches(rule, state, op, facts)
                    })?;
                    when(matched.is_some(), || any_match = true);
                }
            }
            Ok(any_match)
        },
    )
}



/// Pure table-driven deterministic transition evaluator using explicit `rules` and `facts`.
/// The matched row's `to` field IS the exact next state; no post-table secondary decision exists.
pub fn evaluate_circuit_transition_with_rules(
    rules: &[TransitionRule<CircuitState, CircuitFactOp, ()>],
    state: CircuitState,
    op: CircuitOp,
    facts: CircuitTransitionFacts,
) -> Result<CircuitState, String> {
    let is_builtin = std::ptr::eq(rules, CIRCUIT_TRANSITIONS);
    mux2_lazy(
        is_builtin,
        || {
            circuit_transitions()
                .transition(
                    state,
                    CircuitFactOp {
                        op,
                        threshold_reached: facts.threshold_reached,
                        cooldown_expired: facts.cooldown_expired,
                    },
                    &(),
                )
                .map_err(|code| {
                    mux2_lazy(
                        code == "ONTOLOGY_TRANSITION_MISSING",
                        || circuit_deny_reason(state, op).to_string(),
                        || code.to_string(),
                    )
                })
        },
        || {
            let matched = appsdk_table_engine::find_rule(rules, |rule| {
                rule_matches(rule, state, op, facts)
            })
            .map_err(str::to_owned)?;
            matched.map_or_else(
                || Err(circuit_deny_reason(state, op).to_string()),
                |rule| Ok(rule.to),
            )
        },
    )
}



/// Evaluates circuit cooldown window `(now_ms, anchor_ms, window_ms)` via `SharedTimeWindowChip`.
pub fn evaluate_circuit_cooldown_window(
    now_ms: u64,
    anchor_ms: u64,
    window_ms: u64,
) -> crate::shared_chips::SharedTimeWindowOutcome {
    crate::shared_chips::eval_shared_time_window(now_ms, anchor_ms, window_ms)
}

/// Evaluates whether an active circuit cooldown deadline (`cooldown_until_ms`) has expired at `now_ms`,
/// delegating deadline and clock-skew-safe remaining cooldown evaluation to `SharedTimeWindowChip`.
pub fn is_circuit_cooldown_expired(now_ms: u64, cooldown_until_ms: Option<u64>) -> bool {
    cooldown_until_ms
        .is_some_and(|until_ms| evaluate_circuit_cooldown_window(now_ms, 0, until_ms).expired)
}

