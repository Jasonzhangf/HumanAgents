//! Table-driven uniform entity gateway backed by `mini_operators` pure chips:
//! - `POST /api/op/{resource}/{id}` -> all 136 `RESOURCE_OP_DISPATCH_TABLE` entries
//! - `GET /api/query/{resource}/{view}` -> all 40 `RESOURCE_QUERY_DISPATCH_TABLE` entries

use crate::runtime::MiniRuntime;
use crate::tools::{build_bug_record, check_path_safety};
use crate::util::now_rfc3339;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::Json;
use mini_config::{
    BoardEntry, BugEvent, ChatSessionRecord, TaskEvent, TaskStage, TaskStatus, VaultSecretEntry,
};
use mini_operators::{
    op_route_adjudicate_chip, query_route_adjudicate_chip, DispatchRouteRequest,
    DEFAULT_DISPATCH_ADJUDICATE_POLICY,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::time::Duration;

fn normalize_op_key(resource: &str, body: &Value) -> String {
    let raw_op = body.get("op").and_then(Value::as_str).unwrap_or("update").trim();
    if raw_op.contains('.') {
        raw_op.to_string()
    } else {
        format!("{}.{raw_op}", resource.trim().to_ascii_lowercase())
    }
}

pub async fn handle_op(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath((resource, id)): AxumPath<(String, String)>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let op_key = normalize_op_key(&resource, &body);

    // Legacy bug/task convenience aliases accepted alongside canonical 145 ops.
    let canonical_key = match op_key.as_str() {
        "task.enqueue" | "task.start" | "task.wait" | "task.complete" | "task.fail" => {
            "task.resume"
        }
        "bug.start" | "bug.resolve" | "bug.close" => "bug.update",
        _ => op_key.as_str(),
    };

    let actor = body.get("actor").and_then(Value::as_str).unwrap_or("human");
    let channel = body.get("channel").and_then(Value::as_str).unwrap_or("http");
    let project_id = body
        .get("projectId")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let confirmed = body
        .get("confirmed")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let routed = op_route_adjudicate_chip().run(
        &DEFAULT_DISPATCH_ADJUDICATE_POLICY,
        DispatchRouteRequest {
            key: canonical_key,
            actor,
            project_id,
            channel,
            is_external: false,
            human_confirmed: confirmed,
        },
    );
    let outcome = match routed {
        Ok(o) => o,
        Err(err) if err.contains("GATE_REQUIRES_HUMAN") || err.contains("PERMISSION") => {
            return (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": err })));
        }
        Err(err) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err, "op": op_key })));
        }
    };

    // Plugin-plane forwarding (`plugin-patrol`, `plugin-qqbot`, `plugin-http-llm`, `plugin-zterm`).
    if outcome.handler_plane.starts_with("plugin-") {
        let method = super::op_query_helpers::resolve_plugin_op_method(outcome.key);
        let mut params = body.clone();
        if let Some(obj) = params.as_object_mut() {
            obj.insert("id".to_string(), json!(id));
        }
        return match rt
            .plugins
            .call_rpc(outcome.handler_plane, method, params, Duration::from_secs(20))
            .await
        {
            Ok(val) => (StatusCode::OK, Json(json!({ "ok": true, "op": op_key, "result": val }))),
            Err(err) if err.starts_with("PLUGIN_UNAVAILABLE:") => (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "ok": false, "error": "PLUGIN_UNAVAILABLE", "pluginId": outcome.handler_plane })),
            ),
            Err(err) => (StatusCode::BAD_GATEWAY, Json(json!({ "ok": false, "error": err }))),
        };
    }

    match dispatch_kernel_op(&rt, outcome.resource_or_object, &op_key, &id, &body).await {
        Ok(val) => (StatusCode::OK, Json(val)),
        Err((status, msg)) => (status, Json(json!({ "ok": false, "error": msg, "op": op_key }))),
    }
}

