//! Executable Runtime DAG Tables & Live-Modifiable Permission Policy Overlay.
//!
//! Two complementary capabilities live here:
//! 1. Executable SESE DAG wiring tables (`TOOL_EXEC_GATE_DAG`, `TASK_CREATE_DISPATCH_DAG`):
//!    runtime orchestration literally executes by walking these tables via `dag_engine`, and
//!    `export_runtime_dag_tables_json()` exports the exact same tables as JSON + Mermaid.
//! 2. `RuntimePolicyTableOverride`: structured, fail-closed runtime overlay on top of
//!    `ROLE_SCOPE_AND_TOOL_TABLE` and `APPROVAL_AUTHORITY_TABLE` so authorized runtimes or
//!    operators can dynamically adjust sandbox/permission/approval routing by updating the table
//!    without recompiling or restarting.

use super::approval_policy_op::{
    export_approval_authority_matrix_json, is_role_workspace_sandbox_unrestricted,
    lookup_approval_policy, lookup_role_scope_and_tool, resolve_role_profile_id,
    should_extend_sandbox_with_write_scope, ApprovalRouteTarget, ApprovalTrigger, RoleProfileId,
    ToolConfigAuthority,
};
use super::dag_engine::{export_dag_json, DagEdge, DagNodeMeta, DagTable};
use ha_types::{ConsoleAgentRole, SubagentRole};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// 1. Executable DAG Table: Tool Execution Gate (`TOOL_EXEC_GATE_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolExecGateNode {
    AssembleSandbox,
    AuthorizeCalls,
    PlanBatches,
    FinalizeGate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolExecGateBranch {
    Next,
    HasAuthorized,
    AllDenied,
}

/// @table:dag object=ToolExecGate module=turn_loop
pub const TOOL_EXEC_GATE_DAG: DagTable<ToolExecGateNode, ToolExecGateBranch> = DagTable {
    id: "tool_exec_gate",
    title: "工具门禁与沙盒装配可执行 DAG",
    entry: ToolExecGateNode::AssembleSandbox,
    exit: ToolExecGateNode::FinalizeGate,
    nodes: &[
        DagNodeMeta::new(
            ToolExecGateNode::AssembleSandbox,
            "assemble_sandbox",
            "装配实时沙盒、动态权限表与 Worktree 注册白名单",
        ),
        DagNodeMeta::new(
            ToolExecGateNode::AuthorizeCalls,
            "authorize_calls",
            "按角色工具白名单与写域边界逐项授权",
        ),
        DagNodeMeta::new(
            ToolExecGateNode::PlanBatches,
            "plan_batches",
            "规划只读并发与有副作用串行批次",
        ),
        DagNodeMeta::new(
            ToolExecGateNode::FinalizeGate,
            "finalize_gate",
            "输出门禁计划与拒绝回执（单出口）",
        ),
    ],
    edges: &[
        DagEdge::new(
            ToolExecGateNode::AssembleSandbox,
            ToolExecGateBranch::Next,
            ToolExecGateNode::AuthorizeCalls,
            "沙盒上下文就绪",
        ),
        DagEdge::new(
            ToolExecGateNode::AuthorizeCalls,
            ToolExecGateBranch::HasAuthorized,
            ToolExecGateNode::PlanBatches,
            "存在获准工具调用",
        ),
        DagEdge::new(
            ToolExecGateNode::AuthorizeCalls,
            ToolExecGateBranch::AllDenied,
            ToolExecGateNode::FinalizeGate,
            "全部拒绝直接收敛",
        ),
        DagEdge::new(
            ToolExecGateNode::PlanBatches,
            ToolExecGateBranch::Next,
            ToolExecGateNode::FinalizeGate,
            "批次规划完成",
        ),
    ],
};

// ---------------------------------------------------------------------------
// 2. Executable DAG Table: Task Create & Dispatch (`TASK_CREATE_DISPATCH_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskCreateNode {
    ValidateInboundTrust,
    ValidateTicketCoupling,
    RouteSession,
    PersistAndRegisterWorktree,
    EnqueueOrIdle,
    FinalizeCreate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskCreateBranch {
    Next,
    ReuseExisting,
    CreateNew,
}

