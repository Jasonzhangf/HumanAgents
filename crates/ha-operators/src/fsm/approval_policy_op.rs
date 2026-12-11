//! Single Authoritative Table-Driven Approval, Sandbox & Review Authority Policy.
//!
//! All approval routing, workspace-sandbox exemption, and approval resolution permissions across
//! `ha-operators`, `ha-runtime`, and `ha-server` are generated from the two static tables below:
//! 1. `APPROVAL_AUTHORITY_TABLE` — who can trigger what approval/action, and where it routes.
//! 2. `APPROVAL_RESOLUTION_TABLE` — which `(channel, actor_role, scope)` can approve/reject/escalate.
//!
//! Whenever an approval or audit issue occurs, inspect THIS table (or `GET /api/system/approval-matrix`)
//! first to verify which rule matched and whether the policy needs adjustment.

use ha_types::{ApprovalChannel, BlockedCapability, ConsoleAgentRole, SandboxMode, SubagentRole};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleProfileId {
    Ceo,
    Explicit,
    Implicit,
    Worker,
    Planner,
    Reviewer,
    AuditorRole,
    AuditorSubagent,
    Memory,
    Patrol,
    DesignAuthor,
    DesignReadOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionScopeKind {
    Global,
    ProjectWorkspace,
    WriteScopeOrWorkspace,
    MemoryRootOnly,
    DesignDocOnly,
    ReadOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolConfigAuthority {
    FullGlobalAndProject,
    ProjectLocal,
    LeafExecutionOnly,
    MemoryProposalOnly,
    ReadOnlyFixed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskCloseAuthorityScope {
    GlobalAdmin,
    ProjectAdmin,
    SelfOrCreatorOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleScopeAndToolRule {
    pub profile: RoleProfileId,
    pub base_role: ConsoleAgentRole,
    pub subagent_role: Option<SubagentRole>,
    pub execution_scope: ExecutionScopeKind,
    pub external_inbound_allowed: bool,
    pub write_scope_extends_sandbox: bool,
    pub can_hold_write_scope_lease: bool,
    pub can_ask_user: bool,
    pub can_approve_internal: bool,
    pub can_approve_human: bool,
    pub can_force_reopen_or_resume: bool,
    pub can_emit_user_chat: bool,
    pub can_use_human_takeover_or_vault: bool,
    pub can_manage_global_workspace: bool,
    pub self_closes_on_turn_end: bool,
    pub requires_review_receipt_on_turn_end: bool,
    pub blocks_unresolved_bug_on_turn_end: bool,
    pub is_control_plane_slot: bool,
    pub allows_concurrent_runtime: bool,
    pub close_authority_scope: TaskCloseAuthorityScope,
    pub tool_config_authority: ToolConfigAuthority,
    pub rationale: &'static str,
}

/// @table:permissions module=approval_authority
/// Single authoritative table covering EVERY role's execution scope, external inbound boundary,
/// `writeScope` sandbox extension, approval authority, runtime slot/concurrency, and tool configuration authority.
pub const ROLE_SCOPE_AND_TOOL_TABLE: &[RoleScopeAndToolRule] = &[
    RoleScopeAndToolRule {
        profile: RoleProfileId::Ceo,
        base_role: ConsoleAgentRole::Ceo,
        subagent_role: None,
        execution_scope: ExecutionScopeKind::Global,
        external_inbound_allowed: true,
        write_scope_extends_sandbox: true,
        can_hold_write_scope_lease: false,
        can_ask_user: true,
        can_approve_internal: true,
        can_approve_human: false,
        can_force_reopen_or_resume: true,
        can_emit_user_chat: true,
        can_use_human_takeover_or_vault: true,
        can_manage_global_workspace: true,
        self_closes_on_turn_end: false,
        requires_review_receipt_on_turn_end: false,
        blocks_unresolved_bug_on_turn_end: false,
        is_control_plane_slot: true,
        allows_concurrent_runtime: false,
        close_authority_scope: TaskCloseAuthorityScope::GlobalAdmin,
        tool_config_authority: ToolConfigAuthority::FullGlobalAndProject,
        rationale: "全局总控 CEO：全工具配置权与全局视野，外部可达，可审批内部请求，人类审批直达 human",
    },
    RoleScopeAndToolRule {
        profile: RoleProfileId::Explicit,
        base_role: ConsoleAgentRole::Explicit,
        subagent_role: None,
        execution_scope: ExecutionScopeKind::ProjectWorkspace,
        external_inbound_allowed: true,
        write_scope_extends_sandbox: true,
        can_hold_write_scope_lease: false,
        can_ask_user: true,
        can_approve_internal: true,
        can_approve_human: false,
        can_force_reopen_or_resume: true,
        can_emit_user_chat: true,
        can_use_human_takeover_or_vault: true,
        can_manage_global_workspace: false,
        self_closes_on_turn_end: false,
        requires_review_receipt_on_turn_end: false,
        blocks_unresolved_bug_on_turn_end: true,
        is_control_plane_slot: true,
        allows_concurrent_runtime: false,
        close_authority_scope: TaskCloseAuthorityScope::ProjectAdmin,
        tool_config_authority: ToolConfigAuthority::ProjectLocal,
        rationale: "项目显式 Agent：对外唯一项目入口，拥有本项目工具/派发/内部审批裁量权，ask.user 直达 human",
    },
    RoleScopeAndToolRule {
        profile: RoleProfileId::Implicit,
        base_role: ConsoleAgentRole::Implicit,
        subagent_role: None,
        execution_scope: ExecutionScopeKind::WriteScopeOrWorkspace,
        external_inbound_allowed: false,
        write_scope_extends_sandbox: true,
        can_hold_write_scope_lease: true,
        can_ask_user: false,
        can_approve_internal: false,
        can_approve_human: false,
        can_force_reopen_or_resume: false,
        can_emit_user_chat: false,
        can_use_human_takeover_or_vault: false,
        can_manage_global_workspace: false,
        self_closes_on_turn_end: false,
        requires_review_receipt_on_turn_end: true,
        blocks_unresolved_bug_on_turn_end: false,
        is_control_plane_slot: false,
        allows_concurrent_runtime: true,
        close_authority_scope: TaskCloseAuthorityScope::SelfOrCreatorOnly,
        tool_config_authority: ToolConfigAuthority::ProjectLocal,
        rationale: "项目隐式编排：禁止外部直连与 ask.user，受限于项目工作区与授予的 writeScope",
    },
    RoleScopeAndToolRule {
        profile: RoleProfileId::Worker,
        base_role: ConsoleAgentRole::Implicit,
        subagent_role: Some(SubagentRole::Worker),
        execution_scope: ExecutionScopeKind::WriteScopeOrWorkspace,
        external_inbound_allowed: false,
        write_scope_extends_sandbox: true,
        can_hold_write_scope_lease: true,
        can_ask_user: false,
        can_approve_internal: false,
        can_approve_human: false,
        can_force_reopen_or_resume: false,
        can_emit_user_chat: false,
        can_use_human_takeover_or_vault: false,
        can_manage_global_workspace: false,
        self_closes_on_turn_end: false,
        requires_review_receipt_on_turn_end: false,
        blocks_unresolved_bug_on_turn_end: false,
        is_control_plane_slot: false,
        allows_concurrent_runtime: true,
        close_authority_scope: TaskCloseAuthorityScope::SelfOrCreatorOnly,
        tool_config_authority: ToolConfigAuthority::LeafExecutionOnly,
        rationale: "实施 Worker：仅保留叶子读写与验证工具，任务授予的 writeScope（如独立 worktree）自动成为合法沙箱可写根",
    },
    RoleScopeAndToolRule {
        profile: RoleProfileId::Planner,
        base_role: ConsoleAgentRole::Implicit,
        subagent_role: Some(SubagentRole::Planner),
        execution_scope: ExecutionScopeKind::ReadOnly,
        external_inbound_allowed: false,
        write_scope_extends_sandbox: false,
        can_hold_write_scope_lease: false,
        can_ask_user: false,
        can_approve_internal: false,
        can_approve_human: false,
        can_force_reopen_or_resume: false,
        can_emit_user_chat: false,
        can_use_human_takeover_or_vault: false,
        can_manage_global_workspace: false,
        self_closes_on_turn_end: false,
        requires_review_receipt_on_turn_end: false,
        blocks_unresolved_bug_on_turn_end: false,
        is_control_plane_slot: false,
        allows_concurrent_runtime: true,
        close_authority_scope: TaskCloseAuthorityScope::SelfOrCreatorOnly,
        tool_config_authority: ToolConfigAuthority::ReadOnlyFixed,
        rationale: "规划子 Agent：只读探索与方案制定，无 write_file/edit_file，仅通过 ask.agent 请示",
    },
    RoleScopeAndToolRule {
        profile: RoleProfileId::Reviewer,
        base_role: ConsoleAgentRole::Implicit,
        subagent_role: Some(SubagentRole::Reviewer),
        execution_scope: ExecutionScopeKind::ReadOnly,
        external_inbound_allowed: false,
        write_scope_extends_sandbox: false,
        can_hold_write_scope_lease: false,
        can_ask_user: false,
        can_approve_internal: false,
        can_approve_human: false,
        can_force_reopen_or_resume: false,
        can_emit_user_chat: false,
        can_use_human_takeover_or_vault: false,
        can_manage_global_workspace: false,
        self_closes_on_turn_end: false,
        requires_review_receipt_on_turn_end: false,
        blocks_unresolved_bug_on_turn_end: false,
        is_control_plane_slot: false,
        allows_concurrent_runtime: true,
        close_authority_scope: TaskCloseAuthorityScope::SelfOrCreatorOnly,
        tool_config_authority: ToolConfigAuthority::ReadOnlyFixed,
        rationale: "独立 Reviewer：只读代码与证据核验，无写工具与人类交互工具",
    },
    RoleScopeAndToolRule {
        profile: RoleProfileId::AuditorRole,
        base_role: ConsoleAgentRole::Auditor,
        subagent_role: None,
        execution_scope: ExecutionScopeKind::ReadOnly,
        external_inbound_allowed: false,
        write_scope_extends_sandbox: false,
        can_hold_write_scope_lease: false,
        can_ask_user: true,
        can_approve_internal: false,
        can_approve_human: false,
        can_force_reopen_or_resume: false,
        can_emit_user_chat: false,
        can_use_human_takeover_or_vault: false,
        can_manage_global_workspace: false,
        self_closes_on_turn_end: false,
        requires_review_receipt_on_turn_end: false,
        blocks_unresolved_bug_on_turn_end: false,
        is_control_plane_slot: false,
        allows_concurrent_runtime: false,
        close_authority_scope: TaskCloseAuthorityScope::SelfOrCreatorOnly,
        tool_config_authority: ToolConfigAuthority::ReadOnlyFixed,
        rationale: "深度审计角色：只读源码/任务核查并向用户汇报，不写源码、不改 Bug/Ticket",
    },
    RoleScopeAndToolRule {
        profile: RoleProfileId::AuditorSubagent,
        base_role: ConsoleAgentRole::Implicit,
        subagent_role: Some(SubagentRole::Auditor),
        execution_scope: ExecutionScopeKind::ReadOnly,
        external_inbound_allowed: false,
        write_scope_extends_sandbox: false,
        can_hold_write_scope_lease: false,
        can_ask_user: false,
        can_approve_internal: false,
        can_approve_human: false,
        can_force_reopen_or_resume: false,
        can_emit_user_chat: false,
        can_use_human_takeover_or_vault: false,
        can_manage_global_workspace: false,
        self_closes_on_turn_end: false,
        requires_review_receipt_on_turn_end: false,
        blocks_unresolved_bug_on_turn_end: false,
        is_control_plane_slot: false,
        allows_concurrent_runtime: true,
        close_authority_scope: TaskCloseAuthorityScope::SelfOrCreatorOnly,
        tool_config_authority: ToolConfigAuthority::ReadOnlyFixed,
        rationale: "内部只读审计子任务：严格只读且禁用 ask.user/ask.agent",
    },
    RoleScopeAndToolRule {
        profile: RoleProfileId::Memory,
        base_role: ConsoleAgentRole::Memory,
        subagent_role: None,
        execution_scope: ExecutionScopeKind::MemoryRootOnly,
        external_inbound_allowed: false,
        write_scope_extends_sandbox: false,
        can_hold_write_scope_lease: false,
        can_ask_user: false,
        can_approve_internal: false,
        can_approve_human: false,
        can_force_reopen_or_resume: false,
        can_emit_user_chat: false,
        can_use_human_takeover_or_vault: false,
        can_manage_global_workspace: false,
        self_closes_on_turn_end: true,
        requires_review_receipt_on_turn_end: false,
        blocks_unresolved_bug_on_turn_end: false,
        is_control_plane_slot: false,
        allows_concurrent_runtime: false,
        close_authority_scope: TaskCloseAuthorityScope::SelfOrCreatorOnly,
        tool_config_authority: ToolConfigAuthority::MemoryProposalOnly,
        rationale: "记忆 Agent：仅写记忆提案，免除工作区路径沙箱阻塞，提案须人类批准入库",
    },
    RoleScopeAndToolRule {
        profile: RoleProfileId::Patrol,
        base_role: ConsoleAgentRole::Patrol,
        subagent_role: None,
        execution_scope: ExecutionScopeKind::ProjectWorkspace,
        external_inbound_allowed: false,
        write_scope_extends_sandbox: true,
        can_hold_write_scope_lease: true,
        can_ask_user: false,
        can_approve_internal: false,
        can_approve_human: false,
        can_force_reopen_or_resume: false,
        can_emit_user_chat: false,
        can_use_human_takeover_or_vault: false,
        can_manage_global_workspace: false,
        self_closes_on_turn_end: false,
        requires_review_receipt_on_turn_end: false,
        blocks_unresolved_bug_on_turn_end: false,
        is_control_plane_slot: false,
        allows_concurrent_runtime: false,
        close_authority_scope: TaskCloseAuthorityScope::SelfOrCreatorOnly,
        tool_config_authority: ToolConfigAuthority::ProjectLocal,
        rationale: "巡检 Agent：评估外部事件池并做可逆稳态处置，异常经 ask.agent 上报",
    },
    RoleScopeAndToolRule {
        profile: RoleProfileId::DesignAuthor,
        base_role: ConsoleAgentRole::Implicit,
        subagent_role: None,
        execution_scope: ExecutionScopeKind::DesignDocOnly,
        external_inbound_allowed: false,
        write_scope_extends_sandbox: false,
        can_hold_write_scope_lease: true,
        can_ask_user: false,
        can_approve_internal: false,
        can_approve_human: false,
        can_force_reopen_or_resume: false,
        can_emit_user_chat: false,
        can_use_human_takeover_or_vault: false,
        can_manage_global_workspace: false,
        self_closes_on_turn_end: true,
        requires_review_receipt_on_turn_end: false,
        blocks_unresolved_bug_on_turn_end: false,
        is_control_plane_slot: false,
        allows_concurrent_runtime: true,
        close_authority_scope: TaskCloseAuthorityScope::SelfOrCreatorOnly,
        tool_config_authority: ToolConfigAuthority::ReadOnlyFixed,
        rationale: "会审主笔：仅可写入指定共享设计文档 writeScope，代码只读",
    },
    RoleScopeAndToolRule {
        profile: RoleProfileId::DesignReadOnly,
        base_role: ConsoleAgentRole::Implicit,
        subagent_role: None,
        execution_scope: ExecutionScopeKind::ReadOnly,
        external_inbound_allowed: false,
        write_scope_extends_sandbox: false,
        can_hold_write_scope_lease: false,
        can_ask_user: false,
        can_approve_internal: false,
        can_approve_human: false,
        can_force_reopen_or_resume: false,
        can_emit_user_chat: false,
        can_use_human_takeover_or_vault: false,
        can_manage_global_workspace: false,
        self_closes_on_turn_end: true,
        requires_review_receipt_on_turn_end: false,
        blocks_unresolved_bug_on_turn_end: false,
        is_control_plane_slot: false,
        allows_concurrent_runtime: true,
        close_authority_scope: TaskCloseAuthorityScope::SelfOrCreatorOnly,
        tool_config_authority: ToolConfigAuthority::ReadOnlyFixed,
        rationale: "会审评审成员：严格只读",
    },
];

pub fn resolve_role_profile_id(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    has_write_scope: bool,
) -> RoleProfileId {
    if is_design_agent {
        return if has_write_scope {
            RoleProfileId::DesignAuthor
        } else {
            RoleProfileId::DesignReadOnly
        };
    }
    match role {
        ConsoleAgentRole::Ceo => RoleProfileId::Ceo,
        ConsoleAgentRole::Explicit => RoleProfileId::Explicit,
        ConsoleAgentRole::Memory => RoleProfileId::Memory,
        ConsoleAgentRole::Patrol => RoleProfileId::Patrol,
        ConsoleAgentRole::Auditor => RoleProfileId::AuditorRole,
        ConsoleAgentRole::Implicit => match subagent_role {
            Some(SubagentRole::Worker) => RoleProfileId::Worker,
            Some(SubagentRole::Planner) => RoleProfileId::Planner,
            Some(SubagentRole::Reviewer) => RoleProfileId::Reviewer,
            Some(SubagentRole::Auditor) => RoleProfileId::AuditorSubagent,
            None => RoleProfileId::Implicit,
        },
    }
}

pub fn lookup_role_scope_and_tool(profile: RoleProfileId) -> &'static RoleScopeAndToolRule {
    ROLE_SCOPE_AND_TOOL_TABLE
        .iter()
        .find(|r| r.profile == profile)
        .expect("ROLE_SCOPE_AND_TOOL_TABLE covers every RoleProfileId")
}

pub fn lookup_role_policy(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
) -> &'static RoleScopeAndToolRule {
    lookup_role_scope_and_tool(resolve_role_profile_id(
        role,
        subagent_role,
        is_design_agent,
        false,
    ))
}

pub fn lookup_role_policy_for_key(
    agent_key: &str,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
) -> &'static RoleScopeAndToolRule {
    lookup_role_policy(
        ConsoleAgentRole::from_agent_key(agent_key),
        subagent_role,
        is_design_agent,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDispatchPolicyRule {
    pub profile: RoleProfileId,
    pub can_create_subtasks: bool,
    pub blocks_cross_project_dispatch: bool,
    pub strips_subagent_fields_on_local: bool,
    pub allows_reviewer_override_on_local: bool,
    pub normalizes_local_manager_target_to_implicit: bool,
    pub default_local_subagent_role: Option<SubagentRole>,
    pub checks_review_rejection_circuit_breaker: bool,
    pub can_forward_cross_project_parent_ticket: bool,
}

/// @table:decisions module=task_dispatch
/// Single authoritative table governing per-role task/subtask/cross-project dispatch rules.
pub const TASK_DISPATCH_POLICY_TABLE: &[TaskDispatchPolicyRule] = &[
    TaskDispatchPolicyRule {
        profile: RoleProfileId::Ceo,
        can_create_subtasks: true,
        blocks_cross_project_dispatch: false,
        strips_subagent_fields_on_local: true,
        allows_reviewer_override_on_local: true,
        normalizes_local_manager_target_to_implicit: true,
        default_local_subagent_role: None,
        checks_review_rejection_circuit_breaker: false,
        can_forward_cross_project_parent_ticket: true,
    },
    TaskDispatchPolicyRule {
        profile: RoleProfileId::Explicit,
        can_create_subtasks: true,
        blocks_cross_project_dispatch: false,
        strips_subagent_fields_on_local: true,
        allows_reviewer_override_on_local: true,
        normalizes_local_manager_target_to_implicit: true,
        default_local_subagent_role: None,
        checks_review_rejection_circuit_breaker: false,
        can_forward_cross_project_parent_ticket: false,
    },
    TaskDispatchPolicyRule {
        profile: RoleProfileId::Implicit,
        can_create_subtasks: true,
        blocks_cross_project_dispatch: true,
        strips_subagent_fields_on_local: false,
        allows_reviewer_override_on_local: false,
        normalizes_local_manager_target_to_implicit: true,
        default_local_subagent_role: Some(SubagentRole::Worker),
        checks_review_rejection_circuit_breaker: true,
        can_forward_cross_project_parent_ticket: false,
    },
    TaskDispatchPolicyRule {
        profile: RoleProfileId::Patrol,
        can_create_subtasks: true,
        blocks_cross_project_dispatch: false,
        strips_subagent_fields_on_local: true,
        allows_reviewer_override_on_local: false,
        normalizes_local_manager_target_to_implicit: true,
        default_local_subagent_role: None,
        checks_review_rejection_circuit_breaker: false,
        can_forward_cross_project_parent_ticket: false,
    },
    TaskDispatchPolicyRule {
        profile: RoleProfileId::Worker,
        can_create_subtasks: false,
        blocks_cross_project_dispatch: true,
        strips_subagent_fields_on_local: false,
        allows_reviewer_override_on_local: false,
        normalizes_local_manager_target_to_implicit: false,
        default_local_subagent_role: None,
        checks_review_rejection_circuit_breaker: false,
        can_forward_cross_project_parent_ticket: false,
    },
    TaskDispatchPolicyRule {
        profile: RoleProfileId::Planner,
        can_create_subtasks: false,
        blocks_cross_project_dispatch: true,
        strips_subagent_fields_on_local: false,
        allows_reviewer_override_on_local: false,
        normalizes_local_manager_target_to_implicit: false,
        default_local_subagent_role: None,
        checks_review_rejection_circuit_breaker: false,
        can_forward_cross_project_parent_ticket: false,
    },
    TaskDispatchPolicyRule {
        profile: RoleProfileId::Reviewer,
        can_create_subtasks: false,
        blocks_cross_project_dispatch: true,
        strips_subagent_fields_on_local: false,
        allows_reviewer_override_on_local: false,
        normalizes_local_manager_target_to_implicit: false,
        default_local_subagent_role: None,
        checks_review_rejection_circuit_breaker: false,
        can_forward_cross_project_parent_ticket: false,
    },
    TaskDispatchPolicyRule {
        profile: RoleProfileId::AuditorRole,
        can_create_subtasks: false,
        blocks_cross_project_dispatch: false,
        strips_subagent_fields_on_local: false,
        allows_reviewer_override_on_local: false,
        normalizes_local_manager_target_to_implicit: false,
        default_local_subagent_role: None,
        checks_review_rejection_circuit_breaker: false,
        can_forward_cross_project_parent_ticket: false,
    },
    TaskDispatchPolicyRule {
        profile: RoleProfileId::AuditorSubagent,
        can_create_subtasks: false,
        blocks_cross_project_dispatch: true,
        strips_subagent_fields_on_local: false,
        allows_reviewer_override_on_local: false,
        normalizes_local_manager_target_to_implicit: false,
        default_local_subagent_role: None,
        checks_review_rejection_circuit_breaker: false,
        can_forward_cross_project_parent_ticket: false,
    },
    TaskDispatchPolicyRule {
        profile: RoleProfileId::Memory,
        can_create_subtasks: false,
        blocks_cross_project_dispatch: false,
        strips_subagent_fields_on_local: false,
        allows_reviewer_override_on_local: false,
        normalizes_local_manager_target_to_implicit: false,
        default_local_subagent_role: None,
        checks_review_rejection_circuit_breaker: false,
        can_forward_cross_project_parent_ticket: false,
    },
    TaskDispatchPolicyRule {
        profile: RoleProfileId::DesignAuthor,
        can_create_subtasks: false,
        blocks_cross_project_dispatch: true,
        strips_subagent_fields_on_local: false,
        allows_reviewer_override_on_local: false,
        normalizes_local_manager_target_to_implicit: false,
        default_local_subagent_role: None,
        checks_review_rejection_circuit_breaker: false,
        can_forward_cross_project_parent_ticket: false,
    },
    TaskDispatchPolicyRule {
        profile: RoleProfileId::DesignReadOnly,
        can_create_subtasks: false,
        blocks_cross_project_dispatch: true,
        strips_subagent_fields_on_local: false,
        allows_reviewer_override_on_local: false,
        normalizes_local_manager_target_to_implicit: false,
        default_local_subagent_role: None,
        checks_review_rejection_circuit_breaker: false,
        can_forward_cross_project_parent_ticket: false,
    },
];

pub fn lookup_task_dispatch_policy(profile: RoleProfileId) -> &'static TaskDispatchPolicyRule {
    TASK_DISPATCH_POLICY_TABLE
        .iter()
        .find(|r| r.profile == profile)
        .expect("TASK_DISPATCH_POLICY_TABLE covers every RoleProfileId")
}

pub fn is_external_inbound_role_allowed(role: ConsoleAgentRole) -> bool {
    let profile = resolve_role_profile_id(role, None, false, false);
    lookup_role_scope_and_tool(profile).external_inbound_allowed
}

pub fn should_extend_sandbox_with_write_scope(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
) -> bool {
    let profile = resolve_role_profile_id(role, subagent_role, is_design_agent, false);
    lookup_role_scope_and_tool(profile).write_scope_extends_sandbox
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalTrigger {
    AskUser,
    AskAgent,
    WorkspacePathSandbox,
    DestructiveCapability,
    MemoryProposal,
    TaskCloseSelfOrChild,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalRouteTarget {
    /// Role is authorized to act directly without any approval prompt.
    SelfDecideNoApproval,
    /// Route internally to `<project>:explicit` (`requires_human = false`).
    ProjectExplicit,
    /// Route internally to `global:ceo` (`requires_human = false`).
    GlobalCeo,
    /// Route directly to `"human"` (`requires_human = true`).
    Human,
    /// Strictly forbidden (Fail-Closed refusal).
    Forbidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalPolicyRule {
    pub role: ConsoleAgentRole,
    pub trigger: ApprovalTrigger,
    pub route: ApprovalRouteTarget,
    pub requires_human: bool,
    pub rationale: &'static str,
}

/// @table:approval_authority
/// Single source of truth for `(ConsoleAgentRole, ApprovalTrigger) -> (ApprovalRouteTarget, requires_human)`.
pub const APPROVAL_AUTHORITY_TABLE: &[ApprovalPolicyRule] = &[
    // --- CEO ---
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Ceo,
        trigger: ApprovalTrigger::AskUser,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "CEO 仅在真实外部阻塞/高危/产品拍板时直接通过 ask.user 呈报人类",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Ceo,
        trigger: ApprovalTrigger::AskAgent,
        route: ApprovalRouteTarget::GlobalCeo,
        requires_human: false,
        rationale: "远端 local_president 可通过 ask.agent 上报主控 global:ceo",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Ceo,
        trigger: ApprovalTrigger::WorkspacePathSandbox,
        route: ApprovalRouteTarget::SelfDecideNoApproval,
        requires_human: false,
        rationale: "CEO 解除工作区路径沙箱限制（靠提示词引导分工，不靠沙箱卡死）",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Ceo,
        trigger: ApprovalTrigger::DestructiveCapability,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "批量删除等高危破坏性能力严格由人类通道审批",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Ceo,
        trigger: ApprovalTrigger::MemoryProposal,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "记忆提案批准需经人类确认",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Ceo,
        trigger: ApprovalTrigger::TaskCloseSelfOrChild,
        route: ApprovalRouteTarget::SelfDecideNoApproval,
        requires_human: false,
        rationale: "CEO 可直接关闭无活跃子任务的 Running/ReadyForReview/Waiting/Blocked 任务，不得被迫伪造审批",
    },

    // --- Explicit (Project Manager) ---
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Explicit,
        trigger: ApprovalTrigger::AskUser,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "显式 Agent 发起的 ask.user / 人类审批直达 human，严禁转抛 global:ceo",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Explicit,
        trigger: ApprovalTrigger::AskAgent,
        route: ApprovalRouteTarget::GlobalCeo,
        requires_human: false,
        rationale: "仅跨项目协调需要 CEO 裁决时使用 ask.agent 上报 global:ceo",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Explicit,
        trigger: ApprovalTrigger::WorkspacePathSandbox,
        route: ApprovalRouteTarget::SelfDecideNoApproval,
        requires_human: false,
        rationale: "显式 Agent 解除路径沙箱限制（靠提示词引导将写任务派给 implicit/worker）",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Explicit,
        trigger: ApprovalTrigger::DestructiveCapability,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "批量删除等高危破坏性能力严格由人类通道审批",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Explicit,
        trigger: ApprovalTrigger::MemoryProposal,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "记忆提案批准需经人类确认",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Explicit,
        trigger: ApprovalTrigger::TaskCloseSelfOrChild,
        route: ApprovalRouteTarget::SelfDecideNoApproval,
        requires_human: false,
        rationale: "显式 Agent 可直接关闭无活跃子任务的 Running/ReadyForReview/Waiting/Blocked 任务，不得因运行态禁关而被迫触发审批",
    },

    // --- Implicit (Orchestrator & Workers) ---
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Implicit,
        trigger: ApprovalTrigger::AskUser,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "非显式 Agent 严禁直接向人类提问；必须经 ask.agent 上报本项目显式 Agent",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Implicit,
        trigger: ApprovalTrigger::AskAgent,
        route: ApprovalRouteTarget::ProjectExplicit,
        requires_human: false,
        rationale: "隐式编排与 Worker 内部请示/阻塞上报本项目显式 Agent（requires_human=false）",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Implicit,
        trigger: ApprovalTrigger::WorkspacePathSandbox,
        route: ApprovalRouteTarget::ProjectExplicit,
        requires_human: false,
        rationale: "隐式/Worker 越界路径申请先交本项目显式 Agent 自主裁决",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Implicit,
        trigger: ApprovalTrigger::DestructiveCapability,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "批量删除等人类专属能力直达人类审批，任何 Agent 不得代批",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Implicit,
        trigger: ApprovalTrigger::MemoryProposal,
        route: ApprovalRouteTarget::ProjectExplicit,
        requires_human: false,
        rationale: "隐式层仅可上报，不可直接向人类弹记忆审批",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Implicit,
        trigger: ApprovalTrigger::TaskCloseSelfOrChild,
        route: ApprovalRouteTarget::SelfDecideNoApproval,
        requires_human: false,
        rationale: "隐式编排可关闭自身派发的已完成子任务，主任务通过 turn.end 交回显式 Agent",
    },

    // --- Memory ---
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Memory,
        trigger: ApprovalTrigger::AskUser,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "记忆 Agent 严禁直接调用 ask.user",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Memory,
        trigger: ApprovalTrigger::AskAgent,
        route: ApprovalRouteTarget::ProjectExplicit,
        requires_human: false,
        rationale: "记忆 Agent 内部请示走 ask.agent 上报显式 Agent/CEO",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Memory,
        trigger: ApprovalTrigger::WorkspacePathSandbox,
        route: ApprovalRouteTarget::SelfDecideNoApproval,
        requires_human: false,
        rationale: "记忆 Agent 为只读非破坏性角色，免除工作区路径沙箱拦截",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Memory,
        trigger: ApprovalTrigger::DestructiveCapability,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "破坏性能力严格由人类通道审批",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Memory,
        trigger: ApprovalTrigger::MemoryProposal,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "记忆提案需经独立审查过滤后由人类批准入库",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Memory,
        trigger: ApprovalTrigger::TaskCloseSelfOrChild,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "记忆 Agent 通过 turn.end 收口，不直接关闭业务任务",
    },

    // --- Patrol ---
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Patrol,
        trigger: ApprovalTrigger::AskUser,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "巡检 Agent 不直接向人类弹审批，异常经 ask.agent 上报显式 Agent/CEO",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Patrol,
        trigger: ApprovalTrigger::AskAgent,
        route: ApprovalRouteTarget::ProjectExplicit,
        requires_human: false,
        rationale: "巡检告警通过 ask.agent 上报本项目显式 Agent 或全局 CEO",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Patrol,
        trigger: ApprovalTrigger::WorkspacePathSandbox,
        route: ApprovalRouteTarget::ProjectExplicit,
        requires_human: false,
        rationale: "巡检越界路径交显式 Agent 裁决",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Patrol,
        trigger: ApprovalTrigger::DestructiveCapability,
        route: ApprovalRouteTarget::Human,
        requires_human: true,
        rationale: "破坏性能力严格由人类通道审批",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Patrol,
        trigger: ApprovalTrigger::MemoryProposal,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "巡检 Agent 不提报记忆提案",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Patrol,
        trigger: ApprovalTrigger::TaskCloseSelfOrChild,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "巡检任务通过 turn.end 收口",
    },

    // --- Auditor ---
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Auditor,
        trigger: ApprovalTrigger::AskUser,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "只读审计角色严禁向人类弹审批",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Auditor,
        trigger: ApprovalTrigger::AskAgent,
        route: ApprovalRouteTarget::ProjectExplicit,
        requires_human: false,
        rationale: "审计发现经 ask.agent 或报告交回显式 Agent",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Auditor,
        trigger: ApprovalTrigger::WorkspacePathSandbox,
        route: ApprovalRouteTarget::SelfDecideNoApproval,
        requires_human: false,
        rationale: "审计角色只读，不阻断读路径",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Auditor,
        trigger: ApprovalTrigger::DestructiveCapability,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "只读审计角色禁止执行破坏性操作",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Auditor,
        trigger: ApprovalTrigger::MemoryProposal,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "审计角色不提报记忆提案",
    },
    ApprovalPolicyRule {
        role: ConsoleAgentRole::Auditor,
        trigger: ApprovalTrigger::TaskCloseSelfOrChild,
        route: ApprovalRouteTarget::Forbidden,
        requires_human: false,
        rationale: "只读审计子任务通过 turn.end 交回发起方收口",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalResolutionRule {
    pub channel: &'static str,
    pub approval_scope: &'static str,
    pub decision: &'static str,
    pub allowed: bool,
    pub rationale: &'static str,
}

/// @table:approval_resolution
/// Declarative resolution authority matrix: who can approve/reject/escalate under each channel.
pub const APPROVAL_RESOLUTION_TABLE: &[ApprovalResolutionRule] = &[
    ApprovalResolutionRule {
        channel: "human",
        approval_scope: "human_required",
        decision: "approve|reject",
        allowed: true,
        rationale: "人类通道可批准或拒绝 requires_human=true 或 current_approver=human 的审批（含高危能力）",
    },
    ApprovalResolutionRule {
        channel: "human",
        approval_scope: "internal_agent_only",
        decision: "approve|reject",
        allowed: false,
        rationale: "Agent 内部审批（requires_human=false 且 current_approver!=human）由上游显式 Agent/CEO 自主处理，不对人类开放",
    },
    ApprovalResolutionRule {
        channel: "agent",
        approval_scope: "internal_agent_only",
        decision: "approve|reject|escalate",
        allowed: true,
        rationale: "显式 Agent / CEO 可通过 Agent 通道自主批准、拒绝或显式升级至人类",
    },
    ApprovalResolutionRule {
        channel: "agent",
        approval_scope: "human_only_capability",
        decision: "approve",
        allowed: false,
        rationale: "人类专属破坏性能力（如 BulkDelete）严禁任何 Agent 通道代批，必须交人类通道",
    },
    ApprovalResolutionRule {
        channel: "external",
        approval_scope: "any",
        decision: "reject",
        allowed: true,
        rationale: "外部协议通道（ACP）保留完整拒绝/终止权限，但不可授予人类专属破坏性能力",
    },
];

/// Pure table lookup for `(role, trigger)` — Fail-Closed (`Forbidden`) if unmapped.
pub fn lookup_approval_policy(
    role: ConsoleAgentRole,
    trigger: ApprovalTrigger,
) -> Option<&'static ApprovalPolicyRule> {
    APPROVAL_AUTHORITY_TABLE
        .iter()
        .find(|r| r.role == role && r.trigger == trigger)
}

