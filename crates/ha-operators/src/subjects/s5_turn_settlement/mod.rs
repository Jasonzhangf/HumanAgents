// @chip:circuit-pure
//! S5 Turn Close & Ownership Return Settlement (`S5_OWNERSHIP_RETURN_SETTLEMENT`,
//! `S5_HYBRID_PEER_HANDOFF_SETTLEMENT`):
//! pure, zero-IO `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuits and
//! pure folding helpers for `review_gate.rs` and `dispatch/task/close_turn.rs`.
//!
//! Pipeline circuits:
//! 1. `S5OwnershipReturnSettlement`:
//!    `ResolveOwnershipReturnReceiver -> BuildOwnershipReturnSettlementPlan`
//! 2. `S5HybridPeerHandoffSettlement`:
//!    `ResolveHybridPeerHandoffTarget -> BuildHybridPeerHandoffSettlementPlan`

pub mod s5_close_turn_execution_plan;
pub mod s5_stream_step_adjudicator;
pub mod stream_fold_op;


use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use crate::escalation_op::{resolve_lineage_return_target, LineageReturnCandidates};
use crate::fsm::{
    format_agent_error, lookup_admission_by_wire_kind, ticket_kind_requires_review, AgentErrorCode,
    DispatchReviewPolicy,
};
use crate::project_center_op::HybridBoardHandoffAction;
use crate::review_op::{
    adjudicate_remote_engineering_delivery, build_review_receipt_versioned,
    evaluate_ownership_return_disposition, resolve_review_verdict, ReviewReportFileFact,
    MIN_REVIEW_REPORT_BYTES,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    CloseTurnHybridHandoffAction, ConsoleAgentRole, DeliveryOutcome, JournalEntry, ReviewReceipt,
    SubagentRole, TaskSnapshot, TaskStage, TaskStatus, TicketRecord,
};
use pipeline_runtime::ontology::{CompositeChip, Effect};
use pipeline_runtime::operators::{cmp, logic, mux};
use serde_json::{json, Value};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveTurnContextRetentionInput {
    pub is_shared_main: bool,
    pub stage_is_closed: bool,
    pub status_is_terminal: bool,
    pub status_is_succeeded: bool,
    pub committed_new_checkpoint: bool,
    pub exceeds_context_watermark: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveTurnContextRetentionRule {
    pub stage_is_closed: Option<bool>,
    pub is_shared_main: Option<bool>,
    pub status_is_terminal: Option<bool>,
    pub status_is_succeeded: Option<bool>,
    pub committed_new_checkpoint: Option<bool>,
    pub exceeds_context_watermark: Option<bool>,
    pub retain: bool,
}

// @table:decisions object=LiveTurnContextRetention module=s5_turn_settlement
pub const LIVE_TURN_CONTEXT_RETENTION_TABLE: &[LiveTurnContextRetentionRule] = &[
    LiveTurnContextRetentionRule {
        stage_is_closed: Some(true),
        is_shared_main: None,
        status_is_terminal: None,
        status_is_succeeded: None,
        committed_new_checkpoint: None,
        exceeds_context_watermark: None,
        retain: false,
    },
    LiveTurnContextRetentionRule {
        stage_is_closed: Some(false),
        is_shared_main: Some(false),
        status_is_terminal: Some(true),
        status_is_succeeded: None,
        committed_new_checkpoint: None,
        exceeds_context_watermark: None,
        retain: false,
    },
    LiveTurnContextRetentionRule {
        stage_is_closed: Some(false),
        is_shared_main: Some(true),
        status_is_terminal: Some(true),
        status_is_succeeded: Some(false),
        committed_new_checkpoint: None,
        exceeds_context_watermark: None,
        retain: false,
    },
    LiveTurnContextRetentionRule {
        stage_is_closed: Some(false),
        is_shared_main: None,
        status_is_terminal: Some(false),
        status_is_succeeded: None,
        committed_new_checkpoint: Some(false),
        exceeds_context_watermark: None,
        retain: true,
    },
    LiveTurnContextRetentionRule {
        stage_is_closed: Some(false),
        is_shared_main: None,
        status_is_terminal: Some(false),
        status_is_succeeded: None,
        committed_new_checkpoint: Some(true),
        exceeds_context_watermark: Some(false),
        retain: true,
    },
    LiveTurnContextRetentionRule {
        stage_is_closed: Some(false),
        is_shared_main: None,
        status_is_terminal: Some(false),
        status_is_succeeded: None,
        committed_new_checkpoint: Some(true),
        exceeds_context_watermark: Some(true),
        retain: false,
    },
    LiveTurnContextRetentionRule {
        stage_is_closed: Some(false),
        is_shared_main: Some(true),
        status_is_terminal: Some(true),
        status_is_succeeded: Some(true),
        committed_new_checkpoint: Some(false),
        exceeds_context_watermark: None,
        retain: true,
    },
    LiveTurnContextRetentionRule {
        stage_is_closed: Some(false),
        is_shared_main: Some(true),
        status_is_terminal: Some(true),
        status_is_succeeded: Some(true),
        committed_new_checkpoint: Some(true),
        exceeds_context_watermark: Some(false),
        retain: true,
    },
    LiveTurnContextRetentionRule {
        stage_is_closed: Some(false),
        is_shared_main: Some(true),
        status_is_terminal: Some(true),
        status_is_succeeded: Some(true),
        committed_new_checkpoint: Some(true),
        exceeds_context_watermark: Some(true),
        retain: false,
    },
];

fn all_opt_match<const N: usize>(pairs: [(Option<bool>, bool); N]) -> bool {
    pairs.into_iter().all(|(expected, actual)| match_opt(expected, actual))
}

impl LiveTurnContextRetentionRule {
    fn matches(&self, input: &LiveTurnContextRetentionInput) -> bool {
        all_opt_match([
            (self.stage_is_closed, input.stage_is_closed),
            (self.is_shared_main, input.is_shared_main),
            (self.status_is_terminal, input.status_is_terminal),
            (self.status_is_succeeded, input.status_is_succeeded),
            (self.committed_new_checkpoint, input.committed_new_checkpoint),
            (self.exceeds_context_watermark, input.exceeds_context_watermark),
        ])
    }
}

/// Determines whether a task's `LiveTurnContext` may remain warm after `finalize_turn`.
///
/// Closed tasks, terminal dedicated tasks, and failed/stopped shared main sessions always clear
/// live history. Cooperative `turn.end(succeeded)` / `steer` checkpoints (including shared main
/// sessions whose status yields to `Succeeded` without closing) retain warm `LiveTurnContext`
/// while below the 45% context watermark to preserve cross-turn KV cache.
pub fn should_retain_live_turn_context(input: LiveTurnContextRetentionInput) -> bool {
    let row = appsdk_table_engine::find_rule(LIVE_TURN_CONTEXT_RETENTION_TABLE, |r| r.matches(&input))
        .expect("LIVE_TURN_CONTEXT_RETENTION_TABLE is mutually exclusive and total")
        .expect("LIVE_TURN_CONTEXT_RETENTION_TABLE covers all combinations");
    row.retain
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootLiveTurnContextSweepInput {
    pub archived: bool,
    pub has_pending_approval: bool,
    pub stage_is_closed: bool,
    pub is_shared_main: bool,
    pub status_is_terminal: bool,
    pub status_is_succeeded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootSweepDisposition {
    Sweep,
    Preserve,
    DelegateToRetention,
}

fn sweep_always(_input: &BootLiveTurnContextSweepInput) -> bool {
    true
}

fn preserve_always(_input: &BootLiveTurnContextSweepInput) -> bool {
    false
}

fn sweep_by_retention(input: &BootLiveTurnContextSweepInput) -> bool {
    !should_retain_live_turn_context(LiveTurnContextRetentionInput {
        is_shared_main: input.is_shared_main,
        stage_is_closed: input.stage_is_closed,
        status_is_terminal: input.status_is_terminal,
        status_is_succeeded: input.status_is_succeeded,
        committed_new_checkpoint: false,
        exceeds_context_watermark: false,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct BootLiveTurnContextSweepRule {
    pub archived: Option<bool>,
    pub has_pending_approval: Option<bool>,
    pub disposition: BootSweepDisposition,
    eval: fn(&BootLiveTurnContextSweepInput) -> bool,
}

// @table:decisions object=BootLiveTurnContextSweep module=s5_turn_settlement
pub const BOOT_LIVE_TURN_CONTEXT_SWEEP_TABLE: &[BootLiveTurnContextSweepRule] = &[
    BootLiveTurnContextSweepRule {
        archived: Some(true),
        has_pending_approval: None,
        disposition: BootSweepDisposition::Sweep,
        eval: sweep_always,
    },
    BootLiveTurnContextSweepRule {
        archived: Some(false),
        has_pending_approval: Some(true),
        disposition: BootSweepDisposition::Preserve,
        eval: preserve_always,
    },
    BootLiveTurnContextSweepRule {
        archived: Some(false),
        has_pending_approval: Some(false),
        disposition: BootSweepDisposition::DelegateToRetention,
        eval: sweep_by_retention,
    },
];

/// Determines whether a persisted `live-turn-context.json` should be swept on boot.
///
/// Sweeps archived tasks immediately, preserves tasks with pending approvals, and otherwise
/// delegates lifecycle retention directly to `LIVE_TURN_CONTEXT_RETENTION_TABLE` so OTA boots
/// and `finalize_turn` share a single source of truth.
pub fn should_sweep_live_turn_context_on_boot(input: BootLiveTurnContextSweepInput) -> bool {
    let row = appsdk_table_engine::find_rule(BOOT_LIVE_TURN_CONTEXT_SWEEP_TABLE, |r| {
        match_opt(r.archived, input.archived)
            && match_opt(r.has_pending_approval, input.has_pending_approval)
    })
    .expect("BOOT_LIVE_TURN_CONTEXT_SWEEP_TABLE is mutually exclusive and total")
    .expect("BOOT_LIVE_TURN_CONTEXT_SWEEP_TABLE covers all combinations");
    (row.eval)(&input)
}

// ---------------------------------------------------------------------------
// Pure review-gate & close-turn helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TicketDeliveryOutcomeDecision {
    RejectConflict,
    UseExplicit,
    UseRecorded,
    DefaultExemptVerified,
    MissingStructuredOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketDeliveryOutcomeRule {
    pub has_rejected_conflict: Option<bool>,
    pub has_explicit: Option<bool>,
    pub has_recorded: Option<bool>,
    pub wire_kind_exempt: Option<bool>,
    pub decision: TicketDeliveryOutcomeDecision,
}

// @table:decisions object=TicketDeliveryOutcomeDecision module=s5_turn_settlement
pub const TICKET_DELIVERY_OUTCOME_DECISION_TABLE: &[TicketDeliveryOutcomeRule] = &[
    TicketDeliveryOutcomeRule {
        has_rejected_conflict: Some(true),
        has_explicit: None,
        has_recorded: None,
        wire_kind_exempt: None,
        decision: TicketDeliveryOutcomeDecision::RejectConflict,
    },
    TicketDeliveryOutcomeRule {
        has_rejected_conflict: Some(false),
        has_explicit: Some(true),
        has_recorded: None,
        wire_kind_exempt: None,
        decision: TicketDeliveryOutcomeDecision::UseExplicit,
    },
    TicketDeliveryOutcomeRule {
        has_rejected_conflict: Some(false),
        has_explicit: Some(false),
        has_recorded: Some(true),
        wire_kind_exempt: None,
        decision: TicketDeliveryOutcomeDecision::UseRecorded,
    },
    TicketDeliveryOutcomeRule {
        has_rejected_conflict: Some(false),
        has_explicit: Some(false),
        has_recorded: Some(false),
        wire_kind_exempt: Some(true),
        decision: TicketDeliveryOutcomeDecision::DefaultExemptVerified,
    },
    TicketDeliveryOutcomeRule {
        has_rejected_conflict: Some(false),
        has_explicit: Some(false),
        has_recorded: Some(false),
        wire_kind_exempt: Some(false),
        decision: TicketDeliveryOutcomeDecision::MissingStructuredOutcome,
    },
];

/// Pure evaluation of a `Ticket`'s authoritative `DeliveryOutcome` from explicit caller input,
/// recorded remote/linked-task outcome, and wire-kind review policy via `TICKET_DELIVERY_OUTCOME_DECISION_TABLE`.
pub fn evaluate_ticket_delivery_outcome_pure(
    rec: &TicketRecord,
    linked_task_outcome: Option<DeliveryOutcome>,
    explicit: Option<DeliveryOutcome>,
) -> Result<DeliveryOutcome, String> {
    let recorded = rec.remote_delivery_outcome.or(linked_task_outcome);
    let has_rejected_conflict = explicit.zip(recorded).is_some_and(|(requested, current)| {
        logic::and(
            logic::or(
                cmp::eq(requested, DeliveryOutcome::Rejected),
                cmp::eq(current, DeliveryOutcome::Rejected),
            ),
            cmp::ne(requested, current),
        )
    });
    let exempt = lookup_admission_by_wire_kind(&rec.kind)
        .is_some_and(|row| row.review_policy == DispatchReviewPolicy::Exempt);
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let decision = appsdk_table_engine::find_rule(TICKET_DELIVERY_OUTCOME_DECISION_TABLE, |r| {
        m(r.has_rejected_conflict, has_rejected_conflict)
            && m(r.has_explicit, explicit.is_some())
            && m(r.has_recorded, recorded.is_some())
            && m(r.wire_kind_exempt, exempt)
    })
    .expect("TICKET_DELIVERY_OUTCOME_DECISION_TABLE rules must be disjoint")
    .expect("TICKET_DELIVERY_OUTCOME_DECISION_TABLE must be exhaustive")
    .decision;

    let state = (rec.ticket_id.as_str(), explicit, recorded);
    mux::mux2_lazy(
        cmp::eq(decision, TicketDeliveryOutcomeDecision::RejectConflict),
        state,
        |(ticket_id, _, _)| {
            Err(format!(
                "Ticket {} deliveryOutcome 与当前绑定 Task 的结构化结果不一致",
                ticket_id
            ))
        },
        |state| {
            mux::mux2_lazy(
                cmp::eq(decision, TicketDeliveryOutcomeDecision::UseExplicit),
                state,
                |(_, explicit, _)| Ok(explicit.expect("checked has_explicit")),
                |state| {
                    mux::mux2_lazy(
                        cmp::eq(decision, TicketDeliveryOutcomeDecision::UseRecorded),
                        state,
                        |(_, _, recorded)| Ok(recorded.expect("checked has_recorded")),
                        |state| {
                            mux::mux2_lazy(
                                cmp::eq(
                                    decision,
                                    TicketDeliveryOutcomeDecision::DefaultExemptVerified,
                                ),
                                state,
                                |_| Ok(DeliveryOutcome::VerifiedDelivered),
                                |(ticket_id, _, _)| {
                                    Err(format!(
                                        "Ticket {} 缺少结构化 deliveryOutcome，不能凭摘要或 ReviewReceipt 核销",
                                        ticket_id
                                    ))
                                },
                            )
                        },
                    )
                },
            )
        },
    )
}

/// Resolves `DispatchReviewPolicy` for a ticket wire `kind`.
pub fn resolve_ticket_wire_review_policy(kind: &str) -> DispatchReviewPolicy {
    lookup_admission_by_wire_kind(kind)
        .map(|r| r.review_policy)
        .unwrap_or_else(|| {
            mux::mux2(
                ticket_kind_requires_review(kind),
                DispatchReviewPolicy::RequiredOnEngineeringDelivery,
                DispatchReviewPolicy::Exempt,
            )
        })
}

/// Filters remote ticket receipts against authenticated remote delivery proof.
pub fn filter_valid_remote_ticket_receipts(
    rec: &TicketRecord,
    remote_project_id: Option<&str>,
) -> Vec<ReviewReceipt> {
    rec.review_receipts
        .iter()
        .filter(|receipt| {
            remote_project_id.is_some_and(|project_id| {
                adjudicate_remote_engineering_delivery(
                    &rec.kind,
                    project_id,
                    rec.remote_delivery_outcome,
                    rec.remote_delivery_proof.as_ref(),
                    Some(receipt),
                )
                .is_ok()
            })
        })
        .cloned()
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteReportProofVerdict {
    MissingPath,
    PathMismatch,
    TooShort,
    Valid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteReportProofRule {
    pub has_proof: Option<bool>,
    pub path_matches: Option<bool>,
    pub meets_min_bytes: Option<bool>,
    pub verdict: RemoteReportProofVerdict,
}

// @table:decisions object=RemoteReportProofDecision module=s5_turn_settlement
pub const REMOTE_REPORT_PROOF_DECISION_TABLE: &[RemoteReportProofRule] = &[
    RemoteReportProofRule {
        has_proof: Some(false),
        path_matches: None,
        meets_min_bytes: None,
        verdict: RemoteReportProofVerdict::MissingPath,
    },
    RemoteReportProofRule {
        has_proof: Some(true),
        path_matches: Some(false),
        meets_min_bytes: None,
        verdict: RemoteReportProofVerdict::PathMismatch,
    },
    RemoteReportProofRule {
        has_proof: Some(true),
        path_matches: Some(true),
        meets_min_bytes: Some(false),
        verdict: RemoteReportProofVerdict::TooShort,
    },
    RemoteReportProofRule {
        has_proof: Some(true),
        path_matches: Some(true),
        meets_min_bytes: Some(true),
        verdict: RemoteReportProofVerdict::Valid,
    },
];

/// Derives `ReviewReportFileFact` for a remote ticket receipt from its authenticated cluster proof.
pub fn verify_remote_ticket_report_fact(
    rec: &TicketRecord,
    receipt: &ReviewReceipt,
) -> ReviewReportFileFact {
    let proof = rec.remote_delivery_proof.as_ref();
    let path_matches = proof
        .is_some_and(|p| receipt.report_path.as_deref() == Some(p.review_report_path.as_str()));
    let meets_min_bytes = proof.is_some_and(|p| p.review_report_bytes >= MIN_REVIEW_REPORT_BYTES);
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let verdict = appsdk_table_engine::find_rule(REMOTE_REPORT_PROOF_DECISION_TABLE, |r| {
        m(r.has_proof, proof.is_some())
            && m(r.path_matches, path_matches)
            && m(r.meets_min_bytes, meets_min_bytes)
    })
    .expect("REMOTE_REPORT_PROOF_DECISION_TABLE rules must be disjoint")
    .expect("REMOTE_REPORT_PROOF_DECISION_TABLE must be exhaustive")
    .verdict;

    let missing_path = logic::or(
        cmp::eq(verdict, RemoteReportProofVerdict::MissingPath),
        proof.is_none(),
    );
    mux::mux2_lazy(
        missing_path,
        proof,
        |_| ReviewReportFileFact::MissingPath,
        |proof| {
            let p = proof.expect("proof present");
            let receipt_path = receipt.report_path.clone().unwrap_or_default();
            mux::mux2_lazy(
                cmp::eq(verdict, RemoteReportProofVerdict::PathMismatch),
                p,
                |p| ReviewReportFileFact::PathMismatch {
                    path: p.review_report_path.clone(),
                    receipt_path,
                },
                |p| {
                    mux::mux2_lazy(
                        cmp::eq(verdict, RemoteReportProofVerdict::TooShort),
                        p,
                        |p| ReviewReportFileFact::TooShort {
                            path: p.review_report_path.clone(),
                            bytes: p.review_report_bytes,
                        },
                        |p| ReviewReportFileFact::Valid {
                            path: p.review_report_path.clone(),
                            bytes: p.review_report_bytes,
                        },
                    )
                },
            )
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelegatedStepRoleLabelRule {
    pub subagent_role: Option<SubagentRole>,
    pub console_role: Option<ConsoleAgentRole>,
    pub label: &'static str,
}

// @table:decisions object=DelegatedStepRoleLabel module=s5_turn_settlement
pub const DELEGATED_STEP_ROLE_LABEL_TABLE: &[DelegatedStepRoleLabelRule] = &[
    DelegatedStepRoleLabelRule {
        subagent_role: Some(SubagentRole::Worker),
        console_role: None,
        label: "Worker",
    },
    DelegatedStepRoleLabelRule {
        subagent_role: Some(SubagentRole::Reviewer),
        console_role: None,
        label: "Reviewer",
    },
    DelegatedStepRoleLabelRule {
        subagent_role: Some(SubagentRole::Auditor),
        console_role: None,
        label: "Auditor",
    },
    DelegatedStepRoleLabelRule {
        subagent_role: Some(SubagentRole::TechMaster),
        console_role: None,
        label: "TechMaster",
    },
    DelegatedStepRoleLabelRule {
        subagent_role: None,
        console_role: Some(ConsoleAgentRole::Implicit),
        label: "隐式执行",
    },
    DelegatedStepRoleLabelRule {
        subagent_role: None,
        console_role: Some(ConsoleAgentRole::Explicit),
        label: "显式协调",
    },
    DelegatedStepRoleLabelRule {
        subagent_role: None,
        console_role: Some(ConsoleAgentRole::Ceo),
        label: "CEO",
    },
    DelegatedStepRoleLabelRule {
        subagent_role: None,
        console_role: Some(ConsoleAgentRole::Patrol),
        label: "巡检",
    },
    DelegatedStepRoleLabelRule {
        subagent_role: None,
        console_role: Some(ConsoleAgentRole::Auditor),
        label: "审计",
    },
    DelegatedStepRoleLabelRule {
        subagent_role: None,
        console_role: Some(ConsoleAgentRole::Memory),
        label: "记忆",
    },
    DelegatedStepRoleLabelRule {
        subagent_role: None,
        console_role: Some(ConsoleAgentRole::TechMaster),
        label: "技术大师",
    },
];

/// Folds direct standard child tasks into deterministic `delegated_steps` JSON summaries
/// for `TaskConclusionMeta`.
fn task_status_outcome_fallback(status: TaskStatus) -> &'static str {
    mux::mux2(
        cmp::eq(status, TaskStatus::Succeeded),
        "succeeded",
        mux::mux2(
            cmp::eq(status, TaskStatus::Failed),
            "failed",
            mux::mux2(
                cmp::eq(status, TaskStatus::Blocked),
                "blocked",
                mux::mux2(cmp::eq(status, TaskStatus::Stopped), "stopped", "running"),
            ),
        ),
    )
}

pub fn fold_delegated_conclusion_steps<'a, I>(
    parent_task_id: &str,
    all_tasks: I,
) -> Vec<Value>
where
    I: IntoIterator<Item = &'a TaskSnapshot>,
{
    let mut children: Vec<&TaskSnapshot> = all_tasks
        .into_iter()
        .filter(|c| {
            c.parent_task_id.as_deref() == Some(parent_task_id)
                && !c.is_memory_background()
                && !c.is_design_member()
                && !c.is_system_diagnostic()
        })
        .collect();
    children.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.task_id.cmp(&b.task_id)));
    children
        .into_iter()
        .map(|c| {
            let agent_key = c
                .agent_key
                .as_deref()
                .or(c.current_owner.as_deref())
                .unwrap_or("");
            let console_role = ConsoleAgentRole::from_agent_key(agent_key);
            let role_label = appsdk_table_engine::find_rule(DELEGATED_STEP_ROLE_LABEL_TABLE, |r| {
                r.subagent_role == c.subagent_role
                    && r.console_role.is_none_or(|cr| cr == console_role)
            })
            .expect("DELEGATED_STEP_ROLE_LABEL_TABLE rules must be disjoint")
            .expect("DELEGATED_STEP_ROLE_LABEL_TABLE must be exhaustive")
            .label;
            let step_outcome = c
                .checkpoint
                .as_ref()
                .map(|ck| ck.outcome.as_str())
                .unwrap_or_else(|| task_status_outcome_fallback(c.status));
            let step_summary: String = c
                .checkpoint
                .as_ref()
                .map(|ck| ck.summary.trim())
                .filter(|s| !s.is_empty())
                .or_else(|| c.progress_note.as_deref().map(str::trim).filter(|s| !s.is_empty()))
                .unwrap_or("")
                .chars()
                .take(160)
                .collect();
            json!({
                "taskId": c.task_id,
                "role": role_label,
                "agentKey": agent_key,
                "title": c.title,
                "status": c.status,
                "outcome": step_outcome,
                "summary": step_summary,
            })
        })
        .collect()
}

/// Validates idempotent replay of an already-committed Reviewer `task.handoff` event on the
/// current `owner_epoch`.
pub fn validate_resumed_review_return_event(
    current: &TaskSnapshot,
    events: &[JournalEntry],
    holder: &str,
    outcome: &str,
    verdict: Option<&str>,
    report_path: Option<&str>,
    version: Option<u64>,
) -> Result<Option<(String, ReviewReceipt)>, String> {
    mux::mux2_lazy(
        cmp::eq(current.subagent_role, Some(SubagentRole::Reviewer)),
        (),
        |_| Ok(None),
        |_| {
            validate_resumed_review_return_event_body(
                current,
                events,
                holder,
                outcome,
                verdict,
                report_path,
                version,
            )
        },
    )
}

fn validate_resumed_review_return_event_body(
    current: &TaskSnapshot,
    events: &[JournalEntry],
    holder: &str,
    outcome: &str,
    verdict: Option<&str>,
    report_path: Option<&str>,
    version: Option<u64>,
) -> Result<Option<(String, ReviewReceipt)>, String> {
    let id = current.task_id.as_str();
    let Some(event) = events
        .iter()
        .rev()
        .take_while(|e| {
            logic::not(logic::or(
                cmp::eq(e.kind.as_str(), "task.reopened"),
                cmp::eq(e.kind.as_str(), "task.started"),
            ))
        })
        .find(|e| {
            e.kind == "task.handoff"
                && e.data.get("ownerEpoch").and_then(Value::as_u64) == Some(current.owner_epoch)
        })
    else {
        return Ok(None);
    };
    let Some(data) = event.data.get("reviewReceipt") else {
        return Ok(None);
    };
    let receipt: ReviewReceipt =
        serde_json::from_value(data.clone()).map_err(|e| e.to_string())?;
    let target = event
        .data
        .get("toOwner")
        .and_then(Value::as_str)
        .ok_or_else(|| "review handoff missing receiver".to_string())?;
    let disposition = evaluate_ownership_return_disposition(outcome, current.subagent_role)?;
    let expected_verdict = resolve_review_verdict(verdict, outcome)?;
    let checks = [
        current.current_owner.as_deref() != Some(target),
        receipt.reviewer_agent_key != holder,
        receipt.reviewer_task_id != id,
        receipt.reviewed_task_id != current.parent_task_id,
        receipt.reviewed_delivery_version != version,
        receipt.report_path.as_deref() != report_path,
        Some(receipt.verdict.as_str()) != expected_verdict,
        event.data.get("reason").and_then(Value::as_str) != Some(disposition.handoff_reason),
    ];
    let conflict = checks.into_iter().any(|mismatch| mismatch);
    mux::mux2_lazy(
        conflict,
        (target, receipt),
        |_| Err(format!("conflicting review return for {id}")),
        |(target, receipt)| Ok(Some((target.to_string(), receipt))),
    )
}


/// Pure specification returned by `plan_review_report_write` for `review.write_report`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedReviewReportWritePlan {
    pub file_name: String,
    pub full_markdown: String,
    pub reviewed_task_id: String,
    pub reviewed_delivery_version: u64,
    pub review_ticket_id: Option<String>,
}

/// Validates and formats a standalone Reviewer `.md` report without touching the filesystem.
pub fn plan_review_report_write(
    snap: &TaskSnapshot,
    task_id: &str,
    holder: &str,
    raw_content: &str,
    raw_title: Option<&str>,
    reviewer_events: &[JournalEntry],
    generated_at_rfc3339: &str,
) -> Result<AdmittedReviewReportWritePlan, String> {
    let content = raw_content.trim();
    mux::mux2_lazy(
        content.len() < MIN_REVIEW_REPORT_BYTES,
        (),
        |_| {
            Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "review.write_report 拒绝空/过短内容：审查报告必须至少 {MIN_REVIEW_REPORT_BYTES} 字节，包含核查文件、Gate 1 正确性实测证据、Gate 2 计划一致性核对及结论。"
                ),
            ))
        },
        |_| {
            plan_review_report_write_body(
                snap,
                task_id,
                holder,
                raw_content,
                raw_title,
                reviewer_events,
                generated_at_rfc3339,
            )
        },
    )
}

fn plan_review_report_write_body(
    snap: &TaskSnapshot,
    task_id: &str,
    holder: &str,
    raw_content: &str,
    raw_title: Option<&str>,
    reviewer_events: &[JournalEntry],
    generated_at_rfc3339: &str,
) -> Result<AdmittedReviewReportWritePlan, String> {
    let content = raw_content.trim();
    let parent_task_id = snap
        .parent_task_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let reviewed_delivery_version = reviewer_events
        .iter()
        .rev()
        .find(|event| event.kind == "review.round_bound")
        .and_then(|event| {
            event
                .data
                .get("reviewedDeliveryVersion")
                .and_then(Value::as_u64)
        })
        .or_else(|| {
            reviewer_events
                .iter()
                .find(|event| event.kind == "task.created")
                .and_then(|event| {
                    event
                        .data
                        .get("reviewedDeliveryVersion")
                        .and_then(Value::as_u64)
                })
        })
        .unwrap_or(0);
    let reviewed_tid = parent_task_id
        .ok_or_else(|| {
            format_agent_error(
                AgentErrorCode::OperationFailed,
                "review.write_report 缺少被审父任务 parentTaskId。",
            )
        })?
        .to_string();
    let report_title = raw_title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(snap.title.as_str());
    let slug_src = snap
        .ticket_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(task_id);
    let safe_slug: String = slug_src
        .chars()
        .map(|c| {
            mux::mux2(
                logic::or(c.is_ascii_alphanumeric(), ['-', '_', '.'].contains(&c)),
                c,
                '-',
            )
        })
        .collect();
    let file_name = format!("{safe_slug}-{task_id}.md");
    let full_markdown = format!(
        "# Review Report · {report_title}\n\n\
         - Review Ticket: `{}`\n\
         - Reviewer Task: `{task_id}`\n\
         - Parent Task: `{}`\n\
         - Reviewer Agent: `{holder}`\n\
         - Generated At: `{generated_at_rfc3339}`\n\n\
         ---\n\n\
         {content}\n",
        snap.ticket_id.as_deref().unwrap_or("N/A"),
        snap.parent_task_id.as_deref().unwrap_or("N/A"),
    );
    Ok(AdmittedReviewReportWritePlan {
        file_name,
        full_markdown,
        reviewed_task_id: reviewed_tid,
        reviewed_delivery_version,
        review_ticket_id: snap.ticket_id.clone(),
    })
}

// ---------------------------------------------------------------------------
// 1. S5OwnershipReturnSettlement:
//    ResolveOwnershipReturnReceiver -> BuildOwnershipReturnSettlementPlan
// ---------------------------------------------------------------------------

/// Read-only context for `S5OwnershipReturnSettlement`.
pub struct OwnershipReturnContext<'a> {
    pub effective_snap: &'a TaskSnapshot,
    pub registered_agents: &'a HashSet<String>,
    pub parent_agent_key: Option<&'a str>,
    pub ticket_issuer_key: Option<&'a str>,
    pub origin_initiator_key: &'a str,
    pub parent_accounted_delivery_sources: &'a [String],
    pub has_open_parent_to_wake: bool,
    pub project_has_other_live_tasks: bool,
}

#[derive(Debug, Clone)]
pub struct OwnershipReturnSettlementRequestBody {
    pub holder: String,
    pub outcome: String,
    pub explicit_verdict: Option<String>,
    pub summary_note: String,
    pub report_path: Option<String>,
    pub reviewed_delivery_version: Option<u64>,
}

/// Compact hot-port input (`8B` Box) for `S5OwnershipReturnSettlement`.
#[derive(Debug, Clone)]
pub struct OwnershipReturnSettlementRequest(pub Box<OwnershipReturnSettlementRequestBody>);

#[derive(Debug, Clone)]
pub struct ResolvedOwnershipProceed {
    pub req: OwnershipReturnSettlementRequestBody,
    pub holder_role: ConsoleAgentRole,
    pub is_non_explicit: bool,
    pub target: String,
    pub parent_unaccounted_delivery_sources: Vec<String>,
    pub review_receipt: Option<ReviewReceipt>,
    pub target_stage: TaskStage,
    pub handoff_reason: &'static str,
    pub delivery_card_status: &'static str,
}

#[derive(Debug, Clone)]
pub struct ResolvedOwnershipReceiverBody {
    pub proceed: Option<ResolvedOwnershipProceed>,
}

/// Stage 1 -> Stage 2 port (`8B`).
#[derive(Debug, Clone)]
pub struct ResolvedOwnershipReceiverPort(pub Box<ResolvedOwnershipReceiverBody>);

#[derive(Debug, Clone, PartialEq)]
pub struct HumanTaskDeliveryCardPlan {
    pub target_agent: String,
    pub clean_summary: String,
    pub event_card: Value,
}

#[derive(Debug, Clone)]
pub struct OwnershipReturnExecutionPlan {
    pub target_owner: String,
    pub target_stage: TaskStage,
    pub handoff_reason: &'static str,
    pub summary_note: String,
    pub outcome: String,
    pub holder: String,
    pub parent_task_id_for_delivery_sources: Option<String>,
    pub parent_unaccounted_delivery_sources: Vec<String>,
    pub review_receipt: Option<ReviewReceipt>,
    pub final_summary_card: Option<HumanTaskDeliveryCardPlan>,
}

/// Admitted settlement output of `S5OwnershipReturnSettlement`.
#[derive(Debug, Clone)]
pub enum AdmittedOwnershipReturnSettlement {
    NoReturn,
    Execute(Box<OwnershipReturnExecutionPlan>),
}

fn collect_parent_unaccounted_delivery_sources(
    ctx: &OwnershipReturnContext<'_>,
    snap: &TaskSnapshot,
    task_id: &str,
) -> Vec<String> {
    let mut candidate_sources: Vec<String> = Vec::new();
    for src in &snap.accounted_delivery_sources {
        let tok = mux::mux2_owned(
            src.starts_with("self:"),
            format!("child:{task_id}:{src}"),
            src.clone(),
        );
        logic::and(
            logic::not(tok.trim().is_empty()),
            logic::not(candidate_sources.iter().any(|x| x == &tok)),
        )
        .then(|| candidate_sources.push(tok))
        .unwrap_or(());
    }
    candidate_sources
        .into_iter()
        .filter(|tok| {
            logic::not(
                ctx.parent_accounted_delivery_sources
                    .iter()
                    .any(|existing| existing == tok),
            )
        })
        .collect()
}

fn resolve_ownership_return_receiver(
    ctx: &OwnershipReturnContext<'_>,
    req_box: OwnershipReturnSettlementRequest,
) -> Result<ResolvedOwnershipReceiverPort, String> {
    let req = *req_box.0;
    let snap = ctx.effective_snap;
    let task_id = snap.task_id.as_str();
    let holder = req.holder.as_str();
    let holder_role = ConsoleAgentRole::from_agent_key(holder);
    let is_non_explicit = logic::or(
        cmp::eq(holder_role, ConsoleAgentRole::Implicit),
        cmp::eq(holder_role, ConsoleAgentRole::Memory),
    );

    let lineage_target = || {
        let candidates = LineageReturnCandidates {
            parent_agent_key: ctx.parent_agent_key,
            ticket_issuer_key: ctx.ticket_issuer_key,
            creator_id: snap.creator_id.as_deref(),
            origin_initiator_key: Some(ctx.origin_initiator_key),
            project_id: snap.project_id.as_deref(),
        };
        Some(resolve_lineage_return_target(
            &candidates,
            holder,
            ctx.registered_agents,
        ))
    };
    let explicit_target = ctx
        .parent_agent_key
        .or(snap.creator_id.as_deref())
        .map(str::trim)
        .filter(|k| !k.is_empty() && *k != "user")
        .map(str::to_string);
    let target_opt = mux::mux2_lazy(
        is_non_explicit,
        explicit_target,
        |_| lineage_target(),
        |dispatcher| dispatcher,
    );
    let Some(target) = target_opt else {
        return Ok(ResolvedOwnershipReceiverPort(Box::new(
            ResolvedOwnershipReceiverBody { proceed: None },
        )));
    };

    let is_subagent = snap.subagent_role.is_some()
        || snap
            .parent_task_id
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty());
    let invalid_target = logic::or(
        target.trim().is_empty(),
        logic::and(target == holder, logic::not(is_subagent)),
    );
    let Some(()) = logic::not(invalid_target).then_some(()) else {
        return Ok(ResolvedOwnershipReceiverPort(Box::new(
            ResolvedOwnershipReceiverBody { proceed: None },
        )));
    };

    let has_parent_task_id = snap
        .parent_task_id
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let wants_parent_sources = logic::and(
        cmp::ne(snap.subagent_role, Some(SubagentRole::Reviewer)),
        has_parent_task_id,
    );
    let parent_unaccounted_delivery_sources = wants_parent_sources
        .then(|| collect_parent_unaccounted_delivery_sources(ctx, snap, task_id))
        .unwrap_or_default();

    let review_receipt = snap
        .parent_task_id
        .as_deref()
        .filter(|id| !id.trim().is_empty() && snap.subagent_role == Some(SubagentRole::Reviewer))
        .map(|parent| {
            build_review_receipt_versioned(
                snap,
                holder,
                Some(parent),
                req.reviewed_delivery_version,
                &req.outcome,
                req.explicit_verdict.as_deref(),
                &req.summary_note,
                req.report_path.as_deref(),
            )
        })
        .transpose()?
        .flatten();

    let disposition = evaluate_ownership_return_disposition(&req.outcome, snap.subagent_role)?;

    Ok(ResolvedOwnershipReceiverPort(Box::new(
        ResolvedOwnershipReceiverBody {
            proceed: Some(ResolvedOwnershipProceed {
                req,
                holder_role,
                is_non_explicit,
                target,
                parent_unaccounted_delivery_sources,
                review_receipt,
                target_stage: disposition.target_stage,
                handoff_reason: disposition.handoff_reason,
                delivery_card_status: disposition.delivery_card_status,
            }),
        },
    )))
}

fn build_ownership_return_settlement_plan(
    ctx: &OwnershipReturnContext<'_>,
    resolved_box: ResolvedOwnershipReceiverPort,
) -> Result<AdmittedOwnershipReturnSettlement, String> {
    let Some(ResolvedOwnershipProceed {
        req,
        holder_role,
        is_non_explicit,
        target,
        parent_unaccounted_delivery_sources,
        review_receipt,
        target_stage,
        handoff_reason,
        delivery_card_status,
    }) = resolved_box.0.proceed
    else {
        return Ok(AdmittedOwnershipReturnSettlement::NoReturn);
    };

    let snap = ctx.effective_snap;
    let clean_summary = req.summary_note.trim();
    let target_role = ConsoleAgentRole::from_agent_key(&target);
    let emit_final_summary_card = logic::and(
        logic::and4(
            is_non_explicit,
            logic::not(clean_summary.is_empty()),
            cmp::ne(holder_role, ConsoleAgentRole::Memory),
            logic::not(ctx.has_open_parent_to_wake),
        ),
        crate::stats_op::is_user_facing_role(target_role),
    );
    let final_summary_card = emit_final_summary_card.then(|| {
        let event_card = json!({
            "kind": "task_delivery",
            "status": delivery_card_status,
            "sourceAgent": req.holder,
            "taskId": snap.task_id,
            "taskTitle": snap.title,
            "ticketId": snap.ticket_id,
            "projectId": snap.project_id,
            "projectDone": !ctx.project_has_other_live_tasks,
            "summary": clean_summary,
        });
        HumanTaskDeliveryCardPlan {
            target_agent: target.clone(),
            clean_summary: clean_summary.to_string(),
            event_card,
        }
    });

    let parent_task_id_for_delivery_sources = logic::not(
        parent_unaccounted_delivery_sources.is_empty(),
    )
    .then(|| {
        snap.parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    })
    .flatten();

    Ok(AdmittedOwnershipReturnSettlement::Execute(Box::new(
        OwnershipReturnExecutionPlan {
            target_owner: target,
            target_stage,
            handoff_reason,
            summary_note: req.summary_note,
            outcome: req.outcome,
            holder: req.holder,
            parent_task_id_for_delivery_sources,
            parent_unaccounted_delivery_sources,
            review_receipt,
            final_summary_card,
        },
    )))
}

pub const CHIP_CHAIN_S5_OWNERSHIP_RETURN_SETTLEMENT: ChipChainSpec<2> = ChipChainSpec::new(
    "S5OwnershipReturnSettlement",
    "ownership_return_settlement_request",
    "admitted_ownership_return_settlement",
    [
        ChipStepSpec::new("ResolveOwnershipReturnReceiver", "ownership_return_settlement_request", "resolved_ownership_receiver", Effect::Pure),
        ChipStepSpec::new("BuildOwnershipReturnSettlementPlan", "resolved_ownership_receiver", "admitted_ownership_return_settlement", Effect::Pure),
    ],
);

/// Compile-time wired S5 Ownership Return Settlement planner (`S5OwnershipReturnSettlement`).

pub fn s5_ownership_return_settlement<'a>(
) -> impl CompositeChip<OwnershipReturnContext<'a>, OwnershipReturnSettlementRequest, AdmittedOwnershipReturnSettlement, > + 'a {
    Chain2::new(
        &CHIP_CHAIN_S5_OWNERSHIP_RETURN_SETTLEMENT,
        resolve_ownership_return_receiver,
        build_ownership_return_settlement_plan,
    )
}