/// @table:dag object=TaskCreateDispatch module=task_lifecycle
pub const TASK_CREATE_DISPATCH_DAG: DagTable<TaskCreateNode, TaskCreateBranch> = DagTable {
    id: "task_create_dispatch",
    title: "任务创建、权限登记与会话路由可执行 DAG",
    entry: TaskCreateNode::ValidateInboundTrust,
    exit: TaskCreateNode::FinalizeCreate,
    nodes: &[
        DagNodeMeta::new(
            TaskCreateNode::ValidateInboundTrust,
            "validate_inbound_trust",
            "外部信任边界与角色准入校验",
        ),
        DagNodeMeta::new(
            TaskCreateNode::ValidateTicketCoupling,
            "validate_ticket_coupling",
            "Ticket 类别与 Task 类型耦合校验",
        ),
        DagNodeMeta::new(
            TaskCreateNode::RouteSession,
            "route_session",
            "显式主会话 / 隐式三步路由复用判定",
        ),
        DagNodeMeta::new(
            TaskCreateNode::PersistAndRegisterWorktree,
            "persist_and_register_worktree",
            "落盘任务事件并结构化注册 Worktree 权限",
        ),
        DagNodeMeta::new(
            TaskCreateNode::EnqueueOrIdle,
            "enqueue_or_idle",
            "派发调度入队并刷新任务投影",
        ),
        DagNodeMeta::new(
            TaskCreateNode::FinalizeCreate,
            "finalize_create",
            "返回投影任务（单出口）",
        ),
    ],
    edges: &[
        DagEdge::new(
            TaskCreateNode::ValidateInboundTrust,
            TaskCreateBranch::Next,
            TaskCreateNode::ValidateTicketCoupling,
            "入站放行",
        ),
        DagEdge::new(
            TaskCreateNode::ValidateTicketCoupling,
            TaskCreateBranch::Next,
            TaskCreateNode::RouteSession,
            "票据校验通过",
        ),
        DagEdge::new(
            TaskCreateNode::RouteSession,
            TaskCreateBranch::ReuseExisting,
            TaskCreateNode::FinalizeCreate,
            "命中既有会话复用",
        ),
        DagEdge::new(
            TaskCreateNode::RouteSession,
            TaskCreateBranch::CreateNew,
            TaskCreateNode::PersistAndRegisterWorktree,
            "新建任务实例",
        ),
        DagEdge::new(
            TaskCreateNode::PersistAndRegisterWorktree,
            TaskCreateBranch::Next,
            TaskCreateNode::EnqueueOrIdle,
            "落盘与权限登记完成",
        ),
        DagEdge::new(
            TaskCreateNode::EnqueueOrIdle,
            TaskCreateBranch::Next,
            TaskCreateNode::FinalizeCreate,
            "调度完成",
        ),
    ],
};

// ---------------------------------------------------------------------------
// 2b. Executable DAG Table: Task Wakeup (`TASK_WAKEUP_DAG`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskWakeupNode {
    CheckWakeable,
    ReopenTerminal,
    AppendInputAndRefresh,
    EnqueueOrActive,
    FinalizeWakeup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskWakeupBranch {
    NotWakeable,
    NeedsReopen,
    AlreadyLive,
    Next,
}

/// @table:dag object=TaskWakeup module=task_lifecycle
pub const TASK_WAKEUP_DAG: DagTable<TaskWakeupNode, TaskWakeupBranch> = DagTable {
    id: "task_wakeup",
    title: "定时/票据回调任务唤醒可执行 DAG（防 Succeeded 静默卡死）",
    entry: TaskWakeupNode::CheckWakeable,
    exit: TaskWakeupNode::FinalizeWakeup,
    nodes: &[
        DagNodeMeta::new(
            TaskWakeupNode::CheckWakeable,
            "check_wakeable",
            "检查归档/关闭与终态（区分活态与需 Reopen 终态）",
        ),
        DagNodeMeta::new(
            TaskWakeupNode::ReopenTerminal,
            "reopen_terminal",
            "按 TaskFSM 追加 task.reopened 解除终态",
        ),
        DagNodeMeta::new(
            TaskWakeupNode::AppendInputAndRefresh,
            "append_input_and_refresh",
            "追加 task.input / progressNote 并刷新快照",
        ),
        DagNodeMeta::new(
            TaskWakeupNode::EnqueueOrActive,
            "enqueue_or_active",
            "经 TaskOp::Enqueue 入队并触发调度",
        ),
        DagNodeMeta::new(
            TaskWakeupNode::FinalizeWakeup,
            "finalize_wakeup",
            "返回唤醒结果（单出口）",
        ),
    ],
    edges: &[
        DagEdge::new(
            TaskWakeupNode::CheckWakeable,
            TaskWakeupBranch::NotWakeable,
            TaskWakeupNode::FinalizeWakeup,
            "已归档或已关闭不唤醒",
        ),
        DagEdge::new(
            TaskWakeupNode::CheckWakeable,
            TaskWakeupBranch::NeedsReopen,
            TaskWakeupNode::ReopenTerminal,
            "终态需先 Reopen",
        ),
        DagEdge::new(
            TaskWakeupNode::CheckWakeable,
            TaskWakeupBranch::AlreadyLive,
            TaskWakeupNode::AppendInputAndRefresh,
            "活态直接注入输入",
        ),
        DagEdge::new(
            TaskWakeupNode::ReopenTerminal,
            TaskWakeupBranch::Next,
            TaskWakeupNode::AppendInputAndRefresh,
            "Reopen 完成",
        ),
        DagEdge::new(
            TaskWakeupNode::AppendInputAndRefresh,
            TaskWakeupBranch::Next,
            TaskWakeupNode::EnqueueOrActive,
            "快照已更新",
        ),
        DagEdge::new(
            TaskWakeupNode::EnqueueOrActive,
            TaskWakeupBranch::Next,
            TaskWakeupNode::FinalizeWakeup,
            "入队或已运行收敛",
        ),
    ],
};

