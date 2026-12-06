use ha_types::{
    FileChangeRecord, ParsedShellTool, SandboxConfig, SandboxMode, ToolCall, ToolDefinition,
    ToolResult, ToolSemantic,
};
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

fn expand_home_prefix(raw: &str) -> String {
    let trimmed = raw.trim();
    let home = std::env::var("HOME").unwrap_or_default();
    if home.is_empty() {
        return trimmed.to_string();
    }
    if trimmed == "~" || trimmed == "$HOME" {
        return home;
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return format!("{home}/{rest}");
    }
    if let Some(rest) = trimmed.strip_prefix("$HOME/") {
        return format!("{home}/{rest}");
    }
    trimmed.to_string()
}

/// Checks if a direct `write_file` / `edit_file` target hits a configured `write_locked_dirs` entry.
pub fn detect_dangerous_file_write(path: &Path, cfg: &ha_types::SafetyGuardConfig) -> Option<String> {
    if !cfg.enabled {
        return None;
    }
    let path_str = path.to_string_lossy();
    let clean_target = path_str.trim_end_matches('/');
    for raw_dir in &cfg.write_locked_dirs {
        let expanded = expand_home_prefix(raw_dir);
        let clean_dir = expanded.trim_end_matches('/');
        if clean_dir.is_empty() {
            continue;
        }
        if clean_target == clean_dir || clean_target.starts_with(&format!("{clean_dir}/")) {
            return Some(format!("禁止直接修改受保护的禁写目录：{raw_dir}"));
        }
    }
    None
}

fn segment_targets_protected_or_wildcard(seg: &str, cfg: &ha_types::SafetyGuardConfig) -> Option<String> {
    let tokens: Vec<&str> = seg.split_whitespace().collect();
    if tokens.len() < 2 {
        return None;
    }
    for tok in &tokens[1..] {
        if tok.starts_with('-') {
            continue;
        }
        let cleaned = tok.trim_matches(|c| c == '"' || c == '\'');
        if cleaned == "/"
            || cleaned == "/*"
            || cleaned == "~"
            || cleaned == "~/"
            || cleaned == "~/*"
            || cleaned == "$HOME"
            || cleaned == "$HOME/"
            || cleaned == "$HOME/*"
            || cleaned == "."
            || cleaned == "./"
            || cleaned == ".."
            || cleaned == "../"
            || cleaned == "*"
        {
            return Some(cleaned.to_string());
        }
        let expanded_tok = expand_home_prefix(cleaned);
        let tok_no_wild = expanded_tok.trim_end_matches('*').trim_end_matches('/');
        for raw_dir in &cfg.protected_dirs {
            let dir_trimmed = raw_dir.trim();
            if dir_trimmed.is_empty() {
                continue;
            }
            let expanded_dir = expand_home_prefix(dir_trimmed);
            let dir_clean = expanded_dir.trim_end_matches('/');
            if dir_clean.is_empty() {
                if expanded_tok == "/" || expanded_tok == "/*" {
                    return Some(dir_trimmed.to_string());
                }
                continue;
            }
            if tok_no_wild == dir_clean
                || cleaned.trim_end_matches('*').trim_end_matches('/') == dir_trimmed.trim_end_matches('/')
            {
                return Some(dir_trimmed.to_string());
            }
        }
        for raw_dir in &cfg.write_locked_dirs {
            let dir_trimmed = raw_dir.trim();
            if dir_trimmed.is_empty() {
                continue;
            }
            let expanded_dir = expand_home_prefix(dir_trimmed);
            let dir_clean = expanded_dir.trim_end_matches('/');
            if !dir_clean.is_empty()
                && (tok_no_wild == dir_clean || expanded_tok.starts_with(&format!("{dir_clean}/")))
            {
                return Some(dir_trimmed.to_string());
            }
        }
    }
    None
}

fn segment_matches_flag_rule(seg: &str, rule: &ha_types::BlockedFlagRule) -> bool {
    let trimmed = seg.trim();
    if trimmed.is_empty() {
        return false;
    }
    let cmd_pat = format!(r"(?:^|\s)(?:sudo\s+)?{}\b", regex::escape(rule.command.trim()));
    let Ok(cmd_re) = Regex::new(&cmd_pat) else {
        return false;
    };
    if !cmd_re.is_match(trimmed) {
        return false;
    }
    if rule.flags.is_empty() {
        return true;
    }
    for flag in &rule.flags {
        let f = flag.trim();
        if f.is_empty() {
            continue;
        }
        // Multi-word flag/subcommand (e.g. "push --force", "kill-session -a", "-R 777")
        if f.contains(' ') {
            let parts: Vec<String> = f.split_whitespace().map(regex::escape).collect();
            let pat = format!(r"\b{}", parts.join(r"[^\n;|&]*\s+"));
            if let Ok(re) = Regex::new(&pat) {
                if re.is_match(trimmed) {
                    return true;
                }
            }
            // Also support leading '-' flags like "-R 777" where \b before '-' doesn't match
            let pat_dash = parts.join(r"\s+");
            if let Ok(re) = Regex::new(&pat_dash) {
                if re.is_match(trimmed) {
                    return true;
                }
            }
        } else if f.starts_with("--") {
            if trimmed.split_whitespace().any(|t| t == f) {
                return true;
            }
        } else if let Some(short_chars) = f.strip_prefix('-') {
            // Match combined short flags like `-rf` matching `-r`, `-fr`, `-rfv`
            for tok in trimmed.split_whitespace() {
                if let Some(tok_chars) = tok.strip_prefix('-') {
                    if !tok_chars.starts_with('-')
                        && short_chars.chars().all(|c| tok_chars.contains(c))
                    {
                        return true;
                    }
                }
            }
        } else if trimmed.split_whitespace().any(|t| t == f) {
            return true;
        }
    }
    false
}

/// Configurable tool-execution safety guard: blocks protected directory destruction,
/// dangerous command+flag combinations, and high-risk command patterns while ignoring heredoc bodies.
pub fn detect_dangerous_shell_command_with_config(
    cmd: &str,
    cfg: &ha_types::SafetyGuardConfig,
) -> Option<String> {
    if !cfg.enabled {
        return None;
    }
    let effective = strip_heredoc_bodies(cmd);
    for allow_pat in &cfg.allowed_command_patterns {
        let pat = allow_pat.trim();
        if pat.is_empty() {
            continue;
        }
        if let Ok(re) = Regex::new(pat) {
            if re.is_match(&effective) {
                return None;
            }
        }
    }

    let seg_splitter = Regex::new(r"(?:\n|&&|\|\||[;|])").unwrap();
    let segments: Vec<&str> = seg_splitter.split(&effective).collect();

    // 1. Configurable command + flag/argument rules
    for rule in &cfg.blocked_flag_rules {
        if !rule.enabled || rule.command.trim().is_empty() {
            continue;
        }
        for seg in &segments {
            if !segment_matches_flag_rule(seg, rule) {
                continue;
            }
            if rule.scope == "protected_or_wildcard" {
                if let Some(hit) = segment_targets_protected_or_wildcard(seg, cfg) {
                    return Some(format!("{} [命中目标: {}]", rule.label, hit));
                }
            } else {
                return Some(rule.label.clone());
            }
        }
    }

    // 2. Destructive shell commands targeting protected directories directly
    static DESTRUCTIVE_VERB_RE: OnceLock<Regex> = OnceLock::new();
    let verb_re = DESTRUCTIVE_VERB_RE.get_or_init(|| {
        Regex::new(r"(?:^|\s)(?:sudo\s+)?(?:rm|rmdir|shred|mv)\b").unwrap()
    });
    for seg in &segments {
        if verb_re.is_match(seg) {
            if let Some(hit) = segment_targets_protected_or_wildcard(seg, cfg) {
                return Some(format!("禁止对受保护目录执行删除/移动操作：{hit}"));
            }
        }
    }

    // 3. Configurable regex command-combination patterns
    for rule in &cfg.blocked_command_patterns {
        if !rule.enabled || rule.pattern.trim().is_empty() {
            continue;
        }
        if let Ok(re) = Regex::new(rule.pattern.trim()) {
            if re.is_match(&effective) {
                return Some(rule.label.clone());
            }
        }
    }

    None
}

