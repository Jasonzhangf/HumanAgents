use ha_types::{FileChangeRecord, SandboxConfig, SandboxMode, ToolCall, ToolDefinition, ToolResult, ToolSemantic};
use regex::Regex;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::watch;

pub struct ToolContext<'a> {
    pub task_id: &'a str,
    pub agent_key: Option<&'a str>,
    pub workspace_root: &'a Path,
    pub logs_root: Option<&'a Path>,
    pub sandbox: &'a SandboxConfig,
}

fn strip_heredoc_bodies(cmd: &str) -> String {
    static HEREDOC_RE: OnceLock<Regex> = OnceLock::new();
    let re = HEREDOC_RE
        .get_or_init(|| Regex::new(r#"<<-?\s*['"]?([A-Za-z_][A-Za-z0-9_]*)['"]?"#).unwrap());
    let mut out = Vec::new();
    let mut terminator: Option<String> = None;
    for line in cmd.lines() {
        if let Some(term) = &terminator {
            if line.trim() == term {
                terminator = None;
            }
            continue;
        }
        out.push(line);
        if let Some(cap) = re.captures(line) {
            if let Some(m) = cap.get(1) {
                terminator = Some(m.as_str().to_string());
            }
        }
    }
    out.join("\n")
}

/// Turbo Mode safety guard: blocks bulk destructive deletions and high-risk system/process commands
/// while ignoring heredoc bodies.
pub fn detect_dangerous_shell_command(cmd: &str) -> Option<&'static str> {
    static RULES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let rules = RULES.get_or_init(|| {
        vec![
            (Regex::new(r"\brm\s+(?:-[a-zA-Z]*[rR][a-zA-Z]*|--recursive)\b[^\n;|&]*(?:\s+(?:/(?:\s|$|\*)|~(?:/|\s|$|\*)|\$HOME\b|\.\.(?:/|\s|$)|\*|\.(?:\s|$)))").unwrap(), "批量/根目录递归删除 (rm -rf)"),
            (Regex::new(r"\bsudo\s+rm\b").unwrap(), "特权删除命令 (sudo rm)"),
            (Regex::new(r"\bfind\b[^\n;|&]*(?:-delete\b|-exec\s+rm\b)").unwrap(), "批量查找删除 (find -delete / -exec rm)"),
            (Regex::new(r"\bgit\s+clean\s+-[a-zA-Z]*f[a-zA-Z]*d").unwrap(), "批量清理未跟踪文件 (git clean -fd)"),
            (Regex::new(r"\bgit\s+reset\s+--hard\b").unwrap(), "破坏性重置工作区 (git reset --hard)"),
            (Regex::new(r"\bgit\s+push\b[^\n;|&]*(?:--force\b|-f\b)[^\n;|&]*(?:\bmain\b|\bmaster\b)").unwrap(), "强制推送主分支 (git push --force)"),
            (Regex::new(r"\btmux\s+(?:kill-server\b|kill-session\s+-a\b)").unwrap(), "终止全部 tmux 会话 (tmux kill-server / kill-session -a)"),
            (Regex::new(r"\b(?:killall|pkill)\b").unwrap(), "批量终止进程 (killall / pkill)"),
            (Regex::new(r"\b(?:mkfs(?:\.[a-z0-9]+)?|shutdown|reboot|halt|poweroff)\b").unwrap(), "高危系统/磁盘命令"),
            (Regex::new(r"\bdd\b[^\n;|&]*\bof=/dev/").unwrap(), "直接写设备文件 (dd of=/dev/...)"),
            (Regex::new(r"\btccutil\s+reset\b").unwrap(), "系统隐私权限重置 (tccutil reset)"),
        ]
    });
    let effective = strip_heredoc_bodies(cmd);
    for (re, reason) in rules {
        if re.is_match(&effective) {
            return Some(reason);
        }
    }
    None
}

fn resolve_target_path(workspace_root: &Path, raw: &str, sandbox: &SandboxConfig) -> Result<PathBuf, String> {
    let p = Path::new(raw);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        workspace_root.join(p)
    };
    if matches!(sandbox.mode, SandboxMode::Turbo | SandboxMode::Unrestricted) {
        return Ok(joined);
    }
    let root_canon = fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
    let target_canon = fs::canonicalize(&joined).unwrap_or_else(|_| joined.clone());
    if target_canon.starts_with(&root_canon) {
        return Ok(joined);
    }
    for extra in &sandbox.extra_allowed_paths {
        let ep = fs::canonicalize(extra).unwrap_or_else(|_| PathBuf::from(extra));
        if target_canon.starts_with(&ep) {
            return Ok(joined);
        }
    }
    Err(format!("sandbox: path outside workspace: {}", joined.display()))
}

