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
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

type RouteFuture = Pin<Box<dyn Future<Output = Response> + Send>>;
type ResourceOpHandler = fn(AppState, String, Value) -> RouteFuture;

pub struct ResourceOpRouteRow {
    pub route: &'static str,
    pub guard: &'static str,
    pub handler: ResourceOpHandler,
}

const fn op_row(
    route: &'static str,
    guard: &'static str,
    handler: ResourceOpHandler,
) -> ResourceOpRouteRow {
    ResourceOpRouteRow {
        route,
        guard,
        handler,
    }
}

fn sync_resp(f: impl FnOnce() -> Response) -> RouteFuture {
    let resp = f();
    Box::pin(async move { resp })
}

fn req_str<'a>(body: &'a Value, key: &str) -> Result<&'a str, String> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing required `{key}` field"))
}

fn opt_str<'a>(body: &'a Value, key: &str) -> Option<&'a str> {
    body.get(key).and_then(Value::as_str)
}

fn str_vec(body: &Value, key: &str) -> Vec<String> {
    body.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::trim))
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn op_task_stop(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let reason = opt_str(&body, "reason").unwrap_or("operator-stop").to_string();
        super::json_ok_or_bad_request(st.runtime.stop_task(&id, &reason).await.map(|t| json!(t)))
    })
}

fn op_task_resume(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_ok_or_bad_request(
            st.runtime
                .resume_task_by_actor(&id, "user")
                .map(|t| json!({ "ok": true, "task": compact_projected_task(t) })),
        )
    })
}

fn op_task_reopen(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_ok_or_bad_request(
            st.runtime
                .reopen_task_by_actor(&id, "user")
                .map(|t| json!({ "ok": true, "task": compact_projected_task(t) })),
        )
    })
}

fn op_task_close(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let actor = match req_str(&body, "actor") {
            Ok(a) => a,
            Err(_) => {
                return super::json_ok_or_bad_request::<&str>(Err(
                    "missing required `actor` field for task/close",
                ))
            }
        };
        super::json_ok_or_bad_request(
            st.runtime
                .close_task_by_actor(&id, actor, opt_str(&body, "note"))
                .map(|t| json!({ "ok": true, "task": compact_projected_task(t) })),
        )
    })
}

fn op_task_archive(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_ok_or_bad_request(
            st.runtime
                .set_task_archived(&id, true)
                .map(|t| json!({ "ok": true, "task": compact_projected_task(t) })),
        )
    })
}

fn op_task_unarchive(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_ok_or_bad_request(
            st.runtime
                .set_task_archived(&id, false)
                .map(|t| json!({ "ok": true, "task": compact_projected_task(t) })),
        )
    })
}

fn op_task_remove(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| {
        let ok = st.runtime.remove_task_entry(&id);
        Json(json!({ "ok": ok, "taskId": id })).into_response()
    })
}

fn op_task_inspect_stall(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let target = match req_str(&body, "target") {
            Ok(t) => t,
            Err(_) => {
                return super::json_ok_or_bad_request::<&str>(Err(
                    "missing required `target` field for task/inspect_stall",
                ))
            }
        };
        super::json_ok_or_bad_request(st.runtime.dispatch_stall_inspection(&id, target))
    })
}

fn op_task_audit(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let anchored = st.runtime.resolve_bug_ids_for_task(&id);
        super::json_created_or_bad_request(
            st.runtime
                .create_task_audit(&id, opt_str(&body, "focus"))
                .map(|task| json!({ "ok": true, "task": task, "anchoredBugIds": anchored })),
        )
    })
}

fn op_task_batch_review(st: AppState, _id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let task_ids = str_vec(&body, "taskIds");
        super::json_created_or_bad_request(
            st.runtime
                .batch_review_completed_tasks(&task_ids, opt_str(&body, "focus")),
        )
    })
}

fn op_task_audit_rework(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_created_or_bad_request(
            st.runtime
                .create_audit_rework_task(&id, opt_str(&body, "note"))
                .map(|task| json!({ "ok": true, "task": task })),
        )
    })
}

fn op_task_approve(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let decision = opt_str(&body, "decision").unwrap_or("").to_string();
        let actor = opt_str(&body, "actor").unwrap_or("human").to_string();
        let note = opt_str(&body, "note").map(String::from);
        match st
            .runtime
            .resolve_task_approval_decision(
                &id,
                &decision,
                &actor,
                note.as_deref(),
                ApprovalChannel::Human,
            )
            .await
        {
            Ok(resolution) => Json(json!({
                "ok": matches!(resolution.outcome, ApprovalOutcome::Approved),
                "decision": resolution.outcome.decision_label(),
                "capability": resolution.outcome.refused_capability(),
                "task": resolution.task,
            }))
            .into_response(),
            Err(err) => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": err.to_string() })),
            )
                .into_response(),
        }
    })
}

fn op_task_approval_audit(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| super::json_ok_or_bad_request(st.runtime.start_approval_independent_audit(&id)))
}

fn op_task_checkpoint_edit(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let ckpt_id = match req_str(&body, "ckptId") {
            Ok(c) => c,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        super::json_ok_or_bad_request(
            st.runtime
                .edit_checkpoint(
                    &id,
                    ckpt_id,
                    opt_str(&body, "title"),
                    opt_str(&body, "summary"),
                    opt_str(&body, "detail"),
                )
                .map(|t| json!({ "ok": true, "task": compact_projected_task(t) })),
        )
    })
}

fn op_task_checkpoint_remove(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let ckpt_id = match req_str(&body, "ckptId") {
            Ok(c) => c,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        super::json_ok_or_bad_request(
            st.runtime
                .remove_checkpoint(&id, ckpt_id)
                .map(|t| json!({ "ok": true, "task": compact_projected_task(t) })),
        )
    })
}

fn op_bug_dispatch_ticket(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let actor = opt_str(&body, "actor")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("user");
        super::json_ok_or_bad_request(st.runtime.dispatch_bugs_to_explicit(&[id], actor))
    })
}

fn op_bug_dispatch_batch(st: AppState, _id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let mut bug_ids = str_vec(&body, "bugIds");
        if bug_ids.is_empty() {
            if let Ok(single) = req_str(&body, "bugId") {
                bug_ids.push(single.to_string());
            }
        }
        let actor = opt_str(&body, "actor")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("user");
        super::json_ok_or_bad_request(st.runtime.dispatch_bugs_to_explicit(&bug_ids, actor))
    })
}

