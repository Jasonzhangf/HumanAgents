//! Behavioral tests for PDP decision tables introduced by the PDP/PEP boundary
//! audit (F-01/F-02/F-06/F-08). Each test asserts the observable verdict for a
//! fact combination instead of inspecting source strings, so changing a table
//! row flips these tests red while pure refactors stay green.

use ha_operators::fsm::{
    classify_scheduler_slot, evaluate_ask_agent_admission, evaluate_comm_send_route,
    evaluate_cross_project_task_scope, evaluate_effective_worker_concurrency,
    evaluate_memory_audit_cap, AskAgentAdmissionVerdict, CommSendRouteFacts,
    CommSendTargetDisposition, CrossProjectTaskScopeVerdict,
    SchedulerSlotClass,
};
use ha_types::ConsoleAgentRole;
use ha_operators::patrol_op::{
    evaluate_patrol_scope_admission, PatrolScopeAdmissionDecision, PatrolScopeAdmissionFacts,
};

fn comm_facts(
    is_cross_project: bool,
    caller_role: ConsoleAgentRole,
    target_role: ConsoleAgentRole,
    caller_is_subagent: bool,
    caller_project_is_global: bool,
) -> CommSendRouteFacts {
    CommSendRouteFacts {
        is_cross_project,
        caller_role,
        target_role,
        auto_fix: false,
        caller_is_subagent,
        caller_project_is_global,
    }
}

#[test]
fn comm_send_route_denies_non_explicit_ceo_escalation() {
    let implicit_to_ceo = evaluate_comm_send_route(comm_facts(
        false,
        ConsoleAgentRole::Implicit,
        ConsoleAgentRole::Ceo,
        false,
        false,
    ));
    assert_eq!(
        implicit_to_ceo.disposition,
        CommSendTargetDisposition::DenyNonExplicitToCeo
    );
    assert_eq!(implicit_to_ceo.error_code, Some(ha_operators::fsm::AgentErrorCode::CrossProjectAccessDenied));

    // A subagent inside a non-global project is denied even if the role lookup alone
    // would allow CEO submission (row keyed on caller_is_subagent).
    let subagent_to_ceo = evaluate_comm_send_route(comm_facts(
        false,
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Ceo,
        true,
        false,
    ));
    assert_eq!(
        subagent_to_ceo.disposition,
        CommSendTargetDisposition::DenyNonExplicitToCeo
    );

    // Cross-project CEO escalation by an unprivileged caller is denied too.
    let cross_project_ceo = evaluate_comm_send_route(comm_facts(
        true,
        ConsoleAgentRole::Implicit,
        ConsoleAgentRole::Ceo,
        false,
        false,
    ));
    assert_eq!(
        cross_project_ceo.disposition,
        CommSendTargetDisposition::DenyNonExplicitToCeo
    );
}

#[test]
fn comm_send_route_routes_cross_project_and_control_plane_targets() {
    let cross_to_explicit = evaluate_comm_send_route(comm_facts(
        true,
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Explicit,
        false,
        false,
    ));
    assert_eq!(
        cross_to_explicit.disposition,
        CommSendTargetDisposition::RouteToTargetExplicit
    );
    assert!(!cross_to_explicit.coalesce_single_runtime);

    let cross_to_implicit = evaluate_comm_send_route(comm_facts(
        true,
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Implicit,
        false,
        false,
    ));
    assert_eq!(
        cross_to_implicit.disposition,
        CommSendTargetDisposition::DenyCrossProjectImplicit
    );

    let same_project_control_plane = evaluate_comm_send_route(comm_facts(
        false,
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Explicit,
        false,
        false,
    ));
    assert_eq!(
        same_project_control_plane.disposition,
        CommSendTargetDisposition::DeliverDirect
    );
    assert!(!same_project_control_plane.coalesce_single_runtime);

    let same_project_implicit = evaluate_comm_send_route(comm_facts(
        false,
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Implicit,
        false,
        false,
    ));
    assert_eq!(
        same_project_implicit.disposition,
        CommSendTargetDisposition::DeliverDirect
    );
    assert!(!same_project_implicit.coalesce_single_runtime);

    // CEO/global project may always reach the CEO control plane.
    let ceo_to_ceo = evaluate_comm_send_route(comm_facts(
        false,
        ConsoleAgentRole::Ceo,
        ConsoleAgentRole::Ceo,
        false,
        true,
    ));
    assert_eq!(ceo_to_ceo.disposition, CommSendTargetDisposition::DeliverDirect);
}

