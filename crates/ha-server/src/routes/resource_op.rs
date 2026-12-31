//! Unified FSM-driven Resource Operation Endpoint: `POST /api/op/{resource}/{id}`.
//!
//! Single HTTP entry point for domain object & control-plane actions (`task`, `ticket`, `bug`,
//! `design`, `memory`, `memory_conflict`, `approval_inbox`, `patrol`, `project`, `agent`,
//! `chat_queue`, `node`, `vault`, `daemon`, `cluster`, `qqbot`, `provider`, `stats`, `runtime`,
//! `config`, `fs`, `zterm`), driven by the compile-time checked `RESOURCE_OP_CATALOG_ROWS`
//! bound once against `ha_ontology()` via `pipeline_runtime::catalog::{Catalog, Operation}`.
use ha_runtime::{BugCreateChipInput, UpdateBugChipInput, ZtermExecDirectInput};

use super::api::compact_projected_task;
use super::api_error;
use crate::AppState;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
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

fn opt_str<'a>(body: &'a Value, key: &str) -> Option<&'a str> {
    ha_config::JsonOpArgs(body).opt_str(key)
}

fn opt_trimmed<'a>(body: &'a Value, key: &str) -> Option<&'a str> {
    ha_config::JsonOpArgs(body).opt_trimmed(key)
}

fn str_vec(body: &Value, key: &str) -> Vec<String> {
    ha_config::JsonOpArgs(body).trimmed_str_vec(key)
}

fn opt_bool(body: &Value, key: &str, default: bool) -> bool {
    body.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn opt_u64(body: &Value, key: &str) -> Option<u64> {
    body.get(key).and_then(Value::as_u64)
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

fn wrap_task_json<T: serde::Serialize>(task: T) -> Value {
    json!({ "ok": true, "task": task })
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
        Ok(None) => api_error(StatusCode::NOT_FOUND, not_found_msg),
        Err(e) => super::json_ok_or_bad_request::<String>(Err(e.to_string())),
    }
}

// --- Task operations ---

fn op_task_stop((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let reason = opt_str(&body, "reason").unwrap_or("operator-stop").to_string();
        match st.runtime.stop_task(&id, &reason).await {
            Ok(t) => Json(json!(t)).into_response(),
            Err(ha_types::KernelError::UnknownTask(tid)) => {
                api_error(StatusCode::NOT_FOUND, format!("unknown task: {tid}"))
            }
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
        let actor = req_str(&body, "actor")?;
        let outcome = opt_str(&body, "outcome").unwrap_or("succeeded");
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
        let target = req_str(&body, "target")?;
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
    sync_created(st.runtime.create_audit_rework_task(&id, opt_str(&body, "note")).map(wrap_task_json))
}

fn op_task_switch_model((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let provider_id = opt_str(&body, "providerId");
    let model = opt_str(&body, "model").or_else(|| opt_str(&body, "modelOverride"));
    let reason = opt_str(&body, "reason");
    let resume = opt_bool(&body, "resume", false);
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
        let grant_write_scope = str_vec(&body, "grantWriteScope");
        let remember_for_project = opt_bool(&body, "rememberForProject", false);
        match st
            .runtime
            .resolve_task_approval_decision_with_scope_and_remember(
                &id,
                &decision,
                &actor,
                note.as_deref(),
                grant_write_scope,
                remember_for_project,
                channel,
            )
            .await
        {
            Ok(res) => Json(json!({
                "ok": matches!(res.outcome, ApprovalOutcome::Approved),
                "decision": res.outcome.decision_label(),
                "capability": res.outcome.refused_capability(),
                "task": res.task,
            }))
            .into_response(),
            Err(err) => api_error(StatusCode::BAD_REQUEST, err.to_string()),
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
    ha_runtime::tickets::settle_ticket_via_chip(
        &st.runtime,
        id,
        "user",
        (rejected, text),
        delivery_outcome(body)?,
        (true, None),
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
    sync_created(st.runtime.create_ticket_audit(&id, opt_str(&body, "focus")).map(wrap_task_json))
}

fn op_bug_dispatch_ticket((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let actor = opt_trimmed(&body, "actor").unwrap_or("user");
    let force = opt_bool(&body, "force", false);
    sync_ok(
        st.runtime
            .dispatch_bugs_to_explicit_with_force(&[id], actor, force),
    )
}

fn op_bug_dispatch_batch((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    let mut bug_ids = str_vec(&body, "bugIds");
    if bug_ids.is_empty() {
        if let Ok(single) = req_str(&body, "bugId") {
            bug_ids.push(single.to_string());
        }
    }
    let actor = opt_trimmed(&body, "actor").unwrap_or("user");
    let force = opt_bool(&body, "force", false);
    sync_ok(
        st.runtime
            .dispatch_bugs_to_explicit_with_force(&bug_ids, actor, force),
    )
}

fn op_bug_reopen((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let reason = req_str(&body, "reason")?;
        let source = opt_str(&body, "source").or(Some("user"));
        st.runtime
            .reopen_bug(&id, reason, opt_str(&body, "evidence"), source, "user")
            .map(wrap_bug)
            .map_err(err_str)
    })())
}

fn op_bug_review((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(
        st.runtime
            .create_bug_review_task(&id, opt_str(&body, "focus"))
            .map(wrap_task_json),
    )
}

fn op_bug_update((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let status = match opt_trimmed(&body, "status") {
            Some(raw) => Some(
                ha_types::BugStatus::parse_loose(raw)
                    .ok_or_else(|| format!("unknown bug status: `{raw}`"))?,
            ),
            None => None,
        };
        let discard = opt_bool(&body, "discard", false);
        ha_runtime::bugs::update_bug_via_chip(UpdateBugChipInput {
            rt: &st.runtime,
            bug_id: &id,
            status: status,
            note: opt_str(&body, "note"),
            evidence: opt_str(&body, "evidence"),
            resolution: opt_str(&body, "resolution"),
            linked_ticket_id: opt_str(&body, "linkedTicketId"),
            discard: discard,
            actor_task_id: None,
            updated_by: "user",
        })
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
    let extra = opt_u64(&body, "extraRounds").map(|n| n as u32);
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
        let kind = req_str(&body, "kind")?;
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
    let ok = st.runtime.settle_memory_via_chip(&id, true, true).is_ok();
    sync_resp(Json(json!({ "ok": ok, "id": id, "status": "approved" })).into_response())
}

fn op_memory_remove((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    let ok = st.runtime.settle_memory_via_chip(&id, false, true).is_ok();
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
    let auto_reject = opt_bool(&body, "autoReject", false);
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
        let mut target_project_ids = str_vec(&body, "targetProjectIds");
        if let Some(req_pid) = opt_trimmed(&body, "projectId")
            .filter(|p| !ha_types::is_global_project(p))
        {
            if !target_project_ids.iter().any(|t| t == req_pid) {
                target_project_ids.push(req_pid.to_string());
            }
        }
        let project_id = ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string();
        let runner_agent_key = ha_runtime::patrol_jobs::resolve_patrol_runner_from_args(
            &project_id,
            opt_str(&body, "runnerAgentKey"),
            body.get("independentPatrolAgent").and_then(Value::as_bool),
        );
        let schedule = ha_runtime::patrol_jobs::parse_schedule_from_json(&body)?;
        let active_sweep_every_n_rounds =
            opt_u64(&body, "activeSweepEveryNRounds").and_then(|n| u32::try_from(n).ok());
        st.runtime
            .create_patrol_job(ha_runtime::patrol_jobs::CreatePatrolJobParams {
                project_id,
                target_project_ids,
                title: opt_str(&body, "title").unwrap_or("").to_string(),
                description: opt_str(&body, "description").unwrap_or("").to_string(),
                check_prompt: opt_str(&body, "checkPrompt").unwrap_or("").to_string(),
                schedule,
                script_command: opt_trimmed(&body, "scriptCommand").map(String::from),
                script_timeout_secs: opt_u64(&body, "scriptTimeoutSecs"),
                active_sweep_every_n_rounds,
                legacy_scope_triaged: Some(true),
                deliver_to_agent_key: opt_str(&body, "deliverToAgentKey").map(String::from),
                runner_agent_key,
                created_by_agent: opt_str(&body, "createdByAgent").unwrap_or("user:console").to_string(),
                enabled: opt_bool(&body, "enabled", true),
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
        let target_project_ids = body
            .get("targetProjectIds")
            .is_some()
            .then(|| str_vec(&body, "targetProjectIds"));
        let active_sweep_every_n_rounds =
            opt_u64(&body, "activeSweepEveryNRounds").and_then(|n| u32::try_from(n).ok());
        let reclassify_as = opt_trimmed(&body, "reclassifyAs").map(String::from);
        let update_params = ha_runtime::patrol_jobs::UpdatePatrolJobParams {
            target_project_ids,
            title: opt_str(&body, "title").map(String::from),
            description: opt_str(&body, "description").map(String::from),
            check_prompt: opt_str(&body, "checkPrompt").map(String::from),
            schedule,
            script_command: opt_str(&body, "scriptCommand").map(String::from),
            script_timeout_secs: opt_u64(&body, "scriptTimeoutSecs"),
            active_sweep_every_n_rounds,
            reclassify_as: reclassify_as.clone(),
            deliver_to_agent_key: opt_str(&body, "deliverToAgentKey").map(String::from),
            runner_agent_key,
            enabled: body.get("enabled").and_then(Value::as_bool),
            check_state: body.get("checkState").and_then(|v| serde_json::from_value(v.clone()).ok()),
            action_items: body.get("actionItems").and_then(|v| serde_json::from_value(v.clone()).ok()),
            changed: body.get("changed").and_then(Value::as_bool),
            delta_summary: opt_str(&body, "deltaSummary").map(String::from),
            playbook_content: opt_str(&body, "playbookContent").map(String::from),
        };
        if let Some(ref mode) = reclassify_as {
            return st
                .runtime
                .reclassify_patrol_job(&id, mode, update_params)
                .map_err(err_str);
        }
        st.runtime
            .update_patrol_job(&id, update_params)
            .map(|job| json!({ "ok": true, "job": job }))
            .map_err(err_str)
    })())
}

fn op_patrol_trigger((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        super::json_ok_or_bad_request(st.runtime.trigger_patrol_job_async(&id, true).await)
    })
}

fn op_patrol_delete((st, id, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(
        st.runtime
            .delete_patrol_job(&id)
            .map(|ok| json!({ "ok": ok, "jobId": id })),
    )
}

fn op_project_review((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.create_project_code_review_task(&id, opt_str(&body, "focus")).map(wrap_task_json))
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
        let paused = opt_bool(&body, "paused", false);
        let res = if paused { st.runtime.pause_project(&id).await } else { st.runtime.resume_project(&id) };
        Json(res).into_response()
    })
}

fn op_agent_pause((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let paused = opt_bool(&body, "paused", false);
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
            let stop_result = st.runtime.stop_agent_cascade(&id, "agent-offline-stop").await;
            if stop_result.get("ok").and_then(Value::as_bool) == Some(false) {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(stop_result)).into_response();
            }
        }
        Json(json!({ "ok": st.runtime.set_agent_live(&id, live), "agentKey": id, "live": live })).into_response()
    })
}

fn mutate_agent_allowed_path(
    (st, id, body): ResourceOpCall,
    op: fn(&ha_runtime::KernelRuntime, &str, &str) -> Result<Vec<String>, ha_types::KernelError>,
) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        op(&st.runtime, &id, req_str(&body, "path")?)
            .map(|paths| json!({ "ok": true, "allowedPaths": paths }))
            .map_err(err_str)
    })())
}

