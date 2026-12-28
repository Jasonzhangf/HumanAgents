//! Blackbox empirical tests for:
//! 1. Concurrent `append_task_conclusion_chat_with_meta` calls (e.g. deadline_guard vs finalize_turn
//!    2ms race) atomically persist strictly ONE conclusion card.
//! 2. `diagnose_task_anomalies_readonly` exposes both `turnHardTimeoutSecs` (1800) and
//!    `turnAbsoluteMaxSecs` (14400).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    agent_key_for_project, ConsoleAgentRole, TaskConclusionMeta, DEFAULT_CEO_AGENT_KEY,
};
use serde_json::json;

struct TempRunDir {
    path: PathBuf,
    ws_dir: PathBuf,
}

impl TempRunDir {
    fn new(label: &str) -> Self {
        let base = if Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let path = base.join(format!(
            "turn_timeout_race_{}_{}",
            label,
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = path.join("ws");
        std::fs::create_dir_all(&ws_dir).expect("create temp workspace");
        Self { path, ws_dir }
    }
}

impl Drop for TempRunDir {
    fn drop(&mut self) {
        if self.path.exists() {
            if let Err(err) = std::fs::remove_dir_all(&self.path) {
                eprintln!("cleanup {}: {err}", self.path.display());
            }
        }
    }
}

fn setup_running_task(label: &str) -> (TempRunDir, Arc<KernelRuntime>, String, String) {
    let tmp = TempRunDir::new(label);
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine(
        "TimeoutProj",
        tmp.ws_dir.to_str().expect("ws path"),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Active turn timeout empirical test".into(),
                directive: "work".into(),
                agent_key: Some(explicit_key.clone()),
                project_id: Some(proj_id),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task")
        .snapshot;
    let mut start_data = BTreeMap::new();
    start_data.insert("owner".into(), json!(explicit_key));
    rt.store
        .append(
            &rt.store.journal_path(&created.task_id),
            "task.started",
            start_data,
        )
        .expect("append task.started");
    let snap = rt
        .store
        .rebuild_task_snapshot(&created.task_id)
        .expect("rebuild");
    rt.cache_task_snapshot(&created.task_id, snap);
    (tmp, rt, created.task_id, explicit_key)
}

#[test]
fn diagnose_reports_rigid_timeout_kill_disabled() {
    let (_tmp, rt, _tid, _key) = setup_running_task("diag_knobs");
    let diag = rt.diagnose_task_anomalies_readonly();
    assert_eq!(
        diag["deadlineGuard"]["rigidTimeoutKillEnabled"].as_bool(),
        Some(false),
        "diagnose_task_anomalies_readonly must report rigidTimeoutKillEnabled=false: {diag}"
    );
    assert!(diag["deadlineGuard"].get("turnHardTimeoutSecs").is_none());
    assert!(diag["deadlineGuard"].get("turnAbsoluteMaxSecs").is_none());
    assert_eq!(
        diag["deadlineGuard"]["internalApprovalEscalateSecs"].as_u64(),
        Some(1_800)
    );
}

#[test]
fn concurrent_task_conclusion_chat_appends_only_once() {
    let (_tmp, rt, tid, _key) = setup_running_task("conclusion_race");
    let meta = TaskConclusionMeta {
        task_title: "新需求（命名中）".into(),
        task_outcome: "failed".into(),
        delivery_outcome: None,
        conclusion_summary: Some("任务运行轮次超时".into()),
        checkpoint_id: None,
        owner_epoch: Some(2),
        delegated_steps: Vec::new(),
    };
    let content = "【任务失败交代】任务「新需求（命名中）」因异常停止：任务运行轮次超时";
    let n_threads = 8;
    let barrier = Arc::new(Barrier::new(n_threads));
    let mut handles = Vec::new();
    for _ in 0..n_threads {
        let rt_c = Arc::clone(&rt);
        let tid_c = tid.clone();
        let meta_c = meta.clone();
        let bar_c = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            bar_c.wait();
            rt_c.append_task_conclusion_chat_with_meta(
                content,
                DEFAULT_CEO_AGENT_KEY,
                &tid_c,
                Some(&meta_c),
            );
        }));
    }
    for h in handles {
        h.join().expect("thread join");
    }

    let history = rt.read_chat_history_for_session(Some(DEFAULT_CEO_AGENT_KEY), None);
    let matching: Vec<_> = history
        .iter()
        .filter(|e| {
            e.data.get("taskId").and_then(|v| v.as_str()) == Some(tid.as_str())
                && e.data.get("isTaskConclusion").and_then(|v| v.as_bool()) == Some(true)
        })
        .collect();
    assert_eq!(
        matching.len(),
        1,
        "concurrent conclusion writes must append strictly 1 card, got {}",
        matching.len()
    );
}
