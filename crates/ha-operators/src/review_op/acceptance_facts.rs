// @chip:circuit-pure

#[allow(unused_imports)]
use crate::z3k_ops::*;
use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineeringDeliveryAcceptanceFacts<'a> {
    pub consumer: AcceptanceConsumer,
    pub subject_label: &'a str,
    /// Authoritative target engineering task ID being accepted (if task-backed).
    pub target_task_id: Option<&'a str>,
    /// True when dispatch classification / file changes require engineering delivery verification.
    pub requires_engineering_review: bool,
    /// Risk-based review tier evaluated from touched file paths and verification proof.
    pub review_tier: ReviewTier,
    /// Review policy from Direction A's `SWARM_DISPATCH_ADMISSION_TABLE`.
    pub dispatch_review_policy: DispatchReviewPolicy,
    /// Structured delivery outcome supplied by the caller or recorded on the task.
    pub delivery_outcome: Option<DeliveryOutcome>,
    /// True when the task or its engineering children modified files / hold non-empty `write_scope`.
    pub has_code_or_file_changes: bool,
    /// True when live child tasks or active outgoing tickets remain unsettled.
    pub has_live_children_or_delegations: bool,
    /// Current `delivery_version` of the target engineering task (`0` if untouched).
    pub current_delivery_version: u64,
    /// Count of valid consecutive rejected `ReviewReceipt` rounds in the current round.
    pub rejected_rounds: usize,
    /// Latest pre-probed `ReviewReceipt` (zero IO inside the operator).
    pub latest_receipt: Option<ReceiptVerificationFact>,
    /// Pre-collected direct engineering child acceptance summary (for orchestrator parents with no own edits/receipts).
    pub delegated_children: DelegatedChildrenAcceptanceFact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineeringAcceptanceFailureKind {
    MissingReviewGateFacts,
    DecisionTableMismatch,
    LiveChildrenInFlight,
    NonDeliveryOutcomeCannotResolve,
    MissingReceipt,
    SelfSignedReceipt,
    MismatchedReviewedTask,
    CircuitBreakerTripped,
    LatestVerdictRejected,
    StaleDeliveryVersion,
    InvalidReportFile,
}

/// Canonical EngineeringAcceptanceFailureKind -> ReviewAcceptanceFailureKind mapping shared by
/// S5 review acceptance, S4 close-turn, and runtime review-gate projections.
pub fn engineering_failure_kind_to_review_acceptance(
    kind: EngineeringAcceptanceFailureKind,
) -> ReviewAcceptanceFailureKind {
    let mut mapped = ReviewAcceptanceFailureKind::MissingReviewGateFacts;
    when(kind == EngineeringAcceptanceFailureKind::DecisionTableMismatch, || {
        mapped = ReviewAcceptanceFailureKind::DecisionTableMismatch;
    });
    when(kind == EngineeringAcceptanceFailureKind::LiveChildrenInFlight, || {
        mapped = ReviewAcceptanceFailureKind::LiveChildrenInFlight;
    });
    when(kind == EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve, || {
        mapped = ReviewAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve;
    });
    when(kind == EngineeringAcceptanceFailureKind::MissingReceipt, || {
        mapped = ReviewAcceptanceFailureKind::MissingReceipt;
    });
    when(kind == EngineeringAcceptanceFailureKind::SelfSignedReceipt, || {
        mapped = ReviewAcceptanceFailureKind::SelfSignedReceipt;
    });
    when(kind == EngineeringAcceptanceFailureKind::MismatchedReviewedTask, || {
        mapped = ReviewAcceptanceFailureKind::MismatchedReviewedTask;
    });
    when(kind == EngineeringAcceptanceFailureKind::CircuitBreakerTripped, || {
        mapped = ReviewAcceptanceFailureKind::CircuitBreakerTripped;
    });
    when(kind == EngineeringAcceptanceFailureKind::LatestVerdictRejected, || {
        mapped = ReviewAcceptanceFailureKind::LatestVerdictRejected;
    });
    when(kind == EngineeringAcceptanceFailureKind::StaleDeliveryVersion, || {
        mapped = ReviewAcceptanceFailureKind::StaleDeliveryVersion;
    });
    when(kind == EngineeringAcceptanceFailureKind::InvalidReportFile, || {
        mapped = ReviewAcceptanceFailureKind::InvalidReportFile;
    });
    mapped
}

/// Canonical ReviewAcceptanceFailureKind -> EngineeringAcceptanceFailureKind mapping.
pub fn review_acceptance_failure_kind_to_engineering(
    kind: ReviewAcceptanceFailureKind,
) -> EngineeringAcceptanceFailureKind {
    let mut mapped = EngineeringAcceptanceFailureKind::MissingReviewGateFacts;
    when(kind == ReviewAcceptanceFailureKind::DecisionTableMismatch, || {
        mapped = EngineeringAcceptanceFailureKind::DecisionTableMismatch;
    });
    when(kind == ReviewAcceptanceFailureKind::LiveChildrenInFlight, || {
        mapped = EngineeringAcceptanceFailureKind::LiveChildrenInFlight;
    });
    when(kind == ReviewAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve, || {
        mapped = EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve;
    });
    when(kind == ReviewAcceptanceFailureKind::MissingReceipt, || {
        mapped = EngineeringAcceptanceFailureKind::MissingReceipt;
    });
    when(kind == ReviewAcceptanceFailureKind::SelfSignedReceipt, || {
        mapped = EngineeringAcceptanceFailureKind::SelfSignedReceipt;
    });
    when(kind == ReviewAcceptanceFailureKind::MismatchedReviewedTask, || {
        mapped = EngineeringAcceptanceFailureKind::MismatchedReviewedTask;
    });
    when(kind == ReviewAcceptanceFailureKind::CircuitBreakerTripped, || {
        mapped = EngineeringAcceptanceFailureKind::CircuitBreakerTripped;
    });
    when(kind == ReviewAcceptanceFailureKind::LatestVerdictRejected, || {
        mapped = EngineeringAcceptanceFailureKind::LatestVerdictRejected;
    });
    when(kind == ReviewAcceptanceFailureKind::StaleDeliveryVersion, || {
        mapped = EngineeringAcceptanceFailureKind::StaleDeliveryVersion;
    });
    when(kind == ReviewAcceptanceFailureKind::InvalidReportFile, || {
        mapped = EngineeringAcceptanceFailureKind::InvalidReportFile;
    });
    mapped
}

