// @chip:circuit-pure
// @evolution:slow-bedrock
//! Pure Table-Driven Compaction Hygiene Helpers (inspired by DSH `compaction-basic`):
//! 1. Backoff state machine pausing auto-summary after `TooLarge` or repeated failures.
//! 2. Tool-pair-safe omission of oldest span messages when auxiliary summary exceeds budget.
//! 3. Compact `<recent-messages>` plain-text quote appended to rotated checkpoints.
//! Zero I/O, zero hand-written `if`/`else`/`match`/`for`/`while`.

use ha_types::{MessageRole, ModelMessage};
use pipeline_runtime::operators::{cmp, logic, mux};
use std::collections::BTreeMap;

pub const SUMMARY_TOOL_RESULT_THRESHOLD_CHARS: usize = 2_048;
pub const SUMMARY_TOOL_RESULT_HEAD_CHARS: usize = 1_536;
pub const SUMMARY_TOOL_RESULT_TAIL_CHARS: usize = 448;
pub const MAX_SUMMARY_OMISSIONS: usize = 3;
pub const MAX_COMPACTION_PRESSURE_FAILURES: u8 = 3;
pub const RECENT_QUOTE_MAX_CHARS: usize = 12_000;

const OMIT_NOTICE_MARKER: &str = "已省略以适配摘要窗口";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionPressureDisposition {
    AllowSummary,
    PauseAutoSummary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionPressureEvent {
    Succeeded,
    ModelChanged,
    FailedTooLarge,
    FailedOther,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompactionPressureState {
    pub consecutive_failures: u8,
    pub paused_on_too_large: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionPressureBackoffRule {
    pub paused_on_too_large: Option<bool>,
    pub reached_failure_limit: Option<bool>,
    pub disposition: CompactionPressureDisposition,
}

// @table:decisions object=CompactionPressureBackoff module=compaction_hygiene_op
pub const COMPACTION_PRESSURE_BACKOFF_TABLE: &[CompactionPressureBackoffRule] = &[
    CompactionPressureBackoffRule {
        paused_on_too_large: Some(true),
        reached_failure_limit: None,
        disposition: CompactionPressureDisposition::PauseAutoSummary,
    },
    CompactionPressureBackoffRule {
        paused_on_too_large: Some(false),
        reached_failure_limit: Some(true),
        disposition: CompactionPressureDisposition::PauseAutoSummary,
    },
    CompactionPressureBackoffRule {
        paused_on_too_large: Some(false),
        reached_failure_limit: Some(false),
        disposition: CompactionPressureDisposition::AllowSummary,
    },
];

pub fn evaluate_compaction_pressure_backoff(
    state: &CompactionPressureState,
) -> CompactionPressureDisposition {
    let reached = cmp::ge(state.consecutive_failures, MAX_COMPACTION_PRESSURE_FAILURES);
    appsdk_table_engine::decide(
        &COMPACTION_PRESSURE_BACKOFF_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |r| {
            logic::and(
                r.paused_on_too_large.is_none_or(|v| cmp::eq(v, state.paused_on_too_large)),
                r.reached_failure_limit.is_none_or(|v| cmp::eq(v, reached)),
            )
        },
        |r| Ok(*r),
    )
    .ok()
    .and_then(|v| v.into_iter().next())
    .map(|r| r.disposition)
    .expect("COMPACTION_PRESSURE_BACKOFF_TABLE is total")
}

pub fn update_compaction_pressure_state(
    state: CompactionPressureState,
    event: CompactionPressureEvent,
) -> CompactionPressureState {
    let is_reset = logic::or(
        cmp::eq(event, CompactionPressureEvent::Succeeded),
        cmp::eq(event, CompactionPressureEvent::ModelChanged),
    );
    let is_too_large = cmp::eq(event, CompactionPressureEvent::FailedTooLarge);
    mux::mux2(
        is_reset,
        CompactionPressureState::default(),
        mux::mux2(
            is_too_large,
            CompactionPressureState {
                consecutive_failures: state.consecutive_failures.saturating_add(1),
                paused_on_too_large: true,
            },
            CompactionPressureState {
                consecutive_failures: state.consecutive_failures.saturating_add(1),
                paused_on_too_large: state.paused_on_too_large,
            },
        ),
    )
}

fn is_omission_notice(msg: &ModelMessage) -> bool {
    logic::and(
        cmp::eq(msg.role, MessageRole::User),
        msg.content.contains(OMIT_NOTICE_MARKER),
    )
}

/// Drops roughly the oldest half of `messages[frozen_len..*summary_end]` without ever
/// splitting an `Assistant(tool_calls)` message from its trailing `Tool` results.
/// Inserts or replaces a single User omission notice at `frozen_len`.
/// Returns the number of newly omitted messages.
pub fn omit_oldest_tool_pair_safe_messages(
    messages: &mut Vec<ModelMessage>,
    frozen_len: usize,
    summary_end: &mut usize,
) -> usize {
    let bounded_end = (*summary_end).min(messages.len());
    let has_notice = messages.get(frozen_len).is_some_and(is_omission_notice);
    let start = frozen_len.saturating_add(usize::from(has_notice));
    let can_omit = logic::and(cmp::lt(start, bounded_end), cmp::gt(bounded_end.saturating_sub(start), 1));

    mux::mux2_lazy(
        logic::not(can_omit),
        (),
        |_| 0,
        |_| {
            let span_len = bounded_end.saturating_sub(start);
            let min_drop = (span_len / 2).max(1);
            let initial_cut = start.saturating_add(min_drop).min(bounded_end);
            // Advance past any trailing Tool messages so we never orphan a tool response.
            let safe_cut = (initial_cut..bounded_end)
                .find(|&idx| cmp::ne(messages[idx].role, MessageRole::Tool))
                .unwrap_or(bounded_end);
            let drop_count = safe_cut.saturating_sub(start);
            let effective_drop = mux::mux2(cmp::gt(drop_count, 0), drop_count, 0);

            mux::mux2_lazy(
                cmp::eq(effective_drop, 0),
                (),
                |_| 0,
                |_| {
                    let notice_text = format!(
                        "[更早的 {effective_drop} 条历史消息{OMIT_NOTICE_MARKER}]"
                    );
                    let notice_msg = ModelMessage {
                        role: MessageRole::User,
                        content: notice_text,
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    };
                    messages.drain(start..safe_cut);
                    mux::mux2_lazy(
                        has_notice,
                        (&mut *messages, &mut *summary_end, notice_msg),
                        |(msgs, end, nm)| {
                            msgs[frozen_len] = nm;
                            *end = bounded_end.saturating_sub(effective_drop);
                        },
                        |(msgs, end, nm)| {
                            msgs.insert(frozen_len, nm);
                            *end = bounded_end.saturating_sub(effective_drop).saturating_add(1);
                        },
                    );
                    effective_drop
                },
            )
        },
    )
}

fn cut_middle_chars(text: &str, threshold: usize, head_chars: usize, tail_chars: usize) -> String {
    let total = text.chars().count();
    mux::mux2_lazy(
        cmp::le(total, threshold),
        (),
        |_| text.to_string(),
        |_| {
            let head: String = text.chars().take(head_chars).collect();
            let tail: String = text
                .chars()
                .skip(total.saturating_sub(tail_chars))
                .collect();
            let omitted = total.saturating_sub(head_chars.saturating_add(tail_chars));
            format!("{head}\n[... {omitted} characters omitted ...]\n{tail}")
        },
    )
}

fn is_failed_tool_result(msg: &ModelMessage) -> bool {
    msg.content.contains("ok=false]")
}

fn build_tool_result_map(span_messages: &[ModelMessage]) -> BTreeMap<&str, &ModelMessage> {
    span_messages
        .iter()
        .filter(|m| cmp::eq(m.role, MessageRole::Tool))
        .filter_map(|m| m.tool_call_id.as_deref().map(|id| (id, m)))
        .collect()
}

fn render_single_step_block(
    msg: &ModelMessage,
    results: &BTreeMap<&str, &ModelMessage>,
) -> Option<String> {
    let is_user = cmp::eq(msg.role, MessageRole::User);
    let is_assistant = cmp::eq(msg.role, MessageRole::Assistant);
    mux::mux2_lazy(
        is_user,
        (),
        |_| {
            let trimmed = msg.content.trim();
            logic::not(trimmed.is_empty()).then(|| format!("[User] {trimmed}"))
        },
        |_| {
            is_assistant.then(|| {
                let mut lines: Vec<String> = Vec::new();
                let trimmed = msg.content.trim();
                let push_assistant = logic::not(trimmed.is_empty());
                push_assistant.then(|| lines.push(format!("[Assistant] {trimmed}")));
                let call_lines: Vec<String> = msg
                    .tool_calls
                    .iter()
                    .flat_map(|tc| {
                        let res_opt = results.get(tc.call_id.as_str()).copied();
                        let failed = res_opt.is_some_and(is_failed_tool_result);
                        mux::mux2_lazy(
                            failed,
                            (),
                            |_| Vec::new(),
                            |_| {
                                let args_json =
                                    serde_json::to_string(&tc.arguments).unwrap_or_else(|_| "{}".to_string());
                                let cut_args = cut_middle_chars(
                                    &args_json,
                                    SUMMARY_TOOL_RESULT_THRESHOLD_CHARS,
                                    SUMMARY_TOOL_RESULT_HEAD_CHARS,
                                    SUMMARY_TOOL_RESULT_TAIL_CHARS,
                                );
                                let call_line = format!("[Tool call] {}({})", tc.name, cut_args);
                                let res_lines: Vec<String> = res_opt
                                    .map(|r| {
                                        let body = cut_middle_chars(
                                            r.content.trim(),
                                            SUMMARY_TOOL_RESULT_THRESHOLD_CHARS,
                                            SUMMARY_TOOL_RESULT_HEAD_CHARS,
                                            SUMMARY_TOOL_RESULT_TAIL_CHARS,
                                        );
                                        vec![format!("[Tool result] {body}")]
                                    })
                                    .unwrap_or_default();
                                std::iter::once(call_line).chain(res_lines).collect()
                            },
                        )
                    })
                    .collect();
                lines.extend(call_lines);
                lines.join("\n")
            })
            .filter(|s| logic::not(s.is_empty()))
        },
    )
}

/// Renders the newest whole dialogue/tool steps from `span_messages` as a compact
/// `<recent-messages>` block, skipping system messages and failed tool calls.
pub fn render_recent_messages_quote_pure(
    span_messages: &[ModelMessage],
    max_chars: usize,
) -> Option<String> {
    let results = build_tool_result_map(span_messages);
    let blocks: Vec<String> = span_messages
        .iter()
        .filter_map(|msg| render_single_step_block(msg, &results))
        .collect();

    let (kept_rev, _used) = blocks.iter().rev().fold(
        (Vec::<&str>::new(), 0usize),
        |(mut acc, used), block| {
            let cost = block.chars().count().saturating_add(2);
            let fits = cmp::le(used.saturating_add(cost), max_chars);
            mux::mux2_lazy(
                fits,
                (&mut acc, used),
                |(a, u)| {
                    a.push(block.as_str());
                    (a.clone(), u.saturating_add(cost))
                },
                |(a, u)| (a.clone(), u),
            )
        },
    );

    logic::not(kept_rev.is_empty()).then(|| {
        let body = kept_rev.into_iter().rev().collect::<Vec<_>>().join("\n\n");
        format!("<recent-messages>\n{body}\n</recent-messages>")
    })
}

/// Composes checkpoint text with a `<recent-messages>` quote when it fits under `budget_trigger`.
/// Falls back to half-size quote once, then plain summary text.
pub fn compose_checkpoint_result_with_recent_quote<F>(
    summary_text: &str,
    span_messages: &[ModelMessage],
    max_quote_chars: usize,
    budget_trigger: usize,
    estimate_tokens: F,
) -> String
where
    F: Fn(&str) -> usize,
{
    let try_compose = |cap: usize| -> Option<String> {
        let quote = render_recent_messages_quote_pure(span_messages, cap)?;
        let candidate = format!("{}\n\n{quote}", summary_text.trim());
        cmp::lt(estimate_tokens(&candidate), budget_trigger).then_some(candidate)
    };
    try_compose(max_quote_chars)
        .or_else(|| try_compose(max_quote_chars / 2))
        .unwrap_or_else(|| summary_text.to_string())
}
