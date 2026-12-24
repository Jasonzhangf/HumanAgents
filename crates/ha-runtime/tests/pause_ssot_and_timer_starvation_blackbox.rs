//! Blackbox empirical tests for unified pause SSOT (`inference-pause.json`),
//! legacy `paused-tasks.json` migration/pruning, cross-scope resume, and
//! task-bound timer anti-starvation on multi-concurrency `:implicit` slots.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{agent_key_for_project, ConsoleAgentRole, TaskStatus};
use serde_json::{json, Value};

struct TempRunDir {
    path: PathBuf,
    ws_dir: PathBuf,
}

impl TempRunDir {
    fn new(label: &str) -> Self {
        let base = if Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir()
        };
        let path = base.join(format!(
            "pause_timer_ssot_{}_{}",
            label,
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = path.join("ws");
        std::fs::create_dir_all(&ws_dir).expect("create isolated temp workspace");
        Self { path, ws_dir }
    }
}

impl Drop for TempRunDir {
    fn drop(&mut self) {
        if self.path.exists() {
            match std::fs::remove_dir_all(&self.path) {
                Ok(()) => {}
                Err(err) => eprintln!("cleanup {}: {err}", self.path.display()),
            }
        }
    }
}

fn build_runtime(
    tmp: &TempRunDir,
    label: &str,
    skip_recovery: bool,
) -> (Arc<KernelRuntime>, String, String, String) {
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, skip_recovery);
    let ws = rt.create_workspace_with_machine(
        label,
        tmp.ws_dir.to_str().expect("ws path"),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let implicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);
    (rt, proj_id, explicit_key, implicit_key)
}

fn read_pause_json(data_root: &Path) -> Value {
    let path = data_root.join("inference-pause.json");
    if !path.exists() {
        return Value::Null;
    }
    let raw = std::fs::read_to_string(&path).expect("read inference-pause.json");
    serde_json::from_str(&raw).expect("parse inference-pause.json")
}

fn mark_task_running(rt: &Arc<KernelRuntime>, task_id: &str, holder: &str) {
    let mut data = BTreeMap::new();
    data.insert("holder".into(), Value::String(holder.into()));
    rt.store
        .append(&rt.store.journal_path(task_id), "task.started", data)
        .expect("append task.started");
    let rebuilt = rt.store.rebuild_task_snapshot(task_id).expect("rebuild running snapshot");
    rt.cache_task_snapshot(task_id, rebuilt);
}

fn put_task_in_waiting(rt: &Arc<KernelRuntime>, task_id: &str, summary: &str) {
    ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
        &rt.store,
        task_id,
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: summary.into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
        Some(TaskStatus::Waiting),
    )
    .expect("commit waiting checkpoint");
    let rebuilt = rt.store.rebuild_task_snapshot(task_id).expect("rebuild waiting snapshot");
    rt.cache_task_snapshot(task_id, rebuilt);
}

