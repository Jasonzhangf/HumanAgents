use super::http_proxy::proxy_http_client;
use super::remote_mgmt::{
    default_true, post_daemon_upgrade, post_node_upgrade, DaemonUpgradeBody, PushNodeUpgradeBody,
};
use crate::AppState;
use ha_runtime::OrchestrationGateway;
use axum::body::{to_bytes, Body};
use axum::extract::{Path as AxumPath, Query, Request, State};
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
            Err(tokio_stream::wrappers::errors::BroadcastStreamRecvError::Lagged(skipped)) => {
                Some(Ok::<Event, Infallible>(
                    Event::default()
                        .event("snapshot")
                        .data(json!({ "lagged": skipped }).to_string()),
                ))
            }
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

fn artifact_meta_path(data_root: &std::path::Path, os: &str, arch: &str) -> std::path::PathBuf {
    crate::daemon::releases_dir(data_root)
        .join("artifacts")
        .join(format!("{os}-{arch}"))
        .join("metadata.json")
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutArtifactQuery {
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub release_id: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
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
                    let meta_json = std::fs::read_to_string(ent.path().join("metadata.json"))
                        .ok()
                        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
                    let mtime_secs = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let version = meta_json
                        .as_ref()
                        .and_then(|m| m.get("version").and_then(|v| v.as_str()))
                        .map(ToString::to_string)
                        .unwrap_or_else(|| format!("{}-{}", env!("CARGO_PKG_VERSION"), mtime_secs));
                    let release_id = meta_json
                        .as_ref()
                        .and_then(|m| m.get("releaseId").and_then(|v| v.as_str()))
                        .map(ToString::to_string);
                    let published_at = meta_json
                        .as_ref()
                        .and_then(|m| m.get("publishedAt").and_then(|v| v.as_u64()))
                        .unwrap_or(mtime_secs);
                    let notes = meta_json
                        .as_ref()
                        .and_then(|m| m.get("notes").and_then(|v| v.as_str()))
                        .map(ToString::to_string);
                    items.push(json!({
                        "platform": name,
                        "os": os,
                        "arch": arch,
                        "version": version,
                        "releaseId": release_id,
                        "publishedAt": published_at,
                        "notes": notes,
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
    Query(q): Query<PutArtifactQuery>,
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
    let published_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let version = q
        .version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("{}-{published_at}", env!("CARGO_PKG_VERSION")));
    let release_id = q
        .release_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("art-{version}-{published_at}"));
    let meta_val = json!({
        "os": os,
        "arch": arch,
        "version": version,
        "releaseId": release_id,
        "publishedAt": published_at,
        "notes": q.notes.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        "sizeBytes": bytes.len(),
    });
    let _ = std::fs::write(
        artifact_meta_path(st.runtime.data_root(), &os, &arch),
        serde_json::to_string_pretty(&meta_val).unwrap_or_default(),
    );
    Json(json!({
        "ok": true,
        "os": os,
        "arch": arch,
        "version": version,
        "releaseId": release_id,
        "publishedAt": published_at,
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
async fn get_daemon_update_check(State(st): State<AppState>) -> Json<Value> {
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
/// When `restart == false`, downloads and stages the latest release into `pendingRelease` on all
/// platforms without interrupting active reasoning (waiting for user to click "Restart to Update").
/// When `restart == true`, applies silently on Linux/OpenWrt and requires `force: true` on macOS/Android.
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
    if body.restart && decision == ha_operators::ota_op::OtaDecision::RequiresManualConsent && !body.force {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "decision": decision,
                "platformPolicy": policy,
                "error": format!(
                    "platform `{}` requires manual verification; pass `force: true` after user confirmation, or `restart: false` to stage without interrupting reasoning",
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

    if !body.restart {
        return post_daemon_update_stage(
            State(st),
            Json(StageUpdateBody {
                binary_path: None,
                download_url: Some(resolved_url),
                ui_dir: None,
                version: body.version,
                notes: None,
                source: Some("manual_pull".into()),
                published_at: None,
            }),
        )
        .await;
    }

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

/// Fetches upstream catalog candidates matching local `(os, arch)`.
/// Active CEO is the artifact publisher itself and NEVER auto-downloads from itself.
async fn fetch_upstream_candidates(
    runtime: &std::sync::Arc<ha_runtime::KernelRuntime>,
) -> Vec<ha_operators::ota_op::ArtifactReleaseCandidate> {
    if runtime.is_active_ceo_node() {
        return Vec::new();
    }
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let cluster = runtime.cluster_status();
    let upstream_base = runtime
        .config
        .ceo_url
        .clone()
        .or_else(|| {
            cluster
                .peers
                .values()
                .find(|p| Some(p.node_id.as_str()) == cluster.active_ceo_node_id.as_deref())
                .and_then(|p| p.endpoint_url.clone())
        });

    let Some(base) = upstream_base
        .as_deref()
        .map(str::trim)
        .map(|s| s.trim_end_matches('/'))
        .filter(|s| !s.is_empty())
    else {
        return Vec::new();
    };
    if let Some(self_url) = runtime
        .config
        .advertise_url
        .as_deref()
        .map(str::trim)
        .map(|s| s.trim_end_matches('/'))
        .filter(|s| !s.is_empty())
    {
        if base.eq_ignore_ascii_case(self_url) {
            return Vec::new();
        }
    }
    let catalog_url = format!("{base}/api/daemon/releases/artifacts");
    let Ok(resp) = proxy_http_client()
        .get(&catalog_url)
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await
    else {
        return Vec::new();
    };
    let Ok(val) = resp.json::<Value>().await else {
        return Vec::new();
    };
    let Some(arr) = val.get("artifacts").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter(|a| {
            a.get("os").and_then(|v| v.as_str()) == Some(os)
                && a.get("arch").and_then(|v| v.as_str()) == Some(arch)
        })
        .filter_map(|a| {
            let version = a.get("version").and_then(|v| v.as_str())?.trim().to_string();
            let dl_path = a
                .get("downloadPath")
                .and_then(|v| v.as_str())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("/api/daemon/releases/download/{os}/{arch}"));
            let download_url = if dl_path.starts_with("http://") || dl_path.starts_with("https://") {
                dl_path
            } else {
                format!("{base}/{}" , dl_path.trim_start_matches('/'))
            };
            Some(ha_operators::ota_op::ArtifactReleaseCandidate {
                version,
                release_id: a.get("releaseId").and_then(|v| v.as_str()).map(ToString::to_string),
                published_at: a.get("publishedAt").and_then(|v| v.as_u64()),
                download_url,
                size_bytes: a.get("sizeBytes").and_then(|v| v.as_u64()).unwrap_or(0),
                notes: a.get("notes").and_then(|v| v.as_str()).map(ToString::to_string),
            })
        })
        .collect()
}

/// Runs one WiFi-gated background OTA check & download cycle:
/// - Only downloads on `WifiOrWired` networks (never cellular/metered).
/// - Always selects the single latest candidate when multiple versions exist.
/// - Stages into `releases/pending/` without interrupting active inference, then broadcasts SSE `daemon.update_ready`.
pub async fn run_wifi_ota_auto_download_once(
    runtime: &std::sync::Arc<ha_runtime::KernelRuntime>,
) -> Option<ha_operators::ota_op::PendingReleaseEntry> {
    let network = tokio::task::spawn_blocking(crate::daemon::detect_network_transport)
        .await
        .unwrap_or(ha_operators::ota_op::NetworkTransportKind::Unknown);
    if !ha_operators::ota_op::should_auto_download_ota(network, true) {
        return None;
    }
    let candidates = fetch_upstream_candidates(runtime).await;
    if candidates.is_empty() {
        return None;
    }
    let releases = crate::daemon::list_daemon_releases(runtime.data_root());
    let cur_ver = releases
        .get("currentVersion")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"));
    let cur_rel_id = releases
        .get("currentReleaseId")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    let pending: Option<ha_operators::ota_op::PendingReleaseEntry> = releases
        .get("pendingRelease")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok());
    let best = ha_operators::ota_op::select_latest_artifact_candidate(
        &candidates,
        cur_ver,
        cur_rel_id.as_deref(),
        pending.as_ref(),
    )?
    .clone();

    let resp = proxy_http_client()
        .get(&best.download_url)
        .timeout(std::time::Duration::from_secs(120))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    if bytes.len() < 1024 {
        return None;
    }
    let tmp_bin = runtime.data_root().join("releases").join(format!(
        "wifi-ota-{}.bin",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    ));
    if let Some(parent) = tmp_bin.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::write(&tmp_bin, &bytes).is_err() {
        return None;
    }
    let staged = crate::daemon::stage_pending_release(
        runtime.data_root(),
        &tmp_bin,
        None,
        Some(&best.version),
        best.notes.as_deref(),
        "wifi_auto_download",
        best.published_at,
    );
    let _ = std::fs::remove_file(&tmp_bin);
    if let Ok(entry) = staged {
        runtime.broadcast_update(
            "daemon.update_ready",
            json!({
                "pendingUpdateReady": true,
                "pendingRelease": entry,
            }),
        );
        return Some(entry);
    }
    None
}

/// Authoritative UI status endpoint (`GET /api/daemon/update/status`) driving the top-bar
/// "Restart to Update ->" pill: reports staged pending release, WiFi eligibility, and live
/// running task count so the user chooses when to restart without interrupting reasoning.
pub async fn get_daemon_update_status(State(st): State<AppState>) -> Json<Value> {
    let releases = crate::daemon::list_daemon_releases(st.runtime.data_root());
    let policy = crate::daemon::detect_platform_update_policy();
    let network = tokio::task::spawn_blocking(crate::daemon::detect_network_transport)
        .await
        .unwrap_or(ha_operators::ota_op::NetworkTransportKind::Unknown);
    let pending_ready = releases
        .get("pendingUpdateReady")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let pending_release = releases.get("pendingRelease").cloned().unwrap_or(Value::Null);
    let current_version = releases
        .get("currentVersion")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"))
        .to_string();
    let cur_rel_id = releases
        .get("currentReleaseId")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    let active_running_tasks = st
        .runtime
        .list_tasks(None)
        .into_iter()
        .filter(|t| ha_operators::status_projection_op::is_live_task_status(t.snapshot.status))
        .count();
    Json(json!({
        "ok": true,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "currentVersion": current_version,
        "currentReleaseId": cur_rel_id,
        "pendingUpdateReady": pending_ready,
        "pendingRelease": pending_release,
        "networkKind": network,
        "wifiAutoDownloadEligible": ha_operators::ota_op::should_auto_download_ota(network, true),
        "activeRunningTasksCount": active_running_tasks,
        "platformPolicy": policy,
    }))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageUpdateBody {
    #[serde(default)]
    pub binary_path: Option<String>,
    #[serde(default)]
    pub download_url: Option<String>,
    #[serde(default)]
    pub ui_dir: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub published_at: Option<u64>,
}

/// Stages an OTA update into `<data_root>/releases/pending/` without restarting the running daemon
/// and immediately broadcasts `daemon.update_ready` to all connected clients.
pub async fn post_daemon_update_stage(
    State(st): State<AppState>,
    Json(body): Json<StageUpdateBody>,
) -> Response {
    let mut temp_file: Option<std::path::PathBuf> = None;
    let source_bin = if let Some(p) = body
        .binary_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        std::path::PathBuf::from(p)
    } else if let Some(url) = body
        .download_url
        .as_deref()
        .map(str::trim)
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
    {
        let resp = match proxy_http_client()
            .get(url)
            .timeout(std::time::Duration::from_secs(120))
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "ok": false, "error": format!("downloadUrl returned HTTP {}", r.status()) })),
                )
                    .into_response();
            }
            Err(e) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "ok": false, "error": format!("download failed: {e}") })),
                )
                    .into_response();
            }
        };
        let bytes = match resp.bytes().await {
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
        };
        let tmp = st.runtime.data_root().join("releases").join(format!(
            "stage-{}.bin",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));
        if let Some(parent) = tmp.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(&tmp, &bytes) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": format!("write temp binary failed: {e}") })),
            )
                .into_response();
        }
        temp_file = Some(tmp.clone());
        tmp
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "either `binaryPath` or `downloadUrl` is required" })),
        )
            .into_response();
    };

    let ui_path = body
        .ui_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from);
    let source = body.source.as_deref().unwrap_or("local_stage");
    let res = crate::daemon::stage_pending_release(
        st.runtime.data_root(),
        &source_bin,
        ui_path.as_deref(),
        body.version.as_deref(),
        body.notes.as_deref(),
        source,
        body.published_at,
    );
    if let Some(tmp) = temp_file {
        let _ = std::fs::remove_file(tmp);
    }
    match res {
        Ok(entry) => {
            st.runtime.broadcast_update(
                "daemon.update_ready",
                json!({
                    "pendingUpdateReady": true,
                    "pendingRelease": entry,
                }),
            );
            Json(json!({
                "ok": true,
                "pendingUpdateReady": true,
                "pendingRelease": entry,
                "restartScheduled": false,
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

/// Broadcasts `daemon.update_ready` over SSE after an external CLI `humanagent-rs daemon stage`.
pub async fn post_daemon_update_notify(State(st): State<AppState>) -> Json<Value> {
    let releases = crate::daemon::list_daemon_releases(st.runtime.data_root());
    let pending_ready = releases
        .get("pendingUpdateReady")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let pending_release = releases.get("pendingRelease").cloned().unwrap_or(Value::Null);
    if pending_ready {
        st.runtime.broadcast_update(
            "daemon.update_ready",
            json!({
                "pendingUpdateReady": true,
                "pendingRelease": pending_release,
            }),
        );
    }
    Json(json!({
        "ok": true,
        "notified": pending_ready,
        "pendingUpdateReady": pending_ready,
        "pendingRelease": pending_release,
    }))
}

/// User-triggered OTA apply & restart (`POST /api/daemon/update/apply-restart`):
/// Atomically activates the staged `pendingRelease` (binary + macOS bundle codesign + UI sync),
/// clears `pendingRelease`, and schedules a clean daemon self-restart.
pub async fn post_daemon_update_apply_restart(
    State(st): State<AppState>,
    body: Option<Json<Value>>,
) -> Response {
    let Some(expected_release_id) = body
        .as_ref()
        .and_then(|Json(body)| body.get("expectedReleaseId"))
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .map(str::to_owned)
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "缺少有效的更新版本标识。刷新页面后，请重新确认更新。" })),
        )
            .into_response();
    };
    let data_root = st.runtime.data_root().to_path_buf();
    let ui_root = st.ui_root.clone().unwrap_or_else(|| data_root.join("ui"));
    let applied = match tokio::task::spawn_blocking(move || {
        crate::daemon::apply_pending_release(&data_root, &ui_root, &expected_release_id)
    })
    .await
    {
        Ok(Ok(val)) => val,
        Ok(Err(err)) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": err })),
            )
                .into_response();
        }
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": format!("apply worker failed: {err}") })),
            )
                .into_response();
        }
    };
    let freeze = st
        .runtime
        .freeze_for_graceful_restart("ota_apply_restart", 3000)
        .await;
    st.runtime.broadcast_update(
        "daemon.restarting",
        json!({
            "reason": "ota_apply_restart",
            "applied": applied.get("applied").cloned().unwrap_or(Value::Null),
            "freeze": freeze,
        }),
    );
    let restart = crate::daemon::trigger_daemon_self_restart();
    Json(json!({
        "ok": true,
        "restarting": true,
        "applied": applied,
        "freeze": freeze,
        "restart": restart,
    }))
    .into_response()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn active_ceo_node_does_not_fetch_upstream_ota_candidates_from_itself() {
        let dir = std::env::temp_dir().join(format!(
            "ha-sse-proxy-ota-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            advertise_url: Some("http://127.0.0.1:1".into()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = ha_runtime::KernelRuntime::new(cfg, false);
        assert!(rt.is_active_ceo_node());
        assert!(fetch_upstream_candidates(&rt).await.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
