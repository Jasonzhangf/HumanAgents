//! S4 Execution runtime Subject (`S4_EXECUTION`, layer `L2Execution`).
//!
//! Orchestrates pure `ha_operators::subjects::s4_execution` chips (`S4_TASK_CREATE_ADMISSION`,
//! `S4_TASK_WAKEUP`, `S4_TASK_MUTATION`) and delegates all Task journal/state writes to
//! single-owner `task_lifecycle` helpers without bypassing storage invariants.

use crate::{CreateTrustLevel, KernelRuntime, ProjectedTask};
use ha_operators::fsm::lookup_role_policy_for_key;
use ha_operators::review_op::{
    evaluate_review_receipt_gate_scope, has_valid_review_escalation_recipient,
    probe_review_report_file, summarize_valid_review_round, validate_review_report_file,
    AcceptanceConsumer, EngineeringAcceptanceFailureKind, EngineeringDeliveryAcceptanceVerdict,
    ReviewReceiptGateScope, ReviewReceiptGateScopeFacts, ReviewReportFileFact,
};
use ha_operators::subjects::s4_execution::{
    s4_dead_upstream_audit_dispatch, s4_dead_upstream_cleanup_handoff, s4_task_close_turn,
    s4_task_create_admission, s4_task_mutation, s4_task_wakeup, BoundTicketFacts,
    TaskCreateAdmissionRequest, TaskMutationRequest, TaskWakeupRequest,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    AdmittedCloseTurn, AdmittedDeadUpstreamAuditDispatch, AdmittedDeadUpstreamCleanupHandoff,
    AdmittedTaskCreate, CloseTurnContext, CloseTurnDelegatedChildrenFact, CloseTurnDeliveryFacts,
    CloseTurnMode, CloseTurnReportFileFact, CloseTurnRequest, CloseTurnReviewReportEvent,
    ConsoleAgentRole, DeadUpstreamAuditDispatchContext, DeadUpstreamAuditDispatchRequest,
    DeadUpstreamCleanupHandoffContext, DeadUpstreamCleanupHandoffRequest, DeliveryOutcome,
    KernelError, ReviewAcceptanceFailureKind, SubagentRole, TaskCreateTrust, TaskMutationMode,
    TaskSnapshot, TaskStage, TaskStatus,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// Pure admission step for `S4_TASK_CREATE_ADMISSION` without persisting yet.
///
/// Used by `dispatch/task/create.rs` before minting a cross-project ticket so wait-graph
/// cycle detection and trust/lineage checks execute ONCE via S4 before any ticket side effect.
pub fn admit_task_create_via_chip(
    rt: &Arc<KernelRuntime>,
    input: &TaskCreateInput,
    auto_dispatch: bool,
    trust: CreateTrustLevel,
    pending_cross_ticket: bool,
) -> Result<AdmittedTaskCreate, KernelError> {
    let trust_port = match trust {
        CreateTrustLevel::External => TaskCreateTrust::External,
        CreateTrustLevel::Internal => TaskCreateTrust::Internal,
    };

    let reviewer_parent_snapshot = if input.subagent_role == Some(SubagentRole::Reviewer) {
        input
            .parent_task_id
            .as_deref()
            .and_then(|pid| rt.store.rebuild_task_snapshot(pid))
    } else {
        None
    };

    let bound_ticket = input
        .ticket_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|tid| rt.get_structured_ticket(tid))
        .map(|t| BoundTicketFacts {
            ticket_id: t.ticket_id,
            project_id: t.project_id,
            kind: t.kind,
            status: t.status,
            has_bugs: !t.bug_ids.is_empty(),
        });

    let fallback_task_id = format!("task-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let req = TaskCreateAdmissionRequest {
        input: input.clone(),
        trust: trust_port,
        auto_dispatch,
        pending_cross_ticket,
        fallback_task_id,
        reviewer_parent_snapshot,
        bound_ticket,
    };

    let st = rt.read_state();
    s4_task_create_admission()
        .run(&st.tasks, req)
        .map_err(KernelError::Invalid)?
}

/// Authoritative S4 runtime Task creation entrypoint backed by `S4_TASK_CREATE_ADMISSION`.
pub fn create_task_via_chip(
    rt: &Arc<KernelRuntime>,
    input: TaskCreateInput,
    auto_dispatch: bool,
    trust: CreateTrustLevel,
) -> Result<ProjectedTask, KernelError> {
    let admitted = admit_task_create_via_chip(rt, &input, auto_dispatch, trust, false)?;
    rt.persist_admitted_task_create(input, &admitted)
}

