use crate::AppState;
use axum::body::{to_bytes, Body};
use axum::extract::{Path as AxumPath, Request, State};
use axum::http::{header, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ha_operators::cluster_op::ClusterNodeRole;
use serde_json::{json, Value};
use std::sync::OnceLock;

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

    for peer in cluster.peers.values() {
        if peer.node_id == cluster.local_node_id {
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
        match cluster.peers.get(&node_id) {
            Some(peer) if peer.online => peer.endpoint_url.clone(),
            Some(_) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({
                        "ok": false,
                        "error": format!("target node `{node_id}` is offline"),
                        "code": "node_offline",
                    })),
                )
                    .into_response();
            }
            None => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({
                        "ok": false,
                        "error": format!("unknown node `{node_id}`"),
                        "code": "node_not_found",
                    })),
                )
                    .into_response();
            }
        }
    };

    let Some(base) = target_base
        .as_deref()
        .map(str::trim)
        .map(|s| s.trim_end_matches('/'))
        .filter(|s| !s.is_empty())
    else {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "ok": false,
                "error": format!("node `{node_id}` has no direct HTTP endpointUrl advertised"),
                "code": "node_no_http_endpoint",
            })),
        )
            .into_response();
    };

    let method = req.method().clone();
    let query = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    let clean_rest = rest.trim_start_matches('/');
    let upstream_url = format!("{base}/{clean_rest}{query}");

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

    let reqwest_method = match reqwest::Method::from_bytes(method.as_str().as_bytes()) {
        Ok(m) => m,
        Err(_) => {
            return (
                StatusCode::METHOD_NOT_ALLOWED,
                Json(json!({ "ok": false, "error": "unsupported HTTP method" })),
            )
                .into_response();
        }
    };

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

    match builder.send().await {
        Ok(upstream) => {
            let status = StatusCode::from_u16(upstream.status().as_u16())
                .unwrap_or(StatusCode::BAD_GATEWAY);
            let content_type = upstream
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("application/json; charset=utf-8")
                .to_string();
            match upstream.bytes().await {
                Ok(bytes) => {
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
                    resp
                }
                Err(err) => (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({
                        "ok": false,
                        "error": format!("upstream read failed: {err}"),
                        "code": "upstream_read_failed",
                    })),
                )
                    .into_response(),
            }
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "ok": false,
                "error": format!("upstream request to `{node_id}` failed: {err}"),
                "code": "upstream_unreachable",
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
