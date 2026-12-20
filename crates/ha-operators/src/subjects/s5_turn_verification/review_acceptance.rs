use super::*;

// ---------------------------------------------------------------------------
// 3. S5ReviewAcceptanceChip:
//    ValidateReviewSubject -> AdjudicateEngineeringDelivery
// ---------------------------------------------------------------------------

/// Owned zero-IO input to `S5_REVIEW_ACCEPTANCE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewAcceptanceRequest {
    pub consumer: AcceptanceConsumer,
    pub subject_label: String,
    pub target_task_id: Option<String>,
    pub requires_engineering_review: bool,
    pub review_tier: ReviewTier,
    pub dispatch_review_policy: DispatchReviewPolicy,
    pub delivery_outcome: Option<DeliveryOutcome>,
    pub has_code_or_file_changes: bool,
    pub has_live_children_or_delegations: bool,
    pub current_delivery_version: u64,
    pub rejected_rounds: usize,
    pub latest_receipt: Option<Box<ReceiptVerificationFact>>,
    pub delegated_children: Box<DelegatedChildrenAcceptanceFact>,
}

/// Validated review acceptance facts after single-boundary subject normalization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedReviewSubject {
    pub consumer: AcceptanceConsumer,
    pub subject_label: String,
    pub target_task_id: Option<String>,
    pub requires_engineering_review: bool,
    pub review_tier: ReviewTier,
    pub dispatch_review_policy: DispatchReviewPolicy,
    pub delivery_outcome: Option<DeliveryOutcome>,
    pub has_code_or_file_changes: bool,
    pub has_live_children_or_delegations: bool,
    pub current_delivery_version: u64,
    pub rejected_rounds: usize,
    pub latest_receipt: Option<ReceiptVerificationFact>,
    pub delegated_children: DelegatedChildrenAcceptanceFact,
}

fn map_failure_kind(kind: EngineeringAcceptanceFailureKind) -> ReviewAcceptanceFailureKind {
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

fn unmap_failure_kind(kind: ReviewAcceptanceFailureKind) -> EngineeringAcceptanceFailureKind {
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

/// Converts an `AdmittedReviewAcceptance` back to the operator's `EngineeringDeliveryAcceptanceVerdict`.
pub fn admitted_review_to_verdict(
    admitted: &AdmittedReviewAcceptance,
) -> EngineeringDeliveryAcceptanceVerdict {
    match &admitted.decision {
        ReviewAcceptanceDecision::Allowed { verified_receipt } => {
            EngineeringDeliveryAcceptanceVerdict::Allow {
                verified_receipt: verified_receipt.clone(),
            }
        }
        ReviewAcceptanceDecision::Denied { kind, reason } => {
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: unmap_failure_kind(*kind),
                reason: reason.clone(),
            }
        }
    }
}

/// Cold policy table injected into `s5_review_acceptance` via `&S5ReviewAcceptancePolicyTable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct S5ReviewAcceptancePolicyTable {
    pub require_non_empty_receipt_id: bool,
    pub force_engineering_review_bypass: bool,
}

pub const DEFAULT_S5_REVIEW_ACCEPTANCE_POLICY_TABLE: S5ReviewAcceptancePolicyTable =
    S5ReviewAcceptancePolicyTable {
        require_non_empty_receipt_id: true,
        force_engineering_review_bypass: false,
    };

/// Step 1: validates non-empty subject label, target task identity, and receipt identity.
fn validate_review_subject(
    policy: &S5ReviewAcceptancePolicyTable,
    req: ReviewAcceptanceRequest,
) -> Result<ValidatedReviewSubject, String> {
    let subject_label = req.subject_label.trim().to_string();
    if subject_label.is_empty() {
        return Err("review subjectLabel must not be empty".to_string());
    }
    let target_task_id = match req.target_task_id {
        Some(raw) => {
            let clean = raw.trim().to_string();
            if clean.is_empty() {
                return Err("targetTaskId must not be blank".to_string());
            }
            Some(clean)
        }
        None => None,
    };
    if policy.require_non_empty_receipt_id {
        if let Some(ref receipt_fact) = req.latest_receipt {
            if receipt_fact.receipt.receipt_id.trim().is_empty() {
                return Err("ReviewReceipt receiptId must not be empty".to_string());
            }
        }
    }
    Ok(ValidatedReviewSubject {
        consumer: req.consumer,
        subject_label,
        target_task_id,
        requires_engineering_review: req.requires_engineering_review,
        review_tier: req.review_tier,
        dispatch_review_policy: req.dispatch_review_policy,
        delivery_outcome: req.delivery_outcome,
        has_code_or_file_changes: req.has_code_or_file_changes,
        has_live_children_or_delegations: req.has_live_children_or_delegations,
        current_delivery_version: req.current_delivery_version,
        rejected_rounds: req.rejected_rounds,
        latest_receipt: req.latest_receipt.map(|b| *b),
        delegated_children: *req.delegated_children,
    })
}

/// Step 2: invokes zero-IO `adjudicate_engineering_delivery_acceptance` and emits `AdmittedReviewAcceptance`.
fn adjudicate_engineering_delivery(
    policy: &S5ReviewAcceptancePolicyTable,
    subj: ValidatedReviewSubject,
) -> Result<AdmittedReviewAcceptance, String> {
    let effective_requires_review =
        subj.requires_engineering_review && !policy.force_engineering_review_bypass;
    let verdict = adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
        consumer: subj.consumer,
        subject_label: &subj.subject_label,
        target_task_id: subj.target_task_id.as_deref(),
        requires_engineering_review: effective_requires_review,
        review_tier: subj.review_tier,
        dispatch_review_policy: subj.dispatch_review_policy,
        delivery_outcome: subj.delivery_outcome,
        has_code_or_file_changes: subj.has_code_or_file_changes,
        has_live_children_or_delegations: subj.has_live_children_or_delegations,
        current_delivery_version: subj.current_delivery_version,
        rejected_rounds: subj.rejected_rounds,
        latest_receipt: subj.latest_receipt,
        delegated_children: subj.delegated_children,
    });
    let decision = match verdict {
        EngineeringDeliveryAcceptanceVerdict::Allow { verified_receipt } => {
            ReviewAcceptanceDecision::Allowed { verified_receipt }
        }
        EngineeringDeliveryAcceptanceVerdict::Deny { kind, reason } => {
            ReviewAcceptanceDecision::Denied {
                kind: map_failure_kind(kind),
                reason,
            }
        }
    };
    Ok(AdmittedReviewAcceptance {
        subject_label: subj.subject_label,
        target_task_id: subj.target_task_id,
        delivery_outcome: subj.delivery_outcome,
        current_delivery_version: subj.current_delivery_version,
        decision,
    })
}

/// Compile-time wired S5 engineering delivery acceptance chip (`S5ReviewAcceptance`).
#[compile_chips(typed)]
pub fn s5_review_acceptance(
) -> impl CompositeChip<S5ReviewAcceptancePolicyTable, ReviewAcceptanceRequest, AdmittedReviewAcceptance, > {
    StaticChain::bind_chips(
        "S5ReviewAcceptance",
        "review_acceptance_request",
        "admitted_review_acceptance",
        [
            Chip::new(
                "ValidateReviewSubject",
                "review_acceptance_request",
                "validated_review_subject",
                Effect::Pure,
                validate_review_subject,
            ),
            Chip::new(
                "AdjudicateEngineeringDelivery",
                "validated_review_subject",
                "admitted_review_acceptance",
                Effect::Pure,
                adjudicate_engineering_delivery,
            ),
        ],
    )
}
