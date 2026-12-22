use super::*;

/// Deterministic 64-character clamp for OpenAI Responses / Codex `prompt_cache_key`
/// (aligned with `pi-ai`'s `clampOpenAIPromptCacheKey`). Short keys pass through unchanged;
/// overlong keys preserve a readable prefix plus a 16-hex-char SHA-256 suffix.
pub fn clamp_prompt_cache_key(raw: &str) -> String {
    use sha2::{Digest, Sha256};
    const MAX_LEN: usize = 64;
    if raw.len() <= MAX_LEN {
        return raw.to_string();
    }
    let digest = Sha256::digest(raw.as_bytes());
    let mut hash16 = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write;
        let _ = write!(&mut hash16, "{b:02x}");
    }
    let prefix_budget = MAX_LEN - 1 - hash16.len();
    let prefix: String = raw
        .chars()
        .take(prefix_budget)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string();
    format!("{prefix}-{hash16}")
}

/// Pure prompt cache key builder scoped by `(task_scope | project, role/subagent_role, surface)`.
/// When `task_scope` is provided (all live task turns), isolates each concurrent task's KV cache
/// slot (`ha-task-<task_id>-<role>`) so parallel Implicit / Worker / Subagent tasks in the same
/// project never overwrite each other's cache prefix or sticky routing state, while keeping every
/// step and resume of the same task on the exact same key. When `task_scope` is `None` (e.g.
/// pre-task intake), falls back to `(project, surface, role)`. Always clamped to `<= 64` chars.
pub fn build_prompt_cache_key(
    project_scope: Option<&str>,
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    surface: &str,
    task_scope: Option<&str>,
) -> String {
    let scope = project_scope
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
    let role_tag = ha_config::prompt_profile(role, subagent_role).id;
    let surf = surface.trim();
    let task_id_opt = parse_gate::first_non_empty(&[task_scope.as_deref()]);
    let raw = if let Some(tid) = task_id_opt {
        if surf.is_empty() || surf == "turn" {
            format!("ha-task-{tid}-{role_tag}")
        } else {
            format!("ha-task-{tid}-{surf}-{role_tag}")
        }
    } else if surf.is_empty() || surf == "turn" {
        format!("ha-proj-{scope}-{role_tag}")
    } else {
        format!("ha-proj-{scope}-{surf}-{role_tag}")
    };
    clamp_prompt_cache_key(&raw)
}

/// Pure stable project memory reference message placed directly after the frozen system prompt
/// so cross-task and cross-turn requests in the same project reuse the memory KV-cache prefix
/// independently of per-turn checkpoint growth.
pub fn build_memory_reference_message(memory_context: &str) -> Option<String> {
    let trimmed = memory_context.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(format!(
            "<project-memory-reference>\n{trimmed}\n</project-memory-reference>"
        ))
    }
}

/// Pure persona & user-profile reference message for Explicit/CEO agents ONLY.
/// Places lower-churn `SOUL.md` ahead of continuously updated `USER.md` so updates to `USER.md`
/// preserve the `SOUL.md` prefix. Missing or empty files are silently omitted; returns `None`
/// when neither file has content so no empty block pollutes the prompt or KV cache.
pub fn build_persona_and_user_reference_message(
    soul_md: Option<&str>,
    user_md: Option<&str>,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(s) = parse_gate::first_non_empty(&[soul_md.as_deref()]) {
        parts.push(format!("## Agent 人格与沟通习惯 (SOUL.md)\n{s}"));
    }
    if let Some(u) = parse_gate::first_non_empty(&[user_md.as_deref()]) {
        parts.push(format!("## 用户偏好与沟通习惯 (USER.md)\n{u}"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!(
            "<persona-and-user-profile>\n{}\n</persona-and-user-profile>",
            parts.join("\n\n")
        ))
    }
}

/// Pure append-only historical checkpoints reference message placed AFTER stable memory and
/// directive so checkpoint growth only appends bytes at the tail.
pub fn build_checkpoints_reference_message(checkpoints: &[CheckpointData]) -> Option<String> {
    wrap_history(build_checkpoints_context_prompt(checkpoints))
}

pub fn wrap_history(ckpt_ctx: String) -> Option<String> {
    if ckpt_ctx.is_empty() {
        None
    } else {
        Some(format!(
            "<historical-checkpoints-reference>\n{ckpt_ctx}\n</historical-checkpoints-reference>"
        ))
    }
}

/// Lightweight step/clock anchor injected at turn start or when elapsed >= 10 minutes.
pub fn build_step_clock_anchor(turn: u64, step: usize, now_iso: &str, elapsed_secs: Option<u64>) -> String {
    let ts = if now_iso.len() >= 16 {
        now_iso[..16].replace('T', " ")
    } else {
        now_iso.to_string()
    };
    match elapsed_secs {
        Some(s) if s >= 60 => format!("[Turn {turn} / Step {step} | {ts} UTC | 距上次交互 {}m{}s]", s / 60, s % 60),
        Some(s) => format!("[Turn {turn} / Step {step} | {ts} UTC | 距上次交互 {s}s]"),
        None => format!("[Turn {turn} / Step {step} | {ts} UTC]"),
    }
}
use pipeline_runtime::operators::parse_gate;