/// Exports all live executable DAG tables (JSON + Mermaid) directly from the compiled tables.
pub fn export_runtime_dag_tables_json() -> Value {
    json!({
        "ok": true,
        "engine": "dag_table_sese_v1",
        "tables": [
            export_dag_json(&TOOL_EXEC_GATE_DAG),
            export_dag_json(&TASK_CREATE_DISPATCH_DAG),
            export_dag_json(&TASK_WAKEUP_DAG),
        ]
    })
}

// ---------------------------------------------------------------------------
// 3. Live-Modifiable Permission & Approval Policy Overlay
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRouteOverrideRule {
    pub role: ConsoleAgentRole,
    pub trigger: ApprovalTrigger,
    pub route: ApprovalRouteTarget,
    pub requires_human: bool,
    #[serde(default)]
    pub rationale: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPolicyOverride {
    /// Project-scoped workspace sandbox exemption overrides per `ConsoleAgentRole`.
    #[serde(default)]
    pub role_sandbox_unrestricted: BTreeMap<String, bool>,
    /// Project-scoped `writeScope` sandbox extension overrides per `RoleProfileId`.
    #[serde(default)]
    pub role_write_scope_extends_sandbox: BTreeMap<String, bool>,
    /// Project-scoped `(role, trigger) -> (route, requires_human)` routing overrides.
    #[serde(default)]
    pub approval_route_overrides: Vec<ApprovalRouteOverrideRule>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub updated_by: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyMutationScope<'a> {
    Global,
    Project(&'a str),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimePolicyTableOverride {
    /// Dynamically override workspace sandbox exemption per `ConsoleAgentRole`
    /// (key: `ceo` | `explicit` | `implicit` | `memory` | `patrol` | `auditor`).
    #[serde(default)]
    pub role_sandbox_unrestricted: BTreeMap<String, bool>,
    /// Dynamically override whether `writeScope` extends sandbox per `RoleProfileId`
    /// (key: snake_case `RoleProfileId`, e.g. `worker`, `implicit`, `planner`).
    #[serde(default)]
    pub role_write_scope_extends_sandbox: BTreeMap<String, bool>,
    /// Dynamically override `(role, trigger) -> (route, requires_human)` routing entries.
    #[serde(default)]
    pub approval_route_overrides: Vec<ApprovalRouteOverrideRule>,
    /// Per-project dynamic policy overrides managed by each project's Explicit Agent (or CEO).
    #[serde(default)]
    pub project_overrides: BTreeMap<String, ProjectPolicyOverride>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub updated_by: Option<String>,
}

fn role_key(role: ConsoleAgentRole) -> &'static str {
    match role {
        ConsoleAgentRole::Ceo => "ceo",
        ConsoleAgentRole::Explicit => "explicit",
        ConsoleAgentRole::Implicit => "implicit",
        ConsoleAgentRole::Memory => "memory",
        ConsoleAgentRole::Patrol => "patrol",
        ConsoleAgentRole::Auditor => "auditor",
    }
}

fn parse_role_key(key: &str) -> Result<ConsoleAgentRole, String> {
    match key {
        "ceo" => Ok(ConsoleAgentRole::Ceo),
        "explicit" => Ok(ConsoleAgentRole::Explicit),
        "implicit" => Ok(ConsoleAgentRole::Implicit),
        "memory" => Ok(ConsoleAgentRole::Memory),
        "patrol" => Ok(ConsoleAgentRole::Patrol),
        "auditor" => Ok(ConsoleAgentRole::Auditor),
        other => Err(format!("unknown ConsoleAgentRole key `{other}`")),
    }
}

fn profile_key(profile: RoleProfileId) -> String {
    serde_json::to_value(profile)
        .ok()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default()
}

fn parse_profile_key(key: &str) -> Result<RoleProfileId, String> {
    serde_json::from_value(Value::String(key.to_string()))
        .map_err(|_| format!("unknown RoleProfileId key `{key}`"))
}

fn validate_policy_fields(
    scope_label: &str,
    role_sandbox_unrestricted: &BTreeMap<String, bool>,
    role_write_scope_extends_sandbox: &BTreeMap<String, bool>,
    approval_route_overrides: &[ApprovalRouteOverrideRule],
) -> Result<(), String> {
    for key in role_sandbox_unrestricted.keys() {
        parse_role_key(key).map_err(|e| format!("{scope_label}: {e}"))?;
    }
    for key in role_write_scope_extends_sandbox.keys() {
        parse_profile_key(key).map_err(|e| format!("{scope_label}: {e}"))?;
    }
    for (idx, rule) in approval_route_overrides.iter().enumerate() {
        if rule.trigger == ApprovalTrigger::DestructiveCapability
            && rule.route == ApprovalRouteTarget::SelfDecideNoApproval
        {
            return Err(format!(
                "{scope_label}.approvalRouteOverrides[{idx}]: DestructiveCapability cannot be overridden to self_decide_no_approval"
            ));
        }
        if approval_route_overrides[idx + 1..]
            .iter()
            .any(|other| other.role == rule.role && other.trigger == rule.trigger)
        {
            return Err(format!(
                "{scope_label}.approvalRouteOverrides[{idx}]: duplicate override for ({:?}, {:?})",
                rule.role, rule.trigger
            ));
        }
    }
    Ok(())
}

/// Fail-closed validation for a single project's dynamic policy override.
pub fn validate_project_policy_override(
    project_id: &str,
    ov: &ProjectPolicyOverride,
) -> Result<(), String> {
    let pid = project_id.trim();
    if pid.is_empty() || pid == ha_types::DEFAULT_GLOBAL_PROJECT_ID {
        return Err(format!("invalid project policy target `{project_id}`"));
    }
    validate_policy_fields(
        &format!("projectOverrides[{pid}]"),
        &ov.role_sandbox_unrestricted,
        &ov.role_write_scope_extends_sandbox,
        &ov.approval_route_overrides,
    )
}

/// Scope-bound authority guard driven by `ROLE_SCOPE_AND_TOOL_TABLE`:
/// - `CEO` (`FullGlobalAndProject`): may mutate `Global` and any `Project(pid)`.
/// - `Explicit` (`ProjectLocal` + `can_approve_internal`): may mutate ONLY its own `Project(pid)`.
/// - All other roles: Fail-Closed denied.
pub fn authorize_policy_table_mutation(
    actor_role: ConsoleAgentRole,
    actor_project_id: Option<&str>,
    target_scope: PolicyMutationScope<'_>,
) -> Result<(), String> {
    let profile = resolve_role_profile_id(actor_role, None, false, false);
    let rule = lookup_role_scope_and_tool(profile);
    match rule.tool_config_authority {
        ToolConfigAuthority::FullGlobalAndProject => Ok(()),
        ToolConfigAuthority::ProjectLocal if rule.can_approve_internal => match target_scope {
            PolicyMutationScope::Global => Err(
                "项目显式 Agent 仅可管理本项目的权限策略表，无权修改全局策略表（全局权限归 CEO）"
                    .to_string(),
            ),
            PolicyMutationScope::Project(target_pid) => {
                let target_pid = target_pid.trim();
                let own_pid = actor_project_id.map(str::trim).filter(|s| !s.is_empty());
                if target_pid.is_empty() {
                    return Err("target projectId 不能为空".to_string());
                }
                if own_pid == Some(target_pid) {
                    Ok(())
                } else {
                    Err(format!(
                        "越权拒绝：当前显式 Agent 仅归属项目 `{}`，无权修改项目 `{target_pid}` 的访问权限",
                        own_pid.unwrap_or("<unknown>")
                    ))
                }
            }
        },
        _ => Err(format!(
            "角色 {:?} 无动态修改权限策略表的权限（仅 CEO 可改全局/跨项目，项目显式 Agent 可改本项目）",
            actor_role
        )),
    }
}

/// Fail-closed validation for dynamic runtime policy table updates.
/// Rejects unknown role/profile keys, duplicate `(role, trigger)` overrides, or
/// overriding `DestructiveCapability` to `SelfDecideNoApproval` (hard safety invariant).
pub fn validate_runtime_policy_override(ov: &RuntimePolicyTableOverride) -> Result<(), String> {
    validate_policy_fields(
        "global",
        &ov.role_sandbox_unrestricted,
        &ov.role_write_scope_extends_sandbox,
        &ov.approval_route_overrides,
    )?;
    for (pid, pov) in &ov.project_overrides {
        validate_project_policy_override(pid, pov)?;
    }
    Ok(())
}

/// Resolves whether a role bypasses workspace path sandbox, applying project override ->
/// global override -> compiled baseline in strict precedence order.
pub fn resolve_effective_role_sandbox_unrestricted_for_project(
    role: ConsoleAgentRole,
    project_id: Option<&str>,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    let rk = role_key(role);
    if let Some(pid) = project_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(pov) = overrides.project_overrides.get(pid) {
            if let Some(&v) = pov.role_sandbox_unrestricted.get(rk) {
                return v;
            }
        }
    }
    if let Some(&v) = overrides.role_sandbox_unrestricted.get(rk) {
        return v;
    }
    is_role_workspace_sandbox_unrestricted(role)
}

