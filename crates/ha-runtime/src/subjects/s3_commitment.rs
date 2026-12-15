//! S3 Commitment runtime Subject (`S3_COMMITMENT`, layer `L1Ledger`).
//!
//! Owns cross-principal `Ticket` creation, delegation reuse, and settlement against
//! `tickets.jsonl`. All pure admission, reuse, delivery acceptance, and FSM transition
//! rules execute through `ha_operators::subjects::s3_commitment::{S3_TICKET_DISPATCH,
//! S3_TICKET_SETTLEMENT}`.

use crate::CreateTrustLevel;
use crate::KernelRuntime;
use ha_operators::chip::TypedChip;
use ha_operators::fsm::ticket_fsm_op::{
    classify_ticket_delegation_identity, ExistingTicketCommitmentState, TicketDelegationIdentity,
    TicketReuseDelegationAction,
};
use ha_operators::fsm::{
    build_collab_delivery_event_id, format_agent_error, lookup_task_dispatch_policy,
    resolve_role_profile_id, AgentErrorCode, DispatchBugFact, SwarmDispatchAdmissionRow,
    TicketParentInheritAction, TicketParentInheritFacts,
};
use ha_operators::review_op::AcceptanceConsumer;
use ha_operators::subjects::s3_commitment::{
    TicketDelegationContext, TicketDelegationRequest, TicketDispatchRequest,
    TicketKindArchiveFacts, TicketSettlementRequest, S3_TICKET_DISPATCH, S3_TICKET_SETTLEMENT,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    canonical_project_id, default_explicit_agent_for_project, project_id_from_agent_key,
    ConsoleAgentRole, DeliveryOutcome, KernelError, RemoteTicketOrigin, TaskCategory, TaskStage,
    TaskStatus, TicketCreationResult, TicketRecord, TicketStatus,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

fn collect_bug_facts(
    rt: &KernelRuntime,
    raw_bug_ids: &[String],
) -> (Vec<DispatchBugFact>, Vec<String>) {
    let mut cleaned: Vec<String> = Vec::new();
    let mut resolved_facts: Vec<DispatchBugFact> = Vec::new();
    let mut missing_ids: Vec<String> = Vec::new();
    for raw in raw_bug_ids {
        let s = raw.trim();
        if !s.is_empty() && !cleaned.iter().any(|x| x.eq_ignore_ascii_case(s)) {
            cleaned.push(s.to_string());
            match rt.get_bug(s) {
                Some(b) => resolved_facts.push(DispatchBugFact {
                    bug_id: b.bug_id,
                    project_id: b.project_id,
                    kind: b.kind,
                    is_closed_like: b.status.is_closed_like(),
                }),
                None => missing_ids.push(s.to_string()),
            }
        }
    }
    (resolved_facts, missing_ids)
}

/// Authoritative S3 runtime Ticket creation / delegation-reuse entrypoint backed by
/// `S3_TICKET_DISPATCH`. Returns `TicketCreationResult::Created` ONLY when a brand-new
/// Ticket was persisted to `tickets.jsonl`.
#[allow(clippy::too_many_arguments)]
pub fn create_ticket_via_chip(
    rt: &Arc<KernelRuntime>,
    target_proj: &str,
    kind: &str,
    title: &str,
    description: &str,
    requested_assignee: Option<&str>,
    from_agent_key: &str,
    from_task_id: Option<&str>,
    bug_ids: &[String],
    remote_origin: Option<RemoteTicketOrigin>,
    suppress_explicit_wakeup: bool,
    pre_admitted: Option<(&'static SwarmDispatchAdmissionRow, Vec<String>)>,
) -> Result<TicketCreationResult, KernelError> {
    if let Some(origin) = remote_origin.as_ref() {
        if let Some(existing) = rt.list_structured_tickets(None).into_iter().find(|t| {
            t.remote_origin.as_ref().is_some_and(|o| {
                o.node_id == origin.node_id && o.origin_ticket_id == origin.origin_ticket_id
            })
        }) {
            if existing.project_id != target_proj
                || existing.kind != kind
                || existing.title != title
                || existing.description != description
                || existing.bug_ids != bug_ids
            {
                return Err(KernelError::Invalid(
                    "remote Ticket replay changed original delegation".into(),
                ));
            }
            if !existing.status.is_terminal() {
                rt.link_bugs_to_ticket_and_advance(
                    &existing.bug_ids,
                    &existing.ticket_id,
                    from_agent_key,
                )?;
                if !suppress_explicit_wakeup {
                    rt.wake_structured_ticket_receiver(&existing)?;
                }
            }
            return Ok(TicketCreationResult::Reused(existing));
        }
    }

    if !target_proj.trim().is_empty() && !rt.project_exists(target_proj) {
        return Err(KernelError::Invalid(format_agent_error(
            AgentErrorCode::ResourceNotFound,
            &format!("目标项目不存在：{target_proj}，无法创建 Ticket"),
        )));
    }

    let (kind_archive, single_bug_needle) = match pre_admitted {
        Some((admission, validated_bug_ids)) => {
            let needle = (validated_bug_ids.len() == 1).then(|| validated_bug_ids[0].clone());
            (
                TicketKindArchiveFacts::PreAdmitted {
                    admission,
                    validated_bug_ids,
                },
                needle,
            )
        }
        None => {
            let (resolved_bug_facts, missing_bug_ids) = collect_bug_facts(rt, bug_ids);
            let needle = (resolved_bug_facts.len() == 1 && missing_bug_ids.is_empty())
                .then(|| resolved_bug_facts[0].bug_id.clone());
            (
                TicketKindArchiveFacts::Raw {
                    raw_kind: kind.to_string(),
                    resolved_bug_facts,
                    missing_bug_ids,
                },
                needle,
            )
        }
    };

    let (existing_commitment, existing_tkt_opt) = if let Some(ref needle) = single_bug_needle {
        let bug_tickets: Vec<TicketRecord> = rt
            .list_structured_tickets(Some(target_proj))
            .into_iter()
            .filter(|t| t.bug_ids.iter().any(|b| b.eq_ignore_ascii_case(needle)))
            .collect();
        let active_tickets: Vec<TicketRecord> = bug_tickets
            .iter()
            .filter(|t| !t.status.is_terminal())
            .cloned()
            .collect();
        if let Some(same) = active_tickets.iter().find(|t| {
            classify_ticket_delegation_identity(
                &t.from_agent_key,
                t.remote_origin.as_ref(),
                from_agent_key,
                remote_origin.as_ref(),
            ) == TicketDelegationIdentity::SameCrossProjectDelegation
        }) {
            (ExistingTicketCommitmentState::Active, Some(same.clone()))
        } else if let Some(remote_conflict) = active_tickets.iter().find(|t| {
            classify_ticket_delegation_identity(
                &t.from_agent_key,
                t.remote_origin.as_ref(),
                from_agent_key,
                remote_origin.as_ref(),
            ) == TicketDelegationIdentity::DistinctRemoteDelegation
        }) {
            (
                ExistingTicketCommitmentState::Active,
                Some(remote_conflict.clone()),
            )
        } else if let Some(other_local) = active_tickets.into_iter().next() {
            (ExistingTicketCommitmentState::Active, Some(other_local))
        } else if !bug_tickets.is_empty() {
            (ExistingTicketCommitmentState::Terminated, None)
        } else {
            (ExistingTicketCommitmentState::None, None)
        }
    } else {
        (ExistingTicketCommitmentState::None, None)
    };

    let caller_proj = project_id_from_agent_key(from_agent_key);
    let is_cross_project = !target_proj.trim().is_empty()
        && canonical_project_id(target_proj) != caller_proj;
    let caller_dispatch = lookup_task_dispatch_policy(resolve_role_profile_id(
        ConsoleAgentRole::from_agent_key(from_agent_key),
        None,
        false,
        false,
    ));
    let inherited_parent_ticket = from_task_id
        .and_then(|tid| rt.get_task(tid))
        .and_then(|t| t.snapshot.ticket_id);
    let parent_meta = inherited_parent_ticket
        .as_deref()
        .and_then(|pt| rt.get_structured_ticket(pt));

    let delegation_ctx = TicketDelegationContext {
        existing_commitment,
        existing_ticket_kind: existing_tkt_opt.as_ref().map(|t| t.kind.clone()),
        existing_from_agent_key: existing_tkt_opt
            .as_ref()
            .map(|t| t.from_agent_key.clone()),
        existing_remote_origin: existing_tkt_opt
            .as_ref()
            .and_then(|t| t.remote_origin.clone()),
        incoming_remote_origin: remote_origin.clone(),
        parent_ticket_facts: TicketParentInheritFacts {
            has_inherited_parent: parent_meta.is_some(),
            parent_is_active: parent_meta
                .as_ref()
                .map(|p| !p.status.is_terminal())
                .unwrap_or(false),
            parent_same_target_project: parent_meta
                .as_ref()
                .map(|p| p.project_id == target_proj)
                .unwrap_or(false),
            is_cross_project,
            can_forward_cross_project_parent: caller_dispatch
                .can_forward_cross_project_parent_ticket,
        },
    };

    let req = TicketDispatchRequest::new(
        target_proj,
        from_agent_key,
        requested_assignee,
        title,
        description,
        kind_archive,
    );
    let plan = S3_TICKET_DISPATCH
        .run(
            &(),
            TicketDelegationRequest {
                request: req,
                delegation: delegation_ctx,
            },
        )
        .map_err(KernelError::Invalid)?;

    let normalized_bug_ids: Vec<String> = plan
        .dispatch
        .bugs
        .iter()
        .map(|b| b.bug_id().to_string())
        .collect();

    match plan.reuse_action {
        TicketReuseDelegationAction::RejectDistinctDelegation => Err(KernelError::Invalid(
            "Bug already has an active Ticket for a different delegation".into(),
        )),
        TicketReuseDelegationAction::ReuseKeepKind
        | TicketReuseDelegationAction::ReuseUpgradeKind => {
            let mut existing_tkt = existing_tkt_opt.ok_or_else(|| {
                KernelError::Invalid("TICKET_REUSE_DELEGATION_TABLE reuse fact disappeared".into())
            })?;
            if plan.reuse_action == TicketReuseDelegationAction::ReuseUpgradeKind {
                let mut up = BTreeMap::new();
                up.insert(
                    "ticketId".into(),
                    Value::String(existing_tkt.ticket_id.clone()),
                );
                up.insert("kind".into(), Value::String(plan.dispatch.kind.clone()));
                up.insert(
                    "updatedBy".into(),
                    Value::String(plan.dispatch.from_agent_key.clone()),
                );
                rt.store
                    .append(&rt.tickets_journal_path(), "ticket.updated", up)?;
                existing_tkt.kind = plan.dispatch.kind.clone();
                rt.broadcast_update(
                    "ticket.updated",
                    json!({
                        "ticketId": existing_tkt.ticket_id,
                        "kind": existing_tkt.kind,
                        "upgradedFromLightweight": true,
                    }),
                );
            }
            if let Some(first_bug) = normalized_bug_ids.first() {
                if let Some(existing_bug) = rt.get_bug(first_bug) {
                    if ha_operators::fsm::is_bug_op_enabled(
                        existing_bug.status,
                        ha_operators::fsm::BugOp::StartProgress,
                    ) {
                        rt.update_bug(
                            &existing_bug.bug_id,
                            Some(ha_types::BugStatus::InProgress),
                            None,
                            None,
                            None,
                            Some(&existing_tkt.ticket_id),
                            &plan.dispatch.from_agent_key,
                        )?;
                    }
                }
            }
            if is_cross_project && !suppress_explicit_wakeup {
                let target_explicit =
                    default_explicit_agent_for_project(plan.dispatch.project.as_str());
                let target_cwd = rt.find_project_cwd(plan.dispatch.project.as_str());
                let bug_context_block = rt.format_bugs_context_for_ticket(&normalized_bug_ids);
                let existing_id = existing_tkt.ticket_id.clone();
                let resume_directive = format!(
                    "[续办已有持久化 Ticket {existing_id} · 来自 {}]\n类型：{}\n标题：{}\n详情：{}{bug_context_block}\n\n该 Bug 已存在未关闭的持久化 Ticket（{existing_id}），请直接沿用此工单继续推进（严禁新建重复单据）：\n1. 若尚未派发独立隐式执行任务，请立即调用 task.create(ticketId=\"{existing_id}\", ...) 派发执行；\n2. 完成后调用 ticket.resolve(ticketId=\"{existing_id}\", resolution=\"...\") 或 ticket.reject(ticketId=\"{existing_id}\", reason=\"...\") 收口。",
                    plan.dispatch.from_agent_key,
                    existing_tkt.kind,
                    existing_tkt.title,
                    plan.dispatch.description
                );
                rt.create_task(
                    TaskCreateInput {
                        title: format!("续办 Ticket [{existing_id}] {}", existing_tkt.title),
                        directive: resume_directive,
                        project_id: Some(plan.dispatch.project.as_str().to_string()),
                        parent_task_id: None,
                        ticket_id: Some(existing_id),
                        creator_id: Some(plan.dispatch.from_agent_key.clone()),
                        initial_owner: Some(target_explicit.clone()),
                        agent_key: Some(target_explicit),
                        workspace_cwd: target_cwd,
                        task_kind: Some(plan.default_task_kind),
                        delivery_event_id: Some(format!(
                            "event:ticket_received:{}",
                            existing_tkt.ticket_id
                        )),
                        bug_ids: normalized_bug_ids,
                        ..Default::default()
                    },
                    true,
                    CreateTrustLevel::Internal,
                )?;
            }
            Ok(TicketCreationResult::Reused(existing_tkt))
        }
        TicketReuseDelegationAction::MintNew => {
            let effective_parent_ticket = match plan.parent_action {
                TicketParentInheritAction::Inherit => inherited_parent_ticket,
                TicketParentInheritAction::ClearToRoot => None,
            };
            // Atomic Ticket Allocation & Write-Before-Dispatch Law.
            let alloc_lock = rt.tickets_journal_path().with_extension("alloc.lock");
            let rec = rt
                .store
                .with_path_lock(&alloc_lock, || -> Result<TicketRecord, KernelError> {
                    let now =
                        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                    let ticket_id = match effective_parent_ticket.as_deref() {
                        Some(pt) if !pt.trim().is_empty() => rt.next_sub_ticket_id(pt),
                        _ => rt.next_root_ticket_id(&plan.dispatch.from_agent_key),
                    };
                    let rec = TicketRecord {
                        ticket_id,
                        parent_ticket_id: effective_parent_ticket.clone(),
                        project_id: plan.dispatch.project.as_str().to_string(),
                        kind: plan.dispatch.kind.clone(),
                        title: plan.dispatch.title.clone(),
                        description: plan.dispatch.description.clone(),
                        status: TicketStatus::Open,
                        assignee_agent_key: plan.dispatch.assignee_agent_key.clone(),
                        from_agent_key: plan.dispatch.from_agent_key.clone(),
                        from_project_id: if caller_proj.is_empty() {
                            None
                        } else {
                            Some(caller_proj.to_string())
                        },
                        from_task_id: from_task_id.map(ToString::to_string),
                        linked_task_id: None,
                        remote_origin: remote_origin.clone(),
                        bug_ids: normalized_bug_ids.clone(),
                        review_receipts: Vec::new(),
                        summary: None,
                        resolution: None,
                        remote_delivery_outcome: None,
                        remote_report_idempotency_key: None,
                        remote_report_summary: None,
                        remote_delivery_proof: None,
                        created_at: now.clone(),
                        updated_at: now,
                    };
                    let obj = serde_json::to_value(&rec)?;
                    let data: BTreeMap<String, Value> = obj
                        .as_object()
                        .cloned()
                        .map(|m| m.into_iter().collect())
                        .unwrap_or_default();
                    rt.store
                        .append(&rt.tickets_journal_path(), "ticket.created", data)?;
                    Ok(rec)
                })?;

            rt.link_bugs_to_ticket_and_advance(
                &normalized_bug_ids,
                &rec.ticket_id,
                &plan.dispatch.from_agent_key,
            )?;

            if is_cross_project && !suppress_explicit_wakeup {
                rt.wake_structured_ticket_receiver(&rec)?;
            }

            rt.broadcast_update("ticket.created", json!({ "ticket": rec }));
            Ok(TicketCreationResult::Created(rec))
        }
    }
}

/// Authoritative S3 runtime Ticket settlement (`resolve` / `reject`) backed by
/// `S3_TICKET_SETTLEMENT`, with single-point persistence to `tickets.jsonl`.
#[allow(clippy::too_many_arguments)]
pub fn settle_ticket_via_chip(
    rt: &Arc<KernelRuntime>,
    ticket_id: &str,
    actor: &str,
    rejected: bool,
    resolution: &str,
    explicit_outcome: Option<DeliveryOutcome>,
    emit_callback: bool,
    remote_report_idempotency_key: Option<&str>,
) -> Result<TicketRecord, KernelError> {
    let existing = rt.get_structured_ticket(ticket_id).ok_or_else(|| {
        KernelError::Invalid(format_agent_error(
            AgentErrorCode::ResourceNotFound,
            &format!("unknown ticket: {ticket_id}"),
        ))
    })?;

    let (
        delivery_outcome,
        acceptance_verdict,
        has_other_active_ticket,
        has_unclosed_live_tasks,
        has_unresolved_linked_bug,
    ) = if !rejected {
        let all_tasks = rt.list_tasks(None);
        let linked_tid_ref = existing.linked_task_id.as_deref();
        let has_unclosed = all_tasks.iter().any(|t| {
            !t.snapshot.archived
                && t.snapshot.stage != Some(TaskStage::Closed)
                && !KernelRuntime::is_shared_main_session_task(&t.snapshot)
                && t.snapshot.ticket_id.as_deref() == Some(ticket_id)
                && linked_tid_ref != Some(t.snapshot.task_id.as_str())
                && !(t.snapshot.subagent_role.is_none()
                    && t.snapshot.agent_key.as_deref() == Some(actor))
                && t.snapshot.status.is_in_flight()
                && t.snapshot.status != TaskStatus::ReadyForReview
        });
        let all_tickets = rt.list_structured_tickets(Some(&existing.project_id));
        let has_other_active = all_tickets.iter().any(|t| {
            t.ticket_id != ticket_id
                && matches!(
                    t.status,
                    TicketStatus::Open | TicketStatus::Triaged | TicketStatus::InProgress
                )
                && ((!existing.bug_ids.is_empty()
                    && t.bug_ids.iter().any(|b| {
                        existing
                            .bug_ids
                            .iter()
                            .any(|eb| eb.eq_ignore_ascii_case(b))
                    }))
                    || (existing.parent_ticket_id.is_some()
                        && t.parent_ticket_id == existing.parent_ticket_id))
        });
        let consumer = if actor == "system:reconcile" {
            AcceptanceConsumer::SystemReconcile
        } else {
            AcceptanceConsumer::TicketResolve
        };
        let acceptance =
            rt.evaluate_ticket_delivery_acceptance(&existing, consumer, explicit_outcome);
        let outcome = rt.ticket_delivery_outcome(&existing, explicit_outcome);
        let has_unresolved_bug = if !existing.bug_ids.is_empty() && actor != "system:reconcile" {
            let proj_bugs = rt.list_bugs(Some(&existing.project_id), None, true);
            existing.bug_ids.iter().any(|bid| {
                proj_bugs.iter().any(|b| {
                    b.bug_id.eq_ignore_ascii_case(bid)
                        && !matches!(
                            b.status,
                            ha_types::BugStatus::Resolved | ha_types::BugStatus::Closed
                        )
                })
            })
        } else {
            false
        };
        (
            outcome,
            Some(acceptance),
            has_other_active,
            has_unclosed,
            has_unresolved_bug,
        )
    } else {
        (Ok(DeliveryOutcome::Rejected), None, false, false, false)
    };

    let req = TicketSettlementRequest {
        ticket: existing.clone(),
        actor: actor.to_string(),
        rejected,
        resolution: resolution.to_string(),
        remote_report_idempotency_key: remote_report_idempotency_key.map(str::to_string),
        delivery_outcome,
        acceptance_verdict,
        has_other_active_ticket,
        has_unclosed_live_tasks,
        has_unresolved_linked_bug,
    };
    let admitted = S3_TICKET_SETTLEMENT
        .run(&(), req)
        .map_err(KernelError::Invalid)?;

    let settled_rejected = admitted.to == TicketStatus::Rejected;
    let trimmed_res = admitted.resolution.as_deref().unwrap_or("");
    let kind = if settled_rejected {
        "ticket.rejected"
    } else {
        "ticket.resolved"
    };
    let mut data = BTreeMap::new();
    data.insert(
        "ticketId".into(),
        Value::String(admitted.ticket.ticket_id().to_string()),
    );
    data.insert("actor".into(), Value::String(actor.to_string()));
    data.insert("summary".into(), Value::String(trimmed_res.to_string()));
    data.insert(
        if settled_rejected {
            "reason"
        } else {
            "resolution"
        }
        .into(),
        Value::String(trimmed_res.to_string()),
    );
    if let Some(id) = remote_report_idempotency_key {
        let clean_id = id.trim();
        data.insert(
            "remoteReportIdempotencyKey".into(),
            Value::String(clean_id.to_string()),
        );
        data.insert(
            "remoteReportSummary".into(),
            Value::String(trimmed_res.to_string()),
        );
    }
    data.insert(
        "deliveryOutcome".into(),
        Value::String(admitted.delivery_outcome.as_str().to_string()),
    );
    let ticket_event = rt
        .store
        .append(&rt.tickets_journal_path(), kind, data)?;
    let updated = rt
        .get_structured_ticket(admitted.ticket.ticket_id())
        .unwrap_or(existing);

    // Update linked Bug/Feature records (never auto-resolving Bugs on Ticket closure).
    if !updated.bug_ids.is_empty() {
        let live_task_ids: HashSet<String> = rt
            .list_tasks(None)
            .into_iter()
            .filter(|t| {
                matches!(
                    t.snapshot.status,
                    TaskStatus::Created
                        | TaskStatus::Queued
                        | TaskStatus::Running
                        | TaskStatus::Waiting
                        | TaskStatus::Blocked
                )
            })
            .map(|t| t.snapshot.task_id)
            .collect();
        let remaining_open_tickets = rt.list_structured_tickets(None);
        for bid in &updated.bug_ids {
            let has_other_active = remaining_open_tickets.iter().any(|t| {
                t.ticket_id != ticket_id
                    && matches!(
                        t.status,
                        TicketStatus::Open | TicketStatus::Triaged | TicketStatus::InProgress
                    )
                    && t.bug_ids.iter().any(|b| b.eq_ignore_ascii_case(bid))
                    && t.linked_task_id
                        .as_deref()
                        .map(|tid| live_task_ids.contains(tid))
                        .unwrap_or(false)
            });
            if !settled_rejected {
                let preview: String = trimmed_res.chars().take(180).collect();
                let note = if preview.is_empty() {
                    format!("Ticket {ticket_id} 已收口（未自动关闭 Bug，待显式验收后调用 bug.update 结案）")
                } else {
                    format!("Ticket {ticket_id} 已收口：{preview}")
                };
                let _ = rt.update_bug(bid, None, Some(&note), None, None, Some(ticket_id), actor);
            } else {
                let has_active_work = has_other_active || rt.has_open_task_for_bug(bid);
                rt.rollback_idle_bug_if_admitted(
                    bid,
                    has_active_work,
                    ha_operators::fsm::bug_fsm_op::BugRollbackTrigger::TicketRejected,
                    &format!("Ticket {ticket_id} 已退回：{trimmed_res}"),
                    Some(ticket_id),
                    actor,
                )?;
            }
        }
    }

    rt.complete_inbox_items_by_ref(None, Some(ticket_id));

    if !emit_callback {
        rt.broadcast_update("ticket.updated", json!({ "ticket": updated }));
        return Ok(updated);
    }

    if let Some(ref ro) = updated.remote_origin {
        if !ro.node_id.is_empty() && !ro.origin_ticket_id.is_empty() {
            let cluster_status = if settled_rejected {
                "blocked"
            } else {
                "completed"
            };
            let block_reason = settled_rejected.then(|| trimmed_res.to_string());
            let is_structured_dispatch = rt
                .cluster_status()
                .remote_tickets
                .contains_key(&ro.origin_ticket_id);
            if is_structured_dispatch {
                rt.send_cross_machine_ticket_report(
                    &ro.origin_ticket_id,
                    cluster_status,
                    trimmed_res,
                    block_reason,
                )?;
            } else if tokio::runtime::Handle::try_current().is_ok() {
                let rt_clone = Arc::clone(rt);
                let dev_owned = ro.node_id.clone();
                let env_type = if settled_rejected {
                    "ticket.rejected"
                } else {
                    "ticket.resolved"
                };
                let payload = json!({
                    "originTicketId": ro.origin_ticket_id,
                    "remoteTicketId": ticket_id,
                    "summary": trimmed_res,
                    "rejected": settled_rejected,
                });
                tokio::spawn(async move {
                    let _ = rt_clone
                        .send_remote_envelope(&dev_owned, env_type, payload, "durable_queue")
                        .await;
                });
            }
        }
        rt.broadcast_update("ticket.updated", json!({ "ticket": updated }));
        return Ok(updated);
    }

    let verb = if settled_rejected { "已退回" } else { "已解决" };
    let cb_msg = format!(
        "[Ticket 结案回执 {ticket_id} · {verb}]\n项目「{}」处理人 {} 返回 summary：\n{}",
        updated.project_id, actor, trimmed_res
    );
    let _ = rt.send_agent_comm(
        actor,
        &updated.from_agent_key,
        &format!("Ticket {ticket_id} {verb}"),
        &cb_msg,
    );

    let mut woke_origin = false;
    if let Some(ref origin_tid) = updated.from_task_id {
        let should_wake = rt
            .get_task(origin_tid)
            .map(|t| !t.snapshot.archived && t.snapshot.stage != Some(TaskStage::Closed))
            .unwrap_or(false);
        if should_wake {
            let reopen_reason = format!("ticket.callback: {}", updated.ticket_id);
            let callback_ev_id = build_collab_delivery_event_id(
                "ticket_wakeup",
                actor,
                &updated.ticket_id,
                &ticket_event.seq.to_string(),
            );
            match rt.wake_task_with_correlated_input(
                origin_tid,
                &cb_msg,
                &reopen_reason,
                None,
                "ticket_wakeup",
                Some(&callback_ev_id),
            ) {
                Ok(true) => woke_origin = true,
                Ok(false) => {}
                Err(err) => {
                    eprintln!(
                        "[tickets] wake_task_with_input failed for {origin_tid} ({}): {err}",
                        updated.ticket_id
                    );
                }
            }
        }
    }

    if !woke_origin
        && !updated.from_agent_key.trim().is_empty()
        && updated.from_agent_key != "user"
        && updated.from_agent_key != actor
    {
        let origin_proj = updated.from_project_id.clone().unwrap_or_else(|| {
            let p = project_id_from_agent_key(&updated.from_agent_key);
            if p.is_empty() {
                ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()
            } else {
                p.to_string()
            }
        });
        let origin_cwd = rt.find_project_cwd(&origin_proj);
        let callback_target = if rt.is_registered_agent(&updated.from_agent_key) {
            updated.from_agent_key.clone()
        } else {
            default_explicit_agent_for_project(&origin_proj)
        };
        let cb_directive = if callback_target != updated.from_agent_key {
            format!(
                "{cb_msg}\n\n[孤儿回执兜底] 原发起方（{}）已不可达，框架已回流给显式 Agent（{}）。请核对结果，若仍需隐式 Agent 继续处理请重新派发，否则向用户汇报并调用 task.close 收口。",
                updated.from_agent_key, callback_target
            )
        } else {
            format!(
                "{cb_msg}\n\n请核对上述 Ticket 结案回执，向用户汇报最终结果并完成收口（调用 task.close 或 ask.user）。"
            )
        };
        let _ = rt.create_task(
            TaskCreateInput {
                title: format!("Ticket 结案回调 [{ticket_id}] {}", updated.title),
                directive: cb_directive,
                project_id: Some(origin_proj),
                parent_task_id: None,
                creator_id: Some(actor.to_string()),
                initial_owner: Some(callback_target.clone()),
                agent_key: Some(callback_target),
                workspace_cwd: origin_cwd,
                task_category: Some(TaskCategory::WakeupRelay),
                delivery_event_id: Some(build_collab_delivery_event_id(
                    "ticket_wakeup",
                    actor,
                    &updated.ticket_id,
                    &ticket_event.seq.to_string(),
                )),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        );
    }

    rt.broadcast_update("ticket.updated", json!({ "ticket": updated }));
    Ok(updated)
}
