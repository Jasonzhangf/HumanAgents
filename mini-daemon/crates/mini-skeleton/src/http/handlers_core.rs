//! Core kernel HTTP/SSE handlers backed directly by `rt.store.snapshot()` (single source of truth).

use crate::dag_executor::{execute_tool_primitive, TurnRequest};
use crate::runtime::MiniRuntime;
use crate::tools::build_bug_record;
use crate::turn_loop::MultiTurnRequest;
use crate::util::{now_ms, now_rfc3339};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::Json;
use futures_util::stream::Stream;
use mini_config::{
    TaskEvent, TaskStatus, WorkspaceRecord, CURRENT_POLICY_VERSION, CURRENT_TOOL_SCHEMA_VERSION,
    HTTP_ROUTE_MANIFEST, KERNEL_VERSION, TOOL_SCHEMA_V2_MANIFEST,
};
use mini_store::RuntimeSnapshot;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::time::Duration;

pub async fn health(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    let decl = rt.declarative.status();
    let tasks = rt.store.snapshot().tasks.len();
    let boot_ready = rt.boot_ready.load(Ordering::SeqCst);
    Json(json!({
        "ok": true,
        "engine": "rust",
        "kernel": "mini-daemon",
        "version": KERNEL_VERSION,
        "bootReady": boot_ready,
        "booting": !boot_ready,
        "fullHydrationComplete": rt.full_hydration_complete.load(Ordering::SeqCst),
        "tasks": tasks,
        "nodeId": rt.node_id,
        "role": rt.role,
        "leaseEpoch": 1,
        "activeCeoNodeId": rt.node_id,
        "restartingFreeze": rt.restarting_freeze.load(Ordering::SeqCst),
        "policyVersion": CURRENT_POLICY_VERSION,
        "toolSchemaVersion": CURRENT_TOOL_SCHEMA_VERSION,
        "providerMode": rt.config.provider_mode,
        "uptimeMs": now_ms().saturating_sub(rt.started_at_ms),
        "latestSeq": rt.sse.latest_seq(),
        "declarativeVersion": decl.active_version,
        "declarativeRevision": decl.revision,
        "ota": rt.plugins.upgrade.ota_status(),
    }))
}

pub async fn liveness(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    let tasks_version = rt.tasks_version.load(Ordering::SeqCst);
    let snap = rt.store.snapshot();
    let all_tasks: Vec<_> = snap.tasks.values().collect();
    let projection = crate::projection::build_ui_projection(&all_tasks, tasks_version);
    Json(json!({
        "ok": true,
        "alive": true,
        "bootReady": rt.boot_ready.load(Ordering::SeqCst),
        "booting": !rt.boot_ready.load(Ordering::SeqCst),
        "tasksVersion": tasks_version,
        "projection": projection,
        "tsMs": now_ms(),
    }))
}

pub async fn state_snapshot(
    State(rt): State<Arc<MiniRuntime>>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    let current_ver = rt.tasks_version.load(Ordering::SeqCst);
    let boot_ready = rt.boot_ready.load(Ordering::SeqCst);
    if let Some(since_ver) = q.get("sinceVersion").and_then(|s| s.parse::<u64>().ok()) {
        if since_ver == current_ver {
            return Json(json!({
                "ok": true,
                "unchanged": true,
                "tasksVersion": current_ver,
                "bootReady": boot_ready,
                "booting": !boot_ready,
            }));
        }
    }
    let active_limit = q
        .get("activeLimit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(150)
        .clamp(1, 500);
    Json(crate::projection::build_ui_state_snapshot(&rt, active_limit))
}

pub async fn runtime_status(
    State(rt): State<Arc<MiniRuntime>>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    Json(super::legacy_compat::build_runtime_status_json(&rt, &q))
}

pub async fn sse_events(
    State(rt): State<Arc<MiniRuntime>>,
    headers: HeaderMap,
    Query(params): Query<BTreeMap<String, String>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let boot_id = format!("{}-{}", rt.node_id, rt.started_at_ms);
    let rt_ver = Arc::clone(&rt);
    let body = super::sse::build_legacy_sse_stream(
        &rt.sse,
        move || rt_ver.tasks_version.load(Ordering::SeqCst),
        boot_id,
        &params,
        &headers,
    );
    Sse::new(body).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keepalive"),
    )
}

