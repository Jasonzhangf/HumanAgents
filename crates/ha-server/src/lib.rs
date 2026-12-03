use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream::Stream;
use ha_runtime::KernelRuntime;
use ha_types::ImageAttachment;
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

#[derive(Clone)]
pub struct AppState {
    pub runtime: Arc<KernelRuntime>,
    pub ui_root: PathBuf,
}

pub fn build_router(runtime: Arc<KernelRuntime>, ui_root: PathBuf) -> Router {
    let state = AppState { runtime, ui_root };
    Router::new()
        .route("/api/health", get(health))
        .route("/api/liveness", get(liveness))
        .route("/api/auth/session", get(auth_session))
        .route("/api/runtime/status", get(runtime_status))
        .route("/api/runtime/mode", post(set_runtime_mode))
        .route("/api/dashboard", get(runtime_status))
        .route("/api/scope/status", get(scope_status))
        .route("/api/events", get(sse_events))
        .route("/api/workspaces", get(get_workspaces).post(post_workspace))
        .route("/api/workspaces/{id}/projects", post(post_workspace_project))
        .route("/api/projects/{id}/overview", get(get_project_overview))
        .route("/api/projects/{id}/concurrency", post(set_project_concurrency))
        .route("/api/agents/{key}/state", get(get_agent_state))
        .route("/api/agents/{key}/debug-context", get(get_agent_debug_context))
        .route("/api/agents/{key}/runtime", post(post_agent_runtime))
        .route("/api/agents/{key}/board", post(post_agent_board))
        .route("/api/agents/{key}/tickets", post(post_agent_ticket))
        .route("/api/agents/{key}/session/remove", post(post_session_remove))
        .route("/api/agents/{key}/session/rerun", post(post_session_rerun))
        .route("/api/memory/pending", get(get_memory_pending))
        .route("/api/memory/{id}/approve", post(post_memory_approve))
        .route("/api/memory/{id}/remove", post(post_memory_remove))
        .route("/api/approvals", get(get_approvals))
        .route("/api/checkpoints/search", get(get_checkpoints_search))
        .route("/api/checkpoints/prune", post(post_checkpoints_prune))
        .route("/api/tasks", get(list_tasks).post(create_task))
        .route("/api/tasks/archived", get(get_archived_tasks))
        .route("/api/tasks/{id}", get(get_task))
        .route("/api/tasks/{id}/remove", post(post_task_remove))
        .route("/api/tasks/{id}/archive", post(post_task_archive))
        .route("/api/tasks/{id}/unarchive", post(post_task_unarchive))
        .route("/api/tasks/{id}/approval", post(post_task_approval))
        .route("/api/tasks/{id}/escalate", post(post_task_escalate))
        .route("/api/tasks/{id}/stop", post(stop_task))
        .route("/api/tasks/{id}/resume", post(resume_task))
        .route("/api/tasks/{id}/start", post(resume_task))
        .route("/api/tasks/{id}/steer", post(steer_task))
        .route("/api/tasks/{id}/checkpoints", get(get_checkpoints))
        .route("/api/tasks/{id}/checkpoints/{ckpt_id}/edit", post(post_checkpoint_edit))
        .route("/api/tasks/{id}/checkpoints/{ckpt_id}/remove", post(post_checkpoint_remove))
        .route("/api/tasks/{id}/journal", get(get_journal))
        .route("/api/tasks/{id}/trace", get(get_trace))
        .route("/api/chat", post(post_chat))
        .route("/api/chat/history", get(get_chat_history))
        .route("/", get(serve_index))
        .route("/app.js", get(serve_app_js))
        .route("/styles.css", get(serve_styles_css))
        .fallback(serve_ui_fallback)
        .with_state(state)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push_str("…(truncated)");
    out
}

