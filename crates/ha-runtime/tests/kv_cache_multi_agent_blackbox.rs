use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{TaskStage, TaskStatus};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir().join("humanagent-tests")
        };
        let dir = base.join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        // Phase 1 node management starts fresh data roots as NodeMaster with no
        // Active CEO; these KV-cache cases exercise local interactive Explicit
        // turns (ask.user), so seed this node as the explicitly designated CEO.
        std::fs::write(
            dir.join("node.json"),
            r#"{"nodeId":"local-node","role":"active_ceo","leaseEpoch":1}"#,
        )
        .unwrap();
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

#[derive(Clone, Debug)]
struct CapturedHttpRequest {
    path: String,
    headers: HashMap<String, String>,
    body: Value,
}

fn is_semantic_compaction_request(req: &CapturedHttpRequest) -> bool {
    // Preserved-KV-prefix compaction requests place the compressor instruction after the
    // original conversation prefix, so detect the marker anywhere in the request messages.
    req.body
        .to_string()
        .contains("你是 HumanAgent 语义压缩器")
}

fn mock_compaction_summary_sse() -> String {
    let summary = json!({
        "title": "mock compacted",
        "conclusion": "mock semantic compaction summary",
        "verifiedFacts": ["mock fact"],
        "artifacts": [],
        "nextGoal": "continue"
    })
    .to_string();
    format!(
        "event: response.output_text.delta\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        json!({ "type": "response.output_text.delta", "delta": summary }),
        json!({
            "type": "response.completed",
            "response": {
                "id": "resp-mock-compaction",
                "status": "completed",
                "usage": { "input_tokens": 20, "output_tokens": 10, "total_tokens": 30 }
            }
        })
    )
}

fn responses_tool_sse(call_id: &str, name: &str, args: Value, resp_id: &str) -> String {
    let args_str = serde_json::to_string(&args).unwrap();
    format!(
        "event: response.output_item.done\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        json!({
            "type": "response.output_item.done",
            "item": {
                "type": "function_call",
                "call_id": call_id,
                "name": name,
                "arguments": args_str,
            }
        }),
        json!({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "status": "completed",
                "usage": { "input_tokens": 20, "output_tokens": 10, "total_tokens": 30 }
            }
        })
    )
}

fn anthropic_tool_sse(call_id: &str, wire_name: &str, args: Value) -> String {
    let args_str = serde_json::to_string(&args).unwrap();
    format!(
        "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: {}\n\ndata: {}\n\n",
        json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": {
                "type": "tool_use",
                "id": call_id,
                "name": wire_name,
                "input": {}
            }
        }),
        json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": {
                "type": "input_json_delta",
                "partial_json": args_str
            }
        }),
        json!({ "type": "content_block_stop", "index": 0 }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" } }),
        json!({ "type": "message_stop" })
    )
}

async fn spawn_mock_model_server(
    handler: impl Fn(usize, &CapturedHttpRequest) -> String + Send + Sync + 'static,
) -> (
    String,
    Arc<Mutex<Vec<CapturedHttpRequest>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured: Arc<Mutex<Vec<CapturedHttpRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let seq = Arc::new(AtomicUsize::new(0));
    let handler = Arc::new(handler);

    let captured_ref = Arc::clone(&captured);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let captured = Arc::clone(&captured_ref);
            let seq = Arc::clone(&seq);
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                let mut content_len = 0usize;
                let mut header_end = None;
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
                            for line in hdr.lines().skip(1) {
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
                let Some(hend) = header_end else { return };
                let head_str = String::from_utf8_lossy(&buf[..hend - 4]);
                let mut lines = head_str.lines();
                let first_line = lines.next().unwrap_or("");
                let path = first_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                let mut headers = HashMap::new();
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
                let body_bytes = &buf[hend..(hend + content_len).min(buf.len())];
                let body: Value =
                    serde_json::from_slice(body_bytes).unwrap_or_else(|_| json!({}));
                let req = CapturedHttpRequest {
                    path,
                    headers,
                    body,
                };
                let idx = seq.fetch_add(1, Ordering::SeqCst);
                captured.lock().unwrap().push(req.clone());
                let sse = if is_semantic_compaction_request(&req) {
                    mock_compaction_summary_sse()
                } else {
                    (handler)(idx, &req)
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                drop(socket.write_all(resp.as_bytes()).await);
                drop(socket.shutdown().await);
            });
        }
    });

    (format!("http://{addr}"), captured, handle)
}

