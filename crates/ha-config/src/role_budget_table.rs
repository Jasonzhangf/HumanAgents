//! Single authoritative role turn-scope policy table shared by compile-time prompt rendering.
//!
//! Runtime execution imposes ZERO artificial request or tool-call count ceilings (`max_tool_calls = usize::MAX`);
//! model execution is bounded strictly by standard context window limits and `max_tokens`.

/// Enforcement mode for a role turn policy row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleBudgetEnforcement {
    /// Legacy variant retained for type compatibility; never used to artificially truncate requests.
    Hard,
    /// Non-blocking scope guidance only (zero runtime request/tool-call truncation).
    Soft,
}

/// One row of `ROLE_TURN_BUDGET_POLICY_TABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleTurnBudgetPolicyRule {
    pub role: &'static str,
    pub subagent_role: Option<&'static str>,
    pub task_kind: Option<&'static str>,
    pub max_tool_calls: usize,
    pub max_changed_files: usize,
    pub soft_warn_at: usize,
    pub enforcement: RoleBudgetEnforcement,
    pub prompt_token: Option<&'static str>,
}

// @table:decisions module=role_budget_table object=RoleTurnBudget
pub const ROLE_TURN_BUDGET_POLICY_TABLE: &[RoleTurnBudgetPolicyRule] = &[
    RoleTurnBudgetPolicyRule {
        role: "reviewer",
        subagent_role: Some("reviewer"),
        task_kind: None,
        max_tool_calls: usize::MAX,
        max_changed_files: 0,
        soft_warn_at: usize::MAX,
        enforcement: RoleBudgetEnforcement::Soft,
        prompt_token: None,
    },
    RoleTurnBudgetPolicyRule {
        role: "explicit",
        subagent_role: None,
        task_kind: Some("qa"),
        max_tool_calls: usize::MAX,
        max_changed_files: 0,
        soft_warn_at: usize::MAX,
        enforcement: RoleBudgetEnforcement::Soft,
        prompt_token: None,
    },
    RoleTurnBudgetPolicyRule {
        role: "explicit",
        subagent_role: None,
        task_kind: Some("micro_edit"),
        max_tool_calls: usize::MAX,
        max_changed_files: 2,
        soft_warn_at: usize::MAX,
        enforcement: RoleBudgetEnforcement::Soft,
        prompt_token: Some("{{ROLE_BUDGET_EXPLICIT_MICRO_EDIT_MAX_FILES}}"),
    },
    RoleTurnBudgetPolicyRule {
        role: "default",
        subagent_role: None,
        task_kind: None,
        max_tool_calls: usize::MAX,
        max_changed_files: usize::MAX,
        soft_warn_at: usize::MAX,
        enforcement: RoleBudgetEnforcement::Soft,
        prompt_token: None,
    },
];

/// Look up the most specific matching role policy row.
pub fn lookup_role_turn_budget(
    role: &str,
    subagent_role: Option<&str>,
    task_kind: Option<&str>,
) -> RoleTurnBudgetPolicyRule {
    let role = role.trim().to_ascii_lowercase();
    let subagent_role = subagent_role.map(|s| s.trim().to_ascii_lowercase());
    let task_kind = task_kind.map(|s| s.trim().to_ascii_lowercase());
    let plan = appsdk_table_engine::decide(
        ROLE_TURN_BUDGET_POLICY_TABLE,
        appsdk_table_engine::Mode::Ordered,
        |rule| {
            (rule.role == "default" || rule.role == role)
                && rule.subagent_role.is_none_or(|s| Some(s) == subagent_role.as_deref())
                && rule.task_kind.is_none_or(|k| Some(k) == task_kind.as_deref())
        },
        |rule| Ok(*rule),
    )
    .expect("ROLE_TURN_BUDGET_POLICY_TABLE must stay conflict-free");
    *plan
        .first()
        .expect("ROLE_TURN_BUDGET_POLICY_TABLE must include a default catch-all row")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_turn_budget_imposes_zero_artificial_request_caps() {
        let reviewer = lookup_role_turn_budget("reviewer", Some("reviewer"), None);
        assert_eq!(reviewer.max_tool_calls, usize::MAX);
        assert_eq!(reviewer.enforcement, RoleBudgetEnforcement::Soft);
        let qa = lookup_role_turn_budget("explicit", None, Some("qa"));
        assert_eq!(qa.max_tool_calls, usize::MAX);
        assert_eq!(qa.enforcement, RoleBudgetEnforcement::Soft);
        let edit = lookup_role_turn_budget("explicit", None, Some("micro_edit"));
        assert_eq!(edit.max_tool_calls, usize::MAX);
        assert_eq!(edit.max_changed_files, 2);
        assert_eq!(edit.enforcement, RoleBudgetEnforcement::Soft);
    }
}
