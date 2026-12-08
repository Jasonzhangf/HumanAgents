use crate::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use ha_types::DesignCreateInput;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListDesignsQuery {
    pub project_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignInterjectBody {
    pub content: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignContinueBody {
    pub extra_rounds: Option<u32>,
    pub guidance: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignParticipantsBody {
    pub participants: Vec<ha_types::DesignParticipant>,
}

pub async fn list_designs(
    State(state): State<AppState>,
    Query(q): Query<ListDesignsQuery>,
) -> Json<Value> {
    let sessions = state
        .runtime
        .list_design_sessions(q.project_id.as_deref());
    Json(json!({
        "ok": true,
        "designs": sessions,
    }))
}

pub async fn list_design_seeds(State(state): State<AppState>) -> Json<Value> {
    let seeds = state.runtime.list_design_seed_docs();
    Json(json!({
        "ok": true,
        "seeds": seeds,
    }))
}

pub async fn post_design(
    State(state): State<AppState>,
    Json(body): Json<DesignCreateInput>,
) -> (StatusCode, Json<Value>) {
    match state.runtime.create_design_session(body) {
        Ok(session) => (
            StatusCode::CREATED,
            Json(json!({ "ok": true, "design": session })),
        ),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        ),
    }
}

pub async fn get_design(
    State(state): State<AppState>,
    Path(design_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    match state.runtime.get_design_session(&design_id) {
        Ok(session) => (StatusCode::OK, Json(json!({ "ok": true, "design": session }))),
        Err(err) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": err.to_string() })),
        ),
    }
}

pub async fn delete_design(
    State(state): State<AppState>,
    Path(design_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    match state.runtime.delete_design_session(&design_id) {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        ),
    }
}

pub async fn post_design_interject(
    State(state): State<AppState>,
    Path(design_id): Path<String>,
    Json(body): Json<DesignInterjectBody>,
) -> (StatusCode, Json<Value>) {
    match state
        .runtime
        .interject_design_session(&design_id, &body.content)
    {
        Ok(session) => (StatusCode::OK, Json(json!({ "ok": true, "design": session }))),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        ),
    }
}

pub async fn post_design_continue(
    State(state): State<AppState>,
    Path(design_id): Path<String>,
    Json(body): Json<DesignContinueBody>,
) -> (StatusCode, Json<Value>) {
    match state.runtime.continue_design_session(
        &design_id,
        body.extra_rounds,
        body.guidance.as_deref(),
    ) {
        Ok(session) => (StatusCode::OK, Json(json!({ "ok": true, "design": session }))),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        ),
    }
}

pub async fn post_design_stop(
    State(state): State<AppState>,
    Path(design_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    match state.runtime.stop_design_session(&design_id) {
        Ok(session) => (StatusCode::OK, Json(json!({ "ok": true, "design": session }))),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        ),
    }
}

pub async fn post_design_finalize(
    State(state): State<AppState>,
    Path(design_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    match state.runtime.finalize_design_session(&design_id) {
        Ok(session) => (StatusCode::OK, Json(json!({ "ok": true, "design": session }))),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        ),
    }
}

pub async fn post_design_deliver_ticket(
    State(state): State<AppState>,
    Path(design_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    match state.runtime.deliver_design_to_ticket(&design_id) {
        Ok(payload) => (StatusCode::OK, Json(payload)),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        ),
    }
}

pub async fn patch_design_participants(
    State(state): State<AppState>,
    Path(design_id): Path<String>,
    Json(body): Json<DesignParticipantsBody>,
) -> (StatusCode, Json<Value>) {
    match state
        .runtime
        .update_design_participants(&design_id, body.participants)
    {
        Ok(session) => (StatusCode::OK, Json(json!({ "ok": true, "design": session }))),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        ),
    }
}
