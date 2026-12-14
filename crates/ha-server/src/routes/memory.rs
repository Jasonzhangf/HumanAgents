use crate::AppState;
use axum::extract::{Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize, Default)]
pub struct MemoryPendingQuery {
    #[serde(rename = "projectId")]
    project_id: Option<String>,
    #[serde(rename = "summaryOnly")]
    summary_only: Option<bool>,
}

pub async fn get_memory_pending(
    State(st): State<AppState>,
    Query(q): Query<MemoryPendingQuery>,
) -> Json<Value> {
    if q.summary_only.unwrap_or(false) {
        Json(st.runtime.list_pending_memories_summary(q.project_id.as_deref()))
    } else {
        Json(st.runtime.list_pending_memories_grouped(q.project_id.as_deref()))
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

pub async fn get_approvals_inbox(
    State(query): State<ha_runtime::ApprovalInboxQueryHandle>,
) -> Json<Value> {
    Json(query.list_approval_inbox())
}
