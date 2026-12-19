//! Single authoritative role turn-budget policy table shared by the kernel tool gate
//! and compile-time prompt rendering in `ha-config/build.rs`.

/// Enforcement mode for a role turn budget row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleBudgetEnforcement {
    /// Kernel truncates/denies tool calls above `max_tool_calls`.
    Hard,
    /// Kernel records the over-budget event and keeps the prompt guidance.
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
        max_tool_calls: 10,
        max_changed_files: 0,
        soft_warn_at: 8,
        enforcement: RoleBudgetEnforcement::Hard,
        prompt_token: Some("{{ROLE_BUDGET_REVIEWER_MAX_TOOL_CALLS}}"),
    },
    RoleTurnBudgetPolicyRule {
        role: "explicit",
        subagent_role: None,
        task_kind: Some("qa"),
        max_tool_calls: 3,
        max_changed_files: 0,
        soft_warn_at: 2,
        enforcement: RoleBudgetEnforcement::Hard,
        prompt_token: Some("{{ROLE_BUDGET_EXPLICIT_QA_MAX_TOOL_CALLS}}"),
    },
    RoleTurnBudgetPolicyRule {
        role: "explicit",
        subagent_role: None,
        task_kind: Some("micro_edit"),
        max_tool_calls: 3,
        max_changed_files: 2,
        soft_warn_at: 2,
        enforcement: RoleBudgetEnforcement::Hard,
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

/// Look up the most specific matching role budget row for the runtime tool gate.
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
    fn reviewer_and_explicit_budgets_are_pinned_to_prompt_tokens() {
        let reviewer = lookup_role_turn_budget("reviewer", Some("reviewer"), None);
        assert_eq!(reviewer.max_tool_calls, 10);
        assert_eq!(reviewer.prompt_token, Some("{{ROLE_BUDGET_REVIEWER_MAX_TOOL_CALLS}}"));
        let qa = lookup_role_turn_budget("explicit", None, Some("qa"));
        assert_eq!(qa.max_tool_calls, 3);
        let edit = lookup_role_turn_budget("explicit", None, Some("micro_edit"));
        assert_eq!(edit.max_changed_files, 2);
    }
}
