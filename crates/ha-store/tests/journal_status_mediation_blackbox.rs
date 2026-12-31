use std::collections::BTreeMap;
use serde_json::{json, Value};

const SNAPSHOT_SOURCE: &str = include_str!("../src/snapshot.rs");

fn temp_root(tag: &str) -> std::path::PathBuf {
    let dir = std::path::PathBuf::from(ha_types::test_tmp_root())
        .join(format!("ha-journal-mediation-{tag}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn seed_running_task(store: &ha_store::JsonlStore, tid: &str) {
    let j = store.journal_path(tid);
    let mut created = BTreeMap::new();
    created.insert("title".into(), Value::String("t".into()));
    created.insert("directive".into(), Value::String("d".into()));
    store.append(&j, "task.created", created).unwrap();
    store
        .append(
            &j,
            "task.started",
            BTreeMap::from([("status".into(), Value::String("running".into()))]),
        )
        .unwrap();
}

#[test]
fn snapshot_reducers_delegate_task_status_to_shared_table() {
    for needle in [
        "closed_task_journal_trigger",
        "TaskJournalStatusTrigger::Stopped",
        "TaskJournalStatusTrigger::Steered",
    ] {
        assert!(
            SNAPSHOT_SOURCE.contains(needle),
            "snapshot reducer must route through shared journal status table: {needle}"
        );
    }
    for forbidden in [
        "s.status = TaskStatus::",
        "s.status = mux::mux2_lazy(",
    ] {
        assert!(
            !SNAPSHOT_SOURCE.contains(forbidden),
            "snapshot reducer must not handwrite status decision: {forbidden}"
        );
    }
    let steered = SNAPSHOT_SOURCE
        .split("fn reduce_steered(")
        .nth(1)
        .expect("reduce_steered must exist")
        .split("\nfn ")
        .next()
        .unwrap();
    assert!(
        !steered.contains("s.stage != Some(TaskStage::Closed)"),
        "reduce_steered must not handwrite its own stage guard"
    );
}

#[test]
fn closed_outcomes_fold_through_shared_status_table() {
    let dir = temp_root("closed-table");
    let store = ha_store::JsonlStore::new(&dir);
    for (idx, outcome, expected) in [
        (1, Some("failed"), ha_types::TaskStatus::Failed),
        (2, Some("stopped"), ha_types::TaskStatus::Stopped),
        (3, Some("succeeded"), ha_types::TaskStatus::Succeeded),
        (4, None, ha_types::TaskStatus::Succeeded),
    ] {
        let tid = format!("task-closed-{idx}");
        seed_running_task(&store, &tid);
        let mut data = BTreeMap::new();
        if let Some(outcome) = outcome {
            data.insert("outcome".into(), json!(outcome));
        }
        let j = store.journal_path(&tid);
        store.append(&j, "task.closed", data).unwrap();
        let snap = store.rebuild_task_snapshot(&tid).unwrap();
        assert_eq!(snap.status, expected, "outcome={outcome:?}");
        assert_eq!(snap.stage, Some(ha_types::TaskStage::Closed));
    }
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn steered_does_not_requeue_closed_or_succeeded_task() {
    let dir = temp_root("steered-guard");
    let store = ha_store::JsonlStore::new(&dir);
    for (idx, outcome, expected) in [
        (1, "failed", ha_types::TaskStatus::Failed),
        (2, "succeeded", ha_types::TaskStatus::Succeeded),
        (3, "stopped", ha_types::TaskStatus::Stopped),
    ] {
        let tid = format!("task-steered-guard-{idx}");
        seed_running_task(&store, &tid);
        let j = store.journal_path(&tid);
        store
            .append(
                &j,
                "task.closed",
                BTreeMap::from([("outcome".into(), json!(outcome))]),
            )
            .unwrap();
        store.append(&j, "task.steered", BTreeMap::new()).unwrap();
        let snap = store.rebuild_task_snapshot(&tid).unwrap();
        assert_eq!(snap.status, expected, "outcome={outcome}");
        assert_eq!(snap.stage, Some(ha_types::TaskStage::Closed));
    }
    drop(std::fs::remove_dir_all(&dir));
}
