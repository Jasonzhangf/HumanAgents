//! Unified FSM-driven Resource Operation Endpoint: `POST /api/op/{resource}/{id}`.
//!
//! Single HTTP entry point for domain object & control-plane actions (`task`, `ticket`, `bug`,
//! `design`, `memory`, `memory_conflict`, `approval_inbox`, `patrol`, `project`, `agent`,
//! `chat_queue`, `node`, `vault`, `daemon`, `cluster`, `qqbot`, `provider`, `stats`, `runtime`,
//! `config`, `fs`, `zterm`), driven by the static declarative `RESOURCE_OP_ROUTES` table
//! (`@table:routes`) and verified byte-for-byte against `.tables/permissions.md`.

use super::api::compact_projected_task;
use crate::AppState;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ha_runtime::OrchestrationGateway;
use ha_types::{ApprovalChannel, ApprovalOutcome};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

type RouteFuture = Pin<Box<dyn Future<Output = Response> + Send>>;

#[derive(Clone, Copy)]
pub enum ResourceOpExec {
    SyncOk(fn(&AppState, &str, &Value) -> Result<Value, String>),
    SyncCreated(fn(&AppState, &str, &Value) -> Result<Value, String>),
    SyncResp(fn(&AppState, &str, &Value) -> Response),
    Async(fn(AppState, String, Value) -> RouteFuture),
}

use ResourceOpExec::{Async, SyncCreated, SyncOk, SyncResp};

pub struct ResourceOpRouteRow {
    pub route: &'static str,
    pub exec: ResourceOpExec,
}

const fn op_row(route: &'static str, exec: ResourceOpExec) -> ResourceOpRouteRow {
    ResourceOpRouteRow { route, exec }
}

fn req_str<'a>(body: &'a Value, key: &str) -> Result<&'a str, String> {
    ha_config::JsonOpArgs(body).req_str(key)
}

fn req_str_msg<'a>(body: &'a Value, key: &str, msg: &str) -> Result<&'a str, String> {
    ha_config::JsonOpArgs(body).req_str_msg(key, msg)
}

fn opt_str<'a>(body: &'a Value, key: &str) -> Option<&'a str> {
    ha_config::JsonOpArgs(body).opt_str(key)
}

fn opt_trimmed<'a>(body: &'a Value, key: &str) -> Option<&'a str> {
    ha_config::JsonOpArgs(body).opt_trimmed(key)
}

fn str_vec(body: &Value, key: &str) -> Vec<String> {
    ha_config::JsonOpArgs(body).trimmed_str_vec(key)
}

fn parse_body<T: DeserializeOwned>(body: &Value) -> Result<T, String> {
    ha_config::JsonOpArgs(body).parse_body()
}

fn err_str(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn wrap_task(t: ha_runtime::ProjectedTask) -> Value {
    json!({ "ok": true, "task": compact_projected_task(t) })
}

fn wrap_bug(bug: ha_types::BugRecord) -> Value {
    let ops = ha_operators::fsm::enabled_bug_operations(&bug);
    json!({ "ok": true, "bug": super::attach_available_ops(json!(bug), ops) })
}

fn wrap_design(s: ha_types::DesignSession) -> Value {
    json!({ "ok": true, "design": super::design::enrich_design_json(&s) })
}

fn not_found_or_ok(res: Result<Option<Value>, impl std::fmt::Display>, not_found_msg: String) -> Response {
    match res {
        Ok(Some(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(None) => (StatusCode::NOT_FOUND, Json(json!({ "ok": false, "error": not_found_msg }))).into_response(),
        Err(e) => super::json_ok_or_bad_request::<String>(Err(e.to_string())),
    }
}

// --- Task operations ---

fn op_task_stop(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let reason = opt_str(&body, "reason").unwrap_or("operator-stop").to_string();
        match st.runtime.stop_task(&id, &reason).await {
            Ok(t) => Json(json!(t)).into_response(),
            Err(ha_types::KernelError::UnknownTask(tid)) => (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": format!("unknown task: {tid}") })),
            )
                .into_response(),
            Err(err) => super::json_ok_or_bad_request::<String>(Err(err.to_string())),
        }
    })
}

fn op_task_resume(st: &AppState, id: &str, _: &Value) -> Result<Value, String> {
    st.runtime.resume_task_by_actor(id, "user").map(wrap_task).map_err(err_str)
}

fn op_task_reopen(st: &AppState, id: &str, _: &Value) -> Result<Value, String> {
    st.runtime.reopen_task_by_actor(id, "user").map(wrap_task).map_err(err_str)
}

fn op_task_close(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let actor = req_str_msg(body, "actor", "missing required `actor` field for task/close")?;
    st.runtime.close_task_by_actor(id, actor, opt_str(body, "note")).map(wrap_task).map_err(err_str)
}

fn op_task_archive(st: &AppState, id: &str, _: &Value) -> Result<Value, String> {
    st.runtime.set_task_archived(id, true).map(wrap_task).map_err(err_str)
}

fn op_task_unarchive(st: &AppState, id: &str, _: &Value) -> Result<Value, String> {
    st.runtime.set_task_archived(id, false).map(wrap_task).map_err(err_str)
}

fn op_task_remove(st: &AppState, id: &str, _: &Value) -> Response {
    Json(json!({ "ok": st.runtime.remove_task_entry(id), "taskId": id })).into_response()
}

fn op_task_inspect_stall(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let target = req_str_msg(body, "target", "missing required `target` field for task/inspect_stall")?;
    st.runtime.dispatch_stall_inspection(id, target).map_err(err_str)
}

fn op_task_audit(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let anchored = st.runtime.resolve_bug_ids_for_task(id);
    st.runtime
        .create_task_audit(id, opt_str(body, "focus"))
        .map(|task| json!({ "ok": true, "task": task, "anchoredBugIds": anchored }))
        .map_err(err_str)
}

fn op_task_batch_review(st: &AppState, _: &str, body: &Value) -> Result<Value, String> {
    st.runtime
        .batch_review_completed_tasks(&str_vec(body, "taskIds"), opt_str(body, "focus"))
        .map_err(err_str)
}

fn op_task_audit_rework(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    st.runtime
        .create_audit_rework_task(id, opt_str(body, "note"))
        .map(|task| json!({ "ok": true, "task": task }))
        .map_err(err_str)
}

fn op_task_approve(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let decision = opt_str(&body, "decision").unwrap_or("").to_string();
        let actor = opt_trimmed(&body, "actor").unwrap_or("human").to_string();
        let channel = if actor.eq_ignore_ascii_case("human") {
            ApprovalChannel::Human
        } else {
            ApprovalChannel::Agent
        };
        let note = opt_str(&body, "note").map(String::from);
        match st
            .runtime
            .resolve_task_approval_decision(&id, &decision, &actor, note.as_deref(), channel)
            .await
        {
            Ok(res) => Json(json!({
                "ok": matches!(res.outcome, ApprovalOutcome::Approved),
                "decision": res.outcome.decision_label(),
                "capability": res.outcome.refused_capability(),
                "task": res.task,
            }))
            .into_response(),
            Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err.to_string() }))).into_response(),
        }
    })
}

fn op_task_approval_audit(st: &AppState, id: &str, _: &Value) -> Result<Value, String> {
    st.runtime.start_approval_independent_audit(id).map_err(err_str)
}

