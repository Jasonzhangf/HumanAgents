//! Atomic Write-Rename (`write temp -> fsync -> rename`) primitives and immutable
//! version directory management (`N=3` retention pruning pinning `active`/`lkg`).

use crate::error::{StoreError, StoreResult};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
enum SegmentMatchMode {
    Exact,
    Contains,
}

// @table:decisions object=SegmentBanRule module=mini_store
const UNSAFE_SEGMENT_RULES: &[(&str, SegmentMatchMode)] = &[
    ("", SegmentMatchMode::Exact),
    (".", SegmentMatchMode::Exact),
    ("..", SegmentMatchMode::Exact),
    ("/", SegmentMatchMode::Contains),
    ("\\", SegmentMatchMode::Contains),
    ("\0", SegmentMatchMode::Contains),
];

/// Validate a single safe path segment (no empty, `.`, `..`, slashes, or NUL).
pub fn validate_safe_segment(label: &'static str, value: &str) -> StoreResult<()> {
    let unsafe_hit = appsdk_table_engine::ordered(UNSAFE_SEGMENT_RULES, |&(pat, mode)| match mode {
        SegmentMatchMode::Exact => value == pat,
        SegmentMatchMode::Contains => value.contains(pat),
    });
    if unsafe_hit.is_some() {
        return Err(StoreError::InvalidId {
            label,
            value: value.to_string(),
        });
    }
    Ok(())
}

/// Validate a relative path contains only `Component::Normal` segments.
pub fn validate_safe_rel_path(rel: &Path) -> StoreResult<()> {
    if rel.as_os_str().is_empty() {
        return Err(StoreError::InvalidPath {
            path: rel.to_path_buf(),
            reason: "relative path must not be empty".to_string(),
        });
    }
    for comp in rel.components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(StoreError::InvalidPath {
                path: rel.to_path_buf(),
                reason: "relative path must contain only normal segments".to_string(),
            });
        }
    }
    Ok(())
}

fn remove_file_if_exists(path: &Path) -> StoreResult<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(StoreError::io(path, e)),
    }
}

fn sync_dir(dir: &Path) -> StoreResult<()> {
    let f = File::open(dir).map_err(|e| StoreError::io(dir, e))?;
    f.sync_all().map_err(|e| StoreError::io(dir, e))
}

/// Atomically write raw bytes (`temp sibling -> sync_all -> rename`).
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> StoreResult<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| StoreError::io(parent, e))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.tmp.{}.{seq}", std::process::id()));

    let write_res = (|| -> StoreResult<()> {
        let mut file = File::create(&tmp).map_err(|e| StoreError::io(&tmp, e))?;
        file.write_all(bytes).map_err(|e| StoreError::io(&tmp, e))?;
        file.sync_all().map_err(|e| StoreError::io(&tmp, e))?;
        Ok(())
    })();
    if let Err(err) = write_res {
        remove_file_if_exists(&tmp)?;
        return Err(err);
    }
    fs::rename(&tmp, path).map_err(|e| StoreError::io(path, e))?;
    sync_dir(parent)
}

/// Atomically write pretty JSON (`temp sibling -> sync_all -> rename`).
pub fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> StoreResult<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| StoreError::json(path, e))?;
    atomic_write_bytes(path, &bytes)
}

/// Read JSON file if it exists; returns `Ok(None)` on `NotFound`.
pub fn read_json_optional<T: DeserializeOwned>(path: &Path) -> StoreResult<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| StoreError::json(path, e)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(StoreError::io(path, e)),
    }
}

/// Atomically write a pointer file (`active.ptr`, `lkg.ptr`, `pending.ptr`, `crash_count`).
pub fn atomic_write_ptr(path: &Path, value: &str) -> StoreResult<()> {
    let mut buf = Vec::with_capacity(value.len() + 1);
    buf.extend_from_slice(value.as_bytes());
    buf.push(b'\n');
    atomic_write_bytes(path, &buf)
}

