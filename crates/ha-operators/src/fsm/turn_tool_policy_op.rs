//! Pure Table-Driven Turn Tool Policy Projection (Zero Secondary `TOOL_POLICY_TABLE`).
//!
//! Projects role, subagent, and design-agent tool schemas and runtime call authorization
//! strictly from the global single-source `ha_config::OPERATION_CONTRACT_TABLE` (`RoleSurfaceMask`).

use super::EnabledOp;
use crate::tool_ops::core_tool_definitions;
use ha_config::{
    authorized_tools_for_mask, lookup_op_contract, model_exposed_tools_for_mask, RoleSurfaceMask,
};
use ha_types::{ConsoleAgentRole, SubagentRole, ToolCall, ToolDefinition, ToolResult};

pub use ha_config::{
    TOOLS_DESIGN_AUTHOR as DESIGN_AUTHOR_ALLOWED_TOOLS,
    TOOLS_DESIGN_READONLY as DESIGN_READONLY_ALLOWED_TOOLS,
};

const DESIGN_WRITE_TOOLS: &[&str] = &["write_file", "edit_file", "file.write", "file.edit"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolPolicyProfile {
    DesignAuthor,
    DesignReadOnly,
    AuditorSubagent,
    ReviewerSubagent,
    PlannerSubagent,
    StandardRole,
}

fn classify_surface_mask(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    has_write_scope: bool,
) -> (ToolPolicyProfile, RoleSurfaceMask) {
    if is_design_agent {
        return if has_write_scope {
            (ToolPolicyProfile::DesignAuthor, RoleSurfaceMask::DESIGN_AUTHOR)
        } else {
            (ToolPolicyProfile::DesignReadOnly, RoleSurfaceMask::DESIGN_READONLY)
        };
    }
    let effective_subagent = if matches!(role, ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit) {
        None
    } else {
        subagent_role
    };
    match effective_subagent {
        Some(SubagentRole::Auditor) => (ToolPolicyProfile::AuditorSubagent, RoleSurfaceMask::SUB_AUDITOR),
        Some(SubagentRole::Reviewer) => (ToolPolicyProfile::ReviewerSubagent, RoleSurfaceMask::SUB_REVIEWER),
        Some(SubagentRole::Planner) => (ToolPolicyProfile::PlannerSubagent, RoleSurfaceMask::SUB_PLANNER),
        Some(SubagentRole::Worker) => (ToolPolicyProfile::StandardRole, RoleSurfaceMask::SUB_WORKER),
        None => {
            let mask = match role {
                ConsoleAgentRole::Ceo => RoleSurfaceMask::CEO,
                ConsoleAgentRole::Explicit => RoleSurfaceMask::EXPLICIT,
                ConsoleAgentRole::Patrol => RoleSurfaceMask::PATROL,
                ConsoleAgentRole::Implicit => RoleSurfaceMask::IMPLICIT,
                ConsoleAgentRole::Memory => RoleSurfaceMask::MEMORY,
                ConsoleAgentRole::Auditor => RoleSurfaceMask::AUDITOR,
            };
            (ToolPolicyProfile::StandardRole, mask)
        }
    }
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

/// Resolves model-visible `ToolDefinition`s directly from `OPERATION_CONTRACT_TABLE`.
pub fn resolve_role_tool_definitions(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
) -> Vec<ToolDefinition> {
    let (_profile, mask) = classify_surface_mask(role, subagent_role, false, false);
    let model_visible = model_exposed_tools_for_mask(mask);
    core_tool_definitions()
        .into_iter()
        .filter(|t| model_visible.contains(&t.name.as_str()))
        .collect()
}

/// Computed ONCE at turn entry (preserves KV Cache), projecting model-exposed tools (`MODEL_TOOLS_*`)
/// while retaining legacy compatibility aliases in `allowed_names` (`TOOLS_*`).
pub fn resolve_turn_tool_policy(input: &TurnToolPolicyInput<'_>) -> TurnToolPolicy {
    let (profile, mask) = classify_surface_mask(
        input.role,
        input.subagent_role,
        input.is_design_agent,
        !input.write_scope.is_empty(),
    );
    let allowed_names = authorized_tools_for_mask(mask);
    let model_visible = model_exposed_tools_for_mask(mask);
    let allow_ask_user = input.is_active_ceo_node && allowed_names.contains(&"ask.user");

    let tools = core_tool_definitions()
        .into_iter()
        .filter(|t| {
            model_visible.contains(&t.name.as_str())
                && (input.is_active_ceo_node
                    || !lookup_op_contract(&t.name)
                        .is_some_and(|r| r.requires_active_ceo_node))
        })
        .collect();

    TurnToolPolicy {
        profile,
        allowed_names,
        denied_names: &[],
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
            let requires_ceo_node = lookup_op_contract(&call.name)
                .is_some_and(|r| r.requires_active_ceo_node);
            let denied_by_table = !policy.allowed_names.contains(&call.name.as_str())
                || policy.denied_names.contains(&call.name.as_str())
                || (!policy.allow_ask_user && (call.name == "ask.user" || requires_ceo_node));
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
    fn turn_tool_policy_projects_from_single_operation_contract_table_with_alias_compat() {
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

        // Explicit exposes canonical Swarm primitives to LLM, hides inbox.claim/task.create clutter,
        // while runtime authorization still accepts legacy `task.create` / `inbox.claim` aliases!
        let explicit_pol = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Explicit,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
        });
        for canonical in ["swarm.spawn", "swarm.send", "swarm.list", "swarm.read"] {
            assert!(
                explicit_pol.tools.iter().any(|t| t.name == canonical),
                "Explicit LLM schema must expose `{canonical}`"
            );
        }
        for hidden in ["task.create", "inbox.claim", "inbox.complete", "comm.send", "scope.status"] {
            assert!(
                !explicit_pol.tools.iter().any(|t| t.name == hidden),
                "Explicit LLM schema must hide legacy/clutter tool `{hidden}`"
            );
            assert!(
                explicit_pol.allowed_names.contains(&hidden),
                "Explicit runtime authorization must still permit legacy alias `{hidden}`"
            );
        }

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
