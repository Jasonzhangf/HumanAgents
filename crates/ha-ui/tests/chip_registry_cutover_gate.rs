//! Whitebox gate verifying that `ha_config::CHIP_REGISTRY` has swapped out all 22 legacy
//! `docs/ui/operators/*-chips.js` handwritten JS chip entries in favor of the 7 compiled
//! pure-Rust `crates/ha-ui/src/chips/*.rs` UI V2 circuits.

use ha_config::CHIP_REGISTRY;

#[test]
fn ui_v2_rust_chips_registered_and_legacy_js_chips_ablated() {
    let js_owners: Vec<&str> = CHIP_REGISTRY
        .iter()
        .filter(|row| row.owner.ends_with(".js") || row.owner.starts_with("docs/ui/"))
        .map(|row| row.chip_id)
        .collect();
    assert!(
        js_owners.is_empty(),
        "legacy JS chips must be ablated from CHIP_REGISTRY: {js_owners:?}"
    );

    let required_rust_ui_circuits = [
        "UiV2AppShellRootCircuit",
        "UiV2SpaceIndexCircuit",
        "UiV2BorderlessStreamCircuit",
        "UiV2ComposerDockCircuit",
        "UiV2CeoPulseCkptCircuit",
        "UiV2ProjectGlobalPanelsCircuit",
        "UiV2DualLayerSettingsCircuit",
    ];
    for cid in required_rust_ui_circuits {
        let row = CHIP_REGISTRY
            .iter()
            .find(|r| r.chip_id == cid)
            .unwrap_or_else(|| panic!("missing UI V2 Rust circuit `{cid}` in CHIP_REGISTRY"));
        assert!(
            row.owner.starts_with("crates/ha-ui/src/chips/"),
            "unexpected owner `{}` for `{cid}`",
            row.owner
        );
    }
}
