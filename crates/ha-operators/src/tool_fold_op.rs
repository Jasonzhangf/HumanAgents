// @chip:circuit-pure
//! Pure table-driven amortized tool output folding policy and text formatting operators.
//! Zero I/O and zero hand-written discrete control flow.

use pipeline_runtime::operators::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};
use pipeline_runtime::operators::lut::{range_bucket_lut, RangeBucketRow};
use pipeline_runtime::operators::mux;

pub const KEEP_RECENT_TOOL_MESSAGES: usize = 4;
pub const FOLD_SINGLE_TOOL_MIN_CHARS: usize = 1_500;
pub const FOLD_BATCH_TRIGGER_CHARS: usize = 28_000;
pub const FOLD_PREVIEW_MAX_CHARS: usize = 240;
pub const FOLDED_TOOL_PREFIX: &str = "[folded tool output ";
pub const SPILL_PATH_MARKER: &str = ".ha-tmp/spills/";

/// Input facts for deciding whether a single old tool message is eligible for folding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolFoldEligibilityFacts {
    pub has_images: bool,
    pub already_folded: bool,
    pub char_len: usize,
}

// @table:decisions id=tool_fold_op.eligibility object=ToolOutputFold hit=unique
pub const TOOL_FOLD_ELIGIBILITY_TABLE: &[FlagRow<bool, 3>] = &[
    // [has_images, already_folded, exceeds_min_chars] -> eligible
    FlagRow {
        when: [IS, ANY, ANY],
        out: false,
    },
    FlagRow {
        when: [NOT, IS, ANY],
        out: false,
    },
    FlagRow {
        when: [NOT, NOT, NOT],
        out: false,
    },
    FlagRow {
        when: [NOT, NOT, IS],
        out: true,
    },
];

const TOOL_FOLD_ELIGIBILITY_POLICY: FlagRowPolicy<'_, bool, 3> = FlagRowPolicy {
    rules: TOOL_FOLD_ELIGIBILITY_TABLE,
};

// @table:decisions id=tool_fold_op.batch_trigger object=ToolOutputFold hit=unique
pub const TOOL_FOLD_BATCH_GATE_TABLE: &[RangeBucketRow<usize, bool>] = &[
    RangeBucketRow {
        min_incl: None,
        max_excl: Some(FOLD_BATCH_TRIGGER_CHARS),
        out: false,
    },
    RangeBucketRow {
        min_incl: Some(FOLD_BATCH_TRIGGER_CHARS),
        max_excl: None,
        out: true,
    },
];

// @table:decisions id=tool_fold_op.preview_len object=ToolOutputFold hit=unique
pub const TOOL_FOLD_PREVIEW_LEN_TABLE: &[RangeBucketRow<usize, usize>] = &[RangeBucketRow {
    min_incl: None,
    max_excl: None,
    out: FOLD_PREVIEW_MAX_CHARS,
}];

/// Configurable runtime thresholds for amortized tool output folding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolFoldLimits {
    pub keep_recent: usize,
    pub single_min_chars: usize,
    pub batch_trigger_chars: usize,
    pub preview_max_chars: usize,
}

impl Default for ToolFoldLimits {
    fn default() -> Self {
        Self {
            keep_recent: KEEP_RECENT_TOOL_MESSAGES,
            single_min_chars: FOLD_SINGLE_TOOL_MIN_CHARS,
            batch_trigger_chars: FOLD_BATCH_TRIGGER_CHARS,
            preview_max_chars: FOLD_PREVIEW_MAX_CHARS,
        }
    }
}

/// Evaluates whether a single tool output message qualifies for folding via `TOOL_FOLD_ELIGIBILITY_TABLE`
/// using an explicit minimum character threshold.
pub fn is_tool_message_fold_eligible_with_min(
    facts: ToolFoldEligibilityFacts,
    single_min_chars: usize,
) -> bool {
    let exceeds_min_chars = facts.char_len > single_min_chars;
    TOOL_FOLD_ELIGIBILITY_POLICY
        .decide([facts.has_images, facts.already_folded, exceeds_min_chars])
        .unwrap_or(false)
}

/// Evaluates whether a single tool output message qualifies for folding via `TOOL_FOLD_ELIGIBILITY_TABLE`.
pub fn is_tool_message_fold_eligible(facts: ToolFoldEligibilityFacts) -> bool {
    is_tool_message_fold_eligible_with_min(facts, FOLD_SINGLE_TOOL_MIN_CHARS)
}

/// Evaluates whether total foldable chars meet the amortized batch trigger via `TOOL_FOLD_BATCH_GATE_TABLE`.
pub fn should_trigger_tool_fold_batch(foldable_total_chars: usize) -> bool {
    range_bucket_lut(TOOL_FOLD_BATCH_GATE_TABLE, foldable_total_chars).unwrap_or(false)
}

