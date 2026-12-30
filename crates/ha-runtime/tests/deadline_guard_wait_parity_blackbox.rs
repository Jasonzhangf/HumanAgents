//! Blackbox empirical tests for `deadline_guard` unresolved-wait parity and
//! `exec.cancel` -> `turn.end` delivery settlement.
use ha_runtime::StructuredTicketCreateInput;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    agent_key_for_project, ConsoleAgentRole, TaskStage, TaskStatus, ToolCall,
};
use serde_json::{json, Value};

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
            "deadline_guard_parity_{}_{}",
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

fn build_runtime(tmp: &TempRunDir, label: &str) -> (Arc<KernelRuntime>, String, String, String) {
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine(label, tmp.ws_dir.to_str().expect("ws path"), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let implicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);
    (rt, proj_id, explicit_key, implicit_key)
}

fn create_explicit_main_task(
    rt: &Arc<KernelRuntime>,
    proj_id: &str,
    explicit_key: &str,
    ws_dir: &Path,
    title: &str,
) -> ha_types::TaskSnapshot {
    rt.create_task(
        TaskCreateInput {
            title: title.into(),
            directive: format!("{title} directive"),
            project_id: Some(proj_id.into()),
            creator_id: Some("user".into()),
            initial_owner: Some(explicit_key.into()),
            agent_key: Some(explicit_key.into()),
            workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
            ..Default::default()
        },
        false,
        CreateTrustLevel::Internal,
    )
    .expect("create explicit main task")
    .snapshot
}

fn put_task_in_waiting(
    rt: &Arc<KernelRuntime>,
    task_id: &str,
    summary: &str,
) {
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
    let rebuilt = rt.store.rebuild_task_snapshot(task_id).expect("rebuild snapshot");
    rt.cache_task_snapshot(task_id, rebuilt);
}

#[tokio::test]
async fn explicit_waiting_on_live_delegated_implicit_lead_not_killed_after_1800s() {
    let tmp = TempRunDir::new("delegated_peer");
    let (rt, proj_id, explicit_key, implicit_key) = build_runtime(&tmp, "dg-peer");
    let explicit = create_explicit_main_task(&rt, &proj_id, &explicit_key, &tmp.ws_dir, "Explicit main");

    let mut spawn_args = BTreeMap::new();
    spawn_args.insert("title".into(), json!("Implicit Lead"));
    spawn_args.insert("directive".into(), json!("Run long engineering work"));
    spawn_args.insert("taskKind".into(), json!("fast"));
    spawn_args.insert("toAgentKey".into(), json!(implicit_key));
    let spawn_res = rt
        .handle_kernel_tool(
            &explicit.task_id,
            &explicit,
            &explicit_key,
            &ToolCall {
                call_id: "c-spawn".into(),
                name: "task.create".into(),
                arguments: spawn_args,
            },
            &[],
        )
        .await
        .expect("task.create handled");
    assert!(spawn_res.ok, "task.create must succeed: {}", spawn_res.output);
    let lead_id = serde_json::from_str::<Value>(&spawn_res.output)
        .expect("spawn json")["taskId"]
        .as_str()
        .expect("lead taskId")
        .to_string();
    let lead_snap = rt.get_task(&lead_id).expect("lead task").snapshot;
    assert!(
        lead_snap.parent_task_id.is_none(),
        "delegated implicit Lead must be a top-level peer (parent_task_id == None)"
    );
    assert_eq!(lead_snap.creator_id.as_deref(), Some(explicit_key.as_str()));

    let mut end_args = BTreeMap::new();
    end_args.insert("outcome".into(), json!("succeeded"));
    end_args.insert("deliveryOutcome".into(), json!("handed_off"));
    end_args.insert("summary".into(), json!("Waiting for implicit Lead"));
    let end_res = rt
        .handle_kernel_tool(
            &explicit.task_id,
            &explicit,
            &explicit_key,
            &ToolCall {
                call_id: "c-end".into(),
                name: "turn.end".into(),
                arguments: end_args,
            },
            &[],
        )
        .await
        .expect("turn.end handled");
    assert!(end_res.ok, "turn.end must succeed: {}", end_res.output);
    let end_json: Value = serde_json::from_str(&end_res.output).expect("turn.end json");
    assert_eq!(end_json["standbyWaitingChildren"].as_bool(), Some(true));

    let future = chrono::Utc::now() + chrono::Duration::seconds(2400);
    let acted = rt.enforce_deterministic_deadlines_at(future);
    assert!(
        !acted.contains(&explicit.task_id),
        "explicit main task waiting on live delegated implicit Lead must NOT be killed by deadline_guard: acted={acted:?}"
    );
    let after = rt.get_task(&explicit.task_id).expect("explicit task after sweep").snapshot;
    assert_eq!(after.status, TaskStatus::Waiting);
    assert_ne!(after.stage, Some(TaskStage::Closed));

    ha_operators::task_ops::task_close_with_delivery_op(
        &rt.store,
        &lead_id,
        "admin",
        &[],
        "failed",
        Some("lead finished"),
        Some(ha_types::DeliveryOutcome::Rejected),
    )
    .expect("close lead");
    let closed_lead = rt.store.rebuild_task_snapshot(&lead_id).expect("rebuild closed lead");
    rt.cache_task_snapshot(&lead_id, closed_lead);

    let acted_after_lead_closed = rt.enforce_deterministic_deadlines_at(future);
    assert!(
        !acted_after_lead_closed.contains(&explicit.task_id),
        "user-facing explicit interactive root session must remain Waiting after delegated Lead closes: acted={acted_after_lead_closed:?}"
    );
    let settled_explicit = rt
        .get_task(&explicit.task_id)
        .expect("explicit snapshot after lead close")
        .snapshot;
    assert_eq!(settled_explicit.status, TaskStatus::Waiting);
    assert_ne!(settled_explicit.stage, Some(TaskStage::Closed));
}

