//! Executes filesystem, shell, and code-intelligence tools within a supplied ToolContext.
//! run_tool_operator and its cancelable variant dispatch calls to tool implementations.
//! Helpers own path sandboxing, tool registration, safety checks, and shell semantics.
//! Uses ha-types and ha-code-intel; task lifecycle and orchestration remain with callers.
mod fs_sandbox;
mod readonly_plan;
mod registry;
mod safety_guard;
mod shell_semantic;
pub mod shell_snapshot;
use fs_sandbox::{check_shell_command_workspace_paths, check_workspace_boundary};
use ha_types::{FileChangeRecord, SandboxConfig, SandboxMode, ToolCall, ToolResult, ToolSemantic};
pub use fs_sandbox::{
    build_line_diff, detect_bulk_delete_shell_command, discover_linked_git_worktree_roots,
    extract_outside_workspace_path, writable_roots, ShellGuardRejection,
};
pub use readonly_plan::{is_readonly_safe_shell_command, plan_readonly_exec, ReadonlyExecPlan};
pub use registry::{core_tool_definitions, core_tool_definitions_for_role, is_permission_block_error, is_pure_readonly_tool};
pub use safety_guard::{
    detect_dangerous_file_write, detect_dangerous_file_write_with_workspace,
    detect_dangerous_shell_command, detect_dangerous_shell_command_with_config,
    validate_safety_guard_config,
};
pub use shell_semantic::{
    classify_shell_tool_category, export_shell_grammar_schema_json, is_shell_wrapper_tool,
    parse_shell_command, parse_shell_tool_call, SHELL_SETUP_BUILTINS, SHELL_SUBCOMMAND_CLI_TABLE,
    SHELL_WRAPPER_TOOLS,
};
pub(crate) use shell_semantic::denied_result;
use shell_semantic::{classify_tool_category, fail_result, fail_result_with_capability};
pub use shell_snapshot::{diff_snapshots, snapshot_workspace, WorkspaceSnapshot};
use std::{fs, path::Path, time::Duration};
use tokio::{process::Command, sync::watch};
pub struct ToolContext<'a> {
    pub task_id: &'a str,
    pub agent_key: Option<&'a str>,
    pub workspace_root: &'a Path,
    pub logs_root: Option<&'a Path>,
    pub sandbox: &'a SandboxConfig,
}
fn arg_str<'a>(call: &'a ToolCall, key: &str) -> Option<&'a str> {
    call.arguments.get(key).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty())
}
fn arg_usize(call: &ToolCall, key: &str) -> Option<usize> {
    call.arguments.get(key).and_then(|v| v.as_u64()).and_then(|n| usize::try_from(n).ok())
}
pub const DEFAULT_SHELL_TIMEOUT_MS: u64 = 180_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum IncludeTextFlag {
    Never,
    Always,
    WhenTrue,
    UnlessFalse,
}

