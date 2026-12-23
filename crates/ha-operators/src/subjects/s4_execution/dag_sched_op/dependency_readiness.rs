use std::sync::Arc;
use super::*;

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

pub(crate) fn opt_eq<T: Copy + Eq>(rule: Option<T>, actual: T) -> bool {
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
    existing: &HashMap<String, Arc<TaskSnapshot>>,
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
    existing: &HashMap<String, Arc<TaskSnapshot>>,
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

/// Evaluates whether `task` is an eligible queued/created downstream dependent ready to wake
/// after `upstream_task_id` changes state, backed by `S4DependencyDependentsSelectorChip`.
pub fn is_ready_dependency_dependent_candidate(
    tasks: &HashMap<String, Arc<TaskSnapshot>>,
    upstream_task_id: &str,
    task: &TaskSnapshot,
    paused: bool,
    active: bool,
    queued: bool,
) -> bool {
    use pipeline_runtime::ontology::CompositeChip;
    let eligible = crate::shared_chips::s4_dependency_dependents_selector_chip()
        .run(
            &crate::shared_chips::S4_WAKE_POLICY_TABLE,
            crate::shared_chips::S4DependencySelectorRequest {
                archived: task.archived,
                status: task.status,
                paused,
                depends_on_task_id: task
                    .depends_on
                    .iter()
                    .any(|dep| dep == upstream_task_id),
                active,
                queued,
            },
        )
        .unwrap_or(false);
    if !eligible {
        return false;
    }
    evaluate_dependency_wait_edge_in_scope(
        tasks.get(upstream_task_id).map(|v| v.as_ref()),
        task.dependency_requirements
            .get(upstream_task_id)
            .copied()
            .unwrap_or_default(),
        tasks,
    )
    .map(|plan| plan.readiness != DependencyReadiness::Waiting)
    .unwrap_or(true)
}
