//! Blackbox empirical tests for `deadline_guard` unresolved-wait parity and
//! `exec.cancel` -> `turn.end` delivery settlement.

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
            PathBuf::from("/Volumes/extension/tmp/humanagent")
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

    let acted_orphan = rt.enforce_deterministic_deadlines_at(future);
    assert!(
        acted_orphan.contains(&explicit.task_id),
        "once delegated Lead closes, genuine orphaned wait must still be closed by deadline_guard"
    );
    let closed_explicit = rt
        .get_task(&explicit.task_id)
        .expect("closed explicit snapshot")
        .snapshot;
    assert_eq!(closed_explicit.status, TaskStatus::Failed);
    let summary = rt
        .store
        .replay(&rt.store.journal_path(&explicit.task_id))
        .into_iter()
        .rev()
        .find(|e| e.kind == "task.closed")
        .and_then(|e| e.data.get("summary").and_then(Value::as_str).map(String::from))
        .unwrap_or_default();
    assert!(
        summary.contains("delegatedPeers=0"),
        "orphaned wait failure summary must include diagnostic counts: {summary}"
    );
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
        .create_structured_ticket_with_wakeup_status_admitted(
            &proj_b,
            "simple",
            "Cross-project SLA",
            "Do cross-project check",
            None,
            &explicit_key,
            Some(&explicit.task_id),
            &[],
            None,
            false,
            None,
        )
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

    let mut vdag_args = BTreeMap::new();
    vdag_args.insert(
        "nodes".into(),
        json!([
            {
                "id": "sleep_node",
                "tool": "exec_command",
                "args": {
                    "command": "sleep 30",
                    "managed": true,
                    "timeoutSecs": 60
                }
            }
        ]),
    );
    let start_res = rt
        .handle_kernel_tool(
            &worker.task_id,
            &worker,
            &implicit_key,
            &ToolCall {
                call_id: "c-start-exec".into(),
                name: "vdag.exec".into(),
                arguments: vdag_args,
            },
            &[],
        )
        .await
        .expect("vdag.exec handled");
    assert!(start_res.ok, "vdag.exec must start managed command: {}", start_res.output);
    let start_json: Value = serde_json::from_str(&start_res.output).expect("vdag json");
    let step_json = &start_json["steps"][0]["json"];
    let job_id = step_json["jobId"]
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
