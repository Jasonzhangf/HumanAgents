use super::*;

/// Pure frozen static system prompt composer following strict KV-cache prefix layering:
///   1. Compile-time frozen `role_prompt` AT BYTE 0 (shared invariant prefix across roles & projects;
///      zero host-disk churn can ever invalidate byte 0!)
///   2. Global cwd-independent instructions (`Global AGENTS.md` + role-routed `Available Skills`)
///   3. Project/workspace-specific trailing block (`Project AGENTS.md` + `Workspace Skills`)
/// Role-routed static system prompt request: filters built-in `"humanagent"` skills
/// strictly to `routed_skills` declared in `PROMPT_ROLE_COMPOSITION_TABLE`, eliminating ~600-1000
/// tokens of irrelevant skill descriptions per leaf Worker/Planner/Reviewer/Auditor call while
/// keeping byte-0 prefix stability.
pub struct StaticPromptAssembleRequest<'a> {
    pub role_id: &'a str,
    pub role_prompt: &'a str,
    pub raw_scan: &'a RawWorkspaceInstructionsScan,
    pub routed_skills: Option<&'a [&'a str]>,
}

pub(crate) struct RoleWorkspaceBreakdownPort<'a> {
    role_prompt: &'a str,
    breakdown: WorkspaceInstructionsBreakdown,
    inject_local_browser_env: bool,
    local_browser_caps: &'a LocalBrowserCapabilities,
}

pub(crate) struct ResolvedRoleInstructionPort<'a> {
    role_prompt: &'a str,
    breakdown: WorkspaceInstructionsBreakdown,
}

#[derive(Debug, Clone, Copy)]
pub struct WorkspaceInstructionPolicyTable {
    pub rows: &'static [RoleWorkspaceInstructionPolicyRow],
    pub skill_admission_rows: &'static [SkillScopeAdmissionRule],
    pub browser_strategy_table: LocalBrowserStrategyTable,
}

pub const DEFAULT_WORKSPACE_INSTRUCTION_POLICY_TABLE: WorkspaceInstructionPolicyTable =
    WorkspaceInstructionPolicyTable {
        rows: ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
        skill_admission_rows: SKILL_SCOPE_ADMISSION_TABLE,
        browser_strategy_table: DEFAULT_LOCAL_BROWSER_STRATEGY_TABLE,
    };

pub(crate) fn select_role_workspace_breakdown<'a>(
    table: &WorkspaceInstructionPolicyTable,
    req: StaticPromptAssembleRequest<'a>,
) -> Result<RoleWorkspaceBreakdownPort<'a>, String> {
    let (breakdown, inject_local_browser_env) = select_role_workspace_breakdown_only(
        table.rows,
        table.skill_admission_rows,
        req.role_id,
        req.raw_scan,
        req.routed_skills,
    )?;
    Ok(RoleWorkspaceBreakdownPort {
        role_prompt: req.role_prompt,
        breakdown,
        inject_local_browser_env,
        local_browser_caps: &req.raw_scan.local_browser_caps,
    })
}

pub(crate) fn resolve_local_browser_env_chip<'a>(
    table: &WorkspaceInstructionPolicyTable,
    mut port: RoleWorkspaceBreakdownPort<'a>,
) -> Result<ResolvedRoleInstructionPort<'a>, String> {
    if port.inject_local_browser_env {
        let resolved = resolve_local_browser_strategy_with_table(
            &table.browser_strategy_table,
            port.local_browser_caps,
        )?;
        port.breakdown.local_browser_env = Some(resolved.rendered_section);
    }
    Ok(ResolvedRoleInstructionPort {
        role_prompt: port.role_prompt,
        breakdown: port.breakdown,
    })
}

