//! Owns append-only JSONL journals, checkpoint indexes, and task snapshot reconstruction.
//! JsonlStore is the entry point for the journal, checkpoint, and snapshot modules.
//! Persists ha-types data; runtime orchestration stays with callers and journals remain authoritative.
mod archive_pack;
mod checkpoint;
mod document;
mod journal;
mod snapshot;
#[cfg(test)]
mod snapshot_z3i_whitebox;
pub mod state_table;

pub use checkpoint::CheckpointTail;
pub use state_table::TypedStateTable;

pub use document::{
    cleanup_stale_atomic_tmp_files, file_stamp, mutate_json_document, read_json_document,
    write_file_atomic, write_json_document, IncrementalJsonlFoldCache, StampedFileCache,
};
pub use snapshot::{snapshot_after_checkpoint, TaskJournalReducerRow, TASK_JOURNAL_REDUCER_TABLE};

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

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

pub struct JsonlStore {
    root_dir: PathBuf,
    path_locks: ha_types::WeakPathLockMap,
    seq_cache: Mutex<HashMap<PathBuf, u64>>,
    pub(crate) snapshot_cache: Mutex<HashMap<PathBuf, snapshot::CachedTaskSnapshotAcc>>,
    file_meta_cache: Mutex<HashMap<PathBuf, FileMeta>>,
    pub(crate) archive_index_cache: Mutex<Option<archive_pack::ArchivePackIndex>>,
}

impl JsonlStore {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        let root_dir = root_dir.into();
        if let Err(e) = fs::create_dir_all(&root_dir) {
            eprintln!("Warning: failed to create store root dir {}: {e}", root_dir.display());
        }
        Self {
            root_dir,
            path_locks: ha_types::WeakPathLockMap::new(),
            seq_cache: Mutex::new(HashMap::new()),
            snapshot_cache: Mutex::new(HashMap::new()),
            file_meta_cache: Mutex::new(HashMap::new()),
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


