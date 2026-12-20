use ha_operators::subjects::s5_turn_context_plan::{
    agy_context::s5_agy_context_preparation_plan,
    helpers::context_retry_error,
    policy::DEFAULT_TURN_CONTEXT_POLICY_TABLE,
    prefix::s5_turn_context_prefix_and_resume_plan,
    rotation_commit::s5_checkpoint_rotation_commit_plan,
    step_budget::s5_step_context_budget_plan,
    tail::s5_turn_context_tail_projection_plan,
};
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn whitebox_s5_turn_context_chips_are_split_into_owned_submodules() {
    for (id, insp) in [
        (
            "S5TurnContextPrefixAndResumePlan",
            s5_turn_context_prefix_and_resume_plan().inspect(),
        ),
        (
            "S5TurnContextTailProjectionPlan",
            s5_turn_context_tail_projection_plan().inspect(),
        ),
        (
            "S5StepContextBudgetPlan",
            s5_step_context_budget_plan().inspect(),
        ),
        (
            "S5AgyContextPreparationPlan",
            s5_agy_context_preparation_plan().inspect(),
        ),
        (
            "S5CheckpointRotationCommitPlan",
            s5_checkpoint_rotation_commit_plan().inspect(),
        ),
    ] {
        assert_eq!(insp.graph.id, id);
        pipeline_runtime::graph_topology(&insp.graph).unwrap();
    }

    assert_eq!(DEFAULT_TURN_CONTEXT_POLICY_TABLE.auxiliary_excerpt_ladder[0], 8192);
    assert!(context_retry_error("context_overflow", "budget").message.contains("budget"));
}
