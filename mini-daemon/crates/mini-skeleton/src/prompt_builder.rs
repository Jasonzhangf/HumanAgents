//! Role-aware static system prompt builder for BP1-BP4 prefix pinning.
//! Combines declarative role prompt instructions, workspace cwd, available tool guidance,
//! and a bounded excerpt of `<workspace_cwd>/AGENTS.md` when present.

use crate::declarative_host::DeclarativeSnapshot;
use crate::turn_telemetry::truncate_chars;
use mini_config::TOOL_SCHEMA_V2_MANIFEST;
use std::fs;
use std::path::Path;

const MAX_AGENTS_MD_CHARS: usize = 3_000;

/// Assemble a stable, cache-friendly system prompt for an agent turn.
pub fn build_role_system_prompt(
    pinned: &DeclarativeSnapshot,
    role: &str,
    agent_key: &str,
    workspace_cwd: &Path,
    allowed_tools: &[String],
) -> String {
    let role_prefix = pinned
        .bundle
        .role_prompts
        .get(role)
        .map(|r| r.system_prefix.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("You are a disciplined HumanAgent autonomous engineering assistant.");

    let tool_list: Vec<&str> = TOOL_SCHEMA_V2_MANIFEST
        .iter()
        .filter(|spec| allowed_tools.is_empty() || allowed_tools.iter().any(|a| a == spec.name))
        .map(|spec| spec.name)
        .collect();

    let mut sections = vec![format!("# Role ({role} / {agent_key})\n{role_prefix}")];
    if matches!(
        role,
        "explicit" | "implicit" | "worker" | "reviewer" | "auditor" | "tech_master"
    ) {
        sections.push(crate::builtin_skills::ENGINEERING_DISCIPLINE_PROMPT.trim().to_string());
    }
    sections.push(format!("# Workspace\nWorking directory: {}", workspace_cwd.display()));
    sections.push(format!(
        "# Tools\nUse only the declared tools below. Prefer minimal targeted edits, verify outcomes, and call `ask.user` only when human input is required. Conclude explicit task runs with `turn.end`.\nAvailable tools ({}): {}",
        tool_list.len(),
        tool_list.join(", ")
    ));
    let routed = crate::builtin_skills::routed_skills_for_role(role);
    if !routed.is_empty() {
        sections.push(format!("# Routed Skills\n{}", routed.join(", ")));
    }

    let agents_path = workspace_cwd.join("AGENTS.md");
    if agents_path.is_file() {
        if let Ok(raw) = fs::read_to_string(&agents_path) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                sections.push(format!(
                    "# Project AGENTS.md (excerpt)\n{}",
                    truncate_chars(trimmed, MAX_AGENTS_MD_CHARS)
                ));
            }
        }
    }

    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::declarative_host::DeclarativeHost;
    use crate::util::now_ms;
    use std::path::PathBuf;

    #[test]
    fn prompt_builder_includes_role_cwd_tools_and_agents_md() {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("mini-skeleton-prompt-{}", now_ms()));
        fs::create_dir_all(&dir).expect("create prompt test dir");
        let agents_md = format!("PROJECT_RULE_MARKER\n{}", "x".repeat(4000));
        fs::write(dir.join("AGENTS.md"), agents_md).expect("write AGENTS.md");

        let host = DeclarativeHost::boot(dir.clone()).expect("init declarative host");
        let snap = host.snapshot();
        let prompt = build_role_system_prompt(
            &snap,
            "explicit",
            "demo:explicit",
            &dir,
            &["read_file".to_string(), "turn.end".to_string()],
        );
        assert!(prompt.contains("demo:explicit"));
        assert!(prompt.contains(&dir.display().to_string()));
        assert!(prompt.contains("read_file, turn.end"));
        assert!(prompt.contains("PROJECT_RULE_MARKER"));
        assert!(prompt.contains("Engineering Discipline"));
        assert!(prompt.contains("proactive-progress-drive"));
        assert!(prompt.len() < 5200, "AGENTS.md excerpt must stay bounded");

        let worker_prompt = build_role_system_prompt(&snap, "worker", "demo:worker-1", &dir, &[]);
        assert!(worker_prompt.contains("Engineering Discipline"));
        assert!(worker_prompt.contains("operator-driven-coding"));
        assert!(worker_prompt.contains("table-first-debugging"));

        let implicit_prompt =
            build_role_system_prompt(&snap, "implicit", "demo:implicit", &dir, &[]);
        assert!(implicit_prompt.contains("Engineering Discipline"));
        assert!(implicit_prompt.contains("proactive-progress-drive"));
        assert!(implicit_prompt.contains("operator-driven-coding"));
        assert!(implicit_prompt.contains("table-first-debugging"));

        if let Err(e) = fs::remove_dir_all(&dir) {
            eprintln!("cleanup {dir:?} warning: {e}");
        }
    }
}
