use ha_operators::subjects::s4_execution::{
    close_turn::s4_task_close_turn,
    create_admission::s4_task_create_admission,
    dead_upstream_audit::s4_dead_upstream_audit_dispatch,
    dead_upstream_cleanup::s4_dead_upstream_cleanup_handoff,
    managed::{
        plan_managed_child_exit, plan_managed_spawn_failure, ManagedSpawnFailureAction,
    },
    mutation::s4_task_mutation,
    wakeup::s4_task_wakeup,
};
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn whitebox_s4_execution_chips_are_split_into_owned_submodules() {
    for (id, insp) in [
        ("S4TaskCreateAdmission", s4_task_create_admission().inspect()),
        ("S4TaskWakeup", s4_task_wakeup().inspect()),
        ("S4TaskMutation", s4_task_mutation().inspect()),
        ("S4TaskCloseTurn", s4_task_close_turn().inspect()),
        (
            "S4DeadUpstreamAuditDispatch",
            s4_dead_upstream_audit_dispatch().inspect(),
        ),
        (
            "S4DeadUpstreamCleanupHandoff",
            s4_dead_upstream_cleanup_handoff().inspect(),
        ),
    ] {
        assert_eq!(insp.graph.id, id);
        pipeline_runtime::graph_topology(&insp.graph).unwrap();
    }

    assert_eq!(
        plan_managed_spawn_failure(ha_operators::fsm::managed_exec_fsm_op::ExecWaitMode::ImmediateAsyncDetach),
        ManagedSpawnFailureAction::RegisterFailedBackgroundJob
    );
    let exit = plan_managed_child_exit(false, None);
    assert!(exit.failed);
    assert_eq!(exit.exit_code, Some(-1));
}
