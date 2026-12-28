//! Whitebox contract and exhaustive truth-table tests for declarative
//! `DeadlineGuard` unresolved-wait admission and `ManagedExecJob` status/pending policy tables.

use ha_operators::fsm::{
    evaluate_deadline_guard, evaluate_managed_exec_is_pending,
    evaluate_managed_exec_status_policy, evaluate_managed_exec_transition,
    evaluate_unresolved_wait_disposition, evaluate_unresolved_wait_guard, DeadlineGuardAction,
    DeadlineGuardFacts, DeadlineGuardKind, UnresolvedWaitDisposition, UnresolvedWaitFacts,
    MANAGED_EXEC_PENDING_TABLE, MANAGED_EXEC_STATUS_POLICY_TABLE,
    UNRESOLVED_WAIT_ADMISSION_TABLE,
};
use ha_types::ManagedExecStatus;

const DEADLINE_GUARD_SRC: &str = include_str!("../src/fsm/deadline_guard_op.rs");
const MANAGED_EXEC_FSM_SRC: &str = include_str!("../src/fsm/managed_exec_fsm_op.rs");

fn base_wait_facts() -> UnresolvedWaitFacts {
    UnresolvedWaitFacts {
        is_waiting_or_blocked: true,
        is_active_or_scheduled: false,
        is_paused_or_closed_or_design: false,
        is_human_wait: false,
        is_interactive_user_session: false,
        has_internal_approval: false,
        is_user_root: false,
        has_live_descendants: false,
        has_live_delegated_peers: false,
        has_live_outgoing_tickets: false,
        has_pending_timers: false,
        has_pending_managed_execs: false,
    }
}

#[test]
fn deadline_guard_declares_unresolved_wait_admission_table_and_evaluator() {
    assert!(
        DEADLINE_GUARD_SRC.contains("object=DeadlineGuard module=unresolved-wait-admission"),
        "deadline_guard_op.rs must declare @table:decisions object=DeadlineGuard module=unresolved-wait-admission"
    );
    assert!(
        DEADLINE_GUARD_SRC.contains("pub const UNRESOLVED_WAIT_ADMISSION_TABLE"),
        "deadline_guard_op.rs must declare pub const UNRESOLVED_WAIT_ADMISSION_TABLE"
    );
    assert!(
        DEADLINE_GUARD_SRC.contains("pub fn evaluate_unresolved_wait_guard("),
        "deadline_guard_op.rs must expose pub fn evaluate_unresolved_wait_guard"
    );
    assert!(
        DEADLINE_GUARD_SRC.contains("pub fn evaluate_unresolved_wait_disposition("),
        "deadline_guard_op.rs must expose pub fn evaluate_unresolved_wait_disposition"
    );
    assert_eq!(UNRESOLVED_WAIT_ADMISSION_TABLE.len(), 13);
    assert_eq!(
        evaluate_deadline_guard(DeadlineGuardFacts {
            kind: DeadlineGuardKind::OrphanedWait,
            threshold_reached: true,
            escalation_stage: 0,
        }),
        DeadlineGuardAction::KeepWaiting
    );
}

