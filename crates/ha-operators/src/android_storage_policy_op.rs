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
}

impl Default for AndroidStoragePolicyConfig {
    fn default() -> Self {
        Self {
            external_read_only_by_default: true,
            root_enabled: false,
            writable_allowlist: Vec::new(),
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

/// Validates and normalizes an `AndroidStoragePolicyConfig` before persistence.
/// Rejects empty, relative, or traversal-containing allowlist entries (Fail-Closed).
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
    Ok(AndroidStoragePolicyConfig {
        external_read_only_by_default: cfg.external_read_only_by_default,
        root_enabled: cfg.root_enabled,
        writable_allowlist: normalized,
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

    let req_allowlisted = matches_allowlist(&requested_norm, &policy.writable_allowlist);
    let eff_allowlisted = matches_allowlist(&effective_target, &policy.writable_allowlist);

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

#[cfg(test)]
mod tests {
    use super::*;

    fn data_root() -> &'static Path {
        Path::new("/data/user/0/ai.humanagent.remote/files/humanagent")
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
}
