//! End-to-end black-box parity tests for:
//! 1. Sidebar session deduplication (`<agent>#main` vs `chat/<agent>.jsonl`) & `task-*` filtering
//! 2. Graceful freeze (`freeze_for_graceful_restart`) aborting in-flight turns cleanly
//! 3. Pause persistence across hot + cold boot hydration & full resume via `task.reopened`
//! 4. Complete pre-restart boot recovery state matrix
//! 5. `turn_settlement` guarding against premature closure on freeze/step-limit/empty/live deps

use mini_config::{
    ErrorRecoveryClass, ManagedExecJob, PendingAsk, TaskErrorInfo, TaskStage, TaskStatus,
};
use mini_skeleton::http::legacy_compat::build_agent_sessions_query;
use mini_skeleton::turn_loop::{run_multi_turn_agent_with_permits, MultiTurnOutcome, MultiTurnRequest};
use mini_skeleton::turn_settlement::{settle_dispatched_turn_err, settle_dispatched_turn_ok};
use mini_skeleton::{MiniRuntime, MiniRuntimeConfig, ProviderMode};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

fn temp_root(tag: &str) -> PathBuf {
    let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
        "mini-rpsa-{tag}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&dir).expect("create temp root");
    dir
}

fn cfg_for(root: &PathBuf, enable_queue_pump: bool) -> MiniRuntimeConfig {
    MiniRuntimeConfig {
        data_root: root.clone(),
        ui_root: None,
        provider_mode: ProviderMode::FakeEcho,
        plugins_search_dir: None,
        auto_load_plugins: false,
        watch_declarative: false,
        enable_queue_pump,
    }
}