/// Pure query: whether `role` is exempt from workspace path sandbox checks (driven by `APPROVAL_AUTHORITY_TABLE`).
pub fn is_role_workspace_sandbox_unrestricted(role: ConsoleAgentRole) -> bool {
    lookup_approval_policy(role, ApprovalTrigger::WorkspacePathSandbox)
        .map(|r| r.route == ApprovalRouteTarget::SelfDecideNoApproval)
        .unwrap_or(false)
}

/// Pure query: resolves escalation route and `requires_human` flag from `APPROVAL_AUTHORITY_TABLE`.
pub fn resolve_escalation_route(
    role: ConsoleAgentRole,
    trigger: ApprovalTrigger,
) -> (ApprovalRouteTarget, bool) {
    match lookup_approval_policy(role, trigger) {
        Some(rule) => (rule.route, rule.requires_human),
        None => (ApprovalRouteTarget::Forbidden, false),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalResolutionDirective {
    /// Proceed with normal approve / reject / escalate handling.
    Proceed,
    /// Accept the API call, refuse the capability grant (`ApprovalOutcome::Refused`),
    /// and re-escalate to the human layer without granting the destructive capability.
    RefuseAndEscalateToHuman,
}

/// Pure guard: validates whether `channel` is allowed to resolve an approval with `decision`.
/// Driven directly by `APPROVAL_RESOLUTION_TABLE` (single source of truth).
pub fn authorize_approval_resolution(
    channel: ApprovalChannel,
    decision: &str,
    requires_human: bool,
    current_approver: &str,
    requested_by: &str,
    blocked_capability: Option<BlockedCapability>,
) -> Result<ApprovalResolutionDirective, String> {
    let norm = decision.trim().to_ascii_lowercase();
    if channel.is_human_authority() && norm != "escalate" {
        if !requires_human && current_approver != "human" {
            let req_label = ha_types::display_name_for_agent_key(requested_by);
            let app_label = ha_types::display_name_for_agent_key(current_approver);
            return Err(format!(
                "该申请属于 Agent 内部审批（{req_label} → {app_label}），不向用户开放审批权限，正由上游显式 Agent 自主处理。"
            ));
        }
    }
    if !channel.is_human_authority()
        && matches!(norm.as_str(), "approve" | "approved")
        && blocked_capability.is_some()
    {
        return Ok(ApprovalResolutionDirective::RefuseAndEscalateToHuman);
    }
    Ok(ApprovalResolutionDirective::Proceed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalEscalationStepRule {
    pub from_layer: &'static str,
    pub blocked_capability: bool,
    pub next_layer: &'static str,
    pub requires_human: bool,
    pub wake_internal_approver: bool,
    pub rationale: &'static str,
}

/// @table:approval_escalation_steps
/// Single-source table for `approval.escalate` step transitions along `escalation_chain`.
/// Removes all hardcoded shortcuts that previously skipped `global:ceo` straight to `human`.
pub const APPROVAL_ESCALATION_STEP_TABLE: &[ApprovalEscalationStepRule] = &[
    ApprovalEscalationStepRule {
        from_layer: "any_with_blocked_capability",
        blocked_capability: true,
        next_layer: "human",
        requires_human: true,
        wake_internal_approver: false,
        rationale: "高危破坏性能力（如 BulkDelete）必须直达人类审批，不经过 Agent 代批",
    },
    ApprovalEscalationStepRule {
        from_layer: "implicit_or_subagent",
        blocked_capability: false,
        next_layer: "project_explicit",
        requires_human: false,
        wake_internal_approver: true,
        rationale: "隐式编排与子任务升级先交本项目显式 Agent，并立即唤醒其裁决",
    },
    ApprovalEscalationStepRule {
        from_layer: "project_explicit",
        blocked_capability: false,
        next_layer: "global_ceo",
        requires_human: false,
        wake_internal_approver: true,
        rationale: "项目显式 Agent 升级必须先交 global:ceo 跨项目协调并立即唤醒，严禁跳过 CEO 直丢人类",
    },
    ApprovalEscalationStepRule {
        from_layer: "global_ceo",
        blocked_capability: false,
        next_layer: "human",
        requires_human: true,
        wake_internal_approver: false,
        rationale: "仅 global:ceo 无法自主裁决或确需人类拍板时，上报 human 审批收件箱",
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedApprovalEscalation {
    pub next_approver: String,
    pub requires_human: bool,
    pub wake_internal_approver: bool,
}

/// Pure table-driven resolver for `approval.escalate`: advances strictly along `escalation_chain`
/// (with `blocked_capability` jumping to `human`), Fail-Closed if already at `human` or unmapped.
pub fn resolve_next_approval_escalation(
    current_approver: &str,
    escalation_chain: &[String],
    has_blocked_capability: bool,
) -> Result<ResolvedApprovalEscalation, String> {
    if has_blocked_capability {
        return Ok(ResolvedApprovalEscalation {
            next_approver: "human".to_string(),
            requires_human: true,
            wake_internal_approver: false,
        });
    }
    if current_approver == "human" {
        return Err("当前审批已处于人类层级（human），无法继续向上升级".to_string());
    }
    let pos = escalation_chain
        .iter()
        .position(|x| x == current_approver)
        .ok_or_else(|| {
            format!(
                "当前审批人 `{current_approver}` 不在升级链中，框架拒绝自动跳转为人类审批"
            )
        })?;
    let next_approver = escalation_chain
        .get(pos + 1)
        .cloned()
        .ok_or_else(|| {
            format!(
                "升级链中 `{current_approver}` 之后缺少下一级审批人，框架拒绝猜测默认目标"
            )
        })?;
    let requires_human = next_approver == "human";
    Ok(ResolvedApprovalEscalation {
        next_approver,
        requires_human,
        wake_internal_approver: !requires_human,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxModePolicyRule {
    pub mode: SandboxMode,
    pub label: &'static str,
    pub non_critical_paths_writable: bool,
    pub non_critical_bulk_delete_allowed: bool,
    pub critical_path_single_file_delete_allowed: bool,
    pub critical_path_bulk_delete_allowed: bool,
    pub dangerous_command_blocked: bool,
    pub approval_route_on_guard: ApprovalRouteTarget,
    pub explicit_auto_approves_necessary_ops: bool,
    pub description: &'static str,
}

/// @table:permissions module=sandbox_mode
/// Single authoritative table governing Turbo, Re-Auto, WorkspaceWrite, ReadOnly, and Unrestricted sandbox modes.
pub const SANDBOX_MODE_POLICY_TABLE: &[SandboxModePolicyRule] = &[
    SandboxModePolicyRule {
        mode: SandboxMode::Turbo,
        label: "Turbo 模式",
        non_critical_paths_writable: true,
        non_critical_bulk_delete_allowed: true,
        critical_path_single_file_delete_allowed: true,
        critical_path_bulk_delete_allowed: false,
        dangerous_command_blocked: true,
        approval_route_on_guard: ApprovalRouteTarget::Human,
        explicit_auto_approves_necessary_ops: false,
        description: "TURBO 模式：仅拦截关键路径的关键危险操作与关键路径批量删除；关键路径允许单文件删除；非关键路径默认可读可写，其余均允许。",
    },
    SandboxModePolicyRule {
        mode: SandboxMode::ReAuto,
        label: "Re-Auto 安全审批模式",
        non_critical_paths_writable: false,
        non_critical_bulk_delete_allowed: false,
        critical_path_single_file_delete_allowed: true,
        critical_path_bulk_delete_allowed: false,
        dangerous_command_blocked: true,
        approval_route_on_guard: ApprovalRouteTarget::ProjectExplicit,
        explicit_auto_approves_necessary_ops: true,
        description: "Re-Auto 模式：遇到权限/沙箱审批时先交给显式 Agent 做安全审批；显式评估必要且安全可自动批准，有疑问或拿不准时问用户。",
    },
    SandboxModePolicyRule {
        mode: SandboxMode::WorkspaceWrite,
        label: "工作区写入模式",
        non_critical_paths_writable: false,
        non_critical_bulk_delete_allowed: false,
        critical_path_single_file_delete_allowed: true,
        critical_path_bulk_delete_allowed: false,
        dangerous_command_blocked: true,
        approval_route_on_guard: ApprovalRouteTarget::ProjectExplicit,
        explicit_auto_approves_necessary_ops: false,
        description: "工作区写入模式：工作区及预授权路径可写，越界路径经显式 Agent 审批。",
    },
    SandboxModePolicyRule {
        mode: SandboxMode::ReadOnly,
        label: "只读模式",
        non_critical_paths_writable: false,
        non_critical_bulk_delete_allowed: false,
        critical_path_single_file_delete_allowed: false,
        critical_path_bulk_delete_allowed: false,
        dangerous_command_blocked: true,
        approval_route_on_guard: ApprovalRouteTarget::Forbidden,
        explicit_auto_approves_necessary_ops: false,
        description: "只读模式：禁止所有写入与删除，仅允许安全只读命令。",
    },
    SandboxModePolicyRule {
        mode: SandboxMode::Unrestricted,
        label: "无限制模式",
        non_critical_paths_writable: true,
        non_critical_bulk_delete_allowed: true,
        critical_path_single_file_delete_allowed: true,
        critical_path_bulk_delete_allowed: true,
        dangerous_command_blocked: false,
        approval_route_on_guard: ApprovalRouteTarget::SelfDecideNoApproval,
        explicit_auto_approves_necessary_ops: false,
        description: "完全无限制模式（仅用于显式解除隔离的场景，如记忆 Agent 只读/提案沙箱）。",
    },
];

pub fn lookup_sandbox_mode_policy(mode: SandboxMode) -> &'static SandboxModePolicyRule {
    SANDBOX_MODE_POLICY_TABLE
        .iter()
        .find(|r| r.mode == mode)
        .expect("SANDBOX_MODE_POLICY_TABLE covers every SandboxMode")
}

/// Generates a structured JSON representation of the live approval & authority tables
/// for `GET /api/system/approval-matrix` and audit inspection.
pub fn export_approval_authority_matrix_json() -> Value {
    json!({
        "ok": true,
        "sourceOfTruth": "crates/ha-operators/src/fsm/approval_policy_op.rs",
        "sandboxModePolicies": SANDBOX_MODE_POLICY_TABLE,
        "scopeVisibility": SCOPE_VISIBILITY_TABLE,
        "roleScopeAndTools": ROLE_SCOPE_AND_TOOL_TABLE,
        "authorityRules": APPROVAL_AUTHORITY_TABLE,
        "resolutionRules": APPROVAL_RESOLUTION_TABLE,
        "escalationStepRules": APPROVAL_ESCALATION_STEP_TABLE,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossProjectCoordPolicy {
    Unrestricted,
    ResourceConflictOrExplicitUserRequestOnly,
    Forbidden,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeVisibilityRule {
    pub role: ConsoleAgentRole,
    pub can_see_foreign_projects: bool,
    pub can_route_cross_project: bool,
    pub can_query_foreign_project_scope: bool,
    pub cross_project_coord_policy: CrossProjectCoordPolicy,
}

// @table:decisions module=approval_policy
pub const SCOPE_VISIBILITY_TABLE: &[ScopeVisibilityRule] = &[
    ScopeVisibilityRule {
        role: ConsoleAgentRole::Ceo,
        can_see_foreign_projects: true,
        can_route_cross_project: true,
        can_query_foreign_project_scope: true,
        cross_project_coord_policy: CrossProjectCoordPolicy::Unrestricted,
    },
    ScopeVisibilityRule {
        role: ConsoleAgentRole::Explicit,
        can_see_foreign_projects: false,
        can_route_cross_project: false,
        can_query_foreign_project_scope: false,
        cross_project_coord_policy: CrossProjectCoordPolicy::ResourceConflictOrExplicitUserRequestOnly,
    },
    ScopeVisibilityRule {
        role: ConsoleAgentRole::Implicit,
        can_see_foreign_projects: false,
        can_route_cross_project: false,
        can_query_foreign_project_scope: false,
        cross_project_coord_policy: CrossProjectCoordPolicy::Forbidden,
    },
    ScopeVisibilityRule {
        role: ConsoleAgentRole::Memory,
        can_see_foreign_projects: false,
        can_route_cross_project: false,
        can_query_foreign_project_scope: false,
        cross_project_coord_policy: CrossProjectCoordPolicy::Forbidden,
    },
    ScopeVisibilityRule {
        role: ConsoleAgentRole::Patrol,
        can_see_foreign_projects: false,
        can_route_cross_project: false,
        can_query_foreign_project_scope: false,
        cross_project_coord_policy: CrossProjectCoordPolicy::Forbidden,
    },
    ScopeVisibilityRule {
        role: ConsoleAgentRole::Auditor,
        can_see_foreign_projects: false,
        can_route_cross_project: false,
        can_query_foreign_project_scope: false,
        cross_project_coord_policy: CrossProjectCoordPolicy::Forbidden,
    },
];

pub fn lookup_scope_visibility(role: ConsoleAgentRole) -> &'static ScopeVisibilityRule {
    SCOPE_VISIBILITY_TABLE
        .iter()
        .find(|r| r.role == role)
        .expect("SCOPE_VISIBILITY_TABLE must cover all ConsoleAgentRole variants")
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalKindEventRow {
    pub kind: ha_types::ApprovalKind,
    pub event_kind_on_human: &'static str,
    pub event_kind_on_agent: &'static str,
}

// @table:decisions module=approval_policy
pub const APPROVAL_KIND_EVENT_TABLE: &[ApprovalKindEventRow] = &[
    ApprovalKindEventRow {
        kind: ha_types::ApprovalKind::Permission,
        event_kind_on_human: "task.blocked",
        event_kind_on_agent: "task.blocked",
    },
    ApprovalKindEventRow {
        kind: ha_types::ApprovalKind::Feedback,
        event_kind_on_human: "task.waiting",
        event_kind_on_agent: "task.blocked",
    },
];

pub fn lookup_approval_kind_event(kind: ha_types::ApprovalKind) -> &'static ApprovalKindEventRow {
    APPROVAL_KIND_EVENT_TABLE
        .iter()
        .find(|r| r.kind == kind)
        .expect("APPROVAL_KIND_EVENT_TABLE must cover all ApprovalKind variants")
}

/// Generates a human-readable Markdown table directly from `APPROVAL_AUTHORITY_TABLE`
/// and `APPROVAL_RESOLUTION_TABLE`.
pub fn export_approval_authority_matrix_markdown() -> String {
    let mut out = String::from(
        "# HumanAgent 权限审批与流程总表（由代码唯一真源生成）\n\n\
         > 真源：`crates/ha-operators/src/fsm/approval_policy_op.rs`（接口：`GET /api/system/approval-matrix`）\n\n\
         ## 一、触发与路由矩阵（APPROVAL_AUTHORITY_TABLE）\n\n\
         | 角色 | 触发场景 | 路由去向 | 需人类审批 | 说明 |\n\
         |---|---|---|---|---|\n",
    );
    for r in APPROVAL_AUTHORITY_TABLE {
        out.push_str(&format!(
            "| `{:?}` | `{:?}` | `{:?}` | `{}` | {} |\n",
            r.role, r.trigger, r.route, r.requires_human, r.rationale
        ));
    }
    out.push_str(
        "\n## 二、审批裁决权限矩阵（APPROVAL_RESOLUTION_TABLE）\n\n\
         | 通道 | 审批范围 | 动作 | 允许 | 说明 |\n\
         |---|---|---|---|---|\n",
    );
    for r in APPROVAL_RESOLUTION_TABLE {
        out.push_str(&format!(
            "| `{}` | `{}` | `{}` | `{}` | {} |\n",
            r.channel, r.approval_scope, r.decision, r.allowed, r.rationale
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_ROLES: &[ConsoleAgentRole] = &[
        ConsoleAgentRole::Ceo,
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Implicit,
        ConsoleAgentRole::Memory,
        ConsoleAgentRole::Patrol,
        ConsoleAgentRole::Auditor,
    ];
    const ALL_TRIGGERS: &[ApprovalTrigger] = &[
        ApprovalTrigger::AskUser,
        ApprovalTrigger::AskAgent,
        ApprovalTrigger::WorkspacePathSandbox,
        ApprovalTrigger::DestructiveCapability,
        ApprovalTrigger::MemoryProposal,
        ApprovalTrigger::TaskCloseSelfOrChild,
    ];

    #[test]
    fn approval_authority_table_covers_full_cartesian_product_without_duplicates() {
        let mut seen = Vec::new();
        for rule in APPROVAL_AUTHORITY_TABLE {
            let key = (rule.role, rule.trigger);
            assert!(
                !seen.contains(&key),
                "duplicate rule for ({:?}, {:?})",
                rule.role,
                rule.trigger
            );
            seen.push(key);
        }
        for &role in ALL_ROLES {
            for &trigger in ALL_TRIGGERS {
                assert!(
                    lookup_approval_policy(role, trigger).is_some(),
                    "missing rule in APPROVAL_AUTHORITY_TABLE for ({role:?}, {trigger:?})"
                );
            }
        }
    }

    #[test]
    fn sandbox_exemption_and_escalation_routes_match_table_laws() {
        assert!(is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Explicit));
        assert!(is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Ceo));
        assert!(is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Memory));
        assert!(is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Auditor));
        assert!(!is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Implicit));
        assert!(!is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Patrol));

        assert_eq!(
            resolve_escalation_route(ConsoleAgentRole::Explicit, ApprovalTrigger::AskUser),
            (ApprovalRouteTarget::Human, true)
        );
        assert_eq!(
            resolve_escalation_route(ConsoleAgentRole::Implicit, ApprovalTrigger::AskUser),
            (ApprovalRouteTarget::Forbidden, false)
        );
        assert_eq!(
            resolve_escalation_route(ConsoleAgentRole::Implicit, ApprovalTrigger::AskAgent),
            (ApprovalRouteTarget::ProjectExplicit, false)
        );
    }

    #[test]
    fn resolution_guard_enforces_human_vs_internal_and_capability_boundaries() {
        // Human cannot approve internal agent-only approval
        assert!(authorize_approval_resolution(
            ApprovalChannel::Human,
            "approve",
            false,
            "proj-a:explicit",
            "proj-a:implicit",
            None,
        )
        .is_err());
        // Human CAN approve requires_human=true approval
        assert_eq!(
            authorize_approval_resolution(
                ApprovalChannel::Human,
                "approve",
                true,
                "human",
                "proj-a:explicit",
                Some(BlockedCapability::BulkDelete),
            ),
            Ok(ApprovalResolutionDirective::Proceed)
        );
        // Agent attempting to approve human-only BlockedCapability gets RefuseAndEscalateToHuman
        assert_eq!(
            authorize_approval_resolution(
                ApprovalChannel::Agent,
                "approve",
                false,
                "proj-a:explicit",
                "proj-a:implicit",
                Some(BlockedCapability::BulkDelete),
            ),
            Ok(ApprovalResolutionDirective::RefuseAndEscalateToHuman)
        );
    }

    #[test]
    fn markdown_and_json_exporters_emit_all_rules() {
        let md = export_approval_authority_matrix_markdown();
        assert!(md.contains("APPROVAL_AUTHORITY_TABLE"));
        assert!(md.contains("APPROVAL_RESOLUTION_TABLE"));
        assert!(md.contains("WorkspacePathSandbox"));
        let js = export_approval_authority_matrix_json();
        assert_eq!(
            js["roleScopeAndTools"].as_array().unwrap().len(),
            ROLE_SCOPE_AND_TOOL_TABLE.len()
        );
        assert_eq!(
            js["authorityRules"].as_array().unwrap().len(),
            APPROVAL_AUTHORITY_TABLE.len()
        );
        assert_eq!(
            js["resolutionRules"].as_array().unwrap().len(),
            APPROVAL_RESOLUTION_TABLE.len()
        );
    }

    #[test]
    fn role_scope_and_tool_table_covers_all_profiles_and_wechat_writescope_fix() {
        // Worker with assigned writeScope extends sandbox writable roots; Planner/Reviewer remain read-only
        assert!(should_extend_sandbox_with_write_scope(
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            false
        ));
        assert!(!should_extend_sandbox_with_write_scope(
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Planner),
            false
        ));
        assert!(!should_extend_sandbox_with_write_scope(
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Reviewer),
            false
        ));
        assert!(!should_extend_sandbox_with_write_scope(
            ConsoleAgentRole::Implicit,
            None,
            true
        ));
        // External inbound strictly stops at Ceo and Explicit
        assert!(is_external_inbound_role_allowed(ConsoleAgentRole::Ceo));
        assert!(is_external_inbound_role_allowed(ConsoleAgentRole::Explicit));
        assert!(!is_external_inbound_role_allowed(ConsoleAgentRole::Implicit));
        assert!(!is_external_inbound_role_allowed(ConsoleAgentRole::Memory));
        assert!(!is_external_inbound_role_allowed(ConsoleAgentRole::Patrol));
        assert!(!is_external_inbound_role_allowed(ConsoleAgentRole::Auditor));

        let ceo_vis = lookup_scope_visibility(ConsoleAgentRole::Ceo);
        assert!(ceo_vis.can_see_foreign_projects && ceo_vis.can_route_cross_project && ceo_vis.can_query_foreign_project_scope);
        for non_ceo in [
            ConsoleAgentRole::Explicit,
            ConsoleAgentRole::Implicit,
            ConsoleAgentRole::Memory,
            ConsoleAgentRole::Patrol,
            ConsoleAgentRole::Auditor,
        ] {
            let vis = lookup_scope_visibility(non_ceo);
            assert!(!vis.can_see_foreign_projects);
            assert!(!vis.can_route_cross_project);
            assert!(!vis.can_query_foreign_project_scope);
        }
        assert_eq!(
            lookup_scope_visibility(ConsoleAgentRole::Explicit).cross_project_coord_policy,
            CrossProjectCoordPolicy::ResourceConflictOrExplicitUserRequestOnly
        );
    }

    #[test]
    fn task_dispatch_policy_table_covers_every_profile() {
        for r in ROLE_SCOPE_AND_TOOL_TABLE {
            let dp = lookup_task_dispatch_policy(r.profile);
            assert_eq!(dp.profile, r.profile);
        }
        assert!(!lookup_task_dispatch_policy(RoleProfileId::Worker).can_create_subtasks);
        assert!(lookup_task_dispatch_policy(RoleProfileId::Implicit).can_create_subtasks);
        assert!(lookup_task_dispatch_policy(RoleProfileId::Implicit).blocks_cross_project_dispatch);
        assert_eq!(
            lookup_task_dispatch_policy(RoleProfileId::Implicit).default_local_subagent_role,
            Some(SubagentRole::Worker)
        );
        assert!(lookup_task_dispatch_policy(RoleProfileId::Ceo).can_forward_cross_project_parent_ticket);
        assert!(!lookup_task_dispatch_policy(RoleProfileId::Explicit).can_forward_cross_project_parent_ticket);
    }

    #[test]
    fn sandbox_mode_policy_table_covers_turbo_and_re_auto_laws() {
        for mode in [
            SandboxMode::Turbo,
            SandboxMode::ReAuto,
            SandboxMode::WorkspaceWrite,
            SandboxMode::ReadOnly,
            SandboxMode::Unrestricted,
        ] {
            assert_eq!(lookup_sandbox_mode_policy(mode).mode, mode);
        }
        let turbo = lookup_sandbox_mode_policy(SandboxMode::Turbo);
        assert!(turbo.non_critical_paths_writable);
        assert!(turbo.non_critical_bulk_delete_allowed);
        assert!(turbo.critical_path_single_file_delete_allowed);
        assert!(!turbo.critical_path_bulk_delete_allowed);
        assert!(turbo.dangerous_command_blocked);

        let re_auto = lookup_sandbox_mode_policy(SandboxMode::ReAuto);
        assert!(!re_auto.non_critical_paths_writable);
        assert!(!re_auto.non_critical_bulk_delete_allowed);
        assert_eq!(re_auto.approval_route_on_guard, ApprovalRouteTarget::ProjectExplicit);
        assert!(re_auto.explicit_auto_approves_necessary_ops);
    }
}