fn arg_str<'a>(call: &'a ToolCall, key: &str) -> Option<&'a str> {
    call.arguments.get(key).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty())
}

fn arg_usize(call: &ToolCall, key: &str) -> Option<usize> {
    call.arguments.get(key).and_then(|v| v.as_u64()).and_then(|n| usize::try_from(n).ok())
}

/// Builds a concise line-level diff (`+line` / `-line`) trimming common prefix and suffix lines.
pub fn build_line_diff(path: &str, before: &str, after: &str) -> FileChangeRecord {
    let old_lines: Vec<&str> = if before.is_empty() { Vec::new() } else { before.lines().collect() };
    let new_lines: Vec<&str> = if after.is_empty() { Vec::new() } else { after.lines().collect() };

    let mut prefix = 0usize;
    let min_len = old_lines.len().min(new_lines.len());
    while prefix < min_len && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < (old_lines.len() - prefix)
        && suffix < (new_lines.len() - prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid = &old_lines[prefix..old_lines.len() - suffix];
    let new_mid = &new_lines[prefix..new_lines.len() - suffix];
    let removed = old_mid.len();
    let added = new_mid.len();

    let mut diff_lines: Vec<String> = vec![format!("--- {path}"), format!("+++ {path}")];
    let ctx_start = prefix.saturating_sub(2);
    for line in &old_lines[ctx_start..prefix] {
        diff_lines.push(format!(" {line}"));
    }
    for line in old_mid {
        diff_lines.push(format!("- {line}"));
    }
    for line in new_mid {
        diff_lines.push(format!("+ {line}"));
    }
    let suf_start = old_lines.len() - suffix;
    let suf_end = (suf_start + 2).min(old_lines.len());
    for line in &old_lines[suf_start..suf_end] {
        diff_lines.push(format!(" {line}"));
    }

    FileChangeRecord {
        path: path.to_string(),
        added,
        removed,
        diff: Some(diff_lines.join("\n")),
    }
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
    let mut file_change: Option<FileChangeRecord> = None;
    let result: Result<String, String> = match name {
        "file.read" => {
            let Some(path_arg) = arg_str(call, "path") else {
                return fail_result(call, "path is required for file.read");
            };
            match resolve_target_path(ctx.workspace_root, path_arg, ctx.sandbox) {
                Ok(p) => fs::read_to_string(&p).map_err(|e| format!("read {}: {e}", p.display())),
                Err(e) => Err(e),
            }
        }
        "file.write" => {
            if ctx.sandbox.mode == SandboxMode::ReadOnly {
                return fail_result(call, "sandbox: read-only mode forbids file.write");
            }
            let Some(path_arg) = arg_str(call, "path") else {
                return fail_result(call, "path is required for file.write");
            };
            let content = call.arguments.get("content").and_then(|v| v.as_str()).unwrap_or("");
            match resolve_target_path(ctx.workspace_root, path_arg, ctx.sandbox) {
                Ok(p) => {
                    let before = fs::read_to_string(&p).unwrap_or_default();
                    if let Some(parent) = p.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    let fc = build_line_diff(path_arg, &before, content);
                    let res = fs::write(&p, content)
                        .map(|_| format!("wrote {} (+{} -{})", p.display(), fc.added, fc.removed))
                        .map_err(|e| format!("write {}: {e}", p.display()));
                    if res.is_ok() {
                        file_change = Some(fc);
                    }
                    res
                }
                Err(e) => Err(e),
            }
        }
        "file.edit" => {
            if ctx.sandbox.mode == SandboxMode::ReadOnly {
                return fail_result(call, "sandbox: read-only mode forbids file.edit");
            }
            let Some(path_arg) = arg_str(call, "path") else {
                return fail_result(call, "path is required for file.edit");
            };
            let old_text = call.arguments.get("oldText").and_then(|v| v.as_str()).unwrap_or("");
            let new_text = call.arguments.get("newText").and_then(|v| v.as_str()).unwrap_or("");
            match resolve_target_path(ctx.workspace_root, path_arg, ctx.sandbox) {
                Ok(p) => match fs::read_to_string(&p) {
                    Ok(orig) => {
                        if !orig.contains(old_text) {
                            Err(format!("oldText not found in {}", p.display()))
                        } else {
                            let updated = orig.replacen(old_text, new_text, 1);
                            let fc = build_line_diff(path_arg, &orig, &updated);
                            let res = fs::write(&p, &updated)
                                .map(|_| format!("edited {} (+{} -{})", p.display(), fc.added, fc.removed))
                                .map_err(|e| format!("edit {}: {e}", p.display()));
                            if res.is_ok() {
                                file_change = Some(fc);
                            }
                            res
                        }
                    }
                    Err(e) => Err(format!("read {}: {e}", p.display())),
                },
                Err(e) => Err(e),
            }
        }
        "shell" => {
            if ctx.sandbox.mode == SandboxMode::ReadOnly {
                return fail_result(call, "sandbox: read-only mode forbids shell");
            }
            let Some(cmd) = arg_str(call, "command") else {
                return fail_result(call, "command is required for shell");
            };
            if ctx.sandbox.mode == SandboxMode::Turbo {
                if let Some(reason) = detect_dangerous_shell_command(cmd) {
                    return fail_result(call, &format!("turbo safety guard blocked command: {reason}"));
                }
            }
            let explicit_timeout_ms = call
                .arguments
                .get("timeoutMs")
                .and_then(|v| v.as_u64())
                .or(shell_timeout_ms);
            let mut cmd_builder = Command::new("/bin/bash");
            cmd_builder
                .arg("-lc")
                .arg(cmd)
                .current_dir(ctx.workspace_root)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);
            match cmd_builder.spawn() {
                Ok(child) => {
                    let wait_fut = async {
                        if let Some(ms) = explicit_timeout_ms {
                            match tokio::time::timeout(
                                Duration::from_millis(ms.max(100)),
                                child.wait_with_output(),
                            )
                            .await
                            {
                                Ok(Ok(out)) => Ok(out),
                                Ok(Err(e)) => Err(format!("shell wait failed: {e}")),
                                Err(_) => Err(format!("shell timed out after {ms}ms")),
                            }
                        } else {
                            child
                                .wait_with_output()
                                .await
                                .map_err(|e| format!("shell wait failed: {e}"))
                        }
                    };
                    let outcome = if let Some(ref mut rx) = abort_rx {
                        tokio::select! {
                            biased;
                            _ = async {
                                while !*rx.borrow() {
                                    if rx.changed().await.is_err() {
                                        std::future::pending::<()>().await;
                                    }
                                }
                            } => Err("shell cancelled: task aborted".to_string()),
                            res = wait_fut => res,
                        }
                    } else {
                        wait_fut.await
                    };
                    match outcome {
                        Ok(out) => {
                            let stdout = String::from_utf8_lossy(&out.stdout);
                            let stderr = String::from_utf8_lossy(&out.stderr);
                            let combined = format!("{stdout}{stderr}").trim().to_string();
                            if out.status.success() {
                                Ok(if combined.is_empty() { "(no output)".into() } else { combined })
                            } else {
                                let code = out.status.code().unwrap_or(-1);
                                Err(format!("Command failed (exit code {code}):\n{combined}"))
                            }
                        }
                        Err(e) => Err(e),
                    }
                }
                Err(e) => Err(format!("shell spawn failed: {e}")),
            }
        }
        "code.search" | "code.symbols" | "code.calls" | "code.value_flow" | "code.query" => {
            let repo = fs::canonicalize(ctx.workspace_root)
                .unwrap_or_else(|_| ctx.workspace_root.to_path_buf())
                .display()
                .to_string();
            let mut cli_args: Vec<String> = Vec::new();
            match name {
                "code.search" => {
                    cli_args.extend(["search".into(), "--repo".into(), repo]);
                    let q = arg_str(call, "query").or_else(|| arg_str(call, "pattern")).unwrap_or("");
                    cli_args.extend(["--query".into(), q.into(), "--include-text".into()]);
                    if let Some(s) = arg_str(call, "scope") {
                        cli_args.extend(["--scope".into(), s.into()]);
                    }
                    if let Some(lim) = arg_usize(call, "limit") {
                        cli_args.extend(["--limit".into(), lim.to_string()]);
                    }
                }
                "code.symbols" => {
                    cli_args.extend(["symbols".into(), "--repo".into(), repo]);
                    if let Some(s) = arg_str(call, "scope") { cli_args.extend(["--scope".into(), s.into()]); }
                    if let Some(l) = arg_str(call, "language") { cli_args.extend(["--language".into(), l.into()]); }
                    if let Some(sym) = arg_str(call, "symbol") { cli_args.extend(["--symbol".into(), sym.into()]); }
                    if let Some(f) = arg_str(call, "file") { cli_args.extend(["--file".into(), f.into()]); }
                    if call.arguments.get("includeText").and_then(|v| v.as_bool()) == Some(true) {
                        cli_args.push("--include-text".into());
                    }
                    if let Some(lim) = arg_usize(call, "limit") { cli_args.extend(["--limit".into(), lim.to_string()]); }
                }
                "code.calls" => {
                    cli_args.extend(["calls".into(), "--repo".into(), repo]);
                    let sym = arg_str(call, "entrySymbol").or_else(|| arg_str(call, "symbol")).unwrap_or("");
                    cli_args.extend(["--entry-symbol".into(), sym.into()]);
                    if let Some(f) = arg_str(call, "entryFile") { cli_args.extend(["--entry-file".into(), f.into()]); }
                    if let Some(d) = arg_str(call, "direction") { cli_args.extend(["--direction".into(), d.into()]); }
                    if let Some(md) = arg_usize(call, "maxDepth") { cli_args.extend(["--max-depth".into(), md.to_string()]); }
                    if let Some(s) = arg_str(call, "scope") { cli_args.extend(["--scope".into(), s.into()]); }
                    if let Some(lim) = arg_usize(call, "limit") { cli_args.extend(["--limit".into(), lim.to_string()]); }
                }
                "code.value_flow" => {
                    cli_args.extend(["value-flow".into(), "--repo".into(), repo]);
                    let sym = arg_str(call, "anchorSymbol").or_else(|| arg_str(call, "symbol")).unwrap_or("");
                    cli_args.extend(["--anchor-symbol".into(), sym.into()]);
                    if let Some(f) = arg_str(call, "anchorFile") { cli_args.extend(["--anchor-file".into(), f.into()]); }
                    if let Some(d) = arg_str(call, "direction") { cli_args.extend(["--direction".into(), d.into()]); }
                    if let Some(s) = arg_str(call, "scope") { cli_args.extend(["--scope".into(), s.into()]); }
                    if let Some(lim) = arg_usize(call, "limit") { cli_args.extend(["--limit".into(), lim.to_string()]); }
                }
                "code.query" => {
                    cli_args.extend(["query".into(), "--repo".into(), repo]);
                    let sym = arg_str(call, "symbol").or_else(|| arg_str(call, "query")).unwrap_or("");
                    cli_args.extend(["--symbol".into(), sym.into()]);
                    if let Some(s) = arg_str(call, "scope") { cli_args.extend(["--scope".into(), s.into()]); }
                    if let Some(f) = arg_str(call, "file") { cli_args.extend(["--file".into(), f.into()]); }
                    if let Some(md) = arg_usize(call, "maxDepth") { cli_args.extend(["--max-depth".into(), md.to_string()]); }
                    if call.arguments.get("includeText").and_then(|v| v.as_bool()) != Some(false) {
                        cli_args.push("--include-text".into());
                    }
                    if let Some(lim) = arg_usize(call, "limit") { cli_args.extend(["--limit".into(), lim.to_string()]); }
                }
                _ => unreachable!(),
            }
            ha_code_intel::execute_with_logging(&cli_args, ctx.logs_root, Some(ctx.task_id), ctx.agent_key)
        }
        other => Err(format!("unknown tool: {other}")),
    };

    match result {
        Ok(output) => {
            let diff = file_change.as_ref().and_then(|fc| fc.diff.clone());
            ToolResult {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                ok: true,
                output,
                semantic: Some(ToolSemantic {
                    category: classify_tool_category(name).into(),
                    title: name.into(),
                    action: None,
                    status: "succeeded".into(),
                    summary: None,
                    diff,
                    file_change,
                }),
            }
        }
        Err(err) => fail_result(call, &err),
    }
}

