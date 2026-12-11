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

fn user_home_dir() -> Option<PathBuf> {
    if let Ok(home) = std::env::var("HOME") {
        let t = home.trim();
        if !t.is_empty() && t != "/" {
            return Some(PathBuf::from(t));
        }
    }
    if let Ok(up) = std::env::var("USERPROFILE") {
        let t = up.trim();
        if !t.is_empty() {
            return Some(PathBuf::from(t));
        }
    }
    if let (Ok(drive), Ok(path)) = (std::env::var("HOMEDRIVE"), std::env::var("HOMEPATH")) {
        let combined = format!("{}{}", drive.trim(), path.trim());
        if !combined.is_empty() {
            return Some(PathBuf::from(combined));
        }
    }
    None
}

fn path_starts_with_root(target_canon: &Path, root_canon: &Path) -> bool {
    #[cfg(windows)]
    {
        let t = target_canon.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
        let r = root_canon.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
        let r_trim = r.trim_end_matches('\\');
        return t == r_trim || t.starts_with(&format!("{r_trim}\\"));
    }
    #[cfg(not(windows))]
    {
        target_canon.starts_with(root_canon)
    }
}

fn is_sensitive_credential_path(target_canon: &Path) -> bool {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = user_home_dir() {
        roots.push(home);
    }
    #[cfg(unix)]
    roots.push(PathBuf::from("/root"));
    for root in roots {
        for sensitive in [".ssh", ".aws", ".gnupg"] {
            let sp_canon = canonicalize_or_normalize(&root.join(sensitive));
            if path_starts_with_root(target_canon, &sp_canon) {
                return true;
            }
        }
    }
    false
}

/// Cross-platform single source of truth for writable roots (macOS, Linux/OpenWrt, Windows):
/// - `ReadOnly`: empty (no writes allowed)
/// - `WorkspaceWrite` / `Turbo`: `[workspace_root, extra_allowed_paths..., user_home ($HOME / %USERPROFILE%), /tmp (Unix), $TMPDIR / %TEMP%]`
///   (canonical & deduplicated; sensitive credential paths `.ssh`, `.aws`, `.gnupg` are always blocked).
pub fn writable_roots(workspace_root: &Path, sandbox: &SandboxConfig) -> Vec<PathBuf> {
    if sandbox.mode == SandboxMode::ReadOnly {
        return Vec::new();
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !roots.iter().any(|existing| existing == &p) {
            roots.push(p);
        }
    };
    push_unique(canonicalize_or_normalize(workspace_root));
    for extra in &sandbox.extra_allowed_paths {
        let trimmed = extra.trim();
        if !trimmed.is_empty() {
            push_unique(canonicalize_or_normalize(Path::new(&expand_home_token(trimmed))));
        }
    }
    if let Some(home) = user_home_dir() {
        push_unique(canonicalize_or_normalize(&home));
    }
    #[cfg(unix)]
    {
        push_unique(canonicalize_or_normalize(Path::new("/tmp")));
    }
    push_unique(canonicalize_or_normalize(&std::env::temp_dir()));
    roots
}

/// Builds a macOS Seatbelt (`sandbox-exec -p`) profile that enforces kernel-level write isolation
/// for `restricted_write_dirs` and `readonly_protected_dirs` across the shell and all child processes
/// (including python3, node, git, curl, cd, etc.).
pub(super) fn build_macos_write_scope_seatbelt_profile(
    workspace_root: &Path,
    sandbox: &SandboxConfig,
) -> String {
    let escape_sb = |p: &Path| -> String {
        p.to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    };
    let resolve_dir = |raw: &str| -> PathBuf {
        let expanded = expand_home_token(raw.trim());
        let p = Path::new(&expanded);
        let joined = if p.is_absolute() {
            p.to_path_buf()
        } else {
            workspace_root.join(p)
        };
        canonicalize_or_normalize(&joined)
    };
    let mut rules = String::from("(version 1)\n(allow default)\n");
    if !sandbox.restricted_write_dirs.is_empty() {
        rules.push_str("(deny file-write*)\n");
        rules.push_str("(allow file-write* (literal \"/dev/null\"))\n");
        for dir in &sandbox.restricted_write_dirs {
            if dir.trim().is_empty() {
                continue;
            }
            let canon = resolve_dir(dir);
            rules.push_str(&format!(
                "(allow file-write* (subpath \"{}\"))\n",
                escape_sb(&canon)
            ));
        }
    }
    // Emit protected read-only rules LAST so Seatbelt last-match-wins guarantees denial.
    for prot in &sandbox.readonly_protected_dirs {
        if prot.trim().is_empty() {
            continue;
        }
        let canon = resolve_dir(prot);
        rules.push_str(&format!(
            "(deny file-write* (subpath \"{}\"))\n",
            escape_sb(&canon)
        ));
    }
    rules
}

/// Returns `true` when `cleaned` is a prefixed wildcard target strictly inside a system temp root
/// (`/tmp`, `/private/tmp`, or `std::env::temp_dir()`).
///
/// Safety invariants:
/// - Parent directory must contain NO wildcards and must resolve inside a system temp root.
/// - Bare root/directory wipes (`/tmp/*`, `/tmp/**`, `/tmp/*.log`, `/tmp/sub/*`) are ALWAYS refused:
///   the basename before the first wildcard (`*`, `?`, `[`) MUST have at least 2 concrete
///   alphanumeric/`_`/`-` characters (e.g. `/tmp/bug0002-*.log` has prefix `bug0002-`).
/// - Traversal (`..`, `~`), `.git`, and sensitive credential paths are always refused.
fn is_safe_temp_prefixed_wildcard_target(cleaned: &str, workspace_root: &Path) -> bool {
    let expanded = expand_home_token(cleaned);
    let eb = expanded.as_bytes();
    let is_windows_drive_abs =
        eb.len() >= 2 && eb[0].is_ascii_alphabetic() && eb[1] == b':';
    let p = Path::new(&expanded);
    if !(p.is_absolute() || is_windows_drive_abs) {
        return false;
    }
    let Some(parent) = p.parent() else {
        return false;
    };
    let Some(file_name) = p.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let parent_str = parent.to_string_lossy();
    if parent_str.contains('*') || parent_str.contains('?') || parent_str.contains('[') {
        return false;
    }
    let prefix = file_name
        .split(|c| matches!(c, '*' | '?' | '['))
        .next()
        .unwrap_or("");
    let concrete_prefix_chars = prefix
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .count();
    if concrete_prefix_chars < 2 || prefix.starts_with('.') {
        return false;
    }
    let parent_canon = canonicalize_or_normalize(parent);
    if is_sensitive_credential_path(&parent_canon) {
        return false;
    }
    let ws_git = canonicalize_or_normalize(workspace_root).join(".git");
    if path_starts_with_root(&parent_canon, &ws_git) {
        return false;
    }
    let mut temp_roots: Vec<PathBuf> = Vec::new();
    #[cfg(unix)]
    temp_roots.push(canonicalize_or_normalize(Path::new("/tmp")));
    temp_roots.push(canonicalize_or_normalize(&std::env::temp_dir()));
    temp_roots
        .iter()
        .any(|root| path_starts_with_root(&parent_canon, root))
}

