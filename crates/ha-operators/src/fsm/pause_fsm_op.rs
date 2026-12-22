// @chip:circuit-pure
//! Pure Ontology-Bound FSM Operator for Project & Agent Inference Pause/Resume (`Active <-> Paused`).

use super::table_engine::{
    declare_ontology_transitions, ontology_evaluate_transition, TransitionRule,
};
use pipeline_runtime::operators::{cmp, mux};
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

pub(crate) const PAUSE_TRANSITIONS: &[TransitionRule<PauseStatus, PauseOp>] = &[
    TransitionRule::new(PauseStatus::Active, PauseOp::Pause, PauseStatus::Paused),
    TransitionRule::new(PauseStatus::Paused, PauseOp::Resume, PauseStatus::Active),
];

declare_ontology_transitions!(
    pub(crate) fn pause_transitions("PauseAndGateState", PAUSE_TRANSITIONS: TransitionRule<PauseStatus, PauseOp>)
);

fn pause_deny_reason(_status: PauseStatus, op: PauseOp) -> &'static str {
    mux::mux2(
        cmp::eq(op, PauseOp::Pause),
        "当前已处于暂停态",
        "当前未处于暂停态",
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