fn op_task_checkpoint_edit(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let ckpt_id = req_str(body, "ckptId")?;
    st.runtime
        .edit_checkpoint(id, ckpt_id, opt_str(body, "title"), opt_str(body, "summary"), opt_str(body, "detail"))
        .map(wrap_task)
        .map_err(err_str)
}

fn op_task_checkpoint_remove(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let ckpt_id = req_str(body, "ckptId")?;
    st.runtime.remove_checkpoint(id, ckpt_id).map(wrap_task).map_err(err_str)
}

// --- Ticket & Bug operations ---

fn parse_ticket_status_strict(raw: &str) -> Result<ha_types::TicketStatus, String> {
    match serde_json::from_value::<ha_types::TicketStatus>(Value::String(raw.trim().to_ascii_lowercase())) {
        Ok(ha_types::TicketStatus::Unknown) | Err(_) => Err(format!("unknown ticket status: `{raw}`")),
        Ok(st) => Ok(st),
    }
}

fn op_ticket_triage(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    st.runtime
        .update_structured_ticket(id, "user", Some(ha_types::TicketStatus::Triaged), None, opt_str(body, "note"))
        .map(|rec| json!({ "ok": true, "ticket": st.runtime.project_single_ticket(&rec) }))
        .map_err(err_str)
}

fn op_ticket_start_progress(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    st.runtime
        .update_structured_ticket(id, "user", Some(ha_types::TicketStatus::InProgress), opt_str(body, "linkedTaskId"), opt_str(body, "note"))
        .map(|rec| json!({ "ok": true, "ticket": st.runtime.project_single_ticket(&rec) }))
        .map_err(err_str)
}

fn op_ticket_update(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let status = opt_trimmed(body, "status").map(parse_ticket_status_strict).transpose()?;
    st.runtime
        .update_structured_ticket(id, "user", status, opt_str(body, "linkedTaskId"), opt_str(body, "note"))
        .map(|rec| json!({ "ok": true, "ticket": st.runtime.project_single_ticket(&rec) }))
        .map_err(err_str)
}

fn finish_ticket_http(st: &AppState, id: &str, body: &Value, rejected: bool, keys: &[&str], err_msg: &str) -> Result<Value, String> {
    let text = keys.iter().find_map(|k| opt_trimmed(body, k)).ok_or_else(|| err_msg.to_string())?;
    st.runtime
        .resolve_or_reject_ticket(id, "user", rejected, text)
        .map(|rec| json!({ "ok": true, "ticket": st.runtime.project_single_ticket(&rec) }))
        .map_err(err_str)
}

fn op_ticket_resolve(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    finish_ticket_http(st, id, body, false, &["resolution", "summary"], "missing required `resolution` field for ticket/resolve")
}

fn op_ticket_reject(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    finish_ticket_http(st, id, body, true, &["reason", "resolution", "summary"], "missing required `reason` field for ticket/reject")
}

fn op_ticket_audit(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    st.runtime
        .create_ticket_audit(id, opt_str(body, "focus"))
        .map(|task| json!({ "ok": true, "task": task }))
        .map_err(err_str)
}

fn op_bug_dispatch_ticket(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let actor = opt_trimmed(body, "actor").unwrap_or("user");
    st.runtime.dispatch_bugs_to_explicit(&[id.to_string()], actor).map_err(err_str)
}

fn op_bug_dispatch_batch(st: &AppState, _: &str, body: &Value) -> Result<Value, String> {
    let mut bug_ids = str_vec(body, "bugIds");
    if bug_ids.is_empty() {
        if let Ok(single) = req_str(body, "bugId") {
            bug_ids.push(single.to_string());
        }
    }
    let actor = opt_trimmed(body, "actor").unwrap_or("user");
    st.runtime.dispatch_bugs_to_explicit(&bug_ids, actor).map_err(err_str)
}

fn op_bug_reopen(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let reason = req_str_msg(body, "reason", "missing required `reason` field for bug/reopen")?;
    let source = opt_str(body, "source").or(Some("user"));
    st.runtime.reopen_bug(id, reason, opt_str(body, "evidence"), source, "user").map(wrap_bug).map_err(err_str)
}

fn op_bug_review(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    st.runtime
        .create_bug_review_task(id, opt_str(body, "focus"))
        .map(|task| json!({ "ok": true, "task": task }))
        .map_err(err_str)
}

fn op_bug_update(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let status = match opt_trimmed(body, "status") {
        Some(raw) => Some(ha_types::BugStatus::parse_loose(raw).ok_or_else(|| format!("unknown bug status: `{raw}`"))?),
        None => None,
    };
    st.runtime
        .update_bug(id, status, opt_str(body, "note"), opt_str(body, "evidence"), opt_str(body, "resolution"), opt_str(body, "linkedTicketId"), "user")
        .map(wrap_bug)
        .map_err(err_str)
}

// --- Design operations ---

fn op_design_create(st: &AppState, _: &str, body: &Value) -> Result<Value, String> {
    st.runtime.create_design_session(parse_body(body)?).map(wrap_design).map_err(err_str)
}

fn op_design_stop(st: &AppState, id: &str, _: &Value) -> Result<Value, String> {
    st.runtime.stop_design_session(id).map(wrap_design).map_err(err_str)
}

fn op_design_finalize(st: &AppState, id: &str, _: &Value) -> Result<Value, String> {
    st.runtime.finalize_design_session(id).map(wrap_design).map_err(err_str)
}

fn op_design_continue(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let extra = body.get("extraRounds").and_then(Value::as_u64).map(|n| n as u32);
    st.runtime.continue_design_session(id, extra, opt_str(body, "guidance")).map(wrap_design).map_err(err_str)
}

fn op_design_interject(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    st.runtime.interject_design_session(id, opt_str(body, "content").unwrap_or("")).map(wrap_design).map_err(err_str)
}

fn op_design_delete(st: &AppState, id: &str, _: &Value) -> Result<Value, String> {
    st.runtime.delete_design_session(id).map(|()| json!({ "ok": true })).map_err(err_str)
}

fn op_design_deliver_ticket(st: &AppState, id: &str, _: &Value) -> Result<Value, String> {
    st.runtime.deliver_design_to_ticket(id).map_err(err_str)
}

fn op_design_deliver_bug(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let kind = req_str_msg(body, "kind", "missing required `kind` field for design/deliver_bug")?;
    st.runtime.deliver_design_to_bug(id, kind, opt_str(body, "severity")).map_err(err_str)
}

fn op_design_update_participants(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let raw = body.get("participants").ok_or_else(|| "missing required `participants` field".to_string())?;
    let participants: Vec<ha_types::DesignParticipant> = serde_json::from_value(raw.clone()).map_err(err_str)?;
    st.runtime.update_design_participants(id, participants).map(wrap_design).map_err(err_str)
}

// --- Memory & Approval Inbox operations ---

fn op_memory_approve(st: &AppState, id: &str, _: &Value) -> Response {
    Json(json!({ "ok": st.runtime.resolve_pending_memory(id, true), "id": id, "status": "approved" })).into_response()
}

fn op_memory_remove(st: &AppState, id: &str, _: &Value) -> Response {
    let ok = st.runtime.resolve_pending_memory(id, false);
    if ok {
        st.runtime.schedule_rejection_habit_reflection(45);
    }
    Json(json!({ "ok": ok, "id": id, "status": "removed" })).into_response()
}