/// Authoritative S4 runtime Task wakeup entrypoint backed by `S4_TASK_WAKEUP`.
pub fn wake_task_via_chip(
    rt: &Arc<KernelRuntime>,
    task_id: &str,
    input_text: &str,
    reopen_reason: &str,
    progress_note: Option<&str>,
    source: &str,
    delivery_event_id: Option<&str>,
) -> Result<bool, KernelError> {
    let clean_ev = delivery_event_id
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (snapshot, is_active) = {
        let st = rt.read_state();
        (st.tasks.get(task_id).cloned(), st.active.contains(task_id))
    };
    let already_persisted_in_input = match clean_ev {
        Some(ev_id) if snapshot.is_some() => rt.has_persisted_task_input_event(task_id, ev_id),
        _ => false,
    };

    let admitted = s4_task_wakeup()
        .run(
            &snapshot,
            TaskWakeupRequest {
                task_id: task_id.to_string(),
                is_active,
                already_persisted_in_input,
                reopen_reason: reopen_reason.to_string(),
                progress_note: progress_note.map(ToString::to_string),
                source: source.to_string(),
                delivery_event_id: clean_ev.map(ToString::to_string),
            },
        )
        .map_err(KernelError::Invalid)?;

    rt.apply_admitted_task_wakeup(&admitted, input_text)
}

/// Authoritative S4 runtime Task mutation (`task.update`) entrypoint backed by `S4_TASK_MUTATION`.
#[allow(clippy::too_many_arguments)]
pub async fn mutate_task_via_chip(
    rt: &Arc<KernelRuntime>,
    target_task_id: &str,
    caller_task_id: &str,
    caller_agent_key: &str,
    title: Option<&str>,
    progress_note: Option<&str>,
    directive: Option<&str>,
    stage: Option<&str>,
    delivery_mode: Option<&str>,
) -> Result<Value, String> {
    let target_snapshot = rt.get_task(target_task_id).map(|p| p.snapshot);
    let origin_anchor = target_snapshot.as_ref().and_then(|task| {
        if task.subagent_role.is_some() {
            rt.origin_reference(target_task_id)
        } else {
            rt.resolve_origin_anchor_for_task(target_task_id)
        }
    });
    let existing_queued_followup_id = target_snapshot.as_ref().and_then(|snap| {
        let st = rt.read_state();
        st.tasks.values().find_map(|t| {
            (!t.archived
                && t.stage != Some(TaskStage::Closed)
                && matches!(t.status, TaskStatus::Created | TaskStatus::Queued)
                && t.parent_task_id == snap.parent_task_id
                && t.depends_on.iter().any(|d| d == target_task_id)
                && t.write_scope == snap.write_scope)
                .then(|| t.task_id.clone())
        })
    });

    let admitted = s4_task_mutation().run(
        &target_snapshot,
        TaskMutationRequest {
            target_task_id: target_task_id.to_string(),
            caller_task_id: caller_task_id.to_string(),
            caller_agent_key: caller_agent_key.to_string(),
            origin_anchor,
            title: title.map(ToString::to_string),
            progress_note: progress_note.map(ToString::to_string),
            directive: directive.map(ToString::to_string),
            stage: stage.map(ToString::to_string),
            delivery_mode: delivery_mode.map(ToString::to_string),
            existing_queued_followup_id,
        },
    )?;

    let task_ref = &admitted.task;
    match admitted.mode {
        TaskMutationMode::QueueFollowup => {
            let dir_text = admitted
                .aligned_directive
                .as_deref()
                .ok_or_else(|| "missing aligned directive for queue followup".to_string())?;
            let follow_title = admitted
                .followup_title
                .as_deref()
                .ok_or_else(|| "missing followup title".to_string())?
                .to_string();
            if let Some(ref dup_id) = admitted.dedupe_followup_task_id {
                let mut um = BTreeMap::new();
                um.insert("updatedBy".into(), Value::String(caller_agent_key.to_string()));
                um.insert("title".into(), Value::String(follow_title));
                um.insert("directive".into(), Value::String(dir_text.to_string()));
                rt.persist_task_update_with_broadcast(
                    dup_id,
                    um,
                    json!({ "taskId": dup_id, "dedupedQueuedFollowup": true }),
                )
                .map_err(|e| e.to_string())?;
                return Ok(json!({
                    "updated": true,
                    "deduped": true,
                    "deliveryMode": "queue",
                    "queuedAfterTaskId": task_ref,
                    "taskId": dup_id,
                    "editableInQueue": true,
                }));
            }
            let snap = target_snapshot.expect("target snapshot validated by S4_TASK_MUTATION");
            let created = rt
                .create_task(
                    TaskCreateInput {
                        title: follow_title,
                        directive: dir_text.to_string(),
                        project_id: snap.project_id,
                        parent_task_id: snap.parent_task_id,
                        ticket_id: snap.ticket_id,
                        creator_id: Some(caller_agent_key.to_string()),
                        initial_owner: snap.agent_key.clone(),
                        agent_key: snap.agent_key,
                        workspace_cwd: snap.workspace_cwd,
                        subagent_role: snap.subagent_role,
                        task_kind: snap.task_kind,
                        depends_on: vec![task_ref.to_string()],
                        write_scope: snap.write_scope,
                        ..Default::default()
                    },
                    true,
                    CreateTrustLevel::Internal,
                )
                .map_err(|e| e.to_string())?;
            Ok(json!({
                "updated": true,
                "deliveryMode": "queue",
                "queuedAfterTaskId": task_ref,
                "taskId": created.snapshot.task_id,
                "editableInQueue": true,
            }))
        }
        TaskMutationMode::SteerActive => {
            let dir_text = admitted
                .aligned_directive
                .as_deref()
                .ok_or_else(|| "missing aligned directive for steer".to_string())?;
            let steered = rt
                .steer_task(task_ref, dir_text, Vec::new())
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({
                "updated": true,
                "steered": true,
                "deliveryMode": "steer",
                "taskId": task_ref,
                "task": steered,
            }))
        }
        TaskMutationMode::PatchInPlace => {
            if admitted.unarchive_before_patch {
                rt.set_task_archived(task_ref, false)
                    .map_err(|e| e.to_string())?;
            }
            if admitted.reopen_before_patch {
                rt.reopen_task_by_actor(task_ref, caller_agent_key)
                    .map_err(|e| e.to_string())?;
            }
            let mut upd = BTreeMap::new();
            if let Some(ref t) = admitted.title {
                upd.insert("title".into(), Value::String(t.clone()));
            }
            if let Some(ref n) = admitted.progress_note {
                upd.insert("progressNote".into(), Value::String(n.clone()));
            }
            if let Some(ref d) = admitted.aligned_directive {
                upd.insert("directive".into(), Value::String(d.clone()));
            }
            if let Some(ref s) = admitted.patch_stage {
                upd.insert("stage".into(), Value::String(s.clone()));
            }
            rt.persist_task_update(task_ref, upd)
                .map_err(|e| e.to_string())?;
            Ok(json!({
                "updated": true,
                "editedInQueue": admitted.edited_in_queue,
                "taskId": task_ref,
            }))
        }
    }
}