fn parse_ticket_status_strict(raw: &str) -> Result<ha_types::TicketStatus, String> {
    let norm = raw.trim().to_ascii_lowercase();
    match serde_json::from_value::<ha_types::TicketStatus>(Value::String(norm)) {
        Ok(ha_types::TicketStatus::Unknown) | Err(_) => {
            Err(format!("unknown ticket status: `{raw}`"))
        }
        Ok(st) => Ok(st),
    }
}

fn op_ticket_triage(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_ok_or_bad_request(
            st.runtime
                .update_structured_ticket(
                    &id,
                    "user",
                    Some(ha_types::TicketStatus::Triaged),
                    None,
                    opt_str(&body, "note"),
                )
                .map(|rec| json!({ "ok": true, "ticket": st.runtime.project_single_ticket(&rec) })),
        )
    })
}

fn op_ticket_start_progress(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_ok_or_bad_request(
            st.runtime
                .update_structured_ticket(
                    &id,
                    "user",
                    Some(ha_types::TicketStatus::InProgress),
                    opt_str(&body, "linkedTaskId"),
                    opt_str(&body, "note"),
                )
                .map(|rec| json!({ "ok": true, "ticket": st.runtime.project_single_ticket(&rec) })),
        )
    })
}

fn op_ticket_update(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let status = match opt_str(&body, "status").map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => match parse_ticket_status_strict(raw) {
                Ok(st_val) => Some(st_val),
                Err(msg) => return super::json_ok_or_bad_request::<String>(Err(msg)),
            },
            None => None,
        };
        super::json_ok_or_bad_request(
            st.runtime
                .update_structured_ticket(
                    &id,
                    "user",
                    status,
                    opt_str(&body, "linkedTaskId"),
                    opt_str(&body, "note"),
                )
                .map(|rec| json!({ "ok": true, "ticket": st.runtime.project_single_ticket(&rec) })),
        )
    })
}

fn op_ticket_resolve(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let Some(resolution) = body
            .get("resolution")
            .or_else(|| body.get("summary"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return super::json_ok_or_bad_request::<&str>(Err(
                "missing required `resolution` field for ticket/resolve",
            ));
        };
        super::json_ok_or_bad_request(
            st.runtime
                .resolve_or_reject_ticket(&id, "user", false, resolution)
                .map(|rec| json!({ "ok": true, "ticket": st.runtime.project_single_ticket(&rec) })),
        )
    })
}

fn op_ticket_reject(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let Some(reason) = body
            .get("reason")
            .or_else(|| body.get("resolution"))
            .or_else(|| body.get("summary"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return super::json_ok_or_bad_request::<&str>(Err(
                "missing required `reason` field for ticket/reject",
            ));
        };
        super::json_ok_or_bad_request(
            st.runtime
                .resolve_or_reject_ticket(&id, "user", true, reason)
                .map(|rec| json!({ "ok": true, "ticket": st.runtime.project_single_ticket(&rec) })),
        )
    })
}

fn op_ticket_audit(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_created_or_bad_request(
            st.runtime
                .create_ticket_audit(&id, opt_str(&body, "focus"))
                .map(|task| json!({ "ok": true, "task": task })),
        )
    })
}

fn op_bug_reopen(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let reason = match req_str(&body, "reason") {
            Ok(r) => r,
            Err(_) => {
                return super::json_ok_or_bad_request::<&str>(Err(
                    "missing required `reason` field for bug/reopen",
                ))
            }
        };
        let source = opt_str(&body, "source").or(Some("user"));
        super::json_ok_or_bad_request(
            st.runtime
                .reopen_bug(&id, reason, opt_str(&body, "evidence"), source, "user")
                .map(|bug| {
                    let ops = ha_operators::fsm::enabled_bug_operations(&bug);
                    json!({ "ok": true, "bug": super::attach_available_ops(json!(bug), ops) })
                }),
        )
    })
}

fn op_bug_review(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_ok_or_bad_request(
            st.runtime
                .create_bug_review_task(&id, opt_str(&body, "focus"))
                .map(|task| json!({ "ok": true, "task": task })),
        )
    })
}

fn op_bug_update(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let status = match opt_str(&body, "status").map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => match ha_types::BugStatus::parse_loose(raw) {
                Some(st_val) => Some(st_val),
                None => {
                    return super::json_ok_or_bad_request::<String>(Err(format!(
                        "unknown bug status: `{raw}`"
                    )))
                }
            },
            None => None,
        };
        super::json_ok_or_bad_request(
            st.runtime
                .update_bug(
                    &id,
                    status,
                    opt_str(&body, "note"),
                    opt_str(&body, "evidence"),
                    opt_str(&body, "resolution"),
                    opt_str(&body, "linkedTicketId"),
                    "user",
                )
                .map(|bug| {
                    let ops = ha_operators::fsm::enabled_bug_operations(&bug);
                    json!({ "ok": true, "bug": super::attach_available_ops(json!(bug), ops) })
                }),
        )
    })
}

fn wrap_design_resp<E: std::fmt::Display>(res: Result<ha_types::DesignSession, E>) -> Response {
    super::json_ok_or_bad_request(
        res.map(|s| json!({ "ok": true, "design": super::design::enrich_design_json(&s) })),
    )
}

fn op_design_create(st: AppState, _id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let input: ha_types::DesignCreateInput = match serde_json::from_value(body) {
            Ok(i) => i,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e.to_string())),
        };
        super::json_created_or_bad_request(
            st.runtime
                .create_design_session(input)
                .map(|s| json!({ "ok": true, "design": super::design::enrich_design_json(&s) })),
        )
    })
}

fn op_design_stop(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| wrap_design_resp(st.runtime.stop_design_session(&id)))
}

fn op_design_finalize(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| wrap_design_resp(st.runtime.finalize_design_session(&id)))
}

fn op_design_continue(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let extra = body.get("extraRounds").and_then(Value::as_u64).map(|n| n as u32);
        wrap_design_resp(
            st.runtime
                .continue_design_session(&id, extra, opt_str(&body, "guidance")),
        )
    })
}

fn op_design_interject(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let content = opt_str(&body, "content").unwrap_or("");
        wrap_design_resp(st.runtime.interject_design_session(&id, content))
    })
}

fn op_design_delete(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_ok_or_bad_request(
            st.runtime
                .delete_design_session(&id)
                .map(|()| json!({ "ok": true })),
        )
    })
}