// ---------------------------------------------------------------------------
// 2. S5HybridPeerHandoffSettlement:
//    ResolveHybridPeerHandoffTarget -> BuildHybridPeerHandoffSettlementPlan
// ---------------------------------------------------------------------------

/// Read-only context for `S5HybridPeerHandoffSettlement`.
pub struct HybridPeerHandoffContext<'a> {
    pub committed: &'a TaskSnapshot,
}

#[derive(Debug, Clone)]
pub struct HybridPeerHandoffRequestBody {
    pub action: CloseTurnHybridHandoffAction,
}

/// Compact hot-port input (`8B` Box) for `S5HybridPeerHandoffSettlement`.
#[derive(Debug, Clone)]
pub struct HybridPeerHandoffRequest(pub Box<HybridPeerHandoffRequestBody>);

#[derive(Debug, Clone)]
pub struct ResolvedHybridPeerTargetBody {
    pub receipt: Option<Value>,
}

/// Stage 1 -> Stage 2 port (`8B`).
#[derive(Debug, Clone)]
pub struct ResolvedHybridPeerTargetPort(pub Box<ResolvedHybridPeerTargetBody>);

/// Admitted execution plan emitted by `S5HybridPeerHandoffSettlement`.
#[derive(Debug, Clone)]
pub enum AdmittedHybridPeerHandoffPlan {
    NotApplicable,
    LeaderWakeReceipt(Value),
}

