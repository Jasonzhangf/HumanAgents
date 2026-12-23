//! Public kernel-tool integration tests for `BUG-2026-1220-MIDFLIGHT-STEER-DAG`:
//! 1. Tier 1 (preferred): `swarm.send(taskId, deliveryMode="steer")` from Explicit/Implicit on active child.
//! 2. Tier 2 (live DAG): `swarm.spawn(dependsOn=[active_upstream])` stages a `Queued` downstream task
//!    (dead upstreams still rejected fail-closed), and `swarm.rewire` mutates queued/waiting/blocked
//!    edges/directives while rejecting cycles, dead upstreams, and running `dependsOn` mutations.
//! 3. Tier 3 (last resort): `swarm.stop` stops obsolete running/queued children (optional cascade to
//!    queued dependents) and rejects self-stop and cross-project/unauthorized stops.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::dag_sched_op::summarize_dag_state;
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, DeliveryOutcome,
    DependencyRequirement, TaskKind, TaskStage, TaskStatus, ToolCall,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

fn args(value: Value) -> BTreeMap<String, Value> {
    value
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn dag_summary(rt: &KernelRuntime) -> ha_operators::dag_sched_op::DagSummary {
    let map: HashMap<String, Arc<ha_types::TaskSnapshot>> = rt
        .list_tasks(None)
        .into_iter()
        .map(|t| (t.snapshot.task_id.clone(), Arc::new(t.snapshot)))
        .collect();
    summarize_dag_state(&map, &HashSet::new())
}

fn setup_runtime(tag: &str) -> (PathBuf, Arc<KernelRuntime>, String, String, String) {
    let data_root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
        "ha-midflight-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&data_root).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(data_root.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine(
        "MidflightTest",
        &data_root.to_string_lossy(),
        None,
        None,
    );
    let project_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&project_id);
    let implicit_key = default_implicit_agent_for_project(&project_id);
    (data_root, rt, project_id, explicit_key, implicit_key)
}

