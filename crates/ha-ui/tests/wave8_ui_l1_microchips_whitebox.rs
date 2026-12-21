use ha_config::CHIP_REGISTRY;
use ha_ui::{
    dispatch_ui_command_json, ui_v2_action_bar_card_chip, ui_v2_section_fold_chip,
    ActionBarCardReq, ChipBtn, EntityCardSpec, SectionFoldReq, UI_V2_CHIP_POLICY_TABLE,
};
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn wave8_l1_microchips_registered_and_compiled_as_typed_static_chains() {
    for chip_id in ["UiV2SectionFoldChip", "UiV2ActionBarCardChip"] {
        let row = CHIP_REGISTRY
            .iter()
            .find(|r| r.chip_id == chip_id)
            .unwrap_or_else(|| panic!("missing {chip_id} in @table:chips"));
        assert_eq!(row.tier, "L1");
        assert_eq!(row.cold_policy, "UiV2ChipPolicyTable");
        assert!(row.owner.starts_with("crates/ha-ui/src/micro_chips/"));
    }

    let sec = ui_v2_section_fold_chip()
        .run(
            &UI_V2_CHIP_POLICY_TABLE,
            SectionFoldReq::SectionLabel {
                left: "模块标题",
                right: "Badge",
                raw_right: false,
                top_margin_px: 0,
            },
        )
        .expect("SectionLabel");
    assert!(sec.contains(r#"class="settings-sec-label""#));
    assert!(sec.contains("模块标题"));

    let fold = ui_v2_section_fold_chip()
        .run(
            &UI_V2_CHIP_POLICY_TABLE,
            SectionFoldReq::FoldTrigger {
                fold_key: "board_lane:completed",
                label: "已完成（3）",
                is_open: false,
            },
        )
        .expect("FoldTrigger");
    assert!(fold.contains(r#"data-toggle-fold="board_lane:completed""#));
    assert!(fold.contains(r#"aria-expanded="false""#));
    assert!(fold.contains("▸ 已完成（3）"));

    let btns = [
        ChipBtn::bop("设为默认", "provider:agy:set_defaults", None, true),
        ChipBtn::bop("删除 ×", "provider:agy:delete", None, false),
    ];
    let spec = EntityCardSpec {
        title: "AGY (agy)",
        right_html: "<span>正常</span>",
        subtitle: Some("responses · max 32K"),
        mono_subtitle: true,
        extra_html: "",
        btns: &btns,
    };
    let card = ui_v2_action_bar_card_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, ActionBarCardReq::EntityCard(&spec))
        .expect("EntityCard");
    assert!(card.contains(r#"class="group-box""#));
    assert!(card.contains(r#"data-bop="provider:agy:set_defaults""#));
    assert!(card.contains(r#"data-bop="provider:agy:delete""#));
}

#[test]
fn wave8_surfaces_render_through_shared_l1_microchips_without_regression() {
    let boot = dispatch_ui_command_json(r#"{"cmd":"boot","viewport_width_px":1280}"#);
    assert!(boot.contains(r#""ok":true"#));
    for surface in ["c2", "c3", "c4", "c5", "c6", "c7"] {
        let out = dispatch_ui_command_json(&format!(
            r#"{{"cmd":"render_surface","surface":"{surface}"}}"#
        ));
        assert!(out.contains(r#""ok":true"#), "surface {surface} failed");
        assert!(!out.to_ascii_lowercase().contains("3b82f6"));
    }
}
