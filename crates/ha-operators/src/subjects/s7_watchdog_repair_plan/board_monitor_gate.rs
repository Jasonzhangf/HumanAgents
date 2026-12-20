/// Live-state facts checked immediately before emitting a `board-monitor:` catch-up wakeup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardMonitorWakeGateFacts {
    pub live_snapshot_present: bool,
    pub active_or_queued: bool,
    pub archived_or_closed: bool,
    pub status_eligible: bool,
    pub board_file_exists: bool,
    pub has_unseen_matching: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardMonitorWakeGateDecision {
    WakeMonitor,
    Skip,
}

#[derive(Debug, Clone, Copy)]
struct BoardMonitorWakeGateRule {
    live_snapshot_present: Option<bool>,
    active_or_queued: Option<bool>,
    archived_or_closed: Option<bool>,
    status_eligible: Option<bool>,
    board_file_exists: Option<bool>,
    has_unseen_matching: Option<bool>,
    decision: BoardMonitorWakeGateDecision,
}

// @table:decisions object=BoardMonitorWakeGate module=s7_watchdog_repair_plan
// Mutually-exclusive total partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const BOARD_MONITOR_WAKE_GATE_TABLE: &[BoardMonitorWakeGateRule] = &[
    BoardMonitorWakeGateRule {
        live_snapshot_present: Some(false),
        active_or_queued: None,
        archived_or_closed: None,
        status_eligible: None,
        board_file_exists: None,
        has_unseen_matching: None,
        decision: BoardMonitorWakeGateDecision::Skip,
    },
    BoardMonitorWakeGateRule {
        live_snapshot_present: Some(true),
        active_or_queued: Some(true),
        archived_or_closed: None,
        status_eligible: None,
        board_file_exists: None,
        has_unseen_matching: None,
        decision: BoardMonitorWakeGateDecision::Skip,
    },
    BoardMonitorWakeGateRule {
        live_snapshot_present: Some(true),
        active_or_queued: Some(false),
        archived_or_closed: Some(true),
        status_eligible: None,
        board_file_exists: None,
        has_unseen_matching: None,
        decision: BoardMonitorWakeGateDecision::Skip,
    },
    BoardMonitorWakeGateRule {
        live_snapshot_present: Some(true),
        active_or_queued: Some(false),
        archived_or_closed: Some(false),
        status_eligible: Some(false),
        board_file_exists: None,
        has_unseen_matching: None,
        decision: BoardMonitorWakeGateDecision::Skip,
    },
    BoardMonitorWakeGateRule {
        live_snapshot_present: Some(true),
        active_or_queued: Some(false),
        archived_or_closed: Some(false),
        status_eligible: Some(true),
        board_file_exists: Some(false),
        has_unseen_matching: None,
        decision: BoardMonitorWakeGateDecision::Skip,
    },
    BoardMonitorWakeGateRule {
        live_snapshot_present: Some(true),
        active_or_queued: Some(false),
        archived_or_closed: Some(false),
        status_eligible: Some(true),
        board_file_exists: Some(true),
        has_unseen_matching: Some(false),
        decision: BoardMonitorWakeGateDecision::Skip,
    },
    BoardMonitorWakeGateRule {
        live_snapshot_present: Some(true),
        active_or_queued: Some(false),
        archived_or_closed: Some(false),
        status_eligible: Some(true),
        board_file_exists: Some(true),
        has_unseen_matching: Some(true),
        decision: BoardMonitorWakeGateDecision::WakeMonitor,
    },
];

/// Evaluates whether the watchdog may emit a `board-monitor:` wake from live re-read state.
pub fn evaluate_board_monitor_wake_gate(
    facts: BoardMonitorWakeGateFacts,
) -> BoardMonitorWakeGateDecision {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(BOARD_MONITOR_WAKE_GATE_TABLE, |r| {
        m(r.live_snapshot_present, facts.live_snapshot_present)
            && m(r.active_or_queued, facts.active_or_queued)
            && m(r.archived_or_closed, facts.archived_or_closed)
            && m(r.status_eligible, facts.status_eligible)
            && m(r.board_file_exists, facts.board_file_exists)
            && m(r.has_unseen_matching, facts.has_unseen_matching)
    })
    .expect("BOARD_MONITOR_WAKE_GATE_TABLE is mutually exclusive")
    .expect("BOARD_MONITOR_WAKE_GATE_TABLE is total");
    rule.decision
}
