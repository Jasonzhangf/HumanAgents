use ha_operators::shared_chips::shared_task_in_project_scope;
use ha_types::TaskSnapshot;

fn snapshot(project_id: Option<&str>, creator_id: Option<&str>) -> TaskSnapshot {
    let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": "task-scope-1",
        "title": "scope task",
        "directive": "test",
        "status": "queued",
        "ownerEpoch": 1,
        "turnCount": 0,
        "createdAt": "2026-12-20T00:00:00Z",
        "updatedAt": "2026-12-20T00:00:00Z",
    }))
    .expect("task snapshot");
    snap.project_id = project_id.map(ToString::to_string);
    snap.creator_id = creator_id.map(ToString::to_string);
    snap
}

#[test]
fn blackbox_shared_project_scope_rejects_global_task_for_project_query() {
    let global_task = snapshot(Some("global"), Some("proj-a:implicit"));
    assert!(!shared_task_in_project_scope(&global_task, "proj-a"));
}

#[test]
fn blackbox_shared_project_scope_attributes_creator_when_task_project_missing() {
    let task = snapshot(None, Some("proj-a:implicit"));
    assert!(shared_task_in_project_scope(&task, "proj-a"));
}
