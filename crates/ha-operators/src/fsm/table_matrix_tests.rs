//! Exhaustive Whitebox Table-Driven FSM Matrix Verification Suite.
//!
//! Verifies the full Cartesian product `States × Ops` for every core table-driven FSM:
//! - Static table integrity (zero duplicate `(from, op)` keys, all states/ops registered)
//! - Exact agreement between `const *_TRANSITIONS` and `enabled_*_operations` on every cell
//! - Non-empty refusal reason on every denied cell
//! - Explicit Fail-Closed recovery contract for every `Unknown` state + serde deserialization of unknown wire strings.

use super::bug_fsm_op::{enabled_bug_operations, BugOp, ALL_BUG_OPS, BUG_TRANSITIONS};
use super::circuit_fsm_op::{
    check_circuit_op_enabled_with_rules, enabled_circuit_operations,
    validate_circuit_transition_table, ALL_CIRCUIT_OPS, CIRCUIT_TRANSITIONS,
};
use super::error_fsm_op::{
    enabled_error_operations, ErrorHandlingState, ErrorOp, ALL_ERROR_OPS, ERROR_TRANSITIONS,
};
use super::inbox_fsm_op::{enabled_inbox_operations, ALL_INBOX_OPS, INBOX_TRANSITIONS};
use super::patrol_fsm_op::{
    enabled_patrol_operations, PatrolStateView, PatrolStatus, ALL_PATROL_OPS, PATROL_TRANSITIONS,
};
use super::pause_fsm_op::{
    enabled_pause_operations, PauseStatus, ALL_PAUSE_OPS, PAUSE_TRANSITIONS,
};
use super::plan_step_fsm_op::{
    enabled_plan_step_operations, ALL_PLAN_STEP_OPS, PLAN_STEP_TRANSITIONS,
};
use super::table_engine::{verify_fsm_table_matrix, verify_unknown_state_fail_closed};
use super::ticket_fsm_op::{
    enabled_ticket_operations, TicketOp, ALL_TICKET_OPS, TICKET_TRANSITIONS,
};
use super::ticket_holder_watchdog_op::{
    enabled_ticket_holder_watchdog_ops, TicketHolderWatchdogOp, TicketHolderWatchdogState,
    ALL_WATCHDOG_OPS, WATCHDOG_TRANSITIONS,
};
use super::turn_fsm_op::{
    enabled_turn_operations, TurnLoopState, TurnOp, ALL_TURN_OPS, TURN_TRANSITIONS,
};
use crate::provider_health_op::CircuitState;
use ha_types::{
    BugKind, BugRecord, BugStatus, InboxItemStatus, PlanStepStatus, TicketRecord, TicketStatus,
};

fn stub_bug(status: BugStatus) -> BugRecord {
    BugRecord {
        bug_id: "BUG-matrix-1".into(),
        project_id: "p1".into(),
        kind: BugKind::Bug,
        title: "matrix".into(),
        description: "desc".into(),
        status,
        severity: Some("p1".into()),
        source: "test".into(),
        reopen_count: 0,
        reopened_at: None,
        discarded: false,
        tags: vec![],
        evidence: vec![],
        linked_ticket_ids: vec![],
        resolution: None,
        created_by: "tester".into(),
        created_at: "2026-12-09T00:00:00Z".into(),
        updated_at: "2026-12-09T00:00:00Z".into(),
    }
}

fn stub_ticket(status: TicketStatus) -> TicketRecord {
    TicketRecord {
        ticket_id: "tkt-matrix-1".into(),
        parent_ticket_id: None,
        project_id: "p1".into(),
        kind: "fast".into(),
        title: "matrix".into(),
        description: "desc".into(),
        status,
        assignee_agent_key: "p1:implicit".into(),
        from_agent_key: "p1:explicit".into(),
        from_project_id: Some("p1".into()),
        from_task_id: None,
        linked_task_id: None,
        bug_ids: vec![],
        review_receipts: vec![],
        remote_origin: None,
        summary: None,
        resolution: None,
        remote_delivery_outcome: None,
        remote_report_idempotency_key: None,
        remote_report_summary: None,
        remote_delivery_proof: None,
        created_at: "2026-12-09T00:00:00Z".into(),
        updated_at: "2026-12-09T00:00:00Z".into(),
    }
}

