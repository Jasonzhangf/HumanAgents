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
use ha_operators::patrol_pool_op::{PatrolEventIngestPayload, PatrolSourceConfig};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, InboxCategory,
    InboxPriority, DEFAULT_CEO_AGENT_KEY,
};
use serde_json::{json, Value};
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
    let ws = rt.create_workspace("s7-watchdog", ws_dir.to_str().unwrap());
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

#[tokio::test]
async fn s7_patrol_ingest_enforces_auth_diff_silence_and_recovery_end_to_end() {
    let dir = std::env::temp_dir().join(format!(
        "ha-s7-patrol-ingest-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace("s7-patrol", ws_dir.to_str().unwrap());
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);

    // 1. Unregistered source fails closed with "未注册".
    let unregistered_err = rt
        .ingest_patrol_event(
            Some("any-token"),
            PatrolEventIngestPayload {
                source_id: "unknown-src".into(),
                dedup_key: None,
                status: Some("alert".into()),
                severity: Some("P1".into()),
                summary: Some("probe fail".into()),
                fingerprint: None,
                metrics: None,
            },
        )
        .unwrap_err();
    assert!(unregistered_err.to_string().contains("未注册"));

    // Register disabled source -> returns accepted=false without pooling.
    rt.upsert_patrol_source(PatrolSourceConfig {
        source_id: "disabled-src".into(),
        project_id: proj_id.clone(),
        target_agent_key: explicit_key.clone(),
        token: "disabled-token-123".into(),
        silence_secs: 3600,
        min_priority_when_busy: InboxPriority::P0,
        min_priority_when_idle: InboxPriority::P1,
        enabled: false,
        description: "disabled".into(),
        updated_at: String::new(),
    })
    .unwrap();
    let skipped = rt
        .ingest_patrol_event(
            None,
            PatrolEventIngestPayload {
                source_id: "disabled-src".into(),
                dedup_key: None,
                status: Some("alert".into()),
                severity: Some("P0".into()),
                summary: Some("ignored".into()),
                fingerprint: None,
                metrics: None,
            },
        )
        .unwrap();
    assert_eq!(skipped["accepted"], false);
    assert_eq!(skipped["reason"], "source_disabled");
    assert!(rt.list_patrol_event_pool(Some("disabled-src")).is_empty());

    // Register active source.
    rt.upsert_patrol_source(PatrolSourceConfig {
        source_id: "edge-probe".into(),
        project_id: proj_id,
        target_agent_key: explicit_key.clone(),
        token: "edge-secret-token-01".into(),
        silence_secs: 3600,
        min_priority_when_busy: InboxPriority::P0,
        min_priority_when_idle: InboxPriority::P1,
        enabled: true,
        description: "edge probe".into(),
        updated_at: String::new(),
    })
    .unwrap();

    // 2. Invalid token is rejected with "鉴权失败".
    let bad_tok = rt
        .ingest_patrol_event(
            Some("wrong-token"),
            PatrolEventIngestPayload {
                source_id: "edge-probe".into(),
                dedup_key: Some("cpu".into()),
                status: Some("alert".into()),
                severity: Some("P1".into()),
                summary: Some("cpu 98%".into()),
                fingerprint: None,
                metrics: None,
            },
        )
        .unwrap_err();
    assert!(bad_tok.to_string().contains("鉴权失败"));

    // 3. First alert ingests as changed=true, duplicate merges with changed=false.
    let first = rt
        .ingest_patrol_event(
            Some("edge-secret-token-01"),
            PatrolEventIngestPayload {
                source_id: "edge-probe".into(),
                dedup_key: Some("cpu".into()),
                status: Some("alert".into()),
                severity: Some("P1".into()),
                summary: Some("cpu 98%".into()),
                fingerprint: None,
                metrics: Some(json!({ "cpu": 98 })),
            },
        )
        .unwrap();
    assert_eq!(first["accepted"], true);
    assert_eq!(first["changed"], true);
    assert_eq!(first["occurrenceCount"], 1);
    assert_eq!(first["retryAfterSecs"], 0);

    let dup = rt
        .ingest_patrol_event(
            Some("edge-secret-token-01"),
            PatrolEventIngestPayload {
                source_id: "edge-probe".into(),
                dedup_key: Some("cpu".into()),
                status: Some("alert".into()),
                severity: Some("P1".into()),
                summary: Some("cpu 98%".into()),
                fingerprint: None,
                metrics: Some(json!({ "cpu": 98 })),
            },
        )
        .unwrap();
    assert_eq!(dup["changed"], false);
    assert_eq!(dup["occurrenceCount"], 2);

    // Comparator dispatches once to Priority Inbox and locks silence window.
    let eval1 = rt.evaluate_patrol_event_pool();
    assert_eq!(eval1["dispatchedCount"], 1);
    assert_eq!(
        rt.list_inbox_items(Some(&explicit_key), Some(InboxCategory::Watchdog), false)
            .len(),
        1
    );

    // 4. Changed alert inside silence reports retryAfterSecs > 0 and is suppressed by comparator.
    let silenced_ingest = rt
        .ingest_patrol_event(
            Some("edge-secret-token-01"),
            PatrolEventIngestPayload {
                source_id: "edge-probe".into(),
                dedup_key: Some("disk".into()),
                status: Some("alert".into()),
                severity: Some("P0".into()),
                summary: Some("disk 99%".into()),
                fingerprint: None,
                metrics: None,
            },
        )
        .unwrap();
    assert_eq!(silenced_ingest["changed"], true);
    assert!(silenced_ingest["retryAfterSecs"].as_i64().unwrap() > 3500);

    let eval2 = rt.evaluate_patrol_event_pool();
    assert_eq!(eval2["dispatchedCount"], 0);
    assert_eq!(eval2["suppressedSilence"], 1);

    // 5. Recovery "resolved" clears state in comparator without waking.
    let recovery = rt
        .ingest_patrol_event(
            Some("edge-secret-token-01"),
            PatrolEventIngestPayload {
                source_id: "edge-probe".into(),
                dedup_key: Some("cpu".into()),
                status: Some("resolved".into()),
                severity: Some("P2".into()),
                summary: Some("cpu normal".into()),
                fingerprint: None,
                metrics: None,
            },
        )
        .unwrap();
    assert_eq!(recovery["changed"], true);
    let eval3 = rt.evaluate_patrol_event_pool();
    assert_eq!(eval3["clearedOk"], 1);
    assert_eq!(eval3["dispatchedCount"], 0);
}
