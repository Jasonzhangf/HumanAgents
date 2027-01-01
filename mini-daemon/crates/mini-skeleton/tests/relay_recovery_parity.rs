//! Parity tests for `rel-mini-0.1.13`:
//! - `node.json` identity + `candidateEndpoints` + `relayHostId` in `/api/meta`
//! - `zterm_relay` credential parsing & WS URL building
//! - Zero-loss background cold recovery (`HOT_TASK_LIMIT=100` overflow) & per-project history

use mini_config::{TaskSnapshot, TaskStage, TaskStatus};
use mini_skeleton::http::legacy_compat::build_meta_json;
use mini_skeleton::zterm_relay::{build_relay_ws_url, load_node_identity};
use mini_skeleton::{MiniRuntime, MiniRuntimeConfig, ProviderMode};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

fn temp_root(tag: &str) -> PathBuf {
    let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
        "mini-0113-parity-{tag}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&dir).expect("mkdir temp root");
    dir
}

fn cfg_for(root: &PathBuf) -> MiniRuntimeConfig {
    MiniRuntimeConfig {
        data_root: root.clone(),
        ui_root: None,
        provider_mode: ProviderMode::FakeEcho,
        plugins_search_dir: None,
        auto_load_plugins: false,
        watch_declarative: false,
        enable_queue_pump: false,
    }
}

