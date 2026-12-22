// @chip:circuit-pure
//! Pure FSM Operator for Provider Circuit Breaker (`CircuitState`: `Unknown | Healthy | Degraded | Open | HalfOpen`).

#[allow(unused_imports)]
use crate::z3k_ops::*;
use super::table_engine::ontology_guard_allow;
use crate::provider_health_op::CircuitState;
use ha_config::ha_ontology;
use pipeline_runtime::ontology::{TransitionRule as OntologyTransitionRule, Transitions};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CircuitTransitionRule {
    pub from: CircuitState,
    pub op: CircuitOp,
    pub threshold_reached: Option<bool>,
    pub cooldown_expired: Option<bool>,
    pub to: CircuitState,
}

impl CircuitTransitionRule {
    pub const fn new(
        from: CircuitState,
        op: CircuitOp,
        threshold_reached: Option<bool>,
        cooldown_expired: Option<bool>,
        to: CircuitState,
    ) -> Self {
        Self {
            from,
            op,
            threshold_reached,
            cooldown_expired,
            to,
        }
    }
}

// @table:decisions object=CircuitBreaker module=circuit-fsm
pub const CIRCUIT_TRANSITIONS: &[CircuitTransitionRule] = &[
    // RouteRequest: permitted in every state except Open
    CircuitTransitionRule::new(CircuitState::Unknown, CircuitOp::RouteRequest, None, None, CircuitState::Unknown),
    CircuitTransitionRule::new(CircuitState::Healthy, CircuitOp::RouteRequest, None, None, CircuitState::Healthy),
    CircuitTransitionRule::new(CircuitState::Degraded, CircuitOp::RouteRequest, None, None, CircuitState::Degraded),
    CircuitTransitionRule::new(CircuitState::HalfOpen, CircuitOp::RouteRequest, None, None, CircuitState::HalfOpen),
    // RecordSuccess: always closes circuit to Healthy
    CircuitTransitionRule::new(CircuitState::Unknown, CircuitOp::RecordSuccess, None, None, CircuitState::Healthy),
    CircuitTransitionRule::new(CircuitState::Healthy, CircuitOp::RecordSuccess, None, None, CircuitState::Healthy),
    CircuitTransitionRule::new(CircuitState::Degraded, CircuitOp::RecordSuccess, None, None, CircuitState::Healthy),
    CircuitTransitionRule::new(CircuitState::Open, CircuitOp::RecordSuccess, None, None, CircuitState::Healthy),
    CircuitTransitionRule::new(CircuitState::HalfOpen, CircuitOp::RecordSuccess, None, None, CircuitState::Healthy),
    // RecordFailure: discrete facts (threshold_reached, cooldown_expired) uniquely determine `to`
    CircuitTransitionRule::new(CircuitState::Unknown, CircuitOp::RecordFailure, Some(false), None, CircuitState::Degraded),
    CircuitTransitionRule::new(CircuitState::Unknown, CircuitOp::RecordFailure, Some(true), Some(false), CircuitState::Open),
    CircuitTransitionRule::new(CircuitState::Unknown, CircuitOp::RecordFailure, Some(true), Some(true), CircuitState::HalfOpen),
    CircuitTransitionRule::new(CircuitState::Healthy, CircuitOp::RecordFailure, Some(false), None, CircuitState::Degraded),
    CircuitTransitionRule::new(CircuitState::Healthy, CircuitOp::RecordFailure, Some(true), Some(false), CircuitState::Open),
    CircuitTransitionRule::new(CircuitState::Healthy, CircuitOp::RecordFailure, Some(true), Some(true), CircuitState::HalfOpen),
    CircuitTransitionRule::new(CircuitState::Degraded, CircuitOp::RecordFailure, Some(false), None, CircuitState::Degraded),
    CircuitTransitionRule::new(CircuitState::Degraded, CircuitOp::RecordFailure, Some(true), Some(false), CircuitState::Open),
    CircuitTransitionRule::new(CircuitState::Degraded, CircuitOp::RecordFailure, Some(true), Some(true), CircuitState::HalfOpen),
    CircuitTransitionRule::new(CircuitState::Open, CircuitOp::RecordFailure, Some(false), None, CircuitState::Degraded),
    CircuitTransitionRule::new(CircuitState::Open, CircuitOp::RecordFailure, Some(true), Some(false), CircuitState::Open),
    CircuitTransitionRule::new(CircuitState::Open, CircuitOp::RecordFailure, Some(true), Some(true), CircuitState::HalfOpen),
    CircuitTransitionRule::new(CircuitState::HalfOpen, CircuitOp::RecordFailure, Some(false), None, CircuitState::Degraded),
    CircuitTransitionRule::new(CircuitState::HalfOpen, CircuitOp::RecordFailure, Some(true), Some(false), CircuitState::Open),
    CircuitTransitionRule::new(CircuitState::HalfOpen, CircuitOp::RecordFailure, Some(true), Some(true), CircuitState::HalfOpen),
    // ProbeCooldown: Open transitions to HalfOpen once cooldown expires, else stays Open
    CircuitTransitionRule::new(CircuitState::Open, CircuitOp::ProbeCooldown, None, Some(true), CircuitState::HalfOpen),
    CircuitTransitionRule::new(CircuitState::Open, CircuitOp::ProbeCooldown, None, Some(false), CircuitState::Open),
    // ResetToUnknown: always resets back to Unknown
    CircuitTransitionRule::new(CircuitState::Unknown, CircuitOp::ResetToUnknown, None, None, CircuitState::Unknown),
    CircuitTransitionRule::new(CircuitState::Healthy, CircuitOp::ResetToUnknown, None, None, CircuitState::Unknown),
    CircuitTransitionRule::new(CircuitState::Degraded, CircuitOp::ResetToUnknown, None, None, CircuitState::Unknown),
    CircuitTransitionRule::new(CircuitState::Open, CircuitOp::ResetToUnknown, None, None, CircuitState::Unknown),
    CircuitTransitionRule::new(CircuitState::HalfOpen, CircuitOp::ResetToUnknown, None, None, CircuitState::Unknown),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct CircuitFactOp {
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
    rule: &CircuitTransitionRule,
    state: CircuitState,
    op: CircuitOp,
    threshold_reached: bool,
    cooldown_expired: bool,
) -> bool {
    let st_eq = (rule.from as u8) == (state as u8);
    let op_eq = (rule.op as u8) == (op as u8);
    let tr_eq = matches!(rule.threshold_reached, None)
        || (matches!(rule.threshold_reached, Some(true)) == threshold_reached);
    let cd_eq = matches!(rule.cooldown_expired, None)
        || (matches!(rule.cooldown_expired, Some(true)) == cooldown_expired);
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
) -> [OntologyTransitionRule<CircuitState, CircuitFactOp, ()>; CIRCUIT_ONTOLOGY_LEN + 1] {
    let mut out = [const {
        OntologyTransitionRule {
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
                        let candidate = OntologyTransitionRule {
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

const CIRCUIT_ONTOLOGY_TRANSITIONS_BUF: [OntologyTransitionRule<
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
    rule: &CircuitTransitionRule,
    state: CircuitState,
    op: CircuitOp,
    facts: CircuitTransitionFacts,
) -> bool {
    rule.from == state
        && rule.op == op
        && rule
            .threshold_reached
            .is_none_or(|expected| expected == facts.threshold_reached)
        && rule
            .cooldown_expired
            .is_none_or(|expected| expected == facts.cooldown_expired)
}

/// Checks whether `(state, op)` is enabled in `rules` through the shared AppSDK Table Engine.
/// Any overlapping conflict across fact combinations returns `Err("TABLE_RULE_AMBIGUOUS")`.
pub fn check_circuit_op_enabled_with_rules(
    rules: &[CircuitTransitionRule],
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
    rules: &[CircuitTransitionRule],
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

/// Computes remaining circuit cooldown milliseconds until `cooldown_until_ms` at `now_ms`
/// via `SharedTimeWindowChip` (`0` when absent or already expired).
pub fn circuit_cooldown_remaining_ms(now_ms: u64, cooldown_until_ms: Option<u64>) -> u64 {
    cooldown_until_ms
        .map(|until_ms| evaluate_circuit_cooldown_window(now_ms, 0, until_ms).remaining_ms)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circuit_cooldown_window_and_deadline_preserve_shared_chip_semantics() {
        assert!(!is_circuit_cooldown_expired(1_000, None));
        assert_eq!(circuit_cooldown_remaining_ms(1_000, None), 0);

        // Zero deadline expires immediately.
        assert!(is_circuit_cooldown_expired(0, Some(0)));
        assert_eq!(circuit_cooldown_remaining_ms(0, Some(0)), 0);

        // Active vs exact boundary deadline.
        assert!(!is_circuit_cooldown_expired(59_999, Some(60_000)));
        assert_eq!(circuit_cooldown_remaining_ms(59_999, Some(60_000)), 1);
        assert!(is_circuit_cooldown_expired(60_000, Some(60_000)));
        assert_eq!(circuit_cooldown_remaining_ms(60_000, Some(60_000)), 0);

        // Clock-skew-safe anchor/window evaluation (`now_ms < anchor_ms` and `window_ms == 0`).
        let skewed = evaluate_circuit_cooldown_window(1_000, 5_000, 10_000);
        assert_eq!(skewed.elapsed_ms, 0);
        assert_eq!(skewed.remaining_ms, 10_000);
        assert!(!skewed.expired);

        let zero_win = evaluate_circuit_cooldown_window(1_000, 5_000, 0);
        assert!(zero_win.expired);
        assert_eq!(zero_win.remaining_ms, 0);
    }


    #[test]
    fn mutating_circuit_transition_row_directly_changes_next_state() {
        let mut mutated = CIRCUIT_TRANSITIONS.to_vec();
        let target_row = mutated
            .iter_mut()
            .find(|r| {
                r.from == CircuitState::Degraded
                    && r.op == CircuitOp::RecordFailure
                    && r.threshold_reached == Some(true)
                    && r.cooldown_expired == Some(false)
            })
            .expect("target row must exist");
        assert_eq!(target_row.to, CircuitState::Open);
        target_row.to = CircuitState::HalfOpen;

        let facts = CircuitTransitionFacts {
            threshold_reached: true,
            cooldown_expired: false,
        };
        assert_eq!(
            evaluate_circuit_transition_with_rules(
                CIRCUIT_TRANSITIONS,
                CircuitState::Degraded,
                CircuitOp::RecordFailure,
                facts,
            )
            .unwrap(),
            CircuitState::Open
        );
        assert_eq!(
            evaluate_circuit_transition_with_rules(
                &mutated,
                CircuitState::Degraded,
                CircuitOp::RecordFailure,
                facts,
            )
            .unwrap(),
            CircuitState::HalfOpen
        );
    }

    #[test]
    fn conflict_and_no_match_return_distinct_explicit_errors() {
        let mut conflicting = CIRCUIT_TRANSITIONS.to_vec();
        conflicting.push(CircuitTransitionRule::new(
            CircuitState::Degraded,
            CircuitOp::RecordFailure,
            Some(true),
            Some(false),
            CircuitState::Healthy,
        ));
        let conflict_err = evaluate_circuit_transition_with_rules(
            &conflicting,
            CircuitState::Degraded,
            CircuitOp::RecordFailure,
            CircuitTransitionFacts {
                threshold_reached: true,
                cooldown_expired: false,
            },
        )
        .unwrap_err();
        assert_eq!(conflict_err, "TABLE_RULE_AMBIGUOUS");

        let no_match_err = evaluate_circuit_transition_with_rules(
            CIRCUIT_TRANSITIONS,
            CircuitState::Open,
            CircuitOp::RouteRequest,
            CircuitTransitionFacts {
                threshold_reached: false,
                cooldown_expired: false,
            },
        )
        .unwrap_err();
        assert_ne!(no_match_err, "TABLE_RULE_AMBIGUOUS");
        assert!(no_match_err.contains("禁止路由请求"));
    }
}
