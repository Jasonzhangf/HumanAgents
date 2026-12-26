use ha_types::ConsoleAgentRole;
use std::fs;
use std::path::{Path, PathBuf};

pub(super) fn user_home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Installs/refreshes built-in HumanAgent skills under `<data_root>/skills/`.
/// User-managed global skills are outside HumanAgent's distribution boundary.
pub fn builtin_skill_entries() -> &'static [(&'static str, &'static str)] {
    &[
        ("cua", BUILTIN_SKILL_CUA),
        ("fsm-operator-architecture", BUILTIN_SKILL_FSM_OPERATOR_ARCHITECTURE),
        ("grill-me", BUILTIN_SKILL_GRILL_ME),
        ("humanagent-cli", BUILTIN_SKILL_HUMANAGENT_CLI),
        ("hot-override-evolution", BUILTIN_SKILL_HOT_OVERRIDE_EVOLUTION),
        ("image-generation", BUILTIN_SKILL_IMAGE_GENERATION),
        ("in-your-own-words", BUILTIN_SKILL_IN_YOUR_OWN_WORDS),
        (
            "internal-collaboration-ticket",
            BUILTIN_SKILL_INTERNAL_COLLABORATION_TICKET,
        ),
        ("internal-tools", BUILTIN_SKILL_INTERNAL_TOOLS),
        ("mcp", BUILTIN_SKILL_MCP),
        ("memory-curation", BUILTIN_SKILL_MEMORY_CURATION),
        ("multi-machine-ota", BUILTIN_SKILL_MULTI_MACHINE_OTA),
        ("patrol-sentinel-scripts", BUILTIN_SKILL_PATROL_SENTINEL_SCRIPTS),
        ("qqbot-channel", BUILTIN_SKILL_QQBOT_CHANNEL),
        ("skill-creator", BUILTIN_SKILL_SKILL_CREATOR),
        ("tech-master-workbench", BUILTIN_SKILL_TECH_MASTER_WORKBENCH),
        ("user-presentation", BUILTIN_SKILL_USER_PRESENTATION),
        ("web-search", BUILTIN_SKILL_WEB_SEARCH),
        ("zterm-file-delivery", BUILTIN_SKILL_ZTERM_FILE_DELIVERY),
    ]
}

/// Delimiter separating built-in base Skill text (refreshed on OTA upgrades) from user-approved
/// workflow improvements appended by Memory Agent approvals (preserved across restarts & OTA).
pub const APPROVED_SKILL_UPDATES_MARKER: &str = "<!-- ha:approved-erp-updates -->";
pub const LOCAL_BROWSER_ENV_START_MARKER: &str = "<!-- ha:local-browser-env:start -->";
pub const LOCAL_BROWSER_ENV_END_MARKER: &str = "<!-- ha:local-browser-env:end -->";

fn standalone_marker_line_ranges(content: &str, marker: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut offset = 0usize;
    for line in content.split_inclusive('\n') {
        let end = offset + line.len();
        if line.trim() == marker {
            ranges.push((offset, end));
        }
        offset = end;
    }
    ranges
}

pub fn has_standalone_marker_line(content: &str, marker: &str) -> bool {
    !standalone_marker_line_ranges(content, marker).is_empty()
}

fn approved_update_chunks(content: &str, marker: &str) -> Vec<String> {
    let markers = standalone_marker_line_ranges(content, marker);
    let mut chunks = Vec::new();
    for (i, (_, marker_end)) in markers.iter().enumerate() {
        let chunk_end = markers.get(i + 1).map(|(start, _)| *start).unwrap_or(content.len());
        let chunk = content[*marker_end..chunk_end].trim();
        if !chunk.is_empty() {
            chunks.push(chunk.to_string());
        }
    }
    chunks
}

/// Merges a fresh built-in Skill document with any user-approved updates already persisted
/// below a standalone `APPROVED_SKILL_UPDATES_MARKER` line, ensuring OTA upgrades never wipe
/// approved skill rules and repeated installs never accumulate duplicated tails.
pub fn merge_builtin_skill_preserving_approved_updates(
    builtin_content: &str,
    existing_content: Option<&str>,
) -> String {
    let base = builtin_content.trim_end();
    let mut merged = base.to_string();
    let Some(existing) = existing_content else {
        return format!("{merged}\n");
    };
    let mut added = false;
    for chunk in approved_update_chunks(existing, APPROVED_SKILL_UPDATES_MARKER) {
        if base.contains(&chunk) || merged.contains(&chunk) {
            continue;
        }
        if !added && !has_standalone_marker_line(&merged, APPROVED_SKILL_UPDATES_MARKER) {
            merged.push_str(&format!("\n\n{APPROVED_SKILL_UPDATES_MARKER}"));
        }
        merged.push_str(&format!("\n\n{chunk}"));
        added = true;
    }
    format!("{merged}\n")
}

