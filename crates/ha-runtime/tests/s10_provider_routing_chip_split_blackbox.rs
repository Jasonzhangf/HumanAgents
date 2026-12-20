use ha_operators::subjects::s10_provider_routing::{
    congestion::s10_provider_congestion_feedback,
    failover::s10_provider_failover,
    select::s10_provider_select,
};
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn blackbox_s10_provider_routing_split_preserves_public_chip_wiring() {
    assert_eq!(s10_provider_select().inspect().graph.id, "S10ProviderSelect");
    assert_eq!(s10_provider_failover().inspect().graph.id, "S10ProviderFailover");
    assert_eq!(
        s10_provider_congestion_feedback().inspect().graph.id,
        "S10ProviderCongestionFeedback"
    );
}
