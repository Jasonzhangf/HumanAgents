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
use ha_operators::projection_op::{compact_checkpoint, compact_debug_request, truncate_chars, truncate_json_strings};
use ha_types::{ImageAttachment, KernelError};
use std::convert::Infallible;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

pub async fn sse_events(
    State(st): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let tasks_version = st.runtime.tasks_version();
    let rx = st.runtime.subscribe_events();
    let initial = tokio_stream::once(Ok(Event::default()
        .event("snapshot")
        .data(json!({ "tasksVersion": tasks_version }).to_string())));
    let updates = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(val) => Some(Ok(Event::default().event("update").data(val.to_string()))),
        Err(tokio_stream::wrappers::errors::BroadcastStreamRecvError::Lagged(skipped)) => Some(Ok(
            Event::default()
                .event("snapshot")
                .data(json!({ "lagged": skipped }).to_string()),
        )),
    });
    Sse::new(initial.chain(updates)).keep_alive(KeepAlive::default())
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

use ha_operators::fsm::board_fsm_op::task_matches_status_group;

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
        let (sliced, total, has_more) =
            rt.list_tasks_sliced(pid.as_deref(), status_group.as_deref(), offset, limit);
        let compact = sliced.into_iter().map(compact_projected_task).collect();
        (compact, total, has_more)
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
            return Some(Ok(json!({
                "task": compact_projected_task(t),
                "tasksVersion": rt.tasks_version(),
            })));
        }
        let t = rt.get_task_full(&id)?;
        Some(rt.project_task_journal_tail(&id, 200).map(|journal| {
            let trace = rt.read_task_trace_tail(&id, 200);
            json!({ "task": t, "journal": journal, "trace": trace })
        }))
    })
    .await
    .ok()
    .flatten();
    match res {
        Some(Ok(body)) => Json(body).into_response(),
        Some(Err(err)) => journal_projection_error(err).into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({ "error": "unknown task" }))).into_response(),
    }
}


#[derive(Deserialize, Default)]
pub struct AgentStateQuery {
    #[serde(rename = "completedLimit")]
    completed_limit: Option<usize>,
    #[serde(rename = "sinceVersion")]
    since_version: Option<u64>,
    #[serde(rename = "ticketsLimit")]
    tickets_limit: Option<usize>,
    #[serde(rename = "ticketsOffset")]
    tickets_offset: Option<usize>,
    #[serde(rename = "includeClosedTickets")]
    include_closed_tickets: Option<bool>,
    #[serde(rename = "includeInbox")]
    include_inbox: Option<bool>,
    #[serde(rename = "includeTickets")]
    include_tickets: Option<bool>,
}

fn is_closed_ticket_json(v: &Value) -> bool {
    matches!(
        v.get("status").and_then(Value::as_str).map(|s| s.to_ascii_lowercase()).as_deref(),
        Some("resolved" | "rejected" | "closed")
    )
}

struct ComputedAgentContextBudget {
    context_budget: Value,
    proj: ha_runtime::AgentDebugContextProjection,
    ws_bd: Option<ha_operators::context_op::WorkspaceInstructionsBreakdown>,
    tools: Vec<Value>,
    tools_tokens: usize,
    history: String,
    used_tokens: usize,
}

fn select_latest_own_task_for_context(
    rt: &ha_runtime::KernelRuntime,
    key: &str,
) -> Option<ha_runtime::ProjectedTask> {
    let tasks = rt
        .list_tasks_for_agent_sliced(Some(key), false, Some(8), Some(16))
        .0;
    let own: Vec<&ha_runtime::ProjectedTask> = tasks
        .iter()
        .filter(|t| {
            t.snapshot.agent_key.as_deref() == Some(key)
                || t.snapshot.current_owner.as_deref() == Some(key)
        })
        .collect();
    own.iter()
        .copied()
        .find(|t| {
            !t.snapshot.status.is_terminal()
                && t.snapshot.stage != Some(ha_types::TaskStage::Closed)
        })
        .or_else(|| own.first().copied())
        .or_else(|| tasks.first())
        .cloned()
}

