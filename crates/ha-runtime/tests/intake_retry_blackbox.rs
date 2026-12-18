use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use serde_json::json;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

struct TestRoot(std::path::PathBuf);

impl Drop for TestRoot {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    let mut header_end = None;
    let mut content_len = 0usize;
    loop {
        let n = socket.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        bytes.extend_from_slice(&chunk[..n]);
        if header_end.is_none() {
            if let Some(pos) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                for line in String::from_utf8_lossy(&bytes[..pos]).lines() {
                    if let Some((name, value)) = line.split_once(':') {
                        if name.eq_ignore_ascii_case("content-length") {
                            content_len = value.trim().parse().ok()?;
                        }
                    }
                }
                header_end = Some(pos + 4);
            }
        }
        if header_end.is_some_and(|end| bytes.len() >= end + content_len) {
            return Some(bytes);
        }
    }
}

#[tokio::test]
async fn intake_retries_four_transient_provider_errors_then_creates_one_task() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-intake-retry-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&root.0).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let attempts = Arc::new(AtomicUsize::new(0));
    let server = tokio::spawn({
        let attempts = attempts.clone();
        async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let attempts = attempts.clone();
                tokio::spawn(async move {
                    if read_request(&mut socket).await.is_none() {
                        return;
                    }
                    let ordinal = attempts.fetch_add(1, Ordering::SeqCst);
                    let response = if ordinal < 4 {
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                    } else {
                        let text = "{\"kind\":\"dispatch\",\"title\":\"retry delivery\",\"directive\":\"retry delivery\",\"sessionTitle\":\"retry delivery\"}";
                        let body = json!({"id":"resp_intake_retry","object":"response","status":"completed","output":[{"type":"message","status":"completed","content":[{"type":"output_text","text":text}]}],"output_text":text,"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}});
                        let body = body.to_string();
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(), body
                        )
                    };
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        }
    });

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url),
        model: Some("gpt-intake-retry-test".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let workspace = rt.create_workspace_with_machine("intake-retry", root.0.to_str().unwrap(), None, None);
    let explicit = ha_types::default_explicit_agent_for_project(&workspace.projects[0].id);

    let result = rt
        .receive_chat_with_provider(
            "Please dispatch this task after a temporary provider failure.",
            Some(&explicit),
            None,
            Vec::new(),
            None,
            None,
        )
        .await
        .unwrap();

    server.abort();
    eprintln!("DBGINTAKE {}", serde_json::to_string(&result).unwrap_or_default());
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        5,
        "four transient errors must be followed by one successful provider call"
    );
    assert_eq!(result["decision"]["kind"].as_str(), Some("dispatch"));
    assert_eq!(
        rt.list_tasks_for_agent(Some(&explicit)).len(),
        1,
        "the successful intake response must enter one task exactly once"
    );
}

#[tokio::test]
async fn intake_uses_streaming_sse_and_parses_deltas() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-intake-sse-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&root.0).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let saw_stream_true = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server = tokio::spawn({
        let saw_stream_true = saw_stream_true.clone();
        async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let saw_stream_true = saw_stream_true.clone();
                tokio::spawn(async move {
                    let Some(raw) = read_request(&mut socket).await else {
                        return;
                    };
                    if let Some(pos) = raw.windows(4).position(|p| p == b"\r\n\r\n") {
                        let body_bytes = &raw[pos + 4..];
                        if let Ok(req_json) = serde_json::from_slice::<serde_json::Value>(body_bytes) {
                            if req_json.get("stream").and_then(|v| v.as_bool()) == Some(true) {
                                saw_stream_true.store(true, Ordering::SeqCst);
                            }
                        }
                    }
                    let chunk1 = format!(
                        "data: {}\n\n",
                        json!({"type": "response.output_text.delta", "delta": "{\"kind\":\"dispatch\",\"title\":\"sse intake\","})
                    );
                    let chunk2 = format!(
                        "data: {}\n\n",
                        json!({"type": "response.output_text.delta", "delta": "\"directive\":\"sse intake\",\"sessionTitle\":\"流式接入\"}"})
                    );
                    let done = "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":5,\"output_tokens\":10,\"total_tokens\":15}}}\n\n";
                    let sse = format!("{chunk1}{chunk2}{done}");
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sse.len(),
                        sse
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        }
    });

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url),
        model: Some("gpt-intake-sse-test".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let workspace = rt.create_workspace_with_machine("intake-sse", root.0.to_str().unwrap(), None, None);
    let explicit = ha_types::default_explicit_agent_for_project(&workspace.projects[0].id);

    let result = rt
        .receive_chat_with_provider(
            "Please route this streaming intake request.",
            Some(&explicit),
            None,
            Vec::new(),
            None,
            None,
        )
        .await
        .unwrap();

    server.abort();
    assert!(
        saw_stream_true.load(Ordering::SeqCst),
        "intake request must set stream=true on the wire"
    );
    assert_eq!(result["decision"]["kind"].as_str(), Some("dispatch"));
    assert_eq!(rt.list_tasks_for_agent(Some(&explicit)).len(), 1);
}

