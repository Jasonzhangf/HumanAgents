//! Integration tests for Leader-outlives-Worker lifecycle invariants and UI projection visibility.

use mini_config::{TaskStage, TaskStatus};
use mini_skeleton::projection::{build_ui_projection, project_task_for_ui};
use mini_skeleton::turn_loop::MultiTurnOutcome;
use mini_skeleton::turn_settlement::{settle_dispatched_turn_err, settle_dispatched_turn_ok};
use mini_skeleton::{MiniRuntime, MiniRuntimeConfig, ProviderMode, ToolRuntimeHooks};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-ll-{tag}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).expect("create temp root");
        Self(dir)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        if self.0.exists() {
            if let Err(err) = fs::remove_dir_all(&self.0) {
                eprintln!("cleanup temp root {} failed: {err}", self.0.display());
            }
        }
    }
}

async fn boot_rt(root: &TempRoot) -> Arc<MiniRuntime> {
    MiniRuntime::boot(MiniRuntimeConfig {
        data_root: root.0.clone(),
        ui_root: None,
        provider_mode: ProviderMode::FakeEcho,
        plugins_search_dir: None,
        auto_load_plugins: false,
        watch_declarative: false,
        enable_queue_pump: false,
    })
    .await
    .expect("boot runtime")
}

fn base_outcome(task_id: &str, turn_end_status: Option<&str>) -> MultiTurnOutcome {
    MultiTurnOutcome {
        ok: true,
        task_id: task_id.to_string(),
        final_reply: "done".to_string(),
        backend_used: "fake".to_string(),
        steps_executed: 1,
        tool_calls_executed: 1,
        stopped: false,
        awaiting_human: false,
        frozen_for_restart: false,
        hit_step_limit: false,
        turn_end_status: turn_end_status.map(str::to_string),
        compacted_checkpoint_id: None,
        pinned_bundle_version: "1".to_string(),
        pinned_bundle_revision: 1,
        policy_version: "policy-v2".to_string(),
        tool_schema_version: "tool-schema-v2".to_string(),
    }
}

fn set_task_state(rt: &MiniRuntime, task_id: &str, owner: &str, status: TaskStatus, stage: TaskStage) {
    let mut task = rt.store.snapshot().tasks[task_id].clone();
    task.current_owner = owner.to_string();
    task.status = status;
    task.stage = stage;
    rt.store.update_task_in_memory(task);
}

#[tokio::test]
async fn close_archive_and_stop_emit_soft_advisory_instead_of_hard_blocking() {
    let root = TempRoot::new("close-advisory");
    let rt = boot_rt(&root).await;

    let leader = rt
        .create_task("leader".into(), "lead".into(), Some("proj-a".into()), Some("proj-a:explicit".into()))
        .expect("create leader");
    let sub = rt
        .create_task_with_parent(
            "sub-leader".into(),
            "sub".into(),
            Some("proj-a".into()),
            Some("proj-a:implicit".into()),
            Some(leader.task_id.clone()),
        )
        .expect("create sub-leader");
    let worker = rt
        .create_task_with_parent(
            "worker".into(),
            "work".into(),
            Some("proj-a".into()),
            Some("proj-a:worker".into()),
            Some(sub.task_id.clone()),
        )
        .expect("create worker");

    for op in ["close", "archive", "stop"] {
        set_task_state(&rt, &leader.task_id, "proj-a:explicit", TaskStatus::ReadyForReview, TaskStage::ReadyForReview);
        set_task_state(&rt, &sub.task_id, "proj-a:implicit", TaskStatus::Waiting, TaskStage::WaitingUser);
        set_task_state(&rt, &worker.task_id, "proj-a:worker", TaskStatus::Running, TaskStage::Executing);

        let res = rt
            .task_op(&leader.task_id, op, &json!({}))
            .unwrap_or_else(|e| panic!("leader `{op}` must NOT hard-block: {e}"));
        assert_eq!(res["advisory"]["code"], "ACTIVE_CHILDREN_ADVISORY", "op={op}");
        assert_eq!(res["advisory"]["nonBlocking"], true, "op={op}");
        let leader_after = rt.store.snapshot().tasks[&leader.task_id].clone();
        assert_eq!(leader_after.extra["lastLifecycleAdvisory"]["code"], "ACTIVE_CHILDREN_ADVISORY");
        let journal = rt.store.read_journal(&leader.task_id).expect("read journal");
        assert!(journal.records.iter().any(|e| e.kind == "task.advisory"));
    }

    // Once all descendants terminate, leader closes without advisory.
    set_task_state(&rt, &leader.task_id, "proj-a:explicit", TaskStatus::ReadyForReview, TaskStage::ReadyForReview);
    set_task_state(&rt, &sub.task_id, "proj-a:implicit", TaskStatus::Succeeded, TaskStage::Closed);
    set_task_state(&rt, &worker.task_id, "proj-a:worker", TaskStatus::Succeeded, TaskStage::Closed);
    let closed = rt
        .task_op(&leader.task_id, "close", &json!({}))
        .expect("leader close succeeds cleanly");
    assert!(closed.get("advisory").is_none());
}

