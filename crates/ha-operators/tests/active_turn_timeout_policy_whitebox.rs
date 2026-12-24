//! Exhaustive whitebox truth-table tests for `ACTIVE_TURN_TIMEOUT_POLICY_TABLE`
//! and `evaluate_active_turn_timeout`.

use ha_operators::fsm::{
    evaluate_active_turn_timeout, ActiveTurnTimeoutDisposition, ActiveTurnTimeoutFacts,
    ACTIVE_TURN_TIMEOUT_POLICY_TABLE,
};

#[test]
fn active_turn_timeout_table_is_complete_and_inactivity_first() {
    assert!(!ACTIVE_TURN_TIMEOUT_POLICY_TABLE.is_empty());

    // Ongoing progress (idle 10s < 1800s) past old total wall-clock limit (1807s) MUST keep running.
    assert_eq!(
        evaluate_active_turn_timeout(ActiveTurnTimeoutFacts {
            inactivity_elapsed_secs: 10,
            inactivity_limit_secs: 1_800,
            total_elapsed_secs: 1_807,
            absolute_limit_secs: 14_400,
        }),
        ActiveTurnTimeoutDisposition::KeepRunning
    );

    // True silence reaching 1800s triggers FailInactivityTimeout even below 4h ceiling.
    assert_eq!(
        evaluate_active_turn_timeout(ActiveTurnTimeoutFacts {
            inactivity_elapsed_secs: 1_800,
            inactivity_limit_secs: 1_800,
            total_elapsed_secs: 1_807,
            absolute_limit_secs: 14_400,
        }),
        ActiveTurnTimeoutDisposition::FailInactivityTimeout
    );

    // Still making progress at 4h absolute ceiling triggers FailAbsoluteTurnCeiling.
    assert_eq!(
        evaluate_active_turn_timeout(ActiveTurnTimeoutFacts {
            inactivity_elapsed_secs: 10,
            inactivity_limit_secs: 1_800,
            total_elapsed_secs: 14_400,
            absolute_limit_secs: 14_400,
        }),
        ActiveTurnTimeoutDisposition::FailAbsoluteTurnCeiling
    );

    // Both limits reached -> inactivity takes precedence cleanly.
    assert_eq!(
        evaluate_active_turn_timeout(ActiveTurnTimeoutFacts {
            inactivity_elapsed_secs: 1_800,
            inactivity_limit_secs: 1_800,
            total_elapsed_secs: 14_400,
            absolute_limit_secs: 14_400,
        }),
        ActiveTurnTimeoutDisposition::FailInactivityTimeout
    );
}
