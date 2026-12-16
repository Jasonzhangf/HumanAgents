//! Pure Ontology-Bound FSM Operator for Agent Priority Inbox items (`InboxItemStatus`).

use super::table_engine::TransitionRule;
use super::EnabledOp;
use ha_config::ha_ontology;
use ha_types::InboxItemStatus;
use pipeline_runtime::ontology::{TransitionRule as OntologyTransitionRule, Transitions};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxOp {
    Claim,
    Release,
    Complete,
    Dismiss,
}

pub(crate) const ALL_INBOX_OPS: &[InboxOp] = &[
    InboxOp::Claim,
    InboxOp::Release,
    InboxOp::Complete,
    InboxOp::Dismiss,
];

fn inbox_guard_allow(_: &()) -> Result<(), &'static str> {
    Ok(())
}

pub(crate) const INBOX_TRANSITIONS: &[TransitionRule<InboxItemStatus, InboxOp>] = &[
    TransitionRule::new(InboxItemStatus::Queued, InboxOp::Claim, InboxItemStatus::Claimed),
    TransitionRule::new(InboxItemStatus::Queued, InboxOp::Complete, InboxItemStatus::Done),
    TransitionRule::new(InboxItemStatus::Queued, InboxOp::Dismiss, InboxItemStatus::Dismissed),
    TransitionRule::new(InboxItemStatus::Claimed, InboxOp::Release, InboxItemStatus::Queued),
    TransitionRule::new(InboxItemStatus::Claimed, InboxOp::Complete, InboxItemStatus::Done),
    TransitionRule::new(InboxItemStatus::Claimed, InboxOp::Dismiss, InboxItemStatus::Dismissed),
];

const fn compile_inbox_ontology_transitions(
) -> [OntologyTransitionRule<InboxItemStatus, InboxOp, ()>; INBOX_TRANSITIONS.len()] {
    let mut out = [const { OntologyTransitionRule {
        from: InboxItemStatus::Queued,
        op: InboxOp::Claim,
        to: InboxItemStatus::Claimed,
        guard: inbox_guard_allow,
    } }; INBOX_TRANSITIONS.len()];
    let mut i = 0;
    while i < INBOX_TRANSITIONS.len() {
        out[i] = OntologyTransitionRule {
            from: INBOX_TRANSITIONS[i].from,
            op: INBOX_TRANSITIONS[i].op,
            to: INBOX_TRANSITIONS[i].to,
            guard: inbox_guard_allow,
        };
        i += 1;
    }
    out
}

const INBOX_ONTOLOGY_TRANSITIONS_BUF: [OntologyTransitionRule<InboxItemStatus, InboxOp, ()>;
    INBOX_TRANSITIONS.len()] = compile_inbox_ontology_transitions();

fn inbox_transitions() -> &'static Transitions<'static, InboxItemStatus, InboxOp, ()> {
    static TRANSITIONS: OnceLock<Transitions<'static, InboxItemStatus, InboxOp, ()>> =
        OnceLock::new();
    TRANSITIONS.get_or_init(|| {
        ha_ontology()
            .transitions("InboxItem", &INBOX_ONTOLOGY_TRANSITIONS_BUF)
            .expect("InboxItem transition table must bind cleanly against ha_ontology()")
    })
}

fn inbox_deny_reason(_status: InboxItemStatus, op: InboxOp) -> &'static str {
    match op {
        InboxOp::Claim => "仅排队中（queued）条目可认领",
        InboxOp::Release => "仅已认领（claimed）条目可释放回队列",
        InboxOp::Complete | InboxOp::Dismiss => "条目已结束",
    }
}

pub fn enabled_inbox_operations(status: InboxItemStatus) -> Vec<EnabledOp<InboxOp>> {
    let table = inbox_transitions();
    ALL_INBOX_OPS
        .iter()
        .map(|&op| match table.transition(status, op, &()) {
            Ok(_) => EnabledOp::allow(op),
            Err("ONTOLOGY_TRANSITION_MISSING") => EnabledOp::deny(op, inbox_deny_reason(status, op)),
            Err(code) => EnabledOp::deny(op, code),
        })
        .collect()
}

pub fn evaluate_inbox_transition(
    status: InboxItemStatus,
    op: InboxOp,
) -> Result<InboxItemStatus, String> {
    match inbox_transitions().transition(status, op, &()) {
        Ok(next) => Ok(next),
        Err("ONTOLOGY_TRANSITION_MISSING") => Err(inbox_deny_reason(status, op).to_string()),
        Err(code) => Err(code.to_string()),
    }
}

pub fn is_inbox_active(status: InboxItemStatus) -> bool {
    inbox_transitions()
        .transition(status, InboxOp::Complete, &())
        .is_ok()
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
