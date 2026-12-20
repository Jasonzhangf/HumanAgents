use ha_types::{TaskSnapshot, TaskStage, TaskStatus};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DagBottleneck {
    pub task_id: String,
    pub title: String,
    pub status: TaskStatus,
    pub downstream_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DagFailureBlock {
    pub task_id: String,
    pub title: String,
    pub failed_deps: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DagSummary {
    pub ready_ids: Vec<String>,
    pub active_ids: Vec<String>,
    pub bottlenecks: Vec<DagBottleneck>,
    pub blocked_by_failure: Vec<DagFailureBlock>,
}

/// Static dependency readiness rule shared by the scheduler and manager diagnosis.
/// A submitted result (`ReadyForReview`) does not satisfy an execution dependency; the
/// prerequisite must be formally accepted and closed as `Succeeded` first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyReadiness {
    Waiting,
    Satisfied,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyMilestone {
    Pending,
    Submitted,
    Succeeded,
    Accepted,
    Verified,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyMilestoneFact {
    Pending,
    Submitted,
    Succeeded,
    Accepted,
    Verified,
    Failed,
}

#[derive(Debug, Clone, Copy, Default)]
struct DependencyMilestoneFacts {
    pending: bool,
    submitted: bool,
    succeeded: bool,
    accepted: bool,
    verified: bool,
    failed: bool,
}

impl DependencyMilestoneFacts {
    fn matches(self, fact: DependencyMilestoneFact) -> bool {
        match fact {
            DependencyMilestoneFact::Pending => self.pending,
            DependencyMilestoneFact::Submitted => self.submitted,
            DependencyMilestoneFact::Succeeded => self.succeeded,
            DependencyMilestoneFact::Accepted => self.accepted,
            DependencyMilestoneFact::Verified => self.verified,
            DependencyMilestoneFact::Failed => self.failed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyMilestoneRule {
    pub fact: DependencyMilestoneFact,
    pub op: DependencyMilestone,
}

// @table:decisions object=DependencyMilestone module=dag_sched_op
pub const DEPENDENCY_MILESTONE_TABLE: &[DependencyMilestoneRule] = &[
    DependencyMilestoneRule { fact: DependencyMilestoneFact::Failed, op: DependencyMilestone::Failed },
    DependencyMilestoneRule { fact: DependencyMilestoneFact::Submitted, op: DependencyMilestone::Submitted },
    DependencyMilestoneRule { fact: DependencyMilestoneFact::Verified, op: DependencyMilestone::Verified },
    DependencyMilestoneRule { fact: DependencyMilestoneFact::Accepted, op: DependencyMilestone::Accepted },
    DependencyMilestoneRule { fact: DependencyMilestoneFact::Succeeded, op: DependencyMilestone::Succeeded },
    DependencyMilestoneRule { fact: DependencyMilestoneFact::Pending, op: DependencyMilestone::Pending },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyEdgeRule {
    pub state: ha_types::DependencyRequirement,
    pub fact: DependencyMilestone,
    pub op: DependencyReadiness,
}

// @table:decisions object=TaskDependencyEdge module=dag_sched_op
pub const DEPENDENCY_EDGE_READINESS_TABLE: &[DependencyEdgeRule] = &[
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Submitted, fact: DependencyMilestone::Pending, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Accepted, fact: DependencyMilestone::Pending, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Accepted, fact: DependencyMilestone::Submitted, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Accepted, fact: DependencyMilestone::Succeeded, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Verified, fact: DependencyMilestone::Pending, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Verified, fact: DependencyMilestone::Submitted, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Verified, fact: DependencyMilestone::Succeeded, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Verified, fact: DependencyMilestone::Accepted, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::LegacySuccess, fact: DependencyMilestone::Pending, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::LegacySuccess, fact: DependencyMilestone::Submitted, op: DependencyReadiness::Waiting },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Submitted, fact: DependencyMilestone::Submitted, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Submitted, fact: DependencyMilestone::Succeeded, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Submitted, fact: DependencyMilestone::Accepted, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Submitted, fact: DependencyMilestone::Verified, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Accepted, fact: DependencyMilestone::Accepted, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Accepted, fact: DependencyMilestone::Verified, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Verified, fact: DependencyMilestone::Verified, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::LegacySuccess, fact: DependencyMilestone::Succeeded, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::LegacySuccess, fact: DependencyMilestone::Accepted, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::LegacySuccess, fact: DependencyMilestone::Verified, op: DependencyReadiness::Satisfied },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Submitted, fact: DependencyMilestone::Failed, op: DependencyReadiness::Failed },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Accepted, fact: DependencyMilestone::Failed, op: DependencyReadiness::Failed },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::Verified, fact: DependencyMilestone::Failed, op: DependencyReadiness::Failed },
    DependencyEdgeRule { state: ha_types::DependencyRequirement::LegacySuccess, fact: DependencyMilestone::Failed, op: DependencyReadiness::Failed },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamProducerAvailability {
    ActiveOrPendingExecution,
    ExpectedFutureProducer,
    NoFutureProducer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyWaitReason {
    None,
    AwaitingUpstreamSubmission,
    AwaitingManagerAcceptance,
    AwaitingVerifiedClosure,
    UpstreamFailedOrStopped,
    UpstreamTerminalWithoutProducer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyRecoveryOwnerKind {
    UpstreamManager,
    DownstreamManager,
    TaskOwner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyWaitEdgePlan {
    pub requirement: ha_types::DependencyRequirement,
    pub milestone: DependencyMilestone,
    pub readiness: DependencyReadiness,
    pub wait_reason: DependencyWaitReason,
    pub producer_availability: UpstreamProducerAvailability,
    pub retain_wait_graph_edge: bool,
    pub requires_explicit_failure_recovery: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpstreamProducerAvailabilityRule {
    pub upstream_exists: bool,
    pub upstream_archived: Option<bool>,
    pub upstream_failed_or_stopped: Option<bool>,
    pub upstream_active_or_submitted: Option<bool>,
    pub upstream_succeeded_unclosed: Option<bool>,
    pub has_live_settlement_producer: Option<bool>,
    pub availability: UpstreamProducerAvailability,
}

// @table:decisions object=UpstreamProducerAvailability module=dag_sched_op
pub const UPSTREAM_PRODUCER_AVAILABILITY_TABLE: &[UpstreamProducerAvailabilityRule] = &[
    UpstreamProducerAvailabilityRule {
        upstream_exists: false,
        upstream_archived: None,
        upstream_failed_or_stopped: None,
        upstream_active_or_submitted: None,
        upstream_succeeded_unclosed: None,
        has_live_settlement_producer: None,
        availability: UpstreamProducerAvailability::NoFutureProducer,
    },
    UpstreamProducerAvailabilityRule {
        upstream_exists: true,
        upstream_archived: Some(true),
        upstream_failed_or_stopped: None,
        upstream_active_or_submitted: None,
        upstream_succeeded_unclosed: None,
        has_live_settlement_producer: None,
        availability: UpstreamProducerAvailability::NoFutureProducer,
    },
    UpstreamProducerAvailabilityRule {
        upstream_exists: true,
        upstream_archived: Some(false),
        upstream_failed_or_stopped: Some(true),
        upstream_active_or_submitted: None,
        upstream_succeeded_unclosed: None,
        has_live_settlement_producer: None,
        availability: UpstreamProducerAvailability::NoFutureProducer,
    },
    UpstreamProducerAvailabilityRule {
        upstream_exists: true,
        upstream_archived: Some(false),
        upstream_failed_or_stopped: Some(false),
        upstream_active_or_submitted: Some(true),
        upstream_succeeded_unclosed: None,
        has_live_settlement_producer: None,
        availability: UpstreamProducerAvailability::ActiveOrPendingExecution,
    },
    UpstreamProducerAvailabilityRule {
        upstream_exists: true,
        upstream_archived: Some(false),
        upstream_failed_or_stopped: Some(false),
        upstream_active_or_submitted: Some(false),
        upstream_succeeded_unclosed: Some(true),
        has_live_settlement_producer: None,
        availability: UpstreamProducerAvailability::ExpectedFutureProducer,
    },
    UpstreamProducerAvailabilityRule {
        upstream_exists: true,
        upstream_archived: Some(false),
        upstream_failed_or_stopped: Some(false),
        upstream_active_or_submitted: Some(false),
        upstream_succeeded_unclosed: Some(false),
        has_live_settlement_producer: Some(true),
        availability: UpstreamProducerAvailability::ExpectedFutureProducer,
    },
    UpstreamProducerAvailabilityRule {
        upstream_exists: true,
        upstream_archived: Some(false),
        upstream_failed_or_stopped: Some(false),
        upstream_active_or_submitted: Some(false),
        upstream_succeeded_unclosed: Some(false),
        has_live_settlement_producer: Some(false),
        availability: UpstreamProducerAvailability::NoFutureProducer,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyWaitEdgeRule {
    pub requirement: Option<ha_types::DependencyRequirement>,
    pub base_readiness: DependencyReadiness,
    pub producer_availability: Option<UpstreamProducerAvailability>,
    pub readiness: DependencyReadiness,
    pub wait_reason: DependencyWaitReason,
    pub retain_wait_graph_edge: bool,
    pub requires_explicit_failure_recovery: bool,
}

// @table:decisions object=DependencyWaitEdge module=dag_sched_op
pub const DEPENDENCY_WAIT_EDGE_TABLE: &[DependencyWaitEdgeRule] = &[
    DependencyWaitEdgeRule {
        requirement: None,
        base_readiness: DependencyReadiness::Satisfied,
        producer_availability: None,
        readiness: DependencyReadiness::Satisfied,
        wait_reason: DependencyWaitReason::None,
        retain_wait_graph_edge: false,
        requires_explicit_failure_recovery: false,
    },
    DependencyWaitEdgeRule {
        requirement: None,
        base_readiness: DependencyReadiness::Failed,
        producer_availability: None,
        readiness: DependencyReadiness::Failed,
        wait_reason: DependencyWaitReason::UpstreamFailedOrStopped,
        retain_wait_graph_edge: false,
        requires_explicit_failure_recovery: true,
    },
    DependencyWaitEdgeRule {
        requirement: Some(ha_types::DependencyRequirement::Submitted),
        base_readiness: DependencyReadiness::Waiting,
        producer_availability: Some(UpstreamProducerAvailability::ActiveOrPendingExecution),
        readiness: DependencyReadiness::Waiting,
        wait_reason: DependencyWaitReason::AwaitingUpstreamSubmission,
        retain_wait_graph_edge: true,
        requires_explicit_failure_recovery: false,
    },
    DependencyWaitEdgeRule {
        requirement: Some(ha_types::DependencyRequirement::Submitted),
        base_readiness: DependencyReadiness::Waiting,
        producer_availability: Some(UpstreamProducerAvailability::ExpectedFutureProducer),
        readiness: DependencyReadiness::Waiting,
        wait_reason: DependencyWaitReason::AwaitingUpstreamSubmission,
        retain_wait_graph_edge: true,
        requires_explicit_failure_recovery: false,
    },
    DependencyWaitEdgeRule {
        requirement: Some(ha_types::DependencyRequirement::LegacySuccess),
        base_readiness: DependencyReadiness::Waiting,
        producer_availability: Some(UpstreamProducerAvailability::ActiveOrPendingExecution),
        readiness: DependencyReadiness::Waiting,
        wait_reason: DependencyWaitReason::AwaitingManagerAcceptance,
        retain_wait_graph_edge: true,
        requires_explicit_failure_recovery: false,
    },
    DependencyWaitEdgeRule {
        requirement: Some(ha_types::DependencyRequirement::LegacySuccess),
        base_readiness: DependencyReadiness::Waiting,
        producer_availability: Some(UpstreamProducerAvailability::ExpectedFutureProducer),
        readiness: DependencyReadiness::Waiting,
        wait_reason: DependencyWaitReason::AwaitingManagerAcceptance,
        retain_wait_graph_edge: true,
        requires_explicit_failure_recovery: false,
    },
    DependencyWaitEdgeRule {
        requirement: Some(ha_types::DependencyRequirement::Accepted),
        base_readiness: DependencyReadiness::Waiting,
        producer_availability: Some(UpstreamProducerAvailability::ActiveOrPendingExecution),
        readiness: DependencyReadiness::Waiting,
        wait_reason: DependencyWaitReason::AwaitingManagerAcceptance,
        retain_wait_graph_edge: true,
        requires_explicit_failure_recovery: false,
    },
    DependencyWaitEdgeRule {
        requirement: Some(ha_types::DependencyRequirement::Accepted),
        base_readiness: DependencyReadiness::Waiting,
        producer_availability: Some(UpstreamProducerAvailability::ExpectedFutureProducer),
        readiness: DependencyReadiness::Waiting,
        wait_reason: DependencyWaitReason::AwaitingManagerAcceptance,
        retain_wait_graph_edge: true,
        requires_explicit_failure_recovery: false,
    },
    DependencyWaitEdgeRule {
        requirement: Some(ha_types::DependencyRequirement::Verified),
        base_readiness: DependencyReadiness::Waiting,
        producer_availability: Some(UpstreamProducerAvailability::ActiveOrPendingExecution),
        readiness: DependencyReadiness::Waiting,
        wait_reason: DependencyWaitReason::AwaitingVerifiedClosure,
        retain_wait_graph_edge: true,
        requires_explicit_failure_recovery: false,
    },
    DependencyWaitEdgeRule {
        requirement: Some(ha_types::DependencyRequirement::Verified),
        base_readiness: DependencyReadiness::Waiting,
        producer_availability: Some(UpstreamProducerAvailability::ExpectedFutureProducer),
        readiness: DependencyReadiness::Waiting,
        wait_reason: DependencyWaitReason::AwaitingVerifiedClosure,
        retain_wait_graph_edge: true,
        requires_explicit_failure_recovery: false,
    },
    DependencyWaitEdgeRule {
        requirement: None,
        base_readiness: DependencyReadiness::Waiting,
        producer_availability: Some(UpstreamProducerAvailability::NoFutureProducer),
        readiness: DependencyReadiness::Failed,
        wait_reason: DependencyWaitReason::UpstreamTerminalWithoutProducer,
        retain_wait_graph_edge: false,
        requires_explicit_failure_recovery: true,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyRecoveryOwnerRule {
    pub has_upstream_manager: bool,
    pub has_downstream_manager: Option<bool>,
    pub owner_kind: DependencyRecoveryOwnerKind,
}

// @table:decisions object=DependencyRecoveryOwner module=dag_sched_op
pub const DEPENDENCY_RECOVERY_OWNER_TABLE: &[DependencyRecoveryOwnerRule] = &[
    DependencyRecoveryOwnerRule {
        has_upstream_manager: true,
        has_downstream_manager: None,
        owner_kind: DependencyRecoveryOwnerKind::UpstreamManager,
    },
    DependencyRecoveryOwnerRule {
        has_upstream_manager: false,
        has_downstream_manager: Some(true),
        owner_kind: DependencyRecoveryOwnerKind::DownstreamManager,
    },
    DependencyRecoveryOwnerRule {
        has_upstream_manager: false,
        has_downstream_manager: Some(false),
        owner_kind: DependencyRecoveryOwnerKind::TaskOwner,
    },
];

fn opt_eq<T: Copy + Eq>(rule: Option<T>, actual: T) -> bool {
    rule.is_none_or(|expected| expected == actual)
}

fn classify_dependency_milestone(prerequisite: &TaskSnapshot) -> Result<DependencyMilestone, String> {
    let succeeded = prerequisite.status == TaskStatus::Succeeded;
    let failed = matches!(prerequisite.status, TaskStatus::Failed | TaskStatus::Stopped);
    let submitted = prerequisite.status == TaskStatus::ReadyForReview;
    let verified = succeeded
        && prerequisite.stage == Some(TaskStage::Closed)
        && prerequisite.delivery_outcome == Some(ha_types::DeliveryOutcome::VerifiedDelivered);
    let accepted = succeeded
        && prerequisite.accepted_delivery_event_id.is_some()
        && prerequisite.accepted_delivery_version.is_some();
    let milestone_facts = DependencyMilestoneFacts {
        pending: !failed && !submitted && !succeeded,
        submitted,
        succeeded,
        accepted,
        verified,
        failed,
    };
    let refs: Vec<&DependencyMilestoneRule> = DEPENDENCY_MILESTONE_TABLE.iter().collect();
    let mut matched = appsdk_table_engine::decide(
        &refs,
        appsdk_table_engine::Mode::Ordered,
        |rule| milestone_facts.matches(rule.fact),
        |rule| Ok(rule.op),
    )
    .map_err(|code| format!("DEPENDENCY_MILESTONE_TABLE error: {code}"))?;
    matched
        .pop()
        .ok_or_else(|| "DEPENDENCY_MILESTONE_TABLE has no matching rule".to_string())
}

/// Evaluates base dependency readiness via `DEPENDENCY_MILESTONE_TABLE` and
/// `DEPENDENCY_EDGE_READINESS_TABLE` through `appsdk_table_engine`.
pub fn try_dependency_edge_readiness(
    prerequisite: &TaskSnapshot,
    requirement: ha_types::DependencyRequirement,
) -> Result<(DependencyMilestone, DependencyReadiness), String> {
    let milestone = classify_dependency_milestone(prerequisite)?;
    let rule = appsdk_table_engine::find_rule(DEPENDENCY_EDGE_READINESS_TABLE, |rule| {
        rule.state == requirement && rule.fact == milestone
    })
    .map_err(|code| format!("DEPENDENCY_EDGE_READINESS_TABLE rule conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "DEPENDENCY_EDGE_READINESS_TABLE missing rule for ({requirement:?}, {milestone:?})"
        )
    })?;
    Ok((milestone, rule.op))
}

/// Applies one edge's declared completion requirement to the upstream Journal projection.
pub fn dependency_edge_readiness(
    prerequisite: &TaskSnapshot,
    requirement: ha_types::DependencyRequirement,
) -> DependencyReadiness {
    try_dependency_edge_readiness(prerequisite, requirement)
        .expect("dependency readiness table must define every requirement and milestone uniquely")
        .1
}

/// Single authoritative evaluation of a dependency edge shared by the Wait-For Graph,
/// queue scheduler, DAG summary, and manager scope diagnosis.
pub fn evaluate_dependency_wait_edge_with_tables(
    prerequisite: Option<&TaskSnapshot>,
    requirement: ha_types::DependencyRequirement,
    existing: &HashMap<String, TaskSnapshot>,
    producer_rules: &[UpstreamProducerAvailabilityRule],
    edge_rules: &[DependencyWaitEdgeRule],
) -> Result<DependencyWaitEdgePlan, String> {
    let (milestone, base_readiness, exists, archived, failed_or_stopped, active_or_submitted, succeeded_unclosed, has_live_settlement_producer) =
        match prerequisite {
            None => (
                DependencyMilestone::Failed,
                DependencyReadiness::Failed,
                false,
                false,
                true,
                false,
                false,
                false,
            ),
            Some(dep) => {
                let (milestone, base_readiness) = try_dependency_edge_readiness(dep, requirement)?;
                let failed_or_stopped =
                    matches!(dep.status, TaskStatus::Failed | TaskStatus::Stopped);
                let active_or_submitted = !dep.status.is_terminal();
                let succeeded_unclosed =
                    dep.status == TaskStatus::Succeeded && dep.stage != Some(TaskStage::Closed);
                let has_live_settlement_producer = !dep.archived
                    && existing.values().any(|child| {
                        !child.archived
                            && child.stage != Some(TaskStage::Closed)
                            && !child.status.is_terminal()
                            && child.parent_task_id.as_deref() == Some(dep.task_id.as_str())
                            && matches!(
                                child.subagent_role,
                                Some(ha_types::SubagentRole::Reviewer | ha_types::SubagentRole::Auditor)
                            )
                    });
                (
                    milestone,
                    base_readiness,
                    true,
                    dep.archived,
                    failed_or_stopped,
                    active_or_submitted,
                    succeeded_unclosed,
                    has_live_settlement_producer,
                )
            }
        };

    let producer_row = appsdk_table_engine::find_rule(producer_rules, |r| {
        r.upstream_exists == exists
            && opt_eq(r.upstream_archived, archived)
            && opt_eq(r.upstream_failed_or_stopped, failed_or_stopped)
            && opt_eq(r.upstream_active_or_submitted, active_or_submitted)
            && opt_eq(r.upstream_succeeded_unclosed, succeeded_unclosed)
            && opt_eq(r.has_live_settlement_producer, has_live_settlement_producer)
    })
    .map_err(|code| format!("UPSTREAM_PRODUCER_AVAILABILITY_TABLE rule conflict: {code}"))?
    .ok_or_else(|| {
        "UPSTREAM_PRODUCER_AVAILABILITY_TABLE has no matching rule (TABLE_NO_MATCH)".to_string()
    })?;

    let edge_row = appsdk_table_engine::find_rule(edge_rules, |r| {
        opt_eq(r.requirement, requirement)
            && r.base_readiness == base_readiness
            && opt_eq(r.producer_availability, producer_row.availability)
    })
    .map_err(|code| format!("DEPENDENCY_WAIT_EDGE_TABLE rule conflict: {code}"))?
    .ok_or_else(|| "DEPENDENCY_WAIT_EDGE_TABLE has no matching rule (TABLE_NO_MATCH)".to_string())?;

    Ok(DependencyWaitEdgePlan {
        requirement,
        milestone,
        readiness: edge_row.readiness,
        wait_reason: edge_row.wait_reason,
        producer_availability: producer_row.availability,
        retain_wait_graph_edge: edge_row.retain_wait_graph_edge,
        requires_explicit_failure_recovery: edge_row.requires_explicit_failure_recovery,
    })
}

pub fn evaluate_dependency_wait_edge_in_scope(
    prerequisite: Option<&TaskSnapshot>,
    requirement: ha_types::DependencyRequirement,
    existing: &HashMap<String, TaskSnapshot>,
) -> Result<DependencyWaitEdgePlan, String> {
    evaluate_dependency_wait_edge_with_tables(
        prerequisite,
        requirement,
        existing,
        UPSTREAM_PRODUCER_AVAILABILITY_TABLE,
        DEPENDENCY_WAIT_EDGE_TABLE,
    )
}

pub fn resolve_dependency_recovery_owner(
    upstream: Option<&TaskSnapshot>,
    downstream: &TaskSnapshot,
) -> Result<(DependencyRecoveryOwnerKind, String), String> {
    let upstream_mgr = upstream
        .and_then(|u| u.manager_id.as_deref().or(u.creator_id.as_deref()))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let downstream_mgr = downstream
        .manager_id
        .as_deref()
        .or(downstream.creator_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let row = appsdk_table_engine::find_rule(DEPENDENCY_RECOVERY_OWNER_TABLE, |r| {
        r.has_upstream_manager == upstream_mgr.is_some()
            && opt_eq(r.has_downstream_manager, downstream_mgr.is_some())
    })
    .map_err(|code| format!("DEPENDENCY_RECOVERY_OWNER_TABLE rule conflict: {code}"))?
    .ok_or_else(|| "DEPENDENCY_RECOVERY_OWNER_TABLE has no matching rule".to_string())?;
    let owner_key = match row.owner_kind {
        DependencyRecoveryOwnerKind::UpstreamManager => upstream_mgr.unwrap().to_string(),
        DependencyRecoveryOwnerKind::DownstreamManager => downstream_mgr.unwrap().to_string(),
        DependencyRecoveryOwnerKind::TaskOwner => downstream
            .current_owner
            .clone()
            .or_else(|| downstream.agent_key.clone())
            .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string()),
    };
    Ok((row.owner_kind, owner_key))
}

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
    RejectTerminal,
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
        action: SwarmStopAdmissionAction::RejectTerminal,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitGraphEdgeKind {
    ExplicitDependency(DependencyWaitReason),
    ParentAwaitsChild,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveWaitGraphEdge<'a> {
    pub waiter: &'a str,
    pub target: &'a str,
    pub kind: WaitGraphEdgeKind,
}

/// Collects active Wait-For Graph edges using `DEPENDENCY_WAIT_EDGE_TABLE` so wait-graph edge
/// retention and queue scheduling share the exact same satisfaction/waiting semantics.
/// In particular, `Succeeded` without `Accepted`/`Verified` is NEVER dropped prematurely by
/// `status.is_terminal()`.
pub fn collect_active_wait_graph_edges<'a>(
    existing: &'a HashMap<String, TaskSnapshot>,
) -> Result<Vec<ActiveWaitGraphEdge<'a>>, String> {
    let mut edges = Vec::new();
    for (id, snap) in existing {
        if snap.archived || snap.stage == Some(TaskStage::Closed) {
            continue;
        }
        if !snap.status.is_terminal() {
            for dep in &snap.depends_on {
                if let Some(dep_snap) = existing.get(dep) {
                    let req = snap
                        .dependency_requirements
                        .get(dep)
                        .copied()
                        .unwrap_or_default();
                    let plan = evaluate_dependency_wait_edge_in_scope(Some(dep_snap), req, existing)?;
                    if plan.retain_wait_graph_edge {
                        edges.push(ActiveWaitGraphEdge {
                            waiter: id.as_str(),
                            target: dep.as_str(),
                            kind: WaitGraphEdgeKind::ExplicitDependency(plan.wait_reason),
                        });
                    }
                }
            }
        }
        // An unclosed child that is still executing/submitted OR accepted-but-unverified
        // holds a reverse acceptance wait edge from its open parent (`Parent -> Child`).
        let child_holds_parent_wait = !snap.status.is_terminal()
            || (snap.status == TaskStatus::Succeeded
                && snap.delivery_outcome != Some(ha_types::DeliveryOutcome::VerifiedDelivered));
        if child_holds_parent_wait {
            if let Some(pid) = snap
                .parent_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(parent_snap) = existing.get(pid) {
                    if !parent_snap.archived && parent_snap.stage != Some(TaskStage::Closed) {
                        edges.push(ActiveWaitGraphEdge {
                            waiter: pid,
                            target: id.as_str(),
                            kind: WaitGraphEdgeKind::ParentAwaitsChild,
                        });
                    }
                }
            }
        }
    }
    Ok(edges)
}

/// Unified pre-creation Wait-For Graph admission check (Contract 4 / Direction A Responsibility 7):
/// Uses `collect_active_wait_graph_edges` (`DEPENDENCY_WAIT_EDGE_TABLE`) so wait-graph edge
/// retention matches scheduler dependency readiness identically.
pub fn validate_task_wait_graph_admission(
    new_task_id: &str,
    parent_task_id: Option<&str>,
    depends_on: &[String],
    existing: &HashMap<String, TaskSnapshot>,
) -> Result<(), String> {
    let tid = new_task_id.trim();
    for dep in depends_on {
        if !tid.is_empty() && dep == tid {
            return Err(format!(
                "等待图死锁拒绝：任务 {tid} 不能依赖自身（self-dependency cycle）"
            ));
        }
        if !existing.contains_key(dep) {
            return Err(format!("DAG 依赖目标不存在：{dep}"));
        }
    }
    if let Some(pid) = parent_task_id.map(str::trim).filter(|s| !s.is_empty()) {
        if !tid.is_empty() && pid == tid {
            return Err(format!(
                "等待图死锁拒绝：任务 {tid} 的 parentTaskId 不能指向自身"
            ));
        }
    }
    if depends_on.is_empty() && parent_task_id.is_none() {
        return Ok(());
    }

    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    for edge in collect_active_wait_graph_edges(existing)? {
        adj.entry(edge.waiter).or_default().push(edge.target);
    }

    let candidate_id = if tid.is_empty() { "__candidate_new_task__" } else { tid };
    for dep in depends_on {
        adj.entry(candidate_id).or_default().push(dep.as_str());
    }
    if let Some(pid) = parent_task_id.map(str::trim).filter(|s| !s.is_empty()) {
        if existing
            .get(pid)
            .map(|p| !p.archived && p.stage != Some(TaskStage::Closed))
            .unwrap_or(true)
        {
            adj.entry(pid).or_default().push(candidate_id);
        }
    }

    // Verify `candidate_id` does not participate in any directed Wait-For cycle.
    let outgoing = adj.get(candidate_id).cloned().unwrap_or_default();
    for start in outgoing {
        if start == candidate_id {
            return Err(format!(
                "等待图环路拒绝：新建任务 {candidate_id} 与 {start} 形成直接相互等待"
            ));
        }
        let mut stack: Vec<(&str, Vec<&str>)> =
            vec![(start, vec![candidate_id, start])];
        let mut visited: HashSet<&str> = HashSet::new();
        while let Some((cur, path)) = stack.pop() {
            if !visited.insert(cur) {
                continue;
            }
            if let Some(nexts) = adj.get(cur) {
                for &nxt in nexts {
                    if nxt == candidate_id {
                        let mut cycle = path;
                        cycle.push(candidate_id);
                        return Err(format!(
                            "等待图环路拒绝：检测到父子验收/依赖/排队顺序相互等待死锁环（{}）",
                            cycle.join(" -> ")
                        ));
                    }
                    if !visited.contains(nxt) {
                        let mut next_path = path.clone();
                        next_path.push(nxt);
                        stack.push((nxt, next_path));
                    }
                }
            }
        }
    }

    Ok(())
}

/// Dispatch dependency admission check: both satisfied (`Satisfied`) and live/queued
/// (`Waiting`) upstreams are allowed so agents can stage downstream follow-ups/verifications
/// mid-flight (the scheduler keeps them `Queued` until `drain_queue()` confirms readiness).
/// Dead, missing, archived, failed, or stopped (`Failed`) upstreams remain rejected fail-closed.
pub fn validate_dependency_edges_for_dispatch(
    depends_on: &[String],
    dependency_requirements: &std::collections::BTreeMap<String, ha_types::DependencyRequirement>,
    existing: &HashMap<String, TaskSnapshot>,
) -> Result<(), String> {
    for dep_id in depends_on {
        let req = dependency_requirements
            .get(dep_id)
            .copied()
            .unwrap_or_default();
        let dep_opt = existing.get(dep_id);
        let plan = evaluate_dependency_wait_edge_in_scope(dep_opt, req, existing)?;
        let status_desc = dep_opt
            .map(|d| format!("{:?} / stage={:?} / archived={}", d.status, d.stage, d.archived))
            .unwrap_or_else(|| "missing".to_string());
        match evaluate_dispatch_dependency_admission(plan.readiness)? {
            DispatchDependencyAdmissionAction::Allow => {}
            DispatchDependencyAdmissionAction::RejectDead => {
                return Err(format!(
                    "死上游依赖拒绝：前置任务 `{dep_id}` 已处于不可恢复/已终止状态（{status_desc}），拒绝创建注定卡死的下游任务；请先恢复或重派前置任务后再挂接依赖。"
                ));
            }
        }
    }
    Ok(())
}

/// Pure helper computing the updated deduplicated `dependsOn` list and `dependencyRequirements`
/// map for `swarm.rewire`, validating Wait-For acyclicity and rejecting dead upstreams.
#[allow(clippy::too_many_arguments)]
pub fn plan_swarm_rewire_depends_on(
    current_deps: &[String],
    current_reqs: &std::collections::BTreeMap<String, ha_types::DependencyRequirement>,
    replace_deps: Option<&[String]>,
    add_deps: &[String],
    remove_deps: &[String],
    req_updates: Option<&std::collections::BTreeMap<String, ha_types::DependencyRequirement>>,
    target_task_id: &str,
    tasks: &HashMap<String, TaskSnapshot>,
) -> Result<(Vec<String>, std::collections::BTreeMap<String, ha_types::DependencyRequirement>), String> {
    let mut next_deps: Vec<String> = Vec::new();
    let seed = replace_deps.unwrap_or(current_deps);
    for raw in seed {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !next_deps.iter().any(|x| x == trimmed) {
            next_deps.push(trimmed.to_string());
        }
    }
    for raw in add_deps {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !next_deps.iter().any(|x| x == trimmed) {
            next_deps.push(trimmed.to_string());
        }
    }
    if !remove_deps.is_empty() {
        let rm_set: HashSet<&str> = remove_deps.iter().map(|s| s.trim()).collect();
        next_deps.retain(|d| !rm_set.contains(d.as_str()));
    }

    let mut next_reqs = current_reqs.clone();
    if let Some(updates) = req_updates {
        for (dep_id, req) in updates {
            let trimmed = dep_id.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !next_deps.iter().any(|x| x == trimmed) {
                next_deps.push(trimmed.to_string());
            }
            next_reqs.insert(trimmed.to_string(), *req);
        }
    }
    next_reqs.retain(|k, _| next_deps.iter().any(|d| d == k));

    let parent_id = tasks
        .get(target_task_id)
        .and_then(|t| t.parent_task_id.as_deref());
    validate_task_wait_graph_admission(target_task_id, parent_id, &next_deps, tasks)?;
    validate_dependency_edges_for_dispatch(&next_deps, &next_reqs, tasks)?;
    Ok((next_deps, next_reqs))
}

/// Computes direct + transitive downstream dependent count for `task_id` (bottleneck priority weight).
pub fn bottleneck_score(task_id: &str, tasks: &HashMap<String, TaskSnapshot>) -> usize {
    let mut rev: HashMap<&str, Vec<&str>> = HashMap::new();
    for (id, snap) in tasks {
        if matches!(snap.status, TaskStatus::Succeeded) {
            continue;
        }
        for dep in &snap.depends_on {
            rev.entry(dep.as_str()).or_default().push(id.as_str());
        }
    }
    let mut visited = HashSet::new();
    let mut q = VecDeque::new();
    if let Some(kids) = rev.get(task_id) {
        for k in kids {
            q.push_back(*k);
        }
    }
    while let Some(cur) = q.pop_front() {
        if !visited.insert(cur) {
            continue;
        }
        if let Some(kids) = rev.get(cur) {
            for k in kids {
                q.push_back(*k);
            }
        }
    }
    visited.len()
}

/// Computes a lightweight DAG summary: ready tasks, active tasks, bottleneck rankings,
/// and upstream dependency failures.
pub fn summarize_dag_state(tasks: &HashMap<String, TaskSnapshot>, active_ids: &HashSet<String>) -> DagSummary {
    let mut ready_ids = Vec::new();
    let mut bottlenecks = Vec::new();
    let mut blocked_by_failure = Vec::new();

    for (tid, snap) in tasks {
        if matches!(snap.status, TaskStatus::Succeeded) {
            continue;
        }
        let down = bottleneck_score(tid, tasks);
        if down > 0 {
            bottlenecks.push(DagBottleneck {
                task_id: tid.clone(),
                title: snap.title.clone(),
                status: snap.status,
                downstream_count: down,
            });
        }
        if matches!(snap.status, TaskStatus::Queued | TaskStatus::Created) {
            let failed_deps: Vec<String> = snap
                .depends_on
                .iter()
                .filter(|d| {
                    let req = snap.dependency_requirements.get(*d).copied().unwrap_or_default();
                    evaluate_dependency_wait_edge_in_scope(tasks.get(*d), req, tasks)
                        .map(|plan| plan.readiness == DependencyReadiness::Failed)
                        .unwrap_or(true)
                })
                .cloned()
                .collect();
            if !failed_deps.is_empty() {
                blocked_by_failure.push(DagFailureBlock {
                    task_id: tid.clone(),
                    title: snap.title.clone(),
                    failed_deps,
                });
                continue;
            }
            let deps_ok = snap.depends_on.iter().all(|d| {
                let req = snap.dependency_requirements.get(d).copied().unwrap_or_default();
                evaluate_dependency_wait_edge_in_scope(tasks.get(d), req, tasks)
                    .map(|plan| plan.readiness == DependencyReadiness::Satisfied)
                    .unwrap_or(false)
            });
            if deps_ok {
                ready_ids.push(tid.clone());
            }
        }
    }

    bottlenecks.sort_by(|a, b| {
        let a_active = matches!(a.status, TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created);
        let b_active = matches!(b.status, TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created);
        b.downstream_count
            .cmp(&a.downstream_count)
            .then(b_active.cmp(&a_active))
            .then(a.task_id.cmp(&b.task_id))
    });
    ready_ids.sort_by(|a, b| bottleneck_score(b, tasks).cmp(&bottleneck_score(a, tasks)).then(a.cmp(b)));

    DagSummary {
        ready_ids,
        active_ids: active_ids.iter().cloned().collect(),
        bottlenecks,
        blocked_by_failure,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeStateCounts {
    pub total: usize,
    pub running: usize,
    pub queued: usize,
    pub ready_for_review: usize,
    pub waiting: usize,
    pub blocked: usize,
    pub stopped: usize,
    pub failed: usize,
    pub succeeded: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeTaskAnomaly {
    pub task_id: String,
    pub title: String,
    pub status: TaskStatus,
    pub kind: String,
    pub reason: String,
    pub recommended_action: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrioritizedRunnableTask {
    pub task_id: String,
    pub title: String,
    pub status: TaskStatus,
    pub bottleneck_score: usize,
    pub write_scope: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerScopeDiagnosis {
    /// Step 1: Current state positioning across all non-archived tasks in scope.
    pub state_counts: ScopeStateCounts,
    pub live_active_ids: Vec<String>,
    pub available_slots: usize,
    /// Step 2: Actionable task state anomalies requiring manager repair.
    pub anomalies: Vec<ScopeTaskAnomaly>,
    /// Step 3: Priority-ordered runnable/resumable tasks (bottleneck-first, FIFO tie-break).
    pub prioritized_runnable: Vec<PrioritizedRunnableTask>,
    /// Step 4: Priority-ordered runnable batch capped by `available_slots`.
    pub concurrent_batch_ids: Vec<String>,
}

/// Deterministic 4-step Manager Startup & Recovery Diagnosis operator:
/// 1. Locate current state across all tasks in scope.
/// 2. Detect actionable state anomalies with explicit repair actions.
/// 3. Rank runnable/resumable tasks by DAG bottleneck score and FIFO order.
/// 4. Select runnable tasks up to `available_slots`; path suggestions do not imply dependencies.
pub fn diagnose_manager_scope(
    tasks: &HashMap<String, TaskSnapshot>,
    active_ids: &HashSet<String>,
    queued_ids: &HashSet<String>,
    available_slots: usize,
) -> ManagerScopeDiagnosis {
    let mut state_counts = ScopeStateCounts::default();
    let mut anomalies = Vec::new();
    let mut runnable_candidates: Vec<(usize, String, TaskSnapshot)> = Vec::new();
    let mut live_active_ids = Vec::new();

    for snap in tasks.values() {
        if snap.archived {
            continue;
        }
        state_counts.total += 1;
        let is_active = active_ids.contains(&snap.task_id);
        let is_queued = queued_ids.contains(&snap.task_id);
        let is_closed = snap.stage == Some(TaskStage::Closed);
        if is_active {
            live_active_ids.push(snap.task_id.clone());
        }
        match snap.status {
            TaskStatus::Running => state_counts.running += 1,
            TaskStatus::Queued | TaskStatus::Created => state_counts.queued += 1,
            TaskStatus::ReadyForReview => state_counts.ready_for_review += 1,
            TaskStatus::Waiting => state_counts.waiting += 1,
            TaskStatus::Blocked => state_counts.blocked += 1,
            TaskStatus::Stopped => state_counts.stopped += 1,
            TaskStatus::Failed => state_counts.failed += 1,
            TaskStatus::Succeeded => state_counts.succeeded += 1,
        }
        if is_closed {
            continue;
        }

        // Step 2: Detect actionable state anomalies
        if matches!(snap.status, TaskStatus::Running | TaskStatus::Queued) && !is_active && !is_queued {
            anomalies.push(ScopeTaskAnomaly {
                task_id: snap.task_id.clone(),
                title: snap.title.clone(),
                status: snap.status,
                kind: "stale_running_not_in_pool".into(),
                reason: "持久化状态为运行/排队中，但当前不在活跃执行池或队列中".into(),
                recommended_action: format!(
                    "核查进度后调用 task.resume(taskId=\"{}\") 恢复执行或 task.close(taskId=\"{}\") 收口",
                    snap.task_id, snap.task_id
                ),
            });
        } else if snap.status == TaskStatus::ReadyForReview {
            if let Some(pid) = snap.parent_task_id.as_deref() {
                let parent_terminal = tasks
                    .get(pid)
                    .map(|p| {
                        p.archived
                            || p.stage == Some(TaskStage::Closed)
                            || p.status.is_terminal()
                    })
                    .unwrap_or(true);
                if parent_terminal {
                    anomalies.push(ScopeTaskAnomaly {
                        task_id: snap.task_id.clone(),
                        title: snap.title.clone(),
                        status: snap.status,
                        kind: "orphan_ready_for_review".into(),
                        reason: format!("父任务 {pid} 已终结或不存在，子任务残留待验收"),
                        recommended_action: format!(
                            "调用 task.close(taskId=\"{}\", outcome=\"succeeded\", summary=\"父任务已终结，清理残留待验收子任务\")",
                            snap.task_id
                        ),
                    });
                }
            } else if !is_active && !is_queued {
                anomalies.push(ScopeTaskAnomaly {
                    task_id: snap.task_id.clone(),
                    title: snap.title.clone(),
                    status: snap.status,
                    kind: "unreviewed_top_level_ready_for_review".into(),
                    reason: "顶层任务处于待验收状态且无活跃收口轮次".into(),
                    recommended_action: format!(
                        "验收回执后调用 task.close(taskId=\"{}\", outcome=\"succeeded\") 或 ask.user(question, options)",
                        snap.task_id
                    ),
                });
            }
        } else if snap.status == TaskStatus::Stopped && !is_active && !is_queued {
            anomalies.push(ScopeTaskAnomaly {
                task_id: snap.task_id.clone(),
                title: snap.title.clone(),
                status: snap.status,
                kind: "stopped_unclosed_task".into(),
                reason: "任务中断停止但尚未关闭，可能因重启或中断遗留".into(),
                recommended_action: format!(
                    "确认是否需要继续：调用 task.resume(taskId=\"{}\") 恢复或 task.close(taskId=\"{}\", outcome=\"stopped\") 关闭",
                    snap.task_id, snap.task_id
                ),
            });
        }

        // Upstream failure / dead-producer block check for queued/created/stopped tasks
        let failed_dep_plans: Vec<(String, DependencyWaitReason, String)> = snap
            .depends_on
            .iter()
            .filter_map(|d| {
                let req = snap.dependency_requirements.get(d).copied().unwrap_or_default();
                let dep_opt = tasks.get(d);
                let plan = evaluate_dependency_wait_edge_in_scope(dep_opt, req, tasks).ok()?;
                if plan.readiness == DependencyReadiness::Failed {
                    let owner = resolve_dependency_recovery_owner(dep_opt, snap)
                        .map(|(_, k)| k)
                        .unwrap_or_else(|_| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                    Some((d.clone(), plan.wait_reason, owner))
                } else {
                    None
                }
            })
            .collect();
        if !failed_dep_plans.is_empty()
            && matches!(snap.status, TaskStatus::Created | TaskStatus::Queued | TaskStatus::Stopped)
        {
            let failed_deps: Vec<String> = failed_dep_plans.iter().map(|(id, _, _)| id.clone()).collect();
            let has_dead_producer = failed_dep_plans
                .iter()
                .any(|(_, reason, _)| *reason == DependencyWaitReason::UpstreamTerminalWithoutProducer);
            let recovery_owners: Vec<String> = failed_dep_plans
                .iter()
                .map(|(_, _, owner)| owner.clone())
                .collect();
            anomalies.push(ScopeTaskAnomaly {
                task_id: snap.task_id.clone(),
                title: snap.title.clone(),
                status: snap.status,
                kind: if has_dead_producer {
                    "blocked_by_unrecoverable_upstream".into()
                } else {
                    "blocked_by_failed_upstream".into()
                },
                reason: if has_dead_producer {
                    format!(
                        "前置依赖已终结且无后续事实生产者（{}），恢复责任人：{}",
                        failed_deps.join(", "),
                        recovery_owners.join(", ")
                    )
                } else {
                    format!("前置依赖任务异常/失败：{}", failed_deps.join(", "))
                },
                recommended_action: format!(
                    "由责任人（{}）重开/补齐前置任务 {}，或关闭受阻下游 task.close(taskId=\"{}\")",
                    recovery_owners.join(", "),
                    failed_deps.join(", "),
                    snap.task_id
                ),
            });
            continue;
        }

        // Step 3: Collect runnable/resumable tasks with satisfied dependencies
        let is_runnable_status = matches!(
            snap.status,
            TaskStatus::Created | TaskStatus::Queued | TaskStatus::Stopped
        ) || (snap.status == TaskStatus::Running && !is_active && !is_queued);
        if is_runnable_status && !is_active {
            let deps_ok = snap.depends_on.iter().all(|d| {
                let req = snap.dependency_requirements.get(d).copied().unwrap_or_default();
                evaluate_dependency_wait_edge_in_scope(tasks.get(d), req, tasks)
                    .map(|plan| plan.readiness == DependencyReadiness::Satisfied)
                    .unwrap_or(false)
            });
            if deps_ok {
                let score = bottleneck_score(&snap.task_id, tasks);
                runnable_candidates.push((score, snap.created_at.clone(), snap.clone()));
            }
        }
    }

    live_active_ids.sort();
    anomalies.sort_by(|a, b| a.kind.cmp(&b.kind).then(a.task_id.cmp(&b.task_id)));
    runnable_candidates.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(a.1.cmp(&b.1))
            .then(a.2.task_id.cmp(&b.2.task_id))
    });

    let prioritized_runnable: Vec<PrioritizedRunnableTask> = runnable_candidates
        .iter()
        .map(|(score, _, s)| PrioritizedRunnableTask {
            task_id: s.task_id.clone(),
            title: s.title.clone(),
            status: s.status,
            bottleneck_score: *score,
            write_scope: s.write_scope.clone(),
        })
        .collect();

    // Step 4: Priority-ordered runnable tasks up to available capacity. Actual handoff order
    // comes from `depends_on`; writeScope remains a responsibility suggestion.
    let mut concurrent_batch_ids = Vec::new();
    let max_batch = available_slots;
    for (_, _, snap) in &runnable_candidates {
        if concurrent_batch_ids.len() >= max_batch {
            break;
        }
        concurrent_batch_ids.push(snap.task_id.clone());
    }

    ManagerScopeDiagnosis {
        state_counts,
        live_active_ids,
        available_slots,
        anomalies,
        prioritized_runnable,
        concurrent_batch_ids,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_task(id: &str, status: TaskStatus, stage: Option<TaskStage>) -> TaskSnapshot {
        let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": id,
            "title": id,
            "directive": id,
            "ownerEpoch": 1,
            "status": status,
            "stage": stage,
            "turnCount": 1,
            "createdAt": format!("2026-12-04T00:00:{:02}Z", id.len().min(59)),
            "updatedAt": "2026-12-04T00:01:00Z",
        }))
        .expect("valid TaskSnapshot JSON");
        snap.status = status;
        snap.stage = stage;
        snap
    }

    #[test]
    fn dependency_readiness_table_covers_each_requirement_and_milestone_once() {
        let requirements = [
            ha_types::DependencyRequirement::Submitted,
            ha_types::DependencyRequirement::Accepted,
            ha_types::DependencyRequirement::Verified,
            ha_types::DependencyRequirement::LegacySuccess,
        ];
        let milestones = [
            DependencyMilestone::Pending,
            DependencyMilestone::Submitted,
            DependencyMilestone::Succeeded,
            DependencyMilestone::Accepted,
            DependencyMilestone::Verified,
            DependencyMilestone::Failed,
        ];

        assert_eq!(DEPENDENCY_EDGE_READINESS_TABLE.len(), requirements.len() * milestones.len());
        for requirement in requirements {
            for milestone in milestones {
                assert!(
                    appsdk_table_engine::find_rule(DEPENDENCY_EDGE_READINESS_TABLE, |rule| {
                        rule.state == requirement && rule.fact == milestone
                    }).expect("unique table rule")
                    .is_some(),
                    "missing dependency readiness row for {requirement:?} at {milestone:?}"
                );
            }
        }
    }

    #[test]
    fn unified_wait_graph_rejects_child_reverse_depending_on_parent_or_ancestor() {
        let mut tasks = HashMap::new();
        let root = make_task("t-root", TaskStatus::Running, Some(TaskStage::Executing));
        let mut parent = make_task("t-parent", TaskStatus::Running, Some(TaskStage::Executing));
        parent.parent_task_id = Some("t-root".into());
        let mut sibling = make_task("t-sibling", TaskStatus::Queued, Some(TaskStage::Executing));
        sibling.parent_task_id = Some("t-parent".into());
        tasks.insert(root.task_id.clone(), root);
        tasks.insert(parent.task_id.clone(), parent);
        tasks.insert(sibling.task_id.clone(), sibling);

        // Direct child -> parent cycle rejected
        assert!(validate_task_wait_graph_admission(
            "t-child",
            Some("t-parent"),
            &["t-parent".into()],
            &tasks,
        )
        .is_err());

        // 2-hop child -> root ancestor cycle rejected
        assert!(validate_task_wait_graph_admission(
            "t-child",
            Some("t-parent"),
            &["t-root".into()],
            &tasks,
        )
        .is_err());

        // Valid sibling dependency allowed
        assert!(validate_task_wait_graph_admission(
            "t-child",
            Some("t-parent"),
            &["t-sibling".into()],
            &tasks,
        )
        .is_ok());
    }

    #[test]
    fn diagnose_manager_scope_covers_all_four_steps() {
        let mut tasks = HashMap::new();
        // 1. Terminal parent + orphaned ReadyForReview child
        let parent_done = make_task("t-parent-done", TaskStatus::Succeeded, Some(TaskStage::Closed));
        let mut orphan_child = make_task("t-orphan-rfr", TaskStatus::ReadyForReview, Some(TaskStage::ReadyForReview));
        orphan_child.parent_task_id = Some("t-parent-done".into());
        // 2. Top-level unreviewed ReadyForReview task
        let top_rfr = make_task("t-top-rfr", TaskStatus::ReadyForReview, Some(TaskStage::ReadyForReview));
        // 3. Stale running task missing from live active/queue pool (bottleneck for t-down)
        let mut stale_run = make_task("t-stale-run", TaskStatus::Running, Some(TaskStage::Executing));
        stale_run.write_scope = vec!["src/a.rs".into()];
        let mut downstream = make_task("t-downstream", TaskStatus::Queued, Some(TaskStage::Executing));
        downstream.depends_on = vec!["t-stale-run".into()];
        // 4. Two stopped tasks: one conflicts with t-stale-run on src/a.rs, one is disjoint on src/b.rs
        let mut stopped_conflict = make_task("t-stop-conflict", TaskStatus::Stopped, Some(TaskStage::Executing));
        stopped_conflict.write_scope = vec!["src/a.rs".into()];
        let mut stopped_disjoint = make_task("t-stop-disjoint", TaskStatus::Stopped, Some(TaskStage::Executing));
        stopped_disjoint.write_scope = vec!["src/b.rs".into()];

        for t in [parent_done, orphan_child, top_rfr, stale_run, downstream, stopped_conflict, stopped_disjoint] {
            tasks.insert(t.task_id.clone(), t);
        }

        let diag = diagnose_manager_scope(&tasks, &HashSet::new(), &HashSet::new(), 3);
        // Step 1: state counts
        assert_eq!(diag.state_counts.total, 7);
        assert_eq!(diag.state_counts.ready_for_review, 2);
        assert_eq!(diag.state_counts.stopped, 2);
        // Step 2: anomalies include orphan_ready_for_review, unreviewed_top_level_ready_for_review, stale_running_not_in_pool, stopped_unclosed_task
        assert!(diag.anomalies.iter().any(|a| a.task_id == "t-orphan-rfr" && a.kind == "orphan_ready_for_review"));
        assert!(diag.anomalies.iter().any(|a| a.task_id == "t-top-rfr" && a.kind == "unreviewed_top_level_ready_for_review"));
        assert!(diag.anomalies.iter().any(|a| a.task_id == "t-stale-run" && a.kind == "stale_running_not_in_pool"));
        assert!(diag.anomalies.iter().any(|a| a.task_id == "t-stop-disjoint" && a.kind == "stopped_unclosed_task"));
        // Step 3: t-stale-run is ranked #1 because it has downstream bottleneck_score = 1
        assert_eq!(diag.prioritized_runnable[0].task_id, "t-stale-run");
        assert_eq!(diag.prioritized_runnable[0].bottleneck_score, 1);
        // Step 4: path suggestions do not filter otherwise runnable tasks from the batch.
        assert!(diag.concurrent_batch_ids.contains(&"t-stale-run".to_string()));
        assert!(diag.concurrent_batch_ids.contains(&"t-stop-disjoint".to_string()));
        assert!(diag.concurrent_batch_ids.contains(&"t-stop-conflict".to_string()));
    }

    #[test]
    fn submitted_dependency_waits_for_formal_acceptance() {
        let mut upstream = make_task(
            "t-submitted",
            TaskStatus::ReadyForReview,
            Some(TaskStage::ReadyForReview),
        );
        let mut downstream = make_task(
            "t-dependent",
            TaskStatus::Queued,
            Some(TaskStage::Executing),
        );
        downstream.depends_on = vec![upstream.task_id.clone()];
        let mut tasks = HashMap::new();
        tasks.insert(upstream.task_id.clone(), upstream.clone());
        tasks.insert(downstream.task_id.clone(), downstream.clone());
        let submitted = summarize_dag_state(&tasks, &HashSet::new());
        assert!(!submitted.ready_ids.contains(&downstream.task_id));
        assert!(!submitted.blocked_by_failure.iter().any(|b| b.task_id == downstream.task_id));

        let diagnosis_while_submitted =
            diagnose_manager_scope(&tasks, &HashSet::new(), &HashSet::new(), 2);
        assert!(!diagnosis_while_submitted
            .prioritized_runnable
            .iter()
            .any(|task| task.task_id == downstream.task_id));
        assert!(!diagnosis_while_submitted
            .concurrent_batch_ids
            .contains(&downstream.task_id));

        upstream.status = TaskStatus::Succeeded;
        upstream.stage = Some(TaskStage::Closed);
        tasks.insert(upstream.task_id.clone(), upstream);
        let accepted = summarize_dag_state(&tasks, &HashSet::new());
        assert!(accepted.ready_ids.contains(&downstream.task_id));
        let diagnosis_after_acceptance =
            diagnose_manager_scope(&tasks, &HashSet::new(), &HashSet::new(), 2);
        assert!(diagnosis_after_acceptance
            .prioritized_runnable
            .iter()
            .any(|task| task.task_id == downstream.task_id));
    }

    #[test]
    fn per_edge_submitted_accepted_and_verified_rules_are_distinct() {
        let mut prerequisite = make_task(
            "t-prerequisite",
            TaskStatus::ReadyForReview,
            Some(TaskStage::ReadyForReview),
        );
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Submitted), DependencyReadiness::Satisfied);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Accepted), DependencyReadiness::Waiting);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Verified), DependencyReadiness::Waiting);
        let mut downstream = make_task("t-downstream-edge", TaskStatus::Queued, Some(TaskStage::Executing));
        downstream.depends_on = vec![prerequisite.task_id.clone()];
        downstream.dependency_requirements.insert(prerequisite.task_id.clone(), ha_types::DependencyRequirement::Accepted);
        let mut tasks = HashMap::from([
            (prerequisite.task_id.clone(), prerequisite.clone()),
            (downstream.task_id.clone(), downstream.clone()),
        ]);
        assert!(!summarize_dag_state(&tasks, &HashSet::new()).ready_ids.contains(&downstream.task_id));
        downstream.dependency_requirements.insert(prerequisite.task_id.clone(), ha_types::DependencyRequirement::Submitted);
        tasks.insert(downstream.task_id.clone(), downstream.clone());
        assert!(summarize_dag_state(&tasks, &HashSet::new()).ready_ids.contains(&downstream.task_id));

        prerequisite.status = TaskStatus::Succeeded;
        prerequisite.stage = Some(TaskStage::Closed);
        prerequisite.accepted_delivery_event_id = Some("checkpoint-1".into());
        prerequisite.accepted_delivery_version = Some(3);
        prerequisite.delivery_outcome = Some(ha_types::DeliveryOutcome::ExecutedPendingReview);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Accepted), DependencyReadiness::Satisfied);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Verified), DependencyReadiness::Waiting);
        downstream.dependency_requirements.insert(prerequisite.task_id.clone(), ha_types::DependencyRequirement::Accepted);
        tasks.insert(prerequisite.task_id.clone(), prerequisite.clone());
        tasks.insert(downstream.task_id.clone(), downstream.clone());
        assert!(summarize_dag_state(&tasks, &HashSet::new()).ready_ids.contains(&downstream.task_id));
        downstream.dependency_requirements.insert(prerequisite.task_id.clone(), ha_types::DependencyRequirement::Verified);
        prerequisite.delivery_outcome = Some(ha_types::DeliveryOutcome::ExecutedPendingReview);
        tasks.insert(prerequisite.task_id.clone(), prerequisite.clone());
        tasks.insert(downstream.task_id.clone(), downstream.clone());
        assert!(!summarize_dag_state(&tasks, &HashSet::new()).ready_ids.contains(&downstream.task_id));

        prerequisite.stage = Some(TaskStage::Executing);
        prerequisite.delivery_outcome = Some(ha_types::DeliveryOutcome::VerifiedDelivered);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Verified), DependencyReadiness::Waiting,
            "a submitted verified-delivery label is not formal closure evidence");
        prerequisite.stage = Some(TaskStage::Closed);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Verified), DependencyReadiness::Satisfied);
        tasks.insert(prerequisite.task_id.clone(), prerequisite);
        tasks.insert(downstream.task_id.clone(), downstream.clone());
        assert!(summarize_dag_state(&tasks, &HashSet::new()).ready_ids.contains(&downstream.task_id));
    }

    #[test]
    fn wait_edge_and_producer_tables_cover_every_combination_uniquely() {
        for exists in [false, true] {
            for archived in [false, true] {
                for failed in [false, true] {
                    for active in [false, true] {
                        for unclosed in [false, true] {
                            for live_producer in [false, true] {
                                let row = appsdk_table_engine::find_rule(
                                    UPSTREAM_PRODUCER_AVAILABILITY_TABLE,
                                    |r| {
                                        r.upstream_exists == exists
                                            && opt_eq(r.upstream_archived, archived)
                                            && opt_eq(r.upstream_failed_or_stopped, failed)
                                            && opt_eq(r.upstream_active_or_submitted, active)
                                            && opt_eq(r.upstream_succeeded_unclosed, unclosed)
                                            && opt_eq(r.has_live_settlement_producer, live_producer)
                                    },
                                )
                                .expect("UPSTREAM_PRODUCER_AVAILABILITY_TABLE must be unambiguous");
                                assert!(
                                    row.is_some(),
                                    "missing producer row for ({exists},{archived},{failed},{active},{unclosed},{live_producer})"
                                );
                            }
                        }
                    }
                }
            }
        }

        for req in [
            ha_types::DependencyRequirement::Submitted,
            ha_types::DependencyRequirement::Accepted,
            ha_types::DependencyRequirement::Verified,
            ha_types::DependencyRequirement::LegacySuccess,
        ] {
            for readiness in [
                DependencyReadiness::Waiting,
                DependencyReadiness::Satisfied,
                DependencyReadiness::Failed,
            ] {
                for avail in [
                    UpstreamProducerAvailability::ActiveOrPendingExecution,
                    UpstreamProducerAvailability::ExpectedFutureProducer,
                    UpstreamProducerAvailability::NoFutureProducer,
                ] {
                    let row = appsdk_table_engine::find_rule(DEPENDENCY_WAIT_EDGE_TABLE, |r| {
                        opt_eq(r.requirement, req)
                            && r.base_readiness == readiness
                            && opt_eq(r.producer_availability, avail)
                    })
                    .expect("DEPENDENCY_WAIT_EDGE_TABLE must be unambiguous");
                    assert!(
                        row.is_some(),
                        "missing wait-edge row for ({req:?}, {readiness:?}, {avail:?})"
                    );
                }
            }
        }
    }

    #[test]
    fn succeeded_awaiting_verified_retains_wait_graph_edge_and_catches_cycle() {
        let mut upstream = make_task(
            "t-accepted-unverified",
            TaskStatus::Succeeded,
            Some(TaskStage::Executing),
        );
        upstream.accepted_delivery_event_id = Some("ev-1".into());
        upstream.accepted_delivery_version = Some(1);
        upstream.delivery_outcome = Some(ha_types::DeliveryOutcome::ExecutedPendingReview);
        upstream.manager_id = Some("proj:implicit".into());

        let mut reviewer = make_task(
            "t-reviewer",
            TaskStatus::Running,
            Some(TaskStage::Executing),
        );
        reviewer.parent_task_id = Some(upstream.task_id.clone());
        reviewer.subagent_role = Some(ha_types::SubagentRole::Reviewer);

        let mut downstream = make_task(
            "t-wait-verified",
            TaskStatus::Queued,
            Some(TaskStage::Executing),
        );
        downstream.depends_on = vec![upstream.task_id.clone()];
        downstream.dependency_requirements.insert(
            upstream.task_id.clone(),
            ha_types::DependencyRequirement::Verified,
        );

        let tasks = HashMap::from([
            (upstream.task_id.clone(), upstream.clone()),
            (reviewer.task_id.clone(), reviewer.clone()),
            (downstream.task_id.clone(), downstream.clone()),
        ]);

        let plan = evaluate_dependency_wait_edge_in_scope(
            Some(&upstream),
            ha_types::DependencyRequirement::Verified,
            &tasks,
        )
        .unwrap();
        assert_eq!(plan.readiness, DependencyReadiness::Waiting);
        assert_eq!(plan.wait_reason, DependencyWaitReason::AwaitingVerifiedClosure);
        assert_eq!(
            plan.producer_availability,
            UpstreamProducerAvailability::ExpectedFutureProducer
        );
        assert!(
            plan.retain_wait_graph_edge,
            "Succeeded without Verified MUST retain its Wait-For Graph edge"
        );

        let active_edges = collect_active_wait_graph_edges(&tasks).unwrap();
        assert!(
            active_edges.iter().any(|e| {
                e.waiter == downstream.task_id
                    && e.target == upstream.task_id
                    && e.kind
                        == WaitGraphEdgeKind::ExplicitDependency(
                            DependencyWaitReason::AwaitingVerifiedClosure
                        )
            }),
            "wait graph must retain downstream -> Succeeded(unverified) edge: {active_edges:?}"
        );

        // Creating a child of the active Reviewer that depends on `t-wait-verified` closes the cycle:
        // t-rev-child -> t-wait-verified -> t-accepted-unverified -> t-reviewer -> t-rev-child
        let cycle = validate_task_wait_graph_admission(
            "t-rev-child",
            Some(&reviewer.task_id),
            &[downstream.task_id.clone()],
            &tasks,
        );
        assert!(
            cycle.is_err(),
            "cycle through Succeeded-awaiting-Verified upstream MUST be rejected"
        );
    }

    #[test]
    fn dead_producer_terminal_upstream_fails_explicitly_with_recovery_owner() {
        let mut upstream = make_task(
            "t-closed-unverified",
            TaskStatus::Succeeded,
            Some(TaskStage::Closed),
        );
        upstream.delivery_outcome = Some(ha_types::DeliveryOutcome::InvestigatedOnly);
        upstream.manager_id = Some("proj:implicit".into());

        let mut downstream = make_task(
            "t-blocked-by-dead-producer",
            TaskStatus::Queued,
            Some(TaskStage::Executing),
        );
        downstream.depends_on = vec![upstream.task_id.clone()];
        downstream.dependency_requirements.insert(
            upstream.task_id.clone(),
            ha_types::DependencyRequirement::Verified,
        );
        downstream.manager_id = Some("proj:explicit".into());

        let tasks = HashMap::from([
            (upstream.task_id.clone(), upstream.clone()),
            (downstream.task_id.clone(), downstream.clone()),
        ]);

        let plan = evaluate_dependency_wait_edge_in_scope(
            Some(&upstream),
            ha_types::DependencyRequirement::Verified,
            &tasks,
        )
        .unwrap();
        assert_eq!(plan.readiness, DependencyReadiness::Failed);
        assert_eq!(
            plan.wait_reason,
            DependencyWaitReason::UpstreamTerminalWithoutProducer
        );
        assert_eq!(
            plan.producer_availability,
            UpstreamProducerAvailability::NoFutureProducer
        );
        assert!(!plan.retain_wait_graph_edge);
        assert!(plan.requires_explicit_failure_recovery);

        let (owner_kind, owner_key) =
            resolve_dependency_recovery_owner(Some(&upstream), &downstream).unwrap();
        assert_eq!(owner_kind, DependencyRecoveryOwnerKind::UpstreamManager);
        assert_eq!(owner_key, "proj:implicit");

        let summary = summarize_dag_state(&tasks, &HashSet::new());
        assert!(!summary.ready_ids.contains(&downstream.task_id));
        assert!(summary
            .blocked_by_failure
            .iter()
            .any(|b| b.task_id == downstream.task_id && b.failed_deps == vec![upstream.task_id.clone()]));

        let diag = diagnose_manager_scope(&tasks, &HashSet::new(), &HashSet::new(), 2);
        assert!(diag.anomalies.iter().any(|a| {
            a.task_id == downstream.task_id
                && a.kind == "blocked_by_unrecoverable_upstream"
                && a.reason.contains("proj:implicit")
        }));
    }

    #[test]
    fn wait_edge_table_rejects_ambiguous_rule_conflict_explicitly() {
        let upstream = make_task(
            "t-running",
            TaskStatus::Running,
            Some(TaskStage::Executing),
        );
        let tasks = HashMap::from([(upstream.task_id.clone(), upstream.clone())]);
        let mut conflicting_edges = DEPENDENCY_WAIT_EDGE_TABLE.to_vec();
        conflicting_edges.push(DependencyWaitEdgeRule {
            requirement: Some(ha_types::DependencyRequirement::Verified),
            base_readiness: DependencyReadiness::Waiting,
            producer_availability: Some(UpstreamProducerAvailability::ActiveOrPendingExecution),
            readiness: DependencyReadiness::Failed,
            wait_reason: DependencyWaitReason::UpstreamTerminalWithoutProducer,
            retain_wait_graph_edge: false,
            requires_explicit_failure_recovery: true,
        });
        let err = evaluate_dependency_wait_edge_with_tables(
            Some(&upstream),
            ha_types::DependencyRequirement::Verified,
            &tasks,
            UPSTREAM_PRODUCER_AVAILABILITY_TABLE,
            &conflicting_edges,
        )
        .unwrap_err();
        assert!(
            err.contains("TABLE_RULE_AMBIGUOUS"),
            "conflicting wait-edge table must return explicit ambiguity error: {err}"
        );
    }

    #[test]
    fn validate_dependency_edges_for_dispatch_allows_waiting_and_rejects_dead_upstream() {
        let failed = make_task("t-dead", TaskStatus::Failed, Some(TaskStage::Closed));
        let running = make_task("t-running", TaskStatus::Running, Some(TaskStage::Executing));
        let done = make_task("t-done", TaskStatus::Succeeded, Some(TaskStage::Closed));
        let tasks = HashMap::from([
            (failed.task_id.clone(), failed),
            (running.task_id.clone(), running),
            (done.task_id.clone(), done),
        ]);
        let reqs = std::collections::BTreeMap::new();
        assert!(validate_dependency_edges_for_dispatch(&["t-done".into()], &reqs, &tasks).is_ok());
        assert!(validate_dependency_edges_for_dispatch(&["t-running".into()], &reqs, &tasks).is_ok());
        let dead_err = validate_dependency_edges_for_dispatch(&["t-dead".into()], &reqs, &tasks)
            .expect_err("dead upstream must be rejected pre-write");
        assert!(dead_err.contains("死上游依赖拒绝"));
    }

    #[test]
    fn bug_2026_1220_midflight_rewire_and_stop_tables_are_total_and_unique() {
        for is_archived in [false, true] {
            for is_closed in [false, true] {
                for is_terminal in [false, true] {
                    for is_manager in [false, true] {
                        for is_running in [false, true] {
                            for mutates_depends_on in [false, true] {
                                for mutates_directive_or_title in [false, true] {
                                    let act = evaluate_swarm_rewire_admission(
                                        SwarmRewireAdmissionFacts {
                                            is_archived,
                                            is_closed,
                                            is_terminal,
                                            is_manager,
                                            is_running,
                                            mutates_depends_on,
                                            mutates_directive_or_title,
                                        },
                                    )
                                    .expect("SWARM_REWIRE_ADMISSION_TABLE must be total and unique");
                                    if is_archived || is_closed || is_terminal {
                                        assert_eq!(act, SwarmRewireAdmissionAction::RejectTerminal);
                                    } else if !is_manager {
                                        assert_eq!(
                                            act,
                                            SwarmRewireAdmissionAction::RejectUnauthorized
                                        );
                                    } else if is_running && mutates_depends_on {
                                        assert_eq!(
                                            act,
                                            SwarmRewireAdmissionAction::RejectRunningDepMutation
                                        );
                                    } else if !mutates_depends_on && !mutates_directive_or_title {
                                        assert_eq!(
                                            act,
                                            SwarmRewireAdmissionAction::RejectEmptyMutation
                                        );
                                    } else {
                                        assert_eq!(act, SwarmRewireAdmissionAction::Allow);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        for is_self_task in [false, true] {
            for is_manager in [false, true] {
                for is_archived_or_closed_or_terminal in [false, true] {
                    let act = evaluate_swarm_stop_admission(SwarmStopAdmissionFacts {
                        is_self_task,
                        is_manager,
                        is_archived_or_closed_or_terminal,
                    })
                    .expect("SWARM_STOP_ADMISSION_TABLE must be total and unique");
                    if is_self_task {
                        assert_eq!(act, SwarmStopAdmissionAction::RejectSelfStop);
                    } else if !is_manager {
                        assert_eq!(act, SwarmStopAdmissionAction::RejectUnauthorized);
                    } else if is_archived_or_closed_or_terminal {
                        assert_eq!(act, SwarmStopAdmissionAction::RejectTerminal);
                    } else {
                        assert_eq!(act, SwarmStopAdmissionAction::Allow);
                    }
                }
            }
        }

        let up_a = make_task("t-a", TaskStatus::Running, Some(TaskStage::Executing));
        let mut q_b = make_task("t-b", TaskStatus::Queued, Some(TaskStage::Dispatching));
        q_b.depends_on = vec!["t-a".into()];
        let mut q_c = make_task("t-c", TaskStatus::Queued, Some(TaskStage::Dispatching));
        q_c.depends_on = vec!["t-b".into()];
        let dead = make_task("t-dead", TaskStatus::Failed, Some(TaskStage::Closed));
        let tasks = HashMap::from([
            ("t-a".into(), up_a),
            ("t-b".into(), q_b),
            ("t-c".into(), q_c),
            ("t-dead".into(), dead),
        ]);
        let reqs = std::collections::BTreeMap::new();
        let req_upd = std::collections::BTreeMap::from([(
            "t-a".into(),
            ha_types::DependencyRequirement::Submitted,
        )]);
        let (next_deps, next_reqs) = plan_swarm_rewire_depends_on(
            &["t-a".into()],
            &reqs,
            None,
            &["t-a".into()],
            &[],
            Some(&req_upd),
            "t-b",
            &tasks,
        )
        .unwrap();
        assert_eq!(next_deps, vec!["t-a".to_string()]);
        assert_eq!(
            next_reqs.get("t-a").copied(),
            Some(ha_types::DependencyRequirement::Submitted)
        );
        assert!(plan_swarm_rewire_depends_on(
            &["t-a".into()],
            &reqs,
            None,
            &["t-c".into()],
            &[],
            None,
            "t-b",
            &tasks,
        )
        .is_err());
        assert!(plan_swarm_rewire_depends_on(
            &["t-a".into()],
            &reqs,
            None,
            &["t-dead".into()],
            &[],
            None,
            "t-b",
            &tasks,
        )
        .unwrap_err()
        .contains("死上游依赖拒绝"));
    }

    #[test]
    fn parent_close_dispatch_and_dead_node_tables_are_total_and_unique() {
        for r in [
            DependencyReadiness::Satisfied,
            DependencyReadiness::Waiting,
            DependencyReadiness::Failed,
        ] {
            let _ = evaluate_dispatch_dependency_admission(r)
                .expect("DISPATCH_DEPENDENCY_ADMISSION_TABLE must be total and unique");
        }

        for archived in [false, true] {
            for is_closed in [false, true] {
                for is_active in [false, true] {
                    for has_live_descendants in [false, true] {
                        for parent_outcome_is_succeeded in [false, true] {
                            for status in [
                                TaskStatus::Created,
                                TaskStatus::Queued,
                                TaskStatus::Running,
                                TaskStatus::Waiting,
                                TaskStatus::Blocked,
                                TaskStatus::ReadyForReview,
                                TaskStatus::Succeeded,
                                TaskStatus::Stopped,
                                TaskStatus::Failed,
                            ] {
                                let act = evaluate_parent_close_child_settlement(
                                    ParentCloseChildSettlementFacts {
                                        archived,
                                        is_closed,
                                        is_active,
                                        has_live_descendants,
                                        parent_outcome_is_succeeded,
                                        status,
                                    },
                                )
                                .expect("PARENT_CLOSE_CHILD_SETTLEMENT_TABLE must be total and unique");
                                if archived || is_closed || is_active || has_live_descendants {
                                    assert_eq!(act, ParentCloseChildSettlementAction::Skip);
                                } else if status == TaskStatus::Succeeded
                                    && !parent_outcome_is_succeeded
                                {
                                    assert_eq!(
                                        act,
                                        ParentCloseChildSettlementAction::CloseWithParentOutcome
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        for is_dead_node in [false, true] {
            for has_live_parent in [false, true] {
                for dispatcher_already_notified in [false, true] {
                    let act = evaluate_dead_node_disposition(DeadNodeDispositionFacts {
                        is_dead_node,
                        has_live_parent,
                        dispatcher_already_notified,
                    })
                    .expect("DEAD_NODE_DISPOSITION_TABLE must be total and unique");
                    if !is_dead_node {
                        assert_eq!(act, DeadNodeDispositionAction::Ignore);
                    } else if !has_live_parent {
                        assert_eq!(act, DeadNodeDispositionAction::ForceKillOrphanDeadNode);
                    } else if dispatcher_already_notified {
                        assert_eq!(act, DeadNodeDispositionAction::Ignore);
                    } else {
                        assert_eq!(act, DeadNodeDispositionAction::NotifyDispatcherForRebuild);
                    }
                }
            }
        }

        for mask in 0usize..512 {
            let facts = OrphanTerminalCleanupFacts {
                is_unclosed_failed_or_stopped: mask & 1 != 0,
                is_unclosed_ready_for_review_child: mask & 2 != 0,
                has_parent_id: mask & 4 != 0,
                has_live_parent: mask & 8 != 0,
                has_live_downstream_dependent: mask & 16 != 0,
                has_live_children: mask & 32 != 0,
                is_stale_past_grace: mask & 64 != 0,
                has_pending_human_gate: mask & 128 != 0,
                is_shared_main_session: mask & 256 != 0,
            };
            let act = evaluate_orphan_terminal_cleanup(facts)
                .expect("ORPHAN_TERMINAL_CLEANUP_TABLE must cover all 512 combinations cleanly");
            let guarded = facts.has_pending_human_gate
                || facts.is_shared_main_session
                || facts.has_live_children
                || facts.has_live_downstream_dependent
                || facts.has_live_parent;
            let expected = if guarded {
                OrphanTerminalCleanupAction::Keep
            } else if facts.has_parent_id
                && (facts.is_unclosed_failed_or_stopped
                    || (facts.is_unclosed_ready_for_review_child && facts.is_stale_past_grace))
            {
                OrphanTerminalCleanupAction::AutoCloseOrphan
            } else if !facts.has_parent_id
                && facts.is_unclosed_failed_or_stopped
                && facts.is_stale_past_grace
            {
                OrphanTerminalCleanupAction::AutoCloseOrphan
            } else {
                OrphanTerminalCleanupAction::Keep
            };
            assert_eq!(act, expected, "mismatch for {:?}", facts);
        }
    }
}
