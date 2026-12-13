use ha_types::ConsoleAgentRole;
use std::fs;
use std::path::{Path, PathBuf};

pub(super) fn user_home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Installs/refreshes built-in HumanAgent skills into `<data_root>/skills/` and
/// `~/.agents/skills/` (when running against the user's real HOME) so both HumanAgent
/// agents and external host agents on the installed machine can immediately discover them.
pub fn builtin_skill_entries() -> &'static [(&'static str, &'static str)] {
    &[
        ("ceo-explicit-routing", BUILTIN_SKILL_CEO_EXPLICIT_ROUTING),
        (
            "concurrent-dag-scheduling",
            BUILTIN_SKILL_CONCURRENT_DAG_SCHEDULING,
        ),
        (
            "fsm-operator-architecture",
            BUILTIN_SKILL_FSM_OPERATOR_ARCHITECTURE,
        ),
        ("humanagent-cli", BUILTIN_SKILL_HUMANAGENT_CLI),
        (
            "internal-collaboration-ticket",
            BUILTIN_SKILL_INTERNAL_COLLABORATION_TICKET,
        ),
        ("internal-tools", BUILTIN_SKILL_INTERNAL_TOOLS),
        ("memory-curation", BUILTIN_SKILL_MEMORY_CURATION),
        ("multi-machine-ota", BUILTIN_SKILL_MULTI_MACHINE_OTA),
        ("qqbot-channel", BUILTIN_SKILL_QQBOT_CHANNEL),
        ("skill-creator", BUILTIN_SKILL_SKILL_CREATOR),
        ("web-search", BUILTIN_SKILL_WEB_SEARCH),
    ]
}

/// Delimiter separating built-in base Skill text (refreshed on OTA upgrades) from user-approved
/// ERP workflow improvements appended by Memory Agent approvals (preserved across restarts & OTA).
pub const APPROVED_SKILL_UPDATES_MARKER: &str = "<!-- ha:approved-erp-updates -->";

/// Merges a fresh built-in Skill document with any user-approved ERP updates already persisted
/// below `APPROVED_SKILL_UPDATES_MARKER`, ensuring OTA upgrades never wipe approved skill rules.
pub fn merge_builtin_skill_preserving_approved_updates(
    builtin_content: &str,
    existing_content: Option<&str>,
) -> String {
    let base = builtin_content.trim_end();
    if let Some(existing) = existing_content {
        if let Some(idx) = existing.find(APPROVED_SKILL_UPDATES_MARKER) {
            let tail = existing[idx..].trim_end();
            if !tail.is_empty() {
                return format!("{base}\n\n{tail}\n");
            }
        }
    }
    format!("{base}\n")
}

pub fn builtin_skill_variant_content(rel_path: &str) -> Option<&'static str> {
    match rel_path {
        "skills/internal-collaboration-ticket/explicit.md" => {
            Some(BUILTIN_SKILL_INTERNAL_COLLABORATION_TICKET_EXPLICIT)
        }
        "skills/internal-collaboration-ticket/implicit.md" => {
            Some(BUILTIN_SKILL_INTERNAL_COLLABORATION_TICKET_IMPLICIT)
        }
        "skills/internal-tools/explicit.md" => Some(BUILTIN_SKILL_INTERNAL_TOOLS_EXPLICIT),
        "skills/internal-tools/implicit.md" => Some(BUILTIN_SKILL_INTERNAL_TOOLS_IMPLICIT),
        _ => None,
    }
}

