// @chip:circuit-pure

use ha_types::circuit_ops::{when, mux2_lazy};
use super::*;

/// **Single Authoritative Zero-IO Pure Engineering Delivery Acceptance Operator** (Contract 3).
///
/// Consumed uniformly by all 4 acceptance surfaces:
/// 1. `task.close(outcome="succeeded")`
/// 2. `ticket.resolve`
/// 3. `system:reconcile`
/// 4. `availableOperations` (`TaskOp::Close` & `TicketOp::Resolve`)
pub fn adjudicate_engineering_delivery_acceptance(
    facts: &EngineeringDeliveryAcceptanceFacts<'_>,
) -> EngineeringDeliveryAcceptanceVerdict {
    let verdict = (|| -> Result<EngineeringDeliveryAcceptanceVerdict, (EngineeringAcceptanceFailureKind, String)> {
    let l0_exempt = facts.review_tier == ReviewTier::L0MechanicalExempt
        && facts.dispatch_review_policy != DispatchReviewPolicy::RequiredAlways;
    let requires_review_now = facts.requires_engineering_review && !l0_exempt;
    let delegated_state = facts.delegated_children.state();
    let has_receipt = facts.latest_receipt.is_some();
    let receipt_outcome = facts.latest_receipt.as_ref().map(|rf| {
        crate::shared_chips::shared_evaluate_review_receipt_with_policy(
            &rf.receipt,
            facts.target_task_id.unwrap_or(""),
            facts.current_delivery_version,
            crate::shared_chips::SharedReviewVersionPolicy::CloseoutAllowPriorOk,
        )
    });
    let (is_self_signed, target_matches, verdict_is_ok, version_fresh, report_valid) =
        facts.latest_receipt.as_ref().zip(receipt_outcome).map_or(
            (false, true, false, false, false),
            |(rf, out)| {
                (
                    out.is_self_signed,
                    out.target_matches,
                    out.is_approved_verdict,
                    !out.is_stale_version,
                    rf.report_fact.is_valid(),
                )
            },
        );
    let receipt_proves_verified =
        has_receipt && !is_self_signed && target_matches && verdict_is_ok && version_fresh && report_valid;
    let delegated_proves_verified = delegated_state == DelegatedChildrenState::AllPassed;
    let is_interactive_settlement = matches!(
        facts.consumer,
        AcceptanceConsumer::TaskCloseSucceeded
            | AcceptanceConsumer::TicketResolve
            | AcceptanceConsumer::AvailableOperations
    );
    // Only a verified review receipt (or an all-passed delegated engineering subtree) may promote a
    // settlement to `VerifiedDelivered`. A missing `deliveryOutcome` is NEVER promoted: the caller must
    // declare the structured result, so table row 3 (`has_delivery_outcome=false`) stays reachable.
    let effective_delivery_outcome = mux2_lazy(is_interactive_settlement
        && facts.delivery_outcome != Some(DeliveryOutcome::Rejected)
        && requires_review_now
        && (receipt_proves_verified || delegated_proves_verified), || { Some(DeliveryOutcome::VerifiedDelivered) }, || { facts.delivery_outcome });

    let has_delivery_outcome = effective_delivery_outcome.is_some();
    let outcome_resolves_delivery =
        effective_delivery_outcome.is_some_and(DeliveryOutcome::resolves_business_archive);
    // "Exempt" must be the declared dispatch review policy, not merely "no review needed right now":
    // a `RequiredOnEngineeringDelivery` task that happens to carry zero file changes still owes an
    // explicit `deliveryOutcome`.
    let allow_exempt_task_close = matches!(
        facts.consumer,
        AcceptanceConsumer::TaskCloseSucceeded | AcceptanceConsumer::AvailableOperations
    ) && facts.dispatch_review_policy == DispatchReviewPolicy::Exempt;
    // Only `TaskCloseSucceeded` / `AvailableOperations` on a pure read-only investigation/plan task
    // (`RequiredOnEngineeringDelivery` or `Exempt`, with ZERO file changes and no delegated
    // engineering children) may close a process Task with `InvestigatedOnly` / `PlanProposed` / `HandedOff`
    // (while leaving the business Bug/Feature and Ticket unresolved). `TicketResolve` and `SystemReconcile`
    // NEVER resolve a ticket on a non-delivery outcome.
    let allow_non_delivery_task_close = matches!(
        facts.consumer,
        AcceptanceConsumer::TaskCloseSucceeded | AcceptanceConsumer::AvailableOperations
    ) && matches!(
        effective_delivery_outcome,
        Some(
            DeliveryOutcome::InvestigatedOnly
                | DeliveryOutcome::PlanProposed
                | DeliveryOutcome::HandedOff
        )
    ) && !facts.has_code_or_file_changes
        && delegated_state == DelegatedChildrenState::NotApplicable
        && facts.dispatch_review_policy != DispatchReviewPolicy::RequiredAlways;
    let latest_valid_verdict = facts
        .latest_receipt
        .as_ref()
        .and_then(|_| receipt_outcome)
        .filter(|out| !out.is_self_signed && out.target_matches)
        .map_or(LatestReviewVerdict::None, |out| {
            mux2_lazy(
                out.is_approved_verdict,
                || LatestReviewVerdict::Ok,
                || LatestReviewVerdict::Rejected,
            )
        });
    let breaker_action = evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
        surface: ReviewCircuitBreakerSurface::DeliveryAcceptance,
        current_delivery_version: facts.current_delivery_version,
        latest_reviewed_delivery_version: facts
            .latest_receipt
            .as_ref()
            .and_then(|rf| rf.receipt.reviewed_delivery_version),
        latest_valid_verdict,
        valid_rejection_count: facts.rejected_rounds,
        requires_engineering_review: requires_review_now,
        subject_to_breaker: true,
        has_valid_escalation_recipient: false,
    })
    .map_err(|reason| (EngineeringAcceptanceFailureKind::DecisionTableMismatch, reason))?;
    let breaker_tripped = matches!(
        breaker_action,
        ReviewCircuitBreakerAction::DenyDeliveryAcceptance
    );

    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let m_del =
        |opt: Option<DelegatedChildrenState>, actual: DelegatedChildrenState| {
            opt.is_none_or(|v| v == actual)
        };
    let mut plans = decide(
        ENGINEERING_DELIVERY_ACCEPTANCE_TABLE,
        Mode::Ordered,
        |r| {
            m(r.has_live_children, facts.has_live_children_or_delegations)
                && m(r.has_delivery_outcome, has_delivery_outcome)
                && m(r.outcome_resolves_delivery, outcome_resolves_delivery)
                && m(
                    r.allow_non_delivery_task_close,
                    allow_non_delivery_task_close,
                )
                && m(r.allow_exempt_task_close, allow_exempt_task_close)
                && m(r.requires_review_now, requires_review_now)
                && m_del(r.delegated_children, delegated_state)
                && m(r.has_receipt, has_receipt)
                && m(r.is_self_signed, is_self_signed)
                && m(r.target_matches, target_matches)
                && m(r.verdict_is_ok, verdict_is_ok)
                && m(r.breaker_tripped, breaker_tripped)
                && m(r.version_fresh, version_fresh)
                && m(r.report_valid, report_valid)
        },
        |r| Ok(r.plan),
    )
    .map_err(|code| {
        (
            EngineeringAcceptanceFailureKind::DecisionTableMismatch,
            format!("[决策表拒绝] ENGINEERING_DELIVERY_ACCEPTANCE_TABLE 决策失败（{code}）；拒绝结算。"),
        )
    })?;
    let matched = plans.pop().ok_or_else(|| {
        (
            EngineeringAcceptanceFailureKind::DecisionTableMismatch,
            "[决策表拒绝] ENGINEERING_DELIVERY_ACCEPTANCE_TABLE returned empty plan; settlement was refused.".to_string(),
        )
    })?;

    let mut verdict = EngineeringDeliveryAcceptanceVerdict::Deny {
        kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
        reason: "[决策表拒绝] acceptance plan could not be materialized.".to_string(),
    };
    when(matches!(matched, AcceptancePlan::AllowOwnOrExempt), || {
        verdict = EngineeringDeliveryAcceptanceVerdict::Allow {
            verified_receipt: mux2_lazy(
                requires_review_now && receipt_proves_verified,
                || facts.latest_receipt.as_ref().map(|rf| rf.receipt.clone()),
                || None,
            ),
        };
    });
    when(matches!(matched, AcceptancePlan::AllowDelegatedChildren), || {
        let DelegatedChildrenAcceptanceFact::AllPassed { verified_receipt } =
            &facts.delegated_children
        else {
            return;
        };
        verdict = EngineeringDeliveryAcceptanceVerdict::Allow {
            verified_receipt: verified_receipt.clone(),
        };
    });
    when(matches!(matched, AcceptancePlan::DenyDelegatedChildren), || {
        let DelegatedChildrenAcceptanceFact::Failed { kind, reason } =
            &facts.delegated_children
        else {
            return;
        };
        verdict = EngineeringDeliveryAcceptanceVerdict::Deny {
            kind: *kind,
            reason: reason.clone(),
        };
    });
    when(matches!(matched, AcceptancePlan::Deny(_)), || {
        let AcceptancePlan::Deny(kind) = matched else {
            return;
        };
        verdict = EngineeringDeliveryAcceptanceVerdict::Deny {
            kind,
            reason: format_acceptance_denial_message(kind, facts),
        };
    });
    Ok(verdict)
    })();
    verdict.unwrap_or_else(|(kind, reason)| EngineeringDeliveryAcceptanceVerdict::Deny { kind, reason })
}