#[test]
fn unresolved_wait_admission_table_covers_every_rule_and_protection() {
    // 1. Not waiting or blocked -> skip
    let mut f = base_wait_facts();
    f.is_waiting_or_blocked = false;
    assert_eq!(
        evaluate_unresolved_wait_disposition(f),
        UnresolvedWaitDisposition::SkipNotEligible
    );
    assert_eq!(evaluate_unresolved_wait_guard(f, true), DeadlineGuardAction::KeepWaiting);

    // 2. Paused / closed / design -> skip
    let mut f = base_wait_facts();
    f.is_paused_or_closed_or_design = true;
    assert_eq!(
        evaluate_unresolved_wait_disposition(f),
        UnresolvedWaitDisposition::SkipNotEligible
    );

    // 3. Active / queued / pending requeue / coalesced wake -> skip
    let mut f = base_wait_facts();
    f.is_active_or_scheduled = true;
    assert_eq!(
        evaluate_unresolved_wait_disposition(f),
        UnresolvedWaitDisposition::SkipNotEligible
    );

    // 4. Human wait -> skip
    let mut f = base_wait_facts();
    f.is_human_wait = true;
    assert_eq!(
        evaluate_unresolved_wait_disposition(f),
        UnresolvedWaitDisposition::SkipNotEligible
    );

    // 5-6. Descendants and pending managed execs protect both orphan and internal approval waits
    for has_internal in [false, true] {
        let mut f_desc = base_wait_facts();
        f_desc.has_internal_approval = has_internal;
        f_desc.has_live_descendants = true;
        assert_eq!(
            evaluate_unresolved_wait_disposition(f_desc),
            UnresolvedWaitDisposition::SkipProtectedByWaitTarget
        );
        assert_eq!(evaluate_unresolved_wait_guard(f_desc, true), DeadlineGuardAction::KeepWaiting);

        let mut f_exec = base_wait_facts();
        f_exec.has_internal_approval = has_internal;
        f_exec.has_pending_managed_execs = true;
        assert_eq!(
            evaluate_unresolved_wait_disposition(f_exec),
            UnresolvedWaitDisposition::SkipProtectedByWaitTarget
        );
        assert_eq!(evaluate_unresolved_wait_guard(f_exec, true), DeadlineGuardAction::KeepWaiting);
    }

    // 7-9. Delegated peers, outgoing tickets, and pending timers protect orphaned waits
    for idx in 0..3 {
        let mut f = base_wait_facts();
        match idx {
            0 => f.has_live_delegated_peers = true,
            1 => f.has_live_outgoing_tickets = true,
            _ => f.has_pending_timers = true,
        }
        assert_eq!(
            evaluate_unresolved_wait_disposition(f),
            UnresolvedWaitDisposition::SkipProtectedByWaitTarget
        );
        assert_eq!(evaluate_unresolved_wait_guard(f, true), DeadlineGuardAction::KeepWaiting);
    }

    // 10. Interactive user root session without internal approval stays Waiting
    let mut f_interactive = base_wait_facts();
    f_interactive.is_interactive_user_session = true;
    f_interactive.has_internal_approval = false;
    assert_eq!(
        evaluate_unresolved_wait_disposition(f_interactive),
        UnresolvedWaitDisposition::SkipNotEligible
    );
    assert_eq!(
        evaluate_unresolved_wait_guard(f_interactive, true),
        DeadlineGuardAction::KeepWaiting
    );

    // 11. User root internal approval still escalates even when interactive or delegated peer is live
    let mut f_root = base_wait_facts();
    f_root.has_internal_approval = true;
    f_root.is_interactive_user_session = true;
    f_root.is_user_root = true;
    f_root.has_live_delegated_peers = true;
    assert_eq!(
        evaluate_unresolved_wait_disposition(f_root),
        UnresolvedWaitDisposition::Evaluate(DeadlineGuardKind::RootInternalApprovalWait)
    );
    assert_eq!(
        evaluate_unresolved_wait_guard(f_root, true),
        DeadlineGuardAction::EscalateInternalApprovalToHuman
    );
    assert_eq!(
        evaluate_unresolved_wait_guard(f_root, false),
        DeadlineGuardAction::KeepWaiting
    );

    // 11. Non-root internal approval stays waiting (never killed by rigid wall-clock timer)
    let mut f_int = base_wait_facts();
    f_int.has_internal_approval = true;
    f_int.is_user_root = false;
    assert_eq!(
        evaluate_unresolved_wait_disposition(f_int),
        UnresolvedWaitDisposition::Evaluate(DeadlineGuardKind::InternalApprovalWait)
    );
    assert_eq!(
        evaluate_unresolved_wait_guard(f_int, true),
        DeadlineGuardAction::KeepWaiting
    );

    // 12. Unprotected idle wait stays waiting (never killed by rigid wall-clock timer)
    let f_orphan = base_wait_facts();
    assert_eq!(
        evaluate_unresolved_wait_disposition(f_orphan),
        UnresolvedWaitDisposition::Evaluate(DeadlineGuardKind::OrphanedWait)
    );
    assert_eq!(
        evaluate_unresolved_wait_guard(f_orphan, true),
        DeadlineGuardAction::KeepWaiting
    );
    assert_eq!(
        evaluate_unresolved_wait_guard(f_orphan, false),
        DeadlineGuardAction::KeepWaiting
    );

    // Exhaustive sweep over all 5 wait-target bits for OrphanedWait -> always KeepWaiting
    for mask in 0u8..32 {
        let mut f = base_wait_facts();
        f.has_live_descendants = (mask & 1) != 0;
        f.has_live_delegated_peers = (mask & 2) != 0;
        f.has_live_outgoing_tickets = (mask & 4) != 0;
        f.has_pending_timers = (mask & 8) != 0;
        f.has_pending_managed_execs = (mask & 16) != 0;
        assert_eq!(
            evaluate_unresolved_wait_guard(f, true),
            DeadlineGuardAction::KeepWaiting,
            "wait-target mask={mask:05b}"
        );
    }
}

