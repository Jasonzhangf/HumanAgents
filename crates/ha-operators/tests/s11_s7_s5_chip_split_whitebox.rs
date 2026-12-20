use ha_operators::subjects::s5_tool_sandbox::{
    chip::s5_tool_sandbox_plan,
    policy::{evaluate_shell_refusal_precedence, ShellGuardDecision, ShellRefusalPrecedenceFacts},
};
use ha_operators::subjects::s11_runtime_projection_plan::{
    callchain::s11_callchain_stall_and_live_stats_plan,
    chat_fold::s11_chat_journal_fold_and_dedupe_plan,
    policy::{CallChainProjectionPolicyTable, DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE},
    session_rollback::s11_session_rollback_and_rerun_plan,
};
use ha_operators::subjects::s7_watchdog_repair_plan::{
    board_monitor_gate::{
        evaluate_board_monitor_wake_gate, BoardMonitorWakeGateDecision, BoardMonitorWakeGateFacts,
    },
    s7_watchdog_anomaly_repair_plan,
};
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn whitebox_s11_s7_s5_chip_files_are_split_into_owned_submodules() {
    assert_eq!(
        DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE.step_label_max_chars,
        120
    );
    let _policy: CallChainProjectionPolicyTable = DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE;
    for (id, insp) in [
        (
            "S11CallChainStallAndLiveStatsPlan",
            s11_callchain_stall_and_live_stats_plan().inspect(),
        ),
        (
            "S11ChatJournalFoldAndDedupePlan",
            s11_chat_journal_fold_and_dedupe_plan().inspect(),
        ),
        (
            "S11SessionRollbackAndRerunPlan",
            s11_session_rollback_and_rerun_plan().inspect(),
        ),
        (
            "S7WatchdogAnomalyRepairPlan",
            s7_watchdog_anomaly_repair_plan().inspect(),
        ),
        ("S5ToolSandboxPlan", s5_tool_sandbox_plan().inspect()),
    ] {
        assert_eq!(insp.graph.id, id);
        pipeline_runtime::graph_topology(&insp.graph).unwrap();
    }
    let decision = evaluate_board_monitor_wake_gate(BoardMonitorWakeGateFacts {
        live_snapshot_present: true,
        active_or_queued: false,
        archived_or_closed: false,
        status_eligible: true,
        board_file_exists: true,
        has_unseen_matching: true,
    });
    assert_eq!(decision, BoardMonitorWakeGateDecision::WakeMonitor);
    let refusal = evaluate_shell_refusal_precedence(ShellRefusalPrecedenceFacts {
        is_readonly_mode: false,
        readonly_plan_admitted: false,
        has_capability_rejection: false,
        has_safety_guard_hit: false,
        has_path_rejection: false,
    });
    assert_eq!(refusal.unwrap(), ShellGuardDecision::AllowBashExecution);
}
