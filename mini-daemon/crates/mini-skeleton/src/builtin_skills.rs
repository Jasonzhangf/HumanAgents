//! Canonical built-in Skills & Engineering Discipline prompt SSOT embedded
//! directly from `crates/ha-config/` via `include_str!` (zero Cargo dep on `ha-*`).

use crate::util::log_warn;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

pub const ENGINEERING_DISCIPLINE_PROMPT: &str =
    include_str!("../../../../crates/ha-config/prompts/items/engineering_discipline.md");

/// Canonical 22 built-in HumanAgent skills matching `crates/ha-config/src/skills.rs`.
pub fn builtin_skill_entries() -> &'static [(&'static str, &'static str)] {
    &[
        ("cua", include_str!("../../../../crates/ha-config/skills/cua/SKILL.md")),
        ("fsm-operator-architecture", include_str!("../../../../crates/ha-config/skills/fsm-operator-architecture/SKILL.md")),
        ("grill-me", include_str!("../../../../crates/ha-config/skills/grill-me/SKILL.md")),
        ("humanagent-cli", include_str!("../../../../crates/ha-config/skills/humanagent-cli/SKILL.md")),
        ("hot-override-evolution", include_str!("../../../../crates/ha-config/skills/hot-override-evolution/SKILL.md")),
        ("image-generation", include_str!("../../../../crates/ha-config/skills/image-generation/SKILL.md")),
        ("in-your-own-words", include_str!("../../../../crates/ha-config/skills/in-your-own-words/SKILL.md")),
        ("internal-collaboration-ticket", include_str!("../../../../crates/ha-config/skills/internal-collaboration-ticket/SKILL.md")),
        ("internal-tools", include_str!("../../../../crates/ha-config/skills/internal-tools/SKILL.md")),
        ("mcp", include_str!("../../../../crates/ha-config/skills/mcp/SKILL.md")),
        ("memory-curation", include_str!("../../../../crates/ha-config/skills/memory-curation/SKILL.md")),
        ("multi-machine-ota", include_str!("../../../../crates/ha-config/skills/multi-machine-ota/SKILL.md")),
        ("operator-driven-coding", include_str!("../../../../crates/ha-config/skills/operator-driven-coding/SKILL.md")),
        ("patrol-sentinel-scripts", include_str!("../../../../crates/ha-config/skills/patrol-sentinel-scripts/SKILL.md")),
        ("proactive-progress-drive", include_str!("../../../../crates/ha-config/skills/proactive-progress-drive/SKILL.md")),
        ("qqbot-channel", include_str!("../../../../crates/ha-config/skills/qqbot-channel/SKILL.md")),
        ("skill-creator", include_str!("../../../../crates/ha-config/skills/skill-creator/SKILL.md")),
        ("table-first-debugging", include_str!("../../../../crates/ha-config/skills/table-first-debugging/SKILL.md")),
        ("tech-master-workbench", include_str!("../../../../crates/ha-config/skills/tech-master-workbench/SKILL.md")),
        ("user-presentation", include_str!("../../../../crates/ha-config/skills/user-presentation/SKILL.md")),
        ("web-search", include_str!("../../../../crates/ha-config/skills/web-search/SKILL.md")),
        ("zterm-file-delivery", include_str!("../../../../crates/ha-config/skills/zterm-file-delivery/SKILL.md")),
    ]
}

/// Static role-to-skill routing table mirroring `crates/ha-config/src/prompt_table.rs`.
pub const ROLE_ROUTED_SKILLS: &[(&str, &[&str])] = &[
    ("ceo", &["in-your-own-words", "grill-me", "internal-collaboration-ticket", "internal-tools", "web-search", "image-generation", "zterm-file-delivery", "multi-machine-ota", "proactive-progress-drive"]),
    ("explicit", &["in-your-own-words", "grill-me", "internal-collaboration-ticket", "internal-tools", "web-search", "image-generation", "zterm-file-delivery", "nn-code", "nn-browser", "proactive-progress-drive"]),
    ("implicit", &["internal-collaboration-ticket", "internal-tools", "fsm-operator-architecture", "operator-driven-coding", "table-first-debugging", "proactive-progress-drive", "web-search", "nn-code", "nn-browser"]),
    ("worker", &["internal-tools", "fsm-operator-architecture", "operator-driven-coding", "table-first-debugging", "web-search", "mcp", "cua", "nn-code", "nn-browser"]),
    ("reviewer", &["internal-collaboration-ticket", "internal-tools", "fsm-operator-architecture", "operator-driven-coding", "table-first-debugging", "mcp", "nn-code", "nn-browser"]),
    ("auditor", &["internal-tools", "operator-driven-coding", "table-first-debugging", "mcp", "nn-code", "nn-browser"]),
    ("tech_master", &[
        "tech-master-workbench", "hot-override-evolution", "fsm-operator-architecture",
        "operator-driven-coding", "table-first-debugging", "proactive-progress-drive",
        "reverse-engineer-anything", "craft-anything", "reverse-workbench",
        "apk-reverse", "ghidra-cli", "binary-reverse-engineering",
        "internal-tools", "web-search", "multi-machine-ota", "mcp", "cua",
        "nn-code", "nn-browser",
    ]),
    ("memory", &["memory-curation", "internal-tools"]),
    ("patrol", &["patrol-sentinel-scripts", "internal-tools", "web-search", "mcp", "nn-code", "nn-browser"]),
];

