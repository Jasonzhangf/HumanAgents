use chrono::{Duration, Utc};
use mini_config::{BoardEntry, TaskSnapshot, TaskStage, TaskStatus};
use mini_skeleton::context_assembly::assemble_or_resume_turn_context;
use mini_skeleton::dag_executor::ProviderMode;
use mini_skeleton::queue_watchdog::reconcile_stalled_tasks;
use mini_skeleton::runtime::{MiniRuntime, MiniRuntimeConfig};
use mini_skeleton::turn_loop::{run_multi_turn_agent_with_permits, MultiTurnOutcome, MultiTurnRequest};
use mini_skeleton::turn_settlement::settle_dispatched_turn_ok;
use mini_skeleton::ToolRuntimeHooks;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;

async fn boot_temp_rt(label: &str) -> (Arc<MiniRuntime>, PathBuf) {
    let root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
        "mini-xml-handoff-goal-{label}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&root).expect("mkdir temp root");
    let rt = MiniRuntime::boot(MiniRuntimeConfig {
        data_root: root.clone(),
        ui_root: None,
        provider_mode: ProviderMode::FakeEcho,
        plugins_search_dir: None,
        auto_load_plugins: false,
        watch_declarative: false,
        enable_queue_pump: false,
    })
    .await
    .expect("boot mini runtime");
    (rt, root)
}

fn cleanup_temp(root: &PathBuf) {
    let _res = fs::remove_dir_all(root);
}

fn make_outcome(task_id: &str, final_reply: &str, turn_end_status: Option<&str>, tools: usize) -> MultiTurnOutcome {
    MultiTurnOutcome {
        ok: true,
        task_id: task_id.to_string(),
        final_reply: final_reply.to_string(),
        backend_used: "kernel-echo".to_string(),
        steps_executed: 1,
        tool_calls_executed: tools,
        stopped: false,
        awaiting_human: false,
        frozen_for_restart: false,
        hit_step_limit: false,
        turn_end_status: turn_end_status.map(str::to_string),
        compacted_checkpoint_id: None,
        pinned_bundle_version: "v1".to_string(),
        pinned_bundle_revision: 1,
        policy_version: "policy-v2".to_string(),
        tool_schema_version: "tool-schema-v2".to_string(),
    }
}

fn set_updated_at(rt: &MiniRuntime, task: &TaskSnapshot, ts: String) {
    let mut copy = task.clone();
    copy.updated_at = ts;
    rt.store.update_task_in_memory(copy);
}

#[tokio::test]
async fn xml_user_reply_tag_is_recovered_and_sanitized_in_chat_log() {
    let (rt, root) = boot_temp_rt("xml-reply").await;
    let task = rt
        .create_task(
            "XML leak check".into(),
            "test xml".into(),
            Some("proj-x".into()),
            Some("proj-x:explicit".into()),
        )
        .expect("create task");
    let req = MultiTurnRequest {
        task_id: task.task_id.clone(),
        agent_key: "proj-x:explicit".into(),
        session_id: "main".into(),
        role: "explicit".into(),
        project_id: Some("proj-x".into()),
        message: "test xml".into(),
        workspace_root: Some(root.clone()),
        max_steps: 4,
        delay_ms: None,
        estimated_context_tokens: None,
        context_window_tokens: Some(128_000),
        scripted_steps: vec![
            json!({
                "text": "<user__reply text=\"这是干净回复\"></user__reply>",
                "toolCalls": []
            }),
            json!({
                "text": "",
                "toolCalls": [{
                    "id": "call-end",
                    "name": "turn.end",
                    "arguments": { "status": "completed", "summary": "done" }
                }]
            }),
        ],
        record_user_chat: false,
    };
    let out = run_multi_turn_agent_with_permits(Arc::clone(&rt), req, None)
        .await
        .expect("run multi turn");
    assert!(out.tool_calls_executed >= 2);
    let page = rt
        .store
        .read_chat_history_tail("proj-x:explicit", "main", 20, None, None, 512 * 1024)
        .expect("chat history");
    let joined = serde_json::to_string(&page.messages).expect("serialize");
    assert!(joined.contains("这是干净回复"), "missing recovered reply: {joined}");
    assert!(!joined.contains("<user__reply"), "raw xml tag leaked: {joined}");

    rt.shutdown().await;
    cleanup_temp(&root);
}

