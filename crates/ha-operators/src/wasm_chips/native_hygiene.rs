//! Native zero-copy Rust port of `inference-hygiene-chip@0.1.0` (`appsdk` rev `98423b0`).
//! Zero host imports, zero I/O, pure native Rust. Table-driven via `appsdk_table_engine`.

use super::hygiene::{
    HygieneMessage, HygienePolicyTable, HygieneRole, ReduceToolBatchOutput, SanitizePairingOutput,
    ToolBatchItem,
};
use appsdk_table_engine::find_rule;
use ha_types::{MessageRole, ModelMessage};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

pub const ERR_INVALID_TABLE: i64 = -2;
pub const ERR_INVALID_INPUT: i64 = -3;
pub const ERR_RULE_REFUSED: i64 = -5;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
struct HygieneRequestOwned {
    op: String,
    #[serde(default)]
    messages: Vec<HygieneMessage>,
    #[serde(default)]
    drop_call_ids: Vec<String>,
    #[serde(default)]
    items: Vec<ToolBatchItem>,
    #[serde(default)]
    prev_failed_tool: Option<String>,
    #[serde(default)]
    prev_consecutive_failures: u8,
}

#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum HygieneOutput {
    Sanitized(SanitizePairingOutput),
    Reduced(ReduceToolBatchOutput),
}

