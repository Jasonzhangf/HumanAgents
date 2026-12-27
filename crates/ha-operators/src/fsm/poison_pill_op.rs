// @chip:circuit-pure
//! Pure table-driven poison-pill quarantine decision operator for boot recovery.
//! Uses `FlagRow` + `FlagRowPolicy` with zero hand-written discrete control flow.

use pipeline_runtime::operators::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};
use pipeline_runtime::operators::lut;

/// Deterministic per-task poison-pill evaluation outcome (ADR §5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoisonPillDecision {
    Healthy,
    AlreadyQuarantined,
    QuarantineCrashLoop { strikes: usize },
    QuarantineRetryExhausted { retry_count: u64 },
}

/// Tag-only action selected by `POISON_PILL_DECISION_TABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoisonPillAction {
    Healthy,
    AlreadyQuarantined,
    QuarantineCrashLoop,
    QuarantineRetryExhausted,
}

// @table:decisions id=poison_pill_op.quarantine object=PoisonPillQuarantine hit=unique
pub const POISON_PILL_DECISION_TABLE: &[FlagRow<PoisonPillAction, 3>] = &[
    // [already_quarantined, crash_threshold_reached, retry_threshold_reached] -> action
    FlagRow {
        when: [IS, ANY, ANY],
        out: PoisonPillAction::AlreadyQuarantined,
    },
    FlagRow {
        when: [NOT, IS, ANY],
        out: PoisonPillAction::QuarantineCrashLoop,
    },
    FlagRow {
        when: [NOT, NOT, IS],
        out: PoisonPillAction::QuarantineRetryExhausted,
    },
    FlagRow {
        when: [NOT, NOT, NOT],
        out: PoisonPillAction::Healthy,
    },
];

pub const POISON_PILL_DECISION_POLICY: FlagRowPolicy<'_, PoisonPillAction, 3> = FlagRowPolicy {
    rules: POISON_PILL_DECISION_TABLE,
};

/// Evaluates whether a task should be quarantined as a poison pill on boot recovery.
pub fn evaluate_poison_pill_quarantine(
    already_quarantined: bool,
    consecutive_crash_strikes: usize,
    retry_count: u64,
) -> PoisonPillDecision {
    let crash_hit = consecutive_crash_strikes >= ha_types::POISON_PILL_CRASH_THRESHOLD;
    let retry_hit = retry_count >= ha_types::POISON_PILL_RETRY_THRESHOLD;
    let action = POISON_PILL_DECISION_POLICY
        .decide([already_quarantined, crash_hit, retry_hit])
        .expect("POISON_PILL_DECISION_TABLE must be disjoint and exhaustive");
    let outcomes = [
        (PoisonPillAction::Healthy, PoisonPillDecision::Healthy),
        (
            PoisonPillAction::AlreadyQuarantined,
            PoisonPillDecision::AlreadyQuarantined,
        ),
        (
            PoisonPillAction::QuarantineCrashLoop,
            PoisonPillDecision::QuarantineCrashLoop {
                strikes: consecutive_crash_strikes,
            },
        ),
        (
            PoisonPillAction::QuarantineRetryExhausted,
            PoisonPillDecision::QuarantineRetryExhausted { retry_count },
        ),
    ];
    lut::map_key_or(&outcomes, &action, PoisonPillDecision::Healthy)
        .expect("poison pill action mapping table must be disjoint")
}