/// Resolves whether a role bypasses workspace path sandbox (global scope).
pub fn resolve_effective_role_sandbox_unrestricted(
    role: ConsoleAgentRole,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    resolve_effective_role_sandbox_unrestricted_for_project(role, None, overrides)
}

/// Resolves whether `writeScope` extends sandbox roots, applying project override ->
/// global override -> compiled baseline in strict precedence order.
pub fn resolve_effective_write_scope_extends_sandbox_for_project(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    project_id: Option<&str>,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    let profile = resolve_role_profile_id(role, subagent_role, is_design_agent, false);
    let pk = profile_key(profile);
    if let Some(pid) = project_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(pov) = overrides.project_overrides.get(pid) {
            if let Some(&v) = pov.role_write_scope_extends_sandbox.get(&pk) {
                return v;
            }
        }
    }
    if let Some(&v) = overrides.role_write_scope_extends_sandbox.get(&pk) {
        return v;
    }
    should_extend_sandbox_with_write_scope(role, subagent_role, is_design_agent)
}

/// Resolves whether `writeScope` extends sandbox roots (global scope).
pub fn resolve_effective_write_scope_extends_sandbox(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    resolve_effective_write_scope_extends_sandbox_for_project(
        role,
        subagent_role,
        is_design_agent,
        None,
        overrides,
    )
}

