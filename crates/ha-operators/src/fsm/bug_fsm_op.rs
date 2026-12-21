//! Pure FSM Operator for `Bug / Feature` ledger lifecycle and enabled operations.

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum BugState {
    Open,
    InProgress,
    Reopened,
    Resolved,
    Closed,
    Unknown,
}

impl BugState {
    const fn from_status(status: BugStatus) -> Self {
        match status {
            BugStatus::Open => Self::Open,
            BugStatus::InProgress => Self::InProgress,
            BugStatus::Reopened => Self::Reopened,
            BugStatus::Resolved => Self::Resolved,
            BugStatus::Closed => Self::Closed,
            BugStatus::Unknown => Self::Unknown,
        }
    }

    const fn into_status(self) -> BugStatus {
        match self {
            Self::Open => BugStatus::Open,
            Self::InProgress => BugStatus::InProgress,
            Self::Reopened => BugStatus::Reopened,
            Self::Resolved => BugStatus::Resolved,
            Self::Closed => BugStatus::Closed,
            Self::Unknown => BugStatus::Unknown,
        }
    }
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
    from: BugState,
    op: BugOp,
    to: BugState,
) -> OntologyTransitionRule<BugState, BugOp, ()> {
    OntologyTransitionRule {
        from,
        op,
        to,
        guard: bug_guard_allow,
    }
}

const BUG_ONTOLOGY_TRANSITIONS: &[OntologyTransitionRule<BugState, BugOp, ()>] = &[
    // DispatchTicket allowed in non-closed-like states
    bug_edge(BugState::Open, BugOp::DispatchTicket, BugState::Open),
    bug_edge(BugState::InProgress, BugOp::DispatchTicket, BugState::InProgress),
    bug_edge(BugState::Reopened, BugOp::DispatchTicket, BugState::Reopened),
    // StartProgress allowed from Open / Reopened
    bug_edge(BugState::Open, BugOp::StartProgress, BugState::InProgress),
    bug_edge(BugState::Reopened, BugOp::StartProgress, BugState::InProgress),
    // Resolve allowed from non-closed-like states
    bug_edge(BugState::Open, BugOp::Resolve, BugState::Resolved),
    bug_edge(BugState::InProgress, BugOp::Resolve, BugState::Resolved),
    bug_edge(BugState::Reopened, BugOp::Resolve, BugState::Resolved),
    // Close allowed from any non-Closed state (including Unknown for explicit fail-closed recovery)
    bug_edge(BugState::Open, BugOp::Close, BugState::Closed),
    bug_edge(BugState::InProgress, BugOp::Close, BugState::Closed),
    bug_edge(BugState::Reopened, BugOp::Close, BugState::Closed),
    bug_edge(BugState::Resolved, BugOp::Close, BugState::Closed),
    bug_edge(BugState::Unknown, BugOp::Close, BugState::Closed),
    // Reopen allowed from closed-like states and Unknown (explicit recovery to Reopened)
    bug_edge(BugState::Resolved, BugOp::Reopen, BugState::Reopened),
    bug_edge(BugState::Closed, BugOp::Reopen, BugState::Reopened),
    bug_edge(BugState::Unknown, BugOp::Reopen, BugState::Reopened),
    // Audit allowed in every state
    bug_edge(BugState::Open, BugOp::Audit, BugState::Open),
    bug_edge(BugState::InProgress, BugOp::Audit, BugState::InProgress),
    bug_edge(BugState::Reopened, BugOp::Audit, BugState::Reopened),
    bug_edge(BugState::Resolved, BugOp::Audit, BugState::Resolved),
    bug_edge(BugState::Closed, BugOp::Audit, BugState::Closed),
    bug_edge(BugState::Unknown, BugOp::Audit, BugState::Unknown),
];

fn bug_transitions() -> &'static Transitions<'static, BugState, BugOp, ()> {
    static TRANSITIONS: OnceLock<Transitions<'static, BugState, BugOp, ()>> = OnceLock::new();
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

fn bug_deny_reason_for_chip(state: BugState, op: BugOp) -> &'static str {
    bug_deny_reason(state.into_status(), op)
}