fn compute_agent_context_budget(
    rt: &ha_runtime::KernelRuntime,
    key: &str,
    latest: Option<&ha_runtime::ProjectedTask>,
    has_req_override: bool,
    requested_usage: Option<usize>,
    include_workspace_breakdown: bool,
) -> ComputedAgentContextBudget {
    use ha_operators::context_op::budget::{estimate, tool_tokens, usage_observation};
    let proj = rt.gateway_debug_context_projection(key, latest);
    let tools_tokens = tool_tokens(&proj.tools);
    let tools: Vec<Value> = proj
        .tools
        .iter()
        .map(|t| json!({ "name": t.name, "description": t.description }))
        .collect();
    let sys_tokens = estimate(&proj.system_prompt);
    let role_tokens = estimate(&proj.role_prompt);
    let history = latest
        .filter(|t| !t.snapshot.checkpoints.is_empty())
        .map(|t| rt.build_task_checkpoints_context(&t.snapshot))
        .unwrap_or_default();
    let ckpt_tokens = estimate(&history);
    let matching_ledger_usage = latest
        .filter(|_| !has_req_override)
        .and_then(|t| rt.latest_task_usage_input_tokens(&t.snapshot.task_id, key))
        .map(|v| v as usize);
    let (usage_source, observed) =
        usage_observation(has_req_override, requested_usage, matching_ledger_usage);
    let live_turn_tokens = observed.unwrap_or(0);
    let ws_bd = include_workspace_breakdown
        .then(|| rt.inspect_workspace_instructions(proj.effective_cwd.as_deref()));
    let (agents_md_tokens, skills_tokens) = ws_bd
        .as_ref()
        .map(|b| (b.agents_md_tokens, b.skills_tokens))
        .unwrap_or((0, 0));
    let window_tokens = rt.context_window_tokens().max(1);
    // The rendered system prompt already includes role and workspace instructions.
    let estimate_tokens = sys_tokens
        + tools_tokens
        + ckpt_tokens
        + latest.map_or(0, |t| estimate(&t.snapshot.directive));
    let used_tokens = observed.unwrap_or(estimate_tokens);
    let used_percent = ((used_tokens as f64 / window_tokens as f64) * 1000.0).round() / 10.0;
    let context_budget = json!({
        "taskId": latest.map(|t| t.snapshot.task_id.as_str()),
        "windowTokens": window_tokens,
        "usedTokens": used_tokens,
        "usedPercent": used_percent,
        "systemPromptTokens": sys_tokens,
        "rolePromptTokens": role_tokens,
        "agentsMdTokens": agents_md_tokens,
        "skillsTokens": skills_tokens,
        "toolsTokens": tools_tokens,
        "checkpointsTotalTokens": ckpt_tokens,
        "liveTurnTokens": live_turn_tokens,
        "usageSource": usage_source,
        "isEstimated": live_turn_tokens == 0,
        "estimatedTokens": estimate_tokens,
    });
    ComputedAgentContextBudget {
        context_budget,
        proj,
        ws_bd,
        tools,
        tools_tokens,
        history,
        used_tokens,
    }
}

