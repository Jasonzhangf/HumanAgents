//! Whitebox regression tests verifying that overly strict non-safety workflow
//! rejections are softened while dangerous host commands & credentials remain blocked.

use std::collections::BTreeMap;

use ha_operators::escalation_op::validate_and_format_human_approval_brief;
use ha_operators::fsm::bug_fsm_op::{
    adjudicate_bug_close, evaluate_parent_close_open_verified_bug_gate,
    BugCloseAdjudicationAction, BugCloseAdjudicationFacts, BugCloseTargetKind,
    ParentCloseOpenVerifiedBugAction, ParentCloseOpenVerifiedBugFacts,
};
use ha_operators::fsm::object_coupling_table::{
    evaluate_task_close_ticket_conservation_table, BackendAutoCloseFacts, OutputDisposition,
    OutputFacts, TaskCloseTicketConservationFacts,
};
use ha_operators::fsm::{
    evaluate_turn_model_output, DispatchReviewPolicy, TurnModelOutputContext, TurnStepCounters,
    TurnStepDecision,
};
use ha_operators::review_op::{
    adjudicate_engineering_delivery_acceptance, evaluate_review_circuit_breaker,
    AcceptanceConsumer, DelegatedChildrenAcceptanceFact, EngineeringDeliveryAcceptanceFacts,
    EngineeringDeliveryAcceptanceVerdict, LatestReviewVerdict, ReviewCircuitBreakerAction,
    ReviewCircuitBreakerFacts, ReviewCircuitBreakerSurface,
};
use ha_operators::tool_ops::detect_dangerous_shell_command;
use ha_types::{ConsoleAgentRole, DeliveryOutcome, ReviewTier};
use serde_json::{json, Value};

#[test]
fn plain_text_after_nudge_settles_cleanly_instead_of_failing_missing_exit_contract() {
    let counters = TurnStepCounters {
        authority_nudge_count: 1,
        ..Default::default()
    };
    let explicit_facts = OutputFacts {
        disposition: OutputDisposition::CheckAuthority,
        authority: BackendAutoCloseFacts {
            role: ConsoleAgentRole::Explicit,
            has_parent_task: false,
        },
        is_design_agent: false,
        shared: true,
        has_agent_creator: false,
        has_pending_timer: false,
    };
    let explicit_dec = evaluate_turn_model_output(
        &counters,
        &TurnModelOutputContext {
            output_facts: explicit_facts,
            has_tool_calls: false,
            has_text: true,
            is_ceo_emergency_pool: false,
        },
    );
    assert!(
        matches!(explicit_dec, TurnStepDecision::CompletePlainText(_)),
        "explicit plain text after soft nudge must settle cleanly, got {explicit_dec:?}"
    );

    let worker_facts = OutputFacts {
        disposition: OutputDisposition::CheckAuthority,
        authority: BackendAutoCloseFacts {
            role: ConsoleAgentRole::Implicit,
            has_parent_task: true,
        },
        is_design_agent: false,
        shared: false,
        has_agent_creator: true,
        has_pending_timer: false,
    };
    let worker_dec = evaluate_turn_model_output(
        &TurnStepCounters {
            authority_nudge_count: 1,
            ..Default::default()
        },
        &TurnModelOutputContext {
            output_facts: worker_facts,
            has_tool_calls: false,
            has_text: true,
            is_ceo_emergency_pool: false,
        },
    );
    assert!(
        matches!(worker_dec, TurnStepDecision::CompletePlainText(_)),
        "implicit/worker plain text after soft nudge must settle cleanly, got {worker_dec:?}"
    );
}

