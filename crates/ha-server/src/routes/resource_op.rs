//! Unified FSM-driven Resource Operation Endpoint: `POST /api/op/{resource}/{id}`.
//!
//! Single HTTP entry point for domain object & control-plane actions (`task`, `ticket`, `bug`,
//! `design`, `memory`, `memory_conflict`, `approval_inbox`, `patrol`, `project`, `agent`,
//! `chat_queue`, `node`, `vault`, `daemon`, `cluster`, `qqbot`, `provider`, `stats`, `runtime`,
//! `config`, `fs`, `zterm`), driven by the compile-time checked `RESOURCE_OP_CATALOG_ROWS`
//! bound once against `ha_ontology()` via `pipeline_runtime::catalog::{Catalog, Operation}` and
//! verified byte-for-byte against `.tables/permissions.md`.

use super::api::compact_projected_task;
use crate::AppState;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ha_runtime::OrchestrationGateway;
use ha_types::{ApprovalChannel, ApprovalOutcome};
use pipeline_runtime::catalog::{checked, Catalog, Operation};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;

type RouteFuture = Pin<Box<dyn Future<Output = Response> + Send>>;

pub type ResourceOpCall = (AppState, String, Value);

pub enum ResourceOpOutcome {
    Ready(Response),
    Future(RouteFuture),
}

fn sync_ok(res: Result<Value, impl std::fmt::Display>) -> ResourceOpOutcome {
    ResourceOpOutcome::Ready(super::json_ok_or_bad_request(res))
}

fn sync_created(res: Result<Value, impl std::fmt::Display>) -> ResourceOpOutcome {
    ResourceOpOutcome::Ready(super::json_created_or_bad_request(res))
}

fn sync_resp(resp: Response) -> ResourceOpOutcome {
    ResourceOpOutcome::Ready(resp)
}

fn async_op(fut: impl Future<Output = Response> + Send + 'static) -> ResourceOpOutcome {
    ResourceOpOutcome::Future(Box::pin(fut))
}