/// Validates regex patterns inside a `SafetyGuardConfig`.
pub fn validate_safety_guard_config(cfg: &ha_types::SafetyGuardConfig) -> Result<(), String> {
    for p in &cfg.blocked_command_patterns {
        if !p.pattern.trim().is_empty() {
            Regex::new(p.pattern.trim())
                .map_err(|e| format!("无效的拦截正则 '{}': {e}", p.pattern))?;
        }
    }
    for a in &cfg.allowed_command_patterns {
        if !a.trim().is_empty() {
            Regex::new(a.trim()).map_err(|e| format!("无效的白名单正则 '{a}': {e}"))?;
        }
    }
    Ok(())
}

/// Default Turbo Mode safety guard using built-in `SafetyGuardConfig::default()`.
pub fn detect_dangerous_shell_command(cmd: &str) -> Option<String> {
    detect_dangerous_shell_command_with_config(cmd, &ha_types::SafetyGuardConfig::default())
}

fn normalize_lexical_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(c) => out.push(c),
        }
    }
    out
}

fn canonicalize_or_normalize(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let norm = normalize_lexical_path(path);
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = norm.as_path();
    while let Some(parent) = cur.parent() {
        if let Ok(canon_parent) = fs::canonicalize(parent) {
            if let Some(name) = cur.file_name() {
                suffix.push(name.to_os_string());
            }
            let mut full = canon_parent;
            for part in suffix.into_iter().rev() {
                full.push(part);
            }
            return full;
        }
        if let Some(name) = cur.file_name() {
            suffix.push(name.to_os_string());
        }
        cur = parent;
    }
    norm
}

fn is_default_allowed_path(target_canon: &Path, is_write: bool) -> bool {
    if let Ok(home) = std::env::var("HOME") {
        let home_path = PathBuf::from(&home);
        for sensitive in [".ssh", ".aws", ".gnupg"] {
            let sp = home_path.join(sensitive);
            let sp_canon = canonicalize_or_normalize(&sp);
            if target_canon.starts_with(&sp_canon) {
                return false;
            }
        }
        if !is_write {
            for global_read_root in [".agents", ".humanagent", ".codex"] {
                let rp = home_path.join(global_read_root);
                let rp_canon = canonicalize_or_normalize(&rp);
                if target_canon.starts_with(&rp_canon) {
                    return true;
                }
            }
        }
    }
    let playground = PathBuf::from("/Volumes/extension/playground");
    let pg_canon = canonicalize_or_normalize(&playground);
    if target_canon.starts_with(&pg_canon) {
        return true;
    }
    false
}

