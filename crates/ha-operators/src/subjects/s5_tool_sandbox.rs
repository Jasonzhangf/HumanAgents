//! S5 Tool Sandbox & Shell Semantic Execution Planner (`S5ToolSandboxPlan`).
//!
//! Pure, zero-async `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuit
//! separating all filesystem/shell/code-intel admission, read-only `argv` planning, human-only
//! capability attribution (`BlockedCapability::BulkDelete`), workspace path sandboxing, safety
//! guards, and macOS Seatbelt profile generation from the thin host I/O executor.
//!
//! Pipeline topology (`S5ToolSandboxPlan`):
//! `ClassifyToolSurface -> AttributeReadonlyAndCapability -> EnforceWorkspaceAndSafetyBoundary -> SynthesizeToolExecutionPlan`

use crate::tool_ops::{
    classify_shell_tool_category, detect_dangerous_file_write_with_workspace,
    detect_dangerous_shell_command_with_config, parse_shell_tool_call, plan_readonly_exec,
    ReadonlyExecPlan, ShellGuardRejection, DEFAULT_SHELL_TIMEOUT_MS,
};
use crate::tool_ops::fs_sandbox::{
    build_macos_seatbelt_profile, check_shell_command_workspace_paths, check_workspace_boundary,
    SeatbeltProfileMode,
};
use crate::tool_ops::readonly_plan::READONLY_REFUSAL;
use crate::tool_ops::shell_semantic::{
    classify_tool_category, denied_result, fail_result, fail_result_with_capability,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    FileChangeRecord, ParsedShellTool, SandboxConfig, SandboxMode, ToolCall, ToolResult,
    ToolSemantic,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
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
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IncludeTextFlag {
    Never,
    Always,
    WhenTrue,
    UnlessFalse,
}

struct CodeIntelCliSpec {
    kind: CodeIntelToolKind,
    subcmd: &'static str,
    primary_flag: Option<(&'static str, &'static [&'static str])>,
    str_flags: &'static [(&'static str, &'static str)],
    num_flags: &'static [(&'static str, &'static str)],
    include_text: IncludeTextFlag,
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

const CODE_INTEL_CLI_SPEC_TABLE: &[CodeIntelCliSpec] = &[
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

// ---------------------------------------------------------------------------
// 2. Cold Context, Compact Hot Ports & Admitted Execution Plan Types
// ---------------------------------------------------------------------------

/// Cold execution context passed as `&C` to `S5ToolSandboxPlan` (zero hot-port cloning).
#[derive(Debug, Clone)]
pub struct ToolSandboxContext {
    pub workspace_root: PathBuf,
    pub canonical_workspace_repo: String,
    pub sandbox: SandboxConfig,
    pub shell_timeout_ms: Option<u64>,
    pub is_macos_host: bool,
    pub macos_seatbelt_available: bool,
    pub call: ToolCall,
}

fn cached_macos_seatbelt_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        static SEATBELT_AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *SEATBELT_AVAILABLE.get_or_init(|| Path::new("/usr/bin/sandbox-exec").exists())
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

impl ToolSandboxContext {
    pub fn from_runtime_with_canonical_repo(
        workspace_root: &Path,
        canonical_workspace_repo: String,
        sandbox: &SandboxConfig,
        shell_timeout_ms: Option<u64>,
        call: &ToolCall,
    ) -> Self {
        Self {
            workspace_root: workspace_root.to_path_buf(),
            canonical_workspace_repo,
            sandbox: sandbox.clone(),
            shell_timeout_ms,
            is_macos_host: cfg!(target_os = "macos"),
            macos_seatbelt_available: cached_macos_seatbelt_available(),
            call: call.clone(),
        }
    }
}

/// Compact hot input port (`8` bytes) for `S5ToolSandboxPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ToolSandboxRequest {
    pub call_index: usize,
}

#[derive(Debug, Clone)]
pub enum RejectionOutcome {
    Fail(String),
    Denied(String),
    Capability(ShellGuardRejection),
}

impl RejectionOutcome {
    fn into_tool_result(self, call: &ToolCall) -> ToolResult {
        match self {
            Self::Fail(msg) => fail_result(call, &msg),
            Self::Denied(msg) => denied_result(call, &msg),
            Self::Capability(rej) => fail_result_with_capability(call, &rej),
        }
    }
}

/// Port 1 (`classified_tool_surface`): parsed tool surface & validated required arguments.
#[derive(Debug, Clone)]
pub enum ClassifiedToolSurface {
    Rejected(RejectionOutcome),
    ReadFile {
        raw_path: String,
    },
    WriteFile {
        raw_path: String,
    },
    EditFile {
        raw_path: String,
    },
    ExecShell {
        command: String,
        timeout_ms: u64,
    },
    CodeIntel {
        cli_args: Vec<String>,
    },
}

/// Port 2 (`capability_attributed_tool`): ReadOnly literal `argv` plan & human-only capability check.
#[derive(Debug, Clone)]
pub enum CapabilityAttributedTool {
    Rejected(RejectionOutcome),
    ReadFile {
        raw_path: String,
    },
    WriteFile {
        raw_path: String,
    },
    EditFile {
        raw_path: String,
    },
    ExecShell {
        command: String,
        timeout_ms: u64,
        readonly_plan: Option<ReadonlyExecPlan>,
        pending_path_rejection: Option<ShellGuardRejection>,
    },
    CodeIntel {
        cli_args: Vec<String>,
    },
}

/// Port 3 (`boundary_cleared_tool`): workspace path boundary, safety guard & OS Seatbelt cleared.
#[derive(Debug, Clone)]
pub enum BoundaryClearedTool {
    Rejected(RejectionOutcome),
    ReadFile {
        resolved_path: PathBuf,
    },
    WriteFile {
        raw_path: String,
        resolved_path: PathBuf,
    },
    EditFile {
        raw_path: String,
        resolved_path: PathBuf,
    },
    ExecReadonlyPlan {
        plan: ReadonlyExecPlan,
        timeout_ms: u64,
    },
    ExecBashShell {
        command: String,
        seatbelt_profile: Option<String>,
        timeout_ms: u64,
    },
    ExecCodeIntel {
        cli_args: Vec<String>,
    },
}

/// Pure pre-computed `ToolSemantic` header attached to admitted executions.
#[derive(Debug, Clone)]
pub struct AdmittedToolSemanticMeta {
    pub category: String,
    pub title: String,
    pub action: Option<String>,
    pub parsed_shell: Option<ParsedShellTool>,
}

impl AdmittedToolSemanticMeta {
    pub fn into_succeeded_result(
        self,
        call: &ToolCall,
        output: String,
        file_changes: Vec<FileChangeRecord>,
    ) -> ToolResult {
        let diff = file_changes.first().and_then(|fc| fc.diff.clone());
        ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            ok: true,
            output,
            semantic: Some(ToolSemantic {
                category: self.category,
                title: self.title,
                action: self.action,
                status: "succeeded".into(),
                summary: None,
                diff,
                file_changes,
                permission_blocked: false,
                blocked_capability: None,
                shell_tool: self.parsed_shell,
            }),
        }
    }
}

/// Concrete host I/O action authorized by `S5ToolSandboxPlan`.
#[derive(Debug, Clone)]
pub enum AdmittedToolAction {
    ReadFile {
        resolved_path: PathBuf,
    },
    WriteFile {
        raw_path: String,
        resolved_path: PathBuf,
        content: String,
    },
    EditFile {
        raw_path: String,
        resolved_path: PathBuf,
        old_text: String,
        new_text: String,
    },
    ExecReadonlyPlan {
        plan: ReadonlyExecPlan,
        timeout_ms: u64,
    },
    ExecBashShell {
        command: String,
        seatbelt_profile: Option<String>,
        timeout_ms: u64,
    },
    ExecCodeIntel {
        cli_args: Vec<String>,
    },
}

/// Final output port (`admitted_tool_execution`) of `S5ToolSandboxPlan`.
#[derive(Debug, Clone)]
pub enum AdmittedToolExecution {
    ImmediateResult(ToolResult),
    Execute {
        action: AdmittedToolAction,
        semantic_meta: AdmittedToolSemanticMeta,
    },
}

// ---------------------------------------------------------------------------
// 3. Four Pure Typed Chips Composing `S5ToolSandboxPlan`
// ---------------------------------------------------------------------------

fn arg_trimmed<'a>(call: &'a ToolCall, key: &str) -> Option<&'a str> {
    call.arguments
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn arg_usize(call: &ToolCall, key: &str) -> Option<usize> {
    call.arguments
        .get(key)
        .and_then(|v| v.as_u64())
        .and_then(|n| usize::try_from(n).ok())
}

fn build_code_intel_cli_args(
    kind: CodeIntelToolKind,
    repo: &str,
    call: &ToolCall,
) -> Result<Vec<String>, String> {
    let spec = appsdk_table_engine::find_rule(CODE_INTEL_CLI_SPEC_TABLE, |s| s.kind == kind)
        .map_err(|code| format!("CODE_INTEL_CLI_SPEC_TABLE conflict: {code}"))?
        .ok_or_else(|| format!("CODE_INTEL_CLI_SPEC_TABLE missing spec for {kind:?}"))?;
    let mut cli_args: Vec<String> = vec![spec.subcmd.into(), "--repo".into(), repo.to_string()];
    if let Some((flag, keys)) = spec.primary_flag {
        let val = keys.iter().find_map(|k| arg_trimmed(call, k)).unwrap_or("");
        cli_args.extend([flag.into(), val.into()]);
    }
    for &(flag, key) in spec.str_flags {
        if let Some(v) = arg_trimmed(call, key) {
            cli_args.extend([flag.into(), v.into()]);
        }
    }
    for &(flag, key) in spec.num_flags {
        if let Some(n) = arg_usize(call, key) {
            cli_args.extend([flag.into(), n.to_string()]);
        }
    }
    let inc = call.arguments.get("includeText").and_then(|v| v.as_bool());
    if matches!(
        (spec.include_text, inc),
        (IncludeTextFlag::Always, _)
            | (IncludeTextFlag::WhenTrue, Some(true))
            | (IncludeTextFlag::UnlessFalse, None | Some(true))
    ) {
        cli_args.push("--include-text".into());
    }
    Ok(cli_args)
}

/// Chip 1: classifies tool wire name via `TOOL_SURFACE_ROUTE_TABLE` and validates required arguments.
fn classify_tool_surface(
    ctx: &ToolSandboxContext,
    _req: ToolSandboxRequest,
) -> Result<ClassifiedToolSurface, String> {
    let name = ctx.call.name.as_str();
    let matched = appsdk_table_engine::find_rule(TOOL_SURFACE_ROUTE_TABLE, |r| r.wire_name == name)
        .map_err(|code| format!("TOOL_SURFACE_ROUTE_TABLE conflict: {code}"))?;
    let Some(rule) = matched else {
        return Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Fail(
            format!("unknown tool: {name}"),
        )));
    };
    match rule.surface {
        ToolSurfaceKind::ReadFile => match arg_trimmed(&ctx.call, "path") {
            Some(p) => Ok(ClassifiedToolSurface::ReadFile {
                raw_path: p.to_string(),
            }),
            None => Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Fail(
                "path is required for read_file".to_string(),
            ))),
        },
        ToolSurfaceKind::WriteFile => {
            if ctx.sandbox.mode == SandboxMode::ReadOnly {
                return Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Denied(
                    "sandbox: read-only mode forbids write_file".to_string(),
                )));
            }
            match arg_trimmed(&ctx.call, "path") {
                Some(p) => Ok(ClassifiedToolSurface::WriteFile {
                    raw_path: p.to_string(),
                }),
                None => Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Fail(
                    "path is required for write_file".to_string(),
                ))),
            }
        }
        ToolSurfaceKind::EditFile => {
            if ctx.sandbox.mode == SandboxMode::ReadOnly {
                return Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Denied(
                    "sandbox: read-only mode forbids edit_file".to_string(),
                )));
            }
            match arg_trimmed(&ctx.call, "path") {
                Some(p) => Ok(ClassifiedToolSurface::EditFile {
                    raw_path: p.to_string(),
                }),
                None => Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Fail(
                    "path is required for edit_file".to_string(),
                ))),
            }
        }
        ToolSurfaceKind::ExecShell => {
            let Some(cmd) = arg_trimmed(&ctx.call, "command")
                .or_else(|| arg_trimmed(&ctx.call, "cmd"))
            else {
                return Ok(ClassifiedToolSurface::Rejected(RejectionOutcome::Fail(
                    "command is required for exec_command".to_string(),
                )));
            };
            let explicit_timeout_ms = ctx
                .call
                .arguments
                .get("timeoutMs")
                .and_then(|v| v.as_u64())
                .or_else(|| {
                    ctx.call
                        .arguments
                        .get("timeoutSecs")
                        .and_then(|v| v.as_u64())
                        .map(|s| s.saturating_mul(1000))
                })
                .or(ctx.shell_timeout_ms);
            let timeout_ms = explicit_timeout_ms
                .unwrap_or(DEFAULT_SHELL_TIMEOUT_MS)
                .max(100);
            Ok(ClassifiedToolSurface::ExecShell {
                command: cmd.to_string(),
                timeout_ms,
            })
        }
        ToolSurfaceKind::CodeIntel(kind) => {
            let cli_args =
                build_code_intel_cli_args(kind, &ctx.canonical_workspace_repo, &ctx.call)?;
            Ok(ClassifiedToolSurface::CodeIntel { cli_args })
        }
    }
}