fn op_design_deliver_ticket(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| super::json_ok_or_bad_request(st.runtime.deliver_design_to_ticket(&id)))
}

fn op_design_deliver_bug(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let kind = match req_str(&body, "kind") {
            Ok(k) => k,
            Err(_) => {
                return super::json_ok_or_bad_request::<&str>(Err(
                    "missing required `kind` field for design/deliver_bug",
                ))
            }
        };
        super::json_ok_or_bad_request(
            st.runtime
                .deliver_design_to_bug(&id, kind, opt_str(&body, "severity")),
        )
    })
}

fn op_design_update_participants(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let participants: Vec<ha_types::DesignParticipant> = match body
            .get("participants")
            .cloned()
            .ok_or_else(|| "missing required `participants` field".to_string())
            .and_then(|v| serde_json::from_value(v).map_err(|e| e.to_string()))
        {
            Ok(p) => p,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        wrap_design_resp(st.runtime.update_design_participants(&id, participants))
    })
}

fn op_memory_approve(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| {
        let ok = st.runtime.resolve_pending_memory(&id, true);
        Json(json!({ "ok": ok, "id": id, "status": "approved" })).into_response()
    })
}

fn op_memory_remove(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| {
        let ok = st.runtime.resolve_pending_memory(&id, false);
        if ok {
            st.runtime.schedule_rejection_habit_reflection(45);
        }
        Json(json!({ "ok": ok, "id": id, "status": "removed" })).into_response()
    })
}

fn op_memory_revise(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let comment = opt_str(&body, "comment").unwrap_or("").trim();
        let resp = match st.runtime.revise_pending_memory(&id, comment) {
            Ok(Some(task_id)) => {
                json!({ "ok": true, "id": id, "status": "revising", "taskId": task_id })
            }
            Ok(None) => json!({ "ok": false, "id": id, "error": "pending memory not found" }),
            Err(err) => json!({ "ok": false, "id": id, "error": err.to_string() }),
        };
        Json(resp).into_response()
    })
}

fn op_memory_review(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let auto_reject = body.get("autoReject").and_then(Value::as_bool).unwrap_or(false);
        match st.runtime.request_memory_independent_review(&id, auto_reject) {
            Ok(Some(res)) => (StatusCode::OK, Json(res)).into_response(),
            Ok(None) => (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": format!("pending memory not found: {id}") })),
            )
                .into_response(),
            Err(e) => super::json_ok_or_bad_request::<String>(Err(e.to_string())),
        }
    })
}

fn op_memory_reconcile_run(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let pid = opt_str(&body, "projectId")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let t = id.trim();
                if t.is_empty() || t == "all" || t == "global" {
                    None
                } else {
                    Some(t)
                }
            });
        super::json_ok_or_bad_request(st.runtime.start_memory_reconcile(pid))
    })
}

fn op_memory_conflict_resolve(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let action = opt_str(&body, "action").unwrap_or("").trim();
        match st
            .runtime
            .resolve_memory_reconcile_conflict(&id, action, opt_str(&body, "note"))
        {
            Ok(Some(res)) => (StatusCode::OK, Json(res)).into_response(),
            Ok(None) => (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": format!("reconcile conflict not found: {id}") })),
            )
                .into_response(),
            Err(e) => super::json_ok_or_bad_request::<String>(Err(e.to_string())),
        }
    })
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
                        let tid = it.get("taskId")?.as_str()?.to_string();
                        let dec = it.get("decision")?.as_str()?.to_string();
                        let note = it.get("note").and_then(Value::as_str).map(String::from);
                        Some((tid, dec, note))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Json(
            st.runtime
                .resolve_approval_inbox_batch(batch, &actor, ApprovalChannel::Human)
                .await,
        )
        .into_response()
    })
}

fn op_patrol_create(st: AppState, _id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let title = opt_str(&body, "title").unwrap_or("").to_string();
        let description = opt_str(&body, "description").unwrap_or("").to_string();
        let check_prompt = opt_str(&body, "checkPrompt").unwrap_or("").to_string();
        let project_id = opt_str(&body, "projectId")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
            .to_string();
        let deliver_to = opt_str(&body, "deliverToAgentKey").map(ToString::to_string);
        let runner_agent_key = ha_runtime::patrol_jobs::resolve_patrol_runner_from_args(
            &project_id,
            opt_str(&body, "runnerAgentKey"),
            body.get("independentPatrolAgent").and_then(Value::as_bool),
        );
        let created_by = opt_str(&body, "createdByAgent")
            .unwrap_or("user:console")
            .to_string();
        let enabled = body.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let schedule = match ha_runtime::patrol_jobs::parse_schedule_from_json(&body) {
            Ok(s) => s,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        super::json_ok_or_bad_request(
            st.runtime
                .create_patrol_job(ha_runtime::patrol_jobs::CreatePatrolJobParams {
                    project_id,
                    title,
                    description,
                    check_prompt,
                    schedule,
                    deliver_to_agent_key: deliver_to,
                    runner_agent_key,
                    created_by_agent: created_by,
                    enabled,
                })
                .map(|job| json!({ "ok": true, "job": job })),
        )
    })
}

fn op_patrol_update(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let has_schedule_field = body.get("scheduleKind").is_some()
            || body.get("intervalMinutes").is_some()
            || body.get("timeOfDay").is_some()
            || body.get("weekdays").is_some()
            || body.get("timezone").is_some()
            || body.get("schedule").is_some();
        let schedule_opt = if has_schedule_field {
            match ha_runtime::patrol_jobs::parse_schedule_from_json(&body) {
                Ok(s) => Some(s),
                Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
            }
        } else {
            None
        };
        let existing_pid = st
            .runtime
            .get_patrol_job(&id)
            .map(|j| j.project_id)
            .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string());
        let runner_agent_key = ha_runtime::patrol_jobs::resolve_patrol_runner_from_args(
            &existing_pid,
            opt_str(&body, "runnerAgentKey"),
            body.get("independentPatrolAgent").and_then(Value::as_bool),
        );
        super::json_ok_or_bad_request(
            st.runtime
                .update_patrol_job(
                    &id,
                    ha_runtime::patrol_jobs::UpdatePatrolJobParams {
                        title: opt_str(&body, "title").map(ToString::to_string),
                        description: opt_str(&body, "description").map(ToString::to_string),
                        check_prompt: opt_str(&body, "checkPrompt").map(ToString::to_string),
                        schedule: schedule_opt,
                        deliver_to_agent_key: opt_str(&body, "deliverToAgentKey")
                            .map(ToString::to_string),
                        runner_agent_key,
                        enabled: body.get("enabled").and_then(Value::as_bool),
                        check_state: body
                            .get("checkState")
                            .and_then(|v| serde_json::from_value(v.clone()).ok()),
                        action_items: body
                            .get("actionItems")
                            .and_then(|v| serde_json::from_value(v.clone()).ok()),
                    },
                )
                .map(|job| json!({ "ok": true, "job": job })),
        )
    })
}

