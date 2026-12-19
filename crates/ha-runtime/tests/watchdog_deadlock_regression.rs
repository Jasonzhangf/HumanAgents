//! Regression test for the `KernelRuntime.state` re-entrant `RwLock` deadlock in
//! `detect_zombie_lifecycle_tasks_at` (`stall_detect.rs`).
//!
//! Previously, `detect_zombie_lifecycle_tasks_at` held Read Lock #1 on `self.state` while
//! invoking `resolve_hub = |snap| self.resolve_registered_explicit_hub(snap)`, which acquired
//! Read Lock #2 inside `collect_registered_agent_keys` and `try_resolve_origin_initiator`.
//! Whenever a concurrent writer queued on `self.state.write()`, Rust's writer-fair `RwLock`
//! blocked Read Lock #2 behind the waiting writer forever.

use chrono::{Duration, Utc};
use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_implicit_agent_for_project, SubagentRole, TaskKind, TaskStatus, ToolCall,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Barrier};
use std::time::Duration as StdDuration;

struct ExtensionTempGuard(PathBuf);

impl ExtensionTempGuard {
    fn new(prefix: &str) -> Self {
        let ext_base = PathBuf::from("/Volumes/extension/tmp/humanagent");
        let base = if std::fs::create_dir_all(&ext_base).is_ok() {
            ext_base
        } else {
            let fallback = std::env::temp_dir().join("humanagent");
            std::fs::create_dir_all(&fallback).expect("create temp scratch root");
            fallback
        };
        let dir = base.join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("create test scratch dir");
        Self(dir)
    }
}

impl Drop for ExtensionTempGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tool_args(v: Value) -> BTreeMap<String, Value> {
    v.as_object()
        .expect("json object")
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

#[tokio::test]
async fn detect_zombie_lifecycle_does_not_deadlock_under_concurrent_state_writers() {
    let guard = ExtensionTempGuard::new("watchdog-deadlock");
    let data_root = guard.0.join("data");
    let ws_dir = guard.0.join("ws");
    std::fs::create_dir_all(&data_root).unwrap();
    std::fs::create_dir_all(&ws_dir).unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(data_root),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    rt.resolve_startup_inference_gate(true);

    let ws = rt.create_workspace_with_machine("DeadlockWS", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let mgr_key = default_implicit_agent_for_project(&proj_id);

    let manager = rt
        .create_task(
            TaskCreateInput {
                title: "Parent Leader".into(),
                directive: "Coordinate workers".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(mgr_key.clone()),
                initial_owner: Some(mgr_key.clone()),
                creator_id: Some(mgr_key.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let mut zombie_ids = Vec::new();
    for idx in 0..8 {
        let worker = rt
            .create_task(
                TaskCreateInput {
                    title: format!("ReadyForReview Worker {idx}"),
                    directive: "Submit work awaiting review".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(manager.task_id.clone()),
                    manager_id: Some(mgr_key.clone()),
                    creator_id: Some(mgr_key.clone()),
                    agent_key: Some(mgr_key.clone()),
                    initial_owner: Some(mgr_key.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    task_kind: Some(TaskKind::Fast),
                    requires_manager_acceptance: true,
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        let submit = rt
            .handle_kernel_tool(
                &worker.task_id,
                &worker,
                &mgr_key,
                &ToolCall {
                    call_id: format!("c-submit-{idx}"),
                    name: "turn.end".into(),
                    arguments: tool_args(json!({
                        "outcome": "succeeded",
                        "summary": format!("done {idx}")
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(submit.ok, "worker turn.end failed: {}", submit.output);
        let snap = rt.get_task(&worker.task_id).unwrap().snapshot;
        assert_eq!(snap.status, TaskStatus::ReadyForReview);
        zombie_ids.push(worker.task_id);
    }

    let stop = Arc::new(AtomicBool::new(false));
    let start_barrier = Arc::new(Barrier::new(3));
    let (done_tx, done_rx) = mpsc::channel();

    let mut writer_handles = Vec::new();
    for w in 0..2 {
        let rt_w = Arc::clone(&rt);
        let stop_w = Arc::clone(&stop);
        let barrier_w = Arc::clone(&start_barrier);
        writer_handles.push(std::thread::spawn(move || {
            barrier_w.wait();
            let mut i = 0u64;
            while !stop_w.load(Ordering::Relaxed) {
                rt_w.record_provider_outcome(
                    "openai",
                    i % 2 == 0,
                    5 + (i % 10),
                    Some("gpt-5"),
                    None,
                );
                i = i.wrapping_add(1);
                if i % 256 == 0 && w == 0 {
                    std::thread::yield_now();
                }
            }
        }));
    }

    let rt_r = Arc::clone(&rt);
    let stop_r = Arc::clone(&stop);
    let barrier_r = Arc::clone(&start_barrier);
    let reader_handle = std::thread::spawn(move || {
        barrier_r.wait();
        let future_now = Utc::now() + Duration::seconds(300);
        let mut first_recovered = Vec::new();
        for iter in 0..64 {
            let recovered = rt_r.detect_zombie_lifecycle_tasks_at(1, future_now);
            if iter == 0 {
                first_recovered = recovered;
            }
            std::thread::yield_now();
        }
        stop_r.store(true, Ordering::Relaxed);
        let _ = done_tx.send(first_recovered);
    });

    let recovered = done_rx
        .recv_timeout(StdDuration::from_secs(5))
        .expect("detect_zombie_lifecycle_tasks_at deadlocked under concurrent write_state contention");

    stop.store(true, Ordering::Relaxed);
    reader_handle.join().unwrap();
    for h in writer_handles {
        h.join().unwrap();
    }

    for tid in &zombie_ids {
        assert!(
            recovered.contains(tid),
            "expected zombie ReadyForReview task {tid} to be recovered, got {recovered:?}"
        );
    }
}
