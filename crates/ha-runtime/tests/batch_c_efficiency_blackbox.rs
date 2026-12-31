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
            PathBuf::from(ha_types::test_tmp_root()).join("tests")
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
        drop(std::fs::remove_dir_all(&self.0));
    }
}

#[derive(Clone, Debug)]
struct CapturedHttpRequest {
    headers: HashMap<String, String>,
    body: String,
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

async fn spawn_mock_model_server_with_headers(
    handler: impl Fn(usize) -> (u16, Vec<(String, String)>, String) + Send + Sync + 'static,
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
                            let head = String::from_utf8_lossy(&buf[..pos]);
                            for line in head.lines().skip(1) {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if buf.len() >= end + content_len {
                            break;
                        }
                    }
                }
                let Some(end) = header_end else {
                    return;
                };
                let head = String::from_utf8_lossy(&buf[..end]);
                let mut headers = HashMap::new();
                for line in head.lines().skip(1) {
                    if let Some((k, v)) = line.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
                let idx = seq.fetch_add(1, Ordering::SeqCst);
                let body = String::from_utf8_lossy(&buf[end..]).to_string();
                captured.lock().unwrap().push(CapturedHttpRequest { headers, body });
                let (status, extra_headers, body) = (handler)(idx);
                let mut resp = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                for (k, v) in extra_headers {
                    resp.push_str(&format!("{k}: {v}\r\n"));
                }
                resp.push_str("\r\n");
                resp.push_str(&body);
                drop(socket.write_all(resp.as_bytes()).await);
                drop(socket.shutdown().await);
            });
        }
    });

    (format!("http://{addr}"), captured, handle)
}

fn boot_runtime(data_root: &std::path::Path, model_url: &str) -> Arc<KernelRuntime> {
    let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(data_root.to_path_buf()),
        provider: Some("primary-http".into()),
        model: Some("gpt-5.4".into()),
        ..Default::default()
    }));
    cfg.default_provider_id = Some("primary-http".into());
    let rt = KernelRuntime::new(cfg, true);
    rt.upsert_provider_pool_entry(ProviderPoolEntry {
        id: "primary-http".into(),
        kind: "http".into(),
        label: Some("primary-http".into()),
        enabled: true,
        protocol: Some("responses".into()),
        base_url: Some(model_url.to_string()),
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
    rt.update_provider_defaults(
        Some("primary-http".into()),
        Some("gpt-5.4".into()),
        None,
        None,
        BTreeMap::new(),
    )
    .unwrap();
    rt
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
async fn sticky_turn_state_survives_runtime_restart() {
    let tmp = TempDirGuard::new("batch-c-sticky-restart");
    let data_root = tmp.0.join("data");
    let ws_dir = tmp.0.join("ws");
    std::fs::create_dir_all(&data_root).unwrap();
    std::fs::create_dir_all(&ws_dir).unwrap();

    let (model_url, captured, srv) = spawn_mock_model_server_with_headers(|idx| {
        if idx == 0 {
            (
                200,
                vec![("x-codex-turn-state".into(), "sticky-persist-1".into())],
                responses_tool_sse(
                    "t1-end",
                    "turn.end",
                    json!({ "outcome": "succeeded", "summary": "first", "userSummary": "first done" }),
                    "resp-1",
                ),
            )
        } else {
            (
                200,
                vec![],
                responses_tool_sse(
                    "t2-end",
                    "turn.end",
                    json!({ "outcome": "succeeded", "summary": "second", "userSummary": "second done" }),
                    "resp-2",
                ),
            )
        }
    })
    .await;

    let (proj_id, explicit_key) = {
        let rt1 = boot_runtime(&data_root, &model_url);
        let ws = rt1.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);

        let t1 = rt1
            .create_task(
                TaskCreateInput {
                    title: "Sticky Boot 1".into(),
                    directive: "FIRST-RUN".into(),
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
        let t1_id = t1.snapshot.task_id;
        wait_for_settled(&rt1, &t1_id).await;
        // Close the first task so its cache-slot lease is released before the restart;
        // a subsequent task should then reuse the same slot and the persisted sticky state.
        let t1_snap = rt1.get_task(&t1_id).expect("task1 exists").snapshot;
        let close_call = ha_types::ToolCall {
            call_id: "call-close-sticky-1".into(),
            name: "task.close".into(),
            arguments: BTreeMap::from([
                ("taskId".into(), json!(t1_id)),
                ("outcome".into(), json!("succeeded")),
                ("summary".into(), json!("first closed")),
                ("userReply".into(), json!("first closed")),
                (
                    "closeoutChecklist".into(),
                    json!({ "goalsDone": true, "verified": true, "resourcesCleaned": true }),
                ),
            ]),
        };
        let close_res = rt1
            .handle_kernel_tool(&t1_id, &t1_snap, &explicit_key, &close_call, &[])
            .await
            .expect("task.close resolves");
        assert!(close_res.ok, "task.close failed: {}", close_res.output);
        let sticky_file = data_root.join("sticky-turn-states.json");
        assert!(
            sticky_file.exists(),
            "sticky-turn-states.json must be persisted after receiving x-codex-turn-state"
        );
        let persisted = std::fs::read_to_string(&sticky_file).expect("read sticky-turn-states.json");
        assert!(
            persisted.contains("sticky-persist-1"),
            "sticky-turn-states.json must persist the received turn state: {persisted}"
        );
        (proj_id, explicit_key)
    };

    // Boot a brand-new KernelRuntime on the same data_root to simulate daemon restart / OTA.
    let rt2 = boot_runtime(&data_root, &model_url);
    let t2 = rt2
        .create_task(
            TaskCreateInput {
                title: "Sticky Boot 2".into(),
                directive: "SECOND-RUN".into(),
                project_id: Some(proj_id),
                agent_key: Some(explicit_key),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let t2_id = t2.snapshot.task_id;
    wait_for_settled(&rt2, &t2_id).await;

    let reqs = captured.lock().unwrap().clone();
    assert!(reqs.len() >= 2, "expected at least 2 requests, got {}", reqs.len());
    assert_eq!(
        reqs[0].headers.get("x-codex-turn-state").map(String::as_str),
        None
    );
    let second_run_requests: Vec<_> = reqs
        .iter()
        .filter(|req| {
            req.body.contains("# HumanAgent Durable Multi-Agent Runtime")
                && req.body.contains("SECOND-RUN")
                && !req.body.contains("你是 HumanAgent 语义压缩器")
        })
        .collect();
    assert!(
        !second_run_requests.is_empty(),
        "expected a model request for the restarted task"
    );
    for req in second_run_requests {
        assert_eq!(
            req.headers.get("x-codex-turn-state").map(String::as_str),
            Some("sticky-persist-1"),
            "restarted task request must carry persisted sticky state; captured={} headers={:?} body_tail={:?}",
            reqs.len(),
            reqs.iter().map(|r| r.headers.get("x-codex-turn-state").cloned()).collect::<Vec<_>>(),
            req.body.chars().rev().take(160).collect::<String>(),
        );
    }

    srv.abort();
}
