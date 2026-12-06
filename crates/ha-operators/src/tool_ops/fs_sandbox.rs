use ha_types::{FileChangeRecord, SandboxConfig, SandboxMode};
use std::fs;
use std::path::{Path, PathBuf};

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
    // Always allow read-only access to HumanAgent's own spilled tool outputs and data_root
    // (critical on OpenWrt/systemd where HOME may be unset or `/` instead of `/root`).
    if !is_write {
        let target_str = target_canon.to_string_lossy();
        if target_str.contains("/.humanagent/artifacts/spills/")
            || target_str.starts_with("/root/.humanagent/artifacts/spills/")
        {
            return true;
        }
        if let Ok(data_root) = std::env::var("HUMANAGENT_DATA_ROOT") {
            if !data_root.trim().is_empty() {
                let dr_canon = canonicalize_or_normalize(Path::new(data_root.trim()));
                if target_canon.starts_with(&dr_canon) {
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
    for tmp_root in ["/tmp", "/private/tmp", "/var/folders", "/private/var/folders"] {
        let tc = canonicalize_or_normalize(Path::new(tmp_root));
        if target_canon.starts_with(&tc) {
            return true;
        }
    }
    false
}

fn expand_home_token(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            if trimmed == "~" || trimmed == "$HOME" {
                return home;
            }
            if let Some(rest) = trimmed.strip_prefix("~/") {
                return format!("{home}/{rest}");
            }
            if let Some(rest) = trimmed.strip_prefix("$HOME/") {
                return format!("{home}/{rest}");
            }
        }
    }
    trimmed.to_string()
}

/// Enforces project workspace boundary for both file tools and shell commands
/// (active in `ReadOnly`, `WorkspaceWrite`, and `Turbo`; only `Unrestricted` bypasses).
pub(super) fn check_workspace_boundary(
    workspace_root: &Path,
    raw: &str,
    sandbox: &SandboxConfig,
    is_write: bool,
) -> Result<PathBuf, String> {
    let expanded = expand_home_token(raw);
    let p = Path::new(&expanded);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        workspace_root.join(p)
    };
    if sandbox.mode == SandboxMode::Unrestricted {
        return Ok(joined);
    }
    let root_canon = canonicalize_or_normalize(workspace_root);
    let target_canon = canonicalize_or_normalize(&joined);
    if target_canon.starts_with(&root_canon) {
        return Ok(joined);
    }
    for extra in &sandbox.extra_allowed_paths {
        let ep = canonicalize_or_normalize(Path::new(&expand_home_token(extra)));
        if target_canon.starts_with(&ep) {
            return Ok(joined);
        }
    }
    if is_default_allowed_path(&target_canon, is_write) {
        return Ok(joined);
    }
    Err(format!(
        "sandbox: path outside workspace (approval required): {}",
        joined.display()
    ))
}

fn is_system_toolchain_or_device_path(p: &str) -> bool {
    const SAFE_SYSTEM_PREFIXES: &[&str] = &[
        "/bin/",
        "/usr/bin/",
        "/usr/local/bin/",
        "/opt/homebrew/",
        "/dev/",
        "/System/",
        "/Library/Frameworks/",
        "/usr/lib/",
        "/usr/share/",
        "/etc/ssl/",
    ];
    SAFE_SYSTEM_PREFIXES.iter().any(|pref| p.starts_with(pref))
}

