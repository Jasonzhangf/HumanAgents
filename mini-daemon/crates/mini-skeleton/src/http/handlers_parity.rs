//! Wave 2 parity handlers for remaining non-board/non-ticket routes in `HTTP_ROUTE_MANIFEST`.

use crate::http::handlers_plugins::forward_plugin;
use crate::runtime::MiniRuntime;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

// ---- Release UI Bundle ----

pub async fn daemon_releases_ui_bundle(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(json!({ "ok": true, "uiRoot": rt.resolved_ui_root().map(|p| p.display().to_string()) }))
}

// ---- Patrol ----

pub async fn patrol_receive(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(project_id): AxumPath<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-patrol", "patrol.receive", json!({ "projectId": project_id, "payload": body })).await
}

pub async fn patrol_events(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-patrol", "patrol.status", json!({})).await
}

// ---- Browser ----

pub async fn browser_op(State(rt): State<Arc<MiniRuntime>>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-browser", "browser.op", body).await
}

pub async fn browser_frame(State(rt): State<Arc<MiniRuntime>>, Query(q): Query<BTreeMap<String, String>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-browser", "browser.frame", json!(q)).await
}

pub async fn browser_input(State(rt): State<Arc<MiniRuntime>>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-browser", "browser.input", body).await
}

pub async fn browser_takeover_intent(State(rt): State<Arc<MiniRuntime>>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-browser", "browser.takeover_intent", body).await
}

// ---- ZTerm ----

pub async fn zterm_status(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-zterm", "zterm.status", json!({})).await
}

pub async fn zterm_login(State(rt): State<Arc<MiniRuntime>>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-zterm", "zterm.login", body).await
}

pub async fn zterm_logout(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-zterm", "zterm.logout", json!({})).await
}

pub async fn zterm_exec(State(rt): State<Arc<MiniRuntime>>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-zterm", "zterm.exec", body).await
}

pub async fn zterm_peer_exec(State(rt): State<Arc<MiniRuntime>>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-zterm", "zterm.peer_exec", body).await
}

// ---- MCP ----

pub async fn mcp_server_mutate(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(name): AxumPath<String>,
    body: Option<Json<Value>>,
) -> (StatusCode, Json<Value>) {
    let method = if body.is_some() { "mcp.add" } else { "mcp.remove" };
    let payload = body.map(|b| b.0).unwrap_or_else(|| json!({}));
    forward_plugin(
        &rt,
        "plugin-mcp",
        method,
        json!({
            "name": name,
            "dataRoot": rt.data_root().display().to_string(),
            "config": payload,
        }),
    )
    .await
}

pub async fn mcp_server_probe(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(name): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-mcp", "mcp.probe", json!({ "name": name })).await
}

pub async fn mcp_server_events(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(name): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-mcp", "mcp.events", json!({ "name": name })).await
}

pub async fn mcp_subscriptions(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    let subs = rt.store.load_mcp_subscriptions().unwrap_or_default();
    (StatusCode::OK, Json(json!({ "ok": true, "subscriptions": subs })))
}

pub async fn mcp_webhook(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(sub_id): AxumPath<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-mcp", "mcp.webhook", json!({ "subscriptionId": sub_id, "payload": body })).await
}

pub async fn mcp_external_candidates(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-mcp", "mcp.list", json!({})).await
}

pub async fn mcp_import(State(rt): State<Arc<MiniRuntime>>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-mcp", "mcp.import", body).await
}

// ---- Interactive UI Chat Submit & Agents ----

fn truncate_title(raw: &str, max_chars: usize) -> String {
    let first_line = raw.lines().next().unwrap_or(raw).trim();
    let mut chars = first_line.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else if head.is_empty() {
        "New Task".to_string()
    } else {
        head
    }
}

