use crate::fsm::task_fsm_op::StartFailure;
use ha_types::{
    is_ceo_agent, DeliveryOutcome, ImageAttachment, JournalSink, KernelError, SubagentRole,
    TaskAuthorityRole, TaskSnapshot, TaskStage,
};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

/// Three-tier closure authority check:
/// - Task creator, project manager, or admin/CEO may close a task.
/// - Pure executors/workers can NEVER self-close a parent task they did not create.
pub fn can_actor_close_task(
    snap: &TaskSnapshot,
    caller_id: &str,
    caller_roles: &[TaskAuthorityRole],
) -> bool {
    if caller_id.is_empty() {
        return false;
    }
    if snap.creator_id.as_deref() == Some(caller_id) {
        return true;
    }
    if snap.manager_id.as_deref() == Some(caller_id) {
        return true;
    }
    if matches!(caller_id, "admin" | "project_creator" | "manager") || is_ceo_agent(caller_id) {
        return true;
    }
    if caller_roles.iter().any(|r| {
        matches!(
            r,
            TaskAuthorityRole::Creator
                | TaskAuthorityRole::ProjectCreator
                | TaskAuthorityRole::Manager
                | TaskAuthorityRole::Admin
        )
    }) {
        return true;
    }
    snap.participants.iter().any(|p| {
        p.actor_id == caller_id
            && matches!(
                p.role,
                TaskAuthorityRole::Creator
                    | TaskAuthorityRole::ProjectCreator
                    | TaskAuthorityRole::Manager
                    | TaskAuthorityRole::Admin
            )
    })
}

#[derive(Debug, Default, Clone)]
pub struct TaskCreateInput {
    pub task_id: Option<String>,
    pub title: String,
    pub directive: String,
    pub project_id: Option<String>,
    pub parent_task_id: Option<String>,
    pub ticket_id: Option<String>,
    pub bug_ids: Vec<String>,
    pub canonical_dispatch_kind: Option<String>,
    pub delivery_event_id: Option<String>,
    /// Delivery version captured when an independent Reviewer task is created.
    pub reviewed_delivery_version: Option<u64>,
    pub creator_id: Option<String>,
    pub manager_id: Option<String>,
    pub leader_agent_key: Option<String>,
    pub initial_owner: Option<String>,
    pub agent_key: Option<String>,
    pub workspace_cwd: Option<String>,
    pub subagent_role: Option<SubagentRole>,
    pub task_kind: Option<ha_types::TaskKind>,
    pub task_category: Option<ha_types::TaskCategory>,
    pub dispatch_purpose: Option<ha_types::DispatchPurpose>,
    pub provider_id: Option<String>,
    pub model_override: Option<String>,
    pub depends_on: Vec<String>,
    pub dependency_requirements: BTreeMap<String, ha_types::DependencyRequirement>,
    pub requires_manager_acceptance: bool,
    pub write_scope: Vec<String>,
    pub images: Vec<ImageAttachment>,
}