fn op_memory_revise(st: &AppState, id: &str, body: &Value) -> Response {
    let comment = opt_str(body, "comment").unwrap_or("").trim();
    let resp = match st.runtime.revise_pending_memory(id, comment) {
        Ok(Some(task_id)) => json!({ "ok": true, "id": id, "status": "revising", "taskId": task_id }),
        Ok(None) => json!({ "ok": false, "id": id, "error": "pending memory not found" }),
        Err(err) => json!({ "ok": false, "id": id, "error": err.to_string() }),
    };
    Json(resp).into_response()
}

fn op_memory_review(st: &AppState, id: &str, body: &Value) -> Response {
    let auto_reject = body.get("autoReject").and_then(Value::as_bool).unwrap_or(false);
    not_found_or_ok(st.runtime.request_memory_independent_review(id, auto_reject), format!("pending memory not found: {id}"))
}

fn op_memory_reconcile_run(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let pid = opt_trimmed(body, "projectId").or_else(|| {
        let t = id.trim();
        (!t.is_empty() && t != "all" && t != "global").then_some(t)
    });
    st.runtime.start_memory_reconcile(pid).map_err(err_str)
}

fn op_memory_conflict_resolve(st: &AppState, id: &str, body: &Value) -> Response {
    let action = opt_str(body, "action").unwrap_or("").trim();
    not_found_or_ok(
        st.runtime.resolve_memory_reconcile_conflict(id, action, opt_str(body, "note")),
        format!("reconcile conflict not found: {id}"),
    )
}

fn op_approval_inbox_resolve(st: AppState, _id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let actor = opt_str(&body, "actor").unwrap_or("human").to_string();
        let batch: Vec<(String, String, Option<String>)> = body
            .get("items")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|it| {
                        Some((
                            it.get("taskId")?.as_str()?.to_string(),
                            it.get("decision")?.as_str()?.to_string(),
                            it.get("note").and_then(Value::as_str).map(String::from),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Json(st.runtime.resolve_approval_inbox_batch(batch, &actor, ApprovalChannel::Human).await).into_response()
    })
}

// --- Patrol, Project & Agent operations ---

fn op_patrol_create(st: &AppState, _: &str, body: &Value) -> Result<Value, String> {
    let project_id = opt_trimmed(body, "projectId")
        .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
        .to_string();
    let runner_agent_key = ha_runtime::patrol_jobs::resolve_patrol_runner_from_args(
        &project_id,
        opt_str(body, "runnerAgentKey"),
        body.get("independentPatrolAgent").and_then(Value::as_bool),
    );
    let schedule = ha_runtime::patrol_jobs::parse_schedule_from_json(body)?;
    st.runtime
        .create_patrol_job(ha_runtime::patrol_jobs::CreatePatrolJobParams {
            project_id,
            title: opt_str(body, "title").unwrap_or("").to_string(),
            description: opt_str(body, "description").unwrap_or("").to_string(),
            check_prompt: opt_str(body, "checkPrompt").unwrap_or("").to_string(),
            schedule,
            deliver_to_agent_key: opt_str(body, "deliverToAgentKey").map(String::from),
            runner_agent_key,
            created_by_agent: opt_str(body, "createdByAgent").unwrap_or("user:console").to_string(),
            enabled: body.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        })
        .map(|job| json!({ "ok": true, "job": job }))
        .map_err(err_str)
}

fn op_patrol_update(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let has_schedule = ["scheduleKind", "intervalMinutes", "timeOfDay", "weekdays", "timezone", "schedule"]
        .iter()
        .any(|k| body.get(*k).is_some());
    let schedule = if has_schedule {
        Some(ha_runtime::patrol_jobs::parse_schedule_from_json(body)?)
    } else {
        None
    };
    let existing_pid = st
        .runtime
        .get_patrol_job(id)
        .map(|j| j.project_id)
        .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string());
    let runner_agent_key = ha_runtime::patrol_jobs::resolve_patrol_runner_from_args(
        &existing_pid,
        opt_str(body, "runnerAgentKey"),
        body.get("independentPatrolAgent").and_then(Value::as_bool),
    );
    st.runtime
        .update_patrol_job(
            id,
            ha_runtime::patrol_jobs::UpdatePatrolJobParams {
                title: opt_str(body, "title").map(String::from),
                description: opt_str(body, "description").map(String::from),
                check_prompt: opt_str(body, "checkPrompt").map(String::from),
                schedule,
                deliver_to_agent_key: opt_str(body, "deliverToAgentKey").map(String::from),
                runner_agent_key,
                enabled: body.get("enabled").and_then(Value::as_bool),
                check_state: body.get("checkState").and_then(|v| serde_json::from_value(v.clone()).ok()),
                action_items: body.get("actionItems").and_then(|v| serde_json::from_value(v.clone()).ok()),
            },
        )
        .map(|job| json!({ "ok": true, "job": job }))
        .map_err(err_str)
}

fn op_patrol_trigger(st: &AppState, id: &str, _: &Value) -> Result<Value, String> {
    st.runtime.trigger_patrol_job(id, true).map_err(err_str)
}

fn op_patrol_delete(st: &AppState, id: &str, _: &Value) -> Result<Value, String> {
    st.runtime.delete_patrol_job(id).map(|ok| json!({ "ok": ok, "jobId": id })).map_err(err_str)
}

fn op_project_review(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    st.runtime
        .create_project_code_review_task(id, opt_str(body, "focus"))
        .map(|task| json!({ "ok": true, "task": task }))
        .map_err(err_str)
}

fn op_project_pause(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let paused = body.get("paused").and_then(Value::as_bool).unwrap_or(false);
        let res = if paused { st.runtime.pause_project(&id).await } else { st.runtime.resume_project(&id) };
        Json(res).into_response()
    })
}

fn op_project_concurrency(st: &AppState, id: &str, body: &Value) -> Response {
    let high = body.get("highConcurrency").and_then(Value::as_bool);
    let max_c = body.get("maxConcurrency").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok());
    let updated = st.runtime.set_project_concurrency(id, high, max_c);
    Json(json!({
        "projectId": id,
        "concurrency": updated,
        "globalMaxConcurrency": st.runtime.max_concurrent_tasks(),
    }))
    .into_response()
}

fn op_agent_pause(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let paused = body.get("paused").and_then(Value::as_bool).unwrap_or(false);
        let res = if paused { st.runtime.pause_agent(&id).await } else { st.runtime.resume_agent(&id) };
        Json(res).into_response()
    })
}

fn op_agent_runtime(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let live = body
            .get("live")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| opt_str(&body, "action") != Some("sleep"));
        if !live {
            let _ = st.runtime.stop_agent_cascade(&id, "agent-offline-stop").await;
        }
        Json(json!({ "ok": st.runtime.set_agent_live(&id, live), "agentKey": id, "live": live })).into_response()
    })
}

fn op_agent_add_path(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    st.runtime
        .add_agent_allowed_path(id, req_str(body, "path")?)
        .map(|paths| json!({ "ok": true, "allowedPaths": paths }))
        .map_err(err_str)
}

fn op_agent_remove_path(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    st.runtime
        .remove_agent_allowed_path(id, req_str(body, "path")?)
        .map(|paths| json!({ "ok": true, "allowedPaths": paths }))
        .map_err(err_str)
}

fn op_agent_session_remove(st: &AppState, id: &str, body: &Value) -> Response {
    let seq = body.get("seq").and_then(Value::as_u64).unwrap_or(0);
    Json(json!({ "ok": st.runtime.remove_chat_seq(id, seq), "seq": seq })).into_response()
}

