use ha_operators::subjects::s4_swarm_spawn::{
    admitted_plan, breaker_lineage, classification_archive, policy, route_replay, s4_swarm_task_spawn,
};
use ha_types::SubagentRole;
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn blackbox_s4_swarm_spawn_split_preserves_public_chip_wiring_and_policy() {
    let _ = (
        std::any::type_name::<route_replay::ResolvedSwarmRouteBody>(),
        std::any::type_name::<classification_archive::AdjudicatedSwarmArchiveBody>(),
        std::any::type_name::<breaker_lineage::EnrichedSwarmDirectiveBody>(),
        std::any::type_name::<admitted_plan::AdmittedSwarmSpawnPlan>(),
    );
    assert_eq!(policy::swarm_role_label_for(Some(SubagentRole::Reviewer)), "reviewer");
    assert_eq!(s4_swarm_task_spawn().inspect().graph.id, "S4SwarmTaskSpawn");
}