#[test]
fn patrol_scope_admission_covers_all_four_fact_combinations() {
    let eval = |can_manage, requested| {
        evaluate_patrol_scope_admission(PatrolScopeAdmissionFacts {
            can_manage_global_workspace: can_manage,
            requested_non_caller_project: requested,
        })
    };
    assert_eq!(eval(true, None), PatrolScopeAdmissionDecision::Allow);
    assert_eq!(eval(true, Some(true)), PatrolScopeAdmissionDecision::Allow);
    assert_eq!(eval(false, Some(true)), PatrolScopeAdmissionDecision::DenyCrossProjectTimer);
    assert_eq!(eval(false, Some(false)), PatrolScopeAdmissionDecision::Allow);
    assert_eq!(
        eval(false, None),
        PatrolScopeAdmissionDecision::DenyGlobalPatrolSingleton
    );
}

#[test]
fn ask_agent_admission_denies_ceo_direct_human_session_without_upstream() {
    assert_eq!(
        evaluate_ask_agent_admission(true, false, false),
        AskAgentAdmissionVerdict::DenyCeoDirectHumanSession
    );
    assert_eq!(
        evaluate_ask_agent_admission(true, false, true),
        AskAgentAdmissionVerdict::Allow
    );
    assert_eq!(
        evaluate_ask_agent_admission(true, true, false),
        AskAgentAdmissionVerdict::Allow
    );
    assert_eq!(
        evaluate_ask_agent_admission(false, false, false),
        AskAgentAdmissionVerdict::Allow
    );
}

#[test]
fn cross_project_task_scope_denies_foreign_project_targets() {
    assert_eq!(
        evaluate_cross_project_task_scope(true, false),
        CrossProjectTaskScopeVerdict::Allow
    );
    assert_eq!(
        evaluate_cross_project_task_scope(false, true),
        CrossProjectTaskScopeVerdict::Allow
    );
    assert_eq!(
        evaluate_cross_project_task_scope(false, false),
        CrossProjectTaskScopeVerdict::DenyCrossProject
    );
}

#[test]
fn queue_admission_tables_enforce_worker_floor_and_slot_classes() {
    assert_eq!(evaluate_effective_worker_concurrency(0), 2);
    assert_eq!(evaluate_effective_worker_concurrency(1), 2);
    assert_eq!(evaluate_effective_worker_concurrency(2), 2);
    assert_eq!(evaluate_effective_worker_concurrency(7), 7);

    assert_eq!(
        classify_scheduler_slot(true, ConsoleAgentRole::Patrol, true),
        SchedulerSlotClass::ControlPlane
    );
    assert_eq!(
        classify_scheduler_slot(false, ConsoleAgentRole::Patrol, false),
        SchedulerSlotClass::BackgroundMaintenance
    );
    assert_eq!(
        classify_scheduler_slot(false, ConsoleAgentRole::Memory, false),
        SchedulerSlotClass::BackgroundMaintenance
    );
    assert_eq!(
        classify_scheduler_slot(false, ConsoleAgentRole::Explicit, true),
        SchedulerSlotClass::BackgroundMaintenance
    );
    assert_eq!(
        classify_scheduler_slot(false, ConsoleAgentRole::Explicit, false),
        SchedulerSlotClass::ForegroundWorker
    );

    assert!(!evaluate_memory_audit_cap(false, 99, 1));
    assert!(!evaluate_memory_audit_cap(true, 0, 1));
    assert!(evaluate_memory_audit_cap(true, 1, 1));
}
