use ha_operators::fsm::{
    evaluate_inbox_transition, evaluate_pause_transition, InboxOp, PauseOp, PauseStatus,
};
use ha_operators::project_center_op::{
    evaluate_graph_critical_node_weight, evaluate_project_center_board_column,
    resolve_graph_semantic_role, GraphSemanticRoleKind, MemberBusinessStatus,
    ProjectCenterBoardColumn, ProjectCenterBoardColumnFacts,
};
use ha_types::{InboxItemStatus, TaskStatus};

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2w_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/fsm/inbox_fsm_op.rs",
        "src/fsm/pause_fsm_op.rs",
        "src/subjects/s11_project_center/project_center_op/board_column.rs",
        "src/subjects/s11_project_center/project_center_op/graph_visual.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2w_inbox_and_pause_transition_behaviors_preserved() {
    assert_eq!(
        evaluate_inbox_transition(InboxItemStatus::Queued, InboxOp::Claim).unwrap(),
        InboxItemStatus::Claimed
    );
    let claim_err = evaluate_inbox_transition(InboxItemStatus::Claimed, InboxOp::Claim)
        .unwrap_err();
    assert!(claim_err.contains("仅排队中"));
    let done_err = evaluate_inbox_transition(InboxItemStatus::Done, InboxOp::Complete)
        .unwrap_err();
    assert!(done_err.contains("条目已结束"));
    let release_err = evaluate_inbox_transition(InboxItemStatus::Queued, InboxOp::Release)
        .unwrap_err();
    assert!(release_err.contains("仅已认领"));

    assert_eq!(
        evaluate_pause_transition(PauseStatus::Active, PauseOp::Pause).unwrap(),
        PauseStatus::Paused
    );
    let resume_err = evaluate_pause_transition(PauseStatus::Active, PauseOp::Resume)
        .unwrap_err();
    assert!(resume_err.contains("当前未处于暂停态"));
    let pause_err = evaluate_pause_transition(PauseStatus::Paused, PauseOp::Pause)
        .unwrap_err();
    assert!(pause_err.contains("当前已处于暂停态"));
}

#[test]
fn z2w_board_column_and_graph_visual_behaviors_preserved() {
    assert_eq!(ProjectCenterBoardColumn::Pending.as_str(), "pending");
    assert_eq!(ProjectCenterBoardColumn::InProgress.as_str(), "in_progress");
    assert_eq!(
        ProjectCenterBoardColumn::PendingReview.as_str(),
        "pending_review"
    );
    assert_eq!(ProjectCenterBoardColumn::Done.as_str(), "done");

    let running = evaluate_project_center_board_column(ProjectCenterBoardColumnFacts {
        is_closed: false,
        status: TaskStatus::Running,
        awaits_review: false,
    })
    .unwrap();
    assert_eq!(running, ProjectCenterBoardColumn::InProgress);
    let closed = evaluate_project_center_board_column(ProjectCenterBoardColumnFacts {
        is_closed: true,
        status: TaskStatus::Running,
        awaits_review: false,
    })
    .unwrap();
    assert_eq!(closed, ProjectCenterBoardColumn::Done);

    assert_eq!(
        GraphSemanticRoleKind::from_role_str("  CEO "),
        GraphSemanticRoleKind::Ceo
    );
    assert_eq!(
        GraphSemanticRoleKind::from_role_str("unknown-role"),
        GraphSemanticRoleKind::Task
    );
    assert_eq!(resolve_graph_semantic_role("explicit").unwrap(), "目标负责");
    assert_eq!(
        evaluate_graph_critical_node_weight(false, MemberBusinessStatus::Completed).unwrap(),
        1
    );
    assert_eq!(
        evaluate_graph_critical_node_weight(true, MemberBusinessStatus::Executing).unwrap(),
        100
    );
}
