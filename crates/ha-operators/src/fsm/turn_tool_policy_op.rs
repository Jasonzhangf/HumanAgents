// @chip:circuit-pure
//! Pure Table-Driven Turn Tool Policy Projection (Zero Secondary `TOOL_POLICY_TABLE`).
//!
//! Projects role, subagent, and design-agent tool schemas and runtime call authorization
//! strictly from the global single-source `ha_config::OPERATION_CONTRACT_TABLE` (`RoleSurfaceMask`),
//! combined with `INTERACTION_DYNAMIC_WRITE_GATE_TABLE` for busy/idle adaptive routing on the
//! Project Interaction Agent (`ConsoleAgentRole::Explicit`).

use crate::tool_ops::{core_tool_definitions_for_mask_with_ceo, denied_result};
use ha_config::{authorized_tools_for_mask, lookup_op_contract, RoleSurfaceMask};
use ha_types::{ConsoleAgentRole, SubagentRole, ToolCall, ToolDefinition, ToolResult};

pub use ha_config::{
    TOOLS_DESIGN_AUTHOR as DESIGN_AUTHOR_ALLOWED_TOOLS,
    TOOLS_DESIGN_READONLY as DESIGN_READONLY_ALLOWED_TOOLS,
};

const WORKSPACE_MUTATING_FILE_TOOLS: &[&str] = &[
    "write_file",
    "file.write",
    "edit_file",
    "file.edit",
    "fs.multi_edit",
    "fs.regex_replace",
    "apply_patch",
];

#[derive(Clone, Copy)]
struct InteractionWriteGateRule {
    is_interaction_role: bool,
    project_has_inflight_execution: Option<bool>,
    denied_names: &'static [&'static str],
    forbid_high_risk_writes: bool,
}

// @table:permissions object=InteractionDynamicWriteGate module=turn_tool_policy_op
// Mutually-exclusive total partition evaluated via appsdk_table_engine::find_rule (Mode::Unique):
// 1. Non-Interaction roles (`Ceo`, `Implicit`, `Worker`, `Reviewer`, `Design*`, etc.): governed by RoleSurfaceMask.
// 2. Project Interaction Agent (`Explicit`) while project has in-flight parallel execution tasks:
//    retains a static LLM `tools` schema across idle/busy transitions to preserve byte-0 KV cache,
//    while physically blocking `write_file`/`edit_file` in `authorize_turn_tool_calls` (`Action::BusyRouterDenyWrite`).
// 3. Project Interaction Agent (`Explicit`) while project is idle (zero in-flight background execution):
//    permits direct low-risk micro-edits in 1 hop, while denying direct edits to high-risk surfaces.
const INTERACTION_DYNAMIC_WRITE_GATE_TABLE: &[InteractionWriteGateRule] = &[
    InteractionWriteGateRule {
        is_interaction_role: false,
        project_has_inflight_execution: None,
        denied_names: &[],
        forbid_high_risk_writes: false,
    },
    InteractionWriteGateRule {
        is_interaction_role: true,
        project_has_inflight_execution: Some(true),
        denied_names: WORKSPACE_MUTATING_FILE_TOOLS,
        forbid_high_risk_writes: true,
    },
    InteractionWriteGateRule {
        is_interaction_role: true,
        project_has_inflight_execution: Some(false),
        denied_names: &[],
        forbid_high_risk_writes: true,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolPolicyProfile {
    DesignAuthor,
    DesignReadOnly,
    AuditorSubagent,
    ReviewerSubagent,
    StandardRole,
}

pub fn resolve_tool_surface(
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
        (
            Role::TechMasterRole,
            Profile::StandardRole,
            Mask::TECH_MASTER,
        ),
        (Role::Worker, Profile::StandardRole, Mask::SUB_WORKER),
        (
            Role::TechMasterSubagent,
            Profile::StandardRole,
            Mask::SUB_TECH_MASTER,
        ),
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
    let &(_, profile, mask) = appsdk_table_engine::find_rule(SURFACES, |row| row.0 == id)
        .expect("unique table rule")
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
    pub project_has_inflight_execution: bool,
}

#[derive(Debug, Clone)]
pub struct TurnToolPolicy {
    pub profile: ToolPolicyProfile,
    pub allowed_names: &'static [&'static str],
    pub denied_names: &'static [&'static str],
    pub forbid_high_risk_writes: bool,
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
        let &(_, code, description, may_fail) =
            appsdk_table_engine::find_rule(Self::POLICY, |row| row.0 == self)
                .expect("unique table rule")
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
        project_has_inflight_execution: false,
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
    let is_interaction_role = input.role == ConsoleAgentRole::Explicit
        && !input.is_design_agent
        && input.subagent_role.is_none();
    let gate = appsdk_table_engine::find_rule(INTERACTION_DYNAMIC_WRITE_GATE_TABLE, |r| {
        r.is_interaction_role == is_interaction_role
            && r.project_has_inflight_execution
                .is_none_or(|b| b == input.project_has_inflight_execution)
    })
    .expect("INTERACTION_DYNAMIC_WRITE_GATE_TABLE is mutually exclusive")
    .expect("INTERACTION_DYNAMIC_WRITE_GATE_TABLE is total");

    let allowed_names = authorized_tools_for_mask(mask);
    let allow_ask_user = input.is_active_ceo_node && allowed_names.contains(&"ask.user");

    // Keep model-exposed Layer-1 hot `tools` schema static across idle/busy `Explicit` turns
    // to preserve byte-0 KV cache; busy-mode write prohibition (`gate.denied_names`) is enforced
    // physically by `authorize_turn_tool_calls` (`Action::BusyRouterDenyWrite`).
    let tools = core_tool_definitions_for_mask_with_ceo(mask, input.is_active_ceo_node);

    TurnToolPolicy {
        profile,
        allowed_names,
        denied_names: gate.denied_names,
        forbid_high_risk_writes: gate.forbid_high_risk_writes,
        is_design_agent: input.is_design_agent,
        is_reviewer_subagent: profile == ToolPolicyProfile::ReviewerSubagent,
        is_auditor_subagent: profile == ToolPolicyProfile::AuditorSubagent,
        allow_ask_user,
        tools,
    }
}

