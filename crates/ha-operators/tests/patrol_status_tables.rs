use ha_operators::fsm::patrol_fsm_op::{
    classify_patrol_task_outcome, is_patrol_task_active_status, PatrolRunOutcomeClass,
};
use ha_types::{TaskStage, TaskStatus};

const ALL_STATUSES: [TaskStatus; 9] = [
    TaskStatus::Created,
    TaskStatus::Queued,
    TaskStatus::Running,
    TaskStatus::Waiting,
    TaskStatus::Blocked,
    TaskStatus::ReadyForReview,
    TaskStatus::Succeeded,
    TaskStatus::Stopped,
    TaskStatus::Failed,
];

#[test]
fn every_task_status_is_covered_by_patrol_tables_without_panicking() {
    for status in ALL_STATUSES {
        for stage in [Some(TaskStage::Executing), Some(TaskStage::Closed), None] {
            let _ = classify_patrol_task_outcome(stage, status);
            let _ = is_patrol_task_active_status(false, stage, status);
        }
    }
}

#[test]
fn ready_for_review_is_non_terminal_and_not_live_active() {
    assert_eq!(
        classify_patrol_task_outcome(Some(TaskStage::ReadyForReview), TaskStatus::ReadyForReview),
        PatrolRunOutcomeClass::NonTerminal
    );
    assert_eq!(
        classify_patrol_task_outcome(Some(TaskStage::Closed), TaskStatus::ReadyForReview),
        PatrolRunOutcomeClass::Succeeded
    );
    assert!(is_patrol_task_active_status(
        false,
        Some(TaskStage::ReadyForReview),
        TaskStatus::ReadyForReview
    ));
}
