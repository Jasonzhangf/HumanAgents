//! Runtime orchestration for the on-demand PRoot + Alpine Linux Android sandbox.
//!
//! Single-owner state files under `<data_root>`:
//! - `android-storage-policy.json` (shared SSOT with M1 storage PDP)
//! - `proot-sandbox.json` (written by Android `PRootSandboxManager.kt` or `POST /api/android/sandbox/toggle`)
//! - `bin/proot-sh` (wrapper script invoked via `-c <cmd>` when sandbox is installed & enabled)

use crate::KernelRuntime;
use ha_operators::android_storage_policy_op::{
    evaluate_android_storage_access, evaluate_sandbox_exec_policy, project_sandbox_status,
    validate_android_storage_policy_config, AndroidStoragePolicyConfig, PRootSandboxStateFile,
    PRootSandboxStatus, SandboxExecDecision, SandboxShellMode, StorageAccessKind,
    StorageDecision, ANDROID_STORAGE_POLICY_FILENAME, PROOT_SANDBOX_STATE_FILENAME,
    PROOT_WRAPPER_REL_PATH,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Instant;

const SANDBOX_EXEC_MAX_OUTPUT_BYTES: usize = 64 * 1024;
const SANDBOX_EXEC_DEFAULT_TIMEOUT_SECS: u64 = 30;
const SANDBOX_EXEC_MAX_TIMEOUT_SECS: u64 = 120;

fn truncate_utf8_capped(raw: &str, max_bytes: usize) -> (String, bool) {
    if raw.len() <= max_bytes {
        return (raw.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    (raw[..end].to_string(), true)
}

fn load_android_storage_policy(data_root: &Path) -> Result<AndroidStoragePolicyConfig, String> {
    let path = data_root.join(ANDROID_STORAGE_POLICY_FILENAME);
    match std::fs::read_to_string(&path) {
        Ok(raw) => {
            let parsed = serde_json::from_str::<AndroidStoragePolicyConfig>(&raw)
                .map_err(|e| format!("failed to parse {}: {e}", path.display()))?;
            validate_android_storage_policy_config(&parsed)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok(AndroidStoragePolicyConfig::default())
        }
        Err(err) => Err(format!("failed to read {}: {err}", path.display())),
    }
}

fn load_proot_sandbox_state(data_root: &Path) -> Result<PRootSandboxStateFile, String> {
    let path = data_root.join(PROOT_SANDBOX_STATE_FILENAME);
    match std::fs::read_to_string(&path) {
        Ok(raw) => serde_json::from_str::<PRootSandboxStateFile>(&raw)
            .map_err(|e| format!("failed to parse {}: {e}", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok(PRootSandboxStateFile::default())
        }
        Err(err) => Err(format!("failed to read {}: {err}", path.display())),
    }
}

fn save_proot_sandbox_state(data_root: &Path, state: &PRootSandboxStateFile) -> Result<(), String> {
    let path = data_root.join(PROOT_SANDBOX_STATE_FILENAME);
    let body = serde_json::to_string_pretty(state)
        .map_err(|e| format!("failed to serialize sandbox state: {e}"))?;
    ha_types::atomic_write_str(&path, &body)
        .map_err(|e| format!("failed to write {}: {e}", path.display()))
}

fn resolve_wrapper_path(data_root: &Path, state: &PRootSandboxStateFile) -> PathBuf {
    let raw = state.wrapper_path.trim();
    if raw.is_empty() {
        data_root.join(PROOT_WRAPPER_REL_PATH)
    } else {
        PathBuf::from(raw)
    }
}

fn best_effort_canonicalize_target(path: &Path) -> Option<PathBuf> {
    if path.exists() {
        return std::fs::canonicalize(path).ok();
    }
    let parent = path.parent()?;
    let file_name = path.file_name()?;
    let canon_parent = std::fs::canonicalize(parent).ok()?;
    Some(canon_parent.join(file_name))
}

impl KernelRuntime {
    pub fn proot_sandbox_status(&self) -> Result<PRootSandboxStatus, String> {
        let data_root = self.data_root();
        let policy = load_android_storage_policy(data_root)?;
        let state = load_proot_sandbox_state(data_root)?;
        let wrapper = resolve_wrapper_path(data_root, &state);
        Ok(project_sandbox_status(
            data_root,
            &policy,
            &state,
            wrapper.is_file(),
        ))
    }

    pub fn proot_sandbox_toggle(&self, enabled: bool) -> Result<PRootSandboxStatus, String> {
        let data_root = self.data_root();
        let policy = load_android_storage_policy(data_root)?;
        let mut state = load_proot_sandbox_state(data_root)?;
        let wrapper = resolve_wrapper_path(data_root, &state);
        if enabled && !state.installed {
            return Err("PRoot Alpine sandbox is not installed yet".to_string());
        }
        if enabled && !wrapper.is_file() {
            return Err(format!(
                "PRoot wrapper script missing at {}",
                wrapper.display()
            ));
        }
        state.enabled = enabled;
        state.updated_at = chrono::Utc::now().timestamp_millis();
        if enabled {
            state.last_error.clear();
        }
        save_proot_sandbox_state(data_root, &state)?;
        let status = project_sandbox_status(data_root, &policy, &state, wrapper.is_file());
        self.broadcast_update("android.sandbox.updated", json!({ "status": status }));
        Ok(status)
    }

    pub async fn proot_sandbox_exec(
        &self,
        raw_cmd: &str,
        cwd: Option<&str>,
        write_paths: &[String],
        require_proot: bool,
        timeout_secs: Option<u64>,
    ) -> (u16, Value) {
        let data_root = self.data_root().to_path_buf();
        let policy = match load_android_storage_policy(&data_root) {
            Ok(p) => p,
            Err(err) => {
                return (
                    500,
                    json!({ "ok": false, "error": err, "code": "storage_policy_load_failed" }),
                );
            }
        };
        let state = match load_proot_sandbox_state(&data_root) {
            Ok(s) => s,
            Err(err) => {
                return (
                    500,
                    json!({ "ok": false, "error": err, "code": "sandbox_state_load_failed" }),
                );
            }
        };

        let wrapper_path = resolve_wrapper_path(&data_root, &state);
        let wrapper_exists = wrapper_path.is_file();
        let cmd = raw_cmd.trim();
        let is_dangerous = ha_operators::tool_ops::detect_dangerous_shell_command(cmd).is_some();

        let canonical_write_pairs: Vec<(PathBuf, Option<PathBuf>)> = write_paths
            .iter()
            .map(|raw| {
                let p = PathBuf::from(raw.trim());
                let canon = best_effort_canonicalize_target(&p);
                (p, canon)
            })
            .collect();
        let write_refs: Vec<(&Path, Option<&Path>)> = canonical_write_pairs
            .iter()
            .map(|(p, c)| (p.as_path(), c.as_deref()))
            .collect();

        if let Some(raw_cwd) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
            let cwd_path = Path::new(raw_cwd);
            let cwd_canon = best_effort_canonicalize_target(cwd_path);
            if let StorageDecision::Deny { reason } = evaluate_android_storage_access(
                &data_root,
                &policy,
                cwd_path,
                cwd_canon.as_deref(),
                StorageAccessKind::Read,
            ) {
                return (
                    403,
                    json!({
                        "ok": false,
                        "error": format!("cwd denied by Android storage policy: {reason}"),
                        "blockedReason": reason,
                    }),
                );
            }
        }

        let decision = evaluate_sandbox_exec_policy(
            &data_root,
            &policy,
            cmd,
            is_dangerous,
            &write_refs,
            state.installed,
            state.enabled,
            wrapper_exists,
            require_proot,
        );

        let (shell_mode, policy_reason) = match decision {
            SandboxExecDecision::Allow { shell_mode, reason } => (shell_mode, reason),
            SandboxExecDecision::Deny {
                reason,
                denied_path,
            } => {
                let status = if reason == "proot_not_active" { 409 } else { 403 };
                return (
                    status,
                    json!({
                        "ok": false,
                        "error": match denied_path.as_deref() {
                            Some(p) => format!("sandbox command blocked ({reason}): {p}"),
                            None => format!("sandbox command blocked ({reason})"),
                        },
                        "blockedReason": reason,
                        "deniedPath": denied_path,
                    }),
                );
            }
        };

        let bounded_timeout = timeout_secs
            .unwrap_or(SANDBOX_EXEC_DEFAULT_TIMEOUT_SECS)
            .clamp(1, SANDBOX_EXEC_MAX_TIMEOUT_SECS);
        let t0 = Instant::now();

        let spawn_res = match shell_mode {
            SandboxShellMode::Proot => {
                let mut c = tokio::process::Command::new(&wrapper_path);
                c.arg("-c")
                    .arg(cmd)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .stdin(Stdio::null())
                    .kill_on_drop(true);
                if let Some(raw_cwd) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
                    let cwd_path = Path::new(raw_cwd);
                    if cwd_path.is_dir() {
                        c.current_dir(cwd_path);
                    }
                }
                c.spawn().map_err(|e| {
                    format!(
                        "failed to spawn PRoot wrapper `{}`: {e}",
                        wrapper_path.display()
                    )
                })
            }
            SandboxShellMode::SystemSh => {
                let mut req = crate::platform::ShellRequest::new(cmd);
                req.kill_on_drop = true;
                if let Some(raw_cwd) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
                    let cwd_path = Path::new(raw_cwd);
                    if cwd_path.is_dir() {
                        req.cwd = Some(cwd_path.to_path_buf());
                    }
                }
                crate::platform::spawn_shell(&req)
                    .map_err(|e| format!("failed to spawn system shell: {e}"))
            }
        };

        let mut child = match spawn_res {
            Ok(ch) => ch,
            Err(err) => {
                return (
                    500,
                    json!({
                        "ok": false,
                        "shellMode": shell_mode.as_str(),
                        "policyReason": policy_reason,
                        "error": err,
                    }),
                );
            }
        };

        let pid = child.id();
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let cap = SANDBOX_EXEC_MAX_OUTPUT_BYTES.saturating_add(1) as u64;

        let stdout_task = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut buf = Vec::new();
            if let Some(pipe) = stdout_pipe {
                if let Err(err) = pipe.take(cap).read_to_end(&mut buf).await {
                    eprintln!("[ha-runtime][sandbox-exec] stdout read error: {err}");
                }
            }
            buf
        });
        let stderr_task = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut buf = Vec::new();
            if let Some(pipe) = stderr_pipe {
                if let Err(err) = pipe.take(cap).read_to_end(&mut buf).await {
                    eprintln!("[ha-runtime][sandbox-exec] stderr read error: {err}");
                }
            }
            buf
        });

        let wait_res = tokio::time::timeout(
            std::time::Duration::from_secs(bounded_timeout),
            child.wait(),
        )
        .await;

        let (timed_out, exit_code) = match wait_res {
            Ok(Ok(status)) => (false, status.code()),
            Ok(Err(e)) => {
                return (
                    500,
                    json!({
                        "ok": false,
                        "shellMode": shell_mode.as_str(),
                        "error": format!("sandbox exec wait failed: {e}"),
                    }),
                );
            }
            Err(_) => {
                if let Some(p) = pid {
                    if let Err(err) = crate::platform::kill_process_tree(p) {
                        eprintln!("[ha-runtime][sandbox-exec] kill_process_tree({p}) failed: {err}");
                    }
                }
                if let Err(err) = child.start_kill() {
                    eprintln!("[ha-runtime][sandbox-exec] start_kill failed: {err}");
                }
                (true, Some(124))
            }
        };

        let stdout_bytes = tokio::time::timeout(std::time::Duration::from_secs(2), stdout_task)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        let stderr_bytes = tokio::time::timeout(std::time::Duration::from_secs(2), stderr_task)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();

        let (stdout_capped, stdout_truncated) =
            truncate_utf8_capped(&String::from_utf8_lossy(&stdout_bytes), SANDBOX_EXEC_MAX_OUTPUT_BYTES);
        let (stderr_capped, stderr_truncated) =
            truncate_utf8_capped(&String::from_utf8_lossy(&stderr_bytes), SANDBOX_EXEC_MAX_OUTPUT_BYTES);

        let mut secrets: Vec<String> = Vec::new();
        if let Some(auth) = self.load_standalone_zterm_auth() {
            secrets.push(auth.access_token);
        }
        if let Some(rt) = self.load_scoped_zterm_runtime() {
            secrets.push(rt.local_token);
        }
        if let Some(cs) = self.resolve_cluster_secret() {
            secrets.push(cs);
        }
        let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let stdout =
            ha_operators::vault_op::redact_secrets_from_output(&stdout_capped, &secret_refs);
        let stderr =
            ha_operators::vault_op::redact_secrets_from_output(&stderr_capped, &secret_refs);

        (
            200,
            json!({
                "ok": !timed_out && exit_code == Some(0),
                "shellMode": shell_mode.as_str(),
                "fallback": shell_mode == SandboxShellMode::SystemSh,
                "policyReason": policy_reason,
                "command": cmd,
                "exitCode": exit_code,
                "timedOut": timed_out,
                "durationMs": t0.elapsed().as_millis() as u64,
                "stdout": stdout,
                "stderr": stderr,
                "stdoutTruncated": stdout_truncated,
                "stderrTruncated": stderr_truncated,
            }),
        )
    }
}
