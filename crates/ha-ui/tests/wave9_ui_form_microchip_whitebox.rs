use ha_config::CHIP_REGISTRY;
use ha_types::{
    actor_role_code, clip_chars_with_suffix, format_compact_metric_u64, truncate_utf8_lossy_tail,
    SubagentRole,
};
use ha_ui::{
    dispatch_ui_command_json, render_chip_btn, ui_v2_form_field_card_chip, ChipBtn,
    FormControlSpec, FormFieldCardReq, FormFieldRowSpec, UI_V2_CHIP_POLICY_TABLE,
};
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn wave9_mc14_form_field_card_chip_and_shared_text_kernels_work_end_to_end() {
    for chip_id in ["UiV2FormFieldCardChip", "SharedTextAndTokenFormatChip"] {
        let row = CHIP_REGISTRY
            .iter()
            .find(|r| r.chip_id == chip_id)
            .unwrap_or_else(|| panic!("missing {chip_id} in @table:chips"));
        assert_eq!(row.tier, "L1");
    }

    assert!(std::mem::size_of::<FormFieldCardReq<'static>>() <= 64);

    let opts = [("P0", "P0"), ("P1", "P1")];
    let controls = [
        FormControlSpec::Select {
            id: "input-bug-sev",
            options: &opts,
            selected: "P1",
            width_px: 82,
        },
        FormControlSpec::TextInput {
            id: "input-bug-title",
            input_type: "text",
            value: "",
            placeholder: "输入缺陷或需求标题...",
            width_px: 0,
            extra_attrs: "",
        },
        FormControlSpec::SubmitBtn {
            label: "+ 登记",
            attr: "data-bop-form",
            val: "bug-create",
            chip_style: false,
        },
    ];
    let rows = [FormFieldRowSpec::controls(&controls)];
    let html = ui_v2_form_field_card_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, FormFieldCardReq::Card(&rows))
        .expect("FormFieldCardChip Card");
    assert!(html.contains(r#"class="group-box""#));
    assert!(html.contains(r#"id="input-bug-sev""#));
    assert!(html.contains(r#"<option value="P1" selected>P1</option>"#));
    assert!(html.contains(r#"data-bop-form="bug-create""#));

    let swarm_btn = render_chip_btn(&ChipBtn::bop3(
        "4 并发",
        "project:demo:update",
        "true",
        "4",
        "false",
        true,
    ));
    assert!(swarm_btn.contains(r#"data-bop="project:demo:update""#));
    assert!(swarm_btn.contains(r#"data-bop-arg1="true""#));
    assert!(swarm_btn.contains(r#"data-bop-arg2="4""#));
    assert!(swarm_btn.contains(r#"data-bop-arg3="false""#));

    assert_eq!(
        clip_chars_with_suffix("共享微芯片拆分测试", 4, "…"),
        ("共享微芯…".to_string(), true)
    );
    assert_eq!(truncate_utf8_lossy_tail(b"abcdef", 3), "def");
    assert_eq!(format_compact_metric_u64(1_250_000, 1_000, " tok"), "1.2M tok");
    assert_eq!(format_compact_metric_u64(14_800, 1_000, ""), "14.8K");
    assert_eq!(actor_role_code("user", None, false), "user");
    assert_eq!(
        actor_role_code("proj:implicit", Some(SubagentRole::Reviewer), false),
        "reviewer"
    );

    let boot = dispatch_ui_command_json(r#"{"cmd":"boot","viewport_width_px":1280}"#);
    assert!(boot.contains(r#""ok":true"#));
}
