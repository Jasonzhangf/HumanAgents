//! S5 Tool Sandbox & Shell Semantic Execution Planner (`S5ToolSandboxPlan`).
//!
//! Pure, zero-async `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuit
//! separating all filesystem/shell/code-intel admission, read-only `argv` planning, human-only
//! capability attribution (`BlockedCapability::BulkDelete`), workspace path sandboxing, safety
//! guards, and macOS Seatbelt profile generation from the thin host I/O executor.
//!
//! Pipeline topology (`S5ToolSandboxPlan`):
//! `ClassifyToolSurface -> AttributeReadonlyAndCapability -> EnforceWorkspaceAndSafetyBoundary -> SynthesizeToolExecutionPlan`

pub mod tool_action_tables;


use crate::tool_ops::{
    classify_shell_tool_category, detect_dangerous_file_write_with_workspace,
    detect_dangerous_shell_command_with_config, parse_shell_tool_call, plan_readonly_exec,
    ReadonlyExecPlan, ShellGuardRejection, DEFAULT_SHELL_TIMEOUT_MS,
};
use crate::tool_ops::fs_sandbox::{
    build_code_intel_seatbelt_profile, build_macos_seatbelt_profile,
    check_shell_command_workspace_paths, check_workspace_boundary,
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

pub mod policy;
pub mod types;
pub mod surface;
pub mod boundary;
pub mod chip;

pub use policy::*;
pub use types::*;
pub use chip::*;
pub(crate) use surface::*;
pub(crate) use boundary::*;


