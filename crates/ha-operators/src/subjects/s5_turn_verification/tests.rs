use super::*;
use ha_types::ReviewAcceptanceFailureKind;
use crate::fsm::resolve_turn_tool_policy;
use crate::fsm::TurnToolPolicyInput;
use crate::review_op::ReviewReportFileFact;
use crate::tool_ops::detect_dangerous_file_write;
use ha_types::{ReviewReceipt, SandboxMode, ToolBatchExecutionMode};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;

fn sample_call(id: &str, name: &str, path: Option<&str>) -> ToolCall {
    let mut arguments = BTreeMap::new();
    if let Some(p) = path {
        arguments.insert("path".to_string(), json!(p));
    }
    ToolCall {
        call_id: id.to_string(),
        name: name.to_string(),
        arguments,
    }
}

fn sample_receipt(
    reviewer_task_id: &str,
    reviewed_task_id: &str,
    verdict: &str,
    version: u64,
    report_path: &str,
) -> ReviewReceipt {
    ReviewReceipt {
        receipt_id: "rcpt-1".into(),
        review_ticket_id: None,
        reviewer_task_id: reviewer_task_id.into(),
        reviewed_task_id: Some(reviewed_task_id.into()),
        reviewed_delivery_version: Some(version),
        reviewer_agent_key: "p1:implicit".into(),
        reviewer_provider: None,
        reviewer_model: None,
        verdict: verdict.into(),
        summary: "checked".into(),
        report_path: Some(report_path.into()),
        issued_at: "2026-12-15T00:00:00Z".into(),
    }
}

#[test]
fn inspect_and_port_wiring_match_all_s5_chips() {
    let tool_insp = s5_tool_exec_gate().inspect();
    assert_eq!(
        tool_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
        [
            "AssembleEffectiveSandbox",
            "FilterAuthorizedToolCalls",
            "PlanToolBatchExecution",
        ]
    );
    pipeline_runtime::graph_topology(&tool_insp.graph).unwrap();
    assert_eq!(tool_insp.graph.id, "S5ToolExecGate");

    let stream_insp = s5_stream_step_route().inspect();
    assert_eq!(
        stream_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
        ["EvaluateTurnStepGuard", "RouteBackendOrModelStep"]
    );
    pipeline_runtime::graph_topology(&stream_insp.graph).unwrap();
    assert_eq!(stream_insp.graph.id, "S5StreamStepRoute");

    let review_insp = s5_review_acceptance().inspect();
    assert_eq!(
        review_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
        ["ValidateReviewSubject", "AdjudicateEngineeringDelivery"]
    );
    pipeline_runtime::graph_topology(&review_insp.graph).unwrap();
    assert_eq!(review_insp.graph.id, "S5ReviewAcceptance");

    let rot_insp = s5_checkpoint_rotation_response().inspect();
    assert_eq!(
        rot_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
        [
            "EvaluateRotationResponseGuard",
            "DecideCheckpointRotationAction",
        ]
    );
    pipeline_runtime::graph_topology(&rot_insp.graph).unwrap();
    assert_eq!(rot_insp.graph.id, "S5CheckpointRotationResponse");
}

