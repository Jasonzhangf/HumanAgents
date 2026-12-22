// @chip:circuit-pure
//! Pure Ontology-Bound FSM Operator for Task Checklist `PlanStep` lifecycle (`Pending | InProgress | Edited | Done | Skipped | Removed`).

use super::table_engine::{
    declare_ontology_transitions, ontology_evaluate_transition, TransitionRule,
};
use ha_types::PlanStepStatus;
use pipeline_runtime::operators::{cmp, mux};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStepOp {
    Start,
    Edit,
    Complete,
    Skip,
    Remove,
}

// @table:transitions object=PlanStep module=plan-step initial=Pending,Failed terminal=Done,Skipped,Removed
pub(crate) const PLAN_STEP_TRANSITIONS: &[TransitionRule<PlanStepStatus, PlanStepOp>] = &[
    TransitionRule::new(
        PlanStepStatus::Pending,
        PlanStepOp::Start,
        PlanStepStatus::InProgress,
    ),
    TransitionRule::new(
        PlanStepStatus::Edited,
        PlanStepOp::Start,
        PlanStepStatus::InProgress,
    ),
    TransitionRule::new(
        PlanStepStatus::Pending,
        PlanStepOp::Edit,
        PlanStepStatus::Edited,
    ),
    TransitionRule::new(
        PlanStepStatus::Pending,
        PlanStepOp::Complete,
        PlanStepStatus::Done,
    ),
    TransitionRule::new(
        PlanStepStatus::InProgress,
        PlanStepOp::Complete,
        PlanStepStatus::Done,
    ),
    TransitionRule::new(
        PlanStepStatus::Edited,
        PlanStepOp::Complete,
        PlanStepStatus::Done,
    ),
    TransitionRule::new(
        PlanStepStatus::Pending,
        PlanStepOp::Skip,
        PlanStepStatus::Skipped,
    ),
    TransitionRule::new(
        PlanStepStatus::InProgress,
        PlanStepOp::Skip,
        PlanStepStatus::Skipped,
    ),
    TransitionRule::new(
        PlanStepStatus::Edited,
        PlanStepOp::Skip,
        PlanStepStatus::Skipped,
    ),
    TransitionRule::new(
        PlanStepStatus::Pending,
        PlanStepOp::Remove,
        PlanStepStatus::Removed,
    ),
    TransitionRule::new(
        PlanStepStatus::InProgress,
        PlanStepOp::Remove,
        PlanStepStatus::Removed,
    ),
    TransitionRule::new(
        PlanStepStatus::Done,
        PlanStepOp::Remove,
        PlanStepStatus::Removed,
    ),
    TransitionRule::new(
        PlanStepStatus::Edited,
        PlanStepOp::Remove,
        PlanStepStatus::Removed,
    ),
    TransitionRule::new(
        PlanStepStatus::Failed,
        PlanStepOp::Remove,
        PlanStepStatus::Removed,
    ),
    TransitionRule::new(
        PlanStepStatus::Skipped,
        PlanStepOp::Remove,
        PlanStepStatus::Removed,
    ),
];

declare_ontology_transitions!(
    pub(crate) fn plan_step_transitions("Task", PLAN_STEP_TRANSITIONS: TransitionRule<PlanStepStatus, PlanStepOp>)
);

fn plan_step_deny_reason(_status: PlanStepStatus, op: PlanStepOp) -> &'static str {
    mux::mux2(
        cmp::eq(op, PlanStepOp::Start),
        "仅待执行或已修订步骤可开始执行",
        mux::mux2(
            cmp::eq(op, PlanStepOp::Edit),
            "仅待执行步骤可标记为已修订",
            mux::mux2(
                cmp::eq(op, PlanStepOp::Remove),
                "步骤已移除",
                "步骤已处于终态",
            ),
        ),
    )
}

/// Pure ontology-bound deterministic transition evaluator for `PlanStepStatus`.
pub fn evaluate_plan_step_transition(
    status: &PlanStepStatus,
    op: PlanStepOp,
) -> Result<PlanStepStatus, String> {
    ontology_evaluate_transition(
        plan_step_transitions(),
        *status,
        op,
        &(),
        plan_step_deny_reason,
    )
}

/// Pure terminal-reconciliation helper: maps an open step on task termination to `Done` (succeeded)
/// or `Skipped` (non-succeeded), leaving already-terminal steps untouched.
pub fn reconcile_plan_step_on_task_terminal(
    status: &PlanStepStatus,
    task_succeeded: bool,
) -> Option<PlanStepStatus> {
    let op = mux::mux2(task_succeeded, PlanStepOp::Complete, PlanStepOp::Skip);
    evaluate_plan_step_transition(status, op).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_step_fsm_enforces_open_transitions_and_terminal_reconciliation() {
        assert_eq!(
            evaluate_plan_step_transition(&PlanStepStatus::Pending, PlanStepOp::Edit).unwrap(),
            PlanStepStatus::Edited
        );
        assert_eq!(
            reconcile_plan_step_on_task_terminal(&PlanStepStatus::InProgress, true),
            Some(PlanStepStatus::Done)
        );
        assert_eq!(
            reconcile_plan_step_on_task_terminal(&PlanStepStatus::Pending, false),
            Some(PlanStepStatus::Skipped)
        );
        assert_eq!(
            reconcile_plan_step_on_task_terminal(&PlanStepStatus::Done, false),
            None
        );
        assert_eq!(
            reconcile_plan_step_on_task_terminal(&PlanStepStatus::Removed, true),
            None
        );
    }
}