const fn op_row(
    route: &'static str,
    object: &'static str,
    via: Option<(&'static str, &'static str, &'static str)>,
    guard: &'static str,
    chip: fn(ResourceOpCall) -> ResourceOpOutcome,
) -> Operation<ResourceOpCall, ResourceOpOutcome> {
    Operation::new(route, &[], object, via, guard, chip)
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
    json!({ "ok": true, "bug": ha_operators::fsm::project_bug_with_ops(&bug) })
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

fn op_task_stop((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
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

fn op_task_resume((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.resume_task_by_actor(&id, "user").map(wrap_task))
}

fn op_task_reopen((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.reopen_task_by_actor(&id, "user").map(wrap_task))
}

fn delivery_outcome(body: &Value) -> Result<Option<ha_types::DeliveryOutcome>, String> {
    body.get("deliveryOutcome")
        .map(|v| {
            v.as_str()
                .and_then(ha_types::DeliveryOutcome::parse_loose)
                .ok_or_else(|| "invalid deliveryOutcome".to_string())
        })
        .transpose()
}

fn op_task_close((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let actor = req_str_msg(
            &body,
            "actor",
            "missing required `actor` field for task/close",
        )?;
        let outcome = match body.get("outcome") {
            None | Some(Value::Null) => "succeeded",
            Some(Value::String(s)) => s.as_str(),
            Some(_) => return Err("invalid non-string `outcome` for task/close".to_string()),
        };
        st.runtime
            .close_task_by_actor_with_result(&id, actor, outcome, opt_str(&body, "note"), delivery_outcome(&body)?)
            .map(wrap_task)
            .map_err(err_str)
    })())
}

fn op_task_archive((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.set_task_archived(&id, true).map(wrap_task))
}

fn op_task_unarchive((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.set_task_archived(&id, false).map(wrap_task))
}

fn op_task_remove((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_resp(Json(json!({ "ok": st.runtime.remove_task_entry(&id), "taskId": id })).into_response())
}

fn op_task_inspect_stall((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let target = req_str_msg(&body, "target", "missing required `target` field for task/inspect_stall")?;
        st.runtime.dispatch_stall_inspection(&id, target).map_err(err_str)
    })())
}

fn op_task_audit((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let anchored = st.runtime.resolve_bug_ids_for_task(&id);
    sync_created(
        st.runtime
            .create_task_audit(&id, opt_str(&body, "focus"))
            .map(|task| json!({ "ok": true, "task": task, "anchoredBugIds": anchored })),
    )
}

fn op_task_batch_review((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_created(
        st.runtime
            .batch_review_completed_tasks(&str_vec(&body, "taskIds"), opt_str(&body, "focus")),
    )
}

fn op_task_audit_rework((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_created(
        st.runtime
            .create_audit_rework_task(&id, opt_str(&body, "note"))
            .map(|task| json!({ "ok": true, "task": task })),
    )
}

fn op_task_switch_model((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let provider_id = opt_str(&body, "providerId");
    let model = opt_str(&body, "model").or_else(|| opt_str(&body, "modelOverride"));
    let reason = opt_str(&body, "reason");
    let resume = body
        .get("resume")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    sync_ok(
        st.runtime
            .switch_task_model(&id, "human:console", provider_id, model, reason, resume),
    )
}

fn op_task_approve((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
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

fn op_task_approval_audit((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.start_approval_independent_audit(&id))
}

fn op_task_checkpoint_edit((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let ckpt_id = req_str(&body, "ckptId")?;
        st.runtime
            .edit_checkpoint(&id, ckpt_id, opt_str(&body, "title"), opt_str(&body, "summary"), opt_str(&body, "detail"))
            .map(wrap_task)
            .map_err(err_str)
    })())
}

fn op_task_checkpoint_remove((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let ckpt_id = req_str(&body, "ckptId")?;
        st.runtime.remove_checkpoint(&id, ckpt_id).map(wrap_task).map_err(err_str)
    })())
}

// --- Ticket & Bug operations ---

fn parse_ticket_status_strict(raw: &str) -> Result<ha_types::TicketStatus, String> {
    match serde_json::from_value::<ha_types::TicketStatus>(Value::String(raw.trim().to_ascii_lowercase())) {
        Ok(ha_types::TicketStatus::Unknown) | Err(_) => Err(format!("unknown ticket status: `{raw}`")),
        Ok(st) => Ok(st),
    }
}

fn op_ticket_triage((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(
        st.runtime
            .update_structured_ticket(&id, "user", Some(ha_types::TicketStatus::Triaged), None, opt_str(&body, "note"))
            .map(|rec| json!({ "ok": true, "ticket": st.runtime.project_single_ticket(&rec) })),
    )
}

fn op_ticket_update((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let status = opt_trimmed(&body, "status").map(parse_ticket_status_strict).transpose()?;
        st.runtime
            .update_structured_ticket(&id, "user", status, opt_str(&body, "linkedTaskId"), opt_str(&body, "note"))
            .map(|rec| json!({ "ok": true, "ticket": st.runtime.project_single_ticket(&rec) }))
            .map_err(err_str)
    })())
}

fn finish_ticket_http(st: &AppState, id: &str, body: &Value, rejected: bool, keys: &[&str], err_msg: &str) -> Result<Value, String> {
    let text = keys.iter().find_map(|k| opt_trimmed(body, k)).ok_or_else(|| err_msg.to_string())?;
    ha_runtime::subjects::s3_commitment::settle_ticket_via_chip(
        &st.runtime,
        id,
        "user",
        rejected,
        text,
        delivery_outcome(body)?,
        true,
        None,
    )
    .map(|rec| json!({ "ok": true, "ticket": st.runtime.project_single_ticket(&rec) }))
    .map_err(err_str)
}

fn op_ticket_resolve((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(finish_ticket_http(&st, &id, &body, false, &["resolution", "summary"], "missing required `resolution` field for ticket/resolve"))
}

fn op_ticket_reject((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(finish_ticket_http(&st, &id, &body, true, &["reason", "resolution", "summary"], "missing required `reason` field for ticket/reject"))
}

fn op_ticket_audit((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_created(
        st.runtime
            .create_ticket_audit(&id, opt_str(&body, "focus"))
            .map(|task| json!({ "ok": true, "task": task })),
    )
}

fn op_bug_dispatch_ticket((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let actor = opt_trimmed(&body, "actor").unwrap_or("user");
    sync_ok(st.runtime.dispatch_bugs_to_explicit(&[id], actor))
}

fn op_bug_dispatch_batch((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    let mut bug_ids = str_vec(&body, "bugIds");
    if bug_ids.is_empty() {
        if let Ok(single) = req_str(&body, "bugId") {
            bug_ids.push(single.to_string());
        }
    }
    let actor = opt_trimmed(&body, "actor").unwrap_or("user");
    sync_ok(st.runtime.dispatch_bugs_to_explicit(&bug_ids, actor))
}

fn op_bug_reopen((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let reason = req_str_msg(&body, "reason", "missing required `reason` field for bug/reopen")?;
        let source = opt_str(&body, "source").or(Some("user"));
        st.runtime.reopen_bug(&id, reason, opt_str(&body, "evidence"), source, "user").map(wrap_bug).map_err(err_str)
    })())
}

fn op_bug_review((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(
        st.runtime
            .create_bug_review_task(&id, opt_str(&body, "focus"))
            .map(|task| json!({ "ok": true, "task": task })),
    )
}

fn op_bug_update((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let status = match opt_trimmed(&body, "status") {
            Some(raw) => Some(ha_types::BugStatus::parse_loose(raw).ok_or_else(|| format!("unknown bug status: `{raw}`"))?),
            None => None,
        };
        let discard = body.get("discard").and_then(Value::as_bool).unwrap_or(false);
        ha_runtime::subjects::s2_archive::update_bug_via_chip(
            &st.runtime,
            &id,
            status,
            opt_str(&body, "note"),
            opt_str(&body, "evidence"),
            opt_str(&body, "resolution"),
            opt_str(&body, "linkedTicketId"),
            discard,
            None,
            "user",
        )
        .map(wrap_bug)
        .map_err(err_str)
    })())
}

// --- Design operations ---

fn op_design_create((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_created((|| -> Result<Value, String> {
        st.runtime.create_design_session(parse_body(&body)?).map(wrap_design).map_err(err_str)
    })())
}

fn op_design_stop((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.stop_design_session(&id).map(wrap_design))
}

fn op_design_finalize((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.finalize_design_session(&id).map(wrap_design))
}

fn op_design_continue((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let extra = body.get("extraRounds").and_then(Value::as_u64).map(|n| n as u32);
    sync_ok(st.runtime.continue_design_session(&id, extra, opt_str(&body, "guidance")).map(wrap_design))
}

fn op_design_interject((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.interject_design_session(&id, opt_str(&body, "content").unwrap_or("")).map(wrap_design))
}

fn op_design_delete((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.delete_design_session(&id).map(|()| json!({ "ok": true })))
}

fn op_design_deliver_bug((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let kind = req_str_msg(&body, "kind", "missing required `kind` field for design/deliver_bug")?;
        st.runtime.deliver_design_to_bug(&id, kind, opt_str(&body, "severity")).map_err(err_str)
    })())
}

fn op_design_update_participants((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let raw = body.get("participants").ok_or_else(|| "missing required `participants` field".to_string())?;
        let participants: Vec<ha_types::DesignParticipant> = serde_json::from_value(raw.clone()).map_err(err_str)?;
        st.runtime.update_design_participants(&id, participants).map(wrap_design).map_err(err_str)
    })())
}

// --- Memory & Approval Inbox operations ---

fn op_memory_approve((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    let ok = ha_runtime::subjects::s8_knowledge_design::settle_memory_via_chip(&st.runtime, &id, true, true).is_ok();
    sync_resp(Json(json!({ "ok": ok, "id": id, "status": "approved" })).into_response())
}

fn op_memory_remove((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    let ok = ha_runtime::subjects::s8_knowledge_design::settle_memory_via_chip(&st.runtime, &id, false, true).is_ok();
    if ok {
        st.runtime.schedule_rejection_habit_reflection(45);
    }
    sync_resp(Json(json!({ "ok": ok, "id": id, "status": "removed" })).into_response())
}

fn op_memory_revise((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let comment = opt_str(&body, "comment").unwrap_or("").trim();
    let resp = match st.runtime.revise_pending_memory(&id, comment) {
        Ok(Some(task_id)) => json!({ "ok": true, "id": id, "status": "revising", "taskId": task_id }),
        Ok(None) => json!({ "ok": false, "id": id, "error": "pending memory not found" }),
        Err(err) => json!({ "ok": false, "id": id, "error": err.to_string() }),
    };
    sync_resp(Json(resp).into_response())
}

fn op_memory_review((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let auto_reject = body.get("autoReject").and_then(Value::as_bool).unwrap_or(false);
    sync_resp(not_found_or_ok(
        st.runtime.request_memory_independent_review(&id, auto_reject),
        format!("pending memory not found: {id}"),
    ))
}

fn op_memory_reconcile_run((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let pid = opt_trimmed(&body, "projectId").or_else(|| {
        let t = id.trim();
        (!t.is_empty() && t != "all" && t != "global").then_some(t)
    });
    sync_ok(st.runtime.start_memory_reconcile(pid))
}

fn op_memory_conflict_resolve((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let action = opt_str(&body, "action").unwrap_or("").trim();
    sync_resp(not_found_or_ok(
        st.runtime.resolve_memory_reconcile_conflict(&id, action, opt_str(&body, "note")),
        format!("reconcile conflict not found: {id}"),
    ))
}

fn op_approval_inbox_resolve((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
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

fn op_patrol_create((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let project_id = opt_trimmed(&body, "projectId")
            .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
            .to_string();
        let runner_agent_key = ha_runtime::patrol_jobs::resolve_patrol_runner_from_args(
            &project_id,
            opt_str(&body, "runnerAgentKey"),
            body.get("independentPatrolAgent").and_then(Value::as_bool),
        );
        let schedule = ha_runtime::patrol_jobs::parse_schedule_from_json(&body)?;
        st.runtime
            .create_patrol_job(ha_runtime::patrol_jobs::CreatePatrolJobParams {
                project_id,
                title: opt_str(&body, "title").unwrap_or("").to_string(),
                description: opt_str(&body, "description").unwrap_or("").to_string(),
                check_prompt: opt_str(&body, "checkPrompt").unwrap_or("").to_string(),
                schedule,
                deliver_to_agent_key: opt_str(&body, "deliverToAgentKey").map(String::from),
                runner_agent_key,
                created_by_agent: opt_str(&body, "createdByAgent").unwrap_or("user:console").to_string(),
                enabled: body.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            })
            .map(|job| json!({ "ok": true, "job": job }))
            .map_err(err_str)
    })())
}

fn op_patrol_update((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let has_schedule = ["scheduleKind", "intervalMinutes", "timeOfDay", "weekdays", "timezone", "schedule"]
            .iter()
            .any(|k| body.get(*k).is_some());
        let schedule = if has_schedule {
            Some(ha_runtime::patrol_jobs::parse_schedule_from_json(&body)?)
        } else {
            None
        };
        let existing_pid = st
            .runtime
            .get_patrol_job(&id)
            .map(|j| j.project_id)
            .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string());
        let runner_agent_key = if body.get("runnerAgentKey").is_some()
            || body.get("independentPatrolAgent").is_some()
        {
            ha_runtime::patrol_jobs::resolve_patrol_runner_from_args(
                &existing_pid,
                opt_str(&body, "runnerAgentKey"),
                body.get("independentPatrolAgent").and_then(Value::as_bool),
            )
        } else {
            None
        };
        st.runtime
            .update_patrol_job(
                &id,
                ha_runtime::patrol_jobs::UpdatePatrolJobParams {
                    title: opt_str(&body, "title").map(String::from),
                    description: opt_str(&body, "description").map(String::from),
                    check_prompt: opt_str(&body, "checkPrompt").map(String::from),
                    schedule,
                    deliver_to_agent_key: opt_str(&body, "deliverToAgentKey").map(String::from),
                    runner_agent_key,
                    enabled: body.get("enabled").and_then(Value::as_bool),
                    check_state: body.get("checkState").and_then(|v| serde_json::from_value(v.clone()).ok()),
                    action_items: body.get("actionItems").and_then(|v| serde_json::from_value(v.clone()).ok()),
                    changed: body.get("changed").and_then(Value::as_bool),
                    delta_summary: opt_str(&body, "deltaSummary").map(String::from),
                    playbook_content: opt_str(&body, "playbookContent").map(String::from),
                },
            )
            .map(|job| json!({ "ok": true, "job": job }))
            .map_err(err_str)
    })())
}

fn op_patrol_trigger((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.trigger_patrol_job(&id, true))
}

fn op_patrol_delete((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(
        st.runtime
            .delete_patrol_job(&id)
            .map(|ok| json!({ "ok": ok, "jobId": id })),
    )
}

fn op_project_review((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(
        st.runtime
            .create_project_code_review_task(&id, opt_str(&body, "focus"))
            .map(|task| json!({ "ok": true, "task": task })),
    )
}

fn op_project_audit_dead_upstream((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_created(
        st.runtime
            .dispatch_dead_upstream_audit(&id, &str_vec(&body, "taskIds"), opt_str(&body, "focus"))
            .map_err(err_str),
    )
}

fn op_project_swarm_post((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let text = req_str(&body, "text")?;
        let root_tid = opt_str(&body, "rootTaskId");
        let mentions = str_vec(&body, "mentions");
        st.runtime
            .post_project_swarm_board_message(&id, root_tid, text, &mentions)
            .map_err(err_str)
    })())
}

fn op_project_pause((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let paused = body.get("paused").and_then(Value::as_bool).unwrap_or(false);
        let res = if paused { st.runtime.pause_project(&id).await } else { st.runtime.resume_project(&id) };
        Json(res).into_response()
    })
}

fn op_agent_pause((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let paused = body.get("paused").and_then(Value::as_bool).unwrap_or(false);
        let res = if paused { st.runtime.pause_agent(&id).await } else { st.runtime.resume_agent(&id) };
        Json(res).into_response()
    })
}

fn op_agent_runtime((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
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

fn op_agent_add_path((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        st.runtime
            .add_agent_allowed_path(&id, req_str(&body, "path")?)
            .map(|paths| json!({ "ok": true, "allowedPaths": paths }))
            .map_err(err_str)
    })())
}

fn op_agent_remove_path((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        st.runtime
            .remove_agent_allowed_path(&id, req_str(&body, "path")?)
            .map(|paths| json!({ "ok": true, "allowedPaths": paths }))
            .map_err(err_str)
    })())
}

fn op_agent_session_remove((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let seq = body.get("seq").and_then(Value::as_u64).unwrap_or(0);
    sync_resp(Json(json!({ "ok": st.runtime.remove_chat_seq(&id, seq), "seq": seq })).into_response())
}

fn op_agent_session_fork((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let seq = body.get("seq").and_then(Value::as_u64).unwrap_or(0);
    sync_resp(Json(json!({ "ok": st.runtime.fork_chat_from_seq(&id, seq), "seq": seq })).into_response())
}

fn op_agent_session_rerun((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let seq = body.get("seq").and_then(Value::as_u64).unwrap_or(0);
        let input = opt_str(&body, "input").unwrap_or("").to_string();
        let provider_id = opt_trimmed(&body, "providerId").map(ToString::to_string);
        let images: Vec<ha_types::ImageAttachment> = match body.get("images") {
            Some(v) if !v.is_null() => match serde_json::from_value(v.clone()) {
                Ok(imgs) => imgs,
                Err(e) => {
                    return super::json_ok_or_bad_request::<String>(Err(format!(
                        "invalid images: {e}"
                    )));
                }
            },
            _ => Vec::new(),
        };
        let rt = std::sync::Arc::clone(&st.runtime);
        let outcome = super::tasks::run_detached_kernel_call(async move {
            let res = rt
                .rerun_session_from_seq(&id, seq, &input, provider_id.as_deref(), images)
                .await;
            if res.is_ok() {
                let _ = rt.record_successful_request();
            }
            res
        })
        .await;
        super::json_ok_or_bad_request(outcome)
    })
}

fn op_agent_add_board((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_resp(Json(json!({ "ok": st.runtime.add_project_board_item(&id, opt_str(&body, "item").unwrap_or(""), false) })).into_response())
}

fn op_agent_add_ticket((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let proj_id = ha_types::project_id_from_agent_key(&id);
        let target_proj = if proj_id.is_empty() { ha_types::DEFAULT_GLOBAL_PROJECT_ID } else { proj_id };
        let title = opt_trimmed(&body, "title").or_else(|| opt_trimmed(&body, "ticket")).ok_or("工单标题（title）不能为空")?;
        let description = opt_trimmed(&body, "description").unwrap_or(title);
        let raw_kind = opt_trimmed(&body, "kind").ok_or("必须明确指定工单类型 kind")?;
        let bug_ids = str_vec(&body, "bugIds");
        ha_runtime::subjects::s3_commitment::create_ticket_via_chip(
            &st.runtime,
            target_proj,
            raw_kind,
            title,
            description,
            opt_trimmed(&body, "assigneeAgentKey"),
            "user",
            None,
            &bug_ids,
            None,
            false,
            None,
        )
        .map(|res| json!({ "ok": true, "ticket": st.runtime.project_single_ticket(&res.into_record()) }))
        .map_err(err_str)
    })())
}

fn op_agent_comm((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let to_key = req_str(&body, "toAgentKey")?;
        st.runtime
            .send_agent_comm(&id, to_key, opt_str(&body, "subject").unwrap_or("消息"), opt_str(&body, "body").unwrap_or(""))
            .map(|()| json!({ "ok": true }))
            .map_err(err_str)
    })())
}

