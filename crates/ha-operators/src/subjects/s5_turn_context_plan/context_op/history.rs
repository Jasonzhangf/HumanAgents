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
    committed_boundary_with_recent(checkpoints, entries, layers::HISTORY.recent)
}

pub fn committed_boundary_with_recent(
    checkpoints: &[CheckpointData],
    entries: &[ha_types::JournalEntry],
    recent: usize,
) -> usize {
    let ids = layers::folded_ids_with_recent(entries, recent);
    checkpoints.iter().take_while(|c| ids.contains(c.checkpoint_id.as_str())).count()
}

/// Called only after the request budget has triggered a new fold.
pub fn folded_history(checkpoints: &[CheckpointData], previous: usize) -> Option<(&str, String)> {
    folded_history_with_policy(checkpoints, previous, &layers::HISTORY)
}

pub fn folded_history_with_policy<'a>(
    checkpoints: &'a [CheckpointData],
    previous: usize,
    hp: &layers::HistoryPolicy,
) -> Option<(&'a str, String)> {
    // Deleting recent entries must not expand checkpoints that were already folded.
    let boundary = previous.max(checkpoints.len().saturating_sub(hp.recent));
    let older = &checkpoints[..boundary];
    let through = older.last()?.checkpoint_id.as_str();
    Some((
        through,
        wrap_history(render_references_with_policy(checkpoints, boundary, false, &[], hp))?,
    ))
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

/// Resolves the immutable journal sequence range `[from_seq, to_seq]` for a checkpoint.
/// Uses explicit `journal_from_seq` / `journal_to_seq` when persisted, otherwise derives
/// exact non-overlapping bounds from the checkpoint's journal entry and its preceding
/// `checkpoint` / `checkpoint.branched` boundary.
pub fn resolve_checkpoint_trace_seq_bounds(
    checkpoint: &CheckpointData,
    entries: &[ha_types::JournalEntry],
) -> (u64, Option<u64>) {
    if let (Some(from), Some(to)) = (checkpoint.journal_from_seq, checkpoint.journal_to_seq) {
        return (from, Some(to));
    }
    let to_seq = checkpoint.journal_to_seq.or_else(|| {
        entries.iter().find_map(|e| {
            (e.kind == "checkpoint"
                && e.data.get("checkpointId").and_then(|v| v.as_str())
                    == Some(checkpoint.checkpoint_id.as_str()))
            .then_some(e.seq)
        })
    });
    let derived_from = match to_seq {
        Some(hi) => {
            let prev_boundary = entries
                .iter()
                .filter(|e| e.seq < hi && is_checkpoint_boundary_event_kind(&e.kind))
                .map(|e| e.seq)
                .max()
                .unwrap_or(0);
            prev_boundary.saturating_add(1).min(hi.max(1))
        }
        None => 1,
    };
    (checkpoint.journal_from_seq.unwrap_or(derived_from), to_seq)
}

// @table:protocols id=ha_operators.checkpoint_boundary_event_kind_wire object=CheckpointBoundaryEventKind direction=inbound protocol=checkpoint-boundary-event-kind-wire module=context_op
const CHECKPOINT_BOUNDARY_EVENT_KIND_TABLE: &[(&str, bool)] = &[
    ("checkpoint", true),
    ("checkpoint.branched", true),
];

fn is_checkpoint_boundary_event_kind(kind: &str) -> bool {
    appsdk_table_engine::find_rule(CHECKPOINT_BOUNDARY_EVENT_KIND_TABLE, |row| row.0 == kind)
        .expect("CHECKPOINT_BOUNDARY_EVENT_KIND_TABLE must have unique event kinds")
        .is_some_and(|row| row.1)
}

/// Renders a compact tail `<checkpoint-pointer>` referencing the active checkpoint ID
/// (plus optional `<abandoned-branches>`) without duplicating the full working-set body
/// already carried in the immutable `<checkpoint-entry>` message inside `Layer::Checkpoints`.
pub fn render_compact_checkpoint_pointer_with_policy(
    checkpoints: &[CheckpointData],
    current: &CheckpointData,
    entries: &[ha_types::JournalEntry],
    abandoned_cap: usize,
) -> String {
    let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(
        checkpoints,
        Some(current.checkpoint_id.as_str()),
    );
    let trace_attr = match resolve_checkpoint_trace_seq_bounds(current, entries) {
        (from, Some(to)) => format!(" trace=\"{from}..{to}\""),
        (_, None) => String::new(),
    };
    let cid = current.checkpoint_id.as_str();
    let mut pointer = format!(
        "<checkpoint-pointer active=\"{cid}\">\n<current-checkpoint-handoff ref=\"{cid}\"{trace_attr}>\n本轮交接指针：重新搜索或重读文件前，先查下方交接与查询历史；完整阶段结论、核验事实与按路径去重的读写文件索引见上方 `<checkpoint-entry id=\"{cid}\">`；以最新 Directive 与用户指令为准。如需回查原始输出，调 `checkpoint.op(action=\"read\", checkpointId=\"{cid}\", full=true)` 或 `checkpoint.op(action=\"trace\", checkpointId=\"{cid}\", keyword=\"...\")`。\n</current-checkpoint-handoff>"
    );
    if let Some(start) = current.detail.find("<task-target-spec") {
        let spec = current.detail[start..].trim();
        if !spec.is_empty() {
            pointer.push_str("\n\n");
            pointer.push_str(spec);
        }
    }
    append_abandoned_branches_tail_with_cap(&mut pointer, &lineage, abandoned_cap);
    pointer.push_str("\n</checkpoint-pointer>");
    pointer
}

fn render_delta_checkpoint_entry_body(
    prev_spine: &[&CheckpointData],
    prev: &CheckpointData,
    cur_spine: &[&CheckpointData],
    current: &CheckpointData,
) -> String {
    let mut sections: Vec<String> = Vec::new();
    let comp = current.compressed.as_ref();
    let summary_raw = {
        let s = current.summary.trim();
        if !s.is_empty() && !s.contains("### 已读文件与代码检索索引") {
            s
        } else {
            comp.and_then(|c| c.result.as_deref())
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .unwrap_or(s)
        }
    };
    let title = truncate_chars_clean(&current.title, 80);
    if !title.is_empty() {
        sections.push(format!("标题：{title}"));
    }
    let conclusion = truncate_chars_clean(summary_raw, 800);
    if !conclusion.is_empty() && conclusion != title {
        sections.push(format!("### 阶段概要\n{conclusion}"));
    }

    if let Some(c) = comp {
        let prev_facts: std::collections::HashSet<&str> = prev
            .compressed
            .as_ref()
            .map(|pc| pc.key_facts.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        let delta_facts: Vec<String> = c
            .key_facts
            .iter()
            .map(|f| f.trim())
            .filter(|f| !f.is_empty() && !prev_facts.contains(*f))
            .take(12)
            .map(|f| format!("- {}", truncate_chars_clean(f, 240)))
            .collect();
        if !delta_facts.is_empty() {
            sections.push(format!("### 新增/更新核验事实\n{}", delta_facts.join("\n")));
        }

        let prev_artifacts: std::collections::HashSet<&str> = prev
            .compressed
            .as_ref()
            .map(|pc| pc.artifacts.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        let delta_artifacts: Vec<String> = c
            .artifacts
            .iter()
            .map(|a| a.trim())
            .filter(|a| !a.is_empty() && !prev_artifacts.contains(*a))
            .take(12)
            .map(|a| format!("- {}", truncate_chars_clean(a, 140)))
            .collect();
        if !delta_artifacts.is_empty() {
            sections.push(format!("### 新增/更新产物\n{}", delta_artifacts.join("\n")));
        }

        let prev_result = prev
            .compressed
            .as_ref()
            .and_then(|p| p.result.as_deref())
            .unwrap_or("");
        let cur_result = c.result.as_deref().unwrap_or("");
        for (section_heading, rendered_heading) in
            [("关键约束", "新增/更新关键约束"), ("错误与纠偏", "新增/更新错误与纠偏")]
        {
            let prev_items: std::collections::HashSet<String> =
                crate::checkpoint_op::extract_result_section_items(prev_result, section_heading)
                    .into_iter()
                    .collect();
            let delta_items: Vec<String> =
                crate::checkpoint_op::extract_result_section_items(cur_result, section_heading)
                    .into_iter()
                    .filter(|item| !prev_items.contains(item))
                    .take(8)
                    .map(|item| format!("- {}", truncate_chars_clean(&item, 200)))
                    .collect();
            if !delta_items.is_empty() {
                sections.push(format!("### {rendered_heading}\n{}", delta_items.join("\n")));
            }
        }
    }

    // Compare canonical path-keyed working-set against previous checkpoint so merged read ranges
    // and newly written/changed files appear in this immutable delta entry without repeating unchanged rows.
    let prev_ws = crate::checkpoint_op::build_path_keyed_file_working_set(prev_spine, prev, 24, 24, 16);
    let cur_ws = crate::checkpoint_op::build_path_keyed_file_working_set(cur_spine, current, 24, 24, 16);
    let prev_written: std::collections::HashMap<&str, (usize, usize)> = prev_ws
        .written_files
        .iter()
        .map(|w| (w.path.as_str(), (w.added, w.removed)))
        .collect();
    let delta_written: Vec<String> = cur_ws
        .written_files
        .iter()
        .filter(|w| prev_written.get(w.path.as_str()).copied() != Some((w.added, w.removed)))
        .map(|w| format!("- {} (+{}/-{})", w.path, w.added, w.removed))
        .collect();
    if !delta_written.is_empty() {
        sections.push(format!(
            "### 新增/变更已写文件索引（零内联 Diff）\n{}",
            delta_written.join("\n")
        ));
    }

    let prev_reads: std::collections::HashMap<&str, String> = prev_ws
        .read_files
        .iter()
        .map(|r| {
            (
                r.path.as_str(),
                format!("{:?}|{:?}|{}", r.ranges, r.open_ranges, r.read_full),
            )
        })
        .collect();
    let delta_reads: Vec<String> = cur_ws
        .read_files
        .iter()
        .filter(|r| {
            let sig = format!("{:?}|{:?}|{}", r.ranges, r.open_ranges, r.read_full);
            prev_reads.get(r.path.as_str()).map(String::as_str) != Some(sig.as_str())
        })
        .map(|r| {
            let mut parts: Vec<String> = Vec::new();
            if r.read_full {
                parts.push("full".to_string());
            }
            for &(a, b) in &r.ranges {
                if a == b {
                    parts.push(format!("L{a}"));
                } else {
                    parts.push(format!("L{a}-{b}"));
                }
            }
            for o in &r.open_ranges {
                parts.push(o.clone());
            }
            let suffix = if parts.is_empty() {
                String::new()
            } else {
                format!(" ({})", parts.join(", "))
            };
            let seq_prefix = r
                .latest_seq_tag
                .as_deref()
                .map(|t| format!("{t} "))
                .unwrap_or_default();
            format!("- {seq_prefix}{}{suffix}", r.path)
        })
        .collect();
    let prev_queries: std::collections::HashSet<&str> =
        prev_ws.code_queries.iter().map(String::as_str).collect();
    let delta_queries: Vec<String> = cur_ws
        .code_queries
        .iter()
        .filter(|q| !prev_queries.contains(q.as_str()))
        .map(|q| format!("- {q}"))
        .collect();
    if !delta_reads.is_empty() || !delta_queries.is_empty() {
        let mut lines = delta_reads;
        lines.extend(delta_queries);
        sections.push(format!(
            "### 新增/扩展已读文件与代码检索索引\n{}",
            lines.join("\n")
        ));
    }

    if let Some(goal) = comp
        .and_then(|c| c.process.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sections.push(format!(
            "### 下一步行动\n{}",
            truncate_chars_clean(goal, crate::checkpoint_op::PROMPT_NEXT_GOAL_MAX_CHARS)
        ));
    }
    if let Some(learned) = current.learned.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        sections.push(format!("learned: {}", truncate_chars_clean(learned, 240)));
    }
    if let Some(note) = current.note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        sections.push(format!("note: {}", truncate_chars_clean(note, 240)));
    }
    // `<task-target-spec>` is emitted ONCE in the trailing `<checkpoint-pointer>` rather than
    // duplicated across every append-only historical `<checkpoint-entry>`.
    sections.join("\n\n")
}

/// Renders the semantically current checkpoint spine as immutable `User` messages
/// placed BEFORE `Layer::Directive`. Ordinary appends leave earlier messages byte-identical
/// for KV-cache reuse. A new semantic compaction supersedes the older prefix; those bodies
/// remain available through checkpoint read/trace, not in the current model input.
pub fn render_append_only_checkpoint_messages(
    checkpoints: &[CheckpointData],
    active_checkpoint_id: Option<&str>,
    committed_boundary: usize,
    entries: &[ha_types::JournalEntry],
    hp: &layers::HistoryPolicy,
) -> Vec<ModelMessage> {
    let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(
        checkpoints,
        active_checkpoint_id,
    );
    // A semantic checkpoint replaces earlier verified facts and artifacts. Keep those
    // entries in the WAL/tree, but never replay their immutable bodies as current context.
    let spine = crate::checkpoint_op::semantic_compaction_spine_floor(&lineage.active_spine);
    if spine.is_empty() {
        return Vec::new();
    }
    let superseded = lineage.active_spine.len() - spine.len();
    let boundary = committed_boundary.saturating_sub(superseded).min(spine.len());
    let mut out: Vec<ModelMessage> = Vec::new();
    if boundary > 0 {
        if let Some(folded_block) = wrap_history(render_references_with_policy(
            spine[..boundary].iter().copied(),
            boundary,
            true,
            entries,
            hp,
        )) {
            out.push(ModelMessage {
                role: ha_types::MessageRole::User,
                content: folded_block,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            });
        }
    }
    let (ckpt_seqs, human_inputs) = collect_absorbed_human_inputs(entries);
    for idx in boundary..spine.len() {
        let ckpt = spine[idx];
        let prev_opt = idx.checked_sub(1).map(|p| spine[p]);
        let prev_seq = prev_opt
            .and_then(|p| ckpt_seqs.get(p.checkpoint_id.as_str()).copied())
            .unwrap_or(0);
        let cur_seq = ckpt_seqs.get(ckpt.checkpoint_id.as_str()).copied();
        let mut span_inputs = String::new();
        for inp in human_inputs
            .iter()
            .filter(|inp| inp.seq > prev_seq && cur_seq.is_none_or(|hi| inp.seq <= hi))
        {
            write_human_timeline_item(&mut span_inputs, inp, hp.summary_chars);
        }
        let cid = ckpt.checkpoint_id.as_str();
        let ts = format_ts_minute(&ckpt.created_at);
        let outcome = ckpt.outcome.trim();
        let trace_attr = match resolve_checkpoint_trace_seq_bounds(ckpt, entries) {
            (from, Some(to)) => format!(" trace=\"{from}..{to}\""),
            (_, None) => String::new(),
        };
        let is_full_anchor = idx == boundary || prev_opt.is_none();
        let body = if is_full_anchor {
            crate::checkpoint_op::render_prompt_handoff_summary(&spine[..=idx], ckpt)
        } else {
            let prev = prev_opt.expect("prev exists");
            render_delta_checkpoint_entry_body(&spine[..idx], prev, &spine[..=idx], ckpt)
        };
        let inputs_block = if span_inputs.is_empty() {
            String::new()
        } else {
            format!("\n\n### 本段用户输入{}", span_inputs)
        };
        let content = format!(
            "<checkpoint-entry id=\"{cid}\"{trace_attr} outcome=\"{outcome}\" ts=\"{ts}\">\n{body}{inputs_block}\n\n回查：`checkpoint.op(action=\"read\", checkpointId=\"{cid}\", full=true)` 或 `checkpoint.op(action=\"trace\", checkpointId=\"{cid}\", keyword=\"...\")`\n</checkpoint-entry>"
        );
        out.push(ModelMessage {
            role: ha_types::MessageRole::User,
            content,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        });
    }
    out
}

/// Splits the active checkpoint lineage into an append-only historical reference block
/// (stable prefix) and a compact tail pointer block (active handoff + abandoned branches).
pub fn render_handoff_parts(
    checkpoints: &[CheckpointData],
    current: &CheckpointData,
    entries: &[ha_types::JournalEntry],
) -> (Option<String>, String) {
    render_handoff_parts_with_policy(
        checkpoints,
        current,
        entries,
        &layers::HISTORY,
        MAX_ABANDONED_BRANCHES_IN_PROMPT,
    )
}

pub fn render_handoff_parts_with_policy(
    checkpoints: &[CheckpointData],
    current: &CheckpointData,
    entries: &[ha_types::JournalEntry],
    hp: &layers::HistoryPolicy,
    abandoned_cap: usize,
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
    let recent_start = ancestors.len().saturating_sub(hp.recent);
    let chronological_recent: Vec<CheckpointData> = ancestors[recent_start..].to_vec();
    let mut history = wrap_history(render_references_with_policy(
        &chronological_recent,
        0,
        true,
        entries,
        hp,
    ))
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
            write_human_timeline_item(&mut between, input, hp.summary_chars);
        }
        if !between.is_empty() {
            if !history.is_empty() {
                history.push('\n');
            }
            history.push_str(between.trim_start_matches('\n'));
        }
    }
    let trace_attr = match resolve_checkpoint_trace_seq_bounds(current, entries) {
        (from, Some(to)) => format!(" trace=\"{from}..{to}\""),
        (_, None) => String::new(),
    };
    let prompt_handoff =
        crate::checkpoint_op::render_prompt_handoff_summary(&lineage.active_spine, current);
    let mut pointer = format!(
        "<checkpoint-pointer active=\"{}\">\n<current-checkpoint-handoff ref=\"{}\"{trace_attr}>\n本轮交接，沿已核验事实、重要成果与下一步继续。以最新用户指令为准。重新搜索或重读文件前，先查下方交接与查询历史；如需回查流水或原始工具输出，调用 `checkpoint.op(action=\"trace\", checkpointId=\"{}\", keyword=\"...\")`、`checkpoint.op(action=\"trace\", seq=<seq>, full=true)` 或 `checkpoint.op(action=\"read\", checkpointId=\"{}\", includeTrace=true)`；查兄弟/前任任务流水直接传 `taskId=\"task-...\"` 调用 `checkpoint.op(action=\"trace\", ...)`，禁止用 shell/python 手翻 `~/.humanagent/tasks/`。\n{}\n</current-checkpoint-handoff>",
        current.checkpoint_id, current.checkpoint_id, current.checkpoint_id, current.checkpoint_id, prompt_handoff
    );
    append_abandoned_branches_tail_with_cap(&mut pointer, &lineage, abandoned_cap);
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
    render_abandoned_branches_for_active_with_cap(
        checkpoints,
        active_checkpoint_id,
        MAX_ABANDONED_BRANCHES_IN_PROMPT,
    )
}