pub fn task_create_op(store: &dyn JournalSink, input: TaskCreateInput) -> Result<TaskSnapshot, KernelError> {
    let task_id = input
        .task_id
        .unwrap_or_else(|| format!("task-{}", &Uuid::new_v4().simple().to_string()[..8]));
    let creator_id = input
        .creator_id
        .or_else(|| input.agent_key.clone())
        .unwrap_or_else(|| "user".to_string());
    let current_owner = input
        .initial_owner
        .or_else(|| input.agent_key.clone())
        .unwrap_or_else(|| creator_id.clone());
    let manager_id = input
        .manager_id
        .or_else(|| input.project_id.as_deref().map(ha_types::default_explicit_agent_for_project));
    let requires_creator_close = creator_id != current_owner;

    let (_, snap) = store.cas_task_transition_box(&task_id, 0, "task.created", Box::new(move |_, _| {
        let mut m = BTreeMap::new();
        m.insert("title".into(), Value::String(input.title.clone()));
        m.insert("directive".into(), Value::String(input.directive.clone()));
        if let Some(v) = &input.project_id {
            m.insert("projectId".into(), Value::String(v.clone()));
        }
        if let Some(v) = &input.parent_task_id {
            m.insert("parentTaskId".into(), Value::String(v.clone()));
        }
        if let Some(v) = input.reviewed_delivery_version {
            m.insert("reviewedDeliveryVersion".into(), Value::from(v));
        }
        if let Some(v) = &input.ticket_id {
            m.insert("ticketId".into(), Value::String(v.clone()));
        }
        if !input.bug_ids.is_empty() {
            let mut norm_bugs: Vec<Value> = Vec::new();
            let mut seen_lower: Vec<String> = Vec::new();
            for raw in &input.bug_ids {
                let clean = raw.trim();
                if !clean.is_empty() {
                    let lower = clean.to_ascii_lowercase();
                    if !seen_lower.contains(&lower) {
                        seen_lower.push(lower);
                        norm_bugs.push(Value::String(clean.to_string()));
                    }
                }
            }
            if !norm_bugs.is_empty() {
                m.insert("bugIds".into(), Value::Array(norm_bugs));
            }
        }
        if let Some(ck) = input
            .canonical_dispatch_kind
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            m.insert("canonicalDispatchKind".into(), Value::String(ck.to_string()));
        }
        if let Some(eid) = input
            .delivery_event_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            m.insert("deliveryEventId".into(), Value::String(eid.to_string()));
        }
        m.insert("creatorId".into(), Value::String(creator_id.clone()));
        if let Some(v) = &manager_id {
            m.insert("managerId".into(), Value::String(v.clone()));
        }
        if let Some(v) = input
            .leader_agent_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            m.insert("leaderAgentKey".into(), Value::String(v.to_string()));
        }
        m.insert("currentOwner".into(), Value::String(current_owner.clone()));
        m.insert("stage".into(), Value::String("dispatching".into()));
        m.insert("requiresCreatorClose".into(), Value::Bool(requires_creator_close));
        if let Some(r) = input.subagent_role {
            if let Ok(v) = serde_json::to_value(r) {
                m.insert("subagentRole".into(), v);
            }
        }
        if let Some(tk) = input.task_kind {
            if let Ok(v) = serde_json::to_value(tk) {
                m.insert("taskKind".into(), v);
            }
        }
        let effective_category = input.task_category.unwrap_or_else(|| {
            if input.agent_key.as_deref().is_some_and(ha_types::is_design_agent_key)
                || manager_id.as_deref().is_some_and(ha_types::is_design_agent_key)
            {
                ha_types::TaskCategory::DesignMember
            } else {
                ha_types::TaskCategory::Standard
            }
        });
        if !effective_category.is_standard() {
            if let Ok(v) = serde_json::to_value(effective_category) {
                m.insert("taskCategory".into(), v);
            }
        }
        if let Some(dp) = &input.dispatch_purpose {
            if let Ok(v) = serde_json::to_value(dp) {
                m.insert("dispatchPurpose".into(), v);
            }
        }
        if let Some(v) = &input.provider_id {
            m.insert("providerId".into(), Value::String(v.clone()));
        }
        if let Some(v) = &input.model_override {
            m.insert("modelOverride".into(), Value::String(v.clone()));
        }
        if !input.depends_on.is_empty() {
            m.insert("dependsOn".into(), Value::Array(input.depends_on.iter().cloned().map(Value::String).collect()));
        }
        if !input.dependency_requirements.is_empty() {
            let requirements = input.dependency_requirements.iter().map(|(task_id, requirement)| {
                let value = match requirement {
                    ha_types::DependencyRequirement::Submitted => "submitted",
                    ha_types::DependencyRequirement::Accepted => "accepted",
                    ha_types::DependencyRequirement::Verified => "verified",
                    ha_types::DependencyRequirement::LegacySuccess => "legacy_success",
                };
                (task_id.clone(), Value::String(value.into()))
            }).collect();
            m.insert("dependencyRequirements".into(), Value::Object(requirements));
        }
        if input.requires_manager_acceptance {
            m.insert("requiresManagerAcceptance".into(), Value::Bool(true));
        }
        if !input.write_scope.is_empty() {
            m.insert("writeScope".into(), Value::Array(input.write_scope.iter().cloned().map(Value::String).collect()));
        }
        if !input.images.is_empty() {
            if let Ok(v) = serde_json::to_value(&input.images) {
                m.insert("images".into(), v);
            }
        }
        let eff_agent = input.agent_key.clone().unwrap_or_else(|| current_owner.clone());
        m.insert("agentKey".into(), Value::String(eff_agent));
        if let Some(v) = &input.workspace_cwd {
            m.insert("workspaceCwd".into(), Value::String(v.clone()));
        }
        m
    }))?;
    Ok(snap)
}

