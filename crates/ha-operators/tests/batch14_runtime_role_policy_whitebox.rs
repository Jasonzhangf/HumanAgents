use ha_operators::runtime_policy_tables::{
    parse_patrol_schedule_kind, resolve_swarm_role_display_label,
};
use ha_types::{ConsoleAgentRole, PatrolScheduleKind, SubagentRole};

#[test]
fn batch14_swarm_role_display_labels_are_table_driven() {
    assert_eq!(resolve_swarm_role_display_label(ConsoleAgentRole::Ceo, None), "leader");
    assert_eq!(resolve_swarm_role_display_label(ConsoleAgentRole::Explicit, None), "leader");
    assert_eq!(resolve_swarm_role_display_label(ConsoleAgentRole::Implicit, None), "lead");
    assert_eq!(resolve_swarm_role_display_label(ConsoleAgentRole::Patrol, None), "patrol");
    assert_eq!(resolve_swarm_role_display_label(ConsoleAgentRole::Memory, None), "memory");
    assert_eq!(resolve_swarm_role_display_label(ConsoleAgentRole::Auditor, None), "auditor");
    assert_eq!(resolve_swarm_role_display_label(ConsoleAgentRole::TechMaster, None), "tech_master");

    assert_eq!(
        resolve_swarm_role_display_label(ConsoleAgentRole::Ceo, Some(SubagentRole::Worker)),
        "worker"
    );
    assert_eq!(
        resolve_swarm_role_display_label(ConsoleAgentRole::Explicit, Some(SubagentRole::Reviewer)),
        "reviewer"
    );
    assert_eq!(
        resolve_swarm_role_display_label(ConsoleAgentRole::Implicit, Some(SubagentRole::Auditor)),
        "auditor"
    );
    assert_eq!(
        resolve_swarm_role_display_label(ConsoleAgentRole::Memory, Some(SubagentRole::TechMaster)),
        "tech_master"
    );
}

#[test]
fn batch14_patrol_schedule_kind_alias_table_preserves_legacy_parse() {
    assert_eq!(parse_patrol_schedule_kind("daily"), PatrolScheduleKind::Daily);
    assert_eq!(parse_patrol_schedule_kind(" CRON "), PatrolScheduleKind::Daily);
    assert_eq!(parse_patrol_schedule_kind("fixed_time"), PatrolScheduleKind::Daily);
    assert_eq!(parse_patrol_schedule_kind("interval"), PatrolScheduleKind::Interval);
    assert_eq!(parse_patrol_schedule_kind("unknown"), PatrolScheduleKind::Interval);
    assert_eq!(parse_patrol_schedule_kind(""), PatrolScheduleKind::Interval);
}