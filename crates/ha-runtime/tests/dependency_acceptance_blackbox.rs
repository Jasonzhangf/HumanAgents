//! Public kernel-tool integration for Manager-selected dependency intent.
//! Failure mode: dependency metadata or manager acceptance intent may be lost between dispatch,
//! Journal rebuild, and queue admission. This suite uses `handle_kernel_tool` and inspects the
//! persisted task projection plus the runnable DAG view.
use std::sync::Arc;

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::fsm::{authorize_turn_tool_calls, resolve_turn_tool_policy, TurnToolAuthDecision, TurnToolPolicyInput};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{TaskKind, TaskStatus};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs;

fn args(value: Value) -> BTreeMap<String, Value> {
    value
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

#[tokio::test]
async fn manager_acceptance_intent_persists_and_unsatisfied_dependency_waits() {
    let data_root = std::env::temp_dir().join(format!(
        "ha-dependency-acceptance-{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&data_root).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(data_root.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("DependencyAcceptance", &data_root.to_string_lossy(), None, None);
    let project_id = ws.projects[0].id.clone();
    let manager_key = ha_types::default_implicit_agent_for_project(&project_id);
    let manager = rt
        .create_task(
            TaskCreateInput {
                title: "Manager orchestration".into(),
                directive: "Create one gated worker and one dependent".into(),
                project_id: Some(project_id.clone()),
                agent_key: Some(manager_key.clone()),
                initial_owner: Some(manager_key.clone()),
                creator_id: Some(manager_key.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let implicit_manager_tools = ha_operators::fsm::resolve_role_tool_definitions(ha_types::ConsoleAgentRole::Implicit, None);
    assert!(implicit_manager_tools.iter().any(|tool| tool.name == "task.accept"));
    assert!(implicit_manager_tools.iter().any(|tool| tool.name == "task.reject"));
    let implicit_manager_policy = resolve_turn_tool_policy(&TurnToolPolicyInput {
        role: ha_types::ConsoleAgentRole::Implicit,
        subagent_role: None,
        is_design_agent: false,
        write_scope: &[],
        is_active_ceo_node: false,
            project_has_inflight_execution: false,
    });

    let worker_call = rt
        .handle_kernel_tool(
            &manager.task_id,
            &manager,
            &manager_key,
            &ha_types::ToolCall {
                call_id: "spawn-gated-worker".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "title": "Gated worker",
                    "directive": "Complete and submit the task",
                    "role": "worker",
                    "taskKind": "fast",
                    "requiresManagerAcceptance": true,
                    "deferred": true
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        worker_call.ok,
        "worker creation failed: {}",
        worker_call.output
    );
    let worker_json: Value = serde_json::from_str(&worker_call.output).unwrap();
    let worker_id = worker_json["snapshot"]["taskId"]
        .as_str()
        .or_else(|| worker_json["taskId"].as_str())
        .unwrap()
        .to_string();
    assert!(
        rt.get_task(&worker_id)
            .unwrap()
            .snapshot
            .requires_manager_acceptance
    );

    // Under live DAG staging, external `swarm.spawn` with an unfinished active `dependsOn`
    // succeeds and persists the dependency metadata while staying queued until upstream settles.
    let staged_spawn = rt
        .handle_kernel_tool(
            &manager.task_id,
            &manager,
            &manager_key,
            &ha_types::ToolCall {
                call_id: "spawn-dependent-staged".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "title": "Staged Dependent worker",
                    "directive": "Stage cleanly while upstream is active",
                    "role": "worker",
                    "taskKind": "fast",
                    "dependsOn": [worker_id.clone()],
                    "dependencyRequirements": { (worker_id.clone()): "accepted" },
                    "deferred": true
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        staged_spawn.ok,
        "unfinished active dependsOn must stage cleanly: {}",
        staged_spawn.output
    );
    let staged_json: Value = serde_json::from_str(&staged_spawn.output).unwrap();
    let staged_id = staged_json["snapshot"]["taskId"]
        .as_str()
        .or_else(|| staged_json["taskId"].as_str())
        .unwrap()
        .to_string();
    assert_eq!(
        rt.get_task(&staged_id).unwrap().snapshot.depends_on,
        vec![worker_id.clone()]
    );

    // Internal kernel graph fixture for scheduler Accepted/Submitted/Verified wait-edge tests.
    let dependent_snap = rt
        .create_task(
            TaskCreateInput {
                title: "Dependent worker".into(),
                directive: "Wait for the accepted prerequisite".into(),
                project_id: Some(project_id.clone()),
                parent_task_id: Some(manager.task_id.clone()),
                manager_id: Some(manager_key.clone()),
                agent_key: Some(manager_key.clone()),
                initial_owner: Some(manager_key.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                depends_on: vec![worker_id.clone()],
                dependency_requirements: BTreeMap::from([(
                    worker_id.clone(),
                    ha_types::DependencyRequirement::Accepted,
                )]),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let dependent_id = dependent_snap.task_id;

    let submitted_dependent = rt.create_task(TaskCreateInput {
        title: "Submitted-edge dependent".into(),
        directive: "Run after upstream submits".into(),
        project_id: Some(project_id.clone()),
        agent_key: Some(manager_key.clone()),
        task_kind: Some(TaskKind::Fast),
        depends_on: vec![worker_id.clone()],
        dependency_requirements: BTreeMap::from([(worker_id.clone(), ha_types::DependencyRequirement::Submitted)]),
        ..Default::default()
    }, true, CreateTrustLevel::Internal).unwrap().snapshot;
    let verified_dependent = rt.create_task(TaskCreateInput {
        title: "Verified-edge dependent".into(),
        directive: "Run after formal verified delivery".into(),
        project_id: Some(project_id.clone()),
        agent_key: Some(manager_key.clone()),
        task_kind: Some(TaskKind::Fast),
        depends_on: vec![worker_id.clone()],
        dependency_requirements: BTreeMap::from([(worker_id.clone(), ha_types::DependencyRequirement::Verified)]),
        ..Default::default()
    }, true, CreateTrustLevel::Internal).unwrap().snapshot;

    let worker = rt.get_task(&worker_id).unwrap().snapshot;
    let turn_end = rt
        .handle_kernel_tool(
            &worker_id,
            &worker,
            &manager_key,
            &ha_types::ToolCall {
                call_id: "submit-gated-worker".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "summary": "Worker submitted its result for Manager acceptance"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(turn_end.ok, "worker turn.end failed: {}", turn_end.output);

    let worker = rt.get_task(&worker_id).unwrap().snapshot;
    let submitted = rt.get_task(&dependent_id).unwrap().snapshot;
    assert_eq!(submitted.dependency_requirements.get(&worker_id), Some(&ha_types::DependencyRequirement::Accepted));
    assert_eq!(worker.status, TaskStatus::ReadyForReview);
    assert_eq!(submitted.status, TaskStatus::Queued);
    assert_ne!(rt.get_task(&submitted_dependent.task_id).unwrap().snapshot.status, TaskStatus::Queued,
        "submitted edge must release when the worker's return is durably submitted");
    assert_eq!(rt.get_task(&verified_dependent.task_id).unwrap().snapshot.status, TaskStatus::Queued,
        "verified edge must stay blocked after submission");
    let task_map: std::collections::HashMap<String, Arc<ha_types::TaskSnapshot>> = rt
        .list_tasks(Some(&project_id))
        .into_iter()
        .map(|task| (task.snapshot.task_id.clone(), Arc::new(task.snapshot)))
        .collect();
    assert!(
        !ha_operators::dag_sched_op::summarize_dag_state(&task_map, &HashSet::new(),)
            .ready_ids
            .contains(&dependent_id),
        "dependent must remain ineligible until the accepted prerequisite completes"
    );

    // The delivery checkpoint ID and version are the receipt returned to the Manager.
    // Acceptance is an internal task decision and must release this dependent exactly once.
    let manager_actor = worker
        .manager_id
        .clone()
        .expect("persisted manager identity");
    assert_eq!(manager_actor, manager_key, "the creating implicit Manager owns child acceptance");
    let task_read = rt.handle_kernel_tool(
        &manager.task_id,
        &manager,
        &manager_key,
        &ha_types::ToolCall {
            call_id: "manager-read-submitted-delivery".into(),
            name: "task.inspect".into(),
            arguments: args(json!({"taskId":worker_id})),
        },
        &[],
    ).await.expect("implicit Manager can inspect submitted task");
    assert!(task_read.ok, "Manager task.inspect failed: {}", task_read.output);
    let task_read: Value = serde_json::from_str(&task_read.output).unwrap();
    let receipt_id = task_read["checkpoint"]["checkpointId"].as_str().expect("Manager-visible delivery ID").to_string();
    let receipt_version = task_read["deliveryVersion"].as_u64().expect("Manager-visible delivery version");
    let unauthorized = rt
        .handle_kernel_tool(
            &manager.task_id,
            &manager,
            "other-project:explicit",
            &ha_types::ToolCall {
                call_id: "unauthorized-acceptance".into(),
                name: "task.accept".into(),
                arguments: args(json!({"taskId":worker_id, "deliveryEventId":receipt_id, "deliveryVersion":receipt_version})),
            },
            &[],
        )
        .await
        .expect("task.accept public route");
    assert!(
        !unauthorized.ok,
        "only the persisted Manager may accept this task"
    );
    assert_eq!(
        rt.get_task(&worker_id).unwrap().snapshot.status,
        TaskStatus::ReadyForReview
    );
    let authorized_call = ha_types::ToolCall {
        call_id: "manager-policy-acceptance".into(),
        name: "task.accept".into(),
        arguments: args(json!({"taskId":worker_id, "deliveryEventId":receipt_id, "deliveryVersion":receipt_version})),
    };
    assert!(matches!(
        authorize_turn_tool_calls(&[authorized_call], &implicit_manager_policy, &[])[0].1,
        TurnToolAuthDecision::Allowed(_)
    ), "the actual implicit Manager role policy must authorize task.accept");
    let stale = rt
        .handle_kernel_tool(
            &manager.task_id,
            &manager,
            &manager_actor,
            &ha_types::ToolCall {
                call_id: "reject-stale-acceptance".into(),
                name: "task.accept".into(),
                arguments: args(json!({
                    "taskId": worker_id,
                    "deliveryEventId": receipt_id,
                    "deliveryVersion": receipt_version + 1
                })),
            },
            &[],
        )
        .await
        .expect("task.accept public route must exist");
    assert!(!stale.ok, "stale delivery version must be refused");
    assert_eq!(
        rt.get_task(&worker_id).unwrap().snapshot.status,
        TaskStatus::ReadyForReview
    );

    let accepted = rt
        .handle_kernel_tool(
            &manager.task_id,
            &manager,
            &manager_actor,
            &ha_types::ToolCall {
                call_id: "accept-gated-worker".into(),
                name: "task.accept".into(),
                arguments: args(json!({
                    "taskId": worker_id,
                    "deliveryEventId": receipt_id,
                    "deliveryVersion": receipt_version
                })),
            },
            &[],
        )
        .await
        .expect("task.accept public route must exist");
    assert!(
        accepted.ok,
        "Manager acceptance failed: {}",
        accepted.output
    );
    assert_eq!(
        rt.get_task(&worker_id).unwrap().snapshot.status,
        TaskStatus::Succeeded
    );
    assert!(
        rt.get_task(&dependent_id).unwrap().snapshot.status != TaskStatus::Queued,
        "accepted dependency should leave the waiting queue exactly once"
    );
    assert_eq!(rt.get_task(&verified_dependent.task_id).unwrap().snapshot.status, TaskStatus::Queued,
        "Manager acceptance alone must not release a verified edge");
    let accepted_snapshot = rt.get_task(&worker_id).unwrap().snapshot;
    assert_ne!(
        accepted_snapshot.delivery_outcome,
        Some(ha_types::DeliveryOutcome::VerifiedDelivered),
        "internal Manager acceptance must not forge formal engineering verification"
    );
    let replay = rt.handle_kernel_tool(
        &manager.task_id,
        &manager,
        &manager_actor,
        &ha_types::ToolCall {
            call_id: "replay-gated-worker-acceptance".into(),
            name: "task.accept".into(),
            arguments: args(json!({"taskId": worker_id, "deliveryEventId": receipt_id, "deliveryVersion": receipt_version})),
        },
        &[],
    ).await.expect("task.accept replay route");
    assert!(
        replay.ok,
        "same Manager decision must be idempotent: {}",
        replay.output
    );
    assert_eq!(
        rt.store
            .replay(&rt.store.journal_path(&worker_id))
            .iter()
            .filter(|e| e.kind == "task.accepted")
            .count(),
        1,
        "replaying one acceptance must not append another decision or wake"
    );
    rt.close_task_by_actor_with_result(
        &worker_id,
        &manager_actor,
        "succeeded",
        Some("Fast task accepted and formally delivered"),
        Some(ha_types::DeliveryOutcome::VerifiedDelivered),
    ).unwrap();
    assert_ne!(rt.get_task(&verified_dependent.task_id).unwrap().snapshot.status, TaskStatus::Queued,
        "formal verified closure must release a verified edge");

    let worker_key = format!("{project_id}:worker");
    let rejected_task = rt
        .create_task(
            TaskCreateInput {
                task_id: Some("reject-and-repair".into()),
                title: "Rejected worker delivery".into(),
                directive: "Submit work for Manager review".into(),
                project_id: Some(project_id.clone()),
                parent_task_id: Some(manager.task_id.clone()),
                creator_id: Some(manager_actor.clone()),
                manager_id: Some(manager_actor.clone()),
                initial_owner: Some(worker_key.clone()),
                agent_key: Some(worker_key.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                requires_manager_acceptance: true,
                workspace_cwd: Some(data_root.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let submitted = rt.handle_kernel_tool(
        &rejected_task.task_id,
        &rejected_task,
        &worker_key,
        &ha_types::ToolCall {
            call_id: "submit-for-rejection".into(),
            name: "turn.end".into(),
            arguments: args(json!({"outcome":"succeeded", "summary":"Submit this result for internal acceptance"})),
        },
        &[],
    ).await.unwrap();
    assert!(
        submitted.ok,
        "worker submission failed: {}",
        submitted.output
    );
    let before_rejection = rt.get_task(&rejected_task.task_id).unwrap().snapshot;
    assert_eq!(before_rejection.status, TaskStatus::ReadyForReview);
    let rejected_event_id = before_rejection
        .checkpoint
        .as_ref()
        .unwrap()
        .checkpoint_id
        .clone();
    let rejected_version = before_rejection.delivery_version;
    let original_workspace = before_rejection.workspace_cwd.clone();
    let submitted_result = before_rejection.checkpoint.clone().unwrap();
    let missing_reason = rt.handle_kernel_tool(
        &manager.task_id,
        &manager,
        &manager_actor,
        &ha_types::ToolCall {
            call_id: "reject-without-reason".into(),
            name: "task.reject".into(),
            arguments: args(json!({"taskId":rejected_task.task_id, "deliveryEventId":rejected_event_id, "deliveryVersion":rejected_version})),
        },
        &[],
    ).await.unwrap();
    assert!(!missing_reason.ok, "Manager rejection without correction must be explicit");
    assert_eq!(
        rt.store.replay(&rt.store.journal_path(&rejected_task.task_id))
            .iter().filter(|e| e.kind == "task.rejected").count(),
        0,
        "rejecting without a reason must not write a decision"
    );
    let rejected = rt.handle_kernel_tool(
        &manager.task_id,
        &manager,
        &manager_actor,
        &ha_types::ToolCall {
            call_id: "reject-worker-delivery".into(),
            name: "task.reject".into(),
            arguments: args(json!({"taskId":rejected_task.task_id, "deliveryEventId":rejected_event_id, "deliveryVersion":rejected_version, "reason":"Repair the failing behavior"})),
        },
        &[],
    ).await.unwrap();
    assert!(rejected.ok, "Manager rejection failed: {}", rejected.output);
    let repaired = rt.get_task(&rejected_task.task_id).unwrap().snapshot;
    assert!(
        matches!(repaired.status, TaskStatus::Queued | TaskStatus::Running),
        "rejection must make the same task runnable immediately: {:?}",
        repaired.status
    );
    assert_eq!(
        repaired.workspace_cwd, original_workspace,
        "rejection must keep the original workspace"
    );
    assert_eq!(
        repaired.delivery_version,
        rejected_version + 1,
        "rejection invalidates the submitted version"
    );
    assert_eq!(repaired.manager_rejection_reason.as_deref(), Some("Repair the failing behavior"));
    assert_eq!(
        repaired.checkpoint.as_ref().map(|checkpoint| &checkpoint.checkpoint_id),
        Some(&submitted_result.checkpoint_id),
        "the worker's rejected result must remain available to its recovery turn"
    );
    let replay_rejection = rt.handle_kernel_tool(
        &manager.task_id,
        &manager,
        &manager_actor,
        &ha_types::ToolCall {
            call_id: "replay-worker-rejection".into(),
            name: "task.reject".into(),
            arguments: args(json!({"taskId":rejected_task.task_id, "deliveryEventId":rejected_event_id, "deliveryVersion":rejected_version})),
        },
        &[],
    ).await.unwrap();
    assert!(
        replay_rejection.ok,
        "same rejection must replay idempotently: {}",
        replay_rejection.output
    );
    assert_eq!(
        rt.store
            .replay(&rt.store.journal_path(&rejected_task.task_id))
            .iter()
            .filter(|e| e.kind == "task.rejected")
            .count(),
        1
    );
    drop(rt);
    let restarted = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(data_root.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        false,
    );
    let rebuilt_worker = restarted.get_task(&worker_id).unwrap().snapshot;
    assert_eq!(rebuilt_worker.accepted_delivery_event_id.as_deref(), Some(receipt_id.as_str()));
    assert_eq!(rebuilt_worker.accepted_delivery_version, Some(receipt_version));
    assert_eq!(
        restarted.get_task(&dependent_id).unwrap().snapshot.dependency_requirements.get(&worker_id),
        Some(&ha_types::DependencyRequirement::Accepted),
        "the accepted edge contract must survive Journal reconstruction"
    );
    assert_eq!(
        restarted.get_task(&verified_dependent.task_id).unwrap().snapshot.dependency_requirements.get(&worker_id),
        Some(&ha_types::DependencyRequirement::Verified),
        "the verified edge contract must survive Journal reconstruction"
    );
    assert_eq!(
        restarted.get_task(&rejected_task.task_id).unwrap().snapshot.delivery_version,
        rejected_version + 1,
        "rejection must keep the stale delivery invalid after Journal reconstruction"
    );
    let rebuilt_rejected = restarted.get_task(&rejected_task.task_id).unwrap().snapshot;
    assert_eq!(rebuilt_rejected.manager_rejection_reason.as_deref(), Some("Repair the failing behavior"));
    assert_eq!(rebuilt_rejected.checkpoint.as_ref().map(|checkpoint| &checkpoint.checkpoint_id), Some(&submitted_result.checkpoint_id));

    drop(restarted);
    fs::remove_dir_all(&data_root).unwrap();
}

#[tokio::test]
async fn replaying_an_old_rejection_preserves_a_new_submission_and_terminal_state() {
    use ha_types::JournalSink;

    let data_root = std::env::temp_dir().join(format!(
        "ha-old-rejection-replay-{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&data_root).unwrap();
    let rt = KernelRuntime::new(resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(data_root.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    })), true);
    let workspace = rt.create_workspace_with_machine("OldRejectionReplay", &data_root.to_string_lossy(), None, None);
    let project_id = workspace.projects[0].id.clone();
    let manager_key = ha_types::default_implicit_agent_for_project(&project_id);
    let manager = rt.create_task(TaskCreateInput {
        title: "Manager".into(),
        directive: "Review the current worker delivery".into(),
        project_id: Some(project_id.clone()),
        agent_key: Some(manager_key.clone()),
        initial_owner: Some(manager_key.clone()),
        creator_id: Some(manager_key.clone()),
        task_kind: Some(TaskKind::Fast),
        ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap().snapshot;
    let worker = rt.create_task(TaskCreateInput {
        title: "Worker".into(),
        directive: "Repair the rejected result".into(),
        project_id: Some(project_id),
        parent_task_id: Some(manager.task_id.clone()),
        manager_id: Some(manager_key.clone()),
        agent_key: Some(manager_key.clone()),
        initial_owner: Some(manager_key.clone()),
        subagent_role: Some(ha_types::SubagentRole::Worker),
        task_kind: Some(TaskKind::Fast),
        requires_manager_acceptance: true,
        ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap().snapshot;
    let journal_path = rt.store.journal_path(&worker.task_id);
    let append_checkpoint = |checkpoint_id: &str, version: u64| {
        let mut checkpoint = BTreeMap::new();
        checkpoint.insert("checkpointId".into(), json!(checkpoint_id));
        checkpoint.insert("outcome".into(), json!("succeeded"));
        checkpoint.insert("title".into(), json!(format!("Delivery {version}")));
        checkpoint.insert("summary".into(), json!(format!("submitted version {version}")));
        checkpoint.insert("detail".into(), json!(format!("result body {version}")));
        checkpoint.insert("taskStatus".into(), json!("ready_for_review"));
        checkpoint.insert("deliveryVersion".into(), json!(version));
        rt.store.append(&journal_path, "checkpoint", checkpoint).unwrap();
    };
    append_checkpoint("old-delivery-2", 2);
    let first_submission = rt.store.rebuild_task_snapshot(&worker.task_id).unwrap();
    let mut rejected = BTreeMap::new();
    rejected.insert("managerId".into(), json!(manager_key));
    rejected.insert("deliveryEventId".into(), json!("old-delivery-2"));
    rejected.insert("deliveryVersion".into(), json!(2));
    rejected.insert("nextDeliveryVersion".into(), json!(3));
    rejected.insert("reason".into(), json!("Repair the null case"));
    rt.store.cas_task_transition_box(
        &worker.task_id,
        first_submission.owner_epoch,
        "task.rejected",
        Box::new(move |_, _| rejected),
    ).unwrap();

    let mut revised_version = BTreeMap::new();
    revised_version.insert("deliveryVersion".into(), json!(4));
    rt.store.append(&journal_path, "task.updated", revised_version).unwrap();
    append_checkpoint("new-delivery-4", 4);
    let new_submission = rt.store.rebuild_task_snapshot(&worker.task_id).unwrap();
    assert_eq!(new_submission.status, TaskStatus::ReadyForReview);
    let events_before_replay = rt.store.replay(&journal_path);
    let stale_replay = rt.handle_kernel_tool(
        &manager.task_id,
        &manager,
        &manager_key,
        &ha_types::ToolCall {
            call_id: "old-rejection-after-new-checkpoint".into(),
            name: "task.reject".into(),
            arguments: args(json!({"taskId":worker.task_id, "deliveryEventId":"old-delivery-2", "deliveryVersion":2})),
        },
        &[],
    ).await.unwrap();
    assert!(stale_replay.ok, "old decision replay should be idempotent: {}", stale_replay.output);
    assert!(stale_replay.output.contains("\"replayed\":true"));
    assert_eq!(rt.store.replay(&journal_path).len(), events_before_replay.len(), "old replay must not append or queue anything");
    let after_new_replay = rt.store.rebuild_task_snapshot(&worker.task_id).unwrap();
    assert_eq!(after_new_replay.status, TaskStatus::ReadyForReview);
    assert_eq!(after_new_replay.delivery_version, 4);
    assert_eq!(after_new_replay.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()), Some("new-delivery-4"));
    assert_eq!(after_new_replay.manager_rejection_reason, None);

    let mut closed = BTreeMap::new();
    closed.insert("outcome".into(), json!("succeeded"));
    closed.insert("closedBy".into(), json!(manager_key));
    rt.store.append(&journal_path, "task.closed", closed).unwrap();
    let terminal = rt.store.rebuild_task_snapshot(&worker.task_id).unwrap();
    assert_eq!(terminal.status, TaskStatus::Succeeded);
    let events_before_terminal_replay = rt.store.replay(&journal_path);
    let terminal_replay = rt.handle_kernel_tool(
        &manager.task_id,
        &manager,
        &manager_key,
        &ha_types::ToolCall {
            call_id: "old-rejection-after-terminal-close".into(),
            name: "task.reject".into(),
            arguments: args(json!({"taskId":worker.task_id, "deliveryEventId":"old-delivery-2", "deliveryVersion":2})),
        },
        &[],
    ).await.unwrap();
    assert!(terminal_replay.ok, "terminal task old decision replay should be idempotent: {}", terminal_replay.output);
    assert_eq!(rt.store.replay(&journal_path).len(), events_before_terminal_replay.len());
    let after_terminal_replay = rt.store.rebuild_task_snapshot(&worker.task_id).unwrap();
    assert_eq!(after_terminal_replay.status, TaskStatus::Succeeded);
    assert_eq!(after_terminal_replay.stage, Some(ha_types::TaskStage::Closed));
    drop(rt);
    fs::remove_dir_all(&data_root).unwrap();
}

#[test]
fn owner_epoch_cas_serializes_competing_manager_decisions() {
    use ha_types::JournalSink;
    use std::sync::{Arc, Barrier};

    let data_root = std::env::temp_dir().join(format!(
        "ha-manager-decision-cas-{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&data_root).unwrap();
    let store = Arc::new(ha_store::JsonlStore::new(&data_root));
    let task_id = "task-manager-decision-cas";
    let mut created = BTreeMap::new();
    created.insert("title".into(), json!("CAS delivery"));
    created.insert("directive".into(), json!("one decision wins"));
    created.insert("managerId".into(), json!("cas:implicit"));
    created.insert("ownerEpoch".into(), json!(7));
    store.append(&store.journal_path(task_id), "task.created", created).unwrap();
    let expected_epoch = store.rebuild_task_snapshot(task_id).unwrap().owner_epoch;
    let barrier = Arc::new(Barrier::new(3));

    let submit = |kind: &'static str| {
        let store = Arc::clone(&store);
        let barrier = Arc::clone(&barrier);
        std::thread::spawn(move || {
            let mut data = BTreeMap::new();
            data.insert("managerId".into(), json!("cas:implicit"));
            data.insert("deliveryEventId".into(), json!("submitted-v4"));
            data.insert("deliveryVersion".into(), json!(4));
            if kind == "task.rejected" {
                data.insert("reason".into(), json!("repair this result"));
                data.insert("nextDeliveryVersion".into(), json!(5));
            }
            barrier.wait();
            store.cas_task_transition_box(
                task_id,
                expected_epoch,
                kind,
                Box::new(move |_, _| data),
            )
        })
    };
    let accepted = submit("task.accepted");
    let rejected = submit("task.rejected");
    barrier.wait();
    let accepted = accepted.join().unwrap();
    let rejected = rejected.join().unwrap();
    assert_ne!(accepted.is_ok(), rejected.is_ok(), "exactly one competing CAS decision commits");
    let conflict = if accepted.is_err() { accepted.unwrap_err() } else { rejected.unwrap_err() };
    assert!(matches!(conflict, ha_types::KernelError::CasConflict { .. }), "losing decision must observe the changed owner_epoch: {conflict}");

    let events = store.replay(&store.journal_path(task_id));
    let decisions = events.iter().filter(|e| matches!(e.kind.as_str(), "task.accepted" | "task.rejected")).collect::<Vec<_>>();
    assert_eq!(decisions.len(), 1, "the journal contains one winning decision");
    let snapshot = store.rebuild_task_snapshot(task_id).unwrap();
    assert_eq!(snapshot.owner_epoch, expected_epoch + 1, "the winning transition advances owner_epoch exactly once");
    match decisions[0].kind.as_str() {
        "task.accepted" => {
            assert_eq!(snapshot.status, TaskStatus::Succeeded);
            assert_eq!(snapshot.accepted_delivery_event_id.as_deref(), Some("submitted-v4"));
        }
        "task.rejected" => {
            assert_eq!(snapshot.status, TaskStatus::ReadyForReview);
            assert_eq!(snapshot.manager_rejection_reason.as_deref(), Some("repair this result"));
        }
        _ => unreachable!(),
    }
    fs::remove_dir_all(&data_root).unwrap();
}

#[tokio::test]
async fn boot_recovers_a_durable_rejection_that_crashed_before_queue_admission() {
    use ha_types::JournalSink;

    let data_root = std::env::temp_dir().join(format!(
        "ha-rejection-crash-gap-{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&data_root).unwrap();
    let cfg = || resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(data_root.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg(), true);
    let workspace = rt.create_workspace_with_machine("RejectionRecovery", &data_root.to_string_lossy(), None, None);
    let project_id = workspace.projects[0].id.clone();
    let manager_key = ha_types::default_implicit_agent_for_project(&project_id);
    let manager = rt.create_task(
        TaskCreateInput {
            title: "Manager".into(),
            directive: "Decide the worker's submitted result".into(),
            project_id: Some(project_id.clone()),
            agent_key: Some(manager_key.clone()),
            initial_owner: Some(manager_key.clone()),
            creator_id: Some(manager_key.clone()),
            task_kind: Some(TaskKind::Fast),
            ..Default::default()
        },
        false,
        CreateTrustLevel::Internal,
    ).unwrap().snapshot;
    let worker = rt.create_task(
        TaskCreateInput {
            title: "Worker".into(),
            directive: "Submit work for Manager decision".into(),
            project_id: Some(project_id.clone()),
            parent_task_id: Some(manager.task_id.clone()),
            manager_id: Some(manager_key.clone()),
            creator_id: Some(manager_key.clone()),
            agent_key: Some(manager_key.clone()),
            initial_owner: Some(manager_key.clone()),
            subagent_role: Some(ha_types::SubagentRole::Worker),
            task_kind: Some(TaskKind::Fast),
            requires_manager_acceptance: true,
            workspace_cwd: Some(data_root.to_string_lossy().to_string()),
            ..Default::default()
        },
        false,
        CreateTrustLevel::Internal,
    ).unwrap().snapshot;
    let submission = rt.handle_kernel_tool(
        &worker.task_id,
        &worker,
        &manager_key,
        &ha_types::ToolCall {
            call_id: "submit-before-crash-gap".into(),
            name: "turn.end".into(),
            arguments: args(json!({"outcome":"succeeded", "summary":"Persisted result before rejection"})),
        },
        &[],
    ).await.unwrap();
    assert!(submission.ok, "worker submit failed: {}", submission.output);
    let submitted = rt.store.rebuild_task_snapshot(&worker.task_id).unwrap();
    assert_eq!(submitted.status, TaskStatus::ReadyForReview);
    let delivery_event_id = submitted.checkpoint.as_ref().unwrap().checkpoint_id.clone();
    let delivery_version = submitted.delivery_version;
    let mut rejected = BTreeMap::new();
    rejected.insert("managerId".into(), json!(manager_key));
    rejected.insert("deliveryEventId".into(), json!(delivery_event_id));
    rejected.insert("deliveryVersion".into(), json!(delivery_version));
    rejected.insert("nextDeliveryVersion".into(), json!(delivery_version + 1));
    rejected.insert("reason".into(), json!("Resume from the recorded result"));
    rt.store.cas_task_transition_box(
        &worker.task_id,
        submitted.owner_epoch,
        "task.rejected",
        Box::new(move |_, _| rejected),
    ).unwrap();
    let pre_crash_journal = rt.store.replay(&rt.store.journal_path(&worker.task_id));
    let rejection_seq = pre_crash_journal.iter().find(|e| e.kind == "task.rejected").unwrap().seq;
    assert!(!pre_crash_journal.iter().any(|e| e.seq > rejection_seq && e.kind == "task.queued"));
    drop(rt);

    let recovered = KernelRuntime::new(cfg(), false);
    let boot_journal = recovered.store.replay(&recovered.store.journal_path(&worker.task_id));
    assert!(!boot_journal.iter().any(|e| e.seq > rejection_seq && e.kind == "task.queued"),
        "running-only boot must NOT auto-enqueue non-running tasks");
    let pre_enqueue_snap = recovered.store.rebuild_task_snapshot(&worker.task_id).unwrap();
    assert!(pre_enqueue_snap.delivery_version >= delivery_version + 1);
    assert_eq!(pre_enqueue_snap.manager_rejection_reason.as_deref(), Some("Resume from the recorded result"));
    assert!(pre_enqueue_snap.checkpoints.iter().any(|checkpoint| checkpoint.checkpoint_id == delivery_event_id),
        "boot must retain the rejected checkpoint in the same task history");

    recovered.enqueue(&worker.task_id).unwrap();
    let recovered_journal = recovered.store.replay(&recovered.store.journal_path(&worker.task_id));
    assert!(recovered_journal.iter().any(|e| e.seq > rejection_seq && e.kind == "task.queued"),
        "explicit enqueue must durably admit the rejected task");
    for _ in 0..256 {
        if recovered.store.replay(&recovered.store.journal_path(&worker.task_id))
            .iter().any(|e| e.seq > rejection_seq && e.kind == "task.started") {
            break;
        }
        tokio::task::yield_now().await;
    }
    let recovered_journal = recovered.store.replay(&recovered.store.journal_path(&worker.task_id));
    assert!(recovered_journal.iter().any(|e| e.seq > rejection_seq && e.kind == "task.started"),
        "explicit enqueue must start the same original task");
    let recovered_snapshot = recovered.store.rebuild_task_snapshot(&worker.task_id).unwrap();
    assert!(recovered_snapshot.delivery_version >= delivery_version + 1);
    assert!(recovered_snapshot.checkpoints.iter().any(|checkpoint| checkpoint.checkpoint_id == delivery_event_id),
        "recovery must retain the rejected checkpoint in the same task history");
    let _ = recovered.pause_agent(&manager_key).await;
    drop(recovered);
    fs::remove_dir_all(&data_root).unwrap();
}