#[tokio::test]
async fn settlement_holds_root_and_sub_leader_waiting_while_children_inflight() {
    let root = TempRoot::new("settle-hold");
    let rt = boot_rt(&root).await;
    let cooldowns = Mutex::new(BTreeMap::new());

    let leader = rt
        .create_task("leader".into(), "lead".into(), Some("proj-b".into()), Some("proj-b:explicit".into()))
        .expect("leader");
    let sub = rt
        .create_task_with_parent(
            "sub-leader".into(),
            "sub".into(),
            Some("proj-b".into()),
            Some("proj-b:implicit".into()),
            Some(leader.task_id.clone()),
        )
        .expect("sub");
    let worker = rt
        .create_task_with_parent(
            "worker".into(),
            "work".into(),
            Some("proj-b".into()),
            Some("proj-b:worker".into()),
            Some(sub.task_id.clone()),
        )
        .expect("worker");

    set_task_state(&rt, &worker.task_id, "proj-b:worker", TaskStatus::Running, TaskStage::Executing);

    // Sub-leader reporting blocked must stay Waiting (not ReadyForReview) while worker runs.
    set_task_state(&rt, &sub.task_id, "proj-b:implicit", TaskStatus::Running, TaskStage::Executing);
    let sub_snap = rt.store.snapshot().tasks[&sub.task_id].clone();
    settle_dispatched_turn_ok(&rt, sub_snap, base_outcome(&sub.task_id, Some("blocked")), &cooldowns).await;
    let sub_after = rt.store.snapshot().tasks[&sub.task_id].clone();
    assert_eq!(sub_after.status, TaskStatus::Waiting);
    assert_eq!(sub_after.extra["waitingReason"], "waiting_children");
    assert_eq!(sub_after.extra["waitDetail"], "等待 1 个子任务完成");

    // Root leader reporting succeeded must stay Waiting while grandchild runs.
    set_task_state(&rt, &leader.task_id, "proj-b:explicit", TaskStatus::Running, TaskStage::Executing);
    let leader_snap = rt.store.snapshot().tasks[&leader.task_id].clone();
    settle_dispatched_turn_ok(&rt, leader_snap, base_outcome(&leader.task_id, Some("succeeded")), &cooldowns).await;
    let leader_after = rt.store.snapshot().tasks[&leader.task_id].clone();
    assert_eq!(leader_after.status, TaskStatus::Waiting);
    assert_eq!(leader_after.extra["waitingReason"], "waiting_children");
    assert_eq!(leader_after.extra["waitDetail"], "等待 2 个子任务完成");
}

#[tokio::test]
async fn closing_leader_cascade_settles_ready_for_review_children() {
    let root = TempRoot::new("cascade-rfr");
    let rt = boot_rt(&root).await;
    let cooldowns = Mutex::new(BTreeMap::new());

    let leader = rt
        .create_task("leader".into(), "lead".into(), Some("proj-c".into()), Some("proj-c:explicit".into()))
        .expect("leader");
    let child = rt
        .create_task_with_parent(
            "worker-rfr".into(),
            "work".into(),
            Some("proj-c".into()),
            Some("proj-c:worker".into()),
            Some(leader.task_id.clone()),
        )
        .expect("child");

    set_task_state(&rt, &child.task_id, "proj-c:worker", TaskStatus::ReadyForReview, TaskStage::ReadyForReview);
    set_task_state(&rt, &leader.task_id, "proj-c:explicit", TaskStatus::Running, TaskStage::Executing);
    let leader_snap = rt.store.snapshot().tasks[&leader.task_id].clone();
    settle_dispatched_turn_ok(&rt, leader_snap, base_outcome(&leader.task_id, None), &cooldowns).await;

    let snap = rt.store.snapshot();
    let l_after = &snap.tasks[&leader.task_id];
    let c_after = &snap.tasks[&child.task_id];
    assert_eq!(l_after.status, TaskStatus::Succeeded);
    assert_eq!(l_after.stage, TaskStage::Closed);
    assert!(l_after.extra.get("waitingReason").is_none());
    assert_eq!(c_after.status, TaskStatus::Succeeded);
    assert_eq!(c_after.stage, TaskStage::Closed);
    assert_eq!(c_after.extra["closedByParentTaskId"], leader.task_id);
    assert_eq!(c_after.extra["closeReason"], "parent_closed_settled_handoff");
}