fn op_agent_session_fork(st: &AppState, id: &str, body: &Value) -> Response {
    let seq = body.get("seq").and_then(Value::as_u64).unwrap_or(0);
    Json(json!({ "ok": st.runtime.fork_chat_from_seq(id, seq), "seq": seq })).into_response()
}

fn op_agent_session_rerun(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let seq = body.get("seq").and_then(Value::as_u64).unwrap_or(0);
        let input = opt_str(&body, "input").unwrap_or("").to_string();
        let _ = st.runtime.remove_chat_seq(&id, seq);
        super::json_ok_or_bad_request(st.runtime.receive_chat(&input, Some(&id), None, Vec::new()).await.map(|val| {
            let _ = st.runtime.record_successful_request();
            val
        }))
    })
}

fn op_agent_add_board(st: &AppState, id: &str, body: &Value) -> Response {
    Json(json!({ "ok": st.runtime.add_project_board_item(id, opt_str(body, "item").unwrap_or(""), false) })).into_response()
}

fn op_agent_add_ticket(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let proj_id = ha_types::project_id_from_agent_key(id);
    let target_proj = if proj_id.is_empty() { ha_types::DEFAULT_GLOBAL_PROJECT_ID } else { proj_id };
    let title = opt_trimmed(body, "title").or_else(|| opt_trimmed(body, "ticket")).ok_or("工单标题（title）不能为空")?;
    let description = opt_trimmed(body, "description").unwrap_or(title);
    let raw_kind = opt_trimmed(body, "kind").unwrap_or("simple");
    let _policy = ha_operators::fsm::classify_ticket_dispatch_kind(raw_kind)?;
    let effective_kind = if raw_kind.is_empty() { "simple" } else { raw_kind };
    let bug_ids = str_vec(body, "bugIds");
    st.runtime
        .create_structured_ticket_with_bugs(target_proj, effective_kind, title, description, opt_trimmed(body, "assigneeAgentKey"), "user", None, &bug_ids)
        .map(|rec| json!({ "ok": true, "ticket": st.runtime.project_single_ticket(&rec) }))
        .map_err(err_str)
}

fn op_agent_comm(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let to_key = req_str(body, "toAgentKey")?;
    st.runtime
        .send_agent_comm(id, to_key, opt_str(body, "subject").unwrap_or("消息"), opt_str(body, "body").unwrap_or(""))
        .map(|()| json!({ "ok": true }))
        .map_err(err_str)
}

// --- Chat Queue, Node, Vault, Daemon, Cluster, QQBot, Provider, Stats, Runtime, Config, FS, ZTerm ---

fn op_chat_queue_steer(st: AppState, id: String, _body: Value) -> RouteFuture {
    Box::pin(async move {
        super::json_ok_or_bad_request(st.runtime.promote_queued_prompt_to_steer(&id).await.map(|val| {
            let _ = st.runtime.record_successful_request();
            val
        }))
    })
}

fn op_chat_queue_edit(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    st.runtime
        .edit_queued_prompt(id, opt_str(body, "text").unwrap_or(""))
        .map(|item| json!({ "ok": true, "item": item }))
        .map_err(err_str)
}

fn op_chat_queue_delete(st: &AppState, id: &str, _: &Value) -> Result<Value, String> {
    st.runtime
        .delete_queued_prompt(id)
        .map(|removed| json!({ "ok": true, "removed": removed }))
        .map_err(err_str)
}

fn op_chat_queue_merge(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    let agent_key = opt_trimmed(body, "agentKey").unwrap_or(id);
    st.runtime
        .merge_queued_prompts(agent_key, &str_vec(body, "ids"), opt_str(body, "text"))
        .map(|item| json!({ "ok": true, "item": item }))
        .map_err(err_str)
}

fn op_node_update_nickname(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    st.runtime
        .set_node_nickname(id, opt_str(body, "nickname").unwrap_or(""))
        .map(|nicks| json!({ "ok": true, "nodeId": id, "nickname": nicks.get(id).cloned(), "nicknames": nicks }))
        .map_err(err_str)
}

fn persist_vault_response(root: &std::path::Path, store: &ha_operators::vault_op::MachineVaultStore, payload: Value) -> Response {
    match ha_operators::vault_op::save_machine_vault(root, store) {
        Ok(()) => Json(payload).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": err }))).into_response(),
    }
}

fn op_vault_save(st: &AppState, id: &str, body: &Value) -> Response {
    let key = id.trim().to_string();
    if key.is_empty() {
        return super::json_ok_or_bad_request::<&str>(Err("deviceKey is required"));
    }
    let mut store = ha_operators::vault_op::load_machine_vault(st.runtime.data_root());
    let existing = store.machines.get(&key).cloned().unwrap_or_default();
    let env_secrets: BTreeMap<String, String> = body
        .get("envSecrets")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_else(|_| "0".into());
    store.machines.insert(
        key.clone(),
        ha_operators::vault_op::MachineVaultEntry {
            device_key: key.clone(),
            label: opt_str(body, "label").map(String::from).or(existing.label),
            username: opt_str(body, "username").map(String::from).or(existing.username),
            sudo_password: opt_str(body, "sudoPassword").map(String::from).or(existing.sudo_password),
            ssh_password: opt_str(body, "sshPassword").map(String::from).or(existing.ssh_password),
            env_secrets: if env_secrets.is_empty() { existing.env_secrets } else { env_secrets },
            updated_at: Some(now_secs),
        },
    );
    let entries = ha_operators::vault_op::list_vault_entries_redacted(&store);
    persist_vault_response(st.runtime.data_root(), &store, json!({ "ok": true, "deviceKey": key, "entries": entries }))
}

fn op_vault_delete(st: &AppState, id: &str, _: &Value) -> Response {
    let mut store = ha_operators::vault_op::load_machine_vault(st.runtime.data_root());
    let removed = store.machines.remove(id.trim()).is_some();
    let entries = ha_operators::vault_op::list_vault_entries_redacted(&store);
    persist_vault_response(st.runtime.data_root(), &store, json!({ "ok": true, "removed": removed, "entries": entries }))
}

fn op_daemon_permission_activate(st: &AppState, id: &str, body: &Value) -> Result<Value, String> {
    crate::daemon::activate_daemon_permission(st.runtime.data_root(), opt_str(body, "id").unwrap_or(id)).map_err(err_str)
}

fn op_daemon_permissions_complete(st: &AppState, _: &str, _: &Value) -> Result<Value, String> {
    crate::daemon::complete_daemon_permissions_setup(st.runtime.data_root()).map_err(err_str)
}

fn op_daemon_restart(st: AppState, _id: String, _body: Value) -> RouteFuture {
    Box::pin(async move {
        let freeze = st.runtime.freeze_for_graceful_restart("manual_daemon_restart", 3000).await;
        let mut restart = crate::daemon::trigger_daemon_self_restart();
        if let Some(obj) = restart.as_object_mut() {
            obj.insert("freeze".into(), freeze);
        }
        Json(restart).into_response()
    })
}

fn op_cluster_promote(st: &AppState, _: &str, _: &Value) -> Response {
    let env = st.runtime.promote_local_to_active_ceo();
    Json(json!({ "ok": true, "cluster": st.runtime.cluster_status(), "handover": env })).into_response()
}

