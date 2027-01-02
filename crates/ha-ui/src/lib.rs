//! `crates/ha-ui` — Pure Rust → WebAssembly UI V2 Core for HumanAgent (`/v2/`).

pub(crate) mod chips;
pub(crate) mod icons;
pub(crate) mod live_sync;
pub(crate) mod micro_chips;
pub(crate) mod ops;
pub mod provider_editor;
pub mod provider_routing;
pub(crate) mod store;
pub mod wasm_abi;
pub mod wire_tables;

pub use chips::borderless_stream_chip::{
    resolve_compact_card_child_badge, resolve_compact_card_scroll_class,
    resolve_compact_card_status_visual, resolve_live_task_presentation,
    resolve_v2_message_interaction, resolve_v2_message_transition,
    CompactCardChildBadgeRule, CompactCardStatusVisualRule, CompactChildBadgeKind,
    LiveTaskPresentation, LiveTaskPresentationRule,
    V2MessageInteractionRule, V2MessageInteractionState, V2MessageTransitionEvent,
    COMPACT_CARD_CHILD_BADGE_TABLE,
    COMPACT_CARD_SCROLL_CLASS_TABLE, COMPACT_CARD_SCROLL_MIN_CHARS,
    COMPACT_CARD_STATUS_VISUAL_TABLE, LIVE_TASK_PRESENTATION_TABLE,
    V2_MESSAGE_INTERACTION_TABLE, V2_MESSAGE_TRANSITION_TABLE,
};
pub use chips::composer_inject_chip::{
    resolve_v2_submit_mode, V2SubmitModeResolutionRule, V2_SUBMIT_MODE_RESOLUTION_TABLE,
};
pub use chips::dual_layer_settings_chip::{
    V2EffectiveEffortOrigin, V2EffectiveFallbackKind, V2EffectiveRouteOrigin,
    V2FallbackDisplayKind, V2ProviderEffectiveEffortRule, V2ProviderEffectiveFallbackRule,
    V2ProviderEffectiveRouteRule, V2ProviderFallbackDisplayRule,
    V2ProviderRoleRule, V2RouteScopeKind, V2_PROVIDER_EFFECTIVE_EFFORT_TABLE,
    V2_PROVIDER_EFFECTIVE_FALLBACK_TABLE, V2_PROVIDER_EFFECTIVE_ROUTE_TABLE,
    V2_PROVIDER_FALLBACK_DISPLAY_TABLE, V2_PROVIDER_ROLE_TABLE,
    V2_PROVIDER_SUB_TAB_TABLE,
};
pub use icons::{
    resolve_task_cartoon_role_rule, TaskCartoonRoleRule, TASK_CARTOON_ROLE_TABLE,
};
pub use micro_chips::{
    render_count_pill, render_pill_tab_strip, render_two_tier_switcher,
    ui_v2_action_bar_card_chip, ui_v2_pill_tab_strip_chip, ui_v2_section_fold_chip,
    ActionBarCardReq, ChipBtn, EntityCardSpec, InlineSubmitRowSpec, PillTabStripReq,
    SectionFoldReq, TabOption,
};
pub use ops::task_fsm_gate_op::{
    task_effective_status_short_label, TASK_STATUS_SHORT_LABEL_TABLE,
};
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
        ("UiV2SectionFoldChip", "L1"),
        ("UiV2ActionBarCardChip", "L1"),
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
