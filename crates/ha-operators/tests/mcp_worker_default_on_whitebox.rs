//! Whitebox unit tests for role-scoped MCP default-ON policy (`BUG-2026-1222-MCP-WORKER-DEFAULT-ON`).

use ha_config::{authorized_tools_for_mask, routed_skills_for_agent, RoleSurfaceMask};
use ha_operators::context_op::workspace_instructions::{
    lookup_role_workspace_instruction_policy, ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
};
use ha_operators::fsm::RoleProfileId;
use ha_operators::mcp_op::{
    evaluate_mcp_role_task_scope_admission, resolve_effective_mcp_servers_for_role,
    resolve_mcp_role_access_policy, McpRoleAccessPolicy, MCP_ROLE_ACCESS_POLICY_TABLE,
};
use ha_types::{ConsoleAgentRole, SubagentRole};

const MCP_TOOLS: &[&str] = &[
    "mcp.list_servers",
    "mcp.list_tools",
    "mcp.call",
    "mcp.list_resources",
    "mcp.read_resource",
];

#[test]
fn mcp_role_access_policy_table_is_disjoint_and_exhaustive() {
    let expected = [
        (RoleProfileId::Ceo, McpRoleAccessPolicy::Denied),
        (RoleProfileId::Explicit, McpRoleAccessPolicy::Denied),
        (RoleProfileId::Implicit, McpRoleAccessPolicy::Denied),
        (RoleProfileId::Memory, McpRoleAccessPolicy::Denied),
        (RoleProfileId::Worker, McpRoleAccessPolicy::DefaultOnConfigured),
        (RoleProfileId::TechMasterRole, McpRoleAccessPolicy::DefaultOnConfigured),
        (RoleProfileId::TechMasterSubagent, McpRoleAccessPolicy::DefaultOnConfigured),
        (RoleProfileId::Patrol, McpRoleAccessPolicy::OptInOnly),
        (RoleProfileId::AuditorRole, McpRoleAccessPolicy::OptInOnly),
        (RoleProfileId::Reviewer, McpRoleAccessPolicy::OptInOnly),
        (RoleProfileId::AuditorSubagent, McpRoleAccessPolicy::OptInOnly),
        (RoleProfileId::DesignAuthor, McpRoleAccessPolicy::OptInOnly),
        (RoleProfileId::DesignReadOnly, McpRoleAccessPolicy::OptInOnly),
    ];
    assert_eq!(
        MCP_ROLE_ACCESS_POLICY_TABLE.len(),
        expected.len(),
        "MCP_ROLE_ACCESS_POLICY_TABLE must cover every RoleProfileId exactly once"
    );
    for (profile, want) in expected {
        let row = appsdk_table_engine::find_rule(MCP_ROLE_ACCESS_POLICY_TABLE, |r| {
            r.role_profile == profile
        })
        .expect("MCP_ROLE_ACCESS_POLICY_TABLE must be disjoint")
        .expect("every RoleProfileId must have a policy row");
        assert_eq!(row.policy, want, "policy mismatch for {profile:?}");
    }
}