fn op_patrol_trigger(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| super::json_ok_or_bad_request(st.runtime.trigger_patrol_job(&id, true)))
}

fn op_patrol_delete(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_ok_or_bad_request(
            st.runtime
                .delete_patrol_job(&id)
                .map(|ok| json!({ "ok": ok, "jobId": id })),
        )
    })
}

fn op_project_review(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_ok_or_bad_request(
            st.runtime
                .create_project_code_review_task(&id, opt_str(&body, "focus"))
                .map(|task| json!({ "ok": true, "task": task })),
        )
    })
}

fn op_project_pause(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let paused = body.get("paused").and_then(Value::as_bool).unwrap_or(false);
        let res = if paused {
            st.runtime.pause_project(&id).await
        } else {
            st.runtime.resume_project(&id)
        };
        Json(res).into_response()
    })
}

fn op_project_concurrency(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let high = body.get("highConcurrency").and_then(Value::as_bool);
        let max_c = body
            .get("maxConcurrency")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok());
        let updated = st.runtime.set_project_concurrency(&id, high, max_c);
        Json(json!({
            "projectId": id,
            "concurrency": updated,
            "globalMaxConcurrency": st.runtime.max_concurrent_tasks(),
        }))
        .into_response()
    })
}

fn op_agent_pause(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let paused = body.get("paused").and_then(Value::as_bool).unwrap_or(false);
        let res = if paused {
            st.runtime.pause_agent(&id).await
        } else {
            st.runtime.resume_agent(&id)
        };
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
        let ok = st.runtime.set_agent_live(&id, live);
        Json(json!({ "ok": ok, "agentKey": id, "live": live })).into_response()
    })
}

fn op_agent_add_path(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let path = match req_str(&body, "path") {
            Ok(p) => p,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        super::json_ok_or_bad_request(
            st.runtime
                .add_agent_allowed_path(&id, path)
                .map(|paths| json!({ "ok": true, "allowedPaths": paths })),
        )
    })
}

fn op_agent_remove_path(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let path = match req_str(&body, "path") {
            Ok(p) => p,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        super::json_ok_or_bad_request(
            st.runtime
                .remove_agent_allowed_path(&id, path)
                .map(|paths| json!({ "ok": true, "allowedPaths": paths })),
        )
    })
}

fn op_agent_session_remove(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let seq = body.get("seq").and_then(Value::as_u64).unwrap_or(0);
        let ok = st.runtime.remove_chat_seq(&id, seq);
        Json(json!({ "ok": ok, "seq": seq })).into_response()
    })
}

fn op_agent_session_fork(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let seq = body.get("seq").and_then(Value::as_u64).unwrap_or(0);
        let ok = st.runtime.fork_chat_from_seq(&id, seq);
        Json(json!({ "ok": ok, "seq": seq })).into_response()
    })
}

fn op_agent_session_rerun(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let seq = body.get("seq").and_then(Value::as_u64).unwrap_or(0);
        let input = opt_str(&body, "input").unwrap_or("").to_string();
        let _ = st.runtime.remove_chat_seq(&id, seq);
        super::json_ok_or_bad_request(
            st.runtime
                .receive_chat(&input, Some(&id), None, Vec::new())
                .await
                .map(|val| {
                    let _ = st.runtime.record_successful_request();
                    val
                }),
        )
    })
}

fn op_agent_add_board(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let item = opt_str(&body, "item").unwrap_or("");
        let ok = st.runtime.add_project_board_item(&id, item, false);
        Json(json!({ "ok": ok })).into_response()
    })
}

fn op_agent_add_ticket(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let proj_id = ha_types::project_id_from_agent_key(&id);
        let target_proj = if proj_id.is_empty() {
            ha_types::DEFAULT_GLOBAL_PROJECT_ID
        } else {
            proj_id
        };
        let title = opt_str(&body, "title")
            .or_else(|| opt_str(&body, "ticket"))
            .map(str::trim)
            .unwrap_or("");
        if title.is_empty() {
            return super::json_ok_or_bad_request::<&str>(Err("工单标题（title）不能为空"));
        }
        let description = opt_str(&body, "description")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(title);
        let kind = opt_str(&body, "kind")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("simple");
        let policy = match ha_operators::fsm::classify_ticket_dispatch_kind(kind) {
            Ok(p) => p,
            Err(msg) => return super::json_ok_or_bad_request::<String>(Err(msg)),
        };
        let normalized_bug_ids = str_vec(&body, "bugIds");
        if policy.require_bug_ids && normalized_bug_ids.is_empty() {
            return super::json_ok_or_bad_request::<String>(Err(format!(
                "派发契约拒绝：工程类 Ticket（kind=`{kind}`）必须关联至少一个 Bug/Feature 单号（bugIds）。"
            )));
        }
        let requested_assignee = opt_str(&body, "assigneeAgentKey")
            .map(str::trim)
            .filter(|s| !s.is_empty());
        super::json_ok_or_bad_request(
            st.runtime
                .create_structured_ticket_with_bugs(
                    target_proj,
                    kind,
                    title,
                    description,
                    requested_assignee,
                    "user",
                    None,
                    &normalized_bug_ids,
                )
                .map(|rec| {
                    json!({
                        "ok": true,
                        "ticket": st.runtime.project_single_ticket(&rec),
                    })
                }),
        )
    })
}

fn op_agent_comm(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let to_key = match req_str(&body, "toAgentKey") {
            Ok(k) => k,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        let msg_body = opt_str(&body, "body").unwrap_or("");
        let subject = opt_str(&body, "subject").unwrap_or("消息");
        super::json_ok_or_bad_request(
            st.runtime
                .send_agent_comm(&id, to_key, subject, msg_body)
                .map(|()| json!({ "ok": true })),
        )
    })
}