#[tokio::test]
async fn bug_2026_1220_midflight_stage_downstream_on_active_upstream_and_reject_dead() {
    let (data_root, rt, project_id, explicit_key, implicit_key) = setup_runtime("stage");
    let root = rt
        .create_task(
            TaskCreateInput {
                title: "Root explicit session".into(),
                directive: "Orchestrate epic film".into(),
                project_id: Some(project_id.clone()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let upstream = rt
        .create_task(
            TaskCreateInput {
                title: "Active impl line".into(),
                directive: "Render film".into(),
                project_id: Some(project_id.clone()),
                parent_task_id: Some(root.task_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                creator_id: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // 1. Explicit stages downstream verification task depending on active upstream.
    let staged = rt
        .handle_kernel_tool(
            &root.task_id,
            &root,
            &explicit_key,
            &ToolCall {
                call_id: "mf-stage-verify".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "title": "Independent repro verify",
                    "directive": "Verify fairness from spec only",
                    "taskKind": "fast",
                    "dependsOn": [upstream.task_id.clone()],
                    "deferred": true
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        staged.ok,
        "staging downstream on active upstream must succeed: {}",
        staged.output
    );
    let staged_json: Value = serde_json::from_str(&staged.output).unwrap();
    let downstream_id = staged_json["snapshot"]["taskId"]
        .as_str()
        .or_else(|| staged_json["taskId"].as_str())
        .unwrap()
        .to_string();
    let downstream_snap = rt.get_task(&downstream_id).unwrap().snapshot;
    assert_eq!(downstream_snap.depends_on, vec![upstream.task_id.clone()]);
    assert!(matches!(
        downstream_snap.status,
        TaskStatus::Queued | TaskStatus::Created
    ));

    // Upstream is still unfinished -> downstream must NOT be runnable yet.
    let dag_before = dag_summary(&rt);
    assert!(
        !dag_before.ready_ids.contains(&downstream_id),
        "downstream must wait while active upstream is unfinished"
    );

    // 2. Completing/closing upstream unlocks downstream.
    rt.close_task_by_actor_with_result(
        &upstream.task_id,
        &explicit_key,
        "succeeded",
        Some("impl done"),
        Some(DeliveryOutcome::InvestigatedOnly),
    )
    .unwrap();
    let dag_after = dag_summary(&rt);
    assert!(
        dag_after.ready_ids.contains(&downstream_id),
        "downstream must unlock once upstream completes: {:?}",
        dag_after.ready_ids
    );

    // 3. Dead upstream must still be rejected fail-closed.
    let dead = rt
        .create_task(
            TaskCreateInput {
                title: "Dead upstream".into(),
                directive: "failed job".into(),
                project_id: Some(project_id.clone()),
                parent_task_id: Some(root.task_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                creator_id: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.close_task_by_actor_with_result(
        &dead.task_id,
        &explicit_key,
        "failed",
        Some("crashed"),
        None,
    )
    .unwrap();
    let dead_spawn = rt
        .handle_kernel_tool(
            &root.task_id,
            &root,
            &explicit_key,
            &ToolCall {
                call_id: "mf-dead-dep".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "title": "Should reject dead dep",
                    "directive": "never run",
                    "taskKind": "fast",
                    "dependsOn": [dead.task_id.clone()],
                    "deferred": true
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        !dead_spawn.ok && dead_spawn.output.contains("死上游依赖拒绝"),
        "dead upstream must remain rejected fail-closed: {}",
        dead_spawn.output
    );

    let _ = fs::remove_dir_all(&data_root);
}

#[tokio::test]
async fn bug_2026_1220_midflight_steer_rewire_and_stop_lifecycle() {
    let (data_root, rt, project_id, explicit_key, implicit_key) = setup_runtime("ops");
    let ws_b = rt.create_workspace_with_machine(
        "OtherProject",
        &data_root.to_string_lossy(),
        None,
        None,
    );
    let proj_b = ws_b.projects[0].id.clone();
    let proj_b_explicit = default_explicit_agent_for_project(&proj_b);

    let root = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit root".into(),
                directive: "Manage mid-flight changes".into(),
                project_id: Some(project_id.clone()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let other_root = rt
        .create_task(
            TaskCreateInput {
                title: "Project B task".into(),
                directive: "isolated".into(),
                project_id: Some(proj_b.clone()),
                agent_key: Some(proj_b_explicit.clone()),
                initial_owner: Some(proj_b_explicit.clone()),
                creator_id: Some("user".into()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let leader = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit leader".into(),
                directive: "Initial strategy".into(),
                project_id: Some(project_id.clone()),
                parent_task_id: Some(root.task_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                creator_id: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // 1. Tier 1: Explicit steers active Implicit child via swarm.send.
    let steer_res = rt
        .handle_kernel_tool(
            &root.task_id,
            &root,
            &explicit_key,
            &ToolCall {
                call_id: "mf-steer-1".into(),
                name: "swarm.send".into(),
                arguments: args(json!({
                    "taskId": leader.task_id.clone(),
                    "message": "Mid-flight update: add anti-cheat checks",
                    "deliveryMode": "steer"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        steer_res.ok,
        "explicit must be able to steer implicit child: {}",
        steer_res.output
    );

    // Prepare upstream A, queued B depending on A, and queued C depending on B.
    let up_a = rt
        .create_task(
            TaskCreateInput {
                title: "Upstream A".into(),
                directive: "step A".into(),
                project_id: Some(project_id.clone()),
                parent_task_id: Some(leader.task_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                creator_id: Some(implicit_key.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let q_b = rt
        .create_task(
            TaskCreateInput {
                title: "Queued B".into(),
                directive: "old B directive".into(),
                project_id: Some(project_id.clone()),
                parent_task_id: Some(leader.task_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                creator_id: Some(implicit_key.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                depends_on: vec![up_a.task_id.clone()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let q_c = rt
        .create_task(
            TaskCreateInput {
                title: "Queued C".into(),
                directive: "step C".into(),
                project_id: Some(project_id.clone()),
                parent_task_id: Some(leader.task_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                creator_id: Some(implicit_key.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                depends_on: vec![q_b.task_id.clone()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // 2. Tier 2: swarm.rewire rejects cycle (B -> C when C -> B).
    let cycle_res = rt
        .handle_kernel_tool(
            &leader.task_id,
            &leader,
            &implicit_key,
            &ToolCall {
                call_id: "mf-rewire-cycle".into(),
                name: "swarm.rewire".into(),
                arguments: args(json!({
                    "taskId": q_b.task_id.clone(),
                    "addDependsOn": [q_c.task_id.clone()]
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!cycle_res.ok, "cycle in swarm.rewire must fail");

    // 3. Tier 2: swarm.rewire rejects dependsOn mutation on Running task (guiding to steer).
    let mut running_snap = up_a.clone();
    running_snap.status = TaskStatus::Running;
    running_snap.stage = Some(TaskStage::Executing);
    rt.cache_task_snapshot(&up_a.task_id, running_snap);
    let run_mut = rt
        .handle_kernel_tool(
            &leader.task_id,
            &leader,
            &implicit_key,
            &ToolCall {
                call_id: "mf-rewire-running".into(),
                name: "swarm.rewire".into(),
                arguments: args(json!({
                    "taskId": up_a.task_id.clone(),
                    "addDependsOn": [q_c.task_id.clone()]
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        !run_mut.ok && run_mut.output.contains("swarm.send"),
        "running dependsOn mutation must fail and suggest swarm.send steer: {}",
        run_mut.output
    );

    // 4. Tier 2: swarm.rewire updates dependencyRequirements + directive on queued B,
    //    then removes A to immediately unblock B!
    let rewire_req = rt
        .handle_kernel_tool(
            &leader.task_id,
            &leader,
            &implicit_key,
            &ToolCall {
                call_id: "mf-rewire-req".into(),
                name: "swarm.rewire".into(),
                arguments: args(json!({
                    "taskId": q_b.task_id.clone(),
                    "dependencyRequirements": { (up_a.task_id.clone()): "submitted" },
                    "directive": "new B directive",
                    "reason": "scope updated mid-flight"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(rewire_req.ok, "rewire req+directive failed: {}", rewire_req.output);
    let b_after_req = rt.get_task(&q_b.task_id).unwrap().snapshot;
    assert_eq!(b_after_req.directive, "new B directive");
    assert_eq!(
        b_after_req.dependency_requirements.get(&up_a.task_id).copied(),
        Some(DependencyRequirement::Submitted)
    );

    let rewire_unblock = rt
        .handle_kernel_tool(
            &leader.task_id,
            &leader,
            &implicit_key,
            &ToolCall {
                call_id: "mf-rewire-unblock".into(),
                name: "swarm.rewire".into(),
                arguments: args(json!({
                    "taskId": q_b.task_id.clone(),
                    "removeDependsOn": [up_a.task_id.clone()],
                    "reason": "no longer blocked by A"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        rewire_unblock.ok,
        "rewire removing blocking dep failed: {}",
        rewire_unblock.output
    );
    let b_unblocked = rt.get_task(&q_b.task_id).unwrap().snapshot;
    assert!(b_unblocked.depends_on.is_empty());
    assert!(dag_summary(&rt).ready_ids.contains(&q_b.task_id));

    // Re-wire C -> B, then test swarm.stop guards & cascadeQueuedDependents.
    let self_stop = rt
        .handle_kernel_tool(
            &leader.task_id,
            &leader,
            &implicit_key,
            &ToolCall {
                call_id: "mf-stop-self".into(),
                name: "swarm.stop".into(),
                arguments: args(json!({
                    "taskId": leader.task_id.clone(),
                    "reason": "cannot stop self"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!self_stop.ok, "self-stop must be rejected");

    let cross_stop = rt
        .handle_kernel_tool(
            &root.task_id,
            &root,
            &explicit_key,
            &ToolCall {
                call_id: "mf-stop-cross".into(),
                name: "swarm.stop".into(),
                arguments: args(json!({
                    "taskId": other_root.task_id.clone(),
                    "reason": "cross project forbidden"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!cross_stop.ok, "cross-project stop must be rejected");

    let stop_b = rt
        .handle_kernel_tool(
            &leader.task_id,
            &leader,
            &implicit_key,
            &ToolCall {
                call_id: "mf-stop-b".into(),
                name: "swarm.stop".into(),
                arguments: args(json!({
                    "taskId": q_b.task_id.clone(),
                    "reason": "obsolete branch replaced by new design",
                    "cascadeQueuedDependents": true
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(stop_b.ok, "swarm.stop failed: {}", stop_b.output);
    let stop_json: Value = serde_json::from_str(&stop_b.output).unwrap();
    assert_eq!(stop_json["stopped"], json!(true));
    let cascaded = stop_json["cascadedTaskIds"].as_array().unwrap();
    assert!(
        cascaded.iter().any(|v| v.as_str() == Some(q_c.task_id.as_str())),
        "expected q_c to cascade stop: {stop_json}"
    );
    assert_eq!(rt.get_task(&q_b.task_id).unwrap().snapshot.status, TaskStatus::Stopped);
    assert_eq!(rt.get_task(&q_c.task_id).unwrap().snapshot.status, TaskStatus::Stopped);

    let _ = fs::remove_dir_all(&data_root);
}
