// 1. Declarative Tool Surface, Code-Intel CLI & Shell Refusal Precedence Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeIntelToolKind {
    Search,
    Symbols,
    Calls,
    ValueFlow,
    Query,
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
    ("fs.op", ToolSurfaceKind::ReadFile),
    ("code.op", ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Query)),
    ("fs.read_batch", ToolSurfaceKind::ReadFile),
    ("fs.multi_edit", ToolSurfaceKind::EditFile),
    ("fs.regex_replace", ToolSurfaceKind::EditFile),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IncludeTextFlag {
    Never,
    Always,
    WhenTrue,
    UnlessFalse,
}

pub(crate) struct CodeIntelCliSpec {
    pub(crate) kind: CodeIntelToolKind,
    pub(crate) subcmd: &'static str,
    pub(crate) primary_flag: Option<(&'static str, &'static [&'static str])>,
    pub(crate) str_flags: &'static [(&'static str, &'static str)],
    pub(crate) num_flags: &'static [(&'static str, &'static str)],
    pub(crate) include_text: IncludeTextFlag,
}

const fn ci_spec(
    kind: CodeIntelToolKind,
    subcmd: &'static str,
    primary_flag: Option<(&'static str, &'static [&'static str])>,
    str_flags: &'static [(&'static str, &'static str)],
    num_flags: &'static [(&'static str, &'static str)],
    include_text: IncludeTextFlag,
) -> CodeIntelCliSpec {
    CodeIntelCliSpec {
        kind,
        subcmd,
        primary_flag,
        str_flags,
        num_flags,
        include_text,
    }
}

pub(crate) const CODE_INTEL_CLI_SPEC_TABLE: &[CodeIntelCliSpec] = &[
    ci_spec(
        CodeIntelToolKind::Search,
        "search",
        Some(("--query", &["query", "pattern"])),
        &[("--scope", "scope")],
        &[("--limit", "limit")],
        IncludeTextFlag::Always,
    ),
    ci_spec(
        CodeIntelToolKind::Symbols,
        "symbols",
        None,
        &[
            ("--scope", "scope"),
            ("--language", "language"),
            ("--symbol", "symbol"),
            ("--file", "file"),
        ],
        &[("--limit", "limit")],
        IncludeTextFlag::WhenTrue,
    ),
    ci_spec(
        CodeIntelToolKind::Calls,
        "calls",
        Some(("--entry-symbol", &["entrySymbol", "symbol"])),
        &[
            ("--entry-file", "entryFile"),
            ("--direction", "direction"),
            ("--scope", "scope"),
        ],
        &[("--max-depth", "maxDepth"), ("--limit", "limit")],
        IncludeTextFlag::Never,
    ),
    ci_spec(
        CodeIntelToolKind::ValueFlow,
        "value-flow",
        Some(("--anchor-symbol", &["anchorSymbol", "symbol"])),
        &[
            ("--anchor-file", "anchorFile"),
            ("--direction", "direction"),
            ("--scope", "scope"),
        ],
        &[("--limit", "limit")],
        IncludeTextFlag::Never,
    ),
    ci_spec(
        CodeIntelToolKind::Query,
        "query",
        Some(("--symbol", &["symbol", "query"])),
        &[("--scope", "scope"), ("--file", "file")],
        &[("--max-depth", "maxDepth"), ("--limit", "limit")],
        IncludeTextFlag::UnlessFalse,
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

pub fn evaluate_shell_refusal_precedence(
    facts: ShellRefusalPrecedenceFacts,
) -> Result<ShellGuardDecision, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let row = appsdk_table_engine::find_rule(SHELL_REFUSAL_PRECEDENCE_TABLE, |r| {
        m(r.is_readonly_mode, facts.is_readonly_mode)
            && m(r.readonly_plan_admitted, facts.readonly_plan_admitted)
            && m(r.has_capability_rejection, facts.has_capability_rejection)
            && m(r.has_safety_guard_hit, facts.has_safety_guard_hit)
            && m(r.has_path_rejection, facts.has_path_rejection)
    })
    .map_err(|code| format!("SHELL_REFUSAL_PRECEDENCE_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("SHELL_REFUSAL_PRECEDENCE_TABLE matched no rule for {facts:?}"))?;
    Ok(row.decision)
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
// 2. Non-Unrestricted with restricted_write_dirs requires Seatbelt RestrictedWriteAllowlist (fail-closed if unavailable).
// 3. Non-Unrestricted with readonly_protected_dirs requires Seatbelt (fail-closed if unavailable).
// 4. On macOS host, ANY non-Unrestricted mode requires Seatbelt (fail-closed if /usr/bin/sandbox-exec unavailable):
//    - WorkspaceWrite / ReAuto (non_critical_writable_or_exempt = false) -> EnforceWorkspaceWriteAllowlist
//    - Non-critical prompt-exempt non-Turbo modes -> EnforceLocksOnly (Turbo bypasses via is_unrestricted_mode=true)
// 5. Non-macOS host without restricted/protected hard scope bypasses Seatbelt cleanly.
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
        has_restricted_write_dirs: Some(true),
        has_readonly_protected_dirs: None,
        non_critical_writable_or_exempt: None,
        is_macos_host: None,
        macos_seatbelt_available: Some(true),
        decision: OsSeatbeltEnforcementDecision::EnforceRestrictedWriteAllowlist,
    },
    OsSeatbeltEnforcementRule {
        is_unrestricted_mode: Some(false),
        has_restricted_write_dirs: Some(true),
        has_readonly_protected_dirs: None,
        non_critical_writable_or_exempt: None,
        is_macos_host: None,
        macos_seatbelt_available: Some(false),
        decision: OsSeatbeltEnforcementDecision::DenySeatbeltUnavailable,
    },
    OsSeatbeltEnforcementRule {
        is_unrestricted_mode: Some(false),
        has_restricted_write_dirs: Some(false),
        has_readonly_protected_dirs: Some(true),
        non_critical_writable_or_exempt: None,
        is_macos_host: None,
        macos_seatbelt_available: Some(false),
        decision: OsSeatbeltEnforcementDecision::DenySeatbeltUnavailable,
    },
    OsSeatbeltEnforcementRule {
        is_unrestricted_mode: Some(false),
        has_restricted_write_dirs: Some(false),
        has_readonly_protected_dirs: Some(false),
        non_critical_writable_or_exempt: None,
        is_macos_host: Some(true),
        macos_seatbelt_available: Some(false),
        decision: OsSeatbeltEnforcementDecision::DenySeatbeltUnavailable,
    },
    OsSeatbeltEnforcementRule {
        is_unrestricted_mode: Some(false),
        has_restricted_write_dirs: Some(false),
        has_readonly_protected_dirs: Some(false),
        non_critical_writable_or_exempt: None,
        is_macos_host: Some(false),
        macos_seatbelt_available: Some(false),
        decision: OsSeatbeltEnforcementDecision::BypassNonMacosNoHardScope,
    },
    OsSeatbeltEnforcementRule {
        is_unrestricted_mode: Some(false),
        has_restricted_write_dirs: Some(false),
        has_readonly_protected_dirs: None,
        non_critical_writable_or_exempt: Some(false),
        is_macos_host: None,
        macos_seatbelt_available: Some(true),
        decision: OsSeatbeltEnforcementDecision::EnforceWorkspaceWriteAllowlist,
    },
    OsSeatbeltEnforcementRule {
        is_unrestricted_mode: Some(false),
        has_restricted_write_dirs: Some(false),
        has_readonly_protected_dirs: None,
        non_critical_writable_or_exempt: Some(true),
        is_macos_host: None,
        macos_seatbelt_available: Some(true),
        decision: OsSeatbeltEnforcementDecision::EnforceLocksOnly,
    },
];

pub fn evaluate_os_seatbelt_enforcement(
    facts: OsSeatbeltEnforcementFacts,
) -> Result<OsSeatbeltEnforcementDecision, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let row = appsdk_table_engine::find_rule(OS_SEATBELT_ENFORCEMENT_TABLE, |r| {
        m(r.is_unrestricted_mode, facts.is_unrestricted_mode)
            && m(r.has_restricted_write_dirs, facts.has_restricted_write_dirs)
            && m(
                r.has_readonly_protected_dirs,
                facts.has_readonly_protected_dirs,
            )
            && m(
                r.non_critical_writable_or_exempt,
                facts.non_critical_writable_or_exempt,
            )
            && m(r.is_macos_host, facts.is_macos_host)
            && m(r.macos_seatbelt_available, facts.macos_seatbelt_available)
    })
    .map_err(|code| format!("OS_SEATBELT_ENFORCEMENT_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("OS_SEATBELT_ENFORCEMENT_TABLE matched no rule for {facts:?}"))?;
    Ok(row.decision)
}

