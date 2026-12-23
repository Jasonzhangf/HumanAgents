use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::fsm::turn_fsm_op::{EMPTY_RESPONSE_NUDGE_TEXT, EXPLICIT_EXIT_NUDGE_TEXT};
use ha_operators::fsm::MAX_CONSECUTIVE_TOOL_FAILURES;
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{ModelMessage, TaskStatus};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

struct Root(std::path::PathBuf);

impl Drop for Root {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn response(text: &str) -> Value {
    json!({"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":text}]}]})
}

fn call(id: &str, name: &str, args: Value) -> Value {
    json!({"type":"function_call","call_id":id,"name":name,"arguments":args.to_string()})
}

async fn read_request(socket: tokio::net::TcpStream) -> (BufReader<tokio::net::TcpStream>, Value) {
    let mut socket = BufReader::new(socket);
    let mut length = None;
    loop {
        let mut line = String::new();
        assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
            length = Some(n.trim().parse::<usize>().unwrap());
        }
    }
    let mut bytes = vec![0; length.unwrap()];
    socket.read_exact(&mut bytes).await.unwrap();
    (socket, serde_json::from_slice(&bytes).unwrap())
}

async fn respond(mut socket: BufReader<tokio::net::TcpStream>, reply: Value) {
    let status = if reply.is_null() {
        "500 Server Error"
    } else {
        "200 OK"
    };
    let body = reply.to_string();
    let http = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    socket.write_all(http.as_bytes()).await.unwrap();
}

// A null reply simulates a transient provider error. Inspect the warm resume file
// while the next request is in flight, before finalization removes it.
async fn run(script: Vec<Value>) -> (Vec<Value>, Vec<Vec<ModelMessage>>) {
    let (requests, snapshots, _) = run_script(script, None, None).await;
    (requests, snapshots)
}

type DynamicReply =
    fn(&Value, &ha_operators::context_op::budget::Budget, &[Vec<ModelMessage>]) -> Value;

