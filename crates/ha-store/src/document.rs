//! Single authoritative atomic file & JSON document persistence, stale `.tmp-*` orphan reaper,
//! and `(len, mtime_ns)` file-stamp cache operator for `ha-store`.
//! Eliminates dual-track raw JSON writes, process-global `OnceLock` mutex duplication,
//! and orphaned `<stem>.tmp-*` files on interrupted writes (BUG-proj-787818a8-0019).

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DEFAULT_STALE_TMP_MIN_AGE: Duration = Duration::from_secs(60);

fn document_path_lock(path: &Path) -> Arc<Mutex<()>> {
    static DOC_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let map = DOC_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(
        guard
            .entry(path.to_path_buf())
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    )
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

fn write_file_atomic_unlocked(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _ = cleanup_stale_atomic_tmp_files(path, DEFAULT_STALE_TMP_MIN_AGE);
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
    let mut f = std::fs::File::create(&tmp)?;
    if let Err(e) = f.write_all(content.as_bytes()).and_then(|_| f.sync_all()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    drop(f);
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Atomically writes UTF-8 text to `path` under a per-path mutex with `fsync` + atomic rename,
/// automatically reaping any stale `.tmp-*` orphans for `path`.
pub fn write_file_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    let lock = document_path_lock(path);
    let _write_guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    write_file_atomic_unlocked(path, content)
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
    let lock = document_path_lock(path);
    let _read_guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    read_json_document_unlocked(path)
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
    let lock = document_path_lock(path);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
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

    /// Maps the cached value with `project` if `path` exists and its `file_stamp` matches.
    /// Returns `None` if `path` is missing or the cache is cold/stale.
    pub fn map_if_fresh<R>(&self, path: &Path, project: impl FnOnce(&T) -> R) -> Option<R> {
        let stamp = file_stamp(path)?;
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let (cached_stamp, cached) = guard.as_ref()?;
        (*cached_stamp == stamp).then(|| project(cached))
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn write_and_read_json_document_roundtrip_and_surface_parse_errors() {
        let dir = std::env::temp_dir().join(format!(
            "ha-store-doc-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let doc_path = dir.join("state.json");
        assert!(read_json_document::<Value>(&doc_path).unwrap().is_none());
        write_json_document(&doc_path, &json!({ "epoch": 7, "ok": true })).unwrap();
        let loaded: Option<Value> = read_json_document(&doc_path).unwrap();
        assert_eq!(loaded.unwrap()["epoch"], 7);

        std::fs::write(&doc_path, "{corrupt json").unwrap();
        assert!(read_json_document::<Value>(&doc_path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mutate_json_document_reaps_stale_tmp_orphans_and_stamped_cache_invalidates_on_write() {
        let dir = std::env::temp_dir().join(format!(
            "ha-store-orphan-cache-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let doc_path = dir.join("agent-inbox.json");
        let orphan_tmp = dir.join("agent-inbox.tmp-deadbeef01234567");
        std::fs::write(&orphan_tmp, "interrupted").unwrap();
        assert_eq!(cleanup_stale_atomic_tmp_files(&doc_path, Duration::ZERO), 1);
        assert!(!orphan_tmp.exists());

        let count_after = mutate_json_document::<HashMap<String, u64>, u64>(&doc_path, |m| {
            let v = m.entry("k".into()).or_insert(0);
            *v += 3;
            (true, *v)
        })
        .unwrap();
        assert_eq!(count_after, 3);

        let cache = StampedFileCache::<HashMap<String, u64>>::new();
        let loads = std::cell::Cell::new(0usize);
        let first = cache
            .read_or_load_map(
                &doc_path,
                |p| {
                    loads.set(loads.get() + 1);
                    read_json_document::<HashMap<String, u64>>(p)
                        .unwrap()
                        .unwrap_or_default()
                },
                |m| m.get("k").copied().unwrap_or(0),
            )
            .unwrap();
        assert_eq!(first, 3);
        assert_eq!(loads.get(), 1);

        let second = cache
            .read_or_load_map(
                &doc_path,
                |_| {
                    loads.set(loads.get() + 1);
                    HashMap::new()
                },
                |m| m.get("k").copied().unwrap_or(0),
            )
            .unwrap();
        assert_eq!(second, 3);
        assert_eq!(loads.get(), 1);

        mutate_json_document::<HashMap<String, u64>, ()>(&doc_path, |m| {
            m.insert("extra_key".into(), 99);
            (true, ())
        })
        .unwrap();
        let third = cache
            .read_or_load_map(
                &doc_path,
                |p| {
                    loads.set(loads.get() + 1);
                    read_json_document::<HashMap<String, u64>>(p)
                        .unwrap()
                        .unwrap_or_default()
                },
                |m| m.get("extra_key").copied().unwrap_or(0),
            )
            .unwrap();
        assert_eq!(third, 99);
        assert_eq!(loads.get(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
