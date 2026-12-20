use std::collections::BTreeSet;

#[test]
fn blackbox_phase3_shared_task_card_projection_registered_in_chip_registry() {
    let registered: BTreeSet<&str> = ha_config::CHIP_REGISTRY
        .iter()
        .map(|row| row.chip_id)
        .collect();

    assert!(
        registered.contains("SharedTaskCardProjectionChip"),
        "Phase 3 shared microchip `SharedTaskCardProjectionChip` must be registered in ha_config::CHIP_REGISTRY"
    );
}