pub async fn get_agent_state(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Query(q): Query<AgentStateQuery>,
) -> Json<Value> {
    let tasks_version = st.runtime.tasks_version();
    let tickets_offset = q.tickets_offset.unwrap_or(0);
    let include_inbox = q.include_inbox.unwrap_or(true);
    let include_tickets = q.include_tickets.unwrap_or(true);
    if q.since_version == Some(tasks_version) && tickets_offset == 0 && include_inbox && include_tickets {
        return Json(json!({
            "ok": true,
            "unchanged": true,
            "agentKey": key,
            "tasksVersion": tasks_version,
        }));
    }
    let rt = std::sync::Arc::clone(&st.runtime);
    let completed_limit = q.completed_limit;
    let tickets_limit = q.tickets_limit;
    let include_closed_tickets = q.include_closed_tickets;
    let payload = tokio::task::spawn_blocking(move || {
        let proj_id = ha_types::project_id_from_agent_key(&key);
        let pid_opt = if proj_id.is_empty() { None } else { Some(proj_id) };
        let unified = rt.unified_state_snapshot_opts(&key, pid_opt, include_tickets);
        let (sliced_tasks, completed_total, has_more_completed) =
            rt.list_tasks_for_agent_sliced(Some(&key), false, completed_limit, None);
        let tasks: Vec<Value> = sliced_tasks.into_iter().map(compact_projected_task).collect();
        let approvals: Vec<Value> = rt
            .list_pending_approvals_for_agent(Some(&key))
            .into_iter()
            .map(compact_projected_task)
            .collect();
        let perm_view = rt.resolve_effective_permission_view(
            Some(&key),
            None,
            None,
            None,
            false,
            &[],
            &[],
        );
        let (tickets_out, total_tickets, closed_total, tickets_has_more): (Vec<Value>, usize, usize, bool) = if include_tickets {
            let all_tickets = unified
                .get("tickets")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut active_tickets = Vec::new();
            let mut closed_tickets = Vec::new();
            for tkt in all_tickets {
                if is_closed_ticket_json(&tkt) {
                    closed_tickets.push(tkt);
                } else {
                    active_tickets.push(tkt);
                }
            }
            closed_tickets.sort_by(|a, b| {
                let b_ts = b.get("updatedAt").or_else(|| b.get("createdAt")).and_then(Value::as_str).unwrap_or("");
                let a_ts = a.get("updatedAt").or_else(|| a.get("createdAt")).and_then(Value::as_str).unwrap_or("");
                b_ts.cmp(a_ts)
            });
            let closed_total = closed_tickets.len();
            let total_tickets = active_tickets.len() + closed_total;
            let (out, more) = if include_closed_tickets == Some(false) {
                (active_tickets, closed_total > 0)
            } else if let Some(tlim) = tickets_limit {
                let iter = closed_tickets.into_iter().skip(tickets_offset);
                let page: Vec<Value> = iter.take(tlim).collect();
                let more = tickets_offset.saturating_add(page.len()) < closed_total;
                if tickets_offset > 0 {
                    (page, more)
                } else {
                    active_tickets.extend(page);
                    (active_tickets, more)
                }
            } else {
                active_tickets.extend(closed_tickets);
                (active_tickets, false)
            };
            (out, total_tickets, closed_total, more)
        } else {
            (Vec::new(), 0, 0, false)
        };
        let inbox = if include_inbox {
            rt.list_agent_inbox(&key)
        } else {
            Vec::new()
        };
        let context_budget = {
            let own_latest = select_latest_own_task_for_context(&rt, &key);
            compute_agent_context_budget(&rt, &key, own_latest.as_ref(), false, None, false)
                .context_budget
        };

        json!({
            "ok": true,
            "unchanged": false,
            "agentKey": key,
            "board": unified.get("board").cloned().unwrap_or_else(|| json!({})),
            "tickets": tickets_out,
            "ticketsTotal": total_tickets,
            "closedTicketsTotal": closed_total,
            "ticketsOffset": tickets_offset,
            "ticketsHasMore": tickets_has_more,
            "scope": unified.get("scope").cloned().unwrap_or_else(|| json!({})),
            "inbox": inbox,
            "allowedPaths": perm_view.registered_allowed_paths,
            "linkedGitWorktrees": perm_view.linked_git_worktrees,
            "effectiveAllowedPaths": perm_view.effective_allowed_paths,
            "sandboxMode": perm_view.sandbox_mode,
            "tasks": tasks,
            "completedTotal": completed_total,
            "hasMoreCompleted": has_more_completed,
            "tasksVersion": rt.tasks_version(),
            "approvals": approvals,
            "contextBudget": context_budget,
        })
    })
    .await
    .unwrap_or_else(|_| json!({ "ok": false, "error": "agent state snapshot failed" }));
    Json(payload)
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
    let latest = if let Some(tid) = q.task_id.as_deref().filter(|s| !s.trim().is_empty()) {
        st.runtime.gateway_get_task(tid).filter(|task| {
            task.snapshot.agent_key.as_deref() == Some(key.as_str())
                || task.snapshot.current_owner.as_deref() == Some(key.as_str())
        })
    } else {
        tasks.first().cloned()
    };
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
    let selected_task_id = latest.as_ref().map(|t| t.snapshot.task_id.as_str());
    let filtered_reqs_raw: Vec<_> = if let Some(tid) = selected_task_id {
        all_reqs_raw
            .into_iter()
            .filter(|r| r.data.get("taskId").and_then(|v| v.as_str()) == Some(tid))
            .collect()
    } else {
        Vec::new()
    };
    let total_requests = filtered_reqs_raw.len();
    let active_idx_opt = match q.req_index {
        Some(idx) => (idx < total_requests).then_some(idx),
        None => total_requests.checked_sub(1),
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
    let requested_usage = active_idx_opt
        .and_then(|idx| filtered_reqs_raw.get(idx))
        .and_then(|r| r.data.get("response"))
        .and_then(|resp| resp.get("usage"))
        .and_then(|u| u.get("inputTokens"))
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let computed = compute_agent_context_budget(
        &st.runtime,
        &key,
        latest.as_ref(),
        q.req_index.is_some(),
        requested_usage,
        true,
    );
    let role_prompt = computed.proj.role_prompt;
    let system_prompt = computed.proj.system_prompt;
    let tools = computed.tools;
    let tools_tokens = computed.tools_tokens;
    let history = computed.history;
    let ws_bd = computed.ws_bd.expect("workspace breakdown requested");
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

    let task_layers = json!([
        { "order": 1, "layer": "系统骨架提示词", "role": "system", "bytes": system_prompt.len(), "summary": "HumanAgent Rust Skeleton+Operators+Config", "content": system_prompt },
        { "order": 2, "layer": "角色提示词与规则", "role": "system", "bytes": role_prompt.len(), "summary": format!("agent={key}"), "content": role_prompt },
        { "order": 3, "layer": "工具与能力清单", "role": "tools", "bytes": tools_tokens * 4, "summary": format!("{} tools", tools.len()), "content": tools.iter().filter_map(|t| t["name"].as_str()).collect::<Vec<_>>().join(", ") },
        { "order": 4, "layer": "已提交 Checkpoints", "role": "checkpoints", "bytes": history.len(), "summary": format!("{ckpt_count} checkpoints"), "content": format!("Committed checkpoints: {ckpt_count}") },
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
            "contextBudget": computed.context_budget,
            "checkpoints": compact_ckpts,
            "failedAttempts": latest.as_ref().map(|t| t.snapshot.failed_attempts.clone()).unwrap_or_default(),
            "liveTurn": [],
        }
    }))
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
pub struct ChatHistoryQuery {
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
    #[serde(rename = "sinceSeq")]
    since_seq: Option<u64>,
    #[serde(rename = "beforeSeq")]
    before_seq: Option<u64>,
    #[serde(rename = "limit")]
    limit: Option<usize>,
    #[serde(rename = "activeTasksOnly")]
    active_tasks_only: Option<bool>,
    #[serde(rename = "taskLimit")]
    task_limit: Option<usize>,
}

