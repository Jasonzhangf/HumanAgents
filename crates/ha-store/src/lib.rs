// @evolution:slow-bedrock
//! Owns append-only JSONL journals, checkpoint indexes, and task snapshot reconstruction.
//! JsonlStore is the entry point for the journal, checkpoint, and snapshot modules.
//! Persists ha-types data; runtime orchestration stays with callers and journals remain authoritative.
mod archive_pack;
mod checkpoint;
mod document;
mod journal;
mod snapshot;
pub mod state_table;

pub use checkpoint::CheckpointTail;
pub use state_table::TypedStateTable;

pub use document::{
    cleanup_stale_atomic_tmp_files, ensure_dir_exists, file_stamp, mutate_json_document,
    read_json_document, remove_dir_all_if_exists, remove_file_if_exists, write_file_atomic,
    write_json_document, IncrementalJsonlFoldCache, StampedFileCache,
};
pub use snapshot::{has_task_journal_reducer, snapshot_after_checkpoint};

use std::borrow::Borrow;
use std::collections::HashMap;
use std::fs;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(crate) const DEFAULT_SEQ_CACHE_CAPACITY: usize = 4096;
pub(crate) const DEFAULT_FILE_META_CACHE_CAPACITY: usize = 4096;
pub(crate) const DEFAULT_SNAPSHOT_CACHE_CAPACITY: usize = 2048;

/// Bounded map that evicts the oldest ~25% of entries by recency clock when full,
/// avoiding periodic full-cache clear storms under long-running multi-task workloads.
pub(crate) struct BoundedLruMap<K, V> {
    entries: HashMap<K, (u64, V)>,
    clock: u64,
    capacity: usize,
}