pub(crate) fn render_static_system_prompt_blocks<'a>(
    _table: &WorkspaceInstructionPolicyTable,
    resolved: ResolvedRoleInstructionPort<'a>,
) -> Result<String, String> {
    let bd = resolved.breakdown;
    let role_prompt = resolved.role_prompt;
    let mut global_parts: Vec<String> = Vec::new();
    let mut project_parts: Vec<String> = Vec::new();

    let mut injected_precedence = false;
    let precedence_block = "## Workspace Instructions Precedence\nBuilt-in role boundaries above strictly override appended AGENTS.md rules below.";
    for a in &bd.agents_md {
        let block = format!("## {}\n{}", a.scope, a.content);
        if a.scope == "Project AGENTS.md" {
            if !injected_precedence {
                project_parts.push(precedence_block.to_string());
                injected_precedence = true;
            }
            project_parts.push(block);
        } else {
            if !injected_precedence {
                global_parts.push(precedence_block.to_string());
                injected_precedence = true;
            }
            global_parts.push(block);
        }
    }

    let global_skills: Vec<String> = bd
        .skills
        .iter()
        .filter(|s| s.scope != "workspace")
        .map(|s| format!("- {}: {} — `{}`", s.name, s.description, s.path))
        .collect();
    if !global_skills.is_empty() {
        global_parts.push(format!(
            "## Available Skills (load via read_file only when the current step needs them)\n{}",
            global_skills.join("\n")
        ));
    }
    if let Some(browser_env) = bd.local_browser_env.filter(|s| !s.trim().is_empty()) {
        global_parts.push(browser_env);
    }

    let workspace_skills: Vec<String> = bd
        .skills
        .iter()
        .filter(|s| s.scope == "workspace")
        .map(|s| format!("- {}: {} — `{}`", s.name, s.description, s.path))
        .collect();
    if !workspace_skills.is_empty() {
        project_parts.push(format!("## Workspace Skills\n{}", workspace_skills.join("\n")));
    }

    let global_mcp = crate::mcp_op::render_static_mcp_catalog_lines(&bd.mcp_servers, false, 32);
    if !global_mcp.is_empty() {
        project_parts.push(format!(
            "## Available MCP Servers (inspect via tool.call(\"mcp.list_tools\", {{\"server\":\"...\"}}) and invoke via tool.call(\"mcp.call\", ...) only when needed)\n{}",
            global_mcp.join("\n")
        ));
    }
    let workspace_mcp = crate::mcp_op::render_static_mcp_catalog_lines(&bd.mcp_servers, true, 32);
    if !workspace_mcp.is_empty() {
        project_parts.push(format!(
            "## Workspace MCP Servers\n{}",
            workspace_mcp.join("\n")
        ));
    }

    let mut parts: Vec<String> = Vec::new();
    let role_trimmed = role_prompt.trim();
    if !role_trimmed.is_empty() {
        parts.push(role_trimmed.to_string());
    }
    if !global_parts.is_empty() {
        parts.push(global_parts.join("\n\n"));
    }
    if !project_parts.is_empty() {
        parts.push(project_parts.join("\n\n"));
    }
    Ok(parts.join("\n\n"))
}

/// 3-stage compile-time wired static system prompt assembly chip (`S5StaticSystemPromptPlan`).
#[appsdk_chip_compiler::compile_chips(typed)]
pub fn s5_static_system_prompt_plan<'a>() -> impl pipeline_runtime::ontology::CompositeChip<WorkspaceInstructionPolicyTable, StaticPromptAssembleRequest<'a>, String, > {
    use pipeline_runtime::ontology::{Chip, Effect, StaticChain};
    StaticChain::bind_chips(
        "S5StaticSystemPromptPlan",
        "static_prompt_assemble_request",
        "assembled_static_system_prompt",
        [
            Chip::new(
                "SelectRoleWorkspaceBreakdown",
                "static_prompt_assemble_request",
                "role_workspace_breakdown_port",
                Effect::Pure,
                select_role_workspace_breakdown,
            ),
            Chip::new(
                "ResolveLocalBrowserEnv",
                "role_workspace_breakdown_port",
                "resolved_role_instruction_port",
                Effect::Pure,
                resolve_local_browser_env_chip,
            ),
            Chip::new(
                "RenderStaticSystemPromptBlocks",
                "resolved_role_instruction_port",
                "assembled_static_system_prompt",
                Effect::Pure,
                render_static_system_prompt_blocks,
            ),
        ],
    )
}

pub fn assemble_static_system_prompt_from_scan(
    role_id: &str,
    role_prompt: &str,
    raw_scan: &RawWorkspaceInstructionsScan,
    routed_skills: Option<&[&str]>,
) -> Result<String, String> {
    use pipeline_runtime::ontology::CompositeChip;
    s5_static_system_prompt_plan().run(
        &DEFAULT_WORKSPACE_INSTRUCTION_POLICY_TABLE,
        StaticPromptAssembleRequest {
            role_id,
            role_prompt,
            raw_scan,
            routed_skills,
        },
    )
}

pub fn assemble_static_system_prompt_for_role_id(
    role_id: &str,
    role_prompt: &str,
    workspace_cwd: Option<&str>,
    routed_skills: Option<&[&str]>,
) -> String {
    let raw_scan = scan_workspace_instructions_from_disk(workspace_cwd);
    assemble_static_system_prompt_from_scan(role_id, role_prompt, &raw_scan, routed_skills)
        .expect("S5StaticSystemPromptPlan is infallible over static policy rows")
}
