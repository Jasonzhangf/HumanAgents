//! Global Single-Source Table-Driven Role, Dual-Lane Dispatch, Visibility & Single-Hop Approval Policy.
//!
//! Converges five previously split role tables (`ROLE_SCOPE_AND_TOOL_TABLE`,
//! `TASK_DISPATCH_POLICY_TABLE`, `SCOPE_VISIBILITY_TABLE`, `APPROVAL_AUTHORITY_TABLE`,
//! and `APPROVAL_ESCALATION_STEP_TABLE`) into **ONE authoritative `SWARM_ROLE_POLICY_TABLE`**
//! (1 canonical row per `RoleProfileId`), paired with `APPROVAL_RESOLUTION_TABLE` and
//! `SANDBOX_MODE_POLICY_TABLE`.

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossProjectCoordPolicy {
    Unrestricted,
    ResourceConflictOrExplicitUserRequestOnly,
    Forbidden,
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
    /// Route single-hop directly to `"human"` (`requires_human = true`).
    Human,
    /// Strictly forbidden (Fail-Closed refusal).
    Forbidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRouteEntry {
    pub route: ApprovalRouteTarget,
    pub requires_human: bool,
    pub rationale: &'static str,
}

impl ApprovalRouteEntry {
    const fn allow(rationale: &'static str) -> Self {
        Self {
            route: ApprovalRouteTarget::SelfDecideNoApproval,
            requires_human: false,
            rationale,
        }
    }
    const fn human(rationale: &'static str) -> Self {
        Self {
            route: ApprovalRouteTarget::Human,
            requires_human: true,
            rationale,
        }
    }
    const fn explicit(rationale: &'static str) -> Self {
        Self {
            route: ApprovalRouteTarget::ProjectExplicit,
            requires_human: false,
            rationale,
        }
    }
    const fn ceo(rationale: &'static str) -> Self {
        Self {
            route: ApprovalRouteTarget::GlobalCeo,
            requires_human: false,
            rationale,
        }
    }
    const fn forbid(rationale: &'static str) -> Self {
        Self {
            route: ApprovalRouteTarget::Forbidden,
            requires_human: false,
            rationale,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleApprovalRoutes {
    pub ask_user: ApprovalRouteEntry,
    pub ask_agent: ApprovalRouteEntry,
    pub workspace_path_sandbox: ApprovalRouteEntry,
    pub destructive_capability: ApprovalRouteEntry,
    pub memory_proposal: ApprovalRouteEntry,
    pub task_close_self_or_child: ApprovalRouteEntry,
    /// When this role calls `approval.escalate`, whether it jumps single-hop directly to `"human"`.
    pub escalate_single_hop_to_human: bool,
}

impl RoleApprovalRoutes {
    pub const fn entry_for(&self, trigger: ApprovalTrigger) -> ApprovalRouteEntry {
        match trigger {
            ApprovalTrigger::AskUser => self.ask_user,
            ApprovalTrigger::AskAgent => self.ask_agent,
            ApprovalTrigger::WorkspacePathSandbox => self.workspace_path_sandbox,
            ApprovalTrigger::DestructiveCapability => self.destructive_capability,
            ApprovalTrigger::MemoryProposal => self.memory_proposal,
            ApprovalTrigger::TaskCloseSelfOrChild => self.task_close_self_or_child,
        }
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeVisibilityRule {
    pub role: ConsoleAgentRole,
    pub can_see_foreign_projects: bool,
    pub can_route_cross_project: bool,
    pub can_query_foreign_project_scope: bool,
    pub cross_project_coord_policy: CrossProjectCoordPolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmRolePolicyRow {
    pub id: &'static str,
    pub profile: RoleProfileId,
    pub scope: RoleScopeAndToolRule,
    pub dispatch: TaskDispatchPolicyRule,
    pub visibility: ScopeVisibilityRule,
    pub approval_routes: RoleApprovalRoutes,
}

const VIS_CEO: ScopeVisibilityRule = ScopeVisibilityRule {
    role: ConsoleAgentRole::Ceo,
    can_see_foreign_projects: true,
    can_route_cross_project: true,
    can_query_foreign_project_scope: true,
    cross_project_coord_policy: CrossProjectCoordPolicy::Unrestricted,
};
const VIS_EXPLICIT: ScopeVisibilityRule = ScopeVisibilityRule {
    role: ConsoleAgentRole::Explicit,
    can_see_foreign_projects: false,
    can_route_cross_project: false,
    can_query_foreign_project_scope: false,
    cross_project_coord_policy: CrossProjectCoordPolicy::ResourceConflictOrExplicitUserRequestOnly,
};
const fn vis_isolated(role: ConsoleAgentRole) -> ScopeVisibilityRule {
    ScopeVisibilityRule {
        role,
        can_see_foreign_projects: false,
        can_route_cross_project: false,
        can_query_foreign_project_scope: false,
        cross_project_coord_policy: CrossProjectCoordPolicy::Forbidden,
    }
}

const ROUTES_CEO: RoleApprovalRoutes = RoleApprovalRoutes {
    ask_user: ApprovalRouteEntry::human("CEO 在外部阻塞/高危/产品决策时单跳直达 human"),
    ask_agent: ApprovalRouteEntry::ceo("远端 local_president 可通过 ask.agent 上报全局 CEO 主控"),
    workspace_path_sandbox: ApprovalRouteEntry::allow("CEO 免除工作区路径沙箱阻塞"),
    destructive_capability: ApprovalRouteEntry::human("高危破坏性能力单跳直达 human 审批"),
    memory_proposal: ApprovalRouteEntry::human("记忆提案单跳直达 human 确认"),
    task_close_self_or_child: ApprovalRouteEntry::allow("CEO 可直接关闭无活跃子任务的任务"),
    escalate_single_hop_to_human: true,
};
const ROUTES_EXPLICIT: RoleApprovalRoutes = RoleApprovalRoutes {
    ask_user: ApprovalRouteEntry::human("显式 Agent 发起的 ask.user 单跳直达 human"),
    ask_agent: ApprovalRouteEntry::ceo("跨项目协调通过 ask.agent 上报全局 CEO"),
    workspace_path_sandbox: ApprovalRouteEntry::allow("显式 Agent 免除路径沙箱阻塞"),
    destructive_capability: ApprovalRouteEntry::human("高危破坏性能力单跳直达 human 审批"),
    memory_proposal: ApprovalRouteEntry::human("记忆提案单跳直达 human 确认"),
    task_close_self_or_child: ApprovalRouteEntry::allow("显式 Agent 可直接关闭无活跃子任务的任务"),
    escalate_single_hop_to_human: true,
};
const ROUTES_IMPLICIT: RoleApprovalRoutes = RoleApprovalRoutes {
    ask_user: ApprovalRouteEntry::forbid("非显式 Agent 严禁调用 ask.user"),
    ask_agent: ApprovalRouteEntry::explicit("内部协作请示交回签发显式 Agent/父任务"),
    workspace_path_sandbox: ApprovalRouteEntry::explicit("越界路径申请交本项目显式 Agent（人类亦可一键直批）"),
    destructive_capability: ApprovalRouteEntry::human("高危破坏性能力单跳直达 human 审批，任何 Agent 不得代批"),
    memory_proposal: ApprovalRouteEntry::explicit("隐式层不可直接向人类弹记忆审批"),
    task_close_self_or_child: ApprovalRouteEntry::allow("隐式编排可关闭自身派发的已完成子任务"),
    escalate_single_hop_to_human: false,
};
const ROUTES_MEMORY: RoleApprovalRoutes = RoleApprovalRoutes {
    ask_user: ApprovalRouteEntry::forbid("记忆 Agent 严禁调用 ask.user"),
    ask_agent: ApprovalRouteEntry::explicit("记忆 Agent 内部请示走 ask.agent"),
    workspace_path_sandbox: ApprovalRouteEntry::allow("记忆 Agent 只读免除工作区路径沙箱阻塞"),
    destructive_capability: ApprovalRouteEntry::human("破坏性能力单跳直达 human 审批"),
    memory_proposal: ApprovalRouteEntry::human("记忆提案单跳直达 human 批准入库"),
    task_close_self_or_child: ApprovalRouteEntry::forbid("记忆 Agent 通过 turn.end 自动收口"),
    escalate_single_hop_to_human: true,
};
const ROUTES_PATROL: RoleApprovalRoutes = RoleApprovalRoutes {
    ask_user: ApprovalRouteEntry::forbid("巡检 Agent 不直接向人类弹审批"),
    ask_agent: ApprovalRouteEntry::explicit("巡检异常经 ask.agent 上报显式 Agent/CEO"),
    workspace_path_sandbox: ApprovalRouteEntry::explicit("巡检越界路径交显式 Agent 裁决"),
    destructive_capability: ApprovalRouteEntry::human("破坏性能力单跳直达 human 审批"),
    memory_proposal: ApprovalRouteEntry::forbid("巡检 Agent 不提报记忆提案"),
    task_close_self_or_child: ApprovalRouteEntry::forbid("巡检任务通过 turn.end 收口"),
    escalate_single_hop_to_human: true,
};
const ROUTES_AUDITOR: RoleApprovalRoutes = RoleApprovalRoutes {
    ask_user: ApprovalRouteEntry::forbid("只读审计角色默认不弹权限审批"),
    ask_agent: ApprovalRouteEntry::explicit("审计发现交回发起方"),
    workspace_path_sandbox: ApprovalRouteEntry::allow("审计角色只读，不阻断读路径"),
    destructive_capability: ApprovalRouteEntry::forbid("只读审计角色禁止执行破坏性操作"),
    memory_proposal: ApprovalRouteEntry::forbid("审计角色不提报记忆提案"),
    task_close_self_or_child: ApprovalRouteEntry::forbid("只读审计子任务通过 turn.end 收口"),
    escalate_single_hop_to_human: true,
};

const fn leaf_no_dispatch(profile: RoleProfileId, blocks_cross_project: bool) -> TaskDispatchPolicyRule {
    TaskDispatchPolicyRule {
        profile,
        can_create_subtasks: false,
        blocks_cross_project_dispatch: blocks_cross_project,
        strips_subagent_fields_on_local: false,
        allows_reviewer_override_on_local: false,
        normalizes_local_manager_target_to_implicit: false,
        default_local_subagent_role: None,
        checks_review_rejection_circuit_breaker: false,
        can_forward_cross_project_parent_ticket: false,
    }
}

/// @table:permissions object=SwarmRolePolicy module=approval_authority
/// Global single-source table unifying execution scope, runtime concurrency, dual-lane Swarm
/// dispatch, cross-project visibility, and single-hop approval routing across all 12 role profiles.
pub const SWARM_ROLE_POLICY_TABLE: &[SwarmRolePolicyRow] = &[
    SwarmRolePolicyRow {
        id: "ceo",
        profile: RoleProfileId::Ceo,
        scope: RoleScopeAndToolRule {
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
            rationale: "全局总控 CEO：支持直派并行 Subagent 与可选 :implicit 双车道，turn.end 无条件让出槽位，高危审批单跳直达 human",
        },
        dispatch: TaskDispatchPolicyRule {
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
        visibility: VIS_CEO,
        approval_routes: ROUTES_CEO,
    },
    SwarmRolePolicyRow {
        id: "explicit",
        profile: RoleProfileId::Explicit,
        scope: RoleScopeAndToolRule {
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
            blocks_unresolved_bug_on_turn_end: false,
            is_control_plane_slot: true,
            allows_concurrent_runtime: false,
            close_authority_scope: TaskCloseAuthorityScope::ProjectAdmin,
            tool_config_authority: ToolConfigAuthority::ProjectLocal,
            rationale: "项目显式 Agent：对外唯一项目入口，负责分类、业务建档与移交 Implicit 唯一编排，活跃未结案 Ticket 受停机守恒约束",
        },
        dispatch: TaskDispatchPolicyRule {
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
        visibility: VIS_EXPLICIT,
        approval_routes: ROUTES_EXPLICIT,
    },
    SwarmRolePolicyRow {
        id: "implicit",
        profile: RoleProfileId::Implicit,
        scope: RoleScopeAndToolRule {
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
            requires_review_receipt_on_turn_end: false,
            blocks_unresolved_bug_on_turn_end: false,
            is_control_plane_slot: false,
            allows_concurrent_runtime: true,
            close_authority_scope: TaskCloseAuthorityScope::SelfOrCreatorOnly,
            tool_config_authority: ToolConfigAuthority::ProjectLocal,
            rationale: "可选后台长程二级编排 :implicit：并发扇出 Subagent，turn.end 无条件让出槽位，独立 Review 仅在 ticket.resolve 出口卡控",
        },
        dispatch: TaskDispatchPolicyRule {
            profile: RoleProfileId::Implicit,
            can_create_subtasks: true,
            blocks_cross_project_dispatch: true,
            strips_subagent_fields_on_local: false,
            allows_reviewer_override_on_local: true,
            normalizes_local_manager_target_to_implicit: true,
            default_local_subagent_role: Some(SubagentRole::Worker),
            checks_review_rejection_circuit_breaker: true,
            can_forward_cross_project_parent_ticket: false,
        },
        visibility: vis_isolated(ConsoleAgentRole::Implicit),
        approval_routes: ROUTES_IMPLICIT,
    },
    SwarmRolePolicyRow {
        id: "worker",
        profile: RoleProfileId::Worker,
        scope: RoleScopeAndToolRule {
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
            rationale: "并行实施 Worker：授予的 writeScope（含独立 git worktree）自动扩展沙箱可写根，完成后经 turn.end 自动唤醒父级",
        },
        dispatch: leaf_no_dispatch(RoleProfileId::Worker, true),
        visibility: vis_isolated(ConsoleAgentRole::Implicit),
        approval_routes: ROUTES_IMPLICIT,
    },
    SwarmRolePolicyRow {
        id: "planner",
        profile: RoleProfileId::Planner,
        scope: RoleScopeAndToolRule {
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
            rationale: "规划子 Agent：只读探索与方案拆解，无写工具",
        },
        dispatch: leaf_no_dispatch(RoleProfileId::Planner, true),
        visibility: vis_isolated(ConsoleAgentRole::Implicit),
        approval_routes: ROUTES_IMPLICIT,
    },
    SwarmRolePolicyRow {
        id: "reviewer",
        profile: RoleProfileId::Reviewer,
        scope: RoleScopeAndToolRule {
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
            rationale: "独立 Reviewer：只读代码与黑盒证据核验，通过 review.write_report 铸造不可伪造 ReviewReceipt 供结案出口查验",
        },
        dispatch: leaf_no_dispatch(RoleProfileId::Reviewer, true),
        visibility: vis_isolated(ConsoleAgentRole::Implicit),
        approval_routes: ROUTES_IMPLICIT,
    },
    SwarmRolePolicyRow {
        id: "auditor_role",
        profile: RoleProfileId::AuditorRole,
        scope: RoleScopeAndToolRule {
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
            rationale: "深度审计角色：只读源码/任务核查并向用户汇报，不写源码、不改台账",
        },
        dispatch: leaf_no_dispatch(RoleProfileId::AuditorRole, false),
        visibility: vis_isolated(ConsoleAgentRole::Auditor),
        approval_routes: ROUTES_AUDITOR,
    },
    SwarmRolePolicyRow {
        id: "auditor_subagent",
        profile: RoleProfileId::AuditorSubagent,
        scope: RoleScopeAndToolRule {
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
            rationale: "内部只读审计子任务：严格只读且禁用交互工具",
        },
        dispatch: leaf_no_dispatch(RoleProfileId::AuditorSubagent, true),
        visibility: vis_isolated(ConsoleAgentRole::Implicit),
        approval_routes: ROUTES_AUDITOR,
    },
    SwarmRolePolicyRow {
        id: "memory",
        profile: RoleProfileId::Memory,
        scope: RoleScopeAndToolRule {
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
            rationale: "记忆 Agent：仅写记忆提案，免除工作区路径沙箱阻塞，提案单跳直达人类批准入库",
        },
        dispatch: leaf_no_dispatch(RoleProfileId::Memory, false),
        visibility: vis_isolated(ConsoleAgentRole::Memory),
        approval_routes: ROUTES_MEMORY,
    },
    SwarmRolePolicyRow {
        id: "patrol",
        profile: RoleProfileId::Patrol,
        scope: RoleScopeAndToolRule {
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
        dispatch: TaskDispatchPolicyRule {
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
        visibility: vis_isolated(ConsoleAgentRole::Patrol),
        approval_routes: ROUTES_PATROL,
    },
    SwarmRolePolicyRow {
        id: "design_author",
        profile: RoleProfileId::DesignAuthor,
        scope: RoleScopeAndToolRule {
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
        dispatch: leaf_no_dispatch(RoleProfileId::DesignAuthor, true),
        visibility: vis_isolated(ConsoleAgentRole::Implicit),
        approval_routes: ROUTES_IMPLICIT,
    },
    SwarmRolePolicyRow {
        id: "design_readonly",
        profile: RoleProfileId::DesignReadOnly,
        scope: RoleScopeAndToolRule {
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
        dispatch: leaf_no_dispatch(RoleProfileId::DesignReadOnly, true),
        visibility: vis_isolated(ConsoleAgentRole::Implicit),
        approval_routes: ROUTES_IMPLICIT,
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

pub fn lookup_swarm_role_policy(profile: RoleProfileId) -> &'static SwarmRolePolicyRow {
    SWARM_ROLE_POLICY_TABLE
        .iter()
        .find(|r| r.profile == profile)
        .expect("SWARM_ROLE_POLICY_TABLE covers every RoleProfileId")
}

pub fn lookup_role_scope_and_tool(profile: RoleProfileId) -> &'static RoleScopeAndToolRule {
    &lookup_swarm_role_policy(profile).scope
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

pub fn lookup_task_dispatch_policy(profile: RoleProfileId) -> &'static TaskDispatchPolicyRule {
    &lookup_swarm_role_policy(profile).dispatch
}

pub fn lookup_scope_visibility(role: ConsoleAgentRole) -> &'static ScopeVisibilityRule {
    let profile = resolve_role_profile_id(role, None, false, false);
    &lookup_swarm_role_policy(profile).visibility
}

pub fn is_external_inbound_role_allowed(role: ConsoleAgentRole) -> bool {
    let profile = resolve_role_profile_id(role, None, false, false);
    lookup_swarm_role_policy(profile).scope.external_inbound_allowed
}

pub fn should_extend_sandbox_with_write_scope(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
) -> bool {
    let profile = resolve_role_profile_id(role, subagent_role, is_design_agent, false);
    lookup_swarm_role_policy(profile).scope.write_scope_extends_sandbox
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

/// Pure projection of `(role, trigger)` directly from `SWARM_ROLE_POLICY_TABLE`.
pub fn lookup_approval_policy(
    role: ConsoleAgentRole,
    trigger: ApprovalTrigger,
) -> Option<ApprovalPolicyRule> {
    let profile = resolve_role_profile_id(role, None, false, false);
    let entry = lookup_swarm_role_policy(profile)
        .approval_routes
        .entry_for(trigger);
    Some(ApprovalPolicyRule {
        role,
        trigger,
        route: entry.route,
        requires_human: entry.requires_human,
        rationale: entry.rationale,
    })
}

/// Pure query: whether `role` is exempt from workspace path sandbox checks (`SWARM_ROLE_POLICY_TABLE`).
pub fn is_role_workspace_sandbox_unrestricted(role: ConsoleAgentRole) -> bool {
    lookup_approval_policy(role, ApprovalTrigger::WorkspacePathSandbox)
        .map(|r| r.route == ApprovalRouteTarget::SelfDecideNoApproval)
        .unwrap_or(false)
}

/// Pure query: resolves escalation route and `requires_human` flag from `SWARM_ROLE_POLICY_TABLE`.
pub fn resolve_escalation_route(
    role: ConsoleAgentRole,
    trigger: ApprovalTrigger,
) -> (ApprovalRouteTarget, bool) {
    match lookup_approval_policy(role, trigger) {
        Some(rule) => (rule.route, rule.requires_human),
        None => (ApprovalRouteTarget::Forbidden, false),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalResolutionRule {
    pub id: &'static str,
    pub channel: &'static str,
    pub approval_scope: &'static str,
    pub decision: &'static str,
    pub allowed: bool,
    pub rationale: &'static str,
}

/// @table:decisions object=ApprovalResolution module=approval_policy
/// Single-hop resolution authority matrix: Human channel has universal direct authority across
/// all scopes (never blocked by internal agent relays); Agent channel cannot grant destructive capabilities.
pub const APPROVAL_RESOLUTION_TABLE: &[ApprovalResolutionRule] = &[
    ApprovalResolutionRule {
        id: "human_universal",
        channel: "human",
        approval_scope: "any",
        decision: "approve|reject",
        allowed: true,
        rationale: "人类通道拥有全局单跳直接裁决权（可一键批准或拒绝任何人类级与内部挂起审批，零多跳等待）",
    },
    ApprovalResolutionRule {
        id: "agent_internal",
        channel: "agent",
        approval_scope: "internal_agent_only",
        decision: "approve|reject|escalate",
        allowed: true,
        rationale: "显式 Agent / CEO 可通过 Agent 通道自主批准、拒绝或单跳升级至人类",
    },
    ApprovalResolutionRule {
        id: "agent_deny_human_capability",
        channel: "agent",
        approval_scope: "human_only_capability",
        decision: "approve",
        allowed: false,
        rationale: "人类专属破坏性能力（如 BulkDelete）严禁任何 Agent 通道代批，自动单跳升级至人类通道",
    },
    ApprovalResolutionRule {
        id: "external_reject_only",
        channel: "external",
        approval_scope: "any",
        decision: "reject",
        allowed: true,
        rationale: "外部协议通道（ACP）保留完整拒绝/终止权限，但不可授予人类专属破坏性能力",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalResolutionDirective {
    /// Proceed with normal approve / reject / escalate handling.
    Proceed,
    /// Accept the API call, refuse the capability grant (`ApprovalOutcome::Refused`),
    /// and re-escalate single-hop to the human layer without granting the destructive capability.
    RefuseAndEscalateToHuman,
}

/// Pure guard driven directly by `APPROVAL_RESOLUTION_TABLE`:
/// - `ApprovalChannel::Human` can directly approve or reject ANY pending approval in 1 hop.
/// - Non-human channels attempting to approve a human-only `BlockedCapability` are redirected to `human`.
/// - Non-human channels cannot approve an item already routed to `requires_human = true` / `current_approver == "human"`.
pub fn authorize_approval_resolution(
    channel: ApprovalChannel,
    decision: &str,
    requires_human: bool,
    current_approver: &str,
    _requested_by: &str,
    blocked_capability: Option<BlockedCapability>,
) -> Result<ApprovalResolutionDirective, String> {
    let norm = decision.trim().to_ascii_lowercase();
    if channel.is_human_authority() {
        if norm == "escalate" {
            return Err("当前已由人类通道裁决，无需继续向上升级".to_string());
        }
        return Ok(ApprovalResolutionDirective::Proceed);
    }
    if matches!(norm.as_str(), "approve" | "approved") {
        if blocked_capability.is_some() {
            return Ok(ApprovalResolutionDirective::RefuseAndEscalateToHuman);
        }
        if requires_human || current_approver == "human" {
            return Err("该审批需由人类直接确认（requires_human=true），Agent 通道无权代批".to_string());
        }
    }
    Ok(ApprovalResolutionDirective::Proceed)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedApprovalEscalation {
    pub next_approver: String,
    pub requires_human: bool,
    pub wake_internal_approver: bool,
}

/// Pure single-hop escalation resolver driven by `SWARM_ROLE_POLICY_TABLE`:
/// - Any `has_blocked_capability` OR any manager/role with `escalate_single_hop_to_human == true`
///   jumps **single-hop directly to `"human"`** (no forced `project:explicit -> global:ceo -> human` relay!).
pub fn resolve_next_approval_escalation(
    current_approver: &str,
    escalation_chain: &[String],
    has_blocked_capability: bool,
) -> Result<ResolvedApprovalEscalation, String> {
    if current_approver == "human" {
        return Err("当前审批已处于人类层级（human），无法继续向上升级".to_string());
    }
    if has_blocked_capability {
        return Ok(ResolvedApprovalEscalation {
            next_approver: "human".to_string(),
            requires_human: true,
            wake_internal_approver: false,
        });
    }
    let approver_role = ConsoleAgentRole::from_agent_key(current_approver);
    let approver_profile = resolve_role_profile_id(approver_role, None, false, false);
    if lookup_swarm_role_policy(approver_profile)
        .approval_routes
        .escalate_single_hop_to_human
    {
        return Ok(ResolvedApprovalEscalation {
            next_approver: "human".to_string(),
            requires_human: true,
            wake_internal_approver: false,
        });
    }
    let pos = escalation_chain
        .iter()
        .position(|x| x == current_approver)
        .ok_or_else(|| {
            format!("当前审批人 `{current_approver}` 不在升级链中，框架拒绝猜测默认目标")
        })?;
    let next_approver = escalation_chain.get(pos + 1).cloned().ok_or_else(|| {
        format!("升级链中 `{current_approver}` 之后缺少下一级审批人")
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

/// @table:permissions object=SandboxModePolicy module=sandbox_mode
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
        description: "TURBO 模式：非关键路径与 writeScope 默认可读可写；关键危险操作与关键路径批量删除单跳直达人类审批。",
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
        description: "Re-Auto 模式：遇到权限/沙箱审批时交给显式 Agent 做安全评估（人类亦可单跳直接裁决）。",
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
        description: "工作区写入模式：工作区及预授权路径可写，越界路径经显式 Agent 或人类单跳审批。",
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
        description: "完全无限制模式（仅用于显式解除隔离的场景）。",
    },
];

pub fn lookup_sandbox_mode_policy(mode: SandboxMode) -> &'static SandboxModePolicyRule {
    SANDBOX_MODE_POLICY_TABLE
        .iter()
        .find(|r| r.mode == mode)
        .expect("SANDBOX_MODE_POLICY_TABLE covers every SandboxMode")
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalKindEventRow {
    pub kind: ha_types::ApprovalKind,
    pub event_kind_on_human: &'static str,
    pub event_kind_on_agent: &'static str,
}

// @table:decisions object=ApprovalKindEvent module=approval_policy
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

const ALL_CONSOLE_ROLES: &[ConsoleAgentRole] = &[
    ConsoleAgentRole::Ceo,
    ConsoleAgentRole::Explicit,
    ConsoleAgentRole::Implicit,
    ConsoleAgentRole::Memory,
    ConsoleAgentRole::Patrol,
    ConsoleAgentRole::Auditor,
];
const ALL_APPROVAL_TRIGGERS: &[ApprovalTrigger] = &[
    ApprovalTrigger::AskUser,
    ApprovalTrigger::AskAgent,
    ApprovalTrigger::WorkspacePathSandbox,
    ApprovalTrigger::DestructiveCapability,
    ApprovalTrigger::MemoryProposal,
    ApprovalTrigger::TaskCloseSelfOrChild,
];

pub fn projected_approval_authority_rules() -> Vec<ApprovalPolicyRule> {
    let mut out = Vec::with_capacity(ALL_CONSOLE_ROLES.len() * ALL_APPROVAL_TRIGGERS.len());
    for &role in ALL_CONSOLE_ROLES {
        for &trigger in ALL_APPROVAL_TRIGGERS {
            if let Some(rule) = lookup_approval_policy(role, trigger) {
                out.push(rule);
            }
        }
    }
    out
}

/// Generates a structured JSON representation of `SWARM_ROLE_POLICY_TABLE`
/// (with backward-compatible projected slices for `GET /api/system/approval-matrix`).
pub fn export_approval_authority_matrix_json() -> Value {
    let role_scopes: Vec<&RoleScopeAndToolRule> =
        SWARM_ROLE_POLICY_TABLE.iter().map(|r| &r.scope).collect();
    let visibilities: Vec<&ScopeVisibilityRule> = ALL_CONSOLE_ROLES
        .iter()
        .map(|&r| lookup_scope_visibility(r))
        .collect();
    let authority_rules = projected_approval_authority_rules();
    json!({
        "ok": true,
        "sourceOfTruth": "crates/ha-operators/src/fsm/approval_policy_op.rs::SWARM_ROLE_POLICY_TABLE",
        "swarmRolePolicies": SWARM_ROLE_POLICY_TABLE,
        "sandboxModePolicies": SANDBOX_MODE_POLICY_TABLE,
        "scopeVisibility": visibilities,
        "roleScopeAndTools": role_scopes,
        "authorityRules": authority_rules,
        "resolutionRules": APPROVAL_RESOLUTION_TABLE,
    })
}

/// Generates a human-readable Markdown table directly from `SWARM_ROLE_POLICY_TABLE`
/// and `APPROVAL_RESOLUTION_TABLE`.
pub fn export_approval_authority_matrix_markdown() -> String {
    let mut out = String::from(
        "# HumanAgent Swarm 角色与单跳权限审批总表（由代码唯一真源生成）\n\n\
         > 真源：`crates/ha-operators/src/fsm/approval_policy_op.rs::SWARM_ROLE_POLICY_TABLE`（接口：`GET /api/system/approval-matrix`）\n\n\
         ## 一、角色能力与单跳路由矩阵（SWARM_ROLE_POLICY_TABLE）\n\n\
         | 角色 | 触发场景 | 路由去向 | 需人类审批 | 说明 |\n\
         |---|---|---|---|---|\n",
    );
    for r in projected_approval_authority_rules() {
        out.push_str(&format!(
            "| `{:?}` | `{:?}` | `{:?}` | `{}` | {} |\n",
            r.role, r.trigger, r.route, r.requires_human, r.rationale
        ));
    }
    out.push_str(
        "\n## 二、单跳审批裁决权限矩阵（APPROVAL_RESOLUTION_TABLE）\n\n\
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

    #[test]
    fn swarm_role_policy_table_covers_all_12_profiles_without_duplicates() {
        let mut seen = Vec::new();
        for row in SWARM_ROLE_POLICY_TABLE {
            assert!(!seen.contains(&row.profile), "duplicate profile {:?}", row.profile);
            assert_eq!(row.scope.profile, row.profile);
            assert_eq!(row.dispatch.profile, row.profile);
            // Contract 4: turn.end is decoupled from full delivery Review across all roles;
            // Explicit retains active-ticket driver conservation on turn.end.
            assert!(!row.scope.requires_review_receipt_on_turn_end);
            assert!(!row.scope.blocks_unresolved_bug_on_turn_end);
            seen.push(row.profile);
        }
        assert_eq!(SWARM_ROLE_POLICY_TABLE.len(), 12);
        assert_eq!(projected_approval_authority_rules().len(), 36);
    }

    #[test]
    fn dual_lane_dispatch_and_single_hop_human_approval_laws_hold() {
        // Contract 2: Explicit & CEO delegate project orchestration to Implicit (single execution leader)
        for mgr in [RoleProfileId::Ceo, RoleProfileId::Explicit] {
            let dp = lookup_task_dispatch_policy(mgr);
            assert!(dp.can_create_subtasks);
            assert!(dp.strips_subagent_fields_on_local);
            assert!(dp.allows_reviewer_override_on_local);
            assert!(dp.normalizes_local_manager_target_to_implicit);
        }

        // Human channel has universal single-hop resolution authority (both human_required & internal pending)
        assert_eq!(
            authorize_approval_resolution(
                ApprovalChannel::Human,
                "approve",
                false,
                "proj-a:explicit",
                "proj-a:implicit",
                None,
            ),
            Ok(ApprovalResolutionDirective::Proceed)
        );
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

        // Single-hop escalation: project:explicit escalating jumps straight to "human" (never bounces via global:ceo)
        let chain = vec![
            "proj-a:implicit".to_string(),
            "proj-a:explicit".to_string(),
            "global:ceo".to_string(),
            "human".to_string(),
        ];
        let esc = resolve_next_approval_escalation("proj-a:explicit", &chain, false).unwrap();
        assert_eq!(esc.next_approver, "human");
        assert!(esc.requires_human);
        assert!(!esc.wake_internal_approver);
    }

    #[test]
    fn sandbox_exemption_visibility_and_exporters_match_unified_table() {
        assert!(is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Explicit));
        assert!(is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Ceo));
        assert!(is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Memory));
        assert!(is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Auditor));
        assert!(!is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Implicit));
        assert!(!is_role_workspace_sandbox_unrestricted(ConsoleAgentRole::Patrol));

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
        assert!(is_external_inbound_role_allowed(ConsoleAgentRole::Ceo));
        assert!(is_external_inbound_role_allowed(ConsoleAgentRole::Explicit));
        assert!(!is_external_inbound_role_allowed(ConsoleAgentRole::Implicit));

        let md = export_approval_authority_matrix_markdown();
        assert!(md.contains("SWARM_ROLE_POLICY_TABLE"));
        assert!(md.contains("APPROVAL_RESOLUTION_TABLE"));
        let js = export_approval_authority_matrix_json();
        assert_eq!(js["swarmRolePolicies"].as_array().unwrap().len(), 12);
        assert_eq!(js["authorityRules"].as_array().unwrap().len(), 36);
    }
}
