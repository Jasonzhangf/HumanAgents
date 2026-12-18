use ha_types::{FileChangeRecord, SandboxConfig, SandboxMode};
use std::fs;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// 1. Declarative Tables for Filesystem Sandbox & Destructive Shell Signatures
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HomeTokenRule {
    token: &'static str,
    trailing_sep: Option<char>,
    case_insensitive: bool,
}

// @table:protocols object=HomeTokenPrefix module=fs_sandbox
const HOME_TOKEN_RULE_TABLE: &[HomeTokenRule] = &[
    HomeTokenRule {
        token: "~",
        trailing_sep: None,
        case_insensitive: false,
    },
    HomeTokenRule {
        token: "$HOME",
        trailing_sep: None,
        case_insensitive: false,
    },
    HomeTokenRule {
        token: "%USERPROFILE%",
        trailing_sep: None,
        case_insensitive: true,
    },
    HomeTokenRule {
        token: "~/",
        trailing_sep: Some('/'),
        case_insensitive: false,
    },
    HomeTokenRule {
        token: "~\\",
        trailing_sep: Some('/'),
        case_insensitive: false,
    },
    HomeTokenRule {
        token: "$HOME/",
        trailing_sep: Some('/'),
        case_insensitive: false,
    },
    HomeTokenRule {
        token: "%USERPROFILE%\\",
        trailing_sep: Some('\\'),
        case_insensitive: true,
    },
    HomeTokenRule {
        token: "%USERPROFILE%/",
        trailing_sep: Some('/'),
        case_insensitive: true,
    },
];

