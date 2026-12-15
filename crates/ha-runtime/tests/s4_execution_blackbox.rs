//! End-to-end blackbox tests for S4 Execution (`subjects::s4_execution` & `task_lifecycle`).
//!
//! Verifies real runtime behavior across:
//! 1. `S4_TASK_CREATE_ADMISSION`: external trust boundaries, `:role` normalization, Reviewer
//!    delivery version capture, wait-graph cycle rejection, explicit session reuse, and
//!    `deliveryEventId` idempotent replay.
//! 2. `S4_TASK_WAKEUP`: duplicate `deliveryEventId` skipping, closed non-wakeup, terminal reopen
//!    + enqueue, and direct enqueue (`Waiting` -> `Queued`).
//! 3. `S4_TASK_MUTATION`: in-place patch, closed-task revival rejection, cross-task `queue`
//!    follow-up creation + deduplication, and `steer` preemption.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::subjects::s4_execution::{
    create_task_via_chip, mutate_task_via_chip, wake_task_via_chip,
};
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, KernelError,
    SubagentRole, TaskKind, TaskStatus, ToolCall,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn isolated_runtime(tag: &str) -> (Arc<KernelRuntime>, PathBuf, RemoveOnDrop) {
    let dir = std::env::temp_dir().join(format!("ha-s4-{tag}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, false), dir.clone(), RemoveOnDrop(dir))
}

#[tokio::test]
async fn s4_create_admission_enforces_trust_normalization_wait_graph_and_replay() {
    let (rt, dir, _cleanup) = isolated_runtime("create");
    let ws = rt.create_workspace("S4Create", dir.join("ws").to_str().unwrap());
    let proj_id = ws.projects[0].id.clone();
    rt.pause_project(&proj_id).await;
    let explicit = default_explicit_agent_for_project(&proj_id);
    let implicit = default_implicit_agent_for_project(&proj_id);

    // 1. External trust rejects internal role without writing any task.
    let err = rt
        .create_task(
            TaskCreateInput {
                title: "Illegal external implicit".into(),
                directive: "should fail".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::External,
        )
        .unwrap_err();
    assert!(matches!(err, KernelError::InboundRoleForbidden { .. }));
    assert!(rt.list_tasks(None).is_empty());

    // 2. External explicit main session creates cleanly and reuses on second auto_dispatch.
    let main_1 = create_task_via_chip(
        &rt,
        TaskCreateInput {
            title: "Explicit main".into(),
            directive: "first turn".into(),
            project_id: Some(proj_id.clone()),
            agent_key: Some(explicit.clone()),
            initial_owner: Some(explicit.clone()),
            creator_id: Some("user".into()),
            ..Default::default()
        },
        true,
        CreateTrustLevel::External,
        false,
    )
    .unwrap();
    let main_2 = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit followup".into(),
                directive: "second turn".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                creator_id: Some("user".into()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::External,
        )
        .unwrap();
    assert_eq!(main_1.snapshot.task_id, main_2.snapshot.task_id);

    // 3. Internal `:implicit` expansion + Reviewer delivery_version capture + replay.
    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Engineering parent".into(),
                directive: "implement".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(":implicit".into()),
                initial_owner: Some(":implicit".into()),
                creator_id: Some(explicit.clone()),
                task_kind: Some(TaskKind::Coding),
                delivery_event_id: Some("ev-parent-1".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    assert_eq!(parent.agent_key.as_deref(), Some(implicit.as_str()));

    let replay = rt
        .create_task(
            TaskCreateInput {
                title: "Engineering parent replay".into(),
                directive: "implement".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                creator_id: Some(explicit.clone()),
                task_kind: Some(TaskKind::Coding),
                delivery_event_id: Some("ev-parent-1".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    assert_eq!(replay.task_id, parent.task_id);

    let reviewer = rt
        .create_task(
            TaskCreateInput {
                title: "Reviewer child".into(),
                directive: "review".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(parent.task_id.clone()),
                agent_key: Some(":implicit".into()),
                initial_owner: Some(":implicit".into()),
                creator_id: Some(implicit.clone()),
                subagent_role: Some(SubagentRole::Reviewer),
                task_kind: Some(TaskKind::Search),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let reviewer_created = rt
        .read_task_journal_tail(&reviewer.task_id, 5)
        .into_iter()
        .find(|e| e.kind == "task.created")
        .expect("reviewer task.created event");
    assert_eq!(
        reviewer_created
            .data
            .get("reviewedDeliveryVersion")
            .and_then(Value::as_u64),
        Some(parent.delivery_version)
    );

    // 4. Wait-graph self-dependency cycle fails closed with zero side effects.
    let cycle_err = rt
        .create_task(
            TaskCreateInput {
                task_id: Some("task-self-cycle".into()),
                title: "Self cycle".into(),
                directive: "loop".into(),
                project_id: Some(proj_id),
                depends_on: vec!["task-self-cycle".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap_err();
    assert!(cycle_err.to_string().contains("等待图"), "{cycle_err}");
    assert!(rt.get_task("task-self-cycle").is_none());
}

#[tokio::test]
async fn s4_wakeup_routes_reopen_direct_and_skip_duplicate() {
    let (rt, dir, _cleanup) = isolated_runtime("wakeup");
    let ws = rt.create_workspace("S4Wakeup", dir.join("ws").to_str().unwrap());
    let proj_id = ws.projects[0].id.clone();
    let explicit = default_explicit_agent_for_project(&proj_id);

    // 1. IdleYielded (`Succeeded` + non-Closed stage) -> ReopenAndEnqueue
    let yielded = rt
        .create_task(
            TaskCreateInput {
                title: "Yielded session".into(),
                directive: "turn 1".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    ha_operators::task_ops::task_close_op(
        &rt.store,
        &yielded.task_id,
        &explicit,
        &[ha_types::TaskAuthorityRole::Admin],
        "succeeded",
        Some("yielded"),
    )
    .unwrap();
    let mut stage_upd = BTreeMap::new();
    stage_upd.insert("stage".into(), json!("executing"));
    rt.store
        .append(&rt.store.journal_path(&yielded.task_id), "task.updated", stage_upd)
        .unwrap();
    rt.commit_task_state_and_broadcast(&yielded.task_id, "task.updated", json!({}));

    let woke_reopen = wake_task_via_chip(
        &rt,
        &yielded.task_id,
        "new event",
        "callback",
        Some("resuming"),
        "comm_send",
        Some("ev-wake-1"),
    )
    .unwrap();
    assert!(woke_reopen);
    let after_reopen = rt.get_task(&yielded.task_id).unwrap().snapshot;
    assert_eq!(after_reopen.progress_note.as_deref(), Some("resuming"));
    let reopen_events = rt.read_task_journal_tail(&yielded.task_id, 50);
    assert!(
        reopen_events.iter().any(|e| e.kind == "task.reopened"),
        "S4_TASK_WAKEUP ReopenAndEnqueue must append task.reopened"
    );
    assert!(
        reopen_events.iter().any(|e| e.kind == "task.queued"),
        "S4_TASK_WAKEUP ReopenAndEnqueue must append task.queued"
    );

    // Duplicate deliveryEventId must skip without appending another task.input.
    let before_count = rt.read_task_journal_tail(&yielded.task_id, 50).len();
    let dup_wake = wake_task_via_chip(
        &rt,
        &yielded.task_id,
        "new event duplicate",
        "callback",
        None,
        "comm_send",
        Some("ev-wake-1"),
    )
    .unwrap();
    assert!(!dup_wake);
    assert_eq!(
        rt.read_task_journal_tail(&yielded.task_id, 50).len(),
        before_count
    );

    // 2. Live Waiting task -> EnqueueDirectly
    let waiting_task = rt
        .create_task(
            TaskCreateInput {
                title: "Waiting task".into(),
                directive: "wait for callback".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let mut wait_data = BTreeMap::new();
    wait_data.insert("question".into(), json!("waiting for callback"));
    wait_data.insert("askedBy".into(), json!(explicit));
    rt.store
        .append(&rt.store.journal_path(&waiting_task.task_id), "task.waiting", wait_data)
        .unwrap();
    rt.commit_task_state_and_broadcast(&waiting_task.task_id, "task.updated", json!({}));
    assert_eq!(
        rt.get_task(&waiting_task.task_id).unwrap().snapshot.status,
        TaskStatus::Waiting
    );

    let woke_direct = wake_task_via_chip(
        &rt,
        &waiting_task.task_id,
        "callback arrived",
        "callback",
        None,
        "comm_send",
        Some("ev-wake-direct"),
    )
    .unwrap();
    assert!(woke_direct);
    let direct_events = rt.read_task_journal_tail(&waiting_task.task_id, 50);
    assert!(
        direct_events.iter().any(|e| e.kind == "task.queued"),
        "S4_TASK_WAKEUP EnqueueDirectly must append task.queued"
    );

    // 3. Closed task -> SkipDuplicate (returns Ok(false), zero writes)
    let closed_task = rt
        .create_task(
            TaskCreateInput {
                title: "Closed task".into(),
                directive: "done".into(),
                project_id: Some(proj_id),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    ha_operators::task_ops::task_close_op(
        &rt.store,
        &closed_task.task_id,
        &explicit,
        &[ha_types::TaskAuthorityRole::Admin],
        "succeeded",
        Some("closed"),
    )
    .unwrap();
    rt.commit_task_state_and_broadcast(&closed_task.task_id, "task.updated", json!({}));
    let closed_before = rt.read_task_journal_tail(&closed_task.task_id, 50).len();
    let woke_closed = wake_task_via_chip(
        &rt,
        &closed_task.task_id,
        "late event",
        "late",
        None,
        "comm_send",
        None,
    )
    .unwrap();
    assert!(!woke_closed);
    assert_eq!(
        rt.read_task_journal_tail(&closed_task.task_id, 50).len(),
        closed_before
    );
}

#[tokio::test]
async fn s4_mutation_handles_patch_queue_followup_dedupe_and_steer() {
    let (rt, dir, _cleanup) = isolated_runtime("mutate");
    let ws = rt.create_workspace("S4Mutate", dir.join("ws").to_str().unwrap());
    let proj_id = ws.projects[0].id.clone();
    rt.pause_project(&proj_id).await;
    let explicit = default_explicit_agent_for_project(&proj_id);
    let implicit = default_implicit_agent_for_project(&proj_id);

    let caller = rt
        .create_task(
            TaskCreateInput {
                title: "Caller".into(),
                directive: "orchestrate".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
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
                title: "Running worker".into(),
                directive: "work".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(caller.task_id.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                creator_id: Some(explicit.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // 1. PatchInPlace on Created task via public `task.update` tool.
    let mut patch_args = BTreeMap::new();
    patch_args.insert("taskId".into(), json!(worker.task_id));
    patch_args.insert("title".into(), json!("Patched worker title"));
    patch_args.insert("progressNote".into(), json!("ready"));
    let patch_res = rt
        .handle_kernel_tool(
            &caller.task_id,
            &caller,
            &explicit,
            &ToolCall {
                call_id: "c-patch".into(),
                name: "task.update".into(),
                arguments: patch_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(patch_res.ok, "{}", patch_res.output);
    let patch_val: Value = serde_json::from_str(&patch_res.output).unwrap();
    assert_eq!(patch_val["editedInQueue"], true);
    assert_eq!(
        rt.get_task(&worker.task_id).unwrap().snapshot.title,
        "Patched worker title"
    );

    // 2. Transition worker to Waiting via journal; cross-task `deliveryMode="queue"` creates a
    // queued followup and dedupes a second `queue` update into it.
    let mut wait_data = BTreeMap::new();
    wait_data.insert("question".into(), json!("waiting for sub-work"));
    wait_data.insert("askedBy".into(), json!(explicit));
    rt.store
        .append(&rt.store.journal_path(&worker.task_id), "task.waiting", wait_data)
        .unwrap();
    rt.commit_task_state_and_broadcast(&worker.task_id, "task.updated", json!({}));
    assert_eq!(
        rt.get_task(&worker.task_id).unwrap().snapshot.status,
        TaskStatus::Waiting
    );

    let q1 = mutate_task_via_chip(
        &rt,
        &worker.task_id,
        &caller.task_id,
        &explicit,
        None,
        None,
        Some("follow-up step 1"),
        None,
        Some("queue"),
    )
    .await
    .unwrap();
    assert_eq!(q1["deliveryMode"], "queue");
    let followup_id = q1["taskId"].as_str().unwrap().to_string();
    assert_ne!(followup_id, worker.task_id);
    assert_eq!(
        rt.get_task(&followup_id).unwrap().snapshot.depends_on,
        vec![worker.task_id.clone()]
    );

    let q2 = mutate_task_via_chip(
        &rt,
        &worker.task_id,
        &caller.task_id,
        &explicit,
        None,
        None,
        Some("follow-up step 2"),
        None,
        Some("queue"),
    )
    .await
    .unwrap();
    assert_eq!(q2["deduped"], true);
    assert_eq!(q2["taskId"], followup_id);

    // 3. Unpause project so steer enqueue succeeds; cross-task default mode produces SteerActive.
    rt.resume_project(&proj_id);
    let steer_res = mutate_task_via_chip(
        &rt,
        &worker.task_id,
        &caller.task_id,
        &explicit,
        None,
        None,
        Some("pivot immediately"),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(steer_res["steered"], true);
    assert_eq!(steer_res["deliveryMode"], "steer");
}