pub fn install_builtin_skills(data_root: &Path) {
    let builtin_skills = builtin_skill_entries();
    let home = user_home();
    let default_data_root = home.join(".humanagent");
    let write_merged = |path: PathBuf, content: &str| {
        let existing = fs::read_to_string(&path).ok();
        let merged = merge_builtin_skill_preserving_approved_updates(content, existing.as_deref());
        let needs_write = existing.as_deref().map(|cur| cur != merged).unwrap_or(true);
        if needs_write {
            let _ = fs::write(path, merged);
        }
    };
    for (name, content) in builtin_skills {
        let mut targets = vec![data_root.join("skills").join(name)];
        if data_root == default_data_root {
            targets.push(home.join(".agents").join("skills").join(name));
        }
        for dir in targets {
            if fs::create_dir_all(&dir).is_ok() {
                write_merged(dir.join("SKILL.md"), content);
            }
        }
    }
    for variant in crate::prompt_table::SKILL_ROLE_VARIANT_TABLE {
        let Some(content) = builtin_skill_variant_content(variant.rel_path) else {
            continue;
        };
        let Some(file_name) = Path::new(variant.rel_path).file_name() else {
            continue;
        };
        let mut targets = vec![data_root.join("skills").join(variant.skill_name)];
        if data_root == default_data_root {
            targets.push(home.join(".agents").join("skills").join(variant.skill_name));
        }
        for dir in targets {
            if fs::create_dir_all(&dir).is_ok() {
                write_merged(dir.join(file_name), content);
            }
        }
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
    PromptProfile { id: "implicit", prompt: COMPILED_PROMPT_IMPLICIT, role: Some(ConsoleAgentRole::Implicit), subagent: None, shared_subagent_cache: false, manager_diagnosis: false },
    PromptProfile { id: "memory", prompt: COMPILED_PROMPT_MEMORY, role: Some(ConsoleAgentRole::Memory), subagent: None, shared_subagent_cache: false, manager_diagnosis: false },
    PromptProfile { id: "patrol", prompt: COMPILED_PROMPT_PATROL, role: Some(ConsoleAgentRole::Patrol), subagent: None, shared_subagent_cache: false, manager_diagnosis: false },
    PromptProfile { id: "auditor", prompt: COMPILED_PROMPT_AUDITOR, role: Some(ConsoleAgentRole::Auditor), subagent: Some(SubagentRole::Auditor), shared_subagent_cache: true, manager_diagnosis: false },
    PromptProfile { id: "planner", prompt: COMPILED_PROMPT_PLANNER, role: None, subagent: Some(SubagentRole::Planner), shared_subagent_cache: true, manager_diagnosis: false },
    PromptProfile { id: "worker", prompt: COMPILED_PROMPT_WORKER, role: None, subagent: Some(SubagentRole::Worker), shared_subagent_cache: false, manager_diagnosis: false },
    PromptProfile { id: "reviewer", prompt: COMPILED_PROMPT_REVIEWER, role: None, subagent: Some(SubagentRole::Reviewer), shared_subagent_cache: true, manager_diagnosis: false },
];

pub fn prompt_profile(role: ConsoleAgentRole, subagent: Option<SubagentRole>) -> &'static PromptProfile {
    PROMPT_PROFILES.iter().find(|p| match subagent {
        Some(_) => p.subagent == subagent,
        None => p.role == Some(role),
    }).expect("every supported agent must have a compiled prompt")
}

pub fn routed_skills_for_agent(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
) -> Option<&'static [&'static str]> {
    crate::prompt_table::routed_skills_for_role(prompt_profile(role, subagent_role).id)
}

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
const COMPILED_PROMPT_PLANNER: &str =
    include_str!(concat!(env!("OUT_DIR"), "/compiled_prompts/planner.md"));
const COMPILED_PROMPT_WORKER: &str =
    include_str!(concat!(env!("OUT_DIR"), "/compiled_prompts/worker.md"));
const COMPILED_PROMPT_REVIEWER: &str =
    include_str!(concat!(env!("OUT_DIR"), "/compiled_prompts/reviewer.md"));

const BUILTIN_SKILL_CEO_EXPLICIT_ROUTING: &str =
    include_str!("../skills/ceo-explicit-routing/SKILL.md");
const BUILTIN_SKILL_CONCURRENT_DAG_SCHEDULING: &str =
    include_str!("../skills/concurrent-dag-scheduling/SKILL.md");
const BUILTIN_SKILL_FSM_OPERATOR_ARCHITECTURE: &str =
    include_str!("../skills/fsm-operator-architecture/SKILL.md");
