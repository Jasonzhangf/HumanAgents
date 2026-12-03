use ha_operators::context_op::assemble_turn_system_prompt;
use ha_operators::retry_op::{run_with_retry, RetryError};
use ha_operators::task_ops::{task_close_op, task_create_op, task_handoff_op, TaskCreateInput};
use ha_store::JsonlStore;
use ha_types::{KernelError, TaskStage};
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn gate_ontology_task_close_forbidden_for_pure_executor() {
    let dir = std::env::temp_dir().join(format!("ha-ont-gate-{}", uuid::Uuid::new_v4().simple()));
    let store = JsonlStore::new(&dir);
    let created = task_create_op(
        &store,
        TaskCreateInput {
            title: "Build gate".into(),
            directive: "Implement".into(),
            project_id: Some("p1".into()),
            creator_id: Some("p1:explicit".into()),
            initial_owner: Some("p1:implicit".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // Pure worker/executor cannot self-close a parent-created task
    let res = task_close_op(&store, &created.task_id, "p1:implicit", &[], "succeeded", None);
    assert!(
        matches!(res, Err(KernelError::TaskCloseForbidden { .. })),
        "Expected TaskCloseForbidden, got {res:?}"
    );

    // Creator can close
    let closed = task_close_op(&store, &created.task_id, "p1:explicit", &[], "succeeded", Some("ok")).unwrap();
    assert_eq!(closed.closed_by.as_deref(), Some("p1:explicit"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gate_ontology_cas_epoch_rejects_stale_handoff() {
    let dir = std::env::temp_dir().join(format!("ha-cas-gate-{}", uuid::Uuid::new_v4().simple()));
    let store = JsonlStore::new(&dir);
    let created = task_create_op(
        &store,
        TaskCreateInput {
            title: "CAS check".into(),
            directive: "Check epoch".into(),
            project_id: Some("p1".into()),
            creator_id: Some("p1:explicit".into()),
            ..Default::default()
        },
    )
    .unwrap();
    // Stale epoch 0 must fail
    let stale = task_handoff_op(
        &store,
        &created.task_id,
        "p1:explicit",
        "p1:implicit",
        0,
        TaskStage::Executing,
        None,
        None,
    );
    assert!(matches!(stale, Err(KernelError::CasConflict { .. })));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_ontology_retry_exhausts_10_attempts_without_losing_identity() {
    let attempts = AtomicUsize::new(0);
    let res: Result<(), RetryError> = run_with_retry(
        10,
        1,
        |_| {
            attempts.fetch_add(1, Ordering::SeqCst);
            async {
                Err(RetryError {
                    code: "429".into(),
                    message: "transient 429".into(),
                    retryable: true,
                })
            }
        },
        |_, _, _| {},
    )
    .await;
    assert!(res.is_err());
    assert_eq!(attempts.load(Ordering::SeqCst), 11);
}

#[test]
fn gate_ontology_control_plane_never_leaks_into_model_prompt() {
    let dir = std::env::temp_dir().join(format!("ha-ctrl-gate-{}", uuid::Uuid::new_v4().simple()));
    let store = JsonlStore::new(&dir);
    let snap = task_create_op(
        &store,
        TaskCreateInput {
            title: "Control isolation".into(),
            directive: "Run".into(),
            project_id: Some("p1".into()),
            creator_id: Some("p1:explicit".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let prompt = assemble_turn_system_prompt("BASE ROLE", "MEM", &snap);
    assert!(!prompt.contains("ownerEpoch"));
    assert!(!prompt.contains("activeLease"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_ontology_steer_produces_convergence_checkpoint() {
    let dir = std::env::temp_dir().join(format!("ha-steer-gate-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Steer test".into(),
                directive: "Run long work".into(),
                ..Default::default()
            },
            false,
        )
        .unwrap();
    let tid = created.snapshot.task_id.clone();
    let stopped = rt.stop_task(&tid, "user_steer").await.unwrap();
    assert_eq!(stopped.snapshot.status, ha_types::TaskStatus::Stopped);
    assert!(
        stopped.snapshot.checkpoint.is_some(),
        "steer/stop must commit a convergence checkpoint, not merely cancel"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
