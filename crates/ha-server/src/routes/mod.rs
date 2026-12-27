//! Owns domain HTTP handlers and static-UI responses for the server router.
//! `resource_op` and `query_table` provide unified declarative command/query dispatch tables.
mod design;
mod mcp;
mod memory;
mod patrol_cluster;
mod providers;
mod query_table;
mod resource_op;
mod system;
mod tasks;
mod tickets_bugs;
pub mod ui;

pub use design::*;
pub use mcp::*;
pub use memory::*;
pub use patrol_cluster::*;
pub use providers::*;
pub use query_table::*;
pub use resource_op::*;
pub use system::*;
pub use tasks::*;
pub use tickets_bugs::*;

pub mod api {
    pub use super::*;
}

use ha_operators::projection_op::enrich_task_projection_json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use serde_json::{json, Value};

pub fn compact_projected_task(mut t: ha_runtime::ProjectedTask) -> Value {
    ha_runtime::compact_snapshot_for_list_preserving_active_plan(&mut t.snapshot);
    let v = json!(t);
    enrich_task_projection_json(v, &t.snapshot)
}

pub(crate) fn attach_available_ops<T: Serialize>(mut val: Value, ops: T) -> Value {
    if let Some(obj) = val.as_object_mut() {
        obj.insert("availableOperations".into(), json!(ops));
    }
    val
}

/// Single JSON error envelope for every HTTP route: always `{ "ok": false, "error": <message> }`.
pub(crate) fn error_json(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "ok": false, "error": msg.into() })))
}

/// Single HTTP error response converter `(StatusCode, message) -> Response`.
pub(crate) fn api_error(status: StatusCode, msg: impl Into<String>) -> Response {
    error_json(status, msg).into_response()
}

pub(crate) fn json_ok_or_bad_request<E: std::fmt::Display>(res: Result<Value, E>) -> Response {
    match res {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => api_error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

pub(crate) fn json_created_or_bad_request<E: std::fmt::Display>(res: Result<Value, E>) -> Response {
    match res {
        Ok(v) => (StatusCode::CREATED, Json(v)).into_response(),
        Err(e) => api_error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}