struct CodeIntelCliSpec {
    tool: &'static str,
    subcmd: &'static str,
    primary_flag: Option<(&'static str, &'static [&'static str])>,
    str_flags: &'static [(&'static str, &'static str)],
    num_flags: &'static [(&'static str, &'static str)],
    include_text: IncludeTextFlag,
}

const fn ci_spec(
    tool: &'static str,
    subcmd: &'static str,
    primary_flag: Option<(&'static str, &'static [&'static str])>,
    str_flags: &'static [(&'static str, &'static str)],
    num_flags: &'static [(&'static str, &'static str)],
    include_text: IncludeTextFlag,
) -> CodeIntelCliSpec {
    CodeIntelCliSpec { tool, subcmd, primary_flag, str_flags, num_flags, include_text }
}

const CODE_INTEL_CLI_SPEC_TABLE: &[CodeIntelCliSpec] = &[
    ci_spec("code.search", "search", Some(("--query", &["query", "pattern"])), &[("--scope", "scope")], &[("--limit", "limit")], IncludeTextFlag::Always),
    ci_spec("code.symbols", "symbols", None, &[("--scope", "scope"), ("--language", "language"), ("--symbol", "symbol"), ("--file", "file")], &[("--limit", "limit")], IncludeTextFlag::WhenTrue),
    ci_spec("code.calls", "calls", Some(("--entry-symbol", &["entrySymbol", "symbol"])), &[("--entry-file", "entryFile"), ("--direction", "direction"), ("--scope", "scope")], &[("--max-depth", "maxDepth"), ("--limit", "limit")], IncludeTextFlag::Never),
    ci_spec("code.value_flow", "value-flow", Some(("--anchor-symbol", &["anchorSymbol", "symbol"])), &[("--anchor-file", "anchorFile"), ("--direction", "direction"), ("--scope", "scope")], &[("--limit", "limit")], IncludeTextFlag::Never),
    ci_spec("code.query", "query", Some(("--symbol", &["symbol", "query"])), &[("--scope", "scope"), ("--file", "file")], &[("--max-depth", "maxDepth"), ("--limit", "limit")], IncludeTextFlag::UnlessFalse),
];

#[cfg(unix)]
async fn stop_process_group(child: &mut tokio::process::Child, pid: Option<u32>) -> Result<(), String> {
    let pid = pid.ok_or_else(|| "process group ID unavailable".to_string())?;
    let output = Command::new("/bin/kill").args(["-KILL", "--", &format!("-{pid}")])
        .output().await.map_err(|e| format!("signal process group {pid}: {e}"))?;
    if !output.status.success() {
        return Err(format!("signal process group {pid}: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    child.wait().await.map_err(|e| format!("wait for shell {pid}: {e}"))?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let output = Command::new("/bin/ps").args(["-axo", "pgid="]).output().await
            .map_err(|e| format!("inspect process group {pid}: {e}"))?;
        if !output.status.success() {
            return Err(format!("inspect process group {pid}: {}", String::from_utf8_lossy(&output.stderr).trim()));
        }
        let lines = std::str::from_utf8(&output.stdout).map_err(|e| format!("inspect process group {pid}: {e}"))?;
        if !lines.lines().any(|line| line.trim() == pid.to_string()) { return Ok(()); }
        if tokio::time::Instant::now() >= deadline { return Err(format!("process group {pid} still exists after termination")); }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(not(unix))]
async fn stop_process_group(_child: &mut tokio::process::Child, _pid: Option<u32>) -> Result<(), String> {
    Err("cannot verify subprocess group termination on this platform".into())
}

/// Pure tool execution operator for filesystem, shell (with Turbo guard), and in-process Rust code-intel.
pub async fn run_tool_operator(ctx: &ToolContext<'_>, call: &ToolCall) -> ToolResult {
    run_tool_operator_with_cancel(ctx, call, None, None).await
}
/// Cancelable tool execution operator. Shell commands are never force-killed on an arbitrary
/// default timer; a timeout applies only when explicitly requested via `timeoutMs` (call arg or override).
pub async fn run_tool_operator_with_cancel(
    ctx: &ToolContext<'_>,
    call: &ToolCall,
    mut abort_rx: Option<watch::Receiver<bool>>,
    shell_timeout_ms: Option<u64>,
) -> ToolResult {
    let name = call.name.as_str();
    let mut file_changes: Vec<FileChangeRecord> = Vec::new();
    let result: Result<String, String> = match name {
        "read_file" | "file.read" => {
            let Some(path_arg) = arg_str(call, "path") else {
                return fail_result(call, "path is required for read_file");
            };
            match check_workspace_boundary(ctx.workspace_root, path_arg, ctx.sandbox, false) {
                Ok(p) => match fs::read_to_string(&p) {
                    Ok(text) => Ok(text),
                    Err(e) => return io_failure(call, &format!("read {}", p.display()), e),
                },
                Err(e) => return denied_result(call, &e),
            }
        }
        "write_file" | "file.write" => {
            if ctx.sandbox.mode == SandboxMode::ReadOnly {
                return denied_result(call, "sandbox: read-only mode forbids write_file");
            }
            let Some(path_arg) = arg_str(call, "path") else {
                return fail_result(call, "path is required for write_file");
            };
            let content = call.arguments.get("content").and_then(|v| v.as_str()).unwrap_or("");
            match check_workspace_boundary(ctx.workspace_root, path_arg, ctx.sandbox, true) {
                Ok(p) => {
                    if let Some(reason) = detect_dangerous_file_write_with_workspace(
                        &p,
                        ctx.workspace_root,
                        &ctx.sandbox.safety_guard,
                    ) {
                        return denied_result(call, &format!("safety guard blocked file write: {reason}"));
                    }
                    let before = match fs::read(&p) {
                        Ok(text) => Some(text),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                        Err(e) => return io_failure(call, &format!("read {}", p.display()), e),
                    };
                    if let Some(parent) = p.parent() {
                        if let Err(e) = fs::create_dir_all(parent) {
                            return io_failure(call, &format!("create {}", parent.display()), e);
                        }
                    }
                    let fc = shell_snapshot::byte_record(path_arg, before.as_deref(), Some(content.as_bytes()));
                    if let Err(e) = fs::write(&p, content) {
                        return io_failure(call, &format!("write {}", p.display()), e);
                    }
                    let message = format!("wrote {} (+{} -{})", p.display(), fc.added, fc.removed);
                    file_changes.push(fc);
                    Ok(message)
                }
                Err(e) => return denied_result(call, &e),
            }
        }
        "edit_file" | "file.edit" => {
            if ctx.sandbox.mode == SandboxMode::ReadOnly {
                return denied_result(call, "sandbox: read-only mode forbids edit_file");
            }
            let Some(path_arg) = arg_str(call, "path") else {
                return fail_result(call, "path is required for edit_file");
            };
            let old_text = call
                .arguments
                .get("oldText")
                .or_else(|| call.arguments.get("old_text"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let new_text = call
                .arguments
                .get("newText")
                .or_else(|| call.arguments.get("new_text"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            match check_workspace_boundary(ctx.workspace_root, path_arg, ctx.sandbox, true) {
                Ok(p) => {
                    if let Some(reason) = detect_dangerous_file_write_with_workspace(
                        &p,
                        ctx.workspace_root,
                        &ctx.sandbox.safety_guard,
                    ) {
                        return denied_result(call, &format!("safety guard blocked file edit: {reason}"));
                    }
                    match fs::read_to_string(&p) {
                    Ok(orig) => {
                        if !orig.contains(old_text) {
                            Err(format!("oldText not found in {}", p.display()))
                        } else {
                            let updated = orig.replacen(old_text, new_text, 1);
                            let fc = build_line_diff(path_arg, &orig, &updated);
                            if let Err(e) = fs::write(&p, &updated) {
                                return io_failure(call, &format!("edit {}", p.display()), e);
                            }
                            let message = format!("edited {} (+{} -{})", p.display(), fc.added, fc.removed);
                            file_changes.push(fc);
                            Ok(message)
                        }
                    }
                    Err(e) => return io_failure(call, &format!("read {}", p.display()), e),
                    }
                }
                Err(e) => return denied_result(call, &e),
            }
        }
        "exec_command" | "shell" => {
            let Some(cmd) = arg_str(call, "command").or_else(|| arg_str(call, "cmd")) else {
                return fail_result(call, "command is required for exec_command");
            };
            // ReadOnly admission is a property of the *command class*, not of the sandbox alone: a
            // command whose every segment is proven read-only runs, everything else is refused with
            // the unchanged wording. Admission and execution share one plan (see `readonly_plan`).
            if ctx.sandbox.mode == SandboxMode::ReadOnly
                && plan_readonly_exec(cmd, ctx.workspace_root).is_none()
            {
                return readonly_plan::readonly_refusal(call);
            }
            // The command-class guard runs FIRST: a bulk/recursive/wildcard/multi-target delete is a
            // human-only capability, and this guard is the single source that knows it. Letting the
            // generic safety guard answer first would replace the capability-tagged refusal with an
            // untagged `rm -rf` rule hit, so the approval layer would fall back to the ordinary
            // implicit→explicit chain and the `approve → retry → blocked` loop would survive.
            // Both guards still refuse; only the *attribution* of the refusal is ordered here.
            let boundary = check_shell_command_workspace_paths(cmd, ctx.workspace_root, ctx.sandbox);
            if let Err(rejection) = &boundary {
                if rejection.capability.is_some() {
                    return fail_result_with_capability(call, rejection);
                }
            }
            if let Some(reason) = detect_dangerous_shell_command_with_config(cmd, &ctx.sandbox.safety_guard) {
                return denied_result(
                    call,
                    &format!("safety guard blocked dangerous command (requires explicit refusal or authorization): {reason}"),
                );
            }
            if let Err(rejection) = boundary {
                return fail_result_with_capability(call, &rejection);
            }
            let explicit_timeout_ms = call
                .arguments
                .get("timeoutMs")
                .and_then(|v| v.as_u64())
                .or_else(|| {
                    call.arguments
                        .get("timeoutSecs")
                        .and_then(|v| v.as_u64())
                        .map(|s| s.saturating_mul(1000))
                })
                .or(shell_timeout_ms);
            let effective_timeout_ms = explicit_timeout_ms.unwrap_or(DEFAULT_SHELL_TIMEOUT_MS).max(100);
            // ReadOnly executes exactly the admitted plan (never the raw text through bash), so the
            // argv that passed the whitelist is the argv that runs.
            if ctx.sandbox.mode == SandboxMode::ReadOnly {
                match readonly_plan::exec_readonly_shell(
                    cmd,
                    ctx.workspace_root,
                    Some(effective_timeout_ms),
                    abort_rx.as_mut(),
                )
                .await
                {
                    Ok(out) => Ok(out),
                    Err(e) => Err(e),
                }
            } else {
            let before = match shell_snapshot::snapshot_ctx(ctx) {
                Ok(s) => s,
                Err(e) => return fail_result(call, &e),
            };
            let needs_os_write_sandbox = !ctx.sandbox.restricted_write_dirs.is_empty()
                || !ctx.sandbox.readonly_protected_dirs.is_empty();
            let mut cmd_builder = if needs_os_write_sandbox {
                #[cfg(target_os = "macos")]
                {
                    if Path::new("/usr/bin/sandbox-exec").exists() {
                        let profile = match fs_sandbox::build_macos_write_scope_seatbelt_profile(
                            ctx.workspace_root,
                            ctx.sandbox,
                        ) { Ok(profile) => profile, Err(e) => return fail_result(call, &e) };
                        let mut sb_cmd = Command::new("/usr/bin/sandbox-exec");
                        sb_cmd.arg("-p").arg(profile).arg("/bin/bash").arg("-lc").arg(cmd);
                        sb_cmd
                    } else {
                        return denied_result(call, "sandbox: OS-level write-scope isolation (/usr/bin/sandbox-exec) is unavailable; refusing unsandboxed subprocess execution");
                    }
                }
                #[cfg(not(target_os = "macos"))]
                {
                    return denied_result(call, "sandbox: OS-level write-scope isolation is unavailable on this host; refusing unsandboxed subprocess execution");
                }
            } else {
                let mut bash_cmd = Command::new("/bin/bash");
                bash_cmd.arg("-lc").arg(cmd);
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
                    use tokio::io::AsyncReadExt;
                    let child_pid = child.id();
                    let stdout = child.stdout.take();
                    let stderr = child.stderr.take();
                    let read_pipe = |pipe: Option<tokio::process::ChildStdout>| async move {
                        let mut bytes = Vec::new();
                        if let Some(mut pipe) = pipe { pipe.read_to_end(&mut bytes).await.map_err(|e| e.to_string())?; }
                        Ok::<_, String>(bytes)
                    };
                    let mut stdout = tokio::spawn(read_pipe(stdout));
                    let mut stderr = tokio::spawn(async move {
                        let mut bytes = Vec::new();
                        if let Some(mut pipe) = stderr { pipe.read_to_end(&mut bytes).await.map_err(|e| e.to_string())?; }
                        Ok::<_, String>(bytes)
                    });
                    let cancellation = async {
                        if let Some(rx) = abort_rx.as_mut() {
                            while !*rx.borrow() {
                                if rx.changed().await.is_err() { std::future::pending::<()>().await; }
                            }
                        } else { std::future::pending::<()>().await; }
                    };
                    let outcome = tokio::select! {
                        biased;
                        _ = cancellation => Err("shell cancelled: task aborted".to_string()),
                        _ = tokio::time::sleep(Duration::from_millis(effective_timeout_ms)) => Err(format!(
                            "shell timed out after {effective_timeout_ms}ms (default {DEFAULT_SHELL_TIMEOUT_MS}ms / 3m; pass timeoutMs or timeoutSecs if a longer command is genuinely needed)")),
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
                            let combined = format!("{}{}", String::from_utf8_lossy(&stdout), String::from_utf8_lossy(&stderr)).trim().to_string();
                            let process_error = (!status.success()).then(|| format!("Command failed (exit code {}):\n{combined}", status.code().unwrap_or(-1)));
                            file_changes = match shell_snapshot::snapshot_ctx(ctx)
                                .and_then(|after| shell_snapshot::diff_snapshots(&before, &after)) {
                                Ok(changes) => changes,
                                Err(e) => return fail_result(call, &match process_error {
                                    Some(reason) => format!("{reason}\nFile evidence collection failed: {e}"),
                                    None => format!("File evidence collection failed: {e}"),
                                }),
                            };
                            match process_error { Some(reason) => Err(reason), None => Ok(if combined.is_empty() { "(no output)".into() } else { combined }) }
                        }
                        Err(reason) => {
                            stdout.abort();
                            stderr.abort();
                            let stopped = stop_process_group(&mut child, child_pid).await;
                            // A vanished process group never proves that descendants which left
                            // the group have stopped, so observed differences stay unregistered
                            // and the uncertainty is reported together with the original error.
                            let detail = match stopped {
                                Ok(()) => "process group confirmed gone; descendant termination not provable".to_string(),
                                Err(e) => format!("process termination not confirmed: {e}"),
                            };
                            Err(format!("{reason}\nFile changes unregistered (uncertain stop): {detail}"))
                        }
                    }
                }
                Err(e) => return io_failure(call, "shell spawn failed", e),
            }
            }
        }
        _ if CODE_INTEL_CLI_SPEC_TABLE.iter().any(|s| s.tool == name) => {
            let spec = CODE_INTEL_CLI_SPEC_TABLE.iter().find(|s| s.tool == name).unwrap();
            let repo = fs::canonicalize(ctx.workspace_root)
                .unwrap_or_else(|_| ctx.workspace_root.to_path_buf())
                .display()
                .to_string();
            let mut cli_args: Vec<String> = vec![spec.subcmd.into(), "--repo".into(), repo];
            if let Some((flag, keys)) = spec.primary_flag {
                let val = keys.iter().find_map(|k| arg_str(call, k)).unwrap_or("");
                cli_args.extend([flag.into(), val.into()]);
            }
            for &(flag, key) in spec.str_flags {
                if let Some(v) = arg_str(call, key) {
                    cli_args.extend([flag.into(), v.into()]);
                }
            }
            for &(flag, key) in spec.num_flags {
                if let Some(n) = arg_usize(call, key) {
                    cli_args.extend([flag.into(), n.to_string()]);
                }
            }
            let inc = call.arguments.get("includeText").and_then(|v| v.as_bool());
            if matches!(
                (spec.include_text, inc),
                (IncludeTextFlag::Always, _)
                    | (IncludeTextFlag::WhenTrue, Some(true))
                    | (IncludeTextFlag::UnlessFalse, None | Some(true))
            ) {
                cli_args.push("--include-text".into());
            }
            let logs_root_owned = ctx.logs_root.map(|p| p.to_path_buf());
            let task_id_owned = ctx.task_id.to_string();
            let agent_key_owned = ctx.agent_key.map(|s| s.to_string());
            let mut handle = tokio::task::spawn_blocking(move || {
                ha_code_intel::execute_with_logging(
                    &cli_args,
                    logs_root_owned.as_deref(),
                    Some(&task_id_owned),
                    agent_key_owned.as_deref(),
                )
            });
            let timeout = tokio::time::sleep(std::time::Duration::from_secs(30));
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
        other => Err(format!("unknown tool: {other}")),
    };
    let model_purpose = arg_str(call, "purpose")
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let parsed_shell = parse_shell_tool_call(call);
    match result {
        Ok(output) => {
            let diff = file_changes.first().and_then(|fc| fc.diff.clone());
            let (category, title, action) = if let Some(ref sh) = parsed_shell {
                (
                    classify_shell_tool_category(sh).to_string(),
                    model_purpose.unwrap_or(&sh.display_name).to_string(),
                    Some(sh.display_command.clone()),
                )
            } else {
                (
                    classify_tool_category(name).to_string(),
                    model_purpose.unwrap_or(name).to_string(),
                    if model_purpose.is_some() { Some(name.into()) } else { None },
                )
            };
            ToolResult {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                ok: true,
                output,
                semantic: Some(ToolSemantic {
                    category,
                    title,
                    action,
                    status: "succeeded".into(),
                    summary: None,
                    diff,
                    file_changes,
                    permission_blocked: false,
                    blocked_capability: None,
                    shell_tool: parsed_shell,
                }),
            }
        }
        Err(err) => {
            let mut failed = fail_result(call, &err);
            if let Some(semantic) = failed.semantic.as_mut() { semantic.file_changes = file_changes; }
            failed
        },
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
    #[tokio::test]
    async fn absolute_workspace_write_under_var_is_allowed_but_sibling_and_symlink_escape_are_denied() {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let temp_root = std::env::temp_dir();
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
        let tmpdir = std::env::temp_dir();
        assert!(
            tmpdir.starts_with("/var")
                || tmpdir.starts_with("/private/var")
                || !cfg!(target_os = "macos"),
            "probe assumption: macOS $TMPDIR lives under /var (got {})",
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
}
