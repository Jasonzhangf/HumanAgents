use crate::AppState;
use ha_runtime::OrchestrationGateway;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

pub async fn get_cluster_status(State(st): State<AppState>) -> Json<Value> {
    Json(json!(st.runtime.cluster_status()))
}

pub async fn post_cluster_promote(State(st): State<AppState>) -> Json<Value> {
    let env = st.runtime.promote_local_to_active_ceo();
    Json(json!({
        "ok": true,
        "cluster": st.runtime.cluster_status(),
        "handover": env,
    }))
}

pub async fn post_cluster_envelope(
    State(st): State<AppState>,
    Json(env): Json<ha_operators::cluster_op::ClusterEnvelope>,
) -> Response {
    match st.runtime.receive_cluster_envelope(env) {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::CONFLICT, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClusterTicketDispatchReq {
    pub target_node_id: String,
    pub project_id: String,
    pub title: String,
    #[serde(default)]
    pub directive: String,
    pub parent_ticket_id: Option<String>,
    pub ticket_id: Option<String>,
}

pub async fn post_cluster_ticket_dispatch(
    State(st): State<AppState>,
    Json(req): Json<ClusterTicketDispatchReq>,
) -> Response {
    super::json_ok_or_bad_request(st.runtime.dispatch_cross_machine_ticket(
        &req.target_node_id,
        &req.project_id,
        &req.title,
        &req.directive,
        req.parent_ticket_id,
        req.ticket_id,
    ))
}

pub async fn post_cluster_ticket_receive(
    State(st): State<AppState>,
    Json(dispatch): Json<ha_operators::cluster_op::ClusterTicketDispatch>,
) -> Response {
    match st.runtime.receive_cross_machine_ticket_dispatch(dispatch) {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::CONFLICT, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub async fn post_cluster_ticket_report(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    if body.get("outbound").and_then(|v| v.as_bool()).unwrap_or(false) {
        let ticket_id = body.get("ticketId").and_then(|v| v.as_str()).unwrap_or("");
        let status = body.get("status").and_then(|v| v.as_str()).unwrap_or("completed");
        let summary = body.get("summary").and_then(|v| v.as_str()).unwrap_or("");
        let block_reason = body.get("blockReason").and_then(|v| v.as_str()).map(ToString::to_string);
        return super::json_ok_or_bad_request(st.runtime.send_cross_machine_ticket_report(ticket_id, status, summary, block_reason));
    }
    match serde_json::from_value::<ha_operators::cluster_op::ClusterTicketReport>(body) {
        Ok(report) => match st.runtime.receive_cross_machine_ticket_report(report) {
            Ok(v) => (StatusCode::OK, Json(v)).into_response(),
            Err(e) => (StatusCode::CONFLICT, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
        },
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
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

pub async fn get_qqbot_status(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.qqbot_status().await)
}

pub async fn get_qqbot_targets(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.qqbot_list_targets())
}

pub async fn post_qqbot_qr_start(State(st): State<AppState>) -> Response {
    super::json_ok_or_bad_request(st.runtime.qqbot_start_qr_pair().await)
}

pub async fn post_qqbot_qr_cancel(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.qqbot_cancel_qr_pair())
}

pub async fn post_qqbot_pair_code(State(st): State<AppState>) -> Response {
    let port = st.runtime.gateway_port();
    let _ = st.runtime.qqbot_start_gateway(port).await;
    match st.runtime.qqbot_generate_pair_code() {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

pub async fn post_qqbot_gateway_start(State(st): State<AppState>) -> Response {
    let port = st.runtime.gateway_port();
    super::json_ok_or_bad_request(st.runtime.qqbot_start_gateway(port).await)
}

pub async fn post_qqbot_gateway_stop(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.qqbot_stop_gateway())
}

pub async fn post_qqbot_select_bot(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let app_id = body.get("appId").and_then(|v| v.as_str()).unwrap_or("");
    let port = st.runtime.gateway_port();
    super::json_ok_or_bad_request(st.runtime.qqbot_select_bot(app_id, port).await)
}

pub async fn post_qqbot_remove_bot(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let app_id = body.get("appId").and_then(|v| v.as_str()).unwrap_or("");
    let port = st.runtime.gateway_port();
    super::json_ok_or_bad_request(st.runtime.qqbot_remove_bot(app_id, port).await)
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

pub async fn get_zterm_status(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.zterm_status().await)
}

pub async fn get_zterm_machines(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.zterm_list_machines().await)
}

pub async fn get_web_routes(State(st): State<AppState>) -> Json<Value> {
    Json(
        st.runtime
            .execute_web_search("api-web-routes", ha_types::DEFAULT_GLOBAL_PROJECT_ID, &json!({ "inspectRoutes": true }))
            .await,
    )
}

pub async fn post_web_search(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    Json(st.runtime.execute_web_search("api-web-search", ha_types::DEFAULT_GLOBAL_PROJECT_ID, &body).await)
}

pub async fn post_web_fetch(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    Json(st.runtime.execute_web_fetch("api-web-fetch", ha_types::DEFAULT_GLOBAL_PROJECT_ID, &body).await)
}

pub async fn post_web_cleanup(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.cleanup_web_search_resources().await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZTermLoginBody {
    #[serde(default)]
    relay_base_url: Option<String>,
    username: String,
    password: String,
}

pub async fn post_zterm_login(
    State(st): State<AppState>,
    Json(body): Json<ZTermLoginBody>,
) -> Response {
    match st
        .runtime
        .zterm_login(body.relay_base_url.as_deref(), &body.username, &body.password)
        .await
    {
        Ok(val) => {
            let _ = st.runtime.record_successful_request();
            Json(val).into_response()
        }
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err.to_string() }))).into_response(),
    }
}

pub async fn post_zterm_logout(State(st): State<AppState>) -> Response {
    match st.runtime.zterm_logout().await {
        Ok(val) => {
            let _ = st.runtime.record_successful_request();
            Json(val).into_response()
        }
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err.to_string() }))).into_response(),
    }
}