async fn dispatch_kernel_op(
    rt: &MiniRuntime,
    resource: &str,
    op_key: &str,
    id: &str,
    body: &Value,
) -> Result<Value, (StatusCode, String)> {
    let ts = now_rfc3339();
    match resource {
        "task" => {
            if op_key == "task.inspect_stall" {
                return Ok(rt.scheduler.inspect_stall(id));
            }
            let existing = rt
                .ensure_task_loaded(id)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("task not found: {id}")))?;
            // Wire `ReviewGateChip` for engineering delivery acceptance (`task.close`/`task.audit`/`task.batch_review`).
            if matches!(op_key, "task.close" | "task.audit" | "task.batch_review")
                && body.get("requireReview").and_then(Value::as_bool).unwrap_or(false)
            {
                let has_receipt = !existing.review_receipts.is_empty();
                let passed = existing
                    .review_receipts
                    .last()
                    .is_some_and(|r| r.verdict.eq_ignore_ascii_case("pass") || r.verdict.eq_ignore_ascii_case("approved"));
                let gate = mini_operators::adjudicate_engineering_delivery_acceptance(
                    &mini_operators::DEFAULT_REVIEW_GATE_POLICY,
                    mini_operators::ReviewGateRequest {
                        turn_ended: true,
                        has_review_receipt: has_receipt,
                        receipt_verdict_passed: passed,
                        current_delivery_version: body.get("deliveryVersion").and_then(Value::as_u64).unwrap_or(1),
                        reviewed_delivery_version: existing
                            .review_receipts
                            .last()
                            .and_then(|r| r.reviewed_delivery_version)
                            .unwrap_or(1),
                        has_open_blockers: body.get("hasOpenBlockers").and_then(Value::as_bool).unwrap_or(false),
                    },
                )
                .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
                if !gate.accepted {
                    return Err((
                        StatusCode::CONFLICT,
                        format!("DELIVERY_ACCEPTANCE_REJECTED:{:?}", gate.verdict),
                    ));
                }
            }
            let sub = op_key.split('.').nth(1).unwrap_or("");
            let updated = rt
                .apply_task_op(id, sub, body)
                .map_err(|e| (StatusCode::CONFLICT, e))?;
            Ok(json!({ "ok": true, "op": op_key, "entity": updated }))
        }
        "bug" => {
            if op_key == "bug.dispatch_ticket" {
                return crate::board_ticket::dispatch_bug_to_ticket(rt, id, body)
                    .map_err(|e| (StatusCode::BAD_REQUEST, e));
            }
            if op_key == "bug.dispatch_batch" {
                return super::op_kernel_handlers::handle_misc_kernel_op(rt, op_key, id, body, &ts);
            }
            let mut bug = rt
                .store
                .snapshot()
                .bugs
                .get(id)
                .cloned()
                .unwrap_or_else(|| build_bug_record(id.to_string(), body));
            let bug_event = mini_operators::resolve_bug_event(op_key).or_else(|| {
                body.get("status")
                    .and_then(Value::as_str)
                    .and_then(mini_operators::resolve_bug_event)
            });
            if let Some(ev) = bug_event {
                mini_operators::try_apply_bug_event(&mut bug.status, ev)
                    .map_err(|e| (StatusCode::CONFLICT, e.to_string()))?;
                if ev == BugEvent::Reopen {
                    bug.reopen_count = bug.reopen_count.saturating_add(1);
                }
            }
            if let Some(res) = body.get("resolution").and_then(Value::as_str) {
                bug.resolution = Some(res.to_string());
            }
            bug.updated_at = ts;
            let saved = rt.append_bug(bug).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            Ok(json!({ "ok": true, "op": op_key, "entity": saved }))
        }
        "design" => super::op_kernel_handlers::handle_design_op(rt, op_key, id, body, &ts),
        "memory" | "memory_conflict" => {
            if matches!(op_key, "memory.revise" | "memory_conflict.resolve") {
                return super::op_kernel_handlers::handle_misc_kernel_op(rt, op_key, id, body, &ts);
            }
            if let Some(mut mem) = rt.store.snapshot().memory.get(id).cloned() {
                if let Some(ev) = mini_operators::resolve_memory_event(op_key) {
                    mini_operators::try_apply_memory_event(&mut mem.status, ev)
                        .map_err(|e| (StatusCode::CONFLICT, e.to_string()))?;
                }
                mem.updated_at = ts;
                let saved = rt.append_memory(mem).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
                Ok(json!({ "ok": true, "op": op_key, "entity": saved }))
            } else {
                Err((StatusCode::NOT_FOUND, format!("MEMORY_NOT_FOUND:{id}")))
            }
        }
        "agent" => {
            if matches!(op_key, "agent.add_path" | "agent.remove_path") {
                return super::op_kernel_handlers::handle_agent_path_op(rt, op_key, id, body);
            }
            handle_agent_op(rt, op_key, id, body, &ts)
        }
        "chat_queue" => handle_chat_queue_op(rt, op_key, id, body),
        "vault" => handle_vault_op(rt, op_key, id, body, &ts),
        "ticket" => {
            crate::board_ticket::apply_ticket_op(rt, id, op_key, body)
                .map_err(|e| (StatusCode::BAD_REQUEST, e))
        }
        "provider" => super::provider_toml::handle_provider_kernel_op(rt, op_key, id, body),
        "config" => {
            if op_key == "config.set_playground" {
                let dir = body
                    .get("playgroundDir")
                    .or_else(|| body.get("path"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                return super::provider_toml::set_playground_dir(rt, dir);
            }
            Err((StatusCode::NOT_IMPLEMENTED, format!("KERNEL_OP_NOT_IMPLEMENTED:{op_key}")))
        }
        "node" => super::op_kernel_handlers::handle_node_op(rt, op_key, id, body, &ts),
        "storage" => super::op_kernel_handlers::handle_storage_op(rt, op_key, id, body).await,
        "workspace" | "project" => {
            if op_key == "project.pause" {
                let paused = body.get("paused").and_then(Value::as_bool).unwrap_or(false);
                return Ok(if paused {
                    rt.pause_project(id)
                } else {
                    rt.resume_project(id)
                });
            }
            if op_key == "project.swarm_post" {
                let raw_scope = body.get("scope").and_then(Value::as_str).unwrap_or("project");
                let entry = BoardEntry {
                    entry_id: body.get("entryId").and_then(Value::as_str).unwrap_or("").to_string(),
                    root_task_id: body.get("rootTaskId").and_then(Value::as_str).unwrap_or(id).to_string(),
                    from_task_id: body.get("fromTaskId").and_then(Value::as_str).map(ToOwned::to_owned),
                    author_agent_key: body.get("author").or_else(|| body.get("actor")).and_then(Value::as_str).unwrap_or("human").to_string(),
                    kind: body.get("kind").and_then(Value::as_str).unwrap_or("post").to_string(),
                    body: body.get("body").or_else(|| body.get("message")).and_then(Value::as_str).unwrap_or("").to_string(),
                    created_at: ts,
                    ..BoardEntry::default()
                };
                let (saved, woken) = crate::board_ticket::post_scoped_board_message(rt, raw_scope, id, entry)
                    .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
                return Ok(json!({ "ok": true, "op": op_key, "entry": saved, "woken": woken }));
            }
            super::op_kernel_handlers::handle_workspace_project_op(rt, op_key, id, body, &ts)
        }
        "daemon" => {
            let releases = rt.data_root().join("releases");
            match op_key {
                "daemon.rollback" => {
                    let rolled = mini_rollback::flip_to_lkg(&releases)
                        .map_err(|e| (StatusCode::CONFLICT, e))?;
                    Ok(json!({ "ok": true, "rolledBackTo": rolled }))
                }
                "daemon.lkg_promote" => {
                    let promoted = mini_rollback::confirm_pending(&releases)
                        .map_err(|e| (StatusCode::CONFLICT, e))?;
                    Ok(json!({ "ok": true, "promoted": promoted }))
                }
                "daemon.permission_activate"
                | "daemon.permissions_complete"
                | "daemon.apply_update_restart"
                | "daemon.restart" => {
                    super::op_kernel_handlers::handle_misc_kernel_op(rt, op_key, id, body, &ts)
                }
                _ => Err((StatusCode::NOT_IMPLEMENTED, format!("KERNEL_OP_NOT_IMPLEMENTED:{op_key}"))),
            }
        }
        "runtime" => {
            if let Some(handled) = super::op_kernel_handlers::handle_runtime_settings_op(rt, op_key, body)? {
                return Ok(handled);
            }
            if op_key == "runtime.stop_all" {
                let reason = body
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("global-emergency-brake");
                return Ok(rt.stop_all_reasoning(reason));
            } else if op_key == "runtime.resume_all" {
                return Ok(rt.resume_all_reasoning());
            } else if op_key == "runtime.resolve_startup_gate" {
                let allow = body
                    .get("allowInference")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                return Ok(rt.resolve_startup_inference_gate(allow));
            } else if op_key == "runtime.stop_agent" {
                let agent_key = body.get("agentKey").and_then(Value::as_str).unwrap_or(id);
                let reason = body
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("agent-cascade-stop");
                return Ok(rt.stop_agent_cascade(agent_key, reason));
            } else if op_key == "runtime.set_self_source_repo" {
                let repo = body.get("repoPath").and_then(Value::as_str).unwrap_or("");
                let actor_role = body.get("actorRole").and_then(Value::as_str).unwrap_or("tech_master");
                let verdict = mini_operators::self_source_tech_master_chip()
                    .run(
                        &mini_operators::DEFAULT_SELF_SOURCE_POLICY,
                        mini_operators::SelfSourceRequest {
                            project_repo_path: repo,
                            actor_role,
                            is_plugin_write: false,
                        },
                    )
                    .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
                return Ok(json!({
                    "ok": verdict.allowed,
                    "op": op_key,
                    "repoPath": repo,
                    "verdict": format!("{:?}", verdict.verdict),
                }));
            } else if op_key == "runtime.save_ui_state" || op_key == "runtime.ui_state" {
                let mut current = rt.store.load_ui_state().unwrap_or_else(|_| json!({}));
                let incoming = body.get("state").cloned().unwrap_or_else(|| body.clone());
                if let (Some(dst), Value::Object(src)) = (current.as_object_mut(), incoming) {
                    for (k, v) in src {
                        if k != "op" {
                            dst.insert(k, v);
                        }
                    }
                } else {
                    current = body.get("state").cloned().unwrap_or_else(|| json!({}));
                }
                rt.store
                    .save_ui_state(&current)
                    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
                return Ok(json!({ "ok": true, "op": op_key, "state": current }));
            } else if op_key == "runtime.reload_settings" {
                if let Ok(cfg) = rt.store.load_kernel_config_toml() {
                    rt.kernel_config.store(Arc::new(cfg));
                }
            }
            Ok(json!({ "ok": true, "op": op_key, "restartingFreeze": rt.restarting_freeze.load(Ordering::SeqCst) }))
        }
        "plugin" => {
            if op_key == "plugin.rollback" {
                rt.plugins.rollback_plugin(id).await.map_err(|e| (StatusCode::CONFLICT, e))
            } else if matches!(op_key, "plugin.promote" | "plugin.set_auto_evolve") {
                super::op_kernel_handlers::handle_misc_kernel_op(rt, op_key, id, body, &ts)
            } else {
                Err((StatusCode::NOT_IMPLEMENTED, format!("KERNEL_OP_NOT_IMPLEMENTED:{op_key}")))
            }
        }
        "system" | "fs" => {
            super::op_kernel_handlers::handle_misc_kernel_op(rt, op_key, id, body, &ts)
        }
        "upgrade" => {
            let approve = op_key == "upgrade.approve";
            let actor = body.get("actor").and_then(Value::as_str).unwrap_or("human");
            let channel = body.get("channel").and_then(Value::as_str).unwrap_or("ui");
            let reason = body.get("reason").and_then(Value::as_str).map(ToOwned::to_owned);
            let entry = rt
                .plugins
                .upgrade
                .decide_request(id, actor, channel, approve, reason)
                .map_err(|e| (StatusCode::FORBIDDEN, e))?;
            Ok(json!({ "ok": true, "entry": entry }))
        }
        "hot_override" => {
            let status = rt.declarative.reload().map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e))?;
            Ok(json!({ "ok": true, "status": status }))
        }
        "approval_inbox" => {
            let target_task = body.get("taskId").and_then(Value::as_str).unwrap_or(id);
            if let Some(existing) = rt.store.snapshot().tasks.get(target_task).cloned() {
                let updated = rt
                    .store
                    .cas_update_task(target_task, existing.owner_epoch, |t| {
                        t.pending_ask = None;
                        t.pending_approval = None;
                        let ev = if matches!(
                            t.status,
                            TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
                        ) {
                            TaskEvent::Reopen
                        } else {
                            TaskEvent::Resume
                        };
                        if let Err(err) = mini_operators::try_apply_task_event(&mut t.status, ev) {
                            crate::util::log_warn("approval_inbox fsm task transition rejected", err);
                        }
                        t.stage = TaskStage::Dispatching;
                    })
                    .map_err(|e| (StatusCode::CONFLICT, e.to_string()))?;
                Ok(json!({ "ok": true, "op": op_key, "task": updated }))
            } else {
                Ok(json!({ "ok": true, "op": op_key, "id": id }))
            }
        }
        _ => Err((
            StatusCode::NOT_IMPLEMENTED,
            format!("KERNEL_OP_NOT_IMPLEMENTED:{op_key}"),
        )),
    }
}

