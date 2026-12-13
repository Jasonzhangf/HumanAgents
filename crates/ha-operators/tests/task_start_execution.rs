use ha_operators::task_ops::{task_create_op, task_start_execution_op, TaskCreateInput};
use ha_store::JsonlStore;
use ha_types::{JournalEntry, JournalSink, KernelError, TaskSnapshot};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use uuid::Uuid;

struct TestRoot(PathBuf);

impl TestRoot {
    fn new(tag: &str) -> Self {
        Self(std::env::temp_dir().join(format!("ha-{tag}-{}", Uuid::new_v4().simple())))
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

struct FailAt {
    inner: JsonlStore,
    event: &'static str,
}

impl JournalSink for FailAt {
    fn journal_path(&self, task_id: &str) -> PathBuf {
        self.inner.journal_path(task_id)
    }

    fn append(
        &self,
        path: &Path,
        kind: &str,
        data: BTreeMap<String, Value>,
    ) -> Result<JournalEntry, KernelError> {
        if kind == self.event {
            return Err(std::io::Error::other(format!("injected {kind} failure")).into());
        }
        self.inner.append(path, kind, data)
    }

    fn rebuild_task_snapshot(&self, task_id: &str) -> Option<TaskSnapshot> {
        self.inner.rebuild_task_snapshot(task_id)
    }

    fn cas_task_transition_box(
        &self,
        task_id: &str,
        expected_epoch: u64,
        kind: &str,
        build_data: Box<dyn FnOnce(Option<&TaskSnapshot>, u64) -> BTreeMap<String, Value> + '_>,
    ) -> Result<(JournalEntry, TaskSnapshot), KernelError> {
        if kind == self.event {
            return Err(std::io::Error::other(format!("injected {kind} failure")).into());
        }
        self.inner
            .cas_task_transition_box(task_id, expected_epoch, kind, build_data)
    }
}

fn task_input() -> TaskCreateInput {
    TaskCreateInput {
        title: "execution start persistence".into(),
        directive: "do not run unless start facts persist".into(),
        project_id: Some("p-start".into()),
        agent_key: Some("p-start:implicit".into()),
        ..Default::default()
    }
}

#[test]
fn stale_epoch_rejects_lease_and_never_appends_started() {
    let root = TestRoot::new("start-cas");
    let store = JsonlStore::new(&root.0);
    let task = task_create_op(&store, task_input()).unwrap();

    let err = task_start_execution_op(
        &store,
        &task.task_id,
        "p-start:implicit",
        task.owner_epoch - 1,
        false,
    )
    .unwrap_err();
    assert!(matches!(err, KernelError::CasConflict { .. }));
    let entries = store.replay(&store.journal_path(&task.task_id));
    assert!(!entries.iter().any(|entry| entry.kind == "task.lease_acquired"));
    assert!(!entries.iter().any(|entry| entry.kind == "task.started"));
}

#[test]
fn lease_journal_failure_returns_error_without_started_event() {
    let root = TestRoot::new("start-lease");
    let sink = FailAt {
        inner: JsonlStore::new(&root.0),
        event: "task.lease_acquired",
    };
    let task = task_create_op(&sink, task_input()).unwrap();

    let err = task_start_execution_op(
        &sink,
        &task.task_id,
        "p-start:implicit",
        task.owner_epoch,
        false,
    )
    .unwrap_err();
    assert!(matches!(err, KernelError::Io(_)));
    let entries = sink.inner.replay(&sink.journal_path(&task.task_id));
    assert!(!entries.iter().any(|entry| entry.kind == "task.lease_acquired"));
    assert!(!entries.iter().any(|entry| entry.kind == "task.started"));
}

#[test]
fn started_journal_failure_returns_error_after_preserving_lease_fact() {
    let root = TestRoot::new("start-event");
    let sink = FailAt {
        inner: JsonlStore::new(&root.0),
        event: "task.started",
    };
    let task = task_create_op(&sink, task_input()).unwrap();

    let err = task_start_execution_op(
        &sink,
        &task.task_id,
        "p-start:implicit",
        task.owner_epoch,
        false,
    )
    .unwrap_err();
    assert!(matches!(err, KernelError::Io(_)));
    let entries = sink.inner.replay(&sink.journal_path(&task.task_id));
    assert!(entries.iter().any(|entry| entry.kind == "task.lease_acquired"));
    assert!(!entries.iter().any(|entry| entry.kind == "task.started"));
}
