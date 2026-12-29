//! Canonical zero-dependency atomic file write, per-path process lock, concurrency-safe JSONL
//! append, and stale `.tmp*` orphan reaper shared across all crates.
//! Eliminates scattered manual `.tmp + fs::rename` implementations and module-global `OnceLock`
//! file locks in `ha-config`, `ha-store`, `ha-operators`, `ha-runtime`, and `ha-server`.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
pub const DEFAULT_STALE_TMP_MIN_AGE: Duration = Duration::from_secs(60);
const WEAK_LOCK_RECLAIM_THRESHOLD: usize = 512;

/// Bounded weak-reference map of per-path mutexes (`O(active locks)` steady-state RAM,
/// zero hash-collision deadlocks across nested `with_path_lock` calls on distinct files).
#[derive(Default)]
pub struct WeakPathLockMap(Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>);

impl WeakPathLockMap {
    pub fn new() -> Self {
        Self(Mutex::new(HashMap::new()))
    }

    pub fn get(&self, path: &Path) -> Arc<Mutex<()>> {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(arc) = map.get(path).and_then(Weak::upgrade) {
            return arc;
        }
        if map.len() >= WEAK_LOCK_RECLAIM_THRESHOLD {
            map.retain(|_, w| w.strong_count() > 0);
            if map.capacity() > 2048 && map.len() * 4 < map.capacity() {
                map.shrink_to(1024);
            }
        }
        let arc = Arc::new(Mutex::new(()));
        map.insert(path.to_path_buf(), Arc::downgrade(&arc));
        arc
    }
}

/// Returns a deterministic per-path process mutex so concurrent threads mutating or appending
/// to the same file serialize cleanly without colliding across distinct files or leaking entries.
pub fn path_mutex(path: &Path) -> Arc<Mutex<()>> {
    static PATH_LOCKS: OnceLock<WeakPathLockMap> = OnceLock::new();
    PATH_LOCKS.get_or_init(WeakPathLockMap::new).get(path)
}