fn compact_checkpoint(mut ckpt: ha_types::CheckpointData) -> ha_types::CheckpointData {
    ckpt.title = truncate_chars(&ckpt.title, 50);
    ckpt.summary = truncate_chars(&ckpt.summary, 600);
    ckpt.detail = truncate_chars(&ckpt.detail, 1_500);
    // Internal resume payload is never needed in UI list projections.
    ckpt.recovery_state = None;
    if let Some(ref mut comp) = ckpt.compressed {
        comp.summary = truncate_chars(&comp.summary, 600);
        comp.purpose = comp.purpose.as_deref().map(|p| truncate_chars(p, 300));
        comp.process = comp.process.as_deref().map(|p| truncate_chars(p, 600));
        comp.result = comp.result.as_deref().map(|r| truncate_chars(r, 1_200));
        comp.key_facts.truncate(6);
        for f in &mut comp.key_facts {
            *f = truncate_chars(f, 160);
        }
        comp.artifacts.truncate(6);
        comp.file_changes.truncate(12);
        for fc in &mut comp.file_changes {
            fc.diff = fc.diff.as_deref().map(|d| truncate_chars(d, 800));
        }
    }
    ckpt
}

fn compact_projected_task(mut t: ha_runtime::ProjectedTask) -> Value {
    t.snapshot.directive = truncate_chars(&t.snapshot.directive, 600);
    t.snapshot.output = truncate_chars(&t.snapshot.output, 1_200);
    t.snapshot.images.clear();
    // Keep only the single latest checkpoint in `checkpoint` and avoid duplicating it in `checkpoints`.
    let latest_ckpt = t
        .snapshot
        .checkpoint
        .take()
        .or_else(|| t.snapshot.checkpoints.pop())
        .map(compact_checkpoint);
    t.snapshot.checkpoint = latest_ckpt;
    t.snapshot.checkpoints.clear();
    let is_live = t.snapshot.status.is_live();
    let is_terminal = t.snapshot.status.is_terminal();
    let owner_key = t
        .snapshot
        .current_owner
        .as_deref()
        .or(t.snapshot.agent_key.as_deref())
        .unwrap_or("");
    let owner_role = ha_types::ConsoleAgentRole::from_agent_key(owner_key);
    let owner_display_name = ha_types::display_name_for_agent_key(owner_key);
    let mut v = json!(t);
    if let Some(obj) = v.as_object_mut() {
        obj.insert("isLive".into(), Value::Bool(is_live));
        obj.insert("isTerminal".into(), Value::Bool(is_terminal));
        obj.insert("ownerRole".into(), json!(owner_role));
        obj.insert("ownerDisplayName".into(), Value::String(owner_display_name));
    }
    v
}

fn compact_debug_request(entry: &ha_types::JournalEntry, is_active: bool) -> Value {
    if !is_active {
        let d = &entry.data;
        return json!({
            "seq": entry.seq,
            "ts": entry.ts,
            "kind": entry.kind,
            "data": {
                "requestId": d.get("requestId"),
                "taskId": d.get("taskId"),
                "agentKey": d.get("agentKey"),
                "phase": d.get("phase"),
                "model": d.get("model"),
                "userPreview": d.get("userPreview").and_then(|v| v.as_str()).map(|s| truncate_chars(s, 80)),
                "response": {
                    "usage": d.get("response").and_then(|r| r.get("usage")),
                    "cacheHitRate": d.get("response").and_then(|r| r.get("cacheHitRate")),
                }
            }
        });
    }
    truncate_json_strings(&json!(entry), 500)
}

fn truncate_json_strings(val: &Value, max_chars: usize) -> Value {
    match val {
        Value::String(s) => Value::String(truncate_chars(s, max_chars)),
        Value::Array(arr) => {
            let take_n = arr.len().min(8);
            let skip = arr.len().saturating_sub(take_n);
            Value::Array(
                arr.iter()
                    .skip(skip)
                    .map(|v| truncate_json_strings(v, max_chars))
                    .collect(),
            )
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                if k == "layers" && v.is_array() {
                    let arr = v.as_array().unwrap();
                    let compact: Vec<Value> = arr
                        .iter()
                        .take(5)
                        .map(|item| truncate_json_strings(item, 300))
                        .collect();
                    out.insert(k.clone(), Value::Array(compact));
                    continue;
                }
                out.insert(k.clone(), truncate_json_strings(v, max_chars));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

async fn health(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "engine": "rust",
        "tasks": st.runtime.list_tasks(None).len(),
    }))
}

async fn liveness(State(st): State<AppState>) -> Json<Value> {
    let mut v = st.runtime.runtime_status();
    if let Some(obj) = v.as_object_mut() {
        obj.remove("tasks");
    }
    Json(v)
}