// --- Chat Queue, Node, Vault, Daemon, Cluster, QQBot, Provider, Stats, Runtime, Config, FS, ZTerm ---

fn op_chat_queue_steer((st, id, _body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        super::json_ok_or_bad_request(st.runtime.promote_queued_prompt_to_steer(&id).await.map(|val| {
            let _ = st.runtime.record_successful_request();
            val
        }))
    })
}

fn op_chat_queue_edit((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(
        st.runtime
            .edit_queued_prompt(&id, opt_str(&body, "text").unwrap_or(""))
            .map(|item| json!({ "ok": true, "item": item })),
    )
}

fn op_chat_queue_delete((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(
        st.runtime
            .delete_queued_prompt(&id)
            .map(|removed| json!({ "ok": true, "removed": removed })),
    )
}

fn op_chat_queue_merge((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let agent_key = opt_trimmed(&body, "agentKey").unwrap_or(&id);
    sync_ok(
        st.runtime
            .merge_queued_prompts(agent_key, &str_vec(&body, "ids"), opt_str(&body, "text"))
            .map(|item| json!({ "ok": true, "item": item })),
    )
}

fn op_node_update_nickname((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(
        st.runtime
            .set_node_nickname(&id, opt_str(&body, "nickname").unwrap_or(""))
            .map(|nicks| json!({ "ok": true, "nodeId": id, "nickname": nicks.get(&id).cloned(), "nicknames": nicks })),
    )
}

fn persist_vault_response(root: &std::path::Path, store: &ha_operators::vault_op::MachineVaultStore, payload: Value) -> Response {
    match ha_operators::vault_op::save_machine_vault(root, store) {
        Ok(()) => Json(payload).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": err }))).into_response(),
    }
}

fn op_vault_save((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let key = id.trim().to_string();
    if key.is_empty() {
        return sync_resp(super::json_ok_or_bad_request::<&str>(Err("deviceKey is required")));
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
            label: opt_str(&body, "label").map(String::from).or(existing.label),
            username: opt_str(&body, "username").map(String::from).or(existing.username),
            sudo_password: opt_str(&body, "sudoPassword").map(String::from).or(existing.sudo_password),
            ssh_password: opt_str(&body, "sshPassword").map(String::from).or(existing.ssh_password),
            env_secrets: if env_secrets.is_empty() { existing.env_secrets } else { env_secrets },
            updated_at: Some(now_secs),
        },
    );
    let entries = ha_operators::vault_op::list_vault_entries_redacted(&store);
    sync_resp(persist_vault_response(
        st.runtime.data_root(),
        &store,
        json!({ "ok": true, "deviceKey": key, "entries": entries }),
    ))
}

fn op_vault_delete((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    let mut store = ha_operators::vault_op::load_machine_vault(st.runtime.data_root());
    let removed = store.machines.remove(id.trim()).is_some();
    let entries = ha_operators::vault_op::list_vault_entries_redacted(&store);
    sync_resp(persist_vault_response(
        st.runtime.data_root(),
        &store,
        json!({ "ok": true, "removed": removed, "entries": entries }),
    ))
}

fn op_daemon_permission_activate((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(crate::daemon::activate_daemon_permission(
        st.runtime.data_root(),
        opt_str(&body, "id").unwrap_or(&id),
    ))
}

fn op_daemon_permissions_complete((st, _, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(crate::daemon::complete_daemon_permissions_setup(
        st.runtime.data_root(),
    ))
}

fn op_daemon_restart((st, _id, _body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let freeze = st.runtime.freeze_for_graceful_restart("manual_daemon_restart", 3000).await;
        let mut restart = crate::daemon::trigger_daemon_self_restart();
        if let Some(obj) = restart.as_object_mut() {
            obj.insert("freeze".into(), freeze);
        }
        Json(restart).into_response()
    })
}

fn op_cluster_promote((st, _, _): ResourceOpCall) -> ResourceOpOutcome {
    let env = st.runtime.promote_local_to_active_ceo();
    sync_resp(Json(json!({ "ok": true, "cluster": st.runtime.cluster_status(), "handover": env })).into_response())
}

fn op_qqbot_qr_start((st, _id, _body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move { super::json_ok_or_bad_request(st.runtime.qqbot_start_qr_pair().await) })
}

fn op_qqbot_qr_cancel((st, _, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_resp(Json(st.runtime.qqbot_cancel_qr_pair()).into_response())
}

fn op_qqbot_pair_code((st, _id, _body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let _ = st.runtime.qqbot_start_gateway(st.runtime.gateway_port()).await;
        match st.runtime.qqbot_generate_pair_code() {
            Ok(v) => (StatusCode::OK, Json(v)).into_response(),
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))).into_response(),
        }
    })
}

fn op_qqbot_gateway_start((st, _id, _body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move { super::json_ok_or_bad_request(st.runtime.qqbot_start_gateway(st.runtime.gateway_port()).await) })
}

fn op_qqbot_gateway_stop((st, _, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_resp(Json(st.runtime.qqbot_stop_gateway()).into_response())
}

fn op_qqbot_select_bot((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let app_id = opt_str(&body, "appId").unwrap_or(&id).to_string();
        super::json_ok_or_bad_request(st.runtime.qqbot_select_bot(&app_id, st.runtime.gateway_port()).await)
    })
}

fn op_qqbot_remove_bot((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let app_id = opt_str(&body, "appId").unwrap_or(&id).to_string();
        super::json_ok_or_bad_request(st.runtime.qqbot_remove_bot(&app_id, st.runtime.gateway_port()).await)
    })
}

fn op_provider_delete((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.delete_provider_pool_entry(&id))
}

fn op_provider_discover_models((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let req: ha_runtime::codex_oauth::ProviderDiscoverReq = match parse_body(&body) {
            Ok(r) => r,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        super::json_ok_or_bad_request(st.runtime.discover_provider_models(&req).await)
    })
}

fn op_provider_probe((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let req: ha_runtime::codex_oauth::ProviderProbeReq = match parse_body(&body) {
            Ok(r) => r,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        super::json_ok_or_bad_request(st.runtime.probe_provider(&req).await)
    })
}

fn op_provider_health_probe((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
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

fn op_provider_oauth_start((st, id, _body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move { super::json_ok_or_bad_request(st.runtime.start_codex_oauth_browser_login(&id).await) })
}

fn op_provider_oauth_import_local((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.import_local_codex_oauth(&id))
}

fn op_provider_oauth_disconnect((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.disconnect_codex_oauth(&id))
}

fn op_stats_add_cache_pattern((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(
        st.runtime
            .upsert_known_cache_pattern(opt_str(&body, "scope").unwrap_or(""), opt_str(&body, "targetKey").unwrap_or(""), opt_str(&body, "reason").unwrap_or(""))
            .map(|item| json!({ "ok": true, "pattern": item })),
    )
}

fn op_stats_remove_cache_pattern((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(
        st.runtime
            .remove_known_cache_pattern(&id)
            .map(|removed| json!({ "ok": true, "removed": removed })),
    )
}

fn op_runtime_set_mode((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let raw = body.get("mode").ok_or_else(|| "missing `mode`".to_string())?;
        let mode: ha_types::SandboxMode = serde_json::from_value(raw.clone()).map_err(err_str)?;
        Ok(json!({ "ok": true, "sandboxMode": st.runtime.set_sandbox_mode(mode) }))
    })())
}

fn op_runtime_set_busy_input_mode((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let raw = body.get("mode").ok_or_else(|| "missing `mode`".to_string())?;
        let mode: ha_types::BusyInputMode = serde_json::from_value(raw.clone()).map_err(err_str)?;
        Ok(json!({ "ok": true, "busyInputMode": st.runtime.set_busy_input_mode(mode) }))
    })())
}

fn op_runtime_set_memory_audit_trigger_mode((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let raw = body.get("mode").ok_or_else(|| "missing `mode`".to_string())?;
        let mode: ha_types::MemoryAuditTriggerMode =
            serde_json::from_value(raw.clone()).map_err(err_str)?;
        Ok(json!({
            "ok": true,
            "memoryAuditTriggerMode": st.runtime.set_memory_audit_trigger_mode(mode),
        }))
    })())
}

