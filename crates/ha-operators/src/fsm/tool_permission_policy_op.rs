// @chip:circuit-pure
//! Pure table-driven permission & tool-routing PDP operators.
//!
//! Single source of truth for:
//! - Per-`RoleProfileId` tool capability gates (`TOOL_CAPABILITY_PERMISSION_TABLE`)
//! - `cluster.stabilize` action/scope authorization (`CLUSTER_STABILIZE_ACTION_PERMISSION_TABLE`)
//! - `cloneContext=true` target subagent role admission (`CLONE_CONTEXT_TARGET_ROLE_TABLE`)
//! - Approval tool decision mapping (`APPROVAL_TOOL_DECISION_TABLE`)
//! - Comm-send default wake policy (`COMM_SEND_DEFAULT_WAKE_TABLE`)
//! - Special runtime tool dispatch / fold classification (`TOOL_EXEC_SPECIAL_KIND_TABLE`)
//! - TechMaster breakthrough execution tool classification (`BREAKTHROUGH_EXCLUDED_TOOL_GROUPS_TABLE`)

use super::{resolve_role_profile_id, RoleProfileId};
use ha_config::{lookup_op_contract, ToolGroupId};
use ha_types::{ConsoleAgentRole, SubagentRole, ToolCall};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolCapabilityPolicyRow {
    pub profile: RoleProfileId,
    pub plugin_rsi_read: bool,
    pub tech_master_evolution: bool,
    pub clone_execution_context: bool,
    pub cua_desktop_exec: bool,
    pub timer_orchestrator_scope: bool,
    pub mcp_readonly_caller: bool,
    pub pre_close_checklist_exempt: bool,
    pub is_review_or_audit_subagent: bool,
    pub is_reviewer_subagent: bool,
    pub user_facing_close_root: bool,
    pub charter_is_ceo: bool,
    pub charter_is_project_manager: bool,
    pub cluster_stabilize_global_mgr: bool,
    pub cluster_stabilize_project_mgr: bool,
    pub is_implicit_orchestrator: bool,
    pub is_patrol_role: bool,
}