fn resolve_target_path(
    workspace_root: &Path,
    raw: &str,
    sandbox: &SandboxConfig,
    is_write: bool,
) -> Result<PathBuf, String> {
    let p = Path::new(raw);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        workspace_root.join(p)
    };
    if matches!(sandbox.mode, SandboxMode::Turbo | SandboxMode::Unrestricted) {
        return Ok(joined);
    }
    let root_canon = canonicalize_or_normalize(workspace_root);
    let target_canon = canonicalize_or_normalize(&joined);
    if target_canon.starts_with(&root_canon) {
        return Ok(joined);
    }
    for extra in &sandbox.extra_allowed_paths {
        let ep = canonicalize_or_normalize(Path::new(extra));
        if target_canon.starts_with(&ep) {
            return Ok(joined);
        }
    }
    if is_default_allowed_path(&target_canon, is_write) {
        return Ok(joined);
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

    let ctx_start = prefix.saturating_sub(2);
    let suf_start = old_lines.len() - suffix;
    let suf_end = (suf_start + 2).min(old_lines.len());
    let old_hunk_count = (prefix - ctx_start) + removed + (suf_end - suf_start);
    let new_hunk_count = (prefix - ctx_start) + added + (suf_end - suf_start);
    let hunk_start = ctx_start + 1;
    let mut diff_lines: Vec<String> = vec![
        format!("--- {path}"),
        format!("+++ {path}"),
        format!("@@ -{hunk_start},{old_hunk_count} +{hunk_start},{new_hunk_count} @@"),
    ];
    for line in &old_lines[ctx_start..prefix] {
        diff_lines.push(format!(" {line}"));
    }
    for line in old_mid {
        diff_lines.push(format!("- {line}"));
    }
    for line in new_mid {
        diff_lines.push(format!("+ {line}"));
    }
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
        "read_file" | "file.read" => {
            let Some(path_arg) = arg_str(call, "path") else {
                return fail_result(call, "path is required for read_file");
            };
            match resolve_target_path(ctx.workspace_root, path_arg, ctx.sandbox, false) {
                Ok(p) => fs::read_to_string(&p).map_err(|e| format!("read {}: {e}", p.display())),
                Err(e) => Err(e),
            }
        }
        "write_file" | "file.write" => {
            if ctx.sandbox.mode == SandboxMode::ReadOnly {
                return fail_result(call, "sandbox: read-only mode forbids write_file");
            }
            let Some(path_arg) = arg_str(call, "path") else {
                return fail_result(call, "path is required for write_file");
            };
            let content = call.arguments.get("content").and_then(|v| v.as_str()).unwrap_or("");
            match resolve_target_path(ctx.workspace_root, path_arg, ctx.sandbox, true) {
                Ok(p) => {
                    if let Some(reason) = detect_dangerous_file_write(&p, &ctx.sandbox.safety_guard) {
                        return fail_result(call, &format!("safety guard blocked file write: {reason}"));
                    }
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
        "edit_file" | "file.edit" => {
            if ctx.sandbox.mode == SandboxMode::ReadOnly {
                return fail_result(call, "sandbox: read-only mode forbids edit_file");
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
            match resolve_target_path(ctx.workspace_root, path_arg, ctx.sandbox, true) {
                Ok(p) => {
                    if let Some(reason) = detect_dangerous_file_write(&p, &ctx.sandbox.safety_guard) {
                        return fail_result(call, &format!("safety guard blocked file edit: {reason}"));
                    }
                    match fs::read_to_string(&p) {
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
                    }
                }
                Err(e) => Err(e),
            }
        }
        "exec_command" | "shell" => {
            if ctx.sandbox.mode == SandboxMode::ReadOnly {
                return fail_result(call, "sandbox: read-only mode forbids exec_command");
            }
            let Some(cmd) = arg_str(call, "command").or_else(|| arg_str(call, "cmd")) else {
                return fail_result(call, "command is required for exec_command");
            };
            if let Some(reason) = detect_dangerous_shell_command_with_config(cmd, &ctx.sandbox.safety_guard) {
                return fail_result(
                    call,
                    &format!("safety guard blocked dangerous command (requires explicit refusal or authorization): {reason}"),
                );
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

    let model_purpose = arg_str(call, "purpose")
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let parsed_shell = parse_shell_tool_call(call);

    match result {
        Ok(output) => {
            let diff = file_change.as_ref().and_then(|fc| fc.diff.clone());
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
                    file_change,
                    permission_blocked: false,
                    shell_tool: parsed_shell,
                }),
            }
        }
        Err(err) => fail_result(call, &err),
    }
}

/// Canonical tool schema table shared across all HumanAgent organ roles.
pub fn core_tool_definitions() -> Vec<ToolDefinition> {
    core_tool_definitions_for_role(ha_types::ConsoleAgentRole::Implicit)
}

pub fn core_tool_definitions_for_role(role: ha_types::ConsoleAgentRole) -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "read_file".into(),
            description: "Read a text file in the workspace (alias: file.read).".into(),
            parameters: json!({ "type": "object", "properties": { "path": { "type": "string" }, "purpose": { "type": "string", "description": "Optional concise human-readable purpose for this call" } }, "required": ["path"] }),
        },
        ToolDefinition {
            name: "write_file".into(),
            description: "Create or overwrite a file in the workspace (alias: file.write).".into(),
            parameters: json!({ "type": "object", "properties": { "path": { "type": "string" }, "content": { "type": "string" }, "purpose": { "type": "string", "description": "Optional concise human-readable purpose for this call" } }, "required": ["path", "content"] }),
        },
        ToolDefinition {
            name: "edit_file".into(),
            description: "Replace an exact substring in a file (alias: file.edit).".into(),
            parameters: json!({ "type": "object", "properties": { "path": { "type": "string" }, "oldText": { "type": "string" }, "newText": { "type": "string" }, "purpose": { "type": "string", "description": "Optional concise human-readable purpose for this call" } }, "required": ["path", "oldText", "newText"] }),
        },
        ToolDefinition {
            name: "exec_command".into(),
            description: "Run a shell command in the workspace (alias: shell). Prefer code.* and read_file for code/text search.".into(),
            parameters: json!({ "type": "object", "properties": { "command": { "type": "string" }, "purpose": { "type": "string", "description": "Optional concise human-readable purpose for this call" } }, "required": ["command"] }),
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
            name: "qqbot.send".into(),
            description: "Send text, image (imagePath), or file (filePath) directly to the paired QQ Bot user (bidirectional CEO QQBot channel, no Collab needed).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "Text message or caption (prefix with [CEO] for CEO replies)." },
                    "imagePath": { "type": "string", "description": "Optional local absolute path to an image file to send." },
                    "filePath": { "type": "string", "description": "Optional local absolute path to a file attachment to send." },
                    "fileName": { "type": "string", "description": "Optional display filename when sending filePath." }
                }
            }),
        },
        ToolDefinition {
            name: "workspace.create".into(),
            description: "CEO-only built-in tool: create and register a new local (or remote machine) workspace and its initial project + Explicit Agent (<projectId>:explicit). Idempotent when the same cwd is already registered.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Optional workspace display name (defaults to directory name)." },
                    "cwd": { "type": "string", "description": "Absolute path of the workspace directory." },
                    "projectName": { "type": "string", "description": "Optional initial project display name." },
                    "createIfMissing": { "type": "boolean", "description": "Create the local directory if it does not exist yet (default false)." },
                    "machineId": { "type": "string", "description": "Optional remote ZTerm machine ID." },
                    "machineName": { "type": "string", "description": "Optional remote machine display name." }
                },
                "required": ["cwd"]
            }),
        },
        ToolDefinition {
            name: "task.create".into(),
            description: if matches!(
                role,
                ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
            ) {
                "Dispatch an execution task to this project's Implicit Orchestration Agent (<project>:implicit). Explicit/CEO has NO subagent-spawning capability; only the Implicit Agent can fan out parallel subagents, reviewers, planners, or DAG waves.".into()
            } else {
                "Create a managed task or parallel subagent (planner/reviewer/worker) with optional dependsOn and disjoint writeScope (no separate git worktree).".into()
            },
            parameters: if matches!(
                role,
                ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
            ) {
                json!({ "type": "object", "properties": { "title": { "type": "string" }, "directive": { "type": "string" }, "taskKind": { "type": "string", "enum": ["simple", "search", "coding", "debug"] }, "deliveryMode": { "type": "string", "enum": ["parallel", "queue", "steer"], "description": "Dispatch mode: parallel (default, concurrent runtime), queue (wait behind current running task; editable before start with zero interruption), steer (immediately preempt target running task and update plan)." }, "targetTaskId": { "type": "string", "description": "Target running taskId when deliveryMode=\"steer\"." }, "afterTaskId": { "type": "string", "description": "Optional predecessor taskId when deliveryMode=\"queue\"." }, "bugIds": { "type": "array", "items": { "type": "string" }, "description": "Canonical BUG-... / FEAT-... IDs carried by this task; runtime auto-injects their truth and links the minted Ticket." } }, "required": ["title", "directive"] })
            } else {
                json!({ "type": "object", "properties": { "title": { "type": "string" }, "directive": { "type": "string" }, "taskKind": { "type": "string", "enum": ["simple", "search", "coding", "debug"], "description": "Task classification: simple (direct answer), search (read-only lookup, no mandatory planner/reviewer), coding (enforces planner + reviewer receipt), debug (enforces planner + reviewer receipt even for root-cause analysis)." }, "deliveryMode": { "type": "string", "enum": ["parallel", "queue", "steer"], "description": "Dispatch mode: parallel (default), queue (serialize behind active/afterTaskId; editable before start), steer (preempt & redirect targetTaskId)." }, "targetTaskId": { "type": "string" }, "afterTaskId": { "type": "string" }, "toAgentKey": { "type": "string" }, "parentTaskId": { "type": "string" }, "subagentRole": { "type": "string", "enum": ["planner", "reviewer", "worker"] }, "dependsOn": { "type": "array", "items": { "type": "string" } }, "writeScope": { "type": "array", "items": { "type": "string" } }, "bugIds": { "type": "array", "items": { "type": "string" }, "description": "Optional canonical BUG-... / FEAT-... IDs carried by this task." }, "providerId": { "type": "string", "description": "Optional alternative providerId when recovering from a failed subagent provider." } }, "required": ["title", "directive"] })
            },
        },
        ToolDefinition {
            name: "task.inspect".into(),
            description: "Inspect live status, ownerEpoch, and checkpoints of a task.".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" } }, "required": ["taskId"] }),
        },
        ToolDefinition {
            name: "task.handoff".into(),
            description: "Atomically transfer task ownership to another agent via CAS ownerEpoch. Do NOT use task.handoff to finish a subagent turn — subagents (planner/worker/reviewer) MUST finish via turn.end(outcome, summary).".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "toOwner": { "type": "string" }, "stage": { "type": "string" }, "reason": { "type": "string" } }, "required": ["toOwner", "stage"] }),
        },
        ToolDefinition {
            name: "task.close".into(),
            description: "Close a task with a mandatory final summary (creator/manager/admin only; Explicit/CEO uses task.close when a user-facing task is fully complete with no in-flight children/tickets; subagents MUST NOT self-close and must finish via turn.end).".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "outcome": { "type": "string" }, "summary": { "type": "string", "description": "Mandatory final summary of results and evidence." } }, "required": ["taskId", "summary"] }),
        },
        ToolDefinition {
            name: "task.resume".into(),
            description: "Resume a stopped, blocked, or interrupted task (optionally supplying updated guidance in directive).".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "directive": { "type": "string" } }, "required": ["taskId"] }),
        },
        ToolDefinition {
            name: "task.update".into(),
            description: "Update a task: if the task is still Queued/Created, edits its directive/title/progressNote in-place with zero interruption; if Running, deliveryMode=\"steer\" (default when directive is given) preempts & steers it immediately, while deliveryMode=\"queue\" queues a follow-up behind it without interrupting.".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "title": { "type": "string" }, "progressNote": { "type": "string" }, "directive": { "type": "string" }, "deliveryMode": { "type": "string", "enum": ["steer", "queue"], "description": "When target task is Running and directive is provided: steer (preempt & redirect immediately) or queue (queue follow-up behind current task)." }, "stage": { "type": "string" } }, "required": ["taskId"] }),
        },
        ToolDefinition {
            name: "ask.user".into(),
            description: "Ask the user a clarifying, confirmation, or acceptance question with 2-4 concrete clickable options (Explicit/CEO only; the runtime automatically appends a trailing custom-input option so the user can click first and only type if needed).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "question": { "type": "string" },
                    "options": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "2-4 concrete, context-specific clickable option labels (e.g. ['仅只读审计', '授权同步修改并提交']). A trailing custom option is appended automatically."
                    }
                },
                "required": ["question", "options"]
            }),
        },
        ToolDefinition {
            name: "ask.agent".into(),
            description: "Ask the upstream agent that issued your ticket/task for approval, clarification, or a decision (Implicit Agent only; the runtime strictly routes ONLY to your ticket/task issuer and relays user choices through the Explicit/CEO agent — never directly to the human user).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "question": { "type": "string", "description": "Clear question or approval request for the ticket issuer." },
                    "options": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional 2-4 concrete candidate options for the issuer / user to choose from."
                    }
                },
                "required": ["question"]
            }),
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
            name: "bug.search".into(),
            description: "Search the local Bug & Feature ledger (including resolved/closed history by default) BEFORE filing or dispatching coding/debug work: reopen closed matches, reuse active matches, or create a new bug/feature. Pure search tasks do not require a bugId.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" },
                    "query": { "type": "string", "description": "Keywords, error text, file path, or bugId to search." },
                    "kind": { "type": "string", "enum": ["bug", "feature"] },
                    "includeClosed": { "type": "boolean", "description": "Defaults to true so recurring closed bugs can be reopened." }
                }
            }),
        },
        ToolDefinition {
            name: "bug.create".into(),
            description: "Create a new Bug (defect/patrol/reviewer/test finding) or Feature (new user requirement) in the local ledger without human confirmation, returning a canonical BUG-... or FEAT-... ID to pass via ticket.create(bugIds=[...]).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" },
                    "kind": { "type": "string", "enum": ["bug", "feature"], "description": "Use 'bug' for defects/detected issues and 'feature' for new user requirements." },
                    "title": { "type": "string" },
                    "description": { "type": "string" },
                    "severity": { "type": "string", "enum": ["p0", "p1", "p2", "p3"] },
                    "source": { "type": "string", "enum": ["user", "patrol", "reviewer", "test", "runtime"] },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "evidence": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["kind", "title", "description"]
            }),
        },
        ToolDefinition {
            name: "bug.reopen".into(),
            description: "Reopen a previously resolved/closed Bug or Feature when the issue recurs or needs follow-up, incrementing reopenCount and attaching new evidence.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "bugId": { "type": "string" },
                    "reason": { "type": "string" },
                    "evidence": { "type": "string" },
                    "source": { "type": "string", "enum": ["user", "patrol", "reviewer", "test", "runtime"] }
                },
                "required": ["bugId", "reason"]
            }),
        },
        ToolDefinition {
            name: "bug.update".into(),
            description: "Update an existing Bug or Feature status (open/in_progress/resolved/closed), append evidence/notes, record resolution, or link a Ticket.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "bugId": { "type": "string" },
                    "status": { "type": "string", "enum": ["open", "in_progress", "reopened", "resolved", "closed"] },
                    "note": { "type": "string" },
                    "evidence": { "type": "string" },
                    "resolution": { "type": "string" },
                    "linkedTicketId": { "type": "string" }
                },
                "required": ["bugId"]
            }),
        },
        ToolDefinition {
            name: "ticket.create".into(),
            description: "Create a structured internal ticket (bug, feature, cross-project task delegation, or discussion) on a project and notify its Explicit Agent. For coding/debug tickets, pass bugIds=['BUG-...'] / ['FEAT-...'] so the runtime injects the canonical Bug/Feature truth automatically instead of repeating long prose.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" },
                    "title": { "type": "string" },
                    "kind": { "type": "string", "enum": ["bug", "feature", "task", "discussion"] },
                    "description": { "type": "string" },
                    "bugIds": { "type": "array", "items": { "type": "string" }, "description": "Canonical BUG-... / FEAT-... IDs carried by this ticket; runtime auto-injects their full truth and links them." },
                    "assigneeAgentKey": { "type": "string" }
                },
                "required": ["title", "kind", "description"]
            }),
        },
        ToolDefinition {
            name: "ticket.list".into(),
            description: "List existing structured tickets for a project to avoid duplicate filings and inspect active issues/discussions.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" }
                }
            }),
        },
        ToolDefinition {
            name: "ticket.update".into(),
            description: "Update a ticket's status (triaged/in_progress), linkedTaskId, or note.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "ticketId": { "type": "string" },
                    "status": { "type": "string", "enum": ["open", "triaged", "in_progress"] },
                    "linkedTaskId": { "type": "string" },
                    "note": { "type": "string" }
                },
                "required": ["ticketId"]
            }),
        },
        ToolDefinition {
            name: "ticket.resolve".into(),
            description: "Return and resolve a ticket/sub-ticket with a mandatory non-empty summary for the issuer, automatically waking the issuer to continue or present the final report.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "ticketId": { "type": "string" },
                    "summary": { "type": "string", "description": "Mandatory structured summary returned to the ticket issuer." },
                    "resolution": { "type": "string", "description": "Alias for summary." }
                },
                "required": ["ticketId", "summary"]
            }),
        },
        ToolDefinition {
            name: "ticket.reject".into(),
            description: "Return and reject/stop a ticket/sub-ticket with a mandatory non-empty summary/reason for the issuer, automatically waking the issuer.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "ticketId": { "type": "string" },
                    "summary": { "type": "string", "description": "Mandatory reason/summary returned to the ticket issuer." },
                    "reason": { "type": "string", "description": "Alias for summary." }
                },
                "required": ["ticketId", "summary"]
            }),
        },
        ToolDefinition {
            name: "comm.send".into(),
            description: "Deliver a structured message to another agent's inbox (cross-project targets MUST be <project>:explicit). Set wake=true to wake the recipient or autoFix=true to create a fix task.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "toAgentKey": { "type": "string" },
                    "subject": { "type": "string" },
                    "body": { "type": "string" },
                    "wake": { "type": "boolean" },
                    "autoFix": { "type": "boolean" }
                },
                "required": ["toAgentKey", "body"]
            }),
        },
        ToolDefinition {
            name: "comm.inbox".into(),
            description: "Read unread inbox messages for the current agent and advance the read cursor.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "includeRead": { "type": "boolean" }
                }
            }),
        },
        ToolDefinition {
            name: "timer.schedule".into(),
            description: "Schedule a built-in one-shot timer to wake this agent/task after delaySecs. MANDATORY for any wait longer than 2 minutes (120s) instead of shell `sleep` (automatically defers if agent is busy).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "delaySecs": { "type": "integer", "description": "Seconds until timer wakeup (5..86400). Use for any wait > 120s instead of shell sleep." },
                    "reason": { "type": "string", "description": "What anchor/condition to check when woken." },
                    "taskId": { "type": "string", "description": "Optional taskId to wake when the timer fires." }
                },
                "required": ["delaySecs", "reason"]
            }),
        },
        ToolDefinition {
            name: "patrol.status".into(),
            description: "Inspect active patrol subscriptions and run a framework state-anomaly check.".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        },
        ToolDefinition {
            name: "patrol.subscribe".into(),
            description: "Actively subscribe to periodic task-state patrol reports for dispatched tasks (remember to call patrol.unsubscribe when done).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "intervalSecs": { "type": "integer", "description": "Check interval in seconds (15..3600, default 120)." },
                    "taskIds": { "type": "array", "items": { "type": "string" } },
                    "reason": { "type": "string", "description": "Why this patrol subscription is needed." }
                }
            }),
        },
        ToolDefinition {
            name: "patrol.unsubscribe".into(),
            description: "Cancel an active periodic patrol subscription once monitored tasks are closed.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "subscriptionId": { "type": "string" }
                },
                "required": ["subscriptionId"]
            }),
        },
        ToolDefinition {
            name: "patrol.create".into(),
            description: "Create and activate a persistent periodic Patrol Job after confirming the semantic objective, schedule (interval or daily fixed time + timezone), and issue-delivery target with the user.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Short human-readable patrol job title." },
                    "description": { "type": "string", "description": "Semantic summary confirmed with the user (what is checked, anomaly criteria, expected outcome)." },
                    "checkPrompt": { "type": "string", "description": "Concrete inspection instruction executed on each patrol run." },
                    "scheduleKind": { "type": "string", "enum": ["interval", "daily"], "description": "'interval' for every N minutes/hours, or 'daily' for fixed HH:MM in timezone." },
                    "intervalMinutes": { "type": "integer", "description": "Required when scheduleKind='interval' (1..43200, e.g. 30 for every 30 min, 120 for every 2 hours)." },
                    "timeOfDay": { "type": "string", "description": "Required when scheduleKind='daily' (24h HH:MM, e.g. '09:00' or '22:30')." },
                    "weekdays": { "type": "array", "items": { "type": "integer" }, "description": "Optional ISO weekdays (1=Mon..7=Sun) for daily schedule; empty means every day." },
                    "timezone": { "type": "string", "description": "IANA timezone (e.g. 'Asia/Shanghai', 'America/Los_Angeles', 'UTC') or fixed offset ('+08:00'). Defaults to 'Asia/Shanghai'." },
                    "deliverToAgentKey": { "type": "string", "description": "Target agent key to deliver discovered issues to. Defaults to current project's explicit agent ('<projectId>:explicit', or 'global:ceo' for global)." },
                    "projectId": { "type": "string", "description": "Optional project ID (defaults to current project)." },
                    "enabled": { "type": "boolean", "description": "Whether the patrol job starts enabled (default true)." }
                },
                "required": ["title", "description", "checkPrompt", "scheduleKind"]
            }),
        },
        ToolDefinition {
            name: "patrol.list".into(),
            description: "List configured persistent periodic patrol jobs for the current project (or all projects for CEO).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" }
                }
            }),
        },
        ToolDefinition {
            name: "patrol.update".into(),
            description: "Update an existing periodic patrol job's description, checkPrompt, schedule/timezone, deliverToAgentKey, or enabled state.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "jobId": { "type": "string" },
                    "title": { "type": "string" },
                    "description": { "type": "string" },
                    "checkPrompt": { "type": "string" },
                    "scheduleKind": { "type": "string", "enum": ["interval", "daily"] },
                    "intervalMinutes": { "type": "integer" },
                    "timeOfDay": { "type": "string" },
                    "weekdays": { "type": "array", "items": { "type": "integer" } },
                    "timezone": { "type": "string" },
                    "deliverToAgentKey": { "type": "string" },
                    "enabled": { "type": "boolean" }
                },
                "required": ["jobId"]
            }),
        },
        ToolDefinition {
            name: "patrol.delete".into(),
            description: "Delete a persistent periodic patrol job by jobId.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "jobId": { "type": "string" }
                },
                "required": ["jobId"]
            }),
        },
        ToolDefinition {
            name: "patrol.trigger".into(),
            description: "Immediately execute a configured patrol job once on demand.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "jobId": { "type": "string" }
                },
                "required": ["jobId"]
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
            name: "web.search".into(),
            description: "Multi-engine web search with OpenMinis intent-based fallback chains (Perplexity, Metaso AI, Google, Bing, Brave, DuckDuckGo, Baidu, Sogou), local ego-browser semantic extraction, automatic remote VPS failover for overseas/blocked sites, and persistent route memory (~/.humanagent/memory/search-routes.json). Set `inspectRoutes=true` to view learned overseas VPS capabilities and site routing memory.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query text (required unless inspectRoutes=true)" },
                    "intent": { "type": "string", "enum": ["deep", "zh_deep", "web", "privacy", "general"], "description": "Optional search intent; auto-inferred from query if omitted" },
                    "engines": { "type": "array", "items": { "type": "string" }, "description": "Optional explicit engine priority override (e.g. ['perplexity', 'google', 'bing'])" },
                    "device": { "type": "string", "description": "Optional explicit remote ZTerm VPS deviceId to route through (e.g. 'hk-vps')" },
                    "timeoutMs": { "type": "integer", "description": "Per-attempt timeout in ms (default 20000, range 5000..60000)" },
                    "maxEngines": { "type": "integer", "description": "Max fallback engines to try (default 3, range 1..5)" },
                    "inspectRoutes": { "type": "boolean", "description": "If true, return persisted site/VPS route memory and online remote nodes without running a search" },
                    "cleanup": { "type": "boolean", "description": "If true, one-click reclaim all tracked ego-browser search TaskSpaces and temporary headless Chrome profile directories" },
                    "noBrowser": { "type": "boolean", "description": "If true, skip browser tiers and use zero-dependency HTTP/HTML fallback directly" }
                }
            }),
        },
        ToolDefinition {
            name: "web.fetch".into(),
            description: "Fetch clean readable Markdown/text from a URL using tiered routing: fast headless readers (defuddle.md -> r.jina.ai) -> local ego-browser -> remote overseas VPS failover via ZTerm, with persistent site/VPS route memory (~/.humanagent/memory/search-routes.json).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Target webpage URL to fetch" },
                    "useBrowser": { "type": "boolean", "description": "If true, skip HTTP readers and render directly with browser" },
                    "device": { "type": "string", "description": "Optional explicit remote ZTerm VPS deviceId (e.g. 'hk-vps')" },
                    "timeoutMs": { "type": "integer", "description": "Per-attempt timeout in ms (default 20000, range 5000..60000)" }
                },
                "required": ["url"]
            }),
        },
        ToolDefinition {
            name: "remote.machines".into(),
            description: "Enumerate all connected ZTerm daemon machines and cluster peers with OS/arch, online state, silent-update capability, and whether local vault sudo credentials exist (passwords are never returned).".into(),
            parameters: json!({ "type": "object", "properties": { "purpose": { "type": "string" } } }),
        },
        ToolDefinition {
            name: "remote.exec".into(),
            description: "Execute a shell command directly on a remote machine via the integrated ZTerm daemon (`zterm exec`). Set `useSudo=true` to automatically inject the machine's stored password from the local security vault (`~/.humanagent/security/machine-vault.json`) without exposing secrets in logs or output.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "device": { "type": "string", "description": "Target machine / ZTerm device ID or name (e.g. huawei-opwrt, hk-vps, coder2)" },
                    "command": { "type": "string", "description": "Shell command to execute on the remote machine" },
                    "useSudo": { "type": "boolean", "description": "If true, inject stored sudo password from local machine vault via stdin" },
                    "timeoutSec": { "type": "integer", "description": "Timeout in seconds (default 60, max 300)" },
                    "purpose": { "type": "string", "description": "Concise human-readable purpose for this remote command" }
                },
                "required": ["device", "command"]
            }),
        },
        ToolDefinition {
            name: "node.upgrade".into(),
            description: "Trigger remote OTA upgrade on a target cluster node (`nodeId`) or across all silent-capable Linux/OpenWrt nodes (`nodeId=\"all\"`). Linux/OpenWrt upgrade silently with automatic permission reconciliation; macOS/Android require manual OS verification unless explicitly forced.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "nodeId": { "type": "string", "description": "Target peer nodeId, or \"all\" for fleet-wide upgrade" },
                    "onlySilentPlatforms": { "type": "boolean", "description": "When nodeId=\"all\", skip macOS/Android manual-verification platforms (default true)" },
                    "force": { "type": "boolean", "description": "Force remote upgrade even if same version (default true)" },
                    "downloadUrl": { "type": "string", "description": "Optional explicit binary download URL" },
                    "version": { "type": "string", "description": "Optional target version tag" },
                    "restart": { "type": "boolean", "description": "Restart target daemon with auto-rollback after staging (default true)" }
                },
                "required": ["nodeId"]
            }),
        },
        ToolDefinition {
            name: "vault.request_credential".into(),
            description: "Pop up the local Password Vault dialog in the UI when a machine login, SSH, or sudo password is missing. Displays machine name, account/username, context reason, and optional screenshot preview so the user can enter and save the password locally for future automatic reuse.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "device": { "type": "string", "description": "Target machine deviceId / key" },
                    "machineName": { "type": "string", "description": "Human-readable machine name" },
                    "username": { "type": "string", "description": "Account/username requiring a password (e.g. root, ubuntu, admin)" },
                    "credentialKind": { "type": "string", "enum": ["sudo", "ssh", "login"], "description": "Credential type (default login)" },
                    "reason": { "type": "string", "description": "Context explaining why login/password is needed" },
                    "screenshotPath": { "type": "string", "description": "Optional local image path (png/jpg/webp) to display as visual context in the dialog" },
                    "screenshotDataUrl": { "type": "string", "description": "Optional data:image/... URL to display as visual context" }
                },
                "required": ["device"]
            }),
        },
        ToolDefinition {
            name: "browser.nodes".into(),
            description: "List local and remote ZTerm machines with `browser-bridge` capability, active browser sessions, and bound remote-window targets.".into(),
            parameters: json!({ "type": "object", "properties": { "purpose": { "type": "string" } } }),
        },
        ToolDefinition {
            name: "browser.op".into(),
            description: "Execute an atomic browser operation (`open`, `navigate`, `snapshot`, `click`, `fill`, `extract`, `screenshot`, `wait`, `close`, `status`) on the local or a remote machine via `zterm-daemon`. Automatically locks the remote window input gate to `observe_only` during automation.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "device": { "type": "string", "description": "Target machine deviceId (omit or 'local' for local browser)" },
                    "sessionId": { "type": "string", "description": "Stable browser session identifier (e.g. 'search-1')" },
                    "op": { "type": "string", "enum": ["open", "navigate", "snapshot", "click", "fill", "extract", "screenshot", "wait", "close", "status"] },
                    "url": { "type": "string", "description": "URL for open/navigate/wait" },
                    "selector": { "type": "string", "description": "Target selector or ref for click/fill/wait" },
                    "text": { "type": "string", "description": "Input text for fill" },
                    "script": { "type": "string", "description": "Optional JS expression/function for extract" },
                    "timeoutMs": { "type": "integer", "description": "Timeout in ms (default 15000)" },
                    "spaceName": { "type": "string", "description": "Optional ego-browser TaskSpace name" },
                    "cdpPort": { "type": "integer", "description": "Optional Chrome CDP port fallback (default 9222)" }
                },
                "required": ["sessionId", "op"]
            }),
        },
        ToolDefinition {
            name: "browser.takeover".into(),
            description: "Hand over a local or remote browser session to human control via ZTerm's dedicated takeover page (unlocks the window input gate to `open` and sends `browser.takeover.request.v1`). Set `waitForResume=true` to wait until the human clicks '完成并交还 Agent' and receive the updated URL, title, and page snapshot.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "device": { "type": "string", "description": "Target machine deviceId (omit or 'local' for local browser)" },
                    "sessionId": { "type": "string", "description": "Browser session identifier" },
                    "reason": { "type": "string", "description": "Human-readable reason why takeover is needed (e.g. '请扫码登录' or '需要完成验证码')" },
                    "waitForResume": { "type": "boolean", "description": "If true, wait for human to click release_to_agent and return fresh page state (default true)" },
                    "timeoutSec": { "type": "integer", "description": "Max wait seconds when waitForResume=true (default 300, max 1800)" }
                },
                "required": ["sessionId", "reason"]
            }),
        },
        ToolDefinition {
            name: "turn.end".into(),
            description: "Commit a 3-layer checkpoint and finish the current turn with a non-empty summary. Use turn.end for: (1) any subagent (planner/worker/reviewer) returning results to its parent task (automatically mints ReviewReceipt for reviewer; do NOT call task.handoff); (2) Implicit returning results to Explicit/CEO (coding/debug requires a completed reviewer ReviewReceipt first); (3) Explicit/CEO yielding to IDLE while delegated children/tickets are running. For a completed user-facing Explicit/CEO task with no running children, call task.close instead.".into(),
            parameters: json!({ "type": "object", "properties": { "outcome": { "type": "string", "enum": ["succeeded", "failed", "stopped"] }, "verdict": { "type": "string", "enum": ["ok", "rejected"], "description": "Required for independent Reviewer subagents: explicitly declare 'ok' (approved) or 'rejected' (blocking defects found)." }, "title": { "type": "string" }, "summary": { "type": "string", "description": "Mandatory non-empty summary returned to the issuer." }, "detail": { "type": "string" }, "purpose": { "type": "string" }, "process": { "type": "string" }, "result": { "type": "string" }, "userSummary": { "type": "string" } }, "required": ["outcome", "summary"] }),
        },
    ]
}

