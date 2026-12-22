// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::parse_gate;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchDeliveryMode {
    Parallel,
    Queue,
    Steer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchDeliveryModeRow {
    pub wire_mode: &'static str,
    pub mode: DispatchDeliveryMode,
}

// @table:protocols protocol=dispatch_delivery_mode module=task_dispatch
pub const DISPATCH_DELIVERY_MODE_TABLE: &[DispatchDeliveryModeRow] = &[
    DispatchDeliveryModeRow {
        wire_mode: "parallel",
        mode: DispatchDeliveryMode::Parallel,
    },
    DispatchDeliveryModeRow {
        wire_mode: "queue",
        mode: DispatchDeliveryMode::Queue,
    },
    DispatchDeliveryModeRow {
        wire_mode: "steer",
        mode: DispatchDeliveryMode::Steer,
    },
];

pub fn parse_dispatch_delivery_mode(raw: Option<&str>) -> Result<DispatchDeliveryMode, String> {
    let Some(trimmed) = parse_gate::first_non_empty(&[raw.as_deref()]) else {
        return Ok(DispatchDeliveryMode::Parallel);
    };
    let norm = trimmed.to_ascii_lowercase();
    let row = appsdk_table_engine::find_rule(DISPATCH_DELIVERY_MODE_TABLE, |r| {
        r.wire_mode == norm
    })
    .map_err(|code| {
        format_agent_error(
            AgentErrorCode::OperationFailed,
            &format!("DISPATCH_DELIVERY_MODE_TABLE 规则冲突：{code}"),
        )
    })?
    .ok_or_else(|| {
        format_agent_error(
            AgentErrorCode::InvalidInput,
            &format!("未知的 deliveryMode `{trimmed}`（仅支持 parallel / queue / steer）。"),
        )
    })?;
    Ok(row.mode)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveSource {
    ExplicitBugIds,
    ExplicitTicketBugs,
    ParentTaskLineage,
    NoneRequiredOrEmpty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveSourceRule {
    pub scope: DispatchScopeKind,
    pub has_explicit_bug_ids: bool,
    pub has_explicit_ticket: Option<bool>,
    pub archive_source: ArchiveSource,
    pub persist_bug_ids_on_task: bool,
}

// @table:decisions object=DispatchArchiveSource module=task_dispatch
pub const ARCHIVE_SOURCE_TABLE: &[ArchiveSourceRule] = &[
    ArchiveSourceRule {
        scope: DispatchScopeKind::CrossProjectToExplicit,
        has_explicit_bug_ids: true,
        has_explicit_ticket: None,
        archive_source: ArchiveSource::ExplicitBugIds,
        persist_bug_ids_on_task: false,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::CrossProjectToExplicit,
        has_explicit_bug_ids: false,
        has_explicit_ticket: Some(true),
        archive_source: ArchiveSource::ExplicitTicketBugs,
        persist_bug_ids_on_task: false,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::CrossProjectToExplicit,
        has_explicit_bug_ids: false,
        has_explicit_ticket: Some(false),
        archive_source: ArchiveSource::NoneRequiredOrEmpty,
        persist_bug_ids_on_task: false,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        has_explicit_bug_ids: true,
        has_explicit_ticket: None,
        archive_source: ArchiveSource::ExplicitBugIds,
        persist_bug_ids_on_task: true,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        has_explicit_bug_ids: false,
        has_explicit_ticket: Some(true),
        archive_source: ArchiveSource::ExplicitTicketBugs,
        persist_bug_ids_on_task: true,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        has_explicit_bug_ids: false,
        has_explicit_ticket: Some(false),
        archive_source: ArchiveSource::NoneRequiredOrEmpty,
        persist_bug_ids_on_task: true,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_bug_ids: true,
        has_explicit_ticket: None,
        archive_source: ArchiveSource::ExplicitBugIds,
        persist_bug_ids_on_task: true,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_bug_ids: false,
        has_explicit_ticket: Some(true),
        archive_source: ArchiveSource::ExplicitTicketBugs,
        persist_bug_ids_on_task: true,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_bug_ids: false,
        has_explicit_ticket: Some(false),
        archive_source: ArchiveSource::ParentTaskLineage,
        persist_bug_ids_on_task: true,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectWorkerSubagent,
        has_explicit_bug_ids: true,
        has_explicit_ticket: None,
        archive_source: ArchiveSource::ExplicitBugIds,
        persist_bug_ids_on_task: true,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectWorkerSubagent,
        has_explicit_bug_ids: false,
        has_explicit_ticket: Some(true),
        archive_source: ArchiveSource::ExplicitTicketBugs,
        persist_bug_ids_on_task: true,
    },
    ArchiveSourceRule {
        scope: DispatchScopeKind::SameProjectWorkerSubagent,
        has_explicit_bug_ids: false,
        has_explicit_ticket: Some(false),
        archive_source: ArchiveSource::ParentTaskLineage,
        persist_bug_ids_on_task: true,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceSource {
    TargetProjectDefault,
    ExplicitWorktreeCwd,
    InheritParentWorktree,
    FallbackProjectCwd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteScopePolicy {
    KeepSoftHint,
    ClearForControlPlaneHandoff,
    StripForReadonlyRoleAndFlag,
    KeepEmpty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceSourceRule {
    pub scope: DispatchScopeKind,
    pub has_explicit_worktree_cwd: Option<bool>,
    pub has_parent_worktree_cwd: Option<bool>,
    pub has_requested_write_scope: Option<bool>,
    pub workspace_source: WorkspaceSource,
    pub write_scope_policy: WriteScopePolicy,
}

// @table:decisions object=DispatchWorkspaceSource module=task_dispatch
pub const WORKSPACE_SOURCE_TABLE: &[WorkspaceSourceRule] = &[
    WorkspaceSourceRule {
        scope: DispatchScopeKind::CrossProjectToExplicit,
        has_explicit_worktree_cwd: None,
        has_parent_worktree_cwd: None,
        has_requested_write_scope: None,
        workspace_source: WorkspaceSource::TargetProjectDefault,
        write_scope_policy: WriteScopePolicy::ClearForControlPlaneHandoff,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        has_explicit_worktree_cwd: Some(true),
        has_parent_worktree_cwd: None,
        has_requested_write_scope: None,
        workspace_source: WorkspaceSource::ExplicitWorktreeCwd,
        write_scope_policy: WriteScopePolicy::ClearForControlPlaneHandoff,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        has_explicit_worktree_cwd: Some(false),
        has_parent_worktree_cwd: Some(true),
        has_requested_write_scope: None,
        workspace_source: WorkspaceSource::InheritParentWorktree,
        write_scope_policy: WriteScopePolicy::ClearForControlPlaneHandoff,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        has_explicit_worktree_cwd: Some(false),
        has_parent_worktree_cwd: Some(false),
        has_requested_write_scope: None,
        workspace_source: WorkspaceSource::FallbackProjectCwd,
        write_scope_policy: WriteScopePolicy::ClearForControlPlaneHandoff,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_worktree_cwd: Some(true),
        has_parent_worktree_cwd: None,
        has_requested_write_scope: Some(true),
        workspace_source: WorkspaceSource::ExplicitWorktreeCwd,
        write_scope_policy: WriteScopePolicy::StripForReadonlyRoleAndFlag,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_worktree_cwd: Some(true),
        has_parent_worktree_cwd: None,
        has_requested_write_scope: Some(false),
        workspace_source: WorkspaceSource::ExplicitWorktreeCwd,
        write_scope_policy: WriteScopePolicy::KeepEmpty,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_worktree_cwd: Some(false),
        has_parent_worktree_cwd: Some(true),
        has_requested_write_scope: Some(true),
        workspace_source: WorkspaceSource::InheritParentWorktree,
        write_scope_policy: WriteScopePolicy::StripForReadonlyRoleAndFlag,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_worktree_cwd: Some(false),
        has_parent_worktree_cwd: Some(true),
        has_requested_write_scope: Some(false),
        workspace_source: WorkspaceSource::InheritParentWorktree,
        write_scope_policy: WriteScopePolicy::KeepEmpty,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_worktree_cwd: Some(false),
        has_parent_worktree_cwd: Some(false),
        has_requested_write_scope: Some(true),
        workspace_source: WorkspaceSource::FallbackProjectCwd,
        write_scope_policy: WriteScopePolicy::StripForReadonlyRoleAndFlag,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        has_explicit_worktree_cwd: Some(false),
        has_parent_worktree_cwd: Some(false),
        has_requested_write_scope: Some(false),
        workspace_source: WorkspaceSource::FallbackProjectCwd,
        write_scope_policy: WriteScopePolicy::KeepEmpty,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectWorkerSubagent,
        has_explicit_worktree_cwd: Some(true),
        has_parent_worktree_cwd: None,
        has_requested_write_scope: None,
        workspace_source: WorkspaceSource::ExplicitWorktreeCwd,
        write_scope_policy: WriteScopePolicy::KeepSoftHint,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectWorkerSubagent,
        has_explicit_worktree_cwd: Some(false),
        has_parent_worktree_cwd: Some(true),
        has_requested_write_scope: None,
        workspace_source: WorkspaceSource::InheritParentWorktree,
        write_scope_policy: WriteScopePolicy::KeepSoftHint,
    },
    WorkspaceSourceRule {
        scope: DispatchScopeKind::SameProjectWorkerSubagent,
        has_explicit_worktree_cwd: Some(false),
        has_parent_worktree_cwd: Some(false),
        has_requested_write_scope: None,
        workspace_source: WorkspaceSource::FallbackProjectCwd,
        write_scope_policy: WriteScopePolicy::KeepSoftHint,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyPolicy {
    /// Preserve explicit `dependsOn` and `dependencyRequirements` across all scopes (never drop on cross-project).
    PreserveExplicit,
    /// Preserve explicit dependencies and append queue-order predecessor (`afterTaskId` or active peer).
    PreserveAndAppendQueueOrder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyPolicyRule {
    pub scope: Option<DispatchScopeKind>,
    pub delivery_mode: DispatchDeliveryMode,
    pub policy: DependencyPolicy,
}

// @table:decisions object=DispatchDependencyPolicy module=task_dispatch
pub const DEPENDENCY_POLICY_TABLE: &[DependencyPolicyRule] = &[
    DependencyPolicyRule {
        scope: None,
        delivery_mode: DispatchDeliveryMode::Parallel,
        policy: DependencyPolicy::PreserveExplicit,
    },
    DependencyPolicyRule {
        scope: None,
        delivery_mode: DispatchDeliveryMode::Steer,
        policy: DependencyPolicy::PreserveExplicit,
    },
    DependencyPolicyRule {
        scope: None,
        delivery_mode: DispatchDeliveryMode::Queue,
        policy: DependencyPolicy::PreserveAndAppendQueueOrder,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderSource {
    SubagentRoleConfiguredDefault,
    ExplicitProviderArg,
    RuntimeRoleDefault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderSourceRule {
    pub role_has_configured_provider: bool,
    pub has_explicit_provider_id: Option<bool>,
    pub source: ProviderSource,
}

// @table:decisions object=DispatchProviderSource module=task_dispatch
pub const PROVIDER_SOURCE_TABLE: &[ProviderSourceRule] = &[
    ProviderSourceRule {
        role_has_configured_provider: true,
        has_explicit_provider_id: None,
        source: ProviderSource::SubagentRoleConfiguredDefault,
    },
    ProviderSourceRule {
        role_has_configured_provider: false,
        has_explicit_provider_id: Some(true),
        source: ProviderSource::ExplicitProviderArg,
    },
    ProviderSourceRule {
        role_has_configured_provider: false,
        has_explicit_provider_id: Some(false),
        source: ProviderSource::RuntimeRoleDefault,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionOwnerPolicy {
    TargetExplicitViaCrossTicket,
    SameProjectImplicitLeader,
    SameProjectSubagentUnderParent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchTicketBindingPolicy {
    ReuseExplicitCrossTicket,
    MintCrossProjectTicket,
    BindExistingInboundTicket,
    InheritActiveParentTicket,
    NoTicket,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParentBindingPolicy {
    ForbiddenOnCrossProject,
    DetachedPeerFromSharedSession,
    BindSameProjectParent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecutionOwnerRule {
    pub scope: DispatchScopeKind,
    pub caller_is_shared_main_session: Option<bool>,
    pub has_explicit_ticket: Option<bool>,
    pub has_explicit_bug_ids: Option<bool>,
    pub has_inheritable_parent_ticket: Option<bool>,
    pub execution_owner: ExecutionOwnerPolicy,
    pub ticket_binding: DispatchTicketBindingPolicy,
    pub parent_binding: ParentBindingPolicy,
}

// @table:decisions object=DispatchExecutionOwner module=task_dispatch
pub const EXECUTION_OWNER_TABLE: &[ExecutionOwnerRule] = &[
    ExecutionOwnerRule {
        scope: DispatchScopeKind::CrossProjectToExplicit,
        caller_is_shared_main_session: None,
        has_explicit_ticket: Some(true),
        has_explicit_bug_ids: None,
        has_inheritable_parent_ticket: None,
        execution_owner: ExecutionOwnerPolicy::TargetExplicitViaCrossTicket,
        ticket_binding: DispatchTicketBindingPolicy::ReuseExplicitCrossTicket,
        parent_binding: ParentBindingPolicy::ForbiddenOnCrossProject,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::CrossProjectToExplicit,
        caller_is_shared_main_session: None,
        has_explicit_ticket: Some(false),
        has_explicit_bug_ids: None,
        has_inheritable_parent_ticket: None,
        execution_owner: ExecutionOwnerPolicy::TargetExplicitViaCrossTicket,
        ticket_binding: DispatchTicketBindingPolicy::MintCrossProjectTicket,
        parent_binding: ParentBindingPolicy::ForbiddenOnCrossProject,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        caller_is_shared_main_session: Some(true),
        has_explicit_ticket: Some(true),
        has_explicit_bug_ids: None,
        has_inheritable_parent_ticket: None,
        execution_owner: ExecutionOwnerPolicy::SameProjectImplicitLeader,
        ticket_binding: DispatchTicketBindingPolicy::BindExistingInboundTicket,
        parent_binding: ParentBindingPolicy::DetachedPeerFromSharedSession,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        caller_is_shared_main_session: Some(false),
        has_explicit_ticket: Some(true),
        has_explicit_bug_ids: None,
        has_inheritable_parent_ticket: None,
        execution_owner: ExecutionOwnerPolicy::SameProjectImplicitLeader,
        ticket_binding: DispatchTicketBindingPolicy::BindExistingInboundTicket,
        parent_binding: ParentBindingPolicy::BindSameProjectParent,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        caller_is_shared_main_session: Some(true),
        has_explicit_ticket: Some(false),
        has_explicit_bug_ids: Some(false),
        has_inheritable_parent_ticket: Some(true),
        execution_owner: ExecutionOwnerPolicy::SameProjectImplicitLeader,
        ticket_binding: DispatchTicketBindingPolicy::InheritActiveParentTicket,
        parent_binding: ParentBindingPolicy::DetachedPeerFromSharedSession,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        caller_is_shared_main_session: Some(false),
        has_explicit_ticket: Some(false),
        has_explicit_bug_ids: Some(false),
        has_inheritable_parent_ticket: Some(true),
        execution_owner: ExecutionOwnerPolicy::SameProjectImplicitLeader,
        ticket_binding: DispatchTicketBindingPolicy::InheritActiveParentTicket,
        parent_binding: ParentBindingPolicy::BindSameProjectParent,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        caller_is_shared_main_session: Some(true),
        has_explicit_ticket: Some(false),
        has_explicit_bug_ids: Some(false),
        has_inheritable_parent_ticket: Some(false),
        execution_owner: ExecutionOwnerPolicy::SameProjectImplicitLeader,
        ticket_binding: DispatchTicketBindingPolicy::NoTicket,
        parent_binding: ParentBindingPolicy::DetachedPeerFromSharedSession,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        caller_is_shared_main_session: Some(false),
        has_explicit_ticket: Some(false),
        has_explicit_bug_ids: Some(false),
        has_inheritable_parent_ticket: Some(false),
        execution_owner: ExecutionOwnerPolicy::SameProjectImplicitLeader,
        ticket_binding: DispatchTicketBindingPolicy::NoTicket,
        parent_binding: ParentBindingPolicy::BindSameProjectParent,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        caller_is_shared_main_session: Some(true),
        has_explicit_ticket: Some(false),
        has_explicit_bug_ids: Some(true),
        has_inheritable_parent_ticket: None,
        execution_owner: ExecutionOwnerPolicy::SameProjectImplicitLeader,
        ticket_binding: DispatchTicketBindingPolicy::NoTicket,
        parent_binding: ParentBindingPolicy::DetachedPeerFromSharedSession,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectToImplicitLeader,
        caller_is_shared_main_session: Some(false),
        has_explicit_ticket: Some(false),
        has_explicit_bug_ids: Some(true),
        has_inheritable_parent_ticket: None,
        execution_owner: ExecutionOwnerPolicy::SameProjectImplicitLeader,
        ticket_binding: DispatchTicketBindingPolicy::NoTicket,
        parent_binding: ParentBindingPolicy::BindSameProjectParent,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectReadonlySubagent,
        caller_is_shared_main_session: None,
        has_explicit_ticket: None,
        has_explicit_bug_ids: None,
        has_inheritable_parent_ticket: None,
        execution_owner: ExecutionOwnerPolicy::SameProjectSubagentUnderParent,
        ticket_binding: DispatchTicketBindingPolicy::NoTicket,
        parent_binding: ParentBindingPolicy::BindSameProjectParent,
    },
    ExecutionOwnerRule {
        scope: DispatchScopeKind::SameProjectWorkerSubagent,
        caller_is_shared_main_session: None,
        has_explicit_ticket: None,
        has_explicit_bug_ids: None,
        has_inheritable_parent_ticket: None,
        execution_owner: ExecutionOwnerPolicy::SameProjectSubagentUnderParent,
        ticket_binding: DispatchTicketBindingPolicy::NoTicket,
        parent_binding: ParentBindingPolicy::BindSameProjectParent,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartConditionPolicy {
    SteerExistingLiveTask,
    DeferredToInbox,
    HoldEnqueueUntilInboundTicketBound,
    EnqueueWaitingDependencies,
    EnqueueImmediate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartConditionRule {
    pub delivery_mode: Option<DispatchDeliveryMode>,
    pub has_live_steer_target: Option<bool>,
    pub deferred: Option<bool>,
    pub requires_inbound_ticket_bind: Option<bool>,
    pub has_reusable_implicit_for_ticket: Option<bool>,
    pub has_dependencies: Option<bool>,
    pub policy: StartConditionPolicy,
}

// @table:decisions object=DispatchStartCondition module=task_dispatch
pub const START_CONDITION_TABLE: &[StartConditionRule] = &[
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Steer),
        has_live_steer_target: Some(true),
        deferred: None,
        requires_inbound_ticket_bind: None,
        has_reusable_implicit_for_ticket: None,
        has_dependencies: None,
        policy: StartConditionPolicy::SteerExistingLiveTask,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Steer),
        has_live_steer_target: Some(false),
        deferred: Some(true),
        requires_inbound_ticket_bind: None,
        has_reusable_implicit_for_ticket: None,
        has_dependencies: None,
        policy: StartConditionPolicy::DeferredToInbox,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Parallel),
        has_live_steer_target: None,
        deferred: Some(true),
        requires_inbound_ticket_bind: None,
        has_reusable_implicit_for_ticket: None,
        has_dependencies: None,
        policy: StartConditionPolicy::DeferredToInbox,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Queue),
        has_live_steer_target: None,
        deferred: Some(true),
        requires_inbound_ticket_bind: None,
        has_reusable_implicit_for_ticket: None,
        has_dependencies: None,
        policy: StartConditionPolicy::DeferredToInbox,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Steer),
        has_live_steer_target: Some(false),
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(false),
        has_dependencies: None,
        policy: StartConditionPolicy::HoldEnqueueUntilInboundTicketBound,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Parallel),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(false),
        has_dependencies: None,
        policy: StartConditionPolicy::HoldEnqueueUntilInboundTicketBound,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Queue),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(false),
        has_dependencies: None,
        policy: StartConditionPolicy::HoldEnqueueUntilInboundTicketBound,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Steer),
        has_live_steer_target: Some(false),
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(true),
        has_dependencies: Some(true),
        policy: StartConditionPolicy::EnqueueWaitingDependencies,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Steer),
        has_live_steer_target: Some(false),
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(true),
        has_dependencies: Some(false),
        policy: StartConditionPolicy::EnqueueImmediate,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Steer),
        has_live_steer_target: Some(false),
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(false),
        has_reusable_implicit_for_ticket: None,
        has_dependencies: Some(true),
        policy: StartConditionPolicy::EnqueueWaitingDependencies,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Steer),
        has_live_steer_target: Some(false),
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(false),
        has_reusable_implicit_for_ticket: None,
        has_dependencies: Some(false),
        policy: StartConditionPolicy::EnqueueImmediate,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Parallel),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(true),
        has_dependencies: Some(true),
        policy: StartConditionPolicy::EnqueueWaitingDependencies,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Parallel),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(true),
        has_dependencies: Some(false),
        policy: StartConditionPolicy::EnqueueImmediate,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Parallel),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(false),
        has_reusable_implicit_for_ticket: None,
        has_dependencies: Some(true),
        policy: StartConditionPolicy::EnqueueWaitingDependencies,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Parallel),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(false),
        has_reusable_implicit_for_ticket: None,
        has_dependencies: Some(false),
        policy: StartConditionPolicy::EnqueueImmediate,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Queue),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(true),
        has_dependencies: Some(true),
        policy: StartConditionPolicy::EnqueueWaitingDependencies,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Queue),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(true),
        has_reusable_implicit_for_ticket: Some(true),
        has_dependencies: Some(false),
        policy: StartConditionPolicy::EnqueueImmediate,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Queue),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(false),
        has_reusable_implicit_for_ticket: None,
        has_dependencies: Some(true),
        policy: StartConditionPolicy::EnqueueWaitingDependencies,
    },
    StartConditionRule {
        delivery_mode: Some(DispatchDeliveryMode::Queue),
        has_live_steer_target: None,
        deferred: Some(false),
        requires_inbound_ticket_bind: Some(false),
        has_reusable_implicit_for_ticket: None,
        has_dependencies: Some(false),
        policy: StartConditionPolicy::EnqueueImmediate,
    },
];