/// Async UI/CLI `POST /api/chat` handler matching legacy `ha-server`:
/// persists `chat.message` WAL envelope, steers active task when `mode == "steer"`,
/// otherwise enqueues a new `Queued` task and wakes `queue_pump` immediately.
pub fn handle_ui_chat_submit(rt: &Arc<MiniRuntime>, body: &Value) -> (StatusCode, Json<Value>) {
    let text = crate::tools::first_non_empty_str(body, &["input", "text", "message", "prompt"])
        .unwrap_or("")
        .trim()
        .to_string();
    let has_images = body
        .get("images")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    if text.is_empty() && !has_images {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "input or images is required" })),
        );
    }
    let agent_key = body
        .get("agentKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("global:ceo")
        .to_string();
    let session_id = body
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("main")
        .to_string();
    let project_id = body
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            agent_key
                .split(':')
                .next()
                .filter(|p| !p.is_empty() && *p != "global")
                .map(ToOwned::to_owned)
        });
    let scope = mini_config::EventScope::from_project_agent(project_id.as_deref(), Some(&agent_key));
    let explicit_tid = body
        .get("taskId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mode = body.get("mode").and_then(Value::as_str).unwrap_or("");
    let route = crate::task_lifecycle::resolve_interactive_submit_route(
        rt,
        &agent_key,
        &session_id,
        explicit_tid,
        mode,
    );
    if matches!(route, crate::task_lifecycle::InteractiveSubmitRoute::CreateNew) {
        let intake_paused = rt
            .store
            .load_runtime_settings()
            .ok()
            .flatten()
            .and_then(|s| s.get("intakePaused").and_then(Value::as_bool))
            .unwrap_or(false);
        if intake_paused {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "error": "INTAKE_PAUSED",
                    "code": "INTAKE_PAUSED",
                })),
            );
        }
    }

    if let Err(err) = rt
        .store
        .append_chat_message_envelope(&agent_key, &session_id, "user", &text, explicit_tid)
    {
        crate::util::log_warn("ui chat append user envelope", err);
    }
    if let Err(err) = rt.sse.publish(
        "chat.message",
        scope.clone(),
        &json!({
            "agentKey": agent_key,
            "sessionId": session_id,
            "role": "user",
            "content": text,
        }),
    ) {
        crate::util::log_warn("ui chat publish chat.message", err);
    }

    match route {
        crate::task_lifecycle::InteractiveSubmitRoute::SteerActive { task_id } => {
            if let Err(err) =
                rt.send_task_message_inner(&task_id, &text, true, Some("human"), false)
            {
                crate::util::log_warn("ui chat steer active task", err);
            }
            let ver = rt.bump_tasks_version();
            let snap = rt.store.snapshot();
            let all_tasks: Vec<_> = snap.tasks.values().collect();
            let projection = crate::projection::build_ui_projection(&all_tasks, ver);
            let mut payload = json!({
                "taskId": task_id,
                "agentKey": agent_key,
                "tasksVersion": ver,
                "projection": projection,
            });
            let projected_task = snap.tasks.get(&task_id).map(|t| {
                payload["status"] = json!(t.status);
                payload["stage"] = json!(t.stage);
                payload["ownerEpoch"] = json!(t.owner_epoch);
                let proj = crate::projection::project_task_for_ui(t);
                payload["task"] = proj.clone();
                proj
            });
            if let Err(err) = rt.sse.publish("task.updated", scope, &payload) {
                crate::util::log_warn("ui chat steer publish task.updated", err);
            }
            return (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "steered": true,
                    "taskId": task_id,
                    "task": projected_task,
                    "agentKey": agent_key,
                    "sessionId": session_id,
                })),
            );
        }
        crate::task_lifecycle::InteractiveSubmitRoute::SteerAndWake { task_id } => {
            if let Err(err) =
                rt.send_task_message_inner(&task_id, &text, true, Some("human"), false)
            {
                crate::util::log_warn("ui chat steer and wake task", err);
            }
            let projected_task = rt
                .store
                .snapshot()
                .tasks
                .get(&task_id)
                .map(crate::projection::project_task_for_ui);
            return (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "steered": true,
                    "taskId": task_id,
                    "task": projected_task,
                    "agentKey": agent_key,
                    "sessionId": session_id,
                })),
            );
        }
        crate::task_lifecycle::InteractiveSubmitRoute::ApproveWaiting { task_id } => {
            match rt.apply_task_op(
                &task_id,
                "approve",
                &json!({ "decision": "approve", "actor": "human", "note": text }),
            ) {
                Ok(updated) => {
                    return (
                        StatusCode::OK,
                        Json(json!({
                            "ok": true,
                            "resumed": true,
                            "taskId": task_id,
                            "task": crate::projection::project_task_for_ui(&updated),
                            "agentKey": agent_key,
                            "sessionId": session_id,
                        })),
                    );
                }
                Err(err) => {
                    crate::util::log_warn("ui chat resume waiting task failed", err);
                }
            }
        }
        crate::task_lifecycle::InteractiveSubmitRoute::CreateNew => {}
    }

    let title = truncate_title(&text, 60);
    let initial_extra = BTreeMap::from([
        ("sessionId".to_string(), Value::String(session_id.clone())),
        ("agentKey".to_string(), Value::String(agent_key.clone())),
    ]);
    let task = match rt.create_task_with_extra(
        title,
        text,
        project_id,
        Some(agent_key.clone()),
        None,
        initial_extra,
    ) {
        Ok(t) => t,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": err })),
            );
        }
    };
    let ver = rt.bump_tasks_version();
    let snap = rt.store.snapshot();
    let all_tasks: Vec<_> = snap.tasks.values().collect();
    let projection = crate::projection::build_ui_projection(&all_tasks, ver);
    if let Err(err) = rt.sse.publish(
        "task.updated",
        scope,
        &json!({
            "taskId": task.task_id,
            "status": task.status,
            "stage": task.stage,
            "ownerEpoch": task.owner_epoch,
            "tasksVersion": ver,
            "task": crate::projection::project_task_for_ui(&task),
            "projection": projection,
        }),
    ) {
        crate::util::log_warn("ui chat publish task.updated", err);
    }
    rt.queue_notify.notify_one();
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "taskId": task.task_id,
            "task": crate::projection::project_task_for_ui(&task),
            "agentKey": agent_key,
            "sessionId": session_id,
        })),
    )
}

