//! Executes filesystem, shell, and code-intelligence tools within a supplied ToolContext.
//! Admission, ReadOnly literal `argv` planning, capability attribution, workspace path sandboxing,
//! and OS Seatbelt profile synthesis run through the pure `S5ToolSandboxPlan` `CompositeChip`;
//! this module acts purely as the thin host I/O actuator for `AdmittedToolExecution`.
pub mod fs_batch;
pub(crate) mod fs_sandbox;
pub(crate) mod readonly_plan;
mod registry;
mod safety_guard;
pub(crate) mod shell_semantic;
pub mod shell_snapshot;
pub mod tool_error_hints;
pub mod vdag_op;
mod tool_output_inline_limit;
pub use fs_batch::{execute_fs_native_batch_tool, is_fs_native_batch_tool};
pub use tool_error_hints::{
    format_read_text_io_error, format_shell_command_failure, shell_missing_tool_hint,
};

use crate::subjects::s5_tool_sandbox::{
    s5_tool_sandbox_plan, AdmittedToolAction, AdmittedToolExecution, ToolSandboxContext,
    ToolSandboxRequest,
};
pub use fs_sandbox::{
    build_line_diff,
    detect_bulk_delete_shell_command_for_sandbox, discover_linked_git_worktree_roots,
    extract_outside_workspace_path, resolve_git_main_repo_root, writable_roots,
    ShellGuardRejection,
};
use ha_types::{FileChangeRecord, SandboxConfig, ToolCall, ToolResult};
use pipeline_runtime::ontology::CompositeChip;
pub use readonly_plan::{plan_readonly_exec, run_readonly_plan, ReadonlyExecPlan};
pub use registry::{
    core_tool_definitions_for_mask, core_tool_definitions_for_mask_with_ceo,
    core_tool_definitions_for_role, core_tool_definitions_slice,
    is_permission_block_error, is_pure_readonly_tool,
};
pub use safety_guard::{
    detect_dangerous_file_write, detect_dangerous_file_write_with_workspace,
    detect_dangerous_shell_command, detect_dangerous_shell_command_with_config,
    validate_safety_guard_config,
};
pub(crate) use shell_semantic::denied_result;
use shell_semantic::fail_result;
pub use shell_semantic::{
    classify_shell_tool_category, export_shell_grammar_schema_json, is_shell_wrapper_tool,
    parse_shell_command, parse_shell_tool_call, SHELL_SETUP_BUILTINS, SHELL_SUBCOMMAND_CLI_TABLE,
    SHELL_WRAPPER_TOOLS,
};
pub use shell_snapshot::validate_write_scope;
use std::{fs, path::Path, time::Duration};
use tokio::{process::Command, sync::watch};

pub struct ToolContext<'a> {
    pub task_id: &'a str,
    pub agent_key: Option<&'a str>,
    pub workspace_root: &'a Path,
    pub logs_root: Option<&'a Path>,
    pub sandbox: &'a SandboxConfig,
    pub is_runtime_data_root: bool,
    pub android_storage_policy: Option<(&'a Path, &'a crate::android_storage_policy_op::AndroidStoragePolicyConfig)>,
}

/// Loads `<data_root>/android-storage-policy.json` on Android or whenever the file exists.
/// On Android, a missing file activates the Fail-Closed default policy (external storage
/// read-only, `/Android/data` & `/Android/obb` denied). On non-Android hosts without the
/// file, returns `Ok(None)` so desktop workflows stay unchanged.
pub fn load_android_storage_policy_if_active(
    data_root: &Path,
) -> Result<Option<crate::android_storage_policy_op::AndroidStoragePolicyConfig>, String> {
    let path = data_root.join(crate::android_storage_policy_op::ANDROID_STORAGE_POLICY_FILENAME);
    match fs::read_to_string(&path) {
        Ok(raw) => serde_json::from_str(&raw)
            .map(Some)
            .map_err(|e| format!("failed to parse {}: {e}", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if cfg!(target_os = "android") {
                Ok(Some(
                    crate::android_storage_policy_op::AndroidStoragePolicyConfig::default(),
                ))
            } else {
                Ok(None)
            }
        }
        Err(err) => Err(format!("failed to read {}: {err}", path.display())),
    }
}

pub(super) fn check_android_storage_access(
    ctx: &ToolContext<'_>,
    call: &ToolCall,
    raw_path: &Path,
    resolved_path: &Path,
    access: crate::android_storage_policy_op::StorageAccessKind,
) -> Result<(), ToolResult> {
    let Some((data_root, policy)) = ctx.android_storage_policy else {
        return Ok(());
    };
    let data_root_eff = fs_sandbox::canonicalize_or_normalize(data_root);
    let canonical = fs_sandbox::canonicalize_or_normalize(resolved_path);
    let requested = if raw_path.is_absolute()
        || raw_path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        raw_path
    } else {
        resolved_path
    };
    let has_parent_dir = requested
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir));
    let req_eff = if !has_parent_dir {
        if let Ok(rel) = requested.strip_prefix(data_root) {
            data_root_eff.join(rel)
        } else {
            requested.to_path_buf()
        }
    } else {
        requested.to_path_buf()
    };
    match crate::android_storage_policy_op::evaluate_android_storage_access(
        &data_root_eff,
        policy,
        &req_eff,
        Some(&canonical),
        access,
    ) {
        crate::android_storage_policy_op::StorageDecision::Allow => Ok(()),
        crate::android_storage_policy_op::StorageDecision::Deny { reason } => Err(denied_result(
            call,
            &format!(
                "android storage policy denied {:?} access to {}: {reason}",
                access,
                resolved_path.display()
            ),
        )),
    }
}

