use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::TaskStatus;
use std::sync::Arc;

#[tokio::test]
async fn stage3_concurrent_parent_close_vs_child_create_preserves_invariant() {
    let dir = std::env::temp_dir().join(format!(
        "ha-stage3-race-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace("ws-race", dir.to_str().unwrap());
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
    let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

    for round in 0..8 {
        let parent = rt
            .create_task(
                TaskCreateInput {
                    title: format!("Parent Task {round}"),
                    directive: "Coordinate children".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    creator_id: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let parent_id = parent.snapshot.task_id.clone();

        // Concurrently attempt to close the parent while spawning a child under it.
        let rt_close = Arc::clone(&rt);
        let pid_close = parent_id.clone();
        let actor_close = explicit_key.clone();
        let h_close = tokio::spawn(async move {
            rt_close.close_task_by_actor(&pid_close, &actor_close, Some("closing parent"))
        });

        let rt_child = Arc::clone(&rt);
        let pid_child = parent_id.clone();
        let proj_child = proj_id.clone();
        let exp_child = explicit_key.clone();
        let imp_child = implicit_key.clone();
        let h_child = tokio::spawn(async move {
            rt_child.create_task(
                TaskCreateInput {
                    title: format!("Concurrent Child {round}"),
                    directive: "Run under parent".into(),
                    project_id: Some(proj_child),
                    agent_key: Some(imp_child),
                    creator_id: Some(exp_child),
                    parent_task_id: Some(pid_child),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
        });

        let close_res = h_close.await.unwrap();
        let child_res = h_child.await.unwrap();

        // Strict atomic invariant: parent close and child create MUST be mutually exclusive.
        // Either child won first (so parent close rejects due to live child), or parent close
        // won first (so child create rejects due to closed parent).
        assert!(
            !(close_res.is_ok() && child_res.is_ok()),
            "round {round}: concurrent parent close and child create MUST NOT both succeed"
        );
        assert!(
            close_res.is_ok() || child_res.is_ok(),
            "round {round}: at least one of the concurrent operations must succeed"
        );
        if close_res.is_ok() {
            let parent_after = rt.get_task(&parent_id).unwrap();
            assert_eq!(parent_after.snapshot.status, TaskStatus::Succeeded);
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn stage3_commit_before_broadcast_crash_recovers_from_persistent_ledger() {
    let dir = std::env::temp_dir().join(format!(
        "ha-stage3-crash-recovery-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));

    let (ticket_id, task_id) = {
        let rt = KernelRuntime::new(cfg.clone(), false);
        let ws = rt.create_workspace("ws-crash", dir.to_str().unwrap());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);

        // Commit both a structured ticket and a task, then drop `rt` immediately without
        // consuming any SSE broadcast events (simulating crash between commit and broadcast).
        let tkt = rt
            .create_structured_ticket(
                &proj_id,
                "feature",
                "Crash Recovery Ticket",
                "must survive commit-then-crash without broadcast",
                None,
                &explicit_key,
                None,
            )
            .unwrap();
        let task = rt
            .create_task(
                TaskCreateInput {
                    title: format!("Ticket [{}] Crash Recovery Task", tkt.ticket_id),
                    directive: "verify persistence".into(),
                    project_id: Some(proj_id),
                    agent_key: Some(explicit_key),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        (tkt.ticket_id, task.snapshot.task_id)
    };

    // Cold restart on the exact same data_root: persistent ledger/journal is the sole source of truth.
    let rt_restarted = KernelRuntime::new(cfg, false);
    let recovered_tickets = rt_restarted.list_structured_tickets(None);
    assert!(
        recovered_tickets.iter().any(|t| t.ticket_id == ticket_id),
        "committed ticket must recover from tickets.jsonl after crash before broadcast"
    );
    let recovered_task = rt_restarted
        .get_task(&task_id)
        .expect("committed task must recover from journal.jsonl after crash before broadcast");
    assert_eq!(recovered_task.snapshot.task_id, task_id);

    let _ = std::fs::remove_dir_all(&dir);
}