/// Returns `true` when `raw` is a concrete, non-wildcard, strict descendant of a preset
/// auto-cleanup root (`/tmp`, `$TMPDIR`/`%TEMP%`, current `workspace_root` excluding `.git`,
/// or an explicit `extra_allowed_paths` entry), OR a prefixed wildcard target strictly inside
/// a system temp root (e.g. `/tmp/bug0002-*.log`). Never allows deleting a root itself, bare
/// `/tmp/*` wipes, or `$HOME` outside workspace/pre-approved paths.
fn is_safe_preset_cleanup_target(
    raw: &str,
    workspace_root: &Path,
    sandbox: &SandboxConfig,
) -> bool {
    let cleaned = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`'));
    if cleaned.is_empty()
        || cleaned == "."
        || cleaned == ".."
        || cleaned.starts_with("../")
        || cleaned.contains("/../")
        || cleaned.ends_with("/..")
        || cleaned.contains("\\..\\")
    {
        return false;
    }
    if cleaned.contains('*') || cleaned.contains('?') || cleaned.contains('[') {
        return is_safe_temp_prefixed_wildcard_target(cleaned, workspace_root);
    }
    let expanded = expand_home_token(cleaned);
    let eb = expanded.as_bytes();
    let is_windows_drive_abs =
        eb.len() >= 2 && eb[0].is_ascii_alphabetic() && eb[1] == b':';
    let p = Path::new(&expanded);
    let joined = if p.is_absolute() || is_windows_drive_abs {
        p.to_path_buf()
    } else {
        workspace_root.join(p)
    };
    let target_canon = canonicalize_or_normalize(&joined);
    if is_sensitive_credential_path(&target_canon) {
        return false;
    }
    // Never auto-allow deleting `.git` metadata inside any workspace
    let ws_canon = canonicalize_or_normalize(workspace_root);
    let ws_git = ws_canon.join(".git");
    if path_starts_with_root(&target_canon, &ws_git) {
        return false;
    }

    let mut preset_roots: Vec<PathBuf> = Vec::new();
    preset_roots.push(ws_canon);
    for extra in &sandbox.extra_allowed_paths {
        let trimmed = extra.trim();
        if !trimmed.is_empty() {
            preset_roots.push(canonicalize_or_normalize(Path::new(&expand_home_token(trimmed))));
        }
    }
    #[cfg(unix)]
    preset_roots.push(canonicalize_or_normalize(Path::new("/tmp")));
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            preset_roots.push(canonicalize_or_normalize(&Path::new(trimmed).join("playground")));
        }
    }
    preset_roots.push(canonicalize_or_normalize(&std::env::temp_dir()));

    preset_roots.iter().any(|root| {
        if !path_starts_with_root(&target_canon, root) {
            return false;
        }
        // Must be a strict descendant (never the preset root itself)
        target_canon != *root
    })
}

/// Detects bulk, recursive, wildcard, or multi-target delete shell commands that MUST obtain
/// prior permission before execution.
/// Concrete non-wildcard subpaths inside preset temp/workspace/pre-approved directories
/// (e.g. `rm -rf /tmp/rc-review-t10-with-changes`) are auto-allowed without approval.
pub fn detect_bulk_delete_shell_command_for_sandbox(
    cmd: &str,
    workspace_root: Option<&Path>,
    sandbox: Option<&SandboxConfig>,
) -> Option<String> {
    let all_targets_safe_preset = |path_args: &[&str]| -> bool {
        let (Some(ws), Some(sb)) = (workspace_root, sandbox) else {
            return false;
        };
        !path_args.is_empty()
            && path_args
                .iter()
                .all(|p| is_safe_preset_cleanup_target(p, ws, sb))
    };
    let effective = super::safety_guard::strip_heredoc_bodies(cmd);
    for raw_seg in effective.split(|c: char| matches!(c, ';' | '|' | '&' | '\n')) {
        let seg = raw_seg.trim();
        if seg.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = seg.split_whitespace().collect();
        if tokens.is_empty() {
            continue;
        }
        let mut idx = 0usize;
        while idx < tokens.len() && matches!(tokens[idx], "sudo" | "env" | "command") {
            idx += 1;
        }
        if idx >= tokens.len() {
            continue;
        }
        let bin_raw = Path::new(tokens[idx])
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(tokens[idx]);
        let bin_lower = bin_raw.to_ascii_lowercase();
        let bin = bin_lower.as_str();
        let args = &tokens[idx + 1..];

        if matches!(bin, "rm" | "unlink" | "remove-item" | "ri" | "del" | "erase") {
            let is_win_cmd = matches!(bin, "del" | "erase");
            let has_recursive = args.iter().any(|tok| {
                let tl = tok.to_ascii_lowercase();
                tl == "--recursive"
                    || tl == "-recurse"
                    || (is_win_cmd && tl == "/s")
                    || tok
                        .strip_prefix('-')
                        .map(|s| !s.starts_with('-') && (s.contains('r') || s.contains('R')))
                        .unwrap_or(false)
            });
            let path_args: Vec<&str> = args
                .iter()
                .copied()
                .filter(|tok| {
                    !tok.starts_with('-')
                        && !(is_win_cmd && tok.starts_with('/') && tok.len() == 2)
                })
                .collect();
            let has_wildcard = path_args
                .iter()
                .any(|p| p.contains('*') || p.contains('?') || p.contains('['));
            if has_wildcard || has_recursive || path_args.len() >= 2 {
                if !all_targets_safe_preset(&path_args) {
                    return Some(seg.to_string());
                }
            }
        } else if matches!(bin, "rmdir" | "rd") {
            let has_recursive = args.iter().any(|tok| tok.eq_ignore_ascii_case("/s"));
            let path_args: Vec<&str> = args
                .iter()
                .copied()
                .filter(|tok| !tok.starts_with('-') && !tok.eq_ignore_ascii_case("/s") && !tok.eq_ignore_ascii_case("/q"))
                .collect();
            let has_wildcard = path_args
                .iter()
                .any(|p| p.contains('*') || p.contains('?') || p.contains('['));
            if has_wildcard || has_recursive || path_args.len() >= 2 {
                if !all_targets_safe_preset(&path_args) {
                    return Some(seg.to_string());
                }
            }
        } else if bin == "find" {
            let has_delete = args.iter().any(|tok| *tok == "-delete");
            let has_exec_rm = args.windows(2).any(|w| {
                matches!(w[0], "-exec" | "-execdir")
                    && Path::new(w[1])
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(w[1])
                        == "rm"
            });
            if has_delete || has_exec_rm {
                return Some(seg.to_string());
            }
        } else if bin == "xargs" {
            if args.iter().any(|tok| {
                Path::new(tok)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(tok)
                    == "rm"
            }) {
                return Some(seg.to_string());
            }
        } else if bin == "git" {
            if args.first().copied() == Some("clean")
                && args.iter().skip(1).any(|tok| {
                    *tok == "--force"
                        || tok
                            .strip_prefix('-')
                            .map(|s| !s.starts_with('-') && s.contains('f'))
                            .unwrap_or(false)
                })
            {
                return Some(seg.to_string());
            }
        }
    }
    None
}

/// Backward-compatible strict detector (without preset sandbox exemptions).
pub fn detect_bulk_delete_shell_command(cmd: &str) -> Option<String> {
    detect_bulk_delete_shell_command_for_sandbox(cmd, None, None)
}

fn expand_home_token(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(home_pb) = user_home_dir() {
        let home = home_pb.to_string_lossy().to_string();
        if !home.is_empty() {
            if trimmed == "~" || trimmed == "$HOME" || trimmed.eq_ignore_ascii_case("%USERPROFILE%") {
                return home;
            }
            if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
                return format!("{home}/{rest}");
            }
            if let Some(rest) = trimmed.strip_prefix("$HOME/") {
                return format!("{home}/{rest}");
            }
            if trimmed
                .get(..14)
                .is_some_and(|p| p.eq_ignore_ascii_case("%USERPROFILE%\\"))
            {
                return format!("{home}\\{}", &trimmed[14..]);
            }
            if trimmed
                .get(..14)
                .is_some_and(|p| p.eq_ignore_ascii_case("%USERPROFILE%/"))
            {
                return format!("{home}/{}", &trimmed[14..]);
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
    let target_canon = canonicalize_or_normalize(&joined);
    if is_sensitive_credential_path(&target_canon) {
        return Err(format!(
            "sandbox: path outside workspace (approval required): {}",
            joined.display()
        ));
    }
    // DSH policy: all non-sensitive read-only paths across the filesystem are readable by default.
    if !is_write {
        return Ok(joined);
    }
    // Stage 4 hard write-scope isolation: protected governance/CI/fixture dirs are ALWAYS read-only.
    for protected in &sandbox.readonly_protected_dirs {
        let trimmed = protected.trim();
        if trimmed.is_empty() {
            continue;
        }
        let expanded_prot = expand_home_token(trimmed);
        let prot_path = Path::new(&expanded_prot);
        let prot_joined = if prot_path.is_absolute() {
            prot_path.to_path_buf()
        } else {
            workspace_root.join(prot_path)
        };
        let prot_canon = canonicalize_or_normalize(&prot_joined);
        if path_starts_with_root(&target_canon, &prot_canon) {
            return Err(format!(
                "sandbox: write denied to protected read-only path: {} (protected root: {})",
                joined.display(),
                prot_canon.display()
            ));
        }
    }
    // Stage 4 hard write-scope isolation: when `restricted_write_dirs` is set, ONLY those dirs are writable.
    if !sandbox.restricted_write_dirs.is_empty() {
        let mut allowed_dirs: Vec<PathBuf> = Vec::new();
        for dir in &sandbox.restricted_write_dirs {
            let trimmed = dir.trim();
            if trimmed.is_empty() {
                continue;
            }
            let expanded_dir = expand_home_token(trimmed);
            let dir_path = Path::new(&expanded_dir);
            let dir_joined = if dir_path.is_absolute() {
                dir_path.to_path_buf()
            } else {
                workspace_root.join(dir_path)
            };
            allowed_dirs.push(canonicalize_or_normalize(&dir_joined));
        }
        if allowed_dirs
            .iter()
            .any(|root| path_starts_with_root(&target_canon, root))
        {
            return Ok(joined);
        }
        let display_dirs = allowed_dirs
            .iter()
            .map(|r| r.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "sandbox: write denied outside restricted write scope: {} (allowed write dirs: [{}])",
            joined.display(),
            display_dirs
        ));
    }
    if sandbox.mode == SandboxMode::ReadOnly {
        return Err(format!(
            "sandbox: path outside workspace (approval required): {}\nWritable roots: [(none — read-only mode)]. Read-only mode denies all writes.",
            joined.display()
        ));
    }
    // Table-driven check: modes where `non_critical_paths_writable` is true (Turbo / Unrestricted)
    // OR roles explicitly exempt from outside-workspace path prompts (Explicit / CEO / Memory)
    // allow non-sensitive, non-protected writes directly without outside-workspace approval nags,
    // while keeping `safety_guard`, critical bulk-delete guards, and `~/.ssh` protection enforced.
    if crate::fsm::lookup_sandbox_mode_policy(sandbox.mode).non_critical_paths_writable
        || sandbox.workspace_path_prompt_exempt
    {
        return Ok(joined);
    }
    let roots = writable_roots(workspace_root, sandbox);
    if roots.iter().any(|root| path_starts_with_root(&target_canon, root)) {
        return Ok(joined);
    }
    let roots_display = if roots.is_empty() {
        "(none — read-only mode)".to_string()
    } else {
        roots
            .iter()
            .map(|r| r.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    Err(format!(
        "sandbox: path outside workspace (approval required): {}\nWritable roots: [{}]. Only the project workspace, pre-approved project folders, $HOME (excluding ~/.ssh, ~/.aws, ~/.gnupg), /tmp, and $TMPDIR are writable by default.",
        joined.display(),
        roots_display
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

fn shell_command_may_write(cmd: &str) -> bool {
    let effective = super::safety_guard::strip_heredoc_bodies(cmd);
    // Ignore stderr/stdout fd redirects to /dev/null (e.g. `2>/dev/null`) when checking for writes.
    let without_devnull = effective
        .replace("2>/dev/null", "")
        .replace(">/dev/null", "")
        .replace("2>&1", "");
    if without_devnull.contains('>') {
        return true;
    }
    const WRITE_BINS: &[&str] = &[
        "rm", "mv", "cp", "chmod", "chown", "chgrp", "touch", "mkdir", "rmdir",
        "tee", "dd", "truncate", "ln", "install", "unzip", "patch", "uci",
    ];
    for seg in effective.split(|c: char| matches!(c, ';' | '|' | '&' | '\n')) {
        let mut words = seg.split_whitespace().map(|w| w.trim_matches(|c| matches!(c, '"' | '\'')));
        let Some(first) = words.next() else { continue };
        let cmd_word = if first == "sudo" || first == "env" {
            words.next().unwrap_or("")
        } else {
            first
        };
        let bin = Path::new(cmd_word).file_name().and_then(|s| s.to_str()).unwrap_or(cmd_word);
        if WRITE_BINS.contains(&bin) {
            return true;
        }
        if matches!(bin, "sed" | "perl") && seg.contains(" -i") {
            return true;
        }
    }
    false
}

/// A sandbox refusal: the single message shown to the model plus, when the refusal is about a
/// capability rather than a path, the capability the guard refused.
///
/// The guard is the only producer, so no downstream layer re-parses prose to decide routing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellGuardRejection {
    pub message: String,
    pub capability: Option<ha_types::BlockedCapability>,
}

impl ShellGuardRejection {
    /// A plain refusal with no capability dimension (kept for callers that only have text).
    pub fn plain(message: String) -> Self {
        Self {
            message,
            capability: None,
        }
    }

    fn path(message: String) -> Self {
        Self::plain(message)
    }

    fn bulk_delete(segment: &str) -> Self {
        Self {
            message: bulk_delete_refusal(segment),
            capability: Some(ha_types::BlockedCapability::BulkDelete),
        }
    }
}

/// Refusal text for a bulk/recursive/wildcard/multi-target delete.
///
/// The wording states the true rule — this is a human-only capability, so agent-layer
/// `approval.approve` cannot unlock it — and names the one path that can (`approval.escalate`).
/// The guard strength is unchanged: still `Err`, still the only exemption being `Unrestricted`.
fn bulk_delete_refusal(segment: &str) -> String {
    format!(
        "sandbox: bulk delete requires prior permission approval: {segment}\n\
         批量/递归/通配/多目标删除默认一律拦截，且这是人类专属能力：\n\
         - 任何 agent 层（Implicit / 显式 Manager / CEO）调用 `approval.approve` 都不会授予删除能力，重试仍会被本守卫拦截；\n\
         - 需要删除时请调用 `approval.escalate` 上报人类，由人类在界面确认处理；\n\
         - 无法获得授权时，保留目标目录并在收口说明中登记为待人类清理，不要反复重试。"
    )
}

/// Returns `true` when a detected bulk-delete command operates strictly inside `workspace_root`
/// (never `.git`, never `..`, never `$HOME`/external/root/drive paths). Workspace-internal bulk
/// deletes are adjudicated by the Project Explicit Agent (`capability: None`); only external or
/// dangerous directory bulk deletes require human-only `BlockedCapability::BulkDelete` approval.
fn is_workspace_internal_bulk_delete(seg: &str, workspace_root: &Path) -> bool {
    let tokens: Vec<&str> = seg.split_whitespace().collect();
    if tokens.is_empty() {
        return false;
    }
    let mut idx = 0usize;
    while idx < tokens.len() && matches!(tokens[idx], "sudo" | "env" | "command") {
        idx += 1;
    }
    if idx >= tokens.len() {
        return false;
    }
    let bin = Path::new(tokens[idx])
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(tokens[idx])
        .to_ascii_lowercase();
    let args = &tokens[idx + 1..];
    if bin == "git" && args.first().copied() == Some("clean") {
        return true;
    }
    let ws_canon = canonicalize_or_normalize(workspace_root);
    let ws_git = ws_canon.join(".git");
    let path_tokens: Vec<&str> = if bin == "find" {
        args.iter()
            .copied()
            .take_while(|t| !t.starts_with('-'))
            .collect()
    } else {
        args.iter()
            .copied()
            .filter(|t| !t.starts_with('-') && !(matches!(bin.as_str(), "del" | "erase" | "rd") && t.starts_with('/') && t.len() == 2))
            .collect()
    };
    if path_tokens.is_empty() {
        return false;
    }
    path_tokens.iter().all(|raw| {
        let cleaned = raw.trim_matches(|c| matches!(c, '"' | '\'' | '`'));
        if cleaned.is_empty()
            || cleaned == ".."
            || cleaned.starts_with("../")
            || cleaned.contains("/../")
            || cleaned.ends_with("/..")
            || cleaned.contains("\\..\\")
            || cleaned.starts_with('~')
            || cleaned == ".git"
            || cleaned.starts_with(".git/")
            || cleaned.contains("/.git")
        {
            return false;
        }
        // Strip trailing glob segment to validate the parent directory boundary
        let base_str = cleaned
            .split(|c| matches!(c, '*' | '?' | '['))
            .next()
            .unwrap_or("");
        let eb = base_str.as_bytes();
        let is_win_drive = eb.len() >= 2 && eb[0].is_ascii_alphabetic() && eb[1] == b':';
        if is_win_drive {
            return false;
        }
        let p = Path::new(if base_str.is_empty() { "." } else { base_str });
        let joined = if p.is_absolute() {
            p.to_path_buf()
        } else {
            ws_canon.join(p)
        };
        let canon = canonicalize_or_normalize(&joined);
        if is_sensitive_credential_path(&canon) || path_starts_with_root(&canon, &ws_git) {
            return false;
        }
        path_starts_with_root(&canon, &ws_canon)
    })
}