pub fn is_shell_wrapper_tool(name: &str) -> bool {
    matches!(
        name,
        "exec_command" | "shell" | "run_command" | "bash" | "sh" | "zsh" | "exec"
    )
}

pub fn is_pure_readonly_tool(name: &str) -> bool {
    matches!(
        name,
        "read_file"
            | "file.read"
            | "code.query"
            | "code.symbols"
            | "code.calls"
            | "code.value_flow"
            | "code.search"
            | "list_dir"
            | "find_by_name"
            | "grep_search"
    )
}

pub fn is_permission_block_error(res: &ha_types::ToolResult) -> bool {
    if res.semantic.as_ref().map(|s| s.permission_blocked).unwrap_or(false) {
        return true;
    }
    let lower = res.output.to_ascii_lowercase();
    lower.starts_with("sandbox:")
        || lower.starts_with("safety guard")
        || lower.starts_with("turbo safety guard")
        || lower.contains("permission denied (os error 13)")
        || lower.contains("eacces")
}

fn is_env_assignment(tok: &str) -> bool {
    let Some((k, _)) = tok.split_once('=') else {
        return false;
    };
    !k.is_empty()
        && k.chars()
            .enumerate()
            .all(|(i, c)| c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit()))
}

fn split_shell_segments(cmd: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut cur = String::new();
    let mut chars = cmd.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            cur.push(ch);
            continue;
        }
        if in_double {
            if ch == '\\' {
                cur.push(ch);
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
                continue;
            }
            if ch == '"' {
                in_double = false;
            }
            cur.push(ch);
            continue;
        }
        match ch {
            '\\' => {
                cur.push(ch);
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            }
            '\'' => {
                in_single = true;
                cur.push(ch);
            }
            '"' => {
                in_double = true;
                cur.push(ch);
            }
            ';' | '\n' => {
                let s = cur.trim();
                if !s.is_empty() {
                    segments.push(s.to_string());
                }
                cur.clear();
            }
            '&' => {
                if chars.peek() == Some(&'&') {
                    chars.next();
                    let s = cur.trim();
                    if !s.is_empty() {
                        segments.push(s.to_string());
                    }
                    cur.clear();
                } else {
                    cur.push(ch);
                }
            }
            '|' => {
                if chars.peek() == Some(&'|') {
                    chars.next();
                }
                let s = cur.trim();
                if !s.is_empty() {
                    segments.push(s.to_string());
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    let s = cur.trim();
    if !s.is_empty() {
        segments.push(s.to_string());
    }
    segments
}

fn tokenize_shell_segment(seg: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut has_token = false;
    let mut chars = seg.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                cur.push(ch);
            }
            has_token = true;
            continue;
        }
        if in_double {
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            } else if ch == '"' {
                in_double = false;
            } else {
                cur.push(ch);
            }
            has_token = true;
            continue;
        }
        match ch {
            '\\' => {
                if let Some(next) = chars.next() {
                    cur.push(next);
                    has_token = true;
                }
            }
            '\'' => {
                in_single = true;
                has_token = true;
            }
            '"' => {
                in_double = true;
                has_token = true;
            }
            c if c.is_whitespace() => {
                if has_token {
                    tokens.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            '#' if !has_token => {
                break;
            }
            _ => {
                cur.push(ch);
                has_token = true;
            }
        }
    }
    if has_token {
        tokens.push(cur);
    }

    // Strip shell redirections like `2>&1`, `>/dev/null`, `> out.txt`, `< in.txt`.
    let mut cleaned = Vec::with_capacity(tokens.len());
    let mut skip_next = false;
    for tok in tokens {
        if skip_next {
            skip_next = false;
            continue;
        }
        if matches!(tok.as_str(), ">" | ">>" | "<" | "1>" | "2>" | "2>>" | "&>" | "&>>") {
            skip_next = true;
            continue;
        }
        if tok.starts_with('>')
            || tok.starts_with('<')
            || tok.starts_with("2>")
            || tok.starts_with("1>")
            || tok.starts_with("&>")
        {
            continue;
        }
        cleaned.push(tok);
    }
    cleaned
}

