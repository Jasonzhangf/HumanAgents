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
    match kind {
        EngineeringAcceptanceFailureKind::MissingReviewGateFacts => {
            ReviewAcceptanceFailureKind::MissingReviewGateFacts
        }
        EngineeringAcceptanceFailureKind::DecisionTableMismatch => {
            ReviewAcceptanceFailureKind::DecisionTableMismatch
        }
        EngineeringAcceptanceFailureKind::LiveChildrenInFlight => {
            ReviewAcceptanceFailureKind::LiveChildrenInFlight
        }
        EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve => {
            ReviewAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve
        }
        EngineeringAcceptanceFailureKind::MissingReceipt => {
            ReviewAcceptanceFailureKind::MissingReceipt
        }
        EngineeringAcceptanceFailureKind::SelfSignedReceipt => {
            ReviewAcceptanceFailureKind::SelfSignedReceipt
        }
        EngineeringAcceptanceFailureKind::MismatchedReviewedTask => {
            ReviewAcceptanceFailureKind::MismatchedReviewedTask
        }
        EngineeringAcceptanceFailureKind::CircuitBreakerTripped => {
            ReviewAcceptanceFailureKind::CircuitBreakerTripped
        }
        EngineeringAcceptanceFailureKind::LatestVerdictRejected => {
            ReviewAcceptanceFailureKind::LatestVerdictRejected
        }
        EngineeringAcceptanceFailureKind::StaleDeliveryVersion => {
            ReviewAcceptanceFailureKind::StaleDeliveryVersion
        }
        EngineeringAcceptanceFailureKind::InvalidReportFile => {
            ReviewAcceptanceFailureKind::InvalidReportFile
        }
    }
}

/// Canonical ReviewAcceptanceFailureKind -> EngineeringAcceptanceFailureKind mapping.
pub fn review_acceptance_failure_kind_to_engineering(
    kind: ReviewAcceptanceFailureKind,
) -> EngineeringAcceptanceFailureKind {
    match kind {
        ReviewAcceptanceFailureKind::MissingReviewGateFacts => {
            EngineeringAcceptanceFailureKind::MissingReviewGateFacts
        }
        ReviewAcceptanceFailureKind::DecisionTableMismatch => {
            EngineeringAcceptanceFailureKind::DecisionTableMismatch
        }
        ReviewAcceptanceFailureKind::LiveChildrenInFlight => {
            EngineeringAcceptanceFailureKind::LiveChildrenInFlight
        }
        ReviewAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve => {
            EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve
        }
        ReviewAcceptanceFailureKind::MissingReceipt => {
            EngineeringAcceptanceFailureKind::MissingReceipt
        }
        ReviewAcceptanceFailureKind::SelfSignedReceipt => {
            EngineeringAcceptanceFailureKind::SelfSignedReceipt
        }
        ReviewAcceptanceFailureKind::MismatchedReviewedTask => {
            EngineeringAcceptanceFailureKind::MismatchedReviewedTask
        }
        ReviewAcceptanceFailureKind::CircuitBreakerTripped => {
            EngineeringAcceptanceFailureKind::CircuitBreakerTripped
        }
        ReviewAcceptanceFailureKind::LatestVerdictRejected => {
            EngineeringAcceptanceFailureKind::LatestVerdictRejected
        }
        ReviewAcceptanceFailureKind::StaleDeliveryVersion => {
            EngineeringAcceptanceFailureKind::StaleDeliveryVersion
        }
        ReviewAcceptanceFailureKind::InvalidReportFile => {
            EngineeringAcceptanceFailureKind::InvalidReportFile
        }
    }
}

/// Canonical CloseTurnReportFileFact -> ReviewReportFileFact mapping.
pub fn close_turn_report_file_fact_to_review(fact: CloseTurnReportFileFact) -> ReviewReportFileFact {
    match fact {
        CloseTurnReportFileFact::Valid { path, bytes } => {
            ReviewReportFileFact::Valid { path, bytes }
        }
        CloseTurnReportFileFact::MissingPath => ReviewReportFileFact::MissingPath,
        CloseTurnReportFileFact::NotMarkdown { path } => ReviewReportFileFact::NotMarkdown { path },
        CloseTurnReportFileFact::PathMismatch { path, receipt_path } => {
            ReviewReportFileFact::PathMismatch { path, receipt_path }
        }
        CloseTurnReportFileFact::FileMissing { path } => ReviewReportFileFact::FileMissing { path },
        CloseTurnReportFileFact::TooShort { path, bytes } => {
            ReviewReportFileFact::TooShort { path, bytes }
        }
        CloseTurnReportFileFact::ReadError { path, error } => {
            ReviewReportFileFact::ReadError { path, error }
        }
    }
}

/// Canonical ReviewReportFileFact -> CloseTurnReportFileFact mapping.
pub fn review_report_file_fact_to_close_turn(fact: ReviewReportFileFact) -> CloseTurnReportFileFact {
    match fact {
        ReviewReportFileFact::Valid { path, bytes } => {
            CloseTurnReportFileFact::Valid { path, bytes }
        }
        ReviewReportFileFact::MissingPath => CloseTurnReportFileFact::MissingPath,
        ReviewReportFileFact::NotMarkdown { path } => CloseTurnReportFileFact::NotMarkdown { path },
        ReviewReportFileFact::PathMismatch { path, receipt_path } => {
            CloseTurnReportFileFact::PathMismatch { path, receipt_path }
        }
        ReviewReportFileFact::FileMissing { path } => CloseTurnReportFileFact::FileMissing { path },
        ReviewReportFileFact::TooShort { path, bytes } => {
            CloseTurnReportFileFact::TooShort { path, bytes }
        }
        ReviewReportFileFact::ReadError { path, error } => {
            CloseTurnReportFileFact::ReadError { path, error }
        }
    }
}

/// Canonical CloseTurnDelegatedChildrenFact -> DelegatedChildrenAcceptanceFact mapping.
pub fn close_turn_delegated_children_fact_to_review(
    fact: ha_types::CloseTurnDelegatedChildrenFact,
) -> DelegatedChildrenAcceptanceFact {
    match fact {
        ha_types::CloseTurnDelegatedChildrenFact::NotApplicable => {
            DelegatedChildrenAcceptanceFact::NotApplicable
        }
        ha_types::CloseTurnDelegatedChildrenFact::AllPassed { verified_receipt } => {
            DelegatedChildrenAcceptanceFact::AllPassed { verified_receipt }
        }
        ha_types::CloseTurnDelegatedChildrenFact::Failed { kind, reason } => {
            DelegatedChildrenAcceptanceFact::Failed {
                kind: review_acceptance_failure_kind_to_engineering(kind),
                reason,
            }
        }
    }
}
