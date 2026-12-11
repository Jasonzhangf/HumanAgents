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

pub async fn post_memory_rejection_reflection_flush(State(st): State<AppState>) -> Json<Value> {
    let task_id = st.runtime.trigger_rejection_habit_reflection();
    Json(json!({
        "ok": true,
        "triggered": task_id.is_some(),
        "taskId": task_id
    }))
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