/// Unwraps a Layer-2 `tool.call(name, arguments)` envelope AND lowers any high-density
/// action-muxed operator (`fs.op`, `swarm.op`, `task.op`, etc.) into its canonical target `ToolCall`
/// BEFORE role budget, authorization, and sandbox gates run.
pub fn unwrap_meta_tool_call(call: &ToolCall) -> Result<ToolCall, ToolResult> {
    let Some(()) = (call.name == "tool.call").then_some(()) else {
        return crate::tool_ops::vdag_op::lower_high_density_tool_call(call);
    };
    let target = call
        .arguments
        .get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| denied_result(call, "tool.call requires a non-empty string `name`"))?;
    let target = target
        .split_once(':')
        .filter(|(grp, rest)| !rest.is_empty() && ha_config::lookup_tool_group_by_code(grp).is_some())
        .map(|(_, rest)| rest)
        .unwrap_or(target);
    let Some(()) = (target != "tool.call").then_some(()) else {
        return Err(denied_result(call, "recursive `tool.call` is forbidden"));
    };
    let raw_arguments = call.arguments.get("arguments");
    let malformed = raw_arguments.is_some_and(|value| !value.is_null() && !value.is_object());
    let Some(()) = (!malformed).then_some(()) else {
        return Err(denied_result(
            call,
            "tool.call `arguments` must be a JSON object when provided",
        ));
    };
    let arguments = raw_arguments
        .and_then(serde_json::Value::as_object)
        .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    let unwrapped = ToolCall {
        call_id: call.call_id.clone(),
        name: target.to_string(),
        arguments,
    };
    crate::tool_ops::vdag_op::lower_high_density_tool_call(&unwrapped)
}

