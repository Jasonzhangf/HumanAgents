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

    // 4. Unbounded home/root directory traversal scans (prevents macOS TCC dialog storms)
    if let Some(reason) = detect_unbounded_home_or_root_scan(&segments) {
        return Some(reason);
    }

    None
}

fn is_home_or_root_scan_target(raw: &str) -> bool {
    let cleaned = raw.trim().trim_matches(|c| c == '"' || c == '\'').trim_end_matches('/');
    if cleaned.is_empty() {
        return raw.trim().trim_matches(|c| c == '"' || c == '\'') == "/";
    }
    if matches!(
        cleaned,
        "/" | "/*" | "~" | "~/*" | "$HOME" | "$HOME/*" | "/Users" | "/Users/*" | "/home" | "/home/*"
    ) {
        return true;
    }
    let expanded = expand_home_prefix(cleaned);
    let exp_clean = expanded.trim_end_matches('/');
    if let Ok(home) = std::env::var("HOME") {
        let home_clean = home.trim_end_matches('/');
        if !home_clean.is_empty() && exp_clean == home_clean {
            return true;
        }
    }
    for prefix in ["/Users/", "/home/"] {
        if let Some(rest) = exp_clean.strip_prefix(prefix) {
            if !rest.is_empty() && !rest.contains('/') {
                return true;
            }
        }
    }
    false
}

fn detect_unbounded_home_or_root_scan(segments: &[&str]) -> Option<String> {
    for seg in segments {
        let tokens: Vec<&str> = seg.split_whitespace().collect();
        if tokens.is_empty() {
            continue;
        }
        let mut idx = 0;
        if tokens.get(idx).copied() == Some("sudo") {
            idx += 1;
        }
        let Some(cmd_raw) = tokens.get(idx).copied() else {
            continue;
        };
        let cmd_name = Path::new(cmd_raw)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(cmd_raw);
        let is_scanner = matches!(cmd_name, "find" | "fd" | "locate" | "mdfind");
        let is_recursive_ls = cmd_name == "ls"
            && tokens[idx + 1..]
                .iter()
                .any(|t| t.starts_with('-') && t.contains('R'));
        if !is_scanner && !is_recursive_ls {
            continue;
        }
        for tok in &tokens[idx + 1..] {
            if tok.starts_with('-') {
                continue;
            }
            if is_home_or_root_scan_target(tok) {
                return Some(format!(
                    "禁止越界扫描用户主目录或系统根目录：{}",
                    tok.trim_matches(|c| c == '"' || c == '\'')
                ));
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

        // Unbounded home/root directory scan guard
        assert!(detect_dangerous_shell_command("find /Users/fanzhang -maxdepth 4 -type d -name foo").is_some());
        assert!(detect_dangerous_shell_command("find ~ -name foo").is_some());
        assert!(detect_dangerous_shell_command("find / -name bar").is_some());
        assert!(detect_dangerous_shell_command("ls -R ~").is_some());
        assert!(detect_dangerous_shell_command("find ./crates -name '*.rs'").is_none());
        assert!(detect_dangerous_shell_command("find /Volumes/extension/playground/humanagent -maxdepth 2").is_none());
    }
}
