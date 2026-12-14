use super::fs_sandbox::{canonicalize_or_normalize, path_starts_with_root};
use regex::Regex;
use std::path::Path;
use std::sync::OnceLock;

pub(super) fn strip_heredoc_bodies(cmd: &str) -> String {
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

/// A system temp directory may live below a broad locked ancestor (macOS `$TMPDIR` is commonly
/// `/var/folders/.../T`, while `/var` stays locked). Permit only writes whose canonical target
/// remains inside both the explicitly assigned workspace and that OS temp root. This does not
/// permit symlink escapes or writes outside the task workspace.
fn is_assigned_temp_workspace_write(
    path: &Path,
    workspace: &Path,
    temp_root: &Path,
    locked_root: &Path,
) -> bool {
    locked_root != Path::new("/")
        && workspace != temp_root
        && path_starts_with_root(temp_root, locked_root)
        && path_starts_with_root(workspace, temp_root)
        && path_starts_with_root(workspace, locked_root)
        && path_starts_with_root(path, workspace)
}

/// Checks if a direct `write_file` / `edit_file` target hits a configured `write_locked_dirs` entry.
/// The sole exception is an assigned workspace beneath a locked ancestor of the OS temp root;
/// all checks use canonical paths so symlink escapes remain blocked.
pub fn detect_dangerous_file_write(
    path: &Path,
    cfg: &ha_types::SafetyGuardConfig,
) -> Option<String> {
    detect_dangerous_file_write_inner(path, None, cfg)
}

/// Workspace-aware variant used by the file-write tool after its workspace boundary check.
pub fn detect_dangerous_file_write_with_workspace(
    path: &Path,
    workspace_root: &Path,
    cfg: &ha_types::SafetyGuardConfig,
) -> Option<String> {
    detect_dangerous_file_write_inner(path, Some(workspace_root), cfg)
}

fn detect_dangerous_file_write_inner(
    path: &Path,
    workspace_root: Option<&Path>,
    cfg: &ha_types::SafetyGuardConfig,
) -> Option<String> {
    if !cfg.enabled {
        return None;
    }
    let target = canonicalize_or_normalize(path);
    let workspace = workspace_root.map(canonicalize_or_normalize);
    let temp_root = workspace_root.map(|_| canonicalize_or_normalize(&std::env::temp_dir()));
    for raw_dir in &cfg.write_locked_dirs {
        let expanded = expand_home_prefix(raw_dir);
        if expanded.trim().is_empty() {
            continue;
        }
        let locked_root = canonicalize_or_normalize(Path::new(&expanded));
        let workspace_temp_exception = workspace.as_deref().zip(temp_root.as_deref()).is_some_and(
            |(workspace, temp_root)| {
                is_assigned_temp_workspace_write(&target, workspace, temp_root, &locked_root)
            },
        );
        if path_starts_with_root(&target, &locked_root)
            && !workspace_temp_exception
        {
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
    let start_idx = if tokens.first().copied() == Some("sudo") { 2 } else { 1 };
    if tokens.len() <= start_idx {
        return None;
    }
    let verb = tokens.get(start_idx.saturating_sub(1)).copied().unwrap_or("");
    let has_recursive_flag = verb == "rmdir"
        || tokens[start_idx..].iter().any(|tok| {
            if *tok == "--recursive" {
                return true;
            }
            if let Some(short) = tok.strip_prefix('-') {
                !short.starts_with('-') && (short.contains('r') || short.contains('R'))
            } else {
                false
            }
        });
    let path_tokens: Vec<&str> = tokens[start_idx..]
        .iter()
        .copied()
        .filter(|tok| !tok.starts_with('-'))
        .collect();
    let is_bulk_multi = path_tokens.len() >= 2;
    for tok in &path_tokens {
        let cleaned = tok.trim_matches(|c| c == '"' || c == '\'');
        let has_wildcard = cleaned.contains('*') || cleaned.contains('?') || cleaned.contains('[');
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
            if dir_clean.is_empty() {
                continue;
            }
            if tok_no_wild == dir_clean {
                return Some(dir_trimmed.to_string());
            }
            // Allow removing a SINGLE targeted non-recursive, non-wildcard file (e.g. cleaning up
            // an erroneous `/etc/config/fake.conf`), while strictly blocking recursive, wildcard,
            // or multi-target bulk deletions under write-locked directories.
            if expanded_tok.starts_with(&format!("{dir_clean}/"))
                && (has_recursive_flag || has_wildcard || is_bulk_multi)
            {
                return Some(format!("{dir_trimmed}（禁止批量/递归/通配符删除）"));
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


#[cfg(test)]
mod tests {
    use super::*;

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

        // Pure read-only reads/scans under root/home are ALLOWED; bulk deletion under root/home stays blocked.
        assert!(detect_dangerous_shell_command("find /root -maxdepth 2 -name fake.conf").is_none());
        assert!(detect_dangerous_shell_command("find / -name bar").is_none());
        assert!(detect_dangerous_shell_command("ls -R ~").is_none());
        assert!(detect_dangerous_shell_command("find /root -name '*.conf' -delete").is_some());
        assert!(detect_dangerous_shell_command("find /etc -exec rm {} \\;").is_some());

        // Single targeted non-recursive file removal is ALLOWED, while bulk/recursive/wildcard removal stays blocked.
        assert!(detect_dangerous_shell_command("rm /etc/config/fake.conf").is_none());
        assert!(detect_dangerous_shell_command("rm -f /etc/config/fake.conf").is_none());
        assert!(detect_dangerous_shell_command("rm -rf /etc").is_some());
        assert!(detect_dangerous_shell_command("rm -rf /etc/config").is_some());
        assert!(detect_dangerous_shell_command("rm /etc/config/*").is_some());
        assert!(detect_dangerous_shell_command("rm /etc/config/a.conf /etc/config/b.conf").is_some());
    }
}
