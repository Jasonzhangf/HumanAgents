use ha_operators::subjects::s11_project_center::s11_project_board;
use ha_operators::subjects::s1_governance::{s1_policy_governance, s1_workspace_create};
use ha_operators::subjects::s5_turn_verification::resolve_board_batch_since_cursor;
use pipeline_runtime::ontology::CompositeChip;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2s_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s5_turn_verification/board_delivery.rs",
        "src/subjects/s1_governance.rs",
        "src/subjects/s7_watchdog_repair_plan/child_waves.rs",
        "src/subjects/s11_project_center/board.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2s_chip_topologies_preserved() {
    assert_eq!(
        s1_policy_governance().inspect().graph.id,
        "S1PolicyGovernance"
    );
    assert_eq!(
        s1_workspace_create().inspect().graph.id,
        "S1WorkspaceCreate"
    );
    assert_eq!(
        s11_project_board().inspect().graph.id,
        "S11ProjectBoard"
    );
}

#[test]
fn z2s_board_batch_cursor_behavior_preserved() {
    assert_eq!(resolve_board_batch_since_cursor(&[], 5), 0);
    assert_eq!(resolve_board_batch_since_cursor(&[3], 5), 3);
    assert_eq!(resolve_board_batch_since_cursor(&[7], 5), 0);
    assert_eq!(resolve_board_batch_since_cursor(&[7, 2, 1], 5), 2);
}
