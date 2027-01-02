//! Multi-node cluster registry, background health probing, and node HTTP proxy.
//! Preserves all `cluster-state.json` peer fields and guards against proxy loops.

use crate::runtime::MiniRuntime;
use crate::util::{log_warn, now_ms, now_rfc3339};
use axum::body::{to_bytes, Body};
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use mini_config::ClusterStatusRecord;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::task::JoinHandle;
use tokio::time::{interval, Duration};

const MAX_PROXY_HOPS: u32 = 2;
const MAX_PROXY_BODY_BYTES: usize = 16 * 1024 * 1024;
const PROBE_TIMEOUT_SECS: u64 = 3;
const PROXY_TIMEOUT_SECS: u64 = 15;
const CLUSTER_POLL_INTERVAL_SECS: u64 = 30;

pub(crate) fn extract_peer_id(peer: &Value) -> Option<&str> {
    peer.get("nodeId")
        .or_else(|| peer.get("id"))
        .or_else(|| peer.get("node_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Ordered deduplicated candidate URLs: `endpointUrl` -> `tailscaleEndpoint` -> `lanEndpoint`.
pub fn peer_candidate_urls(peer: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for key in ["endpointUrl", "tailscaleEndpoint", "lanEndpoint", "endpoint"] {
        if let Some(raw) = peer.get(key).and_then(Value::as_str) {
            let trimmed = raw.trim().trim_end_matches('/');
            if !trimmed.is_empty() && !out.iter().any(|u| u == trimmed) {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

fn load_cluster_enriched(rt: &MiniRuntime) -> ClusterStatusRecord {
    let mut rec = rt.store.load_cluster_state().unwrap_or_default();
    if rec.local_node_id.is_empty() {
        rec.local_node_id = rt.node_id.clone();
    }
    if rec.role.is_empty() {
        rec.role = rt.role.clone();
    }
    rec.extra
        .entry("syncVersion".to_string())
        .or_insert_with(|| json!(1));
    rec
}

fn mode_label(rec: &ClusterStatusRecord) -> &'static str {
    if rec.peers.is_empty() {
        "standalone"
    } else {
        "cluster"
    }
}

/// `GET /api/cluster/status`
pub async fn get_cluster_status(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    let rec = load_cluster_enriched(&rt);
    let sync_version = rec
        .extra
        .get("syncVersion")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    Json(json!({
        "ok": true,
        "mode": mode_label(&rec),
        "localNodeId": rec.local_node_id,
        "role": rec.role,
        "leaseEpoch": rec.lease_epoch,
        "activeCeoNodeId": rec.active_ceo_node_id.clone().unwrap_or_else(|| rec.local_node_id.clone()),
        "syncVersion": sync_version,
        "peers": rec.peers,
        "cluster": rec,
    }))
}

pub(crate) fn bump_sync_version(rec: &mut ClusterStatusRecord) {
    let cur = rec
        .extra
        .get("syncVersion")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    rec.extra
        .insert("syncVersion".to_string(), json!(cur.saturating_add(1)));
    rec.updated_at = Some(now_rfc3339());
}

/// `POST /api/op/cluster/{id}`
pub async fn post_cluster_op(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let raw_op = body.get("op").and_then(Value::as_str).unwrap_or(&id).trim();
    let op = raw_op.strip_prefix("cluster.").unwrap_or(raw_op);
    let mut rec = load_cluster_enriched(&rt);

    let op_kind = appsdk_table_engine::find_rule(crate::g15_tables::CLUSTER_OP_TABLE, |r| {
        r.op == op
    })
    .ok()
    .flatten()
    .map(|r| r.kind);
    match op_kind {
        Some(crate::g15_tables::ClusterOpKind::Register) => {
            let mut peer = body
                .get("peer")
                .cloned()
                .unwrap_or_else(|| body.clone());
            let Some(obj) = peer.as_object_mut() else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": "peer payload must be an object" })),
                );
            };
            obj.remove("op");
            let peer_id = obj
                .get("nodeId")
                .or_else(|| obj.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| id.clone());
            if peer_id.trim().is_empty() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": "missing peer nodeId" })),
                );
            }
            obj.entry("nodeId".to_string()).or_insert_with(|| json!(peer_id));
            if let Some(existing) = rec
                .peers
                .iter_mut()
                .find(|p| extract_peer_id(p) == Some(peer_id.as_str()))
            {
                if let Some(dst) = existing.as_object_mut() {
                    for (k, v) in obj.iter() {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            } else {
                rec.peers.push(peer);
            }
            bump_sync_version(&mut rec);
        }
        Some(crate::g15_tables::ClusterOpKind::Remove) => {
            let target = body
                .get("nodeId")
                .and_then(Value::as_str)
                .unwrap_or(&id);
            let before = rec.peers.len();
            rec.peers.retain(|p| extract_peer_id(p) != Some(target));
            if rec.peers.len() == before {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({ "ok": false, "error": "PEER_NOT_FOUND", "nodeId": target })),
                );
            }
            bump_sync_version(&mut rec);
        }
        Some(crate::g15_tables::ClusterOpKind::SetRole) => {
            let Some(new_role) = body.get("role").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": "missing `role`" })),
                );
            };
            rec.role = new_role.to_string();
            rec.lease_epoch = rec.lease_epoch.saturating_add(1);
            bump_sync_version(&mut rec);
        }
        Some(crate::g15_tables::ClusterOpKind::SetCeo) => {
            let ceo = body
                .get("targetNodeId")
                .or_else(|| body.get("activeCeoNodeId"))
                .or_else(|| body.get("nodeId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id);
            rec.active_ceo_node_id = Some(ceo.to_string());
            rec.lease_epoch = rec.lease_epoch.saturating_add(1);
            bump_sync_version(&mut rec);
        }
        Some(crate::g15_tables::ClusterOpKind::Poll) => {
            let summary = probe_all_peers(&rt).await;
            return (StatusCode::OK, Json(summary));
        }
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": format!("unsupported cluster op `{op}`") })),
            );
        }
    }

    if let Err(err) = rt.store.save_cluster_state(&rec) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err.to_string() })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "op": op, "cluster": rec })),
    )
}

