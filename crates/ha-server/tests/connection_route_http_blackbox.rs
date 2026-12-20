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
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), handle)
}

async fn spawn_test_server() -> (String, Arc<KernelRuntime>, PathBuf, tokio::task::JoinHandle<()>) {
    let base = PathBuf::from("/Volumes/extension/tmp/humanagent");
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
        let _ = axum::serve(listener, app).await;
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
        role: Some(ClusterNodeRole::LocalPresident),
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
    })
    .unwrap();

    let client = reqwest::Client::new();

    // 1. GET /api/query/connection_route/status returns auto mode & LAN selected.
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

    // 2. GET /api/nodes/peer-http/proxy/api/health uses LAN in auto mode.
    let proxied = client
        .get(format!("{base}/api/nodes/peer-http/proxy/api/health"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(proxied.headers().get("x-ha-proxy-transport").unwrap(), "lan");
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
    let _ = std::fs::remove_dir_all(&dir);
}
