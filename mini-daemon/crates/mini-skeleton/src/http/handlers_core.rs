//! Core kernel HTTP/SSE handlers backed directly by `rt.store.snapshot()` (single source of truth).

use crate::dag_executor::{execute_tool_primitive, TurnRequest};
use crate::runtime::MiniRuntime;
use crate::tools::build_bug_record;
use crate::turn_loop::MultiTurnRequest;
use crate::util::{now_ms, now_rfc3339};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::Json;
use futures_util::stream::{self, Stream};
use mini_config::{
    SseReplayOutcome, TaskStatus, WorkspaceRecord, CURRENT_POLICY_VERSION,
    CURRENT_TOOL_SCHEMA_VERSION, HTTP_ROUTE_MANIFEST, KERNEL_VERSION, TOOL_SCHEMA_V2_MANIFEST,
};
use mini_store::RuntimeSnapshot;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::time::Duration;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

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
    let include_tasks = q.get("includeTasks").map(|s| s == "true" || s == "1").unwrap_or(false);
    let status_group = q.get("statusGroup").map(String::as_str);
    let limit = q.get("limit").and_then(|s| s.parse::<usize>().ok()).unwrap_or(50);
    let offset = q.get("offset").and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
    let tasks_version = rt.tasks_version.load(Ordering::SeqCst);
    let snap = rt.store.snapshot();
    let all_tasks: Vec<_> = snap.tasks.values().collect();
    let projection = crate::projection::build_ui_projection(&all_tasks, tasks_version);
    let mut payload = json!({
        "ok": true,
        "kernel": "mini-daemon",
        "version": KERNEL_VERSION,
        "tasksVersion": tasks_version,
        "projection": projection,
        "declarative": rt.declarative.status(),
        "bootRecovery": rt.boot_report_snapshot(),
        "ota": rt.plugins.upgrade.ota_status(),
        "latestSeq": rt.sse.latest_seq(),
        "providerMode": rt.config.provider_mode,
        "activeExecutions": rt.scheduler.active_tasks(),
    });
    if include_tasks {
        let filtered: Vec<_> = all_tasks
            .into_iter()
            .filter(|t| match status_group {
                Some("active") => matches!(t.status, TaskStatus::Running | TaskStatus::Queued | TaskStatus::Waiting | TaskStatus::ReadyForReview),
                Some("terminal") | Some("completed") => matches!(t.status, TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed),
                _ => true,
            })
            .collect();
        let total = filtered.len();
        let tasks: Vec<Value> = filtered
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(crate::projection::project_task_for_ui)
            .collect();
        payload["tasksHasMore"] = json!(offset.saturating_add(tasks.len()) < total);
        payload["tasksTotal"] = json!(total);
        payload["tasks"] = json!(tasks);
    }
    Json(payload)
}

pub async fn sse_events(
    State(rt): State<Arc<MiniRuntime>>,
    Query(params): Query<BTreeMap<String, String>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let since_seq = params
        .get("sinceSeq")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);

    let initial_events: Vec<Result<Event, Infallible>> = match rt.sse.replay_since(since_seq) {
        SseReplayOutcome::Replay { frames, .. } => frames
            .into_iter()
            .map(|f| {
                let data = String::from_utf8_lossy(&f.json_bytes).into_owned();
                Ok(Event::default().id(f.seq.to_string()).event(f.kind).data(data))
            })
            .collect(),
        SseReplayOutcome::Gap(gap) => {
            let payload = json!({
                "kind": "resync",
                "requestedSince": gap.requested_since,
                "oldestRetained": gap.oldest_retained,
                "latestSeq": gap.latest_seq,
            });
            vec![Ok(Event::default().event("resync").data(payload.to_string()))]
        }
    };

    let rx = rt.sse.subscribe();
    let live = BroadcastStream::new(rx).filter_map(|item| match item {
        Ok(f) => {
            let data = String::from_utf8_lossy(&f.json_bytes).into_owned();
            Some(Ok(Event::default().id(f.seq.to_string()).event(f.kind).data(data)))
        }
        Err(_) => None,
    });

    Sse::new(stream::iter(initial_events).chain(live)).keep_alive(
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
    list_snapshot_response(&rt, "tasks", |s| s.tasks.values().cloned().collect())
}

