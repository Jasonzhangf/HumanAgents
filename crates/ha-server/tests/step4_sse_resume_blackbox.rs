use futures_util::StreamExt;
use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

struct TestRoot(std::path::PathBuf);
impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn read_until_caught_up(
    client: &reqwest::Client,
    url: &str,
    header_last_event_id: Option<u64>,
) -> String {
    let mut req = client.get(url);
    if let Some(id) = header_last_event_id {
        req = req.header("Last-Event-ID", id.to_string());
    }
    let resp = req.send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert!(resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/event-stream")));
    let mut stream = resp.bytes_stream();
    let mut collected = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        let next = tokio::time::timeout(Duration::from_millis(300), stream.next()).await;
        match next {
            Ok(Some(Ok(chunk))) => {
                collected.push_str(&String::from_utf8_lossy(&chunk));
                if collected.contains("stream.caught_up") {
                    return collected;
                }
            }
            Ok(Some(Err(err))) => panic!("sse chunk error: {err}"),
            Ok(None) => break,
            Err(_) => {}
        }
    }
    collected
}

#[tokio::test]
async fn api_events_resume_by_since_seq_and_last_event_id() {
    let root = TestRoot(std::env::temp_dir().join(format!(
        "ha-step4-sse-http-{}",
        uuid::Uuid::new_v4().simple()
    )));
    std::fs::create_dir_all(&root.0).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        model: Some("fixture".into()),
        ..Default::default()
    }));
    let rt = Arc::new(KernelRuntime::new(cfg, true));
    rt.broadcast_update_typed(
        "task.updated",
        ha_types::EventScope::from_project_agent(Some("p1"), Some("p1:explicit")),
        &json!({"taskId": "t1", "marker": "first"}),
    );
    let first_seq = rt.sse_latest_seq();
    rt.broadcast_update_typed(
        "task.updated",
        ha_types::EventScope::from_project_agent(Some("p1"), Some("p1:explicit")),
        &json!({"taskId": "t2", "marker": "second"}),
    );
    let latest_seq = rt.sse_latest_seq();
    assert_eq!(latest_seq, first_seq + 1);

    let app = ha_server::build_router_with_options(
        Arc::clone(&rt),
        None,
        Arc::new(ha_server::auth::AllowAllPolicy),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            eprintln!("sse restart test server error: {err}");
        }
    });
    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    let by_query = read_until_caught_up(
        &client,
        &format!("{base}/api/events?sinceSeq={first_seq}"),
        None,
    )
    .await;
    assert!(by_query.contains("id: 2"), "replay frame must carry id: {by_query}");
    assert!(by_query.contains("\"marker\":\"second\""), "missing replay payload: {by_query}");
    assert!(by_query.contains("\"kind\":\"stream.caught_up\""));
    assert!(by_query.contains(&format!("\"seq\":{latest_seq}")));

    let by_header = read_until_caught_up(&client, &format!("{base}/api/events"), Some(first_seq)).await;
    assert!(by_header.contains("\"marker\":\"second\""));
    assert!(by_header.contains("\"kind\":\"stream.caught_up\""));

    let tasks: Value = client
        .get(format!("{base}/api/tasks"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(tasks["tasks"].is_array());
    assert!(tasks["tasksVersion"].is_u64());

    server.abort();
}

#[tokio::test]
async fn api_events_resyncs_when_client_lags_past_replay_ring() {
    let root = TestRoot(std::env::temp_dir().join(format!(
        "ha-step4-sse-gap-{}",
        uuid::Uuid::new_v4().simple()
    )));
    std::fs::create_dir_all(&root.0).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        model: Some("fixture".into()),
        ..Default::default()
    }));
    let rt = Arc::new(KernelRuntime::new(cfg, true));
    // Advance past the 2048-frame replay ring so the next request reports a gap.
    for i in 0..(ha_types::SSE_REPLAY_RING_CAPACITY + 4) {
        rt.broadcast_update("task.updated", json!({"taskId": format!("t-{i}")}));
    }
    let app = ha_server::build_router_with_options(
        Arc::clone(&rt),
        None,
        Arc::new(ha_server::auth::AllowAllPolicy),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            eprintln!("sse restart test server error: {err}");
        }
    });
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let resp = client
        .get(format!("http://{addr}/api/events?sinceSeq=1"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let mut stream = resp.bytes_stream();
    let mut collected = String::new();
    for _ in 0..10 {
        if let Ok(Some(Ok(chunk))) = tokio::time::timeout(Duration::from_secs(2), stream.next()).await {
            collected.push_str(&String::from_utf8_lossy(&chunk));
            if collected.contains("\"resync\":true") {
                break;
            }
        }
    }
    assert!(collected.contains("event: snapshot"), "gap must emit snapshot: {collected}");
    assert!(collected.contains("\"resync\":true"), "gap snapshot must request resync: {collected}");
    assert!(!collected.contains("stream.caught_up"), "gap must not claim caught_up: {collected}");
    server.abort();
}

#[tokio::test]
async fn api_events_resyncs_on_seq_regression_and_boot_id_mismatch() {
    let root = TestRoot(std::env::temp_dir().join(format!(
        "ha-step4-sse-restart-{}",
        uuid::Uuid::new_v4().simple()
    )));
    std::fs::create_dir_all(&root.0).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        model: Some("fixture".into()),
        ..Default::default()
    }));
    let rt = Arc::new(KernelRuntime::new(cfg, true));
    let expected_boot = rt.boot_id().to_string();
    let app = ha_server::build_router_with_options(
        Arc::clone(&rt),
        None,
        Arc::new(ha_server::auth::AllowAllPolicy),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            eprintln!("sse restart test server error: {err}");
        }
    });
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();

    for path in [
        "/api/events?sinceSeq=999",
        "/api/events?sinceSeq=0&bootId=stale-boot",
    ] {
        let resp = client
            .get(format!("http://{addr}{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let mut stream = resp.bytes_stream();
        let mut collected = String::new();
        for _ in 0..10 {
            if let Ok(Some(Ok(chunk))) =
                tokio::time::timeout(Duration::from_secs(2), stream.next()).await
            {
                collected.push_str(&String::from_utf8_lossy(&chunk));
                if collected.contains("\"resync\":true") {
                    break;
                }
            }
        }
        assert!(collected.contains("event: snapshot"), "{path}: {collected}");
        assert!(collected.contains("\"resync\":true"), "{path}: {collected}");
        assert!(
            collected.contains(&format!("\"bootId\":\"{expected_boot}\"")),
            "{path}: missing bootId {expected_boot}: {collected}"
        );
        assert!(
            !collected.contains("stream.caught_up"),
            "{path}: must not claim caught_up: {collected}"
        );
    }

    server.abort();
}
