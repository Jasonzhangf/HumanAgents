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
            PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir().join("humanagent-tests")
        };
        let dir = base.join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Debug)]
struct CapturedHttpRequest {
    path: String,
    headers: HashMap<String, String>,
    body: Value,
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
                let sse = (handler)(idx, &req);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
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
        .filter(|r| r.body.to_string().contains("EXPLICIT-KV-TEST-GOAL"))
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

    // Strict intra-turn & warm-resume prefix growth across all 6 requests:
    let inputs: Vec<&Vec<Value>> = reqs
        .iter()
        .map(|r| r.body["input"].as_array().unwrap())
        .collect();
    for pair in inputs.windows(2) {
        assert!(
            pair[1].starts_with(pair[0]),
            "KV prefix broken between consecutive Explicit requests!\nprev_len={} next_len={}",
            pair[0].len(),
            pair[1].len()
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
    let w1_reqs: Vec<_> = all
        .iter()
        .filter(|r| r.body.to_string().contains("WORKER-SLICE-ALPHA"))
        .collect();
    let w2_reqs: Vec<_> = all
        .iter()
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
    assert_eq!(sys_b.len(), 1, "Project B without AGENTS.md has 1 global system block");
    assert_eq!(sys_a.len(), 2, "Project A with AGENTS.md splits global BP1 and project BP2");
    assert_eq!(
        sys_a[0]["text"], sys_b[0]["text"],
        "cross-project Worker BP1 system[0] must be identical even when one project has AGENTS.md"
    );
    assert_eq!(sys_a[0]["cache_control"]["type"], "ephemeral");
    assert!(sys_a[1]["text"]
        .as_str()
        .unwrap()
        .starts_with("## Workspace Instructions Precedence"));
    assert_eq!(sys_a[1]["cache_control"]["type"], "ephemeral");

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
    let trailing_tool_result = imp_msgs
        .iter()
        .rev()
        .find(|m| m.to_string().contains("tool_result"))
        .expect("Implicit turn must contain a tool_result message");
    assert!(
        trailing_tool_result["content"][0].get("cache_control").is_some(),
        "BP4 must sit on the trailing tool_result message"
    );
    let trailing_telemetry = imp_msgs.last().unwrap();
    assert!(
        trailing_telemetry.to_string().contains("<turn-telemetry>"),
        "ephemeral telemetry must remain the final tail message"
    );
    assert!(
        trailing_telemetry["content"][0].get("cache_control").is_none(),
        "ephemeral turn telemetry must not consume a cache breakpoint"
    );

    srv.abort();
}