#[tokio::test]
async fn waiting_task_with_live_outgoing_ticket_not_killed_after_1800s() {
    let tmp = TempRunDir::new("outgoing_ticket");
    let (rt, proj_id, explicit_key, _) = build_runtime(&tmp, "dg-ticket");
    let target_ws_dir = tmp.path.join("ws-target");
    std::fs::create_dir_all(&target_ws_dir).expect("create target ws");
    let ws_b = rt.create_workspace_with_machine(
        "dg-ticket-b",
        target_ws_dir.to_str().expect("target ws path"),
        None,
        None,
    );
    let proj_b = ws_b.projects[0].id.clone();

    let explicit = create_explicit_main_task(&rt, &proj_id, &explicit_key, &tmp.ws_dir, "Ticket origin");
    let (ticket, _woken) = rt
        .create_structured_ticket_with_wakeup_status_admitted(StructuredTicketCreateInput { target_proj: &proj_b, kind: "simple", title: "Cross-project SLA", description: "Do cross-project check", requested_assignee: None, from_agent_key: &explicit_key, from_task_id: Some(&explicit.task_id), bug_ids: &[], remote_origin: None, suppress_explicit_wakeup: false, pre_admitted: None })
        .expect("create outgoing ticket");
    assert!(!ticket.ticket_id.is_empty());

    put_task_in_waiting(&rt, &explicit.task_id, "Waiting on outgoing ticket");

    let future = chrono::Utc::now() + chrono::Duration::seconds(2400);
    let acted = rt.enforce_deterministic_deadlines_at(future);
    assert!(
        !acted.contains(&explicit.task_id),
        "task waiting on live outgoing ticket must NOT be killed by deadline_guard: acted={acted:?}"
    );
    let after = rt.get_task(&explicit.task_id).expect("explicit snapshot").snapshot;
    assert_eq!(after.status, TaskStatus::Waiting);
    assert_ne!(after.stage, Some(TaskStage::Closed));
}