async fn wait_for_settled(rt: &Arc<KernelRuntime>, task_id: &str) -> ha_types::TaskSnapshot {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let snap = rt.get_task(task_id).expect("task exists").snapshot;
        if matches!(
            snap.status,
            TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Stopped | TaskStatus::Waiting
        ) || snap.stage == Some(TaskStage::ReadyForReview)
        {
            return snap;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting on {task_id}, status={:?} stage={:?}",
            snap.status,
            snap.stage
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn blackbox_explicit_multi_turn_idle_busy_idle_keeps_static_tools_and_kv_prefix() {
    let tmp = TempDirGuard::new("ha-kv-explicit-bb");
    let ws_dir = tmp.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let probe_file = ws_dir.join("note.txt");
    std::fs::write(&probe_file, "initial").unwrap();

    let call_counter = Arc::new(AtomicUsize::new(0));
    let (base_url, captured, srv) = spawn_mock_model_server(move |_idx, req| {
        let body_str = req.body.to_string();
        if !body_str.contains("EXPLICIT-KV-TEST-GOAL") {
            // Keep any incidental background/other task paused cleanly with empty wait.
            return responses_tool_sse(
                "other-end",
                "turn.end",
                json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "idle" }),
                "resp-other",
            );
        }
        let step = call_counter.fetch_add(1, Ordering::SeqCst);
        match step {
            // Turn 1 (idle): simple read_file -> ask.user(mode="spec_confirm") so Explicit enters Waiting for Turn 2
            0 => responses_tool_sse(
                "exp-t1-read",
                "read_file",
                json!({ "path": "note.txt" }),
                "resp-exp-t1-1",
            ),
            1 => responses_tool_sse(
                "exp-t1-ask",
                "ask.user",
                json!({
                    "mode": "spec_confirm",
                    "question": "Proceed?",
                    "specSummary": "Update note",
                    "executionPlan": "1. Verify note",
                    "acceptanceCriteria": "Note checked",
                    "options": ["Proceed", "Cancel"]
                }),
                "resp-exp-t1-2",
            ),
            // Turn 2 (busy while Implicit task is in flight): attempt edit_file (must be DENIED at tool auth) -> ask.user(mode="spec_confirm") -> Waiting
            2 => responses_tool_sse(
                "exp-t2-edit",
                "edit_file",
                json!({ "path": "note.txt", "oldText": "initial", "newText": "mutated" }),
                "resp-exp-t2-1",
            ),
            3 => responses_tool_sse(
                "exp-t2-ask",
                "ask.user",
                json!({
                    "mode": "spec_confirm",
                    "question": "Busy handled, continue?",
                    "specSummary": "Route while busy",
                    "executionPlan": "1. Keep waiting",
                    "acceptanceCriteria": "No direct write while busy",
                    "options": ["Continue", "Cancel"]
                }),
                "resp-exp-t2-2",
            ),
            // Turn 3 (idle again after Implicit stopped): read_file -> turn.end
            4 => responses_tool_sse(
                "exp-t3-read",
                "read_file",
                json!({ "path": "note.txt" }),
                "resp-exp-t3-1",
            ),
            _ => responses_tool_sse(
                "exp-t3-end",
                "turn.end",
                json!({ "outcome": "succeeded", "summary": "turn 3 done", "userSummary": "Turn 3 completed and standing by." }),
                "resp-exp-t3-2",
            ),
        }
    })
    .await;

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url),
        model: Some("gpt-5.4".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
    let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

    // Turn 1: Explicit runs while project is idle
    let exp_task = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit KV Multi-Turn".into(),
                directive: "EXPLICIT-KV-TEST-GOAL".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let exp_id = exp_task.snapshot.task_id;
    let s1 = wait_for_settled(&rt, &exp_id).await;
    assert_eq!(s1.status, TaskStatus::Waiting);

    // Seed an active in-flight background Implicit task (not started via auto runner so it stays Running).
    let bg_task = rt
        .create_task(
            TaskCreateInput {
                title: "Inflight Background".into(),
                directive: "BACKGROUND-INFLIGHT".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                creator_id: Some(explicit_key.clone()),
                parent_task_id: Some(exp_id.clone()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let bg_id = bg_task.snapshot.task_id;
    rt.store
        .append(
            &rt.store.journal_path(&bg_id),
            "task.started",
            BTreeMap::new(),
        )
        .unwrap();
    rt.commit_task_state_and_broadcast(&bg_id, "task.updated", json!({ "taskId": bg_id }));

    // Turn 2: Explicit wakes via steer_task while background task is Running (busy!)
    rt.steer_task(&exp_id, "BUSY-FOLLOWUP", vec![])
        .await
        .unwrap();
    let s2 = wait_for_settled(&rt, &exp_id).await;
    assert_eq!(s2.status, TaskStatus::Waiting);

    // Verify busy edit_file did NOT mutate disk!
    assert_eq!(std::fs::read_to_string(&probe_file).unwrap(), "initial");

    // End the background task cleanly so project returns to idle.
    rt.stop_task(&bg_id, "background finished").await.unwrap();

    // Turn 3: Explicit wakes while project is idle again
    rt.steer_task(&exp_id, "IDLE-AGAIN-FOLLOWUP", vec![])
        .await
        .unwrap();
    wait_for_settled(&rt, &exp_id).await;

    let reqs: Vec<CapturedHttpRequest> = captured
        .lock()
        .unwrap()
        .iter()
        .filter(|r| {
            let body = r.body.to_string();
            body.contains("EXPLICIT-KV-TEST-GOAL") && !body.contains("你是 HumanAgent 语义压缩器")
        })
        .cloned()
        .collect();
    assert_eq!(reqs.len(), 6, "expected 2 HTTP steps per turn across 3 turns");

    for (idx, r) in reqs.iter().enumerate() {
        assert_eq!(r.path, "/v1/responses");
        if idx > 0 {
            assert_eq!(
                r.body["tools"], reqs[0].body["tools"],
                "Explicit tools schema drifted at request #{idx} across idle/busy/idle transitions"
            );
            assert_eq!(
                r.body["prompt_cache_key"], reqs[0].body["prompt_cache_key"],
                "Explicit prompt_cache_key changed at request #{idx}"
            );
        }
    }

    // Strict intra-turn prefix growth across all 3 turns; cross-turn warm resume may
    // insert a pending checkpoint-entry on reopen (pre-reopen barrier), so only the
    // in-turn step pairs must extend the exact prior prompt prefix.
    let inputs: Vec<&Vec<Value>> = reqs
        .iter()
        .map(|r| r.body["input"].as_array().unwrap())
        .collect();
    for turn in 0..3 {
        let first = inputs[turn * 2];
        let second = inputs[turn * 2 + 1];
        assert!(
            second.starts_with(first),
            "KV prefix broken within Explicit turn {}!\nprev_len={} next_len={}",
            turn + 1,
            first.len(),
            second.len()
        );
    }
    // Confirm Turn 2's edit_file attempt was rejected at runtime tool authorization:
    let denied_output = inputs[3]
        .iter()
        .find(|v| v["call_id"] == "exp-t2-edit" && v["type"] == "function_call_output")
        .expect("Turn 2 step 2 must carry denied edit_file output");
    assert!(
        denied_output["output"]
            .as_str()
            .unwrap_or("")
            .contains("BUSY")
            || denied_output["output"].as_str().unwrap_or("").contains("禁止")
            || denied_output["output"].as_str().unwrap_or("").contains("拒绝")
            || denied_output["output"].as_str().unwrap_or("").contains("不允许"),
        "expected runtime busy write denial in tool output: {denied_output}"
    );

    srv.abort();
}

#[tokio::test]
async fn blackbox_parallel_workers_isolate_cache_keys_and_hit_intra_worker_prefix() {
    let tmp = TempDirGuard::new("ha-kv-workers-bb");
    let ws_dir = tmp.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    std::fs::write(ws_dir.join("a.txt"), "AAA").unwrap();
    std::fs::write(ws_dir.join("b.txt"), "BBB").unwrap();

    let (base_url, captured, srv) = spawn_mock_model_server(move |_idx, req| {
        let s = req.body.to_string();
        let is_w1 = s.contains("WORKER-SLICE-ALPHA");
        let prefix = if is_w1 { "w1" } else { "w2" };
        let file = if is_w1 { "a.txt" } else { "b.txt" };
        let has_tool_out = req.body["input"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v["type"] == "function_call_output"));
        if !has_tool_out {
            responses_tool_sse(
                &format!("{prefix}-read"),
                "read_file",
                json!({ "path": file }),
                &format!("resp-{prefix}-1"),
            )
        } else {
            responses_tool_sse(
                &format!("{prefix}-end"),
                "turn.end",
                json!({
                    "outcome": "succeeded",
                    "deliveryOutcome": "executed_pending_review",
                    "summary": format!("{prefix} finished")
                }),
                &format!("resp-{prefix}-2"),
            )
        }
    })
    .await;

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url),
        model: Some("gpt-5.4".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Leader Parent".into(),
                directive: "Lead parallel slices".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let w1 = rt
        .create_task(
            TaskCreateInput {
                title: "Worker Alpha".into(),
                directive: "WORKER-SLICE-ALPHA".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                creator_id: Some(implicit_key.clone()),
                parent_task_id: Some(parent.snapshot.task_id.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let w2 = rt
        .create_task(
            TaskCreateInput {
                title: "Worker Beta".into(),
                directive: "WORKER-SLICE-BETA".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                creator_id: Some(implicit_key),
                parent_task_id: Some(parent.snapshot.task_id),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    wait_for_settled(&rt, &w1.snapshot.task_id).await;
    wait_for_settled(&rt, &w2.snapshot.task_id).await;

    let all = captured.lock().unwrap().clone();
    let non_compaction = |r: &&CapturedHttpRequest| !r.body.to_string().contains("你是 HumanAgent 语义压缩器");
    let w1_reqs: Vec<_> = all
        .iter()
        .filter(non_compaction)
        .filter(|r| r.body.to_string().contains("WORKER-SLICE-ALPHA"))
        .collect();
    let w2_reqs: Vec<_> = all
        .iter()
        .filter(non_compaction)
        .filter(|r| r.body.to_string().contains("WORKER-SLICE-BETA"))
        .collect();
    assert_eq!(w1_reqs.len(), 2);
    assert_eq!(w2_reqs.len(), 2);

    // Intra-worker KV-cache hit invariants
    for group in [&w1_reqs, &w2_reqs] {
        assert_eq!(group[0].body["prompt_cache_key"], group[1].body["prompt_cache_key"]);
        assert_eq!(group[0].body["tools"], group[1].body["tools"]);
        assert_eq!(
            group[0].headers.get("x-routecodex-session-id"),
            group[1].headers.get("x-routecodex-session-id")
        );
        let in0 = group[0].body["input"].as_array().unwrap();
        let in1 = group[1].body["input"].as_array().unwrap();
        assert!(in1.starts_with(in0), "intra-worker step 2 lost prefix hit");
    }

    // Cross-worker isolation invariants
    assert_ne!(
        w1_reqs[0].body["prompt_cache_key"],
        w2_reqs[0].body["prompt_cache_key"],
        "parallel Workers in the same project MUST NOT share prompt_cache_key"
    );
    assert_ne!(
        w1_reqs[0].headers.get("x-routecodex-session-id"),
        w2_reqs[0].headers.get("x-routecodex-session-id"),
        "parallel Workers MUST NOT share x-routecodex-session-id"
    );
    // Shared frozen system prompt at index 0
    assert_eq!(w1_reqs[0].body["input"][0], w2_reqs[0].body["input"][0]);

    srv.abort();
}

#[tokio::test]
async fn blackbox_anthropic_cross_project_bp1_and_dynamic_wrapper_breakpoints() {
    let tmp = TempDirGuard::new("ha-kv-anthropic-bb");
    let ws_a = tmp.0.join("ws-a");
    let ws_b = tmp.0.join("ws-b");
    std::fs::create_dir_all(&ws_a).unwrap();
    std::fs::create_dir_all(&ws_b).unwrap();
    std::fs::write(ws_a.join("AGENTS.md"), "# Project A Rule\nUse chips.").unwrap();

    let imp_ant_step = Arc::new(AtomicUsize::new(0));
    let (base_url, captured, srv) = spawn_mock_model_server(move |_idx, req| {
        if req.body.to_string().contains("ANT-IMPLICIT-CONCURRENCY") {
            let n = imp_ant_step.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                anthropic_tool_sse(
                    "ant-imp-read",
                    "read_file",
                    json!({ "path": "AGENTS.md" }),
                )
            } else {
                anthropic_tool_sse(
                    "ant-imp-end",
                    "turn__end",
                    json!({
                        "outcome": "succeeded",
                        "deliveryOutcome": "verified_delivered",
                        "summary": "implicit ok"
                    }),
                )
            }
        } else {
            anthropic_tool_sse(
                "ant-w-end",
                "turn__end",
                json!({
                    "outcome": "succeeded",
                    "deliveryOutcome": "executed_pending_review",
                    "summary": "worker ok"
                }),
            )
        }
    })
    .await;

    let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        provider: Some("ant-http".into()),
        model: Some("claude-sonnet-4".into()),
        ..Default::default()
    }));
    cfg.default_provider_id = Some("ant-http".into());
    let rt = KernelRuntime::new(cfg, true);
    rt.upsert_provider_pool_entry(ProviderPoolEntry {
        id: "ant-http".into(),
        kind: "http".into(),
        label: Some("Anthropic Test".into()),
        enabled: true,
        protocol: Some("anthropic".into()),
        base_url: Some(base_url),
        api_key: Some("test-ant-key".into()),
        profile: None,
        model: Some("claude-sonnet-4".into()),
        models: vec!["claude-sonnet-4".into()],
        headers: BTreeMap::new(),
        effort: None,
        prompt_mode: None,
        custom_system_prompt: None,
        timeout_ms: None,
        first_response_timeout_ms: 45_000,
        max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
        send_prompt_cache_key: None,
        prompt_cache_retention: None,
        anthropic_cache_ttl: None,
    })
    .unwrap();
    rt.update_provider_defaults(
        Some("ant-http".into()),
        Some("claude-sonnet-4".into()),
        None,
        None,
        BTreeMap::new(),
    )
    .unwrap();

    let wsa_obj = rt.create_workspace_with_machine("WSA", ws_a.to_str().unwrap(), None, None);
    let wsb_obj = rt.create_workspace_with_machine("WSB", ws_b.to_str().unwrap(), None, None);
    let proj_a = wsa_obj.projects[0].id.clone();
    let proj_b = wsb_obj.projects[0].id.clone();
    let imp_a = ha_types::default_implicit_agent_for_project(&proj_a);
    let imp_b = ha_types::default_implicit_agent_for_project(&proj_b);

    let w_a = rt
        .create_task(
            TaskCreateInput {
                title: "Worker A".into(),
                directive: "ANT-WORKER-A".into(),
                project_id: Some(proj_a.clone()),
                agent_key: Some(imp_a.clone()),
                creator_id: Some(imp_a.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                workspace_cwd: Some(ws_a.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let w_b = rt
        .create_task(
            TaskCreateInput {
                title: "Worker B".into(),
                directive: "ANT-WORKER-B".into(),
                project_id: Some(proj_b),
                agent_key: Some(imp_b.clone()),
                creator_id: Some(imp_b),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                workspace_cwd: Some(ws_b.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let imp_root = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit A".into(),
                directive: "ANT-IMPLICIT-CONCURRENCY".into(),
                project_id: Some(proj_a),
                agent_key: Some(imp_a),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_a.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    wait_for_settled(&rt, &w_a.snapshot.task_id).await;
    wait_for_settled(&rt, &w_b.snapshot.task_id).await;
    wait_for_settled(&rt, &imp_root.snapshot.task_id).await;

    let all = captured.lock().unwrap().clone();
    let req_a = all
        .iter()
        .find(|r| r.body.to_string().contains("ANT-WORKER-A"))
        .expect("Worker A Anthropic request");
    let req_b = all
        .iter()
        .find(|r| r.body.to_string().contains("ANT-WORKER-B"))
        .expect("Worker B Anthropic request");
    let imp_reqs: Vec<_> = all
        .iter()
        .filter(|r| r.body.to_string().contains("ANT-IMPLICIT-CONCURRENCY"))
        .collect();
    assert_eq!(imp_reqs.len(), 2, "expected 2-step Anthropic Implicit turn");
    let req_imp = imp_reqs[1];
    assert_eq!(req_a.path, "/v1/messages");
    assert_eq!(req_b.path, "/v1/messages");
    assert_eq!(req_imp.path, "/v1/messages");

    let sys_a = req_a.body["system"].as_array().unwrap();
    let sys_b = req_b.body["system"].as_array().unwrap();
    assert_eq!(sys_b.len(), 2, "Project B without AGENTS.md splits global BP1 and role BP2 via ## Role Instructions");
    assert_eq!(sys_a.len(), 2, "Project A with AGENTS.md splits global BP1 and project BP2");
    assert_eq!(
        sys_a[0]["text"], sys_b[0]["text"],
        "cross-project Worker BP1 system[0] must be identical even when one project has AGENTS.md"
    );
    // Current Anthropic breakpoint budget caches the final system block (and the tools tail)
    // rather than every system block; the shared cross-project BP1 text remains prefix-identical.
    assert!(sys_a[0].get("cache_control").is_none());
    assert!(sys_b[0].get("cache_control").is_none());
    assert!(sys_b[1]["text"]
        .as_str()
        .unwrap()
        .starts_with("## Role Instructions"));
    assert!(sys_a[1]["text"]
        .as_str()
        .unwrap()
        .starts_with("## Workspace Instructions Precedence"));
    assert_eq!(sys_a[1]["cache_control"]["type"], "ephemeral");
    assert_eq!(sys_b[1]["cache_control"]["type"], "ephemeral");

    // Verify Implicit Anthropic BP3 stops BEFORE `<project-swarm-concurrency` and BP4 lands after it
    let imp_msgs = req_imp.body["messages"].as_array().unwrap();
    let swarm_idx = imp_msgs
        .iter()
        .position(|m| m.to_string().contains("<project-swarm-concurrency"))
        .expect("Implicit message contains <project-swarm-concurrency>");
    assert!(swarm_idx > 0, "directive must precede <project-swarm-concurrency>");
    assert!(
        imp_msgs[swarm_idx - 1]["content"][0].get("cache_control").is_some(),
        "BP3 must sit on the directive immediately before <project-swarm-concurrency>"
    );
    assert!(
        imp_msgs[swarm_idx]["content"][0].get("cache_control").is_none(),
        "BP3/BP4 must NOT land on <project-swarm-concurrency> wrapper in multi-step turn"
    );
    let swarm_notice = imp_msgs[swarm_idx].to_string();
    for required in ["shards=[...]", "writeScope", "不要把同一"] {
        assert!(
            swarm_notice.contains(required),
            "live <project-swarm-concurrency> notice must include `{required}`: {swarm_notice}"
        );
    }
    let trailing_tool_result = imp_msgs
        .iter()
        .rev()
        .find(|m| m.to_string().contains("tool_result"))
        .expect("Implicit turn must contain a tool_result message");
    assert!(
        trailing_tool_result["content"][0].get("cache_control").is_some(),
        "BP4 must sit on the trailing tool_result message"
    );
    assert!(
        imp_msgs
            .iter()
            .all(|m| !m.to_string().contains("<turn-telemetry>")),
        "turn telemetry injection must stay disabled across outbound model messages"
    );

    srv.abort();
}

async fn spawn_mock_model_server_with_headers(
    handler: impl Fn(usize, &CapturedHttpRequest) -> (u16, Vec<(String, String)>, String)
        + Send
        + Sync
        + 'static,
) -> (
    String,
    Arc<Mutex<Vec<CapturedHttpRequest>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured: Arc<Mutex<Vec<CapturedHttpRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let seq = Arc::new(AtomicUsize::new(0));
    let handler = Arc::new(handler);

    let captured_ref = Arc::clone(&captured);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let captured = Arc::clone(&captured_ref);
            let seq = Arc::clone(&seq);
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                let mut content_len = 0usize;
                let mut header_end = None;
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
                            for line in hdr.lines().skip(1) {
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
                let Some(hend) = header_end else { return };
                let head_str = String::from_utf8_lossy(&buf[..hend - 4]);
                let mut lines = head_str.lines();
                let first_line = lines.next().unwrap_or("");
                let path = first_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                let mut headers = HashMap::new();
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
                let body_bytes = &buf[hend..(hend + content_len).min(buf.len())];
                let body: Value =
                    serde_json::from_slice(body_bytes).unwrap_or_else(|_| json!({}));
                let req = CapturedHttpRequest {
                    path,
                    headers,
                    body,
                };
                let idx = seq.fetch_add(1, Ordering::SeqCst);
                captured.lock().unwrap().push(req.clone());
                let (status, extra_headers, body_str) = if is_semantic_compaction_request(&req) {
                    (200, Vec::new(), mock_compaction_summary_sse())
                } else {
                    (handler)(idx, &req)
                };
                let reason = match status {
                    200 => "OK",
                    400 => "Bad Request",
                    401 => "Unauthorized",
                    500 => "Internal Server Error",
                    503 => "Service Unavailable",
                    _ => "Status",
                };
                let content_type = if status == 200 {
                    "text/event-stream"
                } else {
                    "application/json"
                };
                let mut extra = String::new();
                for (k, v) in extra_headers {
                    extra.push_str(&format!("{k}: {v}\r\n"));
                }
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nCache-Control: no-cache\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body_str.len(),
                    body_str
                );
                drop(socket.write_all(resp.as_bytes()).await);
                drop(socket.shutdown().await);
            });
        }
    });

    (format!("http://{addr}"), captured, handle)
}

#[tokio::test]
async fn blackbox_slot_pool_reuse_on_close_and_tree_conversation_id_layering() {
    let tmp = TempDirGuard::new("ha-kv-slot-pool-bb");
    let ws_dir = tmp.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();

    // Hold Worker A and Worker B concurrently in flight so both hold distinct s0/s1 slots.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let captured: Arc<Mutex<Vec<CapturedHttpRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let workers_arrived = Arc::new(AtomicUsize::new(0));
    let workers_gate = Arc::new(tokio::sync::Notify::new());
    let captured_ref = Arc::clone(&captured);
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let captured = Arc::clone(&captured_ref);
            let workers_arrived = Arc::clone(&workers_arrived);
            let workers_gate = Arc::clone(&workers_gate);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                let mut content_len = 0usize;
                let mut header_end = None;
                loop {
                    let Ok(n) = socket.read(&mut tmp).await else { return };
                    if n == 0 { break; }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let hdr = String::from_utf8_lossy(&buf[..pos]);
                            for line in hdr.lines().skip(1) {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(hend) = header_end {
                        if buf.len() >= hend + content_len { break; }
                    }
                }
                let Some(hend) = header_end else { return };
                let head_str = String::from_utf8_lossy(&buf[..hend - 4]);
                let mut lines = head_str.lines();
                let path = lines.next().unwrap_or("").split_whitespace().nth(1).unwrap_or("/").to_string();
                let mut headers = HashMap::new();
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
                let body: Value = serde_json::from_slice(&buf[hend..(hend + content_len).min(buf.len())])
                    .unwrap_or_else(|_| json!({}));
                let s = body.to_string();
                captured.lock().unwrap().push(CapturedHttpRequest { path, headers, body });

                if s.contains("SLOT-WORKER-A") || s.contains("SLOT-WORKER-B") {
                    let n = workers_arrived.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        drop(
                            tokio::time::timeout(
                                std::time::Duration::from_secs(5),
                                workers_gate.notified(),
                            )
                            .await,
                        );
                    } else {
                        workers_gate.notify_waiters();
                    }
                }

                let sse = if s.contains("SLOT-EXP-1") {
                    responses_tool_sse(
                        "exp1-ask",
                        "ask.user",
                        json!({
                            "mode": "spec_confirm",
                            "question": "Spawn implicit child?",
                            "specSummary": "Slot pool test",
                            "executionPlan": "1. Spawn implicit child",
                            "acceptanceCriteria": "Shared conversation id",
                            "options": ["Proceed", "Cancel"]
                        }),
                        "resp-exp1-ask",
                    )
                } else if s.contains("SLOT-EXP-2") {
                    responses_tool_sse(
                        "exp-end",
                        "turn.end",
                        json!({ "outcome": "succeeded", "summary": "exp done", "userSummary": "Explicit task done." }),
                        "resp-exp-end",
                    )
                } else if s.contains("SLOT-IMP-ROOT") {
                    responses_tool_sse(
                        "imp-end",
                        "turn.end",
                        json!({ "outcome": "succeeded", "deliveryOutcome": "verified_delivered", "summary": "imp done" }),
                        "resp-imp-end",
                    )
                } else {
                    responses_tool_sse(
                        "w-end",
                        "turn.end",
                        json!({ "outcome": "succeeded", "deliveryOutcome": "executed_pending_review", "summary": "worker done" }),
                        "resp-w-end",
                    )
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                drop(socket.write_all(resp.as_bytes()).await);
                drop(socket.shutdown().await);
            });
        }
    });

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url),
        model: Some("gpt-5.4".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
    let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

    // Explicit root task 1
    let exp1 = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Root 1".into(),
                directive: "SLOT-EXP-1".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let exp1_id = exp1.snapshot.task_id;
    wait_for_settled(&rt, &exp1_id).await;

    // Spawned Implicit child under Explicit root 1 (keep Created until Workers are spawned)
    let imp = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit Child".into(),
                directive: "SLOT-IMP-ROOT".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                creator_id: Some(explicit_key.clone()),
                parent_task_id: Some(exp1_id.clone()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let imp_id = imp.snapshot.task_id;

    // Two concurrent Workers under Implicit child (neither closed yet -> hold distinct s0 & s1)
    let wa = rt
        .create_task(
            TaskCreateInput {
                title: "Worker A".into(),
                directive: "SLOT-WORKER-A".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                creator_id: Some(implicit_key.clone()),
                parent_task_id: Some(imp_id.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let wb = rt
        .create_task(
            TaskCreateInput {
                title: "Worker B".into(),
                directive: "SLOT-WORKER-B".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                creator_id: Some(implicit_key.clone()),
                parent_task_id: Some(imp_id.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let wa_id = wa.snapshot.task_id;
    let wb_id = wb.snapshot.task_id;
    wait_for_settled(&rt, &wa_id).await;
    wait_for_settled(&rt, &wb_id).await;

    // Stop/close Worker A & B if not already closed by turn.end -> frees their slots for Worker C.
    // wait_for_settled can observe Succeeded before the stage flips to Closed, so terminal tasks
    // still need the actor close path to guarantee slot release.
    let wa_snap = rt.get_task(&wa_id).expect("wa exists").snapshot;
    if wa_snap.stage != Some(TaskStage::Closed) {
        if wa_snap.status.is_terminal() {
            rt.close_task_by_actor_with_result(&wa_id, "user", "succeeded", Some("worker a done"), None)
                .unwrap();
        } else {
            rt.stop_task(&wa_id, "worker a done").await.unwrap();
        }
    }
    let wb_snap = rt.get_task(&wb_id).expect("wb exists").snapshot;
    if wb_snap.stage != Some(TaskStage::Closed) {
        if wb_snap.status.is_terminal() {
            rt.close_task_by_actor_with_result(&wb_id, "user", "succeeded", Some("worker b done"), None)
                .unwrap();
        } else {
            rt.stop_task(&wb_id, "worker b done").await.unwrap();
        }
    }
    let wc = rt
        .create_task(
            TaskCreateInput {
                title: "Worker C".into(),
                directive: "SLOT-WORKER-C".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                creator_id: Some(implicit_key.clone()),
                parent_task_id: Some(imp_id.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let wc_id = wc.snapshot.task_id;
    wait_for_settled(&rt, &wc_id).await;

    // Run Implicit child now so we capture its HTTP headers under the same root conversation_id
    rt.enqueue(&imp_id).unwrap();
    wait_for_settled(&rt, &imp_id).await;

    // Close Explicit root 1 and start sequential Explicit root 2 -> reuses s0
    rt.stop_task(&exp1_id, "explicit 1 done").await.unwrap();
    let exp2 = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Root 2".into(),
                directive: "SLOT-EXP-2".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let exp2_id = exp2.snapshot.task_id;
    wait_for_settled(&rt, &exp2_id).await;

    let all = captured.lock().unwrap().clone();
    let find_req = |needle: &str| {
        all.iter()
            .find(|r| r.body.to_string().contains(needle))
            .unwrap_or_else(|| panic!("missing captured request containing {needle}"))
    };
    let r_exp1 = find_req("SLOT-EXP-1");
    let r_imp = find_req("SLOT-IMP-ROOT");
    let r_wa = find_req("SLOT-WORKER-A");
    let r_wb = find_req("SLOT-WORKER-B");
    let r_wc = find_req("SLOT-WORKER-C");
    let r_exp2 = find_req("SLOT-EXP-2");

    // 1. Tree-wide conversation_id & distinct per-task session_id
    let expected_conv = ha_operators::cache_slot_op::build_conversation_id(&exp1_id);
    for (r, tid) in [
        (r_exp1, exp1_id.as_str()),
        (r_imp, imp_id.as_str()),
        (r_wa, wa_id.as_str()),
        (r_wb, wb_id.as_str()),
        (r_wc, wc_id.as_str()),
    ] {
        assert_eq!(
            r.headers.get("x-conversation-id").map(String::as_str),
            Some(expected_conv.as_str()),
            "task {tid} must share root conversation_id"
        );
        assert_eq!(
            r.headers.get("session-id").map(String::as_str),
            Some(ha_operators::cache_slot_op::build_task_session_id(tid).as_str()),
            "task {tid} must carry distinct ha-task session_id"
        );
    }

    // 2. Concurrent Worker A & B hold distinct s0/s1 slots
    let key_a = r_wa.body["prompt_cache_key"].as_str().unwrap();
    let key_b = r_wb.body["prompt_cache_key"].as_str().unwrap();
    let key_c = r_wc.body["prompt_cache_key"].as_str().unwrap();
    let s0 = ha_operators::cache_slot_op::build_slot_prompt_cache_key(&proj_id, "worker", 0);
    let s1 = ha_operators::cache_slot_op::build_slot_prompt_cache_key(&proj_id, "worker", 1);
    assert_ne!(key_a, key_b);
    assert!((key_a == s0 && key_b == s1) || (key_a == s1 && key_b == s0));

    // 3. Closing Worker A & B frees s0 (and s1) so Worker C immediately reuses s0
    assert_eq!(
        key_c, s0,
        "Worker C must reuse lowest freed slot s0 ({s0}), got {key_c}"
    );

    // 4. Single-concurrency Explicit reuses s0 across sequential tasks in the same project
    let exp_s0 = ha_operators::cache_slot_op::build_slot_prompt_cache_key(&proj_id, "explicit", 0);
    assert_eq!(r_exp1.body["prompt_cache_key"].as_str(), Some(exp_s0.as_str()));
    assert_eq!(r_exp2.body["prompt_cache_key"].as_str(), Some(exp_s0.as_str()));

    srv.abort();
}

#[tokio::test]
async fn blackbox_sticky_turn_state_survives_wakeup_handoff_and_clears_on_error_and_failover() {
    let tmp = TempDirGuard::new("ha-kv-sticky-bb");
    let ws_dir = tmp.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let mode = Arc::new(AtomicUsize::new(0));
    let mode_primary = Arc::clone(&mode);
    let (primary_url, primary_captured, primary_srv) =
        spawn_mock_model_server_with_headers(move |_idx, req| {
            let s = req.body.to_string();
            let cur = mode_primary.load(Ordering::SeqCst);
            if s.contains("STICKY-W1") && cur == 0 {
                // First request on slot s0: set sticky-alpha and enter Waiting for wakeup test
                return (
                    200,
                    vec![("x-codex-turn-state".into(), "sticky-alpha".into())],
                    responses_tool_sse(
                        "w1-ask-1",
                        "ask.user",
                        json!({
                            "mode": "spec_confirm",
                            "question": "Continue sticky check?",
                            "specSummary": "Sticky wakeup",
                            "executionPlan": "1. Wake up",
                            "acceptanceCriteria": "Header preserved",
                            "options": ["Continue", "Stop"]
                        }),
                        "resp-w1-1",
                    ),
                );
            }
            if cur == 1 {
                // Wakeup turn on same task: 2xx WITHOUT header must keep sticky-alpha
                return (
                    200,
                    vec![],
                    responses_tool_sse(
                        "w1-end-2",
                        "turn.end",
                        json!({ "outcome": "succeeded", "summary": "w1-2", "userSummary": "w1-2 done" }),
                        "resp-w1-2",
                    ),
                );
            }
            if cur == 2 {
                // Handoff to Task 2 on recycled slot s0: returns 200 OK
                return (
                    200,
                    vec![],
                    responses_tool_sse(
                        "w2-end",
                        "turn.end",
                        json!({ "outcome": "succeeded", "summary": "w2", "userSummary": "w2 done" }),
                        "resp-w2",
                    ),
                );
            }
            if cur == 3 {
                // Return HTTP 500 to invalidate sticky-alpha
                mode_primary.store(4, Ordering::SeqCst);
                return (500, vec![], json!({ "error": "boom" }).to_string());
            }
            if cur == 4 {
                // Retry succeeds -> must NOT have sticky-alpha; seed sticky-beta
                return (
                    200,
                    vec![("x-codex-turn-state".into(), "sticky-beta".into())],
                    responses_tool_sse(
                        "w3-end",
                        "turn.end",
                        json!({ "outcome": "succeeded", "summary": "w3", "userSummary": "w3 done" }),
                        "resp-w3",
                    ),
                );
            }
            if cur == 5 {
                // Return HTTP 400 (non-retryable) to invalidate sticky-beta
                return (400, vec![], json!({ "error": "bad request" }).to_string());
            }
            if cur == 6 {
                // Verify sticky-beta was cleared, then seed sticky-gamma
                return (
                    200,
                    vec![("x-codex-turn-state".into(), "sticky-gamma".into())],
                    responses_tool_sse(
                        "w5-end",
                        "turn.end",
                        json!({ "outcome": "succeeded", "summary": "w5", "userSummary": "w5 done" }),
                        "resp-w5",
                    ),
                );
            }
            if cur == 7 {
                // Failover test: non-retryable 401 fails over immediately to backup-http
                return (401, vec![], json!({ "error": "unauthorized" }).to_string());
            }
            // cur == 8: post-failover request on primary must NOT send sticky-gamma
            (
                200,
                vec![],
                responses_tool_sse(
                    "w7-end",
                    "turn.end",
                    json!({ "outcome": "succeeded", "summary": "w7", "userSummary": "w7 done" }),
                    "resp-w7",
                ),
            )
        })
        .await;

    let (backup_url, backup_captured, backup_srv) =
        spawn_mock_model_server_with_headers(move |_idx, _req| {
            (
                200,
                vec![],
                responses_tool_sse(
                    "fb-end",
                    "turn.end",
                    json!({ "outcome": "succeeded", "summary": "fb", "userSummary": "fb done" }),
                    "resp-fb",
                ),
            )
        })
        .await;

    let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        provider: Some("primary-http".into()),
        model: Some("gpt-5.4".into()),
        ..Default::default()
    }));
    cfg.default_provider_id = Some("primary-http".into());
    cfg.default_fallback_provider_id = Some("backup-http".into());
    cfg.default_fallback_model_id = Some("gpt-5.4".into());
    let rt = KernelRuntime::new(cfg, true);
    for (id, url) in [("primary-http", &primary_url), ("backup-http", &backup_url)] {
        rt.upsert_provider_pool_entry(ProviderPoolEntry {
            id: id.into(),
            kind: "http".into(),
            label: Some(id.into()),
            enabled: true,
            protocol: Some("responses".into()),
            base_url: Some(url.clone()),
            api_key: Some("test-key".into()),
            profile: None,
            model: Some("gpt-5.4".into()),
            models: vec!["gpt-5.4".into()],
            headers: BTreeMap::new(),
            effort: None,
            prompt_mode: None,
            custom_system_prompt: None,
            timeout_ms: None,
            first_response_timeout_ms: 45_000,
            max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
            send_prompt_cache_key: None,
            prompt_cache_retention: None,
            anthropic_cache_ttl: None,
        })
        .unwrap();
    }
    rt.update_provider_defaults(
        Some("primary-http".into()),
        Some("gpt-5.4".into()),
        Some("backup-http".into()),
        Some("gpt-5.4".into()),
        BTreeMap::new(),
    )
    .unwrap();

    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);

    // 1. Worker 1 turn 1 sets sticky-alpha
    let w1 = rt
        .create_task(
            TaskCreateInput {
                title: "Sticky W1".into(),
                directive: "STICKY-W1".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let w1_id = w1.snapshot.task_id;
    wait_for_settled(&rt, &w1_id).await;

    // 2. Wakeup turn after Waiting retains sticky-alpha even when response omits header
    mode.store(1, Ordering::SeqCst);
    rt.steer_task(&w1_id, "STICKY-W1-WAKEUP", vec![])
        .await
        .unwrap();
    let wakeup_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let seen = primary_captured
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.body.to_string().contains("STICKY-W1-WAKEUP"));
        if seen {
            break;
        }
        assert!(
            tokio::time::Instant::now() < wakeup_deadline,
            "timed out waiting for wakeup model request carrying STICKY-W1-WAKEUP"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let w1_after = wait_for_settled(&rt, &w1_id).await;

    // 3. Close Worker 1 (if not already closed by turn.end) and start Worker 2 on recycled s0 -> handoff keeps sticky-alpha
    if w1_after.stage != Some(TaskStage::Closed) {
        if w1_after.status.is_terminal() {
            rt.close_task_by_actor_with_result(&w1_id, "user", "succeeded", Some("w1 done"), None)
                .unwrap();
        } else {
            rt.stop_task(&w1_id, "w1 done").await.unwrap();
        }
    }
    mode.store(2, Ordering::SeqCst);
    let w2 = rt
        .create_task(
            TaskCreateInput {
                title: "Sticky W2".into(),
                directive: "STICKY-W2-HANDOFF".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let w2_id = w2.snapshot.task_id;
    let w2_after = wait_for_settled(&rt, &w2_id).await;
    if w2_after.stage != Some(TaskStage::Closed) {
        if w2_after.status.is_terminal() {
            rt.close_task_by_actor_with_result(&w2_id, "user", "succeeded", Some("w2 done"), None)
                .unwrap();
        } else {
            rt.stop_task(&w2_id, "w2 done").await.unwrap();
        }
    }

    // 4. HTTP 500 clears sticky-alpha before retry (which seeds sticky-beta)
    mode.store(3, Ordering::SeqCst);
    let w3 = rt
        .create_task(
            TaskCreateInput {
                title: "Sticky W3".into(),
                directive: "STICKY-W3-500".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let w3_id = w3.snapshot.task_id;
    let w3_after = wait_for_settled(&rt, &w3_id).await;
    if w3_after.stage != Some(TaskStage::Closed) {
        if w3_after.status.is_terminal() {
            rt.close_task_by_actor_with_result(&w3_id, "user", "succeeded", Some("w3 done"), None)
                .unwrap();
        } else {
            rt.stop_task(&w3_id, "w3 done").await.unwrap();
        }
    }

    // 5. HTTP 400 clears sticky-beta
    mode.store(5, Ordering::SeqCst);
    let w4 = rt
        .create_task(
            TaskCreateInput {
                title: "Sticky W4".into(),
                directive: "STICKY-W4-400".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let w4_id = w4.snapshot.task_id;
    let w4_settled = wait_for_settled(&rt, &w4_id).await;
    if w4_settled.stage != Some(TaskStage::Closed) {
        if w4_settled.status.is_terminal() {
            rt.close_task_by_actor_with_result(&w4_id, "user", "succeeded", Some("w4 done"), None)
                .unwrap();
        } else {
            rt.stop_task(&w4_id, "w4 done").await.unwrap();
        }
    }

    // 6. Seed sticky-gamma
    mode.store(6, Ordering::SeqCst);
    let w5 = rt
        .create_task(
            TaskCreateInput {
                title: "Sticky W5".into(),
                directive: "STICKY-W5-SEED".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let w5_id = w5.snapshot.task_id;
    let w5_after = wait_for_settled(&rt, &w5_id).await;
    if w5_after.stage != Some(TaskStage::Closed) {
        if w5_after.status.is_terminal() {
            rt.close_task_by_actor_with_result(&w5_id, "user", "succeeded", Some("w5 done"), None)
                .unwrap();
        } else {
            rt.stop_task(&w5_id, "w5 done").await.unwrap();
        }
    }

    // 7. Failover from primary-http (401) to backup-http clears sticky-gamma and never leaks to backup
    mode.store(7, Ordering::SeqCst);
    let w6 = rt
        .create_task(
            TaskCreateInput {
                title: "Sticky W6".into(),
                directive: "STICKY-W6-FAILOVER".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let w6_id = w6.snapshot.task_id;
    let w6_after = wait_for_settled(&rt, &w6_id).await;
    if w6_after.stage != Some(TaskStage::Closed) {
        if w6_after.status.is_terminal() {
            rt.close_task_by_actor_with_result(&w6_id, "user", "succeeded", Some("w6 done"), None)
                .unwrap();
        } else {
            rt.stop_task(&w6_id, "w6 done").await.unwrap();
        }
    }

    // 8. Subsequent primary-http request on slot s0 confirms sticky-gamma was invalidated
    mode.store(8, Ordering::SeqCst);
    let w7 = rt
        .create_task(
            TaskCreateInput {
                title: "Sticky W7".into(),
                directive: "STICKY-W7-AFTER-FAILOVER".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let w7_id = w7.snapshot.task_id;
    wait_for_settled(&rt, &w7_id).await;

    let non_compaction = |r: &CapturedHttpRequest| !r.body.to_string().contains("你是 HumanAgent 语义压缩器");
    let prim: Vec<_> = primary_captured
        .lock()
        .unwrap()
        .iter()
        .filter(|r| non_compaction(r))
        .cloned()
        .collect();
    let back: Vec<_> = backup_captured
        .lock()
        .unwrap()
        .iter()
        .filter(|r| non_compaction(r))
        .cloned()
        .collect();

    let expected_slot = ha_operators::cache_slot_op::build_slot_prompt_cache_key(&proj_id, "explicit", 0);
    assert_eq!(prim.len(), 9, "expected exact 9 primary HTTP requests across sticky lifecycle");
    for (i, r) in prim.iter().enumerate() {
        assert_eq!(
            r.body["prompt_cache_key"].as_str(),
            Some(expected_slot.as_str()),
            "primary request #{i} must stay on slot s0"
        );
    }
    let ts = |i: usize| prim[i].headers.get("x-codex-turn-state").map(String::as_str);
    assert_eq!(ts(0), None, "initial request starts without sticky header");
    assert_eq!(ts(1), Some("sticky-alpha"), "wakeup retains sticky-alpha");
    assert_eq!(ts(2), Some("sticky-alpha"), "2xx without header + turn.end handoff retains sticky-alpha");
    assert_eq!(ts(3), Some("sticky-alpha"), "request hitting HTTP 500 carried sticky-alpha");
    assert_eq!(ts(4), None, "HTTP 500 must clear sticky-alpha before retry");
    assert_eq!(ts(5), Some("sticky-beta"), "request hitting HTTP 400 carried sticky-beta");
    assert_eq!(ts(6), None, "HTTP 400 must clear sticky-beta");
    assert_eq!(ts(7), Some("sticky-gamma"), "request hitting HTTP 401 failover carried sticky-gamma");
    assert_eq!(ts(8), None, "failover must invalidate primary sticky-gamma");

    assert_eq!(back.len(), 2, "expected failover requests on backup for HTTP 400 and HTTP 401");
    for (i, r) in back.iter().enumerate() {
        assert_eq!(
            r.headers.get("x-codex-turn-state"),
            None,
            "backup failover request #{i} must never receive primary's sticky header"
        );
    }

    let usage_raw = std::fs::read_to_string(tmp.0.join("stats").join("usage.jsonl"))
        .expect("usage.jsonl should be written");
    let usage_rows: Vec<Value> = usage_raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("valid usage JSON"))
        .collect();
    assert!(
        usage_rows
            .iter()
            .any(|r| r.get("cacheSlot").and_then(Value::as_str) == Some(expected_slot.as_str())
                && r.get("stickyTurnStateHit").and_then(Value::as_bool) == Some(true)),
        "expected usage.jsonl record with cacheSlot={expected_slot} and stickyTurnStateHit=true, got: {usage_rows:?}"
    );
    assert!(
        usage_rows
            .iter()
            .any(|r| r.get("cacheSlot").and_then(Value::as_str) == Some(expected_slot.as_str())
                && r.get("stickyTurnStateHit").and_then(Value::as_bool) == Some(false)),
        "expected initial usage.jsonl record with cacheSlot={expected_slot} and stickyTurnStateHit=false"
    );

    primary_srv.abort();
    backup_srv.abort();
}
