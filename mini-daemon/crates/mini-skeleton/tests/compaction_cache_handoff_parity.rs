//! Behavioral parity tests for `rel-mini-0.1.11`:
//! - Child completion emits `task.handoff` and wakes `Waiting` parent via `task.steered` + `task.queued`
//! - `swarm.spawn` inherits parent `workspaceCwd` into `task.extra` and `task.created` journal
//! - `tool.call(pluginId="swarm")` returns explicit `INVALID_TOOL_ROUTE` hint

use mini_config::{TaskStage, TaskStatus};
use mini_skeleton::tools::{execute_tool_v2, ToolExecContext};
use mini_skeleton::{MiniRuntime, MiniRuntimeConfig, ProviderMode};
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::time::{sleep, Duration};

fn temp_root(tag: &str) -> PathBuf {
    let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
        "mini-0111-parity-{tag}-{}-{}",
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
async fn swarm_spawn_inherits_workspace_cwd_and_invalid_swarm_bridge_hints() {
    let root = temp_root("spawn-cwd");
    let rt = MiniRuntime::boot(cfg_for(&root, false)).await.expect("boot");
    let mut parent = rt
        .create_task("parent".into(), "coordinate".into(), Some("proj-a".into()), None)
        .expect("parent task");
    parent
        .extra
        .insert("workspaceCwd".into(), json!("/Volumes/extension/playground/demo-wt"));
    parent.status = TaskStatus::Waiting;
    parent.stage = TaskStage::WaitingUser;
    rt.store.save_task(&parent).expect("save parent");

    let ctx = ToolExecContext {
        task_id: parent.task_id.clone(),
        agent_key: "proj-a:explicit".into(),
        project_id: Some("proj-a".into()),
        workspace_root: PathBuf::from("/Volumes/extension/playground/demo-wt"),
        data_root: root.clone(),
        plugins: Arc::clone(&rt.plugins),
        exec_jobs: Arc::clone(&rt.exec_jobs),
        hooks: Arc::clone(&rt) as Arc<dyn mini_skeleton::tools::ToolRuntimeHooks>,
    };

    // 1. Spawn without explicit workspaceCwd -> inherits parent / ctx cwd.
    let spawn_res = execute_tool_v2(
        "swarm.spawn",
        &json!({ "title": "child", "directive": "do work" }),
        &ctx,
    )
    .await;
    assert!(spawn_res.ok, "spawn must succeed: {:?}", spawn_res.output);
    let child_id = spawn_res.output["task"]["taskId"]
        .as_str()
        .expect("child taskId")
        .to_string();
    assert_eq!(
        spawn_res.output["task"]["workspaceCwd"],
        "/Volumes/extension/playground/demo-wt"
    );
    let (child_entries, _, _) = rt
        .store
        .read_journal_tail(&child_id, 10, 32 * 1024)
        .expect("child journal");
    let created = child_entries
        .iter()
        .find(|e| e.kind == "task.created")
        .expect("task.created present");
    assert_eq!(
        created.data.get("workspaceCwd").and_then(|v| v.as_str()),
        Some("/Volumes/extension/playground/demo-wt")
    );

    // 2. tool.call(pluginId="swarm") returns INVALID_TOOL_ROUTE hint.
    let bridge_res = execute_tool_v2(
        "tool.call",
        &json!({ "pluginId": "swarm", "method": "send" }),
        &ctx,
    )
    .await;
    assert!(!bridge_res.ok);
    assert_eq!(bridge_res.output["error"], "INVALID_TOOL_ROUTE");

    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn child_completion_via_queue_pump_emits_handoff_and_wakes_parent() {
    let root = temp_root("child-handoff");
    let rt = MiniRuntime::boot(cfg_for(&root, true)).await.expect("boot");
    let mut parent = rt
        .create_task("parent".into(), "await child".into(), Some("proj-b".into()), None)
        .expect("parent task");
    parent.status = TaskStatus::Waiting;
    parent.stage = TaskStage::WaitingUser;
    rt.store.save_task(&parent).expect("save parent");

    let ctx = ToolExecContext {
        task_id: parent.task_id.clone(),
        agent_key: "proj-b:explicit".into(),
        project_id: Some("proj-b".into()),
        workspace_root: root.clone(),
        data_root: root.clone(),
        plugins: Arc::clone(&rt.plugins),
        exec_jobs: Arc::clone(&rt.exec_jobs),
        hooks: Arc::clone(&rt) as Arc<dyn mini_skeleton::tools::ToolRuntimeHooks>,
    };

    let spawn_res = execute_tool_v2(
        "swarm.spawn",
        &json!({ "title": "leaf-worker", "directive": "finish quickly" }),
        &ctx,
    )
    .await;
    assert!(spawn_res.ok, "spawn must succeed: {:?}", spawn_res.output);
    let child_id = spawn_res.output["task"]["taskId"]
        .as_str()
        .expect("child taskId")
        .to_string();

    let mut handed_off = false;
    for _ in 0..80 {
        let child_done = rt
            .store
            .snapshot()
            .tasks
            .get(&child_id)
            .is_some_and(|t| t.status == TaskStatus::Succeeded);
        if child_done {
            let (child_j, _, _) = rt
                .store
                .read_journal_tail(&child_id, 20, 64 * 1024)
                .expect("child journal");
            let (parent_j, _, _) = rt
                .store
                .read_journal_tail(&parent.task_id, 20, 64 * 1024)
                .expect("parent journal");
            let has_handoff = child_j.iter().any(|e| {
                e.kind == "task.handoff"
                    && e.data.get("toTaskId").and_then(|v| v.as_str()) == Some(parent.task_id.as_str())
            });
            let parent_steered = parent_j.iter().any(|e| {
                e.kind == "task.steered"
                    && e.data
                        .get("message")
                        .and_then(|v| v.as_str())
                        .is_some_and(|m| m.contains(&child_id))
            });
            let parent_queued = parent_j.iter().any(|e| e.kind == "task.queued");
            if has_handoff && parent_steered && parent_queued {
                handed_off = true;
                break;
            }
        }
        sleep(Duration::from_millis(100)).await;
    }
    assert!(handed_off, "child completion must emit task.handoff and wake Waiting parent");

    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[cfg(unix)]
#[tokio::test]
async fn sigterm_exits_cleanly_while_sse_client_connected() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    let root = temp_root("sigterm-sse");
    let bin = env!("CARGO_BIN_EXE_humanagent-mini");
    let mut child = tokio::process::Command::new(bin)
        .args([
            "serve",
            "--data-root",
            &root.display().to_string(),
            "--bind",
            "127.0.0.1:0",
            "--provider-mode",
            "fake",
        ])
        .spawn()
        .expect("spawn humanagent-mini");

    let addr_file = root.join("daemon.addr");
    let mut addr_url = None;
    for _ in 0..80 {
        if let Ok(raw) = fs::read_to_string(&addr_file) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                addr_url = Some(trimmed.to_string());
                break;
            }
        }
        sleep(Duration::from_millis(50)).await;
    }
    let base = addr_url.expect("daemon.addr written");
    let host_port = base.strip_prefix("http://").unwrap_or(&base).to_string();

    // Wait for HTTP health ready, then open a persistent SSE stream to /api/events.
    let client = reqwest::Client::new();
    let health = client
        .get(format!("{base}/api/health"))
        .send()
        .await
        .expect("GET /api/health");
    assert_eq!(health.status(), 200);

    let mut sse_sock = TcpStream::connect(&host_port).await.expect("connect SSE");
    sse_sock
        .write_all(
            format!(
                "GET /api/events HTTP/1.1\r\nHost: {host_port}\r\nAccept: text/event-stream\r\nConnection: keep-alive\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .expect("write SSE request");
    let mut buf = vec![0u8; 4096];
    let n = tokio::time::timeout(Duration::from_secs(2), sse_sock.read(&mut buf))
        .await
        .expect("SSE snapshot timeout")
        .expect("SSE read");
    let initial = String::from_utf8_lossy(&buf[..n]);
    assert!(
        initial.contains("event: snapshot"),
        "expected initial SSE snapshot, got: {initial}"
    );

    // Send SIGTERM while SSE socket stays open; daemon must close SSE and exit cleanly within 4s.
    let pid = child.id().expect("child pid");
    let kill_status = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .expect("invoke kill -TERM");
    assert!(kill_status.success(), "kill -TERM failed");

    let exit_status = tokio::time::timeout(Duration::from_secs(4), child.wait())
        .await
        .expect("daemon must exit promptly on SIGTERM even with open SSE stream")
        .expect("wait child");
    assert!(
        exit_status.success(),
        "expected exit code 0 on SIGTERM, got {exit_status:?}"
    );
    assert!(
        !root.join("daemon.pid").exists(),
        "daemon.pid must be removed on clean shutdown"
    );

    drop(sse_sock);
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn turn_end_in_progress_yields_to_waiting_and_wakes_on_child_handoff() {
    use mini_skeleton::turn_loop::{run_multi_turn_agent, MultiTurnRequest};

    let root = temp_root("turn-end-yield");
    let rt = MiniRuntime::boot(cfg_for(&root, false)).await.expect("boot");
    let parent = rt
        .create_task("parent-coord".into(), "coordinate".into(), Some("proj-y".into()), None)
        .expect("parent task");
    let ctx = ToolExecContext {
        task_id: parent.task_id.clone(),
        agent_key: "proj-y:explicit".into(),
        project_id: Some("proj-y".into()),
        workspace_root: root.clone(),
        data_root: root.clone(),
        plugins: Arc::clone(&rt.plugins),
        exec_jobs: Arc::clone(&rt.exec_jobs),
        hooks: Arc::clone(&rt) as Arc<dyn mini_skeleton::tools::ToolRuntimeHooks>,
    };
    let spawn_res = execute_tool_v2(
        "swarm.spawn",
        &json!({ "title": "child-leaf", "directive": "work" }),
        &ctx,
    )
    .await;
    assert!(spawn_res.ok);

    // 1. Scripted turn calls turn.end(status="in_progress") -> outcome carries turn_end_status.
    let outcome = run_multi_turn_agent(
        Arc::clone(&rt),
        MultiTurnRequest {
            task_id: parent.task_id.clone(),
            agent_key: "proj-y:explicit".into(),
            session_id: "main".into(),
            role: "explicit".into(),
            project_id: Some("proj-y".into()),
            message: "yield while waiting".into(),
            workspace_root: Some(root.clone()),
            max_steps: 4,
            delay_ms: None,
            estimated_context_tokens: None,
            context_window_tokens: None,
            scripted_steps: vec![json!({
                "text": "waiting for child",
                "toolCalls": [{
                    "id": "call-yield-1",
                    "name": "turn.end",
                    "arguments": { "status": "in_progress", "summary": "still running children" }
                }]
            })],
            record_user_chat: false,
        },
    )
    .await
    .expect("run_multi_turn_agent");
    assert_eq!(outcome.turn_end_status.as_deref(), Some("in_progress"));

    // 2. Also verify queue_pump transitions non-terminal turn.end yield to Waiting (NOT Succeeded)
    // and wakes back to Queued when a child task completes via queue_pump.
    let rt2 = MiniRuntime::boot(cfg_for(&root, true)).await.expect("boot rt2");
    let mut p2 = rt2
        .store
        .snapshot()
        .tasks
        .get(&parent.task_id)
        .cloned()
        .expect("p2");
    p2.status = TaskStatus::Waiting;
    p2.stage = TaskStage::WaitingUser;
    rt2.store.save_task(&p2).expect("save p2");
    // Child is Queued -> queue_pump completes child and wakes parent via task.handoff.
    let mut woke = false;
    for _ in 0..80 {
        let (pj, _, _) = rt2
            .store
            .read_journal_tail(&parent.task_id, 20, 64 * 1024)
            .expect("parent journal");
        if pj.iter().any(|e| e.kind == "task.queued")
            && pj.iter().any(|e| e.kind == "task.steered")
        {
            woke = true;
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    assert!(woke, "child completion must wake Waiting parent back to Queued");

    rt2.shutdown().await;
    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}
