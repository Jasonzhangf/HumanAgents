//! Pure zero-IO Android storage read/write PDP policy operator.
//!
//! Implements Section 4 of `docs/architecture/android-dual-mode-mobile-architecture.md`:
//! - `<data_root>/**` (app private workspace & WAL): Read/Write always allowed.
//! - `/storage/emulated/0/Android/data/**` & `/storage/emulated/0/Android/obb/**`: Denied unless `root_enabled == true`.
//! - `/storage/emulated/0/**`: Read-Only by default; Read/Write only when canonical path matches user-authorized `writable_allowlist` (or when `external_read_only_by_default == false`).
//! - Path traversal (`..`) or symlink escaping allowlist / managed boundary: Denied (Fail-Closed).

use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

pub const ANDROID_STORAGE_POLICY_FILENAME: &str = "android-storage-policy.json";
pub const ANDROID_EXTERNAL_STORAGE_ROOT: &str = "/storage/emulated/0";
pub const ANDROID_APP_DATA_ROOT: &str = "/storage/emulated/0/Android/data";
pub const ANDROID_APP_OBB_ROOT: &str = "/storage/emulated/0/Android/obb";
pub const ANDROID_DEFAULT_DOCUMENTS_DIR: &str = "/storage/emulated/0/Documents/HumanAgent";
pub const ANDROID_DEFAULT_DOWNLOADS_DIR: &str = "/storage/emulated/0/Download/HumanAgent";
pub const ANDROID_DEFAULT_PICTURES_DIR: &str = "/storage/emulated/0/Pictures/HumanAgent";
pub const ANDROID_DEFAULT_WRITABLE_ALLOWLIST: &[&str] = &[
    ANDROID_DEFAULT_DOCUMENTS_DIR,
    ANDROID_DEFAULT_DOWNLOADS_DIR,
    ANDROID_DEFAULT_PICTURES_DIR,
];
pub const ANDROID_TMP_MAX_AGE_SECS: u64 = 24 * 3600;
pub const ANDROID_TMP_MAX_BYTES: u64 = 256 * 1024 * 1024;
pub const PROOT_SANDBOX_STATE_FILENAME: &str = "proot-sandbox.json";
pub const PROOT_WRAPPER_REL_PATH: &str = "bin/proot-sh";
pub const PROOT_ROOTFS_REL_PATH: &str = "proot/rootfs";
pub const PROOT_BIN_REL_PATH: &str = "proot/bin/proot";

