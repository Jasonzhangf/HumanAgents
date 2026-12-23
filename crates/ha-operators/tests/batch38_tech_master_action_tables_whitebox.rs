use ha_operators::tool_action_tables::{
    resolve_tech_master_evolution_inspect_action,
    resolve_tech_master_evolution_transition_action, TechMasterEvolutionInspectAction,
    TechMasterEvolutionTransitionAction,
};

#[test]
fn tech_master_evolution_action_tables_route_inspect_and_transition() {
    let status = resolve_tech_master_evolution_inspect_action("status").unwrap();
    assert_eq!(status.action, TechMasterEvolutionInspectAction::Status);
    assert_eq!(
        resolve_tech_master_evolution_inspect_action("history").unwrap().action,
        TechMasterEvolutionInspectAction::History
    );
    assert_eq!(
        resolve_tech_master_evolution_inspect_action("diff").unwrap().action,
        TechMasterEvolutionInspectAction::Diff
    );
    assert_eq!(
        resolve_tech_master_evolution_inspect_action("traces").unwrap().action,
        TechMasterEvolutionInspectAction::Traces
    );
    assert_eq!(
        resolve_tech_master_evolution_inspect_action("retrospectives").unwrap().action,
        TechMasterEvolutionInspectAction::Retrospectives
    );
    assert!(resolve_tech_master_evolution_inspect_action("bogus").is_err());

    assert_eq!(
        resolve_tech_master_evolution_transition_action("promote").unwrap().action,
        TechMasterEvolutionTransitionAction::Promote
    );
    assert_eq!(
        resolve_tech_master_evolution_transition_action("confirm").unwrap().action,
        TechMasterEvolutionTransitionAction::Confirm
    );
    assert_eq!(
        resolve_tech_master_evolution_transition_action("rollback").unwrap().action,
        TechMasterEvolutionTransitionAction::Rollback
    );
    assert!(resolve_tech_master_evolution_transition_action("bogus").is_err());
}
