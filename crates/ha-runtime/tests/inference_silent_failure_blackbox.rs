use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{TaskStage, TaskStatus};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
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
        drop(std::fs::remove_dir_all(&self.0));
    }
}

fn responses_empty_sse(resp_id: &str) -> String {
    format!(
        "event: response.completed\ndata: {}\n\n",
        json!({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "status": "completed",
                "output": [],
                "usage": { "input_tokens": 120, "output_tokens": 0, "total_tokens": 120 }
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
                "usage": { "input_tokens": 40, "output_tokens": 12, "total_tokens": 52 }
            }
        })
    )
}

async fn spawn_mock_sse_server(
    handler: impl Fn(usize, &Value) -> String + Send + Sync + 'static,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seq = Arc::new(AtomicUsize::new(0));
    let handler = Arc::new(handler);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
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
                let body_bytes = &buf[hend..(hend + content_len).min(buf.len())];
                let body: Value =
                    serde_json::from_slice(body_bytes).unwrap_or_else(|_| json!({}));
                let idx = seq.fetch_add(1, Ordering::SeqCst);
                let sse = (handler)(idx, &body);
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

    (format!("http://{addr}"), handle)
}

async fn wait_for_settled(rt: &Arc<KernelRuntime>, task_id: &str) -> ha_types::TaskSnapshot {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let snap = rt.get_task(task_id).expect("task exists").snapshot;
        if matches!(
            snap.status,
            TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Stopped | TaskStatus::Waiting
        ) || snap.stage == Some(TaskStage::Closed)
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
async fn blackbox_empty_inference_output_marks_usage_ledger_failed() {
    let tmp = TempDirGuard::new("ha-empty-usage-bb");
    let ws_dir = tmp.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let (base_url, srv) = spawn_mock_sse_server(move |_idx, req| {
        if !req.to_string().contains("EMPTY-USAGE-BB-GOAL") {
            return responses_tool_sse(
                "other-end",
                "turn.end",
                json!({ "outcome": "succeeded", "summary": "idle", "userSummary": "Idle." }),
                "resp-other",
            );
        }
        match calls.fetch_add(1, Ordering::SeqCst) {
            0 => responses_empty_sse("resp-empty-1"),
            _ => responses_tool_sse(
                "end-after-retry",
                "turn.end",
                json!({ "outcome": "succeeded", "summary": "recovered after empty response", "userSummary": "Recovered after empty response." }),
                "resp-end-2",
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

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Empty Response Usage Ledger".into(),
                directive: "EMPTY-USAGE-BB-GOAL".into(),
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
    let tid = created.snapshot.task_id;
    let settled = wait_for_settled(&rt, &tid).await;
    assert_eq!(settled.status, TaskStatus::Succeeded);

    let ledger_raw = std::fs::read_to_string(rt.usage_ledger_path()).expect("usage ledger written");
    let task_records: Vec<Value> = ledger_raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).expect("valid ledger jsonl"))
        .filter(|v| v.get("taskId").and_then(Value::as_str) == Some(tid.as_str()))
        .collect();

    assert!(
        task_records.len() >= 2,
        "expected at least 2 inference usage records (empty + retry), got: {task_records:?}"
    );
    let empty_rec = task_records
        .iter()
        .find(|v| v.get("inputTokens").and_then(Value::as_u64) == Some(120))
        .expect("empty attempt usage record present");
    assert_eq!(
        empty_rec.get("ok").and_then(Value::as_bool),
        Some(false),
        "empty upstream inference response must be recorded with ok=false: {empty_rec}"
    );
    assert_eq!(
        empty_rec.get("errorCode").and_then(Value::as_str),
        Some("UPSTREAM_EMPTY_RESPONSE"),
        "empty upstream inference response must record errorCode=UPSTREAM_EMPTY_RESPONSE: {empty_rec}"
    );

    srv.abort();
}
