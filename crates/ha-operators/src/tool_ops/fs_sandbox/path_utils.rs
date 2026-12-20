use super::*;
use super::tables::*;

// ---------------------------------------------------------------------------
// 2. Pure Path & Command Token Helpers Driven by Tables
// ---------------------------------------------------------------------------

pub(crate) fn normalize_lexical_path(path: &Path) -> PathBuf {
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

pub(crate) fn canonicalize_or_normalize(path: &Path) -> PathBuf {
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

pub(crate) fn user_home_dir() -> Option<PathBuf> {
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

pub(crate) fn path_starts_with_root(target_canon: &Path, root_canon: &Path) -> bool {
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

pub(crate) fn has_parent_traversal_token(s: &str) -> bool {
    s == ".."
        || s.starts_with("../")
        || s.contains("/../")
        || s.ends_with("/..")
        || s.contains("\\..\\")
}

pub(crate) fn is_bare_home_token(s: &str) -> bool {
    appsdk_table_engine::decide(&(HOME_TOKEN_RULE_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; {
        r.trailing_sep.is_none()
            && if r.case_insensitive {
                s.eq_ignore_ascii_case(r.token)
            } else {
                s == r.token
            }
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .is_some()
}

pub(crate) fn is_home_expression(s: &str) -> bool {
    appsdk_table_engine::decide(&(HOME_TOKEN_RULE_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; match r.trailing_sep {
        None => {
            if r.case_insensitive {
                s.eq_ignore_ascii_case(r.token)
            } else {
                s == r.token
            }
        }
        Some(_) => s.get(..r.token.len()).is_some_and(|head| {
            if r.case_insensitive {
                head.eq_ignore_ascii_case(r.token)
            } else {
                head == r.token
            }
        }),
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .is_some()
}

pub(crate) fn expand_home_token(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(home_pb) = user_home_dir() {
        let home = home_pb.to_string_lossy().to_string();
        if !home.is_empty() {
            for rule in HOME_TOKEN_RULE_TABLE {
                match rule.trailing_sep {
                    None => {
                        let matched = if rule.case_insensitive {
                            trimmed.eq_ignore_ascii_case(rule.token)
                        } else {
                            trimmed == rule.token
                        };
                        if matched {
                            return home;
                        }
                    }
                    Some(sep) => {
                        let matched = trimmed.get(..rule.token.len()).is_some_and(|head| {
                            if rule.case_insensitive {
                                head.eq_ignore_ascii_case(rule.token)
                            } else {
                                head == rule.token
                            }
                        });
                        if matched {
                            return format!("{home}{sep}{}", &trimmed[rule.token.len()..]);
                        }
                    }
                }
            }
        }
    }
    trimmed.to_string()
}

pub(crate) fn is_sensitive_credential_path(target_canon: &Path) -> bool {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = user_home_dir() {
        roots.push(home);
    }
    #[cfg(unix)]
    roots.push(PathBuf::from("/root"));
    for root in roots {
        for sensitive in SENSITIVE_CREDENTIAL_DIR_TABLE {
            let sp_canon = canonicalize_or_normalize(&root.join(sensitive));
            if path_starts_with_root(target_canon, &sp_canon) {
                return true;
            }
        }
    }
    false
}

pub(crate) fn resolve_relative_to_workspace(workspace_root: &Path, raw: &str) -> PathBuf {
    let expanded = expand_home_token(raw.trim());
    let eb = expanded.as_bytes();
    let is_windows_drive_abs = eb.len() >= 2 && eb[0].is_ascii_alphabetic() && eb[1] == b':';
    let p = Path::new(&expanded);
    if p.is_absolute() || is_windows_drive_abs {
        p.to_path_buf()
    } else {
        workspace_root.join(p)
    }
}

pub(crate) fn strip_shell_command_wrappers<'a>(tokens: &'a [&'a str]) -> Option<(String, &'a [&'a str])> {
    let mut idx = 0usize;
    while idx < tokens.len() && SHELL_COMMAND_WRAPPER_TABLE.contains(&tokens[idx]) {
        idx += 1;
    }
    if idx >= tokens.len() {
        return None;
    }
    let raw = tokens[idx].trim_matches(|c| matches!(c, '"' | '\''));
    let bin = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(raw)
        .to_ascii_lowercase();
    Some((bin, &tokens[idx + 1..]))
}

pub(crate) fn extract_non_flag_path_args<'a>(
    args: &'a [&'a str],
    win_two_char_slash_flags: bool,
    explicit_slash_flags: &[&str],
) -> Vec<&'a str> {
    args.iter()
        .copied()
        .filter(|tok| {
            if tok.starts_with('-') {
                return false;
            }
            if explicit_slash_flags
                .iter()
                .any(|f| tok.eq_ignore_ascii_case(f))
            {
                return false;
            }
            if win_two_char_slash_flags && tok.starts_with('/') && tok.len() == 2 {
                return false;
            }
            true
        })
        .collect()
}

pub(crate) fn lookup_destructive_signature(
    bin: &str,
    args: &[&str],
) -> Option<&'static DestructiveShellSignatureRow> {
    appsdk_table_engine::decide(&(DESTRUCTIVE_SHELL_SIGNATURE_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let row = *__r; {
        if !row.binaries.contains(&bin) {
            return false;
        }
        if let DestructiveDetector::SubcommandForceFlag { subcommand, .. } = row.detector {
            args.first().copied() == Some(subcommand)
        } else {
            true
        }
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
}

pub(crate) fn matches_destructive_detector(
    row: &DestructiveShellSignatureRow,
    args: &[&str],
) -> Option<Vec<String>> {
    match row.detector {
        DestructiveDetector::PathDelete {
            short_r_flag,
            long_recursive_flags,
            slash_recursive_flag,
            win_two_char_slash_flags,
            explicit_slash_flags,
        } => {
            let has_recursive = args.iter().any(|tok| {
                let tl = tok.to_ascii_lowercase();
                long_recursive_flags.contains(&tl.as_str())
                    || slash_recursive_flag.is_some_and(|sf| tl == sf)
                    || (short_r_flag
                        && tok
                            .strip_prefix('-')
                            .is_some_and(|s| !s.starts_with('-') && (s.contains('r') || s.contains('R'))))
            });
            let path_args =
                extract_non_flag_path_args(args, win_two_char_slash_flags, explicit_slash_flags);
            let has_wildcard = path_args
                .iter()
                .any(|p| p.contains('*') || p.contains('?') || p.contains('['));
            if has_wildcard || has_recursive || path_args.len() >= 2 {
                Some(path_args.into_iter().map(ToString::to_string).collect())
            } else {
                None
            }
        }
        DestructiveDetector::FindDeleteOrExecRm => {
            let has_delete = args.contains(&"-delete");
            let has_exec_rm = args.windows(2).any(|w| {
                matches!(w[0], "-exec" | "-execdir")
                    && Path::new(w[1])
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(w[1])
                        == "rm"
            });
            (has_delete || has_exec_rm).then(Vec::new)
        }
        DestructiveDetector::XargsExecBin(target_bin) => args
            .iter()
            .any(|tok| {
                Path::new(tok)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(tok)
                    == target_bin
            })
            .then(Vec::new),
        DestructiveDetector::SubcommandForceFlag {
            subcommand,
            short_flag,
            long_flag,
        } => (args.first().copied() == Some(subcommand)
            && args.iter().skip(1).any(|tok| {
                *tok == long_flag
                    || tok
                        .strip_prefix('-')
                        .is_some_and(|s| !s.starts_with('-') && s.contains(short_flag))
            }))
        .then(Vec::new),
    }
}