/// Chip 2: attributes ReadOnly literal `argv` plans and human-only `BlockedCapability::BulkDelete`
/// strictly BEFORE generic safety guards can mask capability tags.
fn attribute_readonly_and_capability(
    ctx: &ToolSandboxContext,
    surface: ClassifiedToolSurface,
) -> Result<CapabilityAttributedTool, String> {
    match surface {
        ClassifiedToolSurface::Rejected(rej) => Ok(CapabilityAttributedTool::Rejected(rej)),
        ClassifiedToolSurface::ReadFile { raw_path } => {
            Ok(CapabilityAttributedTool::ReadFile { raw_path })
        }
        ClassifiedToolSurface::WriteFile { raw_path } => {
            Ok(CapabilityAttributedTool::WriteFile { raw_path })
        }
        ClassifiedToolSurface::EditFile { raw_path } => {
            Ok(CapabilityAttributedTool::EditFile { raw_path })
        }
        ClassifiedToolSurface::CodeIntel { cli_args } => {
            Ok(CapabilityAttributedTool::CodeIntel { cli_args })
        }
        ClassifiedToolSurface::ExecShell {
            command,
            timeout_ms,
        } => {
            let is_readonly_mode = ctx.sandbox.mode == SandboxMode::ReadOnly;
            let readonly_plan = if is_readonly_mode {
                plan_readonly_exec(&command, &ctx.workspace_root)
            } else {
                None
            };
            if is_readonly_mode && readonly_plan.is_none() {
                return Ok(CapabilityAttributedTool::Rejected(RejectionOutcome::Denied(
                    READONLY_REFUSAL.to_string(),
                )));
            }
            let boundary = check_shell_command_workspace_paths(
                &command,
                &ctx.workspace_root,
                &ctx.sandbox,
            );
            let pending_path_rejection = match boundary {
                Ok(()) => None,
                Err(rej) if rej.capability.is_some() => {
                    return Ok(CapabilityAttributedTool::Rejected(
                        RejectionOutcome::Capability(rej),
                    ));
                }
                Err(rej) => Some(rej),
            };
            Ok(CapabilityAttributedTool::ExecShell {
                command,
                timeout_ms,
                readonly_plan,
                pending_path_rejection,
            })
        }
    }
}