pub async fn create_task(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let title = body.get("title").and_then(Value::as_str).unwrap_or("New Task").to_string();
    let directive = body.get("directive").or_else(|| body.get("message")).and_then(Value::as_str).unwrap_or("").to_string();
    let project_id = body.get("projectId").and_then(Value::as_str).map(ToOwned::to_owned);
    let owner = body.get("owner").and_then(Value::as_str).map(ToOwned::to_owned);
    match rt.create_task(title, directive, project_id, owner) {
        Ok(task) => (StatusCode::CREATED, Json(json!({ "ok": true, "task": task }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))),
    }
}

pub async fn get_task(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    if let Some(task) = rt.store.snapshot().tasks.get(&id).cloned() {
        return (StatusCode::OK, Json(json!({ "ok": true, "task": task })));
    }
    // Lazy on-demand read from `journal.jsonl` when cold hydration has not reached this task yet.
    if let Ok(Some(task)) = rt
        .store
        .rebuild_task_snapshot_from_journal(&id, crate::projection::fold_legacy_journal_entry)
    {
        rt.store.merge_cold_tasks_in_memory(vec![task.clone()]);
        return (StatusCode::OK, Json(json!({ "ok": true, "task": task })));
    }
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "ok": false, "error": format!("task `{id}` not found") })),
    )
}

