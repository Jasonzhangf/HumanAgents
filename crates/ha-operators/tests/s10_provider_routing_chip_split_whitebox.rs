use ha_operators::subjects::s10_provider_routing::{
    congestion::s10_provider_congestion_feedback,
    failover::s10_provider_failover,
    primary_turn::{
        evaluate_primary_turn_entry_policy, PrimaryTurnEntryAction, PrimaryTurnEntryRequest,
    },
    protocol::resolve_wire_protocol,
    select::s10_provider_select,
};
use ha_types::ProviderProtocol;
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn whitebox_s10_provider_routing_is_split_into_owned_submodules() {
    assert_eq!(
        resolve_wire_protocol(Some("codex-responses"), ProviderProtocol::Responses),
        ProviderProtocol::CodexResponses
    );
    assert_eq!(
        evaluate_primary_turn_entry_policy(PrimaryTurnEntryRequest {
            primary_resolved_ok: true,
            is_design_pinned: false,
        })
        .unwrap(),
        PrimaryTurnEntryAction::UseResolvedPrimary
    );
    for (id, insp) in [
        ("S10ProviderSelect", s10_provider_select().inspect()),
        ("S10ProviderFailover", s10_provider_failover().inspect()),
        (
            "S10ProviderCongestionFeedback",
            s10_provider_congestion_feedback().inspect(),
        ),
    ] {
        assert_eq!(insp.graph.id, id);
        pipeline_runtime::graph_topology(&insp.graph).unwrap();
    }
}