fn suggest_allowed_tool_for_unknown<'a>(
    raw_name: &str,
    allowed_names: &[&'a str],
) -> Option<&'a str> {
    let stripped = raw_name
        .split_once('.')
        .map(|(_, rest)| rest)
        .filter(|rest| !rest.is_empty());
    let normalized_full = raw_name.replace('_', ".");
    let normalized_stripped = stripped.map(|s| s.replace('_', "."));
    let candidates: Vec<&str> = [
        stripped,
        Some(normalized_full.as_str()),
        normalized_stripped.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect();
    candidates
        .into_iter()
        .find_map(|cand| allowed_names.iter().copied().find(|allowed| *allowed == cand))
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
            struct Facts {
                design: bool,
                writer: bool,
                in_scope: bool,
                known_tool: bool,
                listed: bool,
                excluded: bool,
                requires_ceo: bool,
                allow_ask_user: bool,
                forbid_high_risk_writes: bool,
                file_writer: bool,
                touches_high_risk: bool,
            }
            #[derive(Clone, Copy, PartialEq, Eq)]
            enum Action {
                Scope,
                UnknownTool,
                BusyRouterDenyWrite,
                HighRiskSurface,
                Role,
                Allow,
            }
            const AUTH: &[(fn(&Facts) -> bool, Action)] = &[
                (|f| f.design && f.writer && !f.in_scope, Action::Scope),
                (|f| !f.known_tool, Action::UnknownTool),
                (
                    |f| f.forbid_high_risk_writes && f.excluded && f.file_writer,
                    Action::BusyRouterDenyWrite,
                ),
                (
                    |f| !f.listed || f.excluded || (f.requires_ceo && !f.allow_ask_user),
                    Action::Role,
                ),
                (
                    |f| f.forbid_high_risk_writes && f.file_writer && f.touches_high_risk,
                    Action::HighRiskSurface,
                ),
                (|_| true, Action::Allow),
            ];
            let contract = lookup_op_contract(&call.name);
            let write_paths = crate::tool_ops::vdag_op::collect_mutating_file_paths(call);
            let target = write_paths.first().copied().unwrap_or("");
            let file_writer = WORKSPACE_MUTATING_FILE_TOOLS.contains(&call.name.as_str());
            let in_scope = !write_paths.is_empty()
                && write_paths
                    .iter()
                    .all(|tp| write_scope.iter().any(|p| p == tp));
            let high_risk_target = write_paths
                .iter()
                .copied()
                .find(|tp| crate::review_op::path_is_high_risk_review_surface(tp));
            let target = high_risk_target.unwrap_or(target);
            let listed = policy.allowed_names.contains(&call.name.as_str());
            let facts = Facts {
                design: policy.is_design_agent,
                writer: contract.is_some_and(|row| {
                    row.backend == ha_config::OpBackend::WorkspaceToolOp
                        && row.exec_class == ha_config::OpExecClass::Mutating
                        && row.roles.contains(RoleSurfaceMask::DESIGN_AUTHOR)
                }),
                in_scope,
                known_tool: contract.is_some() || listed,
                listed,
                excluded: policy.denied_names.contains(&call.name.as_str()),
                requires_ceo: contract.is_some_and(|r| r.requires_active_ceo_node),
                allow_ask_user: policy.allow_ask_user,
                forbid_high_risk_writes: policy.forbid_high_risk_writes,
                file_writer,
                touches_high_risk: file_writer && high_risk_target.is_some(),
            };
            let action = appsdk_table_engine::decide(
                &(AUTH).iter().collect::<Vec<_>>(),
                appsdk_table_engine::Mode::Ordered,
                |__r| {
                    let (guard, _) = *__r;
                    guard(&facts)
                },
                |__r| Ok(*__r),
            )
            .ok()
            .and_then(|__v| __v.into_iter().next())
            .expect("tool authorization")
            .1;
            let Some(()) = (!(action == Action::Allow)).then_some(()) else {
                return (idx, TurnToolAuthDecision::Allowed(call.clone()));
            };
            let denial = (action == Action::Allow)
                .then(String::new)
                .or_else(|| {
                    (action == Action::Scope).then(|| {
                        format_agent_error(
                            AgentErrorCode::DesignWriteScopeDenied,
                            &format!(
                                "工具 `{}` 尝试写入非授权路径；仅允许写入设计文档 {:?}",
                                call.name, write_scope
                            ),
                        )
                    })
                })
                .or_else(|| {
                    (action == Action::UnknownTool).then(|| {
                        let msg = suggest_allowed_tool_for_unknown(&call.name, &policy.allowed_names)
                            .map(|suggested| {
                                format!(
                                    "未找到工具 `{}`（请勿拼接分组前缀；当前角色已开放 `{}`，请直接调用 `{}`）",
                                    call.name, suggested, suggested
                                )
                            })
                            .unwrap_or_else(|| {
                                format!(
                                    "未找到工具 `{}`（该工具名不存在，并非角色权限拒绝）；请用 `tool.help` 核对工具名；当前可用工具示例：{:?}",
                                    call.name,
                                    &policy.allowed_names[..policy.allowed_names.len().min(16)]
                                )
                            });
                        format_agent_error(AgentErrorCode::InvalidInput, &msg)
                    })
                })
                .or_else(|| {
                    (action == Action::BusyRouterDenyWrite).then(|| {
                        format_agent_error(
                            AgentErrorCode::RoleToolNotAllowed,
                            &format!(
                                "并发路由门控拒绝：当前项目已有在途后台任务执行中，交互 Agent 禁止直接调用 `{}` 改写工作区文件以防阻塞并发交互或与后台任务产生写冲突；请通过 `swarm.spawn`（省略 role）将修改需求交给隐式编排 Agent（`<projectId>:implicit`）并行处理，并立即 `turn.end` 释放前台。",
                                call.name
                            ),
                        )
                    })
                })
                .or_else(|| {
                    (action == Action::HighRiskSurface).then(|| {
                        format_agent_error(
                            AgentErrorCode::RoleToolNotAllowed,
                            &format!(
                                "高风险面直改门控拒绝：目标路径 `{target}` 触及芯片/规则表/存储/安全权限/OTA/构建清单等 L2 高风险面，交互 Agent 禁止原地直改；请建档并通过 `swarm.spawn` 移交 `<projectId>:implicit` 走完整验证与独立 Reviewer 流程。"
                            ),
                        )
                    })
                })
                .or_else(|| {
                    (action == Action::Role).then(|| {
                        format_agent_error(
                            AgentErrorCode::RoleToolNotAllowed,
                            &format!(
                                "工具白名单拒绝：当前角色不允许调用 `{}`；当前可用工具示例：{:?}",
                                call.name,
                                &policy.allowed_names[..policy.allowed_names.len().min(16)]
                            ),
                        )
                    })
                })
                .unwrap_or_default();
            (idx, TurnToolAuthDecision::Denied(denied_result(call, &denial)))
        })
        .collect()
}

