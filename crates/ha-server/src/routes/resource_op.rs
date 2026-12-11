//! Unified FSM-driven Resource Operation Endpoint: `POST /api/op/{resource}/{id}`.
//!
//! Single HTTP entry point for domain object actions (`task`, `ticket`, `bug`, `design`, `memory`, `patrol`),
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

fn op_bug_dispatch_ticket(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let actor = body
            .get("actor")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("user");
        super::json_ok_or_bad_request(st.runtime.dispatch_bugs_to_explicit(&[id], actor))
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
        let note = body.get("note").and_then(|v| v.as_str());
        super::json_ok_or_bad_request(
            st.runtime
                .update_structured_ticket(&id, "user", Some(ha_types::TicketStatus::Triaged), None, note)
                .map(|rec| json!({ "ok": true, "ticket": st.runtime.project_single_ticket(&rec) })),
        )
    })
}

fn op_ticket_start_progress(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let linked = body.get("linkedTaskId").and_then(|v| v.as_str());
        let note = body.get("note").and_then(|v| v.as_str());
        super::json_ok_or_bad_request(
            st.runtime
                .update_structured_ticket(&id, "user", Some(ha_types::TicketStatus::InProgress), linked, note)
                .map(|rec| json!({ "ok": true, "ticket": st.runtime.project_single_ticket(&rec) })),
        )
    })
}

fn op_ticket_update(st: AppState, id: String, body: Value) -> RouteFuture {
    sync_resp(|| {
        let status = match body
            .get("status")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => match parse_ticket_status_strict(raw) {
                Ok(st_val) => Some(st_val),
                Err(msg) => return super::json_ok_or_bad_request::<String>(Err(msg)),
            },
            None => None,
        };
        let linked = body.get("linkedTaskId").and_then(|v| v.as_str());
        let note = body.get("note").and_then(|v| v.as_str());
        super::json_ok_or_bad_request(
            st.runtime
                .update_structured_ticket(&id, "user", status, linked, note)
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
        let focus = body.get("focus").and_then(|v| v.as_str());
        super::json_created_or_bad_request(
            st.runtime
                .create_ticket_audit(&id, focus)
                .map(|task| json!({ "ok": true, "task": task })),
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
    ResourceOpRouteRow { route: "ticket.triage", handler: op_ticket_triage },
    ResourceOpRouteRow { route: "ticket.start_progress", handler: op_ticket_start_progress },
    ResourceOpRouteRow { route: "ticket.update", handler: op_ticket_update },
    ResourceOpRouteRow { route: "ticket.resolve", handler: op_ticket_resolve },
    ResourceOpRouteRow { route: "ticket.reject", handler: op_ticket_reject },
    ResourceOpRouteRow { route: "ticket.audit", handler: op_ticket_audit },
    ResourceOpRouteRow { route: "bug.reopen", handler: op_bug_reopen },
    ResourceOpRouteRow { route: "bug.review", handler: op_bug_review },
    ResourceOpRouteRow { route: "bug.audit", handler: op_bug_review },
    ResourceOpRouteRow { route: "bug.update", handler: op_bug_update },
    ResourceOpRouteRow { route: "bug.dispatch_ticket", handler: op_bug_dispatch_ticket },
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use axum::http::StatusCode;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_runtime::KernelRuntime;
    use std::sync::Arc;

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
        let bad_form: super::super::tickets_bugs::TicketBody = serde_json::from_value(json!({
            "kind": "feature",
            "title": "Unanchored feature"
        }))
        .unwrap();
        let (st_bad, body_bad) = decode_resp(
            super::super::tickets_bugs::post_agent_ticket(
                State(st.clone()),
                AxumPath(explicit_key.clone()),
                Json(bad_form),
            )
            .await,
        )
        .await;
        assert_eq!(st_bad, StatusCode::BAD_REQUEST);
        assert!(body_bad["error"].as_str().unwrap_or("").contains("bugIds"));

        // 2. Simple Ticket form succeeds and returns FSM-computed availableOperations
        let ok_form: super::super::tickets_bugs::TicketBody = serde_json::from_value(json!({
            "kind": "simple",
            "title": "Check prompt cache stats",
            "description": "Read-only verification",
            "assigneeAgentKey": explicit_key
        }))
        .unwrap();
        let (st_ok, body_ok) = decode_resp(
            super::super::tickets_bugs::post_agent_ticket(
                State(st.clone()),
                AxumPath(explicit_key.clone()),
                Json(ok_form),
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
