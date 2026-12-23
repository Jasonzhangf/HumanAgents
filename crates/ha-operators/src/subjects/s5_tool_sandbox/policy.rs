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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolSurfaceRouteRule {
    pub wire_name: &'static str,
    pub surface: ToolSurfaceKind,
}

// @table:decisions object=ToolSurfaceRoute module=s5_tool_sandbox
pub const TOOL_SURFACE_ROUTE_TABLE: &[ToolSurfaceRouteRule] = &[
    ToolSurfaceRouteRule { wire_name: "read_file", surface: ToolSurfaceKind::ReadFile },
    ToolSurfaceRouteRule { wire_name: "read_image", surface: ToolSurfaceKind::ReadFile },
    ToolSurfaceRouteRule { wire_name: "file.read", surface: ToolSurfaceKind::ReadFile },
    ToolSurfaceRouteRule { wire_name: "write_file", surface: ToolSurfaceKind::WriteFile },
    ToolSurfaceRouteRule { wire_name: "file.write", surface: ToolSurfaceKind::WriteFile },
    ToolSurfaceRouteRule { wire_name: "edit_file", surface: ToolSurfaceKind::EditFile },
    ToolSurfaceRouteRule { wire_name: "file.edit", surface: ToolSurfaceKind::EditFile },
    ToolSurfaceRouteRule { wire_name: "exec_command", surface: ToolSurfaceKind::ExecShell },
    ToolSurfaceRouteRule { wire_name: "shell", surface: ToolSurfaceKind::ExecShell },
    ToolSurfaceRouteRule {
        wire_name: "code.search",
        surface: ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Search),
    },
    ToolSurfaceRouteRule {
        wire_name: "code.symbols",
        surface: ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Symbols),
    },
    ToolSurfaceRouteRule {
        wire_name: "code.calls",
        surface: ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Calls),
    },
    ToolSurfaceRouteRule {
        wire_name: "code.value_flow",
        surface: ToolSurfaceKind::CodeIntel(CodeIntelToolKind::ValueFlow),
    },
    ToolSurfaceRouteRule {
        wire_name: "code.query",
        surface: ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Query),
    },
    ToolSurfaceRouteRule { wire_name: "fs.op", surface: ToolSurfaceKind::ReadFile },
    ToolSurfaceRouteRule {
        wire_name: "code.op",
        surface: ToolSurfaceKind::CodeIntel(CodeIntelToolKind::Query),
    },
    ToolSurfaceRouteRule { wire_name: "fs.read_batch", surface: ToolSurfaceKind::ReadFile },
    ToolSurfaceRouteRule { wire_name: "fs.multi_edit", surface: ToolSurfaceKind::EditFile },
    ToolSurfaceRouteRule { wire_name: "fs.regex_replace", surface: ToolSurfaceKind::EditFile },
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
//    - Turbo / prompt-exempt (non_critical_writable_or_exempt = true) -> EnforceLocksOnly (protects ~/.ssh/.aws/.gnupg + write_locked_dirs + protected dirs)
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

