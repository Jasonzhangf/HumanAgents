//! Pure message hygiene helpers: 1:1 tool-call/result pairing, head-tail pruning, excerpting,
//! and bounded prompt-cache key generation.

use crate::ports::{Message, Role, ToolCall};
use crate::table_util::select;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

/// Fast read-only check: returns `true` iff `messages` contains any unpaired `Assistant`
/// `ToolCall.call_id` (lacking a matching `Role::Tool` output in the immediately following
/// tool-result block) OR any orphan `Role::Tool` without a preceding matching `Assistant`.
pub fn has_unpaired_tool_calls(messages: &[Message]) -> bool {
    let mut i = 0usize;
    while i < messages.len() {
        let m = &messages[i];
        if m.role == Role::Assistant && !m.tool_calls.is_empty() {
            let mut expected = HashSet::<&str>::new();
            for tc in &m.tool_calls {
                let cid = tc.call_id.trim();
                if cid.is_empty() || !expected.insert(cid) {
                    return true;
                }
            }
            let mut j = i + 1;
            let mut answered = HashSet::<&str>::new();
            while j < messages.len() && messages[j].role == Role::Tool {
                if let Some(cid) = messages[j].tool_call_id.as_deref() {
                    if !expected.contains(cid) || answered.contains(cid) {
                        return true;
                    }
                    answered.insert(cid);
                } else {
                    return true;
                }
                j += 1;
            }
            if expected.iter().any(|cid| !answered.contains(cid)) {
                return true;
            }
            i = j;
            continue;
        }
        if m.role == Role::Tool {
            return true;
        }
        i += 1;
    }
    false
}

/// Guarantees strict 1:1 pairing between every `Assistant` `ToolCall.call_id` and its
/// corresponding `Role::Tool` (`tool_call_id`) immediately following it.
/// - Zero-mutation no-op when `messages` is already balanced (preserves KV cache byte-for-byte).
/// - Synthesizes missing `Tool` results for interrupted/skipped calls.
/// - Drops orphan `Tool` messages with no preceding matching `Assistant` `ToolCall`.
/// Returns `(synthesized_outputs, dropped_orphans)`.
pub fn sanitize_tool_call_pairing(messages: &mut Vec<Message>) -> (usize, usize) {
    if !has_unpaired_tool_calls(messages) {
        return (0, 0);
    }
    let drained: Vec<Message> = std::mem::take(messages);
    let mut out: Vec<Message> = Vec::with_capacity(drained.len() + 4);
    let mut synthesized = 0usize;
    let mut dropped = 0usize;
    let mut i = 0usize;

    while i < drained.len() {
        let msg = &drained[i];
        if msg.role == Role::Assistant && !msg.tool_calls.is_empty() {
            let mut asst = msg.clone();
            let mut unique_ids = HashSet::<String>::new();
            asst.tool_calls.retain(|tc| {
                !tc.call_id.trim().is_empty() && unique_ids.insert(tc.call_id.clone())
            });
            let mut j = i + 1;
            let mut provided = HashMap::<String, Message>::new();
            while j < drained.len() && drained[j].role == Role::Tool {
                if let Some(cid) = drained[j].tool_call_id.as_deref() {
                    if unique_ids.contains(cid) && !provided.contains_key(cid) {
                        provided.insert(cid.to_string(), drained[j].clone());
                    } else {
                        dropped += 1;
                    }
                } else {
                    dropped += 1;
                }
                j += 1;
            }
            let call_specs: Vec<(String, String)> = asst
                .tool_calls
                .iter()
                .map(|tc| (tc.call_id.clone(), tc.name.clone()))
                .collect();
            out.push(asst);
            for (cid, name) in call_specs {
                if let Some(tool_msg) = provided.remove(&cid) {
                    out.push(tool_msg);
                } else {
                    synthesized += 1;
                    out.push(Message {
                        role: Role::Tool,
                        content: format!(
                            "[tool={name} ok=false] skipped or interrupted before tool output was recorded"
                        ),
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: Some(cid),
                    });
                }
            }
            i = j;
            continue;
        }
        if msg.role == Role::Tool {
            dropped += 1;
            i += 1;
            continue;
        }
        out.push(msg.clone());
        i += 1;
    }

    *messages = out;
    (synthesized, dropped)
}