#[test]
fn whitebox_exhaustive_fsm_table_matrix_all_core_domains() {
    verify_fsm_table_matrix(
        "BugFSM",
        &[
            BugStatus::Open,
            BugStatus::InProgress,
            BugStatus::Reopened,
            BugStatus::Resolved,
            BugStatus::Closed,
            BugStatus::Unknown,
        ],
        ALL_BUG_OPS,
        BUG_TRANSITIONS,
        |s| enabled_bug_operations(&stub_bug(s)),
    );

    verify_fsm_table_matrix(
        "TicketFSM",
        &[
            TicketStatus::Open,
            TicketStatus::Triaged,
            TicketStatus::InProgress,
            TicketStatus::Resolved,
            TicketStatus::Rejected,
            TicketStatus::Unknown,
        ],
        ALL_TICKET_OPS,
        TICKET_TRANSITIONS,
        |s| enabled_ticket_operations(&stub_ticket(s), false, true),
    );

    verify_fsm_table_matrix(
        "PauseFSM",
        &[PauseStatus::Active, PauseStatus::Paused],
        ALL_PAUSE_OPS,
        PAUSE_TRANSITIONS,
        enabled_pause_operations,
    );

    verify_fsm_table_matrix(
        "InboxFSM",
        &[
            InboxItemStatus::Queued,
            InboxItemStatus::Claimed,
            InboxItemStatus::Done,
            InboxItemStatus::Dismissed,
        ],
        ALL_INBOX_OPS,
        INBOX_TRANSITIONS,
        enabled_inbox_operations,
    );

    verify_fsm_table_matrix(
        "PatrolFSM",
        &[PatrolStatus::Disabled, PatrolStatus::Enabled],
        ALL_PATROL_OPS,
        PATROL_TRANSITIONS,
        |s| {
            enabled_patrol_operations(
                &PatrolStateView {
                    enabled: s == PatrolStatus::Enabled,
                    silenced_until_epoch: None,
                },
                0,
            )
        },
    );

    verify_fsm_table_matrix(
        "PlanStepFSM",
        &[
            PlanStepStatus::Pending,
            PlanStepStatus::InProgress,
            PlanStepStatus::Done,
            PlanStepStatus::Edited,
            PlanStepStatus::Removed,
            PlanStepStatus::Failed,
            PlanStepStatus::Skipped,
        ],
        ALL_PLAN_STEP_OPS,
        PLAN_STEP_TRANSITIONS,
        |s| enabled_plan_step_operations(&s),
    );

    let circuit_states = [
        CircuitState::Unknown,
        CircuitState::Healthy,
        CircuitState::Degraded,
        CircuitState::Open,
        CircuitState::HalfOpen,
    ];
    validate_circuit_transition_table(&circuit_states, ALL_CIRCUIT_OPS, CIRCUIT_TRANSITIONS)
        .unwrap_or_else(|error| panic!("[CircuitFSM] table integrity failed: {error}"));
    for &state in &circuit_states {
        let ops = enabled_circuit_operations(state);
        assert_eq!(ops.len(), ALL_CIRCUIT_OPS.len());
        for &op in ALL_CIRCUIT_OPS {
            let expected = check_circuit_op_enabled_with_rules(CIRCUIT_TRANSITIONS, state, op)
                .expect("validated CircuitFSM table must not be ambiguous");
            let entry = ops
                .iter()
                .find(|enabled| enabled.op == op)
                .unwrap_or_else(|| panic!("[CircuitFSM] state {state:?} missing op {op:?}"));
            assert_eq!(entry.enabled, expected, "[CircuitFSM] cell ({state:?}, {op:?})");
            if !expected {
                assert!(
                    !entry.reason.as_deref().unwrap_or("").trim().is_empty(),
                    "[CircuitFSM] denied cell ({state:?}, {op:?}) must have a reason"
                );
            }
        }
    }

    verify_fsm_table_matrix(
        "TurnFSM",
        &[
            TurnLoopState::Preparing,
            TurnLoopState::CallingModel,
            TurnLoopState::ExecutingTools,
            TurnLoopState::RecoveringEmptyResponse,
            TurnLoopState::NudgingExitContract,
            TurnLoopState::FailingOver,
            TurnLoopState::Finalizing,
            TurnLoopState::Done,
            TurnLoopState::Failed,
            TurnLoopState::Aborted,
            TurnLoopState::Unknown,
        ],
        ALL_TURN_OPS,
        TURN_TRANSITIONS,
        enabled_turn_operations,
    );

    verify_fsm_table_matrix(
        "ErrorFSM",
        &[
            ErrorHandlingState::Idle,
            ErrorHandlingState::Retrying,
            ErrorHandlingState::FailingOver,
            ErrorHandlingState::ToolBreakerTripped,
            ErrorHandlingState::Escalating,
            ErrorHandlingState::DeferredClosed,
            ErrorHandlingState::TerminalFailed,
            ErrorHandlingState::Aborted,
            ErrorHandlingState::Unknown,
        ],
        ALL_ERROR_OPS,
        ERROR_TRANSITIONS,
        enabled_error_operations,
    );

    verify_fsm_table_matrix(
        "TicketHolderWatchdogFSM",
        &[
            TicketHolderWatchdogState::HolderBusy,
            TicketHolderWatchdogState::HolderPaused,
            TicketHolderWatchdogState::WithinGraceWindow,
            TicketHolderWatchdogState::StaleExpired,
            TicketHolderWatchdogState::ProviderErrorBlocked,
            TicketHolderWatchdogState::ProviderErrorReported,
            TicketHolderWatchdogState::IdleUnattended,
            TicketHolderWatchdogState::WakeCooldownActive,
            TicketHolderWatchdogState::WakeBudgetExhausted,
            TicketHolderWatchdogState::Unknown,
        ],
        ALL_WATCHDOG_OPS,
        WATCHDOG_TRANSITIONS,
        enabled_ticket_holder_watchdog_ops,
    );
}