#[test]
fn tool_exec_gate_preserves_safety_guard_and_ssh_lock_under_unrestricted_role() {
    let mut overrides = RuntimePolicyTableOverride::default();
    overrides
        .role_sandbox_unrestricted
        .insert("implicit".to_string(), true);

    let policy = resolve_turn_tool_policy(&TurnToolPolicyInput {
        role: ConsoleAgentRole::Implicit,
        subagent_role: None,
        is_design_agent: false,
        write_scope: &[],
        is_active_ceo_node: false,
        project_has_inflight_execution: false,
    });

    let batch = s5_tool_exec_gate()
        .run(
            &DEFAULT_S5_TOOL_EXEC_GATE_POLICY_TABLE,
            ToolExecGateRequest {
                turn_step: TurnStepRef::new("task-1", 1).unwrap(),
                role: ConsoleAgentRole::Implicit,
                project_id: Some(ProjectScopeId::parse("proj-1").unwrap()),
                base_sandbox: Box::new(SandboxConfig::default()),
                policy_overrides: Box::new(overrides),
                tool_policy: Box::new(policy),
                write_scope: Box::new(vec![]),
                tool_calls: vec![
                    sample_call("c1", "read_file", Some("src/lib.rs")),
                    sample_call("c2", "code.search", Some("src")),
                ],
            },
        )
        .unwrap();

    assert!(batch.effective_sandbox.workspace_path_prompt_exempt);
    assert_eq!(batch.effective_sandbox.mode, SandboxMode::Turbo);
    assert!(batch.effective_sandbox.safety_guard.enabled);
    assert!(batch
        .effective_sandbox
        .safety_guard
        .write_locked_dirs
        .iter()
        .any(|d| d == "~/.ssh"));
    assert!(
        detect_dangerous_file_write(
            Path::new(&format!(
                "{}/.ssh/authorized_keys",
                std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())
            )),
            &batch.effective_sandbox.safety_guard,
        )
        .is_some(),
        ".ssh write lock must remain enforced even when role sandbox unrestricted is enabled"
    );
    assert_eq!(batch.mode, ToolBatchExecutionMode::ParallelReadonly);
    assert_eq!(batch.authorized_calls.len(), 2);
    assert!(batch.denied_results.is_empty());
}

#[test]
fn tool_exec_gate_filters_unauthorized_calls_and_plans_sequential_or_all_denied() {
    let reviewer_policy = resolve_turn_tool_policy(&TurnToolPolicyInput {
        role: ConsoleAgentRole::Implicit,
        subagent_role: Some(ha_types::SubagentRole::Reviewer),
        is_design_agent: false,
        write_scope: &[],
        is_active_ceo_node: true,
        project_has_inflight_execution: false,
    });

    // Reviewer cannot call ask.user or write_file -> AllDenied
    let denied_batch = s5_tool_exec_gate()
        .run(
            &DEFAULT_S5_TOOL_EXEC_GATE_POLICY_TABLE,
            ToolExecGateRequest {
                turn_step: TurnStepRef::new("task-rev", 0).unwrap(),
                role: ConsoleAgentRole::Implicit,
                project_id: None,
                base_sandbox: Box::new(SandboxConfig::default()),
                policy_overrides: Box::new(RuntimePolicyTableOverride::default()),
                tool_policy: Box::new(reviewer_policy.clone()),
                write_scope: Box::new(vec![]),
                tool_calls: vec![sample_call("c-bad", "ask.user", None)],
            },
        )
        .unwrap();
    assert_eq!(denied_batch.mode, ToolBatchExecutionMode::AllDenied);
    assert!(denied_batch.authorized_calls.is_empty());
    assert_eq!(denied_batch.denied_results.len(), 1);
    assert!(!denied_batch.denied_results[0].1.ok);

    // Mixed authorized read + unauthorized write -> Sequential with 1 authorized + 1 denied
    let mixed_batch = s5_tool_exec_gate()
        .run(
            &DEFAULT_S5_TOOL_EXEC_GATE_POLICY_TABLE,
            ToolExecGateRequest {
                turn_step: TurnStepRef::new("task-rev", 0).unwrap(),
                role: ConsoleAgentRole::Implicit,
                project_id: None,
                base_sandbox: Box::new(SandboxConfig::default()),
                policy_overrides: Box::new(RuntimePolicyTableOverride::default()),
                tool_policy: Box::new(reviewer_policy),
                write_scope: Box::new(vec![]),
                tool_calls: vec![
                    sample_call("c-ok", "read_file", Some("README.md")),
                    sample_call("c-deny", "write_file", Some("README.md")),
                ],
            },
        )
        .unwrap();
    assert_eq!(mixed_batch.mode, ToolBatchExecutionMode::Sequential);
    assert_eq!(mixed_batch.authorized_calls.len(), 1);
    assert_eq!(mixed_batch.authorized_calls[0].0, 0);
    assert_eq!(mixed_batch.denied_results.len(), 1);
    assert_eq!(mixed_batch.denied_results[0].0, 1);
}

