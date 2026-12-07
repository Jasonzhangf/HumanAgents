use crate::AppState;
use ha_runtime::OrchestrationGateway;
use ha_runtime::CreateTrustLevel;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use super::api::compact_projected_task;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::stream::Stream;
use ha_operators::projection_op::{compact_checkpoint, compact_debug_request, truncate_json_strings};
use ha_types::{ImageAttachment, KernelError};
use std::convert::Infallible;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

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
        Err(_) => None,
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

#[derive(Deserialize)]
pub struct ListTasksQuery {
    #[serde(rename = "projectId")]
    project_id: Option<String>,
}

fn hash_tasks_fingerprint(tasks: &[ha_runtime::ProjectedTask], hasher: &mut DefaultHasher) {
    tasks.len().hash(hasher);
    for pt in tasks {
        let t = &pt.snapshot;
        t.task_id.hash(hasher);
        std::mem::discriminant(&t.status).hash(hasher);
        t.updated_at.hash(hasher);
        t.owner_epoch.hash(hasher);
        t.turn_count.hash(hasher);
        t.archived.hash(hasher);
        if let Some(ap) = &t.pending_approval {
            ap.approval_id.hash(hasher);
        }
        if let Some(q) = &t.waiting_question {
            q.len().hash(hasher);
        }
        if let Some(ask) = &t.pending_ask {
            ask.options.len().hash(hasher);
        }
    }
}

fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|raw| raw.split(',').any(|p| p.trim() == etag || p.trim() == "*"))
        .unwrap_or(false)
}

fn json_with_etag(body: Value, etag: &str) -> Response {
    let mut resp = Json(body).into_response();
    if let Ok(val) = HeaderValue::from_str(etag) {
        resp.headers_mut().insert(header::ETAG, val);
    }
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp
}

fn not_modified_with_etag(etag: &str) -> Response {
    let mut resp = StatusCode::NOT_MODIFIED.into_response();
    if let Ok(val) = HeaderValue::from_str(etag) {
        resp.headers_mut().insert(header::ETAG, val);
    }
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp
}

pub async fn list_tasks(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ListTasksQuery>,
) -> Response {
    let raw_tasks = st.runtime.list_tasks(q.project_id.as_deref());
    let mut hasher = DefaultHasher::new();
    q.project_id.hash(&mut hasher);
    hash_tasks_fingerprint(&raw_tasks, &mut hasher);
    let etag = format!("\"tasks-{:016x}\"", hasher.finish());
    if etag_matches(&headers, &etag) {
        return not_modified_with_etag(&etag);
    }
    let tasks: Vec<Value> = raw_tasks.into_iter().map(compact_projected_task).collect();
    json_with_etag(json!({ "tasks": tasks }), &etag)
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
    // External HTTP entry (`BUG-0025`): this handler owns *only* the HTTP mapping. The inbound
    // role gate lives exclusively in `KernelRuntime::create_task(.., CreateTrustLevel::External)`,
    // which returns the typed `KernelError::InboundRoleForbidden`. Duplicating role checks here
    // would create a second source of truth (and the previous copy was already bypassed by the
    // sibling audit routes).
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
        CreateTrustLevel::External,
    ) {
        Ok(task) => (StatusCode::CREATED, Json(json!(task))).into_response(),
        Err(err) => inbound_create_error_response(err),
    }
}

