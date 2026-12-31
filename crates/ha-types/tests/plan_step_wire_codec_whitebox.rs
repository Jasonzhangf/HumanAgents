use ha_types::PlanStepStatus;

#[test]
fn plan_step_wire_tables_roundtrip_all_variants_and_reject_unknown() {
    for status in [
        PlanStepStatus::Pending,
        PlanStepStatus::InProgress,
        PlanStepStatus::Done,
        PlanStepStatus::Edited,
        PlanStepStatus::Removed,
        PlanStepStatus::Failed,
        PlanStepStatus::Skipped,
    ] {
        let wire = serde_json::to_value(status).expect("serialize PlanStepStatus");
        let raw = wire.as_str().expect("PlanStepStatus wire string");
        assert_eq!(PlanStepStatus::parse_loose(raw), Some(status));
        assert_eq!(PlanStepStatus::parse_loose(status.wire_label()), Some(status));
    }
    assert_eq!(PlanStepStatus::parse_loose("inprogress"), Some(PlanStepStatus::InProgress));
    assert_eq!(PlanStepStatus::parse_loose("completed"), Some(PlanStepStatus::Done));
    assert_eq!(PlanStepStatus::parse_loose("teleporting"), None);
    assert_eq!(PlanStepStatus::InProgress.wire_label(), "in_progress");
    assert_eq!(PlanStepStatus::Done.wire_label(), "done");
}
