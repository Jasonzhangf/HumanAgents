//! Shared `#[cfg(test)]` fixtures for `ha-operators` unit tests.
//! Consolidates duplicated `mk_task` / `sample_task` builders across subject modules.

use ha_types::{TaskSnapshot, TaskStatus};

pub(crate) fn mk_task(id: &str, project_id: &str, status: TaskStatus) -> TaskSnapshot {
    let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": id,
        "title": format!("Task {id}"),
        "directive": "do work",
        "ownerEpoch": 1,
        "status": "queued",
        "turnCount": 0,
        "createdAt": "2026-12-15T00:00:00Z",
        "updatedAt": "2026-12-15T00:00:00Z",
    }))
    .expect("valid test TaskSnapshot fixture");
    snap.project_id = Some(project_id.to_string());
    snap.status = status;
    snap
}