fn op_qqbot_qr_start(st: AppState, _id: String, _body: Value) -> RouteFuture {
    Box::pin(async move { super::json_ok_or_bad_request(st.runtime.qqbot_start_qr_pair().await) })
}

fn op_qqbot_qr_cancel(st: &AppState, _: &str, _: &Value) -> Response {
    Json(st.runtime.qqbot_cancel_qr_pair()).into_response()
}

fn op_qqbot_pair_code(st: AppState, _id: String, _body: Value) -> RouteFuture {
    Box::pin(async move {
        let _ = st.runtime.qqbot_start_gateway(st.runtime.gateway_port()).await;
        match st.runtime.qqbot_generate_pair_code() {
            Ok(v) => (StatusCode::OK, Json(v)).into_response(),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))).into_response(),
        }
    })
}

fn op_qqbot_gateway_start(st: AppState, _id: String, _body: Value) -> RouteFuture {
    Box::pin(async move { super::json_ok_or_bad_request(st.runtime.qqbot_start_gateway(st.runtime.gateway_port()).await) })
}

fn op_qqbot_gateway_stop(st: &AppState, _: &str, _: &Value) -> Response {
    Json(st.runtime.qqbot_stop_gateway()).into_response()
}

fn op_qqbot_select_bot(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let app_id = opt_str(&body, "appId").unwrap_or(&id).to_string();
        super::json_ok_or_bad_request(st.runtime.qqbot_select_bot(&app_id, st.runtime.gateway_port()).await)
    })
}

fn op_qqbot_remove_bot(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let app_id = opt_str(&body, "appId").unwrap_or(&id).to_string();
        super::json_ok_or_bad_request(st.runtime.qqbot_remove_bot(&app_id, st.runtime.gateway_port()).await)
    })
}

fn op_provider_delete(st: &AppState, id: &str, _: &Value) -> Result<Value, String> {
    st.runtime.delete_provider_pool_entry(id).map_err(err_str)
}

fn op_provider_discover_models(st: AppState, _id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let req: ha_runtime::codex_oauth::ProviderDiscoverReq = match parse_body(&body) {
            Ok(r) => r,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        super::json_ok_or_bad_request(st.runtime.discover_provider_models(&req).await)
    })
}

fn op_provider_probe(st: AppState, _id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let req: ha_runtime::codex_oauth::ProviderProbeReq = match parse_body(&body) {
            Ok(r) => r,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        super::json_ok_or_bad_request(st.runtime.probe_provider(&req).await)
    })
}

fn op_provider_health_probe(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let target = opt_trimmed(&body, "providerId").map(String::from).or_else(|| {
            let t = id.trim();
            (!t.is_empty() && t != "all" && t != "pool").then(|| t.to_string())
        });
        if let Some(pid) = target {
            super::json_ok_or_bad_request(st.runtime.probe_provider_health_now(&pid).await.map(|health| {
                json!({ "ok": true, "providerId": pid, "health": health, "report": st.runtime.get_provider_health_report() })
            }))
        } else {
            let probed = st.runtime.probe_all_providers_health().await;
            Json(json!({ "ok": true, "probedCount": probed.len(), "report": st.runtime.get_provider_health_report() })).into_response()
        }
    })
}

fn op_provider_oauth_start(st: AppState, id: String, _body: Value) -> RouteFuture {
    Box::pin(async move { super::json_ok_or_bad_request(st.runtime.start_codex_oauth_browser_login(&id).await) })
}

fn op_provider_oauth_import_local(st: &AppState, id: &str, _: &Value) -> Result<Value, String> {
    st.runtime.import_local_codex_oauth(id).map_err(err_str)
}

fn op_provider_oauth_disconnect(st: &AppState, id: &str, _: &Value) -> Result<Value, String> {
    st.runtime.disconnect_codex_oauth(id).map_err(err_str)
}

fn op_stats_add_cache_pattern(st: &AppState, _: &str, body: &Value) -> Result<Value, String> {
    st.runtime
        .upsert_known_cache_pattern(opt_str(body, "scope").unwrap_or(""), opt_str(body, "targetKey").unwrap_or(""), opt_str(body, "reason").unwrap_or(""))
        .map(|item| json!({ "ok": true, "pattern": item }))
        .map_err(err_str)
}

fn op_stats_remove_cache_pattern(st: &AppState, id: &str, _: &Value) -> Result<Value, String> {
    st.runtime
        .remove_known_cache_pattern(id)
        .map(|removed| json!({ "ok": true, "removed": removed }))
        .map_err(err_str)
}

fn op_runtime_set_mode(st: &AppState, _: &str, body: &Value) -> Result<Value, String> {
    let raw = body.get("mode").ok_or_else(|| "missing `mode`".to_string())?;
    let mode: ha_types::SandboxMode = serde_json::from_value(raw.clone()).map_err(err_str)?;
    Ok(json!({ "ok": true, "sandboxMode": st.runtime.set_sandbox_mode(mode) }))
}

fn op_runtime_set_busy_input_mode(st: &AppState, _: &str, body: &Value) -> Result<Value, String> {
    let raw = body.get("mode").ok_or_else(|| "missing `mode`".to_string())?;
    let mode: ha_types::BusyInputMode = serde_json::from_value(raw.clone()).map_err(err_str)?;
    Ok(json!({ "ok": true, "busyInputMode": st.runtime.set_busy_input_mode(mode) }))
}

fn op_runtime_resolve_startup_gate(st: &AppState, _: &str, body: &Value) -> Response {
    let allow_inference = body.get("allowInference").and_then(Value::as_bool).unwrap_or(false);
    let gate = st.runtime.resolve_startup_inference_gate(allow_inference);
    Json(json!({ "ok": true, "allowInference": allow_inference, "gate": gate })).into_response()
}

fn op_runtime_stop_all(st: AppState, _id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let reason = opt_str(&body, "reason").unwrap_or("global-emergency-brake").to_string();
        Json(st.runtime.stop_all_reasoning(&reason).await).into_response()
    })
}

fn op_runtime_resume_all(st: AppState, _id: String, _body: Value) -> RouteFuture {
    Box::pin(async move { Json(st.runtime.resume_all_reasoning().await).into_response() })
}

fn op_runtime_stop_agent(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let agent_key = opt_str(&body, "agentKey").unwrap_or(&id).to_string();
        let reason = opt_str(&body, "reason").unwrap_or("agent-cascade-stop").to_string();
        Json(st.runtime.stop_agent_cascade(&agent_key, &reason).await).into_response()
    })
}

fn op_config_set_playground(st: &AppState, _: &str, body: &Value) -> Result<Value, String> {
    st.runtime
        .set_playground_dir(opt_str(body, "playgroundDir").unwrap_or(""))
        .map(|dir| json!({ "ok": true, "playgroundDir": dir.display().to_string() }))
        .map_err(err_str)
}

fn op_fs_open(st: &AppState, _: &str, body: &Value) -> Response {
    let raw_path = opt_str(body, "path").unwrap_or("");
    let Some(resolved) = super::system::resolve_doc_path_in_workspaces(st, raw_path, opt_str(body, "cwd")) else {
        return Json(json!({ "ok": false, "error": format!("未找到文档：{raw_path}") })).into_response();
    };
    let launcher = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let resp = match std::process::Command::new(launcher).arg(&resolved).status() {
        Ok(s) if s.success() => json!({ "ok": true, "path": resolved.display().to_string() }),
        Ok(s) => json!({ "ok": false, "error": format!("系统打开返回退出码：{s}") }),
        Err(err) => json!({ "ok": false, "error": format!("无法调用系统程序打开：{err}") }),
    };
    Json(resp).into_response()
}