fn map_report_file_fact_to_port(fact: ReviewReportFileFact) -> CloseTurnReportFileFact {
    match fact {
        ReviewReportFileFact::Valid { path, bytes } => {
            CloseTurnReportFileFact::Valid { path, bytes }
        }
        ReviewReportFileFact::MissingPath => CloseTurnReportFileFact::MissingPath,
        ReviewReportFileFact::NotMarkdown { path } => CloseTurnReportFileFact::NotMarkdown { path },
        ReviewReportFileFact::PathMismatch { path, receipt_path } => {
            CloseTurnReportFileFact::PathMismatch { path, receipt_path }
        }
        ReviewReportFileFact::FileMissing { path } => CloseTurnReportFileFact::FileMissing { path },
        ReviewReportFileFact::TooShort { path, bytes } => {
            CloseTurnReportFileFact::TooShort { path, bytes }
        }
        ReviewReportFileFact::ReadError { path, error } => {
            CloseTurnReportFileFact::ReadError { path, error }
        }
    }
}

fn map_eng_failure_kind(kind: EngineeringAcceptanceFailureKind) -> ReviewAcceptanceFailureKind {
    match kind {
        EngineeringAcceptanceFailureKind::MissingReviewGateFacts => {
            ReviewAcceptanceFailureKind::MissingReviewGateFacts
        }
        EngineeringAcceptanceFailureKind::DecisionTableMismatch => {
            ReviewAcceptanceFailureKind::DecisionTableMismatch
        }
        EngineeringAcceptanceFailureKind::LiveChildrenInFlight => {
            ReviewAcceptanceFailureKind::LiveChildrenInFlight
        }
        EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve => {
            ReviewAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve
        }
        EngineeringAcceptanceFailureKind::MissingReceipt => {
            ReviewAcceptanceFailureKind::MissingReceipt
        }
        EngineeringAcceptanceFailureKind::SelfSignedReceipt => {
            ReviewAcceptanceFailureKind::SelfSignedReceipt
        }
        EngineeringAcceptanceFailureKind::MismatchedReviewedTask => {
            ReviewAcceptanceFailureKind::MismatchedReviewedTask
        }
        EngineeringAcceptanceFailureKind::CircuitBreakerTripped => {
            ReviewAcceptanceFailureKind::CircuitBreakerTripped
        }
        EngineeringAcceptanceFailureKind::LatestVerdictRejected => {
            ReviewAcceptanceFailureKind::LatestVerdictRejected
        }
        EngineeringAcceptanceFailureKind::StaleDeliveryVersion => {
            ReviewAcceptanceFailureKind::StaleDeliveryVersion
        }
        EngineeringAcceptanceFailureKind::InvalidReportFile => {
            ReviewAcceptanceFailureKind::InvalidReportFile
        }
    }
}

