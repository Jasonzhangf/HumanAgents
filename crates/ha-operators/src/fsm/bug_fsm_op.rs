//! Pure FSM Operator for `Bug / Feature` ledger lifecycle and enabled operations.

use ha_types::table_rule;
use super::object_coupling_table::ha_ontology;
use super::EnabledOp;
use ha_types::{BugRecord, BugStatus};
use pipeline_runtime::ontology::{CompositeChip, TransitionRule as OntologyTransitionRule, Transitions};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;



#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugOp {
    DispatchTicket,
    StartProgress,
    Resolve,
    Close,
    Reopen,
    Audit,
}

pub(crate) const ALL_BUG_OPS: &[BugOp] = &[
    BugOp::DispatchTicket,
    BugOp::StartProgress,
    BugOp::Resolve,
    BugOp::Close,
    BugOp::Reopen,
    BugOp::Audit,
];

fn bug_guard_allow(_: &()) -> Result<(), &'static str> {
    Ok(())
}

const fn bug_edge(
    from: BugStatus,
    op: BugOp,
    to: BugStatus,
) -> OntologyTransitionRule<BugStatus, BugOp, ()> {
    OntologyTransitionRule {
        from,
        op,
        to,
        guard: bug_guard_allow,
    }
}

const BUG_ONTOLOGY_TRANSITIONS: &[OntologyTransitionRule<BugStatus, BugOp, ()>] = &[
    // DispatchTicket allowed in non-closed-like states
    bug_edge(BugStatus::Open, BugOp::DispatchTicket, BugStatus::Open),
    bug_edge(BugStatus::InProgress, BugOp::DispatchTicket, BugStatus::InProgress),
    bug_edge(BugStatus::Reopened, BugOp::DispatchTicket, BugStatus::Reopened),
    // StartProgress allowed from Open / Reopened
    bug_edge(BugStatus::Open, BugOp::StartProgress, BugStatus::InProgress),
    bug_edge(BugStatus::Reopened, BugOp::StartProgress, BugStatus::InProgress),
    // Resolve allowed from non-closed-like states
    bug_edge(BugStatus::Open, BugOp::Resolve, BugStatus::Resolved),
    bug_edge(BugStatus::InProgress, BugOp::Resolve, BugStatus::Resolved),
    bug_edge(BugStatus::Reopened, BugOp::Resolve, BugStatus::Resolved),
    // Close allowed from any non-Closed state (including Unknown for explicit fail-closed recovery)
    bug_edge(BugStatus::Open, BugOp::Close, BugStatus::Closed),
    bug_edge(BugStatus::InProgress, BugOp::Close, BugStatus::Closed),
    bug_edge(BugStatus::Reopened, BugOp::Close, BugStatus::Closed),
    bug_edge(BugStatus::Resolved, BugOp::Close, BugStatus::Closed),
    bug_edge(BugStatus::Unknown, BugOp::Close, BugStatus::Closed),
    // Reopen allowed from closed-like states and Unknown (explicit recovery to Reopened)
    bug_edge(BugStatus::Resolved, BugOp::Reopen, BugStatus::Reopened),
    bug_edge(BugStatus::Closed, BugOp::Reopen, BugStatus::Reopened),
    bug_edge(BugStatus::Unknown, BugOp::Reopen, BugStatus::Reopened),
    // Audit allowed in every state
    bug_edge(BugStatus::Open, BugOp::Audit, BugStatus::Open),
    bug_edge(BugStatus::InProgress, BugOp::Audit, BugStatus::InProgress),
    bug_edge(BugStatus::Reopened, BugOp::Audit, BugStatus::Reopened),
    bug_edge(BugStatus::Resolved, BugOp::Audit, BugStatus::Resolved),
    bug_edge(BugStatus::Closed, BugOp::Audit, BugStatus::Closed),
    bug_edge(BugStatus::Unknown, BugOp::Audit, BugStatus::Unknown),
];

fn bug_transitions() -> &'static Transitions<'static, BugStatus, BugOp, ()> {
    static TRANSITIONS: OnceLock<Transitions<'static, BugStatus, BugOp, ()>> = OnceLock::new();
    TRANSITIONS.get_or_init(|| {
        ha_ontology()
            .transitions("Bug", BUG_ONTOLOGY_TRANSITIONS)
            .expect("Bug transition table must bind cleanly against ha_ontology()")
    })
}

fn bug_deny_reason(_status: BugStatus, op: BugOp) -> &'static str {
    match op {
        BugOp::DispatchTicket => "已解决或已关闭的 Bug/Feature 须先重开后再派单",
        BugOp::StartProgress => "仅 open / reopened 状态可转入处理中",
        BugOp::Resolve => "该记录已处于终态",
        BugOp::Close => "该记录已关闭",
        BugOp::Reopen => "记录尚未关闭，无需重开",
        BugOp::Audit => "不可审计",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BugTransitionPlan {
    pub next_status: BugStatus,
    pub clear_resolution: bool,
    pub increment_reopen_count: bool,
}

fn bug_deny_reason_for_chip(state: BugStatus, op: BugOp) -> &'static str {
    bug_deny_reason(state, op)
}

