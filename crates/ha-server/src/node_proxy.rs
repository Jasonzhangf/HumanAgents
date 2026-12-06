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
    let nicknames = st.runtime.load_node_nicknames();
    let local_env = st.runtime.build_local_infra_envelope(
        ha_operators::cluster_op::ClusterEnvelopeKind::InfraSyncSnapshot,
        None,
    );

    let mut nodes = Vec::with_capacity(cluster.peers.len() + 1);
    let self_nick = nicknames.get(&cluster.local_node_id).cloned();
    nodes.push(json!({
        "nodeId": cluster.local_node_id,
        "nickname": self_nick,
        "displayName": self_nick.as_deref().unwrap_or(&cluster.local_node_id),
        "isSelf": true,
        "hasHumanAgent": true,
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
        let nick = nicknames.get(&peer.node_id).cloned();
        nodes.push(json!({
            "nodeId": peer.node_id,
            "nickname": nick,
            "displayName": nick.as_deref().unwrap_or(&peer.node_id),
            "isSelf": false,
            "hasHumanAgent": true,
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
            let nick = nicknames.get(dev_id).cloned();
            let short_dev_name = m
                .get("deviceName")
                .and_then(|v| v.as_str())
                .and_then(|s| s.split('|').next())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let display_name = nick
                .as_deref()
                .or(short_dev_name)
                .unwrap_or(dev_id);
            let zt_endpoint = m
                .get("endpointUrl")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            nodes.push(json!({
                "nodeId": dev_id,
                "nickname": nick,
                "displayName": display_name,
                "isSelf": false,
                "role": "local_president",
                "online": true,
                "hasHumanAgent": true,
                "endpointUrl": zt_endpoint,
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

async fn fetch_remote_node_metrics(
    st: &AppState,
    node_id: &str,
    endpoint_url: Option<&str>,
) -> Option<Value> {
    if let Some(base) = endpoint_url.map(str::trim).filter(|s| !s.is_empty()) {
        let url = format!("{}/api/system/metrics", base.trim_end_matches('/'));
        if let Ok(resp) = proxy_http_client()
            .get(&url)
            .timeout(std::time::Duration::from_secs(3))
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(v) = resp.json::<Value>().await {
                    return Some(v);
                }
            }
        }
    }
    let tunnel_req = ZTermHttpTunnelRequest {
        request_id: format!("hreq-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
        method: "GET".into(),
        path: "/api/system/metrics".into(),
        query: None,
        headers: BTreeMap::new(),
        body_utf8: None,
    };
    let res = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        st.runtime.proxy_http_via_zterm(node_id, tunnel_req),
    )
    .await
    .ok()?
    .ok()?;
    if res.status >= 200 && res.status < 300 {
        res.body_utf8
            .as_deref()
            .and_then(|b| serde_json::from_str::<Value>(b).ok())
    } else {
        None
    }
}

/// Returns real-time CPU, GPU, memory, disk, and low-power mode status for the local node
/// and every known remote agent node (using cached cluster heartbeat telemetry plus bounded
/// parallel live fetches for online peers).
pub async fn get_nodes_metrics(State(st): State<AppState>) -> Json<Value> {
    let local_report = st.runtime.get_system_metrics_report().await;
    let cluster = st.runtime.cluster_status();
    let nicknames = st.runtime.load_node_nicknames();
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    let mut out = Vec::new();
    let self_nick = nicknames.get(&cluster.local_node_id).cloned();
    out.push(json!({
        "nodeId": cluster.local_node_id,
        "nickname": self_nick,
        "displayName": self_nick.as_deref().unwrap_or(&cluster.local_node_id),
        "isSelf": true,
        "role": role_str(cluster.role),
        "online": true,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "uptimeSecs": local_report.get("uptimeSecs").cloned().unwrap_or(Value::Null),
        "normalMaxConcurrency": local_report.get("normalMaxConcurrency").cloned().unwrap_or(Value::Null),
        "metrics": local_report.get("metrics").cloned().unwrap_or(Value::Null),
        "powerMode": local_report.get("powerMode").cloned().unwrap_or(Value::Null),
        "throttle": local_report.get("throttle").cloned().unwrap_or(Value::Null),
        "proxyBase": format!("/api/nodes/{}/proxy", cluster.local_node_id),
    }));

    let mut seen_ids = HashSet::new();
    seen_ids.insert(cluster.local_node_id.clone());

    struct RemoteCandidate {
        node_id: String,
        nickname: Option<String>,
        display_name: String,
        role: &'static str,
        online: bool,
        os: String,
        arch: String,
        endpoint_url: Option<String>,
        cached_metrics: Option<ha_operators::system_metrics_op::SystemMetricsSnapshot>,
        cached_power: Option<ha_operators::system_metrics_op::PowerModeConfig>,
        cached_throttle: Option<ha_operators::system_metrics_op::ThrottleDecision>,
    }

    let mut candidates = Vec::<RemoteCandidate>::new();
    for peer in cluster.peers.values() {
        if !seen_ids.insert(peer.node_id.clone()) {
            continue;
        }
        let nick = nicknames.get(&peer.node_id).cloned();
        candidates.push(RemoteCandidate {
            node_id: peer.node_id.clone(),
            display_name: nick.clone().unwrap_or_else(|| peer.node_id.clone()),
            nickname: nick,
            role: role_str(peer.role),
            online: peer.online,
            os: peer.os.clone(),
            arch: peer.arch.clone(),
            endpoint_url: peer.endpoint_url.clone(),
            cached_metrics: peer.system_metrics.clone(),
            cached_power: peer.power_mode.clone(),
            cached_throttle: peer.throttle.clone(),
        });
    }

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
            if is_local || !online || !has_ha || dev_id.is_empty() || !seen_ids.insert(dev_id.to_string()) {
                continue;
            }
            let nick = nicknames.get(dev_id).cloned();
            let short_dev_name = m
                .get("deviceName")
                .and_then(|v| v.as_str())
                .and_then(|s| s.split('|').next())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            candidates.push(RemoteCandidate {
                node_id: dev_id.to_string(),
                display_name: nick.as_deref().or(short_dev_name).unwrap_or(dev_id).to_string(),
                nickname: nick,
                role: "local_president",
                online: true,
                os: m.get("os").and_then(|v| v.as_str()).unwrap_or("unknown").to_string(),
                arch: m.get("arch").and_then(|v| v.as_str()).unwrap_or("unknown").to_string(),
                endpoint_url: m
                    .get("endpointUrl")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                cached_metrics: None,
                cached_power: None,
                cached_throttle: None,
            });
        }
    }

    let mut handles = Vec::with_capacity(candidates.len());
    for cand in candidates {
        let st_clone = st.clone();
        handles.push(tokio::spawn(async move {
            let cache_fresh = cand
                .cached_metrics
                .as_ref()
                .map(|m| now_ms.saturating_sub(m.sampled_at_ms) <= 10_000)
                .unwrap_or(false);
            let live = if cand.online && !cache_fresh {
                fetch_remote_node_metrics(&st_clone, &cand.node_id, cand.endpoint_url.as_deref()).await
            } else {
                None
            };
            let metrics_val = live
                .as_ref()
                .and_then(|v| v.get("metrics").cloned())
                .or_else(|| cand.cached_metrics.and_then(|m| serde_json::to_value(m).ok()))
                .unwrap_or(Value::Null);
            let power_val = live
                .as_ref()
                .and_then(|v| v.get("powerMode").cloned())
                .or_else(|| cand.cached_power.and_then(|p| serde_json::to_value(p).ok()))
                .unwrap_or(Value::Null);
            let throttle_val = live
                .as_ref()
                .and_then(|v| v.get("throttle").cloned())
                .or_else(|| cand.cached_throttle.and_then(|t| serde_json::to_value(t).ok()))
                .unwrap_or(Value::Null);
            let uptime_val = live
                .as_ref()
                .and_then(|v| v.get("uptimeSecs").cloned())
                .unwrap_or(Value::Null);
            let normal_max = live
                .as_ref()
                .and_then(|v| v.get("normalMaxConcurrency").cloned())
                .unwrap_or(Value::Null);
            json!({
                "nodeId": cand.node_id,
                "nickname": cand.nickname,
                "displayName": cand.display_name,
                "isSelf": false,
                "role": cand.role,
                "online": cand.online,
                "os": cand.os,
                "arch": cand.arch,
                "uptimeSecs": uptime_val,
                "normalMaxConcurrency": normal_max,
                "metrics": metrics_val,
                "powerMode": power_val,
                "throttle": throttle_val,
                "proxyBase": format!("/api/nodes/{}/proxy", cand.node_id),
            })
        }));
    }

    for h in handles {
        if let Ok(item) = h.await {
            out.push(item);
        }
    }

    Json(json!({
        "ok": true,
        "selfNodeId": cluster.local_node_id,
        "nodes": out,
    }))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchNodeBody {
    #[serde(default)]
    pub nickname: String,
}

/// Updates or clears the human-readable nickname for a machine node (persisted in `node-nicknames.json`).
pub async fn patch_node(
    State(st): State<AppState>,
    AxumPath(node_id): AxumPath<String>,
    Json(body): Json<PatchNodeBody>,
) -> Response {
    match st.runtime.set_node_nickname(&node_id, &body.nickname) {
        Ok(nicknames) => Json(json!({
            "ok": true,
            "nodeId": node_id,
            "nickname": nicknames.get(&node_id).cloned(),
            "nicknames": nicknames,
        }))
        .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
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
    let mut target_base = if node_id == cluster.local_node_id {
        st.runtime.config.advertise_url.clone()
    } else {
        cluster
            .peers
            .get(&node_id)
            .and_then(|peer| if peer.online { peer.endpoint_url.clone() } else { None })
    };
    if target_base.is_none() && node_id != cluster.local_node_id {
        let zt_machines = st.runtime.zterm_list_machines().await;
        if let Some(arr) = zt_machines.get("machines").and_then(|v| v.as_array()) {
            target_base = arr.iter().find_map(|m| {
                let id = m.get("deviceId").and_then(|v| v.as_str())?;
                if id == node_id {
                    m.get("endpointUrl")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                } else {
                    None
                }
            });
        }
    }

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
    let mut info = crate::daemon::list_daemon_releases(&st.runtime.config.data_root);
    if let Some(obj) = info.as_object_mut() {
        obj.insert(
            "lkgProgress".into(),
            json!({
                "uptimeSecs": st.runtime.uptime_secs(),
                "targetUptimeSecs": ha_operators::ota_op::LKG_MIN_UPTIME_SECS,
                "okRequests": st.runtime.successful_requests_count(),
                "targetOkRequests": ha_operators::ota_op::LKG_MIN_OK_REQUESTS,
                "maxBackups": ha_operators::ota_op::LKG_MAX_BACKUPS,
            }),
        );
    }
    Json(info)
}

fn sanitize_platform_seg(raw: &str) -> Option<String> {
    let clean = raw.trim().to_ascii_lowercase();
    if clean.is_empty()
        || !clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    Some(clean)
}

fn artifact_binary_path(data_root: &std::path::Path, os: &str, arch: &str) -> std::path::PathBuf {
    crate::daemon::releases_dir(data_root)
        .join("artifacts")
        .join(format!("{os}-{arch}"))
        .join("humanagent-rs")
}

/// Lists platform release binaries hosted on this node for cluster-wide OTA distribution.
pub async fn list_release_artifacts(State(st): State<AppState>) -> Json<Value> {
    let root = crate::daemon::releases_dir(&st.runtime.config.data_root).join("artifacts");
    let mut items = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&root) {
        for ent in entries.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            let bin = ent.path().join("humanagent-rs");
            if let Ok(meta) = std::fs::metadata(&bin) {
                if meta.is_file() {
                    let (os, arch) = name.split_once('-').unwrap_or((&name, "unknown"));
                    items.push(json!({
                        "platform": name,
                        "os": os,
                        "arch": arch,
                        "sizeBytes": meta.len(),
                        "downloadPath": format!("/api/daemon/releases/download/{os}/{arch}"),
                    }));
                }
            }
        }
    }
    Json(json!({ "ok": true, "artifacts": items }))
}

/// Uploads/registers a compiled platform binary onto this node's OTA artifact store.
pub async fn put_release_artifact(
    State(st): State<AppState>,
    AxumPath((os, arch)): AxumPath<(String, String)>,
    req: Request,
) -> Response {
    let (Some(os), Some(arch)) = (sanitize_platform_seg(&os), sanitize_platform_seg(&arch)) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "invalid os or arch segment" })),
        )
            .into_response();
    };
    let bytes = match to_bytes(req.into_body(), 128 * 1024 * 1024).await {
        Ok(b) if !b.is_empty() => b,
        Ok(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": "empty binary payload" })),
            )
                .into_response();
        }
        Err(err) => {
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(json!({ "ok": false, "error": format!("artifact upload failed: {err}") })),
            )
                .into_response();
        }
    };
    let dest = artifact_binary_path(&st.runtime.config.data_root, &os, &arch);
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = dest.with_extension(format!("tmp.{}", std::process::id()));
    if let Err(err) = std::fs::write(&tmp, &bytes) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": format!("write failed: {err}") })),
        )
            .into_response();
    }
    if let Err(err) = std::fs::rename(&tmp, &dest) {
        let _ = std::fs::remove_file(&tmp);
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": format!("commit failed: {err}") })),
        )
            .into_response();
    }
    Json(json!({
        "ok": true,
        "os": os,
        "arch": arch,
        "sizeBytes": bytes.len(),
        "downloadPath": format!("/api/daemon/releases/download/{os}/{arch}"),
    }))
    .into_response()
}

