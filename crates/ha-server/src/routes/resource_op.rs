//! Unified FSM-driven Resource Operation Endpoint: `POST /api/op/{resource}/{id}`.
//!
//! Single HTTP entry point for domain object actions (`task`, `bug`, `design`, `memory`, `patrol`),
//! dispatching directly through runtime FSM-gated operations with uniform JSON response/error format.

use super::api::compact_projected_task;
use crate::AppState;
use axum::extract::{Path as AxumPath, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

pub async fn post_resource_op(
    State(st): State<AppState>,
    AxumPath((resource, id)): AxumPath<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    let op = body
        .get("op")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if op.is_empty() {
        return super::json_ok_or_bad_request::<&str>(Err("missing required `op` field"));
    }
    match (resource.as_str(), op) {
        // ---- Task ----
        ("task", "stop") => {
            let reason = body.get("reason").and_then(|v| v.as_str()).unwrap_or("operator-stop");
            super::json_ok_or_bad_request(st.runtime.stop_task(&id, reason).await.map(|t| json!(t)))
        }
        ("task", "resume") => super::json_ok_or_bad_request(
            st.runtime
                .resume_task_by_actor(&id, "user")
                .map(|t| json!({ "ok": true, "task": compact_projected_task(t) })),
        ),
        ("task", "reopen") => super::json_ok_or_bad_request(
            st.runtime
                .reopen_task_by_actor(&id, "user")
                .map(|t| json!({ "ok": true, "task": compact_projected_task(t) })),
        ),
        ("task", "close") => {
            let Some(actor) = body.get("actor").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) else {
                return super::json_ok_or_bad_request::<&str>(Err("missing required `actor` field for task/close"));
            };
            let note = body.get("note").and_then(|v| v.as_str());
            super::json_ok_or_bad_request(
                st.runtime
                    .close_task_by_actor(&id, actor, note)
                    .map(|t| json!({ "ok": true, "task": compact_projected_task(t) })),
            )
        }
        ("task", "archive") => super::json_ok_or_bad_request(
            st.runtime.set_task_archived(&id, true).map(|t| json!({ "ok": true, "task": compact_projected_task(t) })),
        ),
        ("task", "unarchive") => super::json_ok_or_bad_request(
            st.runtime.set_task_archived(&id, false).map(|t| json!({ "ok": true, "task": compact_projected_task(t) })),
        ),
        ("task", "remove") => {
            let ok = st.runtime.remove_task_entry(&id);
            Json(json!({ "ok": ok, "taskId": id })).into_response()
        }
        ("task", "inspect_stall") => {
            let Some(target) = body.get("target").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) else {
                return super::json_ok_or_bad_request::<&str>(Err("missing required `target` field for task/inspect_stall"));
            };
            super::json_ok_or_bad_request(st.runtime.dispatch_stall_inspection(&id, target))
        }
        ("task", "audit") => {
            let focus = body.get("focus").and_then(|v| v.as_str());
            let anchored = st.runtime.resolve_bug_ids_for_task(&id);
            super::json_created_or_bad_request(
                st.runtime
                    .create_task_audit(&id, focus)
                    .map(|task| json!({ "ok": true, "task": task, "anchoredBugIds": anchored })),
            )
        }
        ("task", "audit_rework") => {
            let note = body.get("note").and_then(|v| v.as_str());
            super::json_created_or_bad_request(
                st.runtime
                    .create_audit_rework_task(&id, note)
                    .map(|task| json!({ "ok": true, "task": task })),
            )
        }

        // ---- Bug / Feature ----
        ("bug", "reopen") => {
            let Some(reason) = body.get("reason").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) else {
                return super::json_ok_or_bad_request::<&str>(Err("missing required `reason` field for bug/reopen"));
            };
            let evidence = body.get("evidence").and_then(|v| v.as_str());
            let source = body.get("source").and_then(|v| v.as_str()).or(Some("user"));
            super::json_ok_or_bad_request(st.runtime.reopen_bug(&id, reason, evidence, source, "user").map(|bug| {
                let ops = ha_operators::fsm::enabled_bug_operations(&bug);
                json!({ "ok": true, "bug": super::attach_available_ops(json!(bug), ops) })
            }))
        }
        ("bug", "review") => {
            let focus = body.get("focus").and_then(|v| v.as_str());
            super::json_ok_or_bad_request(
                st.runtime.create_bug_review_task(&id, focus).map(|task| json!({ "ok": true, "task": task })),
            )
        }
        ("bug", "update") => {
            let status = match body.get("status").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw) => match ha_types::BugStatus::parse_loose(raw) {
                    Some(st_val) => Some(st_val),
                    None => {
                        return super::json_ok_or_bad_request::<String>(Err(format!(
                            "unknown bug status: `{raw}`"
                        )));
                    }
                },
                None => None,
            };
            let note = body.get("note").and_then(|v| v.as_str());
            let evidence = body.get("evidence").and_then(|v| v.as_str());
            let resolution = body.get("resolution").and_then(|v| v.as_str());
            let linked = body.get("linkedTicketId").and_then(|v| v.as_str());
            super::json_ok_or_bad_request(
                st.runtime.update_bug(&id, status, note, evidence, resolution, linked, "user").map(|bug| {
                    let ops = ha_operators::fsm::enabled_bug_operations(&bug);
                    json!({ "ok": true, "bug": super::attach_available_ops(json!(bug), ops) })
                }),
            )
        }

        // ---- Design ----
        ("design", "stop") => super::json_ok_or_bad_request(st.runtime.stop_design_session(&id).map(|s| {
            let ops = ha_runtime::KernelRuntime::design_available_operations(&s);
            json!({ "ok": true, "design": super::attach_available_ops(json!(s), ops) })
        })),
        ("design", "finalize") => super::json_ok_or_bad_request(st.runtime.finalize_design_session(&id).map(|s| {
            let ops = ha_runtime::KernelRuntime::design_available_operations(&s);
            json!({ "ok": true, "design": super::attach_available_ops(json!(s), ops) })
        })),
        ("design", "continue") => {
            let extra = body.get("extraRounds").and_then(|v| v.as_u64()).map(|n| n as u32);
            let guidance = body.get("guidance").and_then(|v| v.as_str());
            super::json_ok_or_bad_request(st.runtime.continue_design_session(&id, extra, guidance).map(|s| {
                let ops = ha_runtime::KernelRuntime::design_available_operations(&s);
                json!({ "ok": true, "design": super::attach_available_ops(json!(s), ops) })
            }))
        }
        ("design", "interject") => {
            let content = body.get("content").and_then(|v| v.as_str()).unwrap_or("");
            super::json_ok_or_bad_request(st.runtime.interject_design_session(&id, content).map(|s| {
                let ops = ha_runtime::KernelRuntime::design_available_operations(&s);
                json!({ "ok": true, "design": super::attach_available_ops(json!(s), ops) })
            }))
        }
        ("design", "delete") => {
            super::json_ok_or_bad_request(st.runtime.delete_design_session(&id).map(|()| json!({ "ok": true })))
        }
        ("design", "deliver_ticket") => super::json_ok_or_bad_request(st.runtime.deliver_design_to_ticket(&id)),
        ("design", "deliver_bug") => {
            let Some(kind) = body.get("kind").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) else {
                return super::json_ok_or_bad_request::<&str>(Err("missing required `kind` field for design/deliver_bug"));
            };
            let severity = body.get("severity").and_then(|v| v.as_str());
            super::json_ok_or_bad_request(st.runtime.deliver_design_to_bug(&id, kind, severity))
        }

        // ---- Memory ----
        ("memory", "approve") => {
            let ok = st.runtime.resolve_pending_memory(&id, true);
            Json(json!({ "ok": ok, "id": id, "status": "approved" })).into_response()
        }
        ("memory", "remove") => {
            let ok = st.runtime.resolve_pending_memory(&id, false);
            if ok {
                st.runtime.schedule_rejection_habit_reflection(45);
            }
            Json(json!({ "ok": ok, "id": id, "status": "removed" })).into_response()
        }

        // ---- Patrol ----
        ("patrol", "trigger") => {
            super::json_ok_or_bad_request(st.runtime.trigger_patrol_job(&id, true))
        }
        ("patrol", "delete") => super::json_ok_or_bad_request(
            st.runtime
                .delete_patrol_job(&id)
                .map(|ok| json!({ "ok": ok, "jobId": id })),
        ),

        _ => super::json_ok_or_bad_request::<String>(Err(format!(
            "unsupported resource operation: {resource}/{op}"
        ))),
    }
}
