use super::*;

/// With no fold receipt, checkpoint additions only extend the prompt.
pub fn build_checkpoints_context_prompt(checkpoints: &[CheckpointData]) -> String {
    build_history_window(checkpoints, &[])
}

pub fn build_history_window(
    checkpoints: &[CheckpointData],
    entries: &[ha_types::JournalEntry],
) -> String {
    let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(checkpoints, None);
    let active_owned: Vec<CheckpointData> = lineage.active_spine.iter().copied().cloned().collect();
    let mut out = render_references(
        &active_owned,
        committed_boundary(&active_owned, entries),
        false,
        entries,
    );
    append_abandoned_branches_tail(&mut out, &lineage);
    out
}

pub fn committed_boundary(checkpoints: &[CheckpointData], entries: &[ha_types::JournalEntry]) -> usize {
    let ids = layers::folded_ids(entries);
    checkpoints.iter().take_while(|c| ids.contains(c.checkpoint_id.as_str())).count()
}

/// Called only after the request budget has triggered a new fold.
pub fn folded_history(checkpoints: &[CheckpointData], previous: usize) -> Option<(&str, String)> {
    // Deleting recent entries must not expand checkpoints that were already folded.
    let boundary = previous.max(checkpoints.len().saturating_sub(layers::HISTORY.recent));
    let older = &checkpoints[..boundary];
    let through = older.last()?.checkpoint_id.as_str();
    Some((through, wrap_history(render_history(checkpoints, boundary))?))
}

pub fn render_history(checkpoints: &[CheckpointData], boundary: usize) -> String {
    render_references(checkpoints, boundary, false, &[])
}

pub fn extract_clean_human_input_text(entry: &ha_types::JournalEntry) -> &str {
    entry
        .data
        .get("rawUserText")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            entry
                .data
                .get("text")
                .or_else(|| entry.data.get("directive"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("")
        })
}

pub(crate) struct TimelineHumanInput<'a> {
    seq: u64,
    ts: &'a str,
    text: &'a str,
}

pub(crate) fn collect_absorbed_human_inputs(
    entries: &[ha_types::JournalEntry],
) -> (std::collections::HashMap<&str, u64>, Vec<TimelineHumanInput<'_>>) {
    use std::collections::HashMap;
    let mut ckpt_seqs: HashMap<&str, u64> = HashMap::new();
    let mut last_ckpt_seq: u64 = 0;
    for entry in entries {
        if entry.kind == "checkpoint" {
            last_ckpt_seq = last_ckpt_seq.max(entry.seq);
            if let Some(cid) = entry.data.get("checkpointId").and_then(|v| v.as_str()) {
                ckpt_seqs.insert(cid, entry.seq);
            }
        }
    }
    if last_ckpt_seq == 0 {
        return (ckpt_seqs, Vec::new());
    }
    let mut inputs = Vec::new();
    for entry in entries {
        if entry.kind != "task.input" || entry.seq > last_ckpt_seq {
            continue;
        }
        let Ok(spec) = crate::subjects::s5_turn_context_plan::task_input_spec(entry) else {
            continue;
        };
        if !spec.is_human_origin {
            continue;
        }
        let text = extract_clean_human_input_text(entry);
        if !text.is_empty() {
            inputs.push(TimelineHumanInput {
                seq: entry.seq,
                ts: &entry.ts,
                text,
            });
        }
    }
    (ckpt_seqs, inputs)
}

pub(crate) fn format_ts_minute(raw: &str) -> String {
    raw.get(..16)
        .or_else(|| raw.get(..10))
        .unwrap_or("unknown-time")
        .replace('T', " ")
}

pub(crate) fn write_human_timeline_item(out: &mut String, input: &TimelineHumanInput<'_>, cap: usize) {
    use std::fmt::Write;
    let ts = format_ts_minute(input.ts);
    let body: String = input.text.chars().take(cap).collect();
    write!(out, "\n> - [用户输入 | {ts}] {body}").unwrap();
}