/// Serves a hosted platform release binary to peer Daemons during OTA upgrade.
pub async fn download_release_artifact(
    State(st): State<AppState>,
    AxumPath((os, arch)): AxumPath<(String, String)>,
) -> Response {
    let (Some(os), Some(arch)) = (sanitize_platform_seg(&os), sanitize_platform_seg(&arch)) else {
        return (StatusCode::BAD_REQUEST, "invalid platform").into_response();
    };
    let path = artifact_binary_path(&st.runtime.config.data_root, &os, &arch);
    match tokio::fs::read(&path).await {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, "application/octet-stream"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => (
            StatusCode::NOT_FOUND,
            Json(json!({
                "ok": false,
                "error": format!("no release artifact hosted for {os}-{arch}"),
            })),
        )
            .into_response(),
    }
}

fn collect_ui_bundle_files(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<Value>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name == "evidence" || name.starts_with('.') {
                continue;
            }
            collect_ui_bundle_files(root, &p, out);
        } else if p.is_file() {
            let rel = match p.strip_prefix(root) {
                Ok(r) => r.to_string_lossy().replace('\\', "/"),
                Err(_) => continue,
            };
            let is_ui_asset = rel.ends_with(".html")
                || rel.ends_with(".js")
                || rel.ends_with(".mjs")
                || rel.ends_with(".css")
                || rel.ends_with(".svg")
                || rel.ends_with(".json");
            if !is_ui_asset {
                continue;
            }
            if let Ok(content) = std::fs::read_to_string(&p) {
                out.push(json!({ "path": rel, "content": content }));
            }
        }
    }
}

