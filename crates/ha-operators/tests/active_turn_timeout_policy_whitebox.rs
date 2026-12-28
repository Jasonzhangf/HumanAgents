//! Exhaustive whitebox truth-table tests proving `DEADLINE_GUARD_TABLE`
//! contains ZERO rigid task-killing actions across all non-human-wait kinds.

use ha_operators::fsm::{
    evaluate_deadline_guard, DeadlineGuardAction, DeadlineGuardFacts, DeadlineGuardKind,
    DEADLINE_GUARD_TABLE,
};

#[test]
fn deadline_guard_table_contains_zero_kill_actions() {
    assert!(!DEADLINE_GUARD_TABLE.is_empty());

    for kind in [
        DeadlineGuardKind::ActiveTurn,
        DeadlineGuardKind::ReadyForReview,
        DeadlineGuardKind::ReadyForReviewParentBusy,
        DeadlineGuardKind::InternalApprovalWait,
        DeadlineGuardKind::OrphanedWait,
    ] {
        assert_eq!(
            evaluate_deadline_guard(DeadlineGuardFacts {
                kind,
                threshold_reached: true,
                escalation_stage: 0,
            }),
            DeadlineGuardAction::KeepWaiting,
            "deadline guard must never kill {kind:?}"
        );
    }

    assert_eq!(
        evaluate_deadline_guard(DeadlineGuardFacts {
            kind: DeadlineGuardKind::HumanWait,
            threshold_reached: true,
            escalation_stage: 0,
        }),
        DeadlineGuardAction::EscalateHumanWaitFirst
    );
    assert_eq!(
        evaluate_deadline_guard(DeadlineGuardFacts {
            kind: DeadlineGuardKind::HumanWait,
            threshold_reached: true,
            escalation_stage: 1,
        }),
        DeadlineGuardAction::EscalateHumanWaitSecond
    );
    assert_eq!(
        evaluate_deadline_guard(DeadlineGuardFacts {
            kind: DeadlineGuardKind::HumanWait,
            threshold_reached: true,
            escalation_stage: 2,
        }),
        DeadlineGuardAction::KeepWaiting
    );
    assert_eq!(
        evaluate_deadline_guard(DeadlineGuardFacts {
            kind: DeadlineGuardKind::RootInternalApprovalWait,
            threshold_reached: true,
            escalation_stage: 0,
        }),
        DeadlineGuardAction::EscalateInternalApprovalToHuman
    );
}
