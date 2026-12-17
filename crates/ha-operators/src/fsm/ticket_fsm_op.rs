//! Ticket Lifecycle FSM, Ticket Binding Policy & Journal Fold Operator.
//!
//! Consumes Direction A's `dispatch_policy_op::SWARM_DISPATCH_ADMISSION_TABLE` directly
//! (zero duplicate `SWARM_DISPATCH_KIND_TABLE` / `TICKET_KIND_SPEC_TABLE`):
//! - `ticket.create` admission delegates 100% to `evaluate_dispatch_kind_admission`.
//! - Historical tickets persisted prior to Contract 1 (`"task"`, `"review"`, `"subticket"`, `"audit"`)
//!   remain readable without allowing new fuzzy or internal-review ticket creation.
//! - Formal resolution (`TicketOp::Resolve` / `ticket.resolve` / `system:reconcile`) consumes the
//!   single zero-IO engineering delivery acceptance verdict (`has_valid_ok_review`).

use super::dispatch_policy_op::{
    evaluate_dispatch_kind_admission, lookup_admission_by_task_kind, lookup_admission_by_wire_kind,
    DispatchReviewPolicy, SwarmDispatchAdmissionRow,
};
use super::object_coupling_table::ha_ontology;
#[cfg(test)]
use super::table_engine::TransitionRule;
use super::EnabledOp;
use ha_types::{BugKind, JournalEntry, TaskCategory, TaskKind, TicketRecord, TicketStatus};
use pipeline_runtime::ontology::{TransitionRule as OntologyTransitionRule, Transitions};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketOp {
    Triage,
    StartProgress,
    DispatchTask,
    Resolve,
    Reject,
    Reopen,
    Audit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TicketState {
    Open,
    Triaged,
    InProgress,
    Resolved,
    Rejected,
    Unknown,
}

impl TicketState {
    const fn from_status(status: TicketStatus) -> Self {
        match status {
            TicketStatus::Open => Self::Open,
            TicketStatus::Triaged => Self::Triaged,
            TicketStatus::InProgress => Self::InProgress,
            TicketStatus::Resolved => Self::Resolved,
            TicketStatus::Rejected => Self::Rejected,
            TicketStatus::Unknown => Self::Unknown,
        }
    }

    const fn into_status(self) -> TicketStatus {
        match self {
            Self::Open => TicketStatus::Open,
            Self::Triaged => TicketStatus::Triaged,
            Self::InProgress => TicketStatus::InProgress,
            Self::Resolved => TicketStatus::Resolved,
            Self::Rejected => TicketStatus::Rejected,
            Self::Unknown => TicketStatus::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct TicketTransitionFacts {
    enforce_review_receipt: bool,
    needs_review: bool,
    has_valid_ok_review: bool,
}

fn ticket_guard_ok(_: &TicketTransitionFacts) -> Result<(), &'static str> {
    Ok(())
}

fn ticket_guard_resolve(facts: &TicketTransitionFacts) -> Result<(), &'static str> {
    if facts.enforce_review_receipt && facts.needs_review && !facts.has_valid_ok_review {
        Err("ERP_REVIEW_RECEIPT_MISSING")
    } else {
        Ok(())
    }
}

const fn ticket_edge(
    from: TicketState,
    op: TicketOp,
    to: TicketState,
) -> OntologyTransitionRule<TicketState, TicketOp, TicketTransitionFacts> {
    OntologyTransitionRule {
        from,
        op,
        to,
        guard: match op {
            TicketOp::Resolve => ticket_guard_resolve,
            _ => ticket_guard_ok,
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketKindPolicy {
    pub canonical_kind: &'static str,
    pub require_bug_ids: bool,
    pub expected_bug_kind: Option<BugKind>,
    pub requires_review: bool,
    pub admission: &'static SwarmDispatchAdmissionRow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketKindSpecView {
    pub kind: &'static str,
    pub require_bug_ids: bool,
    pub expected_bug_kind: Option<BugKind>,
    pub requires_review: bool,
    pub default_task_kind: TaskKind,
}

/// Pure zero-table projection from Direction A's `SWARM_DISPATCH_ADMISSION_TABLE`
/// (with read-only compatibility for legacy pre-migration ticket records in `tickets.jsonl`).
pub fn lookup_ticket_kind_spec(raw_kind: &str) -> Option<TicketKindSpecView> {
    let norm = raw_kind.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return None;
    }
    if let Some(row) = lookup_admission_by_wire_kind(&norm) {
        return Some(TicketKindSpecView {
            kind: row.wire_name,
            require_bug_ids: row.archive_requirement.requires_archive(),
            expected_bug_kind: row.archive_requirement.expected_single_bug_kind(),
            requires_review: row.review_policy != DispatchReviewPolicy::Exempt,
            default_task_kind: row.task_kind,
        });
    }
    // Historical read-only compatibility for pre-Contract-1 persisted tickets in `tickets.jsonl`
    // (NOT accepted by `classify_ticket_dispatch_kind` for new ticket creation).
    match norm.as_str() {
        "task" => Some(TicketKindSpecView {
            kind: "task",
            require_bug_ids: false,
            expected_bug_kind: None,
            requires_review: false,
            default_task_kind: TaskKind::Fast,
        }),
        "review" | "subticket" | "audit" => Some(TicketKindSpecView {
            kind: "review",
            require_bug_ids: false,
            expected_bug_kind: None,
            requires_review: false,
            default_task_kind: TaskKind::Search,
        }),
        _ => None,
    }
}

pub fn lookup_swarm_dispatch_spec_for_task_kind(task_kind: TaskKind) -> TicketKindSpecView {
    let row = lookup_admission_by_task_kind(task_kind);
    TicketKindSpecView {
        kind: row.wire_name,
        require_bug_ids: row.archive_requirement.requires_archive(),
        expected_bug_kind: row.archive_requirement.expected_single_bug_kind(),
        requires_review: row.review_policy != DispatchReviewPolicy::Exempt,
        default_task_kind: row.task_kind,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TicketProjection {
    pub tickets: Vec<TicketRecord>,
}

impl TicketProjection {
}

pub fn ticket_kind_requires_review(raw_kind: &str) -> bool {
    lookup_ticket_kind_spec(raw_kind).is_some_and(|r| r.requires_review)
}

/// Maps a Ticket `kind` string to its canonical `TaskKind` via `SWARM_DISPATCH_ADMISSION_TABLE`
/// (preserving historical read-only compatibility for legacy `"task"`/`"review"`/`"subticket"` records).
pub fn default_task_kind_for_ticket(raw_ticket_kind: &str) -> Result<TaskKind, String> {
    lookup_ticket_kind_spec(raw_ticket_kind)
        .map(|r| r.default_task_kind)
        .ok_or_else(|| {
            super::error_catalog::format_agent_error(
                super::error_catalog::AgentErrorCode::InvalidInput,
                &format!(
                    "[TicketFSM 拒绝] 未知工单类型 `{raw_ticket_kind}`，无法推导任务类型（合法值：simple / fast / search / discussion / bug / debug / feature / dev / work）。"
                ),
            )
        })
}

pub fn resolve_engineering_ticket_kind_for_dispatch(
    task_kind: Option<TaskKind>,
    primary_bug_kind: Option<BugKind>,
) -> &'static str {
    match (task_kind, primary_bug_kind) {
        (Some(TaskKind::Debug), _) | (_, Some(BugKind::Bug)) => "bug",
        (_, Some(BugKind::Feature)) => "feature",
        _ => "dev",
    }
}

pub fn should_upgrade_ticket_kind_on_reuse(existing_kind: &str, requested_kind: &str) -> bool {
    !ticket_kind_requires_review(existing_kind) && ticket_kind_requires_review(requested_kind)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExistingTicketCommitmentState {
    None,
    Terminated,
    Active,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketDelegationIdentity {
    SameCrossProjectDelegation,
    DistinctRemoteDelegation,
    IndependentInitiator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketReuseDelegationFacts {
    pub is_single_bug_archive: bool,
    pub existing_commitment: ExistingTicketCommitmentState,
    pub delegation_identity: TicketDelegationIdentity,
    pub upgrade_kind_to_engineering: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketReuseDelegationAction {
    MintNew,
    ReuseKeepKind,
    ReuseUpgradeKind,
    RejectDistinctDelegation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketReuseDelegationRule {
    pub is_single_bug_archive: Option<bool>,
    pub existing_commitment: Option<ExistingTicketCommitmentState>,
    pub delegation_identity: Option<TicketDelegationIdentity>,
    pub upgrade_kind_to_engineering: Option<bool>,
    pub action: TicketReuseDelegationAction,
}

// @table:decisions object=TicketReuseDelegation module=ticket_fsm_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
// Distinguishes: multi-bug/no-bug vs single archive, terminated vs active commitment,
// same cross-project delegation vs independent local initiator vs distinct remote delegation.
pub const TICKET_REUSE_DELEGATION_TABLE: &[TicketReuseDelegationRule] = &[
    TicketReuseDelegationRule {
        is_single_bug_archive: Some(false),
        existing_commitment: None,
        delegation_identity: None,
        upgrade_kind_to_engineering: None,
        action: TicketReuseDelegationAction::MintNew,
    },
    TicketReuseDelegationRule {
        is_single_bug_archive: Some(true),
        existing_commitment: Some(ExistingTicketCommitmentState::None),
        delegation_identity: None,
        upgrade_kind_to_engineering: None,
        action: TicketReuseDelegationAction::MintNew,
    },
    TicketReuseDelegationRule {
        is_single_bug_archive: Some(true),
        existing_commitment: Some(ExistingTicketCommitmentState::Terminated),
        delegation_identity: None,
        upgrade_kind_to_engineering: None,
        action: TicketReuseDelegationAction::MintNew,
    },
    TicketReuseDelegationRule {
        is_single_bug_archive: Some(true),
        existing_commitment: Some(ExistingTicketCommitmentState::Active),
        delegation_identity: Some(TicketDelegationIdentity::DistinctRemoteDelegation),
        upgrade_kind_to_engineering: None,
        action: TicketReuseDelegationAction::RejectDistinctDelegation,
    },
    TicketReuseDelegationRule {
        is_single_bug_archive: Some(true),
        existing_commitment: Some(ExistingTicketCommitmentState::Active),
        delegation_identity: Some(TicketDelegationIdentity::IndependentInitiator),
        upgrade_kind_to_engineering: None,
        action: TicketReuseDelegationAction::MintNew,
    },
    TicketReuseDelegationRule {
        is_single_bug_archive: Some(true),
        existing_commitment: Some(ExistingTicketCommitmentState::Active),
        delegation_identity: Some(TicketDelegationIdentity::SameCrossProjectDelegation),
        upgrade_kind_to_engineering: Some(false),
        action: TicketReuseDelegationAction::ReuseKeepKind,
    },
    TicketReuseDelegationRule {
        is_single_bug_archive: Some(true),
        existing_commitment: Some(ExistingTicketCommitmentState::Active),
        delegation_identity: Some(TicketDelegationIdentity::SameCrossProjectDelegation),
        upgrade_kind_to_engineering: Some(true),
        action: TicketReuseDelegationAction::ReuseUpgradeKind,
    },
];

/// Pure classifier for an existing Ticket commitment relative to an incoming delegation.
pub fn classify_ticket_delegation_identity(
    existing_from_agent: &str,
    existing_remote_origin: Option<&ha_types::RemoteTicketOrigin>,
    incoming_from_agent: &str,
    incoming_remote_origin: Option<&ha_types::RemoteTicketOrigin>,
) -> TicketDelegationIdentity {
    if existing_remote_origin != incoming_remote_origin {
        TicketDelegationIdentity::DistinctRemoteDelegation
    } else if existing_from_agent.trim() == incoming_from_agent.trim() {
        TicketDelegationIdentity::SameCrossProjectDelegation
    } else {
        TicketDelegationIdentity::IndependentInitiator
    }
}

/// Evaluates `TICKET_REUSE_DELEGATION_TABLE` via `appsdk_table_engine::find_rule` (`Mode::Unique`).
pub fn evaluate_ticket_reuse_delegation(
    facts: TicketReuseDelegationFacts,
) -> Result<TicketReuseDelegationAction, String> {
    let m_bool = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    let m_state = |opt: Option<ExistingTicketCommitmentState>,
                   actual: ExistingTicketCommitmentState| opt.map_or(true, |v| v == actual);
    let m_id = |opt: Option<TicketDelegationIdentity>, actual: TicketDelegationIdentity| {
        opt.map_or(true, |v| v == actual)
    };
    let row = appsdk_table_engine::find_rule(TICKET_REUSE_DELEGATION_TABLE, |r| {
        m_bool(r.is_single_bug_archive, facts.is_single_bug_archive)
            && m_state(r.existing_commitment, facts.existing_commitment)
            && m_id(r.delegation_identity, facts.delegation_identity)
            && m_bool(
                r.upgrade_kind_to_engineering,
                facts.upgrade_kind_to_engineering,
            )
    })
    .map_err(|code| format!("TICKET_REUSE_DELEGATION_TABLE conflict ({code})"))?
    .ok_or_else(|| "TICKET_REUSE_DELEGATION_TABLE no matching row".to_string())?;
    Ok(row.action)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketBindingSource {
    ExplicitEngineering,
    ExplicitLightweight,
    BugActiveEngineering,
    BugActiveLightweight,
    ParentEngineering,
    ParentLightweight,
    ValidatedOpenBugsNoActiveTicket,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketBindingAction {
    BindExisting,
    MintEngineeringTicket,
    MintSubticket,
    MintRootTicket,
    RejectFailClosed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketBindingDecisionRow {
    pub engineering_task: bool,
    pub source: TicketBindingSource,
    pub action: TicketBindingAction,
}

/// @table:decisions object=TicketBinding module=ticket-lifecycle
/// Contract 1 Ticket Binding Policy:
/// - Same-project subtasks and light tasks NEVER auto-mint subtickets (`BindExisting` when an
///   explicit/inherited collaboration Ticket exists, otherwise ticketless execution!).
/// - Engineering tasks bound to a lightweight Ticket fail closed (`RejectFailClosed`).
pub const TICKET_BINDING_POLICY_TABLE: &[TicketBindingDecisionRow] = &[
    TicketBindingDecisionRow {
        engineering_task: true,
        source: TicketBindingSource::ExplicitEngineering,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: true,
        source: TicketBindingSource::ExplicitLightweight,
        action: TicketBindingAction::RejectFailClosed,
    },
    TicketBindingDecisionRow {
        engineering_task: true,
        source: TicketBindingSource::BugActiveEngineering,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: true,
        source: TicketBindingSource::BugActiveLightweight,
        action: TicketBindingAction::RejectFailClosed,
    },
    TicketBindingDecisionRow {
        engineering_task: true,
        source: TicketBindingSource::ParentEngineering,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: true,
        source: TicketBindingSource::ParentLightweight,
        action: TicketBindingAction::RejectFailClosed,
    },
    TicketBindingDecisionRow {
        engineering_task: true,
        source: TicketBindingSource::ValidatedOpenBugsNoActiveTicket,
        action: TicketBindingAction::MintEngineeringTicket,
    },
    TicketBindingDecisionRow {
        engineering_task: true,
        source: TicketBindingSource::None,
        action: TicketBindingAction::RejectFailClosed,
    },
    TicketBindingDecisionRow {
        engineering_task: false,
        source: TicketBindingSource::ExplicitEngineering,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: false,
        source: TicketBindingSource::ExplicitLightweight,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: false,
        source: TicketBindingSource::BugActiveEngineering,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: false,
        source: TicketBindingSource::BugActiveLightweight,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: false,
        source: TicketBindingSource::ParentEngineering,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: false,
        source: TicketBindingSource::ParentLightweight,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: false,
        source: TicketBindingSource::ValidatedOpenBugsNoActiveTicket,
        action: TicketBindingAction::BindExisting,
    },
    TicketBindingDecisionRow {
        engineering_task: false,
        source: TicketBindingSource::None,
        action: TicketBindingAction::BindExisting,
    },
];

pub fn resolve_ticket_binding_policy(
    task_category: TaskCategory,
    task_kind: Option<TaskKind>,
    source: TicketBindingSource,
) -> TicketBindingAction {
    let engineering_task = task_category == TaskCategory::Standard
        && task_kind
            .map(|k| k.requires_plan_and_review())
            .unwrap_or(false);
    appsdk_table_engine::find_rule(TICKET_BINDING_POLICY_TABLE, |r| {
        r.engineering_task == engineering_task && r.source == source
    })
    .expect("TICKET_BINDING_POLICY_TABLE must have unique keys")
    .map(|r| r.action)
    .unwrap_or(TicketBindingAction::RejectFailClosed)
}

pub fn ticket_binding_reject_reason(
    task_kind: Option<TaskKind>,
    rejected_ticket_kind: Option<&str>,
) -> String {
    let tk_label = task_kind
        .map(|k| format!("{k:?}"))
        .unwrap_or_else(|| "Engineering".to_string());
    let tkt_label = rejected_ticket_kind.unwrap_or("none");
    super::error_catalog::format_agent_error(
        super::error_catalog::AgentErrorCode::SubticketRequiresEngineeringTicket,
        &format!(
            "[三层类别耦合拒绝] {tk_label} 工程类任务禁止挂在轻量 Ticket（kind=`{tkt_label}`）或缺少有效业务档案（BUG-... / FEAT-...）直接派发。"
        ),
    )
}

pub fn validate_task_ticket_kind_coupling(
    task_category: TaskCategory,
    task_kind: Option<TaskKind>,
    ticket_kind: Option<&str>,
    _ticket_has_bugs: bool,
) -> Result<(), String> {
    if task_category != TaskCategory::Standard {
        return Ok(());
    }
    let Some(tk) = task_kind else {
        return Ok(());
    };
    if tk.requires_plan_and_review() {
        if let Some(tkt_kind) = ticket_kind {
            if !ticket_kind_requires_review(tkt_kind) {
                return Err(super::error_catalog::format_agent_error(
                    super::error_catalog::AgentErrorCode::SubticketRequiresEngineeringTicket,
                    &format!(
                        "[三层类别耦合拒绝] {:?} 工程类任务禁止挂在轻量 Ticket（kind=`{tkt_kind}`）下绕过业务档案与独立审查。",
                        tk
                    ),
                ));
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct TicketResolveGuardContext {
    pub has_valid_ok_review: bool,
    pub acceptance_denial_reason: Option<String>,
    pub is_last_active_ticket_for_tasks: bool,
    pub has_unclosed_live_tasks: bool,
}

/// Pure coupled guard for `Ticket -> Resolved`:
/// Enforces legal Ticket FSM edges (including independent ReviewReceipt gate at exit!) AND ensures
/// live running child tasks finish before resolving the ticket.
pub fn evaluate_ticket_resolve_guard(
    rec: &TicketRecord,
    ctx: &TicketResolveGuardContext,
) -> Result<TicketStatus, String> {
    if !ctx.has_valid_ok_review {
        if let Some(ref detailed) = ctx.acceptance_denial_reason {
            return Err(detailed.clone());
        }
    }
    let next = evaluate_ticket_transition(rec, TicketStatus::Resolved, ctx.has_valid_ok_review)?;
    if ctx.is_last_active_ticket_for_tasks && ctx.has_unclosed_live_tasks {
        return Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::ActiveTicketBlocksTurnEnd,
            &format!(
                "[ERP 工单状态机拒绝] Ticket `{}` 仍有正在运行的执行子任务未完成。请等待在途 Worker/Leader 完成后再调用 ticket.resolve 结案。",
                rec.ticket_id
            ),
        ));
    }
    Ok(next)
}

/// Pure classification policy for `ticket.create`, delegating 100% to Direction A's
/// `evaluate_dispatch_kind_admission` (`SWARM_DISPATCH_ADMISSION_TABLE`).
/// Rejects omitted `kind`, fuzzy `"task"`, internal `"review"`/`"subticket"`, and unknown kinds.
pub fn classify_ticket_dispatch_kind(raw_kind: &str) -> Result<TicketKindPolicy, String> {
    let norm = raw_kind.trim();
    let row = evaluate_dispatch_kind_admission(
        (!norm.is_empty()).then_some(norm),
        None,
        None,
        None,
        None,
    )?;
    Ok(TicketKindPolicy {
        canonical_kind: row.wire_name,
        require_bug_ids: row.archive_requirement.requires_archive(),
        expected_bug_kind: row.archive_requirement.expected_single_bug_kind(),
        requires_review: row.review_policy != DispatchReviewPolicy::Exempt,
        admission: row,
    })
}

pub fn is_ticket_terminal(status: TicketStatus) -> bool {
    matches!(status, TicketStatus::Resolved | TicketStatus::Rejected)
}

pub(crate) const ALL_TICKET_OPS: &[TicketOp] = &[
    TicketOp::Triage,
    TicketOp::StartProgress,
    TicketOp::DispatchTask,
    TicketOp::Resolve,
    TicketOp::Reject,
    TicketOp::Reopen,
    TicketOp::Audit,
];

const TICKET_ONTOLOGY_TRANSITIONS: &[OntologyTransitionRule<TicketState, TicketOp, TicketTransitionFacts>] = &[
    ticket_edge(TicketState::Open, TicketOp::Triage, TicketState::Triaged),
    ticket_edge(TicketState::InProgress, TicketOp::Triage, TicketState::Triaged),
    ticket_edge(TicketState::Open, TicketOp::StartProgress, TicketState::InProgress),
    ticket_edge(TicketState::Triaged, TicketOp::StartProgress, TicketState::InProgress),
    ticket_edge(TicketState::Open, TicketOp::DispatchTask, TicketState::InProgress),
    ticket_edge(TicketState::Triaged, TicketOp::DispatchTask, TicketState::InProgress),
    ticket_edge(TicketState::InProgress, TicketOp::DispatchTask, TicketState::InProgress),
    ticket_edge(TicketState::Open, TicketOp::Resolve, TicketState::Resolved),
    ticket_edge(TicketState::Triaged, TicketOp::Resolve, TicketState::Resolved),
    ticket_edge(TicketState::InProgress, TicketOp::Resolve, TicketState::Resolved),
    ticket_edge(TicketState::Open, TicketOp::Reject, TicketState::Rejected),
    ticket_edge(TicketState::Triaged, TicketOp::Reject, TicketState::Rejected),
    ticket_edge(TicketState::InProgress, TicketOp::Reject, TicketState::Rejected),
    ticket_edge(TicketState::Triaged, TicketOp::Reopen, TicketState::Open),
    ticket_edge(TicketState::InProgress, TicketOp::Reopen, TicketState::Open),
    ticket_edge(TicketState::Resolved, TicketOp::Reopen, TicketState::Open),
    ticket_edge(TicketState::Rejected, TicketOp::Reopen, TicketState::Open),
    ticket_edge(TicketState::Open, TicketOp::Audit, TicketState::Open),
    ticket_edge(TicketState::Triaged, TicketOp::Audit, TicketState::Triaged),
    ticket_edge(TicketState::InProgress, TicketOp::Audit, TicketState::InProgress),
    ticket_edge(TicketState::Resolved, TicketOp::Audit, TicketState::Resolved),
    ticket_edge(TicketState::Rejected, TicketOp::Audit, TicketState::Rejected),
    ticket_edge(TicketState::Unknown, TicketOp::Reject, TicketState::Rejected),
];

#[cfg(test)]
const fn project_ticket_transitions<const N: usize>(
    src: &[OntologyTransitionRule<TicketState, TicketOp, TicketTransitionFacts>],
) -> [TransitionRule<TicketStatus, TicketOp>; N] {
    let mut out = [TransitionRule::new(TicketStatus::Open, TicketOp::Audit, TicketStatus::Open); N];
    let mut i = 0;
    while i < N {
        out[i] = TransitionRule::new(
            src[i].from.into_status(),
            src[i].op,
            src[i].to.into_status(),
        );
        i += 1;
    }
    out
}

#[cfg(test)]
const TICKET_TRANSITIONS_BUF: [TransitionRule<TicketStatus, TicketOp>; 23] =
    project_ticket_transitions(TICKET_ONTOLOGY_TRANSITIONS);

#[cfg(test)]
pub(crate) const TICKET_TRANSITIONS: &[TransitionRule<TicketStatus, TicketOp>] = &TICKET_TRANSITIONS_BUF;

fn ticket_transitions() -> &'static Transitions<'static, TicketState, TicketOp, TicketTransitionFacts> {
    static TRANSITIONS: OnceLock<Transitions<'static, TicketState, TicketOp, TicketTransitionFacts>> = OnceLock::new();
    TRANSITIONS.get_or_init(|| {
        ha_ontology()
            .transitions("Ticket", TICKET_ONTOLOGY_TRANSITIONS)
            .expect("Ticket transition table must bind cleanly against ha_ontology()")
    })
}

fn ticket_deny_reason(_status: TicketStatus, op: TicketOp) -> &'static str {
    match op {
        TicketOp::Triage => "仅活跃（open / in_progress）工单可执行分诊",
        TicketOp::StartProgress => "仅 open/triaged 工单可进入执行中",
        TicketOp::DispatchTask => "已结案工单须先重开为 open 后才可派发执行任务",
        TicketOp::Resolve | TicketOp::Reject => "工单已结案",
        TicketOp::Reopen => "工单已处于 open 状态或未知状态不可重开",
        TicketOp::Audit => "未知状态工单仅允许驳回清理",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TicketOperationPlan {
    KeepBaseDecision,
    Allow,
    Deny(&'static str),
    DenyReviewReceipt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TicketOperationDecisionRule {
    op: Option<TicketOp>,
    transition_enabled: bool,
    has_live_linked_task: Option<bool>,
    needs_review: Option<bool>,
    has_valid_ok_review: Option<bool>,
    plan: TicketOperationPlan,
}

/// Context guards are ordered by specificity. The shared engine selects the final plan;
/// optional columns are declarative wildcards over facts collected by the caller.
const TICKET_OPERATION_DECISION_TABLE: &[TicketOperationDecisionRule] = &[
    TicketOperationDecisionRule {
        op: Some(TicketOp::DispatchTask),
        transition_enabled: true,
        has_live_linked_task: Some(true),
        needs_review: None,
        has_valid_ok_review: None,
        plan: TicketOperationPlan::Deny("工单已绑定运行中的执行任务，禁止重复派单"),
    },
    TicketOperationDecisionRule {
        op: Some(TicketOp::Resolve),
        transition_enabled: true,
        has_live_linked_task: None,
        needs_review: Some(true),
        has_valid_ok_review: Some(false),
        plan: TicketOperationPlan::DenyReviewReceipt,
    },
    TicketOperationDecisionRule {
        op: None,
        transition_enabled: false,
        has_live_linked_task: None,
        needs_review: None,
        has_valid_ok_review: None,
        plan: TicketOperationPlan::KeepBaseDecision,
    },
    TicketOperationDecisionRule {
        op: None,
        transition_enabled: true,
        has_live_linked_task: None,
        needs_review: None,
        has_valid_ok_review: None,
        plan: TicketOperationPlan::Allow,
    },
];

#[derive(Debug, Clone, Copy)]
struct TicketOperationDecisionFacts {
    op: TicketOp,
    transition_enabled: bool,
    has_live_linked_task: bool,
    needs_review: bool,
    has_valid_ok_review: bool,
}

fn ticket_operation_plan(facts: TicketOperationDecisionFacts) -> TicketOperationPlan {
    appsdk_table_engine::decide(&(TICKET_OPERATION_DECISION_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let rule = *__r; {
        rule.op.map_or(true, |op| op == facts.op)
            && rule.transition_enabled == facts.transition_enabled
            && rule
                .has_live_linked_task
                .map_or(true, |value| value == facts.has_live_linked_task)
            && rule
                .needs_review
                .map_or(true, |value| value == facts.needs_review)
            && rule
                .has_valid_ok_review
                .map_or(true, |value| value == facts.has_valid_ok_review)
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .map(|rule| rule.plan)
    .expect("Ticket operation decision table must cover enabled and denied operations")
}

/// Pure table-driven operation-enablement query for `Ticket`.
pub fn enabled_ticket_operations(
    rec: &TicketRecord,
    has_live_linked_task: bool,
    has_valid_ok_review: bool,
) -> Vec<EnabledOp<TicketOp>> {
    enabled_ticket_operations_with_reason(rec, has_live_linked_task, has_valid_ok_review, None)
}

/// Pure ontology-bound operation-enablement query for `Ticket` consuming the exact denial reason
/// from `adjudicate_engineering_delivery_acceptance`.
pub fn enabled_ticket_operations_with_reason(
    rec: &TicketRecord,
    has_live_linked_task: bool,
    has_valid_ok_review: bool,
    review_denial_reason: Option<&str>,
) -> Vec<EnabledOp<TicketOp>> {
    let needs_review = ticket_kind_requires_review(&rec.kind);
    let state = TicketState::from_status(rec.status);
    let table = ticket_transitions();
    let probe_facts = TicketTransitionFacts {
        enforce_review_receipt: false,
        needs_review,
        has_valid_ok_review,
    };
    ALL_TICKET_OPS
        .iter()
        .map(|&op| {
            let entry = match table.transition(state, op, &probe_facts) {
                Ok(_) => EnabledOp::allow(op),
                Err("ONTOLOGY_TRANSITION_MISSING") => {
                    EnabledOp::deny(op, ticket_deny_reason(rec.status, op))
                }
                Err(code) => EnabledOp::deny(op, code),
            };
            let plan = ticket_operation_plan(TicketOperationDecisionFacts {
                op: entry.op,
                transition_enabled: entry.enabled,
                has_live_linked_task,
                needs_review,
                has_valid_ok_review,
            });
            match plan {
                TicketOperationPlan::KeepBaseDecision | TicketOperationPlan::Allow => entry,
                TicketOperationPlan::Deny(reason) => EnabledOp::deny(entry.op, reason),
                TicketOperationPlan::DenyReviewReceipt => EnabledOp::deny(
                    entry.op,
                    review_denial_reason.unwrap_or(
                        "工程类工单必须先由独立 Reviewer 生成 .md 审查报告并签发 verdict=\"ok\" 的 ReviewReceipt 后才可 resolve",
                    ),
                ),
            }
        })
        .collect()
}

/// Pure ontology-bound state-transition validator for `TicketStatus` edges (`ticket.update` / `resolve` / `reject`).
/// Strictly enforces independent Reviewer `.md` `ReviewReceipt` at the `TicketStatus::Resolved` exit!
pub fn evaluate_ticket_transition(
    rec: &TicketRecord,
    target: TicketStatus,
    has_valid_ok_review: bool,
) -> Result<TicketStatus, String> {
    if rec.status == target {
        return Ok(target);
    }
    let from_state = TicketState::from_status(rec.status);
    let target_state = TicketState::from_status(target);
    let table = ticket_transitions();
    let probe_facts = TicketTransitionFacts {
        enforce_review_receipt: false,
        needs_review: false,
        has_valid_ok_review: true,
    };
    let matching_op = ALL_TICKET_OPS
        .iter()
        .copied()
        .find(|&op| table.transition(from_state, op, &probe_facts) == Ok(target_state));
    let Some(op) = matching_op else {
        if is_ticket_terminal(rec.status) {
            return Err(super::error_catalog::format_agent_error(
                super::error_catalog::AgentErrorCode::TicketTerminalNoRollback,
                &format!(
                    "[ERP 工单状态机拒绝] Ticket `{}` 已处于终态（{:?}），不可直接置为 {:?}；若仅补充备注请调用 ticket.update 且不传 status，若需重开返工请传 status=\"open\"。",
                    rec.ticket_id, rec.status, target
                ),
            ));
        }
        return Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::InvalidInput,
            &format!(
                "[ERP 工单状态机拒绝] Ticket `{}` 不允许非法状态转移：{:?} -> {:?}。",
                rec.ticket_id, rec.status, target
            ),
        ));
    };
    let enforce_facts = TicketTransitionFacts {
        enforce_review_receipt: true,
        needs_review: ticket_kind_requires_review(&rec.kind),
        has_valid_ok_review,
    };
    match table.transition(from_state, op, &enforce_facts) {
        Ok(next) => Ok(next.into_status()),
        Err("ERP_REVIEW_RECEIPT_MISSING") => Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "[ERP 工单状态机拒绝] Ticket `{}`（类型 `{}`）进入 Resolved 前必须具备独立 Reviewer 签发的有效 .md ReviewReceipt（verdict=\"ok\"）。",
                rec.ticket_id, rec.kind
            ),
        )),
        Err(code) => Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::InvalidInput,
            &format!("[ERP 工单状态机拒绝] Ticket `{}` 状态转移失败：{code}", rec.ticket_id),
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TicketJournalFoldOutcome {
    Applied,
    IgnoredNonTicketEvent,
    UnknownTicketEvent(String),
}

/// Pure, IO-free single-entry fold step for `tickets.jsonl`.
pub fn apply_ticket_journal_entry(
    by_id: &mut HashMap<String, TicketRecord>,
    entry: &JournalEntry,
) -> TicketJournalFoldOutcome {
    let d = &entry.data;
    let str_f = |k: &str| d.get(k).and_then(|v| v.as_str()).map(ToString::to_string);
    match entry.kind.as_str() {
        "ticket.created" => {
            let obj = Value::Object(d.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
            if let Ok(rec) = serde_json::from_value::<TicketRecord>(obj) {
                by_id.insert(rec.ticket_id.clone(), rec);
            }
        }
        "ticket.updated" => {
            if let Some(tid) = str_f("ticketId") {
                if let Some(rec) = by_id.get_mut(&tid) {
                    if let Some(k) = str_f("kind").filter(|s| !s.trim().is_empty()) {
                        rec.kind = k;
                    }
                    if let Some(st) = d
                        .get("status")
                        .and_then(|v| serde_json::from_value::<TicketStatus>(v.clone()).ok())
                    {
                        *rec = TicketRecord {
                            status: st,
                            ..rec.clone()
                        };
                    }
                    if let Some(lt) = str_f("linkedTaskId") {
                        let trimmed = lt.trim();
                        rec.linked_task_id = if trimmed.is_empty() {
                            None
                        } else {
                            Some(trimmed.to_string())
                        };
                    }
                    if let Some(note) = str_f("note") {
                        rec.resolution = Some(note);
                    }
                    rec.updated_at = entry.ts.clone();
                }
            }
        }
        "ticket.resolved" => {
            if let Some(tid) = str_f("ticketId") {
                if let Some(rec) = by_id.get_mut(&tid) {
                    *rec = TicketRecord {
                        status: TicketStatus::Resolved,
                        ..rec.clone()
                    };
                    if let Some(res) = str_f("summary").or_else(|| str_f("resolution")) {
                        rec.summary = Some(res.clone());
                        rec.resolution = Some(res);
                    }
                    if let Some(key) = str_f("remoteReportIdempotencyKey") {
                        rec.remote_report_idempotency_key = Some(key);
                    }
                    if let Some(outcome) = d.get("deliveryOutcome")
                        .and_then(|value| serde_json::from_value::<ha_types::DeliveryOutcome>(value.clone()).ok())
                    {
                        rec.remote_delivery_outcome = Some(outcome);
                    }
                    if let Some(proof) = d.get("deliveryProof")
                        .and_then(|value| serde_json::from_value::<ha_types::RemoteDeliveryProof>(value.clone()).ok())
                    {
                        rec.remote_delivery_proof = Some(proof);
                    }
                    if let Some(summary) = str_f("remoteReportSummary") {
                        rec.remote_report_summary = Some(summary);
                    }
                    rec.updated_at = entry.ts.clone();
                }
            }
        }
        "ticket.rejected" => {
            if let Some(tid) = str_f("ticketId") {
                if let Some(rec) = by_id.get_mut(&tid) {
                    *rec = TicketRecord {
                        status: TicketStatus::Rejected,
                        ..rec.clone()
                    };
                    if let Some(res) = str_f("summary")
                        .or_else(|| str_f("reason"))
                        .or_else(|| str_f("resolution"))
                    {
                        rec.summary = Some(res.clone());
                        rec.resolution = Some(res);
                    }
                    rec.updated_at = entry.ts.clone();
                }
            }
        }
        "ticket.review_receipt" => {
            if let Some(tid) = str_f("ticketId") {
                if let Some(rec) = by_id.get_mut(&tid) {
                    if let Some(rv) = d.get("receipt") {
                        if let Ok(receipt) =
                            serde_json::from_value::<ha_types::ReviewReceipt>(rv.clone())
                        {
                            if !rec
                                .review_receipts
                                .iter()
                                .any(|existing| existing.receipt_id == receipt.receipt_id)
                            {
                                rec.review_receipts.push(receipt);
                            }
                            rec.updated_at = entry.ts.clone();
                        }
                    }
                }
            }
        }
        "ticket.remote_report_received" => {
            if let Some(tid) = str_f("ticketId") {
                if let Some(rec) = by_id.get_mut(&tid) {
                    if let Some(key) = str_f("idempotencyKey").filter(|key| !key.trim().is_empty()) {
                        rec.remote_report_idempotency_key = Some(key);
                    }
                    if let Some(summary) = str_f("summary") {
                        rec.remote_report_summary = Some(summary);
                    }
                    if let Some(outcome) = d.get("deliveryOutcome")
                        .and_then(|value| serde_json::from_value::<ha_types::DeliveryOutcome>(value.clone()).ok())
                    {
                        rec.remote_delivery_outcome = Some(outcome);
                    }
                    if let Some(proof) = d.get("deliveryProof")
                        .and_then(|value| serde_json::from_value::<ha_types::RemoteDeliveryProof>(value.clone()).ok())
                    {
                        rec.remote_delivery_proof = Some(proof);
                    }
                    if let Some(task_id) = str_f("remoteTaskId").filter(|id| !id.trim().is_empty()) {
                        rec.linked_task_id = Some(task_id);
                    }
                    if let Some(receipt) = d.get("receipt")
                        .and_then(|value| serde_json::from_value::<ha_types::ReviewReceipt>(value.clone()).ok())
                    {
                        if !rec.review_receipts.iter().any(|existing| existing.receipt_id == receipt.receipt_id) {
                            rec.review_receipts.push(receipt);
                        }
                    }
                    rec.updated_at = entry.ts.clone();
                }
            }
        }
        other => {
            if other.starts_with("ticket.") {
                return TicketJournalFoldOutcome::UnknownTicketEvent(other.to_string());
            }
            return TicketJournalFoldOutcome::IgnoredNonTicketEvent;
        }
    }
    TicketJournalFoldOutcome::Applied
}

/// Pure, deterministic fold over a slice of ticket journal entries.
pub fn fold_ticket_journal(entries: &[JournalEntry]) -> TicketProjection {
    let mut by_id: HashMap<String, TicketRecord> = HashMap::new();
    for entry in entries {
        apply_ticket_journal_entry(&mut by_id, entry);
    }
    let mut tickets: Vec<TicketRecord> = by_id.into_values().collect();
    tickets.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.ticket_id.cmp(&b.ticket_id))
    });
    TicketProjection { tickets }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketLinkedTaskFact {
    None,
    Live,
    MisboundSharedOrForeign,
    Succeeded,
    FailedOrStopped,
    PurgedOrMissing,
    OtherNonLive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkedTaskTerminalCategory {
    Missing,
    Succeeded,
    FailedOrStopped,
    OtherNonLive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketLinkedTaskFactRule {
    pub has_linked_id: bool,
    pub is_live: Option<bool>,
    pub task_exists: Option<bool>,
    pub is_misbound_shared_or_foreign: Option<bool>,
    pub terminal_cat: Option<LinkedTaskTerminalCategory>,
    pub fact: TicketLinkedTaskFact,
}

// @table:decisions object=TicketLinkedTaskFact module=ticket_fsm_op
pub const TICKET_LINKED_TASK_FACT_TABLE: &[TicketLinkedTaskFactRule] = &[
    TicketLinkedTaskFactRule {
        has_linked_id: false,
        is_live: None,
        task_exists: None,
        is_misbound_shared_or_foreign: None,
        terminal_cat: None,
        fact: TicketLinkedTaskFact::None,
    },
    TicketLinkedTaskFactRule {
        has_linked_id: true,
        is_live: Some(true),
        task_exists: None,
        is_misbound_shared_or_foreign: None,
        terminal_cat: None,
        fact: TicketLinkedTaskFact::Live,
    },
    TicketLinkedTaskFactRule {
        has_linked_id: true,
        is_live: Some(false),
        task_exists: Some(false),
        is_misbound_shared_or_foreign: None,
        terminal_cat: None,
        fact: TicketLinkedTaskFact::PurgedOrMissing,
    },
    TicketLinkedTaskFactRule {
        has_linked_id: true,
        is_live: Some(false),
        task_exists: Some(true),
        is_misbound_shared_or_foreign: Some(true),
        terminal_cat: None,
        fact: TicketLinkedTaskFact::MisboundSharedOrForeign,
    },
    TicketLinkedTaskFactRule {
        has_linked_id: true,
        is_live: Some(false),
        task_exists: Some(true),
        is_misbound_shared_or_foreign: Some(false),
        terminal_cat: Some(LinkedTaskTerminalCategory::Succeeded),
        fact: TicketLinkedTaskFact::Succeeded,
    },
    TicketLinkedTaskFactRule {
        has_linked_id: true,
        is_live: Some(false),
        task_exists: Some(true),
        is_misbound_shared_or_foreign: Some(false),
        terminal_cat: Some(LinkedTaskTerminalCategory::FailedOrStopped),
        fact: TicketLinkedTaskFact::FailedOrStopped,
    },
    TicketLinkedTaskFactRule {
        has_linked_id: true,
        is_live: Some(false),
        task_exists: Some(true),
        is_misbound_shared_or_foreign: Some(false),
        terminal_cat: Some(LinkedTaskTerminalCategory::OtherNonLive),
        fact: TicketLinkedTaskFact::OtherNonLive,
    },
];

pub fn classify_ticket_linked_task_fact(
    ticket_id: &str,
    linked_task_id: Option<&str>,
    is_live: bool,
    linked_meta: Option<(&ha_types::TaskStatus, Option<&str>, bool)>,
) -> TicketLinkedTaskFact {
    let has_linked_id = linked_task_id.is_some();
    let task_exists = linked_meta.is_some();
    let is_misbound = linked_meta.is_some_and(|(_, bound_tid, is_shared_main)| {
        is_shared_main || bound_tid.is_some_and(|bt| !bt.is_empty() && bt != ticket_id)
    });
    let terminal_cat = match linked_meta {
        None => LinkedTaskTerminalCategory::Missing,
        Some((ha_types::TaskStatus::Succeeded, _, _)) => LinkedTaskTerminalCategory::Succeeded,
        Some((ha_types::TaskStatus::Failed | ha_types::TaskStatus::Stopped, _, _)) => {
            LinkedTaskTerminalCategory::FailedOrStopped
        }
        Some(_) => LinkedTaskTerminalCategory::OtherNonLive,
    };
    let m_bool = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(TICKET_LINKED_TASK_FACT_TABLE, |r| {
        r.has_linked_id == has_linked_id
            && m_bool(r.is_live, is_live)
            && m_bool(r.task_exists, task_exists)
            && m_bool(r.is_misbound_shared_or_foreign, is_misbound)
            && r.terminal_cat.is_none_or(|c| c == terminal_cat)
    })
    .expect("unambiguous TICKET_LINKED_TASK_FACT_TABLE rule")
    .expect("exhaustive TICKET_LINKED_TASK_FACT_TABLE coverage")
    .fact
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketReconcileFacts {
    pub is_active_ticket: bool,
    pub is_reconcilable_active: bool,
    pub has_existing_resolution: bool,
    pub linked_task: TicketLinkedTaskFact,
    /// True when the single zero-IO Engineering Delivery Acceptance Operator approved resolving this Ticket.
    pub passes_delivery_acceptance: bool,
    pub has_children: bool,
    pub has_live_child: bool,
    pub all_children_terminal_or_dead: bool,
    pub any_child_resolved: bool,
    pub parent_is_terminal: bool,
    pub all_bugs_closed_like: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TicketReconcileAction {
    NoOp,
    UnlinkResetToOpen { note: &'static str },
    ResolveWithExistingOrDefault { default_summary: &'static str },
    ResolveWithSummary { summary: &'static str },
    RejectWithReason { reason: &'static str },
    EnqueueExplicitTriageInbox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketReconcileRule {
    pub is_active_ticket: Option<bool>,
    pub linked_task: Option<TicketLinkedTaskFact>,
    pub passes_delivery_acceptance: Option<bool>,
    pub is_reconcilable_active: Option<bool>,
    pub has_existing_resolution: Option<bool>,
    pub has_children: Option<bool>,
    pub has_live_child: Option<bool>,
    pub all_children_terminal_or_dead: Option<bool>,
    pub any_child_resolved: Option<bool>,
    pub parent_is_terminal: Option<bool>,
    pub all_bugs_closed_like: Option<bool>,
    pub action: TicketReconcileAction,
}

// @table:decisions object=TicketReconcile module=ticket-lifecycle
pub const TICKET_RECONCILE_TABLE: &[TicketReconcileRule] = &[
    TicketReconcileRule {
        is_active_ticket: Some(false),
        linked_task: None,
        passes_delivery_acceptance: None,
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::NoOp,
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::Live),
        passes_delivery_acceptance: None,
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::NoOp,
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::MisboundSharedOrForeign),
        passes_delivery_acceptance: None,
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::UnlinkResetToOpen {
            note: "清除共享主会话误绑，工单保持持久打开以待继续处理",
        },
    },
    // Linked task Succeeded AND passes Engineering Delivery Acceptance -> safe to Resolve.
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::Succeeded),
        passes_delivery_acceptance: Some(true),
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::ResolveWithExistingOrDefault {
            default_summary: "关联任务已通过交付验收，系统自动收口",
        },
    },
    // Linked task Succeeded WITHOUT passing Engineering Delivery Acceptance (e.g. unreviewed or
    // non-delivery outcome) -> NEVER bypass review! Reset to Open and notify Explicit for review/rework.
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::Succeeded),
        passes_delivery_acceptance: Some(false),
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::UnlinkResetToOpen {
            note: "关联执行任务已结束但尚未通过独立审查交付验收，禁止巡检绕过验收自动结案，工单保持打开待补审或续办",
        },
    },
    // Failed/stopped linked task whose linked Bugs/Features are ALL already Closed/Resolved -> Reject orphan ticket.
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::FailedOrStopped),
        passes_delivery_acceptance: None,
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: Some(true),
        action: TicketReconcileAction::RejectWithReason {
            reason: "关联 Bug/Feature 均已结案且原执行任务已停止/失败，遗留工单自动收口",
        },
    },
    // Failed/stopped linked task with unresolved/unlinked work -> reset to Open for Explicit recovery triage.
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::FailedOrStopped),
        passes_delivery_acceptance: None,
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: Some(false),
        action: TicketReconcileAction::UnlinkResetToOpen {
            note: "关联执行任务已停止或重启中断，工单保持持久打开以待分诊续办",
        },
    },
    // Purged/missing linked task whose linked Bugs/Features are ALL already Closed/Resolved -> Reject orphan ticket.
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::PurgedOrMissing),
        passes_delivery_acceptance: None,
        is_reconcilable_active: Some(true),
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: Some(true),
        action: TicketReconcileAction::RejectWithReason {
            reason: "关联 Bug/Feature 均已结案且原关联任务缺失，遗留工单自动收口",
        },
    },
    // Purged/missing linked task with open/unlinked archive -> NEVER infer business completion from a missing task!
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::PurgedOrMissing),
        passes_delivery_acceptance: None,
        is_reconcilable_active: Some(true),
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: Some(false),
        action: TicketReconcileAction::UnlinkResetToOpen {
            note: "关联任务记录缺失，禁止从任务缺失推断业务已完成，工单重置为待分诊恢复",
        },
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::PurgedOrMissing),
        passes_delivery_acceptance: None,
        is_reconcilable_active: Some(false),
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::NoOp,
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::OtherNonLive),
        passes_delivery_acceptance: None,
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: None,
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::NoOp,
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::None),
        passes_delivery_acceptance: None,
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: Some(true),
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::NoOp,
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::None),
        passes_delivery_acceptance: Some(true),
        is_reconcilable_active: Some(true),
        has_existing_resolution: None,
        has_children: Some(true),
        has_live_child: Some(false),
        all_children_terminal_or_dead: Some(true),
        any_child_resolved: Some(true),
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::ResolveWithSummary {
            summary: "所有子 Ticket 已终态且满足验收条件，父票自动收口",
        },
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::None),
        passes_delivery_acceptance: None,
        is_reconcilable_active: Some(true),
        has_existing_resolution: None,
        has_children: Some(true),
        has_live_child: Some(false),
        all_children_terminal_or_dead: Some(true),
        any_child_resolved: Some(false),
        parent_is_terminal: None,
        all_bugs_closed_like: None,
        action: TicketReconcileAction::RejectWithReason {
            reason: "所有子 Ticket 已驳回或无活动任务，父票自动收口",
        },
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::None),
        passes_delivery_acceptance: None,
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: Some(false),
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: Some(true),
        all_bugs_closed_like: None,
        action: TicketReconcileAction::RejectWithReason {
            reason: "父 Ticket 已终态，子票自动收口",
        },
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::None),
        passes_delivery_acceptance: None,
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: Some(false),
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: Some(false),
        all_bugs_closed_like: Some(true),
        action: TicketReconcileAction::RejectWithReason {
            reason: "关联 Bug/Feature 均已结案，遗留工单自动收口",
        },
    },
    TicketReconcileRule {
        is_active_ticket: Some(true),
        linked_task: Some(TicketLinkedTaskFact::None),
        passes_delivery_acceptance: None,
        is_reconcilable_active: None,
        has_existing_resolution: None,
        has_children: None,
        has_live_child: Some(false),
        all_children_terminal_or_dead: None,
        any_child_resolved: None,
        parent_is_terminal: Some(false),
        all_bugs_closed_like: Some(false),
        action: TicketReconcileAction::EnqueueExplicitTriageInbox,
    },
];

/// Pure zero-IO table evaluator for global Ticket state convergence.
pub fn evaluate_ticket_reconcile(facts: &TicketReconcileFacts) -> TicketReconcileAction {
    appsdk_table_engine::decide(&(TICKET_RECONCILE_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; {
        r.is_active_ticket
            .map_or(true, |v| v == facts.is_active_ticket)
            && r.linked_task.map_or(true, |v| v == facts.linked_task)
            && r.passes_delivery_acceptance
                .map_or(true, |v| v == facts.passes_delivery_acceptance)
            && r.is_reconcilable_active
                .map_or(true, |v| v == facts.is_reconcilable_active)
            && r.has_existing_resolution
                .map_or(true, |v| v == facts.has_existing_resolution)
            && r.has_children.map_or(true, |v| v == facts.has_children)
            && r.has_live_child.map_or(true, |v| v == facts.has_live_child)
            && r.all_children_terminal_or_dead
                .map_or(true, |v| v == facts.all_children_terminal_or_dead)
            && r.any_child_resolved
                .map_or(true, |v| v == facts.any_child_resolved)
            && r.parent_is_terminal
                .map_or(true, |v| v == facts.parent_is_terminal)
            && r.all_bugs_closed_like
                .map_or(true, |v| v == facts.all_bugs_closed_like)
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .map(|r| r.action)
    .unwrap_or(TicketReconcileAction::NoOp)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_ticket(kind: &str, status: TicketStatus) -> TicketRecord {
        TicketRecord {
            ticket_id: "tkt-p1-0001".into(),
            parent_ticket_id: None,
            project_id: "p1".into(),
            kind: kind.into(),
            title: "demo".into(),
            description: "desc".into(),
            status,
            assignee_agent_key: "p1:explicit".into(),
            from_agent_key: "user".into(),
            from_project_id: None,
            from_task_id: None,
            linked_task_id: None,
            remote_origin: None,
            bug_ids: vec![],
            review_receipts: vec![],
            summary: None,
            resolution: None,
            remote_delivery_outcome: None,
            remote_report_idempotency_key: None,
            remote_report_summary: None,
            remote_delivery_proof: None,
            created_at: "2026-12-09T00:00:00Z".into(),
            updated_at: "2026-12-09T00:00:00Z".into(),
        }
    }

    #[test]
    fn ticket_dispatch_consumes_direction_a_admission_table_and_enforces_exit_review_gate() {
        let defaulted = classify_ticket_dispatch_kind("").expect("omitted kind defaults to work");
        assert_eq!(defaulted.canonical_kind, "work");
        assert!(!defaulted.require_bug_ids);
        assert!(defaulted.requires_review);
        assert!(classify_ticket_dispatch_kind("task").is_err());
        assert!(classify_ticket_dispatch_kind("review").is_err());
        assert!(classify_ticket_dispatch_kind("subticket").is_err());
        assert!(classify_ticket_dispatch_kind("small").is_err());
        assert!(!classify_ticket_dispatch_kind("simple").unwrap().require_bug_ids);
        assert!(!classify_ticket_dispatch_kind("debug").unwrap().require_bug_ids);
        assert!(classify_ticket_dispatch_kind("debug").unwrap().requires_review);
        assert!(classify_ticket_dispatch_kind("bogus_unknown").is_err());

        // Exit gate (`TicketOp::Resolve`) strictly enforces independent Reviewer .md ReviewReceipt
        let dbg = mk_ticket("debug", TicketStatus::InProgress);
        let ops_no_rev = enabled_ticket_operations(&dbg, true, false);
        assert!(!ops_no_rev.iter().find(|o| o.op == TicketOp::Resolve).unwrap().enabled);
        assert!(evaluate_ticket_transition(&dbg, TicketStatus::Resolved, false).is_err());
        assert!(evaluate_ticket_transition(&dbg, TicketStatus::Resolved, true).is_ok());

        // Reconcile never auto-resolves an engineering ticket when passes_delivery_acceptance == false
        assert!(matches!(
            evaluate_ticket_reconcile(&TicketReconcileFacts {
                is_active_ticket: true,
                is_reconcilable_active: true,
                has_existing_resolution: true,
                linked_task: TicketLinkedTaskFact::Succeeded,
                passes_delivery_acceptance: false,
                has_children: false,
                has_live_child: false,
                all_children_terminal_or_dead: false,
                any_child_resolved: false,
                parent_is_terminal: false,
                all_bugs_closed_like: false,
            }),
            TicketReconcileAction::UnlinkResetToOpen { .. }
        ));

        let done = mk_ticket("debug", TicketStatus::Resolved);
        assert!(evaluate_ticket_transition(&done, TicketStatus::InProgress, true).is_err());

        let all_states = [
            TicketStatus::Open,
            TicketStatus::Triaged,
            TicketStatus::InProgress,
            TicketStatus::Resolved,
            TicketStatus::Rejected,
            TicketStatus::Unknown,
        ];
        assert!(super::super::table_engine::validate_transition_table(
            &all_states,
            ALL_TICKET_OPS,
            TICKET_TRANSITIONS
        )
        .is_ok());
        assert_eq!(default_task_kind_for_ticket("feature").unwrap(), TaskKind::Coding);
        assert_eq!(default_task_kind_for_ticket("bug").unwrap(), TaskKind::Debug);
        assert_eq!(default_task_kind_for_ticket("fast").unwrap(), TaskKind::Fast);
        // Legacy persisted ticket records stay readable
        assert_eq!(default_task_kind_for_ticket("task").unwrap(), TaskKind::Fast);
        assert!(default_task_kind_for_ticket("typo_unknown_kind").is_err());
    }

    #[test]
    fn ticket_context_table_selects_final_guards_and_keeps_same_target_operations() {
        let ticket = mk_ticket("debug", TicketStatus::Open);
        let review_denial = "delivery version is missing its valid reviewer receipt";
        let operations =
            enabled_ticket_operations_with_reason(&ticket, true, false, Some(review_denial));

        let dispatch = operations
            .iter()
            .find(|entry| entry.op == TicketOp::DispatchTask)
            .unwrap();
        assert!(!dispatch.enabled);
        assert_eq!(
            dispatch.reason.as_deref(),
            Some("工单已绑定运行中的执行任务，禁止重复派单")
        );

        let resolve = operations
            .iter()
            .find(|entry| entry.op == TicketOp::Resolve)
            .unwrap();
        assert!(!resolve.enabled);
        assert_eq!(resolve.reason.as_deref(), Some(review_denial));

        let allowed = enabled_ticket_operations(&ticket, false, true);
        assert!(
            allowed
                .iter()
                .find(|entry| entry.op == TicketOp::StartProgress)
                .unwrap()
                .enabled
        );
        assert!(
            allowed
                .iter()
                .find(|entry| entry.op == TicketOp::DispatchTask)
                .unwrap()
                .enabled
        );
        assert_eq!(
            appsdk_table_engine::decide(&(TICKET_TRANSITIONS).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::All, |__r| { let rule = *__r; {
                rule.from == TicketStatus::Open && rule.to == TicketStatus::InProgress
            } }, |__r| Ok(*__r)).unwrap_or_default().into_iter()
            .count(),
            2,
            "StartProgress and DispatchTask must both remain valid for the same target state"
        );
    }

    #[test]
    fn ticket_binding_policy_table_enforces_zero_subticket_and_engineering_archive_coupling() {
        let all_sources = [
            TicketBindingSource::ExplicitEngineering,
            TicketBindingSource::ExplicitLightweight,
            TicketBindingSource::BugActiveEngineering,
            TicketBindingSource::BugActiveLightweight,
            TicketBindingSource::ParentEngineering,
            TicketBindingSource::ParentLightweight,
            TicketBindingSource::ValidatedOpenBugsNoActiveTicket,
            TicketBindingSource::None,
        ];
        assert_eq!(TICKET_BINDING_POLICY_TABLE.len(), 2 * all_sources.len());
        assert_eq!(
            resolve_ticket_binding_policy(
                TaskCategory::Standard,
                Some(TaskKind::Coding),
                TicketBindingSource::None
            ),
            TicketBindingAction::RejectFailClosed
        );
        assert_eq!(
            resolve_ticket_binding_policy(
                TaskCategory::Standard,
                Some(TaskKind::Debug),
                TicketBindingSource::ParentLightweight
            ),
            TicketBindingAction::RejectFailClosed
        );
        assert_eq!(
            resolve_ticket_binding_policy(
                TaskCategory::Standard,
                Some(TaskKind::Search),
                TicketBindingSource::ParentEngineering
            ),
            TicketBindingAction::BindExisting
        );
    }

    #[test]
    fn ticket_reuse_delegation_table_exhaustively_covers_all_combinations_uniquely() {
        for is_single_bug_archive in [false, true] {
            for existing_commitment in [
                ExistingTicketCommitmentState::None,
                ExistingTicketCommitmentState::Terminated,
                ExistingTicketCommitmentState::Active,
            ] {
                for delegation_identity in [
                    TicketDelegationIdentity::SameCrossProjectDelegation,
                    TicketDelegationIdentity::DistinctRemoteDelegation,
                    TicketDelegationIdentity::IndependentInitiator,
                ] {
                    for upgrade_kind_to_engineering in [false, true] {
                        let action = evaluate_ticket_reuse_delegation(TicketReuseDelegationFacts {
                            is_single_bug_archive,
                            existing_commitment,
                            delegation_identity,
                            upgrade_kind_to_engineering,
                        })
                        .expect("unique match required for every combination");
                        if !is_single_bug_archive
                            || existing_commitment != ExistingTicketCommitmentState::Active
                        {
                            assert_eq!(action, TicketReuseDelegationAction::MintNew);
                        } else {
                            match delegation_identity {
                                TicketDelegationIdentity::DistinctRemoteDelegation => {
                                    assert_eq!(
                                        action,
                                        TicketReuseDelegationAction::RejectDistinctDelegation
                                    );
                                }
                                TicketDelegationIdentity::IndependentInitiator => {
                                    assert_eq!(action, TicketReuseDelegationAction::MintNew);
                                }
                                TicketDelegationIdentity::SameCrossProjectDelegation => {
                                    if upgrade_kind_to_engineering {
                                        assert_eq!(
                                            action,
                                            TicketReuseDelegationAction::ReuseUpgradeKind
                                        );
                                    } else {
                                        assert_eq!(
                                            action,
                                            TicketReuseDelegationAction::ReuseKeepKind
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn ticket_ontology_transitions_reject_duplicates_and_missing_edges_deterministically() {
        let dup_rules = [
            ticket_edge(TicketState::Open, TicketOp::Triage, TicketState::Triaged),
            ticket_edge(TicketState::Open, TicketOp::Triage, TicketState::InProgress),
        ];
        assert!(matches!(
            ha_ontology().transitions("Ticket", &dup_rules),
            Err("TABLE_RULE_AMBIGUOUS")
        ));
        assert_eq!(
            ticket_transitions().transition(
                TicketState::Resolved,
                TicketOp::DispatchTask,
                &TicketTransitionFacts {
                    enforce_review_receipt: true,
                    needs_review: true,
                    has_valid_ok_review: true,
                }
            ),
            Err("ONTOLOGY_TRANSITION_MISSING")
        );
    }
}