/// Serves the primary node's UI static files as a cross-platform JSON bundle so headless nodes
/// can upgrade to headed mode with `humanagent-rs daemon enable-ui --from <ceo-url>`.
pub async fn get_ui_bundle(State(st): State<AppState>) -> Response {
    let ui_dir = st
        .ui_root
        .clone()
        .unwrap_or_else(|| st.runtime.config.data_root.join("ui"));
    if !ui_dir.join("index.html").is_file() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "no UI bundle available on this node" })),
        )
            .into_response();
    }
    let mut files = Vec::new();
    collect_ui_bundle_files(&ui_dir, &ui_dir, &mut files);
    Json(json!({
        "ok": true,
        "daemonVersion": env!("CARGO_PKG_VERSION"),
        "fileCount": files.len(),
        "files": files,
    }))
    .into_response()
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonUpgradeBody {
    pub download_url: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default = "default_true")]
    pub restart: bool,
    #[serde(default)]
    pub force: bool,
    #[serde(default = "default_true")]
    pub auto_permissions: bool,
    #[serde(default)]
    pub trigger_mode: Option<String>,
}

fn default_true() -> bool {
    true
}

/// Target node OTA self-upgrade endpoint: downloads binary from primary node, atomically stages
/// into `releases/current` (preserving `previous`), and optionally restarts with auto-rollback.
pub async fn post_daemon_upgrade(
    State(st): State<AppState>,
    Json(body): Json<DaemonUpgradeBody>,
) -> Response {
    let url = body.download_url.trim();
    if url.is_empty() || (!url.starts_with("http://") && !url.starts_with("https://")) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "valid http(s) downloadUrl is required" })),
        )
            .into_response();
    }
    let bytes = match proxy_http_client()
        .get(url)
        .timeout(std::time::Duration::from_secs(120))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => match resp.bytes().await {
            Ok(b) if !b.is_empty() => b,
            Ok(_) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "ok": false, "error": "downloaded binary is empty" })),
                )
                    .into_response();
            }
            Err(e) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "ok": false, "error": format!("download read failed: {e}") })),
                )
                    .into_response();
            }
        },
        Ok(resp) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "ok": false, "error": format!("downloadUrl returned HTTP {}", resp.status()) })),
            )
                .into_response();
        }
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "ok": false, "error": format!("download request failed: {e}") })),
            )
                .into_response();
        }
    };

    let tmp_bin = st
        .runtime
        .config
        .data_root
        .join("releases")
        .join(format!("download-{}.bin", &uuid::Uuid::new_v4().simple().to_string()[..8]));
    if let Some(parent) = tmp_bin.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(e) = std::fs::write(&tmp_bin, &bytes) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": format!("failed to write temp binary: {e}") })),
        )
            .into_response();
    }
    let staged = crate::daemon::stage_and_activate_release(
        &st.runtime.config.data_root,
        &tmp_bin,
        body.version.as_deref(),
    );
    let _ = std::fs::remove_file(&tmp_bin);
    match staged {
        Ok(val) => {
            let auto_perm = if body.auto_permissions {
                crate::daemon::reconcile_auto_permissions(&st.runtime.config.data_root)
            } else {
                json!({ "ok": true, "autoReconciled": false })
            };
            if body.restart {
                let data_root = st.runtime.config.data_root.clone();
                let ui_root = st.ui_root.clone().unwrap_or_else(|| data_root.join("ui"));
                let port = st.runtime.config.port;
                let can_rb = val.get("canRollback").and_then(|v| v.as_bool()).unwrap_or(false);
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                    let restart_res = crate::daemon::run_daemon_subcommand(
                        "restart",
                        &data_root,
                        &ui_root,
                        port,
                        None,
                        None,
                    );
                    let healthy = restart_res
                        .ok()
                        .and_then(|v| v.get("health").cloned())
                        .map(|h| !h.is_null())
                        .unwrap_or(false);
                    if !healthy && can_rb {
                        let _ = crate::daemon::rollback_daemon_release(&data_root);
                        let _ = crate::daemon::run_daemon_subcommand(
                            "restart",
                            &data_root,
                            &ui_root,
                            port,
                            None,
                            None,
                        );
                    }
                });
            }
            Json(json!({
                "ok": true,
                "restartScheduled": body.restart,
                "triggerMode": body.trigger_mode.unwrap_or_else(|| if body.force { "remote_force".into() } else { "client_pull".into() }),
                "autoPermissions": auto_perm,
                "platformPolicy": crate::daemon::detect_platform_update_policy(),
                "staged": val,
            }))
            .into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushNodeUpgradeBody {
    #[serde(default)]
    pub download_url: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default = "default_true")]
    pub restart: bool,
    #[serde(default = "default_true")]
    pub force: bool,
    #[serde(default = "default_true")]
    pub auto_permissions: bool,
}