#[tokio::test]
async fn projection_marks_waiting_leader_with_inflight_child_as_reasoning() {
    let root = TempRoot::new("proj-supervising");
    let rt = boot_rt(&root).await;

    let leader = rt
        .create_task("t-leader".into(), "lead".into(), Some("proj-d".into()), Some("proj-d:explicit".into()))
        .expect("leader");
    let worker = rt
        .create_task_with_parent(
            "t-worker".into(),
            "work".into(),
            Some("proj-d".into()),
            Some("proj-d:worker".into()),
            Some(leader.task_id.clone()),
        )
        .expect("worker");
    let idle_wait = rt
        .create_task("t-idle".into(), "wait".into(), Some("proj-d".into()), Some("proj-d:other".into()))
        .expect("idle");

    set_task_state(&rt, &leader.task_id, "proj-d:explicit", TaskStatus::Waiting, TaskStage::WaitingUser);
    set_task_state(&rt, &worker.task_id, "proj-d:worker", TaskStatus::Running, TaskStage::Executing);
    set_task_state(&rt, &idle_wait.task_id, "proj-d:other", TaskStatus::Waiting, TaskStage::WaitingUser);

    let snap = rt.store.snapshot();
    let tasks = [
        &snap.tasks[&leader.task_id],
        &snap.tasks[&worker.task_id],
        &snap.tasks[&idle_wait.task_id],
    ];
    let proj = build_ui_projection(&tasks, 99);
    let rt_ids: Vec<&str> = proj["projects"]["proj-d"]["reasoningTasks"]
        .as_array()
        .expect("reasoningTasks")
        .iter()
        .filter_map(|v| v["taskId"].as_str())
        .collect();
    assert!(rt_ids.contains(&leader.task_id.as_str()), "supervising leader must stay visible: {rt_ids:?}");
    assert!(rt_ids.contains(&worker.task_id.as_str()), "running worker must stay visible: {rt_ids:?}");
    assert!(!rt_ids.contains(&idle_wait.task_id.as_str()), "standalone waiting task stays idle: {rt_ids:?}");
    assert_eq!(proj["agents"]["proj-d:explicit"]["runtimeStatus"], "busy");
    assert_eq!(proj["agents"]["proj-d:other"]["runtimeStatus"], "idle");
    let worker_ui = project_task_for_ui(&snap.tasks[&worker.task_id]);
    let leader_ui = project_task_for_ui(&snap.tasks[&leader.task_id]);
    assert_eq!(worker_ui["parentTaskId"], leader.task_id);
    assert!(leader_ui["parentTaskId"].is_null());
}

#[tokio::test]
async fn consecutive_chat_submits_steer_single_interactive_task_instead_of_spawning_duplicate() {
    let root = TempRoot::new("single-interactive");
    let rt = boot_rt(&root).await;
    let agent = "proj-s:explicit";

    let (st1, axum::Json(res1)) = mini_skeleton::http::handlers_parity::handle_ui_chat_submit(
        &rt,
        &json!({ "agentKey": agent, "sessionId": "main", "input": "你有每小时的定时巡检吗？" }),
    );
    assert_eq!(st1, axum::http::StatusCode::OK);
    let tid1 = res1["taskId"].as_str().expect("tid1").to_string();
    assert_eq!(rt.store.snapshot().tasks.len(), 1);

    // Second consecutive command (no explicit mode="steer") MUST steer the same interactive task.
    let (st2, axum::Json(res2)) = mini_skeleton::http::handlers_parity::handle_ui_chat_submit(
        &rt,
        &json!({ "agentKey": agent, "sessionId": "main", "input": "还是你做了巡检 脚本有问题通知你？" }),
    );
    assert_eq!(st2, axum::http::StatusCode::OK);
    assert_eq!(res2["steered"], true);
    assert_eq!(res2["taskId"], tid1);
    assert_eq!(rt.store.snapshot().tasks.len(), 1);
    let journal = rt.store.read_journal(&tid1).expect("read journal");
    assert!(journal.records.iter().any(|e| {
        e.kind == "task.steered"
            && e.data.get("message").and_then(serde_json::Value::as_str)
                == Some("还是你做了巡检 脚本有问题通知你？")
    }));

    // Waiting (waiting_children) task MUST also be steered & woken instead of duplicated.
    set_task_state(&rt, &tid1, agent, TaskStatus::Waiting, TaskStage::WaitingUser);
    let (st3, axum::Json(res3)) = mini_skeleton::http::handlers_parity::handle_ui_chat_submit(
        &rt,
        &json!({ "agentKey": agent, "sessionId": "main", "input": "再检查一下 launchd" }),
    );
    assert_eq!(st3, axum::http::StatusCode::OK);
    assert_eq!(res3["steered"], true);
    assert_eq!(res3["taskId"], tid1);
    assert_eq!(rt.store.snapshot().tasks[&tid1].status, TaskStatus::Queued);
    assert_eq!(rt.store.snapshot().tasks.len(), 1);

    // Explicit mode="new_task" creates a new task.
    let (st4, axum::Json(res4)) = mini_skeleton::http::handlers_parity::handle_ui_chat_submit(
        &rt,
        &json!({ "agentKey": agent, "sessionId": "main", "mode": "new_task", "input": "新任务" }),
    );
    assert_eq!(st4, axum::http::StatusCode::OK);
    let tid4 = res4["taskId"].as_str().expect("tid4").to_string();
    assert_ne!(tid4, tid1);
    assert_eq!(rt.store.snapshot().tasks.len(), 2);

    // Once all tasks are terminal, a normal message creates a new task cleanly.
    set_task_state(&rt, &tid1, agent, TaskStatus::Succeeded, TaskStage::Closed);
    set_task_state(&rt, &tid4, agent, TaskStatus::Succeeded, TaskStage::Closed);
    let (st5, axum::Json(res5)) = mini_skeleton::http::handlers_parity::handle_ui_chat_submit(
        &rt,
        &json!({ "agentKey": agent, "sessionId": "main", "input": "收尾后的新问题" }),
    );
    assert_eq!(st5, axum::http::StatusCode::OK);
    let tid5 = res5["taskId"].as_str().expect("tid5").to_string();
    assert_ne!(tid5, tid1);
    assert_ne!(tid5, tid4);
    assert_eq!(rt.store.snapshot().tasks.len(), 3);
}

