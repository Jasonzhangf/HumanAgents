//! Pure Table-Driven Turn Tool Policy Operator (Single Source of Truth for Role/Turn Tool
//! Visibility & Authorization).
//!
//! Converges three sites onto ONE static `TOOL_POLICY_TABLE`:
//! 1. Static/debug tool schema resolution (`resolve_role_tool_definitions` / `debug_context_projection`)
//! 2. Turn-entry tool list assembly (`resolve_turn_tool_policy` — fixed ONCE per turn to preserve KV Cache!)
//! 3. Runtime tool-call authorization (`authorize_turn_tool_calls` in `tool_exec.rs`)

use super::EnabledOp;
use crate::tool_ops::core_tool_definitions_for_role;
use ha_config::{default_allowed_tools, read_only_subagent_tools};
use ha_types::{ConsoleAgentRole, SubagentRole, ToolCall, ToolDefinition, ToolResult};

pub const DESIGN_AUTHOR_ALLOWED_TOOLS: &[&str] = &[
    "read_file",
    "write_file",
    "edit_file",
    "code.search",
    "code.symbols",
    "code.calls",
    "code.value_flow",
    "code.query",
    "task.close",
    "turn.end",
];

pub const DESIGN_READONLY_ALLOWED_TOOLS: &[&str] = &[
    "read_file",
    "code.search",
    "code.symbols",
    "code.calls",
    "code.value_flow",
    "code.query",
    "task.close",
    "turn.end",
];

const DESIGN_WRITE_TOOLS: &[&str] = &["write_file", "edit_file", "file.write", "file.edit"];
const AUDITOR_DENIED_TOOLS: &[&str] = &["ask.agent", "ask.user", "permission.request"];
const REVIEWER_DENIED_TOOLS: &[&str] = &["ask.user", "permission.request"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolPolicyProfile {
    DesignAuthor,
    DesignReadOnly,
    AuditorSubagent,
    ReviewerSubagent,
    PlannerSubagent,
    StandardRole,
}

#[derive(Debug, Clone, Copy)]
struct ToolPolicyRule {
    profile: ToolPolicyProfile,
    source_role_override: Option<ConsoleAgentRole>,
    explicit_allowed: Option<&'static [&'static str]>,
    denied_tools: &'static [&'static str],
    allow_ask_user_base: bool,
}

const TOOL_POLICY_TABLE: &[ToolPolicyRule] = &[
    ToolPolicyRule {
        profile: ToolPolicyProfile::DesignAuthor,
        source_role_override: Some(ConsoleAgentRole::Implicit),
        explicit_allowed: Some(DESIGN_AUTHOR_ALLOWED_TOOLS),
        denied_tools: &[],
        allow_ask_user_base: true,
    },
    ToolPolicyRule {
        profile: ToolPolicyProfile::DesignReadOnly,
        source_role_override: Some(ConsoleAgentRole::Implicit),
        explicit_allowed: Some(DESIGN_READONLY_ALLOWED_TOOLS),
        denied_tools: &[],
        allow_ask_user_base: true,
    },
    ToolPolicyRule {
        profile: ToolPolicyProfile::AuditorSubagent,
        source_role_override: Some(ConsoleAgentRole::Implicit),
        explicit_allowed: None,
        denied_tools: AUDITOR_DENIED_TOOLS,
        allow_ask_user_base: false,
    },
    ToolPolicyRule {
        profile: ToolPolicyProfile::ReviewerSubagent,
        source_role_override: Some(ConsoleAgentRole::Implicit),
        explicit_allowed: None,
        denied_tools: REVIEWER_DENIED_TOOLS,
        allow_ask_user_base: false,
    },
    ToolPolicyRule {
        profile: ToolPolicyProfile::PlannerSubagent,
        source_role_override: Some(ConsoleAgentRole::Implicit),
        explicit_allowed: None,
        denied_tools: &[],
        allow_ask_user_base: true,
    },
    ToolPolicyRule {
        profile: ToolPolicyProfile::StandardRole,
        source_role_override: None,
        explicit_allowed: None,
        denied_tools: &[],
        allow_ask_user_base: true,
    },
];

fn lookup_policy_rule(profile: ToolPolicyProfile) -> &'static ToolPolicyRule {
    TOOL_POLICY_TABLE
        .iter()
        .find(|r| r.profile == profile)
        .unwrap_or(&TOOL_POLICY_TABLE[TOOL_POLICY_TABLE.len() - 1])
}