/// Return the routed skill IDs for a role name (empty slice if unknown).
pub fn routed_skills_for_role(role: &str) -> &'static [&'static str] {
    ROLE_ROUTED_SKILLS
        .iter()
        .find(|(id, _)| *id == role)
        .map(|(_, skills)| *skills)
        .unwrap_or(&[])
}

/// Extract a concise description from YAML frontmatter `description:` or the first body line.
fn extract_skill_description(content: &str) -> String {
    let trimmed = content.trim();
    if let Some(after_open) = trimmed.strip_prefix("---\n") {
        if let Some((frontmatter, _)) = after_open.split_once("\n---") {
            for line in frontmatter.lines() {
                if let Some(rest) = line.trim().strip_prefix("description:") {
                    let val = rest.trim().trim_matches('"').trim_matches('\'');
                    if !val.is_empty() {
                        return val.chars().take(200).collect();
                    }
                }
            }
        }
    }
    trimmed
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && *l != "---" && !l.starts_with('#'))
        .unwrap_or("")
        .chars()
        .take(200)
        .collect()
}

/// Write-if-changed installer placing all 22 built-in skills under `<data_root>/skills/<name>/SKILL.md`.
/// Logs warnings and skips gracefully on read-only or I/O errors; never panics.
pub fn install_builtin_skills(data_root: &Path) {
    let skills_root = data_root.join("skills");
    for (name, content) in builtin_skill_entries() {
        let dir = skills_root.join(name);
        if let Err(err) = fs::create_dir_all(&dir) {
            log_warn(&format!("create builtin skill dir {}", dir.display()), err);
            continue;
        }
        let path = dir.join("SKILL.md");
        let desired = format!("{}\n", content.trim_end());
        if fs::read_to_string(&path).ok().as_deref() == Some(desired.as_str()) {
            continue;
        }
        if let Err(err) = fs::write(&path, desired) {
            log_warn(&format!("write builtin skill {}", path.display()), err);
        }
    }
}

/// List all 22 built-in skills plus any extra user skills discovered in `<data_root>/skills/*/SKILL.md`.
pub fn list_skills_json(data_root: &Path) -> Vec<Value> {
    let skills_root = data_root.join("skills");
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (name, content) in builtin_skill_entries() {
        seen.insert((*name).to_string());
        let skill_path = skills_root.join(name).join("SKILL.md");
        out.push(json!({
            "name": name,
            "path": skill_path.display().to_string(),
            "description": extract_skill_description(content),
            "source": "builtin",
        }));
    }
    if let Ok(entries) = fs::read_dir(&skills_root) {
        let mut user_items = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if seen.contains(&name) {
                continue;
            }
            let skill_path = entry.path().join("SKILL.md");
            if !skill_path.is_file() {
                continue;
            }
            let desc = fs::read_to_string(&skill_path)
                .map(|c| extract_skill_description(&c))
                .unwrap_or_default();
            user_items.push((name, skill_path, desc));
        }
        user_items.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, skill_path, desc) in user_items {
            out.push(json!({
                "name": name,
                "path": skill_path.display().to_string(),
                "description": desc,
                "source": "user",
            }));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::now_ms;
    use std::path::PathBuf;

    #[test]
    fn builtin_skills_embed_all_22_and_include_pr582_additions() {
        let entries = builtin_skill_entries();
        assert_eq!(entries.len(), 22);
        let names: BTreeSet<&str> = entries.iter().map(|(n, _)| *n).collect();
        for required in [
            "operator-driven-coding",
            "table-first-debugging",
            "proactive-progress-drive",
            "fsm-operator-architecture",
        ] {
            assert!(names.contains(required), "missing builtin skill {required}");
        }
        assert!(ENGINEERING_DISCIPLINE_PROMPT.contains("Engineering Discipline"));
    }

    #[test]
    fn install_and_list_skills_include_builtin_and_user_skills() {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("mini-skeleton-skills-{}", now_ms()));
        fs::create_dir_all(&dir).expect("create skills test dir");
        install_builtin_skills(&dir);
        let user_dir = dir.join("skills").join("custom-local");
        fs::create_dir_all(&user_dir).expect("create user skill dir");
        fs::write(
            user_dir.join("SKILL.md"),
            "---\nname: custom-local\ndescription: Local custom skill.\n---\n# Custom\n",
        )
        .expect("write user skill");

        let skills = list_skills_json(&dir);
        assert!(skills.len() >= 23, "expected 22 builtin + 1 user skill, got {}", skills.len());
        let names: BTreeSet<&str> = skills
            .iter()
            .filter_map(|v| v.get("name").and_then(Value::as_str))
            .collect();
        assert!(names.contains("operator-driven-coding"));
        assert!(names.contains("table-first-debugging"));
        assert!(names.contains("proactive-progress-drive"));
        assert!(names.contains("custom-local"));

        if let Err(err) = fs::remove_dir_all(&dir) {
            eprintln!("cleanup {dir:?} warning: {err}");
        }
    }
}
