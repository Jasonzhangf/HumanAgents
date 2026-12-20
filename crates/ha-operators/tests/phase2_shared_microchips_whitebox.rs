use ha_operators::shared_chips::{
    shared_project_scope_chip, shared_review_receipt_chip, SharedChipPolicyTable,
    SharedProjectScopeRequest, SharedReviewReceiptPolicyTable, SharedReviewReceiptRequest,
    SharedReviewVersionPolicy,
    SHARED_REVIEW_RECEIPT_POLICY_TABLE,
};
use ha_types::ReviewReceipt;
use pipeline_runtime::ontology::CompositeChip;

fn sample_receipt(
    reviewer_task_id: &str,
    reviewed_task_id: Option<&str>,
    verdict: &str,
    reviewed_delivery_version: Option<u64>,
    report_path: Option<&str>,
) -> ReviewReceipt {
    ReviewReceipt {
        receipt_id: "rcpt-1".into(),
        review_ticket_id: None,
        reviewer_task_id: reviewer_task_id.into(),
        reviewed_task_id: reviewed_task_id.map(str::to_string),
        reviewed_delivery_version,
        reviewer_agent_key: "demo:implicit".into(),
        reviewer_provider: None,
        reviewer_model: None,
        verdict: verdict.into(),
        summary: "ok".into(),
        report_path: report_path.map(str::to_string),
        issued_at: "2026-12-19T00:00:00Z".into(),
    }
}

#[test]
fn whitebox_shared_project_scope_chip_matches_project_and_rejects_global() {
    let chip = shared_project_scope_chip();
    let policy = SharedChipPolicyTable;

    let hit = chip
        .run(
            &policy,
            SharedProjectScopeRequest {
                target_project_id: "proj-a",
                task_project_id: Some("proj-a"),
                actor_keys: vec![Some("global:ceo"), Some("proj-a:implicit")],
            },
        )
        .expect("project match");
    assert!(hit.matches_target);
    assert_eq!(hit.effective_project_id.as_deref(), Some("proj-a"));
    assert!(!hit.is_global_only);

    let global_only = chip
        .run(
            &policy,
            SharedProjectScopeRequest {
                target_project_id: "proj-a",
                task_project_id: Some("global"),
                actor_keys: vec![Some("global:ceo")],
            },
        )
        .expect("global only");
    assert!(!global_only.matches_target);
    assert!(global_only.effective_project_id.is_none());
    assert!(global_only.is_global_only);
}

#[test]
fn whitebox_shared_review_receipt_chip_enforces_independent_version_and_verdict() {
    let policy: SharedReviewReceiptPolicyTable = SHARED_REVIEW_RECEIPT_POLICY_TABLE;

    // Valid independent approval matching delivery version and report path.
    let ok_rcpt = sample_receipt("task-rev", Some("task-eng"), "ok", Some(3), Some("reports/rev.md"));
    let ok_out = shared_review_receipt_chip()
        .run(
            &policy,
            SharedReviewReceiptRequest {
                receipt: &ok_rcpt,
                expected_task_id: "task-eng",
                current_delivery_version: 3,
                version_policy: SharedReviewVersionPolicy::StrictCurrent,
            },
        )
        .expect("valid receipt");
    assert!(ok_out.is_valid_approval);
    assert!(!ok_out.is_self_signed);
    assert!(!ok_out.is_stale_version);

    // Self-signed receipt must be rejected.
    let self_rcpt = sample_receipt("task-eng", Some("task-eng"), "ok", Some(3), Some("reports/rev.md"));
    let self_out = shared_review_receipt_chip()
        .run(
            &policy,
            SharedReviewReceiptRequest {
                receipt: &self_rcpt,
                expected_task_id: "task-eng",
                current_delivery_version: 3,
                version_policy: SharedReviewVersionPolicy::StrictCurrent,
            },
        )
        .expect("self signed");
    assert!(!self_out.is_valid_approval);
    assert!(self_out.is_self_signed);

    // Stale delivery version must invalidate approval.
    let stale_rcpt = sample_receipt("task-rev", Some("task-eng"), "ok", Some(2), Some("reports/rev.md"));
    let stale_out = shared_review_receipt_chip()
        .run(
            &policy,
            SharedReviewReceiptRequest {
                receipt: &stale_rcpt,
                expected_task_id: "task-eng",
                current_delivery_version: 3,
                version_policy: SharedReviewVersionPolicy::StrictCurrent,
            },
        )
        .expect("stale version");
    assert!(!stale_out.is_valid_approval);
    assert!(stale_out.is_stale_version);
}