/// Checks Android storage policy read access for an already sandbox-admitted path.
pub fn check_android_read_access(
    ctx: &ToolContext<'_>,
    call: &ToolCall,
    raw_path: &Path,
    resolved_path: &Path,
) -> Result<(), ToolResult> {
    check_android_storage_access(
        ctx,
        call,
        raw_path,
        resolved_path,
        crate::android_storage_policy_op::StorageAccessKind::Read,
    )
}

/// Enforces the single-source-of-truth workspace read boundary (blocks sensitive credential
/// paths such as `~/.ssh`, `~/.aws`, `~/.gnupg` while allowing authorized evidence directories).
pub fn check_read_path_boundary(
    workspace_root: &Path,
    raw_path: &str,
    sandbox: &SandboxConfig,
) -> Result<std::path::PathBuf, String> {
    fs_sandbox::check_workspace_boundary(workspace_root, raw_path, sandbox, false)
}

#[cfg(any(target_os = "android", test))]
fn resolve_android_exec_shell_live(
    data_root: Option<&Path>,
    proot_shell_env: Option<&std::ffi::OsStr>,
) -> Option<std::path::PathBuf> {
    if let Some(root) = data_root {
        let state_path = root.join(crate::android_storage_policy_op::PROOT_SANDBOX_STATE_FILENAME);
        if let Ok(raw) = fs::read_to_string(&state_path) {
            if let Ok(state) = serde_json::from_str::<crate::android_storage_policy_op::PRootSandboxStateFile>(&raw) {
                if state.installed && state.enabled {
                    let wrapper = if state.wrapper_path.trim().is_empty() {
                        root.join(crate::android_storage_policy_op::PROOT_WRAPPER_REL_PATH)
                    } else {
                        std::path::PathBuf::from(state.wrapper_path.trim())
                    };
                    if wrapper.is_file() {
                        return Some(wrapper);
                    }
                } else {
                    return None;
                }
            }
        }
    }
    let raw = proot_shell_env?;
    if raw.is_empty() {
        return None;
    }
    let candidate = std::path::PathBuf::from(raw);
    candidate.is_file().then_some(candidate)
}

#[cfg(any(target_os = "android", test))]
fn translate_android_proot_guest_cwd(cwd: &Path, data_root: Option<&Path>) -> Option<String> {
    if let Some(root) = data_root {
        if let Ok(rel) = cwd.strip_prefix(root) {
            let s = rel.to_string_lossy();
            let s = s.trim_start_matches('/');
            return Some(if s.is_empty() {
                "/workspace".to_string()
            } else {
                format!("/workspace/{s}")
            });
        }
    }
    let cwd_str = cwd.to_string_lossy();
    for prefix in ["/storage/emulated/0", "/sdcard"] {
        if cwd_str == prefix {
            return Some("/mnt/sdcard".to_string());
        }
        if let Some(rest) = cwd_str.strip_prefix(prefix).and_then(|r| r.strip_prefix('/')) {
            return Some(format!("/mnt/sdcard/{rest}"));
        }
    }
    None
}

pub fn build_exec_shell_command(command: &str, seatbelt_profile: Option<&str>) -> Command {
    build_exec_shell_command_with_context(command, seatbelt_profile, None, None)
}

pub fn build_exec_shell_command_with_context(
    command: &str,
    seatbelt_profile: Option<&str>,
    _android_data_root: Option<&Path>,
    _cwd: Option<&Path>,
) -> Command {
    #[cfg(target_os = "android")]
    {
        let _seatbelt_profile = seatbelt_profile;
        let mut sh_cmd = Command::new("/system/bin/sh");
        if let Some(wrapper) = resolve_android_exec_shell_live(
            _android_data_root,
            std::env::var_os("HA_PROOT_SHELL").as_deref(),
        ) {
            sh_cmd.arg(wrapper).arg("-c").arg(command);
            if let Some(guest_cwd) = _cwd.and_then(|c| translate_android_proot_guest_cwd(c, _android_data_root)) {
                sh_cmd.env("HA_PROOT_GUEST_CWD", guest_cwd);
            }
        } else {
            sh_cmd.arg("-c").arg(command);
        }
        sh_cmd
    }
    #[cfg(not(target_os = "android"))]
    {
        if let Some(profile) = seatbelt_profile {
            let mut sb_cmd = Command::new("/usr/bin/sandbox-exec");
            sb_cmd
                .arg("-p")
                .arg(profile)
                .arg("/bin/bash")
                .arg("-lc")
                .arg(command);
            sb_cmd
        } else {
            let mut bash_cmd = Command::new("/bin/bash");
            bash_cmd.arg("-lc").arg(command);
            bash_cmd
        }
    }
}

