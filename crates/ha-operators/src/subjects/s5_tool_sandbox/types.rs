// @chip:circuit-pure
use super::*;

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
    pub(crate) fn into_tool_result(self, call: &ToolCall) -> ToolResult {
        let fail = || {
            let Self::Fail(msg) = &self else {
                return None;
            };
            Some(fail_result(call, msg))
        };
        let denied = || {
            let Self::Denied(msg) = &self else {
                return None;
            };
            Some(denied_result(call, msg))
        };
        let capability = || {
            let Self::Capability(rej) = &self else {
                return None;
            };
            Some(fail_result_with_capability(call, rej))
        };
        fail()
            .or_else(denied)
            .or_else(capability)
            .expect("RejectionOutcome has exactly one variant")
    }
}

/// Port 1 (`classified_tool_surface`): parsed tool surface & validated required arguments.
#[derive(Debug, Clone)]
pub enum ClassifiedToolSurface {
    Rejected(RejectionOutcome),
    ReadFile { raw_path: String },
    WriteFile { raw_path: String },
    EditFile { raw_path: String },
    ExecShell { command: String, timeout_ms: u64 },
    CodeIntel { cli_args: Vec<String>, stdin_json: Option<String> },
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
        stdin_json: Option<String>,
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
        stdin_json: Option<String>,
        seatbelt_profile: Option<String>,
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
        stdin_json: Option<String>,
        seatbelt_profile: Option<String>,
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
