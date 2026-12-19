use std::collections::BTreeSet;

#[test]
fn blackbox_phase2_shared_microchips_registered_in_chip_registry() {
    let registered: BTreeSet<&str> = ha_config::CHIP_REGISTRY
        .iter()
        .map(|row| row.chip_id)
        .collect();

    for expected in [
        "SharedProjectScopeChip",
        "SharedReviewReceiptChip",
        "SharedFsmTransitionChip",
        "SharedTimeWindowChip",
        "SharedActorRoleChip",
        "SharedTaskLifecycleChip",
    ] {
        assert!(
            registered.contains(expected),
            "Phase 2 shared microchip `{expected}` must be registered in ha_config::CHIP_REGISTRY"
        );
    }
}
