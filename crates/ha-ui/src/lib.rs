//! `crates/ha-ui` — Pure Rust → WebAssembly UI V2 Core for HumanAgent (`/v2/`).
//!
//! Strictly implements the 3-tier registered chip architecture (`@table:chips`) mounted
//! side-by-side at `/v2/` (`docs/ui/v2/`) without touching V1 production UI (`docs/ui/`):
//! - **Tier 0 (`icons` + `ops`)**: 42 bespoke flat planar `20x20` white/gray SVG icons with
//!   strict two-color status micro-dots (`#22c55e` green = normal, `#ef4444` red = abnormal, zero blue),
//!   1:1 bound to `ha_config::TOOL_DISPLAY_TABLE`, shared base operators (`O01`..`O12`), and
//!   registered `L0` UI atomic chips (`ui_l0_view_guard`, `ui_l0_dom_projection`).
//! - **Tier 1 (`micro_chips`)**: 10 registered `L1` shared micro-chips (`UiV2StatusSemanticChip` ..
//!   `UiV2EndpointAccountChip`), each compiled with `#[compile_chips(typed)]` + `StaticChain::bind_chips`
//!   and actively reused across `C1`..`C7` (zero unregistered or dead micro-chips).
//! - **Tier 2 (`store` + `live_sync` + `chips`)**: Unified `UiV2AppStore`, real `ha-server` HTTP/SSE
//!   synchronization (`live_sync`), and 7 registered `L2` composite surface circuits (`UiV2AppShellCircuit` ..
//!   `UiV2DualLayerSettingsCircuit`).
//! - **Host ABI (`wasm_abi`)**: Zero-NPM `wasm32-unknown-unknown` C-ABI boundary shared across Web,
//!   macOS/iOS (`WKWebView`), Android (`WebView`), and HarmonyOS NEXT (`ArkWeb`).
//!
//! All internal chip and operator modules are `pub(crate)` so Rust's `dead_code` lint (`-D warnings`,
//! zero dead-code lint suppressions) statically rejects any unused micro-chip, operator, or helper function.

pub(crate) mod chips;
pub(crate) mod icons;
pub(crate) mod live_sync;
pub(crate) mod micro_chips;
pub(crate) mod ops;
pub(crate) mod store;
pub mod wasm_abi;

pub use ops::typed_chip_pipe_op::{
    resolve_ui_v2_route, PrimaryScene, RouteTarget, UiRouteRow, UiV2ChipPolicyTable,
    UI_V2_CHIP_POLICY_TABLE, UI_V2_ROUTE_TABLE,
};
pub use wasm_abi::{
    dispatch_ui_command_json, ha_ui_alloc, ha_ui_dealloc, ha_ui_dispatch, ha_ui_output_len,
    ha_ui_output_ptr, WasmUiPayload, WasmUiResponse,
};

#[cfg(test)]
mod registry_governance_tests {
    use ha_config::CHIP_REGISTRY;

    const EXPECTED_UI_V2_CHIPS: &[(&str, &str)] = &[
        ("ui_l0_view_guard", "L0"),
        ("ui_l0_dom_projection", "L0"),
        ("UiV2StatusSemanticChip", "L1"),
        ("UiV2PlanarGroupListChip", "L1"),
        ("UiV2PillTabStripChip", "L1"),
        ("UiV2BentoGridPickerChip", "L1"),
        ("UiV2ToolTraceFoldChip", "L1"),
        ("UiV2PresentDeliverableChip", "L1"),
        ("UiV2TaskActionStripChip", "L1"),
        ("UiV2BatchTriageListChip", "L1"),
        ("UiV2ProviderModelPickerChip", "L1"),
        ("UiV2EndpointAccountChip", "L1"),
        ("UiV2McpPickerChip", "L1"),
        ("UiV2AppShellCircuit", "L2"),
        ("UiV2SpaceIndexCircuit", "L2"),
        ("UiV2BorderlessStreamCircuit", "L2"),
        ("UiV2ComposerInjectCircuit", "L2"),
        ("UiV2CeoPulseCkptCircuit", "L2"),
        ("UiV2ProjectGlobalPanelsCircuit", "L2"),
        ("UiV2DualLayerSettingsCircuit", "L2"),
    ];

    #[test]
    fn ui_v2_chips_registered_in_chip_registry_with_explicit_tiers_and_cold_policies() {
        for &(chip_id, expected_tier) in EXPECTED_UI_V2_CHIPS {
            let found = CHIP_REGISTRY.iter().find(|r| r.chip_id == chip_id);
            assert!(
                found.is_some(),
                "UI V2 chip `{chip_id}` must be registered in @table:chips (CHIP_REGISTRY)"
            );
            let row = found.unwrap();
            assert_eq!(row.tier, expected_tier, "tier mismatch for `{chip_id}`");
            assert!(
                !row.cold_policy.is_empty() && row.cold_policy != "()",
                "cold_policy must be explicit for `{chip_id}`"
            );
            assert!(
                row.owner.starts_with("crates/ha-ui/") || row.owner.starts_with("ha_ui::"),
                "owner for `{chip_id}` must point to crates/ha-ui (`{}`)",
                row.owner
            );
        }
    }
}
