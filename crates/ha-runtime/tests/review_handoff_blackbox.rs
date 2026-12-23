use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::{task_create_op, TaskCreateInput};
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{SubagentRole, TaskKind, TaskStatus, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;

fn args(value: Value) -> BTreeMap<String, Value> {
    value
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

// Exercise the public task admission path through a real scheduler completion. The result must
// reach the waiting parent with one durable event identity; DAG observation must not add a second
// ordinary progress message to the parent agent inbox.
#[tokio::test]
async fn scheduled_child_return_wakes_once_without_dag_inbox_duplicate() {
    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) { std::fs::remove_dir_all(&self.0).expect("remove test runtime"); }
    }
    let root = TestRoot(std::env::temp_dir().join(format!("ha-flow-wake-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&root.0).unwrap();
    let rt = KernelRuntime::new(resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()), provider: Some("fake".into()), ..Default::default()
    })), false);
    let ws = rt.create_workspace_with_machine("flow wake", &root.0.to_string_lossy(), None, None);
    let project = &ws.projects[0].id;
    let explicit = ha_types::default_explicit_agent_for_project(project);
    let implicit = ha_types::default_implicit_agent_for_project(project);
    let parent = rt.create_task(TaskCreateInput {
        title: "Manager parent".into(), directive: "收取结果".into(),
        project_id: Some(project.clone()), creator_id: Some(explicit.clone()),
        agent_key: Some(explicit.clone()), initial_owner: Some(explicit.clone()),
        ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap().snapshot;
    let child = rt.create_task(TaskCreateInput {
        title: "Worker result".into(), directive: "完成独立结果".into(),
        project_id: Some(project.clone()), creator_id: Some(explicit.clone()),
        parent_task_id: Some(parent.task_id.clone()), agent_key: Some(implicit.clone()),
        initial_owner: Some(implicit), task_kind: Some(TaskKind::Fast), ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap().snapshot;
    rt.enqueue(&child.task_id).unwrap();

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let has_input = rt.store.replay(&rt.store.journal_path(&parent.task_id)).iter()
                .any(|event| event.kind == "task.input");
            if has_input { break; }
            tokio::task::yield_now().await;
        }
    }).await.expect("scheduled child result did not reach parent");

    let inputs = rt.store.replay(&rt.store.journal_path(&parent.task_id)).into_iter()
        .filter(|event| event.kind == "task.input").collect::<Vec<_>>();
    assert_eq!(inputs.len(), 1, "one child delivery must create one parent input");
    let returned_child = rt.store.rebuild_task_snapshot(&child.task_id).unwrap();
    assert_eq!(inputs[0].data.get("deliveryEventId").and_then(Value::as_str),
        Some(returned_child.checkpoint.as_ref().unwrap().checkpoint_id.as_str()));
    assert!(rt.list_inbox_items(Some(&explicit), None, true).is_empty(),
        "DAG re-evaluation must remain an observation and not duplicate the parent wake as inbox progress");
}

// A successful intermediate result with a runnable dependent belongs to the DAG. The Manager
// should wake only when the independent final node returns its completed result.
#[tokio::test]
async fn automatic_successor_consumes_intermediate_result_without_manager_wake() {
    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) { std::fs::remove_dir_all(&self.0).expect("remove test runtime"); }
    }
    let root = TestRoot(std::env::temp_dir().join(format!("ha-flow-auto-successor-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&root.0).unwrap();
    let rt = KernelRuntime::new(resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()), provider: Some("fake".into()), ..Default::default()
    })), true);
    let ws = rt.create_workspace_with_machine("flow successor", &root.0.to_string_lossy(), None, None);
    let project = &ws.projects[0].id;
    let explicit = ha_types::default_explicit_agent_for_project(project);
    let implicit = ha_types::default_implicit_agent_for_project(project);
    let manager = rt.create_task(TaskCreateInput {
        title: "Manager plan".into(), directive: "Run the planned chain".into(),
        project_id: Some(project.clone()), creator_id: Some(explicit.clone()),
        agent_key: Some(explicit.clone()), initial_owner: Some(explicit.clone()),
        ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap().snapshot;
    let worker = rt.create_task(TaskCreateInput {
        title: "Intermediate worker".into(), directive: "Complete intermediate result".into(),
        project_id: Some(project.clone()), creator_id: Some(explicit.clone()),
        parent_task_id: Some(manager.task_id.clone()), agent_key: Some(implicit.clone()),
        initial_owner: Some(implicit.clone()), task_kind: Some(TaskKind::Fast), ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap().snapshot;
    let final_node = rt.create_task(TaskCreateInput {
        title: "Final worker".into(), directive: "Complete final planned work".into(),
        project_id: Some(project.clone()), creator_id: Some(explicit.clone()),
        parent_task_id: Some(manager.task_id.clone()), agent_key: Some(implicit.clone()),
        initial_owner: Some(implicit.clone()), task_kind: Some(TaskKind::Fast),
        depends_on: vec![worker.task_id.clone()],
        ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap().snapshot;
    rt.enqueue(&final_node.task_id).unwrap();
    rt.resume_task_by_actor(&worker.task_id, &implicit).unwrap();

    let reached_acceptance = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let task = rt.store.rebuild_task_snapshot(&final_node.task_id).unwrap();
            match task.status {
                TaskStatus::Succeeded => break,
                TaskStatus::Failed | TaskStatus::Stopped | TaskStatus::ReadyForReview => panic!(
                    "automatic successor did not complete successfully: status={:?} error={:?} outcome={:?} checkpoint={:?}",
                    task.status, task.error, task.delivery_outcome, task.checkpoint
                ),
                _ => tokio::task::yield_now().await,
            }
        }
    }).await.is_ok();
    assert!(reached_acceptance, "automatic successor did not complete: final={:?} worker={:?}",
        rt.store.rebuild_task_snapshot(&final_node.task_id),
        rt.store.rebuild_task_snapshot(&worker.task_id));

    let worker_snapshot = rt.store.rebuild_task_snapshot(&worker.task_id).unwrap();
    let final_snapshot = rt.store.rebuild_task_snapshot(&final_node.task_id).unwrap();
    assert_eq!(final_snapshot.status, TaskStatus::Succeeded,
        "the automatic successor must complete successfully");
    let final_checkpoint = final_snapshot.checkpoint.as_ref()
        .expect("the final worker must persist its completed result checkpoint");
    assert_eq!(final_checkpoint.outcome, "succeeded",
        "the final worker checkpoint must record a successful result");
    assert!(!final_checkpoint.summary.trim().is_empty(),
        "the acceptance node must return an actual result summary");
    let manager_inputs = rt.store.replay(&rt.store.journal_path(&manager.task_id)).into_iter()
        .filter(|event| event.kind == "task.input").collect::<Vec<_>>();
    assert_eq!(manager_inputs.len(), 1,
        "the Manager must not receive one wake for the intermediate result and another for the final result");
    assert_eq!(
        manager_inputs[0].data.get("deliveryEventId").and_then(Value::as_str),
        Some(final_checkpoint.checkpoint_id.as_str()),
        "the only Manager wake must identify the final node's completed result"
    );
    assert_ne!(
        manager_inputs[0].data.get("deliveryEventId").and_then(Value::as_str),
        worker_snapshot.checkpoint.as_ref().map(|checkpoint| checkpoint.checkpoint_id.as_str()),
        "the intermediate checkpoint must not wake the Manager"
    );
}

// The live trace showed a parent reporting success while its Worker was still
// running. Exercise the same turn.end entry and durable replay without a model.
#[tokio::test]
async fn delegated_turn_end_keeps_parent_live_until_worker_returns() {
    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) { std::fs::remove_dir_all(&self.0).expect("remove test runtime"); }
    }
    let root = TestRoot(std::env::temp_dir().join(format!("ha-standby-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&root.0).unwrap();
    let config = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()), provider: Some("fake".into()), ..Default::default()
    }));
    let rt = KernelRuntime::new(config, false);
    let ws = rt.create_workspace_with_machine("standby", &root.0.to_string_lossy(), None, None);
    let project = &ws.projects[0].id;
    let explicit = ha_types::default_explicit_agent_for_project(project);
    let implicit = ha_types::default_implicit_agent_for_project(project);
    let parent = rt.create_task(TaskCreateInput {
        title: "编排父任务".into(), directive: "等候 Worker 交回".into(),
        project_id: Some(project.clone()), creator_id: Some(explicit),
        agent_key: Some(implicit.clone()), initial_owner: Some(implicit.clone()),
        task_kind: Some(TaskKind::Fast), ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap().snapshot;
    let child = rt.create_task(TaskCreateInput {
        title: "Worker".into(), directive: "执行后交回".into(),
        project_id: Some(project.clone()), creator_id: Some(implicit.clone()),
        parent_task_id: Some(parent.task_id.clone()),
        agent_key: Some(implicit.clone()), initial_owner: Some(implicit.clone()),
        subagent_role: Some(SubagentRole::Worker), task_kind: Some(TaskKind::Fast),
        ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap().snapshot;
    let end = rt.handle_kernel_tool(&parent.task_id, &parent, &implicit, &ToolCall {
        call_id: "parent-standby".into(), name: "turn.end".into(),
        arguments: args(json!({"outcome":"succeeded", "summary":"已派发，等候结果"})),
    }, &[]).await.unwrap();
    assert!(end.ok, "{}", end.output);
    assert_eq!(serde_json::from_str::<Value>(&end.output).unwrap()["standbyWaitingChildren"], true);
    let waiting = rt.store.rebuild_task_snapshot(&parent.task_id).unwrap();
    assert_eq!(waiting.status, ha_types::TaskStatus::Waiting,
        "delegated standby must not become a successful task or emit a completion notification");
    assert_eq!(waiting.current_owner.as_deref(), Some(implicit.as_str()));
    assert!(waiting.pending_approval.is_none());
    assert_ne!(waiting.stage, Some(ha_types::TaskStage::Closed));
    drop(rt);
    let rt = KernelRuntime::new(resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()), provider: Some("fake".into()), ..Default::default()
    })), false);
    assert_eq!(rt.get_task(&parent.task_id).unwrap().snapshot.status, ha_types::TaskStatus::Waiting);
    let ended = rt.handle_kernel_tool(&child.task_id, &child, &implicit, &ToolCall {
        call_id: "worker-return".into(), name: "turn.end".into(),
        arguments: args(json!({"outcome":"succeeded", "summary":"Worker 已完成"})),
    }, &[]).await.unwrap();
    assert!(ended.ok, "{}", ended.output);
    // Actual completion notifications run in finalize_turn (covered by its
    // focused test). Use the public delivery entry to check waiting admission.
    let delivery = rt.handle_kernel_tool(&child.task_id,
        &rt.get_task(&child.task_id).unwrap().snapshot, &implicit, &ToolCall {
            call_id: "worker-delivery".into(), name: "swarm.send".into(),
            arguments: args(json!({"taskId":parent.task_id, "message":"Worker 已完成",
                "deliveryMode":"queue", "deliveryEventId":"worker-return-1"})),
        }, &[]).await.unwrap();
    assert!(delivery.ok, "{}", delivery.output);
    let awakened = rt.store.rebuild_task_snapshot(&parent.task_id).unwrap();
    assert_eq!(awakened.status, ha_types::TaskStatus::Queued);
    assert!(rt.store.replay(&rt.store.journal_path(&parent.task_id)).iter()
        .any(|e| e.kind == "task.input"));
}