// @table:permissions object=ToolCapabilityGate module=tool_permission_policy_op
pub const TOOL_CAPABILITY_PERMISSION_TABLE: &[ToolCapabilityPolicyRow] = &[
    ToolCapabilityPolicyRow {
        profile: RoleProfileId::Ceo,
        plugin_rsi_read: true,
        tech_master_evolution: false,
        clone_execution_context: false,
        cua_desktop_exec: false,
        timer_orchestrator_scope: true,
        mcp_readonly_caller: false,
        pre_close_checklist_exempt: false,
        is_review_or_audit_subagent: false,
        is_reviewer_subagent: false,
        user_facing_close_root: true,
        charter_is_ceo: true,
        charter_is_project_manager: false,
        cluster_stabilize_global_mgr: true,
        cluster_stabilize_project_mgr: false,
        is_implicit_orchestrator: false,
        is_patrol_role: false,
    },
    ToolCapabilityPolicyRow {
        profile: RoleProfileId::Explicit,
        plugin_rsi_read: false,
        tech_master_evolution: false,
        clone_execution_context: false,
        cua_desktop_exec: false,
        timer_orchestrator_scope: true,
        mcp_readonly_caller: false,
        pre_close_checklist_exempt: false,
        is_review_or_audit_subagent: false,
        is_reviewer_subagent: false,
        user_facing_close_root: true,
        charter_is_ceo: false,
        charter_is_project_manager: true,
        cluster_stabilize_global_mgr: false,
        cluster_stabilize_project_mgr: true,
        is_implicit_orchestrator: false,
        is_patrol_role: false,
    },
    ToolCapabilityPolicyRow {
        profile: RoleProfileId::Implicit,
        plugin_rsi_read: false,
        tech_master_evolution: false,
        clone_execution_context: false,
        cua_desktop_exec: false,
        timer_orchestrator_scope: true,
        mcp_readonly_caller: false,
        pre_close_checklist_exempt: false,
        is_review_or_audit_subagent: false,
        is_reviewer_subagent: false,
        user_facing_close_root: false,
        charter_is_ceo: false,
        charter_is_project_manager: false,
        cluster_stabilize_global_mgr: false,
        cluster_stabilize_project_mgr: false,
        is_implicit_orchestrator: true,
        is_patrol_role: false,
    },
    ToolCapabilityPolicyRow {
        profile: RoleProfileId::Worker,
        plugin_rsi_read: false,
        tech_master_evolution: false,
        clone_execution_context: false,
        cua_desktop_exec: true,
        timer_orchestrator_scope: false,
        mcp_readonly_caller: false,
        pre_close_checklist_exempt: false,
        is_review_or_audit_subagent: false,
        is_reviewer_subagent: false,
        user_facing_close_root: false,
        charter_is_ceo: false,
        charter_is_project_manager: false,
        cluster_stabilize_global_mgr: false,
        cluster_stabilize_project_mgr: false,
        is_implicit_orchestrator: false,
        is_patrol_role: false,
    },
    ToolCapabilityPolicyRow {
        profile: RoleProfileId::Reviewer,
        plugin_rsi_read: false,
        tech_master_evolution: false,
        clone_execution_context: false,
        cua_desktop_exec: false,
        timer_orchestrator_scope: false,
        mcp_readonly_caller: true,
        pre_close_checklist_exempt: true,
        is_review_or_audit_subagent: true,
        is_reviewer_subagent: true,
        user_facing_close_root: false,
        charter_is_ceo: false,
        charter_is_project_manager: false,
        cluster_stabilize_global_mgr: false,
        cluster_stabilize_project_mgr: false,
        is_implicit_orchestrator: false,
        is_patrol_role: false,
    },
    ToolCapabilityPolicyRow {
        profile: RoleProfileId::AuditorRole,
        plugin_rsi_read: false,
        tech_master_evolution: false,
        clone_execution_context: false,
        cua_desktop_exec: false,
        timer_orchestrator_scope: false,
        mcp_readonly_caller: true,
        pre_close_checklist_exempt: false,
        is_review_or_audit_subagent: false,
        is_reviewer_subagent: false,
        user_facing_close_root: false,
        charter_is_ceo: false,
        charter_is_project_manager: false,
        cluster_stabilize_global_mgr: false,
        cluster_stabilize_project_mgr: false,
        is_implicit_orchestrator: false,
        is_patrol_role: false,
    },
    ToolCapabilityPolicyRow {
        profile: RoleProfileId::AuditorSubagent,
        plugin_rsi_read: false,
        tech_master_evolution: false,
        clone_execution_context: false,
        cua_desktop_exec: false,
        timer_orchestrator_scope: false,
        mcp_readonly_caller: true,
        pre_close_checklist_exempt: true,
        is_review_or_audit_subagent: true,
        is_reviewer_subagent: false,
        user_facing_close_root: false,
        charter_is_ceo: false,
        charter_is_project_manager: false,
        cluster_stabilize_global_mgr: false,
        cluster_stabilize_project_mgr: false,
        is_implicit_orchestrator: false,
        is_patrol_role: false,
    },
    ToolCapabilityPolicyRow {
        profile: RoleProfileId::TechMasterRole,
        plugin_rsi_read: true,
        tech_master_evolution: true,
        clone_execution_context: true,
        cua_desktop_exec: true,
        timer_orchestrator_scope: true,
        mcp_readonly_caller: false,
        pre_close_checklist_exempt: false,
        is_review_or_audit_subagent: false,
        is_reviewer_subagent: false,
        user_facing_close_root: true,
        charter_is_ceo: false,
        charter_is_project_manager: true,
        cluster_stabilize_global_mgr: false,
        cluster_stabilize_project_mgr: false,
        is_implicit_orchestrator: false,
        is_patrol_role: false,
    },
    ToolCapabilityPolicyRow {
        profile: RoleProfileId::TechMasterSubagent,
        plugin_rsi_read: true,
        tech_master_evolution: true,
        clone_execution_context: true,
        cua_desktop_exec: true,
        timer_orchestrator_scope: false,
        mcp_readonly_caller: false,
        pre_close_checklist_exempt: false,
        is_review_or_audit_subagent: false,
        is_reviewer_subagent: false,
        user_facing_close_root: false,
        charter_is_ceo: false,
        charter_is_project_manager: false,
        cluster_stabilize_global_mgr: false,
        cluster_stabilize_project_mgr: false,
        is_implicit_orchestrator: false,
        is_patrol_role: false,
    },
    ToolCapabilityPolicyRow {
        profile: RoleProfileId::Memory,
        plugin_rsi_read: false,
        tech_master_evolution: false,
        clone_execution_context: false,
        cua_desktop_exec: false,
        timer_orchestrator_scope: false,
        mcp_readonly_caller: true,
        pre_close_checklist_exempt: false,
        is_review_or_audit_subagent: false,
        is_reviewer_subagent: false,
        user_facing_close_root: false,
        charter_is_ceo: false,
        charter_is_project_manager: false,
        cluster_stabilize_global_mgr: false,
        cluster_stabilize_project_mgr: false,
        is_implicit_orchestrator: false,
        is_patrol_role: false,
    },
    ToolCapabilityPolicyRow {
        profile: RoleProfileId::Patrol,
        plugin_rsi_read: false,
        tech_master_evolution: false,
        clone_execution_context: false,
        cua_desktop_exec: false,
        timer_orchestrator_scope: true,
        mcp_readonly_caller: false,
        pre_close_checklist_exempt: false,
        is_review_or_audit_subagent: false,
        is_reviewer_subagent: false,
        user_facing_close_root: false,
        charter_is_ceo: false,
        charter_is_project_manager: false,
        cluster_stabilize_global_mgr: false,
        cluster_stabilize_project_mgr: false,
        is_implicit_orchestrator: false,
        is_patrol_role: true,
    },
    ToolCapabilityPolicyRow {
        profile: RoleProfileId::DesignAuthor,
        plugin_rsi_read: false,
        tech_master_evolution: false,
        clone_execution_context: false,
        cua_desktop_exec: false,
        timer_orchestrator_scope: false,
        mcp_readonly_caller: false,
        pre_close_checklist_exempt: false,
        is_review_or_audit_subagent: false,
        is_reviewer_subagent: false,
        user_facing_close_root: false,
        charter_is_ceo: false,
        charter_is_project_manager: false,
        cluster_stabilize_global_mgr: false,
        cluster_stabilize_project_mgr: false,
        is_implicit_orchestrator: false,
        is_patrol_role: false,
    },
    ToolCapabilityPolicyRow {
        profile: RoleProfileId::DesignReadOnly,
        plugin_rsi_read: false,
        tech_master_evolution: false,
        clone_execution_context: false,
        cua_desktop_exec: false,
        timer_orchestrator_scope: false,
        mcp_readonly_caller: true,
        pre_close_checklist_exempt: false,
        is_review_or_audit_subagent: false,
        is_reviewer_subagent: false,
        user_facing_close_root: false,
        charter_is_ceo: false,
        charter_is_project_manager: false,
        cluster_stabilize_global_mgr: false,
        cluster_stabilize_project_mgr: false,
        is_implicit_orchestrator: false,
        is_patrol_role: false,
    },
];