/// Resolves `(ApprovalRouteTarget, requires_human)` for `(role, trigger)`, applying project override ->
/// global override -> compiled baseline.
pub fn resolve_effective_approval_route_for_project(
    role: ConsoleAgentRole,
    trigger: ApprovalTrigger,
    project_id: Option<&str>,
    overrides: &RuntimePolicyTableOverride,
) -> (ApprovalRouteTarget, bool) {
    if let Some(pid) = project_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(pov) = overrides.project_overrides.get(pid) {
            if let Some(ov) = pov
                .approval_route_overrides
                .iter()
                .find(|r| r.role == role && r.trigger == trigger)
            {
                return (ov.route, ov.requires_human);
            }
        }
    }
    if let Some(ov) = overrides
        .approval_route_overrides
        .iter()
        .find(|r| r.role == role && r.trigger == trigger)
    {
        return (ov.route, ov.requires_human);
    }
    match lookup_approval_policy(role, trigger) {
        Some(base) => (base.route, base.requires_human),
        None => (ApprovalRouteTarget::Forbidden, false),
    }
}

/// Resolves `(ApprovalRouteTarget, requires_human)` for `(role, trigger)` (global scope).
pub fn resolve_effective_approval_route(
    role: ConsoleAgentRole,
    trigger: ApprovalTrigger,
    overrides: &RuntimePolicyTableOverride,
) -> (ApprovalRouteTarget, bool) {
    resolve_effective_approval_route_for_project(role, trigger, None, overrides)
}

