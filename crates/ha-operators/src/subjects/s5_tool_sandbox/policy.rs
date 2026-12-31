// 1. Declarative Tool Surface, Code-Intel CLI & Shell Refusal Precedence Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeIntelToolKind {
    Search,
    Symbols,
    Calls,
    ValueFlow,
    Query,
    Files,
    Slice,
    Git,
    Struct,
    Batch,
    DiffImpact,
    LocateRead,
    Trace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolSurfaceKind {
    ReadFile,
    WriteFile,
    EditFile,
    ExecShell,
    CodeIntel(CodeIntelToolKind),
}

// @table:decisions object=ToolSurfaceRoute module=s5_tool_sandbox
pub const TOOL_SURFACE_ROUTE_TABLE: &[(&'static str, ToolSurfaceKind)] = &[
    ("read_file", ToolSurfaceKind::ReadFile),
    ("read_image", ToolSurfaceKind::ReadFile),
    ("file.read", ToolSurfaceKind::ReadFile),
    ("write_file", ToolSurfaceKind::WriteFile),
    ("file.write", ToolSurfaceKind::WriteFile),
    ("edit_file", ToolSurfaceKind::EditFile),
    ("file.edit", ToolSurfaceKind::EditFile),
    ("exec_command", ToolSurfaceKind::ExecShell),
    ("shell", ToolSurfaceKind::ExecShell),
    ("code.search", ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Search)),
    ("code.symbols", ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Symbols)),
    ("code.calls", ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Calls)),
    ("code.value_flow", ToolSurfaceKind::CodeIntel(CodeIntelToolKind::ValueFlow)),
    ("code.query", ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Query)),
    ("code.files", ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Files)),
    ("code.slice", ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Slice)),
    ("code.git", ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Git)),
    ("code.struct", ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Struct)),
    ("code.batch", ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Batch)),
    ("code.diff-impact", ToolSurfaceKind::CodeIntel(CodeIntelToolKind::DiffImpact)),
    ("code.locate-read", ToolSurfaceKind::CodeIntel(CodeIntelToolKind::LocateRead)),
    ("code.trace", ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Trace)),
    ("fs.op", ToolSurfaceKind::ReadFile),
    ("code.op", ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Query)),
    ("fs.read_batch", ToolSurfaceKind::ReadFile),
    ("fs.multi_edit", ToolSurfaceKind::EditFile),
    ("fs.regex_replace", ToolSurfaceKind::EditFile),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ConditionalBoolFlag {
    pub(crate) flag: &'static str,
    pub(crate) key: &'static str,
    pub(crate) default_when_absent: bool,
    pub(crate) suppress_if_any_present: &'static [&'static str],
}

/// Output-mode protocol each CLI subcommand accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutputModePolicy {
    /// Default to `--compact`; emit `--full` when `full=true` or `compact=false`;
    /// reject when both `compact=true` and `full=true` are supplied.
    CompactDefaultMutuallyExclusiveWithFull,
    /// Accepts `--compact` only; `--full` is not part of this subcommand's CLI contract.
    CompactOnly,
    /// Subcommand has no output-mode flag at all.
    Native,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RepeatableStrFlag {
    Range,
    ScopeList,
}