fn serialize_chat_entry_preserving_content(entry: &ha_types::JournalEntry) -> Value {
    let original_content = entry
        .data
        .get("content")
        .and_then(Value::as_str)
        .map(|s| truncate_chars(s, 200_000));
    let mut val = truncate_json_strings(&json!(entry), 4_000);
    if let Some(content) = original_content {
        if let Some(data_obj) = val.get_mut("data").and_then(Value::as_object_mut) {
            data_obj.insert("content".into(), Value::String(content));
        }
    }
    val
}

pub async fn get_chat_history(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ChatHistoryQuery>,
) -> Response {
    let rt = std::sync::Arc::clone(&st.runtime);
    let headers_clone = headers.clone();
    let res = tokio::task::spawn_blocking(move || {
        let folded = rt.load_folded_chat_snapshot(q.agent_key.as_deref());
        let raw_msgs = &folded.tail_entries;
        let limit = q.limit.unwrap_or(60).clamp(1, 200);
        let active_only = q.active_tasks_only.unwrap_or(false);
        let mut raw_tasks = if q.before_seq.is_some() {
            Vec::new()
        } else if active_only {
            rt.list_tasks_for_agent_sliced(q.agent_key.as_deref(), true, Some(0), None)
                .0
        } else {
            rt.list_tasks_for_agent_sliced(q.agent_key.as_deref(), false, q.task_limit, None)
                .0
        };
        let timeline_cutoff_ts = folded.timeline_cutoff_ts.clone();
        if timeline_cutoff_ts.is_some() && !raw_tasks.is_empty() {
            let _ = rt.retain_tasks_for_chat_timeline(q.agent_key.as_deref(), &mut raw_tasks);
        }
        if q.active_tasks_only.unwrap_or(false) {
            raw_tasks.retain(|pt| task_matches_status_group(&pt.snapshot, Some("active")));
        }
        if let Some(lim) = q.task_limit {
            raw_tasks.truncate(lim);
        }
        let latest_seq = folded.latest_seq;
        let first_seq = folded.first_seq;
        let latest_rollback_seq = folded.latest_rollback_seq;
        let context_budget = if q.before_seq.is_none() {
            q.agent_key
                .as_deref()
                .map(str::trim)
                .filter(|k| !k.is_empty())
                .map(|ak| {
                    let own_latest = select_latest_own_task_for_context(&rt, ak);
                    compute_agent_context_budget(&rt, ak, own_latest.as_ref(), false, None, false)
                })
        } else {
            None
        };
        let mut hasher = DefaultHasher::new();
        q.agent_key.hash(&mut hasher);
        q.before_seq.hash(&mut hasher);
        limit.hash(&mut hasher);
        folded.entries_fingerprint_hash.hash(&mut hasher);
        hash_tasks_fingerprint(&raw_tasks, &mut hasher);
        if let Some(ref cb) = context_budget {
            cb.used_tokens.hash(&mut hasher);
            rt.context_window_tokens().hash(&mut hasher);
        }
        let etag = format!("\"chat-{:016x}\"", hasher.finish());
        if etag_matches(&headers_clone, &etag) {
            return (None, etag);
        }

        let can_incremental = q.before_seq.is_none()
            && q.since_seq
                .map(|since| {
                    since > 0
                        && latest_rollback_seq <= since
                        && latest_seq >= since
                        && (raw_msgs.is_empty() || first_seq <= since + 1)
                })
                .unwrap_or(false);

        let (incremental, messages, has_more_before, oldest_seq): (bool, Vec<Value>, bool, u64) =
            if let Some(before) = q.before_seq {
                let older_owned = if folded.total_effective_len > 200 && before <= first_seq {
                    Some(rt.read_chat_history_before_seq(q.agent_key.as_deref(), before))
                } else {
                    None
                };
                let older_refs: Vec<&ha_types::JournalEntry> = match older_owned.as_ref() {
                    Some(v) => v.iter().collect(),
                    None => raw_msgs.iter().filter(|m| m.seq < before).collect(),
                };
                let start = older_refs.len().saturating_sub(limit);
                let slice = &older_refs[start..];
                let oldest = slice.first().map(|m| m.seq).unwrap_or(0);
                let has_more = start > 0
                    || (older_owned.is_none() && folded.total_effective_len > raw_msgs.len());
                let msgs = slice
                    .iter()
                    .map(|m| serialize_chat_entry_preserving_content(m))
                    .collect();
                (false, msgs, has_more, oldest)
            } else if can_incremental {
                let since = q.since_seq.unwrap_or(0);
                let delta: Vec<Value> = raw_msgs
                    .iter()
                    .filter(|m| m.seq > since)
                    .map(serialize_chat_entry_preserving_content)
                    .collect();
                (true, delta, false, first_seq)
            } else {
                let start = raw_msgs.len().saturating_sub(limit);
                let slice = &raw_msgs[start..];
                let oldest = slice.first().map(|m| m.seq).unwrap_or(0);
                let has_more = start > 0 || folded.total_effective_len > raw_msgs.len();
                let full = slice
                    .iter()
                    .map(serialize_chat_entry_preserving_content)
                    .collect();
                (false, full, has_more, oldest)
            };

        let tasks: Vec<Value> = raw_tasks
            .into_iter()
            .map(|t| {
                let mut v = compact_projected_task(t);
                v["steps"] = json!([]);
                v
            })
            .collect();
        (
            Some((incremental, latest_seq, oldest_seq, has_more_before, folded.total_effective_len, timeline_cutoff_ts, messages, tasks, context_budget.map(|cb| cb.context_budget))),
            etag,
        )
    })
    .await;
    let Ok((maybe_payload, etag)) = res else {
        return Json(json!({ "ok": false, "error": "chat history worker failed" })).into_response();
    };
    let Some((incremental, latest_seq, oldest_seq, has_more_before, total_messages, timeline_cutoff_ts, messages, tasks, context_budget)) = maybe_payload else {
        return not_modified_with_etag(&etag);
    };
    json_with_etag(
        json!({
            "incremental": incremental,
            "latestSeq": latest_seq,
            "oldestSeq": oldest_seq,
            "hasMoreBefore": has_more_before,
            "totalMessages": total_messages,
            "sessionBoundaryTs": timeline_cutoff_ts,
            "messages": messages,
            "tasks": tasks,
            "contextBudget": context_budget,
        }),
        &etag,
    )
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

fn journal_projection_error(err: KernelError) -> (StatusCode, Json<Value>) {
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err.to_string() })))
}

