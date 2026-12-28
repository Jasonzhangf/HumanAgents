//! Owns runtime workspace and project registry management and settings persistence.
//! `registry` loads and projects registry state; `sync` handles project synchronization.
//! Bridges runtime state to files under the configured data root; configuration parsing
//! remains in `ha-config` and journal-backed task state remains in `ha-store`.
use crate::{KernelRuntime, ProjectNode, WorkspaceNode, WorkspaceRegistry};
use ha_config::KernelRuntimeConfig;
use ha_types::{
    AgentRuntimeStatus, KernelError, ProjectConcurrencyConfig, SandboxMode,
    DEFAULT_GLOBAL_PROJECT_ID,
};


mod registry;
mod sync;
pub use sync::{EnqueuePromptRequest, ProjectAutomationPatch};

#[derive(Debug, Clone)]
pub struct EffectivePermissionView {
    pub sandbox_mode: ha_types::SandboxMode,
    pub turbo_outside_workspace_write_allowed: bool,
    pub role_sandbox_unrestricted: bool,
    pub write_scope_extends_sandbox: bool,
    pub primary_path: Option<String>,
    pub registered_allowed_paths: Vec<String>,
    pub linked_git_worktrees: Vec<String>,
    pub effective_allowed_paths: Vec<String>,
    pub effective_sandbox: ha_types::SandboxConfig,
}
pub(crate) use registry::{
    load_or_init_workspaces, load_queued_prompts, load_runtime_settings_doc, write_file_atomic,
};

pub use sync::EffectivePermissionInput;
