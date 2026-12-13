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
/// Unless explicitly marked as discarded, a Bug/Feature cannot be closed
/// while active (`Open | Triaged | InProgress`) Tickets are still open beneath it.
pub fn validate_bug_close_no_active_tickets(
    rec: &BugRecord,
    target: BugStatus,
    active_ticket_ids: &[String],
    is_discard: bool,
) -> Result<(), String> {
    if target.is_closed_like() && !is_discard && !active_ticket_ids.is_empty() {
        return Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::ActiveTicketBlocksTurnEnd,
            &format!(
                "[ERP Bug 状态机拒绝] Bug/Feature `{}` 下仍有 {} 张未结案活跃 Ticket（{}），请先调用 ticket.resolve / ticket.reject 结案所有活跃 Ticket 后再关闭 Bug/Feature。",
                rec.bug_id,
                active_ticket_ids.len(),
                active_ticket_ids.join(", ")
            ),
        ));
    }
    Ok(())
}

const BUG_ORPHAN_RECONCILE_TABLE: &[(BugStatus, bool, bool, BugStatus)] = &[
    (BugStatus::InProgress, true, false, BugStatus::Reopened),
    (BugStatus::InProgress, false, false, BugStatus::Open),
];

const BUG_ZOMBIE_TICKET_REJECT_BLOCKED_STATES: &[BugStatus] =
    &[BugStatus::Resolved, BugStatus::Closed];

/// Pure table-driven projection reconciler: when an `InProgress` Bug has neither active Tickets
/// nor live Tasks, returns its canonical idle status (`Reopened` if `reopen_count > 0`, else `Open`).
pub fn reconcile_projected_bug_status(
    status: BugStatus,
    reopen_count: u32,
    has_active_work: bool,
) -> BugStatus {
    let was_reopened = reopen_count > 0;
    routecodex_v3_fsm::find_rule(
        &BUG_ORPHAN_RECONCILE_TABLE,
        |(st, re, active, _)| *st == status && *re == was_reopened && *active == has_active_work,
    )
        .expect("Bug orphan reconciliation rules must have unique matches")
        .map(|(_, _, _, next)| *next)
        .unwrap_or(status)
}

/// Pure state-transition evaluator for `BugStatus` edges, driven strictly by
/// `BUG_TRANSITIONS` + `BUG_ORPHAN_RECONCILE_TABLE` (single source of truth).
pub fn evaluate_bug_transition(
    rec: &BugRecord,
    target: BugStatus,
    from_zombie_ticket_reject: bool,
) -> Result<BugTransitionPlan, String> {
    let zombie_reject_block = routecodex_v3_fsm::find_rule(
        &BUG_ZOMBIE_TICKET_REJECT_BLOCKED_STATES,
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
    let reopen_target = if !from_zombie_ticket_reject && target == BugStatus::Open {
        routecodex_v3_fsm::find_rule(&BUG_TRANSITIONS, |rule| {
            rule.from == rec.status && rule.op == BugOp::Reopen
        })
        .map_err(|error| error.to_string())?
        .map(|rule| rule.to)
    } else {
        None
    };
    let effective_target = reopen_target.unwrap_or(target);
    let transition = routecodex_v3_fsm::find_rule(&BUG_TRANSITIONS, |rule| {
        rule.from == rec.status && rule.to == effective_target
    })
    .map_err(|error| error.to_string())?;
    let reconcile =
        routecodex_v3_fsm::find_rule(&BUG_ORPHAN_RECONCILE_TABLE, |(from, _, _, to)| {
            *from == rec.status && *to == effective_target
        })
        .map_err(|error| error.to_string())?;
    let Some(selected_transition) = transition else {
        if reconcile.is_some() {
            let clear_resolution =
                matches!(effective_target, BugStatus::Open | BugStatus::Reopened);
            return Ok(BugTransitionPlan {
                next_status: effective_target,
                clear_resolution,
                increment_reopen_count: false,
            });
        }
        return Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::InvalidInput,
            &format!(
                "[ERP Bug 状态机拒绝] Bug `{}` 不允许非法状态转移：{:?} -> {:?}（已关闭/未知状态请使用 bug.reopen 或置 status=\"reopened\" / \"closed\"）。",
                rec.bug_id, rec.status, effective_target
            ),
        ));
    };
    let clear_resolution = matches!(effective_target, BugStatus::Open | BugStatus::Reopened);
    let increment_reopen_count = selected_transition.op == BugOp::Reopen;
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
    let phase = routecodex_v3_fsm::find_rule(&BUG_DISPATCH_GATE_TABLE, |r| {
            r.enabled.map_or(true, |v| v == facts.enabled)
                && r.slots_full.map_or(true, |v| v == slots_full)
                && r.has_pending_triage
                    .map_or(true, |v| v == has_pending_triage)
                && r.has_open_candidates
                    .map_or(true, |v| v == has_open_candidates)
                && r.cooldown_active.map_or(true, |v| v == cooldown_active)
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
        assert_eq!(
            reconcile_projected_bug_status(BugStatus::InProgress, 0, false),
            BugStatus::Open
        );
        assert_eq!(
            reconcile_projected_bug_status(BugStatus::InProgress, 1, false),
            BugStatus::Reopened
        );
        assert_eq!(
            reconcile_projected_bug_status(BugStatus::InProgress, 1, true),
            BugStatus::InProgress
        );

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
}
