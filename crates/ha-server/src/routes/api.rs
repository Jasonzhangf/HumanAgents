use crate::AppState;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::stream::Stream;
use ha_operators::projection_op::{
    compact_checkpoint, compact_debug_request, compact_snapshot_for_list,
    enrich_task_projection_json, truncate_json_strings,
};
use ha_types::ImageAttachment;
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;
pub fn compact_projected_task(mut t: ha_runtime::ProjectedTask) -> Value {
    compact_snapshot_for_list(&mut t.snapshot);
    let v = json!(t);
    enrich_task_projection_json(v, &t.snapshot)
}

pub async fn health(State(st): State<AppState>) -> Json<Value> {
    let cluster = st.runtime.cluster_status();
    let node = crate::daemon::read_node_identity(&st.runtime.config.data_root);
    Json(json!({
        "ok": true,
        "engine": "rust",
        "tasks": st.runtime.list_tasks(None).len(),
        "nodeId": node.as_ref().map(|n| n.node_id.clone()).unwrap_or(cluster.local_node_id),
        "role": cluster.role,
        "leaseEpoch": cluster.lease_epoch,
        "activeCeoNodeId": cluster.active_ceo_node_id,
    }))
}

pub async fn get_cluster_status(State(st): State<AppState>) -> Json<Value> {
    Json(json!(st.runtime.cluster_status()))
}

pub async fn get_daemon_permissions(State(st): State<AppState>) -> Json<Value> {
    let data_root = st.runtime.config.data_root.clone();
    let res = tokio::task::spawn_blocking(move || crate::daemon::probe_daemon_permissions(&data_root))
        .await
        .unwrap_or_else(|_| json!({ "ok": false }));
    Json(res)
}

#[derive(Deserialize)]
pub struct ActivatePermissionReq {
    pub id: String,
}

