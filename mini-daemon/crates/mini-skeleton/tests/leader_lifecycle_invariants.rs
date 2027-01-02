//! Integration tests for Leader-outlives-Worker lifecycle invariants and UI projection visibility.

use mini_config::{TaskStage, TaskStatus};
use mini_skeleton::projection::{build_ui_projection, project_task_for_ui};
use mini_skeleton::turn_loop::MultiTurnOutcome;
use mini_skeleton::turn_settlement::settle_dispatched_turn_ok;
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
async fn close_and_archive_reject_active_direct_or_grandchild_tasks() {
    let root = TempRoot::new("close-guard");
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

    set_task_state(&rt, &leader.task_id, "proj-a:explicit", TaskStatus::Waiting, TaskStage::WaitingUser);
    set_task_state(&rt, &sub.task_id, "proj-a:implicit", TaskStatus::Waiting, TaskStage::WaitingUser);

    for st in [
        TaskStatus::Running,
        TaskStatus::Queued,
        TaskStatus::Waiting,
        TaskStatus::Blocked,
    ] {
        let stage = if st == TaskStatus::Blocked {
            TaskStage::BlockedEscalated
        } else {
            TaskStage::Executing
        };
        set_task_state(&rt, &worker.task_id, "proj-a:worker", st, stage);

        let err_close = rt
            .task_op(&leader.task_id, "close", &json!({}))
            .expect_err("leader close must reject active grandchild");
        assert!(err_close.contains("CANNOT_CLOSE_WITH_ACTIVE_CHILDREN"), "{err_close}");

        let err_arch = rt
            .task_op(&leader.task_id, "archive", &json!({}))
            .expect_err("leader archive must reject active grandchild");
        assert!(err_arch.contains("CANNOT_CLOSE_WITH_ACTIVE_CHILDREN"), "{err_arch}");

        let err_sub = rt
            .task_op(&sub.task_id, "close", &json!({}))
            .expect_err("sub-leader close must reject active direct child");
        assert!(err_sub.contains("CANNOT_CLOSE_WITH_ACTIVE_CHILDREN"), "{err_sub}");
    }

    // force: true overrides the guard explicitly.
    set_task_state(&rt, &worker.task_id, "proj-a:worker", TaskStatus::Blocked, TaskStage::BlockedEscalated);
    rt.task_op(&sub.task_id, "close", &json!({ "force": true }))
        .expect("force close must be allowed");

    // Once all descendants terminate, leader can close cleanly.
    set_task_state(&rt, &worker.task_id, "proj-a:worker", TaskStatus::Succeeded, TaskStage::Closed);
    let closed = rt
        .task_op(&leader.task_id, "close", &json!({}))
        .expect("leader close succeeds once descendants are terminal");
    assert!(closed.get("task").is_some());
    let leader_after = rt.store.snapshot().tasks[&leader.task_id].clone();
    assert!(matches!(leader_after.status, TaskStatus::Succeeded | TaskStatus::Stopped));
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
