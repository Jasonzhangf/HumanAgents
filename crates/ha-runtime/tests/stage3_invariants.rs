use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{BugKind, TaskStatus};
use std::sync::Arc;

struct TestDir(std::path::PathBuf);

impl TestDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir(&path).expect("create isolated test directory");
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).expect("remove isolated test directory");
    }
}

#[tokio::test]
async fn stage3_concurrent_parent_close_vs_child_create_preserves_invariant() {
    let test_dir = TestDir::new("ha-stage3-race");
    let dir = &test_dir.0;
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("ws-race", dir.to_str().unwrap(), None, None);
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
            rt_close.close_task_by_actor_with_result(&pid_close, &actor_close, "succeeded", Some("closing parent"), None)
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
}

#[tokio::test]
async fn stage3_commit_before_broadcast_crash_recovers_from_persistent_ledger() {
    let test_dir = TestDir::new("ha-stage3-crash-recovery");
    let dir = &test_dir.0;
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));

    let (ticket_id, task_id, feature_id, proj_id, source_project_id) = {
        let rt = KernelRuntime::new(cfg.clone(), false);
        let ws = rt.create_workspace_with_machine("ws-crash", dir.to_str().unwrap(), None, None);
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let source_dir = dir.join("source");
        std::fs::create_dir(&source_dir).unwrap();
        let source_ws = rt.create_workspace_with_machine("ws-source", source_dir.to_str().unwrap(), None, None);
        let source_project_id = source_ws.projects[0].id.clone();
        assert_ne!(source_project_id, proj_id);
        let source_explicit = ha_types::default_explicit_agent_for_project(&source_project_id);
        let feature = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Feature,
                "Crash recovery persistence",
                "Committed cross-project work must survive restart",
                None,
                None,
                vec![],
                vec![],
                &explicit_key,
            )
            .unwrap();

        // Commit both a structured ticket and a task, then drop `rt` immediately without
        // consuming any SSE broadcast events (simulating crash between commit and broadcast).
        let tkt = rt
            .create_structured_ticket_with_wakeup_status_admitted(&proj_id, "feature", "Crash Recovery Ticket", "must survive commit-then-crash without broadcast", None, &source_explicit, None, &[feature.bug_id.clone()], None, false, None).map(|(rec, _)| rec)
            .unwrap();
        let task = rt
            .create_task(
                TaskCreateInput {
                    title: format!("Ticket [{}] Crash Recovery Task", tkt.ticket_id),
                    directive: "verify persistence".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key),
                    bug_ids: vec![feature.bug_id.clone()],
                    canonical_dispatch_kind: Some("feature".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        (
            tkt.ticket_id,
            task.snapshot.task_id,
            feature.bug_id,
            proj_id,
            source_project_id,
        )
    };

    // Cold restart on the exact same data_root: persistent ledger/journal is the sole source of truth.
    let rt_restarted = KernelRuntime::new(cfg, false);
    let recovered_tickets = rt_restarted.list_structured_tickets(None);
    assert!(
        recovered_tickets.iter().any(|t| t.ticket_id == ticket_id),
        "committed ticket must recover from tickets.jsonl after crash before broadcast"
    );
    let recovered_ticket = recovered_tickets
        .iter()
        .find(|t| t.ticket_id == ticket_id)
        .unwrap();
    assert_eq!(recovered_ticket.kind, "feature");
    assert_eq!(recovered_ticket.project_id, proj_id);
    assert_eq!(
        recovered_ticket.from_project_id.as_deref(),
        Some(source_project_id.as_str())
    );
    assert_eq!(recovered_ticket.bug_ids, vec![feature_id.clone()]);
    let recovered_feature = rt_restarted.get_bug(&feature_id).unwrap();
    assert_eq!(recovered_feature.kind, BugKind::Feature);
    assert_eq!(recovered_feature.project_id, proj_id);
    let recovered_task = rt_restarted
        .get_task(&task_id)
        .expect("committed task must recover from journal.jsonl after crash before broadcast");
    assert_eq!(recovered_task.snapshot.task_id, task_id);
    assert_eq!(recovered_task.snapshot.bug_ids, vec![feature_id]);
}