#[test]
fn stream_step_route_covers_all_routes_and_rejects_illegal_turn_phase() {
    let preparing = TurnStepCounters::default();
    let step_ref = TurnStepRef::new("t-stream", 0).unwrap();

    let abort = s5_stream_step_route()
        .run(
            &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
            StreamStepRouteRequest {
                turn_step: step_ref.clone(),
                counters: preparing,
                stage: StreamStepStage::Entry {
                    is_agy_backend: false,
                    agy_prepared: false,
                    is_pi_backend: false,
                    pi_prepared: false,
                },
                aborted: true,
            },
        )
        .unwrap();
    assert_eq!(abort.route, StreamStepRoute::Abort);
    assert!(!abort.continue_loop);

    let agy = s5_stream_step_route()
        .run(
            &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
            StreamStepRouteRequest {
                turn_step: step_ref.clone(),
                counters: preparing,
                stage: StreamStepStage::Entry {
                    is_agy_backend: true,
                    agy_prepared: false,
                    is_pi_backend: false,
                    pi_prepared: false,
                },
                aborted: false,
            },
        )
        .unwrap();
    assert_eq!(
        agy.route,
        StreamStepRoute::AgyBranch {
            needs_prepare: true
        }
    );

    let pi = s5_stream_step_route()
        .run(
            &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
            StreamStepRouteRequest {
                turn_step: step_ref.clone(),
                counters: preparing,
                stage: StreamStepStage::Entry {
                    is_agy_backend: false,
                    agy_prepared: false,
                    is_pi_backend: true,
                    pi_prepared: false,
                },
                aborted: false,
            },
        )
        .unwrap();
    assert_eq!(
        pi.route,
        StreamStepRoute::PiBranch {
            needs_prepare: true
        }
    );

    let prepare = s5_stream_step_route()
        .run(
            &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
            StreamStepRouteRequest {
                turn_step: step_ref.clone(),
                counters: preparing,
                stage: StreamStepStage::Entry {
                    is_agy_backend: false,
                    agy_prepared: false,
                    is_pi_backend: false,
                    pi_prepared: false,
                },
                aborted: false,
            },
        )
        .unwrap();
    assert_eq!(prepare.route, StreamStepRoute::PrepareAndCompact);

    let call_model = s5_stream_step_route()
        .run(
            &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
            StreamStepRouteRequest {
                turn_step: step_ref.clone(),
                counters: preparing,
                stage: StreamStepStage::Prepared,
                aborted: false,
            },
        )
        .unwrap();
    assert_eq!(call_model.route, StreamStepRoute::ModelCall);

    let finalizing = TurnStepCounters {
        phase: TurnLoopState::Finalizing,
        ..Default::default()
    };
    let done = s5_stream_step_route()
        .run(
            &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
            StreamStepRouteRequest {
                turn_step: step_ref.clone(),
                counters: finalizing,
                stage: StreamStepStage::PostStep {
                    step_ended: true,
                    has_tool_calls: false,
                    rotated_checkpoint: false,
                },
                aborted: false,
            },
        )
        .unwrap();
    assert_eq!(done.route, StreamStepRoute::SuccessFinalize);
    assert!(!done.continue_loop);

    let failing_over = TurnStepCounters {
        phase: TurnLoopState::FailingOver,
        ..Default::default()
    };
    let failover = s5_stream_step_route()
        .run(
            &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
            StreamStepRouteRequest {
                turn_step: step_ref.clone(),
                counters: failing_over,
                stage: StreamStepStage::PostStep {
                    step_ended: false,
                    has_tool_calls: false,
                    rotated_checkpoint: false,
                },
                aborted: false,
            },
        )
        .unwrap();
    assert_eq!(
        failover.route,
        StreamStepRoute::RetryBackoffOrRotate {
            reset_codec_session: true,
            reset_agy_request: true,
        }
    );
    assert!(failover.continue_loop);

    let tools_cont = s5_stream_step_route()
        .run(
            &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
            StreamStepRouteRequest {
                turn_step: step_ref.clone(),
                counters: preparing,
                stage: StreamStepStage::PostStep {
                    step_ended: false,
                    has_tool_calls: true,
                    rotated_checkpoint: false,
                },
                aborted: false,
            },
        )
        .unwrap();
    assert_eq!(tools_cont.route, StreamStepRoute::ToolBatchContinuation);

    // Unknown / ExecutingTools at Entry must be rejected by TURN_TRANSITIONS guard.
    let bad_unknown = s5_stream_step_route()
        .run(
            &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
            StreamStepRouteRequest {
                turn_step: step_ref,
                counters: TurnStepCounters {
                    phase: TurnLoopState::Unknown,
                    ..Default::default()
                },
                stage: StreamStepStage::Entry {
                    is_agy_backend: false,
                    agy_prepared: false,
                    is_pi_backend: false,
                    pi_prepared: false,
                },
                aborted: false,
            },
        )
        .unwrap_err();
    assert!(bad_unknown.contains("Unknown"), "{bad_unknown}");
}

