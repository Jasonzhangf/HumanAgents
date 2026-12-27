//! HTTP blackbox tests for multi-path connection routing endpoints and live proxy headers.

use axum::{routing::get, Json, Router};
use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::cluster_op::{ClusterEnvelope, ClusterEnvelopeKind, ClusterNodeRole, CLUSTER_PROTOCOL_VERSION};
use ha_runtime::KernelRuntime;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

async fn spawn_mock_peer(label: &'static str) -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new().route(
        "/api/health",
        get(move || async move { Json(json!({ "ok": true, "peer": label })) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            eprintln!("mock peer stopped: {err}");
        }
    });
    (format!("http://{addr}"), handle)
}

async fn spawn_test_server() -> (String, Arc<KernelRuntime>, PathBuf, tokio::task::JoinHandle<()>) {
    let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir().join("humanagent")
    };
    std::fs::create_dir_all(&base).unwrap();
    let dir = base.join(format!("ha-conn-http-{}", uuid::Uuid::new_v4().simple()));
    let ui_dir = dir.join("ui");
    std::fs::create_dir_all(&ui_dir).unwrap();
    std::fs::write(ui_dir.join("index.html"), "<!doctype html>").unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let app = ha_server::build_router_with_options(
        Arc::clone(&rt),
        Some(ui_dir),
        Arc::new(ha_server::auth::AllowAllPolicy),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            eprintln!("mock peer stopped: {err}");
        }
    });
    (format!("http://{addr}"), rt, dir, handle)
}

