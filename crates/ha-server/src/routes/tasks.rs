use super::api::compact_projected_task;
use super::{api_error, error_json};
use crate::AppState;
use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use bytes::Bytes;
use futures_util::stream::{self};
use futures_util::StreamExt as FuturesStreamExt;
use ha_operators::projection_op::{
    compact_checkpoint, compact_debug_request, truncate_chars, truncate_json_strings,
};
use ha_runtime::CreateTrustLevel;
use ha_runtime::EffectivePermissionInput;
use ha_types::{ImageAttachment, KernelError};
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::Arc;
use tokio_stream::wrappers::BroadcastStream;

#[derive(Deserialize, Default)]
pub struct SseEventsQuery {
    #[serde(rename = "sinceSeq")]
    since_seq: Option<u64>,
    #[serde(rename = "bootId")]
    boot_id: Option<String>,
}

fn sse_data_chunks(event: &str, id: Option<u64>, data: Bytes) -> Vec<Bytes> {
    let mut prefix = String::with_capacity(40);
    prefix.push_str("event: ");
    prefix.push_str(event);
    prefix.push('\n');
    if let Some(id) = id {
        prefix.push_str("id: ");
        prefix.push_str(&id.to_string());
        prefix.push('\n');
    }
    prefix.push_str("data: ");
    vec![Bytes::from(prefix), data, Bytes::from_static(b"\n\n")]
}

fn resolve_since_seq(q: &SseEventsQuery, headers: &HeaderMap) -> Option<u64> {
    q.since_seq.or_else(|| {
        headers
            .get("last-event-id")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
    })
}

pub async fn sse_events(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<SseEventsQuery>,
) -> Response {
    let tasks_version = st.runtime.tasks_version();
    let server_boot_id = st.runtime.boot_id();
    let since = resolve_since_seq(&q, &headers);
    let boot_mismatch = q
        .boot_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(|client_boot| client_boot != server_boot_id);
    let resume = st.runtime.resume_sse_frames(since);
    let mut head_chunks: Vec<Bytes> = Vec::new();
    if boot_mismatch || resume.gap.is_some() {
        let lagged = resume
            .gap
            .as_ref()
            .map(|gap| gap.latest_seq.saturating_sub(gap.requested_since).max(1))
            .unwrap_or_else(|| resume.latest_seq.max(1));
        let snap = json!({
            "tasksVersion": tasks_version,
            "lagged": lagged,
            "latestSeq": resume.latest_seq,
            "resync": true,
            "bootId": server_boot_id,
        });
        head_chunks.extend(sse_data_chunks(
            "snapshot",
            None,
            Bytes::from(snap.to_string()),
        ));
    } else {
        if since.is_none() {
            let snap = json!({
                "tasksVersion": tasks_version,
                "seq": resume.latest_seq,
                "bootId": server_boot_id,
            });
            head_chunks.extend(sse_data_chunks(
                "snapshot",
                None,
                Bytes::from(snap.to_string()),
            ));
        }
        for frame in &resume.replay {
            head_chunks.extend(sse_data_chunks(
                "update",
                Some(frame.seq),
                frame.json_bytes.clone(),
            ));
        }
        if since.is_some() {
            let caught_up = json!({
                "kind": "stream.caught_up",
                "seq": resume.latest_seq,
                "replayed": resume.replay.len(),
                "bootId": server_boot_id,
            });
            head_chunks.extend(sse_data_chunks(
                "update",
                Some(resume.latest_seq),
                Bytes::from(caught_up.to_string()),
            ));
        }
    }
    // Any SSE client that connects/reconnects while an OTA release is staged must learn
    // about it immediately, even if it missed the one-shot broadcast or is running an older
    // cached UI bundle with no status polling. Emit a synthetic update_ready frame in the
    // handshake so the client fetches /api/daemon/update/status and reveals the OTA pill.
    if let Some(pending) = crate::daemon::list_daemon_releases(st.runtime.data_root())
        .get("pendingRelease")
        .cloned()
        .filter(|v| !v.is_null())
    {
        let ready = json!({
            "kind": "daemon.update_ready",
            "pendingUpdateReady": true,
            "pendingRelease": pending,
            "latestSeq": resume.latest_seq,
        });
        head_chunks.extend(sse_data_chunks(
            "update",
            None,
            Bytes::from(ready.to_string()),
        ));
    }
    let last_seq = Arc::new(std::sync::atomic::AtomicU64::new(resume.latest_seq));
    let head = stream::iter(head_chunks.into_iter().map(Ok::<Bytes, Infallible>));
    let live = BroadcastStream::new(resume.rx).filter_map(move |msg| {
        let last_seq = Arc::clone(&last_seq);
        async move {
            match msg {
                Ok(frame)
                    if frame.seq
                        <= last_seq
                            .fetch_max(frame.seq, std::sync::atomic::Ordering::SeqCst) =>
                {
                    None
                }
                Ok(frame) => {
                    last_seq.fetch_max(frame.seq, std::sync::atomic::Ordering::SeqCst);
                    Some(stream::iter(
                        sse_data_chunks("update", Some(frame.seq), frame.json_bytes)
                            .into_iter()
                            .map(Ok),
                    ))
                }
                Err(tokio_stream::wrappers::errors::BroadcastStreamRecvError::Lagged(skipped)) => {
                    let snap = json!({ "lagged": skipped });
                    Some(stream::iter(
                        sse_data_chunks("snapshot", None, Bytes::from(snap.to_string()))
                            .into_iter()
                            .map(Ok),
                    ))
                }
            }
        }
    });
    let heartbeat = stream::unfold(
        tokio::time::interval(std::time::Duration::from_secs(10)),
        |mut iv| async move {
            iv.tick().await;
            let ts = chrono::Utc::now().timestamp_millis();
            let payload = json!({ "ts": ts });
            Some((
                stream::iter(
                    sse_data_chunks("heartbeat", None, Bytes::from(payload.to_string()))
                        .into_iter()
                        .map(Ok::<Bytes, Infallible>),
                ),
                iv,
            ))
        },
    )
    .skip(1)
    .flatten();
    let live_and_hb = futures_util::stream::select(live.flatten(), heartbeat);
    let chunks = head.chain(live_and_hb);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .header(header::CONNECTION, "keep-alive")
        .header("x-accel-buffering", "no")
        .body(Body::from_stream(chunks))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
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

fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|raw| raw.split(',').any(|p| p.trim() == etag || p.trim() == "*"))
        .unwrap_or(false)
}