pub fn task_acquire_lease_op(
    store: &dyn JournalSink,
    task_id: &str,
    holder: &str,
    expected_epoch: u64,
    recovered: bool,
) -> Result<TaskSnapshot, KernelError> {
    let kind = if recovered { "task.lease_recovered" } else { "task.lease_acquired" };
    let run_id = format!("run-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let holder_s = holder.to_string();
    let (_, snap) = store.cas_task_transition_box(task_id, expected_epoch, kind, Box::new(move |_, _| {
        let mut m = BTreeMap::new();
        m.insert("runId".into(), Value::String(run_id));
        m.insert("holder".into(), Value::String(holder_s));
        m.insert("pid".into(), Value::from(std::process::id()));
        m
    }))?;
    Ok(snap)
}

/// Called with the task journal locked through both writes. A failed start
/// leaves only an interrupted lease for recovery, never permission to infer.
pub fn task_start_op(
    journal: &dyn JournalSink,
    current: &TaskSnapshot,
    holder: &str,
    start: &crate::fsm::TaskTransitionPlan,
) -> Result<TaskSnapshot, (StartFailure, KernelError)> {
    let id = &current.task_id;
    start.validate_start()
        .map_err(|code| (StartFailure::Admission, KernelError::Invalid(code.into())))?;
    let leased = task_acquire_lease_op(journal, id, holder, current.owner_epoch, false)
        .map_err(|err| match err {
            KernelError::CasConflict { .. } => (StartFailure::Conflict, err),
            _ => (StartFailure::Lease, err),
        })?;
    let lease = leased.active_lease.as_ref().ok_or_else(|| {
        (StartFailure::Lease, KernelError::Invalid(format!("missing committed execution lease for {id}")))
    })?;
    journal.append(&journal.journal_path(id), start.event_kind, BTreeMap::from([
        ("holder".into(), Value::from(holder)),
        ("runId".into(), Value::from(lease.run_id.clone())),
    ])).map_err(|err| (StartFailure::Started, err))?;
    let started = journal.rebuild_task_snapshot(id)
        .ok_or_else(|| (StartFailure::Started, KernelError::UnknownTask(id.clone())))?;
    if started.owner_epoch != leased.owner_epoch || started.active_lease != leased.active_lease
        || started.status != start.next_status || started.stage != start.next_stage
        || started.turn_count != current.turn_count.saturating_add(1)
    {
        return Err((StartFailure::Started, KernelError::Invalid(format!("unconfirmed start for {id}"))));
    }
    Ok(started)
}

/// Acquires the task execution lease and durably records the start before Runtime work begins.
/// A lease conflict or either journal write failure is returned to the caller.
pub fn task_start_execution_op(
    store: &dyn JournalSink,
    task_id: &str,
    holder: &str,
    expected_epoch: u64,
    recovered: bool,
) -> Result<TaskSnapshot, KernelError> {
    task_acquire_lease_op(store, task_id, holder, expected_epoch, recovered)?;
    let mut started = BTreeMap::new();
    started.insert("holder".into(), Value::String(holder.to_string()));
    store.append(&store.journal_path(task_id), "task.started", started)?;
    store
        .rebuild_task_snapshot(task_id)
        .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))
}

pub fn task_handoff_op(
    store: &dyn JournalSink,
    task_id: &str,
    from_actor_id: &str,
    to_owner: &str,
    expected_epoch: u64,
    stage: TaskStage,
    reason: Option<&str>,
    progress_note: Option<&str>,
) -> Result<TaskSnapshot, KernelError> {
    task_handoff_with_review_op(
        store, task_id, from_actor_id, to_owner, expected_epoch, stage, reason, progress_note, None,
    )
}

/// A review is recoverable only from the handoff that won the epoch CAS.
/// The parent publishes this exact receipt, including its original ID.
pub fn task_handoff_with_review_op(
    store: &dyn JournalSink,
    task_id: &str,
    from_actor_id: &str,
    to_owner: &str,
    expected_epoch: u64,
    stage: TaskStage,
    reason: Option<&str>,
    progress_note: Option<&str>,
    review: Option<&ha_types::ReviewReceipt>,
) -> Result<TaskSnapshot, KernelError> {
    let review = review.map(serde_json::to_value).transpose()?;
    let stage_val = serde_json::to_value(stage)?;
    let from_s = from_actor_id.to_string();
    let to_s = to_owner.to_string();
    let reason_s = reason.map(ToString::to_string);
    let note_s = progress_note.map(ToString::to_string);
    let (_, snap) = store.cas_task_transition_box(task_id, expected_epoch, "task.handoff", Box::new(move |_, _| {
        let mut m = BTreeMap::new();
        m.insert("fromOwner".into(), Value::String(from_s.clone()));
        m.insert("byActorId".into(), Value::String(from_s));
        m.insert("toOwner".into(), Value::String(to_s));
        m.insert("stage".into(), stage_val);
        if let Some(receipt) = review {
            m.insert("reviewReceipt".into(), receipt);
        }
        if let Some(r) = reason_s {
            m.insert("reason".into(), Value::String(r));
        }
        if let Some(n) = note_s {
            m.insert("progressNote".into(), Value::String(n));
        }
        m
    }))?;
    Ok(snap)
}

pub fn task_close_op(
    store: &dyn JournalSink,
    task_id: &str,
    caller_id: &str,
    caller_roles: &[TaskAuthorityRole],
    outcome: &str,
    summary: Option<&str>,
) -> Result<TaskSnapshot, KernelError> {
    task_close_with_delivery_op(store, task_id, caller_id, caller_roles, outcome, summary, None)
}

