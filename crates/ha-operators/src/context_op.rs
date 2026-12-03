use ha_types::{CheckpointData, TaskSnapshot};

/// Pure context assembly operator: format active (non-removed) task checkpoints into a compact
/// 2-tier prompt section (concise <=50-char title for older items, title + summary for the last 2).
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
            let ts = if c.created_at.len() >= 10 {
                &c.created_at[..10]
            } else {
                ""
            };
            if idx + 2 >= total {
                format!("- [{} | {}] {} — {}", c.checkpoint_id, ts, title, c.summary)
            } else {
                format!("- [{} | {}] {}", c.checkpoint_id, ts, title)
            }
        })
        .collect();
    format!(
        "## Task Checkpoints (Active History)\n{}",
        lines.join("\n")
    )
}

/// Pure system prompt composer combining base role prompt, memory context, and checkpoint context.
pub fn assemble_turn_system_prompt(
    role_prompt: &str,
    memory_context: &str,
    snap: &TaskSnapshot,
) -> String {
    let ckpt_ctx = build_checkpoints_context_prompt(&snap.checkpoints);
    let mut parts = vec![role_prompt.trim().to_string()];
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
        assert!(out.contains("Old title 1"));
        assert!(!out.contains("Old summary 1"));
        assert!(out.contains("Recent summary 2"));
        assert!(out.contains("Latest summary 3"));
    }
}