fn snapshot_has_own_edits(task: &TaskSnapshot) -> bool {
    task.checkpoints.iter().any(|c| {
        c.compressed
            .as_ref()
            .is_some_and(|cm| !cm.file_changes.is_empty())
    })
}

fn collect_close_turn_delivery_facts(
    rt: &KernelRuntime,
    target_snap: &TaskSnapshot,
    pending_edits: bool,
) -> Result<CloseTurnDeliveryFacts, String> {
    let tid = target_snap.task_id.as_str();
    let ticket_idx = rt.load_ticket_ledger_index();
    let (
        requires_engineering_review,
        ticket_kind,
        has_code_or_file_changes,
        has_live_children_or_delegations,
        latest_receipt,
        delegated_children,
    ) = {
        let st = rt.read_state();
        let mut children_by_parent: HashMap<&str, Vec<&TaskSnapshot>> = HashMap::new();
        for c in st.tasks.values() {
            if let Some(pid) = c.parent_task_id.as_deref().filter(|s| !s.is_empty()) {
                children_by_parent.entry(pid).or_default().push(c);
            }
        }
        let direct_kids = children_by_parent.get(tid).map(Vec::as_slice).unwrap_or(&[]);
        let requires_plan_and_review = KernelRuntime::requires_review_for_children(
            target_snap,
            pending_edits,
            direct_kids.iter().copied(),
        )?;

        let mut has_live_kids = false;
        let mut any_child_file_changes = false;
        let mut direct_eng_children: Vec<(&TaskSnapshot, Option<DeliveryOutcome>)> = Vec::new();
        for &c in direct_kids {
            if c.archived {
                continue;
            }
            let eff = KernelRuntime::effective_task_status_in_state(&st, c);
            if c.stage != Some(TaskStage::Closed)
                && eff.is_in_flight()
                && eff != TaskStatus::ReadyForReview
            {
                has_live_kids = true;
            }
            let c_fc = KernelRuntime::snapshot_has_file_changes(c);
            if c_fc {
                any_child_file_changes = true;
            }
            if c.subagent_role.is_none()
                && (c.task_kind.is_some_and(|k| k.requires_plan_and_review()) || c_fc)
            {
                direct_eng_children.push((c, c.delivery_outcome));
            }
        }
        let parent_is_implicit = target_snap
            .parent_task_id
            .as_deref()
            .and_then(|pid| st.tasks.get(pid))
            .and_then(|p| p.agent_key.as_deref())
            .is_some_and(|k| ConsoleAgentRole::from_agent_key(k) == ConsoleAgentRole::Implicit);
        let has_live_outgoing_tickets =
            KernelRuntime::has_live_outgoing_tickets_in_state(&st, &ticket_idx, tid);
        let has_live_children_or_delegations = has_live_kids || has_live_outgoing_tickets;

        let scope = evaluate_review_receipt_gate_scope(ReviewReceiptGateScopeFacts {
            requires_plan_and_review,
            is_leaf_subagent: target_snap.subagent_role.is_some(),
            parent_is_implicit_orchestrator: parent_is_implicit,
        })?;

        let delegated_children = if scope != ReviewReceiptGateScope::Exempt
            && !has_live_children_or_delegations
            && !pending_edits
            && !snapshot_has_own_edits(target_snap)
            && target_snap.review_receipts.is_empty()
            && !direct_eng_children.is_empty()
        {
            let mut last_verified = None;
            let mut failed = None;
            for (child_snap, child_delivery_outcome) in &direct_eng_children {
                match KernelRuntime::evaluate_snapshot_delivery_indexed(
                    &st,
                    &children_by_parent,
                    &ticket_idx,
                    child_snap,
                    AcceptanceConsumer::TaskCloseSucceeded,
                    *child_delivery_outcome,
                    false,
                ) {
                    EngineeringDeliveryAcceptanceVerdict::Allow { verified_receipt } => {
                        if verified_receipt.is_some() {
                            last_verified = verified_receipt;
                        }
                    }
                    EngineeringDeliveryAcceptanceVerdict::Deny { kind, reason } => {
                        failed = Some((map_eng_failure_kind(kind), reason));
                        break;
                    }
                }
            }
            match failed {
                Some((kind, reason)) => CloseTurnDelegatedChildrenFact::Failed { kind, reason },
                None => CloseTurnDelegatedChildrenFact::AllPassed {
                    verified_receipt: last_verified,
                },
            }
        } else {
            CloseTurnDelegatedChildrenFact::NotApplicable
        };

        let ticket_kind = target_snap
            .ticket_id
            .as_deref()
            .and_then(|tid_ref| ticket_idx.get(tid_ref))
            .map(|t| t.kind.clone());
        let has_code_or_file_changes =
            pending_edits || KernelRuntime::snapshot_has_file_changes(target_snap) || any_child_file_changes;
        let latest_receipt = target_snap
            .review_receipts
            .last()
            .filter(|_| !pending_edits)
            .cloned();

        (
            scope != ReviewReceiptGateScope::Exempt,
            ticket_kind,
            has_code_or_file_changes,
            has_live_children_or_delegations,
            latest_receipt,
            delegated_children,
        )
    };

    let latest_receipt_report_fact = match latest_receipt.as_ref() {
        Some(r) => map_report_file_fact_to_port(probe_review_report_file(r.report_path.as_deref())),
        None => CloseTurnReportFileFact::MissingPath,
    };

    Ok(CloseTurnDeliveryFacts {
        requires_engineering_review,
        ticket_kind,
        has_code_or_file_changes,
        has_live_children_or_delegations,
        latest_receipt,
        latest_receipt_report_fact,
        delegated_children,
    })
}

