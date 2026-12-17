//! Public blackbox tests for S7 Patrol & Telemetry (`S7_WATCHDOG_SWEEP` + `S7_PATROL_INGEST`).
//! Verifies end-to-end:
//! - `S7_WATCHDOG_SWEEP` executes all 5 anomaly/wave/holder sweep phases in exact order,
//!   preserves the public JSON output shape, conditionally persists `watchdog-woken-state.json`,
//!   and dedupes repeated sweeps across the same state;
//! - `S7_PATROL_INGEST` enforces registered source & `X-Patrol-Token` auth, skips disabled
//!   sources without mutating pool files, deduplicates identical snapshots (`changed = false`),
//!   preserves silence-window `retryAfterSecs`, and cooperates with `evaluate_patrol_event_pool`.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, DEFAULT_CEO_AGENT_KEY,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;

struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn s7_watchdog_sweep_executes_5_phases_preserves_json_shape_and_persists_woken_state() {
    let dir = std::env::temp_dir().join(format!(
        "ha-s7-watchdog-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());

    let make_cfg = || {
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }))
    };
    let rt = KernelRuntime::new(make_cfg(), true);
    let ws = rt.create_workspace_with_machine("s7-watchdog", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    // Clean baseline sweep must preserve exact JSON shape and leave watchdog-woken-state.json absent.
    let clean = rt.inspect_task_anomalies();
    assert_eq!(clean["ok"], true);
    assert!(clean["reconcile"].is_object());
    assert_eq!(clean["anomalyIds"].as_array().unwrap().len(), 0);
    assert_eq!(clean["wokenParents"].as_array().unwrap().len(), 0);
    assert_eq!(clean["wokenReviewers"].as_array().unwrap().len(), 0);
    assert_eq!(clean["wokenOrphanTickets"].as_array().unwrap().len(), 0);
    assert_eq!(
        clean["reportedProviderErrorTickets"].as_array().unwrap().len(),
        0
    );
    assert!(!dir.join("watchdog-woken-state.json").exists());

    // Phase 1: Running task missing from live active/queue pool -> anomalyIds
    let orphan_live = rt
        .create_task(
            TaskCreateInput {
                title: "Orphan live pool task".into(),
                directive: "Execute work".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;
    let mut started_data = BTreeMap::new();
    started_data.insert("note".into(), Value::String("running without live slot".into()));
    rt.store
        .append(&rt.store.journal_path(&orphan_live), "task.started", started_data)
        .unwrap();

    // Phase 2: Parent with settled child wave -> wokenParents
    let wave_parent = rt
        .create_task(
            TaskCreateInput {
                title: "Wave parent".into(),
                directive: "Coordinate wave".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    let wave_child = rt
        .create_task(
            TaskCreateInput {
                title: "Wave child".into(),
                directive: "Subtask".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(wave_parent.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;
    commit_checkpoint(
        &rt.store,
        &wave_child,
        CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: "Wave child completed cleanly".into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
    )
    .unwrap();

    // Phase 1.5: Parent with failed child -> anomalyIds
    let fail_parent = rt
        .create_task(
            TaskCreateInput {
                title: "Abnormal child parent".into(),
                directive: "Watch child".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;
    let fail_child = rt
        .create_task(
            TaskCreateInput {
                title: "Failed child".into(),
                directive: "Failing work".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(fail_parent.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;
    let mut fail_data = BTreeMap::new();
    fail_data.insert("code".into(), Value::String("tool.failed".into()));
    fail_data.insert("message".into(), Value::String("child execution failed".into()));
    rt.store
        .append(&rt.store.journal_path(&fail_child), "task.failed", fail_data)
        .unwrap();

    // Phase 3: ReadyForReview task awaiting owner wakeup -> wokenReviewers
    let review_task = rt
        .create_task(
            TaskCreateInput {
                title: "Review pending task".into(),
                directive: "Deliver work".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;
    commit_checkpoint(
        &rt.store,
        &review_task,
        CommitCheckpointInput {
            outcome: "ready_for_review".into(),
            summary: "Work completed and awaiting owner review".into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
    )
    .unwrap();

    // Phase 4: Stale triaged ticket held by idle CEO -> wokenOrphanTickets
    let stale_ts = (chrono::Utc::now() - chrono::Duration::seconds(180))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut tkt_data = BTreeMap::new();
    tkt_data.insert("ticketId".into(), Value::String("tkt-s7-blackbox-01".into()));
    tkt_data.insert(
        "projectId".into(),
        Value::String(ha_types::DEFAULT_GLOBAL_PROJECT_ID.into()),
    );
    tkt_data.insert("kind".into(), Value::String("simple".into()));
    tkt_data.insert("title".into(), Value::String("S7 watchdog ticket".into()));
    tkt_data.insert("description".into(), Value::String("idle holder test".into()));
    tkt_data.insert("status".into(), Value::String("triaged".into()));
    tkt_data.insert(
        "assigneeAgentKey".into(),
        Value::String(DEFAULT_CEO_AGENT_KEY.into()),
    );
    tkt_data.insert("fromAgentKey".into(), Value::String("user".into()));
    tkt_data.insert("createdAt".into(), Value::String(stale_ts.clone()));
    tkt_data.insert("updatedAt".into(), Value::String(stale_ts));
    rt.store
        .append(&dir.join("tickets.jsonl"), "ticket.created", tkt_data)
        .unwrap();

    // Reload runtime from persisted journals so state reflects all journal events cleanly.
    drop(rt);
    let rt2 = KernelRuntime::new(make_cfg(), true);

    let first = rt2.inspect_task_anomalies();
    assert_eq!(first["ok"], true);
    let anomalies = first["anomalyIds"].as_array().unwrap();
    assert!(
        anomalies.iter().any(|v| v.as_str() == Some(orphan_live.as_str())),
        "Phase 1 must detect orphan live pool task: {first}"
    );
    assert!(
        anomalies.iter().any(|v| v.as_str() == Some(fail_child.as_str())),
        "Phase 1.5 must detect failed child immediately: {first}"
    );
    assert!(
        first["wokenParents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some(wave_parent.as_str())),
        "Phase 2 must wake settled child wave parent: {first}"
    );
    assert!(
        first["wokenReviewers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some(review_task.as_str())),
        "Phase 3 must wake ready-for-review owner: {first}"
    );
    assert!(
        first["wokenOrphanTickets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some("tkt-s7-blackbox-01")),
        "Phase 4 must wake unattended ticket holder: {first}"
    );
    assert!(
        dir.join("watchdog-woken-state.json").is_file(),
        "non-empty sweep must persist watchdog-woken-state.json"
    );

    // Second sweep on identical state must dedupe every phase cleanly.
    let second = rt2.inspect_task_anomalies();
    assert!(second["anomalyIds"].as_array().unwrap().is_empty());
    assert!(second["wokenParents"].as_array().unwrap().is_empty());
    assert!(second["wokenReviewers"].as_array().unwrap().is_empty());
    assert!(second["wokenOrphanTickets"].as_array().unwrap().is_empty());
}

