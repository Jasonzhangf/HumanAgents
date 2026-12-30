use super::*;
use super::path_utils::*;
use super::tables::*;
use super::workspace_guard::*;

/// Returns `true` when `cleaned` is a prefixed wildcard target strictly inside a system temp root
/// (`/tmp`, `/private/tmp`, or `std::env::temp_dir()`).
pub(crate) fn is_safe_temp_prefixed_wildcard_target(cleaned: &str, workspace_root: &Path) -> bool {
    let expanded = expand_home_token(cleaned);
    let eb = expanded.as_bytes();
    let is_windows_drive_abs = eb.len() >= 2 && eb[0].is_ascii_alphabetic() && eb[1] == b':';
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
        .split(['*', '?', '['])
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
/// a system temp root (e.g. `/tmp/bug0002-*.log`).
pub(crate) fn is_safe_preset_cleanup_target(
    raw: &str,
    workspace_root: &Path,
    sandbox: &SandboxConfig,
) -> bool {
    let cleaned = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`'));
    if cleaned.is_empty() || cleaned == "." || has_parent_traversal_token(cleaned) {
        return false;
    }
    if cleaned.contains('*') || cleaned.contains('?') || cleaned.contains('[') {
        return is_safe_temp_prefixed_wildcard_target(cleaned, workspace_root);
    }
    let joined = resolve_relative_to_workspace(workspace_root, cleaned);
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

    let mut preset_roots: Vec<PathBuf> = vec![ws_canon];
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

    preset_roots
        .iter()
        .any(|root| path_starts_with_root(&target_canon, root) && target_canon != *root)
}

/// Detects bulk, recursive, wildcard, or multi-target delete shell commands via
/// `DESTRUCTIVE_SHELL_SIGNATURE_TABLE`.
pub fn detect_bulk_delete_shell_command_for_sandbox(
    cmd: &str,
    workspace_root: Option<&Path>,
    sandbox: Option<&SandboxConfig>,
) -> Option<String> {
    let all_targets_safe_preset = |path_args: &[String]| -> bool {
        let (Some(ws), Some(sb)) = (workspace_root, sandbox) else {
            return false;
        };
        !path_args.is_empty()
            && path_args
                .iter()
                .all(|p| is_safe_preset_cleanup_target(p, ws, sb))
    };
    let effective = crate::tool_ops::safety_guard::strip_heredoc_bodies(cmd);
    for raw_seg in effective.split([';', '|', '&', '\n']) {
        let seg = raw_seg.trim();
        if seg.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = seg.split_whitespace().collect();
        let Some((bin, args)) = strip_shell_command_wrappers(&tokens) else {
            continue;
        };
        let Some(sig_row) = lookup_destructive_signature(&bin, args) else {
            continue;
        };
        if let Some(path_args) = matches_destructive_detector(sig_row, args) {
            if sig_row.allow_preset_target_exemption && all_targets_safe_preset(&path_args) {
                continue;
            }
            return Some(seg.to_string());
        }
    }
    None
}

pub(crate) fn bulk_delete_refusal(segment: &str) -> String {
    format!(
        "sandbox: bulk delete requires prior permission approval: {segment}\n\
         批量/递归/通配/多目标删除默认一律拦截，且这是人类专属能力：\n\
         - 任何 agent 层（Implicit / 显式 Manager / CEO）调用 `approval.approve` 都不会授予删除能力，重试仍会被本守卫拦截；\n\
         - 需要删除时请调用 `approval.escalate` 上报人类，由人类在界面确认处理；\n\
         - 无法获得授权时，保留目标目录并在收口说明中登记为待人类清理，不要反复重试。"
    )
}

/// Returns `true` when a detected bulk-delete command operates strictly inside `workspace_root`
/// (never `.git`, never `..`, never `$HOME`/external/root/drive paths), driven by the same
/// `DESTRUCTIVE_SHELL_SIGNATURE_TABLE` row that detected it.
pub(crate) fn is_workspace_internal_bulk_delete(seg: &str, workspace_root: &Path) -> bool {
    let tokens: Vec<&str> = seg.split_whitespace().collect();
    let Some((bin, args)) = strip_shell_command_wrappers(&tokens) else {
        return false;
    };
    let Some(sig_row) = lookup_destructive_signature(&bin, args) else {
        return false;
    };
    let path_tokens: Vec<&str> = match sig_row.workspace_target_extraction {
        BulkTargetExtraction::AlwaysWorkspaceInternal => return true,
        BulkTargetExtraction::StdinRequiresHuman => return false,
        BulkTargetExtraction::LeadingNonFlagArgs => args
            .iter()
            .copied()
            .take_while(|t| !t.starts_with('-'))
            .collect(),
        BulkTargetExtraction::NonFlagArgs {
            win_two_char_slash_flags,
            explicit_slash_flags,
        } => extract_non_flag_path_args(args, win_two_char_slash_flags, explicit_slash_flags),
    };
    if path_tokens.is_empty() {
        return false;
    }
    let ws_canon = canonicalize_or_normalize(workspace_root);
    let ws_git = ws_canon.join(".git");
    path_tokens.iter().all(|raw| {
        let cleaned = raw.trim_matches(|c| matches!(c, '"' | '\'' | '`'));
        if cleaned.is_empty()
            || has_parent_traversal_token(cleaned)
            || cleaned.starts_with('~')
            || cleaned == ".git"
            || cleaned.starts_with(".git/")
            || cleaned.contains("/.git")
        {
            return false;
        }
        let base_str = cleaned
            .split(['*', '?', '['])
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

pub(crate) fn is_critical_filesystem_path(raw: &str, workspace_root: &Path, sandbox: &SandboxConfig) -> bool {
    let trimmed = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`'));
    if trimmed.is_empty() {
        return false;
    }
    let clean = trimmed.trim_end_matches('*');
    if clean.is_empty() || clean == "/" || has_parent_traversal_token(clean) || is_bare_home_token(clean) {
        return true;
    }
    let canon = canonicalize_or_normalize(&resolve_relative_to_workspace(workspace_root, clean));
    if is_sensitive_credential_path(&canon) {
        return true;
    }
    for protected in &sandbox.readonly_protected_dirs {
        if protected.trim().is_empty() {
            continue;
        }
        let prot_canon =
            canonicalize_or_normalize(&resolve_relative_to_workspace(workspace_root, protected));
        if path_starts_with_root(&canon, &prot_canon) {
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
    appsdk_table_engine::decide(&(FILESYSTEM_PATH_ZONE_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let row = *__r; {
        (row.critical_exact && s.as_ref() == row.path)
            || (row.critical_subtree && s.starts_with(row.subtree_prefix))
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .is_some()
}

pub(crate) fn bulk_delete_targets_critical_path(
    bulk_seg: &str,
    workspace_root: &Path,
    sandbox: &SandboxConfig,
) -> bool {
    let tokens: Vec<&str> = bulk_seg.split_whitespace().collect();
    let Some((_, args)) = strip_shell_command_wrappers(&tokens) else {
        return true;
    };
    let mut has_target = false;
    for tok in args {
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
/// without prior approval. Driven strictly by `SANDBOX_MODE_POLICY_TABLE` + `FILESYSTEM_PATH_ZONE_TABLE`
/// + `DESTRUCTIVE_SHELL_SIGNATURE_TABLE`.
pub(crate) fn check_shell_command_workspace_paths(
    cmd: &str,
    workspace_root: &Path,
    sandbox: &SandboxConfig,
) -> Result<(), ShellGuardRejection> {
    let mode_policy = crate::fsm::lookup_sandbox_mode_policy(sandbox.mode);
    if !mode_policy.catastrophic_host_redline_blocked {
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
    let effective = crate::tool_ops::safety_guard::strip_heredoc_bodies(cmd);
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
        if candidate.is_empty() || candidate.contains("://") || candidate.starts_with("//") {
            continue;
        }
        let clean = candidate.trim_end_matches('*');
        if clean.is_empty() {
            continue;
        }
        let is_home_expr = is_home_expression(clean);
        let is_abs = clean.starts_with('/');
        let has_parent_escape = has_parent_traversal_token(clean);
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
        if is_abs
            && clean.ends_with('/')
            && clean.matches('/').count() >= 3
            && !Path::new(clean).exists()
        {
            let first_seg = clean.trim_start_matches('/').split('/').next().unwrap_or("");
            if !REAL_TOP_LEVEL_ROOT_SEGMENT_TABLE.contains(&first_seg) {
                continue;
            }
        }
        check_workspace_boundary(workspace_root, clean, sandbox, is_write_cmd)
            .map_err(ShellGuardRejection::path)?;
    }
    Ok(())
}