/// Updates the `<!-- ha:local-browser-env:start -->...<!-- ha:local-browser-env:end -->` block
/// inside `web-search/SKILL.md` while preserving any trailing `<!-- ha:approved-erp-updates -->` tail.
pub fn upsert_local_browser_env_section(skill_content: &str, rendered_env_section: &str) -> String {
    let env_trimmed = rendered_env_section.trim();
    let replacement =
        format!("{LOCAL_BROWSER_ENV_START_MARKER}\n{env_trimmed}\n{LOCAL_BROWSER_ENV_END_MARKER}");
    if let Some(start) = skill_content.find(LOCAL_BROWSER_ENV_START_MARKER) {
        if let Some(rel_end) = skill_content[start..].find(LOCAL_BROWSER_ENV_END_MARKER) {
            let end = start + rel_end + LOCAL_BROWSER_ENV_END_MARKER.len();
            let before = skill_content[..start].trim_end();
            let after = skill_content[end..].trim_start();
            return if after.is_empty() {
                format!("{before}\n\n{replacement}\n")
            } else {
                format!("{before}\n\n{replacement}\n\n{after}\n")
            };
        }
    }
    if let Some((approved_idx, _)) = standalone_marker_line_ranges(skill_content, APPROVED_SKILL_UPDATES_MARKER).first().copied() {
        let head = skill_content[..approved_idx].trim_end();
        let tail = skill_content[approved_idx..].trim_end();
        return format!("{head}\n\n{replacement}\n\n{tail}\n");
    }
    format!("{}\n\n{replacement}\n", skill_content.trim_end())
}

pub fn install_builtin_skills(data_root: &Path) {
    let builtin_skills = builtin_skill_entries();
    let write_merged = |path: PathBuf, content: &str| {
        let existing = fs::read_to_string(&path).ok();
        let merged = merge_builtin_skill_preserving_approved_updates(content, existing.as_deref());
        let needs_write = existing.as_deref().map(|cur| cur != merged).unwrap_or(true);
        if needs_write {
            let _ = fs::write(path, merged);
        }
    };
    for (name, content) in builtin_skills {
        let dir = data_root.join("skills").join(name);
        if fs::create_dir_all(&dir).is_ok() {
            write_merged(dir.join("SKILL.md"), content);
        }
    }
}

pub const CORE_IDENTITY_PROMPT: &str = include_str!("../prompts/items/core_identity.md");

/// Splits a compiled role prompt into its shared `core_identity` prefix and the role-specific tail.
/// When `role_prompt` does not start with `CORE_IDENTITY_PROMPT`, returns `("", role_prompt.trim())`.
pub fn split_core_identity_and_role_body(role_prompt: &str) -> (&str, &str) {
    let trimmed = role_prompt.trim();
    let core = CORE_IDENTITY_PROMPT.trim();
    if let Some(rest) = trimmed.strip_prefix(core) {
        (core, rest.trim())
    } else {
        ("", trimmed)
    }
}

pub struct PromptProfile {
    pub id: &'static str,
    pub prompt: &'static str,
    role: Option<ConsoleAgentRole>,
    subagent: Option<ha_types::SubagentRole>,
    pub shared_subagent_cache: bool,
    pub manager_diagnosis: bool,
}

use ha_types::SubagentRole;