fn op_zterm_login(st: AppState, _id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let relay = opt_str(&body, "relayBaseUrl").map(String::from);
        let username = opt_str(&body, "username").unwrap_or("").to_string();
        let password = opt_str(&body, "password").unwrap_or("").to_string();
        match st.runtime.zterm_login(relay.as_deref(), &username, &password).await {
            Ok(val) => {
                let _ = st.runtime.record_successful_request();
                Json(val).into_response()
            }
            Err(err) => super::json_ok_or_bad_request::<String>(Err(err.to_string())),
        }
    })
}

fn op_zterm_logout(st: AppState, _id: String, _body: Value) -> RouteFuture {
    Box::pin(async move {
        match st.runtime.zterm_logout().await {
            Ok(val) => {
                let _ = st.runtime.record_successful_request();
                Json(val).into_response()
            }
            Err(err) => super::json_ok_or_bad_request::<String>(Err(err.to_string())),
        }
    })
}

fn op_daemon_apply_update_restart(st: AppState, _id: String, _body: Value) -> RouteFuture {
    Box::pin(async move { crate::node_proxy::post_daemon_update_apply_restart(State(st)).await })
}

fn op_provider_upsert(st: &AppState, _: &str, body: &Value) -> Result<Value, String> {
    let entry: ha_config::ProviderPoolEntry = parse_body(body)?;
    st.runtime.upsert_provider_pool_entry(entry).map_err(err_str)
}

fn op_provider_set_defaults(st: AppState, _id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let req: super::providers::ProviderDefaultsReq = match parse_body(&body) {
            Ok(r) => r,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        super::providers::post_provider_defaults(State(st), Json(req)).await
    })
}

fn op_workspace_create(st: AppState, _id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let req: super::system::CreateWorkspaceBody = match parse_body(&body) {
            Ok(r) => r,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        super::system::post_workspace(State(st), Json(req)).await
    })
}

fn op_workspace_update(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let req: super::system::UpdateWorkspaceBody = match parse_body(&body) {
            Ok(r) => r,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        super::system::patch_workspace(State(st), AxumPath(id), Json(req)).await
    })
}

fn op_workspace_delete(st: AppState, id: String, _body: Value) -> RouteFuture {
    Box::pin(async move { super::system::delete_workspace(State(st), AxumPath(id)).await })
}

fn op_workspace_create_project(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let req: super::system::CreateProjectBody = match parse_body(&body) {
            Ok(r) => r,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        super::system::post_workspace_project(State(st), AxumPath(id), Json(req)).await
    })
}

fn op_project_update(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let req: super::system::UpdateProjectBody = match parse_body(&body) {
            Ok(r) => r,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        super::system::patch_project(State(st), AxumPath(id), Json(req)).await
    })
}

fn op_project_delete(st: AppState, id: String, _body: Value) -> RouteFuture {
    Box::pin(async move { super::system::delete_project(State(st), AxumPath(id)).await })
}

fn op_bug_create_http(st: AppState, _id: String, body: Value) -> RouteFuture {
    Box::pin(async move { super::tickets_bugs::post_bug(State(st), Json(body)).await })
}

fn op_memory_flush_rejection_reflection(st: AppState, _id: String, _body: Value) -> RouteFuture {
    Box::pin(async move {
        super::memory::post_memory_rejection_reflection_flush(State(st))
            .await
            .into_response()
    })
}

fn op_qqbot_send_http(st: AppState, _id: String, body: Value) -> RouteFuture {
    Box::pin(async move { super::patrol_cluster::post_qqbot_send(State(st), Json(body)).await })
}

fn op_system_set_power_mode(st: AppState, _id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let cfg: ha_operators::system_metrics_op::PowerModeConfig = match parse_body(&body) {
            Ok(r) => r,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        super::system::put_system_power_mode(State(st), Json(cfg)).await
    })
}

