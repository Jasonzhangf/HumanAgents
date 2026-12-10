//! Pure FSM Operator for Provider Circuit Breaker (`CircuitState`: `Unknown | Healthy | Degraded | Open | HalfOpen`).

use super::table_engine::{table_enabled_operations, table_is_op_enabled, TransitionRule};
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

pub(crate) const CIRCUIT_TRANSITIONS: &[TransitionRule<CircuitState, CircuitOp>] = &[
    TransitionRule::new(CircuitState::Unknown, CircuitOp::RouteRequest, CircuitState::Unknown),
    TransitionRule::new(CircuitState::Healthy, CircuitOp::RouteRequest, CircuitState::Healthy),
    TransitionRule::new(CircuitState::Degraded, CircuitOp::RouteRequest, CircuitState::Degraded),
    TransitionRule::new(CircuitState::HalfOpen, CircuitOp::RouteRequest, CircuitState::HalfOpen),
    TransitionRule::new(CircuitState::Unknown, CircuitOp::RecordSuccess, CircuitState::Healthy),
    TransitionRule::new(CircuitState::Healthy, CircuitOp::RecordSuccess, CircuitState::Healthy),
    TransitionRule::new(CircuitState::Degraded, CircuitOp::RecordSuccess, CircuitState::Healthy),
    TransitionRule::new(CircuitState::Open, CircuitOp::RecordSuccess, CircuitState::Healthy),
    TransitionRule::new(CircuitState::HalfOpen, CircuitOp::RecordSuccess, CircuitState::Healthy),
    TransitionRule::new(CircuitState::Unknown, CircuitOp::RecordFailure, CircuitState::Degraded),
    TransitionRule::new(CircuitState::Healthy, CircuitOp::RecordFailure, CircuitState::Degraded),
    TransitionRule::new(CircuitState::Degraded, CircuitOp::RecordFailure, CircuitState::Degraded),
    TransitionRule::new(CircuitState::Open, CircuitOp::RecordFailure, CircuitState::Open),
    TransitionRule::new(CircuitState::HalfOpen, CircuitOp::RecordFailure, CircuitState::Open),
    TransitionRule::new(CircuitState::Open, CircuitOp::ProbeCooldown, CircuitState::HalfOpen),
    TransitionRule::new(CircuitState::Unknown, CircuitOp::ResetToUnknown, CircuitState::Unknown),
    TransitionRule::new(CircuitState::Healthy, CircuitOp::ResetToUnknown, CircuitState::Unknown),
    TransitionRule::new(CircuitState::Degraded, CircuitOp::ResetToUnknown, CircuitState::Unknown),
    TransitionRule::new(CircuitState::Open, CircuitOp::ResetToUnknown, CircuitState::Unknown),
    TransitionRule::new(CircuitState::HalfOpen, CircuitOp::ResetToUnknown, CircuitState::Unknown),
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

/// Pure table-driven operation-enablement query for a Provider's `CircuitState`.
pub fn enabled_circuit_operations(state: CircuitState) -> Vec<EnabledOp<CircuitOp>> {
    table_enabled_operations(state, ALL_CIRCUIT_OPS, CIRCUIT_TRANSITIONS, circuit_deny_reason)
}

/// Pure table-driven deterministic transition evaluator for `CircuitState`.
pub fn evaluate_circuit_transition(
    state: CircuitState,
    op: CircuitOp,
    consecutive_failures_after: u32,
    failure_threshold_open: u32,
    cooldown_expired: bool,
) -> Result<CircuitState, String> {
    if !table_is_op_enabled(state, op, CIRCUIT_TRANSITIONS) {
        return Err(circuit_deny_reason(state, op).to_string());
    }
    let next = match op {
        CircuitOp::RouteRequest => state,
        CircuitOp::RecordSuccess => CircuitState::Healthy,
        CircuitOp::RecordFailure => {
            if consecutive_failures_after >= failure_threshold_open {
                if cooldown_expired {
                    CircuitState::HalfOpen
                } else {
                    CircuitState::Open
                }
            } else {
                CircuitState::Degraded
            }
        }
        CircuitOp::ProbeCooldown => {
            if cooldown_expired {
                CircuitState::HalfOpen
            } else {
                CircuitState::Open
            }
        }
        CircuitOp::ResetToUnknown => CircuitState::Unknown,
    };
    Ok(next)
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
            evaluate_circuit_transition(CircuitState::Open, CircuitOp::ProbeCooldown, 3, 3, true).unwrap(),
            CircuitState::HalfOpen
        );
        assert_eq!(
            evaluate_circuit_transition(CircuitState::HalfOpen, CircuitOp::RecordSuccess, 0, 3, false).unwrap(),
            CircuitState::Healthy
        );
    }
}