fn is_critical_filesystem_path(raw: &str, workspace_root: &Path, sandbox: &SandboxConfig) -> bool {
    let trimmed = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`'));
    if trimmed.is_empty() {
        return false;
    }
    let clean = trimmed.trim_end_matches('*');
    if clean.is_empty() || clean == "/" || clean == ".." || clean.starts_with("../") || clean.contains("/../") {
        return true;
    }
    if clean == "~" || clean == "$HOME" || clean.eq_ignore_ascii_case("%USERPROFILE%") {
        return true;
    }
    let expanded = expand_home_token(clean);
    let p = Path::new(&expanded);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        workspace_root.join(p)
    };
    let canon = canonicalize_or_normalize(&joined);
    if is_sensitive_credential_path(&canon) {
        return true;
    }
    for protected in &sandbox.readonly_protected_dirs {
        let pt = protected.trim();
        if pt.is_empty() {
            continue;
        }
        let exp = expand_home_token(pt);
        let pp = Path::new(&exp);
        let pj = if pp.is_absolute() {
            pp.to_path_buf()
        } else {
            workspace_root.join(pp)
        };
        if path_starts_with_root(&canon, &canonicalize_or_normalize(&pj)) {
            return true;
        }
    }
    if let Some(home_pb) = user_home_dir() {
        let home_canon = canonicalize_or_normalize(&home_pb);
        if canon == home_canon || path_starts_with_root(&canon, &home_canon.join("Library")) {
            return true;
        }
    }
    let s = canon.to_string_lossy();
    matches!(
        s.as_ref(),
        "/" | "/System"
            | "/usr"
            | "/bin"
            | "/sbin"
            | "/etc"
            | "/var"
            | "/Library"
            | "/Applications"
            | "/opt"
            | "/dev"
            | "/proc"
            | "/sys"
            | "/boot"
            | "/root"
            | "/Volumes"
    ) || s.starts_with("/System/")
        || s.starts_with("/usr/")
        || s.starts_with("/bin/")
        || s.starts_with("/sbin/")
        || s.starts_with("/etc/")
        || s.starts_with("/Library/")
        || s.starts_with("/Applications/")
        || s.starts_with("/dev/")
        || s.starts_with("/proc/")
        || s.starts_with("/sys/")
        || s.starts_with("/boot/")
}

fn bulk_delete_targets_critical_path(
    bulk_seg: &str,
    workspace_root: &Path,
    sandbox: &SandboxConfig,
) -> bool {
    let tokens: Vec<&str> = bulk_seg.split_whitespace().collect();
    if tokens.is_empty() {
        return true;
    }
    let mut has_target = false;
    for tok in tokens.into_iter().skip(1) {
        let t = tok.trim_matches(|c| matches!(c, '"' | '\'' | '`'));
        if t.is_empty() || t.starts_with('-') {
            continue;
        }
        has_target = true;
        if is_critical_filesystem_path(t, workspace_root, sandbox) {
            return true;
        }
    }
    !has_target
}