/// Primary node push-upgrade orchestrator: dispatches an OTA upgrade command to a target peer node
/// via direct HTTP or ZTerm HTTP tunnel.
pub async fn post_node_upgrade(
    State(st): State<AppState>,
    AxumPath(node_id): AxumPath<String>,
    Json(body): Json<PushNodeUpgradeBody>,
) -> Response {
    let cluster = st.runtime.cluster_status();
    let peer = cluster.peers.get(&node_id);
    let download_url = if let Some(u) = body.download_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        u.to_string()
    } else {
        let Some(adv) = st.runtime.config.advertise_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "error": "downloadUrl is required when primary node has no --advertise-url configured",
                })),
            )
                .into_response();
        };
        let os = peer.map(|p| p.os.as_str()).unwrap_or("linux");
        let arch = peer.map(|p| p.arch.as_str()).unwrap_or("x86_64");
        format!("{}/api/daemon/releases/download/{os}/{arch}", adv.trim_end_matches('/'))
    };
    let upgrade_payload = json!({
        "downloadUrl": download_url,
        "version": body.version,
        "restart": body.restart,
        "force": body.force,
        "autoPermissions": body.auto_permissions,
        "triggerMode": "remote_force",
    });

    // Try direct HTTP first if peer has endpointUrl, otherwise fall back transparently to ZTerm HTTP tunnel
    if let Some(ep) = peer
        .and_then(|p| p.endpoint_url.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let url = format!("{}/api/daemon/upgrade", ep.trim_end_matches('/'));
        if let Ok(resp) = proxy_http_client()
            .post(&url)
            .timeout(std::time::Duration::from_secs(130))
            .json(&upgrade_payload)
            .send()
            .await
        {
            let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let val = resp.json::<Value>().await.unwrap_or_else(|_| json!({ "ok": status.is_success() }));
            return (status, Json(json!({ "ok": status.is_success(), "transport": "direct-http", "nodeId": node_id, "result": val }))).into_response();
        }
    }

    let tunnel_req = ZTermHttpTunnelRequest {
        request_id: format!("ota-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
        method: "POST".into(),
        path: "/api/daemon/upgrade".into(),
        query: None,
        headers: BTreeMap::from([("content-type".into(), "application/json".into())]),
        body_utf8: Some(upgrade_payload.to_string()),
    };
    match st.runtime.proxy_http_via_zterm(&node_id, tunnel_req).await {
        Ok(tresp) => {
            let status = StatusCode::from_u16(tresp.status).unwrap_or(StatusCode::BAD_GATEWAY);
            let val: Value = tresp
                .body_utf8
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| json!({ "ok": status.is_success() }));
            (status, Json(json!({ "ok": status.is_success(), "transport": "zterm-tunnel", "nodeId": node_id, "result": val }))).into_response()
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "ok": false,
                "nodeId": node_id,
                "error": format!("failed to dispatch upgrade to `{node_id}`: {err}"),
            })),
        )
            .into_response(),
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonRollbackBody {
    #[serde(default)]
    restart: bool,
    #[serde(default)]
    target_release_id: Option<String>,
}

