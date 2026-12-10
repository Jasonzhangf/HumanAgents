//! Pure Table-Driven FSM Operator for Agent Priority Inbox items (`InboxItemStatus`).

use super::table_engine::{
    table_enabled_operations, table_evaluate_transition, table_is_op_enabled, TransitionRule,
};
use super::EnabledOp;
use ha_types::InboxItemStatus;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxOp {
    Claim,
    Release,
    Complete,
    Dismiss,
}

pub(crate) const ALL_INBOX_OPS: &[InboxOp] = &[InboxOp::Claim, InboxOp::Release, InboxOp::Complete, InboxOp::Dismiss];
pub(crate) const INBOX_TRANSITIONS: &[TransitionRule<InboxItemStatus, InboxOp>] = &[
    TransitionRule::new(InboxItemStatus::Queued, InboxOp::Claim, InboxItemStatus::Claimed),
    TransitionRule::new(InboxItemStatus::Queued, InboxOp::Complete, InboxItemStatus::Done),
    TransitionRule::new(InboxItemStatus::Queued, InboxOp::Dismiss, InboxItemStatus::Dismissed),
    TransitionRule::new(InboxItemStatus::Claimed, InboxOp::Release, InboxItemStatus::Queued),
    TransitionRule::new(InboxItemStatus::Claimed, InboxOp::Complete, InboxItemStatus::Done),
    TransitionRule::new(InboxItemStatus::Claimed, InboxOp::Dismiss, InboxItemStatus::Dismissed),
];

fn inbox_deny_reason(_status: InboxItemStatus, op: InboxOp) -> &'static str {
    match op {
        InboxOp::Claim => "仅排队中（queued）条目可认领",
        InboxOp::Release => "仅已认领（claimed）条目可释放回队列",
        InboxOp::Complete | InboxOp::Dismiss => "条目已结束",
    }
}

pub fn enabled_inbox_operations(status: InboxItemStatus) -> Vec<EnabledOp<InboxOp>> {
    table_enabled_operations(status, ALL_INBOX_OPS, INBOX_TRANSITIONS, inbox_deny_reason)
}

pub fn evaluate_inbox_transition(
    status: InboxItemStatus,
    op: InboxOp,
) -> Result<InboxItemStatus, String> {
    table_evaluate_transition(status, op, INBOX_TRANSITIONS, inbox_deny_reason)
}

pub fn is_inbox_active(status: InboxItemStatus) -> bool {
    table_is_op_enabled(status, InboxOp::Complete, INBOX_TRANSITIONS)
}

pub fn is_inbox_terminal(status: InboxItemStatus) -> bool {
    !is_inbox_active(status)
}

/// Pure boot/reconcile predicate: a `Claimed` inbox item whose claiming task is no longer live
/// must be released back to `Queued` so it never becomes a permanent zombie.
pub fn should_reclaim_stale_claimed(status: InboxItemStatus, claiming_task_is_live: bool) -> bool {
    status == InboxItemStatus::Claimed && !claiming_task_is_live
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbox_fsm_enforces_claim_release_complete_and_stale_reclaim() {
        assert_eq!(
            evaluate_inbox_transition(InboxItemStatus::Queued, InboxOp::Claim).unwrap(),
            InboxItemStatus::Claimed
        );
        assert!(evaluate_inbox_transition(InboxItemStatus::Claimed, InboxOp::Claim).is_err());
        assert_eq!(
            evaluate_inbox_transition(InboxItemStatus::Claimed, InboxOp::Release).unwrap(),
            InboxItemStatus::Queued
        );
        assert_eq!(
            evaluate_inbox_transition(InboxItemStatus::Claimed, InboxOp::Complete).unwrap(),
            InboxItemStatus::Done
        );
        assert!(evaluate_inbox_transition(InboxItemStatus::Done, InboxOp::Complete).is_err());
        assert!(should_reclaim_stale_claimed(InboxItemStatus::Claimed, false));
        assert!(!should_reclaim_stale_claimed(InboxItemStatus::Claimed, true));
        assert!(!should_reclaim_stale_claimed(InboxItemStatus::Queued, false));
    }
}
