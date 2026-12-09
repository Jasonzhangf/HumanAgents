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

pub fn install_builtin_skills(data_root: &Path) {
    let builtin_skills = builtin_skill_entries();
    let home = user_home();
    let default_data_root = home.join(".humanagent");
    for (name, content) in builtin_skills {
        let mut targets = vec![data_root.join("skills").join(name)];
        if data_root == default_data_root {
            targets.push(home.join(".agents").join("skills").join(name));
        }
        for dir in targets {
            if fs::create_dir_all(&dir).is_ok() {
                let skill_path = dir.join("SKILL.md");
                let existing = fs::read_to_string(&skill_path).ok();
                let merged =
                    merge_builtin_skill_preserving_approved_updates(content, existing.as_deref());
                let needs_write = existing.as_deref().map(|cur| cur != merged).unwrap_or(true);
                if needs_write {
                    let _ = fs::write(skill_path, merged);
                }
            }
        }
    }
}

const PROMPT_BASE: &str = include_str!("../prompts/base.md");
const PROMPT_CEO: &str = include_str!("../prompts/ceo.md");
const PROMPT_EXPLICIT: &str = include_str!("../prompts/explicit.md");
const PROMPT_IMPLICIT: &str = include_str!("../prompts/implicit.md");
const PROMPT_MEMORY: &str = include_str!("../prompts/memory.md");
const PROMPT_PATROL: &str = include_str!("../prompts/patrol.md");
const PROMPT_AUDITOR: &str = include_str!("../prompts/auditor.md");
const PROMPT_PLANNER: &str = include_str!("../prompts/planner.md");
const PROMPT_WORKER: &str = include_str!("../prompts/worker.md");
const PROMPT_REVIEWER: &str = include_str!("../prompts/reviewer.md");
const BUILTIN_SKILL_CEO_EXPLICIT_ROUTING: &str =
    include_str!("../skills/ceo-explicit-routing/SKILL.md");
const BUILTIN_SKILL_CONCURRENT_DAG_SCHEDULING: &str =
    include_str!("../skills/concurrent-dag-scheduling/SKILL.md");
const BUILTIN_SKILL_FSM_OPERATOR_ARCHITECTURE: &str =
    include_str!("../skills/fsm-operator-architecture/SKILL.md");
const BUILTIN_SKILL_HUMANAGENT_CLI: &str = include_str!("../skills/humanagent-cli/SKILL.md");
const BUILTIN_SKILL_INTERNAL_COLLABORATION_TICKET: &str =
    include_str!("../skills/internal-collaboration-ticket/SKILL.md");
const BUILTIN_SKILL_INTERNAL_TOOLS: &str = include_str!("../skills/internal-tools/SKILL.md");
const BUILTIN_SKILL_MEMORY_CURATION: &str = include_str!("../skills/memory-curation/SKILL.md");
const BUILTIN_SKILL_MULTI_MACHINE_OTA: &str = include_str!("../skills/multi-machine-ota/SKILL.md");
const BUILTIN_SKILL_QQBOT_CHANNEL: &str = include_str!("../skills/qqbot-channel/SKILL.md");
const BUILTIN_SKILL_SKILL_CREATOR: &str = include_str!("../skills/skill-creator/SKILL.md");
const BUILTIN_SKILL_WEB_SEARCH: &str = include_str!("../skills/web-search/SKILL.md");

pub fn role_system_prompt(role: ConsoleAgentRole) -> String {
    let base = PROMPT_BASE.trim();
    let role_part = match role {
        ConsoleAgentRole::Ceo => PROMPT_CEO.trim(),
        ConsoleAgentRole::Explicit => PROMPT_EXPLICIT.trim(),
        ConsoleAgentRole::Implicit => PROMPT_IMPLICIT.trim(),
        ConsoleAgentRole::Memory => PROMPT_MEMORY.trim(),
        ConsoleAgentRole::Patrol => PROMPT_PATROL.trim(),
        ConsoleAgentRole::Auditor => PROMPT_AUDITOR.trim(),
    };
    format!("{base}\n\n{role_part}")
}

pub fn auditor_system_prompt() -> String {
    PROMPT_AUDITOR.trim().to_string()
}

pub fn planner_system_prompt() -> String {
    let base = PROMPT_BASE.trim();
    format!("{base}\n\n{}", PROMPT_PLANNER.trim())
}

pub fn worker_system_prompt() -> String {
    let base = PROMPT_BASE.trim();
    format!("{base}\n\n{}", PROMPT_WORKER.trim())
}

pub fn reviewer_system_prompt() -> String {
    let base = PROMPT_BASE.trim();
    format!("{base}\n\n{}", PROMPT_REVIEWER.trim())
}

pub const QQBOT_BRIDGE_SCRIPT: &str = include_str!("../scripts/qqbot-bridge.mjs");
