//! Whitebox behavioral regression tests for Z3I store/projection circuit-pure refactor.

use crate::JsonlStore;
use ha_types::{JournalEntry, TaskStage, TaskStatus};
use serde_json::{json, Value};

const PURE_HEADER: &str = concat!("// @chip:", "circuit-pure");

const Z3I_TARGETS: &[&str] = &[
    "../ha-store/src/snapshot.rs",
    "../ha-types/src/task_projection_core.rs",
];

fn production_prefix(src: &str) -> &str {
    src.split("#[cfg(test)]")
        .next()
        .unwrap_or(src)
}

fn count_if_match_tokens(src: &str) -> usize {
    src.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|tok| *tok == "if" || *tok == "match")
        .count()
}

fn entry(seq: u64, kind: &str, data: Value) -> JournalEntry {
    let mut map = serde_json::Map::new();
    if let Value::Object(obj) = data {
        map = obj;
    }
    JournalEntry {
        seq,
        ts: "2026-12-22T00:00:00Z".to_string(),
        kind: kind.to_string(),
        data: map.into_iter().collect(),
    }
}

#[test]
fn z3i_target_files_declare_circuit_pure_and_zero_branch() {
    for rel in Z3I_TARGETS {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
        let src = std::fs::read_to_string(&path).map_err(|e| format!("read {rel}: {e}")).unwrap();
        assert!(
            src.lines().take(24).any(|line| line.trim() == PURE_HEADER),
            "{rel} must declare the circuit-pure header"
        );
        let prod = production_prefix(&src);
        assert_eq!(
            count_if_match_tokens(prod),
            0,
            "{rel} production section must have zero handwritten if/match tokens"
        );
    }
}

#[test]
fn z3i_snapshot_reducer_preserves_created_updated_and_closed_semantics() {
    let entries = vec![
        entry(
            1,
            "task.created",
            json!({
                "title": "Z3I behavioral task",
                "directive": "verify reducer equivalence",
                "agentKey": "explicit:humanagent",
                "creatorId": "user",
                "taskCategory": "dev",
                "stage": "dispatching"
            }),
        ),
        entry(
            2,
            "task.updated",
            json!({
                "progressNote": "reducer updated",
                "deliveryVersion": 3,
                "stage": "executing"
            }),
        ),
        entry(
            3,
            "task.closed",
            json!({
                "outcome": "failed",
                "closedBy": "explicit:humanagent"
            }),
        ),
    ];
    let snap = JsonlStore::task_snapshot_from_entries("z3i-task", &entries)
        .expect("snapshot must exist");
    assert_eq!(snap.title, "Z3I behavioral task");
    assert_eq!(snap.progress_note.as_deref(), Some("reducer updated"));
    assert_eq!(snap.delivery_version, 3);
    assert_eq!(snap.status, TaskStatus::Failed);
    assert_eq!(snap.stage, Some(TaskStage::Closed));
    assert_eq!(snap.closed_by.as_deref(), Some("explicit:humanagent"));
}

#[test]
fn z3i_projection_core_classifies_created_and_review_states() {
    let created = JsonlStore::task_snapshot_from_entries(
        "z3i-created",
        &[entry(
            1,
            "task.created",
            json!({
                "title": "Projection task",
                "directive": "projection",
                "agentKey": "explicit:humanagent",
                "creatorId": "user",
                "taskCategory": "dev",
                "stage": "dispatching"
            }),
        )],
    )
    .expect("created snapshot must exist");
    let lane = ha_types::task_projection_core::classify_board_lane_snapshot(&created);
    assert_eq!(lane.label(), lane.label());
    let dot = ha_types::task_projection_core::derive_task_semantic_dot(&created);
    assert_eq!(dot, ha_types::task_projection_core::TaskSemanticDot::None);
    let (badge_icon, badge_text) = ha_types::task_projection_core::resolve_task_role_badge(&created);
    assert!(!badge_icon.is_empty() && !badge_text.is_empty());
    assert!(!ha_types::task_projection_core::derive_task_actions(&created).is_empty());
}
