use crate::AppState;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignDocQuery {
    #[serde(default)]
    pub download: Option<String>,
}

pub(super) fn enrich_design_json(session: &ha_types::DesignSession) -> Value {
    let ops = ha_runtime::KernelRuntime::design_available_operations(session);
    let control = ha_operators::subjects::s8_design_lifecycle::project_design_control(session, &ops);
    let mut val = super::attach_available_ops(json!(session), ops);
    if let Some(obj) = val.as_object_mut() {
        obj.insert("controlProjection".into(), control);
    }
    val
}

pub async fn get_design_document(
    State(state): State<AppState>,
    Path(design_id): Path<String>,
    Query(q): Query<DesignDocQuery>,
) -> Response {
    match state.runtime.read_design_document(&design_id) {
        Ok((filename, _abs_path, content)) => {
            let as_download = q.download.as_deref().is_some_and(ha_types::is_truthy_flag);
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

