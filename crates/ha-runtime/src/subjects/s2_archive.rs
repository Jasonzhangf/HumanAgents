//! S2 Archive runtime Subject (`S2_ARCHIVE`, layer `L1Ledger`).
//!
//! Owns authoritative `Bug` / `Feature` creation, transition/close, and dispatch persistence.
//! Every write is adjudicated once by `ha_operators::subjects::s2_archive` (`S2_BUG_CREATE`,
//! `S2_BUG_TRANSITION`, `S2_BUG_DISPATCH`) before single-point persistence to `bugs.jsonl`.

use crate::{CreateTrustLevel, KernelRuntime};
use ha_operators::fsm::bug_fsm_op::{
    is_bug_op_enabled, is_task_eligible_for_bug_delivery_evidence, BugDispatchReuseAction, BugOp,
};
use ha_operators::fsm::{format_agent_error, AgentErrorCode};
use ha_operators::review_op::AcceptanceConsumer;
use ha_operators::subjects::s5_terminal_review_plan::snapshot_has_file_changes_pure;
use ha_operators::subjects::s2_archive::{
    s2_bug_create, s2_bug_dispatch, s2_bug_transition, BugCreateRequest, BugDispatchRequest,
    BugTransitionRequest, DEFAULT_S2_BUG_CREATE_POLICY_TABLE, DEFAULT_S2_BUG_POLICY_TABLE,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    default_explicit_agent_for_project, BugArchiveRef, BugKind, BugRecord, BugStatus,
    DeliveryOutcome, KernelError, ProjectScopeId, TaskExecutionRef, TaskStage, TaskStatus,
    TicketCommitmentRef, DEFAULT_GLOBAL_PROJECT_ID,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

/// Adjudicates a Bug/Feature create via `s2_bug_create` and persists `bug.created` under `alloc.lock`.
#[allow(clippy::too_many_arguments)]
pub fn create_bug_via_chip(
    rt: &KernelRuntime,
    project_id: Option<&str>,
    kind: BugKind,
    title: &str,
    description: &str,
    severity: Option<&str>,
    source: Option<&str>,
    tags: Vec<String>,
    evidence: Vec<String>,
    created_by: &str,
) -> Result<BugRecord, KernelError> {
    let candidate_pid = project_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
    let project_exists =
        ha_types::is_global_project(candidate_pid) || rt.project_exists(candidate_pid);
    let admitted = s2_bug_create()
        .run(
            &DEFAULT_S2_BUG_CREATE_POLICY_TABLE,
            BugCreateRequest {
                project_id: project_id.map(str::to_string),
                project_exists,
                kind,
                title: title.to_string(),
                description: description.to_string(),
                severity: severity.map(str::to_string),
                created_by: created_by.to_string(),
            },
        )
        .map_err(KernelError::Invalid)?;

    rt.allocate_and_append_bug_created(admitted, source, tags, evidence)
}

/// Adjudicates a Bug/Feature transition/close via `S2_BUG_TRANSITION` (excluding `actor_task_id`
/// from self-blocking) and persists `bug.updated`.
#[allow(clippy::too_many_arguments)]
pub fn update_bug_via_chip(
    rt: &KernelRuntime,
    bug_id: &str,
    status: Option<BugStatus>,
    note: Option<&str>,
    evidence: Option<&str>,
    resolution: Option<&str>,
    linked_ticket_id: Option<&str>,
    discard: bool,
    actor_task_id: Option<&str>,
    updated_by: &str,
) -> Result<BugRecord, KernelError> {
    // Status writes are adjudicated against the journal's persisted state (`bugs.jsonl`).
    let Some(existing) = rt
        .list_bugs_raw(None, None, true)
        .into_iter()
        .find(|bug| bug.bug_id.eq_ignore_ascii_case(bug_id.trim()))
    else {
        return Err(KernelError::Invalid(format_agent_error(
            AgentErrorCode::ResourceNotFound,
            &format!("bug not found: {bug_id}"),
        )));
    };
    let project = ProjectScopeId::parse(&existing.project_id).map_err(KernelError::Invalid)?;
    let bug_ref = BugArchiveRef::new(&existing.bug_id, project).map_err(KernelError::Invalid)?;
    update_bug_with_existing_and_ref(
        rt,
        existing,
        &bug_ref,
        status,
        None,
        None,
        note,
        evidence,
        resolution,
        linked_ticket_id,
        discard,
        actor_task_id,
        updated_by,
    )
}

/// Typed `BugArchiveRef` entrypoint for `S2_BUG_TRANSITION` used by internal S2/S3 ledger callers.
#[allow(clippy::too_many_arguments)]
pub(crate) fn update_bug_via_chip_ref(
    rt: &KernelRuntime,
    bug: &BugArchiveRef,
    status: Option<BugStatus>,
    title: Option<&str>,
    description: Option<&str>,
    note: Option<&str>,
    evidence: Option<&str>,
    resolution: Option<&str>,
    linked_ticket: Option<&TicketCommitmentRef>,
    discard: bool,
    actor_task: Option<&TaskExecutionRef>,
    updated_by: &str,
) -> Result<BugRecord, KernelError> {
    let Some(existing) = rt.get_bug_by_ref(bug) else {
        return Err(KernelError::Invalid(format_agent_error(
            AgentErrorCode::ResourceNotFound,
            &format!("bug not found: {bug}"),
        )));
    };
    update_bug_with_existing_and_ref(
        rt,
        existing,
        bug,
        status,
        title,
        description,
        note,
        evidence,
        resolution,
        linked_ticket.map(TicketCommitmentRef::as_str),
        discard,
        actor_task.map(TaskExecutionRef::as_str),
        updated_by,
    )
}

#[allow(clippy::too_many_arguments)]
fn update_bug_with_existing_and_ref(
    rt: &KernelRuntime,
    existing: BugRecord,
    bug_ref: &BugArchiveRef,
    status: Option<BugStatus>,
    title: Option<&str>,
    description: Option<&str>,
    note: Option<&str>,
    evidence: Option<&str>,
    resolution: Option<&str>,
    linked_ticket_id: Option<&str>,
    discard: bool,
    actor_task_id: Option<&str>,
    updated_by: &str,
) -> Result<BugRecord, KernelError> {
    let closes_record = status.as_ref().is_some_and(|st| st.is_closed_like());
    let actor_tid = actor_task_id.map(str::trim).filter(|s| !s.is_empty());
    let proj_tasks = if closes_record && !discard {
        rt.list_tasks(Some(bug_ref.project().as_str()))
    } else {
        Vec::new()
    };
    // Exclude the calling `actor_task_id` itself so a task closing its own Bug with
    // verified delivery does not self-block; OTHER distinct in-flight tasks still block.
    let live_task_ids: HashSet<String> = proj_tasks
        .iter()
        .filter(|t| {
            actor_tid != Some(t.snapshot.task_id.as_str())
                && !t.snapshot.archived
                && t.snapshot.stage != Some(TaskStage::Closed)
                && t.snapshot.status.is_in_flight()
                && t.snapshot.status != TaskStatus::ReadyForReview
        })
        .map(|t| t.snapshot.task_id.clone())
        .collect();
    let active_tkt_ids: Vec<String> = if closes_record && !discard {
        rt.list_structured_tickets_by_scope(Some(bug_ref.project()))
            .into_iter()
            .filter(|t| {
                !t.status.is_terminal()
                    && t.bug_ids
                        .iter()
                        .any(|b| b.eq_ignore_ascii_case(bug_ref.bug_id()))
                    && t.linked_task_id
                        .as_deref()
                        .is_some_and(|ltid| live_task_ids.contains(ltid))
            })
            .map(|t| t.ticket_id)
            .collect()
    } else {
        Vec::new()
    };
    let live_ticketless: Vec<String> = proj_tasks
        .iter()
        .filter(|t| {
            actor_tid != Some(t.snapshot.task_id.as_str())
                && !t.snapshot.archived
                && t.snapshot.stage != Some(TaskStage::Closed)
                && !KernelRuntime::is_shared_main_session_task(&t.snapshot)
                && t.snapshot.status.is_in_flight()
                && t.snapshot.status != TaskStatus::ReadyForReview
                && t.snapshot
                    .bug_ids
                    .iter()
                    .any(|b| b.eq_ignore_ascii_case(bug_ref.bug_id()))
        })
        .map(|t| t.snapshot.task_id.clone())
        .collect();
    let (has_verified_delivery_after_reopen, has_unverified_code_delivery) = if closes_record
        && !discard
    {
        let mut verified = false;
        let mut unverified_code = false;
        for s in proj_tasks.iter().map(|t| &t.snapshot) {
            if s.archived
                || !s
                    .bug_ids
                    .iter()
                    .any(|b| b.eq_ignore_ascii_case(bug_ref.bug_id()))
            {
                continue;
            }
            let eligible_for_evidence = is_task_eligible_for_bug_delivery_evidence(
                s,
                bug_ref.bug_id(),
                existing.reopened_at.as_deref(),
            );
            let is_verified = eligible_for_evidence
                && s.delivery_outcome.is_some_and(|outcome| {
                    outcome.resolves_business_archive()
                        && rt
                            .evaluate_task_delivery_acceptance(
                                &s.task_id,
                                AcceptanceConsumer::TaskCloseSucceeded,
                                Some(outcome),
                            )
                            .is_allowed()
                });
            if is_verified {
                verified = true;
            } else if snapshot_has_file_changes_pure(s)
                || matches!(
                    s.delivery_outcome,
                    Some(
                        DeliveryOutcome::PlanProposed
                            | DeliveryOutcome::ExecutedPendingReview
                            | DeliveryOutcome::Rejected
                    )
                )
            {
                unverified_code = true;
            }
        }
        (verified, unverified_code)
    } else {
        (false, false)
    };

    let (admitted, plan) = s2_bug_transition()
        .run(
            &DEFAULT_S2_BUG_POLICY_TABLE,
            BugTransitionRequest {
                existing: &existing,
                target_status: status,
                discard,
                resolution,
                active_ticket_ids: &active_tkt_ids,
                live_task_ids: &live_ticketless,
                has_verified_delivery_after_reopen,
                has_unverified_code_delivery,
                from_zombie_ticket_reject: false,
            },
        )
        .map_err(KernelError::Invalid)?;

    let mut data = BTreeMap::new();
    if plan.emit_status {
        data.insert("status".into(), json!(admitted.to));
    }
    KernelRuntime::insert_non_empty(&mut data, "title", title);
    KernelRuntime::insert_non_empty(&mut data, "description", description);
    KernelRuntime::insert_non_empty(&mut data, "note", note);
    KernelRuntime::insert_non_empty(&mut data, "evidence", evidence);
    if let Some(res) = &admitted.resolution {
        data.insert("resolution".into(), json!(res));
    }
    KernelRuntime::insert_non_empty(&mut data, "linkedTicketId", linked_ticket_id);
    if plan.closes_record {
        data.insert("discarded".into(), json!(plan.discard));
    }
    rt.append_bug_event_and_broadcast(&admitted.bug, "bug.updated", data, updated_by)
}

/// Adjudicates one Bug/Feature dispatch via `S2_BUG_DISPATCH` under `dispatch.lock`
/// and creates/reuses the owning Task without synthesizing local Tickets.
pub fn dispatch_bug_via_chip(
    rt: &Arc<KernelRuntime>,
    bug_id: &str,
    actor: &str,
    to_implicit: bool,
) -> Result<Value, KernelError> {
    rt.with_bug_dispatch_lock(|| -> Result<Value, KernelError> {
        let bug = rt
            .get_bug(bug_id)
            .ok_or_else(|| KernelError::Invalid(format!("未找到 Bug：{bug_id}")))?;
        let ticket = rt.find_active_ticket_for_bug(&bug.project_id, &bug.bug_id);
        let existing = rt.list_tasks(Some(&bug.project_id)).into_iter().find(|t| {
            let s = &t.snapshot;
            !s.archived
                && s.stage != Some(TaskStage::Closed)
                && s.task_category.is_standard()
                && s.subagent_role.is_none()
                && (s
                    .bug_ids
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(&bug.bug_id))
                    || ticket
                        .as_ref()
                        .is_some_and(|tk| tk.linked_task_id.as_deref() == Some(&s.task_id)))
        });

        let (admitted, plan) = s2_bug_dispatch()
            .run(
                &DEFAULT_S2_BUG_POLICY_TABLE,
                BugDispatchRequest {
                    existing: &bug,
                    to_implicit,
                    has_active_ticket: ticket.is_some(),
                    has_existing_open_task: existing.is_some(),
                },
            )
            .map_err(KernelError::Invalid)?;

        let bug_ref = admitted.bug;
        let project_ref = bug_ref.project();
        let explicit = default_explicit_agent_for_project(project_ref.as_str());
        let target = admitted.target_agent_key;
        let ticket_ref = ticket
            .as_ref()
            .map(|t| TicketCommitmentRef::new(&t.ticket_id, project_ref.clone()))
            .transpose()
            .map_err(KernelError::Invalid)?;
        let bug_context = rt.format_bugs_context_for_refs(std::slice::from_ref(&bug_ref));
        let bug_ids = vec![bug_ref.to_string()];
        let kind = bug.kind.as_str();

        let (reused, task) = match plan.reuse_action {
            BugDispatchReuseAction::WakeExplicitForExistingTicket => {
                let ticket = ticket.as_ref().ok_or_else(|| {
                    KernelError::Invalid(
                        "BUG_DISPATCH_REUSE_TABLE active ticket fact disappeared".into(),
                    )
                })?;
                let tkt_ref = ticket_ref.as_ref().ok_or_else(|| {
                    KernelError::Invalid("active ticket commitment ref missing".into())
                })?;
                let task = rt.create_task(
                    TaskCreateInput {
                        title: ticket.title.clone(),
                        directive: format!(
                            "继续处理已有外部委托 {tkt_ref}。用 task.create 绑定 ticketId 和 bugIds 派发隐式执行任务，完成真实验收后按原委托交回。\n{bug_context}"
                        ),
                        project_id: Some(project_ref.to_string()),
                        creator_id: Some(ticket.from_agent_key.clone()),
                        agent_key: Some(explicit.clone()),
                        task_kind: Some(plan.task_kind),
                        delivery_event_id: Some(format!("event:ticket_received:{tkt_ref}")),
                        ..Default::default()
                    },
                    true,
                    CreateTrustLevel::Internal,
                )?;
                return Ok(json!({
                    "bugId": bug_ref,
                    "ticketId": tkt_ref,
                    "taskId": task.snapshot.task_id,
                    "projectId": project_ref,
                    "explicitAgent": explicit,
                    "reused": true
                }));
            }
            BugDispatchReuseAction::ReuseExistingTask => {
                let task = existing.ok_or_else(|| {
                    KernelError::Invalid(
                        "BUG_DISPATCH_REUSE_TABLE open task fact disappeared".into(),
                    )
                })?;
                (true, task)
            }
            BugDispatchReuseAction::CreateExplicitIntakeTask => {
                let directive = format!(
                    "来自 Bug 中心的处理请求（{actor}）：请作为项目显式 Agent 接单 {bug_ref}。用 task.create 将明确 taskKind=\"{kind}\" 与 bugIds=[\"{bug_ref}\"] 交给独立隐式 Agent；保持本接单任务的父子关系，验收后正式关闭任务并更新业务档案。"
                );
                let task = rt.create_task(
                    TaskCreateInput {
                        title: format!("[{bug_ref}] {}", bug.title),
                        directive: format!("{directive}\n\n{bug_context}"),
                        project_id: Some(project_ref.to_string()),
                        ticket_id: None,
                        bug_ids,
                        canonical_dispatch_kind: Some(plan.canonical_kind.to_string()),
                        creator_id: Some(actor.to_string()),
                        initial_owner: Some(target.clone()),
                        agent_key: Some(target),
                        workspace_cwd: rt.find_project_cwd(project_ref.as_str()),
                        task_kind: Some(plan.task_kind),
                        ..Default::default()
                    },
                    false,
                    CreateTrustLevel::Internal,
                )?;
                (false, task)
            }
            BugDispatchReuseAction::CreateImplicitExecutionTask => {
                let directive = format!(
                    "项目自动派单（{actor}）：处理 {bug_ref}。在独立工作树完成根因修复、真实入口验证和独立审查，交回 {explicit} 验收。通过 task.close 与 bug.update 正式收口。"
                );
                let ticket_instruction = ticket_ref
                    .as_ref()
                    .map(|tkt| {
                        format!(
                            "\n保留已有外部委托 {tkt}，执行任务绑定该 ticketId，验收后按委托合同关闭该 Ticket。"
                        )
                    })
                    .unwrap_or_default();
                let task = rt.create_task(
                    TaskCreateInput {
                        title: format!("[{bug_ref}] {}", bug.title),
                        directive: format!("{directive}{ticket_instruction}\n\n{bug_context}"),
                        project_id: Some(project_ref.to_string()),
                        ticket_id: ticket_ref.as_ref().map(ToString::to_string),
                        bug_ids,
                        canonical_dispatch_kind: Some(plan.canonical_kind.to_string()),
                        creator_id: Some(explicit.clone()),
                        initial_owner: Some(target.clone()),
                        agent_key: Some(target),
                        workspace_cwd: rt.find_project_cwd(project_ref.as_str()),
                        task_kind: Some(plan.task_kind),
                        ..Default::default()
                    },
                    false,
                    CreateTrustLevel::Internal,
                )?;
                (false, task)
            }
        };

        let task_ref = TaskExecutionRef::new(&task.snapshot.task_id, Some(project_ref.clone()))
            .map_err(KernelError::Invalid)?;
        if to_implicit && task.snapshot.ticket_id.is_some() {
            if let Some(ref tkt_ref) = ticket_ref {
                rt.update_structured_ticket_by_ref(
                    tkt_ref,
                    &explicit,
                    Some(ha_types::TicketStatus::InProgress),
                    Some(&task_ref),
                    None,
                )?;
            }
        }
        if is_bug_op_enabled(bug.status, BugOp::StartProgress) {
            update_bug_via_chip_ref(
                rt,
                &bug_ref,
                Some(BugStatus::InProgress),
                None,
                None,
                None,
                None,
                None,
                None,
                false,
                None,
                actor,
            )?;
        }
        if task.snapshot.status == TaskStatus::Created {
            rt.enqueue_created_task_verified(task_ref.as_str(), &explicit)?;
        }
        Ok(json!({
            "bugId": bug_ref,
            "taskId": task_ref,
            "ticketId": ticket_ref,
            "projectId": project_ref,
            "explicitAgent": explicit,
            "agentKey": task.snapshot.agent_key,
            "reused": reused,
        }))
    })
}