fn collect_unsettled_inbound_ticket_id(
    rt: &KernelRuntime,
    target_snap: &TaskSnapshot,
    closing_self: bool,
    is_shared_main_session: bool,
) -> Option<String> {
    if !(closing_self && is_shared_main_session) {
        return None;
    }
    let tid = target_snap.task_id.as_str();
    target_snap
        .ticket_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|btid| rt.get_structured_ticket(btid))
        .filter(|t| {
            !t.status.is_terminal()
                && t.linked_task_id
                    .as_deref()
                    .map(|s| s.trim().is_empty() || s.trim() == tid)
                    .unwrap_or(true)
        })
        .map(|t| t.ticket_id)
}

/// Authoritative S4 runtime close-admission entrypoint backed by `S4_TASK_CLOSE_TURN`
/// (`AdmitClose` mode), used by `admit_task_close`, `close_turn_at_epoch`, and `backend_dispatch`.
pub fn admit_task_close_via_chip(
    rt: &KernelRuntime,
    target_snap: &TaskSnapshot,
    closing_self: bool,
    outcome: &str,
    delivery: Option<DeliveryOutcome>,
    pending_edits: bool,
) -> Result<AdmittedCloseTurn, KernelError> {
    let tid = target_snap.task_id.as_str();
    let is_shared_main_session = KernelRuntime::is_shared_main_session_task(target_snap);
    let unsettled_inbound_ticket_id =
        collect_unsettled_inbound_ticket_id(rt, target_snap, closing_self, is_shared_main_session);
    let (live_child_ids, live_outgoing_ticket_ids, delivery_facts, delivery_facts_error) =
        if outcome == "succeeded" {
            let kids = rt.live_child_ids(tid);
            let tkts = rt.live_outgoing_ticket_ids(tid);
            let (facts, ferr) = if kids.is_empty() && tkts.is_empty() {
                match collect_close_turn_delivery_facts(rt, target_snap, pending_edits) {
                    Ok(f) => (Some(f), None),
                    Err(e) => (None, Some(e)),
                }
            } else {
                (None, None)
            };
            (kids, tkts, facts, ferr)
        } else {
            (Vec::new(), Vec::new(), None, None)
        };

    let ctx = CloseTurnContext {
        target_task: Some(target_snap.clone()),
        live_child_ids,
        live_outgoing_ticket_ids,
        ..Default::default()
    };
    let req = CloseTurnRequest {
        mode: CloseTurnMode::AdmitClose,
        target_task_id: tid.to_string(),
        caller_task_id: if closing_self {
            tid.to_string()
        } else {
            String::new()
        },
        holder: String::new(),
        outcome: outcome.to_string(),
        raw_summary: None,
        user_reply: None,
        raw_delivery_outcome: delivery.map(|d| d.as_str().to_string()),
        checkpoint_title: None,
        should_rollback: false,
        explicit_verdict: None,
        raw_report_path: None,
        report_event: None,
        probed_report_file: None,
        wait_since_board_seq: None,
        raw_wake_on_board: None,
        is_shared_main_session,
        target_belongs_to_holder_project: false,
        unsettled_inbound_ticket_id,
        has_inflight_delegations: false,
        requires_engineering_review: false,
        has_valid_review_escalation_recipient: false,
        delivery_facts,
        delivery_facts_error,
        parent_prior_valid_rejection_count: 0,
        has_committed_review_handoff: false,
    };

    s4_task_close_turn()
        .run(&ctx, req)
        .map_err(KernelError::Invalid)?
}