/// Canonical tool schema table shared across all HumanAgent organ roles.
pub fn core_tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "file.read".into(),
            description: "Read a text file in the workspace.".into(),
            parameters: json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }),
        },
        ToolDefinition {
            name: "file.write".into(),
            description: "Create or overwrite a file in the workspace.".into(),
            parameters: json!({ "type": "object", "properties": { "path": { "type": "string" }, "content": { "type": "string" } }, "required": ["path", "content"] }),
        },
        ToolDefinition {
            name: "file.edit".into(),
            description: "Replace an exact substring in a file.".into(),
            parameters: json!({ "type": "object", "properties": { "path": { "type": "string" }, "oldText": { "type": "string" }, "newText": { "type": "string" } }, "required": ["path", "oldText", "newText"] }),
        },
        ToolDefinition {
            name: "shell".into(),
            description: "Run a shell command in the workspace (git, build, test, runtime). Prefer code.* and file.read for code/text search.".into(),
            parameters: json!({ "type": "object", "properties": { "command": { "type": "string" } }, "required": ["command"] }),
        },
        ToolDefinition {
            name: "code.search".into(),
            description: "Fast in-process Rust text & non-code locator (.md, .toml, .json, logs, code).".into(),
            parameters: json!({ "type": "object", "properties": { "query": { "type": "string" }, "scope": { "type": "string" }, "limit": { "type": "number" } }, "required": ["query"] }),
        },
        ToolDefinition {
            name: "code.symbols".into(),
            description: "In-process Rust symbol declarations, imports, and cross-file references (TS/JS, Rust, Python, C++).".into(),
            parameters: json!({ "type": "object", "properties": { "symbol": { "type": "string" }, "scope": { "type": "string" }, "language": { "type": "string" }, "file": { "type": "string" }, "limit": { "type": "number" } } }),
        },
        ToolDefinition {
            name: "code.calls".into(),
            description: "In-process Rust call-graph / DAG tracer returning known and unresolved edges.".into(),
            parameters: json!({ "type": "object", "properties": { "entrySymbol": { "type": "string" }, "entryFile": { "type": "string" }, "direction": { "type": "string" }, "maxDepth": { "type": "number" }, "scope": { "type": "string" } }, "required": ["entrySymbol"] }),
        },
        ToolDefinition {
            name: "code.value_flow".into(),
            description: "In-process Rust value-flow tracer (write, mutate, param, return, read).".into(),
            parameters: json!({ "type": "object", "properties": { "anchorSymbol": { "type": "string" }, "anchorFile": { "type": "string" }, "direction": { "type": "string" }, "scope": { "type": "string" } }, "required": ["anchorSymbol"] }),
        },
        ToolDefinition {
            name: "code.query".into(),
            description: "1-shot in-process Rust composite locator returning declarations, refs, callers/callees, value-flow, and Markdown/text matches.".into(),
            parameters: json!({ "type": "object", "properties": { "symbol": { "type": "string" }, "scope": { "type": "string" }, "file": { "type": "string" }, "maxDepth": { "type": "number" }, "limit": { "type": "number" } }, "required": ["symbol"] }),
        },
        ToolDefinition {
            name: "scope.status".into(),
            description: "One-shot Manager Dashboard: subordinate tasks, concurrency budget (global/project/highConcurrency/availableSlots), and runtime statuses.".into(),
            parameters: json!({ "type": "object", "properties": { "projectId": { "type": "string" } } }),
        },
        ToolDefinition {
            name: "board.read".into(),
            description: "Read tasks and todos for a project.".into(),
            parameters: json!({ "type": "object", "properties": { "projectId": { "type": "string" } } }),
        },
        ToolDefinition {
            name: "session.list".into(),
            description: "List live and historical sessions/tasks for a project.".into(),
            parameters: json!({ "type": "object", "properties": { "projectId": { "type": "string" }, "limit": { "type": "number" } } }),
        },
        ToolDefinition {
            name: "checkpoint.read".into(),
            description: "Expand a 100-checkpoint hierarchical index layer or inspect a raw checkpoint.".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "checkpointId": { "type": "string" }, "indexId": { "type": "string" } } }),
        },
        ToolDefinition {
            name: "task.create".into(),
            description: "Create a managed task or parallel subagent (planner/reviewer/worker) with optional dependsOn and disjoint writeScope (no separate git worktree).".into(),
            parameters: json!({ "type": "object", "properties": { "title": { "type": "string" }, "directive": { "type": "string" }, "toAgentKey": { "type": "string" }, "parentTaskId": { "type": "string" }, "subagentRole": { "type": "string", "enum": ["planner", "reviewer", "worker"] }, "dependsOn": { "type": "array", "items": { "type": "string" } }, "writeScope": { "type": "array", "items": { "type": "string" } } }, "required": ["title", "directive"] }),
        },
        ToolDefinition {
            name: "task.inspect".into(),
            description: "Inspect live status, ownerEpoch, and checkpoints of a task.".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" } }, "required": ["taskId"] }),
        },
        ToolDefinition {
            name: "task.handoff".into(),
            description: "Atomically transfer task ownership via CAS ownerEpoch.".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "toOwner": { "type": "string" }, "stage": { "type": "string" }, "reason": { "type": "string" } }, "required": ["toOwner", "stage"] }),
        },
        ToolDefinition {
            name: "task.close".into(),
            description: "Close a task (permitted only for creator/manager/admin).".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "outcome": { "type": "string" }, "summary": { "type": "string" } }, "required": ["taskId"] }),
        },
        ToolDefinition {
            name: "ask.user".into(),
            description: "Ask the user a clarifying question (Explicit/CEO only).".into(),
            parameters: json!({ "type": "object", "properties": { "question": { "type": "string" } }, "required": ["question"] }),
        },
        ToolDefinition {
            name: "permission.request".into(),
            description: "Escalate a permission block to the parent layer / initiator / human for approval.".into(),
            parameters: json!({ "type": "object", "properties": { "reason": { "type": "string" } }, "required": ["reason"] }),
        },
        ToolDefinition {
            name: "approval.approve".into(),
            description: "Approve a blocked or waiting child task if within this agent's authority and resume execution.".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "note": { "type": "string" } }, "required": ["taskId"] }),
        },
        ToolDefinition {
            name: "approval.reject".into(),
            description: "Explicitly reject a blocked/waiting task approval, marking the task failed and closed.".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "note": { "type": "string" } }, "required": ["taskId"] }),
        },
        ToolDefinition {
            name: "approval.escalate".into(),
            description: "Escalate a pending approval to the next upper layer (parent/CEO/human) when lacking authority.".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "note": { "type": "string" } }, "required": ["taskId"] }),
        },
        ToolDefinition {
            name: "memory.commit_default".into(),
            description: "Commit a non-conflicting factual observation into Layer 1 stream memory.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" },
                    "title": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["title", "content"]
            }),
        },
        ToolDefinition {
            name: "memory.propose_approval".into(),
            description: "Propose a curated memory or Ontology/code/user-intent conflict resolution for user approval (user_preference, global_memory, or project_memory).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "scope": { "type": "string", "enum": ["user_preference", "global_memory", "project_memory"] },
                    "projectId": { "type": "string" },
                    "title": { "type": "string" },
                    "content": { "type": "string" },
                    "conflict": { "type": "string" }
                },
                "required": ["scope", "title", "content"]
            }),
        },
        ToolDefinition {
            name: "ticket.create".into(),
            description: "Create a structured internal ticket (bug, cross-project task delegation, or discussion) on a project and notify its Explicit Agent.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" },
                    "title": { "type": "string" },
                    "kind": { "type": "string", "enum": ["bug", "task", "discussion"] },
                    "description": { "type": "string" },
                    "assigneeAgentKey": { "type": "string" }
                },
                "required": ["title", "kind", "description"]
            }),
        },
        ToolDefinition {
            name: "ticket.list".into(),
            description: "List existing tickets for a project to avoid duplicate filings and inspect active issues/discussions.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" }
                }
            }),
        },
        ToolDefinition {
            name: "comm.send".into(),
            description: "Deliver a structured message to another agent (e.g. notify project explicit/implicit agent of semantic drift with autoFix=true).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "toAgentKey": { "type": "string" },
                    "subject": { "type": "string" },
                    "body": { "type": "string" },
                    "autoFix": { "type": "boolean" }
                },
                "required": ["toAgentKey", "body"]
            }),
        },
        ToolDefinition {
            name: "plan.update".into(),
            description: "Update the live checklist of sub-steps for the current task (supports pending, in_progress, done, edited, and removed steps; automatically tracks edits and marks dropped steps as removed).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "taskId": { "type": "string" },
                    "steps": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "title": { "type": "string" },
                                "status": { "type": "string", "enum": ["pending", "in_progress", "done", "edited", "removed", "failed", "skipped"] }
                            },
                            "required": ["title", "status"]
                        }
                    }
                },
                "required": ["steps"]
            }),
        },
        ToolDefinition {
            name: "checkpoint.search".into(),
            description: "Search and sort checkpoints by keyword, date (before / onDate), and time order (asc/desc) to locate records or preview candidates before pruning.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "keyword": { "type": "string" },
                    "before": { "type": "string", "description": "ISO date prefix e.g. 2026-12-02" },
                    "onDate": { "type": "string", "description": "ISO date prefix e.g. 2026-12-01" },
                    "sort": { "type": "string", "enum": ["desc", "asc"] }
                }
            }),
        },
        ToolDefinition {
            name: "checkpoint.edit".into(),
            description: "Edit a checkpoint's title (<=50 chars), summary, or detail.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "taskId": { "type": "string" },
                    "checkpointId": { "type": "string" },
                    "title": { "type": "string" },
                    "summary": { "type": "string" },
                    "detail": { "type": "string" }
                },
                "required": ["checkpointId"]
            }),
        },
        ToolDefinition {
            name: "checkpoint.prune".into(),
            description: "Remove checkpoints by checkpointIds, keyword, or date (before/onDate). Pass dryRun=true first to preview and confirm with the user before deleting.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "checkpointIds": { "type": "array", "items": { "type": "string" } },
                    "keyword": { "type": "string" },
                    "before": { "type": "string" },
                    "onDate": { "type": "string" },
                    "dryRun": { "type": "boolean" }
                }
            }),
        },
        ToolDefinition {
            name: "turn.end".into(),
            description: "Commit a 3-layer checkpoint (title <=50 chars, summary, detail) and deliver a clear Markdown userSummary to chat.".into(),
            parameters: json!({ "type": "object", "properties": { "outcome": { "type": "string", "enum": ["succeeded", "failed", "stopped"] }, "title": { "type": "string" }, "summary": { "type": "string" }, "detail": { "type": "string" }, "purpose": { "type": "string" }, "process": { "type": "string" }, "result": { "type": "string" }, "userSummary": { "type": "string" } }, "required": ["outcome", "summary"] }),
        },
    ]
}

