use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use tokio::process::{Child, Command};

use super::{PlatformAdapter, PlatformError, PlatformResult, ShellRequest};

pub struct WindowsAdapter;

impl PlatformAdapter for WindowsAdapter {
    fn normalize_path(&self, raw: &Path) -> PlatformResult<PathBuf> {
        let path = if raw.exists() {
            raw.canonicalize()?
        } else {
            raw.to_path_buf()
        };
        // Strip Windows `\\?\` extended-length prefix so string comparisons & external CLIs stay consistent.
        let s = path.to_string_lossy();
        let cleaned = s.strip_prefix(r"\\?\").unwrap_or(&s);
        Ok(PathBuf::from(cleaned.replace('\\', "/")))
    }

    fn spawn_shell(&self, req: &ShellRequest) -> PlatformResult<Child> {
        let (_, shell_path) = self.default_shell();
        let mut cmd = Command::new(shell_path);

        let wrapped = if req.force_utf8 {
            format!("chcp 65001 >nul && {}", req.command)
        } else {
            req.command.clone()
        };

        cmd.arg("/C")
            .arg(wrapped)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null())
            .kill_on_drop(req.kill_on_drop);

        if let Some(cwd) = &req.cwd {
            cmd.current_dir(cwd);
        }
        if !req.env.is_empty() {
            cmd.envs(&req.env);
        }

        // CREATE_NO_WINDOW (0x08000000): suppress console popup windows on Windows.
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);

        Ok(cmd.spawn()?)
    }

    fn kill_process_tree(&self, pid: u32) -> PlatformResult<()> {
        let status = StdCommand::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| PlatformError::Process(format!("taskkill failed: {e}")))?;

        // Exit code 128 indicates the target PID is already gone (idempotent success).
        if !status.success() && status.code() != Some(128) {
            return Err(PlatformError::Process(format!(
                "taskkill /T /PID {pid} exited with {status}"
            )));
        }
        Ok(())
    }

    fn default_shell(&self) -> (&'static str, PathBuf) {
        ("cmd", PathBuf::from("cmd.exe"))
    }

    fn total_memory_mb(&self) -> u64 {
        8_192
    }
}