#[tokio::test]
async fn handed_off_task_skips_60s_idle_wake_wakes_on_board_and_survives_poll_echo() {
    let (rt, root) = boot_temp_rt("handed-off").await;
    let cooldowns = Mutex::new(BTreeMap::new());
    let task = rt
        .create_task(
            "Phase 0 review".into(),
            "Advance stage 0".into(),
            Some("proj-fi".into()),
            Some("proj-fi:explicit".into()),
        )
        .expect("create task");
    let running = rt
        .store
        .cas_update_task(&task.task_id, task.owner_epoch, |t| {
            t.status = TaskStatus::Running;
            t.stage = TaskStage::Executing;
        })
        .expect("set running");

    settle_dispatched_turn_ok(
        &rt,
        running.clone(),
        make_outcome(&task.task_id, "等待外部来源复审", Some("handed_off"), 1),
        &cooldowns,
    )
    .await;

    let waiting = rt
        .store
        .snapshot()
        .tasks
        .get(&task.task_id)
        .cloned()
        .expect("waiting task");
    assert_eq!(waiting.status, TaskStatus::Waiting);
    assert_eq!(waiting.extra.get("waitingReason").and_then(Value::as_str), Some("handed_off"));

    // 65s later: must NOT trigger reconcile_idle_waiting.
    set_updated_at(&rt, &waiting, (Utc::now() - Duration::seconds(65)).to_rfc3339());
    reconcile_stalled_tasks(&rt);
    let after_65s = rt.store.snapshot().tasks.get(&task.task_id).cloned().expect("after 65s");
    assert_eq!(after_65s.status, TaskStatus::Waiting, "handed_off must not idle-wake at 65s");

    // 650s later: triggers reconcile_handed_off_check WITH explicit watchdog steer note.
    set_updated_at(&rt, &after_65s, (Utc::now() - Duration::seconds(650)).to_rfc3339());
    reconcile_stalled_tasks(&rt);
    let after_poll = rt.store.snapshot().tasks.get(&task.task_id).cloned().expect("after poll");
    assert_eq!(after_poll.status, TaskStatus::Queued);
    assert_eq!(
        after_poll.extra.get("lastWatchdogWakeReason").and_then(Value::as_str),
        Some("reconcile_handed_off_check")
    );
    let journal = rt.store.read_journal(&task.task_id).expect("journal").records;
    assert!(journal.iter().any(|e| {
        e.kind == "task.steered"
            && e.data
                .get("message")
                .and_then(Value::as_str)
                .is_some_and(|m| m.contains("[Watchdog Handoff Check]"))
    }));

    // Simulate zero-tool plain-text echo right after watchdog poll: must stay Waiting(handed_off).
    let polled_running = rt
        .store
        .cas_update_task(&task.task_id, after_poll.owner_epoch, |t| {
            t.status = TaskStatus::Running;
            t.stage = TaskStage::Executing;
        })
        .expect("set polled running");
    settle_dispatched_turn_ok(
        &rt,
        polled_running,
        make_outcome(&task.task_id, "仍在等待另一路来源复审", None, 0),
        &cooldowns,
    )
    .await;
    let kept_waiting = rt.store.snapshot().tasks.get(&task.task_id).cloned().expect("kept waiting");
    assert_eq!(kept_waiting.status, TaskStatus::Waiting);
    assert_eq!(
        kept_waiting.extra.get("waitingReason").and_then(Value::as_str),
        Some("handed_off")
    );

    // External @proj-fi:explicit board post MUST wake the handed_off task immediately.
    let (_saved, woken) = mini_skeleton::board_ticket::post_scoped_board_message(
        &rt,
        "project",
        "proj-fi",
        BoardEntry {
            root_task_id: task.task_id.clone(),
            author_agent_key: "global:ceo".into(),
            kind: "progress".into(),
            body: "@proj-fi:explicit 复审已 PASS，继续完成阶段 0。".into(),
            ..BoardEntry::default()
        },
    )
    .expect("post board");
    assert!(woken.iter().any(|w| w.contains("proj-fi:explicit")));
    let woken_task = rt.store.snapshot().tasks.get(&task.task_id).cloned().expect("woken");
    assert_eq!(woken_task.status, TaskStatus::Queued);

    // Plain waiting_children task (no explicit handoff, no live children) wakes at 65s WITH note.
    let idle = rt
        .create_task(
            "Idle dep waiter".into(),
            "finish remaining steps".into(),
            Some("proj-fi".into()),
            Some("proj-fi:worker".into()),
        )
        .expect("idle task");
    let mut idle_w = rt
        .store
        .cas_update_task(&idle.task_id, idle.owner_epoch, |t| {
            t.status = TaskStatus::Waiting;
            t.stage = TaskStage::WaitingUser;
        })
        .expect("set idle waiting");
    idle_w.extra.insert("waitingReason".to_string(), json!("waiting_children"));
    idle_w.updated_at = (Utc::now() - Duration::seconds(65)).to_rfc3339();
    rt.store.update_task_in_memory(idle_w);
    reconcile_stalled_tasks(&rt);
    let idle_after = rt.store.snapshot().tasks.get(&idle.task_id).cloned().expect("idle after");
    assert_eq!(idle_after.status, TaskStatus::Queued);
    let idle_j = rt.store.read_journal(&idle.task_id).expect("idle journal").records;
    assert!(idle_j.iter().any(|e| {
        e.kind == "task.steered"
            && e.data
                .get("message")
                .and_then(Value::as_str)
                .is_some_and(|m| m.contains("[Watchdog Idle Wake]"))
    }));

    rt.shutdown().await;
    cleanup_temp(&root);
}

