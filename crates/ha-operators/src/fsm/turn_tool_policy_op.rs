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

fn resolve_tool_surface(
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
    let &(_, profile, mask) = crate::table_rows::select(SURFACES, |row| row.0 == id)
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
        let &(_, code, description, may_fail) = crate::table_rows::select(Self::POLICY, |row| row.0 == self)
            .expect("every tool journal failure has a policy");
        (code, description, may_fail)
    }
}

/// Checks whether a tool-calling turn is still in the active `Running` FSM state.
pub fn tool_turn_still_running(current: &ha_types::TaskSnapshot) -> bool {
    super::classify_task_lifecycle_state(current) == super::TaskLifecycleState::Running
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
    let (profile, mask) = resolve_tool_surface(
        input.role,
        input.subagent_role,
        input.is_design_agent,
        !input.write_scope.is_empty(),
    );
    let allowed_names = authorized_tools_for_mask(mask);
    let model_visible = model_exposed_tools_for_mask(mask);
    let allow_ask_user = input.is_active_ceo_node && allowed_names.contains(&"ask.user");

    let definitions = core_tool_definitions();
    let tools = crate::table_rows::matching(&definitions, |t| {
            model_visible.contains(&t.name.as_str())
                && (input.is_active_ceo_node
                    || !lookup_op_contract(&t.name).is_some_and(|r| r.requires_active_ceo_node))
        })
        .cloned()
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
            use super::error_catalog::{format_agent_error, AgentErrorCode};
            use crate::table_rows::ordered;
            struct Facts {
                design: bool,
                writer: bool,
                in_scope: bool,
                listed: bool,
                excluded: bool,
                requires_ceo: bool,
                allow_ask_user: bool,
            }
            enum Action { Scope, Role, Allow }
            const AUTH: &[(fn(&Facts) -> bool, Action)] = &[
                (|f| f.design && f.writer && !f.in_scope, Action::Scope),
                (|f| !f.listed || f.excluded || (f.requires_ceo && !f.allow_ask_user), Action::Role),
                (|_| true, Action::Allow),
            ];
            let contract = lookup_op_contract(&call.name);
            let target = call.arguments.get("path").and_then(|v| v.as_str()).map(str::trim).unwrap_or("");
            let facts = Facts {
                design: policy.is_design_agent,
                writer: contract.is_some_and(|row| {
                    row.backend == ha_config::OpBackend::WorkspaceToolOp
                        && row.exec_class == ha_config::OpExecClass::Mutating
                        && row.roles.contains(RoleSurfaceMask::DESIGN_AUTHOR)
                }),
                in_scope: ordered(write_scope, |p| p == target).is_some(),
                listed: ordered(policy.allowed_names, |s| *s == call.name).is_some(),
                excluded: ordered(policy.denied_names, |s| *s == call.name).is_some(),
                requires_ceo: contract.is_some_and(|r| r.requires_active_ceo_node),
                allow_ask_user: policy.allow_ask_user,
            };
            let denial = match ordered(AUTH, |(guard, _)| guard(&facts)).expect("tool authorization").1 {
                Action::Allow => return (idx, TurnToolAuthDecision::Allowed(call.clone())),
                Action::Scope => format_agent_error(AgentErrorCode::DesignWriteScopeDenied,
                    &format!("工具 `{}` 尝试写入非授权路径；仅允许写入设计文档 {:?}", call.name, write_scope)),
                Action::Role => format_agent_error(AgentErrorCode::RoleToolNotAllowed,
                    &format!("工具白名单拒绝：当前角色不允许调用 `{}`；当前可用工具示例：{:?}",
                        call.name, &policy.allowed_names[..policy.allowed_names.len().min(16)])),
            };
            (idx, TurnToolAuthDecision::Denied(denied_result(call, &denial)))
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ToolBatchPlanRule {
    has_authorized: Option<bool>,
    multiple_calls: Option<bool>,
    all_pure_readonly: Option<bool>,
    mode: ha_types::ToolBatchExecutionMode,
}

// @table:decisions object=ToolBatchExecution module=turn_tool_policy_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const TOOL_BATCH_EXECUTION_TABLE: &[ToolBatchPlanRule] = &[
    ToolBatchPlanRule {
        has_authorized: Some(false),
        multiple_calls: None,
        all_pure_readonly: None,
        mode: ha_types::ToolBatchExecutionMode::AllDenied,
    },
    ToolBatchPlanRule {
        has_authorized: Some(true),
        multiple_calls: Some(true),
        all_pure_readonly: Some(true),
        mode: ha_types::ToolBatchExecutionMode::ParallelReadonly,
    },
    ToolBatchPlanRule {
        has_authorized: Some(true),
        multiple_calls: Some(false),
        all_pure_readonly: None,
        mode: ha_types::ToolBatchExecutionMode::Sequential,
    },
    ToolBatchPlanRule {
        has_authorized: Some(true),
        multiple_calls: Some(true),
        all_pure_readonly: Some(false),
        mode: ha_types::ToolBatchExecutionMode::Sequential,
    },
];

/// Pure table-driven batch execution planner operating ONLY on already-authorized tool calls.
pub fn plan_tool_batch_execution(
    authorized: &[(usize, ToolCall)],
) -> Result<ha_types::ToolBatchExecutionMode, String> {
    let has_authorized = !authorized.is_empty();
    let multiple_calls = authorized.len() > 1;
    let all_pure_readonly = has_authorized
        && authorized
            .iter()
            .all(|(_, call)| crate::tool_ops::is_pure_readonly_tool(&call.name));
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let row = appsdk_table_engine::find_rule(TOOL_BATCH_EXECUTION_TABLE, |r| {
        m(r.has_authorized, has_authorized)
            && m(r.multiple_calls, multiple_calls)
            && m(r.all_pure_readonly, all_pure_readonly)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "TOOL_BATCH_EXECUTION_TABLE matched no rule".to_string())?;
    Ok(row.mode)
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

        // The model can fetch message details and act on queue items. Aliases remain runtime-only.
        let explicit_pol = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Explicit,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
        });
        for canonical in ["swarm.spawn", "swarm.send", "swarm.list", "swarm.read",
                          "comm.inbox", "inbox.list", "inbox.claim", "inbox.complete"] {
            assert!(
                explicit_pol.tools.iter().any(|t| t.name == canonical),
                "Explicit LLM schema must expose `{canonical}`"
            );
        }
        for hidden in [
            "task.create",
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
