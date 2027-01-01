//! Full-blooded KV-Cache (BP1–BP4), structured Checkpoints (`HISTORY` policy + `turn.compacted`),
//! stable reference prefix messages, `$skill` tail injection, and warm `LiveTurnContext` lifecycle.

use crate::declarative_host::DeclarativeSnapshot;
use crate::prompt_builder::{assemble_role_system_prompt, AssembledSystemPrompt};
use crate::runtime::MiniRuntime;
use crate::turn_loop::{MultiTurnOutcome, MultiTurnRequest};
use crate::turn_telemetry::{append_journal_kv, truncate_chars};
use crate::util::{log_warn, now_ms, now_rfc3339};
use mini_config::{
    CheckpointBranchStatus, CheckpointCompactionStatus, CheckpointData, CheckpointKind,
    CompressedCheckpoint, JournalEntry, MemoryEntryStatus, MessageRole, ModelMessage, TaskStatus,
    CURRENT_POLICY_VERSION, CURRENT_TOOL_SCHEMA_VERSION,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

pub const HISTORY_RECENT: usize = 10;
pub const HISTORY_DETAIL_CHARS: usize = 1024;
pub const HISTORY_SUMMARY_CHARS: usize = 240;
pub const HISTORY_TITLE_CHARS: usize = 50;
pub const DEFAULT_RETAIN_WATERMARK_PERCENT: usize = 45;
pub const FOLD_EVENT: &str = "turn.compacted";

const MAX_MEMORY_REF_CHARS: usize = 3_000;
const MAX_PERSONA_REF_CHARS: usize = 2_000;
const MAX_INLINE_SKILL_CHARS: usize = 4_000;

/// Cached warm multi-turn conversation prefix retained across non-terminal turns
/// below the 45% context watermark (matching legacy `finalize.rs`).
#[derive(Debug, Clone)]
pub struct LiveTurnContext {
    pub system_prefix: String,
    pub system_shared_prefix: String,
    pub system_role_suffix: String,
    pub messages: Vec<ModelMessage>,
    pub checkpoint_count: usize,
    pub seen_journal_len: usize,
    pub prompt_cache_key: String,
    pub role: String,
}

/// Output of `assemble_or_resume_turn_context`.
#[derive(Debug, Clone)]
pub struct AssembledTurnContext {
    pub system: AssembledSystemPrompt,
    pub messages: Vec<ModelMessage>,
    pub prompt_cache_key: String,
    pub checkpoint_count: usize,
    pub seen_journal_len: usize,
    pub resumed_warm: bool,
}

fn fnv1a_64_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in bytes {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

/// Deterministic `<= 64`-char `prompt_cache_key` builder matching legacy `reference_messages.rs`
/// (uses 64-bit FNV-1a suffix when > 64 chars; zero redundant SHA-256).
pub fn build_prompt_cache_key(
    project_scope: Option<&str>,
    role: &str,
    task_id: Option<&str>,
) -> String {
    let scope = project_scope
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("global");
    let role_tag = role.trim();
    let raw = if let Some(tid) = task_id.map(str::trim).filter(|s| !s.is_empty()) {
        format!("ha-task-{tid}-{role_tag}")
    } else {
        format!("ha-proj-{scope}-{role_tag}")
    };
    if raw.len() <= 64 {
        return raw;
    }
    let suffix = fnv1a_64_hex(raw.as_bytes());
    let prefix_budget = 64 - 1 - suffix.len();
    let prefix: String = raw
        .chars()
        .take(prefix_budget)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string();
    format!("{prefix}-{suffix}")
}

/// Resolve folded checkpoint IDs from the latest `turn.compacted` journal entry.
/// Ordinary checkpoint appends NEVER move this boundary.
pub fn folded_checkpoint_ids<'a>(entries: &'a [JournalEntry], recent: usize) -> HashSet<&'a str> {
    let Some(index) = entries.iter().rposition(|e| e.kind == FOLD_EVENT) else {
        return HashSet::new();
    };
    let history = &entries[..index];
    if let Some(anchor) = entries[index].data.get("historyThroughId").and_then(Value::as_str) {
        let mut ids = HashSet::new();
        for entry in history.iter().filter(|e| e.kind == "checkpoint") {
            if let Some(cid) = entry.data.get("checkpointId").and_then(Value::as_str) {
                ids.insert(cid);
                if cid == anchor {
                    return ids;
                }
            }
        }
        return HashSet::new();
    }
    history
        .iter()
        .rev()
        .filter_map(|e| {
            (e.kind == "checkpoint")
                .then(|| e.data.get("checkpointId").and_then(Value::as_str))
                .flatten()
        })
        .skip(recent)
        .collect()
}