pub fn task_close_with_delivery_op(
    store: &dyn JournalSink,
    task_id: &str,
    caller_id: &str,
    caller_roles: &[TaskAuthorityRole],
    outcome: &str,
    summary: Option<&str>,
    delivery_outcome: Option<DeliveryOutcome>,
) -> Result<TaskSnapshot, KernelError> {
    let existing = store
        .rebuild_task_snapshot(task_id)
        .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
    task_close_at_snapshot_op(store, &existing, caller_id, caller_roles, outcome, summary, delivery_outcome)
}

/// Close only at the epoch admitted by the caller, including after checkpoint release.
pub fn task_close_at_snapshot_op(
    store: &dyn JournalSink,
    existing: &TaskSnapshot,
    caller_id: &str,
    caller_roles: &[TaskAuthorityRole],
    outcome: &str,
    summary: Option<&str>,
    delivery_outcome: Option<DeliveryOutcome>,
) -> Result<TaskSnapshot, KernelError> {
    let task_id = existing.task_id.as_str();
    if !can_actor_close_task(existing, caller_id, caller_roles) {
        return Err(KernelError::TaskCloseForbidden {
            task_id: task_id.to_string(),
            caller_id: caller_id.to_string(),
        });
    }
    let caller_s = caller_id.to_string();
    let outcome_s = outcome.to_string();
    let summary_s = summary.map(ToString::to_string);
    let delivery_s = delivery_outcome.map(|d| d.as_str().to_string());
    let (_, snap) = store.cas_task_transition_box(task_id, existing.owner_epoch, "task.closed", Box::new(move |_, _| {
        let mut m = BTreeMap::new();
        m.insert("closedBy".into(), Value::String(caller_s));
        m.insert("outcome".into(), Value::String(outcome_s));
        if let Some(s) = summary_s {
            m.insert("summary".into(), Value::String(s));
        }
        if let Some(ds) = delivery_s {
            m.insert("deliveryOutcome".into(), Value::String(ds));
        }
        m
    }))?;
    Ok(snap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_store::JsonlStore;

    #[test]
    fn enforces_three_tier_close_authority_cas_handoff_and_durable_archive_lineage() {
        let dir = std::env::temp_dir().join(format!("ha-task-ops-{}", Uuid::new_v4().simple()));
        let store = JsonlStore::new(&dir);
        let created = task_create_op(
            &store,
            TaskCreateInput {
                title: "Build module".into(),
                directive: "Implement X".into(),
                project_id: Some("p1".into()),
                bug_ids: vec!["BUG-p1-0001".into()],
                canonical_dispatch_kind: Some("debug".into()),
                creator_id: Some("p1:explicit".into()),
                initial_owner: Some("p1:implicit".into()),
                write_scope: vec!["src/a.rs".into()],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(created.owner_epoch, 1);
        assert_eq!(created.write_scope, vec!["src/a.rs"]);
        assert_eq!(created.bug_ids, vec!["BUG-p1-0001"]);
        assert_eq!(created.canonical_dispatch_kind.as_deref(), Some("debug"));

        // Executor cannot self-close (must return structured TASK_CLOSE_FORBIDDEN)
        let err = task_close_op(&store, &created.task_id, "p1:implicit", &[], "succeeded", None);
        assert!(matches!(
            err,
            Err(KernelError::TaskCloseForbidden { ref caller_id, .. }) if caller_id == "p1:implicit"
        ));

        // H2 negative invariant: committing a checkpoint outcome must NOT close the task or overwrite stage=Closed
        let _ = crate::checkpoint_op::commit_checkpoint(
            &store,
            &created.task_id,
            crate::checkpoint_op::CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "executor checkpoint".into(),
                turn_count: 1,
                compressed: None,
                recovery_state: None,
            },
        )
        .unwrap();
        let after_ckpt = store.rebuild_task_snapshot(&created.task_id).unwrap();
        assert_ne!(after_ckpt.stage, Some(TaskStage::Closed));

        // Handoff to creator then creator closes with structured DeliveryOutcome
        let handed = task_handoff_op(
            &store,
            &created.task_id,
            "p1:implicit",
            "p1:explicit",
            created.owner_epoch,
            TaskStage::ReadyForReview,
            Some("done"),
            None,
        )
        .unwrap();
        assert_eq!(handed.owner_epoch, 2);

        let closed = task_close_with_delivery_op(
            &store,
            &created.task_id,
            "p1:explicit",
            &[],
            "succeeded",
            Some("verified"),
            Some(DeliveryOutcome::VerifiedDelivered),
        )
        .unwrap();
        assert_eq!(closed.stage, Some(TaskStage::Closed));
        assert_eq!(closed.owner_epoch, 3);
        assert_eq!(closed.delivery_outcome, Some(DeliveryOutcome::VerifiedDelivered));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