/// Authoritative S4 runtime `task.close` tool entrypoint backed by `S4_TASK_CLOSE_TURN`.
#[allow(clippy::too_many_arguments)]
pub fn admit_task_close_tool_via_chip(
    rt: &KernelRuntime,
    target_task_id: &str,
    caller_task_id: &str,
    holder: &str,
    outcome: &str,
    raw_summary: Option<&str>,
    user_reply: Option<&str>,
    raw_delivery_outcome: Option<&str>,
    pending_edits: bool,
) -> Result<(TaskSnapshot, AdmittedCloseTurn), KernelError> {
    let target_snap = rt.store.rebuild_task_snapshot(target_task_id);
    let closing_self = target_task_id == caller_task_id;
    let holder_proj = ha_types::project_id_from_agent_key(holder);
    let target_belongs_to_holder_project = !holder_proj.is_empty()
        && rt
            .get_task(target_task_id)
            .is_some_and(|t| rt.task_belongs_to_project(&t.snapshot, holder_proj));

    let (
        is_shared_main_session,
        unsettled_inbound_ticket_id,
        live_child_ids,
        live_outgoing_ticket_ids,
        delivery_facts,
        delivery_facts_error,
    ) = if let Some(ref snap) = target_snap {
        let shared = KernelRuntime::is_shared_main_session_task(snap);
        let unsettled = collect_unsettled_inbound_ticket_id(rt, snap, closing_self, shared);
        let (kids, tkts, facts, ferr) = if outcome == "succeeded" {
            let kids = rt.live_child_ids(target_task_id);
            let tkts = rt.live_outgoing_ticket_ids(target_task_id);
            let (facts, ferr) = if kids.is_empty() && tkts.is_empty() {
                match collect_close_turn_delivery_facts(rt, snap, pending_edits) {
                    Ok(f) => (Some(f), None),
                    Err(e) => (None, Some(e)),
                }
            } else {
                (None, None)
            };
            (kids, tkts, facts, ferr)
        } else {
            (Vec::new(), Vec::new(), None, None)
        };
        (shared, unsettled, kids, tkts, facts, ferr)
    } else {
        (false, None, Vec::new(), Vec::new(), None, None)
    };

    let mut ctx = CloseTurnContext {
        target_task: target_snap,
        live_child_ids,
        live_outgoing_ticket_ids,
        ..Default::default()
    };
    let req = CloseTurnRequest {
        mode: CloseTurnMode::TaskClose,
        target_task_id: target_task_id.to_string(),
        caller_task_id: caller_task_id.to_string(),
        holder: holder.to_string(),
        outcome: outcome.to_string(),
        raw_summary: raw_summary.map(ToString::to_string),
        user_reply: user_reply.map(ToString::to_string),
        raw_delivery_outcome: raw_delivery_outcome.map(ToString::to_string),
        checkpoint_title: None,
        should_rollback: false,
        explicit_verdict: None,
        raw_report_path: None,
        report_event: None,
        probed_report_file: None,
        wait_since_board_seq: None,
        raw_wake_on_board: None,
        is_shared_main_session,
        target_belongs_to_holder_project,
        unsettled_inbound_ticket_id,
        has_inflight_delegations: false,
        requires_engineering_review: false,
        has_valid_review_escalation_recipient: false,
        delivery_facts,
        delivery_facts_error,
        parent_prior_valid_rejection_count: 0,
        has_committed_review_handoff: false,
    };

    let admitted = s4_task_close_turn()
        .run(&ctx, req)
        .map_err(KernelError::Invalid)??;
    let snap = ctx
        .target_task
        .take()
        .expect("target_snap validated by S4_TASK_CLOSE_TURN");
    Ok((snap, admitted))
}