fn op_runtime_resolve_startup_gate((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    let allow_inference = body.get("allowInference").and_then(Value::as_bool).unwrap_or(false);
    let gate = st.runtime.resolve_startup_inference_gate(allow_inference);
    sync_resp(Json(json!({ "ok": true, "allowInference": allow_inference, "gate": gate })).into_response())
}

fn op_runtime_stop_all((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let reason = opt_str(&body, "reason").unwrap_or("global-emergency-brake").to_string();
        Json(st.runtime.stop_all_reasoning(&reason).await).into_response()
    })
}

fn op_runtime_resume_all((st, _id, _body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move { Json(st.runtime.resume_all_reasoning().await).into_response() })
}

fn op_runtime_stop_agent((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let agent_key = opt_str(&body, "agentKey").unwrap_or(&id).to_string();
        let reason = opt_str(&body, "reason").unwrap_or("agent-cascade-stop").to_string();
        Json(st.runtime.stop_agent_cascade(&agent_key, &reason).await).into_response()
    })
}

fn op_runtime_stop_intake((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let request_id = opt_str(&body, "requestId").unwrap_or(&id).to_string();
    let reason = opt_str(&body, "reason")
        .unwrap_or("intake-card-stop")
        .to_string();
    let stopped = st.runtime.cancel_active_intake_by_id(&request_id, &reason);
    sync_resp(Json(json!({ "ok": true, "requestId": request_id, "stopped": stopped })).into_response())
}

fn op_config_set_playground((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(
        st.runtime
            .set_playground_dir(opt_str(&body, "playgroundDir").unwrap_or(""))
            .map(|dir| json!({ "ok": true, "playgroundDir": dir.display().to_string() })),
    )
}

fn op_fs_open((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    let raw_path = opt_str(&body, "path").unwrap_or("");
    let Some(resolved) = st.runtime.resolve_doc_path_in_workspaces(raw_path, opt_str(&body, "cwd")) else {
        return sync_resp(Json(json!({ "ok": false, "error": format!("未找到文档：{raw_path}") })).into_response());
    };
    let launcher = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let resp = match std::process::Command::new(launcher).arg(&resolved).status() {
        Ok(s) if s.success() => json!({ "ok": true, "path": resolved.display().to_string() }),
        Ok(s) => json!({ "ok": false, "error": format!("系统打开返回退出码：{s}") }),
        Err(err) => json!({ "ok": false, "error": format!("无法调用系统程序打开：{err}") }),
    };
    sync_resp(Json(resp).into_response())
}

fn op_zterm_login((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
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

fn op_zterm_logout((st, _id, _body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        match st.runtime.zterm_logout().await {
            Ok(val) => {
                let _ = st.runtime.record_successful_request();
                Json(val).into_response()
            }
            Err(err) => super::json_ok_or_bad_request::<String>(Err(err.to_string())),
        }
    })
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderDefaultsReq {
    default_provider: Option<String>,
    default_model: Option<String>,
    #[serde(default)]
    subagent_defaults: std::collections::BTreeMap<String, ha_config::SubagentDefaultConfig>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateWorkspaceBody {
    #[serde(default)]
    name: String,
    cwd: String,
    #[serde(default)]
    machine_id: Option<String>,
    #[serde(default)]
    machine_name: Option<String>,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    project_name: Option<String>,
    #[serde(default)]
    create_if_missing: bool,
}

#[derive(serde::Deserialize)]
struct UpdateWorkspaceBody {
    name: Option<String>,
    cwd: Option<String>,
}

#[derive(serde::Deserialize, Default)]
struct CreateProjectBody {
    #[serde(default)]
    name: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateProjectBody {
    name: Option<String>,
    cwd: Option<String>,
    auto_audit_enabled: Option<bool>,
    auto_audit_bug_threshold: Option<usize>,
    auto_dispatch_bugs_enabled: Option<bool>,
    auto_dispatch_idle_threshold: Option<usize>,
    auto_dispatch_cooldown_secs: Option<u64>,
}

fn op_daemon_apply_update_restart((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(crate::node_proxy::apply_daemon_update_restart(st, body))
}

fn op_provider_upsert((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let entry: ha_config::ProviderPoolEntry = parse_body(&body)?;
        st.runtime.upsert_provider_pool_entry(entry).map_err(err_str)
    })())
}

fn op_provider_set_defaults((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let req: ProviderDefaultsReq = match parse_body(&body) {
            Ok(r) => r,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        let warnings = match st
            .runtime
            .validate_provider_routing_with_probe(
                req.default_provider.as_deref(),
                &req.subagent_defaults,
            )
            .await
        {
            Ok(w) => w,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e.to_string())),
        };
        match st.runtime.update_provider_defaults(
            req.default_provider,
            req.default_model,
            req.subagent_defaults,
        ) {
            Ok(mut view) => {
                if !warnings.is_empty() {
                    if let Some(obj) = view.as_object_mut() {
                        obj.insert("warnings".into(), json!(warnings));
                    }
                }
                super::json_ok_or_bad_request::<String>(Ok(view))
            }
            Err(e) => super::json_ok_or_bad_request::<String>(Err(e.to_string())),
        }
    })
}

fn op_workspace_create((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let req: CreateWorkspaceBody = parse_body(&body)?;
        let cwd = req.cwd.trim();
        if cwd.is_empty() {
            return Err("workspace cwd is required".to_string());
        }
        let has_sync_fields = req.workspace_id.is_some()
            || req.project_id.is_some()
            || req.project_name.is_some()
            || req.create_if_missing;
        if req.machine_id.is_none() && has_sync_fields {
            let ws = st
                .runtime
                .upsert_synced_workspace(
                    req.workspace_id.as_deref(),
                    &req.name,
                    cwd,
                    req.project_id.as_deref(),
                    req.project_name.as_deref(),
                    req.create_if_missing,
                )
                .map_err(err_str)?;
            return Ok(json!({ "workspace": ws }));
        }
        let ws = st
            .runtime
            .create_workspace_with_machine(&req.name, cwd, req.machine_id, req.machine_name);
        st.runtime.broadcast_update(
            "workspaces.updated",
            json!({ "workspaceId": ws.id, "machineId": ws.machine_id }),
        );
        Ok(json!({ "workspace": ws }))
    })())
}

fn op_workspace_update((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let req: UpdateWorkspaceBody = parse_body(&body)?;
        let ws = st
            .runtime
            .update_workspace(&id, req.name.as_deref(), req.cwd.as_deref())
            .map_err(err_str)?;
        Ok(json!({ "workspace": ws }))
    })())
}

