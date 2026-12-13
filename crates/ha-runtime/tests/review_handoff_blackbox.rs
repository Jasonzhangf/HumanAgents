use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::{task_create_op, TaskCreateInput};
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{SubagentRole, TaskKind, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn args(value: Value) -> BTreeMap<String, Value> {
    value
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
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
    let ws = rt.create_workspace("standby", &root.0.to_string_lossy());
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
    assert!(waiting.active_lease.is_none());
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

#[tokio::test]
async fn report_version_is_preserved_when_parent_changes_before_reviewer_turn_end() {
    let root = std::env::temp_dir().join(format!("ha-review-binding-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let config = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(config, true);
    let project_id = "review-binding-project";
    let owner = "project:review-binding-project:implicit";
    let parent = task_create_op(
        &rt.store,
        TaskCreateInput {
            title: "被审任务".into(),
            directive: "验证交付版本绑定".into(),
            project_id: Some(project_id.into()),
            creator_id: Some(owner.into()),
            agent_key: Some(owner.into()),
            task_kind: Some(TaskKind::Work),
            ..Default::default()
        },
    )
    .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&parent.task_id),
            "task.updated",
            BTreeMap::from([("deliveryVersion".into(), Value::from(4))]),
        )
        .unwrap();
    let reviewer = task_create_op(
        &rt.store,
        TaskCreateInput {
            title: "独立审查".into(),
            directive: "审查被审任务".into(),
            project_id: Some(project_id.into()),
            parent_task_id: Some(parent.task_id.clone()),
            creator_id: Some(owner.into()),
            initial_owner: Some(owner.into()),
            agent_key: Some(owner.into()),
            subagent_role: Some(SubagentRole::Reviewer),
            task_kind: Some(TaskKind::Work),
            ..Default::default()
        },
    )
    .unwrap();

    let report = rt.handle_kernel_tool(&reviewer.task_id, &reviewer, owner, &ToolCall {
        call_id: "report".into(), name: "review.write_report".into(),
        arguments: args(json!({"content":"# Review\n\nFiles checked. Gate 1 behavior was exercised. Gate 2 plan was checked. Verdict: pass."})),
    }, &[]).await.unwrap();
    assert!(
        report.ok,
        "review report must be accepted: {}",
        report.output
    );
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
            BTreeMap::from([("deliveryVersion".into(), Value::from(5))]),
        )
        .unwrap();
    let ended = rt
        .handle_kernel_tool(
            &reviewer.task_id,
            &reviewer,
            owner,
            &ToolCall {
                call_id: "end".into(),
                name: "turn.end".into(),
                arguments: args(
                    json!({"outcome":"succeeded", "verdict":"ok", "summary":"报告完成"}),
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
    assert_eq!(updated_parent.delivery_version, 5);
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
    let workspace = rt.create_workspace("Handoff Receiver", &workspace_dir.to_string_lossy());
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
