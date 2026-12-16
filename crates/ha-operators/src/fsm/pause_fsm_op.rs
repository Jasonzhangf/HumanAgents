//! Pure Ontology-Bound FSM Operator for Project & Agent Inference Pause/Resume (`Active <-> Paused`).

use super::table_engine::{
    declare_ontology_transitions, ontology_enabled_operations, ontology_evaluate_transition,
    TransitionRule,
};
use super::EnabledOp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseStatus {
    Active,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseOp {
    Pause,
    Resume,
}

pub(crate) const ALL_PAUSE_OPS: &[PauseOp] = &[PauseOp::Pause, PauseOp::Resume];
pub(crate) const PAUSE_TRANSITIONS: &[TransitionRule<PauseStatus, PauseOp>] = &[
    TransitionRule::new(PauseStatus::Active, PauseOp::Pause, PauseStatus::Paused),
    TransitionRule::new(PauseStatus::Paused, PauseOp::Resume, PauseStatus::Active),
];

declare_ontology_transitions!(
    pub(crate) fn pause_transitions("PauseAndGateState", PAUSE_TRANSITIONS: TransitionRule<PauseStatus, PauseOp>)
);

fn pause_deny_reason(_status: PauseStatus, op: PauseOp) -> &'static str {
    match op {
        PauseOp::Pause => "当前已处于暂停态",
        PauseOp::Resume => "当前未处于暂停态",
    }
}

pub fn enabled_pause_operations(status: PauseStatus) -> Vec<EnabledOp<PauseOp>> {
    ontology_enabled_operations(
        pause_transitions(),
        status,
        ALL_PAUSE_OPS,
        &(),
        pause_deny_reason,
    )
}

pub fn evaluate_pause_transition(status: PauseStatus, op: PauseOp) -> Result<PauseStatus, String> {
    ontology_evaluate_transition(pause_transitions(), status, op, &(), pause_deny_reason)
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
