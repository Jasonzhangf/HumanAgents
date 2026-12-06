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
    false
}

pub(super) fn resolve_target_path(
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
            assert!(resolve_target_path(ws, &skill_path, &ro_sb, false).is_ok());
            assert!(resolve_target_path(ws, &skill_path, &ro_sb, true).is_err());
        }
        assert!(resolve_target_path(ws, "/Volumes/extension/playground/humanagent/wt-demo/foo.rs", &ro_sb, true).is_ok());
        assert!(resolve_target_path(ws, "/Volumes/extension/playground/../../../etc/passwd", &ro_sb, true).is_err());
        assert!(resolve_target_path(ws, "/etc/hosts", &ro_sb, true).is_err());
    }
}
