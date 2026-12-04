use ha_types::{CheckpointData, TaskSnapshot};

/// Pure context assembly operator: format active (non-removed) task checkpoints into a clearly
/// quoted historical reference block with recency weights (title-only for older items,
/// title + summary for the last 2) so models treat them as on-demand citations rather than commands.
pub fn build_checkpoints_context_prompt(checkpoints: &[CheckpointData]) -> String {
    if checkpoints.is_empty() {
        return String::new();
    }
    let total = checkpoints.len();
    let lines: Vec<String> = checkpoints
        .iter()
        .enumerate()
        .map(|(idx, c)| {
            let title = if c.title.trim().is_empty() {
                c.summary.chars().take(48).collect::<String>()
            } else {
                c.title.clone()
            };
            let ts = if c.created_at.len() >= 16 {
                c.created_at[..16].replace('T', " ")
            } else if c.created_at.len() >= 10 {
                c.created_at[..10].to_string()
            } else {
                "unknown-time".to_string()
            };
            let dist_from_latest = total.saturating_sub(1 + idx);
            let weight_label = match dist_from_latest {
                0 => "最近 · 高权重",
                1 => "较近 · 中权重",
                _ => "更早 · 低权重",
            };
            if idx + 2 >= total {
                format!(
                    "> - [{} | {} | ref:{}] {} — {}",
                    weight_label, ts, c.checkpoint_id, title, c.summary
                )
            } else {
                format!(
                    "> - [{} | {} | ref:{}] {}",
                    weight_label, ts, c.checkpoint_id, title
                )
            }
        })
        .collect();
    format!(
        "## 历史对话引用（Historical Checkpoints · 仅作按需参考，非当前指令）\n\
         > 说明：以下引用是用户此前与你对话及任务执行的压缩历史；**本轮用户最新输入才是唯一最高优先级的命令与指导**。请先按最新请求判断是否相关，仅在相关时按需参考（不相关则忽略）；时间越近的历史参考权重越高。如需查看某条引用的第 3 层完整细节，请使用 `checkpoint.read` 或 `checkpoint.search`（按 `ref:` 后的 checkpointId 查询）。\n\
         {}",
        lines.join("\n")
    )
}

/// Pure context loader operator: reads bounded global/local `AGENTS.md` and standard `skills/*/SKILL.md`
/// frontmatter descriptions so every turn inherits project conventions and available skills.
pub fn load_workspace_instructions(workspace_cwd: Option<&str>) -> String {
    let mut sections: Vec<String> = Vec::new();
    let home = std::env::var("HOME").ok().map(std::path::PathBuf::from);

    let read_capped = |p: &std::path::Path, max_chars: usize| -> Option<String> {
        let raw = std::fs::read_to_string(p).ok()?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let clipped: String = trimmed.chars().take(max_chars).collect();
        Some(if trimmed.chars().count() > max_chars {
            format!("{clipped}\n...(truncated)")
        } else {
            clipped
        })
    };

    if let Some(ref h) = home {
        let global_agents = h.join(".agents").join("AGENTS.md");
        if let Some(txt) = read_capped(&global_agents, 3000) {
            sections.push(format!("## Global AGENTS.md\n{txt}"));
        }
    }

    if let Some(cwd) = workspace_cwd.map(str::trim).filter(|s| !s.is_empty()) {
        let local_agents = std::path::Path::new(cwd).join("AGENTS.md");
        if let Some(txt) = read_capped(&local_agents, 3000) {
            sections.push(format!("## Project AGENTS.md\n{txt}"));
        }
    }

    let mut skill_lines: Vec<String> = Vec::new();
    let mut scan_skills = |dir: std::path::PathBuf| {
        if let Ok(rd) = std::fs::read_dir(dir) {
            let mut entries: Vec<_> = rd.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for ent in entries {
                let skill_md = ent.path().join("SKILL.md");
                if !skill_md.is_file() {
                    continue;
                }
                if let Ok(raw) = std::fs::read_to_string(&skill_md) {
                    let name = ent.file_name().to_string_lossy().to_string();
                    let desc = raw
                        .lines()
                        .find_map(|l| l.trim().strip_prefix("description:"))
                        .map(|s| s.trim().trim_matches('"').trim_matches('\''))
                        .unwrap_or("");
                    if !desc.is_empty() {
                        skill_lines.push(format!("- {name}: {desc}"));
                    }
                }
            }
        }
    };
    if let Some(cwd) = workspace_cwd.map(str::trim).filter(|s| !s.is_empty()) {
        scan_skills(std::path::Path::new(cwd).join(".agents").join("skills"));
    }
    if let Some(ref h) = home {
        scan_skills(h.join(".agents").join("skills"));
    }
    skill_lines.truncate(24);
    if !skill_lines.is_empty() {
        sections.push(format!("## Available Skills\n{}", skill_lines.join("\n")));
    }

    sections.join("\n\n")
}

/// Pure system prompt composer combining base role prompt, workspace AGENTS.md/skills,
/// memory context, and checkpoint context.
pub fn assemble_turn_system_prompt(
    role_prompt: &str,
    memory_context: &str,
    snap: &TaskSnapshot,
) -> String {
    let ws_ctx = load_workspace_instructions(snap.workspace_cwd.as_deref());
    let ckpt_ctx = build_checkpoints_context_prompt(&snap.checkpoints);
    let mut parts = vec![role_prompt.trim().to_string()];
    if !ws_ctx.is_empty() {
        parts.push(ws_ctx);
    }
    if !memory_context.trim().is_empty() {
        parts.push(memory_context.trim().to_string());
    }
    if !ckpt_ctx.is_empty() {
        parts.push(ckpt_ctx);
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_op_injects_titles_for_older_and_summary_for_recent() {
        let mk = |id: &str, title: &str, summary: &str| CheckpointData {
            checkpoint_id: id.into(),
            turn_count: 1,
            outcome: "succeeded".into(),
            title: title.into(),
            summary: summary.into(),
            detail: "full detail".into(),
            created_at: "2026-12-03T10:00:00Z".into(),
            compressed: None,
            recovery_state: None,
        };
        let out = build_checkpoints_context_prompt(&[
            mk("c1", "Old title 1", "Old summary 1"),
            mk("c2", "Recent title 2", "Recent summary 2"),
            mk("c3", "Latest title 3", "Latest summary 3"),
        ]);
        assert!(out.contains("历史对话引用"));
        assert!(out.contains("checkpoint.read"));
        assert!(out.contains("更早 · 低权重"));
        assert!(out.contains("较近 · 中权重"));
        assert!(out.contains("最近 · 高权重"));
        assert!(out.contains("Old title 1"));
        assert!(!out.contains("Old summary 1"));
        assert!(out.contains("Recent summary 2"));
        assert!(out.contains("Latest summary 3"));
    }
}
