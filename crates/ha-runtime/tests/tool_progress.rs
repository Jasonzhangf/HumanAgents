use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_operators::tool_ops::{is_permission_block_error, run_tool_operator_with_cancel, ToolContext};
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{ConsoleAgentRole, SubagentRole, ToolCall};
use serde_json::{json, Value};
use std::{fs, path::PathBuf, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("ha-tool-progress-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn memory_role_cannot_gain_writes_from_a_worker_hint() {
    let tools =
        ha_operators::fsm::resolve_role_tool_definitions(ConsoleAgentRole::Memory, Some(SubagentRole::Worker));
    assert!(!tools.iter().any(|t| t.name == "write_file"));
}

#[tokio::test]
async fn output_text_does_not_grant_permission_semantics() {
    let dir = Workspace::new();
    let ctx = ToolContext {
        task_id: "permission",
        agent_key: None,
        workspace_root: &dir.0,
        logs_root: None,
        sandbox: &Default::default(),
        is_runtime_data_root: false,
    };
    let mut call = ToolCall {
        call_id: "read".into(),
        name: "read_file".into(),
        arguments: [("path".into(), json!("EACCES"))].into(),
    };
    let missing = run_tool_operator_with_cancel(&ctx, &call, None, None).await;
    assert!(!missing.ok && missing.output.contains("EACCES"));
    assert!(!is_permission_block_error(&missing));
    fs::write(dir.0.join("EACCES"), "sandbox: bulk delete").unwrap();
    call.call_id = "second".into();
    let read = run_tool_operator_with_cancel(&ctx, &call, None, None).await;
    assert!(read.ok);
    assert!(!is_permission_block_error(&read));
}

async fn respond(listener: &TcpListener, calls: &[(&str, Value)]) {
    let (socket, _) = listener.accept().await.unwrap();
    let mut stream = BufReader::new(socket);
    let mut size = None;
    loop {
        let mut line = String::new();
        assert!(stream.read_line(&mut line).await.unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            size = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    stream
        .read_exact(&mut vec![0; size.unwrap()])
        .await
        .unwrap();
    let mut body = String::new();
    for (n, (name, args)) in calls.iter().enumerate() {
        let item = json!({"type": "response.output_item.done", "output_index": n,
            "item": {"type": "function_call", "call_id": format!("call-{n}"),
                "name": name, "arguments": args.to_string()}});
        body.push_str(&format!(
            "event: response.output_item.done\ndata: {item}\n\n"
        ));
    }
    let end =
        json!({"type": "response.completed", "response": {"id": "test", "status": "completed"}});
    body.push_str(&format!("event: response.completed\ndata: {end}\n\n"));
    let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    stream.write_all(response.as_bytes()).await.unwrap();
}

async fn journal_failure(phase: &str) {
    let dir = Workspace::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.0.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(format!("http://{}", listener.local_addr().unwrap())),
        model: Some("gpt-test-scripted".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("progress", dir.0.to_str().unwrap(), None, None);
    let project = &ws.projects[0].id;
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "journal failure".into(),
                directive: "Check ordering".into(),
                project_id: Some(project.clone()),
                agent_key: Some(ha_types::default_implicit_agent_for_project(project)),
                workspace_cwd: Some(dir.0.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let id = &task.snapshot.task_id;
    let journal = rt.store.journal_path(id);
    let mut events = rt.subscribe_events();
    rt.enqueue(id).unwrap();
    let mut calls = vec![];
    let marker = dir.0.join("must-not-run");
    let mut reason = None;
    tokio::time::timeout(Duration::from_secs(12), async {
        // Lock after task.started, either before execution or inside the first tool.
        if phase == "tool.result" {
            calls.push((
                "exec_command",
                json!({"command": format!("chmod u-w '{}'", journal.display())}),
            ));
        }
        calls.push((
            "exec_command",
            json!({"command":format!("touch '{}'", marker.display())}),
        ));
        while {
            let frame = events.recv().await.unwrap();
            serde_json::from_slice::<Value>(&frame.json_bytes).unwrap()["kind"] != "task.started"
        } {}
        if phase == "tool.call" {
            let mut mode = fs::metadata(&journal).unwrap().permissions();
            mode.set_readonly(true);
            fs::set_permissions(&journal, mode).unwrap();
        }
        respond(&listener, &calls).await;
        loop {
            let frame = events.recv().await.unwrap();
            let event: Value = serde_json::from_slice(&frame.json_bytes).unwrap();
            if event["data"]["taskId"] != *id {
                continue;
            }
            if event["kind"] == "task.state_anomaly" {
                reason = Some(event["data"]["reason"].clone());
            }
            if event["kind"] == "task.updated"
                && !matches!(
                    rt.get_task(id).unwrap().snapshot.status,
                    ha_types::TaskStatus::Running
                )
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(fs::metadata(&journal).unwrap().permissions().readonly());
    assert!(!marker.exists(), "side effect after {phase} append failure");
    assert_eq!(reason, Some(json!(format!("{phase}.write_failed"))));
}

#[tokio::test]
async fn failed_call_record_stops_before_execution() {
    journal_failure("tool.call").await;
}

#[tokio::test]
async fn failed_result_record_stops_before_next_write() {
    journal_failure("tool.result").await;
}

#[tokio::test]
async fn repeated_target_trips_across_steps_but_distinct_targets_continue() {
    for repeated in [false, true] {
        let dir = Workspace::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let rt = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.0.clone()),
                provider: Some("rcc".into()),
                rcc_base_url: Some(format!("http://{}", listener.local_addr().unwrap())),
                model: Some("gpt-test-scripted".into()),
                ..Default::default()
            })),
            true,
        );
        let ws = rt.create_workspace_with_machine("progress", dir.0.to_str().unwrap(), None, None);
        let project = &ws.projects[0].id;
        let task = rt
            .create_task(
                TaskCreateInput {
                    title: "progress".into(),
                    directive: "Check targets".into(),
                    project_id: Some(project.clone()),
                    agent_key: Some(ha_types::default_explicit_agent_for_project(project)),
                    workspace_cwd: Some(dir.0.display().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let id = &task.snapshot.task_id;
        let mut events = rt.subscribe_events();
        rt.enqueue(id).unwrap();
        tokio::time::timeout(Duration::from_secs(12), async {
            for step in 0..3 {
                let target = if repeated { 0 } else { step };
                // Invalid dispatch kind prevents actual delegation. IDs and display hints vary.
                let create = if repeated { "swarm.spawn" } else { "task.create" };
                respond(&listener, &[
                    (create, json!({"taskKind":"invalid", "title":"fixture", "directive":format!("goal {target}"), "purpose":step})),
                    ("task.close", json!({"taskId":format!("missing-{target}"), "summary":"fixture"}))
                ]).await;
            }
            let mut next = false;
            let end = [("task.close", json!({"taskId":id,"outcome":"failed","stopReason":"failed","nextStep":"fixture ended","summary":"stop fixture","userReply":"stop fixture"}))];
            let finish = respond(&listener, &end);
            tokio::pin!(finish);
            loop {
                tokio::select! {
                    _ = &mut finish, if !next => {
                        next = true;
                    }
                    event = events.recv() => {
                        let frame = event.unwrap();
                        let event: Value = serde_json::from_slice(&frame.json_bytes).unwrap();
                        if event["data"]["taskId"] == *id && event["kind"] == "task.updated" &&
                            !matches!(rt.get_task(id).unwrap().snapshot.status, ha_types::TaskStatus::Running) {
                            break;
                        }
                    }
                }
            }
            let journal = rt.store.replay(&rt.store.journal_path(id));
            assert!(journal.iter().filter(|e| e.kind == "tool.result").count() >= 6);
            assert_eq!(journal.iter().any(|e| e.kind == "task.failed" && e.data.get("code") == Some(&json!("runaway_tool_spin"))), repeated);
            assert_eq!(next, !repeated);
        }).await.unwrap_or_else(|err| {
            let entries = rt.store.replay(&rt.store.journal_path(id));
            let tail: Vec<_> = entries.iter().rev().take(8).map(|entry| {
                (&entry.kind, entry.data.get("name"), entry.data.get("ok"), entry.data.get("output"))
            }).collect();
            panic!("{err}, repeated={repeated}, journal tail={tail:?}");
        });
    }
}
