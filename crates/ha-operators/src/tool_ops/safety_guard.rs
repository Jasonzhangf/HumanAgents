use super::fs_sandbox::{canonicalize_or_normalize, path_starts_with_root};
use pipeline_runtime::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};
use regex::Regex;
use std::path::Path;
use std::sync::OnceLock;

fn eval_flag_policy<O: Copy, const N: usize>(
    table: &[FlagRow<O, N>],
    facts: [bool; N],
    table_name: &'static str,
) -> O {
    FlagRowPolicy { rules: table }
        .decide(facts)
        .unwrap_or_else(|e| std::panic::panic_any(format!("{table_name} must be disjoint and exhaustive: {e}")))
}

// @table:protocols id=safety_guard.protected_charter_path object=ProtectedCharterPath module=safety_guard direction=inbound protocol=safety-guard-charter-path
pub const PROTECTED_CHARTER_PATH_TABLE: &[(&str, &str)] = &[
    (".agents", "CHARTER.md"),
    ("charters", "base_charter.md"),
];

const PROTECTED_CHARTER_WRITE_BLOCK_MSG: &str = r#"禁止通过普通文件写工具直接修改协作宪章（.agents/CHARTER.md 或 base_charter.md）；请调用 tool.call(name="charter.update", arguments={...}) 以经过双主权鉴权与内核自治开关同步。"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileWriteGuardVerdict {
    Allow,
    BlockProtectedCharter,
    BlockWriteLockedDir,
}

// @table:decisions object=FileWriteGuardPolicy module=safety_guard
/// Flag order: `[guard_enabled, is_protected_charter, is_unexempt_write_locked]`
pub const FILE_WRITE_GUARD_POLICY_TABLE: &[FlagRow<FileWriteGuardVerdict, 3>] = &[
    FlagRow { when: [NOT, ANY, ANY], out: FileWriteGuardVerdict::Allow },
    FlagRow { when: [IS, IS, ANY], out: FileWriteGuardVerdict::BlockProtectedCharter },
    FlagRow { when: [IS, NOT, IS], out: FileWriteGuardVerdict::BlockWriteLockedDir },
    FlagRow { when: [IS, NOT, NOT], out: FileWriteGuardVerdict::Allow },
];