pub fn lookup_tool_capability_policy(profile: RoleProfileId) -> &'static ToolCapabilityPolicyRow {
    appsdk_table_engine::find_rule(TOOL_CAPABILITY_PERMISSION_TABLE, |row| row.profile == profile)
        .expect("TOOL_CAPABILITY_PERMISSION_TABLE must be conflict-free")
        .expect("TOOL_CAPABILITY_PERMISSION_TABLE must cover every RoleProfileId")
}

pub fn lookup_tool_capability_for_key(
    agent_key: &str,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    has_write_scope: bool,
) -> &'static ToolCapabilityPolicyRow {
    let profile = resolve_role_profile_id(
        ConsoleAgentRole::from_agent_key(agent_key),
        subagent_role,
        is_design_agent,
        has_write_scope,
    );
    lookup_tool_capability_policy(profile)
}

pub fn is_implicit_agent_key(agent_key: &str) -> bool {
    lookup_tool_capability_for_key(agent_key, None, false, false).is_implicit_orchestrator
}

pub fn is_patrol_agent_key(agent_key: &str) -> bool {
    lookup_tool_capability_for_key(agent_key, None, false, false).is_patrol_role
}

pub fn is_tech_master_role_profile(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
) -> bool {
    lookup_tool_capability_policy(resolve_role_profile_id(role, subagent_role, false, false))
        .tech_master_evolution
}

