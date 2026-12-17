//! Owns append-only JSONL journals, checkpoint indexes, and task snapshot reconstruction.
//! JsonlStore is the entry point for the journal, checkpoint, and snapshot modules.
//! Persists ha-types data; runtime orchestration stays with callers and journals remain authoritative.
mod checkpoint;
mod document;
mod journal;
mod snapshot;

pub use checkpoint::CheckpointTail;

pub use document::{
    cleanup_stale_atomic_tmp_files, file_stamp, mutate_json_document, read_json_document,
    write_file_atomic, write_json_document, StampedFileCache,
};
pub use snapshot::{TaskJournalReducerRow, TASK_JOURNAL_REDUCER_TABLE};

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct JsonlStore {
    root_dir: PathBuf,
    path_locks: ha_types::WeakPathLockMap,
    seq_cache: Mutex<HashMap<PathBuf, u64>>,
    pub(crate) snapshot_cache: Mutex<HashMap<PathBuf, snapshot::CachedTaskSnapshotAcc>>,
}

impl JsonlStore {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        let root_dir = root_dir.into();
        let _ = fs::create_dir_all(&root_dir);
        Self {
            root_dir,
            path_locks: ha_types::WeakPathLockMap::new(),
            seq_cache: Mutex::new(HashMap::new()),
            snapshot_cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn task_dir(&self, task_id: &str) -> PathBuf {
        self.root_dir.join("tasks").join(task_id)
    }

}


