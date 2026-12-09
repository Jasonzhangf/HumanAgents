//! Pure FSM Operator for `Bug / Feature` ledger lifecycle and enabled operations.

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BugTransitionPlan {
    pub next_status: BugStatus,
    pub clear_resolution: bool,
    pub increment_reopen_count: bool,
}

/// Pure isolated operation-enablement table for `BugRecord`.
pub fn enabled_bug_operations(rec: &BugRecord) -> Vec<EnabledOp<BugOp>> {
    let closed_like = rec.status.is_closed_like();
    let dispatch_ticket = if closed_like {
        EnabledOp::deny(BugOp::DispatchTicket, "已解决或已关闭的 Bug/Feature 须先重开后再派单")
    } else {
        EnabledOp::allow(BugOp::DispatchTicket)
    };
    let start_progress = if matches!(rec.status, BugStatus::Open | BugStatus::Reopened) {
        EnabledOp::allow(BugOp::StartProgress)
    } else {
        EnabledOp::deny(BugOp::StartProgress, "仅 open / reopened 状态可转入处理中")
    };
    let resolve = if closed_like {
        EnabledOp::deny(BugOp::Resolve, "该记录已处于终态")
    } else {
        EnabledOp::allow(BugOp::Resolve)
    };
    let close = if rec.status == BugStatus::Closed {
        EnabledOp::deny(BugOp::Close, "该记录已关闭")
    } else {
        EnabledOp::allow(BugOp::Close)
    };
    let reopen = if closed_like {
        EnabledOp::allow(BugOp::Reopen)
    } else {
        EnabledOp::deny(BugOp::Reopen, "记录尚未关闭，无需重开")
    };
    let audit = EnabledOp::allow(BugOp::Audit);
    vec![dispatch_ticket, start_progress, resolve, close, reopen, audit]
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
    }
}
