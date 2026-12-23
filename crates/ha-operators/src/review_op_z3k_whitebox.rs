//! Whitebox behavioral and zero-branch regression tests for Z3K review_op refactor.

use crate::subjects::s5_turn_verification::review_op::*;
use crate::fsm::DispatchReviewPolicy;
use ha_types::{
    CloseTurnDelegatedChildrenFact, CloseTurnReportFileFact, DeliveryOutcome,
    ReviewAcceptanceFailureKind,
};

const PURE_HEADER: &str = concat!("// @chip:", "circuit-pure");

const Z3K_TARGETS: &[&str] = &[
    "acceptance_adjudicator.rs",
    "acceptance_denial.rs",
    "acceptance_facts.rs",
    "acceptance_rules.rs",
    "acceptance_types.rs",
    "review_tier.rs",
];

fn production_prefix(src: &str) -> &str {
    src.split("#[cfg(test)]").next().unwrap_or(src)
}

fn count_if_match_tokens(src: &str) -> usize {
    let code_only: String = src
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    code_only
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|tok| *tok == "if" || *tok == "match")
        .count()
}

#[test]
fn z3k_review_op_targets_declare_circuit_pure_and_zero_branch() {
    for rel in Z3K_TARGETS {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/subjects/s5_turn_verification/review_op")
            .join(rel);
        let src = std::fs::read_to_string(&path).map_err(|e| format!("read {rel}: {e}")).unwrap();
        assert!(
            src.lines().take(24).any(|line| line.trim() == PURE_HEADER),
            "{rel} must declare the circuit-pure header"
        );
        let prod = production_prefix(&src);
        assert_eq!(
            count_if_match_tokens(prod),
            0,
            "{rel} production section must have zero handwritten if/match tokens"
        );
    }
}

#[test]
fn z3k_acceptance_kind_and_report_fact_mappings_preserve_semantics() {
    assert_eq!(
        engineering_failure_kind_to_review_acceptance(
            EngineeringAcceptanceFailureKind::InvalidReportFile
        ),
        ReviewAcceptanceFailureKind::InvalidReportFile
    );
    assert_eq!(
        review_acceptance_failure_kind_to_engineering(
            ReviewAcceptanceFailureKind::CircuitBreakerTripped
        ),
        EngineeringAcceptanceFailureKind::CircuitBreakerTripped
    );
    assert_eq!(
        close_turn_report_file_fact_to_review(CloseTurnReportFileFact::TooShort {
            path: "r.md".into(),
            bytes: 3,
        }),
        ReviewReportFileFact::TooShort {
            path: "r.md".into(),
            bytes: 3,
        }
    );
    assert_eq!(
        review_report_file_fact_to_close_turn(ReviewReportFileFact::ReadError {
            path: "r.md".into(),
            error: "denied".into(),
        }),
        CloseTurnReportFileFact::ReadError {
            path: "r.md".into(),
            error: "denied".into(),
        }
    );
}

#[test]
fn z3k_acceptance_projection_helpers_keep_outcomes() {
    assert!(ReviewReportFileFact::Valid {
        path: "r.md".into(),
        bytes: 100
    }
    .is_valid());
    assert!(ReviewReportFileFact::MissingPath
        .describe_failure()
        .contains("reportPath"));
    assert_eq!(
        DelegatedChildrenAcceptanceFact::NotApplicable.state(),
        DelegatedChildrenState::NotApplicable
    );
    assert_eq!(
        close_turn_delegated_children_fact_to_review(
            CloseTurnDelegatedChildrenFact::NotApplicable
        ),
        DelegatedChildrenAcceptanceFact::NotApplicable
    );
    let allowed = EngineeringDeliveryAcceptanceVerdict::Allow {
        verified_receipt: None,
    };
    assert_eq!(allowed.into_result(), Ok(None));
    let denied = EngineeringDeliveryAcceptanceVerdict::Deny {
        kind: EngineeringAcceptanceFailureKind::MissingReceipt,
        reason: "missing".into(),
    };
    assert_eq!(denied.into_result(), Err("missing".to_string()));
    let facts = EngineeringDeliveryAcceptanceFacts {
        consumer: AcceptanceConsumer::TaskCloseSucceeded,
        subject_label: "task-1",
        target_task_id: None,
        requires_engineering_review: true,
        review_tier: ReviewTier::L2MandatoryFull,
        dispatch_review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
        delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
        has_code_or_file_changes: true,
        has_live_children_or_delegations: false,
        current_delivery_version: 1,
        rejected_rounds: 0,
        latest_receipt: None,
        delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
    };
    assert!(format_acceptance_denial_message(
        EngineeringAcceptanceFailureKind::MissingReceipt,
        &facts
    )
    .contains("task-1"));
    assert!(path_is_high_risk_review_surface("crates/ha-store/src/lib.rs"));
    assert!(path_is_docs_or_minor_config("docs/note.md"));
}