pub async fn post_daemon_permission_activate(
    State(st): State<AppState>,
    Json(req): Json<ActivatePermissionReq>,
) -> Response {
    match crate::daemon::activate_daemon_permission(&st.runtime.config.data_root, &req.id) {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

pub async fn post_daemon_permissions_complete(State(st): State<AppState>) -> Response {
    match crate::daemon::complete_daemon_permissions_setup(&st.runtime.config.data_root) {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

pub async fn post_daemon_restart() -> Json<Value> {
    Json(crate::daemon::trigger_daemon_self_restart())
}

pub async fn get_providers(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.get_provider_pool_config())
}

pub async fn post_provider(
    State(st): State<AppState>,
    Json(entry): Json<ha_config::ProviderPoolEntry>,
) -> Response {
    match st.runtime.upsert_provider_pool_entry(entry) {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub async fn delete_provider(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match st.runtime.delete_provider_pool_entry(&id) {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderDefaultsReq {
    pub default_provider: Option<String>,
    pub default_model: Option<String>,
    #[serde(default)]
    pub subagent_defaults: std::collections::BTreeMap<String, ha_config::SubagentDefaultConfig>,
}

pub async fn post_provider_defaults(
    State(st): State<AppState>,
    Json(req): Json<ProviderDefaultsReq>,
) -> Response {
    if let Err(e) = st
        .runtime
        .validate_provider_routing_with_probe(
            req.default_provider.as_deref(),
            &req.subagent_defaults,
        )
        .await
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response();
    }
    match st
        .runtime
        .update_provider_defaults(req.default_provider, req.default_model, req.subagent_defaults)
    {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub async fn post_provider_discover_models(
    State(st): State<AppState>,
    Json(req): Json<ha_runtime::codex_oauth::ProviderDiscoverReq>,
) -> Response {
    match st.runtime.discover_provider_models(&req).await {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub async fn post_provider_probe(
    State(st): State<AppState>,
    Json(req): Json<ha_runtime::codex_oauth::ProviderProbeReq>,
) -> Response {
    match st.runtime.probe_provider(&req).await {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub async fn post_provider_oauth_start(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match st.runtime.start_codex_oauth_browser_login(&id).await {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub async fn post_provider_oauth_import_local(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match st.runtime.import_local_codex_oauth(&id) {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub async fn delete_provider_oauth(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match st.runtime.disconnect_codex_oauth(&id) {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize, Default)]
pub struct QuotaQuery {
    #[serde(default)]
    pub refresh: Option<String>,
}

pub async fn get_provider_quota(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<QuotaQuery>,
) -> Response {
    let force = matches!(q.refresh.as_deref(), Some("1") | Some("true") | Some("yes"));
    match st.runtime.get_provider_quota(&id, force).await {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub async fn get_usage_stats(
    State(st): State<AppState>,
    Query(q): Query<ha_runtime::stats::UsageStatsQuery>,
) -> Json<Value> {
    let rt = std::sync::Arc::clone(&st.runtime);
    let res = tokio::task::spawn_blocking(move || rt.query_usage_stats(&q))
        .await
        .unwrap_or_else(|_| json!({ "ok": false, "error": "usage stats worker failed" }));
    Json(res)
}

#[derive(Deserialize)]
pub struct ErrorSamplesQuery {
    pub limit: Option<usize>,
}

pub async fn get_error_samples(
    State(st): State<AppState>,
    Query(q): Query<ErrorSamplesQuery>,
) -> Json<Value> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let items = ha_operators::error_sample_op::load_recent_error_samples(
        &st.runtime.config.data_root,
        limit,
    );
    Json(json!({
        "ok": true,
        "count": items.len(),
        "items": items,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchLogQuery {
    pub root_task_id: Option<String>,
    pub limit: Option<usize>,
}

pub async fn get_dispatch_logs(
    State(st): State<AppState>,
    Query(q): Query<DispatchLogQuery>,
) -> Json<Value> {
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let items = ha_operators::dispatch_log_op::load_dispatch_events(
        &st.runtime.config.data_root,
        q.root_task_id.as_deref(),
        limit,
    );
    Json(json!({
        "ok": true,
        "count": items.len(),
        "items": items,
    }))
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
    match st.runtime.dispatch_cross_machine_ticket(
        &req.target_node_id,
        &req.project_id,
        &req.title,
        &req.directive,
        req.parent_ticket_id,
        req.ticket_id,
    ) {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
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
        return match st.runtime.send_cross_machine_ticket_report(ticket_id, status, summary, block_reason) {
            Ok(v) => (StatusCode::OK, Json(v)).into_response(),
            Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
        };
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
    match st.runtime.qqbot_start_qr_pair().await {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

pub async fn post_qqbot_qr_cancel(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.qqbot_cancel_qr_pair())
}

pub async fn post_qqbot_pair_code(State(st): State<AppState>) -> Response {
    let port = st.runtime.config.port;
    let _ = st.runtime.qqbot_start_gateway(port).await;
    match st.runtime.qqbot_generate_pair_code() {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

pub async fn post_qqbot_gateway_start(State(st): State<AppState>) -> Response {
    let port = st.runtime.config.port;
    match st.runtime.qqbot_start_gateway(port).await {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

pub async fn post_qqbot_gateway_stop(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.qqbot_stop_gateway())
}

pub async fn post_qqbot_select_bot(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let app_id = body.get("appId").and_then(|v| v.as_str()).unwrap_or("");
    let port = st.runtime.config.port;
    match st.runtime.qqbot_select_bot(app_id, port).await {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

pub async fn post_qqbot_remove_bot(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let app_id = body.get("appId").and_then(|v| v.as_str()).unwrap_or("");
    let port = st.runtime.config.port;
    match st.runtime.qqbot_remove_bot(app_id, port).await {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
}

pub async fn post_qqbot_send(State(st): State<AppState>, Json(body): Json<Value>) -> Response {
    let text = body.get("text").and_then(|v| v.as_str());
    let image_path = body.get("imagePath").and_then(|v| v.as_str());
    let file_path = body.get("filePath").and_then(|v| v.as_str());
    let file_name = body.get("fileName").and_then(|v| v.as_str());
    match st.runtime.qqbot_send(text, image_path, file_path, file_name).await {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))).into_response(),
    }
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

pub async fn liveness(State(st): State<AppState>) -> Json<Value> {
    let mut v = st.runtime.runtime_status();
    if let Some(obj) = v.as_object_mut() {
        obj.remove("tasks");
    }
    Json(v)
}

pub async fn auth_session() -> Json<Value> {
    Json(json!({ "authenticated": true, "local": true }))
}

pub async fn runtime_status(State(st): State<AppState>) -> Json<Value> {
    let mut v = st.runtime.runtime_status();
    if let Some(obj) = v.as_object_mut() {
        let compact: Vec<Value> = st
            .runtime
            .list_tasks(None)
            .into_iter()
            .map(compact_projected_task)
            .collect();
        obj.insert("tasks".into(), Value::Array(compact));
    }
    Json(v)
}

#[derive(Deserialize)]
pub struct ScopeQuery {
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
    #[serde(rename = "projectId")]
    project_id: Option<String>,
}

pub async fn scope_status(State(st): State<AppState>, Query(q): Query<ScopeQuery>) -> Json<Value> {
    let agent = q
        .agent_key
        .as_deref()
        .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
    Json(st.runtime.scope_status(agent, q.project_id.as_deref()))
}

pub async fn sse_events(
    State(st): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = st.runtime.subscribe_events();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(val) => Some(Ok(Event::default().event("update").data(val.to_string()))),
        Err(_) => None,
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

#[derive(Deserialize)]
pub struct ListTasksQuery {
    #[serde(rename = "projectId")]
    project_id: Option<String>,
}

pub async fn list_tasks(State(st): State<AppState>, Query(q): Query<ListTasksQuery>) -> Json<Value> {
    let tasks: Vec<Value> = st
        .runtime
        .list_tasks(q.project_id.as_deref())
        .into_iter()
        .map(compact_projected_task)
        .collect();
    Json(json!({ "tasks": tasks }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTaskBody {
    title: Option<String>,
    directive: String,
    project_id: Option<String>,
    agent_key: Option<String>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    write_scope: Vec<String>,
    #[serde(default)]
    images: Vec<ImageAttachment>,
}

pub async fn create_task(
    State(st): State<AppState>,
    Json(body): Json<CreateTaskBody>,
) -> Response {
    let title = body
        .title
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| body.directive.chars().take(60).collect());
    match st.runtime.create_task(
        ha_operators::task_ops::TaskCreateInput {
            title,
            directive: body.directive,
            project_id: body.project_id,
            agent_key: body.agent_key,
            depends_on: body.depends_on,
            write_scope: body.write_scope,
            images: body.images,
            ..Default::default()
        },
        true,
    ) {
        Ok(task) => (StatusCode::CREATED, Json(json!(task))).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn get_task(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.get_task(&id) {
        Some(t) => {
            let journal = st.runtime.read_task_journal_tail(&id, 200);
            let trace = st.runtime.read_task_trace_tail(&id, 200);
            Json(json!({ "task": t, "journal": journal, "trace": trace })).into_response()
        }
        None => (StatusCode::NOT_FOUND, Json(json!({ "error": "unknown task" }))).into_response(),
    }
}

pub async fn resume_task(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.enqueue(&id) {
        Ok(()) => match st.runtime.get_task(&id) {
            Some(t) => Json(json!(t)).into_response(),
            None => (StatusCode::NOT_FOUND, Json(json!({ "error": "unknown task" }))).into_response(),
        },
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn get_trace(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let entries = st.runtime.read_task_trace_tail(&id, 120);
    Json(json!({ "taskId": id, "trace": entries, "entries": entries }))
}

pub async fn get_workspaces(State(st): State<AppState>) -> Json<Value> {
    Json(json!(st.runtime.list_workspaces()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateWorkspaceBody {
    #[serde(default)]
    name: String,
    cwd: String,
    #[serde(default)]
    machine_id: Option<String>,
    #[serde(default)]
    machine_name: Option<String>,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    project_name: Option<String>,
    #[serde(default)]
    create_if_missing: bool,
}

pub async fn post_workspace(State(st): State<AppState>, Json(body): Json<CreateWorkspaceBody>) -> Response {
    let cwd = body.cwd.trim();
    if cwd.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "workspace cwd is required" })),
        )
            .into_response();
    }
    let has_sync_fields = body.workspace_id.is_some()
        || body.project_id.is_some()
        || body.project_name.is_some()
        || body.create_if_missing;
    if body.machine_id.is_none() && has_sync_fields {
        match st.runtime.upsert_synced_workspace(
            body.workspace_id.as_deref(),
            &body.name,
            cwd,
            body.project_id.as_deref(),
            body.project_name.as_deref(),
            body.create_if_missing,
        ) {
            Ok(ws) => return Json(json!({ "workspace": ws })).into_response(),
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": e.to_string() })),
                )
                    .into_response();
            }
        }
    }
    let ws = st
        .runtime
        .create_workspace_with_machine(&body.name, cwd, body.machine_id, body.machine_name);
    st.runtime.broadcast_update(
        "workspaces.updated",
        json!({ "workspaceId": ws.id, "machineId": ws.machine_id }),
    );
    Json(json!({ "workspace": ws })).into_response()
}

#[derive(Deserialize, Default)]
pub struct ListDirsQuery {
    path: Option<String>,
}

pub async fn get_fs_dirs(Query(q): Query<ListDirsQuery>) -> Json<Value> {
    let fallback = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    let requested = q
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&fallback);
    let expanded = if let Some(rest) = requested.strip_prefix("~/") {
        format!("{fallback}/{rest}")
    } else if requested == "~" {
        fallback.clone()
    } else {
        requested.to_string()
    };
    let cur = std::path::PathBuf::from(&expanded);
    let exists = cur.is_dir();
    let parent = cur.parent().map(|p| p.display().to_string());
    let basename = ha_operators::intake_op::default_workspace_name_from_cwd(&expanded);
    let mut dirs = Vec::new();
    if exists {
        if let Ok(rd) = std::fs::read_dir(&cur) {
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_dir() {
                    continue;
                }
                let name = ent.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                dirs.push(json!({
                    "name": name,
                    "path": p.display().to_string(),
                }));
            }
        }
        dirs.sort_by(|a, b| {
            a["name"]
                .as_str()
                .unwrap_or("")
                .to_lowercase()
                .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
        });
        dirs.truncate(200);
    }
    Json(json!({
        "current": cur.display().to_string(),
        "parent": parent,
        "basename": basename,
        "exists": exists,
        "dirs": dirs,
    }))
}

#[derive(Deserialize)]
pub struct UpdateWorkspaceBody {
    name: Option<String>,
    cwd: Option<String>,
}

pub async fn patch_workspace(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<UpdateWorkspaceBody>,
) -> Response {
    match st
        .runtime
        .update_workspace(&id, body.name.as_deref(), body.cwd.as_deref())
    {
        Ok(ws) => Json(json!({ "workspace": ws })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn delete_workspace(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match st.runtime.delete_workspace(&id) {
        Ok(()) => Json(json!({ "deleted": true, "id": id })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize, Default)]
pub struct CreateProjectBody {
    #[serde(default)]
    name: String,
}

pub async fn post_workspace_project(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<CreateProjectBody>,
) -> Response {
    match st.runtime.create_project(&id, &body.name) {
        Ok(p) => Json(json!(p)).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub struct UpdateProjectBody {
    name: Option<String>,
    cwd: Option<String>,
}

pub async fn patch_project(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<UpdateProjectBody>,
) -> Response {
    match st
        .runtime
        .update_project(&id, body.name.as_deref(), body.cwd.as_deref())
    {
        Ok(p) => Json(json!({ "project": p })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn delete_project(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match st.runtime.delete_project(&id) {
        Ok(()) => Json(json!({ "deleted": true, "id": id })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn get_project_overview(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let explicit_key = ha_types::default_explicit_agent_for_project(&id);
    Json(st.runtime.scope_status(&explicit_key, Some(&id)))
}

pub async fn get_agent_state(State(st): State<AppState>, AxumPath(key): AxumPath<String>) -> Json<Value> {
    let proj_id = ha_types::project_id_from_agent_key(&key);
    let pid_opt = if proj_id.is_empty() { None } else { Some(proj_id) };
    let unified = st.runtime.unified_state_snapshot(&key, pid_opt);
    let tasks: Vec<Value> = st
        .runtime
        .list_tasks_for_agent(Some(&key))
        .into_iter()
        .map(compact_projected_task)
        .collect();
    let approvals: Vec<Value> = st
        .runtime
        .list_pending_approvals_for_agent(Some(&key))
        .into_iter()
        .map(compact_projected_task)
        .collect();
    Json(json!({
        "agentKey": key,
        "board": unified.get("board").cloned().unwrap_or_else(|| json!({})),
        "tickets": unified.get("tickets").cloned().unwrap_or_else(|| json!([])),
        "scope": unified.get("scope").cloned().unwrap_or_else(|| json!({})),
        "inbox": st.runtime.list_agent_inbox(&key),
        "allowedPaths": st.runtime.list_agent_allowed_paths(&key),
        "tasks": tasks,
        "approvals": approvals,
    }))
}

#[derive(Deserialize, Default)]
pub struct DebugContextQuery {
    #[serde(rename = "taskId")]
    task_id: Option<String>,
    #[serde(rename = "reqIndex")]
    req_index: Option<usize>,
}

pub async fn get_agent_debug_context(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Query(q): Query<DebugContextQuery>,
) -> Json<Value> {
    let tasks = st.runtime.list_tasks_for_agent(Some(&key));
    let latest = q
        .task_id
        .as_deref()
        .and_then(|tid| st.runtime.get_task(tid))
        .or_else(|| tasks.first().cloned());
    let role = ha_types::ConsoleAgentRole::from_agent_key(&key);
    let role_prompt = ha_config::role_system_prompt(role);
    let allowed = ha_config::default_allowed_tools(role);
    let tools: Vec<Value> = ha_operators::tool_ops::core_tool_definitions()
        .into_iter()
        .filter(|t| allowed.contains(&t.name.as_str()))
        .map(|t| json!({ "name": t.name, "description": t.description }))
        .collect();
    let ckpts = latest
        .as_ref()
        .map(|t| t.snapshot.checkpoints.clone())
        .unwrap_or_default();
    let ckpt_count = ckpts.len();
    // Read a bounded recent tail (up to 120 requests / 4MB) so periodic UI refreshes never
    // load an unbounded multi-hundred-MB debug trace file into RAM on Tokio worker threads.
    let all_reqs_raw = st
        .runtime
        .store
        .replay_tail(&st.runtime.agent_debug_trace_path(&key), 120, 4 * 1024 * 1024);
    let filtered_reqs_raw: Vec<_> = if let Some(tid) = q.task_id.as_deref().filter(|s| !s.trim().is_empty()) {
        all_reqs_raw
            .into_iter()
            .filter(|r| r.data.get("taskId").and_then(|v| v.as_str()) == Some(tid))
            .collect()
    } else {
        all_reqs_raw
    };
    let total_requests = filtered_reqs_raw.len();
    let active_idx_opt = if total_requests == 0 {
        None
    } else {
        Some(
            q.req_index
                .map(|idx| idx.min(total_requests - 1))
                .unwrap_or(total_requests - 1),
        )
    };
    let request_index: Vec<Value> = filtered_reqs_raw
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            json!({
                "index": i,
                "seq": entry.seq,
                "ts": entry.ts,
                "requestId": entry.data.get("requestId").and_then(|v| v.as_str()),
                "taskId": entry.data.get("taskId").and_then(|v| v.as_str()),
                "phase": entry.data.get("phase").and_then(|v| v.as_str()),
                "model": entry.data.get("model").and_then(|v| v.as_str()),
            })
        })
        .collect();
    let active_request = active_idx_opt
        .and_then(|idx| filtered_reqs_raw.get(idx))
        .map(|entry| compact_debug_request(entry, true));
    let prev_request = active_idx_opt
        .and_then(|idx| idx.checked_sub(1))
        .and_then(|idx| filtered_reqs_raw.get(idx))
        .map(|entry| compact_debug_request(entry, false));
    let sys_tokens = 256usize;
    let role_tokens = (role_prompt.len() / 4).max(32);
    let tools_tokens = tools.len() * 48;
    let ckpt_tokens: usize = ckpts.iter().map(|c| (c.summary.len() / 4).max(16)).sum();
    let live_turn_tokens = active_idx_opt
        .and_then(|idx| filtered_reqs_raw.get(idx))
        .and_then(|r| r.data.get("response"))
        .and_then(|resp| resp.get("usage"))
        .and_then(|u| u.get("inputTokens"))
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(0);
    let recent_reqs: Vec<Value> = [prev_request.clone(), active_request.clone()]
        .into_iter()
        .flatten()
        .collect();
    let compact_ckpts: Vec<_> = ckpts
        .iter()
        .rev()
        .take(3)
        .cloned()
        .map(compact_checkpoint)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let eff_cwd = latest
        .as_ref()
        .and_then(|t| t.snapshot.workspace_cwd.clone())
        .or_else(|| Some(st.runtime.config.agent_cwd.display().to_string()));
    let ws_bd = ha_operators::context_op::inspect_workspace_instructions(eff_cwd.as_deref());
    let window_tokens = st.runtime.config.context_window_tokens.max(1);
    let used_tokens = if live_turn_tokens > 0 {
        live_turn_tokens
    } else {
        sys_tokens + role_tokens + ws_bd.agents_md_tokens + ws_bd.skills_tokens + tools_tokens + ckpt_tokens
    };
    let used_percent = ((used_tokens as f64 / window_tokens as f64) * 1000.0).round() / 10.0;

    let task_layers = json!([
        { "order": 1, "layer": "系统骨架提示词", "role": "system", "bytes": 128, "summary": "HumanAgent Rust Skeleton+Operators+Config", "content": "HumanAgent Rust Kernel" },
        { "order": 2, "layer": "角色提示词与规则", "role": "system", "bytes": role_prompt.len(), "summary": format!("agent={key}"), "content": role_prompt },
        { "order": 3, "layer": "工具与能力清单", "role": "tools", "bytes": tools.len() * 64, "summary": format!("{} tools", tools.len()), "content": tools.iter().filter_map(|t| t["name"].as_str()).collect::<Vec<_>>().join(", ") },
        { "order": 4, "layer": "已提交 Checkpoints", "role": "checkpoints", "bytes": ckpt_tokens * 4, "summary": format!("{ckpt_count} checkpoints"), "content": format!("Committed checkpoints: {ckpt_count}") },
        { "order": 5, "layer": "当前活动轮次", "role": "live", "bytes": 64, "summary": latest.as_ref().map(|t| t.snapshot.title.clone()).unwrap_or_else(|| "空闲".into()), "content": latest.as_ref().map(|t| t.snapshot.directive.clone()).unwrap_or_default() },
    ]);
    Json(json!({
        "agentKey": key,
        "totalRequests": total_requests,
        "activeIndex": active_idx_opt,
        "requestIndex": request_index,
        "activeRequest": active_request,
        "prevRequest": prev_request,
        "requests": recent_reqs,
        "taskLayers": task_layers,
        "view": {
            "staticSections": {
                "systemPrompt": role_prompt,
                "rolePrompt": role_prompt,
                "agentsMd": ws_bd.agents_md,
                "skills": ws_bd.skills,
                "tools": tools,
            },
            "contextBudget": {
                "windowTokens": window_tokens,
                "usedTokens": used_tokens,
                "usedPercent": used_percent,
                "systemPromptTokens": sys_tokens,
                "rolePromptTokens": role_tokens,
                "agentsMdTokens": ws_bd.agents_md_tokens,
                "skillsTokens": ws_bd.skills_tokens,
                "toolsTokens": tools_tokens,
                "checkpointsTotalTokens": ckpt_tokens,
                "liveTurnTokens": live_turn_tokens,
            },
            "checkpoints": compact_ckpts,
            "failedAttempts": latest.as_ref().map(|t| t.snapshot.failed_attempts.clone()).unwrap_or_default(),
            "liveTurn": [],
        }
    }))
}

#[derive(Deserialize)]
pub struct AgentRuntimeBody {
    live: Option<bool>,
    action: Option<String>,
}

pub async fn post_agent_runtime(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<AgentRuntimeBody>,
) -> Json<Value> {
    let live = body
        .live
        .unwrap_or_else(|| body.action.as_deref() != Some("sleep"));
    if !live {
        let _ = st
            .runtime
            .stop_agent_cascade(&key, "agent-offline-stop")
            .await;
    }
    let ok = st.runtime.set_agent_live(&key, live);
    Json(json!({ "ok": ok, "agentKey": key, "live": live }))
}

#[derive(Deserialize)]
pub struct ModeBody {
    mode: ha_types::SandboxMode,
}

pub async fn set_runtime_mode(State(st): State<AppState>, Json(body): Json<ModeBody>) -> Json<Value> {
    let mode = st.runtime.set_sandbox_mode(body.mode);
    Json(json!({ "ok": true, "sandboxMode": mode }))
}

#[derive(Deserialize)]
pub struct LoggingFlagBody {
    #[serde(rename = "saveSuccessLogs")]
    save_success_logs: bool,
}

pub async fn set_runtime_logging(
    State(st): State<AppState>,
    Json(body): Json<LoggingFlagBody>,
) -> Json<Value> {
    let enabled = st.runtime.set_save_success_logs(body.save_success_logs);
    Json(json!({ "ok": true, "saveSuccessLogs": enabled }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BusyInputModeBody {
    mode: ha_types::BusyInputMode,
}

pub async fn set_busy_input_mode(
    State(st): State<AppState>,
    Json(body): Json<BusyInputModeBody>,
) -> Json<Value> {
    let mode = st.runtime.set_busy_input_mode(body.mode);
    Json(json!({ "ok": true, "busyInputMode": mode }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatQueueQuery {
    agent_key: Option<String>,
}

pub async fn get_chat_queue(
    State(st): State<AppState>,
    Query(q): Query<ChatQueueQuery>,
) -> Json<Value> {
    let items = st.runtime.list_queued_prompts(q.agent_key.as_deref());
    Json(json!({
        "ok": true,
        "busyInputMode": st.runtime.busy_input_mode(),
        "items": items
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditQueuePromptBody {
    text: String,
}

pub async fn patch_chat_queue_item(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(body): Json<EditQueuePromptBody>,
) -> Response {
    match st.runtime.edit_queued_prompt(&id, &body.text) {
        Ok(item) => Json(json!({ "ok": true, "item": item })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub async fn delete_chat_queue_item(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    match st.runtime.delete_queued_prompt(&id) {
        Ok(removed) => Json(json!({ "ok": true, "removed": removed })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeQueuePromptsBody {
    agent_key: String,
    #[serde(default)]
    ids: Vec<String>,
    text: Option<String>,
}

pub async fn post_chat_queue_merge(
    State(st): State<AppState>,
    Json(body): Json<MergeQueuePromptsBody>,
) -> Response {
    match st
        .runtime
        .merge_queued_prompts(&body.agent_key, &body.ids, body.text.as_deref())
    {
        Ok(item) => Json(json!({ "ok": true, "item": item })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub async fn post_chat_queue_steer(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    match st.runtime.promote_queued_prompt_to_steer(&id).await {
        Ok(val) => {
            let _ = st.runtime.record_successful_request();
            Json(val).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub async fn get_startup_gate(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "gate": st.runtime.get_startup_inference_gate()
    }))
}

#[derive(Deserialize)]
pub struct StartupGateResolveBody {
    #[serde(rename = "allowInference")]
    allow_inference: bool,
}

pub async fn post_startup_gate_resolve(
    State(st): State<AppState>,
    Json(body): Json<StartupGateResolveBody>,
) -> Json<Value> {
    let gate = st.runtime.resolve_startup_inference_gate(body.allow_inference);
    Json(json!({
        "ok": true,
        "allowInference": body.allow_inference,
        "gate": gate
    }))
}

#[derive(Deserialize, Default)]
pub struct MemoryPendingQuery {
    #[serde(rename = "projectId")]
    project_id: Option<String>,
}

pub async fn get_memory_pending(
    State(st): State<AppState>,
    Query(q): Query<MemoryPendingQuery>,
) -> Json<Value> {
    Json(st.runtime.list_pending_memories_grouped(q.project_id.as_deref()))
}

pub async fn post_memory_approve(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let ok = st.runtime.resolve_pending_memory(&id, true);
    Json(json!({ "ok": ok, "id": id, "status": "approved" }))
}

pub async fn post_memory_remove(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let ok = st.runtime.resolve_pending_memory(&id, false);
    if ok {
        st.runtime.schedule_rejection_habit_reflection(45);
    }
    Json(json!({ "ok": ok, "id": id, "status": "removed" }))
}

pub async fn post_memory_review(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    let auto_reject = body
        .get("autoReject")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    match st.runtime.request_memory_independent_review(&id, auto_reject) {
        Ok(Some(res)) => (StatusCode::OK, Json(res)).into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("pending memory not found: {id}") })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn post_memory_revise(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let comment = body
        .get("comment")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    match st.runtime.revise_pending_memory(&id, comment) {
        Ok(Some(task_id)) => Json(json!({ "ok": true, "id": id, "status": "revising", "taskId": task_id })),
        Ok(None) => Json(json!({ "ok": false, "id": id, "error": "pending memory not found" })),
        Err(err) => Json(json!({ "ok": false, "id": id, "error": err.to_string() })),
    }
}

fn resolve_doc_path_in_workspaces(
    st: &AppState,
    raw_path: &str,
    hint_cwd: Option<&str>,
) -> Option<std::path::PathBuf> {
    let trimmed = raw_path
        .trim()
        .trim_matches('`')
        .trim_matches('"')
        .trim_matches('\'');
    let trimmed = trimmed.strip_prefix("file://").unwrap_or(trimmed);
    if trimmed.is_empty() {
        return None;
    }
    // Strip optional #L10-L20 anchor or :line / :line-line suffix (e.g. docs/foo.md:65 or foo.rs#L10-L20)
    let without_hash = trimmed
        .split_once('#')
        .map(|(left, _)| left)
        .unwrap_or(trimmed);
    let clean = without_hash
        .split_once(':')
        .and_then(|(left, right)| {
            if !left.is_empty()
                && right
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '-' || c == 'L' || c == '#')
            {
                Some(left)
            } else {
                None
            }
        })
        .unwrap_or(without_hash);
    let expanded = if let Some(rest) = clean.strip_prefix("~/") {
        std::env::var("HOME")
            .map(|h| std::path::PathBuf::from(h).join(rest))
            .unwrap_or_else(|_| std::path::PathBuf::from(clean))
    } else {
        std::path::PathBuf::from(clean)
    };
    if expanded.is_absolute() && expanded.is_file() {
        return Some(expanded);
    }
    if let Some(cwd) = hint_cwd.map(str::trim).filter(|s| !s.is_empty()) {
        let cand = std::path::PathBuf::from(cwd).join(&expanded);
        if cand.is_file() {
            return Some(cand);
        }
    }
    let ws_snap = st.runtime.list_workspaces();
    for w in &ws_snap.workspaces {
        if !w.cwd.trim().is_empty() {
            let cand = std::path::PathBuf::from(&w.cwd).join(&expanded);
            if cand.is_file() {
                return Some(cand);
            }
        }
        for p in &w.projects {
            if !p.cwd.trim().is_empty() {
                let cand = std::path::PathBuf::from(&p.cwd).join(&expanded);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    for p in &ws_snap.global_projects {
        if !p.cwd.trim().is_empty() {
            let cand = std::path::PathBuf::from(&p.cwd).join(&expanded);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

pub async fn post_task_kernel_tool(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    let tool_name = body
        .get("tool")
        .or_else(|| body.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if tool_name.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "missing tool name" })),
        )
            .into_response();
    }
    let args: std::collections::BTreeMap<String, Value> = body
        .get("arguments")
        .and_then(|v| v.as_object())
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    match st.runtime.invoke_kernel_tool_http(&id, tool_name, args).await {
        Ok(res) => Json(json!({
            "ok": res.ok,
            "tool": res.name,
            "output": res.output,
        }))
        .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

pub async fn get_file_read(
    State(st): State<AppState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    let raw_path = q.get("path").map(String::as_str).unwrap_or("");
    let hint_cwd = q.get("cwd").map(String::as_str);
    let Some(resolved) = resolve_doc_path_in_workspaces(&st, raw_path, hint_cwd) else {
        return Json(json!({
            "ok": false,
            "error": format!("未找到文档：{raw_path}")
        }));
    };
    match std::fs::read(&resolved) {
        Ok(bytes) => {
            const MAX_PREVIEW_BYTES: usize = 512 * 1024;
            let truncated = bytes.len() > MAX_PREVIEW_BYTES;
            let slice = if truncated {
                &bytes[..MAX_PREVIEW_BYTES]
            } else {
                &bytes[..]
            };
            let content = String::from_utf8_lossy(slice).to_string();
            let name = resolved
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| raw_path.to_string());
            let ext = resolved
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            let is_markdown = matches!(ext.as_str(), "md" | "markdown" | "mdx");
            Json(json!({
                "ok": true,
                "path": resolved.display().to_string(),
                "name": name,
                "isMarkdown": is_markdown,
                "truncated": truncated,
                "content": content,
            }))
        }
        Err(err) => Json(json!({
            "ok": false,
            "error": format!("读取文档失败：{err}")
        })),
    }
}

pub async fn post_file_open(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let raw_path = body.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let hint_cwd = body.get("cwd").and_then(|v| v.as_str());
    let Some(resolved) = resolve_doc_path_in_workspaces(&st, raw_path, hint_cwd) else {
        return Json(json!({
            "ok": false,
            "error": format!("未找到文档：{raw_path}")
        }));
    };
    let status = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(&resolved).status()
    } else {
        std::process::Command::new("xdg-open").arg(&resolved).status()
    };
    match status {
        Ok(s) if s.success() => Json(json!({
            "ok": true,
            "path": resolved.display().to_string()
        })),
        Ok(s) => Json(json!({
            "ok": false,
            "error": format!("系统打开返回退出码：{s}")
        })),
        Err(err) => Json(json!({
            "ok": false,
            "error": format!("无法调用系统程序打开：{err}")
        })),
    }
}

pub async fn post_memory_rejection_reflection_flush(State(st): State<AppState>) -> Json<Value> {
    let task_id = st.runtime.trigger_rejection_habit_reflection();
    Json(json!({
        "ok": true,
        "triggered": task_id.is_some(),
        "taskId": task_id
    }))
}

pub async fn get_daily_backups(State(st): State<AppState>) -> Json<Value> {
    let backups = st.runtime.list_daily_backups();
    Json(json!({ "ok": true, "backups": backups }))
}

pub async fn post_daily_backup_run(State(st): State<AppState>) -> Json<Value> {
    match st.runtime.run_daily_backup() {
        Ok(manifest) => Json(json!({ "ok": true, "backup": manifest })),
        Err(err) => Json(json!({ "ok": false, "error": err })),
    }
}

pub async fn get_storage_retention(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.get_storage_retention_status())
}

pub async fn post_storage_retention_run(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.run_storage_retention_sweep())
}

pub async fn post_daily_backup_restore(
    State(st): State<AppState>,
    AxumPath(date): AxumPath<String>,
) -> Json<Value> {
    match st.runtime.restore_memory_from_daily_backup(&date) {
        Ok(res) => Json(res),
        Err(err) => Json(json!({ "ok": false, "error": err })),
    }
}

#[derive(Deserialize)]
pub struct BoardItemBody {
    item: String,
}

pub async fn post_agent_board(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<BoardItemBody>,
) -> Json<Value> {
    let ok = st.runtime.add_project_board_item(&key, &body.item, false);
    Json(json!({ "ok": ok }))
}

#[derive(Deserialize)]
pub struct TicketBody {
    ticket: String,
}

pub async fn post_agent_ticket(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<TicketBody>,
) -> Json<Value> {
    let proj_id = ha_types::project_id_from_agent_key(&key);
    let target_proj = if proj_id.is_empty() {
        ha_types::DEFAULT_GLOBAL_PROJECT_ID
    } else {
        proj_id
    };
    match st.runtime.create_structured_ticket(
        target_proj,
        "feature",
        body.ticket.trim(),
        body.ticket.trim(),
        None,
        &key,
        None,
    ) {
        Ok(rec) => Json(json!({ "ok": true, "ticket": rec })),
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

pub async fn get_approvals_inbox(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.list_approval_inbox())
}

#[derive(Deserialize)]
pub struct BugsQuery {
    #[serde(rename = "projectId")]
    project_id: Option<String>,
    q: Option<String>,
    kind: Option<String>,
    #[serde(rename = "includeClosed")]
    include_closed: Option<bool>,
}

pub async fn get_bugs(
    State(st): State<AppState>,
    Query(q): Query<BugsQuery>,
) -> Json<Value> {
    let pid = q
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let kind = q
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ha_types::BugKind::parse_loose);
    let include_closed = q.include_closed.unwrap_or(true);
    let query = q.q.as_deref().unwrap_or("");
    let bugs = st.runtime.search_bugs(pid, query, kind, include_closed);
    Json(json!({ "ok": true, "count": bugs.len(), "bugs": bugs }))
}

pub async fn post_bug(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let pid = body.get("projectId").and_then(|v| v.as_str());
    let kind = body
        .get("kind")
        .and_then(|v| v.as_str())
        .map(ha_types::BugKind::parse_loose)
        .unwrap_or(ha_types::BugKind::Bug);
    let title = body.get("title").and_then(|v| v.as_str()).unwrap_or("");
    let description = body.get("description").and_then(|v| v.as_str()).unwrap_or("");
    let severity = body.get("severity").and_then(|v| v.as_str());
    let source = body.get("source").and_then(|v| v.as_str()).or(Some("user"));
    let tags: Vec<String> = body
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|x| x.as_str().map(ToString::to_string)).collect())
        .unwrap_or_default();
    let evidence: Vec<String> = body
        .get("evidence")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|x| x.as_str().map(ToString::to_string)).collect())
        .unwrap_or_default();
    match st
        .runtime
        .create_bug(pid, kind, title, description, severity, source, tags, evidence, "user")
    {
        Ok(bug) => (StatusCode::OK, Json(json!({ "ok": true, "bug": bug }))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn post_bug_reopen(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    let reason = body
        .get("reason")
        .and_then(|v| v.as_str())
        .unwrap_or("问题复现，重新打开");
    let evidence = body.get("evidence").and_then(|v| v.as_str());
    let source = body.get("source").and_then(|v| v.as_str()).or(Some("user"));
    match st.runtime.reopen_bug(&id, reason, evidence, source, "user") {
        Ok(bug) => (StatusCode::OK, Json(json!({ "ok": true, "bug": bug }))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn post_bug_update(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    let status = body
        .get("status")
        .and_then(|v| v.as_str())
        .and_then(ha_types::BugStatus::parse_loose);
    let note = body.get("note").and_then(|v| v.as_str());
    let evidence = body.get("evidence").and_then(|v| v.as_str());
    let resolution = body.get("resolution").and_then(|v| v.as_str());
    let linked = body.get("linkedTicketId").and_then(|v| v.as_str());
    match st
        .runtime
        .update_bug(&id, status, note, evidence, resolution, linked, "user")
    {
        Ok(bug) => (StatusCode::OK, Json(json!({ "ok": true, "bug": bug }))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub struct InboxDecisionItem {
    #[serde(rename = "taskId")]
    task_id: String,
    decision: String,
    note: Option<String>,
}

#[derive(Deserialize)]
pub struct InboxResolveBody {
    items: Vec<InboxDecisionItem>,
    actor: Option<String>,
}

pub async fn post_approvals_inbox_resolve(
    State(st): State<AppState>,
    Json(body): Json<InboxResolveBody>,
) -> Json<Value> {
    let actor = body.actor.as_deref().unwrap_or("human");
    let batch: Vec<(String, String, Option<String>)> = body
        .items
        .into_iter()
        .map(|i| (i.task_id, i.decision, i.note))
        .collect();
    Json(st.runtime.resolve_approval_inbox_batch(batch, actor).await)
}

#[derive(Deserialize)]
pub struct CommBody {
    #[serde(rename = "toAgentKey")]
    to_agent_key: String,
    subject: Option<String>,
    body: String,
}

pub async fn post_agent_comm(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<CommBody>,
) -> Response {
    match st.runtime.send_agent_comm(
        &key,
        &body.to_agent_key,
        body.subject.as_deref().unwrap_or("消息"),
        &body.body,
    ) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub struct PathBody {
    path: String,
}

pub async fn post_agent_paths(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<PathBody>,
) -> Response {
    match st.runtime.add_agent_allowed_path(&key, &body.path) {
        Ok(paths) => Json(json!({ "ok": true, "allowedPaths": paths })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub struct SeqBody {
    seq: u64,
}

pub async fn post_session_remove(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<SeqBody>,
) -> Json<Value> {
    let ok = st.runtime.remove_chat_seq(&key, body.seq);
    Json(json!({ "ok": ok, "seq": body.seq }))
}

pub async fn post_session_fork(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<SeqBody>,
) -> Json<Value> {
    let ok = st.runtime.fork_chat_from_seq(&key, body.seq);
    Json(json!({ "ok": ok, "seq": body.seq }))
}

#[derive(Deserialize)]
pub struct RerunBody {
    seq: u64,
    input: String,
}

pub async fn post_session_rerun(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<RerunBody>,
) -> Response {
    let _ = st.runtime.remove_chat_seq(&key, body.seq);
    match st.runtime.receive_chat(&body.input, Some(&key), None, Vec::new()).await {
        Ok(val) => {
            let _ = st.runtime.record_successful_request();
            Json(val).into_response()
        }
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn post_task_remove(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let ok = st.runtime.remove_task_entry(&id);
    Json(json!({ "ok": ok, "taskId": id }))
}

#[derive(Deserialize, Default)]
pub struct CloseTaskBody {
    actor: Option<String>,
    note: Option<String>,
}

pub async fn post_task_close(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<CloseTaskBody>>,
) -> Response {
    let b = body.map(|j| j.0).unwrap_or_default();
    let actor = b
        .actor
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
    match st.runtime.close_task_by_actor(&id, &actor, b.note.as_deref()) {
        Ok(t) => Json(json!({ "ok": true, "task": compact_projected_task(t) })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err.to_string() }))).into_response(),
    }
}

pub async fn get_task_detail(
    State(st): State<AppState>,
    AxumPath((id, detail_id)): AxumPath<(String, String)>,
) -> Json<Value> {
    Json(json!({ "detail": st.runtime.get_task_detail(&id, &detail_id) }))
}

pub async fn post_task_archive(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.set_task_archived(&id, true) {
        Ok(t) => Json(json!({ "ok": true, "task": compact_projected_task(t) })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err.to_string() }))).into_response(),
    }
}

pub async fn post_task_unarchive(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.set_task_archived(&id, false) {
        Ok(t) => Json(json!({ "ok": true, "task": compact_projected_task(t) })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub struct ArchivedTasksQuery {
    q: Option<String>,
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
}

pub async fn get_archived_tasks(
    State(st): State<AppState>,
    Query(query): Query<ArchivedTasksQuery>,
) -> Json<Value> {
    let tasks: Vec<Value> = st
        .runtime
        .search_archived_tasks(query.q.as_deref().unwrap_or(""), query.agent_key.as_deref())
        .into_iter()
        .map(compact_projected_task)
        .collect();
    Json(json!({ "tasks": tasks }))
}

#[derive(Deserialize)]
pub struct SearchCheckpointsQuery {
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
    q: Option<String>,
    before: Option<String>,
    #[serde(rename = "onDate")]
    on_date: Option<String>,
    sort: Option<String>,
}

pub async fn get_checkpoints_search(
    State(st): State<AppState>,
    Query(query): Query<SearchCheckpointsQuery>,
) -> Json<Value> {
    let sort_asc = query.sort.as_deref() == Some("asc");
    let items = st.runtime.search_checkpoints(
        query.agent_key.as_deref(),
        query.q.as_deref(),
        query.before.as_deref(),
        query.on_date.as_deref(),
        sort_asc,
    );
    Json(json!({ "count": items.len(), "checkpoints": items }))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PruneCheckpointsBody {
    agent_key: Option<String>,
    #[serde(default)]
    checkpoint_ids: Vec<String>,
    keyword: Option<String>,
    before: Option<String>,
    on_date: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

pub async fn post_checkpoints_prune(
    State(st): State<AppState>,
    Json(body): Json<PruneCheckpointsBody>,
) -> Json<Value> {
    Json(st.runtime.prune_checkpoints(
        body.agent_key.as_deref(),
        &body.checkpoint_ids,
        body.keyword.as_deref(),
        body.before.as_deref(),
        body.on_date.as_deref(),
        body.dry_run,
    ))
}

#[derive(Deserialize, Default)]
pub struct EditCheckpointBody {
    title: Option<String>,
    summary: Option<String>,
    detail: Option<String>,
}

pub async fn post_checkpoint_edit(
    State(st): State<AppState>,
    AxumPath((task_id, ckpt_id)): AxumPath<(String, String)>,
    Json(body): Json<EditCheckpointBody>,
) -> Response {
    match st.runtime.edit_checkpoint(
        &task_id,
        &ckpt_id,
        body.title.as_deref(),
        body.summary.as_deref(),
        body.detail.as_deref(),
    ) {
        Ok(t) => Json(json!({ "ok": true, "task": compact_projected_task(t) })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err.to_string() }))).into_response(),
    }
}

pub async fn post_checkpoint_remove(
    State(st): State<AppState>,
    AxumPath((task_id, ckpt_id)): AxumPath<(String, String)>,
) -> Response {
    match st.runtime.remove_checkpoint(&task_id, &ckpt_id) {
        Ok(t) => Json(json!({ "ok": true, "task": compact_projected_task(t) })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub struct ApprovalsQuery {
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
}

pub async fn get_approvals(
    State(st): State<AppState>,
    Query(q): Query<ApprovalsQuery>,
) -> Json<Value> {
    let approvals: Vec<Value> = st
        .runtime
        .list_pending_approvals_for_agent(q.agent_key.as_deref())
        .into_iter()
        .map(compact_projected_task)
        .collect();
    Json(json!({ "approvals": approvals }))
}

#[derive(Deserialize)]
pub struct ApprovalDecisionBody {
    decision: String,
    actor: Option<String>,
    note: Option<String>,
}

pub async fn post_task_approval(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<ApprovalDecisionBody>,
) -> Response {
    match st
        .runtime
        .resolve_task_approval(
            &id,
            &body.decision,
            body.actor.as_deref().unwrap_or("human"),
            body.note.as_deref(),
        )
        .await
    {
        Ok(task) => Json(json!({ "ok": true, "task": task })).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EscalateBody {
    kind: Option<ha_types::ApprovalKind>,
    reason: String,
    requested_by: Option<String>,
}

pub async fn post_task_escalate(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<EscalateBody>,
) -> Response {
    let kind = body.kind.unwrap_or(ha_types::ApprovalKind::Permission);
    match st.runtime.escalate_task_blocked(
        &id,
        kind,
        &body.reason,
        body.requested_by
            .as_deref()
            .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY),
    ) {
        Ok(task) => Json(json!({ "ok": true, "task": task })).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub struct ChatHistoryQuery {
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
}

pub async fn get_chat_history(State(st): State<AppState>, Query(q): Query<ChatHistoryQuery>) -> Json<Value> {
    let raw_msgs = st.runtime.read_chat_history(q.agent_key.as_deref());
    let start = raw_msgs.len().saturating_sub(60);
    let messages: Vec<Value> = raw_msgs[start..]
        .iter()
        .map(|m| truncate_json_strings(&json!(m), 4_000))
        .collect();
    let tasks: Vec<Value> = st
        .runtime
        .list_tasks_for_agent(q.agent_key.as_deref())
        .into_iter()
        .map(|t| {
            let mut v = compact_projected_task(t);
            v["steps"] = json!([]);
            v
        })
        .collect();
    Json(json!({ "messages": messages, "tasks": tasks }))
}

#[derive(Deserialize, Default)]
pub struct StopBody {
    reason: Option<String>,
}

pub async fn stop_task(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<StopBody>>,
) -> Response {
    let reason = body.and_then(|b| b.0.reason).unwrap_or_else(|| "operator-stop".into());
    match st.runtime.stop_task(&id, &reason).await {
        Ok(t) => Json(json!(t)).into_response(),
        Err(err) => (StatusCode::NOT_FOUND, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopAgentBody {
    agent_key: String,
    #[serde(default)]
    reason: Option<String>,
}

pub async fn post_runtime_stop_all(
    State(st): State<AppState>,
    body: Option<Json<StopBody>>,
) -> Response {
    let reason = body
        .and_then(|b| b.0.reason)
        .unwrap_or_else(|| "global-emergency-brake".into());
    Json(st.runtime.stop_all_reasoning(&reason).await).into_response()
}

pub async fn post_runtime_resume_all(State(st): State<AppState>) -> Response {
    Json(st.runtime.resume_all_reasoning().await).into_response()
}

pub async fn post_runtime_stop_agent(
    State(st): State<AppState>,
    Json(body): Json<StopAgentBody>,
) -> Response {
    let reason = body.reason.unwrap_or_else(|| "agent-cascade-stop".into());
    Json(st.runtime.stop_agent_cascade(&body.agent_key, &reason).await).into_response()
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
pub struct SteerBody {
    directive: String,
    #[serde(default)]
    images: Vec<ImageAttachment>,
}

pub async fn steer_task(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<SteerBody>,
) -> Response {
    match st.runtime.steer_task(&id, &body.directive, body.images).await {
        Ok(t) => Json(json!(t)).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn get_checkpoints(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.get_task(&id) {
        Some(t) => {
            let layers = st.runtime.read_checkpoint_index_layers(&id);
            Json(json!({
                "taskId": id,
                "checkpoints": t.snapshot.checkpoints,
                "indexLayers": layers,
            }))
            .into_response()
        }
        None => (StatusCode::NOT_FOUND, Json(json!({ "error": "unknown task" }))).into_response(),
    }
}

pub async fn get_journal(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let entries = st.runtime.read_task_journal_tail(&id, 500);
    Json(json!({ "taskId": id, "entries": entries }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConcurrencyBody {
    high_concurrency: Option<bool>,
    max_concurrency: Option<usize>,
}

pub async fn set_project_concurrency(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<ConcurrencyBody>,
) -> Json<Value> {
    let updated = st
        .runtime
        .set_project_concurrency(&id, body.high_concurrency, body.max_concurrency);
    Json(json!({
        "projectId": id,
        "concurrency": updated,
        "globalMaxConcurrency": st.runtime.config.max_concurrent_tasks,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatBody {
    input: Option<String>,
    text: Option<String>,
    agent_key: Option<String>,
    task_id: Option<String>,
    provider_id: Option<String>,
    mode: Option<String>,
    #[serde(default)]
    images: Vec<ImageAttachment>,
}

pub async fn post_chat(State(st): State<AppState>, Json(body): Json<ChatBody>) -> Response {
    let raw_text = body.input.or(body.text).unwrap_or_default().trim().to_string();
    let text = if raw_text.is_empty() && !body.images.is_empty() {
        "请分析我附上的图片".to_string()
    } else {
        raw_text
    };
    if text.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "input or images is required" }))).into_response();
    }
    match st
        .runtime
        .receive_chat_with_provider(
            &text,
            body.agent_key.as_deref(),
            body.task_id.as_deref(),
            body.images,
            body.provider_id.as_deref(),
            body.mode.as_deref(),
        )
        .await
    {
        Ok(val) => {
            let _ = st.runtime.record_successful_request();
            Json(val).into_response()
        }
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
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
    let jobs = st.runtime.list_patrol_jobs(q.project_id.as_deref());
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
    match st.runtime.update_patrol_job(
        &id,
        ha_runtime::patrol_jobs::UpdatePatrolJobParams {
            title: body.get("title").and_then(|v| v.as_str()).map(ToString::to_string),
            description: body.get("description").and_then(|v| v.as_str()).map(ToString::to_string),
            check_prompt: body.get("checkPrompt").and_then(|v| v.as_str()).map(ToString::to_string),
            schedule: schedule_opt,
            deliver_to_agent_key: body.get("deliverToAgentKey").and_then(|v| v.as_str()).map(ToString::to_string),
            enabled: body.get("enabled").and_then(|v| v.as_bool()),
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
) -> Response {
    match st.runtime.trigger_patrol_job(&id, true) {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub async fn get_safety_guard(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "config": st.runtime.get_safety_guard(),
        "defaults": ha_types::SafetyGuardConfig::default(),
    }))
}

pub async fn put_safety_guard(
    State(st): State<AppState>,
    Json(cfg): Json<ha_types::SafetyGuardConfig>,
) -> Response {
    match st.runtime.set_safety_guard(cfg) {
        Ok(saved) => Json(json!({ "ok": true, "config": saved })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub async fn post_safety_guard_reset(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "config": st.runtime.reset_safety_guard(),
    }))
}

pub async fn post_safety_guard_test(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let cfg = st.runtime.get_safety_guard();
    let cmd_reason = body
        .get("command")
        .and_then(|v| v.as_str())
        .and_then(|c| ha_operators::tool_ops::detect_dangerous_shell_command_with_config(c, &cfg));
    let path_reason = body
        .get("path")
        .and_then(|v| v.as_str())
        .and_then(|p| ha_operators::tool_ops::detect_dangerous_file_write(std::path::Path::new(p), &cfg));
    let reason = cmd_reason.or(path_reason);
    Json(json!({
        "ok": true,
        "blocked": reason.is_some(),
        "reason": reason,
    }))
}

pub async fn get_system_metrics(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.get_system_metrics_report().await)
}

pub async fn put_system_power_mode(
    State(st): State<AppState>,
    Json(cfg): Json<ha_operators::system_metrics_op::PowerModeConfig>,
) -> Response {
    match st.runtime.update_power_mode(cfg) {
        Ok((power_mode, throttle)) => Json(json!({
            "ok": true,
            "powerMode": power_mode,
            "throttle": throttle,
        }))
        .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

pub async fn get_providers_health(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.get_provider_health_report())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderHealthProbeBody {
    #[serde(default)]
    provider_id: Option<String>,
}

pub async fn post_providers_health_probe(
    State(st): State<AppState>,
    body: Option<Json<ProviderHealthProbeBody>>,
) -> Response {
    let target = body
        .and_then(|Json(b)| b.provider_id)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(pid) = target {
        match st.runtime.probe_provider_health_now(&pid).await {
            Ok(health) => Json(json!({
                "ok": true,
                "providerId": pid,
                "health": health,
                "report": st.runtime.get_provider_health_report(),
            }))
            .into_response(),
            Err(err) => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": err })),
            )
                .into_response(),
        }
    } else {
        let probed = st.runtime.probe_all_providers_health().await;
        Json(json!({
            "ok": true,
            "probedCount": probed.len(),
            "report": st.runtime.get_provider_health_report(),
        }))
        .into_response()
    }
}