fn with_etag_headers(mut resp: Response, etag: &str) -> Response {
    if let Ok(val) = HeaderValue::from_str(etag) {
        resp.headers_mut().insert(header::ETAG, val);
    }
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp
}

fn json_with_etag(body: Value, etag: &str) -> Response {
    with_etag_headers(Json(body).into_response(), etag)
}

fn not_modified_with_etag(etag: &str) -> Response {
    with_etag_headers(StatusCode::NOT_MODIFIED.into_response(), etag)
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
        format!(
            "\"tasks-slice-{}-{}-{}-{}-{tasks_version}\"",
            q.project_id.as_deref().unwrap_or("all"),
            q.status_group.as_deref().unwrap_or("all"),
            q.limit.map(|v| v.to_string()).unwrap_or_else(|| "none".into()),
            offset
        )
    } else {
        format!(
            "\"tasks-{}-{tasks_version}\"",
            q.project_id.as_deref().unwrap_or("all")
        )
    };
    if etag_matches(&headers, &etag) {
        return not_modified_with_etag(&etag);
    }
    let rt = std::sync::Arc::clone(&st.runtime);
    let pid = q.project_id;
    let status_group = q.status_group;
    let limit = q.limit;
    let (task_chunks, total, has_more): (Vec<bytes::Bytes>, usize, bool) =
        tokio::task::spawn_blocking(move || {
            let (sliced, total, has_more) =
                rt.list_tasks_sliced(pid.as_deref(), status_group.as_deref(), offset, limit);
            let compact = sliced
                .into_iter()
                .map(|t| rt.compact_task_projection_json_bytes(t))
                .collect();
            (compact, total, has_more)
        })
        .await
        .unwrap_or_default();
    let limit_json = match limit {
        Some(v) => v.to_string(),
        None => "null".to_string(),
    };
    let mut body = Vec::with_capacity(
        96 + task_chunks.iter().map(|c| c.len() + 1).sum::<usize>(),
    );
    body.extend_from_slice(format!(
        "{{\"tasks\":[",
    ).as_bytes());
    for (idx, chunk) in task_chunks.iter().enumerate() {
        if idx > 0 {
            body.push(b',');
        }
        body.extend_from_slice(chunk);
    }
    body.extend_from_slice(
        format!(
            "],\"total\":{total},\"offset\":{offset},\"limit\":{limit_json},\"hasMore\":{has_more},\"tasksVersion\":{tasks_version}}}"
        )
        .as_bytes(),
    );
    let resp = axum::response::Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(body))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    with_etag_headers(resp, &etag)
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
    api_error(status, err.to_string())
}

#[derive(Deserialize, Default)]
pub struct GetTaskQuery {
    view: Option<String>,
    #[serde(rename = "journalSinceSeq")]
    journal_since_seq: Option<u64>,
    #[serde(rename = "journalLimit")]
    journal_limit: Option<usize>,
    #[serde(rename = "includeTrace")]
    include_trace: Option<bool>,
    #[serde(rename = "taskCompact")]
    task_compact: Option<bool>,
}

