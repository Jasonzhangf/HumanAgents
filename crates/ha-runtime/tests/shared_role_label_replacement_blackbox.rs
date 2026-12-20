use ha_operators::shared_chips::shared_task_card_summary;
use ha_types::{SubagentRole, TaskSnapshot};

#[test]
fn blackbox_task_card_role_label_matches_ui_role_vocabulary() {
    let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": "task-audit",
        "title": "audit task",
        "directive": "test",
        "status": "running",
        "ownerEpoch": 1,
        "turnCount": 0,
        "createdAt": "2026-12-20T00:00:00Z",
        "updatedAt": "2026-12-20T00:00:00Z",
    }))
    .expect("task snapshot");
    snap.current_owner = Some("proj-a:implicit".into());
    snap.subagent_role = Some(SubagentRole::Auditor);

    let card = shared_task_card_summary(&snap);
    assert_eq!(card.role_label, "auditor");
}