fn list_snapshot_response<T: serde::Serialize>(
    rt: &MiniRuntime,
    field: &'static str,
    extract: impl FnOnce(&RuntimeSnapshot) -> Vec<T>,
) -> Json<Value> {
    let snap = rt.store.snapshot();
    Json(json!({ "ok": true, field: extract(&snap) }))
}

fn get_snapshot_response<T: serde::Serialize>(
    rt: &MiniRuntime,
    field: &'static str,
    label: &'static str,
    id: &str,
    extract: impl FnOnce(&RuntimeSnapshot) -> Option<T>,
) -> (StatusCode, Json<Value>) {
    let snap = rt.store.snapshot();
    match extract(&snap) {
        Some(item) => (StatusCode::OK, Json(json!({ "ok": true, field: item }))),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("{label} not found: {id}") })),
        ),
    }
}

pub async fn list_tasks(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    let snap = rt.store.snapshot();
    let tasks: Vec<Value> = snap
        .tasks
        .values()
        .filter(|t| !crate::projection::is_phantom_uncreated_task(t))
        .map(crate::projection::project_task_for_ui_merged)
        .collect();
    Json(json!({ "ok": true, "tasks": tasks }))
}

pub async fn create_task(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let title = body.get("title").and_then(Value::as_str).unwrap_or("New Task").to_string();
    let directive = crate::tools::first_non_empty_str(&body, &["directive", "message"]).unwrap_or("").to_string();
    let project_id = body.get("projectId").and_then(Value::as_str).map(ToOwned::to_owned);
    let owner = crate::tools::first_non_empty_str(&body, &["owner", "agentKey"]).map(ToOwned::to_owned);
    let session_id = crate::tools::first_non_empty_str(&body, &["sessionId"]).unwrap_or("main");
    let resolved_owner = owner.clone().unwrap_or_else(|| {
        project_id
            .as_deref()
            .map(|p| format!("{p}:explicit"))
            .unwrap_or_else(|| "global:ceo".to_string())
    });
    if title.starts_with("[monitor:") {
        let existing = rt.store.snapshot().tasks.values().find(|t| {
            !crate::projection::is_task_archived(t)
                && t.title == title
                && t.project_id == project_id
                && t.current_owner == resolved_owner
        }).cloned();
        if let Some(task) = existing {
            return (
                StatusCode::CREATED,
                Json(json!({
                    "ok": true,
                    "task": task,
                    "taskId": task.task_id,
                    "projectId": task.project_id,
                    "agentKey": task.current_owner,
                    "sessionId": session_id,
                    "deduplicated": true,
                })),
            );
        }
    }
    match rt.create_task(title, directive, project_id, owner) {
        Ok(task) => (
            StatusCode::CREATED,
            Json(json!({
                "ok": true,
                "task": task,
                "taskId": task.task_id,
                "projectId": task.project_id,
                "agentKey": task.current_owner,
                "sessionId": session_id,
                "deduplicated": false,
            })),
        ),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))),
    }
}

pub async fn get_task(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<BTreeMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let task = match rt.store.snapshot().tasks.get(&id).cloned() {
        Some(t) => Some(t),
        None => rt
            .store
            .rebuild_task_snapshot_from_journal(&id, crate::projection::fold_legacy_journal_entry)
            .ok()
            .flatten()
            .map(|t| {
                rt.store.merge_cold_tasks_in_memory(vec![t.clone()]);
                t
            }),
    };
    let Some(task) = task else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("task `{id}` not found") })),
        );
    };
    let journal_limit = q
        .get("journalLimit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(40)
        .clamp(1, 200);
    let journal_since = q
        .get("journalSinceSeq")
        .and_then(|s| s.parse::<u64>().ok());
    let (raw_entries, total_bytes, truncated) = rt
        .store
        .read_journal_tail(&id, journal_limit, 512 * 1024)
        .unwrap_or_default();
    let journal_latest_seq = raw_entries.iter().map(|e| e.seq).max().unwrap_or(0);
    let entries: Vec<_> = match journal_since {
        Some(since) => raw_entries.into_iter().filter(|e| e.seq > since).collect(),
        None => raw_entries,
    };
    // Merge projected `ha-ui` fields with raw snapshot fields so unknown `extra` fields
    // (`nestedFuture`, `pendingAsk`, `lastError`, etc.) are never dropped.
    let task_val = crate::projection::project_task_for_ui_merged(&task);
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "task": task_val,
            "journal": entries,
            "journalIncremental": journal_since.is_some(),
            "journalLatestSeq": journal_latest_seq,
            "journalTotalBytes": total_bytes,
            "journalTruncated": truncated,
        })),
    )
}