/// Checks whether a shell command references paths outside `workspace_root` / allowed paths
/// without prior approval. Driven strictly by `SANDBOX_MODE_POLICY_TABLE`:
/// - `Turbo`: non-critical paths are readable & writable; bulk delete is blocked ONLY on critical paths
///   (single-file delete on critical paths is allowed).
/// - `ReAuto` / `WorkspaceWrite`: non-critical outside-workspace & bulk deletes route to Explicit Agent approval.
pub(super) fn check_shell_command_workspace_paths(
    cmd: &str,
    workspace_root: &Path,
    sandbox: &SandboxConfig,
) -> Result<(), ShellGuardRejection> {
    let mode_policy = crate::fsm::lookup_sandbox_mode_policy(sandbox.mode);
    if !mode_policy.dangerous_command_blocked {
        return Ok(());
    }
    if let Some(bulk_seg) =
        detect_bulk_delete_shell_command_for_sandbox(cmd, Some(workspace_root), Some(sandbox))
    {
        if mode_policy.non_critical_bulk_delete_allowed {
            if !mode_policy.critical_path_bulk_delete_allowed
                && bulk_delete_targets_critical_path(&bulk_seg, workspace_root, sandbox)
            {
                return Err(ShellGuardRejection::bulk_delete(&bulk_seg));
            }
        } else {
            if is_workspace_internal_bulk_delete(&bulk_seg, workspace_root) {
                return Err(ShellGuardRejection::plain(format!(
                    "sandbox: workspace bulk delete requires Explicit Agent approval: {bulk_seg}\n\
                     工作区内批量/通配删除需由项目显式 Agent 审批（非人类审批）。"
                )));
            }
            return Err(ShellGuardRejection::bulk_delete(&bulk_seg));
        }
    }
    let is_write_cmd = shell_command_may_write(cmd);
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
        let enforce_strict_write_scope = is_write_cmd
            && (!sandbox.restricted_write_dirs.is_empty()
                || !sandbox.readonly_protected_dirs.is_empty());
        let looks_like_rel_path = enforce_strict_write_scope
            && !clean.starts_with('-')
            && (clean.contains('/') || clean.contains('.'));
        if !(is_home_expr || is_abs || has_parent_escape || looks_like_rel_path) {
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
        check_workspace_boundary(workspace_root, clean, sandbox, is_write_cmd)
            .map_err(ShellGuardRejection::path)?;
    }
    Ok(())
}