/// Authoritative S4 runtime `turn.end` entrypoint backed by `S4_TASK_CLOSE_TURN`.
#[allow(clippy::too_many_arguments)]
pub fn admit_turn_end_via_chip(
    rt: &KernelRuntime,
    expected_snap: &TaskSnapshot,
    caller_task_id: &str,
    holder: &str,
    outcome: &str,
    raw_summary: Option<&str>,
    user_summary: Option<&str>,
    raw_delivery_outcome: Option<&str>,
    checkpoint_title: Option<&str>,
    should_rollback: bool,
    explicit_verdict: Option<&str>,
    raw_report_path: Option<&str>,
    wait_since_board_seq: Option<u64>,
    raw_wake_on_board: Option<&str>,
) -> Result<AdmittedCloseTurn, KernelError> {
    let tid = expected_snap.task_id.as_str();
    let current_snap = rt.store.rebuild_task_snapshot(tid);
    let is_reviewer_turn = expected_snap.subagent_role == Some(SubagentRole::Reviewer);
    let current_snap_ref = current_snap.as_ref();
    let has_committed_review_handoff = is_reviewer_turn
        && caller_task_id == tid
        && current_snap_ref.is_some_and(|cur| {
            rt.store
                .replay(&rt.store.journal_path(tid))
                .into_iter()
                .rev()
                .take_while(|e| !matches!(e.kind.as_str(), "task.reopened" | "task.started"))
                .any(|e| {
                    e.kind == "task.handoff"
                        && e.data.get("ownerEpoch").and_then(Value::as_u64) == Some(cur.owner_epoch)
                        && e.data.get("reviewReceipt").is_some()
                })
        });
    let (report_event, probed_report_file) = if is_reviewer_turn && outcome == "succeeded" {
        let ev = rt
            .store
            .replay(&rt.store.journal_path(tid))
            .into_iter()
            .rev()
            .find(|e| e.kind == "review.report_written")
            .map(|e| CloseTurnReviewReportEvent {
                report_path: e
                    .data
                    .get("reportPath")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                reviewed_task_id: e
                    .data
                    .get("reviewedTaskId")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                reviewed_delivery_version: e
                    .data
                    .get("reviewedDeliveryVersion")
                    .and_then(Value::as_u64),
            });
        let probed = ev
            .as_ref()
            .and_then(|re| re.report_path.as_deref())
            .map(validate_review_report_file);
        (ev, probed)
    } else {
        (None, None)
    };

    let has_inflight_delegations = rt.has_inflight_delegations(tid);
    let subject_to_breaker = !should_rollback && outcome == "succeeded" && !has_inflight_delegations;
    let requires_engineering_review = if subject_to_breaker {
        rt.task_requires_plan_and_review(tid)
            .map_err(KernelError::Invalid)?
    } else {
        false
    };
    let ticket_issuer = expected_snap
        .ticket_id
        .as_deref()
        .and_then(|id| rt.get_structured_ticket(id))
        .map(|t| t.from_agent_key);
    let parent_agent = expected_snap.parent_task_id.as_deref().and_then(|pid| {
        let st = rt.read_state();
        st.tasks
            .get(pid)
            .and_then(|p| p.agent_key.clone().or_else(|| p.current_owner.clone()))
    });
    let has_valid_recipient = has_valid_review_escalation_recipient(
        expected_snap,
        holder,
        ticket_issuer.as_deref(),
        parent_agent.as_deref(),
    );

    let is_shared_main_session = KernelRuntime::is_shared_main_session_task(expected_snap);
    let holder_turn_policy = lookup_role_policy_for_key(
        holder,
        expected_snap.subagent_role,
        expected_snap.is_design_member(),
    );
    let will_self_close =
        !should_rollback && !has_inflight_delegations && holder_turn_policy.self_closes_on_turn_end;

    let (unsettled_inbound_ticket_id, live_child_ids, live_outgoing_ticket_ids, delivery_facts, delivery_facts_error) =
        if will_self_close {
            let unsettled = collect_unsettled_inbound_ticket_id(
                rt,
                expected_snap,
                true,
                is_shared_main_session,
            );
            let kids = rt.live_child_ids(tid);
            let tkts = rt.live_outgoing_ticket_ids(tid);
            let (facts, ferr) = if kids.is_empty() && tkts.is_empty() {
                match collect_close_turn_delivery_facts(rt, expected_snap, false) {
                    Ok(f) => (Some(f), None),
                    Err(e) => (None, Some(e)),
                }
            } else {
                (None, None)
            };
            (unsettled, kids, tkts, facts, ferr)
        } else {
            (None, Vec::new(), Vec::new(), None, None)
        };

    let (peer_reviewer_matches, peer_worker_matches, parent_prior_valid_rejection_count) =
        if expected_snap.subagent_role.is_some() {
            let parent_tid = expected_snap
                .parent_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let parent_is_open = parent_tid
                .and_then(|pid| rt.read_state().tasks.get(pid).cloned())
                .map(|p| !p.archived && p.stage != Some(TaskStage::Closed) && !p.status.is_terminal())
                .unwrap_or(false);
            let (reviewers, workers) = if parent_is_open {
                let st = rt.read_state();
                let revs: Vec<String> = if expected_snap.subagent_role == Some(SubagentRole::Worker) {
                    st.tasks
                        .values()
                        .filter(|cand| {
                            cand.task_id != expected_snap.task_id
                                && !cand.archived
                                && cand.subagent_role == Some(SubagentRole::Reviewer)
                                && !matches!(cand.status, TaskStatus::Failed | TaskStatus::Stopped)
                                && cand.depends_on.iter().any(|d| d == &expected_snap.task_id)
                        })
                        .map(|cand| cand.task_id.clone())
                        .collect()
                } else {
                    Vec::new()
                };
                let wrks: Vec<String> = if expected_snap.subagent_role == Some(SubagentRole::Reviewer) {
                    st.tasks
                        .values()
                        .filter(|cand| {
                            cand.task_id != expected_snap.task_id
                                && !cand.archived
                                && cand.subagent_role == Some(SubagentRole::Worker)
                                && !matches!(cand.status, TaskStatus::Failed | TaskStatus::Stopped)
                                && expected_snap.depends_on.iter().any(|d| d == &cand.task_id)
                        })
                        .map(|cand| cand.task_id.clone())
                        .collect()
                } else {
                    Vec::new()
                };
                (revs, wrks)
            } else {
                (Vec::new(), Vec::new())
            };
            let prior_rejections = if expected_snap.subagent_role == Some(SubagentRole::Reviewer) {
                parent_tid
                    .and_then(|pid| rt.store.rebuild_task_snapshot(pid))
                    .map(|parent| {
                        summarize_valid_review_round(
                            &parent.review_receipts,
                            Some(parent.task_id.as_str()),
                        )
                        .valid_rejection_count
                    })
                    .unwrap_or(0)
            } else {
                0
            };
            (reviewers, workers, prior_rejections)
        } else {
            (Vec::new(), Vec::new(), 0)
        };

    let ctx = CloseTurnContext {
        target_task: current_snap,
        expected_turn_snapshot: Some(expected_snap.clone()),
        live_child_ids,
        live_outgoing_ticket_ids,
        peer_reviewer_matches,
        peer_worker_matches,
    };
    let req = CloseTurnRequest {
        mode: CloseTurnMode::TurnEnd,
        target_task_id: tid.to_string(),
        caller_task_id: caller_task_id.to_string(),
        holder: holder.to_string(),
        outcome: outcome.to_string(),
        raw_summary: raw_summary.map(ToString::to_string),
        user_reply: user_summary.map(ToString::to_string),
        raw_delivery_outcome: raw_delivery_outcome.map(ToString::to_string),
        checkpoint_title: checkpoint_title.map(ToString::to_string),
        should_rollback,
        explicit_verdict: explicit_verdict.map(ToString::to_string),
        raw_report_path: raw_report_path.map(ToString::to_string),
        report_event,
        probed_report_file,
        wait_since_board_seq,
        raw_wake_on_board: raw_wake_on_board.map(ToString::to_string),
        is_shared_main_session,
        target_belongs_to_holder_project: false,
        unsettled_inbound_ticket_id,
        has_inflight_delegations,
        requires_engineering_review,
        has_valid_review_escalation_recipient: has_valid_recipient,
        delivery_facts,
        delivery_facts_error,
        parent_prior_valid_rejection_count,
        has_committed_review_handoff,
    };

    s4_task_close_turn()
        .run(&ctx, req)
        .map_err(KernelError::Invalid)?
}