fn handle_agent_op(
    rt: &MiniRuntime,
    op_key: &str,
    id: &str,
    body: &Value,
    ts: &str,
) -> Result<Value, (StatusCode, String)> {
    if op_key == "agent.pause" {
        let paused = body.get("paused").and_then(Value::as_bool).unwrap_or(false);
        return Ok(if paused {
            rt.pause_agent(id)
        } else {
            rt.resume_agent(id)
        });
    }
    if op_key == "agent.add_board" {
        let project_id = body.get("projectId").and_then(Value::as_str).unwrap_or("global");
        let raw_scope = body.get("scope").and_then(Value::as_str).unwrap_or("project");
        let entry = BoardEntry {
            root_task_id: body.get("rootTaskId").and_then(Value::as_str).unwrap_or(project_id).to_string(),
            from_task_id: body.get("fromTaskId").and_then(Value::as_str).map(ToOwned::to_owned),
            author_agent_key: id.to_string(),
            kind: body.get("kind").and_then(Value::as_str).unwrap_or("post").to_string(),
            body: body.get("body").or_else(|| body.get("message")).and_then(Value::as_str).unwrap_or("").to_string(),
            created_at: ts.to_string(),
            ..BoardEntry::default()
        };
        let (saved, woken) = crate::board_ticket::post_scoped_board_message(rt, raw_scope, project_id, entry)
            .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        return Ok(json!({ "ok": true, "op": op_key, "entry": saved, "woken": woken }));
    }
    if op_key == "agent.add_ticket" {
        let tid = body
            .get("ticketId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("TKT-{}", uuid::Uuid::new_v4().simple()));
        let mut tkt_body = body.clone();
        if let Some(obj) = tkt_body.as_object_mut() {
            obj.entry("issuer".to_string()).or_insert_with(|| json!(id));
        }
        return crate::board_ticket::apply_ticket_op(rt, &tid, "ticket.triage", &tkt_body)
            .map_err(|e| (StatusCode::BAD_REQUEST, e));
    }
    let mut ledger = rt.store.load_chat_sessions().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    match op_key {
        "agent.session_create" | "agent.session_fork" => {
            let sid = body
                .get("sessionId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("sess-{}", uuid::Uuid::new_v4().simple()));
            let rec = ChatSessionRecord {
                session_id: sid.clone(),
                agent_key: id.to_string(),
                project_id: body.get("projectId").and_then(Value::as_str).unwrap_or("global").to_string(),
                role: body.get("role").and_then(Value::as_str).unwrap_or("explicit").to_string(),
                is_main: false,
                is_sub_session: op_key == "agent.session_fork",
                title: body.get("title").and_then(Value::as_str).unwrap_or("New Session").to_string(),
                created_at: ts.to_string(),
                updated_at: ts.to_string(),
                last_message_preview: None,
                message_count: 0,
                archived: false,
                extra: BTreeMap::new(),
            };
            ledger.sessions.insert(sid.clone(), rec.clone());
            ledger.last_active_by_agent.insert(id.to_string(), sid);
            rt.store.save_chat_sessions(&ledger).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok(json!({ "ok": true, "session": rec }))
        }
        "agent.session_archive" => {
            let sid = body.get("sessionId").and_then(Value::as_str).unwrap_or(id);
            if let Some(s) = ledger.sessions.get_mut(sid) {
                s.archived = true;
                s.updated_at = ts.to_string();
            }
            rt.store.save_chat_sessions(&ledger).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok(json!({ "ok": true, "sessionId": sid, "archived": true }))
        }
        "agent.session_rename" => {
            let sid = body.get("sessionId").and_then(Value::as_str).unwrap_or(id);
            let title = body.get("title").and_then(Value::as_str).unwrap_or("Renamed");
            if let Some(s) = ledger.sessions.get_mut(sid) {
                s.title = title.to_string();
                s.updated_at = ts.to_string();
            }
            rt.store.save_chat_sessions(&ledger).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok(json!({ "ok": true, "sessionId": sid, "title": title }))
        }
        "agent.session_delete" | "agent.session_remove" => {
            let sid = body.get("sessionId").and_then(Value::as_str).unwrap_or(id);
            ledger.sessions.remove(sid);
            rt.store.save_chat_sessions(&ledger).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok(json!({ "ok": true, "sessionId": sid, "deleted": true }))
        }
        "agent.session_select" => {
            let sid = body
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_string();
            ledger.last_active_by_agent.insert(id.to_string(), sid.clone());
            if let Some(s) = ledger.sessions.get_mut(&sid) {
                s.updated_at = ts.to_string();
            }
            rt.store.save_chat_sessions(&ledger).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok(json!({ "ok": true, "agentKey": id, "activeSessionId": sid }))
        }
        "agent.session_restore" | "agent.session_revive" => {
            let sid = body
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_string();
            if let Some(s) = ledger.sessions.get_mut(&sid) {
                s.archived = false;
                s.updated_at = ts.to_string();
            }
            ledger.last_active_by_agent.insert(id.to_string(), sid.clone());
            rt.store.save_chat_sessions(&ledger).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok(json!({ "ok": true, "agentKey": id, "sessionId": sid, "archived": false }))
        }
        _ => Ok(json!({ "ok": true, "op": op_key, "agentKey": id })),
    }
}

fn handle_chat_queue_op(
    rt: &MiniRuntime,
    op_key: &str,
    id: &str,
    body: &Value,
) -> Result<Value, (StatusCode, String)> {
    match op_key {
        "chat_queue.steer" => {
            let msg = body.get("message").and_then(Value::as_str).unwrap_or("");
            let signaled = rt.scheduler.steer(id, msg);
            Ok(json!({ "ok": true, "signaled": signaled }))
        }
        "chat_queue.edit" => {
            let msg = body.get("message").and_then(Value::as_str).unwrap_or("");
            let item = rt.scheduler.edit_chat_queue_item(id, msg);
            Ok(json!({ "ok": item.is_some(), "item": item }))
        }
        "chat_queue.delete" => Ok(json!({ "ok": rt.scheduler.delete_chat_queue_item(id) })),
        "chat_queue.merge" => Ok(json!({ "ok": true, "item": rt.scheduler.merge_chat_queue(id) })),
        _ => Ok(json!({ "ok": true, "op": op_key, "id": id })),
    }
}

fn handle_vault_op(
    rt: &MiniRuntime,
    op_key: &str,
    id: &str,
    body: &Value,
    ts: &str,
) -> Result<Value, (StatusCode, String)> {
    let mut entries = rt.store.load_vault().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if op_key == "vault.delete" {
        entries.retain(|e| e.device_key != id);
    } else {
        let entry = VaultSecretEntry {
            device_key: id.to_string(),
            label: body.get("label").and_then(Value::as_str).map(ToOwned::to_owned),
            username: body.get("username").and_then(Value::as_str).map(ToOwned::to_owned),
            sudo_password: body.get("sudoPassword").and_then(Value::as_str).map(ToOwned::to_owned),
            ssh_password: body.get("sshPassword").and_then(Value::as_str).map(ToOwned::to_owned),
            storage_secret: body.get("storageSecret").and_then(Value::as_str).map(ToOwned::to_owned),
            env_secrets: BTreeMap::new(),
            updated_at: Some(ts.to_string()),
            extra: BTreeMap::new(),
        };
        entries.retain(|e| e.device_key != id);
        entries.push(entry);
    }
    rt.store.save_vault(&entries).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(json!({ "ok": true, "op": op_key, "deviceKey": id }))
}

pub async fn handle_query(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath((resource, view)): AxumPath<(String, String)>,
    Query(params): Query<BTreeMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let route_key = format!("{}.{}", resource.trim().to_ascii_lowercase(), view.trim().to_ascii_lowercase());

    // Legacy generic list views (`bug.all`, `task.all`, `session.all`, `ticket.all`, `board.all`, etc.)
    let snap = rt.store.snapshot();
    match (resource.as_str(), view.as_str()) {
        ("ticket" | "tickets", "all" | "list") => {
            let items = rt.store.list_tickets().unwrap_or_default();
            return (StatusCode::OK, Json(json!({ "ok": true, "resource": resource, "view": view, "items": items })));
        }
        ("board" | "boards", "all" | "list") => {
            let scope = params.get("projectId").map(String::as_str).unwrap_or("global");
            let items = rt.store.read_scoped_board(scope).unwrap_or_default();
            return (StatusCode::OK, Json(json!({ "ok": true, "resource": resource, "view": view, "items": items })));
        }
        ("task" | "tasks", "all" | "list") => {
            let items: Vec<Value> = snap
                .tasks
                .values()
                .filter(|t| !crate::projection::is_phantom_uncreated_task(t))
                .map(crate::projection::project_task_for_ui_merged)
                .collect();
            return (StatusCode::OK, Json(json!({ "ok": true, "resource": resource, "view": view, "items": items })));
        }
        ("bug" | "bugs", "all" | "list") => {
            return (StatusCode::OK, Json(json!({ "ok": true, "resource": resource, "view": view, "items": snap.bugs.values().collect::<Vec<_>>() })));
        }
        ("session" | "sessions", "all" | "list") => {
            return (StatusCode::OK, Json(json!({ "ok": true, "resource": resource, "view": view, "items": snap.sessions.values().collect::<Vec<_>>() })));
        }
        ("design" | "designs", "all" | "list") => {
            return (StatusCode::OK, Json(json!({ "ok": true, "resource": resource, "view": view, "items": snap.designs.values().collect::<Vec<_>>() })));
        }
        ("memory" | "memories", "all" | "list") => {
            return (StatusCode::OK, Json(json!({ "ok": true, "resource": resource, "view": view, "items": snap.memory.values().collect::<Vec<_>>() })));
        }
        _ => {}
    }

    let routed = query_route_adjudicate_chip().run(
        &DEFAULT_DISPATCH_ADJUDICATE_POLICY,
        DispatchRouteRequest {
            key: &route_key,
            actor: "human",
            project_id: params.get("projectId").map(String::as_str).unwrap_or("default"),
            channel: "http",
            is_external: false,
            human_confirmed: true,
        },
    );
    let outcome = match routed {
        Ok(o) => o,
        Err(err) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err, "route": route_key })));
        }
    };

    // Forward plugin-owned read views to their Sidecar.
    if outcome.handler_plane.starts_with("plugin-") {
        let method = super::op_query_helpers::resolve_plugin_query_method(route_key.as_str());
        return match rt
            .plugins
            .call_rpc(outcome.handler_plane, method, json!(params), Duration::from_secs(10))
            .await
        {
            Ok(val) => (StatusCode::OK, Json(json!({ "ok": true, "route": route_key, "data": val }))),
            Err(err) if err.starts_with("PLUGIN_UNAVAILABLE:") => (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "ok": false, "error": "PLUGIN_UNAVAILABLE", "pluginId": outcome.handler_plane })),
            ),
            Err(err) => (StatusCode::BAD_GATEWAY, Json(json!({ "ok": false, "error": err }))),
        };
    }

    match route_key.as_str() {
        "runtime.ui_state" => {
            return (StatusCode::OK, Json(super::legacy_compat::build_ui_state_query(&rt)));
        }
        "runtime.startup_gate" => {
            return (StatusCode::OK, Json(super::legacy_compat::build_startup_gate_query(&rt)));
        }
        "agent.sessions" => {
            return (
                StatusCode::OK,
                Json(super::legacy_compat::build_agent_sessions_query(
                    &rt,
                    params.get("agentKey").map(String::as_str),
                )),
            );
        }
        "chat.queue" => {
            return (
                StatusCode::OK,
                Json(super::legacy_compat::build_chat_queue_query(
                    &rt,
                    params.get("agentKey").map(String::as_str),
                )),
            );
        }
        _ => {}
    }

    let data: Value = match route_key.as_str() {
        "bedrock.health" | "hot_override.status" | "hot_override.telemetry" | "runtime.bedrock_tunables" => {
            json!({ "declarative": rt.declarative.status(), "tunables": rt.declarative.snapshot().bundle.tunables })
        }
        "cluster.status" => json!(rt.store.load_cluster_state().unwrap_or_default()),
        "connection_route.status" => super::op_query_helpers::query_connection_route_status(&rt),
        "checkpoint.search" => super::op_query_helpers::query_checkpoint_search(&rt, &snap, &params),
        "daemon.permissions" => crate::host_ops::probe_macos_permissions(),
        "daemon.releases" => json!(rt.plugins.upgrade.ota_status()),
        "daemon.snapshots" => super::op_query_helpers::query_daemon_snapshots(&rt),
        "design.list" => json!(snap.designs.values().collect::<Vec<_>>()),
        "memory.stored" | "memory.reconcile" => json!(snap.memory.values().collect::<Vec<_>>()),
        "plugin.list" | "plugin.cordis_graph" => rt.plugins.list_plugins_json(),
        "plugin.rehearsal_receipts" => super::op_query_helpers::query_plugin_rehearsal_receipts(&rt),
        "project.center" | "project.overview" => json!({ "workspaces": snap.workspaces.values().collect::<Vec<_>>() }),
        "task.archived" => super::op_query_helpers::query_archived_tasks(&snap),
        "task.detail" => {
            let id = params.get("id").or_else(|| params.get("taskId")).map(String::as_str).unwrap_or("");
            json!(snap.tasks.get(id))
        }
        "tech_master_evolution.history" => {
            let inbox = rt.plugins.upgrade.load_inbox().unwrap_or_default();
            json!({ "requests": inbox.requests, "updatedAtMs": inbox.updated_at_ms })
        }
        "tech_master_evolution.status" => {
            let inbox = rt.plugins.upgrade.load_inbox().unwrap_or_default();
            json!({
                "requestCount": inbox.requests.len(),
                "updatedAtMs": inbox.updated_at_ms,
                "declarative": rt.declarative.status(),
            })
        }
        "upgrade.inbox_list" => json!(rt.plugins.upgrade.load_inbox().unwrap_or_default()),
        "vault.list" => {
            let redacted: Vec<Value> = rt.store.load_vault().unwrap_or_default().iter().map(crate::host_ops::redact_vault_entry).collect();
            json!(redacted)
        }
        "fs.dirs" => {
            let raw = params.get("path").map(String::as_str).unwrap_or(".");
            let p = PathBuf::from(raw);
            if check_path_safety(&p).is_err() {
                return (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": "HOST_SAFETY_SENSITIVE_CREDENTIAL_PATH" })));
            }
            let dirs: Vec<String> = fs::read_dir(&p)
                .map(|rd| rd.flatten().filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().to_str().map(ToOwned::to_owned)).collect())
                .unwrap_or_default();
            json!({ "path": raw, "dirs": dirs })
        }
        "fs.read" | "fs.raw" => {
            let raw = params.get("path").map(String::as_str).unwrap_or("");
            let p = PathBuf::from(raw);
            if check_path_safety(&p).is_err() {
                return (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": "HOST_SAFETY_SENSITIVE_CREDENTIAL_PATH" })));
            }
            match fs::read_to_string(&p) {
                Ok(text) => json!({ "path": raw, "content": text }),
                Err(e) => return (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": e.to_string() }))),
            }
        }
        _ => {
            return (
                StatusCode::NOT_IMPLEMENTED,
                Json(json!({
                    "ok": false,
                    "error": format!("QUERY_NOT_IMPLEMENTED:{route_key}"),
                    "route": route_key,
                })),
            );
        }
    };

    (
        StatusCode::OK,
        Json(json!({ "ok": true, "route": route_key, "object": outcome.resource_or_object, "data": data })),
    )
}
