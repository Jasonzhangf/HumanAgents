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
    let rt = std::sync::Arc::clone(&st.runtime);
    let agent = q
        .agent_key
        .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
    let pid = q.project_id;
    let body = tokio::task::spawn_blocking(move || rt.scope_status(&agent, pid.as_deref()))
        .await
        .unwrap_or_else(|_| json!({ "ok": false, "error": "scope_status task failed" }));
    Json(body)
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

#[derive(Deserialize, Default)]
pub struct ListTasksQuery {
    #[serde(rename = "projectId")]
    project_id: Option<String>,
    #[serde(rename = "statusGroup")]
    status_group: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
    #[serde(rename = "sinceVersion")]
    since_version: Option<u64>,
}

fn task_matches_status_group(snap: &ha_types::TaskSnapshot, group: Option<&str>) -> bool {
    use ha_operators::fsm::board_fsm_op::{classify_board_lane, BoardLane};
    match group.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("active") => !matches!(
            classify_board_lane(snap),
            BoardLane::Completed | BoardLane::Archived
        ),
        Some("completed") => matches!(classify_board_lane(snap), BoardLane::Completed),
        _ => true,
    }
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
    let tasks_version = st.runtime.tasks_version();
    let offset = q.offset.unwrap_or(0);
    if let Some(since_ver) = q.since_version {
        if since_ver == tasks_version && offset == 0 {
            return Json(json!({
                "unchanged": true,
                "tasksVersion": tasks_version,
            }))
            .into_response();
        }
    }
    let has_slice_params = q.status_group.is_some() || q.limit.is_some() || q.offset.is_some();
    let etag = if has_slice_params {
        let mut hasher = DefaultHasher::new();
        q.project_id.hash(&mut hasher);
        q.status_group.hash(&mut hasher);
        q.limit.hash(&mut hasher);
        offset.hash(&mut hasher);
        tasks_version.hash(&mut hasher);
        format!("\"tasks-slice-{:016x}\"", hasher.finish())
    } else {
        st.runtime.tasks_etag(q.project_id.as_deref())
    };
    if etag_matches(&headers, &etag) {
        return not_modified_with_etag(&etag);
    }
    let rt = std::sync::Arc::clone(&st.runtime);
    let pid = q.project_id;
    let status_group = q.status_group;
    let limit = q.limit;
    let (tasks, total, has_more): (Vec<Value>, usize, bool) = tokio::task::spawn_blocking(move || {
        let filtered: Vec<ha_runtime::ProjectedTask> = rt
            .list_tasks(pid.as_deref())
            .into_iter()
            .filter(|pt| task_matches_status_group(&pt.snapshot, status_group.as_deref()))
            .collect();
        let total = filtered.len();
        let iter = filtered.into_iter().skip(offset);
        let sliced: Vec<Value> = match limit {
            Some(lim) => iter.take(lim).map(compact_projected_task).collect(),
            None => iter.map(compact_projected_task).collect(),
        };
        let has_more = offset.saturating_add(sliced.len()) < total;
        (sliced, total, has_more)
    })
    .await
    .unwrap_or_default();
    json_with_etag(
        json!({
            "tasks": tasks,
            "total": total,
            "offset": offset,
            "limit": limit,
            "hasMore": has_more,
            "tasksVersion": tasks_version,
        }),
        &etag,
    )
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

#[derive(Deserialize, Default)]
pub struct GetTaskQuery {
    view: Option<String>,
}

pub async fn get_task(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<GetTaskQuery>,
) -> Response {
    let rt = std::sync::Arc::clone(&st.runtime);
    let compact_only = q.view.as_deref() == Some("compact");
    let res = tokio::task::spawn_blocking(move || {
        if compact_only {
            let t = rt.get_task(&id)?;
            return Some(json!({
                "task": compact_projected_task(t),
                "tasksVersion": rt.tasks_version(),
            }));
        }
        let t = rt.get_task_full(&id)?;
        let journal = rt.read_task_journal_tail(&id, 200);
        let trace = rt.read_task_trace_tail(&id, 200);
        Some(json!({ "task": t, "journal": journal, "trace": trace }))
    })
    .await
    .ok()
    .flatten();
    match res {
        Some(body) => Json(body).into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({ "error": "unknown task" }))).into_response(),
    }
}

