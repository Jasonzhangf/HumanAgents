//! Role-aware BP1-layered static system prompt builder matching legacy `static_prompt.rs`.
//!
//! Block 0 (`shared_prefix`, byte 0 — shared across roles/projects):
//!   1. Frozen `core_identity` extracted from the compiled role prompt
//!   2. Global `~/.agents/AGENTS.md` (bounded excerpt, when present)
//!   3. For project-scoped roles ONLY: `## Workspace Instructions Precedence` + `## Project AGENTS.md`
//!      (Global roles `ceo`/`memory` receive project `AGENTS.md` in `dynamic_project_agents_tail`
//!       so BP1 stays 100% cache-shared across workspaces.)
//!
//! Block 1 (`role_suffix`):
//!   1. `## Role Instructions` (compiled role body including engineering discipline & proactive fix rules)
//!   2. `# Tools` (canonical deterministic tool list)
//!   3. `# Available Skills` (routed skills with paths when installed)
//!   4. `# Workspace` (role, agent_key, workspace cwd placed at tail so prefix stays shared)

use crate::declarative_host::DeclarativeSnapshot;
use crate::turn_telemetry::truncate_chars;
use mini_config::{
    is_global_bp1_role, routed_skills_for_role_id, split_core_identity_and_role_body,
    TOOL_SCHEMA_V2_MANIFEST,
};
use std::fs;
use std::path::Path;

const MAX_GLOBAL_AGENTS_CHARS: usize = 6_000;
const MAX_PROJECT_AGENTS_CHARS: usize = 4_000;

/// Two-block BP1 system prompt output plus optional dynamic project `AGENTS.md` tail
/// for global roles (`ceo`, `memory`).
#[derive(Debug, Clone)]
pub struct AssembledSystemPrompt {
    pub full_text: String,
    pub shared_prefix: String,
    pub role_suffix: String,
    pub dynamic_project_agents_tail: Option<String>,
}

fn read_bounded_file(path: &Path, max_chars: usize) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(truncate_chars(trimmed, max_chars))
}

fn load_global_agents_md() -> Option<String> {
    let home = std::env::var("HOME").ok()?;
    read_bounded_file(
        &Path::new(&home).join(".agents").join("AGENTS.md"),
        MAX_GLOBAL_AGENTS_CHARS,
    )
}

