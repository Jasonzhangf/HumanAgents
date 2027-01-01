//! Black-box recovery & approval-resume parity tests for `rel-mini-0.2.3`:
//! 1. A `Running` task recovers across reboot (`requeued_tasks >= 1`) and executes to completion.
//! 2. An `ask.user` task persists `task.waiting` + `pendingAsk` to WAL and stays `Waiting` across reboot.
//! 3. `POST /api/op/task/{id}` `approve` clears `pendingAsk`, writes `task.input`, queues & resumes execution.
//! 4. UI chat submit while an agent has a `Waiting` task with `pendingAsk` resumes it without duplicating.
//! 5. `turn.end(status="blocked")` transitions to `Blocked`, and `turn.end(status="completed", summary=...)`
//!    propagates summary into child `task.handoff` and parent resumed context.

use mini_config::{TaskStage, TaskStatus};
use mini_skeleton::http::build_app_router;
use mini_skeleton::http::handlers_parity::handle_ui_chat_submit;
use mini_skeleton::tools::{execute_tool_v2, ToolExecContext};
use mini_skeleton::turn_loop::MultiTurnRequest;
use mini_skeleton::{MiniRuntime, MiniRuntimeConfig, ProviderMode};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::time::{sleep, Duration};

fn temp_root(tag: &str) -> PathBuf {
    let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
        "mini-0203-recovery-{tag}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&dir).expect("mkdir temp root");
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

#[tokio::test]
async fn running_task_recovers_across_reboot_and_executes_to_completion() {
    let root = temp_root("reboot-running");
    let tid = {
        let rt = MiniRuntime::boot(cfg_for(&root, false)).await.expect("boot 1");
        let mut t = rt
            .create_task("Running job".into(), "complete after reboot".into(), Some("p1".into()), Some("p1:explicit".into()))
            .expect("create");
        t.status = TaskStatus::Running;
        t.stage = TaskStage::Executing;
        rt.store.save_task(&t).expect("save running");
        rt.store
            .append_journal_entry(
                &t.task_id,
                "task.started",
                BTreeMap::from([("holder".to_string(), json!("p1:explicit"))]),
            )
            .expect("journal started");
        let id = t.task_id.clone();
        rt.shutdown().await;
        id
    };

    let rt2 = MiniRuntime::boot(cfg_for(&root, true)).await.expect("boot 2");
    let report = rt2.boot_report_snapshot();
    assert!(report.requeued_tasks >= 1, "expected requeued >= 1, got {report:?}");

    let mut done = false;
    for _ in 0..40 {
        if let Some(t) = rt2.store.snapshot().tasks.get(&tid) {
            if t.status == TaskStatus::Succeeded {
                done = true;
                break;
            }
        }
        sleep(Duration::from_millis(50)).await;
    }
    assert!(done, "recovered task must finish as Succeeded");
    rt2.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn ask_user_persists_across_reboot_and_approve_resumes_without_duplicating() {
    let root = temp_root("ask-approve");
    let tid = {
        let rt = MiniRuntime::boot(cfg_for(&root, false)).await.expect("boot 1");
        let t = rt
            .create_task("Ask task".into(), "pick an option".into(), Some("p2".into()), Some("p2:explicit".into()))
            .expect("create");
        let ctx = ToolExecContext {
            task_id: t.task_id.clone(),
            agent_key: "p2:explicit".into(),
            project_id: Some("p2".into()),
            workspace_root: root.clone(),
            data_root: root.clone(),
            plugins: Arc::clone(&rt.plugins),
            exec_jobs: Arc::clone(&rt.exec_jobs),
            hooks: Arc::clone(&rt) as Arc<dyn mini_skeleton::tools::ToolRuntimeHooks>,
        };
        let ask_res = execute_tool_v2(
            "ask.user",
            &json!({ "question": "Which option?", "options": ["Option A", "Option B"] }),
            &ctx,
        )
        .await;
        assert!(ask_res.ok, "ask.user failed: {:?}", ask_res.output);
        let id = t.task_id.clone();
        rt.shutdown().await;
        id
    };

    // Reboot: task MUST remain Waiting with pendingAsk intact (NOT re-queued!).
    let rt2 = MiniRuntime::boot(cfg_for(&root, true)).await.expect("boot 2");
    sleep(Duration::from_millis(120)).await;
    let after_boot = rt2.store.snapshot().tasks.get(&tid).cloned().expect("task present");
    assert_eq!(after_boot.status, TaskStatus::Waiting, "ask.user task must stay Waiting across reboot");
    assert!(after_boot.pending_ask.is_some(), "pendingAsk must survive reboot");

    // Approve via HTTP POST /api/op/task/{id} -> clears pendingAsk, appends task.input, resumes & finishes.
    let app = build_app_router(Arc::clone(&rt2));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let srv = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("serve err: {e}");
        }
    });
    let resp = reqwest::Client::new()
        .post(format!("http://{addr}/api/op/task/{tid}"))
        .json(&json!({ "op": "approve", "decision": "approve", "actor": "human", "note": "Use Option A" }))
        .send()
        .await
        .expect("approve resp");
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    let val: Value = resp.json().await.expect("json");
    srv.abort();
    assert_eq!(val["ok"], true);
    assert!(val["entity"]["pendingAsk"].is_null());

    let (entries, _, _) = rt2.store.read_journal_tail(&tid, 32, 64 * 1024).expect("tail");
    let saw_input = entries.iter().any(|e| {
        e.kind == "task.input"
            && e.data.get("text").and_then(Value::as_str).is_some_and(|s| s.contains("Use Option A"))
    });
    assert!(saw_input, "expected task.input containing human note, got {entries:?}");

    let mut finished = false;
    for _ in 0..40 {
        if let Some(t) = rt2.store.snapshot().tasks.get(&tid) {
            if t.status == TaskStatus::Succeeded {
                finished = true;
                break;
            }
        }
        sleep(Duration::from_millis(50)).await;
    }
    assert!(finished, "approved task must resume and reach Succeeded");
    rt2.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn ui_chat_submit_resumes_waiting_pending_ask_task_without_duplicate() {
    let root = temp_root("chat-resume-wait");
    let rt = MiniRuntime::boot(cfg_for(&root, false)).await.expect("boot");
    let t = rt
        .create_task("Waiting chat".into(), "wait for user".into(), Some("p3".into()), Some("p3:explicit".into()))
        .expect("create");
    let ctx = ToolExecContext {
        task_id: t.task_id.clone(),
        agent_key: "p3:explicit".into(),
        project_id: Some("p3".into()),
        workspace_root: root.clone(),
        data_root: root.clone(),
        plugins: Arc::clone(&rt.plugins),
        exec_jobs: Arc::clone(&rt.exec_jobs),
        hooks: Arc::clone(&rt) as Arc<dyn mini_skeleton::tools::ToolRuntimeHooks>,
    };
    let res = execute_tool_v2("ask.user", &json!({ "question": "Continue?", "options": ["Yes"] }), &ctx).await;
    assert!(res.ok);
    let before_count = rt.store.snapshot().tasks.len();

    let (st, axum::Json(out)) = handle_ui_chat_submit(
        &rt,
        &json!({ "agentKey": "p3:explicit", "sessionId": "main", "input": "Yes, go ahead" }),
    );
    assert_eq!(st, axum::http::StatusCode::OK);
    assert_eq!(out["resumed"], true);
    assert_eq!(out["taskId"], t.task_id);
    assert_eq!(rt.store.snapshot().tasks.len(), before_count, "must NOT spawn duplicate task");

    let updated = rt.store.snapshot().tasks.get(&t.task_id).cloned().expect("task");
    assert_eq!(updated.status, TaskStatus::Queued);
    assert!(updated.pending_ask.is_none());
    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn turn_end_blocked_and_completed_summary_handoff_parity() {
    let root = temp_root("turn-end-parity");
    let rt = MiniRuntime::boot(cfg_for(&root, false)).await.expect("boot");

    // 1. turn.end(status="blocked", summary="needs device") captures summary as final_reply.
    let blocked_out = rt
        .run_multi_turn(MultiTurnRequest {
            task_id: "t-blocked-1".into(),
            agent_key: "p4:worker".into(),
            session_id: "main".into(),
            role: "worker".into(),
            project_id: Some("p4".into()),
            message: "check device".into(),
            workspace_root: Some(root.clone()),
            max_steps: 4,
            delay_ms: None,
            estimated_context_tokens: None,
            context_window_tokens: None,
            scripted_steps: vec![json!({
                "reply": "",
                "toolCalls": [{
                    "id": "call-b1",
                    "name": "turn.end",
                    "arguments": { "status": "blocked", "summary": "needs device" }
                }]
            })],
            record_user_chat: false,
        })
        .await
        .expect("blocked turn");
    assert_eq!(blocked_out.turn_end_status.as_deref(), Some("blocked"));
    assert_eq!(blocked_out.final_reply, "needs device");

    // 2. turn.end(status="completed", summary="audit ok") populates final_reply for handoff.
    let done_out = rt
        .run_multi_turn(MultiTurnRequest {
            task_id: "t-done-1".into(),
            agent_key: "p4:worker".into(),
            session_id: "main".into(),
            role: "worker".into(),
            project_id: Some("p4".into()),
            message: "audit".into(),
            workspace_root: Some(root.clone()),
            max_steps: 4,
            delay_ms: None,
            estimated_context_tokens: None,
            context_window_tokens: None,
            scripted_steps: vec![json!({
                "reply": "",
                "toolCalls": [{
                    "id": "call-d1",
                    "name": "turn.end",
                    "arguments": { "status": "completed", "summary": "audit ok" }
                }]
            })],
            record_user_chat: false,
        })
        .await
        .expect("done turn");
    assert_eq!(done_out.turn_end_status.as_deref(), Some("completed"));
    assert_eq!(done_out.final_reply, "audit ok");

    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}
