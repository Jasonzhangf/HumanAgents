use super::*;

// ---------------------------------------------------------------------------
// 1. Declarative Tables for Filesystem Sandbox & Destructive Shell Signatures
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HomeTokenRule {
    pub(crate) token: &'static str,
    pub(crate) trailing_sep: Option<char>,
    pub(crate) case_insensitive: bool,
}

// @table:protocols object=HomeTokenPrefix module=fs_sandbox
pub(crate) const HOME_TOKEN_RULE_TABLE: &[HomeTokenRule] = &[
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

pub(crate) const SENSITIVE_CREDENTIAL_DIR_TABLE: &[&str] = &[".ssh", ".aws", ".gnupg"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FilesystemPathZoneRow {
    pub(crate) path: &'static str,
    pub(crate) subtree_prefix: &'static str,
    pub(crate) critical_exact: bool,
    pub(crate) critical_subtree: bool,
    pub(crate) safe_toolchain_or_device_prefix: bool,
}

// @table:permissions object=FilesystemPathZone module=fs_sandbox
pub(crate) const FILESYSTEM_PATH_ZONE_TABLE: &[FilesystemPathZoneRow] = &[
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

pub(crate) const REAL_TOP_LEVEL_ROOT_SEGMENT_TABLE: &[&str] = &[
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

pub(crate) const SHELL_COMMAND_WRAPPER_TABLE: &[&str] = &["sudo", "env", "command"];

pub(crate) const DEVNULL_REDIRECT_TOKENS: &[&str] = &["2>/dev/null", ">/dev/null", "2>&1"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShellWriteBinaryRow {
    pub(crate) id: &'static str,
    pub(crate) binaries: &'static [&'static str],
    pub(crate) required_flag_substr: Option<&'static str>,
}

// @table:decisions object=ShellWriteBinary module=fs_sandbox
pub(crate) const SHELL_WRITE_BINARY_TABLE: &[ShellWriteBinaryRow] = &[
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
pub(crate) enum DestructiveDetector {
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
pub(crate) enum BulkTargetExtraction {
    NonFlagArgs {
        win_two_char_slash_flags: bool,
        explicit_slash_flags: &'static [&'static str],
    },
    LeadingNonFlagArgs,
    AlwaysWorkspaceInternal,
    StdinRequiresHuman,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DestructiveShellSignatureRow {
    pub(crate) id: &'static str,
    pub(crate) binaries: &'static [&'static str],
    pub(crate) detector: DestructiveDetector,
    pub(crate) allow_preset_target_exemption: bool,
    pub(crate) workspace_target_extraction: BulkTargetExtraction,
}

// @table:permissions object=DestructiveShellSignature module=fs_sandbox
pub(crate) const DESTRUCTIVE_SHELL_SIGNATURE_TABLE: &[DestructiveShellSignatureRow] = &[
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
pub(crate) enum WorkspaceBoundaryVerdict {
    Allow,
    DenySensitiveOrOutside,
    DenyProtectedReadonly,
    DenyOutsideRestrictedScope,
    DenyReadonlyMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WorkspaceBoundaryFacts {
    pub(crate) is_unrestricted_mode: bool,
    pub(crate) is_sensitive_credential: bool,
    pub(crate) is_write: bool,
    pub(crate) in_readonly_protected_dir: bool,
    pub(crate) has_restricted_write_dirs: bool,
    pub(crate) in_restricted_write_dirs: bool,
    pub(crate) is_readonly_mode: bool,
    pub(crate) non_critical_writable_or_exempt: bool,
    pub(crate) in_writable_roots: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WorkspaceBoundaryRule {
    pub(crate) is_unrestricted_mode: Option<bool>,
    pub(crate) is_sensitive_credential: Option<bool>,
    pub(crate) is_write: Option<bool>,
    pub(crate) in_readonly_protected_dir: Option<bool>,
    pub(crate) has_restricted_write_dirs: Option<bool>,
    pub(crate) in_restricted_write_dirs: Option<bool>,
    pub(crate) is_readonly_mode: Option<bool>,
    pub(crate) non_critical_writable_or_exempt: Option<bool>,
    pub(crate) in_writable_roots: Option<bool>,
    pub(crate) verdict: WorkspaceBoundaryVerdict,
}

// @table:decisions object=WorkspaceBoundaryCheck module=fs_sandbox
pub(crate) const WORKSPACE_BOUNDARY_DECISION_TABLE: &[WorkspaceBoundaryRule] = &[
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

pub(crate) fn evaluate_workspace_boundary_table(facts: WorkspaceBoundaryFacts) -> WorkspaceBoundaryVerdict {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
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