async fn wait_for_hydration(rt: &MiniRuntime) {
    for _ in 0..80 {
        if rt
            .full_hydration_complete
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for full_hydration_complete");
}

#[tokio::test]
async fn sidebar_sessions_deduplicate_composite_keys_and_hide_task_chats() {
    let root = temp_root("sessions");
    let rt = MiniRuntime::boot(cfg_for(&root, false)).await.expect("boot");
    let agent = "proj-x:explicit";
    fs::create_dir_all(root.join("chat")).expect("mkdir chat");
    fs::create_dir_all(root.join("sessions")).expect("mkdir sessions");

    let ledger = json!({
        "sessions": {
            "proj-x:explicit#main": {
                "sessionId": "main",
                "agentKey": agent,
                "projectId": "proj-x",
                "role": "explicit",
                "isMain": true,
                "isSubSession": false,
                "title": "Custom Main Title",
                "createdAt": "2027-01-01T01:00:00Z",
                "updatedAt": "2027-01-01T02:00:00Z",
                "archived": false
            }
        }
    });
    fs::write(
        rt.store.chat_sessions_path(),
        serde_json::to_vec(&ledger).expect("encode ledger"),
    )
    .expect("write ledger");
    for sid in ["main", "task-deadbeef", "sess-2"] {
        let p = rt.store.chat_history_path(agent, sid).expect("chat path");
        fs::write(p, "{}\n").expect("write chat");
    }

    let one = build_agent_sessions_query(&rt, Some(agent));
    let one_list = one["sessions"].as_array().expect("sessions array");
    let one_ids: Vec<&str> = one_list
        .iter()
        .filter_map(|v| v["sessionId"].as_str())
        .collect();
    assert_eq!(one_ids, vec!["main", "sess-2"]);
    assert_eq!(one_list[0]["title"], "Custom Main Title");

    let all = build_agent_sessions_query(&rt, None);
    let all_list = all["byAgent"][agent].as_array().expect("byAgent array");
    let all_ids: Vec<&str> = all_list
        .iter()
        .filter_map(|v| v["sessionId"].as_str())
        .collect();
    assert_eq!(all_ids, vec!["main", "sess-2"]);

    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn graceful_freeze_aborts_inflight_turn_quickly_and_reboot_resumes_cleanly() {
    let root = temp_root("freeze");
    let rt1 = MiniRuntime::boot(cfg_for(&root, false)).await.expect("boot1");
    let mut task = rt1
        .create_task("in-flight".into(), "finish work".into(), Some("proj-f".into()), None)
        .expect("create task");
    task.status = TaskStatus::Running;
    task.stage = TaskStage::Executing;
    rt1.upsert_task(task.clone()).expect("save running");

    let permits = rt1.scheduler.try_acquire_slot("proj-f").expect("slot");
    let rx = rt1.scheduler.register_active(&task.task_id, Some("proj-f".into()), "proj-f:explicit".into());
    let rt_task = Arc::clone(&rt1);
    let tid = task.task_id.clone();
    let handle = tokio::spawn(async move {
        let req = MultiTurnRequest {
            task_id: tid,
            agent_key: "proj-f:explicit".into(),
            session_id: "main".into(),
            role: "explicit".into(),
            project_id: Some("proj-f".into()),
            message: "finish work".into(),
            workspace_root: None,
            max_steps: 2,
            delay_ms: Some(5_000),
            estimated_context_tokens: None,
            context_window_tokens: None,
            scripted_steps: Vec::new(),
            record_user_chat: false,
        };
        run_multi_turn_agent_with_permits(rt_task, req, Some((permits, rx))).await
    });

    for _ in 0..40 {
        if rt1.scheduler.is_active(&task.task_id) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(rt1.scheduler.is_active(&task.task_id));

    let t0 = Instant::now();
    rt1.freeze_for_graceful_restart(2_500).await;
    let elapsed = t0.elapsed();
    assert!(elapsed < Duration::from_millis(1_000), "freeze took {:?}", elapsed);

    let outcome = handle.await.expect("join").expect("outcome");
    assert!(outcome.frozen_for_restart);
    assert!(!outcome.stopped);

    let journal = rt1.read_task_journal(&task.task_id);
    assert!(
        !journal.iter().any(|e| matches!(e.kind.as_str(), "task.stopped" | "task.closed" | "task.failed")),
        "freeze must not emit terminal events: {:?}",
        journal.iter().map(|e| &e.kind).collect::<Vec<_>>()
    );
    let index_ids = rt1.store.load_active_task_ids();
    assert!(index_ids.contains(&task.task_id), "active index missing frozen task: {index_ids:?}");
    rt1.shutdown().await;

    // Fresh boot with hot+cold lazy hydration recovers and completes the task automatically.
    let rt2 = MiniRuntime::boot_deferred(cfg_for(&root, true)).expect("boot2");
    rt2.complete_deferred_boot(true).await.expect("complete boot2");
    wait_for_hydration(&rt2).await;

    let mut succeeded = false;
    for _ in 0..80 {
        if rt2.store.snapshot().tasks.get(&task.task_id).is_some_and(|t| t.status == TaskStatus::Succeeded) {
            succeeded = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(succeeded, "frozen task did not auto-resume and succeed after reboot");
    rt2.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn pause_survives_hot_and_cold_boot_hydration_and_resumes_all_tasks() {
    let root = temp_root("pause-boot");
    let rt1 = MiniRuntime::boot(cfg_for(&root, false)).await.expect("boot1");
    let t1 = rt1.create_task("p1".into(), "work 1".into(), Some("proj-p".into()), None).expect("t1");
    let t2 = rt1.create_task("p2".into(), "work 2".into(), Some("proj-p".into()), None).expect("t2");

    let stop_resp = rt1.stop_all_reasoning("user_paused");
    assert_eq!(stop_resp["ok"], true);
    for tid in [&t1.task_id, &t2.task_id] {
        let j = rt1.read_task_journal(tid);
        let stopped_ev = j.iter().rev().find(|e| e.kind == "task.stopped").expect("task.stopped");
        assert_eq!(stopped_ev.data.get("paused").and_then(Value::as_bool), Some(true));
        assert_eq!(stopped_ev.data.get("stage").and_then(Value::as_str), Some("dispatching"));
    }
    rt1.shutdown().await;

    // Fresh reboot with hot+cold lazy hydration: pause state MUST survive intact!
    let rt2 = MiniRuntime::boot_deferred(cfg_for(&root, true)).expect("boot2");
    rt2.complete_deferred_boot(true).await.expect("complete boot2");
    wait_for_hydration(&rt2).await;

    let pause = rt2.load_inference_pause_state();
    assert!(pause.global_paused, "cold hydration wiped globalPaused!");
    assert!(pause.global_frozen_task_ids.contains(&t1.task_id), "wiped t1 from frozen list");
    assert!(pause.global_frozen_task_ids.contains(&t2.task_id), "wiped t2 from frozen list");
    for tid in [&t1.task_id, &t2.task_id] {
        let t = rt2.store.snapshot().tasks.get(tid).cloned().expect("task present");
        assert_eq!(t.status, TaskStatus::Stopped);
        assert_eq!(t.stage, TaskStage::Dispatching);
    }

    // Resume all -> emits task.reopened and both tasks complete.
    let res = rt2.resume_all_reasoning();
    assert_eq!(res["ok"], true);
    for tid in [&t1.task_id, &t2.task_id] {
        let j = rt2.read_task_journal(tid);
        assert!(j.iter().any(|e| e.kind == "task.reopened"), "missing task.reopened for {tid}");
    }
    let mut all_done = false;
    for _ in 0..80 {
        let snap = rt2.store.snapshot();
        if snap.tasks.get(&t1.task_id).is_some_and(|t| t.status == TaskStatus::Succeeded)
            && snap.tasks.get(&t2.task_id).is_some_and(|t| t.status == TaskStatus::Succeeded)
        {
            all_done = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(all_done, "paused tasks did not resume and succeed");
    rt2.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn boot_recovery_preserves_and_recovers_full_state_matrix() {
    let root = temp_root("matrix");
    let rt1 = MiniRuntime::boot(cfg_for(&root, false)).await.expect("boot1");

    let mk = |title: &str, status: TaskStatus, stage: TaskStage, extra_fn: &dyn Fn(&mut mini_config::TaskSnapshot)| {
        let mut t = rt1.create_task(title.into(), "do work".into(), Some("proj-m".into()), None).expect("mk");
        t.status = status;
        t.stage = stage;
        extra_fn(&mut t);
        rt1.upsert_task(t).expect("save")
    };

    let t_run = mk("running", TaskStatus::Running, TaskStage::Executing, &|_| {});
    let t_q = mk("queued", TaskStatus::Queued, TaskStage::Dispatching, &|_| {});
    let t_created = mk("created", TaskStatus::Created, TaskStage::Dispatching, &|_| {});
    let t_wait_ask = mk("wait-ask", TaskStatus::Waiting, TaskStage::WaitingUser, &|t| {
        t.pending_ask = Some(PendingAsk {
            question: "ok?".into(),
            options: Vec::new(),
            asked_by: None,
            multi_select: false,
            extra: BTreeMap::new(),
        });
    });
    let t_wait_child = mk("wait-child", TaskStatus::Waiting, TaskStage::WaitingUser, &|_| {});
    let _child = mk("live-child", TaskStatus::Queued, TaskStage::Dispatching, &|t| {
        t.parent_task_id = Some(t_wait_child.task_id.clone());
    });
    let t_wait_timer = mk("wait-timer", TaskStatus::Waiting, TaskStage::WaitingUser, &|_| {});
    let t_wait_orphan = mk("wait-orphan", TaskStatus::Waiting, TaskStage::WaitingUser, &|_| {});
    let t_blk_rec = mk("blk-rec", TaskStatus::Blocked, TaskStage::BlockedEscalated, &|t| {
        t.last_error = Some(TaskErrorInfo {
            code: "RPC".into(),
            message: "transient".into(),
            retryable: true,
            recovery_class: Some(ErrorRecoveryClass::RecoverableInfra),
            extra: BTreeMap::new(),
        });
    });
    let t_blk_user = mk("blk-user", TaskStatus::Blocked, TaskStage::BlockedEscalated, &|t| {
        t.last_error = Some(TaskErrorInfo {
            code: "DECISION".into(),
            message: "needs user".into(),
            retryable: false,
            recovery_class: Some(ErrorRecoveryClass::RequiresUserDecision),
            extra: BTreeMap::new(),
        });
    });
    let t_stopped = mk("stopped-closed", TaskStatus::Stopped, TaskStage::Closed, &|_| {});
    let t_blk_ask = mk("blk-ask", TaskStatus::Blocked, TaskStage::BlockedEscalated, &|t| {
        t.pending_ask = Some(PendingAsk {
            question: "confirm?".into(),
            options: Vec::new(),
            asked_by: None,
            multi_select: false,
            extra: BTreeMap::new(),
        });
    });
    let t_owner_rfr = mk("owner-rfr", TaskStatus::ReadyForReview, TaskStage::ReadyForReview, &|_| {});

    fs::write(
        root.join("pending-timers.json"),
        serde_json::to_vec(&json!([{ "timerId": "tmr-1", "taskId": t_wait_timer.task_id }])).expect("timers"),
    )
    .expect("write timers");
    rt1.shutdown().await;

    let rt2 = MiniRuntime::boot_deferred(cfg_for(&root, false)).expect("boot2");
    rt2.complete_deferred_boot(true).await.expect("complete boot2");
    wait_for_hydration(&rt2).await;

    let snap = rt2.store.snapshot();
    assert_eq!(snap.tasks[&t_run.task_id].status, TaskStatus::Queued);
    assert_eq!(snap.tasks[&t_q.task_id].status, TaskStatus::Queued);
    assert_eq!(snap.tasks[&t_created.task_id].status, TaskStatus::Queued);
    assert_eq!(snap.tasks[&t_wait_ask.task_id].status, TaskStatus::Waiting);
    assert_eq!(snap.tasks[&t_wait_child.task_id].status, TaskStatus::Waiting);
    assert_eq!(snap.tasks[&t_wait_timer.task_id].status, TaskStatus::Waiting);
    assert_eq!(snap.tasks[&t_wait_orphan.task_id].status, TaskStatus::Queued);
    assert_eq!(snap.tasks[&t_blk_rec.task_id].status, TaskStatus::Queued);
    assert_eq!(snap.tasks[&t_blk_user.task_id].status, TaskStatus::Queued);
    assert!(snap.tasks[&t_blk_user.task_id].last_error.is_none());
    assert_eq!(snap.tasks[&t_blk_ask.task_id].status, TaskStatus::Blocked);
    assert_eq!(snap.tasks[&t_owner_rfr.task_id].status, TaskStatus::Queued);
    assert_eq!(snap.tasks[&t_stopped.task_id].status, TaskStatus::Stopped);

    let resumed = rt2.resumed_task_ids.lock().expect("lock").clone();
    assert!(resumed.contains(&t_q.task_id), "pre-restart Queued must be prioritized in resumed_task_ids");
    assert!(resumed.contains(&t_run.task_id));
    assert!(resumed.contains(&t_blk_user.task_id), "all non-paused blocked tasks must auto-resume on boot");
    assert!(resumed.contains(&t_owner_rfr.task_id), "owner-held ReadyForReview must auto-resume on boot");
    rt2.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn turn_settlement_never_prematurely_closes_waiting_or_empty_turns() {
    let root = temp_root("settlement");
    let rt = MiniRuntime::boot(cfg_for(&root, false)).await.expect("boot");
    let cooldowns = Mutex::new(BTreeMap::new());
    let base_outcome = |tid: &str| MultiTurnOutcome {
        ok: true,
        task_id: tid.to_string(),
        final_reply: "done".to_string(),
        backend_used: "fake".to_string(),
        steps_executed: 1,
        tool_calls_executed: 0,
        stopped: false,
        awaiting_human: false,
        frozen_for_restart: false,
        hit_step_limit: false,
        turn_end_status: None,
        compacted_checkpoint_id: None,
        pinned_bundle_version: "1".to_string(),
        pinned_bundle_revision: 1,
        policy_version: "policy-v2".to_string(),
        tool_schema_version: "tool-schema-v2".to_string(),
    };
    let mk_running = |title: &str| {
        let mut t = rt.create_task(title.into(), "work".into(), Some("p".into()), None).expect("mk");
        t.status = TaskStatus::Running;
        t.stage = TaskStage::Executing;
        rt.store.update_task_in_memory(t.clone());
        t
    };

    // 1. Frozen for restart -> stays Running.
    let t1 = mk_running("frozen");
    let mut o1 = base_outcome(&t1.task_id);
    o1.frozen_for_restart = true;
    settle_dispatched_turn_ok(&rt, t1.clone(), o1, &cooldowns).await;
    assert_eq!(rt.store.snapshot().tasks[&t1.task_id].status, TaskStatus::Running);

    // 2. Hit step limit -> requeued, never closed.
    let t2 = mk_running("step-limit");
    let mut o2 = base_outcome(&t2.task_id);
    o2.hit_step_limit = true;
    settle_dispatched_turn_ok(&rt, t2.clone(), o2, &cooldowns).await;
    assert_eq!(rt.store.snapshot().tasks[&t2.task_id].status, TaskStatus::Queued);

    // 3. Empty exit -> retry queued, never closed.
    let t3 = mk_running("empty");
    let mut o3 = base_outcome(&t3.task_id);
    o3.final_reply.clear();
    settle_dispatched_turn_ok(&rt, t3.clone(), o3, &cooldowns).await;
    assert_eq!(rt.store.snapshot().tasks[&t3.task_id].status, TaskStatus::Queued);

    // 4. Running managed exec job -> Waiting, never closed.
    let t4 = mk_running("exec-job");
    rt.exec_jobs.lock().expect("lock").insert(
        "job-1".into(),
        ManagedExecJob {
            job_id: "job-1".into(),
            task_id: t4.task_id.clone(),
            command: "sleep 10".into(),
            cwd: None,
            status: "running".into(),
            pid: Some(123),
            exit_code: None,
            started_at: "2027-01-01T00:00:00Z".into(),
            finished_at: None,
            extra: BTreeMap::new(),
        },
    );
    settle_dispatched_turn_ok(&rt, t4.clone(), base_outcome(&t4.task_id), &cooldowns).await;
    assert_eq!(rt.store.snapshot().tasks[&t4.task_id].status, TaskStatus::Waiting);

    // 5. Pending timer -> Waiting, never closed.
    let t5 = mk_running("timer-wait");
    fs::write(
        root.join("pending-timers.json"),
        serde_json::to_vec(&json!([{ "timerId": "tmr-5", "taskId": t5.task_id }])).expect("timers"),
    )
    .expect("write timers");
    settle_dispatched_turn_ok(&rt, t5.clone(), base_outcome(&t5.task_id), &cooldowns).await;
    assert_eq!(rt.store.snapshot().tasks[&t5.task_id].status, TaskStatus::Waiting);

    // 6. Substantive clean completion -> Succeeded.
    let t6 = mk_running("clean");
    settle_dispatched_turn_ok(&rt, t6.clone(), base_outcome(&t6.task_id), &cooldowns).await;
    assert_eq!(rt.store.snapshot().tasks[&t6.task_id].status, TaskStatus::Succeeded);

    // 7. Delegated child returning turn.end(status="blocked") -> ReadyForReview with
    //    blocked_candidate handoff + @leader board blocker entry, wakes parent,
    //    and does NOT trap parent in waiting_children.
    let mut parent = rt.create_task("parent".into(), "coordinate".into(), Some("p".into()), None).expect("parent");
    parent.current_owner = "p:explicit".to_string();
    parent.status = TaskStatus::Waiting;
    parent.stage = TaskStage::WaitingUser;
    rt.store.update_task_in_memory(parent.clone());

    let mut child = mk_running("child-blocked");
    child.parent_task_id = Some(parent.task_id.clone());
    child.current_owner = "p:worker".to_string();
    rt.store.update_task_in_memory(child.clone());
    let mut child_out = base_outcome(&child.task_id);
    child_out.turn_end_status = Some("blocked".to_string());
    child_out.final_reply = "external profile missing".to_string();
    settle_dispatched_turn_ok(&rt, child.clone(), child_out, &cooldowns).await;

    let snap_after = rt.store.snapshot();
    assert_eq!(snap_after.tasks[&child.task_id].status, TaskStatus::ReadyForReview);
    assert_eq!(snap_after.tasks[&child.task_id].stage, TaskStage::ReadyForReview);
    assert!(snap_after.tasks[&child.task_id].last_error.is_none());
    assert_eq!(snap_after.tasks[&child.task_id].extra["outcome"], "blocked_candidate");
    assert_eq!(snap_after.tasks[&parent.task_id].status, TaskStatus::Queued);
    let board_after_blk = rt.store.read_scoped_board("p").expect("read board p");
    assert!(
        board_after_blk.iter().any(|e| {
            e.from_task_id.as_deref() == Some(child.task_id.as_str())
                && e.kind == "blocker"
                && e.mentions.iter().any(|m| m.eq_ignore_ascii_case("p:explicit"))
                && e.body.contains("blocked_candidate")
        }),
        "child blocked must post kind=blocker @leader entry on project board: {board_after_blk:?}"
    );
    let child_journal = rt.store.read_journal(&child.task_id).expect("read child journal");
    assert!(child_journal.records.iter().any(|e| {
        e.kind == "task.handoff"
            && e.data.get("outcome").and_then(Value::as_str) == Some("blocked_candidate")
    }));
    let parent_journal = rt.store.read_journal(&parent.task_id).expect("read parent journal");
    assert!(parent_journal.records.iter().any(|e| {
        e.kind == "task.steered"
            && e.data
                .get("message")
                .and_then(Value::as_str)
                .is_some_and(|m| m.contains("[blocked_candidate]"))
    }));

    // 7b. Delegated child returning turn.end(status="failed") -> ReadyForReview
    //     + blocked_candidate + @leader blocker post (never TaskStatus::Failed).
    let mut child_fail = mk_running("child-failed");
    child_fail.parent_task_id = Some(parent.task_id.clone());
    child_fail.current_owner = "p:worker".to_string();
    rt.store.update_task_in_memory(child_fail.clone());
    let mut child_fail_out = base_outcome(&child_fail.task_id);
    child_fail_out.turn_end_status = Some("failed".to_string());
    child_fail_out.final_reply = "command exited 1".to_string();
    settle_dispatched_turn_ok(&rt, child_fail.clone(), child_fail_out, &cooldowns).await;

    let snap_after_fail = rt.store.snapshot();
    assert_eq!(snap_after_fail.tasks[&child_fail.task_id].status, TaskStatus::ReadyForReview);
    assert_eq!(snap_after_fail.tasks[&child_fail.task_id].stage, TaskStage::ReadyForReview);
    assert!(snap_after_fail.tasks[&child_fail.task_id].last_error.is_none());
    assert_eq!(snap_after_fail.tasks[&child_fail.task_id].extra["outcome"], "blocked_candidate");
    let board_after_fail = rt.store.read_scoped_board("p").expect("read board p after fail");
    assert!(
        board_after_fail.iter().any(|e| {
            e.from_task_id.as_deref() == Some(child_fail.task_id.as_str())
                && e.kind == "blocker"
                && e.mentions.iter().any(|m| m.eq_ignore_ascii_case("p:explicit"))
        }),
        "child failed must post kind=blocker @leader entry on project board: {board_after_fail:?}"
    );

    // Parent settling after children reached ReadyForReview does NOT re-enter waiting_children.
    let mut p_run = snap_after_fail.tasks[&parent.task_id].clone();
    p_run.status = TaskStatus::Running;
    p_run.stage = TaskStage::Executing;
    rt.store.update_task_in_memory(p_run.clone());
    settle_dispatched_turn_ok(&rt, p_run.clone(), base_outcome(&p_run.task_id), &cooldowns).await;
    assert_eq!(rt.store.snapshot().tasks[&parent.task_id].status, TaskStatus::Succeeded);

    // 8. Standalone root leader returning turn.end(status="blocked" | "failed") -> Succeeded
    //    with no last_error (humans judge final execution failure, not turn.end).
    let mut t_root_blk = mk_running("root-blocked");
    t_root_blk.current_owner = "p:explicit".to_string();
    rt.store.update_task_in_memory(t_root_blk.clone());
    let mut root_out = base_outcome(&t_root_blk.task_id);
    root_out.turn_end_status = Some("blocked".to_string());
    root_out.final_reply = "waiting decision".to_string();
    settle_dispatched_turn_ok(&rt, t_root_blk.clone(), root_out, &cooldowns).await;
    assert_eq!(rt.store.snapshot().tasks[&t_root_blk.task_id].status, TaskStatus::Succeeded);
    assert!(rt.store.snapshot().tasks[&t_root_blk.task_id].last_error.is_none());

    let mut t_root_fail = mk_running("root-failed");
    t_root_fail.current_owner = "global:ceo".to_string();
    t_root_fail.project_id = Some("global".to_string());
    rt.store.update_task_in_memory(t_root_fail.clone());
    let mut root_fail_out = base_outcome(&t_root_fail.task_id);
    root_fail_out.turn_end_status = Some("failed".to_string());
    root_fail_out.final_reply = "summary for human judgment".to_string();
    settle_dispatched_turn_ok(&rt, t_root_fail.clone(), root_fail_out, &cooldowns).await;
    assert_eq!(rt.store.snapshot().tasks[&t_root_fail.task_id].status, TaskStatus::Succeeded);
    assert!(rt.store.snapshot().tasks[&t_root_fail.task_id].last_error.is_none());

    // 8b. Standalone non-leader (`proj-x:implicit` without parent) returning blocked ->
    //     posts kind=blocker mentioning `@proj-x:explicit` and never becomes Blocked/Failed.
    let mut t_implicit = rt
        .create_task("implicit-blk".into(), "work".into(), Some("proj-x".into()), None)
        .expect("mk implicit");
    t_implicit.current_owner = "proj-x:implicit".to_string();
    t_implicit.status = TaskStatus::Running;
    t_implicit.stage = TaskStage::Executing;
    rt.store.update_task_in_memory(t_implicit.clone());
    let mut imp_out = base_outcome(&t_implicit.task_id);
    imp_out.turn_end_status = Some("blocked".to_string());
    imp_out.final_reply = "needs leader call".to_string();
    settle_dispatched_turn_ok(&rt, t_implicit.clone(), imp_out, &cooldowns).await;
    let imp_after = &rt.store.snapshot().tasks[&t_implicit.task_id];
    assert_eq!(imp_after.status, TaskStatus::Succeeded);
    assert!(imp_after.last_error.is_none());
    let board_x = rt.store.read_scoped_board("proj-x").expect("read board proj-x");
    assert!(
        board_x.iter().any(|e| {
            e.from_task_id.as_deref() == Some(t_implicit.task_id.as_str())
                && e.kind == "blocker"
                && e.mentions.iter().any(|m| m.eq_ignore_ascii_case("proj-x:explicit"))
        }),
        "standalone non-leader blocked must post @proj-x:explicit blocker: {board_x:?}"
    );

    // 9. Transport/infra failure after exhausting retries -> Blocked with RecoverableInfra.
    let mut t_transport = mk_running("transport-err");
    t_transport.retry_count = 10;
    rt.store.update_task_in_memory(t_transport.clone());
    settle_dispatched_turn_err(
        &rt,
        t_transport.clone(),
        "transport_timeout",
        "upstream 502 bad gateway",
        &cooldowns,
    )
    .await;
    let tr_after = &rt.store.snapshot().tasks[&t_transport.task_id];
    assert_eq!(tr_after.status, TaskStatus::Blocked);
    assert_eq!(
        tr_after.last_error.as_ref().and_then(|e| e.recovery_class),
        Some(ErrorRecoveryClass::RecoverableInfra)
    );

    // 9. Non-whitelisted turn.end statuses (`partial`, `awaiting_final_handoff`) NEVER close as Succeeded.
    let t_partial_root = mk_running("partial-root");
    let mut partial_out = base_outcome(&t_partial_root.task_id);
    partial_out.turn_end_status = Some("partial".to_string());
    partial_out.final_reply = "more work left".to_string();
    settle_dispatched_turn_ok(&rt, t_partial_root.clone(), partial_out, &cooldowns).await;
    assert_eq!(rt.store.snapshot().tasks[&t_partial_root.task_id].status, TaskStatus::Waiting);

    let t_handoff_child = mk_running("handoff-child");
    let mut hc_mut = t_handoff_child.clone();
    hc_mut.parent_task_id = Some(parent.task_id.clone());
    rt.store.update_task_in_memory(hc_mut.clone());
    let mut hc_out = base_outcome(&hc_mut.task_id);
    hc_out.turn_end_status = Some("awaiting_final_handoff".to_string());
    hc_out.final_reply = "handoff ready".to_string();
    settle_dispatched_turn_ok(&rt, hc_mut.clone(), hc_out, &cooldowns).await;
    assert_eq!(rt.store.snapshot().tasks[&hc_mut.task_id].status, TaskStatus::ReadyForReview);

    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn send_task_message_wakes_blocked_and_reopens_succeeded_but_not_stopped() {
    use mini_skeleton::ToolRuntimeHooks;
    let root = temp_root("send-wake");
    let rt = MiniRuntime::boot(cfg_for(&root, false)).await.expect("boot");

    let mk = |title: &str, status: TaskStatus, stage: TaskStage| {
        let mut t = rt.create_task(title.into(), "work".into(), Some("p".into()), None).expect("mk");
        t.status = status;
        t.stage = stage;
        rt.upsert_task(t).expect("save")
    };
    let t_blk = mk("blk", TaskStatus::Blocked, TaskStage::BlockedEscalated);
    let t_ok = mk("ok", TaskStatus::Succeeded, TaskStage::Closed);
    let t_stop = mk("stop", TaskStatus::Stopped, TaskStage::Closed);

    let r1 = rt.send_task_message(&t_blk.task_id, "retry now", true, Some("p:explicit")).expect("wake blk");
    assert_eq!(r1["woke"], true);
    assert_eq!(rt.store.snapshot().tasks[&t_blk.task_id].status, TaskStatus::Queued);

    let r2 = rt.send_task_message(&t_ok.task_id, "continue work", true, Some("p:explicit")).expect("reopen ok");
    assert_eq!(r2["woke"], true);
    assert_eq!(rt.store.snapshot().tasks[&t_ok.task_id].status, TaskStatus::Queued);

    let r3 = rt.send_task_message(&t_stop.task_id, "note only", true, Some("p:explicit")).expect("msg stop");
    assert_eq!(r3["woke"], false);
    assert_eq!(rt.store.snapshot().tasks[&t_stop.task_id].status, TaskStatus::Stopped);

    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn ledger_op_supports_ticket_create_and_update() {
    use mini_skeleton::ToolRuntimeHooks;
    let root = temp_root("ledger-ticket");
    let rt = MiniRuntime::boot(cfg_for(&root, false)).await.expect("boot");

    let created = rt
        .ledger_op(
            "ticket.create",
            &json!({ "title": "SLA晚报", "projectId": "proj-1" }),
        )
        .expect("ticket.create");
    let tid = created["entity"]["ticketId"]
        .as_str()
        .expect("generated ticketId")
        .to_string();
    assert!(tid.starts_with("tkt-"));
    assert_eq!(created["entity"]["title"], "SLA晚报");

    let updated = rt
        .ledger_op(
            "ticket.update",
            &json!({ "ticketId": tid, "projectId": "proj-1", "resolution": "ack" }),
        )
        .expect("ticket.update");
    assert_eq!(updated["entity"]["ticketId"], tid);
    assert_eq!(updated["entity"]["resolution"], "ack");

    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}