#[test]
fn ask_user_formats_partial_fields_without_hard_rejection() {
    let mut args = BTreeMap::new();
    args.insert("question".into(), json!("是否继续发布？"));
    let res = validate_and_format_human_approval_brief(&args);
    assert!(
        res.as_ref().is_ok_and(|s| s.contains("是否继续发布？")),
        "ask.user must accept simple question without 6-field form: {res:?}"
    );

    let mut spec_args = BTreeMap::new();
    spec_args.insert("mode".into(), json!("spec_confirm"));
    spec_args.insert("question".into(), Value::String("确认方案 A？".into()));
    let spec_res = validate_and_format_human_approval_brief(&spec_args);
    assert!(
        spec_res.as_ref().is_ok_and(|s| s.contains("确认方案 A？")),
        "spec_confirm must accept partial fields without hard error: {spec_res:?}"
    );
}

#[test]
fn engineering_delivery_and_bug_close_and_review_breaker_never_hard_block() {
    let verdict = adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
        consumer: AcceptanceConsumer::TaskCloseSucceeded,
        subject_label: "task",
        target_task_id: Some("task-no-receipt"),
        requires_engineering_review: true,
        review_tier: ReviewTier::L2MandatoryFull,
        dispatch_review_policy: DispatchReviewPolicy::RequiredOnEngineeringDelivery,
        delivery_outcome: Some(DeliveryOutcome::ExecutedPendingReview),
        has_code_or_file_changes: true,
        has_live_children_or_delegations: false,
        current_delivery_version: 2,
        rejected_rounds: 15,
        latest_receipt: None,
        delegated_children: DelegatedChildrenAcceptanceFact::NotApplicable,
    });
    assert!(
        matches!(
            verdict,
            EngineeringDeliveryAcceptanceVerdict::Allow {
                verified_receipt: None
            }
        ),
        "missing review receipt must allow close with honest verified_receipt=None, got {verdict:?}"
    );

    for surface in [
        ReviewCircuitBreakerSurface::TaskCreateSubtask,
        ReviewCircuitBreakerSurface::TurnEnd,
        ReviewCircuitBreakerSurface::DeliveryAcceptance,
    ] {
        let action = evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
            surface,
            current_delivery_version: 3,
            latest_reviewed_delivery_version: Some(3),
            latest_valid_verdict: LatestReviewVerdict::Rejected,
            valid_rejection_count: 15,
            requires_engineering_review: true,
            subject_to_breaker: true,
            has_valid_escalation_recipient: false,
        })
        .expect("review breaker must not error");
        assert_eq!(
            action,
            ReviewCircuitBreakerAction::Allow,
            "review breaker must never block {surface:?}"
        );
    }

    let bug_action = adjudicate_bug_close(BugCloseAdjudicationFacts {
        target_kind: BugCloseTargetKind::Closed,
        discard: false,
        has_active_tickets: true,
        has_live_tasks: true,
        has_verified_delivery_after_reopen: false,
        has_unverified_code_delivery: true,
        has_explicit_resolution: false,
    })
    .expect("bug close adjudication");
    assert_eq!(bug_action, BugCloseAdjudicationAction::AllowVerifiedClose);

    assert_eq!(
        evaluate_parent_close_open_verified_bug_gate(ParentCloseOpenVerifiedBugFacts {
            is_self_close: true,
            outcome_is_succeeded: true,
            is_user_facing_root: true,
            has_open_verified_child_bugs: true,
        }),
        ParentCloseOpenVerifiedBugAction::WarnOpenVerifiedBugs
    );

    assert!(evaluate_task_close_ticket_conservation_table(TaskCloseTicketConservationFacts {
        outcome_is_succeeded: true,
        is_self_shared_main_session: true,
        has_unsettled_unlinked_inbound_ticket: true,
        active_ticket_id: Some("tkt-1"),
    })
    .is_ok());
}

#[test]
fn dangerous_host_commands_remain_hard_blocked() {
    assert!(
        detect_dangerous_shell_command("rm -rf /").is_some(),
        "dangerous host command `rm -rf /` MUST remain hard-blocked"
    );
    assert!(
        detect_dangerous_shell_command("mkfs.ext4 /dev/sda1").is_some(),
        "dangerous host command `mkfs.ext4` MUST remain hard-blocked"
    );
}