fn classify_tool_category(name: &str) -> &'static str {
    match name {
        "file.read" => "read",
        "file.write" | "file.edit" => "write",
        "code.search" | "code.symbols" | "code.calls" | "code.value_flow" | "code.query" => "search",
        "shell" => "command",
        _ => "control",
    }
}

fn fail_result(call: &ToolCall, msg: &str) -> ToolResult {
    ToolResult {
        call_id: call.call_id.clone(),
        name: call.name.clone(),
        ok: false,
        output: msg.to_string(),
        semantic: Some(ToolSemantic {
            category: classify_tool_category(&call.name).into(),
            title: call.name.clone(),
            action: None,
            status: "failed".into(),
            summary: Some(msg.chars().take(160).collect()),
            diff: None,
            file_change: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::collections::BTreeMap;

    #[test]
    fn turbo_guard_blocks_dangerous_commands_and_allows_heredoc_bodies() {
        assert!(detect_dangerous_shell_command("rm -rf /").is_some());
        assert!(detect_dangerous_shell_command("git push --force origin main").is_some());
        assert!(detect_dangerous_shell_command("tmux kill-server").is_some());
        assert!(detect_dangerous_shell_command("cargo test --workspace").is_none());
        let heredoc = "cat <<'EOF' > notes.md\nNever run rm -rf / or tmux kill-server\nEOF";
        assert!(detect_dangerous_shell_command(heredoc).is_none());
    }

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
            &ToolCall {
                call_id: "c1".into(),
                name: "code.query".into(),
                arguments: args,
            },
        )
        .await;
        assert!(res.ok);
        assert!(res.output.contains("alpha_fn"));
        assert!(logs.join("code-intel.jsonl").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn cancels_blocking_shell_and_computes_minimal_top_insert_diff() {
        let diff = build_line_diff("a.txt", "line1\nline2\nline3\n", "inserted\nline1\nline2\nline3\n");
        assert_eq!(diff.added, 1);
        assert_eq!(diff.removed, 0);

        let dir = std::env::temp_dir().join(format!("ha-tool-cancel-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let sb = SandboxConfig::default();
        let ctx = ToolContext {
            task_id: "t-cancel",
            agent_key: Some("proj:implicit"),
            workspace_root: &dir,
            logs_root: None,
            sandbox: &sb,
        };
        let (tx, rx) = watch::channel(false);
        let started = std::time::Instant::now();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _ = tx.send(true);
        });
        let mut args = BTreeMap::new();
        args.insert("command".into(), Value::String("sleep 30".into()));
        let res = run_tool_operator_with_cancel(
            &ctx,
            &ToolCall {
                call_id: "c-cancel".into(),
                name: "shell".into(),
                arguments: args,
            },
            Some(rx),
            None,
        )
        .await;
        assert!(!res.ok);
        assert!(res.output.contains("cancelled"));
        assert!(started.elapsed() < Duration::from_secs(2));
        let _ = fs::remove_dir_all(&dir);
    }
}
