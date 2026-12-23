use ha_operators::subjects::s11_runtime_projection_plan::{
    s11_session_rollback_and_rerun_plan, ts_is_at_or_after_cutoff,
};
use ha_operators::subjects::s5_stream_step_adjudicator::{
    resolve_stream_stat_project_id_pure, s5_stream_step_output_adjudicator,
};
use ha_operators::subjects::s5_turn_context_plan::{
    has_unconsumed_midturn_input_pure, legacy_inbox_notice_pure,
};
use ha_operators::subjects::s9_edge_channels::{
    s9_cluster_route, s9_qqbot_inbound, ClusterRouteRequest,
    DEFAULT_S9_CLUSTER_ROUTE_POLICY_TABLE,
};
use ha_types::{MessageRole, ModelMessage};
use pipeline_runtime::ontology::CompositeChip;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2m_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s5_turn_context_plan/helpers.rs",
        "src/subjects/s5_turn_settlement/s5_stream_step_adjudicator.rs",
        "src/subjects/s11_projection/s11_runtime_projection_plan/session_rollback.rs",
        "src/subjects/s9_edge_channels.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2m_turn_helper_and_rollback_paths_preserved() {
    assert_eq!(
        resolve_stream_stat_project_id_pure("proj-alpha:explicit", Some("fallback")),
        "proj-alpha"
    );
    assert!(ts_is_at_or_after_cutoff(
        "2026-12-21T00:00:02Z",
        "2026-12-21T00:00:00Z"
    ));
    assert!(has_unconsumed_midturn_input_pure(&[], false) == false);
    let plain = ModelMessage {
        role: MessageRole::User,
        content: "hello".into(),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    };
    assert!(!legacy_inbox_notice_pure(&plain));
}

#[test]
fn z2m_chip_topologies_and_cluster_route_preserved() {
    assert_eq!(
        s9_qqbot_inbound().inspect().graph.id,
        "S9QqbotInbound"
    );
    assert_eq!(s9_cluster_route().inspect().graph.id, "S9ClusterRoute");
    assert_eq!(
        s11_session_rollback_and_rerun_plan().inspect().graph.id,
        "S11SessionRollbackAndRerunPlan"
    );
    assert_eq!(
        s5_stream_step_output_adjudicator().inspect().graph.id,
        "S5StreamStepOutputAdjudicator"
    );
    let plan = s9_cluster_route()
        .run(
            &DEFAULT_S9_CLUSTER_ROUTE_POLICY_TABLE,
            ClusterRouteRequest {
                local_node_id: "mac-studio".into(),
                target_node_id: "homewrt".into(),
                topic: "dispatch".into(),
                endpoint_url: Some("http://homewrt:4444".into()),
                peer_known: true,
                peer_online: true,
                require_known_peer: true,
                durable_outbox_on_offline: false,
            },
        )
        .expect("cluster route plan");
    assert_eq!(plan.route.target_node_id(), "homewrt");
    assert!(plan.peer_known);
}
