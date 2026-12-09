//! Pure FSM Operator for Project & Agent Inference Pause/Resume (`Active <-> Paused`).

use super::EnabledOp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseStatus {
    Active,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseOp {
    Pause,
    Resume,
}

pub fn enabled_pause_operations(status: PauseStatus) -> Vec<EnabledOp<PauseOp>> {
    match status {
        PauseStatus::Active => vec![
            EnabledOp::allow(PauseOp::Pause),
            EnabledOp::deny(PauseOp::Resume, "当前未处于暂停态"),
        ],
        PauseStatus::Paused => vec![
            EnabledOp::deny(PauseOp::Pause, "当前已处于暂停态"),
            EnabledOp::allow(PauseOp::Resume),
        ],
    }
}

pub fn evaluate_pause_transition(status: PauseStatus, op: PauseOp) -> Result<PauseStatus, String> {
    let ops = enabled_pause_operations(status);
    if let Some(found) = ops.into_iter().find(|o| o.op == op) {
        if !found.enabled {
            return Err(found
                .reason
                .unwrap_or_else(|| format!("[PauseFSM 拒绝] 状态 {:?} 不允许执行 {:?}", status, op)));
        }
    }
    Ok(match op {
        PauseOp::Pause => PauseStatus::Paused,
        PauseOp::Resume => PauseStatus::Active,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_fsm_toggles_active_and_paused_strictly() {
        assert_eq!(
            evaluate_pause_transition(PauseStatus::Active, PauseOp::Pause).unwrap(),
            PauseStatus::Paused
        );
        assert!(evaluate_pause_transition(PauseStatus::Active, PauseOp::Resume).is_err());
        assert_eq!(
            evaluate_pause_transition(PauseStatus::Paused, PauseOp::Resume).unwrap(),
            PauseStatus::Active
        );
        assert!(evaluate_pause_transition(PauseStatus::Paused, PauseOp::Pause).is_err());
    }
}
