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
    Reviewer,
    AuditorRole,
    AuditorSubagent,
    TechMasterRole,
    TechMasterSubagent,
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

const EXECUTION_SCOPE_WRITE_AUTHORITY: &[(ExecutionScopeKind, bool)] = &[
    (ExecutionScopeKind::Global, true),
    (ExecutionScopeKind::ProjectWorkspace, true),
    (ExecutionScopeKind::WriteScopeOrWorkspace, true),
    (ExecutionScopeKind::DesignDocOnly, true),
    (ExecutionScopeKind::MemoryRootOnly, false),
    (ExecutionScopeKind::ReadOnly, false),
];

impl ExecutionScopeKind {
    pub fn allows_write_authority(self) -> bool {
        appsdk_table_engine::find_rule(EXECUTION_SCOPE_WRITE_AUTHORITY, |r| r.0 == self).expect("unique table rule")
            .expect("EXECUTION_SCOPE_WRITE_AUTHORITY covers every ExecutionScopeKind")
            .1
    }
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
    pub chat_surface_allowed: bool,
    pub write_scope_extends_sandbox: bool,
    pub can_ask_user: bool,
    pub can_approve_internal: bool,
    pub can_approve_human: bool,
    pub can_force_reopen_or_resume: bool,
    pub can_emit_user_chat: bool,
    pub can_use_human_takeover_or_vault: bool,
    pub can_manage_global_workspace: bool,
    pub can_manage_all_patrol_jobs: bool,
    pub self_closes_on_turn_end: bool,
    pub requires_review_receipt_on_turn_end: bool,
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
    pub can_submit_to_ceo: bool,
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
    can_submit_to_ceo: true,
    cross_project_coord_policy: CrossProjectCoordPolicy::Unrestricted,
};
const VIS_EXPLICIT: ScopeVisibilityRule = ScopeVisibilityRule {
    role: ConsoleAgentRole::Explicit,
    can_see_foreign_projects: false,
    can_route_cross_project: false,
    can_query_foreign_project_scope: false,
    can_submit_to_ceo: true,
    cross_project_coord_policy: CrossProjectCoordPolicy::ResourceConflictOrExplicitUserRequestOnly,
};
const fn vis_isolated(role: ConsoleAgentRole) -> ScopeVisibilityRule {
    ScopeVisibilityRule {
        role,
        can_see_foreign_projects: false,
        can_route_cross_project: false,
        can_query_foreign_project_scope: false,
        can_submit_to_ceo: false,
        cross_project_coord_policy: CrossProjectCoordPolicy::Forbidden,
    }
}
const fn vis_global_singleton(
    role: ConsoleAgentRole,
    can_route_cross_project: bool,
) -> ScopeVisibilityRule {
    ScopeVisibilityRule {
        role,
        can_see_foreign_projects: true,
        can_route_cross_project,
        can_query_foreign_project_scope: true,
        can_submit_to_ceo: can_route_cross_project,
        cross_project_coord_policy: if can_route_cross_project {
            CrossProjectCoordPolicy::Unrestricted
        } else {
            CrossProjectCoordPolicy::Forbidden
        },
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
    ask_agent: ApprovalRouteEntry::human("交互与项目显式 Agent 的请示/审批直达 human，不绕 CEO"),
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
const ROUTES_TECH_MASTER: RoleApprovalRoutes = RoleApprovalRoutes {
    ask_user: ApprovalRouteEntry::human("技术大师仅在目标歧义或执行不可信样本/设备变更前向人类确认"),
    ask_agent: ApprovalRouteEntry::explicit("技术大师子任务通过 ask.agent 回传发起方"),
    workspace_path_sandbox: ApprovalRouteEntry::explicit("越界写入路径交显式 Agent 或人类确认"),
    destructive_capability: ApprovalRouteEntry::human("破坏性能力单跳直达 human 审批"),
    memory_proposal: ApprovalRouteEntry::forbid("技术大师不提报记忆提案"),
    task_close_self_or_child: ApprovalRouteEntry::allow("技术大师独立会话可关闭自身任务"),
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
            chat_surface_allowed: true,
            write_scope_extends_sandbox: true,
            can_ask_user: true,
            can_approve_internal: true,
            can_approve_human: false,
            can_force_reopen_or_resume: true,
            can_emit_user_chat: true,
            can_use_human_takeover_or_vault: true,
            can_manage_global_workspace: true,
            can_manage_all_patrol_jobs: true,
            self_closes_on_turn_end: false,
            requires_review_receipt_on_turn_end: false,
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
            can_forward_cross_project_parent_ticket: false,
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
            chat_surface_allowed: true,
            write_scope_extends_sandbox: true,
            can_ask_user: true,
            can_approve_internal: true,
            can_approve_human: false,
            can_force_reopen_or_resume: true,
            can_emit_user_chat: true,
            can_use_human_takeover_or_vault: true,
            can_manage_global_workspace: false,
            can_manage_all_patrol_jobs: false,
            self_closes_on_turn_end: false,
            requires_review_receipt_on_turn_end: false,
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
            chat_surface_allowed: false,
            write_scope_extends_sandbox: true,
            can_ask_user: false,
            can_approve_internal: false,
            can_approve_human: false,
            can_force_reopen_or_resume: false,
            can_emit_user_chat: false,
            can_use_human_takeover_or_vault: false,
            can_manage_global_workspace: false,
            can_manage_all_patrol_jobs: false,
            self_closes_on_turn_end: false,
            requires_review_receipt_on_turn_end: false,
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
            execution_scope: ExecutionScopeKind::ProjectWorkspace,
            external_inbound_allowed: false,
            chat_surface_allowed: false,
            write_scope_extends_sandbox: false,
            can_ask_user: false,
            can_approve_internal: false,
            can_approve_human: false,
            can_force_reopen_or_resume: false,
            can_emit_user_chat: false,
            can_use_human_takeover_or_vault: false,
            can_manage_global_workspace: false,
            can_manage_all_patrol_jobs: false,
            self_closes_on_turn_end: false,
            requires_review_receipt_on_turn_end: false,
            is_control_plane_slot: false,
            allows_concurrent_runtime: true,
            close_authority_scope: TaskCloseAuthorityScope::SelfOrCreatorOnly,
            tool_config_authority: ToolConfigAuthority::LeafExecutionOnly,
            rationale: "并行实施 Worker：在绑定的工程工作树内执行，writeScope 仅表达分工；完成后经 turn.end 自动唤醒父级",
        },
        dispatch: leaf_no_dispatch(RoleProfileId::Worker, true),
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
            chat_surface_allowed: false,
            write_scope_extends_sandbox: false,
            can_ask_user: false,
            can_approve_internal: false,
            can_approve_human: false,
            can_force_reopen_or_resume: false,
            can_emit_user_chat: false,
            can_use_human_takeover_or_vault: false,
            can_manage_global_workspace: false,
            can_manage_all_patrol_jobs: false,
            self_closes_on_turn_end: false,
            requires_review_receipt_on_turn_end: false,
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
            chat_surface_allowed: true,
            write_scope_extends_sandbox: false,
            can_ask_user: true,
            can_approve_internal: false,
            can_approve_human: false,
            can_force_reopen_or_resume: false,
            can_emit_user_chat: false,
            can_use_human_takeover_or_vault: false,
            can_manage_global_workspace: false,
            can_manage_all_patrol_jobs: false,
            self_closes_on_turn_end: false,
            requires_review_receipt_on_turn_end: false,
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
            chat_surface_allowed: false,
            write_scope_extends_sandbox: false,
            can_ask_user: false,
            can_approve_internal: false,
            can_approve_human: false,
            can_force_reopen_or_resume: false,
            can_emit_user_chat: false,
            can_use_human_takeover_or_vault: false,
            can_manage_global_workspace: false,
            can_manage_all_patrol_jobs: false,
            self_closes_on_turn_end: false,
            requires_review_receipt_on_turn_end: false,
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
        id: "tech_master_role",
        profile: RoleProfileId::TechMasterRole,
        scope: RoleScopeAndToolRule {
            profile: RoleProfileId::TechMasterRole,
            base_role: ConsoleAgentRole::TechMaster,
            subagent_role: None,
            execution_scope: ExecutionScopeKind::ProjectWorkspace,
            external_inbound_allowed: false,
            chat_surface_allowed: true,
            write_scope_extends_sandbox: true,
            can_ask_user: true,
            can_approve_internal: true,
            can_approve_human: false,
            can_force_reopen_or_resume: false,
            can_emit_user_chat: true,
            can_use_human_takeover_or_vault: false,
            can_manage_global_workspace: false,
            can_manage_all_patrol_jobs: false,
            self_closes_on_turn_end: false,
            requires_review_receipt_on_turn_end: false,
            is_control_plane_slot: true,
            allows_concurrent_runtime: false,
            close_authority_scope: TaskCloseAuthorityScope::SelfOrCreatorOnly,
            tool_config_authority: ToolConfigAuthority::ProjectLocal,
            rationale: "技术大师（Crack Anything）：与 Explicit 共享会话时可自主裁决内部审批，直连用户与全量工程/逆向工具，专注技术攻坚，不处理 Ticket/Bug/巡检/记忆",
        },
        dispatch: leaf_no_dispatch(RoleProfileId::TechMasterRole, false),
        visibility: vis_isolated(ConsoleAgentRole::TechMaster),
        approval_routes: ROUTES_TECH_MASTER,
    },
    SwarmRolePolicyRow {
        id: "tech_master_subagent",
        profile: RoleProfileId::TechMasterSubagent,
        scope: RoleScopeAndToolRule {
            profile: RoleProfileId::TechMasterSubagent,
            base_role: ConsoleAgentRole::Implicit,
            subagent_role: Some(SubagentRole::TechMaster),
            execution_scope: ExecutionScopeKind::WriteScopeOrWorkspace,
            external_inbound_allowed: false,
            chat_surface_allowed: false,
            write_scope_extends_sandbox: true,
            can_ask_user: false,
            can_approve_internal: false,
            can_approve_human: false,
            can_force_reopen_or_resume: false,
            can_emit_user_chat: false,
            can_use_human_takeover_or_vault: false,
            can_manage_global_workspace: false,
            can_manage_all_patrol_jobs: false,
            self_closes_on_turn_end: false,
            requires_review_receipt_on_turn_end: false,
            is_control_plane_slot: false,
            allows_concurrent_runtime: true,
            close_authority_scope: TaskCloseAuthorityScope::SelfOrCreatorOnly,
            tool_config_authority: ToolConfigAuthority::LeafExecutionOnly,
            rationale: "内部技术大师子任务：全量工程与逆向执行能力，禁用人类交互工具",
        },
        dispatch: leaf_no_dispatch(RoleProfileId::TechMasterSubagent, true),
        visibility: vis_isolated(ConsoleAgentRole::Implicit),
        approval_routes: ROUTES_IMPLICIT,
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
            chat_surface_allowed: false,
            write_scope_extends_sandbox: false,
            can_ask_user: false,
            can_approve_internal: false,
            can_approve_human: false,
            can_force_reopen_or_resume: false,
            can_emit_user_chat: false,
            can_use_human_takeover_or_vault: false,
            can_manage_global_workspace: false,
            can_manage_all_patrol_jobs: false,
            self_closes_on_turn_end: true,
            requires_review_receipt_on_turn_end: false,
            is_control_plane_slot: false,
            allows_concurrent_runtime: true,
            close_authority_scope: TaskCloseAuthorityScope::SelfOrCreatorOnly,
            tool_config_authority: ToolConfigAuthority::MemoryProposalOnly,
            rationale: "全局单例记忆 Agent（global:memory）：跨项目只读提炼记忆提案，与 global:patrol 共享最多 2 后台并发槽位",
        },
        dispatch: leaf_no_dispatch(RoleProfileId::Memory, false),
        visibility: vis_global_singleton(ConsoleAgentRole::Memory, false),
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
            chat_surface_allowed: false,
            write_scope_extends_sandbox: true,
            can_ask_user: false,
            can_approve_internal: false,
            can_approve_human: false,
            can_force_reopen_or_resume: false,
            can_emit_user_chat: false,
            can_use_human_takeover_or_vault: false,
            can_manage_global_workspace: false,
            can_manage_all_patrol_jobs: true,
            self_closes_on_turn_end: false,
            requires_review_receipt_on_turn_end: false,
            is_control_plane_slot: false,
            allows_concurrent_runtime: true,
            close_authority_scope: TaskCloseAuthorityScope::SelfOrCreatorOnly,
            tool_config_authority: ToolConfigAuthority::ProjectLocal,
            rationale: "全局单例巡检 Agent（global:patrol）：按周期逐项目低并发慢速巡检并接收聚合脚本异常投递，与 global:memory 共享 <=2 后台并发",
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
        visibility: vis_global_singleton(ConsoleAgentRole::Patrol, true),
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
            chat_surface_allowed: false,
            write_scope_extends_sandbox: false,
            can_ask_user: false,
            can_approve_internal: false,
            can_approve_human: false,
            can_force_reopen_or_resume: false,
            can_emit_user_chat: false,
            can_use_human_takeover_or_vault: false,
            can_manage_global_workspace: false,
            can_manage_all_patrol_jobs: false,
            self_closes_on_turn_end: true,
            requires_review_receipt_on_turn_end: false,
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
            chat_surface_allowed: false,
            write_scope_extends_sandbox: false,
            can_ask_user: false,
            can_approve_internal: false,
            can_approve_human: false,
            can_force_reopen_or_resume: false,
            can_emit_user_chat: false,
            can_use_human_takeover_or_vault: false,
            can_manage_global_workspace: false,
            can_manage_all_patrol_jobs: false,
            self_closes_on_turn_end: true,
            requires_review_receipt_on_turn_end: false,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InteractiveModeRoleProfileRule {
    pub role: ConsoleAgentRole,
    pub subagent_role: SubagentRole,
    pub profile: RoleProfileId,
}

// @table:decisions object=InteractiveModeRoleProfile module=approval_policy
pub const INTERACTIVE_MODE_ROLE_PROFILE_TABLE: &[InteractiveModeRoleProfileRule] = &[
    InteractiveModeRoleProfileRule {
        role: ConsoleAgentRole::Ceo,
        subagent_role: SubagentRole::TechMaster,
        profile: RoleProfileId::TechMasterRole,
    },
    InteractiveModeRoleProfileRule {
        role: ConsoleAgentRole::Explicit,
        subagent_role: SubagentRole::TechMaster,
        profile: RoleProfileId::TechMasterRole,
    },
];

pub fn resolve_role_profile_id(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    has_write_scope: bool,
) -> RoleProfileId {
    if let Some(row) = subagent_role.and_then(|sub| {
        appsdk_table_engine::find_rule(INTERACTIVE_MODE_ROLE_PROFILE_TABLE, |row| {
            row.role == role && row.subagent_role == sub
        })
        .expect("INTERACTIVE_MODE_ROLE_PROFILE_TABLE must be conflict free")
    }) {
        return row.profile;
    }
    let effective_base_role = if role == ConsoleAgentRole::TechMaster && subagent_role.is_some() {
        ConsoleAgentRole::Implicit
    } else {
        role
    };
    appsdk_table_engine::find_rule(SWARM_ROLE_POLICY_TABLE, |row| match row.profile {
        RoleProfileId::DesignAuthor => is_design_agent && has_write_scope,
        RoleProfileId::DesignReadOnly => is_design_agent && !has_write_scope,
        _ => !is_design_agent && row.scope.base_role == effective_base_role
            && (effective_base_role != ConsoleAgentRole::Implicit
                || row.scope.subagent_role == subagent_role),
    }).expect("unambiguous role profile").expect("registered role profile").profile
}

pub fn lookup_swarm_role_policy(profile: RoleProfileId) -> &'static SwarmRolePolicyRow {
    appsdk_table_engine::find_rule(SWARM_ROLE_POLICY_TABLE, |r| r.profile == profile).expect("unique table rule")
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

pub fn is_chat_surface_allowed(role: ConsoleAgentRole, is_global: bool) -> bool {
    let profile = resolve_role_profile_id(role, None, false, false);
    let scope = &lookup_swarm_role_policy(profile).scope;
    scope.chat_surface_allowed
        && (scope.execution_scope != ExecutionScopeKind::Global || is_global)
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
/// - `global:ceo` may adjudicate a timed-out `requires_human = true` approval ONLY once the
///   timeout escalation has set `current_approver == "global:ceo"` and `blocked_capability.is_none()`.
/// - All other non-human channels cannot approve an item routed to `requires_human = true` / `current_approver == "human"`.
pub fn authorize_approval_resolution(
    channel: ApprovalChannel,
    decision: &str,
    requires_human: bool,
    current_approver: &str,
    requested_by: &str,
    blocked_capability: Option<BlockedCapability>,
) -> Result<ApprovalResolutionDirective, String> {
    authorize_approval_resolution_with_role(
        channel,
        None,
        decision,
        requires_human,
        current_approver,
        requested_by,
        blocked_capability,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApprovalDecisionVerb {
    Approve,
    Escalate,
    Other,
}

// @table:protocols object=ApprovalDecisionVerbAlias module=fsm dir=alias protocol=approval-decision-verb
const APPROVAL_DECISION_VERB_ALIAS_TABLE: &[(&str, ApprovalDecisionVerb)] = &[
    ("approve", ApprovalDecisionVerb::Approve),
    ("approved", ApprovalDecisionVerb::Approve),
    ("escalate", ApprovalDecisionVerb::Escalate),
    ("reject", ApprovalDecisionVerb::Other),
    ("rejected", ApprovalDecisionVerb::Other),
];

fn approval_decision_verb(raw: &str) -> ApprovalDecisionVerb {
    let normalized = raw.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(APPROVAL_DECISION_VERB_ALIAS_TABLE, |row| {
        row.0 == normalized.as_str()
    })
    .expect("APPROVAL_DECISION_VERB_ALIAS_TABLE aliases must be unique")
    .map(|row| row.1)
    .unwrap_or(ApprovalDecisionVerb::Other)
}

pub fn authorize_approval_resolution_with_role(
    channel: ApprovalChannel,
    _caller_role: Option<ConsoleAgentRole>,
    decision: &str,
    requires_human: bool,
    current_approver: &str,
    _requested_by: &str,
    blocked_capability: Option<BlockedCapability>,
) -> Result<ApprovalResolutionDirective, String> {
    let verb = approval_decision_verb(decision);
    if channel.is_human_authority() {
        if verb == ApprovalDecisionVerb::Escalate {
            return Err("当前已由人类通道裁决，无需继续向上升级".to_string());
        }
        return Ok(ApprovalResolutionDirective::Proceed);
    }
    if verb == ApprovalDecisionVerb::Approve {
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
    pub catastrophic_host_redline_blocked: bool,
    pub enforce_workspace_path_and_seatbelt: bool,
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
        catastrophic_host_redline_blocked: true,
        enforce_workspace_path_and_seatbelt: false,
        approval_route_on_guard: ApprovalRouteTarget::SelfDecideNoApproval,
        explicit_auto_approves_necessary_ops: true,
        description: "TURBO 模式：零刚性工作区写路径与 Seatbelt 拦截（跨工作区通过软提示引导确认），仅硬拦截毁灭性宿主机红线、系统凭证库与受保护宪章直改。",
    },
    SandboxModePolicyRule {
        mode: SandboxMode::ReAuto,
        label: "Re-Auto 安全审批模式",
        non_critical_paths_writable: false,
        non_critical_bulk_delete_allowed: false,
        critical_path_single_file_delete_allowed: true,
        critical_path_bulk_delete_allowed: false,
        catastrophic_host_redline_blocked: true,
        enforce_workspace_path_and_seatbelt: true,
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
        catastrophic_host_redline_blocked: true,
        enforce_workspace_path_and_seatbelt: true,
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
        catastrophic_host_redline_blocked: true,
        enforce_workspace_path_and_seatbelt: true,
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
        catastrophic_host_redline_blocked: false,
        enforce_workspace_path_and_seatbelt: false,
        approval_route_on_guard: ApprovalRouteTarget::SelfDecideNoApproval,
        explicit_auto_approves_necessary_ops: false,
        description: "完全无限制模式（仅用于显式解除隔离的场景）。",
    },
];

pub fn lookup_sandbox_mode_policy(mode: SandboxMode) -> &'static SandboxModePolicyRule {
    appsdk_table_engine::find_rule(SANDBOX_MODE_POLICY_TABLE, |r| r.mode == mode).expect("unique table rule")
        .expect("SANDBOX_MODE_POLICY_TABLE covers every SandboxMode")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionLearningTier {
    AlwaysAuto,
    LearnableScoped,
    NeverLearnable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoftConfirmClass {
    WorkspaceReadOrLocalWrite,
    CrossWorkspaceWrite,
    ExternalPathAccess,
    NonCriticalCleanup,
    CatastrophicRedline,
    IrreversibleExternalOrRelease,
}

impl SoftConfirmClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WorkspaceReadOrLocalWrite => "workspace_read_or_local_write",
            Self::CrossWorkspaceWrite => "cross_workspace_write",
            Self::ExternalPathAccess => "external_path_access",
            Self::NonCriticalCleanup => "non_critical_cleanup",
            Self::CatastrophicRedline => "catastrophic_redline",
            Self::IrreversibleExternalOrRelease => "irreversible_external_or_release",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionLearningTierRule {
    pub confirm_class: SoftConfirmClass,
    pub tier: PermissionLearningTier,
    pub consecutive_approvals_to_promote: u32,
    pub sliding_ttl_days: u32,
    pub one_strike_revocation: bool,
}

// @table:permissions object=PermissionLearningTier module=approval_policy_op
pub const PERMISSION_LEARNING_TIER_TABLE: &[PermissionLearningTierRule] = &[
    PermissionLearningTierRule {
        confirm_class: SoftConfirmClass::WorkspaceReadOrLocalWrite,
        tier: PermissionLearningTier::AlwaysAuto,
        consecutive_approvals_to_promote: 0,
        sliding_ttl_days: 0,
        one_strike_revocation: false,
    },
    PermissionLearningTierRule {
        confirm_class: SoftConfirmClass::CrossWorkspaceWrite,
        tier: PermissionLearningTier::LearnableScoped,
        consecutive_approvals_to_promote: 2,
        sliding_ttl_days: 90,
        one_strike_revocation: true,
    },
    PermissionLearningTierRule {
        confirm_class: SoftConfirmClass::ExternalPathAccess,
        tier: PermissionLearningTier::LearnableScoped,
        consecutive_approvals_to_promote: 2,
        sliding_ttl_days: 90,
        one_strike_revocation: true,
    },
    PermissionLearningTierRule {
        confirm_class: SoftConfirmClass::NonCriticalCleanup,
        tier: PermissionLearningTier::LearnableScoped,
        consecutive_approvals_to_promote: 2,
        sliding_ttl_days: 90,
        one_strike_revocation: true,
    },
    PermissionLearningTierRule {
        confirm_class: SoftConfirmClass::CatastrophicRedline,
        tier: PermissionLearningTier::NeverLearnable,
        consecutive_approvals_to_promote: 0,
        sliding_ttl_days: 0,
        one_strike_revocation: true,
    },
    PermissionLearningTierRule {
        confirm_class: SoftConfirmClass::IrreversibleExternalOrRelease,
        tier: PermissionLearningTier::NeverLearnable,
        consecutive_approvals_to_promote: 0,
        sliding_ttl_days: 0,
        one_strike_revocation: true,
    },
];

pub fn lookup_permission_learning_tier(confirm_class: SoftConfirmClass) -> &'static PermissionLearningTierRule {
    appsdk_table_engine::find_rule(PERMISSION_LEARNING_TIER_TABLE, |r| r.confirm_class == confirm_class)
        .expect("PERMISSION_LEARNING_TIER_TABLE must be conflict-free")
        .expect("PERMISSION_LEARNING_TIER_TABLE covers every SoftConfirmClass")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HabitsSaveScopeRule {
    pub role: ConsoleAgentRole,
    pub can_write_global_habits: bool,
    pub denial_guidance: &'static str,
}

// @table:permissions object=HabitsSaveScopePolicy module=approval_policy_op
pub const HABITS_SAVE_SCOPE_POLICY_TABLE: &[HabitsSaveScopeRule] = &[
    HabitsSaveScopeRule {
        role: ConsoleAgentRole::Ceo,
        can_write_global_habits: true,
        denial_guidance: "",
    },
    HabitsSaveScopeRule {
        role: ConsoleAgentRole::Explicit,
        can_write_global_habits: false,
        denial_guidance: "user.habits_save 仅允许 global:ceo 写入跨项目全局 USER.md / memory.md；项目级规则与红线请改用 gov.op(action=\"charter_update\") 写入本项目 .agents/CHARTER.md，或用 user.op(action=\"memory_propose\", scope=\"project_memory\") 提交项目记忆。",
    },
    HabitsSaveScopeRule {
        role: ConsoleAgentRole::Implicit,
        can_write_global_habits: false,
        denial_guidance: "后台编排/子任务禁止直接写入全局 USER.md / memory.md；项目级经验请通过 user.op(action=\"memory_commit\") 写入流式记忆。",
    },
    HabitsSaveScopeRule {
        role: ConsoleAgentRole::Memory,
        can_write_global_habits: false,
        denial_guidance: "global:memory 禁止绕过审批直写 USER.md / memory.md；请通过 user.op(action=\"memory_propose\") 提交提案。",
    },
    HabitsSaveScopeRule {
        role: ConsoleAgentRole::Patrol,
        can_write_global_habits: false,
        denial_guidance: "global:patrol 禁止写入全局 USER.md / memory.md。",
    },
    HabitsSaveScopeRule {
        role: ConsoleAgentRole::Auditor,
        can_write_global_habits: false,
        denial_guidance: "只读审计角色禁止写入全局 USER.md / memory.md。",
    },
    HabitsSaveScopeRule {
        role: ConsoleAgentRole::TechMaster,
        can_write_global_habits: false,
        denial_guidance: "TechMaster 会话禁止直接修改全局 USER.md / memory.md；项目技术约定请沉淀至本项目文档或 CHARTER.md。",
    },
];

pub fn evaluate_habits_save_scope_for_holder(holder: &str) -> Result<(), String> {
    let role = ConsoleAgentRole::from_agent_key(holder);
    let rule = appsdk_table_engine::find_rule(HABITS_SAVE_SCOPE_POLICY_TABLE, |r| r.role == role)
        .expect("HABITS_SAVE_SCOPE_POLICY_TABLE must be conflict-free")
        .expect("HABITS_SAVE_SCOPE_POLICY_TABLE covers every ConsoleAgentRole");
    if rule.can_write_global_habits {
        Ok(())
    } else {
        Err(rule.denial_guidance.to_string())
    }
}

fn insert_entry_under_heading(existing: &str, section: &str, entry: &str) -> String {
    let target_heading = format!("## {section}");
    let lines: Vec<&str> = existing.lines().collect();
    let Some(start_idx) = lines.iter().position(|line| line.trim() == target_heading) else {
        let base = existing.trim_end();
        if base.is_empty() {
            return format!("{target_heading}\n\n{entry}\n");
        }
        return format!("{base}\n\n{target_heading}\n\n{entry}\n");
    };
    let end_idx = lines
        .iter()
        .enumerate()
        .skip(start_idx + 1)
        .find(|(_, line)| line.trim_start().starts_with("## "))
        .map(|(idx, _)| idx)
        .unwrap_or(lines.len());
    let mut insert_at = end_idx;
    while insert_at > start_idx + 1 && lines[insert_at - 1].trim().is_empty() {
        insert_at -= 1;
    }
    let mut out: Vec<&str> = Vec::with_capacity(lines.len() + 2);
    out.extend_from_slice(&lines[..insert_at]);
    out.push(entry);
    if insert_at < end_idx {
        out.extend_from_slice(&lines[insert_at..end_idx]);
    } else if end_idx < lines.len() {
        out.push("");
    }
    out.extend_from_slice(&lines[end_idx..]);
    let mut rendered = out.join("\n");
    if !rendered.ends_with('\n') {
        rendered.push('\n');
    }
    rendered
}

pub fn upsert_or_append_habits_markdown(
    existing: &str,
    mode: &str,
    section: Option<&str>,
    rule_key: Option<&str>,
    user_quote: Option<&str>,
    content: &str,
) -> Result<String, String> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err("user.habits_save content 不能为空".to_string());
    }
    let clean_key = rule_key
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let clean_quote = user_quote
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|q| q.replace('\n', " "));
    let formatted_entry = match clean_key {
        Some(k) => {
            let body = trimmed.strip_prefix("- ").unwrap_or(trimmed).trim();
            match clean_quote {
                Some(q) => format!("- [rule:{k}] {body} （原话：「{q}」）"),
                None => format!("- [rule:{k}] {body}"),
            }
        }
        None => match clean_quote {
            Some(q) => format!("{trimmed} （原话：「{q}」）"),
            None => trimmed.to_string(),
        },
    };

    let norm_mode = mode.trim();
    if norm_mode == "replace" {
        return Ok(format!("{formatted_entry}\n"));
    }
    if !matches!(norm_mode, "" | "append" | "upsert" | "supersede") {
        return Err(format!(
            "user.habits_save 不支持的 mode={norm_mode:?}（仅支持 append / upsert / supersede / replace）"
        ));
    }

    if let Some(k) = clean_key {
        let marker = format!("[rule:{k}]");
        let mut replaced = false;
        let mut lines: Vec<String> = Vec::new();
        for line in existing.lines() {
            if !replaced && line.contains(&marker) {
                lines.push(formatted_entry.clone());
                replaced = true;
            } else {
                lines.push(line.to_string());
            }
        }
        if replaced {
            let mut out = lines.join("\n");
            if !out.ends_with('\n') {
                out.push('\n');
            }
            return Ok(out);
        }
    }

    let clean_section = section
        .map(str::trim)
        .map(|s| s.trim_start_matches('#').trim())
        .filter(|s| !s.is_empty());
    Ok(match clean_section {
        Some(sec) => insert_entry_under_heading(existing, sec, &formatted_entry),
        None => {
            let base = existing.trim_end();
            if base.is_empty() {
                format!("{formatted_entry}\n")
            } else {
                format!("{base}\n{formatted_entry}\n")
            }
        }
    })
}

pub fn format_workspace_orientation_tail(
    workspace_cwd: &str,
    worktree_hint: Option<&str>,
    pre_confirmed_scopes: &[(String, String)],
) -> String {
    let wt = worktree_hint.unwrap_or(workspace_cwd);
    let mut out = format!(
        "<workspace-orientation workspaceCwd=\"{workspace_cwd}\" worktree=\"{wt}\">\nPrimary working directory: `{workspace_cwd}` (worktree: `{wt}`). In Turbo mode, writes inside this directory/worktree proceed directly; if asked to modify files outside `{workspace_cwd}` (and not listed under [Pre-Confirmed Scope] below), remind the user once in Chinese via `ask.user(mode=\"spec_confirm\", ...)` before mutating."
    );
    if !pre_confirmed_scopes.is_empty() {
        out.push_str("\n[Soft Pre-Confirmed Scope] 软权限记忆：仅用于减少重复确认，不绕过沙箱、宿主机危险命令、敏感路径或显式运行时审批，如运行时仍要求审批必须正常执行。");
        for (cls, prefix) in pre_confirmed_scopes {
            out.push_str(&format!("\n- {cls}: `{prefix}`"));
        }
    }
    out.push_str("\n</workspace-orientation>");
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CorrelatedFailureBreakerRule {
    pub id: &'static str,
    pub min_distinct_projects: usize,
    pub window_secs: u64,
    pub pause_auto_heal: bool,
    pub pause_cross_project_auto_ticket: bool,
    pub trip_breaker: bool,
}

pub const CORRELATED_FAILURE_BREAKER_WINDOW_SECS: u64 = 180;

// @table:decisions object=CorrelatedFailureBreaker module=approval_policy_op
pub const CORRELATED_FAILURE_BREAKER_TABLE: &[CorrelatedFailureBreakerRule] = &[
    CorrelatedFailureBreakerRule {
        id: "multi_project_shared_fault_tripped",
        min_distinct_projects: 2,
        window_secs: CORRELATED_FAILURE_BREAKER_WINDOW_SECS,
        pause_auto_heal: true,
        pause_cross_project_auto_ticket: true,
        trip_breaker: true,
    },
    CorrelatedFailureBreakerRule {
        id: "isolated_single_project_fault",
        min_distinct_projects: 0,
        window_secs: CORRELATED_FAILURE_BREAKER_WINDOW_SECS,
        pause_auto_heal: false,
        pause_cross_project_auto_ticket: false,
        trip_breaker: false,
    },
];

pub fn evaluate_correlated_failure_breaker(
    distinct_projects_in_window: usize,
) -> &'static CorrelatedFailureBreakerRule {
    appsdk_table_engine::decide(
        &CORRELATED_FAILURE_BREAKER_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| distinct_projects_in_window >= (*__r).min_distinct_projects,
        |__r| Ok(*__r),
    )
    .expect("CORRELATED_FAILURE_BREAKER_TABLE evaluation must not fail")
    .into_iter()
    .next()
    .expect("CORRELATED_FAILURE_BREAKER_TABLE must cover all counts")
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
    appsdk_table_engine::find_rule(APPROVAL_KIND_EVENT_TABLE, |r| r.kind == kind).expect("unique table rule")
        .expect("APPROVAL_KIND_EVENT_TABLE must cover all ApprovalKind variants")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSessionTaskScopeMode {
    ProjectHub,
    IsolatedDirectSession,
    OwnTasksOnly,
}

// @table:decisions object=AgentSessionTaskScope module=approval_authority
// Strictly separates session task visibility from `is_control_plane_slot` so CEO and TechMaster
// keep control-plane privileges while remaining strictly isolated to their own session tasks.
pub const AGENT_SESSION_TASK_SCOPE_TABLE: &[(ConsoleAgentRole, AgentSessionTaskScopeMode)] = &[
    (ConsoleAgentRole::Ceo, AgentSessionTaskScopeMode::IsolatedDirectSession),
    (ConsoleAgentRole::Explicit, AgentSessionTaskScopeMode::ProjectHub),
    (ConsoleAgentRole::TechMaster, AgentSessionTaskScopeMode::IsolatedDirectSession),
    (ConsoleAgentRole::Implicit, AgentSessionTaskScopeMode::OwnTasksOnly),
    (ConsoleAgentRole::Memory, AgentSessionTaskScopeMode::OwnTasksOnly),
    (ConsoleAgentRole::Patrol, AgentSessionTaskScopeMode::OwnTasksOnly),
    (ConsoleAgentRole::Auditor, AgentSessionTaskScopeMode::OwnTasksOnly),
];

pub fn resolve_agent_session_task_scope(agent_key: &str) -> AgentSessionTaskScopeMode {
    let role = ConsoleAgentRole::from_agent_key(agent_key);
    appsdk_table_engine::find_rule(AGENT_SESSION_TASK_SCOPE_TABLE, |r| r.0 == role)
        .expect("unique table rule")
        .expect("AGENT_SESSION_TASK_SCOPE_TABLE covers every ConsoleAgentRole")
        .1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionTaskVisibilityFacts {
    pub scope_mode: AgentSessionTaskScopeMode,
    pub is_direct_actor_match: bool,
    pub is_direct_creator_or_descendant_of_viewer: bool,
    pub is_isolated_direct_session_task: bool,
    pub is_excluded_background_or_design: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionTaskVisibilityRule {
    pub scope_mode: Option<AgentSessionTaskScopeMode>,
    pub is_direct_actor_match: Option<bool>,
    pub is_direct_creator_or_descendant_of_viewer: Option<bool>,
    pub is_isolated_direct_session_task: Option<bool>,
    pub is_excluded_background_or_design: Option<bool>,
    pub visible: bool,
}

// @table:decisions object=SessionTaskVisibility module=approval_authority
// Mutually-ordered session task visibility matrix evaluated via appsdk_table_engine::decide.
pub const SESSION_TASK_VISIBILITY_TABLE: &[SessionTaskVisibilityRule] = &[
    // 1. Isolated direct session (TechMaster): only direct actor matches or its own descendants.
    SessionTaskVisibilityRule {
        scope_mode: Some(AgentSessionTaskScopeMode::IsolatedDirectSession),
        is_direct_actor_match: Some(true),
        is_direct_creator_or_descendant_of_viewer: None,
        is_isolated_direct_session_task: None,
        is_excluded_background_or_design: None,
        visible: true,
    },
    SessionTaskVisibilityRule {
        scope_mode: Some(AgentSessionTaskScopeMode::IsolatedDirectSession),
        is_direct_actor_match: Some(false),
        is_direct_creator_or_descendant_of_viewer: Some(true),
        is_isolated_direct_session_task: None,
        is_excluded_background_or_design: None,
        visible: true,
    },
    SessionTaskVisibilityRule {
        scope_mode: Some(AgentSessionTaskScopeMode::IsolatedDirectSession),
        is_direct_actor_match: Some(false),
        is_direct_creator_or_descendant_of_viewer: Some(false),
        is_isolated_direct_session_task: None,
        is_excluded_background_or_design: None,
        visible: false,
    },
    // 2. Non-hub internal roles: strictly own tasks only.
    SessionTaskVisibilityRule {
        scope_mode: Some(AgentSessionTaskScopeMode::OwnTasksOnly),
        is_direct_actor_match: Some(true),
        is_direct_creator_or_descendant_of_viewer: None,
        is_isolated_direct_session_task: None,
        is_excluded_background_or_design: None,
        visible: true,
    },
    SessionTaskVisibilityRule {
        scope_mode: Some(AgentSessionTaskScopeMode::OwnTasksOnly),
        is_direct_actor_match: Some(false),
        is_direct_creator_or_descendant_of_viewer: None,
        is_isolated_direct_session_task: None,
        is_excluded_background_or_design: None,
        visible: false,
    },
    // 3. Hub sessions (Explicit / CEO): direct own actor always visible.
    SessionTaskVisibilityRule {
        scope_mode: None,
        is_direct_actor_match: Some(true),
        is_direct_creator_or_descendant_of_viewer: None,
        is_isolated_direct_session_task: None,
        is_excluded_background_or_design: None,
        visible: true,
    },
    // 4. Hub sessions exclude background/design/memory/patrol diagnostic tasks.
    SessionTaskVisibilityRule {
        scope_mode: None,
        is_direct_actor_match: Some(false),
        is_direct_creator_or_descendant_of_viewer: None,
        is_isolated_direct_session_task: None,
        is_excluded_background_or_design: Some(true),
        visible: false,
    },
    // 5. Hub sessions exclude isolated direct-session (TechMaster) tasks & their children,
    //    unless the hub itself directly created / spawned the task lineage.
    SessionTaskVisibilityRule {
        scope_mode: None,
        is_direct_actor_match: Some(false),
        is_direct_creator_or_descendant_of_viewer: Some(false),
        is_isolated_direct_session_task: Some(true),
        is_excluded_background_or_design: Some(false),
        visible: false,
    },
    // 6. All remaining project/global tasks are visible to the hub.
    SessionTaskVisibilityRule {
        scope_mode: None,
        is_direct_actor_match: Some(false),
        is_direct_creator_or_descendant_of_viewer: None,
        is_isolated_direct_session_task: None,
        is_excluded_background_or_design: Some(false),
        visible: true,
    },
];

pub fn evaluate_session_task_visibility(facts: SessionTaskVisibilityFacts) -> bool {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::decide(
        &SESSION_TASK_VISIBILITY_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| {
            let r = *__r;
            r.scope_mode.is_none_or(|s| s == facts.scope_mode)
                && m(r.is_direct_actor_match, facts.is_direct_actor_match)
                && m(
                    r.is_direct_creator_or_descendant_of_viewer,
                    facts.is_direct_creator_or_descendant_of_viewer,
                )
                && m(
                    r.is_isolated_direct_session_task,
                    facts.is_isolated_direct_session_task,
                )
                && m(
                    r.is_excluded_background_or_design,
                    facts.is_excluded_background_or_design,
                )
        },
        |__r| Ok(*__r),
    )
    .expect("SESSION_TASK_VISIBILITY_TABLE evaluation must not fail")
    .into_iter()
    .next()
    .expect("SESSION_TASK_VISIBILITY_TABLE must cover all fact combinations")
    .visible
}

const ALL_CONSOLE_ROLES: &[ConsoleAgentRole] = &[
    ConsoleAgentRole::Ceo,
    ConsoleAgentRole::Explicit,
    ConsoleAgentRole::Implicit,
    ConsoleAgentRole::Memory,
    ConsoleAgentRole::Patrol,
    ConsoleAgentRole::Auditor,
    ConsoleAgentRole::TechMaster,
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


