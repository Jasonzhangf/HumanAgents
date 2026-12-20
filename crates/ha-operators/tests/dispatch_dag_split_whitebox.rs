use ha_operators::dag_sched_op::dependency_models::DependencyReadiness;
use ha_operators::dag_sched_op::settlement::{
    evaluate_dispatch_dependency_admission, DispatchDependencyAdmissionAction,
};
use ha_operators::fsm::dispatch_policy_op::admission::{
    lookup_admission_by_task_kind, resolve_gate_tier_task_kind,
};
use ha_operators::fsm::dispatch_policy_op::kind_admission::evaluate_dispatch_kind_admission;
use ha_operators::fsm::dispatch_policy_op::plan_tables::{
    parse_dispatch_delivery_mode, DispatchDeliveryMode,
};
use ha_types::TaskKind;

#[test]
fn whitebox_dispatch_dag_and_fs_sandbox_are_split_into_owned_submodules() {
    assert_eq!(lookup_admission_by_task_kind(TaskKind::Simple).wire_name, "simple");
    assert_eq!(resolve_gate_tier_task_kind(Some("fast")), Some(TaskKind::Fast));
    assert_eq!(
        evaluate_dispatch_kind_admission(Some("simple"), None, None, None, None)
            .unwrap()
            .wire_name,
        "simple"
    );
    assert_eq!(
        evaluate_dispatch_dependency_admission(DependencyReadiness::Satisfied).unwrap(),
        DispatchDependencyAdmissionAction::Allow
    );
    assert_eq!(
        parse_dispatch_delivery_mode(Some("queue")).unwrap(),
        DispatchDeliveryMode::Queue
    );
}
