use ha_operators::subjects::s6_escalation_intake::{
    approval_resolution::s6_approval_resolution_plan,
    chat_intake_route::s6_chat_intake_route,
    concurrency::{
        evaluate_intake_concurrency_admission, IntakeConcurrencyAction, IntakeConcurrencyRequest,
    },
    escalation_triage::s6_escalation_triage,
    inbox_intake::s6_inbox_intake,
    intake_retry::plan_intake_retry,
};
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn whitebox_s6_escalation_intake_chips_are_split_into_owned_submodules() {
    for (id, insp) in [
        ("S6EscalationTriage", s6_escalation_triage().inspect()),
        ("S6InboxIntake", s6_inbox_intake().inspect()),
        ("S6ChatIntakeRoute", s6_chat_intake_route().inspect()),
        (
            "S6ApprovalResolutionPlan",
            s6_approval_resolution_plan().inspect(),
        ),
    ] {
        assert_eq!(insp.graph.id, id);
        pipeline_runtime::graph_topology(&insp.graph).unwrap();
    }

    let retry = plan_intake_retry("provider.first_response_timeout", 2);
    assert_eq!(retry.timeout_streak, 3);
    assert_eq!(
        evaluate_intake_concurrency_admission(IntakeConcurrencyRequest {
            is_slash_or_replay: false,
            has_same_agent_active_intake: false,
            requested_mode_is_steer: false,
        })
        .unwrap(),
        IntakeConcurrencyAction::AcquireExclusiveIntakeSlot
    );
}
