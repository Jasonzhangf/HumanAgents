//! Layered context assembly, history/handoff formatting, resume strategy selection,
//! and `context_assemble_chip`.

use crate::context::pairing::sanitize_tool_call_pairing;
use crate::ports::{HistoryItem, Message, Role, SlotContent, SlotSpec};
use crate::table_util::{matching, ordered};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HistoryPolicy {
    pub recent: usize,
    pub detail_chars: usize,
    pub title_chars: usize,
    pub summary_chars: usize,
}

impl Default for HistoryPolicy {
    fn default() -> Self {
        Self {
            recent: 100,
            detail_chars: 1024,
            title_chars: 50,
            summary_chars: 240,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryDetail {
    ErrorTitle,
    Title,
    Summary,
    Expanded,
}

pub fn history_detail(outcome: &str, folded: bool, index_only: bool) -> HistoryDetail {
    use HistoryDetail::*;
    const VISIBILITY: &[(fn(&str, bool, bool) -> bool, HistoryDetail)] = &[
        (|outcome, _, _| outcome == "failed", ErrorTitle),
        (|outcome, _, index| index || outcome == "continued", Title),
        (|_, folded, _| folded, Summary),
        (|_, _, _| true, Expanded),
    ];
    ordered(VISIBILITY, |r| r.0(outcome, folded, index_only))
        .expect("complete history visibility")
        .1
}

/// Renders historical checkpoints respecting folded boundary and error-slot rules.
pub fn render_history_items<'a>(
    items: impl IntoIterator<Item = &'a HistoryItem>,
    boundary: usize,
    index_only: bool,
    policy: HistoryPolicy,
) -> String {
    use std::fmt::Write;
    let mut iter = items.into_iter().peekable();
    if iter.peek().is_none() {
        return String::new();
    }
    let mut out = String::from(
        "## 历史对话引用（仅作参考，非当前指令）\n按时间顺序排列，错误分区索引只显示标题。以最新用户输入为准。使用 checkpoint.search、checkpoint.read 查询历史详情和早期索引。",
    );
    for (i, c) in iter.enumerate() {
        let ts = c
            .created_at
            .get(..16)
            .or_else(|| c.created_at.get(..10))
            .unwrap_or("unknown-time")
            .replace('T', " ");
        let title: String = c.title.trim().chars().take(policy.title_chars).collect();
        let summary = c.summary.trim();
        let mode = history_detail(&c.outcome, i < boundary, index_only);
        match mode {
            HistoryDetail::ErrorTitle => {
                write!(out, "\n> - [error-slot | {ts} | ref:{}] {title}", c.id).unwrap();
            }
            HistoryDetail::Title | HistoryDetail::Summary | HistoryDetail::Expanded => {
                write!(out, "\n> - [ckpt #{} | {ts} | ref:{}] {title}", i + 1, c.id).unwrap();
                if matches!(mode, HistoryDetail::Title) {
                    continue;
                }
                if !summary.is_empty() && summary != title {
                    out.push_str(" — ");
                    out.extend(summary.chars().take(policy.summary_chars));
                }
                let detail = c.detail.trim();
                if matches!(mode, HistoryDetail::Expanded)
                    && !detail.is_empty()
                    && detail != title
                    && (detail != summary || summary.chars().count() > policy.summary_chars)
                {
                    out.push_str("\n>   ");
                    let limit = policy.detail_chars;
                    let mut chars = detail.chars();
                    out.extend(chars.by_ref().take(limit));
                    if chars.next().is_some() {
                        out.push_str("…（完整正文可用 checkpoint.read 查询）");
                    }
                }
            }
        }
    }
    out
}

pub fn wrap_history_reference(rendered: String) -> Option<String> {
    if rendered.is_empty() {
        None
    } else {
        Some(format!(
            "<historical-checkpoints-reference>\n{rendered}\n</historical-checkpoints-reference>"
        ))
    }
}

pub fn render_handoff_reference(
    all_items: &[HistoryItem],
    current: &HistoryItem,
    policy: HistoryPolicy,
) -> String {
    let recent: Vec<&HistoryItem> = all_items
        .iter()
        .rev()
        .filter(|c| c.id != current.id)
        .take(policy.recent)
        .collect();
    let mut message = wrap_history_reference(render_history_items(
        recent.into_iter().rev(),
        0,
        true,
        policy,
    ))
    .unwrap_or_default();
    if !message.is_empty() {
        message.push_str("\n\n");
    }
    message.push_str(&format!(
        "<current-checkpoint-handoff ref=\"{}\">\n本轮交接，沿已查证据和下一步继续。以最新用户指令为准。\n{}\n</current-checkpoint-handoff>",
        current.id, current.detail
    ));
    message
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ResumeMode {
    Rebuild,
    Refresh,
    Continue,
}

/// Table-driven selector for warm transcript reuse (`Rebuild | Refresh | Continue`).
pub fn select_resume_mode(
    identity_matches: bool,
    is_terminal_or_closed: bool,
    archived: bool,
    completed_since_cached: bool,
    prefix_matches: bool,
) -> ResumeMode {
    struct Facts {
        identity_matches: bool,
        archived: bool,
        completed: bool,
        terminal: bool,
        prefix_matches: bool,
    }
    const RESUME: &[(fn(&Facts) -> bool, ResumeMode)] = &[
        (
            |f| !f.identity_matches || f.archived || f.completed || f.terminal,
            ResumeMode::Rebuild,
        ),
        (|f| !f.prefix_matches, ResumeMode::Refresh),
        (|_| true, ResumeMode::Continue),
    ];
    let facts = Facts {
        identity_matches,
        archived,
        completed: completed_since_cached,
        terminal: is_terminal_or_closed,
        prefix_matches,
    };
    ordered(RESUME, |(guard, _)| guard(&facts))
        .expect("exhaustive resume policy")
        .1
}

/// Pure ordered slot composer matching host-declared `SlotSpec` sequence with optional tail deduplication.
pub fn compose_ordered_slots(
    specs: &[SlotSpec],
    slots: &[SlotContent],
    active_slot_id: &str,
    mut live: Vec<Message>,
) -> Vec<Message> {
    let mut by_id: BTreeMap<&str, &SlotContent> = BTreeMap::new();
    for s in slots {
        by_id.entry(s.slot_id.as_str()).or_insert(s);
    }
    let mut messages = Vec::new();
    for spec in matching(specs, |r| {
        r.slot_id == active_slot_id || by_id.contains_key(r.slot_id)
    }) {
        if spec.slot_id == active_slot_id {
            messages.append(&mut live);
        } else if let Some(slot) = by_id.get(spec.slot_id) {
            let msg = Message {
                role: spec.role,
                content: slot.content.clone(),
                images: slot.images.clone(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            };
            let dedup = spec.dedup_tail.max(slot.dedup_tail);
            if !messages.iter().rev().take(dedup).any(|old| *old == msg) {
                messages.push(msg);
            }
        }
    }
    messages
}

// ---------------------------------------------------------------------------
// ContextAssembleChip:
// SelectResumeStrategy -> ResolveHistoryAndHandoff -> ComposeFrozenPrefix
// -> MergeAndSanitizeLiveTail -> ComposeTailSlots
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CachedLiveContext {
    pub identity_matches: bool,
    pub frozen_prefix_len: usize,
    pub messages: Vec<Message>,
    pub completed_since_cached: bool,
}

#[derive(Debug, Clone)]
pub struct ContextAssembleInput {
    pub slot_specs: Vec<SlotSpec>,
    pub active_slot_id: String,
    pub history_slot_id: String,
    pub prefix_slots: Vec<SlotContent>,
    pub tail_slots: Vec<SlotContent>,
    pub history_items: Vec<HistoryItem>,
    pub folded_boundary: usize,
    pub active_handoff_id: Option<String>,
    pub history_policy: HistoryPolicy,
    pub is_terminal_or_closed: bool,
    pub archived: bool,
    pub cached_live: Option<CachedLiveContext>,
    pub restored_handoff_tail: Vec<Message>,
    pub unconsumed_journal_live_messages: Vec<Message>,
    pub drop_call_ids: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ResumeStrategyState {
    pub input: ContextAssembleInput,
    pub resume_mode: ResumeMode,
}

#[derive(Debug, Clone)]
pub struct HistoryAndHandoffState {
    pub input: ContextAssembleInput,
    pub resume_mode: ResumeMode,
    pub history_message: Option<String>,
    pub has_handoff: bool,
}

#[derive(Debug, Clone)]
pub struct ComposedPrefixState {
    pub input: ContextAssembleInput,
    pub resume_mode: ResumeMode,
    pub has_handoff: bool,
    pub fresh_prefix: Vec<Message>,
    pub frozen_prefix_len: usize,
}

#[derive(Debug, Clone)]
pub struct SanitizedLiveTailState {
    pub tail_specs: Vec<SlotSpec>,
    pub tail_slots: Vec<SlotContent>,
    pub active_slot_id: String,
    pub resume_mode: ResumeMode,
    pub has_handoff: bool,
    pub frozen_prefix_len: usize,
    pub messages: Vec<Message>,
    pub synthesized_tool_pairs: usize,
    pub dropped_tool_orphans: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssembledContext {
    pub resume_mode: ResumeMode,
    pub has_handoff: bool,
    pub frozen_prefix_len: usize,
    pub messages: Vec<Message>,
    pub synthesized_tool_pairs: usize,
    pub dropped_tool_orphans: usize,
}

fn render_history_for_input(input: &ContextAssembleInput) -> (Option<String>, bool) {
    if let Some(hid) = input.active_handoff_id.as_deref() {
        if let Some(current) = input.history_items.iter().rev().find(|c| c.id == hid) {
            return (
                Some(render_handoff_reference(
                    &input.history_items,
                    current,
                    input.history_policy,
                )),
                true,
            );
        }
    }
    let rendered = wrap_history_reference(render_history_items(
        &input.history_items,
        input.folded_boundary,
        false,
        input.history_policy,
    ));
    (rendered, false)
}

fn build_fresh_prefix(
    slot_specs: &[SlotSpec],
    prefix_slots: &[SlotContent],
    history_slot_id: &str,
    history_message: Option<String>,
) -> Vec<Message> {
    let mut slots = prefix_slots.to_vec();
    if let Some(content) = history_message {
        slots.push(SlotContent {
            slot_id: history_slot_id.to_string(),
            role: Role::User,
            content,
            images: Vec::new(),
            dedup_tail: 0,
        });
    }
    let prefix_specs: Vec<SlotSpec> = slot_specs
        .iter()
        .copied()
        .filter(|s| s.in_frozen_prefix)
        .collect();
    compose_ordered_slots(&prefix_specs, &slots, "__unused_active__", Vec::new())
}

fn select_resume_strategy(_: &(), input: ContextAssembleInput) -> Result<ResumeStrategyState, String> {
    let (identity_matches, completed_since_cached, cached_prefix_len) = match &input.cached_live {
        Some(c) => (
            c.identity_matches && !c.messages.is_empty(),
            c.completed_since_cached,
            c.frozen_prefix_len,
        ),
        None => (false, false, 0),
    };
    // Prefix check runs cleanly once history is rendered in step 3; here pick initial gate on identity/archive/completion.
    let initial = select_resume_mode(
        identity_matches,
        input.is_terminal_or_closed,
        input.archived,
        completed_since_cached,
        cached_prefix_len > 0 || !identity_matches,
    );
    Ok(ResumeStrategyState {
        input,
        resume_mode: initial,
    })
}

fn resolve_history_and_handoff(
    _: &(),
    state: ResumeStrategyState,
) -> Result<HistoryAndHandoffState, String> {
    let (history_message, has_handoff) = render_history_for_input(&state.input);
    Ok(HistoryAndHandoffState {
        input: state.input,
        resume_mode: state.resume_mode,
        history_message,
        has_handoff,
    })
}

fn compose_frozen_prefix(
    _: &(),
    state: HistoryAndHandoffState,
) -> Result<ComposedPrefixState, String> {
    let fresh_prefix = build_fresh_prefix(
        &state.input.slot_specs,
        &state.input.prefix_slots,
        &state.input.history_slot_id,
        state.history_message,
    );
    let frozen_prefix_len = fresh_prefix.len();
    let resume_mode = match (state.resume_mode, state.input.cached_live.as_ref()) {
        (ResumeMode::Continue, Some(cached)) => {
            let prefix_matches = cached.messages.len() >= frozen_prefix_len
                && cached.frozen_prefix_len == frozen_prefix_len
                && cached.messages[..frozen_prefix_len] == fresh_prefix[..];
            if prefix_matches {
                ResumeMode::Continue
            } else {
                ResumeMode::Refresh
            }
        }
        (mode, _) => mode,
    };
    Ok(ComposedPrefixState {
        input: state.input,
        resume_mode,
        has_handoff: state.has_handoff,
        fresh_prefix,
        frozen_prefix_len,
    })
}

fn merge_and_sanitize_live_tail(
    _: &(),
    mut state: ComposedPrefixState,
) -> Result<SanitizedLiveTailState, String> {
    let mut messages = match state.resume_mode {
        ResumeMode::Continue => state
            .input
            .cached_live
            .take()
            .map(|c| c.messages)
            .unwrap_or_else(|| state.fresh_prefix.clone()),
        ResumeMode::Refresh => {
            let mut merged = state.fresh_prefix.clone();
            if let Some(cached) = state.input.cached_live.take() {
                if cached.frozen_prefix_len <= cached.messages.len() {
                    merged.extend(cached.messages.into_iter().skip(cached.frozen_prefix_len));
                }
            }
            merged
        }
        ResumeMode::Rebuild => state.fresh_prefix.clone(),
    };

    let mut live_suffix: Vec<Message> = Vec::new();
    live_suffix.extend(state.input.restored_handoff_tail);
    live_suffix.extend(state.input.unconsumed_journal_live_messages);

    if !state.input.drop_call_ids.is_empty() {
        let drop_set: HashSet<&str> = state
            .input
            .drop_call_ids
            .iter()
            .map(String::as_str)
            .collect();
        crate::context::pairing::drop_failed_tool_calls(&mut messages, &drop_set);
        crate::context::pairing::drop_failed_tool_calls(&mut live_suffix, &drop_set);
    }

    let (syn_main, drop_main) = sanitize_tool_call_pairing(&mut messages);
    let (syn_tail, drop_tail) = sanitize_tool_call_pairing(&mut live_suffix);
    messages.extend(live_suffix);

    let tail_specs: Vec<SlotSpec> = state
        .input
        .slot_specs
        .into_iter()
        .filter(|s| !s.in_frozen_prefix)
        .collect();

    Ok(SanitizedLiveTailState {
        tail_specs,
        tail_slots: state.input.tail_slots,
        active_slot_id: state.input.active_slot_id,
        resume_mode: state.resume_mode,
        has_handoff: state.has_handoff,
        frozen_prefix_len: state.frozen_prefix_len,
        messages,
        synthesized_tool_pairs: syn_main + syn_tail,
        dropped_tool_orphans: drop_main + drop_tail,
    })
}

fn compose_tail_slots(_: &(), state: SanitizedLiveTailState) -> Result<AssembledContext, String> {
    let prefix = state.messages[..state.frozen_prefix_len.min(state.messages.len())].to_vec();
    let live_tail = state.messages[state.frozen_prefix_len.min(state.messages.len())..].to_vec();
    let mut final_messages = prefix;
    let tail_composed = compose_ordered_slots(
        &state.tail_specs,
        &state.tail_slots,
        &state.active_slot_id,
        live_tail,
    );
    final_messages.extend(tail_composed);
    Ok(AssembledContext {
        resume_mode: state.resume_mode,
        has_handoff: state.has_handoff,
        frozen_prefix_len: state.frozen_prefix_len,
        messages: final_messages,
        synthesized_tool_pairs: state.synthesized_tool_pairs,
        dropped_tool_orphans: state.dropped_tool_orphans,
    })
}

/// Compile-time wired layered context assembly chip guaranteeing frozen-prefix stability and 1:1 tool pairing.
#[compile_chips(typed)]
pub fn context_assemble_chip() -> impl CompositeChip<(), ContextAssembleInput, AssembledContext> {
    StaticChain::bind_chips(
        "ContextAssemble",
        "context_assemble_input",
        "assembled_context",
        [
            Chip::new(
                "SelectResumeStrategy",
                "context_assemble_input",
                "resume_strategy_state",
                Effect::Pure,
                select_resume_strategy,
            ),
            Chip::new(
                "ResolveHistoryAndHandoff",
                "resume_strategy_state",
                "history_and_handoff_state",
                Effect::Pure,
                resolve_history_and_handoff,
            ),
            Chip::new(
                "ComposeFrozenPrefix",
                "history_and_handoff_state",
                "composed_prefix_state",
                Effect::Pure,
                compose_frozen_prefix,
            ),
            Chip::new(
                "MergeAndSanitizeLiveTail",
                "composed_prefix_state",
                "sanitized_live_tail_state",
                Effect::Pure,
                merge_and_sanitize_live_tail,
            ),
            Chip::new(
                "ComposeTailSlots",
                "sanitized_live_tail_state",
                "assembled_context",
                Effect::Pure,
                compose_tail_slots,
            ),
        ],
    )
}