/// Selects the preview character cap from `TOOL_FOLD_PREVIEW_LEN_TABLE`.
pub fn select_fold_preview_max_chars(content_chars: usize) -> usize {
    range_bucket_lut(TOOL_FOLD_PREVIEW_LEN_TABLE, content_chars).unwrap_or(FOLD_PREVIEW_MAX_CHARS)
}

/// Computes the cutoff prefix of eligible `(message_index, char_len)` pairs using explicit
/// runtime limits, returning empty when the recent-tool window or batch high-water mark is not reached.
pub fn select_foldable_batch_with_limits(
    tool_indices: &[usize],
    limits: ToolFoldLimits,
    describe: impl Fn(usize) -> ToolFoldEligibilityFacts,
) -> Vec<(usize, usize)> {
    let has_overflow = tool_indices.len() > limits.keep_recent;
    mux::mux2_lazy(
        has_overflow,
        tool_indices,
        |indices| {
            let cutoff = indices.len().saturating_sub(limits.keep_recent);
            let candidates: Vec<(usize, usize)> = indices[..cutoff]
                .iter()
                .copied()
                .filter_map(|idx| {
                    let facts = describe(idx);
                    is_tool_message_fold_eligible_with_min(facts, limits.single_min_chars)
                        .then_some((idx, facts.char_len))
                })
                .collect();
            let total_chars: usize = candidates.iter().map(|&(_, len)| len).sum();
            mux::mux2_owned(
                total_chars >= limits.batch_trigger_chars,
                candidates,
                Vec::new(),
            )
        },
        |_| Vec::new(),
    )
}

/// Computes the cutoff prefix of eligible `(message_index, char_len)` pairs, returning empty
/// when the recent-tool window or batch high-water mark is not reached.
pub fn select_foldable_batch(
    tool_indices: &[usize],
    describe: impl Fn(usize) -> ToolFoldEligibilityFacts,
) -> Vec<(usize, usize)> {
    select_foldable_batch_with_limits(tool_indices, ToolFoldLimits::default(), describe)
}

/// Extracts an existing `.ha-tmp/spills/...` path embedded in tool output, if present.
pub fn extract_existing_spill_path(content: &str) -> Option<String> {
    let idx = content.find(SPILL_PATH_MARKER)?;
    let prefix_start = content[..idx]
        .rfind(|c: char| c.is_whitespace() || matches!(c, '(' | '[' | '"' | '\'' | '=' | '`'))
        .map_or(0, |pos| pos + 1);
    let tail_end = content[idx..]
        .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | ',' | ';' | '`'))
        .map_or(content.len(), |off| idx + off);
    let candidate = content[prefix_start..tail_end].trim();
    (!candidate.is_empty()).then(|| candidate.to_string())
}

/// Collapses whitespace into single spaces and caps preview output to `max_chars` characters.
pub fn compact_tool_preview(content: &str, max_chars: usize) -> String {
    let (out, _, _) = content.chars().fold(
        (String::with_capacity(max_chars.min(content.len())), true, 0usize),
        |(mut acc, prev_ws, count), ch| {
            let at_limit = count >= max_chars;
            let is_ws = ch.is_whitespace();
            let emit_ws = !at_limit && is_ws && !prev_ws;
            let emit_ch = !at_limit && !is_ws;
            emit_ws.then_some(()).into_iter().for_each(|_| {
                acc.push(' ');
            });
            emit_ch.then_some(()).into_iter().for_each(|_| {
                acc.push(ch);
            });
            let next_count = count.saturating_add(usize::from(emit_ws || emit_ch));
            let next_prev_ws = mux::mux2(at_limit, prev_ws, is_ws);
            (acc, next_prev_ws, next_count)
        },
    );
    out.trim().to_string()
}

/// Sanitizes an identifier into a filesystem-safe spill filename segment.
pub fn safe_spill_segment(raw: &str, fallback_idx: usize) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    mux::mux2_lazy(
        cleaned.is_empty(),
        cleaned,
        |_| format!("idx-{fallback_idx}"),
        |s| s,
    )
}

/// Formats the folded tool output pointer replacement string with an explicit preview cap.
pub fn format_folded_tool_message_with_preview_cap(
    tool_name: &str,
    call_id: &str,
    original_chars: usize,
    spill_path: &str,
    original_content: &str,
    preview_cap: usize,
) -> String {
    let preview = compact_tool_preview(original_content, preview_cap);
    format!(
        "{FOLDED_TOOL_PREFIX}tool={tool_name} call_id={call_id} original_chars={original_chars} full_output={spill_path}]\n{preview}\n... (folded older tool output to save context; use fs.read on full_output if exact details are needed)"
    )
}

/// Formats the folded tool output pointer replacement string.
pub fn format_folded_tool_message(
    tool_name: &str,
    call_id: &str,
    original_chars: usize,
    spill_path: &str,
    original_content: &str,
) -> String {
    let preview_cap = select_fold_preview_max_chars(original_chars);
    format_folded_tool_message_with_preview_cap(
        tool_name,
        call_id,
        original_chars,
        spill_path,
        original_content,
        preview_cap,
    )
}
