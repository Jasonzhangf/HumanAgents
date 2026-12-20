use ha_types::{FileChangeRecord, SandboxConfig, SandboxMode};
use std::fs;
use std::path::{Path, PathBuf};

mod tables;
mod path_utils;
mod write_scope;
mod seatbelt;
mod bulk_delete;
mod workspace_guard;
mod worktree_diff;

pub use seatbelt::{
    lookup_seatbelt_profile_policy, SeatbeltDeviceWriteRule, SeatbeltPathMatcher,
    SeatbeltProfileMode, SeatbeltProfilePolicyRule, SeatbeltWriteBasePolicy,
    SEATBELT_DEVICE_WRITE_RULE_TABLE, SEATBELT_PROFILE_POLICY_TABLE,
};
pub use write_scope::writable_roots;
pub use bulk_delete::detect_bulk_delete_shell_command_for_sandbox;
pub use workspace_guard::{extract_outside_workspace_path, ShellGuardRejection};
pub use worktree_diff::{build_line_diff, discover_linked_git_worktree_roots};
pub(crate) use seatbelt::build_macos_seatbelt_profile;
pub(crate) use path_utils::{canonicalize_or_normalize, path_starts_with_root};
pub(crate) use write_scope::{resolve_write_scope, ResolvedWriteScope};
pub(crate) use workspace_guard::check_workspace_boundary;
pub(crate) use bulk_delete::check_shell_command_workspace_paths;
pub(crate) use worktree_diff::text_diff;

#[cfg(test)]
mod tests;
