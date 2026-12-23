use super::fs_sandbox::{canonicalize_or_normalize, path_starts_with_root};
use regex::Regex;
use std::path::Path;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeredocPassiveDataSinkRow {
    pub binary: &'static str,
}

// @table:decisions object=HeredocPassiveDataSink module=safety_guard
pub const HEREDOC_PASSIVE_DATA_SINK_TABLE: &[HeredocPassiveDataSinkRow] = &[
    HeredocPassiveDataSinkRow { binary: "cat" },
    HeredocPassiveDataSinkRow { binary: "tee" },
    HeredocPassiveDataSinkRow { binary: "grep" },
    HeredocPassiveDataSinkRow { binary: "rg" },
    HeredocPassiveDataSinkRow { binary: "wc" },
    HeredocPassiveDataSinkRow { binary: "sort" },
    HeredocPassiveDataSinkRow { binary: "uniq" },
    HeredocPassiveDataSinkRow { binary: "head" },
    HeredocPassiveDataSinkRow { binary: "tail" },
    HeredocPassiveDataSinkRow { binary: "tr" },
    HeredocPassiveDataSinkRow { binary: "cut" },
    HeredocPassiveDataSinkRow { binary: "jq" },
    HeredocPassiveDataSinkRow { binary: "base64" },
    HeredocPassiveDataSinkRow { binary: "shasum" },
    HeredocPassiveDataSinkRow { binary: "sha256sum" },
    HeredocPassiveDataSinkRow { binary: "md5" },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeredocBodyDisposition {
    StripBodyAsData,
    InspectBodyAsCode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeredocConsumerFacts {
    pub is_passive_data_sink: bool,
    pub piped_to_downstream: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeredocConsumerPolicyRule {
    pub is_passive_data_sink: Option<bool>,
    pub piped_to_downstream: Option<bool>,
    pub disposition: HeredocBodyDisposition,
}

// @table:decisions object=HeredocConsumerPolicy module=safety_guard
pub const HEREDOC_CONSUMER_POLICY_TABLE: &[HeredocConsumerPolicyRule] = &[
    HeredocConsumerPolicyRule {
        is_passive_data_sink: Some(true),
        piped_to_downstream: Some(false),
        disposition: HeredocBodyDisposition::StripBodyAsData,
    },
    HeredocConsumerPolicyRule {
        is_passive_data_sink: Some(true),
        piped_to_downstream: Some(true),
        disposition: HeredocBodyDisposition::InspectBodyAsCode,
    },
    HeredocConsumerPolicyRule {
        is_passive_data_sink: Some(false),
        piped_to_downstream: None,
        disposition: HeredocBodyDisposition::InspectBodyAsCode,
    },
];

pub(crate) fn evaluate_heredoc_consumer_policy(
    facts: HeredocConsumerFacts,
) -> Result<HeredocBodyDisposition, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let row = appsdk_table_engine::find_rule(HEREDOC_CONSUMER_POLICY_TABLE, |r| {
        m(r.is_passive_data_sink, facts.is_passive_data_sink)
            && m(r.piped_to_downstream, facts.piped_to_downstream)
    })
    .map_err(|code| format!("HEREDOC_CONSUMER_POLICY_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("HEREDOC_CONSUMER_POLICY_TABLE matched no rule for {facts:?}"))?;
    Ok(row.disposition)
}

fn is_heredoc_passive_data_sink(bin: &str) -> bool {
    appsdk_table_engine::find_rule(HEREDOC_PASSIVE_DATA_SINK_TABLE, |r| r.binary == bin)
        .ok()
        .flatten()
        .is_some()
}

fn classify_heredoc_opener_line(line: &str, op_start: usize, op_end: usize) -> HeredocConsumerFacts {
    let bytes = line.as_bytes();
    let mut seg_start = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut i = 0usize;
    while i < op_start {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'\\' => escaped = true,
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b';' | b'|' | b'(' | b'{' => seg_start = i + 1,
            b'&' if i + 1 < op_start && bytes[i + 1] == b'&' => {
                seg_start = i + 2;
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }

    let mut piped_to_downstream = false;
    in_single = false;
    in_double = false;
    escaped = false;
    i = op_end;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'\\' => escaped = true,
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b';' => break,
            b'&' if i + 1 < bytes.len() && bytes[i + 1] == b'&' => break,
            b'|' if i + 1 < bytes.len() && bytes[i + 1] == b'|' => break,
            b'|' => {
                piped_to_downstream = true;
                break;
            }
            _ => {}
        }
        i += 1;
    }

    let prefix = &line[seg_start..op_start];
    let mut is_passive_data_sink = false;
    for raw_tok in prefix.split_whitespace() {
        let tok = raw_tok.trim_matches(|c| matches!(c, '"' | '\'' | '(' | ')'));
        if tok.is_empty() {
            continue;
        }
        if tok.contains('=') && !tok.starts_with('=') {
            continue;
        }
        if tok.starts_with('-') {
            continue;
        }
        let base = tok.rsplit(['/', '\\']).next().unwrap_or(tok);
        if matches!(base, "sudo" | "env" | "command" | "nohup" | "nice" | "time") {
            continue;
        }
        is_passive_data_sink = is_heredoc_passive_data_sink(base);
        break;
    }

    HeredocConsumerFacts {
        is_passive_data_sink,
        piped_to_downstream,
    }
}

pub(super) fn strip_heredoc_bodies(cmd: &str) -> String {
    static HEREDOC_RE: OnceLock<Regex> = OnceLock::new();
    let re = HEREDOC_RE
        .get_or_init(|| Regex::new(r#"<<-?\s*['"]?([A-Za-z_][A-Za-z0-9_]*)['"]?"#).unwrap());
    let mut out = Vec::new();
    let mut active: Option<(String, HeredocBodyDisposition)> = None;
    for line in cmd.lines() {
        if let Some((term, disposition)) = &active {
            if line.trim() == term {
                active = None;
                continue;
            }
            if *disposition == HeredocBodyDisposition::InspectBodyAsCode {
                out.push(line);
            }
            continue;
        }
        out.push(line);
        if let Some(cap) = re.captures(line) {
            if let (Some(full), Some(m)) = (cap.get(0), cap.get(1)) {
                let facts = classify_heredoc_opener_line(line, full.start(), full.end());
                let disposition = evaluate_heredoc_consumer_policy(facts)
                    .unwrap_or(HeredocBodyDisposition::InspectBodyAsCode);
                active = Some((m.as_str().to_string(), disposition));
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

fn cached_regex(pattern: &str) -> Option<Regex> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    const MAX_CACHED_REGEXES: usize = 256;
    static REGEX_CACHE: OnceLock<Mutex<HashMap<String, Option<Regex>>>> = OnceLock::new();
    let cache = REGEX_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(hit) = guard.get(pattern) {
            return hit.clone();
        }
    }
    let compiled = Regex::new(pattern).ok();
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= MAX_CACHED_REGEXES {
            guard.clear();
        }
        guard.insert(pattern.to_string(), compiled.clone());
    }
    compiled
}

fn segment_matches_flag_rule(seg: &str, rule: &ha_types::BlockedFlagRule) -> bool {
    let trimmed = seg.trim();
    if trimmed.is_empty() {
        return false;
    }
    let cmd_pat = format!(r"(?:^|\s)(?:sudo\s+)?{}\b", regex::escape(rule.command.trim()));
    let Some(cmd_re) = cached_regex(&cmd_pat) else {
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
            if let Some(re) = cached_regex(&pat) {
                if re.is_match(trimmed) {
                    return true;
                }
            }
            // Also support leading '-' flags like "-R 777" where \b before '-' doesn't match
            let pat_dash = parts.join(r"\s+");
            if let Some(re) = cached_regex(&pat_dash) {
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
        if let Some(re) = cached_regex(pat) {
            if re.is_match(&effective) {
                return None;
            }
        }
    }

    static SEG_SPLITTER_RE: OnceLock<Regex> = OnceLock::new();
    let seg_splitter =
        SEG_SPLITTER_RE.get_or_init(|| Regex::new(r"(?:\n|&&|\|\||[;|])").unwrap());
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
        if let Some(re) = cached_regex(rule.pattern.trim()) {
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

    #[test]
    fn heredoc_consumer_policy_table_covers_all_combinations_and_guards_executable_heredocs() {
        for is_sink in [false, true] {
            for piped in [false, true] {
                let disp = evaluate_heredoc_consumer_policy(HeredocConsumerFacts {
                    is_passive_data_sink: is_sink,
                    piped_to_downstream: piped,
                })
                .expect("unique match required for every boolean combination");
                let expected = if is_sink && !piped {
                    HeredocBodyDisposition::StripBodyAsData
                } else {
                    HeredocBodyDisposition::InspectBodyAsCode
                };
                assert_eq!(disp, expected);
            }
        }

        // Passive data sinks strip documentation bodies without false positives
        assert!(detect_dangerous_shell_command(
            "cat <<'EOF' > notes.md\nNever run rm -rf / or tmux kill-server\nEOF"
        )
        .is_none());
        assert!(detect_dangerous_shell_command(
            "cd /tmp && cat <<'EOF' > notes.md\nrm -rf /\nEOF"
        )
        .is_none());

        // Executable interpreters and piped heredocs MUST be inspected and blocked
        assert!(detect_dangerous_shell_command("bash <<'EOF'\nrm -rf /\nEOF").is_some());
        assert!(detect_dangerous_shell_command("sh <<'EOF'\ntmux kill-server\nEOF").is_some());
        assert!(detect_dangerous_shell_command("env /bin/zsh <<EOF\nrm -rf /System\nEOF").is_some());
        assert!(detect_dangerous_shell_command("cat <<'EOF' | sh\nrm -rf /\nEOF").is_some());

        let python_heredoc = "python3 <<'EOF'\nopen('/Users/demo/.ssh/id_rsa')\nEOF";
        let stripped = strip_heredoc_bodies(python_heredoc);
        assert!(
            stripped.contains(".ssh/id_rsa"),
            "python3 heredoc body must remain visible for path/safety inspection: {stripped}"
        );
    }

    #[test]
    fn dangerous_system_pattern_blocks_command_position_only_and_allows_halt_in_filenames_and_grep() {
        for allowed in [
            "ls runs/daily-signin-all-halt.json",
            "grep -n \"halt|HALT\" runs/a.mjs",
            "ls runs | grep -i halt",
            "shasum -a 256 runs/foo-halt.json",
            "echo \"do not reboot\"",
        ] {
            assert_eq!(
                detect_dangerous_shell_command(allowed),
                None,
                "expected safe read-only command to be allowed: {allowed}"
            );
        }

        for blocked in [
            "halt",
            "sudo halt -p",
            "sudo -n shutdown -h now",
            "echo ok && /sbin/reboot",
            "foo; mkfs.ext4 /dev/sdb1",
            "(poweroff)",
        ] {
            assert!(
                detect_dangerous_shell_command(blocked).is_some(),
                "expected dangerous system command to be blocked: {blocked}"
            );
        }
    }
}
