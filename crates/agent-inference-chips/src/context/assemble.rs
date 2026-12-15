//! Layered context assembly, cold-policy history formatting, resume strategy,
//! and 3-step `context_assemble_chip`.

use crate::context::pairing::{sanitize_tool_call_pairing_with_note, DEFAULT_MISSING_TOOL_NOTE};
use crate::ports::{HistoryItem, Message, Role, SlotContent, SlotSpec};
use crate::table_util::select;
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

#[derive(Clone, Copy, Debug)]
pub struct HistoryVisibilityRule {
    pub matches: fn(&str, bool, bool) -> bool,
    pub detail: HistoryDetail,
}

pub const DEFAULT_HISTORY_VISIBILITY_RULES: &[HistoryVisibilityRule] = &[
    HistoryVisibilityRule {
        matches: |outcome, _, _| outcome == "failed",
        detail: HistoryDetail::ErrorTitle,
    },
    HistoryVisibilityRule {
        matches: |outcome, _, index| outcome != "failed" && (index || outcome == "continued"),
        detail: HistoryDetail::Title,
    },
    HistoryVisibilityRule {
        matches: |outcome, folded, index| outcome != "failed" && !index && outcome != "continued" && folded,
        detail: HistoryDetail::Summary,
    },
    HistoryVisibilityRule {
        matches: |outcome, folded, index| outcome != "failed" && !index && outcome != "continued" && !folded,
        detail: HistoryDetail::Expanded,
    },
];

pub fn history_detail_with_policy(
    rules: &[HistoryVisibilityRule],
    outcome: &str,
    folded: bool,
    index_only: bool,
) -> HistoryDetail {
    select(rules, |r| (r.matches)(outcome, folded, index_only))
        .expect("complete mutually-exclusive history visibility")
        .detail
}

