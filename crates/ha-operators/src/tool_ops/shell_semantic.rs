use std::path::Path;
use super::arg_str;
use super::safety_guard::strip_heredoc_bodies;
use ha_types::{ParsedShellTool, ToolCall, ToolResult, ToolSemantic};
use serde_json::{json, Value};

// @table:operators object=ShellWrapperTools module=shell_semantic
pub const SHELL_WRAPPER_TOOLS: &[&str] = &[
    "exec_command",
    "shell",
    "run_command",
    "bash",
    "sh",
    "zsh",
    "exec",
];

// @table:operators object=ShellSetupBuiltins module=shell_semantic
pub const SHELL_SETUP_BUILTINS: &[&str] = &[
    "cd", "pushd", "popd", "export", "unset", "set", "source", ".", "true", ":", "umask",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellUnwrapMode {
    SingleTokenPrefix,
    SingleFlagPrefix { value_flag: &'static str },
    FlagPrefix {
        value_flags: &'static [&'static str],
        allow_env_assign: bool,
        extra_positional: usize,
    },
    InnerShellScript,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellUnwrapRule {
    pub tools: &'static [&'static str],
    pub mode: ShellUnwrapMode,
}

const fn unwrap_rule(tools: &'static [&'static str], mode: ShellUnwrapMode) -> ShellUnwrapRule {
    ShellUnwrapRule { tools, mode }
}

// @table:operators object=ShellUnwrapRule module=shell_semantic
pub const SHELL_UNWRAP_RULE_TABLE: &[ShellUnwrapRule] = &[
    unwrap_rule(&["env"], ShellUnwrapMode::FlagPrefix { value_flags: &["-u", "-C", "-S"], allow_env_assign: true, extra_positional: 0 }),
    unwrap_rule(&["sudo"], ShellUnwrapMode::FlagPrefix { value_flags: &["-u", "-g", "-p", "-C"], allow_env_assign: true, extra_positional: 0 }),
    unwrap_rule(&["time", "nohup", "command", "exec"], ShellUnwrapMode::SingleTokenPrefix),
    unwrap_rule(&["nice"], ShellUnwrapMode::SingleFlagPrefix { value_flag: "-n" }),
    unwrap_rule(&["timeout"], ShellUnwrapMode::FlagPrefix { value_flags: &["-k", "-s", "--signal", "--kill-after"], allow_env_assign: false, extra_positional: 1 }),
    unwrap_rule(&["bash", "sh", "zsh"], ShellUnwrapMode::InnerShellScript),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellSubcommandCliSpec {
    pub cli: &'static str,
    pub pre_value_flags: &'static [&'static str],
    pub allow_plus_toolchain: bool,
}

const fn cli_spec(
    cli: &'static str,
    pre_value_flags: &'static [&'static str],
    allow_plus_toolchain: bool,
) -> ShellSubcommandCliSpec {
    ShellSubcommandCliSpec {
        cli,
        pre_value_flags,
        allow_plus_toolchain,
    }
}

const NPM_FAMILY_FLAGS: &[&str] = &["--dir", "-C", "--prefix", "--filter", "-F"];
const KUBE_DOCKER_FLAGS: &[&str] = &["-H", "--context", "-n", "--namespace", "-f", "--kubeconfig"];

// @table:operators object=ShellSubcommandCli module=shell_semantic
pub const SHELL_SUBCOMMAND_CLI_TABLE: &[ShellSubcommandCliSpec] = &[
    cli_spec("git", &["-C", "-c", "--git-dir", "--work-tree", "--namespace"], false),
    cli_spec("cargo", &["--manifest-path", "-C", "--config", "-Z"], true),
    cli_spec("npm", NPM_FAMILY_FLAGS, false),
    cli_spec("pnpm", NPM_FAMILY_FLAGS, false),
    cli_spec("yarn", NPM_FAMILY_FLAGS, false),
    cli_spec("npx", &[], false),
    cli_spec("uv", &[], false),
    cli_spec("pip", &[], false),
    cli_spec("pip3", &[], false),
    cli_spec("docker", KUBE_DOCKER_FLAGS, false),
    cli_spec("kubectl", KUBE_DOCKER_FLAGS, false),
    cli_spec("gh", &[], false),
    cli_spec("brew", &[], false),
    cli_spec("tmux", &["-S", "-L", "-f"], false),
    cli_spec("collab", &[], false),
    cli_spec("zterm", &[], false),
    cli_spec("rustup", &[], false),
    cli_spec("go", &[], false),
    cli_spec("dotnet", &[], false),
    cli_spec("aws", &[], false),
    cli_spec("gcloud", &[], false),
    cli_spec("systemctl", &[], false),
    cli_spec("launchctl", &[], false),
];

