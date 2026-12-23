//! Unified cross-platform adapter (macOS / Linux / Windows).
//!
//! Isolates OS-specific path normalization, shell invocation, and process-tree
//! termination behind four primitives so upper runtime orchestration stays free
//! of scattered `#[cfg(target_os = "...")]` branches.

pub mod types;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use std::path::{Path, PathBuf};
use tokio::process::Child;
pub use types::*;

/// Core cross-platform contract exposed to runtime orchestration and tools.
pub trait PlatformAdapter: Send + Sync {
    /// 1. Normalize path separators, drive-letter casing, and symlink boundaries.
    fn normalize_path(&self, raw: &Path) -> PlatformResult<PathBuf>;

    /// 2. Spawn the platform shell (`sh -c` / `cmd /C`) with process-group / no-window setup.
    fn spawn_shell(&self, req: &ShellRequest) -> PlatformResult<Child>;

    /// 3. Terminate target PID and its entire descendant process tree.
    fn kill_process_tree(&self, pid: u32) -> PlatformResult<()>;

    /// 4. Return the platform default shell name and executable path.
    fn default_shell(&self) -> (&'static str, PathBuf);

    /// 5. Return total physical host memory in MiB without spawning subprocesses.
    fn total_memory_mb(&self) -> u64;
}

/// Returns the singleton adapter for the current compilation target.
pub fn current() -> &'static dyn PlatformAdapter {
    #[cfg(unix)]
    {
        &unix::UnixAdapter
    }
    #[cfg(windows)]
    {
        &windows::WindowsAdapter
    }
}

pub fn normalize_path(raw: &Path) -> PlatformResult<PathBuf> {
    current().normalize_path(raw)
}

pub fn spawn_shell(req: &ShellRequest) -> PlatformResult<Child> {
    current().spawn_shell(req)
}

pub fn kill_process_tree(pid: u32) -> PlatformResult<()> {
    current().kill_process_tree(pid)
}

pub fn default_shell() -> (&'static str, PathBuf) {
    current().default_shell()
}

pub fn total_memory_mb() -> u64 {
    current().total_memory_mb()
}