/// Validates the evidence carried by a completed cross-machine engineering return.
/// The sender supplies the current task version and a report-file fact collected from disk;
/// both are independent of the ReviewReceipt that is checked by the shared acceptance table.
pub fn adjudicate_remote_engineering_delivery(
    kind: &str,
    project_id: &str,
    delivery_outcome: Option<DeliveryOutcome>,
    proof: Option<&ha_types::RemoteDeliveryProof>,
    receipt: Option<&ReviewReceipt>,
) -> Result<ReviewReceipt, String> {
    let admission = crate::fsm::classify_ticket_dispatch_kind(kind)?;
    let Some(()) = (!(!admission.requires_review)).then_some(()) else { return Err(format!(
            "remote engineering proof is not valid for lightweight Ticket kind `{kind}`"
        )); };
    let outcome = delivery_outcome
        .ok_or_else(|| "engineering return is missing its delivery outcome".to_string())?;
    let proof = proof.ok_or_else(|| {
        "engineering return is missing sender-validated delivery proof".to_string()
    })?;
    let receipt =
        receipt.ok_or_else(|| "engineering return is missing ReviewReceipt".to_string())?;
    let Some(()) = (!(receipt.reviewer_agent_key.trim().is_empty()
        || ha_types::project_id_from_agent_key(&receipt.reviewer_agent_key) != project_id)).then_some(()) else { return Err("remote ReviewReceipt reviewer is outside the delegated project".into()); };
    let report_path_missing = proof.review_report_path.trim().is_empty()
        || !proof
            .review_report_path
            .to_ascii_lowercase()
            .ends_with(".md");
    let report_path_mismatch =
        receipt.report_path.as_deref() != Some(proof.review_report_path.as_str());
    let report_too_short = proof.review_report_bytes < MIN_REVIEW_REPORT_BYTES;
    let mut report_fact = ReviewReportFileFact::Valid {
        path: proof.review_report_path.clone(),
        bytes: proof.review_report_bytes,
    };
    when(report_too_short, || {
        report_fact = ReviewReportFileFact::TooShort {
            path: proof.review_report_path.clone(),
            bytes: proof.review_report_bytes,
        };
    });
    when(report_path_mismatch, || {
        report_fact = ReviewReportFileFact::PathMismatch {
            path: proof.review_report_path.clone(),
            receipt_path: receipt.report_path.clone().unwrap_or_default(),
        };
    });
    when(report_path_missing, || {
        report_fact = ReviewReportFileFact::MissingPath;
    });
    let verdict = adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
        consumer: AcceptanceConsumer::TicketResolve,
        subject_label: "跨机器工程 Ticket",
        target_task_id: Some(proof.task_id.as_str()),
        requires_engineering_review: true,
        review_tier: ReviewTier::L2MandatoryFull,
        dispatch_review_policy: admission.admission.review_policy,
        delivery_outcome: Some(outcome),
        has_code_or_file_changes: true,
        has_live_children_or_delegations: false,
        current_delivery_version: proof.delivery_version,
        rejected_rounds: 0,
        latest_receipt: Some(ReceiptVerificationFact {
            receipt: receipt.clone(),
            report_fact,
        }),
        delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
    });
    let EngineeringDeliveryAcceptanceVerdict::Allow { verified_receipt } = verdict else {
        let EngineeringDeliveryAcceptanceVerdict::Deny { reason, .. } = verdict else {
            return Err("engineering return acceptance produced no verdict".into());
        };
        return Err(reason);
    };
    verified_receipt
        .ok_or_else(|| "engineering return acceptance produced no verified ReviewReceipt".into())
}
