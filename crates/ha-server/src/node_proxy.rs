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
    Json(crate::daemon::list_daemon_releases(&st.runtime.config.data_root))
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