async fn run_script(
    script: Vec<Value>,
    dynamic: Option<(usize, DynamicReply)>,
    rotation: Option<(usize, usize)>,
) -> (Vec<Value>, Vec<Vec<ModelMessage>>, Vec<ha_types::JournalEntry>) {
    let dir = std::env::temp_dir().join(format!("ha-transient-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let root = Root(dir);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(format!("http://{}", listener.local_addr().unwrap())),
        model: Some("gpt-transient".into()),
        ..Default::default()
    }));
    cfg.context_window_tokens = 131072;
    if let Some((interval, keep)) = rotation {
        cfg.checkpoint_interval_steps = interval;
        cfg.compact_keep_recent_steps = keep;
    }
    let rt = KernelRuntime::new(cfg, true);
    let cwd = root.0.to_str().unwrap();
    let project = rt.create_workspace_with_machine("transient", cwd, None, None).projects[0].id.clone();
    let key = ha_types::default_explicit_agent_for_project(&project);
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "transient".into(),
                // Real input deliberately identical to an internal prompt.
                directive: EXPLICIT_EXIT_NUDGE_TEXT.into(),
                agent_key: Some(key.clone()),
                creator_id: Some(key.clone()),
                project_id: Some(project),
                workspace_cwd: Some(cwd.into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let id = &task.snapshot.task_id;
    let tools = rt.debug_context_projection(&key, Some(&task)).tools;
    let budget = ha_operators::context_op::budget::Budget::for_window_with_threshold(131072, 90, 0, &tools);
    let live = root.0.join("tasks").join(id).join("live-turn-context.json");
    rt.enqueue(id).unwrap();
    let mut requests = vec![];
    let mut snapshots = vec![];
    let server = async {
        for reply in script {
            let (socket, _) = tokio::select! {
                socket = listener.accept() => socket.unwrap(),
                _ = async {
                    while !rt.get_task(id).unwrap().snapshot.status.is_terminal() {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                } => panic!("task terminated before request {}", requests.len() + 1),
            };
            let (socket, request) = read_request(socket).await;
            requests.push(request);
            if live.exists() {
                let mut saved: Value =
                    serde_json::from_slice(&std::fs::read(&live).unwrap()).unwrap();
                snapshots.push(serde_json::from_value(saved["messages"].take()).unwrap());
            }
            let reply = match dynamic {
                Some((n, build)) if n == requests.len() => build(&requests[n - 1], &budget, &snapshots),
                _ => reply,
            };
            respond(socket, reply).await;
        }
        loop {
            let status = rt.get_task(id).unwrap().snapshot.status;
            if status.is_terminal() {
                assert_eq!(status, TaskStatus::Succeeded);
                break;
            }
            tokio::select! {
                accepted = listener.accept() => {
                    let (_, extra) = read_request(accepted.unwrap().0).await;
                    let last = extra["input"].as_array().unwrap().last();
                    panic!(
                        "unexpected request {} after scripted close, last result {:?}",
                        requests.len() + 1,
                        last.and_then(|m| m.get("output"))
                    );
                }
                _ = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(60), server)
        .await
        .unwrap();
    (requests, snapshots, rt.store.replay(&rt.store.journal_path(id)))
}

fn close() -> Value {
    json!({"status":"completed","output":[call("close","task.close",json!({
        "summary":"done",
        "stopReason":"completed",
        "nextStep":"无需后续动作",
        "userReply":"### 结论摘要\n已完成本轮检查。\n\n### 执行来龙去脉\n本轮由显式助手独立核查，无委派。\n\n### 核心结果与证据\n已接收本轮上下文并核对原始输入。\n\n### 遗留问题与下一步\n无。"
    }))]})
}

/// A handoff/compaction request is streamed and carries the compaction instruction.
///
/// `aaa6dceb4` keeps `tools` on compaction requests for KV prefix cache reuse and forbids tool use
/// in the prompt (`s5_turn_context_plan` whitebox test asserts `!clear_tools`).
fn assert_streamed_handoff(request: &Value) {
    assert_eq!(request["stream"], true);
    assert!(
        request["input"]
            .to_string()
            .contains("正在执行轮内压缩（Live-Turn Compaction）"),
        "expected a compaction handoff request, got {}",
        request["input"]
    );
}

#[derive(Clone, Copy, Debug)]
enum ExitCase { Shared, Delegated, Waiting, Closed, DesignWork }

async fn plain_exit(case: ExitCase) {
    use ha_types::{TaskKind, TaskStage, DEFAULT_CEO_AGENT_KEY};
    use ExitCase::*;
    let root = Root(std::env::temp_dir().join(format!("ha-output-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rt = KernelRuntime::new(resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(format!("http://{}", listener.local_addr().unwrap())),
        model: Some("fixture".into()),
        ..Default::default()
    })), true);
    let holder = match case {
        Delegated => "exit:patrol",
        DesignWork => "design:exit:member",
        _ => DEFAULT_CEO_AGENT_KEY,
    };
    let creator = if matches!(case, Delegated) { DEFAULT_CEO_AGENT_KEY } else { "exit:explicit" };
    let task = rt.create_task(TaskCreateInput {
        title: "terminal response".into(),
        directive: "report".into(),
        initial_owner: Some(holder.into()),
        agent_key: Some(holder.into()),
        creator_id: Some(creator.into()),
        workspace_cwd: Some(root.0.display().to_string()),
        task_kind: matches!(case, DesignWork).then_some(TaskKind::Work),
        ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap();
    let id = &task.snapshot.task_id;
    if matches!(case, Waiting) {
        rt.mint_dispatch_ticket_with_kind_and_bugs("other", None, None, "question", "reply", holder, Some(id), "other:explicit", None, &[]).unwrap();
    }
    let mut events = rt.subscribe_events();
    rt.enqueue(id).unwrap();
    let mut standby = false;
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut stream = BufReader::new(listener.accept().await.unwrap().0);
        let mut length = None;
        loop {
            let mut line = String::new();
            assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" { break; }
            if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                length = Some(n.trim().parse::<usize>().unwrap());
            }
        }
        stream.read_exact(&mut vec![0; length.unwrap()]).await.unwrap();
        if matches!(case, Closed) {
            ha_operators::task_ops::task_close_op(&rt.store, id, "admin", &[], "failed", Some("prior")).unwrap();
        }
        let body = response("plain result").to_string();
        let http = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        stream.write_all(http.as_bytes()).await.unwrap();
        if matches!(case, Shared) {
            // Shared interaction sessions exit through `task.close`: a plain reply is
            // answered with the explicit exit-contract nudge, and the model must then
            // close with `userReply` before anything user-visible is committed.
            let mut nudge = BufReader::new(listener.accept().await.unwrap().0);
            let mut nudge_length = None;
            loop {
                let mut line = String::new();
                assert_ne!(nudge.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" { break; }
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    nudge_length = Some(n.trim().parse::<usize>().unwrap());
                }
            }
            let mut nudge_bytes = vec![0; nudge_length.unwrap()];
            nudge.read_exact(&mut nudge_bytes).await.unwrap();
            let nudge_req: Value = serde_json::from_slice(&nudge_bytes).unwrap();
            assert_eq!(count(&nudge_req, EXPLICIT_EXIT_NUDGE_TEXT), 1);
            let body = close().to_string();
            let http = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            nudge.write_all(http.as_bytes()).await.unwrap();
        }
        loop {
            let frame = events.recv().await.unwrap();
            let e: Value = serde_json::from_slice(&frame.json_bytes).unwrap();
            if e["kind"] != "task.updated" || e["data"]["taskId"] != id.as_str() { continue; }
            standby |= e["data"]["standbyWaitingChildren"] == true;
            let closed = !matches!(case, Shared)
                || rt.get_task(id).map(|t| t.snapshot.stage == Some(TaskStage::Closed)).unwrap_or(false);
            if closed && e["data"] == json!({"taskId":id}) && rt.store.replay(&rt.store.journal_path(id))
                .iter().any(|e| e.kind == "model.text") { break; }
        }
    }).await.unwrap();
    let snap = rt.store.rebuild_task_snapshot(id).unwrap();
    let journal = rt.store.replay(&rt.store.journal_path(id));
    let count = |kind: &str| journal.iter().filter(|e| e.kind == kind).count();
    let chat = rt.read_chat_history(Some(holder));
    let visible = chat.iter().filter(|e| e.data["content"] == "plain result").count();
    let closed_reply = rt.read_chat_history(None).iter()
        .filter(|e| e.data["content"].as_str().is_some_and(|c| c.contains("已完成本轮检查"))).count();
    assert_eq!(count("task.handoff"), usize::from(matches!(case, Delegated)), "{case:?}");
    let expected_owner = match case { Delegated => creator, Closed => "admin", _ => holder };
    assert_eq!(snap.current_owner.as_deref(), Some(expected_owner), "{case:?}");
    assert_eq!(standby, matches!(case, Waiting));
    assert_eq!(visible, usize::from(matches!(case, Waiting)));
    assert_eq!(closed_reply, usize::from(matches!(case, Shared)));
    assert_eq!(count("task.closed"), usize::from(matches!(case, Closed | Shared)));
    assert_eq!(snap.stage == Some(TaskStage::Closed), matches!(case, Closed | Shared));
    assert_eq!(count("checkpoint"), usize::from(!matches!(case, Closed)));
    assert_eq!(count("task.failed"), usize::from(matches!(case, DesignWork)));
    if matches!(case, DesignWork) {
        assert!(journal.iter().any(|e| e.kind == "task.failed" && e.data["message"].as_str().unwrap().contains("deliveryOutcome")));
        assert_eq!(snap.checkpoint.unwrap().outcome, "failed");
    }
}

#[tokio::test]
async fn plain_exit_returns_to_creator() { plain_exit(ExitCase::Delegated).await; }
#[tokio::test]
async fn plain_exit_preserves_shared_chat() { plain_exit(ExitCase::Shared).await; }
#[tokio::test]
async fn plain_exit_waits_for_delegation() { plain_exit(ExitCase::Waiting).await; }
#[tokio::test]
async fn plain_exit_preserves_closed_result() { plain_exit(ExitCase::Closed).await; }
#[tokio::test]
async fn plain_exit_rejects_unverified_design_work() { plain_exit(ExitCase::DesignWork).await; }

fn count(request: &Value, text: &str) -> usize {
    request["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user" && m["content"] == text)
        .count()
}

#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn http_reminder_retries_on_agy_without_entering_the_next_conversation() {
    use std::{fs, os::unix::fs::PermissionsExt};

    let root = Root(std::env::temp_dir().join(format!("ha-agy-prompt-{}", uuid::Uuid::new_v4())));
    fs::create_dir(&root.0).unwrap();
    let bin = root.0.join("agy");
    // A resumed CLI sees all prior inputs, even those received before a failed exit.
    fs::write(&bin, r#"#!/bin/sh
set -eu
cid=$$
while [ "$#" -gt 0 ]; do
    if [ "$1" = --conversation ]; then cid=$2; break; fi
    shift
done
cat > "$0.current"
cat "$0.current" >> "$0.inputs"
cat "$0.current" >> "$0.session-$cid"
cp "$0.session-$cid" "$0.visible"
if grep -q SWITCH_GOAL "$0.current" && [ ! -f "$0.retried" ]; then
    touch "$0.retried"
    echo "HTTP 503" >&2
    exit 1
fi
printf '{"event":"result","conversation_id":"%s","result":{"status":"SUCCESS","response":"done","usage":{"input_tokens":1234}}}\n' "$cid"
"#).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    struct RestoreBin(Option<std::ffi::OsString>);
    impl Drop for RestoreBin {
        fn drop(&mut self) {
            match &self.0 {
                Some(path) => std::env::set_var("HUMANAGENT_AGY_BIN", path),
                None => std::env::remove_var("HUMANAGENT_AGY_BIN"),
            }
        }
    }
    let _restore = RestoreBin(std::env::var_os("HUMANAGENT_AGY_BIN"));
    std::env::set_var("HUMANAGENT_AGY_BIN", &bin);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(format!("http://{}", listener.local_addr().unwrap())),
        model: Some("gpt-transient".into()),
        ..Default::default()
    }));
    cfg.context_window_tokens = 131072;
    cfg.provider_pool.insert(
        "standby".into(),
        serde_json::from_value(json!({
            "id":"standby", "kind":"agy", "model":"gemini-test", "promptMode":"humanagent"
        }))
        .unwrap(),
    );
    cfg.subagent_defaults
        .entry("explicit".into())
        .or_default()
        .fallback_provider = Some("standby".into());
    let rt = KernelRuntime::new(cfg, true);
    let cwd = root.0.to_str().unwrap();
    let project = rt.create_workspace_with_machine("isolation", cwd, None, None).projects[0].id.clone();
    let key = ha_types::default_explicit_agent_for_project(&project);
    for (directive, agy) in [
        ("CLEAN_GOAL", true),
        ("SWITCH_GOAL", false),
        ("NEXT_GOAL", true),
    ] {
        let task = rt
            .create_task(
                TaskCreateInput {
                    title: directive.into(),
                    directive: directive.into(),
                    agent_key: Some(key.clone()),
                    creator_id: Some(key.clone()),
                    project_id: Some(project.clone()),
                    workspace_cwd: Some(cwd.into()),
                    provider_id: agy.then(|| "standby".into()),
                    model_override: agy.then(|| "gemini-test".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let id = &task.snapshot.task_id;
        rt.enqueue(id).unwrap();
        let mut http_calls = 0;
        // Advance retry backoffs on Tokio's clock, but bound the external CLI by wall time.
        let started = std::time::Instant::now();
        loop {
            assert!(
                started.elapsed() < Duration::from_secs(15),
                "{directive}, {http_calls} HTTP calls, events {:?}",
                rt.store
                    .replay(&rt.store.journal_path(id))
                    .iter()
                    .rev()
                    .take(12)
                    .map(|e| (&e.kind, e.data.get("error")))
                    .collect::<Vec<_>>()
            );
            let status = rt.get_task(id).unwrap().snapshot.status;
            if status.is_terminal() {
                assert_eq!(status, TaskStatus::Succeeded, "{directive}");
                break;
            }
            tokio::select! {
                accepted = listener.accept() => {
                    let (socket, request) = read_request(accepted.unwrap().0).await;
                    assert_eq!(count(&request, EXPLICIT_EXIT_NUDGE_TEXT), usize::from(http_calls > 0));
                    let reply = if http_calls == 0 { response("work in progress") } else { Value::Null };
                    respond(socket, reply).await;
                    http_calls += 1;
                }
                _ = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
        assert_eq!(http_calls, if agy { 0 } else { 5 });
    }
    let sent = fs::read_to_string(root.0.join("agy.inputs")).unwrap();
    let inputs: Vec<_> = sent.lines().collect();
    assert_eq!(inputs.len(), 4);
    assert!(inputs[1].contains("SWITCH_GOAL") && inputs[1].contains(EXPLICIT_EXIT_NUDGE_TEXT));
    assert_eq!(
        inputs[1], inputs[2],
        "AGY retry changed the admitted prompt"
    );
    let visible = fs::read_to_string(root.0.join("agy.visible")).unwrap();
    assert!(visible.contains("NEXT_GOAL"));
    assert!(
        !visible.contains(EXPLICIT_EXIT_NUDGE_TEXT),
        "AGY retained the HTTP reminder on resume"
    );
    assert!(visible.contains("CLEAN_GOAL"), "lost the clean AGY session");
}

#[tokio::test]
async fn reminder_alone_can_trigger_a_fold_without_entering_the_handoff() {
    let (requests, _, _) = run_script(
        vec![Value::Null, response("handoff"), close()],
        Some((1, |request, budget, _| {
            let mut input: Vec<_> = request["input"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| ModelMessage {
                    role: ha_types::MessageRole::User,
                    content: m["content"].as_str().unwrap().into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                })
                .collect();
            input.push(ModelMessage {
                role: ha_types::MessageRole::Assistant,
                content: String::new(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            });
            // Immediately below the threshold until the exit prompt is added.
            assert_eq!(budget.trigger, 131072 * 90 / 100);
            let padding = "x".repeat((budget.trigger - budget.tokens(&input) - 1) * 4);
            input.last_mut().unwrap().content = padding;
            assert_eq!(budget.tokens(&input) + 1, budget.trigger);
            let reminder = ha_operators::context_op::layers::TransientPrompt::ExitContract(
                EXPLICIT_EXIT_NUDGE_TEXT,
            )
            .message();
            assert!(budget.tokens_with_prompt(&input, Some(&reminder)) >= budget.trigger);
            response(&input.last().unwrap().content)
        })),
        None,
    )
    .await;
    assert_streamed_handoff(&requests[1]);
    assert_eq!(count(&requests[1], EXPLICIT_EXIT_NUDGE_TEXT), 1);
    assert_eq!(count(&requests[2], EXPLICIT_EXIT_NUDGE_TEXT), 2);
}

#[tokio::test]
async fn short_handoff_moves_one_more_tool_batch_into_the_summary_before_publishing() {
    use ha_operators::context_op::layers::TransientPrompt;
    use ha_types::MessageRole;
    let read = |id| call(id, "read_file", json!({"path":"missing"}));
    let (requests, _, entries) = run_script(
        vec![
            json!({"status":"completed","output":[read("old")]}),
            json!({"status":"completed","output":[
                {"type":"message","content":[{"type":"output_text","text":"x".repeat(8192)}]},
                read("moved-a"), read("moved-b")
            ]}),
            Value::Null,
            response("unpublished-handoff"),
            response("final-handoff"),
            close(),
        ],
        Some((3, |_, budget, snapshots| {
            // Remove only the oldest batch. The next step fits under the old
            // prefix, but the new checkpoint and resume notice cannot fit.
            let mut candidate = snapshots.last().unwrap().clone();
            let starts: Vec<_> = candidate
                .iter()
                .enumerate()
                .filter_map(|(i, m)| (m.role == MessageRole::Assistant).then_some(i))
                .collect();
            assert_eq!(starts.len(), 2);
            candidate.drain(starts[0]..starts[1]);
            let reminder = TransientPrompt::ExitContract(EXPLICIT_EXIT_NUDGE_TEXT).message();
            let mut last = reminder.clone();
            last.role = MessageRole::Assistant;
            last.content.clear();
            candidate.push(last);
            let remaining = budget.trigger - budget.tokens_with_prompt(&candidate, Some(&reminder));
            let text = "z".repeat((remaining - 1) * 4);
            candidate.last_mut().unwrap().content = text.clone();
            assert_eq!(
                budget.tokens_with_prompt(&candidate, Some(&reminder)),
                budget.trigger - 1
            );
            response(&text)
        })),
        None,
    )
    .await;
    for (request, expected) in [
        (&requests[3], &["old"][..]),
        (&requests[4], &["old", "moved-a", "moved-b"][..]),
    ] {
        assert_streamed_handoff(request);
        for kind in ["function_call", "function_call_output"] {
            let ids = request["input"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|item| item["type"] == kind)
                .map(|item| item["call_id"].as_str().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(ids, expected);
        }
    }
    let resumed = &requests[5];
    assert_eq!(count(resumed, EXPLICIT_EXIT_NUDGE_TEXT), 2);
    let checkpoints = entries
        .iter()
        .filter(|e| e.kind == "checkpoint" && e.data["outcome"] == "continued")
        .collect::<Vec<_>>();
    assert_eq!(checkpoints.len(), 1);
    assert_eq!(
        entries.iter().filter(|e| e.kind == "turn.compacted").count(),
        1
    );
    let id = checkpoints[0].data["checkpointId"].as_str().unwrap();
    let notice = format!(r#"<checkpoint-resume checkpointId="{id}" retainedSteps="1">"#);
    let items = resumed["input"].as_array().unwrap();
    assert!(items.iter().all(|item| item.get("call_id").is_none()));
    assert!(items.iter().any(|item| item["content"]
        .as_str()
        .is_some_and(|text| text.contains(&notice))));
    let tail = items.iter().find(|item| item["role"] == "assistant").unwrap();
    let original = entries
        .iter()
        .find(|e| e.kind == "model.text" && e.data["text"].as_str().is_some_and(|s| s.starts_with("zzzz")))
        .unwrap();
    assert!(tail["content"] == original.data["text"]);
    assert!(resumed["input"].to_string().contains("final-handoff"));
    assert!(!resumed["input"].to_string().contains("unpublished-handoff"));
    assert!(!entries.iter().any(|entry| {
        matches!(entry.kind.as_str(), "checkpoint" | "model.text")
            && serde_json::to_string(&entry.data).unwrap().contains("unpublished-handoff")
    }));
}

#[tokio::test]
async fn plain_assistant_response_counts_once_without_a_tool_batch() {
    let (requests, _, _) = run_script(
        vec![response("partial response"), response("handoff"), close()],
        None,
        Some((1, 0)),
    ).await;
    assert_streamed_handoff(&requests[1]);
    assert!(requests[1]["input"].to_string().contains("partial response"));
    assert_eq!(count(&requests[2], EXPLICIT_EXIT_NUDGE_TEXT), 2);
    assert!(requests[2]["input"].to_string().contains("<checkpoint-resume"));
}

#[tokio::test]
async fn short_interval_waits_for_an_older_step_before_summarizing() {
    let read = |id| {
        json!({"status":"completed","output":[call(id,"read_file",json!({"path":"missing"}))]})
    };
    let (requests, _, _) = run_script(
        vec![
            read("first"),
            read("second"),
            read("third"),
            response("handoff"),
            close(),
        ],
        None,
        Some((1, 2)),
    )
    .await;
    for request in &requests[..3] {
        assert!(!request["tools"].as_array().unwrap().is_empty());
    }
    assert_streamed_handoff(&requests[3]);
    for (request, expected) in [
        (&requests[3], &["first"][..]),
        (&requests[4], &["second", "third"][..]),
    ] {
        let ids = request["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["type"] == "function_call_output")
            .map(|item| item["call_id"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(ids, expected);
    }
}

#[tokio::test]
async fn exit_prompt_skips_fold_survives_transport_retry_and_expires_on_response() {
    let (requests, snapshots) = run(vec![
        response(&"历史".repeat(70000)),
        response("handoff"),
        Value::Null,
        response(""),
        json!({"status":"completed","output":[call("read","read_file",json!({"path":"missing"}))]}),
        close(),
    ])
    .await;
    assert_streamed_handoff(&requests[1]);
    assert_eq!(requests[2], requests[3]);
    // The exit reminder expires on the empty reply. The checkpoint notice stays
    // through both retries until a real model action acknowledges the handoff.
    assert_eq!(
        requests
            .iter()
            .map(|r| r["input"].to_string().matches("<checkpoint-resume ").count())
            .collect::<Vec<_>>(),
        [0, 0, 1, 1, 1, 0]
    );
    assert_eq!(
        requests
            .iter()
            .map(|r| count(r, EXPLICIT_EXIT_NUDGE_TEXT))
            .collect::<Vec<_>>(),
        [1, 1, 2, 2, 1, 1]
    );
    assert_eq!(
        requests
            .iter()
            .map(|r| count(r, EMPTY_RESPONSE_NUDGE_TEXT))
            .collect::<Vec<_>>(),
        [0, 0, 0, 0, 1, 0]
    );
    assert_eq!(snapshots.len(), 1);
    let saved = &snapshots[0];
    assert_eq!(
        saved
            .iter()
            .filter(|m| m.content == EXPLICIT_EXIT_NUDGE_TEXT)
            .count(),
        1
    );
    assert!(!saved.iter().any(|m| m.content == EMPTY_RESPONSE_NUDGE_TEXT));
    assert!(!saved
        .iter()
        .any(|m| m.content.contains("<checkpoint-resume ")));
    assert!(saved
        .iter()
        .any(|m| m.tool_call_id.as_deref() == Some("read")));
}

#[tokio::test]
async fn tool_failure_prompt_stays_out_of_warm_history_and_keeps_pairs() {
    let calls: Vec<_> = (0..MAX_CONSECUTIVE_TOOL_FAILURES)
        .map(|n| {
            call(
                &format!("failed-{n}"),
                "read_file",
                json!({"path":format!("missing-{n}")}),
            )
        })
        .collect();
    let nudge_text = ha_operators::wasm_chips::hygiene::HA_SPIN_REASON_TEMPLATE
        .replace("{tool}", "read_file")
        .replace("{count}", &MAX_CONSECUTIVE_TOOL_FAILURES.to_string());
    let (requests, snapshots) = run(vec![
        json!({"status":"completed","output":calls}),
        json!({"status":"completed","output":[call("again","read_file",json!({"path":"another"}))]}),
        close(),
    ])
    .await;
    assert_eq!(count(&requests[1], &nudge_text), 1);
    assert_eq!(snapshots.len(), 2);
    for messages in snapshots {
        let mut probe = messages.clone();
        assert_eq!(
            ha_operators::context_op::sanitize_tool_call_pairing(&mut probe),
            (0, 0)
        );
        assert!(messages
            .iter()
            .any(|m| m.tool_call_id.as_deref() == Some("failed-0")));
        assert!(!messages.iter().any(|m| m.content == nudge_text));
    }
    assert_eq!(count(&requests[2], &nudge_text), 0);
}

#[test]
fn transient_message_counts_toward_final_request_budget() {
    use ha_operators::context_op::{budget::Budget, layers::TransientPrompt};
    use ha_types::{ModelEndpointConfig, ProviderProtocol};

    let endpoint = ModelEndpointConfig {
        protocol: ProviderProtocol::Responses,
        base_url: "http://127.0.0.1".into(),
        model: "gpt-transient".into(),
        api_key: None,
        timeout_ms: None,
        first_response_timeout_ms: 30_000,
        max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
        extra_headers: Default::default(),
        reasoning_effort: None,
    };
    let mut budget = Budget::new(131072, &endpoint, &[]);
    let prompt = TransientPrompt::EmptyResponse(EMPTY_RESPONSE_NUDGE_TEXT);
    let reminder = prompt.message();
    let tokens = budget.tokens_with_prompt(&[], Some(&reminder));
    assert_eq!(tokens, budget.tokens(&[reminder]));
    budget.trigger = tokens;
    assert!(budget.tokens(&[]) < budget.trigger);
    let error = budget.require_final(tokens).unwrap_err();
    assert_eq!(error.code, "context.budget");
    assert!(!error.retryable);
    budget.trigger += 1;
    budget.require_final(tokens).unwrap();
}