pub async fn task_steer(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let message = crate::tools::first_non_empty_str(&body, &["message", "directive"]).unwrap_or("").to_string();
    let action = body.get("action").and_then(Value::as_str).unwrap_or("steer").to_string();
    if action == "stop" {
        if let Some(mut task) = rt.store.snapshot().tasks.get(&id).cloned() {
            if let Err(err) =
                mini_operators::try_apply_task_event(&mut task.status, TaskEvent::Stop)
            {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({ "ok": false, "error": format!("FSM_TRANSITION_REJECTED:{id}:Stop:{err}") })),
                );
            }
            let data = BTreeMap::from([("action".to_string(), json!(action)), ("message".to_string(), json!(message))]);
            let entry = match rt.append_task_journal(&id, "task.steer", data) {
                Ok(e) => e,
                Err(e) => {
                    return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e })));
                }
            };
            task.owner_epoch = task.owner_epoch.saturating_add(1);
            task.updated_at = now_rfc3339();
            if let Err(err) = rt.upsert_task(task) {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": err })));
            }
            rt.scheduler.stop(&id, &message);
            return (StatusCode::OK, Json(json!({ "ok": true, "journal": entry })));
        }
    } else {
        rt.scheduler.steer(&id, &message);
    }
    let data = BTreeMap::from([("action".to_string(), json!(action)), ("message".to_string(), json!(message))]);
    match rt.append_task_journal(&id, "task.steer", data) {
        Ok(entry) => (StatusCode::OK, Json(json!({ "ok": true, "journal": entry }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))),
    }
}

pub async fn task_journal(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(200)
        .clamp(1, 1000);
    let (entries, total_bytes, truncated) = rt
        .store
        .read_journal_tail(&id, limit, 512 * 1024)
        .unwrap_or_default();
    Json(json!({
        "ok": true,
        "taskId": id,
        "entries": entries,
        "totalBytes": total_bytes,
        "truncated": truncated,
    }))
}

pub async fn task_kernel_tool(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let tool = crate::tools::first_non_empty_str(&body, &["tool", "name"]).unwrap_or("");
    let args = body.get("args").cloned().unwrap_or_else(|| json!({}));
    let task = match rt.ensure_task_loaded(&id) {
        Ok(Some(t)) => t,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": format!("TASK_NOT_FOUND:{id}") })),
            );
        }
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": err })),
            );
        }
    };
    let (_agent_key, raw_role) = crate::queue_pump::infer_agent_and_role(&task);
    let role = crate::g15_tables::normalize_runtime_role(&raw_role);
    let pinned = rt.declarative.snapshot();
    let role_allowed = pinned
        .bundle
        .role_prompts
        .get(role)
        .map(|s| s.allowed_tools.as_slice())
        .unwrap_or(&[]);
    let allowed = !role_allowed.is_empty() && role_allowed.iter().any(|t| t == tool);
    if !allowed {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "ok": false,
                "error": format!("TOOL_FORBIDDEN_FOR_ROLE:{role}:{tool}"),
            })),
        );
    }
    let ws = body
        .get("workspaceRoot")
        .and_then(Value::as_str)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| rt.data_root().to_path_buf());
    if let Err(err) = rt.store.append_journal_entry(
        &id,
        "tool.call",
        BTreeMap::from([
            ("name".to_string(), json!(tool)),
            ("source".to_string(), json!("http_kernel_tool")),
            ("args".to_string(), args.clone()),
        ]),
    ) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": format!("WAL_APPEND_FAILED:{id}:tool.call:{err}") })),
        );
    }
    let (ok, output) = execute_tool_primitive(tool, &args, &ws, &rt.plugins).await;
    if let Err(err) = rt.store.append_journal_entry(
        &id,
        "tool.result",
        BTreeMap::from([
            ("name".to_string(), json!(tool)),
            ("source".to_string(), json!("http_kernel_tool")),
            ("ok".to_string(), json!(ok)),
            ("output".to_string(), output.clone()),
        ]),
    ) {
        crate::util::log_warn(&format!("append tool.result for {id}"), err);
    }
    let status = if ok {
        StatusCode::OK
    } else if output.get("error").and_then(Value::as_str).is_some_and(|s| s.starts_with("PLUGIN_UNAVAILABLE")) {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::BAD_REQUEST
    };
    (status, Json(json!({ "ok": ok, "taskId": id, "tool": tool, "output": output })))
}

