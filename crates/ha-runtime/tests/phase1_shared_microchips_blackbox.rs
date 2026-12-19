use std::collections::BTreeSet;

#[test]
fn blackbox_phase1_shared_microchips_registered_and_wired_consistently() {
    let registered: BTreeSet<&str> = ha_config::CHIP_REGISTRY
        .iter()
        .map(|row| row.chip_id)
        .collect();

    for expected in [
        "SharedFsmTransitionChip",
        "SharedTimeWindowChip",
        "SharedActorRoleChip",
        "SharedTaskLifecycleChip",
    ] {
        assert!(
            registered.contains(expected),
            "Phase 1 shared microchip `{expected}` must be registered in ha_config::CHIP_REGISTRY"
        );
    }

    // Verify public FSM & lifecycle entrypoints preserve contract semantics via shared chips.
    assert!(ha_operators::fsm::is_memory_approval_op_enabled(
        ha_types::MemoryApprovalStatus::Pending,
        ha_operators::fsm::MemoryApprovalOp::HumanApprove,
    ));
    assert!(!ha_operators::fsm::is_memory_approval_op_enabled(
        ha_types::MemoryApprovalStatus::Removed,
        ha_operators::fsm::MemoryApprovalOp::HumanApprove,
    ));
    assert_eq!(
        ha_operators::fsm::evaluate_memory_reconcile_run_transition(
            ha_operators::fsm::MemoryReconcileRunState::Running,
            ha_operators::fsm::MemoryReconcileRunOp::Complete,
        )
        .expect("Running -> Complete"),
        ha_operators::fsm::MemoryReconcileRunState::Completed
    );
}
