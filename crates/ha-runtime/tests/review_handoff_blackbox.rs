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