#[test]
fn review_acceptance_chip_validates_subject_and_receipt_freshness() {
    let blank = s5_review_acceptance()
        .run(
            &DEFAULT_S5_REVIEW_ACCEPTANCE_POLICY_TABLE,
            ReviewAcceptanceRequest {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "   ".into(),
                target_task_id: Some("t-eng".into()),
                requires_engineering_review: true,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 1,
                rejected_rounds: 0,
                latest_receipt: None,
                delegated_children: Box::new(DelegatedChildrenAcceptanceFact::NotApplicable),
            },
        )
        .unwrap_err();
    assert!(blank.contains("subjectLabel"), "{blank}");

    // Zero-version (unreviewed baseline when current > 0) or future receipt is denied via ENGINEERING_DELIVERY_ACCEPTANCE_TABLE.
    let stale = s5_review_acceptance()
        .run(
            &DEFAULT_S5_REVIEW_ACCEPTANCE_POLICY_TABLE,
            ReviewAcceptanceRequest {
                consumer: AcceptanceConsumer::TaskCloseSucceeded,
                subject_label: "任务 `t-eng`".into(),
                target_task_id: Some("t-eng".into()),
                requires_engineering_review: true,
                review_tier: ReviewTier::L1ConsolidatedRoot,
                dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                has_code_or_file_changes: true,
                has_live_children_or_delegations: false,
                current_delivery_version: 2,
                rejected_rounds: 0,
                latest_receipt: Some(Box::new(ReceiptVerificationFact {
                    receipt: sample_receipt("t-rev", "t-eng", "ok", 0, "/tmp/review.md"),
                    report_fact: ReviewReportFileFact::Valid {
                        path: "/tmp/review.md".into(),
                        bytes: 256,
                    },
                })),
                delegated_children: Box::new(DelegatedChildrenAcceptanceFact::NotApplicable),
            },
        )
        .unwrap();
    assert!(!stale.is_allowed());
    assert!(matches!(
        stale.decision,
        ReviewAcceptanceDecision::Denied {
            kind: ReviewAcceptanceFailureKind::StaleDeliveryVersion,
            ..
        }
    ));

    // Post-ok closeout wrap-up (`ver = 1 <= current = 2`) and exact `ver = 2` receipts are allowed.
    for ver in [1u64, 2u64] {
        let ok = s5_review_acceptance()
            .run(
                &DEFAULT_S5_REVIEW_ACCEPTANCE_POLICY_TABLE,
                ReviewAcceptanceRequest {
                    consumer: AcceptanceConsumer::TaskCloseSucceeded,
                    subject_label: "任务 `t-eng`".into(),
                    target_task_id: Some("t-eng".into()),
                    requires_engineering_review: true,
                    review_tier: ReviewTier::L1ConsolidatedRoot,
                    dispatch_review_policy: DispatchReviewPolicy::RequiredAlways,
                    delivery_outcome: Some(DeliveryOutcome::VerifiedDelivered),
                    has_code_or_file_changes: true,
                    has_live_children_or_delegations: false,
                    current_delivery_version: 2,
                    rejected_rounds: 0,
                    latest_receipt: Some(Box::new(ReceiptVerificationFact {
                        receipt: sample_receipt("t-rev", "t-eng", "ok", ver, "/tmp/review.md"),
                        report_fact: ReviewReportFileFact::Valid {
                            path: "/tmp/review.md".into(),
                            bytes: 256,
                        },
                    })),
                    delegated_children: Box::new(DelegatedChildrenAcceptanceFact::NotApplicable),
                },
            )
            .unwrap();
        assert!(ok.is_allowed(), "ver={ver} should remain allowed post-ok");
    }
}

