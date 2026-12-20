use ha_operators::subjects::s5_turn_context_plan::{
    prefix::s5_turn_context_prefix_and_resume_plan,
    tail::s5_turn_context_tail_projection_plan,
};
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn blackbox_s5_turn_context_split_preserves_public_chip_wiring() {
    assert_eq!(
        s5_turn_context_prefix_and_resume_plan().inspect().graph.id,
        "S5TurnContextPrefixAndResumePlan"
    );
    assert_eq!(
        s5_turn_context_tail_projection_plan().inspect().graph.id,
        "S5TurnContextTailProjectionPlan"
    );
}
