//! Checkpoint compaction, directive recovery, and local KV-prefix drift tracking
//! extracted from `context_assembly.rs`.

use crate::context_assembly::{
    fnv1a_64_hex, folded_checkpoint_ids, load_checkpoints_for_context, user_msg,
    DEFAULT_RETAIN_WATERMARK_PERCENT, FOLD_EVENT, HISTORY_DETAIL_CHARS, HISTORY_RECENT,
    HISTORY_SUMMARY_CHARS, HISTORY_TITLE_CHARS,
};
use crate::prompt_builder::AssembledSystemPrompt;
use crate::runtime::MiniRuntime;
use crate::turn_telemetry::{append_journal_kv, truncate_chars};
use crate::util::{log_warn, now_ms, now_rfc3339};
use mini_config::{
    CheckpointBranchStatus, CheckpointCompactionStatus, CheckpointData, CheckpointKind,
    CompressedCheckpoint, JournalEntry, MessageRole, ModelMessage,
    CURRENT_POLICY_VERSION, CURRENT_TOOL_SCHEMA_VERSION,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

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
            let is_directive = appsdk_table_engine::find_rule(
                crate::g15_tables::JOURNAL_DELTA_FORMAT_TABLE,
                |r| r.kind == e.kind.as_str() && r.directive_source,
            )
            .ok()
            .flatten()
            .is_some();
            if is_directive {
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
