//! Pure FSM Operator for Agent Priority Inbox items (`InboxItemStatus`).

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

fn is_inbox_terminal(status: InboxItemStatus) -> bool {
    matches!(status, InboxItemStatus::Done | InboxItemStatus::Dismissed)
}

/// Pure isolated operation-enablement table for `AgentInboxItem`.
pub fn enabled_inbox_operations(status: InboxItemStatus) -> Vec<EnabledOp<InboxOp>> {
    let claim = if status == InboxItemStatus::Queued {
        EnabledOp::allow(InboxOp::Claim)
    } else {
        EnabledOp::deny(InboxOp::Claim, "仅排队中（queued）条目可认领")
    };
    let release = if status == InboxItemStatus::Claimed {
        EnabledOp::allow(InboxOp::Release)
    } else {
        EnabledOp::deny(InboxOp::Release, "仅已认领（claimed）条目可释放回队列")
    };
    let complete = if !is_inbox_terminal(status) {
        EnabledOp::allow(InboxOp::Complete)
    } else {
        EnabledOp::deny(InboxOp::Complete, "条目已结束")
    };
    let dismiss = if !is_inbox_terminal(status) {
        EnabledOp::allow(InboxOp::Dismiss)
    } else {
        EnabledOp::deny(InboxOp::Dismiss, "条目已结束")
    };
    vec![claim, release, complete, dismiss]
}

/// Pure state-transition evaluator for `InboxItemStatus`.
pub fn evaluate_inbox_transition(
    status: InboxItemStatus,
    op: InboxOp,
) -> Result<InboxItemStatus, String> {
    let ops = enabled_inbox_operations(status);
    if let Some(entry) = ops.into_iter().find(|o| o.op == op) {
        if !entry.enabled {
            return Err(entry
                .reason
                .unwrap_or_else(|| format!("[InboxFSM 拒绝] 状态 {:?} 不允许执行 {:?}", status, op)));
        }
    }
    let next = match op {
        InboxOp::Claim => InboxItemStatus::Claimed,
        InboxOp::Release => InboxItemStatus::Queued,
        InboxOp::Complete => InboxItemStatus::Done,
        InboxOp::Dismiss => InboxItemStatus::Dismissed,
    };
    Ok(next)
}

/// Pure boot/reconcile predicate: a `Claimed` inbox item whose claiming task is no longer live
/// must be released back to `Queued` so it never becomes a permanent zombie.
pub fn should_reclaim_stale_claimed(
    status: InboxItemStatus,
    claiming_task_is_live: bool,
) -> bool {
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