const SENSITIVE_CREDENTIAL_DIR_TABLE: &[&str] = &[".ssh", ".aws", ".gnupg"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FilesystemPathZoneRow {
    path: &'static str,
    subtree_prefix: &'static str,
    critical_exact: bool,
    critical_subtree: bool,
    safe_toolchain_or_device_prefix: bool,
}

// @table:permissions object=FilesystemPathZone module=fs_sandbox
const FILESYSTEM_PATH_ZONE_TABLE: &[FilesystemPathZoneRow] = &[
    FilesystemPathZoneRow {
        path: "/",
        subtree_prefix: "/",
        critical_exact: true,
        critical_subtree: false,
        safe_toolchain_or_device_prefix: false,
    },
    FilesystemPathZoneRow {
        path: "/System",
        subtree_prefix: "/System/",
        critical_exact: true,
        critical_subtree: true,
        safe_toolchain_or_device_prefix: true,
    },
    FilesystemPathZoneRow {
        path: "/bin",
        subtree_prefix: "/bin/",
        critical_exact: true,
        critical_subtree: true,
        safe_toolchain_or_device_prefix: true,
    },
    FilesystemPathZoneRow {
        path: "/sbin",
        subtree_prefix: "/sbin/",
        critical_exact: true,
        critical_subtree: true,
        safe_toolchain_or_device_prefix: false,
    },
    FilesystemPathZoneRow {
        path: "/dev",
        subtree_prefix: "/dev/",
        critical_exact: true,
        critical_subtree: true,
        safe_toolchain_or_device_prefix: true,
    },
    FilesystemPathZoneRow {
        path: "/usr",
        subtree_prefix: "/usr/",
        critical_exact: true,
        critical_subtree: true,
        safe_toolchain_or_device_prefix: false,
    },
    FilesystemPathZoneRow {
        path: "/usr/bin",
        subtree_prefix: "/usr/bin/",
        critical_exact: false,
        critical_subtree: false,
        safe_toolchain_or_device_prefix: true,
    },
    FilesystemPathZoneRow {
        path: "/usr/local/bin",
        subtree_prefix: "/usr/local/bin/",
        critical_exact: false,
        critical_subtree: false,
        safe_toolchain_or_device_prefix: true,
    },
    FilesystemPathZoneRow {
        path: "/usr/lib",
        subtree_prefix: "/usr/lib/",
        critical_exact: false,
        critical_subtree: false,
        safe_toolchain_or_device_prefix: true,
    },
    FilesystemPathZoneRow {
        path: "/usr/share",
        subtree_prefix: "/usr/share/",
        critical_exact: false,
        critical_subtree: false,
        safe_toolchain_or_device_prefix: true,
    },
    FilesystemPathZoneRow {
        path: "/etc",
        subtree_prefix: "/etc/",
        critical_exact: true,
        critical_subtree: true,
        safe_toolchain_or_device_prefix: false,
    },
    FilesystemPathZoneRow {
        path: "/etc/ssl",
        subtree_prefix: "/etc/ssl/",
        critical_exact: false,
        critical_subtree: false,
        safe_toolchain_or_device_prefix: true,
    },
    FilesystemPathZoneRow {
        path: "/Library",
        subtree_prefix: "/Library/",
        critical_exact: true,
        critical_subtree: true,
        safe_toolchain_or_device_prefix: false,
    },
    FilesystemPathZoneRow {
        path: "/Library/Frameworks",
        subtree_prefix: "/Library/Frameworks/",
        critical_exact: false,
        critical_subtree: false,
        safe_toolchain_or_device_prefix: true,
    },
    FilesystemPathZoneRow {
        path: "/Applications",
        subtree_prefix: "/Applications/",
        critical_exact: true,
        critical_subtree: true,
        safe_toolchain_or_device_prefix: false,
    },
    FilesystemPathZoneRow {
        path: "/opt",
        subtree_prefix: "/opt/",
        critical_exact: true,
        critical_subtree: false,
        safe_toolchain_or_device_prefix: false,
    },
    FilesystemPathZoneRow {
        path: "/opt/homebrew",
        subtree_prefix: "/opt/homebrew/",
        critical_exact: false,
        critical_subtree: false,
        safe_toolchain_or_device_prefix: true,
    },
    FilesystemPathZoneRow {
        path: "/var",
        subtree_prefix: "/var/",
        critical_exact: true,
        critical_subtree: false,
        safe_toolchain_or_device_prefix: false,
    },
    FilesystemPathZoneRow {
        path: "/proc",
        subtree_prefix: "/proc/",
        critical_exact: true,
        critical_subtree: true,
        safe_toolchain_or_device_prefix: false,
    },
    FilesystemPathZoneRow {
        path: "/sys",
        subtree_prefix: "/sys/",
        critical_exact: true,
        critical_subtree: true,
        safe_toolchain_or_device_prefix: false,
    },
    FilesystemPathZoneRow {
        path: "/boot",
        subtree_prefix: "/boot/",
        critical_exact: true,
        critical_subtree: true,
        safe_toolchain_or_device_prefix: false,
    },
    FilesystemPathZoneRow {
        path: "/root",
        subtree_prefix: "/root/",
        critical_exact: true,
        critical_subtree: false,
        safe_toolchain_or_device_prefix: false,
    },
    FilesystemPathZoneRow {
        path: "/Volumes",
        subtree_prefix: "/Volumes/",
        critical_exact: true,
        critical_subtree: false,
        safe_toolchain_or_device_prefix: false,
    },
];

const REAL_TOP_LEVEL_ROOT_SEGMENT_TABLE: &[&str] = &[
    "Users",
    "home",
    "Volumes",
    "Applications",
    "Library",
    "etc",
    "var",
    "opt",
    "root",
];

const SHELL_COMMAND_WRAPPER_TABLE: &[&str] = &["sudo", "env", "command"];

const DEVNULL_REDIRECT_TOKENS: &[&str] = &["2>/dev/null", ">/dev/null", "2>&1"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ShellWriteBinaryRow {
    id: &'static str,
    binaries: &'static [&'static str],
    required_flag_substr: Option<&'static str>,
}

// @table:decisions object=ShellWriteBinary module=fs_sandbox
const SHELL_WRITE_BINARY_TABLE: &[ShellWriteBinaryRow] = &[
    ShellWriteBinaryRow {
        id: "direct_fs_mutators",
        binaries: &[
            "rm", "mv", "cp", "chmod", "chown", "chgrp", "touch", "mkdir", "rmdir", "tee", "dd",
            "truncate", "ln", "install", "unzip", "patch", "uci",
        ],
        required_flag_substr: None,
    },
    ShellWriteBinaryRow {
        id: "inplace_stream_editors",
        binaries: &["sed", "perl"],
        required_flag_substr: Some(" -i"),
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DestructiveDetector {
    PathDelete {
        short_r_flag: bool,
        long_recursive_flags: &'static [&'static str],
        slash_recursive_flag: Option<&'static str>,
        win_two_char_slash_flags: bool,
        explicit_slash_flags: &'static [&'static str],
    },
    FindDeleteOrExecRm,
    XargsExecBin(&'static str),
    SubcommandForceFlag {
        subcommand: &'static str,
        short_flag: char,
        long_flag: &'static str,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BulkTargetExtraction {
    NonFlagArgs {
        win_two_char_slash_flags: bool,
        explicit_slash_flags: &'static [&'static str],
    },
    LeadingNonFlagArgs,
    AlwaysWorkspaceInternal,
    StdinRequiresHuman,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DestructiveShellSignatureRow {
    id: &'static str,
    binaries: &'static [&'static str],
    detector: DestructiveDetector,
    allow_preset_target_exemption: bool,
    workspace_target_extraction: BulkTargetExtraction,
}

// @table:permissions object=DestructiveShellSignature module=fs_sandbox
const DESTRUCTIVE_SHELL_SIGNATURE_TABLE: &[DestructiveShellSignatureRow] = &[
    DestructiveShellSignatureRow {
        id: "posix_and_pwsh_rm",
        binaries: &["rm", "unlink", "remove-item", "ri"],
        detector: DestructiveDetector::PathDelete {
            short_r_flag: true,
            long_recursive_flags: &["--recursive", "-recurse"],
            slash_recursive_flag: None,
            win_two_char_slash_flags: false,
            explicit_slash_flags: &[],
        },
        allow_preset_target_exemption: true,
        workspace_target_extraction: BulkTargetExtraction::NonFlagArgs {
            win_two_char_slash_flags: false,
            explicit_slash_flags: &[],
        },
    },
    DestructiveShellSignatureRow {
        id: "win_del_erase",
        binaries: &["del", "erase"],
        detector: DestructiveDetector::PathDelete {
            short_r_flag: true,
            long_recursive_flags: &["--recursive", "-recurse"],
            slash_recursive_flag: Some("/s"),
            win_two_char_slash_flags: true,
            explicit_slash_flags: &[],
        },
        allow_preset_target_exemption: true,
        workspace_target_extraction: BulkTargetExtraction::NonFlagArgs {
            win_two_char_slash_flags: true,
            explicit_slash_flags: &[],
        },
    },
    DestructiveShellSignatureRow {
        id: "rmdir_recursive",
        binaries: &["rmdir", "rd"],
        detector: DestructiveDetector::PathDelete {
            short_r_flag: false,
            long_recursive_flags: &[],
            slash_recursive_flag: Some("/s"),
            win_two_char_slash_flags: false,
            explicit_slash_flags: &["/s", "/q"],
        },
        allow_preset_target_exemption: true,
        workspace_target_extraction: BulkTargetExtraction::NonFlagArgs {
            win_two_char_slash_flags: true,
            explicit_slash_flags: &["/s", "/q"],
        },
    },
    DestructiveShellSignatureRow {
        id: "find_delete_or_exec_rm",
        binaries: &["find"],
        detector: DestructiveDetector::FindDeleteOrExecRm,
        allow_preset_target_exemption: false,
        workspace_target_extraction: BulkTargetExtraction::LeadingNonFlagArgs,
    },
    DestructiveShellSignatureRow {
        id: "xargs_exec_rm",
        binaries: &["xargs"],
        detector: DestructiveDetector::XargsExecBin("rm"),
        allow_preset_target_exemption: false,
        workspace_target_extraction: BulkTargetExtraction::StdinRequiresHuman,
    },
    DestructiveShellSignatureRow {
        id: "git_clean_force",
        binaries: &["git"],
        detector: DestructiveDetector::SubcommandForceFlag {
            subcommand: "clean",
            short_flag: 'f',
            long_flag: "--force",
        },
        allow_preset_target_exemption: false,
        workspace_target_extraction: BulkTargetExtraction::AlwaysWorkspaceInternal,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceBoundaryVerdict {
    Allow,
    DenySensitiveOrOutside,
    DenyProtectedReadonly,
    DenyOutsideRestrictedScope,
    DenyReadonlyMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WorkspaceBoundaryFacts {
    is_unrestricted_mode: bool,
    is_sensitive_credential: bool,
    is_write: bool,
    in_readonly_protected_dir: bool,
    has_restricted_write_dirs: bool,
    in_restricted_write_dirs: bool,
    is_readonly_mode: bool,
    non_critical_writable_or_exempt: bool,
    in_writable_roots: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WorkspaceBoundaryRule {
    is_unrestricted_mode: Option<bool>,
    is_sensitive_credential: Option<bool>,
    is_write: Option<bool>,
    in_readonly_protected_dir: Option<bool>,
    has_restricted_write_dirs: Option<bool>,
    in_restricted_write_dirs: Option<bool>,
    is_readonly_mode: Option<bool>,
    non_critical_writable_or_exempt: Option<bool>,
    in_writable_roots: Option<bool>,
    verdict: WorkspaceBoundaryVerdict,
}

// @table:decisions object=WorkspaceBoundaryCheck module=fs_sandbox
const WORKSPACE_BOUNDARY_DECISION_TABLE: &[WorkspaceBoundaryRule] = &[
    // 1. Unrestricted mode bypasses all path checks.
    WorkspaceBoundaryRule {
        is_unrestricted_mode: Some(true),
        is_sensitive_credential: None,
        is_write: None,
        in_readonly_protected_dir: None,
        has_restricted_write_dirs: None,
        in_restricted_write_dirs: None,
        is_readonly_mode: None,
        non_critical_writable_or_exempt: None,
        in_writable_roots: None,
        verdict: WorkspaceBoundaryVerdict::Allow,
    },
    // 2. Sensitive credential paths (`.ssh`, `.aws`, `.gnupg`) are blocked for BOTH read and write.
    WorkspaceBoundaryRule {
        is_unrestricted_mode: Some(false),
        is_sensitive_credential: Some(true),
        is_write: None,
        in_readonly_protected_dir: None,
        has_restricted_write_dirs: None,
        in_restricted_write_dirs: None,
        is_readonly_mode: None,
        non_critical_writable_or_exempt: None,
        in_writable_roots: None,
        verdict: WorkspaceBoundaryVerdict::DenySensitiveOrOutside,
    },
    // 3. DSH policy: all non-sensitive read-only operations are allowed across the filesystem.
    WorkspaceBoundaryRule {
        is_unrestricted_mode: Some(false),
        is_sensitive_credential: Some(false),
        is_write: Some(false),
        in_readonly_protected_dir: None,
        has_restricted_write_dirs: None,
        in_restricted_write_dirs: None,
        is_readonly_mode: None,
        non_critical_writable_or_exempt: None,
        in_writable_roots: None,
        verdict: WorkspaceBoundaryVerdict::Allow,
    },
    // 4. Stage 4 hard write-scope isolation: protected governance/CI/fixture dirs are ALWAYS read-only.
    WorkspaceBoundaryRule {
        is_unrestricted_mode: Some(false),
        is_sensitive_credential: Some(false),
        is_write: Some(true),
        in_readonly_protected_dir: Some(true),
        has_restricted_write_dirs: None,
        in_restricted_write_dirs: None,
        is_readonly_mode: None,
        non_critical_writable_or_exempt: None,
        in_writable_roots: None,
        verdict: WorkspaceBoundaryVerdict::DenyProtectedReadonly,
    },
    // 5. Restricted write dirs configured and target is inside allowed write dirs -> Allow.
    WorkspaceBoundaryRule {
        is_unrestricted_mode: Some(false),
        is_sensitive_credential: Some(false),
        is_write: Some(true),
        in_readonly_protected_dir: Some(false),
        has_restricted_write_dirs: Some(true),
        in_restricted_write_dirs: Some(true),
        is_readonly_mode: None,
        non_critical_writable_or_exempt: None,
        in_writable_roots: None,
        verdict: WorkspaceBoundaryVerdict::Allow,
    },
    // 6. Restricted write dirs configured and target is outside allowed write dirs -> Deny.
    WorkspaceBoundaryRule {
        is_unrestricted_mode: Some(false),
        is_sensitive_credential: Some(false),
        is_write: Some(true),
        in_readonly_protected_dir: Some(false),
        has_restricted_write_dirs: Some(true),
        in_restricted_write_dirs: Some(false),
        is_readonly_mode: None,
        non_critical_writable_or_exempt: None,
        in_writable_roots: None,
        verdict: WorkspaceBoundaryVerdict::DenyOutsideRestrictedScope,
    },
    // 7. ReadOnly mode denies all writes even for prompt-exempt roles.
    WorkspaceBoundaryRule {
        is_unrestricted_mode: Some(false),
        is_sensitive_credential: Some(false),
        is_write: Some(true),
        in_readonly_protected_dir: Some(false),
        has_restricted_write_dirs: Some(false),
        in_restricted_write_dirs: None,
        is_readonly_mode: Some(true),
        non_critical_writable_or_exempt: None,
        in_writable_roots: None,
        verdict: WorkspaceBoundaryVerdict::DenyReadonlyMode,
    },
    // 8. Turbo mode (`non_critical_paths_writable`) or prompt-exempt roles allow non-sensitive writes.
    WorkspaceBoundaryRule {
        is_unrestricted_mode: Some(false),
        is_sensitive_credential: Some(false),
        is_write: Some(true),
        in_readonly_protected_dir: Some(false),
        has_restricted_write_dirs: Some(false),
        in_restricted_write_dirs: None,
        is_readonly_mode: Some(false),
        non_critical_writable_or_exempt: Some(true),
        in_writable_roots: None,
        verdict: WorkspaceBoundaryVerdict::Allow,
    },
    // 9. Target falls inside configured DSH writable roots -> Allow.
    WorkspaceBoundaryRule {
        is_unrestricted_mode: Some(false),
        is_sensitive_credential: Some(false),
        is_write: Some(true),
        in_readonly_protected_dir: Some(false),
        has_restricted_write_dirs: Some(false),
        in_restricted_write_dirs: None,
        is_readonly_mode: Some(false),
        non_critical_writable_or_exempt: Some(false),
        in_writable_roots: Some(true),
        verdict: WorkspaceBoundaryVerdict::Allow,
    },
    // 10. Default fail-closed -> outside workspace write requires approval.
    WorkspaceBoundaryRule {
        is_unrestricted_mode: Some(false),
        is_sensitive_credential: Some(false),
        is_write: Some(true),
        in_readonly_protected_dir: Some(false),
        has_restricted_write_dirs: Some(false),
        in_restricted_write_dirs: None,
        is_readonly_mode: Some(false),
        non_critical_writable_or_exempt: Some(false),
        in_writable_roots: Some(false),
        verdict: WorkspaceBoundaryVerdict::DenySensitiveOrOutside,
    },
];

fn evaluate_workspace_boundary_table(facts: WorkspaceBoundaryFacts) -> WorkspaceBoundaryVerdict {
    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    appsdk_table_engine::decide(&(WORKSPACE_BOUNDARY_DECISION_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; {
        m(r.is_unrestricted_mode, facts.is_unrestricted_mode)
            && m(r.is_sensitive_credential, facts.is_sensitive_credential)
            && m(r.is_write, facts.is_write)
            && m(r.in_readonly_protected_dir, facts.in_readonly_protected_dir)
            && m(r.has_restricted_write_dirs, facts.has_restricted_write_dirs)
            && m(r.in_restricted_write_dirs, facts.in_restricted_write_dirs)
            && m(r.is_readonly_mode, facts.is_readonly_mode)
            && m(
                r.non_critical_writable_or_exempt,
                facts.non_critical_writable_or_exempt,
            )
            && m(r.in_writable_roots, facts.in_writable_roots)
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .map(|r| r.verdict)
    .unwrap_or(WorkspaceBoundaryVerdict::DenySensitiveOrOutside)
}

// ---------------------------------------------------------------------------
// 2. Pure Path & Command Token Helpers Driven by Tables
// ---------------------------------------------------------------------------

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

pub(super) fn path_starts_with_root(target_canon: &Path, root_canon: &Path) -> bool {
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

fn has_parent_traversal_token(s: &str) -> bool {
    s == ".."
        || s.starts_with("../")
        || s.contains("/../")
        || s.ends_with("/..")
        || s.contains("\\..\\")
}

fn is_bare_home_token(s: &str) -> bool {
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

fn is_home_expression(s: &str) -> bool {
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

fn expand_home_token(raw: &str) -> String {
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

fn is_sensitive_credential_path(target_canon: &Path) -> bool {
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

fn resolve_relative_to_workspace(workspace_root: &Path, raw: &str) -> PathBuf {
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

fn strip_shell_command_wrappers<'a>(tokens: &'a [&'a str]) -> Option<(String, &'a [&'a str])> {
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

fn extract_non_flag_path_args<'a>(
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

fn lookup_destructive_signature(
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

fn matches_destructive_detector(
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
            let has_delete = args.iter().any(|tok| *tok == "-delete");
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

// ---------------------------------------------------------------------------
// 3. Sandbox Operators Consuming the Declarative Tables
// ---------------------------------------------------------------------------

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

pub(super) struct ResolvedWriteScope {
    pub restricted: Vec<PathBuf>,
    pub protected: Vec<PathBuf>,
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeatbeltDeviceWriteRule {
    pub matcher: SeatbeltPathMatcher,
    pub pattern: &'static str,
}

// @table:permissions object=SeatbeltDeviceWrite module=fs_sandbox
pub const SEATBELT_DEVICE_WRITE_RULE_TABLE: &[SeatbeltDeviceWriteRule] = &[
    SeatbeltDeviceWriteRule {
        matcher: SeatbeltPathMatcher::Literal,
        pattern: "/dev/null",
    },
    SeatbeltDeviceWriteRule {
        matcher: SeatbeltPathMatcher::Literal,
        pattern: "/dev/zero",
    },
    SeatbeltDeviceWriteRule {
        matcher: SeatbeltPathMatcher::Literal,
        pattern: "/dev/tty",
    },
    SeatbeltDeviceWriteRule {
        matcher: SeatbeltPathMatcher::Literal,
        pattern: "/dev/ptmx",
    },
    SeatbeltDeviceWriteRule {
        matcher: SeatbeltPathMatcher::Subpath,
        pattern: "/dev/fd",
    },
    SeatbeltDeviceWriteRule {
        matcher: SeatbeltPathMatcher::Regex,
        pattern: "^/dev/ttys[0-9]+",
    },
];

pub(super) fn resolve_write_scope(workspace_root: &Path, sandbox: &SandboxConfig) -> Result<ResolvedWriteScope, String> {
    fn resolve(root: &Path, raw: &str, protected: bool, aliases: &[PathBuf]) -> Result<PathBuf, String> {
        use std::path::Component;
        let root = fs::canonicalize(root).map_err(|e| format!("scope root {}: {e}", root.display()))?;
        let expanded = expand_home_token(raw.trim());
        let input = Path::new(&expanded);
        let mut current = if input.is_absolute() { PathBuf::new() } else { root.clone() };
        let mut missing = false;
        for part in input.components() {
            match part {
                Component::Prefix(prefix) => current.push(prefix.as_os_str()),
                Component::RootDir => current.push(part.as_os_str()),
                Component::CurDir => (),
                Component::ParentDir => {
                    if missing || !current.pop() { return Err(format!("scope traversal cannot be verified: {raw}")); }
                }
                Component::Normal(name) => {
                    current.push(name);
                    if missing { continue; }
                    match fs::symlink_metadata(&current) {
                        Ok(meta) if meta.file_type().is_symlink() => {
                            let resolved = fs::canonicalize(&current).map_err(|e| format!("scope {}: {e}", current.display()))?;
                            let is_root = resolved == root;
                            let is_root_ancestor = root.starts_with(&resolved) && resolved != root;
                            if !(is_root && !(protected && input.is_relative()) || is_root_ancestor || !protected && aliases.contains(&resolved)) {
                                return Err(format!("unverified scope symlink: {}", current.display()));
                            }
                            current = resolved;
                        }
                        Ok(_) => (),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => missing = true,
                        Err(e) => return Err(format!("scope {}: {e}", current.display())),
                    }
                }
            }
        }
        Ok(current)
    }
    let mut restricted = Vec::new();
    let mut unresolved = Vec::new();
    for raw in sandbox.restricted_write_dirs.iter().filter(|s| !s.trim().is_empty()) {
        match resolve(workspace_root, raw, false, &[]) {
            Ok(path) => { if !restricted.contains(&path) { restricted.push(path); } },
            Err(_) => unresolved.push(raw),
        }
    }
    for raw in unresolved {
        let path = resolve(workspace_root, raw, false, &restricted)?;
        if !restricted.contains(&path) { restricted.push(path); }
    }
    let protected = sandbox.readonly_protected_dirs.iter().filter(|s| !s.trim().is_empty())
        .map(|s| resolve(workspace_root, s, true, &[])).collect::<Result<Vec<_>, _>>()?;
    Ok(ResolvedWriteScope { restricted, protected })
}

fn push_unique_sb_path(paths: &mut Vec<PathBuf>, p: PathBuf) {
    if !paths.iter().any(|existing| existing == &p) {
        paths.push(p);
    }
}

fn collect_strict_ancestors(path: &Path, out: &mut Vec<PathBuf>) {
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
    let escape_str = |s: &str| -> String {
        s.replace('\\', "\\\\").replace('"', "\\\"")
    };

    let mut rules = String::from("(version 1)\n(allow default)\n");

    let emit_device_allows = |out: &mut String| {
        for dev in SEATBELT_DEVICE_WRITE_RULE_TABLE {
            match dev.matcher {
                SeatbeltPathMatcher::Literal => out.push_str(&format!(
                    "(allow file-write* (literal \"{}\"))\n",
                    escape_str(dev.pattern)
                )),
                SeatbeltPathMatcher::Subpath => out.push_str(&format!(
                    "(allow file-write* (subpath \"{}\"))\n",
                    escape_str(dev.pattern)
                )),
                SeatbeltPathMatcher::Regex => out.push_str(&format!(
                    "(allow file-write* (regex #\"{}\"))\n",
                    dev.pattern
                )),
            }
        }
    };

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

    // 4. Sensitive credential directories (`~/.ssh`, `~/.aws`, `~/.gnupg`) read + write kernel lock
    if policy.deny_sensitive_credentials_read_write {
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
                if policy.deny_ancestor_unlink_for_protected {
                    collect_strict_ancestors(cp, &mut ancestor_unlink_locks);
                }
            }
        }
    }

    // 5. Ancestor directory `file-write-unlink` locks prevent rename-based bypass of protected/credential paths
    for anc in &ancestor_unlink_locks {
        rules.push_str(&format!(
            "(deny file-write-unlink (require-all (vnode-type DIRECTORY) (literal \"{}\")))\n",
            escape_sb(anc)
        ));
    }

    // 6. Block destructive filesystem compression/extent fcntl commands
    if policy.deny_destructive_fcntl {
        rules.push_str("(deny system-fcntl (fcntl-command 80 110))\n");
    }

    Ok(rules)
}

/// Returns `true` when `cleaned` is a prefixed wildcard target strictly inside a system temp root
/// (`/tmp`, `/private/tmp`, or `std::env::temp_dir()`).
fn is_safe_temp_prefixed_wildcard_target(cleaned: &str, workspace_root: &Path) -> bool {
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
/// a system temp root (e.g. `/tmp/bug0002-*.log`).
fn is_safe_preset_cleanup_target(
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
    let effective = super::safety_guard::strip_heredoc_bodies(cmd);
    for raw_seg in effective.split(|c: char| matches!(c, ';' | '|' | '&' | '\n')) {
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

/// Enforces project workspace boundary for both file tools and shell commands,
/// driven strictly by `WORKSPACE_BOUNDARY_DECISION_TABLE`.
pub(crate) fn check_workspace_boundary(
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
    let is_sensitive = is_sensitive_credential_path(&target_canon);

    let scope = resolve_write_scope(workspace_root, sandbox)?;
    let matched_protected_root = if is_write && !is_sensitive {
        scope.protected.iter().find(|root| path_starts_with_root(&target_canon, root)).cloned()
    } else { None };
    let allowed_restricted_dirs = scope.restricted;
    let has_restricted_write_dirs = !sandbox.restricted_write_dirs.is_empty();
    let in_restricted_write_dirs = has_restricted_write_dirs
        && allowed_restricted_dirs
            .iter()
            .any(|root| path_starts_with_root(&target_canon, root));

    let non_critical_writable_or_exempt =
        crate::fsm::lookup_sandbox_mode_policy(sandbox.mode).non_critical_paths_writable
            || sandbox.workspace_path_prompt_exempt;
    let roots = if is_write
        && !is_sensitive
        && matched_protected_root.is_none()
        && !has_restricted_write_dirs
        && sandbox.mode != SandboxMode::ReadOnly
        && !non_critical_writable_or_exempt
    {
        writable_roots(workspace_root, sandbox)
    } else {
        Vec::new()
    };
    let in_writable_roots = roots
        .iter()
        .any(|root| path_starts_with_root(&target_canon, root));

    match evaluate_workspace_boundary_table(WorkspaceBoundaryFacts {
        is_unrestricted_mode: false,
        is_sensitive_credential: is_sensitive,
        is_write,
        in_readonly_protected_dir: matched_protected_root.is_some(),
        has_restricted_write_dirs,
        in_restricted_write_dirs,
        is_readonly_mode: sandbox.mode == SandboxMode::ReadOnly,
        non_critical_writable_or_exempt,
        in_writable_roots,
    }) {
        WorkspaceBoundaryVerdict::Allow => Ok(joined),
        WorkspaceBoundaryVerdict::DenyProtectedReadonly => Err(format!(
            "sandbox: write denied to protected read-only path: {} (protected root: {})",
            joined.display(),
            matched_protected_root
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        )),
        WorkspaceBoundaryVerdict::DenyOutsideRestrictedScope => {
            let display_dirs = allowed_restricted_dirs
                .iter()
                .map(|r| r.display().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            Err(format!(
                "sandbox: write denied outside restricted write scope: {} (allowed write dirs: [{}])",
                joined.display(),
                display_dirs
            ))
        }
        WorkspaceBoundaryVerdict::DenyReadonlyMode => Err(format!(
            "sandbox: path outside workspace (approval required): {}\nWritable roots: [(none — read-only mode)]. Read-only mode denies all writes.",
            joined.display()
        )),
        WorkspaceBoundaryVerdict::DenySensitiveOrOutside => {
            if is_sensitive {
                return Err(format!(
                    "sandbox: path outside workspace (approval required): {}",
                    joined.display()
                ));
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
    }
}

fn is_system_toolchain_or_device_path(p: &str) -> bool {
    appsdk_table_engine::decide(&(FILESYSTEM_PATH_ZONE_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let row = *__r; {
        row.safe_toolchain_or_device_prefix && p.starts_with(row.subtree_prefix)
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .is_some()
}

fn shell_command_may_write(cmd: &str) -> bool {
    let effective = super::safety_guard::strip_heredoc_bodies(cmd);
    let mut without_devnull = effective.clone();
    for tok in DEVNULL_REDIRECT_TOKENS {
        without_devnull = without_devnull.replace(tok, "");
    }
    if without_devnull.contains('>') {
        return true;
    }
    for seg in effective.split(|c: char| matches!(c, ';' | '|' | '&' | '\n')) {
        let tokens: Vec<&str> = seg.split_whitespace().collect();
        let Some((bin, _)) = strip_shell_command_wrappers(&tokens) else {
            continue;
        };
        let is_write = appsdk_table_engine::decide(&(SHELL_WRITE_BINARY_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let row = *__r; {
            row.binaries.contains(&bin.as_str())
                && row
                    .required_flag_substr
                    .map_or(true, |flag| seg.contains(flag))
        } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
        .is_some();
        if is_write {
            return true;
        }
    }
    false
}

/// A sandbox refusal: the single message shown to the model plus, when the refusal is about a
/// capability rather than a path, the capability the guard refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellGuardRejection {
    pub message: String,
    pub capability: Option<ha_types::BlockedCapability>,
}

impl ShellGuardRejection {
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
/// (never `.git`, never `..`, never `$HOME`/external/root/drive paths), driven by the same
/// `DESTRUCTIVE_SHELL_SIGNATURE_TABLE` row that detected it.
fn is_workspace_internal_bulk_delete(seg: &str, workspace_root: &Path) -> bool {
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

fn bulk_delete_targets_critical_path(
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

/// Extracts ONLY a clean, valid absolute filesystem path token after a sandbox outside-workspace
/// marker, stripping trailing prose, quotes, parentheses, and CJK/ASCII punctuation (BUG-0100).
pub fn extract_outside_workspace_path(reason: &str) -> Option<String> {
    for marker in [
        "sandbox: path outside workspace (approval required): ",
        "sandbox: path outside workspace: ",
    ] {
        if let Some(idx) = reason.find(marker) {
            let rest = reason[idx + marker.len()..].trim_start();
            let trimmed_lead = rest.trim_start_matches(|c: char| {
                matches!(c, '`' | '\'' | '"' | '“' | '‘' | '「' | '(' | '[')
            });
            let token: String = trimmed_lead
                .chars()
                .take_while(|c| {
                    !c.is_whitespace()
                        && !matches!(
                            c,
                            '`' | '\''
                                | '"'
                                | '”'
                                | '’'
                                | '」'
                                | ','
                                | ';'
                                | '，'
                                | '。'
                                | '；'
                                | '、'
                                | '('
                                | ')'
                                | '（'
                                | '）'
                                | '['
                                | ']'
                                | '<'
                                | '>'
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

fn path_mtime_nanos(p: &Path) -> Option<u128> {
    fs::metadata(p)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
}

/// Discovers all registered linked Git worktree roots belonging to `ws_root` by reading
/// `<git_common_dir>/worktrees/*/gitdir` directly, memoized by `(.git mtime, worktrees mtime)`.
pub fn discover_linked_git_worktree_roots(ws_root: &Path) -> Vec<String> {
    type WorktreeCacheEntry = (Option<u128>, Option<u128>, Vec<String>);
    static WORKTREE_CACHE: std::sync::OnceLock<
        std::sync::RwLock<std::collections::HashMap<PathBuf, WorktreeCacheEntry>>,
    > = std::sync::OnceLock::new();

    let dot_git = ws_root.join(".git");
    let dot_git_meta = fs::metadata(&dot_git).ok();
    let Some(ref meta) = dot_git_meta else {
        return Vec::new();
    };
    let dot_git_mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos());

    if meta.is_dir() {
        let worktrees_mtime = path_mtime_nanos(&dot_git.join("worktrees"));
        let cache = WORKTREE_CACHE.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()));
        if let Ok(guard) = cache.read() {
            if let Some((m1, m2, cached)) = guard.get(ws_root) {
                if *m1 == dot_git_mtime && *m2 == worktrees_mtime {
                    return cached.clone();
                }
            }
        }
    }

    let mut out: Vec<String> = Vec::new();
    let git_common_dir = if meta.is_dir() {
        dot_git
    } else if meta.is_file() {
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
    let worktrees_mtime = path_mtime_nanos(&worktrees_dir);
    if meta.is_file() {
        let cache = WORKTREE_CACHE.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()));
        if let Ok(guard) = cache.read() {
            if let Some((m1, m2, cached)) = guard.get(ws_root) {
                if *m1 == dot_git_mtime && *m2 == worktrees_mtime {
                    return cached.clone();
                }
            }
        }
    }
    if let Ok(entries) = fs::read_dir(&worktrees_dir) {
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
    }
    let cache = WORKTREE_CACHE.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()));
    if let Ok(mut guard) = cache.write() {
        guard.insert(ws_root.to_path_buf(), (dot_git_mtime, worktrees_mtime, out.clone()));
    }
    out
}

/// Builds a concise line-level diff (`+line` / `-line`) trimming common prefix and suffix lines.
pub fn build_line_diff(path: &str, before: &str, after: &str) -> FileChangeRecord {
    super::shell_snapshot::byte_record(path, Some(before.as_bytes()), Some(after.as_bytes()))
}

pub(super) fn text_diff(path: &str, before: &str, after: &str) -> FileChangeRecord {
    let old_lines: Vec<&str> = if before.is_empty() {
        Vec::new()
    } else {
        before.lines().collect()
    };
    let new_lines: Vec<&str> = if after.is_empty() {
        Vec::new()
    } else {
        after.lines().collect()
    };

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
        byte_evidence: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{run_tool_operator_with_cancel, ToolContext};
    use ha_types::ToolCall;
    use serde_json::Value;
    use std::collections::{BTreeMap, HashSet};
    use std::time::Duration;
    use tokio::sync::watch;

    #[test]
    fn sandbox_tables_are_well_formed_unique_and_exhaustive() {
        let mut seen_zones = HashSet::new();
        for row in FILESYSTEM_PATH_ZONE_TABLE {
            assert!(
                seen_zones.insert(row.path),
                "duplicate path `{}` in FILESYSTEM_PATH_ZONE_TABLE",
                row.path
            );
            assert!(
                row.subtree_prefix.ends_with('/'),
                "subtree_prefix `{}` must end with `/`",
                row.subtree_prefix
            );
        }

        let mut seen_destructive_bins = HashSet::new();
        for row in DESTRUCTIVE_SHELL_SIGNATURE_TABLE {
            for &bin in row.binaries {
                assert!(
                    seen_destructive_bins.insert(bin),
                    "duplicate destructive binary `{bin}` in DESTRUCTIVE_SHELL_SIGNATURE_TABLE"
                );
            }
        }

        // Exhaustively verify WORKSPACE_BOUNDARY_DECISION_TABLE covers all 2^9 = 512 boolean combinations
        // without falling through unexpectedly, and enforces key security invariants.
        for mask in 0u16..512 {
            let b = |bit: u16| (mask & (1 << bit)) != 0;
            let facts = WorkspaceBoundaryFacts {
                is_unrestricted_mode: b(0),
                is_sensitive_credential: b(1),
                is_write: b(2),
                in_readonly_protected_dir: b(3),
                has_restricted_write_dirs: b(4),
                in_restricted_write_dirs: b(5),
                is_readonly_mode: b(6),
                non_critical_writable_or_exempt: b(7),
                in_writable_roots: b(8),
            };
            let verdict = evaluate_workspace_boundary_table(facts);
            if facts.is_unrestricted_mode {
                assert_eq!(verdict, WorkspaceBoundaryVerdict::Allow);
            } else if facts.is_sensitive_credential {
                assert_eq!(verdict, WorkspaceBoundaryVerdict::DenySensitiveOrOutside);
            } else if !facts.is_write {
                assert_eq!(verdict, WorkspaceBoundaryVerdict::Allow);
            } else if facts.in_readonly_protected_dir {
                assert_eq!(verdict, WorkspaceBoundaryVerdict::DenyProtectedReadonly);
            }
        }
    }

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
            is_runtime_data_root: false,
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
        };

        assert!(check_shell_command_workspace_paths(
            "cat /etc/router_patrol.sh && ls -la /Users/fanzhang/Documents/github/ 2>/dev/null",
            ws,
            &sb,
        )
        .is_ok());
        assert!(check_workspace_boundary(ws, "/etc/router_patrol.sh", &sb, false).is_ok());

        assert!(check_shell_command_workspace_paths(
            "echo hi > ~/.my-app-config/settings.json && curl -s https://example.com/a/b >/tmp/out.txt",
            ws,
            &sb,
        )
        .is_ok());
        let tmp_file = std::env::temp_dir().join("ha-dsh-sandbox-check.txt");
        assert!(check_workspace_boundary(ws, &tmp_file.display().to_string(), &sb, true).is_ok());

        assert!(check_shell_command_workspace_paths("rm /tmp/single-temp.txt", ws, &sb).is_ok());
        assert!(check_shell_command_workspace_paths(
            "rm -rf /tmp/rc-review-t10-with-changes",
            ws,
            &sb,
        )
        .is_ok());
        assert!(check_shell_command_workspace_paths("rm -rf ./target/review-tmp", ws, &sb).is_ok());
        assert!(check_shell_command_workspace_paths("rm /tmp/a.txt /tmp/b.txt", ws, &sb).is_ok());

        assert!(
            check_shell_command_workspace_paths(
                "rm -f ~/playground/novelmobile/daemon-state/daemon.lock ~/playground/novelmobile/daemon-state/daemon.pid",
                ws,
                &sb
            )
            .is_ok(),
            "concrete non-wildcard cleanup inside ~/playground should be auto-allowed"
        );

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

        for bulk_cmd in [
            "rm -rf ~/.my-app-config",
            "rm -rf /tmp",
            "rm -rf /tmp/*",
            "rm -rf .git",
            "Remove-Item -Recurse C:\\Users\\demo\\tmp",
            "del /s C:\\Users\\demo\\tmp",
            "rd /s C:\\Users\\demo\\tmp",
            "ls | xargs rm -f",
        ] {
            let berr = check_shell_command_workspace_paths(bulk_cmd, ws, &sb).unwrap_err();
            assert!(
                berr.message
                    .starts_with("sandbox: bulk delete requires prior permission approval:"),
                "expected bulk-delete block for `{bulk_cmd}`, got: {}",
                berr.message
            );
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

        assert!(check_shell_command_workspace_paths("cat ~/.ssh/id_rsa", ws, &sb).is_err());
        assert!(check_shell_command_workspace_paths("echo x > ~/.ssh/authorized_keys", ws, &sb).is_err());

        let turbo_sb = SandboxConfig::default();
        assert!(check_shell_command_workspace_paths(
            "echo hi > /opt/custom-service/out.txt",
            ws,
            &turbo_sb,
        )
        .is_ok());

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

        let cmd_non_crit = format!("rm -rf {}/cache", non_critical.display());
        assert!(check_shell_command_workspace_paths(&cmd_non_crit, &ws, &sb).is_ok());
        assert!(check_shell_command_workspace_paths("rm /System/Library/test-single.txt", &ws, &sb).is_ok());
        assert!(check_shell_command_workspace_paths("rm -rf ~/.ssh/*", &ws, &sb).is_err());
        assert!(check_shell_command_workspace_paths("rm -rf /System/Library", &ws, &sb).is_err());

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

        assert!(check_workspace_boundary(&ws, "src/main.rs", &sb, true).is_ok());
        assert!(check_workspace_boundary(&ws, "/opt/custom/out.txt", &sb, true).is_err());

        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn explicit_agent_path_exemption_preserves_turbo_safety_guards_ssh_locks_and_readonly_mode() {
        let ws = std::env::temp_dir().join(format!("ha-exp-turbo-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&ws).unwrap();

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

    #[test]
    fn seatbelt_profile_policy_and_device_tables_are_complete_and_emit_expected_layers() {
        for mode in [
            SeatbeltProfileMode::RestrictedWriteAllowlist,
            SeatbeltProfileMode::WorkspaceWriteAllowlist,
            SeatbeltProfileMode::LocksOnly,
        ] {
            let policy = lookup_seatbelt_profile_policy(mode)
                .expect("every SeatbeltProfileMode must map to a unique rule");
            assert!(policy.deny_write_locked_dirs);
            assert!(policy.deny_readonly_protected_dirs);
            assert!(policy.deny_sensitive_credentials_read_write);
            assert!(policy.deny_ancestor_unlink_for_protected);
            assert!(policy.deny_destructive_fcntl);
        }
        assert!(!SEATBELT_DEVICE_WRITE_RULE_TABLE.is_empty());

        let ws = std::env::temp_dir().join(format!(
            "ha-sb-profile-unit-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let prot = ws.join("parent/protected");
        fs::create_dir_all(&prot).unwrap();
        let sb = SandboxConfig {
            mode: SandboxMode::WorkspaceWrite,
            readonly_protected_dirs: vec!["parent/protected".into()],
            ..SandboxConfig::default()
        };

        let profile =
            build_macos_seatbelt_profile(&ws, &sb, SeatbeltProfileMode::WorkspaceWriteAllowlist)
                .unwrap();
        assert!(profile.contains("(deny file-write*)"));
        assert!(profile.contains("(allow file-write* (literal \"/dev/null\"))"));
        assert!(profile.contains("(allow file-write* (regex #\"^/dev/ttys[0-9]+\"))"));
        assert!(profile.contains("(deny file-write* (literal \"/etc\") (subpath \"/etc\"))"));
        assert!(profile.contains("(deny system-fcntl (fcntl-command 80 110))"));
        assert!(profile.contains("(deny file-write-unlink (require-all (vnode-type DIRECTORY)"));

        let cred_read_idx = profile
            .rfind("(deny file-read*")
            .expect("credential file-read deny must be emitted");
        let allow_ws_idx = profile
            .find(&format!("(subpath \"{}\")", canonicalize_or_normalize(&ws).display()))
            .expect("workspace allowlist must be emitted");
        assert!(
            cred_read_idx > allow_ws_idx,
            "credential deny rules must be emitted after workspace/HOME allow rules for last-match-wins"
        );

        let locks_only =
            build_macos_seatbelt_profile(&ws, &sb, SeatbeltProfileMode::LocksOnly).unwrap();
        assert!(!locks_only.contains("\n(deny file-write*)\n"));
        assert!(locks_only.contains("(deny file-read*"));
        assert!(locks_only.contains("(deny system-fcntl (fcntl-command 80 110))"));

        let _ = fs::remove_dir_all(&ws);
    }
}
