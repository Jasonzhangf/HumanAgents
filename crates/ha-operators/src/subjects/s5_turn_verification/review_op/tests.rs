    use super::*;

    #[test]
    fn shared_select_rejects_missing_and_ambiguous_policy_rows() {
        let rows = [("same", 1), ("same", 2)];
        assert_eq!(appsdk_table_engine::find_rule(&rows, |row| row.0 == "absent"), Ok(None));
        assert_eq!(
            appsdk_table_engine::find_rule(&rows, |row| row.0 == "same").unwrap_err(),
            "TABLE_RULE_AMBIGUOUS"
        );
    }

    #[test]
    fn dispatch_review_policy_source_uses_declared_precedence() {
        let canonical = lookup_admission_by_wire_kind("feature")
            .unwrap()
            .review_policy;
        assert_eq!(
            resolve_dispatch_review_policy(Some("feature"), Some(TaskKind::Simple), Some("simple"))
                .unwrap(),
            canonical
        );

        let ticket = lookup_admission_by_wire_kind("feature")
            .unwrap()
            .review_policy;
        assert_eq!(
            resolve_dispatch_review_policy(None, Some(TaskKind::Simple), Some("feature")).unwrap(),
            ticket
        );
    }

    #[test]
    fn typed_verdict_takes_precedence_over_prose_and_outcome() {
        assert_eq!(
            resolve_review_verdict(Some("rejected"), "succeeded").unwrap(),
            Some("rejected")
        );
        assert_eq!(
            resolve_review_verdict(Some("ok"), "succeeded").unwrap(),
            Some("ok")
        );
        assert_eq!(resolve_review_verdict(Some(""), "succeeded").unwrap(), None);
        assert_eq!(
            resolve_review_verdict(Some("unclear"), "succeeded").unwrap(),
            None
        );
        assert_eq!(resolve_review_verdict(None, "succeeded").unwrap(), None);
        assert_eq!(
            resolve_review_verdict(Some("rejected"), "failed").unwrap(),
            None
        );
        assert_eq!(resolve_review_verdict(None, "failed").unwrap(), None);
    }

    #[test]
    fn zero_io_engineering_delivery_acceptance_enforces_ticketless_receipt_version_and_outcomes() {
        let valid_report = ReviewReportFileFact::Valid {
            path: "/tmp/rev-ok.md".into(),
            bytes: 120,
        };
        let mk_rec =
            |reviewer_tid: &str, reviewed_tid: Option<&str>, ver: Option<u64>, verdict: &str| {
                ReviewReceipt {
                    receipt_id: "rev-0001".into(),
                    review_ticket_id: None, // Ticketless intra-project review!
                    reviewer_task_id: reviewer_tid.into(),
                    reviewed_task_id: reviewed_tid.map(ToString::to_string),
                    reviewed_delivery_version: ver,
                    reviewer_agent_key: "p1:implicit".into(),
                    reviewer_provider: None,
                    reviewer_model: Some("gpt-5".into()),
                    verdict: verdict.into(),
                    summary: "Gate 1 & Gate 2 passed".into(),
                    report_path: Some("/tmp/rev-ok.md".into()),
                    issued_at: "2026-12-12T00:00:00Z".into(),
                }
            };

        // 1) Ticketless independent Reviewer receipt (review_ticket_id == None) with matching version PASSES!
        let ok_verdict =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "task-eng-1",
                target_task_id: Some("task-eng-1"),
                requires_engineering_review: true,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 2,
                rejected_rounds: 0,
                latest_receipt: Some(ReceiptVerificationFact {
                    receipt: mk_rec("task-rev-1", Some("task-eng-1"), Some(2), "ok"),
                    report_fact: valid_report.clone(),
                }),
                delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
            });
        assert!(ok_verdict.is_allowed(), "{ok_verdict:?}");

        // Closeout-only single review: a verified v2 `ok` receipt stays fresh when final
        // wrap-up bumps `current_delivery_version` to 3, eliminating redundant re-review loops.
        let post_ok_wrapup_verdict =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::TicketResolve,
                subject_label: "tkt-p1-0001",
                target_task_id: Some("task-eng-1"),
                requires_engineering_review: true,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 3,
                rejected_rounds: 0,
                latest_receipt: Some(ReceiptVerificationFact {
                    receipt: mk_rec("task-rev-1", Some("task-eng-1"), Some(2), "ok"),
                    report_fact: valid_report.clone(),
                }),
                delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
            });
        assert!(post_ok_wrapup_verdict.is_allowed(), "{post_ok_wrapup_verdict:?}");

        // Zero-version (unreviewed baseline when current > 0), missing, or future versions are rejected.
        for version in [Some(0), None, Some(4)] {
            let stale_verdict =
                adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                    consumer: AcceptanceConsumer::TicketResolve,
                    subject_label: "tkt-p1-0001",
                    target_task_id: Some("task-eng-1"),
                    requires_engineering_review: true,
                    review_tier: ReviewTier::L1ConsolidatedRoot,
                    dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                    delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                    has_code_or_file_changes: true,
                    has_live_children_or_delegations: false,
                    current_delivery_version: 3,
                    rejected_rounds: 0,
                    latest_receipt: Some(ReceiptVerificationFact {
                        receipt: mk_rec("task-rev-1", Some("task-eng-1"), version, "ok"),
                        report_fact: valid_report.clone(),
                    }),
                    delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
                });
            assert!(matches!(
                stale_verdict,
                EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: EngineeringAcceptanceFailureKind::StaleDeliveryVersion,
                    ..
                }
            ));
        }
        // 3) Executor self-sign (`reviewer_task_id == target_task_id`) -> REJECTED!
        let self_signed =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "task-eng-1",
                target_task_id: Some("task-eng-1"),
                requires_engineering_review: true,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 1,
                rejected_rounds: 0,
                latest_receipt: Some(ReceiptVerificationFact {
                    receipt: mk_rec("task-eng-1", Some("task-eng-1"), Some(1), "ok"),
                    report_fact: valid_report.clone(),
                }),
                delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
            });
        assert!(matches!(
            self_signed,
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::SelfSignedReceipt,
                ..
            }
        ));

        // 4) Non-delivery outcomes (`InvestigatedOnly`, `PlanProposed`, `ExecutedPendingReview`)
        //    NEVER resolve an engineering Ticket or auto-reconcile as Resolved!
        for non_deliv in [
            DeliveryOutcome::InvestigatedOnly,
            DeliveryOutcome::PlanProposed,
            DeliveryOutcome::ExecutedPendingReview,
            DeliveryOutcome::HandedOff,
            DeliveryOutcome::Rejected,
        ] {
            let denied =
                adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                    consumer: AcceptanceConsumer::TicketResolve,
                    subject_label: "tkt-p1-0001",
                    target_task_id: Some("task-eng-1"),
                    requires_engineering_review: true,
                    review_tier: ReviewTier::L1ConsolidatedRoot,
                    dispatch_review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
                    delivery_outcome: Some(non_deliv),
                    has_code_or_file_changes: false,
                    has_live_children_or_delegations: false,
                    current_delivery_version: 0,
                    rejected_rounds: 0,
                    latest_receipt: None,
                    delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
                });
            assert!(matches!(
                &denied,
                EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve,
                    ..
                }
            ));
            let EngineeringDeliveryAcceptanceVerdict::Deny { reason, .. } = &denied else {
                unreachable!("non-delivery outcome must be denied")
            };
            assert!(reason.contains("非 `verified_delivered`"), "{reason}");
        }

        // 5) `system:reconcile` on an unreviewed engineering ticket -> REJECTED (never bypasses review)!
        let reconcile_unreviewed =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::SystemReconcile,
                subject_label: "tkt-p1-0002",
                target_task_id: Some("task-eng-2"),
                requires_engineering_review: true,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 1,
                rejected_rounds: 0,
                latest_receipt: None,
                delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
            });
        assert!(matches!(
            reconcile_unreviewed,
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::MissingReceipt,
                ..
            }
        ));
    }

    #[test]
    fn ownership_return_and_gate_scope_tables_cover_leaf_and_orchestrator_cases() {
        let rev_fail =
            evaluate_ownership_return_disposition("failed", Some(SubagentRole::Reviewer)).unwrap();
        assert_eq!(rev_fail.target_stage, TaskStage::Closed);
        assert_eq!(
            rev_fail.handoff_reason,
            "reviewer_rejected_return_to_parent"
        );

        let imp_ok = evaluate_ownership_return_disposition("succeeded", None).unwrap();
        assert_eq!(imp_ok.target_stage, TaskStage::ReadyForReview);
        assert_eq!(
            imp_ok.handoff_reason,
            "execution_completed_return_to_creator"
        );

        let stopped = evaluate_ownership_return_disposition("stopped", None).unwrap();
        assert_eq!(stopped.target_stage, TaskStage::Closed);
        assert_eq!(stopped.delivery_card_status, "stopped");

        assert_eq!(
            evaluate_review_receipt_gate_scope(ReviewReceiptGateScopeFacts {
                requires_plan_and_review: true,
                is_leaf_subagent: false,
                parent_is_implicit_orchestrator: false,
            }),
            Ok(ReviewReceiptGateScope::EnforceReceiptCheck)
        );
        assert_eq!(
            evaluate_review_receipt_gate_scope(ReviewReceiptGateScopeFacts {
                requires_plan_and_review: true,
                is_leaf_subagent: false,
                parent_is_implicit_orchestrator: true,
            }),
            Ok(ReviewReceiptGateScope::Exempt)
        );
    }

    #[test]
    fn unified_review_circuit_breaker_covers_all_surfaces_two_rejections_then_pass_and_version_bump() {
        let mk_rec =
            |id: &str, reviewer: &str, reviewed: &str, ver: u64, verdict: &str| ReviewReceipt {
                receipt_id: id.into(),
                review_ticket_id: None,
                reviewer_task_id: reviewer.into(),
                reviewed_task_id: Some(reviewed.into()),
                reviewed_delivery_version: Some(ver),
                reviewer_agent_key: "p1:implicit".into(),
                reviewer_provider: None,
                reviewer_model: Some("gpt-5".into()),
                verdict: verdict.into(),
                summary: verdict.into(),
                report_path: Some("/tmp/rev.md".into()),
                issued_at: "2026-12-13T00:00:00Z".into(),
            };

        // Exhaustive Cartesian check proves REVIEW_CIRCUIT_BREAKER_TABLE has unique match for every input.
        for surface in [
            ReviewCircuitBreakerSurface::TaskCreateSubtask,
            ReviewCircuitBreakerSurface::TurnEnd,
            ReviewCircuitBreakerSurface::DeliveryAcceptance,
        ] {
            for requires_engineering_review in [false, true] {
                for subject_to_breaker in [false, true] {
                    for latest_valid_verdict in [
                        LatestReviewVerdict::None,
                        LatestReviewVerdict::Ok,
                        LatestReviewVerdict::Rejected,
                    ] {
                        for valid_rejection_count in [
                            0usize,
                            1,
                            2,
                            MAX_REVIEW_REJECT_ROUNDS - 1,
                            MAX_REVIEW_REJECT_ROUNDS,
                            MAX_REVIEW_REJECT_ROUNDS + 1,
                        ] {
                            for has_valid_escalation_recipient in [false, true] {
                                let res = evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                                    surface,
                                    current_delivery_version: 2,
                                    latest_reviewed_delivery_version: Some(2),
                                    latest_valid_verdict,
                                    valid_rejection_count,
                                    requires_engineering_review,
                                    subject_to_breaker,
                                    has_valid_escalation_recipient,
                                });
                                assert!(res.is_ok(), "unique match required: {res:?}");
                            }
                        }
                    }
                }
            }
        }

        // 1) Two consecutive valid rejections (and up to MAX_REVIEW_REJECT_ROUNDS - 1 = 9)
        //    must still ALLOW rework/review across all 3 surfaces; only MAX_REVIEW_REJECT_ROUNDS (10)
        //    trips all 3 surfaces consistently (no create->end->create loop).
        let two_rejs = vec![
            mk_rec("r1", "rev-1", "task-1", 1, "rejected"),
            mk_rec("r2", "rev-2", "task-1", 2, "rejected"),
        ];
        let sum2 = summarize_valid_review_round(&two_rejs, Some("task-1"));
        assert_eq!(sum2.latest_valid_verdict, LatestReviewVerdict::Rejected);
        assert_eq!(sum2.valid_rejection_count, 2);
        for surface in [
            ReviewCircuitBreakerSurface::TaskCreateSubtask,
            ReviewCircuitBreakerSurface::TurnEnd,
            ReviewCircuitBreakerSurface::DeliveryAcceptance,
        ] {
            assert_eq!(
                evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                    surface,
                    current_delivery_version: 2,
                    latest_reviewed_delivery_version: sum2.latest_reviewed_delivery_version,
                    latest_valid_verdict: sum2.latest_valid_verdict,
                    valid_rejection_count: sum2.valid_rejection_count,
                    requires_engineering_review: true,
                    subject_to_breaker: true,
                    has_valid_escalation_recipient: true,
                })
                .unwrap(),
                ReviewCircuitBreakerAction::Allow,
                "2 rejections must remain Allow under 10-round breaker on {surface:?}"
            );
            assert_eq!(
                evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                    surface,
                    current_delivery_version: 9,
                    latest_reviewed_delivery_version: Some(9),
                    latest_valid_verdict: LatestReviewVerdict::Rejected,
                    valid_rejection_count: MAX_REVIEW_REJECT_ROUNDS - 1,
                    requires_engineering_review: true,
                    subject_to_breaker: true,
                    has_valid_escalation_recipient: true,
                })
                .unwrap(),
                ReviewCircuitBreakerAction::Allow,
                "9 rejections must remain Allow under 10-round breaker on {surface:?}"
            );
        }

        let max_rejs: Vec<ReviewReceipt> = (1..=MAX_REVIEW_REJECT_ROUNDS)
            .map(|i| mk_rec(&format!("r{i}"), &format!("rev-{i}"), "task-1", i as u64, "rejected"))
            .collect();
        let sum_max = summarize_valid_review_round(&max_rejs, Some("task-1"));
        assert_eq!(sum_max.latest_valid_verdict, LatestReviewVerdict::Rejected);
        assert_eq!(sum_max.valid_rejection_count, MAX_REVIEW_REJECT_ROUNDS);
        assert_eq!(
            evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                surface: ReviewCircuitBreakerSurface::TaskCreateSubtask,
                current_delivery_version: MAX_REVIEW_REJECT_ROUNDS as u64,
                latest_reviewed_delivery_version: sum_max.latest_reviewed_delivery_version,
                latest_valid_verdict: sum_max.latest_valid_verdict,
                valid_rejection_count: sum_max.valid_rejection_count,
                requires_engineering_review: true,
                subject_to_breaker: true,
                has_valid_escalation_recipient: true,
            })
            .unwrap(),
            ReviewCircuitBreakerAction::BlockSubtaskAndEscalate
        );
        assert_eq!(
            evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                surface: ReviewCircuitBreakerSurface::TurnEnd,
                current_delivery_version: MAX_REVIEW_REJECT_ROUNDS as u64,
                latest_reviewed_delivery_version: sum_max.latest_reviewed_delivery_version,
                latest_valid_verdict: sum_max.latest_valid_verdict,
                valid_rejection_count: sum_max.valid_rejection_count,
                requires_engineering_review: true,
                subject_to_breaker: true,
                has_valid_escalation_recipient: true,
            })
            .unwrap(),
            ReviewCircuitBreakerAction::EscalateTurnEndAsFailed
        );
        // Without a valid escalation recipient, TurnEnd fails explicitly (never fakes human approval).
        assert_eq!(
            evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                surface: ReviewCircuitBreakerSurface::TurnEnd,
                current_delivery_version: MAX_REVIEW_REJECT_ROUNDS as u64,
                latest_reviewed_delivery_version: sum_max.latest_reviewed_delivery_version,
                latest_valid_verdict: sum_max.latest_valid_verdict,
                valid_rejection_count: sum_max.valid_rejection_count,
                requires_engineering_review: true,
                subject_to_breaker: true,
                has_valid_escalation_recipient: false,
            })
            .unwrap(),
            ReviewCircuitBreakerAction::DenyTurnEndNoRecipient
        );
        assert_eq!(
            evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                surface: ReviewCircuitBreakerSurface::DeliveryAcceptance,
                current_delivery_version: MAX_REVIEW_REJECT_ROUNDS as u64,
                latest_reviewed_delivery_version: sum_max.latest_reviewed_delivery_version,
                latest_valid_verdict: sum_max.latest_valid_verdict,
                valid_rejection_count: sum_max.valid_rejection_count,
                requires_engineering_review: true,
                subject_to_breaker: true,
                has_valid_escalation_recipient: false,
            })
            .unwrap(),
            ReviewCircuitBreakerAction::DenyDeliveryAcceptance
        );

        // 2) MAX_REVIEW_REJECT_ROUNDS rejections followed by a human-coordinated PASS MUST NOT stay tripped!
        let mut rejs_then_pass = max_rejs.clone();
        rejs_then_pass.push(mk_rec(
            "r-pass",
            "rev-pass",
            "task-1",
            MAX_REVIEW_REJECT_ROUNDS as u64,
            "ok",
        ));
        let sum_pass = summarize_valid_review_round(&rejs_then_pass, Some("task-1"));
        assert_eq!(sum_pass.latest_valid_verdict, LatestReviewVerdict::Ok);
        assert_eq!(sum_pass.valid_rejection_count, 0);
        for surface in [
            ReviewCircuitBreakerSurface::TaskCreateSubtask,
            ReviewCircuitBreakerSurface::TurnEnd,
            ReviewCircuitBreakerSurface::DeliveryAcceptance,
        ] {
            assert_eq!(
                evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                    surface,
                    current_delivery_version: MAX_REVIEW_REJECT_ROUNDS as u64,
                    latest_reviewed_delivery_version: sum_pass.latest_reviewed_delivery_version,
                    latest_valid_verdict: sum_pass.latest_valid_verdict,
                    valid_rejection_count: sum_pass.valid_rejection_count,
                    requires_engineering_review: true,
                    subject_to_breaker: true,
                    has_valid_escalation_recipient: true,
                })
                .unwrap(),
                ReviewCircuitBreakerAction::Allow,
                "{MAX_REVIEW_REJECT_ROUNDS} rejections then PASS must clear breaker on {surface:?}"
            );
        }

        // 3) Delivery version bump after PASS invalidates old receipt (StaleDeliveryVersion)
        //    while keeping TaskCreateSubtask open so a fresh Reviewer can review v3!
        let valid_report = ReviewReportFileFact::Valid {
            path: "/tmp/rev.md".into(),
            bytes: 120,
        };
        let stale_after_pass =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "task-1",
                target_task_id: Some("task-1"),
                requires_engineering_review: true,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 3,
                rejected_rounds: sum_pass.valid_rejection_count,
                latest_receipt: Some(ReceiptVerificationFact {
                    receipt: rejs_then_pass.last().unwrap().clone(),
                    report_fact: valid_report,
                }),
                delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
            });
        assert!(matches!(
            stale_after_pass,
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::StaleDeliveryVersion,
                ..
            }
        ));
    }

    #[test]
    fn unified_acceptance_handles_parent_only_children_and_exempt_without_runtime_bypass() {
        let child_rec = ReviewReceipt {
            receipt_id: "rev-child-1".into(),
            review_ticket_id: None,
            reviewer_task_id: "task-rev-child".into(),
            reviewed_task_id: Some("task-child-1".into()),
            reviewed_delivery_version: Some(1),
            reviewer_agent_key: "p1:implicit".into(),
            reviewer_provider: None,
            reviewer_model: None,
            verdict: "ok".into(),
            summary: "verified".into(),
            report_path: Some("/tmp/child-rev.md".into()),
            issued_at: "2026-12-13T00:00:00Z".into(),
        };

        // 1) Interactive settlement with all delegated engineering children passing derives
        //    `verified_delivered` without requiring caller alignment, while SystemReconcile stays strict.
        let parent_inv_only =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "task-parent",
                target_task_id: Some("task-parent"),
                requires_engineering_review: true,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
                delivery_outcome: Some(DeliveryOutcome::InvestigatedOnly),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 0,
                rejected_rounds: 0,
                latest_receipt: None,
                delegated_children: DelegatedChildrenAcceptanceFact::AllPassed {
                    verified_receipt: Some(child_rec.clone()),
                },
            });
        assert!(matches!(
            parent_inv_only,
            EngineeringDeliveryAcceptanceVerdict::Allow { .. }
        ));

        let reconcile_inv_only =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::SystemReconcile,
                subject_label: "task-parent",
                target_task_id: Some("task-parent"),
                requires_engineering_review: true,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
                delivery_outcome: Some(DeliveryOutcome::InvestigatedOnly),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 0,
                rejected_rounds: 0,
                latest_receipt: None,
                delegated_children: DelegatedChildrenAcceptanceFact::AllPassed {
                    verified_receipt: Some(child_rec.clone()),
                },
            });
        assert!(matches!(
            reconcile_inv_only,
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve,
                ..
            }
        ));

        // 2) Parent with `VerifiedDelivered` and no own edits/receipt passes via delegated child fact.
        let parent_verified =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "task-parent",
                target_task_id: Some("task-parent"),
                requires_engineering_review: true,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 0,
                rejected_rounds: 0,
                latest_receipt: None,
                delegated_children: DelegatedChildrenAcceptanceFact::AllPassed {
                    verified_receipt: Some(child_rec.clone()),
                },
            });
        assert_eq!(
            parent_verified,
            EngineeringDeliveryAcceptanceVerdict::Allow {
                verified_receipt: Some(child_rec),
            }
        );

        // 3) Exempt task without deliveryOutcome passes on TaskCloseSucceeded via table row (no runtime bypass).
        let exempt_close =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "task-simple",
                target_task_id: Some("task-simple"),
                requires_engineering_review: false,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::Exempt,
                delivery_outcome: None,
                has_code_or_file_changes: false,
                has_live_children_or_delegations: false,
                current_delivery_version: 0,
                rejected_rounds: 0,
                latest_receipt: None,
                delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
            });
        assert!(exempt_close.is_allowed());
    }

    #[test]
    fn review_tier_policy_table_and_l0_l1_l2_acceptance_rules_work_uniformly() {
        // 1) Exhaustive completeness & disjointness over all 32 boolean combinations.
        for touches_high_risk_surface in [false, true] {
            for has_recorded_paths in [false, true] {
                for is_docs_or_config_only in [false, true] {
                    for changed_file_count_le_3 in [false, true] {
                        for has_mechanical_verification in [false, true] {
                            let res = evaluate_review_tier(ReviewTierFacts {
                                has_recorded_paths,
                                touches_high_risk_surface,
                                is_docs_or_config_only,
                                changed_file_count_le_3,
                                has_mechanical_verification,
                            });
                            assert!(res.is_ok(), "unique rule required for combination: {res:?}");
                        }
                    }
                }
            }
        }

        // 2) Path classification cases.
        assert_eq!(
            classify_review_tier_from_paths(&[], true).unwrap(),
            ReviewTier::L1ConsolidatedRoot
        );
        assert_eq!(
            classify_review_tier_from_paths(
                &["docs/guide.md".into(), "docs/notes.txt".into()],
                false
            )
            .unwrap(),
            ReviewTier::L0MechanicalExempt
        );
        assert_eq!(
            classify_review_tier_from_paths(&["crates/ha-runtime/src/inbox.rs".into()], true)
                .unwrap(),
            ReviewTier::L0MechanicalExempt
        );
        assert_eq!(
            classify_review_tier_from_paths(&["crates/ha-runtime/src/inbox.rs".into()], false)
                .unwrap(),
            ReviewTier::L0MechanicalExempt
        );
        assert_eq!(
            classify_review_tier_from_paths(
                &[
                    "a.rs".into(),
                    "b.rs".into(),
                    "c.rs".into(),
                    "d.rs".into(),
                ],
                true
            )
            .unwrap(),
            ReviewTier::L0MechanicalExempt
        );
        assert_eq!(
            classify_review_tier_from_paths(
                &["crates/ha-operators/src/subjects/s5_turn_verification.rs".into()],
                true
            )
            .unwrap(),
            ReviewTier::L2MandatoryFull
        );
        assert_eq!(
            classify_review_tier_from_paths(&["crates/ha-config/src/op_contract_table.rs".into()], true)
                .unwrap(),
            ReviewTier::L2MandatoryFull
        );
        assert_eq!(
            classify_review_tier_from_paths(&["crates/ha-store/src/lib.rs".into()], true).unwrap(),
            ReviewTier::L2MandatoryFull
        );
        assert_eq!(
            classify_review_tier_from_paths(&["Cargo.toml".into()], true).unwrap(),
            ReviewTier::L2MandatoryFull
        );

        // 3) L0 exempts RequiredOnEngineeringDelivery without receipt; L1 & L2 require receipt.
        let l0_allowed =
            adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "task-l0",
                target_task_id: Some("task-l0"),
                requires_engineering_review: true,
                review_tier: ReviewTier::L0MechanicalExempt,
                dispatch_review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 1,
                rejected_rounds: 0,
                latest_receipt: None,
                delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
            });
        assert!(l0_allowed.is_allowed(), "{l0_allowed:?}");

        for tier in [ReviewTier::L1ConsolidatedRoot, ReviewTier::L2MandatoryFull] {
            let denied =
                adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
                    consumer: AcceptanceConsumer::TaskCloseSucceeded,
                    subject_label: "task-needs-rev",
                    target_task_id: Some("task-needs-rev"),
                    requires_engineering_review: true,
                    review_tier: tier,
                    dispatch_review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
                    delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                    has_code_or_file_changes: true,
                    has_live_children_or_delegations: false,
                    current_delivery_version: 1,
                    rejected_rounds: 0,
                    latest_receipt: None,
                    delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
                });
            assert!(matches!(
                denied,
                EngineeringDeliveryAcceptanceVerdict::Deny {
                    kind: EngineeringAcceptanceFailureKind::MissingReceipt,
                    ..
                }
            ));
        }
    }

    #[test]
    fn routine_non_high_risk_changes_are_l0_exempt_and_self_repair_fails_explicitly() {
        assert_eq!(
            classify_review_tier_from_paths(
                &[
                    "a.rs".into(),
                    "b.rs".into(),
                    "c.rs".into(),
                    "d.rs".into(),
                ],
                false
            )
            .unwrap(),
            ReviewTier::L0MechanicalExempt
        );
        assert_eq!(
            classify_review_tier_from_paths(&["crates/ha-runtime/src/inbox.rs".into()], false)
                .unwrap(),
            ReviewTier::L0MechanicalExempt
        );
        assert_eq!(
            classify_review_tier_from_paths(&["crates/ha-store/src/lib.rs".into()], true).unwrap(),
            ReviewTier::L2MandatoryFull
        );
        assert_eq!(
            crate::stream_fold_op::evaluate_delegated_turn_return_recovery(
                crate::stream_fold_op::DelegatedTurnReturnRecoveryFacts {
                    is_contract_error: true,
                    prior_self_repair_count: 0,
                }
            ),
            crate::stream_fold_op::DelegatedTurnReturnRecoveryAction::FailExplicitly
        );
    }