#[tokio::test]
async fn broken_chain_escalates_handoff_to_nearest_live_ancestor_and_probe_reports_it() {
    let root = TempRoot::new("ancestor-esc");
    let rt = boot_rt(&root).await;

    let leader = rt
        .create_task("leader".into(), "lead".into(), Some("proj-e".into()), Some("proj-e:explicit".into()))
        .expect("leader");
    let stopped_sub = rt
        .create_task_with_parent(
            "stopped-sub".into(),
            "sub".into(),
            Some("proj-e".into()),
            Some("proj-e:implicit".into()),
            Some(leader.task_id.clone()),
        )
        .expect("stopped sub");
    let worker = rt
        .create_task_with_parent(
            "worker".into(),
            "work".into(),
            Some("proj-e".into()),
            Some("proj-e:worker".into()),
            Some(stopped_sub.task_id.clone()),
        )
        .expect("worker");

    set_task_state(&rt, &leader.task_id, "proj-e:explicit", TaskStatus::Waiting, TaskStage::WaitingUser);
    set_task_state(&rt, &stopped_sub.task_id, "proj-e:implicit", TaskStatus::Stopped, TaskStage::Closed);
    set_task_state(&rt, &worker.task_id, "proj-e:worker", TaskStatus::Running, TaskStage::Executing);

    let probe = mini_skeleton::runtime_probe::build_runtime_probe_json(&rt);
    let broken = probe["dagIntegrity"]["brokenDagLinks"].as_array().expect("brokenDagLinks");
    assert_eq!(broken.len(), 1);
    assert_eq!(broken[0]["taskId"], worker.task_id);
    assert_eq!(broken[0]["nearestLiveAncestor"], leader.task_id);
    assert!(probe["pipelineSlots"]["globalCap"].as_u64().unwrap_or(0) >= 1);

    let w_snap = rt.store.snapshot().tasks[&worker.task_id].clone();
    let cooldowns = Mutex::new(BTreeMap::new());
    settle_dispatched_turn_ok(&rt, w_snap, base_outcome(&worker.task_id, Some("completed")), &cooldowns).await;

    let w_journal = rt.store.read_journal(&worker.task_id).expect("worker journal");
    let escalated = w_journal.records.iter().any(|e| {
        e.kind == "task.handoff"
            && e.data.get("toTaskId").and_then(serde_json::Value::as_str) == Some(leader.task_id.as_str())
            && e.data.get("escalatedFromParentId").and_then(serde_json::Value::as_str) == Some(stopped_sub.task_id.as_str())
    });
    assert!(escalated, "handoff must escalate to nearest live ancestor");
    assert_eq!(rt.store.snapshot().tasks[&leader.task_id].status, TaskStatus::Queued);
}

#[tokio::test]
async fn retry_reset_on_progress_stopped_error_guard_and_exhaustion_alert() {
    let root = TempRoot::new("retry-guards");
    let rt = boot_rt(&root).await;
    let cooldowns = Mutex::new(BTreeMap::new());

    let leader = rt
        .create_task("leader".into(), "lead".into(), Some("proj-r".into()), Some("proj-r:explicit".into()))
        .expect("leader");
    let child = rt
        .create_task_with_parent(
            "child".into(),
            "work".into(),
            Some("proj-r".into()),
            Some("proj-r:worker".into()),
            Some(leader.task_id.clone()),
        )
        .expect("child");
    set_task_state(&rt, &leader.task_id, "proj-r:explicit", TaskStatus::Waiting, TaskStage::WaitingUser);

    // 1. Substantive progress resets retry_count back to 0.
    let mut c = rt.store.snapshot().tasks[&child.task_id].clone();
    c.status = TaskStatus::Running;
    c.stage = TaskStage::Executing;
    c.retry_count = 7;
    rt.store.update_task_in_memory(c.clone());
    settle_dispatched_turn_ok(&rt, c, base_outcome(&child.task_id, Some("completed")), &cooldowns).await;
    assert_eq!(rt.store.snapshot().tasks[&child.task_id].retry_count, 0);

    // 2. Stopped task ignores late turn errors instead of overwriting back to Queued/Blocked.
    set_task_state(&rt, &child.task_id, "proj-r:worker", TaskStatus::Stopped, TaskStage::Closed);
    let stopped_snap = rt.store.snapshot().tasks[&child.task_id].clone();
    settle_dispatched_turn_err(&rt, stopped_snap, "TIMEOUT", "late error", &cooldowns).await;
    assert_eq!(rt.store.snapshot().tasks[&child.task_id].status, TaskStatus::Stopped);

    // 3. Retry exhaustion alerts parent/leader on board and hands off `blocked_exhausted`.
    let mut exhausting = rt.store.snapshot().tasks[&child.task_id].clone();
    exhausting.status = TaskStatus::Running;
    exhausting.stage = TaskStage::Executing;
    exhausting.retry_count = 10;
    rt.store.update_task_in_memory(exhausting.clone());
    settle_dispatched_turn_err(&rt, exhausting, "TIMEOUT", "upstream down", &cooldowns).await;
    assert_eq!(rt.store.snapshot().tasks[&child.task_id].status, TaskStatus::Blocked);
    let c_journal = rt.store.read_journal(&child.task_id).expect("child journal");
    assert!(c_journal.records.iter().any(|e| {
        e.kind == "task.handoff"
            && e.data.get("outcome").and_then(serde_json::Value::as_str) == Some("blocked_exhausted")
    }));
}

