use ha_compile_gate::check_ontology_egress_unwrap_leakage;
use ha_operators::subjects::s11_projection::s11_dead_upstream_audit_projection;
use ha_operators::subjects::s4_execution::s4_task_close_turn;
use ha_types::{
    CloseTurnContext, CloseTurnMode, CloseTurnRequest, CloseTurnRequestBody,
    DeadUpstreamAuditProjectionContext, DeadUpstreamAuditProjectionRequest,
    DispatchPurpose, DispatchPurposeKind, TaskSnapshot, TaskStatus,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

fn mk_task(id: &str, project: &str, holder: &str) -> TaskSnapshot {
    let mut s: TaskSnapshot = serde_json::from_value(json!({
        "taskId": id,
        "title": "wave2a g14 egress check",
        "directive": "verify explicit egress",
        "ownerEpoch": 1,
        "status": TaskStatus::Running,
        "createdAt": "2026-12-30T00:00:00Z",
        "updatedAt": "2026-12-30T00:01:00Z"
    }))
    .expect("deserialize minimal TaskSnapshot");
    s.project_id = Some(project.to_string());
    s.agent_key = Some(holder.to_string());
    s.creator_id = Some("user".to_string());
    s.manager_id = Some(holder.to_string());
    s.current_owner = Some(holder.to_string());
    s.session_id = Some("session-g14".to_string());
    s
}

#[test]
fn ontology_directory_has_zero_g14_egress_violations_with_empty_allowlists() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ontology_dir = manifest_dir.join("../ha-types/src/ontology");
    let mut violations = Vec::new();

    for entry in fs::read_dir(&ontology_dir).expect("read ontology dir") {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let name = path.file_name().expect("file name").to_string_lossy();
        let rel = format!("ontology/{name}");
        let src = fs::read_to_string(&path).expect("read ontology source");
        violations.extend(check_ontology_egress_unwrap_leakage(&rel, &src, &[], &[]));
    }

    assert!(
        violations.is_empty(),
        "expected ZERO G14 violations with empty allowlists, got {}:\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn s4_close_turn_and_s11_dead_upstream_preserve_explicit_egress_behavior() {
    let holder = "proj-g14:explicit";
    let close_task = mk_task("task-g14-close", "proj-g14", holder);
    let close_ctx = CloseTurnContext {
        target_task: Some(close_task),
        is_shared_main_session: true,
        target_belongs_to_holder_project: true,
        ..Default::default()
    };
    let close_req = CloseTurnRequest::new(CloseTurnRequestBody {
        mode: CloseTurnMode::TaskClose,
        target_task_id: "task-g14-close",
        caller_task_id: "task-g14-close",
        holder,
        outcome: "succeeded",
        raw_summary: Some("explicit egress ok"),
        user_reply: Some("explicit egress ok"),
        raw_stop_reason: Some("completed"),
        raw_next_step: None,
        raw_delivery_outcome: None,
        checkpoint_title: None,
        should_rollback: false,
        explicit_verdict: None,
        raw_report_path: None,
        wait_since_board_seq: None,
        raw_wake_on_board: None,
    });
    assert_eq!(close_req.body().target_task_id, "task-g14-close");
    let close_res = s4_task_close_turn()
        .run(&close_ctx, close_req)
        .expect("s4_task_close_turn chip run")
        .expect("s4_task_close_turn admission");
    assert_eq!(close_res.task().as_str(), "task-g14-close");
    assert_eq!(
        close_res.task().project().map(|p| p.as_str()),
        Some("proj-g14")
    );

    let mut audit_task = mk_task("audit-g14-1", "proj-g14", holder);
    audit_task.dispatch_purpose = Some(DispatchPurpose {
        kind: DispatchPurposeKind::DeadUpstreamAudit,
        source_task_id: None,
        target_id: Some("proj-g14".to_string()),
        scope_ids: vec!["dead-node-1".to_string()],
        memory_review_trigger: None,
        reconcile_scope: None,
    });
    let mut tasks = HashMap::new();
    tasks.insert(audit_task.task_id.clone(), Arc::new(audit_task));
    let active_ids = HashSet::from(["audit-g14-1".to_string()]);
    let view = s11_dead_upstream_audit_projection()
        .run(
            &DeadUpstreamAuditProjectionContext {
                tasks: &tasks,
                active_ids: &active_ids,
            },
            DeadUpstreamAuditProjectionRequest {
                project_id: "proj-g14".to_string(),
                dead_node_ids: vec!["dead-node-1".to_string()],
            },
        )
        .expect("s11_dead_upstream_audit_projection chip run");
    let proj = view
        .project_audit
        .expect("expected project_audit projection");
    assert_eq!(proj.body().audit_task_id, "audit-g14-1");
    assert!(proj.body().is_live);
    let mut proj_mut = proj.clone();
    proj_mut.body_mut().is_live = false;
    assert!(!proj_mut.body().is_live);
    let proj_json = serde_json::to_value(&proj).expect("serialize DeadUpstreamAuditProjection");
    assert_eq!(proj_json["auditTaskId"], "audit-g14-1");
    assert_eq!(proj_json["isLive"], true);
    assert!(view.node_audits.contains_key("dead-node-1"));
}