pub async fn get_task(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<GetTaskQuery>,
) -> Response {
    let rt = std::sync::Arc::clone(&st.runtime);
    let compact_only = q.view.as_deref() == Some("compact");
    let task_compact = q.task_compact.unwrap_or(false);
    let include_trace = q.include_trace.unwrap_or(true);
    let journal_limit = q.journal_limit.unwrap_or(200).clamp(1, 500);
    let journal_since_seq = q.journal_since_seq;
    let res = tokio::task::spawn_blocking(move || {
        if compact_only {
            let t = rt.get_task(&id)?;
            return Some(Ok(json!({
                "task": compact_projected_task(t),
                "tasksVersion": rt.tasks_version(),
            })));
        }
        let task_json = if task_compact {
            let t = rt.get_task(&id)?;
            compact_projected_task(t)
        } else {
            let t = rt.get_task_full(&id)?;
            json!(t)
        };
        Some(rt.project_task_journal_tail(&id, journal_limit).map(|mut journal| {
            let journal_latest_seq = journal.last().map(|e| e.seq).unwrap_or(0);
            let mut journal_incremental = false;
            if let Some(since) = journal_since_seq.filter(|s| *s > 0) {
                if journal_latest_seq >= since {
                    let earliest_seq = journal.first().map(|e| e.seq).unwrap_or(journal_latest_seq);
                    if journal.is_empty() || earliest_seq <= since.saturating_add(1) {
                        journal.retain(|e| e.seq > since);
                        journal_incremental = true;
                    }
                }
            }
            let trace = if include_trace {
                rt.read_task_trace_tail(&id, 200)
            } else {
                Vec::new()
            };
            json!({
                "task": task_json,
                "journal": journal,
                "journalIncremental": journal_incremental,
                "journalLatestSeq": journal_latest_seq,
                "trace": trace,
            })
        }))
    })
    .await
    .ok()
    .flatten();
    match res {
        Some(Ok(body)) => Json(body).into_response(),
        Some(Err(err)) => journal_projection_error(err).into_response(),
        None => api_error(StatusCode::NOT_FOUND, "unknown task"),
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
    #[serde(rename = "includeBoard")]
    include_board: Option<bool>,
    #[serde(rename = "includeScope")]
    include_scope: Option<bool>,
}

fn is_closed_ticket_json(v: &Value) -> bool {
    v.get("status")
        .and_then(Value::as_str)
        .is_some_and(ha_operators::server_wire_op::is_closed_ticket_status_wire)
}

struct ComputedAgentContextBudget {
    context_budget: Value,
    window_tokens: usize,
    proj: ha_runtime::AgentDebugContextProjection,
    ws_bd: Option<ha_operators::context_op::WorkspaceInstructionsBreakdown>,
    tools: Vec<Value>,
    tools_tokens: usize,
    history: String,
    used_tokens: usize,
}

fn is_task_owned_by(task: &ha_runtime::ProjectedTask, key: &str) -> bool {
    task.snapshot.agent_key.as_deref() == Some(key)
        || task.snapshot.current_owner.as_deref() == Some(key)
}

fn select_latest_own_task_for_context(
    rt: &ha_runtime::KernelRuntime,
    key: &str,
    session_id: Option<&str>,
) -> Option<ha_runtime::ProjectedTask> {
    let mut tasks = rt
        .list_tasks_for_agent_sliced(Some(key), false, Some(8), Some(16))
        .0;
    // Context budget is per (agent_key, session_id): a blank sub-session must not inherit a
    // different session's latest task and its token water level.
    if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
        let _cutoff = rt.retain_tasks_for_chat_timeline_in_session(Some(key), Some(sid), &mut tasks);
    }
    let own: Vec<&ha_runtime::ProjectedTask> = tasks
        .iter()
        .filter(|t| is_task_owned_by(t, key))
        .collect();
    own.iter()
        .copied()
        .find(|t| {
            !t.snapshot.status.is_terminal()
                && t.snapshot.stage != Some(ha_types::TaskStage::Closed)
        })
        .or_else(|| own.first().copied())
        .cloned()
}

fn build_live_context_detail(messages: &[ha_types::ModelMessage]) -> (usize, Value) {
    use ha_operators::context_op::budget::estimate;
    use ha_types::MessageRole;
    let mut total_chars = 0usize;
    let mut total_est = 0usize;
    let mut counts = [0usize; 4];
    let mut chars_by_role = [0usize; 4];
    let mut est_by_role = [0usize; 4];
    let role_idx = |role: MessageRole| match role {
        MessageRole::System => 0usize,
        MessageRole::User => 1usize,
        MessageRole::Assistant => 2usize,
        MessageRole::Tool => 3usize,
    };
    let mut rows: Vec<Value> = Vec::with_capacity(messages.len());
    for (index, msg) in messages.iter().enumerate() {
        let role = serde_json::to_value(msg.role).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_else(|| "msg".into());
        let mut text = msg.content.clone();
        if !msg.tool_calls.is_empty() {
            if let Ok(tc) = serde_json::to_string(&msg.tool_calls) {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str("[toolCalls] ");
                text.push_str(&tc);
            }
        }
        let chars = text.chars().count();
        let est = estimate(&text);
        let idx = role_idx(msg.role);
        counts[idx] += 1;
        chars_by_role[idx] += chars;
        est_by_role[idx] += est;
        total_chars += chars;
        total_est += est;
        let truncated = chars > 6000;
        let preview: String = text.chars().take(120).collect::<String>().replace('\n', " ");
        rows.push(json!({
            "index": index,
            "role": role,
            "chars": chars,
            "estimatedTokens": est,
            "truncated": truncated,
            "preview": preview,
            "content": truncate_chars(&text, 6000),
        }));
    }
    let role_names = ["system", "user", "assistant", "tool"];
    let by_role: Vec<Value> = (0..4)
        .map(|i| json!({
            "role": role_names[i],
            "count": counts[i],
            "chars": chars_by_role[i],
            "estimatedTokens": est_by_role[i],
        }))
        .collect();
    let detail = json!({
        "messageCount": messages.len(),
        "totalChars": total_chars,
        "estimatedTokens": total_est,
        "byRole": by_role,
        "messages": rows,
    });
    (total_est, detail)
}

