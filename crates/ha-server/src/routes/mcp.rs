//! HTTP management routes for MCP server config, probe, and read-only external discovery.
//!
//! Secret safety: responses return `McpServerRuntimeStatus` (redacted `envKeys` / `headerKeys`
//! only — NEVER raw `env` or `headers` values).

use crate::AppState;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ha_config::{
    import_external_mcp_candidate, remove_humanagent_mcp_server,
    scan_external_mcp_candidates_with_sources, upsert_humanagent_mcp_server,
};
use ha_operators::mcp_op::evaluate_mcp_transport_admission;
use ha_runtime::mcp::events::McpEventSubscribeRequest;
use ha_types::McpServerConfig;
use serde::Deserialize;
use serde_json::json;
use std::path::Path as FsPath;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpListQuery {
    pub workspace_cwd: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillsListQuery {
    pub workspace_cwd: Option<String>,
    pub project_id: Option<String>,
}

pub async fn get_skills(
    State(st): State<AppState>,
    Query(q): Query<SkillsListQuery>,
) -> Json<serde_json::Value> {
    let effective_cwd = q
        .workspace_cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            q.project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|pid| st.runtime.find_project_cwd(pid))
        });
    let scan = st
        .runtime
        .load_cached_workspace_instructions_scan(effective_cwd.as_deref());
    let skills: Vec<_> = scan
        .all_skills
        .into_iter()
        .filter(|s| s.user_invocable)
        .collect();
    Json(json!({ "ok": true, "skills": skills }))
}

fn json_err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "ok": false, "error": msg.into() }))).into_response()
}

pub async fn get_mcp_servers(
    State(st): State<AppState>,
    Query(q): Query<McpListQuery>,
) -> Json<serde_json::Value> {
    let servers = st
        .runtime
        .mcp_manager
        .list_servers(q.workspace_cwd.as_deref())
        .await;
    Json(json!({ "ok": true, "servers": servers }))
}

pub async fn put_mcp_server(
    State(st): State<AppState>,
    Path(name): Path<String>,
    Json(cfg): Json<McpServerConfig>,
) -> Response {
    let has_cmd = cfg
        .command
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let has_url = cfg
        .url
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    if cfg.effective_enabled() {
        if let Err(err) = evaluate_mcp_transport_admission(cfg.transport, has_cmd, has_url) {
            return json_err(StatusCode::BAD_REQUEST, err);
        }
    }
    if let Err(err) = upsert_humanagent_mcp_server(&st.runtime.config.data_root, &name, &cfg) {
        return json_err(StatusCode::BAD_REQUEST, err);
    }
    st.runtime.mcp_manager.invalidate_server(&name).await;
    st.runtime
        .mcp_events
        .reconcile_server_change(&st.runtime, &name)
        .await;
    st.runtime.invalidate_workspace_instructions_cache();

    let status = st
        .runtime
        .mcp_manager
        .list_servers(None)
        .await
        .into_iter()
        .find(|s| s.name == name.trim());
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "name": name.trim(), "server": status })),
    )
        .into_response()
}

pub async fn delete_mcp_server(
    State(st): State<AppState>,
    Path(name): Path<String>,
) -> Response {
    let removed = match remove_humanagent_mcp_server(&st.runtime.config.data_root, &name) {
        Ok(r) => r,
        Err(err) => return json_err(StatusCode::BAD_REQUEST, err),
    };
    st.runtime.mcp_manager.invalidate_server(&name).await;
    st.runtime
        .mcp_events
        .reconcile_server_change(&st.runtime, &name)
        .await;
    st.runtime.invalidate_workspace_instructions_cache();
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "name": name.trim(), "removed": removed })),
    )
        .into_response()
}

pub async fn post_probe_mcp_server(
    State(st): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<McpListQuery>,
) -> Response {
    match st
        .runtime
        .mcp_manager
        .probe_server(q.workspace_cwd.as_deref(), &name)
        .await
    {
        Ok((status, tools, events)) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "status": status, "tools": tools, "events": events })),
        )
            .into_response(),
        Err(err) => json_err(StatusCode::BAD_GATEWAY, err),
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpEventsListQuery {
    pub workspace_cwd: Option<String>,
    pub refresh: Option<bool>,
}

