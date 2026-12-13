use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::{task_acquire_lease_op, task_handoff_op, TaskCreateInput};
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{JournalEntry, JournalSink, KernelError, TaskSnapshot, TaskStage, TaskStatus};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};
use std::{fs, path::PathBuf, sync::Arc, time::Duration};

struct Root(PathBuf);

impl Drop for Root {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn fixture() -> (Root, Arc<KernelRuntime>, String) {
    let root = Root(std::env::temp_dir().join(format!("ha-lease-{}", uuid::Uuid::new_v4())));
    fs::create_dir(&root.0).unwrap();
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "lease admission".into(),
                directive: "run once".into(),
                project_id: Some("lease".into()),
                agent_key: Some("lease:implicit".into()),
                initial_owner: Some("lease:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    (root, rt, task.snapshot.task_id)
}

// Current-thread Tokio cannot poll the scheduled turn until the test awaits.
// Race the scheduler's cached candidate against a committed journal change.
async fn reject_after_pick(change: impl FnOnce(&KernelRuntime, &str)) {
    let (_root, rt, id) = fixture();
    let mut events = rt.subscribe_events();
    rt.enqueue(&id).unwrap();
    change(&rt, &id);
    let path = rt.store.journal_path(&id);
    let before = rt.store.rebuild_task_snapshot(&id).unwrap();
    let count = rt.store.count_journal_entries(&path);
    let event = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let e = events.recv().await.unwrap();
            if e["data"]["taskId"] == id {
                break e;
            }
        }
    })
    .await
    .unwrap();
    let after = rt.store.rebuild_task_snapshot(&id).unwrap();
    let effects: Vec<_> = rt
        .store
        .replay(&path)
        .into_iter()
        .skip(count)
        .map(|e| e.kind)
        .collect();
    assert!(
        effects.is_empty(),
        "unauthorized journal effects {effects:?}, event {event}"
    );
    assert_eq!(event["kind"], "task.state_anomaly", "{event}");
    assert!(event["data"]["message"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));
    assert_eq!(after.turn_count, 0);
    assert_eq!(after.status, before.status);
    assert_eq!(after.owner_epoch, before.owner_epoch);
    assert_eq!(
        rt.get_task(&id).unwrap().snapshot.current_owner,
        before.current_owner
    );
    while let Ok(e) = events.try_recv() {
        assert_ne!(e["kind"], "task.started");
    }
}

#[tokio::test]
async fn stale_enqueue_cannot_schedule_the_handoff_recipient() {
    let (_root, rt, id) = fixture();
    let epoch = rt.get_task(&id).unwrap().snapshot.owner_epoch;
    task_handoff_op(
        &rt.store,
        &id,
        "lease:implicit",
        "lease:explicit",
        epoch,
        TaskStage::Executing,
        None,
        None,
    )
    .unwrap();
    let path = rt.store.journal_path(&id);
    let before = rt.store.count_journal_entries(&path);
    let result = rt.enqueue(&id);
    tokio::task::yield_now().await;
    assert_eq!(rt.store.count_journal_entries(&path), before);
    assert!(matches!(result, Err(KernelError::CasConflict { .. })));
}

#[test]
fn independent_handles_cannot_both_acquire_the_same_epoch() {
    let (root, rt, id) = fixture();
    let epoch = rt.get_task(&id).unwrap().snapshot.owner_epoch;
    let other = ha_store::JsonlStore::new(&root.0);
    let barrier = std::sync::Barrier::new(2);
    let acquire = |store: &ha_store::JsonlStore| {
        barrier.wait();
        task_acquire_lease_op(store, &id, "lease:implicit", epoch, false)
    };
    let results = std::thread::scope(|scope| {
        let a = scope.spawn(|| acquire(&rt.store));
        let b = acquire(&other);
        [a.join().unwrap(), b]
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, Err(KernelError::CasConflict { .. })))
            .count(),
        1
    );
}

#[tokio::test]
async fn handoff_before_start_preserves_new_owner_without_model_effects() {
    reject_after_pick(|rt, id| {
        let epoch = rt.get_task(id).unwrap().snapshot.owner_epoch;
        task_handoff_op(
            &rt.store,
            id,
            "lease:implicit",
            "lease:explicit",
            epoch,
            TaskStage::Executing,
            None,
            None,
        )
        .unwrap();
    })
    .await;
}