fn op_agent_add_path(call: ResourceOpCall) -> ResourceOpOutcome {
    mutate_agent_allowed_path(call, ha_runtime::KernelRuntime::add_agent_allowed_path)
}

fn op_agent_remove_path(call: ResourceOpCall) -> ResourceOpOutcome {
    mutate_agent_allowed_path(call, ha_runtime::KernelRuntime::remove_agent_allowed_path)
}

fn op_agent_session_create((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_resp(super::json_ok_or_bad_request((|| {
        let title = opt_trimmed(&body, "title");
        let kind = opt_trimmed(&body, "kind");
        st.runtime
            .create_chat_session(&id, title, kind)
            .map(|rec| {
                let sessions = st.runtime.list_sessions_json_for_agent(&id, true, Some(20));
                json!({
                    "ok": true,
                    "sessionId": rec.session_id,
                    "session": rec,
                    "sessions": sessions,
                })
            })
            .map_err(err_str)
    })()))
}

fn op_agent_session_select((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_resp(super::json_ok_or_bad_request((|| {
        let sid = req_str(&body, "sessionId")?;
        st.runtime
            .select_chat_session(&id, sid)
            .map(|rec| json!({
                "ok": true,
                "sessionId": rec.session_id,
                "externalIngressSessionId": st.runtime.resolve_external_ingress_session_id(&id),
                "session": rec,
            }))
            .map_err(err_str)
    })()))
}

fn op_agent_session_revive((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_resp(super::json_ok_or_bad_request((|| {
        let sid = req_str(&body, "sessionId")?;
        let confirm = body
            .get("confirmTransferIngress")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        st.runtime
            .revive_chat_session(&id, sid, confirm)
            .map_err(err_str)
    })()))
}

fn op_agent_session_rename((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_resp(super::json_ok_or_bad_request((|| {
        let sid = req_str(&body, "sessionId")?;
        let title = req_str(&body, "title")?;
        st.runtime
            .rename_chat_session(&id, sid, title)
            .map(|rec| json!({ "ok": true, "sessionId": rec.session_id, "session": rec }))
            .map_err(err_str)
    })()))
}

fn op_agent_session_archive((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let sid = match req_str(&body, "sessionId") {
            Ok(s) => s.to_string(),
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        let res = st
            .runtime
            .archive_chat_session(&id, &sid)
            .await
            .map_err(err_str);
        super::json_ok_or_bad_request(res)
    })
}

fn op_agent_session_restore((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_resp(super::json_ok_or_bad_request((|| {
        let sid = req_str(&body, "sessionId")?;
        st.runtime
            .restore_chat_session(&id, sid)
            .map_err(err_str)
    })()))
}

fn op_agent_session_delete((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let sid = match req_str(&body, "sessionId") {
            Ok(s) => s.to_string(),
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        let res = st
            .runtime
            .delete_chat_session(&id, &sid)
            .await
            .map_err(err_str);
        super::json_ok_or_bad_request(res)
    })
}

fn run_agent_session_seq_op(
    (st, id, body): ResourceOpCall,
    op: fn(&ha_runtime::KernelRuntime, &str, Option<&str>, u64) -> bool,
) -> ResourceOpOutcome {
    let seq = opt_u64(&body, "seq").unwrap_or(0);
    let ok = op(&st.runtime, &id, opt_trimmed(&body, "sessionId"), seq);
    sync_resp(Json(json!({ "ok": ok, "seq": seq })).into_response())
}

fn op_agent_session_remove(call: ResourceOpCall) -> ResourceOpOutcome {
    run_agent_session_seq_op(call, ha_runtime::KernelRuntime::remove_chat_seq_in_session)
}

fn op_agent_session_fork(call: ResourceOpCall) -> ResourceOpOutcome {
    run_agent_session_seq_op(call, ha_runtime::KernelRuntime::fork_chat_from_seq_in_session)
}

fn op_agent_session_rerun((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let seq = opt_u64(&body, "seq").unwrap_or(0);
        let sid = opt_trimmed(&body, "sessionId").map(ToString::to_string);
        let input = opt_str(&body, "input").unwrap_or("").to_string();
        let provider_id = opt_trimmed(&body, "providerId").map(ToString::to_string);
        let interactive_mode = match ha_types::InteractiveMode::parse_wire(
            opt_trimmed(&body, "agentMode").or_else(|| opt_trimmed(&body, "interactiveMode")),
        ) {
            Ok(mode) => mode,
            Err(err) => return super::json_ok_or_bad_request::<String>(Err(err)),
        };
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
                .rerun_session_from_seq_in_session(
                    &id,
                    sid.as_deref(),
                    seq,
                    &input,
                    provider_id.as_deref(),
                    images,
                    interactive_mode,
                )
                .await;
            if res.is_ok() {
                let _req_count = rt.record_successful_request();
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
        ha_runtime::tickets::create_ticket_via_chip(
            &st.runtime,
            (target_proj, raw_kind, title, description),
            (opt_trimmed(&body, "assigneeAgentKey"), "user", None),
            &bug_ids,
            (None, false),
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
        super::json_ok_or_bad_request(st.runtime.promote_queued_prompt_to_steer(&id).await.inspect(|_| {
            let _req_count = st.runtime.record_successful_request();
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
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err),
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
            storage_secret: opt_str(&body, "storageSecret").map(String::from).or(existing.storage_secret),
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

fn op_daemon_rollback((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let target_release_id = opt_trimmed(&body, "targetReleaseId")
        .or_else(|| {
            let trimmed = id.trim();
            (!trimmed.is_empty() && trimmed != "local").then_some(trimmed)
        })
        .map(ToString::to_string);
    let reason = opt_trimmed(&body, "reason")
        .unwrap_or("manual_api_rollback")
        .to_string();
    let restart = opt_bool(&body, "restart", false);
    async_op(async move {
        let data_root = st.runtime.data_root().to_path_buf();
        let ui_root = st.ui_root.clone().unwrap_or_else(|| data_root.join("ui"));
        let res = tokio::task::spawn_blocking(move || {
            crate::daemon::rollback_daemon_release_with_ui(
                &data_root,
                Some(&ui_root),
                &reason,
                target_release_id.as_deref(),
            )
        })
        .await
        .map_err(|e| format!("rollback worker failed: {e}"))
        .and_then(|inner| inner);
        match res {
            Ok(mut val) => {
                if restart {
                    let freeze = st
                        .runtime
                        .freeze_for_graceful_restart("daemon_rollback_restart", 1200)
                        .await;
                    let mut restarted = crate::daemon::trigger_daemon_self_restart();
                    if let Some(obj) = restarted.as_object_mut() {
                        obj.insert("freeze".into(), freeze);
                    }
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("restart".into(), restarted);
                    }
                } else if let Some(obj) = val.as_object_mut() {
                    obj.insert("restarted".into(), Value::Bool(false));
                }
                Json(val).into_response()
            }
            Err(err) => super::json_ok_or_bad_request::<String>(Err(err)),
        }
    })
}

fn op_daemon_reverse_rollback((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    let restart = opt_bool(&body, "restart", false);
    async_op(async move {
        let data_root = st.runtime.data_root().to_path_buf();
        let ui_root = st.ui_root.clone().unwrap_or_else(|| data_root.join("ui"));
        let res = tokio::task::spawn_blocking(move || {
            crate::daemon::reverse_rollback_release_with_options(
                &data_root,
                Some(&ui_root),
                &crate::daemon::RollbackHooks::platform_default(),
            )
        })
        .await
        .map_err(|e| format!("reverse rollback worker failed: {e}"))
        .and_then(|inner| inner);
        match res {
            Ok(mut val) => {
                if restart {
                    let freeze = st
                        .runtime
                        .freeze_for_graceful_restart("daemon_reverse_rollback_restart", 1200)
                        .await;
                    let mut restarted = crate::daemon::trigger_daemon_self_restart();
                    if let Some(obj) = restarted.as_object_mut() {
                        obj.insert("freeze".into(), freeze);
                    }
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("restart".into(), restarted);
                    }
                } else if let Some(obj) = val.as_object_mut() {
                    obj.insert("restarted".into(), Value::Bool(false));
                }
                Json(val).into_response()
            }
            Err(err) => super::json_ok_or_bad_request::<String>(Err(err)),
        }
    })
}

fn op_daemon_lkg_promote((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    let reason = opt_trimmed(&body, "reason").unwrap_or("manual").to_string();
    let uptime = st.runtime.uptime_secs();
    let ok_reqs = st.runtime.successful_requests_count();
    let data_root = st.runtime.data_root().to_path_buf();
    let ui_root = st.ui_root.clone().unwrap_or_else(|| data_root.join("ui"));
    async_op(async move {
        let res = tokio::task::spawn_blocking(move || {
            crate::daemon::promote_current_to_lkg_with_ui(
                &data_root,
                &ui_root,
                &reason,
                uptime,
                ok_reqs,
            )
        })
        .await
        .map_err(|e| format!("lkg promote worker failed: {e}"))
        .and_then(|inner| inner);
        super::json_ok_or_bad_request(res)
    })
}

fn op_cluster_promote((st, _, _): ResourceOpCall) -> ResourceOpOutcome {
    let env = st.runtime.promote_local_to_active_ceo();
    sync_resp(Json(json!({ "ok": true, "cluster": st.runtime.cluster_status(), "handover": env })).into_response())
}

fn op_cluster_designate_ceo((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let target = opt_str(&body, "targetNodeId")
        .or_else(|| {
            let trimmed = id.trim();
            (!trimmed.is_empty() && trimmed != "global").then_some(trimmed)
        })
        .unwrap_or("")
        .trim()
        .to_string();
    let local_id = st.runtime.local_node_id();
    if target.is_empty() || target == local_id {
        let env = st.runtime.promote_local_to_active_ceo();
        return sync_resp(
            Json(json!({ "ok": true, "designatedNodeId": local_id, "cluster": st.runtime.cluster_status(), "handover": env }))
                .into_response(),
        );
    }
    async_op(async move {
        let direct_base = st
            .runtime
            .cluster_status()
            .peers
            .get(&target)
            .and_then(|p| p.tailscale_endpoint.clone().or_else(|| p.lan_endpoint.clone()).or_else(|| p.endpoint_url.clone()));
        match crate::node_proxy::dispatch_peer_http_or_zterm(
            &st,
            &target,
            crate::node_proxy::PeerDispatchRequest {
                direct_base: direct_base.as_deref(),
                method: "POST",
                path: "/api/op/cluster/global",
                query: None,
                headers: BTreeMap::from([("content-type".to_string(), "application/json".to_string())]),
                body: Some(json!({ "op": "promote" }).to_string()),
                timeout_secs: 10,
            },
        )
        .await
        {
            Ok(res) if res.status >= 200 && res.status < 300 => {
                (StatusCode::OK, Json(json!({ "ok": true, "designatedNodeId": target, "transport": res.transport }))).into_response()
            }
            Ok(res) => api_error(
                StatusCode::BAD_GATEWAY,
                format!("peer promote failed ({}): {}", res.status, res.body),
            ),
            Err(err) => api_error(StatusCode::BAD_GATEWAY, err),
        }
    })
}

fn op_node_update_override((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let node_id = opt_str(&body, "nodeId").unwrap_or(&id).trim().to_string();
    let mut ov = st
        .runtime
        .read_cluster()
        .node_overrides
        .get(&node_id)
        .cloned()
        .unwrap_or_default();
    if let Some(v) = body.get("nodeType").filter(|v| !v.is_null()) {
        match serde_json::from_value::<ha_operators::node_registry_op::NodeType>(v.clone()) {
            Ok(nt) => ov.node_type = Some(nt),
            Err(e) => return sync_resp(api_error(StatusCode::BAD_REQUEST, format!("invalid nodeType: {e}"))),
        }
    }
    if let Some(v) = body.get("platform").filter(|v| !v.is_null()) {
        match serde_json::from_value::<ha_operators::node_registry_op::NodePlatform>(v.clone()) {
            Ok(p) => ov.platform = Some(p),
            Err(e) => return sync_resp(api_error(StatusCode::BAD_REQUEST, format!("invalid platform: {e}"))),
        }
    }
    if let Some(s) = body.get("displayName").and_then(Value::as_str) {
        let trimmed = s.trim();
        ov.display_name = (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(s) = body.get("note").and_then(Value::as_str) {
        let trimmed = s.trim();
        ov.note = (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(v) = body.get("pinnedServices").filter(|v| !v.is_null()) {
        match serde_json::from_value::<Vec<ha_operators::node_registry_op::NodeServiceKind>>(v.clone()) {
            Ok(svcs) => ov.pinned_services = svcs,
            Err(e) => return sync_resp(api_error(StatusCode::BAD_REQUEST, format!("invalid pinnedServices: {e}"))),
        }
    }
    if let Some(v) = body.get("storageSpec").filter(|v| !v.is_null()) {
        match serde_json::from_value::<ha_operators::node_registry_op::StorageServiceSpec>(v.clone()) {
            Ok(spec) => ov.storage_spec = Some(spec),
            Err(e) => return sync_resp(api_error(StatusCode::BAD_REQUEST, format!("invalid storageSpec: {e}"))),
        }
    }
    if let Some(p) = body.get("storagePriority").and_then(Value::as_u64) {
        ov.storage_priority = Some(p as u32);
    }
    if let Some(a) = body.get("archived").and_then(Value::as_bool) {
        ov.archived = a;
    }
    match st.runtime.update_node_override(&node_id, ov) {
        Ok(saved) => sync_resp(Json(json!({ "ok": true, "nodeId": node_id, "override": saved })).into_response()),
        Err(e) => sync_resp(api_error(StatusCode::CONFLICT, e)),
    }
}

fn op_node_register_manual((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let node_id = opt_str(&body, "nodeId")
        .or_else(|| {
            let trimmed = id.trim();
            (!trimmed.is_empty() && trimmed != "global").then_some(trimmed)
        })
        .unwrap_or("")
        .trim()
        .to_string();
    let display_name = opt_str(&body, "displayName").unwrap_or(&node_id).trim().to_string();
    let node_type = body
        .get("nodeType")
        .and_then(|v| serde_json::from_value::<ha_operators::node_registry_op::NodeType>(v.clone()).ok())
        .unwrap_or(ha_operators::node_registry_op::NodeType::Host);
    let platform = body
        .get("platform")
        .and_then(|v| serde_json::from_value::<ha_operators::node_registry_op::NodePlatform>(v.clone()).ok())
        .unwrap_or(ha_operators::node_registry_op::NodePlatform::Unknown);
    let services = body
        .get("services")
        .and_then(|v| serde_json::from_value::<Vec<ha_operators::node_registry_op::NodeServiceKind>>(v.clone()).ok())
        .unwrap_or_default();
    let storage_spec = body
        .get("storageSpec")
        .filter(|v| !v.is_null())
        .and_then(|v| serde_json::from_value::<ha_operators::node_registry_op::StorageServiceSpec>(v.clone()).ok());
    let entry = ha_operators::node_registry_op::ManualNodeEntry {
        node_id: node_id.clone(),
        display_name,
        node_type,
        platform,
        probe_host: opt_str(&body, "probeHost").map(String::from),
        probe_port: body.get("probePort").and_then(Value::as_u64).map(|p| p as u16),
        services,
        storage_spec,
        note: opt_str(&body, "note").map(String::from),
        last_online: false,
        last_latency_ms: None,
        last_probed_at_ms: None,
        last_probe_error: None,
    };
    match st.runtime.register_manual_node(entry) {
        Ok(saved) => {
            if tokio::runtime::Handle::try_current().is_ok() {
                let rt = std::sync::Arc::clone(&st.runtime);
                let nid = node_id.clone();
                tokio::spawn(async move {
                    if let Err(err) = rt.probe_tier0_node(&nid).await {
                        eprintln!("[cluster] initial manual probe failed for node={nid}: {err}");
                    }
                });
            }
            sync_resp(Json(json!({ "ok": true, "node": saved })).into_response())
        }
        Err(e) => sync_resp(api_error(StatusCode::CONFLICT, e)),
    }
}

fn op_node_archive((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let node_id = opt_str(&body, "nodeId").unwrap_or(&id).trim().to_string();
    let archived = body.get("archived").and_then(Value::as_bool).unwrap_or(true);
    match st.runtime.archive_node(&node_id, archived) {
        Ok(saved) => sync_resp(Json(json!({ "ok": true, "nodeId": node_id, "override": saved })).into_response()),
        Err(e) => sync_resp(api_error(StatusCode::CONFLICT, e)),
    }
}

fn op_storage_set_default((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    let scope = opt_str(&body, "scope").unwrap_or("global");
    let project_id = opt_str(&body, "projectId");
    let node_id = body.get("nodeId").and_then(Value::as_str);
    match st.runtime.set_default_storage(scope, project_id, node_id) {
        Ok(policy) => sync_resp(Json(json!({ "ok": true, "policy": policy, "storagePool": st.runtime.storage_pool_snapshot(project_id) })).into_response()),
        Err(e) => sync_resp(api_error(StatusCode::CONFLICT, e)),
    }
}

fn op_storage_probe_node((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let node_id = opt_str(&body, "nodeId").unwrap_or(&id).trim().to_string();
    async_op(async move {
        match st.runtime.probe_tier0_node(&node_id).await {
            Ok(v) => (StatusCode::OK, Json(v)).into_response(),
            Err(e) => api_error(StatusCode::BAD_REQUEST, e),
        }
    })
}

fn op_qqbot_qr_start((st, _id, _body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move { super::json_ok_or_bad_request(st.runtime.qqbot_start_qr_pair().await) })
}

fn op_qqbot_qr_cancel((st, _, _): ResourceOpCall) -> ResourceOpOutcome {
    sync_resp(Json(st.runtime.qqbot_cancel_qr_pair()).into_response())
}

fn op_qqbot_pair_code((st, _id, _body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        if let Err(err) = st.runtime.qqbot_start_gateway(st.runtime.gateway_port()).await {
            return api_error(StatusCode::INTERNAL_SERVER_ERROR, err);
        }
        match st.runtime.qqbot_generate_pair_code() {
            Ok(v) => (StatusCode::OK, Json(v)).into_response(),
            Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e),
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

fn parse_mode_field<T: DeserializeOwned>(body: &Value) -> Result<T, String> {
    ha_config::JsonOpArgs(body)
        .parse_strict::<T>("mode")?
        .ok_or_else(|| "missing required `mode` field".to_string())
}

fn op_runtime_set_mode((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(parse_mode_field(&body).map(|m| json!({ "ok": true, "sandboxMode": st.runtime.set_sandbox_mode(m) })))
}

fn op_runtime_set_busy_input_mode((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(parse_mode_field(&body).map(|m| json!({ "ok": true, "busyInputMode": st.runtime.set_busy_input_mode(m) })))
}

fn op_runtime_set_memory_audit_trigger_mode((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(parse_mode_field(&body).map(|m| json!({ "ok": true, "memoryAuditTriggerMode": st.runtime.set_memory_audit_trigger_mode(m) })))
}

fn op_runtime_set_self_source_repo((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    let raw = body
        .get("selfSourceRepoPath")
        .and_then(Value::as_str);
    ResourceOpOutcome::Ready(match st.runtime.set_self_source_repo_path(raw) {
        Ok(effective) => Json(json!({
            "ok": true,
            "selfSourceRepoPath": effective,
            "selfSourceProjectId": st.runtime.self_source_project_id(),
            "selfSourceTechMasterAgentKey": st.runtime.self_source_tech_master_agent_key(),
        }))
        .into_response(),
        Err(err) => super::json_ok_or_bad_request::<String>(Err(err.to_string())),
    })
}

fn resource_body_payload(body: &Value, nested_field: &str) -> Value {
    if let Some(inner) = body.get(nested_field) {
        return inner.clone();
    }
    let mut stripped = body.clone();
    if let Some(obj) = stripped.as_object_mut() {
        obj.remove("op");
    }
    stripped
}

fn apply_resource_body_patch<T, R>(
    body: &Value,
    nested_field: &str,
    label: &str,
    apply: impl FnOnce(T) -> Result<R, String>,
    wrap: impl FnOnce(R) -> Value,
) -> ResourceOpOutcome
where
    T: serde::de::DeserializeOwned,
{
    sync_ok((|| -> Result<Value, String> {
        let payload = resource_body_payload(body, nested_field);
        let parsed: T = serde_json::from_value(payload)
            .map_err(|e| format!("invalid {label} payload: {e}"))?;
        Ok(wrap(apply(parsed)?))
    })())
}

fn op_runtime_set_bedrock_tunables((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    apply_resource_body_patch(
        &body,
        "tunables",
        "bedrockTunables",
        |next: ha_types::BedrockTunables| st.runtime.set_bedrock_tunables(next),
        |applied| json!({ "ok": true, "tunables": applied }),
    )
}

fn op_runtime_reload_settings((st, _, _body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.reload_runtime_settings_from_disk().map(|tunables| {
        json!({
            "ok": true,
            "tunables": tunables,
        })
    }))
}

fn op_runtime_save_ui_state((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    let parsed = serde_json::from_value::<ha_runtime::ui_state::PersistedUiStatePatch>(
        resource_body_payload(&body, "state"),
    )
    .map_err(|e| format!("invalid ui_state payload: {e}"));
    sync_ok(parsed
        .and_then(|patch| st.runtime.save_ui_state(patch))
        .map(|saved| json!({ "ok": true, "state": saved })))
}

fn op_runtime_resolve_startup_gate((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    let allow_inference = opt_bool(&body, "allowInference", false);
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
    let reveal = opt_bool(&body, "reveal", false);
    let Some(resolved) = st.runtime.resolve_doc_path_in_workspaces(raw_path, opt_str(&body, "cwd")) else {
        return sync_resp(Json(json!({ "ok": false, "error": format!("未找到文档：{raw_path}") })).into_response());
    };
    let status_res = if cfg!(target_os = "macos") {
        let mut cmd = std::process::Command::new("open");
        if reveal {
            cmd.arg("-R");
        }
        cmd.arg(&resolved).status()
    } else {
        let target = if reveal {
            resolved.parent().unwrap_or(resolved.as_path())
        } else {
            resolved.as_path()
        };
        std::process::Command::new("xdg-open").arg(target).status()
    };
    let resp = match status_res {
        Ok(s) if s.success() => json!({ "ok": true, "path": resolved.display().to_string(), "revealed": reveal }),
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
                let _req_count = st.runtime.record_successful_request();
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
                let _req_count = st.runtime.record_successful_request();
                Json(val).into_response()
            }
            Err(err) => super::json_ok_or_bad_request::<String>(Err(err.to_string())),
        }
    })
}

fn op_zterm_deliver((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let raw_path = opt_str(&body, "path").unwrap_or("").trim().to_string();
        if raw_path.is_empty() {
            return super::json_ok_or_bad_request::<String>(Err("zterm.deliver requires `path`".into()));
        }
        let hint_cwd = opt_str(&body, "cwd").map(String::from);
        let Some(resolved) = st
            .runtime
            .resolve_doc_path_in_workspaces(&raw_path, hint_cwd.as_deref())
        else {
            return super::json_ok_or_bad_request::<String>(Err(format!("未找到待投递文件：{raw_path}")));
        };
        let target = opt_str(&body, "target").map(String::from);
        let message = opt_str(&body, "message").map(String::from);
        let res = st
            .runtime
            .zterm_deliver_local_file(
                &resolved,
                target.as_deref(),
                message.as_deref(),
                Some("HumanAgent"),
                None,
            )
            .await;
        super::json_ok_or_bad_request(res)
    })
}

fn op_zterm_hub_pull((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let item_id = opt_str(&body, "itemId").unwrap_or("").trim().to_string();
        if item_id.is_empty() {
            return super::json_ok_or_bad_request::<String>(Err("zterm.hub_pull requires `itemId`".into()));
        }
        let dest_dir = opt_str(&body, "destDir").map(String::from);
        let res = st
            .runtime
            .zterm_file_hub_op("pull", None, None, Some(&item_id), dest_dir.as_deref(), None)
            .await;
        super::json_ok_or_bad_request(res)
    })
}

fn op_zterm_exec((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let device = opt_str(&body, "device").unwrap_or("").trim().to_string();
        let command = opt_str(&body, "command").unwrap_or("").trim().to_string();
        if device.is_empty() || command.is_empty() {
            return super::json_ok_or_bad_request::<String>(Err(
                "zterm.exec requires non-empty `device` and `command`".into(),
            ));
        }
        let session = opt_str(&body, "session").map(String::from);
        let cwd = opt_str(&body, "cwd").map(String::from);
        let ttl = opt_str(&body, "ttl").map(String::from);
        let timeout_secs = body.get("timeoutSec").and_then(Value::as_u64);
        let use_sudo = body
            .get("useSudo")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let res = st
            .runtime
            .zterm_exec_direct(ZtermExecDirectInput {
                device: &device,
                raw_cmd: &command,
                session: session.as_deref(),
                cwd: cwd.as_deref(),
                ttl: ttl.as_deref(),
                timeout_secs: timeout_secs,
                use_sudo: use_sudo,
            })
            .await;
        match res {
            Ok(val) => {
                let _req_count = st.runtime.record_successful_request();
                Json(val).into_response()
            }
            Err(err) => super::json_ok_or_bad_request::<String>(Err(err)),
        }
    })
}

fn op_connection_route_update_policy((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.update_connection_route_policy(&body))
}

fn op_hot_override_manage((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(st.runtime.manage_hot_override_json(&id, &body))
}

fn op_plugin_stage((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    let manifest_res = body
        .get("manifest")
        .ok_or_else(|| "plugin.stage requires `manifest`".to_string())
        .and_then(|v| {
            serde_json::from_value::<ha_types::PluginManifest>(v.clone())
                .map_err(|e| format!("invalid `manifest`: {e}"))
        });
    let manifest = match manifest_res {
        Ok(m) => m,
        Err(err) => return ResourceOpOutcome::Ready(super::json_ok_or_bad_request::<String>(Err(err))),
    };
    let mut owned_files: Vec<(String, Vec<u8>)> = Vec::new();
    if let Some(bundle_val) = body.get("bundleFiles") {
        if !bundle_val.is_null() {
            let Some(obj) = bundle_val.as_object() else {
                return ResourceOpOutcome::Ready(super::json_ok_or_bad_request::<String>(Err(
                    "`bundleFiles` must be a string-to-string object".to_string(),
                )));
            };
            for (k, v) in obj {
                let Some(s) = v.as_str() else {
                    return ResourceOpOutcome::Ready(super::json_ok_or_bad_request::<String>(Err(
                        format!("`bundleFiles.{k}` must be a string"),
                    )));
                };
                owned_files.push((k.clone(), s.as_bytes().to_vec()));
            }
        }
    }
    let refs: Vec<(&str, &[u8])> = owned_files
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    let files_opt = (!refs.is_empty()).then_some(refs.as_slice());
    ResourceOpOutcome::Ready(
        match st.runtime.plugin_host.registry.stage_plugin_bundle(&manifest, files_opt) {
            Ok(entry) => Json(json!({ "ok": true, "entry": entry })).into_response(),
            Err(err) => super::json_ok_or_bad_request::<String>(Err(err)),
        },
    )
}

fn op_plugin_rehearse((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let action = opt_str(&body, "action").unwrap_or("").trim().to_string();
        let plugin_id = opt_str(&body, "pluginId")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                let trimmed = id.trim();
                (!trimmed.is_empty() && trimmed != "global").then(|| trimmed.to_string())
            })
            .unwrap_or_default();
        let version = opt_str(&body, "version").unwrap_or("").trim().to_string();
        if plugin_id.is_empty() || version.is_empty() {
            return super::json_ok_or_bad_request::<String>(Err(
                "plugin.rehearse requires non-empty `pluginId` and `version`".into(),
            ));
        }
        match ha_operators::server_wire_op::parse_plugin_rehearse_action(action.as_str()) {
            Some(ha_operators::server_wire_op::PluginRehearseAction::Begin) => {
                let smoke = opt_str(&body, "smokeDirective").map(ToString::to_string);
                let spawn_subagent = body
                    .get("spawnSubagent")
                    .and_then(Value::as_bool)
                    .unwrap_or_else(|| smoke.is_some());
                match st
                    .runtime
                    .begin_plugin_rehearsal_with_task(
                        &plugin_id,
                        &version,
                        smoke.as_deref(),
                        spawn_subagent,
                    )
                    .await
                {
                    Ok(session) => {
                        Json(json!({ "ok": true, "action": "begin", "session": session }))
                            .into_response()
                    }
                    Err(err) => super::json_ok_or_bad_request::<String>(Err(err)),
                }
            }
            Some(ha_operators::server_wire_op::PluginRehearseAction::Complete) => {
                let e2e_task_id = opt_str(&body, "e2eTaskId").map(ToString::to_string);
                let summary = opt_str(&body, "summary").unwrap_or("").to_string();
                match st
                    .runtime
                    .complete_plugin_rehearsal_verified(
                        &plugin_id,
                        &version,
                        e2e_task_id.as_deref(),
                        &summary,
                    )
                    .await
                {
                    Ok(outcome) => Json(json!({
                        "ok": outcome.passed,
                        "action": "complete",
                        "outcome": outcome,
                    }))
                    .into_response(),
                    Err(err) => super::json_ok_or_bad_request::<String>(Err(err)),
                }
            }
            None => super::json_ok_or_bad_request::<String>(Err(format!(
                "unsupported plugin.rehearse action: '{action}'"
            ))),
        }
    })
}

fn op_plugin_promote((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let plugin_id = opt_str(&body, "pluginId")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                let trimmed = id.trim();
                (!trimmed.is_empty() && trimmed != "global").then(|| trimmed.to_string())
            })
            .unwrap_or_default();
        let version = opt_str(&body, "version").unwrap_or("").trim().to_string();
        if plugin_id.is_empty() || version.is_empty() {
            return super::json_ok_or_bad_request::<String>(Err(
                "plugin.promote requires non-empty `pluginId` and `version`".into(),
            ));
        }
        let human_confirmed = body
            .get("humanConfirmed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        match st
            .runtime
            .plugin_host
            .promote_plugin(&plugin_id, &version, human_confirmed)
            .await
        {
            Ok(ha_runtime::plugin_host::PromotePluginOutcome::PromotedToDraining {
                entry,
                previous_active,
            }) => Json(json!({
                "ok": true,
                "decision": "promoted",
                "previousActive": previous_active,
                "entry": entry,
            }))
            .into_response(),
            Ok(ha_runtime::plugin_host::PromotePluginOutcome::RequiresHumanApproval {
                entry,
                reason,
            }) => Json(json!({
                "ok": false,
                "decision": "requires_human_approval",
                "reason": reason,
                "entry": entry,
            }))
            .into_response(),
            Ok(ha_runtime::plugin_host::PromotePluginOutcome::RejectedMissingRehearsal {
                reason,
            }) => super::json_ok_or_bad_request::<String>(Err(reason)),
            Err(err) => super::json_ok_or_bad_request::<String>(Err(err)),
        }
    })
}

fn op_plugin_rollback((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let plugin_id = opt_str(&body, "pluginId")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                let trimmed = id.trim();
                (!trimmed.is_empty() && trimmed != "global").then(|| trimmed.to_string())
            })
            .unwrap_or_default();
        if plugin_id.is_empty() {
            return super::json_ok_or_bad_request::<String>(Err(
                "plugin.rollback requires non-empty `pluginId`".into(),
            ));
        }
        let reason = opt_str(&body, "reason")
            .unwrap_or("human UI plugin rollback")
            .to_string();
        match st.runtime.plugin_host.rollback_plugin(&plugin_id, &reason).await {
            Ok(entry) => Json(json!({ "ok": true, "reason": reason, "entry": entry })).into_response(),
            Err(err) => super::json_ok_or_bad_request::<String>(Err(err)),
        }
    })
}

fn op_plugin_set_auto_evolve((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    let Some(enabled) = body.get("enabled").and_then(Value::as_bool) else {
        return ResourceOpOutcome::Ready(super::json_ok_or_bad_request::<String>(Err(
            "plugin.set_auto_evolve requires boolean `enabled`".into(),
        )));
    };
    ResourceOpOutcome::Ready(match st.runtime.set_rsi_auto_evolve_enabled(enabled) {
        Ok(val) => Json(json!({ "ok": true, "rsiAutoEvolveEnabled": val })).into_response(),
        Err(err) => super::json_ok_or_bad_request::<String>(Err(err)),
    })
}

fn op_upgrade_approve((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let request_id = opt_str(&body, "requestId")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            let trimmed = id.trim();
            (!trimmed.is_empty() && trimmed != "global").then(|| trimmed.to_string())
        })
        .unwrap_or_default();
    if request_id.is_empty() {
        return ResourceOpOutcome::Ready(super::json_ok_or_bad_request::<String>(Err(
            "upgrade.approve requires non-empty `requestId`".into(),
        )));
    }
    let auto_promote_low_risk = body
        .get("autoPromoteLowRisk")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    ResourceOpOutcome::Ready(
        match st
            .runtime
            .upgrade_inbox
            .approve_request(&request_id, auto_promote_low_risk, "human")
        {
            Ok(record) => {
                if let Some(tm_key) = st.runtime.self_source_tech_master_agent_key() {
                    let project_id = st.runtime.self_source_project_id();
                    if let Err(err) = st.runtime.enqueue_inbox_item(
                        ha_runtime::inbox::InboxEnqueueInput {
                            target_agent_key: tm_key,
                            project_id,
                            category: ha_types::InboxCategory::Approval,
                            priority: ha_types::InboxPriority::P1,
                            title: format!("升级请求已获批：{request_id}"),
                            summary: format!(
                                "目标：{}；摘要：{}；建议工作树：{}；autoPromoteLowRisk={}",
                                record.target_plugin,
                                record.summary,
                                record.worktree_hint.as_deref().unwrap_or(""),
                                record.auto_promote_low_risk,
                            ),
                            source: "upgrade.approve".to_string(),
                            dedupe_key: Some(format!("upgrade-approved:{request_id}")),
                            ref_task_id: None,
                            ref_ticket_id: None,
                        },
                    ) {
                        eprintln!(
                            "[ha-server][upgrade.approve] failed to enqueue TechMaster wake notice for {request_id}: {err}"
                        );
                    }
                }
                Json(json!({ "ok": true, "request": record })).into_response()
            }
            Err(err) => super::json_ok_or_bad_request::<String>(Err(err)),
        },
    )
}

fn op_upgrade_reject((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let request_id = opt_str(&body, "requestId")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            let trimmed = id.trim();
            (!trimmed.is_empty() && trimmed != "global").then(|| trimmed.to_string())
        })
        .unwrap_or_default();
    if request_id.is_empty() {
        return ResourceOpOutcome::Ready(super::json_ok_or_bad_request::<String>(Err(
            "upgrade.reject requires non-empty `requestId`".into(),
        )));
    }
    let reason = opt_str(&body, "reason");
    ResourceOpOutcome::Ready(
        match st
            .runtime
            .upgrade_inbox
            .reject_request(&request_id, reason, "human")
        {
            Ok(record) => Json(json!({ "ok": true, "request": record })).into_response(),
            Err(err) => super::json_ok_or_bad_request::<String>(Err(err)),
        },
    )
}

fn op_connection_route_probe((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    ResourceOpOutcome::Future(Box::pin(async move {
        let target_id = body
            .get("nodeId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                let trimmed = id.trim();
                (!trimmed.is_empty() && trimmed != "global").then(|| trimmed.to_string())
            });
        let include_udp = body
            .get("includeUdpPunch")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if let Some(nid) = target_id {
            let res = st.runtime.probe_node_routes(&nid, include_udp).await;
            return Json(res).into_response();
        }
        let status = st.runtime.connection_route_status_json(None).await;
        let mut results = Vec::new();
        if let Some(nodes) = status.get("nodes").and_then(Value::as_array) {
            for n in nodes {
                if let Some(nid) = n.get("nodeId").and_then(Value::as_str) {
                    results.push(st.runtime.probe_node_routes(nid, include_udp).await);
                }
            }
        }
        Json(json!({ "ok": true, "results": results })).into_response()
    }))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderDefaultsReq {
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    routing_scope: Option<String>,
    #[serde(default)]
    clear_project_override: bool,
    default_provider: Option<String>,
    default_model: Option<String>,
    #[serde(default)]
    default_fallback_provider: Option<String>,
    #[serde(default)]
    default_fallback_model: Option<String>,
    #[serde(default)]
    default_failover_strategy: Option<String>,
    #[serde(default)]
    subagent_defaults: std::collections::BTreeMap<String, ha_config::SubagentDefaultConfig>,
    #[serde(default)]
    image_generation: Option<ha_config::ImageGenerationConfig>,
}

fn op_daemon_apply_update_restart((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(crate::node_proxy::apply_daemon_update_restart(st, body))
}

fn op_provider_upsert((st, _, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let raw: Value = parse_body(&body)?;
        let entry: ha_config::ProviderPoolEntry =
            serde_json::from_value(raw.clone()).map_err(|e| format!("invalid provider entry: {e}"))?;
        let provider_id = entry.id.clone();
        let max_inflight_update = raw.as_object().and_then(|obj| {
            obj.get("maxInFlight")
                .or_else(|| obj.get("max_in_flight"))
                .map(|v| {
                    if v.is_null() {
                        Ok(None)
                    } else {
                        v.as_u64()
                            .map(|n| Some(n as usize))
                            .ok_or_else(|| "maxInFlight must be a non-negative integer or null".to_string())
                    }
                })
        });
        let view = st.runtime.upsert_provider_pool_entry(entry).map_err(err_str)?;
        if let Some(cap_res) = max_inflight_update {
            let cap = cap_res?;
            return st
                .runtime
                .set_provider_max_inflight(&provider_id, cap)
                .map_err(err_str);
        }
        Ok(view)
    })())
}

fn op_provider_set_defaults((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let req: ProviderDefaultsReq = match parse_body(&body) {
            Ok(r) => r,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e)),
        };
        let scoped_pid = req
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("global"))
            .map(ToString::to_string);
        let is_ceo_scope = req
            .routing_scope
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| s.eq_ignore_ascii_case("ceo"));
        let scope = match ha_operators::provider_routing_op::resolve_provider_defaults_scope(
            scoped_pid.is_some(),
            is_ceo_scope,
        ) {
            Ok(s) => s,
            Err(e) => return super::json_ok_or_bad_request::<String>(Err(e.to_string())),
        };
        match scope {
            ha_operators::provider_routing_op::ProviderDefaultsScope::ProjectOverride => {
                let Some(pid) = scoped_pid else {
                    return super::json_ok_or_bad_request::<String>(Err(
                        "projectId is required for project provider override".to_string(),
                    ));
                };
                let warnings = if req.clear_project_override {
                    Vec::new()
                } else {
                    match st
                        .runtime
                        .validate_provider_routing_with_probe(
                            req.default_provider.as_deref(),
                            req.default_fallback_provider.as_deref(),
                            &req.subagent_defaults,
                        )
                        .await
                    {
                        Ok(w) => w,
                        Err(e) => return super::json_ok_or_bad_request::<String>(Err(e.to_string())),
                    }
                };
                match st.runtime.update_project_provider_overrides(
                    &pid,
                    req.default_provider,
                    req.default_model,
                    req.default_fallback_provider,
                    req.default_fallback_model,
                    req.default_failover_strategy,
                    req.subagent_defaults,
                    req.clear_project_override,
                ) {
                    Ok(mut view) => {
                        if let Err(e) = st.runtime.sync_open_tasks_to_live_routing(
                            ha_runtime::provider_router::LiveRoutingSyncScope::Project(&pid),
                        ) {
                            return super::json_ok_or_bad_request::<String>(Err(format!(
                                "项目路由配置已保存，但同步未结案任务与 Worker 失败：{e}"
                            )));
                        }
                        if !warnings.is_empty() {
                            if let Some(obj) = view.as_object_mut() {
                                obj.insert("warnings".into(), json!(warnings));
                            }
                        }
                        super::json_ok_or_bad_request::<String>(Ok(view))
                    }
                    Err(e) => super::json_ok_or_bad_request::<String>(Err(e.to_string())),
                }
            }
            ha_operators::provider_routing_op::ProviderDefaultsScope::CeoRoleOverride => {
                let empty_roles = std::collections::BTreeMap::new();
                let warnings = if req
                    .default_provider
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty())
                {
                    match st
                        .runtime
                        .validate_provider_routing_with_probe(
                            req.default_provider.as_deref(),
                            None,
                            &empty_roles,
                        )
                        .await
                    {
                        Ok(w) => w,
                        Err(e) => return super::json_ok_or_bad_request::<String>(Err(e.to_string())),
                    }
                } else {
                    Vec::new()
                };
                let ceo_patch = req.subagent_defaults.get("ceo");
                match st.runtime.update_ceo_provider_override(
                    req.default_provider,
                    req.default_model,
                    ceo_patch,
                ) {
                    Ok(mut view) => {
                        if let Err(e) = st.runtime.sync_open_tasks_to_live_routing(
                            ha_runtime::provider_router::LiveRoutingSyncScope::Ceo,
                        ) {
                            return super::json_ok_or_bad_request::<String>(Err(format!(
                                "CEO 路由配置已保存，但同步未结案任务与 Worker 失败：{e}"
                            )));
                        }
                        if !warnings.is_empty() {
                            if let Some(obj) = view.as_object_mut() {
                                obj.insert("warnings".into(), json!(warnings));
                            }
                        }
                        super::json_ok_or_bad_request::<String>(Ok(view))
                    }
                    Err(e) => super::json_ok_or_bad_request::<String>(Err(e.to_string())),
                }
            }
            ha_operators::provider_routing_op::ProviderDefaultsScope::GlobalDefaults => {
                let warnings = match st
                    .runtime
                    .validate_provider_routing_with_probe(
                        req.default_provider.as_deref(),
                        req.default_fallback_provider.as_deref(),
                        &req.subagent_defaults,
                    )
                    .await
                {
                    Ok(w) => w,
                    Err(e) => return super::json_ok_or_bad_request::<String>(Err(e.to_string())),
                };
                if let Some(img_cfg) = req.image_generation {
                    if let Err(e) = st.runtime.update_image_generation_config(img_cfg) {
                        return super::json_ok_or_bad_request::<String>(Err(e.to_string()));
                    }
                }
                match st.runtime.update_provider_defaults(
                    req.default_provider,
                    req.default_model,
                    req.default_fallback_provider,
                    req.default_fallback_model,
                    req.subagent_defaults,
                ) {
                    Ok(mut view) => {
                        if let Err(e) = st.runtime.sync_open_tasks_to_live_routing(
                            ha_runtime::provider_router::LiveRoutingSyncScope::Global,
                        ) {
                            return super::json_ok_or_bad_request::<String>(Err(format!(
                                "全局路由配置已保存，但同步未结案任务与 Worker 失败：{e}"
                            )));
                        }
                        if !warnings.is_empty() {
                            if let Some(obj) = view.as_object_mut() {
                                obj.insert("warnings".into(), json!(warnings));
                            }
                        }
                        super::json_ok_or_bad_request::<String>(Ok(view))
                    }
                    Err(e) => super::json_ok_or_bad_request::<String>(Err(e.to_string())),
                }
            }
        }
    })
}

fn op_workspace_create((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let cwd = req_str(&body, "cwd")?;
        let name = opt_str(&body, "name").unwrap_or("");
        let machine_id = opt_trimmed(&body, "machineId").map(String::from);
        let machine_name = opt_trimmed(&body, "machineName").map(String::from);
        let workspace_id = opt_trimmed(&body, "workspaceId");
        let project_id = opt_trimmed(&body, "projectId");
        let project_name = opt_trimmed(&body, "projectName");
        let create_if_missing = opt_bool(&body, "createIfMissing", false);
        let has_sync_fields = workspace_id.is_some()
            || project_id.is_some()
            || project_name.is_some()
            || create_if_missing;
        if machine_id.is_none() && has_sync_fields {
            let ws = st
                .runtime
                .upsert_synced_workspace(
                    workspace_id,
                    name,
                    cwd,
                    project_id,
                    project_name,
                    create_if_missing,
                )
                .map_err(err_str)?;
            return Ok(json!({ "workspace": ws }));
        }
        let ws = st
            .runtime
            .create_workspace_with_machine(name, cwd, machine_id, machine_name);
        st.runtime.broadcast_update(
            "workspaces.updated",
            json!({ "workspaceId": ws.id, "machineId": ws.machine_id }),
        );
        Ok(json!({ "workspace": ws }))
    })())
}

fn op_workspace_update((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(
        st.runtime
            .update_workspace(&id, opt_str(&body, "name"), opt_str(&body, "cwd"))
            .map(|ws| json!({ "workspace": ws }))
            .map_err(err_str),
    )
}

fn op_workspace_delete((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let force = body.get("force").and_then(Value::as_bool).unwrap_or(false);
        let res = st
            .runtime
            .delete_workspace_with_force(&id, force)
            .await
            .map(|()| json!({ "deleted": true, "id": id, "forced": force }))
            .map_err(err_str);
        super::json_ok_or_bad_request(res)
    })
}

fn op_workspace_create_project((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok(
        st.runtime
            .create_project(&id, opt_str(&body, "name").unwrap_or(""))
            .map(|p| json!(p))
            .map_err(err_str),
    )
}

fn op_project_update((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    let args = ha_config::JsonOpArgs(&body);
    let high_concurrency = args.opt_bool("highConcurrency");
    let max_concurrency = opt_u64(&body, "maxConcurrency").map(|n| n as usize);
    let berserk_mode = args.opt_bool("berserkMode");
    sync_ok(
        st.runtime
            .update_project_and_reconcile_automation(
                &id,
                ha_runtime::ProjectAutomationPatch {
                    name: opt_str(&body, "name"),
                    cwd: opt_str(&body, "cwd"),
                    auto_audit_enabled: args.opt_bool("autoAuditEnabled"),
                    auto_audit_bug_threshold: opt_u64(&body, "autoAuditBugThreshold").map(|n| n as usize),
                    auto_dispatch_bugs_enabled: args.opt_bool("autoDispatchBugsEnabled"),
                    auto_dispatch_idle_threshold: opt_u64(&body, "autoDispatchIdleThreshold").map(|n| n as usize),
                    auto_dispatch_cooldown_secs: opt_u64(&body, "autoDispatchCooldownSecs"),
                    high_concurrency,
                    max_concurrency,
                    berserk_mode,
                },
            )
            .map(|(p, auto_status)| {
                let swarm_conc = st.runtime.project_swarm_concurrency_json(Some(&id));
                json!({
                    "ok": true,
                    "project": p,
                    "autoDispatchStatus": auto_status,
                    "swarmConcurrency": swarm_conc,
                })
            })
            .map_err(err_str),
    )
}

fn op_project_delete((st, id, body): ResourceOpCall) -> ResourceOpOutcome {
    async_op(async move {
        let force = body.get("force").and_then(Value::as_bool).unwrap_or(false);
        let res = st
            .runtime
            .delete_project_with_force(&id, force)
            .await
            .map(|()| json!({ "deleted": true, "id": id, "forced": force }))
            .map_err(err_str);
        super::json_ok_or_bad_request(res)
    })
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
        ha_runtime::bugs::create_bug_via_chip(
            &st.runtime,
            BugCreateChipInput {
                project_id: pid,
                kind: kind,
                title: title,
                description: description,
                severity: severity,
                source: source,
                tags: tags,
                evidence: evidence,
                created_by: "user",
            },
        )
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
        let sender_meta = body
            .get("senderMeta")
            .cloned()
            .and_then(|v| serde_json::from_value::<ha_types::QqbotOutboundSenderMeta>(v).ok());
        super::json_ok_or_bad_request(
            st.runtime
                .qqbot_send_with_meta(text, image_path, file_path, file_name, sender_meta.as_ref())
                .await,
        )
    })
}

fn utc_date_bucket() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // Howard Hinnant civil-from-days algorithm for UTC YYYY-MM-DD.
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

fn sanitize_inbound_file_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let base = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') || (!c.is_ascii() && !c.is_control()) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stripped = cleaned.trim_matches(|c| c == '.' || c == ' ');
    let candidate = if stripped.is_empty() { "attachment.bin" } else { stripped };
    let truncated: String = candidate.chars().take(120).collect();
    if truncated.is_empty() {
        "attachment.bin".to_string()
    } else {
        truncated
    }
}

pub(crate) fn persist_inbound_file(
    data_root: &std::path::Path,
    file_name: &str,
    mime_type: &str,
    data_base64: &str,
) -> Result<Value, String> {
    const MAX_INBOUND_FILE_BYTES: usize = 25 * 1024 * 1024;
    let raw_b64 = data_base64
        .trim()
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(";base64,").map(|(_, b)| b))
        .unwrap_or(data_base64.trim());
    let bytes = ha_types::base64_decode(raw_b64)
        .map_err(|err| format!("invalid base64 payload: {err}"))?;
    if bytes.is_empty() {
        return Err("file payload is empty".to_string());
    }
    if bytes.len() > MAX_INBOUND_FILE_BYTES {
        return Err(format!("file exceeds 25MB limit ({} bytes)", bytes.len()));
    }
    let safe_name = sanitize_inbound_file_name(file_name);
    let date_dir = data_root
        .join("artifacts")
        .join("inbound")
        .join(utc_date_bucket());
    std::fs::create_dir_all(&date_dir)
        .map_err(|err| format!("failed to create inbound directory: {err}"))?;
    let short_id = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let target_path = date_dir.join(format!("{short_id}-{safe_name}"));
    std::fs::write(&target_path, &bytes)
        .map_err(|err| format!("failed to write inbound file: {err}"))?;
    let abs_path = std::fs::canonicalize(&target_path).unwrap_or(target_path);
    Ok(json!({
        "ok": true,
        "path": abs_path.to_string_lossy(),
        "fileName": safe_name,
        "mimeType": if mime_type.trim().is_empty() { "application/octet-stream" } else { mime_type.trim() },
        "sizeBytes": bytes.len(),
    }))
}

fn op_system_upload_inbound_file((st, _id, body): ResourceOpCall) -> ResourceOpOutcome {
    sync_ok((|| -> Result<Value, String> {
        let file_name = req_str(&body, "fileName")?;
        let mime_type = opt_str(&body, "mimeType").unwrap_or("application/octet-stream");
        let data_base64 = req_str(&body, "dataBase64")?;
        persist_inbound_file(st.runtime.data_root(), file_name, mime_type, data_base64)
    })())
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

// @table:protocols protocol=http_resource_op module=http_api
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
    op_row("agent.session_create", "Task", None, "human_ui_only", op_agent_session_create),
    op_row("agent.session_select", "Task", None, "human_ui_only", op_agent_session_select),
    op_row("agent.session_revive", "Task", None, "human_ui_only", op_agent_session_revive),
    op_row("agent.session_rename", "Task", None, "human_ui_only", op_agent_session_rename),
    op_row("agent.session_archive", "Task", None, "human_ui_only", op_agent_session_archive),
    op_row("agent.session_restore", "Task", None, "human_ui_only", op_agent_session_restore),
    op_row("agent.session_delete", "Task", None, "human_ui_only", op_agent_session_delete),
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
    op_row("node.update_override", "ClusterNodeState", None, "human_ui_only", op_node_update_override),
    op_row("node.register_manual", "ClusterNodeState", None, "human_ui_only", op_node_register_manual),
    op_row("node.archive", "ClusterNodeState", None, "human_ui_only", op_node_archive),
    op_row("storage.set_default", "ClusterNodeState", None, "human_ui_only", op_storage_set_default),
    op_row("storage.probe_node", "ClusterNodeState", None, "human_ui_only", op_storage_probe_node),
    op_row("vault.save", "MachineVault", None, "human_only_law", op_vault_save),
    op_row("vault.delete", "MachineVault", None, "human_only_law", op_vault_delete),
    op_row("daemon.permission_activate", "RuntimeGovernanceState", None, "human_ui_only", op_daemon_permission_activate),
    op_row("daemon.permissions_complete", "RuntimeGovernanceState", None, "human_ui_only", op_daemon_permissions_complete),
    op_row("daemon.restart", "DaemonReleaseManifest", None, "human_ui_only", op_daemon_restart),
    op_row("daemon.rollback", "DaemonReleaseManifest", None, "human_ui_only", op_daemon_rollback),
    op_row("daemon.reverse_rollback", "DaemonReleaseManifest", None, "human_ui_only", op_daemon_reverse_rollback),
    op_row("daemon.lkg_promote", "DaemonReleaseManifest", None, "human_ui_only", op_daemon_lkg_promote),
    op_row("cluster.promote", "ClusterNodeState", None, "human_ui_only", op_cluster_promote),
    op_row("cluster.designate_ceo", "ClusterNodeState", None, "human_ui_only", op_cluster_designate_ceo),
    op_row("connection_route.update_policy", "ConnectionRouteState", None, "human_ui_only", op_connection_route_update_policy),
    op_row("connection_route.probe", "ConnectionRouteState", None, "human_ui_only", op_connection_route_probe),
    op_row("hot_override.manage", "HotOverrideAsset", None, "human_ui_only", op_hot_override_manage),
    op_row("plugin.stage", "DynamicPlugin", None, "human_ui_only", op_plugin_stage),
    op_row("plugin.rehearse", "DynamicPlugin", None, "human_ui_only", op_plugin_rehearse),
    op_row("plugin.promote", "DynamicPlugin", None, "human_ui_only", op_plugin_promote),
    op_row("plugin.rollback", "DynamicPlugin", None, "human_ui_only", op_plugin_rollback),
    op_row("plugin.set_auto_evolve", "DynamicPlugin", None, "human_ui_only", op_plugin_set_auto_evolve),
    op_row("upgrade.approve", "UpgradeInbox", None, "human_ui_only", op_upgrade_approve),
    op_row("upgrade.reject", "UpgradeInbox", None, "human_ui_only", op_upgrade_reject),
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
    op_row("runtime.set_self_source_repo", "RuntimeGovernanceState", None, "human_ui_only", op_runtime_set_self_source_repo),
    op_row("runtime.set_bedrock_tunables", "RuntimeGovernanceState", None, "human_ui_only", op_runtime_set_bedrock_tunables),
    op_row("runtime.reload_settings", "RuntimeGovernanceState", None, "human_ui_only", op_runtime_reload_settings),
    op_row("runtime.save_ui_state", "RuntimeGovernanceState", None, "human_ui_only", op_runtime_save_ui_state),
    op_row("runtime.resolve_startup_gate", "PauseAndGateState", None, "human_ui_only", op_runtime_resolve_startup_gate),
    op_row("runtime.stop_all", "PauseAndGateState", None, "human_ui_only", op_runtime_stop_all),
    op_row("runtime.resume_all", "PauseAndGateState", None, "human_ui_only", op_runtime_resume_all),
    op_row("runtime.stop_agent", "PauseAndGateState", None, "human_ui_only", op_runtime_stop_agent),
    op_row("runtime.stop_intake", "PauseAndGateState", None, "human_ui_only", op_runtime_stop_intake),
    op_row("config.set_playground", "KernelTomlConfig", None, "human_ui_only", op_config_set_playground),
    op_row("fs.open", "Workspace", None, "human_ui_only", op_fs_open),
    op_row("zterm.login", "ClusterNodeState", None, "human_ui_only", op_zterm_login),
    op_row("zterm.logout", "ClusterNodeState", None, "human_ui_only", op_zterm_logout),
    op_row("zterm.deliver", "ClusterNodeState", None, "human_ui_only", op_zterm_deliver),
    op_row("zterm.hub_pull", "ClusterNodeState", None, "human_ui_only", op_zterm_hub_pull),
    op_row("zterm.exec", "ClusterNodeState", None, "human_ui_only", op_zterm_exec),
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
    op_row("system.upload_inbound_file", "RuntimeGovernanceState", None, "human_ui_only", op_system_upload_inbound_file),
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
pub async fn post_resource_op(
    State(st): State<AppState>,
    AxumPath((resource, id)): AxumPath<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    let Ok(op) = req_str(&body, "op") else {
        return super::json_ok_or_bad_request::<&str>(Err("missing required `op` field"));
    };
    let route_key = format!("{resource}.{op}");
    if let Err(msg) = ha_config::authorize_route_permission("human", "http_api", &route_key) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": msg, "route": route_key })),
        )
            .into_response();
    }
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

    fn test_temp_dir(tag: &str) -> std::path::PathBuf {
        let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir().join("humanagent")
        };
        let dir = base.join(format!("ha-inbound-test-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("create test temp dir");
        dir
    }

    #[test]
    fn upload_inbound_file_persists_and_sanitizes_paths() {
        let root = test_temp_dir("ok");
        let payload = b"hello harmony share";
        let b64 = ha_types::base64_encode(payload);
        let res = persist_inbound_file(&root, "../../etc/passwd\nname.txt", "text/plain", &b64)
            .expect("upload should succeed");
        assert_eq!(res["ok"], json!(true));
        assert_eq!(res["sizeBytes"], json!(payload.len()));
        assert_eq!(res["mimeType"], json!("text/plain"));
        let saved_name = res["fileName"].as_str().expect("fileName");
        assert!(!saved_name.contains(".."));
        assert!(!saved_name.contains('/'));
        assert!(!saved_name.contains('\n'));
        let saved_path = std::path::PathBuf::from(res["path"].as_str().expect("path"));
        let inbound_root = std::fs::canonicalize(root.join("artifacts/inbound")).unwrap();
        assert!(saved_path.starts_with(&inbound_root));
        assert_eq!(std::fs::read(&saved_path).unwrap(), payload);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn upload_inbound_file_rejects_invalid_empty_and_oversized() {
        let root = test_temp_dir("reject");
        assert!(persist_inbound_file(&root, "a.txt", "text/plain", "!!!invalid!!!").is_err());
        assert!(persist_inbound_file(&root, "empty.txt", "text/plain", "").is_err());
        let oversized = vec![b'A'; 25 * 1024 * 1024 + 1];
        let oversized_b64 = ha_types::base64_encode(&oversized);
        let err = persist_inbound_file(&root, "big.bin", "application/octet-stream", &oversized_b64)
            .expect_err("oversized payload must be rejected");
        assert!(err.contains("25MB"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn resource_op_catalog_matches_http_ui_op_contract_table() {
        let catalog = resource_op_catalog();
        let mut seen_ops = std::collections::BTreeSet::new();
        
        for row in ha_config::HTTP_UI_OP_CONTRACT_TABLE {
            assert!(
                catalog.resolve(row.route).is_some(),
                "HTTP_UI_OP_CONTRACT_TABLE route `{}` has no registered operation in resource_op_catalog() (orphan table declaration)",
                row.route
            );
            if let Some((resource, op)) = row.route.split_once('.') {
                assert!(
                    seen_ops.insert((resource, op)),
                    "duplicate (resource, op) registration: {} / {}",
                    resource,
                    op
                );
            } else {
                panic!("invalid route format in HTTP_UI_OP_CONTRACT_TABLE: {}", row.route);
            }
        }
    }

    #[test]
    fn daemon_rollback_and_lkg_ops_match_contract_and_permission_matrix() {
        let catalog = resource_op_catalog();
        for route in [
            "daemon.rollback",
            "daemon.reverse_rollback",
            "daemon.lkg_promote",
        ] {
            assert!(catalog.resolve(route).is_some(), "{route} must resolve in op catalog");
            assert!(ha_config::HTTP_UI_OP_CONTRACT_TABLE
                .iter()
                .any(|r| r.route == route && r.guard == "human_ui_only"));
            assert!(ha_config::authorize_route_permission("human", "http_api", route).is_ok());
            assert!(ha_config::authorize_route_permission("cluster_peer", "http_api", route).is_err());
        }
    }

    #[test]
    fn plugin_ops_match_contract_and_permission_matrix() {
        let catalog = resource_op_catalog();
        for route in [
            "plugin.stage",
            "plugin.rehearse",
            "plugin.promote",
            "plugin.rollback",
            "upgrade.approve",
            "upgrade.reject",
            "runtime.set_self_source_repo",
            "runtime.set_bedrock_tunables",
            "runtime.reload_settings",
            "runtime.save_ui_state",
        ] {
            assert!(catalog.resolve(route).is_some(), "{route} must resolve in op catalog");
            assert!(ha_config::HTTP_UI_OP_CONTRACT_TABLE
                .iter()
                .any(|r| r.route == route && r.guard == "human_ui_only"));
            assert!(ha_config::authorize_route_permission("human", "http_api", route).is_ok());
            assert!(ha_config::authorize_route_permission("cluster_peer", "http_api", route).is_err());
        }
    }

    #[tokio::test]
    async fn runtime_ui_state_http_roundtrip_persists_and_merges_on_disk() {
        let root = test_temp_dir("ui-state-http");
        let rt = ha_runtime::KernelRuntime::new(
            ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
                data_root: Some(root.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let app = crate::build_router_with_options(
            rt,
            None,
            std::sync::Arc::new(crate::auth::AllowAllPolicy),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let saved: Value = client
            .post(format!("http://{addr}/api/op/runtime/global"))
            .json(&json!({
                "op": "save_ui_state",
                "activeProjectId": "proj-4c3a9f85",
                "activeAgentKey": "proj-4c3a9f85:explicit",
                "activeSessionId": "sess-9",
                "techMasterModeAgents": ["proj-4c3a9f85:explicit"],
                "expandedFolds": ["space_proj:proj-4c3a9f85", "composer_more"],
                "leftSidebarCollapsed": true
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(saved["ok"], json!(true));

        let merged: Value = client
            .post(format!("http://{addr}/api/op/runtime/global"))
            .json(&json!({
                "op": "save_ui_state",
                "activeCenterTab": "board"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(merged["ok"], json!(true));

        let queried: Value = client
            .get(format!("http://{addr}/api/query/runtime/ui_state"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(queried["ok"], json!(true));
        assert_eq!(queried["state"]["activeProjectId"], json!("proj-4c3a9f85"));
        assert_eq!(queried["state"]["activeSessionId"], json!("sess-9"));
        assert_eq!(queried["state"]["activeCenterTab"], json!("board"));
        assert_eq!(
            queried["state"]["techMasterModeAgents"],
            json!(["proj-4c3a9f85:explicit"])
        );
        assert_eq!(
            queried["state"]["expandedFolds"],
            json!(["space_proj:proj-4c3a9f85"])
        );
        assert_eq!(queried["state"]["leftSidebarCollapsed"], json!(true));
        assert!(root.join("ui-state.json").is_file());

        server.abort();
        let _ = std::fs::remove_dir_all(&root);
    }
}

