use crate::AppState;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ha_operators::cluster_op::ClusterNodeRole;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

pub(super) fn proxy_http_client() -> &'static reqwest::Client {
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
    let (self_lan_url, self_ts_url, _) = st.runtime.local_network_endpoints();
    let self_ep = st
        .runtime
        .advertised_endpoint()
        .filter(|u| !u.contains("127.0.0.1") && !u.contains("localhost"))
        .or_else(|| self_lan_url.clone())
        .or_else(|| self_ts_url.clone());
    nodes.push(json!({
        "nodeId": cluster.local_node_id,
        "nickname": self_nick,
        "displayName": self_nick.as_deref().unwrap_or(&cluster.local_node_id),
        "isSelf": true,
        "hasHumanAgent": true,
        "role": role_str(cluster.role),
        "online": true,
        "endpointUrl": self_ep,
        "lanUrl": self_lan_url,
        "tailscaleUrl": self_ts_url,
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

    let zt_machines = st.runtime.zterm_list_machines().await;
    for peer in cluster.peers.values() {
        if !seen_ids.insert(peer.node_id.clone()) {
            continue;
        }
        let nick = nicknames.get(&peer.node_id).cloned();
        let route_summary = st.runtime.route_summary_json(&peer.node_id, Some(&zt_machines));
        let preferred_ep = route_summary
            .get("activeEndpoint")
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .map(ToString::to_string)
            .or_else(|| peer.lan_endpoint.clone())
            .or_else(|| peer.tailscale_endpoint.clone())
            .or_else(|| peer.endpoint_url.clone());
        nodes.push(json!({
            "nodeId": peer.node_id,
            "nickname": nick,
            "displayName": nick.as_deref().unwrap_or(&peer.node_id),
            "isSelf": false,
            "hasHumanAgent": true,
            "role": role_str(peer.role),
            "online": peer.online,
            "endpointUrl": preferred_ep,
            "lanUrl": peer.lan_endpoint,
            "tailscaleUrl": peer.tailscale_endpoint,
            "routeSummary": route_summary,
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

    // Merge online ZTerm peers that actively registered `humanagent` OR expose a real LAN/Tailscale HumanAgent endpoint.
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
            let has_ha = m
                .get("hasHumanAgent")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let zt_lan_url = m
                .get("lanUrl")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.contains("127.0.0.1") && !s.contains("localhost"))
                .map(ToString::to_string);
            let zt_ts_url = m
                .get("tailscaleUrl")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.contains("127.0.0.1") && !s.contains("localhost"))
                .map(ToString::to_string);
            let has_direct_url = zt_lan_url.is_some() || zt_ts_url.is_some();
            if is_local || !online || (!has_ha && !has_direct_url) {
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
            let display_name = nick.as_deref().or(short_dev_name).unwrap_or(dev_id);
            let zt_endpoint = m
                .get("endpointUrl")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.contains("127.0.0.1") && !s.contains("localhost"))
                .map(ToString::to_string)
                .or_else(|| zt_lan_url.clone())
                .or_else(|| zt_ts_url.clone());
            let route_summary = st.runtime.route_summary_json(dev_id, Some(&zt_machines));
            nodes.push(json!({
                "nodeId": dev_id,
                "nickname": nick,
                "displayName": display_name,
                "isSelf": false,
                "role": "local_president",
                "online": true,
                "hasHumanAgent": has_ha,
                "endpointUrl": zt_endpoint,
                "lanUrl": zt_lan_url,
                "tailscaleUrl": zt_ts_url,
                "routeSummary": route_summary,
                "daemonVersion": Value::Null,
                "os": m.get("platform").or_else(|| m.get("os")).and_then(|v| v.as_str()).unwrap_or("unknown"),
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
    _endpoint_url: Option<&str>,
) -> Option<Value> {
    let routed = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        st.runtime.execute_routed_node_http(
            node_id,
            "GET",
            "/api/system/metrics",
            None,
            &BTreeMap::new(),
            &[],
            0,
        ),
    )
    .await
    .ok()?
    .ok()?;
    if routed.status >= 200 && routed.status < 300 {
        serde_json::from_slice::<Value>(&routed.body).ok()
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
    let (self_lan_url, self_ts_url, _) = st.runtime.local_network_endpoints();
    out.push(json!({
        "nodeId": cluster.local_node_id,
        "nickname": self_nick,
        "displayName": self_nick.as_deref().unwrap_or(&cluster.local_node_id),
        "isSelf": true,
        "role": role_str(cluster.role),
        "online": true,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "lanUrl": self_lan_url,
        "tailscaleUrl": self_ts_url,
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
            let has_ha = m
                .get("hasHumanAgent")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if is_local
                || !online
                || !has_ha
                || dev_id.is_empty()
                || !seen_ids.insert(dev_id.to_string())
            {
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
                display_name: nick
                    .as_deref()
                    .or(short_dev_name)
                    .unwrap_or(dev_id)
                    .to_string(),
                nickname: nick,
                role: "local_president",
                online: true,
                os: m
                    .get("os")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string(),
                arch: m
                    .get("arch")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string(),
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
                fetch_remote_node_metrics(&st_clone, &cand.node_id, cand.endpoint_url.as_deref())
                    .await
            } else {
                None
            };
            let metrics_val = live
                .as_ref()
                .and_then(|v| v.get("metrics").cloned())
                .or_else(|| {
                    cand.cached_metrics
                        .and_then(|m| serde_json::to_value(m).ok())
                })
                .unwrap_or(Value::Null);
            let power_val = live
                .as_ref()
                .and_then(|v| v.get("powerMode").cloned())
                .or_else(|| cand.cached_power.and_then(|p| serde_json::to_value(p).ok()))
                .unwrap_or(Value::Null);
            let throttle_val = live
                .as_ref()
                .and_then(|v| v.get("throttle").cloned())
                .or_else(|| {
                    cand.cached_throttle
                        .and_then(|t| serde_json::to_value(t).ok())
                })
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
        .unwrap_or_else(|| st.runtime.data_root().join("ui"));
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

/// Extracts `scheme://host[:port]` from an absolute download URL for sibling release endpoints.
pub(super) fn origin_base_from_url(raw: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(raw.trim()).ok()?;
    let host = parsed.host_str()?;
    let mut base = format!("{}://{}", parsed.scheme(), host);
    if let Some(port) = parsed.port() {
        base.push(':');
        base.push_str(&port.to_string());
    }
    Some(base)
}

/// Downloads the upstream V2 static UI bundle (HTML/CSS/WASM + manifest) into `dest_dir/v2`.
/// Returns `Ok(false)` when the upstream node is headless or has no V2 UI to deliver.
pub(super) async fn fetch_remote_ui_bundle_to(
    base_url: &str,
    dest_dir: &std::path::Path,
) -> Result<bool, String> {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("empty UI bundle base url".to_string());
    }
    let client = proxy_http_client();
    let manifest_url = format!("{base}/v2/ui-version.json");
    let manifest_resp = client
        .get(&manifest_url)
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| format!("fetch {manifest_url} failed: {e}"))?;
    if manifest_resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(false);
    }
    if !manifest_resp.status().is_success() {
        return Err(format!("fetch {manifest_url} returned HTTP {}", manifest_resp.status()));
    }
    let manifest_text = manifest_resp
        .text()
        .await
        .map_err(|e| format!("read {manifest_url} failed: {e}"))?;
    let manifest: Value = serde_json::from_str(&manifest_text)
        .map_err(|e| format!("invalid ui-version.json from {manifest_url}: {e}"))?;
    let build_id = manifest
        .get("buildId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("ui-version.json from {manifest_url} missing buildId"))?
        .to_string();
    let assets = crate::ui_bundle::bundle_assets_from_manifest(&manifest).map_err(|err| {
        format!("ui-version.json from {manifest_url} has an invalid bundleAssets map: {err}")
    })?;
    let v2_dir = dest_dir.join("v2");
    std::fs::create_dir_all(&v2_dir)
        .map_err(|e| format!("create_dir_all {} failed: {e}", v2_dir.display()))?;
    std::fs::write(v2_dir.join("ui-version.json"), manifest_text.as_bytes())
        .map_err(|e| format!("write ui-version.json failed: {e}"))?;
    for asset in &assets {
        let rel = asset.rel.as_str();
        if rel == "ui-version.json" {
            continue;
        }
        let url = format!("{base}/v2/{rel}?v={build_id}");
        let resp = client
            .get(&url)
            .timeout(std::time::Duration::from_secs(60))
            .send()
            .await
            .map_err(|e| format!("fetch {url} failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("fetch {url} returned HTTP {}", resp.status()));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("read {url} failed: {e}"))?;
        if bytes.is_empty() {
            return Err(format!("ui bundle asset v2/{rel} is empty"));
        }
        if let Some(declared) = asset.bytes.filter(|declared| bytes.len() as u64 != *declared) {
            return Err(format!(
                "ui bundle asset v2/{rel} size {} != manifest {declared}",
                bytes.len()
            ));
        }
        if rel.ends_with(".wasm") && bytes.len() < 50_000 {
            return Err(format!(
                "ui bundle wasm asset v2/{rel} unexpectedly small: {} bytes",
                bytes.len()
            ));
        }
        if rel == "index.html" && !bytes.windows(5).any(|w| w == b"<html") {
            return Err("ui bundle index.html is malformed".to_string());
        }
        let dest = v2_dir.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create_dir_all {} failed: {e}", parent.display()))?;
        }
        std::fs::write(&dest, &bytes)
            .map_err(|e| format!("write v2/{rel} failed: {e}"))?;
    }
    Ok(true)
}

#[cfg(test)]
mod ui_bundle_fetch_tests {
    use super::fetch_remote_ui_bundle_to;
    use std::collections::HashMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn serve_bundle_routes(
        listener: tokio::net::TcpListener,
        routes: HashMap<String, Vec<u8>>,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0u8; 4096];
                let n = match socket.read(&mut buf).await {
                    Ok(n) => n,
                    Err(_) => continue,
                };
                let request = String::from_utf8_lossy(&buf[..n]);
                let target = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let path = target.split('?').next().unwrap_or(target);
                match routes.get(path) {
                    Some(body) => {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        socket
                            .write_all(header.as_bytes())
                            .await
                            .expect("write bundle response header");
                        socket.write_all(body).await.expect("write bundle response body");
                    }
                    None => {
                        socket
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await
                            .expect("write 404 response");
                    }
                }
                socket.shutdown().await.expect("shutdown test socket");
            }
        })
    }

    #[tokio::test]
    async fn fetch_remote_ui_bundle_writes_nested_manifest_assets() {
        let index_body = b"<html>react v2</html>".to_vec();
        let js_body = b"console.log(1)".to_vec();
        let manifest = format!(
            r#"{{"uiVersion":"2.1.0-react","apiVersion":"1.1.0","compatibleApiRange":">=1.0.0 <2.0.0","buildId":"0123456789abcdef","bundleAssets":{{"index.html":{{"bytes":{}}},"assets/app-abc123.js":{{"bytes":{}}}}}}}"#,
            index_body.len(),
            js_body.len()
        );
        let mut routes = HashMap::new();
        routes.insert("/v2/ui-version.json".to_string(), manifest.into_bytes());
        routes.insert("/v2/index.html".to_string(), index_body);
        routes.insert("/v2/assets/app-abc123.js".to_string(), js_body);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = serve_bundle_routes(listener, routes).await;

        let dest = std::env::temp_dir().join(format!(
            "ha-ui-fetch-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let pulled = fetch_remote_ui_bundle_to(&format!("http://{addr}"), &dest)
            .await
            .expect("nested manifest fetch");
        assert!(pulled, "nested manifest bundle must be pulled");
        assert_eq!(
            std::fs::read(dest.join("v2/assets/app-abc123.js")).expect("nested asset"),
            b"console.log(1)"
        );
        assert_eq!(
            std::fs::read(dest.join("v2/index.html")).expect("index"),
            b"<html>react v2</html>"
        );
        assert!(dest.join("v2/ui-version.json").is_file());

        if dest.exists() {
            std::fs::remove_dir_all(&dest).expect("cleanup temp ui dir");
        }
        server.abort();
    }

    #[tokio::test]
    async fn fetch_remote_ui_bundle_rejects_escaping_manifest_paths() {
        let manifest = r#"{"uiVersion":"2.1.0-react","apiVersion":"1.1.0","compatibleApiRange":">=1.0.0 <2.0.0","buildId":"0123456789abcdef","bundleAssets":{"index.html":{"bytes":18},"../escape.js":{"bytes":1}}}"#;
        let mut routes = HashMap::new();
        routes.insert("/v2/ui-version.json".to_string(), manifest.as_bytes().to_vec());
        routes.insert("/v2/index.html".to_string(), b"<html>react</html>".to_vec());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = serve_bundle_routes(listener, routes).await;

        let dest = std::env::temp_dir().join(format!(
            "ha-ui-fetch-bad-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let err = fetch_remote_ui_bundle_to(&format!("http://{addr}"), &dest)
            .await
            .expect_err("escaping manifest path must be rejected");
        assert!(err.contains("invalid bundleAssets"), "{err}");
        assert!(!dest.join("escape.js").exists());
        assert!(!dest.join("v2/escape.js").exists());

        if dest.exists() {
            std::fs::remove_dir_all(&dest).expect("cleanup temp ui dir");
        }
        server.abort();
    }
}
