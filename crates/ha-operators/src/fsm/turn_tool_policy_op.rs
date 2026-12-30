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

const MCP_DISABLED_MASKED_TOOLS: &[&str] = &[
    "mcp.call",
    "mcp.list_tools",
    "mcp.list_servers",
    "mcp.op",
];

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

    // Resolve role surface mask via table-driven 6-base-role + capability-overlay mapping.
    // Profile is derived strictly from the orthogonal base role + capability overlay flags.
    const SURFACES: &[(Role, Mask)] = &[
        (Role::Ceo, Mask::CEO),
        (Role::Explicit, Mask::EXPLICIT),
        (Role::Implicit, Mask::IMPLICIT),
        (Role::Worker, Mask::SUB_WORKER),
        (Role::TechMasterRole, Mask::TECH_MASTER),
        (Role::TechMasterSubagent, Mask::SUB_TECH_MASTER),
        (Role::AuditorRole, Mask::AUDITOR),
        (Role::Reviewer, Mask::SUB_REVIEWER),
        (Role::AuditorSubagent, Mask::SUB_AUDITOR),
        (Role::Patrol, Mask::PATROL),
        (Role::Memory, Mask::MEMORY),
        (Role::DesignAuthor, Mask::DESIGN_AUTHOR),
        (Role::DesignReadOnly, Mask::DESIGN_READONLY),
    ];
    let id = super::resolve_role_profile_id(role, subagent_role, is_design_agent, has_write_scope);
    let &(_, mask) = appsdk_table_engine::find_rule(SURFACES, |row| row.0 == id)
        .expect("unique table rule")
        .expect("each role profile has a tool contract surface");
    let overlay = mask.capability_overlay();
    let is_verifier = mask.base_role() == Some(ha_config::BaseRole::Verifier);
    const PROFILE_TABLE: &[(bool, bool, bool, bool, Profile)] = &[
        (true, true, false, false, Profile::DesignAuthor),
        (true, false, false, false, Profile::DesignReadOnly),
        (false, false, true, true, Profile::ReviewerSubagent),
        (false, false, true, false, Profile::AuditorSubagent),
    ];
    let is_sub_auditor = is_verifier && !overlay.review_report && !overlay.user_facing;
    let profile = appsdk_table_engine::find_rule(PROFILE_TABLE, |r| {
        r.0 == overlay.design_session
            && (!overlay.design_session || r.1 == overlay.write_capable)
            && r.2 == (overlay.review_report || is_sub_auditor)
            && r.3 == overlay.review_report
    })
    .expect("unique profile rule")
    .map(|r| r.4)
    .unwrap_or(Profile::StandardRole);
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
    pub has_enabled_mcp_servers: bool,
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
        has_enabled_mcp_servers: false,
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
    let mut tools = core_tool_definitions_for_mask_with_ceo(mask, input.is_active_ceo_node);
    let mcp_enabled = input.has_enabled_mcp_servers;
    tools.retain(|t| mcp_enabled || !MCP_DISABLED_MASKED_TOOLS.contains(&t.name.as_str()));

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

struct DeniedToolAlternativeRule {
    denied_name: &'static str,
    preferred_tool: &'static str,
    preferred_hint: &'static str,
    fallback_tool: &'static str,
    fallback_hint: &'static str,
}

// @table:protocols protocol=denied_tool_alternative module=turn_tool_policy_op
const DENIED_TOOL_ALTERNATIVE_TABLE: &[DeniedToolAlternativeRule] = &[
    DeniedToolAlternativeRule {
        denied_name: "comm.send",
        preferred_tool: "swarm.send",
        preferred_hint: "swarm.send(taskId=..., message=...)",
        fallback_tool: "escalate.op",
        fallback_hint: "escalate.op(action=\"ask_agent\", ...)",
    },
    DeniedToolAlternativeRule {
        denied_name: "comm.inbox",
        preferred_tool: "checkpoint.op",
        preferred_hint: "checkpoint.op(action=\"read\", ...)",
        fallback_tool: "escalate.op",
        fallback_hint: "escalate.op(action=\"inbox_list\", ...)",
    },
    DeniedToolAlternativeRule {
        denied_name: "swarm.read",
        preferred_tool: "checkpoint.op",
        preferred_hint: "checkpoint.op(action=\"read\"|\"trace\", taskId=...)",
        fallback_tool: "checkpoint.op",
        fallback_hint: "checkpoint.op(action=\"read\", taskId=...)",
    },
    DeniedToolAlternativeRule {
        denied_name: "swarm.list",
        preferred_tool: "checkpoint.op",
        preferred_hint: "checkpoint.op(action=\"tree\", ...)",
        fallback_tool: "checkpoint.op",
        fallback_hint: "checkpoint.op(action=\"tree\", ...)",
    },
];

fn exposed_tool_examples<'a>(policy: &'a TurnToolPolicy) -> Vec<&'a str> {
    let exposed: Vec<&'a str> = policy
        .tools
        .iter()
        .map(|t| t.name.as_str())
        .filter(|n| *n != "tool.help")
        .take(20)
        .collect();
    (!exposed.is_empty()).then_some(exposed).unwrap_or_else(|| {
        policy
            .allowed_names
            .iter()
            .copied()
            .filter(|n| *n != "tool.help")
            .take(16)
            .collect()
    })
}

fn role_exposes_tool(policy: &TurnToolPolicy, tool: &str) -> bool {
    (!policy.tools.is_empty())
        .then(|| policy.tools.iter().any(|t| t.name == tool))
        .unwrap_or_else(|| policy.allowed_names.contains(&tool))
}

fn denied_tool_alternative_hint(name: &str, policy: &TurnToolPolicy) -> Option<&'static str> {
    appsdk_table_engine::find_rule(DENIED_TOOL_ALTERNATIVE_TABLE, |r| r.denied_name == name)
        .ok()
        .flatten()
        .and_then(|rule| {
            role_exposes_tool(policy, rule.preferred_tool)
                .then_some(rule.preferred_hint)
                .or_else(|| {
                    role_exposes_tool(policy, rule.fallback_tool).then_some(rule.fallback_hint)
                })
        })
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
                                let examples = exposed_tool_examples(policy);
                                format!(
                                    "未找到工具 `{}`（该工具名不存在，并非角色权限拒绝）；当前可用工具示例：{:?}",
                                    call.name, examples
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
                        let examples = exposed_tool_examples(policy);
                        let alt_suffix = denied_tool_alternative_hint(&call.name, policy)
                            .map(|hint| format!("；请改用 `{hint}`"))
                            .unwrap_or_default();
                        format_agent_error(
                            AgentErrorCode::RoleToolNotAllowed,
                            &format!(
                                "工具白名单拒绝：当前角色不允许调用 `{}`{alt_suffix}；当前可用工具示例：{:?}",
                                call.name, examples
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