fn hybrid_wake_leader_fields(
    action: &CloseTurnHybridHandoffAction,
) -> Option<(&Option<String>, bool)> {
    let CloseTurnHybridHandoffAction::WakeLeader {
        target_task_id,
        rejection_breaker_tripped,
    } = action
    else {
        return None;
    };
    Some((target_task_id, *rejection_breaker_tripped))
}

fn resolve_hybrid_peer_handoff_target(
    _ctx: &HybridPeerHandoffContext<'_>,
    req_box: HybridPeerHandoffRequest,
) -> Result<ResolvedHybridPeerTargetPort, String> {
    let req = *req_box.0;
    let receipt = hybrid_wake_leader_fields(&req.action).map(
        |(target_task_id, rejection_breaker_tripped)| {
            let action_name = HybridBoardHandoffAction::WakeLeader.as_str();
            json!({
                "action": action_name,
                "targetTaskId": target_task_id,
                "targetRole": "leader",
                "wokeLeader": true,
                "rejectionBreakerTripped": rejection_breaker_tripped,
            })
        },
    );
    Ok(ResolvedHybridPeerTargetPort(Box::new(
        ResolvedHybridPeerTargetBody { receipt },
    )))
}

fn build_hybrid_peer_handoff_settlement_plan(
    _ctx: &HybridPeerHandoffContext<'_>,
    resolved_box: ResolvedHybridPeerTargetPort,
) -> Result<AdmittedHybridPeerHandoffPlan, String> {
    Ok(resolved_box
        .0
        .receipt
        .map(AdmittedHybridPeerHandoffPlan::LeaderWakeReceipt)
        .unwrap_or(AdmittedHybridPeerHandoffPlan::NotApplicable))
}

