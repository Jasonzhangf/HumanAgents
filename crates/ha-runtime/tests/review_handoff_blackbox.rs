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