/// Pure ontology-bound operation-enablement query for `BugRecord`.
pub fn enabled_bug_operations(rec: &BugRecord) -> Vec<EnabledOp<BugOp>> {
    let state = rec.status;
    let table = bug_transitions();
    ALL_BUG_OPS
        .iter()
        .map(|&op| match crate::shared_chips::shared_fsm_transition_chip().run(
            &crate::shared_chips::SharedFsmTransitionPolicy {
                table,
                deny_reason: bug_deny_reason_for_chip,
            },
            crate::shared_chips::SharedFsmTransitionRequest {
                state,
                op,
                ctx: &(),
            },
        ) {
            Ok(_) => EnabledOp::allow(op),
            Err(reason) => EnabledOp::deny(op, reason),
        })
        .collect()
}

/// Zero-allocation ontology check whether a `BugOp` is enabled for a `BugStatus`.
pub fn is_bug_op_enabled(status: BugStatus, op: BugOp) -> bool {
    crate::shared_chips::shared_fsm_transition_chip().run(
        &crate::shared_chips::SharedFsmTransitionPolicy {
            table: bug_transitions(),
            deny_reason: bug_deny_reason_for_chip,
        },
        crate::shared_chips::SharedFsmTransitionRequest {
            state: status,
            op,
            ctx: &(),
        },
    )
    .is_ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugCloseTargetKind {
    NonClosing,
    Resolved,
    Closed,
}

impl BugCloseTargetKind {
    pub fn from_status(status: Option<BugStatus>) -> Self {
        match status {
            Some(BugStatus::Resolved) => Self::Resolved,
            Some(BugStatus::Closed) => Self::Closed,
            _ => Self::NonClosing,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugCloseAdjudicationFacts {
    pub target_kind: BugCloseTargetKind,
    pub discard: bool,
    pub has_active_tickets: bool,
    pub has_live_tasks: bool,
    pub has_verified_delivery_after_reopen: bool,
    pub has_unverified_code_delivery: bool,
    pub has_explicit_resolution: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugCloseAdjudicationAction {
    AllowNonClosing,
    AllowDiscardClose,
    AllowVerifiedClose,
    DenyDiscardRequiresClosed,
    DenyActiveTickets,
    DenyLiveTasks,
    DenyMissingVerifiedDelivery,
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct BugCloseAdjudicationRule {
        pub target_kind: Option<BugCloseTargetKind>,
        pub discard: Option<bool>,
        pub has_active_tickets: Option<bool>,
        pub has_live_tasks: Option<bool>,
        pub has_verified_delivery_after_reopen: Option<bool>,
        pub has_unverified_code_delivery: Option<bool>,
        pub has_explicit_resolution: Option<bool>,
        pub action: BugCloseAdjudicationAction = BugCloseAdjudicationAction::AllowNonClosing,
    }
}

// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
// Enforces: discard != resolved (requires Closed), active tickets/tasks block non-discard close;
// when unverified local code changes exist, non-discard close requires verified_delivered;
// when zero local code edits exist (e.g. external merge / pure record closure), explicit non-empty
// resolution is sufficient to close/resolve.
// @table:decisions object=BugCloseAdjudication module=bug_fsm_op
pub const BUG_CLOSE_ADJUDICATION_TABLE: &[BugCloseAdjudicationRule] = &[
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::NonClosing),
        discard: Some(true),
        has_active_tickets: None,
        has_live_tasks: None,
        has_verified_delivery_after_reopen: None,
        has_unverified_code_delivery: None,
        has_explicit_resolution: None,
        action: BugCloseAdjudicationAction::DenyDiscardRequiresClosed,
    },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Resolved),
        discard: Some(true),
        action: BugCloseAdjudicationAction::DenyDiscardRequiresClosed,
            ..BugCloseAdjudicationRule::dflt()
        },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Closed),
        discard: Some(true),
        action: BugCloseAdjudicationAction::AllowDiscardClose,
            ..BugCloseAdjudicationRule::dflt()
        },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::NonClosing),
        discard: Some(false),
        action: BugCloseAdjudicationAction::AllowNonClosing,
            ..BugCloseAdjudicationRule::dflt()
        },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Resolved),
        discard: Some(false),
        has_active_tickets: Some(true),
        action: BugCloseAdjudicationAction::DenyActiveTickets,
            ..BugCloseAdjudicationRule::dflt()
        },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Closed),
        discard: Some(false),
        has_active_tickets: Some(true),
        action: BugCloseAdjudicationAction::DenyActiveTickets,
            ..BugCloseAdjudicationRule::dflt()
        },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Resolved),
        discard: Some(false),
        has_active_tickets: Some(false),
        has_live_tasks: Some(true),
        action: BugCloseAdjudicationAction::DenyLiveTasks,
            ..BugCloseAdjudicationRule::dflt()
        },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Closed),
        discard: Some(false),
        has_active_tickets: Some(false),
        has_live_tasks: Some(true),
        action: BugCloseAdjudicationAction::DenyLiveTasks,
            ..BugCloseAdjudicationRule::dflt()
        },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Resolved),
        discard: Some(false),
        has_active_tickets: Some(false),
        has_live_tasks: Some(false),
        has_verified_delivery_after_reopen: Some(true),
        action: BugCloseAdjudicationAction::AllowVerifiedClose,
            ..BugCloseAdjudicationRule::dflt()
        },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Closed),
        discard: Some(false),
        has_active_tickets: Some(false),
        has_live_tasks: Some(false),
        has_verified_delivery_after_reopen: Some(true),
        action: BugCloseAdjudicationAction::AllowVerifiedClose,
            ..BugCloseAdjudicationRule::dflt()
        },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Resolved),
        discard: Some(false),
        has_active_tickets: Some(false),
        has_live_tasks: Some(false),
        has_verified_delivery_after_reopen: Some(false),
        has_unverified_code_delivery: Some(true),
        action: BugCloseAdjudicationAction::DenyMissingVerifiedDelivery,
            ..BugCloseAdjudicationRule::dflt()
        },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Closed),
        discard: Some(false),
        has_active_tickets: Some(false),
        has_live_tasks: Some(false),
        has_verified_delivery_after_reopen: Some(false),
        has_unverified_code_delivery: Some(true),
        action: BugCloseAdjudicationAction::DenyMissingVerifiedDelivery,
            ..BugCloseAdjudicationRule::dflt()
        },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Resolved),
        discard: Some(false),
        has_active_tickets: Some(false),
        has_live_tasks: Some(false),
        has_verified_delivery_after_reopen: Some(false),
        has_unverified_code_delivery: Some(false),
        has_explicit_resolution: Some(true),
        action: BugCloseAdjudicationAction::AllowVerifiedClose,
            ..BugCloseAdjudicationRule::dflt()
        },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Closed),
        discard: Some(false),
        has_active_tickets: Some(false),
        has_live_tasks: Some(false),
        has_verified_delivery_after_reopen: Some(false),
        has_unverified_code_delivery: Some(false),
        has_explicit_resolution: Some(true),
        action: BugCloseAdjudicationAction::AllowVerifiedClose,
            ..BugCloseAdjudicationRule::dflt()
        },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Resolved),
        discard: Some(false),
        has_active_tickets: Some(false),
        has_live_tasks: Some(false),
        has_verified_delivery_after_reopen: Some(false),
        has_unverified_code_delivery: Some(false),
        has_explicit_resolution: Some(false),
        action: BugCloseAdjudicationAction::DenyMissingVerifiedDelivery,
            ..BugCloseAdjudicationRule::dflt()
        },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Closed),
        discard: Some(false),
        has_active_tickets: Some(false),
        has_live_tasks: Some(false),
        has_verified_delivery_after_reopen: Some(false),
        has_unverified_code_delivery: Some(false),
        has_explicit_resolution: Some(false),
        action: BugCloseAdjudicationAction::DenyMissingVerifiedDelivery,
            ..BugCloseAdjudicationRule::dflt()
        },
];