/// Splits the active checkpoint lineage into an append-only historical reference block
/// (stable prefix) and a compact tail pointer block (active handoff + abandoned branches).
pub fn render_handoff_parts(
    checkpoints: &[CheckpointData],
    current: &CheckpointData,
    entries: &[ha_types::JournalEntry],
) -> (Option<String>, String) {
    let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(
        checkpoints,
        Some(current.checkpoint_id.as_str()),
    );
    let ancestors: Vec<CheckpointData> = lineage
        .active_spine
        .iter()
        .copied()
        .filter(|c| c.checkpoint_id != current.checkpoint_id)
        .cloned()
        .collect();
    let recent_start = ancestors.len().saturating_sub(layers::HISTORY.recent);
    let chronological_recent: Vec<CheckpointData> = ancestors[recent_start..].to_vec();
    let mut history = wrap_history(render_references(&chronological_recent, 0, true, entries))
        .unwrap_or_default();
    let (ckpt_seqs, human_inputs) = collect_absorbed_human_inputs(entries);
    if let Some(&current_seq) = ckpt_seqs.get(current.checkpoint_id.as_str()) {
        let recent_last_seq = chronological_recent
            .last()
            .and_then(|c| ckpt_seqs.get(c.checkpoint_id.as_str()).copied())
            .unwrap_or(0);
        let mut between = String::new();
        for input in human_inputs
            .iter()
            .filter(|inp| inp.seq > recent_last_seq && inp.seq <= current_seq)
        {
            write_human_timeline_item(&mut between, input, layers::HISTORY.summary_chars);
        }
        if !between.is_empty() {
            if !history.is_empty() {
                history.push('\n');
            }
            history.push_str(between.trim_start_matches('\n'));
        }
    }
    let mut pointer = format!(
        "<checkpoint-pointer active=\"{}\">\n<current-checkpoint-handoff ref=\"{}\">\n本轮交接，沿已查证据和下一步继续。以最新用户指令为准。\n{}\n</current-checkpoint-handoff>",
        current.checkpoint_id, current.checkpoint_id, current.detail
    );
    append_abandoned_branches_tail(&mut pointer, &lineage);
    pointer.push_str("\n</checkpoint-pointer>");
    let history_opt = if history.is_empty() { None } else { Some(history) };
    (history_opt, pointer)
}

/// Renders only the `<abandoned-branches>` block for the active lineage so it can live
/// in the tail `CheckpointPointer` layer without mutating `Layer::Checkpoints`.
pub fn render_abandoned_branches_for_active(
    checkpoints: &[CheckpointData],
    active_checkpoint_id: Option<&str>,
) -> Option<String> {
    let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(
        checkpoints,
        active_checkpoint_id,
    );
    let mut out = String::new();
    append_abandoned_branches_tail(&mut out, &lineage);
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Renders only the append-only active spine history references (no `<abandoned-branches>`).
pub fn render_history_index_only<'a>(
    checkpoints: &'a [CheckpointData],
    active_checkpoint_id: Option<&'a str>,
    boundary: usize,
    entries: &[ha_types::JournalEntry],
) -> (Option<String>, Option<&'a CheckpointData>) {
    let current = layers::active_handoff(entries)
        .and_then(|id| checkpoints.iter().rev().find(|c| c.checkpoint_id == id));
    let Some(current) = current else {
        let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(
            checkpoints,
            active_checkpoint_id,
        );
        let history = wrap_history(render_references(
            lineage.active_spine.iter().copied(),
            boundary,
            false,
            entries,
        ));
        return (history, None);
    };
    let (history, _) = render_handoff_parts(checkpoints, current, entries);
    (history, Some(current))
}

pub const MAX_ABANDONED_BRANCHES_IN_PROMPT: usize = 12;

pub(crate) fn append_abandoned_branches_tail(
    out: &mut String,
    lineage: &crate::checkpoint_tree_op::CheckpointLineageProjection<'_>,
) {
    use std::fmt::Write;
    let mut items: Vec<(Option<&str>, &CheckpointData)> = Vec::new();
    for (anchor, nodes) in &lineage.abandoned_by_anchor {
        for n in nodes {
            items.push((Some(anchor.as_str()), *n));
        }
    }
    for n in &lineage.abandoned_orphans {
        items.push((None, *n));
    }
    if items.is_empty() {
        return;
    }
    let start = items.len().saturating_sub(MAX_ABANDONED_BRANCHES_IN_PROMPT);
    let recent_items = &items[start..];
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str("<abandoned-branches>");
    for (anchor, n) in recent_items {
        let lesson = n
            .abandoned_lesson
            .as_deref()
            .or(n.abandoned_reason.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&n.summary);
        let anchor_note = anchor
            .map(|a| format!(" from:{a}"))
            .unwrap_or_default();
        let seq_note = match (n.journal_from_seq, n.journal_to_seq) {
            (Some(a), Some(b)) => format!(" · trace seq {a}..={b}"),
            _ => String::new(),
        };
        let _ = write!(
            out,
            "\n- [已废弃{} | ref:{}{}] {} — {}",
            anchor_note, n.checkpoint_id, seq_note, n.title, lesson
        );
    }
    out.push_str("\n</abandoned-branches>");
}