#[tokio::test]
async fn task_bound_timer_fires_even_while_sibling_worker_keeps_implicit_slot_busy() {
    let tmp = TempRunDir::new("timer_starvation");
    let (rt, proj_id, explicit_key, implicit_key) = build_runtime(&tmp, "timer-ssot", true);

    let sibling = rt
        .create_task(
            TaskCreateInput {
                title: "Busy sibling worker".into(),
                directive: "Keep implicit slot busy".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create sibling")
        .snapshot;
    mark_task_running(&rt, &sibling.task_id, &implicit_key);

    let waiter = rt
        .create_task(
            TaskCreateInput {
                title: "Timer waiter task".into(),
                directive: "Wake up via one-shot timer".into(),
                project_id: Some(proj_id),
                creator_id: Some(explicit_key),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create waiter")
        .snapshot;
    put_task_in_waiting(&rt, &waiter.task_id, "Waiting for 1s timer");

    let timer = rt.schedule_timer(
        &implicit_key,
        Some(waiter.task_id.clone()),
        5,
        "wake waiter despite busy sibling",
    );
    assert!(rt.has_pending_timer(&waiter.task_id));

    for _ in 0..45 {
        if !rt.has_pending_timer(&waiter.task_id) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    assert!(
        !rt.has_pending_timer(&waiter.task_id),
        "task-bound timer {} must fire instead of starving on busy sibling worker",
        timer.timer_id
    );
    let journal = rt.store.replay(&rt.store.journal_path(&waiter.task_id));
    assert!(
        journal
            .iter()
            .any(|e| e.kind == "task.input" && e.data.get("source").and_then(Value::as_str) == Some("timer")),
        "waiter task must receive timer task.input event"
    );
    let after = rt.get_task(&waiter.task_id).expect("waiter snapshot").snapshot;
    assert_ne!(
        after.status,
        TaskStatus::Waiting,
        "waiter task must transition out of Waiting after timer fires"
    );
}

#[tokio::test]
async fn global_pause_and_resume_uses_single_ledger_and_boot_prunes_legacy_paused_tasks() {
    let tmp = TempRunDir::new("pause_ssot");
    let (rt, proj_id, explicit_key, implicit_key) = build_runtime(&tmp, "pause-ssot", true);

    let live_task = rt
        .create_task(
            TaskCreateInput {
                title: "Live task for global pause".into(),
                directive: "Run work".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create live task")
        .snapshot;
    mark_task_running(&rt, &live_task.task_id, &implicit_key);

    // 1. Global pause must persist to inference-pause.json (single SSOT), never paused-tasks.json
    let stop_res = rt.stop_all_reasoning("user_global_pause").await;
    assert_eq!(stop_res["ok"].as_bool(), Some(true));
    assert!(
        !tmp.path.join("paused-tasks.json").exists(),
        "stop_all_reasoning must NOT create legacy paused-tasks.json"
    );
    let pause_json = read_pause_json(&tmp.path);
    assert_eq!(
        pause_json["globalPaused"].as_bool(),
        Some(true),
        "inference-pause.json must record globalPaused=true: {pause_json}"
    );
    assert!(
        rt.is_agent_paused(&implicit_key),
        "global pause must report agents as paused"
    );

    // 2. Global resume clears globalPaused + globalFrozenTaskIds
    let resume_res = rt.resume_all_reasoning().await;
    assert_eq!(resume_res["ok"].as_bool(), Some(true));
    let pause_after = read_pause_json(&tmp.path);
    assert_eq!(
        pause_after["globalPaused"].as_bool(),
        Some(false),
        "resume_all_reasoning must clear globalPaused: {pause_after}"
    );
    let frozen_after = pause_after["globalFrozenTaskIds"]
        .as_array()
        .map(|a| a.len())
        .unwrap_or(0);
    assert_eq!(frozen_after, 0, "globalFrozenTaskIds must be empty after global resume");
    assert!(
        !rt.is_agent_paused(&implicit_key),
        "agents must no longer be paused after global resume"
    );

    // 3. Project resume strips that project's frozen task IDs from globalFrozenTaskIds
    mark_task_running(&rt, &live_task.task_id, &implicit_key);
    let stop_res2 = rt.stop_all_reasoning("user_global_pause_2").await;
    assert_eq!(stop_res2["ok"].as_bool(), Some(true));
    let _proj_resume = rt.resume_project(&proj_id);
    let pause_proj = read_pause_json(&tmp.path);
    let frozen_ids: Vec<&str> = pause_proj["globalFrozenTaskIds"]
        .as_array()
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    assert!(
        !frozen_ids.contains(&live_task.task_id.as_str()),
        "resume_project must prune that project's tasks from globalFrozenTaskIds: {pause_proj}"
    );

    // Clear global pause cleanly before legacy boot migration test
    let _cleared = rt.resume_all_reasoning().await;

    // 4. Legacy paused-tasks.json with missing + closed/archived IDs is migrated, pruned, and removed on boot
    let closed_task = rt
        .create_task(
            TaskCreateInput {
                title: "Already closed task".into(),
                directive: "Closed long ago".into(),
                project_id: Some(proj_id),
                creator_id: Some(explicit_key),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create closed task")
        .snapshot;
    ha_operators::task_ops::task_close_with_delivery_op(
        &rt.store,
        &closed_task.task_id,
        "admin",
        &[],
        "stopped",
        Some("old stopped"),
        None,
    )
    .expect("close task");
    std::fs::write(
        tmp.path.join("paused-tasks.json"),
        serde_json::to_string(&json!(["task-missing-0000", closed_task.task_id])).expect("json"),
    )
    .expect("write legacy paused-tasks.json");

    drop(rt);
    let cfg_reboot = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt_reboot = KernelRuntime::new(cfg_reboot, false);
    assert!(
        !tmp.path.join("paused-tasks.json").exists(),
        "boot recovery must migrate and delete legacy paused-tasks.json"
    );
    let pause_reboot = read_pause_json(&tmp.path);
    let frozen_reboot = pause_reboot["globalFrozenTaskIds"]
        .as_array()
        .map(|a| a.len())
        .unwrap_or(0);
    assert_eq!(
        frozen_reboot, 0,
        "boot recovery must prune dead/closed IDs from globalFrozenTaskIds: {pause_reboot}"
    );
    drop(rt_reboot);
}