/// Render persisted `CheckpointData` entries into `<historical-checkpoints-reference>`
/// using legacy `HISTORY` policy (folded -> concise title/summary, recent -> structured detail).
pub fn build_checkpoints_reference_message(
    checkpoints: &[CheckpointData],
    entries: &[JournalEntry],
) -> Option<String> {
    if checkpoints.is_empty() {
        return None;
    }
    let folded = folded_checkpoint_ids(entries, HISTORY_RECENT);
    let mut blocks = Vec::with_capacity(checkpoints.len());
    for cp in checkpoints {
        let is_folded = folded.contains(cp.checkpoint_id.as_str());
        if is_folded {
            let text = cp
                .summary
                .lines()
                .next()
                .unwrap_or("")
                .trim();
            let short = truncate_chars(text, HISTORY_SUMMARY_CHARS.min(HISTORY_TITLE_CHARS * 4));
            blocks.push(format!("- [{}] {}", cp.checkpoint_id, short));
            continue;
        }
        let mut parts = vec![format!("### Checkpoint {} (turn {})", cp.checkpoint_id, cp.turn_count)];
        if let Some(ref c) = cp.compressed {
            if let Some(ref p) = c.purpose.as_deref().filter(|s| !s.trim().is_empty()) {
                parts.push(format!("Purpose: {}", truncate_chars(p.trim(), HISTORY_SUMMARY_CHARS)));
            }
            if let Some(ref p) = c.process.as_deref().filter(|s| !s.trim().is_empty()) {
                parts.push(format!("Process: {}", truncate_chars(p.trim(), HISTORY_DETAIL_CHARS)));
            }
            if let Some(ref r) = c.result.as_deref().filter(|s| !s.trim().is_empty()) {
                parts.push(format!("Result: {}", truncate_chars(r.trim(), HISTORY_DETAIL_CHARS)));
            }
            if !c.key_facts.is_empty() {
                parts.push(format!("Facts: {}", c.key_facts.join("; ")));
            }
        }
        let summary_clean = cp.summary.trim();
        if !summary_clean.is_empty() {
            parts.push(truncate_chars(summary_clean, HISTORY_DETAIL_CHARS));
        }
        blocks.push(parts.join("\n"));
    }
    if blocks.is_empty() {
        None
    } else {
        Some(format!(
            "<historical-checkpoints-reference>\n{}\n</historical-checkpoints-reference>",
            blocks.join("\n\n")
        ))
    }
}

fn load_checkpoints_for_context(rt: &MiniRuntime, task_id: &str, entries: &[JournalEntry]) -> Vec<CheckpointData> {
    if let Ok(list) = rt.store.list_checkpoints(task_id) {
        if !list.is_empty() {
            return list;
        }
    }
    // Fallback to journal `checkpoint` entries when checkpoint files are absent on disk.
    entries
        .iter()
        .filter(|e| e.kind == "checkpoint")
        .map(|e| {
            let cp_id = e
                .data
                .get("checkpointId")
                .and_then(Value::as_str)
                .unwrap_or("cp-unknown")
                .to_string();
            let summary = e
                .data
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let turn_count = e.data.get("turnCount").and_then(Value::as_u64).unwrap_or(0);
            CheckpointData {
                checkpoint_id: cp_id,
                summary,
                detail: String::new(),
                created_at: e.ts.clone(),
                turn_count,
                parent_checkpoint_id: None,
                kind: CheckpointKind::AutoRotation,
                compaction_status: CheckpointCompactionStatus::MechanicalOnly,
                branch_status: CheckpointBranchStatus::Active,
                journal_from_seq: Some(e.seq),
                journal_to_seq: Some(e.seq),
                tags: Vec::new(),
                compressed: None,
                recovery_state: None,
                policy_version: None,
                tool_schema_version: None,
                extra: BTreeMap::new(),
            }
        })
        .collect()
}

fn build_memory_reference_message(rt: &MiniRuntime, project_id: Option<&str>) -> Option<String> {
    let snap = rt.store.snapshot();
    let lines: Vec<String> = snap
        .memory
        .values()
        .filter(|m| m.status == MemoryEntryStatus::Approved)
        .filter(|m| match (project_id, m.project_id.as_deref()) {
            (Some(pid), Some(mp)) => pid == mp,
            (_, None) => true,
            (None, Some(_)) => false,
        })
        .map(|m| format!("- [{}] {}", m.title.trim(), truncate_chars(m.content.trim(), 240)))
        .collect();
    if lines.is_empty() {
        return None;
    }
    let body = truncate_chars(&lines.join("\n"), MAX_MEMORY_REF_CHARS);
    Some(format!("<project-memory-reference>\n{body}\n</project-memory-reference>"))
}

