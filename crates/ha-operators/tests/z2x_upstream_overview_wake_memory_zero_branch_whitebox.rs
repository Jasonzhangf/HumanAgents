use ha_operators::fsm::memory_approval_fsm_op::MemoryApprovalOp;
use ha_operators::fsm::evaluate_memory_approval_transition;
use ha_operators::project_center_op::{
    evaluate_overview_priority_tier, is_board_interrupt_kind, DeadUpstreamAuditUiPhase,
    OverviewPriorityTier, OverviewPriorityTierFacts,
};
use ha_types::{MemoryApprovalStatus, MemoryEntry, MemoryTargetScope};

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2x_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s11_project_center/project_center_op/dead_upstream.rs",
        "src/subjects/s11_project_center/project_center_op/overview_priority.rs",
        "src/subjects/s11_project_center/project_center_op/swarm_wake.rs",
        "src/fsm/memory_approval_fsm_op.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2x_overview_priority_and_board_interrupt_behaviors_preserved() {
    assert_eq!(OverviewPriorityTier::Urgent.as_str(), "urgent");
    assert_eq!(OverviewPriorityTier::Running.as_str(), "running");
    assert_eq!(OverviewPriorityTier::Completed.as_str(), "completed");
    assert_eq!(
        evaluate_overview_priority_tier(OverviewPriorityTierFacts {
            needs_attention: false,
            dead_upstream_blocked: false,
            is_pending_review: false,
            is_failed_unclosed: false,
            is_completed: true,
        })
        .unwrap(),
        OverviewPriorityTier::Completed
    );
    assert!(is_board_interrupt_kind(" QUESTION "));
    assert!(is_board_interrupt_kind("blocker"));
    assert!(is_board_interrupt_kind("status"));
    assert!(!is_board_interrupt_kind("note"));
    assert_eq!(DeadUpstreamAuditUiPhase::Idle.as_str(), "idle");
    assert_eq!(DeadUpstreamAuditUiPhase::CleanupRunning.as_str(), "cleanup_running");
    assert_eq!(DeadUpstreamAuditUiPhase::Failed.as_str(), "failed");
}

#[test]
fn z2x_memory_approval_transition_behaviors_preserved() {
    let entry = MemoryEntry {
        id: "mem-z2x".into(),
        scope: MemoryTargetScope::ProjectMemory,
        project_id: Some("p-z2x".into()),
        task_id: None,
        checkpoint_id: None,
        title: "rule".into(),
        content: "body".into(),
        target_skill: None,
        target_file: "MEMORY.md".into(),
        status: MemoryApprovalStatus::Pending,
        approved: false,
        created_at: "2026-12-09T00:00:00Z".into(),
        review_advice: None,
        is_meta_reflection: false,
    };
    let rejected =
        evaluate_memory_approval_transition(&entry, MemoryApprovalOp::HumanApprove, false)
            .unwrap_err();
    assert!(rejected.contains("仅限人类终审"));
    assert_eq!(
        evaluate_memory_approval_transition(&entry, MemoryApprovalOp::HumanApprove, true)
            .unwrap(),
        MemoryApprovalStatus::Approved
    );
    assert_eq!(
        evaluate_memory_approval_transition(&entry, MemoryApprovalOp::ReviewAutoReject, false)
            .unwrap(),
        MemoryApprovalStatus::Removed
    );
    let deny_again = evaluate_memory_approval_transition(&entry, MemoryApprovalOp::HumanReject, true)
        .unwrap();
    assert_eq!(deny_again, MemoryApprovalStatus::Removed);
}
