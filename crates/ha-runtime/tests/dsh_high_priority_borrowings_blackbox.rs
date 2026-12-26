//! Blackbox empirical tests for the four high-priority DSH-inspired runtime behaviors:
//! A. Normal-run spill persistence (`save_success_logs = false`) + read-tool skip +
//!    exact repeat-tool advisory reminder after 3 identical calls.
//! B. Fitted output cap (`max_output_tokens`) + automatic truncation discard, checkpoint
//!    rotation (with `<recent-messages>` quote), and retry completion.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{agent_key_for_project, ConsoleAgentRole, TaskStatus};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct TempRunDir {
    path: PathBuf,
    ws_dir: PathBuf,
}

impl TempRunDir {
    fn new(label: &str) -> Self {
        let base = if Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir()
        };
        let path = base.join(format!(
            "dsh_hp_{}_{}",
            label,
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = path.join("ws");
        std::fs::create_dir_all(&ws_dir).expect("create temp workspace");
        Self { path, ws_dir }
    }
}

impl Drop for TempRunDir {
    fn drop(&mut self) {
        if self.path.exists() {
            match std::fs::remove_dir_all(&self.path) {
                Ok(()) => {}
                Err(err) => eprintln!("cleanup {}: {err}", self.path.display()),
            }
        }
    }
}

fn sse_tool_call(resp_id: &str, call_id: &str, tool_name: &str, args: Value) -> String {
    let args_str = serde_json::to_string(&args).unwrap();
    format!(
        "event: response.output_item.done\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        json!({
            "type": "response.output_item.done",
            "item": {
                "type": "function_call",
                "call_id": call_id,
                "name": tool_name,
                "arguments": args_str,
            }
        }),
        json!({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "status": "completed",
                "usage": { "input_tokens": 120, "output_tokens": 30, "total_tokens": 150 }
            }
        })
    )
}

fn sse_incomplete_max_tokens(resp_id: &str, text: &str) -> String {
    format!(
        "event: response.output_text.delta\ndata: {}\n\nevent: response.incomplete\ndata: {}\n\n",
        json!({
            "type": "response.output_text.delta",
            "delta": text,
        }),
        json!({
            "type": "response.incomplete",
            "response": {
                "id": resp_id,
                "status": "incomplete",
                "incomplete_details": { "reason": "max_output_tokens" },
                "output": [{
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": text }]
                }],
                "usage": { "input_tokens": 300, "output_tokens": 200, "total_tokens": 500 }
            }
        })
    )
}

fn sse_plain_text(resp_id: &str, text: &str) -> String {
    format!(
        "event: response.output_text.delta\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        json!({
            "type": "response.output_text.delta",
            "delta": text,
        }),
        json!({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "status": "completed",
                "output": [{
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": text }]
                }],
                "usage": { "input_tokens": 100, "output_tokens": 20, "total_tokens": 120 }
            }
        })
    )
}

async fn spawn_scripted_server<F>(
    handler: F,
) -> (
    String,
    Arc<Mutex<Vec<Value>>>,
    tokio::task::JoinHandle<()>,
)
where
    F: Fn(usize, &Value) -> String + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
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
                let body = if let Some(hend) = header_end {
                    let body_bytes = &buf[hend..buf.len().min(hend + content_len)];
                    serde_json::from_slice::<Value>(body_bytes).unwrap_or(Value::Null)
                } else {
                    Value::Null
                };
                captured.lock().unwrap().push(body.clone());
                let idx = seq.fetch_add(1, Ordering::SeqCst);
                let sse = handler(idx, &body);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                socket.write_all(resp.as_bytes()).await.expect("write mock sse response");
            });
        }
    });
    (format!("http://127.0.0.1:{}", addr.port()), captured, handle)
}

