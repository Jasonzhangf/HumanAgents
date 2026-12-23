use std::sync::Arc;
use ha_operators::fsm::{
    evaluate_task_transition, evaluate_ticket_transition, TaskOp, TaskOpContext,
};
use ha_operators::shared_chips::{
    s4_dependency_dependents_selector_chip, s4_timer_wake_settlement_chip,
    shared_main_session_classifier, shared_task_in_project_scope, shared_task_lifecycle_flags,
    S4DependencySelectorRequest, S4TimerWakeRequest, S4_WAKE_POLICY_TABLE,
};
use ha_types::{
    actor_project_attribution, lookup_task_lifecycle_flags, task_ancestry_all_closed_with_depth,
    task_ancestry_root, task_ancestry_root_ref, TaskSnapshot, TaskStage, TaskStatus, TicketRecord,
    TicketStatus,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::HashMap;

fn sample_snap(
    id: &str,
    parent: Option<&str>,
    project_id: Option<&str>,
    agent_key: Option<&str>,
    current_owner: Option<&str>,
    status: TaskStatus,
    stage: Option<TaskStage>,
) -> TaskSnapshot {
    let mut v = json!({
        "taskId": id,
        "title": id,
        "directive": "run",
        "ownerEpoch": 1,
        "status": status,
        "createdAt": "2026-12-20T00:00:00Z",
        "updatedAt": "2026-12-20T00:00:00Z"
    });
    if let Some(p) = parent {
        v["parentTaskId"] = json!(p);
    }
    if let Some(pid) = project_id {
        v["projectId"] = json!(pid);
    }
    if let Some(ak) = agent_key {
        v["agentKey"] = json!(ak);
    }
    if let Some(co) = current_owner {
        v["currentOwner"] = json!(co);
    }
    if let Some(st) = stage {
        v["stage"] = json!(st);
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn cross_crate_lifecycle_scope_and_ancestry_kernels_match_shared_chips() {
    let all_statuses = [
        TaskStatus::Created,
        TaskStatus::Queued,
        TaskStatus::Running,
        TaskStatus::Waiting,
        TaskStatus::Blocked,
        TaskStatus::ReadyForReview,
        TaskStatus::Succeeded,
        TaskStatus::Stopped,
        TaskStatus::Failed,
    ];
    for st in all_statuses {
        let from_types = lookup_task_lifecycle_flags(st);
        let from_chip = shared_task_lifecycle_flags(st);
        assert_eq!(from_types, from_chip, "lifecycle flags mismatch for {st:?}");
        assert_eq!(st.is_terminal(), from_types.is_terminal);
        assert_eq!(st.is_live(), from_types.is_live);
    }

    assert_eq!(
        actor_project_attribution(
            [Some("global:ceo"), None, Some("ha-core:implicit")],
            ha_types::is_global_project,
        ),
        Some("ha-core")
    );

    // Owner-only delegated task without explicit projectId or agentKey must attribute to ha-core
    let delegated = sample_snap(
        "t-del",
        Some("t-root"),
        None,
        None,
        Some("ha-core:implicit"),
        TaskStatus::Running,
        Some(TaskStage::Executing),
    );
    assert!(ha_types::shared_task_in_project_scope(&delegated, "ha-core"));
    assert!(shared_task_in_project_scope(&delegated, "ha-core"));
    assert!(!ha_types::shared_task_in_project_scope(&delegated, "other"));

    // Explicit global projectId must never silently fall back to non-global actor keys
    let explicit_global = sample_snap(
        "t-glob",
        None,
        Some("global"),
        Some("ha-core:explicit"),
        None,
        TaskStatus::Running,
        None,
    );
    assert!(ha_types::shared_task_in_project_scope(&explicit_global, "global"));
    assert!(!ha_types::shared_task_in_project_scope(&explicit_global, "ha-core"));
    assert!(shared_main_session_classifier(&explicit_global));

    // Cycle-safe ancestry root & closed-depth walker in ha-types
    let mut map = HashMap::new();
    let r = sample_snap(
        "root",
        None,
        Some("ha-core"),
        Some("ha-core:implicit"),
        None,
        TaskStatus::Succeeded,
        Some(TaskStage::Closed),
    );
    let c = sample_snap(
        "child",
        Some("root"),
        Some("ha-core"),
        Some("ha-core:implicit"),
        None,
        TaskStatus::Succeeded,
        Some(TaskStage::Closed),
    );
    map.insert("root".into(), Arc::new(r));
    map.insert("child".into(), Arc::new(c.clone()));
    assert_eq!(task_ancestry_root(&map, "child", 16), "root");
    assert_eq!(task_ancestry_root_ref(&map, &c, 16).task_id, "root");
    assert_eq!(
        task_ancestry_all_closed_with_depth(&map, &c, |t| t.stage == Some(TaskStage::Closed)),
        (true, 1)
    );
}

#[test]
fn task_ticket_fsm_and_s4_wake_chips_route_through_shared_circuits() {
    let queued = sample_snap(
        "t-q",
        None,
        Some("ha-core"),
        Some("ha-core:implicit"),
        None,
        TaskStatus::Queued,
        Some(TaskStage::Executing),
    );
    let plan = evaluate_task_transition(&queued, TaskOp::StartExecution, &TaskOpContext::default())
        .expect("Queued -> StartExecution must succeed via SharedFsmTransitionChip");
    assert_eq!(plan.next_status, TaskStatus::Running);

    let tkt: TicketRecord = serde_json::from_value(json!({
        "ticketId": "tkt-1",
        "projectId": "ha-core",
        "title": "verify shared fsm",
        "description": "desc",
        "kind": "fast",
        "status": "open",
        "fromAgentKey": "ha-core:explicit",
        "assigneeAgentKey": "ha-core:implicit",
        "createdAt": "2026-12-20T00:00:00Z",
        "updatedAt": "2026-12-20T00:00:00Z"
    }))
    .unwrap();
    let next_tkt = evaluate_ticket_transition(&tkt, TicketStatus::Resolved, false)
        .expect("fast ticket Open -> Resolved must succeed via SharedFsmTransitionChip");
    assert_eq!(next_tkt, TicketStatus::Resolved);

    let wake = s4_timer_wake_settlement_chip()
        .run(
            &S4_WAKE_POLICY_TABLE,
            S4TimerWakeRequest {
                timer_present: true,
                target_inactive_or_delivered: false,
                agent_paused: false,
                agent_busy: false,
                idle_debounce_satisfied: true,
            },
        )
        .unwrap();
    assert_eq!(wake, ha_operators::fsm::TimerFireAdmissionAction::FireNow);

    let dep = s4_dependency_dependents_selector_chip()
        .run(
            &S4_WAKE_POLICY_TABLE,
            S4DependencySelectorRequest {
                archived: false,
                status: TaskStatus::Queued,
                paused: false,
                depends_on_task_id: true,
                active: false,
                queued: false,
            },
        )
        .unwrap();
    assert!(dep);
}