fn op_workspace_delete((st, id, _body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(
        st.runtime
            .delete_workspace(&id)
            .map(|()| json!({ "deleted": true, "id": id }))
            .map_err(err_str),
    )
}

fn op_workspace_create_project((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let req: CreateProjectBody = parse_body(&body)?;
        let p = st.runtime.create_project(&id, &req.name).map_err(err_str)?;
        Ok(json!(p))
    })())
}

fn op_project_update((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let req: UpdateProjectBody = parse_body(&body)?;
        let (p, auto_status) = st
            .runtime
            .update_project_and_reconcile_automation(
                &id,
                req.name.as_deref(),
                req.cwd.as_deref(),
                req.auto_audit_enabled,
                req.auto_audit_bug_threshold,
                req.auto_dispatch_bugs_enabled,
                req.auto_dispatch_idle_threshold,
                req.auto_dispatch_cooldown_secs,
            )
            .map_err(err_str)?;
        Ok(json!({
            "ok": true,
            "project": p,
            "autoDispatchStatus": auto_status,
        }))
    })())
}

fn op_project_delete((st, id, _body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(
        st.runtime
            .delete_project(&id)
            .map(|()| json!({ "deleted": true, "id": id }))
            .map_err(err_str),
    )
}

fn op_bug_create_http((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    let pid = opt_str(&body, "projectId");
    let kind = opt_str(&body, "kind")
        .map(ha_types::BugKind::parse_loose)
        .unwrap_or(ha_types::BugKind::Bug);
    let title = opt_str(&body, "title").unwrap_or("");
    let description = opt_str(&body, "description").unwrap_or("");
    let severity = opt_str(&body, "severity");
    let source = opt_str(&body, "source").or(Some("user"));
    let tags = str_vec(&body, "tags");
    let evidence = str_vec(&body, "evidence");
    sync_ok(
        st.runtime
            .create_bug(pid, kind, title, description, severity, source, tags, evidence, "user")
            .map(|bug| json!({ "ok": true, "bug": ha_operators::fsm::project_bug_with_ops(&bug) }))
            .map_err(err_str),
    )
}

fn op_memory_flush_rejection_reflection((st, _id, _body): ResourceOpCall) -> ResourceOpOutcome {
    let task_id = st.runtime.trigger_rejection_habit_reflection();
    sync_resp(
        Json(json!({
            "ok": true,
            "triggered": task_id.is_some(),
            "taskId": task_id,
        }))
        .into_response(),
    )
}

fn op_qqbot_send_http((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let text = opt_str(&body, "text");
        let image_path = opt_str(&body, "imagePath");
        let file_path = opt_str(&body, "filePath");
        let file_name = opt_str(&body, "fileName");
        super::json_ok_or_bad_request(
            st.runtime
                .qqbot_send(text, image_path, file_path, file_name)
                .await,
        )
    })
}

fn op_system_set_power_mode((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let cfg: ha_operators::system_metrics_op::PowerModeConfig = parse_body(&body)?;
        let (power_mode, throttle) = st.runtime.update_power_mode(cfg)?;
        Ok(json!({
            "ok": true,
            "powerMode": power_mode,
            "throttle": throttle,
        }))
    })())
}

