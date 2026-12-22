use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry, SubagentDefaultConfig};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{TaskStage, TaskStatus};
use serde_json::json;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::collections::BTreeMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn spawn_scripted_responses_sse_server(
    file_a: String,
    file_b: String,
    sticky_round: Arc<AtomicUsize>,
    mailbox: Arc<std::sync::OnceLock<(Arc<KernelRuntime>, String)>>,
) -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task_round = Arc::new(AtomicUsize::new(0));
    let seen_bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen_bodies);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let task_round = Arc::clone(&task_round);
            let seen = Arc::clone(&seen_clone);
            let sticky = Arc::clone(&sticky_round);
            let mailbox = Arc::clone(&mailbox);
            let fa = file_a.clone();
            let fb = file_b.clone();

            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                let mut content_len: usize = 0;
                let mut header_end: Option<usize> = None;
                loop {
                    let Ok(n) = socket.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let hdr = String::from_utf8_lossy(&buf[..pos]);
                            for line in hdr.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(hend) = header_end {
                        if buf.len() >= hend + content_len {
                            break;
                        }
                    }
                }
                let mut task_request_round = None;
                if let Some(hend) = header_end {
                    let body = String::from_utf8_lossy(&buf[hend..]).to_string();
                    if body.contains("KEEP-THIS-DECISION") {
                        let request_round = task_round.fetch_add(1, Ordering::SeqCst);
                        task_request_round = Some(request_round);
                        if String::from_utf8_lossy(&buf[..hend])
                            .lines()
                            .any(|line| line.eq_ignore_ascii_case("x-codex-turn-state: step-one"))
                        {
                            sticky.store(request_round + 1, Ordering::SeqCst);
                        }
                    }
                    seen.lock().unwrap().push(body);
                }

                let Some(r) = task_request_round else {
                    let response = "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                    return;
                };

                if r < 4 {
                    let response = "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                    return;
                }

                let sse_payload = if r == 4 {
                    // Deliver after the provider received the first prompt, before its tools run.
                    let (rt, target) = mailbox.get().unwrap();
                    rt.send_agent_comm("sender-late", target, "LATE-TITLE-2B", "LATE-BODY-2B").unwrap();
                    let args_a = serde_json::to_string(&json!({ "path": fa })).unwrap();
                    let args_b = serde_json::to_string(&json!({ "path": fb })).unwrap();
                    format!(
                        "event: response.output_item.done\ndata: {}\n\nevent: response.output_item.done\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
                        json!({
                            "type": "response.output_item.done",
                            "item": {
                                "type": "function_call",
                                "call_id": "script-call-1",
                                "name": "read_file",
                                "arguments": args_a
                            }
                        }),
                        json!({
                            "type": "response.output_item.done",
                            "item": {
                                "type": "function_call",
                                "call_id": "script-call-2",
                                "name": "read_file",
                                "arguments": args_b
                            }
                        }),
                        json!({
                            "type": "response.completed",
                            "response": {
                                "id": "resp-round-1",
                                "status": "completed",
                                "usage": { "input_tokens": 20, "output_tokens": 10, "total_tokens": 30 }
                            }
                        })
                    )
                } else if r == 5 {
                    format!(
                        "event: response.output_item.done\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
                        json!({
                            "type": "response.output_item.done",
                            "item": {"type":"function_call", "call_id":"script-inbox",
                                     "name":"comm__inbox", "arguments":"{}"}
                        }),
                        json!({"type":"response.completed", "response":{"id":"resp-inbox","status":"completed"}})
                    )
                } else {
                    let end_args = serde_json::to_string(&json!({
                        "outcome": "succeeded",
                        "summary": "scripted turn completed after parallel readonly batch"
                    }))
                    .unwrap();
                    format!(
                        "event: response.output_item.done\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
                        json!({
                            "type": "response.output_item.done",
                            "item": {
                                "type": "function_call",
                                "call_id": "script-call-end",
                                "name": "turn.end",
                                "arguments": end_args
                            }
                        }),
                        json!({
                            "type": "response.completed",
                            "response": {
                                "id": "resp-round-2",
                                "status": "completed",
                                "usage": { "input_tokens": 30, "output_tokens": 10, "total_tokens": 40 }
                            }
                        })
                    )
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nx-codex-turn-state: step-one\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse_payload.len(),
                    sse_payload
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });

    (format!("http://{addr}"), seen_bodies, handle)
}

