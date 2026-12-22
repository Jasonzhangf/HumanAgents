//! Whitebox tests for built-in Layer-2 cold CUA tools (`BUG-2026-1222-BUILTIN-CUA-TOOLS`).

use ha_config::{
    authorized_tools_for_mask, builtin_skill_entries, lookup_op_contract, routed_skills_for_agent,
    tool_display_row, RoleSurfaceMask, ToolGroupId,
};
use ha_types::{ConsoleAgentRole, SubagentRole};

const CUA_TOOLS: &[&str] = &["cua.op", "cua.batch", "cua.reset"];

#[test]
fn cua_tools_are_layer2_cold_edge_ops_with_display_rows() {
    for name in CUA_TOOLS {
        let contract = lookup_op_contract(name).unwrap_or_else(|| panic!("missing contract for {name}"));
        assert_eq!(contract.group, ToolGroupId::Edge, "{name} must belong to ToolGroupId::Edge");
        assert_eq!(
            contract.hot_roles,
            RoleSurfaceMask::NONE,
            "{name} must be Layer-2 cold only (hot_roles == NONE)"
        );
        assert!(tool_display_row(name).is_some(), "{name} must have a TOOL_DISPLAY_TABLE row");
    }
}

#[test]
fn cua_tools_and_skill_are_restricted_to_execution_roles_only() {
    for mask in [
        RoleSurfaceMask::SUB_WORKER,
        RoleSurfaceMask::TECH_MASTER,
        RoleSurfaceMask::SUB_TECH_MASTER,
    ] {
        let tools = authorized_tools_for_mask(mask);
        for name in CUA_TOOLS {
            assert!(tools.contains(name), "mask {mask:?} must allow {name}");
        }
    }

    for mask in [
        RoleSurfaceMask::CEO,
        RoleSurfaceMask::EXPLICIT,
        RoleSurfaceMask::IMPLICIT,
        RoleSurfaceMask::MEMORY,
        RoleSurfaceMask::SUB_REVIEWER,
        RoleSurfaceMask::SUB_AUDITOR,
        RoleSurfaceMask::AUDITOR,
        RoleSurfaceMask::PATROL,
        RoleSurfaceMask::DESIGN_AUTHOR,
        RoleSurfaceMask::DESIGN_READONLY,
    ] {
        let tools = authorized_tools_for_mask(mask);
        for name in CUA_TOOLS {
            assert!(!tools.contains(name), "mask {mask:?} must NOT allow {name}");
        }
    }

    for (role, sub) in [
        (ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)),
        (ConsoleAgentRole::TechMaster, None),
        (ConsoleAgentRole::Implicit, Some(SubagentRole::TechMaster)),
    ] {
        let routed = routed_skills_for_agent(role, sub).expect("routed skills");
        assert!(routed.contains(&"cua"), "({role:?}, {sub:?}) must route `cua` skill");
    }

    for (role, sub) in [
        (ConsoleAgentRole::Ceo, None),
        (ConsoleAgentRole::Explicit, None),
        (ConsoleAgentRole::Implicit, None),
        (ConsoleAgentRole::Implicit, Some(SubagentRole::Reviewer)),
        (ConsoleAgentRole::Auditor, None),
        (ConsoleAgentRole::Patrol, None),
        (ConsoleAgentRole::Memory, None),
    ] {
        let routed = routed_skills_for_agent(role, sub).expect("routed skills");
        assert!(!routed.contains(&"cua"), "({role:?}, {sub:?}) must NOT route `cua` skill");
    }

    let skill = builtin_skill_entries()
        .iter()
        .find(|(name, _)| *name == "cua")
        .map(|(_, body)| *body)
        .expect("builtin `cua` skill must be registered");
    assert!(skill.contains("cua.op") && skill.contains("cua.batch") && skill.contains("cua.reset"));
    assert!(!skill.contains("mcp.call"), "builtin `cua` skill must not direct agents to mcp.call");
}