/// Map a task-creation `KernelError` onto its HTTP status (`BUG-0025`).
///
/// Typed matching, never string-prefix matching: an inbound role violation is a client
/// authorization failure (`403`), everything else stays `400`.
fn inbound_create_error_response(err: KernelError) -> Response {
    let status = match err {
        KernelError::InboundRoleForbidden { .. } => StatusCode::FORBIDDEN,
        _ => StatusCode::BAD_REQUEST,
    };
    (status, Json(json!({ "error": err.to_string() }))).into_response()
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
    match st.runtime.resume_task_by_actor(&id, "user") {
        Ok(t) => Json(json!(t)).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn get_trace(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let entries = st.runtime.read_task_trace_tail(&id, 120);
    Json(json!({ "taskId": id, "trace": entries, "entries": entries }))
}

pub async fn get_agent_state(State(st): State<AppState>, AxumPath(key): AxumPath<String>) -> Json<Value> {
    let proj_id = ha_types::project_id_from_agent_key(&key);
    let pid_opt = if proj_id.is_empty() { None } else { Some(proj_id) };
    let unified = st.runtime.unified_state_snapshot(&key, pid_opt);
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
        "board": unified.get("board").cloned().unwrap_or_else(|| json!({})),
        "tickets": unified.get("tickets").cloned().unwrap_or_else(|| json!([])),
        "scope": unified.get("scope").cloned().unwrap_or_else(|| json!({})),
        "inbox": st.runtime.list_agent_inbox(&key),
        "allowedPaths": st.runtime.list_agent_allowed_paths(&key),
        "tasks": tasks,
        "approvals": approvals,
    }))
}

#[derive(Deserialize, Default)]
pub struct DebugContextQuery {
    #[serde(rename = "taskId")]
    task_id: Option<String>,
    #[serde(rename = "reqIndex")]
    req_index: Option<usize>,
}

