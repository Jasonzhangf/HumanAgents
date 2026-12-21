use ha_operators::fsm::board_fsm_op::classify_board_lane;
use ha_operators::shared_chips::{
    shared_actor_role_identity, shared_main_session_classifier, shared_task_card_summary,
    shared_task_lifecycle_flags,
};
use ha_types::task_projection_core::BoardLane;
use ha_types::{TaskSnapshot, TaskStatus};
use serde_json::json;

fn snap(status: &str, agent_key: &str) -> TaskSnapshot {
    serde_json::from_value(json!({
        "taskId": "t-bb",
        "title": "Blackbox",
        "directive": "run",
        "agentKey": agent_key,
        "ownerEpoch": 1,
        "status": status,
        "createdAt": "2026-12-21T00:00:00Z",
        "updatedAt": "2026-12-21T00:00:00Z"
    }))
    .unwrap()
}

#[test]
fn blackbox_backend_projection_and_shared_core_agree_on_public_api() {
    let s = snap("ready_for_review", "proj-1:explicit");
    let lane: BoardLane = classify_board_lane(&s);
    assert_eq!(lane, BoardLane::ReadyForReview);
    assert_eq!(
        shared_task_lifecycle_flags(TaskStatus::Running).is_live,
        ha_types::task_projection_core::task_lifecycle_flags(TaskStatus::Running).is_live
    );
    let card = shared_task_card_summary(&s);
    assert_eq!(card.role_label, "explicit");
    assert!(card.is_control_plane);
    assert!(shared_main_session_classifier(&s));
    assert!(shared_actor_role_identity("proj-1:explicit", None, false).is_control_plane);
}
