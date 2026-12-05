use crate::AppState;
use axum::body::{to_bytes, Body};
use axum::extract::{Path as AxumPath, Request, State};
use axum::http::{header, HeaderName, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ha_operators::cluster_op::ClusterNodeRole;
use ha_operators::zterm_bridge_op::ZTermHttpTunnelRequest;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::convert::Infallible;
use std::sync::OnceLock;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

const MAX_PROXY_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_PROXY_HOPS: u8 = 2;

fn proxy_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(reqwest::Client::new)
}

fn role_str(r: ClusterNodeRole) -> &'static str {
    match r {
        ClusterNodeRole::ActiveCeo => "active_ceo",
        ClusterNodeRole::LocalPresident => "local_president",
    }
}

/// Returns the unified node directory (self + known cluster peers) for multi-node UI clients.
pub async fn get_nodes(State(st): State<AppState>) -> Json<Value> {
    let cluster = st.runtime.cluster_status();
    let local_env = st.runtime.build_local_infra_envelope(
        ha_operators::cluster_op::ClusterEnvelopeKind::InfraSyncSnapshot,
        None,
    );

    let mut nodes = Vec::with_capacity(cluster.peers.len() + 1);
    nodes.push(json!({
        "nodeId": cluster.local_node_id,
        "isSelf": true,
        "role": role_str(cluster.role),
        "online": true,
        "endpointUrl": st.runtime.config.advertise_url,
        "daemonVersion": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "liveTasks": local_env.live_tasks,
        "waitingTasks": local_env.waiting_tasks,
        "openTickets": local_env.open_tickets,
        "projects": local_env.projects,
        "proxyBase": format!("/api/nodes/{}/proxy", cluster.local_node_id),
    }));

    let mut seen_ids = HashSet::new();
    seen_ids.insert(cluster.local_node_id.clone());

    for peer in cluster.peers.values() {
        if !seen_ids.insert(peer.node_id.clone()) {
            continue;
        }
        nodes.push(json!({
            "nodeId": peer.node_id,
            "isSelf": false,
            "role": role_str(peer.role),
            "online": peer.online,
            "endpointUrl": peer.endpoint_url,
            "daemonVersion": peer.daemon_version,
            "os": peer.os,
            "arch": peer.arch,
            "liveTasks": peer.live_tasks,
            "waitingTasks": peer.waiting_tasks,
            "openTickets": peer.open_tickets,
            "projects": peer.projects,
            "proxyBase": format!("/api/nodes/{}/proxy", peer.node_id),
        }));
    }

    // Merge ONLY online ZTerm peers that have actively registered the `humanagent` daemon app.
    let zt_machines = st.runtime.zterm_list_machines().await;
    if let Some(arr) = zt_machines.get("machines").and_then(|v| v.as_array()) {
        for m in arr {
            let dev_id = m
                .get("deviceId")
                .or_else(|| m.get("id"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let is_local = m.get("isLocal").and_then(|v| v.as_bool()).unwrap_or(false);
            let online = m.get("online").and_then(|v| v.as_bool()).unwrap_or(false);
            let has_ha = m.get("hasHumanAgent").and_then(|v| v.as_bool()).unwrap_or(false);
            if is_local || !online || !has_ha {
                continue;
            }
            if dev_id.is_empty() || !seen_ids.insert(dev_id.to_string()) {
                continue;
            }
            let display_name = m
                .get("deviceName")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(dev_id);
            nodes.push(json!({
                "nodeId": dev_id,
                "displayName": display_name,
                "isSelf": false,
                "role": "local_president",
                "online": true,
                "hasHumanAgent": true,
                "endpointUrl": Value::Null,
                "daemonVersion": Value::Null,
                "os": m.get("os").and_then(|v| v.as_str()).unwrap_or("unknown"),
                "arch": m.get("arch").and_then(|v| v.as_str()).unwrap_or("unknown"),
                "liveTasks": 0,
                "waitingTasks": 0,
                "openTickets": 0,
                "projects": m.get("projects").cloned().unwrap_or_else(|| json!([])),
                "proxyBase": format!("/api/nodes/{}/proxy", dev_id),
                "ztermTunnel": true,
            }));
        }
    }

    Json(json!({
        "ok": true,
        "selfNodeId": cluster.local_node_id,
        "activeCeoNodeId": cluster.active_ceo_node_id,
        "nodes": nodes,
    }))
}

/// Transparently forwards HTTP requests from a client (e.g. mobile/remote web) to a peer Daemon's `endpointUrl`.
pub async fn proxy_to_node(
    State(st): State<AppState>,
    AxumPath((node_id, rest)): AxumPath<(String, String)>,
    req: Request,
) -> Response {
    let hop = req
        .headers()
        .get("x-ha-proxy-hop")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u8>().ok())
        .unwrap_or(0);
    if hop >= MAX_PROXY_HOPS {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "ok": false,
                "error": "proxy hop limit exceeded",
                "code": "proxy_loop_detected",
            })),
        )
            .into_response();
    }

    let cluster = st.runtime.cluster_status();
    let target_base = if node_id == cluster.local_node_id {
        st.runtime.config.advertise_url.clone()
    } else {
        cluster
            .peers
            .get(&node_id)
            .and_then(|peer| if peer.online { peer.endpoint_url.clone() } else { None })
    };

    let method = req.method().clone();
    let query_raw = req.uri().query().map(ToString::to_string);
    let query = query_raw.as_deref().map(|q| format!("?{q}")).unwrap_or_default();
    let clean_rest = rest.trim_start_matches('/').to_string();

    // Transparent SSE stream proxy (direct HTTP when available, or ZTerm SSE envelope tunnel)
    if method == axum::http::Method::GET && (clean_rest == "api/events" || clean_rest == "acp/events") {
        let session_id = query_raw.as_deref().and_then(|q| {
            q.split('&').find_map(|pair| {
                let (k, v) = pair.split_once('=')?;
                if k == "sessionId" { Some(v.to_string()) } else { None }
            })
        });
        let stream_id = format!("ztsse-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let rx = st.runtime.subscribe_zterm_sse_tunnel();
        if let Err(err) = st
            .runtime
            .start_zterm_sse_tunnel(&node_id, &stream_id, &format!("/{clean_rest}"), session_id)
            .await
        {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({
                    "ok": false,
                    "error": format!("failed to open ZTerm SSE tunnel to `{node_id}`: {err}"),
                    "code": "zterm_sse_tunnel_failed",
                })),
            )
                .into_response();
        }
        let sid_match = stream_id.clone();
        let stream = BroadcastStream::new(rx).filter_map(move |msg| match msg {
            Ok(ev) if ev.stream_id == sid_match => {
                Some(Ok::<Event, Infallible>(Event::default().event(ev.event).data(ev.data)))
            }
            _ => None,
        });
        return Sse::new(stream).keep_alive(KeepAlive::default()).into_response();
    }

    let req_headers = req.headers().clone();
    let body_bytes = match to_bytes(req.into_body(), MAX_PROXY_BODY_BYTES).await {
        Ok(b) => b,
        Err(err) => {
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(json!({ "ok": false, "error": format!("body read failed: {err}") })),
            )
                .into_response();
        }
    };

    // 1. Direct HTTP forwarding when peer has an advertised endpointUrl
    if let Some(base) = target_base
        .as_deref()
        .map(str::trim)
        .map(|s| s.trim_end_matches('/'))
        .filter(|s| !s.is_empty())
    {
        let upstream_url = format!("{base}/{clean_rest}{query}");
        if let Ok(reqwest_method) = reqwest::Method::from_bytes(method.as_str().as_bytes()) {
            let mut builder = proxy_http_client().request(reqwest_method, &upstream_url);
            for name in ["content-type", "accept", "authorization", "x-ha-node-id", "x-ha-principal"] {
                if let Some(val) = req_headers.get(name) {
                    if let Ok(s) = val.to_str() {
                        builder = builder.header(name, s);
                    }
                }
            }
            builder = builder.header("x-ha-proxy-hop", (hop + 1).to_string());
            if !body_bytes.is_empty() {
                builder = builder.body(body_bytes.to_vec());
            }
            if let Ok(upstream) = builder.send().await {
                let status = StatusCode::from_u16(upstream.status().as_u16())
                    .unwrap_or(StatusCode::BAD_GATEWAY);
                let content_type = upstream
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("application/json; charset=utf-8")
                    .to_string();
                if let Ok(bytes) = upstream.bytes().await {
                    let mut resp = Response::builder()
                        .status(status)
                        .body(Body::from(bytes))
                        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
                    if let Ok(hv) = HeaderValue::from_str(&content_type) {
                        resp.headers_mut().insert(header::CONTENT_TYPE, hv);
                    }
                    resp.headers_mut().insert(
                        HeaderName::from_static("x-ha-proxied-node"),
                        HeaderValue::from_str(&node_id).unwrap_or_else(|_| HeaderValue::from_static("unknown")),
                    );
                    resp.headers_mut().insert(
                        HeaderName::from_static("x-ha-proxy-transport"),
                        HeaderValue::from_static("direct-http"),
                    );
                    return resp;
                }
            }
        }
    }

    // 2. Transparent fallback to ZTerm envelope HTTP tunnel (zero IP/firewall config required)
    let mut fwd_headers = BTreeMap::new();
    for name in ["content-type", "accept", "authorization", "x-ha-node-id", "x-ha-principal"] {
        if let Some(val) = req_headers.get(name) {
            if let Ok(s) = val.to_str() {
                fwd_headers.insert(name.to_string(), s.to_string());
            }
        }
    }
    let tunnel_req = ZTermHttpTunnelRequest {
        request_id: format!("hreq-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
        method: method.as_str().to_string(),
        path: format!("/{clean_rest}"),
        query: query_raw,
        headers: fwd_headers,
        body_utf8: if body_bytes.is_empty() {
            None
        } else {
            Some(String::from_utf8_lossy(&body_bytes).to_string())
        },
    };
    match st.runtime.proxy_http_via_zterm(&node_id, tunnel_req).await {
        Ok(tresp) => {
            let status = StatusCode::from_u16(tresp.status).unwrap_or(StatusCode::BAD_GATEWAY);
            let mut resp = Response::builder()
                .status(status)
                .body(Body::from(tresp.body_utf8.unwrap_or_default()))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
            if let Ok(hv) = HeaderValue::from_str(&tresp.content_type) {
                resp.headers_mut().insert(header::CONTENT_TYPE, hv);
            }
            resp.headers_mut().insert(
                HeaderName::from_static("x-ha-proxied-node"),
                HeaderValue::from_str(&node_id).unwrap_or_else(|_| HeaderValue::from_static("unknown")),
            );
            resp.headers_mut().insert(
                HeaderName::from_static("x-ha-proxy-transport"),
                HeaderValue::from_static("zterm-tunnel"),
            );
            resp
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "ok": false,
                "error": format!("failed to reach node `{node_id}` via direct HTTP or ZTerm tunnel: {err}"),
                "code": "node_unreachable",
            })),
        )
            .into_response(),
    }
}