pub async fn get_mcp_server_events(
    State(st): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<McpEventsListQuery>,
) -> Response {
    let refresh = q.refresh.unwrap_or(false);
    match st
        .runtime
        .mcp_manager
        .list_events(q.workspace_cwd.as_deref(), &name, refresh)
        .await
    {
        Ok(events) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "server": name.trim(), "events": events })),
        )
            .into_response(),
        Err(err) => json_err(StatusCode::BAD_GATEWAY, err),
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSubscriptionsQuery {
    pub project_id: Option<String>,
    pub server: Option<String>,
}

pub async fn get_mcp_event_subscriptions(
    State(st): State<AppState>,
    Query(q): Query<McpSubscriptionsQuery>,
) -> Json<serde_json::Value> {
    let subscriptions = st
        .runtime
        .mcp_events
        .list_subscriptions(q.project_id.as_deref(), q.server.as_deref());
    Json(json!({ "ok": true, "subscriptions": subscriptions }))
}

pub async fn post_mcp_event_subscription(
    State(st): State<AppState>,
    Json(req): Json<McpEventSubscribeRequest>,
) -> Response {
    match st
        .runtime
        .mcp_events
        .create_subscription(&st.runtime, req)
        .await
    {
        Ok(sub) => (
            StatusCode::CREATED,
            Json(json!({ "ok": true, "subscription": sub })),
        )
            .into_response(),
        Err(err) => json_err(StatusCode::BAD_REQUEST, err),
    }
}

pub async fn delete_mcp_event_subscription(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    match st
        .runtime
        .mcp_events
        .delete_subscription(&st.runtime, &id)
        .await
    {
        Ok(removed) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "subscriptionId": id.trim(), "removed": removed })),
        )
            .into_response(),
        Err(err) => json_err(StatusCode::BAD_REQUEST, err),
    }
}

pub async fn post_pause_mcp_event_subscription(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    match st.runtime.mcp_events.pause_subscription(&id).await {
        Ok(sub) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "subscription": sub })),
        )
            .into_response(),
        Err(err) => json_err(StatusCode::BAD_REQUEST, err),
    }
}

pub async fn post_resume_mcp_event_subscription(
    State(st): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    match st
        .runtime
        .mcp_events
        .resume_subscription(&st.runtime, &id)
        .await
    {
        Ok(sub) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "subscription": sub })),
        )
            .into_response(),
        Err(err) => json_err(StatusCode::BAD_REQUEST, err),
    }
}

pub async fn post_mcp_webhook_ingress(
    State(st): State<AppState>,
    Path(subscription_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    match st
        .runtime
        .mcp_events
        .handle_incoming_webhook(&st.runtime, &subscription_id, &headers, &body)
        .await
    {
        Ok(result) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "result": result })),
        )
            .into_response(),
        Err(err) => {
            let status =
                StatusCode::from_u16(err.status_code()).unwrap_or(StatusCode::BAD_REQUEST);
            json_err(status, err.message())
        }
    }
}

pub async fn get_mcp_external_candidates(
    State(st): State<AppState>,
    Query(q): Query<McpListQuery>,
) -> Json<serde_json::Value> {
    let ws_path = q
        .workspace_cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(FsPath::new);
    let (candidates, sources) =
        scan_external_mcp_candidates_with_sources(&st.runtime.config.data_root, ws_path);
    Json(json!({ "ok": true, "candidates": candidates, "sources": sources }))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpImportBody {
    pub source_kind: String,
    pub name: String,
    pub workspace_cwd: Option<String>,
}

pub async fn post_import_mcp_server(
    State(st): State<AppState>,
    Json(body): Json<McpImportBody>,
) -> Response {
    let ws_path = body
        .workspace_cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(FsPath::new);
    let imported = match import_external_mcp_candidate(
        &st.runtime.config.data_root,
        ws_path,
        &body.source_kind,
        &body.name,
    ) {
        Ok(res) => res,
        Err(err) => return json_err(StatusCode::BAD_REQUEST, err),
    };
    st.runtime.mcp_manager.invalidate_server(&imported.name).await;
    st.runtime.invalidate_workspace_instructions_cache();

    let status = st
        .runtime
        .mcp_manager
        .list_servers(body.workspace_cwd.as_deref())
        .await
        .into_iter()
        .find(|s| s.name == imported.name);
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "name": imported.name, "server": status })),
    )
        .into_response()
}