/// Pure ontology-bound operation-enablement query for `BugRecord`.
pub fn enabled_bug_operations(rec: &BugRecord) -> Vec<EnabledOp<BugOp>> {
    let state = BugState::from_status(rec.status);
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
            state: BugState::from_status(status),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugCloseAdjudicationRule {
    pub target_kind: Option<BugCloseTargetKind>,
    pub discard: Option<bool>,
    pub has_active_tickets: Option<bool>,
    pub has_live_tasks: Option<bool>,
    pub has_verified_delivery_after_reopen: Option<bool>,
    pub has_unverified_code_delivery: Option<bool>,
    pub has_explicit_resolution: Option<bool>,
    pub action: BugCloseAdjudicationAction,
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
        has_active_tickets: None,
        has_live_tasks: None,
        has_verified_delivery_after_reopen: None,
        has_unverified_code_delivery: None,
        has_explicit_resolution: None,
        action: BugCloseAdjudicationAction::DenyDiscardRequiresClosed,
    },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Closed),
        discard: Some(true),
        has_active_tickets: None,
        has_live_tasks: None,
        has_verified_delivery_after_reopen: None,
        has_unverified_code_delivery: None,
        has_explicit_resolution: None,
        action: BugCloseAdjudicationAction::AllowDiscardClose,
    },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::NonClosing),
        discard: Some(false),
        has_active_tickets: None,
        has_live_tasks: None,
        has_verified_delivery_after_reopen: None,
        has_unverified_code_delivery: None,
        has_explicit_resolution: None,
        action: BugCloseAdjudicationAction::AllowNonClosing,
    },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Resolved),
        discard: Some(false),
        has_active_tickets: Some(true),
        has_live_tasks: None,
        has_verified_delivery_after_reopen: None,
        has_unverified_code_delivery: None,
        has_explicit_resolution: None,
        action: BugCloseAdjudicationAction::DenyActiveTickets,
    },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Closed),
        discard: Some(false),
        has_active_tickets: Some(true),
        has_live_tasks: None,
        has_verified_delivery_after_reopen: None,
        has_unverified_code_delivery: None,
        has_explicit_resolution: None,
        action: BugCloseAdjudicationAction::DenyActiveTickets,
    },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Resolved),
        discard: Some(false),
        has_active_tickets: Some(false),
        has_live_tasks: Some(true),
        has_verified_delivery_after_reopen: None,
        has_unverified_code_delivery: None,
        has_explicit_resolution: None,
        action: BugCloseAdjudicationAction::DenyLiveTasks,
    },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Closed),
        discard: Some(false),
        has_active_tickets: Some(false),
        has_live_tasks: Some(true),
        has_verified_delivery_after_reopen: None,
        has_unverified_code_delivery: None,
        has_explicit_resolution: None,
        action: BugCloseAdjudicationAction::DenyLiveTasks,
    },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Resolved),
        discard: Some(false),
        has_active_tickets: Some(false),
        has_live_tasks: Some(false),
        has_verified_delivery_after_reopen: Some(true),
        has_unverified_code_delivery: None,
        has_explicit_resolution: None,
        action: BugCloseAdjudicationAction::AllowVerifiedClose,
    },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Closed),
        discard: Some(false),
        has_active_tickets: Some(false),
        has_live_tasks: Some(false),
        has_verified_delivery_after_reopen: Some(true),
        has_unverified_code_delivery: None,
        has_explicit_resolution: None,
        action: BugCloseAdjudicationAction::AllowVerifiedClose,
    },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Resolved),
        discard: Some(false),
        has_active_tickets: Some(false),
        has_live_tasks: Some(false),
        has_verified_delivery_after_reopen: Some(false),
        has_unverified_code_delivery: Some(true),
        has_explicit_resolution: None,
        action: BugCloseAdjudicationAction::DenyMissingVerifiedDelivery,
    },
    BugCloseAdjudicationRule {
        target_kind: Some(BugCloseTargetKind::Closed),
        discard: Some(false),
        has_active_tickets: Some(false),
        has_live_tasks: Some(false),
        has_verified_delivery_after_reopen: Some(false),
        has_unverified_code_delivery: Some(true),
        has_explicit_resolution: None,
        action: BugCloseAdjudicationAction::DenyMissingVerifiedDelivery,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugTaskDeliveryEvidenceRule {
    pub task_matches_bug_and_active_archive: Option<bool>,
    pub eligible_for_reopen_evidence: Option<bool>,
    pub outcome_resolves_archive: Option<bool>,
    pub acceptance_allowed: Option<bool>,
    pub has_file_changes_or_non_resolving_outcome: Option<bool>,
    pub kind: BugTaskDeliveryEvidenceKind,
}

// @table:decisions object=BugTaskDeliveryEvidence module=bug-lifecycle
pub const BUG_TASK_DELIVERY_EVIDENCE_TABLE: &[BugTaskDeliveryEvidenceRule] = &[
    BugTaskDeliveryEvidenceRule {
        task_matches_bug_and_active_archive: Some(false),
        eligible_for_reopen_evidence: None,
        outcome_resolves_archive: None,
        acceptance_allowed: None,
        has_file_changes_or_non_resolving_outcome: None,
        kind: BugTaskDeliveryEvidenceKind::Ignore,
    },
    BugTaskDeliveryEvidenceRule {
        task_matches_bug_and_active_archive: Some(true),
        eligible_for_reopen_evidence: Some(true),
        outcome_resolves_archive: Some(true),
        acceptance_allowed: Some(true),
        has_file_changes_or_non_resolving_outcome: None,
        kind: BugTaskDeliveryEvidenceKind::VerifiedDelivery,
    },
    BugTaskDeliveryEvidenceRule {
        task_matches_bug_and_active_archive: Some(true),
        eligible_for_reopen_evidence: Some(false),
        outcome_resolves_archive: None,
        acceptance_allowed: None,
        has_file_changes_or_non_resolving_outcome: Some(true),
        kind: BugTaskDeliveryEvidenceKind::UnverifiedNonResolving,
    },
    BugTaskDeliveryEvidenceRule {
        task_matches_bug_and_active_archive: Some(true),
        eligible_for_reopen_evidence: Some(true),
        outcome_resolves_archive: Some(false),
        acceptance_allowed: None,
        has_file_changes_or_non_resolving_outcome: Some(true),
        kind: BugTaskDeliveryEvidenceKind::UnverifiedNonResolving,
    },
    BugTaskDeliveryEvidenceRule {
        task_matches_bug_and_active_archive: Some(true),
        eligible_for_reopen_evidence: Some(true),
        outcome_resolves_archive: Some(true),
        acceptance_allowed: Some(false),
        has_file_changes_or_non_resolving_outcome: Some(true),
        kind: BugTaskDeliveryEvidenceKind::UnverifiedNonResolving,
    },
    BugTaskDeliveryEvidenceRule {
        task_matches_bug_and_active_archive: Some(true),
        eligible_for_reopen_evidence: Some(false),
        outcome_resolves_archive: None,
        acceptance_allowed: None,
        has_file_changes_or_non_resolving_outcome: Some(false),
        kind: BugTaskDeliveryEvidenceKind::Ignore,
    },
    BugTaskDeliveryEvidenceRule {
        task_matches_bug_and_active_archive: Some(true),
        eligible_for_reopen_evidence: Some(true),
        outcome_resolves_archive: Some(false),
        acceptance_allowed: None,
        has_file_changes_or_non_resolving_outcome: Some(false),
        kind: BugTaskDeliveryEvidenceKind::Ignore,
    },
    BugTaskDeliveryEvidenceRule {
        task_matches_bug_and_active_archive: Some(true),
        eligible_for_reopen_evidence: Some(true),
        outcome_resolves_archive: Some(true),
        acceptance_allowed: Some(false),
        has_file_changes_or_non_resolving_outcome: Some(false),
        kind: BugTaskDeliveryEvidenceKind::Ignore,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugIdleRollbackRule {
    pub is_in_progress: Option<bool>,
    pub was_reopened: Option<bool>,
    pub has_active_work: Option<bool>,
    pub action: BugIdleRollbackAction,
}

// @table:decisions object=BugIdleRollback module=bug_fsm_op
// Single authoritative rollback table shared by read projection, patrol `system:reconcile`,
// and Ticket-rejection rollback. Never reverts Resolved/Closed/Open/Reopened bugs.
pub const BUG_IDLE_ROLLBACK_TABLE: &[BugIdleRollbackRule] = &[
    BugIdleRollbackRule {
        is_in_progress: Some(false),
        was_reopened: None,
        has_active_work: None,
        action: BugIdleRollbackAction::NoChange,
    },
    BugIdleRollbackRule {
        is_in_progress: Some(true),
        was_reopened: None,
        has_active_work: Some(true),
        action: BugIdleRollbackAction::NoChange,
    },
    BugIdleRollbackRule {
        is_in_progress: Some(true),
        was_reopened: Some(false),
        has_active_work: Some(false),
        action: BugIdleRollbackAction::RollbackToOpen,
    },
    BugIdleRollbackRule {
        is_in_progress: Some(true),
        was_reopened: Some(true),
        has_active_work: Some(false),
        action: BugIdleRollbackAction::RollbackToReopened,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugDispatchReuseRule {
    pub to_implicit: Option<bool>,
    pub has_active_ticket: Option<bool>,
    pub has_existing_open_task: Option<bool>,
    pub action: BugDispatchReuseAction,
}

// @table:decisions object=BugDispatchReuse module=bug_fsm_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
pub const BUG_DISPATCH_REUSE_TABLE: &[BugDispatchReuseRule] = &[
    BugDispatchReuseRule {
        to_implicit: Some(false),
        has_active_ticket: Some(true),
        has_existing_open_task: None,
        action: BugDispatchReuseAction::WakeExplicitForExistingTicket,
    },
    BugDispatchReuseRule {
        to_implicit: Some(false),
        has_active_ticket: Some(false),
        has_existing_open_task: Some(true),
        action: BugDispatchReuseAction::ReuseExistingTask,
    },
    BugDispatchReuseRule {
        to_implicit: Some(false),
        has_active_ticket: Some(false),
        has_existing_open_task: Some(false),
        action: BugDispatchReuseAction::CreateExplicitIntakeTask,
    },
    BugDispatchReuseRule {
        to_implicit: Some(true),
        has_active_ticket: None,
        has_existing_open_task: Some(true),
        action: BugDispatchReuseAction::ReuseExistingTask,
    },
    BugDispatchReuseRule {
        to_implicit: Some(true),
        has_active_ticket: None,
        has_existing_open_task: Some(false),
        action: BugDispatchReuseAction::CreateImplicitExecutionTask,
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

const BUG_ZOMBIE_TICKET_REJECT_BLOCKED_STATES: &[BugStatus] =
    &[BugStatus::Resolved, BugStatus::Closed];

/// Pure evaluator for explicit `BugStatus` updates, driven by the operation table.
/// Orphan reconciliation is a projection rule and does not authorize ordinary
/// writes because those callers do not provide its work facts.
pub fn evaluate_bug_transition(
    rec: &BugRecord,
    target: BugStatus,
    from_zombie_ticket_reject: bool,
) -> Result<BugTransitionPlan, String> {
    let zombie_reject_block = appsdk_table_engine::find_rule(
        BUG_ZOMBIE_TICKET_REJECT_BLOCKED_STATES,
        |status| *status == rec.status,
    )
    .map_err(|error| error.to_string())?
    .is_some();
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
    let from_state = BugState::from_status(rec.status);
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
        .map(BugState::into_status)
    } else {
        None
    };
    let effective_target = reopen_target.unwrap_or(target);
    let effective_state = BugState::from_status(effective_target);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugDispatchGateRule {
    pub enabled: Option<bool>,
    pub slots_full: Option<bool>,
    pub has_pending_triage: Option<bool>,
    pub has_open_candidates: Option<bool>,
    pub cooldown_active: Option<bool>,
    pub phase: BugDispatchGatePhase,
}

// @table:decisions object=BugDispatchGate module=bug_fsm_op
pub const BUG_DISPATCH_GATE_TABLE: &[BugDispatchGateRule] = &[
    BugDispatchGateRule {
        enabled: Some(false),
        slots_full: None,
        has_pending_triage: None,
        has_open_candidates: None,
        cooldown_active: None,
        phase: BugDispatchGatePhase::Disabled,
    },
    BugDispatchGateRule {
        enabled: Some(true),
        slots_full: Some(true),
        has_pending_triage: None,
        has_open_candidates: None,
        cooldown_active: None,
        phase: BugDispatchGatePhase::Full,
    },
    BugDispatchGateRule {
        enabled: Some(true),
        slots_full: Some(false),
        has_pending_triage: Some(true),
        has_open_candidates: None,
        cooldown_active: None,
        phase: BugDispatchGatePhase::AwaitingTriage,
    },
    BugDispatchGateRule {
        enabled: Some(true),
        slots_full: Some(false),
        has_pending_triage: Some(false),
        has_open_candidates: Some(false),
        cooldown_active: None,
        phase: BugDispatchGatePhase::NoCandidates,
    },
    BugDispatchGateRule {
        enabled: Some(true),
        slots_full: Some(false),
        has_pending_triage: Some(false),
        has_open_candidates: Some(true),
        cooldown_active: Some(true),
        phase: BugDispatchGatePhase::Cooldown,
    },
    BugDispatchGateRule {
        enabled: Some(true),
        slots_full: Some(false),
        has_pending_triage: Some(false),
        has_open_candidates: Some(true),
        cooldown_active: Some(false),
        phase: BugDispatchGatePhase::Ready,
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

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::BugKind;

    fn mk_bug(status: BugStatus) -> BugRecord {
        BugRecord {
            bug_id: "BUG-p1-0001".into(),
            project_id: "p1".into(),
            kind: BugKind::Bug,
            title: "crash".into(),
            description: "repro".into(),
            status,
            severity: Some("P1".into()),
            source: "user".into(),
            reopen_count: 0,
            reopened_at: None,
            discarded: false,
            tags: vec![],
            evidence: vec![],
            linked_ticket_ids: vec![],
            resolution: Some("fixed".into()),
            created_by: "user".into(),
            created_at: "2026-12-09T00:00:00Z".into(),
            updated_at: "2026-12-09T00:00:00Z".into(),
        }
    }

    #[test]
    fn bug_fsm_enforces_reopen_resolution_clearing_and_zombie_protection() {
        let resolved = mk_bug(BugStatus::Resolved);
        let ops = enabled_bug_operations(&resolved);
        assert!(ops.iter().find(|o| o.op == BugOp::Reopen).unwrap().enabled);
        assert!(!ops.iter().find(|o| o.op == BugOp::DispatchTicket).unwrap().enabled);
        assert!(evaluate_bug_transition(&resolved, BugStatus::Open, true).is_err());

        let reopen_plan = evaluate_bug_transition(&resolved, BugStatus::Reopened, false).unwrap();
        assert!(reopen_plan.clear_resolution);
        assert!(reopen_plan.increment_reopen_count);

        let closed = mk_bug(BugStatus::Closed);
        let closed_open_plan = evaluate_bug_transition(&closed, BugStatus::Open, false).unwrap();
        assert_eq!(closed_open_plan.next_status, BugStatus::Reopened);
        assert!(closed_open_plan.clear_resolution);
        assert!(closed_open_plan.increment_reopen_count);

        // Static table integrity + Unknown state fail-closed recovery check
        assert!(!is_bug_op_enabled(BugStatus::Unknown, BugOp::DispatchTicket));
        assert!(!is_bug_op_enabled(BugStatus::Unknown, BugOp::Resolve));
        assert!(is_bug_op_enabled(BugStatus::Unknown, BugOp::Reopen));
        assert!(is_bug_op_enabled(BugStatus::Unknown, BugOp::Close));
    }

    #[test]
    fn bug_dispatch_gate_table_covers_all_boolean_combinations() {
        for enabled in [false, true] {
            for in_progress in [0usize, 2usize] {
                for pending_triage in [0usize, 1usize] {
                    for open_count in [0usize, 3usize] {
                        for cooldown_remaining_secs in [0u64, 90u64] {
                            let (phase, label) = evaluate_bug_dispatch_gate(&BugDispatchGateFacts {
                                enabled,
                                in_progress,
                                effective_target: 2,
                                pending_triage,
                                open_count,
                                cooldown_remaining_secs,
                            });
                            assert!(!label.is_empty());
                            if !enabled {
                                assert_eq!(phase, BugDispatchGatePhase::Disabled);
                            } else if in_progress >= 2 {
                                assert_eq!(phase, BugDispatchGatePhase::Full);
                            } else if pending_triage > 0 {
                                assert_eq!(phase, BugDispatchGatePhase::AwaitingTriage);
                            } else if open_count == 0 {
                                assert_eq!(phase, BugDispatchGatePhase::NoCandidates);
                            } else if cooldown_remaining_secs > 0 {
                                assert_eq!(phase, BugDispatchGatePhase::Cooldown);
                            } else {
                                assert_eq!(phase, BugDispatchGatePhase::Ready);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn ordinary_transition_does_not_use_orphan_reconciliation_without_work_facts() {
        let rec = mk_bug(BugStatus::InProgress);

        assert!(
            evaluate_bug_transition(&rec, BugStatus::Open, false).is_err(),
            "orphan reconciliation requires has_active_work and cannot authorize a normal update"
        );
    }

    #[test]
    fn bug_close_idle_rollback_and_dispatch_reuse_tables_are_exhaustive_and_unique() {
        for target_kind in [
            BugCloseTargetKind::NonClosing,
            BugCloseTargetKind::Resolved,
            BugCloseTargetKind::Closed,
        ] {
            for discard in [false, true] {
                for has_active_tickets in [false, true] {
                    for has_live_tasks in [false, true] {
                        for has_verified_delivery_after_reopen in [false, true] {
                            for has_unverified_code_delivery in [false, true] {
                                for has_explicit_resolution in [false, true] {
                                    let action = adjudicate_bug_close(BugCloseAdjudicationFacts {
                                        target_kind,
                                        discard,
                                        has_active_tickets,
                                        has_live_tasks,
                                        has_verified_delivery_after_reopen,
                                        has_unverified_code_delivery,
                                        has_explicit_resolution,
                                    })
                                    .expect("unique match required");
                                    if discard {
                                        if target_kind == BugCloseTargetKind::Closed {
                                            assert_eq!(
                                                action,
                                                BugCloseAdjudicationAction::AllowDiscardClose
                                            );
                                        } else {
                                            assert_eq!(
                                                action,
                                                BugCloseAdjudicationAction::DenyDiscardRequiresClosed
                                            );
                                        }
                                    } else if target_kind == BugCloseTargetKind::NonClosing {
                                        assert_eq!(
                                            action,
                                            BugCloseAdjudicationAction::AllowNonClosing
                                        );
                                    } else if has_active_tickets {
                                        assert_eq!(
                                            action,
                                            BugCloseAdjudicationAction::DenyActiveTickets
                                        );
                                    } else if has_live_tasks {
                                        assert_eq!(
                                            action,
                                            BugCloseAdjudicationAction::DenyLiveTasks
                                        );
                                    } else if has_verified_delivery_after_reopen {
                                        assert_eq!(
                                            action,
                                            BugCloseAdjudicationAction::AllowVerifiedClose
                                        );
                                    } else if has_unverified_code_delivery
                                        || !has_explicit_resolution
                                    {
                                        assert_eq!(
                                            action,
                                            BugCloseAdjudicationAction::DenyMissingVerifiedDelivery
                                        );
                                    } else {
                                        assert_eq!(
                                            action,
                                            BugCloseAdjudicationAction::AllowVerifiedClose
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        for status in [
            BugStatus::Open,
            BugStatus::InProgress,
            BugStatus::Reopened,
            BugStatus::Resolved,
            BugStatus::Closed,
            BugStatus::Unknown,
        ] {
            for was_reopened in [false, true] {
                for has_active_work in [false, true] {
                    let action = evaluate_bug_idle_rollback(BugIdleRollbackFacts {
                        current_status: status,
                        was_reopened,
                        has_active_work,
                        trigger: BugRollbackTrigger::PatrolReconcile,
                    })
                    .expect("unique rollback row required");
                    if status != BugStatus::InProgress || has_active_work {
                        assert_eq!(action, BugIdleRollbackAction::NoChange);
                    } else if was_reopened {
                        assert_eq!(action, BugIdleRollbackAction::RollbackToReopened);
                    } else {
                        assert_eq!(action, BugIdleRollbackAction::RollbackToOpen);
                    }
                }
            }
        }

        for to_implicit in [false, true] {
            for has_active_ticket in [false, true] {
                for has_existing_open_task in [false, true] {
                    assert!(evaluate_bug_dispatch_reuse(BugDispatchReuseFacts {
                        to_implicit,
                        has_active_ticket,
                        has_existing_open_task,
                    })
                    .is_ok());
                }
            }
        }
    }

    #[test]
    fn bug_ontology_transitions_reject_duplicates_and_missing_edges_deterministically() {
        let dup_rules = [
            bug_edge(BugState::Open, BugOp::Resolve, BugState::Resolved),
            bug_edge(BugState::Open, BugOp::Resolve, BugState::Closed),
        ];
        assert!(matches!(
            ha_ontology().transitions("Bug", &dup_rules),
            Err("TABLE_RULE_AMBIGUOUS")
        ));
        assert_eq!(
            bug_transitions().transition(BugState::Closed, BugOp::DispatchTicket, &()),
            Err("ONTOLOGY_TRANSITION_MISSING")
        );
    }

    #[test]
    fn bug_task_delivery_evidence_table_covers_all_32_combinations_uniquely() {
        for task_matches_bug_and_active_archive in [false, true] {
            for eligible_for_reopen_evidence in [false, true] {
                for outcome_resolves_archive in [false, true] {
                    for acceptance_allowed in [false, true] {
                        for has_file_changes_or_non_resolving_outcome in [false, true] {
                            let actual = classify_bug_task_delivery_evidence(
                                BugTaskDeliveryEvidenceFacts {
                                    task_matches_bug_and_active_archive,
                                    eligible_for_reopen_evidence,
                                    outcome_resolves_archive,
                                    acceptance_allowed,
                                    has_file_changes_or_non_resolving_outcome,
                                },
                            );
                            let expected = if !task_matches_bug_and_active_archive {
                                BugTaskDeliveryEvidenceKind::Ignore
                            } else if eligible_for_reopen_evidence
                                && outcome_resolves_archive
                                && acceptance_allowed
                            {
                                BugTaskDeliveryEvidenceKind::VerifiedDelivery
                            } else if has_file_changes_or_non_resolving_outcome {
                                BugTaskDeliveryEvidenceKind::UnverifiedNonResolving
                            } else {
                                BugTaskDeliveryEvidenceKind::Ignore
                            };
                            assert_eq!(actual, expected);
                        }
                    }
                }
            }
        }
        assert!(is_non_resolving_bug_delivery_outcome(Some(
            ha_types::DeliveryOutcome::PlanProposed
        )));
        assert!(is_non_resolving_bug_delivery_outcome(Some(
            ha_types::DeliveryOutcome::ExecutedPendingReview
        )));
        assert!(is_non_resolving_bug_delivery_outcome(Some(
            ha_types::DeliveryOutcome::Rejected
        )));
        assert!(!is_non_resolving_bug_delivery_outcome(Some(
            ha_types::DeliveryOutcome::VerifiedDelivered
        )));
        assert!(!is_non_resolving_bug_delivery_outcome(None));
    }
}
