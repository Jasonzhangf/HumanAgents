//! F-09 whitebox: consumer-less decision tables in frozen subject modules are removed.

const STREAM_FOLD_OP: &str =
    include_str!("../src/subjects/s5_turn_settlement/stream_fold_op.rs");
const SETTLEMENT: &str =
    include_str!("../src/subjects/s4_execution/dag_sched_op/settlement.rs");

#[test]
fn orphan_delegated_turn_return_tables_are_removed() {
    assert!(!STREAM_FOLD_OP.contains("pub const DELEGATED_TURN_RETURN_RECOVERY_TABLE"));
    assert!(!STREAM_FOLD_OP.contains("pub const DELEGATED_CONTRACT_ERROR_MARKER_TABLE"));
    assert!(!STREAM_FOLD_OP.contains("pub const DELEGATED_REPAIR_PROMPT_TABLE"));
    assert!(STREAM_FOLD_OP.contains("pub const AGY_PERMISSION_FLAG_TABLE"));
}

#[test]
fn orphan_dead_node_and_orphan_terminal_tables_are_removed() {
    assert!(!SETTLEMENT.contains("pub const DEAD_NODE_DISPOSITION_TABLE"));
    assert!(!SETTLEMENT.contains("pub const ORPHAN_TERMINAL_CLEANUP_TABLE"));
    assert!(SETTLEMENT.contains("pub const SWARM_STOP_ADMISSION_TABLE"));
}
