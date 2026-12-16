//! Pure Table-Driven FSM Operator for Runtime Ticket-Holder Watchdog.
//!
//! Prevents silent stalls when an agent holds an unclosed Ticket (`Open` | `Triaged` | `InProgress`)
//! with no live dedicated execution task:
//! - No provider error & holder idle -> `WakeHolder` (bounded by cooldown & max wakes)
//! - Provider error present (failed linked/holder task or open circuit) -> `ReportProviderErrorToCeo`

use super::table_engine::{
    declare_ontology_transitions, ontology_enabled_operations, ontology_is_op_enabled,
    TransitionRule,
};
use super::EnabledOp;
use serde::{Deserialize, Serialize};

pub const HOLDER_WATCHDOG_GRACE_SECS: i64 = 60;
pub const HOLDER_WATCHDOG_MAX_AGE_SECS: i64 = 86_400;
pub const HOLDER_WATCHDOG_WAKE_COOLDOWN_SECS: i64 = 180;
pub const HOLDER_WATCHDOG_MAX_WAKES: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketHolderWatchdogState {
    HolderBusy,
    HolderPaused,
    WithinGraceWindow,
    StaleExpired,
    ProviderErrorBlocked,
    ProviderErrorReported,
    IdleUnattended,
    WakeCooldownActive,
    WakeBudgetExhausted,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketHolderWatchdogOp {
    WakeHolder,
    ReportProviderErrorToCeo,
    ReportUnknownState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketHolderWatchdogFacts {
    pub age_secs: i64,
    pub holder_is_busy: bool,
    pub holder_is_paused: bool,
    pub has_provider_error: bool,
    pub provider_error_already_reported: bool,
    pub wake_count: u8,
    pub secs_since_last_wake: Option<i64>,
}

pub(crate) const ALL_WATCHDOG_OPS: &[TicketHolderWatchdogOp] = &[
    TicketHolderWatchdogOp::WakeHolder,
    TicketHolderWatchdogOp::ReportProviderErrorToCeo,
    TicketHolderWatchdogOp::ReportUnknownState,
];

// @table:transitions object=TicketHolder module=ticket-holder-watchdog initial=IdleUnattended,ProviderErrorBlocked,Unknown terminal=HolderBusy,ProviderErrorReported
pub(crate) const WATCHDOG_TRANSITIONS: &[TransitionRule<TicketHolderWatchdogState, TicketHolderWatchdogOp>] = &[
    TransitionRule::new(
        TicketHolderWatchdogState::IdleUnattended,
        TicketHolderWatchdogOp::WakeHolder,
        TicketHolderWatchdogState::HolderBusy,
    ),
    TransitionRule::new(
        TicketHolderWatchdogState::ProviderErrorBlocked,
        TicketHolderWatchdogOp::ReportProviderErrorToCeo,
        TicketHolderWatchdogState::ProviderErrorReported,
    ),
    // Explicit Unknown-state handling plan: surface diagnostic alert instead of silently returning None.
    TransitionRule::new(
        TicketHolderWatchdogState::Unknown,
        TicketHolderWatchdogOp::ReportUnknownState,
        TicketHolderWatchdogState::ProviderErrorReported,
    ),
];

declare_ontology_transitions!(
    pub(crate) fn ticket_holder_watchdog_transitions(
        "WatchdogWokenState",
        WATCHDOG_TRANSITIONS: TransitionRule<TicketHolderWatchdogState, TicketHolderWatchdogOp>
    )
);

/// Classifies the current unattended-ticket holder facts into a discrete FSM state.
/// Invalid/contradictory facts explicitly map to `TicketHolderWatchdogState::Unknown`.
pub fn classify_ticket_holder_watchdog_state(
    facts: &TicketHolderWatchdogFacts,
) -> TicketHolderWatchdogState {
    if facts.age_secs < 0 || (facts.holder_is_busy && facts.holder_is_paused) {
        return TicketHolderWatchdogState::Unknown;
    }
    if facts.holder_is_paused {
        return TicketHolderWatchdogState::HolderPaused;
    }
    if facts.holder_is_busy {
        return TicketHolderWatchdogState::HolderBusy;
    }
    if facts.has_provider_error {
        return if facts.provider_error_already_reported {
            TicketHolderWatchdogState::ProviderErrorReported
        } else {
            TicketHolderWatchdogState::ProviderErrorBlocked
        };
    }
    if facts.age_secs < HOLDER_WATCHDOG_GRACE_SECS {
        return TicketHolderWatchdogState::WithinGraceWindow;
    }
    if facts.age_secs > HOLDER_WATCHDOG_MAX_AGE_SECS {
        return TicketHolderWatchdogState::StaleExpired;
    }
    if facts.wake_count >= HOLDER_WATCHDOG_MAX_WAKES {
        return TicketHolderWatchdogState::WakeBudgetExhausted;
    }
    if let Some(since) = facts.secs_since_last_wake {
        if since < HOLDER_WATCHDOG_WAKE_COOLDOWN_SECS {
            return TicketHolderWatchdogState::WakeCooldownActive;
        }
    }
    TicketHolderWatchdogState::IdleUnattended
}

/// Pure table-driven per-state operation enablement projection.
pub fn enabled_ticket_holder_watchdog_ops(
    state: TicketHolderWatchdogState,
) -> Vec<EnabledOp<TicketHolderWatchdogOp>> {
    ontology_enabled_operations(ticket_holder_watchdog_transitions(), state, ALL_WATCHDOG_OPS, &(), |st, op| {
        match (st, op) {
            (TicketHolderWatchdogState::HolderBusy, _) => "持票 Agent 当前正在执行",
            (TicketHolderWatchdogState::HolderPaused, _) => "持票 Agent 或项目处于暂停状态",
            (TicketHolderWatchdogState::WithinGraceWindow, _) => "工单尚在初始分诊宽限期内",
            (TicketHolderWatchdogState::StaleExpired, _) => "历史超期工单不再自动唤醒",
            (TicketHolderWatchdogState::ProviderErrorReported, _) => "Provider 异常已上报 CEO",
            (TicketHolderWatchdogState::WakeCooldownActive, _) => "处于唤醒退避冷却窗口",
            (TicketHolderWatchdogState::WakeBudgetExhausted, _) => "已达最大唤醒次数上限",
            (TicketHolderWatchdogState::ProviderErrorBlocked, TicketHolderWatchdogOp::WakeHolder) => {
                "存在 Provider 异常，禁止空唤醒，应直接上报 CEO"
            }
            (
                TicketHolderWatchdogState::IdleUnattended,
                TicketHolderWatchdogOp::ReportProviderErrorToCeo | TicketHolderWatchdogOp::ReportUnknownState,
            ) => "无 Provider 或状态异常，无需上报错误",
            (
                TicketHolderWatchdogState::ProviderErrorBlocked,
                TicketHolderWatchdogOp::ReportUnknownState,
            ) => "已知为 Provider 异常，请走 ReportProviderErrorToCeo",
            (
                TicketHolderWatchdogState::Unknown,
                TicketHolderWatchdogOp::WakeHolder | TicketHolderWatchdogOp::ReportProviderErrorToCeo,
            ) => "未知/矛盾巡检态仅允许执行 ReportUnknownState 上报诊断",
            (TicketHolderWatchdogState::IdleUnattended, TicketHolderWatchdogOp::WakeHolder)
            | (TicketHolderWatchdogState::ProviderErrorBlocked, TicketHolderWatchdogOp::ReportProviderErrorToCeo)
            | (TicketHolderWatchdogState::Unknown, TicketHolderWatchdogOp::ReportUnknownState) => "",
        }
    })
}

/// Single table-driven decision entry: returns the exact enabled action (`WakeHolder` or
/// `ReportProviderErrorToCeo`) or `None` when no action is legal in the current state.
pub fn evaluate_ticket_holder_watchdog(
    facts: &TicketHolderWatchdogFacts,
) -> Option<TicketHolderWatchdogOp> {
    let state = classify_ticket_holder_watchdog_state(facts);
    ALL_WATCHDOG_OPS
        .iter()
        .copied()
        .find(|&op| ontology_is_op_enabled(ticket_holder_watchdog_transitions(), state, op, &()))
}

/// Parses `"<count>:<epoch_secs>"` wake tracking marker persisted in runtime state.
pub fn parse_holder_wake_marker(raw: Option<&str>) -> (u8, Option<i64>) {
    let Some(s) = raw else {
        return (0, None);
    };
    let mut parts = s.split(':');
    let count = parts
        .next()
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(0);
    let ts = parts.next().and_then(|v| v.parse::<i64>().ok());
    (count, ts)
}

pub fn format_holder_wake_marker(count: u8, epoch_secs: i64) -> String {
    format!("{count}:{epoch_secs}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle_facts() -> TicketHolderWatchdogFacts {
        TicketHolderWatchdogFacts {
            age_secs: 120,
            holder_is_busy: false,
            holder_is_paused: false,
            has_provider_error: false,
            provider_error_already_reported: false,
            wake_count: 0,
            secs_since_last_wake: None,
        }
    }

    #[test]
    fn watchdog_table_wakes_idle_holder_without_provider_error_and_enforces_cooldown_cap() {
        let mut f = idle_facts();
        assert_eq!(
            evaluate_ticket_holder_watchdog(&f),
            Some(TicketHolderWatchdogOp::WakeHolder)
        );

        // Within grace window -> Noop
        f.age_secs = 20;
        assert_eq!(evaluate_ticket_holder_watchdog(&f), None);

        // Cooldown window -> Noop; after cooldown -> WakeHolder again
        f.age_secs = 300;
        f.wake_count = 1;
        f.secs_since_last_wake = Some(60);
        assert_eq!(evaluate_ticket_holder_watchdog(&f), None);
        f.secs_since_last_wake = Some(HOLDER_WATCHDOG_WAKE_COOLDOWN_SECS);
        assert_eq!(
            evaluate_ticket_holder_watchdog(&f),
            Some(TicketHolderWatchdogOp::WakeHolder)
        );

        // Exhausted wake cap -> Noop
        f.wake_count = HOLDER_WATCHDOG_MAX_WAKES;
        assert_eq!(evaluate_ticket_holder_watchdog(&f), None);
    }

    #[test]
    fn watchdog_table_reports_provider_error_to_ceo_instead_of_waking_broken_holder() {
        let mut f = idle_facts();
        f.age_secs = 10; // Even inside grace window, a real provider error escalates immediately!
        f.has_provider_error = true;
        assert_eq!(
            evaluate_ticket_holder_watchdog(&f),
            Some(TicketHolderWatchdogOp::ReportProviderErrorToCeo)
        );
        let ops = enabled_ticket_holder_watchdog_ops(classify_ticket_holder_watchdog_state(&f));
        assert!(!ops.iter().find(|o| o.op == TicketHolderWatchdogOp::WakeHolder).unwrap().enabled);
        assert!(ops
            .iter()
            .find(|o| o.op == TicketHolderWatchdogOp::ReportProviderErrorToCeo)
            .unwrap()
            .enabled);

        // Once reported for this error signature -> deduped Noop
        f.provider_error_already_reported = true;
        assert_eq!(evaluate_ticket_holder_watchdog(&f), None);

        // Paused or busy holder -> Noop
        f.provider_error_already_reported = false;
        f.holder_is_paused = true;
        assert_eq!(evaluate_ticket_holder_watchdog(&f), None);
    }
}