const ANDROID_EXTERNAL_ALIASES: &[&str] = &["/sdcard", "/storage/self/primary"];

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StorageAccessKind {
    Read,
    Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoragePathClass {
    PrivateWorkspace,
    RestrictedAndroidData,
    ExternalStorage,
    OutsideManagedRoots,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StorageDecision {
    Allow,
    Deny { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidMountedFolder {
    pub alias: String,
    pub host_path: String,
    #[serde(default = "default_true")]
    pub read_only: bool,
    #[serde(default)]
    pub tree_uri: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidStoragePolicyConfig {
    #[serde(
        default = "default_true",
        alias = "readOnlyByDefault",
        alias = "externalReadOnly"
    )]
    pub external_read_only_by_default: bool,
    #[serde(default)]
    pub root_enabled: bool,
    #[serde(default, alias = "writableDirs")]
    pub writable_allowlist: Vec<String>,
    #[serde(default)]
    pub mounted_folders: Vec<AndroidMountedFolder>,
}

impl Default for AndroidStoragePolicyConfig {
    fn default() -> Self {
        Self {
            external_read_only_by_default: true,
            root_enabled: false,
            writable_allowlist: ANDROID_DEFAULT_WRITABLE_ALLOWLIST
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            mounted_folders: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AndroidStoragePolicyRow {
    pub has_traversal: Option<bool>,
    pub symlink_escapes: Option<bool>,
    pub path_class: Option<StoragePathClass>,
    pub access: Option<StorageAccessKind>,
    pub root_enabled: Option<bool>,
    pub external_read_only_by_default: Option<bool>,
    pub in_writable_allowlist: Option<bool>,
    pub allowed: bool,
    pub reason: &'static str,
}

// @table:decisions object=AndroidStoragePolicy module=android_storage_policy_op
pub const ANDROID_STORAGE_POLICY_TABLE: &[AndroidStoragePolicyRow] = &[
    AndroidStoragePolicyRow {
        has_traversal: Some(true),
        symlink_escapes: None,
        path_class: None,
        access: None,
        root_enabled: None,
        external_read_only_by_default: None,
        in_writable_allowlist: None,
        allowed: false,
        reason: "path_traversal_denied",
    },
    AndroidStoragePolicyRow {
        has_traversal: Some(false),
        symlink_escapes: Some(true),
        path_class: None,
        access: None,
        root_enabled: None,
        external_read_only_by_default: None,
        in_writable_allowlist: None,
        allowed: false,
        reason: "symlink_escape_denied",
    },
    AndroidStoragePolicyRow {
        has_traversal: Some(false),
        symlink_escapes: Some(false),
        path_class: Some(StoragePathClass::PrivateWorkspace),
        access: None,
        root_enabled: None,
        external_read_only_by_default: None,
        in_writable_allowlist: None,
        allowed: true,
        reason: "private_workspace_rw",
    },
    AndroidStoragePolicyRow {
        has_traversal: Some(false),
        symlink_escapes: Some(false),
        path_class: Some(StoragePathClass::RestrictedAndroidData),
        access: None,
        root_enabled: Some(true),
        external_read_only_by_default: None,
        in_writable_allowlist: None,
        allowed: true,
        reason: "restricted_android_data_root_allowed",
    },
    AndroidStoragePolicyRow {
        has_traversal: Some(false),
        symlink_escapes: Some(false),
        path_class: Some(StoragePathClass::RestrictedAndroidData),
        access: None,
        root_enabled: Some(false),
        external_read_only_by_default: None,
        in_writable_allowlist: None,
        allowed: false,
        reason: "restricted_android_data_denied",
    },
    AndroidStoragePolicyRow {
        has_traversal: Some(false),
        symlink_escapes: Some(false),
        path_class: Some(StoragePathClass::ExternalStorage),
        access: Some(StorageAccessKind::Read),
        root_enabled: None,
        external_read_only_by_default: None,
        in_writable_allowlist: None,
        allowed: true,
        reason: "external_storage_read_allowed",
    },
    AndroidStoragePolicyRow {
        has_traversal: Some(false),
        symlink_escapes: Some(false),
        path_class: Some(StoragePathClass::ExternalStorage),
        access: Some(StorageAccessKind::Write),
        root_enabled: None,
        external_read_only_by_default: None,
        in_writable_allowlist: Some(true),
        allowed: true,
        reason: "external_storage_allowlisted_write",
    },
    AndroidStoragePolicyRow {
        has_traversal: Some(false),
        symlink_escapes: Some(false),
        path_class: Some(StoragePathClass::ExternalStorage),
        access: Some(StorageAccessKind::Write),
        root_enabled: None,
        external_read_only_by_default: Some(true),
        in_writable_allowlist: Some(false),
        allowed: false,
        reason: "external_storage_read_only",
    },
    AndroidStoragePolicyRow {
        has_traversal: Some(false),
        symlink_escapes: Some(false),
        path_class: Some(StoragePathClass::ExternalStorage),
        access: Some(StorageAccessKind::Write),
        root_enabled: None,
        external_read_only_by_default: Some(false),
        in_writable_allowlist: Some(false),
        allowed: true,
        reason: "external_storage_write_policy_open",
    },
    AndroidStoragePolicyRow {
        has_traversal: Some(false),
        symlink_escapes: Some(false),
        path_class: Some(StoragePathClass::OutsideManagedRoots),
        access: None,
        root_enabled: None,
        external_read_only_by_default: None,
        in_writable_allowlist: None,
        allowed: true,
        reason: "outside_managed_roots",
    },
];

fn has_parent_traversal(path: &Path) -> bool {
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return true;
    }
    let raw = path.to_string_lossy();
    raw == ".."
        || raw.starts_with("../")
        || raw.contains("/../")
        || raw.ends_with("/..")
        || raw.contains("\\..\\")
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn normalize_android_alias(path: &Path) -> PathBuf {
    let norm = normalize_lexical(path);
    for alias in ANDROID_EXTERNAL_ALIASES {
        let alias_path = Path::new(alias);
        if let Ok(rest) = norm.strip_prefix(alias_path) {
            return Path::new(ANDROID_EXTERNAL_STORAGE_ROOT).join(rest);
        }
    }
    norm
}

fn classify_path(data_root_norm: &Path, target: &Path) -> StoragePathClass {
    if target.starts_with(data_root_norm) {
        return StoragePathClass::PrivateWorkspace;
    }
    if target.starts_with(ANDROID_APP_DATA_ROOT) || target.starts_with(ANDROID_APP_OBB_ROOT) {
        return StoragePathClass::RestrictedAndroidData;
    }
    if target.starts_with(ANDROID_EXTERNAL_STORAGE_ROOT) {
        return StoragePathClass::ExternalStorage;
    }
    StoragePathClass::OutsideManagedRoots
}

// @table:protocols object=ReservedMountAlias module=android_storage_policy_op dir=alias protocol=reserved-mount-alias
const RESERVED_MOUNT_ALIAS_TABLE: &[(&str, bool)] = &[
    (".", true),
    ("..", true),
];

fn is_valid_mount_alias(alias: &str) -> bool {
    let trimmed = alias.trim();
    let reserved = appsdk_table_engine::find_rule(RESERVED_MOUNT_ALIAS_TABLE, |row| {
        row.0 == trimmed
    })
    .expect("RESERVED_MOUNT_ALIAS_TABLE aliases must be unique")
    .is_some_and(|row| row.1);
    if trimmed.is_empty() || reserved || trimmed.len() > 64 {
        return false;
    }
    trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
}

fn matches_allowlist(target: &Path, allowlist: &[String]) -> bool {
    allowlist.iter().any(|raw| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return false;
        }
        let p = Path::new(trimmed);
        if !p.is_absolute() || has_parent_traversal(p) {
            return false;
        }
        let entry = normalize_android_alias(p);
        target.starts_with(&entry)
    })
}

fn matches_writable_policy(target: &Path, policy: &AndroidStoragePolicyConfig) -> bool {
    if matches_allowlist(target, &policy.writable_allowlist) {
        return true;
    }
    policy.mounted_folders.iter().any(|m| {
        if m.read_only {
            return false;
        }
        let trimmed = m.host_path.trim();
        if trimmed.is_empty() {
            return false;
        }
        let p = Path::new(trimmed);
        if !p.is_absolute() || has_parent_traversal(p) {
            return false;
        }
        target.starts_with(normalize_android_alias(p))
    })
}

/// Validates and normalizes an `AndroidStoragePolicyConfig` before persistence.
/// Rejects empty, relative, or traversal-containing allowlist / mount entries (Fail-Closed).
pub fn validate_android_storage_policy_config(
    cfg: &AndroidStoragePolicyConfig,
) -> Result<AndroidStoragePolicyConfig, String> {
    let mut normalized = Vec::with_capacity(cfg.writable_allowlist.len());
    for raw in &cfg.writable_allowlist {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("writableAllowlist entries must not be empty".to_string());
        }
        let p = Path::new(trimmed);
        if !p.is_absolute() {
            return Err(format!(
                "writableAllowlist entry must be an absolute path: {trimmed}"
            ));
        }
        if has_parent_traversal(p) {
            return Err(format!(
                "writableAllowlist entry must not contain '..' traversal: {trimmed}"
            ));
        }
        let canon = normalize_android_alias(p);
        if !cfg.root_enabled
            && (canon.starts_with(ANDROID_APP_DATA_ROOT) || canon.starts_with(ANDROID_APP_OBB_ROOT))
        {
            return Err(format!(
                "writableAllowlist entry under Android/data or Android/obb requires rootEnabled: {trimmed}"
            ));
        }
        let s = canon.to_string_lossy().into_owned();
        if !normalized.contains(&s) {
            normalized.push(s);
        }
    }

    let mut normalized_mounts = Vec::with_capacity(cfg.mounted_folders.len());
    let mut seen_aliases = Vec::<String>::new();
    for entry in &cfg.mounted_folders {
        let alias = entry.alias.trim();
        if !is_valid_mount_alias(alias) {
            return Err(format!(
                "mountedFolders alias must match [A-Za-z0-9._-] (1..=64, no '..'): {alias}"
            ));
        }
        if seen_aliases.iter().any(|a| a.eq_ignore_ascii_case(alias)) {
            return Err(format!("duplicate mountedFolders alias: {alias}"));
        }
        let host_raw = entry.host_path.trim();
        if host_raw.is_empty() {
            return Err(format!("mountedFolders hostPath must not be empty for alias: {alias}"));
        }
        let p = Path::new(host_raw);
        if !p.is_absolute() {
            return Err(format!(
                "mountedFolders hostPath must be absolute for alias {alias}: {host_raw}"
            ));
        }
        if has_parent_traversal(p) {
            return Err(format!(
                "mountedFolders hostPath must not contain '..' for alias {alias}: {host_raw}"
            ));
        }
        let canon = normalize_android_alias(p);
        if canon == Path::new(ANDROID_EXTERNAL_STORAGE_ROOT)
            || !canon.starts_with(ANDROID_EXTERNAL_STORAGE_ROOT)
        {
            return Err(format!(
                "mountedFolders hostPath must be a subdirectory under {ANDROID_EXTERNAL_STORAGE_ROOT}: {host_raw}"
            ));
        }
        if !cfg.root_enabled
            && (canon.starts_with(ANDROID_APP_DATA_ROOT) || canon.starts_with(ANDROID_APP_OBB_ROOT))
        {
            return Err(format!(
                "mountedFolders entry under Android/data or Android/obb requires rootEnabled: {host_raw}"
            ));
        }
        let canon_str = canon.to_string_lossy().into_owned();
        if !entry.read_only && !normalized.contains(&canon_str) {
            normalized.push(canon_str.clone());
        }
        seen_aliases.push(alias.to_string());
        normalized_mounts.push(AndroidMountedFolder {
            alias: alias.to_string(),
            host_path: canon_str,
            read_only: entry.read_only,
            tree_uri: entry.tree_uri.trim().to_string(),
        });
    }

    Ok(AndroidStoragePolicyConfig {
        external_read_only_by_default: cfg.external_read_only_by_default,
        root_enabled: cfg.root_enabled,
        writable_allowlist: normalized,
        mounted_folders: normalized_mounts,
    })
}

/// Evaluates whether `requested_path` (and its optional pre-canonicalized target `canonical_path`)
/// may be accessed under `ANDROID_STORAGE_POLICY_TABLE`.
///
/// Pure zero-IO function: callers resolve symlinks via `std::fs::canonicalize` before invoking.
pub fn evaluate_android_storage_access(
    data_root: &Path,
    policy: &AndroidStoragePolicyConfig,
    requested_path: &Path,
    canonical_path: Option<&Path>,
    access: StorageAccessKind,
) -> StorageDecision {
    let has_traversal = has_parent_traversal(requested_path)
        || canonical_path.is_some_and(has_parent_traversal);

    let data_root_norm = normalize_android_alias(data_root);
    let requested_norm = normalize_android_alias(requested_path);
    let effective_target = canonical_path
        .map(normalize_android_alias)
        .unwrap_or_else(|| requested_norm.clone());

    let req_class = classify_path(&data_root_norm, &requested_norm);
    let eff_class = classify_path(&data_root_norm, &effective_target);

    let req_allowlisted = matches_writable_policy(&requested_norm, policy);
    let eff_allowlisted = matches_writable_policy(&effective_target, policy);

    let symlink_escapes = canonical_path.is_some()
        && ((req_class == StoragePathClass::PrivateWorkspace
            && eff_class != StoragePathClass::PrivateWorkspace)
            || (req_allowlisted && !eff_allowlisted)
            || (req_class == StoragePathClass::ExternalStorage
                && eff_class == StoragePathClass::OutsideManagedRoots));

    let row = appsdk_table_engine::find_rule(ANDROID_STORAGE_POLICY_TABLE, |r| {
        r.has_traversal.is_none_or(|v| v == has_traversal)
            && r.symlink_escapes.is_none_or(|v| v == symlink_escapes)
            && r.path_class.is_none_or(|v| v == eff_class)
            && r.access.is_none_or(|v| v == access)
            && r.root_enabled.is_none_or(|v| v == policy.root_enabled)
            && r.external_read_only_by_default
                .is_none_or(|v| v == policy.external_read_only_by_default)
            && r.in_writable_allowlist
                .is_none_or(|v| v == eff_allowlisted)
    });

    match row {
        Ok(Some(rule)) if rule.allowed => StorageDecision::Allow,
        Ok(Some(rule)) => StorageDecision::Deny {
            reason: rule.reason.to_string(),
        },
        Ok(None) => StorageDecision::Deny {
            reason: "storage_policy_no_match".to_string(),
        },
        Err(code) => StorageDecision::Deny {
            reason: format!("storage_policy_table_error:{code}"),
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxShellMode {
    Proot,
    #[default]
    SystemSh,
}

impl SandboxShellMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Proot => "proot",
            Self::SystemSh => "system_sh",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxBindMount {
    pub host_path: String,
    pub guest_path: String,
    pub read_only: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlpineMirrorPresetRow {
    pub id: &'static str,
    pub label: &'static str,
    pub base_url: &'static str,
}

// @table:config object=AlpineMirrorPreset module=android_storage_policy_op
pub const ALPINE_MIRROR_PRESETS_TABLE: &[AlpineMirrorPresetRow] = &[
    AlpineMirrorPresetRow {
        id: "official",
        label: "Official (dl-cdn)",
        base_url: "https://dl-cdn.alpinelinux.org/alpine",
    },
    AlpineMirrorPresetRow {
        id: "tsinghua",
        label: "TUNA (Tsinghua)",
        base_url: "https://mirrors.tuna.tsinghua.edu.cn/alpine",
    },
    AlpineMirrorPresetRow {
        id: "ustc",
        label: "USTC",
        base_url: "https://mirrors.ustc.edu.cn/alpine",
    },
    AlpineMirrorPresetRow {
        id: "aliyun",
        label: "Aliyun",
        base_url: "https://mirrors.aliyun.com/alpine",
    },
];

pub const DEFAULT_ALPINE_BRANCH: &str = "v3.21";

/// Resolves an Alpine mirror preset id (`official`, `tsinghua`, `ustc`, `aliyun`) or custom `https://` URL.
pub fn resolve_alpine_mirror(id_or_url: &str) -> Result<(String, String), String> {
    let trimmed = id_or_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("mirror id or URL must not be empty".to_string());
    }
    if let Ok(Some(row)) = appsdk_table_engine::find_rule(ALPINE_MIRROR_PRESETS_TABLE, |r| {
        r.id.eq_ignore_ascii_case(trimmed)
    }) {
        return Ok((row.id.to_string(), row.base_url.to_string()));
    }
    if trimmed.starts_with("https://")
        && !trimmed.chars().any(|c| c.is_whitespace() || c == '\'' || c == '"' || c == ';')
    {
        return Ok(("custom".to_string(), trimmed.to_string()));
    }
    Err(format!(
        "unsupported Alpine mirror '{trimmed}'; use official|tsinghua|ustc|aliyun or an https:// URL"
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PRootSeccompFallbackRow {
    pub already_disabled: bool,
    pub early_exit: bool,
    pub signal_like_exit: bool,
    pub should_retry_no_seccomp: bool,
    pub reason: &'static str,
}

// @table:decisions object=PRootSeccompFallback module=android_storage_policy_op
pub const PROOT_SECCOMP_FALLBACK_TABLE: &[PRootSeccompFallbackRow] = &[
    PRootSeccompFallbackRow {
        already_disabled: true,
        early_exit: false,
        signal_like_exit: false,
        should_retry_no_seccomp: false,
        reason: "seccomp_already_disabled",
    },
    PRootSeccompFallbackRow {
        already_disabled: true,
        early_exit: false,
        signal_like_exit: true,
        should_retry_no_seccomp: false,
        reason: "seccomp_already_disabled",
    },
    PRootSeccompFallbackRow {
        already_disabled: true,
        early_exit: true,
        signal_like_exit: false,
        should_retry_no_seccomp: false,
        reason: "seccomp_already_disabled",
    },
    PRootSeccompFallbackRow {
        already_disabled: true,
        early_exit: true,
        signal_like_exit: true,
        should_retry_no_seccomp: false,
        reason: "seccomp_already_disabled",
    },
    PRootSeccompFallbackRow {
        already_disabled: false,
        early_exit: true,
        signal_like_exit: true,
        should_retry_no_seccomp: true,
        reason: "early_seccomp_signal_retry",
    },
    PRootSeccompFallbackRow {
        already_disabled: false,
        early_exit: true,
        signal_like_exit: false,
        should_retry_no_seccomp: false,
        reason: "early_non_seccomp_exit",
    },
    PRootSeccompFallbackRow {
        already_disabled: false,
        early_exit: false,
        signal_like_exit: true,
        should_retry_no_seccomp: false,
        reason: "late_signal_exit",
    },
    PRootSeccompFallbackRow {
        already_disabled: false,
        early_exit: false,
        signal_like_exit: false,
        should_retry_no_seccomp: false,
        reason: "normal_exit",
    },
];

pub const PROOT_SECCOMP_EARLY_EXIT_MS: u64 = 1_500;
const PROOT_SECCOMP_SIGNAL_EXIT_CODES: &[i32] = &[159, 139, 134, 31, 11, 6];

/// Pure decision helper: determines whether a PRoot launch failure should be retried once
/// with `PROOT_NO_SECCOMP=1` (common on Android 14-16 OEM seccomp filters).
pub fn should_retry_proot_without_seccomp(
    exit_code: Option<i32>,
    elapsed_ms: u64,
    already_disabled: bool,
) -> bool {
    let early_exit = elapsed_ms <= PROOT_SECCOMP_EARLY_EXIT_MS;
    let signal_like_exit = exit_code.is_some_and(|c| PROOT_SECCOMP_SIGNAL_EXIT_CODES.contains(&c));
    matches!(
        appsdk_table_engine::find_rule(PROOT_SECCOMP_FALLBACK_TABLE, |r| {
            r.already_disabled == already_disabled
                && r.early_exit == early_exit
                && r.signal_like_exit == signal_like_exit
        }),
        Ok(Some(rule)) if rule.should_retry_no_seccomp
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PRootSandboxStateFile {
    #[serde(default)]
    pub installed: bool,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub alpine_version: String,
    #[serde(default)]
    pub rootfs_path: String,
    #[serde(default)]
    pub wrapper_path: String,
    #[serde(default)]
    pub proot_available: bool,
    #[serde(default)]
    pub execution_mode: String,
    #[serde(default)]
    pub ro_enforcement: String,
    #[serde(default)]
    pub mirror_id: String,
    #[serde(default)]
    pub mirror_url: String,
    #[serde(default)]
    pub seccomp_disabled: bool,
    #[serde(default)]
    pub rootfs_size_bytes: u64,
    #[serde(default)]
    pub last_error: String,
    #[serde(default)]
    pub updated_at: i64,
}

impl Default for PRootSandboxStateFile {
    fn default() -> Self {
        Self {
            installed: false,
            enabled: false,
            alpine_version: String::new(),
            rootfs_path: String::new(),
            wrapper_path: String::new(),
            proot_available: false,
            execution_mode: "unavailable".to_string(),
            ro_enforcement: "pdp_policy_wrapper".to_string(),
            mirror_id: "official".to_string(),
            mirror_url: "https://dl-cdn.alpinelinux.org/alpine".to_string(),
            seccomp_disabled: false,
            rootfs_size_bytes: 0,
            last_error: String::new(),
            updated_at: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PRootSandboxStatus {
    pub installed: bool,
    pub enabled: bool,
    pub alpine_version: String,
    pub shell_mode: SandboxShellMode,
    pub wrapper_path: String,
    pub rootfs_path: String,
    pub proot_available: bool,
    pub execution_mode: String,
    pub ro_enforcement: String,
    pub mirror_id: String,
    pub mirror_url: String,
    pub seccomp_disabled: bool,
    pub rootfs_size_bytes: u64,
    pub last_error: String,
    pub updated_at: i64,
    pub bind_mounts: Vec<SandboxBindMount>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxExecPolicyRow {
    pub command_empty: Option<bool>,
    pub dangerous_command: Option<bool>,
    pub has_denied_write_path: Option<bool>,
    pub proot_active: Option<bool>,
    pub require_proot: Option<bool>,
    pub allowed: bool,
    pub shell_mode: SandboxShellMode,
    pub reason: &'static str,
}

// @table:decisions object=SandboxExecPolicy module=android_storage_policy_op
pub const SANDBOX_EXEC_POLICY_TABLE: &[SandboxExecPolicyRow] = &[
    SandboxExecPolicyRow {
        command_empty: Some(true),
        dangerous_command: None,
        has_denied_write_path: None,
        proot_active: None,
        require_proot: None,
        allowed: false,
        shell_mode: SandboxShellMode::SystemSh,
        reason: "empty_command",
    },
    SandboxExecPolicyRow {
        command_empty: Some(false),
        dangerous_command: Some(true),
        has_denied_write_path: None,
        proot_active: None,
        require_proot: None,
        allowed: false,
        shell_mode: SandboxShellMode::SystemSh,
        reason: "dangerous_command_blocked",
    },
    SandboxExecPolicyRow {
        command_empty: Some(false),
        dangerous_command: Some(false),
        has_denied_write_path: Some(true),
        proot_active: None,
        require_proot: None,
        allowed: false,
        shell_mode: SandboxShellMode::SystemSh,
        reason: "write_path_policy_denied",
    },
    SandboxExecPolicyRow {
        command_empty: Some(false),
        dangerous_command: Some(false),
        has_denied_write_path: Some(false),
        proot_active: Some(true),
        require_proot: None,
        allowed: true,
        shell_mode: SandboxShellMode::Proot,
        reason: "proot_active",
    },
    SandboxExecPolicyRow {
        command_empty: Some(false),
        dangerous_command: Some(false),
        has_denied_write_path: Some(false),
        proot_active: Some(false),
        require_proot: Some(true),
        allowed: false,
        shell_mode: SandboxShellMode::SystemSh,
        reason: "proot_not_active",
    },
    SandboxExecPolicyRow {
        command_empty: Some(false),
        dangerous_command: Some(false),
        has_denied_write_path: Some(false),
        proot_active: Some(false),
        require_proot: Some(false),
        allowed: true,
        shell_mode: SandboxShellMode::SystemSh,
        reason: "system_sh_fallback",
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxExecDecision {
    Allow {
        shell_mode: SandboxShellMode,
        reason: &'static str,
    },
    Deny {
        reason: &'static str,
        denied_path: Option<String>,
    },
}

/// Computes the PDP-enforced PRoot bind-mount list matching `PRootSandboxManager.kt`.
/// Never binds `/storage/emulated/0/Android/data` or `/Android/obb` unless `root_enabled`.
pub fn build_sandbox_bind_mounts(
    data_root: &Path,
    policy: &AndroidStoragePolicyConfig,
) -> Vec<SandboxBindMount> {
    let mut mounts = vec![
        SandboxBindMount {
            host_path: normalize_android_alias(data_root)
                .to_string_lossy()
                .into_owned(),
            guest_path: "/workspace".to_string(),
            read_only: false,
            reason: "private_workspace_rw".to_string(),
        },
        SandboxBindMount {
            host_path: ANDROID_EXTERNAL_STORAGE_ROOT.to_string(),
            guest_path: "/mnt/sdcard".to_string(),
            read_only: policy.external_read_only_by_default,
            reason: if policy.external_read_only_by_default {
                "external_storage_default_ro".to_string()
            } else {
                "external_storage_open_rw".to_string()
            },
        },
        SandboxBindMount {
            host_path: normalize_android_alias(&data_root.join("tmp"))
                .to_string_lossy()
                .into_owned(),
            guest_path: "/tmp".to_string(),
            read_only: false,
            reason: "standard_temp_rw".to_string(),
        },
        SandboxBindMount {
            host_path: ANDROID_DEFAULT_DOCUMENTS_DIR.to_string(),
            guest_path: "/mnt/documents".to_string(),
            read_only: false,
            reason: "canonical_visible_rw".to_string(),
        },
        SandboxBindMount {
            host_path: ANDROID_DEFAULT_DOWNLOADS_DIR.to_string(),
            guest_path: "/mnt/downloads".to_string(),
            read_only: false,
            reason: "canonical_visible_rw".to_string(),
        },
        SandboxBindMount {
            host_path: ANDROID_DEFAULT_PICTURES_DIR.to_string(),
            guest_path: "/mnt/pictures".to_string(),
            read_only: false,
            reason: "canonical_visible_rw".to_string(),
        },
    ];

    if policy.external_read_only_by_default {
        let mut seen = Vec::<String>::new();
        for raw in &policy.writable_allowlist {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let p = Path::new(trimmed);
            if !p.is_absolute() || has_parent_traversal(p) {
                continue;
            }
            let canon = normalize_android_alias(p);
            if !policy.root_enabled
                && (canon.starts_with(ANDROID_APP_DATA_ROOT)
                    || canon.starts_with(ANDROID_APP_OBB_ROOT))
            {
                continue;
            }
            let Ok(rel) = canon.strip_prefix(ANDROID_EXTERNAL_STORAGE_ROOT) else {
                continue;
            };
            let rel_str = rel.to_string_lossy();
            let guest = if rel_str.is_empty() {
                "/mnt/sdcard".to_string()
            } else {
                format!("/mnt/sdcard/{rel_str}")
            };
            let host = canon.to_string_lossy().into_owned();
            if !seen.contains(&host) {
                seen.push(host.clone());
                mounts.push(SandboxBindMount {
                    host_path: host,
                    guest_path: guest,
                    read_only: false,
                    reason: "writable_allowlist".to_string(),
                });
            }
        }
    }

    if policy.root_enabled {
        for restricted in [ANDROID_APP_DATA_ROOT, ANDROID_APP_OBB_ROOT] {
            if let Ok(rel) = Path::new(restricted).strip_prefix(ANDROID_EXTERNAL_STORAGE_ROOT) {
                mounts.push(SandboxBindMount {
                    host_path: restricted.to_string(),
                    guest_path: format!("/mnt/sdcard/{}", rel.to_string_lossy()),
                    read_only: false,
                    reason: "restricted_android_data_root_allowed".to_string(),
                });
            }
        }
    }

    for entry in &policy.mounted_folders {
        let alias = entry.alias.trim();
        if !is_valid_mount_alias(alias) {
            continue;
        }
        let host_raw = entry.host_path.trim();
        if host_raw.is_empty() {
            continue;
        }
        let p = Path::new(host_raw);
        if !p.is_absolute() || has_parent_traversal(p) {
            continue;
        }
        let canon = normalize_android_alias(p);
        if canon == Path::new(ANDROID_EXTERNAL_STORAGE_ROOT)
            || !canon.starts_with(ANDROID_EXTERNAL_STORAGE_ROOT)
        {
            continue;
        }
        if !policy.root_enabled
            && (canon.starts_with(ANDROID_APP_DATA_ROOT)
                || canon.starts_with(ANDROID_APP_OBB_ROOT))
        {
            continue;
        }
        mounts.push(SandboxBindMount {
            host_path: canon.to_string_lossy().into_owned(),
            guest_path: format!("/mnt/mounts/{alias}"),
            read_only: entry.read_only,
            reason: if entry.read_only {
                "saf_mount_ro".to_string()
            } else {
                "saf_mount_rw".to_string()
            },
        });
    }

    mounts
}

/// Projects the authoritative `PRootSandboxStatus` from persisted state + live storage policy.
pub fn project_sandbox_status(
    data_root: &Path,
    policy: &AndroidStoragePolicyConfig,
    state: &PRootSandboxStateFile,
    wrapper_exists: bool,
) -> PRootSandboxStatus {
    let proot_active = state.installed && state.enabled && wrapper_exists;
    let shell_mode = if proot_active {
        SandboxShellMode::Proot
    } else {
        SandboxShellMode::SystemSh
    };
    let rootfs_path = if state.rootfs_path.trim().is_empty() {
        data_root.join(PROOT_ROOTFS_REL_PATH).to_string_lossy().into_owned()
    } else {
        state.rootfs_path.clone()
    };
    let wrapper_path = if state.wrapper_path.trim().is_empty() {
        data_root.join(PROOT_WRAPPER_REL_PATH).to_string_lossy().into_owned()
    } else {
        state.wrapper_path.clone()
    };
    let ro_enforcement = if !state.ro_enforcement.trim().is_empty() {
        state.ro_enforcement.clone()
    } else if policy.root_enabled {
        "kernel_ro_bind_capable".to_string()
    } else {
        "pdp_policy_wrapper".to_string()
    };
    let (mirror_id, mirror_url) = if state.mirror_url.trim().is_empty() {
        ("official".to_string(), "https://dl-cdn.alpinelinux.org/alpine".to_string())
    } else if state.mirror_id.trim().is_empty() {
        ("custom".to_string(), state.mirror_url.clone())
    } else {
        (state.mirror_id.clone(), state.mirror_url.clone())
    };
    PRootSandboxStatus {
        installed: state.installed,
        enabled: state.enabled,
        alpine_version: state.alpine_version.clone(),
        shell_mode,
        wrapper_path,
        rootfs_path,
        proot_available: state.proot_available,
        execution_mode: if state.execution_mode.trim().is_empty() {
            "unavailable".to_string()
        } else {
            state.execution_mode.clone()
        },
        ro_enforcement,
        mirror_id,
        mirror_url,
        seccomp_disabled: state.seccomp_disabled,
        rootfs_size_bytes: state.rootfs_size_bytes,
        last_error: state.last_error.clone(),
        updated_at: state.updated_at,
        bind_mounts: build_sandbox_bind_mounts(data_root, policy),
    }
}

pub struct SandboxExecPolicyInput<'a> {
    pub data_root: &'a Path,
    pub policy: &'a AndroidStoragePolicyConfig,
    pub command: &'a str,
    pub dangerous_command: bool,
    pub write_paths: &'a [(&'a Path, Option<&'a Path>)],
    pub sandbox_installed: bool,
    pub sandbox_enabled: bool,
    pub wrapper_exists: bool,
    pub require_proot: bool,
}

/// Evaluates whether a sandbox shell command and its explicit write targets are permitted.
pub fn evaluate_sandbox_exec_policy(input: SandboxExecPolicyInput<'_>) -> SandboxExecDecision {
    let SandboxExecPolicyInput {
        data_root,
        policy,
        command,
        dangerous_command,
        write_paths,
        sandbox_installed,
        sandbox_enabled,
        wrapper_exists,
        require_proot,
    } = input;
    let command_empty = command.trim().is_empty();
    let mut denied_path = None;
    for (req, canon) in write_paths {
        if let StorageDecision::Deny { .. } = evaluate_android_storage_access(
            data_root,
            policy,
            req,
            *canon,
            StorageAccessKind::Write,
        ) {
            denied_path = Some(req.to_string_lossy().into_owned());
            break;
        }
    }
    let has_denied_write_path = denied_path.is_some();
    let proot_active = sandbox_installed && sandbox_enabled && wrapper_exists;

    let row = appsdk_table_engine::find_rule(SANDBOX_EXEC_POLICY_TABLE, |r| {
        r.command_empty.is_none_or(|v| v == command_empty)
            && r.dangerous_command.is_none_or(|v| v == dangerous_command)
            && r.has_denied_write_path
                .is_none_or(|v| v == has_denied_write_path)
            && r.proot_active.is_none_or(|v| v == proot_active)
            && r.require_proot.is_none_or(|v| v == require_proot)
    });

    match row {
        Ok(Some(rule)) if rule.allowed => SandboxExecDecision::Allow {
            shell_mode: rule.shell_mode,
            reason: rule.reason,
        },
        Ok(Some(rule)) => SandboxExecDecision::Deny {
            reason: rule.reason,
            denied_path,
        },
        Ok(None) => SandboxExecDecision::Deny {
            reason: "sandbox_exec_policy_no_match",
            denied_path,
        },
        Err(_) => SandboxExecDecision::Deny {
            reason: "sandbox_exec_policy_table_error",
            denied_path,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data_root() -> &'static Path {
        Path::new("/data/user/0/ai.humanagent.remote/files/humanagent")
    }

    #[test]
    fn default_policy_allows_humanagent_visible_dirs_and_keeps_siblings_readonly() {
        let policy = AndroidStoragePolicyConfig::default();
        for writable in [
            "/storage/emulated/0/Documents/HumanAgent/plan.md",
            "/storage/emulated/0/Download/HumanAgent/archive.zip",
            "/storage/emulated/0/Pictures/HumanAgent/shot.png",
        ] {
            assert_eq!(
                evaluate_android_storage_access(
                    data_root(),
                    &policy,
                    Path::new(writable),
                    None,
                    StorageAccessKind::Write,
                ),
                StorageDecision::Allow,
                "expected default writable: {writable}"
            );
        }
        for readonly in [
            "/storage/emulated/0/Download/report.pdf",
            "/storage/emulated/0/Documents/personal.docx",
        ] {
            assert_eq!(
                evaluate_android_storage_access(
                    data_root(),
                    &policy,
                    Path::new(readonly),
                    None,
                    StorageAccessKind::Write,
                ),
                StorageDecision::Deny {
                    reason: "external_storage_read_only".to_string()
                },
                "expected default readonly: {readonly}"
            );
        }
    }

    #[test]
    fn private_workspace_is_always_read_write() {
        let policy = AndroidStoragePolicyConfig::default();
        let target = data_root().join("workspaces/demo/output.txt");
        assert_eq!(
            evaluate_android_storage_access(data_root(), &policy, &target, None, StorageAccessKind::Read),
            StorageDecision::Allow
        );
        assert_eq!(
            evaluate_android_storage_access(data_root(), &policy, &target, None, StorageAccessKind::Write),
            StorageDecision::Allow
        );
    }

    #[test]
    fn external_download_is_readonly_by_default_and_writable_when_allowlisted() {
        let default_policy = AndroidStoragePolicyConfig::default();
        let dl_file = Path::new("/storage/emulated/0/Download/report.pdf");
        assert_eq!(
            evaluate_android_storage_access(data_root(), &default_policy, dl_file, None, StorageAccessKind::Read),
            StorageDecision::Allow
        );
        assert_eq!(
            evaluate_android_storage_access(data_root(), &default_policy, dl_file, None, StorageAccessKind::Write),
            StorageDecision::Deny {
                reason: "external_storage_read_only".to_string()
            }
        );

        let allowlisted = AndroidStoragePolicyConfig {
            external_read_only_by_default: true,
            root_enabled: false,
            writable_allowlist: vec!["/storage/emulated/0/Download".to_string()],
            mounted_folders: Vec::new(),
        };
        assert_eq!(
            evaluate_android_storage_access(data_root(), &allowlisted, dl_file, None, StorageAccessKind::Write),
            StorageDecision::Allow
        );
        // Alias `/sdcard/Download` normalizes to `/storage/emulated/0/Download`
        assert_eq!(
            evaluate_android_storage_access(
                data_root(),
                &allowlisted,
                Path::new("/sdcard/Download/report.pdf"),
                None,
                StorageAccessKind::Write,
            ),
            StorageDecision::Allow
        );
        // Sibling directory remains denied
        assert_eq!(
            evaluate_android_storage_access(
                data_root(),
                &allowlisted,
                Path::new("/storage/emulated/0/Documents/secret.txt"),
                None,
                StorageAccessKind::Write,
            ),
            StorageDecision::Deny {
                reason: "external_storage_read_only".to_string()
            }
        );
    }

    #[test]
    fn android_data_and_obb_denied_unless_root_enabled() {
        let non_root = AndroidStoragePolicyConfig {
            external_read_only_by_default: false,
            root_enabled: false,
            writable_allowlist: vec!["/storage/emulated/0".to_string()],
            mounted_folders: Vec::new(),
        };
        let app_data = Path::new("/storage/emulated/0/Android/data/com.example/files/a.db");
        let app_obb = Path::new("/storage/emulated/0/Android/obb/com.example/main.obb");
        for target in [app_data, app_obb] {
            for kind in [StorageAccessKind::Read, StorageAccessKind::Write] {
                assert_eq!(
                    evaluate_android_storage_access(data_root(), &non_root, target, None, kind),
                    StorageDecision::Deny {
                        reason: "restricted_android_data_denied".to_string()
                    }
                );
            }
        }

        let root_policy = AndroidStoragePolicyConfig {
            root_enabled: true,
            ..non_root
        };
        for target in [app_data, app_obb] {
            assert_eq!(
                evaluate_android_storage_access(data_root(), &root_policy, target, None, StorageAccessKind::Write),
                StorageDecision::Allow
            );
        }
    }

    #[test]
    fn traversal_and_symlink_escape_are_fail_closed_denied() {
        let policy = AndroidStoragePolicyConfig {
            external_read_only_by_default: true,
            root_enabled: false,
            writable_allowlist: vec!["/storage/emulated/0/Download".to_string()],
            mounted_folders: Vec::new(),
        };
        assert_eq!(
            evaluate_android_storage_access(
                data_root(),
                &policy,
                Path::new("/storage/emulated/0/Download/../Documents/x.txt"),
                None,
                StorageAccessKind::Read,
            ),
            StorageDecision::Deny {
                reason: "path_traversal_denied".to_string()
            }
        );
        // Symlink inside allowlisted Download pointing to Documents
        assert_eq!(
            evaluate_android_storage_access(
                data_root(),
                &policy,
                Path::new("/storage/emulated/0/Download/link.txt"),
                Some(Path::new("/storage/emulated/0/Documents/target.txt")),
                StorageAccessKind::Write,
            ),
            StorageDecision::Deny {
                reason: "symlink_escape_denied".to_string()
            }
        );
        // Symlink inside private workspace escaping to /data/system
        assert_eq!(
            evaluate_android_storage_access(
                data_root(),
                &policy,
                &data_root().join("escape_link"),
                Some(Path::new("/data/system/packages.xml")),
                StorageAccessKind::Read,
            ),
            StorageDecision::Deny {
                reason: "symlink_escape_denied".to_string()
            }
        );
    }

    #[test]
    fn open_external_write_policy_and_validation_and_serde() {
        let open = AndroidStoragePolicyConfig {
            external_read_only_by_default: false,
            root_enabled: false,
            writable_allowlist: Vec::new(),
            mounted_folders: Vec::new(),
        };
        assert_eq!(
            evaluate_android_storage_access(
                data_root(),
                &open,
                Path::new("/storage/emulated/0/Documents/notes.md"),
                None,
                StorageAccessKind::Write,
            ),
            StorageDecision::Allow
        );

        let valid = validate_android_storage_policy_config(&AndroidStoragePolicyConfig {
            external_read_only_by_default: true,
            root_enabled: false,
            writable_allowlist: vec![
                "/sdcard/Download".to_string(),
                "/storage/emulated/0/Download".to_string(),
            ],
            mounted_folders: Vec::new(),
        })
        .expect("valid config");
        assert_eq!(valid.writable_allowlist, vec!["/storage/emulated/0/Download"]);

        assert!(validate_android_storage_policy_config(&AndroidStoragePolicyConfig {
            writable_allowlist: vec!["relative/path".to_string()],
            ..Default::default()
        })
        .is_err());
        assert!(validate_android_storage_policy_config(&AndroidStoragePolicyConfig {
            writable_allowlist: vec!["/storage/emulated/0/Download/../x".to_string()],
            ..Default::default()
        })
        .is_err());
        assert!(validate_android_storage_policy_config(&AndroidStoragePolicyConfig {
            root_enabled: false,
            writable_allowlist: vec!["/storage/emulated/0/Android/data/com.foo".to_string()],
            ..Default::default()
        })
        .is_err());

        let json = serde_json::to_value(&valid).expect("serialize");
        assert_eq!(json["externalReadOnlyByDefault"], true);
        assert_eq!(json["rootEnabled"], false);
        assert_eq!(json["writableAllowlist"][0], "/storage/emulated/0/Download");
        let round_trip: AndroidStoragePolicyConfig = serde_json::from_value(json).expect("deserialize");
        assert_eq!(round_trip, valid);
    }

    #[test]
    fn decision_table_is_conflict_free_across_all_combinations() {
        for has_traversal in [false, true] {
            for symlink_escapes in [false, true] {
                for path_class in [
                    StoragePathClass::PrivateWorkspace,
                    StoragePathClass::RestrictedAndroidData,
                    StoragePathClass::ExternalStorage,
                    StoragePathClass::OutsideManagedRoots,
                ] {
                    for access in [StorageAccessKind::Read, StorageAccessKind::Write] {
                        for root_enabled in [false, true] {
                            for external_ro in [false, true] {
                                for in_allowlist in [false, true] {
                                    let res = appsdk_table_engine::find_rule(
                                        ANDROID_STORAGE_POLICY_TABLE,
                                        |r| {
                                            r.has_traversal.is_none_or(|v| v == has_traversal)
                                                && r.symlink_escapes.is_none_or(|v| v == symlink_escapes)
                                                && r.path_class.is_none_or(|v| v == path_class)
                                                && r.access.is_none_or(|v| v == access)
                                                && r.root_enabled.is_none_or(|v| v == root_enabled)
                                                && r.external_read_only_by_default
                                                    .is_none_or(|v| v == external_ro)
                                                && r.in_writable_allowlist
                                                    .is_none_or(|v| v == in_allowlist)
                                        },
                                    );
                                    assert!(
                                        matches!(res, Ok(Some(_))),
                                        "expected unique rule for ({has_traversal}, {symlink_escapes}, {path_class:?}, {access:?}, {root_enabled}, {external_ro}, {in_allowlist}), got {res:?}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn sandbox_exec_policy_table_is_conflict_free_and_enforces_write_paths() {
        for cmd_empty in [false, true] {
            for dangerous in [false, true] {
                for denied_write in [false, true] {
                    for proot_active in [false, true] {
                        for req_proot in [false, true] {
                            let res = appsdk_table_engine::find_rule(
                                SANDBOX_EXEC_POLICY_TABLE,
                                |r| {
                                    r.command_empty.is_none_or(|v| v == cmd_empty)
                                        && r.dangerous_command.is_none_or(|v| v == dangerous)
                                        && r.has_denied_write_path
                                            .is_none_or(|v| v == denied_write)
                                        && r.proot_active.is_none_or(|v| v == proot_active)
                                        && r.require_proot.is_none_or(|v| v == req_proot)
                                },
                            );
                            assert!(
                                matches!(res, Ok(Some(_))),
                                "expected unique rule for ({cmd_empty}, {dangerous}, {denied_write}, {proot_active}, {req_proot}), got {res:?}"
                            );
                        }
                    }
                }
            }
        }

        let ro_policy = AndroidStoragePolicyConfig::default();
        assert_eq!(
            evaluate_sandbox_exec_policy(SandboxExecPolicyInput {
                data_root: data_root(),
                policy: &ro_policy,
                command: "echo hi > /storage/emulated/0/Download/a.txt",
                dangerous_command: false,
                write_paths: &[(Path::new("/storage/emulated/0/Download/a.txt"), None)],
                sandbox_installed: true,
                sandbox_enabled: true,
                wrapper_exists: true,
                require_proot: true,
            }),
            SandboxExecDecision::Deny {
                reason: "write_path_policy_denied",
                denied_path: Some("/storage/emulated/0/Download/a.txt".to_string()),
            }
        );

        let allowlisted = AndroidStoragePolicyConfig {
            external_read_only_by_default: true,
            root_enabled: false,
            writable_allowlist: vec!["/storage/emulated/0/Download".to_string()],
            mounted_folders: Vec::new(),
        };
        assert_eq!(
            evaluate_sandbox_exec_policy(SandboxExecPolicyInput {
                data_root: data_root(),
                policy: &allowlisted,
                command: "echo hi",
                dangerous_command: false,
                write_paths: &[(Path::new("/storage/emulated/0/Download/a.txt"), None)],
                sandbox_installed: true,
                sandbox_enabled: true,
                wrapper_exists: true,
                require_proot: true,
            }),
            SandboxExecDecision::Allow {
                shell_mode: SandboxShellMode::Proot,
                reason: "proot_active",
            }
        );
        assert_eq!(
            evaluate_sandbox_exec_policy(SandboxExecPolicyInput {
                data_root: data_root(),
                policy: &allowlisted,
                command: "echo hi",
                dangerous_command: false,
                write_paths: &[],
                sandbox_installed: true,
                sandbox_enabled: false,
                wrapper_exists: true,
                require_proot: true,
            }),
            SandboxExecDecision::Deny {
                reason: "proot_not_active",
                denied_path: None,
            }
        );
        assert_eq!(
            evaluate_sandbox_exec_policy(SandboxExecPolicyInput {
                data_root: data_root(),
                policy: &allowlisted,
                command: "echo hi",
                dangerous_command: false,
                write_paths: &[],
                sandbox_installed: false,
                sandbox_enabled: false,
                wrapper_exists: false,
                require_proot: false,
            }),
            SandboxExecDecision::Allow {
                shell_mode: SandboxShellMode::SystemSh,
                reason: "system_sh_fallback",
            }
        );
    }

    #[test]
    fn sandbox_bind_mounts_and_status_projection_match_pdp_policy() {
        let policy = AndroidStoragePolicyConfig {
            external_read_only_by_default: true,
            root_enabled: false,
            writable_allowlist: vec![
                "/sdcard/Download".to_string(),
                "/storage/emulated/0/Android/data/com.secret".to_string(),
                "/storage/emulated/0/Download/../Documents".to_string(),
            ],
            mounted_folders: vec![AndroidMountedFolder {
                alias: "notes".to_string(),
                host_path: "/sdcard/Documents/Notes".to_string(),
                read_only: false,
                tree_uri: "content://com.android.externalstorage.documents/tree/primary%3ADocuments%2FNotes".to_string(),
            }],
        };
        let mounts = build_sandbox_bind_mounts(data_root(), &policy);
        assert_eq!(mounts[0].guest_path, "/workspace");
        assert!(!mounts[0].read_only);
        assert_eq!(mounts[1].guest_path, "/mnt/sdcard");
        assert!(mounts[1].read_only);
        assert!(mounts
            .iter()
            .any(|m| m.host_path == "/storage/emulated/0/Download"
                && m.guest_path == "/mnt/sdcard/Download"
                && !m.read_only));
        assert!(mounts
            .iter()
            .any(|m| m.host_path == "/storage/emulated/0/Documents/Notes"
                && m.guest_path == "/mnt/mounts/notes"
                && !m.read_only));
        assert!(!mounts
            .iter()
            .any(|m| m.host_path.contains("Android/data") || m.host_path.contains("Android/obb")));

        let state = PRootSandboxStateFile {
            installed: true,
            enabled: true,
            alpine_version: "3.21.3".to_string(),
            ..Default::default()
        };
        let active = project_sandbox_status(data_root(), &policy, &state, true);
        assert_eq!(active.shell_mode, SandboxShellMode::Proot);
        let fallback = project_sandbox_status(data_root(), &policy, &state, false);
        assert_eq!(fallback.shell_mode, SandboxShellMode::SystemSh);
    }

    #[test]
    fn mounted_folders_validation_mirror_presets_and_seccomp_fallback() {
        let validated = validate_android_storage_policy_config(&AndroidStoragePolicyConfig {
            external_read_only_by_default: true,
            root_enabled: false,
            writable_allowlist: Vec::new(),
            mounted_folders: vec![AndroidMountedFolder {
                alias: "obsidian".to_string(),
                host_path: "/sdcard/Documents/Obsidian".to_string(),
                read_only: false,
                tree_uri: String::new(),
            }],
        })
        .expect("valid mount");
        assert_eq!(validated.mounted_folders[0].host_path, "/storage/emulated/0/Documents/Obsidian");
        assert!(validated.writable_allowlist.contains(&"/storage/emulated/0/Documents/Obsidian".to_string()));

        // Reject traversal alias / duplicate alias / restricted Android/data
        assert!(validate_android_storage_policy_config(&AndroidStoragePolicyConfig {
            mounted_folders: vec![AndroidMountedFolder {
                alias: "../bad".to_string(),
                host_path: "/storage/emulated/0/Download".to_string(),
                read_only: true,
                tree_uri: String::new(),
            }],
            ..Default::default()
        })
        .is_err());
        assert!(validate_android_storage_policy_config(&AndroidStoragePolicyConfig {
            mounted_folders: vec![AndroidMountedFolder {
                alias: "secret".to_string(),
                host_path: "/storage/emulated/0/Android/data/com.foo".to_string(),
                read_only: true,
                tree_uri: String::new(),
            }],
            ..Default::default()
        })
        .is_err());
        assert!(validate_android_storage_policy_config(&AndroidStoragePolicyConfig {
            mounted_folders: vec![
                AndroidMountedFolder {
                    alias: "dup".to_string(),
                    host_path: "/storage/emulated/0/Download".to_string(),
                    read_only: true,
                    tree_uri: String::new(),
                },
                AndroidMountedFolder {
                    alias: "DUP".to_string(),
                    host_path: "/storage/emulated/0/Documents".to_string(),
                    read_only: true,
                    tree_uri: String::new(),
                },
            ],
            ..Default::default()
        })
        .is_err());

        assert_eq!(
            resolve_alpine_mirror("tsinghua").unwrap(),
            (
                "tsinghua".to_string(),
                "https://mirrors.tuna.tsinghua.edu.cn/alpine".to_string()
            )
        );
        assert_eq!(
            resolve_alpine_mirror("https://example.org/alpine/").unwrap(),
            ("custom".to_string(), "https://example.org/alpine".to_string())
        );
        assert!(resolve_alpine_mirror("http://insecure.invalid/alpine").is_err());

        assert!(should_retry_proot_without_seccomp(Some(159), 200, false));
        assert!(should_retry_proot_without_seccomp(Some(139), 1500, false));
        assert!(!should_retry_proot_without_seccomp(Some(159), 200, true));
        assert!(!should_retry_proot_without_seccomp(Some(159), 5000, false));
        assert!(!should_retry_proot_without_seccomp(Some(1), 100, false));

        for already_disabled in [false, true] {
            for early_exit in [false, true] {
                for signal_like_exit in [false, true] {
                    let res = appsdk_table_engine::find_rule(PROOT_SECCOMP_FALLBACK_TABLE, |r| {
                        r.already_disabled == already_disabled
                            && r.early_exit == early_exit
                            && r.signal_like_exit == signal_like_exit
                    });
                    assert!(matches!(res, Ok(Some(_))));
                }
            }
        }
    }
}
