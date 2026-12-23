use ha_operators::fsm::turn_tool_policy_op::{plan_tool_batch_execution, unwrap_meta_tool_call};
use ha_operators::fsm::{
    enabled_design_operations, evaluate_design_round_transition, evaluate_design_transition,
    DesignOp, DesignRoundOp,
};
use ha_operators::project_center_op::{extract_requirements_goal_from_doc, RequirementsDocFormat};
use ha_operators::review_op::{
    evaluate_review_circuit_breaker, format_review_circuit_breaker_error,
    has_valid_review_escalation_recipient, summarize_valid_review_round, LatestReviewVerdict,
    ReviewCircuitBreakerAction, ReviewCircuitBreakerFacts, ReviewCircuitBreakerSurface,
};
use ha_types::{DesignRoundStatus, DesignSessionStatus, ReviewReceipt, TaskSnapshot, ToolCall};

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

fn call(name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        call_id: "call-1".into(),
        name: name.into(),
        arguments: serde_json::from_value(arguments).expect("object arguments"),
    }
}

fn receipt(
    reviewer: &str,
    reviewed: Option<&str>,
    verdict: &str,
    version: Option<u64>,
) -> ReviewReceipt {
    ReviewReceipt {
        receipt_id: format!("rcpt-{reviewer}-{verdict}-{version:?}"),
        review_ticket_id: None,
        reviewer_task_id: reviewer.into(),
        reviewed_task_id: reviewed.map(str::to_string),
        reviewed_delivery_version: version,
        reviewer_agent_key: "proj:implicit".into(),
        reviewer_provider: None,
        reviewer_model: None,
        verdict: verdict.into(),
        summary: "whitebox".into(),
        report_path: Some("reports/review.md".into()),
        issued_at: "2026-12-21T00:00:00Z".into(),
    }
}

#[test]
fn z3c_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/fsm/design_fsm_op.rs",
        "src/fsm/turn_tool_policy_op.rs",
        "src/subjects/s5_turn_verification/review_op/circuit_breaker.rs",
        "src/subjects/s11_project_center/project_center_op/requirements_goal.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z3c_design_fsm_behavior_preserved() {
    assert_eq!(
        evaluate_design_transition(DesignSessionStatus::Ready, DesignOp::Start, false).unwrap(),
        DesignSessionStatus::Running
    );
    assert_eq!(
        evaluate_design_transition(DesignSessionStatus::Running, DesignOp::Approve, true).unwrap(),
        DesignSessionStatus::Approved
    );
    assert!(
        evaluate_design_transition(DesignSessionStatus::Running, DesignOp::Approve, false).is_err()
    );
    let ready_ops = enabled_design_operations(DesignSessionStatus::Ready, false);
    let start = ready_ops
        .iter()
        .find(|row| row.op == DesignOp::Start)
        .expect("start row");
    assert!(start.enabled);
    let approve = ready_ops
        .iter()
        .find(|row| row.op == DesignOp::Approve)
        .expect("approve row");
    assert!(!approve.enabled);
    assert!(approve
        .reason
        .as_deref()
        .is_some_and(|reason| reason.contains("草稿")));
    let pause = ready_ops
        .iter()
        .find(|row| row.op == DesignOp::Pause)
        .expect("pause row");
    assert!(!pause.enabled);
    assert_eq!(
        evaluate_design_round_transition(DesignRoundStatus::Authoring, DesignRoundOp::BeginReview)
            .unwrap(),
        DesignRoundStatus::Reviewing
    );
    let failed =
        evaluate_design_round_transition(DesignRoundStatus::Completed, DesignRoundOp::Fail)
            .unwrap_err();
    assert!(failed.contains("本轮已处于终态") || failed.contains("不可"));
}

