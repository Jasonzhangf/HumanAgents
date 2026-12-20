use ha_operators::shared_chips::shared_task_card_summary;
use ha_types::{SubagentRole, TaskSnapshot, TaskStatus};

fn snapshot(task_id: &str, status: TaskStatus) -> TaskSnapshot {
    let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": task_id,
        "title": "role task",
        "directive": "test",
        "status": status,
        "ownerEpoch": 1,
        "turnCount": 0,
        "createdAt": "2026-12-20T00:00:00Z",
        "updatedAt": "2026-12-20T00:00:00Z",
    }))
    .expect("task snapshot");
    snap.status = status;
    snap
}

#[test]
fn whitebox_shared_task_card_role_label_covers_auditor_subagent() {
    let mut snap = snapshot("t-audit", TaskStatus::Running);
    snap.current_owner = Some("proj-a:implicit".into());
    snap.subagent_role = Some(SubagentRole::Auditor);
    assert_eq!(shared_task_card_summary(&snap).role_label, "auditor");
}

#[test]
fn whitebox_shared_task_card_role_label_prefers_current_owner_slot() {
    let mut snap = snapshot("t-patrol", TaskStatus::Running);
    snap.agent_key = Some("proj-a:explicit".into());
    snap.current_owner = Some("proj-a:patrol".into());
    assert_eq!(shared_task_card_summary(&snap).role_label, "patrol");
}