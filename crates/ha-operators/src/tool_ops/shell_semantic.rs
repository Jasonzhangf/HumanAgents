use std::path::Path;
use super::arg_str;
use super::safety_guard::strip_heredoc_bodies;
use ha_types::{ParsedShellTool, ToolCall, ToolResult, ToolSemantic};

pub fn is_shell_wrapper_tool(name: &str) -> bool {
    matches!(
        name,
        "exec_command" | "shell" | "run_command" | "bash" | "sh" | "zsh" | "exec"
    )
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

pub(super) fn split_shell_segments(cmd: &str) -> Vec<String> {
    // Delegates to the link-carrying segmenter so the display path and the ReadOnly admission path
    // cannot drift apart; the operator is simply dropped for display.
    split_shell_segments_with_links(cmd)
        .map(|segs| segs.into_iter().map(|seg| seg.text).collect())
        .unwrap_or_default()
}

/// One shell segment plus the operator that joins it to the previous one. `;` / `&&` / `||` / `|`
/// are not interchangeable, so a consumer that executes the command list (ReadOnly admission) must
/// receive the operator instead of only the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShellLink {
    Start,
    Seq,
    And,
    Or,
    Pipe,
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedSegment {
    pub text: String,
    pub link: ShellLink,
}

/// Splits a command list into `(link, text)` pairs, mirroring `split_shell_segments` exactly and
/// additionally reporting the joining operator. Returns `None` when the list cannot be reproduced
/// faithfully (unterminated quote, missing operand next to an operator, background `&`).
pub(crate) fn split_shell_segments_with_links(cmd: &str) -> Option<Vec<ParsedSegment>> {
    let mut segments: Vec<ParsedSegment> = Vec::new();
    let mut cur = String::new();
    let mut chars = cmd.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    // `&` directly after `>` / `<` is descriptor duplication (`2>&1`), not a background job.
    let mut after_redirection = false;
    let mut pending: Option<ShellLink> = None;
    let boundary = |segments: &mut Vec<ParsedSegment>,
                    cur: &mut String,
                    pending: &mut Option<ShellLink>|
     -> Option<()> {
        let text = cur.trim().to_string();
        cur.clear();
        if text.is_empty() {
            // No operand on this side of an operator; the caller rejects if that leaves a dangling
            // operator (handled by the trailing check below and by the operator arms).
            return Some(());
        }
        segments.push(ParsedSegment {
            text,
            link: pending.take().unwrap_or(ShellLink::Seq),
        });
        Some(())
    };
    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\n' {
                return None;
            }
            if ch == '\'' {
                in_single = false;
            }
            cur.push(ch);
            continue;
        }
        if in_double {
            if ch == '\\' {
                cur.push(ch);
                let next = chars.next()?;
                if next == '\n' {
                    return None;
                }
                cur.push(next);
                continue;
            }
            if ch == '"' {
                in_double = false;
            } else if ch == '\n' || ch == '`' {
                return None;
            }
            cur.push(ch);
            continue;
        }
        match ch {
            '\\' => {
                cur.push(ch);
                let next = chars.next()?;
                if next == '\n' {
                    return None;
                }
                cur.push(next);
                after_redirection = false;
            }
            '\'' => {
                in_single = true;
                cur.push(ch);
                after_redirection = false;
            }
            '"' => {
                in_double = true;
                cur.push(ch);
                after_redirection = false;
            }
            ';' | '\n' => {
                let had_operand = !cur.trim().is_empty();
                boundary(&mut segments, &mut cur, &mut pending)?;
                if !had_operand && pending.is_some() {
                    // `; ;`
                    return None;
                }
                pending = Some(ShellLink::Seq);
                after_redirection = false;
            }
            '&' => {
                if chars.peek() == Some(&'&') {
                    chars.next();
                    if pending.is_some() && cur.trim().is_empty() {
                        // `; &&`
                        return None;
                    }
                    boundary(&mut segments, &mut cur, &mut pending)?;
                    pending = Some(ShellLink::And);
                    after_redirection = false;
                } else if after_redirection {
                    // `2>&1`: descriptor duplication, part of this segment.
                    cur.push(ch);
                } else {
                    // A background `&` has no admitted shape.
                    return None;
                }
            }
            '|' => {
                let link = if chars.peek() == Some(&'|') {
                    chars.next();
                    ShellLink::Or
                } else {
                    ShellLink::Pipe
                };
                if pending.is_some() && cur.trim().is_empty() {
                    // `; |` / `|| |`
                    return None;
                }
                boundary(&mut segments, &mut cur, &mut pending)?;
                pending = Some(link);
                after_redirection = false;
            }
            '>' | '<' => {
                cur.push(ch);
                after_redirection = true;
            }
            _ => {
                cur.push(ch);
                after_redirection = false;
            }
        }
    }
    if in_single || in_double {
        return None;
    }
    if !cur.trim().is_empty() {
        let text = cur.trim().to_string();
        segments.push(ParsedSegment {
            text,
            link: pending.take().unwrap_or(ShellLink::Seq),
        });
    }
    if pending.is_some() {
        // Trailing operator (`git status &&`): missing operand.
        return None;
    }
    Some(segments)
}

pub(super) fn tokenize_shell_segment(seg: &str) -> Vec<String> {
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

pub(super) fn tool_basename(raw: &str) -> String {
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

pub(super) fn is_setup_builtin(tool: &str) -> bool {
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

pub(super) fn parse_segment_into_shell_tool(tokens: &[String]) -> Option<ParsedShellTool> {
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

pub(super) fn classify_tool_category(name: &str) -> &'static str {
    match name {
        "read_file" | "file.read" => "read",
        "write_file" | "edit_file" | "file.write" | "file.edit" => "write",
        "code.search" | "code.symbols" | "code.calls" | "code.value_flow" | "code.query" => "search",
        "exec_command" | "shell" => "command",
        _ => "control",
    }
}

pub(super) fn fail_result(call: &ToolCall, msg: &str) -> ToolResult {
    fail_result_with_capability(call, &super::ShellGuardRejection::plain(msg.to_string()))
}

/// Builds a failed `ToolResult` from a sandbox rejection, carrying the refused capability (if any)
/// as a structured field so routing layers never re-parse refusal prose.
pub(super) fn fail_result_with_capability(
    call: &ToolCall,
    rejection: &super::ShellGuardRejection,
) -> ToolResult {
    let msg = rejection.message.as_str();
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
            blocked_capability: rejection.capability,
            shell_tool: parsed_shell,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{run_tool_operator, ToolContext};
    use ha_types::{SandboxConfig, SandboxMode};
    use serde_json::Value;
    use std::collections::BTreeMap;
    use std::fs;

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
}
