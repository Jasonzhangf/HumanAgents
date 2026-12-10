//! Unified FSM-driven Resource Operation Endpoint: `POST /api/op/{resource}/{id}`.
//!
//! Single HTTP entry point for domain object actions (`task`, `bug`, `design`, `memory`, `patrol`),
//! driven by the static declarative `RESOURCE_OP_ROUTES` table (`@table:routes`).

use super::api::compact_projected_task;
use crate::AppState;
use axum::extract::{Path as AxumPath, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;

type RouteFuture = Pin<Box<dyn Future<Output = Response> + Send>>;
type ResourceOpHandler = fn(AppState, String, Value) -> RouteFuture;

pub struct ResourceOpRouteRow {
    pub route: &'static str,
    pub handler: ResourceOpHandler,
}

fn sync_resp(f: impl FnOnce() -> Response) -> RouteFuture {
    let resp = f();
    Box::pin(async move { resp })
}

fn op_task_stop(st: AppState, id: String, body: Value) -> RouteFuture {
    Box::pin(async move {
        let reason = body
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("operator-stop")
            .to_string();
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
        let Some(actor) = body
            .get("actor")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return super::json_ok_or_bad_request::<&str>(Err(
                "missing required `actor` field for task/close",
            ));
        };
        let note = body.get("note").and_then(|v| v.as_str());
        super::json_ok_or_bad_request(
            st.runtime
                .close_task_by_actor(&id, actor, note)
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
        let Some(target) = body
            .get("target")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return super::json_ok_or_bad_request::<&str>(Err(
                "missing required `target` field for task/inspect_stall",
            ));
        };
        super::json_ok_or_bad_request(st.runtime.dispatch_stall_inspection(&id, target))
    })
}

fn op_task_audit(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let focus = body.get("focus").and_then(|v| v.as_str());
        let anchored = st.runtime.resolve_bug_ids_for_task(&id);
        super::json_created_or_bad_request(
            st.runtime
                .create_task_audit(&id, focus)
                .map(|task| json!({ "ok": true, "task": task, "anchoredBugIds": anchored })),
        )
    })
}

fn op_task_audit_rework(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let note = body.get("note").and_then(|v| v.as_str());
        super::json_created_or_bad_request(
            st.runtime
                .create_audit_rework_task(&id, note)
                .map(|task| json!({ "ok": true, "task": task })),
        )
    })
}

fn op_bug_reopen(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let Some(reason) = body
            .get("reason")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return super::json_ok_or_bad_request::<&str>(Err(
                "missing required `reason` field for bug/reopen",
            ));
        };
        let evidence = body.get("evidence").and_then(|v| v.as_str());
        let source = body.get("source").and_then(|v| v.as_str()).or(Some("user"));
        super::json_ok_or_bad_request(st.runtime.reopen_bug(&id, reason, evidence, source, "user").map(|bug| {
            let ops = ha_operators::fsm::enabled_bug_operations(&bug);
            json!({ "ok": true, "bug": super::attach_available_ops(json!(bug), ops) })
        }))
    })
}

fn op_bug_review(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let focus = body.get("focus").and_then(|v| v.as_str());
        super::json_ok_or_bad_request(
            st.runtime
                .create_bug_review_task(&id, focus)
                .map(|task| json!({ "ok": true, "task": task })),
        )
    })
}

fn op_bug_update(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let status = match body
            .get("status")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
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
            st.runtime
                .update_bug(&id, status, note, evidence, resolution, linked, "user")
                .map(|bug| {
                    let ops = ha_operators::fsm::enabled_bug_operations(&bug);
                    json!({ "ok": true, "bug": super::attach_available_ops(json!(bug), ops) })
                }),
        )
    })
}

fn op_design_stop(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_ok_or_bad_request(st.runtime.stop_design_session(&id).map(|s| {
            let ops = ha_runtime::KernelRuntime::design_available_operations(&s);
            json!({ "ok": true, "design": super::attach_available_ops(json!(s), ops) })
        }))
    })
}

