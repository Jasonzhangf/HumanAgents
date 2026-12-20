use ha_operators::subjects::s6_escalation_intake::{
    approval_resolution::s6_approval_resolution_plan,
    escalation_triage::s6_escalation_triage,
    inbox_intake::s6_inbox_intake,
};
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn blackbox_s6_escalation_intake_split_preserves_public_chip_wiring() {
    assert_eq!(s6_escalation_triage().inspect().graph.id, "S6EscalationTriage");
    assert_eq!(s6_inbox_intake().inspect().graph.id, "S6InboxIntake");
    assert_eq!(
        s6_approval_resolution_plan().inspect().graph.id,
        "S6ApprovalResolutionPlan"
    );
}