pub async fn task_steer(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let message = body.get("message").or_else(|| body.get("directive")).and_then(Value::as_str).unwrap_or("").to_string();
    let action = body.get("action").and_then(Value::as_str).unwrap_or("steer").to_string();
    if action == "stop" {
        rt.scheduler.stop(&id, &message);
    } else {
        rt.scheduler.steer(&id, &message);
    }
    let data = BTreeMap::from([("action".to_string(), json!(action)), ("message".to_string(), json!(message))]);
    match rt.append_task_journal(&id, "task.steer", data) {
        Ok(entry) => {
            if action == "stop" {
                if let Some(mut task) = rt.store.snapshot().tasks.get(&id).cloned() {
                    task.status = TaskStatus::Stopped;
                    task.owner_epoch = task.owner_epoch.saturating_add(1);
                    task.updated_at = now_rfc3339();
                    if let Err(err) = rt.upsert_task(task) {
                        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": err })));
                    }
                }
            }
            (StatusCode::OK, Json(json!({ "ok": true, "journal": entry })))
        }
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
    let tool = body.get("tool").or_else(|| body.get("name")).and_then(Value::as_str).unwrap_or("");
    let args = body.get("args").cloned().unwrap_or_else(|| json!({}));
    let ws = body
        .get("workspaceRoot")
        .and_then(Value::as_str)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| rt.data_root().to_path_buf());
    let (ok, output) = execute_tool_primitive(tool, &args, &ws, &rt.plugins).await;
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
    let message = body.get("message").or_else(|| body.get("prompt")).and_then(Value::as_str).unwrap_or("").to_string();
    let role = body.get("role").and_then(Value::as_str).unwrap_or("explicit").to_string();
    let delay_ms = body.get("delayMs").and_then(Value::as_u64);
    let workspace_root = body.get("workspaceRoot").and_then(Value::as_str).map(std::path::PathBuf::from);

    // Run real multi-turn engine when `multiTurn: true` or `scriptedSteps` supplied.
    let use_multi_turn = body.get("multiTurn").and_then(Value::as_bool).unwrap_or(false)
        || body.get("scriptedSteps").and_then(Value::as_array).is_some_and(|a| !a.is_empty());
    if use_multi_turn {
        let scripted_steps = body
            .get("scriptedSteps")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let req = MultiTurnRequest {
            task_id,
            agent_key: body.get("agentKey").and_then(Value::as_str).unwrap_or("global:ceo").to_string(),
            role,
            project_id: body.get("projectId").and_then(Value::as_str).map(ToOwned::to_owned),
            message,
            workspace_root,
            max_steps: body.get("maxSteps").and_then(Value::as_u64).unwrap_or(12) as usize,
            delay_ms,
            estimated_context_tokens: body.get("estimatedContextTokens").and_then(Value::as_u64).map(|n| n as usize),
            context_window_tokens: body.get("contextWindowTokens").and_then(Value::as_u64).map(|n| n as usize),
            scripted_steps,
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
    let agent_key = q.get("agentKey").map(String::as_str).unwrap_or("global:ceo");
    let session_id = q.get("sessionId").map(String::as_str).unwrap_or("main");
    let messages = rt
        .store
        .read_chat_history(agent_key, session_id)
        .map(|r| r.records)
        .unwrap_or_default();
    Json(json!({ "ok": true, "agentKey": agent_key, "sessionId": session_id, "messages": messages }))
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
        .filter(|s| needle.is_empty() || s.title.to_ascii_lowercase().contains(&needle))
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
    // Redact raw API keys before returning provider configuration over HTTP.
    let mut sanitized_pool = serde_json::Map::new();
    for (id, entry) in &cfg.provider_pool {
        let has_key = entry.api_key.as_deref().is_some_and(|s| !s.is_empty());
        let mut safe_entry = entry.clone();
        safe_entry.api_key = None;
        if let Ok(mut val) = serde_json::to_value(&safe_entry) {
            if let Some(obj) = val.as_object_mut() {
                obj.insert("apiKeyConfigured".to_string(), json!(has_key));
            }
            sanitized_pool.insert(id.clone(), val);
        }
    }
    Json(json!({
        "ok": true,
        "providerMode": rt.config.provider_mode,
        "defaultProviderId": cfg.default_provider_id,
        "defaultModelId": cfg.default_model_id,
        "defaultFallbackProviderId": cfg.default_fallback_provider_id,
        "defaultFallbackModelId": cfg.default_fallback_model_id,
        "subagentDefaults": cfg.subagent_defaults,
        "providerPool": sanitized_pool,
        "plugins": plugins.get("sidecars").cloned().unwrap_or_else(|| json!([])),
    }))
}

pub async fn providers_health(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(json!({ "ok": true, "providerMode": rt.config.provider_mode, "healthy": true }))
}

pub async fn stats_usage(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(json!({ "ok": true, "taskCount": rt.store.snapshot().tasks.len(), "latestSeq": rt.sse.latest_seq() }))
}

pub async fn system_metrics(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(json!({ "ok": true, "uptimeMs": now_ms().saturating_sub(rt.started_at_ms), "latestSeq": rt.sse.latest_seq(), "bootRecovery": rt.boot_report_snapshot() }))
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
    match rt.plugins.upgrade.load_inbox() {
        Ok(inbox) => Json(json!({ "ok": true, "inbox": inbox })),
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

pub async fn daemon_update_status(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(json!({ "ok": true, "ota": rt.plugins.upgrade.ota_status() }))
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
    Json(json!({ "ok": true, "name": "humanagent-mini", "kernel": "mini-daemon", "version": KERNEL_VERSION, "declarativeRevision": rt.declarative.status().revision }))
}

pub async fn nodes_list() -> Json<Value> {
    Json(json!({ "ok": true, "nodes": [] }))
}

pub async fn cluster_status(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(json!({ "ok": true, "mode": "standalone", "cluster": rt.store.load_cluster_state().unwrap_or_default() }))
}

pub async fn acp_handler(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let is_jsonrpc = body.get("jsonrpc").and_then(Value::as_str) == Some("2.0");
    let rpc_id = body.get("id").cloned().unwrap_or(json!(1));
    let message = body
        .get("params")
        .and_then(|p| p.get("prompt").or_else(|| p.get("message")))
        .or_else(|| body.get("prompt").or_else(|| body.get("message")))
        .and_then(Value::as_str)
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