pub fn history_detail(outcome: &str, folded: bool, index_only: bool) -> HistoryDetail {
    history_detail_with_policy(
        DEFAULT_HISTORY_VISIBILITY_RULES,
        outcome,
        folded,
        index_only,
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ResumeMode {
    Rebuild,
    Refresh,
    Continue,
}

#[derive(Clone, Copy, Debug)]
pub struct ResumeFacts {
    pub identity_matches: bool,
    pub archived: bool,
    pub completed: bool,
    pub terminal: bool,
    pub prefix_matches: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct ResumeModeRule {
    pub matches: fn(&ResumeFacts) -> bool,
    pub mode: ResumeMode,
}

pub const DEFAULT_RESUME_MODE_RULES: &[ResumeModeRule] = &[
    ResumeModeRule {
        matches: |f| !f.identity_matches || f.archived || f.completed || f.terminal,
        mode: ResumeMode::Rebuild,
    },
    ResumeModeRule {
        matches: |f| f.identity_matches && !f.archived && !f.completed && !f.terminal && !f.prefix_matches,
        mode: ResumeMode::Refresh,
    },
    ResumeModeRule {
        matches: |f| f.identity_matches && !f.archived && !f.completed && !f.terminal && f.prefix_matches,
        mode: ResumeMode::Continue,
    },
];

/// Table-driven selector for warm transcript reuse (`Rebuild | Refresh | Continue`).
pub fn select_resume_mode_with_policy(
    rules: &[ResumeModeRule],
    identity_matches: bool,
    is_terminal_or_closed: bool,
    archived: bool,
    completed_since_cached: bool,
    prefix_matches: bool,
) -> ResumeMode {
    let facts = ResumeFacts {
        identity_matches,
        archived,
        completed: completed_since_cached,
        terminal: is_terminal_or_closed,
        prefix_matches,
    };
    select(rules, |r| (r.matches)(&facts))
        .expect("exhaustive mutually-exclusive resume policy")
        .mode
}

pub fn select_resume_mode(
    identity_matches: bool,
    is_terminal_or_closed: bool,
    archived: bool,
    completed_since_cached: bool,
    prefix_matches: bool,
) -> ResumeMode {
    select_resume_mode_with_policy(
        DEFAULT_RESUME_MODE_RULES,
        identity_matches,
        is_terminal_or_closed,
        archived,
        completed_since_cached,
        prefix_matches,
    )
}

/// Neutral default slot order (`system`, `history`, `active`).
pub const DEFAULT_CONTEXT_SLOTS: &[SlotSpec] = &[
    SlotSpec {
        slot_id: "system",
        role: Role::System,
        dedup_tail: 0,
        in_frozen_prefix: true,
    },
    SlotSpec {
        slot_id: "history",
        role: Role::User,
        dedup_tail: 0,
        in_frozen_prefix: true,
    },
    SlotSpec {
        slot_id: "active",
        role: Role::User,
        dedup_tail: 0,
        in_frozen_prefix: false,
    },
];

/// Cold read-only policy controlling slot layout, visibility rules, resume rules, and framing text.
#[derive(Clone, Copy, Debug)]
pub struct ContextAssemblePolicy {
    pub slot_specs: &'static [SlotSpec],
    pub active_slot_id: &'static str,
    pub history_slot_id: &'static str,
    pub history_policy: HistoryPolicy,
    pub visibility_rules: &'static [HistoryVisibilityRule],
    pub resume_rules: &'static [ResumeModeRule],
    pub history_header: &'static str,
    pub history_wrap_open: &'static str,
    pub history_wrap_close: &'static str,
    pub handoff_open_prefix: &'static str,
    pub handoff_preamble: &'static str,
    pub handoff_close: &'static str,
    pub missing_tool_note: &'static str,
}

pub const DEFAULT_HISTORY_HEADER: &str =
    "## Historical Context (Reference Only)\nOrdered chronologically; failed entries show title only.";
pub const DEFAULT_HISTORY_WRAP_OPEN: &str = "<historical-checkpoints-reference>\n";
pub const DEFAULT_HISTORY_WRAP_CLOSE: &str = "\n</historical-checkpoints-reference>";
pub const DEFAULT_HANDOFF_OPEN_PREFIX: &str = "<current-checkpoint-handoff ref=\"";
pub const DEFAULT_HANDOFF_PREAMBLE: &str = "\">\n";
pub const DEFAULT_HANDOFF_CLOSE: &str = "\n</current-checkpoint-handoff>";

pub const DEFAULT_CONTEXT_ASSEMBLE_POLICY: ContextAssemblePolicy = ContextAssemblePolicy {
    slot_specs: DEFAULT_CONTEXT_SLOTS,
    active_slot_id: "active",
    history_slot_id: "history",
    history_policy: HistoryPolicy {
        recent: 100,
        detail_chars: 1024,
        title_chars: 50,
        summary_chars: 240,
    },
    visibility_rules: DEFAULT_HISTORY_VISIBILITY_RULES,
    resume_rules: DEFAULT_RESUME_MODE_RULES,
    history_header: DEFAULT_HISTORY_HEADER,
    history_wrap_open: DEFAULT_HISTORY_WRAP_OPEN,
    history_wrap_close: DEFAULT_HISTORY_WRAP_CLOSE,
    handoff_open_prefix: DEFAULT_HANDOFF_OPEN_PREFIX,
    handoff_preamble: DEFAULT_HANDOFF_PREAMBLE,
    handoff_close: DEFAULT_HANDOFF_CLOSE,
    missing_tool_note: DEFAULT_MISSING_TOOL_NOTE,
};

/// Renders historical checkpoints using cold policy formatting and visibility rules.
pub fn render_history_items_with_policy<'a>(
    policy: &ContextAssemblePolicy,
    items: impl IntoIterator<Item = &'a HistoryItem>,
    boundary: usize,
    index_only: bool,
) -> String {
    use std::fmt::Write;
    let mut iter = items.into_iter().peekable();
    if iter.peek().is_none() {
        return String::new();
    }
    let hp = policy.history_policy;
    let mut out = String::from(policy.history_header);
    for (i, c) in iter.enumerate() {
        let ts = c
            .created_at
            .get(..16)
            .or_else(|| c.created_at.get(..10))
            .unwrap_or("unknown-time")
            .replace('T', " ");
        let title: String = c.title.trim().chars().take(hp.title_chars).collect();
        let summary = c.summary.trim();
        let mode = history_detail_with_policy(
            policy.visibility_rules,
            &c.outcome,
            i < boundary,
            index_only,
        );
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
                    out.extend(summary.chars().take(hp.summary_chars));
                }
                let detail = c.detail.trim();
                if matches!(mode, HistoryDetail::Expanded)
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

pub fn render_history_items<'a>(
    items: impl IntoIterator<Item = &'a HistoryItem>,
    boundary: usize,
    index_only: bool,
    history_policy: HistoryPolicy,
) -> String {
    let mut policy = DEFAULT_CONTEXT_ASSEMBLE_POLICY;
    policy.history_policy = history_policy;
    render_history_items_with_policy(&policy, items, boundary, index_only)
}

pub fn wrap_history_reference_with_policy(
    policy: &ContextAssemblePolicy,
    rendered: String,
) -> Option<String> {
    if rendered.is_empty() {
        None
    } else {
        Some(format!(
            "{}{rendered}{}",
            policy.history_wrap_open, policy.history_wrap_close
        ))
    }
}

pub fn wrap_history_reference(rendered: String) -> Option<String> {
    wrap_history_reference_with_policy(&DEFAULT_CONTEXT_ASSEMBLE_POLICY, rendered)
}

pub fn render_handoff_reference_with_policy(
    policy: &ContextAssemblePolicy,
    all_items: &[HistoryItem],
    current: &HistoryItem,
) -> String {
    let recent: Vec<&HistoryItem> = all_items
        .iter()
        .rev()
        .filter(|c| c.id != current.id)
        .take(policy.history_policy.recent)
        .collect();
    let mut message = wrap_history_reference_with_policy(
        policy,
        render_history_items_with_policy(policy, recent.into_iter().rev(), 0, true),
    )
    .unwrap_or_default();
    if !message.is_empty() {
        message.push_str("\n\n");
    }
    message.push_str(policy.handoff_open_prefix);
    message.push_str(&current.id);
    message.push_str(policy.handoff_preamble);
    message.push_str(&current.detail);
    message.push_str(policy.handoff_close);
    message
}

pub fn render_handoff_reference(
    all_items: &[HistoryItem],
    current: &HistoryItem,
    history_policy: HistoryPolicy,
) -> String {
    let mut policy = DEFAULT_CONTEXT_ASSEMBLE_POLICY;
    policy.history_policy = history_policy;
    render_handoff_reference_with_policy(&policy, all_items, current)
}

/// Pure ordered slot composer with zero-allocation spec traversal.
pub fn compose_ordered_slots(
    specs: &[SlotSpec],
    slots: Vec<SlotContent>,
    active_slot_id: &str,
    mut live: Vec<Message>,
) -> Vec<Message> {
    let mut by_id: BTreeMap<String, SlotContent> = BTreeMap::new();
    for s in slots {
        by_id.entry(s.slot_id.clone()).or_insert(s);
    }
    let mut messages = Vec::new();
    for spec in specs {
        if spec.slot_id == active_slot_id {
            messages.append(&mut live);
        } else if let Some(slot) = by_id.remove(spec.slot_id) {
            let msg = Message {
                role: spec.role,
                content: slot.content,
                images: slot.images,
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
// ContextAssembleChip (3 compact boxed steps):
// ResolveResumeAndPrefix -> MergeAndSanitizeLiveTail -> AppendTailSlots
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
    pub prefix_slots: Vec<SlotContent>,
    pub tail_slots: Vec<SlotContent>,
    pub history_items: Vec<HistoryItem>,
    pub folded_boundary: usize,
    pub active_handoff_id: Option<String>,
    pub is_terminal_or_closed: bool,
    pub archived: bool,
    pub cached_live: Option<CachedLiveContext>,
    pub restored_handoff_tail: Vec<Message>,
    pub unconsumed_journal_live_messages: Vec<Message>,
    pub drop_call_ids: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct PrefixedAssembleState {
    pub input: Box<ContextAssembleInput>,
    pub resume_mode: ResumeMode,
    pub has_handoff: bool,
    pub fresh_prefix: Vec<Message>,
    pub frozen_prefix_len: usize,
}

#[derive(Debug, Clone)]
pub struct SanitizedAssembleState {
    pub tail_slots: Vec<SlotContent>,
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

fn render_history_for_input(
    policy: &ContextAssemblePolicy,
    input: &ContextAssembleInput,
) -> (Option<String>, bool) {
    if let Some(hid) = input.active_handoff_id.as_deref() {
        if let Some(current) = input.history_items.iter().rev().find(|c| c.id == hid) {
            return (
                Some(render_handoff_reference_with_policy(
                    policy,
                    &input.history_items,
                    current,
                )),
                true,
            );
        }
    }
    let rendered = wrap_history_reference_with_policy(
        policy,
        render_history_items_with_policy(policy, &input.history_items, input.folded_boundary, false),
    );
    (rendered, false)
}

fn compose_prefix_messages(
    policy: &ContextAssemblePolicy,
    mut prefix_slots: Vec<SlotContent>,
    history_message: Option<String>,
) -> Vec<Message> {
    if let Some(content) = history_message {
        prefix_slots.push(SlotContent {
            slot_id: policy.history_slot_id.to_string(),
            role: Role::User,
            content,
            images: Vec::new(),
            dedup_tail: 0,
        });
    }
    let mut by_id: BTreeMap<String, SlotContent> = BTreeMap::new();
    for s in prefix_slots {
        by_id.entry(s.slot_id.clone()).or_insert(s);
    }
    let mut messages = Vec::new();
    for spec in policy.slot_specs.iter().filter(|s| s.in_frozen_prefix) {
        if let Some(slot) = by_id.remove(spec.slot_id) {
            let msg = Message {
                role: spec.role,
                content: slot.content,
                images: slot.images,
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

fn resolve_resume_and_prefix(
    policy: &ContextAssemblePolicy,
    mut input: ContextAssembleInput,
) -> Result<Box<PrefixedAssembleState>, String> {
    let (history_message, has_handoff) = render_history_for_input(policy, &input);
    let prefix_slots = std::mem::take(&mut input.prefix_slots);
    let fresh_prefix = compose_prefix_messages(policy, prefix_slots, history_message);
    let frozen_prefix_len = fresh_prefix.len();

    let (identity_matches, completed_since_cached, prefix_matches) = match input.cached_live.as_ref()
    {
        Some(c) => {
            let matches_prefix = c.messages.len() >= frozen_prefix_len
                && c.frozen_prefix_len == frozen_prefix_len
                && c.messages[..frozen_prefix_len] == fresh_prefix[..];
            (
                c.identity_matches && !c.messages.is_empty(),
                c.completed_since_cached,
                matches_prefix,
            )
        }
        None => (false, false, false),
    };
    let resume_mode = select_resume_mode_with_policy(
        policy.resume_rules,
        identity_matches,
        input.is_terminal_or_closed,
        input.archived,
        completed_since_cached,
        prefix_matches,
    );
    Ok(Box::new(PrefixedAssembleState {
        input: Box::new(input),
        resume_mode,
        has_handoff,
        fresh_prefix,
        frozen_prefix_len,
    }))
}

fn merge_and_sanitize_live_tail(
    policy: &ContextAssemblePolicy,
    mut state: Box<PrefixedAssembleState>,
) -> Result<Box<SanitizedAssembleState>, String> {
    let mut messages = match state.resume_mode {
        ResumeMode::Continue => state
            .input
            .cached_live
            .take()
            .map(|c| c.messages)
            .unwrap_or_else(|| std::mem::take(&mut state.fresh_prefix)),
        ResumeMode::Refresh => {
            let mut merged = std::mem::take(&mut state.fresh_prefix);
            if let Some(mut cached) = state.input.cached_live.take() {
                if cached.frozen_prefix_len <= cached.messages.len() {
                    let tail = cached.messages.split_off(cached.frozen_prefix_len);
                    merged.extend(tail);
                }
            }
            merged
        }
        ResumeMode::Rebuild => std::mem::take(&mut state.fresh_prefix),
    };

    let mut live_suffix = std::mem::take(&mut state.input.restored_handoff_tail);
    live_suffix.extend(std::mem::take(
        &mut state.input.unconsumed_journal_live_messages,
    ));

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

    let (syn_main, drop_main) =
        sanitize_tool_call_pairing_with_note(&mut messages, policy.missing_tool_note);
    let (syn_tail, drop_tail) =
        sanitize_tool_call_pairing_with_note(&mut live_suffix, policy.missing_tool_note);
    messages.extend(live_suffix);

    Ok(Box::new(SanitizedAssembleState {
        tail_slots: std::mem::take(&mut state.input.tail_slots),
        resume_mode: state.resume_mode,
        has_handoff: state.has_handoff,
        frozen_prefix_len: state.frozen_prefix_len,
        messages,
        synthesized_tool_pairs: syn_main + syn_tail,
        dropped_tool_orphans: drop_main + drop_tail,
    }))
}

fn append_tail_slots(
    policy: &ContextAssemblePolicy,
    mut state: Box<SanitizedAssembleState>,
) -> Result<AssembledContext, String> {
    let split_at = state.frozen_prefix_len.min(state.messages.len());
    let live_tail = state.messages.split_off(split_at);
    let mut final_messages = state.messages;

    let mut by_id: BTreeMap<String, SlotContent> = BTreeMap::new();
    for s in state.tail_slots {
        by_id.entry(s.slot_id.clone()).or_insert(s);
    }
    let mut live_opt = Some(live_tail);
    for spec in policy.slot_specs.iter().filter(|s| !s.in_frozen_prefix) {
        if spec.slot_id == policy.active_slot_id {
            if let Some(mut live) = live_opt.take() {
                final_messages.append(&mut live);
            }
        } else if let Some(slot) = by_id.remove(spec.slot_id) {
            let msg = Message {
                role: spec.role,
                content: slot.content,
                images: slot.images,
                tool_calls: Vec::new(),
                tool_call_id: None,
            };
            let dedup = spec.dedup_tail.max(slot.dedup_tail);
            if !final_messages
                .iter()
                .rev()
                .take(dedup)
                .any(|old| *old == msg)
            {
                final_messages.push(msg);
            }
        }
    }

    Ok(AssembledContext {
        resume_mode: state.resume_mode,
        has_handoff: state.has_handoff,
        frozen_prefix_len: state.frozen_prefix_len,
        messages: final_messages,
        synthesized_tool_pairs: state.synthesized_tool_pairs,
        dropped_tool_orphans: state.dropped_tool_orphans,
    })
}

/// Compile-time wired 3-step layered context assembly chip with injected cold `ContextAssemblePolicy`.
#[compile_chips(typed)]
pub fn context_assemble_chip(
) -> impl CompositeChip<ContextAssemblePolicy, ContextAssembleInput, AssembledContext> {
    StaticChain::bind_chips(
        "ContextAssemble",
        "context_assemble_input",
        "assembled_context",
        [
            Chip::new(
                "ResolveResumeAndPrefix",
                "context_assemble_input",
                "prefixed_assemble_state",
                Effect::Pure,
                resolve_resume_and_prefix,
            ),
            Chip::new(
                "MergeAndSanitizeLiveTail",
                "prefixed_assemble_state",
                "sanitized_assemble_state",
                Effect::Pure,
                merge_and_sanitize_live_tail,
            ),
            Chip::new(
                "AppendTailSlots",
                "sanitized_assemble_state",
                "assembled_context",
                Effect::Pure,
                append_tail_slots,
            ),
        ],
    )
}
