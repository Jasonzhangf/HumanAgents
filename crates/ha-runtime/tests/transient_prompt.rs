use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::fsm::turn_fsm_op::{EMPTY_RESPONSE_NUDGE_TEXT, EXPLICIT_EXIT_NUDGE_TEXT};
use ha_operators::fsm::{
    evaluate_tool_failure_breaker, ToolFailureDecision, MAX_CONSECUTIVE_TOOL_FAILURES,
};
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

// A null reply simulates a transient provider error. Inspect the warm resume file
// while the next request is in flight, before finalization removes it.
async fn run(script: Vec<Value>) -> (Vec<Value>, Vec<Vec<ModelMessage>>) {
    run_with_first_reply(script, None).await
}

async fn run_with_first_reply(
    script: Vec<Value>,
    first: Option<fn(&Value, &ha_operators::context_op::budget::Budget) -> Value>,
) -> (Vec<Value>, Vec<Vec<ModelMessage>>) {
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
    let rt = KernelRuntime::new(cfg, true);
    let cwd = root.0.to_str().unwrap();
    let project = rt.create_workspace("transient", cwd).projects[0].id.clone();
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
    let budget = ha_operators::context_op::budget::Budget::for_window(131072, 0, &tools);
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
            requests.push(serde_json::from_slice(&bytes).unwrap());
            let reply = match (first, requests.len()) {
                (Some(build), 1) => build(&requests[0], &budget),
                _ => reply,
            };
            if live.exists() {
                let mut saved: Value =
                    serde_json::from_slice(&std::fs::read(&live).unwrap()).unwrap();
                snapshots.push(serde_json::from_value(saved["messages"].take()).unwrap());
            }
            let status = if reply.is_null() {
                "500 Server Error"
            } else {
                "200 OK"
            };
            let body = reply.to_string();
            let http = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            socket.write_all(http.as_bytes()).await.unwrap();
        }
        loop {
            let status = rt.get_task(id).unwrap().snapshot.status;
            if status.is_terminal() {
                assert_eq!(status, TaskStatus::Succeeded);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), server)
        .await
        .unwrap();
    (requests, snapshots)
}

fn close() -> Value {
    json!({"status":"completed","output":[call("close","task.close",json!({"summary":"done"}))]})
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
        rt.mint_dispatch_ticket_with_bugs("other", None, "question", "reply", holder,
            Some(id), "other:explicit", None, &[]).unwrap();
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
        loop {
            let e = events.recv().await.unwrap();
            if e["kind"] != "task.updated" || e["data"]["taskId"] != id.as_str() { continue; }
            standby |= e["data"]["standbyWaitingChildren"] == true;
            if e["data"] == json!({"taskId":id}) && rt.store.replay(&rt.store.journal_path(id))
                .iter().any(|e| e.kind == "model.text") { break; }
        }
    }).await.unwrap();
    let snap = rt.store.rebuild_task_snapshot(id).unwrap();
    let journal = rt.store.replay(&rt.store.journal_path(id));
    let count = |kind: &str| journal.iter().filter(|e| e.kind == kind).count();
    let visible = rt.read_chat_history(Some(holder)).iter()
        .filter(|e| e.data["content"] == "plain result").count();
    assert_eq!(count("task.handoff"), usize::from(matches!(case, Delegated)), "{case:?}");
    let expected_owner = match case { Delegated => creator, Closed => "admin", _ => holder };
    assert_eq!(snap.current_owner.as_deref(), Some(expected_owner));
    assert_eq!(standby, matches!(case, Waiting));
    assert_eq!(visible, usize::from(matches!(case, Shared | Waiting)));
    assert_eq!(count("task.closed"), usize::from(matches!(case, Closed)));
    assert_eq!(snap.stage == Some(TaskStage::Closed), matches!(case, Closed));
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

#[tokio::test]
async fn reminder_alone_can_trigger_a_fold_without_entering_the_handoff() {
    let (requests, _) = run_with_first_reply(
        vec![Value::Null, response("handoff"), close()],
        Some(|request, budget| {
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
            response(&"文".repeat(budget.trigger - budget.tokens(&input) - 1))
        }),
    )
    .await;
    assert_eq!(requests[1]["stream"], false);
    assert_eq!(count(&requests[1], EXPLICIT_EXIT_NUDGE_TEXT), 1);
    assert_eq!(count(&requests[2], EXPLICIT_EXIT_NUDGE_TEXT), 2);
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
    assert_eq!(requests[1]["stream"], false);
    assert_eq!(requests[2], requests[3]);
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
    let ToolFailureDecision::TripAndNudge { nudge_text } =
        evaluate_tool_failure_breaker(false, MAX_CONSECUTIVE_TOOL_FAILURES, Some("read_file"))
    else {
        panic!("expected breaker reminder")
    };
    let (requests, snapshots) = run(vec![
        json!({"status":"completed","output":calls}),
        json!({"status":"completed","output":[call("again","read_file",json!({"path":"another"}))]}),
        close(),
    ])
    .await;
    assert_eq!(count(&requests[1], &nudge_text), 1);
    assert_eq!(snapshots.len(), 2);
    for messages in snapshots {
        assert!(!ha_operators::context_op::has_unpaired_tool_calls(
            &messages
        ));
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
