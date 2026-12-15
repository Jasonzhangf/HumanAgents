//! S2 Archive runtime Subject (`S2_ARCHIVE`, layer `L1Ledger`).
//!
//! Owns authoritative `Bug` / `Feature` creation, transition/close, and dispatch persistence.
//! Every write is adjudicated once by `ha_operators::subjects::s2_archive` (`S2_BUG_CREATE`,
//! `S2_BUG_TRANSITION`, `S2_BUG_DISPATCH`) before single-point persistence to `bugs.jsonl`.

use crate::{CreateTrustLevel, KernelRuntime};
use ha_operators::chip::TypedChip;
use ha_operators::fsm::bug_fsm_op::{
    is_bug_op_enabled, is_task_eligible_for_bug_delivery_evidence, BugDispatchReuseAction, BugOp,
};
use ha_operators::fsm::{format_agent_error, AgentErrorCode};
use ha_operators::review_op::AcceptanceConsumer;
use ha_operators::subjects::s2_archive::{
    run_bug_dispatch_with_plan, run_bug_transition_with_plan, BugCreateRequest,
    BugDispatchRequest, BugTransitionRequest, S2_BUG_CREATE,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    default_explicit_agent_for_project, BugKind, BugRecord, BugStatus, KernelError, TaskStage,
    TaskStatus, DEFAULT_GLOBAL_PROJECT_ID,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

/// Adjudicates a Bug/Feature create via `S2_BUG_CREATE` and persists `bug.created` under `alloc.lock`.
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
    let admitted = S2_BUG_CREATE
        .run(
            &(),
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

    let alloc_lock = rt.bugs_journal_path().with_extension("alloc.lock");
    let rec = rt.store.with_path_lock(&alloc_lock, || -> Result<BugRecord, KernelError> {
        let pid = admitted.project.as_str().to_string();
        let bug_id = rt.next_bug_id(&pid, &admitted.kind);
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let rec = BugRecord {
            bug_id,
            project_id: pid,
            kind: admitted.kind,
            title: admitted.title,
            description: admitted.description,
            status: BugStatus::Open,
            severity: Some(admitted.severity),
            source: source
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("agent")
                .to_string(),
            reopen_count: 0,
            reopened_at: None,
            discarded: false,
            tags: tags
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            evidence: evidence
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            linked_ticket_ids: Vec::new(),
            resolution: None,
            created_by: admitted.created_by,
            created_at: now.clone(),
            updated_at: now,
        };
        let obj = serde_json::to_value(&rec)?;
        let data: BTreeMap<String, Value> = obj
            .as_object()
            .cloned()
            .map(|m| m.into_iter().collect())
            .unwrap_or_default();
        rt.store.append(&rt.bugs_journal_path(), "bug.created", data)?;
        Ok(rec)
    })?;
    rt.broadcast_update("bug.created", json!({ "bug": rec }));
    Ok(rec)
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

    let closes_record = status.as_ref().is_some_and(|st| st.is_closed_like());
    let actor_tid = actor_task_id.map(str::trim).filter(|s| !s.is_empty());
    let proj_tasks = if closes_record && !discard {
        rt.list_tasks(Some(&existing.project_id))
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
        rt.list_structured_tickets(Some(&existing.project_id))
            .into_iter()
            .filter(|t| {
                !t.status.is_terminal()
                    && t.bug_ids
                        .iter()
                        .any(|b| b.eq_ignore_ascii_case(&existing.bug_id))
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
                    .any(|b| b.eq_ignore_ascii_case(&existing.bug_id))
        })
        .map(|t| t.snapshot.task_id.clone())
        .collect();
    let has_verified_delivery_after_reopen = if closes_record && !discard {
        proj_tasks.iter().map(|t| &t.snapshot).any(|s| {
            is_task_eligible_for_bug_delivery_evidence(
                s,
                &existing.bug_id,
                existing.reopened_at.as_deref(),
            ) && s.delivery_outcome.is_some_and(|outcome| {
                outcome.resolves_business_archive()
                    && rt
                        .evaluate_task_delivery_acceptance(
                            &s.task_id,
                            AcceptanceConsumer::TaskCloseSucceeded,
                            Some(outcome),
                        )
                        .is_allowed()
            })
        })
    } else {
        false
    };

    let (admitted, plan) = run_bug_transition_with_plan(BugTransitionRequest {
        existing: existing.clone(),
        target_status: status,
        discard,
        resolution: resolution.map(str::to_string),
        active_ticket_ids: active_tkt_ids,
        live_task_ids: live_ticketless,
        has_verified_delivery_after_reopen,
        from_zombie_ticket_reject: false,
    })
    .map_err(KernelError::Invalid)?;

    let mut data = BTreeMap::new();
    if plan.emit_status {
        data.insert("status".into(), json!(admitted.to));
    }
    KernelRuntime::insert_non_empty(&mut data, "note", note);
    KernelRuntime::insert_non_empty(&mut data, "evidence", evidence);
    if let Some(res) = &admitted.resolution {
        data.insert("resolution".into(), json!(res));
    }
    KernelRuntime::insert_non_empty(&mut data, "linkedTicketId", linked_ticket_id);
    if plan.closes_record {
        data.insert("discarded".into(), json!(plan.discard));
    }
    rt.append_bug_event_and_broadcast(existing, "bug.updated", data, updated_by)
}

/// Adjudicates one Bug/Feature dispatch via `S2_BUG_DISPATCH` under `dispatch.lock`
/// and creates/reuses the owning Task without synthesizing local Tickets.
pub fn dispatch_bug_via_chip(
    rt: &Arc<KernelRuntime>,
    bug_id: &str,
    actor: &str,
    to_implicit: bool,
) -> Result<Value, KernelError> {
    let lock = rt.bugs_journal_path().with_extension("dispatch.lock");
    rt.store.with_path_lock(&lock, || -> Result<Value, KernelError> {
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

        let (admitted, plan) = run_bug_dispatch_with_plan(BugDispatchRequest {
            bug: bug.clone(),
            to_implicit,
            has_active_ticket: ticket.is_some(),
            has_existing_open_task: existing.is_some(),
        })
        .map_err(KernelError::Invalid)?;

        let explicit = default_explicit_agent_for_project(&bug.project_id);
        let target = admitted.target_agent_key;
        let bug_ids = vec![admitted.bug.bug_id().to_string()];
        let kind = bug.kind.as_str();

        let (reused, task) = match plan.reuse_action {
            BugDispatchReuseAction::WakeExplicitForExistingTicket => {
                let ticket = ticket.as_ref().ok_or_else(|| {
                    KernelError::Invalid(
                        "BUG_DISPATCH_REUSE_TABLE active ticket fact disappeared".into(),
                    )
                })?;
                let task = rt.create_task(
                    TaskCreateInput {
                        title: ticket.title.clone(),
                        directive: format!(
                            "继续处理已有外部委托 {}。用 task.create 绑定 ticketId 和 bugIds 派发隐式执行任务，完成真实验收后按原委托交回。\n{}",
                            ticket.ticket_id,
                            rt.format_bugs_context_for_ticket(&bug_ids)
                        ),
                        project_id: Some(bug.project_id.clone()),
                        creator_id: Some(ticket.from_agent_key.clone()),
                        agent_key: Some(explicit.clone()),
                        task_kind: Some(plan.task_kind),
                        delivery_event_id: Some(format!(
                            "event:ticket_received:{}",
                            ticket.ticket_id
                        )),
                        ..Default::default()
                    },
                    true,
                    CreateTrustLevel::Internal,
                )?;
                return Ok(json!({
                    "bugId": bug.bug_id,
                    "ticketId": ticket.ticket_id,
                    "taskId": task.snapshot.task_id,
                    "projectId": bug.project_id,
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
                    "来自 Bug 中心的处理请求（{actor}）：请作为项目显式 Agent 接单 {}。用 task.create 将明确 taskKind=\"{kind}\" 与 bugIds=[\"{}\"] 交给独立隐式 Agent；保持本接单任务的父子关系，验收后正式关闭任务并更新业务档案。",
                    bug.bug_id, bug.bug_id
                );
                let task = rt.create_task(
                    TaskCreateInput {
                        title: format!("[{}] {}", bug.bug_id, bug.title),
                        directive: format!(
                            "{directive}\n\n{}",
                            rt.format_bugs_context_for_ticket(&bug_ids)
                        ),
                        project_id: Some(bug.project_id.clone()),
                        ticket_id: None,
                        bug_ids,
                        canonical_dispatch_kind: Some(plan.canonical_kind.to_string()),
                        creator_id: Some(actor.to_string()),
                        initial_owner: Some(target.clone()),
                        agent_key: Some(target),
                        workspace_cwd: rt.find_project_cwd(&bug.project_id),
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
                    "项目自动派单（{actor}）：处理 {}。在独立工作树完成根因修复、真实入口验证和独立审查，交回 {explicit} 验收。通过 task.close 与 bug.update 正式收口。",
                    bug.bug_id
                );
                let ticket_instruction = ticket
                    .as_ref()
                    .map(|t| {
                        format!(
                            "\n保留已有外部委托 {}，执行任务绑定该 ticketId，验收后按委托合同关闭该 Ticket。",
                            t.ticket_id,
                        )
                    })
                    .unwrap_or_default();
                let task = rt.create_task(
                    TaskCreateInput {
                        title: format!("[{}] {}", bug.bug_id, bug.title),
                        directive: format!(
                            "{directive}{ticket_instruction}\n\n{}",
                            rt.format_bugs_context_for_ticket(&bug_ids)
                        ),
                        project_id: Some(bug.project_id.clone()),
                        ticket_id: ticket.as_ref().map(|t| t.ticket_id.clone()),
                        bug_ids,
                        canonical_dispatch_kind: Some(plan.canonical_kind.to_string()),
                        creator_id: Some(explicit.clone()),
                        initial_owner: Some(target.clone()),
                        agent_key: Some(target),
                        workspace_cwd: rt.find_project_cwd(&bug.project_id),
                        task_kind: Some(plan.task_kind),
                        ..Default::default()
                    },
                    false,
                    CreateTrustLevel::Internal,
                )?;
                (false, task)
            }
        };

        let tid = &task.snapshot.task_id;
        if to_implicit && task.snapshot.ticket_id.is_some() {
            if let Some(ticket) = &ticket {
                rt.update_structured_ticket(
                    &ticket.ticket_id,
                    &explicit,
                    Some(ha_types::TicketStatus::InProgress),
                    Some(tid),
                    None,
                )?;
            }
        }
        if is_bug_op_enabled(bug.status, BugOp::StartProgress) {
            update_bug_via_chip(
                rt,
                &bug.bug_id,
                Some(BugStatus::InProgress),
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
            rt.enqueue_created_task_verified(tid, &explicit)?;
        }
        Ok(json!({
            "bugId": bug.bug_id,
            "taskId": tid,
            "ticketId": ticket.as_ref().map(|t| &t.ticket_id),
            "projectId": bug.project_id,
            "explicitAgent": explicit,
            "agentKey": task.snapshot.agent_key,
            "reused": reused,
        }))
    })
}