// @table:routes protocol=http_resource_op module=http_api
pub static RESOURCE_OP_ROUTES: &[ResourceOpRouteRow] = &[
    op_row("task.stop", Async(op_task_stop)),
    op_row("task.resume", SyncOk(op_task_resume)),
    op_row("task.reopen", SyncOk(op_task_reopen)),
    op_row("task.close", SyncOk(op_task_close)),
    op_row("task.archive", SyncOk(op_task_archive)),
    op_row("task.unarchive", SyncOk(op_task_unarchive)),
    op_row("task.remove", SyncResp(op_task_remove)),
    op_row("task.inspect_stall", SyncOk(op_task_inspect_stall)),
    op_row("task.audit", SyncCreated(op_task_audit)),
    op_row("task.batch_review", SyncCreated(op_task_batch_review)),
    op_row("task.audit_rework", SyncCreated(op_task_audit_rework)),
    op_row("task.approve", Async(op_task_approve)),
    op_row("task.approval_audit", SyncOk(op_task_approval_audit)),
    op_row("task.checkpoint_edit", SyncOk(op_task_checkpoint_edit)),
    op_row("task.checkpoint_remove", SyncOk(op_task_checkpoint_remove)),
    op_row("ticket.triage", SyncOk(op_ticket_triage)),
    op_row("ticket.start_progress", SyncOk(op_ticket_start_progress)),
    op_row("ticket.update", SyncOk(op_ticket_update)),
    op_row("ticket.resolve", SyncOk(op_ticket_resolve)),
    op_row("ticket.reject", SyncOk(op_ticket_reject)),
    op_row("ticket.audit", SyncCreated(op_ticket_audit)),
    op_row("bug.reopen", SyncOk(op_bug_reopen)),
    op_row("bug.review", SyncOk(op_bug_review)),
    op_row("bug.audit", SyncOk(op_bug_review)),
    op_row("bug.dispatch_ticket", SyncOk(op_bug_dispatch_ticket)),
    op_row("bug.dispatch_batch", SyncOk(op_bug_dispatch_batch)),
    op_row("bug.update", SyncOk(op_bug_update)),
    op_row("design.create", SyncCreated(op_design_create)),
    op_row("design.stop", SyncOk(op_design_stop)),
    op_row("design.finalize", SyncOk(op_design_finalize)),
    op_row("design.continue", SyncOk(op_design_continue)),
    op_row("design.interject", SyncOk(op_design_interject)),
    op_row("design.delete", SyncOk(op_design_delete)),
    op_row("design.deliver_ticket", SyncOk(op_design_deliver_ticket)),
    op_row("design.deliver_bug", SyncOk(op_design_deliver_bug)),
    op_row("design.update_participants", SyncOk(op_design_update_participants)),
    op_row("memory.approve", SyncResp(op_memory_approve)),
    op_row("memory.remove", SyncResp(op_memory_remove)),
    op_row("memory.revise", SyncResp(op_memory_revise)),
    op_row("memory.review", SyncResp(op_memory_review)),
    op_row("memory.reconcile_run", SyncOk(op_memory_reconcile_run)),
    op_row("memory_conflict.resolve", SyncResp(op_memory_conflict_resolve)),
    op_row("approval_inbox.resolve", Async(op_approval_inbox_resolve)),
    op_row("patrol.create", SyncOk(op_patrol_create)),
    op_row("patrol.update", SyncOk(op_patrol_update)),
    op_row("patrol.trigger", SyncOk(op_patrol_trigger)),
    op_row("patrol.delete", SyncOk(op_patrol_delete)),
    op_row("project.review", SyncOk(op_project_review)),
    op_row("project.pause", Async(op_project_pause)),
    op_row("project.concurrency", SyncResp(op_project_concurrency)),
    op_row("agent.pause", Async(op_agent_pause)),
    op_row("agent.runtime", Async(op_agent_runtime)),
    op_row("agent.add_path", SyncOk(op_agent_add_path)),
    op_row("agent.remove_path", SyncOk(op_agent_remove_path)),
    op_row("agent.session_remove", SyncResp(op_agent_session_remove)),
    op_row("agent.session_fork", SyncResp(op_agent_session_fork)),
    op_row("agent.session_rerun", Async(op_agent_session_rerun)),
    op_row("agent.add_board", SyncResp(op_agent_add_board)),
    op_row("agent.add_ticket", SyncOk(op_agent_add_ticket)),
    op_row("agent.comm", SyncOk(op_agent_comm)),
    op_row("chat_queue.steer", Async(op_chat_queue_steer)),
    op_row("chat_queue.edit", SyncOk(op_chat_queue_edit)),
    op_row("chat_queue.delete", SyncOk(op_chat_queue_delete)),
    op_row("chat_queue.merge", SyncOk(op_chat_queue_merge)),
    op_row("node.update_nickname", SyncOk(op_node_update_nickname)),
    op_row("vault.save", SyncResp(op_vault_save)),
    op_row("vault.delete", SyncResp(op_vault_delete)),
    op_row("daemon.permission_activate", SyncOk(op_daemon_permission_activate)),
    op_row("daemon.permissions_complete", SyncOk(op_daemon_permissions_complete)),
    op_row("daemon.restart", Async(op_daemon_restart)),
    op_row("cluster.promote", SyncResp(op_cluster_promote)),
    op_row("qqbot.qr_start", Async(op_qqbot_qr_start)),
    op_row("qqbot.qr_cancel", SyncResp(op_qqbot_qr_cancel)),
    op_row("qqbot.pair_code", Async(op_qqbot_pair_code)),
    op_row("qqbot.gateway_start", Async(op_qqbot_gateway_start)),
    op_row("qqbot.gateway_stop", SyncResp(op_qqbot_gateway_stop)),
    op_row("qqbot.select_bot", Async(op_qqbot_select_bot)),
    op_row("qqbot.remove_bot", Async(op_qqbot_remove_bot)),
    op_row("provider.delete", SyncOk(op_provider_delete)),
    op_row("provider.discover_models", Async(op_provider_discover_models)),
    op_row("provider.probe", Async(op_provider_probe)),
    op_row("provider.health_probe", Async(op_provider_health_probe)),
    op_row("provider.oauth_start", Async(op_provider_oauth_start)),
    op_row("provider.oauth_import_local", SyncOk(op_provider_oauth_import_local)),
    op_row("provider.oauth_disconnect", SyncOk(op_provider_oauth_disconnect)),
    op_row("stats.add_cache_pattern", SyncOk(op_stats_add_cache_pattern)),
    op_row("stats.remove_cache_pattern", SyncOk(op_stats_remove_cache_pattern)),
    op_row("runtime.set_mode", SyncOk(op_runtime_set_mode)),
    op_row("runtime.set_busy_input_mode", SyncOk(op_runtime_set_busy_input_mode)),
    op_row("runtime.resolve_startup_gate", SyncResp(op_runtime_resolve_startup_gate)),
    op_row("runtime.stop_all", Async(op_runtime_stop_all)),
    op_row("runtime.resume_all", Async(op_runtime_resume_all)),
    op_row("runtime.stop_agent", Async(op_runtime_stop_agent)),
    op_row("config.set_playground", SyncOk(op_config_set_playground)),
    op_row("fs.open", SyncResp(op_fs_open)),
    op_row("zterm.login", Async(op_zterm_login)),
    op_row("zterm.logout", Async(op_zterm_logout)),
    op_row("daemon.apply_update_restart", Async(op_daemon_apply_update_restart)),
    op_row("provider.upsert", SyncOk(op_provider_upsert)),
    op_row("provider.set_defaults", Async(op_provider_set_defaults)),
    op_row("workspace.create", Async(op_workspace_create)),
    op_row("workspace.update", Async(op_workspace_update)),
    op_row("workspace.delete", Async(op_workspace_delete)),
    op_row("workspace.create_project", Async(op_workspace_create_project)),
    op_row("project.update", Async(op_project_update)),
    op_row("project.delete", Async(op_project_delete)),
    op_row("bug.create", Async(op_bug_create_http)),
    op_row("memory.flush_rejection_reflection", Async(op_memory_flush_rejection_reflection)),
    op_row("qqbot.send", Async(op_qqbot_send_http)),
    op_row("system.set_power_mode", Async(op_system_set_power_mode)),
];

pub fn export_resource_op_routes_json() -> Value {
    Value::Array(
        ha_config::HTTP_UI_OP_CONTRACT_TABLE
            .iter()
            .map(|r| {
                json!({
                    "route": r.route,
                    "guard": r.guard,
                    "schema": ha_config::compile_param_schema(r.params),
                })
            })
            .collect(),
    )
}