pub fn evaluate_file_write_guard_policy(
    guard_enabled: bool,
    is_protected_charter: bool,
    is_unexempt_write_locked: bool,
) -> FileWriteGuardVerdict {
    eval_flag_policy(
        FILE_WRITE_GUARD_POLICY_TABLE,
        [guard_enabled, is_protected_charter, is_unexempt_write_locked],
        "FILE_WRITE_GUARD_POLICY_TABLE",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestructiveTargetKind {
    Root,
    Home,
    RelativeAnchor,
    Wildcard,
}

// @table:protocols id=safety_guard.dangerous_destructive_target object=DangerousDestructiveTarget module=safety_guard direction=inbound protocol=safety-guard-destructive-target
pub const DANGEROUS_DESTRUCTIVE_TARGETS_TABLE: &[(&str, DestructiveTargetKind)] = &[
    ("/", DestructiveTargetKind::Root),
    ("/*", DestructiveTargetKind::Root),
    ("~", DestructiveTargetKind::Home),
    ("~/", DestructiveTargetKind::Home),
    ("~/*", DestructiveTargetKind::Home),
    ("$HOME", DestructiveTargetKind::Home),
    ("$HOME/", DestructiveTargetKind::Home),
    ("$HOME/*", DestructiveTargetKind::Home),
    (".", DestructiveTargetKind::RelativeAnchor),
    ("./", DestructiveTargetKind::RelativeAnchor),
    ("..", DestructiveTargetKind::RelativeAnchor),
    ("../", DestructiveTargetKind::RelativeAnchor),
    ("*", DestructiveTargetKind::Wildcard),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteLockedDeleteVerdict {
    NotMatched,
    AllowSingleFile,
    BlockExactDir,
    BlockBulkUnderDir,
}

// @table:decisions object=WriteLockedDeletePolicy module=safety_guard
/// Flag order: `[exact_dir_match, under_locked_dir, is_bulk_recursive_or_wildcard]`
pub const WRITE_LOCKED_DELETE_POLICY_TABLE: &[FlagRow<WriteLockedDeleteVerdict, 3>] = &[
    FlagRow { when: [IS, ANY, ANY], out: WriteLockedDeleteVerdict::BlockExactDir },
    FlagRow { when: [NOT, IS, IS], out: WriteLockedDeleteVerdict::BlockBulkUnderDir },
    FlagRow { when: [NOT, IS, NOT], out: WriteLockedDeleteVerdict::AllowSingleFile },
    FlagRow { when: [NOT, NOT, ANY], out: WriteLockedDeleteVerdict::NotMatched },
];

pub fn evaluate_write_locked_delete_policy(
    exact_dir_match: bool,
    under_locked_dir: bool,
    is_bulk_recursive_or_wildcard: bool,
) -> WriteLockedDeleteVerdict {
    eval_flag_policy(
        WRITE_LOCKED_DELETE_POLICY_TABLE,
        [exact_dir_match, under_locked_dir, is_bulk_recursive_or_wildcard],
        "WRITE_LOCKED_DELETE_POLICY_TABLE",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagRuleShape {
    MultiWord,
    LongFlag,
    ShortCombinedFlag,
    BareToken,
}

// @table:decisions object=FlagRuleShapePolicy module=safety_guard
/// Flag order: `[contains_space, starts_with_double_dash, starts_with_single_dash]`
pub const FLAG_RULE_SHAPE_POLICY_TABLE: &[FlagRow<FlagRuleShape, 3>] = &[
    FlagRow { when: [IS, ANY, ANY], out: FlagRuleShape::MultiWord },
    FlagRow { when: [NOT, IS, ANY], out: FlagRuleShape::LongFlag },
    FlagRow { when: [NOT, NOT, IS], out: FlagRuleShape::ShortCombinedFlag },
    FlagRow { when: [NOT, NOT, NOT], out: FlagRuleShape::BareToken },
];

pub fn classify_flag_rule_shape(flag: &str) -> FlagRuleShape {
    eval_flag_policy(
        FLAG_RULE_SHAPE_POLICY_TABLE,
        [
            flag.contains(' '),
            flag.starts_with("--"),
            flag.starts_with('-'),
        ],
        "FLAG_RULE_SHAPE_POLICY_TABLE",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockedFlagScope {
    Unconditional,
    ProtectedOrWildcard,
}

// @table:protocols id=safety_guard.blocked_flag_scope object=BlockedFlagScope module=safety_guard direction=inbound protocol=safety-guard-blocked-flag-scope
pub const BLOCKED_FLAG_SCOPE_TABLE: &[(&str, BlockedFlagScope)] = &[
    ("protected_or_wildcard", BlockedFlagScope::ProtectedOrWildcard),
    ("any", BlockedFlagScope::Unconditional),
];

pub fn classify_blocked_flag_scope(scope: &str) -> BlockedFlagScope {
    ha_types::table_match::find_alias_exact(
        BLOCKED_FLAG_SCOPE_TABLE,
        scope,
        "BLOCKED_FLAG_SCOPE_TABLE",
    )
    .unwrap_or(BlockedFlagScope::Unconditional)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellGuardVerdict {
    Allow,
    BlockByFlagRule,
    BlockByDestructiveVerb,
    BlockByCommandPattern,
}

// @table:decisions object=ShellGuardVerdictPolicy module=safety_guard
/// Flag order: `[guard_enabled, allowlist_matched, flag_rule_blocked, destructive_verb_blocked, command_pattern_blocked]`
pub const SHELL_GUARD_VERDICT_POLICY_TABLE: &[FlagRow<ShellGuardVerdict, 5>] = &[
    FlagRow { when: [NOT, ANY, ANY, ANY, ANY], out: ShellGuardVerdict::Allow },
    FlagRow { when: [IS, IS, ANY, ANY, ANY], out: ShellGuardVerdict::Allow },
    FlagRow { when: [IS, NOT, IS, ANY, ANY], out: ShellGuardVerdict::BlockByFlagRule },
    FlagRow { when: [IS, NOT, NOT, IS, ANY], out: ShellGuardVerdict::BlockByDestructiveVerb },
    FlagRow { when: [IS, NOT, NOT, NOT, IS], out: ShellGuardVerdict::BlockByCommandPattern },
    FlagRow { when: [IS, NOT, NOT, NOT, NOT], out: ShellGuardVerdict::Allow },
];

pub fn evaluate_shell_guard_verdict(
    guard_enabled: bool,
    allowlist_matched: bool,
    flag_rule_blocked: bool,
    destructive_verb_blocked: bool,
    command_pattern_blocked: bool,
) -> ShellGuardVerdict {
    eval_flag_policy(
        SHELL_GUARD_VERDICT_POLICY_TABLE,
        [
            guard_enabled,
            allowlist_matched,
            flag_rule_blocked,
            destructive_verb_blocked,
            command_pattern_blocked,
        ],
        "SHELL_GUARD_VERDICT_POLICY_TABLE",
    )
}

pub const HEREDOC_PASSIVE_DATA_SINKS: &[&str] = &[
    "cat", "tee", "grep", "rg", "wc", "sort", "uniq", "head", "tail", "tr", "cut", "jq", "base64",
    "shasum", "sha256sum", "md5",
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

ha_types::impl_rule_match! {
    HeredocConsumerPolicyRule as HeredocConsumerFacts { opt: [is_passive_data_sink, piped_to_downstream]; }
}

pub(crate) fn evaluate_heredoc_consumer_policy(
    facts: HeredocConsumerFacts,
) -> Result<HeredocBodyDisposition, String> {
    ha_types::table_match::unique(HEREDOC_CONSUMER_POLICY_TABLE, &facts, "HEREDOC_CONSUMER_POLICY_TABLE", |r| r.disposition)
}

fn is_heredoc_passive_data_sink(bin: &str) -> bool {
    HEREDOC_PASSIVE_DATA_SINKS.contains(&bin)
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

/// Checks whether a path targets a protected collaboration charter file (`.agents/CHARTER.md`
/// or `charters/base_charter.md`) that must be mutated exclusively via `charter.update`.
pub fn is_protected_charter_file_path(path: &Path) -> bool {
    let mut prev: Option<&str> = None;
    let mut last: Option<&str> = None;
    for comp in path.components() {
        if let std::path::Component::Normal(os) = comp {
            if let Some(s) = os.to_str() {
                prev = last;
                last = Some(s);
            }
        }
    }
    let (Some(dir), Some(file)) = (prev, last) else {
        return false;
    };
    appsdk_table_engine::find_rule(PROTECTED_CHARTER_PATH_TABLE, |(d, f)| {
        dir.eq_ignore_ascii_case(d) && file.eq_ignore_ascii_case(f)
    })
    .expect("PROTECTED_CHARTER_PATH_TABLE must be disjoint")
    .is_some()
}

fn find_unexempt_write_locked_dir<'a>(
    target: &Path,
    workspace_root: Option<&Path>,
    cfg: &'a ha_types::SafetyGuardConfig,
) -> Option<&'a str> {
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
                is_assigned_temp_workspace_write(target, workspace, temp_root, &locked_root)
            },
        );
        if path_starts_with_root(target, &locked_root) && !workspace_temp_exception {
            return Some(raw_dir.as_str());
        }
    }
    None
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
    let is_protected_charter =
        is_protected_charter_file_path(&target) || is_protected_charter_file_path(path);
    let locked_dir_hit = (!is_protected_charter)
        .then(|| find_unexempt_write_locked_dir(&target, workspace_root, cfg))
        .flatten();
    match evaluate_file_write_guard_policy(
        cfg.enabled,
        is_protected_charter,
        locked_dir_hit.is_some(),
    ) {
        FileWriteGuardVerdict::Allow => None,
        FileWriteGuardVerdict::BlockProtectedCharter => {
            Some(PROTECTED_CHARTER_WRITE_BLOCK_MSG.to_string())
        }
        FileWriteGuardVerdict::BlockWriteLockedDir => {
            locked_dir_hit.map(|raw_dir| format!("禁止直接修改受保护的禁写目录：{raw_dir}"))
        }
    }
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
        if appsdk_table_engine::find_rule(DANGEROUS_DESTRUCTIVE_TARGETS_TABLE, |(pat, _)| {
            *pat == cleaned
        })
        .expect("DANGEROUS_DESTRUCTIVE_TARGETS_TABLE must be disjoint")
        .is_some()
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
        let is_bulk_delete = has_recursive_flag || has_wildcard || is_bulk_multi;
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
            // Allow removing a SINGLE targeted non-recursive, non-wildcard file (e.g. cleaning up
            // an erroneous `/etc/config/fake.conf`), while strictly blocking recursive, wildcard,
            // or multi-target bulk deletions under write-locked directories.
            let exact_dir_match = tok_no_wild == dir_clean;
            let under_locked_dir = !exact_dir_match
                && expanded_tok
                    .strip_prefix(dir_clean)
                    .is_some_and(|rest| rest.starts_with('/'));
            match evaluate_write_locked_delete_policy(
                exact_dir_match,
                under_locked_dir,
                is_bulk_delete,
            ) {
                WriteLockedDeleteVerdict::BlockExactDir => return Some(dir_trimmed.to_string()),
                WriteLockedDeleteVerdict::BlockBulkUnderDir => {
                    return Some(format!("{dir_trimmed}（禁止批量/递归/通配符删除）"));
                }
                WriteLockedDeleteVerdict::AllowSingleFile
                | WriteLockedDeleteVerdict::NotMatched => {}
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
        match classify_flag_rule_shape(f) {
            FlagRuleShape::MultiWord => {
                // Multi-word flag/subcommand (e.g. "push --force", "kill-session -a", "-R 777")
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
            }
            FlagRuleShape::LongFlag | FlagRuleShape::BareToken => {
                if trimmed.split_whitespace().any(|t| t == f) {
                    return true;
                }
            }
            FlagRuleShape::ShortCombinedFlag => {
                // Match combined short flags like `-rf` matching `-r`, `-fr`, `-rfv`
                if let Some(short_chars) = f.strip_prefix('-') {
                    for tok in trimmed.split_whitespace() {
                        if let Some(tok_chars) = tok.strip_prefix('-') {
                            if !tok_chars.starts_with('-')
                                && short_chars.chars().all(|c| tok_chars.contains(c))
                            {
                                return true;
                            }
                        }
                    }
                }
            }
        }
    }
    false
}

fn first_blocked_flag_rule_hit(
    segments: &[&str],
    cfg: &ha_types::SafetyGuardConfig,
) -> Option<String> {
    for rule in &cfg.blocked_flag_rules {
        if !rule.enabled || rule.command.trim().is_empty() {
            continue;
        }
        let scope = classify_blocked_flag_scope(&rule.scope);
        for seg in segments {
            if !segment_matches_flag_rule(seg, rule) {
                continue;
            }
            match scope {
                BlockedFlagScope::ProtectedOrWildcard => {
                    if let Some(hit) = segment_targets_protected_or_wildcard(seg, cfg) {
                        return Some(format!("{} [命中目标: {}]", rule.label, hit));
                    }
                }
                BlockedFlagScope::Unconditional => return Some(rule.label.clone()),
            }
        }
    }
    None
}

fn first_destructive_verb_hit(
    segments: &[&str],
    cfg: &ha_types::SafetyGuardConfig,
) -> Option<String> {
    static DESTRUCTIVE_VERB_RE: OnceLock<Regex> = OnceLock::new();
    let verb_re = DESTRUCTIVE_VERB_RE.get_or_init(|| {
        Regex::new(r"(?:^|\s)(?:sudo\s+)?(?:rm|rmdir|shred|mv)\b").unwrap()
    });
    for seg in segments {
        if verb_re.is_match(seg) {
            if let Some(hit) = segment_targets_protected_or_wildcard(seg, cfg) {
                return Some(format!("禁止对受保护目录执行删除/移动操作：{hit}"));
            }
        }
    }
    None
}

fn first_blocked_command_pattern_hit(
    effective: &str,
    cfg: &ha_types::SafetyGuardConfig,
) -> Option<String> {
    for rule in &cfg.blocked_command_patterns {
        if !rule.enabled || rule.pattern.trim().is_empty() {
            continue;
        }
        if let Some(re) = cached_regex(rule.pattern.trim()) {
            if re.is_match(effective) {
                return Some(rule.label.clone());
            }
        }
    }
    None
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
    let allowlist_matched = cfg.allowed_command_patterns.iter().any(|allow_pat| {
        let pat = allow_pat.trim();
        !pat.is_empty() && cached_regex(pat).is_some_and(|re| re.is_match(&effective))
    });
    if allowlist_matched {
        return None;
    }

    static SEG_SPLITTER_RE: OnceLock<Regex> = OnceLock::new();
    let seg_splitter =
        SEG_SPLITTER_RE.get_or_init(|| Regex::new(r"(?:\n|&&|\|\||[;|])").unwrap());
    let segments: Vec<&str> = seg_splitter.split(&effective).collect();

    let flag_rule_hit = first_blocked_flag_rule_hit(&segments, cfg);
    let destructive_verb_hit = flag_rule_hit
        .is_none()
        .then(|| first_destructive_verb_hit(&segments, cfg))
        .flatten();
    let command_pattern_hit = (flag_rule_hit.is_none() && destructive_verb_hit.is_none())
        .then(|| first_blocked_command_pattern_hit(&effective, cfg))
        .flatten();

    match evaluate_shell_guard_verdict(
        cfg.enabled,
        allowlist_matched,
        flag_rule_hit.is_some(),
        destructive_verb_hit.is_some(),
        command_pattern_hit.is_some(),
    ) {
        ShellGuardVerdict::Allow => None,
        ShellGuardVerdict::BlockByFlagRule => flag_rule_hit,
        ShellGuardVerdict::BlockByDestructiveVerb => destructive_verb_hit,
        ShellGuardVerdict::BlockByCommandPattern => command_pattern_hit,
    }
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
    fn exhaustive_flag_row_tables_are_disjoint_and_exact() {
        // FILE_WRITE_GUARD_POLICY_TABLE (2^3 = 8 combinations)
        for enabled in [false, true] {
            for charter in [false, true] {
                for locked in [false, true] {
                    let expected = if !enabled {
                        FileWriteGuardVerdict::Allow
                    } else if charter {
                        FileWriteGuardVerdict::BlockProtectedCharter
                    } else if locked {
                        FileWriteGuardVerdict::BlockWriteLockedDir
                    } else {
                        FileWriteGuardVerdict::Allow
                    };
                    assert_eq!(
                        evaluate_file_write_guard_policy(enabled, charter, locked),
                        expected
                    );
                }
            }
        }

        // WRITE_LOCKED_DELETE_POLICY_TABLE (2^3 = 8 combinations)
        for exact in [false, true] {
            for under in [false, true] {
                for bulk in [false, true] {
                    let expected = if exact {
                        WriteLockedDeleteVerdict::BlockExactDir
                    } else if under && bulk {
                        WriteLockedDeleteVerdict::BlockBulkUnderDir
                    } else if under {
                        WriteLockedDeleteVerdict::AllowSingleFile
                    } else {
                        WriteLockedDeleteVerdict::NotMatched
                    };
                    assert_eq!(
                        evaluate_write_locked_delete_policy(exact, under, bulk),
                        expected
                    );
                }
            }
        }

        // FLAG_RULE_SHAPE_POLICY_TABLE
        assert_eq!(classify_flag_rule_shape("push --force"), FlagRuleShape::MultiWord);
        assert_eq!(classify_flag_rule_shape("-R 777"), FlagRuleShape::MultiWord);
        assert_eq!(classify_flag_rule_shape("--recursive"), FlagRuleShape::LongFlag);
        assert_eq!(classify_flag_rule_shape("-rf"), FlagRuleShape::ShortCombinedFlag);
        assert_eq!(classify_flag_rule_shape("reset"), FlagRuleShape::BareToken);

        // BLOCKED_FLAG_SCOPE_TABLE
        assert_eq!(
            classify_blocked_flag_scope("protected_or_wildcard"),
            BlockedFlagScope::ProtectedOrWildcard
        );
        assert_eq!(classify_blocked_flag_scope("any"), BlockedFlagScope::Unconditional);
        assert_eq!(classify_blocked_flag_scope("unknown"), BlockedFlagScope::Unconditional);

        // SHELL_GUARD_VERDICT_POLICY_TABLE (2^5 = 32 combinations)
        for enabled in [false, true] {
            for allow in [false, true] {
                for flag_hit in [false, true] {
                    for verb_hit in [false, true] {
                        for pat_hit in [false, true] {
                            let expected = if !enabled || allow {
                                ShellGuardVerdict::Allow
                            } else if flag_hit {
                                ShellGuardVerdict::BlockByFlagRule
                            } else if verb_hit {
                                ShellGuardVerdict::BlockByDestructiveVerb
                            } else if pat_hit {
                                ShellGuardVerdict::BlockByCommandPattern
                            } else {
                                ShellGuardVerdict::Allow
                            };
                            assert_eq!(
                                evaluate_shell_guard_verdict(enabled, allow, flag_hit, verb_hit, pat_hit),
                                expected
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn protocol_lookup_tables_match_all_entries_without_conflict() {
        for &(dir, file) in PROTECTED_CHARTER_PATH_TABLE {
            let p = Path::new("/repo").join(dir).join(file);
            assert!(is_protected_charter_file_path(&p));
        }
        assert_eq!(DANGEROUS_DESTRUCTIVE_TARGETS_TABLE.len(), 13);
        let cfg = ha_types::SafetyGuardConfig::default();
        for &(target, _) in DANGEROUS_DESTRUCTIVE_TARGETS_TABLE {
            let seg = format!("rm -rf {target}");
            assert_eq!(
                segment_targets_protected_or_wildcard(&seg, &cfg).as_deref(),
                Some(target),
                "expected exact match for dangerous target {target}"
            );
        }
    }
}