/// Checks whether a shell command references paths outside `workspace_root` / allowed paths
/// without prior approval. Ignores heredoc bodies and standard system toolchain binaries.
pub(super) fn check_shell_command_workspace_paths(
    cmd: &str,
    workspace_root: &Path,
    sandbox: &SandboxConfig,
) -> Result<(), String> {
    if sandbox.mode == SandboxMode::Unrestricted {
        return Ok(());
    }
    let effective = super::safety_guard::strip_heredoc_bodies(cmd);
    for raw_word in effective.split(|c: char| {
        c.is_whitespace() || matches!(c, ';' | '|' | '&' | '(' | ')' | '<' | '>')
    }) {
        let tok = raw_word.trim_matches(|c| matches!(c, '"' | '\'' | '`'));
        if tok.is_empty() {
            continue;
        }
        let candidate = if let Some((_, rhs)) = tok.split_once('=') {
            rhs.trim_matches(|c| matches!(c, '"' | '\''))
        } else {
            tok
        };
        if candidate.is_empty()
            || candidate.contains("://")
            || candidate.starts_with("//")
        {
            continue;
        }
        // Strip trailing glob wildcard for prefix/directory boundary check (e.g. ~/Documents/*)
        let clean = candidate.trim_end_matches('*');
        if clean.is_empty() {
            continue;
        }
        let is_home_expr = clean == "~"
            || clean.starts_with("~/")
            || clean == "$HOME"
            || clean.starts_with("$HOME/");
        let is_abs = clean.starts_with('/');
        let has_parent_escape = clean == ".."
            || clean.starts_with("../")
            || clean.contains("/../")
            || clean.ends_with("/..");
        if !(is_home_expr || is_abs || has_parent_escape) {
            continue;
        }
        if is_abs && (clean == "/" || is_system_toolchain_or_device_path(clean)) {
            continue;
        }
        // Ignore single-slash regex/sed expressions like `/foo/bar/` unless it starts with a real root dir
        if is_abs && clean.ends_with('/') && clean.matches('/').count() >= 3 && !Path::new(clean).exists() {
            let first_seg = clean.trim_start_matches('/').split('/').next().unwrap_or("");
            if !matches!(first_seg, "Users" | "home" | "Volumes" | "Applications" | "Library" | "etc" | "var" | "opt" | "root") {
                continue;
            }
        }
        check_workspace_boundary(workspace_root, clean, sandbox, false)?;
    }
    Ok(())
}

/// Extracts the blocked external path from a `sandbox: path outside workspace ...` error string.
pub fn extract_outside_workspace_path(reason: &str) -> Option<String> {
    for marker in [
        "sandbox: path outside workspace (approval required): ",
        "sandbox: path outside workspace: ",
    ] {
        if let Some(idx) = reason.find(marker) {
            let rest = reason[idx + marker.len()..].trim();
            let path = rest.lines().next().unwrap_or(rest).trim();
            if !path.is_empty() {
                return Some(path.to_string());
            }
        }
    }
    None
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


#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{run_tool_operator_with_cancel, ToolContext};
    use ha_types::ToolCall;
    use serde_json::Value;
    use std::collections::BTreeMap;
    use std::time::Duration;
    use tokio::sync::watch;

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
    fn resolve_target_path_allows_global_skill_reads_and_playground_worktrees_and_blocks_traversal() {
        let ro_sb = SandboxConfig {
            mode: SandboxMode::ReadOnly,
            ..SandboxConfig::default()
        };
        let ws = Path::new("/tmp/fake-workspace");
        if let Ok(home) = std::env::var("HOME") {
            let skill_path = format!("{home}/.agents/skills/nn-code/SKILL.md");
            assert!(check_workspace_boundary(ws, &skill_path, &ro_sb, false).is_ok());
            assert!(check_workspace_boundary(ws, &skill_path, &ro_sb, true).is_err());
        }
        assert!(check_workspace_boundary(ws, "/Volumes/extension/playground/humanagent/wt-demo/foo.rs", &ro_sb, true).is_ok());
        assert!(check_workspace_boundary(ws, "/Volumes/extension/playground/../../../etc/passwd", &ro_sb, true).is_err());
        assert!(check_workspace_boundary(ws, "/etc/hosts", &ro_sb, true).is_err());
    }

    #[test]
    fn shell_workspace_guard_blocks_outside_paths_until_approved_and_allows_workspace_and_tmp() {
        let ws = Path::new("/Volumes/extension/code/humanagent");
        let mut sb = SandboxConfig::default(); // Turbo mode
        let err = check_shell_command_workspace_paths(
            "cd /Users/fanzhang/Documents/projects/humanagent && git status",
            ws,
            &sb,
        )
        .unwrap_err();
        assert!(err.starts_with("sandbox: path outside workspace (approval required): "));
        let extracted = extract_outside_workspace_path(&err).unwrap();
        assert_eq!(extracted, "/Users/fanzhang/Documents/projects/humanagent");

        // After approval grants that path in extra_allowed_paths, it is permitted
        sb.extra_allowed_paths.push(extracted);
        assert!(check_shell_command_workspace_paths(
            "cd /Users/fanzhang/Documents/projects/humanagent && git status",
            ws,
            &sb,
        )
        .is_ok());

        // Workspace, playground worktrees, /tmp, toolchain binaries, and URLs are allowed
        assert!(check_shell_command_workspace_paths(
            "cd /Volumes/extension/playground/humanagent/wt-1 && /usr/bin/env cargo test && curl -s https://example.com/a/b >/tmp/out.txt",
            ws,
            &SandboxConfig::default(),
        )
        .is_ok());
    }
}