// ---------------------------------------------------------------------------
// cluster.stabilize action & scope permissions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClusterStabilizeAction {
    Status,
    PauseWorkspace,
    ResumeWorkspace,
    CleanupRuntimeTemp,
    SetPowerMode,
    SetNodeDrain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClusterStabilizeAuthDecision {
    Allow { scope: &'static str },
    DenyRoleNotAllowed,
    DenyCrossProject,
    DenyGlobalOnly,
}

// @table:protocols object=ClusterStabilizeAction module=tool_permission_policy_op
pub const CLUSTER_STABILIZE_ACTION_TABLE: &[(&'static str, ClusterStabilizeAction)] = &[
    ("status", ClusterStabilizeAction::Status),
    ("pause_workspace", ClusterStabilizeAction::PauseWorkspace),
    ("resume_workspace", ClusterStabilizeAction::ResumeWorkspace),
    ("cleanup_runtime_temp", ClusterStabilizeAction::CleanupRuntimeTemp),
    ("set_power_mode", ClusterStabilizeAction::SetPowerMode),
    ("set_node_drain", ClusterStabilizeAction::SetNodeDrain),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ClusterStabilizePermRow {
    action: Option<ClusterStabilizeAction>,
    caller_global_mgr: Option<bool>,
    caller_project_mgr: Option<bool>,
    target_own_project: Option<bool>,
    decision: ClusterStabilizeAuthDecision,
}

// @table:permissions object=ClusterStabilizeAction module=tool_permission_policy_op
const CLUSTER_STABILIZE_PERMISSION_TABLE: &[ClusterStabilizePermRow] = &[
    ClusterStabilizePermRow {
        action: None,
        caller_global_mgr: Some(false),
        caller_project_mgr: Some(false),
        target_own_project: None,
        decision: ClusterStabilizeAuthDecision::DenyRoleNotAllowed,
    },
    ClusterStabilizePermRow {
        action: Some(ClusterStabilizeAction::Status),
        caller_global_mgr: Some(true),
        caller_project_mgr: Some(false),
        target_own_project: None,
        decision: ClusterStabilizeAuthDecision::Allow {
            scope: "global_cluster",
        },
    },
    ClusterStabilizePermRow {
        action: Some(ClusterStabilizeAction::Status),
        caller_global_mgr: Some(false),
        caller_project_mgr: Some(true),
        target_own_project: None,
        decision: ClusterStabilizeAuthDecision::Allow {
            scope: "single_workspace",
        },
    },
    ClusterStabilizePermRow {
        action: Some(ClusterStabilizeAction::CleanupRuntimeTemp),
        caller_global_mgr: Some(true),
        caller_project_mgr: Some(false),
        target_own_project: None,
        decision: ClusterStabilizeAuthDecision::Allow {
            scope: "global_cluster",
        },
    },
    ClusterStabilizePermRow {
        action: Some(ClusterStabilizeAction::CleanupRuntimeTemp),
        caller_global_mgr: Some(false),
        caller_project_mgr: Some(true),
        target_own_project: None,
        decision: ClusterStabilizeAuthDecision::Allow {
            scope: "single_workspace",
        },
    },
    ClusterStabilizePermRow {
        action: Some(ClusterStabilizeAction::PauseWorkspace),
        caller_global_mgr: Some(true),
        caller_project_mgr: Some(false),
        target_own_project: None,
        decision: ClusterStabilizeAuthDecision::Allow {
            scope: "global_cluster",
        },
    },
    ClusterStabilizePermRow {
        action: Some(ClusterStabilizeAction::PauseWorkspace),
        caller_global_mgr: Some(false),
        caller_project_mgr: Some(true),
        target_own_project: Some(true),
        decision: ClusterStabilizeAuthDecision::Allow {
            scope: "single_workspace",
        },
    },
    ClusterStabilizePermRow {
        action: Some(ClusterStabilizeAction::PauseWorkspace),
        caller_global_mgr: Some(false),
        caller_project_mgr: Some(true),
        target_own_project: Some(false),
        decision: ClusterStabilizeAuthDecision::DenyCrossProject,
    },
    ClusterStabilizePermRow {
        action: Some(ClusterStabilizeAction::ResumeWorkspace),
        caller_global_mgr: Some(true),
        caller_project_mgr: Some(false),
        target_own_project: None,
        decision: ClusterStabilizeAuthDecision::Allow {
            scope: "global_cluster",
        },
    },
    ClusterStabilizePermRow {
        action: Some(ClusterStabilizeAction::ResumeWorkspace),
        caller_global_mgr: Some(false),
        caller_project_mgr: Some(true),
        target_own_project: Some(true),
        decision: ClusterStabilizeAuthDecision::Allow {
            scope: "single_workspace",
        },
    },
    ClusterStabilizePermRow {
        action: Some(ClusterStabilizeAction::ResumeWorkspace),
        caller_global_mgr: Some(false),
        caller_project_mgr: Some(true),
        target_own_project: Some(false),
        decision: ClusterStabilizeAuthDecision::DenyCrossProject,
    },
    ClusterStabilizePermRow {
        action: Some(ClusterStabilizeAction::SetPowerMode),
        caller_global_mgr: Some(true),
        caller_project_mgr: Some(false),
        target_own_project: None,
        decision: ClusterStabilizeAuthDecision::Allow {
            scope: "global_cluster",
        },
    },
    ClusterStabilizePermRow {
        action: Some(ClusterStabilizeAction::SetPowerMode),
        caller_global_mgr: Some(false),
        caller_project_mgr: Some(true),
        target_own_project: None,
        decision: ClusterStabilizeAuthDecision::DenyGlobalOnly,
    },
    ClusterStabilizePermRow {
        action: Some(ClusterStabilizeAction::SetNodeDrain),
        caller_global_mgr: Some(true),
        caller_project_mgr: Some(false),
        target_own_project: None,
        decision: ClusterStabilizeAuthDecision::Allow {
            scope: "global_cluster",
        },
    },
    ClusterStabilizePermRow {
        action: Some(ClusterStabilizeAction::SetNodeDrain),
        caller_global_mgr: Some(false),
        caller_project_mgr: Some(true),
        target_own_project: None,
        decision: ClusterStabilizeAuthDecision::DenyGlobalOnly,
    },
];

pub fn parse_cluster_stabilize_action(raw: &str) -> Option<ClusterStabilizeAction> {
    appsdk_table_engine::find_rule(CLUSTER_STABILIZE_ACTION_TABLE, |r| r.0 == raw)
        .expect("CLUSTER_STABILIZE_ACTION_TABLE must be conflict-free")
        .map(|r| r.1)
}

pub fn evaluate_cluster_stabilize_permission(
    action: Option<ClusterStabilizeAction>,
    agent_key: &str,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    target_is_own_project: bool,
) -> ClusterStabilizeAuthDecision {
    let cap = lookup_tool_capability_for_key(agent_key, subagent_role, is_design_agent, false);
    let authorized_mgr = cap.cluster_stabilize_global_mgr || cap.cluster_stabilize_project_mgr;
    let fallback_scope = cap
        .cluster_stabilize_global_mgr
        .then_some("global_cluster")
        .unwrap_or("single_workspace");
    let table_decision = action.and_then(|act| {
        appsdk_table_engine::find_rule(CLUSTER_STABILIZE_PERMISSION_TABLE, |r| {
            r.action == Some(act)
                && r.caller_global_mgr == Some(cap.cluster_stabilize_global_mgr)
                && r.caller_project_mgr == Some(cap.cluster_stabilize_project_mgr)
                && r.target_own_project
                    .is_none_or(|want| want == target_is_own_project)
        })
        .expect("CLUSTER_STABILIZE_PERMISSION_TABLE must be conflict-free")
        .map(|r| r.decision)
    });
    authorized_mgr
        .then(|| table_decision.unwrap_or(ClusterStabilizeAuthDecision::Allow { scope: fallback_scope }))
        .unwrap_or(ClusterStabilizeAuthDecision::DenyRoleNotAllowed)
}

// ---------------------------------------------------------------------------
// cloneContext=true target role admission
// ---------------------------------------------------------------------------

// @table:decisions object=CloneContextTargetRole module=tool_permission_policy_op
pub const CLONE_CONTEXT_TARGET_ROLE_TABLE: &[(Option<SubagentRole>, bool)] = &[
    (Some(SubagentRole::Worker), true),
    (Some(SubagentRole::Reviewer), false),
    (Some(SubagentRole::Auditor), false),
    (Some(SubagentRole::TechMaster), false),
    (None, false),
];

pub fn is_clone_context_target_role_allowed(target: Option<SubagentRole>) -> bool {
    appsdk_table_engine::find_rule(CLONE_CONTEXT_TARGET_ROLE_TABLE, |r| r.0 == target)
        .expect("CLONE_CONTEXT_TARGET_ROLE_TABLE must be conflict-free")
        .is_some_and(|r| r.1)
}

// ---------------------------------------------------------------------------
// Tool-routing & classification tables (zero handwritten string matching in runtime/plugins)
// ---------------------------------------------------------------------------

// @table:protocols object=ApprovalToolDecision module=tool_permission_policy_op
pub const APPROVAL_TOOL_DECISION_TABLE: &[(&'static str, &'static str)] = &[
    ("approval.approve", "approve"),
    ("approval.reject", "reject"),
    ("approval.escalate", "escalate"),
];

pub fn resolve_approval_tool_decision(tool_name: &str) -> Option<&'static str> {
    appsdk_table_engine::find_rule(APPROVAL_TOOL_DECISION_TABLE, |r| r.0 == tool_name)
        .expect("APPROVAL_TOOL_DECISION_TABLE must be conflict-free")
        .map(|r| r.1)
}

// @table:decisions object=CommSendDefaultWake module=tool_permission_policy_op
pub const COMM_SEND_DEFAULT_WAKE_TABLE: &[(&'static str, bool)] = &[
    ("swarm.send", true),
    ("comm.send", false),
];

pub fn default_wake_for_comm_tool(tool_name: &str) -> bool {
    appsdk_table_engine::find_rule(COMM_SEND_DEFAULT_WAKE_TABLE, |r| r.0 == tool_name)
        .expect("COMM_SEND_DEFAULT_WAKE_TABLE must be conflict-free")
        .is_some_and(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolExecSpecialKind {
    ReadImage,
    CheckpointSave,
    CheckpointOp,
    MetaToolCall,
    SwarmReadFold,
    SwarmBoardFold,
    CheckpointJournalFold,
}

// @table:decisions object=ToolExecSpecialKind module=tool_permission_policy_op
pub const TOOL_EXEC_SPECIAL_KIND_TABLE: &[(&'static str, ToolExecSpecialKind)] = &[
    ("read_image", ToolExecSpecialKind::ReadImage),
    ("checkpoint.save", ToolExecSpecialKind::CheckpointSave),
    ("checkpoint.op", ToolExecSpecialKind::CheckpointOp),
    ("tool.call", ToolExecSpecialKind::MetaToolCall),
    ("swarm.read", ToolExecSpecialKind::SwarmReadFold),
    ("task.inspect", ToolExecSpecialKind::SwarmReadFold),
    ("swarm.board", ToolExecSpecialKind::SwarmBoardFold),
    ("board.messages", ToolExecSpecialKind::SwarmBoardFold),
    ("checkpoint.read", ToolExecSpecialKind::CheckpointJournalFold),
    ("checkpoint.search", ToolExecSpecialKind::CheckpointJournalFold),
    ("checkpoint.tree", ToolExecSpecialKind::CheckpointJournalFold),
];

pub fn lookup_tool_exec_special_kind(tool_name: &str) -> Option<ToolExecSpecialKind> {
    appsdk_table_engine::find_rule(TOOL_EXEC_SPECIAL_KIND_TABLE, |r| r.0 == tool_name)
        .expect("TOOL_EXEC_SPECIAL_KIND_TABLE must be conflict-free")
        .map(|r| r.1)
}

pub fn is_read_image_tool(tool_name: &str) -> bool {
    lookup_tool_exec_special_kind(tool_name) == Some(ToolExecSpecialKind::ReadImage)
}

pub fn is_meta_unwrap_tool(tool_name: &str) -> bool {
    lookup_tool_exec_special_kind(tool_name) == Some(ToolExecSpecialKind::MetaToolCall)
        || crate::tool_ops::vdag_op::is_high_density_mux_operator(tool_name)
}

pub fn is_checkpoint_save_tool_call(call: &ToolCall) -> bool {
    let kind = lookup_tool_exec_special_kind(&call.name);
    let direct = kind == Some(ToolExecSpecialKind::CheckpointSave);
    let mux_save = kind == Some(ToolExecSpecialKind::CheckpointOp)
        && call
            .arguments
            .get("action")
            .and_then(Value::as_str)
            .is_some_and(|a| a.eq_ignore_ascii_case("save"));
    direct || mux_save
}

pub fn is_swarm_read_fold_tool(tool_name: &str) -> bool {
    lookup_tool_exec_special_kind(tool_name) == Some(ToolExecSpecialKind::SwarmReadFold)
}

pub fn is_swarm_board_fold_tool(tool_name: &str) -> bool {
    lookup_tool_exec_special_kind(tool_name) == Some(ToolExecSpecialKind::SwarmBoardFold)
}

pub fn is_checkpoint_journal_fold_tool(tool_name: &str) -> bool {
    matches!(
        lookup_tool_exec_special_kind(tool_name),
        Some(ToolExecSpecialKind::CheckpointJournalFold | ToolExecSpecialKind::CheckpointOp)
    )
}

// ---------------------------------------------------------------------------
// TechMaster breakthrough execution tool classification
// ---------------------------------------------------------------------------

// @table:decisions object=BreakthroughExcludedToolGroup module=tool_permission_policy_op
pub const BREAKTHROUGH_EXCLUDED_TOOL_GROUPS_TABLE: &[(ToolGroupId, bool)] = &[
    (ToolGroupId::Core, true),
    (ToolGroupId::Swarm, true),
    (ToolGroupId::Task, true),
    (ToolGroupId::Approval, true),
];

// Explicit exceptions matching the historical breakthrough exclusion contract:
// `qqbot.send` belongs to `ToolGroupId::Admin` but is coordination-only (not breakthrough execution),
// whereas `tool.call` / `checkpoint.*` belong to Core/Checkpoint and may wrap execution probes.
// @table:decisions object=BreakthroughExcludedToolOverride module=tool_permission_policy_op
pub const BREAKTHROUGH_EXCLUDED_TOOL_OVERRIDES_TABLE: &[(&'static str, bool)] = &[
    ("qqbot.send", true),
    ("tool.call", false),
    ("task.op", true),
    ("task.close", true),
    ("turn.end", true),
    ("user.reply", true),
    ("user.present", true),
    ("ask.user", true),
    ("swarm.spawn", true),
    ("task.create", true),
    ("swarm.send", true),
    ("swarm.stop", true),
    ("swarm.list", true),
    ("swarm.read", true),
    ("swarm.post", true),
    ("swarm.board", true),
    ("swarm.model", true),
    ("swarm.rewire", true),
    ("escalate.op", true),
];

pub fn is_breakthrough_execution_tool(tool_name: &str) -> bool {
    let override_excluded =
        appsdk_table_engine::find_rule(BREAKTHROUGH_EXCLUDED_TOOL_OVERRIDES_TABLE, |r| {
            r.0 == tool_name
        })
        .expect("BREAKTHROUGH_EXCLUDED_TOOL_OVERRIDES_TABLE must be conflict-free")
        .map(|r| r.1);
    let group_excluded = || {
        lookup_op_contract(tool_name).is_some_and(|contract| {
            appsdk_table_engine::find_rule(BREAKTHROUGH_EXCLUDED_TOOL_GROUPS_TABLE, |r| {
                r.0 == contract.group
            })
            .expect("BREAKTHROUGH_EXCLUDED_TOOL_GROUPS_TABLE must be conflict-free")
            .is_some_and(|r| r.1)
        })
    };
    !override_excluded.unwrap_or_else(group_excluded)
}

// ---------------------------------------------------------------------------
// Mandatory human-reply gate tool classification (G11 table-driven SSOT)
// ---------------------------------------------------------------------------

pub const USER_REPLY_TOOL_TABLE: &[&'static str] = &[
    "user.reply",
    "user.update",
    "user.present",
    "ask.user",
    "task.close",
    "qqbot.send",
    "user.op",
];

pub const GATED_SILENT_EXEC_TOOL_TABLE: &[&'static str] = &[
    "exec_command",
    "exec.op",
    "write_file",
    "edit_file",
    "swarm.spawn",
    "swarm.send",
    "swarm.stop",
    "swarm.op",
    "remote.exec",
    "browser.op",
];

pub fn is_user_reply_tool_call(call: &ToolCall) -> bool {
    let direct = USER_REPLY_TOOL_TABLE.contains(&call.name.as_str());
    let task_close = call.name == "task.op"
        && call
            .arguments
            .get("action")
            .and_then(Value::as_str)
            .is_some_and(|a| a.eq_ignore_ascii_case("close"));
    let turn_end_summary = call.name == "turn.end"
        && call
            .arguments
            .get("userSummary")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
    direct || task_close || turn_end_summary
}

pub fn is_gated_silent_exec_tool(tool_name: &str) -> bool {
    GATED_SILENT_EXEC_TOOL_TABLE.contains(&tool_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_PROFILES: &[RoleProfileId] = &[
        RoleProfileId::Ceo,
        RoleProfileId::Explicit,
        RoleProfileId::Implicit,
        RoleProfileId::Worker,
        RoleProfileId::Reviewer,
        RoleProfileId::AuditorRole,
        RoleProfileId::AuditorSubagent,
        RoleProfileId::TechMasterRole,
        RoleProfileId::TechMasterSubagent,
        RoleProfileId::Memory,
        RoleProfileId::Patrol,
        RoleProfileId::DesignAuthor,
        RoleProfileId::DesignReadOnly,
    ];

    #[test]
    fn capability_table_covers_every_profile_uniquely() {
        assert_eq!(TOOL_CAPABILITY_PERMISSION_TABLE.len(), ALL_PROFILES.len());
        for profile in ALL_PROFILES {
            let row = lookup_tool_capability_policy(*profile);
            assert_eq!(row.profile, *profile);
        }
    }

    #[test]
    fn cluster_stabilize_matrix_matches_scope_contract() {
        let ceo_status = evaluate_cluster_stabilize_permission(
            Some(ClusterStabilizeAction::Status),
            "global:ceo",
            None,
            false,
            false,
        );
        assert_eq!(
            ceo_status,
            ClusterStabilizeAuthDecision::Allow {
                scope: "global_cluster"
            }
        );
        assert_eq!(
            evaluate_cluster_stabilize_permission(
                Some(ClusterStabilizeAction::PauseWorkspace),
                "proj-a:explicit",
                None,
                false,
                true,
            ),
            ClusterStabilizeAuthDecision::Allow {
                scope: "single_workspace"
            }
        );
        assert_eq!(
            evaluate_cluster_stabilize_permission(
                Some(ClusterStabilizeAction::PauseWorkspace),
                "proj-a:explicit",
                None,
                false,
                false,
            ),
            ClusterStabilizeAuthDecision::DenyCrossProject
        );
        assert_eq!(
            evaluate_cluster_stabilize_permission(
                Some(ClusterStabilizeAction::SetPowerMode),
                "proj-a:explicit",
                None,
                false,
                true,
            ),
            ClusterStabilizeAuthDecision::DenyGlobalOnly
        );
        assert_eq!(
            evaluate_cluster_stabilize_permission(
                Some(ClusterStabilizeAction::Status),
                "proj-a:implicit",
                Some(SubagentRole::Worker),
                false,
                true,
            ),
            ClusterStabilizeAuthDecision::DenyRoleNotAllowed
        );
    }

    #[test]
    fn tech_master_mode_explicit_inherits_tech_master_capabilities() {
        let cap = lookup_tool_capability_for_key(
            "proj-a:explicit",
            Some(SubagentRole::TechMaster),
            false,
            false,
        );
        assert!(cap.tech_master_evolution);
        assert!(cap.plugin_rsi_read);
        assert!(cap.clone_execution_context);
        assert!(cap.cua_desktop_exec);
        assert!(cap.user_facing_close_root);
        assert!(cap.charter_is_project_manager);
    }

    #[test]
    fn breakthrough_and_special_tool_tables_match_contracts() {
        assert!(!is_breakthrough_execution_tool("qqbot.send"));
        assert!(!is_breakthrough_execution_tool("swarm.spawn"));
        assert!(!is_breakthrough_execution_tool("task.close"));
        assert!(is_breakthrough_execution_tool("read_file"));
        assert!(is_breakthrough_execution_tool("exec.op"));
        assert_eq!(resolve_approval_tool_decision("approval.approve"), Some("approve"));
        assert_eq!(resolve_approval_tool_decision("approval.reject"), Some("reject"));
        assert_eq!(resolve_approval_tool_decision("approval.escalate"), Some("escalate"));
        assert_eq!(resolve_approval_tool_decision("other"), None);
        assert!(default_wake_for_comm_tool("swarm.send"));
        assert!(!default_wake_for_comm_tool("comm.send"));
        assert!(is_read_image_tool("read_image"));
        assert!(!is_read_image_tool("read_file"));
        assert!(is_clone_context_target_role_allowed(Some(SubagentRole::Worker)));
        assert!(!is_clone_context_target_role_allowed(Some(SubagentRole::Reviewer)));
        assert!(!is_clone_context_target_role_allowed(None));
    }
}