fn setup_runtime(tmp: &TempRunDir, mock_url: String, window_tokens: usize, max_tokens: u64) -> Arc<KernelRuntime> {
    let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("mock-responses".into()),
        model: Some("mock-model".into()),
        ..Default::default()
    }));
    cfg.default_provider_id = Some("mock-responses".into());
    cfg.context_window_tokens = window_tokens;
    let rt = KernelRuntime::new(cfg, true);
    rt.upsert_provider_pool_entry(ProviderPoolEntry {
        id: "mock-responses".into(),
        kind: "http".into(),
        label: Some("Mock Responses".into()),
        enabled: true,
        protocol: Some("responses".into()),
        base_url: Some(mock_url),
        api_key: Some("mock-key".into()),
        profile: None,
        model: Some("mock-model".into()),
        models: vec!["mock-model".into()],
        headers: BTreeMap::new(),
        effort: None,
        prompt_mode: None,
        custom_system_prompt: None,
        timeout_ms: None,
        first_response_timeout_ms: 45_000,
        max_tokens,
        send_prompt_cache_key: None,
        prompt_cache_retention: None,
        anthropic_cache_ttl: None,
    })
    .expect("upsert provider");
    rt.update_provider_defaults(
        Some("mock-responses".into()),
        Some("mock-model".into()),
        None,
        None,
        BTreeMap::new(),
    )
    .expect("set default provider");
    rt
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn normal_run_spills_large_output_skips_read_tool_and_reminds_on_repeat_calls() {
    let tmp = TempRunDir::new("spill_and_repeat");
    let big_file = tmp.ws_dir.join("big.txt");
    std::fs::write(&big_file, "L".repeat(16_000)).expect("write big file");
    let big_file_str = big_file.display().to_string();

    let (mock_url, captured, srv) = spawn_scripted_server(move |idx, _body| match idx {
        0 | 1 | 2 => sse_tool_call(
            &format!("resp-{idx}"),
            &format!("call_exec_{idx}"),
            "exec_command",
            json!({ "command": "python3 -c \"print('Z' * 10000)\"" }),
        ),
        3 => sse_tool_call(
            "resp-3",
            "call_read_big",
            "read_file",
            json!({ "path": big_file_str }),
        ),
        _ => sse_tool_call(
            &format!("resp-{idx}"),
            &format!("call_end_{idx}"),
            "turn.end",
            json!({
                "outcome": "succeeded",
                "deliveryOutcome": "investigated_only",
                "summary": "completed repeat and spill test",
                "userSummary": "Done."
            }),
        ),
    })
    .await;

    let rt = setup_runtime(&tmp, mock_url, 128_000, 16_384);
    assert!(
        !rt.save_success_logs_enabled(),
        "test must run with save_success_logs disabled"
    );
    let ws = rt.create_workspace_with_machine(
        "DshSpillProj",
        tmp.ws_dir.to_str().expect("ws path"),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Verify normal spill and repeat reminder".into(),
                directive: "run checks".into(),
                agent_key: Some(explicit_key),
                project_id: Some(proj_id),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .expect("create task")
        .snapshot;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let req_count = captured.lock().unwrap().len();
        let status = rt.get_task(&created.task_id).map(|t| t.snapshot.status);
        if req_count >= 5
            && matches!(
                status,
                Some(TaskStatus::Waiting | TaskStatus::Succeeded | TaskStatus::Failed)
            )
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out (reqs={req_count}, status={status:?})"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let reqs = captured.lock().unwrap().clone();
    // Request #1 follows the first large exec_command -> must contain spill pointer.
    let req1 = reqs[1].to_string();
    assert!(
        req1.contains("完整输出已落盘:") && req1.contains(".ha-tmp/spills"),
        "normal run must spill overflowing exec_command output with pointer"
    );

    // Request #3 follows the 3rd identical exec_command -> must contain Gentle repeat reminder.
    let req3 = reqs[3].to_string();
    assert!(
        req3.contains("重复") && req3.contains("schedule.op"),
        "3rd identical exec_command must inject non-blocking Gentle repeat reminder in req #3"
    );

    // Request #4 follows read_file on 16KB big.txt -> read tool must NOT create a spill file.
    let req4 = reqs[4].to_string();
    assert!(
        !req4.contains("call_read_big.txt"),
        "read_file must skip spill file persistence to prevent read->spill loops"
    );

    let spill_dir = rt.playground_dir().join(".ha-tmp").join("spills");
    let entries: Vec<_> = std::fs::read_dir(&spill_dir)
        .expect("spill dir must exist in normal run")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        entries.iter().any(|n| n.contains("call_exec_0")),
        "expected spill file for call_exec_0 in {entries:?}"
    );
    assert!(
        !entries.iter().any(|n| n.contains("call_read_big")),
        "must not spill read_file output in {entries:?}"
    );

    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fitted_output_cap_and_max_tokens_truncation_trigger_checkpoint_rotation_with_quote() {
    let tmp = TempRunDir::new("fit_cap_truncate");
    let (mock_url, captured, srv) = spawn_scripted_server(move |idx, _body| match idx {
        // Step 0: call a tool so there is compactable history.
        0 => sse_tool_call(
            "resp-0",
            "call_hist_0",
            "list_dir",
            json!({ "path": "." }),
        ),
        // Step 1: simulate truncation at reduced max_output_tokens.
        1 => sse_incomplete_max_tokens("resp-1", "partial truncated response..."),
        // Step 2: checkpoint rotation compaction summary request (plain text).
        2 => sse_plain_text("resp-2", "Compacted checkpoint summary after truncation."),
        // Step 3: retried request after rotation finishes cleanly.
        _ => sse_tool_call(
            &format!("resp-{idx}"),
            &format!("call_end_{idx}"),
            "turn.end",
            json!({
                "outcome": "succeeded",
                "deliveryOutcome": "investigated_only",
                "summary": "recovered from max_output_tokens truncation",
                "userSummary": "Completed after compacting."
            }),
        ),
    })
    .await;

    let rt = setup_runtime(&tmp, mock_url, 40_000, 65_536);
    let ws = rt.create_workspace_with_machine(
        "DshFitCapProj",
        tmp.ws_dir.to_str().expect("ws path"),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Verify fitted output cap and truncation retry".into(),
                directive: "inspect and finish".into(),
                agent_key: Some(explicit_key),
                project_id: Some(proj_id),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .expect("create task")
        .snapshot;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let req_count = captured.lock().unwrap().len();
        let status = rt.get_task(&created.task_id).map(|t| t.snapshot.status);
        if req_count >= 4
            && matches!(
                status,
                Some(TaskStatus::Waiting | TaskStatus::Succeeded | TaskStatus::Failed)
            )
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out (reqs={req_count}, status={status:?})"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let reqs = captured.lock().unwrap().clone();
    let journal = rt.store.replay(&rt.store.journal_path(&created.task_id));
    let retry_evt = journal
        .iter()
        .find(|e| e.kind == "model.output_truncated_retry")
        .unwrap_or_else(|| {
            panic!(
                "expected model.output_truncated_retry audit event in journal; kinds={:?}; task.retry={:?}",
                journal.iter().map(|e| &e.kind).collect::<Vec<_>>(),
                journal.iter().filter(|e| e.kind == "task.retry").map(|e| &e.data).collect::<Vec<_>>()
            )
        });
    let configured_cap = retry_evt
        .data
        .get("configuredMaxTokens")
        .and_then(Value::as_u64)
        .expect("configuredMaxTokens present");
    let effective_cap = retry_evt
        .data
        .get("effectiveMaxTokens")
        .and_then(Value::as_u64)
        .expect("effectiveMaxTokens present");
    assert_eq!(configured_cap, 65_536);
    assert!(
        effective_cap < configured_cap,
        "expected fitted effectiveMaxTokens < configuredMaxTokens ({configured_cap}), got {effective_cap}"
    );
    if let Some(wire_cap) = reqs[1]
        .get("max_output_tokens")
        .or_else(|| reqs[1].get("max_tokens"))
        .and_then(Value::as_u64)
    {
        assert_eq!(wire_cap, effective_cap);
    }

    let has_recent_quote = journal.iter().any(|e| {
        e.kind == "checkpoint"
            && serde_json::to_string(&e.data)
                .unwrap_or_default()
                .contains("<recent-messages>")
    });
    assert!(
        has_recent_quote,
        "expected rotated checkpoint to include <recent-messages> quote"
    );

    srv.abort();
}