#[tokio::test]
async fn waiting_task_with_pending_timer_not_killed_after_1800s() {
    let tmp = TempRunDir::new("pending_timer");
    let (rt, proj_id, _, implicit_key) = build_runtime(&tmp, "dg-timer");
    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "Timer waiter".into(),
                directive: "Wait for long external build".into(),
                project_id: Some(proj_id),
                creator_id: Some("user".into()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create worker")
        .snapshot;

    let timer = rt.schedule_timer(&implicit_key, Some(worker.task_id.clone()), 3600, "external build poll");
    assert!(rt.has_pending_timer(&worker.task_id));

    put_task_in_waiting(&rt, &worker.task_id, "Waiting on timer");

    let future = chrono::Utc::now() + chrono::Duration::seconds(2400);
    let acted = rt.enforce_deterministic_deadlines_at(future);
    assert!(
        !acted.contains(&worker.task_id),
        "task waiting on pending timer must NOT be killed by deadline_guard: acted={acted:?}"
    );
    let after = rt.get_task(&worker.task_id).expect("worker snapshot").snapshot;
    assert_eq!(after.status, TaskStatus::Waiting);
    assert_ne!(after.stage, Some(TaskStage::Closed));

    rt.cancel_timer_by_id(&timer.timer_id);
}

#[tokio::test]
async fn exec_cancel_does_not_force_worker_into_orphaned_wait_on_turn_end() {
    let tmp = TempRunDir::new("exec_cancel");
    let (rt, proj_id, explicit_key, implicit_key) = build_runtime(&tmp, "dg-exec-cancel");
    let lead = rt
        .create_task(
            TaskCreateInput {
                title: "Lead".into(),
                directive: "Lead worker".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create lead")
        .snapshot;
    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "Leaf worker".into(),
                directive: "Run and cancel command".into(),
                project_id: Some(proj_id),
                parent_task_id: Some(lead.task_id),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create worker")
        .snapshot;

    let mut exec_args = BTreeMap::new();
    exec_args.insert("action".into(), json!("run"));
    exec_args.insert("command".into(), json!("sleep 30"));
    exec_args.insert("managed".into(), json!(true));
    exec_args.insert("timeoutSecs".into(), json!(60));
    let start_res = rt
        .handle_local_shell_tool(
            &worker.task_id,
            &implicit_key,
            &tmp.ws_dir,
            &ToolCall {
                call_id: "c-start-exec".into(),
                name: "exec.op".into(),
                arguments: exec_args,
            },
        )
        .await;
    assert!(start_res.ok, "exec.op must start managed command: {}", start_res.output);
    let start_json: Value = serde_json::from_str(&start_res.output).expect("exec.op json");
    let job_id = start_json["jobId"]
        .as_str()
        .expect("managed jobId")
        .to_string();
    assert!(
        rt.has_pending_managed_exec(&worker.task_id),
        "running managed exec must be pending before exec.cancel"
    );

    let mut cancel_args = BTreeMap::new();
    cancel_args.insert("jobId".into(), json!(job_id));
    cancel_args.insert("reason".into(), json!("no longer needed"));
    let cancel_res = rt
        .handle_kernel_tool(
            &worker.task_id,
            &worker,
            &implicit_key,
            &ToolCall {
                call_id: "c-cancel-exec".into(),
                name: "exec.cancel".into(),
                arguments: cancel_args,
            },
            &[],
        )
        .await
        .expect("exec.cancel handled");
    assert!(cancel_res.ok, "exec.cancel must succeed: {}", cancel_res.output);
    assert!(
        !rt.has_pending_managed_exec(&worker.task_id),
        "cancelled managed exec must immediately stop counting as pending"
    );

    let mut end_args = BTreeMap::new();
    end_args.insert("outcome".into(), json!("succeeded"));
    end_args.insert("deliveryOutcome".into(), json!("investigated_only"));
    end_args.insert("summary".into(), json!("Cancelled obsolete command and finished"));
    let end_res = rt
        .handle_kernel_tool(
            &worker.task_id,
            &worker,
            &implicit_key,
            &ToolCall {
                call_id: "c-end-worker".into(),
                name: "turn.end".into(),
                arguments: end_args,
            },
            &[],
        )
        .await
        .expect("turn.end handled");
    assert!(end_res.ok, "turn.end must succeed: {}", end_res.output);
    let end_json: Value = serde_json::from_str(&end_res.output).expect("turn.end json");
    assert_eq!(
        end_json["standbyWaitingChildren"].as_bool(),
        Some(false),
        "turn.end after exec.cancel must NOT trap leaf worker in standbyWaitingChildren=true: {end_json}"
    );
}

#[tokio::test]
async fn tech_master_interactive_session_not_killed_after_child_stopped_from_ui() {
    let tmp = TempRunDir::new("tech_master_ui_stop");
    let (rt, proj_id, _, _) = build_runtime(&tmp, "dg-tm");
    let tm_key = agent_key_for_project(&proj_id, ConsoleAgentRole::TechMaster);
    let tm = rt
        .create_task(
            TaskCreateInput {
                title: "TechMaster audit session".into(),
                directive: "Audit upgrade direction".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(tm_key.clone()),
                agent_key: Some(tm_key.clone()),
                session_id: Some("main".into()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create tech_master root task")
        .snapshot;
    let child = rt
        .create_task(
            TaskCreateInput {
                title: "Child worker".into(),
                directive: "Implement change".into(),
                project_id: Some(proj_id),
                parent_task_id: Some(tm.task_id.clone()),
                creator_id: Some(tm_key.clone()),
                initial_owner: Some(tm_key.clone()),
                agent_key: Some(tm_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create child task")
        .snapshot;

    put_task_in_waiting(&rt, &tm.task_id, "Handed off to worker");
    rt.stop_task(&child.task_id, "stopped from UI V2")
        .await
        .expect("stop child from UI");

    let future = chrono::Utc::now() + chrono::Duration::seconds(11_300);
    let acted = rt.enforce_deterministic_deadlines_at(future);
    assert!(
        !acted.contains(&tm.task_id),
        "tech_master interactive root session must NOT be failed by orphaned wait watchdog: acted={acted:?}"
    );
    let after = rt.get_task(&tm.task_id).expect("tm snapshot").snapshot;
    assert_eq!(after.status, TaskStatus::Waiting);
    assert_ne!(after.stage, Some(TaskStage::Closed));
}

#[tokio::test]
async fn non_interactive_implicit_orphaned_wait_still_fails_after_1800s() {
    let tmp = TempRunDir::new("implicit_orphan");
    let (rt, proj_id, _, implicit_key) = build_runtime(&tmp, "dg-imp-orphan");
    let imp = rt
        .create_task(
            TaskCreateInput {
                title: "Background implicit orphan".into(),
                directive: "Stuck waiting with zero targets".into(),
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
        .expect("create implicit task")
        .snapshot;

    put_task_in_waiting(&rt, &imp.task_id, "Waiting on nothing");

    let future = chrono::Utc::now() + chrono::Duration::seconds(2400);
    let acted = rt.enforce_deterministic_deadlines_at(future);
    assert!(
        !acted.contains(&imp.task_id),
        "non-interactive implicit waiting task must NOT be killed by rigid 1800s timer: acted={acted:?}"
    );
    let snap = rt.get_task(&imp.task_id).expect("waiting implicit").snapshot;
    assert_eq!(snap.status, TaskStatus::Waiting);
    assert_ne!(snap.stage, Some(TaskStage::Closed));
}

#[tokio::test]
async fn non_interactive_parent_wait_anchor_resets_when_long_running_child_finishes() {
    let tmp = TempRunDir::new("parent_anchor_reset");
    let (rt, proj_id, _, implicit_key) = build_runtime(&tmp, "dg-anchor");
    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit parent".into(),
                directive: "Wait for long child".into(),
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
        .expect("create implicit parent")
        .snapshot;
    let child = rt
        .create_task(
            TaskCreateInput {
                title: "Long-running child".into(),
                directive: "Work for 3 hours".into(),
                project_id: Some(proj_id),
                parent_task_id: Some(parent.task_id.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create child")
        .snapshot;

    put_task_in_waiting(&rt, &parent.task_id, "Waiting on long child");
    rt.stop_task(&child.task_id, "stopped after long run")
        .await
        .expect("stop child");

    // Backdate parent's updated_at by 3h while child's updated_at stays at "now".
    let now = chrono::Utc::now();
    let mut old_parent = rt.get_task(&parent.task_id).expect("parent snap").snapshot;
    old_parent.updated_at = (now - chrono::Duration::seconds(10_800)).to_rfc3339();
    rt.cache_task_snapshot(&parent.task_id, old_parent);

    // 10s after child closed, parent must NOT inherit the 3h child runtime as orphaned wait.
    let shortly_after = now + chrono::Duration::seconds(10);
    let acted_early = rt.enforce_deterministic_deadlines_at(shortly_after);
    assert!(
        !acted_early.contains(&parent.task_id),
        "non-interactive parent must NOT be killed immediately after long child stops: acted={acted_early:?}"
    );
    assert_eq!(
        rt.get_task(&parent.task_id).expect("parent still waiting").snapshot.status,
        TaskStatus::Waiting
    );

    // Even after 1800s pass after child closed, rigid timer must NOT kill parent to Failed.
    let later = now + chrono::Duration::seconds(2400);
    let acted_late = rt.enforce_deterministic_deadlines_at(later);
    assert!(
        !acted_late.contains(&parent.task_id),
        "non-interactive parent must NOT be killed by rigid 1800s timer after child close: acted={acted_late:?}"
    );
    assert_eq!(
        rt.get_task(&parent.task_id).expect("parent still waiting").snapshot.status,
        TaskStatus::Waiting
    );
}

#[tokio::test]
async fn orphaned_waiting_interactive_root_is_recovered_and_not_left_deadlocked() {
    let tmp = TempRunDir::new("orphan_recovery");
    let (rt, proj_id, explicit_key, _) = build_runtime(&tmp, "dg-orphan-recover");
    let explicit = create_explicit_main_task(&rt, &proj_id, &explicit_key, &tmp.ws_dir, "Orphan root");
    put_task_in_waiting(&rt, &explicit.task_id, "等待一个已不存在的审查");

    let before = rt.get_task(&explicit.task_id).expect("snapshot").snapshot;
    assert_eq!(before.status, TaskStatus::Waiting);
    assert_eq!(before.agent_key.as_deref(), Some(explicit_key.as_str()));

    let now = chrono::Utc::now();
    let acted = rt.recover_orphaned_waiting_roots_at(now);
    assert_eq!(acted, vec![explicit.task_id.clone()], "orphaned root must be recovered");

    let after = rt.get_task(&explicit.task_id).expect("snapshot after recovery").snapshot;
    assert_ne!(after.status, TaskStatus::Waiting, "recovered root must leave Waiting");
    assert_ne!(after.stage, Some(TaskStage::Closed), "recovery must not kill the user task");

    // Cooldown prevents tight watchdog loops within 60s.
    let immediate = rt.recover_orphaned_waiting_roots_at(now + chrono::Duration::seconds(5));
    assert!(immediate.is_empty(), "orphan recovery must respect cooldown: {immediate:?}");
}

#[tokio::test]
async fn waiting_root_with_live_delegated_peer_is_not_orphan_but_recovers_after_peer_closes() {
    let tmp = TempRunDir::new("orphan_waits_peer");
    let (rt, proj_id, explicit_key, implicit_key) = build_runtime(&tmp, "dg-orphan-peer");
    let explicit = create_explicit_main_task(&rt, &proj_id, &explicit_key, &tmp.ws_dir, "Explicit root");

    let mut spawn_args = BTreeMap::new();
    spawn_args.insert("title".into(), json!("Delegated peer"));
    spawn_args.insert("directive".into(), json!("Review work"));
    spawn_args.insert("taskKind".into(), json!("fast"));
    spawn_args.insert("toAgentKey".into(), json!(implicit_key));
    let spawn_res = rt
        .handle_kernel_tool(
            &explicit.task_id,
            &explicit,
            &explicit_key,
            &ToolCall {
                call_id: "c-spawn-orphan".into(),
                name: "task.create".into(),
                arguments: spawn_args,
            },
            &[],
        )
        .await
        .expect("task.create handled");
    assert!(spawn_res.ok, "task.create must succeed: {}", spawn_res.output);
    let peer_id = serde_json::from_str::<Value>(&spawn_res.output)
        .expect("spawn json")["taskId"]
        .as_str()
        .expect("peer taskId")
        .to_string();
    let peer = rt.get_task(&peer_id).expect("peer task").snapshot;
    assert_eq!(peer.origin_task_id.as_deref(), Some(explicit.task_id.as_str()));

    put_task_in_waiting(&rt, &explicit.task_id, "Waiting on delegated review");

    let live = rt.recover_orphaned_waiting_roots_at(chrono::Utc::now());
    assert!(
        !live.contains(&explicit.task_id),
        "root waiting on a live delegated peer must not be treated as orphan: {live:?}"
    );

    ha_operators::task_ops::task_close_with_delivery_op(
        &rt.store,
        &peer_id,
        "admin",
        &[],
        "failed",
        Some("peer ended"),
        Some(ha_types::DeliveryOutcome::Rejected),
    )
    .expect("close peer");
    let closed_peer = rt.store.rebuild_task_snapshot(&peer_id).expect("rebuild peer");
    rt.cache_task_snapshot(&peer_id, closed_peer);

    let recovered = rt.recover_orphaned_waiting_roots_at(chrono::Utc::now());
    assert!(
        recovered.contains(&explicit.task_id),
        "root whose only delegated peer closed must be recovered from Waiting: {recovered:?}"
    );
}