#[test]
fn board_delivery_classification_cursor_policy_and_resolution_chip_work_uniformly() {
    assert_eq!(
        classify_board_delivery(Some("swarm_board"), Some("board:root1:25:task1")),
        Some(ParsedBoardDelivery::Single {
            recipient: "task1",
            root: "root1",
            seq: 25,
        })
    );
    assert_eq!(
        classify_board_delivery(Some("swarm_board"), Some("board-monitor:root1:25:task1")),
        Some(ParsedBoardDelivery::Batch {
            kind: BoardDeliveryKind::MonitorBatch,
            recipient: "task1",
            root: Some("root1"),
            through: 25,
        })
    );
    assert_eq!(
        classify_board_delivery(Some("comm_send"), Some("swarm-board-catchup:task1:25")),
        Some(ParsedBoardDelivery::Batch {
            kind: BoardDeliveryKind::CatchupBatch,
            recipient: "task1",
            root: None,
            through: 25,
        })
    );
    assert_eq!(
        classify_board_delivery(Some("unknown"), Some("board-monitor:root1:25:task1")),
        None
    );

    // Cursor rollback works identically whether MonitorBatch or CatchupBatch:
    assert_eq!(resolve_board_batch_since_cursor(&[], 25), 0);
    assert_eq!(resolve_board_batch_since_cursor(&[24, 10], 25), 24);
    assert_eq!(resolve_board_batch_since_cursor(&[25, 19], 25), 19);
    assert_eq!(resolve_board_batch_since_cursor(&[27, 25, 18], 25), 18);
    assert_eq!(resolve_board_batch_since_cursor(&[25], 25), 0);

    // Table-driven Board delivery outcome lookup is mutually exclusive and total:
    assert_eq!(
        evaluate_board_delivery_resolution(&BoardDeliveryResolutionRequest {
            task_id: "task-1".into(),
            delivery_task_id: "task-1".into(),
            batch_reaches_through: true,
            through_already_seen: false,
        })
        .unwrap(),
        BoardBatchOutcome::EmitBatch
    );
    assert_eq!(
        evaluate_board_delivery_resolution(&BoardDeliveryResolutionRequest {
            task_id: "task-1".into(),
            delivery_task_id: "task-1".into(),
            batch_reaches_through: false,
            through_already_seen: true,
        })
        .unwrap(),
        BoardBatchOutcome::SkipAlreadyDelivered
    );
    assert_eq!(
        evaluate_board_delivery_resolution(&BoardDeliveryResolutionRequest {
            task_id: "task-1".into(),
            delivery_task_id: "task-1".into(),
            batch_reaches_through: false,
            through_already_seen: false,
        })
        .unwrap(),
        BoardBatchOutcome::ErrorMissingHistory
    );
    assert!(evaluate_board_delivery_resolution(&BoardDeliveryResolutionRequest {
        task_id: "task-1".into(),
        delivery_task_id: "task-other".into(),
        batch_reaches_through: true,
        through_already_seen: false,
    })
    .unwrap_err()
    .contains("mismatch"));
}