pub async fn get_agent_debug_context(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Query(q): Query<DebugContextQuery>,
) -> Json<Value> {
    let tasks = st.runtime.gateway_list_tasks_for_agent(Some(&key));
    let latest = q
        .task_id
        .as_deref()
        .and_then(|tid| st.runtime.gateway_get_task(tid))
        .or_else(|| tasks.first().cloned());
    let proj = st
        .runtime
        .gateway_debug_context_projection(&key, latest.as_ref());
    let role_prompt = proj.role_prompt;
    let system_prompt = proj.system_prompt;
    let tools: Vec<Value> = proj
        .tools
        .into_iter()
        .map(|t| json!({ "name": t.name, "description": t.description }))
        .collect();
    let ckpts = latest
        .as_ref()
        .map(|t| t.snapshot.checkpoints.clone())
        .unwrap_or_default();
    let ckpt_count = ckpts.len();
    // Read a bounded recent tail (up to 120 requests / 4MB) so periodic UI refreshes never
    // load an unbounded multi-hundred-MB debug trace file into RAM on Tokio worker threads.
    let all_reqs_raw = st
        .runtime
        .gateway_replay_debug_trace_tail(&key, 120, 4 * 1024 * 1024);
    let filtered_reqs_raw: Vec<_> = if let Some(tid) = q.task_id.as_deref().filter(|s| !s.trim().is_empty()) {
        all_reqs_raw
            .into_iter()
            .filter(|r| r.data.get("taskId").and_then(|v| v.as_str()) == Some(tid))
            .collect()
    } else {
        all_reqs_raw
    };
    let total_requests = filtered_reqs_raw.len();
    let active_idx_opt = if total_requests == 0 {
        None
    } else {
        Some(
            q.req_index
                .map(|idx| idx.min(total_requests - 1))
                .unwrap_or(total_requests - 1),
        )
    };
    let request_index: Vec<Value> = filtered_reqs_raw
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            json!({
                "index": i,
                "seq": entry.seq,
                "ts": entry.ts,
                "requestId": entry.data.get("requestId").and_then(|v| v.as_str()),
                "taskId": entry.data.get("taskId").and_then(|v| v.as_str()),
                "phase": entry.data.get("phase").and_then(|v| v.as_str()),
                "model": entry.data.get("model").and_then(|v| v.as_str()),
            })
        })
        .collect();
    let active_request = active_idx_opt
        .and_then(|idx| filtered_reqs_raw.get(idx))
        .map(|entry| compact_debug_request(entry, true));
    let prev_request = active_idx_opt
        .and_then(|idx| idx.checked_sub(1))
        .and_then(|idx| filtered_reqs_raw.get(idx))
        .map(|entry| compact_debug_request(entry, false));
    let sys_tokens = 256usize;
    let role_tokens = (role_prompt.len() / 4).max(32);
    let tools_tokens = tools.len() * 48;
    let ckpt_tokens: usize = ckpts.iter().map(|c| (c.summary.len() / 4).max(16)).sum();
    let live_turn_tokens = active_idx_opt
        .and_then(|idx| filtered_reqs_raw.get(idx))
        .and_then(|r| r.data.get("response"))
        .and_then(|resp| resp.get("usage"))
        .and_then(|u| u.get("inputTokens"))
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(0);
    let recent_reqs: Vec<Value> = [prev_request.clone(), active_request.clone()]
        .into_iter()
        .flatten()
        .collect();
    let compact_ckpts: Vec<_> = ckpts
        .iter()
        .rev()
        .take(3)
        .cloned()
        .map(compact_checkpoint)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let eff_cwd = proj.effective_cwd;
    let ws_bd = ha_operators::context_op::inspect_workspace_instructions(eff_cwd.as_deref());
    let window_tokens = st.runtime.context_window_tokens().max(1);
    let used_tokens = if live_turn_tokens > 0 {
        live_turn_tokens
    } else {
        sys_tokens + role_tokens + ws_bd.agents_md_tokens + ws_bd.skills_tokens + tools_tokens + ckpt_tokens
    };
    let used_percent = ((used_tokens as f64 / window_tokens as f64) * 1000.0).round() / 10.0;

    let task_layers = json!([
        { "order": 1, "layer": "系统骨架提示词", "role": "system", "bytes": system_prompt.len(), "summary": "HumanAgent Rust Skeleton+Operators+Config", "content": system_prompt },
        { "order": 2, "layer": "角色提示词与规则", "role": "system", "bytes": role_prompt.len(), "summary": format!("agent={key}"), "content": role_prompt },
        { "order": 3, "layer": "工具与能力清单", "role": "tools", "bytes": tools.len() * 64, "summary": format!("{} tools", tools.len()), "content": tools.iter().filter_map(|t| t["name"].as_str()).collect::<Vec<_>>().join(", ") },
        { "order": 4, "layer": "已提交 Checkpoints", "role": "checkpoints", "bytes": ckpt_tokens * 4, "summary": format!("{ckpt_count} checkpoints"), "content": format!("Committed checkpoints: {ckpt_count}") },
        { "order": 5, "layer": "当前活动轮次", "role": "live", "bytes": 64, "summary": latest.as_ref().map(|t| t.snapshot.title.clone()).unwrap_or_else(|| "空闲".into()), "content": latest.as_ref().map(|t| t.snapshot.directive.clone()).unwrap_or_default() },
    ]);
    Json(json!({
        "agentKey": key,
        "totalRequests": total_requests,
        "activeIndex": active_idx_opt,
        "requestIndex": request_index,
        "activeRequest": active_request,
        "prevRequest": prev_request,
        "requests": recent_reqs,
        "taskLayers": task_layers,
        "view": {
            "staticSections": {
                "systemPrompt": system_prompt,
                "rolePrompt": role_prompt,
                "agentsMd": ws_bd.agents_md,
                "skills": ws_bd.skills,
                "tools": tools,
            },
            "contextBudget": {
                "windowTokens": window_tokens,
                "usedTokens": used_tokens,
                "usedPercent": used_percent,
                "systemPromptTokens": sys_tokens,
                "rolePromptTokens": role_tokens,
                "agentsMdTokens": ws_bd.agents_md_tokens,
                "skillsTokens": ws_bd.skills_tokens,
                "toolsTokens": tools_tokens,
                "checkpointsTotalTokens": ckpt_tokens,
                "liveTurnTokens": live_turn_tokens,
            },
            "checkpoints": compact_ckpts,
            "failedAttempts": latest.as_ref().map(|t| t.snapshot.failed_attempts.clone()).unwrap_or_default(),
            "liveTurn": [],
        }
    }))
}