/// Extracts the blocked external path from a `sandbox: path outside workspace ...` error string.
/// Extracts ONLY a clean, valid absolute filesystem path token after a sandbox outside-workspace
/// marker, stripping trailing prose, quotes, parentheses, and CJK/ASCII punctuation so `grantedPaths`
/// can never be polluted by surrounding approval explanation text (BUG-0100).
pub fn extract_outside_workspace_path(reason: &str) -> Option<String> {
    for marker in [
        "sandbox: path outside workspace (approval required): ",
        "sandbox: path outside workspace: ",
    ] {
        if let Some(idx) = reason.find(marker) {
            let rest = reason[idx + marker.len()..].trim_start();
            let trimmed_lead = rest.trim_start_matches(|c: char| matches!(c, '`' | '\'' | '"' | '“' | '‘' | '「' | '(' | '['));
            let token: String = trimmed_lead
                .chars()
                .take_while(|c| {
                    !c.is_whitespace()
                        && !matches!(
                            c,
                            '`' | '\'' | '"' | '”' | '’' | '」' | ',' | ';' | '，' | '。' | '；' | '、' | '(' | ')' | '（' | '）' | '[' | ']' | '<' | '>'
                        )
                })
                .collect();
            let clean = token.trim_end_matches(|c: char| matches!(c, '.' | ':' | '：' | '!'));
            let looks_abs = clean.starts_with('/')
                || (clean.len() >= 3
                    && clean.as_bytes()[0].is_ascii_alphabetic()
                    && clean.as_bytes()[1] == b':'
                    && matches!(clean.as_bytes()[2], b'\\' | b'/'));
            if looks_abs && clean.len() > 1 && !clean.contains('\n') && !clean.contains('\r') {
                return Some(clean.to_string());
            }
        }
    }
    None
}