/// Evaluates & plans a dead-upstream read-only audit dispatch via `S4_DEAD_UPSTREAM_AUDIT_DISPATCH`.
pub fn admit_dead_upstream_audit_dispatch(
    rt: &Arc<KernelRuntime>,
    project_id: &str,
    requested_task_ids: &[String],
    focus: Option<&str>,
) -> Result<AdmittedDeadUpstreamAuditDispatch, KernelError> {
    let st = rt.read_state();
    let ctx = DeadUpstreamAuditDispatchContext {
        tasks: &st.tasks,
        active_ids: &st.active,
        audit_prompt_template: ha_config::DEAD_UPSTREAM_AUDIT_PROMPT_TEMPLATE,
    };
    let req = DeadUpstreamAuditDispatchRequest {
        project_id: project_id.to_string(),
        requested_task_ids: requested_task_ids.to_vec(),
        focus: focus.map(ToString::to_string),
    };
    let res = s4_dead_upstream_audit_dispatch()
        .run(&ctx, req)
        .map_err(KernelError::Invalid);
    res
}

/// Evaluates & plans Stage-2 Explicit/CEO dead-upstream cleanup handoff via `S4_DEAD_UPSTREAM_CLEANUP_HANDOFF`.
pub fn admit_dead_upstream_cleanup_handoff(
    rt: &Arc<KernelRuntime>,
    audit_task_id: &str,
) -> Result<AdmittedDeadUpstreamCleanupHandoff, KernelError> {
    let st = rt.read_state();
    let ctx = DeadUpstreamCleanupHandoffContext {
        tasks: &st.tasks,
        cleanup_prompt_template: ha_config::DEAD_UPSTREAM_CLEANUP_PROMPT_TEMPLATE,
    };
    let req = DeadUpstreamCleanupHandoffRequest {
        audit_task_id: audit_task_id.to_string(),
    };
    let res = s4_dead_upstream_cleanup_handoff()
        .run(&ctx, req)
        .map_err(KernelError::Invalid);
    res
}
