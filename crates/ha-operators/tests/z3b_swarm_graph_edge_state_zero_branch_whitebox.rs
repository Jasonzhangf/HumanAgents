use ha_operators::browser_bridge_op::BrowserControlMode;
use ha_operators::cli_backend_op::{
    classify_cli_error_message, parse_cli_endpoint_marker, CliErrorMarkerRow,
    SHARED_CLI_NON_RETRYABLE_ERROR_MARKER_TABLE,
};
use ha_operators::fsm::{
    evaluate_browser_arbitrator_transition, evaluate_gateway_lifecycle_transition,
    evaluate_patrol_event_transition, BrowserArbitratorOp, BrowserArbitratorState,
    GatewayLifecycleOp, GatewayLifecycleState, PatrolEventOp, PatrolEventState,
};
use ha_operators::project_center_op::{
    evaluate_hybrid_board_handoff, evaluate_graph_local_dep_status, evaluate_graph_tree_global_status,
    HybridBoardHandoffAction, HybridHandoffActorRole, HybridReviewVerdict, GraphLocalDepStatus,
    GraphLocalDepStatusFacts, GraphSocketState, GraphTreeGlobalStatus, GraphTreeGlobalStatusFacts,
    is_upstream_dependency_failure_error_code,
};
use ha_types::SubagentRole;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z3b_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s11_project_center/project_center_op/swarm_handoff.rs",
        "src/subjects/s11_project_center/project_center_op/graph_status.rs",
        "src/fsm/edge_state_fsm_op.rs",
        "src/cli_backend_op.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z3b_swarm_handoff_and_graph_status_preserved() {
    assert_eq!(
        HybridHandoffActorRole::from_subagent_role(Some(SubagentRole::Worker)),
        HybridHandoffActorRole::Worker
    );
    assert_eq!(
        HybridHandoffActorRole::from_subagent_role(Some(SubagentRole::Reviewer)),
        HybridHandoffActorRole::Reviewer
    );
    assert_eq!(
        HybridHandoffActorRole::from_subagent_role(None),
        HybridHandoffActorRole::Other
    );
    assert_eq!(HybridReviewVerdict::from_opt(Some(" OK ")), HybridReviewVerdict::Ok);
    assert_eq!(
        HybridReviewVerdict::from_opt(Some("rejected")),
        HybridReviewVerdict::Rejected
    );
    assert_eq!(HybridReviewVerdict::from_opt(None), HybridReviewVerdict::None);
    assert_eq!(HybridBoardHandoffAction::NotApplicable.as_str(), "not_applicable");
    assert_eq!(HybridBoardHandoffAction::WakeLeader.as_str(), "wake_leader");
    let action = evaluate_hybrid_board_handoff(ha_operators::project_center_op::HybridBoardHandoffFacts {
        actor_role: HybridHandoffActorRole::Reviewer,
        outcome_succeeded: true,
        delivery_outcome_pending_review: false,
        review_verdict: HybridReviewVerdict::Ok,
        rejection_breaker_tripped: false,
    })
    .unwrap();
    assert_eq!(action, HybridBoardHandoffAction::WakeLeader);

    assert_eq!(GraphTreeGlobalStatus::CriticalBlocked.as_str(), "critical_blocked");
    assert_eq!(GraphTreeGlobalStatus::Stopped.as_str(), "stopped");
    assert_eq!(GraphLocalDepStatus::NoDependencies.as_str(), "no_dependencies");
    assert_eq!(GraphLocalDepStatus::AllSatisfied.as_str(), "all_satisfied");
    assert_eq!(GraphSocketState::None.as_str(), "none");
    assert_eq!(GraphSocketState::TreeLink.as_str(), "tree_link");
    assert_eq!(
        evaluate_graph_tree_global_status(GraphTreeGlobalStatusFacts {
            has_dead_nodes: false,
            has_waiting_nodes: false,
            has_review_nodes: false,
            has_active_nodes: false,
            all_succeeded: true,
        })
        .unwrap()
        .status,
        GraphTreeGlobalStatus::Completed
    );
    assert_eq!(
        evaluate_graph_local_dep_status(GraphLocalDepStatusFacts {
            has_upstream: false,
            has_dead_upstream: false,
            all_satisfied: true,
        })
        .unwrap()
        .status,
        GraphLocalDepStatus::NoDependencies
    );
    assert!(is_upstream_dependency_failure_error_code(
        "upstream_dependency_failed"
    ));
    assert!(!is_upstream_dependency_failure_error_code("other"));
}