/// Deterministic Unicode-safe head (40%) + tail (60%) tool-result pruner with structured header
/// and optional spill file reference.
pub fn prune_tool_result_head_tail(
    tool_name: &str,
    ok: bool,
    duration_ms: u128,
    output: &str,
    max_chars: usize,
    spill_path: Option<&str>,
) -> String {
    let header = format!("[tool={tool_name} ok={ok} duration={duration_ms}ms]");
    let chars: Vec<char> = output.chars().collect();
    if chars.len() <= max_chars || max_chars < 64 {
        return format!("{header}\n{output}");
    }
    let head_len = (max_chars * 4) / 10;
    let tail_len = max_chars.saturating_sub(head_len);
    let omitted = chars.len().saturating_sub(head_len + tail_len);
    let head: String = chars[..head_len].iter().collect();
    let tail: String = chars[chars.len() - tail_len..].iter().collect();
    let spill_note = spill_path
        .map(|p| format!("; 完整输出已落盘: {p}（可用 read_file 分段读取）"))
        .unwrap_or_default();
    format!(
        "{header}\n{head}\n\n... [已按保头保尾策略省略中间 {omitted} 字符{spill_note}] ...\n\n{tail}"
    )
}

/// Keeps user/system messages untouched while bounding only assistant/tool text bodies.
pub fn excerpt_messages(messages: &mut [Message], chars: usize) {
    if chars < 2 {
        return;
    }
    const EXCERPT: &[Role] = &[Role::Tool, Role::Assistant];
    for msg in messages
        .iter_mut()
        .filter(|m| select(EXCERPT, |role| *role == m.role).is_some())
    {
        if msg.content.chars().nth(chars).is_some() {
            let head: String = msg.content.chars().take(chars / 2).collect();
            let tail = msg
                .content
                .char_indices()
                .rev()
                .nth(chars / 2 - 1)
                .unwrap()
                .0;
            msg.content = format!("{head}\n[…中间内容省略…]\n{}", &msg.content[tail..]);
        }
    }
}

/// Clamps any prompt-cache key cleanly to `<= 64` characters while preserving uniqueness via 16-hex-char SHA-256 tail.
pub fn clamp_prompt_cache_key(raw: &str) -> String {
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
    let prefix_budget = MAX_LEN - 1 - hash16.len(); // 47 chars
    let prefix: String = raw
        .chars()
        .take(prefix_budget)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string();
    format!("{prefix}-{hash16}")
}

/// Drops Assistant tool calls (and trailing empty assistant messages) whose `call_id` appears in `failed_call_ids`.
pub fn drop_failed_tool_calls(messages: &mut Vec<Message>, failed_call_ids: &HashSet<&str>) -> usize {
    if failed_call_ids.is_empty() {
        return 0;
    }
    let before = messages.len();
    let drained = std::mem::take(messages);
    let mut kept = Vec::with_capacity(drained.len());
    for mut msg in drained {
        match msg.role {
            Role::Tool => {
                if msg
                    .tool_call_id
                    .as_deref()
                    .is_some_and(|cid| failed_call_ids.contains(cid))
                {
                    continue;
                }
                kept.push(msg);
            }
            Role::Assistant => {
                if !msg.tool_calls.is_empty() {
                    let had_calls = msg.tool_calls.len();
                    msg.tool_calls
                        .retain(|tc: &ToolCall| !failed_call_ids.contains(tc.call_id.as_str()));
                    if had_calls > 0 && msg.tool_calls.is_empty() && msg.content.trim().is_empty() {
                        continue;
                    }
                }
                kept.push(msg);
            }
            _ => kept.push(msg),
        }
    }
    *messages = kept;
    before.saturating_sub(messages.len())
}