/// Probe every registered peer's `/api/health` across candidate URLs and persist deltas.
pub async fn probe_all_peers(rt: &MiniRuntime) -> Value {
    let mut rec = load_cluster_enriched(rt);
    if rec.peers.is_empty() {
        return json!({ "ok": true, "probed": 0, "healthy": 0, "peers": [] });
    }
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(PROBE_TIMEOUT_SECS))
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            log_warn("build cluster probe http client", err);
            return json!({ "ok": false, "error": "HTTP_CLIENT_INIT_FAILED" });
        }
    };
    let mut changed = false;
    let mut healthy_count = 0usize;
    let total = rec.peers.len();
    for peer in &mut rec.peers {
        let candidates = peer_candidate_urls(peer);
        let mut reachable = false;
        let mut latency_ms: Option<u64> = None;
        let mut daemon_ver: Option<String> = None;
        let mut endpoint_used: Option<String> = None;
        for base in candidates {
            let start = now_ms();
            let url = format!("{base}/api/health");
            if let Ok(resp) = client.get(&url).send().await {
                if resp.status().is_success() {
                    reachable = true;
                    latency_ms = Some(now_ms().saturating_sub(start));
                    endpoint_used = Some(base);
                    if let Ok(val) = resp.json::<Value>().await {
                        daemon_ver = val
                            .get("version")
                            .or_else(|| val.get("daemonVersion"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned);
                    }
                    break;
                }
            }
        }
        if let Some(obj) = peer.as_object_mut() {
            let now_ts = now_ms();
            let prev_healthy = obj.get("healthy").and_then(Value::as_bool);
            let prev_online = obj.get("online").and_then(Value::as_bool);
            let prev_last_seen_ms = obj.get("lastSeenMs").and_then(Value::as_u64).unwrap_or(0);
            if prev_healthy != Some(reachable)
                || prev_online != Some(reachable)
                || (reachable && now_ts.saturating_sub(prev_last_seen_ms) >= 60_000)
            {
                changed = true;
            }
            obj.insert("healthy".to_string(), json!(reachable));
            obj.insert("online".to_string(), json!(reachable));
            if reachable {
                healthy_count += 1;
                obj.insert("lastSeenMs".to_string(), json!(now_ts));
                obj.insert("lastSeenAt".to_string(), json!(now_rfc3339()));
                if let Some(lat) = latency_ms {
                    obj.insert("lastLatencyMs".to_string(), json!(lat));
                }
                if let Some(ver) = daemon_ver {
                    obj.insert("daemonVersion".to_string(), json!(ver));
                }
                if let Some(ep) = endpoint_used {
                    obj.insert("activeEndpoint".to_string(), json!(ep));
                }
            }
        }
    }
    if changed {
        bump_sync_version(&mut rec);
        if let Err(err) = rt.store.save_cluster_state(&rec) {
            log_warn("save cluster-state after peer probe", err);
        }
    }
    json!({ "ok": true, "probed": total, "healthy": healthy_count, "peers": rec.peers })
}