pub async fn get_browser_nodes(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.browser_list_nodes().await)
}

pub async fn get_browser_sessions(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.browser_list_local_sessions())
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolJobsQuery {
    project_id: Option<String>,
}

pub async fn get_patrol_jobs(
    State(st): State<AppState>,
    Query(q): Query<PatrolJobsQuery>,
) -> Json<Value> {
    let now_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let jobs: Vec<Value> = st
        .runtime
        .list_patrol_jobs(q.project_id.as_deref())
        .into_iter()
        .map(|job| {
            let ops = ha_operators::fsm::enabled_patrol_operations(
                &ha_operators::fsm::PatrolStateView {
                    enabled: job.enabled,
                    silenced_until_epoch: None,
                },
                now_epoch,
            );
            super::attach_available_ops(json!(job), ops)
        })
        .collect();
    Json(json!({ "ok": true, "jobs": jobs }))
}

pub async fn post_patrol_job(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let title = body.get("title").and_then(|v| v.as_str()).unwrap_or("");
    let description = body.get("description").and_then(|v| v.as_str()).unwrap_or("");
    let check_prompt = body.get("checkPrompt").and_then(|v| v.as_str()).unwrap_or("");
    let project_id = body
        .get("projectId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
        .to_string();
    let deliver_to = body
        .get("deliverToAgentKey")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    let runner_agent_key = ha_runtime::patrol_jobs::resolve_patrol_runner_from_args(
        &project_id,
        body.get("runnerAgentKey").and_then(|v| v.as_str()),
        body.get("independentPatrolAgent").and_then(|v| v.as_bool()),
    );
    let created_by = body
        .get("createdByAgent")
        .and_then(|v| v.as_str())
        .unwrap_or("user:console")
        .to_string();
    let enabled = body.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
    let schedule = match ha_runtime::patrol_jobs::parse_schedule_from_json(&body) {
        Ok(s) => s,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response(),
    };
    match st.runtime.create_patrol_job(ha_runtime::patrol_jobs::CreatePatrolJobParams {
        project_id,
        title: title.to_string(),
        description: description.to_string(),
        check_prompt: check_prompt.to_string(),
        schedule,
        deliver_to_agent_key: deliver_to,
        runner_agent_key,
        created_by_agent: created_by,
        enabled,
    }) {
        Ok(job) => Json(json!({ "ok": true, "job": job })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub async fn patch_patrol_job(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    let has_schedule_field = body.get("scheduleKind").is_some()
        || body.get("intervalMinutes").is_some()
        || body.get("timeOfDay").is_some()
        || body.get("weekdays").is_some()
        || body.get("timezone").is_some()
        || body.get("schedule").is_some();
    let schedule_opt = if has_schedule_field {
        match ha_runtime::patrol_jobs::parse_schedule_from_json(&body) {
            Ok(s) => Some(s),
            Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response(),
        }
    } else {
        None
    };
    let existing_pid = st
        .runtime
        .get_patrol_job(&id)
        .map(|j| j.project_id)
        .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string());
    let runner_agent_key = ha_runtime::patrol_jobs::resolve_patrol_runner_from_args(
        &existing_pid,
        body.get("runnerAgentKey").and_then(|v| v.as_str()),
        body.get("independentPatrolAgent").and_then(|v| v.as_bool()),
    );
    match st.runtime.update_patrol_job(
        &id,
        ha_runtime::patrol_jobs::UpdatePatrolJobParams {
            title: body.get("title").and_then(|v| v.as_str()).map(ToString::to_string),
            description: body.get("description").and_then(|v| v.as_str()).map(ToString::to_string),
            check_prompt: body.get("checkPrompt").and_then(|v| v.as_str()).map(ToString::to_string),
            schedule: schedule_opt,
            deliver_to_agent_key: body.get("deliverToAgentKey").and_then(|v| v.as_str()).map(ToString::to_string),
            runner_agent_key,
            enabled: body.get("enabled").and_then(|v| v.as_bool()),
            check_state: body
                .get("checkState")
                .and_then(|v| serde_json::from_value(v.clone()).ok()),
            action_items: body
                .get("actionItems")
                .and_then(|v| serde_json::from_value(v.clone()).ok()),
        },
    ) {
        Ok(job) => Json(json!({ "ok": true, "job": job })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub async fn delete_patrol_job(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match st.runtime.delete_patrol_job(&id) {
        Ok(_) => Json(json!({ "ok": true, "deletedJobId": id })).into_response(),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub async fn post_patrol_job_trigger(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<ha_runtime::patrol_jobs::PatrolTriggerPayload>>,
) -> Response {
    let payload = body.map(|b| b.0);
    let manual = payload.is_none();
    match st.runtime.trigger_patrol_job_with_payload(&id, manual, payload) {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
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

pub async fn post_patrol_comparator_run(State(st): State<AppState>) -> Response {
    Json(st.runtime.evaluate_patrol_event_pool()).into_response()
}

pub async fn get_patrol_sources(State(st): State<AppState>) -> Response {
    // Redact tokens when listing configured external sources.
    let sources: Vec<Value> = st
        .runtime
        .list_patrol_sources()
        .into_iter()
        .map(|s| {
            json!({
                "sourceId": s.source_id,
                "projectId": s.project_id,
                "targetAgentKey": s.target_agent_key,
                "silenceSecs": s.silence_secs,
                "minPriorityWhenBusy": s.min_priority_when_busy,
                "minPriorityWhenIdle": s.min_priority_when_idle,
                "enabled": s.enabled,
                "description": s.description,
                "updatedAt": s.updated_at,
                "hasToken": !s.token.is_empty(),
            })
        })
        .collect();
    Json(json!({ "ok": true, "sources": sources })).into_response()
}

pub async fn post_patrol_source(
    State(st): State<AppState>,
    Json(cfg): Json<ha_runtime::patrol_pool::PatrolSourceConfig>,
) -> Response {
    match st.runtime.upsert_patrol_source(cfg) {
        Ok(saved) => (
            StatusCode::CREATED,
            Json(json!({
                "ok": true,
                "sourceId": saved.source_id,
                "projectId": saved.project_id,
                "targetAgentKey": saved.target_agent_key,
                "silenceSecs": saved.silence_secs,
                "minPriorityWhenBusy": saved.min_priority_when_busy,
                "minPriorityWhenIdle": saved.min_priority_when_idle,
                "enabled": saved.enabled,
            })),
        )
            .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub async fn delete_patrol_source(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if st.runtime.delete_patrol_source(&id) {
        Json(json!({ "ok": true, "deletedSourceId": id })).into_response()
    } else {
        (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": format!("source not found: {id}") }))).into_response()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolSilenceBody {
    pub source_id: String,
    pub duration_secs: Option<u64>,
    pub reason: Option<String>,
}

pub async fn get_patrol_silences(State(st): State<AppState>) -> Response {
    let silences = st.runtime.list_patrol_silences();
    Json(json!({ "ok": true, "silences": silences })).into_response()
}

pub async fn post_patrol_silence(
    State(st): State<AppState>,
    Json(body): Json<PatrolSilenceBody>,
) -> Response {
    let dur = body
        .duration_secs
        .unwrap_or(ha_runtime::patrol_pool::DEFAULT_PATROL_SILENCE_SECS);
    match st.runtime.silence_patrol_source(
        &body.source_id,
        dur,
        body.reason.as_deref().unwrap_or("human_silence"),
        "human",
        true,
    ) {
        Ok(entry) => Json(json!({ "ok": true, "silence": entry })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