pub async fn post_chat(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let task_id = body
        .get("taskId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("turn-{}", uuid::Uuid::new_v4().simple()));
    let use_multi_turn = body.get("multiTurn").and_then(Value::as_bool).unwrap_or(false)
        || body.get("scriptedSteps").and_then(Value::as_array).is_some_and(|a| !a.is_empty());
    let is_ui_chat = (body.get("input").is_some() || body.get("text").is_some())
        && !use_multi_turn
        && body.get("toolCalls").is_none();
    if is_ui_chat {
        return super::handlers_parity::handle_ui_chat_submit(&rt, &body);
    }
    let message = crate::tools::first_non_empty_str(&body, &["input", "text", "message", "prompt"])
        .unwrap_or("")
        .to_string();
    let role = body.get("role").and_then(Value::as_str).unwrap_or("explicit").to_string();
    let delay_ms = body.get("delayMs").and_then(Value::as_u64);
    let workspace_root = body.get("workspaceRoot").and_then(Value::as_str).map(std::path::PathBuf::from);
    if use_multi_turn {
        let scripted_steps = body
            .get("scriptedSteps")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let req = MultiTurnRequest {
            task_id,
            agent_key: body.get("agentKey").and_then(Value::as_str).unwrap_or("global:ceo").to_string(),
            session_id: body.get("sessionId").and_then(Value::as_str).unwrap_or("main").to_string(),
            role,
            project_id: body.get("projectId").and_then(Value::as_str).map(ToOwned::to_owned),
            message,
            workspace_root,
            max_steps: body.get("maxSteps").and_then(Value::as_u64).unwrap_or(12) as usize,
            delay_ms,
            estimated_context_tokens: body.get("estimatedContextTokens").and_then(Value::as_u64).map(|n| n as usize),
            context_window_tokens: body.get("contextWindowTokens").and_then(Value::as_u64).map(|n| n as usize),
            scripted_steps,
            record_user_chat: true,
        };
        return match rt.run_multi_turn(req).await {
            Ok(outcome) => (StatusCode::OK, Json(json!(outcome))),
            Err(err) => {
                let code = if err.code == "PLUGIN_UNAVAILABLE" { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::BAD_GATEWAY };
                (code, Json(json!({ "ok": false, "error": err.code, "pluginId": err.plugin_id, "message": err.message })))
            }
        };
    }

    let req = TurnRequest {
        task_id,
        message,
        role,
        workspace_root,
        delay_ms,
        tool_calls: body.get("toolCalls").cloned().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default(),
        estimated_context_tokens: body.get("estimatedContextTokens").and_then(Value::as_u64).map(|n| n as usize),
        context_window_tokens: body.get("contextWindowTokens").and_then(Value::as_u64).map(|n| n as usize),
    };
    match rt.run_turn(req).await {
        Ok(outcome) => (StatusCode::OK, Json(json!(outcome))),
        Err(err) => {
            let code = if err.code == "PLUGIN_UNAVAILABLE" { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::BAD_GATEWAY };
            (code, Json(json!({ "ok": false, "error": err.code, "pluginId": err.plugin_id, "message": err.message })))
        }
    }
}

pub async fn chat_history(
    State(rt): State<Arc<MiniRuntime>>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    let agent_key = q
        .get("agentKey")
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("global:ceo");
    let session_id = q
        .get("sessionId")
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("main");
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(60)
        .clamp(1, 200);
    let before_seq = q.get("beforeSeq").and_then(|s| s.parse::<u64>().ok());
    let since_seq = q.get("sinceSeq").and_then(|s| s.parse::<u64>().ok());
    let active_only = q
        .get("activeTasksOnly")
        .map(|s| s == "true" || s == "1")
        .unwrap_or(false);
    let include_tasks = q
        .get("includeTasks")
        .map(|s| s == "true" || s == "1")
        .unwrap_or(before_seq.is_none());
    let task_limit = q
        .get("taskLimit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(12)
        .clamp(1, 100);

    let page = rt
        .store
        .read_chat_history_tail(agent_key, session_id, limit, before_seq, since_seq, 512 * 1024)
        .unwrap_or_default();
    let sessions = rt.store.list_chat_sessions_for_agent(agent_key);
    let current_session = sessions
        .iter()
        .find(|s| s.get("sessionId").and_then(Value::as_str) == Some(session_id))
        .cloned();
    let tasks: Vec<Value> = if include_tasks {
        let mut list: Vec<_> = rt
            .store
            .snapshot()
            .tasks
            .values()
            .filter(|t| {
                if crate::projection::is_task_archived(t) {
                    return false;
                }
                let owner_match = t.current_owner == agent_key
                    || t.extra
                        .get("agentKey")
                        .and_then(Value::as_str)
                        .is_some_and(|k| k == agent_key);
                if !owner_match {
                    return false;
                }
                if active_only {
                    matches!(
                        t.status,
                        TaskStatus::Running | TaskStatus::Queued | TaskStatus::Waiting | TaskStatus::ReadyForReview
                    )
                } else {
                    true
                }
            })
            .cloned()
            .collect();
        list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        list.into_iter()
            .take(task_limit)
            .map(|t| crate::projection::project_task_for_ui(&t))
            .collect()
    } else {
        Vec::new()
    };

    Json(json!({
        "ok": true,
        "agentKey": agent_key,
        "sessionId": session_id,
        "messages": page.messages,
        "sessions": sessions,
        "currentSession": current_session,
        "latestSeq": page.latest_seq,
        "oldestSeq": page.oldest_seq,
        "hasMoreBefore": page.has_more_before,
        "incremental": page.incremental,
        "tasks": tasks,
    }))
}

pub async fn chat_sessions_search(
    State(rt): State<Arc<MiniRuntime>>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    let needle = q.get("q").map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let ledger = rt.store.load_chat_sessions().unwrap_or_default();
    let matches: Vec<_> = ledger
        .sessions
        .values()
        .filter(|s| {
            !s.session_id.trim().starts_with("task-")
                && (needle.is_empty() || s.title.to_ascii_lowercase().contains(&needle))
        })
        .cloned()
        .collect();
    Json(json!({ "ok": true, "query": needle, "sessions": matches }))
}

pub async fn list_workspaces(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(crate::projection::build_workspaces_response(&rt))
}

pub async fn create_workspace(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let Some(project_id) = body.get("projectId").and_then(Value::as_str) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "missing `projectId`" })));
    };
    let ws = WorkspaceRecord {
        project_id: project_id.to_string(),
        name: body.get("name").and_then(Value::as_str).unwrap_or(project_id).to_string(),
        path: body.get("path").and_then(Value::as_str).unwrap_or(".").to_string(),
        created_at: now_rfc3339(),
        extra: BTreeMap::new(),
    };
    match rt.register_workspace(ws) {
        Ok(saved) => (StatusCode::CREATED, Json(json!({ "ok": true, "workspace": saved }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))),
    }
}

