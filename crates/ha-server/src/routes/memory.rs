use crate::AppState;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ha_types::{ApprovalChannel, ApprovalOutcome};
use serde::Deserialize;
use serde_json::{json, Value};
use super::api::compact_projected_task;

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

pub async fn get_memory_stored(
    State(st): State<AppState>,
    Query(q): Query<MemoryPendingQuery>,
) -> Json<Value> {
    let rt = st.runtime.clone();
    let pid = q.project_id.clone();
    let res = tokio::task::spawn_blocking(move || rt.list_stored_memories(pid.as_deref()))
        .await
        .unwrap_or_else(|_| json!({ "ok": false, "total": 0, "items": [] }));
    Json(res)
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

pub async fn post_memory_rejection_reflection_flush(State(st): State<AppState>) -> Json<Value> {
    let task_id = st.runtime.trigger_rejection_habit_reflection();
    Json(json!({
        "ok": true,
        "triggered": task_id.is_some(),
        "taskId": task_id
    }))
}

pub async fn get_memory_reconcile(
    State(st): State<AppState>,
    Query(q): Query<MemoryPendingQuery>,
) -> Json<Value> {
    Json(st.runtime.list_memory_reconcile_state(q.project_id.as_deref()))
}

pub async fn post_memory_reconcile_run(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let project_id = body
        .get("projectId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match st.runtime.start_memory_reconcile(project_id) {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn post_memory_reconcile_resolve(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    let action = body
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let note = body.get("note").and_then(|v| v.as_str());
    match st.runtime.resolve_memory_reconcile_conflict(&id, action, note) {
        Ok(Some(res)) => (StatusCode::OK, Json(res)).into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("reconcile conflict not found: {id}") })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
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

pub async fn get_approvals_inbox(
    State(query): State<ha_runtime::ApprovalInboxQueryHandle>,
) -> Json<Value> {
    Json(query.list_approval_inbox())
}

pub async fn post_approval_audit(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match st.runtime.start_approval_independent_audit(&id) {
        Ok(v) => (StatusCode::OK, Json(v)).into_response(),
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
    // The local Owner UI is the human surface: identity comes from this channel, and an `actor`
    // label in the body can neither grant nor withhold human capability authority.
    Json(
        st.runtime
            .resolve_approval_inbox_batch(batch, actor, ApprovalChannel::Human)
            .await,
    )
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
        .resolve_task_approval_decision(
            &id,
            &body.decision,
            body.actor.as_deref().unwrap_or("human"),
            body.note.as_deref(),
            ApprovalChannel::Human,
        )
        .await
    {
        // Report what the decision actually did: a capability refusal is not an approval.
        Ok(resolution) => Json(json!({
            "ok": matches!(resolution.outcome, ApprovalOutcome::Approved),
            "decision": resolution.outcome.decision_label(),
            "capability": resolution.outcome.refused_capability(),
            "task": resolution.task,
        }))
        .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