// @table:decisions object=PromptProfile module=config kind=context
const PROMPT_PROFILES: &[PromptProfile] = &[
    PromptProfile { id: "ceo", prompt: COMPILED_PROMPT_CEO, role: Some(ConsoleAgentRole::Ceo), subagent: None, shared_subagent_cache: false, manager_diagnosis: true },
    PromptProfile { id: "explicit", prompt: COMPILED_PROMPT_EXPLICIT, role: Some(ConsoleAgentRole::Explicit), subagent: None, shared_subagent_cache: false, manager_diagnosis: true },
    PromptProfile { id: "implicit", prompt: COMPILED_PROMPT_IMPLICIT, role: Some(ConsoleAgentRole::Implicit), subagent: None, shared_subagent_cache: false, manager_diagnosis: true },
    PromptProfile { id: "memory", prompt: COMPILED_PROMPT_MEMORY, role: Some(ConsoleAgentRole::Memory), subagent: None, shared_subagent_cache: false, manager_diagnosis: false },
    PromptProfile { id: "patrol", prompt: COMPILED_PROMPT_PATROL, role: Some(ConsoleAgentRole::Patrol), subagent: None, shared_subagent_cache: false, manager_diagnosis: false },
    PromptProfile { id: "auditor", prompt: COMPILED_PROMPT_AUDITOR, role: Some(ConsoleAgentRole::Auditor), subagent: Some(SubagentRole::Auditor), shared_subagent_cache: true, manager_diagnosis: false },
    PromptProfile { id: "worker", prompt: COMPILED_PROMPT_WORKER, role: None, subagent: Some(SubagentRole::Worker), shared_subagent_cache: false, manager_diagnosis: false },
    PromptProfile { id: "reviewer", prompt: COMPILED_PROMPT_REVIEWER, role: None, subagent: Some(SubagentRole::Reviewer), shared_subagent_cache: true, manager_diagnosis: false },
    PromptProfile { id: "tech_master", prompt: COMPILED_PROMPT_TECH_MASTER, role: Some(ConsoleAgentRole::TechMaster), subagent: Some(SubagentRole::TechMaster), shared_subagent_cache: false, manager_diagnosis: false },
];

// Compile-time invariant: under the dynamic CacheSlotPool model, concurrent execution Workers
// acquire distinct active slot leases (`ha-slot-<proj>-worker-s<k>`) and must never share an
// active slot across sibling slices (`shared_subagent_cache` stays `false` for Worker).
const _: () = {
    let mut i = 0;
    while i < PROMPT_PROFILES.len() {
        let p = &PROMPT_PROFILES[i];
        assert!(
            !(matches!(p.subagent, Some(SubagentRole::Worker)) && p.shared_subagent_cache),
            "Worker PromptProfile must keep shared_subagent_cache = false"
        );
        i += 1;
    }
};

pub fn prompt_profile(role: ConsoleAgentRole, subagent: Option<SubagentRole>) -> &'static PromptProfile {
    appsdk_table_engine::find_rule(PROMPT_PROFILES, |p| match subagent {
        Some(_) => p.subagent == subagent,
        None => p.role == Some(role),
    }).expect("unique table rule").expect("every supported agent must have a compiled prompt")
}

pub fn routed_skills_for_agent(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
) -> Option<&'static [&'static str]> {
    crate::prompt_table::routed_skills_for_role(prompt_profile(role, subagent_role).id)
}

/// Separate one-shot inspection, never composed into ordinary role contexts.
pub const BOOT_GRAPH_CHECK_PROMPT: &str = include_str!("../prompts/boot_graph_check.md");

pub const PROJECT_AUTO_AUDIT_PROMPT_TEMPLATE: &str =
    include_str!("../prompts/project_auto_audit.md");
pub const BUG_REVIEW_PROMPT_TEMPLATE: &str =
    include_str!("../prompts/bug_review.md");
pub const PROJECT_CODE_REVIEW_PROMPT_TEMPLATE: &str =
    include_str!("../prompts/project_code_review.md");
pub const STANDALONE_TASK_AUDIT_PROMPT_TEMPLATE: &str =
    include_str!("../prompts/standalone_task_audit.md");
pub const TICKET_AUDIT_PROMPT_TEMPLATE: &str =
    include_str!("../prompts/ticket_audit.md");
pub const AUDIT_REWORK_PROMPT_TEMPLATE: &str =
    include_str!("../prompts/audit_rework.md");

/// Read tokens only from the template: user text is never reinterpreted as a binding.
pub fn render_audit_prompt(template: &str, params: &[(&str, &str)]) -> String {
    let mut parts = template.trim_end().split("{{");
    let mut rendered = parts.next().expect("template prefix").to_owned();
    for part in parts {
        let (key, tail) = part.split_once("}}").expect("unterminated audit prompt token");
        let selected = appsdk_table_engine::find_rule(params, |(name, _)| *name == key)
            .expect("duplicate audit prompt binding");
        let missing = format!("missing audit prompt binding: {key}");
        let (_, value) = selected.expect(&missing);
        rendered.push_str(value);
        rendered.push_str(tail);
    }
    rendered
}

/// Cold prompt template for dead-upstream read-only Auditor dispatches.
pub const DEAD_UPSTREAM_AUDIT_PROMPT_TEMPLATE: &str =
    include_str!("../prompts/dead_upstream_audit.md");