/// Pure reopen-boundary eligibility predicate for Bug delivery evidence tasks.
pub fn is_task_eligible_for_bug_delivery_evidence(
    snap: &ha_types::TaskSnapshot,
    bug_id: &str,
    reopened_at: Option<&str>,
) -> bool {
    !snap.archived
        && snap.subagent_role.is_none()
        && snap.bug_ids.iter().any(|b| b.eq_ignore_ascii_case(bug_id))
        && reopened_at.is_none_or(|reopened| {
            snap.closed_at
                .as_deref()
                .is_some_and(|closed| closed > reopened)
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugTaskDeliveryEvidenceKind {
    Ignore,
    VerifiedDelivery,
    UnverifiedNonResolving,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugTaskDeliveryEvidenceFacts {
    pub task_matches_bug_and_active_archive: bool,
    pub eligible_for_reopen_evidence: bool,
    pub outcome_resolves_archive: bool,
    pub acceptance_allowed: bool,
    pub has_file_changes_or_non_resolving_outcome: bool,
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct BugTaskDeliveryEvidenceRule {
        pub task_matches_bug_and_active_archive: Option<bool>,
        pub eligible_for_reopen_evidence: Option<bool>,
        pub outcome_resolves_archive: Option<bool>,
        pub acceptance_allowed: Option<bool>,
        pub has_file_changes_or_non_resolving_outcome: Option<bool>,
        pub kind: BugTaskDeliveryEvidenceKind = BugTaskDeliveryEvidenceKind::Ignore,
    }
}

// @table:decisions object=BugTaskDeliveryEvidence module=bug-lifecycle
pub const BUG_TASK_DELIVERY_EVIDENCE_TABLE: &[BugTaskDeliveryEvidenceRule] = &[
    BugTaskDeliveryEvidenceRule { task_matches_bug_and_active_archive: Some(false), kind: BugTaskDeliveryEvidenceKind::Ignore,
            ..BugTaskDeliveryEvidenceRule::dflt()
        },
    BugTaskDeliveryEvidenceRule {
        task_matches_bug_and_active_archive: Some(true),
        eligible_for_reopen_evidence: Some(true),
        outcome_resolves_archive: Some(true),
        acceptance_allowed: Some(true),
        kind: BugTaskDeliveryEvidenceKind::VerifiedDelivery,
            ..BugTaskDeliveryEvidenceRule::dflt()
        },
    BugTaskDeliveryEvidenceRule {
        task_matches_bug_and_active_archive: Some(true),
        eligible_for_reopen_evidence: Some(false),
        has_file_changes_or_non_resolving_outcome: Some(true),
        kind: BugTaskDeliveryEvidenceKind::UnverifiedNonResolving,
            ..BugTaskDeliveryEvidenceRule::dflt()
        },
    BugTaskDeliveryEvidenceRule {
        task_matches_bug_and_active_archive: Some(true),
        eligible_for_reopen_evidence: Some(true),
        outcome_resolves_archive: Some(false),
        has_file_changes_or_non_resolving_outcome: Some(true),
        kind: BugTaskDeliveryEvidenceKind::UnverifiedNonResolving,
            ..BugTaskDeliveryEvidenceRule::dflt()
        },
    BugTaskDeliveryEvidenceRule {
        task_matches_bug_and_active_archive: Some(true),
        eligible_for_reopen_evidence: Some(true),
        outcome_resolves_archive: Some(true),
        acceptance_allowed: Some(false),
        has_file_changes_or_non_resolving_outcome: Some(true),
        kind: BugTaskDeliveryEvidenceKind::UnverifiedNonResolving,
            ..BugTaskDeliveryEvidenceRule::dflt()
        },
    BugTaskDeliveryEvidenceRule {
        task_matches_bug_and_active_archive: Some(true),
        eligible_for_reopen_evidence: Some(false),
        has_file_changes_or_non_resolving_outcome: Some(false),
        kind: BugTaskDeliveryEvidenceKind::Ignore,
            ..BugTaskDeliveryEvidenceRule::dflt()
        },
    BugTaskDeliveryEvidenceRule {
        task_matches_bug_and_active_archive: Some(true),
        eligible_for_reopen_evidence: Some(true),
        outcome_resolves_archive: Some(false),
        has_file_changes_or_non_resolving_outcome: Some(false),
        kind: BugTaskDeliveryEvidenceKind::Ignore,
            ..BugTaskDeliveryEvidenceRule::dflt()
        },
    BugTaskDeliveryEvidenceRule {
        task_matches_bug_and_active_archive: Some(true),
        eligible_for_reopen_evidence: Some(true),
        outcome_resolves_archive: Some(true),
        acceptance_allowed: Some(false),
        has_file_changes_or_non_resolving_outcome: Some(false),
        kind: BugTaskDeliveryEvidenceKind::Ignore,
            ..BugTaskDeliveryEvidenceRule::dflt()
        },
];

pub fn classify_bug_task_delivery_evidence(
    facts: BugTaskDeliveryEvidenceFacts,
) -> BugTaskDeliveryEvidenceKind {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(BUG_TASK_DELIVERY_EVIDENCE_TABLE, |r| {
        m(
            r.task_matches_bug_and_active_archive,
            facts.task_matches_bug_and_active_archive,
        ) && m(
            r.eligible_for_reopen_evidence,
            facts.eligible_for_reopen_evidence,
        ) && m(r.outcome_resolves_archive, facts.outcome_resolves_archive)
            && m(r.acceptance_allowed, facts.acceptance_allowed)
            && m(
                r.has_file_changes_or_non_resolving_outcome,
                facts.has_file_changes_or_non_resolving_outcome,
            )
    })
    .expect("unique table rule")
    .expect("BUG_TASK_DELIVERY_EVIDENCE_TABLE must be complete")
    .kind
}

pub fn is_non_resolving_bug_delivery_outcome(
    outcome: Option<ha_types::DeliveryOutcome>,
) -> bool {
    matches!(
        outcome,
        Some(
            ha_types::DeliveryOutcome::PlanProposed
                | ha_types::DeliveryOutcome::ExecutedPendingReview
                | ha_types::DeliveryOutcome::Rejected
        )
    )
}

/// Evaluates `BUG_CLOSE_ADJUDICATION_TABLE` via `appsdk_table_engine::find_rule` (`Mode::Unique`).
pub fn adjudicate_bug_close(
    facts: BugCloseAdjudicationFacts,
) -> Result<BugCloseAdjudicationAction, String> {
    let m_target = |opt: Option<BugCloseTargetKind>, actual: BugCloseTargetKind| {
        opt.is_none_or(|v| v == actual)
    };
    let m_bool = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let row = appsdk_table_engine::find_rule(BUG_CLOSE_ADJUDICATION_TABLE, |r| {
        m_target(r.target_kind, facts.target_kind)
            && m_bool(r.discard, facts.discard)
            && m_bool(r.has_active_tickets, facts.has_active_tickets)
            && m_bool(r.has_live_tasks, facts.has_live_tasks)
            && m_bool(
                r.has_verified_delivery_after_reopen,
                facts.has_verified_delivery_after_reopen,
            )
            && m_bool(
                r.has_unverified_code_delivery,
                facts.has_unverified_code_delivery,
            )
            && m_bool(r.has_explicit_resolution, facts.has_explicit_resolution)
    })
    .map_err(|code| format!("BUG_CLOSE_ADJUDICATION_TABLE conflict ({code})"))?
    .ok_or_else(|| "BUG_CLOSE_ADJUDICATION_TABLE no matching row".to_string())?;
    Ok(row.action)
}


#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugRollbackTrigger {
    Projection,
    PatrolReconcile,
    TicketRejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugIdleRollbackFacts {
    pub current_status: BugStatus,
    pub was_reopened: bool,
    pub has_active_work: bool,
    pub trigger: BugRollbackTrigger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugIdleRollbackAction {
    NoChange,
    RollbackToOpen,
    RollbackToReopened,
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct BugIdleRollbackRule {
        pub is_in_progress: Option<bool>,
        pub was_reopened: Option<bool>,
        pub has_active_work: Option<bool>,
        pub action: BugIdleRollbackAction = BugIdleRollbackAction::NoChange,
    }
}

// @table:decisions object=BugIdleRollback module=bug_fsm_op
// Single authoritative rollback table shared by read projection, patrol `system:reconcile`,
// and Ticket-rejection rollback. Never reverts Resolved/Closed/Open/Reopened bugs.
pub const BUG_IDLE_ROLLBACK_TABLE: &[BugIdleRollbackRule] = &[
    BugIdleRollbackRule { is_in_progress: Some(false), action: BugIdleRollbackAction::NoChange,
            ..BugIdleRollbackRule::dflt()
        },
    BugIdleRollbackRule { is_in_progress: Some(true), has_active_work: Some(true), action: BugIdleRollbackAction::NoChange,
            ..BugIdleRollbackRule::dflt()
        },
    BugIdleRollbackRule {
        is_in_progress: Some(true),
        was_reopened: Some(false),
        has_active_work: Some(false),
        action: BugIdleRollbackAction::RollbackToOpen,
            ..BugIdleRollbackRule::dflt()
        },
    BugIdleRollbackRule {
        is_in_progress: Some(true),
        was_reopened: Some(true),
        has_active_work: Some(false),
        action: BugIdleRollbackAction::RollbackToReopened,
            ..BugIdleRollbackRule::dflt()
        },
];

/// Evaluates `BUG_IDLE_ROLLBACK_TABLE` via `appsdk_table_engine::find_rule` (`Mode::Unique`).
pub fn evaluate_bug_idle_rollback(
    facts: BugIdleRollbackFacts,
) -> Result<BugIdleRollbackAction, String> {
    let is_in_progress = facts.current_status == BugStatus::InProgress;
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let _ = facts.trigger;
    let row = appsdk_table_engine::find_rule(BUG_IDLE_ROLLBACK_TABLE, |r| {
        m(r.is_in_progress, is_in_progress)
            && m(r.was_reopened, facts.was_reopened)
            && m(r.has_active_work, facts.has_active_work)
    })
    .map_err(|code| format!("BUG_IDLE_ROLLBACK_TABLE conflict ({code})"))?
    .ok_or_else(|| "BUG_IDLE_ROLLBACK_TABLE no matching row".to_string())?;
    Ok(row.action)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugDispatchReuseFacts {
    pub to_implicit: bool,
    pub has_active_ticket: bool,
    pub has_existing_open_task: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugDispatchReuseAction {
    WakeExplicitForExistingTicket,
    ReuseExistingTask,
    CreateExplicitIntakeTask,
    CreateImplicitExecutionTask,
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct BugDispatchReuseRule {
        pub to_implicit: Option<bool>,
        pub has_active_ticket: Option<bool>,
        pub has_existing_open_task: Option<bool>,
        pub action: BugDispatchReuseAction = BugDispatchReuseAction::WakeExplicitForExistingTicket,
    }
}

// @table:decisions object=BugDispatchReuse module=bug_fsm_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
pub const BUG_DISPATCH_REUSE_TABLE: &[BugDispatchReuseRule] = &[
    BugDispatchReuseRule {
        to_implicit: Some(false),
        has_active_ticket: Some(true),
        action: BugDispatchReuseAction::WakeExplicitForExistingTicket,
            ..BugDispatchReuseRule::dflt()
        },
    BugDispatchReuseRule {
        to_implicit: Some(false),
        has_active_ticket: Some(false),
        has_existing_open_task: Some(true),
        action: BugDispatchReuseAction::ReuseExistingTask,
            ..BugDispatchReuseRule::dflt()
        },
    BugDispatchReuseRule {
        to_implicit: Some(false),
        has_active_ticket: Some(false),
        has_existing_open_task: Some(false),
        action: BugDispatchReuseAction::CreateExplicitIntakeTask,
            ..BugDispatchReuseRule::dflt()
        },
    BugDispatchReuseRule {
        to_implicit: Some(true),
        has_existing_open_task: Some(true),
        action: BugDispatchReuseAction::ReuseExistingTask,
            ..BugDispatchReuseRule::dflt()
        },
    BugDispatchReuseRule {
        to_implicit: Some(true),
        has_existing_open_task: Some(false),
        action: BugDispatchReuseAction::CreateImplicitExecutionTask,
            ..BugDispatchReuseRule::dflt()
        },
];

pub fn evaluate_bug_dispatch_reuse(
    facts: BugDispatchReuseFacts,
) -> Result<BugDispatchReuseAction, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let row = appsdk_table_engine::find_rule(BUG_DISPATCH_REUSE_TABLE, |r| {
        m(r.to_implicit, facts.to_implicit)
            && m(r.has_active_ticket, facts.has_active_ticket)
            && m(r.has_existing_open_task, facts.has_existing_open_task)
    })
    .map_err(|code| format!("BUG_DISPATCH_REUSE_TABLE conflict ({code})"))?
    .ok_or_else(|| "BUG_DISPATCH_REUSE_TABLE no matching row".to_string())?;
    Ok(row.action)
}

const BUG_ZOMBIE_TICKET_REJECT_BLOCKED_STATES: &[BugStatus] = &[BugStatus::Resolved, BugStatus::Closed];

/// Pure evaluator for explicit `BugStatus` updates, driven by the operation table.
/// Orphan reconciliation is a projection rule and does not authorize ordinary
/// writes because those callers do not provide its work facts.
pub fn evaluate_bug_transition(
    rec: &BugRecord,
    target: BugStatus,
    from_zombie_ticket_reject: bool,
) -> Result<BugTransitionPlan, String> {
    let zombie_reject_block = BUG_ZOMBIE_TICKET_REJECT_BLOCKED_STATES.contains(&rec.status);
    if from_zombie_ticket_reject && zombie_reject_block {
        return Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::TaskTerminalMutationForbidden,
            &format!(
                "[ERP Bug 状态机拒绝] Bug `{}` 已处于 {:?}，禁止由驳回历史工单回退状态（如需重开请显式调用 bug.reopen）。",
                rec.bug_id, rec.status
            ),
        ));
    }
    if rec.status == target {
        return Ok(BugTransitionPlan {
            next_status: target,
            clear_resolution: false,
            increment_reopen_count: false,
        });
    }
    let from_state = rec.status;
    let table = bug_transitions();
    let reopen_target = if !from_zombie_ticket_reject && target == BugStatus::Open {
        crate::shared_chips::shared_fsm_transition_chip().run(
            &crate::shared_chips::SharedFsmTransitionPolicy {
                table,
                deny_reason: bug_deny_reason_for_chip,
            },
            crate::shared_chips::SharedFsmTransitionRequest {
                state: from_state,
                op: BugOp::Reopen,
                ctx: &(),
            },
        )
        .ok()
        
    } else {
        None
    };
    let effective_target = reopen_target.unwrap_or(target);
    let effective_state = effective_target;
    let selected_op = appsdk_table_engine::find_rule(ALL_BUG_OPS, |&op| {
        crate::shared_chips::shared_fsm_transition_chip().run(
            &crate::shared_chips::SharedFsmTransitionPolicy {
                table,
                deny_reason: bug_deny_reason_for_chip,
            },
            crate::shared_chips::SharedFsmTransitionRequest {
                state: from_state,
                op,
                ctx: &(),
            },
        ) == Ok(effective_state)
    })
    .map_err(str::to_owned)?;
    let Some(&selected_op) = selected_op else {
        return Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::InvalidInput,
            &format!(
                "[ERP Bug 状态机拒绝] Bug `{}` 不允许非法状态转移：{:?} -> {:?}（已关闭/未知状态请使用 bug.reopen 或置 status=\"reopened\" / \"closed\"）。",
                rec.bug_id, rec.status, effective_target
            ),
        ));
    };
    let clear_resolution = matches!(effective_target, BugStatus::Open | BugStatus::Reopened);
    let increment_reopen_count = selected_op == BugOp::Reopen;
    Ok(BugTransitionPlan {
        next_status: effective_target,
        clear_resolution,
        increment_reopen_count,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugDispatchGatePhase {
    Disabled,
    Full,
    AwaitingTriage,
    NoCandidates,
    Cooldown,
    Ready,
}

impl BugDispatchGatePhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Full => "full",
            Self::AwaitingTriage => "awaiting_triage",
            Self::NoCandidates => "no_candidates",
            Self::Cooldown => "cooldown",
            Self::Ready => "ready",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugDispatchGateFacts {
    pub enabled: bool,
    pub in_progress: usize,
    pub effective_target: usize,
    pub pending_triage: usize,
    pub open_count: usize,
    pub cooldown_remaining_secs: u64,
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct BugDispatchGateRule {
        pub enabled: Option<bool>,
        pub slots_full: Option<bool>,
        pub has_pending_triage: Option<bool>,
        pub has_open_candidates: Option<bool>,
        pub cooldown_active: Option<bool>,
        pub phase: BugDispatchGatePhase = BugDispatchGatePhase::Disabled,
    }
}

// @table:decisions object=BugDispatchGate module=bug_fsm_op
pub const BUG_DISPATCH_GATE_TABLE: &[BugDispatchGateRule] = &[
    BugDispatchGateRule { enabled: Some(false), phase: BugDispatchGatePhase::Disabled,
            ..BugDispatchGateRule::dflt()
        },
    BugDispatchGateRule { enabled: Some(true), slots_full: Some(true), phase: BugDispatchGatePhase::Full,
            ..BugDispatchGateRule::dflt()
        },
    BugDispatchGateRule {
        enabled: Some(true),
        slots_full: Some(false),
        has_pending_triage: Some(true),
        phase: BugDispatchGatePhase::AwaitingTriage,
            ..BugDispatchGateRule::dflt()
        },
    BugDispatchGateRule {
        enabled: Some(true),
        slots_full: Some(false),
        has_pending_triage: Some(false),
        has_open_candidates: Some(false),
        phase: BugDispatchGatePhase::NoCandidates,
            ..BugDispatchGateRule::dflt()
        },
    BugDispatchGateRule {
        enabled: Some(true),
        slots_full: Some(false),
        has_pending_triage: Some(false),
        has_open_candidates: Some(true),
        cooldown_active: Some(true),
        phase: BugDispatchGatePhase::Cooldown,
            ..BugDispatchGateRule::dflt()
        },
    BugDispatchGateRule {
        enabled: Some(true),
        slots_full: Some(false),
        has_pending_triage: Some(false),
        has_open_candidates: Some(true),
        cooldown_active: Some(false),
        phase: BugDispatchGatePhase::Ready,
            ..BugDispatchGateRule::dflt()
        },
];

/// Pure table-driven Bug dispatch gate evaluator shared by UI status projection and explicit form triggers.
pub fn evaluate_bug_dispatch_gate(facts: &BugDispatchGateFacts) -> (BugDispatchGatePhase, String) {
    let slots_full = facts.in_progress >= facts.effective_target;
    let has_pending_triage = facts.pending_triage > 0;
    let has_open_candidates = facts.open_count > 0;
    let cooldown_active = facts.cooldown_remaining_secs > 0;
    let phase = appsdk_table_engine::find_rule(BUG_DISPATCH_GATE_TABLE, |r| {
        r.enabled.is_none_or(|v| v == facts.enabled)
            && r.slots_full.is_none_or(|v| v == slots_full)
            && r.has_pending_triage
                .is_none_or(|v| v == has_pending_triage)
            && r.has_open_candidates
                .is_none_or(|v| v == has_open_candidates)
            && r.cooldown_active.is_none_or(|v| v == cooldown_active)
        })
        .expect("Bug dispatch gate rules must have a unique match")
        .map(|rule| rule.phase)
        .expect("Bug dispatch gate table must cover all input facts");

    let in_progress = facts.in_progress;
    let effective_target = facts.effective_target;
    let label = match phase {
        BugDispatchGatePhase::Disabled => "已关闭".to_string(),
        BugDispatchGatePhase::Full => format!("处理中 {in_progress}/{effective_target} · 已满"),
        BugDispatchGatePhase::AwaitingTriage => format!(
            "处理中 {in_progress}/{effective_target} · 待显式分诊 {} 单",
            facts.pending_triage
        ),
        BugDispatchGatePhase::NoCandidates => {
            format!("处理中 {in_progress}/{effective_target} · 无待派发 Bug")
        }
        BugDispatchGatePhase::Cooldown => {
            let mm = facts.cooldown_remaining_secs / 60;
            let ss = facts.cooldown_remaining_secs % 60;
            format!("处理中 {in_progress}/{effective_target} · 补齐冷却 {mm:02}:{ss:02}")
        }
        BugDispatchGatePhase::Ready => {
            format!("处理中 {in_progress}/{effective_target} · 即将补齐")
        }
    };
    (phase, label)
}

/// Canonical JSON serializer for `BugRecord` with FSM-evaluated `availableOperations` attached.
pub fn project_bug_with_ops(bug: &BugRecord) -> serde_json::Value {
    let ops = enabled_bug_operations(bug);
    let mut val = serde_json::json!(bug);
    if let Some(obj) = val.as_object_mut() {
        obj.insert("availableOperations".into(), serde_json::json!(ops));
    }
    val
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugChildParentReviewFacts {
    pub is_active_bug_child: bool,
    pub is_review_or_audit_role: bool,
    pub closed_after_reopen: bool,
    pub parent_has_valid_independent_review: bool,
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct BugChildParentReviewRule {
        pub is_active_bug_child: Option<bool>,
        pub is_review_or_audit_role: Option<bool>,
        pub closed_after_reopen: Option<bool>,
        pub parent_has_valid_independent_review: Option<bool>,
        pub eligible: bool = false,
    }
}

// @table:decisions object=BugChildParentReviewEligibility module=bug-lifecycle
pub const BUG_CHILD_PARENT_REVIEW_ELIGIBILITY_TABLE: &[BugChildParentReviewRule] = &[
    BugChildParentReviewRule {
        is_active_bug_child: Some(false),
        eligible: false,
        ..BugChildParentReviewRule::dflt()
    },
    BugChildParentReviewRule {
        is_active_bug_child: Some(true),
        is_review_or_audit_role: Some(true),
        eligible: false,
        ..BugChildParentReviewRule::dflt()
    },
    BugChildParentReviewRule {
        is_active_bug_child: Some(true),
        is_review_or_audit_role: Some(false),
        closed_after_reopen: Some(false),
        eligible: false,
        ..BugChildParentReviewRule::dflt()
    },
    BugChildParentReviewRule {
        is_active_bug_child: Some(true),
        is_review_or_audit_role: Some(false),
        closed_after_reopen: Some(true),
        parent_has_valid_independent_review: Some(false),
        eligible: false,
        ..BugChildParentReviewRule::dflt()
    },
    BugChildParentReviewRule {
        is_active_bug_child: Some(true),
        is_review_or_audit_role: Some(false),
        closed_after_reopen: Some(true),
        parent_has_valid_independent_review: Some(true),
        eligible: true,
        ..BugChildParentReviewRule::dflt()
    },
];

pub fn is_bug_child_delivery_backed_by_parent_review(facts: BugChildParentReviewFacts) -> bool {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(BUG_CHILD_PARENT_REVIEW_ELIGIBILITY_TABLE, |r| {
        m(r.is_active_bug_child, facts.is_active_bug_child)
            && m(r.is_review_or_audit_role, facts.is_review_or_audit_role)
            && m(r.closed_after_reopen, facts.closed_after_reopen)
            && m(
                r.parent_has_valid_independent_review,
                facts.parent_has_valid_independent_review,
            )
    })
    .expect("BUG_CHILD_PARENT_REVIEW_ELIGIBILITY_TABLE must be unique")
    .expect("BUG_CHILD_PARENT_REVIEW_ELIGIBILITY_TABLE must be complete")
    .eligible
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParentCloseOpenVerifiedBugAction {
    Allow,
    DenyOpenVerifiedBugs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParentCloseOpenVerifiedBugFacts {
    pub is_self_close: bool,
    pub outcome_is_succeeded: bool,
    pub is_user_facing_root: bool,
    pub has_open_verified_child_bugs: bool,
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ParentCloseOpenVerifiedBugRule {
        pub is_self_close: Option<bool>,
        pub outcome_is_succeeded: Option<bool>,
        pub is_user_facing_root: Option<bool>,
        pub has_open_verified_child_bugs: Option<bool>,
        pub action: ParentCloseOpenVerifiedBugAction = ParentCloseOpenVerifiedBugAction::Allow,
    }
}

// @table:decisions object=ParentCloseOpenVerifiedBugGate module=bug-lifecycle
pub const PARENT_CLOSE_OPEN_VERIFIED_BUG_GATE_TABLE: &[ParentCloseOpenVerifiedBugRule] = &[
    ParentCloseOpenVerifiedBugRule {
        is_self_close: Some(false),
        action: ParentCloseOpenVerifiedBugAction::Allow,
        ..ParentCloseOpenVerifiedBugRule::dflt()
    },
    ParentCloseOpenVerifiedBugRule {
        is_self_close: Some(true),
        outcome_is_succeeded: Some(false),
        action: ParentCloseOpenVerifiedBugAction::Allow,
        ..ParentCloseOpenVerifiedBugRule::dflt()
    },
    ParentCloseOpenVerifiedBugRule {
        is_self_close: Some(true),
        outcome_is_succeeded: Some(true),
        is_user_facing_root: Some(false),
        action: ParentCloseOpenVerifiedBugAction::Allow,
        ..ParentCloseOpenVerifiedBugRule::dflt()
    },
    ParentCloseOpenVerifiedBugRule {
        is_self_close: Some(true),
        outcome_is_succeeded: Some(true),
        is_user_facing_root: Some(true),
        has_open_verified_child_bugs: Some(false),
        action: ParentCloseOpenVerifiedBugAction::Allow,
        ..ParentCloseOpenVerifiedBugRule::dflt()
    },
    ParentCloseOpenVerifiedBugRule {
        is_self_close: Some(true),
        outcome_is_succeeded: Some(true),
        is_user_facing_root: Some(true),
        has_open_verified_child_bugs: Some(true),
        action: ParentCloseOpenVerifiedBugAction::DenyOpenVerifiedBugs,
        ..ParentCloseOpenVerifiedBugRule::dflt()
    },
];

pub fn evaluate_parent_close_open_verified_bug_gate(
    facts: ParentCloseOpenVerifiedBugFacts,
) -> ParentCloseOpenVerifiedBugAction {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(PARENT_CLOSE_OPEN_VERIFIED_BUG_GATE_TABLE, |r| {
        m(r.is_self_close, facts.is_self_close)
            && m(r.outcome_is_succeeded, facts.outcome_is_succeeded)
            && m(r.is_user_facing_root, facts.is_user_facing_root)
            && m(
                r.has_open_verified_child_bugs,
                facts.has_open_verified_child_bugs,
            )
    })
    .expect("PARENT_CLOSE_OPEN_VERIFIED_BUG_GATE_TABLE must be unique")
    .expect("PARENT_CLOSE_OPEN_VERIFIED_BUG_GATE_TABLE must be complete")
    .action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bug_2hop_whitebox_worker_parent_review_and_parent_close_gate_tables() {
        for is_active_bug_child in [false, true] {
            for is_review_or_audit_role in [false, true] {
                for closed_after_reopen in [false, true] {
                    for parent_has_valid_independent_review in [false, true] {
                        let expected = is_active_bug_child
                            && !is_review_or_audit_role
                            && closed_after_reopen
                            && parent_has_valid_independent_review;
                        let actual = is_bug_child_delivery_backed_by_parent_review(
                            BugChildParentReviewFacts {
                                is_active_bug_child,
                                is_review_or_audit_role,
                                closed_after_reopen,
                                parent_has_valid_independent_review,
                            },
                        );
                        assert_eq!(actual, expected);
                    }
                }
            }
        }

        for is_self_close in [false, true] {
            for outcome_is_succeeded in [false, true] {
                for is_user_facing_root in [false, true] {
                    for has_open_verified_child_bugs in [false, true] {
                        let expected = if is_self_close
                            && outcome_is_succeeded
                            && is_user_facing_root
                            && has_open_verified_child_bugs
                        {
                            ParentCloseOpenVerifiedBugAction::DenyOpenVerifiedBugs
                        } else {
                            ParentCloseOpenVerifiedBugAction::Allow
                        };
                        let actual = evaluate_parent_close_open_verified_bug_gate(
                            ParentCloseOpenVerifiedBugFacts {
                                is_self_close,
                                outcome_is_succeeded,
                                is_user_facing_root,
                                has_open_verified_child_bugs,
                            },
                        );
                        assert_eq!(actual, expected);
                    }
                }
            }
        }
    }
}

