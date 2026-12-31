use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime, StructuredTicketCreateInput};
use ha_store::JsonlStore;
use ha_types::{DeliveryOutcome, JournalEntry, SubagentRole, TaskStage, TaskStatus, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

fn make_temp_runtime(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!(
        "ha-closed-lifecycle-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create temp data root");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, false), dir)
}

fn to_args(v: Value) -> BTreeMap<String, Value> {
    v.as_object().cloned().expect("object args").into_iter().collect()
}

fn seed_explicit_with_detached_lead_and_worker(
    rt: &Arc<KernelRuntime>,
    pid: &str,
    session_id: &str,
) -> (ha_types::TaskSnapshot, ha_types::TaskSnapshot, ha_types::TaskSnapshot) {
    let exp_ak = format!("{pid}:explicit");
    let imp_ak = format!("{pid}:implicit");

    let exp = rt
        .create_task(
            TaskCreateInput {
                title: "Root Explicit".into(),
                directive: "Coordinate feature".into(),
                project_id: Some(pid.to_string()),
                creator_id: Some("user".into()),
                initial_owner: Some(exp_ak.clone()),
                agent_key: Some(exp_ak.clone()),
                session_id: Some(session_id.to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create explicit")
        .snapshot;

    let imp = rt
        .create_task(
            TaskCreateInput {
                title: "Detached Implicit".into(),
                directive: "Execute feature".into(),
                project_id: Some(pid.to_string()),
                parent_task_id: None,
                creator_id: Some(exp_ak.clone()),
                manager_id: Some(exp_ak.clone()),
                initial_owner: Some(imp_ak.clone()),
                agent_key: Some(imp_ak),
                session_id: Some(session_id.to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create detached implicit")
        .snapshot;
    rt.store
        .append(
            &rt.store.journal_path(&imp.task_id),
            "task.updated",
            BTreeMap::from([
                ("status".into(), json!("waiting")),
                ("deliveryOutcome".into(), json!("handed_off")),
            ]),
        )
        .expect("mark implicit waiting handed_off");
    rt.commit_task_state_and_broadcast(&imp.task_id, "task.updated", json!({}))
        .expect("refresh implicit snapshot");

    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "Running Worker".into(),
                directive: "Work".into(),
                project_id: Some(pid.to_string()),
                parent_task_id: Some(imp.task_id.clone()),
                creator_id: Some(format!("{pid}:implicit")),
                manager_id: Some(format!("{pid}:implicit")),
                initial_owner: Some(format!("{pid}:implicit")),
                agent_key: Some(format!("{pid}:implicit")),
                subagent_role: Some(SubagentRole::Worker),
                session_id: Some(session_id.to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create worker")
        .snapshot;
    rt.store
        .append(&rt.store.journal_path(&worker.task_id), "task.started", BTreeMap::new())
        .expect("mark worker started");
    rt.commit_task_state_and_broadcast(&worker.task_id, "task.updated", json!({}))
        .expect("refresh worker snapshot");
    rt.mark_task_active_for_test(&worker.task_id);

    (exp, imp, worker)
}

#[tokio::test]
async fn explicit_turn_end_with_executed_pending_review_waits_and_never_kills_live_detached_lead_or_workers() {
    let (rt, dir) = make_temp_runtime("explicit-wait-epr");
    let ws = rt.create_workspace_with_machine("App", dir.to_str().unwrap(), None, None);
    let pid = ws.projects[0].id.clone();
    let exp_ak = format!("{pid}:explicit");
    let (exp, imp, worker) = seed_explicit_with_detached_lead_and_worker(&rt, &pid, "main");

    let exp_now = rt.get_task(&exp.task_id).unwrap().snapshot;
    let res = rt
        .handle_kernel_tool(
            &exp.task_id,
            &exp_now,
            &exp_ak,
            &ToolCall {
                call_id: "c-exp-epr".into(),
                name: "turn.end".into(),
                arguments: to_args(json!({
                    "outcome": "succeeded",
                    "deliveryOutcome": DeliveryOutcome::ExecutedPendingReview.as_str(),
                    "summary": "Handled downstream escalation; lead still running.",
                    "userSummary": "局部请示已裁决，主线仍在执行。",
                    "needsUserCorrection": false
                })),
            },
            &[],
        )
        .await
        .expect("explicit turn.end");
    assert!(res.ok, "turn.end failed: {}", res.output);
    let out: Value = serde_json::from_str(&res.output).expect("json output");
    assert_eq!(out["standbyWaitingChildren"], json!(true), "must wait for live detached lead: {out}");

    let exp_after = rt.get_task(&exp.task_id).unwrap().snapshot;
    let imp_after = rt.get_task(&imp.task_id).unwrap().snapshot;
    let worker_after = rt.get_task(&worker.task_id).unwrap().snapshot;
    assert_ne!(exp_after.stage, Some(TaskStage::Closed));
    assert_eq!(exp_after.status, TaskStatus::Waiting);
    assert_ne!(imp_after.stage, Some(TaskStage::Closed));
    assert_ne!(worker_after.stage, Some(TaskStage::Closed));
    assert!(rt.is_task_active(&worker.task_id), "worker must remain active");
    assert!(
        rt.read_chat_history_for_session(Some(&exp_ak), Some("main"))
            .iter()
            .all(|e| e.data.get("isTaskConclusion").and_then(Value::as_bool) != Some(true)),
        "must NOT emit conclusion card while detached lead/worker are live"
    );
}

#[tokio::test]
async fn explicit_turn_end_stopped_with_live_detached_lead_is_rejected_and_preserves_workers() {
    let (rt, dir) = make_temp_runtime("explicit-stopped-live");
    let ws = rt.create_workspace_with_machine("App", dir.to_str().unwrap(), None, None);
    let pid = ws.projects[0].id.clone();
    let exp_ak = format!("{pid}:explicit");
    let (exp, imp, worker) = seed_explicit_with_detached_lead_and_worker(&rt, &pid, "main");

    let exp_now = rt.get_task(&exp.task_id).unwrap().snapshot;
    let res = rt
        .handle_kernel_tool(
            &exp.task_id,
            &exp_now,
            &exp_ak,
            &ToolCall {
                call_id: "c-exp-stop".into(),
                name: "turn.end".into(),
                arguments: to_args(json!({
                    "outcome": "stopped",
                    "deliveryOutcome": DeliveryOutcome::HandedOff.as_str(),
                    "summary": "Yield without closing parent.",
                    "userSummary": "非结案让出。",
                    "needsUserCorrection": false
                })),
            },
            &[],
        )
        .await
        .expect("explicit turn.end stopped");
    assert!(!res.ok, "turn.end(stopped) must be rejected when live detached lead exists");

    assert_ne!(rt.get_task(&exp.task_id).unwrap().snapshot.stage, Some(TaskStage::Closed));
    assert_ne!(rt.get_task(&imp.task_id).unwrap().snapshot.stage, Some(TaskStage::Closed));
    assert_ne!(rt.get_task(&worker.task_id).unwrap().snapshot.stage, Some(TaskStage::Closed));
    assert!(rt.is_task_active(&worker.task_id));
}

#[tokio::test]
async fn explicit_task_close_with_live_detached_lead_is_rejected_and_preserves_workers() {
    let (rt, dir) = make_temp_runtime("explicit-close-rejected");
    let ws = rt.create_workspace_with_machine("App", dir.to_str().unwrap(), None, None);
    let pid = ws.projects[0].id.clone();
    let exp_ak = format!("{pid}:explicit");
    let (exp, imp, worker) = seed_explicit_with_detached_lead_and_worker(&rt, &pid, "main");

    let exp_now = rt.get_task(&exp.task_id).unwrap().snapshot;
    let res = rt
        .handle_kernel_tool(
            &exp.task_id,
            &exp_now,
            &exp_ak,
            &ToolCall {
                call_id: "c-close-exp".into(),
                name: "task.close".into(),
                arguments: to_args(json!({
                    "taskId": "",
                    "outcome": "succeeded",
                    "summary": "Done delivering",
                    "userReply": "Feature delivered cleanly.",
                    "needsUserCorrection": false
                })),
            },
            &[],
        )
        .await
        .expect("task.close explicit");
    assert!(!res.ok, "explicit close must be rejected while detached lead/worker are live, got: {}", res.output);

    assert_ne!(rt.get_task(&imp.task_id).unwrap().snapshot.stage, Some(TaskStage::Closed));
    assert_ne!(rt.get_task(&worker.task_id).unwrap().snapshot.stage, Some(TaskStage::Closed));
    assert!(rt.is_task_active(&worker.task_id));
}

#[tokio::test]
async fn implicit_turn_end_verified_delivered_with_running_worker_waits_and_never_kills_worker() {
    let (rt, dir) = make_temp_runtime("implicit-wait-vd");
    let ws = rt.create_workspace_with_machine("App", dir.to_str().unwrap(), None, None);
    let pid = ws.projects[0].id.clone();
    let exp_ak = format!("{pid}:explicit");
    let imp_ak = format!("{pid}:implicit");

    let imp = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit Lead".into(),
                directive: "Run wave".into(),
                project_id: Some(pid.clone()),
                creator_id: Some(exp_ak.clone()),
                manager_id: Some(exp_ak),
                initial_owner: Some(imp_ak.clone()),
                agent_key: Some(imp_ak.clone()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "Running Worker".into(),
                directive: "Still working".into(),
                project_id: Some(pid),
                parent_task_id: Some(imp.task_id.clone()),
                creator_id: Some(imp_ak.clone()),
                manager_id: Some(imp_ak.clone()),
                initial_owner: Some(imp_ak.clone()),
                agent_key: Some(imp_ak.clone()),
                subagent_role: Some(SubagentRole::Worker),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.store
        .append(&rt.store.journal_path(&worker.task_id), "task.started", BTreeMap::new())
        .unwrap();
    rt.commit_task_state_and_broadcast(&worker.task_id, "task.updated", json!({}))
        .expect("refresh worker snapshot");
    rt.mark_task_active_for_test(&worker.task_id);

    let imp_now = rt.get_task(&imp.task_id).unwrap().snapshot;
    let res = rt
        .handle_kernel_tool(
            &imp.task_id,
            &imp_now,
            &imp_ak,
            &ToolCall {
                call_id: "c-imp-vd".into(),
                name: "turn.end".into(),
                arguments: to_args(json!({
                    "outcome": "succeeded",
                    "deliveryOutcome": "verified_delivered",
                    "summary": "Wait for running worker",
                    "userSummary": "Wait for running worker"
                })),
            },
            &[],
        )
        .await
        .expect("implicit turn.end");
    assert!(res.ok, "implicit turn.end failed: {}", res.output);
    let out: Value = serde_json::from_str(&res.output).expect("json output");
    assert_eq!(out["standbyWaitingChildren"], json!(true), "must wait for running worker: {out}");

    let worker_after = rt.get_task(&worker.task_id).unwrap().snapshot;
    assert_ne!(worker_after.stage, Some(TaskStage::Closed));
    assert!(rt.is_task_active(&worker.task_id));
}

#[test]
fn snapshot_failed_and_accepted_converge_stage_to_closed() {
    let entry = |seq: u64, kind: &str, data: Value| JournalEntry {
        seq,
        ts: format!("2026-12-28T00:00:0{seq}Z"),
        kind: kind.into(),
        data: data.as_object().cloned().unwrap().into_iter().collect(),
    };
    let failed = JsonlStore::task_snapshot_from_entries(
        "t-fail",
        &[
            entry(1, "task.created", json!({"title": "T"})),
            entry(2, "task.failed", json!({"code": "fatal", "message": "boom", "retryable": false})),
        ],
    )
    .expect("fold failed");
    assert_eq!(failed.status, TaskStatus::Failed);
    assert_eq!(failed.stage, Some(TaskStage::Closed), "non-retryable task.failed must converge stage=Closed");

    let accepted = JsonlStore::task_snapshot_from_entries(
        "t-acc",
        &[
            entry(1, "task.created", json!({"title": "T"})),
            entry(2, "task.accepted", json!({})),
        ],
    )
    .expect("fold accepted");
    assert_eq!(accepted.status, TaskStatus::Succeeded);
    assert_eq!(accepted.stage, Some(TaskStage::Closed), "task.accepted(succeeded) must converge stage=Closed");
}

#[tokio::test]
async fn explicit_turn_end_without_delegations_stays_idle_yielded_without_forced_admin_close() {
    let (rt, dir) = make_temp_runtime("explicit-turn-end-idle");
    let ws = rt.create_workspace_with_machine("App", dir.to_str().unwrap(), None, None);
    let pid = ws.projects[0].id.clone();
    let exp_ak = format!("{pid}:explicit");

    let exp = rt
        .create_task(
            TaskCreateInput {
                title: "Readonly Q&A".into(),
                directive: "Answer user".into(),
                project_id: Some(pid),
                creator_id: Some("user".into()),
                initial_owner: Some(exp_ak.clone()),
                agent_key: Some(exp_ak.clone()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let res = rt
        .handle_kernel_tool(
            &exp.task_id,
            &exp,
            &exp_ak,
            &ToolCall {
                call_id: "c-exp-end".into(),
                name: "turn.end".into(),
                arguments: to_args(json!({
                    "outcome": "succeeded",
                    "deliveryOutcome": DeliveryOutcome::InvestigatedOnly.as_str(),
                    "summary": "Investigation complete",
                    "userSummary": "Investigation complete and reported to user.",
                    "needsUserCorrection": false
                })),
            },
            &[],
        )
        .await
        .expect("explicit turn.end");
    assert!(res.ok, "explicit turn.end failed: {}", res.output);
    let after = rt.get_task(&exp.task_id).unwrap().snapshot;
    assert_ne!(
        after.stage,
        Some(TaskStage::Closed),
        "explicit turn.end without task.close must remain IdleYielded, not forcibly closed by admin"
    );
    let entries = rt.store.replay(&rt.store.journal_path(&exp.task_id));
    assert!(
        entries.iter().all(|e| e.kind != "task.closed"),
        "must not append admin task.closed on Idle turn.end"
    );
    assert!(
        rt.read_chat_history_for_session(Some(&exp_ak), Some("main"))
            .iter()
            .all(|e| e.data.get("isTaskConclusion").and_then(Value::as_bool) != Some(true)),
        "must NOT emit isTaskConclusion card on Idle turn.end"
    );
}

#[tokio::test]
async fn boot_reconcile_preserves_idle_yielded_tasks_and_never_kills_live_descendants() {
    let (rt, dir) = make_temp_runtime("reconcile-preserves-idle");
    let ws = rt.create_workspace_with_machine("App", dir.to_str().unwrap(), None, None);
    let pid = ws.projects[0].id.clone();
    let (exp, imp, worker) = seed_explicit_with_detached_lead_and_worker(&rt, &pid, "main");

    // Yield explicit task as IdleYielded (status=Succeeded, stage!=Closed)
    rt.store
        .append(
            &rt.store.journal_path(&exp.task_id),
            "task.updated",
            BTreeMap::from([("status".into(), json!("succeeded"))]),
        )
        .expect("mark idle yielded");
    rt.commit_task_state_and_broadcast(&exp.task_id, "task.updated", json!({}))
        .expect("refresh explicit snapshot");

    let summary = rt.reconcile_global_ticket_and_bug_states();
    assert_eq!(summary["convergedZombieTasks"], json!(0));

    let exp_after = rt.get_task(&exp.task_id).unwrap().snapshot;
    let imp_after = rt.get_task(&imp.task_id).unwrap().snapshot;
    let worker_after = rt.get_task(&worker.task_id).unwrap().snapshot;
    assert_ne!(
        exp_after.stage,
        Some(TaskStage::Closed),
        "reconcile must NOT forcibly close IdleYielded task"
    );
    assert_ne!(imp_after.stage, Some(TaskStage::Closed));
    assert_ne!(worker_after.stage, Some(TaskStage::Closed));
    assert!(rt.is_task_active(&worker.task_id));
}

#[tokio::test]
async fn settled_ticket_auto_archives_sub_session_and_reconcile_cleans_stale_empty_subs() {
    let (rt, dir) = make_temp_runtime("ticket-auto-archive");
    let ws_a = rt.create_workspace_with_machine("FlClash", dir.to_str().unwrap(), None, None);
    let ws_b = rt.create_workspace_with_machine("zterm", dir.to_str().unwrap(), None, None);
    let pid_a = ws_a.projects[0].id.clone();
    let pid_b = ws_b.projects[0].id.clone();
    let exp_a = format!("{pid_a}:explicit");
    let exp_b = format!("{pid_b}:explicit");

    let (tkt, created) = rt
        .create_structured_ticket_with_wakeup_status_admitted(StructuredTicketCreateInput {
            target_proj: &pid_b,
            kind: "feature",
            title: "Provide OTA route".into(),
            description: "Need endpoint".into(),
            requested_assignee: Some(&exp_b),
            from_agent_key: &exp_a,
            from_task_id: None,
            bug_ids: &[],
            remote_origin: None,
            suppress_explicit_wakeup: false,
            pre_admitted: None,
        })
        .expect("create cross-project ticket");
    assert!(created);
    assert!(
        rt.list_sessions_for_agent(&exp_b, true, Some(20))
            .iter()
            .all(|s| !s.session_id.starts_with("tkt-")),
        "cross-project ticket must route to the unique main session without spawning #tkt-* sub-session"
    );
    let triage_task = rt
        .list_tasks(Some(&pid_b))
        .into_iter()
        .find(|t| t.snapshot.ticket_id.as_deref() == Some(tkt.ticket_id.as_str()))
        .expect("ticket triage task created on unique main session")
        .snapshot;
    assert_eq!(triage_task.session_id.as_deref(), Some("main"));

    ha_runtime::tickets::settle_ticket_via_chip(
        &rt,
        &tkt.ticket_id,
        &exp_b,
        (false, "Delivered endpoint"),
        Some(DeliveryOutcome::VerifiedDelivered),
        (true, None),
    )
    .expect("resolve ticket");

    assert!(
        rt.list_sessions_for_agent(&exp_b, true, Some(20))
            .iter()
            .all(|s| !s.session_id.starts_with("tkt-")),
        "still zero #tkt-* sub-sessions after ticket resolves"
    );
}
