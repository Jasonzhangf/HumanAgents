use ha_operators::subjects::s5_turn_verification::{
    agy_attachment::parse_agy_image_attachment,
    board_delivery::{
        evaluate_board_delivery_resolution, BoardBatchOutcome, BoardDeliveryResolutionRequest,
    },
    checkpoint_rotation::s5_checkpoint_rotation_response,
    review_acceptance::s5_review_acceptance,
    review_tier::s5_review_tier_plan,
    stream_step_route::s5_stream_step_route,
    tool_exec_gate::s5_tool_exec_gate,
};
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn whitebox_s5_turn_verification_chips_are_split_into_owned_submodules() {
    for (id, insp) in [
        ("S5ToolExecGate", s5_tool_exec_gate().inspect()),
        ("S5StreamStepRoute", s5_stream_step_route().inspect()),
        ("S5ReviewAcceptance", s5_review_acceptance().inspect()),
        (
            "S5CheckpointRotationResponse",
            s5_checkpoint_rotation_response().inspect(),
        ),
        ("S5ReviewTierPlan", s5_review_tier_plan().inspect()),
    ] {
        assert_eq!(insp.graph.id, id);
        pipeline_runtime::graph_topology(&insp.graph).unwrap();
    }

    let (_, payload) = parse_agy_image_attachment(
        "image/png",
        "data:image/png;base64,aGVsbG8=",
    )
    .unwrap();
    assert_eq!(payload, "aGVsbG8=");
    let outcome = evaluate_board_delivery_resolution(&BoardDeliveryResolutionRequest {
        task_id: "t1".into(),
        delivery_task_id: "t1".into(),
        batch_reaches_through: true,
        through_already_seen: false,
    })
    .unwrap();
    assert_eq!(outcome, BoardBatchOutcome::EmitBatch);
}
