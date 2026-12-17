//! Single authoritative atomic file & JSON document persistence, stale `.tmp-*` orphan reaper,
//! and `(len, mtime_ns)` file-stamp cache operator for `ha-store`.
//! Eliminates dual-track raw JSON writes, process-global `OnceLock` mutex duplication,
//! and orphaned `<stem>.tmp-*` files on interrupted writes (BUG-proj-787818a8-0019).

use std::path::Path;
use std::sync::RwLock;
use std::time::UNIX_EPOCH;

pub use ha_types::{cleanup_stale_atomic_tmp_files, with_path_lock};

fn write_file_atomic_unlocked(path: &Path, content: &str) -> std::io::Result<()> {
    ha_types::atomic_write_str(path, content)
}

/// Atomically writes UTF-8 text to `path` under a per-path mutex with `fsync` + atomic rename,
/// automatically reaping any stale `.tmp-*` orphans for `path`.
pub fn write_file_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    with_path_lock(path, || write_file_atomic_unlocked(path, content))
}

/// Atomically serializes `value` as pretty JSON and writes it to `path` via `ha-store`.
pub fn write_json_document<T: serde::Serialize + ?Sized>(
    path: &Path,
    value: &T,
) -> std::io::Result<()> {
    let raw = serde_json::to_string_pretty(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_file_atomic(path, &raw)
}

fn read_json_document_unlocked<T: serde::de::DeserializeOwned>(
    path: &Path,
) -> std::io::Result<Option<T>> {
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str::<T>(&raw)
            .map(Some)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Reads and deserializes a JSON document from `path` under the per-path document mutex.
/// Returns `Ok(None)` when the file does not exist; surfaces I/O or JSON parse errors explicitly.
pub fn read_json_document<T: serde::de::DeserializeOwned>(
    path: &Path,
) -> std::io::Result<Option<T>> {
    with_path_lock(path, || read_json_document_unlocked(path))
}

/// Atomic read-modify-write on a JSON document under the per-path mutex (falls back to `T::default()`
/// if missing or corrupt so stateful runtime sidecar maps self-heal cleanly under one lock).
/// When `f(&mut state)` returns `(true, out)`, persists the mutated state atomically before releasing the lock.
pub fn mutate_json_document<T, R>(
    path: &Path,
    f: impl FnOnce(&mut T) -> (bool, R),
) -> std::io::Result<R>
where
    T: serde::Serialize + serde::de::DeserializeOwned + Default,
{
    with_path_lock(path, || {
        let mut state = read_json_document_unlocked::<T>(path)
            .ok()
            .flatten()
            .unwrap_or_default();
        let (should_write, out) = f(&mut state);
        if should_write {
            let raw = serde_json::to_string_pretty(&state)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            write_file_atomic_unlocked(path, &raw)?;
        }
        Ok(out)
    })
}

/// Computes a deterministic `(byte_len, modified_unix_nanos)` stamp for cache invalidation.
pub fn file_stamp(path: &Path) -> Option<(u64, u128)> {
    let meta = std::fs::metadata(path).ok()?;
    let modified_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((meta.len(), modified_nanos))
}

/// Shared `(byte_len, modified_unix_nanos)` stamped file projection cache (`bugs.jsonl`, `tickets.jsonl`, etc.).
pub struct StampedFileCache<T> {
    inner: RwLock<Option<((u64, u128), T)>>,
}

impl<T> Default for StampedFileCache<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> StampedFileCache<T> {
    pub const fn new() -> Self {
        Self {
            inner: RwLock::new(None),
        }
    }

    pub fn clear(&self) {
        *self.inner.write().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Returns `project(&cached)` on a stamp hit, or reloads via `loader()`, stores the fresh
    /// `(stamp, value)`, and returns `project(&fresh)`. Returns `None` when `path` does not exist.
    pub fn read_or_load_map<R>(
        &self,
        path: &Path,
        loader: impl FnOnce(&Path) -> T,
        project: impl FnOnce(&T) -> R,
    ) -> Option<R> {
        let stamp = file_stamp(path)?;
        {
            let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
            if let Some((cached_stamp, cached)) = guard.as_ref() {
                if *cached_stamp == stamp {
                    return Some(project(cached));
                }
            }
        }
        let loaded = loader(path);
        let out = project(&loaded);
        *self.inner.write().unwrap_or_else(|e| e.into_inner()) = Some((stamp, loaded));
        Some(out)
    }
}

