//! Canonical zero-dependency atomic file write & stale `.tmp*` orphan reaper shared across all crates.
//! Eliminates scattered manual `.tmp + fs::rename` implementations in `ha-config`, `ha-store`,
//! `ha-operators`, and `ha-server` while respecting unidirectional crate layering.

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
pub const DEFAULT_STALE_TMP_MIN_AGE: Duration = Duration::from_secs(60);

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
    let _ = cleanup_stale_atomic_tmp_files(path, DEFAULT_STALE_TMP_MIN_AGE);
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
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    drop(f);
    #[cfg(unix)]
    if let Some(mode) = unix_mode {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = unix_mode;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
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