#[tokio::test]
async fn node_json_identity_and_meta_parity_fields() {
    let root = temp_root("node-meta");
    fs::write(
        root.join("node.json"),
        json!({ "nodeId": "mac-studio", "role": "active_ceo" }).to_string(),
    )
    .expect("write node.json");

    let (nid, role) = load_node_identity(&root);
    assert_eq!(nid.as_deref(), Some("mac-studio"));
    assert_eq!(role.as_deref(), Some("active_ceo"));

    let rt = MiniRuntime::boot(cfg_for(&root)).await.expect("boot");
    rt.set_gateway_port(10086);
    let meta = build_meta_json(&rt);
    assert_eq!(meta["nodeId"], "mac-studio");
    assert_eq!(meta["activeCeoNodeId"], "mac-studio");
    assert_eq!(meta["role"], "active_ceo");
    assert_eq!(meta["relayHostId"], "ha-mac-studio");
    assert_eq!(meta["relayConnected"], false);
    assert!(meta["candidateEndpoints"].is_array());
    assert!(meta["acp"].is_object());

    let ws_url = build_relay_ws_url(
        "https://relay.example.com:18443/relay/",
        "ws/host",
        &[("hostId", "ha-mac-studio"), ("token", "abc+123")],
    )
    .expect("ws url");
    assert!(ws_url.starts_with("wss://relay.example.com:18443/relay/ws/host?"));
    assert!(ws_url.contains("hostId=ha-mac-studio"));
    assert!(ws_url.contains("token=abc%2B123"));

    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn background_cold_hydration_recovers_all_old_non_terminal_and_project_history() {
    let root = temp_root("cold-hydrate");
    let tasks_dir = root.join("tasks");
    fs::create_dir_all(&tasks_dir).expect("mkdir tasks");

    let write_task = |tid: &str, project_id: &str, status: TaskStatus, _stage: TaskStage, ts: &str| {
        let d = tasks_dir.join(tid);
        fs::create_dir_all(&d).expect("mkdir task");
        let kind = match status {
            TaskStatus::Succeeded => "task.closed",
            TaskStatus::Running => "task.started",
            TaskStatus::Queued => "task.queued",
            _ => "task.waiting",
        };
        let created = json!({
            "seq": 1,
            "ts": ts,
            "kind": "task.created",
            "data": {
                "title": tid,
                "directive": "do work",
                "projectId": project_id,
                "status": "queued",
                "stage": "dispatching"
            }
        });
        let life = json!({
            "seq": 2,
            "ts": ts,
            "kind": kind,
            "data": if status == TaskStatus::Succeeded { json!({ "outcome": "succeeded" }) } else { json!({}) }
        });
        fs::write(d.join("journal.jsonl"), format!("{created}\n{life}\n")).expect("write journal");
    };

    // 5 older non-terminal tasks across 2 projects
    for i in 0..5 {
        write_task(
            &format!("task-old-active-{i}"),
            if i < 3 { "proj-alpha" } else { "proj-beta" },
            if i % 2 == 0 { TaskStatus::Running } else { TaskStatus::Queued },
            TaskStage::Executing,
            "2026-12-30T01:00:00Z",
        );
    }
    // 3 older completed tasks in proj-gamma
    for i in 0..3 {
        write_task(
            &format!("task-gamma-done-{i}"),
            "proj-gamma",
            TaskStatus::Succeeded,
            TaskStage::Closed,
            "2026-12-30T02:00:00Z",
        );
    }
    // 110 newer completed tasks in proj-noise (pushes old tasks beyond HOT_TASK_LIMIT=100)
    for i in 0..110 {
        write_task(
            &format!("task-noise-{i:03}"),
            "proj-noise",
            TaskStatus::Succeeded,
            TaskStage::Closed,
            "2026-12-31T01:00:00Z",
        );
    }

    let rt = MiniRuntime::boot_deferred(cfg_for(&root)).expect("boot_deferred");
    // Pre-seed active-tasks-index.json with a sentinel older ID and ensure hot sync does NOT drop it.
    rt.store
        .save_active_task_ids(&["task-old-active-0".to_string()])
        .expect("seed active index");
    rt.sync_active_tasks_index();
    assert!(
        rt.store
            .load_active_task_ids()
            .contains(&"task-old-active-0".to_string()),
        "sync_active_tasks_index must preserve existing IDs before full_hydration_complete"
    );

    let already: BTreeSet<String> = rt.store.snapshot().tasks.keys().cloned().collect();
    let (non_term, proj_hist) = rt
        .store
        .build_cold_recovery_and_project_tail_snapshot(
            &already,
            5,
            400,
            mini_skeleton::projection::fold_legacy_journal_entry,
        )
        .expect("cold scan");

    let nt_ids: BTreeSet<String> = non_term.iter().map(|t| t.task_id.clone()).collect();
    for i in 0..5 {
        assert!(
            nt_ids.contains(&format!("task-old-active-{i}")),
            "missing non-terminal task-old-active-{i}"
        );
    }
    let hist_projs: BTreeSet<String> = proj_hist
        .iter()
        .filter_map(|t: &TaskSnapshot| t.project_id.clone())
        .collect();
    assert!(hist_projs.contains("proj-gamma"), "proj-gamma history must survive");
    assert!(hist_projs.contains("proj-noise"), "proj-noise history must survive");

    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn reopened_terminal_task_folds_non_terminal_and_emits_task_reopened() {
    use mini_skeleton::tools::ToolRuntimeHooks;

    let root = temp_root("reopen-fold");
    let tasks_dir = root.join("tasks");
    fs::create_dir_all(&tasks_dir).expect("mkdir tasks");

    // Part A: legacy journal containing task.closed -> task.queued(op=reopen) -> task.started -> task.retry
    let legacy_tid = "task-legacy-reopen";
    let legacy_dir = tasks_dir.join(legacy_tid);
    fs::create_dir_all(&legacy_dir).expect("mkdir legacy task");
    let lines = [
        json!({ "seq": 1, "ts": "2026-12-31T01:00:00Z", "kind": "task.created", "data": { "title": "legacy", "directive": "go", "projectId": "proj-a", "status": "queued", "stage": "dispatching" } }),
        json!({ "seq": 2, "ts": "2026-12-31T01:01:00Z", "kind": "task.closed", "data": { "outcome": "succeeded" } }),
        json!({ "seq": 3, "ts": "2026-12-31T01:02:00Z", "kind": "task.queued", "data": { "op": "reopen", "status": "queued" } }),
        json!({ "seq": 4, "ts": "2026-12-31T01:03:00Z", "kind": "task.started", "data": { "holder": "proj-a:explicit" } }),
        json!({ "seq": 5, "ts": "2026-12-31T01:04:00Z", "kind": "task.retry", "data": { "attempt": 1, "action": "failover_backend" } }),
    ];
    let payload = lines
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(legacy_dir.join("journal.jsonl"), payload).expect("write legacy journal");

    let rt = MiniRuntime::boot_deferred(cfg_for(&root)).expect("boot_deferred");
    let folded = rt
        .store
        .rebuild_task_snapshot_from_journal(
            legacy_tid,
            mini_skeleton::projection::fold_legacy_journal_entry,
        )
        .expect("fold ok")
        .expect("task present");
    assert_eq!(folded.status, TaskStatus::Queued);

    let hot = rt
        .store
        .build_hot_snapshot_from_disk(10, mini_skeleton::projection::fold_legacy_journal_entry)
        .expect("hot snap");
    assert_eq!(
        hot.tasks.get(legacy_tid).map(|t| t.status),
        Some(TaskStatus::Queued)
    );

    // Part B: live reopen emits task.reopened and cold rebuild restores Queued.
    let live_tid = "task-live-reopen";
    let live_dir = tasks_dir.join(live_tid);
    fs::create_dir_all(&live_dir).expect("mkdir live task");
    let live_lines = [
        json!({ "seq": 1, "ts": "2026-12-31T02:00:00Z", "kind": "task.created", "data": { "title": "live", "directive": "go", "projectId": "proj-b", "status": "queued", "stage": "dispatching" } }),
        json!({ "seq": 2, "ts": "2026-12-31T02:01:00Z", "kind": "task.closed", "data": { "outcome": "succeeded" } }),
    ];
    fs::write(
        live_dir.join("journal.jsonl"),
        live_lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .expect("write live journal");

    rt.task_op(live_tid, "reopen", &json!({}))
        .expect("reopen live task");
    let journal = rt.read_task_journal(live_tid);
    assert_eq!(
        journal.last().map(|e| e.kind.as_str()),
        Some("task.reopened")
    );
    let rebuilt = rt
        .store
        .rebuild_task_snapshot_from_journal(
            live_tid,
            mini_skeleton::projection::fold_legacy_journal_entry,
        )
        .expect("rebuild ok")
        .expect("rebuilt task present");
    assert_eq!(rebuilt.status, TaskStatus::Queued);

    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}
