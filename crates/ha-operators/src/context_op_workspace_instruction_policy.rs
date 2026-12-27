// @evolution:slow-bedrock
/// Single-source-of-truth scanner for global/project `AGENTS.md` and `skills/*/SKILL.md`
/// used by both model prompt assembly (`load_workspace_instructions`) and `/api/debug/context`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleWorkspaceInstructionPolicyRow {
    pub role_id: &'static str,
    pub inject_global_agents_md: bool,
    pub inject_project_agents_md: bool,
    pub inject_local_browser_env: bool,
    pub agents_md_max_chars: usize,
    pub filter_global_skills_by_routed: bool,
    pub max_skills: usize,
    pub inject_mcp_catalog: bool,
    pub max_mcp_servers: usize,
}

/// Unbounded character limit sentinel for `AGENTS.md` injection (never truncate rule files).
pub const AGENTS_MD_UNBOUNDED_CHARS: usize = usize::MAX;
/// Unbounded skill count sentinel for admitted skills (never silently drop admitted skills).
pub const SKILLS_UNBOUNDED: usize = usize::MAX;

// @table:decisions object=WorkspaceInstructionPolicy kind=role_scoped_injection module=context_op
pub const ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE: &[RoleWorkspaceInstructionPolicyRow] = &[
    RoleWorkspaceInstructionPolicyRow {
        role_id: "ceo",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: AGENTS_MD_UNBOUNDED_CHARS,
        filter_global_skills_by_routed: false,
        max_skills: SKILLS_UNBOUNDED,
        inject_mcp_catalog: false,
        max_mcp_servers: 0,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "explicit",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: AGENTS_MD_UNBOUNDED_CHARS,
        filter_global_skills_by_routed: false,
        max_skills: SKILLS_UNBOUNDED,
        inject_mcp_catalog: false,
        max_mcp_servers: 0,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "implicit",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: AGENTS_MD_UNBOUNDED_CHARS,
        filter_global_skills_by_routed: false,
        max_skills: SKILLS_UNBOUNDED,
        inject_mcp_catalog: false,
        max_mcp_servers: 0,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "memory",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: AGENTS_MD_UNBOUNDED_CHARS,
        filter_global_skills_by_routed: false,
        max_skills: SKILLS_UNBOUNDED,
        inject_mcp_catalog: false,
        max_mcp_servers: 0,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "patrol",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: AGENTS_MD_UNBOUNDED_CHARS,
        filter_global_skills_by_routed: false,
        max_skills: SKILLS_UNBOUNDED,
        inject_mcp_catalog: true,
        max_mcp_servers: 16,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "auditor",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: AGENTS_MD_UNBOUNDED_CHARS,
        filter_global_skills_by_routed: false,
        max_skills: SKILLS_UNBOUNDED,
        inject_mcp_catalog: true,
        max_mcp_servers: 16,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "reviewer",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: AGENTS_MD_UNBOUNDED_CHARS,
        filter_global_skills_by_routed: false,
        max_skills: SKILLS_UNBOUNDED,
        inject_mcp_catalog: true,
        max_mcp_servers: 16,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "worker",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: AGENTS_MD_UNBOUNDED_CHARS,
        filter_global_skills_by_routed: false,
        max_skills: SKILLS_UNBOUNDED,
        inject_mcp_catalog: true,
        max_mcp_servers: 16,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "tech_master",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: AGENTS_MD_UNBOUNDED_CHARS,
        filter_global_skills_by_routed: false,
        max_skills: SKILLS_UNBOUNDED,
        inject_mcp_catalog: true,
        max_mcp_servers: 16,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: AGENTS_MD_UNBOUNDED_CHARS,
        filter_global_skills_by_routed: false,
        max_skills: SKILLS_UNBOUNDED,
        inject_mcp_catalog: true,
        max_mcp_servers: 16,
    },
];

// Compile-time invariant: every role must inject full Global & Project AGENTS.md without truncation,
// expose all non-builtin global skills without silent caps, and never statically inject host browser env.
const _: () = {
    let mut i = 0;
    while i < ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE.len() {
        let row = &ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE[i];
        assert!(
            row.inject_global_agents_md
                && row.inject_project_agents_md
                && row.agents_md_max_chars == AGENTS_MD_UNBOUNDED_CHARS
                && !row.filter_global_skills_by_routed
                && row.max_skills == SKILLS_UNBOUNDED
                && !row.inject_local_browser_env,
            "ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE must inject unbounded Global & Project AGENTS.md, keep global skills unfiltered/unbounded, and keep inject_local_browser_env=false"
        );
        i += 1;
    }
};

pub fn lookup_role_workspace_instruction_policy(
    table: &[RoleWorkspaceInstructionPolicyRow],
    role_id: &str,
) -> Result<RoleWorkspaceInstructionPolicyRow, String> {
    let key = role_id.trim();
    if let Some(row) = appsdk_table_engine::find_rule(table, |r| r.role_id == key)
        .map_err(|code| format!("ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE conflict: {code}"))?
    {
        return Ok(*row);
    }
    appsdk_table_engine::find_rule(table, |r| r.role_id.is_empty())
        .map_err(|code| format!("ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE conflict: {code}"))?
        .copied()
        .ok_or_else(|| "ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE_NO_MATCH".to_string())
}