/// Exports the combined compiled baseline + live runtime policy overrides.
pub fn export_effective_policy_table_json(overrides: &RuntimePolicyTableOverride) -> Value {
    json!({
        "ok": true,
        "baseline": export_approval_authority_matrix_json(),
        "runtimeOverrides": overrides,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsm::dag_engine::validate_dag_table;

    #[test]
    fn runtime_executable_dags_pass_sese_validation() {
        validate_dag_table(&TOOL_EXEC_GATE_DAG).expect("TOOL_EXEC_GATE_DAG must be valid SESE");
        validate_dag_table(&TASK_CREATE_DISPATCH_DAG)
            .expect("TASK_CREATE_DISPATCH_DAG must be valid SESE");
        validate_dag_table(&TASK_WAKEUP_DAG).expect("TASK_WAKEUP_DAG must be valid SESE");

        let exported = export_runtime_dag_tables_json();
        assert_eq!(exported["tables"].as_array().map(|a| a.len()), Some(3));
    }

    #[test]
    fn runtime_policy_override_dynamically_updates_sandbox_and_rejects_unsafe_rules() {
        let mut ov = RuntimePolicyTableOverride::default();
        assert!(!resolve_effective_role_sandbox_unrestricted(
            ConsoleAgentRole::Implicit,
            &ov
        ));
        ov.role_sandbox_unrestricted
            .insert("implicit".to_string(), true);
        validate_runtime_policy_override(&ov).expect("valid role override must pass");
        assert!(resolve_effective_role_sandbox_unrestricted(
            ConsoleAgentRole::Implicit,
            &ov
        ));

        // Unknown role must fail closed.
        let mut bad_role = RuntimePolicyTableOverride::default();
        bad_role
            .role_sandbox_unrestricted
            .insert("nonexistent_role".to_string(), true);
        assert!(validate_runtime_policy_override(&bad_role).is_err());

        // DestructiveCapability cannot be bypassed via runtime override.
        let bad_destructive = RuntimePolicyTableOverride {
            approval_route_overrides: vec![ApprovalRouteOverrideRule {
                role: ConsoleAgentRole::Implicit,
                trigger: ApprovalTrigger::DestructiveCapability,
                route: ApprovalRouteTarget::SelfDecideNoApproval,
                requires_human: false,
                rationale: "attempt bypass".to_string(),
            }],
            ..Default::default()
        };
        assert!(validate_runtime_policy_override(&bad_destructive).is_err());
    }

    #[test]
    fn scope_bound_policy_mutation_authority_enforces_ceo_global_and_explicit_own_project() {
        // CEO has Global + any project authority
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Ceo,
            Some("global"),
            PolicyMutationScope::Global,
        )
        .is_ok());
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Ceo,
            Some("global"),
            PolicyMutationScope::Project("mac-wechat-auto"),
        )
        .is_ok());

        // Project Explicit Agent can ONLY manage its own project
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Explicit,
            Some("mac-wechat-auto"),
            PolicyMutationScope::Project("mac-wechat-auto"),
        )
        .is_ok());
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Explicit,
            Some("mac-wechat-auto"),
            PolicyMutationScope::Global,
        )
        .is_err());
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Explicit,
            Some("mac-wechat-auto"),
            PolicyMutationScope::Project("humanagent"),
        )
        .is_err());

        // Implicit / Patrol / Memory / Auditor cannot mutate policy tables
        for denied_role in [
            ConsoleAgentRole::Implicit,
            ConsoleAgentRole::Patrol,
            ConsoleAgentRole::Memory,
            ConsoleAgentRole::Auditor,
        ] {
            assert!(authorize_policy_table_mutation(
                denied_role,
                Some("mac-wechat-auto"),
                PolicyMutationScope::Project("mac-wechat-auto"),
            )
            .is_err());
        }

        // Project override takes precedence over global override for that project only
        let mut ov = RuntimePolicyTableOverride::default();
        ov.role_sandbox_unrestricted
            .insert("implicit".to_string(), false);
        let mut proj_ov = ProjectPolicyOverride::default();
        proj_ov
            .role_sandbox_unrestricted
            .insert("implicit".to_string(), true);
        ov.project_overrides
            .insert("mac-wechat-auto".to_string(), proj_ov);
        assert!(resolve_effective_role_sandbox_unrestricted_for_project(
            ConsoleAgentRole::Implicit,
            Some("mac-wechat-auto"),
            &ov
        ));
        assert!(!resolve_effective_role_sandbox_unrestricted_for_project(
            ConsoleAgentRole::Implicit,
            Some("other-project"),
            &ov
        ));
    }
}