/// Spawn periodic peer health probe task (disabled when `HA_DISABLE_CLUSTER_POLL=1`).
pub fn spawn_cluster_poll(rt: Arc<MiniRuntime>) -> Option<JoinHandle<()>> {
    if std::env::var("HA_DISABLE_CLUSTER_POLL").as_deref() == Ok("1") {
        return None;
    }
    Some(tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let _initial = probe_all_peers(&rt).await;
        let mut ticker = interval(Duration::from_secs(CLUSTER_POLL_INTERVAL_SECS));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let _summary = probe_all_peers(&rt).await;
        }
    }))
}

fn check_proxy_loop(headers: &HeaderMap, local_node_id: &str) -> Option<u32> {
    let hop = headers
        .get("x-ha-proxy-hop")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    if hop >= MAX_PROXY_HOPS {
        return None;
    }
    if let Some(origin) = headers
        .get("x-ha-proxy-origin")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
    {
        if !origin.is_empty() && origin == local_node_id {
            return None;
        }
    }
    Some(hop)
}

async fn forward_proxy_request(
    rt: Arc<MiniRuntime>,
    node_id: String,
    rest: String,
    req: Request<Body>,
) -> Response {
    let headers = req.headers().clone();
    let Some(hop) = check_proxy_loop(&headers, &rt.node_id) else {
        return (
            StatusCode::LOOP_DETECTED,
            Json(json!({ "ok": false, "error": "PROXY_LOOP_DETECTED", "nodeId": node_id })),
        )
            .into_response();
    };

    let rec = load_cluster_enriched(&rt);
    let Some(peer) = rec
        .peers
        .iter()
        .find(|p| extract_peer_id(p) == Some(node_id.as_str()))
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "NODE_NOT_FOUND", "nodeId": node_id })),
        )
            .into_response();
    };

    let candidates = peer_candidate_urls(peer);
    if candidates.is_empty() {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": "NODE_NO_ENDPOINT", "nodeId": node_id })),
        )
            .into_response();
    }

    let method = req.method().clone();
    let query = req
        .uri()
        .query()
        .map(|q| format!("?{q}"))
        .unwrap_or_default();
    let trimmed_rest = rest.trim_start_matches('/');
    let suffix = if trimmed_rest.is_empty() {
        String::new()
    } else {
        format!("/{trimmed_rest}")
    };
    let body_bytes = match to_bytes(req.into_body(), MAX_PROXY_BODY_BYTES).await {
        Ok(b) => b,
        Err(err) => {
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(json!({ "ok": false, "error": err.to_string() })),
            )
                .into_response();
        }
    };

    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(PROXY_TIMEOUT_SECS))
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": err.to_string() })),
            )
                .into_response();
        }
    };

    let origin = headers
        .get("x-ha-proxy-origin")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or(&rt.node_id)
        .to_string();

    let mut errors = Vec::new();
    for base in candidates {
        let url = format!("{base}{suffix}{query}");
        let mut builder = client
            .request(method.clone(), &url)
            .header("x-ha-proxy-hop", (hop + 1).to_string())
            .header("x-ha-proxy-origin", &origin);
        for hdr in [header::CONTENT_TYPE, header::AUTHORIZATION, header::ACCEPT] {
            if let Some(val) = headers.get(&hdr) {
                builder = builder.header(hdr, val);
            }
        }
        if !matches!(method, Method::GET | Method::HEAD) && !body_bytes.is_empty() {
            builder = builder.body(body_bytes.clone());
        }
        match builder.send().await {
            Ok(upstream) => {
                let status = upstream.status();
                let content_type = upstream.headers().get(header::CONTENT_TYPE).cloned();
                let bytes = match upstream.bytes().await {
                    Ok(b) => b,
                    Err(e) => {
                        errors.push(format!("{url}: {e}"));
                        continue;
                    }
                };
                let mut resp = Response::builder().status(status);
                if let Some(ct) = content_type {
                    resp = resp.header(header::CONTENT_TYPE, ct);
                }
                if let Ok(hv) = HeaderValue::from_str(&node_id) {
                    resp = resp.header("x-ha-proxied-node", hv);
                }
                return resp
                    .body(Body::from(bytes))
                    .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response());
            }
            Err(err) => {
                errors.push(format!("{url}: {err}"));
            }
        }
    }

    (
        StatusCode::BAD_GATEWAY,
        Json(json!({
            "ok": false,
            "error": "NODE_UNREACHABLE",
            "nodeId": node_id,
            "attempts": errors,
        })),
    )
        .into_response()
}

/// `ANY /api/nodes/{node_id}/proxy`
pub async fn node_proxy_root(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(node_id): AxumPath<String>,
    req: Request<Body>,
) -> Response {
    forward_proxy_request(rt, node_id, String::new(), req).await
}

