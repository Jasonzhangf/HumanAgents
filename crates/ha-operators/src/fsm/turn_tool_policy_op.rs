//! Pure Table-Driven Turn Tool Policy Projection (Zero Secondary `TOOL_POLICY_TABLE`).
//!
//! Projects role, subagent, and design-agent tool schemas and runtime call authorization
//! strictly from the global single-source `ha_config::OPERATION_CONTRACT_TABLE` (`RoleSurfaceMask`).

use super::EnabledOp;
use crate::tool_ops::{core_tool_definitions, denied_result};
use ha_config::{
    authorized_tools_for_mask, lookup_op_contract, model_exposed_tools_for_mask, RoleSurfaceMask,
};
use ha_types::{ConsoleAgentRole, SubagentRole, ToolCall, ToolDefinition, ToolResult};

pub use ha_config::{
    TOOLS_DESIGN_AUTHOR as DESIGN_AUTHOR_ALLOWED_TOOLS,
    TOOLS_DESIGN_READONLY as DESIGN_READONLY_ALLOWED_TOOLS,
};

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
    use super::RoleProfileId as Role;
    use RoleSurfaceMask as Mask;
    use ToolPolicyProfile as Profile;

    const SURFACES: &[(Role, Profile, Mask)] = &[
        (Role::Ceo, Profile::StandardRole, Mask::CEO),
        (Role::Explicit, Profile::StandardRole, Mask::EXPLICIT),
        (Role::Implicit, Profile::StandardRole, Mask::IMPLICIT),
        (Role::Patrol, Profile::StandardRole, Mask::PATROL),
        (Role::Memory, Profile::StandardRole, Mask::MEMORY),
        (Role::AuditorRole, Profile::StandardRole, Mask::AUDITOR),
        (Role::Worker, Profile::StandardRole, Mask::SUB_WORKER),
        (Role::Planner, Profile::PlannerSubagent, Mask::SUB_PLANNER),
        (
            Role::Reviewer,
            Profile::ReviewerSubagent,
            Mask::SUB_REVIEWER,
        ),
        (
            Role::AuditorSubagent,
            Profile::AuditorSubagent,
            Mask::SUB_AUDITOR,
        ),
        (
            Role::DesignAuthor,
            Profile::DesignAuthor,
            Mask::DESIGN_AUTHOR,
        ),
        (
            Role::DesignReadOnly,
            Profile::DesignReadOnly,
            Mask::DESIGN_READONLY,
        ),
    ];
    let id = super::resolve_role_profile_id(role, subagent_role, is_design_agent, has_write_scope);
    let &(_, profile, mask) = SURFACES
        .iter()
        .find(|row| row.0 == id)
        .expect("each role profile has a tool contract surface");
    (profile, mask)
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolJournalFailure {
    Call,
    Result,
    TaskFailure,
}

impl ToolJournalFailure {
    // @table:decisions object=ToolJournalFailure module=ha_operators
    const POLICY: &[(Self, &'static str, &'static str, bool)] = &[
        (
            Self::Call,
            "tool.call.write_failed",
            "工具调用未记入账本，已停止执行",
            true,
        ),
        (
            Self::Result,
            "tool.result.write_failed",
            "工具结果未记入账本，已生效的操作不会撤销",
            true,
        ),
        (
            Self::TaskFailure,
            "task.failed.write_failed",
            "任务失败记录写入失败",
            false,
        ),
    ];

    pub fn policy(self) -> (&'static str, &'static str, bool) {
        let &(_, code, description, may_fail) = Self::POLICY
            .iter()
            .find(|row| row.0 == self)
            .expect("every tool journal failure has a policy");
        (code, description, may_fail)
    }
}

/// The caller has already fenced the turn's epoch and holder. A checkpoint
/// or a wait can release the lease without changing the epoch.
pub fn tool_turn_still_running(current: &ha_types::TaskSnapshot) -> bool {
    super::classify_task_lifecycle_state(current) == super::TaskLifecycleState::Running
        && current.active_lease.is_some()
}

/// Resolves model-visible `ToolDefinition`s directly from `OPERATION_CONTRACT_TABLE`.
pub fn resolve_role_tool_definitions(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
) -> Vec<ToolDefinition> {
    resolve_turn_tool_policy(&TurnToolPolicyInput {
        role,
        subagent_role,
        is_design_agent: false,
        write_scope: &[],
        is_active_ceo_node: true,
    })
    .tools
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
                    || !lookup_op_contract(&t.name).is_some_and(|r| r.requires_active_ceo_node))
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
            let contract = lookup_op_contract(&call.name);
            let design_write_blocked = policy.is_design_agent
                && contract.is_some_and(|row| {
                    row.backend == ha_config::OpBackend::WorkspaceToolOp
                        && row.exec_class == ha_config::OpExecClass::Mutating
                        && row.roles.contains(RoleSurfaceMask::DESIGN_AUTHOR)
                })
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
                    TurnToolAuthDecision::Denied(denied_result(
                        call,
                        &super::error_catalog::format_agent_error(
                            super::error_catalog::AgentErrorCode::DesignWriteScopeDenied,
                            &format!(
                                "工具 `{}` 尝试写入非授权路径；仅允许写入设计文档 {:?}",
                                call.name, write_scope
                            ),
                        ),
                    )),
                );
            }
            let denied_by_table = !policy.allowed_names.contains(&call.name.as_str())
                || policy.denied_names.contains(&call.name.as_str())
                || (!policy.allow_ask_user && contract.is_some_and(|r| r.requires_active_ceo_node));
            if denied_by_table {
                let allowed_preview: Vec<&str> =
                    policy.allowed_names.iter().copied().take(16).collect();
                return (
                    idx,
                    TurnToolAuthDecision::Denied(denied_result(
                        call,
                        &super::error_catalog::format_agent_error(
                            super::error_catalog::AgentErrorCode::RoleToolNotAllowed,
                            &format!(
                                "工具白名单拒绝：当前角色不允许调用 `{}`；当前可用工具示例：{:?}",
                                call.name, allowed_preview
                            ),
                        ),
                    )),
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
        for hidden in [
            "task.create",
            "inbox.claim",
            "inbox.complete",
            "comm.send",
            "scope.status",
        ] {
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
        assert!(!reviewer
            .tools
            .iter()
            .any(|t| t.name == "permission.request"));
    }
}