fn op_chat_queue_steer(st: AppState, id: String, _body: Value) -> RouteFuture {
    Box::pin(async move {
        super::json_ok_or_bad_request(
            st.runtime.promote_queued_prompt_to_steer(&id).await.map(|val| {
                let _ = st.runtime.record_successful_request();
                val
            }),
        )
    })
}

fn op_chat_queue_edit(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let text = opt_str(&body, "text").unwrap_or("");
        super::json_ok_or_bad_request(
            st.runtime
                .edit_queued_prompt(&id, text)
                .map(|item| json!({ "ok": true, "item": item })),
        )
    })
}

fn op_chat_queue_delete(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_ok_or_bad_request(
            st.runtime
                .delete_queued_prompt(&id)
                .map(|removed| json!({ "ok": true, "removed": removed })),
        )
    })
}

fn op_chat_queue_merge(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let agent_key = opt_str(&body, "agentKey")
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&id);
        let ids = str_vec(&body, "ids");
        super::json_ok_or_bad_request(
            st.runtime
                .merge_queued_prompts(agent_key, &ids, opt_str(&body, "text"))
                .map(|item| json!({ "ok": true, "item": item })),
        )
    })
}

fn op_node_update_nickname(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let nickname = opt_str(&body, "nickname").unwrap_or("");
        super::json_ok_or_bad_request(st.runtime.set_node_nickname(&id, nickname).map(|nicks| {
            json!({
                "ok": true,
                "nodeId": id,
                "nickname": nicks.get(&id).cloned(),
                "nicknames": nicks,
            })
        }))
    })
}

fn op_vault_save(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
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
        let entry = ha_operators::vault_op::MachineVaultEntry {
            device_key: key.clone(),
            label: opt_str(&body, "label").map(String::from).or(existing.label),
            username: opt_str(&body, "username").map(String::from).or(existing.username),
            sudo_password: opt_str(&body, "sudoPassword")
                .map(String::from)
                .or(existing.sudo_password),
            ssh_password: opt_str(&body, "sshPassword")
                .map(String::from)
                .or(existing.ssh_password),
            env_secrets: if env_secrets.is_empty() {
                existing.env_secrets
            } else {
                env_secrets
            },
            updated_at: Some(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs().to_string())
                    .unwrap_or_else(|_| "0".into()),
            ),
        };
        store.machines.insert(key.clone(), entry);
        match ha_operators::vault_op::save_machine_vault(st.runtime.data_root(), &store) {
            Ok(()) => Json(json!({
                "ok": true,
                "deviceKey": key,
                "entries": ha_operators::vault_op::list_vault_entries_redacted(&store),
            }))
            .into_response(),
            Err(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": err })),
            )
                .into_response(),
        }
    })
}

fn op_vault_delete(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| {
        let mut store = ha_operators::vault_op::load_machine_vault(st.runtime.data_root());
        let removed = store.machines.remove(id.trim()).is_some();
        match ha_operators::vault_op::save_machine_vault(st.runtime.data_root(), &store) {
            Ok(()) => Json(json!({
                "ok": true,
                "removed": removed,
                "entries": ha_operators::vault_op::list_vault_entries_redacted(&store),
            }))
            .into_response(),
            Err(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": err })),
            )
                .into_response(),
        }
    })
}

fn op_daemon_permission_activate(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let perm_id = opt_str(&body, "id").unwrap_or(&id);
        super::json_ok_or_bad_request(crate::daemon::activate_daemon_permission(
            st.runtime.data_root(),
            perm_id,
        ))
    })
}

fn op_daemon_permissions_complete(st: AppState, _id: String, _body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_ok_or_bad_request(crate::daemon::complete_daemon_permissions_setup(
            st.runtime.data_root(),
        ))
    })
}

fn op_daemon_restart(st: AppState, _id: String, _body: Value) -> RouteFuture {
    Box::pin(async move {
        let freeze = st
            .runtime
            .freeze_for_graceful_restart("manual_daemon_restart", 3000)
            .await;
        let mut restart = crate::daemon::trigger_daemon_self_restart();
        if let Some(obj) = restart.as_object_mut() {
            obj.insert("freeze".into(), freeze);
        }
        Json(restart).into_response()
    })
}

fn op_cluster_promote(st: AppState, _id: String, _body: Value) -> RouteFuture {
    sync_resp(|| {
        let env = st.runtime.promote_local_to_active_ceo();
        Json(json!({
            "ok": true,
            "cluster": st.runtime.cluster_status(),
            "handover": env,
        }))
        .into_response()
    })
}

fn op_qqbot_qr_start(st: AppState, _id: String, _body: Value) -> RouteFuture {
    Box::pin(async move { super::json_ok_or_bad_request(st.runtime.qqbot_start_qr_pair().await) })
}

fn op_qqbot_qr_cancel(st: AppState, _id: String, _body: Value) -> RouteFuture {
    sync_resp(|| Json(st.runtime.qqbot_cancel_qr_pair()).into_response())
}

fn op_qqbot_pair_code(st: AppState, _id: String, _body: Value) -> RouteFuture {
    Box::pin(async move {
        let port = st.runtime.gateway_port();
        let _ = st.runtime.qqbot_start_gateway(port).await;
        match st.runtime.qqbot_generate_pair_code() {
            Ok(v) => (StatusCode::OK, Json(v)).into_response(),
            Err(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": e })),
            )
                .into_response(),
        }
    })
}

fn op_qqbot_gateway_start(st: AppState, _id: String, _body: Value) -> RouteFuture {
    Box::pin(async move {
        let port = st.runtime.gateway_port();
        super::json_ok_or_bad_request(st.runtime.qqbot_start_gateway(port).await)
    })
}

fn op_qqbot_gateway_stop(st: AppState, _id: String, _body: Value) -> RouteFuture {
    sync_resp(|| Json(st.runtime.qqbot_stop_gateway()).into_response())
}

fn op_qqbot_select_bot(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let app_id = opt_str(&body, "appId").unwrap_or(&id).to_string();
        let port = st.runtime.gateway_port();
        super::json_ok_or_bad_request(st.runtime.qqbot_select_bot(&app_id, port).await)
    })
}

fn op_qqbot_remove_bot(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let app_id = opt_str(&body, "appId").unwrap_or(&id).to_string();
        let port = st.runtime.gateway_port();
        super::json_ok_or_bad_request(st.runtime.qqbot_remove_bot(&app_id, port).await)
    })
}