// @table:operators object=ShellToolCategory module=shell_semantic
pub const SHELL_TOOL_CATEGORY_TABLE: &[(&str, &[&str])] = &[
    (
        "search",
        &["rg", "grep", "egrep", "fgrep", "ag", "ack", "fd", "find", "locate"],
    ),
    (
        "read",
        &[
            "cat", "head", "tail", "less", "more", "ls", "ll", "tree", "stat", "file", "wc",
            "pwd", "which", "ps", "env", "printenv", "uname", "whoami", "date", "du", "df", "sed",
        ],
    ),
    (
        "write",
        &["mkdir", "touch", "cp", "mv", "rm", "chmod", "chown", "ln", "tee"],
    ),
];

// @table:operators object=GitSubcommandCategory module=shell_semantic
pub const GIT_SUBCOMMAND_CATEGORY_TABLE: &[(&str, &[&str])] = &[
    (
        "read",
        &[
            "status", "log", "diff", "show", "branch", "rev-parse", "ls-files", "ls-tree",
            "grep", "worktree", "describe", "tag", "remote",
        ],
    ),
    (
        "write",
        &[
            "add", "commit", "checkout", "switch", "merge", "rebase", "push", "pull", "reset",
            "revert", "cherry-pick", "stash", "fetch",
        ],
    ),
];

// @table:operators object=NativeToolCategory module=shell_semantic
pub const NATIVE_TOOL_CATEGORY_TABLE: &[(&str, &[&str])] = &[
    ("read", &["read_file", "file.read"]),
    ("write", &["write_file", "edit_file", "file.write", "file.edit"]),
    (
        "search",
        &["code.search", "code.symbols", "code.calls", "code.value_flow", "code.query"],
    ),
    ("command", &["exec_command", "shell"]),
];

/// Exports the single-source shell grammar tables for `GET /api/system/ui-schema` and parity gates.
pub fn export_shell_grammar_schema_json() -> Value {
    let mut pre_value_flags = serde_json::Map::new();
    let mut subcommand_clis = Vec::with_capacity(SHELL_SUBCOMMAND_CLI_TABLE.len());
    for row in SHELL_SUBCOMMAND_CLI_TABLE {
        subcommand_clis.push(row.cli);
        if !row.pre_value_flags.is_empty() {
            pre_value_flags.insert(row.cli.to_string(), json!(row.pre_value_flags));
        }
    }
    json!({
        "wrapperTools": SHELL_WRAPPER_TOOLS,
        "setupBuiltins": SHELL_SETUP_BUILTINS,
        "subcommandClis": subcommand_clis,
        "preSubcommandValueFlags": pre_value_flags,
    })
}

pub fn is_shell_wrapper_tool(name: &str) -> bool {
    SHELL_WRAPPER_TOOLS.contains(&name)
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
    split_shell_segments_with_links(cmd)
        .map(|segs| segs.into_iter().map(|seg| seg.text).collect())
        .unwrap_or_default()
}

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

