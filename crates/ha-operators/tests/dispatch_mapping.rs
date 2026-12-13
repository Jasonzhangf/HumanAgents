use ha_operators::fsm::dispatch_policy_op::{
    evaluate_dispatch_kind_admission, SWARM_DISPATCH_ADMISSION_TABLE,
};

#[test]
fn governance_rows_match_real_dispatch_decisions() {
    let mapping = include_str!("../../../.tables/modules/swarm-dispatch-admission.md");
    let rows: Vec<Vec<&str>> = mapping
        .lines()
        .filter(|line| line.starts_with("| SwarmDispatchAdmission |"))
        .map(|line| line.split('|').map(str::trim).collect())
        .collect();
    assert_eq!(rows.len(), SWARM_DISPATCH_ADMISSION_TABLE.len());
    for (cells, authority) in rows.iter().zip(SWARM_DISPATCH_ADMISSION_TABLE) {
        let decision = evaluate_dispatch_kind_admission(Some(cells[3]), None, None, None, None)
            .expect("mapped wire kind must be accepted by the public admission operator");
        assert_eq!(decision, authority);
        assert_eq!(cells[2], format!("{:?}", decision.canonical_kind));
        assert_eq!(cells[3], decision.wire_name);
        assert_eq!(
            cells[4],
            format!(
                "task_kind={:?}; archive_requirement={:?}; review_policy={:?}",
                decision.task_kind, decision.archive_requirement, decision.review_policy
            )
        );
        assert_eq!(cells[5], "none");
    }
    for input in [None, Some("task"), Some("unknown")] {
        assert!(evaluate_dispatch_kind_admission(input, None, None, None, None).is_err());
    }
}