fn compute_agent_context_budget(
    rt: &ha_runtime::KernelRuntime,
    key: &str,
    latest: Option<&ha_runtime::ProjectedTask>,
    has_req_override: bool,
    requested_usage: Option<usize>,
    include_workspace_breakdown: bool,
    live_messages: Option<&[ha_types::ModelMessage]>,
) -> ComputedAgentContextBudget {
    use ha_operators::context_op::budget::{estimate, tool_tokens, usage_observation};
    let proj = rt.debug_context_projection(key, latest);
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
    let has_active_or_live_turn = latest.is_some_and(|t| {
        rt.is_task_active(&t.snapshot.task_id) || rt.has_live_turn_context(&t.snapshot.task_id)
    });
    let matching_ledger_usage = latest
        .filter(|_| !has_req_override && has_active_or_live_turn)
        .and_then(|t| rt.latest_task_usage_input_tokens(&t.snapshot.task_id, key))
        .map(|v| v as usize);
    let (usage_source, observed) =
        usage_observation(has_req_override, requested_usage, matching_ledger_usage);
    let (live_est_tokens, live_context_detail) = match live_messages {
        Some(messages) => {
            let (est, detail) = build_live_context_detail(messages);
            (est, Some(detail))
        }
        None => (0, None),
    };
    // Provider inputTokens covers system + tools + checkpoints + active live messages.
    // The active live-turn slice is the residual, never the whole input token count.
    let ws_bd = include_workspace_breakdown.then(|| {
        rt.inspect_workspace_instructions_for_role(
            proj.role,
            latest.and_then(|t| t.snapshot.policy_subagent_role()),
            proj.effective_cwd.as_deref(),
        )
    });
    let (agents_md_tokens, skills_tokens) = ws_bd
        .as_ref()
        .map(|b| (b.agents_md_tokens, b.skills_tokens))
        .unwrap_or((0, 0));
    let window_tokens = rt
        .context_window_tokens_for_task(latest.map(|t| &t.snapshot))
        .max(1);
    // The rendered system prompt already includes role and workspace instructions.
    let base_tokens = sys_tokens + tools_tokens + ckpt_tokens;
    let estimate_tokens = base_tokens + latest.map_or(0, |t| estimate(&t.snapshot.directive));
    let (used_tokens, live_turn_tokens) = match observed {
        Some(obs) => (obs, obs.saturating_sub(base_tokens)),
        None => (
            if has_active_or_live_turn {
                // `estimate_tokens` only covers base prompt + directive; live in-turn messages
                // (`live_est_tokens`) must be counted too or the UI water level under-reports.
                estimate_tokens.saturating_add(live_est_tokens)
            } else {
                base_tokens
            },
            if has_active_or_live_turn {
                live_est_tokens
            } else {
                0
            },
        ),
    };
    let used_percent = ((used_tokens as f64 / window_tokens as f64) * 1000.0).round() / 10.0;
    let mut context_budget = json!({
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
        "liveTurnEstimatedTokens": live_est_tokens,
        "usageSource": usage_source,
        "isEstimated": observed.is_none(),
        "estimatedTokens": estimate_tokens,
    });
    if let Some(detail) = live_context_detail {
        context_budget["liveContext"] = detail;
    }
    ComputedAgentContextBudget {
        context_budget,
        window_tokens,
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
    let include_board = q.include_board.unwrap_or(true);
    let include_scope = q.include_scope.unwrap_or(true);
    if q.since_version == Some(tasks_version) && tickets_offset == 0 {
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
        let pid_opt = if proj_id.is_empty() {
            None
        } else {
            Some(proj_id)
        };
        let unified = if include_tickets || include_board || include_scope {
            Some(rt.unified_state_snapshot_opts(&key, pid_opt, include_tickets))
        } else {
            None
        };
        let (sliced_tasks, completed_total, has_more_completed) =
            rt.list_tasks_for_agent_sliced(Some(&key), false, completed_limit, None);
        let tasks: Vec<Value> = sliced_tasks
            .into_iter()
            .map(compact_projected_task)
            .collect();
        let approvals: Vec<Value> = rt
            .list_pending_approvals_for_agent(Some(&key))
            .into_iter()
            .map(compact_projected_task)
            .collect();
        let perm_view = rt.resolve_effective_permission_view(EffectivePermissionInput {
            agent_key: Some(&key),
            project_id: None,
            workspace_cwd_override: None,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            approved_extra_paths: &[],
        });
        let (tickets_out, total_tickets, closed_total, tickets_has_more): (
            Vec<Value>,
            usize,
            usize,
            bool,
        ) = if include_tickets {
            let all_tickets = unified
                .as_ref()
                .and_then(|u| u.get("tickets"))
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
            let own_latest = select_latest_own_task_for_context(&rt, &key, None);
            compute_agent_context_budget(&rt, &key, own_latest.as_ref(), false, None, false, None)
                .context_budget
        };

        json!({
            "ok": true,
            "unchanged": false,
            "agentKey": key,
            "board": if include_board {
                unified
                    .as_ref()
                    .and_then(|u| u.get("board"))
                    .cloned()
                    .unwrap_or_else(|| json!({}))
            } else {
                json!({})
            },
            "tickets": tickets_out,
            "ticketsTotal": total_tickets,
            "closedTicketsTotal": closed_total,
            "ticketsOffset": tickets_offset,
            "ticketsHasMore": tickets_has_more,
            "scope": if include_scope {
                unified
                    .as_ref()
                    .and_then(|u| u.get("scope"))
                    .cloned()
                    .unwrap_or_else(|| json!({}))
            } else {
                json!({})
            },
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
    let tasks = st.runtime.list_tasks_for_agent(Some(&key));
    let latest = if let Some(tid) = q.task_id.as_deref().filter(|s| !s.trim().is_empty()) {
        st.runtime.get_task(tid).filter(|task| is_task_owned_by(task, &key))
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
        .replay_debug_trace_tail(&key, 120, 4 * 1024 * 1024);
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
    let live_messages = latest
        .as_ref()
        .and_then(|t| st.runtime.inspect_live_turn_messages(&t.snapshot.task_id));
    let computed = compute_agent_context_budget(
        &st.runtime,
        &key,
        latest.as_ref(),
        q.req_index.is_some(),
        requested_usage,
        true,
        live_messages.as_deref(),
    );
    let live_context_value = live_messages
        .as_deref()
        .map(build_live_context_detail)
        .map(|(_, detail)| detail);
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

    let persona_prompt = st
        .runtime
        .build_explicit_persona_and_user_prompt(computed.proj.role)
        .unwrap_or_default();
    let memory_prompt = st.runtime.build_scoped_core_memory_prompt(
        computed.proj.role,
        latest.as_ref().and_then(|t| t.snapshot.project_id.as_deref()),
    );
    let directive_text = latest
        .as_ref()
        .map(|t| t.snapshot.directive.clone())
        .unwrap_or_default();
    let directive_title = latest
        .as_ref()
        .map(|t| t.snapshot.title.clone())
        .unwrap_or_else(|| "空闲".into());
    let active_ckpt_id = latest
        .as_ref()
        .and_then(|t| t.snapshot.active_checkpoint_id.clone());
    let active_ckpt_compaction_status = latest
        .as_ref()
        .and_then(|t| t.active_checkpoint_compaction_status);
    let abandoned_block = ha_operators::context_op::render_abandoned_branches_for_active(
        &ckpts,
        active_ckpt_id.as_deref(),
    );
    let pointer_content = {
        let mut parts = Vec::new();
        if let Some(ref cid) = active_ckpt_id {
            if let Some(cur) = ckpts.iter().rev().find(|c| c.checkpoint_id == *cid) {
                parts.push(format!(
                    "<checkpoint-pointer active=\"{cid}\">\n{}\n</checkpoint-pointer>",
                    cur.detail
                ));
            } else {
                parts.push(format!("<checkpoint-pointer active=\"{cid}\" />"));
            }
        }
        if let Some(ab) = abandoned_block {
            parts.push(ab);
        }
        parts.join("\n")
    };
    let task_layers = json!([
        { "order": 1, "layer": "系统骨架提示词", "role": "system", "bytes": system_prompt.len(), "summary": "HumanAgent Rust Skeleton+Operators+Config", "content": system_prompt },
        { "order": 2, "layer": "角色提示词与规则", "role": "system", "bytes": role_prompt.len(), "summary": format!("agent={key}"), "content": role_prompt },
        { "order": 3, "layer": "工具与能力清单", "role": "tools", "bytes": tools_tokens * 4, "summary": format!("{} tools", tools.len()), "content": tools.iter().filter_map(|t| t["name"].as_str()).collect::<Vec<_>>().join(", ") },
        { "order": 4, "layer": "Persona (SOUL/USER)", "role": "persona", "bytes": persona_prompt.len(), "summary": if persona_prompt.is_empty() { "未加载" } else { "USER.md + user-preferences.md (index)" }, "content": persona_prompt },
        { "order": 5, "layer": "Directive (当前任务指令)", "role": "directive", "bytes": directive_text.len(), "summary": directive_title, "content": directive_text },
        { "order": 6, "layer": "Memory (核心记忆)", "role": "memory", "bytes": memory_prompt.len(), "summary": if memory_prompt.is_empty() { "未加载" } else { "memory.md + global/project index" }, "content": memory_prompt },
        { "order": 7, "layer": "Checkpoints (append-only)", "role": "checkpoints", "bytes": history.len(), "summary": format!("{ckpt_count} checkpoints"), "content": history },
        { "order": 8, "layer": "Active (当前活动轮次)", "role": "live", "bytes": 0, "summary": directive_title, "content": latest.as_ref().map(|t| format!("task={}", t.snapshot.task_id)).unwrap_or_default() },
        { "order": 9, "layer": "CheckpointPointer (尾部指针)", "role": "pointer", "bytes": pointer_content.len(), "summary": active_ckpt_id.clone().unwrap_or_else(|| "无活跃交接".into()), "content": pointer_content },
    ]);
    let abandoned_branches = latest
        .as_ref()
        .map(|t| {
            ha_operators::checkpoint_tree_op::project_abandoned_branches_json(
                &t.snapshot.checkpoints,
            )
        })
        .unwrap_or_default();
    Json(json!({
        "agentKey": key,
        "activeCheckpointCompactionStatus": active_ckpt_compaction_status,
        "totalRequests": total_requests,
        "activeIndex": active_idx_opt,
        "requestIndex": request_index,
        "activeRequest": active_request,
        "prevRequest": prev_request,
        "requests": recent_reqs,
        "taskLayers": task_layers,
        "liveContext": live_context_value,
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
            "failedAttempts": abandoned_branches.clone(),
            "abandonedBranches": abandoned_branches,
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
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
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
    #[serde(rename = "includeTasks")]
    include_tasks: Option<bool>,
}

fn serialize_chat_entry_preserving_content(entry: &ha_types::JournalEntry) -> Value {
    let original_content = entry
        .data
        .get("content")
        .and_then(Value::as_str)
        .map(|s| truncate_chars(s, 200_000));
    let original_images = entry.data.get("images").cloned();
    let original_presentations = entry.data.get("presentations").cloned();
    let mut val = truncate_json_strings(&json!(entry), 4_000);
    if let Some(data_obj) = val.get_mut("data").and_then(Value::as_object_mut) {
        if let Some(content) = original_content {
            data_obj.insert("content".into(), Value::String(content));
        }
        if let Some(images) = original_images {
            data_obj.insert("images".into(), images);
        }
        if let Some(presentations) = original_presentations {
            data_obj.insert("presentations".into(), presentations);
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
        let eff_agent_key = q
            .agent_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY)
            .to_string();
        let resolved_session_id =
            rt.resolve_effective_session_id(&eff_agent_key, q.session_id.as_deref());
        let is_main_session = ha_types::is_main_session_id(&resolved_session_id);
        let folded = rt.load_folded_chat_snapshot_for_session(
            Some(&eff_agent_key),
            Some(&resolved_session_id),
        );
        let raw_msgs = &folded.tail_entries;
        let limit = q.limit.unwrap_or(60).clamp(1, 200);
        let active_only = q.active_tasks_only.unwrap_or(false);
        let latest_seq = folded.latest_seq;
        let first_seq = folded.first_seq;
        let latest_rollback_seq = folded.latest_rollback_seq;
        let can_incremental = q.before_seq.is_none()
            && q.since_seq
                .map(|since| {
                    since > 0
                        && latest_rollback_seq <= since
                        && latest_seq >= since
                        && (raw_msgs.is_empty() || first_seq <= since + 1)
                })
                .unwrap_or(false);
        let should_include_tasks = q.include_tasks.unwrap_or(!can_incremental);
        let mut raw_tasks = if q.before_seq.is_some() || !should_include_tasks {
            Vec::new()
        } else if active_only {
            rt.list_tasks_for_agent_sliced(Some(&eff_agent_key), true, Some(0), None)
                .0
        } else {
            rt.list_tasks_for_agent_sliced(Some(&eff_agent_key), false, q.task_limit, None)
                .0
        };
        let timeline_cutoff_ts = folded.timeline_cutoff_ts.clone();
        if !raw_tasks.is_empty() {
            let _timeline_cutoff = rt.retain_tasks_for_chat_timeline_in_session(
                Some(&eff_agent_key),
                Some(&resolved_session_id),
                &mut raw_tasks,
            );
        }
        if active_only {
            raw_tasks.retain(|pt| task_matches_status_group(&pt.snapshot, Some("active")));
        }
        if let Some(lim) = q.task_limit {
            raw_tasks.truncate(lim);
        }
        let context_budget = if q.before_seq.is_none() {
            let own_latest = select_latest_own_task_for_context(&rt, &eff_agent_key, Some(&resolved_session_id));
            Some(compute_agent_context_budget(
                &rt,
                &eff_agent_key,
                own_latest.as_ref(),
                false,
                None,
                false,
                None,
            ))
        } else {
            None
        };
        // Server owns the full session index (including archived rows) so UI never has to keep a stale local merge of archived sessions.
        let sessions_list = rt.list_sessions_json_for_agent(&eff_agent_key, true, Some(20));
        let external_ingress_session_id = rt.resolve_external_ingress_session_id(&eff_agent_key);
        let current_session = sessions_list
            .iter()
            .find(|s| s.get("sessionId").and_then(Value::as_str) == Some(resolved_session_id.as_str()))
            .cloned();
        let session_policy = ha_types::lookup_chat_session_role_policy_by_key(&eff_agent_key);
        let session_policy_json = serde_json::to_value(session_policy).unwrap_or_else(|_| json!({}));
        let etag = format!(
            "\"chat-{eff_agent_key}-{resolved_session_id}-{external_ingress_session_id}-{}-{}-{}-{}-{}-{}-{}-{}-{}-{}-{}-{}\"",
            sessions_list.len(),
            q.before_seq.unwrap_or(0),
            q.since_seq.unwrap_or(0),
            should_include_tasks,
            limit,
            folded.total_effective_len,
            folded.first_seq,
            folded.latest_seq,
            folded.latest_rollback_seq,
            rt.tasks_version(),
            context_budget.as_ref().map(|c| c.used_tokens).unwrap_or(0),
            context_budget
                .as_ref()
                .map(|c| c.window_tokens)
                .unwrap_or_else(|| rt.context_window_tokens())
        );
        if etag_matches(&headers_clone, &etag) {
            return (None, etag);
        }

        let (incremental, messages, has_more_before, oldest_seq): (bool, Vec<Value>, bool, u64) =
            if let Some(before) = q.before_seq {
                let in_window_count = raw_msgs.iter().filter(|m| m.seq < before).count();
                let older_owned = if folded.total_effective_len > raw_msgs.len()
                    && (before <= first_seq || in_window_count < limit)
                {
                    Some(rt.read_chat_history_before_seq_for_session(
                        Some(&eff_agent_key),
                        Some(&resolved_session_id),
                        before,
                    ))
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
            Some((
                incremental,
                latest_seq,
                oldest_seq,
                has_more_before,
                folded.total_effective_len,
                timeline_cutoff_ts,
                messages,
                tasks,
                context_budget.map(|cb| cb.context_budget),
                resolved_session_id,
                external_ingress_session_id,
                is_main_session,
                current_session,
                sessions_list,
                session_policy_json,
            )),
            etag,
        )
    })
    .await;
    let Ok((maybe_payload, etag)) = res else {
        return Json(json!({ "ok": false, "error": "chat history worker failed" })).into_response();
    };
    let Some((
        incremental,
        latest_seq,
        oldest_seq,
        has_more_before,
        total_messages,
        timeline_cutoff_ts,
        messages,
        tasks,
        context_budget,
        resolved_session_id,
        external_ingress_session_id,
        is_main_session,
        current_session,
        sessions_list,
        session_policy_json,
    )) = maybe_payload else {
        return not_modified_with_etag(&etag);
    };
    json_with_etag(
        json!({
            "sessionId": resolved_session_id,
            "externalIngressSessionId": external_ingress_session_id,
            "isMainSession": is_main_session,
            "session": current_session,
            "sessions": sessions_list,
            "sessionPolicy": session_policy_json,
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


#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ChatSessionsSearchQuery {
    q: Option<String>,
    project_id: Option<String>,
    state: Option<String>,
    include_body: Option<bool>,
    limit: Option<usize>,
}

pub async fn get_chat_sessions_search(
    State(st): State<AppState>,
    Query(q): Query<ChatSessionsSearchQuery>,
) -> Response {
    let rt = std::sync::Arc::clone(&st.runtime);
    let res = tokio::task::spawn_blocking(move || {
        rt.search_chat_sessions(
            q.q.as_deref().unwrap_or(""),
            q.project_id.as_deref(),
            q.state.as_deref().unwrap_or("all"),
            q.include_body.unwrap_or(false),
            q.limit.unwrap_or(50),
        )
    })
    .await;
    match res {
        Ok(payload) => Json(payload).into_response(),
        Err(err) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("chat session search worker failed: {err}"),
        ),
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
    super::json_ok_or_bad_request(
        st.runtime
            .steer_task(&id, &body.directive, body.images)
            .await
            .map(|t| json!(t)),
    )
}

fn journal_projection_error(err: KernelError) -> (StatusCode, Json<Value>) {
    error_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string())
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
    session_id: Option<String>,
    task_id: Option<String>,
    provider_id: Option<String>,
    #[serde(default, alias = "modelOverride")]
    model_override: Option<String>,
    mode: Option<String>,
    #[serde(default, alias = "interactiveMode")]
    agent_mode: Option<String>,
    request_id: Option<String>,
    delivery_event_id: Option<String>,
    #[serde(default)]
    images: Vec<ImageAttachment>,
    #[serde(default)]
    selected_mcp_servers: Vec<String>,
    #[serde(default)]
    confirm_transfer_ingress: bool,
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
        return api_error(StatusCode::BAD_REQUEST, "input or images is required");
    }
    let delivery_id = body
        .request_id
        .or(body.delivery_event_id);
    let rt = std::sync::Arc::clone(&st.runtime);
    let agent_key = body.agent_key;
    let session_id = body.session_id;
    let task_id = body.task_id;
    let images = body.images;
    let provider_id = body.provider_id;
    let model_override = body.model_override;
    let mode = body.mode;
    let interactive_mode = match ha_types::InteractiveMode::parse_wire(body.agent_mode.as_deref()) {
        Ok(mode) => mode,
        Err(err) => return api_error(StatusCode::BAD_REQUEST, &err),
    };
    let selected_mcp_servers = body.selected_mcp_servers;
    let confirm_transfer_ingress = body.confirm_transfer_ingress;
    super::json_ok_or_bad_request(
        run_detached_kernel_call(async move {
            let res = rt
                .receive_chat_with_session(ha_runtime::ChatReceiveRequest {
                    text: &text,
                    agent_key: agent_key.as_deref(),
                    session_id: session_id.as_deref(),
                    task_id: task_id.as_deref(),
                    images,
                    provider_id: provider_id.as_deref(),
                    model_override: model_override.as_deref(),
                    mode: mode.as_deref(),
                    interactive_mode,
                    delivery_event_id: delivery_id.as_deref(),
                    selected_mcp_servers,
                    confirm_transfer_ingress,
                })
                .await;
            if res.is_ok() {
                rt.record_successful_request();
            }
            res
        })
        .await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialize_chat_entry_preserves_full_image_data_urls_without_4000_char_truncation() {
        let long_data_url = format!("data:image/jpeg;base64,{}", "A".repeat(12_000));
        let mut data = std::collections::BTreeMap::new();
        data.insert("role".into(), json!("user"));
        data.insert("content".into(), json!("look at screenshot"));
        data.insert(
            "images".into(),
            json!([
                {
                    "id": "img-1",
                    "name": "shot.jpg",
                    "mimeType": "image/jpeg",
                    "dataUrl": long_data_url,
                    "sizeBytes": 9000
                }
            ]),
        );
        let entry = ha_types::JournalEntry {
            seq: 128,
            ts: "2026-12-19T12:06:06.923Z".into(),
            kind: "chat.message".into(),
            data,
        };
        let out = serialize_chat_entry_preserving_content(&entry);
        assert_eq!(
            out["data"]["images"][0]["dataUrl"].as_str(),
            Some(long_data_url.as_str())
        );
        assert_eq!(out["data"]["content"].as_str(), Some("look at screenshot"));
    }

    #[test]
    fn serialize_chat_entry_preserves_large_presentations_without_4000_char_truncation() {
        let large_html = format!("<div>{}</div>", "X".repeat(10_000));
        let mut data = std::collections::BTreeMap::new();
        data.insert("role".into(), json!("assistant"));
        data.insert("content".into(), json!(" "));
        data.insert("hideFallbackContent".into(), json!(true));
        data.insert(
            "presentations".into(),
            json!([
                {
                    "kind": "html",
                    "title": "Large Demo",
                    "html": large_html
                }
            ]),
        );
        let entry = ha_types::JournalEntry {
            seq: 200,
            ts: "2026-12-19T13:00:00.000Z".into(),
            kind: "chat.message".into(),
            data,
        };
        let out = serialize_chat_entry_preserving_content(&entry);
        assert_eq!(
            out["data"]["presentations"][0]["html"].as_str(),
            Some(large_html.as_str())
        );
        assert_eq!(out["data"]["hideFallbackContent"], json!(true));
    }

    #[tokio::test]
    async fn incremental_task_agent_and_chat_queries_return_minimal_deltas() {
        let dir = std::path::Path::new(ha_types::test_tmp_root()).join(format!(
            "ha-server-inc-sync-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = Arc::new(ha_runtime::KernelRuntime::new(cfg, true));
        let created = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Inc sync task".into(),
                    directive: "check incremental endpoints".into(),
                    agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                    ..Default::default()
                },
                false,
                ha_runtime::CreateTrustLevel::External,
            )
            .unwrap();
        let tid = created.snapshot.task_id.clone();
        let st = AppState {
            runtime: Arc::clone(&rt),
            ui_root: None,
            auth: Arc::new(crate::auth::AllowAllPolicy),
            ui_cache: Arc::new(crate::routes::ui::UiStaticCache::default()),
        };

        // 1. get_task: initial compact + no trace returns journalLatestSeq
        let resp1 = get_task(
            State(st.clone()),
            AxumPath(tid.clone()),
            Query(GetTaskQuery {
                journal_limit: Some(40),
                include_trace: Some(false),
                task_compact: Some(true),
                ..Default::default()
            }),
        )
        .await;
        let b1 = axum::body::to_bytes(resp1.into_body(), 1024 * 1024).await.unwrap();
        let v1: Value = serde_json::from_slice(&b1).unwrap();
        assert_eq!(v1["trace"], json!([]));
        assert!(v1["task"].get("checkpoint").is_none());
        let latest_jseq = v1["journalLatestSeq"].as_u64().unwrap_or(0);
        if latest_jseq > 0 {
            let resp2 = get_task(
                State(st.clone()),
                AxumPath(tid.clone()),
                Query(GetTaskQuery {
                    journal_since_seq: Some(latest_jseq),
                    journal_limit: Some(40),
                    include_trace: Some(false),
                    task_compact: Some(true),
                    ..Default::default()
                }),
            )
            .await;
            let b2 = axum::body::to_bytes(resp2.into_body(), 1024 * 1024).await.unwrap();
            let v2: Value = serde_json::from_slice(&b2).unwrap();
            assert_eq!(v2["journalIncremental"], true);
            assert_eq!(v2["journal"], json!([]));
        }

        // 2. get_agent_state: slim omits board/scope and short-circuits on matching sinceVersion
        let Json(ag1) = get_agent_state(
            State(st.clone()),
            AxumPath(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
            Query(AgentStateQuery {
                completed_limit: Some(0),
                include_inbox: Some(false),
                include_tickets: Some(false),
                include_board: Some(false),
                include_scope: Some(false),
                ..Default::default()
            }),
        )
        .await;
        assert_eq!(ag1["board"], json!({}));
        assert_eq!(ag1["scope"], json!({}));
        let tv = ag1["tasksVersion"].as_u64().unwrap();
        let Json(ag2) = get_agent_state(
            State(st.clone()),
            AxumPath(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
            Query(AgentStateQuery {
                completed_limit: Some(0),
                include_inbox: Some(false),
                include_tickets: Some(false),
                include_board: Some(false),
                include_scope: Some(false),
                since_version: Some(tv),
                ..Default::default()
            }),
        )
        .await;
        assert_eq!(ag2["unchanged"], true);

        // 3. get_chat_history: includeTasks=false skips task list payload
        let ch_resp = get_chat_history(
            State(st),
            HeaderMap::new(),
            Query(ChatHistoryQuery {
                agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                session_id: Some("main".into()),
                since_seq: None,
                before_seq: None,
                limit: Some(15),
                active_tasks_only: Some(true),
                task_limit: Some(12),
                include_tasks: Some(false),
            }),
        )
        .await;
        let ch_bytes = axum::body::to_bytes(ch_resp.into_body(), 1024 * 1024).await.unwrap();
        let ch_val: Value = serde_json::from_slice(&ch_bytes).unwrap();
        assert_eq!(ch_val["tasks"], json!([]));

        drop(rt);
        let _ = std::fs::remove_dir_all(&dir);
    }
}