#[tokio::test]
async fn save_checkpoint_rejects_invalid_or_unknown_task_id_without_creating_dir() {
    let root = TempRoot::new("cp-validate");
    let rt = boot_rt(&root).await;
    let cp = mini_config::CheckpointData {
        checkpoint_id: "cp-test".to_string(),
        summary: "s".to_string(),
        detail: "d".to_string(),
        created_at: "2027-01-01T00:00:00Z".to_string(),
        turn_count: 1,
        parent_checkpoint_id: None,
        kind: mini_config::CheckpointKind::AgentSave,
        compaction_status: mini_config::CheckpointCompactionStatus::MechanicalOnly,
        branch_status: mini_config::CheckpointBranchStatus::Active,
        journal_from_seq: None,
        journal_to_seq: None,
        tags: Vec::new(),
        compressed: None,
        recovery_state: None,
        policy_version: None,
        tool_schema_version: None,
        extra: BTreeMap::new(),
    };
    for bad in ["task-123 REPLACE", "../escape", "nonexistent-task-id"] {
        let err = rt.save_checkpoint(bad, cp.clone()).expect_err("must reject bad/unknown taskId");
        assert!(err.contains("INVALID_TASK_ID_SEGMENT") || err.contains("CHECKPOINT_UNKNOWN_TASK"), "{err}");
        assert!(!root.0.join("tasks").join(bad).exists(), "must not create dir for {bad}");
    }
}

#[tokio::test]
async fn code_op_invokes_real_nn_code_for_search_symbols_and_files() {
    let root = TempRoot::new("code-op-real");
    let rt = boot_rt(&root).await;
    let repo = root.0.join("repo");
    fs::create_dir_all(&repo).expect("mkdir repo");
    fs::write(repo.join("sample.rs"), "pub fn probe_alpha_unique() -> u32 { 42 }\n").expect("write rs");
    let ctx = mini_skeleton::ToolExecContext {
        task_id: "t-code".into(),
        agent_key: "p:explicit".into(),
        project_id: Some("p".into()),
        workspace_root: repo.clone(),
        data_root: root.0.clone(),
        plugins: Arc::clone(&rt.plugins),
        exec_jobs: Arc::clone(&rt.exec_jobs),
        hooks: Arc::clone(&rt) as Arc<dyn ToolRuntimeHooks>,
    };
    let s_res = mini_skeleton::execute_tool_v2(
        "code.op",
        &json!({ "op": "search", "pattern": "probe_alpha_unique" }),
        &ctx,
    )
    .await;
    assert!(s_res.ok, "search failed: {:?}", s_res.output);
    assert!(s_res.output.to_string().contains("probe_alpha_unique"), "{:?}", s_res.output);

    let sym_res = mini_skeleton::execute_tool_v2(
        "code.op",
        &json!({ "op": "symbols", "symbol": "probe_alpha_unique" }),
        &ctx,
    )
    .await;
    assert!(sym_res.ok, "symbols failed: {:?}", sym_res.output);

    let f_res = mini_skeleton::execute_tool_v2("code.op", &json!({ "op": "files" }), &ctx).await;
    assert!(f_res.ok, "files failed: {:?}", f_res.output);
    assert!(f_res.output.to_string().contains("sample.rs"), "{:?}", f_res.output);

    let bad_op = mini_skeleton::execute_tool_v2("code.op", &json!({ "op": "bogus" }), &ctx).await;
    assert!(!bad_op.ok);
}

