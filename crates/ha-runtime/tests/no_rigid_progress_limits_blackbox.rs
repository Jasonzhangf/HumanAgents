//! Blackbox regression tests proving the framework NEVER enforces rigid
//! no-progress, wall-clock duration, review-idle, or orphaned-wait kills.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{agent_key_for_project, ConsoleAgentRole, TaskStage, TaskStatus};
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
            "no_rigid_limits_{}_{}",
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
            if let Err(err) = std::fs::remove_dir_all(&self.path) {
                eprintln!("cleanup {}: {err}", self.path.display());
            }
        }
    }
}

fn build_runtime(tmp: &TempRunDir, label: &str) -> (Arc<KernelRuntime>, String, String, String) {
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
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

#[tokio::test]
async fn active_turn_never_killed_by_silence_or_wall_clock_ceiling() {
    let tmp = TempRunDir::new("active_turn");
    let (rt, proj_id, explicit_key, _) = build_runtime(&tmp, "no-rigid-active");
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "Slow local model turn".into(),
                directive: "Wait for slow local inference".into(),
                project_id: Some(proj_id),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task")
        .snapshot;
    rt.store
        .append(
            &rt.store.journal_path(&task.task_id),
            "task.started",
            BTreeMap::from([("owner".into(), json!(explicit_key))]),
        )
        .expect("start task");
    let snap = rt.store.rebuild_task_snapshot(&task.task_id).expect("rebuild");
    rt.cache_task_snapshot(&task.task_id, snap);
    rt.mark_task_active_for_test(&task.task_id);

    let t0 = chrono::Utc::now();
    let acted0 = rt.enforce_deterministic_deadlines_at(t0);
    assert!(acted0.is_empty(), "baseline sweep must not act: {acted0:?}");

    // 1. Silence past old 1800s inactivity limit -> MUST keep running.
    let t_silence = t0 + chrono::Duration::seconds(1_807);
    let acted_silence = rt.enforce_deterministic_deadlines_at(t_silence);
    assert!(
        !acted_silence.contains(&task.task_id),
        "active task must NOT be killed after 1807s silence: acted={acted_silence:?}"
    );
    assert_eq!(
        rt.get_task(&task.task_id).expect("snap after silence").snapshot.status,
        TaskStatus::Running
    );

    // 2. Total duration past old 14400s (4h) ceiling -> MUST keep running.
    let t_ceiling = t0 + chrono::Duration::seconds(14_405);
    let acted_ceiling = rt.enforce_deterministic_deadlines_at(t_ceiling);
    assert!(
        !acted_ceiling.contains(&task.task_id),
        "active task must NOT be killed after 14405s wall-clock ceiling: acted={acted_ceiling:?}"
    );
    assert_eq!(
        rt.get_task(&task.task_id).expect("snap after 4h").snapshot.status,
        TaskStatus::Running
    );
}

#[tokio::test]
async fn ready_for_review_and_waiting_never_killed_by_idle_timer() {
    let tmp = TempRunDir::new("idle_non_kill");
    let (rt, proj_id, _, implicit_key) = build_runtime(&tmp, "no-rigid-idle");

    let rfr = rt
        .create_task(
            TaskCreateInput {
                title: "Pending review task".into(),
                directive: "Wait for review".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create rfr")
        .snapshot;
    let mut rfr_snap = rfr.clone();
    rfr_snap.status = TaskStatus::ReadyForReview;
    rfr_snap.updated_at = (chrono::Utc::now() - chrono::Duration::seconds(3_600)).to_rfc3339();
    rt.cache_task_snapshot(&rfr.task_id, rfr_snap);

    let waiting = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit waiting task".into(),
                directive: "Waiting".into(),
                project_id: Some(proj_id),
                creator_id: Some("user".into()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create waiting")
        .snapshot;
    ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
        &rt.store,
        &waiting.task_id,
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: "waiting".into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
        Some(TaskStatus::Waiting),
    )
    .expect("put waiting");
    let waiting_rebuilt = rt.store.rebuild_task_snapshot(&waiting.task_id).expect("rebuild waiting");
    rt.cache_task_snapshot(&waiting.task_id, waiting_rebuilt);

    let future = chrono::Utc::now() + chrono::Duration::seconds(7_200);
    let acted = rt.enforce_deterministic_deadlines_at(future);
    assert!(
        !acted.contains(&rfr.task_id),
        "ReadyForReview task must NOT be killed after idle timer: acted={acted:?}"
    );
    assert!(
        !acted.contains(&waiting.task_id),
        "Waiting task must NOT be killed after idle timer: acted={acted:?}"
    );
    assert_eq!(
        rt.get_task(&rfr.task_id).expect("rfr after").snapshot.status,
        TaskStatus::ReadyForReview
    );
    assert_eq!(
        rt.get_task(&waiting.task_id).expect("waiting after").snapshot.status,
        TaskStatus::Waiting
    );
    assert_ne!(
        rt.get_task(&waiting.task_id).expect("waiting stage").snapshot.stage,
        Some(TaskStage::Closed)
    );
}

#[tokio::test]
async fn rapid_repeated_task_starts_and_reopens_are_never_spin_killed() {
    let tmp = TempRunDir::new("rapid_starts");
    let (rt, proj_id, explicit_key, _) = build_runtime(&tmp, "no-rigid-spin");
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "Repeatedly restarted task".into(),
                directive: "work".into(),
                project_id: Some(proj_id),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task")
        .snapshot;

    for i in 0..8 {
        rt.enqueue(&task.task_id).expect("enqueue");
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            let snap = rt.get_task(&task.task_id).expect("snap").snapshot;
            if snap.status.is_terminal() || snap.stage == Some(TaskStage::Closed) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        let snap = rt.get_task(&task.task_id).expect("snap").snapshot;
        assert_ne!(
            snap.error.as_ref().map(|e| e.code.as_str()),
            Some("runtime.anti_spin_breaker"),
            "iteration {i}: task must never be killed by anti-spin breaker"
        );
        assert_eq!(
            snap.status,
            TaskStatus::Succeeded,
            "iteration {i}: repeated start/reopen should succeed cleanly, got {:?} ({:?})",
            snap.status,
            snap.error
        );
        if i < 7 {
            rt.store
                .append(
                    &rt.store.journal_path(&task.task_id),
                    "task.reopened",
                    BTreeMap::from([("reason".into(), json!("re-run"))]),
                )
                .expect("reopen");
            let rebuilt = rt.store.rebuild_task_snapshot(&task.task_id).expect("rebuild");
            rt.cache_task_snapshot(&task.task_id, rebuilt);
        }
    }
}

#[tokio::test]
async fn quiet_delegated_task_reminds_lead_softly_without_killing_child() {
    let tmp = TempRunDir::new("soft_lead_reminder");
    let (rt, proj_id, explicit_key, implicit_key) = build_runtime(&tmp, "soft-lead");
    let lead = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Lead session".into(),
                directive: "Deliver feature".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                session_id: Some("main".into()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create lead")
        .snapshot;
    ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
        &rt.store,
        &lead.task_id,
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: "waiting for delegated implicit task".into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
        Some(TaskStatus::Waiting),
    )
    .expect("set lead waiting");
    let lead_rebuilt = rt.store.rebuild_task_snapshot(&lead.task_id).expect("rebuild lead");
    rt.cache_task_snapshot(&lead.task_id, lead_rebuilt);

    // Delegated peer task (parent_task_id == None, creator_id == explicit_key).
    let delegated = rt
        .create_task(
            TaskCreateInput {
                title: "Slow delegated implicit task".into(),
                directive: "Long inference".into(),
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
        .expect("create delegated")
        .snapshot;
    rt.store
        .append(
            &rt.store.journal_path(&delegated.task_id),
            "task.started",
            BTreeMap::from([("owner".into(), json!(implicit_key))]),
        )
        .expect("start delegated");
    let del_rebuilt = rt
        .store
        .rebuild_task_snapshot(&delegated.task_id)
        .expect("rebuild delegated");
    rt.cache_task_snapshot(&delegated.task_id, del_rebuilt);
    rt.mark_task_active_for_test(&delegated.task_id);

    let now = chrono::Utc::now();
    let notified = rt.reconcile_manager_supervision_with_stalled_at(now, &[delegated.task_id.clone()]);
    assert!(
        notified.contains(&lead.task_id),
        "Lead must receive soft check-in reminder for quiet delegated peer: notified={notified:?}"
    );
    let journal = rt.store.replay(&rt.store.journal_path(&lead.task_id));
    let prompt_text = journal
        .iter()
        .rev()
        .find(|e| {
            e.kind == "task.input"
                && e.data.get("source").and_then(|v| v.as_str()) == Some("manager_supervision")
        })
        .and_then(|e| e.data.get("text").and_then(|v| v.as_str()))
        .unwrap_or("");
    assert!(prompt_text.contains("交付"), "reminder must reinforce delivery duty: {prompt_text}");
    assert!(
        prompt_text.contains("绝不能假定"),
        "reminder must warn Lead not to assume completion: {prompt_text}"
    );
    assert!(
        prompt_text.contains("checkpoint.op"),
        "reminder must include inspection tool hint: {prompt_text}"
    );
    assert_eq!(
        rt.get_task(&delegated.task_id).expect("delegated snap").snapshot.status,
        TaskStatus::Running,
        "quiet delegated task must remain Running (zero rigid kill)"
    );
}


