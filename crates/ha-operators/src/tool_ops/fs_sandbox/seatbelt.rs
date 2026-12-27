use super::*;
use super::tables::*;
use super::path_utils::*;
use super::write_scope::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatbeltProfileMode {
    RestrictedWriteAllowlist,
    WorkspaceWriteAllowlist,
    LocksOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatbeltWriteBasePolicy {
    DenyAllAllowRestrictedOnly,
    DenyAllAllowWritableRoots,
    AllowDefaultWithDenyLayers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeatbeltProfilePolicyRule {
    pub mode: SeatbeltProfileMode,
    pub write_base: SeatbeltWriteBasePolicy,
    pub deny_write_locked_dirs: bool,
    pub allow_temp_dir_carveout_under_locked: bool,
    pub deny_readonly_protected_dirs: bool,
    pub deny_sensitive_credentials_read_write: bool,
    pub deny_ancestor_unlink_for_protected: bool,
    pub deny_destructive_fcntl: bool,
}

// @table:permissions object=SeatbeltProfilePolicy module=fs_sandbox
pub const SEATBELT_PROFILE_POLICY_TABLE: &[SeatbeltProfilePolicyRule] = &[
    SeatbeltProfilePolicyRule {
        mode: SeatbeltProfileMode::RestrictedWriteAllowlist,
        write_base: SeatbeltWriteBasePolicy::DenyAllAllowRestrictedOnly,
        deny_write_locked_dirs: true,
        allow_temp_dir_carveout_under_locked: false,
        deny_readonly_protected_dirs: true,
        deny_sensitive_credentials_read_write: true,
        deny_ancestor_unlink_for_protected: true,
        deny_destructive_fcntl: true,
    },
    SeatbeltProfilePolicyRule {
        mode: SeatbeltProfileMode::WorkspaceWriteAllowlist,
        write_base: SeatbeltWriteBasePolicy::DenyAllAllowWritableRoots,
        deny_write_locked_dirs: true,
        allow_temp_dir_carveout_under_locked: true,
        deny_readonly_protected_dirs: true,
        deny_sensitive_credentials_read_write: true,
        deny_ancestor_unlink_for_protected: true,
        deny_destructive_fcntl: true,
    },
    SeatbeltProfilePolicyRule {
        mode: SeatbeltProfileMode::LocksOnly,
        write_base: SeatbeltWriteBasePolicy::AllowDefaultWithDenyLayers,
        deny_write_locked_dirs: true,
        allow_temp_dir_carveout_under_locked: true,
        deny_readonly_protected_dirs: true,
        deny_sensitive_credentials_read_write: true,
        deny_ancestor_unlink_for_protected: true,
        deny_destructive_fcntl: true,
    },
];

pub fn lookup_seatbelt_profile_policy(
    mode: SeatbeltProfileMode,
) -> Result<&'static SeatbeltProfilePolicyRule, String> {
    appsdk_table_engine::find_rule(SEATBELT_PROFILE_POLICY_TABLE, |r| r.mode == mode)
        .map_err(|code| format!("SEATBELT_PROFILE_POLICY_TABLE conflict: {code}"))?
        .ok_or_else(|| format!("SEATBELT_PROFILE_POLICY_TABLE missing rule for {mode:?}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatbeltPathMatcher {
    Literal,
    Subpath,
    Regex,
}

// Seatbelt device path matcher allowlist consumed by `SEATBELT_PROFILE_POLICY_TABLE`.
pub const SEATBELT_DEVICE_WRITE_RULE_TABLE: &[(SeatbeltPathMatcher, &'static str)] = &[
    (SeatbeltPathMatcher::Literal, "/dev/null"),
    (SeatbeltPathMatcher::Literal, "/dev/zero"),
    (SeatbeltPathMatcher::Literal, "/dev/tty"),
    (SeatbeltPathMatcher::Literal, "/dev/ptmx"),
    (SeatbeltPathMatcher::Subpath, "/dev/fd"),
    (SeatbeltPathMatcher::Regex, "^/dev/ttys[0-9]+"),
];

pub(crate) fn push_unique_sb_path(paths: &mut Vec<PathBuf>, p: PathBuf) {
    if !paths.iter().any(|existing| existing == &p) {
        paths.push(p);
    }
}

pub(crate) fn collect_strict_ancestors(path: &Path, out: &mut Vec<PathBuf>) {
    let mut cur = path.parent();
    while let Some(anc) = cur {
        if anc == Path::new("/") || anc.as_os_str().is_empty() {
            break;
        }
        push_unique_sb_path(out, anc.to_path_buf());
        cur = anc.parent();
    }
}

/// Builds a macOS Seatbelt (`sandbox-exec -p`) profile driven by `SEATBELT_PROFILE_POLICY_TABLE`
/// using last-match-wins layering across write allowlists, `write_locked_dirs`,
/// `readonly_protected_dirs`, sensitive credentials (`~/.ssh`, `~/.aws`, `~/.gnupg`),
/// ancestor directory `file-write-unlink` locks, and destructive `system-fcntl` denials.
pub(crate) fn build_macos_seatbelt_profile(
    workspace_root: &Path,
    sandbox: &SandboxConfig,
    mode: SeatbeltProfileMode,
) -> Result<String, String> {
    let policy = lookup_seatbelt_profile_policy(mode)?;
    let scope = if !sandbox.restricted_write_dirs.is_empty()
        || !sandbox.readonly_protected_dirs.is_empty()
    {
        resolve_write_scope(workspace_root, sandbox)?
    } else {
        ResolvedWriteScope {
            restricted: Vec::new(),
            protected: Vec::new(),
        }
    };
    let escape_sb = |p: &Path| -> String {
        p.to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    };
    let mut rules = String::from("(version 1)\n(allow default)\n");

    // 1. Base write policy layer
    match policy.write_base {
        SeatbeltWriteBasePolicy::DenyAllAllowRestrictedOnly => {
            rules.push_str("(deny file-write*)\n");
            emit_device_allows(&mut rules);
            for canon in &scope.restricted {
                rules.push_str(&format!(
                    "(allow file-write* (subpath \"{}\"))\n",
                    escape_sb(canon)
                ));
            }
        }
        SeatbeltWriteBasePolicy::DenyAllAllowWritableRoots => {
            rules.push_str("(deny file-write*)\n");
            emit_device_allows(&mut rules);
            for root in writable_roots(workspace_root, sandbox) {
                rules.push_str(&format!(
                    "(allow file-write* (subpath \"{}\"))\n",
                    escape_sb(&root)
                ));
            }
        }
        SeatbeltWriteBasePolicy::AllowDefaultWithDenyLayers => {}
    }

    // 2. write_locked_dirs kernel deny layer + $TMPDIR carve-out under locked ancestors (e.g. macOS /var -> /var/folders/.../T)
    if policy.deny_write_locked_dirs && sandbox.safety_guard.enabled {
        let mut locked_paths = Vec::new();
        let mut locked_canon_roots = Vec::new();
        for raw_dir in &sandbox.safety_guard.write_locked_dirs {
            let expanded = expand_home_token(raw_dir.trim());
            if expanded.trim().is_empty() {
                continue;
            }
            let raw_path = Path::new(&expanded);
            let norm = normalize_lexical_path(raw_path);
            let canon = canonicalize_or_normalize(raw_path);
            if canon == Path::new("/") {
                continue;
            }
            if norm != Path::new("/") {
                push_unique_sb_path(&mut locked_paths, norm);
            }
            push_unique_sb_path(&mut locked_paths, canon.clone());
            push_unique_sb_path(&mut locked_canon_roots, canon);
        }
        for p in &locked_paths {
            let esc = escape_sb(p);
            rules.push_str(&format!(
                "(deny file-write* (literal \"{esc}\") (subpath \"{esc}\"))\n"
            ));
        }

        let raw_temp = std::env::temp_dir();
        let temp_norm = normalize_lexical_path(&raw_temp);
        let temp_canon = canonicalize_or_normalize(&raw_temp);
        let temp_under_locked = locked_canon_roots
            .iter()
            .any(|lr| path_starts_with_root(&temp_canon, lr));
        if temp_under_locked {
            if policy.allow_temp_dir_carveout_under_locked {
                let mut carveouts = Vec::new();
                push_unique_sb_path(&mut carveouts, temp_canon);
                push_unique_sb_path(&mut carveouts, temp_norm);
                for c in &carveouts {
                    rules.push_str(&format!(
                        "(allow file-write* (subpath \"{}\"))\n",
                        escape_sb(c)
                    ));
                }
            } else {
                for restricted in &scope.restricted {
                    if path_starts_with_root(restricted, &temp_canon) {
                        rules.push_str(&format!(
                            "(allow file-write* (subpath \"{}\"))\n",
                            escape_sb(restricted)
                        ));
                    }
                }
            }
        }
    }

    let mut ancestor_unlink_locks = Vec::new();

    // 3. readonly_protected_dirs layer (LAST-MATCH-WINS over write allowlists and temp carve-outs)
    if policy.deny_readonly_protected_dirs {
        for canon in &scope.protected {
            let esc = escape_sb(canon);
            rules.push_str(&format!(
                "(deny file-write* (literal \"{esc}\") (subpath \"{esc}\"))\n"
            ));
            if policy.deny_ancestor_unlink_for_protected {
                collect_strict_ancestors(canon, &mut ancestor_unlink_locks);
            }
        }
    }

    // 4-6. Sensitive credentials, ancestor directory unlink locks, and destructive fcntl denials
    emit_sensitive_credentials_and_fcntl_denies(
        &mut rules,
        &mut ancestor_unlink_locks,
        policy.deny_sensitive_credentials_read_write,
        policy.deny_ancestor_unlink_for_protected,
        policy.deny_destructive_fcntl,
    );

    Ok(rules)
}

fn emit_device_allows(out: &mut String) {
    let escape_str = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    for dev in SEATBELT_DEVICE_WRITE_RULE_TABLE {
        match dev.0 {
            SeatbeltPathMatcher::Literal => out.push_str(&format!(
                "(allow file-write* (literal \"{}\"))\n",
                escape_str(dev.1)
            )),
            SeatbeltPathMatcher::Subpath => out.push_str(&format!(
                "(allow file-write* (subpath \"{}\"))\n",
                escape_str(dev.1)
            )),
            SeatbeltPathMatcher::Regex => out.push_str(&format!(
                "(allow file-write* (regex #\"{}\"))\n",
                dev.1
            )),
        }
    }
}

fn emit_sensitive_credentials_and_fcntl_denies(
    rules: &mut String,
    ancestor_unlink_locks: &mut Vec<PathBuf>,
    deny_sensitive_credentials_read_write: bool,
    deny_ancestor_unlink_for_protected: bool,
    deny_destructive_fcntl: bool,
) {
    let escape_sb = |p: &Path| -> String {
        p.to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    };

    if deny_sensitive_credentials_read_write {
        if let Some(home) = user_home_dir() {
            let mut cred_paths = Vec::new();
            for dir_name in SENSITIVE_CREDENTIAL_DIR_TABLE {
                let raw_cred = home.join(dir_name);
                let norm = normalize_lexical_path(&raw_cred);
                let canon = canonicalize_or_normalize(&raw_cred);
                push_unique_sb_path(&mut cred_paths, norm);
                push_unique_sb_path(&mut cred_paths, canon);
            }
            for cp in &cred_paths {
                let esc = escape_sb(cp);
                rules.push_str(&format!(
                    "(deny file-read* (literal \"{esc}\") (subpath \"{esc}\"))\n"
                ));
                rules.push_str(&format!(
                    "(deny file-write* (literal \"{esc}\") (subpath \"{esc}\"))\n"
                ));
                if deny_ancestor_unlink_for_protected {
                    collect_strict_ancestors(cp, ancestor_unlink_locks);
                }
            }
        }
    }

    for anc in ancestor_unlink_locks.iter() {
        rules.push_str(&format!(
            "(deny file-write-unlink (require-all (vnode-type DIRECTORY) (literal \"{}\")))\n",
            escape_sb(anc)
        ));
    }

    if deny_destructive_fcntl {
        rules.push_str("(deny system-fcntl (fcntl-command 80 110))\n");
    }
}

/// Builds a macOS Seatbelt (`sandbox-exec -p`) profile for `code.*` (`nn-code`) subprocesses:
/// denies all filesystem writes except devices and `~/.nn-node` (when `CODE_INTEL_SANDBOX_PATH_TABLE`
/// grants `ReadWrite`), while locking sensitive credentials and destructive `system-fcntl`.
pub(crate) fn build_code_intel_seatbelt_profile(
    nn_node_access: Option<crate::subjects::s5_tool_sandbox::SandboxPathAccessKind>,
) -> Result<String, String> {
    let escape_sb = |p: &Path| -> String {
        p.to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    };
    let mut rules = String::from("(version 1)\n(allow default)\n(deny file-write*)\n");
    emit_device_allows(&mut rules);

    if matches!(
        nn_node_access,
        Some(crate::subjects::s5_tool_sandbox::SandboxPathAccessKind::ReadWrite)
    ) {
        let nn_node_dir = std::env::var_os("NN_NODE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| user_home_dir().map(|h| h.join(".nn-node")));
        if let Some(dir) = nn_node_dir {
            let mut allow_paths = Vec::new();
            push_unique_sb_path(&mut allow_paths, normalize_lexical_path(&dir));
            push_unique_sb_path(&mut allow_paths, canonicalize_or_normalize(&dir));
            for p in &allow_paths {
                rules.push_str(&format!(
                    "(allow file-write* (subpath \"{}\"))\n",
                    escape_sb(p)
                ));
            }
        }
    }

    let mut ancestor_unlink_locks = Vec::new();
    emit_sensitive_credentials_and_fcntl_denies(&mut rules, &mut ancestor_unlink_locks, true, true, true);
    Ok(rules)
}
