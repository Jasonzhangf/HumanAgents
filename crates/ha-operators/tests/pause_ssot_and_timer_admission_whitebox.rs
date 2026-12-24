//! Whitebox contract and exhaustive truth-table tests for unified pause-state
//! reconciliation tables and task-bound vs slot-scoped timer fire admission.

use ha_operators::fsm::{
    evaluate_pause_entry_disposition, evaluate_pause_scope_reconcile, evaluate_pause_transition,
    evaluate_timer_fire_admission, PauseEntryDisposition, PauseEntryFacts, PauseOp, PauseScope,
    PauseStatus, TimerFireAdmissionAction, TimerFireAdmissionFacts, PAUSE_ENTRY_DISPOSITION_TABLE,
    PAUSE_SCOPE_RECONCILE_TABLE, TIMER_FIRE_ADMISSION_TABLE,
};
use ha_operators::shared_chips::{
    s4_timer_wake_settlement_chip, S4TimerWakeRequest, S4_WAKE_POLICY_TABLE,
};
use pipeline_runtime::ontology::CompositeChip;

const PAUSE_FSM_SRC: &str = include_str!("../src/fsm/pause_fsm_op.rs");
const TASK_FSM_SRC: &str = include_str!("../src/fsm/task_fsm_op.rs");
const SHARED_CHIPS_SRC: &str = include_str!("../src/shared_chips.rs");

#[test]
fn pause_fsm_declares_scope_reconcile_and_entry_disposition_tables() {
    assert!(
        PAUSE_FSM_SRC.contains("object=PauseAndGateState module=pause-scope-reconcile"),
        "pause_fsm_op.rs must declare @table:decisions object=PauseAndGateState module=pause-scope-reconcile"
    );
    assert!(
        PAUSE_FSM_SRC.contains("pub const PAUSE_SCOPE_RECONCILE_TABLE"),
        "pause_fsm_op.rs must declare pub const PAUSE_SCOPE_RECONCILE_TABLE"
    );
    assert!(
        PAUSE_FSM_SRC.contains("pub fn evaluate_pause_scope_reconcile("),
        "pause_fsm_op.rs must expose pub fn evaluate_pause_scope_reconcile"
    );
    assert!(
        PAUSE_FSM_SRC.contains("object=PauseAndGateState module=pause-entry-disposition"),
        "pause_fsm_op.rs must declare @table:decisions object=PauseAndGateState module=pause-entry-disposition"
    );
    assert!(
        PAUSE_FSM_SRC.contains("pub const PAUSE_ENTRY_DISPOSITION_TABLE"),
        "pause_fsm_op.rs must declare pub const PAUSE_ENTRY_DISPOSITION_TABLE"
    );
    assert!(
        PAUSE_FSM_SRC.contains("pub fn evaluate_pause_entry_disposition("),
        "pause_fsm_op.rs must expose pub fn evaluate_pause_entry_disposition"
    );
    assert_eq!(PAUSE_SCOPE_RECONCILE_TABLE.len(), 6);
    assert_eq!(PAUSE_ENTRY_DISPOSITION_TABLE.len(), 6);
    assert_eq!(
        evaluate_pause_transition(PauseStatus::Active, PauseOp::Pause).expect("Active -> Paused"),
        PauseStatus::Paused
    );
}

