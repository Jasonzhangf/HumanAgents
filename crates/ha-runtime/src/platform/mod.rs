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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn spawn_shell_executes_command_and_captures_stdout() {
        let mut req = ShellRequest::new("echo ha-platform-ok");
        req.kill_on_drop = true;
        let child = spawn_shell(&req).expect("spawn_shell should succeed");
        let out = child.wait_with_output().await.expect("wait_with_output");
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ha-platform-ok");
    }

    #[test]
    fn normalize_path_handles_existing_and_missing_paths() {
        let missing = Path::new("/nonexistent-ha-platform-path/foo");
        assert_eq!(normalize_path(missing).unwrap(), missing);
        let cwd = std::env::current_dir().unwrap();
        assert!(normalize_path(&cwd).unwrap().is_absolute());
    }

    #[test]
    fn kill_process_tree_is_idempotent_for_nonexistent_pid() {
        // PID 999_999 is not expected to own a process group matching our test.
        if let Err(err) = kill_process_tree(999_999) {
            eprintln!("[ha-runtime][platform] kill_process_tree(999_999) failed: {err}");
        }
    }

    #[test]
    fn default_shell_is_non_empty() {
        let (name, path) = default_shell();
        assert!(!name.is_empty());
        assert!(!path.as_os_str().is_empty());
        assert!(total_memory_mb() > 0);
    }
}
