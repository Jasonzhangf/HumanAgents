// @chip:circuit-pure
//! Pure Table-Driven FSM Operator for Runtime Ticket-Holder Watchdog.
//!
//! Prevents silent stalls when an agent holds an unclosed Ticket (`Open` | `Triaged` | `InProgress`)
//! with no live dedicated execution task:
//! - No provider error & holder idle -> `WakeHolder` (bounded by cooldown & max wakes)
//! - Provider error present (failed linked/holder task or open circuit) -> `ReportProviderErrorToCeo`

#[allow(unused_imports)]
use crate::z3k_ops::*;
use super::table_engine::{
    declare_ontology_transitions, ontology_is_op_enabled,
    TransitionRule,
};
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
    let mut state = TicketHolderWatchdogState::IdleUnattended;
    when(
        facts.secs_since_last_wake.is_some_and(|since| since < HOLDER_WATCHDOG_WAKE_COOLDOWN_SECS),
        || state = TicketHolderWatchdogState::WakeCooldownActive,
    );
    when(
        facts.wake_count >= HOLDER_WATCHDOG_MAX_WAKES,
        || state = TicketHolderWatchdogState::WakeBudgetExhausted,
    );
    when(
        facts.age_secs > HOLDER_WATCHDOG_MAX_AGE_SECS,
        || state = TicketHolderWatchdogState::StaleExpired,
    );
    when(
        facts.age_secs < HOLDER_WATCHDOG_GRACE_SECS,
        || state = TicketHolderWatchdogState::WithinGraceWindow,
    );
    when(facts.has_provider_error, || {
        state = mux2_lazy(
            facts.provider_error_already_reported,
            || TicketHolderWatchdogState::ProviderErrorReported,
            || TicketHolderWatchdogState::ProviderErrorBlocked,
        );
    });
    when(
        facts.holder_is_busy,
        || state = TicketHolderWatchdogState::HolderBusy,
    );
    when(
        facts.holder_is_paused,
        || state = TicketHolderWatchdogState::HolderPaused,
    );
    when(
        facts.age_secs < 0 || (facts.holder_is_busy && facts.holder_is_paused),
        || state = TicketHolderWatchdogState::Unknown,
    );
    state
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

}