pub async fn get_journal(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let entries = st.runtime.project_task_journal_tail(&id, 500).map_err(journal_projection_error)?;
    Ok(Json(json!({ "taskId": id, "entries": entries })))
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
    request_id: Option<String>,
    delivery_event_id: Option<String>,
    #[serde(default)]
    images: Vec<ImageAttachment>,
}

pub(crate) async fn run_detached_kernel_call<F>(fut: F) -> Result<Value, String>
where
    F: std::future::Future<Output = Result<Value, ha_types::KernelError>> + Send + 'static,
{
    match tokio::spawn(fut).await {
        Ok(res) => res.map_err(|err| err.to_string()),
        Err(join_err) => Err(format!("request task failed: {join_err}")),
    }
}

pub async fn post_chat(State(st): State<AppState>, Json(body): Json<ChatBody>) -> Response {
    let text = body.input.or(body.text).unwrap_or_default().trim().to_string();
    if text.is_empty() && body.images.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "input or images is required" }))).into_response();
    }
    let delivery_id = body
        .request_id
        .or(body.delivery_event_id);
    let rt = std::sync::Arc::clone(&st.runtime);
    let agent_key = body.agent_key;
    let task_id = body.task_id;
    let images = body.images;
    let provider_id = body.provider_id;
    let mode = body.mode;
    match run_detached_kernel_call(async move {
        let res = rt
            .receive_chat_with_provider_and_delivery_id(
                &text,
                agent_key.as_deref(),
                task_id.as_deref(),
                images,
                provider_id.as_deref(),
                mode.as_deref(),
                delivery_id.as_deref(),
            )
            .await;
        if res.is_ok() {
            let _ = rt.record_successful_request();
        }
        res
    })
    .await
    {
        Ok(val) => Json(val).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err }))).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_runtime::KernelRuntime;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    #[tokio::test]
    async fn get_chat_history_preserves_long_content_and_disables_incremental_after_rollback() {
        let dir = std::env::temp_dir().join(format!(
            "ha-tasks-chat-hist-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let agent = "proj-hist:explicit";
        let long_content = "Z".repeat(12_000);
        let noisy_extra = "N".repeat(6_000);
        let mut entry_map = BTreeMap::new();
        entry_map.insert("role".into(), Value::String("assistant".into()));
        entry_map.insert("content".into(), Value::String(long_content.clone()));
        entry_map.insert("noisyField".into(), Value::String(noisy_extra));
        let chat_file = dir.join("chat").join("proj-hist_explicit.jsonl");
        rt.store.append(&chat_file, "chat.message", entry_map.clone()).unwrap();
        rt.store.append(&chat_file, "chat.message", entry_map).unwrap();

        let st = AppState {
            runtime: Arc::clone(&rt),
            ui_root: None,
            auth: Arc::new(crate::auth::AllowAllPolicy),
            ui_cache: Arc::new(crate::routes::ui::UiStaticCache::default()),
        };
        let resp = get_chat_history(
            State(st.clone()),
            HeaderMap::new(),
            Query(ChatHistoryQuery {
                agent_key: Some(agent.into()),
                since_seq: None,
                before_seq: None,
                limit: Some(50),
                active_tasks_only: None,
                task_limit: None,
            }),
        )
        .await;
        let etag_before = resp
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let body: Value = serde_json::from_slice(
            &to_bytes(resp.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        let msg0 = &body["messages"][0];
        assert_eq!(msg0["data"]["content"].as_str(), Some(long_content.as_str()));
        assert!(
            msg0["data"]["noisyField"].as_str().unwrap().len() < 4_100,
            "non-content noisy fields must still be capped around 4,000 chars"
        );

        // Append non-destructive rollback before seq 2, then append a new message
        rt.store
            .append(
                &chat_file,
                "chat.rollback",
                BTreeMap::from([("beforeSeq".into(), Value::from(2u64))]),
            )
            .unwrap();
        rt.append_chat("user", "after-rb", Some(agent), None, &[]);

        let resp_after = get_chat_history(
            State(st),
            HeaderMap::new(),
            Query(ChatHistoryQuery {
                agent_key: Some(agent.into()),
                since_seq: Some(2),
                before_seq: None,
                limit: Some(50),
                active_tasks_only: None,
                task_limit: None,
            }),
        )
        .await;
        let etag_after = resp_after
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert_ne!(etag_before, etag_after, "rollback seq must change ETag");
        let body_after: Value = serde_json::from_slice(
            &to_bytes(resp_after.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        assert_eq!(
            body_after["incremental"], false,
            "incremental must be disabled when chat_has_rollback_after(since) is true"
        );
        assert_eq!(body_after["messages"].as_array().unwrap().len(), 2);
        let budget = &body_after["contextBudget"];
        assert!(
            budget["windowTokens"].as_u64().unwrap_or(0) > 0,
            "chat history must include non-zero windowTokens in contextBudget: {body_after}"
        );
        assert!(
            budget["usedTokens"].as_u64().unwrap_or(0) > 0,
            "chat history must include estimated usedTokens even when agent has no running task: {budget}"
        );
        assert!(budget["usedPercent"].as_f64().is_some());
        assert_eq!(budget["isEstimated"], json!(true));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_detached_kernel_call_completes_even_when_caller_future_is_dropped() {
        let started = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new(tokio::sync::Notify::new());
        let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let started_c = Arc::clone(&started);
        let gate_c = Arc::clone(&gate);
        let finished_c = Arc::clone(&finished);

        let outer = tokio::spawn(async move {
            run_detached_kernel_call(async move {
                started_c.notify_one();
                gate_c.notified().await;
                finished_c.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(json!({ "ok": true }))
            })
            .await
        });

        started.notified().await;
        // Simulate HTTP client disconnecting before completion.
        outer.abort();
        let _ = outer.await;
        assert!(
            !finished.load(std::sync::atomic::Ordering::SeqCst),
            "background work should still be gated before release"
        );

        gate.notify_one();
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        assert!(
            finished.load(std::sync::atomic::Ordering::SeqCst),
            "detached spawned kernel call must finish even if HTTP future was aborted"
        );
    }
}

