//! Owns domain HTTP handlers and static-UI responses for the server router.
//! api re-exports memory, cluster/patrol, provider, system, task, and ticket/bug handlers.
//! ui serves the frontend; crate-level router assembly remains the single routing entry.
//! Handlers adapt requests to runtime services rather than owning the runtime state machine.
pub mod api;
mod design;
mod memory;
mod patrol_cluster;
mod providers;
mod resource_op;
mod system;
mod tasks;
mod tickets_bugs;
pub mod ui;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use serde_json::{json, Value};

/// Attaches FSM-computed `availableOperations` onto any serialized JSON object projection.
pub(crate) fn attach_available_ops<T: Serialize>(mut val: Value, ops: T) -> Value {
    if let Some(obj) = val.as_object_mut() {
        obj.insert("availableOperations".into(), json!(ops));
    }
    val
}

/// Uniform HTTP JSON adapter for `Result<Value, E>` (200 OK or 400 Bad Request).
pub(crate) fn json_ok_or_bad_request<E: std::fmt::Display>(res: Result<Value, E>) -> Response {
    match res {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

/// Uniform HTTP JSON adapter for `Result<Value, E>` (201 Created or 400 Bad Request).
pub(crate) fn json_created_or_bad_request<E: std::fmt::Display>(res: Result<Value, E>) -> Response {
    match res {
        Ok(v) => (StatusCode::CREATED, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

/// Uniform `(StatusCode, Json<Value>)` adapter for domain handlers with configurable status codes.
pub(crate) fn json_tuple_or_err<E: std::fmt::Display>(
    res: Result<Value, E>,
    ok_status: StatusCode,
    err_status: StatusCode,
) -> (StatusCode, Json<Value>) {
    match res {
        Ok(v) => (ok_status, Json(v)),
        Err(e) => (err_status, Json(json!({ "ok": false, "error": e.to_string() }))),
    }
}