fn build_persona_and_user_reference_message(role: &str) -> Option<String> {
    if !mini_config::role_includes_persona_profile(role) {
        return None;
    }
    let home = std::env::var("HOME").ok()?;
    let home_path = Path::new(&home);
    let mut parts = Vec::new();
    let soul_path = home_path.join(".humanagent").join("SOUL.md");
    if let Ok(raw) = fs::read_to_string(&soul_path) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            parts.push(format!(
                "## Agent 人格与沟通习惯 (SOUL.md)\n{}",
                truncate_chars(trimmed, MAX_PERSONA_REF_CHARS / 2)
            ));
        }
    }
    for user_rel in [".humanagent/USER.md", ".codex/USER.md"] {
        let up = home_path.join(user_rel);
        if let Ok(raw) = fs::read_to_string(&up) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                parts.push(format!(
                    "## 用户偏好与沟通习惯 (USER.md)\n{}",
                    truncate_chars(trimmed, MAX_PERSONA_REF_CHARS)
                ));
                break;
            }
        }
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

/// Detect `$<skill-name>` tokens in user text and append skill file bodies strictly at the
/// tail of that user message so earlier BP1–BP4 prefix bytes never move.
pub fn attach_inline_skills_if_mentioned(data_root: &Path, text: &str) -> String {
    if !text.contains('$') {
        return text.to_string();
    }
    let mut seen = HashSet::new();
    let mut appended = Vec::new();
    for token in text.split_whitespace() {
        let Some(rest) = token.strip_prefix('$') else {
            continue;
        };
        let skill_name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        if skill_name.is_empty() || !seen.insert(skill_name.clone()) {
            continue;
        }
        let path = data_root.join("skills").join(&skill_name).join("SKILL.md");
        if path.is_file() {
            if let Ok(raw) = fs::read_to_string(&path) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    appended.push(format!(
                        "<skill name=\"{skill_name}\">\n{}\n</skill>",
                        truncate_chars(trimmed, MAX_INLINE_SKILL_CHARS)
                    ));
                }
            }
        }
    }
    if appended.is_empty() {
        text.to_string()
    } else {
        format!("{text}\n\n{}", appended.join("\n\n"))
    }
}

