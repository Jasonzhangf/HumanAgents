//! Table-driven uniform entity gateway backed by `mini_operators` pure chips:
//! - `POST /api/op/{resource}/{id}` -> all 136 `RESOURCE_OP_DISPATCH_TABLE` entries
//! - `GET /api/query/{resource}/{view}` -> all 40 `RESOURCE_QUERY_DISPATCH_TABLE` entries

use super::op_dispatch_table::{
    canonicalize_op_key, is_agent_path_op, map_op_route_error_status, resolve_agent_op,
    resolve_chat_queue_op, resolve_daemon_kernel_op, resolve_kernel_resource,
    resolve_legacy_list_query, resolve_misc_kernel_op, resolve_plugin_kernel_op,
    resolve_query_route, resolve_runtime_dispatch_op, task_op_requires_review_gate, AgentOp,
    ChatQueueOp, DaemonKernelOp, KernelResource, LegacyListResource, MiscKernelOp, PluginKernelOp,
    QueryRoute, RuntimeDispatchOp,
};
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
    let canonical_key = canonicalize_op_key(op_key.as_str());

    let actor = body.get("actor").and_then(Value::as_str).unwrap_or("human");
    let channel = body.get("channel").and_then(Value::as_str).unwrap_or("http");
    let project_id = body
        .get("projectId")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let confirmed = body
        .get("confirmed")
        .and_then(Value::as_bool)
        .unwrap_or(false);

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
        Err(err) => {
            let status = map_op_route_error_status(&err);
            return (status, Json(json!({ "ok": false, "error": err, "op": op_key })));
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
    match resolve_kernel_resource(resource) {
        Some(KernelResource::Task) => {
            if op_key == "task.inspect_stall" {
                return Ok(rt.scheduler.inspect_stall(id));
            }
            let existing = rt
                .ensure_task_loaded(id)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?
                .ok_or_else(|| (StatusCode::NOT_FOUND, format!("task not found: {id}")))?;
            // Wire `ReviewGateChip` for engineering delivery acceptance (`task.close`/`task.audit`/`task.batch_review`).
            if task_op_requires_review_gate(op_key)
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
        Some(KernelResource::Bug) => {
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
        Some(KernelResource::Design) => super::op_kernel_handlers::handle_design_op(rt, op_key, id, body, &ts),
        Some(KernelResource::Memory) => {
            if matches!(resolve_misc_kernel_op(op_key), Some(MiscKernelOp::MemoryRevise { .. })) {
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
        Some(KernelResource::Agent) => {
            if is_agent_path_op(op_key) {
                return super::op_kernel_handlers::handle_agent_path_op(rt, op_key, id, body);
            }
            handle_agent_op(rt, op_key, id, body, &ts)
        }
        Some(KernelResource::ChatQueue) => handle_chat_queue_op(rt, op_key, id, body),
        Some(KernelResource::Vault) => handle_vault_op(rt, op_key, id, body, &ts),
        Some(KernelResource::Ticket) => {
            crate::board_ticket::apply_ticket_op(rt, id, op_key, body)
                .map_err(|e| (StatusCode::BAD_REQUEST, e))
        }
        Some(KernelResource::Provider) => super::provider_toml::handle_provider_kernel_op(rt, op_key, id, body),
        Some(KernelResource::Config) => {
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
        Some(KernelResource::Node) => super::op_kernel_handlers::handle_node_op(rt, op_key, id, body, &ts),
        Some(KernelResource::Storage) => super::op_kernel_handlers::handle_storage_op(rt, op_key, id, body).await,
        Some(KernelResource::WorkspaceOrProject) => {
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
        Some(KernelResource::Daemon) => {
            let releases = rt.data_root().join("releases");
            match resolve_daemon_kernel_op(op_key) {
                Some(DaemonKernelOp::Rollback) => {
                    let rolled = mini_rollback::flip_to_lkg(&releases)
                        .map_err(|e| (StatusCode::CONFLICT, e))?;
                    Ok(json!({ "ok": true, "rolledBackTo": rolled }))
                }
                Some(DaemonKernelOp::LkgPromote) => {
                    let promoted = mini_rollback::confirm_pending(&releases)
                        .map_err(|e| (StatusCode::CONFLICT, e))?;
                    Ok(json!({ "ok": true, "promoted": promoted }))
                }
                Some(DaemonKernelOp::Misc) => {
                    super::op_kernel_handlers::handle_misc_kernel_op(rt, op_key, id, body, &ts)
                }
                None => Err((StatusCode::NOT_IMPLEMENTED, format!("KERNEL_OP_NOT_IMPLEMENTED:{op_key}"))),
            }
        }
        Some(KernelResource::Runtime) => {
            if let Some(handled) = super::op_kernel_handlers::handle_runtime_settings_op(rt, op_key, body)? {
                return Ok(handled);
            }
            match resolve_runtime_dispatch_op(op_key) {
                Some(RuntimeDispatchOp::StopAll) => {
                    let reason = body
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("global-emergency-brake");
                    return Ok(rt.stop_all_reasoning(reason));
                }
                Some(RuntimeDispatchOp::ResumeAll) => {
                    return Ok(rt.resume_all_reasoning());
                }
                Some(RuntimeDispatchOp::ResolveStartupGate) => {
                    let allow = body
                        .get("allowInference")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    return Ok(rt.resolve_startup_inference_gate(allow));
                }
                Some(RuntimeDispatchOp::StopAgent) => {
                    let agent_key = body.get("agentKey").and_then(Value::as_str).unwrap_or(id);
                    let reason = body
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("agent-cascade-stop");
                    return Ok(rt.stop_agent_cascade(agent_key, reason));
                }
                Some(RuntimeDispatchOp::SetSelfSourceRepo) => {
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
                }
                Some(RuntimeDispatchOp::SaveUiState) => {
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
                }
                Some(RuntimeDispatchOp::ReloadSettings) => {
                    if let Ok(cfg) = rt.store.load_kernel_config_toml() {
                        rt.kernel_config.store(Arc::new(cfg));
                    }
                }
                None => {}
            }
            Ok(json!({ "ok": true, "op": op_key, "restartingFreeze": rt.restarting_freeze.load(Ordering::SeqCst) }))
        }
        Some(KernelResource::Plugin) => match resolve_plugin_kernel_op(op_key) {
            Some(PluginKernelOp::Rollback) => {
                rt.plugins.rollback_plugin(id).await.map_err(|e| (StatusCode::CONFLICT, e))
            }
            Some(PluginKernelOp::Misc) => {
                super::op_kernel_handlers::handle_misc_kernel_op(rt, op_key, id, body, &ts)
            }
            None => Err((StatusCode::NOT_IMPLEMENTED, format!("KERNEL_OP_NOT_IMPLEMENTED:{op_key}"))),
        },
        Some(KernelResource::SystemOrFs) => {
            super::op_kernel_handlers::handle_misc_kernel_op(rt, op_key, id, body, &ts)
        }
        Some(KernelResource::Upgrade) => {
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
        Some(KernelResource::HotOverride) => {
            let status = rt.declarative.reload().map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e))?;
            Ok(json!({ "ok": true, "status": status }))
        }
        Some(KernelResource::ApprovalInbox) => {
            let target_task = body.get("taskId").and_then(Value::as_str).unwrap_or(id);
            if let Some(existing) = rt.store.snapshot().tasks.get(target_task).cloned() {
                let is_terminal = matches!(
                    existing.status,
                    TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
                );
                let (ev, journal_kind) = if is_terminal {
                    (TaskEvent::Reopen, "task.reopened")
                } else {
                    (TaskEvent::Resume, "task.queued")
                };
                let updated = rt
                    .try_transition_task_cas_durable(
                        target_task,
                        existing.owner_epoch,
                        ev,
                        journal_kind,
                        BTreeMap::from([("reason".to_string(), json!("approval_inbox"))]),
                        |t| {
                            t.pending_ask = None;
                            t.pending_approval = None;
                            t.stage = TaskStage::Dispatching;
                        },
                    )
                    .map_err(|e| (StatusCode::CONFLICT, e))?;
                Ok(json!({ "ok": true, "op": op_key, "task": updated }))
            } else {
                Ok(json!({ "ok": true, "op": op_key, "id": id }))
            }
        }
        None => Err((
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
    let Some(agent_op) = resolve_agent_op(op_key) else {
        return Ok(json!({ "ok": true, "op": op_key, "agentKey": id }));
    };
    if agent_op == AgentOp::Pause {
        let paused = body.get("paused").and_then(Value::as_bool).unwrap_or(false);
        return Ok(if paused {
            rt.pause_agent(id)
        } else {
            rt.resume_agent(id)
        });
    }
    if agent_op == AgentOp::AddBoard {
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
    if agent_op == AgentOp::AddTicket {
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
    match agent_op {
        AgentOp::SessionCreate { is_fork } => {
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
                is_sub_session: is_fork,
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
        AgentOp::SessionArchive => {
            let sid = body.get("sessionId").and_then(Value::as_str).unwrap_or(id);
            if let Some(s) = ledger.sessions.get_mut(sid) {
                s.archived = true;
                s.updated_at = ts.to_string();
            }
            rt.store.save_chat_sessions(&ledger).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok(json!({ "ok": true, "sessionId": sid, "archived": true }))
        }
        AgentOp::SessionRename => {
            let sid = body.get("sessionId").and_then(Value::as_str).unwrap_or(id);
            let title = body.get("title").and_then(Value::as_str).unwrap_or("Renamed");
            if let Some(s) = ledger.sessions.get_mut(sid) {
                s.title = title.to_string();
                s.updated_at = ts.to_string();
            }
            rt.store.save_chat_sessions(&ledger).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok(json!({ "ok": true, "sessionId": sid, "title": title }))
        }
        AgentOp::SessionDelete => {
            let sid = body.get("sessionId").and_then(Value::as_str).unwrap_or(id);
            ledger.sessions.remove(sid);
            rt.store.save_chat_sessions(&ledger).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok(json!({ "ok": true, "sessionId": sid, "deleted": true }))
        }
        AgentOp::SessionSelect => {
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
        AgentOp::SessionRestore => {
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
        AgentOp::Pause | AgentOp::AddBoard | AgentOp::AddTicket => {
            Ok(json!({ "ok": true, "op": op_key, "agentKey": id }))
        }
    }
}

fn handle_chat_queue_op(
    rt: &MiniRuntime,
    op_key: &str,
    id: &str,
    body: &Value,
) -> Result<Value, (StatusCode, String)> {
    match resolve_chat_queue_op(op_key) {
        Some(ChatQueueOp::Steer) => {
            let msg = body.get("message").and_then(Value::as_str).unwrap_or("");
            let signaled = rt.scheduler.steer(id, msg);
            Ok(json!({ "ok": true, "signaled": signaled }))
        }
        Some(ChatQueueOp::Edit) => {
            let msg = body.get("message").and_then(Value::as_str).unwrap_or("");
            let item = rt.scheduler.edit_chat_queue_item(id, msg);
            Ok(json!({ "ok": item.is_some(), "item": item }))
        }
        Some(ChatQueueOp::Delete) => Ok(json!({ "ok": rt.scheduler.delete_chat_queue_item(id) })),
        Some(ChatQueueOp::Merge) => Ok(json!({ "ok": true, "item": rt.scheduler.merge_chat_queue(id) })),
        None => Ok(json!({ "ok": true, "op": op_key, "id": id })),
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
    if let Some(kind) = resolve_legacy_list_query(resource.as_str(), view.as_str()) {
        let items: Value = match kind {
            LegacyListResource::Ticket => json!(rt.store.list_tickets().unwrap_or_default()),
            LegacyListResource::Board => {
                let scope = params.get("projectId").map(String::as_str).unwrap_or("global");
                json!(rt.store.read_scoped_board(scope).unwrap_or_default())
            }
            LegacyListResource::Task => {
                let list: Vec<Value> = snap
                    .tasks
                    .values()
                    .filter(|t| !crate::projection::is_phantom_uncreated_task(t))
                    .map(crate::projection::project_task_for_ui_merged)
                    .collect();
                json!(list)
            }
            LegacyListResource::Bug => json!(snap.bugs.values().collect::<Vec<_>>()),
            LegacyListResource::Session => json!(snap.sessions.values().collect::<Vec<_>>()),
            LegacyListResource::Design => json!(snap.designs.values().collect::<Vec<_>>()),
            LegacyListResource::Memory => json!(snap.memory.values().collect::<Vec<_>>()),
        };
        return (
            StatusCode::OK,
            Json(json!({ "ok": true, "resource": resource, "view": view, "items": items })),
        );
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

    let data: Value = match resolve_query_route(route_key.as_str()) {
        Some(QueryRoute::RuntimeUiState) => {
            return (StatusCode::OK, Json(super::legacy_compat::build_ui_state_query(&rt)));
        }
        Some(QueryRoute::RuntimeStartupGate) => {
            return (StatusCode::OK, Json(super::legacy_compat::build_startup_gate_query(&rt)));
        }
        Some(QueryRoute::AgentSessions) => {
            return (
                StatusCode::OK,
                Json(super::legacy_compat::build_agent_sessions_query(
                    &rt,
                    params.get("agentKey").map(String::as_str),
                )),
            );
        }
        Some(QueryRoute::ChatQueue) => {
            return (
                StatusCode::OK,
                Json(super::legacy_compat::build_chat_queue_query(
                    &rt,
                    params.get("agentKey").map(String::as_str),
                )),
            );
        }
        Some(QueryRoute::DeclarativeTunables) => {
            json!({ "declarative": rt.declarative.status(), "tunables": rt.declarative.snapshot().bundle.tunables })
        }
        Some(QueryRoute::ClusterStatus) => json!(rt.store.load_cluster_state().unwrap_or_default()),
        Some(QueryRoute::ConnectionRouteStatus) => super::op_query_helpers::query_connection_route_status(&rt),
        Some(QueryRoute::CheckpointSearch) => super::op_query_helpers::query_checkpoint_search(&rt, &snap, &params),
        Some(QueryRoute::DaemonPermissions) => crate::host_ops::probe_macos_permissions(),
        Some(QueryRoute::DaemonReleases) => json!(rt.plugins.upgrade.ota_status()),
        Some(QueryRoute::DaemonSnapshots) => super::op_query_helpers::query_daemon_snapshots(&rt),
        Some(QueryRoute::DesignList) => json!(snap.designs.values().collect::<Vec<_>>()),
        Some(QueryRoute::MemoryList) => json!(snap.memory.values().collect::<Vec<_>>()),
        Some(QueryRoute::PluginList) => rt.plugins.list_plugins_json(),
        Some(QueryRoute::PluginRehearsalReceipts) => super::op_query_helpers::query_plugin_rehearsal_receipts(&rt),
        Some(QueryRoute::ProjectOverview) => json!({ "workspaces": snap.workspaces.values().collect::<Vec<_>>() }),
        Some(QueryRoute::TaskArchived) => super::op_query_helpers::query_archived_tasks(&snap),
        Some(QueryRoute::TaskDetail) => {
            let id = params.get("id").or_else(|| params.get("taskId")).map(String::as_str).unwrap_or("");
            json!(snap.tasks.get(id))
        }
        Some(QueryRoute::TechMasterHistory) => {
            let inbox = rt.plugins.upgrade.load_inbox().unwrap_or_default();
            json!({ "requests": inbox.requests, "updatedAtMs": inbox.updated_at_ms })
        }
        Some(QueryRoute::TechMasterStatus) => {
            let inbox = rt.plugins.upgrade.load_inbox().unwrap_or_default();
            json!({
                "requestCount": inbox.requests.len(),
                "updatedAtMs": inbox.updated_at_ms,
                "declarative": rt.declarative.status(),
            })
        }
        Some(QueryRoute::UpgradeInboxList) => json!(rt.plugins.upgrade.load_inbox().unwrap_or_default()),
        Some(QueryRoute::VaultList) => {
            let redacted: Vec<Value> = rt.store.load_vault().unwrap_or_default().iter().map(crate::host_ops::redact_vault_entry).collect();
            json!(redacted)
        }
        Some(QueryRoute::FsDirs) => {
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
        Some(QueryRoute::FsRead) => {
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
        None => {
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
