// @chip:circuit-pure
//! Pure Ontology-Bound FSM Operator for Agent Priority Inbox items (`InboxItemStatus`).

use super::table_engine::{
    declare_ontology_transitions, ontology_evaluate_transition, ontology_is_op_enabled,
    TransitionRule,
};
use ha_types::InboxItemStatus;
use pipeline_runtime::operators::{cmp, mux};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxOp {
    Claim,
    Release,
    Complete,
    Dismiss,
}

pub(crate) const INBOX_TRANSITIONS: &[TransitionRule<InboxItemStatus, InboxOp>] = &[
    TransitionRule::new(
        InboxItemStatus::Queued,
        InboxOp::Claim,
        InboxItemStatus::Claimed,
    ),
    TransitionRule::new(
        InboxItemStatus::Queued,
        InboxOp::Complete,
        InboxItemStatus::Done,
    ),
    TransitionRule::new(
        InboxItemStatus::Queued,
        InboxOp::Dismiss,
        InboxItemStatus::Dismissed,
    ),
    TransitionRule::new(
        InboxItemStatus::Claimed,
        InboxOp::Release,
        InboxItemStatus::Queued,
    ),
    TransitionRule::new(
        InboxItemStatus::Claimed,
        InboxOp::Complete,
        InboxItemStatus::Done,
    ),
    TransitionRule::new(
        InboxItemStatus::Claimed,
        InboxOp::Dismiss,
        InboxItemStatus::Dismissed,
    ),
];

declare_ontology_transitions!(
    pub(crate) fn inbox_transitions("InboxItem", INBOX_TRANSITIONS: TransitionRule<InboxItemStatus, InboxOp>)
);

fn inbox_deny_reason(_status: InboxItemStatus, op: InboxOp) -> &'static str {
    mux::mux2(
        cmp::eq(op, InboxOp::Claim),
        "仅排队中（queued）条目可认领",
        mux::mux2(
            cmp::eq(op, InboxOp::Release),
            "仅已认领（claimed）条目可释放回队列",
            "条目已结束",
        ),
    )
}

pub fn evaluate_inbox_transition(
    status: InboxItemStatus,
    op: InboxOp,
) -> Result<InboxItemStatus, String> {
    ontology_evaluate_transition(inbox_transitions(), status, op, &(), inbox_deny_reason)
}

pub fn is_inbox_active(status: InboxItemStatus) -> bool {
    ontology_is_op_enabled(inbox_transitions(), status, InboxOp::Complete, &())
}

pub fn is_inbox_terminal(status: InboxItemStatus) -> bool {
    !is_inbox_active(status)
}

/// Pure boot/reconcile predicate: a `Claimed` inbox item whose claiming task is no longer live
/// must be released back to `Queued` so it never becomes a permanent zombie.
pub fn should_reclaim_stale_claimed(status: InboxItemStatus, claiming_task_is_live: bool) -> bool {
    status == InboxItemStatus::Claimed && !claiming_task_is_live
}

pub const INBOX_ZOMBIE_TTL_SECS: i64 = 7 * 24 * 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InboxConsumableRoleRule {
    pub role_suffix: &'static str,
    pub consumable: bool,
}

// @table:decisions object=InboxConsumableRole module=inbox_fsm_op
pub const INBOX_CONSUMABLE_ROLE_TABLE: &[InboxConsumableRoleRule] = &[
    InboxConsumableRoleRule { role_suffix: "ceo",         consumable: true },
    InboxConsumableRoleRule { role_suffix: "explicit",    consumable: true },
    InboxConsumableRoleRule { role_suffix: "implicit",    consumable: true },
    InboxConsumableRoleRule { role_suffix: "tech_master", consumable: true },
    InboxConsumableRoleRule { role_suffix: "patrol",      consumable: true },
    InboxConsumableRoleRule { role_suffix: "memory",      consumable: true },
];

