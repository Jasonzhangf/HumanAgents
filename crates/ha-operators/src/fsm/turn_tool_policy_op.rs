//! Pure Turn Tool Policy Operator (Single Source of Truth for Role/Turn Tool Visibility & Authorization).
//!
//! Converges three previously diverged sites into ONE pure operator:
//! 1. Static/debug tool schema resolution (`resolve_tools_for_role` / `debug_context_projection`)
//! 2. Turn-entry tool list assembly (`run_live_turn` Design/remote-node filtering — fixed ONCE per turn to preserve KV Cache!)
//! 3. Runtime tool-call authorization (`authorize_turn_tool_call` in `tool_exec.rs`)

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
    pub allowed_names: &'static [&'static str],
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

/// Pure single source of truth for resolving role/subagent tool definitions (used by both live turns
/// and `debug_context_projection` so debug context never drifts from runtime execution).
/// When ownership has been handed back to `Explicit` or `Ceo` (e.g. orphan subagent review/closure),
/// `subagent_role` read-only restrictions MUST NOT strip `Explicit`/`Ceo` management tools.
pub fn resolve_role_tool_definitions(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
) -> Vec<ToolDefinition> {
    let effective_subagent = if matches!(role, ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit) {
        None
    } else {
        subagent_role
    };
    let allowed = effective_subagent
        .and_then(read_only_subagent_tools)
        .unwrap_or_else(|| default_allowed_tools(role));
    let is_reviewer = effective_subagent == Some(SubagentRole::Reviewer);
    let is_auditor = effective_subagent == Some(SubagentRole::Auditor);
    let tool_source_role = if matches!(
        effective_subagent,
        Some(SubagentRole::Auditor | SubagentRole::Reviewer | SubagentRole::Planner)
    ) {
        ConsoleAgentRole::Implicit
    } else {
        role
    };
    core_tool_definitions_for_role(tool_source_role)
        .into_iter()
        .filter(|t| allowed.contains(&t.name.as_str()))
        .filter(|t| {
            if is_auditor {
                !matches!(t.name.as_str(), "ask.agent" | "ask.user" | "permission.request")
            } else if is_reviewer {
                !matches!(t.name.as_str(), "ask.user" | "permission.request")
            } else {
                true
            }
        })
        .collect()
}

/// Pure single source of truth computed ONCE at turn entry (preserves upstream Prompt KV Cache!).
pub fn resolve_turn_tool_policy(input: &TurnToolPolicyInput<'_>) -> TurnToolPolicy {
    let is_design_agent = input.is_design_agent;
    let is_design_author = is_design_agent && !input.write_scope.is_empty();
    let effective_subagent = if matches!(input.role, ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit) {
        None
    } else {
        input.subagent_role
    };
    let is_reviewer_subagent = effective_subagent == Some(SubagentRole::Reviewer);
    let is_auditor_subagent = effective_subagent == Some(SubagentRole::Auditor);

    let allowed_names: &'static [&'static str] = if is_design_author {
        DESIGN_AUTHOR_ALLOWED_TOOLS
    } else if is_design_agent {
        DESIGN_READONLY_ALLOWED_TOOLS
    } else {
        effective_subagent
            .and_then(read_only_subagent_tools)
            .unwrap_or_else(|| default_allowed_tools(input.role))
    };

    let mut tools = if is_design_agent {
        core_tool_definitions_for_role(ConsoleAgentRole::Implicit)
            .into_iter()
            .filter(|t| allowed_names.contains(&t.name.as_str()))
            .collect()
    } else {
        resolve_role_tool_definitions(input.role, effective_subagent)
    };

    let allow_ask_user = input.is_active_ceo_node && !is_reviewer_subagent && !is_auditor_subagent;
    if !input.is_active_ceo_node {
        tools.retain(|t| t.name != "ask.user");
    }

    TurnToolPolicy {
        allowed_names,
        is_design_agent,
        is_reviewer_subagent,
        is_auditor_subagent,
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

/// Pure runtime tool-call authorization step executed BEFORE parallel/sequential batch planning.
/// Strictly matches `resolve_turn_tool_policy` so unauthorized tools can never reach executors.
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
                && matches!(
                    call.name.as_str(),
                    "write_file" | "edit_file" | "file.write" | "file.edit"
                )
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
                        output: format!(
                            "Design 模式写域保护：项目代码严格只读，仅允许写入/编辑共享设计文档 {:?}",
                            write_scope
                        ),
                        semantic: None,
                    }),
                );
            }
            let denied_by_role = !policy.allowed_names.contains(&call.name.as_str())
                || (policy.is_reviewer_subagent
                    && matches!(call.name.as_str(), "ask.user" | "permission.request"))
                || (policy.is_auditor_subagent
                    && matches!(
                        call.name.as_str(),
                        "ask.agent" | "ask.user" | "permission.request"
                    ))
                || (!policy.allow_ask_user && call.name == "ask.user");
            if denied_by_role {
                return (
                    idx,
                    TurnToolAuthDecision::Denied(ToolResult {
                        call_id: call.call_id.clone(),
                        name: call.name.clone(),
                        ok: false,
                        output: format!("工具白名单拒绝：当前角色不允许调用 `{}`。", call.name),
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
        // 1) Design readonly panelist: no write_file, even if emitted by model
        let design_ro = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Implicit,
            subagent_role: None,
            is_design_agent: true,
            write_scope: &[],
            is_active_ceo_node: true,
        });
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

        // 2) Design author: write_file allowed ONLY for exact write_scope path
        let scope = vec!["/tmp/design.md".to_string()];
        let design_author = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Implicit,
            subagent_role: None,
            is_design_agent: true,
            write_scope: &scope,
            is_active_ceo_node: true,
        });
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

        // 3) Remote node Explicit: ask.user stripped from both schema AND execution gate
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

        // 4) Reviewer subagent: ask.agent allowed, ask.user/permission.request denied
        let reviewer = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Implicit,
            subagent_role: Some(SubagentRole::Reviewer),
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
        });
        assert!(!reviewer.tools.iter().any(|t| t.name == "ask.user"));
        assert!(!reviewer.tools.iter().any(|t| t.name == "permission.request"));
    }
}