#[test]
fn managed_exec_fsm_declares_status_and_pending_policy_tables() {
    assert!(
        MANAGED_EXEC_FSM_SRC.contains("object=ManagedExecJob module=managed-exec-status-policy"),
        "managed_exec_fsm_op.rs must declare @table:decisions object=ManagedExecJob module=managed-exec-status-policy"
    );
    assert!(
        MANAGED_EXEC_FSM_SRC.contains("pub const MANAGED_EXEC_STATUS_POLICY_TABLE"),
        "managed_exec_fsm_op.rs must declare pub const MANAGED_EXEC_STATUS_POLICY_TABLE"
    );
    assert!(
        MANAGED_EXEC_FSM_SRC.contains("object=ManagedExecJob module=managed-exec-pending"),
        "managed_exec_fsm_op.rs must declare @table:decisions object=ManagedExecJob module=managed-exec-pending"
    );
    assert!(
        MANAGED_EXEC_FSM_SRC.contains("pub const MANAGED_EXEC_PENDING_TABLE"),
        "managed_exec_fsm_op.rs must declare pub const MANAGED_EXEC_PENDING_TABLE"
    );
    assert!(
        MANAGED_EXEC_FSM_SRC.contains("pub fn evaluate_managed_exec_status_policy("),
        "managed_exec_fsm_op.rs must expose pub fn evaluate_managed_exec_status_policy"
    );
    assert!(
        MANAGED_EXEC_FSM_SRC.contains("pub fn evaluate_managed_exec_is_pending("),
        "managed_exec_fsm_op.rs must expose pub fn evaluate_managed_exec_is_pending"
    );
    assert_eq!(MANAGED_EXEC_STATUS_POLICY_TABLE.len(), 6);
    assert_eq!(MANAGED_EXEC_PENDING_TABLE.len(), 4);
    assert_eq!(
        evaluate_managed_exec_transition(ManagedExecStatus::Running, ManagedExecStatus::Cancelled)
            .expect("Running -> Cancelled must remain legal"),
        ManagedExecStatus::Cancelled
    );
}

#[test]
fn deadline_guard_never_kills_on_silence_or_wall_clock() {
    for kind in [
        DeadlineGuardKind::ActiveTurn,
        DeadlineGuardKind::ReadyForReview,
        DeadlineGuardKind::ReadyForReviewParentBusy,
        DeadlineGuardKind::InternalApprovalWait,
        DeadlineGuardKind::OrphanedWait,
    ] {
        for threshold_reached in [false, true] {
            for stage in [0u8, 1, 2] {
                assert_eq!(
                    evaluate_deadline_guard(DeadlineGuardFacts {
                        kind,
                        threshold_reached,
                        escalation_stage: stage,
                    }),
                    DeadlineGuardAction::KeepWaiting,
                    "rigid timer must never kill or close {kind:?} (threshold={threshold_reached}, stage={stage})"
                );
            }
        }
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
            kind: DeadlineGuardKind::RootInternalApprovalWait,
            threshold_reached: true,
            escalation_stage: 0,
        }),
        DeadlineGuardAction::EscalateInternalApprovalToHuman
    );
}

#[test]
fn managed_exec_status_and_pending_policy_truth_table_exhaustive() {
    let cases = [
        // (status, is_running, initial_delivered, requires_wakeup, pending_when_undelivered, pending_when_delivered)
        (ManagedExecStatus::Running, true, false, false, true, true),
        (ManagedExecStatus::Succeeded, false, false, true, true, false),
        (ManagedExecStatus::Failed, false, false, true, true, false),
        (ManagedExecStatus::TimedOut, false, false, true, true, false),
        (ManagedExecStatus::Cancelled, false, true, false, false, false),
        (ManagedExecStatus::InterruptedByRestart, false, false, true, true, false),
    ];
    for (status, running, init_deliv, wakeup, pend_false, pend_true) in cases {
        let p = evaluate_managed_exec_status_policy(status).expect("status policy");
        assert_eq!(p.is_running, running, "{status:?} is_running");
        assert_eq!(p.initial_delivered_on_enter, init_deliv, "{status:?} initial_delivered_on_enter");
        assert_eq!(p.requires_delivery_wakeup, wakeup, "{status:?} requires_delivery_wakeup");
        assert_eq!(
            evaluate_managed_exec_is_pending(status, false).expect("pending(false)"),
            pend_false,
            "{status:?} delivered=false"
        );
        assert_eq!(
            evaluate_managed_exec_is_pending(status, true).expect("pending(true)"),
            pend_true,
            "{status:?} delivered=true"
        );
    }
}