pub const CHIP_CHAIN_S5_HYBRID_PEER_HANDOFF_SETTLEMENT: ChipChainSpec<2> = ChipChainSpec::new(
    "S5HybridPeerHandoffSettlement",
    "hybrid_peer_handoff_request",
    "admitted_hybrid_peer_handoff_plan",
    [
        ChipStepSpec::new("ResolveHybridPeerHandoffTarget", "hybrid_peer_handoff_request", "resolved_hybrid_peer_target", Effect::Pure),
        ChipStepSpec::new("BuildHybridPeerHandoffSettlementPlan", "resolved_hybrid_peer_target", "admitted_hybrid_peer_handoff_plan", Effect::Pure),
    ],
);

/// Compile-time wired S5 Hybrid Peer Handoff Settlement planner (`S5HybridPeerHandoffSettlement`).

pub fn s5_hybrid_peer_handoff_settlement<'a>(
) -> impl CompositeChip<HybridPeerHandoffContext<'a>, HybridPeerHandoffRequest, AdmittedHybridPeerHandoffPlan, > + 'a {
    Chain2::new(
        &CHIP_CHAIN_S5_HYBRID_PEER_HANDOFF_SETTLEMENT,
        resolve_hybrid_peer_handoff_target,
        build_hybrid_peer_handoff_settlement_plan,
    )
}



