pub const HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT: usize = 8_000;
pub const DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT: usize = 12_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolOutputLimitMatch {
    Exact,
    Prefix,
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolOutputInlineLimitRule {
    pub match_kind: ToolOutputLimitMatch,
    pub pattern: &'static str,
    pub max_inline_chars: usize,
}

/// Declarative per-tool inline output character limit table (CTX-4).
///
/// Evaluated in order via `appsdk_table_engine::decide` (`appsdk_table_engine`):
/// - High-noise search, shell, terminal, web, and browser tools cap at 8,000 chars.
/// - Standard file read and structured query tools cap at 12,000 chars.
/// - All remaining tools fall back to the 12,000 char default.
/// Overflowing outputs are spilled to disk with file pointer and line-range summary.
// @table:decisions object=ToolOutputInlineLimit module=tool_ops
pub const TOOL_OUTPUT_INLINE_LIMIT_TABLE: &[ToolOutputInlineLimitRule] = &[
    // High-noise search / shell / terminal / web / browser tools: 8,000 chars
    limit(ToolOutputLimitMatch::Exact, "fs.search", HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Exact, "grep_search", HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Exact, "find_by_name", HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Exact, "code.search", HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Exact, "code.query", HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Exact, "code.symbols", HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Exact, "code.calls", HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Exact, "code.value_flow", HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Exact, "shell.exec", HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Exact, "shell.run", HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Exact, "exec_command", HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Exact, "shell", HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Exact, "zterm.exec", HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Prefix, "browser.", HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    // Standard file read and structured query tools: 12,000 chars
    limit(ToolOutputLimitMatch::Exact, "fs.read", DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Exact, "fs.list", DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Exact, "file.read", DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Exact, "read_file", DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Exact, "list_dir", DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Prefix, "git.", DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Prefix, "task.", DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Prefix, "ticket.", DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Prefix, "bug.", DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Prefix, "swarm.", DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    limit(ToolOutputLimitMatch::Prefix, "memory.", DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
    // Fallback default for all remaining tools: 12,000 chars
    limit(ToolOutputLimitMatch::Any, "*", DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT),
];

    /// Returns the tiered inline model-context character limit for a tool's output.
pub fn tool_output_inline_char_limit(tool_name: &str) -> usize {
    let normalized = tool_name.trim();
    appsdk_table_engine::decide(&(TOOL_OUTPUT_INLINE_LIMIT_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let rule = *__r; {
        match rule.match_kind {
            ToolOutputLimitMatch::Exact => normalized == rule.pattern,
            ToolOutputLimitMatch::Prefix => normalized.starts_with(rule.pattern),
            ToolOutputLimitMatch::Any => true,
        }
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .map(|rule| rule.max_inline_chars)
    .expect("TOOL_OUTPUT_INLINE_LIMIT_TABLE has terminal Any rule")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolSpillDisposition {
    NoSpillNeeded,
    SkipReadTool,
    PersistSpillFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolOutputSpillPolicyRule {
    pub requires_spill: Option<bool>,
    pub match_kind: ToolOutputLimitMatch,
    pub pattern: &'static str,
    pub disposition: ToolSpillDisposition,
}

const fn limit(
    match_kind: ToolOutputLimitMatch,
    pattern: &'static str,
    max_inline_chars: usize,
) -> ToolOutputInlineLimitRule {
    ToolOutputInlineLimitRule { match_kind, pattern, max_inline_chars }
}

const fn spill(
    requires_spill: Option<bool>,
    match_kind: ToolOutputLimitMatch,
    pattern: &'static str,
    disposition: ToolSpillDisposition,
) -> ToolOutputSpillPolicyRule {
    ToolOutputSpillPolicyRule { requires_spill, match_kind, pattern, disposition }
}

/// Declarative normal-run spill persistence policy table.
/// Read tools (`fs.read`, `file.read`, `read_file`) are explicitly skipped to prevent
/// `read -> spill -> read` feedback loops; all other overflowing tool outputs persist
/// to `<playgroundDir>/.ha-tmp/spills/` with a recoverable file pointer.
// @table:decisions object=ToolOutputSpillPolicy module=tool_output_inline_limit
pub const TOOL_OUTPUT_SPILL_POLICY_TABLE: &[ToolOutputSpillPolicyRule] = &[
    spill(Some(false), ToolOutputLimitMatch::Any, "*", ToolSpillDisposition::NoSpillNeeded),
    spill(Some(true), ToolOutputLimitMatch::Exact, "fs.read", ToolSpillDisposition::SkipReadTool),
    spill(Some(true), ToolOutputLimitMatch::Exact, "file.read", ToolSpillDisposition::SkipReadTool),
    spill(Some(true), ToolOutputLimitMatch::Exact, "read_file", ToolSpillDisposition::SkipReadTool),
    spill(Some(true), ToolOutputLimitMatch::Exact, "checkpoint.read", ToolSpillDisposition::SkipReadTool),
    spill(Some(true), ToolOutputLimitMatch::Exact, "checkpoint.search", ToolSpillDisposition::SkipReadTool),
    spill(Some(true), ToolOutputLimitMatch::Exact, "checkpoint.tree", ToolSpillDisposition::SkipReadTool),
    spill(Some(true), ToolOutputLimitMatch::Exact, "swarm.read", ToolSpillDisposition::SkipReadTool),
    spill(Some(true), ToolOutputLimitMatch::Exact, "task.inspect", ToolSpillDisposition::SkipReadTool),
    spill(Some(true), ToolOutputLimitMatch::Exact, "swarm.board", ToolSpillDisposition::SkipReadTool),
    spill(Some(true), ToolOutputLimitMatch::Exact, "board.messages", ToolSpillDisposition::SkipReadTool),
    spill(Some(true), ToolOutputLimitMatch::Any, "*", ToolSpillDisposition::PersistSpillFile),
];

/// Evaluates whether an overflowing tool output should be persisted as a recoverable spill file.
pub fn evaluate_tool_output_spill_policy(
    tool_name: &str,
    needs_spill: bool,
) -> ToolSpillDisposition {
    let normalized = tool_name.trim();
    appsdk_table_engine::decide(
        &TOOL_OUTPUT_SPILL_POLICY_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| {
            let rule = *__r;
            let spill_match = rule.requires_spill.is_none_or(|v| v == needs_spill);
            let name_match = match rule.match_kind {
                ToolOutputLimitMatch::Exact => normalized == rule.pattern,
                ToolOutputLimitMatch::Prefix => normalized.starts_with(rule.pattern),
                ToolOutputLimitMatch::Any => true,
            };
            spill_match && name_match
        },
        |__r| Ok(*__r),
    )
    .ok()
    .and_then(|v| v.into_iter().next())
    .map(|rule| rule.disposition)
    .expect("TOOL_OUTPUT_SPILL_POLICY_TABLE has terminal Any rule")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_read_tools_skip_spill_file_creation() {
        for tool in [
            "checkpoint.read",
            "checkpoint.search",
            "checkpoint.tree",
            "swarm.read",
            "task.inspect",
            "swarm.board",
            "board.messages",
        ] {
            assert_eq!(
                evaluate_tool_output_spill_policy(tool, true),
                ToolSpillDisposition::SkipReadTool,
                "{tool} must not spill into .ha-tmp/spills/"
            );
            assert_eq!(
                evaluate_tool_output_spill_policy(tool, false),
                ToolSpillDisposition::NoSpillNeeded
            );
        }
        assert_eq!(
            evaluate_tool_output_spill_policy("exec_command", true),
            ToolSpillDisposition::PersistSpillFile
        );
    }
}