#[tokio::test]
async fn handoff_published_after_pick_does_not_transfer_the_old_slot() {
    reject_after_pick(|rt, id| {
        let epoch = rt.get_task(id).unwrap().snapshot.owner_epoch;
        task_handoff_op(
            &rt.store,
            id,
            "lease:implicit",
            "lease:explicit",
            epoch,
            TaskStage::Executing,
            None,
            None,
        )
        .unwrap();
        rt.commit_task_state_and_broadcast(id, "task.updated", serde_json::json!({}))
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn stop_before_poll_does_not_acquire_or_count_a_turn() {
    let (_root, rt, id) = fixture();
    rt.enqueue(&id).unwrap();
    let stopped = rt
        .stop_task(&id, "cancel before poll")
        .await
        .unwrap()
        .snapshot;
    assert_eq!(stopped.status, TaskStatus::Stopped);
    assert_eq!(stopped.turn_count, 0);
    assert!(rt
        .store
        .replay(&rt.store.journal_path(&id))
        .iter()
        .all(|e| !matches!(
            e.kind.as_str(),
            "task.lease_acquired" | "task.started" | "model.text"
        )));
}

#[tokio::test]
async fn waiting_without_epoch_change_blocks_stale_admission() {
    reject_after_pick(|rt, id| {
        rt.store
            .append(
                &rt.store.journal_path(id),
                "task.waiting",
                Default::default(),
            )
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn unwritable_journal_never_broadcasts_started() {
    reject_after_pick(|rt, id| {
        let path = rt.store.journal_path(id);
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(path, permissions).unwrap();
    })
    .await;
}

#[tokio::test]
async fn interrupted_start_is_recovered_without_a_phantom_turn() {
    use ha_operators::fsm::{evaluate_task_transition, task_fsm_op::StartFailure, TaskOp};
    use ha_operators::task_ops::task_start_op;

    // Keep the real store CAS and reducer. Fail only the following start append.
    struct RejectStart<'a>(&'a dyn JournalSink);
    impl JournalSink for RejectStart<'_> {
        fn journal_path(&self, id: &str) -> PathBuf {
            self.0.journal_path(id)
        }
        fn rebuild_task_snapshot(&self, id: &str) -> Option<TaskSnapshot> {
            self.0.rebuild_task_snapshot(id)
        }
        fn cas_task_transition_box(
            &self,
            id: &str,
            epoch: u64,
            kind: &str,
            data: Box<dyn FnOnce(Option<&TaskSnapshot>, u64) -> BTreeMap<String, Value> + '_>,
        ) -> Result<(JournalEntry, TaskSnapshot), KernelError> {
            self.0.cas_task_transition_box(id, epoch, kind, data)
        }
        fn append(
            &self,
            _: &Path,
            kind: &str,
            _: BTreeMap<String, Value>,
        ) -> Result<JournalEntry, KernelError> {
            assert_eq!(kind, "task.started");
            Err(KernelError::Io(std::io::ErrorKind::PermissionDenied.into()))
        }
    }

    let (root, rt, id) = fixture();
    let current = rt.store.rebuild_task_snapshot(&id).unwrap();
    let plan =
        evaluate_task_transition(&current, TaskOp::StartExecution, &Default::default()).unwrap();
    let mut incompatible = plan.clone();
    incompatible.next_status = ha_types::TaskStatus::Waiting;
    incompatible.next_stage = Some(ha_types::TaskStage::WaitingUser);
    let path = rt.store.journal_path(&id);
    let before = std::fs::read(&path).unwrap();
    let refusal = rt.store.with_task_journal(&id, |journal| {
        task_start_op(journal, &current, "lease:implicit", &incompatible)
    }).unwrap().unwrap_err();
    assert!(matches!(refusal, (StartFailure::Admission, KernelError::Invalid(_))));
    assert_eq!(std::fs::read(path).unwrap(), before);
    assert!(rt.store.rebuild_task_snapshot(&id).unwrap().active_lease.is_none());
    let error = rt
        .store
        .with_task_journal(&id, |journal| {
            task_start_op(&RejectStart(journal), &current, "lease:implicit", &plan)
        })
        .unwrap()
        .unwrap_err();
    assert!(matches!(error, (StartFailure::Started, KernelError::Io(_))));
    let interrupted = rt.store.rebuild_task_snapshot(&id).unwrap();
    assert!(interrupted.active_lease.is_some());
    assert_eq!(interrupted.turn_count, 0);
    assert!(rt
        .store
        .replay(&rt.store.journal_path(&id))
        .iter()
        .all(|e| !matches!(e.kind.as_str(), "task.started" | "model.text")));
    drop(rt);

    let recovered = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        false,
    );
    let mut events = recovered.subscribe_events();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let e = events.recv().await.unwrap();
            if e["kind"] == "task.updated" && e["data"]["taskId"] == id {
                break;
            }
        }
    })
    .await
    .unwrap();
    let done = recovered.store.rebuild_task_snapshot(&id).unwrap();
    assert_eq!(done.status, TaskStatus::Succeeded);
    assert_eq!(done.turn_count, 1);
    assert_eq!(done.checkpoint.unwrap().turn_count, 1);
}

#[tokio::test]
async fn successful_turn_commits_one_start_before_model() {
    let (_root, rt, id) = fixture();
    let mut events = rt.subscribe_events();
    rt.enqueue(&id).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let e = events.recv().await.unwrap();
            if e["kind"] == "task.updated" && e["data"]["taskId"] == id {
                break;
            }
        }
    })
    .await
    .unwrap();
    let snap = rt.store.rebuild_task_snapshot(&id).unwrap();
    assert_eq!(snap.status, TaskStatus::Succeeded);
    assert_eq!(snap.turn_count, 1);
    assert_eq!(snap.checkpoint.unwrap().turn_count, 1);
    let effects: Vec<_> = rt
        .store
        .replay(&rt.store.journal_path(&id))
        .into_iter()
        .map(|e| e.kind)
        .filter(|k| {
            matches!(
                k.as_str(),
                "task.lease_acquired" | "task.started" | "model.text"
            )
        })
        .collect();
    assert_eq!(
        effects,
        ["task.lease_acquired", "task.started", "model.text"]
    );
}