fn op_provider_delete(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| super::json_ok_or_bad_request(st.runtime.delete_provider_pool_entry(&id)))
}

fn op_provider_discover_models(st: AppState, _id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let req: ha_runtime::codex_oauth::ProviderDiscoverReq = match serde_json::from_value(body) {
            Ok(r) => r,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e.to_string())),
        };
        super::json_ok_or_bad_request(st.runtime.discover_provider_models(&req).await)
    })
}

fn op_provider_probe(st: AppState, _id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let req: ha_runtime::codex_oauth::ProviderProbeReq = match serde_json::from_value(body) {
            Ok(r) => r,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e.to_string())),
        };
        super::json_ok_or_bad_request(st.runtime.probe_provider(&req).await)
    })
}

fn op_provider_health_probe(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let target = opt_str(&body, "providerId")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                let t = id.trim();
                if t.is_empty() || t == "all" || t == "pool" {
                    None
                } else {
                    Some(t.to_string())
                }
            });
        if let Some(pid) = target {
            super::json_ok_or_bad_request(
                st.runtime.probe_provider_health_now(&pid).await.map(|health| {
                    json!({
                        "ok": true,
                        "providerId": pid,
                        "health": health,
                        "report": st.runtime.get_provider_health_report(),
                    })
                }),
            )
        } else {
            let probed = st.runtime.probe_all_providers_health().await;
            Json(json!({
                "ok": true,
                "probedCount": probed.len(),
                "report": st.runtime.get_provider_health_report(),
            }))
            .into_response()
        }
    })
}

fn op_provider_oauth_start(st: AppState, id: String, _body: Value) -> RouteFuture {
    Box::pin(async move {
        super::json_ok_or_bad_request(st.runtime.start_codex_oauth_browser_login(&id).await)
    })
}

fn op_provider_oauth_import_local(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| super::json_ok_or_bad_request(st.runtime.import_local_codex_oauth(&id)))
}

fn op_provider_oauth_disconnect(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| super::json_ok_or_bad_request(st.runtime.disconnect_codex_oauth(&id)))
}

fn op_stats_add_cache_pattern(st: AppState, _id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let scope = opt_str(&body, "scope").unwrap_or("");
        let target_key = opt_str(&body, "targetKey").unwrap_or("");
        let reason = opt_str(&body, "reason").unwrap_or("");
        super::json_ok_or_bad_request(
            st.runtime
                .upsert_known_cache_pattern(scope, target_key, reason)
                .map(|item| json!({ "ok": true, "pattern": item })),
        )
    })
}

fn op_stats_remove_cache_pattern(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_ok_or_bad_request(
            st.runtime
                .remove_known_cache_pattern(&id)
                .map(|removed| json!({ "ok": true, "removed": removed })),
        )
    })
}

fn op_runtime_set_mode(st: AppState, _id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let mode: ha_types::SandboxMode = match body
            .get("mode")
            .cloned()
            .ok_or_else(|| "missing `mode`".to_string())
            .and_then(|v| serde_json::from_value(v).map_err(|e| e.to_string()))
        {
            Ok(m) => m,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        let updated = st.runtime.set_sandbox_mode(mode);
        Json(json!({ "ok": true, "sandboxMode": updated })).into_response()
    })
}

fn op_runtime_resolve_startup_gate(st: AppState, _id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let allow_inference = body
            .get("allowInference")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let gate = st.runtime.resolve_startup_inference_gate(allow_inference);
        Json(json!({
            "ok": true,
            "allowInference": allow_inference,
            "gate": gate,
        }))
        .into_response()
    })
}

fn op_runtime_stop_all(st: AppState, _id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let reason = opt_str(&body, "reason")
            .unwrap_or("global-emergency-brake")
            .to_string();
        Json(st.runtime.stop_all_reasoning(&reason).await).into_response()
    })
}

fn op_runtime_resume_all(st: AppState, _id: String, _body: Value) -> RouteFuture {
    Box::pin(async move { Json(st.runtime.resume_all_reasoning().await).into_response() })
}

fn op_runtime_stop_agent(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let agent_key = opt_str(&body, "agentKey").unwrap_or(&id).to_string();
        let reason = opt_str(&body, "reason")
            .unwrap_or("agent-cascade-stop")
            .to_string();
        Json(st.runtime.stop_agent_cascade(&agent_key, &reason).await).into_response()
    })
}

fn op_config_set_playground(st: AppState, _id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let raw = opt_str(&body, "playgroundDir").unwrap_or("");
        super::json_ok_or_bad_request(st.runtime.set_playground_dir(raw).map(|dir| {
            json!({
                "ok": true,
                "playgroundDir": dir.display().to_string(),
            })
        }))
    })
}

fn op_fs_open(st: AppState, _id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let raw_path = opt_str(&body, "path").unwrap_or("");
        let hint_cwd = opt_str(&body, "cwd");
        let Some(resolved) =
            super::system::resolve_doc_path_in_workspaces(&st, raw_path, hint_cwd)
        else {
            return Json(json!({
                "ok": false,
                "error": format!("未找到文档：{raw_path}"),
            }))
            .into_response();
        };
        let status = if cfg!(target_os = "macos") {
            std::process::Command::new("open").arg(&resolved).status()
        } else {
            std::process::Command::new("xdg-open").arg(&resolved).status()
        };
        let resp = match status {
            Ok(s) if s.success() => json!({ "ok": true, "path": resolved.display().to_string() }),
            Ok(s) => json!({ "ok": false, "error": format!("系统打开返回退出码：{s}") }),
            Err(err) => json!({ "ok": false, "error": format!("无法调用系统程序打开：{err}") }),
        };
        Json(resp).into_response()
    })
}