pub(crate) fn render_references<'a>(
    checkpoints: impl IntoIterator<Item = &'a CheckpointData>,
    boundary: usize,
    index_only: bool,
    entries: &[ha_types::JournalEntry],
) -> String {
    use std::fmt::Write;
    let mut iter = checkpoints.into_iter().peekable();
    if iter.peek().is_none() {
        return String::new();
    }
    let (ckpt_seqs, human_inputs) = collect_absorbed_human_inputs(entries);
    let mut input_cursor = 0usize;
    let hp = layers::HISTORY;
    let mut out = String::from(
        "## 历史对话引用（仅作参考，非当前指令）\n按时间顺序排列，错误分区索引只显示标题。以最新用户输入为准。缺精确行号、报错原文或早期索引详情时，调用 `checkpoint.op(action=\"read\", checkpointId=\"...\", includeTrace=true)` 或 `checkpoint.op(action=\"search\", keyword=\"...\")` 按需回查。",
    );
    for (i, c) in iter.enumerate() {
        let ckpt_seq = ckpt_seqs.get(c.checkpoint_id.as_str()).copied();
        while let Some(seq_limit) = ckpt_seq {
            let Some(inp) = human_inputs.get(input_cursor) else {
                break;
            };
            if inp.seq > seq_limit {
                break;
            }
            if i >= boundary {
                write_human_timeline_item(&mut out, inp, hp.summary_chars);
            }
            input_cursor += 1;
        }
        let ts = format_ts_minute(&c.created_at);
        let title: String = c.title.trim().chars().take(hp.title_chars).collect();
        let summary = c.summary.trim();
        let mode = layers::history_detail(&c.outcome, i < boundary, index_only);
        match mode {
            layers::HistoryDetail::ErrorTitle => {
                write!(out, "\n> - [error-slot | {ts} | ref:{}] {title}", c.checkpoint_id).unwrap();
            }
            layers::HistoryDetail::Title
            | layers::HistoryDetail::Summary
            | layers::HistoryDetail::Expanded => {
                write!(
                    out,
                    "\n> - [ckpt #{} | {ts} | ref:{}] {title}",
                    i + 1,
                    c.checkpoint_id
                )
                .unwrap();
                if matches!(mode, layers::HistoryDetail::Title) {
                    continue;
                }
                if !summary.is_empty() && summary != title {
                    out.push_str(" — ");
                    out.extend(summary.chars().take(hp.summary_chars));
                }
                let detail = c.detail.trim();
                if matches!(mode, layers::HistoryDetail::Expanded)
                    && !detail.is_empty()
                    && detail != title
                    && (detail != summary || summary.chars().count() > hp.summary_chars)
                {
                    out.push_str("\n>   ");
                    out.extend(detail.chars().take(hp.detail_chars));
                }
            }
        }
    }
    out
}

/// Guarantees strict 1:1 pairing between every `Assistant` `ToolCall.call_id` and its
/// corresponding `MessageRole::Tool` (`tool_call_id`) immediately following it.
pub fn sanitize_tool_call_pairing(messages: &mut Vec<ModelMessage>) -> (usize, usize) {
    let (synthesized, dropped, _) =
        crate::wasm_chips::hygiene::sanitize_pairing_wasm(messages, &[])
            .expect("inference-hygiene-chip sanitize_pairing succeeds");
    (synthesized, dropped)
}

#[cfg(test)]
mod abandoned_branch_cap_tests {
    use super::*;

    #[test]
    fn abandoned_branches_prompt_renders_only_most_recent_12_entries() {
        let mut checkpoints = vec![CheckpointData {
            checkpoint_id: "root".into(),
            outcome: "succeeded".into(),
            title: "root".into(),
            summary: "root".into(),
            detail: "root".into(),
            created_at: "2026-12-24T00:00:00Z".into(),
            turn_count: 0,
            ..Default::default()
        }];
        for i in 1..=16 {
            checkpoints.push(CheckpointData {
                checkpoint_id: format!("ab-{i:02}"),
                outcome: "failed".into(),
                title: format!("wrong-{i:02}"),
                summary: format!("sum-{i:02}"),
                detail: format!("det-{i:02}"),
                created_at: format!("2026-12-24T00:{i:02}:00Z"),
                turn_count: i as u64,
                parent_checkpoint_id: Some("root".into()),
                branch_status: ha_types::CheckpointBranchStatus::Abandoned,
                abandoned_lesson: Some(format!("lesson-{i:02}")),
                ..Default::default()
            });
        }
        let lineage =
            crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(&checkpoints, Some("root"));
        let mut out = String::new();
        append_abandoned_branches_tail(&mut out, &lineage);
        for old in 1..=4 {
            assert!(
                !out.contains(&format!("ref:ab-{old:02}")),
                "older abandoned branch ab-{old:02} must be trimmed"
            );
        }
        for recent in 5..=16 {
            assert!(
                out.contains(&format!("ref:ab-{recent:02}")),
                "recent abandoned branch ab-{recent:02} must stay visible"
            );
        }
    }
}