/// Chip 3: enforces dangerous shell/file safety guards, workspace path boundaries via
/// `SHELL_REFUSAL_PRECEDENCE_TABLE`, and OS-level Seatbelt write-scope isolation profiles.
fn enforce_workspace_and_safety_boundary(
    ctx: &ToolSandboxContext,
    attributed: CapabilityAttributedTool,
) -> Result<BoundaryClearedTool, String> {
    match attributed {
        CapabilityAttributedTool::Rejected(rej) => Ok(BoundaryClearedTool::Rejected(rej)),
        CapabilityAttributedTool::CodeIntel { cli_args } => {
            Ok(BoundaryClearedTool::ExecCodeIntel { cli_args })
        }
        CapabilityAttributedTool::ReadFile { raw_path } => {
            match check_workspace_boundary(&ctx.workspace_root, &raw_path, &ctx.sandbox, false) {
                Ok(resolved_path) => Ok(BoundaryClearedTool::ReadFile { resolved_path }),
                Err(e) => Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(e))),
            }
        }
        CapabilityAttributedTool::WriteFile { raw_path } => {
            match check_workspace_boundary(&ctx.workspace_root, &raw_path, &ctx.sandbox, true) {
                Ok(resolved_path) => {
                    if let Some(reason) = detect_dangerous_file_write_with_workspace(
                        &resolved_path,
                        &ctx.workspace_root,
                        &ctx.sandbox.safety_guard,
                    ) {
                        return Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(
                            format!("safety guard blocked file write: {reason}"),
                        )));
                    }
                    Ok(BoundaryClearedTool::WriteFile {
                        raw_path,
                        resolved_path,
                    })
                }
                Err(e) => Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(e))),
            }
        }
        CapabilityAttributedTool::EditFile { raw_path } => {
            match check_workspace_boundary(&ctx.workspace_root, &raw_path, &ctx.sandbox, true) {
                Ok(resolved_path) => {
                    if let Some(reason) = detect_dangerous_file_write_with_workspace(
                        &resolved_path,
                        &ctx.workspace_root,
                        &ctx.sandbox.safety_guard,
                    ) {
                        return Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(
                            format!("safety guard blocked file edit: {reason}"),
                        )));
                    }
                    Ok(BoundaryClearedTool::EditFile {
                        raw_path,
                        resolved_path,
                    })
                }
                Err(e) => Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(e))),
            }
        }
        CapabilityAttributedTool::ExecShell {
            command,
            timeout_ms,
            readonly_plan,
            pending_path_rejection,
        } => {
            let is_readonly_mode = ctx.sandbox.mode == SandboxMode::ReadOnly;
            let safety_hit = detect_dangerous_shell_command_with_config(
                &command,
                &ctx.sandbox.safety_guard,
            );
            let decision = evaluate_shell_refusal_precedence(ShellRefusalPrecedenceFacts {
                is_readonly_mode,
                readonly_plan_admitted: readonly_plan.is_some(),
                has_capability_rejection: pending_path_rejection
                    .as_ref()
                    .is_some_and(|r| r.capability.is_some()),
                has_safety_guard_hit: safety_hit.is_some(),
                has_path_rejection: pending_path_rejection.is_some(),
            })?;

            match decision {
                ShellGuardDecision::RefuseReadonlyMode => Ok(BoundaryClearedTool::Rejected(
                    RejectionOutcome::Denied(READONLY_REFUSAL.to_string()),
                )),
                ShellGuardDecision::RefuseHumanCapability => Ok(BoundaryClearedTool::Rejected(
                    RejectionOutcome::Capability(
                        pending_path_rejection.expect("capability rejection present"),
                    ),
                )),
                ShellGuardDecision::RefuseDangerousSafetyGuard => {
                    let reason = safety_hit.expect("safety hit present");
                    Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(
                        format!(
                            "safety guard blocked dangerous command (requires explicit refusal or authorization): {reason}"
                        ),
                    )))
                }
                ShellGuardDecision::RefuseWorkspacePathBoundary => Ok(
                    BoundaryClearedTool::Rejected(RejectionOutcome::Capability(
                        pending_path_rejection.expect("path rejection present"),
                    )),
                ),
                ShellGuardDecision::AllowReadonlyPlan => Ok(BoundaryClearedTool::ExecReadonlyPlan {
                    plan: readonly_plan.expect("readonly plan present"),
                    timeout_ms,
                }),
                ShellGuardDecision::AllowBashExecution => {
                    let mode_policy = crate::fsm::lookup_sandbox_mode_policy(ctx.sandbox.mode);
                    let seatbelt_decision = evaluate_os_seatbelt_enforcement(
                        OsSeatbeltEnforcementFacts {
                            is_unrestricted_mode: ctx.sandbox.mode == SandboxMode::Unrestricted,
                            has_restricted_write_dirs: !ctx
                                .sandbox
                                .restricted_write_dirs
                                .is_empty(),
                            has_readonly_protected_dirs: !ctx
                                .sandbox
                                .readonly_protected_dirs
                                .is_empty(),
                            non_critical_writable_or_exempt: mode_policy.non_critical_paths_writable
                                || ctx.sandbox.workspace_path_prompt_exempt,
                            is_macos_host: ctx.is_macos_host,
                            macos_seatbelt_available: ctx.macos_seatbelt_available,
                        },
                    )?;
                    let seatbelt_profile = match seatbelt_decision {
                        OsSeatbeltEnforcementDecision::BypassUnrestricted
                        | OsSeatbeltEnforcementDecision::BypassNonMacosNoHardScope => None,
                        OsSeatbeltEnforcementDecision::DenySeatbeltUnavailable => {
                            let msg = if ctx.is_macos_host {
                                "sandbox: OS-level write-scope isolation (/usr/bin/sandbox-exec) is unavailable; refusing unsandboxed subprocess execution"
                            } else {
                                "sandbox: OS-level write-scope isolation is unavailable on this host; refusing unsandboxed subprocess execution"
                            };
                            return Ok(BoundaryClearedTool::Rejected(RejectionOutcome::Denied(
                                msg.to_string(),
                            )));
                        }
                        OsSeatbeltEnforcementDecision::EnforceRestrictedWriteAllowlist => {
                            match build_macos_seatbelt_profile(
                                &ctx.workspace_root,
                                &ctx.sandbox,
                                SeatbeltProfileMode::RestrictedWriteAllowlist,
                            ) {
                                Ok(profile) => Some(profile),
                                Err(e) => {
                                    return Ok(BoundaryClearedTool::Rejected(
                                        RejectionOutcome::Fail(e),
                                    ));
                                }
                            }
                        }
                        OsSeatbeltEnforcementDecision::EnforceWorkspaceWriteAllowlist => {
                            match build_macos_seatbelt_profile(
                                &ctx.workspace_root,
                                &ctx.sandbox,
                                SeatbeltProfileMode::WorkspaceWriteAllowlist,
                            ) {
                                Ok(profile) => Some(profile),
                                Err(e) => {
                                    return Ok(BoundaryClearedTool::Rejected(
                                        RejectionOutcome::Fail(e),
                                    ));
                                }
                            }
                        }
                        OsSeatbeltEnforcementDecision::EnforceLocksOnly => {
                            match build_macos_seatbelt_profile(
                                &ctx.workspace_root,
                                &ctx.sandbox,
                                SeatbeltProfileMode::LocksOnly,
                            ) {
                                Ok(profile) => Some(profile),
                                Err(e) => {
                                    return Ok(BoundaryClearedTool::Rejected(
                                        RejectionOutcome::Fail(e),
                                    ));
                                }
                            }
                        }
                    };
                    Ok(BoundaryClearedTool::ExecBashShell {
                        command,
                        seatbelt_profile,
                        timeout_ms,
                    })
                }
            }
        }
    }
}