#[test]
fn resolve_and_admit_mcp_servers_respect_role_policy() {
    let configured = vec!["ha_cua".to_string(), "ws_tool".to_string()];

    // Denied roles: never receive MCP even if task_enabled is populated.
    for (role, sub) in [
        (ConsoleAgentRole::Ceo, None),
        (ConsoleAgentRole::Explicit, None),
        (ConsoleAgentRole::Implicit, None),
        (ConsoleAgentRole::Memory, None),
    ] {
        let policy = resolve_mcp_role_access_policy(role, sub, false, false);
        assert_eq!(policy, McpRoleAccessPolicy::Denied);
        assert!(resolve_effective_mcp_servers_for_role(policy, &configured, &configured).is_empty());
        assert!(evaluate_mcp_role_task_scope_admission(policy, &configured, &configured, "ha_cua").is_err());
    }

    // DefaultOnConfigured roles: empty task_enabled admits all configured enabled servers, rejects unconfigured.
    for (role, sub) in [
        (ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)),
        (ConsoleAgentRole::TechMaster, None),
        (ConsoleAgentRole::Implicit, Some(SubagentRole::TechMaster)),
    ] {
        let policy = resolve_mcp_role_access_policy(role, sub, false, false);
        assert_eq!(policy, McpRoleAccessPolicy::DefaultOnConfigured);
        assert_eq!(
            resolve_effective_mcp_servers_for_role(policy, &[], &configured),
            vec!["ha_cua", "ws_tool"]
        );
        assert!(evaluate_mcp_role_task_scope_admission(policy, &[], &configured, "ha_cua").is_ok());
        assert!(evaluate_mcp_role_task_scope_admission(policy, &[], &configured, "unknown").is_err());
    }

    // OptInOnly roles: empty task_enabled denies; explicit selection admits only selected server.
    for (role, sub, is_design, has_ws) in [
        (ConsoleAgentRole::Patrol, None, false, false),
        (ConsoleAgentRole::Auditor, None, false, false),
        (ConsoleAgentRole::Implicit, Some(SubagentRole::Reviewer), false, false),
        (ConsoleAgentRole::Implicit, Some(SubagentRole::Auditor), false, false),
        (ConsoleAgentRole::Explicit, None, true, true),
        (ConsoleAgentRole::Explicit, None, true, false),
    ] {
        let policy = resolve_mcp_role_access_policy(role, sub, is_design, has_ws);
        assert_eq!(policy, McpRoleAccessPolicy::OptInOnly);
        assert!(resolve_effective_mcp_servers_for_role(policy, &[], &configured).is_empty());
        assert!(evaluate_mcp_role_task_scope_admission(policy, &[], &configured, "ha_cua").is_err());
        assert!(evaluate_mcp_role_task_scope_admission(
            policy,
            &["ha_cua".to_string()],
            &configured,
            "ha_cua",
        )
        .is_ok());
        assert!(evaluate_mcp_role_task_scope_admission(
            policy,
            &["ha_cua".to_string()],
            &configured,
            "ws_tool",
        )
        .is_err());
    }
}

#[test]
fn op_contract_skill_routing_and_workspace_policy_exclude_orchestrators_and_enable_workers() {
    for mask in [
        RoleSurfaceMask::CEO,
        RoleSurfaceMask::EXPLICIT,
        RoleSurfaceMask::IMPLICIT,
        RoleSurfaceMask::MEMORY,
    ] {
        let tools = authorized_tools_for_mask(mask);
        for t in MCP_TOOLS {
            assert!(!tools.contains(t), "mask {mask:?} must not expose {t}");
        }
    }

    for mask in [
        RoleSurfaceMask::SUB_WORKER,
        RoleSurfaceMask::TECH_MASTER,
        RoleSurfaceMask::SUB_TECH_MASTER,
        RoleSurfaceMask::SUB_REVIEWER,
    ] {
        let tools = authorized_tools_for_mask(mask);
        for t in MCP_TOOLS {
            assert!(tools.contains(t), "mask {mask:?} must expose {t}");
        }
    }

    for role in [
        ConsoleAgentRole::Ceo,
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Implicit,
    ] {
        let routed = routed_skills_for_agent(role, None).expect("routed skills");
        assert!(!routed.contains(&"mcp"), "{role:?} must not route `mcp` skill");
    }

    for (role, sub) in [
        (ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)),
        (ConsoleAgentRole::TechMaster, None),
        (ConsoleAgentRole::Implicit, Some(SubagentRole::TechMaster)),
    ] {
        let routed = routed_skills_for_agent(role, sub).expect("routed skills");
        assert!(routed.contains(&"mcp"), "({role:?}, {sub:?}) must route `mcp` skill");
    }

    for role_id in ["ceo", "explicit", "implicit"] {
        let row = lookup_role_workspace_instruction_policy(
            ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
            role_id,
        )
        .unwrap();
        assert!(!row.inject_mcp_catalog, "{role_id} must not inject MCP catalog");
        assert_eq!(row.max_mcp_servers, 0, "{role_id} max_mcp_servers must be 0");
    }

    for role_id in ["worker", "tech_master"] {
        let row = lookup_role_workspace_instruction_policy(
            ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
            role_id,
        )
        .unwrap();
        assert!(row.inject_mcp_catalog, "{role_id} must allow MCP catalog");
        assert!(row.max_mcp_servers > 0, "{role_id} max_mcp_servers must be > 0");
    }
}