// @table:routes protocol=http_resource_op module=http_api
pub const RESOURCE_OP_CATALOG_ROWS: &[Operation<ResourceOpCall, ResourceOpOutcome>] = checked(&[
    op_row("task.stop", "Task", None, "live_task_only", op_task_stop),
    op_row("task.resume", "Task", None, "paused_or_resumable_only", op_task_resume),
    op_row("task.reopen", "Task", None, "terminal_task_only", op_task_reopen),
    op_row("task.close", "Task", None, "actor_required", op_task_close),
    op_row("task.archive", "Task", None, "closed_or_terminal_only", op_task_archive),
    op_row("task.unarchive", "Task", None, "archived_task_only", op_task_unarchive),
    op_row("task.remove", "Task", None, "human_ui_only", op_task_remove),
    op_row("task.inspect_stall", "Task", None, "target_required", op_task_inspect_stall),
    op_row("task.audit", "Task", None, "human_ui_only", op_task_audit),
    op_row("task.batch_review", "Task", None, "human_ui_only", op_task_batch_review),
    op_row("task.audit_rework", "Task", None, "human_ui_only", op_task_audit_rework),
    op_row("task.switch_model", "Task", None, "human_ui_only", op_task_switch_model),
    op_row("task.approve", "Approval", Some(("Task", "requests", "upward")), "human_channel_only", op_task_approve),
    op_row("task.approval_audit", "Approval", Some(("Task", "requests", "upward")), "human_ui_only", op_task_approval_audit),
    op_row("task.checkpoint_edit", "Task", None, "ckpt_id_required", op_task_checkpoint_edit),
    op_row("task.checkpoint_remove", "Task", None, "ckpt_id_required", op_task_checkpoint_remove),
    op_row("ticket.triage", "Ticket", None, "ticket_fsm_gate", op_ticket_triage),
    op_row("ticket.update", "Ticket", None, "ticket_fsm_gate", op_ticket_update),
    op_row("ticket.resolve", "Ticket", None, "ticket_fsm_gate", op_ticket_resolve),
    op_row("ticket.reject", "Ticket", None, "ticket_fsm_gate", op_ticket_reject),
    op_row("ticket.audit", "Ticket", None, "human_ui_only", op_ticket_audit),
    op_row("bug.reopen", "Bug", None, "reason_required", op_bug_reopen),
    op_row("bug.review", "Bug", None, "human_ui_only", op_bug_review),
    op_row("bug.dispatch_ticket", "Bug", None, "human_ui_only", op_bug_dispatch_ticket),
    op_row("bug.dispatch_batch", "Bug", None, "human_ui_only", op_bug_dispatch_batch),
    op_row("bug.update", "Bug", None, "status_valid_only", op_bug_update),
    op_row("design.create", "DesignSession", None, "human_ui_only", op_design_create),
    op_row("design.stop", "DesignSession", None, "design_fsm_gate", op_design_stop),
    op_row("design.finalize", "DesignSession", None, "design_fsm_gate", op_design_finalize),
    op_row("design.continue", "DesignSession", None, "design_fsm_gate", op_design_continue),
    op_row("design.interject", "DesignSession", None, "design_fsm_gate", op_design_interject),
    op_row("design.delete", "DesignSession", None, "design_fsm_gate", op_design_delete),
    op_row("design.deliver_bug", "Bug", Some(("DesignSession", "produces", "downward")), "kind_required", op_design_deliver_bug),
    op_row("design.update_participants", "DesignSession", None, "non_running_design_only", op_design_update_participants),
    op_row("memory.approve", "MemoryEntry", None, "human_only_law", op_memory_approve),
    op_row("memory.remove", "MemoryEntry", None, "human_only_law", op_memory_remove),
    op_row("memory.revise", "MemoryEntry", None, "human_only_law", op_memory_revise),
    op_row("memory.review", "MemoryEntry", None, "human_only_law", op_memory_review),
    op_row("memory.reconcile_run", "MemoryReconcileLedger", Some(("MemoryEntry", "owns", "downward")), "human_only_law", op_memory_reconcile_run),
    op_row("memory_conflict.resolve", "MemoryReconcileLedger", Some(("MemoryEntry", "owns", "downward")), "human_only_law", op_memory_conflict_resolve),
    op_row("approval_inbox.resolve", "Approval", None, "human_channel_only", op_approval_inbox_resolve),
    op_row("patrol.create", "PatrolJob", None, "human_ui_only", op_patrol_create),
    op_row("patrol.update", "PatrolJob", None, "human_ui_only", op_patrol_update),
    op_row("patrol.trigger", "PatrolJob", None, "patrol_fsm_gate", op_patrol_trigger),
    op_row("patrol.delete", "PatrolJob", None, "human_ui_only", op_patrol_delete),
    op_row("project.review", "Workspace", None, "human_ui_only", op_project_review),
    op_row("project.audit_dead_upstream", "Workspace", None, "human_ui_only", op_project_audit_dead_upstream),
    op_row("project.swarm_post", "Board", Some(("Task", "projects_to", "downward")), "human_ui_only", op_project_swarm_post),
    op_row("project.pause", "PauseAndGateState", None, "human_ui_only", op_project_pause),
    op_row("agent.pause", "PauseAndGateState", None, "human_ui_only", op_agent_pause),
    op_row("agent.runtime", "PauseAndGateState", None, "human_ui_only", op_agent_runtime),
    op_row("agent.add_path", "AgentAllowedPathsAndNicknames", None, "path_required", op_agent_add_path),
    op_row("agent.remove_path", "AgentAllowedPathsAndNicknames", None, "path_required", op_agent_remove_path),
    op_row("agent.session_remove", "Task", None, "human_ui_only", op_agent_session_remove),
    op_row("agent.session_fork", "Task", None, "human_ui_only", op_agent_session_fork),
    op_row("agent.session_rerun", "Task", None, "human_ui_only", op_agent_session_rerun),
    op_row("agent.add_board", "Board", Some(("Task", "projects_to", "downward")), "human_ui_only", op_agent_add_board),
    op_row("agent.add_ticket", "Ticket", Some(("Workspace", "scopes", "downward")), "human_ui_only", op_agent_add_ticket),
    op_row("agent.comm", "InboxItem", None, "to_agent_required", op_agent_comm),
    op_row("chat_queue.steer", "QueuedPrompt", None, "queued_prompt_only", op_chat_queue_steer),
    op_row("chat_queue.edit", "QueuedPrompt", None, "queued_prompt_only", op_chat_queue_edit),
    op_row("chat_queue.delete", "QueuedPrompt", None, "queued_prompt_only", op_chat_queue_delete),
    op_row("chat_queue.merge", "QueuedPrompt", None, "queued_prompt_only", op_chat_queue_merge),
    op_row("node.update_nickname", "AgentAllowedPathsAndNicknames", None, "human_ui_only", op_node_update_nickname),
    op_row("vault.save", "MachineVault", None, "human_only_law", op_vault_save),
    op_row("vault.delete", "MachineVault", None, "human_only_law", op_vault_delete),
    op_row("daemon.permission_activate", "RuntimeGovernanceState", None, "human_ui_only", op_daemon_permission_activate),
    op_row("daemon.permissions_complete", "RuntimeGovernanceState", None, "human_ui_only", op_daemon_permissions_complete),
    op_row("daemon.restart", "DaemonReleaseManifest", None, "human_ui_only", op_daemon_restart),
    op_row("cluster.promote", "ClusterNodeState", None, "human_ui_only", op_cluster_promote),
    op_row("qqbot.qr_start", "Gateway", None, "human_ui_only", op_qqbot_qr_start),
    op_row("qqbot.qr_cancel", "Gateway", None, "human_ui_only", op_qqbot_qr_cancel),
    op_row("qqbot.pair_code", "Gateway", None, "human_ui_only", op_qqbot_pair_code),
    op_row("qqbot.gateway_start", "Gateway", None, "human_ui_only", op_qqbot_gateway_start),
    op_row("qqbot.gateway_stop", "Gateway", None, "human_ui_only", op_qqbot_gateway_stop),
    op_row("qqbot.select_bot", "Gateway", None, "human_ui_only", op_qqbot_select_bot),
    op_row("qqbot.remove_bot", "Gateway", None, "human_ui_only", op_qqbot_remove_bot),
    op_row("provider.delete", "KernelTomlConfig", None, "human_ui_only", op_provider_delete),
    op_row("provider.discover_models", "KernelTomlConfig", None, "human_ui_only", op_provider_discover_models),
    op_row("provider.probe", "KernelTomlConfig", None, "human_ui_only", op_provider_probe),
    op_row("provider.health_probe", "KernelTomlConfig", None, "human_ui_only", op_provider_health_probe),
    op_row("provider.oauth_start", "KernelTomlConfig", None, "human_ui_only", op_provider_oauth_start),
    op_row("provider.oauth_import_local", "KernelTomlConfig", None, "human_ui_only", op_provider_oauth_import_local),
    op_row("provider.oauth_disconnect", "KernelTomlConfig", None, "human_ui_only", op_provider_oauth_disconnect),
    op_row("stats.add_cache_pattern", "PowerAndMetricsState", None, "human_ui_only", op_stats_add_cache_pattern),
    op_row("stats.remove_cache_pattern", "PowerAndMetricsState", None, "human_ui_only", op_stats_remove_cache_pattern),
    op_row("runtime.set_mode", "RuntimeGovernanceState", None, "human_ui_only", op_runtime_set_mode),
    op_row("runtime.set_busy_input_mode", "RuntimeGovernanceState", None, "human_ui_only", op_runtime_set_busy_input_mode),
    op_row("runtime.set_memory_audit_trigger_mode", "RuntimeGovernanceState", None, "human_ui_only", op_runtime_set_memory_audit_trigger_mode),
    op_row("runtime.resolve_startup_gate", "PauseAndGateState", None, "human_ui_only", op_runtime_resolve_startup_gate),
    op_row("runtime.stop_all", "PauseAndGateState", None, "human_ui_only", op_runtime_stop_all),
    op_row("runtime.resume_all", "PauseAndGateState", None, "human_ui_only", op_runtime_resume_all),
    op_row("runtime.stop_agent", "PauseAndGateState", None, "human_ui_only", op_runtime_stop_agent),
    op_row("runtime.stop_intake", "PauseAndGateState", None, "human_ui_only", op_runtime_stop_intake),
    op_row("config.set_playground", "KernelTomlConfig", None, "human_ui_only", op_config_set_playground),
    op_row("fs.open", "Workspace", None, "human_ui_only", op_fs_open),
    op_row("zterm.login", "ClusterNodeState", None, "human_ui_only", op_zterm_login),
    op_row("zterm.logout", "ClusterNodeState", None, "human_ui_only", op_zterm_logout),
    op_row("daemon.apply_update_restart", "DaemonReleaseManifest", None, "human_ui_only", op_daemon_apply_update_restart),
    op_row("provider.upsert", "KernelTomlConfig", None, "human_ui_only", op_provider_upsert),
    op_row("provider.set_defaults", "KernelTomlConfig", None, "human_ui_only", op_provider_set_defaults),
    op_row("workspace.create", "Workspace", None, "cwd_required", op_workspace_create),
    op_row("workspace.update", "Workspace", None, "human_ui_only", op_workspace_update),
    op_row("workspace.delete", "Workspace", None, "human_ui_only", op_workspace_delete),
    op_row("workspace.create_project", "Workspace", None, "human_ui_only", op_workspace_create_project),
    op_row("project.update", "Workspace", None, "human_ui_only", op_project_update),
    op_row("project.delete", "Workspace", None, "human_ui_only", op_project_delete),
    op_row("bug.create", "Bug", None, "human_ui_only", op_bug_create_http),
    op_row("memory.flush_rejection_reflection", "MemoryEntry", None, "human_only_law", op_memory_flush_rejection_reflection),
    op_row("qqbot.send", "Gateway", None, "human_ui_only", op_qqbot_send_http),
    op_row("system.set_power_mode", "PowerAndMetricsState", None, "human_ui_only", op_system_set_power_mode),
]);

