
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyRequirementAliasRule {
    pub alias: &'static str,
    pub requirement: ha_types::DependencyRequirement,
}

// @table:decisions object=DependencyRequirementAlias module=dag_sched_op
pub const DEPENDENCY_REQUIREMENT_ALIAS_TABLE: &[DependencyRequirementAliasRule] = &[
    DependencyRequirementAliasRule {
        alias: "submitted",
        requirement: ha_types::DependencyRequirement::Submitted,
    },
    DependencyRequirementAliasRule {
        alias: "accepted",
        requirement: ha_types::DependencyRequirement::Accepted,
    },
    DependencyRequirementAliasRule {
        alias: "verified",
        requirement: ha_types::DependencyRequirement::Verified,
    },
    DependencyRequirementAliasRule {
        alias: "legacysuccess",
        requirement: ha_types::DependencyRequirement::LegacySuccess,
    },
    DependencyRequirementAliasRule {
        alias: "legacy_success",
        requirement: ha_types::DependencyRequirement::LegacySuccess,
    },
    DependencyRequirementAliasRule {
        alias: "succeeded",
        requirement: ha_types::DependencyRequirement::LegacySuccess,
    },
    DependencyRequirementAliasRule {
        alias: "completed",
        requirement: ha_types::DependencyRequirement::LegacySuccess,
    },
];

pub fn parse_dependency_requirement(raw: &str) -> Option<ha_types::DependencyRequirement> {
    let normalized = raw.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(DEPENDENCY_REQUIREMENT_ALIAS_TABLE, |rule| {
        rule.alias == normalized
    })
    .expect("DEPENDENCY_REQUIREMENT_ALIAS_TABLE aliases must be unique")
    .map(|rule| rule.requirement)
}