#[tokio::test]
async fn create_task_accepts_agent_key_returns_legacy_contract_and_dedups_monitor_events() {
    let root = TempRoot::new("monitor-dedup");
    let rt = boot_rt(&root).await;
    let body = json!({
        "projectId": "proj-43ed7fd5",
        "agentKey": "proj-43ed7fd5:explicit",
        "title": "[monitor:evt-unique-001]",
        "directive": "resource alert"
    });
    let (st1, axum::Json(r1)) = mini_skeleton::http::handlers_core::create_task(
        axum::extract::State(Arc::clone(&rt)),
        axum::Json(body.clone()),
    )
    .await;
    assert_eq!(st1, axum::http::StatusCode::CREATED);
    assert_eq!(r1["projectId"], "proj-43ed7fd5");
    assert_eq!(r1["agentKey"], "proj-43ed7fd5:explicit");
    assert_eq!(r1["sessionId"], "main");
    assert_eq!(r1["deduplicated"], false);
    let tid1 = r1["taskId"].as_str().expect("top-level taskId").to_string();

    let (st2, axum::Json(r2)) = mini_skeleton::http::handlers_core::create_task(
        axum::extract::State(Arc::clone(&rt)),
        axum::Json(body),
    )
    .await;
    assert_eq!(st2, axum::http::StatusCode::CREATED);
    assert_eq!(r2["taskId"], tid1);
    assert_eq!(r2["deduplicated"], true);
    assert_eq!(rt.store.snapshot().tasks.len(), 1);
}

#[tokio::test]
async fn checkpoint_op_save_persists_key_facts_artifacts_and_reports_context_folded() {
    let root = TempRoot::new("cp-stage-save");
    let rt = boot_rt(&root).await;
    let task = rt
        .create_task("stage".into(), "run".into(), Some("p".into()), Some("p:explicit".into()))
        .expect("create task");
    let ctx = mini_skeleton::ToolExecContext {
        task_id: task.task_id.clone(),
        agent_key: "p:explicit".into(),
        project_id: Some("p".into()),
        workspace_root: root.0.clone(),
        data_root: root.0.clone(),
        plugins: Arc::clone(&rt.plugins),
        exec_jobs: Arc::clone(&rt.exec_jobs),
        hooks: Arc::clone(&rt) as Arc<dyn ToolRuntimeHooks>,
    };
    let res = mini_skeleton::execute_tool_v2(
        "checkpoint.op",
        &json!({
            "op": "save",
            "summary": "Stage 1 complete",
            "purpose": "Audit context growth",
            "process": "Checked logs",
            "result": "Added folding",
            "keyFacts": ["BP1 stays pinned", "threshold 45/65"],
            "artifacts": ["src/stage_checkpoint.rs"]
        }),
        &ctx,
    )
    .await;
    assert!(res.ok, "checkpoint save failed: {:?}", res.output);
    assert_eq!(res.output["contextFolded"], true);
    let saved_cp = &res.output["checkpoint"];
    assert_eq!(saved_cp["compactionStatus"], "compacted");
    assert_eq!(saved_cp["compressed"]["keyFacts"], json!(["BP1 stays pinned", "threshold 45/65"]));
    assert_eq!(saved_cp["compressed"]["artifacts"], json!(["src/stage_checkpoint.rs"]));
    let foldable = mini_skeleton::stage_checkpoint::extract_foldable_saved_checkpoint(
        &json!({ "op": "save" }),
        &res.output,
    )
    .expect("foldable");
    assert_eq!(foldable.checkpoint_id, saved_cp["checkpointId"].as_str().unwrap_or(""));
}

#[tokio::test]
async fn board_list_returns_active_roster_and_my_tasks_without_archived() {
    let root = TempRoot::new("board-roster");
    let rt = boot_rt(&root).await;
    let leader = rt
        .create_task("Leader Task".into(), "lead".into(), Some("proj-b".into()), Some("proj-b:explicit".into()))
        .expect("leader");
    let child = rt
        .create_task_with_parent(
            "Child Task".into(),
            "sub".into(),
            Some("proj-b".into()),
            Some("proj-b:worker".into()),
            Some(leader.task_id.clone()),
        )
        .expect("child");
    let other = rt
        .create_task("Other Task".into(), "other".into(), Some("proj-b".into()), Some("proj-b:other".into()))
        .expect("other");
    let mut archived = rt
        .create_task("Archived Task".into(), "arch".into(), Some("proj-b".into()), Some("proj-b:explicit".into()))
        .expect("archived");
    archived.extra.insert("archived".to_string(), json!(true));
    rt.store.update_task_in_memory(archived.clone());

    let ctx = mini_skeleton::ToolExecContext {
        task_id: leader.task_id.clone(),
        agent_key: "proj-b:explicit".into(),
        project_id: Some("proj-b".into()),
        workspace_root: root.0.clone(),
        data_root: root.0.clone(),
        plugins: Arc::clone(&rt.plugins),
        exec_jobs: Arc::clone(&rt.exec_jobs),
        hooks: Arc::clone(&rt) as Arc<dyn ToolRuntimeHooks>,
    };
    let res = mini_skeleton::execute_tool_v2(
        "ledger.op",
        &json!({ "op": "board.list", "projectId": "proj-b" }),
        &ctx,
    )
    .await;
    assert!(res.ok, "board.list failed: {:?}", res.output);
    let roster_ids: Vec<&str> = res.output["roster"]
        .as_array()
        .expect("roster array")
        .iter()
        .filter_map(|v| v["taskId"].as_str())
        .collect();
    assert!(roster_ids.contains(&leader.task_id.as_str()));
    assert!(roster_ids.contains(&child.task_id.as_str()));
    assert!(roster_ids.contains(&other.task_id.as_str()));
    assert!(!roster_ids.contains(&archived.task_id.as_str()), "archived excluded");
    let child_entry = res.output["roster"]
        .as_array()
        .expect("roster")
        .iter()
        .find(|v| v["taskId"] == child.task_id)
        .expect("child entry");
    assert_eq!(child_entry["title"], "Child Task");
    assert_eq!(child_entry["parentTaskId"], leader.task_id);

    let my_ids: Vec<&str> = res.output["myTasks"]
        .as_array()
        .expect("myTasks array")
        .iter()
        .filter_map(|v| v["taskId"].as_str())
        .collect();
    assert!(my_ids.contains(&leader.task_id.as_str()));
    assert!(my_ids.contains(&child.task_id.as_str()), "supervised child included");
    assert!(!my_ids.contains(&other.task_id.as_str()), "unrelated agent excluded");
}

