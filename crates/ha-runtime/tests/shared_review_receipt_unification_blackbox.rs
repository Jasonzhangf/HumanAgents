use ha_operators::shared_chips::shared_task_card_summary;
use ha_types::{ReviewReceipt, TaskSnapshot, TaskStatus};

#[test]
fn blackbox_task_card_does_not_accept_ok_receipt_without_delivery_version() {
    let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": "task-eng",
        "title": "engineering task",
        "directive": "test",
        "status": "ready_for_review",
        "ownerEpoch": 1,
        "turnCount": 0,
        "createdAt": "2026-12-20T00:00:00Z",
        "updatedAt": "2026-12-20T00:00:00Z",
    }))
    .expect("task snapshot");
    snap.status = TaskStatus::ReadyForReview;
    snap.delivery_version = 0;
    snap.review_receipts.push(ReviewReceipt {
        receipt_id: "r-1".into(),
        review_ticket_id: None,
        reviewer_task_id: "task-rev".into(),
        reviewed_task_id: Some("task-eng".into()),
        reviewed_delivery_version: None,
        reviewer_agent_key: "proj-a:implicit".into(),
        reviewer_provider: None,
        reviewer_model: None,
        verdict: "ok".into(),
        summary: "LGTM".into(),
        report_path: Some("reports/r-1.md".into()),
        issued_at: "2026-12-20T00:00:00Z".into(),
    });
    assert!(!shared_task_card_summary(&snap).has_valid_approved_review);
}
