use super::*;
use super::dependency_readiness::opt_eq;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParentCloseChildSettlementFacts {
    pub archived: bool,
    pub is_closed: bool,
    pub is_active: bool,
    pub has_live_descendants: bool,
    pub parent_outcome_is_succeeded: bool,
    pub status: TaskStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParentCloseChildSettlementAction {
    Skip,
    CloseWithParentOutcome,
    CloseWithOutcome(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParentCloseChildSettlementRule {
    pub archived: Option<bool>,
    pub is_closed: Option<bool>,
    pub is_active: Option<bool>,
    pub has_live_descendants: Option<bool>,
    pub parent_outcome_is_succeeded: Option<bool>,
    pub status: Option<TaskStatus>,
    pub action: ParentCloseChildSettlementAction,
}

// @table:decisions object=ParentCloseChildSettlement module=dag_sched_op
pub const PARENT_CLOSE_CHILD_SETTLEMENT_TABLE: &[ParentCloseChildSettlementRule] = &[
    ParentCloseChildSettlementRule {
        archived: Some(true),
        is_closed: None,
        is_active: None,
        has_live_descendants: None,
        parent_outcome_is_succeeded: None,
        status: None,
        action: ParentCloseChildSettlementAction::Skip,
    },
    ParentCloseChildSettlementRule {
        archived: Some(false),
        is_closed: Some(true),
        is_active: None,
        has_live_descendants: None,
        parent_outcome_is_succeeded: None,
        status: None,
        action: ParentCloseChildSettlementAction::Skip,
    },
    ParentCloseChildSettlementRule {
        archived: Some(false),
        is_closed: Some(false),
        is_active: Some(true),
        has_live_descendants: None,
        parent_outcome_is_succeeded: None,
        status: None,
        action: ParentCloseChildSettlementAction::Skip,
    },
    ParentCloseChildSettlementRule {
        archived: Some(false),
        is_closed: Some(false),
        is_active: Some(false),
        has_live_descendants: Some(true),
        parent_outcome_is_succeeded: None,
        status: None,
        action: ParentCloseChildSettlementAction::Skip,
    },
    ParentCloseChildSettlementRule {
        archived: Some(false),
        is_closed: Some(false),
        is_active: Some(false),
        has_live_descendants: Some(false),
        parent_outcome_is_succeeded: None,
        status: Some(TaskStatus::ReadyForReview),
        action: ParentCloseChildSettlementAction::CloseWithParentOutcome,
    },
    ParentCloseChildSettlementRule {
        archived: Some(false),
        is_closed: Some(false),
        is_active: Some(false),
        has_live_descendants: Some(false),
        parent_outcome_is_succeeded: Some(true),
        status: Some(TaskStatus::Succeeded),
        action: ParentCloseChildSettlementAction::CloseWithOutcome("succeeded"),
    },
    ParentCloseChildSettlementRule {
        archived: Some(false),
        is_closed: Some(false),
        is_active: Some(false),
        has_live_descendants: Some(false),
        parent_outcome_is_succeeded: Some(false),
        status: Some(TaskStatus::Succeeded),
        action: ParentCloseChildSettlementAction::CloseWithParentOutcome,
    },
    ParentCloseChildSettlementRule {
        archived: Some(false),
        is_closed: Some(false),
        is_active: Some(false),
        has_live_descendants: Some(false),
        parent_outcome_is_succeeded: None,
        status: Some(TaskStatus::Failed),
        action: ParentCloseChildSettlementAction::CloseWithOutcome("failed"),
    },
    ParentCloseChildSettlementRule {
        archived: Some(false),
        is_closed: Some(false),
        is_active: Some(false),
        has_live_descendants: Some(false),
        parent_outcome_is_succeeded: None,
        status: Some(TaskStatus::Stopped),
        action: ParentCloseChildSettlementAction::CloseWithOutcome("stopped"),
    },
    ParentCloseChildSettlementRule {
        archived: Some(false),
        is_closed: Some(false),
        is_active: Some(false),
        has_live_descendants: Some(false),
        parent_outcome_is_succeeded: None,
        status: Some(TaskStatus::Created),
        action: ParentCloseChildSettlementAction::Skip,
    },
    ParentCloseChildSettlementRule {
        archived: Some(false),
        is_closed: Some(false),
        is_active: Some(false),
        has_live_descendants: Some(false),
        parent_outcome_is_succeeded: None,
        status: Some(TaskStatus::Queued),
        action: ParentCloseChildSettlementAction::Skip,
    },
    ParentCloseChildSettlementRule {
        archived: Some(false),
        is_closed: Some(false),
        is_active: Some(false),
        has_live_descendants: Some(false),
        parent_outcome_is_succeeded: None,
        status: Some(TaskStatus::Running),
        action: ParentCloseChildSettlementAction::Skip,
    },
    ParentCloseChildSettlementRule {
        archived: Some(false),
        is_closed: Some(false),
        is_active: Some(false),
        has_live_descendants: Some(false),
        parent_outcome_is_succeeded: None,
        status: Some(TaskStatus::Waiting),
        action: ParentCloseChildSettlementAction::Skip,
    },
    ParentCloseChildSettlementRule {
        archived: Some(false),
        is_closed: Some(false),
        is_active: Some(false),
        has_live_descendants: Some(false),
        parent_outcome_is_succeeded: None,
        status: Some(TaskStatus::Blocked),
        action: ParentCloseChildSettlementAction::Skip,
    },
];

pub fn evaluate_parent_close_child_settlement(
    facts: ParentCloseChildSettlementFacts,
) -> Result<ParentCloseChildSettlementAction, String> {
    let row = appsdk_table_engine::find_rule(PARENT_CLOSE_CHILD_SETTLEMENT_TABLE, |r| {
        opt_eq(r.archived, facts.archived)
            && opt_eq(r.is_closed, facts.is_closed)
            && opt_eq(r.is_active, facts.is_active)
            && opt_eq(r.has_live_descendants, facts.has_live_descendants)
            && opt_eq(
                r.parent_outcome_is_succeeded,
                facts.parent_outcome_is_succeeded,
            )
            && opt_eq(r.status, facts.status)
    })
    .map_err(|code| format!("PARENT_CLOSE_CHILD_SETTLEMENT_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "PARENT_CLOSE_CHILD_SETTLEMENT_TABLE missing rule for {:?}",
            facts
        )
    })?;
    Ok(row.action)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParentDeathCascadeFacts {
    pub parent_is_terminal_dead: bool,
    pub has_live_descendants: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParentDeathCascadeAction {
    CascadeStopLiveDescendants,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParentDeathCascadeRule {
    parent_is_terminal_dead: Option<bool>,
    has_live_descendants: Option<bool>,
    action: ParentDeathCascadeAction,
}

// @table:decisions object=ParentDeathDescendantCascade module=dag_sched_op
const PARENT_DEATH_DESCENDANT_CASCADE_TABLE: &[ParentDeathCascadeRule] = &[
    ParentDeathCascadeRule {
        parent_is_terminal_dead: Some(true),
        has_live_descendants: Some(true),
        action: ParentDeathCascadeAction::CascadeStopLiveDescendants,
    },
    ParentDeathCascadeRule {
        parent_is_terminal_dead: Some(true),
        has_live_descendants: Some(false),
        action: ParentDeathCascadeAction::None,
    },
    ParentDeathCascadeRule {
        parent_is_terminal_dead: Some(false),
        has_live_descendants: None,
        action: ParentDeathCascadeAction::None,
    },
];

pub fn evaluate_parent_death_descendant_cascade(
    facts: ParentDeathCascadeFacts,
) -> Result<ParentDeathCascadeAction, String> {
    let row = appsdk_table_engine::find_rule(PARENT_DEATH_DESCENDANT_CASCADE_TABLE, |r| {
        opt_eq(r.parent_is_terminal_dead, facts.parent_is_terminal_dead)
            && opt_eq(r.has_live_descendants, facts.has_live_descendants)
    })
    .map_err(|code| format!("PARENT_DEATH_DESCENDANT_CASCADE_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!("PARENT_DEATH_DESCENDANT_CASCADE_TABLE missing rule for {facts:?}")
    })?;
    Ok(row.action)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchDependencyAdmissionAction {
    Allow,
    RejectDead,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchDependencyAdmissionRule {
    pub readiness: DependencyReadiness,
    pub action: DispatchDependencyAdmissionAction,
}

// @table:decisions object=DispatchDependencyAdmission module=dag_sched_op
pub const DISPATCH_DEPENDENCY_ADMISSION_TABLE: &[DispatchDependencyAdmissionRule] = &[
    DispatchDependencyAdmissionRule {
        readiness: DependencyReadiness::Satisfied,
        action: DispatchDependencyAdmissionAction::Allow,
    },
    DispatchDependencyAdmissionRule {
        readiness: DependencyReadiness::Waiting,
        action: DispatchDependencyAdmissionAction::Allow,
    },
    DispatchDependencyAdmissionRule {
        readiness: DependencyReadiness::Failed,
        action: DispatchDependencyAdmissionAction::RejectDead,
    },
];

pub fn evaluate_dispatch_dependency_admission(
    readiness: DependencyReadiness,
) -> Result<DispatchDependencyAdmissionAction, String> {
    let row = appsdk_table_engine::find_rule(DISPATCH_DEPENDENCY_ADMISSION_TABLE, |r| {
        r.readiness == readiness
    })
    .map_err(|code| format!("DISPATCH_DEPENDENCY_ADMISSION_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "DISPATCH_DEPENDENCY_ADMISSION_TABLE missing rule for {:?}",
            readiness
        )
    })?;
    Ok(row.action)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmRewireAdmissionFacts {
    pub is_archived: bool,
    pub is_closed: bool,
    pub is_terminal: bool,
    pub is_manager: bool,
    pub is_running: bool,
    pub mutates_depends_on: bool,
    pub mutates_directive_or_title: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmRewireAdmissionAction {
    Allow,
    RejectTerminal,
    RejectUnauthorized,
    RejectRunningDepMutation,
    RejectEmptyMutation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmRewireAdmissionRule {
    pub is_archived_or_closed_or_terminal: Option<bool>,
    pub is_manager: Option<bool>,
    pub is_running: Option<bool>,
    pub mutates_depends_on: Option<bool>,
    pub mutates_directive_or_title: Option<bool>,
    pub action: SwarmRewireAdmissionAction,
}

// @table:decisions object=SwarmRewireAdmission module=dag_sched_op
pub const SWARM_REWIRE_ADMISSION_TABLE: &[SwarmRewireAdmissionRule] = &[
    SwarmRewireAdmissionRule {
        is_archived_or_closed_or_terminal: Some(true),
        is_manager: None,
        is_running: None,
        mutates_depends_on: None,
        mutates_directive_or_title: None,
        action: SwarmRewireAdmissionAction::RejectTerminal,
    },
    SwarmRewireAdmissionRule {
        is_archived_or_closed_or_terminal: Some(false),
        is_manager: Some(false),
        is_running: None,
        mutates_depends_on: None,
        mutates_directive_or_title: None,
        action: SwarmRewireAdmissionAction::RejectUnauthorized,
    },
    SwarmRewireAdmissionRule {
        is_archived_or_closed_or_terminal: Some(false),
        is_manager: Some(true),
        is_running: Some(true),
        mutates_depends_on: Some(true),
        mutates_directive_or_title: None,
        action: SwarmRewireAdmissionAction::RejectRunningDepMutation,
    },
    SwarmRewireAdmissionRule {
        is_archived_or_closed_or_terminal: Some(false),
        is_manager: Some(true),
        is_running: Some(false),
        mutates_depends_on: Some(false),
        mutates_directive_or_title: Some(false),
        action: SwarmRewireAdmissionAction::RejectEmptyMutation,
    },
    SwarmRewireAdmissionRule {
        is_archived_or_closed_or_terminal: Some(false),
        is_manager: Some(true),
        is_running: Some(true),
        mutates_depends_on: Some(false),
        mutates_directive_or_title: Some(false),
        action: SwarmRewireAdmissionAction::RejectEmptyMutation,
    },
    SwarmRewireAdmissionRule {
        is_archived_or_closed_or_terminal: Some(false),
        is_manager: Some(true),
        is_running: Some(false),
        mutates_depends_on: Some(true),
        mutates_directive_or_title: None,
        action: SwarmRewireAdmissionAction::Allow,
    },
    SwarmRewireAdmissionRule {
        is_archived_or_closed_or_terminal: Some(false),
        is_manager: Some(true),
        is_running: None,
        mutates_depends_on: Some(false),
        mutates_directive_or_title: Some(true),
        action: SwarmRewireAdmissionAction::Allow,
    },
];

pub fn evaluate_swarm_rewire_admission(
    facts: SwarmRewireAdmissionFacts,
) -> Result<SwarmRewireAdmissionAction, String> {
    let blocked_terminal = facts.is_archived || facts.is_closed || facts.is_terminal;
    let opt_eq = |rule: Option<bool>, v: bool| rule.is_none_or(|expected| expected == v);
    let row = appsdk_table_engine::find_rule(SWARM_REWIRE_ADMISSION_TABLE, |r| {
        opt_eq(r.is_archived_or_closed_or_terminal, blocked_terminal)
            && opt_eq(r.is_manager, facts.is_manager)
            && opt_eq(r.is_running, facts.is_running)
            && opt_eq(r.mutates_depends_on, facts.mutates_depends_on)
            && opt_eq(r.mutates_directive_or_title, facts.mutates_directive_or_title)
    })
    .map_err(|code| format!("SWARM_REWIRE_ADMISSION_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("SWARM_REWIRE_ADMISSION_TABLE missing rule for {:?}", facts))?;
    Ok(row.action)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmStopAdmissionFacts {
    pub is_self_task: bool,
    pub is_manager: bool,
    pub is_archived_or_closed_or_terminal: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmStopAdmissionAction {
    Allow,
    RejectSelfStop,
    RejectUnauthorized,
    IdempotentTerminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmStopAdmissionRule {
    pub is_self_task: Option<bool>,
    pub is_manager: Option<bool>,
    pub is_archived_or_closed_or_terminal: Option<bool>,
    pub action: SwarmStopAdmissionAction,
}

// @table:decisions object=SwarmStopAdmission module=dag_sched_op
pub const SWARM_STOP_ADMISSION_TABLE: &[SwarmStopAdmissionRule] = &[
    SwarmStopAdmissionRule {
        is_self_task: Some(true),
        is_manager: None,
        is_archived_or_closed_or_terminal: None,
        action: SwarmStopAdmissionAction::RejectSelfStop,
    },
    SwarmStopAdmissionRule {
        is_self_task: Some(false),
        is_manager: Some(false),
        is_archived_or_closed_or_terminal: None,
        action: SwarmStopAdmissionAction::RejectUnauthorized,
    },
    SwarmStopAdmissionRule {
        is_self_task: Some(false),
        is_manager: Some(true),
        is_archived_or_closed_or_terminal: Some(true),
        action: SwarmStopAdmissionAction::IdempotentTerminal,
    },
    SwarmStopAdmissionRule {
        is_self_task: Some(false),
        is_manager: Some(true),
        is_archived_or_closed_or_terminal: Some(false),
        action: SwarmStopAdmissionAction::Allow,
    },
];

pub fn evaluate_swarm_stop_admission(
    facts: SwarmStopAdmissionFacts,
) -> Result<SwarmStopAdmissionAction, String> {
    let opt_eq = |rule: Option<bool>, v: bool| rule.is_none_or(|expected| expected == v);
    let row = appsdk_table_engine::find_rule(SWARM_STOP_ADMISSION_TABLE, |r| {
        opt_eq(r.is_self_task, facts.is_self_task)
            && opt_eq(r.is_manager, facts.is_manager)
            && opt_eq(
                r.is_archived_or_closed_or_terminal,
                facts.is_archived_or_closed_or_terminal,
            )
    })
    .map_err(|code| format!("SWARM_STOP_ADMISSION_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("SWARM_STOP_ADMISSION_TABLE missing rule for {:?}", facts))?;
    Ok(row.action)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadNodeDispositionFacts {
    pub is_dead_node: bool,
    pub has_live_parent: bool,
    pub dispatcher_already_notified: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeadNodeDispositionAction {
    Ignore,
    NotifyDispatcherForRebuild,
    ForceKillOrphanDeadNode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadNodeDispositionRule {
    pub is_dead_node: Option<bool>,
    pub has_live_parent: Option<bool>,
    pub dispatcher_already_notified: Option<bool>,
    pub action: DeadNodeDispositionAction,
}

// @table:decisions object=DeadNodeDisposition module=dag_sched_op
pub const DEAD_NODE_DISPOSITION_TABLE: &[DeadNodeDispositionRule] = &[
    DeadNodeDispositionRule {
        is_dead_node: Some(false),
        has_live_parent: None,
        dispatcher_already_notified: None,
        action: DeadNodeDispositionAction::Ignore,
    },
    DeadNodeDispositionRule {
        is_dead_node: Some(true),
        has_live_parent: Some(false),
        dispatcher_already_notified: None,
        action: DeadNodeDispositionAction::ForceKillOrphanDeadNode,
    },
    DeadNodeDispositionRule {
        is_dead_node: Some(true),
        has_live_parent: Some(true),
        dispatcher_already_notified: Some(true),
        action: DeadNodeDispositionAction::Ignore,
    },
    DeadNodeDispositionRule {
        is_dead_node: Some(true),
        has_live_parent: Some(true),
        dispatcher_already_notified: Some(false),
        action: DeadNodeDispositionAction::NotifyDispatcherForRebuild,
    },
];

pub fn evaluate_dead_node_disposition(
    facts: DeadNodeDispositionFacts,
) -> Result<DeadNodeDispositionAction, String> {
    let row = appsdk_table_engine::find_rule(DEAD_NODE_DISPOSITION_TABLE, |r| {
        opt_eq(r.is_dead_node, facts.is_dead_node)
            && opt_eq(r.has_live_parent, facts.has_live_parent)
            && opt_eq(
                r.dispatcher_already_notified,
                facts.dispatcher_already_notified,
            )
    })
    .map_err(|code| format!("DEAD_NODE_DISPOSITION_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("DEAD_NODE_DISPOSITION_TABLE missing rule for {:?}", facts))?;
    Ok(row.action)
}

/// Grace period (seconds) before an orphan terminal root task without live children or
/// downstream dependents is automatically closed to prevent stale alert accumulation.
pub const ORPHAN_ROOT_TERMINAL_GRACE_SECS: i64 = 2 * 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrphanTerminalCleanupFacts {
    pub is_unclosed_failed_or_stopped: bool,
    pub is_unclosed_ready_for_review_child: bool,
    pub has_parent_id: bool,
    pub has_live_parent: bool,
    pub has_live_downstream_dependent: bool,
    pub has_live_children: bool,
    pub is_stale_past_grace: bool,
    pub has_pending_human_gate: bool,
    pub is_shared_main_session: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrphanTerminalCleanupAction {
    Keep,
    AutoCloseOrphan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrphanTerminalCleanupRule {
    pub is_unclosed_failed_or_stopped: Option<bool>,
    pub is_unclosed_ready_for_review_child: Option<bool>,
    pub has_parent_id: Option<bool>,
    pub has_live_parent: Option<bool>,
    pub has_live_downstream_dependent: Option<bool>,
    pub has_live_children: Option<bool>,
    pub is_stale_past_grace: Option<bool>,
    pub has_pending_human_gate: Option<bool>,
    pub is_shared_main_session: Option<bool>,
    pub action: OrphanTerminalCleanupAction,
}

// @table:decisions object=OrphanTerminalCleanup module=dag_sched_op
pub const ORPHAN_TERMINAL_CLEANUP_TABLE: &[OrphanTerminalCleanupRule] = &[
    OrphanTerminalCleanupRule {
        is_unclosed_failed_or_stopped: None,
        is_unclosed_ready_for_review_child: None,
        has_parent_id: None,
        has_live_parent: None,
        has_live_downstream_dependent: None,
        has_live_children: None,
        is_stale_past_grace: None,
        has_pending_human_gate: Some(true),
        is_shared_main_session: None,
        action: OrphanTerminalCleanupAction::Keep,
    },
    OrphanTerminalCleanupRule {
        is_unclosed_failed_or_stopped: None,
        is_unclosed_ready_for_review_child: None,
        has_parent_id: None,
        has_live_parent: None,
        has_live_downstream_dependent: None,
        has_live_children: None,
        is_stale_past_grace: None,
        has_pending_human_gate: Some(false),
        is_shared_main_session: Some(true),
        action: OrphanTerminalCleanupAction::Keep,
    },
    OrphanTerminalCleanupRule {
        is_unclosed_failed_or_stopped: None,
        is_unclosed_ready_for_review_child: None,
        has_parent_id: None,
        has_live_parent: None,
        has_live_downstream_dependent: None,
        has_live_children: Some(true),
        is_stale_past_grace: None,
        has_pending_human_gate: Some(false),
        is_shared_main_session: Some(false),
        action: OrphanTerminalCleanupAction::Keep,
    },
    OrphanTerminalCleanupRule {
        is_unclosed_failed_or_stopped: None,
        is_unclosed_ready_for_review_child: None,
        has_parent_id: None,
        has_live_parent: None,
        has_live_downstream_dependent: Some(true),
        has_live_children: Some(false),
        is_stale_past_grace: None,
        has_pending_human_gate: Some(false),
        is_shared_main_session: Some(false),
        action: OrphanTerminalCleanupAction::Keep,
    },
    OrphanTerminalCleanupRule {
        is_unclosed_failed_or_stopped: None,
        is_unclosed_ready_for_review_child: None,
        has_parent_id: None,
        has_live_parent: Some(true),
        has_live_downstream_dependent: Some(false),
        has_live_children: Some(false),
        is_stale_past_grace: None,
        has_pending_human_gate: Some(false),
        is_shared_main_session: Some(false),
        action: OrphanTerminalCleanupAction::Keep,
    },
    OrphanTerminalCleanupRule {
        is_unclosed_failed_or_stopped: Some(false),
        is_unclosed_ready_for_review_child: Some(false),
        has_parent_id: None,
        has_live_parent: Some(false),
        has_live_downstream_dependent: Some(false),
        has_live_children: Some(false),
        is_stale_past_grace: None,
        has_pending_human_gate: Some(false),
        is_shared_main_session: Some(false),
        action: OrphanTerminalCleanupAction::Keep,
    },
    OrphanTerminalCleanupRule {
        is_unclosed_failed_or_stopped: Some(true),
        is_unclosed_ready_for_review_child: None,
        has_parent_id: Some(true),
        has_live_parent: Some(false),
        has_live_downstream_dependent: Some(false),
        has_live_children: Some(false),
        is_stale_past_grace: None,
        has_pending_human_gate: Some(false),
        is_shared_main_session: Some(false),
        action: OrphanTerminalCleanupAction::AutoCloseOrphan,
    },
    OrphanTerminalCleanupRule {
        is_unclosed_failed_or_stopped: Some(false),
        is_unclosed_ready_for_review_child: Some(true),
        has_parent_id: Some(true),
        has_live_parent: Some(false),
        has_live_downstream_dependent: Some(false),
        has_live_children: Some(false),
        is_stale_past_grace: Some(true),
        has_pending_human_gate: Some(false),
        is_shared_main_session: Some(false),
        action: OrphanTerminalCleanupAction::AutoCloseOrphan,
    },
    OrphanTerminalCleanupRule {
        is_unclosed_failed_or_stopped: Some(false),
        is_unclosed_ready_for_review_child: Some(true),
        has_parent_id: Some(true),
        has_live_parent: Some(false),
        has_live_downstream_dependent: Some(false),
        has_live_children: Some(false),
        is_stale_past_grace: Some(false),
        has_pending_human_gate: Some(false),
        is_shared_main_session: Some(false),
        action: OrphanTerminalCleanupAction::Keep,
    },
    OrphanTerminalCleanupRule {
        is_unclosed_failed_or_stopped: Some(true),
        is_unclosed_ready_for_review_child: None,
        has_parent_id: Some(false),
        has_live_parent: Some(false),
        has_live_downstream_dependent: Some(false),
        has_live_children: Some(false),
        is_stale_past_grace: Some(true),
        has_pending_human_gate: Some(false),
        is_shared_main_session: Some(false),
        action: OrphanTerminalCleanupAction::AutoCloseOrphan,
    },
    OrphanTerminalCleanupRule {
        is_unclosed_failed_or_stopped: Some(true),
        is_unclosed_ready_for_review_child: None,
        has_parent_id: Some(false),
        has_live_parent: Some(false),
        has_live_downstream_dependent: Some(false),
        has_live_children: Some(false),
        is_stale_past_grace: Some(false),
        has_pending_human_gate: Some(false),
        is_shared_main_session: Some(false),
        action: OrphanTerminalCleanupAction::Keep,
    },
    OrphanTerminalCleanupRule {
        is_unclosed_failed_or_stopped: Some(false),
        is_unclosed_ready_for_review_child: Some(true),
        has_parent_id: Some(false),
        has_live_parent: Some(false),
        has_live_downstream_dependent: Some(false),
        has_live_children: Some(false),
        is_stale_past_grace: None,
        has_pending_human_gate: Some(false),
        is_shared_main_session: Some(false),
        action: OrphanTerminalCleanupAction::Keep,
    },
];

pub fn evaluate_orphan_terminal_cleanup(
    facts: OrphanTerminalCleanupFacts,
) -> Result<OrphanTerminalCleanupAction, String> {
    let row = appsdk_table_engine::find_rule(ORPHAN_TERMINAL_CLEANUP_TABLE, |r| {
        opt_eq(r.is_unclosed_failed_or_stopped, facts.is_unclosed_failed_or_stopped)
            && opt_eq(
                r.is_unclosed_ready_for_review_child,
                facts.is_unclosed_ready_for_review_child,
            )
            && opt_eq(r.has_parent_id, facts.has_parent_id)
            && opt_eq(r.has_live_parent, facts.has_live_parent)
            && opt_eq(
                r.has_live_downstream_dependent,
                facts.has_live_downstream_dependent,
            )
            && opt_eq(r.has_live_children, facts.has_live_children)
            && opt_eq(r.is_stale_past_grace, facts.is_stale_past_grace)
            && opt_eq(r.has_pending_human_gate, facts.has_pending_human_gate)
            && opt_eq(r.is_shared_main_session, facts.is_shared_main_session)
    })
    .map_err(|code| format!("ORPHAN_TERMINAL_CLEANUP_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("ORPHAN_TERMINAL_CLEANUP_TABLE missing rule for {:?}", facts))?;
    Ok(row.action)
}