fn op_design_finalize(st: AppState, id: String, _body: Value) -> RouteFuture {
    sync_resp(|| {
        super::json_ok_or_bad_request(st.runtime.finalize_design_session(&id).map(|s| {
            let ops = ha_runtime::KernelRuntime::design_available_operations(&s);
            json!({ "ok": true, "design": super::attach_available_ops(json!(s), ops) })
        }))
    })
}

fn op_design_continue(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let extra = body.get("extraRounds").and_then(|v| v.as_u64()).map(|n| n as u32);
        let guidance = body.get("guidance").and_then(|v| v.as_str());
        super::json_ok_or_bad_request(st.runtime.continue_design_session(&id, extra, guidance).map(|s| {
            let ops = ha_runtime::KernelRuntime::design_available_operations(&s);
            json!({ "ok": true, "design": super::attach_available_ops(json!(s), ops) })
        }))
    })
}

fn op_design_interject(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let content = body.get("content").and_then(|v| v.as_str()).unwrap_or("");
        super::json_ok_or_bad_request(st.runtime.interject_design_session(&id, content).map(|s| {
            let ops = ha_runtime::KernelRuntime::design_available_operations(&s);
            json!({ "ok": true, "design": super::attach_available_ops(json!(s), ops) })
        }))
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
        let Some(kind) = body
            .get("kind")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return super::json_ok_or_bad_request::<&str>(Err(
                "missing required `kind` field for design/deliver_bug",
            ));
        };
        let severity = body.get("severity").and_then(|v| v.as_str());
        super::json_ok_or_bad_request(st.runtime.deliver_design_to_bug(&id, kind, severity))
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

// @table:routes protocol=http_resource_op module=http_api
pub static RESOURCE_OP_ROUTES: &[ResourceOpRouteRow] = &[
    ResourceOpRouteRow { route: "task.stop", handler: op_task_stop },
    ResourceOpRouteRow { route: "task.resume", handler: op_task_resume },
    ResourceOpRouteRow { route: "task.reopen", handler: op_task_reopen },
    ResourceOpRouteRow { route: "task.close", handler: op_task_close },
    ResourceOpRouteRow { route: "task.archive", handler: op_task_archive },
    ResourceOpRouteRow { route: "task.unarchive", handler: op_task_unarchive },
    ResourceOpRouteRow { route: "task.remove", handler: op_task_remove },
    ResourceOpRouteRow { route: "task.inspect_stall", handler: op_task_inspect_stall },
    ResourceOpRouteRow { route: "task.audit", handler: op_task_audit },
    ResourceOpRouteRow { route: "task.audit_rework", handler: op_task_audit_rework },
    ResourceOpRouteRow { route: "bug.reopen", handler: op_bug_reopen },
    ResourceOpRouteRow { route: "bug.review", handler: op_bug_review },
    ResourceOpRouteRow { route: "bug.update", handler: op_bug_update },
    ResourceOpRouteRow { route: "design.stop", handler: op_design_stop },
    ResourceOpRouteRow { route: "design.finalize", handler: op_design_finalize },
    ResourceOpRouteRow { route: "design.continue", handler: op_design_continue },
    ResourceOpRouteRow { route: "design.interject", handler: op_design_interject },
    ResourceOpRouteRow { route: "design.delete", handler: op_design_delete },
    ResourceOpRouteRow { route: "design.deliver_ticket", handler: op_design_deliver_ticket },
    ResourceOpRouteRow { route: "design.deliver_bug", handler: op_design_deliver_bug },
    ResourceOpRouteRow { route: "memory.approve", handler: op_memory_approve },
    ResourceOpRouteRow { route: "memory.remove", handler: op_memory_remove },
    ResourceOpRouteRow { route: "patrol.trigger", handler: op_patrol_trigger },
    ResourceOpRouteRow { route: "patrol.delete", handler: op_patrol_delete },
];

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
