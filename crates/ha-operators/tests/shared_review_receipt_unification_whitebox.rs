use ha_operators::shared_chips::{
    shared_evaluate_review_receipt_with_policy, SharedReviewVersionPolicy,
};
use ha_types::ReviewReceipt;

fn receipt(reviewed_task_id: Option<&str>, verdict: &str, version: Option<u64>) -> ReviewReceipt {
    ReviewReceipt {
        receipt_id: "rcpt-1".into(),
        review_ticket_id: None,
        reviewer_task_id: "task-rev".into(),
        reviewed_task_id: reviewed_task_id.map(ToString::to_string),
        reviewed_delivery_version: version,
        reviewer_agent_key: "proj-a:implicit".into(),
        reviewer_provider: None,
        reviewer_model: None,
        verdict: verdict.into(),
        summary: "ok".into(),
        report_path: Some("reports/review.md".into()),
        issued_at: "2026-12-20T00:00:00Z".into(),
    }
}

#[test]
fn whitebox_strict_policy_rejects_missing_delivery_version_even_at_zero() {
    let out = shared_evaluate_review_receipt_with_policy(
        &receipt(Some("task-eng"), "ok", None),
        "task-eng",
        0,
        SharedReviewVersionPolicy::StrictCurrent,
    );
    assert!(!out.target_matches == false);
    assert!(out.target_matches);
    assert!(out.is_stale_version);
    assert!(!out.is_valid_approval);
}

#[test]
fn whitebox_closeout_policy_allows_prior_ok_version_but_not_future_or_zero() {
    let prior = shared_evaluate_review_receipt_with_policy(
        &receipt(Some("task-eng"), "ok", Some(2)),
        "task-eng",
        3,
        SharedReviewVersionPolicy::CloseoutAllowPriorOk,
    );
    assert!(prior.is_valid_approval);
    let strict = shared_evaluate_review_receipt_with_policy(
        &receipt(Some("task-eng"), "ok", Some(2)),
        "task-eng",
        3,
        SharedReviewVersionPolicy::StrictCurrent,
    );
    assert!(!strict.is_valid_approval);
    let future = shared_evaluate_review_receipt_with_policy(
        &receipt(Some("task-eng"), "ok", Some(4)),
        "task-eng",
        3,
        SharedReviewVersionPolicy::CloseoutAllowPriorOk,
    );
    assert!(!future.is_valid_approval);
    let zero = shared_evaluate_review_receipt_with_policy(
        &receipt(Some("task-eng"), "ok", Some(0)),
        "task-eng",
        3,
        SharedReviewVersionPolicy::CloseoutAllowPriorOk,
    );
    assert!(!zero.is_valid_approval);
}