fn format_journal_delta_lines(entries: &[JournalEntry]) -> Vec<String> {
    let mut lines = Vec::new();
    for e in entries {
        match e.kind.as_str() {
            "tool.result" => {
                let name = e.data.get("name").and_then(Value::as_str).unwrap_or("tool");
                let ok = e.data.get("ok").and_then(Value::as_bool).unwrap_or(true);
                let out = e.data.get("output").and_then(Value::as_str).unwrap_or("");
                lines.push(format!("[tool:{name} ok={ok}] {}", truncate_chars(out, 220)));
            }
            "model.text" => {
                let txt = e.data.get("text").and_then(Value::as_str).unwrap_or("");
                if !txt.trim().is_empty() {
                    lines.push(format!("[assistant] {}", truncate_chars(txt.trim(), 220)));
                }
            }
            "task.steered" | "task.input" | "task.handoff" | "user.input" => {
                let txt = e
                    .data
                    .get("message")
                    .or_else(|| e.data.get("text"))
                    .or_else(|| e.data.get("directive"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !txt.trim().is_empty() {
                    lines.push(format!("[{}] {}", e.kind, truncate_chars(txt.trim(), 320)));
                }
            }
            _ => {}
        }
    }
    if lines.len() > 24 {
        lines.split_off(lines.len() - 24)
    } else {
        lines
    }
}

pub(crate) fn user_msg(content: String) -> ModelMessage {
    ModelMessage {
        role: MessageRole::User,
        content,
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        extra: BTreeMap::new(),
    }
}

/// Append a steer/wake note as a trailing User message with inline `$skill` expansion.
pub(crate) fn push_steer_note(data_root: &Path, messages: &mut Vec<ModelMessage>, note: &str) {
    messages.push(user_msg(attach_inline_skills_if_mentioned(data_root, note)));
}

/// Assemble a cold BP1–BP4 layered message context OR continue a warm `LiveTurnContext`
/// when `role`, `system_prefix`, and `checkpoint_count` still match.
pub fn assemble_or_resume_turn_context(
    rt: &MiniRuntime,
    pinned: &DeclarativeSnapshot,
    req: &MultiTurnRequest,
    ws_root: &Path,
    role_allowed: &[String],
) -> AssembledTurnContext {
    let system = assemble_role_system_prompt(
        pinned,
        &req.role,
        &req.agent_key,
        ws_root,
        rt.data_root(),
        role_allowed,
    );
    let prompt_cache_key = build_prompt_cache_key(
        req.project_id.as_deref(),
        &req.role,
        Some(&req.task_id),
    );
    let entries = rt
        .store
        .read_journal(&req.task_id)
        .map(|r| r.records)
        .unwrap_or_default();
    let checkpoints = load_checkpoints_for_context(rt, &req.task_id, &entries);
    let cp_count = checkpoints.len();
    let seen_len = entries.len();

    // Warm continue/refresh when cached LiveTurnContext matches system + role + checkpoints.
    if req.scripted_steps.is_empty() {
        let cached_opt = rt
            .live_turn_contexts
            .lock()
            .ok()
            .and_then(|map| map.get(&req.task_id).cloned());
        if let Some(mut cached) = cached_opt {
            if cached.role == req.role
                && cached.system_prefix == system.full_text
                && cached.checkpoint_count == cp_count
                && seen_len >= cached.seen_journal_len
            {
                let delta_entries = &entries[cached.seen_journal_len..];
                let delta_lines = format_journal_delta_lines(delta_entries);
                let mut tail_parts = Vec::new();
                if !delta_lines.is_empty() {
                    tail_parts.push(format!("[Since Last Turn]\n{}", delta_lines.join("\n")));
                }
                let trimmed_req = req.message.trim();
                if !trimmed_req.is_empty() {
                    let already_in_context = cached
                        .messages
                        .iter()
                        .any(|m| m.role == MessageRole::User && m.content.contains(trimmed_req))
                        || delta_lines.iter().any(|l| l.contains(trimmed_req));
                    if !already_in_context {
                        tail_parts.push(req.message.clone());
                    }
                }
                if tail_parts.is_empty()
                    && cached
                        .messages
                        .last()
                        .is_some_and(|m| m.role == MessageRole::Assistant)
                {
                    tail_parts.push(
                        "[Wakeup] Continue from current verified state and advance the next concrete step."
                            .to_string(),
                    );
                }
                if !tail_parts.is_empty() {
                    let combined =
                        attach_inline_skills_if_mentioned(rt.data_root(), &tail_parts.join("\n\n"));
                    cached.messages.push(user_msg(combined));
                }
                return AssembledTurnContext {
                    system,
                    messages: cached.messages,
                    prompt_cache_key,
                    checkpoint_count: cp_count,
                    seen_journal_len: seen_len,
                    resumed_warm: true,
                };
            }
        }
    }

    // Cold rebuild: [System, (Memory), (Persona/User), (Checkpoints), User(directive + post-cp tail)]
    let mut messages = Vec::with_capacity(5);
    messages.push(ModelMessage {
        role: MessageRole::System,
        content: system.full_text.clone(),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        extra: BTreeMap::new(),
    });
    if req.scripted_steps.is_empty() {
        if let Some(mem_ref) = build_memory_reference_message(rt, req.project_id.as_deref()) {
            messages.push(user_msg(mem_ref));
        }
        if let Some(persona_ref) = build_persona_and_user_reference_message(&req.role) {
            messages.push(user_msg(persona_ref));
        }
        if let Some(cp_ref) = build_checkpoints_reference_message(&checkpoints, &entries) {
            messages.push(user_msg(cp_ref));
        }
    }

    let post_cp_start = entries
        .iter()
        .rposition(|e| e.kind == "checkpoint")
        .map(|i| i + 1)
        .unwrap_or(0);
    let mut user_parts = vec![req.message.clone()];
    if let Some(ref dyn_agents) = system.dynamic_project_agents_tail {
        user_parts.push(dyn_agents.clone());
    }
    if !req.record_user_chat && req.scripted_steps.is_empty() {
        let tail_lines = format_journal_delta_lines(&entries[post_cp_start..]);
        if !tail_lines.is_empty() {
            user_parts.push(format!("[Prior Progress Recap]\n{}", tail_lines.join("\n")));
        }
    }
    let final_user =
        attach_inline_skills_if_mentioned(rt.data_root(), &user_parts.join("\n\n"));
    messages.push(user_msg(final_user));

    AssembledTurnContext {
        system,
        messages,
        prompt_cache_key,
        checkpoint_count: cp_count,
        seen_journal_len: seen_len,
        resumed_warm: false,
    }
}

fn is_terminal_turn_outcome(rt: &MiniRuntime, task_id: &str, outcome: &MultiTurnOutcome) -> bool {
    if outcome.stopped {
        return true;
    }
    if let Some(st) = outcome.turn_end_status.as_deref() {
        if mini_config::is_terminal_complete_turn_end_status(st) {
            return true;
        }
    }
    rt.store
        .snapshot()
        .tasks
        .get(task_id)
        .is_some_and(|t| matches!(t.status, TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiveContextDisposition {
    Clear,
    Retain,
}

#[derive(Debug, Clone, Copy)]
struct LiveContextRetentionRule {
    when: fn(bool, bool, bool) -> bool,
    disposition: LiveContextDisposition,
}

// @table:decisions object=LiveTurnContextRetention module=context_assembly
const LIVE_CONTEXT_RETENTION_TABLE: &[LiveContextRetentionRule] = &[
    LiveContextRetentionRule {
        when: |terminal, _, _| terminal,
        disposition: LiveContextDisposition::Clear,
    },
    LiveContextRetentionRule {
        when: |_, compacted, _| compacted,
        disposition: LiveContextDisposition::Clear,
    },
    LiveContextRetentionRule {
        when: |_, _, exceeds_watermark| exceeds_watermark,
        disposition: LiveContextDisposition::Clear,
    },
    LiveContextRetentionRule {
        when: |_, _, _| true,
        disposition: LiveContextDisposition::Retain,
    },
];

fn decide_live_context_disposition(
    terminal: bool,
    compacted_this_turn: bool,
    exceeds_watermark: bool,
) -> LiveContextDisposition {
    appsdk_table_engine::decide(
        LIVE_CONTEXT_RETENTION_TABLE,
        appsdk_table_engine::Mode::Ordered,
        |row| (row.when)(terminal, compacted_this_turn, exceeds_watermark),
        |row| Ok(row.disposition),
    )
    .ok()
    .and_then(|v| v.into_iter().next())
    .unwrap_or(LiveContextDisposition::Clear)
}

/// Retain or clear `LiveTurnContext` at turn exit via `LIVE_CONTEXT_RETENTION_TABLE`
/// and the hot-reloadable `BedrockTunables` context watermark (default 45%).
pub fn finalize_live_turn_context(
    rt: &MiniRuntime,
    task_id: &str,
    outcome: &MultiTurnOutcome,
    mut live_ctx: LiveTurnContext,
    latest_input_tokens: u64,
    context_window_tokens: usize,
    compacted_this_turn: bool,
) {
    let retain_pct = rt
        .declarative
        .snapshot()
        .bundle
        .tunables
        .context
        .live_context_retain_watermark_percent
        .clamp(15, 85) as usize;
    let watermark_tokens = (context_window_tokens.max(1) * retain_pct) / 100;
    let exceeds_watermark = (latest_input_tokens as usize) >= watermark_tokens;
    let terminal = is_terminal_turn_outcome(rt, task_id, outcome);
    let disposition =
        decide_live_context_disposition(terminal, compacted_this_turn, exceeds_watermark);

    let Ok(mut map) = rt.live_turn_contexts.lock() else {
        return;
    };
    if disposition == LiveContextDisposition::Clear {
        map.remove(task_id);
        return;
    }
    let cur_entries_len = rt
        .store
        .read_journal(task_id)
        .map(|r| r.records.len())
        .unwrap_or(live_ctx.seen_journal_len);
    let cur_cp_count = rt
        .store
        .list_checkpoints(task_id)
        .map(|v| v.len())
        .unwrap_or(live_ctx.checkpoint_count);
    live_ctx.seen_journal_len = cur_entries_len;
    live_ctx.checkpoint_count = cur_cp_count;
    map.insert(task_id.to_string(), live_ctx);
}

/// Mechanically fold middle messages into a structured persisted `CheckpointData` +
/// `"checkpoint"` journal entry (plus `turn.compacted` with `historyThroughId` when
/// total checkpoints exceed `HISTORY_RECENT`).
///
/// Anti-amnesia guarantee: preserves `messages[0]` (`System`) AND every contiguous leading
/// `User` prefix message (`<project-memory-reference>`, `<persona-and-user-profile>`,
/// `<historical-checkpoints-reference>`, and the original directive).
pub fn compact_messages_and_commit_checkpoint(
    rt: &MiniRuntime,
    task_id: &str,
    messages: &mut Vec<ModelMessage>,
    step: u64,
    used_tokens: u32,
    win_tokens: u32,
) -> Option<String> {
    let mut stable_prefix_end = 1usize;
    while stable_prefix_end < messages.len()
        && messages[stable_prefix_end].role == MessageRole::User
    {
        stable_prefix_end += 1;
    }
    let stable_prefix_end = stable_prefix_end.max(2).min(messages.len());
    if messages.len() <= stable_prefix_end + 2 {
        return None;
    }
    let mut cut_idx = messages.len().saturating_sub(6).max(stable_prefix_end);
    while cut_idx < messages.len() && messages[cut_idx].role == MessageRole::Tool {
        cut_idx += 1;
    }
    if cut_idx >= messages.len() {
        cut_idx = messages.len().saturating_sub(6).max(stable_prefix_end);
        while cut_idx > stable_prefix_end && messages[cut_idx].role == MessageRole::Tool {
            cut_idx -= 1;
        }
    }
    if cut_idx <= stable_prefix_end || messages[cut_idx].role == MessageRole::Tool {
        return None;
    }
    let dropped_count = cut_idx - stable_prefix_end;
    let mut lines = Vec::new();
    for m in &messages[stable_prefix_end..cut_idx] {
        let line = match m.role {
            MessageRole::Assistant if !m.tool_calls.is_empty() => {
                let names: Vec<&str> = m.tool_calls.iter().map(|tc| tc.name.as_str()).collect();
                if m.content.trim().is_empty() {
                    format!("[tool.call] {}", names.join(", "))
                } else {
                    format!(
                        "[assistant] {} | [tool.call] {}",
                        truncate_chars(m.content.trim(), 180),
                        names.join(", ")
                    )
                }
            }
            MessageRole::Assistant => format!("[assistant] {}", truncate_chars(m.content.trim(), 220)),
            MessageRole::Tool => format!("[tool.result] {}", truncate_chars(m.content.trim(), 180)),
            MessageRole::User => format!("[user] {}", truncate_chars(m.content.trim(), 220)),
            MessageRole::System => continue,
        };
        lines.push(line);
    }
    if lines.is_empty() {
        return None;
    }
    let summary_text = truncate_chars(&lines.join("\n"), 4_000);
    let cp_id = commit_structured_checkpoint(
        rt,
        task_id,
        &summary_text,
        step,
        CheckpointCompactionStatus::Compacted,
    )?;
    append_journal_kv(
        rt,
        task_id,
        "checkpoint",
        BTreeMap::from([
            ("checkpointId".to_string(), json!(cp_id)),
            ("summary".to_string(), json!(summary_text)),
            ("turnCount".to_string(), json!(step)),
            ("compactionStatus".to_string(), json!("compacted")),
            ("droppedMessages".to_string(), json!(dropped_count)),
            ("usedTokensBefore".to_string(), json!(used_tokens)),
            ("contextWindowTokens".to_string(), json!(win_tokens)),
        ]),
    );
    if let Ok(all_cps) = rt.store.list_checkpoints(task_id) {
        if all_cps.len() > HISTORY_RECENT {
            let fold_boundary = all_cps.len() - HISTORY_RECENT;
            if let Some(through) = all_cps.get(fold_boundary - 1) {
                append_journal_kv(
                    rt,
                    task_id,
                    FOLD_EVENT,
                    BTreeMap::from([
                        ("historyThroughId".to_string(), json!(through.checkpoint_id)),
                        ("checkpointId".to_string(), json!(cp_id)),
                        ("turnCount".to_string(), json!(step)),
                    ]),
                );
            }
        }
    }
    if let Some(mut cur) = rt.store.snapshot().tasks.get(task_id).cloned() {
        cur.extra
            .insert("activeCheckpointId".to_string(), json!(cp_id));
        rt.store.update_task_in_memory(cur);
    }
    let summary_msg = user_msg(format!(
        "[Context Compaction Summary — Checkpoint {cp_id}]\n{summary_text}"
    ));
    messages.splice(stable_prefix_end..cut_idx, std::iter::once(summary_msg));
    Some(cp_id)
}

pub(crate) fn commit_fold_checkpoint(
    rt: &MiniRuntime,
    task_id: &str,
    summary: &str,
    turn_count: u64,
) -> Option<String> {
    commit_structured_checkpoint(
        rt,
        task_id,
        summary,
        turn_count,
        CheckpointCompactionStatus::MechanicalOnly,
    )
}

fn commit_structured_checkpoint(
    rt: &MiniRuntime,
    task_id: &str,
    summary: &str,
    turn_count: u64,
    compaction_status: CheckpointCompactionStatus,
) -> Option<String> {
    let cp_id = format!("cp-{}-{}", now_ms(), turn_count);
    let cp = CheckpointData {
        checkpoint_id: cp_id.clone(),
        summary: summary.to_string(),
        detail: String::new(),
        created_at: now_rfc3339(),
        turn_count,
        parent_checkpoint_id: None,
        kind: CheckpointKind::AutoRotation,
        compaction_status,
        branch_status: CheckpointBranchStatus::Active,
        journal_from_seq: None,
        journal_to_seq: None,
        tags: vec!["auto".to_string()],
        compressed: Some(CompressedCheckpoint {
            summary: summary.to_string(),
            purpose: Some("Preserve durable turn progress across restarts and compaction".to_string()),
            process: Some(truncate_chars(summary, HISTORY_DETAIL_CHARS)),
            result: None,
            key_facts: Vec::new(),
            artifacts: Vec::new(),
            extra: BTreeMap::new(),
        }),
        recovery_state: None,
        policy_version: Some(CURRENT_POLICY_VERSION.to_string()),
        tool_schema_version: Some(CURRENT_TOOL_SCHEMA_VERSION.to_string()),
        extra: BTreeMap::new(),
    };
    match rt.store.save_checkpoint(task_id, &cp) {
        Ok(_path) => Some(cp_id),
        Err(err) => {
            log_warn("save checkpoint", err);
            None
        }
    }
}

/// Append a `"checkpoint"` journal event and update `activeCheckpointId` after `checkpoint.op(save)`.
pub(crate) fn record_saved_checkpoint_journal(rt: &MiniRuntime, task_id: &str, cp: &CheckpointData) {
    let mut data = BTreeMap::from([
        ("checkpointId".to_string(), json!(cp.checkpoint_id)),
        ("summary".to_string(), json!(cp.summary)),
        ("turnCount".to_string(), json!(cp.turn_count)),
        ("compactionStatus".to_string(), json!(cp.compaction_status)),
    ]);
    if let Some(ref c) = cp.compressed {
        if let Some(ref p) = c.purpose {
            data.insert("purpose".to_string(), json!(p));
        }
        if let Some(ref p) = c.process {
            data.insert("process".to_string(), json!(p));
        }
        if let Some(ref r) = c.result {
            data.insert("result".to_string(), json!(r));
        }
    }
    append_journal_kv(rt, task_id, "checkpoint", data);
    if let Some(mut cur) = rt.store.snapshot().tasks.get(task_id).cloned() {
        cur.extra
            .insert("activeCheckpointId".to_string(), json!(cp.checkpoint_id));
        rt.store.update_task_in_memory(cur);
    }
}

/// Resolve the effective dispatch directive for tasks whose root `directive` is empty
/// (falls back to first `task.steered` / `task.input` / `user.input`, then `task.title`).
pub fn resolve_effective_task_directive(
    rt: &MiniRuntime,
    task: &mini_config::TaskSnapshot,
) -> Option<String> {
    if !task.directive.trim().is_empty() {
        return Some(task.directive.clone());
    }
    if let Ok(replay) = rt.store.read_journal(&task.task_id) {
        for e in replay.records {
            if matches!(e.kind.as_str(), "task.steered" | "task.input" | "user.input") {
                for key in ["message", "text", "directive"] {
                    if let Some(txt) = e
                        .data
                        .get(key)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        return Some(txt.to_string());
                    }
                }
            }
        }
    }
    (!task.title.trim().is_empty()).then(|| task.title.clone())
}

/// Deterministic FNV-1a digest of the local BP1–BP3 KV-Cache prefix for shift detection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalKvPrefixDigest {
    pub bp1_hash: String,
    pub bp2_hash: String,
    pub bp3_hash: String,
    pub prompt_cache_key: String,
    pub resumed_warm: bool,
    pub directive_present: bool,
}

/// Compute local BP1 (system), BP2 (tools), and BP3 (leading user prefix) digests.
pub fn compute_local_kv_prefix_digest(
    sys: &AssembledSystemPrompt,
    tools_json: &[Value],
    messages: &[ModelMessage],
    prompt_cache_key: &str,
    resumed_warm: bool,
) -> LocalKvPrefixDigest {
    let bp1_hash = fnv1a_64_hex(format!("{}\0{}", sys.shared_prefix, sys.role_suffix).as_bytes());
    let tools_wire = serde_json::to_string(tools_json).unwrap_or_default();
    let bp2_hash = fnv1a_64_hex(tools_wire.as_bytes());
    let mut prefix_end = 1usize;
    while prefix_end < messages.len() && messages[prefix_end].role == MessageRole::User {
        prefix_end += 1;
    }
    let bp3_body = messages
        .get(1..prefix_end.min(messages.len()))
        .unwrap_or(&[])
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\0");
    let bp3_hash = fnv1a_64_hex(bp3_body.as_bytes());
    let directive_present = messages
        .iter()
        .any(|m| m.role == MessageRole::User && !m.content.trim().is_empty());
    LocalKvPrefixDigest {
        bp1_hash,
        bp2_hash,
        bp3_hash,
        prompt_cache_key: prompt_cache_key.to_string(),
        resumed_warm,
        directive_present,
    }
}

/// Record local KV-Cache prefix stability telemetry on `task.extra["localKvPrefix"]`.
pub fn record_local_kv_prefix_check(
    rt: &MiniRuntime,
    task_id: &str,
    digest: &LocalKvPrefixDigest,
    compacted_this_step: bool,
) {
    let Some(mut cur) = rt.store.snapshot().tasks.get(task_id).cloned() else {
        return;
    };
    let prev = cur.extra.get("localKvPrefix").and_then(Value::as_object);
    let checks = prev.and_then(|p| p.get("checks")).and_then(Value::as_u64).unwrap_or(0) + 1;
    let warm_resumes = prev.and_then(|p| p.get("warmResumes")).and_then(Value::as_u64).unwrap_or(0)
        + u64::from(digest.resumed_warm);
    let compactions = prev.and_then(|p| p.get("compactions")).and_then(Value::as_u64).unwrap_or(0)
        + u64::from(compacted_this_step);
    let mut shifts = prev
        .and_then(|p| p.get("localPrefixShifts"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut last_reason = prev
        .and_then(|p| p.get("lastShiftReason"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    if let (Some(p), false) = (prev, compacted_this_step) {
        let mut reasons = Vec::new();
        if p.get("bp1Hash").and_then(Value::as_str) != Some(digest.bp1_hash.as_str()) {
            reasons.push("bp1_system_changed");
        }
        if p.get("bp2Hash").and_then(Value::as_str) != Some(digest.bp2_hash.as_str()) {
            reasons.push("bp2_tools_changed");
        }
        if p.get("promptCacheKey").and_then(Value::as_str) != Some(digest.prompt_cache_key.as_str())
        {
            reasons.push("prompt_cache_key_changed");
        }
        if digest.resumed_warm
            && p.get("bp3Hash").and_then(Value::as_str) != Some(digest.bp3_hash.as_str())
        {
            reasons.push("bp3_warm_prefix_changed");
        }
        if !reasons.is_empty() {
            shifts += 1;
            last_reason = reasons.join(",");
            log_warn(
                "LOCAL_KV_PREFIX_SHIFT",
                format!("task={task_id} reasons={last_reason}"),
            );
        }
    }

    cur.extra.insert(
        "localKvPrefix".to_string(),
        json!({
            "localPrefixStable": shifts == 0,
            "localPrefixShifts": shifts,
            "checks": checks,
            "warmResumes": warm_resumes,
            "compactions": compactions,
            "bp1Hash": digest.bp1_hash,
            "bp2Hash": digest.bp2_hash,
            "bp3Hash": digest.bp3_hash,
            "promptCacheKey": digest.prompt_cache_key,
            "resumedWarm": digest.resumed_warm,
            "directivePresent": digest.directive_present,
            "lastShiftReason": if last_reason.is_empty() { Value::Null } else { json!(last_reason) },
        }),
    );
    rt.store.update_task_in_memory(cur);
}

/// Convenience turn-loop hook computing and storing local KV-Cache prefix stability.
pub(crate) fn track_turn_step_local_kv_prefix(
    rt: &MiniRuntime,
    task_id: &str,
    sys: &AssembledSystemPrompt,
    role_allowed: &[String],
    messages: &[ModelMessage],
    prompt_cache_key: &str,
    resumed_warm: bool,
    compacted_this_step: bool,
) {
    let tools_json = crate::tool_schemas::build_tool_defs_for_role(role_allowed);
    let digest =
        compute_local_kv_prefix_digest(sys, &tools_json, messages, prompt_cache_key, resumed_warm);
    record_local_kv_prefix_check(rt, task_id, &digest, compacted_this_step);
}
