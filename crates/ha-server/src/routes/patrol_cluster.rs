use super::api_error;
use crate::AppState;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

fn json_ok_or_status<T: serde::Serialize, E: std::fmt::Display>(
    res: Result<T, E>,
    err_status: StatusCode,
) -> Response {
    match res {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => api_error(err_status, e.to_string()),
    }
}

pub async fn post_cluster_envelope(
    State(st): State<AppState>,
    Json(env): Json<ha_operators::cluster_op::ClusterEnvelope>,
) -> Response {
    json_ok_or_status(st.runtime.receive_cluster_envelope(env), StatusCode::CONFLICT)
}

pub async fn post_cluster_provider_error(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    match serde_json::from_value::<ha_runtime::cluster::ProviderErrorReport>(body) {
        Ok(report) => json_ok_or_status(
            st.runtime.receive_provider_error_report(report),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        Err(e) => api_error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

fn disabled_in_ultra_low_power(plugin_id: &str) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({
            "ok": false,
            "error": "disabled_in_ultra_low_power",
            "plugin": plugin_id,
        })),
    )
        .into_response()
}

pub async fn post_qqbot_inbound(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    if !st.runtime.is_peripheral_plugin_allowed("qqbot") {
        return disabled_in_ultra_low_power("qqbot");
    }
    match serde_json::from_value::<ha_runtime::plugins::QqbotInboundPayload>(body) {
        Ok(payload) => json_ok_or_status(
            st.runtime.qqbot_receive_inbound(payload).await,
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        Err(e) => api_error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

pub async fn get_browser_nodes(State(st): State<AppState>) -> Response {
    if !st.runtime.is_peripheral_plugin_allowed("browser_bridge") {
        return disabled_in_ultra_low_power("browser_bridge");
    }
    Json(st.runtime.browser_list_nodes().await).into_response()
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
    if !st.runtime.is_peripheral_plugin_allowed("browser_bridge") {
        return disabled_in_ultra_low_power("browser_bridge");
    }
    json_ok_or_status(
        st.runtime.browser_exec(body.device.as_deref(), body.req).await,
        StatusCode::BAD_GATEWAY,
    )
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
    if !st.runtime.is_peripheral_plugin_allowed("browser_bridge") {
        return disabled_in_ultra_low_power("browser_bridge");
    }
    match st
        .runtime
        .browser_send_takeover_intent(body.device.as_deref(), body.intent)
        .await
    {
        Ok(val) => {
            st.runtime.record_successful_request();
            Json(val).into_response()
        }
        Err(err) => api_error(StatusCode::BAD_REQUEST, err),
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
    if !st.runtime.is_peripheral_plugin_allowed("browser_bridge") {
        return disabled_in_ultra_low_power("browser_bridge");
    }
    let req = ha_operators::browser_bridge_op::BrowserFrameRequest {
        request_id: format!("bfrm-{}", uuid::Uuid::new_v4()),
        session_id: q.session_id,
        quality: q.quality,
    };
    json_ok_or_status(
        st.runtime.browser_capture_frame(q.device.as_deref(), req).await,
        StatusCode::BAD_GATEWAY,
    )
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
    if !st.runtime.is_peripheral_plugin_allowed("browser_bridge") {
        return disabled_in_ultra_low_power("browser_bridge");
    }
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
        Err(err) => api_error(StatusCode::BAD_GATEWAY, err),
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
    super::json_ok_or_bad_request(st.runtime.receive_project_patrol_event(
        &project_id,
        job_id.as_deref(),
        payload,
    ))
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
            api_error(code, msg)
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

pub async fn get_zterm_status(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.zterm_status().await)
}

pub async fn get_zterm_machines(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.zterm_list_machines().await)
}

pub async fn post_zterm_login(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let relay_url = body.get("relayBaseUrl").and_then(Value::as_str);
    let username = body
        .get("username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let password = body.get("password").and_then(Value::as_str).unwrap_or("");
    match st.runtime.zterm_login(relay_url, username, password).await {
        Ok(val) => {
            let _req_count = st.runtime.record_successful_request();
            Json(val).into_response()
        }
        Err(err) => api_error(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

pub async fn post_zterm_logout(State(st): State<AppState>) -> Response {
    match st.runtime.zterm_logout().await {
        Ok(val) => {
            let _req_count = st.runtime.record_successful_request();
            Json(val).into_response()
        }
        Err(err) => api_error(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

pub async fn post_zterm_exec(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let device = body
        .get("device")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let command = body
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if device.is_empty() || command.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "zterm exec requires non-empty `device` and `command`",
        );
    }
    let session = body.get("session").and_then(Value::as_str);
    let cwd = body.get("cwd").and_then(Value::as_str);
    let ttl = body.get("ttl").and_then(Value::as_str);
    let timeout_secs = body
        .get("timeoutSecs")
        .or_else(|| body.get("timeoutSec"))
        .and_then(Value::as_u64);
    let use_sudo = body
        .get("useSudo")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    match st
        .runtime
        .zterm_exec_direct(&device, &command, session, cwd, ttl, timeout_secs, use_sudo)
        .await
    {
        Ok(val) => {
            let _req_count = st.runtime.record_successful_request();
            Json(val).into_response()
        }
        Err(err) => api_error(StatusCode::BAD_REQUEST, err),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZTermPeerExecBody {
    pub command: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub timeout_sec: Option<u64>,
}

/// Peer-authenticated execution endpoint (`POST /api/zterm/peer-exec`).
/// Fail-closed: non-loopback or proxied calls must present a matching Bearer token
/// (cluster secret, standalone ZTerm `accessToken`, or daemon `local_token`) or
/// `X-HA-Cluster-Secret`.
pub(super) fn verify_inbound_peer_auth(
    st: &AppState,
    connect_info: Option<&axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: &axum::http::HeaderMap,
) -> Result<&'static str, Response> {
    let bearer = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim_start().strip_prefix("Bearer "));
    let cluster_secret_hdr = headers
        .get("x-ha-cluster-secret")
        .and_then(|v| v.to_str().ok());
    let has_proxy_header = headers.contains_key("x-forwarded-for")
        || headers.contains_key("x-real-ip")
        || headers.contains_key("x-ha-proxy-hop");
    let is_strict_loopback =
        !has_proxy_header && connect_info.is_some_and(|ci| ci.0.ip().is_loopback());

    st.runtime
        .verify_peer_exec_auth(bearer, cluster_secret_hdr, is_strict_loopback)
        .map_err(|code| {
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({
                    "ok": false,
                    "error": "peer authentication failed",
                    "code": code,
                })),
            )
                .into_response()
        })
}

fn vscreen_http_response(status: u16, mut val: Value, auth_method: &'static str) -> Response {
    if let Some(obj) = val.as_object_mut() {
        obj.entry("authMethod".to_string())
            .or_insert_with(|| json!(auth_method));
    }
    let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, Json(val)).into_response()
}

pub async fn post_zterm_peer_exec(
    State(st): State<AppState>,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<ZTermPeerExecBody>,
) -> Response {
    let auth_method = match verify_inbound_peer_auth(&st, connect_info.as_ref(), &headers) {
        Ok(method) => method,
        Err(resp) => return resp,
    };

    match st
        .runtime
        .zterm_handle_peer_exec(
            &body.command,
            body.cwd.as_deref(),
            body.timeout_secs.or(body.timeout_sec),
        )
        .await
    {
        Ok(mut val) => {
            if let Some(obj) = val.as_object_mut() {
                obj.insert("authMethod".into(), json!(auth_method));
            }
            let _req_count = st.runtime.record_successful_request();
            Json(val).into_response()
        }
        Err(err) => api_error(StatusCode::BAD_REQUEST, err),
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VScreenStatusQuery {
    pub target_device: Option<String>,
}

pub async fn get_vscreen_status(
    State(st): State<AppState>,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: axum::http::HeaderMap,
    Query(q): Query<VScreenStatusQuery>,
) -> Response {
    let auth_method = match verify_inbound_peer_auth(&st, connect_info.as_ref(), &headers) {
        Ok(method) => method,
        Err(resp) => return resp,
    };
    let is_remote = auth_method != "loopback";
    let (status, val) = st
        .runtime
        .vscreen_status(q.target_device.as_deref(), is_remote)
        .await;
    vscreen_http_response(status, val, auth_method)
}

pub async fn post_vscreen_create(
    State(st): State<AppState>,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let auth_method = match verify_inbound_peer_auth(&st, connect_info.as_ref(), &headers) {
        Ok(method) => method,
        Err(resp) => return resp,
    };
    let is_remote = auth_method != "loopback";
    let (status, val) = st.runtime.vscreen_create(body, is_remote).await;
    vscreen_http_response(status, val, auth_method)
}

pub async fn post_vscreen_destroy(
    State(st): State<AppState>,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let auth_method = match verify_inbound_peer_auth(&st, connect_info.as_ref(), &headers) {
        Ok(method) => method,
        Err(resp) => return resp,
    };
    let is_remote = auth_method != "loopback";
    let (status, val) = st.runtime.vscreen_destroy(body, is_remote).await;
    vscreen_http_response(status, val, auth_method)
}

pub async fn post_vscreen_launch(
    State(st): State<AppState>,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let auth_method = match verify_inbound_peer_auth(&st, connect_info.as_ref(), &headers) {
        Ok(method) => method,
        Err(resp) => return resp,
    };
    let is_remote = auth_method != "loopback";
    let (status, val) = st.runtime.vscreen_launch_app(body, is_remote).await;
    vscreen_http_response(status, val, auth_method)
}

pub async fn post_vscreen_observe(
    State(st): State<AppState>,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let auth_method = match verify_inbound_peer_auth(&st, connect_info.as_ref(), &headers) {
        Ok(method) => method,
        Err(resp) => return resp,
    };
    let is_remote = auth_method != "loopback";
    let (status, val) = st.runtime.vscreen_observe(body, is_remote).await;
    vscreen_http_response(status, val, auth_method)
}

pub async fn post_vscreen_act(
    State(st): State<AppState>,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let auth_method = match verify_inbound_peer_auth(&st, connect_info.as_ref(), &headers) {
        Ok(method) => method,
        Err(resp) => return resp,
    };
    let is_remote = auth_method != "loopback";
    let (status, val) = st.runtime.vscreen_act(body, is_remote).await;
    vscreen_http_response(status, val, auth_method)
}