// Standby and stop had separate coverage. Their composition must not leave a
// resumable parent behind when a queued child is cancelled with it.
async fn stopped_delegated_standby_rejects_late_delivery(cancel_session: bool) {
    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).expect("remove cancellation runtime");
        }
    }
    let root = TestRoot(std::env::temp_dir().join(format!("ha-cancel-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&root.0).unwrap();
    let config = || resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()), provider: Some("fake".into()), ..Default::default()
    }));
    let rt = KernelRuntime::new(config(), false);
    let ws = rt.create_workspace_with_machine("cancel standby", &root.0.to_string_lossy(), None, None);
    let project = &ws.projects[0].id;
    let explicit = ha_types::default_explicit_agent_for_project(project);
    let implicit = ha_types::default_implicit_agent_for_project(project);
    let parent = rt.create_task(TaskCreateInput {
        title: "等候 Worker 的父任务".into(), directive: "保留子任务执行责任".into(),
        project_id: Some(project.clone()), creator_id: Some(explicit),
        agent_key: Some(implicit.clone()), initial_owner: Some(implicit.clone()),
        task_kind: Some(TaskKind::Fast), ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap().snapshot;
    let child = rt.create_task(TaskCreateInput {
        title: "待取消的 Worker".into(), directive: "执行后交回".into(),
        project_id: Some(project.clone()), creator_id: Some(implicit.clone()),
        parent_task_id: Some(parent.task_id.clone()),
        agent_key: Some(implicit.clone()), initial_owner: Some(implicit.clone()),
        subagent_role: Some(SubagentRole::Worker), task_kind: Some(TaskKind::Fast),
        write_scope: vec!["src/cancel-owned.rs".into()], ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap().snapshot;
    rt.enqueue(&child.task_id).unwrap();
    let ended = rt.handle_kernel_tool(&parent.task_id, &parent, &implicit, &ToolCall {
        call_id: "standby-before-cancel".into(), name: "turn.end".into(),
        arguments: args(json!({"outcome":"succeeded", "summary":"已派发，等候子任务交回"})),
    }, &[]).await.unwrap();
    assert!(ended.ok, "{}", ended.output);
    assert_eq!(rt.store.rebuild_task_snapshot(&parent.task_id).unwrap().status, ha_types::TaskStatus::Waiting);
    // The real turn loop rebuilds the journal in finalize_turn. This library
    // consumer commits that same journal state before issuing the user command.
    rt.commit_task_state_and_broadcast(&parent.task_id, "task.updated", json!({})).unwrap();

    if cancel_session {
        // ACP session/cancel uses this public runtime entry.
        let cancelled = rt.stop_agent_cascade(&implicit, "user cancelled standby").await;
        assert_eq!(cancelled["ok"], true, "{cancelled}");
        let stopped = cancelled["stoppedTaskIds"].as_array().unwrap();
        for id in [&parent.task_id, &child.task_id] {
            assert!(stopped.contains(&json!(id)), "session cancellation omitted {id}: {cancelled}");
        }
    } else {
        // POST /api/op/task/{id} stop uses this public runtime entry.
        rt.stop_task(&parent.task_id, "user stopped standby").await.unwrap();
    }
    for id in [&parent.task_id, &child.task_id] {
        let stopped = rt.store.rebuild_task_snapshot(id).unwrap();
        assert_eq!(stopped.status, ha_types::TaskStatus::Stopped);
        assert_eq!(stopped.stage, Some(ha_types::TaskStage::Closed),
            "stop must persist the authoritative Stop transition, not only a stopped turn");
        assert_eq!(stopped.checkpoint.as_ref().unwrap().outcome, "stopped");
        assert!(stopped.checkpoint.as_ref().unwrap().summary.contains("standby"));
        let inspected = rt.handle_kernel_tool(id, &stopped, &implicit, &ToolCall {
            call_id: format!("inspect-{id}"), name: "task.inspect".into(),
            arguments: args(json!({})),
        }, &[]).await.unwrap();
        assert!(inspected.ok, "{}", inspected.output);
        let view: Value = serde_json::from_str(&inspected.output).unwrap();
        assert_eq!(view["liveObservation"]["isActivelyRunning"], false);
        assert_eq!(view["liveObservation"]["isQueued"], false);
    }
    let mut rt = rt;
    for replay in [false, true] {
        if replay {
            drop(rt);
            rt = KernelRuntime::new(config(), false);
        }
        let before = rt.store.replay(&rt.store.journal_path(&parent.task_id));
        let delivery = rt.handle_kernel_tool(&child.task_id,
            &rt.get_task(&child.task_id).unwrap().snapshot, &implicit, &ToolCall {
                call_id: "late-worker-return".into(), name: "swarm.send".into(),
                arguments: args(json!({"taskId":parent.task_id, "message":"迟到的 Worker 交回",
                    "deliveryMode":"queue", "deliveryEventId":"after-user-cancel"})),
            }, &[]).await.unwrap();
        assert!(!delivery.ok, "late child must not restart a stopped parent: {}", delivery.output);
        let after = rt.store.replay(&rt.store.journal_path(&parent.task_id));
        assert_eq!(after.len(), before.len(), "rejected late delivery must have zero journal effects");
        // Scheduler admission must not restore either stopped task's slot/write scope.
        for id in [&parent.task_id, &child.task_id] {
            rt.enqueue(id).unwrap();
            let persisted = rt.store.rebuild_task_snapshot(id).unwrap();
            assert_eq!(persisted.status, ha_types::TaskStatus::Stopped);
            assert_eq!(persisted.stage, Some(ha_types::TaskStage::Closed));
        }
    }
}

#[tokio::test]
async fn user_stop_of_delegated_standby_closes_parent_and_child() {
    stopped_delegated_standby_rejects_late_delivery(false).await;
}

#[tokio::test]
async fn session_cancel_of_delegated_standby_closes_parent_and_child() {
    stopped_delegated_standby_rejects_late_delivery(true).await;
}

#[tokio::test]
async fn report_version_is_captured_at_reviewer_creation_and_preserved_after_changes() {
    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) { std::fs::remove_dir_all(&self.0).expect("remove review binding runtime"); }
    }
    let root = TestRoot(std::env::temp_dir().join(format!("ha-review-binding-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&root.0).unwrap();
    let config = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(config, true);
    let ws = rt.create_workspace_with_machine("review binding", &root.0.to_string_lossy(), None, None);
    let project_id = ws.projects[0].id.clone();
    let owner = ha_types::default_implicit_agent_for_project(&project_id);
    let explicit = ha_types::default_explicit_agent_for_project(&project_id);
    let bug = rt.create_bug(
        Some(&project_id), ha_types::BugKind::Bug, "被审交付档案", "版本绑定回归",
        Some("P1"), Some("user"), vec![], vec![], "user",
    ).unwrap();
    let parent = rt.create_task(
        TaskCreateInput {
            title: "被审任务".into(),
            directive: "验证交付版本绑定".into(),
            project_id: Some(project_id.clone()),
            creator_id: Some(explicit.clone()),
            agent_key: Some(owner.clone()),
            initial_owner: Some(ha_types::default_implicit_agent_for_project(&project_id)),
            task_kind: Some(TaskKind::Work),
            bug_ids: vec![bug.bug_id],
            ..Default::default()
        },
        false,
        CreateTrustLevel::Internal,
    ).unwrap().snapshot;
    rt.store
        .append(
            &rt.store.journal_path(&parent.task_id),
            "task.updated",
            BTreeMap::from([("deliveryVersion".into(), Value::from(4))]),
        )
        .unwrap();
    let spawned = rt.handle_kernel_tool(&parent.task_id, &parent, &owner, &ToolCall {
        call_id: "spawn-reviewer".into(), name: "task.create".into(),
        arguments: args(json!({"title":"独立审查", "directive":"审查被审任务",
            "subagentRole":"reviewer"})),
    }, &[]).await.unwrap();
    assert!(spawned.ok, "task.create reviewer dispatch failed: {}", spawned.output);
    let reviewer_id = serde_json::from_str::<Value>(&spawned.output).unwrap()["taskId"]
        .as_str().unwrap().to_string();
    let reviewer = rt.store.rebuild_task_snapshot(&reviewer_id).unwrap();
    let created = rt.store.replay(&rt.store.journal_path(&reviewer.task_id)).into_iter()
        .find(|event| event.kind == "task.created").unwrap();
    assert_eq!(created.data.get("reviewedDeliveryVersion").and_then(Value::as_u64), Some(4),
        "public task.create must persist the version observed when its Reviewer child is created; task.created={:?}", created.data);

    // The parent changes while the Reviewer is collecting evidence. The report
    // must remain bound to the version present when this Reviewer was created.
    rt.store
        .append(
            &rt.store.journal_path(&parent.task_id),
            "task.updated",
            BTreeMap::from([("deliveryVersion".into(), Value::from(5))]),
        )
        .unwrap();

    let report = rt.handle_kernel_tool(&reviewer.task_id, &reviewer, &owner, &ToolCall {
        call_id: "report".into(), name: "review.write_report".into(),
        arguments: args(json!({"content":"# Review\n\nFiles checked. Gate 1 behavior was exercised. Gate 2 plan was checked. Verdict: pass."})),
    }, &[]).await.unwrap();
    assert!(
        report.ok,
        "review report must be accepted: {}",
        report.output
    );
    let report_path = serde_json::from_str::<Value>(&report.output).unwrap()["reportPath"]
        .as_str().unwrap().to_string();
    let report_event = rt
        .store
        .replay(&rt.store.journal_path(&reviewer.task_id))
        .into_iter()
        .find(|event| event.kind == "review.report_written")
        .unwrap();
    assert_eq!(report_event.data["reviewedTaskId"], parent.task_id);
    assert_eq!(report_event.data["reviewedDeliveryVersion"], 4);

    rt.store
        .append(
            &rt.store.journal_path(&parent.task_id),
            "task.updated",
            BTreeMap::from([("deliveryVersion".into(), Value::from(6))]),
        )
        .unwrap();
    let ended = rt
        .handle_kernel_tool(
            &reviewer.task_id,
            &reviewer,
            &owner,
            &ToolCall {
                call_id: "end".into(),
                name: "turn.end".into(),
                arguments: args(
                    json!({"outcome":"succeeded", "verdict":"ok", "reportPath":report_path,
                        "summary":"报告完成"}),
                ),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        ended.ok,
        "Reviewer turn should preserve the report's original binding: {}",
        ended.output
    );
    let updated_parent = rt.store.rebuild_task_snapshot(&parent.task_id).unwrap();
    let receipt = updated_parent
        .review_receipts
        .last()
        .expect("runtime should issue review receipt");
    assert_eq!(receipt.reviewed_delivery_version, Some(4));
    assert_eq!(updated_parent.delivery_version, 6);

    let search_parent = rt.create_task(TaskCreateInput {
        title: "只读检索父任务".into(), directive: "检查搜索结果".into(),
        project_id: Some(project_id.clone()), creator_id: Some(explicit),
        agent_key: Some(owner.clone()), initial_owner: Some(owner.clone()),
        task_kind: Some(TaskKind::Search), ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap().snapshot;
    let readonly_spawn = rt.handle_kernel_tool(&search_parent.task_id, &search_parent, &owner, &ToolCall {
        call_id: "spawn-search-reviewer".into(), name: "task.create".into(),
        arguments: args(json!({"title":"只读检索复核", "directive":"检查搜索结果",
            "subagentRole":"reviewer", "writeScope":["src/should-not-write.rs"]})),
    }, &[]).await.unwrap();
    assert!(readonly_spawn.ok, "search Reviewer dispatch failed: {}", readonly_spawn.output);
    let readonly_id = serde_json::from_str::<Value>(&readonly_spawn.output).unwrap()["taskId"]
        .as_str().unwrap().to_string();
    let readonly_created = rt.store.replay(&rt.store.journal_path(&readonly_id)).into_iter()
        .find(|event| event.kind == "task.created").unwrap();
    assert_eq!(
        readonly_created
            .data
            .get("reviewedDeliveryVersion")
            .and_then(|v| v.as_u64()),
        Some(0),
        "Search Reviewer must still bind parent.delivery_version (0) so review.write_report never fails with HA-ERR-EXEC-001"
    );
    assert!(readonly_created.data.get("writeScope").is_none(),
        "read-only Reviewer must not gain write authority from a requested writeScope");
}

#[tokio::test]
async fn turn_end_reports_the_receiver_confirmed_by_the_handoff() {
    let root = std::env::temp_dir().join(format!("ha-handoff-receiver-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let config = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(config, true);
    let workspace_dir = root.join("workspace");
    std::fs::create_dir_all(&workspace_dir).unwrap();
    let workspace = rt.create_workspace_with_machine("Handoff Receiver", &workspace_dir.to_string_lossy(), None, None);
    let project_id = workspace.projects[0].id.as_str();
    let explicit = ha_types::default_explicit_agent_for_project(project_id);
    let implicit = ha_types::default_implicit_agent_for_project(project_id);
    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "父任务".into(),
                directive: "接收子任务交付".into(),
                project_id: Some(project_id.into()),
                creator_id: Some("user".into()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let child = rt
        .create_task(
            TaskCreateInput {
                title: "子任务".into(),
                directive: "完成并交回".into(),
                project_id: Some(project_id.into()),
                parent_task_id: Some(parent.snapshot.task_id.clone()),
                creator_id: Some("project:stale:explicit".into()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                task_kind: Some(TaskKind::Work),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let ended = rt
        .handle_kernel_tool(
            &child.snapshot.task_id,
            &child.snapshot,
            &implicit,
            &ToolCall {
                call_id: "child-end".into(),
                name: "turn.end".into(),
                arguments: args(json!({"outcome":"succeeded", "summary":"交付已完成"})),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(ended.ok, "handoff should succeed: {}", ended.output);
    let response: Value = serde_json::from_str(&ended.output).unwrap();
    assert_eq!(response["returnedToCreator"], explicit);
    let child_after = rt
        .store
        .rebuild_task_snapshot(&child.snapshot.task_id)
        .unwrap();
    assert_eq!(
        child_after.current_owner.as_deref(),
        Some(explicit.as_str())
    );
}

// RCC reviewer wrote the authoritative report, then guessed a workspace path.
// Keep that refusal and prove the same Reviewer can recover using its receipt.
#[tokio::test]
async fn rejected_review_recovers_with_exact_report_path_after_runtime_rebuild() {
    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) { std::fs::remove_dir_all(&self.0).expect("remove review runtime"); }
    }
    let root = TestRoot(std::env::temp_dir().join(format!("ha-review-path-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&root.0).unwrap();
    let config = || resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()), provider: Some("fake".into()), ..Default::default()
    }));
    let rt = KernelRuntime::new(config(), false);
    let owner = "project:receipt:implicit";
    let parent = task_create_op(&rt.store, TaskCreateInput {
        title: "被审交付".into(), directive: "接收独立审查".into(),
        project_id: Some("receipt".into()), creator_id: Some(owner.into()),
        agent_key: Some(owner.into()), task_kind: Some(TaskKind::Work), ..Default::default()
    }).unwrap();
    let reviewer = task_create_op(&rt.store, TaskCreateInput {
        title: "独立审查".into(), directive: "查证后交回".into(),
        project_id: Some("receipt".into()), parent_task_id: Some(parent.task_id.clone()),
        creator_id: Some(owner.into()), initial_owner: Some(owner.into()),
        agent_key: Some(owner.into()), subagent_role: Some(SubagentRole::Reviewer),
        task_kind: Some(TaskKind::Work), reviewed_delivery_version: Some(0), ..Default::default()
    }).unwrap();
    let written = rt.handle_kernel_tool(&reviewer.task_id, &reviewer, owner, &ToolCall {
        call_id: "write-report".into(), name: "review.write_report".into(),
        arguments: args(json!({"content":"# Independent review\nGate 1: inspected real output, blocking behavior defect remains. Gate 2: delivery does not meet contract. Verdict: rejected."})),
    }, &[]).await.unwrap();
    assert!(written.ok, "{}", written.output);
    let response: Value = serde_json::from_str(&written.output).unwrap();
    let report_path = response["reportPath"].as_str().unwrap();
    assert!(std::path::Path::new(report_path).is_absolute());
    let events = rt.store.replay(&rt.store.journal_path(&reviewer.task_id));
    let report_event = events.iter().find(|e| e.kind == "review.report_written").unwrap();
    assert_eq!(report_event.data["reportPath"], report_path);
    let version = report_event.data["reviewedDeliveryVersion"].as_u64().unwrap();
    for (call_id, verdict) in [("missing-verdict", None), ("illegal-verdict", Some("unclear"))] {
        let mut input = json!({"outcome":"succeeded", "deliveryOutcome":"rejected",
            "reportPath":report_path, "summary":"验证 verdict 必填"});
        if let Some(verdict) = verdict {
            input["verdict"] = json!(verdict);
        }
        let reviewer_events_before = rt.store.replay(&rt.store.journal_path(&reviewer.task_id)).len();
        let parent_events_before = rt.store.replay(&rt.store.journal_path(&parent.task_id)).len();
        let refused = rt.handle_kernel_tool(&reviewer.task_id, &reviewer, owner, &ToolCall {
            call_id: call_id.into(), name: "turn.end".into(), arguments: args(input),
        }, &[]).await.unwrap();
        assert!(!refused.ok, "{call_id} must be rejected without auto-filling a verdict");
        assert!(refused.output.contains("verdict"), "must explain the missing or illegal verdict: {}", refused.output);
        assert_eq!(rt.store.replay(&rt.store.journal_path(&reviewer.task_id)).len(), reviewer_events_before,
            "a rejected verdict must not close or otherwise mutate the Reviewer task");
        assert_eq!(rt.store.replay(&rt.store.journal_path(&parent.task_id)).len(), parent_events_before,
            "a rejected verdict must not issue or consume a ReviewReceipt");
        assert!(rt.store.rebuild_task_snapshot(&parent.task_id).unwrap().review_receipts.is_empty());
    }
    let end_args = |path: &str| args(json!({"outcome":"succeeded", "verdict":"rejected",
        "deliveryOutcome":"rejected", "reportPath":path, "summary":"阻断缺陷已记录，交回修复"}));
    let guessed = root.0.join("deliverables/inventory/review.md");
    std::fs::create_dir_all(guessed.parent().unwrap()).unwrap();
    std::fs::copy(report_path, &guessed).unwrap();
    let guessed_str = guessed.to_string_lossy().into_owned();
    drop(rt);
    let rt = KernelRuntime::new(config(), false);
    let fresh = rt.store.rebuild_task_snapshot(&reviewer.task_id).unwrap();
    let ended = rt.handle_kernel_tool(&reviewer.task_id, &fresh, owner, &ToolCall {
        call_id: "spoofed-report-recovers-authoritative".into(), name: "turn.end".into(), arguments: end_args(&guessed_str),
    }, &[]).await.unwrap();
    assert!(ended.ok, "rejected verdict must return successfully: {}", ended.output);
    let after = rt.store.rebuild_task_snapshot(&parent.task_id).unwrap();
    let receipt = after.review_receipts.last().unwrap();
    assert_eq!(receipt.report_path.as_deref(), Some(report_path));
    assert_ne!(receipt.report_path.as_deref(), Some(guessed_str.as_str()));
    assert_eq!(receipt.verdict, "rejected");
    assert_eq!(receipt.reviewed_delivery_version, Some(version));
    assert_ne!(after.stage, Some(ha_types::TaskStage::Closed));
    assert_eq!(rt.store.rebuild_task_snapshot(&reviewer.task_id).unwrap().delivery_outcome,
        Some(ha_types::DeliveryOutcome::Rejected));
}

// A technical Reviewer failure must return its failure to the creator without minting a
// business rejection receipt. Only a successful review with a validated report is a verdict.
#[tokio::test]
async fn failed_reviewer_turn_returns_without_review_rejection_receipt() {
    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) { std::fs::remove_dir_all(&self.0).expect("remove review runtime"); }
    }
    let root = TestRoot(std::env::temp_dir().join(format!("ha-review-failure-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&root.0).unwrap();
    let rt = KernelRuntime::new(resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()), provider: Some("fake".into()), ..Default::default()
    })), false);
    let owner = "project:review-failure:implicit";
    let parent = task_create_op(&rt.store, TaskCreateInput {
        title: "交付任务".into(), directive: "需要独立审查".into(),
        project_id: Some("review-failure".into()), creator_id: Some(owner.into()),
        agent_key: Some(owner.into()), task_kind: Some(TaskKind::Work), ..Default::default()
    }).unwrap();
    let reviewer = task_create_op(&rt.store, TaskCreateInput {
        title: "独立审查".into(), directive: "审查当前交付".into(),
        project_id: Some("review-failure".into()), parent_task_id: Some(parent.task_id.clone()),
        creator_id: Some(owner.into()), initial_owner: Some(owner.into()),
        agent_key: Some(owner.into()), subagent_role: Some(SubagentRole::Reviewer),
        task_kind: Some(TaskKind::Work), reviewed_delivery_version: Some(0), ..Default::default()
    }).unwrap();

    let failed = rt.handle_kernel_tool(&reviewer.task_id, &reviewer, owner, &ToolCall {
        call_id: "review-provider-failed".into(), name: "turn.end".into(),
        arguments: args(json!({"outcome":"failed", "summary":"provider.first_response_timeout"})),
    }, &[]).await.unwrap();
    assert!(failed.ok, "failed review must be handed back with its failure: {}", failed.output);
    let handoff: Value = serde_json::from_str(&failed.output).unwrap();
    assert_eq!(handoff["outcome"], "failed", "the technical failure must remain visible on handoff");
    assert!(handoff["returnedToCreator"].as_str().is_some_and(|target| !target.trim().is_empty()),
        "the technical failure must reach a concrete recovery owner");

    let parent_after = rt.store.rebuild_task_snapshot(&parent.task_id).unwrap();
    assert!(parent_after.review_receipts.is_empty(),
        "a provider failure is not an independent reviewer verdict and must not count toward the rejection circuit breaker");
    assert_eq!(parent_after.current_owner.as_deref(), Some(owner),
        "failed review must preserve the creator as recovery owner");
}

// Cut 1 regression (`novelmobile` HA-ERR-EXEC-001 deadlock): a zero-write parent (`deliveryVersion=0`,
// whether `Work` or `Search`) spawning a Reviewer MUST bind `reviewedDeliveryVersion=0` so
// `review.write_report` and `turn.end(verdict="ok")` complete cleanly and issue a valid ReviewReceipt.
#[tokio::test]
async fn zero_write_parent_reviewer_binds_version_zero_and_completes_report_without_exec_001() {
    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }
    let root = TestRoot(std::env::temp_dir().join(format!("ha-cut1-rev-zero-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&root.0).unwrap();
    let rt = KernelRuntime::new(resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()), provider: Some("fake".into()), ..Default::default()
    })), false);
    let owner = "cut1:implicit";
    for (label, kind) in [("work", TaskKind::Work), ("search", TaskKind::Search)] {
        let parent = task_create_op(&rt.store, TaskCreateInput {
            title: format!("零写盘父任务-{label}"), directive: "只读核验后请 Reviewer 复核".into(),
            project_id: Some("cut1".into()), creator_id: Some(owner.into()),
            agent_key: Some(owner.into()), initial_owner: Some(owner.into()),
            task_kind: Some(kind), ..Default::default()
        }).unwrap();
        assert_eq!(parent.delivery_version, 0);

        let spawned = rt.handle_kernel_tool(&parent.task_id, &parent, owner, &ToolCall {
            call_id: format!("spawn-rev-{label}"), name: "task.create".into(),
            arguments: args(json!({
                "title": format!("独立只读复核-{label}"),
                "directive": "核验交付内容并出具独立审查结论",
                "subagentRole": "reviewer"
            })),
        }, &[]).await.unwrap();
        assert!(spawned.ok, "reviewer spawn failed for {label}: {}", spawned.output);
        let rev_id = serde_json::from_str::<Value>(&spawned.output).unwrap()["taskId"]
            .as_str().unwrap().to_string();
        let rev_created = rt
            .store
            .replay(&rt.store.journal_path(&rev_id))
            .into_iter()
            .find(|event| event.kind == "task.created")
            .unwrap();
        assert_eq!(
            rev_created
                .data
                .get("reviewedDeliveryVersion")
                .and_then(|v| v.as_u64()),
            Some(0)
        );
        let rev_snap = rt.store.rebuild_task_snapshot(&rev_id).unwrap();

        let wrote = rt.handle_kernel_tool(&rev_id, &rev_snap, owner, &ToolCall {
            call_id: format!("write-report-{label}"), name: "review.write_report".into(),
            arguments: args(json!({
                "title": "独立复核报告",
                "content": "# 独立审查结论\n\n- 核验全部只读证据均成立。\n- Verdict: ok\n"
            })),
        }, &[]).await.unwrap();
        assert!(wrote.ok, "review.write_report must not hit HA-ERR-EXEC-001 ({label}): {}", wrote.output);
        let report_path = serde_json::from_str::<Value>(&wrote.output).unwrap()["reportPath"]
            .as_str().unwrap().to_string();

        let rev_after_write = rt.store.rebuild_task_snapshot(&rev_id).unwrap();
        let ended = rt.handle_kernel_tool(&rev_id, &rev_after_write, owner, &ToolCall {
            call_id: format!("end-rev-{label}"), name: "turn.end".into(),
            arguments: args(json!({
                "outcome": "succeeded",
                "verdict": "ok",
                "summary": "独立复核通过",
                "reportPath": report_path
            })),
        }, &[]).await.unwrap();
        assert!(ended.ok, "reviewer turn.end must succeed for {label}: {}", ended.output);

        let updated_parent = rt.store.rebuild_task_snapshot(&parent.task_id).unwrap();
        let receipt = updated_parent.review_receipts.last().expect("receipt must be minted");
        assert_eq!(receipt.verdict, "ok");
        assert_eq!(receipt.reviewed_delivery_version, Some(0));
    }
}

#[tokio::test]
async fn explicit_close_with_empty_task_id_cascades_detached_ready_for_review_and_suppresses_watchdog_reopen() {
    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }
    let root = TestRoot(std::env::temp_dir().join(format!("ha-close-cascade-{}", uuid::Uuid::new_v4())));
    let ws_dir = root.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let rt = KernelRuntime::new(resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    })), false);
    let proj_id = rt.create_workspace_with_machine("cascade-ws", ws_dir.to_str().unwrap(), None, None).projects[0].id.clone();
    let explicit = ha_types::default_explicit_agent_for_project(&proj_id);
    let implicit = ha_types::default_implicit_agent_for_project(&proj_id);

    let root_session = rt.create_task(TaskCreateInput {
        title: "Explicit main session".into(),
        directive: "Deliver and close once".into(),
        project_id: Some(proj_id.clone()),
        creator_id: Some("user".into()),
        agent_key: Some(explicit.clone()),
        initial_owner: Some(explicit.clone()),
        ..Default::default()
    }, true, CreateTrustLevel::External).unwrap().snapshot;

    let detached_implicit = rt.create_task(TaskCreateInput {
        title: "Detached implicit lead".into(),
        directive: "Execute task and hand back".into(),
        project_id: Some(proj_id.clone()),
        creator_id: Some(explicit.clone()),
        manager_id: Some(explicit.clone()),
        agent_key: Some(implicit.clone()),
        initial_owner: Some(implicit.clone()),
        task_kind: Some(TaskKind::Simple),
        ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap().snapshot;

    let sub_worker = rt.create_task(TaskCreateInput {
        title: "Leaf worker".into(),
        directive: "Finish work".into(),
        project_id: Some(proj_id.clone()),
        parent_task_id: Some(detached_implicit.task_id.clone()),
        creator_id: Some(implicit.clone()),
        agent_key: Some(implicit.clone()),
        initial_owner: Some(implicit.clone()),
        subagent_role: Some(SubagentRole::Worker),
        task_kind: Some(TaskKind::Simple),
        ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap().snapshot;

    rt.schedule_timer(&implicit, Some(detached_implicit.task_id.clone()), 60, "stale wait");
    assert!(rt.has_pending_timer(&detached_implicit.task_id));

    let end_worker = rt.handle_kernel_tool(
        &sub_worker.task_id, &sub_worker, &implicit,
        &ToolCall {
            call_id: "c-worker-end".into(),
            name: "turn.end".into(),
            arguments: args(json!({"outcome": "succeeded", "deliveryOutcome": "verified_delivered", "summary": "worker done"})),
        },
        &[],
    ).await.unwrap();
    assert!(end_worker.ok, "{}", end_worker.output);

    let detached_latest = rt.store.rebuild_task_snapshot(&detached_implicit.task_id).unwrap();
    let end_detached = rt.handle_kernel_tool(
        &detached_implicit.task_id, &detached_latest, &implicit,
        &ToolCall {
            call_id: "c-imp-end".into(),
            name: "turn.end".into(),
            arguments: args(json!({"outcome": "succeeded", "deliveryOutcome": "verified_delivered", "summary": "implicit delivered"})),
        },
        &[],
    ).await.unwrap();
    assert!(end_detached.ok, "{}", end_detached.output);
    assert!(!rt.has_pending_timer(&detached_implicit.task_id));

    // Closing the Explicit root session once (`taskId=""`) must cascade-close the detached
    // `ReadyForReview` implicit task + its subworker in one shot.
    let close_root = rt.handle_kernel_tool(
        &root_session.task_id, &root_session, &explicit,
        &ToolCall {
            call_id: "c-root-close".into(),
            name: "task.close".into(),
            arguments: args(json!({
                "taskId": "",
                "outcome": "succeeded",
                "stopReason": "completed",
                "nextStep": "无需后续动作",
                "summary": "全部交付完成",
                "userReply": "### 结论摘要\n完成。\n### 执行来龙去脉\n完成。\n### 核心结果与证据\n完成。\n### 遗留问题与下一步\n无。"
            })),
        },
        &[],
    ).await.unwrap();
    assert!(close_root.ok, "{}", close_root.output);

    let root_after = rt.store.rebuild_task_snapshot(&root_session.task_id).unwrap();
    let detached_after = rt.store.rebuild_task_snapshot(&detached_implicit.task_id).unwrap();
    let worker_after = rt.store.rebuild_task_snapshot(&sub_worker.task_id).unwrap();
    assert_eq!(root_after.stage, Some(ha_types::TaskStage::Closed));
    assert_eq!(detached_after.stage, Some(ha_types::TaskStage::Closed), "detached ReadyForReview implicit lead must cascade-close when Explicit parent closes");
    assert_eq!(worker_after.stage, Some(ha_types::TaskStage::Closed), "sub-worker under detached lead must cascade-close too");

    // Verify an unreviewed detached engineering ReadyForReview task (`writeScope` without ReviewReceipt)
    // is NOT silently force-closed as Succeeded when a new Explicit session closes.
    let unreviewed_detached = rt.create_task(TaskCreateInput {
        title: "Unreviewed engineering detached lead".into(),
        directive: "Modified code without review".into(),
        project_id: Some(proj_id.clone()),
        creator_id: Some(explicit.clone()),
        manager_id: Some(explicit.clone()),
        agent_key: Some(implicit.clone()),
        initial_owner: Some(implicit.clone()),
        task_kind: Some(TaskKind::Work),
        write_scope: vec!["src/unreviewed.rs".into()],
        ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap().snapshot;
    let end_unreviewed = rt.handle_kernel_tool(
        &unreviewed_detached.task_id, &unreviewed_detached, &implicit,
        &ToolCall {
            call_id: "c-unreviewed-end".into(),
            name: "turn.end".into(),
            arguments: args(json!({
                "outcome": "succeeded",
                "deliveryOutcome": "executed_pending_review",
                "summary": "code edited, review pending"
            })),
        },
        &[],
    ).await.unwrap();
    assert!(end_unreviewed.ok, "{}", end_unreviewed.output);

    let root_session_2 = rt.create_task(TaskCreateInput {
        title: "Second Explicit session".into(),
        directive: "Deliver non-engineering answer".into(),
        project_id: Some(proj_id),
        creator_id: Some("user".into()),
        agent_key: Some(explicit.clone()),
        initial_owner: Some(explicit.clone()),
        ..Default::default()
    }, true, CreateTrustLevel::External).unwrap().snapshot;
    let close_root_2 = rt.handle_kernel_tool(
        &root_session_2.task_id, &root_session_2, &explicit,
        &ToolCall {
            call_id: "c-root-close-2".into(),
            name: "task.close".into(),
            arguments: args(json!({
                "taskId": "",
                "outcome": "succeeded",
                "stopReason": "completed",
                "nextStep": "无需后续动作",
                "summary": "本轮回答已交付",
                "userReply": "### 结论摘要\n完成。\n### 执行来龙去脉\n完成。\n### 核心结果与证据\n完成。\n### 遗留问题与下一步\n无。"
            })),
        },
        &[],
    ).await.unwrap();
    assert!(close_root_2.ok, "{}", close_root_2.output);
    let unreviewed_after = rt.store.rebuild_task_snapshot(&unreviewed_detached.task_id).unwrap();
    assert_ne!(
        unreviewed_after.stage,
        Some(ha_types::TaskStage::Closed),
        "unreviewed detached engineering task MUST NOT bypass ReviewReceipt on parent close"
    );
}

#[tokio::test]
async fn single_atomic_summary_card_blocks_child_user_reply_and_dedupes_turn_end_idle() {
    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-single-summary-{}", uuid::Uuid::new_v4())),
    );
    let ws_dir = root.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        false,
    );
    let proj_id = rt
        .create_workspace_with_machine("single-summary-ws", ws_dir.to_str().unwrap(), None, None)
        .projects[0]
        .id
        .clone();
    let explicit = ha_types::default_explicit_agent_for_project(&proj_id);
    let implicit = ha_types::default_implicit_agent_for_project(&proj_id);

    let root_session = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit root session".into(),
                directive: "Investigate and report".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::External,
        )
        .unwrap()
        .snapshot;
    let detached_child = rt
        .create_task(
            TaskCreateInput {
                title: "Detached research child".into(),
                directive: "Read-only research".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit.clone()),
                manager_id: Some(explicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let child_end = rt
        .handle_kernel_tool(
            &detached_child.task_id,
            &detached_child,
            &implicit,
            &ToolCall {
                call_id: "c-child-end".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "deliveryOutcome": "investigated_only",
                    "summary": "调研完成",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(child_end.ok, "{}", child_end.output);

    let full_report = "### 结论摘要\n完整调研报告。\n\n### 执行来龙去脉\n显式委派隐式完成只读调研。\n\n### 核心结果与证据\n证据见工作区档案。\n\n### 遗留问题与下一步\n无";

    // 1. Passing userReply on a child task ID must be rejected with HA-ERR-INPUT-002 and write 0 chat messages.
    let reject_child_reply = rt
        .handle_kernel_tool(
            &root_session.task_id,
            &root_session,
            &explicit,
            &ToolCall {
                call_id: "c-reject-child-reply".into(),
                name: "task.close".into(),
                arguments: args(json!({
                    "taskId": detached_child.task_id,
                    "outcome": "succeeded",
                    "summary": "子任务关闭",
                    "userReply": full_report,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        reject_child_reply.ok,
        "child task.close with userReply must ignore userReply instead of rejecting: {}",
        reject_child_reply.output
    );
    assert!(
        rt.read_chat_history(Some(&explicit)).is_empty(),
        "child close must never publish userReply to explicit chat history"
    );

    // 2. Closing own root session with taskId="" emits strictly ONE conclusion card bound to the checkpoint.
    let close_self = rt
        .handle_kernel_tool(
            &root_session.task_id,
            &root_session,
            &explicit,
            &ToolCall {
                call_id: "c-close-self".into(),
                name: "task.close".into(),
                arguments: args(json!({
                    "taskId": "",
                    "outcome": "succeeded",
                    "stopReason": "completed",
                    "nextStep": "无需后续动作",
                    "deliveryOutcome": "investigated_only",
                    "summary": "已完成调研建议交付",
                    "userReply": full_report,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(close_self.ok, "{}", close_self.output);
    let root_after = rt.store.rebuild_task_snapshot(&root_session.task_id).unwrap();
    let expected_ckpt_id = root_after
        .checkpoint
        .as_ref()
        .map(|c| c.checkpoint_id.clone())
        .expect("root checkpoint persisted");

    let chat_after_close = rt.read_chat_history(Some(&explicit));
    assert_eq!(
        chat_after_close.len(),
        1,
        "top-level task.close + finalize_turn must produce strictly 1 chat entry, got: {chat_after_close:?}"
    );
    let msg = &chat_after_close[0];
    assert_eq!(msg.data.get("isTaskConclusion").and_then(Value::as_bool), Some(true));
    assert_eq!(msg.data.get("content").and_then(Value::as_str), Some(full_report));
    assert_eq!(
        msg.data.get("conclusionCheckpointId").and_then(Value::as_str),
        Some(expected_ckpt_id.as_str())
    );
    assert_eq!(
        rt.store
            .rebuild_task_snapshot(&detached_child.task_id)
            .unwrap()
            .stage,
        Some(ha_types::TaskStage::Closed)
    );

    // 3. Shared Explicit session yielding Idle via turn.end emits strictly ONE StructuredConclusionCard
    //    (zero separate plain userSummary bubble) and zero duplicate on finalize_turn.
    let idle_root = rt
        .create_task(
            TaskCreateInput {
                title: "Shared explicit idle session".into(),
                directive: "Summarize cross-project status".into(),
                project_id: Some(proj_id),
                creator_id: Some("proj-peer:explicit".into()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::External,
        )
        .unwrap()
        .snapshot;
    let idle_turn_end = rt
        .handle_kernel_tool(
            &idle_root.task_id,
            &idle_root,
            &explicit,
            &ToolCall {
                call_id: "c-idle-turn-end".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "summary": "跨项目状态已确认",
                    "result": "完整状态汇总正文：一切正常。",
                    "userSummary": "完整状态汇总正文：一切正常。",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(idle_turn_end.ok, "{}", idle_turn_end.output);
    let idle_after = rt.store.rebuild_task_snapshot(&idle_root.task_id).unwrap();
    let idle_ckpt_id = idle_after
        .checkpoint
        .as_ref()
        .map(|c| c.checkpoint_id.clone())
        .expect("idle checkpoint persisted");
    let idle_chat: Vec<_> = rt
        .read_chat_history(Some(&explicit))
        .into_iter()
        .filter(|e| e.data.get("taskId").and_then(Value::as_str) == Some(idle_root.task_id.as_str()))
        .collect();
    assert_eq!(
        idle_chat.len(),
        1,
        "turn.end(Idle) + finalize_turn must produce strictly 1 StructuredConclusionCard without plain userSummary duplicate: {idle_chat:?}"
    );
    assert_eq!(idle_chat[0].data.get("isTaskConclusion").and_then(Value::as_bool), Some(true));
    assert_eq!(
        idle_chat[0]
            .data
            .get("conclusionCheckpointId")
            .and_then(Value::as_str),
        Some(idle_ckpt_id.as_str())
    );
    assert_eq!(
        idle_chat[0].data.get("content").and_then(Value::as_str),
        Some("完整状态汇总正文：一切正常。")
    );
}

#[tokio::test]
async fn scheduled_explicit_task_close_and_finalize_emits_single_conclusion_card() {
    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = TestRoot(std::env::temp_dir().join(format!(
        "ha-sched-single-card-{}",
        uuid::Uuid::new_v4().simple()
    )));
    std::fs::create_dir_all(&dir.0).unwrap();
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    let ws = rt.create_workspace_with_machine("sched-single", &dir.0.display().to_string(), None, None);
    let proj = ws.projects[0].id.clone();
    let explicit = ha_types::default_explicit_agent_for_project(&proj);
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "Top-level scheduled task".into(),
                directive: "交付最终结论".into(),
                project_id: Some(proj),
                creator_id: Some("user".into()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.enqueue(&task.task_id).unwrap();

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snap = rt.store.rebuild_task_snapshot(&task.task_id).unwrap();
            if snap.status == TaskStatus::Succeeded
                && !rt.read_chat_history(Some(&explicit)).is_empty()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("scheduled explicit task must finalize with conclusion card");

    let snap_after = rt.store.rebuild_task_snapshot(&task.task_id).unwrap();
    let ckpt_id = snap_after
        .checkpoint
        .as_ref()
        .map(|c| c.checkpoint_id.clone())
        .expect("checkpoint committed");
    let msgs: Vec<_> = rt
        .read_chat_history(Some(&explicit))
        .into_iter()
        .filter(|e| e.data.get("taskId").and_then(Value::as_str) == Some(task.task_id.as_str()))
        .collect();
    assert_eq!(msgs.len(), 1, "must emit strictly 1 conclusion card: {msgs:?}");
    assert_eq!(msgs[0].data.get("isTaskConclusion").and_then(Value::as_bool), Some(true));
    assert_eq!(
        msgs[0]
            .data
            .get("conclusionCheckpointId")
            .and_then(Value::as_str),
        Some(ckpt_id.as_str())
    );
}

#[tokio::test]
async fn worker_return_to_implicit_leader_sends_internal_notice_without_task_close_or_user_reply() {
    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = TestRoot(std::env::temp_dir().join(format!(
        "ha-worker-notice-{}",
        uuid::Uuid::new_v4().simple()
    )));
    std::fs::create_dir_all(&dir.0).unwrap();
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    let ws = rt.create_workspace_with_machine("worker-notice", &dir.0.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
    let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

    let leader = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit leader".into(),
                directive: "Coordinate workers".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "Worker slice".into(),
                directive: "Inspect module".into(),
                project_id: Some(proj_id),
                parent_task_id: Some(leader.task_id.clone()),
                creator_id: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key),
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.enqueue(&worker.task_id).unwrap();

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let delivered = rt
                .store
                .replay(&rt.store.journal_path(&leader.task_id))
                .iter()
                .any(|e| {
                    e.kind == "task.input"
                        && e.data
                            .get("text")
                            .and_then(Value::as_str)
                            .is_some_and(|t| t.contains(&worker.task_id))
                });
            if delivered {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("implicit leader must receive worker return notice");

    let leader_inputs: Vec<String> = rt
        .store
        .replay(&rt.store.journal_path(&leader.task_id))
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .filter_map(|e| e.data.get("text").and_then(Value::as_str).map(ToString::to_string))
        .collect();
    let notice = leader_inputs
        .iter()
        .find(|t| t.contains(&worker.task_id))
        .expect("leader must receive worker return notice");
    assert!(notice.contains("[子任务结果回报]"), "got: {notice}");
    assert!(
        !notice.contains("必须向用户交代"),
        "internal notice leaked user ceremony: {notice}"
    );
    assert!(!notice.contains("task.close"), "internal notice leaked task.close: {notice}");
    assert!(!notice.contains("userReply"), "internal notice leaked userReply: {notice}");
}

#[tokio::test]
async fn scheduled_reopened_turn_does_not_leak_prior_turn_model_text_or_stale_output() {
    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = TestRoot(std::env::temp_dir().join(format!(
        "ha-no-stale-out-{}",
        uuid::Uuid::new_v4().simple()
    )));
    std::fs::create_dir_all(&dir.0).unwrap();
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    let ws = rt.create_workspace_with_machine("no-stale", &dir.0.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);

    let task = rt
        .create_task(
            TaskCreateInput {
                title: "Multi-turn explicit task".into(),
                directive: "第二轮最终总结".into(),
                project_id: Some(proj_id),
                creator_id: Some("user".into()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // Seed prior turn model.text and stale output before the current turn starts.
    rt.store
        .append(
            &rt.store.journal_path(&task.task_id),
            "model.text",
            BTreeMap::from([("text".into(), json!("OLD_TURN_TEXT_SHOULD_NOT_APPEAR"))]),
        )
        .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&task.task_id),
            "task.updated",
            BTreeMap::from([("output".into(), json!("OLD_STALE_OUTPUT_SHOULD_NOT_APPEAR"))]),
        )
        .unwrap();
    rt.enqueue(&task.task_id).unwrap();

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let posted = rt
                .read_chat_history(Some(&explicit_key))
                .into_iter()
                .any(|e| {
                    e.data.get("taskId").and_then(Value::as_str) == Some(task.task_id.as_str())
                        && e.data.get("isTaskConclusion").and_then(Value::as_bool) == Some(true)
                });
            if posted {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("turn 2 must post conclusion card");

    let posted = rt
        .read_chat_history(Some(&explicit_key))
        .into_iter()
        .rev()
        .find(|e| {
            e.data.get("taskId").and_then(Value::as_str) == Some(task.task_id.as_str())
                && e.data.get("isTaskConclusion").and_then(Value::as_bool) == Some(true)
        })
        .and_then(|e| e.data.get("content").and_then(Value::as_str).map(ToString::to_string))
        .expect("conclusion card must be emitted");
    assert!(posted.contains("第二轮最终总结"), "got: {posted}");
    assert!(
        !posted.contains("OLD_TURN_TEXT_SHOULD_NOT_APPEAR"),
        "leaked prior turn model.text: {posted}"
    );
    assert!(
        !posted.contains("OLD_STALE_OUTPUT_SHOULD_NOT_APPEAR"),
        "leaked stale output: {posted}"
    );
}

#[tokio::test]
async fn l0_mechanical_exempt_and_l2_mandatory_full_acceptance_blackbox() {
    use ha_operators::review_op::{
        AcceptanceConsumer, EngineeringAcceptanceFailureKind, EngineeringDeliveryAcceptanceVerdict,
    };
    use ha_types::DeliveryOutcome;

    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = TestRoot(std::env::temp_dir().join(format!(
        "ha-review-tier-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    )));
    std::fs::create_dir_all(&root.0).unwrap();
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        false,
    );
    let ws = rt.create_workspace_with_machine("tier-bb", &root.0.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit = ha_types::default_explicit_agent_for_project(&proj_id);
    let implicit = ha_types::default_implicit_agent_for_project(&proj_id);

    // Helper to create an engineering task with checkpoint fileChanges + optional tool verification events.
    let create_eng_task = |title: &str, files: Vec<&str>, verified: bool| -> String {
        let task = rt
            .create_task(
                TaskCreateInput {
                    title: title.into(),
                    directive: title.into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(explicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    task_kind: Some(TaskKind::Coding),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let jp = rt.store.journal_path(&task.task_id);
        rt.store
            .append(
                &jp,
                "task.started",
                BTreeMap::from([("owner".into(), json!(implicit))]),
            )
            .unwrap();
        rt.store
            .append(
                &jp,
                "tool.result",
                BTreeMap::from([
                    ("callId".into(), json!("c-edit")),
                    ("name".into(), json!("edit_file")),
                    ("ok".into(), json!(true)),
                ]),
            )
            .unwrap();
        if verified {
            rt.store
                .append(
                    &jp,
                    "tool.call",
                    BTreeMap::from([
                        ("callId".into(), json!("c-verify")),
                        ("name".into(), json!("exec_command")),
                        ("arguments".into(), json!({ "command": "cargo test -p ha-runtime" })),
                    ]),
                )
                .unwrap();
            rt.store
                .append(
                    &jp,
                    "tool.result",
                    BTreeMap::from([
                        ("callId".into(), json!("c-verify")),
                        ("name".into(), json!("exec_command")),
                        ("ok".into(), json!(true)),
                    ]),
                )
                .unwrap();
        }
        let fc_json: Vec<Value> = files
            .into_iter()
            .map(|p| json!({ "path": p, "added": 5, "removed": 1 }))
            .collect();
        rt.store
            .append(
                &jp,
                "checkpoint",
                BTreeMap::from([
                    ("checkpointId".into(), json!(format!("ckpt-{}", task.task_id))),
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("done")),
                    ("compressed".into(), json!({ "summary": "done", "fileChanges": fc_json })),
                ]),
            )
            .unwrap();
        rt.store
            .append(
                &jp,
                "task.updated",
                BTreeMap::from([
                    ("deliveryVersion".into(), json!(1)),
                    ("deliveryOutcome".into(), json!("verified_delivered")),
                ]),
            )
            .unwrap();
        task.task_id
    };

    // Case 1: L0 <= 3 non-high-risk code files WITH passing compound test -> Allow without ReviewReceipt.
    let l0_code_tid = create_eng_task("L0 verified fix", vec!["crates/ha-runtime/src/inbox.rs"], true);
    // Case 2: L0 <= 3 docs-only files WITHOUT shell test -> Allow without ReviewReceipt.
    let l0_docs_tid = create_eng_task("L0 docs tweak", vec!["docs/guide.md"], false);
    // Case 3: L1 unverified code -> Denied (MissingReceipt).
    let l1_unverified_tid = create_eng_task("L1 unverified fix", vec!["crates/ha-runtime/src/inbox.rs"], false);
    // Case 4: L2 high-risk surface (subjects/ or *_table.rs) EVEN WITH passing test -> Denied (MissingReceipt).
    let l2_chip_tid = create_eng_task(
        "L2 chip fix",
        vec!["crates/ha-operators/src/subjects/s5_turn_verification.rs"],
        true,
    );

    let rt_rehydrated = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        false,
    );

    let l0_code_verdict = rt_rehydrated.evaluate_task_delivery_acceptance(
        &l0_code_tid,
        AcceptanceConsumer::TaskCloseSucceeded,
        Some(DeliveryOutcome::VerifiedDelivered),
    );
    assert!(l0_code_verdict.is_allowed(), "L0 verified code must pass: {l0_code_verdict:?}");

    let l0_docs_verdict = rt_rehydrated.evaluate_task_delivery_acceptance(
        &l0_docs_tid,
        AcceptanceConsumer::TaskCloseSucceeded,
        Some(DeliveryOutcome::VerifiedDelivered),
    );
    assert!(l0_docs_verdict.is_allowed(), "L0 docs-only must pass: {l0_docs_verdict:?}");

    let l1_unverified_verdict = rt_rehydrated.evaluate_task_delivery_acceptance(
        &l1_unverified_tid,
        AcceptanceConsumer::TaskCloseSucceeded,
        Some(DeliveryOutcome::VerifiedDelivered),
    );
    assert!(
        l1_unverified_verdict.is_allowed(),
        "routine non-high-risk code must close without mandatory Reviewer: {l1_unverified_verdict:?}"
    );

    let l2_verdict = rt_rehydrated.evaluate_task_delivery_acceptance(
        &l2_chip_tid,
        AcceptanceConsumer::TaskCloseSucceeded,
        Some(DeliveryOutcome::VerifiedDelivered),
    );
    assert!(
        matches!(
            l2_verdict,
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::MissingReceipt,
                ..
            }
        ),
        "L2 high-risk chip must require ReviewReceipt: {l2_verdict:?}"
    );
}

#[tokio::test]
async fn kernel_auto_claims_and_completes_inbox_items_without_manual_calls() {
    use ha_runtime::inbox::InboxEnqueueInput;
    use ha_types::{InboxCategory, InboxPriority};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = TestRoot(std::env::temp_dir().join(format!(
        "ha-inbox-auto-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    )));
    std::fs::create_dir_all(&root.0).unwrap();

    // Minimal mock OpenAI Responses HTTP server so the real `run_stream_loop` runs
    // `append_inbox_notices` -> `confirm_inbox_notices` -> `finalize_turn`.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let saw_inline_inbox = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let saw_inline_inbox_srv = saw_inline_inbox.clone();
    let server = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let saw_inline_inbox_srv = saw_inline_inbox_srv.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let Ok(n) = socket.read(&mut tmp).await else { return };
                    if n == 0 { return; }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let headers = String::from_utf8_lossy(&buf[..pos]);
                            for line in headers.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                            header_end = Some(pos + 4);
                        }
                    }
                    if header_end.is_some_and(|end| buf.len() >= end + content_len) {
                        break;
                    }
                }
                let req_text = String::from_utf8_lossy(&buf);
                if req_text.contains("Auto claim & complete item") {
                    saw_inline_inbox_srv.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                let item = json!({
                    "type": "response.output_item.done",
                    "item": {
                        "type": "function_call",
                        "call_id": "call_close_1",
                        "name": "task.close",
                        "arguments": serde_json::to_string(&json!({
                            "taskId": "",
                            "outcome": "succeeded",
                            "stopReason": "completed",
                            "nextStep": "无需后续动作",
                            "summary": "已收到内联待办并完成确认。",
                            "userReply": "已收到内联待办并完成确认。"
                        })).unwrap()
                    }
                });
                let completed = json!({
                    "type": "response.completed",
                    "response": {
                        "id": "resp_inbox_auto_1",
                        "status": "completed",
                        "usage": { "input_tokens": 10, "output_tokens": 10, "total_tokens": 20 }
                    }
                });
                let sse = format!(
                    "event: response.output_item.done\ndata: {item}\n\nevent: response.completed\ndata: {completed}\n\n"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });

    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("rcc".into()),
            rcc_base_url: Some(base_url),
            model: Some("gpt-inbox-auto-test".into()),
            ..Default::default()
        })),
        false,
    );
    let ws = rt.create_workspace_with_machine("inbox-auto", &root.0.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit = ha_types::default_explicit_agent_for_project(&proj_id);

    let (enqueued_item, created_new) = rt
        .enqueue_inbox_item(InboxEnqueueInput {
            target_agent_key: explicit.clone(),
            project_id: Some(proj_id.clone()),
            category: InboxCategory::Task,
            priority: InboxPriority::P1,
            title: "Auto claim & complete item".into(),
            summary: "Kernel should present, claim, and complete this automatically.".into(),
            source: "test_auto_inbox".into(),
            dedupe_key: Some("auto-claim-1".into()),
            ref_task_id: None,
            ref_ticket_id: None,
        })
        .unwrap();
    assert!(created_new);

    let task = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit turn consumes inbox".into(),
                directive: "总结当前待办".into(),
                project_id: Some(proj_id),
                creator_id: Some("user".into()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.enqueue(&task.task_id).unwrap();

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let active = rt.list_inbox_items(Some(&explicit), None, false);
            let done_present = rt
                .list_inbox_items(Some(&explicit), None, true)
                .into_iter()
                .any(|it| {
                    it.id == enqueued_item.id && it.status == ha_types::InboxItemStatus::Done
                });
            let snap = rt.store.rebuild_task_snapshot(&task.task_id);
            if active.is_empty()
                && done_present
                && snap.is_some_and(|s| s.status == TaskStatus::Succeeded || s.status == TaskStatus::ReadyForReview)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("kernel must auto-claim and auto-complete queued inbox item without manual calls");
    server.abort();
    assert!(
        saw_inline_inbox.load(std::sync::atomic::Ordering::SeqCst),
        "model request must receive inlined <unread-inbox> summary"
    );
}

#[tokio::test]
async fn idle_turn_end_with_inflight_delegation_emits_standby_user_summary_without_premature_conclusion_blackbox() {
    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }
    let dir = TestRoot(std::env::temp_dir().join(format!(
        "ha-inflight-standby-{}",
        uuid::Uuid::new_v4().simple()
    )));
    std::fs::create_dir_all(&dir.0).unwrap();
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    let ws = rt.create_workspace_with_machine("standby-test", &dir.0.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let holder_key = ha_types::default_explicit_agent_for_project(&proj_id);

    let root = rt
        .create_task(
            TaskCreateInput {
                title: "Inflight standby root".into(),
                directive: "构建并在完成后汇报".into(),
                project_id: Some(proj_id),
                creator_id: Some("user".into()),
                agent_key: Some(holder_key.clone()),
                initial_owner: Some(holder_key.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    // Schedule a pending timer (no child tasks) so `turn.end` resolves to `Idle`
    // while background work is still in flight — mirroring `task-c0264025` Turn 2.
    rt.schedule_timer(&holder_key, Some(root.task_id.clone()), 60, "build in flight");
    assert!(rt.has_pending_timer(&root.task_id));

    let user_summary = "构建正在后台跑，完成后立刻跑断言并汇报。";
    let res = rt
        .handle_kernel_tool(
            &root.task_id,
            &rt.get_task(&root.task_id).unwrap().snapshot,
            &holder_key,
            &ToolCall {
                call_id: "c-standby-turn-end".into(),
                name: "turn.end".into(),
                arguments: [
                    ("deliveryOutcome".into(), json!("executed_pending_review")),
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("Rebuild in flight.")),
                    ("userSummary".into(), json!(user_summary)),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(res.ok, "turn.end failed: {}", res.output);

    let history = rt.read_chat_history(Some(&holder_key));
    let root_msgs: Vec<_> = history
        .into_iter()
        .filter(|e| e.data.get("taskId").and_then(Value::as_str) == Some(root.task_id.as_str()))
        .collect();
    assert!(
        root_msgs.iter().any(|e| {
            e.data
                .get("content")
                .and_then(Value::as_str)
                .is_some_and(|c| c.contains(user_summary))
        }),
        "expected standby userSummary in chat history, got: {root_msgs:?}"
    );
    assert!(
        root_msgs
            .iter()
            .all(|e| e.data.get("isTaskConclusion").and_then(Value::as_bool) != Some(true)),
        "inflight turn.end must NOT emit premature isTaskConclusion=true card: {root_msgs:?}"
    );
}

#[tokio::test]
async fn routine_non_high_risk_multi_file_edit_closes_without_reviewer_while_l2_still_requires_receipt() {
    use ha_operators::review_op::{
        AcceptanceConsumer, EngineeringAcceptanceFailureKind, EngineeringDeliveryAcceptanceVerdict,
    };
    use ha_types::DeliveryOutcome;

    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }
    let base = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent");
    std::fs::create_dir_all(&base).unwrap();
    let root = TestRoot(base.join(format!(
        "ha-l0-routine-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    )));
    std::fs::create_dir_all(&root.0).unwrap();
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        false,
    );
    let ws = rt.create_workspace_with_machine("routine-bb", &root.0.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit = ha_types::default_explicit_agent_for_project(&proj_id);
    let implicit = ha_types::default_implicit_agent_for_project(&proj_id);

    let create_eng_task = |title: &str, files: Vec<&str>, verified: bool| -> String {
        let task = rt
            .create_task(
                TaskCreateInput {
                    title: title.into(),
                    directive: title.into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(explicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    task_kind: Some(TaskKind::Coding),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let jp = rt.store.journal_path(&task.task_id);
        rt.store
            .append(
                &jp,
                "task.started",
                BTreeMap::from([("owner".into(), json!(implicit))]),
            )
            .unwrap();
        rt.store
            .append(
                &jp,
                "tool.result",
                BTreeMap::from([
                    ("callId".into(), json!("c-edit")),
                    ("name".into(), json!("edit_file")),
                    ("ok".into(), json!(true)),
                ]),
            )
            .unwrap();
        if verified {
            rt.store
                .append(
                    &jp,
                    "tool.call",
                    BTreeMap::from([
                        ("callId".into(), json!("c-verify")),
                        ("name".into(), json!("exec_command")),
                        ("arguments".into(), json!({ "command": "cargo test -p ha-runtime" })),
                    ]),
                )
                .unwrap();
            rt.store
                .append(
                    &jp,
                    "tool.result",
                    BTreeMap::from([
                        ("callId".into(), json!("c-verify")),
                        ("name".into(), json!("exec_command")),
                        ("ok".into(), json!(true)),
                    ]),
                )
                .unwrap();
        }
        let fc_json: Vec<Value> = files
            .into_iter()
            .map(|p| json!({ "path": p, "added": 5, "removed": 1 }))
            .collect();
        rt.store
            .append(
                &jp,
                "checkpoint",
                BTreeMap::from([
                    ("checkpointId".into(), json!(format!("ckpt-{}", task.task_id))),
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("done")),
                    ("compressed".into(), json!({ "summary": "done", "fileChanges": fc_json })),
                ]),
            )
            .unwrap();
        rt.store
            .append(
                &jp,
                "task.updated",
                BTreeMap::from([
                    ("deliveryVersion".into(), json!(1)),
                    ("deliveryOutcome".into(), json!("verified_delivered")),
                ]),
            )
            .unwrap();
        task.task_id
    };

    let routine_tid = create_eng_task(
        "Routine 4-file edit",
        vec!["src/a.rs", "src/b.rs", "src/c.rs", "src/d.rs"],
        false,
    );
    let l2_tid = create_eng_task("L2 store edit", vec!["crates/ha-store/src/lib.rs"], true);

    let rt_rehydrated = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        false,
    );

    let routine_verdict = rt_rehydrated.evaluate_task_delivery_acceptance(
        &routine_tid,
        AcceptanceConsumer::TaskCloseSucceeded,
        Some(DeliveryOutcome::VerifiedDelivered),
    );
    assert!(
        routine_verdict.is_allowed(),
        "routine non-high-risk 4-file edit must close without Reviewer: {routine_verdict:?}"
    );

    let l2_verdict = rt_rehydrated.evaluate_task_delivery_acceptance(
        &l2_tid,
        AcceptanceConsumer::TaskCloseSucceeded,
        Some(DeliveryOutcome::VerifiedDelivered),
    );
    assert!(
        matches!(
            l2_verdict,
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::MissingReceipt,
                ..
            }
        ),
        "L2 high-risk file must still require ReviewReceipt: {l2_verdict:?}"
    );
}