pub fn resource_op_catalog() -> &'static Catalog<'static, ResourceOpCall, ResourceOpOutcome> {
    static CATALOG: OnceLock<Catalog<'static, ResourceOpCall, ResourceOpOutcome>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        Catalog::bind(
            RESOURCE_OP_CATALOG_ROWS,
            ha_operators::fsm::object_coupling_table::ha_ontology(),
        )
        .expect("RESOURCE_OP_CATALOG_ROWS must bind cleanly against ha_ontology()")
    })
}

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
    let Some(bound) = resource_op_catalog().resolve(&route_key) else {
        return super::json_ok_or_bad_request::<String>(Err(format!(
            "unsupported resource operation: {resource}/{op}"
        )));
    };
    if let Err(msg) = ha_config::validate_http_ui_op_args(&route_key, &body) {
        return super::json_ok_or_bad_request::<String>(Err(msg));
    }
    match bound.invoke((st, id, body)) {
        ResourceOpOutcome::Ready(resp) => resp,
        ResourceOpOutcome::Future(fut) => fut.await,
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
        let catalog = resource_op_catalog();
        let mut seen = BTreeSet::new();
        for row in RESOURCE_OP_CATALOG_ROWS {
            assert!(
                seen.insert(row.command),
                "duplicate route `{}` in RESOURCE_OP_CATALOG_ROWS",
                row.command
            );
            assert!(
                catalog.resolve(row.command).is_some(),
                "bound catalog must resolve `{}`",
                row.command
            );
            let contract = ha_config::lookup_http_ui_op_contract(row.command)
                .unwrap_or_else(|| panic!("missing HTTP UI op contract for `{}`", row.command));
            assert_eq!(
                row.usage, contract.guard,
                "guard mismatch on HTTP resource op `{}`",
                row.command
            );
        }
        let contract_routes: BTreeSet<&str> = ha_config::HTTP_UI_OP_CONTRACT_TABLE
            .iter()
            .map(|r| r.route)
            .collect();
        assert_eq!(
            seen, contract_routes,
            "RESOURCE_OP_CATALOG_ROWS and ha_config::HTTP_UI_OP_CONTRACT_TABLE must stay in 1:1 bijection"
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
            ui_cache: Arc::new(crate::routes::ui::UiStaticCache::default()),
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
                    "bugIds": ["BUG-nonexistent-999"],
                    "title": "Invalid explicit bugIds rejected before persistence",
                    "assigneeAgentKey": explicit_key
                })),
            )
            .await,
        )
        .await;
        assert_eq!(st_feat, StatusCode::BAD_REQUEST, "{}", body_feat);
        assert!(rt.list_structured_tickets(Some(&proj_id)).is_empty());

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
        let (st_bup, body_bup) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("bug".into(), bug.bug_id.clone())),
                Json(json!({ "op": "update", "status": "closed", "note": "done" })),
            )
            .await,
        )
        .await;
        assert_eq!(
            st_bup,
            StatusCode::BAD_REQUEST,
            "a resolution string does not authorize discard: {body_bup}"
        );
        let unchanged = rt.get_bug(&bug.bug_id).expect("rejected close preserves bug");
        assert_eq!(unchanged.status, ha_types::BugStatus::Open);
        assert!(!unchanged.discarded);

        let (st_discard, body_discard) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("bug".into(), bug.bug_id.clone())),
                Json(json!({
                    "op": "update",
                    "status": "closed",
                    "discard": true,
                    "note": "confirmed duplicate"
                })),
            )
            .await,
        )
        .await;
        assert_eq!(st_discard, StatusCode::OK, "{body_discard}");
        assert_eq!(body_discard["bug"]["status"], "closed");
        assert_eq!(body_discard["bug"]["discarded"], true);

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

    #[tokio::test]
    async fn in_memory_http_bug_0024_obsolete_guard_and_mainline_task_stop_gates() {
        let dir = std::env::temp_dir().join(format!(
            "ha-inmem-http-gates-{}",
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
        let ws = rt.create_workspace("inmem-ws", &proj_dir.to_string_lossy());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let st = AppState {
            runtime: Arc::clone(&rt),
            ui_root: None,
            auth: Arc::new(crate::auth::AllowAllPolicy),
            ui_cache: Arc::new(crate::routes::ui::UiStaticCache::default()),
        };

        // 1. Scenario 2 & bug_0024 HTTP guarantee: standalone Bug creation creates ZERO tasks/tickets,
        //    and marking an obsolete issue as `status="resolved"` is REJECTED at the HTTP op boundary!
        let (st_create, body_create) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("bug".into(), "new".into())),
                Json(json!({
                    "op": "create",
                    "projectId": proj_id,
                    "kind": "bug",
                    "title": "Obsolete issue HTTP false-resolved guard",
                    "description": "Already obsolete in current branch",
                    "severity": "p2"
                })),
            )
            .await,
        )
        .await;
        assert_eq!(st_create, StatusCode::OK);
        let obs_bid = body_create["bug"]["bugId"].as_str().unwrap().to_string();
        assert!(rt.list_tasks(Some(&proj_id)).is_empty(), "Scenario 2: filing bug must spawn 0 tasks");
        assert!(rt.list_structured_tickets(Some(&proj_id)).is_empty(), "Scenario 2: filing bug must spawn 0 tickets");

        let (st_false_res, body_false_res) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("bug".into(), obs_bid.clone())),
                Json(json!({
                    "op": "update",
                    "status": "resolved",
                    "note": "obsolete: issue no longer exists"
                })),
            )
            .await,
        )
        .await;
        assert_eq!(
            st_false_res,
            StatusCode::BAD_REQUEST,
            "Scenario 10 & bug_0024: HTTP bug/update must reject empty resolution claiming status=resolved: {body_false_res}"
        );

        let (st_text_close, body_text_close) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("bug".into(), obs_bid.clone())),
                Json(json!({
                    "op": "update",
                    "status": "closed",
                    "note": "obsolete: issue no longer exists"
                })),
            )
            .await,
        )
        .await;
        assert_eq!(
            st_text_close,
            StatusCode::BAD_REQUEST,
            "ordinary text is not an explicit discard credential: {body_text_close}"
        );
        let still_open = rt.get_bug(&obs_bid).expect("rejected close preserves bug");
        assert_eq!(still_open.status, ha_types::BugStatus::Open);
        assert!(!still_open.discarded, "rejected close must not discard the bug");
        let (st_discard, body_discard) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("bug".into(), obs_bid)),
                Json(json!({ "op": "update", "status": "closed", "discard": true, "note": "confirmed duplicate" })),
            )
            .await,
        )
        .await;
        assert_eq!(st_discard, StatusCode::OK);
        assert_eq!(body_discard["bug"]["status"], "closed");
        assert_eq!(body_discard["bug"]["discarded"], true);

        // 2. Scenario 1: Simple Q&A via receive_chat answers directly with ZERO new Tasks or Tickets
        let qa = rt
            .receive_chat("什么是 HumanAgent？", Some(&explicit_key), None, Vec::new())
            .await
            .unwrap();
        assert_eq!(qa["decision"]["kind"], "answer");
        assert!(rt.list_tasks(Some(&proj_id)).is_empty(), "Scenario 1: simple Q&A creates 0 tasks");
        assert!(rt.list_structured_tickets(Some(&proj_id)).is_empty(), "Scenario 1: simple Q&A creates 0 tickets");

        // 3. Scenario 15: HTTP task/stop commits real Stopped + convergence checkpoint + refuses resume
        let live_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "HTTP stop & checkpoint verification".into(),
                    directive: "Long work".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    task_kind: Some(ha_types::TaskKind::Simple),
                    ..Default::default()
                },
                false,
                ha_runtime::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let (st_stop, body_stop) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("task".into(), live_task.task_id.clone())),
                Json(json!({ "op": "stop", "reason": "user-cancel-e2e" })),
            )
            .await,
        )
        .await;
        assert_eq!(st_stop, StatusCode::OK, "{body_stop}");
        let stopped_proj = rt.get_task(&live_task.task_id).unwrap();
        assert_eq!(stopped_proj.snapshot.status, ha_types::TaskStatus::Stopped);
        assert!(stopped_proj.snapshot.checkpoint.is_some(), "Scenario 15: stop must commit checkpoint");

        let (st_res_refused, _) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("task".into(), live_task.task_id)),
                Json(json!({ "op": "resume" })),
            )
            .await,
        )
        .await;
        assert_eq!(st_res_refused, StatusCode::BAD_REQUEST, "Scenario 15: stopped task must refuse resume");

        // 3b. HTTP task/close supports explicit non-succeeded outcome ("failed" | "stopped") and rejects invalid outcome
        let failed_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "HTTP close failed task".into(),
                    directive: "Fail and close explicitly".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    task_kind: Some(ha_types::TaskKind::Simple),
                    ..Default::default()
                },
                false,
                ha_runtime::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let (st_bad_close, _) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("task".into(), failed_task.task_id.clone())),
                Json(json!({ "op": "close", "actor": "admin", "outcome": "bogus" })),
            )
            .await,
        )
        .await;
        assert_eq!(st_bad_close, StatusCode::BAD_REQUEST);
        let (st_close_failed, body_close_failed) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("task".into(), failed_task.task_id.clone())),
                Json(json!({ "op": "close", "actor": "admin", "outcome": "failed", "note": "superseded wave failure" })),
            )
            .await,
        )
        .await;
        assert_eq!(st_close_failed, StatusCode::OK, "{body_close_failed}");
        let closed_failed = rt.get_task(&failed_task.task_id).unwrap();
        assert_eq!(closed_failed.snapshot.stage, Some(ha_types::TaskStage::Closed));
        assert_eq!(closed_failed.snapshot.status, ha_types::TaskStatus::Failed);

        let (st_non_str, _) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("task".into(), failed_task.task_id.clone())),
                Json(json!({ "op": "close", "actor": "admin", "outcome": 123 })),
            )
            .await,
        )
        .await;
        assert_eq!(st_non_str, StatusCode::BAD_REQUEST, "non-string outcome must fail closed");

        let (st_reclose, _) = decode_resp(
            post_resource_op(
                State(st.clone()),
                AxumPath(("task".into(), failed_task.task_id)),
                Json(json!({ "op": "close", "actor": "admin", "outcome": "stopped" })),
            )
            .await,
        )
        .await;
        assert_eq!(st_reclose, StatusCode::BAD_REQUEST, "re-closing already Closed task must reject");

        // 4. System coupling-table & debug-context prompt check (bug_0024)
        let Json(coup) = super::super::api::get_system_coupling_table().await;
        assert_eq!(coup["ok"], true);
        let relations = coup["relations"].as_array().expect("relations array");
        for (from_obj, rel_name, to_obj, expected_card) in [
            ("Bug", "spawns", "Ticket", "0..* -> 0..*"),
            ("Task", "tracks_archive", "Bug", "0..* -> 0..*"),
            ("Ticket", "carried_by", "Task", "0..1 active / 0..* history"),
            ("Task", "mints_evidence", "ReviewReceipt", "1 -> 0..*"),
            ("Task", "projects_to", "BoardLane", "N -> 1"),
        ] {
            let hit = relations
                .iter()
                .find(|r| {
                    r["fromObject"] == from_obj
                        && r["relation"] == rel_name
                        && r["toObject"] == to_obj
                })
                .unwrap_or_else(|| panic!("missing relation {from_obj} -[{rel_name}]-> {to_obj}"));
            assert_eq!(hit["cardinality"].as_str(), Some(expected_card));
        }
        let exp_prompt = ha_config::role_system_prompt(ha_types::ConsoleAgentRole::Explicit);
        assert!(exp_prompt.contains("obsolete") && exp_prompt.contains("closed"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