async fn auth_session() -> Json<Value> {
    Json(json!({ "authenticated": true, "local": true }))
}

async fn runtime_status(State(st): State<AppState>) -> Json<Value> {
    let mut v = st.runtime.runtime_status();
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
struct ScopeQuery {
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
    #[serde(rename = "projectId")]
    project_id: Option<String>,
}

async fn scope_status(State(st): State<AppState>, Query(q): Query<ScopeQuery>) -> Json<Value> {
    let agent = q
        .agent_key
        .as_deref()
        .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
    Json(st.runtime.scope_status(agent, q.project_id.as_deref()))
}

async fn sse_events(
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
struct ListTasksQuery {
    #[serde(rename = "projectId")]
    project_id: Option<String>,
}

async fn list_tasks(State(st): State<AppState>, Query(q): Query<ListTasksQuery>) -> Json<Value> {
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
struct CreateTaskBody {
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

async fn create_task(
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

async fn get_task(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.get_task(&id) {
        Some(t) => {
            let journal = st.runtime.store.replay(&st.runtime.store.journal_path(&id));
            let trace = st.runtime.store.replay(&st.runtime.store.trace_path(&id));
            Json(json!({ "task": t, "journal": journal, "trace": trace })).into_response()
        }
        None => (StatusCode::NOT_FOUND, Json(json!({ "error": "unknown task" }))).into_response(),
    }
}

async fn resume_task(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.enqueue(&id) {
        Ok(()) => match st.runtime.get_task(&id) {
            Some(t) => Json(json!(t)).into_response(),
            None => (StatusCode::NOT_FOUND, Json(json!({ "error": "unknown task" }))).into_response(),
        },
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

async fn get_trace(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let mut entries = st
        .runtime
        .store
        .replay_tail(&st.runtime.store.trace_path(&id), 120, 1024 * 1024);
    if entries.is_empty() {
        entries = st
            .runtime
            .store
            .replay_tail(&st.runtime.store.journal_path(&id), 120, 1024 * 1024);
    }
    Json(json!({ "taskId": id, "trace": entries, "entries": entries }))
}

async fn get_workspaces(State(st): State<AppState>) -> Json<Value> {
    Json(json!(st.runtime.list_workspaces()))
}

#[derive(Deserialize)]
struct CreateWorkspaceBody {
    name: String,
    cwd: String,
}

async fn post_workspace(State(st): State<AppState>, Json(body): Json<CreateWorkspaceBody>) -> Json<Value> {
    let ws = st.runtime.create_workspace(&body.name, &body.cwd);
    Json(json!({ "workspace": ws }))
}

#[derive(Deserialize)]
struct CreateProjectBody {
    name: String,
}

async fn post_workspace_project(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<CreateProjectBody>,
) -> Response {
    match st.runtime.create_project(&id, &body.name) {
        Ok(p) => Json(json!(p)).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

async fn get_project_overview(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    Json(st.runtime.scope_status(&format!("{id}:explicit"), Some(&id)))
}

async fn get_agent_state(State(st): State<AppState>, AxumPath(key): AxumPath<String>) -> Json<Value> {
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
        "tasks": tasks,
        "approvals": approvals,
    }))
}

#[derive(Deserialize, Default)]
struct DebugContextQuery {
    #[serde(rename = "taskId")]
    task_id: Option<String>,
}

async fn get_agent_debug_context(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Query(q): Query<DebugContextQuery>,
) -> Json<Value> {
    let tasks = st.runtime.list_tasks_for_agent(Some(&key));
    let latest = q
        .task_id
        .as_deref()
        .and_then(|tid| st.runtime.get_task(tid))
        .or_else(|| tasks.first().cloned());
    let role = if key.ends_with(":ceo") {
        ha_types::ConsoleAgentRole::Ceo
    } else if key.ends_with(":explicit") {
        ha_types::ConsoleAgentRole::Explicit
    } else if key.ends_with(":memory") {
        ha_types::ConsoleAgentRole::Memory
    } else {
        ha_types::ConsoleAgentRole::Implicit
    };
    let role_prompt = ha_config::role_system_prompt(role);
    let allowed = ha_config::default_allowed_tools(role);
    let tools: Vec<Value> = ha_operators::tool_ops::core_tool_definitions()
        .into_iter()
        .filter(|t| allowed.contains(&t.name.as_str()))
        .map(|t| json!({ "name": t.name, "description": t.description }))
        .collect();
    let ckpts = latest
        .as_ref()
        .map(|t| t.snapshot.checkpoints.clone())
        .unwrap_or_default();
    let ckpt_count = ckpts.len();
    let recent_reqs_raw = st.runtime.store.replay_tail(
        &st.runtime.agent_debug_trace_path(&key),
        8,
        2 * 1024 * 1024,
    );
    let sys_tokens = 256usize;
    let role_tokens = (role_prompt.len() / 4).max(32);
    let tools_tokens = tools.len() * 48;
    let ckpt_tokens: usize = ckpts.iter().map(|c| (c.summary.len() / 4).max(16)).sum();
    let live_turn_tokens = recent_reqs_raw
        .last()
        .and_then(|r| r.data.get("response"))
        .and_then(|resp| resp.get("usage"))
        .and_then(|u| u.get("inputTokens"))
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(0);
    let last_idx = recent_reqs_raw.len().saturating_sub(1);
    let recent_reqs: Vec<Value> = recent_reqs_raw
        .iter()
        .enumerate()
        .map(|(i, entry)| compact_debug_request(entry, i == last_idx))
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
    let window_tokens = st.runtime.config.context_window_tokens.max(1);
    let used_tokens = if live_turn_tokens > 0 {
        live_turn_tokens
    } else {
        sys_tokens + role_tokens + tools_tokens + ckpt_tokens
    };
    let used_percent = ((used_tokens as f64 / window_tokens as f64) * 1000.0).round() / 10.0;

    let task_layers = json!([
        { "order": 1, "layer": "系统骨架提示词", "role": "system", "bytes": 128, "summary": "HumanAgent Rust Skeleton+Operators+Config", "content": "HumanAgent Rust Kernel" },
        { "order": 2, "layer": "角色提示词与规则", "role": "system", "bytes": role_prompt.len(), "summary": format!("agent={key}"), "content": role_prompt },
        { "order": 3, "layer": "工具与能力清单", "role": "tools", "bytes": tools.len() * 64, "summary": format!("{} tools", tools.len()), "content": tools.iter().filter_map(|t| t["name"].as_str()).collect::<Vec<_>>().join(", ") },
        { "order": 4, "layer": "已提交 Checkpoints", "role": "checkpoints", "bytes": ckpt_tokens * 4, "summary": format!("{ckpt_count} checkpoints"), "content": format!("Committed checkpoints: {ckpt_count}") },
        { "order": 5, "layer": "当前活动轮次", "role": "live", "bytes": 64, "summary": latest.as_ref().map(|t| t.snapshot.title.clone()).unwrap_or_else(|| "空闲".into()), "content": latest.as_ref().map(|t| t.snapshot.directive.clone()).unwrap_or_default() },
    ]);
    Json(json!({
        "agentKey": key,
        "requests": recent_reqs,
        "taskLayers": task_layers,
        "view": {
            "staticSections": {
                "systemPrompt": "HumanAgent Rust Skeleton + Operators + Config Runtime",
                "rolePrompt": role_prompt,
                "agentsMd": [],
                "skills": [],
                "tools": tools,
            },
            "contextBudget": {
                "windowTokens": window_tokens,
                "usedTokens": used_tokens,
                "usedPercent": used_percent,
                "systemPromptTokens": sys_tokens,
                "rolePromptTokens": role_tokens,
                "agentsMdTokens": 0,
                "skillsTokens": 0,
                "toolsTokens": tools_tokens,
                "checkpointsTotalTokens": ckpt_tokens,
                "liveTurnTokens": live_turn_tokens,
            },
            "checkpoints": compact_ckpts,
            "failedAttempts": [],
            "liveTurn": [],
        }
    }))
}

#[derive(Deserialize)]
struct AgentRuntimeBody {
    action: Option<String>,
}

async fn post_agent_runtime(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<AgentRuntimeBody>,
) -> Json<Value> {
    let live = body.action.as_deref() != Some("sleep");
    let ok = st.runtime.set_agent_live(&key, live);
    Json(json!({ "ok": ok, "agentKey": key, "live": live }))
}

#[derive(Deserialize)]
struct ModeBody {
    mode: ha_types::SandboxMode,
}

async fn set_runtime_mode(State(st): State<AppState>, Json(body): Json<ModeBody>) -> Json<Value> {
    let mode = st.runtime.set_sandbox_mode(body.mode);
    Json(json!({ "ok": true, "sandboxMode": mode }))
}

#[derive(Deserialize, Default)]
struct MemoryPendingQuery {
    #[serde(rename = "projectId")]
    project_id: Option<String>,
}

async fn get_memory_pending(
    State(st): State<AppState>,
    Query(q): Query<MemoryPendingQuery>,
) -> Json<Value> {
    Json(st.runtime.list_pending_memories_grouped(q.project_id.as_deref()))
}

async fn post_memory_approve(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let ok = st.runtime.resolve_pending_memory(&id, true);
    Json(json!({ "ok": ok, "id": id, "status": "approved" }))
}

async fn post_memory_remove(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let ok = st.runtime.resolve_pending_memory(&id, false);
    Json(json!({ "ok": ok, "id": id, "status": "removed" }))
}

#[derive(Deserialize)]
struct BoardItemBody {
    item: String,
}

async fn post_agent_board(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<BoardItemBody>,
) -> Json<Value> {
    let ok = st.runtime.add_project_board_item(&key, &body.item, false);
    Json(json!({ "ok": ok }))
}

#[derive(Deserialize)]
struct TicketBody {
    ticket: String,
}

async fn post_agent_ticket(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<TicketBody>,
) -> Json<Value> {
    let ok = st.runtime.add_project_board_item(&key, &body.ticket, true);
    Json(json!({ "ok": ok }))
}

#[derive(Deserialize)]
struct SeqBody {
    seq: u64,
}

async fn post_session_remove(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<SeqBody>,
) -> Json<Value> {
    let ok = st.runtime.remove_chat_seq(&key, body.seq);
    Json(json!({ "ok": ok, "seq": body.seq }))
}

#[derive(Deserialize)]
struct RerunBody {
    seq: u64,
    input: String,
}

async fn post_session_rerun(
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

async fn post_task_remove(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let ok = st.runtime.remove_task_entry(&id);
    Json(json!({ "ok": ok, "taskId": id }))
}

async fn post_task_archive(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.set_task_archived(&id, true) {
        Ok(t) => Json(json!({ "ok": true, "task": compact_projected_task(t) })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err.to_string() }))).into_response(),
    }
}

async fn post_task_unarchive(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.set_task_archived(&id, false) {
        Ok(t) => Json(json!({ "ok": true, "task": compact_projected_task(t) })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct ArchivedTasksQuery {
    q: Option<String>,
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
}

async fn get_archived_tasks(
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
struct SearchCheckpointsQuery {
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
    q: Option<String>,
    before: Option<String>,
    #[serde(rename = "onDate")]
    on_date: Option<String>,
    sort: Option<String>,
}

async fn get_checkpoints_search(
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
struct PruneCheckpointsBody {
    agent_key: Option<String>,
    #[serde(default)]
    checkpoint_ids: Vec<String>,
    keyword: Option<String>,
    before: Option<String>,
    on_date: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

async fn post_checkpoints_prune(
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
struct EditCheckpointBody {
    title: Option<String>,
    summary: Option<String>,
    detail: Option<String>,
}

async fn post_checkpoint_edit(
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

async fn post_checkpoint_remove(
    State(st): State<AppState>,
    AxumPath((task_id, ckpt_id)): AxumPath<(String, String)>,
) -> Response {
    match st.runtime.remove_checkpoint(&task_id, &ckpt_id) {
        Ok(t) => Json(json!({ "ok": true, "task": compact_projected_task(t) })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct ApprovalsQuery {
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
}

async fn get_approvals(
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
struct ApprovalDecisionBody {
    decision: String,
    actor: Option<String>,
    note: Option<String>,
}

async fn post_task_approval(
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
struct EscalateBody {
    kind: Option<ha_types::ApprovalKind>,
    reason: String,
    requested_by: Option<String>,
}

async fn post_task_escalate(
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
struct ChatHistoryQuery {
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
}

async fn get_chat_history(State(st): State<AppState>, Query(q): Query<ChatHistoryQuery>) -> Json<Value> {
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
struct StopBody {
    reason: Option<String>,
}

async fn stop_task(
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
struct SteerBody {
    directive: String,
    #[serde(default)]
    images: Vec<ImageAttachment>,
}

async fn steer_task(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<SteerBody>,
) -> Response {
    match st.runtime.steer_task(&id, &body.directive, body.images).await {
        Ok(t) => Json(json!(t)).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

async fn get_checkpoints(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.get_task(&id) {
        Some(t) => {
            let layers = st.runtime.store.get_checkpoint_index_layers(&id);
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

async fn get_journal(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let entries = st.runtime.store.replay(&st.runtime.store.journal_path(&id));
    Json(json!({ "taskId": id, "entries": entries }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConcurrencyBody {
    high_concurrency: Option<bool>,
    max_concurrency: Option<usize>,
}

async fn set_project_concurrency(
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
struct ChatBody {
    input: Option<String>,
    text: Option<String>,
    agent_key: Option<String>,
    task_id: Option<String>,
    #[serde(default)]
    images: Vec<ImageAttachment>,
}

async fn post_chat(State(st): State<AppState>, Json(body): Json<ChatBody>) -> Response {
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

fn serve_static(ui_root: &PathBuf, file: &str, content_type: &'static str) -> Response {
    match fs::read(ui_root.join(file)) {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, content_type),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

async fn serve_index(State(st): State<AppState>) -> Response {
    serve_static(&st.ui_root, "index.html", "text/html; charset=utf-8")
}

async fn serve_app_js(State(st): State<AppState>) -> Response {
    serve_static(&st.ui_root, "app.js", "application/javascript; charset=utf-8")
}

async fn serve_styles_css(State(st): State<AppState>) -> Response {
    serve_static(&st.ui_root, "styles.css", "text/css; charset=utf-8")
}

async fn serve_ui_fallback(
    State(st): State<AppState>,
    uri: axum::http::Uri,
) -> Response {
    let raw_path = uri.path().trim_start_matches('/');
    let is_static_ext = raw_path.ends_with(".js")
        || raw_path.ends_with(".mjs")
        || raw_path.ends_with(".css")
        || raw_path.ends_with(".html")
        || raw_path.ends_with(".json")
        || raw_path.ends_with(".svg")
        || raw_path.ends_with(".png");
    if raw_path.is_empty() || (!is_static_ext && raw_path.starts_with("api/")) || raw_path.contains("..") {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    let content_type = if raw_path.ends_with(".js") || raw_path.ends_with(".mjs") {
        "application/javascript; charset=utf-8"
    } else if raw_path.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if raw_path.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if raw_path.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if raw_path.ends_with(".svg") {
        "image/svg+xml"
    } else if raw_path.ends_with(".png") {
        "image/png"
    } else {
        "application/octet-stream"
    };
    serve_static(&st.ui_root, raw_path, content_type)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn serves_http_api_and_static_ui_end_to_end() {
        let dir = std::env::temp_dir().join(format!("ha-srv-test-{}", uuid::Uuid::new_v4().simple()));
        let ui_dir = dir.join("ui");
        fs::create_dir_all(&ui_dir).unwrap();
        fs::write(ui_dir.join("index.html"), "<!doctype html><title>HumanAgent</title>").unwrap();

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let app = build_router(rt, ui_dir);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let base = format!("http://{addr}");

        let html = client.get(format!("{base}/")).send().await.unwrap().text().await.unwrap();
        assert!(html.contains("HumanAgent"));

        let status: Value = client.get(format!("{base}/api/runtime/status")).send().await.unwrap().json().await.unwrap();
        assert_eq!(status["engine"], "rust");
        assert_eq!(status["contextWindowTokens"], 262_144);
        assert_eq!(status["maxConcurrent"], 32);

        let created: Value = client
            .post(format!("{base}/api/tasks"))
            .json(&json!({ "title": "smoke", "directive": "hello rust" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let tid = created["taskId"].as_str().unwrap().to_string();
        assert!(!tid.is_empty());

        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        let fetched: Value = client.get(format!("{base}/api/tasks/{tid}")).send().await.unwrap().json().await.unwrap();
        assert_eq!(fetched["task"]["status"], "succeeded");

        handle.abort();
        let _ = fs::remove_dir_all(&dir);
    }
}