pub async fn agent_state(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(key): AxumPath<String>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    let tasks_version = rt.tasks_version.load(std::sync::atomic::Ordering::SeqCst);
    if q.get("sinceVersion").and_then(|s| s.parse::<u64>().ok()) == Some(tasks_version) {
        return Json(json!({
            "ok": true,
            "unchanged": true,
            "agentKey": key,
            "tasksVersion": tasks_version,
        }));
    }
    let completed_limit = q
        .get("completedLimit")
        .and_then(|s| s.parse::<usize>().ok());
    let tickets_offset = q
        .get("ticketsOffset")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let tickets_limit = q
        .get("ticketsLimit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(50)
        .clamp(1, 200);
    let is_completed = |t: &mini_config::TaskSnapshot| {
        matches!(
            t.status,
            mini_config::TaskStatus::Succeeded
                | mini_config::TaskStatus::Stopped
                | mini_config::TaskStatus::Failed
        )
    };
    let snap = rt.store.snapshot();
    let mut own: Vec<_> = snap
        .tasks
        .values()
        .filter(|t| {
            if crate::projection::is_task_archived(t) {
                return false;
            }
            t.current_owner == key
                || t.extra
                    .get("agentKey")
                    .and_then(Value::as_str)
                    .is_some_and(|k| k == key)
        })
        .cloned()
        .collect();
    own.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    let approvals: Vec<Value> = own
        .iter()
        .filter(|t| t.pending_ask.is_some() || t.pending_approval.is_some())
        .map(|t| {
            json!({
                "taskId": t.task_id,
                "title": t.title,
                "status": t.status,
                "pendingAsk": t.pending_ask,
                "pendingApproval": t.pending_approval,
                "updatedAt": t.updated_at,
            })
        })
        .collect();
    let completed_total = own.iter().filter(|t| is_completed(t)).count();
    let has_more_completed = if let Some(limit) = completed_limit {
        let mut shown_completed = 0usize;
        own.retain(|t| {
            if !is_completed(t) {
                return true;
            }
            if shown_completed < limit {
                shown_completed += 1;
                true
            } else {
                false
            }
        });
        completed_total > limit
    } else {
        false
    };
    let projected: Vec<Value> = own
        .iter()
        .map(crate::projection::project_task_for_ui)
        .collect();
    let include_inbox = q
        .get("includeInbox")
        .map(|s| s != "false" && s != "0")
        .unwrap_or(true);
    let include_tickets = q
        .get("includeTickets")
        .map(|s| s != "false" && s != "0")
        .unwrap_or(true);
    let include_board = q
        .get("includeBoard")
        .map(|s| s != "false" && s != "0")
        .unwrap_or(true);
    let include_scope = q
        .get("includeScope")
        .map(|s| s != "false" && s != "0")
        .unwrap_or(true);
    let inbox_limit = q
        .get("inboxLimit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(50)
        .clamp(1, 200);
    let (context_budget, raw_allowed_paths, tickets_total, closed_tickets_total) =
        super::legacy_compat::agent_state_extra_fields(&rt, &key);
    let allowed_paths = if include_scope { raw_allowed_paths } else { Vec::new() };
    let settings = super::op_kernel_handlers::load_settings_obj(&rt);
    let sandbox_mode = settings
        .get("sandboxMode")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("normal");
    let inbox = if include_inbox {
        let mut items: Vec<_> = rt
            .store
            .load_agent_inbox()
            .unwrap_or_default()
            .into_iter()
            .filter(|m| m.to_agent_key == key)
            .collect();
        let start = items.len().saturating_sub(inbox_limit);
        items.split_off(start)
    } else {
        Vec::new()
    };
    let (tickets_page, tickets_has_more) = if include_tickets {
        let mut matching_tickets: Vec<_> = rt
            .store
            .list_tickets()
            .unwrap_or_default()
            .into_iter()
            .filter(|tk| tk.assignee_agent_key == key || tk.from_agent_key == key)
            .collect();
        matching_tickets.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        let total_matching_tickets = matching_tickets.len();
        let page: Vec<_> = matching_tickets
            .into_iter()
            .skip(tickets_offset)
            .take(tickets_limit)
            .collect();
        let has_more = tickets_offset.saturating_add(page.len()) < total_matching_tickets;
        (page, has_more)
    } else {
        (Vec::new(), false)
    };
    let board_tail = if include_board {
        let board_scope = key
            .split(':')
            .next()
            .filter(|p| !p.is_empty() && *p != "global")
            .map(|p| format!("project:{p}"))
            .unwrap_or_else(|| "global".to_string());
        let mut board_entries = rt.store.read_scoped_board(&board_scope).unwrap_or_default();
        let board_start = board_entries.len().saturating_sub(20);
        board_entries.split_off(board_start)
    } else {
        Vec::new()
    };
    Json(json!({
        "ok": true,
        "unchanged": false,
        "agentKey": key,
        "tasksVersion": tasks_version,
        "activeTasks": projected.len(),
        "tasks": projected,
        "approvals": approvals,
        "completedTotal": completed_total,
        "hasMoreCompleted": has_more_completed,
        "contextBudget": context_budget,
        "allowedPaths": allowed_paths,
        "effectiveAllowedPaths": allowed_paths,
        "sandboxMode": sandbox_mode,
        "ticketsTotal": tickets_total,
        "closedTicketsTotal": closed_tickets_total,
        "ticketsHasMore": tickets_has_more,
        "ticketsOffset": tickets_offset,
        "inbox": inbox,
        "tickets": tickets_page,
        "board": board_tail,
        "chatQueue": rt.scheduler.list_chat_queue(Some(&key)),
    }))
}

pub async fn agent_debug_context(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(key): AxumPath<String>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    Json(crate::interactive_context::build_agent_debug_context_json(
        &rt,
        &key,
        q.get("taskId").map(String::as_str),
    ))
}

pub async fn agent_paths(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(key): AxumPath<String>,
) -> Json<Value> {
    let ws: Vec<_> = rt.store.snapshot().workspaces.values().cloned().collect();
    let allowed = super::op_kernel_handlers::load_agent_allowed_paths(&rt, &key);
    Json(json!({ "ok": true, "agentKey": key, "workspaces": ws, "allowedPaths": allowed }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dag_executor::ProviderMode;
    use crate::runtime::MiniRuntimeConfig;
    use futures_util::StreamExt;

    #[tokio::test]
    async fn ui_chat_submit_agent_state_and_legacy_sse_wire_contract() {
        let root = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "sse-chat-test-{}-{}",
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

        let (st, Json(res)) = handle_ui_chat_submit(
            &rt,
            &json!({
                "agentKey": "proj-u:explicit",
                "sessionId": "main",
                "input": "hello from ui"
            }),
        );
        assert_eq!(st, StatusCode::OK);
        let tid = res["taskId"].as_str().expect("taskId").to_string();
        assert_eq!(res["task"]["status"], "queued");
        assert_eq!(res["task"]["sessionId"], "main");
        let chat = rt
            .store
            .read_chat_history_tail("proj-u:explicit", "main", 10, None, None, 64 * 1024)
            .expect("chat tail");
        assert_eq!(chat.messages.len(), 1);
        assert_eq!(chat.messages[0]["data"]["content"], "hello from ui");

        // `agent_state` returns projected tasks + tasksVersion and honors sinceVersion.
        let Json(state1) = agent_state(
            State(Arc::clone(&rt)),
            AxumPath("proj-u:explicit".to_string()),
            Query(BTreeMap::from([("completedLimit".to_string(), "0".to_string())])),
        )
        .await;
        assert_eq!(state1["unchanged"], false);
        let ver = state1["tasksVersion"].as_u64().expect("tasksVersion");
        assert_eq!(state1["tasks"][0]["taskId"], tid);
        assert_eq!(state1["tasks"][0]["boardLane"], "waiting");

        let Json(state2) = agent_state(
            State(Arc::clone(&rt)),
            AxumPath("proj-u:explicit".to_string()),
            Query(BTreeMap::from([("sinceVersion".to_string(), ver.to_string())])),
        )
        .await;
        assert_eq!(state2["unchanged"], true);

        // Legacy SSE emits clean `event: snapshot` on fresh connect (no replay / no resync)
        // and `event: update` when reconnecting with `sinceSeq=0`.
        let rt_ver = Arc::clone(&rt);
        let fresh_stream = crate::http::sse::build_legacy_sse_stream(
            &rt.sse,
            move || rt_ver.tasks_version.load(std::sync::atomic::Ordering::SeqCst),
            "node-boot-1".to_string(),
            &BTreeMap::new(),
            &axum::http::HeaderMap::new(),
        );
        tokio::pin!(fresh_stream);
        let first = fresh_stream.next().await.expect("first sse").expect("ok");
        let first_dbg = format!("{first:?}");
        assert!(first_dbg.contains("snapshot"), "first={first_dbg}");
        assert!(first_dbg.contains("node-boot-1"), "missing bootId: {first_dbg}");
        assert!(first_dbg.contains("latestSeq"), "missing latestSeq: {first_dbg}");
        assert!(!first_dbg.contains("resync"), "fresh connect must not set resync: {first_dbg}");

        let rt_ver2 = Arc::clone(&rt);
        let replay_stream = crate::http::sse::build_legacy_sse_stream(
            &rt.sse,
            move || rt_ver2.tasks_version.load(std::sync::atomic::Ordering::SeqCst),
            "node-boot-1".to_string(),
            &BTreeMap::from([("sinceSeq".to_string(), "0".to_string())]),
            &axum::http::HeaderMap::new(),
        );
        tokio::pin!(replay_stream);
        let replayed = replay_stream.next().await.expect("replayed sse").expect("ok");
        let replayed_dbg = format!("{replayed:?}");
        assert!(replayed_dbg.contains("update"), "expected update event, got {replayed_dbg}");

        rt.shutdown().await;
        std::fs::remove_dir_all(&root).expect("cleanup");
    }
}