#[tokio::test]
async fn stage_fold_retains_warm_live_turn_context_across_wake_below_watermark() {
    let root = TempRoot::new("warm-stage-fold");
    let rt = boot_rt(&root).await;
    let task = rt
        .create_task("warm".into(), "initial directive".into(), Some("proj-w".into()), Some("proj-w:worker".into()))
        .expect("task");
    let pinned = rt.declarative.snapshot();
    let req = mini_skeleton::MultiTurnRequest {
        task_id: task.task_id.clone(),
        agent_key: "proj-w:worker".into(),
        session_id: "main".into(),
        role: "worker".into(),
        project_id: Some("proj-w".into()),
        message: "initial directive".into(),
        workspace_root: Some(root.0.clone()),
        max_steps: 4,
        delay_ms: None,
        estimated_context_tokens: None,
        context_window_tokens: Some(100_000),
        scripted_steps: Vec::new(),
        record_user_chat: false,
    };
    let cold = mini_skeleton::context_assembly::assemble_or_resume_turn_context(&rt, &pinned, &req, &root.0, &[]);
    assert!(!cold.resumed_warm);

    let outcome = MultiTurnOutcome {
        compacted_checkpoint_id: Some("cp-stage-warm".to_string()),
        ..base_outcome(&task.task_id, Some("handed_off"))
    };
    mini_skeleton::context_assembly::finalize_live_turn_context(
        &rt,
        &task.task_id,
        &outcome,
        mini_skeleton::context_assembly::LiveTurnContext {
            system_prefix: cold.system.full_text.clone(),
            system_shared_prefix: cold.system.shared_prefix.clone(),
            system_role_suffix: cold.system.role_suffix.clone(),
            messages: cold.messages.clone(),
            checkpoint_count: cold.checkpoint_count,
            seen_journal_len: cold.seen_journal_len,
            prompt_cache_key: cold.prompt_cache_key.clone(),
            role: "worker".into(),
        },
        12_000,
        100_000,
        false,
    );
    let warm = mini_skeleton::context_assembly::assemble_or_resume_turn_context(&rt, &pinned, &req, &root.0, &[]);
    assert!(warm.resumed_warm, "stage-folded turn below 45% watermark must stay warm");
}