pub(super) fn arg_str<'a>(call: &'a ToolCall, key: &str) -> Option<&'a str> {
    call.arguments
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub const DEFAULT_SHELL_TIMEOUT_MS: u64 = 180_000;
pub const MAX_SHELL_PIPE_CAPTURE_BYTES: usize = 4 * 1024 * 1024;
pub use tool_output_inline_limit::{
    evaluate_tool_output_spill_policy, tool_output_inline_char_limit, ToolOutputInlineLimitRule,
    ToolOutputLimitMatch, ToolOutputSpillPolicyRule, ToolSpillDisposition,
    DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT, HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    TOOL_OUTPUT_INLINE_LIMIT_TABLE, TOOL_OUTPUT_SPILL_POLICY_TABLE,
};


async fn read_pipe_bounded<R: tokio::io::AsyncRead + Unpin>(
    pipe: Option<R>,
    limit: usize,
) -> Result<Vec<u8>, String> {
    use tokio::io::AsyncReadExt;
    let Some(mut pipe) = pipe else {
        return Ok(Vec::new());
    };
    let mut captured = Vec::new();
    let mut scratch = vec![0u8; 64 * 1024];
    let mut discarded: usize = 0;
    loop {
        let n = pipe.read(&mut scratch).await.map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        if captured.len() < limit {
            let take = (limit - captured.len()).min(n);
            captured.extend_from_slice(&scratch[..take]);
            discarded = discarded.saturating_add(n - take);
        } else {
            discarded = discarded.saturating_add(n);
        }
    }
    if discarded > 0 {
        let note = format!(
            "\n... [output truncated at {} MiB; {discarded} additional bytes discarded]",
            limit / (1024 * 1024)
        );
        captured.extend_from_slice(note.as_bytes());
    }
    Ok(captured)
}

#[cfg(unix)]
pub async fn stop_process_group(
    child: &mut tokio::process::Child,
    pid: Option<u32>,
) -> Result<(), String> {
    const SIGKILL: i32 = 9;
    const ESRCH: i32 = 3;
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let pid = pid.ok_or_else(|| "process group ID unavailable".to_string())?;
    let pid_i32 = i32::try_from(pid).map_err(|_| format!("process group ID {pid} out of range"))?;
    if pid_i32 <= 0 {
        return Err(format!("invalid process group ID {pid}"));
    }
    // SAFETY: sends SIGKILL to dedicated process group `-pid_i32`.
    let rc = unsafe { kill(-pid_i32, SIGKILL) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(ESRCH) {
            return Err(format!("signal process group {pid}: {err}"));
        }
    }
    child
        .wait()
        .await
        .map_err(|e| format!("wait for shell {pid}: {e}"))?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        // SAFETY: signal 0 checks process group existence without delivering a signal.
        let probe = unsafe { kill(-pid_i32, 0) };
        if probe != 0 && std::io::Error::last_os_error().raw_os_error() == Some(ESRCH) {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!("process group {pid} still exists after termination"));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(not(unix))]
pub async fn stop_process_group(
    _child: &mut tokio::process::Child,
    _pid: Option<u32>,
) -> Result<(), String> {
    Err("cannot verify subprocess group termination on this platform".into())
}

/// Cancelable host I/O actuator driven by `S5ToolSandboxPlan`.
pub async fn run_tool_operator_with_cancel(
    ctx: &ToolContext<'_>,
    call: &ToolCall,
    abort_rx: Option<watch::Receiver<bool>>,
    shell_timeout_ms: Option<u64>,
) -> ToolResult {
    if fs_batch::is_fs_native_batch_tool(&call.name) {
        return fs_batch::execute_fs_native_batch_tool(ctx, call);
    }
    let canonical_workspace_repo = std::fs::canonicalize(ctx.workspace_root)
        .unwrap_or_else(|_| ctx.workspace_root.to_path_buf())
        .display()
        .to_string();
    let plan_ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
        ctx.workspace_root,
        canonical_workspace_repo,
        ctx.sandbox,
        shell_timeout_ms,
        call,
    );
    let admitted = match s5_tool_sandbox_plan().run(&plan_ctx, ToolSandboxRequest::default()) {
        Ok(admitted) => admitted,
        Err(err) => return fail_result(call, &err),
    };
    execute_admitted_tool_operator_with_cancel(ctx, call, admitted, abort_rx).await
}

