use ha_operators::shared_chips::{
    shared_task_card_projection_chip, SharedChipPolicyTable, SharedTaskCardProjectionRequest,
};
use ha_types::{ReviewReceipt, SubagentRole, TaskSnapshot, TaskStatus};
use pipeline_runtime::ontology::CompositeChip;

fn sample_task(task_id: &str, status: TaskStatus, subagent_role: Option<SubagentRole>) -> TaskSnapshot {
    let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": task_id,
        "title": "  [worker] Fix login bug  ",
        "directive": "fix login",
        "ownerEpoch": 1,
        "status": "queued",
        "turnCount": 0,
        "createdAt": "2026-12-19T00:00:00Z",
        "updatedAt": "2026-12-19T00:00:00Z",
    }))
    .expect("valid sample TaskSnapshot");
    snap.agent_key = Some("proj-a:implicit".into());
    snap.project_id = Some("proj-a".into());
    snap.status = status;
    snap.subagent_role = subagent_role;
    snap.delivery_version = 2;
    snap
}

#[test]
fn whitebox_shared_task_card_projection_chip_composes_lifecycle_role_and_review() {
    let policy = SharedChipPolicyTable;

    let rev_task = sample_task("t-rev", TaskStatus::Running, Some(SubagentRole::Reviewer));
    let rev_card = shared_task_card_projection_chip()
        .run(&policy, SharedTaskCardProjectionRequest { snapshot: &rev_task })
        .expect("reviewer card");
    assert_eq!(rev_card.task_id, "t-rev");
    assert_eq!(rev_card.role_label, "Reviewer");
    assert!(rev_card.lifecycle.is_live);
    assert!(!rev_card.lifecycle.is_terminal);
    assert!(!rev_card.is_control_plane);
    assert!(!rev_card.has_valid_approved_review);

    let mut eng_task = sample_task("t-eng", TaskStatus::ReadyForReview, Some(SubagentRole::Worker));
    eng_task.review_receipts.push(ReviewReceipt {
        receipt_id: "r-1".into(),
        review_ticket_id: None,
        reviewer_task_id: "t-rev".into(),
        reviewed_task_id: Some("t-eng".into()),
        reviewed_delivery_version: Some(2),
        reviewer_agent_key: "proj-a:implicit".into(),
        reviewer_provider: None,
        reviewer_model: None,
        verdict: "approved".into(),
        summary: "LGTM".into(),
        report_path: Some("reports/r-1.md".into()),
        issued_at: "2026-12-19T00:00:00Z".into(),
    });
    let eng_card = shared_task_card_projection_chip()
        .run(&policy, SharedTaskCardProjectionRequest { snapshot: &eng_task })
        .expect("eng card");
    assert_eq!(eng_card.role_label, "Worker");
    assert!(eng_card.is_awaiting_review);
    assert!(eng_card.has_valid_approved_review);
}