fn op_zterm_login(st: AppState, _id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let relay = opt_str(&body, "relayBaseUrl").map(ToString::to_string);
        let username = opt_str(&body, "username").unwrap_or("").to_string();
        let password = opt_str(&body, "password").unwrap_or("").to_string();
        match st
            .runtime
            .zterm_login(relay.as_deref(), &username, &password)
            .await
        {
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

// @table:routes protocol=http_resource_op module=http_api
pub static RESOURCE_OP_ROUTES: &[ResourceOpRouteRow] = &[
    op_row("task.stop", "live_task_only", op_task_stop),
    op_row("task.resume", "paused_or_resumable_only", op_task_resume),
    op_row("task.reopen", "terminal_task_only", op_task_reopen),
    op_row("task.close", "actor_required", op_task_close),
    op_row("task.archive", "closed_or_terminal_only", op_task_archive),
    op_row("task.unarchive", "archived_task_only", op_task_unarchive),
    op_row("task.remove", "human_ui_only", op_task_remove),
    op_row("task.inspect_stall", "target_required", op_task_inspect_stall),
    op_row("task.audit", "human_ui_only", op_task_audit),
    op_row("task.batch_review", "human_ui_only", op_task_batch_review),
    op_row("task.audit_rework", "human_ui_only", op_task_audit_rework),
    op_row("task.approve", "human_channel_only", op_task_approve),
    op_row("task.approval_audit", "human_ui_only", op_task_approval_audit),
    op_row("task.checkpoint_edit", "ckpt_id_required", op_task_checkpoint_edit),
    op_row("task.checkpoint_remove", "ckpt_id_required", op_task_checkpoint_remove),
    op_row("ticket.triage", "ticket_fsm_gate", op_ticket_triage),
    op_row("ticket.start_progress", "ticket_fsm_gate", op_ticket_start_progress),
    op_row("ticket.update", "ticket_fsm_gate", op_ticket_update),
    op_row("ticket.resolve", "ticket_fsm_gate", op_ticket_resolve),
    op_row("ticket.reject", "ticket_fsm_gate", op_ticket_reject),
    op_row("ticket.audit", "human_ui_only", op_ticket_audit),
    op_row("bug.reopen", "reason_required", op_bug_reopen),
    op_row("bug.review", "human_ui_only", op_bug_review),
    op_row("bug.audit", "human_ui_only", op_bug_review),
    op_row("bug.dispatch_ticket", "human_ui_only", op_bug_dispatch_ticket),
    op_row("bug.dispatch_batch", "human_ui_only", op_bug_dispatch_batch),
    op_row("bug.update", "status_valid_only", op_bug_update),
    op_row("design.create", "human_ui_only", op_design_create),
    op_row("design.stop", "design_fsm_gate", op_design_stop),
    op_row("design.finalize", "design_fsm_gate", op_design_finalize),
    op_row("design.continue", "design_fsm_gate", op_design_continue),
    op_row("design.interject", "design_fsm_gate", op_design_interject),
    op_row("design.delete", "design_fsm_gate", op_design_delete),
    op_row("design.deliver_ticket", "design_fsm_gate", op_design_deliver_ticket),
    op_row("design.deliver_bug", "kind_required", op_design_deliver_bug),
    op_row("design.update_participants", "non_running_design_only", op_design_update_participants),
    op_row("memory.approve", "human_only_law", op_memory_approve),
    op_row("memory.remove", "human_only_law", op_memory_remove),
    op_row("memory.revise", "human_only_law", op_memory_revise),
    op_row("memory.review", "human_only_law", op_memory_review),
    op_row("memory.reconcile_run", "human_only_law", op_memory_reconcile_run),
    op_row("memory_conflict.resolve", "human_only_law", op_memory_conflict_resolve),
    op_row("approval_inbox.resolve", "human_channel_only", op_approval_inbox_resolve),
    op_row("patrol.create", "human_ui_only", op_patrol_create),
    op_row("patrol.update", "human_ui_only", op_patrol_update),
    op_row("patrol.trigger", "patrol_fsm_gate", op_patrol_trigger),
    op_row("patrol.delete", "human_ui_only", op_patrol_delete),
    op_row("project.review", "human_ui_only", op_project_review),
    op_row("project.pause", "human_ui_only", op_project_pause),
    op_row("project.concurrency", "human_ui_only", op_project_concurrency),
    op_row("agent.pause", "human_ui_only", op_agent_pause),
    op_row("agent.runtime", "human_ui_only", op_agent_runtime),
    op_row("agent.add_path", "path_required", op_agent_add_path),
    op_row("agent.remove_path", "path_required", op_agent_remove_path),
    op_row("agent.session_remove", "human_ui_only", op_agent_session_remove),
    op_row("agent.session_fork", "human_ui_only", op_agent_session_fork),
    op_row("agent.session_rerun", "human_ui_only", op_agent_session_rerun),
    op_row("agent.add_board", "human_ui_only", op_agent_add_board),
    op_row("agent.add_ticket", "human_ui_only", op_agent_add_ticket),
    op_row("agent.comm", "to_agent_required", op_agent_comm),
    op_row("chat_queue.steer", "queued_prompt_only", op_chat_queue_steer),
    op_row("chat_queue.edit", "queued_prompt_only", op_chat_queue_edit),
    op_row("chat_queue.delete", "queued_prompt_only", op_chat_queue_delete),
    op_row("chat_queue.merge", "queued_prompt_only", op_chat_queue_merge),
    op_row("node.update_nickname", "human_ui_only", op_node_update_nickname),
    op_row("vault.save", "human_only_law", op_vault_save),
    op_row("vault.delete", "human_only_law", op_vault_delete),
    op_row("daemon.permission_activate", "human_ui_only", op_daemon_permission_activate),
    op_row("daemon.permissions_complete", "human_ui_only", op_daemon_permissions_complete),
    op_row("daemon.restart", "human_ui_only", op_daemon_restart),
    op_row("cluster.promote", "human_ui_only", op_cluster_promote),
    op_row("qqbot.qr_start", "human_ui_only", op_qqbot_qr_start),
    op_row("qqbot.qr_cancel", "human_ui_only", op_qqbot_qr_cancel),
    op_row("qqbot.pair_code", "human_ui_only", op_qqbot_pair_code),
    op_row("qqbot.gateway_start", "human_ui_only", op_qqbot_gateway_start),
    op_row("qqbot.gateway_stop", "human_ui_only", op_qqbot_gateway_stop),
    op_row("qqbot.select_bot", "human_ui_only", op_qqbot_select_bot),
    op_row("qqbot.remove_bot", "human_ui_only", op_qqbot_remove_bot),
    op_row("provider.delete", "human_ui_only", op_provider_delete),
    op_row("provider.discover_models", "human_ui_only", op_provider_discover_models),
    op_row("provider.probe", "human_ui_only", op_provider_probe),
    op_row("provider.health_probe", "human_ui_only", op_provider_health_probe),
    op_row("provider.oauth_start", "human_ui_only", op_provider_oauth_start),
    op_row("provider.oauth_import_local", "human_ui_only", op_provider_oauth_import_local),
    op_row("provider.oauth_disconnect", "human_ui_only", op_provider_oauth_disconnect),
    op_row("stats.add_cache_pattern", "human_ui_only", op_stats_add_cache_pattern),
    op_row("stats.remove_cache_pattern", "human_ui_only", op_stats_remove_cache_pattern),
    op_row("runtime.set_mode", "human_ui_only", op_runtime_set_mode),
    op_row("runtime.resolve_startup_gate", "human_ui_only", op_runtime_resolve_startup_gate),
    op_row("runtime.stop_all", "human_ui_only", op_runtime_stop_all),
    op_row("runtime.resume_all", "human_ui_only", op_runtime_resume_all),
    op_row("runtime.stop_agent", "human_ui_only", op_runtime_stop_agent),
    op_row("config.set_playground", "human_ui_only", op_config_set_playground),
    op_row("fs.open", "human_ui_only", op_fs_open),
    op_row("zterm.login", "human_ui_only", op_zterm_login),
    op_row("zterm.logout", "human_ui_only", op_zterm_logout),
];

pub fn export_resource_op_routes_json() -> Value {
    Value::Array(
        RESOURCE_OP_ROUTES
            .iter()
            .map(|r| json!({ "route": r.route, "guard": r.guard }))
            .collect(),
    )
}

pub async fn post_resource_op(
    State(st): State<AppState>,
    AxumPath((resource, id)): AxumPath<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    let op = match req_str(&body, "op") {
        Ok(o) => o,
        Err(_) => return super::json_ok_or_bad_request::<&str>(Err("missing required `op` field")),
    };
    let route_key = format!("{resource}.{op}");
    match RESOURCE_OP_ROUTES
        .iter()
        .find(|row| row.route == route_key.as_str())
    {
        Some(row) => (row.handler)(st, id, body).await,
        None => super::json_ok_or_bad_request::<String>(Err(format!(
            "unsupported resource operation: {resource}/{op}"
        ))),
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

    /// Deterministic single-source renderer for `.tables/permissions.md` combining
    /// `ha_config::OPERATION_CONTRACT_TABLE`, architectural deny/ACP laws, and `RESOURCE_OP_ROUTES`.
    fn render_permissions_markdown() -> String {
        let mut out = String::from(
            "---\n\
             module: permissions\n\
             mode: generated\n\
             source_paths:\n\
             \x20 - crates/ha-config/src/op_contract_table.rs\n\
             \x20 - crates/ha-server/src/routes/resource_op.rs\n\
             \x20 - crates/ha-operators/src/fsm/turn_tool_policy_op.rs\n\
             \x20 - crates/ha-operators/src/fsm/task_fsm_op.rs\n\
             ---\n\
             # Role x Channel Permission Matrix\n\n\
             ## Permissions\n\n\
             | Actor | Channel | Target | Effect | Guard | Source |\n\
             | --- | --- | --- | --- | --- | --- |\n",
        );
        for row in ha_config::OPERATION_CONTRACT_TABLE {
            out.push_str(&format!(
                "| {} | agent | {} | allow | {} | {} |\n",
                row.permission.actor, row.name, row.permission.guard, row.permission.source
            ));
        }
        for (actor, ch, target, eff, guard, src) in [
            (
                "implicit",
                "agent",
                "task.close",
                "deny",
                "subagent_cannot_self_close",
                "crates/ha-config/src/op_contract_table.rs:1",
            ),
            (
                "implicit",
                "agent",
                "ask.user",
                "deny",
                "implicit_must_use_ask_agent",
                "crates/ha-operators/src/fsm/task_fsm_op.rs:341",
            ),
            (
                "auditor",
                "agent",
                "ask.agent",
                "deny",
                "readonly_auditor_isolation",
                "crates/ha-operators/src/fsm/turn_tool_policy_op.rs:68",
            ),
            (
                "memory",
                "agent",
                "filesystem.write",
                "deny",
                "memory_root_only",
                "crates/ha-config/src/op_contract_table.rs:1",
            ),
            (
                "external_acp",
                "acp",
                "task.create",
                "allow",
                "explicit_only_target_gate",
                "crates/ha-runtime/src/task_lifecycle/create.rs:1",
            ),
        ] {
            out.push_str(&format!(
                "| {actor} | {ch} | {target} | {eff} | {guard} | {src} |\n"
            ));
        }
        for row in RESOURCE_OP_ROUTES {
            out.push_str(&format!(
                "| human | http_ui | {} | allow | {} | crates/ha-server/src/routes/resource_op.rs:1 |\n",
                row.route, row.guard
            ));
        }
        out
    }

    #[test]
    fn resource_op_routes_are_unique_and_permissions_md_has_zero_drift() {
        let mut seen = BTreeSet::new();
        for row in RESOURCE_OP_ROUTES {
            assert!(
                seen.insert(row.route),
                "duplicate route `{}` in RESOURCE_OP_ROUTES",
                row.route
            );
        }
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .to_path_buf();
        let perm_path = repo_root.join(".tables/permissions.md");
        let expected = render_permissions_markdown();
        if std::env::var("HA_SYNC_TABLES").as_deref() == Ok("1") {
            std::fs::write(&perm_path, &expected).expect("write .tables/permissions.md");
        }
        let on_disk = std::fs::read_to_string(&perm_path).expect("read .tables/permissions.md");
        assert_eq!(
            on_disk, expected,
            "`.tables/permissions.md` drifted from `OPERATION_CONTRACT_TABLE` + `RESOURCE_OP_ROUTES` (run with HA_SYNC_TABLES=1 to sync)"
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

        // 1. Engineering Ticket form without bugIds must fail-closed (400 Bad Request)
        let (st_bad, body_bad) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("agent".into(), explicit_key.clone())),
                Json(json!({
                    "op": "add_ticket",
                    "kind": "feature",
                    "title": "Unanchored feature"
                })),
            )
            .await,
        )
        .await;
        assert_eq!(st_bad, StatusCode::BAD_REQUEST);
        assert!(body_bad["error"].as_str().unwrap_or("").contains("bugIds"));

        // 2. Simple Ticket form succeeds and returns FSM-computed availableOperations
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

        // 3. Unified /api/op/ticket/{id} triage + resolve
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

        // 4. Unified /api/op/bug/{id} update -> reopen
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

        let _ = std::fs::remove_dir_all(&dir);
    }
}