#[tokio::test]
async fn intake_fails_over_to_backup_provider_after_repeated_first_response_timeouts() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-intake-failover-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&root.0).unwrap();

    let stall_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stall_url = format!("http://{}", stall_listener.local_addr().unwrap());
    let stall_calls = Arc::new(AtomicUsize::new(0));
    let stall_server = tokio::spawn({
        let stall_calls = stall_calls.clone();
        async move {
            loop {
                let Ok((mut socket, _)) = stall_listener.accept().await else {
                    break;
                };
                let stall_calls = stall_calls.clone();
                tokio::spawn(async move {
                    if read_request(&mut socket).await.is_none() {
                        return;
                    }
                    stall_calls.fetch_add(1, Ordering::SeqCst);
                    // Hold open past primary first_response_timeout_ms (150ms) and progressive margin.
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                });
            }
        }
    });

    let backup_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let backup_url = format!("http://{}", backup_listener.local_addr().unwrap());
    let backup_calls = Arc::new(AtomicUsize::new(0));
    let backup_server = tokio::spawn({
        let backup_calls = backup_calls.clone();
        async move {
            loop {
                let Ok((mut socket, _)) = backup_listener.accept().await else {
                    break;
                };
                let backup_calls = backup_calls.clone();
                tokio::spawn(async move {
                    if read_request(&mut socket).await.is_none() {
                        return;
                    }
                    backup_calls.fetch_add(1, Ordering::SeqCst);
                    let text = "{\"kind\":\"dispatch\",\"title\":\"backup handled\",\"directive\":\"backup handled\",\"sessionTitle\":\"备用线接管\"}";
                    let chunk = format!(
                        "data: {}\n\n",
                        json!({"type": "response.output_text.delta", "delta": text})
                    );
                    let done = "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":4,\"output_tokens\":8,\"total_tokens\":12}}}\n\n";
                    let sse = format!("{chunk}{done}");
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sse.len(),
                        sse
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        }
    });

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("rcc".into()),
        model: Some("primary-m".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let primary_entry: ha_config::ProviderPoolEntry = serde_json::from_value(json!({
        "id": "primary-stall",
        "kind": "http",
        "enabled": true,
        "protocol": "responses",
        "baseUrl": stall_url,
        "apiKey": "test-key",
        "model": "primary-m",
        "firstResponseTimeoutMs": 150
    }))
    .unwrap();
    let backup_entry: ha_config::ProviderPoolEntry = serde_json::from_value(json!({
        "id": "backup-ok",
        "kind": "http",
        "enabled": true,
        "protocol": "responses",
        "baseUrl": backup_url,
        "apiKey": "test-key",
        "model": "backup-m",
        "firstResponseTimeoutMs": 5000
    }))
    .unwrap();
    rt.upsert_provider_pool_entry(primary_entry).unwrap();
    rt.upsert_provider_pool_entry(backup_entry).unwrap();
    let mut subagent_defaults = std::collections::BTreeMap::new();
    subagent_defaults.insert(
        "explicit".to_string(),
        ha_config::SubagentDefaultConfig {
            provider: Some("primary-stall".into()),
            model: Some("primary-m".into()),
            fallback_provider: Some("backup-ok".into()),
            fallback_model: Some("backup-m".into()),
            ..Default::default()
        },
    );
    rt.update_provider_defaults(
        Some("primary-stall".into()),
        Some("primary-m".into()),
        subagent_defaults,
    )
    .unwrap();

    let workspace = rt.create_workspace_with_machine("intake-failover", root.0.to_str().unwrap(), None, None);
    let explicit = ha_types::default_explicit_agent_for_project(&workspace.projects[0].id);

    let result = rt
        .receive_chat_with_provider(
            "Trigger failover after primary first-response timeout.",
            Some(&explicit),
            None,
            Vec::new(),
            None,
            None,
        )
        .await
        .unwrap();

    stall_server.abort();
    backup_server.abort();
    assert!(
        stall_calls.load(Ordering::SeqCst) >= 3,
        "primary should be retried before threshold failover"
    );
    assert_eq!(
        backup_calls.load(Ordering::SeqCst),
        1,
        "intake must automatically fail over to healthy backup provider"
    );
    assert_eq!(result["decision"]["kind"].as_str(), Some("dispatch"));
    assert_eq!(rt.list_tasks_for_agent(Some(&explicit)).len(), 1);
}
