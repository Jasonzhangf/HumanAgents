use crate::subjects::s5_turn_context_plan::context_op::*;
use crate::context_op_browser_probe::*;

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

// @table:decisions object=WorkspaceInstructionPolicy kind=role_scoped_injection module=context_op
pub const ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE: &[RoleWorkspaceInstructionPolicyRow] = &[
    RoleWorkspaceInstructionPolicyRow {
        role_id: "ceo",
        inject_global_agents_md: true,
        inject_project_agents_md: false,
        inject_local_browser_env: false,
        agents_md_max_chars: 6_000,
        filter_global_skills_by_routed: true,
        max_skills: 10,
        inject_mcp_catalog: false,
        max_mcp_servers: 0,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "explicit",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: 8_000,
        filter_global_skills_by_routed: true,
        max_skills: 10,
        inject_mcp_catalog: false,
        max_mcp_servers: 0,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "implicit",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: 8_000,
        filter_global_skills_by_routed: true,
        max_skills: 8,
        inject_mcp_catalog: false,
        max_mcp_servers: 0,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "memory",
        inject_global_agents_md: true,
        inject_project_agents_md: false,
        inject_local_browser_env: false,
        agents_md_max_chars: 6_000,
        filter_global_skills_by_routed: true,
        max_skills: 6,
        inject_mcp_catalog: false,
        max_mcp_servers: 0,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "patrol",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: 6_000,
        filter_global_skills_by_routed: true,
        max_skills: 8,
        inject_mcp_catalog: true,
        max_mcp_servers: 16,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "auditor",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: 16_000,
        filter_global_skills_by_routed: true,
        max_skills: 8,
        inject_mcp_catalog: true,
        max_mcp_servers: 16,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "reviewer",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: 16_000,
        filter_global_skills_by_routed: true,
        max_skills: 8,
        inject_mcp_catalog: true,
        max_mcp_servers: 16,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "worker",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: 16_000,
        filter_global_skills_by_routed: true,
        max_skills: 12,
        inject_mcp_catalog: true,
        max_mcp_servers: 16,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "tech_master",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: 16_000,
        filter_global_skills_by_routed: true,
        max_skills: 16,
        inject_mcp_catalog: true,
        max_mcp_servers: 16,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "",
        inject_global_agents_md: true,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: 16_000,
        filter_global_skills_by_routed: true,
        max_skills: 12,
        inject_mcp_catalog: true,
        max_mcp_servers: 16,
    },
];