pub async fn post_resource_op(
    State(st): State<AppState>,
    AxumPath((resource, id)): AxumPath<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    let Ok(op) = req_str(&body, "op") else {
        return super::json_ok_or_bad_request::<&str>(Err("missing required `op` field"));
    };
    let route_key = format!("{resource}.{op}");
    let Some(row) = RESOURCE_OP_ROUTES.iter().find(|r| r.route == route_key.as_str()) else {
        return super::json_ok_or_bad_request::<String>(Err(format!(
            "unsupported resource operation: {resource}/{op}"
        )));
    };
    if let Err(msg) = ha_config::validate_http_ui_op_args(&route_key, &body) {
        return super::json_ok_or_bad_request::<String>(Err(msg));
    }
    match row.exec {
        SyncOk(f) => super::json_ok_or_bad_request(f(&st, &id, &body)),
        SyncCreated(f) => super::json_created_or_bad_request(f(&st, &id, &body)),
        SyncResp(f) => f(&st, &id, &body),
        Async(f) => f(st, id, body).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_runtime::KernelRuntime;
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    use std::sync::Arc;

    #[test]
    fn resource_op_routes_biject_with_ha_config_and_permissions_md_has_zero_drift() {
        let mut seen = BTreeSet::new();
        for row in RESOURCE_OP_ROUTES {
            assert!(
                seen.insert(row.route),
                "duplicate route `{}` in RESOURCE_OP_ROUTES",
                row.route
            );
        }
        let contract_routes: BTreeSet<&str> = ha_config::HTTP_UI_OP_CONTRACT_TABLE
            .iter()
            .map(|r| r.route)
            .collect();
        assert_eq!(
            seen, contract_routes,
            "RESOURCE_OP_ROUTES and ha_config::HTTP_UI_OP_CONTRACT_TABLE must stay in 1:1 bijection"
        );
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .to_path_buf();
        let perm_path = repo_root.join(".tables/permissions.md");
        let expected = ha_config::render_permissions_markdown();
        if std::env::var("HA_SYNC_TABLES").as_deref() == Ok("1") {
            std::fs::write(&perm_path, &expected).expect("write .tables/permissions.md");
        }
        let on_disk = std::fs::read_to_string(&perm_path).expect("read .tables/permissions.md");
        assert_eq!(
            on_disk, expected,
            "`.tables/permissions.md` drifted from `ha_config::op_contract_table` (run with HA_SYNC_TABLES=1 to sync)"
        );
    }

    async fn decode_resp(resp: Response) -> (StatusCode, Value) {
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let val: Value = serde_json::from_slice(&bytes).unwrap();
        (status, val)
    }

    #[tokio::test]
    async fn unified_ticket_and_bug_resource_ops_and_form_validation_work_end_to_end() {
        let dir = std::env::temp_dir().join(format!(
            "ha-res-op-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("proj");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.join("data")),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let ws = rt.create_workspace("op-ws", &proj_dir.to_string_lossy());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let st = AppState {
            runtime: Arc::clone(&rt),
            ui_root: None,
            auth: Arc::new(crate::auth::AllowAllPolicy),
        };

        let (st_bad, _) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("agent".into(), explicit_key.clone())),
                Json(json!({
                    "op": "add_ticket",
                    "kind": "bogus_unknown_kind",
                    "title": "Invalid ticket kind"
                })),
            )
            .await,
        )
        .await;
        assert_eq!(st_bad, StatusCode::BAD_REQUEST);

        let (st_feat, body_feat) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("agent".into(), explicit_key.clone())),
                Json(json!({
                    "op": "add_ticket",
                    "kind": "feature",
                    "title": "Unanchored feature allowed preflight",
                    "assigneeAgentKey": explicit_key
                })),
            )
            .await,
        )
        .await;
        assert_eq!(st_feat, StatusCode::OK, "{}", body_feat);

        let (st_ok, body_ok) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("agent".into(), explicit_key.clone())),
                Json(json!({
                    "op": "add_ticket",
                    "kind": "simple",
                    "title": "Check prompt cache stats",
                    "description": "Read-only verification",
                    "assigneeAgentKey": explicit_key
                })),
            )
            .await,
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK);
        let tkt_id = body_ok["ticket"]["ticketId"].as_str().unwrap().to_string();
        let ops = body_ok["ticket"]["availableOperations"].as_array().unwrap();
        assert!(ops.iter().any(|o| o["op"] == "triage" && o["enabled"] == true));
        assert!(ops.iter().any(|o| o["op"] == "audit" && o["enabled"] == true));

        let (st_tri, body_tri) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("ticket".into(), tkt_id.clone())),
                Json(json!({ "op": "triage", "note": "triaged via form" })),
            )
            .await,
        )
        .await;
        assert_eq!(st_tri, StatusCode::OK);
        assert_eq!(body_tri["ticket"]["status"], "triaged");

        let (st_res, body_res) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("ticket".into(), tkt_id.clone())),
                Json(json!({ "op": "resolve", "resolution": "verified cache prefix" })),
            )
            .await,
        )
        .await;
        assert_eq!(st_res, StatusCode::OK);
        assert_eq!(body_res["ticket"]["status"], "resolved");

        let bug = rt
            .create_bug(
                Some(&proj_id),
                ha_types::BugKind::Bug,
                "Bug op route check",
                "desc",
                Some("p1"),
                Some("user"),
                vec![],
                vec![],
                "user",
            )
            .unwrap();
        let (st_bup, _) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("bug".into(), bug.bug_id.clone())),
                Json(json!({ "op": "update", "status": "closed", "resolution": "done" })),
            )
            .await,
        )
        .await;
        assert_eq!(st_bup, StatusCode::OK);

        let (st_bre, body_bre) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("bug".into(), bug.bug_id.clone())),
                Json(json!({ "op": "reopen", "reason": "regression" })),
            )
            .await,
        )
        .await;
        assert_eq!(st_bre, StatusCode::OK);
        assert_eq!(body_bre["bug"]["status"], "reopened");

        // Workspace, Project, Bug create, Memory flush, and System power-mode unified /api/op end-to-end
        let ws2_dir = dir.join("ws2");
        std::fs::create_dir_all(&ws2_dir).unwrap();
        let (st_wsc, body_wsc) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("workspace".into(), "new".into())),
                Json(json!({
                    "op": "create",
                    "name": "Unified Op WS",
                    "cwd": ws2_dir.to_string_lossy()
                })),
            )
            .await,
        )
        .await;
        assert_eq!(st_wsc, StatusCode::OK);
        let ws2_id = body_wsc["workspace"]["id"].as_str().unwrap().to_string();

        let (st_wsu, body_wsu) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("workspace".into(), ws2_id.clone())),
                Json(json!({ "op": "update", "name": "Renamed Unified WS" })),
            )
            .await,
        )
        .await;
        assert_eq!(st_wsu, StatusCode::OK);
        assert_eq!(body_wsu["workspace"]["name"], "Renamed Unified WS");

        let (st_pjc, body_pjc) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("workspace".into(), ws2_id.clone())),
                Json(json!({ "op": "create_project", "name": "SubProj B6" })),
            )
            .await,
        )
        .await;
        assert_eq!(st_pjc, StatusCode::OK);
        let p2_id = body_pjc["id"].as_str().unwrap().to_string();

        let (st_pju, body_pju) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("project".into(), p2_id.clone())),
                Json(json!({ "op": "update", "name": "Renamed SubProj B6" })),
            )
            .await,
        )
        .await;
        assert_eq!(st_pju, StatusCode::OK);
        assert_eq!(body_pju["project"]["name"], "Renamed SubProj B6");

        let (st_bgc, body_bgc) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("bug".into(), "new".into())),
                Json(json!({
                    "op": "create",
                    "projectId": p2_id,
                    "kind": "bug",
                    "title": "Unified bug.create route check",
                    "description": "Created via /api/op/bug/new",
                    "severity": "p2"
                })),
            )
            .await,
        )
        .await;
        assert_eq!(st_bgc, StatusCode::OK);
        assert_eq!(body_bgc["ok"], true);
        assert_eq!(body_bgc["bug"]["title"], "Unified bug.create route check");

        let (st_memf, body_memf) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("memory".into(), "global".into())),
                Json(json!({ "op": "flush_rejection_reflection" })),
            )
            .await,
        )
        .await;
        assert_eq!(st_memf, StatusCode::OK);
        assert_eq!(body_memf["ok"], true);

        let (st_pwr, body_pwr) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("system".into(), "local".into())),
                Json(json!({
                    "op": "set_power_mode",
                    "enabled": true,
                    "maxConcurrentTasks": 2,
                    "memorySoftLimitMb": 512,
                    "cpuSoftLimitPct": 90.0,
                    "gpuSoftLimitPct": 90.0,
                    "keepAliveHeartbeatMs": 15000,
                    "pauseBackgroundPatrols": true
                })),
            )
            .await,
        )
        .await;
        assert_eq!(st_pwr, StatusCode::OK);
        assert_eq!(body_pwr["powerMode"]["enabled"], true);

        let (st_pjd, _) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("project".into(), p2_id)),
                Json(json!({ "op": "delete" })),
            )
            .await,
        )
        .await;
        assert_eq!(st_pjd, StatusCode::OK);

        let (st_wsd, _) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("workspace".into(), ws2_id)),
                Json(json!({ "op": "delete" })),
            )
            .await,
        )
        .await;
        assert_eq!(st_wsd, StatusCode::OK);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