// ---------------------------------------------------------------------------
// PI RPC turn settlement chip
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiRpcTurnSettlementRequest {
    State {
        committed: bool,
        has_controller_abort_reason: bool,
        process_failed_exit: bool,
        diff_ok: bool,
        saw_settled: bool,
        has_last_text: bool,
        has_streamed_text: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiRpcTurnSettlementAction {
    FailDiff,
    CommittedLastText,
    CommittedStreamedText,
    CommittedFallback,
    FailAbort,
    FailProcess,
    FailMissingSettled,
    SuccessLastText,
    SuccessStreamedText,
    FailNoText,
}

#[derive(Debug, Clone, Copy)]
struct PiRpcSettlementRule {
    committed: Option<bool>,
    abort: Option<bool>,
    process_failed: Option<bool>,
    diff_ok: Option<bool>,
    settled: Option<bool>,
    last_text: Option<bool>,
    streamed_text: Option<bool>,
    action: PiRpcTurnSettlementAction,
}

// @table:decisions object=PiRpcTurnSettlement module=s5_turn_settlement
const PI_RPC_TURN_SETTLEMENT_TABLE: &[PiRpcSettlementRule] = &[
    PiRpcSettlementRule { committed: Some(true), abort: None, process_failed: None, diff_ok: Some(false), settled: None, last_text: None, streamed_text: None, action: PiRpcTurnSettlementAction::FailDiff },
    PiRpcSettlementRule { committed: Some(true), abort: None, process_failed: None, diff_ok: Some(true), settled: None, last_text: Some(true), streamed_text: None, action: PiRpcTurnSettlementAction::CommittedLastText },
    PiRpcSettlementRule { committed: Some(true), abort: None, process_failed: None, diff_ok: Some(true), settled: None, last_text: Some(false), streamed_text: Some(true), action: PiRpcTurnSettlementAction::CommittedStreamedText },
    PiRpcSettlementRule { committed: Some(true), abort: None, process_failed: None, diff_ok: Some(true), settled: None, last_text: Some(false), streamed_text: Some(false), action: PiRpcTurnSettlementAction::CommittedFallback },
    PiRpcSettlementRule { committed: Some(false), abort: Some(true), process_failed: None, diff_ok: None, settled: None, last_text: None, streamed_text: None, action: PiRpcTurnSettlementAction::FailAbort },
    PiRpcSettlementRule { committed: Some(false), abort: Some(false), process_failed: Some(true), diff_ok: None, settled: None, last_text: None, streamed_text: None, action: PiRpcTurnSettlementAction::FailProcess },
    PiRpcSettlementRule { committed: Some(false), abort: Some(false), process_failed: Some(false), diff_ok: Some(false), settled: None, last_text: None, streamed_text: None, action: PiRpcTurnSettlementAction::FailDiff },
    PiRpcSettlementRule { committed: Some(false), abort: Some(false), process_failed: Some(false), diff_ok: Some(true), settled: Some(false), last_text: None, streamed_text: None, action: PiRpcTurnSettlementAction::FailMissingSettled },
    PiRpcSettlementRule { committed: Some(false), abort: Some(false), process_failed: Some(false), diff_ok: Some(true), settled: Some(true), last_text: Some(true), streamed_text: None, action: PiRpcTurnSettlementAction::SuccessLastText },
    PiRpcSettlementRule { committed: Some(false), abort: Some(false), process_failed: Some(false), diff_ok: Some(true), settled: Some(true), last_text: Some(false), streamed_text: Some(true), action: PiRpcTurnSettlementAction::SuccessStreamedText },
    PiRpcSettlementRule { committed: Some(false), abort: Some(false), process_failed: Some(false), diff_ok: Some(true), settled: Some(true), last_text: Some(false), streamed_text: Some(false), action: PiRpcTurnSettlementAction::FailNoText },
];

fn match_opt<T: PartialEq>(expected: Option<T>, actual: T) -> bool {
    expected.is_none_or(|v| v == actual)
}

/// Typed cold policy slot for `S5PiRpcTurnSettlement`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct S5PiRpcTurnSettlementPolicyTable;

fn decide_pi_rpc_turn_settlement_step(
    _policy: &S5PiRpcTurnSettlementPolicyTable,
    req: PiRpcTurnSettlementRequest,
) -> Result<PiRpcTurnSettlementRequest, String> {
    Ok(req)
}

fn select_pi_rpc_turn_settlement_action(
    _policy: &S5PiRpcTurnSettlementPolicyTable,
    req: PiRpcTurnSettlementRequest,
) -> Result<PiRpcTurnSettlementAction, String> {
    let PiRpcTurnSettlementRequest::State {
        committed,
        has_controller_abort_reason,
        process_failed_exit,
        diff_ok,
        saw_settled,
        has_last_text,
        has_streamed_text,
    } = req;
    let rule = appsdk_table_engine::find_rule(PI_RPC_TURN_SETTLEMENT_TABLE, |r| {
        match_opt(r.committed, committed)
            && match_opt(r.abort, has_controller_abort_reason)
            && match_opt(r.process_failed, process_failed_exit)
            && match_opt(r.diff_ok, diff_ok)
            && match_opt(r.settled, saw_settled)
            && match_opt(r.last_text, has_last_text)
            && match_opt(r.streamed_text, has_streamed_text)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "PI_RPC_TURN_SETTLEMENT_TABLE result is incomplete".to_string())?;
    Ok(rule.action)
}

pub const CHIP_CHAIN_S5_PI_RPC_TURN_SETTLEMENT: ChipChainSpec<2> = ChipChainSpec::new(
    "S5PiRpcTurnSettlement",
    "pi_rpc_turn_settlement_request",
    "pi_rpc_turn_settlement_action",
    [
        ChipStepSpec::new("ValidatePiRpcTurnSettlement", "pi_rpc_turn_settlement_request", "validated_pi_rpc_turn_settlement", Effect::Pure),
        ChipStepSpec::new("SelectPiRpcTurnSettlementAction", "validated_pi_rpc_turn_settlement", "pi_rpc_turn_settlement_action", Effect::Pure),
    ],
);

/// Compile-time wired Pi RPC turn settlement chip (`S5PiRpcTurnSettlement`).

pub fn s5_pi_rpc_turn_settlement() -> impl CompositeChip<S5PiRpcTurnSettlementPolicyTable, PiRpcTurnSettlementRequest, PiRpcTurnSettlementAction> {
    Chain2::new(
        &CHIP_CHAIN_S5_PI_RPC_TURN_SETTLEMENT,
        decide_pi_rpc_turn_settlement_step,
        select_pi_rpc_turn_settlement_action,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiRpcStreamEventKind {
    MessageEnd,
    AgentSettled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiRpcStreamFailureKind {
    None,
    MessageError,
    Cancelled,
}

#[derive(Debug, Clone, Copy)]
struct PiRpcStreamFailureRule {
    event: PiRpcStreamEventKind,
    stop_reason: &'static str,
    requires_aborted: Option<bool>,
    requires_not_committed: bool,
    requires_no_existing_error: bool,
    kind: PiRpcStreamFailureKind,
}

// @table:decisions object=PiRpcStreamFailure module=s5_turn_settlement
const PI_RPC_STREAM_FAILURE_TABLE: &[PiRpcStreamFailureRule] = &[
    PiRpcStreamFailureRule { event: PiRpcStreamEventKind::MessageEnd, stop_reason: "error", requires_aborted: None, requires_not_committed: false, requires_no_existing_error: false, kind: PiRpcStreamFailureKind::MessageError },
    PiRpcStreamFailureRule { event: PiRpcStreamEventKind::MessageEnd, stop_reason: "aborted", requires_aborted: None, requires_not_committed: true, requires_no_existing_error: true, kind: PiRpcStreamFailureKind::Cancelled },
    PiRpcStreamFailureRule { event: PiRpcStreamEventKind::AgentSettled, stop_reason: "", requires_aborted: Some(true), requires_not_committed: true, requires_no_existing_error: true, kind: PiRpcStreamFailureKind::Cancelled },
];

/// Pure stream-event error attribution used by the Pi RPC NDJSON loop.
pub fn classify_pi_rpc_stream_failure(
    event: PiRpcStreamEventKind,
    stop_reason: &str,
    aborted: bool,
    committed: bool,
    has_existing_error: bool,
) -> PiRpcStreamFailureKind {
    appsdk_table_engine::find_rule(PI_RPC_STREAM_FAILURE_TABLE, |r| {
        r.event == event
            && r.stop_reason == stop_reason
            && r.requires_aborted.is_none_or(|v| v == aborted)
            && (!r.requires_not_committed || !committed)
            && (!r.requires_no_existing_error || !has_existing_error)
    })
    .ok()
    .flatten()
    .map_or(PiRpcStreamFailureKind::None, |r| r.kind)
}

#[cfg(test)]
mod live_turn_context_retention_tests {
    use super::*;

    #[test]
    fn retention_table_is_exhaustive_mutually_exclusive_and_retains_below_watermark() {
        assert_eq!(LIVE_TURN_CONTEXT_RETENTION_TABLE.len(), 9);
        for is_shared_main in [false, true] {
            for stage_is_closed in [false, true] {
                for status_is_terminal in [false, true] {
                    for status_is_succeeded in [false, true] {
                        for committed_new_checkpoint in [false, true] {
                            for exceeds_context_watermark in [false, true] {
                                let input = LiveTurnContextRetentionInput {
                                    is_shared_main,
                                    stage_is_closed,
                                    status_is_terminal,
                                    status_is_succeeded,
                                    committed_new_checkpoint,
                                    exceeds_context_watermark,
                                };
                                let retain = should_retain_live_turn_context(input);
                                let expected = !stage_is_closed
                                    && !(status_is_terminal
                                        && (!is_shared_main || !status_is_succeeded))
                                    && (!committed_new_checkpoint || !exceeds_context_watermark);
                                assert_eq!(retain, expected, "input={input:?}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn boot_sweep_table_is_exhaustive_mutually_exclusive_and_preserves_warm_tasks() {
        assert_eq!(BOOT_LIVE_TURN_CONTEXT_SWEEP_TABLE.len(), 3);
        for archived in [false, true] {
            for has_pending_approval in [false, true] {
                for stage_is_closed in [false, true] {
                    for is_shared_main in [false, true] {
                        for status_is_terminal in [false, true] {
                            for status_is_succeeded in [false, true] {
                                let input = BootLiveTurnContextSweepInput {
                                    archived,
                                    has_pending_approval,
                                    stage_is_closed,
                                    is_shared_main,
                                    status_is_terminal,
                                    status_is_succeeded,
                                };
                                let sweep = should_sweep_live_turn_context_on_boot(input);
                                let expected = if archived {
                                    true
                                } else if has_pending_approval {
                                    false
                                } else if stage_is_closed {
                                    true
                                } else if !status_is_terminal {
                                    false
                                } else {
                                    !is_shared_main || !status_is_succeeded
                                };
                                assert_eq!(sweep, expected, "input={input:?}");
                            }
                        }
                    }
                }
            }
        }
    }
}
