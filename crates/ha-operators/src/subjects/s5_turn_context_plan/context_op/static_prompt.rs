// @chip:circuit-pure
use pipeline_runtime::operators::mux;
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
    let resolved_section: Option<String> = mux::mux2_lazy(
        port.inject_local_browser_env,
        (&table.browser_strategy_table, port.local_browser_caps),
        |(strategy_table, caps)| {
            resolve_local_browser_strategy_with_table(strategy_table, caps)
                .map(|resolved| Some(resolved.rendered_section))
        },
        |_| Ok(None),
    )?;
    port.breakdown.local_browser_env = resolved_section;
    Ok(ResolvedRoleInstructionPort {
        role_prompt: port.role_prompt,
        breakdown: port.breakdown,
    })
}

pub(crate) fn render_static_system_prompt_blocks<'a>(
    _table: &WorkspaceInstructionPolicyTable,
    resolved: ResolvedRoleInstructionPort<'a>,
) -> Result<String, String> {
    let WorkspaceInstructionsBreakdown {
        agents_md,
        skills,
        local_browser_env,
        ..
    } = resolved.breakdown;
    let role_prompt = resolved.role_prompt;
    let precedence_block = "## Workspace Instructions Precedence\nBuilt-in role boundaries above strictly override appended AGENTS.md rules below.";
    let has_agents = !agents_md.is_empty();
    let first_is_project = agents_md
        .first()
        .is_some_and(|a| a.scope.as_str() == "Project AGENTS.md");
    let global_blocks = agents_md
        .iter()
        .filter(|a| a.scope.as_str() != "Project AGENTS.md")
        .map(|a| format!("## {}\n{}", a.scope, a.content));
    let project_blocks = agents_md
        .iter()
        .filter(|a| a.scope.as_str() == "Project AGENTS.md")
        .map(|a| format!("## {}\n{}", a.scope, a.content));
    let mut global_parts: Vec<String> = mux::gate_opt(
        has_agents && !first_is_project,
        precedence_block.to_string(),
    )
    .into_iter()
    .chain(global_blocks)
    .collect();
    let mut project_parts: Vec<String> = mux::gate_opt(
        has_agents && first_is_project,
        precedence_block.to_string(),
    )
    .into_iter()
    .chain(project_blocks)
    .collect();

    let global_skills: Vec<String> = skills
        .iter()
        .filter(|s| !matches!(s.scope.as_str(), "workspace" | "project_override"))
        .map(|s| format!("- {}: {} — `{}`", s.name, s.description, s.path))
        .collect();
    global_parts.extend(mux::gate_opt(
        !global_skills.is_empty(),
        format!(
            "## Available Skills (load via read_file only when the current step needs them)\n{}",
            global_skills.join("\n")
        ),
    ));
    global_parts.extend(local_browser_env.filter(|s| !s.trim().is_empty()));

    let workspace_skills: Vec<String> = skills
        .iter()
        .filter(|s| matches!(s.scope.as_str(), "workspace" | "project_override"))
        .map(|s| format!("- {}: {} — `{}`", s.name, s.description, s.path))
        .collect();
    project_parts.extend(mux::gate_opt(
        !workspace_skills.is_empty(),
        format!("## Workspace Skills\n{}", workspace_skills.join("\n")),
    ));

    // Strict default-OFF KV-cache invariant: MCP servers are NEVER injected into static
    // system_prompt. Users explicitly opt in per command via `<enabled-mcp-servers>` in the
    // append-only turn input so toggling MCP plugins mid-session never invalidates BP1/BP2.

    let role_trimmed = role_prompt.trim();
    let mut parts: Vec<String> = mux::gate_opt(!role_trimmed.is_empty(), role_trimmed.to_string())
        .into_iter()
        .collect();
    parts.extend(mux::gate_opt(
        !global_parts.is_empty(),
        global_parts.join("\n\n"),
    ));
    parts.extend(mux::gate_opt(
        !project_parts.is_empty(),
        project_parts.join("\n\n"),
    ));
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
    let raw_scan = crate::context_op_workspace_instructions::scan_workspace_instructions_from_disk(workspace_cwd);
    assemble_static_system_prompt_from_scan(role_id, role_prompt, &raw_scan, routed_skills)
        .expect("S5StaticSystemPromptPlan is infallible over static policy rows")
}