pub fn is_inbox_target_slot_consumable(agent_key: &str) -> bool {
    let trimmed = agent_key.trim();
    let suffix = trimmed
        .rsplit_once(':')
        .map_or(trimmed, |(_, role)| role.trim())
        .to_ascii_lowercase();
    appsdk_table_engine::find_rule(INBOX_CONSUMABLE_ROLE_TABLE, |r| r.role_suffix == suffix)
        .ok()
        .flatten()
        .is_some_and(|r| r.consumable)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxReconcileAction {
    Keep,
    Complete,
    Dismiss,
    ReleaseToQueued,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InboxReconcileFacts {
    pub is_active: bool,
    pub is_claimed: bool,
    pub target_is_consumable_slot: bool,
    pub ref_entity_terminal_or_missing: bool,
    pub claimer_is_alive: bool,
    pub item_exceeded_ttl: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InboxReconcileRule {
    pub is_active: Option<bool>,
    pub is_claimed: Option<bool>,
    pub target_is_consumable_slot: Option<bool>,
    pub ref_entity_terminal_or_missing: Option<bool>,
    pub claimer_is_alive: Option<bool>,
    pub item_exceeded_ttl: Option<bool>,
    pub action: InboxReconcileAction,
}

// @table:decisions object=InboxItemReconcile module=inbox_fsm_op
pub const INBOX_RECONCILE_TABLE: &[InboxReconcileRule] = &[
    InboxReconcileRule { is_active: Some(false), is_claimed: None,       target_is_consumable_slot: None,        ref_entity_terminal_or_missing: None,        claimer_is_alive: None,        item_exceeded_ttl: None,        action: InboxReconcileAction::Keep },
    InboxReconcileRule { is_active: Some(true),  is_claimed: None,       target_is_consumable_slot: None,        ref_entity_terminal_or_missing: Some(true),  claimer_is_alive: None,        item_exceeded_ttl: None,        action: InboxReconcileAction::Complete },
    InboxReconcileRule { is_active: Some(true),  is_claimed: None,       target_is_consumable_slot: Some(false), ref_entity_terminal_or_missing: None,        claimer_is_alive: None,        item_exceeded_ttl: None,        action: InboxReconcileAction::Dismiss },
    InboxReconcileRule { is_active: Some(true),  is_claimed: None,       target_is_consumable_slot: Some(true),  ref_entity_terminal_or_missing: Some(false), claimer_is_alive: Some(false), item_exceeded_ttl: Some(true),  action: InboxReconcileAction::Dismiss },
    InboxReconcileRule { is_active: Some(true),  is_claimed: Some(true), target_is_consumable_slot: Some(true),  ref_entity_terminal_or_missing: Some(false), claimer_is_alive: Some(false), item_exceeded_ttl: Some(false), action: InboxReconcileAction::ReleaseToQueued },
    InboxReconcileRule { is_active: Some(true),  is_claimed: None,       target_is_consumable_slot: None,        ref_entity_terminal_or_missing: None,        claimer_is_alive: None,        item_exceeded_ttl: None,        action: InboxReconcileAction::Keep },
];

pub fn evaluate_inbox_reconcile(facts: InboxReconcileFacts) -> InboxReconcileAction {
    let refs: Vec<&InboxReconcileRule> = INBOX_RECONCILE_TABLE.iter().collect();
    appsdk_table_engine::decide(
        &refs,
        appsdk_table_engine::Mode::Ordered,
        |r| {
            r.is_active.is_none_or(|v| v == facts.is_active)
                && r.is_claimed.is_none_or(|v| v == facts.is_claimed)
                && r.target_is_consumable_slot
                    .is_none_or(|v| v == facts.target_is_consumable_slot)
                && r.ref_entity_terminal_or_missing
                    .is_none_or(|v| v == facts.ref_entity_terminal_or_missing)
                && r.claimer_is_alive
                    .is_none_or(|v| v == facts.claimer_is_alive)
                && r.item_exceeded_ttl
                    .is_none_or(|v| v == facts.item_exceeded_ttl)
        },
        |r| Ok(r.action),
    )
    .expect("INBOX_RECONCILE_TABLE evaluation failed")
    .into_iter()
    .next()
    .unwrap_or(InboxReconcileAction::Keep)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InboxFinalizeSettleRule {
    pub is_closed: Option<bool>,
    pub status: Option<ha_types::TaskStatus>,
    pub complete_claimed: bool,
}

// @table:decisions object=InboxFinalizeSettle module=inbox_fsm_op
pub const INBOX_FINALIZE_SETTLE_TABLE: &[InboxFinalizeSettleRule] = &[
    InboxFinalizeSettleRule { is_closed: Some(true),  status: None,                                      complete_claimed: true },
    InboxFinalizeSettleRule { is_closed: None,        status: Some(ha_types::TaskStatus::Succeeded),     complete_claimed: true },
    InboxFinalizeSettleRule { is_closed: None,        status: Some(ha_types::TaskStatus::ReadyForReview), complete_claimed: true },
    InboxFinalizeSettleRule { is_closed: None,        status: Some(ha_types::TaskStatus::Waiting),       complete_claimed: true },
    InboxFinalizeSettleRule { is_closed: Some(false), status: None,                                      complete_claimed: false },
];

pub fn should_complete_claimed_inbox_on_turn_finalize(
    status: ha_types::TaskStatus,
    is_closed: bool,
) -> bool {
    let refs: Vec<&InboxFinalizeSettleRule> = INBOX_FINALIZE_SETTLE_TABLE.iter().collect();
    appsdk_table_engine::decide(
        &refs,
        appsdk_table_engine::Mode::Ordered,
        |r| {
            r.is_closed.is_none_or(|v| v == is_closed)
                && r.status.is_none_or(|v| v == status)
        },
        |r| Ok(r.complete_claimed),
    )
    .expect("INBOX_FINALIZE_SETTLE_TABLE evaluation failed")
    .into_iter()
    .next()
    .unwrap_or(false)
}

pub fn extract_inbox_ref_ids_from_dedupe_key(
    dedupe_key: Option<&str>,
) -> (Option<&str>, Option<&str>) {
    let key = dedupe_key.map(str::trim).filter(|s| !s.is_empty());
    let ref_task = key.and_then(|k| {
        k.strip_prefix("boot-rfr:")
            .or_else(|| k.strip_prefix("approval:"))
            .and_then(|rest| rest.split(':').next())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    });
    let ref_ticket = key.and_then(|k| {
        k.strip_prefix("ticket:")
            .and_then(|rest| rest.split(':').next())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    });
    (ref_task, ref_ticket)
}

