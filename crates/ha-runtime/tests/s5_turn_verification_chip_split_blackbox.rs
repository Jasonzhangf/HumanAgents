use ha_operators::subjects::s5_turn_verification::{
    checkpoint_rotation::s5_checkpoint_rotation_response,
    review_acceptance::s5_review_acceptance,
    tool_exec_gate::s5_tool_exec_gate,
};
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn blackbox_s5_turn_verification_split_preserves_public_chip_wiring() {
    assert_eq!(s5_tool_exec_gate().inspect().graph.id, "S5ToolExecGate");
    assert_eq!(s5_review_acceptance().inspect().graph.id, "S5ReviewAcceptance");
    assert_eq!(
        s5_checkpoint_rotation_response().inspect().graph.id,
        "S5CheckpointRotationResponse"
    );
}