/// Canonical CloseTurnReportFileFact -> ReviewReportFileFact mapping.
pub fn close_turn_report_file_fact_to_review(
    fact: CloseTurnReportFileFact,
) -> ReviewReportFileFact {
    let mut mapped = ReviewReportFileFact::MissingPath;
    when(matches!(fact, CloseTurnReportFileFact::Valid { .. }), || {
        let CloseTurnReportFileFact::Valid { path, bytes } = fact.clone() else {
            return;
        };
        mapped = ReviewReportFileFact::Valid { path, bytes };
    });
    when(matches!(fact, CloseTurnReportFileFact::NotMarkdown { .. }), || {
        let CloseTurnReportFileFact::NotMarkdown { path } = fact.clone() else {
            return;
        };
        mapped = ReviewReportFileFact::NotMarkdown { path };
    });
    when(matches!(fact, CloseTurnReportFileFact::PathMismatch { .. }), || {
        let CloseTurnReportFileFact::PathMismatch { path, receipt_path } = fact.clone() else {
            return;
        };
        mapped = ReviewReportFileFact::PathMismatch { path, receipt_path };
    });
    when(matches!(fact, CloseTurnReportFileFact::FileMissing { .. }), || {
        let CloseTurnReportFileFact::FileMissing { path } = fact.clone() else {
            return;
        };
        mapped = ReviewReportFileFact::FileMissing { path };
    });
    when(matches!(fact, CloseTurnReportFileFact::TooShort { .. }), || {
        let CloseTurnReportFileFact::TooShort { path, bytes } = fact.clone() else {
            return;
        };
        mapped = ReviewReportFileFact::TooShort { path, bytes };
    });
    when(matches!(fact, CloseTurnReportFileFact::ReadError { .. }), || {
        let CloseTurnReportFileFact::ReadError { path, error } = fact.clone() else {
            return;
        };
        mapped = ReviewReportFileFact::ReadError { path, error };
    });
    mapped
}

/// Canonical ReviewReportFileFact -> CloseTurnReportFileFact mapping.
pub fn review_report_file_fact_to_close_turn(
    fact: ReviewReportFileFact,
) -> CloseTurnReportFileFact {
    let mut mapped = CloseTurnReportFileFact::MissingPath;
    when(matches!(fact, ReviewReportFileFact::Valid { .. }), || {
        let ReviewReportFileFact::Valid { path, bytes } = fact.clone() else {
            return;
        };
        mapped = CloseTurnReportFileFact::Valid { path, bytes };
    });
    when(matches!(fact, ReviewReportFileFact::NotMarkdown { .. }), || {
        let ReviewReportFileFact::NotMarkdown { path } = fact.clone() else {
            return;
        };
        mapped = CloseTurnReportFileFact::NotMarkdown { path };
    });
    when(matches!(fact, ReviewReportFileFact::PathMismatch { .. }), || {
        let ReviewReportFileFact::PathMismatch { path, receipt_path } = fact.clone() else {
            return;
        };
        mapped = CloseTurnReportFileFact::PathMismatch { path, receipt_path };
    });
    when(matches!(fact, ReviewReportFileFact::FileMissing { .. }), || {
        let ReviewReportFileFact::FileMissing { path } = fact.clone() else {
            return;
        };
        mapped = CloseTurnReportFileFact::FileMissing { path };
    });
    when(matches!(fact, ReviewReportFileFact::TooShort { .. }), || {
        let ReviewReportFileFact::TooShort { path, bytes } = fact.clone() else {
            return;
        };
        mapped = CloseTurnReportFileFact::TooShort { path, bytes };
    });
    when(matches!(fact, ReviewReportFileFact::ReadError { .. }), || {
        let ReviewReportFileFact::ReadError { path, error } = fact.clone() else {
            return;
        };
        mapped = CloseTurnReportFileFact::ReadError { path, error };
    });
    mapped
}

/// Canonical CloseTurnDelegatedChildrenFact -> DelegatedChildrenAcceptanceFact mapping.
pub fn close_turn_delegated_children_fact_to_review(
    fact: ha_types::CloseTurnDelegatedChildrenFact,
) -> DelegatedChildrenAcceptanceFact {
    let mut mapped = DelegatedChildrenAcceptanceFact::NotApplicable;
    when(
        matches!(
            fact,
            ha_types::CloseTurnDelegatedChildrenFact::AllPassed { .. }
        ),
        || {
            let ha_types::CloseTurnDelegatedChildrenFact::AllPassed { verified_receipt } =
                fact.clone()
            else {
                return;
            };
            mapped = DelegatedChildrenAcceptanceFact::AllPassed { verified_receipt };
        },
    );
    when(
        matches!(
            fact,
            ha_types::CloseTurnDelegatedChildrenFact::Failed { .. }
        ),
        || {
            let ha_types::CloseTurnDelegatedChildrenFact::Failed { kind, reason } = fact else {
                return;
            };
            mapped = DelegatedChildrenAcceptanceFact::Failed {
                kind: review_acceptance_failure_kind_to_engineering(kind),
                reason,
            };
        },
    );
    mapped
}