pub async fn post_daemon_lkg_promote(State(st): State<AppState>) -> Response {
    match crate::daemon::promote_current_to_lkg(
        &st.runtime.config.data_root,
        "manual",
        st.runtime.uptime_secs(),
        st.runtime.successful_requests_count(),
    ) {
        Ok(res) => Json(res).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

pub async fn post_daemon_rollback(
    State(st): State<AppState>,
    body: Option<Json<DaemonRollbackBody>>,
) -> Response {
    let (should_restart, target_id) = match body {
        Some(Json(b)) => (b.restart, b.target_release_id),
        None => (false, None),
    };
    let result = if target_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).is_some() {
        crate::daemon::rollback_to_lkg_release(
            &st.runtime.config.data_root,
            "manual_lkg_rollback",
            target_id.as_deref(),
        )
    } else {
        crate::daemon::rollback_daemon_release(&st.runtime.config.data_root)
    };
    match result {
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

pub async fn post_daemon_rollback_reverse(
    State(st): State<AppState>,
    body: Option<Json<DaemonRollbackBody>>,
) -> Response {
    let should_restart = body.map(|b| b.0.restart).unwrap_or(false);
    match crate::daemon::reverse_rollback_release(&st.runtime.config.data_root) {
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
                "reverse": res,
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

/// Client-side update check: probes local/upstream release artifact catalog for current `(os, arch)`
/// and evaluates silent-update vs manual-consent policy.
pub async fn get_daemon_update_check(State(st): State<AppState>) -> Json<Value> {
    let policy = crate::daemon::detect_platform_update_policy();
    let releases = crate::daemon::list_daemon_releases(&st.runtime.config.data_root);
    let current_version = releases
        .get("currentReleaseId")
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;

    let cluster = st.runtime.cluster_status();
    let upstream_base = st
        .runtime
        .config
        .advertise_url
        .clone()
        .or_else(|| {
            cluster
                .peers
                .values()
                .find(|p| Some(p.node_id.as_str()) == cluster.active_ceo_node_id.as_deref())
                .and_then(|p| p.endpoint_url.clone())
        });

    let mut available_version: Option<String> = None;
    let mut download_url: Option<String> = None;
    if let Some(ref base) = upstream_base {
        let base_trim = base.trim_end_matches('/');
        let catalog_url = format!("{base_trim}/api/daemon/releases/artifacts");
        if let Ok(resp) = proxy_http_client()
            .get(&catalog_url)
            .timeout(std::time::Duration::from_secs(8))
            .send()
            .await
        {
            if let Ok(val) = resp.json::<Value>().await {
                if let Some(arr) = val.get("artifacts").and_then(|v| v.as_array()) {
                    if let Some(hit) = arr.iter().find(|a| {
                        a.get("os").and_then(|v| v.as_str()) == Some(os)
                            && a.get("arch").and_then(|v| v.as_str()) == Some(arch)
                    }) {
                        available_version = hit
                            .get("version")
                            .and_then(|v| v.as_str())
                            .map(ToString::to_string);
                        download_url = Some(format!(
                            "{base_trim}/api/daemon/releases/download/{os}/{arch}"
                        ));
                    }
                }
            }
        }
    }

    let decision = ha_operators::ota_op::evaluate_ota_decision(
        &current_version,
        available_version.as_deref(),
        ha_operators::ota_op::UpdateTriggerMode::ClientPull,
        false,
        &policy,
    );
    let update_available = available_version.is_some()
        && decision != ha_operators::ota_op::OtaDecision::SkipUpToDate;

    Json(json!({
        "ok": true,
        "os": os,
        "arch": arch,
        "currentVersion": current_version,
        "availableVersion": available_version,
        "updateAvailable": update_available,
        "decision": decision,
        "downloadUrl": download_url,
        "platformPolicy": policy,
    }))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientPullUpdateBody {
    #[serde(default)]
    pub download_url: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub force: bool,
    #[serde(default = "default_true")]
    pub restart: bool,
    #[serde(default = "default_true")]
    pub auto_permissions: bool,
}

/// Client-initiated pull upgrade endpoint (`POST /api/daemon/update/pull`).
/// Automatically applies silently on Linux/OpenWrt; requires `force: true` on macOS/Android unless user-confirmed.
pub async fn post_daemon_update_pull(
    State(st): State<AppState>,
    Json(body): Json<ClientPullUpdateBody>,
) -> Response {
    let policy = crate::daemon::detect_platform_update_policy();
    let decision = ha_operators::ota_op::evaluate_ota_decision(
        env!("CARGO_PKG_VERSION"),
        body.version.as_deref(),
        ha_operators::ota_op::UpdateTriggerMode::ClientPull,
        body.force,
        &policy,
    );
    if decision == ha_operators::ota_op::OtaDecision::RequiresManualConsent && !body.force {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "decision": decision,
                "platformPolicy": policy,
                "error": format!(
                    "platform `{}` requires manual verification; pass `force: true` after user confirmation",
                    policy.platform_family
                ),
            })),
        )
            .into_response();
    }
    let resolved_url = if let Some(u) = body
        .download_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        u.to_string()
    } else {
        let check = get_daemon_update_check(State(st.clone())).await.0;
        let Some(u) = check.get("downloadUrl").and_then(|v| v.as_str()) else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "error": "no matching release artifact downloadUrl found; provide `downloadUrl` explicitly",
                })),
            )
                .into_response();
        };
        u.to_string()
    };

    post_daemon_upgrade(
        State(st),
        Json(DaemonUpgradeBody {
            download_url: resolved_url,
            version: body.version,
            restart: body.restart,
            force: body.force,
            auto_permissions: body.auto_permissions,
            trigger_mode: Some("client_pull".into()),
        }),
    )
    .await
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetUpgradeBody {
    #[serde(default)]
    pub target_node_ids: Vec<String>,
    #[serde(default = "default_true")]
    pub only_silent_platforms: bool,
    #[serde(default = "default_true")]
    pub force: bool,
    #[serde(default = "default_true")]
    pub restart: bool,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub download_url: Option<String>,
}