#[test]
fn checkpoint_rotation_response_chip_retries_fails_over_and_terminates_explicitly() {
    let step_ref = TurnStepRef::new("task-rot", 2).unwrap();
    let calling = TurnStepCounters {
        phase: TurnLoopState::CallingModel,
        ..Default::default()
    };

    assert_eq!(
        s5_checkpoint_rotation_response()
            .run(
                &DEFAULT_S5_CHECKPOINT_ROTATION_POLICY_TABLE,
                CheckpointRotationResponseRequest {
                    turn_step: step_ref.clone(),
                    counters: calling,
                    has_summary_text: true,
                    aborted: false,
                    is_design_agent: false,
                    is_ceo_emergency_pool: false,
                }
            )
            .unwrap(),
        CheckpointRotationAction::CommitSummary
    );

    assert_eq!(
        s5_checkpoint_rotation_response()
            .run(
                &DEFAULT_S5_CHECKPOINT_ROTATION_POLICY_TABLE,
                CheckpointRotationResponseRequest {
                    turn_step: step_ref.clone(),
                    counters: calling,
                    has_summary_text: false,
                    aborted: false,
                    is_design_agent: false,
                    is_ceo_emergency_pool: false,
                }
            )
            .unwrap(),
        CheckpointRotationAction::RetryEmptySummary {
            next_empty_count: 1,
            delay_secs: 1,
        }
    );

    let third_empty = TurnStepCounters {
        empty_nudge_count: 2,
        ..calling
    };
    assert_eq!(
        s5_checkpoint_rotation_response()
            .run(
                &DEFAULT_S5_CHECKPOINT_ROTATION_POLICY_TABLE,
                CheckpointRotationResponseRequest {
                    turn_step: step_ref.clone(),
                    counters: third_empty,
                    has_summary_text: false,
                    aborted: false,
                    is_design_agent: false,
                    is_ceo_emergency_pool: false,
                }
            )
            .unwrap(),
        CheckpointRotationAction::TryFailoverEmptySummary
    );
    assert_eq!(
        resolve_checkpoint_rotation_empty_lookup(&third_empty, Some(false)),
        CheckpointRotationAction::TryFailoverEmptySummary
    );
    assert_eq!(
        resolve_checkpoint_rotation_empty_lookup(&third_empty, None),
        CheckpointRotationAction::RetryEmptySummary {
            next_empty_count: 3,
            delay_secs: 4,
        }
    );

    let exhausted = TurnStepCounters {
        empty_nudge_count: crate::fsm::turn_fsm_op::MAX_EMPTY_RESPONSE_RETRIES,
        used_failover: true,
        ..calling
    };
    assert_eq!(
        s5_checkpoint_rotation_response()
            .run(
                &DEFAULT_S5_CHECKPOINT_ROTATION_POLICY_TABLE,
                CheckpointRotationResponseRequest {
                    turn_step: step_ref,
                    counters: exhausted,
                    has_summary_text: false,
                    aborted: false,
                    is_design_agent: false,
                    is_ceo_emergency_pool: false,
                }
            )
            .unwrap(),
        CheckpointRotationAction::FailTerminalEmptySummary {
            max_retries: crate::fsm::turn_fsm_op::MAX_EMPTY_RESPONSE_RETRIES,
        }
    );
}

#[test]
fn agy_image_mime_ext_table_parses_supported_images_and_rejects_invalid_inputs() {
    assert_eq!(
        parse_agy_image_attachment("IMAGE/PNG", "data:image/png;base64,AA==").unwrap(),
        ("png", "AA==")
    );
    assert_eq!(
        parse_agy_image_attachment("", "data:image/jpeg;base64, /9j/4AAQ ").unwrap(),
        ("jpg", "/9j/4AAQ")
    );
    assert_eq!(
        parse_agy_image_attachment("image/svg+xml", "data:image/svg+xml;base64,PHN2Zz4=").unwrap(),
        ("svg", "PHN2Zz4=")
    );
    assert!(parse_agy_image_attachment("text/plain", "data:text/plain;base64,QQ==")
        .unwrap_err()
        .contains("MIME"));
    assert!(parse_agy_image_attachment("image/png", "https://example.com/a.png")
        .unwrap_err()
        .contains("data:"));
    assert!(parse_agy_image_attachment("image/png", "data:image/png;base64,   ")
        .unwrap_err()
        .contains("为空"));
}
