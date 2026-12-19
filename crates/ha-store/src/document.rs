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

/// Reads UTF-8 text from `path`, returning `Some(trimmed)` when the file exists and is non-empty.
pub fn read_trimmed_text_file(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Resolves an existing deliverable report file path across absolute path, task cwd, project cwd, and data root.
pub fn resolve_existing_report_file(
    rp: &str,
    task_cwd: Option<&str>,
    project_cwd: &str,
    data_root: &Path,
) -> Option<std::path::PathBuf> {
    let trimmed = rp.trim();
    if trimmed.is_empty() {
        return None;
    }
    let direct = Path::new(trimmed);
    if direct.is_absolute() {
        return direct.is_file().then(|| direct.to_path_buf());
    }
    for base in [task_cwd.unwrap_or(""), project_cwd] {
        let b = base.trim();
        if !b.is_empty() {
            let cand = Path::new(b).join(trimmed);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    let data_cand = data_root.join(trimmed);
    data_cand.is_file().then_some(data_cand)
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

    fn same_inode(&self, other: &Self) -> bool {
        #[cfg(unix)]
        {
            self.dev == other.dev && self.ino == other.ino
        }
        #[cfg(not(unix))]
        {
            let _ = other;
            true
        }
    }
}

fn hash_prefix_bytes(bytes: &[u8]) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

struct CachedIncrementalFold<A, P> {
    ident: IncrementalFileIdentity,
    consumed_len: u64,
    head_len: usize,
    head_hash: u64,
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
        let mut head_buf = [0u8; 256];
        let head_n = file.read(&mut head_buf).unwrap_or(0);

        let can_append = guard.as_ref().is_some_and(|cached| {
            cached.ident.same_inode(&cur)
                && cached.consumed_len > 0
                && cur.len > cached.consumed_len
                && head_n >= cached.head_len
                && hash_prefix_bytes(&head_buf[..cached.head_len]) == cached.head_hash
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
                    cached.head_len = head_n;
                    cached.head_hash = hash_prefix_bytes(&head_buf[..head_n]);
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
            head_len: head_n,
            head_hash: hash_prefix_bytes(&head_buf[..head_n]),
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

        let _ = std::fs::remove_dir_all(&dir);
    }
}

