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

/// Pure isolated operation-enablement table for a Provider's `CircuitState`.
pub fn enabled_circuit_operations(state: CircuitState) -> Vec<EnabledOp<CircuitOp>> {
    let route = if state != CircuitState::Open {
        EnabledOp::allow(CircuitOp::RouteRequest)
    } else {
        EnabledOp::deny(CircuitOp::RouteRequest, "熔断器处于打开（open）冷却期，禁止路由请求")
    };
    let record_success = EnabledOp::allow(CircuitOp::RecordSuccess);
    let record_failure = EnabledOp::allow(CircuitOp::RecordFailure);
    let probe_cooldown = if state == CircuitState::Open {
        EnabledOp::allow(CircuitOp::ProbeCooldown)
    } else {
        EnabledOp::deny(CircuitOp::ProbeCooldown, "仅熔断打开态需要冷却探测转入半开态")
    };
    let reset = EnabledOp::allow(CircuitOp::ResetToUnknown);
    vec![route, record_success, record_failure, probe_cooldown, reset]
}

/// Pure deterministic transition evaluator for `CircuitState`.
pub fn evaluate_circuit_transition(
    state: CircuitState,
    op: CircuitOp,
    consecutive_failures_after: u32,
    failure_threshold_open: u32,
    cooldown_expired: bool,
) -> Result<CircuitState, String> {
    let ops = enabled_circuit_operations(state);
    if let Some(entry) = ops.into_iter().find(|o| o.op == op) {
        if !entry.enabled {
            return Err(entry
                .reason
                .unwrap_or_else(|| format!("[CircuitFSM 拒绝] 状态 {:?} 不允许执行 {:?}", state, op)));
        }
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