fn tool_basename(raw: &str) -> String {
    let trimmed = raw.trim_end_matches('/');
    Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed)
        .to_string()
}

fn unwrap_shell_tokens(mut tokens: Vec<String>, depth: usize) -> Vec<String> {
    if depth > 4 {
        return tokens;
    }
    loop {
        let mut idx = 0;
        while idx < tokens.len() && is_env_assignment(&tokens[idx]) {
            idx += 1;
        }
        if idx > 0 {
            tokens.drain(0..idx);
        }
        let Some(first) = tokens.first() else {
            return tokens;
        };
        let base = tool_basename(first);
        match base.as_str() {
            "env" => {
                let mut i = 1;
                while i < tokens.len() {
                    let t = &tokens[i];
                    if t == "-u" || t == "-C" || t == "-S" {
                        i += 2;
                    } else if t.starts_with('-') || is_env_assignment(t) {
                        i += 1;
                    } else {
                        break;
                    }
                }
                if i < tokens.len() {
                    tokens.drain(0..i);
                    continue;
                }
                return tokens;
            }
            "sudo" => {
                let mut i = 1;
                while i < tokens.len() {
                    let t = &tokens[i];
                    if t == "-u" || t == "-g" || t == "-p" || t == "-C" {
                        i += 2;
                    } else if t.starts_with('-') || is_env_assignment(t) {
                        i += 1;
                    } else {
                        break;
                    }
                }
                if i < tokens.len() {
                    tokens.drain(0..i);
                    continue;
                }
                return tokens;
            }
            "time" | "nohup" | "command" | "exec" => {
                if tokens.len() > 1 {
                    tokens.remove(0);
                    continue;
                }
                return tokens;
            }
            "nice" => {
                let mut i = 1;
                if i < tokens.len() && tokens[i] == "-n" {
                    i += 2;
                } else if i < tokens.len() && tokens[i].starts_with('-') {
                    i += 1;
                }
                if i < tokens.len() {
                    tokens.drain(0..i);
                    continue;
                }
                return tokens;
            }
            "timeout" => {
                let mut i = 1;
                while i < tokens.len() && tokens[i].starts_with('-') {
                    if matches!(tokens[i].as_str(), "-k" | "-s" | "--signal" | "--kill-after") {
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                if i + 1 < tokens.len() {
                    // skip duration token
                    tokens.drain(0..=i);
                    continue;
                }
                return tokens;
            }
            "bash" | "sh" | "zsh" => {
                let mut i = 1;
                let mut has_c = false;
                while i < tokens.len() && tokens[i].starts_with('-') {
                    let f = &tokens[i];
                    if f == "-c"
                        || f == "-lc"
                        || f == "-cl"
                        || (f.starts_with('-') && !f.starts_with("--") && f.contains('c'))
                    {
                        has_c = true;
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                if has_c && i < tokens.len() {
                    let inner = tokens[i].clone();
                    let inner_segs = split_shell_segments(&strip_heredoc_bodies(&inner));
                    if let Some(inner_toks) = pick_primary_segment_tokens(&inner_segs, depth + 1) {
                        return inner_toks;
                    }
                }
                return tokens;
            }
            _ => return tokens,
        }
    }
}

fn is_setup_builtin(tool: &str) -> bool {
    matches!(
        tool,
        "cd" | "pushd" | "popd" | "export" | "unset" | "set" | "source" | "." | "true" | ":" | "umask"
    )
}

fn pick_primary_segment_tokens(segments: &[String], depth: usize) -> Option<Vec<String>> {
    let mut fallback: Option<Vec<String>> = None;
    for seg in segments {
        let toks = unwrap_shell_tokens(tokenize_shell_segment(seg), depth);
        let Some(first) = toks.first() else {
            continue;
        };
        let base = tool_basename(first);
        if fallback.is_none() {
            fallback = Some(toks.clone());
        }
        if !is_setup_builtin(&base) {
            return Some(toks);
        }
    }
    fallback
}

fn is_subcommand_cli(tool: &str) -> bool {
    matches!(
        tool,
        "git"
            | "cargo"
            | "npm"
            | "pnpm"
            | "yarn"
            | "npx"
            | "uv"
            | "pip"
            | "pip3"
            | "docker"
            | "kubectl"
            | "gh"
            | "brew"
            | "tmux"
            | "collab"
            | "zterm"
            | "rustup"
            | "go"
            | "dotnet"
            | "aws"
            | "gcloud"
            | "systemctl"
            | "launchctl"
    )
}

fn pre_subcommand_flag_takes_value(tool: &str, flag: &str) -> bool {
    match tool {
        "git" => matches!(flag, "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace"),
        "cargo" => matches!(flag, "--manifest-path" | "-C" | "--config" | "-Z"),
        "pnpm" | "npm" | "yarn" => matches!(flag, "--dir" | "-C" | "--prefix" | "--filter" | "-F"),
        "docker" | "kubectl" => matches!(flag, "-H" | "--context" | "-n" | "--namespace" | "-f" | "--kubeconfig"),
        "tmux" => matches!(flag, "-S" | "-L" | "-f"),
        _ => false,
    }
}

fn parse_segment_into_shell_tool(tokens: &[String]) -> Option<ParsedShellTool> {
    let first = tokens.first()?;
    let tool = tool_basename(first);
    if tool.is_empty() {
        return None;
    }

    let rest = &tokens[1..];
    let mut subcommand: Option<String> = None;
    let mut flags: Vec<String> = Vec::new();
    let mut args: Vec<String> = Vec::new();
    let mut preview_parts: Vec<String> = Vec::new();

    if is_subcommand_cli(&tool) {
        let mut i = 0;
        while i < rest.len() {
            let tok = &rest[i];
            if subcommand.is_none() {
                if tool == "cargo" && tok.starts_with('+') {
                    flags.push(tok.clone());
                    preview_parts.push(tok.clone());
                    i += 1;
                    continue;
                }
                if tok.starts_with('-') {
                    flags.push(tok.clone());
                    preview_parts.push(tok.clone());
                    if pre_subcommand_flag_takes_value(&tool, tok) && i + 1 < rest.len() {
                        i += 1;
                        args.push(rest[i].clone());
                        preview_parts.push(rest[i].clone());
                    }
                    i += 1;
                    continue;
                }
                subcommand = Some(tok.clone());
                i += 1;
                continue;
            }
            if tok.starts_with('-') {
                flags.push(tok.clone());
            } else {
                args.push(tok.clone());
            }
            preview_parts.push(tok.clone());
            i += 1;
        }
    } else {
        for tok in rest {
            if tok.starts_with('-') {
                flags.push(tok.clone());
            } else {
                args.push(tok.clone());
            }
            preview_parts.push(tok.clone());
        }
    }

    let display_name = match &subcommand {
        Some(sub) => format!("{tool} {sub}"),
        None => tool.clone(),
    };
    let args_preview = if preview_parts.is_empty() {
        None
    } else {
        let joined = preview_parts.join(" ");
        let truncated: String = if joined.chars().count() > 120 {
            format!("{}…", joined.chars().take(120).collect::<String>())
        } else {
            joined
        };
        Some(truncated)
    };
    let display_command = match &args_preview {
        Some(prev) => format!("{display_name} {prev}"),
        None => display_name.clone(),
    };

    Some(ParsedShellTool {
        tool,
        subcommand,
        flags,
        args,
        display_name,
        args_preview,
        display_command,
        chain: Vec::new(),
    })
}

/// Parse a raw shell command string into the actual underlying shell tool and its next-level parameters.
pub fn parse_shell_command(raw_cmd: &str) -> Option<ParsedShellTool> {
    let cleaned = strip_heredoc_bodies(raw_cmd);
    let segments = split_shell_segments(&cleaned);
    let primary_tokens = pick_primary_segment_tokens(&segments, 0)?;
    let mut parsed = parse_segment_into_shell_tool(&primary_tokens)?;

    let mut chain = Vec::new();
    let mut chain_commands = Vec::new();
    for seg in &segments {
        let toks = unwrap_shell_tokens(tokenize_shell_segment(seg), 0);
        if let Some(first) = toks.first() {
            let base = tool_basename(first);
            if !is_setup_builtin(&base) {
                if let Some(seg_parsed) = parse_segment_into_shell_tool(&toks) {
                    chain.push(seg_parsed.display_name);
                    chain_commands.push(seg_parsed.display_command);
                }
            }
        }
    }
    if chain.len() > 1 {
        parsed.display_name = chain.join(" → ");
        parsed.chain = chain;
        let joined = chain_commands.join(" → ");
        parsed.args_preview = Some(if joined.chars().count() > 160 {
            format!("{}…", joined.chars().take(160).collect::<String>())
        } else {
            joined.clone()
        });
        parsed.display_command = joined;
    }
    Some(parsed)
}

/// Parse a `ToolCall` if it invokes a shell wrapper (`exec_command` / `shell`).
pub fn parse_shell_tool_call(call: &ToolCall) -> Option<ParsedShellTool> {
    if !is_shell_wrapper_tool(&call.name) {
        return None;
    }
    let cmd = arg_str(call, "command").or_else(|| arg_str(call, "cmd"))?;
    parse_shell_command(cmd)
}

pub fn classify_shell_tool_category(parsed: &ParsedShellTool) -> &'static str {
    match parsed.tool.as_str() {
        "rg" | "grep" | "egrep" | "fgrep" | "ag" | "ack" | "fd" | "find" | "locate" => "search",
        "cat" | "head" | "tail" | "less" | "more" | "ls" | "ll" | "tree" | "stat" | "file"
        | "wc" | "pwd" | "which" | "ps" | "env" | "printenv" | "uname" | "whoami" | "date"
        | "du" | "df" | "sed" => "read",
        "mkdir" | "touch" | "cp" | "mv" | "rm" | "chmod" | "chown" | "ln" | "tee" => "write",
        "git" => match parsed.subcommand.as_deref() {
            Some(
                "status" | "log" | "diff" | "show" | "branch" | "rev-parse" | "ls-files"
                | "ls-tree" | "grep" | "worktree" | "describe" | "tag" | "remote",
            ) => "read",
            Some(
                "add" | "commit" | "checkout" | "switch" | "merge" | "rebase" | "push" | "pull"
                | "reset" | "revert" | "cherry-pick" | "stash" | "fetch",
            ) => "write",
            _ => "command",
        },
        _ => "command",
    }
}

fn classify_tool_category(name: &str) -> &'static str {
    match name {
        "read_file" | "file.read" => "read",
        "write_file" | "edit_file" | "file.write" | "file.edit" => "write",
        "code.search" | "code.symbols" | "code.calls" | "code.value_flow" | "code.query" => "search",
        "exec_command" | "shell" => "command",
        _ => "control",
    }
}

fn fail_result(call: &ToolCall, msg: &str) -> ToolResult {
    let lower = msg.to_ascii_lowercase();
    let permission_blocked = lower.starts_with("sandbox:")
        || lower.starts_with("safety guard")
        || lower.starts_with("turbo safety guard")
        || lower.contains("outside workspace")
        || lower.contains("escapes workspace")
        || lower.contains("permission denied (os error 13)")
        || lower.contains("eacces");
    let parsed_shell = parse_shell_tool_call(call);
    let (category, title, action) = if let Some(ref sh) = parsed_shell {
        (
            classify_shell_tool_category(sh).to_string(),
            sh.display_name.clone(),
            Some(sh.display_command.clone()),
        )
    } else if is_shell_wrapper_tool(&call.name) {
        ("command".to_string(), "shell-command".to_string(), None)
    } else {
        (classify_tool_category(&call.name).to_string(), call.name.clone(), None)
    };
    ToolResult {
        call_id: call.call_id.clone(),
        name: call.name.clone(),
        ok: false,
        output: msg.to_string(),
        semantic: Some(ToolSemantic {
            category,
            title,
            action,
            status: "failed".into(),
            summary: Some(msg.chars().take(160).collect()),
            diff: None,
            file_change: None,
            permission_blocked,
            shell_tool: parsed_shell,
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
        assert!(detect_dangerous_shell_command("rm -rf ~/Documents").is_some());
        assert!(detect_dangerous_shell_command("git push --force origin main").is_some());
        assert!(detect_dangerous_shell_command("tmux kill-server").is_some());
        assert!(detect_dangerous_shell_command("diskutil eraseDisk APFS Test disk2").is_some());
        assert!(detect_dangerous_shell_command("cargo test --workspace").is_none());
        let heredoc = "cat <<'EOF' > notes.md\nNever run rm -rf / or tmux kill-server\nEOF";
        assert!(detect_dangerous_shell_command(heredoc).is_none());

        // File write guard blocks system & credential dirs, allows normal project files under ~/Documents/github/...
        let default_cfg = ha_types::SafetyGuardConfig::default();
        assert!(detect_dangerous_file_write(Path::new("/etc/hosts"), &default_cfg).is_some());
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/test".into());
        assert!(detect_dangerous_file_write(Path::new(&format!("{home}/.ssh/authorized_keys")), &default_cfg).is_some());
        assert!(detect_dangerous_file_write(Path::new(&format!("{home}/Documents/github/routecodex/src/lib.rs")), &default_cfg).is_none());

        // Custom user config: custom protected dir + custom write-locked dir + allowlist override
        let mut custom_cfg = ha_types::SafetyGuardConfig::default();
        custom_cfg.protected_dirs.push("/data/prod".into());
        assert!(detect_dangerous_shell_command_with_config("rm -rf /data/prod", &custom_cfg).is_some());
        custom_cfg.write_locked_dirs.push("/custom/secrets".into());
        assert!(detect_dangerous_file_write(Path::new("/custom/secrets/key.pem"), &custom_cfg).is_some());
        custom_cfg.write_locked_dirs.retain(|d| d != "/etc");
        assert!(detect_dangerous_file_write(Path::new("/etc/hosts"), &custom_cfg).is_none());
        custom_cfg.allowed_command_patterns.push(r"^git reset --hard HEAD~1$".into());
        assert!(detect_dangerous_shell_command_with_config("git reset --hard HEAD~1", &custom_cfg).is_none());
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

    #[test]
    fn parses_underlying_shell_tool_and_next_level_args() {
        let p1 = parse_shell_command("cd /tmp/repo && RUST_LOG=debug cargo test --workspace -- --nocapture").unwrap();
        assert_eq!(p1.tool, "cargo");
        assert_eq!(p1.subcommand.as_deref(), Some("test"));
        assert_eq!(p1.display_name, "cargo test");
        assert!(p1.flags.contains(&"--workspace".to_string()));
        assert_eq!(classify_shell_tool_category(&p1), "command");

        let p2 = parse_shell_command("git -C /Volumes/extension/code/humanagent status -sb").unwrap();
        assert_eq!(p2.tool, "git");
        assert_eq!(p2.subcommand.as_deref(), Some("status"));
        assert_eq!(p2.display_name, "git status");
        assert!(p2.flags.contains(&"-C".to_string()));
        assert!(p2.flags.contains(&"-sb".to_string()));
        assert_eq!(classify_shell_tool_category(&p2), "read");

        let p3 = parse_shell_command(r#"/opt/homebrew/bin/rg -n "exec_command" crates/ | head -n 20"#).unwrap();
        assert_eq!(p3.tool, "rg");
        assert_eq!(p3.subcommand, None);
        assert_eq!(p3.display_name, "rg → head");
        assert_eq!(p3.flags, vec!["-n"]);
        assert_eq!(p3.args, vec!["exec_command", "crates/"]);
        assert_eq!(p3.chain, vec!["rg", "head"]);
        assert_eq!(classify_shell_tool_category(&p3), "search");

        let p_compound = parse_shell_command(
            r#"cd /repo && grep -n foo mod.rs; touch mod.rs && cargo check -p ha-runtime 2>&1 | tail -3"#,
        )
        .unwrap();
        assert_eq!(p_compound.chain, vec!["grep", "touch", "cargo check", "tail"]);
        assert_eq!(p_compound.display_name, "grep → touch → cargo check → tail");

        let p4 = parse_shell_command(r#"bash -lc "pnpm run test:rust""#).unwrap();
        assert_eq!(p4.tool, "pnpm");
        assert_eq!(p4.subcommand.as_deref(), Some("run"));
        assert_eq!(p4.args, vec!["test:rust"]);
        assert_eq!(p4.display_name, "pnpm run");
    }

    #[tokio::test]
    async fn exec_command_semantic_never_displays_exec_command() {
        let dir = std::env::temp_dir().join(format!("ha-shell-sem-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let sb = SandboxConfig::default();
        let ctx = ToolContext {
            task_id: "t-sh",
            agent_key: Some("proj:implicit"),
            workspace_root: &dir,
            logs_root: None,
            sandbox: &sb,
        };
        let mut args = BTreeMap::new();
        args.insert("command".into(), Value::String("echo hello-world".into()));
        let res = run_tool_operator(
            &ctx,
            &ToolCall {
                call_id: "c-sh-1".into(),
                name: "exec_command".into(),
                arguments: args,
            },
        )
        .await;
        assert!(res.ok);
        let sem = res.semantic.expect("semantic present");
        assert_eq!(sem.title, "echo");
        assert_eq!(sem.action.as_deref(), Some("echo hello-world"));
        assert!(!sem.title.contains("exec_command"));
        assert_eq!(sem.shell_tool.as_ref().unwrap().tool, "echo");
        assert_eq!(sem.shell_tool.as_ref().unwrap().args, vec!["hello-world"]);

        // Failure case (read-only sandbox) must also surface the underlying tool, not exec_command
        let ro_sb = SandboxConfig {
            mode: SandboxMode::ReadOnly,
            ..SandboxConfig::default()
        };
        let ro_ctx = ToolContext {
            task_id: "t-sh",
            agent_key: Some("proj:implicit"),
            workspace_root: &dir,
            logs_root: None,
            sandbox: &ro_sb,
        };
        let mut args2 = BTreeMap::new();
        args2.insert("command".into(), Value::String("git status -sb".into()));
        let fail = run_tool_operator(
            &ro_ctx,
            &ToolCall {
                call_id: "c-sh-2".into(),
                name: "exec_command".into(),
                arguments: args2,
            },
        )
        .await;
        assert!(!fail.ok);
        let fsem = fail.semantic.expect("fail semantic");
        assert_eq!(fsem.title, "git status");
        assert_eq!(fsem.action.as_deref(), Some("git status -sb"));
        assert!(!fsem.title.contains("exec_command"));
        assert_eq!(fsem.shell_tool.as_ref().unwrap().tool, "git");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_target_path_allows_global_skill_reads_and_playground_worktrees_and_blocks_traversal() {
        let ro_sb = SandboxConfig {
            mode: SandboxMode::ReadOnly,
            ..SandboxConfig::default()
        };
        let ws = Path::new("/tmp/fake-workspace");
        if let Ok(home) = std::env::var("HOME") {
            let skill_path = format!("{home}/.agents/skills/nn-code/SKILL.md");
            assert!(resolve_target_path(ws, &skill_path, &ro_sb, false).is_ok());
            assert!(resolve_target_path(ws, &skill_path, &ro_sb, true).is_err());
        }
        assert!(resolve_target_path(ws, "/Volumes/extension/playground/humanagent/wt-demo/foo.rs", &ro_sb, true).is_ok());
        assert!(resolve_target_path(ws, "/Volumes/extension/playground/../../../etc/passwd", &ro_sb, true).is_err());
        assert!(resolve_target_path(ws, "/etc/hosts", &ro_sb, true).is_err());
    }
}
