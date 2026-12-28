// @chip:circuit-pure

use ha_types::table_rule;
use super::*;



#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineeringDeliveryAcceptanceVerdict {
    Allow {
        verified_receipt: Option<ReviewReceipt>,
    },
    Deny {
        kind: EngineeringAcceptanceFailureKind,
        reason: String,
    },
}

impl EngineeringDeliveryAcceptanceVerdict {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow { .. })
    }

    pub fn into_result(self) -> Result<Option<ReviewReceipt>, String> {
        let Self::Allow { verified_receipt } = self else {
            let Self::Deny { reason, .. } = self else {
                return Ok(None);
            };
            return Err(reason);
        };
        Ok(verified_receipt)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AcceptancePlan {
    AllowOwnOrExempt,
    AllowDelegatedChildren,
    DenyDelegatedChildren,
    Deny(EngineeringAcceptanceFailureKind),
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) struct AcceptanceDecisionRow {
        pub(crate) has_live_children: Option<bool>,
        pub(crate) has_delivery_outcome: Option<bool>,
        pub(crate) outcome_resolves_delivery: Option<bool>,
        pub(crate) allow_non_delivery_task_close: Option<bool>,
        pub(crate) allow_exempt_task_close: Option<bool>,
        pub(crate) requires_review_now: Option<bool>,
        pub(crate) delegated_children: Option<DelegatedChildrenState>,
        pub(crate) has_receipt: Option<bool>,
        pub(crate) is_self_signed: Option<bool>,
        pub(crate) target_matches: Option<bool>,
        pub(crate) verdict_is_ok: Option<bool>,
        pub(crate) breaker_tripped: Option<bool>,
        pub(crate) version_fresh: Option<bool>,
        pub(crate) report_valid: Option<bool>,
        pub(crate) plan: AcceptancePlan = AcceptancePlan::AllowOwnOrExempt,
    }
}

// @table:decisions object=EngineeringDeliveryAcceptance module=review_op
// Softened non-blocking acceptance table: keeps verified delegated child receipt
// propagation intact while never hard-blocking task/ticket closure on missing
// review receipts, missing deliveryOutcome, stale versions, or rejections.
pub(crate) const ENGINEERING_DELIVERY_ACCEPTANCE_TABLE: &[AcceptanceDecisionRow] = &[
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::AllPassed),
        plan: AcceptancePlan::AllowDelegatedChildren,
            ..AcceptanceDecisionRow::dflt()
        },
    AcceptanceDecisionRow {
        plan: AcceptancePlan::AllowOwnOrExempt,
            ..AcceptanceDecisionRow::dflt()
        },
];
