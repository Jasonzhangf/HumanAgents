//! Pure FSM Operator for Task Checklist `PlanStep` lifecycle (`Pending | InProgress | Edited | Done | Skipped | Removed`).

use super::EnabledOp;
use ha_types::PlanStepStatus;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStepOp {
    Start,
    Edit,
    Complete,
    Skip,
    Remove,
}

fn is_plan_step_open(status: &PlanStepStatus) -> bool {
    matches!(
        status,
        PlanStepStatus::Pending | PlanStepStatus::InProgress | PlanStepStatus::Edited
    )
}

/// Pure isolated operation-enablement table for `PlanStepStatus`.
pub fn enabled_plan_step_operations(status: &PlanStepStatus) -> Vec<EnabledOp<PlanStepOp>> {
    let open = is_plan_step_open(status);
    vec![
        if matches!(status, PlanStepStatus::Pending | PlanStepStatus::Edited) {
            EnabledOp::allow(PlanStepOp::Start)
        } else {
            EnabledOp::deny(PlanStepOp::Start, "仅待执行或已修订步骤可开始执行")
        },
        if *status == PlanStepStatus::Pending {
            EnabledOp::allow(PlanStepOp::Edit)
        } else {
            EnabledOp::deny(PlanStepOp::Edit, "仅待执行步骤可标记为已修订")
        },
        if open {
            EnabledOp::allow(PlanStepOp::Complete)
        } else {
            EnabledOp::deny(PlanStepOp::Complete, "步骤已处于终态")
        },
        if open {
            EnabledOp::allow(PlanStepOp::Skip)
        } else {
            EnabledOp::deny(PlanStepOp::Skip, "步骤已处于终态")
        },
        if *status != PlanStepStatus::Removed {
            EnabledOp::allow(PlanStepOp::Remove)
        } else {
            EnabledOp::deny(PlanStepOp::Remove, "步骤已移除")
        },
    ]
}

/// Pure deterministic transition evaluator for `PlanStepStatus`.
pub fn evaluate_plan_step_transition(
    status: &PlanStepStatus,
    op: PlanStepOp,
) -> Result<PlanStepStatus, String> {
    let ops = enabled_plan_step_operations(status);
    if let Some(entry) = ops.into_iter().find(|o| o.op == op) {
        if !entry.enabled {
            return Err(entry
                .reason
                .unwrap_or_else(|| format!("[PlanStepFSM 拒绝] 状态 {:?} 不允许执行 {:?}", status, op)));
        }
    }
    Ok(match op {
        PlanStepOp::Start => PlanStepStatus::InProgress,
        PlanStepOp::Edit => PlanStepStatus::Edited,
        PlanStepOp::Complete => PlanStepStatus::Done,
        PlanStepOp::Skip => PlanStepStatus::Skipped,
        PlanStepOp::Remove => PlanStepStatus::Removed,
    })
}

/// Pure terminal-reconciliation helper: maps an open step on task termination to `Done` (succeeded)
/// or `Skipped` (non-succeeded), leaving already-terminal steps untouched.
pub fn reconcile_plan_step_on_task_terminal(
    status: &PlanStepStatus,
    task_succeeded: bool,
) -> Option<PlanStepStatus> {
    let op = if task_succeeded {
        PlanStepOp::Complete
    } else {
        PlanStepOp::Skip
    };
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
