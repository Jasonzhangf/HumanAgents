use ha_types::{SubagentRole, TaskStage, TaskStatus};

#[test]
fn task_wire_alias_tables_roundtrip_every_variant_and_reject_unknown() {
    for status in [
        TaskStatus::Created,
        TaskStatus::Queued,
        TaskStatus::Running,
        TaskStatus::Waiting,
        TaskStatus::Blocked,
        TaskStatus::ReadyForReview,
        TaskStatus::Succeeded,
        TaskStatus::Stopped,
        TaskStatus::Failed,
    ] {
        let wire = serde_json::to_value(status).expect("serialize TaskStatus");
        let raw = wire.as_str().expect("TaskStatus wire string");
        assert_eq!(TaskStatus::parse_loose(raw), Some(status));
    }
    assert_eq!(TaskStatus::parse_loose(" ReadyForReview "), Some(TaskStatus::ReadyForReview));
    assert_eq!(TaskStatus::parse_loose("teleporting"), None);

    for stage in [
        TaskStage::Dispatching,
        TaskStage::Executing,
        TaskStage::WaitingUser,
        TaskStage::BlockedEscalated,
        TaskStage::ReadyForReview,
        TaskStage::Closed,
    ] {
        let wire = serde_json::to_value(stage).expect("serialize TaskStage");
        let raw = wire.as_str().expect("TaskStage wire string");
        assert_eq!(TaskStage::parse_loose(raw), Some(stage));
    }
    assert_eq!(TaskStage::parse_loose("in_progress"), Some(TaskStage::Executing));
    assert_eq!(TaskStage::parse_loose("unknown_stage"), None);

    for role in [
        SubagentRole::Worker,
        SubagentRole::Reviewer,
        SubagentRole::Auditor,
        SubagentRole::TechMaster,
    ] {
        let wire = serde_json::to_value(role).expect("serialize SubagentRole");
        let raw = wire.as_str().expect("SubagentRole wire string");
        assert_eq!(SubagentRole::parse_loose(raw), Some(role));
    }
    assert_eq!(SubagentRole::parse_loose("planner"), Some(SubagentRole::Worker));
    assert_eq!(SubagentRole::parse_loose("ghost"), None);
}
