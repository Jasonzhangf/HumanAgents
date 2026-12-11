use super::api::compact_projected_task;
use crate::AppState;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ha_types::{ApprovalChannel, ApprovalOutcome};
use serde::Deserialize;
use serde_json::{json, Value};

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
    super::json_ok_or_bad_request(st.runtime.start_approval_independent_audit(&id))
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
    let actor_str = body
        .actor
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("human");
    let channel = if actor_str.eq_ignore_ascii_case("human") {
        ApprovalChannel::Human
    } else {
        ApprovalChannel::Agent
    };
    match st
        .runtime
        .resolve_task_approval_decision(
            &id,
            &body.decision,
            actor_str,
            body.note.as_deref(),
            channel,
        )
        .await
    {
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