/// Pure table-driven batch execution planner operating ONLY on already-authorized tool calls.
pub fn plan_tool_batch_execution(
    authorized: &[(usize, ToolCall)],
) -> Result<ha_types::ToolBatchExecutionMode, String> {
    #[derive(Clone, Copy)]
    struct BatchModeRule {
        has_authorized: Option<bool>,
        multiple_calls: Option<bool>,
        all_readonly: Option<bool>,
        mode: ha_types::ToolBatchExecutionMode,
    }
    const TOOL_BATCH_MODE_TABLE: &[BatchModeRule] = &[
        BatchModeRule {
            has_authorized: Some(false),
            multiple_calls: None,
            all_readonly: None,
            mode: ha_types::ToolBatchExecutionMode::AllDenied,
        },
        BatchModeRule {
            has_authorized: Some(true),
            multiple_calls: Some(false),
            all_readonly: None,
            mode: ha_types::ToolBatchExecutionMode::Sequential,
        },
        BatchModeRule {
            has_authorized: Some(true),
            multiple_calls: Some(true),
            all_readonly: Some(true),
            mode: ha_types::ToolBatchExecutionMode::ParallelReadonly,
        },
        BatchModeRule {
            has_authorized: Some(true),
            multiple_calls: Some(true),
            all_readonly: Some(false),
            mode: ha_types::ToolBatchExecutionMode::Sequential,
        },
    ];
    let has_authorized = !authorized.is_empty();
    let multiple_calls = authorized.len() > 1;
    let all_readonly = authorized
        .iter()
        .all(|(_, call)| crate::tool_ops::is_pure_readonly_tool(&call.name));
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(TOOL_BATCH_MODE_TABLE, |r| {
        m(r.has_authorized, has_authorized)
            && m(r.multiple_calls, multiple_calls)
            && m(r.all_readonly, all_readonly)
    })
    .map_err(str::to_string)?
    .map(|r| r.mode)
    .ok_or_else(|| "TOOL_BATCH_MODE_TABLE matched no rule".to_string())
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
            project_has_inflight_execution: false,
        });
        assert_eq!(design_ro.profile, ToolPolicyProfile::DesignReadOnly);
        let design_ro_fs = design_ro
            .tools
            .iter()
            .find(|t| t.name == "fs.op")
            .expect("fs.op exposed to DesignReadOnly");
        assert!(design_ro_fs.parameters["properties"].get("content").is_none());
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
            project_has_inflight_execution: false,
        });
        assert_eq!(design_author.profile, ToolPolicyProfile::DesignAuthor);
        let design_author_fs = design_author
            .tools
            .iter()
            .find(|t| t.name == "fs.op")
            .expect("fs.op exposed to DesignAuthor");
        assert!(design_author_fs.parameters["properties"].get("content").is_some());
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

        // Idle Interaction Agent (`Explicit`, `project_has_inflight_execution == false`) gets the
        // converged 13 high-density L1 tools directly, while granular legacy tools remain
        // authorized via `allowed_names` / `tool.call` and discoverable via `edge.op(action="tool_help")`.
        let explicit_idle = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Explicit,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
            project_has_inflight_execution: false,
        });
        assert_eq!(explicit_idle.tools.len(), 13);
        for hot in [
            "fs.op",
            "code.op",
            "exec.op",
            "swarm.op",
            "task.op",
            "user.op",
            "escalate.op",
            "checkpoint.op",
            "ledger.op",
            "schedule.op",
            "edge.op",
            "turn.end",
            "vdag.exec",
        ] {
            assert!(
                explicit_idle.tools.iter().any(|t| t.name == hot),
                "Idle Interaction Agent L1 schema must expose `{hot}`"
            );
        }
        for cold in [
            "tool.help",
            "tool.call",
            "comm.inbox",
            "inbox.list",
            "bug.search",
            "write_file",
            "edit_file",
        ] {
            assert!(
                !explicit_idle.tools.iter().any(|t| t.name == cold),
                "Granular tool `{cold}` must stay out of converged Explicit L1 schema"
            );
            assert!(
                explicit_idle.allowed_names.contains(&cold),
                "Granular tool `{cold}` must remain authorized for Explicit runtime dispatch"
            );
        }
        let idle_write_decisions = authorize_turn_tool_calls(
            &[
                ToolCall {
                    call_id: "low-risk".into(),
                    name: "edit_file".into(),
                    arguments: args("path", "docs/ui/app.js"),
                },
                ToolCall {
                    call_id: "high-risk".into(),
                    name: "edit_file".into(),
                    arguments: args("path", "crates/ha-config/src/op_contract_table.rs"),
                },
            ],
            &explicit_idle,
            &[],
        );
        assert!(matches!(
            idle_write_decisions[0].1,
            TurnToolAuthDecision::Allowed(_)
        ));
        assert!(matches!(
            idle_write_decisions[1].1,
            TurnToolAuthDecision::Denied(_)
        ));

        // Busy Interaction Agent (`project_has_inflight_execution == true`) keeps a static LLM
        // `tools` schema matching `explicit_idle` to preserve byte-0 KV cache, while physically
        // blocking workspace file writes in runtime tool authorization (`Action::BusyRouterDenyWrite`).
        let explicit_busy = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Explicit,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
            project_has_inflight_execution: true,
        });
        assert_eq!(explicit_busy.tools, explicit_idle.tools);
        let busy_write_dec = authorize_turn_tool_calls(
            &[ToolCall {
                call_id: "busy-edit".into(),
                name: "edit_file".into(),
                arguments: args("path", "docs/ui/app.js"),
            }],
            &explicit_busy,
            &[],
        );
        assert!(matches!(
            busy_write_dec[0].1,
            TurnToolAuthDecision::Denied(_)
        ));

        for hidden in [
            "task.create",
            "comm.send",
            "scope.status",
            "inbox.claim",
            "inbox.complete",
        ] {
            assert!(
                !explicit_idle.tools.iter().any(|t| t.name == hidden),
                "Interaction Agent LLM schema must hide legacy/clutter tool `{hidden}`"
            );
            assert!(
                explicit_idle.allowed_names.contains(&hidden),
                "Interaction Agent runtime authorization must still permit legacy alias `{hidden}`"
            );
        }

        let remote_explicit = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Explicit,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: false,
            project_has_inflight_execution: false,
        });
        let lowered_remote_ask = unwrap_meta_tool_call(&ToolCall {
            call_id: "u1".into(),
            name: "user.op".into(),
            arguments: [
                ("action".into(), json!("ask")),
                ("question".into(), json!("hi")),
                ("options".into(), json!(["ok"])),
            ]
            .into_iter()
            .collect(),
        })
        .expect("user.op(action=ask) lowers to ask.user");
        let remote_dec = authorize_turn_tool_calls(&[lowered_remote_ask], &remote_explicit, &[]);
        assert!(matches!(remote_dec[0].1, TurnToolAuthDecision::Denied(_)));

        let reviewer = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Implicit,
            subagent_role: Some(SubagentRole::Reviewer),
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
            project_has_inflight_execution: false,
        });
        assert_eq!(reviewer.profile, ToolPolicyProfile::ReviewerSubagent);
        assert!(!reviewer.tools.iter().any(|t| t.name == "user.op"));
        let rev_fs = reviewer.tools.iter().find(|t| t.name == "fs.op").unwrap();
        assert!(rev_fs.parameters["properties"].get("content").is_none());

        // Per-role tool & param isolation: Implicit gets write fields on `fs.op` for L0 solo direct
        // execution even when project_has_inflight_execution == true, while never seeing `user.op` or `userReply`.
        let implicit_busy = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Implicit,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
            project_has_inflight_execution: true,
        });
        let implicit_tools = &implicit_busy.tools;
        let implicit_fs = implicit_tools.iter().find(|t| t.name == "fs.op").unwrap();
        assert!(implicit_fs.parameters["properties"].get("content").is_some());
        assert!(implicit_fs.parameters["properties"].get("edits").is_some());
        assert!(!implicit_tools.iter().any(|t| t.name == "user.op"));
        let implicit_task_op = implicit_tools.iter().find(|t| t.name == "task.op").unwrap();
        assert!(implicit_task_op.parameters["properties"].get("userReply").is_none());
        let implicit_turn_end = implicit_tools
            .iter()
            .find(|t| t.name == "turn.end")
            .unwrap();
        let implicit_te_props = implicit_turn_end.parameters["properties"]
            .as_object()
            .unwrap();
        assert!(!implicit_te_props.contains_key("userSummary"));
        assert!(!implicit_te_props.contains_key("verdict"));
        assert!(!implicit_te_props.contains_key("reportPath"));

        let reviewer_turn_end = reviewer
            .tools
            .iter()
            .find(|t| t.name == "turn.end")
            .unwrap();
        let reviewer_te_props = reviewer_turn_end.parameters["properties"]
            .as_object()
            .unwrap();
        assert!(reviewer_te_props.contains_key("verdict"));
        assert!(reviewer_te_props.contains_key("reportPath"));
        assert!(!reviewer_te_props.contains_key("userSummary"));
        let reviewer_task_op = reviewer.tools.iter().find(|t| t.name == "task.op").unwrap();
        assert!(reviewer_task_op.parameters["properties"].get("content").is_some());
        assert!(reviewer_task_op.parameters["properties"].get("userReply").is_none());

        // Global CEO remains strictly read-only coordinator (no write fields on fs.op)
        let ceo_tools = resolve_role_tool_definitions(ConsoleAgentRole::Ceo, None);
        let ceo_fs = ceo_tools.iter().find(|t| t.name == "fs.op").unwrap();
        assert!(ceo_fs.parameters["properties"].get("content").is_none());
        assert!(ceo_fs.parameters["properties"].get("edits").is_none());

        for mgr_role in [ConsoleAgentRole::Explicit, ConsoleAgentRole::Ceo] {
            let mgr_tools = resolve_role_tool_definitions(mgr_role, None);
            assert!(mgr_tools.iter().any(|t| t.name == "user.op"));
            let tc = mgr_tools.iter().find(|t| t.name == "task.op").unwrap();
            assert!(tc.parameters["properties"].get("userReply").is_some());
            let te = mgr_tools.iter().find(|t| t.name == "turn.end").unwrap();
            assert!(te.parameters["properties"].get("userSummary").is_some());
            assert!(te.parameters["properties"].get("verdict").is_none());
            assert!(te.parameters["properties"].get("reportPath").is_none());
        }
    }

    #[test]
    fn layer1_tool_budget_and_meta_tool_unwrap_enforced() {
        let cases: &[(
            RoleSurfaceMask,
            ConsoleAgentRole,
            Option<SubagentRole>,
            bool,
            &[String],
        )] = &[
            (
                RoleSurfaceMask::CEO,
                ConsoleAgentRole::Ceo,
                None,
                false,
                &[],
            ),
            (
                RoleSurfaceMask::EXPLICIT,
                ConsoleAgentRole::Explicit,
                None,
                false,
                &[],
            ),
            (
                RoleSurfaceMask::PATROL,
                ConsoleAgentRole::Patrol,
                None,
                false,
                &[],
            ),
            (
                RoleSurfaceMask::IMPLICIT,
                ConsoleAgentRole::Implicit,
                None,
                false,
                &[],
            ),
            (
                RoleSurfaceMask::MEMORY,
                ConsoleAgentRole::Memory,
                None,
                false,
                &[],
            ),
            (
                RoleSurfaceMask::AUDITOR,
                ConsoleAgentRole::Auditor,
                None,
                false,
                &[],
            ),
            (
                RoleSurfaceMask::TECH_MASTER,
                ConsoleAgentRole::TechMaster,
                None,
                false,
                &[],
            ),
            (
                RoleSurfaceMask::SUB_REVIEWER,
                ConsoleAgentRole::Implicit,
                Some(SubagentRole::Reviewer),
                false,
                &[],
            ),
            (
                RoleSurfaceMask::SUB_AUDITOR,
                ConsoleAgentRole::Implicit,
                Some(SubagentRole::Auditor),
                false,
                &[],
            ),
            (
                RoleSurfaceMask::SUB_WORKER,
                ConsoleAgentRole::Implicit,
                Some(SubagentRole::Worker),
                false,
                &[],
            ),
            (
                RoleSurfaceMask::SUB_TECH_MASTER,
                ConsoleAgentRole::Implicit,
                Some(SubagentRole::TechMaster),
                false,
                &[],
            ),
        ];
        let scope = vec!["docs/design.md".to_string()];

        let mut over_budget = Vec::new();
        for row in ha_config::ROLE_TOOL_SURFACE_BUDGET_TABLE {
            let policy = if row.mask == RoleSurfaceMask::DESIGN_AUTHOR {
                resolve_turn_tool_policy(&TurnToolPolicyInput {
                    role: ConsoleAgentRole::Implicit,
                    subagent_role: None,
                    is_design_agent: true,
                    write_scope: &scope,
                    is_active_ceo_node: true,
                    project_has_inflight_execution: false,
                })
            } else if row.mask == RoleSurfaceMask::DESIGN_READONLY {
                resolve_turn_tool_policy(&TurnToolPolicyInput {
                    role: ConsoleAgentRole::Implicit,
                    subagent_role: None,
                    is_design_agent: true,
                    write_scope: &[],
                    is_active_ceo_node: true,
                    project_has_inflight_execution: false,
                })
            } else {
                let &(_, role, sub, design, ws) = cases
                    .iter()
                    .find(|c| c.0 == row.mask)
                    .expect("budget row mapped to test case");
                resolve_turn_tool_policy(&TurnToolPolicyInput {
                    role,
                    subagent_role: sub,
                    is_design_agent: design,
                    write_scope: ws,
                    is_active_ceo_node: true,
                    project_has_inflight_execution: false,
                })
            };
            let tokens = crate::wasm_chips::budget::estimate_tools_tokens_wasm(&policy.tools)
                .expect("token estimator succeeds");
            println!(
                "L1 toolsTokens {:15}: {:4} / {} ({} hot tools)",
                row.name,
                tokens,
                row.max_l1_tokens,
                policy.tools.len()
            );
            if tokens > row.max_l1_tokens || tokens > 2_000 {
                over_budget.push(format!("{}: {}/{}", row.name, tokens, row.max_l1_tokens));
            }
            assert!(
                policy.tools.len() <= 13,
                "role `{}` must expose at most 13 high-density tools, got {}",
                row.name,
                policy.tools.len()
            );
            for universal in ["fs.op", "code.op", "task.op", "edge.op", "turn.end", "vdag.exec"] {
                assert!(
                    policy.tools.iter().any(|t| t.name == universal),
                    "role `{}` must expose `{universal}` in converged L1 surface",
                    row.name
                );
            }
        }
        assert!(
            over_budget.is_empty(),
            "roles exceeded Layer-1 toolsTokens ceiling: {:?}",
            over_budget
        );

        // Verify legacy meta-tool unwrapping AND high-density mux lowering share identical busy-write gates.
        let mut ok_args = BTreeMap::new();
        ok_args.insert("name".into(), json!("edit_file"));
        ok_args.insert("arguments".into(), json!({ "path": "docs/ui/app.js" }));
        let unwrapped = unwrap_meta_tool_call(&ToolCall {
            call_id: "m1".into(),
            name: "tool.call".into(),
            arguments: ok_args,
        })
        .expect("valid tool.call unwraps");
        assert_eq!(unwrapped.name, "edit_file");
        assert_eq!(
            unwrapped.arguments.get("path"),
            Some(&json!("docs/ui/app.js"))
        );

        let lowered_fs = unwrap_meta_tool_call(&ToolCall {
            call_id: "hd1".into(),
            name: "fs.op".into(),
            arguments: [
                ("action".into(), json!("multi_edit")),
                ("path".into(), json!("docs/ui/app.js")),
                (
                    "edits".into(),
                    json!([{ "oldText": "a", "newText": "b" }]),
                ),
            ]
            .into_iter()
            .collect(),
        })
        .expect("valid fs.op(multi_edit) lowers");
        assert_eq!(lowered_fs.name, "fs.multi_edit");

        let explicit_busy = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role: ConsoleAgentRole::Explicit,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
            project_has_inflight_execution: true,
        });
        let busy_dec = authorize_turn_tool_calls(&[unwrapped, lowered_fs], &explicit_busy, &[]);
        assert!(matches!(busy_dec[0].1, TurnToolAuthDecision::Denied(_)));
        assert!(matches!(busy_dec[1].1, TurnToolAuthDecision::Denied(_)));

        assert!(unwrap_meta_tool_call(&ToolCall {
            call_id: "m2".into(),
            name: "tool.call".into(),
            arguments: BTreeMap::new(),
        })
        .is_err());

        let mut rec_args = BTreeMap::new();
        rec_args.insert("name".into(), json!("tool.call"));
        assert!(unwrap_meta_tool_call(&ToolCall {
            call_id: "m3".into(),
            name: "tool.call".into(),
            arguments: rec_args,
        })
        .is_err());

        let mut bad_args = BTreeMap::new();
        bad_args.insert("name".into(), json!("bug.search"));
        bad_args.insert("arguments".into(), json!("not-an-object"));
        assert!(unwrap_meta_tool_call(&ToolCall {
            call_id: "m4".into(),
            name: "tool.call".into(),
            arguments: bad_args,
        })
        .is_err());
    }

    #[test]
    fn unwrap_meta_tool_call_normalizes_known_tool_group_prefix() {
        let mut ws_args = BTreeMap::new();
        ws_args.insert("name".into(), json!("workspace:exec.status"));
        ws_args.insert("arguments".into(), json!({ "jobId": "exec-1" }));
        let unwrapped_ws = unwrap_meta_tool_call(&ToolCall {
            call_id: "p1".into(),
            name: "tool.call".into(),
            arguments: ws_args,
        })
        .expect("workspace prefix should unwrap");
        assert_eq!(unwrapped_ws.name, "exec.status");

        let mut ap_args = BTreeMap::new();
        ap_args.insert("name".into(), json!("approval:ask.agent"));
        ap_args.insert("arguments".into(), json!({ "question": "ok?" }));
        let unwrapped_ap = unwrap_meta_tool_call(&ToolCall {
            call_id: "p2".into(),
            name: "tool.call".into(),
            arguments: ap_args,
        })
        .expect("approval prefix should unwrap");
        assert_eq!(unwrapped_ap.name, "ask.agent");

        let mut unknown_args = BTreeMap::new();
        unknown_args.insert("name".into(), json!("bogus:foo"));
        let unwrapped_unknown = unwrap_meta_tool_call(&ToolCall {
            call_id: "p3".into(),
            name: "tool.call".into(),
            arguments: unknown_args,
        })
        .expect("unknown prefix stays unchanged for downstream denial");
        assert_eq!(unwrapped_unknown.name, "bogus:foo");

        let mut rec_args = BTreeMap::new();
        rec_args.insert("name".into(), json!("tool.call"));
        assert!(unwrap_meta_tool_call(&ToolCall {
            call_id: "p4".into(),
            name: "tool.call".into(),
            arguments: rec_args,
        })
        .is_err());
    }
}