/// Read a trimmed pointer file if it exists and is non-empty.
pub fn read_ptr(path: &Path) -> StoreResult<Option<String>> {
    match fs::read_to_string(path) {
        Ok(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(StoreError::io(path, e)),
    }
}

/// Atomically materialize an immutable version directory under `versions_dir/<version>`.
/// Rejects overwrite with `StoreError::VersionExists` if `<version>` already exists.
pub fn create_immutable_version_dir(
    versions_dir: &Path,
    version: &str,
    files: &[(&str, &[u8])],
) -> StoreResult<PathBuf> {
    validate_safe_segment("version", version)?;
    fs::create_dir_all(versions_dir).map_err(|e| StoreError::io(versions_dir, e))?;
    let target = versions_dir.join(version);
    if target.exists() {
        return Err(StoreError::VersionExists { path: target });
    }

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_dir = versions_dir.join(format!(".{version}.tmp.{}.{seq}", std::process::id()));
    fs::create_dir_all(&tmp_dir).map_err(|e| StoreError::io(&tmp_dir, e))?;

    let write_res = (|| -> StoreResult<()> {
        for (rel_str, content) in files {
            let rel = Path::new(rel_str);
            validate_safe_rel_path(rel)?;
            let dest = tmp_dir.join(rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| StoreError::io(parent, e))?;
            }
            let mut file = File::create(&dest).map_err(|e| StoreError::io(&dest, e))?;
            file.write_all(content)
                .map_err(|e| StoreError::io(&dest, e))?;
            file.sync_all().map_err(|e| StoreError::io(&dest, e))?;
        }
        sync_dir(&tmp_dir)
    })();

    if let Err(err) = write_res {
        fs::remove_dir_all(&tmp_dir).map_err(|e| StoreError::io(&tmp_dir, e))?;
        return Err(err);
    }
    if target.exists() {
        fs::remove_dir_all(&tmp_dir).map_err(|e| StoreError::io(&tmp_dir, e))?;
        return Err(StoreError::VersionExists { path: target });
    }
    fs::rename(&tmp_dir, &target).map_err(|e| StoreError::io(&target, e))?;
    sync_dir(versions_dir)?;
    Ok(target)
}

/// Prune version subdirectories under `versions_dir`, retaining at most `keep_n` newest
/// versions while ALWAYS pinning every version in `pinned` (e.g. `active`, `lkg`, `pending`).
/// Returns the list of removed version names.
pub fn prune_version_dirs(
    versions_dir: &Path,
    keep_n: usize,
    pinned: &[&str],
) -> StoreResult<Vec<String>> {
    let entries = match fs::read_dir(versions_dir) {
        Ok(it) => it,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(StoreError::io(versions_dir, e)),
    };

    let pinned_set: BTreeSet<&str> = pinned.iter().copied().collect();
    let mut versions: Vec<(String, PathBuf, SystemTime)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| StoreError::io(versions_dir, e))?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        versions.push((name, path, mtime));
    }

    // Newest first (mtime desc, then name desc for deterministic ties).
    versions.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.0.cmp(&a.0)));

    let mut kept = 0usize;
    let mut removed = Vec::new();
    // First count pinned directories toward the retention floor, never removing them.
    for (name, _, _) in &versions {
        if pinned_set.contains(name.as_str()) {
            kept += 1;
        }
    }
    for (name, path, _) in versions {
        if pinned_set.contains(name.as_str()) {
            continue;
        }
        if kept < keep_n {
            kept += 1;
            continue;
        }
        fs::remove_dir_all(&path).map_err(|e| StoreError::io(&path, e))?;
        removed.push(name);
    }
    Ok(removed)
}

/// Collect pinned pointer values (`active.ptr`, `lkg.ptr`, `pending.ptr`) inside `slot_dir`.
pub fn read_slot_pins(slot_dir: &Path) -> StoreResult<Vec<String>> {
    let mut pins = Vec::new();
    for name in ["active.ptr", "lkg.ptr", "pending.ptr"] {
        if let Some(val) = read_ptr(&slot_dir.join(name))? {
            pins.push(val);
        }
    }
    Ok(pins)
}

/// Stage an immutable version dir under `<slot_dir>/versions/<version>/`, rejecting
/// overwrite and pruning older unpinned versions beyond `keep_n`.
pub fn stage_version_dir(
    slot_dir: &Path,
    version: &str,
    files: &[(&str, &[u8])],
    keep_n: usize,
) -> StoreResult<(PathBuf, Vec<String>)> {
    let versions_dir = slot_dir.join("versions");
    let created = create_immutable_version_dir(&versions_dir, version, files)?;
    let mut pins = read_slot_pins(slot_dir)?;
    pins.push(version.to_string());
    let pin_refs: Vec<&str> = pins.iter().map(String::as_str).collect();
    let pruned = prune_version_dirs(&versions_dir, keep_n, &pin_refs)?;
    Ok((created, pruned))
}

/// Stage an immutable declarative version dir under `<root>/declarative/versions/<ver>/`.
pub fn stage_declarative_version(
    root: &Path,
    version: &str,
    files: &[(&str, &[u8])],
    keep_n: usize,
) -> StoreResult<(PathBuf, Vec<String>)> {
    stage_version_dir(&root.join("declarative"), version, files, keep_n)
}

/// Stage an immutable plugin version dir under `<root>/plugins/<plugin_id>/versions/<ver>/`.
pub fn stage_plugin_version(
    root: &Path,
    plugin_id: &str,
    version: &str,
    files: &[(&str, &[u8])],
    keep_n: usize,
) -> StoreResult<(PathBuf, Vec<String>)> {
    validate_safe_segment("plugin_id", plugin_id)?;
    stage_version_dir(&root.join("plugins").join(plugin_id), version, files, keep_n)
}
