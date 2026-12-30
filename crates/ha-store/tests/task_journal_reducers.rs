use std::collections::BTreeMap;
use serde_json::{json, Value};

fn temp_root(tag: &str) -> std::path::PathBuf {
    let dir = std::path::PathBuf::from(ha_types::test_tmp_root())
        .join(format!("ha-reducers-{tag}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn seed_running_task(store: &ha_store::JsonlStore, tid: &str) {
    let j = store.journal_path(tid);
    let mut created = BTreeMap::new();
    created.insert("title".into(), Value::String("t".into()));
    created.insert("directive".into(), Value::String("d".into()));
    store.append(&j, "task.created", created).unwrap();
    let mut started = BTreeMap::new();
    started.insert("status".into(), Value::String("running".into()));
    store.append(&j, "task.started", started).unwrap();
}

#[test]
fn stopped_event_folds_to_terminal_stopped_snapshot() {
    let dir = temp_root("stopped");
    let store = ha_store::JsonlStore::new(&dir);
    let tid = "task-stopped-1";
    seed_running_task(&store, tid);
    assert_eq!(store.rebuild_task_snapshot(tid).unwrap().status, ha_types::TaskStatus::Running);
    let j = store.journal_path(tid);
    store
        .append(&j, "task.stopped", BTreeMap::from([("reason".into(), json!("aborted_after_start"))]))
        .unwrap();
    let snap = store.rebuild_task_snapshot(tid).unwrap();
    assert_eq!(snap.status, ha_types::TaskStatus::Stopped);
    assert_eq!(snap.stage, Some(ha_types::TaskStage::Closed));
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn steered_event_reopens_queued_snapshot() {
    let dir = temp_root("steered");
    let store = ha_store::JsonlStore::new(&dir);
    let tid = "task-steered-1";
    seed_running_task(&store, tid);
    let j = store.journal_path(tid);
    store.append(&j, "task.steered", BTreeMap::new()).unwrap();
    let snap = store.rebuild_task_snapshot(tid).unwrap();
    assert_eq!(snap.status, ha_types::TaskStatus::Queued);
    assert_eq!(snap.stage, Some(ha_types::TaskStage::Executing));
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn corrupt_mid_file_line_is_surfaced_not_silently_dropped() {
    use std::io::Write;
    let dir = temp_root("corrupt");
    let store = ha_store::JsonlStore::new(&dir);
    let tid = "task-corrupt-1";
    seed_running_task(&store, tid);
    let j = store.journal_path(tid);
    {
        let mut f = std::fs::OpenOptions::new().append(true).open(&j).unwrap();
        writeln!(f, "{{this-is-not-json").unwrap();
    }
    let snap = store.rebuild_task_snapshot(tid).expect("snapshot still rebuilds prefix");
    assert_eq!(snap.status, ha_types::TaskStatus::Running);
    let marker = store
        .take_task_journal_corruption(tid)
        .expect("corrupt line must be recorded for boot anomaly reporting");
    assert!(marker.contains("corrupt mid-file"), "unexpected marker: {marker}");
    assert!(store.take_task_journal_corruption(tid).is_none());
    drop(std::fs::remove_dir_all(&dir));
}