const BUILTIN_SKILL_HUMANAGENT_CLI: &str = include_str!("../skills/humanagent-cli/SKILL.md");
const BUILTIN_SKILL_INTERNAL_COLLABORATION_TICKET: &str =
    include_str!("../skills/internal-collaboration-ticket/SKILL.md");
const BUILTIN_SKILL_INTERNAL_COLLABORATION_TICKET_EXPLICIT: &str =
    include_str!("../skills/internal-collaboration-ticket/explicit.md");
const BUILTIN_SKILL_INTERNAL_COLLABORATION_TICKET_IMPLICIT: &str =
    include_str!("../skills/internal-collaboration-ticket/implicit.md");
const BUILTIN_SKILL_INTERNAL_TOOLS: &str = include_str!("../skills/internal-tools/SKILL.md");
const BUILTIN_SKILL_INTERNAL_TOOLS_EXPLICIT: &str =
    include_str!("../skills/internal-tools/explicit.md");
const BUILTIN_SKILL_INTERNAL_TOOLS_IMPLICIT: &str =
    include_str!("../skills/internal-tools/implicit.md");
const BUILTIN_SKILL_MEMORY_CURATION: &str = include_str!("../skills/memory-curation/SKILL.md");
const BUILTIN_SKILL_MULTI_MACHINE_OTA: &str = include_str!("../skills/multi-machine-ota/SKILL.md");
const BUILTIN_SKILL_QQBOT_CHANNEL: &str = include_str!("../skills/qqbot-channel/SKILL.md");
const BUILTIN_SKILL_SKILL_CREATOR: &str = include_str!("../skills/skill-creator/SKILL.md");
const BUILTIN_SKILL_WEB_SEARCH: &str = include_str!("../skills/web-search/SKILL.md");

pub fn compiled_role_prompt(role_id: &str) -> Option<&'static str> {
    PROMPT_PROFILES.iter().find(|p| p.id == role_id).map(|p| p.prompt)
}

pub fn role_system_prompt(role: ConsoleAgentRole) -> String {
    prompt_profile(role, None).prompt.trim().to_owned()
}

pub fn auditor_system_prompt() -> String {
    COMPILED_PROMPT_AUDITOR.trim().to_string()
}

pub fn planner_system_prompt() -> String {
    COMPILED_PROMPT_PLANNER.trim().to_string()
}

pub fn worker_system_prompt() -> String {
    COMPILED_PROMPT_WORKER.trim().to_string()
}

pub fn reviewer_system_prompt() -> String {
    COMPILED_PROMPT_REVIEWER.trim().to_string()
}

pub fn builtin_skill_for_role(skill_name: &str, role: ConsoleAgentRole) -> &'static str {
    let role_id = prompt_profile(role, None).id;
    if let Some(rule) = crate::prompt_table::SKILL_ROLE_VARIANT_TABLE
        .iter()
        .find(|r| r.skill_name == skill_name && r.role_id == role_id)
    {
        match rule.rel_path {
            "skills/internal-collaboration-ticket/explicit.md" => {
                return BUILTIN_SKILL_INTERNAL_COLLABORATION_TICKET_EXPLICIT;
            }
            "skills/internal-collaboration-ticket/implicit.md" => {
                return BUILTIN_SKILL_INTERNAL_COLLABORATION_TICKET_IMPLICIT;
            }
            "skills/internal-tools/explicit.md" => {
                return BUILTIN_SKILL_INTERNAL_TOOLS_EXPLICIT;
            }
            "skills/internal-tools/implicit.md" => {
                return BUILTIN_SKILL_INTERNAL_TOOLS_IMPLICIT;
            }
            _ => {}
        }
    }
    builtin_skill_entries()
        .iter()
        .copied()
        .find(|(name, _)| *name == skill_name)
        .map(|(_, content)| content)
        .unwrap_or("")
}

pub fn builtin_skills_for_role(role: ConsoleAgentRole) -> Vec<(&'static str, &'static str)> {
    builtin_skill_entries()
        .iter()
        .copied()
        .map(|(name, _)| (name, builtin_skill_for_role(name, role)))
        .collect()
}

pub const QQBOT_BRIDGE_SCRIPT: &str = include_str!("../scripts/qqbot-bridge.mjs");