#[test]
fn pause_scope_reconcile_and_entry_disposition_truth_tables_exhaustive() {
    // 6 combinations of (PauseScope, PauseOp)
    let gp = evaluate_pause_scope_reconcile(PauseScope::Global, PauseOp::Pause).expect("G/P");
    assert_eq!(gp.set_global_paused, Some(true));
    assert!(!gp.clear_global_frozen_all);

    let gr = evaluate_pause_scope_reconcile(PauseScope::Global, PauseOp::Resume).expect("G/R");
    assert_eq!(gr.set_global_paused, Some(false));
    assert!(gr.clear_global_frozen_all);
    assert!(gr.clear_all_projects);
    assert!(gr.clear_all_agents);

    let pp = evaluate_pause_scope_reconcile(PauseScope::Project, PauseOp::Pause).expect("P/P");
    assert_eq!(pp.set_global_paused, None);
    assert!(!pp.prune_global_frozen_for_scope);

    let pr = evaluate_pause_scope_reconcile(PauseScope::Project, PauseOp::Resume).expect("P/R");
    assert_eq!(pr.set_global_paused, None);
    assert!(pr.prune_global_frozen_for_scope);
    assert!(pr.clear_scoped_project);
    assert!(pr.clear_scoped_project_agents);
    assert!(!pr.clear_scoped_agent);

    let ap = evaluate_pause_scope_reconcile(PauseScope::Agent, PauseOp::Pause).expect("A/P");
    assert_eq!(ap.set_global_paused, None);
    assert!(!ap.prune_global_frozen_for_scope);

    let ar = evaluate_pause_scope_reconcile(PauseScope::Agent, PauseOp::Resume).expect("A/R");
    assert_eq!(ar.set_global_paused, None);
    assert!(ar.prune_global_frozen_for_scope);
    assert!(ar.clear_scoped_agent);
    assert!(!ar.clear_scoped_project);

    // Exhaustive 32 combinations of PauseEntryFacts
    for mask in 0u8..32 {
        let facts = PauseEntryFacts {
            task_exists: (mask & 1) != 0,
            archived_or_closed: (mask & 2) != 0,
            is_terminal_non_stopped: (mask & 4) != 0,
            status_is_waiting: (mask & 8) != 0,
            has_unread_input: (mask & 16) != 0,
        };
        let expected = if !facts.task_exists || facts.archived_or_closed || facts.is_terminal_non_stopped {
            PauseEntryDisposition::PruneStale
        } else if !facts.status_is_waiting {
            PauseEntryDisposition::EnqueueResume
        } else if facts.has_unread_input {
            PauseEntryDisposition::WakeWaitingUnread
        } else {
            PauseEntryDisposition::KeepWaitingCleared
        };
        assert_eq!(
            evaluate_pause_entry_disposition(facts).expect("unique rule"),
            expected,
            "facts={facts:?}"
        );
    }
}

#[test]
fn timer_fire_admission_distinguishes_task_bound_from_slot_scoped_timers() {
    assert!(
        TASK_FSM_SRC.contains("pub is_task_bound: bool"),
        "TimerFireAdmissionFacts must declare pub is_task_bound: bool"
    );
    assert!(
        TASK_FSM_SRC.contains("pub target_task_active: bool"),
        "TimerFireAdmissionFacts must declare pub target_task_active: bool"
    );
    assert!(
        SHARED_CHIPS_SRC.contains("pub is_task_bound: bool"),
        "S4TimerWakeRequest must declare pub is_task_bound: bool"
    );
    assert!(
        SHARED_CHIPS_SRC.contains("pub target_task_active: bool"),
        "S4TimerWakeRequest must declare pub target_task_active: bool"
    );
    assert_eq!(TIMER_FIRE_ADMISSION_TABLE.len(), 8);

    // Exhaustive 128 combinations of TimerFireAdmissionFacts (both raw evaluator and chip)
    let chip = s4_timer_wake_settlement_chip();
    for mask in 0u8..128 {
        let timer_present = (mask & 1) != 0;
        let target_inactive_or_delivered = (mask & 2) != 0;
        let is_task_bound = (mask & 4) != 0;
        let agent_paused = (mask & 8) != 0;
        let target_task_active = (mask & 16) != 0;
        let agent_busy = (mask & 32) != 0;
        let idle_debounce_satisfied = (mask & 64) != 0;

        let expected = if !timer_present || target_inactive_or_delivered {
            TimerFireAdmissionAction::DropInactive
        } else if agent_paused {
            TimerFireAdmissionAction::DeferBusyOrJitter
        } else if is_task_bound {
            if target_task_active {
                TimerFireAdmissionAction::DeferBusyOrJitter
            } else {
                TimerFireAdmissionAction::FireNow
            }
        } else if agent_busy || !idle_debounce_satisfied {
            TimerFireAdmissionAction::DeferBusyOrJitter
        } else {
            TimerFireAdmissionAction::FireNow
        };

        let raw = evaluate_timer_fire_admission(TimerFireAdmissionFacts {
            timer_present,
            target_inactive_or_delivered,
            is_task_bound,
            agent_paused,
            target_task_active,
            agent_busy,
            idle_debounce_satisfied,
        })
        .expect("unique timer admission rule");
        assert_eq!(raw, expected, "raw mask={mask:07b}");

        let via_chip = chip
            .run(
                &S4_WAKE_POLICY_TABLE,
                S4TimerWakeRequest {
                    timer_present,
                    target_inactive_or_delivered,
                    is_task_bound,
                    agent_paused,
                    target_task_active,
                    agent_busy,
                    idle_debounce_satisfied,
                },
            )
            .expect("chip timer admission");
        assert_eq!(via_chip, expected, "chip mask={mask:07b}");
    }
}