/// Splits a command list into `(link, text)` pairs, reporting the joining operator and returning
/// `None` when the list cannot be reproduced faithfully.
pub(crate) fn split_shell_segments_with_links(cmd: &str) -> Option<Vec<ParsedSegment>> {
    let mut segments: Vec<ParsedSegment> = Vec::new();
    let mut cur = String::new();
    let mut chars = cmd.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    let mut after_redirection = false;
    let mut pending: Option<ShellLink> = None;
    let boundary = |segments: &mut Vec<ParsedSegment>,
                    cur: &mut String,
                    pending: &mut Option<ShellLink>|
     -> Option<()> {
        let text = cur.trim().to_string();
        cur.clear();
        if text.is_empty() {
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
                    return None;
                }
                pending = Some(ShellLink::Seq);
                after_redirection = false;
            }
            '&' => {
                if chars.peek() == Some(&'&') {
                    chars.next();
                    if pending.is_some() && cur.trim().is_empty() {
                        return None;
                    }
                    boundary(&mut segments, &mut cur, &mut pending)?;
                    pending = Some(ShellLink::And);
                    after_redirection = false;
                } else if after_redirection {
                    cur.push(ch);
                } else {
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
        segments.push(ParsedSegment {
            text: cur.trim().to_string(),
            link: pending.take().unwrap_or(ShellLink::Seq),
        });
    }
    if pending.is_some() {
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
            '#' if !has_token => break,
            _ => {
                cur.push(ch);
                has_token = true;
            }
        }
    }
    if has_token {
        tokens.push(cur);
    }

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
        let Some(rule) = SHELL_UNWRAP_RULE_TABLE
            .iter()
            .find(|r| r.tools.contains(&base.as_str()))
        else {
            return tokens;
        };
        match rule.mode {
            ShellUnwrapMode::SingleTokenPrefix => {
                if tokens.len() > 1 {
                    tokens.remove(0);
                    continue;
                }
                return tokens;
            }
            ShellUnwrapMode::SingleFlagPrefix { value_flag } => {
                let mut i = 1;
                if i < tokens.len() && tokens[i] == value_flag {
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
            ShellUnwrapMode::FlagPrefix {
                value_flags,
                allow_env_assign,
                extra_positional,
            } => {
                let mut i = 1;
                while i < tokens.len() {
                    let t = tokens[i].as_str();
                    if value_flags.contains(&t) {
                        i += 2;
                    } else if t.starts_with('-') || (allow_env_assign && is_env_assignment(t)) {
                        i += 1;
                    } else {
                        break;
                    }
                }
                let cut = i + extra_positional;
                if cut < tokens.len() {
                    tokens.drain(0..cut);
                    continue;
                }
                return tokens;
            }
            ShellUnwrapMode::InnerShellScript => {
                let mut i = 1;
                let mut has_c = false;
                while i < tokens.len() && tokens[i].starts_with('-') {
                    let f = &tokens[i];
                    if f == "-c"
                        || f == "-lc"
                        || f == "-cl"
                        || (!f.starts_with("--") && f.contains('c'))
                    {
                        has_c = true;
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                if has_c && i < tokens.len() {
                    let inner_segs = split_shell_segments(&strip_heredoc_bodies(&tokens[i]));
                    if let Some(inner_toks) = pick_primary_segment_tokens(&inner_segs, depth + 1) {
                        return inner_toks;
                    }
                }
                return tokens;
            }
        }
    }
}

pub(super) fn is_setup_builtin(tool: &str) -> bool {
    SHELL_SETUP_BUILTINS.contains(&tool)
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

    if let Some(spec) = SHELL_SUBCOMMAND_CLI_TABLE
        .iter()
        .find(|s| s.cli == tool.as_str())
    {
        let mut i = 0;
        while i < rest.len() {
            let tok = &rest[i];
            if subcommand.is_none() {
                if spec.allow_plus_toolchain && tok.starts_with('+') {
                    flags.push(tok.clone());
                    preview_parts.push(tok.clone());
                    i += 1;
                    continue;
                }
                if tok.starts_with('-') {
                    flags.push(tok.clone());
                    preview_parts.push(tok.clone());
                    if spec.pre_value_flags.contains(&tok.as_str()) && i + 1 < rest.len() {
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
        Some(if joined.chars().count() > 120 {
            format!("{}…", joined.chars().take(120).collect::<String>())
        } else {
            joined
        })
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
    if parsed.tool == "git" {
        if let Some(sub) = parsed.subcommand.as_deref() {
            for (cat, subs) in GIT_SUBCOMMAND_CATEGORY_TABLE {
                if subs.contains(&sub) {
                    return cat;
                }
            }
        }
        return "command";
    }
    for (cat, tools) in SHELL_TOOL_CATEGORY_TABLE {
        if tools.contains(&parsed.tool.as_str()) {
            return cat;
        }
    }
    "command"
}

pub(super) fn classify_tool_category(name: &str) -> &'static str {
    for (cat, names) in NATIVE_TOOL_CATEGORY_TABLE {
        if names.contains(&name) {
            return cat;
        }
    }
    "control"
}

pub(super) fn fail_result(call: &ToolCall, msg: &str) -> ToolResult {
    fail_result_with_capability(call, &super::ShellGuardRejection::plain(msg.to_string()))
}

pub(super) fn fail_result_with_capability(
    call: &ToolCall,
    rejection: &super::ShellGuardRejection,
) -> ToolResult {
    let msg = rejection.message.as_str();
    let lower = msg.to_ascii_lowercase();
    let permission_blocked = [
        "sandbox:",
        "safety guard",
        "turbo safety guard",
    ]
    .iter()
    .any(|p| lower.starts_with(p))
        || [
            "outside workspace",
            "escapes workspace",
            "permission denied (os error 13)",
            "eacces",
        ]
        .iter()
        .any(|p| lower.contains(p));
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

        let schema = export_shell_grammar_schema_json();
        assert_eq!(schema["wrapperTools"].as_array().unwrap().len(), 7);
        assert_eq!(schema["subcommandClis"].as_array().unwrap().len(), 23);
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