/// Executes an already-admitted [`AdmittedToolExecution`] without re-running `S5ToolSandboxPlan`.
pub async fn execute_admitted_tool_operator_with_cancel(
    ctx: &ToolContext<'_>,
    call: &ToolCall,
    admitted: AdmittedToolExecution,
    mut abort_rx: Option<watch::Receiver<bool>>,
) -> ToolResult {
    let (action, semantic_meta) = match admitted {
        AdmittedToolExecution::ImmediateResult(res) => return res,
        AdmittedToolExecution::Execute {
            action,
            semantic_meta,
        } => (action, semantic_meta),
    };

    let mut file_changes: Vec<FileChangeRecord> = Vec::new();
    let result: Result<String, String> = match action {
        AdmittedToolAction::ReadFile { resolved_path } => {
            let raw_path = arg_str(call, "path")
                .map(Path::new)
                .unwrap_or(resolved_path.as_path());
            if let Err(denied) = check_android_storage_access(
                ctx,
                call,
                raw_path,
                &resolved_path,
                crate::android_storage_policy_op::StorageAccessKind::Read,
            ) {
                return denied;
            }
            match fs::read_to_string(&resolved_path) {
                Ok(text) => Ok(text),
                Err(e) => {
                    let msg = tool_error_hints::format_read_text_io_error(
                        raw_path.to_string_lossy().as_ref(),
                        &resolved_path,
                        &e,
                    );
                    return io_failure_with_message(call, e.kind(), msg);
                }
            }
        }
        AdmittedToolAction::WriteFile {
            raw_path,
            resolved_path,
            content,
        } => {
            if let Err(denied) = check_android_storage_access(
                ctx,
                call,
                Path::new(&raw_path),
                &resolved_path,
                crate::android_storage_policy_op::StorageAccessKind::Write,
            ) {
                return denied;
            }
            let before = match fs::read(&resolved_path) {
                Ok(text) => Some(text),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return io_failure(call, &format!("read {}", resolved_path.display()), e),
            };
            if let Some(parent) = resolved_path.parent() {
                if let Err(e) = fs::create_dir_all(parent) {
                    return io_failure(call, &format!("create {}", parent.display()), e);
                }
            }
            let fc = shell_snapshot::byte_record(
                &raw_path,
                before.as_deref(),
                Some(content.as_bytes()),
            );
            if let Err(e) = fs::write(&resolved_path, &content) {
                return io_failure(call, &format!("write {}", resolved_path.display()), e);
            }
            let message = format!(
                "wrote {} (+{} -{})",
                resolved_path.display(),
                fc.added,
                fc.removed
            );
            file_changes.push(fc);
            Ok(message)
        }
        AdmittedToolAction::EditFile {
            raw_path,
            resolved_path,
            old_text,
            new_text,
        } => {
            if let Err(denied) = check_android_storage_access(
                ctx,
                call,
                Path::new(&raw_path),
                &resolved_path,
                crate::android_storage_policy_op::StorageAccessKind::Write,
            ) {
                return denied;
            }
            match fs::read_to_string(&resolved_path) {
                Ok(orig) => {
                    if !orig.contains(&old_text) {
                        Err(format!("oldText not found in {}", resolved_path.display()))
                    } else {
                        let updated = orig.replacen(&old_text, &new_text, 1);
                        let fc = build_line_diff(&raw_path, &orig, &updated);
                        if let Err(e) = fs::write(&resolved_path, &updated) {
                            return io_failure(call, &format!("edit {}", resolved_path.display()), e);
                        }
                        let message = format!(
                            "edited {} (+{} -{})",
                            resolved_path.display(),
                            fc.added,
                            fc.removed
                        );
                        file_changes.push(fc);
                        Ok(message)
                    }
                }
                Err(e) => return io_failure(call, &format!("read {}", resolved_path.display()), e),
            }
        }
        AdmittedToolAction::ExecReadonlyPlan { plan, timeout_ms } => {
            readonly_plan::run_readonly_plan(
                &plan,
                &plan.repo_root,
                Some(timeout_ms),
                abort_rx.as_mut(),
            )
            .await
        }
        AdmittedToolAction::ExecBashShell {
            command,
            seatbelt_profile,
            timeout_ms,
        } => {
            if !ctx.is_runtime_data_root {
                if let Err(e) = shell_snapshot::validate_write_scope(ctx.workspace_root, ctx.sandbox)
                {
                    return fail_result(call, &e);
                }
            }
            let android_data_root = ctx.android_storage_policy.map(|(root, _)| root);
            let mut cmd_builder = build_exec_shell_command_with_context(
                &command,
                seatbelt_profile.as_deref(),
                android_data_root,
                Some(ctx.workspace_root),
            );
            cmd_builder
                .current_dir(ctx.workspace_root)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);
            #[cfg(unix)]
            {
                cmd_builder.process_group(0);
            }
            match cmd_builder.spawn() {
                Ok(mut child) => {
                    let child_pid = child.id();
                    let stdout = child.stdout.take();
                    let stderr = child.stderr.take();
                    let mut stdout = tokio::spawn(read_pipe_bounded(stdout, MAX_SHELL_PIPE_CAPTURE_BYTES));
                    let mut stderr = tokio::spawn(read_pipe_bounded(stderr, MAX_SHELL_PIPE_CAPTURE_BYTES));
                    let cancellation = async {
                        if let Some(rx) = abort_rx.as_mut() {
                            while !*rx.borrow() {
                                if rx.changed().await.is_err() {
                                    std::future::pending::<()>().await;
                                }
                            }
                        } else {
                            std::future::pending::<()>().await;
                        }
                    };
                    let outcome = tokio::select! {
                        biased;
                        _ = cancellation => Err("shell cancelled: task aborted".to_string()),
                        _ = tokio::time::sleep(Duration::from_millis(timeout_ms)) => Err(format!(
                            "shell timed out after {timeout_ms}ms (default {DEFAULT_SHELL_TIMEOUT_MS}ms / 3m; pass timeoutMs or timeoutSecs if a longer command is genuinely needed)")),
                        res = async {
                            let status = child.wait().await.map_err(|e| format!("shell wait failed: {e}"))?;
                            let stdout = (&mut stdout).await.map_err(|e| format!("shell stdout task failed: {e}"))?
                                .map_err(|e| format!("shell stdout read failed: {e}"))?;
                            let stderr = (&mut stderr).await.map_err(|e| format!("shell stderr task failed: {e}"))?
                                .map_err(|e| format!("shell stderr read failed: {e}"))?;
                            Ok::<_, String>((status, stdout, stderr))
                        } => res,
                    };
                    match outcome {
                        Ok((status, stdout, stderr)) => {
                            let combined = format!(
                                "{}{}",
                                String::from_utf8_lossy(&stdout),
                                String::from_utf8_lossy(&stderr)
                            )
                            .trim()
                            .to_string();
                            let process_error = (!status.success()).then(|| {
                                tool_error_hints::format_shell_command_failure(
                                    status.code().unwrap_or(-1),
                                    &combined,
                                )
                            });
                            file_changes = Vec::new();
                            match process_error {
                                Some(reason) => Err(reason),
                                None => Ok(if combined.is_empty() {
                                    "(no output)".into()
                                } else {
                                    combined
                                }),
                            }
                        }
                        Err(reason) => {
                            stdout.abort();
                            stderr.abort();
                            let stopped = stop_process_group(&mut child, child_pid).await;
                            let detail = match stopped {
                                Ok(()) => "process group confirmed gone; descendant termination not provable".to_string(),
                                Err(e) => format!("process termination not confirmed: {e}"),
                            };
                            Err(format!(
                                "{reason}\nFile changes unregistered (uncertain stop): {detail}"
                            ))
                        }
                    }
                }
                Err(e) => return io_failure(call, "shell spawn failed", e),
            }
        }
        AdmittedToolAction::ExecCodeIntel {
            cli_args,
            stdin_json,
            seatbelt_profile,
        } => {
            let logs_root_owned = ctx.logs_root.map(|p| p.to_path_buf());
            let task_id_owned = ctx.task_id.to_string();
            let agent_key_owned = ctx.agent_key.map(|s| s.to_string());
            let admitted_repo = match std::fs::canonicalize(ctx.workspace_root) {
                Ok(path) => path.into_os_string().into_string().ok(),
                Err(err) if cli_args.first().is_some_and(|arg| arg == "trace") => {
                    return fail_result(call, &format!("code.trace ownership requires canonical workspace: {err}"));
                }
                Err(_) => None,
            };
            let stdin_owned = stdin_json;
            let mut handle = tokio::task::spawn_blocking(move || {
                crate::code_intel::execute_with_logging_s5(
                    &cli_args,
                    logs_root_owned.as_deref(),
                    Some(&task_id_owned),
                    agent_key_owned.as_deref(),
                    seatbelt_profile.as_deref(),
                    stdin_owned.as_deref(),
                    admitted_repo.as_deref(),
                )
            });
            let timeout = tokio::time::sleep(Duration::from_secs(30));
            tokio::pin!(timeout);
            tokio::select! {
                joined = &mut handle => {
                    match joined {
                        Ok(res) => res,
                        Err(e) => Err(format!("code-intel worker join failed: {e}")),
                    }
                }
                _ = &mut timeout => {
                    handle.abort();
                    Err("code-intel query timed out after 30s (narrow --scope or --file)".to_string())
                }
                _ = async {
                    if let Some(rx) = abort_rx.as_mut() {
                        while !*rx.borrow() {
                            if rx.changed().await.is_err() {
                                std::future::pending::<()>().await;
                            }
                        }
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    handle.abort();
                    Err("code-intel query cancelled by steer/stop".to_string())
                }
            }
        }
    };

    match result {
        Ok(output) => semantic_meta.into_succeeded_result(call, output, file_changes),
        Err(err) => {
            let mut failed = fail_result(call, &err);
            if let Some(semantic) = failed.semantic.as_mut() {
                semantic.file_changes = file_changes;
            }
            failed
        }
    }
}

