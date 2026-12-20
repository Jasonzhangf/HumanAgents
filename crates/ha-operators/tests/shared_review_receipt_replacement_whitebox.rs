use ha_operators::shared_chips::shared_evaluate_review_receipt;
use ha_types::ReviewReceipt;

fn receipt(reviewed_task_id: Option<&str>, verdict: &str) -> ReviewReceipt {
    ReviewReceipt {
        receipt_id: "rcpt-1".into(),
        review_ticket_id: None,
        reviewer_task_id: "task-rev".into(),
        reviewed_task_id: reviewed_task_id.map(ToString::to_string),
        reviewed_delivery_version: Some(2),
        reviewer_agent_key: "proj-a:implicit".into(),
        reviewer_provider: None,
        reviewer_model: None,
        verdict: verdict.into(),
        summary: "ok".into(),
        report_path: Some("reports/review.md".into()),
        issued_at: "2026-12-20T00:00:00Z".into(),
    }
}

/// The canonical system verdict token is `ok` (`resolve_review_verdict` / reviewer contract).
#[test]
fn whitebox_shared_review_receipt_accepts_canonical_ok_verdict() {
    let out = shared_evaluate_review_receipt(&receipt(Some("task-eng"), "ok"), "task-eng", 2);
    assert!(out.is_approved_verdict);
    assert!(out.is_valid_approval);
}

/// A receipt without a matching `reviewed_task_id` is not bound to the target task.
#[test]
fn whitebox_shared_review_receipt_requires_explicit_target_binding() {
    let out = shared_evaluate_review_receipt(&receipt(None, "ok"), "task-eng", 2);
    assert!(!out.is_valid_approval);
}