pub(crate) fn has_unpaired_model_messages(messages: &[ModelMessage]) -> bool {
    let mut i = 0usize;
    while i < messages.len() {
        let m = &messages[i];
        if m.role == MessageRole::Assistant && !m.tool_calls.is_empty() {
            let mut expected = HashSet::<&str>::new();
            for tc in &m.tool_calls {
                let cid = tc.call_id.trim();
                if cid.is_empty() || !expected.insert(cid) {
                    return true;
                }
            }
            let mut j = i + 1;
            let mut answered = HashSet::<&str>::new();
            while j < messages.len() && messages[j].role == MessageRole::Tool {
                if let Some(cid) = messages[j]
                    .tool_call_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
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
        if m.role == MessageRole::Tool {
            return true;
        }
        i += 1;
    }
    false
}

fn has_unpaired_tool_calls(messages: &[HygieneMessage]) -> bool {
    let mut i = 0usize;
    while i < messages.len() {
        let m = &messages[i];
        if m.role == HygieneRole::Assistant && !m.tool_calls.is_empty() {
            let mut expected = HashSet::<&str>::new();
            for tc in &m.tool_calls {
                let cid = tc.call_id.trim();
                if cid.is_empty() || !expected.insert(cid) {
                    return true;
                }
            }
            let mut j = i + 1;
            let mut answered = HashSet::<&str>::new();
            while j < messages.len() && messages[j].role == HygieneRole::Tool {
                if let Some(cid) = messages[j]
                    .tool_call_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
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
        if m.role == HygieneRole::Tool {
            return true;
        }
        i += 1;
    }
    false
}

fn drop_failed_tool_calls(
    messages: &mut Vec<HygieneMessage>,
    failed_call_ids: &HashSet<&str>,
) -> usize {
    if failed_call_ids.is_empty() {
        return 0;
    }
    let before = messages.len();
    let drained = std::mem::take(messages);
    let mut kept = Vec::with_capacity(drained.len());
    for mut msg in drained {
        match msg.role {
            HygieneRole::Tool => {
                if msg
                    .tool_call_id
                    .as_deref()
                    .is_some_and(|cid| failed_call_ids.contains(cid))
                {
                    continue;
                }
                kept.push(msg);
            }
            HygieneRole::Assistant => {
                if !msg.tool_calls.is_empty() {
                    let had = msg.tool_calls.len();
                    msg.tool_calls
                        .retain(|tc| !failed_call_ids.contains(tc.call_id.as_str()));
                    if had > 0 && msg.tool_calls.is_empty() && msg.content.trim().is_empty() {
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

/// Ownership-move 1:1 pairing repair (zero cloning of retained messages).
fn sanitize_tool_call_pairing(
    messages: &mut Vec<HygieneMessage>,
    missing_note_template: &str,
) -> (usize, usize) {
    if !has_unpaired_tool_calls(messages) {
        return (0, 0);
    }
    let drained = std::mem::take(messages);
    let mut out = Vec::with_capacity(drained.len() + 4);
    let mut synthesized = 0usize;
    let mut dropped = 0usize;
    let mut iter = drained.into_iter().peekable();

    while let Some(mut msg) = iter.next() {
        if msg.role == HygieneRole::Assistant && !msg.tool_calls.is_empty() {
            let mut unique_ids = HashSet::<String>::new();
            msg.tool_calls.retain_mut(|tc| {
                let trimmed = tc.call_id.trim();
                if trimmed.is_empty() {
                    return false;
                }
                if trimmed.len() != tc.call_id.len() {
                    tc.call_id = trimmed.to_string();
                }
                unique_ids.insert(tc.call_id.clone())
            });

            let mut provided = HashMap::<String, HygieneMessage>::new();
            while iter
                .peek()
                .is_some_and(|n| n.role == HygieneRole::Tool)
            {
                let mut tool_msg = iter.next().expect("peeked Tool");
                if let Some(cid) = tool_msg
                    .tool_call_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let key = cid.to_string();
                    if unique_ids.contains(&key) && !provided.contains_key(&key) {
                        tool_msg.tool_call_id = Some(key.clone());
                        provided.insert(key, tool_msg);
                        continue;
                    }
                }
                dropped += 1;
            }

            if msg.tool_calls.is_empty() && msg.content.trim().is_empty() {
                continue;
            }

            let mut ordered_tools = Vec::with_capacity(msg.tool_calls.len());
            for tc in &msg.tool_calls {
                if let Some(tool_msg) = provided.remove(tc.call_id.as_str()) {
                    ordered_tools.push(tool_msg);
                } else {
                    synthesized += 1;
                    ordered_tools.push(HygieneMessage {
                        role: HygieneRole::Tool,
                        content: missing_note_template.replace("{name}", &tc.name),
                        tool_calls: Vec::new(),
                        tool_call_id: Some(tc.call_id.clone()),
                    });
                }
            }
            out.push(msg);
            out.append(&mut ordered_tools);
        } else if msg.role == HygieneRole::Tool {
            dropped += 1;
        } else {
            out.push(msg);
        }
    }

    *messages = out;
    (synthesized, dropped)
}

fn prune_tool_result_head_tail(
    policy: &HygienePolicyTable,
    tool_name: &str,
    ok: bool,
    duration_ms: u128,
    output: &str,
    spill_path: Option<&str>,
) -> String {
    let header = format!("[tool={tool_name} ok={ok} duration={duration_ms}ms]");
    let total_chars = output.chars().count();
    if total_chars <= policy.max_tool_chars {
        return format!("{header}\n{output}");
    }
    let head_len = (((policy.max_tool_chars as u128) * (policy.head_percent as u128)) / 100)
        as usize;
    let head_len = head_len.max(1);
    let tail_len = policy.max_tool_chars.saturating_sub(head_len).max(1);
    let omitted = total_chars.saturating_sub(head_len + tail_len);

    let head_end = output
        .char_indices()
        .nth(head_len)
        .map(|(i, _)| i)
        .unwrap_or(output.len());
    let tail_start = output
        .char_indices()
        .rev()
        .nth(tail_len.saturating_sub(1))
        .map(|(i, _)| i)
        .unwrap_or(output.len());

    let spill = spill_path
        .map(|p| policy.spill_notice_template.replace("{path}", p))
        .unwrap_or_default();
    let notice = policy
        .omit_notice_template
        .replace("{omitted}", &omitted.to_string())
        .replace("{spill}", &spill);

    format!(
        "{header}\n{}{notice}{}",
        &output[..head_end],
        &output[tail_start..]
    )
}

fn validate_policy(policy: &HygienePolicyTable) -> Result<(), i64> {
    if !(1..=99).contains(&policy.head_percent) || policy.max_tool_chars < 64 {
        return Err(ERR_INVALID_TABLE);
    }
    Ok(())
}

pub(crate) fn sanitize_pairing_direct(
    policy: &HygienePolicyTable,
    mut messages: Vec<HygieneMessage>,
    drop_call_ids: &[String],
) -> Result<SanitizePairingOutput, i64> {
    validate_policy(policy)?;
    let dropped_failed = if drop_call_ids.is_empty() {
        0
    } else {
        let drop_set: HashSet<&str> = drop_call_ids.iter().map(String::as_str).collect();
        drop_failed_tool_calls(&mut messages, &drop_set)
    };
    let (synthesized_pairs, dropped_orphans) =
        sanitize_tool_call_pairing(&mut messages, &policy.missing_tool_note_template);
    Ok(SanitizePairingOutput {
        messages,
        synthesized_pairs,
        dropped_orphans,
        dropped_failed,
    })
}

pub(crate) fn reduce_tool_batch_direct(
    policy: &HygienePolicyTable,
    mut items: Vec<ToolBatchItem>,
    prev_failed_tool: Option<String>,
    prev_consecutive_failures: u8,
) -> Result<ReduceToolBatchOutput, i64> {
    validate_policy(policy)?;
    items.sort_by_key(|item| item.index);
    let mut last_failed_tool = prev_failed_tool;
    let mut streak = prev_consecutive_failures;
    let mut seen_call_ids = BTreeSet::new();
    let mut paired_messages = Vec::with_capacity(items.len());
    let mut trace_labels = Vec::with_capacity(items.len());

    for item in items {
        if !seen_call_ids.insert(item.call_id.clone()) {
            continue;
        }
        if item.ok {
            last_failed_tool = None;
            streak = 0;
        } else if last_failed_tool.as_deref() == Some(item.name.as_str()) {
            streak = streak.saturating_add(1);
        } else {
            last_failed_tool = Some(item.name.clone());
            streak = 1;
        }
        let formatted = prune_tool_result_head_tail(
            policy,
            &item.name,
            item.ok,
            item.duration_ms,
            &item.output,
            item.spill_path.as_deref(),
        );
        trace_labels.push(format!(
            "{}({})",
            item.name,
            if item.ok { "ok" } else { "failed" }
        ));
        paired_messages.push(HygieneMessage {
            role: HygieneRole::Tool,
            content: formatted,
            tool_calls: Vec::new(),
            tool_call_id: Some(item.call_id),
        });
    }

    let runaway_spin_reason =
        if policy.spin_failure_threshold > 0 && streak >= policy.spin_failure_threshold {
            last_failed_tool.as_ref().map(|tool| {
                policy
                    .spin_reason_template
                    .replace("{tool}", tool)
                    .replace("{count}", &streak.to_string())
            })
        } else {
            None
        };

    Ok(ReduceToolBatchOutput {
        paired_messages,
        trace_labels,
        last_failed_tool,
        consecutive_failures: streak,
        runaway_spin_reason,
    })
}

fn run_sanitize_pairing(
    policy: &HygienePolicyTable,
    req: HygieneRequestOwned,
) -> Result<HygieneOutput, i64> {
    sanitize_pairing_direct(policy, req.messages, &req.drop_call_ids).map(HygieneOutput::Sanitized)
}

fn run_reduce_tool_batch(
    policy: &HygienePolicyTable,
    req: HygieneRequestOwned,
) -> Result<HygieneOutput, i64> {
    reduce_tool_batch_direct(
        policy,
        req.items,
        req.prev_failed_tool,
        req.prev_consecutive_failures,
    )
    .map(HygieneOutput::Reduced)
}

type HygieneOpFn = fn(&HygienePolicyTable, HygieneRequestOwned) -> Result<HygieneOutput, i64>;

// @table:decisions object=HygieneOp module=inference_hygiene_chip kind=dispatch
const OP_ROUTES: &[(&str, HygieneOpFn)] = &[
    ("sanitize_pairing", run_sanitize_pairing),
    ("reduce_tool_batch", run_reduce_tool_batch),
];

fn evaluate_hygiene(
    policy: &HygienePolicyTable,
    req: HygieneRequestOwned,
) -> Result<HygieneOutput, i64> {
    validate_policy(policy)?;
    let (_, run) = find_rule(OP_ROUTES, |(op, _)| *op == req.op.as_str())
        .map_err(|_| ERR_INVALID_TABLE)?
        .ok_or(ERR_RULE_REFUSED)?;
    run(policy, req)
}

pub(crate) fn eval_bytes(table: &[u8], input: &[u8], out: &mut [u8]) -> i64 {
    if table.is_empty() {
        return ERR_INVALID_TABLE;
    }
    if input.is_empty() {
        return ERR_INVALID_INPUT;
    }
    let Ok(policy) = serde_json::from_slice::<HygienePolicyTable>(table) else {
        return ERR_INVALID_TABLE;
    };
    let Ok(req) = serde_json::from_slice::<HygieneRequestOwned>(input) else {
        return ERR_INVALID_INPUT;
    };
    let output = match evaluate_hygiene(&policy, req) {
        Ok(o) => o,
        Err(code) => return code,
    };
    super::runtime::encode_json_fail_closed(&output, out)
}
