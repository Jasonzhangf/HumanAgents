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
use std::sync::{Arc, Mutex};

pub struct JsonlStore {
    root_dir: PathBuf,
    path_locks: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
    seq_cache: Mutex<HashMap<PathBuf, u64>>,
}

impl JsonlStore {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        let root_dir = root_dir.into();
        let _ = fs::create_dir_all(&root_dir);
        Self {
            root_dir,
            path_locks: Mutex::new(HashMap::new()),
            seq_cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn task_dir(&self, task_id: &str) -> PathBuf {
        self.root_dir.join("tasks").join(task_id)
    }

}

#[cfg(test)]
use ha_types::{IndexCompressionTrigger, KernelError, TaskStage, TaskStatus};
#[cfg(test)]
use serde_json::Value;
#[cfg(test)]
use std::collections::BTreeMap;
#[cfg(test)]
use std::fs::OpenOptions;
#[cfg(test)]
use std::io::Write;
#[cfg(test)]
use uuid::Uuid;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tolerates_truncated_crash_line_and_enforces_cas_epoch() {
        let dir = std::env::temp_dir().join(format!("ha-store-test-{}", Uuid::new_v4().simple()));
        let store = JsonlStore::new(&dir);
        let (_, snap) = store
            .cas_task_transition("task-1", 0, "task.created", |_, _| {
                let mut m = BTreeMap::new();
                m.insert("title".into(), Value::String("demo".into()));
                m.insert("directive".into(), Value::String("run demo".into()));
                m.insert("currentOwner".into(), Value::String("proj:implicit".into()));
                m
            })
            .unwrap();
        assert_eq!(snap.owner_epoch, 1);

        // Append a truncated crash line
        let mut f = OpenOptions::new().append(true).open(store.journal_path("task-1")).unwrap();
        write!(f, "{{\"seq\":2,\"kind\":\"broken").unwrap();

        let rebuilt = store.rebuild_task_snapshot("task-1").unwrap();
        assert_eq!(rebuilt.title, "demo");
        assert_eq!(rebuilt.owner_epoch, 1);

        // Stale epoch must fail with CasConflict
        let err = store.cas_task_transition("task-1", 0, "task.updated", |_, _| BTreeMap::new()).unwrap_err();
        assert!(matches!(err, KernelError::CasConflict { expected: 0, actual: 1, .. }));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compresses_100_checkpoints_into_hierarchical_index_layer() {
        let dir = std::env::temp_dir().join(format!("ha-store-idx-{}", Uuid::new_v4().simple()));
        let store = JsonlStore::new(&dir);
        store
            .cas_task_transition("task-100", 0, "task.created", |_, _| {
                let mut m = BTreeMap::new();
                m.insert("title".into(), Value::String("long task".into()));
                m.insert("directive".into(), Value::String("run 105 turns".into()));
                m
            })
            .unwrap();
        for i in 1..=105u64 {
            let mut m = BTreeMap::new();
            m.insert("checkpointId".into(), Value::String(format!("ckpt-{i}")));
            m.insert("outcome".into(), Value::String("succeeded".into()));
            m.insert("summary".into(), Value::String(format!("step {i}")));
            m.insert("turnCount".into(), Value::from(i));
            store.append(&store.journal_path("task-100"), "checkpoint", m).unwrap();
        }
        let layers = store.ensure_hierarchical_checkpoint_index("task-100", 1000, 262_144).unwrap();
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].count, 100);
        assert_eq!(layers[0].trigger, IndexCompressionTrigger::Checkpoint100);
        assert_eq!(layers[0].from_checkpoint_id, "ckpt-1");
        assert_eq!(layers[0].to_checkpoint_id, "ckpt-100");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_explicit_waiting_never_assigns_user_as_owner_or_waiting_user_stage() {
        let dir = std::env::temp_dir().join(format!("ha-store-wait-{}", Uuid::new_v4().simple()));
        let store = JsonlStore::new(&dir);

        // 1) Implicit agent waiting MUST wait on upstream Explicit Agent, NEVER on user
        store
            .cas_task_transition("task-imp", 0, "task.created", |_, _| {
                let mut m = BTreeMap::new();
                m.insert("title".into(), Value::String("implicit task".into()));
                m.insert("directive".into(), Value::String("work".into()));
                m.insert("agentKey".into(), Value::String("proj-a:implicit".into()));
                m.insert("creatorId".into(), Value::String("proj-a:explicit".into()));
                m
            })
            .unwrap();
        let mut w_imp = BTreeMap::new();
        w_imp.insert("question".into(), Value::String("need manager decision".into()));
        w_imp.insert("askedBy".into(), Value::String("proj-a:implicit".into()));
        w_imp.insert("proxyAgent".into(), Value::String("proj-a:explicit".into()));
        store.append(&store.journal_path("task-imp"), "task.waiting", w_imp).unwrap();
        let snap_imp = store.rebuild_task_snapshot("task-imp").unwrap();
        assert_eq!(snap_imp.status, TaskStatus::Blocked);
        assert_eq!(snap_imp.stage, Some(TaskStage::BlockedEscalated));
        assert_eq!(snap_imp.current_owner.as_deref(), Some("proj-a:explicit"));
        assert!(snap_imp.pending_ask.is_none());

        // 2) Explicit agent waiting MAY wait on user (`WaitingUser` / `owner="user"`)
        store
            .cas_task_transition("task-exp", 0, "task.created", |_, _| {
                let mut m = BTreeMap::new();
                m.insert("title".into(), Value::String("explicit task".into()));
                m.insert("directive".into(), Value::String("ask human".into()));
                m.insert("agentKey".into(), Value::String("proj-a:explicit".into()));
                m
            })
            .unwrap();
        let mut w_exp = BTreeMap::new();
        w_exp.insert("question".into(), Value::String("please confirm".into()));
        w_exp.insert("askedBy".into(), Value::String("proj-a:explicit".into()));
        w_exp.insert("proxyAgent".into(), Value::String("proj-a:explicit".into()));
        store.append(&store.journal_path("task-exp"), "task.waiting", w_exp).unwrap();
        let snap_exp = store.rebuild_task_snapshot("task-exp").unwrap();
        assert_eq!(snap_exp.status, TaskStatus::Waiting);
        assert_eq!(snap_exp.stage, Some(TaskStage::WaitingUser));
        assert_eq!(snap_exp.current_owner.as_deref(), Some("user"));
        assert!(snap_exp.pending_ask.is_some());

        let _ = fs::remove_dir_all(&dir);
    }
}
