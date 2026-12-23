use ha_config::prompt_kernel_table::{
    PROMPT_KERNEL_TOKEN_TABLE, RETRY_MAX_ATTEMPTS, REVIEW_TIER_L0_MAX_FILES,
};
use ha_config::role_budget_table::{
    lookup_role_turn_budget, RoleBudgetEnforcement, ROLE_TURN_BUDGET_POLICY_TABLE,
};

#[test]
fn prompt_kernel_tokens_match_kernel_limits() {
    assert_eq!(RETRY_MAX_ATTEMPTS, 10);
    assert_eq!(REVIEW_TIER_L0_MAX_FILES, 3);
    for rule in PROMPT_KERNEL_TOKEN_TABLE {
        assert!(rule.token.starts_with("{{") && rule.token.ends_with("}}"));
        assert_eq!(rule.token.matches("{{").count(), 1);
    }
}

#[test]
fn role_turn_budget_table_imposes_zero_artificial_request_caps() {
    assert_eq!(
        lookup_role_turn_budget("reviewer", Some("reviewer"), None).max_tool_calls,
        usize::MAX
    );
    assert_eq!(
        lookup_role_turn_budget("explicit", None, Some("qa")).max_tool_calls,
        usize::MAX
    );
    let edit = lookup_role_turn_budget("explicit", None, Some("micro_edit"));
    assert_eq!(edit.max_tool_calls, usize::MAX);
    assert_eq!(edit.max_changed_files, 2);
    assert!(ROLE_TURN_BUDGET_POLICY_TABLE
        .iter()
        .all(|row| row.enforcement == RoleBudgetEnforcement::Soft && row.max_tool_calls == usize::MAX));
    assert!(ROLE_TURN_BUDGET_POLICY_TABLE.iter().any(|row| row.role == "default"));
}
