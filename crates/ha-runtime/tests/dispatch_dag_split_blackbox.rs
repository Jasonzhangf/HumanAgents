use ha_operators::dag_sched_op::dependency_models::DependencyReadiness;
use ha_operators::dag_sched_op::settlement::{
    evaluate_dispatch_dependency_admission, DispatchDependencyAdmissionAction,
};
use ha_operators::fsm::dispatch_policy_op::admission::resolve_gate_tier_task_kind;
use ha_operators::fsm::dispatch_policy_op::kind_admission::evaluate_dispatch_kind_admission;
use ha_types::TaskKind;

#[test]
fn blackbox_dispatch_dag_split_preserves_public_exports() {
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
}