/// Fleet-wide remote force upgrade orchestrator (`POST /api/nodes/upgrade-all`).
/// Defaults to silently upgrading Linux/OpenWrt peer nodes while skipping manual-verification
/// platforms (macOS/Android) unless `onlySilentPlatforms: false`.
pub async fn post_nodes_upgrade_all(
    State(st): State<AppState>,
    Json(body): Json<FleetUpgradeBody>,
) -> Json<Value> {
    let cluster = st.runtime.cluster_status();
    let targets: Vec<_> = cluster
        .peers
        .values()
        .filter(|p| {
            if body.target_node_ids.is_empty() {
                true
            } else {
                body.target_node_ids.iter().any(|id| id == &p.node_id)
            }
        })
        .cloned()
        .collect();

    let mut results = Vec::new();
    for peer in targets {
        let is_openwrt = peer.os.eq_ignore_ascii_case("openwrt")
            || peer.node_id.to_ascii_lowercase().contains("opwrt")
            || peer.node_id.to_ascii_lowercase().contains("openwrt");
        let peer_policy = ha_operators::ota_op::resolve_platform_update_policy(
            &peer.os,
            is_openwrt,
            !is_openwrt && peer.os.eq_ignore_ascii_case("linux"),
            is_openwrt,
        );
        if body.only_silent_platforms && !peer_policy.supports_silent_update {
            results.push(json!({
                "nodeId": peer.node_id,
                "os": peer.os,
                "arch": peer.arch,
                "status": "skipped_manual_platform",
                "platformPolicy": peer_policy,
            }));
            continue;
        }
        let resp = post_node_upgrade(
            State(st.clone()),
            AxumPath(peer.node_id.clone()),
            Json(PushNodeUpgradeBody {
                download_url: body.download_url.clone(),
                version: body.version.clone(),
                restart: body.restart,
                force: body.force,
                auto_permissions: true,
            }),
        )
        .await;
        let ok = resp.status().is_success();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap_or_default();
        let payload: Value =
            serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "ok": ok }));
        results.push(json!({
            "nodeId": peer.node_id,
            "os": peer.os,
            "arch": peer.arch,
            "status": if ok { "upgraded" } else { "failed" },
            "platformPolicy": peer_policy,
            "result": payload,
        }));
    }

    let upgraded = results
        .iter()
        .filter(|r| r.get("status").and_then(|v| v.as_str()) == Some("upgraded"))
        .count();
    let skipped = results
        .iter()
        .filter(|r| r.get("status").and_then(|v| v.as_str()) == Some("skipped_manual_platform"))
        .count();
    let failed = results
        .iter()
        .filter(|r| r.get("status").and_then(|v| v.as_str()) == Some("failed"))
        .count();

    Json(json!({
        "ok": failed == 0,
        "summary": {
            "total": results.len(),
            "upgraded": upgraded,
            "skippedManualPlatform": skipped,
            "failed": failed,
        },
        "results": results,
    }))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeExecBody {
    pub command: String,
    #[serde(default)]
    pub use_sudo: bool,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub timeout_sec: Option<u64>,
}