#[tokio::test(start_paused = true)]
async fn stage2b_scripted_model_stream_executes_real_turn_and_persists_recovery_state() {
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
    let dir = std::env::temp_dir().join(format!(
        "ha-stage2b-scripted-turn-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let _cleanup = Cleanup(dir.clone());
    let file_a = dir.join("alpha.txt");
    let file_b = dir.join("beta.txt");
    std::fs::write(&file_a, "ALPHA_CONTENT_2B").unwrap();
    std::fs::write(&file_b, "BETA_CONTENT_2B").unwrap();

    let sticky_round = Arc::new(AtomicUsize::new(0));
    let mailbox = Arc::new(std::sync::OnceLock::new());
    let (base_url, seen_bodies, srv_handle) = spawn_scripted_responses_sse_server(
        file_a.display().to_string(),
        file_b.display().to_string(),
        Arc::clone(&sticky_round),
        Arc::clone(&mailbox),
    )
    .await;

    let load_config = || resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url.clone()),
        model: Some("gpt-test-scripted".into()),
        ..Default::default()
    }));
    // The fixture drives the only scheduled task. Boot patrol must not consume scripted responses.
    let rt = KernelRuntime::new(load_config(), true);
    rt.upsert_provider_pool_entry(ProviderPoolEntry {
        id: "retry-fallback".into(),
        kind: "http".into(),
        label: Some("Retry fallback".into()),
        enabled: true,
        protocol: Some("responses".into()),
        base_url: Some(base_url.clone()),
        api_key: None,
        profile: None,
        model: Some("gpt-test-scripted".into()),
        models: vec!["gpt-test-scripted".into()],
        headers: BTreeMap::new(),
        effort: None,
        prompt_mode: None,
        custom_system_prompt: None,
        timeout_ms: None,
        first_response_timeout_ms: 45_000,
        max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
    }).unwrap();
    rt.update_provider_defaults(None, None, None, None, BTreeMap::from([(
        "implicit".into(),
        SubagentDefaultConfig {
            fallback_provider: Some("retry-fallback".into()),
            ..Default::default()
        },
    )])).unwrap();
    let ws = rt.create_workspace_with_machine("ws-scripted", dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Stage 2B Parent".into(),
                directive: "Coordinate scripted child".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                creator_id: Some(explicit_key.clone()),
                workspace_cwd: Some(dir.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Stage 2B Scripted Turn".into(),
                directive: "Read alpha.txt and beta.txt in parallel then finish".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                creator_id: Some(explicit_key),
                parent_task_id: Some(parent.snapshot.task_id.clone()),
                workspace_cwd: Some(dir.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let task_id = created.snapshot.task_id.clone();
    rt.send_agent_comm("sender-early", &implicit_key, "EARLY-TITLE-2B", "EARLY-BODY-2B").unwrap();
    let (queued, _) = rt.enqueue_inbox_item(ha_runtime::inbox::InboxEnqueueInput {
        target_agent_key: implicit_key.clone(),
        project_id: Some(proj_id.clone()),
        category: ha_types::InboxCategory::Task,
        priority: ha_types::InboxPriority::P1,
        title: "PENDING-TITLE-2B".into(),
        summary: "PENDING-BODY-2B".into(),
        source: "priority-source-2b".into(),
        dedupe_key: None,
        ref_task_id: None,
        ref_ticket_id: None,
    }).unwrap();
    // Only the size of the old evidence forces a fold. No pre-seeded fold event.
    let path = rt.store.journal_path(&task_id);
    for n in 1..=350 {
        let evidence = if n <= 250 {
            "历史记录".repeat(250)
        } else {
            String::new()
        };
        rt.store
            .append(
                &path,
                "checkpoint",
                [
                    ("checkpointId".into(), json!(format!("wire-{n}"))),
                    ("summary".into(), json!(format!("history-{n}!"))),
                    ("detail".into(), json!(format!("proof-{n}!{evidence}"))),
                    ("outcome".into(), json!("succeeded")),
                    ("turnCount".into(), json!(n)),
                ]
                .into(),
            )
            .unwrap();
    }
    rt.store
        .append(
            &path,
            "task.input",
            [
                ("source".into(), json!("user")),
                ("text".into(), json!("KEEP-THIS-DECISION")),
            ]
            .into(),
        )
        .unwrap();
    for _ in 0..9 {
        rt.store
            .append(
                &path,
                "task.stall_self_wake",
                [("nudge".into(), json!("wake"))].into(),
            )
            .unwrap();
    }
    rt.store
        .append(&path, "task.reopened", Default::default())
        .unwrap();
    // Interrupt a started turn, then drive the real model/tool path on boot.
    rt.store.append(&path, "task.started", [
        ("holder".into(), json!(created.snapshot.agent_key)),
    ].into()).unwrap();
    assert_eq!(rt.store.rebuild_task_snapshot(&task_id).unwrap().status, TaskStatus::Running);
    drop(rt);
    let rt = KernelRuntime::new(load_config(), false);
    assert!(mailbox.set((rt.clone(), implicit_key.clone())).is_ok());

    // Four retries escalate on the per-delivery curve (2s/4s/8s/16s base, jittered up to +40%),
    // so the virtual deadline has to cover the whole backoff sum (~60s) before the fifth attempt.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(120);
    let result = loop {
        let cur = rt.get_task(&task_id).expect("task must exist");
        if matches!(
            cur.snapshot.status,
            TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Stopped | TaskStatus::Waiting
        ) || cur.snapshot.stage == Some(TaskStage::ReadyForReview)
        {
            break cur;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "scripted turn did not finish in time; status={:?} stage={:?} seen_rounds={} journal={}",
            cur.snapshot.status,
            cur.snapshot.stage,
            seen_bodies.lock().unwrap().len(),
            std::fs::read_to_string(dir.join("tasks").join(&task_id).join("journal.jsonl"))
                .unwrap_or_default()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert!(
        matches!(
            result.snapshot.status,
            TaskStatus::Succeeded | TaskStatus::Waiting
        ) || result.snapshot.stage == Some(TaskStage::ReadyForReview),
        "unexpected final status={:?} stage={:?}",
        result.snapshot.status,
        result.snapshot.stage
    );

    assert!(rt.store.replay(&path).iter().any(|e| e.kind == "tool.result"
        && e.data["name"] == "turn.end" && e.data["ok"] == true),
        "the resumed execution must be able to commit its own turn");
    // Verify round 2 model request actually received BOTH parallel tool outputs in original order!
    let bodies = seen_bodies.lock().unwrap().clone();
    assert!(
        bodies.len() >= 7,
        "expected four failed attempts, recovery, and the following model round; got {}",
        bodies.len()
    );
    let task_bodies: Vec<_> = bodies
        .iter()
        .filter(|request| request.contains("KEEP-THIS-DECISION"))
        .collect();
    assert_eq!(task_bodies.len(), 7, "this task must send four primary attempts and three success rounds");
    let round2_body = task_bodies[5];
    assert_eq!(sticky_round.load(Ordering::SeqCst), 7, "the tool step lost the admitted provider state");
    let requests: Vec<serde_json::Value> = task_bodies[4..].iter()
        .map(|body| serde_json::from_str(body).unwrap()).collect();
    let inputs: Vec<_> = requests.iter().map(|r| r["input"].as_array().unwrap()).collect();
    for request in &requests[1..] {
        assert!(request["tools"] == requests[0]["tools"], "inbox changed the tool prefix");
        assert_eq!(request["prompt_cache_key"], requests[0]["prompt_cache_key"]);
    }
    for pair in inputs.windows(2) {
        assert!(pair[1].starts_with(pair[0]), "an inbox update rewrote the cached prefix");
    }
    let tool_names: Vec<&str> = requests[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(tool_names.contains(&"tool__call"),
        "cold inbox tools must be reachable through the visible tool.call meta-tool");
    let serialized_tools = requests[0]["tools"].to_string();
    for name in ["comm.inbox", "inbox.list"] {
        assert!(serialized_tools.contains(name),
            "inbox notifications must point to a visible tool: {name}");
    }
    for request in &task_bodies[..6] {
        for hidden in ["EARLY-BODY-2B", "LATE-BODY-2B", "sender-early", "sender-late", "priority-source-2b"] {
            assert!(!request.contains(hidden), "inbox leaked {hidden} without a read");
        }
        assert_eq!(request.matches("EARLY-TITLE-2B").count(), 1);
        assert_eq!(request.matches("PENDING-TITLE-2B").count(), 1);
        // Pending priority-inbox entries surface as one inline title+summary preview
        // (3c128b94b) and are never appended a second time while still queued.
        assert_eq!(request.matches("PENDING-BODY-2B").count(), 1);
    }
    fn last_non_telemetry(input: &[serde_json::Value]) -> &serde_json::Value {
        input
            .iter()
            .rev()
            .find(|m| {
                m["content"]
                    .as_str()
                    .is_none_or(|text| !text.starts_with("<turn-telemetry>"))
            })
            .expect("request must contain a non-telemetry input item")
    }
    let first_notice = last_non_telemetry(inputs[0]);
    assert_eq!(first_notice["role"], "user");
    let notice = first_notice["content"].as_str().unwrap();
    assert!(notice.contains("EARLY-TITLE-2B") && notice.contains("PENDING-TITLE-2B"));
    assert!(notice.contains("comm.inbox") && notice.contains("inbox.list"));
    assert!(!task_bodies[4].contains("LATE-TITLE-2B"));
    assert_eq!(round2_body.matches("LATE-TITLE-2B").count(), 1);
    let delta = last_non_telemetry(inputs[1]);
    assert_eq!(delta["role"], "user");
    assert!(delta["content"].as_str().unwrap().contains("LATE-TITLE-2B"));
    let read = inputs[2].iter().find(|v| v["call_id"] == "script-inbox"
        && v["type"] == "function_call_output").unwrap()["output"].as_str().unwrap();
    assert!(read.contains("EARLY-BODY-2B") && read.contains("LATE-BODY-2B"),
        "title notifications consumed unread mail before comm.inbox: {read}");
    assert_eq!(task_bodies[6].matches("PENDING-BODY-2B").count(), 1,
        "the queued inbox preview must not be re-appended on a plain tool round");
    assert_eq!(task_bodies[6].matches("PENDING-TITLE-2B").count(), 1,
        "a tool round without new priority mail must not re-append the pending queue");
    // Since 3c128b94b, presented queued items are auto-claimed by the running task and
    // auto-completed when that task reaches terminal state, so the presented item must not
    // remain active/queued once this turn is done.
    assert!(!rt.list_inbox_items(Some(&implicit_key), None, false).iter()
        .any(|item| item.id == queued.id
            && matches!(item.status, ha_types::InboxItemStatus::Queued | ha_types::InboxItemStatus::Claimed)),
        "auto-progressed inbox item must not remain active after the turn closes");
    for request in &task_bodies {
        assert!(request.contains("history-1!"));
        // HISTORY.recent = 10 (1fa63f9ed): only the ten newest checkpoints keep their detail;
        // everything older is folded to a title index under token pressure.
        assert!(!request.contains("proof-1!"));
        assert!(!request.contains("proof-340!"));
        assert!(request.contains("proof-341!") && request.contains("proof-350!"));
        assert!(request.contains("KEEP-THIS-DECISION"));
    }
    // A fold receipt is committed only when token pressure forces a rotation; the default
    // expanded window (HISTORY.recent) already indexes older checkpoints in place, so this
    // request fits without rotating and must never commit more than one fold receipt.
    assert!(
        rt.store
            .replay(&path)
            .iter()
            .filter(|e| e.kind == "turn.compacted")
            .count()
            <= 1,
        "non-rotating turn must not commit repeated fold receipts"
    );
    let retries: Vec<_> = rt.store.replay(&path).into_iter()
        .filter(|e| e.kind == "task.retry")
        .collect();
    assert_eq!(retries.len(), 4, "four failed attempts must produce four ordered retry records");
    for (index, retry) in retries.iter().enumerate() {
        assert_eq!(retry.data.get("attempt").and_then(|v| v.as_u64()), Some(index as u64 + 1));
    }
    assert_eq!(
        task_bodies.len(),
        7,
        "success must not issue an extra provider request; status={:?}, retry/failover/turn events={:?}",
        result.snapshot.status,
        rt.store.replay(&path).iter()
            .filter(|event| matches!(event.kind.as_str(), "task.retry" | "provider.failover" | "task.failed" | "turn.completed"))
            .map(|event| (event.kind.as_str(), event.data.clone()))
            .collect::<Vec<_>>(),
    );
    let failovers: Vec<_> = rt.store.replay(&path).into_iter()
        .filter(|e| e.kind == "provider.failover")
        .collect();
    assert_eq!(failovers.len(), 1, "the configured fallback must receive the fifth attempt");
    assert_eq!(failovers[0].data.get("toProvider").and_then(|v| v.as_str()), Some("retry-fallback"));
    let pos_a = round2_body
        .find("ALPHA_CONTENT_2B")
        .expect("round 2 request must contain alpha.txt tool output");
    let pos_b = round2_body
        .find("BETA_CONTENT_2B")
        .expect("round 2 request must contain beta.txt tool output");
    assert!(
        pos_a < pos_b,
        "parallel tool results must be delivered to the model in original call_id order"
    );

    // Verify restart recovery: a fresh KernelRuntime on the same data_root recovers the task & journal cleanly
    let rt_restarted = KernelRuntime::new(load_config(), false);
    let recovered = rt_restarted
        .get_task(&task_id)
        .expect("restarted runtime must recover persisted task");
    assert_eq!(recovered.snapshot.task_id, task_id);
    let visible = rt_restarted.build_task_checkpoints_context(&recovered.snapshot);
    // No fold receipt was committed for this turn, and a restart replays only committed
    // boundaries (context_fold.rs): the full active spine is re-rendered, losing no checkpoint.
    assert!(visible.contains("history-1!") && visible.contains("history-350!"));
    assert!(visible.contains("proof-1!") && visible.contains("proof-350!"));

    srv_handle.abort();
}
