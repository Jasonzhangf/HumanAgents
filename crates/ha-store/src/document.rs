// @evolution:slow-bedrock
//! Single authoritative atomic file & JSON document persistence, stale `.tmp-*` orphan reaper,
//! and `(len, mtime_ns)` file-stamp cache operator for `ha-store`.
//! Eliminates dual-track raw JSON writes, process-global `OnceLock` mutex duplication,
//! and orphaned `<stem>.tmp-*` files on interrupted writes (BUG-proj-787818a8-0019).

use std::path::Path;
use std::sync::RwLock;
use std::time::UNIX_EPOCH;

pub use ha_types::{cleanup_stale_atomic_tmp_files, with_path_lock};

pub(crate) fn write_file_atomic_unlocked(path: &Path, content: &str) -> std::io::Result<()> {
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

/// Ensures `path` exists as a directory, delegating direct filesystem effects to `ha-store`.
pub fn ensure_dir_exists(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)
}

/// Removes a file if present; a missing file is treated as already clean.
pub fn remove_file_if_exists(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Removes a directory tree if present; a missing directory is treated as already clean.
pub fn remove_dir_all_if_exists(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

pub(crate) fn read_json_document_unlocked<T: serde::de::DeserializeOwned>(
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

/// Atomic read-modify-write on a JSON document under the per-path mutex.
/// Falls back to `T::default()` ONLY when the file does not exist (`ErrorKind::NotFound`);
/// fails fast on I/O or JSON parse errors so corrupt documents are never silently wiped.
/// When `f(&mut state)` returns `(true, out)`, persists the mutated state atomically before releasing the lock.
pub fn mutate_json_document<T, R>(
    path: &Path,
    f: impl FnOnce(&mut T) -> (bool, R),
) -> std::io::Result<R>
where
    T: serde::Serialize + serde::de::DeserializeOwned + Default,
{
    with_path_lock(path, || {
        let mut state = read_json_document_unlocked::<T>(path)?.unwrap_or_default();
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IncrementalFileIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    len: u64,
    modified_ns: u128,
}

impl IncrementalFileIdentity {
    fn from_meta(meta: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let modified_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        Self {
            #[cfg(unix)]
            dev: meta.dev(),
            #[cfg(unix)]
            ino: meta.ino(),
            len: meta.len(),
            modified_ns,
        }
    }

    #[cfg(unix)]
    fn same_inode(&self, other: &Self) -> bool {
        self.dev == other.dev && self.ino == other.ino
    }

    #[cfg(not(unix))]
    fn same_inode(&self, _other: &Self) -> bool {
        false
    }
}

struct CachedIncrementalFold<A, P> {
    ident: IncrementalFileIdentity,
    consumed_len: u64,
    acc: A,
    projected: std::sync::Arc<P>,
}

/// Append-aware incremental JSONL ledger fold cache (`tickets.jsonl`, `bugs.jsonl`).
pub struct IncrementalJsonlFoldCache<A, P> {
    inner: RwLock<Option<CachedIncrementalFold<A, P>>>,
}

impl<A, P> Default for IncrementalJsonlFoldCache<A, P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<A, P> IncrementalJsonlFoldCache<A, P> {
    pub const fn new() -> Self {
        Self {
            inner: RwLock::new(None),
        }
    }

    pub fn clear(&self) {
        *self.inner.write().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn read_or_fold(
        &self,
        path: &Path,
        init_acc: impl FnOnce() -> A,
        mut apply_entry: impl FnMut(&mut A, ha_types::JournalEntry),
        finalize: impl FnOnce(&A) -> P,
    ) -> Option<std::sync::Arc<P>> {
        use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};

        let meta = std::fs::metadata(path).ok()?;
        let cur = IncrementalFileIdentity::from_meta(&meta);
        {
            let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
            if let Some(cached) = guard.as_ref() {
                if cached.ident.same_inode(&cur)
                    && cached.consumed_len == cur.len
                    && cached.ident.modified_ns == cur.modified_ns
                {
                    return Some(std::sync::Arc::clone(&cached.projected));
                }
            }
        }

        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let meta = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(_) => {
                *guard = None;
                return None;
            }
        };
        let cur = IncrementalFileIdentity::from_meta(&meta);
        if let Some(cached) = guard.as_ref() {
            if cached.ident.same_inode(&cur)
                && cached.consumed_len == cur.len
                && cached.ident.modified_ns == cur.modified_ns
            {
                return Some(std::sync::Arc::clone(&cached.projected));
            }
        }

        let mut file = std::fs::File::open(path).ok()?;

        let can_append = guard.as_ref().is_some_and(|cached| {
            cached.ident.same_inode(&cur)
                && cached.consumed_len > 0
                && cur.len > cached.consumed_len
        });

        if can_append {
            let cached = guard.as_mut().expect("checked is_some_and");
            if file.seek(SeekFrom::Start(cached.consumed_len)).is_ok() {
                let delta_cap = (cur.len.saturating_sub(cached.consumed_len)) as usize;
                let mut buf = Vec::with_capacity(delta_cap);
                if file.read_to_end(&mut buf).is_ok() {
                    let valid_end = buf
                        .iter()
                        .rposition(|&b| b == b'\n')
                        .map(|idx| idx + 1)
                        .unwrap_or(0);
                    if valid_end == 0 {
                        return Some(std::sync::Arc::clone(&cached.projected));
                    }
                    let text = String::from_utf8_lossy(&buf[..valid_end]);
                    for line in text.lines() {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Ok(entry) = serde_json::from_str::<ha_types::JournalEntry>(trimmed) {
                            apply_entry(&mut cached.acc, entry);
                        }
                    }
                    cached.consumed_len += valid_end as u64;
                    if cached.consumed_len == cur.len {
                        cached.ident = cur;
                    } else {
                        cached.ident.len = cached.consumed_len;
                    }
                    let proj = std::sync::Arc::new(finalize(&cached.acc));
                    cached.projected = std::sync::Arc::clone(&proj);
                    return Some(proj);
                }
            }
        }

        // Full streaming replay from byte 0 (initial boot, atomic rename, truncation, or overwrite).
        file.seek(SeekFrom::Start(0)).ok()?;
        let mut reader = BufReader::new(file);
        let mut acc = init_acc();
        let mut consumed_len = 0u64;
        let mut raw_line = String::new();
        loop {
            raw_line.clear();
            match reader.read_line(&mut raw_line) {
                Ok(0) => break,
                Ok(n) => {
                    if !raw_line.ends_with('\n') {
                        // Do not advance `consumed_len` past an unterminated trailing partial line;
                        // wait until the writer completes the line (matching append path behavior).
                        break;
                    }
                    consumed_len += n as u64;
                    let trimmed = raw_line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(entry) = serde_json::from_str::<ha_types::JournalEntry>(trimmed) {
                        apply_entry(&mut acc, entry);
                    }
                }
                Err(_) => break,
            }
        }
        let proj = std::sync::Arc::new(finalize(&acc));
        let mut ident = cur;
        ident.len = consumed_len;
        *guard = Some(CachedIncrementalFold {
            ident,
            consumed_len,
            acc,
            projected: std::sync::Arc::clone(&proj),
        });
        Some(proj)
    }
}

#[cfg(test)]
mod incremental_fold_tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn mk_line(seq: u64, key: &str, val: i64) -> String {
        let entry = ha_types::JournalEntry {
            seq,
            ts: "2026-12-17T00:00:00Z".into(),
            kind: "item.set".into(),
            data: BTreeMap::from([
                ("k".into(), json!(key)),
                ("v".into(), json!(val)),
            ]),
        };
        format!("{}\n", serde_json::to_string(&entry).unwrap())
    }

    #[test]
    fn incremental_fold_cache_appends_tail_only_and_reloads_on_atomic_replace() {
        let dir = std::env::temp_dir().join(format!(
            "ha-inc-fold-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ledger.jsonl");
        std::fs::write(&path, format!("{}{}", mk_line(1, "a", 10), mk_line(2, "b", 20))).unwrap();

        let cache: IncrementalJsonlFoldCache<BTreeMap<String, i64>, Vec<(String, i64)>> =
            IncrementalJsonlFoldCache::new();
        let folded_entries = AtomicUsize::new(0);

        let load = |c: &IncrementalJsonlFoldCache<BTreeMap<String, i64>, Vec<(String, i64)>>| {
            c.read_or_fold(
                &path,
                BTreeMap::new,
                |acc, e| {
                    folded_entries.fetch_add(1, Ordering::SeqCst);
                    let k = e.data["k"].as_str().unwrap().to_string();
                    let v = e.data["v"].as_i64().unwrap();
                    acc.insert(k, v);
                },
                |acc| acc.iter().map(|(k, v)| (k.clone(), *v)).collect(),
            )
            .unwrap()
        };

        let r1 = load(&cache);
        assert_eq!(*r1, vec![("a".into(), 10), ("b".into(), 20)]);
        assert_eq!(folded_entries.load(Ordering::SeqCst), 2);

        let r2 = load(&cache);
        assert!(std::sync::Arc::ptr_eq(&r1, &r2));
        assert_eq!(folded_entries.load(Ordering::SeqCst), 2);

        {
            let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
            f.write_all(mk_line(3, "a", 99).as_bytes()).unwrap();
            f.flush().unwrap();
        }
        let r3 = load(&cache);
        assert_eq!(*r3, vec![("a".into(), 99), ("b".into(), 20)]);
        assert_eq!(
            folded_entries.load(Ordering::SeqCst),
            3,
            "append must fold only the 1 newly appended line"
        );

        write_file_atomic(&path, &mk_line(1, "z", 7)).unwrap();
        let r4 = load(&cache);
        assert_eq!(*r4, vec![("z".into(), 7)]);
        assert_eq!(folded_entries.load(Ordering::SeqCst), 4);

        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!("warning: failed to remove test temp dir {}: {err}", dir.display());
        }
    }

    #[test]
    fn mutate_json_document_fails_fast_on_corrupt_json_without_wiping_file() {
        let dir = std::env::temp_dir().join(format!(
            "ha-mutate-corrupt-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        let corrupt = "{ not valid json";
        std::fs::write(&path, corrupt).unwrap();

        let err = mutate_json_document::<BTreeMap<String, String>, ()>(&path, |map| {
            map.insert("k".into(), "v".into());
            (true, ())
        })
        .expect_err("corrupt JSON must fail fast instead of silently resetting to default");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            corrupt,
            "corrupt file contents must not be overwritten"
        );

        let missing = dir.join("missing.json");
        let created = mutate_json_document::<BTreeMap<String, String>, usize>(&missing, |map| {
            map.insert("ok".into(), "1".into());
            (true, map.len())
        })
        .expect("missing file should initialize from T::default()");
        assert_eq!(created, 1);

        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!("warning: failed to remove test temp dir {}: {err}", dir.display());
        }
    }

    #[test]
    fn incremental_fold_full_replay_waits_for_unterminated_trailing_line() {
        let dir = std::env::temp_dir().join(format!(
            "ha-inc-partial-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ledger.jsonl");
        let complete = mk_line(1, "a", 10);
        let full_second = mk_line(2, "b", 20);
        let partial_split = full_second.len() / 2;
        std::fs::write(
            &path,
            format!("{}{}", complete, &full_second[..partial_split]),
        )
        .unwrap();

        let cache: IncrementalJsonlFoldCache<BTreeMap<String, i64>, Vec<(String, i64)>> =
            IncrementalJsonlFoldCache::new();
        let load = |c: &IncrementalJsonlFoldCache<BTreeMap<String, i64>, Vec<(String, i64)>>| {
            c.read_or_fold(
                &path,
                BTreeMap::new,
                |acc, e| {
                    let k = e.data["k"].as_str().unwrap().to_string();
                    let v = e.data["v"].as_i64().unwrap();
                    acc.insert(k, v);
                },
                |acc| acc.iter().map(|(k, v)| (k.clone(), *v)).collect(),
            )
            .unwrap()
        };

        let r1 = load(&cache);
        assert_eq!(*r1, vec![("a".into(), 10)]);

        {
            let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
            f.write_all(full_second[partial_split..].as_bytes()).unwrap();
            f.flush().unwrap();
        }
        let r2 = load(&cache);
        assert_eq!(*r2, vec![("a".into(), 10), ("b".into(), 20)]);

        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!("warning: failed to remove test temp dir {}: {err}", dir.display());
        }
    }
}

