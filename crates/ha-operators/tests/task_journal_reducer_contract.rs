//! Cross-crate contract: every task FSM transition event kind must have an explicit
//! snapshot reducer row in ha-store (otherwise a stop/steer transition is written to WAL
//! but the rebuilt snapshot silently stays Running, producing zombie tasks on restart).

#[test]
fn every_task_fsm_event_kind_has_snapshot_reducer() {
    let kinds = ha_operators::fsm::task_fsm_op::task_fsm_event_kinds();
    assert!(!kinds.is_empty(), "task FSM effect table must not be empty");
    let mut missing = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for kind in kinds {
        if !seen.insert(kind) {
            continue;
        }
        if !ha_store::has_task_journal_reducer(kind) {
            missing.push(kind);
        }
    }
    assert!(
        missing.is_empty(),
        "task FSM event kinds missing snapshot reducers: {missing:?}"
    );
}
