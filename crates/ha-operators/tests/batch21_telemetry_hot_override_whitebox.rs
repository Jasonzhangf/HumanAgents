use ha_operators::context_op::telemetry::{telemetry_role_class_from_role, TelemetryRoleClass};
use ha_operators::fsm::HotOverrideKind;
use ha_operators::runtime_policy_tables::{
    hot_override_kind_dir_name, hot_override_kind_wire, parse_hot_override_kind,
};
use ha_types::{ConsoleAgentRole, SubagentRole};

#[test]
fn batch21_telemetry_role_class_mapping_is_table_driven() {
    assert_eq!(telemetry_role_class_from_role(ConsoleAgentRole::Implicit), TelemetryRoleClass::Implicit);
    assert_eq!(telemetry_role_class_from_role(ConsoleAgentRole::Ceo), TelemetryRoleClass::UserFacing);
    assert_eq!(telemetry_role_class_from_role(ConsoleAgentRole::Explicit), TelemetryRoleClass::UserFacing);
    assert_eq!(telemetry_role_class_from_role(ConsoleAgentRole::Memory), TelemetryRoleClass::Leaf);
    assert_eq!(telemetry_role_class_from_role(ConsoleAgentRole::Patrol), TelemetryRoleClass::Leaf);
    assert_eq!(telemetry_role_class_from_role(ConsoleAgentRole::Auditor), TelemetryRoleClass::Leaf);
    assert_eq!(telemetry_role_class_from_role(ConsoleAgentRole::TechMaster), TelemetryRoleClass::Leaf);

    assert_eq!(
        TelemetryRoleClass::from_role(ConsoleAgentRole::Ceo, Some(SubagentRole::Worker)),
        TelemetryRoleClass::Leaf
    );
    assert_eq!(
        TelemetryRoleClass::from_role(ConsoleAgentRole::Implicit, None),
        TelemetryRoleClass::Implicit
    );
}

#[test]
fn batch21_hot_override_kind_metadata_is_table_driven() {
    assert_eq!(HotOverrideKind::Skill.as_str(), "skill");
    assert_eq!(HotOverrideKind::Prompt.as_str(), "prompt");
    assert_eq!(HotOverrideKind::Tool.as_str(), "tool");
    assert_eq!(hot_override_kind_wire(HotOverrideKind::Skill), "skill");

    assert_eq!(HotOverrideKind::Skill.dir_name(), "skills");
    assert_eq!(HotOverrideKind::Prompt.dir_name(), "prompts");
    assert_eq!(HotOverrideKind::Tool.dir_name(), "tools");
    assert_eq!(hot_override_kind_dir_name(HotOverrideKind::Tool), "tools");

    assert_eq!(HotOverrideKind::parse(" Skills "), Some(HotOverrideKind::Skill));
    assert_eq!(parse_hot_override_kind("PROMPTS"), Some(HotOverrideKind::Prompt));
    assert_eq!(HotOverrideKind::parse("tools"), Some(HotOverrideKind::Tool));
    assert_eq!(HotOverrideKind::parse("unknown"), None);
}