#[test]
fn z3b_edge_state_and_cli_backend_behaviors_preserved() {
    assert_eq!(PatrolEventState::from_incoming(Some(" resolved ")), PatrolEventState::Ok);
    assert_eq!(PatrolEventState::parse_persisted("alert"), PatrolEventState::Alert);
    assert_eq!(PatrolEventState::parse_persisted("bogus"), PatrolEventState::Unknown);
    assert_eq!(PatrolEventState::Ok.as_str(), "ok");
    assert_eq!(PatrolEventState::Alert.to_op(), PatrolEventOp::ReportAlert);
    assert_eq!(
        evaluate_patrol_event_transition(PatrolEventState::Ok, PatrolEventOp::ReportAlert).unwrap(),
        PatrolEventState::Alert
    );
    assert_eq!(
        BrowserArbitratorState::from_parts(BrowserControlMode::AgentActive, false),
        BrowserArbitratorState::AgentIdle
    );
    assert_eq!(
        BrowserArbitratorState::from_parts(BrowserControlMode::AgentActive, true),
        BrowserArbitratorState::AgentInFlight
    );
    assert_eq!(
        BrowserArbitratorState::from_parts(BrowserControlMode::TakeoverPending, false),
        BrowserArbitratorState::HumanControl
    );
    assert_eq!(
        BrowserArbitratorState::from_parts(BrowserControlMode::TakeoverPending, true),
        BrowserArbitratorState::TakeoverPending
    );
    assert_eq!(
        BrowserArbitratorState::from_parts(BrowserControlMode::HumanControl, true),
        BrowserArbitratorState::HumanControl
    );
    let (_, gate) = evaluate_browser_arbitrator_transition(
        BrowserArbitratorState::AgentIdle,
        BrowserArbitratorOp::BeginAgentOp,
    )
    .unwrap();
    assert!(matches!(gate, ha_operators::browser_bridge_op::GateAction::LockObserveOnly));
    let gw_err = evaluate_gateway_lifecycle_transition(
        GatewayLifecycleState::Unknown,
        GatewayLifecycleOp::Start,
    )
    .unwrap_err();
    assert!(gw_err.contains("未知网关状态"));

    assert_eq!(
        parse_cli_endpoint_marker("pi", "pi://native?effort=high"),
        Some(("native".to_string(), Some("high".to_string())))
    );
    assert_eq!(
        parse_cli_endpoint_marker("pi", "pi://host"),
        Some(("humanagent".to_string(), None))
    );
    assert_eq!(parse_cli_endpoint_marker("pi", "http://host"), None);
    let abort_err = classify_cli_error_message(
        "any",
        true,
        &[],
        "non.retryable",
        "transient",
    );
    assert_eq!(abort_err.code, "task.aborted");
    assert!(!abort_err.retryable);
    let marker_err = classify_cli_error_message(
        "Invalid_API_Key here",
        false,
        &[],
        "non.retryable",
        "transient",
    );
    assert_eq!(marker_err.code, "non.retryable");
    assert!(!marker_err.retryable);
    let custom = [CliErrorMarkerRow {
        pattern: "CustomErr",
        case_insensitive_ascii: false,
    }];
    let custom_err = classify_cli_error_message(
        "CustomErr",
        false,
        &custom,
        "non.retryable",
        "transient",
    );
    assert_eq!(custom_err.code, "non.retryable");
    assert_eq!(SHARED_CLI_NON_RETRYABLE_ERROR_MARKER_TABLE.len(), 5);
}
