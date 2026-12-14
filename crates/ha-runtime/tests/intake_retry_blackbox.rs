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
    let workspace = rt.create_workspace("intake-retry", root.0.to_str().unwrap());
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