#[tokio::test]
async fn connection_route_http_api_and_proxy_transport_headers() {
    let (base, rt, dir, srv) = spawn_test_server().await;
    let (lan_url, lan_srv) = spawn_mock_peer("lan").await;
    let (ts_url, ts_srv) = spawn_mock_peer("tailscale").await;

    rt.receive_cluster_envelope(ClusterEnvelope {
        protocol: CLUSTER_PROTOCOL_VERSION.into(),
        message_id: "m-http-peer".into(),
        idempotency_key: "k-http-peer".into(),
        kind: ClusterEnvelopeKind::NodeOnline,
        from_node_id: "peer-http".into(),
        to_node_id: None,
        account_id: None,
        lease_epoch: 1,
        sync_version: 1,
        sent_at_ms: 1_000,
        role: Some(ClusterNodeRole::NodeMaster),
        os: Some("linux".into()),
        arch: Some("aarch64".into()),
        endpoint_url: None,
        lan_endpoint: Some(lan_url.clone()),
        tailscale_endpoint: Some(ts_url.clone()),
        udp_candidates: vec![],
        daemon_version: Some("0.1.0".into()),
        live_tasks: 0,
        waiting_tasks: 0,
        open_tickets: 0,
        projects: vec![],
        system_metrics: None,
        power_mode: None,
        throttle: None,
        capability_manifest: None,
        registry_version: 0,
        node_overrides: std::collections::BTreeMap::new(),
        manual_nodes: std::collections::BTreeMap::new(),
        storage_routing: None,
        observer_node_id: None,
    })
    .unwrap();

    let client = reqwest::Client::new();

    // 1. GET /api/query/connection_route/status returns auto mode & new ZTerm-aligned priority.
    let status: Value = client
        .get(format!("{base}/api/query/connection_route/status"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["ok"], true);
    assert_eq!(status["policy"]["defaultMode"], "auto");
    let prio = status["policy"]["defaultPriority"].as_array().unwrap();
    let prio_wire: Vec<&str> = prio.iter().filter_map(Value::as_str).collect();
    assert_eq!(prio_wire, vec!["udp_punch", "tailscale", "relay", "lan"]);

    // 2. GET /api/nodes/peer-http/proxy/api/health prefers Tailscale before LAN in auto mode.
    let proxied = client
        .get(format!("{base}/api/nodes/peer-http/proxy/api/health"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(proxied.headers().get("x-ha-proxy-transport").unwrap(), "tailscale");
    assert_eq!(proxied.headers().get("x-ha-proxy-route-mode").unwrap(), "auto");

    // 3. POST /api/op/connection_route/global pins peer-http manually to tailscale.
    let update: Value = client
        .post(format!("{base}/api/op/connection_route/global"))
        .json(&json!({
            "op": "update_policy",
            "nodeId": "peer-http",
            "nodeOverride": {
                "mode": "manual",
                "pinnedTransport": "tailscale",
                "allowFallback": false
            }
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(update["ok"], true);

    // 4. Proxied request now strictly routes over Tailscale in manual mode.
    let proxied_ts = client
        .get(format!("{base}/api/nodes/peer-http/proxy/api/health"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(proxied_ts.headers().get("x-ha-proxy-transport").unwrap(), "tailscale");
    assert_eq!(proxied_ts.headers().get("x-ha-proxy-route-mode").unwrap(), "manual");

    // 5. Probe endpoint succeeds and returns measured RTTs.
    let probe: Value = client
        .post(format!("{base}/api/op/connection_route/peer-http"))
        .json(&json!({ "op": "probe", "includeUdpPunch": false }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(probe["ok"], true);
    assert_eq!(probe["plan"]["effectiveMode"], "manual");

    // 6. GET /api/nodes exposes lanUrl, tailscaleUrl, and routeSummary.
    let nodes: Value = client
        .get(format!("{base}/api/nodes"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let peer_row = nodes["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["nodeId"] == "peer-http")
        .expect("peer-http present in /api/nodes");
    assert_eq!(peer_row["lanUrl"], lan_url);
    assert_eq!(peer_row["tailscaleUrl"], ts_url);
    assert_eq!(peer_row["routeSummary"]["mode"], "manual");
    assert_eq!(peer_row["routeSummary"]["pinnedTransport"], "tailscale");

    lan_srv.abort();
    ts_srv.abort();
    srv.abort();
    if let Err(err) = std::fs::remove_dir_all(&dir) {
        eprintln!("test cleanup skipped: {err}");
    }
}


#[tokio::test]
async fn connection_route_auto_falls_back_when_preferred_route_is_dead() {
    let (base, rt, dir, srv) = spawn_test_server().await;
    let (lan_url, lan_srv) = spawn_mock_peer("lan-fallback").await;

    rt.receive_cluster_envelope(ClusterEnvelope {
        protocol: CLUSTER_PROTOCOL_VERSION.into(),
        message_id: "m-http-fallback".into(),
        idempotency_key: "k-http-fallback".into(),
        kind: ClusterEnvelopeKind::NodeOnline,
        from_node_id: "peer-fallback".into(),
        to_node_id: None,
        account_id: None,
        lease_epoch: 1,
        sync_version: 1,
        sent_at_ms: 1_100,
        role: Some(ClusterNodeRole::NodeMaster),
        os: Some("linux".into()),
        arch: Some("aarch64".into()),
        endpoint_url: None,
        lan_endpoint: Some(lan_url.clone()),
        // Dead local port: the preferred Tailscale route is blackholed.
        tailscale_endpoint: Some("http://127.0.0.1:1".into()),
        udp_candidates: vec![],
        daemon_version: Some("0.1.0".into()),
        live_tasks: 0,
        waiting_tasks: 0,
        open_tickets: 0,
        projects: vec![],
        system_metrics: None,
        power_mode: None,
        throttle: None,
        capability_manifest: None,
        registry_version: 0,
        node_overrides: std::collections::BTreeMap::new(),
        manual_nodes: std::collections::BTreeMap::new(),
        storage_routing: None,
        observer_node_id: None,
    })
    .unwrap();

    let client = reqwest::Client::new();
    let proxied = client
        .get(format!("{base}/api/nodes/peer-fallback/proxy/api/health"))
        .send()
        .await
        .unwrap();
    assert!(proxied.status().is_success(), "fallback must keep request available");
    assert_eq!(proxied.headers().get("x-ha-proxy-transport").unwrap(), "lan");
    let body: Value = proxied.json().await.unwrap();
    assert_eq!(body["peer"], "lan-fallback");

    let status: Value = client
        .get(format!("{base}/api/query/connection_route/status?nodeFilter=peer-fallback"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let selected = status["nodes"][0]["selected"]["kind"].as_str().unwrap_or("");
    assert_eq!(selected, "lan");

    lan_srv.abort();
    srv.abort();
    if let Err(err) = std::fs::remove_dir_all(&dir) {
        eprintln!("test cleanup skipped: {err}");
    }
}


#[tokio::test]
async fn sse_proxy_keeps_downstream_connection_alive_across_upstream_reconnect() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (base, rt, dir, srv) = spawn_test_server().await;
    let conn_count = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&conn_count);
    let app = Router::new().route(
        "/api/events",
        get(move || {
            let counter = Arc::clone(&counter);
            async move {
                let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
                let body = format!("event: update\ndata: {{\"n\":{n}}}\n\n");
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    body,
                )
            }
        }),
    );
    let peer_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer_addr = peer_listener.local_addr().unwrap();
    let peer_srv = tokio::spawn(async move {
        if let Err(err) = axum::serve(peer_listener, app).await {
            eprintln!("mock peer stopped: {err}");
        }
    });
    let peer_url = format!("http://{peer_addr}");

    rt.receive_cluster_envelope(ClusterEnvelope {
        protocol: CLUSTER_PROTOCOL_VERSION.into(),
        message_id: "m-http-sse".into(),
        idempotency_key: "k-http-sse".into(),
        kind: ClusterEnvelopeKind::NodeOnline,
        from_node_id: "peer-sse".into(),
        to_node_id: None,
        account_id: None,
        lease_epoch: 1,
        sync_version: 1,
        sent_at_ms: 1_200,
        role: Some(ClusterNodeRole::NodeMaster),
        os: Some("linux".into()),
        arch: Some("aarch64".into()),
        endpoint_url: None,
        lan_endpoint: Some(peer_url),
        tailscale_endpoint: None,
        udp_candidates: vec![],
        daemon_version: Some("0.1.0".into()),
        live_tasks: 0,
        waiting_tasks: 0,
        open_tickets: 0,
        projects: vec![],
        system_metrics: None,
        power_mode: None,
        throttle: None,
        capability_manifest: None,
        registry_version: 0,
        node_overrides: std::collections::BTreeMap::new(),
        manual_nodes: std::collections::BTreeMap::new(),
        storage_routing: None,
        observer_node_id: None,
    })
    .unwrap();

    let resp = reqwest::Client::new()
        .get(format!("{base}/api/nodes/peer-sse/proxy/api/events?sinceSeq=0"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers().get("x-ha-proxy-transport").unwrap(), "multipath");
    let mut stream = resp.bytes_stream();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(8);
    let mut seen = String::new();
    while !(seen.contains("\"n\":1") && seen.contains("\"n\":2")) {
        let next = tokio::time::timeout_at(deadline, futures_util::StreamExt::next(&mut stream))
            .await
            .expect("downstream SSE must remain open across upstream reconnects")
            .expect("stream item")
            .expect("chunk");
        seen.push_str(&String::from_utf8_lossy(&next));
    }
    assert!(conn_count.load(Ordering::SeqCst) >= 2);

    drop(stream);
    peer_srv.abort();
    srv.abort();
    if let Err(err) = std::fs::remove_dir_all(&dir) {
        eprintln!("test cleanup skipped: {err}");
    }
}