#[tokio::test]
async fn goal_triage_slot_stays_in_tail_and_update_goal_renames_session_atomically() {
    let (rt, root) = boot_temp_rt("goal-slot").await;
    let task = rt
        .create_task(
            "初始标题".into(),
            "初始目标".into(),
            Some("proj-g".into()),
            Some("proj-g:explicit".into()),
        )
        .expect("create task");
    // Seed a second agent's main session to prove composite-key isolation.
    rt.store
        .upsert_chat_session_title_locked(
            "proj-other:explicit",
            "main",
            "proj-other",
            "explicit",
            "其他项目主会话",
            "2027-01-02T00:00:00Z",
        )
        .expect("seed other session");

    let pinned = rt.declarative.snapshot();
    let req = MultiTurnRequest {
        task_id: task.task_id.clone(),
        agent_key: "proj-g:explicit".into(),
        session_id: "main".into(),
        role: "explicit".into(),
        project_id: Some("proj-g".into()),
        message: "帮我改成实现完整离线缓存与懒加载".into(),
        workspace_root: Some(root.clone()),
        max_steps: 2,
        delay_ms: None,
        estimated_context_tokens: None,
        context_window_tokens: Some(128_000),
        scripted_steps: Vec::new(),
        record_user_chat: false,
    };
    let role_allowed: Vec<String> = mini_config::allowed_tools_for_role_id("explicit")
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let assembled = assemble_or_resume_turn_context(&rt, &pinned, &req, &root, &role_allowed);
    assert!(
        !assembled.system.full_text.contains("currentTitle:")
            && !assembled.system.full_text.contains("currentGoal:")
            && !assembled.system.full_text.contains("初始标题"),
        "dynamic goal slot payload must NOT pollute BP1-BP4 system prefix"
    );
    let last_user = assembled.messages.last().expect("last msg");
    assert!(
        last_user.content.contains("[User Input Goal Triage Slot]")
            && last_user.content.contains("currentTitle: 初始标题"),
        "goal slot missing from trailing user message: {}",
        last_user.content
    );

    // Apply update_goal with > 50-char title via task.op.
    let long_title = "这是一个超过五十个字符限制的非常非常非常非常非常非常非常非常非常非常非常非常非常非常非常长的会话标题测试";
    assert!(long_title.chars().count() > 50);
    let res = rt
        .task_op(
            &task.task_id,
            "update_goal",
            &json!({
                "goal": "实现完整离线缓存与懒加载",
                "title": long_title,
                "agentKey": "proj-g:explicit",
                "sessionId": "main",
            }),
        )
        .expect("update_goal ok");
    let updated_title = res["task"]["title"].as_str().unwrap_or("");
    assert_eq!(updated_title.chars().count(), 50);
    assert_eq!(res["task"]["directive"], "实现完整离线缓存与懒加载");
    assert_eq!(res["task"]["currentGoal"], "实现完整离线缓存与懒加载");

    // Verify WAL replay preserves updated goal/title.
    let rebuilt = rt
        .store
        .rebuild_task_snapshot_from_journal(
            &task.task_id,
            mini_skeleton::projection::fold_legacy_journal_entry,
        )
        .expect("rebuild")
        .expect("some");
    assert_eq!(rebuilt.title, updated_title);
    assert_eq!(rebuilt.directive, "实现完整离线缓存与懒加载");

    // Verify chat-sessions.json updated ONLY proj-g:explicit#main.
    let g_sessions = rt.store.list_chat_sessions_for_agent("proj-g:explicit");
    let g_main = g_sessions.iter().find(|s| s["sessionId"] == "main").expect("proj-g main");
    assert_eq!(g_main["title"], updated_title);

    let other_sessions = rt.store.list_chat_sessions_for_agent("proj-other:explicit");
    let other_main = other_sessions.iter().find(|s| s["sessionId"] == "main").expect("other main");
    assert_eq!(other_main["title"], "其他项目主会话");

    // Verify inline <goal_update> tag in turn_loop also updates task + session.
    let inline_req = MultiTurnRequest {
        scripted_steps: vec![json!({
            "text": "<goal_update title=\"新内联目标标题\">改为修复推送链路</goal_update><turn__end><status>completed</status><summary>ok</summary></turn__end>",
            "toolCalls": []
        })],
        ..req.clone()
    };
    let _out = run_multi_turn_agent_with_permits(Arc::clone(&rt), inline_req, None)
        .await
        .expect("inline goal update turn");
    let after_inline = rt.store.snapshot().tasks.get(&task.task_id).cloned().expect("after inline");
    assert_eq!(after_inline.title, "新内联目标标题");
    assert_eq!(after_inline.directive, "改为修复推送链路");
    let g_sessions2 = rt.store.list_chat_sessions_for_agent("proj-g:explicit");
    let g_main2 = g_sessions2.iter().find(|s| s["sessionId"] == "main").expect("proj-g main 2");
    assert_eq!(g_main2["title"], "新内联目标标题");

    // Re-assembling system prompt after goal/title change MUST remain byte-identical (KV-Cache safe).
    let assembled_after = assemble_or_resume_turn_context(&rt, &pinned, &req, &root, &role_allowed);
    assert_eq!(
        assembled.system.full_text, assembled_after.system.full_text,
        "BP1-BP4 system prefix must stay byte-identical across goal/title updates"
    );

    rt.shutdown().await;
    cleanup_temp(&root);
}
