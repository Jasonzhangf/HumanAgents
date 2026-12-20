use ha_operators::shared_chips::shared_task_card_summary;
use ha_types::{ReviewReceipt, TaskSnapshot};

#[test]
fn blackbox_task_card_recognizes_canonical_ok_review_receipt() {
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
    snap.delivery_version = 2;
    snap.review_receipts.push(ReviewReceipt {
        receipt_id: "rcpt-1".into(),
        review_ticket_id: None,
        reviewer_task_id: "task-rev".into(),
        reviewed_task_id: Some("task-eng".into()),
        reviewed_delivery_version: Some(2),
        reviewer_agent_key: "proj-a:implicit".into(),
        reviewer_provider: None,
        reviewer_model: None,
        verdict: "ok".into(),
        summary: "LGTM".into(),
        report_path: Some("reports/review.md".into()),
        issued_at: "2026-12-20T00:00:00Z".into(),
    });

    let card = shared_task_card_summary(&snap);
    assert!(card.has_valid_approved_review);
    assert!(card.is_awaiting_review);
}