use ha_operators::subjects::s5_close_turn_execution_plan::{
    build_board_lost_wakeup_catchup_spec_pure, s5_turn_end_post_commit_plan,
    DEFAULT_CLOSE_TURN_EXECUTION_POLICY_TABLE,
};
use ha_operators::subjects::s5_turn_settlement::{
    s5_ownership_return_settlement, should_retain_warm_context,
};
use ha_operators::subjects::s6_intake_settlement::{
    evaluate_intake_repair_need, plan_session_slash, s6_intake_settlement, SessionSlashContext,
    SessionSlashPlanRequest,
};
use ha_operators::intake_op::{ExplicitIntakeDecision, IntakeFailure, IntakeParseResult};
use ha_types::{
    default_explicit_agent_for_project, ChatSlashCommandKind, JournalEntry,
};
use pipeline_runtime::ontology::CompositeChip;
use std::collections::BTreeMap;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2k_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s6_escalation_intake/s6_intake_settlement.rs",
        "src/subjects/s5_turn_settlement/s5_close_turn_execution_plan.rs",
        "src/subjects/s5_turn_settlement/mod.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2k_intake_slash_and_repair_behaviour_preserved() {
    let exp = default_explicit_agent_for_project("proj-z2k");
    let entry = JournalEntry {
        seq: 1,
        ts: "2026-12-21T00:00:00Z".into(),
        kind: "chat.message".into(),
        data: BTreeMap::from([
            ("role".into(), serde_json::json!("user")),
            ("content".into(), serde_json::json!("继续推进")),
        ]),
    };
    let ctx = SessionSlashContext {
        chat_history: std::slice::from_ref(&entry),
        all_tasks: &[],
        shared_main_tasks: &[],
        agent_is_busy: false,
    };
    let compact = plan_session_slash(
        &ctx,
        SessionSlashPlanRequest {
            agent_key: exp,
            kind: ChatSlashCommandKind::Compact,
            args: "聚焦收口".into(),
            candidate_session_id: "sess-z2k".into(),
        },
    )
    .expect("compact plan");
    assert_eq!(compact.0.response_json["decision"]["compactedCount"], 1);

    let parsed = IntakeParseResult {
        decision: ExplicitIntakeDecision::Rejected(IntakeFailure::InvalidDecision),
        session_title: None,
    };
    assert!(evaluate_intake_repair_need(None, &parsed, &Default::default()).is_some());
    assert_eq!(s6_intake_settlement().inspect().graph.id, "S6IntakeSettlement");
}

#[test]
fn z2k_close_turn_catchup_and_topology_preserved() {
    let spec = build_board_lost_wakeup_catchup_spec_pure(
        &DEFAULT_CLOSE_TURN_EXECUTION_POLICY_TABLE,
        "task-1",
        3,
        &[5, 9],
    )
    .expect("catchup spec");
    assert_eq!(spec.0, 9);
    assert_eq!(spec.3, "swarm-board-catchup:task-1:9");
    assert!(build_board_lost_wakeup_catchup_spec_pure(
        &DEFAULT_CLOSE_TURN_EXECUTION_POLICY_TABLE,
        "task-1",
        3,
        &[],
    )
    .is_none());
    assert_eq!(
        s5_turn_end_post_commit_plan().inspect().graph.id,
        "S5TurnEndPostCommitPlan"
    );
}

#[test]
fn z2k_turn_settlement_warm_context_and_topology_preserved() {
    assert!(should_retain_warm_context(true, false, false));
    assert!(!should_retain_warm_context(false, false, false));
    assert_eq!(
        s5_ownership_return_settlement().inspect().graph.id,
        "S5OwnershipReturnSettlement"
    );
}