#[derive(Deserialize)]
pub struct AgentRuntimeBody {
    live: Option<bool>,
    action: Option<String>,
}

pub async fn post_agent_runtime(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<AgentRuntimeBody>,
) -> Json<Value> {
    let live = body
        .live
        .unwrap_or_else(|| body.action.as_deref() != Some("sleep"));
    if !live {
        let _ = st
            .runtime
            .stop_agent_cascade(&key, "agent-offline-stop")
            .await;
    }
    let ok = st.runtime.set_agent_live(&key, live);
    Json(json!({ "ok": ok, "agentKey": key, "live": live }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatQueueQuery {
    agent_key: Option<String>,
}

pub async fn get_chat_queue(
    State(st): State<AppState>,
    Query(q): Query<ChatQueueQuery>,
) -> Json<Value> {
    let items = st.runtime.list_queued_prompts(q.agent_key.as_deref());
    Json(json!({
        "ok": true,
        "busyInputMode": st.runtime.busy_input_mode(),
        "items": items
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditQueuePromptBody {
    text: String,
}

pub async fn patch_chat_queue_item(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Json(body): Json<EditQueuePromptBody>,
) -> Response {
    match st.runtime.edit_queued_prompt(&id, &body.text) {
        Ok(item) => Json(json!({ "ok": true, "item": item })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub async fn delete_chat_queue_item(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    match st.runtime.delete_queued_prompt(&id) {
        Ok(removed) => Json(json!({ "ok": true, "removed": removed })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeQueuePromptsBody {
    agent_key: String,
    #[serde(default)]
    ids: Vec<String>,
    text: Option<String>,
}

pub async fn post_chat_queue_merge(
    State(st): State<AppState>,
    Json(body): Json<MergeQueuePromptsBody>,
) -> Response {
    match st
        .runtime
        .merge_queued_prompts(&body.agent_key, &body.ids, body.text.as_deref())
    {
        Ok(item) => Json(json!({ "ok": true, "item": item })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub async fn post_chat_queue_steer(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    match st.runtime.promote_queued_prompt_to_steer(&id).await {
        Ok(val) => {
            let _ = st.runtime.record_successful_request();
            Json(val).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub async fn post_task_kernel_tool(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    let tool_name = body
        .get("tool")
        .or_else(|| body.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if tool_name.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "missing tool name" })),
        )
            .into_response();
    }
    let args: std::collections::BTreeMap<String, Value> = body
        .get("arguments")
        .and_then(|v| v.as_object())
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    match st.runtime.invoke_kernel_tool_http(&id, tool_name, args).await {
        Ok(res) => Json(json!({
            "ok": res.ok,
            "tool": res.name,
            "output": res.output,
        }))
        .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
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
pub struct CommBody {
    #[serde(rename = "toAgentKey")]
    to_agent_key: String,
    subject: Option<String>,
    body: String,
}

pub async fn post_agent_comm(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<CommBody>,
) -> Response {
    match st.runtime.send_agent_comm(
        &key,
        &body.to_agent_key,
        body.subject.as_deref().unwrap_or("消息"),
        &body.body,
    ) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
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

pub async fn post_session_fork(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<SeqBody>,
) -> Json<Value> {
    let ok = st.runtime.fork_chat_from_seq(&key, body.seq);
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
        Ok(val) => {
            let _ = st.runtime.record_successful_request();
            Json(val).into_response()
        }
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn post_task_remove(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let ok = st.runtime.remove_task_entry(&id);
    Json(json!({ "ok": ok, "taskId": id }))
}

#[derive(Deserialize, Default)]
pub struct CloseTaskBody {
    actor: Option<String>,
    note: Option<String>,
}

pub async fn post_task_close(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<CloseTaskBody>>,
) -> Response {
    let b = body.map(|j| j.0).unwrap_or_default();
    let actor = b
        .actor
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
    match st.runtime.close_task_by_actor(&id, &actor, b.note.as_deref()) {
        Ok(t) => Json(json!({ "ok": true, "task": compact_projected_task(t) })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err.to_string() }))).into_response(),
    }
}

pub async fn get_task_detail(
    State(st): State<AppState>,
    AxumPath((id, detail_id)): AxumPath<(String, String)>,
) -> Json<Value> {
    Json(json!({ "detail": st.runtime.get_task_detail(&id, &detail_id) }))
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
    #[serde(rename = "sinceSeq")]
    since_seq: Option<u64>,
}

pub async fn get_chat_history(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ChatHistoryQuery>,
) -> Response {
    let raw_msgs = st.runtime.read_chat_history(q.agent_key.as_deref());
    let raw_tasks = st.runtime.list_tasks_for_agent(q.agent_key.as_deref());
    let latest_seq = raw_msgs.last().map(|m| m.seq).unwrap_or(0);
    let first_seq = raw_msgs.first().map(|m| m.seq).unwrap_or(0);
    let mut hasher = DefaultHasher::new();
    q.agent_key.hash(&mut hasher);
    raw_msgs.len().hash(&mut hasher);
    first_seq.hash(&mut hasher);
    latest_seq.hash(&mut hasher);
    if let Some(last) = raw_msgs.last() {
        last.ts.hash(&mut hasher);
    }
    hash_tasks_fingerprint(&raw_tasks, &mut hasher);
    let etag = format!("\"chat-{:016x}\"", hasher.finish());
    if etag_matches(&headers, &etag) {
        return not_modified_with_etag(&etag);
    }

    let can_incremental = q
        .since_seq
        .map(|since| since > 0 && latest_seq >= since && (raw_msgs.is_empty() || first_seq <= since + 1))
        .unwrap_or(false);

    let (incremental, messages): (bool, Vec<Value>) = if can_incremental {
        let since = q.since_seq.unwrap_or(0);
        let delta = raw_msgs
            .iter()
            .filter(|m| m.seq > since)
            .map(|m| truncate_json_strings(&json!(m), 4_000))
            .collect();
        (true, delta)
    } else {
        let start = raw_msgs.len().saturating_sub(60);
        let full = raw_msgs[start..]
            .iter()
            .map(|m| truncate_json_strings(&json!(m), 4_000))
            .collect();
        (false, full)
    };

    let tasks: Vec<Value> = raw_tasks
        .into_iter()
        .map(|t| {
            let mut v = compact_projected_task(t);
            v["steps"] = json!([]);
            v
        })
        .collect();
    json_with_etag(
        json!({
            "incremental": incremental,
            "latestSeq": latest_seq,
            "totalMessages": raw_msgs.len(),
            "messages": messages,
            "tasks": tasks,
        }),
        &etag,
    )
}

#[derive(Deserialize, Default)]
pub struct AuditTaskBody {
    #[serde(rename = "focus")]
    focus: Option<String>,
}

pub async fn post_task_audit(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<AuditTaskBody>>,
) -> Response {
    let Some(target) = st.runtime.get_task(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("未找到目标任务 {id}") })),
        )
            .into_response();
    };
    let snap = &target.snapshot;
    let project_id = snap.project_id.clone();
    let audit_agent_key = project_id
        .as_deref()
        .filter(|pid| !pid.is_empty() && *pid != ha_types::DEFAULT_GLOBAL_PROJECT_ID)
        .map(|pid| format!("{pid}:auditor"))
        .unwrap_or_else(|| "global:auditor".to_string());
    let summary_text = snap
        .checkpoint
        .as_ref()
        .map(|c| c.summary.as_str())
        .or_else(|| (!snap.output.trim().is_empty()).then_some(snap.output.as_str()))
        .unwrap_or("（无交付摘要）");
    let changed_files: Vec<String> = snap
        .checkpoint
        .as_ref()
        .and_then(|c| c.compressed.as_ref())
        .map(|comp| {
            comp.file_changes
                .iter()
                .map(|f| f.path.clone())
                .take(24)
                .collect()
        })
        .unwrap_or_default();
    let files_block = if changed_files.is_empty() {
        "（Checkpoint 未列出具体变更文件，请结合 git log / git diff / task.inspect 自行核查）".to_string()
    } else {
        changed_files
            .iter()
            .map(|p| format!("- {p}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let extra_focus = body
        .and_then(|b| b.0.focus)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| format!("\n\n## 用户补充审计关注点\n{s}"))
        .unwrap_or_default();

    let clean_title: String = snap.title.chars().take(72).collect();
    let audit_title = format!("[深度审计] {clean_title}");
    let directive = format!(
        "你是独立的只读深度审计 Agent（Auditor），请使用独立视角对已完成任务进行严格、基于真实代码与运行证据的深度审查（严禁修改生产代码）。\n\n\
## 被审计任务信息\n\
- 任务 ID：{task_id}\n\
- 标题：{title}\n\
- 项目 ID：{proj}\n\
- 工作目录：{cwd}\n\
- 原始任务描述：\n{orig_directive}\n\n\
- 交付摘要：\n{summary}\n\n\
- 记录的变更文件：\n{files_block}{extra_focus}\n\n\
## 必查审计维度（逐项给出真实文件:行号或命令实测证据）\n\
1. 架构符合度：是否符合本项目的架构边界、唯一 owner、分层收口与「骨架 + 算子 + 配置」原则，有无越层穿透、旁路直连或重复实现。\n\
2. 硬编码与补丁排查：是否存在硬编码、魔法字符串、临时兜底、静默吞错或绕过式补丁。\n\
3. 真实完成度核验：对照原始任务描述，通过源码阅读、git log/diff 与只读测试/检查，核实是否如实真正完成，有无夸大、虚报或漏项。\n\
4. 潜在风险评估：列出边界条件、并发/生命周期、性能、回归或安全风险，并给出明确最终结论（通过 / 有风险需关注 / 必须返工）与最小修复建议。\n\n\
完成后直接通过 `turn.end(outcome=\"succeeded\", summary=\"...\")` 输出结构化中文审计报告。",
        task_id = snap.task_id,
        title = snap.title,
        proj = project_id.as_deref().unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
        cwd = snap.workspace_cwd.as_deref().unwrap_or("（未指定）"),
        orig_directive = snap.directive.chars().take(2400).collect::<String>(),
        summary = summary_text.chars().take(1600).collect::<String>(),
        files_block = files_block,
        extra_focus = extra_focus,
    );

    let audit_task_id = format!("audit-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    match st.runtime.create_task(
        ha_operators::task_ops::TaskCreateInput {
            task_id: Some(audit_task_id),
            title: audit_title,
            directive,
            project_id,
            parent_task_id: None,
            ticket_id: None,
            agent_key: Some(audit_agent_key),
            workspace_cwd: snap.workspace_cwd.clone(),
            creator_id: Some("user".to_string()),
            subagent_role: Some(ha_types::SubagentRole::Auditor),
            task_kind: Some(ha_types::TaskKind::Search),
            ..Default::default()
        },
        true,
        CreateTrustLevel::Internal,
    ) {
        Ok(task) => (StatusCode::CREATED, Json(json!({ "ok": true, "task": task }))).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

pub async fn post_ticket_audit(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<AuditTaskBody>>,
) -> Response {
    let Some(ticket) = st
        .runtime
        .list_structured_tickets(None)
        .into_iter()
        .find(|t| t.ticket_id == id)
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("未找到目标 Ticket {id}") })),
        )
            .into_response();
    };
    // If a backing task still exists in runtime, delegate to `post_task_audit` for full Checkpoint/diff context.
    if let Some(existing) = st
        .runtime
        .list_tasks(None)
        .into_iter()
        .find(|t| t.snapshot.ticket_id.as_deref() == Some(id.as_str()))
    {
        return post_task_audit(State(st), AxumPath(existing.snapshot.task_id), body).await;
    }
    let project_id = ticket.project_id.clone();
    let workspace_cwd = if !project_id.trim().is_empty() {
        st.runtime.find_project_cwd(&project_id)
    } else {
        None
    };
    let audit_agent_key = if !project_id.is_empty() && project_id != ha_types::DEFAULT_GLOBAL_PROJECT_ID {
        format!("{project_id}:auditor")
    } else {
        "global:auditor".to_string()
    };
    let extra_focus = body
        .and_then(|b| b.0.focus)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| format!("\n\n## 用户补充审计关注点\n{s}"))
        .unwrap_or_default();
    let clean_title: String = ticket.title.chars().take(72).collect();
    let audit_title = format!("[深度审计] [{id}] {clean_title}");
    let directive = format!(
        "你是独立的只读深度审计 Agent（Auditor），请使用独立视角对已结案协作单及其代码交付进行严格、基于真实代码与 git 证据的深度审查（严禁修改生产代码）。\n\n\
## 被审计 Ticket 信息\n\
- Ticket ID：{ticket_id}\n\
- 标题：{title}\n\
- 状态：{status}\n\
- 项目 ID：{proj}\n\
- 工作目录：{cwd}\n\
- 原始需求描述：\n{desc}\n\n\
- 结案 / 交付摘要：\n{resolution}{extra_focus}\n\n\
## 必查审计维度（逐项给出真实文件:行号或命令实测证据）\n\
1. 架构符合度：是否符合本项目的架构边界、唯一 owner、分层收口与「骨架 + 算子 + 配置」原则，有无越层穿透、旁路直连或重复实现。\n\
2. 硬编码与补丁排查：是否存在硬编码、魔法字符串、临时兜底、静默吞错或绕过式补丁。\n\
3. 真实完成度核验：对照原始需求与结案摘要，通过源码阅读、git log/diff 与只读测试/检查，核实是否如实真正完成，有无夸大、虚报或漏项。\n\
4. 潜在风险评估：列出边界条件、并发/生命周期、性能、回归或安全风险，并给出明确最终结论（通过 / 有风险需关注 / 必须返工）与最小修复建议。\n\n\
完成后直接通过 `turn.end(outcome=\"succeeded\", summary=\"...\")` 输出结构化中文审计报告。",
        ticket_id = ticket.ticket_id,
        title = ticket.title,
        status = format!("{:?}", ticket.status),
        proj = if project_id.is_empty() { ha_types::DEFAULT_GLOBAL_PROJECT_ID } else { project_id.as_str() },
        cwd = workspace_cwd.as_deref().unwrap_or("（未指定）"),
        desc = ticket.description.chars().take(2400).collect::<String>(),
        resolution = ticket
            .resolution
            .as_deref()
            .unwrap_or("（无结案摘要）")
            .chars()
            .take(2000)
            .collect::<String>(),
        extra_focus = extra_focus,
    );
    let audit_task_id = format!("audit-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    match st.runtime.create_task(
        ha_operators::task_ops::TaskCreateInput {
            task_id: Some(audit_task_id),
            title: audit_title,
            directive,
            project_id: (!project_id.is_empty()).then_some(project_id),
            parent_task_id: None,
            ticket_id: Some(ticket.ticket_id.clone()),
            agent_key: Some(audit_agent_key),
            workspace_cwd,
            creator_id: Some("user".to_string()),
            subagent_role: Some(ha_types::SubagentRole::Auditor),
            task_kind: Some(ha_types::TaskKind::Search),
            ..Default::default()
        },
        true,
        CreateTrustLevel::Internal,
    ) {
        Ok(task) => (StatusCode::CREATED, Json(json!({ "ok": true, "task": task }))).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize, Default)]
pub struct AuditReworkBody {
    note: Option<String>,
}

pub async fn post_task_audit_rework(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<AuditReworkBody>>,
) -> Response {
    let Some(audit_task) = st.runtime.get_task(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("未找到审计任务 {id}") })),
        )
            .into_response();
    };
    let snap = &audit_task.snapshot;
    let project_id = snap.project_id.clone();
    let owner_agent_key = project_id
        .as_deref()
        .filter(|pid| !pid.is_empty() && *pid != ha_types::DEFAULT_GLOBAL_PROJECT_ID)
        .map(|pid| format!("{pid}:explicit"))
        .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
    let audit_report = snap
        .checkpoint
        .as_ref()
        .map(|c| c.summary.as_str())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!snap.output.trim().is_empty()).then_some(snap.output.as_str()))
        .unwrap_or("（审计任务未生成摘要，请查看原审计会话详情）");
    let user_note = body
        .and_then(|b| b.0.note)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| format!("\n\n## 用户补充打回意见\n{s}"))
        .unwrap_or_default();
    let base_title = snap
        .title
        .trim_start_matches("[深度审计]")
        .trim();
    let rework_title = format!(
        "[审计打回整改] {}",
        base_title.chars().take(68).collect::<String>()
    );
    let directive = format!(
        "用户已审阅独立深度审计报告（审计任务 `{audit_id}`），决定将任务打回项目负责人继续整改。\n\n\
## 原审计任务标题\n{orig_title}\n\n\
## 独立深度审计结论与意见\n{report}{user_note}\n\n\
## 整改要求\n\
1. 作为项目负责人，请立即逐条核查上述审计发现（架构漂移、硬编码/补丁、未真正完成项或风险点）；\n\
2. 派发具体修复任务给隐式编排与 worker，在独占 worktree 中完成根因修复与真实入口验证；\n\
3. 通过独立复核并按项目标准流程完成 commit / push PR 后，再回报用户并关闭本整改任务。",
        audit_id = snap.task_id,
        orig_title = snap.title,
        report = audit_report.chars().take(4000).collect::<String>(),
        user_note = user_note,
    );

    match st.runtime.create_task(
        ha_operators::task_ops::TaskCreateInput {
            title: rework_title,
            directive,
            project_id,
            agent_key: Some(owner_agent_key),
            workspace_cwd: snap.workspace_cwd.clone(),
            creator_id: Some("user".to_string()),
            task_kind: Some(ha_types::TaskKind::Coding),
            ..Default::default()
        },
        true,
        CreateTrustLevel::Internal,
    ) {
        Ok(task) => (StatusCode::CREATED, Json(json!({ "ok": true, "task": task }))).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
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
#[serde(rename_all = "camelCase")]
pub struct StopAgentBody {
    agent_key: String,
    #[serde(default)]
    reason: Option<String>,
}

pub async fn post_runtime_stop_all(
    State(st): State<AppState>,
    body: Option<Json<StopBody>>,
) -> Response {
    let reason = body
        .and_then(|b| b.0.reason)
        .unwrap_or_else(|| "global-emergency-brake".into());
    Json(st.runtime.stop_all_reasoning(&reason).await).into_response()
}

pub async fn post_runtime_resume_all(State(st): State<AppState>) -> Response {
    Json(st.runtime.resume_all_reasoning().await).into_response()
}

pub async fn post_runtime_stop_agent(
    State(st): State<AppState>,
    Json(body): Json<StopAgentBody>,
) -> Response {
    let reason = body.reason.unwrap_or_else(|| "agent-cascade-stop".into());
    Json(st.runtime.stop_agent_cascade(&body.agent_key, &reason).await).into_response()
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
pub struct ChatBody {
    input: Option<String>,
    text: Option<String>,
    agent_key: Option<String>,
    task_id: Option<String>,
    provider_id: Option<String>,
    mode: Option<String>,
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
        .receive_chat_with_provider(
            &text,
            body.agent_key.as_deref(),
            body.task_id.as_deref(),
            body.images,
            body.provider_id.as_deref(),
            body.mode.as_deref(),
        )
        .await
    {
        Ok(val) => {
            let _ = st.runtime.record_successful_request();
            Json(val).into_response()
        }
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