/// Executes a remote shell command on a target machine via ZTerm CLI (`zterm exec`),
/// optionally injecting the machine's stored sudo password from `<data_root>/security/machine-vault.json`.
pub async fn post_node_exec(
    State(st): State<AppState>,
    AxumPath(node_id): AxumPath<String>,
    Json(body): Json<NodeExecBody>,
) -> Response {
    let raw_cmd = body.command.trim();
    if raw_cmd.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "command is required" })),
        )
            .into_response();
    }
    if let Some(reason) = ha_operators::tool_ops::detect_dangerous_shell_command(raw_cmd) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": reason })),
        )
            .into_response();
    }
    let target_device = body
        .device_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(node_id.as_str());
    let vault = ha_operators::vault_op::load_machine_vault(&st.runtime.config.data_root);
    let mut secrets_to_redact: Vec<String> = Vec::new();
    let (effective_cmd, used_vault_sudo) = if body.use_sudo {
        if let Some(pw) = ha_operators::vault_op::resolve_vault_sudo_password(&vault, target_device)
            .or_else(|| ha_operators::vault_op::resolve_vault_sudo_password(&vault, &node_id))
        {
            secrets_to_redact.push(pw.to_string());
            (
                ha_operators::vault_op::wrap_command_with_vault_sudo(raw_cmd, pw),
                true,
            )
        } else {
            st.runtime.broadcast_update(
                "vault.credential_required",
                json!({
                    "deviceKey": target_device,
                    "machineName": node_id,
                    "username": "sudo",
                    "credentialKind": "sudo",
                    "reason": format!("远端执行需要 sudo 密码：{}", raw_cmd.chars().take(120).collect::<String>()),
                }),
            );
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "credentialPrompted": true,
                    "error": format!("no sudo password found in local machine vault for `{target_device}`; UI password vault dialog has been triggered"),
                })),
            )
                .into_response();
        }
    } else {
        (raw_cmd.to_string(), false)
    };

    let timeout = std::time::Duration::from_secs(body.timeout_sec.unwrap_or(60).clamp(5, 300));
    let started = std::time::Instant::now();
    let exec_fut = tokio::process::Command::new("zterm")
        .args(["exec", "--device", target_device, "--", "sh", "-lc", &effective_cmd])
        .output();

    match tokio::time::timeout(timeout, exec_fut).await {
        Ok(Ok(out)) => {
            let secret_refs: Vec<&str> = secrets_to_redact.iter().map(String::as_str).collect();
            let stdout = ha_operators::vault_op::redact_secrets_from_output(
                &String::from_utf8_lossy(&out.stdout),
                &secret_refs,
            );
            let stderr = ha_operators::vault_op::redact_secrets_from_output(
                &String::from_utf8_lossy(&out.stderr),
                &secret_refs,
            );
            Json(json!({
                "ok": out.status.success(),
                "nodeId": node_id,
                "deviceId": target_device,
                "usedVaultSudo": used_vault_sudo,
                "exitCode": out.status.code(),
                "durationMs": started.elapsed().as_millis() as u64,
                "stdout": stdout,
                "stderr": stderr,
            }))
            .into_response()
        }
        Ok(Err(err)) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "ok": false,
                "nodeId": node_id,
                "deviceId": target_device,
                "error": format!("failed to run zterm exec: {err}"),
            })),
        )
            .into_response(),
        Err(_) => (
            StatusCode::GATEWAY_TIMEOUT,
            Json(json!({
                "ok": false,
                "nodeId": node_id,
                "deviceId": target_device,
                "error": format!("remote command timed out after {}s", timeout.as_secs()),
            })),
        )
            .into_response(),
    }
}