/// Chip 4: synthesizes the final pure `AdmittedToolExecution` (`ImmediateResult` or `Execute` + `ToolSemantic`).
fn synthesize_tool_execution_plan(
    ctx: &ToolSandboxContext,
    cleared: BoundaryClearedTool,
) -> Result<AdmittedToolExecution, String> {
    let action = match cleared {
        BoundaryClearedTool::Rejected(rej) => {
            return Ok(AdmittedToolExecution::ImmediateResult(
                rej.into_tool_result(&ctx.call),
            ));
        }
        BoundaryClearedTool::ReadFile { resolved_path } => {
            AdmittedToolAction::ReadFile { resolved_path }
        }
        BoundaryClearedTool::WriteFile {
            raw_path,
            resolved_path,
        } => {
            let content = ctx
                .call
                .arguments
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            AdmittedToolAction::WriteFile {
                raw_path,
                resolved_path,
                content,
            }
        }
        BoundaryClearedTool::EditFile {
            raw_path,
            resolved_path,
        } => {
            let old_text = ctx
                .call
                .arguments
                .get("oldText")
                .or_else(|| ctx.call.arguments.get("old_text"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let new_text = ctx
                .call
                .arguments
                .get("newText")
                .or_else(|| ctx.call.arguments.get("new_text"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            AdmittedToolAction::EditFile {
                raw_path,
                resolved_path,
                old_text,
                new_text,
            }
        }
        BoundaryClearedTool::ExecReadonlyPlan { plan, timeout_ms } => {
            AdmittedToolAction::ExecReadonlyPlan { plan, timeout_ms }
        }
        BoundaryClearedTool::ExecBashShell {
            command,
            seatbelt_profile,
            timeout_ms,
        } => AdmittedToolAction::ExecBashShell {
            command,
            seatbelt_profile,
            timeout_ms,
        },
        BoundaryClearedTool::ExecCodeIntel { cli_args } => {
            AdmittedToolAction::ExecCodeIntel { cli_args }
        }
    };

    let name = ctx.call.name.as_str();
    let model_purpose = arg_trimmed(&ctx.call, "purpose");
    let parsed_shell = parse_shell_tool_call(&ctx.call);
    let (category, title, sem_action) = if let Some(ref sh) = parsed_shell {
        (
            classify_shell_tool_category(sh).to_string(),
            model_purpose.unwrap_or(&sh.display_name).to_string(),
            Some(sh.display_command.clone()),
        )
    } else {
        (
            classify_tool_category(name).to_string(),
            model_purpose.unwrap_or(name).to_string(),
            if model_purpose.is_some() {
                Some(name.into())
            } else {
                None
            },
        )
    };

    Ok(AdmittedToolExecution::Execute {
        action,
        semantic_meta: AdmittedToolSemanticMeta {
            category,
            title,
            action: sem_action,
            parsed_shell,
        },
    })
}

/// Compile-time wired S5 tool sandbox & shell semantic planner (`S5ToolSandboxPlan`).
#[compile_chips(typed)]
pub fn s5_tool_sandbox_plan(
) -> impl CompositeChip<ToolSandboxContext, ToolSandboxRequest, AdmittedToolExecution> {
    StaticChain::bind_chips(
        "S5ToolSandboxPlan",
        "tool_sandbox_request",
        "admitted_tool_execution",
        [
            Chip::new(
                "ClassifyToolSurface",
                "tool_sandbox_request",
                "classified_tool_surface",
                Effect::Pure,
                classify_tool_surface,
            ),
            Chip::new(
                "AttributeReadonlyAndCapability",
                "classified_tool_surface",
                "capability_attributed_tool",
                Effect::Pure,
                attribute_readonly_and_capability,
            ),
            Chip::new(
                "EnforceWorkspaceAndSafetyBoundary",
                "capability_attributed_tool",
                "boundary_cleared_tool",
                Effect::Pure,
                enforce_workspace_and_safety_boundary,
            ),
            Chip::new(
                "SynthesizeToolExecutionPlan",
                "boundary_cleared_tool",
                "admitted_tool_execution",
                Effect::Pure,
                synthesize_tool_execution_plan,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::BlockedCapability;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn mk_call(name: &str, args: serde_json::Value) -> ToolCall {
        let arguments: BTreeMap<String, serde_json::Value> =
            serde_json::from_value(args).unwrap_or_default();
        ToolCall {
            call_id: "c-test".into(),
            name: name.into(),
            arguments,
        }
    }

    #[test]
    fn shell_refusal_precedence_table_covers_all_32_combinations_uniquely() {
        for ro in [false, true] {
            for ro_ok in [false, true] {
                for cap in [false, true] {
                    for safe in [false, true] {
                        for path in [false, true] {
                            let facts = ShellRefusalPrecedenceFacts {
                                is_readonly_mode: ro,
                                readonly_plan_admitted: ro_ok,
                                has_capability_rejection: cap,
                                has_safety_guard_hit: safe,
                                has_path_rejection: path,
                            };
                            let decision = evaluate_shell_refusal_precedence(facts)
                                .expect("unique match required for every boolean combination");
                            if ro && !ro_ok {
                                assert_eq!(decision, ShellGuardDecision::RefuseReadonlyMode);
                            } else if cap {
                                assert_eq!(decision, ShellGuardDecision::RefuseHumanCapability);
                            } else if safe {
                                assert_eq!(
                                    decision,
                                    ShellGuardDecision::RefuseDangerousSafetyGuard
                                );
                            } else if path {
                                assert_eq!(
                                    decision,
                                    ShellGuardDecision::RefuseWorkspacePathBoundary
                                );
                            } else if ro {
                                assert_eq!(decision, ShellGuardDecision::AllowReadonlyPlan);
                            } else {
                                assert_eq!(decision, ShellGuardDecision::AllowBashExecution);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn s5_tool_sandbox_plan_inspects_cleanly_and_preserves_capability_over_safety_guard() {
        let insp = s5_tool_sandbox_plan().inspect();
        assert_eq!(insp.graph.id, "S5ToolSandboxPlan");
        assert_eq!(
            insp.execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            [
                "ClassifyToolSurface",
                "AttributeReadonlyAndCapability",
                "EnforceWorkspaceAndSafetyBoundary",
                "SynthesizeToolExecutionPlan",
            ]
        );
        assert!(insp.execution.iter().all(|s| s.effect == Some(Effect::Pure)));
        pipeline_runtime::graph_topology(&insp.graph).unwrap();

        let tmpdir = std::env::temp_dir();
        let ws = tmpdir.join(format!("ha-s5-chip-ws-{}", uuid::Uuid::new_v4().simple()));
        let victim = tmpdir.join(format!("ha-s5-chip-vic-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&victim).unwrap();

        let sb = SandboxConfig {
            mode: SandboxMode::ReAuto,
            ..SandboxConfig::default()
        };
        let call = mk_call(
            "exec_command",
            json!({ "command": format!("rm -rf {}/*", victim.display()) }),
        );
        let ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
            &ws,
            std::fs::canonicalize(&ws).map(|p| p.display().to_string()).unwrap_or_else(|_| ws.display().to_string()),
            &sb,
            None,
            &call,
        );
        let planned = s5_tool_sandbox_plan()
            .run(&ctx, ToolSandboxRequest::default())
            .unwrap();
        let AdmittedToolExecution::ImmediateResult(res) = planned else {
            panic!("expected immediate refusal");
        };
        assert!(!res.ok);
        let sem = res.semantic.unwrap();
        assert!(sem.permission_blocked);
        assert_eq!(sem.blocked_capability, Some(BlockedCapability::BulkDelete));

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&victim);
    }

    #[test]
    fn os_seatbelt_enforcement_table_covers_all_64_combinations_uniquely() {
        for mask in 0u8..64 {
            let b = |bit: u8| (mask & (1 << bit)) != 0;
            let facts = OsSeatbeltEnforcementFacts {
                is_unrestricted_mode: b(0),
                has_restricted_write_dirs: b(1),
                has_readonly_protected_dirs: b(2),
                non_critical_writable_or_exempt: b(3),
                is_macos_host: b(4),
                macos_seatbelt_available: b(5),
            };
            let decision = evaluate_os_seatbelt_enforcement(facts)
                .expect("unique match required for every boolean combination");
            if facts.is_unrestricted_mode {
                assert_eq!(decision, OsSeatbeltEnforcementDecision::BypassUnrestricted);
            } else if !facts.macos_seatbelt_available {
                if facts.has_restricted_write_dirs
                    || facts.has_readonly_protected_dirs
                    || facts.is_macos_host
                {
                    assert_eq!(
                        decision,
                        OsSeatbeltEnforcementDecision::DenySeatbeltUnavailable
                    );
                } else {
                    assert_eq!(
                        decision,
                        OsSeatbeltEnforcementDecision::BypassNonMacosNoHardScope
                    );
                }
            } else if facts.has_restricted_write_dirs {
                assert_eq!(
                    decision,
                    OsSeatbeltEnforcementDecision::EnforceRestrictedWriteAllowlist
                );
            } else if facts.non_critical_writable_or_exempt {
                assert_eq!(decision, OsSeatbeltEnforcementDecision::EnforceLocksOnly);
            } else {
                assert_eq!(
                    decision,
                    OsSeatbeltEnforcementDecision::EnforceWorkspaceWriteAllowlist
                );
            }
        }
    }

    #[test]
    fn s5_tool_sandbox_plan_emits_seatbelt_for_default_modes_and_refuses_missing_seatbelt_on_macos() {
        let ws = PathBuf::from("/Volumes/extension/tmp/ha-s5-seatbelt-unit");
        let call = mk_call("exec_command", json!({ "command": "echo ok" }));

        for (mode, exempt, expected_fragment) in [
            (SandboxMode::WorkspaceWrite, false, "(deny file-write*)"),
            (SandboxMode::ReAuto, false, "(deny file-write*)"),
            (SandboxMode::Turbo, false, "(deny file-read*"),
            (SandboxMode::ReAuto, true, "(deny file-read*"),
        ] {
            let sb = SandboxConfig {
                mode,
                workspace_path_prompt_exempt: exempt,
                ..SandboxConfig::default()
            };
            let mut ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
                &ws,
                std::fs::canonicalize(&ws).map(|p| p.display().to_string()).unwrap_or_else(|_| ws.display().to_string()),
                &sb,
                None,
                &call,
            );
            ctx.is_macos_host = true;
            ctx.macos_seatbelt_available = true;
            let planned = s5_tool_sandbox_plan()
                .run(&ctx, ToolSandboxRequest::default())
                .unwrap();
            let AdmittedToolExecution::Execute { action, .. } = planned else {
                panic!("expected Execute for mode={mode:?} exempt={exempt}");
            };
            let AdmittedToolAction::ExecBashShell {
                seatbelt_profile: Some(profile),
                ..
            } = action
            else {
                panic!("default macOS mode={mode:?} must always emit Seatbelt profile");
            };
            assert!(
                profile.contains(expected_fragment),
                "profile for mode={mode:?} missing `{expected_fragment}`:\n{profile}"
            );
        }

        // Unrestricted bypasses Seatbelt
        let unrestricted_sb = SandboxConfig {
            mode: SandboxMode::Unrestricted,
            ..SandboxConfig::default()
        };
        let mut unrestricted_ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
            &ws,
            std::fs::canonicalize(&ws).map(|p| p.display().to_string()).unwrap_or_else(|_| ws.display().to_string()),
            &unrestricted_sb,
            None,
            &call,
        );
        unrestricted_ctx.is_macos_host = true;
        unrestricted_ctx.macos_seatbelt_available = false;
        let planned_unrestricted = s5_tool_sandbox_plan()
            .run(&unrestricted_ctx, ToolSandboxRequest::default())
            .unwrap();
        assert!(matches!(
            planned_unrestricted,
            AdmittedToolExecution::Execute {
                action: AdmittedToolAction::ExecBashShell {
                    seatbelt_profile: None,
                    ..
                },
                ..
            }
        ));

        // Unavailable sandbox-exec on macOS fails closed even with empty restricted/protected lists
        let default_sb = SandboxConfig::default();
        let mut missing_ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
            &ws,
            std::fs::canonicalize(&ws).map(|p| p.display().to_string()).unwrap_or_else(|_| ws.display().to_string()),
            &default_sb,
            None,
            &call,
        );
        missing_ctx.is_macos_host = true;
        missing_ctx.macos_seatbelt_available = false;
        let planned_denied = s5_tool_sandbox_plan()
            .run(&missing_ctx, ToolSandboxRequest::default())
            .unwrap();
        let AdmittedToolExecution::ImmediateResult(res) = planned_denied else {
            panic!("expected immediate denial when macOS sandbox-exec is unavailable");
        };
        assert!(!res.ok);
        assert!(res.output.contains("sandbox-exec"));
    }
}

#[cfg(test)]
mod tool_surface_contract_parity_tests {
    use super::TOOL_SURFACE_ROUTE_TABLE;
    use std::collections::BTreeSet;

    #[test]
    fn tool_surface_route_table_is_exact_bijection_with_workspace_tool_op_contracts() {
        let surface_names: BTreeSet<&str> = TOOL_SURFACE_ROUTE_TABLE
            .iter()
            .map(|r| r.wire_name)
            .collect();
        assert_eq!(
            surface_names.len(),
            TOOL_SURFACE_ROUTE_TABLE.len(),
            "TOOL_SURFACE_ROUTE_TABLE must contain zero duplicate wire names"
        );
        let mut contract_names: BTreeSet<&str> = ha_config::OPERATION_CONTRACT_TABLE
            .iter()
            .filter(|op| op.backend == ha_config::OpBackend::WorkspaceToolOp)
            .flat_map(|op| {
                std::iter::once(op.name).chain(op.aliases.iter().copied())
            })
            .collect();
        contract_names.extend(
            crate::pi_cli_op::PI_GUARD_TOOL_MAPPING_TABLE
                .iter()
                .map(|row| row.ha_wire_name),
        );
        assert_eq!(
            surface_names, contract_names,
            "TOOL_SURFACE_ROUTE_TABLE must stay 1:1 with OPERATION_CONTRACT_TABLE WorkspaceToolOp + PI_GUARD_TOOL_MAPPING_TABLE"
        );
    }
}

/// S5ToolBatchBudgetAndFileChangeChip: role budget denial planner (pure).
pub fn plan_role_budget_denials_pure(
    enforcement_hard: bool,
    max_tool_calls: usize,
    max_changed_files: usize,
    used_calls: usize,
    existing_paths: &[String],
    call_write_paths: &[Option<String>],
) -> (usize, Vec<(usize, String)>) {
    if !enforcement_hard {
        return (call_write_paths.len(), Vec::new());
    }
    let remaining = max_tool_calls.saturating_sub(used_calls);
    let consumed = call_write_paths.len().min(remaining);
    let mut changed: std::collections::BTreeSet<String> = existing_paths.iter().cloned().collect();
    let mut denials = Vec::new();
    for (idx, path_opt) in call_write_paths.iter().enumerate() {
        if idx >= remaining {
            denials.push((
                idx,
                format!(
                    "[role turn budget denied: max_tool_calls={} already consumed={}]",
                    max_tool_calls, used_calls
                ),
            ));
            continue;
        }
        if let Some(path) = path_opt {
            if !changed.contains(path) && changed.len() >= max_changed_files {
                denials.push((
                    idx,
                    format!(
                        "[role turn budget denied: max_changed_files={} reached for `{}`]",
                        max_changed_files, path
                    ),
                ));
                continue;
            }
            changed.insert(path.clone());
        }
    }
    (consumed, denials)
}

fn clip_chars_pure(text: &str, max_chars: usize, suffix: &str) -> (String, bool) {
    if text.chars().count() <= max_chars {
        return (text.to_string(), false);
    }
    let mut cut: String = text.chars().take(max_chars).collect();
    cut.push_str(suffix);
    (cut, true)
}

/// S5ToolBatchBudgetAndFileChangeChip: dedupe/prove/bound file changes for persistence.
pub fn bound_file_changes_for_persistence_pure(
    changes: &[ha_types::FileChangeRecord],
    max_changes: usize,
    with_diff: usize,
    max_diff_chars: usize,
) -> Vec<ha_types::FileChangeRecord> {
    if changes.is_empty() {
        return Vec::new();
    }
    let mut by_path: std::collections::BTreeMap<String, ha_types::FileChangeRecord> =
        std::collections::BTreeMap::new();
    let mut order = Vec::new();
    for rec in changes {
        if let Some(existing) = by_path.get_mut(&rec.path) {
            let proved_before = existing.byte_evidence.as_ref().is_some_and(|e| e.proves_change());
            let mut next = rec.clone();
            if proved_before && !next.byte_evidence.as_ref().is_some_and(|e| e.proves_change()) {
                next.byte_evidence = existing.byte_evidence.clone();
            }
            *existing = next;
        } else {
            order.push(rec.path.clone());
            by_path.insert(rec.path.clone(), rec.clone());
        }
    }
    let mut proving = Vec::new();
    let mut others = Vec::new();
    for path in order {
        if let Some(rec) = by_path.remove(&path) {
            if ha_types::file_changes_prove_delivery(
                std::slice::from_ref(&rec),
                ha_types::DeliveryPolicyVersion::Current,
            ) {
                proving.push(rec);
            } else {
                others.push(rec);
            }
        }
    }
    let mut out = Vec::with_capacity((proving.len() + others.len()).min(max_changes));
    for (idx, mut rec) in proving.into_iter().chain(others).take(max_changes).enumerate() {
        rec.diff = if idx < with_diff {
            rec.diff
                .as_deref()
                .map(|d| clip_chars_pure(d, max_diff_chars, "\n... (diff truncated)").0)
        } else {
            None
        };
        out.push(rec);
    }
    out
}
