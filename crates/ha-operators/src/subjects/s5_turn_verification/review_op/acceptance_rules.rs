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
// Explicit priority: unsettled children, exempt task close, missing/non-delivery outcome refusal,
// allowed read-only close, exempt delivery, delegated engineering children, then own receipt checks.
pub(crate) const ENGINEERING_DELIVERY_ACCEPTANCE_TABLE: &[AcceptanceDecisionRow] = &[
    // 1. Live children / active delegations always block formal succeeded settlement.
    AcceptanceDecisionRow {
        has_live_children: Some(true),
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::LiveChildrenInFlight),
            ..AcceptanceDecisionRow::dflt()
        },
    // 2. Review-exempt task close / availableOperations without live children passes cleanly.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        allow_exempt_task_close: Some(true),
        requires_review_now: Some(false),
        plan: AcceptancePlan::AllowOwnOrExempt,
            ..AcceptanceDecisionRow::dflt()
        },
    // 3. Missing structured deliveryOutcome on any non-exempt task/ticket is explicitly rejected.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(false),
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve),
            ..AcceptanceDecisionRow::dflt()
        },
    // 4. Non-delivery structured outcomes (`InvestigatedOnly`, `PlanProposed`, `ExecutedPendingReview`,
    //    `HandedOff`, `Rejected`) can NEVER resolve a Ticket or auto-reconcile as Resolved, and can
    //    only close a pure read-only Task with zero file changes and no delegated engineering children.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(false),
        allow_non_delivery_task_close: Some(false),
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve),
            ..AcceptanceDecisionRow::dflt()
        },
    // 5. Permitted pure read-only process closure (zero file changes, no delegated engineering children).
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(false),
        allow_non_delivery_task_close: Some(true),
        plan: AcceptancePlan::AllowOwnOrExempt,
            ..AcceptanceDecisionRow::dflt()
        },
    // 6. Exempt completed delivery (e.g. search/simple Ticket with `verified_delivered`).
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        requires_review_now: Some(false),
        plan: AcceptancePlan::AllowOwnOrExempt,
            ..AcceptanceDecisionRow::dflt()
        },
    // 7. Orchestrator parent with no own edits/receipts whose direct engineering child failed acceptance.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::Failed),
        plan: AcceptancePlan::DenyDelegatedChildren,
            ..AcceptanceDecisionRow::dflt()
        },
    // 8. Orchestrator parent with own `verified_delivered` outcome and no own edits/receipts whose
    //    direct engineering children all passed acceptance.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::AllPassed),
        plan: AcceptancePlan::AllowDelegatedChildren,
            ..AcceptanceDecisionRow::dflt()
        },
    // 9. Engineering review required, but zero receipt exists.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::NotApplicable),
        has_receipt: Some(false),
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::MissingReceipt),
            ..AcceptanceDecisionRow::dflt()
        },
    // 10. Executor self-sign forbidden (`reviewer_task_id == target_task_id`).
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::NotApplicable),
        has_receipt: Some(true),
        is_self_signed: Some(true),
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::SelfSignedReceipt),
            ..AcceptanceDecisionRow::dflt()
        },
    // 11. Receipt belongs to a different reviewed task.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::NotApplicable),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(false),
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::MismatchedReviewedTask),
            ..AcceptanceDecisionRow::dflt()
        },
    // 12. Latest receipt rejected AND unified review circuit breaker tripped.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::NotApplicable),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(true),
        verdict_is_ok: Some(false),
        breaker_tripped: Some(true),
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::CircuitBreakerTripped),
            ..AcceptanceDecisionRow::dflt()
        },
    // 13. Latest receipt rejected (< 2 rounds, rework required).
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::NotApplicable),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(true),
        verdict_is_ok: Some(false),
        breaker_tripped: Some(false),
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::LatestVerdictRejected),
            ..AcceptanceDecisionRow::dflt()
        },
    // 14. Verdict is "ok", but subsequent file changes incremented `delivery_version` past `reviewed_delivery_version`.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::NotApplicable),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(true),
        verdict_is_ok: Some(true),
        version_fresh: Some(false),
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::StaleDeliveryVersion),
            ..AcceptanceDecisionRow::dflt()
        },
    // 15. Verdict is "ok" and version is fresh, but standalone `.md` report file is missing/invalid.
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::NotApplicable),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(true),
        verdict_is_ok: Some(true),
        version_fresh: Some(true),
        report_valid: Some(false),
        plan: AcceptancePlan::Deny(EngineeringAcceptanceFailureKind::InvalidReportFile),
            ..AcceptanceDecisionRow::dflt()
        },
    // 16. All checks passed -> verified engineering delivery!
    AcceptanceDecisionRow {
        has_live_children: Some(false),
        has_delivery_outcome: Some(true),
        outcome_resolves_delivery: Some(true),
        requires_review_now: Some(true),
        delegated_children: Some(DelegatedChildrenState::NotApplicable),
        has_receipt: Some(true),
        is_self_signed: Some(false),
        target_matches: Some(true),
        verdict_is_ok: Some(true),
        version_fresh: Some(true),
        report_valid: Some(true),
        plan: AcceptancePlan::AllowOwnOrExempt,
            ..AcceptanceDecisionRow::dflt()
        },
];
