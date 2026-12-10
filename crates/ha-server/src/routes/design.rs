use crate::AppState;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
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
pub struct DesignParticipantsBody {
    pub participants: Vec<ha_types::DesignParticipant>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignDocQuery {
    #[serde(default)]
    pub download: Option<String>,
}

fn enrich_design_json(session: &ha_types::DesignSession) -> Value {
    super::attach_available_ops(
        json!(session),
        ha_runtime::KernelRuntime::design_available_operations(session),
    )
}

fn design_result<E: std::fmt::Display>(
    res: Result<ha_types::DesignSession, E>,
    ok_status: StatusCode,
    err_status: StatusCode,
) -> (StatusCode, Json<Value>) {
    super::json_tuple_or_err(
        res.map(|s| json!({ "ok": true, "design": enrich_design_json(&s) })),
        ok_status,
        err_status,
    )
}

pub async fn list_designs(
    State(state): State<AppState>,
    Query(q): Query<ListDesignsQuery>,
) -> Json<Value> {
    let sessions: Vec<Value> = state
        .runtime
        .list_design_sessions(q.project_id.as_deref())
        .iter()
        .map(enrich_design_json)
        .collect();
    Json(json!({
        "ok": true,
        "designs": sessions,
    }))
}

pub async fn post_design(
    State(state): State<AppState>,
    Json(body): Json<DesignCreateInput>,
) -> (StatusCode, Json<Value>) {
    design_result(state.runtime.create_design_session(body), StatusCode::CREATED, StatusCode::BAD_REQUEST)
}

pub async fn get_design(
    State(state): State<AppState>,
    Path(design_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    design_result(state.runtime.get_design_session(&design_id), StatusCode::OK, StatusCode::NOT_FOUND)
}

pub async fn delete_design(
    State(state): State<AppState>,
    Path(design_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    super::json_tuple_or_err(
        state.runtime.delete_design_session(&design_id).map(|()| json!({ "ok": true })),
        StatusCode::OK,
        StatusCode::BAD_REQUEST,
    )
}

pub async fn get_design_document(
    State(state): State<AppState>,
    Path(design_id): Path<String>,
    Query(q): Query<DesignDocQuery>,
) -> Response {
    match state.runtime.read_design_document(&design_id) {
        Ok((filename, _abs_path, content)) => {
            let as_download = matches!(
                q.download.as_deref(),
                Some("1" | "true" | "yes")
            );
            let disp = if as_download {
                format!("attachment; filename=\"{filename}\"")
            } else {
                format!("inline; filename=\"{filename}\"")
            };
            (
                [
                    (header::CONTENT_TYPE, "text/markdown; charset=utf-8".to_string()),
                    (header::CONTENT_DISPOSITION, disp),
                    (header::CACHE_CONTROL, "no-store".to_string()),
                ],
                content,
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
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
