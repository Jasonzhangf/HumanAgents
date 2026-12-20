use ha_operators::subjects::s11_runtime_projection_plan::{
    callchain::s11_callchain_stall_and_live_stats_plan,
    chat_fold::s11_chat_journal_fold_and_dedupe_plan,
    session_rollback::s11_session_rollback_and_rerun_plan,
};
use ha_operators::subjects::s5_tool_sandbox::chip::s5_tool_sandbox_plan;
use ha_operators::subjects::s7_watchdog_repair_plan::s7_watchdog_anomaly_repair_plan;
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn blackbox_s11_s7_s5_split_preserves_public_chip_wiring() {
    assert_eq!(
        s11_callchain_stall_and_live_stats_plan().inspect().graph.id,
        "S11CallChainStallAndLiveStatsPlan"
    );
    assert_eq!(
        s11_chat_journal_fold_and_dedupe_plan().inspect().graph.id,
        "S11ChatJournalFoldAndDedupePlan"
    );
    assert_eq!(
        s11_session_rollback_and_rerun_plan().inspect().graph.id,
        "S11SessionRollbackAndRerunPlan"
    );
    assert_eq!(
        s7_watchdog_anomaly_repair_plan().inspect().graph.id,
        "S7WatchdogAnomalyRepairPlan"
    );
    assert_eq!(s5_tool_sandbox_plan().inspect().graph.id, "S5ToolSandboxPlan");
}