// Compile-time invariant: every role must inject Global AGENTS.md with a non-zero budget
// and never statically inject host browser env into the byte-0 system prompt prefix.
const _: () = {
    let mut i = 0;
    while i < ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE.len() {
        let row = &ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE[i];
        assert!(
            row.inject_global_agents_md
                && row.agents_md_max_chars > 0
                && !row.inject_local_browser_env,
            "ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE must inject Global AGENTS.md (agents_md_max_chars > 0) and keep inject_local_browser_env=false"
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

pub(crate) fn path_stamp_sig(path: &std::path::Path) -> (u64, u128) {
    match std::fs::metadata(path) {
        Ok(m) => {
            let ns = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            (m.len(), ns)
        }
        Err(_) => (0, 0),
    }
}

#[derive(Debug, Clone, Default)]
pub struct RawWorkspaceInstructionsScan {
    pub tracked_stamps: Vec<(std::path::PathBuf, u64, u128)>,
    pub global_agents: Option<(String, String)>,
    pub project_agents: Option<(String, String)>,
    pub all_skills: Vec<SkillSummaryItem>,
    pub local_browser_caps: LocalBrowserCapabilities,
    pub mcp_servers: Vec<ha_types::McpServerCatalogEntry>,
}

/// Pure freshness predicate verifying every stamped file and directory (including individual
/// `<skill>/SKILL.md` files) still matches its cached `(len, mtime_ns)`.
pub fn is_raw_workspace_scan_fresh(scan: &RawWorkspaceInstructionsScan) -> bool {
    scan.tracked_stamps
        .iter()
        .all(|(path, len, mtime_ns)| path_stamp_sig(path) == (*len, *mtime_ns))
}

/// Effectful disk scanner owned outside `S5StaticSystemPromptPlan`.
/// Stamps global/project `AGENTS.md`, skills root directories, AND every discovered `SKILL.md`
/// so adding, removing, or editing any `SKILL.md` invalidates cached runtime scans immediately.
pub fn scan_workspace_instructions_from_disk(
    workspace_cwd: Option<&str>,
) -> RawWorkspaceInstructionsScan {
    let default_sources = ha_config::default_mcp_sources();
    scan_workspace_instructions_from_disk_with_options(None, &default_sources, workspace_cwd)
}

pub fn scan_workspace_instructions_from_disk_with_options(
    data_root: Option<&std::path::Path>,
    mcp_sources: &[String],
    workspace_cwd: Option<&str>,
) -> RawWorkspaceInstructionsScan {
    let home_str = std::env::var("HOME").unwrap_or_default();
    let cwd_str = workspace_cwd.map(str::trim).unwrap_or("");
    let home = (!home_str.is_empty()).then(|| std::path::PathBuf::from(&home_str));

    let mut tracked_stamps: Vec<(std::path::PathBuf, u64, u128)> = Vec::with_capacity(32);
    let mut record_stamp = |p: std::path::PathBuf| {
        let (len, ns) = path_stamp_sig(&p);
        tracked_stamps.push((p, len, ns));
    };

    let effective_data_root = data_root
        .map(|p| p.to_path_buf())
        .or_else(|| home.as_ref().map(|h| h.join(".humanagent")));

    if let Some(ref h) = home {
        record_stamp(h.join(".agents").join("AGENTS.md"));
        record_stamp(h.join(".agents").join("skills"));
    }
    if let Some(ref dr) = effective_data_root {
        record_stamp(dr.join("overrides").join("skills"));
        record_stamp(dr.join("skills"));
    }
    if !cwd_str.is_empty() {
        let p = std::path::Path::new(cwd_str);
        record_stamp(p.join("AGENTS.md"));
        record_stamp(p.join(".humanagent").join("overrides").join("skills"));
        record_stamp(p.join(".agents").join("skills"));
        record_stamp(p.join("skills"));
    }
    if let Some(ref h) = home {
        record_stamp(h.join(".nn-node").join("nn-browser-ego.json"));
    }
    for row in LOCAL_BROWSER_PROBE_CANDIDATE_TABLE {
        match row.location {
            LocalBrowserProbeLocation::HomeRelative(rel) => {
                if let Some(ref h) = home {
                    record_stamp(h.join(rel));
                }
            }
            LocalBrowserProbeLocation::Absolute(abs) => {
                record_stamp(std::path::PathBuf::from(abs));
            }
            LocalBrowserProbeLocation::PathBinary(_) => {}
        }
    }

    let read_trimmed = |p: &std::path::Path| -> Option<(String, String)> {
        let raw = std::fs::read_to_string(p).ok()?;
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| (p.display().to_string(), trimmed.to_string()))
    };

    let global_agents = home
        .as_ref()
        .and_then(|h| read_trimmed(&h.join(".agents").join("AGENTS.md")));
    let project_agents = (!cwd_str.is_empty())
        .then(|| std::path::Path::new(cwd_str).join("AGENTS.md"))
        .and_then(|p| read_trimmed(&p));

    let mut seen_skills = std::collections::HashSet::new();
    let mut all_skills = Vec::new();
    let mut scan_skills = |dir: std::path::PathBuf, scope_label: &str| {
        if let Ok(rd) = std::fs::read_dir(dir) {
            let mut entries: Vec<_> = rd.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for ent in entries {
                let skill_md = ent.path().join("SKILL.md");
                if !skill_md.is_file() {
                    continue;
                }
                let (len, ns) = path_stamp_sig(&skill_md);
                tracked_stamps.push((skill_md.clone(), len, ns));
                if let Ok(raw) = std::fs::read_to_string(&skill_md) {
                    let name = ent.file_name().to_string_lossy().to_string();
                    if scope_label == "global" && is_external_orchestration_skill(&name) {
                        continue;
                    }
                    if !seen_skills.insert(name.clone()) {
                        continue;
                    }
                    let meta = parse_skill_frontmatter_metadata(&raw);
                    if !meta.description.is_empty() {
                        let line_len = name.chars().count() + meta.description.chars().count() + 4;
                        let tokens = (line_len / 4).max(1);
                        all_skills.push(SkillSummaryItem {
                            name,
                            scope: scope_label.to_string(),
                            description: meta.description,
                            path: skill_md.display().to_string(),
                            tokens,
                            disable_model_invocation: meta.disable_model_invocation,
                            user_invocable: meta.user_invocable,
                        });
                    }
                }
            }
        }
    };
    if !cwd_str.is_empty() {
        let p = std::path::Path::new(cwd_str);
        scan_skills(p.join(".humanagent").join("overrides").join("skills"), "project_override");
        scan_skills(p.join(".agents").join("skills"), "workspace");
        scan_skills(p.join("skills"), "workspace");
    }
    if let Some(ref dr) = effective_data_root {
        scan_skills(dr.join("overrides").join("skills"), "hot_override");
        scan_skills(dr.join("skills"), "humanagent");
    }
    if let Some(ref h) = home {
        scan_skills(h.join(".agents").join("skills"), "global");
    }
    let local_browser_caps = probe_local_browser_capabilities();

    let ws_path_opt = (!cwd_str.is_empty()).then(|| std::path::Path::new(cwd_str));
    let mcp_servers = if let Some(ref dr) = effective_data_root {
        for mp in ha_config::collect_mcp_config_stamp_paths(dr, ws_path_opt, mcp_sources) {
            let (len, ns) = path_stamp_sig(&mp);
            tracked_stamps.push((mp, len, ns));
        }
        ha_config::load_static_mcp_catalog(dr, ws_path_opt, mcp_sources)
    } else {
        Vec::new()
    };

    RawWorkspaceInstructionsScan {
        tracked_stamps,
        global_agents,
        project_agents,
        all_skills,
        local_browser_caps,
        mcp_servers,
    }
}

pub(crate) fn cap_text(raw: &str, max_chars: usize) -> Option<String> {
    if max_chars == 0 || raw.is_empty() {
        return None;
    }
    let count = raw.chars().count();
    if count <= max_chars {
        Some(raw.to_string())
    } else {
        let clipped: String = raw.chars().take(max_chars).collect();
        Some(format!("{clipped}\n...(truncated)"))
    }
}

pub(crate) fn select_role_workspace_breakdown_only(
    table: &[RoleWorkspaceInstructionPolicyRow],
    skill_admission_rows: &[SkillScopeAdmissionRule],
    role_id: &str,
    raw: &RawWorkspaceInstructionsScan,
    routed_skills: Option<&[&str]>,
) -> Result<(WorkspaceInstructionsBreakdown, bool), String> {
    let policy = lookup_role_workspace_instruction_policy(table, role_id)?;
    let mut out = WorkspaceInstructionsBreakdown::default();

    if policy.inject_global_agents_md {
        if let Some((path, content)) = raw.global_agents.as_ref() {
            if let Some(txt) = cap_text(content, policy.agents_md_max_chars) {
                let tokens = (txt.chars().count() / 4).max(1);
                out.agents_md_tokens += tokens;
                out.agents_md.push(AgentsMdItem {
                    scope: "Global AGENTS.md".into(),
                    path: path.clone(),
                    content: txt,
                    tokens,
                });
            }
        }
    }

    if policy.inject_project_agents_md {
        if let Some((path, content)) = raw.project_agents.as_ref() {
            if let Some(txt) = cap_text(content, policy.agents_md_max_chars) {
                let tokens = (txt.chars().count() / 4).max(1);
                out.agents_md_tokens += tokens;
                out.agents_md.push(AgentsMdItem {
                    scope: "Project AGENTS.md".into(),
                    path: path.clone(),
                    content: txt,
                    tokens,
                });
            }
        }
    }

    let has_routed_skills = routed_skills.is_some();
    let mut routed_bucket: Vec<&SkillSummaryItem> = Vec::new();
    let mut standard_bucket: Vec<&SkillSummaryItem> = Vec::new();
    for skill in &raw.all_skills {
        let in_routed_skills = routed_skills
            .map(|allowed| allowed.contains(&skill.name.as_str()))
            .unwrap_or(false);
        let decision = evaluate_skill_scope_admission(
            skill_admission_rows,
            SkillScopeAdmissionFacts {
                scope_kind: classify_skill_scope_kind(skill.scope.as_str())?,
                disable_model_invocation: skill.disable_model_invocation,
                has_routed_skills,
                in_routed_skills,
                filter_global_skills_by_routed: policy.filter_global_skills_by_routed,
            },
        )?;
        match decision {
            SkillAdmissionDecision::AdmitRoutedPriority => routed_bucket.push(skill),
            SkillAdmissionDecision::AdmitStandard => standard_bucket.push(skill),
            SkillAdmissionDecision::Drop => {}
        }
    }
    for skill in routed_bucket.into_iter().chain(standard_bucket) {
        if out.skills.len() >= policy.max_skills {
            break;
        }
        out.skills_tokens += skill.tokens;
        out.skills.push(skill.clone());
    }
    if policy.inject_mcp_catalog && policy.max_mcp_servers > 0 {
        out.mcp_servers = raw
            .mcp_servers
            .iter()
            .take(policy.max_mcp_servers)
            .cloned()
            .collect();
    }
    Ok((out, policy.inject_local_browser_env))
}

/// Strictly zero-IO pure instruction selector over a pre-scanned `RawWorkspaceInstructionsScan`.
pub fn inspect_workspace_instructions_from_scan(
    table: &[RoleWorkspaceInstructionPolicyRow],
    role_id: &str,
    raw: &RawWorkspaceInstructionsScan,
    routed_skills: Option<&[&str]>,
) -> Result<WorkspaceInstructionsBreakdown, String> {
    let (mut out, inject_local_browser_env) = select_role_workspace_breakdown_only(
        table,
        SKILL_SCOPE_ADMISSION_TABLE,
        role_id,
        raw,
        routed_skills,
    )?;
    if inject_local_browser_env {
        out.local_browser_env =
            Some(resolve_local_browser_strategy(&raw.local_browser_caps)?.rendered_section);
    }
    Ok(out)
}

pub fn inspect_workspace_instructions_for_role(
    table: &[RoleWorkspaceInstructionPolicyRow],
    role_id: &str,
    workspace_cwd: Option<&str>,
    routed_skills: Option<&[&str]>,
) -> WorkspaceInstructionsBreakdown {
    let raw = scan_workspace_instructions_from_disk(workspace_cwd);
    inspect_workspace_instructions_from_scan(table, role_id, &raw, routed_skills)
        .expect("static role workspace instruction policy lookup must succeed")
}

pub fn inspect_workspace_instructions(workspace_cwd: Option<&str>) -> WorkspaceInstructionsBreakdown {
    inspect_workspace_instructions_for_role(
        ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
        "",
        workspace_cwd,
        None,
    )
}
