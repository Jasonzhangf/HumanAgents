use ha_operators::stream_fold_op::{
    build_delegated_repair_prompt, DELEGATED_REPAIR_PROMPT_TABLE,
};
use ha_types::SubagentRole;

#[test]
fn delegated_repair_prompt_templates_live_in_table_rows() {
    assert_eq!(DELEGATED_REPAIR_PROMPT_TABLE.len(), 2);
    assert!(DELEGATED_REPAIR_PROMPT_TABLE
        .iter()
        .all(|row| row.template.contains("契约补交续推")));

    let reviewer = build_delegated_repair_prompt(Some(SubagentRole::Reviewer), 2, "missing verdict");
    assert!(reviewer.contains("第 2/"));
    assert!(reviewer.contains("missing verdict"));
    assert!(reviewer.contains("HA_REVIEW_VERDICT"));

    let generic = build_delegated_repair_prompt(None, 1, "{next_attempt}");
    assert!(generic.contains("第 1/"));
    assert!(generic.contains("{next_attempt}"));
    assert!(!generic.contains("请直接提交结论"));
}