fn classify_policy_profile(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    has_write_scope: bool,
) -> (ToolPolicyProfile, Option<SubagentRole>) {
    if is_design_agent {
        let profile = if has_write_scope {
            ToolPolicyProfile::DesignAuthor
        } else {
            ToolPolicyProfile::DesignReadOnly
        };
        return (profile, None);
    }
    let effective_subagent = if matches!(role, ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit) {
        None
    } else {
        subagent_role
    };
    let profile = match effective_subagent {
        Some(SubagentRole::Auditor) => ToolPolicyProfile::AuditorSubagent,
        Some(SubagentRole::Reviewer) => ToolPolicyProfile::ReviewerSubagent,
        Some(SubagentRole::Planner) => ToolPolicyProfile::PlannerSubagent,
        _ => ToolPolicyProfile::StandardRole,
    };
    (profile, effective_subagent)
}

#[derive(Debug, Clone)]
pub struct TurnToolPolicyInput<'a> {
    pub role: ConsoleAgentRole,
    pub subagent_role: Option<SubagentRole>,
    pub is_design_agent: bool,
    pub write_scope: &'a [String],
    pub is_active_ceo_node: bool,
}

#[derive(Debug, Clone)]
pub struct TurnToolPolicy {
    pub profile: ToolPolicyProfile,
    pub allowed_names: &'static [&'static str],
    pub denied_names: &'static [&'static str],
    pub is_design_agent: bool,
    pub is_reviewer_subagent: bool,
    pub is_auditor_subagent: bool,
    pub allow_ask_user: bool,
    pub tools: Vec<ToolDefinition>,
}

#[derive(Debug, Clone)]
pub enum TurnToolAuthDecision {
    Allowed(ToolCall),
    Denied(ToolResult),
}

/// Pure table-driven single source of truth for resolving role/subagent tool definitions.
pub fn resolve_role_tool_definitions(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
) -> Vec<ToolDefinition> {
    let (profile, effective_subagent) = classify_policy_profile(role, subagent_role, false, false);
    let rule = lookup_policy_rule(profile);
    let allowed = rule.explicit_allowed.unwrap_or_else(|| {
        effective_subagent
            .and_then(read_only_subagent_tools)
            .unwrap_or_else(|| default_allowed_tools(role))
    });
    let tool_source_role = rule.source_role_override.unwrap_or(role);
    core_tool_definitions_for_role(tool_source_role)
        .into_iter()
        .filter(|t| allowed.contains(&t.name.as_str()) && !rule.denied_tools.contains(&t.name.as_str()))
        .collect()
}

/// Pure table-driven single source of truth computed ONCE at turn entry (preserves KV Cache).
pub fn resolve_turn_tool_policy(input: &TurnToolPolicyInput<'_>) -> TurnToolPolicy {
    let (profile, effective_subagent) = classify_policy_profile(
        input.role,
        input.subagent_role,
        input.is_design_agent,
        !input.write_scope.is_empty(),
    );
    let rule = lookup_policy_rule(profile);
    let allowed_names: &'static [&'static str] = rule.explicit_allowed.unwrap_or_else(|| {
        effective_subagent
            .and_then(read_only_subagent_tools)
            .unwrap_or_else(|| default_allowed_tools(input.role))
    });
    let tool_source_role = rule.source_role_override.unwrap_or(input.role);
    let allow_ask_user = input.is_active_ceo_node && rule.allow_ask_user_base;

    let tools = core_tool_definitions_for_role(tool_source_role)
        .into_iter()
        .filter(|t| {
            allowed_names.contains(&t.name.as_str())
                && !rule.denied_tools.contains(&t.name.as_str())
                && (allow_ask_user || t.name != "ask.user")
        })
        .collect();

    TurnToolPolicy {
        profile,
        allowed_names,
        denied_names: rule.denied_tools,
        is_design_agent: input.is_design_agent,
        is_reviewer_subagent: profile == ToolPolicyProfile::ReviewerSubagent,
        is_auditor_subagent: profile == ToolPolicyProfile::AuditorSubagent,
        allow_ask_user,
        tools,
    }
}

/// Pure isolated operation-enablement projection for a Turn's tool surface.
pub fn enabled_turn_tools(policy: &TurnToolPolicy) -> Vec<EnabledOp<String>> {
    policy
        .tools
        .iter()
        .map(|t| EnabledOp::allow(t.name.clone()))
        .collect()
}

