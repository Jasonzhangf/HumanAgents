use crate::AppState;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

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


