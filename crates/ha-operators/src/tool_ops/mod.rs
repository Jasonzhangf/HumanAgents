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
pub mod vdag_op;
pub use fs_batch::{execute_fs_native_batch_tool, is_fs_native_batch_tool};

use crate::subjects::s5_tool_sandbox::{
    s5_tool_sandbox_plan, AdmittedToolAction, AdmittedToolExecution, ToolSandboxContext,
    ToolSandboxRequest,
};
pub use fs_sandbox::{
    build_line_diff,
    detect_bulk_delete_shell_command_for_sandbox, discover_linked_git_worktree_roots,
    extract_outside_workspace_path, writable_roots, ShellGuardRejection,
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
pub const HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT: usize = 8_000;
pub const DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT: usize = 12_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolOutputLimitMatch {
    Exact,
    Prefix,
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolOutputInlineLimitRule {
    pub match_kind: ToolOutputLimitMatch,
    pub pattern: &'static str,
    pub max_inline_chars: usize,
}

/// Declarative per-tool inline output character limit table (CTX-4).
///
/// Evaluated in order via `appsdk_table_engine::decide` (`appsdk_table_engine`):
/// - High-noise search, shell, terminal, web, and browser tools cap at 8,000 chars.
/// - Standard file read and structured query tools cap at 12,000 chars.
/// - All remaining tools fall back to the 12,000 char default.
/// Overflowing outputs are spilled to disk with file pointer and line-range summary.
// @table:decisions object=ToolOutputInlineLimit module=tool_ops
pub const TOOL_OUTPUT_INLINE_LIMIT_TABLE: &[ToolOutputInlineLimitRule] = &[
    // High-noise search / shell / terminal / web / browser tools: 8,000 chars
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "fs.search",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "grep_search",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "find_by_name",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "code.search",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "code.query",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "code.symbols",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "code.calls",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "code.value_flow",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "shell.exec",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "shell.run",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "exec_command",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "shell",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "zterm.exec",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Prefix,
        pattern: "browser.",
        max_inline_chars: HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    // Standard file read and structured query tools: 12,000 chars
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "fs.read",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "fs.list",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "file.read",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "read_file",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Exact,
        pattern: "list_dir",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Prefix,
        pattern: "git.",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Prefix,
        pattern: "task.",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Prefix,
        pattern: "ticket.",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Prefix,
        pattern: "bug.",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Prefix,
        pattern: "swarm.",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Prefix,
        pattern: "memory.",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
    // Fallback default for all remaining tools: 12,000 chars
    ToolOutputInlineLimitRule {
        match_kind: ToolOutputLimitMatch::Any,
        pattern: "*",
        max_inline_chars: DEFAULT_TOOL_OUTPUT_INLINE_CHAR_LIMIT,
    },
];

/// Returns the tiered inline model-context character limit for a tool's output.
pub fn tool_output_inline_char_limit(tool_name: &str) -> usize {
    let normalized = tool_name.trim();
    appsdk_table_engine::decide(&(TOOL_OUTPUT_INLINE_LIMIT_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let rule = *__r; {
        match rule.match_kind {
            ToolOutputLimitMatch::Exact => normalized == rule.pattern,
            ToolOutputLimitMatch::Prefix => normalized.starts_with(rule.pattern),
            ToolOutputLimitMatch::Any => true,
        }
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .map(|rule| rule.max_inline_chars)
    .expect("TOOL_OUTPUT_INLINE_LIMIT_TABLE has terminal Any rule")
}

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
    let pid = pid.ok_or_else(|| "process group ID unavailable".to_string())?;
    let output = Command::new("/bin/kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .output()
        .await
        .map_err(|e| format!("signal process group {pid}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "signal process group {pid}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    child
        .wait()
        .await
        .map_err(|e| format!("wait for shell {pid}: {e}"))?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let output = Command::new("/bin/ps")
            .args(["-axo", "pgid="])
            .output()
            .await
            .map_err(|e| format!("inspect process group {pid}: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "inspect process group {pid}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let lines = std::str::from_utf8(&output.stdout)
            .map_err(|e| format!("inspect process group {pid}: {e}"))?;
        if !lines.lines().any(|line| line.trim() == pid.to_string()) {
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
            match fs::read_to_string(&resolved_path) {
                Ok(text) => Ok(text),
                Err(e) => return io_failure(call, &format!("read {}", resolved_path.display()), e),
            }
        }
        AdmittedToolAction::WriteFile {
            raw_path,
            resolved_path,
            content,
        } => {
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
        } => match fs::read_to_string(&resolved_path) {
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
        },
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
            let mut cmd_builder = if let Some(profile) = seatbelt_profile {
                let mut sb_cmd = Command::new("/usr/bin/sandbox-exec");
                sb_cmd
                    .arg("-p")
                    .arg(profile)
                    .arg("/bin/bash")
                    .arg("-lc")
                    .arg(&command);
                sb_cmd
            } else {
                let mut bash_cmd = Command::new("/bin/bash");
                bash_cmd.arg("-lc").arg(&command);
                bash_cmd
            };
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
                                format!(
                                    "Command failed (exit code {}):\n{combined}",
                                    status.code().unwrap_or(-1)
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
        AdmittedToolAction::ExecCodeIntel { cli_args } => {
            let logs_root_owned = ctx.logs_root.map(|p| p.to_path_buf());
            let task_id_owned = ctx.task_id.to_string();
            let agent_key_owned = ctx.agent_key.map(|s| s.to_string());
            let mut handle = tokio::task::spawn_blocking(move || {
                crate::code_intel::execute_with_logging(
                    &cli_args,
                    logs_root_owned.as_deref(),
                    Some(&task_id_owned),
                    agent_key_owned.as_deref(),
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

fn io_failure(call: &ToolCall, action: &str, error: std::io::Error) -> ToolResult {
    let message = format!("{action}: {error}");
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => denied_result(call, &message),
        _ => fail_result(call, &message),
    }
}
