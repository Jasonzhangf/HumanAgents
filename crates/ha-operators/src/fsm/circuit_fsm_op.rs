//! Pure FSM Operator for Provider Circuit Breaker (`CircuitState`: `Unknown | Healthy | Degraded | Open | HalfOpen`).

use super::EnabledOp;
use crate::provider_health_op::CircuitState;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

fn circuit_deny_reason(state: CircuitState, op: CircuitOp) -> &'static str {
    match (state, op) {
        (CircuitState::Open, CircuitOp::RouteRequest) => "熔断器处于打开（open）冷却期，禁止路由请求",
        (
            CircuitState::Unknown | CircuitState::Healthy | CircuitState::Degraded | CircuitState::HalfOpen,
            CircuitOp::ProbeCooldown,
        ) => "仅熔断打开态需要冷却探测转入半开态",
        (
            CircuitState::Unknown | CircuitState::Healthy | CircuitState::Degraded | CircuitState::HalfOpen,
            CircuitOp::RouteRequest,
        )
        | (CircuitState::Open, CircuitOp::ProbeCooldown)
        | (
            CircuitState::Unknown
            | CircuitState::Healthy
            | CircuitState::Degraded
            | CircuitState::Open
            | CircuitState::HalfOpen,
            CircuitOp::RecordSuccess | CircuitOp::RecordFailure | CircuitOp::ResetToUnknown,
        ) => "",
    }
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
    let mut any_match = false;
    for threshold_reached in [false, true] {
        for cooldown_expired in [false, true] {
            let facts = CircuitTransitionFacts {
                threshold_reached,
                cooldown_expired,
            };
            if appsdk_table_engine::find_rule(rules, |rule| rule_matches(rule, state, op, facts))?
                .is_some()
            {
                any_match = true;
            }
        }
    }
    Ok(any_match)
}

/// Pure table-driven operation-enablement query for a Provider's `CircuitState` against custom `rules`.
pub fn enabled_circuit_operations_with_rules(
    rules: &[CircuitTransitionRule],
    state: CircuitState,
) -> Vec<EnabledOp<CircuitOp>> {
    ALL_CIRCUIT_OPS
        .iter()
        .map(|&op| match check_circuit_op_enabled_with_rules(rules, state, op) {
            Ok(true) => EnabledOp::allow(op),
            Ok(false) => EnabledOp::deny(op, circuit_deny_reason(state, op)),
            Err(conflict_code) => EnabledOp::deny(op, conflict_code),
        })
        .collect()
}

/// Pure table-driven operation-enablement query for a Provider's `CircuitState`.
pub fn enabled_circuit_operations(state: CircuitState) -> Vec<EnabledOp<CircuitOp>> {
    enabled_circuit_operations_with_rules(CIRCUIT_TRANSITIONS, state)
}

/// Pure table-driven deterministic transition evaluator using explicit `rules` and `facts`.
/// The matched row's `to` field IS the exact next state; no post-table secondary decision exists.
pub fn evaluate_circuit_transition_with_rules(
    rules: &[CircuitTransitionRule],
    state: CircuitState,
    op: CircuitOp,
    facts: CircuitTransitionFacts,
) -> Result<CircuitState, String> {
    let matched = appsdk_table_engine::find_rule(rules, |rule| {
        rule_matches(rule, state, op, facts)
    })
    .map_err(str::to_owned)?;
    match matched {
        Some(rule) => Ok(rule.to),
        None => Err(circuit_deny_reason(state, op).to_string()),
    }
}

/// Pure table-driven deterministic transition evaluator for `CircuitState`.
pub fn evaluate_circuit_transition(
    state: CircuitState,
    op: CircuitOp,
    consecutive_failures_after: u32,
    failure_threshold_open: u32,
    cooldown_expired: bool,
) -> Result<CircuitState, String> {
    let facts = CircuitTransitionFacts {
        threshold_reached: consecutive_failures_after >= failure_threshold_open,
        cooldown_expired,
    };
    evaluate_circuit_transition_with_rules(CIRCUIT_TRANSITIONS, state, op, facts)
}

/// Exhaustively validates `CircuitTransitionRule` registration and uniqueness across all
/// `(state, op, threshold_reached, cooldown_expired)` combinations through `appsdk_table_engine`.
pub fn validate_circuit_transition_table(
    all_states: &[CircuitState],
    all_ops: &[CircuitOp],
    rules: &[CircuitTransitionRule],
) -> Result<(), String> {
    for (idx, rule) in rules.iter().enumerate() {
        if !all_states.contains(&rule.from) {
            return Err(format!("rule[{idx}]: unregistered from-state {:?}", rule.from));
        }
        if !all_states.contains(&rule.to) {
            return Err(format!("rule[{idx}]: unregistered to-state {:?}", rule.to));
        }
        if !all_ops.contains(&rule.op) {
            return Err(format!("rule[{idx}]: unregistered op {:?}", rule.op));
        }
    }
    for &state in all_states {
        for &op in all_ops {
            check_circuit_op_enabled_with_rules(rules, state, op).map_err(str::to_owned)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circuit_fsm_enforces_open_block_halfopen_probe_and_healthy_recovery() {
        assert!(enabled_circuit_operations(CircuitState::Open)
            .iter()
            .any(|o| o.op == CircuitOp::RouteRequest && !o.enabled));
        assert!(enabled_circuit_operations(CircuitState::HalfOpen)
            .iter()
            .any(|o| o.op == CircuitOp::RouteRequest && o.enabled));
        assert_eq!(
            evaluate_circuit_transition(CircuitState::Healthy, CircuitOp::RecordFailure, 1, 3, false).unwrap(),
            CircuitState::Degraded
        );
        assert_eq!(
            evaluate_circuit_transition(CircuitState::Degraded, CircuitOp::RecordFailure, 3, 3, false).unwrap(),
            CircuitState::Open
        );
        assert_eq!(
            evaluate_circuit_transition(CircuitState::Degraded, CircuitOp::RecordFailure, 3, 3, true).unwrap(),
            CircuitState::HalfOpen
        );
        assert_eq!(
            evaluate_circuit_transition(CircuitState::Open, CircuitOp::ProbeCooldown, 3, 3, false).unwrap(),
            CircuitState::Open
        );
        assert_eq!(
            evaluate_circuit_transition(CircuitState::Open, CircuitOp::ProbeCooldown, 3, 3, true).unwrap(),
            CircuitState::HalfOpen
        );
        assert_eq!(
            evaluate_circuit_transition(CircuitState::HalfOpen, CircuitOp::RecordSuccess, 0, 3, false).unwrap(),
            CircuitState::Healthy
        );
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