/// Pure runtime tool-call authorization executed BEFORE parallel/sequential batch planning.
/// Reads strictly from the resolved `TurnToolPolicy` table entry.
pub fn authorize_turn_tool_calls(
    tool_calls: &[ToolCall],
    policy: &TurnToolPolicy,
    write_scope: &[String],
) -> Vec<(usize, TurnToolAuthDecision)> {
    tool_calls
        .iter()
        .enumerate()
        .map(|(idx, call)| {
            let design_write_blocked = policy.is_design_agent
                && DESIGN_WRITE_TOOLS.contains(&call.name.as_str())
                && {
                    let target_p = call
                        .arguments
                        .get("path")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .unwrap_or("");
                    write_scope.is_empty()
                        || !write_scope.iter().any(|allowed_p| allowed_p == target_p)
                };
            if design_write_blocked {
                return (
                    idx,
                    TurnToolAuthDecision::Denied(ToolResult {
                        call_id: call.call_id.clone(),
                        name: call.name.clone(),
                        ok: false,
                        output: super::error_catalog::format_agent_error(
                            super::error_catalog::AgentErrorCode::DesignWriteScopeDenied,
                            &format!(
                                "工具 `{}` 尝试写入非授权路径；仅允许写入设计文档 {:?}",
                                call.name, write_scope
                            ),
                        ),
                        semantic: None,
                    }),
                );
            }
            let denied_by_table = !policy.allowed_names.contains(&call.name.as_str())
                || policy.denied_names.contains(&call.name.as_str())
                || (!policy.allow_ask_user && call.name == "ask.user");
            if denied_by_table {
                let allowed_preview: Vec<&str> = policy.allowed_names.iter().copied().take(16).collect();
                return (
                    idx,
                    TurnToolAuthDecision::Denied(ToolResult {
                        call_id: call.call_id.clone(),
                        name: call.name.clone(),
                        ok: false,
                        output: super::error_catalog::format_agent_error(
                            super::error_catalog::AgentErrorCode::RoleToolNotAllowed,
                            &format!(
                                "工具白名单拒绝：当前角色不允许调用 `{}`；当前可用工具示例：{:?}",
                                call.name, allowed_preview
                            ),
                        ),
                        semantic: None,
                    }),
                );
            }
            (idx, TurnToolAuthDecision::Allowed(call.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::collections::BTreeMap;

    fn args(k: &str, v: &str) -> BTreeMap<String, Value> {
        let mut m = BTreeMap::new();
        m.insert(k.to_string(), json!(v));
        m
    }

    #[test]
    fn turn_tool_policy_converges_design_reviewer_and_remote_node_rules() {
        let design_ro = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Implicit,
            subagent_role: None,
            is_design_agent: true,
            write_scope: &[],
            is_active_ceo_node: true,
        });
        assert_eq!(design_ro.profile, ToolPolicyProfile::DesignReadOnly);
        assert!(design_ro.tools.iter().any(|t| t.name == "read_file"));
        assert!(!design_ro.tools.iter().any(|t| t.name == "write_file"));
        let decisions = authorize_turn_tool_calls(
            &[ToolCall {
                call_id: "c1".into(),
                name: "write_file".into(),
                arguments: args("path", "/tmp/evil.rs"),
            }],
            &design_ro,
            &[],
        );
        assert!(matches!(decisions[0].1, TurnToolAuthDecision::Denied(_)));

        let scope = vec!["/tmp/design.md".to_string()];
        let design_author = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Implicit,
            subagent_role: None,
            is_design_agent: true,
            write_scope: &scope,
            is_active_ceo_node: true,
        });
        assert_eq!(design_author.profile, ToolPolicyProfile::DesignAuthor);
        let auth_ok = authorize_turn_tool_calls(
            &[
                ToolCall {
                    call_id: "ok".into(),
                    name: "write_file".into(),
                    arguments: args("path", "/tmp/design.md"),
                },
                ToolCall {
                    call_id: "bad".into(),
                    name: "write_file".into(),
                    arguments: args("path", "/tmp/other.rs"),
                },
            ],
            &design_author,
            &scope,
        );
        assert!(matches!(auth_ok[0].1, TurnToolAuthDecision::Allowed(_)));
        assert!(matches!(auth_ok[1].1, TurnToolAuthDecision::Denied(_)));

        let remote_explicit = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Explicit,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: false,
        });
        assert!(!remote_explicit.tools.iter().any(|t| t.name == "ask.user"));
        let remote_dec = authorize_turn_tool_calls(
            &[ToolCall {
                call_id: "u1".into(),
                name: "ask.user".into(),
                arguments: args("question", "hi"),
            }],
            &remote_explicit,
            &[],
        );
        assert!(matches!(remote_dec[0].1, TurnToolAuthDecision::Denied(_)));

        let reviewer = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Implicit,
            subagent_role: Some(SubagentRole::Reviewer),
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
        });
        assert_eq!(reviewer.profile, ToolPolicyProfile::ReviewerSubagent);
        assert!(!reviewer.tools.iter().any(|t| t.name == "ask.user"));
        assert!(!reviewer.tools.iter().any(|t| t.name == "permission.request"));
    }
}