/// Discovers all registered linked Git worktree roots belonging to `ws_root` by reading
/// `<git_common_dir>/worktrees/*/gitdir` directly (zero subprocess, ~0.1ms).
/// Ensures workers operating on a project's legitimate isolated worktrees (e.g. sibling or
/// playground worktrees) are natively admitted into the project's writable sandbox roots.
pub fn discover_linked_git_worktree_roots(ws_root: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let dot_git = ws_root.join(".git");
    let git_common_dir = if dot_git.is_dir() {
        dot_git
    } else if dot_git.is_file() {
        let Ok(raw) = fs::read_to_string(&dot_git) else {
            return out;
        };
        let Some(gd_str) = raw.lines().find_map(|l| l.trim().strip_prefix("gitdir:")) else {
            return out;
        };
        let gd_path = Path::new(gd_str.trim());
        let resolved_gd = if gd_path.is_absolute() {
            gd_path.to_path_buf()
        } else {
            ws_root.join(gd_path)
        };
        // If `resolved_gd` is `<main>/.git/worktrees/<name>`, resolve its commondir
        let common = resolved_gd
            .parent()
            .and_then(|p| p.parent())
            .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some(".git"))
            .map(Path::to_path_buf)
            .unwrap_or(resolved_gd);
        if let Some(main_root) = common.parent().filter(|p| p.is_dir()) {
            let main_str = fs::canonicalize(main_root)
                .unwrap_or_else(|_| main_root.to_path_buf())
                .to_string_lossy()
                .to_string();
            out.push(main_str);
        }
        common
    } else {
        return out;
    };

    let worktrees_dir = git_common_dir.join("worktrees");
    let Ok(entries) = fs::read_dir(&worktrees_dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let gitdir_file = entry.path().join("gitdir");
        let Ok(raw) = fs::read_to_string(&gitdir_file) else {
            continue;
        };
        let line = raw.lines().next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let wt_git = Path::new(line);
        let wt_root = if wt_git.file_name().and_then(|n| n.to_str()) == Some(".git") {
            wt_git.parent()
        } else {
            Some(wt_git)
        };
        let Some(root_dir) = wt_root.filter(|p| p.is_dir()) else {
            continue;
        };
        let canon = fs::canonicalize(root_dir)
            .unwrap_or_else(|_| root_dir.to_path_buf())
            .to_string_lossy()
            .to_string();
        if !out.iter().any(|x| x == &canon) {
            out.push(canon);
        }
    }
    out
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
    fn dsh_policy_allows_full_nonsensitive_reads_and_restricts_writes_to_workspace_tmp_and_approved_roots() {
        let ro_sb = SandboxConfig {
            mode: SandboxMode::ReadOnly,
            ..SandboxConfig::default()
        };
        let ws = Path::new("/tmp/fake-workspace");
        assert!(writable_roots(ws, &ro_sb).is_empty());
        if let Ok(home) = std::env::var("HOME") {
            let skill_path = format!("{home}/.agents/skills/nn-code/SKILL.md");
            let report_path = format!("{home}/.humanagent/reports/audit.md");
            let ssh_path = format!("{home}/.ssh/id_rsa");
            assert!(check_workspace_boundary(ws, &skill_path, &ro_sb, false).is_ok());
            assert!(check_workspace_boundary(ws, &report_path, &ro_sb, true).is_err());
            assert!(check_workspace_boundary(ws, &ssh_path, &ro_sb, false).is_err());
            assert!(check_workspace_boundary(ws, &ssh_path, &ro_sb, true).is_err());
        }
        assert!(check_workspace_boundary(ws, "/etc/hosts", &ro_sb, false).is_ok());
        assert!(check_workspace_boundary(ws, "/etc/hosts", &ro_sb, true).is_err());
    }

    #[test]
    fn shell_workspace_guard_follows_dsh_writable_roots_and_reports_allowed_roots() {
        let ws = Path::new("/Volumes/extension/code/humanagent");
        let sb = SandboxConfig {
            mode: SandboxMode::ReAuto,
            ..SandboxConfig::default()
        }; // Re-Auto strict workspace/bulk-delete mode

        // Non-sensitive external reads are allowed immediately
        assert!(check_shell_command_workspace_paths(
            "cat /etc/router_patrol.sh && ls -la /Users/fanzhang/Documents/github/ 2>/dev/null",
            ws,
            &sb,
        )
        .is_ok());
        assert!(check_workspace_boundary(ws, "/etc/router_patrol.sh", &sb, false).is_ok());

        // Writes to workspace, $HOME (non-sensitive), /tmp, and $TMPDIR are allowed by default
        assert!(check_shell_command_workspace_paths(
            "echo hi > ~/.my-app-config/settings.json && curl -s https://example.com/a/b >/tmp/out.txt",
            ws,
            &sb,
        )
        .is_ok());
        let tmp_file = std::env::temp_dir().join("ha-dsh-sandbox-check.txt");
        assert!(check_workspace_boundary(ws, &tmp_file.display().to_string(), &sb, true).is_ok());

        // Concrete non-wildcard cleanup inside /tmp, $TMPDIR, or workspace (excluding .git) is auto-allowed
        assert!(check_shell_command_workspace_paths("rm /tmp/single-temp.txt", ws, &sb).is_ok());
        assert!(check_shell_command_workspace_paths(
            "rm -rf /tmp/rc-review-t10-with-changes",
            ws,
            &sb,
        )
        .is_ok());
        assert!(check_shell_command_workspace_paths("rm -rf ./target/review-tmp", ws, &sb).is_ok());
        assert!(check_shell_command_workspace_paths("rm /tmp/a.txt /tmp/b.txt", ws, &sb).is_ok());

        // Concrete non-wildcard multi-file cleanup inside ~/playground is auto-allowed
        assert!(
            check_shell_command_workspace_paths(
                "rm -f ~/playground/novelmobile/daemon-state/daemon.lock ~/playground/novelmobile/daemon-state/daemon.pid",
                ws,
                &sb
            )
            .is_ok(),
            "concrete non-wildcard cleanup inside ~/playground should be auto-allowed"
        );

        // Workspace-internal wildcard/bulk deletes route to Project Explicit Agent (NOT human-only BulkDelete)
        for ws_bulk_cmd in [
            "rm *.log",
            "find . -name '*.tmp' -delete",
            "git clean -fd",
        ] {
            let berr = check_shell_command_workspace_paths(ws_bulk_cmd, ws, &sb).unwrap_err();
            assert_eq!(
                berr.capability, None,
                "workspace-internal bulk delete `{ws_bulk_cmd}` should route to Explicit Agent, not human-only"
            );
        }

        // External, $HOME, root, .git, or dangerous directory bulk deletes remain human-only BulkDelete
        for bulk_cmd in [
            "rm -rf ~/.my-app-config",
            "rm -rf /tmp",
            "rm -rf /tmp/*",
            "rm -rf .git",
            "Remove-Item -Recurse C:\\Users\\demo\\tmp",
            "del /s C:\\Users\\demo\\tmp",
            "rd /s C:\\Users\\demo\\tmp",
        ] {
            let berr = check_shell_command_workspace_paths(bulk_cmd, ws, &sb).unwrap_err();
            assert!(
                berr.message
                    .starts_with("sandbox: bulk delete requires prior permission approval:"),
                "expected bulk-delete block for `{bulk_cmd}`, got: {}",
                berr.message
            );
            // The guard itself tags the refusal as a human-only capability so approval routing
            // never has to re-parse prose.
            assert_eq!(
                berr.capability,
                Some(ha_types::BlockedCapability::BulkDelete),
                "expected capability tag for `{bulk_cmd}`"
            );
            assert!(
                berr.message.contains("approval.approve")
                    && berr.message.contains("approval.escalate")
                    && berr.message.contains("不会授予删除能力"),
                "bulk-delete refusal must state that agent approval cannot grant deletion, got: {}",
                berr.message
            );
        }

        // Sensitive credential paths remain blocked even for reads/writes
        assert!(check_shell_command_workspace_paths("cat ~/.ssh/id_rsa", ws, &sb).is_err());
        assert!(check_shell_command_workspace_paths("echo x > ~/.ssh/authorized_keys", ws, &sb).is_err());

        // Turbo mode allows non-sensitive writes outside workspace without nagging approval,
        // while keeping sensitive credential paths & bulk-delete guards strictly enforced.
        let turbo_sb = SandboxConfig::default();
        assert!(check_shell_command_workspace_paths(
            "echo hi > /opt/custom-service/out.txt",
            ws,
            &turbo_sb,
        )
        .is_ok());

        // Strict WorkspaceWrite mode blocks writes outside workspace/$HOME/tmp and lists writable roots
        let mut strict_sb = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            ..SandboxConfig::default()
        };
        let err = check_shell_command_workspace_paths(
            "echo hi > /opt/custom-service/out.txt",
            ws,
            &strict_sb,
        )
        .unwrap_err();
        assert!(
            err.message
                .starts_with("sandbox: path outside workspace (approval required): ")
        );
        assert_eq!(err.capability, None, "path refusal must not carry a capability tag");
        assert!(err.message.contains("Writable roots:"));
        let extracted = extract_outside_workspace_path(&err.message).unwrap();
        assert_eq!(extracted, "/opt/custom-service/out.txt");

        // After approval/registration grants that path in extra_allowed_paths, it is permitted
        strict_sb.extra_allowed_paths.push(extracted);
        assert!(check_shell_command_workspace_paths(
            "echo hi > /opt/custom-service/out.txt",
            ws,
            &strict_sb,
        )
        .is_ok());
    }

    #[test]
    fn temp_prefixed_wildcard_cleanup_auto_allowed_while_bare_wipes_stay_blocked() {
        let ws = Path::new("/Volumes/extension/code/routecodex");
        let sb = SandboxConfig {
            mode: SandboxMode::ReAuto,
            ..SandboxConfig::default()
        };

        // Prefixed wildcard & multi-target cleanup under /tmp must be auto-allowed without approval
        assert!(
            check_shell_command_workspace_paths(
                "rm -f /tmp/gemini_rt_backup.rs /tmp/exec_backup.rs /tmp/bug0002-*.log /tmp/mt.out",
                ws,
                &sb,
            )
            .is_ok(),
            "prefixed wildcard cleanup under /tmp should not require approval"
        );
        assert!(
            check_shell_command_workspace_paths("rm -rf /tmp/ha-run-123/out-*.log", ws, &sb)
                .is_ok(),
            "prefixed wildcard inside /tmp subdir should not require approval"
        );

        // Bare wipes, single-char prefixes, dot-prefixes, traversal, or mixed non-tmp targets MUST stay blocked
        for blocked in [
            "rm -rf /tmp/*",
            "rm -rf /tmp/**",
            "rm -f /tmp/*.log",
            "rm -f /tmp/a*",
            "rm -f /tmp/.hidden*",
            "rm -f /tmp/../etc/bug0002-*",
            "rm -f /tmp/bug0002-*.log ~/Documents/bug0002-*.log",
        ] {
            let err = check_shell_command_workspace_paths(blocked, ws, &sb)
                .expect_err(&format!("`{blocked}` must stay blocked"));
            assert_eq!(
                err.capability,
                Some(ha_types::BlockedCapability::BulkDelete),
                "`{blocked}` must retain BulkDelete capability"
            );
        }
    }

    #[test]
    fn extract_outside_workspace_path_strips_prose_and_punctuation_pollution() {
        assert_eq!(
            extract_outside_workspace_path(
                "sandbox: path outside workspace (approval required): /Volumes/extension/code/mac-wechat-auto-r37-tests (Writable roots: [/Users/fanzhang/code/mac-wechat-auto])"
            )
            .as_deref(),
            Some("/Volumes/extension/code/mac-wechat-auto-r37-tests")
        );
        assert_eq!(
            extract_outside_workspace_path(
                "sandbox: path outside workspace (approval required): `/Volumes/extension/code/mac-wechat-auto-r37-docs/README.md`，请批准继续写入"
            )
            .as_deref(),
            Some("/Volumes/extension/code/mac-wechat-auto-r37-docs/README.md")
        );
        assert_eq!(
            extract_outside_workspace_path(
                "sandbox: path outside workspace (approval required): 纯中文说明没有任何绝对路径"
            ),
            None
        );
    }

    #[test]
    fn discover_linked_git_worktree_roots_reads_registered_worktrees() {
        let base = std::env::temp_dir().join(format!(
            "ha-linked-wt-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let main_repo = base.join("main-repo");
        let wt_tests = base.join("main-repo-r37-tests");
        fs::create_dir_all(main_repo.join(".git/worktrees/r37-tests")).unwrap();
        fs::create_dir_all(&wt_tests).unwrap();
        let wt_git_file = wt_tests.join(".git");
        fs::write(
            &wt_git_file,
            format!("gitdir: {}\n", main_repo.join(".git/worktrees/r37-tests").display()),
        )
        .unwrap();
        fs::write(
            main_repo.join(".git/worktrees/r37-tests/gitdir"),
            format!("{}\n", wt_git_file.display()),
        )
        .unwrap();

        let roots = discover_linked_git_worktree_roots(&main_repo);
        let expected_wt = fs::canonicalize(&wt_tests)
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(
            roots.contains(&expected_wt),
            "expected linked worktree {expected_wt} in {roots:?}"
        );

        let from_wt = discover_linked_git_worktree_roots(&wt_tests);
        let expected_main = fs::canonicalize(&main_repo)
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(
            from_wt.contains(&expected_main),
            "expected main repo {expected_main} when queried from worktree: {from_wt:?}"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn turbo_allows_non_critical_bulk_delete_and_critical_single_file_delete_while_blocking_critical_bulk_delete() {
        let ws = std::env::temp_dir().join(format!("ha-turbo-ws-{}", uuid::Uuid::new_v4().simple()));
        let non_critical = std::env::temp_dir().join(format!("ha-turbo-other-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&non_critical).unwrap();
        let sb = SandboxConfig {
            mode: SandboxMode::Turbo,
            readonly_protected_dirs: vec![ws.join("protected").display().to_string()],
            ..SandboxConfig::default()
        };

        // Non-critical bulk delete is allowed in Turbo
        let cmd_non_crit = format!("rm -rf {}/cache", non_critical.display());
        assert!(check_shell_command_workspace_paths(&cmd_non_crit, &ws, &sb).is_ok());

        // Single-file delete on critical OS path is allowed in Turbo (not bulk delete)
        assert!(check_shell_command_workspace_paths("rm /System/Library/test-single.txt", &ws, &sb).is_ok());

        // Bulk delete on critical path (~/.ssh or /System) is strictly blocked
        assert!(check_shell_command_workspace_paths("rm -rf ~/.ssh/*", &ws, &sb).is_err());
        assert!(check_shell_command_workspace_paths("rm -rf /System/Library", &ws, &sb).is_err());

        // Non-critical write outside workspace is allowed in Turbo
        let outside_file = non_critical.join("note.txt");
        assert!(check_workspace_boundary(&ws, &outside_file.display().to_string(), &sb, true).is_ok());

        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&non_critical);
    }

    #[test]
    fn re_auto_guards_outside_workspace_while_allowing_workspace_writes() {
        let ws = std::env::temp_dir().join(format!("ha-reauto-ws-{}", uuid::Uuid::new_v4().simple()));
        let outside = std::env::temp_dir().join(format!("ha-reauto-out-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let sb = SandboxConfig {
            mode: SandboxMode::ReAuto,
            ..SandboxConfig::default()
        };

        // Workspace write succeeds
        assert!(check_workspace_boundary(&ws, "src/main.rs", &sb, true).is_ok());
        // Outside-workspace non-tmp write (e.g., /opt/custom/out.txt) requires Explicit security approval
        assert!(check_workspace_boundary(&ws, "/opt/custom/out.txt", &sb, true).is_err());

        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn explicit_agent_path_exemption_preserves_turbo_safety_guards_ssh_locks_and_readonly_mode() {
        let ws = std::env::temp_dir().join(format!("ha-exp-turbo-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&ws).unwrap();

        // Explicit/CEO in ReAuto or Turbo: exempt from outside-workspace path prompt,
        // YET critical bulk delete and ~/.ssh credential locks stay strictly enforced!
        let exp_reauto = SandboxConfig {
            mode: SandboxMode::ReAuto,
            workspace_path_prompt_exempt: true,
            ..SandboxConfig::default()
        };
        assert!(check_workspace_boundary(&ws, "/opt/custom/out.txt", &exp_reauto, true).is_ok());
        assert!(check_shell_command_workspace_paths("rm -rf /System/Library", &ws, &exp_reauto).is_err());
        assert!(check_shell_command_workspace_paths("cat ~/.ssh/id_rsa", &ws, &exp_reauto).is_err());

        let exp_turbo = SandboxConfig {
            mode: SandboxMode::Turbo,
            workspace_path_prompt_exempt: true,
            ..SandboxConfig::default()
        };
        assert!(check_workspace_boundary(&ws, "/opt/custom/out.txt", &exp_turbo, true).is_ok());
        assert!(check_shell_command_workspace_paths("rm -rf /System/Library", &ws, &exp_turbo).is_err());
        assert!(check_shell_command_workspace_paths("echo x > ~/.ssh/authorized_keys", &ws, &exp_turbo).is_err());

        // ReadOnly mode still blocks writes even for workspace_path_prompt_exempt roles
        let exp_ro = SandboxConfig {
            mode: SandboxMode::ReadOnly,
            workspace_path_prompt_exempt: true,
            ..SandboxConfig::default()
        };
        assert!(check_workspace_boundary(&ws, "/opt/custom/out.txt", &exp_ro, true).is_err());

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn expand_home_token_handles_multibyte_cjk_strings_without_utf8_boundary_panic() {
        let ws = std::env::temp_dir().join(format!("ha-utf8-sb-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&ws).unwrap();
        let sb = SandboxConfig::default();
        // Regression test: 14-byte slicing inside a 3-byte CJK codepoint (e.g. "下一步（隔离验证）")
        // previously panicked in `expand_home_token` (`byte index 14 is not a char boundary`).
        for cjk in [
            "下一步（隔离验证）",
            "显式Agent不应该排队才对",
            "echo '下一步（隔离验证）' > /tmp/ha-utf8-check.txt",
        ] {
            let _ = expand_home_token(cjk);
            let _ = check_shell_command_workspace_paths(cjk, &ws, &sb);
        }
        let _ = fs::remove_dir_all(&ws);
    }
}