/// Executes `f` while holding the per-path mutex for `path`.
pub fn with_path_lock<R>(path: &Path, f: impl FnOnce() -> R) -> R {
    let lock = path_mutex(path);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

/// Appends one serialized JSON line (`record` + `\n`) to `path` under `with_path_lock(path, ...)`,
/// creating parent directories if needed and optionally applying `unix_mode` permissions.
pub fn append_jsonl_line_with_mode<T: serde::Serialize + ?Sized>(
    path: &Path,
    record: &T,
    unix_mode: Option<u32>,
) -> std::io::Result<()> {
    let mut line = serde_json::to_string(record)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    line.push('\n');
    with_path_lock(path, || {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        f.write_all(line.as_bytes())?;
        apply_optional_unix_mode(path, unix_mode)?;
        Ok(())
    })
}

fn apply_optional_unix_mode(_path: &Path, _unix_mode: Option<u32>) -> std::io::Result<()> {
    #[cfg(unix)]
    if let Some(mode) = _unix_mode {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(_path, std::fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

pub fn append_jsonl_line<T: serde::Serialize + ?Sized>(
    path: &Path,
    record: &T,
) -> std::io::Result<()> {
    append_jsonl_line_with_mode(path, record, None)
}

/// Sweeps stale temporary sibling files (`<stem>.tmp-*` and `<file_name>.tmp*`) older than
/// `min_age` in `path`'s parent directory so hard-killed mid-`fsync` writes never accumulate.
pub fn cleanup_stale_atomic_tmp_files(path: &Path, min_age: Duration) -> usize {
    let Some(parent) = path.parent() else {
        return 0;
    };
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if stem.is_empty() && file_name.is_empty() {
        return 0;
    }
    let stem_prefix = format!("{stem}.tmp-");
    let full_prefix = format!("{file_name}.tmp");
    let Ok(entries) = std::fs::read_dir(parent) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let p = entry.path();
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let matches_prefix = (!stem.is_empty() && name.starts_with(&stem_prefix))
            || (!file_name.is_empty() && name.starts_with(&full_prefix));
        if !matches_prefix {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let is_stale = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .map(|age| age >= min_age)
            .unwrap_or(false);
        if is_stale && std::fs::remove_file(&p).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Atomically writes `bytes` to `path` (`create_dir_all` -> reap stale `.tmp*` -> `write_all` ->
/// `sync_all` -> optional Unix chmod -> `rename`), cleaning up the temp file on any error.
pub fn atomic_write_bytes_with_mode(
    path: &Path,
    bytes: &[u8],
    unix_mode: Option<u32>,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let _reaped = cleanup_stale_atomic_tmp_files(path, DEFAULT_STALE_TMP_MIN_AGE);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("atomic");
    let tmp = path.with_file_name(format!("{file_name}.tmp-{pid}-{nanos:x}-{seq:x}"));
    let mut f = std::fs::File::create(&tmp)?;
    if let Err(e) = f.write_all(bytes).and_then(|_| f.sync_all()) {
        if let Err(rm_err) = std::fs::remove_file(&tmp) {
            eprintln!("Warning: failed to remove temp file {}: {rm_err}", tmp.display());
        }
        return Err(e);
    }
    drop(f);
    apply_optional_unix_mode(&tmp, unix_mode)?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        if let Err(rm_err) = std::fs::remove_file(&tmp) {
            eprintln!("Warning: failed to remove temp file {}: {rm_err}", tmp.display());
        }
        return Err(e);
    }
    Ok(())
}

pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    atomic_write_bytes_with_mode(path, bytes, None)
}

pub fn atomic_write_str(path: &Path, content: &str) -> std::io::Result<()> {
    atomic_write_bytes_with_mode(path, content.as_bytes(), None)
}

/// Atomic write with parent-directory creation centralized in the shared IO utility.
pub fn atomic_write_str_creating_parent(path: &Path, content: &str) -> std::io::Result<()> {
    let Some(parent) = path.parent() else {
        return atomic_write_str(path, content);
    };
    std::fs::create_dir_all(parent)?;
    atomic_write_str(path, content)
}


/// Resolve the current user's home directory across Unix and Windows without returning a
/// fabricated relative path. Callers that need a fallback must choose it explicitly.
pub fn home_dir() -> Option<std::path::PathBuf> {
    if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
        if !home.as_os_str().is_empty() {
            return Some(home);
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").map(std::path::PathBuf::from) {
        if !profile.as_os_str().is_empty() {
            return Some(profile);
        }
    }
    let drive = std::env::var_os("HOMEDRIVE")?;
    let path = std::env::var_os("HOMEPATH")?;
    if drive.is_empty() || path.is_empty() {
        return None;
    }
    let mut combined = std::path::PathBuf::from(drive);
    combined.push(path);
    Some(combined)
}

/// Recursively copy directory contents. Optional `.DS_Store` skip and symlink skip.
pub fn copy_dir_recursive(
    src: &std::path::Path,
    dst: &std::path::Path,
    skip_ds_store: bool,
    skip_symlinks: bool,
) -> std::io::Result<usize> {
    if !src.exists() {
        return Ok(0);
    }
    std::fs::create_dir_all(dst)?;
    let mut copied = 0usize;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        if skip_ds_store && entry.file_name() == ".DS_Store" {
            continue;
        }
        let file_type = entry.file_type()?;
        if skip_symlinks && file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copied += copy_dir_recursive(&path, &target, skip_ds_store, skip_symlinks)?;
        } else if file_type.is_file() {
            std::fs::copy(&path, &target)?;
            copied += 1;
        }
    }
    Ok(copied)
}

/// Ensures `dir` and all missing parent directories exist.
pub fn ensure_dir(dir: impl AsRef<Path>) -> std::io::Result<()> {
    std::fs::create_dir_all(dir.as_ref())
}


fn ignore_not_found(result: std::io::Result<()>) -> std::io::Result<()> {
    match result {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Removes a regular file, treating an already-missing path as clean.
pub fn remove_file_if_exists(path: impl AsRef<Path>) -> std::io::Result<()> {
    ignore_not_found(std::fs::remove_file(path.as_ref()))
}

/// Removes a directory tree, treating an already-missing directory as clean.
pub fn remove_dir_all_if_exists(path: impl AsRef<Path>) -> std::io::Result<()> {
    ignore_not_found(std::fs::remove_dir_all(path.as_ref()))
}

/// Renames a file or directory through the single canonical storage facade.
pub fn rename_path(from: impl AsRef<Path>, to: impl AsRef<Path>) -> std::io::Result<()> {
    std::fs::rename(from.as_ref(), to.as_ref())
}

/// Copies a regular file through the single canonical storage facade.
pub fn copy_file(from: impl AsRef<Path>, to: impl AsRef<Path>) -> std::io::Result<u64> {
    std::fs::copy(from.as_ref(), to.as_ref())
}

/// Creates or truncates a file through the single canonical storage facade.
pub fn create_file(path: impl AsRef<Path>) -> std::io::Result<std::fs::File> {
    std::fs::File::create(path.as_ref())
}

/// Opens a file for append (creating it when missing) through the canonical storage facade.
pub fn open_append_file(path: impl AsRef<Path>) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().create(true).append(true).open(path.as_ref())
}