fn io_failure_with_message(
    call: &ToolCall,
    kind: std::io::ErrorKind,
    message: String,
) -> ToolResult {
    match kind {
        std::io::ErrorKind::PermissionDenied => denied_result(call, &message),
        _ => fail_result(call, &message),
    }
}

fn io_failure(call: &ToolCall, action: &str, error: std::io::Error) -> ToolResult {
    io_failure_with_message(call, error.kind(), format!("{action}: {error}"))
}

#[cfg(test)]
mod android_storage_enforcement_tests {
    use super::*;
    use crate::android_storage_policy_op::{
        AndroidStoragePolicyConfig, StorageAccessKind, ANDROID_STORAGE_POLICY_FILENAME,
    };
    use ha_types::{SandboxConfig, SandboxMode};
    use std::collections::BTreeMap;

    fn make_call(name: &str, path: &str) -> ToolCall {
        let mut args = BTreeMap::new();
        args.insert("path".to_string(), serde_json::Value::String(path.to_string()));
        ToolCall {
            call_id: "c1".to_string(),
            name: name.to_string(),
            arguments: args,
        }
    }

    #[test]
    fn load_policy_if_active_handles_missing_present_and_corrupt() {
        let dir = std::env::temp_dir().join(format!("ha-ast-load-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let res_missing = load_android_storage_policy_if_active(&dir).unwrap();
        if cfg!(target_os = "android") {
            assert_eq!(res_missing, Some(AndroidStoragePolicyConfig::default()));
        } else {
            assert_eq!(res_missing, None);
        }

        let policy_path = dir.join(ANDROID_STORAGE_POLICY_FILENAME);
        fs::write(
            &policy_path,
            r#"{"readOnlyByDefault":true,"rootEnabled":false,"writableAllowlist":["/storage/emulated/0/Download"]}"#,
        )
        .unwrap();
        let loaded = load_android_storage_policy_if_active(&dir).unwrap().unwrap();
        assert!(loaded.external_read_only_by_default);
        assert_eq!(loaded.writable_allowlist, vec!["/storage/emulated/0/Download"]);

        fs::write(&policy_path, "{not-valid-json").unwrap();
        assert!(load_android_storage_policy_if_active(&dir).is_err());

        drop(fs::remove_dir_all(&dir));
    }

    #[test]
    fn check_android_storage_access_blocks_external_write_and_allows_workspace() {
        let data_root = Path::new("/data/user/0/ai.humanagent.remote/files/humanagent");
        let policy = AndroidStoragePolicyConfig::default();
        let sandbox = SandboxConfig {
            mode: SandboxMode::Unrestricted,
            ..Default::default()
        };
        let ctx = ToolContext {
            task_id: "t1",
            agent_key: None,
            workspace_root: data_root,
            logs_root: None,
            sandbox: &sandbox,
            is_runtime_data_root: true,
            android_storage_policy: Some((data_root, &policy)),
        };

        let deny = check_android_storage_access(
            &ctx,
            &make_call("write_file", "/storage/emulated/0/Download/out.txt"),
            Path::new("/storage/emulated/0/Download/out.txt"),
            Path::new("/storage/emulated/0/Download/out.txt"),
            StorageAccessKind::Write,
        )
        .expect_err("unauthorized Download write must be denied");
        assert!(!deny.ok);
        assert!(
            deny.output.contains("external_storage_read_only"),
            "unexpected denial: {}",
            deny.output
        );

        let deny_data = check_android_storage_access(
            &ctx,
            &make_call("read_file", "/storage/emulated/0/Android/data/com.bank/db"),
            Path::new("/storage/emulated/0/Android/data/com.bank/db"),
            Path::new("/storage/emulated/0/Android/data/com.bank/db"),
            StorageAccessKind::Read,
        )
        .expect_err("Android/data read must be denied without root");
        assert!(deny_data.output.contains("restricted_android_data_denied"));

        let deny_trav = check_android_storage_access(
            &ctx,
            &make_call("write_file", "../escape.txt"),
            Path::new("../escape.txt"),
            &data_root.join("../escape.txt"),
            StorageAccessKind::Write,
        )
        .expect_err("traversal must be denied");
        assert!(deny_trav.output.contains("path_traversal_denied"));

        assert!(check_android_storage_access(
            &ctx,
            &make_call("write_file", "notes.txt"),
            Path::new("notes.txt"),
            &data_root.join("notes.txt"),
            StorageAccessKind::Write,
        )
        .is_ok());
    }

    #[tokio::test]
    async fn execute_admitted_write_and_edit_enforce_android_storage_policy() {
        let data_root = Path::new("/data/user/0/ai.humanagent.remote/files/humanagent");
        let policy = AndroidStoragePolicyConfig::default();
        let sandbox = SandboxConfig {
            mode: SandboxMode::Unrestricted,
            ..Default::default()
        };
        let ctx = ToolContext {
            task_id: "t2",
            agent_key: None,
            workspace_root: data_root,
            logs_root: None,
            sandbox: &sandbox,
            is_runtime_data_root: true,
            android_storage_policy: Some((data_root, &policy)),
        };
        let call = make_call("write_file", "/storage/emulated/0/Download/blocked.txt");
        let semantic_meta = crate::subjects::s5_tool_sandbox::AdmittedToolSemanticMeta {
            category: "write".to_string(),
            title: "write".to_string(),
            action: Some("write_file".to_string()),
            parsed_shell: None,
        };
        let res = execute_admitted_tool_operator_with_cancel(
            &ctx,
            &call,
            AdmittedToolExecution::Execute {
                action: AdmittedToolAction::WriteFile {
                    raw_path: "/storage/emulated/0/Download/blocked.txt".to_string(),
                    resolved_path: std::path::PathBuf::from("/storage/emulated/0/Download/blocked.txt"),
                    content: "should not write".to_string(),
                },
                semantic_meta,
            },
            None,
        )
        .await;
        assert!(!res.ok);
        assert!(res.output.contains("external_storage_read_only"));
        assert!(
            res.semantic.as_ref().is_some_and(|s| s.permission_blocked),
            "expected permission_blocked=true"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_out_of_workspace_is_denied_on_canonical_path() {
        let root = std::env::temp_dir().join(format!("ha-ast-sym-{}", uuid::Uuid::new_v4().simple()));
        let ws = root.join("ws");
        let outside = root.join("outside");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let secret = outside.join("secret.txt");
        fs::write(&secret, "top-secret").unwrap();
        let link = ws.join("escape_link");
        std::os::unix::fs::symlink(&secret, &link).unwrap();

        let policy = AndroidStoragePolicyConfig::default();
        let sandbox = SandboxConfig {
            mode: SandboxMode::Unrestricted,
            ..Default::default()
        };
        let ctx = ToolContext {
            task_id: "t3",
            agent_key: None,
            workspace_root: &ws,
            logs_root: None,
            sandbox: &sandbox,
            is_runtime_data_root: true,
            android_storage_policy: Some((&ws, &policy)),
        };
        let deny = check_android_storage_access(
            &ctx,
            &make_call("read_file", &link.to_string_lossy()),
            &link,
            &link,
            StorageAccessKind::Read,
        )
        .expect_err("symlink escape must be denied");
        assert!(deny.output.contains("symlink_escape_denied"), "got: {}", deny.output);

        drop(fs::remove_dir_all(&root));
    }

    #[cfg(unix)]
    #[test]
    fn canonical_symlink_data_root_allows_internal_skill_and_denies_escape_and_traversal() {
        let root = std::env::temp_dir().join(format!("ha-ast-canon-{}", uuid::Uuid::new_v4().simple()));
        let real_ws = root.join("real_data");
        let skill_dir = real_ws.join("skills").join("web-search");
        let outside = root.join("outside");
        fs::create_dir_all(&skill_dir).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let skill_file = skill_dir.join("SKILL.md");
        fs::write(&skill_file, "# web-search").unwrap();
        let outside_secret = outside.join("secret.txt");
        fs::write(&outside_secret, "secret").unwrap();
        let symlink_root = root.join("alias_user_0");
        std::os::unix::fs::symlink(&real_ws, &symlink_root).unwrap();
        let escape_link = real_ws.join("escape");
        std::os::unix::fs::symlink(&outside_secret, &escape_link).unwrap();

        let policy = AndroidStoragePolicyConfig::default();
        let sandbox = SandboxConfig {
            mode: SandboxMode::Unrestricted,
            ..Default::default()
        };
        let ctx = ToolContext {
            task_id: "t4",
            agent_key: None,
            workspace_root: &symlink_root,
            logs_root: None,
            sandbox: &sandbox,
            is_runtime_data_root: true,
            android_storage_policy: Some((&symlink_root, &policy)),
        };

        let skill_via_alias = symlink_root.join("skills").join("web-search").join("SKILL.md");
        check_android_storage_access(
            &ctx,
            &make_call("read_file", &skill_via_alias.to_string_lossy()),
            &skill_via_alias,
            &skill_via_alias,
            StorageAccessKind::Read,
        )
        .expect("internal skill under symlinked Android data root must be allowed");

        let escape_via_alias = symlink_root.join("escape");
        let deny_esc = check_android_storage_access(
            &ctx,
            &make_call("read_file", &escape_via_alias.to_string_lossy()),
            &escape_via_alias,
            &escape_via_alias,
            StorageAccessKind::Read,
        )
        .expect_err("symlink escape under aliased data root must remain denied");
        assert!(deny_esc.output.contains("symlink_escape_denied"), "got: {}", deny_esc.output);

        let traversal = symlink_root.join("skills").join("..").join("..").join("outside").join("secret.txt");
        let deny_trav = check_android_storage_access(
            &ctx,
            &make_call("read_file", &traversal.to_string_lossy()),
            &traversal,
            &traversal,
            StorageAccessKind::Read,
        )
        .expect_err("parent traversal must remain denied");
        assert!(deny_trav.output.contains("path_traversal_denied"), "got: {}", deny_trav.output);

        drop(fs::remove_dir_all(&root));
    }

    #[test]
    fn resolve_android_exec_shell_uses_existing_wrapper_only() {
        assert_eq!(resolve_android_exec_shell_live(None, None), None);
        assert_eq!(
            resolve_android_exec_shell_live(None, Some(std::ffi::OsStr::new(""))),
            None
        );
        assert_eq!(
            resolve_android_exec_shell_live(
                None,
                Some(std::ffi::OsStr::new("/nonexistent/ha-proot-sh")),
            ),
            None
        );
        let tmp_dir = std::env::temp_dir().join(format!("ha-proot-dir-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let wrapper = tmp_dir.join("proot-sh");
        fs::write(&wrapper, "#!/bin/sh\n").unwrap();
        assert_eq!(
            resolve_android_exec_shell_live(None, Some(wrapper.as_os_str())),
            Some(wrapper.clone())
        );

        let state_path = tmp_dir.join(crate::android_storage_policy_op::PROOT_SANDBOX_STATE_FILENAME);
        fs::write(
            &state_path,
            serde_json::json!({
                "installed": true,
                "enabled": false,
                "wrapperPath": wrapper.to_string_lossy(),
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            resolve_android_exec_shell_live(Some(&tmp_dir), Some(wrapper.as_os_str())),
            None,
            "disabled proot-sandbox.json must override stale HA_PROOT_SHELL"
        );
        fs::write(
            &state_path,
            serde_json::json!({
                "installed": true,
                "enabled": true,
                "wrapperPath": wrapper.to_string_lossy(),
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            resolve_android_exec_shell_live(Some(&tmp_dir), None),
            Some(wrapper.clone())
        );

        assert_eq!(
            translate_android_proot_guest_cwd(&tmp_dir.join("workspace/proj"), Some(&tmp_dir)),
            Some("/workspace/workspace/proj".to_string())
        );
        assert_eq!(
            translate_android_proot_guest_cwd(Path::new("/storage/emulated/0/Download"), Some(&tmp_dir)),
            Some("/mnt/sdcard/Download".to_string())
        );
        drop(fs::remove_dir_all(&tmp_dir));
    }

    #[tokio::test]
    async fn read_file_and_read_batch_hint_read_image_on_binary_png() {
        let base = if Path::new("/Volumes/extension/tmp").exists() {
            Path::new(ha_types::test_tmp_root()).to_path_buf()
        } else {
            std::env::temp_dir()
        };
        let ws = base.join(format!("ha-img-hint-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&ws).unwrap();
        let png_path = ws.join("shot.png");
        fs::write(&png_path, b"\x89PNG\r\n\x1a\n\xff\xfe\x00\x01").unwrap();

        let sandbox = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            ..Default::default()
        };
        let ctx = ToolContext {
            task_id: "t-img-hint",
            agent_key: None,
            workspace_root: &ws,
            logs_root: None,
            sandbox: &sandbox,
            is_runtime_data_root: false,
            android_storage_policy: None,
        };

        let single = run_tool_operator_with_cancel(&ctx, &make_call("read_file", "shot.png"), None, None).await;
        assert!(!single.ok, "binary png read_file must fail");
        assert!(
            single.output.contains("read_image(path=\"shot.png\")"),
            "expected read_image hint from read_file, got: {}",
            single.output
        );

        let batch_call = ToolCall {
            call_id: "c-batch".to_string(),
            name: "fs.read_batch".to_string(),
            arguments: [(
                "paths".to_string(),
                serde_json::json!(["shot.png"]),
            )]
            .into_iter()
            .collect(),
        };
        let batch = run_tool_operator_with_cancel(&ctx, &batch_call, None, None).await;
        assert!(!batch.ok, "binary png fs.read_batch must fail");
        assert!(
            batch.output.contains("read_image(path=\"shot.png\")"),
            "expected read_image hint from fs.read_batch, got: {}",
            batch.output
        );

        drop(fs::remove_dir_all(&ws));
    }

    #[tokio::test]
    async fn exec_command_apply_patch_exit_127_hints_native_edit_tools() {
        let base = if Path::new("/Volumes/extension/tmp").exists() {
            Path::new(ha_types::test_tmp_root()).to_path_buf()
        } else {
            std::env::temp_dir()
        };
        let ws = base.join(format!("ha-ap-hint-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&ws).unwrap();

        let sandbox = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            ..Default::default()
        };
        let ctx = ToolContext {
            task_id: "t-ap-hint",
            agent_key: None,
            workspace_root: &ws,
            logs_root: None,
            sandbox: &sandbox,
            is_runtime_data_root: false,
            android_storage_policy: None,
        };

        let call = ToolCall {
            call_id: "c-ap".to_string(),
            name: "exec_command".to_string(),
            arguments: [(
                "command".to_string(),
                serde_json::json!("apply_patch <<'EOF'\n*** Begin Patch\n*** End Patch\nEOF"),
            )]
            .into_iter()
            .collect(),
        };
        let res = run_tool_operator_with_cancel(&ctx, &call, None, Some(10_000)).await;
        assert!(!res.ok, "apply_patch command must fail with exit 127");
        assert!(
            res.output.contains("edit_file") && res.output.contains("fs.multi_edit"),
            "expected native edit tool hint, got: {}",
            res.output
        );

        drop(fs::remove_dir_all(&ws));
    }
}
