use ha_operators::status_projection_op::is_execution_active_task_status;
use ha_operators::shared_chips::shared_task_lifecycle_flags;
use ha_types::TaskStatus;

#[test]
fn whitebox_execution_active_is_narrower_than_lifecycle_live() {
    for status in [
        TaskStatus::Created,
        TaskStatus::Waiting,
        TaskStatus::Blocked,
        TaskStatus::ReadyForReview,
    ] {
        assert!(shared_task_lifecycle_flags(status).is_live);
        assert!(!is_execution_active_task_status(status));
    }
    for status in [TaskStatus::Queued, TaskStatus::Running] {
        assert!(shared_task_lifecycle_flags(status).is_live);
        assert!(is_execution_active_task_status(status));
    }
    for status in [TaskStatus::Succeeded, TaskStatus::Stopped, TaskStatus::Failed] {
        assert!(!shared_task_lifecycle_flags(status).is_live);
        assert!(!is_execution_active_task_status(status));
    }
}