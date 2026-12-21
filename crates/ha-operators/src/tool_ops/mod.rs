//! Executes filesystem, shell, and code-intelligence tools within a supplied ToolContext.
//! Admission, ReadOnly literal `argv` planning, capability attribution, workspace path sandboxing,
//! and OS Seatbelt profile synthesis run through the pure `S5ToolSandboxPlan` `CompositeChip`;
//! this module acts purely as the thin host I/O actuator for `AdmittedToolExecution`.
pub(crate) mod fs_sandbox;
pub(crate) mod readonly_plan;
mod registry;
mod safety_guard;
pub(crate) mod shell_semantic;
pub mod shell_snapshot;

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
pub use shell_snapshot::{diff_snapshots, snapshot_workspace, WorkspaceSnapshot};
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

/// Pure tool execution operator for filesystem, shell, and in-process Rust code-intel.
pub async fn run_tool_operator(ctx: &ToolContext<'_>, call: &ToolCall) -> ToolResult {
    run_tool_operator_with_cancel(ctx, call, None, None).await
}

/// Cancelable host I/O actuator driven by `S5ToolSandboxPlan`.
pub async fn run_tool_operator_with_cancel(
    ctx: &ToolContext<'_>,
    call: &ToolCall,
    abort_rx: Option<watch::Receiver<bool>>,
    shell_timeout_ms: Option<u64>,
) -> ToolResult {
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
            let snap_mode = shell_snapshot::evaluate_shell_snapshot_mode(ctx.is_runtime_data_root);
            let before = match snap_mode {
                shell_snapshot::ShellSnapshotMode::SnapshotBeforeAfter => {
                    match shell_snapshot::snapshot_workspace_async(
                        ctx.workspace_root.to_path_buf(),
                        ctx.sandbox.clone(),
                        abort_rx.as_mut(),
                    )
                    .await
                    {
                        Ok(s) => Some(s),
                        Err(e) => return fail_result(call, &e),
                    }
                }
                shell_snapshot::ShellSnapshotMode::SkipRuntimeDataRoot => None,
            };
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
                            file_changes = match before.as_ref() {
                                Some(before_snap) => match shell_snapshot::snapshot_workspace_async(
                                    ctx.workspace_root.to_path_buf(),
                                    ctx.sandbox.clone(),
                                    abort_rx.as_mut(),
                                )
                                .await
                                .and_then(|after| shell_snapshot::diff_snapshots(before_snap, &after))
                                {
                                    Ok(changes) => changes,
                                    Err(e) => {
                                        return fail_result(
                                            call,
                                            &match process_error {
                                                Some(reason) => {
                                                    format!("{reason}\nFile evidence collection failed: {e}")
                                                }
                                                None => format!("File evidence collection failed: {e}"),
                                            },
                                        )
                                    }
                                },
                                None => Vec::new(),
                            };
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
#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::SandboxMode;
    use serde_json::Value;
    use std::collections::BTreeMap;
    #[tokio::test]
    async fn runs_code_query_in_process_and_logs() {
        let dir = std::env::temp_dir().join(format!("ha-tool-op-{}", uuid::Uuid::new_v4().simple()));
        let logs = dir.join("logs");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("lib.rs"), "pub fn alpha_fn() -> u32 { 7 }\n").unwrap();
        let sb = SandboxConfig::default();
        let ctx = ToolContext {
            task_id: "t-op",
            agent_key: Some("proj:implicit"),
            workspace_root: &dir,
            logs_root: Some(&logs),
            sandbox: &sb,
            is_runtime_data_root: false,
        };
        let mut args = BTreeMap::new();
        args.insert("symbol".into(), Value::String("alpha_fn".into()));
        let res = run_tool_operator(
            &ctx,
            &ToolCall { call_id: "c1".into(), name: "code.query".into(), arguments: args },
        )
        .await;
        assert!(res.ok);
        assert!(res.output.contains("alpha_fn"));
        assert!(logs.join("code-intel.jsonl").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    fn macos_var_temp_root() -> std::path::PathBuf {
        let dir = std::env::temp_dir();
        if dir.starts_with("/var") || dir.starts_with("/private/var") {
            return dir;
        }
        if let Ok(out) = std::process::Command::new("getconf")
            .arg("DARWIN_USER_TEMP_DIR")
            .output()
        {
            let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !p.is_empty() {
                return std::path::PathBuf::from(p);
            }
        }
        std::path::PathBuf::from("/private/var/tmp")
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn absolute_workspace_write_under_var_is_allowed_but_sibling_and_symlink_escape_are_denied() {
        let temp_root = std::env::temp_dir();
        if !(temp_root.starts_with("/var") || temp_root.starts_with("/private/var")) {
            let exe = std::env::current_exe().expect("resolve current test binary");
            let status = std::process::Command::new(exe)
                .env_remove("TMPDIR")
                .args([
                    "--exact",
                    "tool_ops::tests::absolute_workspace_write_under_var_is_allowed_but_sibling_and_symlink_escape_are_denied",
                ])
                .status()
                .expect("re-exec macOS /var guard test without overridden TMPDIR");
            assert!(
                status.success(),
                "macOS /var guard test failed under default DARWIN TMPDIR"
            );
            return;
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let workspace = temp_root.join(format!("ha-workspace-{id}"));
        let sibling = temp_root.join(format!("ha-sibling-{id}"));
        assert!(
            workspace.starts_with("/var") || workspace.starts_with("/private/var"),
            "macOS temp workspace must exercise the /var guard: {}",
            workspace.display()
        );
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(&sibling).unwrap();

        let sandbox = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            ..SandboxConfig::default()
        };
        let ctx = ToolContext {
            task_id: "t-authorized-workspace-write",
            agent_key: Some("proj:implicit"),
            workspace_root: &workspace,
            logs_root: None,
            sandbox: &sandbox,
            is_runtime_data_root: false,
        };
        let write = |path: &Path| {
            let mut arguments = BTreeMap::new();
            arguments.insert("path".into(), Value::String(path.display().to_string()));
            arguments.insert(
                "content".into(),
                Value::String("authorized workspace output\n".into()),
            );
            ToolCall {
                call_id: "c-workspace-write".into(),
                name: "write_file".into(),
                arguments,
            }
        };

        let workspace_file = workspace.join("deliverables/release/summary.md");
        let workspace_result = run_tool_operator(&ctx, &write(&workspace_file)).await;
        let workspace_write_ok = workspace_result.ok;
        let workspace_write_output = workspace_result.output;
        let workspace_contents = fs::read_to_string(&workspace_file).ok();

        let sibling_file = sibling.join("summary.md");
        let sibling_result = run_tool_operator(&ctx, &write(&sibling_file)).await;
        let sibling_write_denied = !sibling_result.ok;
        let sibling_denial_output = sibling_result.output;
        let sibling_write_has_no_side_effect = !sibling_file.exists();

        #[cfg(unix)]
        let (symlink_write_denied, symlink_write_has_no_side_effect) = {
            let symlink = workspace.join("protected-link");
            std::os::unix::fs::symlink("/etc", &symlink).unwrap();
            let escaped_file = symlink.join("ha-must-not-write.txt");
            let escaped_result = run_tool_operator(&ctx, &write(&escaped_file)).await;
            (!escaped_result.ok, !escaped_file.exists())
        };

        let _ = fs::remove_dir_all(&workspace);
        let _ = fs::remove_dir_all(&sibling);

        assert!(
            workspace_write_ok,
            "absolute write under the assigned workspace must succeed: {workspace_write_output}"
        );
        assert_eq!(
            workspace_contents.as_deref(),
            Some("authorized workspace output\n")
        );
        assert!(
            sibling_write_denied,
            "a sibling outside workspaceCwd must be denied"
        );
        assert!(
            sibling_denial_output.contains("safety guard blocked file write"),
            "the sibling must reach the locked-ancestor guard: {sibling_denial_output}"
        );
        assert!(
            sibling_write_has_no_side_effect,
            "the denied sibling write must have no side effect"
        );
        #[cfg(unix)]
        {
            assert!(
                symlink_write_denied,
                "a workspace symlink into /etc must be denied"
            );
            assert!(
                symlink_write_has_no_side_effect,
                "the symlink escape must have no side effect"
            );
        }
    }

    /// End-to-end at the real tool entry: an unauthorized bulk delete is refused and the refusal
    /// carries the structured human-only capability so the approval layer never re-parses prose.
    ///
    /// The fixture is a *wildcard* delete, not a concrete temp subpath: the mainline preset-cleanup
    /// exemption auto-allows concrete non-wildcard subpaths of `/tmp`, `$TMPDIR`, the workspace and
    /// pre-approved folders, so a concrete subpath never reaches this guard by design.
    #[tokio::test]
    async fn bulk_delete_refusal_reports_human_only_capability_and_never_runs() {
        // Deliberately under `/tmp` (not `$TMPDIR`, which on macOS is `/var/...` and would be
        // caught earlier by the protected-dir safety guard instead of the bulk-delete guard).
        let dir = std::path::PathBuf::from("/tmp")
            .join(format!("ha-bulk-{}", uuid::Uuid::new_v4().simple()));
        let target = dir.join("victim");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("file.txt"), "keep").unwrap();
        let sb = SandboxConfig {
            mode: SandboxMode::ReAuto,
            ..SandboxConfig::default()
        }; // Re-Auto strict bulk-delete mode
        let ctx = ToolContext {
            task_id: "t-bulk",
            agent_key: Some("proj:implicit"),
            workspace_root: &dir,
            logs_root: None,
            sandbox: &sb,
            is_runtime_data_root: false,
        };
        let mut args = BTreeMap::new();
        args.insert(
            "command".into(),
            Value::String(format!("rm -rf {}/*", target.display())),
        );
        let res = run_tool_operator(
            &ctx,
            &ToolCall { call_id: "c-bulk".into(), name: "exec_command".into(), arguments: args },
        )
        .await;

        assert!(!res.ok, "bulk delete must stay refused for an agent");
        assert!(
            res.output
                .starts_with("sandbox: workspace bulk delete requires Explicit Agent approval:"),
            "unexpected refusal: {}",
            res.output
        );
        let semantic = res.semantic.as_ref().unwrap();
        assert!(semantic.permission_blocked);
        assert_eq!(semantic.blocked_capability, None);
        assert!(res.output.contains("项目显式 Agent 审批"));
        // Nothing ran: the target and its file are intact.
        assert!(target.join("file.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Regression for the real macOS fault: `std::env::temp_dir()` is `/var/folders/.../T/`, whose
    /// `/var` prefix also matches the generic safety guard's protected-dir rule. The refusal must
    /// still be attributed to the bulk-delete capability, otherwise the approval layer falls back to
    /// the ordinary implicit→explicit chain and the human still cannot resolve it.
    ///
    /// The fixture is a wildcard form because the mainline preset-cleanup exemption auto-allows the
    /// concrete `rm -rf <tmp subpath>` form; the ordering fault only shows up on forms that both
    /// guards still refuse.
    #[tokio::test]
    async fn bulk_delete_under_real_temp_dir_keeps_human_only_capability() {
        #[cfg(target_os = "macos")]
        let tmpdir = macos_var_temp_root();
        #[cfg(not(target_os = "macos"))]
        let tmpdir = std::env::temp_dir();
        assert!(
            tmpdir.starts_with("/var")
                || tmpdir.starts_with("/private/var")
                || !cfg!(target_os = "macos"),
            "probe assumption: macOS temp fixture must live under /var (got {})",
            tmpdir.display()
        );
        let ws = tmpdir.join(format!("ha-bulk-ws-{}", uuid::Uuid::new_v4().simple()));
        let dir = tmpdir.join(format!("ha-bulk-tmpdir-{}", uuid::Uuid::new_v4().simple()));
        let target = dir.join("victim");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("file.txt"), "keep").unwrap();
        let sb = SandboxConfig {
            mode: SandboxMode::ReAuto,
            ..SandboxConfig::default()
        }; // Re-Auto strict bulk-delete mode
        let ctx = ToolContext {
            task_id: "t-bulk-tmpdir",
            agent_key: Some("proj:implicit"),
            workspace_root: &ws,
            logs_root: None,
            sandbox: &sb,
            is_runtime_data_root: false,
        };

        // Forms that the generic safety guard would otherwise claim first under `/var`.
        for command in [
            format!("rm -f {}/*", target.display()),
            format!("rm -rf {}/*.txt", target.display()),
        ] {
            let mut args = BTreeMap::new();
            args.insert("command".into(), Value::String(command.clone()));
            let res = run_tool_operator(
                &ctx,
                &ToolCall { call_id: "c-bulk-tmpdir".into(), name: "exec_command".into(), arguments: args },
            )
            .await;

            let semantic = res.semantic.as_ref().unwrap();
            assert!(!res.ok, "`{command}` must stay refused (got: {})", res.output);
            assert!(semantic.permission_blocked, "`{command}` must stay a permission block");
            assert_eq!(
                semantic.blocked_capability,
                Some(ha_types::BlockedCapability::BulkDelete),
                "`{command}` must keep the human-only capability under $TMPDIR (got: {})",
                res.output
            );
            assert!(
                res.output.contains("approval.escalate") && res.output.contains("不会授予删除能力"),
                "`{command}` refusal must name the only real path out: {}",
                res.output
            );
        }
        // Nothing ran: the target and its file are intact.
        assert!(target.join("file.txt").exists());
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Scope boundary: single-file deletes still pass, every bulk form still fails.
    #[tokio::test]
    async fn single_file_delete_passes_while_all_bulk_forms_stay_blocked() {
        let dir = std::path::PathBuf::from("/tmp")
            .join(format!("ha-bulk-scope-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let sb = SandboxConfig {
            mode: SandboxMode::ReAuto,
            ..SandboxConfig::default()
        };
        let ctx = ToolContext {
            task_id: "t-scope",
            agent_key: Some("proj:implicit"),
            workspace_root: &dir,
            logs_root: None,
            sandbox: &sb,
            is_runtime_data_root: false,
        };
        let run = |cmd: String| {
            let ctx = ToolContext { ..ctx };
            async move {
                let mut args = BTreeMap::new();
                args.insert("command".into(), Value::String(cmd));
                run_tool_operator(
                    &ctx,
                    &ToolCall { call_id: "c".into(), name: "exec_command".into(), arguments: args },
                )
                .await
            }
        };

        let single = dir.join("single-file.txt");
        fs::write(&single, "x").unwrap();
        let ok = run(format!("rm {}", single.display())).await;
        assert!(ok.ok, "single-file delete must pass: {}", ok.output);
        assert!(!single.exists());

        // Workspace-internal wildcard bulk delete routes to Project Explicit Agent approval.
        let ws_bulk = run("rm *.log".to_string()).await;
        assert!(!ws_bulk.ok, "`rm *.log` must stay blocked");
        assert!(ws_bulk.output.contains("workspace bulk delete requires Explicit Agent approval"));

        // External bulk delete forms carry the human-only capability tag.
        for bulk in ["rm -rf ~/.my-app-config", "rm /opt/a.txt /opt/b.txt"] {
            let bad = run(bulk.to_string()).await;
            assert!(!bad.ok, "`{bulk}` must stay blocked");
            let semantic = bad.semantic.as_ref().expect("failed tool results carry semantics");
            assert_eq!(
                semantic.blocked_capability,
                Some(ha_types::BlockedCapability::BulkDelete),
                "`{bulk}` must report the human-only capability (got: {})",
                bad.output
            );
            // The receipt must name the capability truth, not just carry the tag: agent approve does
            // not grant deletion, and `approval.escalate` is the only real path out.
            assert!(
                bad.output.contains("approval.escalate") && bad.output.contains("不会授予删除能力"),
                "`{bulk}` refusal must state the human-only rule (got: {})",
                bad.output
            );
        }

        // Forms refused even earlier by the unchanged safety guard (`find -delete`, `rm -rf /`)
        // stay refused; their stronger existing rule is not weakened by this change.
        for earlier in ["find . -name '*.tmp' -delete", "rm -rf /"] {
            let bad = run(earlier.to_string()).await;
            assert!(!bad.ok, "`{earlier}` must stay refused");
            assert!(
                bad.semantic.as_ref().unwrap().permission_blocked,
                "`{earlier}` must stay a permission block"
            );
        }

        // In strict WorkspaceWrite mode, outside-workspace writes keep their path-approval contract.
        let strict_sb = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            ..SandboxConfig::default()
        };
        let strict_ctx = ToolContext {
            task_id: "t-del-strict",
            agent_key: Some("proj:implicit"),
            workspace_root: &dir,
            logs_root: None,
            sandbox: &strict_sb,
            is_runtime_data_root: false,
        };
        let mut args = BTreeMap::new();
        args.insert("command".into(), Value::String("echo hi > /opt/ha-bulk-scope-probe.txt".into()));
        let outside = run_tool_operator(
            &strict_ctx,
            &ToolCall {
                call_id: "c-outside".into(),
                name: "exec_command".into(),
                arguments: args,
            },
        )
        .await;
        assert!(!outside.ok);
        assert_eq!(outside.semantic.as_ref().unwrap().blocked_capability, None);
        assert!(outside.output.contains("sandbox: path outside workspace (approval required): "));
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn shell_timeout_kills_process_group_including_pipe_holders() {
        assert_eq!(DEFAULT_SHELL_TIMEOUT_MS, 180_000);
        let dir = std::env::temp_dir().join(format!("ha-tool-pgkill-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let sb = SandboxConfig::default();
        let ctx = ToolContext {
            task_id: "t-pgkill",
            agent_key: Some("proj:implicit"),
            workspace_root: &dir,
            logs_root: None,
            sandbox: &sb,
            is_runtime_data_root: false,
        };
        let mut args = BTreeMap::new();
        // Background child inherits stdout pipe into `tail -1`; process-group kill must reclaim both cleanly.
        args.insert("command".into(), Value::String("(sleep 30 &) | tail -1".into()));
        args.insert("timeoutMs".into(), Value::from(200));
        let started = std::time::Instant::now();
        let res = run_tool_operator(
            &ctx,
            &ToolCall { call_id: "c-pg".into(), name: "exec_command".into(), arguments: args },
        )
        .await;
        assert!(!res.ok);
        assert!(res.output.contains("shell timed out after 200ms"));
        assert!(started.elapsed() < Duration::from_secs(3));
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn shell_pipe_capture_is_bounded_without_deadlock() {
        let dir = std::env::temp_dir().join(format!("ha-tool-pipe-cap-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let sb = SandboxConfig::default();
        let ctx = ToolContext {
            task_id: "t-pipe-cap",
            agent_key: Some("proj:implicit"),
            workspace_root: &dir,
            logs_root: None,
            sandbox: &sb,
            is_runtime_data_root: false,
        };
        let mut args = BTreeMap::new();
        // Produce 6 MiB on stdout (> 4 MiB MAX_SHELL_PIPE_CAPTURE_BYTES)
        args.insert(
            "command".into(),
            Value::String("python3 -c 'import sys; sys.stdout.write(\"A\" * (6 * 1024 * 1024))'".into()),
        );
        let res = run_tool_operator(
            &ctx,
            &ToolCall { call_id: "c-pipe-cap".into(), name: "exec_command".into(), arguments: args },
        )
        .await;
        assert!(res.ok, "{}", res.output);
        assert!(
            res.output.len() <= MAX_SHELL_PIPE_CAPTURE_BYTES + 256,
            "captured output exceeded bound: {}",
            res.output.len()
        );
        assert!(res.output.contains("output truncated at 4 MiB"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tool_output_inline_char_limit_enforces_tiered_limits_and_default() {
        for high_noise in [
            "fs.search",
            "grep_search",
            "find_by_name",
            "code.search",
            "code.query",
            "code.symbols",
            "code.calls",
            "code.value_flow",
            "shell.exec",
            "shell.run",
            "exec_command",
            "shell",
            "zterm.exec",
            "browser.open",
            "browser.snapshot",
            "  code.query  ",
        ] {
            assert_eq!(
                tool_output_inline_char_limit(high_noise),
                8_000,
                "high-noise tool `{high_noise}` must cap at 8,000 chars"
            );
        }

        for standard in [
            "fs.read",
            "fs.list",
            "file.read",
            "read_file",
            "list_dir",
            "git.status",
            "git.diff",
            "task.get",
            "task.list",
            "ticket.get",
            "bug.list",
            "swarm.status",
            "memory.search",
        ] {
            assert_eq!(
                tool_output_inline_char_limit(standard),
                12_000,
                "standard tool `{standard}` must cap at 12,000 chars"
            );
        }

        for fallback in ["plan.update", "turn.end", "custom.unknown_tool", ""] {
            assert_eq!(
                tool_output_inline_char_limit(fallback),
                12_000,
                "fallback tool `{fallback}` must default to 12,000 chars"
            );
        }
    }
}
