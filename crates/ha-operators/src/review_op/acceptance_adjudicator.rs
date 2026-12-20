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
        match (&facts.latest_receipt, receipt_outcome) {
            (Some(rf), Some(out)) => (
                out.is_self_signed,
                out.target_matches,
                out.is_approved_verdict,
                !out.is_stale_version,
                rf.report_fact.is_valid(),
            ),
            _ => (false, true, false, false, false),
        };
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
    let effective_delivery_outcome = if is_interactive_settlement
        && facts.delivery_outcome != Some(DeliveryOutcome::Rejected)
        && requires_review_now
        && (receipt_proves_verified || delegated_proves_verified)
    {
        Some(DeliveryOutcome::VerifiedDelivered)
    } else {
        facts.delivery_outcome
    };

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
    let latest_valid_verdict = match (&facts.latest_receipt, receipt_outcome) {
        (Some(_), Some(out)) if !out.is_self_signed && out.target_matches => {
            if out.is_approved_verdict {
                LatestReviewVerdict::Ok
            } else {
                LatestReviewVerdict::Rejected
            }
        }
        _ => LatestReviewVerdict::None,
    };
    let breaker_tripped = match evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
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
    }) {
        Ok(ReviewCircuitBreakerAction::DenyDeliveryAcceptance) => true,
        Ok(_) => false,
        Err(reason) => {
            return EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                reason,
            };
        }
    };

    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let m_del =
        |opt: Option<DelegatedChildrenState>, actual: DelegatedChildrenState| {
            opt.is_none_or(|v| v == actual)
        };
    let matched = match decide(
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
    ) {
        Ok(mut plans) => match plans.pop() {
            Some(plan) => plan,
            None => {
                return EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                    reason: "[决策表拒绝] ENGINEERING_DELIVERY_ACCEPTANCE_TABLE returned empty plan; settlement was refused.".to_string(),
                };
            }
        },
        Err(code) => {
            return EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                reason: format!("[决策表拒绝] ENGINEERING_DELIVERY_ACCEPTANCE_TABLE 决策失败（{code}）；拒绝结算。"),
            };
        }
    };

    match matched {
        AcceptancePlan::AllowOwnOrExempt => EngineeringDeliveryAcceptanceVerdict::Allow {
            verified_receipt: if requires_review_now {
                facts.latest_receipt.as_ref().map(|rf| rf.receipt.clone())
            } else {
                None
            },
        },
        AcceptancePlan::AllowDelegatedChildren => match &facts.delegated_children {
            DelegatedChildrenAcceptanceFact::AllPassed { verified_receipt } => {
                EngineeringDeliveryAcceptanceVerdict::Allow {
                    verified_receipt: verified_receipt.clone(),
                }
            }
            _ => EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                reason: "[决策表拒绝] delegated children acceptance fact disappeared.".to_string(),
            },
        },
        AcceptancePlan::DenyDelegatedChildren => match &facts.delegated_children {
            DelegatedChildrenAcceptanceFact::Failed { kind, reason } => {
                EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: *kind,
                    reason: reason.clone(),
                }
            }
            _ => EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                reason: "[决策表拒绝] delegated children failure fact disappeared.".to_string(),
            },
        },
        AcceptancePlan::Deny(kind) => {
            let reason = format_acceptance_denial_message(kind, facts);
            EngineeringDeliveryAcceptanceVerdict::Deny { kind, reason }
        }
    }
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
    if !admission.requires_review {
        return Err(format!(
            "remote engineering proof is not valid for lightweight Ticket kind `{kind}`"
        ));
    }
    let outcome = delivery_outcome
        .ok_or_else(|| "engineering return is missing its delivery outcome".to_string())?;
    let proof = proof.ok_or_else(|| {
        "engineering return is missing sender-validated delivery proof".to_string()
    })?;
    let receipt =
        receipt.ok_or_else(|| "engineering return is missing ReviewReceipt".to_string())?;
    if receipt.reviewer_agent_key.trim().is_empty()
        || ha_types::project_id_from_agent_key(&receipt.reviewer_agent_key) != project_id
    {
        return Err("remote ReviewReceipt reviewer is outside the delegated project".into());
    }
    let report_fact = if proof.review_report_path.trim().is_empty()
        || !proof
            .review_report_path
            .to_ascii_lowercase()
            .ends_with(".md")
    {
        ReviewReportFileFact::MissingPath
    } else if receipt.report_path.as_deref() != Some(proof.review_report_path.as_str()) {
        ReviewReportFileFact::PathMismatch {
            path: proof.review_report_path.clone(),
            receipt_path: receipt.report_path.clone().unwrap_or_default(),
        }
    } else if proof.review_report_bytes < MIN_REVIEW_REPORT_BYTES {
        ReviewReportFileFact::TooShort {
            path: proof.review_report_path.clone(),
            bytes: proof.review_report_bytes,
        }
    } else {
        ReviewReportFileFact::Valid {
            path: proof.review_report_path.clone(),
            bytes: proof.review_report_bytes,
        }
    };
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
    match verdict {
        EngineeringDeliveryAcceptanceVerdict::Allow {
            verified_receipt: Some(receipt),
        } => Ok(receipt),
        EngineeringDeliveryAcceptanceVerdict::Allow {
            verified_receipt: None,
        } => Err("engineering return acceptance produced no verified ReviewReceipt".into()),
        EngineeringDeliveryAcceptanceVerdict::Deny { reason, .. } => Err(reason),
    }
}