#[test]
fn z3c_turn_tool_policy_meta_wrapper_and_batch_plan_preserved() {
    let passthrough = call("read_file", serde_json::json!({"path": "a"}));
    assert_eq!(
        unwrap_meta_tool_call(&passthrough).unwrap().name,
        "read_file"
    );
    let nested = call(
        "tool.call",
        serde_json::json!({"name": " read_file ", "arguments": {"path": "a.rs"}}),
    );
    let unwrapped = unwrap_meta_tool_call(&nested).unwrap();
    assert_eq!(unwrapped.name, "read_file");
    assert_eq!(
        unwrapped.arguments.get("path").and_then(|v| v.as_str()),
        Some("a.rs")
    );
    let empty = call(
        "tool.call",
        serde_json::json!({"name": "read_file", "arguments": null}),
    );
    assert!(unwrap_meta_tool_call(&empty).unwrap().arguments.is_empty());
    assert!(unwrap_meta_tool_call(&call("tool.call", serde_json::json!({}))).is_err());
    assert!(
        unwrap_meta_tool_call(&call("tool.call", serde_json::json!({"name": "tool.call"})))
            .is_err()
    );
    assert!(unwrap_meta_tool_call(&call(
        "tool.call",
        serde_json::json!({"name": "read_file", "arguments": [1, 2]})
    ))
    .is_err());
    assert_eq!(
        plan_tool_batch_execution(&[]).unwrap(),
        ha_types::ToolBatchExecutionMode::AllDenied
    );
    assert_eq!(
        plan_tool_batch_execution(&[(0, call("read_file", serde_json::json!({})))]).unwrap(),
        ha_types::ToolBatchExecutionMode::Sequential
    );
    let ok = plan_tool_batch_execution(&[
        (0, call("read_file", serde_json::json!({"path": "a"}))),
        (1, call("list_files", serde_json::json!({"path": "b"}))),
    ]);
    assert!(ok.is_ok());
}

#[test]
fn z3c_circuit_breaker_and_requirements_goal_preserved() {
    let receipts = vec![
        receipt("rev-1", Some("task-1"), "rejected", Some(1)),
        receipt("rev-2", Some("task-1"), "rejected", Some(2)),
        receipt("rev-3", Some("task-1"), "ok", Some(2)),
        receipt("task-1", Some("task-1"), "rejected", Some(3)),
    ];
    let summary = summarize_valid_review_round(&receipts, Some("task-1"));
    assert_eq!(summary.latest_valid_verdict, LatestReviewVerdict::Ok);
    assert_eq!(summary.latest_reviewed_delivery_version, Some(2));
    assert_eq!(summary.valid_rejection_count, 0);
    let facts = ReviewCircuitBreakerFacts {
        surface: ReviewCircuitBreakerSurface::DeliveryAcceptance,
        current_delivery_version: 3,
        latest_reviewed_delivery_version: Some(2),
        latest_valid_verdict: LatestReviewVerdict::Rejected,
        valid_rejection_count: 10,
        requires_engineering_review: true,
        subject_to_breaker: true,
        has_valid_escalation_recipient: false,
    };
    assert_eq!(
        evaluate_review_circuit_breaker(facts).unwrap(),
        ReviewCircuitBreakerAction::DenyDeliveryAcceptance
    );
    assert!(format_review_circuit_breaker_error(
        ReviewCircuitBreakerAction::BlockSubtaskAndEscalate,
        10
    )
    .contains("禁止继续自动重派"));
    assert!(format_review_circuit_breaker_error(ReviewCircuitBreakerAction::Allow, 0).is_empty());
    let snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": "task-1",
        "title": "t",
        "directive": "d",
        "ownerEpoch": 1,
        "status": "queued",
        "turnCount": 0,
        "createdAt": "2026-12-21T00:00:00Z",
        "updatedAt": "2026-12-21T00:00:00Z",
    }))
    .expect("snapshot");
    assert!(!has_valid_review_escalation_recipient(
        &snap,
        "proj:implicit",
        Some("user"),
        None
    ));

    assert_eq!(
        extract_requirements_goal_from_doc(
            RequirementsDocFormat::AppSdkJson,
            r#"{"goal":"Ship Z3C"}"#
        )
        .as_deref(),
        Some("Ship Z3C")
    );
    assert_eq!(
        extract_requirements_goal_from_doc(
            RequirementsDocFormat::AppSdkJson,
            r#"{"changes":[{"result":{"status":"active","text":"\nFirst active line\nsecond"}}]}"#
        )
        .as_deref(),
        Some("First active line")
    );
    assert_eq!(
        extract_requirements_goal_from_doc(RequirementsDocFormat::MarkdownHeading, "# Heading\n")
            .as_deref(),
        Some("Heading")
    );
}