pub fn render_abandoned_branches_for_active_with_cap(
    checkpoints: &[CheckpointData],
    active_checkpoint_id: Option<&str>,
    abandoned_cap: usize,
) -> Option<String> {
    let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(
        checkpoints,
        active_checkpoint_id,
    );
    let mut out = String::new();
    append_abandoned_branches_tail_with_cap(&mut out, &lineage, abandoned_cap);
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

const RECENT_DELIVERY_SUMMARY_CAP: usize = 900;
const RECENT_DELIVERY_WRITTEN_FILES_CAP: usize = 24;
const RECENT_DELIVERY_LOOKUPS_CAP: usize = 20;

fn truncate_chars_clean(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Renders a compact, non-directive handoff block for the most recent completed delivery
/// in the same session. Each section is budgeted independently so a long summary never
/// truncates written-file or read-file manifests.
pub fn render_recent_session_delivery_handoff(
    source_task_id: &str,
    ckpt: &CheckpointData,
    entries: &[ha_types::JournalEntry],
) -> String {
    let cid = ckpt.checkpoint_id.as_str();
    let ts = format_ts_minute(&ckpt.created_at);
    let outcome = ckpt.outcome.trim();
    let title = truncate_chars_clean(&ckpt.title, 120);
    let summary_body = ckpt
        .compressed
        .as_ref()
        .and_then(|c| c.result.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ckpt.summary.trim());
    let summary_text = truncate_chars_clean(summary_body, RECENT_DELIVERY_SUMMARY_CAP);

    let mut written_lines: Vec<String> = Vec::new();
    if let Some(comp) = ckpt.compressed.as_ref() {
        for fc in comp.file_changes.iter().take(RECENT_DELIVERY_WRITTEN_FILES_CAP) {
            written_lines.push(format!("- {} (+{}/-{})", fc.path.trim(), fc.added, fc.removed));
        }
        let rem = RECENT_DELIVERY_WRITTEN_FILES_CAP.saturating_sub(written_lines.len());
        for art in comp.artifacts.iter().take(rem) {
            let clean = art.trim();
            if !clean.is_empty() {
                written_lines.push(format!("- {clean}"));
            }
        }
    }
    let total_written = ckpt
        .compressed
        .as_ref()
        .map(|c| c.file_changes.len() + c.artifacts.iter().filter(|a| !a.trim().is_empty()).count())
        .unwrap_or(0);
    let written_section = if written_lines.is_empty() {
        "- （本轮未记录写入或产出文件）".to_string()
    } else if total_written > written_lines.len() {
        format!(
            "{}\n- ...（其余 {} 项见 `checkpoint.op(action=\"read\", taskId=\"{source_task_id}\", checkpointId=\"{cid}\", full=true)`）",
            written_lines.join("\n"),
            total_written - written_lines.len()
        )
    } else {
        written_lines.join("\n")
    };

    let valid_lookups: Vec<&str> = ckpt
        .lookup_history
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let skip_lookups = valid_lookups.len().saturating_sub(RECENT_DELIVERY_LOOKUPS_CAP);
    let lookup_section = if valid_lookups.is_empty() {
        "- （本轮未记录已读文件或代码查询）".to_string()
    } else {
        valid_lookups
            .into_iter()
            .skip(skip_lookups)
            .map(|l| format!("- {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    };

    let seq_note = match resolve_checkpoint_trace_seq_bounds(ckpt, entries) {
        (from, Some(to)) => format!(" trace=\"{from}..{to}\""),
        (_, None) => String::new(),
    };

    format!(
        "<recent-session-delivery-handoff taskId=\"{source_task_id}\" checkpointId=\"{cid}\" outcome=\"{outcome}\" ts=\"{ts}\"{seq_note}>\n\
         上轮同会话已完成交付交接（仅作背景参考，非当前待办指令；若用户新消息延续该交付，先看下方摘要与文件清单并按需回查，无关则忽略）。\n\
         ### 交付摘要\n\
         标题：{title}\n\
         {summary_text}\n\n\
         ### 写入与产出文件清单\n\
         {written_section}\n\n\
         ### 已读文件与代码查询历史\n\
         {lookup_section}\n\n\
         ### 回查命令\n\
         - 完整详情与 diff：`checkpoint.op(action=\"read\", taskId=\"{source_task_id}\", checkpointId=\"{cid}\", full=true)`\n\
         - 回读某条已读结果：`checkpoint.op(action=\"trace\", taskId=\"{source_task_id}\", seq=<结果seq>, full=true)`（带 `[task=<child> seq=...]` 的条目把 `taskId` 换成 `<child>`）\n\
         - 按关键词检索：`checkpoint.op(action=\"trace\", taskId=\"{source_task_id}\", keyword=\"<关键词>\")`\n\
         </recent-session-delivery-handoff>"
    )
}

/// Renders only the append-only active spine history references (no `<abandoned-branches>`).
pub fn render_history_index_only<'a>(
    checkpoints: &'a [CheckpointData],
    active_checkpoint_id: Option<&'a str>,
    boundary: usize,
    entries: &[ha_types::JournalEntry],
) -> (Option<String>, Option<&'a CheckpointData>) {
    render_history_index_only_with_policy(
        checkpoints,
        active_checkpoint_id,
        boundary,
        entries,
        &layers::HISTORY,
        MAX_ABANDONED_BRANCHES_IN_PROMPT,
    )
}

pub fn render_history_index_only_with_policy<'a>(
    checkpoints: &'a [CheckpointData],
    active_checkpoint_id: Option<&'a str>,
    boundary: usize,
    entries: &[ha_types::JournalEntry],
    hp: &layers::HistoryPolicy,
    abandoned_cap: usize,
) -> (Option<String>, Option<&'a CheckpointData>) {
    let current = layers::active_handoff(entries)
        .and_then(|id| checkpoints.iter().rev().find(|c| c.checkpoint_id == id));
    let Some(current) = current else {
        let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(
            checkpoints,
            active_checkpoint_id,
        );
        let history = wrap_history(render_references_with_policy(
            lineage.active_spine.iter().copied(),
            boundary,
            false,
            entries,
            hp,
        ));
        return (history, None);
    };
    let (history, _) = render_handoff_parts_with_policy(checkpoints, current, entries, hp, abandoned_cap);
    (history, Some(current))
}

pub const MAX_ABANDONED_BRANCHES_IN_PROMPT: usize = 12;

pub(crate) fn append_abandoned_branches_tail(
    out: &mut String,
    lineage: &crate::checkpoint_tree_op::CheckpointLineageProjection<'_>,
) {
    append_abandoned_branches_tail_with_cap(out, lineage, MAX_ABANDONED_BRANCHES_IN_PROMPT);
}

pub(crate) fn append_abandoned_branches_tail_with_cap(
    out: &mut String,
    lineage: &crate::checkpoint_tree_op::CheckpointLineageProjection<'_>,
    abandoned_cap: usize,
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
    let start = items.len().saturating_sub(abandoned_cap);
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
        out.push_str(&format!(
            "\n- [已废弃{} | ref:{}{}] {} — {}",
            anchor_note, n.checkpoint_id, seq_note, n.title, lesson
        ));
    }
    out.push_str("\n</abandoned-branches>");
}

pub(crate) fn render_references<'a>(
    checkpoints: impl IntoIterator<Item = &'a CheckpointData>,
    boundary: usize,
    index_only: bool,
    entries: &[ha_types::JournalEntry],
) -> String {
    render_references_with_policy(checkpoints, boundary, index_only, entries, &layers::HISTORY)
}

pub(crate) fn render_references_with_policy<'a>(
    checkpoints: impl IntoIterator<Item = &'a CheckpointData>,
    boundary: usize,
    index_only: bool,
    entries: &[ha_types::JournalEntry],
    hp: &layers::HistoryPolicy,
) -> String {
    use std::fmt::Write;
    let mut iter = checkpoints.into_iter().peekable();
    if iter.peek().is_none() {
        return String::new();
    }
    let (ckpt_seqs, human_inputs) = collect_absorbed_human_inputs(entries);
    let mut input_cursor = 0usize;
    let hp = *hp;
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
        let trace_note = match resolve_checkpoint_trace_seq_bounds(c, entries) {
            (from, Some(to)) => format!(" | trace:{from}..{to}"),
            (_, None) => String::new(),
        };
        match mode {
            layers::HistoryDetail::ErrorTitle => {
                write!(
                    out,
                    "\n> - [error-slot | {ts} | ref:{}{trace_note}] {title}",
                    c.checkpoint_id
                )
                .unwrap();
            }
            layers::HistoryDetail::Title
            | layers::HistoryDetail::Summary
            | layers::HistoryDetail::Expanded => {
                write!(
                    out,
                    "\n> - [ckpt #{} | {ts} | ref:{}{trace_note}] {title}",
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
                // Folded history keeps a compact recall anchor: failed checkpoints are no longer
                // title-only, and key constraints / errors survive even after the detail body is folded.
                if i < boundary {
                    if let Some(comp) = c.compressed.as_ref() {
                        let facts: Vec<String> = comp
                            .key_facts
                            .iter()
                            .map(|s| s.trim())
                            .filter(|s| !s.is_empty())
                            .take(3)
                            .map(|s| truncate_chars_clean(s, 150))
                            .collect();
                        if !facts.is_empty() {
                            out.push_str("\n>   keyFacts: ");
                            out.push_str(&facts.join(" | "));
                        }
                        let result_body = comp.result.as_deref().unwrap_or("");
                        for (section_heading, label) in
                            [("关键约束", "critical"), ("错误与纠偏", "errors")]
                        {
                            let items: Vec<String> =
                                crate::checkpoint_op::extract_result_section_items(
                                    result_body,
                                    section_heading,
                                )
                                .into_iter()
                                .take(3)
                                .map(|item| truncate_chars_clean(&item, 150))
                                .collect();
                            if !items.is_empty() {
                                out.push_str("\n>   ");
                                out.push_str(label);
                                out.push_str(": ");
                                out.push_str(&items.join(" | "));
                            }
                        }
                    }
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
                if let Some(learned) = c.learned.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    out.push_str("\n>   learned: ");
                    out.extend(learned.chars().take(hp.summary_chars));
                }
                if let Some(note) = c.note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    out.push_str("\n>   note: ");
                    out.extend(note.chars().take(hp.summary_chars));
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

#[cfg(test)]
mod trace_seq_bounds_tests {
    use super::*;
    use std::collections::BTreeMap;

    fn entry(seq: u64, kind: &str, ckpt_id: Option<&str>) -> ha_types::JournalEntry {
        let mut data = BTreeMap::new();
        if let Some(id) = ckpt_id {
            data.insert("checkpointId".into(), serde_json::Value::String(id.into()));
        }
        ha_types::JournalEntry {
            seq,
            ts: "2026-12-25T00:00:00Z".into(),
            kind: kind.into(),
            data,
        }
    }

    #[test]
    fn explicit_bounds_are_preserved_verbatim() {
        let ckpt = CheckpointData {
            checkpoint_id: "ckpt-explicit".into(),
            journal_from_seq: Some(10),
            journal_to_seq: Some(25),
            ..Default::default()
        };
        let entries = vec![entry(30, "checkpoint", Some("ckpt-explicit"))];
        assert_eq!(
            resolve_checkpoint_trace_seq_bounds(&ckpt, &entries),
            (10, Some(25))
        );
    }

    #[test]
    fn missing_bounds_derive_non_overlapping_slices_across_checkpoints_and_branches() {
        let entries = vec![
            entry(1, "task.created", None),
            entry(2, "tool.call", None),
            entry(3, "tool.result", None),
            entry(4, "checkpoint", Some("ckpt-1")),
            entry(5, "tool.call", None),
            entry(6, "checkpoint.branched", Some("ckpt-branch")),
            entry(7, "tool.call", None),
            entry(8, "tool.result", None),
            entry(9, "checkpoint", Some("ckpt-2")),
        ];
        let ckpt1 = CheckpointData {
            checkpoint_id: "ckpt-1".into(),
            outcome: "succeeded".into(),
            title: "turn 1".into(),
            summary: "s1".into(),
            detail: "d1".into(),
            created_at: "2026-12-25T00:01:00Z".into(),
            turn_count: 1,
            ..Default::default()
        };
        let ckpt2 = CheckpointData {
            checkpoint_id: "ckpt-2".into(),
            outcome: "succeeded".into(),
            title: "turn 2".into(),
            summary: "s2".into(),
            detail: "d2".into(),
            created_at: "2026-12-25T00:02:00Z".into(),
            turn_count: 2,
            ..Default::default()
        };
        let ckpt_missing = CheckpointData {
            checkpoint_id: "ckpt-unknown".into(),
            outcome: "succeeded".into(),
            title: "missing".into(),
            summary: "sm".into(),
            detail: "dm".into(),
            created_at: "2026-12-25T00:03:00Z".into(),
            turn_count: 3,
            ..Default::default()
        };

        assert_eq!(
            resolve_checkpoint_trace_seq_bounds(&ckpt1, &entries),
            (1, Some(4))
        );
        assert_eq!(
            resolve_checkpoint_trace_seq_bounds(&ckpt2, &entries),
            (7, Some(9))
        );
        assert_eq!(
            resolve_checkpoint_trace_seq_bounds(&ckpt_missing, &entries),
            (1, None)
        );

        let refs = render_references(&[ckpt1.clone(), ckpt2.clone(), ckpt_missing.clone()], 0, false, &entries);
        assert!(refs.contains("ref:ckpt-1 | trace:1..4]"), "refs={refs}");
        assert!(refs.contains("ref:ckpt-2 | trace:7..9]"), "refs={refs}");
        assert!(refs.contains("ref:ckpt-unknown]"), "unknown ckpt must omit trace note: {refs}");

        let (_, pointer) = render_handoff_parts(&[ckpt1, ckpt2.clone()], &ckpt2, &entries);
        assert!(
            pointer.contains("<current-checkpoint-handoff ref=\"ckpt-2\" trace=\"7..9\">"),
            "pointer={pointer}"
        );
        assert!(
            pointer.contains("checkpoint.op(action=\"read\", checkpointId=\"ckpt-2\", includeTrace=true)"),
            "pointer={pointer}"
        );
    }

    #[test]
    fn renders_learned_and_note_when_present_and_omits_when_blank() {
        let with_meta = CheckpointData {
            checkpoint_id: "ckpt-meta".into(),
            outcome: "succeeded".into(),
            title: "ship fix".into(),
            summary: "fixed bug".into(),
            detail: "detailed trace".into(),
            created_at: "2026-12-26T00:00:00Z".into(),
            turn_count: 1,
            learned: Some("always fetch origin/main first".into()),
            note: Some("temp worktree cleaned".into()),
            ..Default::default()
        };
        let without_meta = CheckpointData {
            checkpoint_id: "ckpt-plain".into(),
            outcome: "succeeded".into(),
            title: "plain".into(),
            summary: "plain summary".into(),
            detail: "plain detail".into(),
            created_at: "2026-12-26T00:01:00Z".into(),
            turn_count: 2,
            learned: Some("   ".into()),
            note: None,
            ..Default::default()
        };
        let refs = render_references(&[with_meta, without_meta], 0, false, &[]);
        assert!(refs.contains(">   learned: always fetch origin/main first"), "refs={refs}");
        assert!(refs.contains(">   note: temp worktree cleaned"), "refs={refs}");
        assert_eq!(refs.matches(">   learned:").count(), 1, "refs={refs}");
        assert_eq!(refs.matches(">   note:").count(), 1, "refs={refs}");
    }

    fn compressed_ckpt(
        id: &str,
        outcome: &str,
        title: &str,
        summary: &str,
        result: &str,
        process: &str,
        facts: Vec<&str>,
    ) -> CheckpointData {
        CheckpointData {
            checkpoint_id: id.into(),
            outcome: outcome.into(),
            title: title.into(),
            summary: summary.into(),
            detail: result.into(),
            created_at: "2026-12-31T00:00:00Z".into(),
            turn_count: 1,
            compressed: Some(ha_types::CompressedCheckpoint {
                summary: summary.into(),
                purpose: Some(title.into()),
                process: Some(process.into()),
                result: Some(result.into()),
                key_facts: facts.into_iter().map(ToString::to_string).collect(),
                artifacts: Vec::new(),
                file_changes: Vec::new(),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn delta_checkpoint_keeps_critical_constraints_errors_and_long_next_goal() {
        let c1 = compressed_ckpt(
            "ckpt-1",
            "continued",
            "phase 1",
            "phase 1 summary",
            "phase 1 detail\n\n## 关键约束\n- old constraint\n\n## 错误与纠偏\n- old error",
            "continue phase 1",
            vec!["fact 1"],
        );
        let long_goal = format!(
            "STEP-START {} NEXT-GOAL-TAIL",
            "下一步必须保留完整主线和约束.".repeat(40)
        );
        assert!(long_goal.chars().count() > 260);
        let c2 = compressed_ckpt(
            "ckpt-2",
            "continued",
            "phase 2",
            "phase 2 summary",
            "phase 2 detail\n\n## 关键约束\n- MUST-KEEP-CONSTRAINT: never drop critical context\n- old constraint\n\n## 错误与纠偏\n- MUST-KEEP-ERROR: fixed transient failure",
            &long_goal,
            vec!["fact 2"],
        );
        let msgs = render_append_only_checkpoint_messages(
            &[c1.clone(), c2.clone()],
            Some("ckpt-2"),
            0,
            &[],
            &layers::HISTORY,
        );
        let full_anchor = crate::checkpoint_op::render_prompt_handoff_summary(&[&c1, &c2], &c2);
        assert!(
            full_anchor.contains("NEXT-GOAL-TAIL"),
            "full-anchor long nextGoal tail was truncated:\n{full_anchor}"
        );
        let joined = msgs
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n---\n");
        assert!(
            joined.contains("MUST-KEEP-CONSTRAINT: never drop critical context"),
            "critical constraint missing:\n{joined}"
        );
        assert!(
            joined.contains("old constraint") && joined.contains("old error"),
            "full-anchor critical constraints/errors missing:\n{joined}"
        );
        assert!(
            joined.contains("MUST-KEEP-ERROR: fixed transient failure"),
            "errors and corrections missing:\n{joined}"
        );
        assert!(
            joined.contains("NEXT-GOAL-TAIL"),
            "long nextGoal tail was truncated:\n{joined}"
        );
    }

    #[test]
    fn folded_failed_checkpoint_keeps_summary_facts_and_constraints() {
        let failed = compressed_ckpt(
            "ckpt-failed",
            "failed",
            "failed phase",
            "FAIL-SUMMARY-MARKER: compaction request failed",
            "detail\n\n## 关键约束\n- FAIL-CRITICAL-MARKER\n\n## 错误与纠偏\n- FAIL-ERROR-MARKER",
            "failed next goal",
            vec!["FAIL-FACT-MARKER"],
        );
        let latest = compressed_ckpt(
            "ckpt-latest",
            "succeeded",
            "latest phase",
            "latest summary",
            "latest detail",
            "latest next goal",
            vec!["latest fact"],
        );
        let refs = render_references_with_policy(
            &[failed, latest],
            1,
            true,
            &[],
            &layers::HISTORY,
        );
        assert!(refs.contains("FAIL-SUMMARY-MARKER"), "failed summary missing: {refs}");
        assert!(refs.contains("FAIL-FACT-MARKER"), "failed keyFacts missing: {refs}");
        assert!(refs.contains("FAIL-CRITICAL-MARKER"), "failed critical context missing: {refs}");
        assert!(refs.contains("FAIL-ERROR-MARKER"), "failed errors missing: {refs}");
    }
}
