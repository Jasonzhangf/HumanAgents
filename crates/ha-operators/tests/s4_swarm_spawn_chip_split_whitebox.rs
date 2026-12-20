use ha_operators::review_op::{
    close_turn_report_file_fact_to_review, engineering_failure_kind_to_review_acceptance,
    review_acceptance_failure_kind_to_engineering, review_report_file_fact_to_close_turn,
    EngineeringAcceptanceFailureKind, ReviewReportFileFact,
};
use ha_operators::subjects::s4_swarm_spawn::{
    admitted_plan, breaker_lineage, classification_archive, policy, route_replay, types,
    s4_swarm_task_spawn,
};
use ha_types::{CloseTurnReportFileFact, ReviewAcceptanceFailureKind, SubagentRole};
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn whitebox_s4_swarm_spawn_is_split_into_owned_submodules_and_shared_mappings() {
    assert_eq!(policy::swarm_role_label_for(Some(SubagentRole::Worker)), "worker");
    let _ = (
        std::any::type_name::<types::SwarmSpawnContext<'static>>(),
        std::any::type_name::<route_replay::ResolvedSwarmRouteBody>(),
        std::any::type_name::<classification_archive::AdjudicatedSwarmArchiveBody>(),
        std::any::type_name::<breaker_lineage::EnrichedSwarmDirectiveBody>(),
        std::any::type_name::<admitted_plan::AdmittedSwarmSpawnPlan>(),
    );

    let insp = s4_swarm_task_spawn().inspect();
    assert_eq!(insp.graph.id, "S4SwarmTaskSpawn");
    pipeline_runtime::graph_topology(&insp.graph).unwrap();

    assert_eq!(
        engineering_failure_kind_to_review_acceptance(
            EngineeringAcceptanceFailureKind::StaleDeliveryVersion
        ),
        ReviewAcceptanceFailureKind::StaleDeliveryVersion
    );
    assert_eq!(
        review_acceptance_failure_kind_to_engineering(
            ReviewAcceptanceFailureKind::InvalidReportFile
        ),
        EngineeringAcceptanceFailureKind::InvalidReportFile
    );
    let close_fact = CloseTurnReportFileFact::TooShort { path: "a.md".into(), bytes: 0 };
    assert_eq!(
        close_turn_report_file_fact_to_review(close_fact),
        ReviewReportFileFact::TooShort { path: "a.md".into(), bytes: 0 }
    );
    let review_fact = ReviewReportFileFact::FileMissing { path: "b.md".into() };
    assert_eq!(
        review_report_file_fact_to_close_turn(review_fact),
        CloseTurnReportFileFact::FileMissing { path: "b.md".into() }
    );
}
