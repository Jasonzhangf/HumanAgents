//! Pure FSM Operator for `Bug / Feature` ledger lifecycle and enabled operations.

use super::table_engine::{table_enabled_operations, table_is_op_enabled, TransitionRule};
use super::EnabledOp;
use ha_types::{BugRecord, BugStatus};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

pub(crate) const BUG_TRANSITIONS: &[TransitionRule<BugStatus, BugOp>] = &[
    // DispatchTicket allowed in non-closed-like states
    TransitionRule::new(BugStatus::Open, BugOp::DispatchTicket, BugStatus::Open),
    TransitionRule::new(BugStatus::InProgress, BugOp::DispatchTicket, BugStatus::InProgress),
    TransitionRule::new(BugStatus::Reopened, BugOp::DispatchTicket, BugStatus::Reopened),
    // StartProgress allowed from Open / Reopened
    TransitionRule::new(BugStatus::Open, BugOp::StartProgress, BugStatus::InProgress),
    TransitionRule::new(BugStatus::Reopened, BugOp::StartProgress, BugStatus::InProgress),
    // Resolve allowed from non-closed-like states
    TransitionRule::new(BugStatus::Open, BugOp::Resolve, BugStatus::Resolved),
    TransitionRule::new(BugStatus::InProgress, BugOp::Resolve, BugStatus::Resolved),
    TransitionRule::new(BugStatus::Reopened, BugOp::Resolve, BugStatus::Resolved),
    // Close allowed from any non-Closed state (including Unknown for explicit fail-closed recovery)
    TransitionRule::new(BugStatus::Open, BugOp::Close, BugStatus::Closed),
    TransitionRule::new(BugStatus::InProgress, BugOp::Close, BugStatus::Closed),
    TransitionRule::new(BugStatus::Reopened, BugOp::Close, BugStatus::Closed),
    TransitionRule::new(BugStatus::Resolved, BugOp::Close, BugStatus::Closed),
    TransitionRule::new(BugStatus::Unknown, BugOp::Close, BugStatus::Closed),
    // Reopen allowed from closed-like states and Unknown (explicit recovery to Reopened)
    TransitionRule::new(BugStatus::Resolved, BugOp::Reopen, BugStatus::Reopened),
    TransitionRule::new(BugStatus::Closed, BugOp::Reopen, BugStatus::Reopened),
    TransitionRule::new(BugStatus::Unknown, BugOp::Reopen, BugStatus::Reopened),
    // Audit allowed in every state
    TransitionRule::new(BugStatus::Open, BugOp::Audit, BugStatus::Open),
    TransitionRule::new(BugStatus::InProgress, BugOp::Audit, BugStatus::InProgress),
    TransitionRule::new(BugStatus::Reopened, BugOp::Audit, BugStatus::Reopened),
    TransitionRule::new(BugStatus::Resolved, BugOp::Audit, BugStatus::Resolved),
    TransitionRule::new(BugStatus::Closed, BugOp::Audit, BugStatus::Closed),
    TransitionRule::new(BugStatus::Unknown, BugOp::Audit, BugStatus::Unknown),
];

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

/// Pure table-driven operation-enablement query for `BugRecord`.
pub fn enabled_bug_operations(rec: &BugRecord) -> Vec<EnabledOp<BugOp>> {
    table_enabled_operations(rec.status, ALL_BUG_OPS, BUG_TRANSITIONS, bug_deny_reason)
}

/// Zero-allocation table check whether a `BugOp` is enabled for a `BugStatus`.
pub fn is_bug_op_enabled(status: BugStatus, op: BugOp) -> bool {
    table_is_op_enabled(status, op, BUG_TRANSITIONS)
}

/// Pure coupled guard for closing/resolving a `Bug / Feature`:
/// Unless explicitly marked `obsolete` (discard/supersede path), a Bug/Feature cannot be closed
/// while active (`Open | Triaged | InProgress`) Tickets are still open beneath it.
pub fn validate_bug_close_no_active_tickets(
    rec: &BugRecord,
    target: BugStatus,
    active_ticket_ids: &[String],
    is_obsolete: bool,
) -> Result<(), String> {
    if target.is_closed_like() && !is_obsolete && !active_ticket_ids.is_empty() {
        return Err(format!(
            "[ERP Bug 状态机拒绝] Bug/Feature `{}` 下仍有 {} 张未结案活跃 Ticket（{}），请先完成并结案所有活跃 Ticket 后再关闭 Bug/Feature。",
            rec.bug_id,
            active_ticket_ids.len(),
            active_ticket_ids.join(", ")
        ));
    }
    Ok(())
}

const BUG_ORPHAN_RECONCILE_TABLE: &[(BugStatus, bool, BugStatus)] = &[
    (BugStatus::InProgress, true, BugStatus::Reopened),
    (BugStatus::InProgress, false, BugStatus::Open),
];

/// Pure table-driven projection reconciler: when an `InProgress` Bug has neither active Tickets
/// nor live Tasks, returns its canonical idle status (`Reopened` if `reopen_count > 0`, else `Open`).
pub fn reconcile_projected_bug_status(
    status: BugStatus,
    reopen_count: u32,
    has_active_work: bool,
) -> BugStatus {
    if has_active_work {
        return status;
    }
    let was_reopened = reopen_count > 0;
    BUG_ORPHAN_RECONCILE_TABLE
        .iter()
        .find(|(st, re, _)| *st == status && *re == was_reopened)
        .map(|(_, _, next)| *next)
        .unwrap_or(status)
}

/// Pure state-transition evaluator for `BugStatus` edges.
pub fn evaluate_bug_transition(
    rec: &BugRecord,
    target: BugStatus,
    from_zombie_ticket_reject: bool,
) -> Result<BugTransitionPlan, String> {
    if from_zombie_ticket_reject && rec.status.is_closed_like() {
        return Err(format!(
            "[ERP Bug 状态机拒绝] Bug `{}` 已处于 {:?}，禁止由驳回历史工单回退状态。",
            rec.bug_id, rec.status
        ));
    }
    let clear_resolution = matches!(target, BugStatus::Open | BugStatus::Reopened);
    let increment_reopen_count = rec.status.is_closed_like() && target == BugStatus::Reopened;
    Ok(BugTransitionPlan {
        next_status: target,
        clear_resolution,
        increment_reopen_count,
    })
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

        // Static table integrity + Unknown state fail-closed recovery check
        let all_states = [
            BugStatus::Open,
            BugStatus::InProgress,
            BugStatus::Reopened,
            BugStatus::Resolved,
            BugStatus::Closed,
            BugStatus::Unknown,
        ];
        assert!(super::super::table_engine::validate_transition_table(
            &all_states,
            ALL_BUG_OPS,
            BUG_TRANSITIONS
        )
        .is_ok());
        assert!(!is_bug_op_enabled(BugStatus::Unknown, BugOp::DispatchTicket));
        assert!(!is_bug_op_enabled(BugStatus::Unknown, BugOp::Resolve));
        assert!(is_bug_op_enabled(BugStatus::Unknown, BugOp::Reopen));
        assert!(is_bug_op_enabled(BugStatus::Unknown, BugOp::Close));
    }
}
