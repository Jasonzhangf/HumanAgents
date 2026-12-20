use ha_operators::status_projection_op::is_execution_active_task_status;
use ha_types::TaskStatus;

#[test]
fn blackbox_execution_active_status_only_counts_queued_and_running() {
    assert!(is_execution_active_task_status(TaskStatus::Queued));
    assert!(is_execution_active_task_status(TaskStatus::Running));
    assert!(!is_execution_active_task_status(TaskStatus::Created));
    assert!(!is_execution_active_task_status(TaskStatus::Waiting));
    assert!(!is_execution_active_task_status(TaskStatus::Blocked));
    assert!(!is_execution_active_task_status(TaskStatus::ReadyForReview));
}