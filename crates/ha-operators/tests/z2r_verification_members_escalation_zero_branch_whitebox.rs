use ha_operators::subjects::s4_execution::s4_task_mutation;
use ha_operators::subjects::s5_turn_verification::{admitted_review_to_verdict, s5_review_acceptance};
use ha_operators::subjects::s6_escalation_intake::s6_escalation_triage;
use ha_operators::subjects::s11_project_center::s11_member_dual_status;
use ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict;
use ha_types::{AdmittedReviewAcceptance, ReviewAcceptanceDecision, ReviewAcceptanceFailureKind};
use pipeline_runtime::ontology::CompositeChip;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2r_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s5_turn_verification/review_acceptance.rs",
        "src/subjects/s4_execution/mutation.rs",
        "src/subjects/s11_project_center/members.rs",
        "src/subjects/s6_escalation_intake/escalation_triage.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2r_chip_topologies_preserved() {
    assert_eq!(
        s5_review_acceptance().inspect().graph.id,
        "S5ReviewAcceptance"
    );
    assert_eq!(
        s4_task_mutation().inspect().graph.id,
        "S4TaskMutation"
    );
    assert_eq!(
        s11_member_dual_status().inspect().graph.id,
        "S11MemberDualStatus"
    );
    assert_eq!(
        s6_escalation_triage().inspect().graph.id,
        "S6EscalationTriage"
    );
}

#[test]
fn z2r_review_acceptance_denied_roundtrip_preserved() {
    let admitted = AdmittedReviewAcceptance {
        subject_label: "task-1".to_string(),
        target_task_id: Some("task-1".to_string()),
        delivery_outcome: None,
        current_delivery_version: 1,
        decision: ReviewAcceptanceDecision::Denied {
            kind: ReviewAcceptanceFailureKind::MissingReceipt,
            reason: "missing".to_string(),
        },
    };
    let verdict = admitted_review_to_verdict(&admitted);
    assert!(matches!(
        verdict,
        EngineeringDeliveryAcceptanceVerdict::Deny { .. }
    ));
}
