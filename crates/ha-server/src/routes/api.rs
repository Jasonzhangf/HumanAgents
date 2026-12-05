use crate::AppState;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::stream::Stream;
use ha_operators::projection_op::{
    compact_snapshot_for_list, enrich_task_projection_json, truncate_json_strings,
};
use ha_types::ImageAttachment;
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;
pub fn compact_projected_task(mut t: ha_runtime::ProjectedTask) -> Value {
    compact_snapshot_for_list(&mut t.snapshot);
    let v = json!(t);
    enrich_task_projection_json(v, &t.snapshot)
}

pub async fn health(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "engine": "rust",
        "tasks": st.runtime.task_count(),
    }))
}

pub async fn liveness(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.liveness_status())
}

pub async fn auth_session() -> Json<Value> {
    Json(json!({ "authenticated": true, "local": true }))
}

pub async fn runtime_status(State(st): State<AppState>) -> Json<Value> {
    let mut v = st.runtime.liveness_status();
    if let Some(obj) = v.as_object_mut() {
        let compact: Vec<Value> = st
            .runtime
            .list_tasks(None)
            .into_iter()
            .map(compact_projected_task)
            .collect();
        obj.insert("tasks".into(), Value::Array(compact));
    }
    Json(v)
}

#[derive(Deserialize)]
pub struct ScopeQuery {
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
    #[serde(rename = "projectId")]
    project_id: Option<String>,
}

pub async fn scope_status(State(st): State<AppState>, Query(q): Query<ScopeQuery>) -> Json<Value> {
    let agent = q
        .agent_key
        .as_deref()
        .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
    Json(st.runtime.scope_status(agent, q.project_id.as_deref()))
}

