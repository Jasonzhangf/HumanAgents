use ha_operators::subjects::s11_runtime_projection_plan::resolve_projected_execution_phase_pure;
use ha_operators::subjects::s2_archive::s2_bug_create;
use ha_operators::subjects::s5_turn_verification::{
    s5_checkpoint_rotation_response, s5_stream_step_route,
};
use ha_types::SubagentRole;
use pipeline_runtime::ontology::CompositeChip;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2q_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s11_projection/s11_runtime_projection_plan/task_tree.rs",
        "src/subjects/s5_turn_verification/stream_step_route.rs",
        "src/subjects/s5_turn_verification/checkpoint_rotation.rs",
        "src/subjects/s2_archive.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2q_chip_topologies_preserved() {
    assert_eq!(
        s5_stream_step_route().inspect().graph.id,
        "S5StreamStepRoute"
    );
    assert_eq!(
        s5_checkpoint_rotation_response().inspect().graph.id,
        "S5CheckpointRotationResponse"
    );
    assert_eq!(s2_bug_create().inspect().graph.id, "S2BugCreate");
}

#[test]
fn z2q_projection_phase_priority_preserved() {
    assert_eq!(
        resolve_projected_execution_phase_pure(Some(SubagentRole::Reviewer), true, false, false, false, false, false),
        "reviewing"
    );
    assert_eq!(
        resolve_projected_execution_phase_pure(None, true, false, false, false, false, false),
        "auditing"
    );
    assert_eq!(
        resolve_projected_execution_phase_pure(None, false, false, true, false, false, false),
        "rework"
    );
    assert_eq!(
        resolve_projected_execution_phase_pure(None, false, false, false, false, false, false),
        "executing"
    );
}