pub async fn resume_task(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.resume_task_by_actor(&id, "user") {
        Ok(t) => Json(json!(t)).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn reopen_task(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.reopen_task_by_actor(&id, "user") {
        Ok(t) => Json(json!(t)).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn get_trace(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let entries = st.runtime.read_task_trace_tail(&id, 120);
    Json(json!({ "taskId": id, "trace": entries, "entries": entries }))
}

#[derive(Deserialize, Default)]
pub struct AgentStateQuery {
    #[serde(rename = "completedLimit")]
    completed_limit: Option<usize>,
}

pub async fn get_agent_state(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Query(q): Query<AgentStateQuery>,
) -> Json<Value> {
    let proj_id = ha_types::project_id_from_agent_key(&key);
    let pid_opt = if proj_id.is_empty() { None } else { Some(proj_id) };
    let unified = st.runtime.unified_state_snapshot(&key, pid_opt);
    let all_agent_tasks = st.runtime.list_tasks_for_agent(Some(&key));
    let mut active_tasks = Vec::new();
    let mut completed_tasks = Vec::new();
    for pt in all_agent_tasks {
        if task_matches_status_group(&pt.snapshot, Some("completed")) {
            completed_tasks.push(pt);
        } else {
            active_tasks.push(pt);
        }
    }
    let completed_total = completed_tasks.len();
    let sliced_completed: Vec<_> = match q.completed_limit {
        Some(lim) => completed_tasks.into_iter().take(lim).collect(),
        None => completed_tasks,
    };
    let has_more_completed = sliced_completed.len() < completed_total;
    let tasks: Vec<Value> = active_tasks
        .into_iter()
        .chain(sliced_completed)
        .map(compact_projected_task)
        .collect();
    let approvals: Vec<Value> = st
        .runtime
        .list_pending_approvals_for_agent(Some(&key))
        .into_iter()
        .map(compact_projected_task)
        .collect();
    let perm_view = st.runtime.resolve_effective_permission_view(
        Some(&key),
        None,
        None,
        None,
        false,
        &[],
        &[],
    );
    Json(json!({
        "agentKey": key,
        "board": unified.get("board").cloned().unwrap_or_else(|| json!({})),
        "tickets": unified.get("tickets").cloned().unwrap_or_else(|| json!([])),
        "scope": unified.get("scope").cloned().unwrap_or_else(|| json!({})),
        "inbox": st.runtime.list_agent_inbox(&key),
        "allowedPaths": perm_view.registered_allowed_paths,
        "linkedGitWorktrees": perm_view.linked_git_worktrees,
        "effectiveAllowedPaths": perm_view.effective_allowed_paths,
        "sandboxMode": perm_view.sandbox_mode,
        "tasks": tasks,
        "completedTotal": completed_total,
        "hasMoreCompleted": has_more_completed,
        "tasksVersion": st.runtime.tasks_version(),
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
    let ws_bd = st.runtime.inspect_workspace_instructions(eff_cwd.as_deref());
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
    super::json_ok_or_bad_request(
        st.runtime
            .edit_queued_prompt(&id, &body.text)
            .map(|item| json!({ "ok": true, "item": item })),
    )
}

pub async fn delete_chat_queue_item(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    super::json_ok_or_bad_request(
        st.runtime
            .delete_queued_prompt(&id)
            .map(|removed| json!({ "ok": true, "removed": removed })),
    )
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
    super::json_ok_or_bad_request(
        st.runtime
            .merge_queued_prompts(&body.agent_key, &body.ids, body.text.as_deref())
            .map(|item| json!({ "ok": true, "item": item })),
    )
}

pub async fn post_chat_queue_steer(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    super::json_ok_or_bad_request(
        st.runtime.promote_queued_prompt_to_steer(&id).await.map(|val| {
            let _ = st.runtime.record_successful_request();
            val
        }),
    )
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
        return super::json_ok_or_bad_request::<&str>(Err("missing tool name"));
    }
    let args: std::collections::BTreeMap<String, Value> = body
        .get("arguments")
        .and_then(|v| v.as_object())
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    super::json_ok_or_bad_request(
        st.runtime
            .invoke_kernel_tool_http(&id, tool_name, args)
            .await
            .map(|res| json!({ "ok": res.ok, "tool": res.name, "output": res.output })),
    )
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
    super::json_ok_or_bad_request(
        st.runtime
            .send_agent_comm(&key, &body.to_agent_key, body.subject.as_deref().unwrap_or("消息"), &body.body)
            .map(|()| json!({ "ok": true })),
    )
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
    super::json_ok_or_bad_request(
        st.runtime
            .receive_chat(&body.input, Some(&key), None, Vec::new())
            .await
            .map(|val| {
                let _ = st.runtime.record_successful_request();
                val
            }),
    )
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
    super::json_ok_or_bad_request(
        st.runtime
            .close_task_by_actor(&id, &actor, b.note.as_deref())
            .map(|t| json!({ "ok": true, "task": compact_projected_task(t) })),
    )
}

pub async fn get_task_detail(
    State(st): State<AppState>,
    AxumPath((id, detail_id)): AxumPath<(String, String)>,
) -> Json<Value> {
    Json(json!({ "detail": st.runtime.get_task_detail(&id, &detail_id) }))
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
    super::json_ok_or_bad_request(
        st.runtime
            .edit_checkpoint(&task_id, &ckpt_id, body.title.as_deref(), body.summary.as_deref(), body.detail.as_deref())
            .map(|t| json!({ "ok": true, "task": compact_projected_task(t) })),
    )
}

pub async fn post_checkpoint_remove(
    State(st): State<AppState>,
    AxumPath((task_id, ckpt_id)): AxumPath<(String, String)>,
) -> Response {
    super::json_ok_or_bad_request(
        st.runtime
            .remove_checkpoint(&task_id, &ckpt_id)
            .map(|t| json!({ "ok": true, "task": compact_projected_task(t) })),
    )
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
    let req_by = body.requested_by.as_deref().unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
    super::json_ok_or_bad_request(
        st.runtime
            .escalate_task_blocked(&id, kind, &body.reason, req_by)
            .map(|task| json!({ "ok": true, "task": task })),
    )
}

#[derive(Deserialize)]
pub struct ChatHistoryQuery {
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
    #[serde(rename = "sinceSeq")]
    since_seq: Option<u64>,
    #[serde(rename = "activeTasksOnly")]
    active_tasks_only: Option<bool>,
    #[serde(rename = "taskLimit")]
    task_limit: Option<usize>,
}

pub async fn get_chat_history(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ChatHistoryQuery>,
) -> Response {
    let raw_msgs = st.runtime.read_chat_history(q.agent_key.as_deref());
    let mut raw_tasks = st.runtime.list_tasks_for_agent(q.agent_key.as_deref());
    if q.active_tasks_only.unwrap_or(false) {
        raw_tasks.retain(|pt| task_matches_status_group(&pt.snapshot, Some("active")));
    }
    if let Some(lim) = q.task_limit {
        raw_tasks.truncate(lim);
    }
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditorDispatchItem {
    title: String,
    directive: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditorDispatchBatchBody {
    project_id: Option<String>,
    workspace_cwd: Option<String>,
    items: Vec<AuditorDispatchItem>,
}

pub async fn post_auditor_dispatch(
    State(st): State<AppState>,
    Json(body): Json<AuditorDispatchBatchBody>,
) -> Response {
    let pid = body
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
    let pairs: Vec<(String, String)> = body
        .items
        .into_iter()
        .map(|it| (it.title, it.directive))
        .collect();
    match st
        .runtime
        .dispatch_auditor_batch(pid, body.workspace_cwd.as_deref(), &pairs)
    {
        Ok(tasks) => (
            StatusCode::CREATED,
            Json(json!({ "ok": true, "count": tasks.len(), "tasks": tasks })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchReviewTasksBody {
    #[serde(default)]
    pub task_ids: Vec<String>,
    pub focus: Option<String>,
}

pub async fn post_batch_review_tasks(
    State(st): State<AppState>,
    Json(body): Json<BatchReviewTasksBody>,
) -> Response {
    super::json_created_or_bad_request(
        st.runtime
            .batch_review_completed_tasks(&body.task_ids, body.focus.as_deref()),
    )
}

pub async fn post_task_audit(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<AuditTaskBody>>,
) -> Response {
    let focus = body.and_then(|b| b.0.focus);
    let anchored_bug_ids = st.runtime.resolve_bug_ids_for_task(&id);
    super::json_created_or_bad_request(
        st.runtime
            .create_task_audit(&id, focus.as_deref())
            .map(|task| json!({ "ok": true, "task": task, "anchoredBugIds": anchored_bug_ids })),
    )
}

pub async fn post_ticket_audit(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<AuditTaskBody>>,
) -> Response {
    let focus = body.and_then(|b| b.0.focus);
    super::json_created_or_bad_request(
        st.runtime
            .create_ticket_audit(&id, focus.as_deref())
            .map(|task| json!({ "ok": true, "task": task })),
    )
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
        Err(ha_types::KernelError::UnknownTask(tid)) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("unknown task: {tid}") })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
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