/// Assemble a two-block BP1 system prompt for `role` with strict byte-0 prefix stability.
pub fn assemble_role_system_prompt(
    pinned: &DeclarativeSnapshot,
    role: &str,
    agent_key: &str,
    workspace_cwd: &Path,
    data_root: &Path,
    allowed_tools: &[String],
) -> AssembledSystemPrompt {
    let compiled = pinned
        .bundle
        .role_prompts
        .get(role)
        .map(|r| r.system_prefix.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("You are a disciplined HumanAgent autonomous engineering assistant.");

    let (core_identity, role_body) = split_core_identity_and_role_body(compiled);
    let global_agents = load_global_agents_md();
    let project_agents = read_bounded_file(&workspace_cwd.join("AGENTS.md"), MAX_PROJECT_AGENTS_CHARS);
    let is_global_role = is_global_bp1_role(role);

    let mut bp0_parts = Vec::new();
    if !core_identity.is_empty() {
        bp0_parts.push(core_identity.to_string());
    }
    if let Some(ga) = global_agents {
        bp0_parts.push(format!("## Global AGENTS.md\n{ga}"));
    }
    let dynamic_project_agents_tail = if is_global_role {
        project_agents.map(|pa| {
            format!(
                "## Project Workspace Instructions (dynamic; static BP1 prefix remains global)\n{pa}"
            )
        })
    } else {
        if let Some(pa) = project_agents {
            bp0_parts.push(
                "## Workspace Instructions Precedence\nBuilt-in role boundaries strictly override appended AGENTS.md rules below."
                    .to_string(),
            );
            bp0_parts.push(format!("## Project AGENTS.md\n{pa}"));
        }
        None
    };
    let shared_prefix = bp0_parts.join("\n\n");

    let tool_list: Vec<&str> = TOOL_SCHEMA_V2_MANIFEST
        .iter()
        .filter(|spec| allowed_tools.is_empty() || allowed_tools.iter().any(|a| a == spec.name))
        .map(|spec| spec.name)
        .collect();

    let mut bp1_parts = Vec::new();
    if !role_body.is_empty() {
        if !core_identity.is_empty() {
            bp1_parts.push(format!("## Role Instructions\n{role_body}"));
        } else {
            bp1_parts.push(role_body.to_string());
        }
    }
    if !pinned
        .bundle
        .role_prompts
        .contains_key(role)
        && matches!(
            role,
            "ceo" | "explicit" | "implicit" | "worker" | "reviewer" | "auditor" | "tech_master"
        )
    {
        bp1_parts.push(crate::builtin_skills::ENGINEERING_DISCIPLINE_PROMPT.trim().to_string());
    }

    bp1_parts.push(format!(
        "# Tools\nUse only the declared tools below. Prefer minimal targeted edits, verify outcomes, and call `ask.user` only when human input is required. Conclude explicit task runs with `turn.end`.\nAvailable tools ({}): {}",
        tool_list.len(),
        tool_list.join(", ")
    ));

    let mut skills = Vec::new();
    for name in routed_skills_for_role_id(role) {
        if !skills.contains(name) {
            skills.push(*name);
        }
    }
    for name in crate::builtin_skills::routed_skills_for_role(role) {
        if !skills.contains(name) {
            skills.push(*name);
        }
    }
    if !skills.is_empty() {
        let skill_lines: Vec<String> = skills
            .iter()
            .map(|name| {
                let path = data_root.join("skills").join(name).join("SKILL.md");
                if path.is_file() {
                    format!("- {name}: `{}`", path.display())
                } else {
                    format!("- {name}")
                }
            })
            .collect();
        bp1_parts.push(format!(
            "# Available Skills (load via read_file only when the current step needs them)\n{}",
            skill_lines.join("\n")
        ));
    }

    bp1_parts.push(format!(
        "# Workspace\nRole: {role} | Agent: {agent_key} | Working directory: {}",
        workspace_cwd.display()
    ));
    let role_suffix = bp1_parts.join("\n\n");

    let full_text = if shared_prefix.is_empty() {
        role_suffix.clone()
    } else {
        format!("{shared_prefix}\n\n{role_suffix}")
    };

    AssembledSystemPrompt {
        full_text,
        shared_prefix,
        role_suffix,
        dynamic_project_agents_tail,
    }
}

/// Convenience wrapper returning the flat concatenated system prompt string.
pub fn build_role_system_prompt(
    pinned: &DeclarativeSnapshot,
    role: &str,
    agent_key: &str,
    workspace_cwd: &Path,
    allowed_tools: &[String],
) -> String {
    assemble_role_system_prompt(pinned, role, agent_key, workspace_cwd, workspace_cwd, allowed_tools)
        .full_text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::declarative_host::DeclarativeHost;
    use crate::util::now_ms;
    use std::path::PathBuf;

    #[test]
    fn prompt_builder_keeps_bp0_shared_across_roles_and_isolates_global_role_project_agents() {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("mini-skeleton-prompt-{}", now_ms()));
        fs::create_dir_all(&dir).expect("create prompt test dir");
        let agents_md = format!("PROJECT_RULE_MARKER\n{}", "x".repeat(5000));
        fs::write(dir.join("AGENTS.md"), agents_md).expect("write AGENTS.md");

        let host = DeclarativeHost::boot(dir.clone()).expect("init declarative host");
        let snap = host.snapshot();
        let explicit = assemble_role_system_prompt(
            &snap,
            "explicit",
            "demo:explicit",
            &dir,
            &dir,
            &["read_file".to_string(), "turn.end".to_string()],
        );
        let worker = assemble_role_system_prompt(&snap, "worker", "demo:worker-1", &dir, &dir, &[]);
        let ceo = assemble_role_system_prompt(&snap, "ceo", "global:ceo", &dir, &dir, &[]);

        assert!(explicit.shared_prefix.starts_with("# HumanAgent Durable Multi-Agent Runtime"));
        assert_eq!(explicit.shared_prefix, worker.shared_prefix);
        assert!(explicit.shared_prefix.contains("PROJECT_RULE_MARKER"));
        assert!(explicit.dynamic_project_agents_tail.is_none());

        assert!(!ceo.shared_prefix.contains("PROJECT_RULE_MARKER"));
        assert!(ceo
            .dynamic_project_agents_tail
            .as_deref()
            .is_some_and(|t| t.contains("PROJECT_RULE_MARKER")));

        assert!(explicit.full_text.contains("demo:explicit"));
        assert!(explicit.full_text.contains("read_file, turn.end"));
        assert!(explicit.full_text.contains("proactive-progress-drive"));
        assert!(worker.full_text.contains("operator-driven-coding"));

        if let Err(e) = fs::remove_dir_all(&dir) {
            eprintln!("cleanup {dir:?} warning: {e}");
        }
    }
}
