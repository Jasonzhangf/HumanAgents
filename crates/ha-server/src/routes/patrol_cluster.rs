use crate::AppState;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

pub async fn post_cluster_envelope(
    State(st): State<AppState>,
    Json(env): Json<ha_operators::cluster_op::ClusterEnvelope>,
) -> Response {
    match st.runtime.receive_cluster_envelope(env) {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::CONFLICT, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub async fn post_cluster_provider_error(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    match serde_json::from_value::<ha_runtime::cluster::ProviderErrorReport>(body) {
        Ok(report) => match st.runtime.receive_provider_error_report(report) {
            Ok(v) => (StatusCode::OK, Json(v)).into_response(),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
        },
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub async fn post_qqbot_send(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let text = body.get("text").and_then(|v| v.as_str());
    let image_path = body.get("imagePath").and_then(|v| v.as_str());
    let file_path = body.get("filePath").and_then(|v| v.as_str());
    let file_name = body.get("fileName").and_then(|v| v.as_str());
    super::json_ok_or_bad_request(st.runtime.qqbot_send(text, image_path, file_path, file_name).await)
}

pub async fn post_qqbot_inbound(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    match serde_json::from_value::<ha_runtime::qqbot::QqbotInboundPayload>(body) {
        Ok(payload) => match st.runtime.qqbot_receive_inbound(payload).await {
            Ok(v) => (StatusCode::OK, Json(v)).into_response(),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
        },
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub async fn get_browser_nodes(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.browser_list_nodes().await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserOpApiBody {
    #[serde(default)]
    device: Option<String>,
    #[serde(flatten)]
    req: ha_operators::browser_bridge_op::BrowserOpRequest,
}

pub async fn post_browser_op(
    State(st): State<AppState>,
    Json(body): Json<BrowserOpApiBody>,
) -> Response {
    match st.runtime.browser_exec(body.device.as_deref(), body.req).await {
        Ok(resp) => Json(resp).into_response(),
        Err(err) => (StatusCode::BAD_GATEWAY, Json(json!({ "ok": false, "error": err }))).into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTakeoverIntentApiBody {
    #[serde(default)]
    device: Option<String>,
    #[serde(flatten)]
    intent: ha_operators::browser_bridge_op::BrowserTakeoverIntentBody,
}

pub async fn post_browser_takeover_intent(
    State(st): State<AppState>,
    Json(body): Json<BrowserTakeoverIntentApiBody>,
) -> Response {
    match st
        .runtime
        .browser_send_takeover_intent(body.device.as_deref(), body.intent)
        .await
    {
        Ok(val) => {
            let _ = st.runtime.record_successful_request();
            Json(val).into_response()
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserFrameQuery {
    #[serde(default)]
    device: Option<String>,
    session_id: String,
    #[serde(default)]
    quality: Option<u8>,
}

pub async fn get_browser_frame(
    State(st): State<AppState>,
    Query(q): Query<BrowserFrameQuery>,
) -> Response {
    let req = ha_operators::browser_bridge_op::BrowserFrameRequest {
        request_id: format!("bfrm-{}", uuid::Uuid::new_v4()),
        session_id: q.session_id,
        quality: q.quality,
    };
    match st.runtime.browser_capture_frame(q.device.as_deref(), req).await {
        Ok(resp) => Json(resp).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserInputApiBody {
    #[serde(default)]
    device: Option<String>,
    session_id: String,
    event: ha_operators::browser_bridge_op::BrowserHumanInputEvent,
}

pub async fn post_browser_input(
    State(st): State<AppState>,
    Json(body): Json<BrowserInputApiBody>,
) -> Response {
    let req = ha_operators::browser_bridge_op::BrowserHumanInputRequest {
        request_id: format!("binp-{}", uuid::Uuid::new_v4()),
        session_id: body.session_id,
        event: body.event,
    };
    match st
        .runtime
        .browser_dispatch_human_input(body.device.as_deref(), req)
        .await
    {
        Ok(resp) if resp.locked => (StatusCode::LOCKED, Json(resp)).into_response(),
        Ok(resp) => Json(resp).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

/// Fixed per-project patrol receiving endpoint (`POST /api/patrol/{project_id}/receive`).
pub async fn post_patrol_project_receive(
    State(st): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    body: Option<Json<ha_runtime::patrol_jobs::PatrolTriggerPayload>>,
) -> Response {
    let payload = body.map(|b| b.0).unwrap_or_default();
    let job_id = payload.dedup_key.clone();
    match st
        .runtime
        .receive_project_patrol_event(&project_id, job_id.as_deref(), payload)
    {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolPoolQuery {
    pub source_id: Option<String>,
}

/// Decoupled external event ingest endpoint (`POST /api/patrol/events`).
/// Authenticates `X-Patrol-Token` and merges into the Event Pool (0 Token, zero direct wakeup).
pub async fn post_patrol_event(
    State(st): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(payload): Json<ha_runtime::patrol_pool::PatrolEventIngestPayload>,
) -> Response {
    let token = headers
        .get("x-patrol-token")
        .and_then(|v| v.to_str().ok())
        .or_else(|| {
            headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("Bearer "))
        });
    match st.runtime.ingest_patrol_event(token, payload) {
        Ok(v) => Json(v).into_response(),
        Err(e) => {
            let msg = e.to_string();
            let code = if msg.contains("鉴权失败") || msg.contains("未注册") {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::BAD_REQUEST
            };
            (code, Json(json!({ "ok": false, "error": msg }))).into_response()
        }
    }
}

pub async fn get_patrol_events(
    State(st): State<AppState>,
    Query(q): Query<PatrolPoolQuery>,
) -> Response {
    let events = st.runtime.list_patrol_event_pool(q.source_id.as_deref());
    Json(json!({ "ok": true, "events": events })).into_response()
}

