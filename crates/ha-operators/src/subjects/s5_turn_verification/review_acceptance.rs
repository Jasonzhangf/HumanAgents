// @chip:circuit-pure
use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use super::*;
use crate::review_op::EngineeringAcceptanceFailureKind;
use crate::review_op::{
    engineering_failure_kind_to_review_acceptance, review_acceptance_failure_kind_to_engineering,
};
use ha_types::{ReviewAcceptanceFailureKind, ReviewReceipt};
use pipeline_runtime::operators::logic;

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

fn review_acceptance_allowed_part(
    decision: &ReviewAcceptanceDecision,
) -> Option<&Option<ReviewReceipt>> {
    let ReviewAcceptanceDecision::Allowed { verified_receipt } = decision else {
        return None;
    };
    Some(verified_receipt)
}

fn review_acceptance_denied_part(
    decision: &ReviewAcceptanceDecision,
) -> Option<(ReviewAcceptanceFailureKind, &str)> {
    let ReviewAcceptanceDecision::Denied { kind, reason } = decision else {
        return None;
    };
    Some((*kind, reason.as_str()))
}

fn verdict_allowed_part(
    verdict: &EngineeringDeliveryAcceptanceVerdict,
) -> Option<&Option<ReviewReceipt>> {
    let EngineeringDeliveryAcceptanceVerdict::Allow { verified_receipt } = verdict else {
        return None;
    };
    Some(verified_receipt)
}

fn verdict_denied_part(
    verdict: &EngineeringDeliveryAcceptanceVerdict,
) -> Option<(EngineeringAcceptanceFailureKind, &str)> {
    let EngineeringDeliveryAcceptanceVerdict::Deny { kind, reason } = verdict else {
        return None;
    };
    Some((*kind, reason.as_str()))
}

/// Converts an `AdmittedReviewAcceptance` back to the operator's `EngineeringDeliveryAcceptanceVerdict`.
pub fn admitted_review_to_verdict(
    admitted: &AdmittedReviewAcceptance,
) -> EngineeringDeliveryAcceptanceVerdict {
    review_acceptance_allowed_part(admitted.decision())
        .map(
            |verified_receipt| EngineeringDeliveryAcceptanceVerdict::Allow {
                verified_receipt: verified_receipt.clone(),
            },
        )
        .unwrap_or_else(|| {
            let (kind, reason) = review_acceptance_denied_part(admitted.decision())
                .expect("review acceptance decision must be allowed or denied");
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: review_acceptance_failure_kind_to_engineering(kind),
                reason: reason.to_string(),
            }
        })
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
    let Some(()) = logic::not(subject_label.is_empty()).then_some(()) else {
        return Err("review subjectLabel must not be empty".to_string());
    };
    let target_task_id = req
        .target_task_id
        .map(|raw| {
            let clean = raw.trim().to_string();
            let Some(()) = logic::not(clean.is_empty()).then_some(()) else {
                return Err("targetTaskId must not be blank".to_string());
            };
            Ok(clean)
        })
        .transpose()?;
    let invalid_receipt = logic::and(
        policy.require_non_empty_receipt_id,
        req.latest_receipt
            .as_ref()
            .is_some_and(|receipt_fact| receipt_fact.receipt.receipt_id.trim().is_empty()),
    );
    let Some(()) = logic::not(invalid_receipt).then_some(()) else {
        return Err("ReviewReceipt receiptId must not be empty".to_string());
    };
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
    let decision = verdict_allowed_part(&verdict)
        .map(|verified_receipt| ReviewAcceptanceDecision::Allowed {
            verified_receipt: verified_receipt.clone(),
        })
        .unwrap_or_else(|| {
            let (kind, reason) = verdict_denied_part(&verdict)
                .expect("engineering delivery verdict must be allow or deny");
            ReviewAcceptanceDecision::Denied {
                kind: engineering_failure_kind_to_review_acceptance(kind),
                reason: reason.to_string(),
            }
        });
    Ok(AdmittedReviewAcceptance::mint(
        __mint_seal(),
        AdmittedReviewAcceptanceInput {
            subject_label: subj.subject_label,
            target_task_id: subj.target_task_id,
            delivery_outcome: subj.delivery_outcome,
            current_delivery_version: subj.current_delivery_version,
            decision,
        },
    ))
}

pub const CHIP_CHAIN_S5_REVIEW_ACCEPTANCE: ChipChainSpec<2> = ChipChainSpec::new(
    "S5ReviewAcceptance",
    "review_acceptance_request",
    "admitted_review_acceptance",
    [
        ChipStepSpec::new("ValidateReviewSubject", "review_acceptance_request", "validated_review_subject", Effect::Pure),
        ChipStepSpec::new("AdjudicateEngineeringDelivery", "validated_review_subject", "admitted_review_acceptance", Effect::Pure),
    ],
);

/// Compile-time wired S5 engineering delivery acceptance chip (`S5ReviewAcceptance`).

pub fn s5_review_acceptance(
) -> impl CompositeChip<S5ReviewAcceptancePolicyTable, ReviewAcceptanceRequest, AdmittedReviewAcceptance> {
    Chain2::new(
        &CHIP_CHAIN_S5_REVIEW_ACCEPTANCE,
        validate_review_subject,
        adjudicate_engineering_delivery,
    )
}
