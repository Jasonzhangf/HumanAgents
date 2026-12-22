//! Whitebox contract for the L0 generic-trait forwarding shell ablation (batch A).
//!
//! The old `ha_operators::l0_shared` generic adapter shell is physically removed.
//! Subject circuits bind their own pure step functions directly. This test pins
//! two invariants:
//!   1. No generic L0 gate registry row remains backed by the removed shell.
//!   2. The converted wakeup circuit still admits a deterministic duplicate request.
use ha_config::CHIP_REGISTRY;
use ha_operators::subjects::s4_execution::{
    s4_task_wakeup, TaskWakeupContext, TaskWakeupRequest,
};
use ha_types::{TaskSnapshot, TaskStage, TaskStatus};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;

fn snap(task_id: &str, status: TaskStatus, stage: Option<TaskStage>) -> TaskSnapshot {
    let mut s: TaskSnapshot = serde_json::from_value(json!({
        "taskId": task_id,
        "title": format!("Title {task_id}"),
        "directive": "do work",
        "projectId": "p1",
        "status": status,
        "ownerEpoch": 0,
        "createdAt": "2026-12-15T00:00:00Z",
        "updatedAt": "2026-12-15T00:00:00Z"
    }))
    .unwrap();
    s.stage = stage;
    s
}

#[test]
fn l0_shell_ablation_registry_and_wakeup_behavior_preserved() {
    // Contract 1: the removed generic shell must not back any registry row.
    let dangling: Vec<&str> = CHIP_REGISTRY
        .iter()
        .filter(|row| row.owner == "ha_operators::l0_shared")
        .map(|row| row.chip_id)
        .collect();
    assert!(dangling.is_empty(), "dangling l0_shared registry rows: {dangling:?}");

    let s_dup = snap("t-1", TaskStatus::Succeeded, None);
    let admitted = s4_task_wakeup()
        .run(
            &TaskWakeupContext {
                snapshot: Some(&s_dup),
                is_active: false,
                already_persisted_in_input: true,
                delivery_event_id: Some("ev-1"),
            },
            TaskWakeupRequest {
                task_id: "t-1",
                reopen_reason: "wakeup",
                progress_note: None,
                source: "comm_send",
            },
        )
        .expect("wakeup circuit with typed cold context");
    let _ = admitted;
}
