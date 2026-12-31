const SOURCE: &str = include_str!("../src/task_journal_status.rs");

#[test]
fn journal_status_table_covers_closed_stopped_and_steered_statuses() {
    for needle in [
        "ClosedSucceeded",
        "ClosedFailed",
        "ClosedStopped",
        "Steered",
        "stage_not: Some(TaskStage::Closed)",
        "TASK_JOURNAL_CLOSED_OUTCOME_WIRE_TABLE",
        "// @table:protocols id=ha_types.task_journal_closed_outcome_wire",
        "closed_task_journal_trigger",
    ] {
        assert!(
            SOURCE.contains(needle),
            "shared Task journal status table must mediate {needle}"
        );
    }
}
