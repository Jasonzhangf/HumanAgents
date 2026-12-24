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
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "fs.search",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "grep_search",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "find_by_name",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "code.search",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "code.query",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "code.symbols",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "code.calls",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "code.value_flow",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "shell.exec",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "shell.run",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "exec_command",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "shell",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "zterm.exec",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Prefix,
        pattern: "browser.",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    // Standard file read and structured query tools: 12,000 chars
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "fs.read",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "fs.list",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "file.read",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "read_file",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "list_dir",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Prefix,
        pattern: "git.",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Prefix,
        pattern: "task.",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Prefix,
        pattern: "ticket.",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Prefix,
        pattern: "bug.",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Prefix,
        pattern: "swarm.",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Prefix,
        pattern: "memory.",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    // Fallback default for all remaining tools: 12,000 chars
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Any,
        pattern: "*",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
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

/// Declarative normal-run spill persistence policy table.
/// Read tools (`fs.read`, `file.read`, `read_file`) are explicitly skipped to prevent
/// `read -> spill -> read` feedback loops; all other overflowing tool outputs persist
/// to `<playgroundDir>/.ha-tmp/spills/` with a recoverable file pointer.
// @table:decisions object=ToolOutputSpillPolicy module=tool_output_inline_limit
pub const TOOL_OUTPUT_SPILL_POLICY_TABLE: &[ToolOutputSpillPolicyRule] = &[
    ToolOutputSpillPolicyRule {
        requires_spill: Some(false),
        match_kind: ToolOutputLimitMatch::Any,
        pattern: "*",
        disposition: ToolSpillDisposition::NoSpillNeeded,
    },
    ToolOutputSpillPolicyRule {
        requires_spill: Some(true),
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "fs.read",
        disposition: ToolSpillDisposition::SkipReadTool,
    },
    ToolOutputSpillPolicyRule {
        requires_spill: Some(true),
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "file.read",
        disposition: ToolSpillDisposition::SkipReadTool,
    },
    ToolOutputSpillPolicyRule {
        requires_spill: Some(true),
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "read_file",
        disposition: ToolSpillDisposition::SkipReadTool,
    },
    ToolOutputSpillPolicyRule {
        requires_spill: Some(true),
        match_kind: ToolOutputLimitMatch::Any,
        pattern: "*",
        disposition: ToolSpillDisposition::PersistSpillFile,
    },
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
