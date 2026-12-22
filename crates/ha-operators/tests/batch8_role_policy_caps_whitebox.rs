use ha_operators::fsm::{
    is_chat_surface_allowed, lookup_role_policy, RoleProfileId, SWARM_ROLE_POLICY_TABLE,
};
use ha_types::ConsoleAgentRole;

#[test]
fn batch8_chat_and_patrol_capabilities_are_owned_by_role_policy_table() {
    assert!(is_chat_surface_allowed(ConsoleAgentRole::Ceo, true));
    assert!(!is_chat_surface_allowed(ConsoleAgentRole::Ceo, false));
    assert!(is_chat_surface_allowed(ConsoleAgentRole::Explicit, false));
    assert!(is_chat_surface_allowed(ConsoleAgentRole::Auditor, false));
    assert!(is_chat_surface_allowed(ConsoleAgentRole::TechMaster, false));
    for role in [
        ConsoleAgentRole::Implicit,
        ConsoleAgentRole::Memory,
        ConsoleAgentRole::Patrol,
    ] {
        assert!(!is_chat_surface_allowed(role, false));
    }

    assert!(
        lookup_role_policy(ConsoleAgentRole::Ceo, None, false)
            .can_manage_all_patrol_jobs
    );
    assert!(
        lookup_role_policy(ConsoleAgentRole::Patrol, None, false)
            .can_manage_all_patrol_jobs
    );
    assert!(
        !lookup_role_policy(ConsoleAgentRole::Explicit, None, false)
            .can_manage_all_patrol_jobs
    );
    assert!(
        !lookup_role_policy(ConsoleAgentRole::TechMaster, None, false)
            .can_manage_all_patrol_jobs
    );

    let chat_profiles: Vec<RoleProfileId> = SWARM_ROLE_POLICY_TABLE
        .iter()
        .filter(|row| row.scope.chat_surface_allowed)
        .map(|row| row.profile)
        .collect();
    assert_eq!(
        chat_profiles,
        vec![
            RoleProfileId::Ceo,
            RoleProfileId::Explicit,
            RoleProfileId::AuditorRole,
            RoleProfileId::TechMasterRole,
        ]
    );

    let patrol_profiles: Vec<RoleProfileId> = SWARM_ROLE_POLICY_TABLE
        .iter()
        .filter(|row| row.scope.can_manage_all_patrol_jobs)
        .map(|row| row.profile)
        .collect();
    assert_eq!(patrol_profiles, vec![RoleProfileId::Ceo, RoleProfileId::Patrol]);
}