/// Lists redacted local machine password vault entries (never returns raw passwords).
pub async fn get_security_vault(State(st): State<AppState>) -> Json<Value> {
    let store = ha_operators::vault_op::load_machine_vault(&st.runtime.config.data_root);
    let entries = ha_operators::vault_op::list_vault_entries_redacted(&store);
    Json(json!({
        "ok": true,
        "vaultPath": ha_operators::vault_op::vault_file_path(&st.runtime.config.data_root).display().to_string(),
        "entries": entries,
    }))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutVaultEntryBody {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub sudo_password: Option<String>,
    #[serde(default)]
    pub ssh_password: Option<String>,
    #[serde(default)]
    pub env_secrets: BTreeMap<String, String>,
}

pub async fn put_security_vault_entry(
    State(st): State<AppState>,
    AxumPath(device_key): AxumPath<String>,
    Json(body): Json<PutVaultEntryBody>,
) -> Response {
    let key = device_key.trim().to_string();
    if key.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "deviceKey is required" })),
        )
            .into_response();
    }
    let mut store = ha_operators::vault_op::load_machine_vault(&st.runtime.config.data_root);
    let existing = store.machines.get(&key).cloned().unwrap_or_default();
    let entry = ha_operators::vault_op::MachineVaultEntry {
        device_key: key.clone(),
        label: body.label.or(existing.label),
        username: body.username.or(existing.username),
        sudo_password: body.sudo_password.or(existing.sudo_password),
        ssh_password: body.ssh_password.or(existing.ssh_password),
        env_secrets: if body.env_secrets.is_empty() {
            existing.env_secrets
        } else {
            body.env_secrets
        },
        updated_at: Some(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs().to_string())
                .unwrap_or_else(|_| "0".into()),
        ),
    };
    store.machines.insert(key.clone(), entry);
    match ha_operators::vault_op::save_machine_vault(&st.runtime.config.data_root, &store) {
        Ok(()) => Json(json!({
            "ok": true,
            "deviceKey": key,
            "entries": ha_operators::vault_op::list_vault_entries_redacted(&store),
        }))
        .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

pub async fn delete_security_vault_entry(
    State(st): State<AppState>,
    AxumPath(device_key): AxumPath<String>,
) -> Response {
    let mut store = ha_operators::vault_op::load_machine_vault(&st.runtime.config.data_root);
    let removed = store.machines.remove(device_key.trim()).is_some();
    match ha_operators::vault_op::save_machine_vault(&st.runtime.config.data_root, &store) {
        Ok(()) => Json(json!({
            "ok": true,
            "removed": removed,
            "entries": ha_operators::vault_op::list_vault_entries_redacted(&store),
        }))
        .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}
