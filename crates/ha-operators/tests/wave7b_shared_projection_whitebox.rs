use ha_types::task_projection_core::{
    actor_role_identity, classify_board_lane_snapshot, classify_task_timeline_bucket,
    derive_task_actions, derive_task_semantic_dot, resolve_task_role_badge, task_lifecycle_flags,
    ActorRoleIdentity, BoardLane, TaskSemanticDot, TaskTimelineBucket, UiTaskAction,
};
use ha_types::{SubagentRole, TaskSnapshot, TaskStatus};
use serde_json::json;

fn snap(status: &str, role: Option<&str>) -> TaskSnapshot {
    let mut v = json!({
        "taskId": "t-w7b",
        "title": "Wave 7B",
        "directive": "run",
        "agentKey": "proj-1:explicit",
        "ownerEpoch": 1,
        "status": status,
        "createdAt": "2026-12-21T00:00:00Z",
        "updatedAt": "2026-12-21T00:00:00Z"
    });
    if let Some(r) = role {
        v["subagentRole"] = json!(r);
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn whitebox_shared_projection_core_lifecycle_and_board_lane_are_single_source() {
    for status in [
        TaskStatus::Created,
        TaskStatus::Queued,
        TaskStatus::Running,
        TaskStatus::Waiting,
        TaskStatus::Blocked,
        TaskStatus::ReadyForReview,
    ] {
        let flags = task_lifecycle_flags(status);
        assert!(flags.is_live, "{status:?}");
        assert!(!flags.is_terminal, "{status:?}");
    }
    let succeeded = task_lifecycle_flags(TaskStatus::Succeeded);
    assert!(succeeded.is_terminal && succeeded.is_closed_success);
    let failed = task_lifecycle_flags(TaskStatus::Failed);
    assert!(failed.is_terminal && failed.is_failed_or_cancelled);

    assert_eq!(classify_board_lane_snapshot(&snap("running", None)), BoardLane::Running);
    assert_eq!(
        classify_board_lane_snapshot(&snap("ready_for_review", None)),
        BoardLane::ReadyForReview
    );
    assert_eq!(classify_board_lane_snapshot(&snap("stopped", None)), BoardLane::Completed);
    assert_eq!(BoardLane::Running.label(), "执行中");
    let mut closed_stage_running = snap("running", None);
    closed_stage_running.stage = Some(ha_types::TaskStage::Closed);
    assert_eq!(
        classify_board_lane_snapshot(&closed_stage_running),
        BoardLane::Completed
    );
}

#[test]
fn whitebox_shared_projection_core_role_bucket_tree_and_actions() {
    let ceo = actor_role_identity("global:ceo", None, false);
    assert!(ceo.is_ceo && ceo.is_control_plane);
    let explicit = actor_role_identity("proj-1:explicit", None, false);
    assert!(explicit.is_explicit && explicit.is_control_plane);
    let tech_master = actor_role_identity("proj-1:tech_master", None, false);
    assert!(tech_master.is_control_plane);
    for (key, role, design) in [
        ("proj-1:implicit", None, false),
        ("proj-1:implicit", Some(SubagentRole::Worker), false),
        ("proj-1:implicit", Some(SubagentRole::Reviewer), false),
        ("proj-1:implicit", None, true),
        ("proj-1:memory", None, false),
        ("proj-1:patrol", None, false),
    ] {
        let id = actor_role_identity(key, role, design);
        assert!(!id.is_control_plane, "{key} {role:?} {design}");
    }
    assert!(actor_role_identity("proj-1:implicit", Some(SubagentRole::Reviewer), false).is_reviewer);

    let blocked = snap("blocked", None);
    assert_eq!(classify_task_timeline_bucket(&blocked), TaskTimelineBucket::Attention);
    assert_eq!(derive_task_semantic_dot(&blocked), TaskSemanticDot::Abnormal);
    assert_eq!(resolve_task_role_badge(&snap("running", Some("worker"))).1, "Worker");
    assert!(derive_task_actions(&blocked).contains(&UiTaskAction::InspectSession));

    let _: ActorRoleIdentity = actor_role_identity("global:ceo", None, false);
}
