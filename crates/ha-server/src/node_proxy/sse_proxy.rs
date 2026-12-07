use super::http_proxy::proxy_http_client;
use super::remote_mgmt::{
    default_true, post_daemon_upgrade, post_node_upgrade, DaemonUpgradeBody, PushNodeUpgradeBody,
};
use crate::AppState;
use ha_runtime::OrchestrationGateway;
use axum::body::{to_bytes, Body};
use axum::extract::{Path as AxumPath, Request, State};
use axum::http::{header, HeaderName, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ha_operators::zterm_bridge_op::ZTermHttpTunnelRequest;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::convert::Infallible;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

const MAX_PROXY_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_PROXY_HOPS: u8 = 2;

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
        st.runtime.advertised_endpoint()
    } else {
        cluster.peers.get(&node_id).and_then(|peer| {
            if peer.online {
                peer.endpoint_url.clone()
            } else {
                None
            }
        })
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
    let query = query_raw
        .as_deref()
        .map(|q| format!("?{q}"))
        .unwrap_or_default();
    let clean_rest = rest.trim_start_matches('/').to_string();

    // Transparent SSE stream proxy (direct HTTP when available, or ZTerm SSE envelope tunnel)
    if method == axum::http::Method::GET
        && (clean_rest == "api/events" || clean_rest == "acp/events")
    {
        let session_id = query_raw.as_deref().and_then(|q| {
            q.split('&').find_map(|pair| {
                let (k, v) = pair.split_once('=')?;
                if k == "sessionId" {
                    Some(v.to_string())
                } else {
                    None
                }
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
            Ok(ev) if ev.stream_id == sid_match => Some(Ok::<Event, Infallible>(
                Event::default().event(ev.event).data(ev.data),
            )),
            _ => None,
        });
        return Sse::new(stream)
            .keep_alive(KeepAlive::default())
            .into_response();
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
            for name in [
                "content-type",
                "accept",
                "authorization",
                "x-ha-node-id",
                "x-ha-principal",
            ] {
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
                        HeaderValue::from_str(&node_id)
                            .unwrap_or_else(|_| HeaderValue::from_static("unknown")),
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
    for name in [
        "content-type",
        "accept",
        "authorization",
        "x-ha-node-id",
        "x-ha-principal",
    ] {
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
    let mut info = crate::daemon::list_daemon_releases(st.runtime.data_root());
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
    let root = crate::daemon::releases_dir(st.runtime.data_root()).join("artifacts");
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
    let dest = artifact_binary_path(st.runtime.data_root(), &os, &arch);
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
    let path = artifact_binary_path(st.runtime.data_root(), &os, &arch);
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

/// Client-side update check: probes local/upstream release artifact catalog for current `(os, arch)`
/// and evaluates silent-update vs manual-consent policy.
pub async fn get_daemon_update_check(State(st): State<AppState>) -> Json<Value> {
    let policy = crate::daemon::detect_platform_update_policy();
    let releases = crate::daemon::list_daemon_releases(st.runtime.data_root());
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