#[test]
fn whitebox_unknown_state_deserialization_and_fail_closed_recovery_matrix() {
    let unknown_tkt_status: TicketStatus =
        serde_json::from_str("\"corrupted_future_v99\"").expect("unknown ticket status must deserialize");
    assert_eq!(unknown_tkt_status, TicketStatus::Unknown);

    let unknown_bug_status: BugStatus =
        serde_json::from_str("\"corrupted_future_v99\"").expect("unknown bug status must deserialize");
    assert_eq!(unknown_bug_status, BugStatus::Unknown);

    verify_unknown_state_fail_closed(
        "BugFSM",
        BugStatus::Unknown,
        &[BugOp::Close, BugOp::Reopen, BugOp::Audit],
        ALL_BUG_OPS,
        |s| enabled_bug_operations(&stub_bug(s)),
    );
    verify_unknown_state_fail_closed(
        "TicketFSM",
        TicketStatus::Unknown,
        &[TicketOp::Reject],
        ALL_TICKET_OPS,
        |s| enabled_ticket_operations(&stub_ticket(s), false, true),
    );
    verify_unknown_state_fail_closed(
        "TurnFSM",
        TurnLoopState::Unknown,
        &[TurnOp::Finalize],
        ALL_TURN_OPS,
        enabled_turn_operations,
    );
    verify_unknown_state_fail_closed(
        "ErrorFSM",
        ErrorHandlingState::Unknown,
        &[ErrorOp::FailTerminal],
        ALL_ERROR_OPS,
        enabled_error_operations,
    );
    verify_unknown_state_fail_closed(
        "TicketHolderWatchdogFSM",
        TicketHolderWatchdogState::Unknown,
        &[TicketHolderWatchdogOp::ReportUnknownState],
        ALL_WATCHDOG_OPS,
        enabled_ticket_holder_watchdog_ops,
    );
}
