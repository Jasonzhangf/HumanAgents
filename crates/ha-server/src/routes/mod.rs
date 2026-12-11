//! Owns domain HTTP handlers and static-UI responses for the server router.
//! `resource_op` and `query_table` provide unified declarative command/query dispatch tables.
pub mod api;
mod design;
mod memory;
mod patrol_cluster;
mod providers;
mod query_table;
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

pub(crate) fn attach_available_ops<T: Serialize>(mut val: Value, ops: T) -> Value {
    if let Some(obj) = val.as_object_mut() {
        obj.insert("availableOperations".into(), json!(ops));
    }
    val
}

pub(crate) fn json_ok_or_bad_request<E: std::fmt::Display>(res: Result<Value, E>) -> Response {
    match res {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}

pub(crate) fn json_created_or_bad_request<E: std::fmt::Display>(res: Result<Value, E>) -> Response {
    match res {
        Ok(v) => (StatusCode::CREATED, Json(v)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e.to_string() }))).into_response(),
    }
}