/// Cold prompt template for Stage-2 Explicit/CEO dead-upstream cleanup handoffs.
pub const DEAD_UPSTREAM_CLEANUP_PROMPT_TEMPLATE: &str =
    include_str!("../prompts/dead_upstream_cleanup.md");

/// Cold prompt template for TechMaster-exclusive daily 02:00 CST self-evolution retrospectives.
pub const PROMPT_TECH_MASTER_PERIODIC_RETROSPECTIVE: &str =
    include_str!("../prompts/tech_master_periodic_retrospective.md");

const COMPILED_PROMPT_CEO: &str =
    include_str!(concat!(env!("OUT_DIR"), "/compiled_prompts/ceo.md"));
const COMPILED_PROMPT_EXPLICIT: &str =
    include_str!(concat!(env!("OUT_DIR"), "/compiled_prompts/explicit.md"));
const COMPILED_PROMPT_IMPLICIT: &str =
    include_str!(concat!(env!("OUT_DIR"), "/compiled_prompts/implicit.md"));
const COMPILED_PROMPT_MEMORY: &str =
    include_str!(concat!(env!("OUT_DIR"), "/compiled_prompts/memory.md"));
const COMPILED_PROMPT_PATROL: &str =
    include_str!(concat!(env!("OUT_DIR"), "/compiled_prompts/patrol.md"));
const COMPILED_PROMPT_AUDITOR: &str =
    include_str!(concat!(env!("OUT_DIR"), "/compiled_prompts/auditor.md"));
const COMPILED_PROMPT_WORKER: &str =
    include_str!(concat!(env!("OUT_DIR"), "/compiled_prompts/worker.md"));
const COMPILED_PROMPT_REVIEWER: &str =
    include_str!(concat!(env!("OUT_DIR"), "/compiled_prompts/reviewer.md"));
const COMPILED_PROMPT_TECH_MASTER: &str =
    include_str!(concat!(env!("OUT_DIR"), "/compiled_prompts/tech_master.md"));

const BUILTIN_SKILL_CUA: &str = include_str!("../skills/cua/SKILL.md");
const BUILTIN_SKILL_FSM_OPERATOR_ARCHITECTURE: &str =
    include_str!("../skills/fsm-operator-architecture/SKILL.md");
const BUILTIN_SKILL_GRILL_ME: &str = include_str!("../skills/grill-me/SKILL.md");
const BUILTIN_SKILL_HUMANAGENT_CLI: &str = include_str!("../skills/humanagent-cli/SKILL.md");
const BUILTIN_SKILL_HOT_OVERRIDE_EVOLUTION: &str =
    include_str!("../skills/hot-override-evolution/SKILL.md");
const BUILTIN_SKILL_IMAGE_GENERATION: &str =
    include_str!("../skills/image-generation/SKILL.md");
const BUILTIN_SKILL_IN_YOUR_OWN_WORDS: &str =
    include_str!("../skills/in-your-own-words/SKILL.md");
const BUILTIN_SKILL_INTERNAL_COLLABORATION_TICKET: &str =
    include_str!("../skills/internal-collaboration-ticket/SKILL.md");
const BUILTIN_SKILL_INTERNAL_TOOLS: &str = include_str!("../skills/internal-tools/SKILL.md");
const BUILTIN_SKILL_MCP: &str = include_str!("../skills/mcp/SKILL.md");
const BUILTIN_SKILL_MEMORY_CURATION: &str = include_str!("../skills/memory-curation/SKILL.md");
const BUILTIN_SKILL_MULTI_MACHINE_OTA: &str = include_str!("../skills/multi-machine-ota/SKILL.md");
const BUILTIN_SKILL_PATROL_SENTINEL_SCRIPTS: &str =
    include_str!("../skills/patrol-sentinel-scripts/SKILL.md");
const BUILTIN_SKILL_QQBOT_CHANNEL: &str = include_str!("../skills/qqbot-channel/SKILL.md");
const BUILTIN_SKILL_SKILL_CREATOR: &str = include_str!("../skills/skill-creator/SKILL.md");
const BUILTIN_SKILL_TECH_MASTER_WORKBENCH: &str =
    include_str!("../skills/tech-master-workbench/SKILL.md");
const BUILTIN_SKILL_USER_PRESENTATION: &str = include_str!("../skills/user-presentation/SKILL.md");
const BUILTIN_SKILL_WEB_SEARCH: &str = include_str!("../skills/web-search/SKILL.md");
const BUILTIN_SKILL_ZTERM_FILE_DELIVERY: &str =
    include_str!("../skills/zterm-file-delivery/SKILL.md");