pub async fn sse_events(
    State(st): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = st.runtime.subscribe_events();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(val) => Some(Ok(Event::default().event("update").data(val.to_string()))),
        Err(tokio_stream::wrappers::errors::BroadcastStreamRecvError::Lagged(skipped)) => {
            Some(Ok(Event::default()
                .event("update")
                .data(json!({ "kind": "resync", "data": { "skipped": skipped } }).to_string())))
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

#[derive(Deserialize)]
pub struct ListTasksQuery {
    #[serde(rename = "projectId")]
    project_id: Option<String>,
}

pub async fn list_tasks(State(st): State<AppState>, Query(q): Query<ListTasksQuery>) -> Json<Value> {
    let tasks: Vec<Value> = st
        .runtime
        .list_tasks(q.project_id.as_deref())
        .into_iter()
        .map(compact_projected_task)
        .collect();
    Json(json!({ "tasks": tasks }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTaskBody {
    title: Option<String>,
    directive: String,
    project_id: Option<String>,
    agent_key: Option<String>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    write_scope: Vec<String>,
    #[serde(default)]
    images: Vec<ImageAttachment>,
}

pub async fn create_task(
    State(st): State<AppState>,
    Json(body): Json<CreateTaskBody>,
) -> Response {
    let title = body
        .title
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| body.directive.chars().take(60).collect());
    match st.runtime.create_task(
        ha_operators::task_ops::TaskCreateInput {
            title,
            directive: body.directive,
            project_id: body.project_id,
            agent_key: body.agent_key,
            depends_on: body.depends_on,
            write_scope: body.write_scope,
            images: body.images,
            ..Default::default()
        },
        true,
    ) {
        Ok(task) => (StatusCode::CREATED, Json(json!(task))).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn get_task(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.get_task(&id) {
        Some(t) => {
            let journal = st.runtime.read_task_journal_tail(&id, 200);
            let trace = st.runtime.read_task_trace_tail(&id, 200);
            Json(json!({ "task": t, "journal": journal, "trace": trace })).into_response()
        }
        None => (StatusCode::NOT_FOUND, Json(json!({ "error": "unknown task" }))).into_response(),
    }
}

pub async fn resume_task(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.enqueue(&id) {
        Ok(()) => match st.runtime.get_task(&id) {
            Some(t) => Json(json!(t)).into_response(),
            None => (StatusCode::NOT_FOUND, Json(json!({ "error": "unknown task" }))).into_response(),
        },
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn get_trace(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let entries = st.runtime.read_task_trace_tail(&id, 120);
    Json(json!({ "taskId": id, "trace": entries, "entries": entries }))
}

pub async fn get_workspaces(State(st): State<AppState>) -> Json<Value> {
    Json(json!(st.runtime.list_workspaces()))
}

#[derive(Deserialize)]
pub struct CreateWorkspaceBody {
    name: String,
    cwd: String,
}

pub async fn post_workspace(State(st): State<AppState>, Json(body): Json<CreateWorkspaceBody>) -> Response {
    let name = body.name.trim();
    let cwd = body.cwd.trim();
    if name.is_empty() || cwd.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "workspace name and cwd are required" })),
        )
            .into_response();
    }
    let ws = st.runtime.create_workspace(name, cwd);
    Json(json!({ "workspace": ws })).into_response()
}

#[derive(Deserialize)]
pub struct UpdateWorkspaceBody {
    name: Option<String>,
    cwd: Option<String>,
}

pub async fn patch_workspace(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<UpdateWorkspaceBody>,
) -> Response {
    match st
        .runtime
        .update_workspace(&id, body.name.as_deref(), body.cwd.as_deref())
    {
        Ok(ws) => Json(json!({ "workspace": ws })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn delete_workspace(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match st.runtime.delete_workspace(&id) {
        Ok(()) => Json(json!({ "deleted": true, "id": id })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub struct CreateProjectBody {
    name: String,
}

pub async fn post_workspace_project(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<CreateProjectBody>,
) -> Response {
    match st.runtime.create_project(&id, &body.name) {
        Ok(p) => Json(json!(p)).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub struct UpdateProjectBody {
    name: Option<String>,
    cwd: Option<String>,
}

pub async fn patch_project(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<UpdateProjectBody>,
) -> Response {
    match st
        .runtime
        .update_project(&id, body.name.as_deref(), body.cwd.as_deref())
    {
        Ok(p) => Json(json!({ "project": p })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn delete_project(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match st.runtime.delete_project(&id) {
        Ok(()) => Json(json!({ "deleted": true, "id": id })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn get_project_overview(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    Json(st.runtime.scope_status(&format!("{id}:explicit"), Some(&id)))
}

pub async fn get_agent_state(State(st): State<AppState>, AxumPath(key): AxumPath<String>) -> Json<Value> {
    let tasks: Vec<Value> = st
        .runtime
        .list_tasks_for_agent(Some(&key))
        .into_iter()
        .map(compact_projected_task)
        .collect();
    let approvals: Vec<Value> = st
        .runtime
        .list_pending_approvals_for_agent(Some(&key))
        .into_iter()
        .map(compact_projected_task)
        .collect();
    Json(json!({
        "agentKey": key,
        "board": [],
        "tickets": [],
        "inbox": [],
        "allowedPaths": st.runtime.list_allowed_paths(),
        "tasks": tasks,
        "approvals": approvals,
    }))
}

#[derive(Deserialize, Default)]
pub struct DebugContextQuery {
    #[serde(rename = "taskId")]
    task_id: Option<String>,
}

pub async fn get_agent_debug_context(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Query(q): Query<DebugContextQuery>,
) -> Json<Value> {
    Json(
        st.runtime
            .build_agent_debug_context(&key, q.task_id.as_deref()),
    )
}

#[derive(Deserialize)]
pub struct AgentRuntimeBody {
    action: Option<String>,
}

pub async fn post_agent_runtime(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<AgentRuntimeBody>,
) -> Json<Value> {
    let live = body.action.as_deref() != Some("sleep");
    let ok = st.runtime.set_agent_live(&key, live);
    Json(json!({ "ok": ok, "agentKey": key, "live": live }))
}

#[derive(Deserialize)]
pub struct ModeBody {
    mode: ha_types::SandboxMode,
}

pub async fn set_runtime_mode(State(st): State<AppState>, Json(body): Json<ModeBody>) -> Json<Value> {
    let mode = st.runtime.set_sandbox_mode(body.mode);
    Json(json!({ "ok": true, "sandboxMode": mode }))
}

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

pub async fn post_memory_approve(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let ok = st.runtime.resolve_pending_memory(&id, true);
    Json(json!({ "ok": ok, "id": id, "status": "approved" }))
}

pub async fn post_memory_remove(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let ok = st.runtime.resolve_pending_memory(&id, false);
    Json(json!({ "ok": ok, "id": id, "status": "removed" }))
}

#[derive(Deserialize)]
pub struct BoardItemBody {
    item: String,
}

pub async fn post_agent_board(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<BoardItemBody>,
) -> Json<Value> {
    let ok = st.runtime.add_project_board_item(&key, &body.item, false);
    Json(json!({ "ok": ok }))
}

#[derive(Deserialize)]
pub struct TicketBody {
    ticket: String,
}

pub async fn post_agent_ticket(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<TicketBody>,
) -> Json<Value> {
    let ok = st.runtime.add_project_board_item(&key, &body.ticket, true);
    Json(json!({ "ok": ok }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCommBody {
    to_agent_key: String,
    #[serde(default)]
    subject: String,
    body: String,
}

pub async fn post_agent_comm(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<AgentCommBody>,
) -> Response {
    match st
        .runtime
        .send_agent_comm(&key, &body.to_agent_key, &body.subject, &body.body)
    {
        Ok(v) => Json(v).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub struct AgentPathBody {
    path: String,
}

pub async fn post_agent_path(
    State(st): State<AppState>,
    AxumPath(_key): AxumPath<String>,
    Json(body): Json<AgentPathBody>,
) -> Response {
    match st.runtime.add_allowed_path(&body.path) {
        Ok(paths) => Json(json!({ "ok": true, "paths": paths })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub struct SeqBody {
    seq: u64,
}

pub async fn post_session_remove(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<SeqBody>,
) -> Json<Value> {
    let ok = st.runtime.remove_chat_seq(&key, body.seq);
    Json(json!({ "ok": ok, "seq": body.seq }))
}

#[derive(Deserialize)]
pub struct RerunBody {
    seq: u64,
    input: String,
}

pub async fn post_session_rerun(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<RerunBody>,
) -> Response {
    let _ = st.runtime.remove_chat_seq(&key, body.seq);
    match st.runtime.receive_chat(&body.input, Some(&key), None, Vec::new()).await {
        Ok(val) => Json(val).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn post_task_remove(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let ok = st.runtime.remove_task_entry(&id);
    Json(json!({ "ok": ok, "taskId": id }))
}

pub async fn post_task_archive(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.set_task_archived(&id, true) {
        Ok(t) => Json(json!({ "ok": true, "task": compact_projected_task(t) })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err.to_string() }))).into_response(),
    }
}

pub async fn post_task_unarchive(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.set_task_archived(&id, false) {
        Ok(t) => Json(json!({ "ok": true, "task": compact_projected_task(t) })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub struct ArchivedTasksQuery {
    q: Option<String>,
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
}

pub async fn get_archived_tasks(
    State(st): State<AppState>,
    Query(query): Query<ArchivedTasksQuery>,
) -> Json<Value> {
    let tasks: Vec<Value> = st
        .runtime
        .search_archived_tasks(query.q.as_deref().unwrap_or(""), query.agent_key.as_deref())
        .into_iter()
        .map(compact_projected_task)
        .collect();
    Json(json!({ "tasks": tasks }))
}

#[derive(Deserialize)]
pub struct SearchCheckpointsQuery {
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
    q: Option<String>,
    before: Option<String>,
    #[serde(rename = "onDate")]
    on_date: Option<String>,
    sort: Option<String>,
}

pub async fn get_checkpoints_search(
    State(st): State<AppState>,
    Query(query): Query<SearchCheckpointsQuery>,
) -> Json<Value> {
    let sort_asc = query.sort.as_deref() == Some("asc");
    let items = st.runtime.search_checkpoints(
        query.agent_key.as_deref(),
        query.q.as_deref(),
        query.before.as_deref(),
        query.on_date.as_deref(),
        sort_asc,
    );
    Json(json!({ "count": items.len(), "checkpoints": items }))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PruneCheckpointsBody {
    agent_key: Option<String>,
    #[serde(default)]
    checkpoint_ids: Vec<String>,
    keyword: Option<String>,
    before: Option<String>,
    on_date: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

pub async fn post_checkpoints_prune(
    State(st): State<AppState>,
    Json(body): Json<PruneCheckpointsBody>,
) -> Json<Value> {
    Json(st.runtime.prune_checkpoints(
        body.agent_key.as_deref(),
        &body.checkpoint_ids,
        body.keyword.as_deref(),
        body.before.as_deref(),
        body.on_date.as_deref(),
        body.dry_run,
    ))
}

#[derive(Deserialize, Default)]
pub struct EditCheckpointBody {
    title: Option<String>,
    summary: Option<String>,
    detail: Option<String>,
}

pub async fn post_checkpoint_edit(
    State(st): State<AppState>,
    AxumPath((task_id, ckpt_id)): AxumPath<(String, String)>,
    Json(body): Json<EditCheckpointBody>,
) -> Response {
    match st.runtime.edit_checkpoint(
        &task_id,
        &ckpt_id,
        body.title.as_deref(),
        body.summary.as_deref(),
        body.detail.as_deref(),
    ) {
        Ok(t) => Json(json!({ "ok": true, "task": compact_projected_task(t) })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err.to_string() }))).into_response(),
    }
}

pub async fn post_checkpoint_remove(
    State(st): State<AppState>,
    AxumPath((task_id, ckpt_id)): AxumPath<(String, String)>,
) -> Response {
    match st.runtime.remove_checkpoint(&task_id, &ckpt_id) {
        Ok(t) => Json(json!({ "ok": true, "task": compact_projected_task(t) })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err.to_string() }))).into_response(),
    }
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
        .resolve_task_approval(
            &id,
            &body.decision,
            body.actor.as_deref().unwrap_or("human"),
            body.note.as_deref(),
        )
        .await
    {
        Ok(task) => Json(json!({ "ok": true, "task": task })).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EscalateBody {
    kind: Option<ha_types::ApprovalKind>,
    reason: String,
    requested_by: Option<String>,
}

pub async fn post_task_escalate(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<EscalateBody>,
) -> Response {
    let kind = body.kind.unwrap_or(ha_types::ApprovalKind::Permission);
    match st.runtime.escalate_task_blocked(
        &id,
        kind,
        &body.reason,
        body.requested_by
            .as_deref()
            .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY),
    ) {
        Ok(task) => Json(json!({ "ok": true, "task": task })).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub struct ChatHistoryQuery {
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
}

pub async fn get_chat_history(State(st): State<AppState>, Query(q): Query<ChatHistoryQuery>) -> Json<Value> {
    let raw_msgs = st.runtime.read_chat_history(q.agent_key.as_deref());
    let start = raw_msgs.len().saturating_sub(60);
    let messages: Vec<Value> = raw_msgs[start..]
        .iter()
        .map(|m| truncate_json_strings(&json!(m), 4_000))
        .collect();
    let tasks: Vec<Value> = st
        .runtime
        .list_tasks_for_agent(q.agent_key.as_deref())
        .into_iter()
        .map(|t| {
            let mut v = compact_projected_task(t);
            v["steps"] = json!([]);
            v
        })
        .collect();
    Json(json!({ "messages": messages, "tasks": tasks }))
}

#[derive(Deserialize, Default)]
pub struct StopBody {
    reason: Option<String>,
}

pub async fn stop_task(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<StopBody>>,
) -> Response {
    let reason = body.and_then(|b| b.0.reason).unwrap_or_else(|| "operator-stop".into());
    match st.runtime.stop_task(&id, &reason).await {
        Ok(t) => Json(json!(t)).into_response(),
        Err(err) => (StatusCode::NOT_FOUND, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
pub struct SteerBody {
    directive: String,
    #[serde(default)]
    images: Vec<ImageAttachment>,
}

pub async fn steer_task(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<SteerBody>,
) -> Response {
    match st.runtime.steer_task(&id, &body.directive, body.images).await {
        Ok(t) => Json(json!(t)).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn get_checkpoints(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.get_task(&id) {
        Some(t) => {
            let layers = st.runtime.read_checkpoint_index_layers(&id);
            Json(json!({
                "taskId": id,
                "checkpoints": t.snapshot.checkpoints,
                "indexLayers": layers,
            }))
            .into_response()
        }
        None => (StatusCode::NOT_FOUND, Json(json!({ "error": "unknown task" }))).into_response(),
    }
}

pub async fn get_journal(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let entries = st.runtime.read_task_journal_tail(&id, 500);
    Json(json!({ "taskId": id, "entries": entries }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConcurrencyBody {
    high_concurrency: Option<bool>,
    max_concurrency: Option<usize>,
}

pub async fn set_project_concurrency(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<ConcurrencyBody>,
) -> Json<Value> {
    let updated = st
        .runtime
        .set_project_concurrency(&id, body.high_concurrency, body.max_concurrency);
    Json(json!({
        "projectId": id,
        "concurrency": updated,
        "globalMaxConcurrency": st.runtime.config.max_concurrent_tasks,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatBody {
    input: Option<String>,
    text: Option<String>,
    agent_key: Option<String>,
    task_id: Option<String>,
    #[serde(default)]
    images: Vec<ImageAttachment>,
}

pub async fn post_chat(State(st): State<AppState>, Json(body): Json<ChatBody>) -> Response {
    let raw_text = body.input.or(body.text).unwrap_or_default().trim().to_string();
    let text = if raw_text.is_empty() && !body.images.is_empty() {
        "请分析我附上的图片".to_string()
    } else {
        raw_text
    };
    if text.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "input or images is required" }))).into_response();
    }
    match st
        .runtime
        .receive_chat(&text, body.agent_key.as_deref(), body.task_id.as_deref(), body.images)
        .await
    {
        Ok(val) => Json(val).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