#[tokio::test]
async fn board_visibility_enforces_member_manager_and_ceo_tiers() {
    let root = TempRoot::new("board-vis");
    let rt = boot_rt(&root).await;

    let mgr_a = rt
        .create_task("ProjA Manager".into(), "lead A".into(), Some("proj-a".into()), Some("proj-a:explicit".into()))
        .expect("mgr_a");
    let _worker_a = rt
        .create_task_with_parent(
            "ProjA Worker".into(),
            "work A".into(),
            Some("proj-a".into()),
            Some("proj-a:worker".into()),
            Some(mgr_a.task_id.clone()),
        )
        .expect("worker_a");
    let _mgr_b = rt
        .create_task("ProjB Manager".into(), "lead B".into(), Some("proj-b".into()), Some("proj-b:explicit".into()))
        .expect("mgr_b");
    let _ceo_task = rt
        .create_task("CEO Top".into(), "oversee".into(), Some("global".into()), Some("global:ceo".into()))
        .expect("ceo_task");

    let post_msg = |scope: &str, pid: &str, author: &str, body: &str| {
        let entry = mini_config::BoardEntry {
            root_task_id: mgr_a.task_id.clone(),
            author_agent_key: author.to_string(),
            kind: "progress".to_string(),
            body: body.to_string(),
            ..mini_config::BoardEntry::default()
        };
        mini_skeleton::board_ticket::post_scoped_board_message(&rt, scope, pid, entry)
            .expect("post board msg");
    };
    post_msg("project", "proj-a", "proj-a:explicit", "manager-a update");
    post_msg("project", "proj-a", "proj-a:implicit", "implicit-a update");
    post_msg("project", "proj-a", "proj-a:worker", "worker-a detail");
    post_msg("project", "proj-b", "proj-b:explicit", "manager-b secret");
    post_msg("global", "global", "global:ceo", "ceo top note");
    post_msg("global", "global", "proj-a:worker", "worker leaked into global");

    let mk_ctx = |agent_key: &str, pid: Option<&str>| mini_skeleton::ToolExecContext {
        task_id: mgr_a.task_id.clone(),
        agent_key: agent_key.to_string(),
        project_id: pid.map(str::to_string),
        workspace_root: root.0.clone(),
        data_root: root.0.clone(),
        plugins: Arc::clone(&rt.plugins),
        exec_jobs: Arc::clone(&rt.exec_jobs),
        hooks: Arc::clone(&rt) as Arc<dyn ToolRuntimeHooks>,
    };

    // 1. Project Member trying to spoof agentKey="global:ceo" & access global / proj-b MUST stay locked to proj-a.
    let member_res = mini_skeleton::execute_tool_v2(
        "ledger.op",
        &json!({ "op": "board.list", "scope": "global", "projectId": "proj-b", "agentKey": "global:ceo" }),
        &mk_ctx("proj-a:worker", Some("proj-a")),
    )
    .await;
    assert!(member_res.ok);
    assert_eq!(member_res.output["visibilityTier"], "project_member");
    assert_eq!(member_res.output["scope"], "proj-a");
    let member_bodies: Vec<&str> = member_res.output["messages"]
        .as_array()
        .expect("msgs")
        .iter()
        .filter_map(|m| m["body"].as_str())
        .collect();
    assert!(member_bodies.contains(&"manager-a update"));
    assert!(member_bodies.contains(&"worker-a detail"));
    assert!(!member_bodies.contains(&"manager-b secret"));
    assert!(!member_bodies.contains(&"ceo top note"));
    let member_roster_titles: Vec<&str> = member_res.output["roster"]
        .as_array()
        .expect("roster")
        .iter()
        .filter_map(|t| t["title"].as_str())
        .collect();
    assert!(member_roster_titles.contains(&"ProjA Manager"));
    assert!(member_roster_titles.contains(&"ProjA Worker"));
    assert!(!member_roster_titles.contains(&"ProjB Manager"));

    // 2. Manager (both explicit & implicit) sees ALL entries in scope.
    for mgr_key in ["proj-a:explicit", "proj-a:implicit"] {
        let mgr_res = mini_skeleton::execute_tool_v2(
            "ledger.op",
            &json!({ "op": "board.list", "scope": "project", "projectId": "proj-a" }),
            &mk_ctx(mgr_key, Some("proj-a")),
        )
        .await;
        assert!(mgr_res.ok);
        assert_eq!(mgr_res.output["visibilityTier"], "manager");
        let bodies: Vec<&str> = mgr_res.output["messages"]
            .as_array()
            .expect("msgs")
            .iter()
            .filter_map(|m| m["body"].as_str())
            .collect();
        assert!(bodies.contains(&"manager-a update"));
        assert!(bodies.contains(&"implicit-a update"));
        assert!(bodies.contains(&"worker-a detail"));
        let titles: Vec<&str> = mgr_res.output["roster"]
            .as_array()
            .expect("roster")
            .iter()
            .filter_map(|t| t["title"].as_str())
            .collect();
        assert!(titles.contains(&"ProjA Manager"));
        assert!(titles.contains(&"ProjA Worker"));
    }

    // 3. CEO sees ONLY Tier-1 manager tasks & top-manager speakers (ZERO worker/implicit details).
    let ceo_proj_res = mini_skeleton::execute_tool_v2(
        "ledger.op",
        &json!({ "op": "board.list", "scope": "project", "projectId": "proj-a" }),
        &mk_ctx("global:ceo", None),
    )
    .await;
    assert!(ceo_proj_res.ok);
    assert_eq!(ceo_proj_res.output["visibilityTier"], "ceo");
    let ceo_bodies: Vec<&str> = ceo_proj_res.output["messages"]
        .as_array()
        .expect("msgs")
        .iter()
        .filter_map(|m| m["body"].as_str())
        .collect();
    assert!(ceo_bodies.contains(&"manager-a update"));
    assert!(!ceo_bodies.contains(&"implicit-a update"), "CEO must not see implicit detail");
    assert!(!ceo_bodies.contains(&"worker-a detail"), "CEO must not see worker detail");
    let ceo_titles: Vec<&str> = ceo_proj_res.output["roster"]
        .as_array()
        .expect("roster")
        .iter()
        .filter_map(|t| t["title"].as_str())
        .collect();
    assert!(ceo_titles.contains(&"ProjA Manager"));
    assert!(!ceo_titles.contains(&"ProjA Worker"), "CEO must not see member tasks");

    // CEO global live-state message also hides worker tasks and worker board chatter.
    let ceo_live = mini_skeleton::interactive_context::build_project_live_state_message(
        &rt, "ceo", None, "none", 6_000,
    )
    .expect("ceo live state");
    assert!(ceo_live.contains("ProjA Manager"));
    assert!(ceo_live.contains("ceo top note"));
    assert!(!ceo_live.contains("ProjA Worker"));
    assert!(!ceo_live.contains("worker leaked into global"));
}