pub async fn list_bugs(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    list_snapshot_response(&rt, "bugs", |s| s.bugs.values().cloned().collect())
}

pub async fn create_bug(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let id = body
        .get("bugId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("BUG-{}", uuid::Uuid::new_v4().simple()));
    match rt.append_bug(build_bug_record(id, &body)) {
        Ok(saved) => (StatusCode::CREATED, Json(json!({ "ok": true, "bug": saved }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))),
    }
}

pub async fn list_providers(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    let plugins = rt.plugins.list_plugins_json();
    let cfg = rt.kernel_config.load();
    let (pool_vec, sanitized_pool) = super::legacy_compat::sanitize_provider_pool(&rt);
    Json(json!({
        "ok": true,
        "providerMode": rt.config.provider_mode,
        "pool": pool_vec,
        "providers": pool_vec,
        "providerPool": sanitized_pool,
        "defaultProvider": cfg.default_provider_id,
        "defaultProviderId": cfg.default_provider_id,
        "defaultModel": cfg.default_model_id,
        "defaultModelId": cfg.default_model_id,
        "defaultFallbackProvider": cfg.default_fallback_provider_id,
        "defaultFallbackProviderId": cfg.default_fallback_provider_id,
        "defaultFallbackModel": cfg.default_fallback_model_id,
        "defaultFallbackModelId": cfg.default_fallback_model_id,
        "subagentDefaults": cfg.subagent_defaults,
        "projectOverrides": cfg.project_provider_overrides,
        "plugins": plugins.get("sidecars").cloned().unwrap_or_else(|| json!([])),
    }))
}

pub async fn ui_schema() -> Json<Value> {
    let mut schema = mini_config::build_ha_ui_schema_value();
    if let Some(obj) = schema.as_object_mut() {
        obj.insert("kernel".to_string(), json!("mini-daemon"));
        obj.insert("version".to_string(), json!(KERNEL_VERSION));
        obj.insert(
            "toolSchemaVersion".to_string(),
            json!(CURRENT_TOOL_SCHEMA_VERSION),
        );
        obj.insert(
            "tools".to_string(),
            json!(TOOL_SCHEMA_V2_MANIFEST.iter().map(|t| t.name).collect::<Vec<_>>()),
        );
        obj.insert(
            "routes".to_string(),
            json!(HTTP_ROUTE_MANIFEST.iter().map(|r| json!({ "method": r.method, "path": r.path, "op": r.canonical_op })).collect::<Vec<_>>()),
        );
    }
    Json(schema)
}

pub async fn design_document(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(design_id): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    get_snapshot_response(&rt, "design", "design", &design_id, |s| s.designs.get(&design_id).cloned())
}

pub async fn memory_pending(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(json!({ "ok": true, "items": rt.pending_memories() }))
}

pub async fn approvals_inbox(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(super::legacy_compat::build_approvals_inbox_json(&rt))
}

pub async fn daemon_update_status(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(super::legacy_compat::build_daemon_update_status_json(&rt))
}

pub async fn daemon_update_stage(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let version = body.get("version").and_then(Value::as_str).unwrap_or("0.1.0-staged");
    let deadline_ms = body.get("deadlineMs").and_then(Value::as_u64).unwrap_or_else(|| now_ms() + 60_000);
    match rt.plugins.upgrade.stage_ota_release(version, deadline_ms) {
        Ok(ota) => (StatusCode::OK, Json(json!({ "ok": true, "ota": ota }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))),
    }
}

pub async fn meta_info(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(super::legacy_compat::build_meta_json(&rt))
}

pub async fn nodes_list(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(super::legacy_compat::build_nodes_json(&rt))
}

pub async fn acp_handler(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let is_jsonrpc = body.get("jsonrpc").and_then(Value::as_str) == Some("2.0");
    let rpc_id = body.get("id").cloned().unwrap_or(json!(1));
    let message = body
        .get("params")
        .and_then(|p| crate::tools::first_non_empty_str(p, &["prompt", "message"]))
        .or_else(|| crate::tools::first_non_empty_str(&body, &["prompt", "message"]))
        .unwrap_or("")
        .to_string();
    let req = TurnRequest {
        task_id: format!("acp-{}", uuid::Uuid::new_v4().simple()),
        message,
        role: "explicit".to_string(),
        workspace_root: None,
        delay_ms: body.get("delayMs").and_then(Value::as_u64),
        tool_calls: Vec::new(),
        estimated_context_tokens: None,
        context_window_tokens: None,
    };
    match rt.run_turn(req).await {
        Ok(out) => {
            if is_jsonrpc {
                (StatusCode::OK, Json(json!({ "jsonrpc": "2.0", "id": rpc_id, "result": out })))
            } else {
                (StatusCode::OK, Json(json!(out)))
            }
        }
        Err(err) => {
            if is_jsonrpc {
                (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "jsonrpc": "2.0", "id": rpc_id, "error": { "code": -32000, "message": err.message } })))
            } else {
                (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "ok": false, "error": err.code, "message": err.message })))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dag_executor::ProviderMode;
    use crate::runtime::MiniRuntimeConfig;

    #[tokio::test]
    async fn list_providers_emits_legacy_array_contract_without_raw_api_keys() {
        let root = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "prov-wire-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::write(
            root.join("config.toml"),
            r#"
[provider]
defaultProvider = "rcc-responses"
defaultModel = "auto"

[providers.rcc-responses]
kind = "http"
protocol = "responses"
baseUrl = "http://127.0.0.1:4444"
apiKey = "sk-secret-do-not-leak"
model = "auto"
enabled = true

[projects.proj-x.subagents.worker]
provider = "rcc-responses"
model = "auto"
"#,
        )
        .expect("write config.toml");
        let cfg = MiniRuntimeConfig {
            data_root: root.clone(),
            ui_root: None,
            provider_mode: ProviderMode::FakeEcho,
            plugins_search_dir: None,
            auto_load_plugins: false,
            watch_declarative: false,
            enable_queue_pump: false,
        };
        let rt = MiniRuntime::boot(cfg).await.expect("boot");
        let Json(body) = list_providers(State(Arc::clone(&rt))).await;
        assert_eq!(body["defaultProvider"], "rcc-responses");
        assert_eq!(body["defaultModel"], "auto");
        let pool = body["pool"].as_array().expect("pool must be array");
        assert_eq!(pool.len(), 1);
        assert_eq!(pool[0]["id"], "rcc-responses");
        assert_eq!(pool[0]["hasApiKey"], true);
        assert!(pool[0].get("apiKey").is_none(), "raw apiKey leaked");
        assert_eq!(body["providers"].as_array().expect("providers array").len(), 1);
        assert!(body["projectOverrides"]["proj-x"].is_object());
        rt.shutdown().await;
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[tokio::test]
    async fn get_task_returns_projected_fields_and_journal_tail_incremental() {
        let root = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "get-task-journal-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).expect("mkdir");
        let cfg = MiniRuntimeConfig {
            data_root: root.clone(),
            ui_root: None,
            provider_mode: ProviderMode::FakeEcho,
            plugins_search_dir: None,
            auto_load_plugins: false,
            watch_declarative: false,
            enable_queue_pump: false,
        };
        let rt = MiniRuntime::boot(cfg).await.expect("boot");
        let t = rt
            .create_task("demo".into(), "run".into(), Some("proj-a".into()), Some("proj-a:explicit".into()))
            .expect("create task");
        rt.store
            .append_journal_entry(&t.task_id, "model.text", BTreeMap::from([("text".into(), json!("step 1"))]))
            .expect("j1");
        rt.store
            .append_journal_entry(&t.task_id, "tool.call", BTreeMap::from([("name".into(), json!("read_file"))]))
            .expect("j2");
        let (st, Json(full)) = get_task(State(Arc::clone(&rt)), AxumPath(t.task_id.clone()), Query(BTreeMap::new())).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(full["task"]["boardLane"], "waiting");
        assert_eq!(full["journalIncremental"], false);
        let Json(listed) = list_tasks(State(Arc::clone(&rt))).await;
        let listed_t = listed["tasks"].as_array().expect("tasks array").iter().find(|x| x["taskId"] == t.task_id).expect("task in list");
        assert_eq!(listed_t["semanticStage"], "排队中");
        assert!(listed_t["liveStats"].is_object());
        assert_eq!(crate::projection::canonical_chat_session_id(Some("task-f2a4936b")), "main");
        assert_eq!(crate::projection::canonical_chat_session_id(Some("sess-42")), "sess-42");
        let full_arr = full["journal"].as_array().expect("journal array");
        assert!(full_arr.len() >= 2);
        let latest_seq = full["journalLatestSeq"].as_u64().expect("latest seq");
        let first_seq = full_arr[0]["seq"].as_u64().unwrap_or(0);

        let mut inc_q = BTreeMap::new();
        inc_q.insert("journalSinceSeq".to_string(), first_seq.to_string());
        let (st2, Json(inc)) = get_task(State(Arc::clone(&rt)), AxumPath(t.task_id.clone()), Query(inc_q)).await;
        assert_eq!(st2, StatusCode::OK);
        assert_eq!(inc["journalIncremental"], true);
        assert_eq!(inc["journalLatestSeq"], latest_seq);
        assert!(inc["journal"].as_array().expect("inc").iter().all(|e| e["seq"].as_u64().unwrap_or(0) > first_seq));
        rt.shutdown().await;
        std::fs::remove_dir_all(&root).expect("cleanup");
    }
}