/// `ANY /api/nodes/{node_id}/proxy/{*rest}`
pub async fn node_proxy(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath((node_id, rest)): AxumPath<(String, String)>,
    req: Request<Body>,
) -> Response {
    forward_proxy_request(rt, node_id, rest, req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dag_executor::ProviderMode;
    use crate::runtime::MiniRuntimeConfig;
    use axum::routing::get;
    use axum::Router;
    use std::path::PathBuf;

    async fn test_rt(tag: &str) -> (Arc<MiniRuntime>, PathBuf) {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("mini-cluster-{tag}-{}", now_ms()));
        std::fs::create_dir_all(&dir).expect("mkdir test dir");
        let mut cfg = MiniRuntimeConfig::for_data_root(dir.clone());
        cfg.provider_mode = ProviderMode::FakeEcho;
        let rt = MiniRuntime::boot(cfg).await.expect("boot rt");
        (rt, dir)
    }

    #[tokio::test]
    async fn cluster_op_register_preserves_fields_and_remove() {
        let (rt, dir) = test_rt("ops").await;
        let (st, Json(res)) = post_cluster_op(
            State(Arc::clone(&rt)),
            AxumPath("peer-a".into()),
            Json(json!({
                "op": "register",
                "endpointUrl": "http://127.0.0.1:19999",
                "tailscaleEndpoint": "http://100.64.0.2:10086",
                "lanEndpoint": "http://192.168.1.5:10086",
                "udpCandidates": ["192.168.1.5:10087"],
                "daemonVersion": "0.2.0",
                "role": "worker"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(res["ok"], true);

        let Json(status) = get_cluster_status(State(Arc::clone(&rt))).await;
        assert_eq!(status["mode"], "cluster");
        assert_eq!(status["peers"].as_array().map(Vec::len), Some(1));
        assert_eq!(status["peers"][0]["udpCandidates"], json!(["192.168.1.5:10087"]));
        assert_eq!(status["peers"][0]["tailscaleEndpoint"], "http://100.64.0.2:10086");

        let (rm_st, _) = post_cluster_op(
            State(Arc::clone(&rt)),
            AxumPath("peer-a".into()),
            Json(json!({ "op": "remove" })),
        )
        .await;
        assert_eq!(rm_st, StatusCode::OK);
        let Json(after) = get_cluster_status(State(Arc::clone(&rt))).await;
        assert_eq!(after["mode"], "standalone");

        if let Err(e) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup warning: {e}");
        }
    }

    #[tokio::test]
    async fn node_proxy_falls_back_across_endpoints_and_blocks_loops() {
        let (rt, dir) = test_rt("proxy").await;
        let peer_app = Router::new().route(
            "/api/health",
            get(|| async { Json(json!({ "ok": true, "peer": "beta", "version": "0.2.0" })) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock peer");
        let addr = listener.local_addr().expect("local addr");
        let srv = tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, peer_app).await {
                eprintln!("mock peer serve err: {e}");
            }
        });

        let mut rec = ClusterStatusRecord {
            local_node_id: rt.node_id.clone(),
            role: "primary".into(),
            peers: vec![json!({
                "nodeId": "peer-beta",
                "endpointUrl": "http://127.0.0.1:1",
                "tailscaleEndpoint": format!("http://{addr}"),
                "lanEndpoint": "http://127.0.0.1:2"
            })],
            ..ClusterStatusRecord::default()
        };
        rec.extra.insert("syncVersion".into(), json!(3));
        rt.store.save_cluster_state(&rec).expect("save cluster state");

        let req = Request::builder()
            .method(Method::GET)
            .uri("/api/health")
            .body(Body::empty())
            .expect("build proxy req");
        let resp = node_proxy(
            State(Arc::clone(&rt)),
            AxumPath(("peer-beta".into(), "api/health".into())),
            req,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
        let val: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(val["peer"], "beta");

        // Loop guard rejects X-HA-Proxy-Hop >= 2.
        let loop_req = Request::builder()
            .method(Method::GET)
            .uri("/api/health")
            .header("x-ha-proxy-hop", "2")
            .body(Body::empty())
            .expect("build loop req");
        let loop_resp = node_proxy(
            State(Arc::clone(&rt)),
            AxumPath(("peer-beta".into(), "api/health".into())),
            loop_req,
        )
        .await;
        assert_eq!(loop_resp.status(), StatusCode::LOOP_DETECTED);

        let probed = probe_all_peers(&rt).await;
        assert_eq!(probed["probed"], 1);
        assert_eq!(probed["healthy"], 1);
        assert_eq!(probed["peers"][0]["online"], true);
        assert_eq!(probed["peers"][0]["healthy"], true);
        assert!(probed["peers"][0]["lastSeenMs"].as_u64().unwrap_or(0) > 0);

        srv.abort();
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup warning: {e}");
        }
    }
}