pub async fn get_daemon_releases(State(st): State<AppState>) -> Json<Value> {
    Json(crate::daemon::list_daemon_releases(&st.runtime.config.data_root))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonRollbackBody {
    #[serde(default)]
    restart: bool,
}

pub async fn post_daemon_rollback(
    State(st): State<AppState>,
    body: Option<Json<DaemonRollbackBody>>,
) -> Response {
    let should_restart = body.map(|b| b.0.restart).unwrap_or(false);
    match crate::daemon::rollback_daemon_release(&st.runtime.config.data_root) {
        Ok(res) => {
            if should_restart {
                let data_root = st.runtime.config.data_root.clone();
                let ui_root = st.ui_root.clone().unwrap_or_else(|| data_root.join("ui"));
                let port = st.runtime.config.port;
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                    let _ = crate::daemon::run_daemon_subcommand("restart", &data_root, &ui_root, port, None, None);
                });
            }
            Json(json!({
                "ok": true,
                "restartScheduled": should_restart,
                "rollback": res,
            }))
            .into_response()
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeRescueBody {
    /// Strict allowlist: "status" | "logs" | "rollback" | "restart"
    pub action: String,
    #[serde(default)]
    pub device_id: Option<String>,
}

/// Cross-machine rescue over out-of-band ZTerm CLI so a healthy node can diagnose or roll back
/// a peer whose Daemon process has crashed or become HTTP-unreachable.
pub async fn post_node_rescue(
    AxumPath(node_id): AxumPath<String>,
    Json(body): Json<NodeRescueBody>,
) -> Response {
    let remote_cmd = match body.action.trim() {
        "status" => "humanagent-rs daemon status",
        "logs" => "tail -n 80 ~/.humanagent/logs/daemon.err.log ~/.humanagent/logs/daemon.out.log 2>/dev/null || true",
        "rollback" => "humanagent-rs daemon rollback",
        "restart" => "humanagent-rs daemon restart",
        other => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "error": format!("unsupported rescue action `{other}` (expected status|logs|rollback|restart)"),
                })),
            )
                .into_response();
        }
    };
    let target_device = body
        .device_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(node_id.as_str());

    match tokio::process::Command::new("zterm")
        .args(["exec", "--device", target_device, "--", "sh", "-lc", remote_cmd])
        .output()
        .await
    {
        Ok(out) => Json(json!({
            "ok": out.status.success(),
            "nodeId": node_id,
            "deviceId": target_device,
            "action": body.action,
            "exitCode": out.status.code(),
            "stdout": String::from_utf8_lossy(&out.stdout).to_string(),
            "stderr": String::from_utf8_lossy(&out.stderr).to_string(),
        }))
        .into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "ok": false,
                "nodeId": node_id,
                "action": body.action,
                "error": format!("failed to invoke zterm rescue channel: {err}"),
            })),
        )
            .into_response(),
    }
}