pub(crate) struct CodeIntelCliSpec {
    pub(crate) kind: CodeIntelToolKind,
    pub(crate) subcmd: &'static str,
    pub(crate) primary_flag: Option<(&'static str, &'static [&'static str])>,
    pub(crate) str_flags: &'static [(&'static str, &'static str)],
    pub(crate) direction_enum: &'static [&'static str],
    pub(crate) bool_flags: &'static [(&'static str, &'static str)],
    pub(crate) num_flags: &'static [(&'static str, &'static str)],
    pub(crate) gated_num_flags: &'static [(&'static str, &'static str, &'static [&'static str])],
    pub(crate) default_bool_flags: &'static [ConditionalBoolFlag],
    pub(crate) repeatable_str_flags: &'static [(RepeatableStrFlag, &'static str, &'static str)],
    pub(crate) output_mode: OutputModePolicy,
}

const fn ci_spec(
    kind: CodeIntelToolKind,
    subcmd: &'static str,
    primary_flag: Option<(&'static str, &'static [&'static str])>,
    str_flags: &'static [(&'static str, &'static str)],
    direction_enum: &'static [&'static str],
    bool_flags: &'static [(&'static str, &'static str)],
    num_flags: &'static [(&'static str, &'static str)],
    gated_num_flags: &'static [(&'static str, &'static str, &'static [&'static str])],
    default_bool_flags: &'static [ConditionalBoolFlag],
    repeatable_str_flags: &'static [(RepeatableStrFlag, &'static str, &'static str)],
    output_mode: OutputModePolicy,
) -> CodeIntelCliSpec {
    CodeIntelCliSpec {
        kind,
        subcmd,
        primary_flag,
        str_flags,
        direction_enum,
        bool_flags,
        num_flags,
        gated_num_flags,
        default_bool_flags,
        repeatable_str_flags,
        output_mode,
    }
}

pub(crate) const GIT_READ_COMMANDS: &[&str] = &["status", "diff", "log", "show", "blame"];

/// Batch child commands accepted in `batch.requests[].cmd` (native CLI hyphenated names).
pub(crate) const BATCH_CHILD_CMDS: &[&str] = &[
    "search",
    "symbols",
    "calls",
    "value-flow",
    "query",
    "files",
    "slice",
    "git",
    "struct",
    "diff-impact",
    "locate-read",
];

/// Nested batch request argument keys that would override repository/database/driver boundaries.
pub(crate) const BATCH_FORBIDDEN_ARG_KEYS: &[&str] = &[
    "repo", "database", "db", "dbpath", "db_path", "db-path", "driver",
    "externaldriver", "external_driver", "external-driver", "ext-diff", "extdiff",
    "textconv", "stdin",
];

/// Subcommands that accept the top-level `--with-trace` flag (compact-default family only).
pub(crate) const WITH_TRACE_OUTPUT_MODES: &[OutputModePolicy] = &[
    OutputModePolicy::CompactDefaultMutuallyExclusiveWithFull,
];

/// Path-bearing argument keys per code-intel subcommand (normalized: no leading dashes, lowercased).
pub(crate) const CODE_INTEL_PATH_KEY_TABLE: &[(&str, &str)] = &[
    ("search", "scope"),
    ("symbols", "scope"),
    ("calls", "scope"),
    ("value-flow", "scope"),
    ("query", "scope"),
    ("files", "scope"),
    ("diff-impact", "scope"),
    ("locate-read", "scope"),
    ("value-flow", "anchorfile"),
    ("value-flow", "anchor-file"),
    ("struct", "file"),
    ("git", "path"),
    ("slice", "range"),
    ("slice", "ranges"),
];

/// Argument keys whose string values must never begin with `--` (option injection guard).
pub(crate) const CODE_INTEL_OPTION_GUARD_KEYS: &[&str] = &[
    "rev", "subcmd", "path", "scope", "file", "anchorfile", "range",
];

// @table:protocols id=s5_tool_sandbox.code_intel_cli_spec object=CodeIntelCliSpec module=s5_tool_sandbox direction=outbound protocol=code-intel-cli-spec
pub(crate) const CODE_INTEL_CLI_SPEC_TABLE: &[CodeIntelCliSpec] = &[
    ci_spec(
        CodeIntelToolKind::Search,
        "search",
        Some(("--pattern", &["pattern", "query"])),
        &[("--scope", "scope"), ("--language", "language")],
        &[],
        &[("--regex", "regex"), ("--word", "word"), ("--files-only", "filesOnly"), ("--count", "count"), ("--multiline", "multiline")],
        &[("--context-lines", "contextLines")],
        &[("--max-results", "maxResults", &["regex", "filesOnly", "count", "multiline"])],
        &[],
        &[],
        OutputModePolicy::CompactDefaultMutuallyExclusiveWithFull,
    ),
    ci_spec(
        CodeIntelToolKind::Symbols,
        "symbols",
        None,
        &[
            ("--scope", "scope"),
            ("--language", "language"),
            ("--symbol", "symbol"),
        ],
        &[],
        &[
            ("--list", "list"),
            ("--declarations-only", "declarationsOnly"),
        ],
        &[("--context-lines", "contextLines")],
        &[("--max-results", "maxResults", &["list"])],
        &[ConditionalBoolFlag {
            flag: "--include-body",
            key: "includeBody",
            default_when_absent: true,
            suppress_if_any_present: &["list", "declarationsOnly"],
        }],
        &[],
        OutputModePolicy::CompactDefaultMutuallyExclusiveWithFull,
    ),
    ci_spec(
        CodeIntelToolKind::Calls,
        "calls",
        Some(("--symbol", &["symbol", "entrySymbol"])),
        &[
            ("--scope", "scope"),
            ("--language", "language"),
            ("--direction", "direction"),
        ],
        &["callers", "callees", "both"],
        &[],
        &[
            ("--max-depth", "maxDepth"),
            ("--max-steps", "maxSteps"),
            ("--context-lines", "contextLines"),
        ],
        &[],
        &[],
        &[],
        OutputModePolicy::CompactDefaultMutuallyExclusiveWithFull,
    ),
    ci_spec(
        CodeIntelToolKind::ValueFlow,
        "value-flow",
        Some(("--symbol", &["symbol", "anchorSymbol"])),
        &[
            ("--scope", "scope"),
            ("--language", "language"),
            ("--direction", "direction"),
            ("--anchor-file", "anchorFile"),
        ],
        &["origin", "sink", "both"],
        &[],
        &[
            ("--anchor-line", "anchorLine"),
            ("--anchor-column", "anchorColumn"),
            ("--max-depth", "maxDepth"),
            ("--max-steps", "maxSteps"),
            ("--context-lines", "contextLines"),
        ],
        &[],
        &[ConditionalBoolFlag {
            flag: "--auto-anchor",
            key: "autoAnchor",
            default_when_absent: true,
            suppress_if_any_present: &["anchorFile", "anchorLine"],
        }],
        &[],
        OutputModePolicy::CompactDefaultMutuallyExclusiveWithFull,
    ),
    ci_spec(
        CodeIntelToolKind::Query,
        "query",
        Some(("--symbol", &["symbol", "query"])),
        &[("--scope", "scope"), ("--language", "language")],
        &[],
        &[],
        &[
            ("--max-depth", "maxDepth"),
            ("--max-steps", "maxSteps"),
            ("--context-lines", "contextLines"),
        ],
        &[],
        &[],
        &[],
        OutputModePolicy::CompactDefaultMutuallyExclusiveWithFull,
    ),
    ci_spec(
        CodeIntelToolKind::Files,
        "files",
        None,
        &[("--glob", "glob"), ("--ext", "ext")],
        &[],
        &[("--tree", "tree"), ("--stat", "stat"), ("--hidden", "hidden")],
        &[("--depth", "depth"), ("--max-results", "maxResults")],
        &[],
        &[],
        &[(RepeatableStrFlag::ScopeList, "--scope", "scope")],
        OutputModePolicy::CompactOnly,
    ),
    ci_spec(
        CodeIntelToolKind::Slice,
        "slice",
        None,
        &[],
        &[],
        &[],
        &[("--max-total-lines", "maxTotalLines")],
        &[],
        &[],
        &[(RepeatableStrFlag::Range, "--range", "ranges")],
        OutputModePolicy::CompactOnly,
    ),
    ci_spec(
        CodeIntelToolKind::Git,
        "git",
        None,
        &[("--rev", "rev"), ("--path", "path")],
        &[],
        &[],
        &[("--max-entries", "maxEntries")],
        &[],
        &[],
        &[],
        OutputModePolicy::CompactOnly,
    ),
    ci_spec(
        CodeIntelToolKind::Struct,
        "struct",
        None,
        &[("--file", "file"), ("--path", "path"), ("--format", "format")],
        &[],
        &[],
        &[],
        &[],
        &[],
        &[],
        OutputModePolicy::Native,
    ),
    ci_spec(
        CodeIntelToolKind::Batch,
        "batch",
        None,
        &[],
        &[],
        &[],
        &[],
        &[],
        &[],
        &[],
        OutputModePolicy::Native,
    ),
    ci_spec(
        CodeIntelToolKind::DiffImpact,
        "diff-impact",
        None,
        &[("--rev", "rev")],
        &[],
        &[],
        &[("--max-depth", "maxDepth")],
        &[],
        &[],
        &[(RepeatableStrFlag::ScopeList, "--scope", "scope")],
        OutputModePolicy::CompactOnly,
    ),
    ci_spec(
        CodeIntelToolKind::LocateRead,
        "locate-read",
        None,
        &[
            ("--pattern", "pattern"),
            ("--symbol", "symbol"),
            ("--language", "language"),
        ],
        &[],
        &[("--regex", "regex"), ("--word", "word")],
        &[
            ("--context-lines", "contextLines"),
            ("--max-results", "maxResults"),
            ("--max-total-lines", "maxTotalLines"),
        ],
        &[],
        &[],
        &[(RepeatableStrFlag::ScopeList, "--scope", "scope")],
        OutputModePolicy::CompactOnly,
    ),
    ci_spec(
        CodeIntelToolKind::Trace,
        "trace",
        None,
        &[("--run-id", "runId")],
        &[],
        &[("--last", "last")],
        &[],
        &[],
        &[],
        &[],
        OutputModePolicy::CompactOnly,
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellGuardDecision {
    RefuseReadonlyMode,
    RefuseHumanCapability,
    RefuseDangerousSafetyGuard,
    RefuseWorkspacePathBoundary,
    AllowReadonlyPlan,
    AllowBashExecution,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellRefusalPrecedenceFacts {
    pub is_readonly_mode: bool,
    pub readonly_plan_admitted: bool,
    pub has_capability_rejection: bool,
    pub has_safety_guard_hit: bool,
    pub has_path_rejection: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellRefusalPrecedenceRule {
    pub is_readonly_mode: Option<bool>,
    pub readonly_plan_admitted: Option<bool>,
    pub has_capability_rejection: Option<bool>,
    pub has_safety_guard_hit: Option<bool>,
    pub has_path_rejection: Option<bool>,
    pub decision: ShellGuardDecision,
}

// @table:decisions object=ShellRefusalPrecedence module=s5_tool_sandbox
// Mutually-exclusive total partition evaluated via appsdk_table_engine::find_rule (Mode::Unique):
// 1. ReadOnly mode without a proven literal argv plan -> RefuseReadonlyMode
// 2. Capability-tagged rejection (`BlockedCapability::BulkDelete`) -> RefuseHumanCapability
//    (MUST precede generic safety guard so `/var` temp bulk-delete keeps its human-only capability!)
// 3. Generic dangerous command safety guard -> RefuseDangerousSafetyGuard
// 4. Non-capability workspace path rejection -> RefuseWorkspacePathBoundary
// 5. Admitted ReadOnly plan -> AllowReadonlyPlan; otherwise -> AllowBashExecution
pub const SHELL_REFUSAL_PRECEDENCE_TABLE: &[ShellRefusalPrecedenceRule] = &[
    ShellRefusalPrecedenceRule {
        is_readonly_mode: Some(true),
        readonly_plan_admitted: Some(false),
        has_capability_rejection: None,
        has_safety_guard_hit: None,
        has_path_rejection: None,
        decision: ShellGuardDecision::RefuseReadonlyMode,
    },
    ShellRefusalPrecedenceRule {
        is_readonly_mode: Some(true),
        readonly_plan_admitted: Some(true),
        has_capability_rejection: Some(true),
        has_safety_guard_hit: None,
        has_path_rejection: None,
        decision: ShellGuardDecision::RefuseHumanCapability,
    },
    ShellRefusalPrecedenceRule {
        is_readonly_mode: Some(false),
        readonly_plan_admitted: None,
        has_capability_rejection: Some(true),
        has_safety_guard_hit: None,
        has_path_rejection: None,
        decision: ShellGuardDecision::RefuseHumanCapability,
    },
    ShellRefusalPrecedenceRule {
        is_readonly_mode: Some(true),
        readonly_plan_admitted: Some(true),
        has_capability_rejection: Some(false),
        has_safety_guard_hit: Some(true),
        has_path_rejection: None,
        decision: ShellGuardDecision::RefuseDangerousSafetyGuard,
    },
    ShellRefusalPrecedenceRule {
        is_readonly_mode: Some(false),
        readonly_plan_admitted: None,
        has_capability_rejection: Some(false),
        has_safety_guard_hit: Some(true),
        has_path_rejection: None,
        decision: ShellGuardDecision::RefuseDangerousSafetyGuard,
    },
    ShellRefusalPrecedenceRule {
        is_readonly_mode: Some(true),
        readonly_plan_admitted: Some(true),
        has_capability_rejection: Some(false),
        has_safety_guard_hit: Some(false),
        has_path_rejection: Some(true),
        decision: ShellGuardDecision::RefuseWorkspacePathBoundary,
    },
    ShellRefusalPrecedenceRule {
        is_readonly_mode: Some(false),
        readonly_plan_admitted: None,
        has_capability_rejection: Some(false),
        has_safety_guard_hit: Some(false),
        has_path_rejection: Some(true),
        decision: ShellGuardDecision::RefuseWorkspacePathBoundary,
    },
    ShellRefusalPrecedenceRule {
        is_readonly_mode: Some(true),
        readonly_plan_admitted: Some(true),
        has_capability_rejection: Some(false),
        has_safety_guard_hit: Some(false),
        has_path_rejection: Some(false),
        decision: ShellGuardDecision::AllowReadonlyPlan,
    },
    ShellRefusalPrecedenceRule {
        is_readonly_mode: Some(false),
        readonly_plan_admitted: None,
        has_capability_rejection: Some(false),
        has_safety_guard_hit: Some(false),
        has_path_rejection: Some(false),
        decision: ShellGuardDecision::AllowBashExecution,
    },
];

ha_types::impl_rule_match! {
    ShellRefusalPrecedenceRule as ShellRefusalPrecedenceFacts { opt: [is_readonly_mode, readonly_plan_admitted, has_capability_rejection, has_safety_guard_hit, has_path_rejection]; }
}

pub fn evaluate_shell_refusal_precedence(
    facts: ShellRefusalPrecedenceFacts,
) -> Result<ShellGuardDecision, String> {
    ha_types::table_match::unique(SHELL_REFUSAL_PRECEDENCE_TABLE, &facts, "SHELL_REFUSAL_PRECEDENCE_TABLE", |r| r.decision)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsSeatbeltEnforcementDecision {
    BypassUnrestricted,
    BypassNonMacosNoHardScope,
    EnforceRestrictedWriteAllowlist,
    EnforceWorkspaceWriteAllowlist,
    EnforceLocksOnly,
    DenySeatbeltUnavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OsSeatbeltEnforcementFacts {
    pub is_unrestricted_mode: bool,
    pub has_restricted_write_dirs: bool,
    pub has_readonly_protected_dirs: bool,
    pub non_critical_writable_or_exempt: bool,
    pub is_macos_host: bool,
    pub macos_seatbelt_available: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OsSeatbeltEnforcementRule {
    pub is_unrestricted_mode: Option<bool>,
    pub has_restricted_write_dirs: Option<bool>,
    pub has_readonly_protected_dirs: Option<bool>,
    pub non_critical_writable_or_exempt: Option<bool>,
    pub is_macos_host: Option<bool>,
    pub macos_seatbelt_available: Option<bool>,
    pub decision: OsSeatbeltEnforcementDecision,
}

// Mutually-exclusive total partition across all 2^6 = 64 fact combinations via appsdk_table_engine::find_rule (Mode::Unique):
// 1. Unrestricted mode bypasses OS Seatbelt.
// 2. Non-Unrestricted on macOS with Seatbelt available uses EnforceLocksOnly: writeScope /
//    restricted_write_dirs are advisory only, while sensitive credentials (~/.ssh, ~/.aws, ~/.gnupg),
//    readonly_protected_dirs (~/.humanagent), and destructive fcntl stay kernel-locked.
// 3. Non-Unrestricted with readonly_protected_dirs requires Seatbelt (fail-closed if unavailable).
// 4. On macOS host, ANY non-Unrestricted mode requires Seatbelt (fail-closed if /usr/bin/sandbox-exec unavailable).
// 5. Non-macOS host without readonly_protected_dirs bypasses Seatbelt cleanly.
// @table:decisions object=OsSeatbeltEnforcement module=s5_tool_sandbox
pub const OS_SEATBELT_ENFORCEMENT_TABLE: &[OsSeatbeltEnforcementRule] = &[
    OsSeatbeltEnforcementRule {
        is_unrestricted_mode: Some(true),
        has_restricted_write_dirs: None,
        has_readonly_protected_dirs: None,
        non_critical_writable_or_exempt: None,
        is_macos_host: None,
        macos_seatbelt_available: None,
        decision: OsSeatbeltEnforcementDecision::BypassUnrestricted,
    },
    OsSeatbeltEnforcementRule {
        is_unrestricted_mode: Some(false),
        has_restricted_write_dirs: None,
        has_readonly_protected_dirs: None,
        non_critical_writable_or_exempt: None,
        is_macos_host: None,
        macos_seatbelt_available: Some(true),
        decision: OsSeatbeltEnforcementDecision::EnforceLocksOnly,
    },
    OsSeatbeltEnforcementRule {
        is_unrestricted_mode: Some(false),
        has_restricted_write_dirs: None,
        has_readonly_protected_dirs: Some(true),
        non_critical_writable_or_exempt: None,
        is_macos_host: None,
        macos_seatbelt_available: Some(false),
        decision: OsSeatbeltEnforcementDecision::DenySeatbeltUnavailable,
    },
    OsSeatbeltEnforcementRule {
        is_unrestricted_mode: Some(false),
        has_restricted_write_dirs: None,
        has_readonly_protected_dirs: Some(false),
        non_critical_writable_or_exempt: None,
        is_macos_host: Some(true),
        macos_seatbelt_available: Some(false),
        decision: OsSeatbeltEnforcementDecision::DenySeatbeltUnavailable,
    },
    OsSeatbeltEnforcementRule {
        is_unrestricted_mode: Some(false),
        has_restricted_write_dirs: None,
        has_readonly_protected_dirs: Some(false),
        non_critical_writable_or_exempt: None,
        is_macos_host: Some(false),
        macos_seatbelt_available: Some(false),
        decision: OsSeatbeltEnforcementDecision::BypassNonMacosNoHardScope,
    },
];

ha_types::impl_rule_match! {
    OsSeatbeltEnforcementRule as OsSeatbeltEnforcementFacts { opt: [is_unrestricted_mode, has_restricted_write_dirs, has_readonly_protected_dirs, non_critical_writable_or_exempt, is_macos_host, macos_seatbelt_available]; }
}

pub fn evaluate_os_seatbelt_enforcement(
    facts: OsSeatbeltEnforcementFacts,
) -> Result<OsSeatbeltEnforcementDecision, String> {
    ha_types::table_match::unique(OS_SEATBELT_ENFORCEMENT_TABLE, &facts, "OS_SEATBELT_ENFORCEMENT_TABLE", |r| r.decision)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxPathAccessKind {
    ReadOnly,
    ReadWrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxExternalPathRule {
    pub tool_surface: &'static str,
    pub home_relative_path: &'static str,
    pub access: SandboxPathAccessKind,
}

// Declarative allowlist for external tool data directories (e.g. nn-code reading/writing `~/.nn-node` telemetry & index).
// @table:permissions object=CodeIntelSandboxAccess module=s5_tool_sandbox
pub const CODE_INTEL_SANDBOX_PATH_TABLE: &[SandboxExternalPathRule] = &[SandboxExternalPathRule {
    tool_surface: "code_intel",
    home_relative_path: ".nn-node",
    access: SandboxPathAccessKind::ReadWrite,
}];

pub fn evaluate_code_intel_sandbox_path_access(
    home_relative_path: &str,
) -> Result<Option<SandboxPathAccessKind>, String> {
    let row = appsdk_table_engine::find_rule(CODE_INTEL_SANDBOX_PATH_TABLE, |r| {
        r.tool_surface == "code_intel" && r.home_relative_path == home_relative_path
    })
    .map_err(|code| format!("CODE_INTEL_SANDBOX_PATH_TABLE conflict: {code}"))?;
    Ok(row.map(|r| r.access))
}

