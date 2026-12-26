//! Axum HTTP/SSE reverse proxy and `/api/guardian/*` control endpoints.

use super::audit::read_audit_events_tail;
use super::supervisor::GuardianState;
use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use ha_operators::guardian_op::{
    resolve_guardian_request_route, GuardianSlot, GuardianTargetRoute,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

#[derive(Clone)]
pub struct GuardianAppState {
    pub inner: Arc<RwLock<GuardianState>>,
    pub proxy_client: reqwest::Client,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventsQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanaryBody {
    pub binary_path: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub promote: bool,
    #[serde(default)]
    pub probation_secs: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RollbackBody {
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchBody {
    pub target: String,
    #[serde(default = "default_get")]
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub body: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SealBedrockBody {
    #[serde(default)]
    pub confirm: bool,
    #[serde(default)]
    pub binary_path: Option<String>,
    #[serde(default)]
    pub from_current: bool,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub ultra_low_power: Option<bool>,
    #[serde(default)]
    pub safe_backup_provider: Option<ha_config::SafeBackupProviderConfig>,
}

fn default_get() -> String {
    "GET".to_string()
}

pub fn build_guardian_router(state: GuardianAppState) -> Router {
    Router::new()
        .route("/api/guardian/status", get(get_guardian_status))
        .route("/api/guardian/events", get(get_guardian_events))
        .route("/api/guardian/canary", post(post_guardian_canary))
        .route("/api/guardian/commit", post(post_guardian_commit))
        .route("/api/guardian/rollback", post(post_guardian_rollback))
        .route("/api/guardian/dispatch", post(post_guardian_dispatch))
        .route("/api/guardian/seal-bedrock", post(post_guardian_seal_bedrock))
        .fallback(proxy_fallback)
        .with_state(state)
}

async fn get_guardian_status(State(st): State<GuardianAppState>) -> Json<Value> {
    let snap = st.inner.read().await.status_snapshot();
    Json(serde_json::to_value(snap).unwrap_or_else(|_| json!({ "ok": false })))
}

async fn get_guardian_events(
    State(st): State<GuardianAppState>,
    Query(q): Query<EventsQuery>,
) -> Json<Value> {
    let data_root = st.inner.read().await.cfg.data_root.clone();
    let events = read_audit_events_tail(&data_root, q.limit.unwrap_or(50));
    Json(json!({ "ok": true, "events": events }))
}

async fn post_guardian_canary(
    State(st): State<GuardianAppState>,
    Json(body): Json<CanaryBody>,
) -> Response {
    let mut guard = st.inner.write().await;
    match guard
        .run_canary(
            &PathBuf::from(body.binary_path.trim()),
            body.version.as_deref(),
            body.promote,
            body.probation_secs,
        )
        .await
    {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

async fn post_guardian_commit(State(st): State<GuardianAppState>) -> Response {
    let mut guard = st.inner.write().await;
    match guard.commit_probation() {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(err) => (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

async fn post_guardian_rollback(
    State(st): State<GuardianAppState>,
    body: Option<Json<RollbackBody>>,
) -> Response {
    let rb = body.map(|b| b.0).unwrap_or(RollbackBody {
        target: None,
        reason: None,
    });
    let mut guard = st.inner.write().await;
    match guard
        .rollback_active(
            rb.target.as_deref(),
            rb.reason.as_deref().unwrap_or("manual_guardian_rollback"),
        )
        .await
    {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

async fn post_guardian_seal_bedrock(
    State(st): State<GuardianAppState>,
    Json(body): Json<SealBedrockBody>,
) -> Response {
    if !body.confirm {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": "seal-bedrock requires explicit confirm=true"
            })),
        )
            .into_response();
    }
    let guard = st.inner.read().await;
    let bin_buf = body.binary_path.as_deref().map(PathBuf::from);
    let from_current = body.from_current || bin_buf.is_none();
    let ultra = body.ultra_low_power.unwrap_or(guard.cfg.ultra_low_power);
    match super::seal_bedrock(
        &guard.cfg.data_root,
        bin_buf.as_deref(),
        from_current,
        None,
        guard.cfg.active_port,
        body.version.as_deref(),
        ultra,
        body.safe_backup_provider.as_ref(),
    ) {
        Ok(meta) => {
            guard.record_event(
                "bedrock_sealed",
                Some(GuardianSlot::Bedrock),
                body.version,
                meta.get("safeBackupProvider")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                Some(200),
                None,
                meta.get("binaryPath")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                None,
            );
            (StatusCode::OK, Json(json!({ "ok": true, "bedrock": meta }))).into_response()
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

async fn post_guardian_dispatch(
    State(st): State<GuardianAppState>,
    Json(body): Json<DispatchBody>,
) -> Response {
    let started = Instant::now();
    let (port, rel_id) = {
        let mut guard = st.inner.write().await;
        match guard.ensure_dispatch_port(&body.target).await {
            Ok(pair) => pair,
            Err(err) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "ok": false, "error": err })),
                )
                    .into_response();
            }
        }
    };
    let path = if body.path.starts_with('/') {
        body.path.clone()
    } else {
        format!("/{}", body.path)
    };
    let url = format!("http://127.0.0.1:{port}{path}");
    let method = reqwest::Method::from_bytes(body.method.trim().to_ascii_uppercase().as_bytes())
        .unwrap_or(reqwest::Method::GET);
    let mut req = st.proxy_client.request(method, &url).timeout(Duration::from_secs(30));
    if let Some(payload) = body.body {
        req = req.json(&payload);
    }
    let resp = req.send().await;
    let latency_ms = started.elapsed().as_millis() as u64;
    match resp {
        Ok(r) => {
            let status = r.status();
            let val = r
                .json::<Value>()
                .await
                .unwrap_or_else(|_| json!({ "status": status.as_u16() }));
            st.inner.read().await.record_event(
                "versioned_dispatch",
                Some(if body.target.eq_ignore_ascii_case("active") {
                    GuardianSlot::Active
                } else {
                    GuardianSlot::Candidate
                }),
                Some(rel_id.clone()),
                None,
                Some(status.as_u16()),
                Some(latency_ms),
                Some(format!("{} {}", body.method, path)),
                None,
            );
            (
                StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::OK),
                Json(json!({
                    "ok": status.is_success(),
                    "targetReleaseId": rel_id,
                    "latencyMs": latency_ms,
                    "status": status.as_u16(),
                    "response": val,
                })),
            )
                .into_response()
        }
        Err(err) => {
            st.inner.read().await.record_event(
                "versioned_dispatch_failed",
                Some(GuardianSlot::Candidate),
                Some(rel_id),
                None,
                None,
                Some(latency_ms),
                Some(err.to_string()),
                None,
            );
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "ok": false, "error": err.to_string() })),
            )
                .into_response()
        }
    }
}

async fn proxy_fallback(State(st): State<GuardianAppState>, req: Request) -> Response {
    let path_and_query = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| "/".to_string());
    let path_only = req.uri().path().to_string();
    let target_hdr = req
        .headers()
        .get("x-ha-runtime-target")
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);
    let route = resolve_guardian_request_route(&path_only, target_hdr.as_deref());

    let (target_port, target_rel_id, is_custom_target) = match route {
        GuardianTargetRoute::GuardianLocal => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": "unknown guardian endpoint" })),
            )
                .into_response();
        }
        GuardianTargetRoute::Active => {
            let guard = st.inner.read().await;
            (
                guard.cfg.active_port,
                guard
                    .active
                    .as_ref()
                    .map(|c| c.release_id.clone())
                    .unwrap_or_else(|| "active".into()),
                false,
            )
        }
        GuardianTargetRoute::Candidate => {
            let mut guard = st.inner.write().await;
            match guard.ensure_dispatch_port("candidate").await {
                Ok((p, id)) => (p, id, true),
                Err(err) => {
                    return (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({ "ok": false, "error": err })),
                    )
                        .into_response();
                }
            }
        }
        GuardianTargetRoute::Bedrock => {
            let mut guard = st.inner.write().await;
            match guard.ensure_dispatch_port("bedrock").await {
                Ok((p, id)) => (p, id, true),
                Err(err) => {
                    return (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({ "ok": false, "error": err })),
                    )
                        .into_response();
                }
            }
        }
        GuardianTargetRoute::NamedRelease(name) => {
            let mut guard = st.inner.write().await;
            match guard.ensure_dispatch_port(&name).await {
                Ok((p, id)) => (p, id, true),
                Err(err) => {
                    return (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({ "ok": false, "error": err })),
                    )
                        .into_response();
                }
            }
        }
    };

    let upstream_url = format!("http://127.0.0.1:{target_port}{path_and_query}");
    let method = req.method().clone();
    let req_headers = req.headers().clone();
    let is_sse = path_only == "/api/events"
        || path_only == "/acp/events"
        || req_headers
            .get(header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|a| a.contains("text/event-stream"));

    let mut out_req = st
        .proxy_client
        .request(method.clone(), &upstream_url);
    for (k, v) in &req_headers {
        if *k == header::HOST || *k == header::CONTENT_LENGTH {
            continue;
        }
        out_req = out_req.header(k, v);
    }
    if !is_sse {
        let body_bytes = match axum::body::to_bytes(req.into_body(), 16 * 1024 * 1024).await {
            Ok(b) => b,
            Err(err) => {
                return (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    Json(json!({ "ok": false, "error": err.to_string() })),
                )
                    .into_response();
            }
        };
        if !body_bytes.is_empty() {
            out_req = out_req.body(body_bytes);
        }
    }

    let started = Instant::now();
    let upstream_resp = match out_req.send().await {
        Ok(r) => r,
        Err(err) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({
                    "ok": false,
                    "error": format!("guardian upstream unreachable: {err}"),
                    "targetReleaseId": target_rel_id,
                })),
            )
                .into_response();
        }
    };

    let status = StatusCode::from_u16(upstream_resp.status().as_u16())
        .unwrap_or(StatusCode::BAD_GATEWAY);
    let resp_headers = upstream_resp.headers().clone();

    if is_custom_target {
        st.inner.read().await.record_event(
            "versioned_dispatch",
            Some(GuardianSlot::Candidate),
            Some(target_rel_id.clone()),
            None,
            Some(status.as_u16()),
            Some(started.elapsed().as_millis() as u64),
            Some(format!("{method} {path_only}")),
            None,
        );
    }

    // Merge guardian summary metadata into `/api/health` while preserving upstream payload.
    if path_only == "/api/health" && status.is_success() {
        if let Ok(mut v) = upstream_resp.json::<Value>().await {
            let snap = st.inner.read().await.status_snapshot();
            if let Some(obj) = v.as_object_mut() {
                obj.insert(
                    "guardian".into(),
                    json!({
                        "activeSlot": snap.active_slot,
                        "activeReleaseId": snap.active_release_id,
                        "inProbation": snap.in_probation,
                        "probationRemainingSecs": snap.probation_remaining_secs,
                        "bedrockAvailable": snap.bedrock_available,
                        "rollbackCount": snap.rollback_count,
                        "usingBedrockConfig": snap.active_using_bedrock_config,
                        "routedReleaseId": target_rel_id,
                    }),
                );
            }
            return (status, Json(v)).into_response();
        }
        return (status, Json(json!({ "ok": true }))).into_response();
    }

    let mut builder = Response::builder().status(status);
    for (k, v) in &resp_headers {
        if *k == header::TRANSFER_ENCODING || *k == header::CONNECTION || *k == header::CONTENT_LENGTH {
            continue;
        }
        builder = builder.header(k, v);
    }
    if let Ok(val) = HeaderValue::from_str(&target_rel_id) {
        builder = builder.header("x-ha-runtime-served-by", val);
    }

    let stream = upstream_resp.bytes_stream().map(|item| {
        item.map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))
    });
    builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}