impl<K: Eq + Hash + Clone, V> BoundedLruMap<K, V> {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            clock: 0,
            capacity: capacity.max(1),
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    pub(crate) fn get<Q: ?Sized>(&mut self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq,
    {
        let tick = self.next_tick();
        self.entries.get_mut(key).map(|(last_used, value)| {
            *last_used = tick;
            &*value
        })
    }

    #[cfg(test)]
    pub(crate) fn peek<Q: ?Sized>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq,
    {
        self.entries.get(key).map(|(_, value)| value)
    }

    #[cfg(test)]
    pub(crate) fn contains_key<Q: ?Sized>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Hash + Eq,
    {
        self.entries.contains_key(key)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn remove<Q: ?Sized>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq,
    {
        self.entries.remove(key).map(|(_, value)| value)
    }

    pub(crate) fn insert(&mut self, key: K, value: V) {
        if self.entries.len() >= self.capacity && !self.entries.contains_key(&key) {
            let evict_count = (self.capacity / 4).max(1).min(self.entries.len());
            let mut ages: Vec<(u64, K)> = self
                .entries
                .iter()
                .map(|(k, (ts, _))| (*ts, k.clone()))
                .collect();
            ages.select_nth_unstable_by_key(evict_count - 1, |(ts, _)| *ts);
            for (_, victim) in ages.into_iter().take(evict_count) {
                self.entries.remove(&victim);
            }
        }
        let tick = self.next_tick();
        self.entries.insert(key, (tick, value));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileMeta {
    #[cfg(unix)]
    pub dev: u64,
    #[cfg(unix)]
    pub ino: u64,
    pub len: u64,
    pub modified_ns: u128,
}

impl FileMeta {
    pub fn from_metadata(meta: &fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        #[cfg(unix)]
        let (dev, ino) = (meta.dev(), meta.ino());
        #[cfg(not(unix))]
        let (dev, ino) = (0u64, 0u64);

        let modified_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);

        FileMeta {
            #[cfg(unix)]
            dev,
            #[cfg(unix)]
            ino,
            len: meta.len(),
            modified_ns,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboundJournalKind {
    Input,
    Wake,
    Provider,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboundJournalFact {
    pub index: usize,
    pub seq: u64,
    pub kind: InboundJournalKind,
    pub source: Option<String>,
    pub delivery_event_id: Option<String>,
    pub is_steer: bool,
    pub is_answer: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JournalInputScan {
    pub total_entries: usize,
    pub last_started_seq: u64,
    pub presented_live_seq: u64,
    pub presented_notice_seq: u64,
    pub inbound: Vec<InboundJournalFact>,
}

pub(crate) struct CachedJournalInputScan {
    pub dev: u64,
    pub ino: u64,
    pub committed_offset: u64,
    pub scan: JournalInputScan,
}

pub struct JsonlStore {
    root_dir: PathBuf,
    path_locks: ha_types::WeakPathLockMap,
    seq_cache: Mutex<BoundedLruMap<PathBuf, u64>>,
    pub(crate) snapshot_cache: Mutex<BoundedLruMap<PathBuf, snapshot::CachedTaskSnapshotAcc>>,
    pub(crate) input_scan_cache: Mutex<BoundedLruMap<PathBuf, CachedJournalInputScan>>,
    file_meta_cache: Mutex<BoundedLruMap<PathBuf, FileMeta>>,
    corrupt_journal_cache: Mutex<HashMap<PathBuf, String>>,
    pub(crate) archive_index_cache: Mutex<Option<archive_pack::ArchivePackIndex>>,
}

impl JsonlStore {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        Self::with_capacities(
            root_dir,
            DEFAULT_SEQ_CACHE_CAPACITY,
            DEFAULT_FILE_META_CACHE_CAPACITY,
            DEFAULT_SNAPSHOT_CACHE_CAPACITY,
        )
    }

    pub fn with_capacities(
        root_dir: impl Into<PathBuf>,
        seq_cap: usize,
        meta_cap: usize,
        snapshot_cap: usize,
    ) -> Self {
        let root_dir = root_dir.into();
        if let Err(e) = fs::create_dir_all(&root_dir) {
            eprintln!("Warning: failed to create store root dir {}: {e}", root_dir.display());
        }
        Self {
            root_dir,
            path_locks: ha_types::WeakPathLockMap::new(),
            seq_cache: Mutex::new(BoundedLruMap::new(seq_cap.max(1))),
            snapshot_cache: Mutex::new(BoundedLruMap::new(snapshot_cap.max(1))),
            input_scan_cache: Mutex::new(BoundedLruMap::new(snapshot_cap.max(1))),
            file_meta_cache: Mutex::new(BoundedLruMap::new(meta_cap.max(1))),
            corrupt_journal_cache: Mutex::new(HashMap::new()),
            archive_index_cache: Mutex::new(None),
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn task_dir(&self, task_id: &str) -> PathBuf {
        self.root_dir.join("tasks").join(task_id)
    }

}


/// Purges expired internal runtime temporary spills under `data_root/.ha-tmp` and `data_root/tmp`
/// older than `min_age_secs` (clamped >= 60s). Never touches user source workspaces or git worktrees.
pub fn cleanup_expired_runtime_temp_spills(
    data_root: &std::path::Path,
    min_age_secs: u64,
) -> (usize, u64) {
    let effective_age = std::time::Duration::from_secs(min_age_secs.max(60));
    let now = std::time::SystemTime::now();
    let mut removed_files = 0usize;
    let mut freed_bytes = 0u64;
    for sub in [".ha-tmp", "tmp"] {
        let dir = data_root.join(sub);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let is_expired = meta
                .modified()
                .ok()
                .and_then(|mtime| now.duration_since(mtime).ok())
                .is_some_and(|age| age >= effective_age);
            if is_expired && std::fs::remove_file(&path).is_ok() {
                removed_files = removed_files.saturating_add(1);
                freed_bytes = freed_bytes.saturating_add(meta.len());
            }
        }
    }
    (removed_files, freed_bytes)
}

#[cfg(test)]
mod bounded_lru_tests {
    use super::BoundedLruMap;

    #[test]
    fn bounded_lru_evicts_oldest_quarter_and_preserves_hot_entries() {
        let mut map = BoundedLruMap::new(8);
        for i in 0..8 {
            map.insert(format!("k{i}"), i);
        }
        // Touch k0 and k1 so they become the most recently used entries.
        assert_eq!(map.get("k0"), Some(&0));
        assert_eq!(map.get("k1"), Some(&1));

        // Inserting k8 when full (cap=8) must evict 2 oldest (k2, k3), keeping hot k0/k1.
        map.insert("k8".into(), 8);
        assert_eq!(map.len(), 7);
        assert!(map.contains_key("k0"));
        assert!(map.contains_key("k1"));
        assert!(!map.contains_key("k2"));
        assert!(!map.contains_key("k3"));
        assert!(map.contains_key("k8"));
    }
}


