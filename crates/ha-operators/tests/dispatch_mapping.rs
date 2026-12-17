use ha_operators::fsm::dispatch_policy_op::{
    evaluate_dispatch_kind_admission, lookup_admission_by_task_kind,
    SWARM_DISPATCH_ADMISSION_TABLE,
};
use ha_types::table_select::select;

#[test]
fn governance_rows_match_real_dispatch_decisions() {
    let mapping = include_str!("../../../.tables/modules/swarm-dispatch-admission.md");
    let rows: Vec<Vec<&str>> = mapping
        .lines()
        .filter(|line| line.starts_with("| SwarmDispatchAdmission |"))
        .map(|line| line.split('|').map(str::trim).collect())
        .collect();
    assert_eq!(rows.len(), SWARM_DISPATCH_ADMISSION_TABLE.len());
    for cells in &rows {
        let authority = select(&SWARM_DISPATCH_ADMISSION_TABLE, |row| {
            row.wire_name == cells[3]
        })
        .expect("each mapped wire kind must select one declared admission row");
        let decision = evaluate_dispatch_kind_admission(Some(cells[3]), None, None, None, None)
            .expect("mapped wire kind must be accepted by the public admission operator");
        assert_eq!(decision, authority);
        assert_eq!(cells[2], format!("{:?}", decision.canonical_kind));
        assert_eq!(cells[3], decision.wire_name);
        assert_eq!(
            cells[4],
            format!(
                "task_kind={:?}; default_for_task_kind={}; archive_requirement={:?}; review_policy={:?}",
                decision.task_kind,
                decision.default_for_task_kind,
                decision.archive_requirement,
                decision.review_policy
            )
        );
        assert_eq!(cells[5], "none");

        let declared_default = select(&SWARM_DISPATCH_ADMISSION_TABLE, |row| {
            row.task_kind == decision.task_kind && row.default_for_task_kind
        })
        .expect("each TaskKind must have one declared default admission row");
        assert_eq!(lookup_admission_by_task_kind(decision.task_kind), declared_default);
    }
    let defaulted = evaluate_dispatch_kind_admission(None, None, None, None, None)
        .expect("missing taskKind must default to work");
    assert_eq!(defaulted.task_kind, ha_types::TaskKind::Work);

    for input in [Some("task"), Some("unknown")] {
        assert!(evaluate_dispatch_kind_admission(input, None, None, None, None).is_err());
    }
}
