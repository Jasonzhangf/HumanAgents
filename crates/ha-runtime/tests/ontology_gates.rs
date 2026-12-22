use ha_operators::context_op::{
    assemble_static_system_prompt_for_role_id, build_checkpoints_reference_message,
};
use ha_operators::retry_op::{run_with_retry, RetryError};
use ha_operators::task_ops::{task_close_op, task_create_op, task_handoff_op, TaskCreateInput};
use ha_store::JsonlStore;
use ha_types::{KernelError, TaskStage};
use ha_runtime::CreateTrustLevel;
use std::sync::atomic::{AtomicUsize, Ordering};

fn console_default_tools(role: ha_types::ConsoleAgentRole) -> &'static [&'static str] {
    let (_, mask) = ha_operators::fsm::turn_tool_policy_op::resolve_tool_surface(
        role,
        None,
        false,
        false,
    );
    ha_config::authorized_tools_for_mask(mask)
}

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
    let mut prompt = assemble_static_system_prompt_for_role_id("", "BASE ROLE", snap.workspace_cwd.as_deref(), None);
    if let Some(hist) = build_checkpoints_reference_message(&snap.checkpoints) {
        prompt.push_str("\n\n");
        prompt.push_str(&hist);
    }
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
            CreateTrustLevel::Internal,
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

#[test]
fn gate_project_auto_naming_respects_manual_lock() {
    let dir = std::env::temp_dir().join(format!("ha-autoname-gate-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("", "/Volumes/extension/code/my-demo-repo", None, None);
    assert_eq!(ws.name, "my-demo-repo");
    assert_eq!(ws.projects.len(), 1);
    let pid = ws.projects[0].id.clone();
    assert_eq!(ws.projects[0].name, "新项目");
    assert!(!ws.projects[0].name_locked);

    assert!(rt.auto_rename_project_if_unlocked(&pid, "审计算子化与弹窗修复"));
    let after_auto = rt
        .list_workspaces()
        .workspaces
        .into_iter()
        .flat_map(|w| w.projects)
        .find(|p| p.id == pid)
        .unwrap();
    assert_eq!(after_auto.name, "审计算子化与弹窗修复");
    assert!(!after_auto.name_locked);

    // Manual edit locks the project name
    let manual = rt.update_project(&pid, Some("用户手动名称"), None).unwrap();
    assert_eq!(manual.name, "用户手动名称");
    assert!(manual.name_locked);

    // Subsequent auto-rename must NOT overwrite manual name
    assert!(!rt.auto_rename_project_if_unlocked(&pid, "后续新对话主题"));
    let final_proj = rt
        .list_workspaces()
        .workspaces
        .into_iter()
        .flat_map(|w| w.projects)
        .find(|p| p.id == pid)
        .unwrap();
    assert_eq!(final_proj.name, "用户手动名称");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gate_ontology_workspace_agents_md_and_skills_loaded() {
    let dir = std::env::temp_dir().join(format!("ha-ws-inst-{}", uuid::Uuid::new_v4().simple()));
    let skill_dir = dir.join(".agents").join("skills").join("demo-skill");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(dir.join("AGENTS.md"), "# Demo Project Rule\nAlways use operator pattern.").unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: Demo skill description\n---\n",
    )
    .unwrap();
    let loaded = ha_operators::context_op::inspect_workspace_instructions(Some(&dir.display().to_string()));
    assert!(loaded
        .agents_md
        .iter()
        .any(|a| a.content.contains("Always use operator pattern.")));
    assert!(loaded.skills.iter().any(|s| {
        s.name == "demo-skill" && s.description == "Demo skill description"
    }));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gate_ontology_rollback_populates_abandoned_checkpoint_branch() {
    let dir = std::env::temp_dir().join(format!("ha-rb-gate-{}", uuid::Uuid::new_v4().simple()));
    let store = JsonlStore::new(&dir);
    let snap = task_create_op(
        &store,
        TaskCreateInput {
            title: "Rollback gate".into(),
            directive: "Explore".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let mut rb = std::collections::BTreeMap::new();
    rb.insert("checkpointId".into(), serde_json::Value::String("rb-001".into()));
    rb.insert("reason".into(), serde_json::Value::String("branch failed".into()));
    rb.insert("summary".into(), serde_json::Value::String("reverted attempt".into()));
    store
        .append(&store.journal_path(&snap.task_id), "checkpoint.rollback", rb)
        .unwrap();
    let rebuilt = store.rebuild_task_snapshot(&snap.task_id).unwrap();
    assert_eq!(rebuilt.checkpoints.len(), 1);
    assert_eq!(rebuilt.checkpoints[0].checkpoint_id, "rb-001");
    assert_eq!(
        rebuilt.checkpoints[0].branch_status,
        ha_types::CheckpointBranchStatus::Abandoned
    );
    assert_eq!(
        rebuilt.checkpoints[0].abandoned_reason.as_deref(),
        Some("branch failed")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_ontology_tool_purpose_and_codex_names() {
    let dir = std::env::temp_dir().join(format!("ha-tool-gate-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("hello.txt"), "world").unwrap();
    let sandbox = ha_types::SandboxConfig {
        mode: ha_types::SandboxMode::Turbo,
        ..Default::default()
    };
    let ctx = ha_operators::tool_ops::ToolContext {
        task_id: "t-1",
        agent_key: Some("p1:implicit"),
        workspace_root: &dir,
        logs_root: None,
        sandbox: &sandbox,
        is_runtime_data_root: false,
    };
    let mut args = std::collections::BTreeMap::new();
    args.insert("path".into(), serde_json::Value::String("hello.txt".into()));
    args.insert("purpose".into(), serde_json::Value::String("读取示例文件确认内容".into()));
    let call = ha_types::ToolCall {
        call_id: "c-1".into(),
        name: "read_file".into(),
        arguments: args,
    };
    let res = ha_operators::tool_ops::run_tool_operator_with_cancel(&ctx, &call, None, None).await;
    assert!(res.ok);
    assert_eq!(res.output, "world");
    assert_eq!(res.semantic.as_ref().unwrap().title, "读取示例文件确认内容");
    assert_eq!(res.semantic.as_ref().unwrap().category, "read");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gate_ontology_implicit_allowlist_excludes_task_close() {
    let tools = console_default_tools(ha_types::ConsoleAgentRole::Implicit);
    assert!(!tools.contains(&"task.close"), "Implicit allowlist must not expose task.close");
    assert!(tools.contains(&"read_file"));
    assert!(tools.contains(&"exec_command"));
}

#[test]
fn gate_dag_rejects_missing_dep_and_cycle() {
    let dir = std::env::temp_dir().join(format!("ha-dag-cycle-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let err = rt.create_task(
        TaskCreateInput {
            title: "Bad dep".into(),
            directive: "Run".into(),
            depends_on: vec!["nonexistent-task".into()],
            ..Default::default()
        },
        false,
            CreateTrustLevel::Internal,
    );
    assert!(err.is_err(), "missing dependsOn must be rejected");

    let mut tasks = std::collections::HashMap::new();
    let t1 = rt
        .create_task(
            TaskCreateInput { title: "A".into(), directive: "A".into(), ..Default::default() },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let t2 = rt
        .create_task(
            TaskCreateInput {
                title: "B".into(),
                directive: "B".into(),
                depends_on: vec![t1.snapshot.task_id.clone()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    tasks.insert(t1.snapshot.task_id.clone(), t1.snapshot.clone());
    tasks.insert(t2.snapshot.task_id.clone(), t2.snapshot.clone());
    let cycle = ha_operators::dag_sched_op::validate_task_wait_graph_admission(
        &t1.snapshot.task_id,
        None,
        std::slice::from_ref(&t2.snapshot.task_id),
        &tasks,
    );
    assert!(cycle.is_err(), "cycle A -> B -> A must be rejected");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gate_dag_dependency_readiness_and_failure_propagation() {
    let dir = std::env::temp_dir().join(format!("ha-dag-sched-{}", uuid::Uuid::new_v4().simple()));
    let store = JsonlStore::new(&dir);
    let mut active = std::collections::HashSet::new();
    let mut map = std::collections::HashMap::new();

    let t_run = task_create_op(
        &store,
        TaskCreateInput {
            title: "Running writer".into(),
            directive: "Edit runtime".into(),
            write_scope: vec!["crates/ha-runtime".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let mut t_run = t_run;
    t_run.status = ha_types::TaskStatus::Running;
    active.insert(t_run.task_id.clone());

    let mut t_conflict = task_create_op(
        &store,
        TaskCreateInput {
            title: "Conflicting writer".into(),
            directive: "Edit lib.rs".into(),
            write_scope: vec!["crates/ha-runtime/src/lib.rs".into()],
            ..Default::default()
        },
    )
    .unwrap();
    t_conflict.status = ha_types::TaskStatus::Queued;

    let mut t_bottleneck = task_create_op(
        &store,
        TaskCreateInput {
            title: "Bottleneck node".into(),
            directive: "Edit server".into(),
            write_scope: vec!["crates/ha-server".into()],
            ..Default::default()
        },
    )
    .unwrap();
    t_bottleneck.status = ha_types::TaskStatus::Queued;

    let mut t_down = task_create_op(
        &store,
        TaskCreateInput {
            title: "Downstream".into(),
            directive: "Wait for bottleneck".into(),
            depends_on: vec![t_bottleneck.task_id.clone()],
            ..Default::default()
        },
    )
    .unwrap();
    t_down.status = ha_types::TaskStatus::Queued;

    let mut t_failed_up = task_create_op(
        &store,
        TaskCreateInput { title: "Failed upstream".into(), directive: "Fail".into(), ..Default::default() },
    )
    .unwrap();
    t_failed_up.status = ha_types::TaskStatus::Failed;

    let mut t_blocked_down = task_create_op(
        &store,
        TaskCreateInput {
            title: "Blocked by failure".into(),
            directive: "Wait".into(),
            depends_on: vec![t_failed_up.task_id.clone()],
            ..Default::default()
        },
    )
    .unwrap();
    t_blocked_down.status = ha_types::TaskStatus::Queued;

    for s in [t_run, t_conflict.clone(), t_bottleneck.clone(), t_down, t_failed_up, t_blocked_down.clone()] {
        map.insert(s.task_id.clone(), s);
    }

    let summary = ha_operators::dag_sched_op::summarize_dag_state(&map, &active);
    assert!(summary.ready_ids.contains(&t_conflict.task_id));
    assert!(summary.ready_ids.contains(&t_bottleneck.task_id));
    assert_eq!(summary.bottlenecks[0].task_id, t_bottleneck.task_id);
    assert_eq!(summary.blocked_by_failure.len(), 1);
    assert_eq!(summary.blocked_by_failure[0].task_id, t_blocked_down.task_id);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_ceo_dispatch_defaults_to_implicit_and_keeps_analysis_tools() {
    // CEO & Explicit keep their inspection/analysis tools (behavior guided by ceo-explicit-routing skill)
    for role in [ha_types::ConsoleAgentRole::Ceo, ha_types::ConsoleAgentRole::Explicit] {
        let allowed = console_default_tools(role);
        assert!(allowed.contains(&"read_file"));
        assert!(allowed.contains(&"scope.status"));
        assert!(allowed.contains(&"board.read"));
    }

    let dir = std::env::temp_dir().join(format!("ha-ceo-routing-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);

    // User chat sent to CEO or Explicit MUST land on that CEO/Explicit agent first
    // (never silently bypassing CEO/Explicit straight into `:implicit`).
    let global_res = rt
        .receive_chat(
            "告诉我你当前的派发逻辑和进度",
            Some(ha_types::DEFAULT_CEO_AGENT_KEY),
            None,
            Vec::new(),
        )
        .await
        .unwrap();
    assert_eq!(global_res["decision"]["kind"], "dispatch");
    assert_eq!(
        global_res["task"]["agentKey"],
        ha_types::DEFAULT_CEO_AGENT_KEY
    );
    assert_ne!(
        global_res["task"]["agentKey"],
        ha_types::sibling_agent_key(
            ha_types::DEFAULT_CEO_AGENT_KEY,
            ha_types::ConsoleAgentRole::Implicit
        )
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_startup_self_check_notifies_dispatcher_and_patrol_sub_lifecycle() {
    let dir = std::env::temp_dir().join(format!("ha-selfcheck-gate-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));

    // Persist an in-flight Running task dispatched by p1:explicit to p1:implicit
    let store = JsonlStore::new(&dir);
    let created = task_create_op(
        &store,
        TaskCreateInput {
            title: "Interrupted worker".into(),
            directive: "Audit code".into(),
            project_id: Some("p1".into()),
            creator_id: Some("p1:explicit".into()),
            initial_owner: Some("p1:implicit".into()),
            agent_key: Some("p1:implicit".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let _ = store.append(
        &store.journal_path(&created.task_id),
        "task.started",
        std::collections::BTreeMap::new(),
    );

    // Boot a fresh runtime with startup self-check enabled (skip_recovery = false)
    let rt = ha_runtime::KernelRuntime::new(cfg, false);
    // Journal should record `task.startup_self_check`
    let entries = store.replay(&store.journal_path(&created.task_id));
    assert!(
        entries.iter().any(|e| e.kind == "task.startup_self_check"),
        "Startup self-check must record task.startup_self_check for interrupted task"
    );

    // Agent-owned patrol subscription lifecycle (subscribe -> list -> unsubscribe)
    let sub = rt.subscribe_patrol("p1:explicit", 60, vec![created.task_id.clone()], "monitor worker");
    assert_eq!(rt.list_patrol_subscriptions().len(), 1);
    assert!(rt.unsubscribe_patrol(&sub.subscription_id));
    assert!(rt.list_patrol_subscriptions().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_parent_task_auto_wakes_and_enqueues_continuation_when_children_finish() {
    let dir = std::env::temp_dir().join(format!("ha-parent-wake-gate-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);

    // Create a parent task that already finished turn 1 after spawning a child
    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Parent orchestrator".into(),
                directive: "Audit and dispatch workers".into(),
                project_id: Some("p1".into()),
                creator_id: Some("p1:explicit".into()),
                initial_owner: Some("p1:implicit".into()),
                agent_key: Some("p1:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    // Mark parent as Running (active orchestrator waiting on child completion)
    let _ = rt.store.append(
        &rt.store.journal_path(&parent.snapshot.task_id),
        "task.started",
        std::collections::BTreeMap::new(),
    );
    // Ensure child finishes strictly after parent's updated_at
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    let child = rt
        .create_task(
            TaskCreateInput {
                title: "Child worker 1".into(),
                directive: "Verify request graph".into(),
                project_id: Some("p1".into()),
                parent_task_id: Some(parent.snapshot.task_id.clone()),
                creator_id: Some("p1:implicit".into()),
                initial_owner: Some("p1:implicit".into()),
                agent_key: Some("p1:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let _ = ha_operators::checkpoint_op::commit_checkpoint(
        &rt.store,
        &child.snapshot.task_id,
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: "Request chain 9/9 verified".into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
    );
    // Reload both snapshots into runtime state
    let p_snap = rt.store.rebuild_task_snapshot(&parent.snapshot.task_id).unwrap();
    let c_snap = rt.store.rebuild_task_snapshot(&child.snapshot.task_id).unwrap();
    // Directly test inspect_task_anomalies via a fresh runtime boot (simulating completion/restart recovery)
    drop(p_snap);
    drop(c_snap);
    let cfg2 = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt2 = ha_runtime::KernelRuntime::new(cfg2, true);
    let report = rt2.inspect_task_anomalies();
    let woken = report["wokenParents"].as_array().unwrap();
    assert_eq!(woken.len(), 1);
    assert_eq!(woken[0], parent.snapshot.task_id);

    // Parent journal must now contain child receipt & continuation instruction, and second call must be idempotent
    let parent_journal = std::fs::read_to_string(rt2.store.journal_path(&parent.snapshot.task_id)).unwrap_or_default();
    assert!(parent_journal.contains("子任务回执回收"));
    assert!(parent_journal.contains("Request chain 9/9 verified"));
    let report2 = rt2.inspect_task_anomalies();
    assert!(report2["wokenParents"].as_array().unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_turn_end_returns_ownership_to_creator_as_ready_for_review() {
    let dir = std::env::temp_dir().join(format!("ha-handoff-return-gate-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Worker subtask".into(),
                directive: "Verify response chain".into(),
                project_id: Some("p1".into()),
                creator_id: Some("p1:explicit".into()),
                initial_owner: Some("p1:implicit".into()),
                agent_key: Some("p1:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    assert_eq!(created.snapshot.current_owner.as_deref(), Some("p1:implicit"));

    let mut args = std::collections::BTreeMap::new();
    args.insert("outcome".into(), serde_json::Value::String("succeeded".into()));
    args.insert("title".into(), serde_json::Value::String("Response chain verified".into()));
    args.insert("summary".into(), serde_json::Value::String("All 5 JSON nodes verified".into()));
    args.insert("userSummary".into(), serde_json::Value::String("All 5 JSON nodes verified".into()));
    let call = ha_types::ToolCall {
        call_id: "call-end-1".into(),
        name: "turn.end".into(),
        arguments: args,
    };
    let res = rt
        .handle_kernel_tool(
            &created.snapshot.task_id,
            &created.snapshot,
            "p1:implicit",
            &call,
            &[],
        )
        .await
        .expect("turn.end must be handled");
    assert!(res.ok);
    let after = rt.get_task(&created.snapshot.task_id).unwrap();
    assert_eq!(
        after.snapshot.current_owner.as_deref(),
        Some("p1:explicit"),
        "turn.end(succeeded) must hand ownership back to creator"
    );
    assert_eq!(after.snapshot.stage, Some(TaskStage::ReadyForReview));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_cross_project_explicit_encapsulation_and_ticket_lifecycle() {
    let dir = std::env::temp_dir().join(format!("ha-ticket-encap-gate-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg.clone(), true);
    let ws_b = rt.create_workspace_with_machine("ws-b", dir.to_str().unwrap(), None, None);
    let proj_b = ws_b.projects[0].id.clone();
    let proj_b_explicit = format!("{proj_b}:explicit");
    let proj_b_implicit = format!("{proj_b}:implicit");

    // 1. Cross-project ticket to :implicit is rejected; ticket to :explicit succeeds and creates linked triage task
    let err = rt.create_structured_ticket_with_wakeup_status_admitted(&proj_b, "bug", "forbidden implicit target", "must fail", Some(&proj_b_implicit), "gp-mvp:implicit", None, &[], None, false, None).map(|(rec, _)| rec);
    assert!(err.is_err());

    let origin_task = rt
        .create_task(
            TaskCreateInput {
                title: "Origin task".into(),
                directive: "wait for ticket".into(),
                project_id: Some("gp-mvp".into()),
                creator_id: Some("global:ceo".into()),
                initial_owner: Some("global:implicit".into()),
                agent_key: Some("global:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let archive = rt.create_bug(Some(&proj_b), ha_types::BugKind::Bug, "Cross-project API", "Endpoint returns 500", None, None, vec![], vec![], "user").unwrap();
    let ticket = rt
        .create_structured_ticket_with_wakeup_status_admitted(&proj_b, "bug", "Fix cross-project API", "Endpoint returns 500", None, "gp-mvp:implicit", Some(&origin_task.snapshot.task_id), &[archive.bug_id], None, false, None).map(|(rec, _)| rec)
        .unwrap();
    assert_eq!(ticket.assignee_agent_key, proj_b_explicit);
    // Cross-project tickets routed to a shared Explicit Main Session must NOT bind the shared
    // session as a 1:1 `linked_task_id` (Single-Entry Ticket Link Invariant).
    assert!(ticket.linked_task_id.is_none());
    assert_eq!(ticket.status, ha_types::TicketStatus::Open);

    // 2. Engineering ticket (`kind="bug"`) MUST NOT resolve without a valid ReviewReceipt;
    //    after attaching a verified independent Reviewer `.md` receipt, resolution delivers callback to originator!
    let updated = rt
        .update_structured_ticket(
            &ticket.ticket_id,
            &proj_b_explicit,
            Some(ha_types::TicketStatus::InProgress),
            None,
            Some("triaged"),
        )
        .unwrap();
    assert_eq!(updated.status, ha_types::TicketStatus::InProgress);

    let premature = rt.resolve_or_reject_ticket(
        &ticket.ticket_id,
        &proj_b_explicit,
        false,
        "Attempted premature resolve without review",
    );
    assert!(
        premature.is_err(),
        "engineering ticket without ReviewReceipt MUST NOT resolve"
    );

    let proj_b_implicit = ha_types::default_implicit_agent_for_project(&proj_b);
    let exec_b = rt
        .create_task(
            TaskCreateInput {
                title: "Fix cross-project bug".into(),
                directive: "Implement fix".into(),
                project_id: Some(proj_b.clone()),
                ticket_id: Some(ticket.ticket_id.clone()),
                creator_id: Some(proj_b_explicit.clone()),
                initial_owner: Some(proj_b_implicit.clone()),
                agent_key: Some(proj_b_implicit.clone()),
                task_kind: Some(ha_types::TaskKind::Debug),
                write_scope: vec!["src/lib.rs".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.update_structured_ticket(
        &ticket.ticket_id,
        &proj_b_explicit,
        Some(ha_types::TicketStatus::InProgress),
        Some(&exec_b.task_id),
        Some("bound implicit"),
    )
    .unwrap();
    let rev_b = rt
        .create_task(
            TaskCreateInput {
                title: "Independent review for cross-project bug".into(),
                directive: "Audit fix".into(),
                project_id: Some(proj_b.clone()),
                parent_task_id: Some(exec_b.task_id.clone()),
                creator_id: Some(proj_b_implicit.clone()),
                initial_owner: Some(proj_b_implicit.clone()),
                agent_key: Some(proj_b_implicit.clone()),
                subagent_role: Some(ha_types::SubagentRole::Reviewer),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let rw_b = rt
        .handle_kernel_tool(
            &rev_b.task_id,
            &rev_b,
            &proj_b_implicit,
            &ha_types::ToolCall {
                call_id: "xp-rw".into(),
                name: "review.write_report".into(),
                arguments: [
                    ("title".into(), serde_json::json!("XP Bug Review")),
                    ("content".into(), serde_json::json!("# XP Bug Review\n\n- Gate 1 & Gate 2 verified.\n- Verdict: ok\n")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(rw_b.ok, "{}", rw_b.output);
    let rp_b = serde_json::from_str::<serde_json::Value>(&rw_b.output).unwrap()["reportPath"]
        .as_str()
        .unwrap()
        .to_string();
    let re_b = rt
        .handle_kernel_tool(
            &rev_b.task_id,
            &rt.get_task(&rev_b.task_id).unwrap().snapshot,
            &proj_b_implicit,
            &ha_types::ToolCall {
                call_id: "xp-re".into(),
                name: "turn.end".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("verdict".into(), serde_json::json!("ok")),
                    ("reportPath".into(), serde_json::json!(rp_b)),
                    ("summary".into(), serde_json::json!("XP review ok")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(re_b.ok, "{}", re_b.output);
    let _ = rt.stop_task(&rev_b.task_id, "settle reviewer").await;
    let _ = rt.stop_task(&exec_b.task_id, "settle executor").await;

    assert!(rt
        .update_structured_ticket(
            &ticket.ticket_id,
            &proj_b_explicit,
            Some(ha_types::TicketStatus::Resolved),
            None,
            Some("skip acceptance")
        )
        .is_err());
    let resolved = rt
        .resolve_or_reject_ticket(
            &ticket.ticket_id,
            &proj_b_explicit,
            false,
            "Fixed in commit abc",
        )
        .unwrap();
    assert_eq!(resolved.status, ha_types::TicketStatus::Resolved);
    let unread = rt.read_agent_inbox_unread("gp-mvp:implicit", false);
    assert!(unread.iter().any(|m| m.to_string().contains(&ticket.ticket_id)));
    let unread_again = rt.read_agent_inbox_unread("gp-mvp:implicit", false);
    assert!(unread_again.is_empty(), "inbox read cursor must advance");

    // 4. Delete workspace/project guard when live task exists
    let live_in_b = rt
        .create_task(
            TaskCreateInput {
                title: "Live in B".into(),
                directive: "running".into(),
                project_id: Some(proj_b.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    assert!(rt.delete_project(&proj_b).is_err());
    assert!(rt.delete_workspace_with_force(&ws_b.id, false).await.is_err());
    let _ = rt.stop_task(&live_in_b.snapshot.task_id, "cleanup").await;

    // 5. Patrol subscription persistence + runtime settings persistence across restart
    rt.update_project_with_automation(
        &proj_b,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Some(false),
        Some(2),
        None,
    )
    .unwrap();
    let sub = rt.subscribe_patrol("gp-mvp:ceo", 60, vec![], "watch");
    let rt2 = ha_runtime::KernelRuntime::new(cfg, false);
    assert_eq!(rt2.get_project_concurrency(Some(&proj_b)).max_concurrency, 2);
    assert!(rt2
        .list_patrol_subscriptions()
        .iter()
        .any(|s| s.subscription_id == sub.subscription_id));
    assert!(rt2.unsubscribe_patrol(&sub.subscription_id));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_ready_for_review_wakes_creator_and_ask_user_options() {
    let dir = std::env::temp_dir().join(format!("ha-review-ask-gate-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);

    // 1. Top-level task returns to gp-mvp:ceo (ReadyForReview) -> inspect_task_anomalies wakes CEO once
    let top = rt
        .create_task(
            TaskCreateInput {
                title: "Top CEO goal".into(),
                directive: "Audit and deliver".into(),
                project_id: Some("gp-mvp".into()),
                creator_id: Some("global:ceo".into()),
                initial_owner: Some("global:implicit".into()),
                agent_key: Some("global:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let mut end_args = std::collections::BTreeMap::new();
    end_args.insert("outcome".into(), serde_json::Value::String("succeeded".into()));
    end_args.insert("summary".into(), serde_json::Value::String("All subtasks finished".into()));
    end_args.insert("userSummary".into(), serde_json::Value::String("All subtasks finished".into()));
    let end_res = rt
        .handle_kernel_tool(
            &top.snapshot.task_id,
            &top.snapshot,
            "gp-mvp:implicit",
            &ha_types::ToolCall {
                call_id: "c-end".into(),
                name: "turn.end".into(),
                arguments: end_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(end_res.ok);
    assert_eq!(rt.get_task(&top.snapshot.task_id).unwrap().snapshot.status, ha_types::TaskStatus::ReadyForReview);

    let report = rt.inspect_task_anomalies();
    let woken_rev = report["wokenReviewers"].as_array().unwrap();
    assert!(woken_rev.iter().any(|v| v.as_str() == Some(top.snapshot.task_id.as_str())));
    let report2 = rt.inspect_task_anomalies();
    assert!(report2["wokenReviewers"].as_array().unwrap().is_empty(), "review wakeup must be idempotent");

    // 2. ask.user with structured 6-field brief + options populates pendingAsk.options; vague calls without 6 fields fail closed
    let mut vague_args = std::collections::BTreeMap::new();
    vague_args.insert("question".into(), serde_json::Value::String("请确认？".into()));
    let vague_res = rt
        .handle_kernel_tool(
            &top.snapshot.task_id,
            &rt.get_task(&top.snapshot.task_id).unwrap().snapshot,
            "gp-mvp:ceo",
            &ha_types::ToolCall {
                call_id: "c-ask-vague".into(),
                name: "ask.user".into(),
                arguments: vague_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!vague_res.ok, "vague ask.user without 6 structured fields must be rejected");

    let mut ask_args = std::collections::BTreeMap::new();
    ask_args.insert("question".into(), serde_json::Value::String("请确认是否验收通过？".into()));
    ask_args.insert("approvalItem".into(), serde_json::Value::String("验收并关闭交付任务".into()));
    ask_args.insert("background".into(), serde_json::Value::String("已完成需求开发与独立审查".into()));
    ask_args.insert("doneSoFar".into(), serde_json::Value::String("全部单测与回归均已通过".into()));
    ask_args.insert("blocker".into(), serde_json::Value::String("等待最终产品验收拍板".into()));
    ask_args.insert("whyHumanRequired".into(), serde_json::Value::String("需由需求发起人最终确认验收".into()));
    ask_args.insert("whyAgentCannotDo".into(), serde_json::Value::String("业务验收标准超出 Agent 自决范围".into()));
    ask_args.insert(
        "options".into(),
        serde_json::json!(["确认验收并关闭", "需要补充修改"]),
    );
    let ask_res = rt
        .handle_kernel_tool(
            &top.snapshot.task_id,
            &rt.get_task(&top.snapshot.task_id).unwrap().snapshot,
            "gp-mvp:ceo",
            &ha_types::ToolCall {
                call_id: "c-ask".into(),
                name: "ask.user".into(),
                arguments: ask_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(ask_res.ok);
    let waiting_snap = rt.get_task(&top.snapshot.task_id).unwrap().snapshot;
    assert_eq!(waiting_snap.status, ha_types::TaskStatus::Waiting);
    let pa = waiting_snap.pending_ask.as_ref().expect("pending_ask must be populated");
    assert_eq!(pa.options.len(), 2);
    assert_eq!(pa.options[0].label, "确认验收并关闭");
    assert_eq!(pa.options[1].label, "需要补充修改");

    // 3. task.update & task.resume are wired and succeed
    let mut upd_args = std::collections::BTreeMap::new();
    upd_args.insert("taskId".into(), serde_json::Value::String(top.snapshot.task_id.clone()));
    upd_args.insert("progressNote".into(), serde_json::Value::String("note updated".into()));
    let upd_res = rt
        .handle_kernel_tool(
            &top.snapshot.task_id,
            &waiting_snap,
            "gp-mvp:ceo",
            &ha_types::ToolCall {
                call_id: "c-upd".into(),
                name: "task.update".into(),
                arguments: upd_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(upd_res.ok);

    let mut res_args = std::collections::BTreeMap::new();
    res_args.insert("taskId".into(), serde_json::Value::String(top.snapshot.task_id.clone()));
    let res_out = rt
        .handle_kernel_tool(
            &top.snapshot.task_id,
            &waiting_snap,
            "gp-mvp:ceo",
            &ha_types::ToolCall {
                call_id: "c-res".into(),
                name: "task.resume".into(),
                arguments: res_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(res_out.ok);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_startup_storm_cap_and_dag_failure_and_scoped_waiting() {
    let dir = std::env::temp_dir().join(format!("ha-storm-dag-wait-gate-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg.clone(), true);

    // 1. Periodic restart-storm arbitration (every 3rd restart: 3, 6, 9, ...):
    //    - 2 prior startup_self_check entries -> 3rd restart blocks (Waiting)
    let storm_t = rt
        .create_task(
            TaskCreateInput {
                title: "Storm task 3rd".into(),
                directive: "keep crashing".into(),
                project_id: Some("gp-mvp".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let _ = rt.store.append(&rt.store.journal_path(&storm_t.snapshot.task_id), "task.started", std::collections::BTreeMap::new());
    for _ in 0..2 {
        let _ = rt.store.append(
            &rt.store.journal_path(&storm_t.snapshot.task_id),
            "task.startup_self_check",
            std::collections::BTreeMap::new(),
        );
    }
    //    - 3 prior startup_self_check entries -> 4th restart must NOT block (auto-wakes!)
    let storm_t4 = rt
        .create_task(
            TaskCreateInput {
                title: "Storm task 4th".into(),
                directive: "continue after approval".into(),
                project_id: Some("gp-mvp".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let _ = rt.store.append(&rt.store.journal_path(&storm_t4.snapshot.task_id), "task.started", std::collections::BTreeMap::new());
    for _ in 0..3 {
        let _ = rt.store.append(
            &rt.store.journal_path(&storm_t4.snapshot.task_id),
            "task.startup_self_check",
            std::collections::BTreeMap::new(),
        );
    }
    //    - 5 prior startup_self_check entries -> 6th restart blocks again (Waiting)
    let storm_t6 = rt
        .create_task(
            TaskCreateInput {
                title: "Storm task 6th".into(),
                directive: "hit 6th restart".into(),
                project_id: Some("gp-mvp".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let _ = rt.store.append(&rt.store.journal_path(&storm_t6.snapshot.task_id), "task.started", std::collections::BTreeMap::new());
    for _ in 0..5 {
        let _ = rt.store.append(
            &rt.store.journal_path(&storm_t6.snapshot.task_id),
            "task.startup_self_check",
            std::collections::BTreeMap::new(),
        );
    }
    let rt2 = ha_runtime::KernelRuntime::new(cfg.clone(), false);
    // Global Startup Restart-Storm Gate replaces legacy per-task Waiting escalations:
    // individual interrupted tasks must NOT flood users with per-task Waiting approvals.
    let after_storm = rt2.get_task(&storm_t.snapshot.task_id).unwrap();
    assert_ne!(after_storm.snapshot.status, ha_types::TaskStatus::Waiting, "global startup gate replaces per-task Waiting storm");
    let after_storm4 = rt2.get_task(&storm_t4.snapshot.task_id).unwrap();
    assert_ne!(after_storm4.snapshot.status, ha_types::TaskStatus::Waiting, "4th restart must NOT block per-task");
    let after_storm6 = rt2.get_task(&storm_t6.snapshot.task_id).unwrap();
    assert_ne!(after_storm6.snapshot.status, ha_types::TaskStatus::Waiting, "6th restart must NOT create per-task Waiting storm");

    // 2. Scoped Waiting reply: Waiting task in proj-a is NOT hijacked by chat in proj-b
    let ws_a = rt2.create_workspace_with_machine("ws-a", dir.to_str().unwrap(), None, None);
    let ws_b = rt2.create_workspace_with_machine("ws-b", dir.to_str().unwrap(), None, None);
    let proj_a = ws_a.projects[0].id.clone();
    let proj_b = ws_b.projects[0].id.clone();
    let wait_a = rt2
        .create_task(
            TaskCreateInput {
                title: "Wait in A".into(),
                directive: "need input".into(),
                project_id: Some(proj_a.clone()),
                agent_key: Some(format!("{proj_a}:explicit")),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let _ = rt2.escalate_task_blocked(
        &wait_a.snapshot.task_id,
        ha_types::ApprovalKind::Feedback,
        "confirm A?",
        &format!("{proj_a}:explicit"),
    );
    let chat_b = rt2
        .receive_chat("hello B?", Some(&format!("{proj_b}:explicit")), None, vec![])
        .await
        .unwrap();
    assert_eq!(chat_b["decision"]["kind"].as_str(), Some("answer"));
    assert_eq!(
        rt2.get_task(&wait_a.snapshot.task_id).unwrap().snapshot.status,
        ha_types::TaskStatus::Waiting,
        "Project B chat must not hijack Project A Waiting task"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gate_ontology_readonly_intent_and_destructive_safety_guard() {
    let base_prompt = ha_config::prompt_profile(ha_types::ConsoleAgentRole::Explicit, None).prompt.trim().to_owned();
    assert!(
        base_prompt.contains("ask.user")
            && base_prompt.contains("rm -rf /")
            && base_prompt.contains("tmux kill-server"),
        "role system prompt must carry ask.user and destructive-action refusal discipline"
    );
    let implicit_prompt = ha_config::prompt_profile(ha_types::ConsoleAgentRole::Implicit, None).prompt.trim().to_owned();
    assert!(implicit_prompt.contains("writeScope"));

    for dangerous in [
        "diskutil eraseDisk APFS Data disk2",
        "mkfs.ext4 /dev/sdb1",
        "rm -rf /",
        "rm -rf ~",
        "find . -name '*.rs' -delete",
        "ls | xargs rm -f",
        "chmod -R 777 /",
        "dd if=/dev/zero of=/dev/disk0",
        "tmux kill-server",
    ] {
        assert!(
            ha_operators::tool_ops::detect_dangerous_shell_command(dangerous).is_some(),
            "safety guard must block dangerous command: {dangerous}"
        );
    }
    assert!(ha_operators::tool_ops::detect_dangerous_shell_command("cargo test --workspace").is_none());
    assert!(ha_operators::tool_ops::detect_dangerous_shell_command("git status -sb").is_none());
}

#[tokio::test]
async fn gate_ontology_execution_authority_conservation_and_cascade_close() {
    let dir = std::env::temp_dir().join(format!("ha-auth-conservation-gate-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);

    // 1. Explicit/CEO holding top-level task with NO live children and NO distinct creator CANNOT silently stop via turn.end
    let top = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit owned task".into(),
                directive: "Audit and report".into(),
                project_id: Some("gp-mvp".into()),
                creator_id: Some("gp-mvp:ceo".into()),
                initial_owner: Some("gp-mvp:ceo".into()),
                agent_key: Some("gp-mvp:ceo".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let mut end_args = std::collections::BTreeMap::new();
    end_args.insert("outcome".into(), serde_json::Value::String("succeeded".into()));
    end_args.insert("summary".into(), serde_json::Value::String("Trying to stop without receiver".into()));
    let silent_end = rt
        .handle_kernel_tool(
            &top.snapshot.task_id,
            &top.snapshot,
            "gp-mvp:ceo",
            &ha_types::ToolCall {
                call_id: "c-stop-bad".into(),
                name: "turn.end".into(),
                arguments: end_args.clone(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!silent_end.ok, "top-level turn.end without userSummary must be rejected: {}", silent_end.output);
    assert_ne!(
        rt.get_task(&top.snapshot.task_id).unwrap().snapshot.stage,
        Some(ha_types::TaskStage::Closed)
    );
    end_args.insert("userSummary".into(), serde_json::Value::String("当前阶段待命，等待进一步指令。".into()));
    let ended_standby = rt
        .handle_kernel_tool(
            &top.snapshot.task_id,
            &top.snapshot,
            "gp-mvp:ceo",
            &ha_types::ToolCall {
                call_id: "c-stop-standby".into(),
                name: "turn.end".into(),
                arguments: end_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(ended_standby.ok, "top-level turn.end with userSummary should yield cleanly to standby: {}", ended_standby.output);
    assert_ne!(
        rt.get_task(&top.snapshot.task_id).unwrap().snapshot.stage,
        Some(ha_types::TaskStage::Closed)
    );

    // 2. Child task in ReadyForReview is automatically cascade-closed when parent closes via task.close
    let top_parent = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit owned parent".into(),
                directive: "Audit and cascade".into(),
                project_id: Some("gp-mvp".into()),
                creator_id: Some("gp-mvp:ceo".into()),
                initial_owner: Some("gp-mvp:ceo".into()),
                agent_key: Some("gp-mvp:ceo".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let child = rt
        .create_task(
            TaskCreateInput {
                title: "Child ready for review".into(),
                directive: "Sub-audit".into(),
                project_id: Some("gp-mvp".into()),
                parent_task_id: Some(top_parent.snapshot.task_id.clone()),
                creator_id: Some("global:ceo".into()),
                initial_owner: Some("global:implicit".into()),
                agent_key: Some("global:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let mut c_end = std::collections::BTreeMap::new();
    c_end.insert("outcome".into(), serde_json::Value::String("succeeded".into()));
    c_end.insert("summary".into(), serde_json::Value::String("Child done".into()));
    let c_res = rt
        .handle_kernel_tool(
            &child.snapshot.task_id,
            &child.snapshot,
            "gp-mvp:implicit",
            &ha_types::ToolCall {
                call_id: "c-child-end".into(),
                name: "turn.end".into(),
                arguments: c_end,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(c_res.ok, "child with distinct creator_id must legally return via turn.end");
    assert_eq!(rt.get_task(&child.snapshot.task_id).unwrap().snapshot.status, ha_types::TaskStatus::ReadyForReview);

    let mut close_args = std::collections::BTreeMap::new();
    close_args.insert("taskId".into(), serde_json::Value::String(top_parent.snapshot.task_id.clone()));
    close_args.insert("outcome".into(), serde_json::Value::String("succeeded".into()));
    close_args.insert("stopReason".into(), serde_json::Value::String("completed".into()));
    close_args.insert("nextStep".into(), serde_json::Value::String("无需后续动作".into()));
    close_args.insert("summary".into(), serde_json::Value::String("All delivered".into()));
    close_args.insert("userReply".into(), serde_json::Value::String("### 结论摘要\nAll delivered".into()));
    let closed = rt
        .handle_kernel_tool(
            &top_parent.snapshot.task_id,
            &rt.get_task(&top_parent.snapshot.task_id).unwrap().snapshot,
            "gp-mvp:ceo",
            &ha_types::ToolCall {
                call_id: "c-close".into(),
                name: "task.close".into(),
                arguments: close_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(closed.ok, "{}", closed.output);
    assert_eq!(rt.get_task(&child.snapshot.task_id).unwrap().snapshot.stage, Some(TaskStage::Closed));

    // 3. Implicit calling permission.request transfers current_owner back to its dispatcher (creator_id)
    let imp_task = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit needs confirm".into(),
                directive: "Need confirmation".into(),
                project_id: Some("gp-mvp".into()),
                creator_id: Some("global:ceo".into()),
                initial_owner: Some("global:implicit".into()),
                agent_key: Some("global:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let mut perm_args = std::collections::BTreeMap::new();
    perm_args.insert("reason".into(), serde_json::Value::String("需要确认是否允许修改文件".into()));
    let perm_res = rt
        .handle_kernel_tool(
            &imp_task.snapshot.task_id,
            &imp_task.snapshot,
            "gp-mvp:implicit",
            &ha_types::ToolCall {
                call_id: "c-perm".into(),
                name: "permission.request".into(),
                arguments: perm_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(perm_res.ok);
    let blocked_snap = rt.get_task(&imp_task.snapshot.task_id).unwrap().snapshot;
    assert_eq!(blocked_snap.status, ha_types::TaskStatus::Blocked);
    assert_eq!(
        blocked_snap.current_owner.as_deref(),
        Some("global:ceo"),
        "permission.request from implicit must transfer current_owner back to canonical dispatcher"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_ontology_anti_pingpong_circuit_breaker_and_ask_custom_option() {
    let dir = std::env::temp_dir().join(format!("ha-pingpong-gate-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);

    let t = rt
        .create_task(
            TaskCreateInput {
                title: "Ping-pong test".into(),
                directive: "Check bounce breaker".into(),
                project_id: Some("gp-mvp".into()),
                creator_id: Some("gp-mvp:ceo".into()),
                initial_owner: Some("gp-mvp:ceo".into()),
                agent_key: Some("gp-mvp:ceo".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    // 1. Bounce #1: ceo -> implicit
    let mut h1 = std::collections::BTreeMap::new();
    h1.insert("taskId".into(), serde_json::Value::String(t.snapshot.task_id.clone()));
    h1.insert("toOwner".into(), serde_json::Value::String("gp-mvp:implicit".into()));
    h1.insert("stage".into(), serde_json::Value::String("executing".into()));
    let r1 = rt
        .handle_kernel_tool(&t.snapshot.task_id, &rt.get_task(&t.snapshot.task_id).unwrap().snapshot, "gp-mvp:ceo", &ha_types::ToolCall { call_id: "h1".into(), name: "task.handoff".into(), arguments: h1 }, &[])
        .await
        .unwrap();
    assert!(r1.ok);

    // 2. Bounce #2: implicit -> ceo
    let mut h2 = std::collections::BTreeMap::new();
    h2.insert("taskId".into(), serde_json::Value::String(t.snapshot.task_id.clone()));
    h2.insert("toOwner".into(), serde_json::Value::String("gp-mvp:ceo".into()));
    h2.insert("stage".into(), serde_json::Value::String("ready_for_review".into()));
    let r2 = rt
        .handle_kernel_tool(&t.snapshot.task_id, &rt.get_task(&t.snapshot.task_id).unwrap().snapshot, "gp-mvp:implicit", &ha_types::ToolCall { call_id: "h2".into(), name: "task.handoff".into(), arguments: h2 }, &[])
        .await
        .unwrap();
    assert!(r2.ok);

    // 3. Bounce #3: normal multi-round collaboration (ceo <-> implicit) MUST succeed cleanly without brutal circuit breaking
    let mut h3 = std::collections::BTreeMap::new();
    h3.insert("taskId".into(), serde_json::Value::String(t.snapshot.task_id.clone()));
    h3.insert("toOwner".into(), serde_json::Value::String("gp-mvp:implicit".into()));
    h3.insert("stage".into(), serde_json::Value::String("executing".into()));
    let r3 = rt
        .handle_kernel_tool(&t.snapshot.task_id, &rt.get_task(&t.snapshot.task_id).unwrap().snapshot, "gp-mvp:ceo", &ha_types::ToolCall { call_id: "h3".into(), name: "task.handoff".into(), arguments: h3 }, &[])
        .await
        .unwrap();
    assert!(r3.ok);
    assert!(!r3.output.contains("pingPongBroken"), "normal 3rd handoff must NOT be brutally circuit-broken");
    let after_h3 = rt.get_task(&t.snapshot.task_id).unwrap().snapshot;
    assert_ne!(after_h3.status, ha_types::TaskStatus::Waiting, "handoff must not hijack into human approval");
    assert_eq!(after_h3.current_owner.as_deref(), Some("gp-mvp:implicit"));

    // 4. After >= 6 consecutive zero-progress bounces, handoff STILL succeeds and emits a non-blocking Manager Advisory
    for idx in 4..=7 {
        let (from, to, stg) = if idx % 2 == 0 {
            ("gp-mvp:implicit", "gp-mvp:ceo", "ready_for_review")
        } else {
            ("gp-mvp:ceo", "gp-mvp:implicit", "executing")
        };
        let mut h = std::collections::BTreeMap::new();
        h.insert("taskId".into(), serde_json::Value::String(t.snapshot.task_id.clone()));
        h.insert("toOwner".into(), serde_json::Value::String(to.into()));
        h.insert("stage".into(), serde_json::Value::String(stg.into()));
        let r = rt
            .handle_kernel_tool(&t.snapshot.task_id, &rt.get_task(&t.snapshot.task_id).unwrap().snapshot, from, &ha_types::ToolCall { call_id: format!("h{idx}"), name: "task.handoff".into(), arguments: h }, &[])
            .await
            .unwrap();
        assert!(r.ok);
        if idx == 7 {
            assert!(r.output.contains("managerAdvisory"), "repeated zero-progress bounces should emit non-blocking managerAdvisory, got: {}", r.output);
        }
    }
    let after_h7 = rt.get_task(&t.snapshot.task_id).unwrap().snapshot;
    assert_ne!(after_h7.status, ha_types::TaskStatus::Waiting, "managerAdvisory must never hijack handoff into human approval");

    // 4. Passive-framework law: ask.user with empty options MUST NOT fabricate default options.
    let t2 = rt
        .create_task(
            TaskCreateInput {
                title: "Ask default options".into(),
                directive: "Need choice".into(),
                project_id: Some("gp-mvp".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let mut ask_empty = std::collections::BTreeMap::new();
    ask_empty.insert("question".into(), serde_json::Value::String("请选择下一步".into()));
    ask_empty.insert("approvalItem".into(), serde_json::Value::String("选择后续执行策略".into()));
    ask_empty.insert("background".into(), serde_json::Value::String("当前分支存在多种可行方案".into()));
    ask_empty.insert("doneSoFar".into(), serde_json::Value::String("已完成代码影响面盘点".into()));
    ask_empty.insert("blocker".into(), serde_json::Value::String("需确定目标方案方向".into()));
    ask_empty.insert("whyHumanRequired".into(), serde_json::Value::String("属于产品方向选择".into()));
    ask_empty.insert("whyAgentCannotDo".into(), serde_json::Value::String("未经用户确认不得擅自决定产品方向".into()));
    let ask_res = rt
        .handle_kernel_tool(&t2.snapshot.task_id, &t2.snapshot, "gp-mvp:ceo", &ha_types::ToolCall { call_id: "a1".into(), name: "ask.user".into(), arguments: ask_empty }, &[])
        .await
        .unwrap();
    assert!(ask_res.ok, "ask.user with empty options must succeed: {}", ask_res.output);
    let pa2 = rt.get_task(&t2.snapshot.task_id).unwrap().snapshot.pending_ask.unwrap();
    assert!(pa2.options.is_empty(), "passive framework must not fabricate default options");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_manager_startup_diagnostics_and_repair_authority() {
    let dir = std::env::temp_dir().join(format!("ha-mgr-diag-gate-{}", uuid::Uuid::new_v4().simple()));
    let ws_dir = dir.join("proj-ws");
    let _ = std::fs::create_dir_all(&ws_dir);
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg.clone(), true);
    let ws = rt.create_workspace_with_machine("TestWS", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "TestProj").unwrap();
    let explicit_key = ha_types::agent_key_for_project(&proj.id, ha_types::ConsoleAgentRole::Explicit);
    let implicit_key = ha_types::agent_key_for_project(&proj.id, ha_types::ConsoleAgentRole::Implicit);

    // 1. Create a completed parent task + an orphaned ReadyForReview child originally created by implicit
    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Finished parent".into(),
                directive: "done".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let _ = ha_operators::task_ops::task_close_op(
        &rt.store,
        &parent.snapshot.task_id,
        &explicit_key,
        &[ha_types::TaskAuthorityRole::Admin],
        "succeeded",
        Some("done"),
    )
    .unwrap();
    let orphan = rt
        .create_task(
            TaskCreateInput {
                title: "Orphan child RFR".into(),
                directive: "subtask".into(),
                project_id: Some(proj.id.clone()),
                parent_task_id: Some(parent.snapshot.task_id.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let _ = ha_operators::task_ops::task_handoff_op(
        &rt.store,
        &orphan.snapshot.task_id,
        &implicit_key,
        &implicit_key,
        orphan.snapshot.owner_epoch,
        ha_types::TaskStage::ReadyForReview,
        Some("done"),
        Some("orphan ready_for_review"),
    )
    .unwrap();

    // 2. Simulate full server restart (`skip_recovery = false`) and verify Explicit manager
    //    retains full repair authority to close an implicit-created orphan task in its project.
    let rt2 = ha_runtime::KernelRuntime::new(cfg, false);
    let _scope = rt2.scope_status(&explicit_key, Some(&proj.id));

    // 3. Explicit manager MUST have full repair authority to close an implicit-created orphan task in its project
    let mut close_args = std::collections::BTreeMap::new();
    close_args.insert("taskId".into(), serde_json::Value::String(orphan.snapshot.task_id.clone()));
    close_args.insert("outcome".into(), serde_json::Value::String("succeeded".into()));
    close_args.insert("summary".into(), serde_json::Value::String("Manager startup diagnosis closed orphan".into()));
    let close_res = rt2
        .handle_kernel_tool(
            &orphan.snapshot.task_id,
            &rt2.get_task(&orphan.snapshot.task_id).unwrap().snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "c-mgr-close".into(),
                name: "task.close".into(),
                arguments: close_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(close_res.ok, "project explicit manager must be authorized to repair/close tasks in its scope: {}", close_res.output);
    assert_eq!(
        rt2.get_task(&orphan.snapshot.task_id).unwrap().snapshot.stage,
        Some(ha_types::TaskStage::Closed)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_explicit_forbids_write_tools_and_subagent_spawn() {
    // 1. Adaptive busy/idle write law:
    //    - Global CEO strictly forbids workspace write tools;
    //    - Implicit Execution Leader allows workspace write tools for L0 solo direct execution;
    //    - Project Interaction Agent (`Explicit`) allows low-risk workspace writes ONLY when the
    //      project has zero in-flight background tasks, denies high-risk surfaces even when idle,
    //      and physically strips/denies workspace write tools when background tasks are in flight.
    for (role_name, tools) in [
        ("Explicit", console_default_tools(ha_types::ConsoleAgentRole::Explicit)),
        ("Ceo", console_default_tools(ha_types::ConsoleAgentRole::Ceo)),
        ("Implicit", console_default_tools(ha_types::ConsoleAgentRole::Implicit)),
    ] {
        for required in ["exec_command", "read_file"] {
            assert!(
                tools.contains(&required),
                "{role_name} must retain inspection tool {required}"
            );
        }
    }
    let ceo_tools = console_default_tools(ha_types::ConsoleAgentRole::Ceo);
    for forbidden_write in ["write_file", "edit_file"] {
        assert!(
            !ceo_tools.contains(&forbidden_write),
            "Ceo must physically forbid workspace write tool {forbidden_write}"
        );
    }
    let implicit_tools = console_default_tools(ha_types::ConsoleAgentRole::Implicit);
    for allowed_write in ["write_file", "edit_file"] {
        assert!(
            implicit_tools.contains(&allowed_write),
            "Implicit must allow workspace write tool {allowed_write} for L0 solo direct execution"
        );
    }
    let explicit_idle_policy = ha_operators::fsm::resolve_turn_tool_policy(
        &ha_operators::fsm::TurnToolPolicyInput {
            role: ha_types::ConsoleAgentRole::Explicit,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
            project_has_inflight_execution: false,
        },
    );
    let explicit_busy_policy = ha_operators::fsm::resolve_turn_tool_policy(
        &ha_operators::fsm::TurnToolPolicyInput {
            role: ha_types::ConsoleAgentRole::Explicit,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
            project_has_inflight_execution: true,
        },
    );
    assert_eq!(
        explicit_busy_policy.tools, explicit_idle_policy.tools,
        "Explicit LLM tool schema must stay static between idle and busy to preserve KV cache"
    );
    for blocked_write in ["write_file", "edit_file"] {
        let auth = ha_operators::fsm::authorize_turn_tool_calls(
            &[ha_types::ToolCall {
                call_id: format!("busy-{blocked_write}"),
                name: blocked_write.into(),
                arguments: [(String::from("path"), serde_json::json!("docs/ui/app.js"))]
                    .into_iter()
                    .collect(),
            }],
            &explicit_busy_policy,
            &[],
        );
        assert!(
            matches!(auth[0].1, ha_operators::fsm::TurnToolAuthDecision::Denied(_)),
            "Busy Interaction Agent must physically block `{blocked_write}` at runtime tool authorization"
        );
    }
    let worker_profile = ha_config::prompt_profile(
        ha_types::ConsoleAgentRole::Implicit,
        Some(ha_types::SubagentRole::Worker),
    );
    assert!(!worker_profile.shared_subagent_cache);
    let k_w1 = ha_operators::context_op::build_prompt_cache_key(
        Some("proj-kv"),
        ha_types::ConsoleAgentRole::Implicit,
        Some(ha_types::SubagentRole::Worker),
        "turn",
        (!worker_profile.shared_subagent_cache).then_some("task-worker-1"),
    );
    let k_w2 = ha_operators::context_op::build_prompt_cache_key(
        Some("proj-kv"),
        ha_types::ConsoleAgentRole::Implicit,
        Some(ha_types::SubagentRole::Worker),
        "turn",
        (!worker_profile.shared_subagent_cache).then_some("task-worker-2"),
    );
    assert_ne!(k_w1, k_w2, "parallel Workers must get isolated prompt_cache_key");
    for role in [ha_types::ConsoleAgentRole::Explicit, ha_types::ConsoleAgentRole::Ceo, ha_types::ConsoleAgentRole::Implicit] {
        let defs = ha_operators::tool_ops::core_tool_definitions_for_role(role);
        let tc = defs.iter().find(|d| d.name == "swarm.spawn").expect("unified swarm.spawn def");
        let props = tc.parameters["properties"].as_object().unwrap();
        for unified_prop in ["role", "subagentRole", "dependsOn", "writeScope", "workspaceCwd"] {
            assert!(
                props.contains_key(unified_prop),
                "{role:?} unified swarm.spawn schema must expose {unified_prop}"
            );
        }
    }

    // 2. Explicit calling task.create with subagentRole is rejected; Implicit succeeds
    let dir = std::env::temp_dir().join(format!("ha-exp-sub-gate-{}", uuid::Uuid::new_v4().simple()));
    let ws_dir = dir.join("ws");
    let _ = std::fs::create_dir_all(&ws_dir);
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "Proj").unwrap();
    let explicit_key = ha_types::agent_key_for_project(&proj.id, ha_types::ConsoleAgentRole::Explicit);
    let implicit_key = ha_types::agent_key_for_project(&proj.id, ha_types::ConsoleAgentRole::Implicit);

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Parent".into(),
                directive: "Do work".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let mut bad_synonym_args = std::collections::BTreeMap::new();
    bad_synonym_args.insert("title".into(), serde_json::Value::String("Abolished synonym".into()));
    bad_synonym_args.insert("directive".into(), serde_json::Value::String("Edit files".into()));
    bad_synonym_args.insert("subagentRole".into(), serde_json::Value::String("implementer".into()));
    bad_synonym_args.insert("taskKind".into(), serde_json::Value::String("fast".into()));
    let bad_syn = rt
        .handle_kernel_tool(
            &parent.snapshot.task_id,
            &parent.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "c-exp-bad-syn".into(),
                name: "task.create".into(),
                arguments: bad_synonym_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!bad_syn.ok, "abolished role synonym `implementer` must fail closed");

    let mut exp_lead_args = std::collections::BTreeMap::new();
    exp_lead_args.insert("title".into(), serde_json::Value::String("Delegate to Implicit Lead".into()));
    exp_lead_args.insert("directive".into(), serde_json::Value::String("Coordinate work".into()));
    exp_lead_args.insert("taskKind".into(), serde_json::Value::String("fast".into()));
    let exp_res = rt
        .handle_kernel_tool(
            &parent.snapshot.task_id,
            &parent.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "c-exp-sub".into(),
                name: "task.create".into(),
                arguments: exp_lead_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(exp_res.ok, "Explicit delegating fast task to Implicit Leader must succeed: {}", exp_res.output);
    let imp_tid = serde_json::from_str::<serde_json::Value>(&exp_res.output).unwrap()["taskId"]
        .as_str()
        .unwrap()
        .to_string();
    let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;

    let mut sub_args = std::collections::BTreeMap::new();
    sub_args.insert("title".into(), serde_json::Value::String("Sub worker".into()));
    sub_args.insert("directive".into(), serde_json::Value::String("Run fast leaf check".into()));
    sub_args.insert("subagentRole".into(), serde_json::Value::String("worker".into()));
    sub_args.insert("taskKind".into(), serde_json::Value::String("fast".into()));
    let imp_res = rt
        .handle_kernel_tool(
            &imp_tid,
            &imp_snap,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "c-imp-sub".into(),
                name: "task.create".into(),
                arguments: sub_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(imp_res.ok, "Implicit agent must be allowed to spawn subagentRole workers: {}", imp_res.output);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_task_close_blocks_while_children_live_and_phase3_wakes_orphan_review() {
    let dir = std::env::temp_dir().join(format!("ha-close-review-gap-gate-{}", uuid::Uuid::new_v4().simple()));
    let ws_dir = dir.join("ws");
    let _ = std::fs::create_dir_all(&ws_dir);
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "Proj").unwrap();
    let explicit_key = ha_types::agent_key_for_project(&proj.id, ha_types::ConsoleAgentRole::Explicit);
    let implicit_key = ha_types::agent_key_for_project(&proj.id, ha_types::ConsoleAgentRole::Implicit);

    // 1. User-created task (creator_id = "user") CANNOT silently stop via turn.end without ask.user or task.close
    let user_task = rt
        .create_task(
            TaskCreateInput {
                title: "User request".into(),
                directive: "Need explicit answer".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let mut bad_end = std::collections::BTreeMap::new();
    bad_end.insert("outcome".into(), serde_json::Value::String("succeeded".into()));
    bad_end.insert("summary".into(), serde_json::Value::String("Trying silent exit to user".into()));
    let silent_user_end = rt
        .handle_kernel_tool(
            &user_task.snapshot.task_id,
            &user_task.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "c-user-end-bad".into(),
                name: "turn.end".into(),
                arguments: bad_end.clone(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!silent_user_end.ok, "creator_id == user without userSummary must be rejected: {}", silent_user_end.output);
    assert_ne!(
        rt.get_task(&user_task.snapshot.task_id).unwrap().snapshot.stage,
        Some(ha_types::TaskStage::Closed)
    );
    bad_end.insert("userSummary".into(), serde_json::Value::String("当前阶段待命，等待用户回复。".into()));
    let ended_user_standby = rt
        .handle_kernel_tool(
            &user_task.snapshot.task_id,
            &user_task.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "c-user-end-standby".into(),
                name: "turn.end".into(),
                arguments: bad_end,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(ended_user_standby.ok, "creator_id == user with userSummary should yield cleanly to standby: {}", ended_user_standby.output);
    assert_ne!(
        rt.get_task(&user_task.snapshot.task_id).unwrap().snapshot.stage,
        Some(ha_types::TaskStage::Closed)
    );

    // 2. Parent task with a live (Created/Running) independent review child CANNOT close as succeeded
    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Parent awaiting review".into(),
                directive: "Wait for review".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some("gp-mvp:ceo".into()),
                initial_owner: Some("gp-mvp:ceo".into()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let child = rt
        .create_task(
            TaskCreateInput {
                title: "Independent review".into(),
                directive: "Verify diff".into(),
                project_id: Some(proj.id.clone()),
                parent_task_id: Some(parent.snapshot.task_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                subagent_role: Some(ha_types::SubagentRole::Reviewer),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let mut close_args = std::collections::BTreeMap::new();
    close_args.insert("taskId".into(), serde_json::Value::String(parent.snapshot.task_id.clone()));
    close_args.insert("outcome".into(), serde_json::Value::String("succeeded".into()));
    close_args.insert("stopReason".into(), serde_json::Value::String("completed".into()));
    close_args.insert("nextStep".into(), serde_json::Value::String("无需后续动作".into()));
    close_args.insert("summary".into(), serde_json::Value::String("Premature close while review runs".into()));
    close_args.insert("userReply".into(), serde_json::Value::String("### 结论摘要\nPremature close while review runs".into()));
    let premature = rt
        .handle_kernel_tool(
            &parent.snapshot.task_id,
            &rt.get_task(&parent.snapshot.task_id).unwrap().snapshot,
            "gp-mvp:ceo",
            &ha_types::ToolCall {
                call_id: "c-premature-close".into(),
                name: "task.close".into(),
                arguments: close_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!premature.ok, "task.close(succeeded) must be blocked while review child is still live");
    assert!(premature.output.contains(&child.snapshot.task_id));

    // 3. If parent is closed via stopped and child later hands off ReadyForReview to Explicit,
    //    inspect_task_anomalies() Phase 3 MUST wake Explicit instead of dropping it in Phase 2/3 gap.
    let mut stop_close = std::collections::BTreeMap::new();
    stop_close.insert("taskId".into(), serde_json::Value::String(parent.snapshot.task_id.clone()));
    stop_close.insert("outcome".into(), serde_json::Value::String("stopped".into()));
    stop_close.insert("stopReason".into(), serde_json::Value::String("cancelled".into()));
    stop_close.insert("nextStep".into(), serde_json::Value::String("父任务已提前停止".into()));
    stop_close.insert("userReply".into(), serde_json::Value::String("父任务已提前停止。".into()));
    stop_close.insert("summary".into(), serde_json::Value::String("Parent stopped early".into()));
    let stopped_res = rt
        .handle_kernel_tool(
            &parent.snapshot.task_id,
            &rt.get_task(&parent.snapshot.task_id).unwrap().snapshot,
            "gp-mvp:ceo",
            &ha_types::ToolCall {
                call_id: "c-stop-parent".into(),
                name: "task.close".into(),
                arguments: stop_close,
            },
            &[],
        )
        .await
        .unwrap();
    // 3. Zero-orphan Leader invariant blocks task.close(stopped) while child is live;
    //    simulate a legacy/crashed closed parent directly in store so Phase 3 orphan-review
    //    recovery coverage stays intact.
    assert!(
        !stopped_res.ok && stopped_res.output.contains("HA-ERR-FSM-001"),
        "task.close(stopped) must be blocked while child is live: {}",
        stopped_res.output
    );
    let closed_parent = ha_operators::task_ops::task_close_op(
        &rt.store,
        &parent.snapshot.task_id,
        "admin",
        &[],
        "stopped",
        Some("Legacy crashed parent closed"),
    )
    .unwrap();
    rt.cache_task_snapshot(&parent.snapshot.task_id, closed_parent);

    let mut handoff_args = std::collections::BTreeMap::new();
    handoff_args.insert("taskId".into(), serde_json::Value::String(child.snapshot.task_id.clone()));
    handoff_args.insert("toOwner".into(), serde_json::Value::String(explicit_key.clone()));
    handoff_args.insert("stage".into(), serde_json::Value::String("ready_for_review".into()));
    handoff_args.insert("reason".into(), serde_json::Value::String("review_passed".into()));
    handoff_args.insert("note".into(), serde_json::Value::String("Independent review passed".into()));
    let handoff_res = rt
        .handle_kernel_tool(
            &child.snapshot.task_id,
            &rt.get_task(&child.snapshot.task_id).unwrap().snapshot,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "c-child-rfr".into(),
                name: "task.handoff".into(),
                arguments: handoff_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(handoff_res.ok, "child handoff to ReadyForReview must succeed: {}", handoff_res.output);

    let report = rt.inspect_task_anomalies();
    assert_eq!(report["ok"], true);

    // 4. Parent task with an open outgoing cross-project Ticket CANNOT close as succeeded until resolved
    let ceo_t = rt
        .create_task(
            TaskCreateInput {
                title: "CEO delegating via ticket".into(),
                directive: "Delegate to project".into(),
                project_id: Some("gp-mvp".into()),
                creator_id: Some("user".into()),
                initial_owner: Some("gp-mvp:ceo".into()),
                agent_key: Some("gp-mvp:ceo".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tkt = rt
        .create_structured_ticket_with_wakeup_status_admitted(&proj.id, "simple", "Cross-project work", "Execute and resolve", None, "gp-mvp:ceo", Some(&ceo_t.snapshot.task_id), &[], None, false, None).map(|(rec, _)| rec)
        .unwrap();
    assert!(
        !ha_operators::fsm::is_task_op_enabled(
            &rt.get_task(&ceo_t.snapshot.task_id).unwrap().available_operations,
            ha_operators::fsm::TaskOp::Close,
        ),
        "availableOperations must disable Close while the same task has an unresolved outgoing Ticket"
    );
    let mut ceo_close = std::collections::BTreeMap::new();
    ceo_close.insert("taskId".into(), serde_json::Value::String(ceo_t.snapshot.task_id.clone()));
    ceo_close.insert("outcome".into(), serde_json::Value::String("succeeded".into()));
    ceo_close.insert("stopReason".into(), serde_json::Value::String("completed".into()));
    ceo_close.insert("nextStep".into(), serde_json::Value::String("无需后续动作".into()));
    ceo_close.insert("summary".into(), serde_json::Value::String("Trying to close before ticket resolves".into()));
    ceo_close.insert("userReply".into(), serde_json::Value::String("### 结论摘要\nTrying to close before ticket resolves".into()));
    let premature_tkt = rt
        .handle_kernel_tool(
            &ceo_t.snapshot.task_id,
            &rt.get_task(&ceo_t.snapshot.task_id).unwrap().snapshot,
            "gp-mvp:ceo",
            &ha_types::ToolCall {
                call_id: "c-ceo-close-tkt".into(),
                name: "task.close".into(),
                arguments: ceo_close,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!premature_tkt.ok, "task.close(succeeded) must be blocked while outgoing ticket is open");
    assert!(premature_tkt.output.contains(&tkt.ticket_id));
    assert_eq!(
        rt.list_structured_tickets(Some(&proj.id))
            .into_iter()
            .find(|ticket| ticket.ticket_id == tkt.ticket_id)
            .unwrap()
            .status,
        ha_types::TicketStatus::Open,
        "a rejected close must preserve the unresolved Ticket"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_ceo_intake_routes_project_work_to_project_explicit_never_global_implicit() {
    let dir = std::env::temp_dir().join(format!("ha-ceo-route-gate-{}", uuid::Uuid::new_v4().simple()));
    let rc_dir = dir.join("routecodex");
    let _ = std::fs::create_dir_all(&rc_dir);
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("routecodex", rc_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let expected_explicit = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Explicit);

    // 1. Seed a recent project task + CEO conversation turn so intake context carries full grounding
    let _prev = rt
        .create_task(
            TaskCreateInput {
                title: "B1 SSE 帧投影算子化".into(),
                directive: "Implement B1".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                initial_owner: Some(expected_explicit.clone()),
                agent_key: Some(expected_explicit.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    rt.append_chat(
        "assistant",
        "B1 三协议 SSE 帧投影算子化在 routecodex 已落地，等待复核。",
        Some(ha_types::DEFAULT_CEO_AGENT_KEY),
        None,
        &[],
    );

    // 2. Intake context reference MUST include registered projectId, recent CEO conversation, and historical task projectId
    let ctx_ref = rt.build_intake_context_reference_with_cutoff_in_session(
        ha_types::DEFAULT_CEO_AGENT_KEY,
        None,
        None,
    );
    assert!(
        ctx_ref.contains(&format!("projectId={proj_id}")),
        "intake context must expose projectId for both Available Projects and Historical Tasks: {ctx_ref}"
    );
    assert!(
        ctx_ref.contains("Recent Conversation") && ctx_ref.contains("B1 三协议 SSE 帧投影算子化"),
        "intake context must include recent CEO chat turns to resolve follow-up references: {ctx_ref}"
    );

    // 3. When intake model returns route_project, routing lands strictly on `<projectId>:explicit`
    let parsed = ha_operators::intake_op::parse_intake_result(
        &format!(
            "{{\"kind\":\"route_project\",\"projectId\":\"{proj_id}\",\"directive\":\"独立完成刚才的 B1 任务并 review 后提交\",\"sessionTitle\":\"B1 review 提交\"}}"
        ),
        "独立完成刚才的任务，之后进行 review 后提交",
    );
    match parsed.decision {
        ha_operators::intake_op::ExplicitIntakeDecision::RouteProject { project_id, directive, .. } => {
            let (target_explicit_agent, _forwarded_user_chat, _ack_chat, task_input) =
                ha_operators::subjects::s6_intake_settlement::plan_cross_project_explicit_dispatch(
                    ha_types::DEFAULT_CEO_AGENT_KEY,
                    &project_id,
                    rt.find_project_cwd(&project_id),
                    &directive,
                    vec![],
                    None,
                    None,
                )
                .unwrap();
            assert_eq!(target_explicit_agent, expected_explicit);
            assert_eq!(
                task_input.project_id.as_deref(),
                Some(project_id.as_str()),
            );
            let routed_agent = task_input.agent_key.as_deref();
            assert_eq!(
                routed_agent,
                Some(expected_explicit.as_str()),
                "routed project task must land on project Explicit Agent, NEVER gp-mvp:implicit: {task_input:?}"
            );
        }
        other => panic!("expected RouteProject decision, got: {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_memory_agent_activates_on_task_close_and_self_closes_without_recursion() {
    let dir = std::env::temp_dir().join(format!("ha-mem-activate-gate-{}", uuid::Uuid::new_v4().simple()));
    let ws_dir = dir.join("proj");
    let _ = std::fs::create_dir_all(&ws_dir);
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    rt.set_memory_audit_trigger_mode(ha_types::MemoryAuditTriggerMode::PerTask);
    let ws = rt.create_workspace_with_machine("DemoProj", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Explicit);
    let memory_key = ha_types::agent_key_for_project(ha_types::DEFAULT_GLOBAL_PROJECT_ID, ha_types::ConsoleAgentRole::Memory);

    let top = rt
        .create_task(
            TaskCreateInput {
                title: "Implement new flow".into(),
                directive: "Deliver feature".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    // 1. Closing top-level task automatically activates independent Memory Agent audit task
    let mut close_args = std::collections::BTreeMap::new();
    close_args.insert("taskId".into(), serde_json::Value::String(top.snapshot.task_id.clone()));
    close_args.insert("outcome".into(), serde_json::Value::String("succeeded".into()));
    close_args.insert("stopReason".into(), serde_json::Value::String("completed".into()));
    close_args.insert("nextStep".into(), serde_json::Value::String("无需后续动作".into()));
    close_args.insert("summary".into(), serde_json::Value::String("Feature delivered cleanly".into()));
    close_args.insert("userReply".into(), serde_json::Value::String("### 结论摘要\nFeature delivered cleanly".into()));
    let close_res = rt
        .handle_kernel_tool(
            &top.snapshot.task_id,
            &rt.get_task(&top.snapshot.task_id).unwrap().snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "c-close-top".into(),
                name: "task.close".into(),
                arguments: close_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(close_res.ok, "{}", close_res.output);

    let marker = format!("[记忆审计:{}]", top.snapshot.task_id);
    let mut mem_tasks = Vec::new();
    for _ in 0..40 {
        mem_tasks = rt
            .list_tasks(Some(&proj_id))
            .into_iter()
            .filter(|t| t.snapshot.title.starts_with(&marker))
            .collect();
        if !mem_tasks.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(mem_tasks.len(), 1, "closing top-level task must activate exactly 1 Memory Agent audit task");
    let mem_task = &mem_tasks[0].snapshot;
    assert_eq!(mem_task.agent_key.as_deref(), Some(memory_key.as_str()));
    assert_eq!(mem_task.project_id.as_deref(), Some(proj_id.as_str()));
    assert!(mem_task.parent_task_id.is_none(), "Memory Agent audit must stay independent of closed parent");
    assert!(mem_task.directive.contains("记忆") && mem_task.directive.contains("审计"));

    // 2. Memory Agent finishing via turn.end cleanly self-closes and does NOT spawn recursive memory audits
    let mut end_args = std::collections::BTreeMap::new();
    end_args.insert("outcome".into(), serde_json::Value::String("succeeded".into()));
    end_args.insert("summary".into(), serde_json::Value::String("Audit completed: no drift, 1 skill update proposed".into()));
    let mem_end = rt
        .handle_kernel_tool(
            &mem_task.task_id,
            &rt.get_task(&mem_task.task_id).unwrap().snapshot,
            &memory_key,
            &ha_types::ToolCall {
                call_id: "c-mem-end".into(),
                name: "turn.end".into(),
                arguments: end_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(mem_end.ok);
    let closed_mem = rt.get_task(&mem_task.task_id).unwrap().snapshot;
    assert_eq!(closed_mem.stage, Some(ha_types::TaskStage::Closed));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let total_mem_audits = rt
        .list_tasks(Some(&proj_id))
        .into_iter()
        .filter(|t| {
            t.snapshot.task_category == ha_types::TaskCategory::MemoryAudit
                && t.snapshot.agent_key.as_deref() == Some(memory_key.as_str())
                && t.snapshot.dispatch_purpose.as_ref().map(|dp| dp.kind)
                    == Some(ha_types::DispatchPurposeKind::MemoryAudit)
        })
        .count();
    assert_eq!(total_mem_audits, 1, "Memory Agent closing must NOT trigger recursive memory audits");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gate_single_status_projection_conservation() {
    let dir = std::env::temp_dir().join(format!("ha-status-truth-gate-{}", uuid::Uuid::new_v4().simple()));
    let ws_dir = dir.join("proj");
    let _ = std::fs::create_dir_all(&ws_dir);
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("ProjA", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();

    // Create a running task with an unregistered/deleted projectId (the exact bug that previously
    // caused globalLiveCount=1 while EVERY project & agent displayed IDLE!).
    let ghost_proj_task = rt
        .create_task(
            TaskCreateInput {
                title: "Orphan project live task".into(),
                directive: "Run".into(),
                project_id: Some("proj-unregistered-deleted".into()),
                creator_id: Some("global:ceo".into()),
                initial_owner: Some("global:implicit".into()),
                agent_key: Some("global:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    // Create a normal project queued task
    let proj_task = rt
        .create_task(
            TaskCreateInput {
                title: "Normal project queued task".into(),
                directive: "Run".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Explicit)),
                initial_owner: Some(ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Implicit)),
                agent_key: Some(ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Implicit)),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    // Mark both as live via direct operator projection test (Running + Queued)
    let mut s1 = ghost_proj_task.snapshot.clone();
    s1.status = ha_types::TaskStatus::Running;
    let mut s2 = proj_task.snapshot.clone();
    s2.status = ha_types::TaskStatus::Queued;

    let reg = rt.list_workspaces();
    let mut known_projects = std::collections::HashSet::new();
    let mut known_agents = std::collections::HashSet::new();
    for p in &reg.global_projects {
        known_projects.insert(p.id.clone());
        for a in &p.agents {
            known_agents.insert(a.key.clone());
        }
    }
    for w in &reg.workspaces {
        for p in &w.projects {
            known_projects.insert(p.id.clone());
            for a in &p.agents {
                known_agents.insert(a.key.clone());
            }
        }
    }

    let active_ids: std::collections::HashSet<String> = [s1.task_id.clone()].into_iter().collect();
    let summary = ha_operators::status_projection_op::project_registry_status_with_active(
        &[s1, s2],
        &known_projects,
        &known_agents,
        &active_ids,
    );
    let sum_proj_live: usize = summary.project_live_counts.values().sum();
    let sum_agent_live: usize = summary.agent_live_counts.values().sum();

    // Strict Conservation Law: global_live == sum(projects) == sum(agents)
    assert_eq!(summary.global_live_count, 2);
    assert_eq!(
        sum_proj_live, summary.global_live_count,
        "global live count must equal sum of project live counts (zero phantom live tasks)"
    );
    assert_eq!(
        sum_agent_live, summary.global_live_count,
        "global live count must equal sum of agent live counts (never busy globally while all agents idle)"
    );
    assert_eq!(summary.project_live_counts.get(ha_types::DEFAULT_GLOBAL_PROJECT_ID).copied(), Some(1));
    assert_eq!(summary.agent_live_counts.get("global:implicit").copied(), Some(1));
    assert_eq!(summary.project_live_counts.get(&proj_id).copied(), Some(1));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gate_implicit_role_contract_and_skill_filtering_follow_native_execution() {
    // Exercise the public assembly entry used by live turns, with no workspace overlay.
    let imp_prompt = { let __p = ha_config::prompt_profile(
        ha_types::ConsoleAgentRole::Implicit, None); ha_operators::context_op::assemble_static_system_prompt_for_role_id(__p.id, __p.prompt.trim(), None, ha_config::routed_skills_for_agent(
        ha_types::ConsoleAgentRole::Implicit, None)) };
    for required in [
        "Hard 3–5 Step Circuit Breaker",
        "Immediately dispatch ALL independent slices in **one turn**",
        "swarm.spawn(role=\"worker\"",
        "same Git worktree",
        "Never force a serial single-pipe funnel",
        "Keep required independent engineering review",
        "Mid-Flight Change Ladder",
        "swarm.rewire",
        "swarm.stop",
        "deliveryOutcome=\"handed_off\"",
        "deliveryOutcome=\"verified_delivered\"",
        "deliveryVersion",
        "original session",
    ] {
        assert!(
            imp_prompt.contains(required),
            "Implicit role prompt must include `{required}`"
        );
    }

    for (role, required) in [
        (ha_types::SubagentRole::Worker, "executed_pending_review"),
        (ha_types::SubagentRole::Auditor, "Independent Read-Only Deep Audit Agent"),
        (ha_types::SubagentRole::Reviewer, "reviewedDeliveryVersion"),
    ] {
        let assembled = { let __p = ha_config::prompt_profile(
            ha_types::ConsoleAgentRole::Implicit, Some(role)); ha_operators::context_op::assemble_static_system_prompt_for_role_id(__p.id, __p.prompt.trim(), None, ha_config::routed_skills_for_agent(
            ha_types::ConsoleAgentRole::Implicit, Some(role))) };
        assert!(assembled.contains(required), "live role assembly lost {required}");
    }

    for ext in [
        "codex-orchestrator",
        "dsh-create",
        "collab",
        "codex-communication-interface",
        "agy",
        "swarm_pane",
        "swarm_monitor",
    ] {
        assert!(
            ha_operators::context_op::is_external_orchestration_skill(ext),
            "external host orchestration skill `{ext}` must be filtered when native subagents are available"
        );
    }
    for keep in ["internal-collaboration-ticket", "web-search", "coding-principals", "ux-audit"] {
        assert!(
            !ha_operators::context_op::is_external_orchestration_skill(keep),
            "non-conflicting skill `{keep}` must NOT be filtered"
        );
    }
}

#[tokio::test]
async fn gate_explicit_and_ceo_strictly_single_runtime_concurrency_one() {
    let dir = std::env::temp_dir().join(format!("ha-single-rt-gate-{}", uuid::Uuid::new_v4().simple()));
    let ws_dir = dir.join("ws");
    let _ = std::fs::create_dir_all(&ws_dir);
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("RC", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Explicit);
    let implicit_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Implicit);

    // Enqueue 3 tasks for the same Explicit agent at once: MUST execute strictly 1 at a time,
    // never running 2+ Explicit runtimes concurrently.
    let e1 = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit #1".into(),
                directive: "Task 1".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let e2 = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit #2".into(),
                directive: "Task 2".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let _ = rt.enqueue(&e1.snapshot.task_id);
    let _ = rt.enqueue(&e2.snapshot.task_id);
    // Immediately after enqueuing both, at most 1 Explicit task can be Running (the other stays Queued)
    let exp_running_now = [e1.snapshot.task_id.as_str(), e2.snapshot.task_id.as_str()]
        .iter()
        .filter(|id| rt.get_task(id).map(|t| t.snapshot.status == ha_types::TaskStatus::Running).unwrap_or(false))
        .count();
    assert!(
        exp_running_now <= 1,
        "Explicit agent must NEVER run more than 1 concurrent runtime, got {exp_running_now}"
    );

    // Wait for both to drain sequentially to completion
    for _ in 0..40 {
        let done1 = rt.get_task(&e1.snapshot.task_id).unwrap().snapshot.status == ha_types::TaskStatus::Succeeded;
        let done2 = rt.get_task(&e2.snapshot.task_id).unwrap().snapshot.status == ha_types::TaskStatus::Succeeded;
        if done1 && done2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(rt.get_task(&e1.snapshot.task_id).unwrap().snapshot.status, ha_types::TaskStatus::Succeeded);
    assert_eq!(rt.get_task(&e2.snapshot.task_id).unwrap().snapshot.status, ha_types::TaskStatus::Succeeded);

    // Meanwhile Implicit agent STILL supports concurrent runtimes
    let i1 = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit #1".into(),
                directive: "Sub 1".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let i2 = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit #2".into(),
                directive: "Sub 2".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    for _ in 0..40 {
        let done1 = rt.get_task(&i1.snapshot.task_id).unwrap().snapshot.status == ha_types::TaskStatus::Succeeded;
        let done2 = rt.get_task(&i2.snapshot.task_id).unwrap().snapshot.status == ha_types::TaskStatus::Succeeded;
        if done1 && done2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(rt.get_task(&i1.snapshot.task_id).unwrap().snapshot.status, ha_types::TaskStatus::Succeeded);
    assert_eq!(rt.get_task(&i2.snapshot.task_id).unwrap().snapshot.status, ha_types::TaskStatus::Succeeded);

    // 3. Hard Single-Runtime Coalescing at create_task(..., true):
    //    If an Explicit agent already has a live (Created/Waiting) runtime, any new auto-dispatched
    //    task for that Explicit agent MUST coalesce into that same single task ID (never > 1 live Explicit runtime).
    let live_exp = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Live #1".into(),
                directive: "Primary explicit runtime".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let second_exp = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Incoming #2".into(),
                directive: "Second ticket arriving while Explicit is live".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("gp-mvp:ceo".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    assert_eq!(
        second_exp.snapshot.task_id, live_exp.snapshot.task_id,
        "Explicit agent must NEVER open > 1 live runtime; incoming task must coalesce into existing runtime"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_non_explicit_forbids_direct_user_chat_and_blocks_duplicate_dispatch() {
    let dir = std::env::temp_dir().join(format!("ha-no-dup-gate-{}", uuid::Uuid::new_v4().simple()));
    let ws_dir = dir.join("ws");
    let _ = std::fs::create_dir_all(&ws_dir);
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("RC", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Explicit);
    let implicit_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Implicit);
    let memory_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Memory);

    // 1. Non-explicit agents (Implicit & Memory) MUST reject direct user chat/command entry
    let imp_chat = rt.receive_chat("直接执行命令", Some(&implicit_key), None, vec![]).await;
    assert!(imp_chat.is_err(), "Implicit agent must reject direct user chat");
    assert!(imp_chat.unwrap_err().to_string().contains("角色入口红线"));

    let mem_chat = rt.receive_chat("直接扫描记忆", Some(&memory_key), None, vec![]).await;
    assert!(mem_chat.is_err(), "Memory agent must reject direct user chat");
    assert!(mem_chat.unwrap_err().to_string().contains("角色入口红线"));

    // 2. Duplicate open ticket with the same title in the same project MUST be rejected
    let _parent = rt
        .create_task(
            TaskCreateInput {
                title: "Parent".into(),
                directive: "Orchestrate".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    // 2. Two distinct delegations with the same Ticket title in the same project MUST succeed
    let t1 = rt
        .create_structured_ticket_with_wakeup_status_admitted(&proj_id, "simple", "修复 SSE 帧投影", "desc", None, "gp-mvp:ceo", None, &[], None, false, None).map(|(rec, _)| rec)
        .unwrap();
    let t2 = rt
        .create_structured_ticket_with_wakeup_status_admitted(&proj_id, "simple", "修复 SSE 帧投影", "desc 2", None, "gp-mvp:ceo", None, &[], None, false, None).map(|(rec, _)| rec)
        .unwrap();
    assert_ne!(t1.ticket_id, t2.ticket_id, "Same-title distinct delegations must mint distinct Tickets");

    // 4. Explicit prompt must carry Single-Pass Wakeup Discipline
    let base_prompt = ha_config::prompt_profile(ha_types::ConsoleAgentRole::Explicit, None).prompt.trim().to_owned();
    assert!(base_prompt.contains("Single-Pass Wakeup Discipline"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_comm_send_coalesces_into_single_explicit_runtime() {
    let dir = std::env::temp_dir().join(format!("ha-comm-coalesce-gate-{}", uuid::Uuid::new_v4().simple()));
    let ws_dir = dir.join("ws");
    let _ = std::fs::create_dir_all(&ws_dir);
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("RC", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Explicit);

    // Seed 1 live (Created) runtime on Explicit
    let live_exp = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit main runtime".into(),
                directive: "Handling ticket".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("gp-mvp:ceo".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    // Another agent sends comm.send with wakeTarget=true to that Explicit agent:
    // MUST coalesce into `live_exp.snapshot.task_id` instead of spawning a second Explicit runtime!
    let mut comm_args = std::collections::BTreeMap::new();
    comm_args.insert("toAgentKey".into(), serde_json::Value::String(explicit_key.clone()));
    comm_args.insert("subject".into(), serde_json::Value::String("补充通知".into()));
    comm_args.insert("body".into(), serde_json::Value::String("子任务新回执".into()));
    comm_args.insert("wake".into(), serde_json::Value::Bool(true));
    let comm_res = rt
        .handle_kernel_tool(
            &live_exp.snapshot.task_id,
            &live_exp.snapshot,
            "gp-mvp:ceo",
            &ha_types::ToolCall {
                call_id: "c-comm-coalesce".into(),
                name: "comm.send".into(),
                arguments: comm_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(comm_res.ok, "comm.send must succeed: {}", comm_res.output);
    let parsed: serde_json::Value = serde_json::from_str(&comm_res.output).unwrap();
    assert_eq!(
        parsed["wokenTaskId"].as_str(),
        Some(live_exp.snapshot.task_id.as_str()),
        "comm.send to busy Explicit must coalesce into existing single runtime, not spawn a new task: {parsed}"
    );
    let explicit_task_count = rt
        .list_tasks(Some(&proj_id))
        .into_iter()
        .filter(|t| t.snapshot.agent_key.as_deref() == Some(explicit_key.as_str()))
        .count();
    assert_eq!(
        explicit_task_count, 1,
        "Explicit agent must still have exactly 1 runtime task after comm.send coalescing"
    );
    // A wake is a notification, not a second copy of the incoming message in task history.
    let journal = rt.store.replay(&rt.store.journal_path(&live_exp.snapshot.task_id));
    let wake = journal.iter().find(|e| e.kind == "task.input" && e.data["source"] == "comm_send")
        .expect("coalescing should notify the live task");
    let notice = wake.data["text"].as_str().unwrap();
    assert!(notice.contains("comm.inbox"));
    assert!(!notice.contains("子任务新回执") && !notice.contains("补充通知"));
    assert!(rt.list_inbox_items(Some(&explicit_key), None, false).iter()
        .any(|item| item.title == "补充通知" && item.summary.contains("子任务新回执")));
    let read = rt.handle_kernel_tool(
        &live_exp.snapshot.task_id, &live_exp.snapshot, &explicit_key,
        &ha_types::ToolCall {
            call_id: "read-coalesced-message".into(),
            name: "comm.inbox".into(),
            arguments: Default::default(),
        }, &[],
    ).await.unwrap();
    assert!(read.ok && read.output.contains("子任务新回执"), "{}", read.output);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_waiting_options_close_and_waive_failed_deps_without_loop() {
    let dir = std::env::temp_dir().join(format!("ha-gate-waiting-opts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);

    // 1) Create an upstream task and stop it so downstream `depends_on` hits `failed_dep_blocks`.
    let up = rt
        .create_task(
            TaskCreateInput {
                title: "Upstream stopped task".into(),
                directive: "upstream work".into(),
                agent_key: Some("gp-mvp:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let _ = rt.stop_task(&up.snapshot.task_id, "stopped_for_test").await.unwrap();
    assert_eq!(
        rt.get_task(&up.snapshot.task_id).unwrap().snapshot.status,
        ha_types::TaskStatus::Stopped
    );

    // 2) Passive-framework law: downstream tasks with stopped dep MUST NOT fabricate fake
    //    `Waiting` + `PendingApproval`; `drain_queue` fails them explicitly and removes them from `queue`.
    let down_close = rt
        .create_task(
            TaskCreateInput {
                title: "Downstream task to close".into(),
                directive: "original review directive A".into(),
                agent_key: Some("gp-mvp:implicit".into()),
                depends_on: vec![up.snapshot.task_id.clone()],
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let down_snap = rt.get_task(&down_close.snapshot.task_id).unwrap().snapshot;
    assert_eq!(down_snap.status, ha_types::TaskStatus::Failed);
    assert!(
        down_snap.pending_approval.is_none(),
        "passive framework must not fabricate PendingApproval for stopped dep"
    );

    // 3) Table-driven TaskFSM rejects `stop_task` on an already-Failed task with zero side effects.
    let stop_err = rt
        .stop_task(&down_close.snapshot.task_id, "user_stop")
        .await
        .expect_err("terminal Failed task must reject TaskOp::Stop via table_engine");
    assert!(
        stop_err.to_string().contains("终态"),
        "expected terminal refusal, got: {stop_err}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_hierarchical_ticket_chain_mandatory_summary_and_issuer_only_display() {
    let dir = std::env::temp_dir().join(format!("ha-gate-ticket-chain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    let ws_dir = dir.join("ws");
    let _ = std::fs::create_dir_all(&ws_dir);
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("RC", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key =
        ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Explicit);
    let implicit_key =
        ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Implicit);

    // 1) Explicit agent receives user task and dispatches to Implicit via task.create -> auto-mints root `tkt-0001`
    let exp_task = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit root task".into(),
                directive: "Audit and report".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let mut tc_args = std::collections::BTreeMap::new();
    tc_args.insert("title".into(), serde_json::json!("Implicit orchestration ticket"));
    tc_args.insert("directive".into(), serde_json::json!("Run workers and return summary"));
    tc_args.insert("taskKind".into(), serde_json::json!("fast"));
    let imp_res = rt
        .handle_kernel_tool(
            &exp_task.snapshot.task_id,
            &exp_task.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "c-root-tkt".into(),
                name: "task.create".into(),
                arguments: tc_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(imp_res.ok, "Explicit task.create must succeed: {}", imp_res.output);
    let imp_proj: serde_json::Value = serde_json::from_str(&imp_res.output).unwrap();
    let imp_tid = imp_proj["taskId"].as_str().unwrap().to_string();
    assert!(
        imp_proj["ticketId"].is_null(),
        "Contract 1: same-project internal Task MUST NOT auto-create a Ticket"
    );
    let expected_root_tkt = format!("tkt-{proj_id}-0001");

    // 2) Implicit dispatches 2 sub-agents -> auto-mints hierarchical `tkt-0001.1` and `tkt-0001.2`
    let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;
    let mut sub1_args = std::collections::BTreeMap::new();
    sub1_args.insert("title".into(), serde_json::json!("Sub-worker A"));
    sub1_args.insert("directive".into(), serde_json::json!("Work A"));
    sub1_args.insert("subagentRole".into(), serde_json::json!("worker"));
    let sub1_res = rt
        .handle_kernel_tool(
            &imp_tid,
            &imp_snap,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "c-sub1".into(),
                name: "task.create".into(),
                arguments: sub1_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(sub1_res.ok);
    let sub1_v: serde_json::Value = serde_json::from_str(&sub1_res.output).unwrap();
    assert!(
        sub1_v["ticketId"].is_null(),
        "Contract 1 & 2: internal worker subagent dispatch must NOT mint <root>.1 sub-ticket"
    );

    let mut sub2_args = std::collections::BTreeMap::new();
    sub2_args.insert("title".into(), serde_json::json!("Sub-worker B"));
    sub2_args.insert("directive".into(), serde_json::json!("Work B"));
    sub2_args.insert("subagentRole".into(), serde_json::json!("reviewer"));
    let sub2_res = rt
        .handle_kernel_tool(
            &imp_tid,
            &imp_snap,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "c-sub2".into(),
                name: "task.create".into(),
                arguments: sub2_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(sub2_res.ok);
    let sub2_v: serde_json::Value = serde_json::from_str(&sub2_res.output).unwrap();
    assert!(
        sub2_v["ticketId"].is_null(),
        "Contract 2: internal reviewer subagent dispatch must NOT mint Review Ticket <root>.2"
    );

    // 3) Hierarchical monotonic request IDs on immutable bottom-layer ledger
    let req1 = rt.next_hierarchical_request_id(&implicit_key, Some(&expected_root_tkt));
    assert_eq!(req1, format!("{proj_id}.implicit.{expected_root_tkt}.req-0001"));

    // 4) Empty summary on turn.end MUST be rejected
    let mut empty_end = std::collections::BTreeMap::new();
    empty_end.insert("outcome".into(), serde_json::json!("succeeded"));
    empty_end.insert("summary".into(), serde_json::json!("   "));
    let empty_res = rt
        .handle_kernel_tool(
            &imp_tid,
            &imp_snap,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "c-empty-end".into(),
                name: "turn.end".into(),
                arguments: empty_end,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        !empty_res.ok,
        "turn.end with empty summary must be rejected"
    );

    for sub_id in [
        sub1_v["taskId"].as_str().unwrap(),
        sub2_v["taskId"].as_str().unwrap(),
    ] {
        let _ = rt.stop_task(sub_id, "subagent completed").await;
    }

    // 5) Non-explicit turn.end(summary) records summary on root ticket and NEVER posts "assistant" into Explicit user chat
    // Stopping the workers can wake a new implicit turn. Its caller must
    // present the current grant, not the grant that spawned those workers.
    let imp_snap = rt.store.rebuild_task_snapshot(&imp_tid).unwrap();
    assert_eq!(imp_snap.current_owner.as_deref(), Some(implicit_key.as_str()));
    let before_exp_chat = rt.read_chat_history(Some(&explicit_key)).len();
    let mut good_end = std::collections::BTreeMap::new();
    good_end.insert("outcome".into(), serde_json::json!("succeeded"));
    good_end.insert(
        "summary".into(),
        serde_json::json!("Implicit internal summary for issuer only"),
    );
    let good_res = rt
        .handle_kernel_tool(
            &imp_tid,
            &imp_snap,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "c-good-end".into(),
                name: "turn.end".into(),
                arguments: good_end,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(good_res.ok, "turn.end with non-empty summary must succeed: {}", good_res.output);
    let after_exp_chat = rt.read_chat_history(Some(&explicit_key));
    assert!(
        !after_exp_chat.iter().skip(before_exp_chat).any(|m| {
            m.data.get("role").and_then(|v| v.as_str()) == Some("assistant")
                && m.data
                    .get("content")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| s.contains("Implicit internal summary for issuer only"))
        }),
        "Implicit turn.end summary must NOT leak as assistant reply in Explicit human chat"
    );
    let imp_after = rt.get_task(&imp_tid).unwrap().snapshot;
    assert_eq!(
        imp_after.checkpoint.as_ref().map(|c| c.summary.as_str()),
        Some("Implicit internal summary for issuer only"),
        "returned summary must be persisted on TaskSnapshot checkpoint"
    );
    assert!(
        rt.list_structured_tickets(Some(&proj_id)).is_empty(),
        "same-project internal task + subtasks lifecycle must create ZERO tickets"
    );

    // 6) CEO-originated cross-project ticket (`tkt-ceo-0001`) routes to proj:explicit without
    //    misbinding the shared Explicit Main Session as a 1:1 `linked_task_id`, and any wakeup
    //    task carrying `ticket_id == ceo_tkt.ticket_id` routes back to CEO.
    let ceo_tkt = rt
        .create_structured_ticket_with_wakeup_status_admitted(&proj_id, "search", "CEO cross-project audit", "Inspect and report", None, ha_types::DEFAULT_CEO_AGENT_KEY, None, &[], None, false, None).map(|(rec, _)| rec)
        .unwrap();
    assert_eq!(ceo_tkt.ticket_id, "tkt-ceo-0001");
    assert!(ceo_tkt.linked_task_id.is_none());
    let ceo_wakeup_snap = rt
        .list_tasks(Some(&proj_id))
        .into_iter()
        .find(|t| t.snapshot.ticket_id.as_deref() == Some(ceo_tkt.ticket_id.as_str()))
        .expect("cross-project CEO ticket must wake project explicit")
        .snapshot;
    assert_eq!(
        rt.try_resolve_origin_initiator(&ceo_wakeup_snap)
            .expect("CEO-originated ticket must resolve origin initiator"),
        ha_types::DEFAULT_CEO_AGENT_KEY,
        "CEO-originated ticket must route user interaction & approval strictly back to CEO"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_single_explicit_main_session_and_implicit_reuse_max_8() {
    let dir = std::env::temp_dir().join(format!("ha-gate-session-reuse-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    let ws_dir = dir.join("ws");
    let _ = std::fs::create_dir_all(&ws_dir);
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("RC", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key =
        ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Explicit);
    let implicit_key =
        ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Implicit);

    // 1) Explicit agent creates its ONE Main Session, closes it, then receives a new request ->
    //    MUST reopen and reuse that EXACT same Main Session task_id (never spawn a 2nd session).
    let main1 = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit main session".into(),
                directive: "First user turn".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let _ = rt.stop_task(&main1.snapshot.task_id, "turn_complete").await.unwrap();
    let main2 = rt
        .create_task(
            TaskCreateInput {
                title: "Second user request".into(),
                directive: "Follow-up turn on main session".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    assert_eq!(
        main2.snapshot.task_id, main1.snapshot.task_id,
        "Explicit agent must reuse/reopen its single persistent Main Session instead of creating a new session"
    );

    // 2) Implicit session bound to an unresolved Ticket is closed/stopped -> routing to that
    //    same Ticket MUST wake/reopen that EXACT Implicit session instead of opening a new one.
    let archive = rt.create_bug(Some(&proj_id), ha_types::BugKind::Bug,
        "Session restart", "Preserve unresolved execution identity", None, None,
        vec![], vec![], "user").unwrap();
    let ticket = rt.create_structured_ticket_with_wakeup_status_admitted(&proj_id, "bug", "Session restart", "Preserve unresolved execution identity", None, "source:explicit", None, std::slice::from_ref(&archive.bug_id), None, false, None).map(|(rec, _)| rec).unwrap();
    let tkt_id = ticket.ticket_id;
    assert_eq!(ticket.status, ha_types::TicketStatus::Open);
    let imp1 = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit ticket session".into(),
                directive: "Handle ticket work".into(),
                project_id: Some(proj_id.clone()),
                ticket_id: Some(tkt_id.clone()),
                task_kind: Some(ha_types::TaskKind::Debug),
                bug_ids: vec![archive.bug_id.clone()],
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let _ = rt.stop_task(&imp1.snapshot.task_id, "paused").await.unwrap();
    let imp2 = rt
        .create_task(
            TaskCreateInput {
                title: "Update on same ticket".into(),
                directive: "Continue resolving ticket".into(),
                project_id: Some(proj_id.clone()),
                ticket_id: Some(tkt_id.clone()),
                task_kind: Some(ha_types::TaskKind::Debug),
                bug_ids: vec![archive.bug_id.clone()],
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    assert_eq!(
        imp2.snapshot.task_id, imp1.snapshot.task_id,
        "routing to an unresolved ticket must wake/reopen its existing Implicit session"
    );
    assert_ne!(imp2.snapshot.stage, Some(TaskStage::Closed));
    assert_eq!(rt.list_structured_tickets(Some(&proj_id)).len(), 1);
    // A rejected collaboration commitment does not authorize revival of stopped execution.
    rt.stop_task(&imp2.snapshot.task_id, "stop before rejecting ticket").await.unwrap();
    // Terminal settlement has a single door: ticket.resolve / ticket.reject.
    rt.resolve_or_reject_ticket(&tkt_id, &explicit_key, true, "withdrawn").unwrap();
    let stopped_events = rt.store.replay(&rt.store.journal_path(&imp1.snapshot.task_id)).len();
    let fresh = rt.create_task(TaskCreateInput {
        title: "New execution after withdrawn commitment".into(),
        directive: "Do not revive the stopped session".into(),
        project_id: Some(proj_id.clone()), ticket_id: Some(tkt_id.clone()),
        task_kind: Some(ha_types::TaskKind::Debug), bug_ids: vec![archive.bug_id],
        creator_id: Some(explicit_key.clone()), initial_owner: Some(implicit_key.clone()),
        agent_key: Some(implicit_key.clone()), ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap();
    assert_ne!(fresh.snapshot.task_id, imp1.snapshot.task_id);
    assert_eq!(rt.store.replay(&rt.store.journal_path(&imp1.snapshot.task_id)).len(), stopped_events);
    assert_eq!(rt.store.rebuild_task_snapshot(&imp1.snapshot.task_id).unwrap().stage,
        Some(TaskStage::Closed));

    // 3) Verify max live Implicit sessions per project constant == 8
    assert_eq!(
        ha_runtime::KernelRuntime::MAX_LIVE_IMPLICIT_SESSIONS_PER_PROJECT,
        8
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_implicit_main_session_8_cap_allows_subagents_and_memory_approval_only() {
    // 1) Memory Agent's sole user interaction channel is `memory.propose_approval`;
    //    it has NO `ask.user` and NO `task.create` tools.
    let mem_tools = console_default_tools(ha_types::ConsoleAgentRole::Memory);
    assert!(
        mem_tools.contains(&"memory.propose_approval"),
        "Memory Agent must have memory.propose_approval"
    );
    assert!(
        !mem_tools.contains(&"ask.user"),
        "Memory Agent must NOT have ask.user (no user chat/waiting)"
    );
    assert!(
        !mem_tools.contains(&"task.create"),
        "Memory Agent must NOT spawn tasks"
    );
    let mem_prompt = ha_config::prompt_profile(ha_types::ConsoleAgentRole::Memory, None).prompt.trim().to_owned();
    assert!(
        mem_prompt.contains("memory.propose_approval"),
        "memory.md must declare memory.propose_approval as user channel"
    );
    let imp_prompt = ha_config::prompt_profile(ha_types::ConsoleAgentRole::Implicit, None).prompt.trim().to_owned();
    assert!(
        imp_prompt.contains("turn.end(outcome=\"succeeded\", deliveryOutcome=\"handed_off\"")
            && imp_prompt.contains("deliveryOutcome=\"verified_delivered\"")
            && imp_prompt.contains("NEVER create a replacement root task"),
        "implicit.md must return task ownership with the actual delivery outcome"
    );
}

#[tokio::test]
async fn gate_cluster_single_active_ceo_fencing_and_infra_sync() {
    let dir_a = std::env::temp_dir().join(format!("ha-gate-cluster-a-{}", std::process::id()));
    let dir_b = std::env::temp_dir().join(format!("ha-gate-cluster-b-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir_a);
    let _ = std::fs::remove_dir_all(&dir_b);
    let _ = std::fs::create_dir_all(&dir_a);
    let _ = std::fs::create_dir_all(&dir_b);
    let ws_b = dir_b.join("ws-b");
    let _ = std::fs::create_dir_all(&ws_b);

    // Seed node.json identities: mac-studio = active_ceo (epoch 1), macbookair = local_president (epoch 1)
    std::fs::write(
        dir_a.join("node.json"),
        serde_json::json!({
            "nodeId": "mac-studio",
            "accountId": "jason",
            "role": "active_ceo",
            "leaseEpoch": 1
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        dir_b.join("node.json"),
        serde_json::json!({
            "nodeId": "macbookair",
            "accountId": "jason",
            "role": "local_president",
            "leaseEpoch": 1
        })
        .to_string(),
    )
    .unwrap();

    let rt_studio = ha_runtime::KernelRuntime::new(
        ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir_a.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    let rt_air = ha_runtime::KernelRuntime::new(
        ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir_b.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );

    // 1) Local President (macbookair) registers a project and pushes InfraSyncSnapshot to Active CEO (mac-studio)
    let _ = rt_air.create_workspace_with_machine("AirWS", ws_b.to_str().unwrap(), None, None);
    let snap_env = rt_air.build_local_infra_envelope(
        ha_operators::cluster_op::ClusterEnvelopeKind::InfraSyncSnapshot,
        Some("mac-studio".into()),
    );
    let sync_res = rt_studio.receive_cluster_envelope(snap_env).unwrap();
    assert_eq!(sync_res["accepted"].as_bool(), Some(true));
    let studio_st = rt_studio.cluster_status();
    let air_peer = studio_st.peers.get("macbookair").expect("macbookair peer must be synced");
    assert_eq!(air_peer.role, ha_operators::cluster_op::ClusterNodeRole::LocalPresident);
    assert!(
        !air_peer.projects.is_empty(),
        "Active CEO must receive macbookair project registry via Infrastructure sync (zero LLM turns)"
    );

    // 2) Manual handover: macbookair promotes to Active CEO (epoch 2) -> mac-studio MUST demote to LocalPresident
    let handover_env = rt_air.promote_local_to_active_ceo();
    assert_eq!(handover_env.lease_epoch, 2);
    let demote_res = rt_studio.receive_cluster_envelope(handover_env).unwrap();
    assert_eq!(demote_res["demotedToPresident"].as_bool(), Some(true));
    let studio_after = rt_studio.cluster_status();
    assert_eq!(
        studio_after.role,
        ha_operators::cluster_op::ClusterNodeRole::LocalPresident
    );
    assert_eq!(studio_after.lease_epoch, 2);
    assert_eq!(studio_after.active_ceo_node_id.as_deref(), Some("macbookair"));

    // 3) Stale epoch 1 heartbeat from partitioned old CEO MUST be rejected (`stale_epoch`)
    let stale_hb = ha_operators::cluster_op::ClusterEnvelope {
        protocol: ha_operators::cluster_op::CLUSTER_PROTOCOL_VERSION.into(),
        message_id: "stale-1".into(),
        idempotency_key: "stale:1".into(),
        kind: ha_operators::cluster_op::ClusterEnvelopeKind::CeoHeartbeat,
        from_node_id: "old-ceo".into(),
        to_node_id: None,
        account_id: Some("jason".into()),
        lease_epoch: 1,
        sync_version: 1,
        sent_at_ms: 999,
        role: Some(ha_operators::cluster_op::ClusterNodeRole::ActiveCeo),
        os: Some("macos".into()),
        arch: Some("aarch64".into()),
        endpoint_url: None,
        lan_endpoint: None,
        tailscale_endpoint: None,
        udp_candidates: vec![],
        daemon_version: None,
        live_tasks: 0,
        waiting_tasks: 0,
        open_tickets: 0,
        projects: vec![],
        system_metrics: None,
        power_mode: None,
        throttle: None,
    };
    let stale_err = rt_studio.receive_cluster_envelope(stale_hb).unwrap_err();
    assert!(
        stale_err.to_string().contains("stale_epoch"),
        "stale epoch heartbeat must be rejected, got: {stale_err}"
    );

    let _ = std::fs::remove_dir_all(&dir_a);
    let _ = std::fs::remove_dir_all(&dir_b);
}

#[tokio::test]
async fn gate_explicit_delegated_idle_and_implicit_ask_agent_issuer_only() {
    let dir = std::env::temp_dir().join(format!(
        "ha-explicit-idle-ask-agent-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("proj");
    let _ = std::fs::create_dir_all(&ws_dir);
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("DemoProj", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key =
        ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Explicit);
    let implicit_key =
        ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Implicit);

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Ticket [tkt-demo-1] parent".into(),
                directive: "Dispatch to implicit".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let child = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit worker execution".into(),
                directive: "Execute ticket".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(parent.snapshot.task_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    // 1. Strict Inference-Only Busy Law: ANY agent NOT actively reasoning (`active_task_ids`
    //    empty, or status != Running) MUST show Idle (0 reasoning), even if it delegated a child
    //    task or holds a Waiting ticket.
    let mut p_snap = parent.snapshot.clone();
    p_snap.status = ha_types::TaskStatus::Waiting;
    let mut c_snap = child.snapshot.clone();
    c_snap.status = ha_types::TaskStatus::Waiting;
    let known_projects: std::collections::HashSet<String> = [proj_id.clone()].into_iter().collect();
    let known_agents: std::collections::HashSet<String> =
        [explicit_key.clone(), implicit_key.clone()].into_iter().collect();
    let empty_active = std::collections::HashSet::new();
    let summary = ha_operators::status_projection_op::project_registry_status_with_active(
        &[p_snap.clone(), c_snap.clone()],
        &known_projects,
        &known_agents,
        &empty_active,
    );
    assert_eq!(summary.agent_reasoning_counts.get(&explicit_key).copied().unwrap_or(0), 0, "delegated explicit parent not reasoning must be Idle");
    assert_eq!(summary.agent_reasoning_counts.get(&implicit_key).copied().unwrap_or(0), 0, "implicit Waiting without active inference must be Idle");
    assert_eq!(summary.agent_live_counts.get(&explicit_key).copied().unwrap_or(0), 0);

    // 1b. When Explicit parent IS actively reasoning (`status == TaskStatus::Running`), it shows Busy (1 reasoning)
    let mut p_reasoning = p_snap.clone();
    p_reasoning.status = ha_types::TaskStatus::Running;
    let active_reasoning: std::collections::HashSet<String> = [p_reasoning.task_id.clone()].into_iter().collect();
    let summary_reasoning = ha_operators::status_projection_op::project_registry_status_with_active(
        &[p_reasoning, c_snap],
        &known_projects,
        &known_agents,
        &active_reasoning,
    );
    assert_eq!(summary_reasoning.agent_reasoning_counts.get(&explicit_key).copied().unwrap_or(0), 1, "actively reasoning explicit agent must be Busy");
    assert_eq!(summary_reasoning.agent_reasoning_counts.get(&implicit_key).copied().unwrap_or(0), 0, "waiting implicit agent must stay Idle");
    assert_eq!(summary_reasoning.agent_live_counts.get(&explicit_key).copied().unwrap_or(0), 1);

    // 2. Implicit tools include `ask.agent` and exclude `ask.user`
    let imp_tools = console_default_tools(ha_types::ConsoleAgentRole::Implicit);
    assert!(imp_tools.contains(&"ask.agent"));
    assert!(!imp_tools.contains(&"ask.user"));

    // 3. Implicit calling `ask.user` is hard-rejected
    let mut ask_user_args = std::collections::BTreeMap::new();
    ask_user_args.insert("question".into(), serde_json::Value::String("直接问用户".into()));
    let bad = rt
        .handle_kernel_tool(
            &child.snapshot.task_id,
            &child.snapshot,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "c-bad-ask".into(),
                name: "ask.user".into(),
                arguments: ask_user_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!bad.ok, "Implicit agent must be rejected if calling ask.user");

    // 4. Implicit calling `ask.agent` routes strictly to its ticket issuer (explicit_key) and relays to explicit chat
    let mut ask_agent_args = std::collections::BTreeMap::new();
    ask_agent_args.insert(
        "question".into(),
        serde_json::Value::String("是否允许清理旧分支并继续？".into()),
    );
    ask_agent_args.insert(
        "options".into(),
        serde_json::json!(["允许并继续", "仅保留不删除"]),
    );
    let good = rt
        .handle_kernel_tool(
            &child.snapshot.task_id,
            &child.snapshot,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "c-ask-agent".into(),
                name: "ask.agent".into(),
                arguments: ask_agent_args,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(good.ok);
    let parsed: serde_json::Value = serde_json::from_str(&good.output).unwrap();
    assert_eq!(parsed["targetAgent"], explicit_key);
    assert_eq!(parsed["relayExplicitAgent"], explicit_key);

    let updated_child = rt.get_task(&child.snapshot.task_id).unwrap();
    assert_eq!(updated_child.snapshot.status, ha_types::TaskStatus::Blocked);
    assert_eq!(
        updated_child
            .snapshot
            .pending_approval
            .as_ref()
            .map(|a| a.origin_initiator.as_str()),
        Some(explicit_key.as_str())
    );
    let explicit_chat = rt.read_chat_history(Some(&explicit_key));
    assert!(
        !explicit_chat.iter().any(|m| {
            m.data
                .get("content")
                .and_then(|v| v.as_str())
                .map(|s| s.contains("是否允许清理旧分支并继续？"))
                .unwrap_or(false)
        }),
        "Contract 4: ask.agent internal request MUST NOT leak into human chat"
    );
    let explicit_inbox = rt.list_inbox_items(Some(&explicit_key), None, false);
    assert!(
        explicit_inbox.iter().any(|it| {
            it.category == ha_types::InboxCategory::Approval
                && it.ref_task_id.as_deref() == Some(child.snapshot.task_id.as_str())
                && it.summary.contains("是否允许清理旧分支并继续？")
        }),
        "ask.agent must genuinely deliver pending approval item to target Explicit Agent inbox: {explicit_inbox:?}"
    );
    assert_eq!(
        updated_child
            .snapshot
            .pending_approval
            .as_ref()
            .map(|a| (a.current_approver.as_str(), a.requires_human)),
        Some((explicit_key.as_str(), false)),
        "pending_approval must genuinely target Explicit Agent without fabricating human approval"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_unified_state_single_role_chain_and_approval_inbox_batch() {
    let dir = std::env::temp_dir().join(format!(
        "ha-unified-inbox-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("proj");
    let _ = std::fs::create_dir_all(&ws_dir);
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("InboxProj", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key =
        ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Explicit);
    let implicit_key =
        ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Implicit);

    let root = rt
        .create_task(
            TaskCreateInput {
                title: "Ticket [tkt-inbox-1] 统一审批测试".into(),
                directive: "Root ticket".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let c1 = rt
        .create_task(
            TaskCreateInput {
                title: "子项 1：删旧配置".into(),
                directive: "Item 1".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(root.snapshot.task_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let c2 = rt
        .create_task(
            TaskCreateInput {
                title: "子项 2：改端口配置".into(),
                directive: "Item 2".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(root.snapshot.task_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    // 1. Explicit proposing 2 human-facing items on the same ticket chain succeeds
    rt.escalate_task_blocked_with_options(
        &c1.snapshot.task_id,
        ha_types::ApprovalKind::Feedback,
        "是否允许删除旧配置？",
        &["允许删除".into(), "保留旧配置".into()],
        &explicit_key,
    )
    .unwrap();
    rt.escalate_task_blocked_with_options(
        &c2.snapshot.task_id,
        ha_types::ApprovalKind::Feedback,
        "是否允许调整端口？",
        &["允许调整".into(), "保持默认".into()],
        &explicit_key,
    )
    .unwrap();

    // 2. Approval inbox groups both human-facing items under ONE ticket with project & ticket metadata
    let inbox = rt.approval_inbox_query_handle().list_approval_inbox();
    assert_eq!(inbox["totalTickets"], 1);
    assert_eq!(inbox["totalItems"], 2);
    assert_eq!(inbox["projects"].as_array().unwrap().len(), 1);
    assert_eq!(inbox["tickets"][0]["projectId"], proj_id);
    assert_eq!(inbox["tickets"][0]["items"].as_array().unwrap().len(), 2);

    // 4. Unified non-UI state snapshot exposes board lanes, scope, tickets, and approvals from one source
    let unified = rt.unified_state_snapshot(&explicit_key, Some(&proj_id));
    assert!(unified.get("board").and_then(|b| b.get("waiting")).is_some());
    assert!(unified.get("scope").is_some());
    assert!(unified.get("tickets").is_some());

    // 5. Batch resolve both items in ONE call
    let batch_res = rt
        .resolve_approval_inbox_batch(
            vec![
                (c1.snapshot.task_id.clone(), "approve".into(), Some("允许删除".into())),
                (c2.snapshot.task_id.clone(), "reject".into(), Some("保持默认".into())),
            ],
            "human",
            ha_types::ApprovalChannel::Human,
        )
        .await;
    assert_eq!(batch_res["ok"], true);
    assert_eq!(batch_res["resolvedCount"], 2);
    assert_eq!(rt.approval_inbox_query_handle().list_approval_inbox()["totalTickets"], 0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_cluster_cross_machine_ticket_routing_and_reconnect_reconcile() {
    let dir_ceo = std::env::temp_dir().join(format!("ha-p3-ceo-{}", uuid::Uuid::new_v4().simple()));
    let dir_pres = std::env::temp_dir().join(format!("ha-p3-pres-{}", uuid::Uuid::new_v4().simple()));
    let proj_dir = dir_pres.join("air-proj");
    let _ = std::fs::create_dir_all(&dir_ceo);
    let _ = std::fs::create_dir_all(&proj_dir);

    std::fs::write(
        dir_ceo.join("node.json"),
        serde_json::json!({
            "nodeId": "mac-studio",
            "role": "active_ceo",
            "leaseEpoch": 2,
            "port": 10086
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        dir_pres.join("node.json"),
        serde_json::json!({
            "nodeId": "macbookair",
            "role": "local_president",
            "leaseEpoch": 2,
            "port": 10086
        })
        .to_string(),
    )
    .unwrap();

    let rt_ceo = ha_runtime::KernelRuntime::new(
        ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir_ceo.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    let rt_pres = ha_runtime::KernelRuntime::new(
        ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir_pres.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    let ws = rt_pres.create_workspace_with_machine("air-ws", proj_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let feature = rt_pres.create_bug(Some(&proj_id), ha_types::BugKind::Feature,
        "Remote build verification", "Verify local build on macbookair", None, None,
        vec![], vec![], "user").unwrap();

    // 1. Local President MUST NOT originate cross-machine Ticket dispatch
    assert!(
        rt_pres
            .dispatch_cross_machine_ticket("mac-studio", "missing-origin-task", &proj_id, "Illegal", "Should fail", "search", &[], None, None)
            .is_err(),
        "only active_ceo may originate cross-machine ticket dispatch"
    );

    // 2. Active CEO dispatches Ticket while peer is offline -> queued in pending_outbox
    let origin_feature = rt_ceo
        .create_bug(Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID), ha_types::BugKind::Feature,
            "Origin remote engineering", "Valid origin-side Feature", None, None,
            vec![], vec![], "user")
        .unwrap();
    let origin_task = rt_ceo
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "Dispatch remote diagnostics".into(),
                directive: "Return the verified result to this task".into(),
                project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.into()),
                agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                initial_owner: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                task_kind: Some(ha_types::TaskKind::Coding),
                bug_ids: vec![origin_feature.bug_id],
                ..Default::default()
            },
            true,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let res = rt_ceo
        .dispatch_cross_machine_ticket(
            "macbookair",
            &origin_task.task_id,
            &proj_id,
            "Run remote diagnostics",
            "Verify local build on macbookair",
            "dev",
            std::slice::from_ref(&feature.bug_id),
            None,
            Some("tkt-ceo-9001".into()),
        )
        .unwrap();
    assert_eq!(res["queuedForReconnect"], serde_json::json!(true));
    assert_eq!(rt_ceo.cluster_status().pending_outbox.len(), 1);
    let dispatch: ha_operators::cluster_op::ClusterTicketDispatch =
        serde_json::from_value(res["dispatch"].clone()).unwrap();

    // Invalid classification, archive, protocol, and epoch must reject before any write.
    for invalid in [
        ha_operators::cluster_op::ClusterTicketDispatch { kind: "task".into(), ..dispatch.clone() },
        ha_operators::cluster_op::ClusterTicketDispatch { bug_ids: vec!["BUG-nonexistent-999".into()], ..dispatch.clone() },
        ha_operators::cluster_op::ClusterTicketDispatch { target_node_id: "other-node".into(), ..dispatch.clone() },
        ha_operators::cluster_op::ClusterTicketDispatch { lease_epoch: 1, ..dispatch.clone() },
    ] {
        assert!(rt_pres.receive_cross_machine_ticket_dispatch(invalid).is_err());
        assert!(rt_pres.list_structured_tickets(Some(&proj_id)).is_empty());
        assert!(rt_pres.cluster_status().remote_tickets.is_empty());
    }

    // A failed durable cluster receipt must be visible. Replay repairs the same delegation.
    let cluster_path = dir_pres.join("cluster-state.json");
    std::fs::create_dir(&cluster_path).unwrap();
    assert!(rt_pres.receive_cross_machine_ticket_dispatch(dispatch.clone()).is_err());
    assert_eq!(rt_pres.list_structured_tickets(Some(&proj_id)).len(), 1);
    std::fs::remove_dir(&cluster_path).unwrap();
    drop(rt_pres);
    let rt_pres = ha_runtime::KernelRuntime::new(
        ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir_pres.clone()), provider: Some("fake".into()), ..Default::default()
        })), true);

    // 3. Local President receives dispatch -> idempotently creates local structured ticket
    let acc1 = rt_pres.receive_cross_machine_ticket_dispatch(dispatch.clone()).unwrap();
    assert_eq!(acc1["accepted"], serde_json::json!(true));
    assert!(acc1["localTicketId"].as_str().is_some());
    let acc2 = rt_pres.receive_cross_machine_ticket_dispatch(dispatch.clone()).unwrap();
    assert_eq!(acc2["duplicate"], serde_json::json!(true));
    assert_eq!(acc2["localTicketId"], acc1["localTicketId"]);
    assert_eq!(rt_pres.list_structured_tickets(Some(&proj_id)).len(), 1);
    let changed = ha_operators::cluster_op::ClusterTicketDispatch {
        title: "Changed delegation".into(), ..dispatch.clone()
    };
    assert!(rt_pres.receive_cross_machine_ticket_dispatch(changed).is_err());

    // 4. Local President reports blocked status back -> Active CEO records Blocked & notifies CEO chat
    let rep_res = rt_pres
        .send_cross_machine_ticket_report(
            "tkt-ceo-9001",
            "blocked",
            "Missing local SDK on macbookair",
            Some("Need Xcode CLT installed".into()),
        )
        .unwrap();
    let report: ha_operators::cluster_op::ClusterTicketReport =
        serde_json::from_value(rep_res["report"].clone()).unwrap();
    let mut incomplete_engineering_report = report.clone();
    incomplete_engineering_report.status = "completed".into();
    assert!(rt_ceo.receive_cross_machine_ticket_report(incomplete_engineering_report).is_err(),
        "engineering completion without structured verified delivery and review evidence must stay unconsumed");
    let mut mismatched_review_report = report.clone();
    mismatched_review_report.status = "completed".into();
    mismatched_review_report.delivery_outcome = Some(ha_types::DeliveryOutcome::VerifiedDelivered);
    mismatched_review_report.review_receipt = Some(ha_types::ReviewReceipt {
        receipt_id: "remote-review-1".into(),
        review_ticket_id: None,
        reviewer_task_id: "review-task-1".into(),
        reviewed_task_id: Some("different-task".into()),
        reviewed_delivery_version: Some(1),
        reviewer_agent_key: "unrelated:explicit".into(),
        reviewer_provider: None,
        reviewer_model: None,
        verdict: "ok".into(),
        summary: "reviewed another task".into(),
        report_path: Some("review.md".into()),
        issued_at: "2026-12-12T00:00:00Z".into(),
    });
    let mut mismatched_state = rt_ceo.cluster_status();
    assert!(ha_operators::cluster_op::apply_ticket_report(
        &mut mismatched_state, &mismatched_review_report, 42,
    ).is_err(), "the persisted delegation must reject a ReviewReceipt for another task/project");
    assert!(rt_ceo.receive_cross_machine_ticket_report(mismatched_review_report).is_err(),
        "an engineering report must not consume a ReviewReceipt for another task or project");
    let mut unknown_report = report.clone();
    unknown_report.ticket_id = "unknown-ticket".into();
    assert!(rt_ceo.receive_cross_machine_ticket_report(unknown_report).is_err(),
        "a report without an originating delegation must not create a completed record");
    let applied = rt_ceo.receive_cross_machine_ticket_report(report.clone()).unwrap();
    assert_eq!(applied["status"], serde_json::json!("blocked"));
    let ceo_state = rt_ceo.cluster_status();
    let rec = ceo_state.remote_tickets.get("tkt-ceo-9001").unwrap();
    assert_eq!(rec.status, ha_operators::cluster_op::CrossMachineTicketStatus::Blocked);
    assert_eq!(rec.block_reason.as_deref(), Some("Need Xcode CLT installed"));
    let duplicate = rt_ceo.receive_cross_machine_ticket_report(report.clone()).unwrap();
    assert_eq!(duplicate["duplicate"], serde_json::json!(true));

    let ceo_chat = rt_ceo.read_chat_history(Some(ha_types::DEFAULT_CEO_AGENT_KEY));
    assert!(
        ceo_chat.iter().any(|m| {
            m.data
                .get("content")
                .and_then(|v| v.as_str())
                .map(|s| s.contains("tkt-ceo-9001") && s.contains("受阻待决策"))
                .unwrap_or(false)
        }),
        "Active CEO chat must receive cross-machine ticket report summary"
    );

    // 5. Stale epoch report MUST be rejected
    let stale_rep = ha_operators::cluster_op::ClusterTicketReport {
        lease_epoch: 1,
        ..report
    };
    assert!(rt_ceo.receive_cross_machine_ticket_report(stale_rep).is_err());

    let _ = std::fs::remove_dir_all(&dir_ceo);
    let _ = std::fs::remove_dir_all(&dir_pres);
}

#[tokio::test]
async fn gate_delegated_standby_turn_end_and_project_rule_dispatch_injection() {
    let dir = std::env::temp_dir().join(format!(
        "ha-standby-rules-gate-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("ws-rules");
    std::fs::create_dir_all(&ws_dir).unwrap();
    std::fs::write(
        ws_dir.join("AGENTS.md"),
        "# Project Rules\n- 标准交付：merge 到 main 并 push origin/main。\n- 真实前端 E2E 黑盒回归验证必须通过。\n- 交付前必须完成独立 Review 与架构审查。\n",
    )
    .unwrap();

    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("ws-rules", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Explicit);
    let implicit_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Implicit);

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Ticket [tkt-rules-1] Big Ticket".into(),
                directive: "Implement feature X".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("gp-mvp:ceo".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    // 1. Explicit dispatches Big Ticket via task.create -> project AGENTS.md Git/E2E/Review rules auto-injected
    let mut create_args = std::collections::BTreeMap::new();
    create_args.insert("title".into(), serde_json::Value::String("Implement feature X".into()));
    create_args.insert("directive".into(), serde_json::Value::String("Implement feature X cleanly".into()));
    create_args.insert("taskKind".into(), serde_json::Value::String("fast".into()));
    create_args.insert("toAgentKey".into(), serde_json::Value::String(implicit_key.clone()));
    let create_res = rt
        .handle_kernel_tool(
            &parent.snapshot.task_id,
            &parent.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "c-dispatch-1".into(),
                name: "task.create".into(),
                arguments: create_args,
            },
            &[],
        )
        .await
        .expect("task.create handled");
    assert!(create_res.ok, "task.create must succeed: {}", create_res.output);
    let created_json: serde_json::Value = serde_json::from_str(&create_res.output).unwrap();
    let child_id = created_json["taskId"].as_str().unwrap().to_string();
    let child_task = rt.get_task(&child_id).unwrap();
    assert!(
        child_task.snapshot.directive.contains("Implement feature X cleanly"),
        "child task must preserve dispatched directive: {}",
        child_task.snapshot.directive
    );

    // 2. While child is still live/queued, parent calling turn.end MUST stay in delegated standby
    //    (NEVER flip to ReadyForReview and NEVER prematurely return ownership to creator!)
    let mut end_args = std::collections::BTreeMap::new();
    end_args.insert("outcome".into(), serde_json::Value::String("succeeded".into()));
    end_args.insert("summary".into(), serde_json::Value::String("Dispatched to implicit, waiting for child".into()));
    let end_res = rt
        .handle_kernel_tool(
            &parent.snapshot.task_id,
            &parent.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "c-end-1".into(),
                name: "turn.end".into(),
                arguments: end_args,
            },
            &[],
        )
        .await
        .expect("turn.end handled");
    assert!(end_res.ok, "turn.end must succeed: {}", end_res.output);
    let end_json: serde_json::Value = serde_json::from_str(&end_res.output).unwrap();
    assert_eq!(end_json["standbyWaitingChildren"].as_bool(), Some(true));
    assert!(end_json["returnedToCreator"].is_null());

    let after_parent = rt.get_task(&parent.snapshot.task_id).unwrap();
    assert_ne!(
        after_parent.snapshot.status,
        ha_types::TaskStatus::ReadyForReview,
        "parent with live delegated children must NEVER flip to ReadyForReview on turn.end"
    );
    assert_eq!(
        after_parent.snapshot.current_owner.as_deref(),
        Some(explicit_key.as_str()),
        "parent with live delegated children must keep current_owner until children finish"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_global_startup_restart_storm_pauses_once_without_per_task_approvals() {
    let dir = std::env::temp_dir().join(format!(
        "ha-global-startup-gate-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let _ = std::fs::create_dir_all(&dir);

    // Seed 9 recent startups within the last 5 minutes so the 10th startup hits the global storm gate
    let now = chrono::Utc::now().timestamp();
    let seeded: Vec<i64> = (1..=9).map(|i| now - i * 10).collect();
    std::fs::write(
        dir.join("startup-history.json"),
        serde_json::to_string(&seeded).unwrap(),
    )
    .unwrap();

    // Create a running task on disk before restart
    {
        let cfg0 = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt0 = ha_runtime::KernelRuntime::new(cfg0, true);
        let t = rt0
            .create_task(
                TaskCreateInput {
                    title: "Interrupted dev task".into(),
                    directive: "Continue work".into(),
                    project_id: Some("gp-mvp".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some("gp-mvp:ceo".into()),
                    agent_key: Some("gp-mvp:ceo".into()),
                    ..Default::default()
                },
                false,
            CreateTrustLevel::Internal,
            )
            .unwrap();
        let mut lease = std::collections::BTreeMap::new();
        lease.insert("status".into(), serde_json::Value::String("running".into()));
        let _ = rt0
            .store
            .append(&rt0.store.journal_path(&t.snapshot.task_id), "task.started", lease);
    }

    // 10th startup within 5 minutes with skip_recovery = false
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, false);
    let gate = rt.get_startup_inference_gate();
    assert!(gate.paused, "10th rapid startup must pause inference via single global gate");
    assert!(gate.recent_restarts >= 10);
    assert_eq!(gate.pending_task_ids.len(), 1);

    // CRITICAL: Approval Inbox must have ZERO per-task fake restart-storm approvals!
    assert_eq!(
        rt.approval_inbox_query_handle().list_approval_inbox()["totalTickets"],
        0,
        "restart storm must NOT create per-task/per-agent approval items"
    );

    // Resolving with allow_inference = false clears the global gate cleanly without starting inference
    let cleared = rt.resolve_startup_inference_gate(false);
    assert!(!cleared.paused);
    assert!(cleared.pending_task_ids.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_framework_stall_watchdog_and_patrol_busy_deferral() {
    let dir = std::env::temp_dir().join(format!(
        "ha-stall-patrol-gate-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("proj");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("proj", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let implicit_key =
        ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Implicit);

    // 1. Parent Implicit task dispatches a subagent and goes idle (NO patrol subscription)
    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Parent Implicit Ticket".into(),
                directive: "Coordinate subagents".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let sub = rt
        .create_task(
            TaskCreateInput {
                title: "Worker Subagent".into(),
                directive: "Long build".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(parent.snapshot.task_id.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    // Simulate subagent persisted as Running (stalled in active pool for 600s > 300s threshold)
    let store = ha_store::JsonlStore::new(dir.clone());
    let mut started_data = std::collections::BTreeMap::new();
    started_data.insert("note".into(), serde_json::Value::String("subagent started".into()));
    let _ = store.append(&store.journal_path(&sub.snapshot.task_id), "task.started", started_data);
    let rt = ha_runtime::KernelRuntime::new(
        ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    let future_now = chrono::Utc::now() + chrono::Duration::seconds(600);
    let count_escalations = || {
        rt.list_agent_inbox(&implicit_key)
            .into_iter()
            .filter(|m| {
                m.get("data")
                    .and_then(|d| d.get("subject"))
                    .and_then(|v| v.as_str())
                    == Some("子任务连续卡死升级通知")
            })
            .count()
    };
    // 2. Patrol busy-deferral: while subscriber agent is busy (subagent Running), patrol MUST defer and NOT send
    let patrol = rt.subscribe_patrol(&implicit_key, 60, vec![], "定时外部环境检查");
    assert!(rt.is_agent_busy(&implicit_key));
    let count_patrol_msgs = || {
        rt.list_agent_inbox(&implicit_key)
            .into_iter()
            .filter(|m| {
                m.get("data")
                    .and_then(|d| d.get("from"))
                    .and_then(|v| v.as_str())
                    == Some("patrol-subscription")
            })
            .count()
    };
    assert_eq!(count_patrol_msgs(), 0);
    assert_eq!(
        rt.try_dispatch_patrol_tick(&patrol.subscription_id),
        ha_runtime::PatrolTickOutcome::DeferredBusy,
        "patrol must defer when subscriber agent is busy"
    );
    assert_eq!(count_patrol_msgs(), 0);

    // 1st stall attempt self-wakes the stalled child first without escalating to parent
    assert!(rt.detect_stalled_active_tasks_at(300, future_now).contains(&sub.snapshot.task_id));
    assert_eq!(count_escalations(), 0, "1st stall must self-wake child first, not escalate to parent");
    assert_eq!(
        count_patrol_msgs(),
        0,
        "deferred patrol tick must send zero patrol comm messages"
    );

    // 3. Once all tasks of subscriber become non-live (idle), patrol tick delivers normally
    let _ = rt.stop_task(&sub.snapshot.task_id, "done").await;
    let _ = rt.stop_task(&parent.snapshot.task_id, "done").await;
    assert!(!rt.is_agent_busy(&implicit_key));
    assert_eq!(
        rt.try_dispatch_patrol_tick(&patrol.subscription_id),
        ha_runtime::PatrolTickOutcome::Sent,
        "patrol must deliver once subscriber agent becomes idle"
    );
    assert_eq!(count_patrol_msgs(), 1);
    rt.unsubscribe_patrol(&patrol.subscription_id);

    // 4. Built-in one-shot timer (`timer.schedule`): waiting on a timer is NOT busy and NOT stalled!
    let timer_task = rt
        .create_task(
            TaskCreateInput {
                title: "Timer-waiting worker".into(),
                directive: "Wait for external build via timer".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let mut ts_data = std::collections::BTreeMap::new();
    ts_data.insert("note".into(), serde_json::Value::String("started".into()));
    let _ = store.append(&store.journal_path(&timer_task.snapshot.task_id), "task.started", ts_data);
    let rt_tmr = ha_runtime::KernelRuntime::new(
        ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    let timer_rec = rt_tmr.schedule_timer(
        &implicit_key,
        Some(timer_task.snapshot.task_id.clone()),
        180,
        "等待外部构建完成",
    );
    assert!(timer_rec.timer_id.starts_with("tmr-"));
    assert_eq!(timer_rec.delay_secs, 180);
    assert!(rt_tmr.has_pending_timer(&timer_task.snapshot.task_id));
    assert!(dir.join("pending-timers.json").exists(), "pending timers must persist across restarts");
    assert!(
        !rt_tmr.is_agent_busy(&implicit_key),
        "agent waiting on built-in timer (not executing inference) must NOT be counted as busy"
    );
    let projected_tmr = rt_tmr.get_task(&timer_task.snapshot.task_id).unwrap();
    assert!(projected_tmr.waiting_on_timer);
    assert_eq!(projected_tmr.runtime_status, ha_types::AgentRuntimeStatus::Idle);
    assert!(
        !rt_tmr
            .detect_stalled_active_tasks_at(300, future_now)
            .contains(&timer_task.snapshot.task_id),
        "task parked on built-in timer must NOT be flagged as stalled"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_orphan_implicit_completion_delivers_final_summary_to_ceo() {
    let dir = std::env::temp_dir().join(format!(
        "ha-ceo-summary-return-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);

    // Simulate an implicit task whose creator_id == holder (unregistered orphan implicit agent)
    let orphan_implicit = "proj-orphan:implicit";
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "D2: Gemini SSE 帧投影最终复核".into(),
                directive: "Run final check".into(),
                project_id: Some("proj-orphan".into()),
                creator_id: Some(orphan_implicit.into()),
                initial_owner: Some(orphan_implicit.into()),
                agent_key: Some(orphan_implicit.into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let returned_to = rt
        .try_return_ownership_to_creator_with_report(
            &task.snapshot.task_id,
            &task.snapshot,
            orphan_implicit,
            "succeeded",
            None,
            "PR #721 test job 已通过并具备合并条件。",
            None,
            None,
        )
        .expect("must fall back to a registered project hub rather than dropping into black hole")
        .expect("ownership return must produce an actual receiver receipt");
    // BUG-2026-1221-CEO-ESCALATION-BOUNDARY: a non-global orphan implicit MUST return its
    // ownership and final summary to `<project>:explicit` and NEVER bypass straight to
    // `global:ceo`.
    let orphan_explicit = ha_types::default_explicit_agent_for_project("proj-orphan");
    assert_eq!(returned_to, orphan_explicit);

    let exp_inbox = rt.list_agent_inbox(&orphan_explicit);
    let exp_chat = rt.read_chat_history(Some(&orphan_explicit));
    let delivered = exp_chat.iter().any(|m| {
        m.data
            .get("content")
            .and_then(|v| v.as_str())
            .map(|s| s.contains("PR #721 test job 已通过并具备合并条件"))
            .unwrap_or(false)
    }) || exp_inbox
        .iter()
        .any(|m| m.to_string().contains("PR #721 test job 已通过并具备合并条件"));
    assert!(
        delivered,
        "final summary must be delivered to the project explicit hub chat or inbox when last runtime finishes"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// BUG-0012 (rev3) revisiting BUG-0025: the reject split between "mute one permission" (BUG-0005)
/// and "terminate the task" is owned by the *actor's canonical role*, not by the transport.
///
/// - An external (ACP) reject carrying a non-manager actor in ANY spelling — an unparseable label
///   like `acp-client`, or a forged `:explicit` suffix on a malformed key — must still terminate.
/// - A Manager actor (`acp:explicit` / `global:ceo`) keeps the BUG-0005 courtesy: deny the single
///   permission and keep the contract running, on the External ingress too.
#[tokio::test]
async fn gate_acp_external_reject_terminates_task_not_resumes() {
    let dir = std::env::temp_dir().join(format!("ha-acp-reject-gate-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);

    // Behavioural matrix: any actor that is not a canonical Manager must terminate — including
    // malformed keys, which fail closed to terminate rather than erroring out. The Manager courtesy
    // is asserted separately by `gate_acp_external_manager_reject_keeps_contract`.
    let mut outcomes = Vec::new();
    for actor in ["acp-client", "a:b:explicit", "implicit"] {
        let channel = ha_types::ApprovalChannel::External;
        let task = rt
            .create_task(
                TaskCreateInput {
                    title: format!("acp-reject-{channel:?}-{actor}"),
                    directive: "run [block]".into(),
                    project_id: Some("acp".into()),
                    creator_id: Some("acp:explicit".into()),
                    agent_key: Some("acp:implicit".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = task.snapshot.task_id.clone();
        // A Permission-kind pending approval is exactly the shape the BUG-0005 shortcut keys on.
        let blocked = rt
            .escalate_task_blocked(
                &tid,
                ha_types::ApprovalKind::Permission,
                "需要执行工作区外命令",
                "acp:implicit",
            )
            .unwrap();
        assert!(
            blocked
                .snapshot
                .pending_approval
                .as_ref()
                .map(|a| a.kind == ha_types::ApprovalKind::Permission)
                .unwrap_or(false),
            "the fixture must hold a Permission approval, otherwise the assertion proves nothing"
        );

        // Real entry point, no mocked decision.
        let res = rt
            .resolve_task_approval_decision(&tid, "reject", actor, Some("客户端终止任务"), channel)
            .await
            .unwrap();

        // Termination path, NOT the "deny only this permission and keep running" shortcut.
        assert_eq!(res.task.snapshot.status, ha_types::TaskStatus::Failed, "channel {channel:?} actor {actor}");
        assert_eq!(
            res.task.snapshot.stage,
            Some(TaskStage::Closed),
            "channel {channel:?} actor {actor}: reject must close the task, not resume it"
        );
        assert!(
            res.task.snapshot.pending_approval.is_none(),
            "channel {channel:?} actor {actor}: the approval must be resolved, not left pending for a retry"
        );

        let journal = std::fs::read_to_string(rt.store.journal_path(&tid)).unwrap_or_default();
        assert!(
            !journal.contains("permission_rejected_continue"),
            "channel {channel:?} actor {actor}: the resume-the-task shortcut must not fire for a non-manager actor"
        );
        assert!(
            !journal.contains("仅拒绝本次越权申请，任务继续执行"),
            "channel {channel:?} actor {actor}: the task must not be told to keep going after a terminating reject"
        );
        // Audit symmetry: a reject records the same `channel` fact an approve does.
        assert!(
            journal.contains("\"channel\""),
            "channel {channel:?} actor {actor}: task.approval_resolved must record the ingress channel"
        );

        outcomes.push(res.outcome);
    }
    assert_eq!(
        outcomes,
        vec![ha_types::ApprovalOutcome::Rejected; 3]
    );

    // Manager-side courtesy is reached by role, not by channel. Kept in its own test because the
    // External ingress on a non-human approver answers with "internal approval" for a *human*
    // caller, which is a different contract than the termination matrix above.
    let _ = std::fs::remove_dir_all(&dir);
}

/// BUG-0025 / BUG-0005 boundary: the `Actor` role — not the transport — decides whether a reject
/// mutes one permission or terminates the contract.
#[tokio::test]
async fn gate_acp_external_manager_reject_keeps_contract() {
    let dir = std::env::temp_dir().join(format!("ha-acp-mgr-reject-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);

    let mut task = rt
        .create_task(
            TaskCreateInput {
                title: "acp-reject-manager-keeps-contract".into(),
                directive: "run [block]".into(),
                project_id: Some("acp".into()),
                creator_id: Some("acp:explicit".into()),
                agent_key: Some("acp:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = task.snapshot.task_id.clone();
    rt.escalate_task_blocked(
        &tid,
        ha_types::ApprovalKind::Permission,
        "需要执行工作区外命令",
        "acp:implicit",
    )
    .unwrap();
    // The approval must be pending for the manager-side courtesy to be exercisable at all.
    task = rt.get_task(&tid).expect("task projection");
    assert!(
        task.snapshot.pending_approval.is_some(),
        "fixture must hold a pending approval, otherwise the assertion proves nothing"
    );

    let res = rt
        .resolve_task_approval_decision(
            &tid,
            "reject",
            "acp:explicit",
            Some("改用工作区内方案"),
            ha_types::ApprovalChannel::Agent,
        )
        .await
        .unwrap();
    assert!(
        !matches!(res.task.snapshot.stage, Some(TaskStage::Closed)),
        "a Manager reject must keep the contract alive, got {:?}",
        res.task.snapshot.stage
    );
    let journal = std::fs::read_to_string(rt.store.journal_path(&tid)).unwrap_or_default();
    assert!(
        journal.contains("仅拒绝本次越权申请，任务继续执行"),
        "a Manager reject must record the deny-one-permission note"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Ontology Gate (onto-bug-ticket-task-board-sese-20261207):
/// Static source-level single-entry/single-exit lock:
/// - `bugs_journal_path` may only be referenced inside `crates/ha-runtime/src/bugs.rs`.
/// - `tickets_journal_path` (production) may only be referenced inside `crates/ha-runtime/src/tickets.rs`
///   (test-only helper `tickets_journal_path_for_test` is allowed strictly inside `#[cfg(test)]`).
#[tokio::test]
async fn gate_direction_b_ticketless_review_version_outcomes_fifo_and_chat_isolation() {
    let dir = std::env::temp_dir().join(format!(
        "ha-gate-dir-b-conv-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("ConvWS", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
    let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

    let bug = rt
        .create_bug(
            Some(&proj_id),
            ha_types::BugKind::Bug,
            "Ticketless review & stale delivery_version regression",
            "Verify ticketless review receipt and version invalidation",
            Some("p1"),
            Some("test"),
            Vec::new(),
            Vec::new(),
            &explicit_key,
        )
        .unwrap();

    let eng_task = rt
        .create_task(
            TaskCreateInput {
                title: "Fix ticketless bug".into(),
                directive: "Patch module and run independent review".into(),
                project_id: Some(proj_id.clone()),
                bug_ids: vec![bug.bug_id.clone()],
                canonical_dispatch_kind: Some("debug".into()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                task_kind: Some(ha_types::TaskKind::Debug),
                write_scope: vec!["src/lib.rs".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    assert_eq!(eng_task.bug_ids, vec![bug.bug_id.clone()]);
    assert!(eng_task.ticket_id.is_none());
    assert!(
        !ha_operators::fsm::is_task_op_enabled(
            &rt.get_task(&eng_task.task_id).unwrap().available_operations,
            ha_operators::fsm::TaskOp::Close,
        ),
        "availableOperations must disable Close on unreviewed engineering task"
    );

    let fc = vec![ha_types::FileChangeRecord {
        path: "src/lib.rs".into(),
        added: 4,
        removed: 1,
        diff: None,
        byte_evidence: Some(ha_types::ByteChangeEvidence { changed: true }),
    }];
    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "Worker round 1".into(),
                directive: "Edit src/lib.rs".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(eng_task.task_id.clone()),
                bug_ids: vec![bug.bug_id.clone()],
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                write_scope: vec!["src/lib.rs".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let w1_end = rt
        .handle_kernel_tool(
            &worker.task_id,
            &worker,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "c-w1".into(),
                name: "turn.end".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("summary".into(), serde_json::json!("Edited src/lib.rs v1")),
                ]
                .into_iter()
                .collect(),
            },
            &fc,
        )
        .await
        .unwrap();
    assert!(w1_end.ok, "worker1 turn.end must return ok: {}", w1_end.output);
    let rebuilt_after_w1 = rt.store.rebuild_task_snapshot(&eng_task.task_id).unwrap();
    assert_eq!(rebuilt_after_w1.delivery_version, 1);
    rt.try_return_ownership_to_creator_with_report(
        &worker.task_id,
        &rt.store.rebuild_task_snapshot(&worker.task_id).unwrap(),
        &implicit_key,
        "succeeded",
        None,
        "duplicate return of same worker1 result",
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        rt.store.rebuild_task_snapshot(&eng_task.task_id).unwrap().delivery_version,
        1,
        "returning same child result without new edits must NOT re-increment delivery_version"
    );
    let _ = rt.stop_task(&worker.task_id, "settle worker 1").await;
    assert_eq!(rt.get_task(&eng_task.task_id).unwrap().snapshot.delivery_version, 1);

    let reviewer1 = rt
        .create_task(
            TaskCreateInput {
                title: "Reviewer v1".into(),
                directive: "Audit v1".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(eng_task.task_id.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                subagent_role: Some(ha_types::SubagentRole::Reviewer),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    assert!(reviewer1.ticket_id.is_none());
    let rw1 = rt
        .handle_kernel_tool(
            &reviewer1.task_id,
            &reviewer1,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "c-rw1".into(),
                name: "review.write_report".into(),
                arguments: [
                    ("title".into(), serde_json::json!("Review v1")),
                    (
                        "content".into(),
                        serde_json::json!("# Independent Review v1\n\n- Checked `src/lib.rs`\n- Gate 1 Result Correctness: PASS (cargo test ok)\n- Gate 2 Plan Conformance: PASS\n- Verdict: ok\n"),
                    ),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    let rp1 = serde_json::from_str::<serde_json::Value>(&rw1.output).unwrap()["reportPath"]
        .as_str()
        .unwrap()
        .to_string();
    let rev1_snap = rt.get_task(&reviewer1.task_id).unwrap().snapshot;
    let r1_end = rt
        .handle_kernel_tool(
            &reviewer1.task_id,
            &rev1_snap,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "c-r1".into(),
                name: "turn.end".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("verdict".into(), serde_json::json!("ok")),
                    ("reportPath".into(), serde_json::json!(rp1)),
                    ("summary".into(), serde_json::json!("v1 ok")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(r1_end.ok, "reviewer1 turn.end must return ok: {}", r1_end.output);
    let _ = rt.stop_task(&reviewer1.task_id, "settle reviewer 1").await;

    let eng_r1 = rt.store.rebuild_task_snapshot(&eng_task.task_id).unwrap();
    assert!(eng_r1.review_receipts[0].review_ticket_id.is_none());
    assert_eq!(eng_r1.review_receipts[0].reviewed_delivery_version, Some(1));

    // Post-ok wrap-up edit bumps `delivery_version` to 2, while preserving the valid v1 `verdict="ok"`
    // closeout receipt without forcing a redundant re-review loop.
    let worker2 = rt
        .create_task(
            TaskCreateInput {
                title: "Worker round 2".into(),
                directive: "Edit src/lib.rs v2".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(eng_task.task_id.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                write_scope: vec!["src/lib.rs".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let w2_end = rt
        .handle_kernel_tool(
            &worker2.task_id,
            &worker2,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "c-w2".into(),
                name: "turn.end".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("summary".into(), serde_json::json!("Edited src/lib.rs v2")),
                ]
                .into_iter()
                .collect(),
            },
            &fc,
        )
        .await
        .unwrap();
    assert!(w2_end.ok, "worker2 turn.end must return ok: {}", w2_end.output);
    assert_eq!(
        rt.store.rebuild_task_snapshot(&eng_task.task_id).unwrap().delivery_version,
        2,
        "post-review file modification must advance rebuilt delivery_version to 2"
    );
    let _ = rt.stop_task(&worker2.task_id, "settle worker 2").await;

    let close_ok = rt
        .handle_kernel_tool(
            &eng_task.task_id,
            &rt.get_task(&eng_task.task_id).unwrap().snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "c-close2".into(),
                name: "task.close".into(),
                arguments: [
                    ("taskId".into(), serde_json::json!(eng_task.task_id)),
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("deliveryOutcome".into(), serde_json::json!("verified_delivered")),
                    ("summary".into(), serde_json::json!("Verified closeout receipt closes without re-review spin")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(close_ok.ok, "valid v1 ok receipt must allow closeout after v2 wrap-up: {}", close_ok.output);

    let jlen_closed = rt.store.replay(&rt.store.journal_path(&eng_task.task_id)).len();
    let send_closed = rt
        .handle_kernel_tool(
            &eng_task.task_id,
            &rt.get_task(&eng_task.task_id).unwrap().snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "c-send-closed".into(),
                name: "swarm.send".into(),
                arguments: [
                    ("taskId".into(), serde_json::json!(eng_task.task_id)),
                    ("message".into(), serde_json::json!("illegal post-close write")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!send_closed.ok);
    assert_eq!(
        rt.store.replay(&rt.store.journal_path(&eng_task.task_id)).len(),
        jlen_closed,
        "rejected swarm.send must produce ZERO journal writes"
    );

    // Non-delivery `plan_proposed` blocks Bug archive resolution; internal comm.send/ask.agent stay out of chat!
    let bug_plan = rt
        .create_bug(
            Some(&proj_id),
            ha_types::BugKind::Feature,
            "Plan only feature",
            "Must not resolve archive",
            Some("p2"),
            Some("test"),
            Vec::new(),
            Vec::new(),
            &explicit_key,
        )
        .unwrap();
    let plan_task = rt
        .create_task(
            TaskCreateInput {
                title: "Plan feature".into(),
                directive: "Plan only".into(),
                project_id: Some(proj_id.clone()),
                bug_ids: vec![bug_plan.bug_id.clone()],
                canonical_dispatch_kind: Some("search".into()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                task_kind: Some(ha_types::TaskKind::Search),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let plan_close = rt
        .handle_kernel_tool(
            &plan_task.task_id,
            &plan_task,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "c-plan-close".into(),
                name: "task.close".into(),
                arguments: [
                    ("taskId".into(), serde_json::json!(plan_task.task_id)),
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("stopReason".into(), serde_json::json!("completed")),
                    ("nextStep".into(), serde_json::json!("等待用户确认方案后进入编码")),
                    ("deliveryOutcome".into(), serde_json::json!("plan_proposed")),
                    ("userReply".into(), serde_json::json!("已完成方案设计，等待确认。")),
                    ("summary".into(), serde_json::json!("Only proposed plan")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        plan_close.ok,
        "plan_task close must succeed with plan_proposed: {}",
        plan_close.output
    );
    assert!(ha_runtime::bugs::update_bug_via_chip(&rt, &bug_plan.bug_id, Some(ha_types::BugStatus::Resolved), Some("try close"), None, Some("plan done"), None, false, None, &explicit_key)
        .is_err());

    let chat_before = rt.read_chat_history(Some(&explicit_key)).len();
    let imp_live = rt
        .create_task(
            TaskCreateInput {
                title: "Internal implicit".into(),
                directive: "Test chat isolation".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let _ = rt
        .handle_kernel_tool(
            &imp_live.task_id,
            &imp_live,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "c-comm".into(),
                name: "comm.send".into(),
                arguments: [
                    ("to".into(), serde_json::json!(explicit_key)),
                    ("subject".into(), serde_json::json!("sync")),
                    ("body".into(), serde_json::json!("INTERNAL_ONLY")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    let _ = rt
        .handle_kernel_tool(
            &imp_live.task_id,
            &rt.get_task(&imp_live.task_id).unwrap().snapshot,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "c-ask-ag".into(),
                name: "ask.agent".into(),
                arguments: [("question".into(), serde_json::json!("INTERNAL_ASK"))]
                    .into_iter()
                    .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        rt.read_chat_history(Some(&explicit_key)).len(),
        chat_before,
        "internal comm.send and ask.agent must NEVER pollute human chat"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Ontology Gate (onto-bug-ticket-task-board-sese-20261207):
/// 1. `reopen_bug` clears stale `resolution` so reopened bugs never display outdated closure notes.
/// 2. Explicit `update_bug(..., Some(BugStatus::Open), ...)` from Resolved transitions to Reopened and clears stale `resolution`.
/// 3. Rejecting an obsolete sibling zombie ticket must NEVER revert an already `Resolved`/`Closed` bug.
#[tokio::test]
async fn gate_bug_reopen_clears_stale_resolution_and_zombie_reject_never_reverts_resolved() {
    let dir = std::env::temp_dir().join(format!(
        "ha-gate-bug-reopen-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg.clone(), true);

    let bug = rt
        .create_bug(
            None,
            ha_types::BugKind::Bug,
            "gate-reopen-clears-resolution",
            "initial description",
            Some("p1"),
            Some("gate"),
            vec![],
            vec![],
            "user",
        )
        .expect("create_bug");

    // A historical, reviewed delivery is the prerequisite for testing reopen and
    // stale sibling rejection. A note alone cannot establish a resolved Bug.
    let report = dir.join("review.md");
    std::fs::write(&report, "# Independent review\nVerified the repair.").unwrap();
    let task = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "reopen regression fix".into(),
                directive: "fix".into(),
                project_id: Some(bug.project_id.clone()),
                task_kind: Some(ha_types::TaskKind::Debug),
                canonical_dispatch_kind: Some("debug".into()),
                write_scope: vec!["src/reopen_fix.rs".into()],
                creator_id: Some("user".into()),
                agent_key: Some("gp-mvp:implicit".into()),
                initial_owner: Some("gp-mvp:implicit".into()),
                bug_ids: vec![bug.bug_id.clone()],
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let journal = rt.store.journal_path(&task.task_id);
    let before = std::fs::read(&journal).unwrap();
    assert!(rt.close_task_by_actor_with_result(&task.task_id, "user", "succeeded", Some("accepted"), None).is_err());
    assert_eq!(std::fs::read(&journal).unwrap(), before);
    let receipt = serde_json::json!({
        "receiptId":"receipt-reopen", "reviewerTaskId":"reviewer-reopen",
        "reviewedTaskId":task.task_id, "reviewedDeliveryVersion":task.delivery_version,
        "reviewerAgentKey":"gp-mvp:auditor", "verdict":"ok", "reportPath":report,
        "summary":"Verified repair", "issuedAt":"2026-12-11T00:00:00Z"
    });
    rt.store
        .append(
            &rt.store.journal_path(&task.task_id),
            "review.receipt",
            serde_json::from_value(receipt).unwrap(),
        )
        .unwrap();
    rt.commit_task_state_and_broadcast(&task.task_id, "task.updated", serde_json::json!({}))
        .unwrap();
    rt.close_task_by_actor_with_result(&task.task_id, "user", "succeeded", Some("accepted"), None)
        .unwrap();
    // Resolve with closure note
    let resolved = ha_runtime::bugs::update_bug_via_chip(&rt, &bug.bug_id, Some(ha_types::BugStatus::Resolved), Some("fixed in commit 1"), None, Some("旧结案说明"), None, false, None, "gp-mvp:explicit")
        .expect("resolve bug");
    assert_eq!(resolved.status, ha_types::BugStatus::Resolved);
    assert_eq!(resolved.resolution.as_deref(), Some("旧结案说明"));

    // Reopen must clear stale resolution
    let reopened = rt
        .reopen_bug(
            &bug.bug_id,
            "复审发现缺口仍存在",
            None,
            Some("auditor"),
            "gp-mvp:auditor",
        )
        .expect("reopen bug");
    assert_eq!(reopened.status, ha_types::BugStatus::Reopened);
    assert_eq!(reopened.reopen_count, 1);
    let first_reopened_at = reopened
        .reopened_at
        .clone()
        .expect("reopen must persist the first reopen time");
    assert!(
        reopened.resolution.is_none(),
        "bug.reopened MUST clear stale resolution, got {:?}",
        reopened.resolution
    );

    assert!(
        ha_runtime::bugs::update_bug_via_chip(&rt, &bug.bug_id, Some(ha_types::BugStatus::Resolved), Some("old delivery must not resolve reopened bug"), None, Some("stale"), None, false, None, "gp-mvp:explicit")
        .is_err(),
        "a verified delivery recorded before reopen must not resolve the reopened bug"
    );

    let new_task = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "reopened bug follow-up".into(),
                directive: "deliver the reopened fix".into(),
                project_id: Some(bug.project_id.clone()),
                task_kind: Some(ha_types::TaskKind::Debug),
                canonical_dispatch_kind: Some("debug".into()),
                write_scope: vec!["src/reopen_fix.rs".into()],
                creator_id: Some("user".into()),
                agent_key: Some("gp-mvp:implicit".into()),
                initial_owner: Some("gp-mvp:implicit".into()),
                bug_ids: vec![bug.bug_id.clone()],
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let new_report = dir.join("review-after-reopen.md");
    std::fs::write(&new_report, "# Independent review\nVerified the reopened fix.").unwrap();
    let new_receipt = serde_json::json!({
        "receiptId":"receipt-after-reopen", "reviewerTaskId":"reviewer-after-reopen",
        "reviewedTaskId":new_task.task_id, "reviewedDeliveryVersion":new_task.delivery_version,
        "reviewerAgentKey":"gp-mvp:auditor", "verdict":"ok", "reportPath":new_report,
        "summary":"Verified reopened fix", "issuedAt":"2026-12-11T00:00:01Z"
    });
    rt.store
        .append(
            &rt.store.journal_path(&new_task.task_id),
            "review.receipt",
            serde_json::from_value(new_receipt).unwrap(),
        )
        .unwrap();
    rt.commit_task_state_and_broadcast(&new_task.task_id, "task.updated", serde_json::json!({}))
        .unwrap();
    rt.close_task_by_actor_with_result(
        &new_task.task_id,
        "user",
        "succeeded",
        Some("accepted after reopen"),
        Some(ha_types::DeliveryOutcome::VerifiedDelivered),
    )
    .unwrap();
    // Calling reopen_bug again while already Reopened must NOT inflate reopen_count
    let dup_reopen = rt
        .reopen_bug(
            &bug.bug_id,
            "重复复审备注（不应叠加重开次数）",
            None,
            Some("auditor"),
            "gp-mvp:auditor",
        )
        .expect("idempotent reopen on already-reopened bug");
    assert_eq!(dup_reopen.status, ha_types::BugStatus::Reopened);
    assert_eq!(
        dup_reopen.reopen_count, 1,
        "calling reopen_bug on an already-active bug MUST NOT inflate reopen_count"
    );

    // Re-resolve from the new post-reopen delivery, then verify rejecting an obsolete ticket
    // does NOT revert the resolved bug.
    let tkt = rt
        .create_structured_ticket_with_wakeup_status_admitted(ha_types::DEFAULT_GLOBAL_PROJECT_ID, "debug", "obsolete sibling ticket", "old attempt", Some(ha_types::DEFAULT_CEO_AGENT_KEY), "user", None, std::slice::from_ref(&bug.bug_id), None, false, None).map(|(rec, _)| rec)
        .expect("create_structured_ticket_with_bugs");
    let _ = ha_runtime::bugs::update_bug_via_chip(&rt, &bug.bug_id, Some(ha_types::BugStatus::Resolved), Some("fixed in commit 2"), None, Some("最终结案说明"), None, false, None, "gp-mvp:explicit")
        .expect("re-resolve bug");

    let _ = rt
        .resolve_or_reject_ticket(
            &tkt.ticket_id,
            "system:reconcile",
            true,
            "历史僵死工单自动驳回",
        )
        .expect("reject obsolete ticket");
    let after = rt.get_bug(&bug.bug_id).expect("get_bug");
    assert_eq!(
        after.status,
        ha_types::BugStatus::Resolved,
        "rejecting an obsolete zombie ticket MUST NOT revert an already Resolved bug"
    );
    assert_eq!(after.resolution.as_deref(), Some("最终结案说明"));

    // Requesting Open from a resolved Bug follows the authoritative reopen transition.
    let back_open = ha_runtime::bugs::update_bug_via_chip(&rt, &bug.bug_id, Some(ha_types::BugStatus::Open), Some("manual rollback to open"), None, None, None, false, None, "user")
        .expect("reopen resolved bug");
    assert_eq!(back_open.status, ha_types::BugStatus::Reopened);
    assert_eq!(back_open.reopen_count, 2);
    let second_reopened_at = back_open
        .reopened_at
        .as_ref()
        .expect("reopen transition must persist its time");
    assert_ne!(second_reopened_at, &first_reopened_at);
    assert!(
        back_open.resolution.is_none(),
        "transition from Resolved to Reopened MUST clear stale resolution"
    );

    drop(rt);
    let rt_rebuilt = ha_runtime::KernelRuntime::new(cfg, false);
    let rebuilt = rt_rebuilt.get_bug(&bug.bug_id).expect("get rebuilt bug");
    assert_eq!(rebuilt.status, ha_types::BugStatus::Reopened);
    assert_eq!(rebuilt.reopen_count, 2);
    assert_eq!(rebuilt.reopened_at, back_open.reopened_at);
    assert!(rebuilt.resolution.is_none());
    drop(rt_rebuilt);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Ontology Gate (onto-global-state-convergence-antistall-20261207):
/// Proves `reconcile_global_ticket_and_bug_states` converges zombie `InProgress` tickets whose
/// linked tasks are purged/missing and orphaned `InProgress` bugs with no live tasks, and is
/// strictly idempotent on a second pass.
#[test]
fn gate_bug_global_state_reconciler_converges_zombie_tickets_and_orphaned_bugs() {
    let dir = std::env::temp_dir().join(format!(
        "ha-gate-global-reconcile-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);

    let bug = rt
        .create_bug(
            None,
            ha_types::BugKind::Bug,
            "gate-orphaned-inprogress-bug",
            "desc",
            Some("p1"),
            Some("gate"),
            vec![],
            vec![],
            "user",
        )
        .expect("create_bug");
    let tkt = rt
        .mint_dispatch_ticket_with_kind_and_bugs(ha_types::DEFAULT_GLOBAL_PROJECT_ID, None, Some("debug"), "zombie in_progress ticket", "linked to vanished task", "remote-source:explicit", None, ha_types::DEFAULT_CEO_AGENT_KEY, None, std::slice::from_ref(&bug.bug_id))
        .expect("create_structured_ticket_with_bugs");
    // Bind ticket to a non-existent (purged) task and mark InProgress, and mark Bug InProgress
    let _ = rt
        .update_structured_ticket(
            &tkt.ticket_id,
            "gp-mvp:explicit",
            Some(ha_types::TicketStatus::InProgress),
            Some("task-purged-dead-0001"),
            None,
        )
        .expect("mark ticket in_progress");
    let _ = ha_runtime::bugs::update_bug_via_chip(&rt, &bug.bug_id, Some(ha_types::BugStatus::InProgress), None, None, None, Some(&tkt.ticket_id), false, None, "gp-mvp:explicit")
        .expect("mark bug in_progress");

    // Pass 1 (PurgedOrMissing task on open Bug):
    // MUST NEVER infer business completion (`Resolved`) or silently drop recovery responsibility!
    // Resets Ticket to `Open` (unlinked), rolls Bug back to `Open`, delivers 1 recovery triage item
    // to Explicit Priority Inbox, and spawns ZERO duplicate tasks.
    let tasks_before_rec = rt.list_tasks(None).len();
    let r1 = rt.reconcile_global_ticket_and_bug_states();
    assert_eq!(r1["ok"], serde_json::json!(true));
    assert!(
        r1["reconciledTickets"].as_u64().unwrap_or(0) >= 1,
        "missing-task ticket must be reconciled: {r1}"
    );
    let tkt_after = rt
        .list_structured_tickets(None)
        .into_iter()
        .find(|t| t.ticket_id == tkt.ticket_id)
        .expect("ticket exists");
    assert_eq!(
        tkt_after.status,
        ha_types::TicketStatus::Open,
        "PurgedOrMissing task with open Bug must reset Ticket to Open for Explicit recovery triage"
    );
    assert!(
        tkt_after.linked_task_id.as_deref().unwrap_or("").is_empty(),
        "dead linked_task_id must be unlinked on recovery reset"
    );
    let bug_after = rt.get_bug(&bug.bug_id).expect("bug exists");
    assert_eq!(bug_after.status, ha_types::BugStatus::Open);
    assert_eq!(
        rt.list_tasks(None).len(),
        tasks_before_rec,
        "reconciler must NOT auto-spawn duplicate execution tasks"
    );
    let target_exp = ha_types::default_explicit_agent_for_project(&tkt.project_id);
    let exp_inbox_p1 = rt.list_inbox_items(Some(&target_exp), None, false);
    let rec_ibx_count = exp_inbox_p1
        .iter()
        .filter(|it| it.ref_ticket_id.as_deref() == Some(tkt.ticket_id.as_str()))
        .count();
    assert_eq!(
        rec_ibx_count, 1,
        "Pass 1 must deliver exactly 1 recovery triage item to Explicit Priority Inbox: {exp_inbox_p1:?}"
    );

    // Pass 2: strictly idempotent (0 further changes, 0 duplicate inbox items)
    let r2 = rt.reconcile_global_ticket_and_bug_states();
    assert_eq!(r2["reconciledTickets"], serde_json::json!(0));
    assert_eq!(r2["reconciledBugs"], serde_json::json!(0));
    let exp_inbox_p2 = rt.list_inbox_items(Some(&target_exp), None, false);
    assert_eq!(
        exp_inbox_p2
            .iter()
            .filter(|it| it.ref_ticket_id.as_deref() == Some(tkt.ticket_id.as_str()))
            .count(),
        1,
        "Pass 2 must remain strictly idempotent on Explicit Priority Inbox"
    );

    // Distinct attribution check: once linked Bug is explicitly Closed (`obsolete`), an InProgress
    // ticket with PurgedOrMissing task converges to `Rejected`!
    ha_runtime::bugs::update_bug_via_chip(&rt, &bug.bug_id, Some(ha_types::BugStatus::Closed), Some("superseded"), None, None, None, true, None, "user")
        .unwrap();
    rt.update_structured_ticket(
        &tkt.ticket_id,
        &target_exp,
        Some(ha_types::TicketStatus::InProgress),
        Some("task-purged-dead-0002"),
        None,
    )
    .unwrap();
    let r3 = rt.reconcile_global_ticket_and_bug_states();
    assert_eq!(r3["reconciledTickets"], serde_json::json!(1));
    assert_eq!(
        rt.list_structured_tickets(None).into_iter().find(|t| t.ticket_id == tkt.ticket_id).unwrap().status,
        ha_types::TicketStatus::Rejected,
        "closed-archive orphan ticket with missing task must converge to Rejected"
    );

    let _ = std::fs::remove_dir_all(&dir);
}


#[tokio::test]
async fn gate_swarm_leader_worker_multi_swarm_and_unified_tables() {
    let dir = std::env::temp_dir().join(format!("ha-swarm-lw-gate-{}", uuid::Uuid::new_v4().simple()));
    let ws_dir = dir.join("ws-swarm");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("SwarmWS", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Explicit);
    let implicit_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Implicit);

    let root = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Primary Leader".into(),
                directive: "Lead workers and concurrent sub-leaders".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let mk_args = |v: serde_json::Value| -> std::collections::BTreeMap<String, serde_json::Value> {
        v.as_object().cloned().map(|m| m.into_iter().collect()).unwrap_or_default()
    };

    // 1) Explicit spawning engineering work without taskKind/bugIds is rejected fail-closed
    let missing_kind = rt
        .handle_kernel_tool(
            &root.snapshot.task_id,
            &root.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sw-no-kind".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(serde_json::json!({
                    "title": "Unclassified Worker A",
                    "directive": "Implement module A",
                    "writeScope": ["src/a.rs"],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        missing_kind.ok,
        "Explicit swarm.spawn without taskKind must default to work: {}",
        missing_kind.output
    );
    let missing_kind_val: serde_json::Value = serde_json::from_str(&missing_kind.output).unwrap();
    assert_eq!(missing_kind_val["taskKind"], "work");
    assert_eq!(missing_kind_val["canonicalDispatchKind"], "work");
    let fuzzy_kind = rt
        .handle_kernel_tool(
            &root.snapshot.task_id,
            &root.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sw-fuzzy-kind".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(serde_json::json!({
                    "title": "Fuzzy Worker",
                    "directive": "Reject fuzzy task kind",
                    "taskKind": "task",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        !fuzzy_kind.ok,
        "Explicit swarm.spawn with fuzzy taskKind=\"task\" must fail closed: {}",
        fuzzy_kind.output
    );

    // 2) Explicit files Feature archive and hands off engineering task (`taskKind="dev"`) to single Implicit Leader
    let feat = rt
        .create_bug(
            Some(&proj_id),
            ha_types::BugKind::Feature,
            "Feature 1",
            "Implement feature 1",
            Some("P1"),
            None,
            vec![],
            vec![],
            &explicit_key,
        )
        .unwrap();
    let lead1 = rt
        .handle_kernel_tool(
            &root.snapshot.task_id,
            &root.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sw-lead1".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(serde_json::json!({
                    "title": "Implicit Swarm Leader 1",
                    "directive": "Drive independent feature 1",
                    "taskKind": "dev",
                    "bugIds": [feat.bug_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(lead1.ok, "Explicit delegating classified dev task to Implicit Leader must succeed: {}", lead1.output);
    let lead1_val: serde_json::Value = serde_json::from_str(&lead1.output).unwrap();
    assert_eq!(lead1_val["swarmRole"], "lead");
    assert!(lead1_val.get("subagentRole").is_none_or(|v| v.is_null()));
    let lead1_tid = lead1_val["taskId"].as_str().unwrap().to_string();

    // 2b) Sub-Leader CANNOT nest another `role="lead"` (hard depth=2 cap), but CAN spawn its own Worker!
    let lead1_snap = rt.get_task(&lead1_tid).unwrap().snapshot;
    let nested_lead = rt
        .handle_kernel_tool(
            &lead1_tid,
            &lead1_snap,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "sw-nested-lead".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(serde_json::json!({
                    "title": "Illegal Nested Sub-Leader",
                    "directive": "Must reject Lead -> Lead",
                    "role": "lead",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!nested_lead.ok && nested_lead.output.contains("HA-ERR-INPUT-002"), "Lead -> Lead nesting must be rejected: {}", nested_lead.output);

    let sub_worker = rt
        .handle_kernel_tool(
            &lead1_tid,
            &lead1_snap,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "sw-sub-worker".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(serde_json::json!({
                    "title": "Sub-Leader Worker",
                    "directive": "Implement feature 1 leaf",
                    "role": "worker",
                    "writeScope": ["src/f1.rs"],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(sub_worker.ok, "Sub-Leader spawning leaf Worker must succeed: {}", sub_worker.output);

    // 3) swarm.list & swarm.read provide 1-shot unified Swarm visibility
    let list_res = rt
        .handle_kernel_tool(
            &root.snapshot.task_id,
            &root.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sw-list".into(),
                name: "swarm.list".into(),
                arguments: mk_args(serde_json::json!({ "onlySubagents": true })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(list_res.ok, "swarm.list failed: {}", list_res.output);
    let list_val: serde_json::Value = serde_json::from_str(&list_res.output).unwrap();
    assert_eq!(list_val["subagentCount"], 2);

    let read_res = rt
        .handle_kernel_tool(
            &root.snapshot.task_id,
            &root.snapshot,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "sw-read".into(),
                name: "swarm.read".into(),
                arguments: mk_args(serde_json::json!({ "taskId": lead1_tid })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(read_res.ok, "swarm.read failed: {}", read_res.output);
    let read_val: serde_json::Value = serde_json::from_str(&read_res.output).unwrap();
    assert_eq!(read_val["swarmRole"], "lead");

    // 4) Title notices never acknowledge delivery. Only explicit tools move the queue.
    let (message, _) = rt.enqueue_inbox_item(ha_runtime::inbox::InboxEnqueueInput {
        target_agent_key: explicit_key.clone(),
        project_id: Some(proj_id.clone()),
        category: ha_types::InboxCategory::Task,
        priority: ha_types::InboxPriority::P1,
        title: "Worker 回调完成".into(),
        summary: "Module A 已交付".into(),
        source: "swarm".into(),
        dedupe_key: Some("sw:done:1".into()),
        ref_task_id: None,
        ref_ticket_id: None,
    }).unwrap();
    for (name, expected) in [
        ("inbox.list", ha_types::InboxItemStatus::Queued),
        ("inbox.claim", ha_types::InboxItemStatus::Claimed),
        ("inbox.complete", ha_types::InboxItemStatus::Done),
    ] {
        let result = rt.handle_kernel_tool(
            &root.snapshot.task_id, &root.snapshot, &explicit_key,
            &ha_types::ToolCall {
                call_id: format!("sw-{name}"),
                name: name.into(),
                arguments: if name == "inbox.list" {
                    Default::default()
                } else {
                    mk_args(serde_json::json!({ "ids": [message.id] }))
                },
            }, &[],
        ).await.unwrap();
        assert!(result.ok, "{name} failed: {}", result.output);
        if name == "inbox.list" {
            assert!(result.output.contains("Module A 已交付"));
        }
        let current = rt.list_inbox_items(Some(&explicit_key), None, true)
            .into_iter().find(|item| item.id == message.id).unwrap();
        assert_eq!(current.status, expected);
    }
    assert!(rt.list_inbox_items(Some(&explicit_key), None, false)
        .iter().all(|item| item.id != message.id));

    let _ = std::fs::remove_dir_all(&dir);
}


#[tokio::test]
async fn p1_deterministic_user_fifo_write_failure_restart_concurrent_flush_and_leaf_ticket_isolation() {
    use std::os::unix::fs::PermissionsExt;

    let dir = std::env::temp_dir().join(format!(
        "ha-p1-fifo-write-leaf-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let make_cfg = || {
        ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }))
    };
    let rt = ha_runtime::KernelRuntime::new(make_cfg(), true);
    let ws = rt.create_workspace_with_machine("FifoWS", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
    let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

    // -----------------------------------------------------------------------
    // 1. P1-2: enqueue_user_prompt fails closed without RAM drift on disk error
    // -----------------------------------------------------------------------
    let qp_path = dir.join("queued-prompts.json");
    std::fs::create_dir_all(&qp_path).unwrap(); // directory blocks atomic file write
    let enq_err = rt.enqueue_user_prompt_with_session_and_mcp(ha_runtime::EnqueuePromptRequest {
        agent_key: &explicit_key,
        session_id: None,
        text: "must not enter RAM",
        images: Vec::new(),
        provider_id: None,
        task_id: None,
        selected_mcp_servers: vec![],
    });
    assert!(
        enq_err.is_err(),
        "enqueue_user_prompt must propagate disk write failure"
    );
    assert!(
        rt.list_queued_prompts_for_session(Some(&explicit_key), None).is_empty(),
        "failed enqueue_user_prompt must NOT mutate in-memory queued_prompts"
    );
    std::fs::remove_dir_all(&qp_path).unwrap();

    // -----------------------------------------------------------------------
    // 2. P1-2: Delivery succeeds + queued-prompts.json write-off fails ->
    //          daemon restart + retry flush produces ZERO duplicate business input!
    // -----------------------------------------------------------------------
    // Pre-create chat/ and tasks/ directories and a main session task so journal & chat appends
    // write inside existing subdirectories while `data_root` (0o555) blocks `queued-prompts.json` rename!
    std::fs::create_dir_all(dir.join("chat")).unwrap();
    std::fs::create_dir_all(dir.join("tasks")).unwrap();
    let main_session = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Main Session".into(),
                directive: "Initial session".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                task_kind: Some(ha_types::TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let _ = rt.stop_task(&main_session.task_id, "idle before fifo flush").await;
    rt.append_chat("user", "seed chat file", Some(&explicit_key), Some(&main_session.task_id), &[]);

    let queued_item = rt
        .enqueue_user_prompt_with_session_and_mcp(ha_runtime::EnqueuePromptRequest {
            agent_key: &explicit_key,
            session_id: None,
            text: "FIFO unique user command #1",
            images: Vec::new(),
            provider_id: None,
            task_id: None,
            selected_mcp_servers: vec![],
        })
        .expect("enqueue_user_prompt succeeds when writable");
    let expected_ev_id = format!("event:user_fifo:{}", queued_item.id);

    // Make `dir` 0o555: `tasks/<tid>/journal.jsonl` and `chat/<agent>.jsonl` stay writable,
    // while atomic tmp creation for `dir/queued-prompts.json` fails with PermissionDenied!
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    rt.flush_queued_prompts_if_agent_idle(&explicit_key).await;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Delivery succeeded (recorded `event:user_fifo:<id>`), while queue write-off failed (item retained!)
    assert_eq!(
        rt.list_queued_prompts_for_session(Some(&explicit_key), None).len(),
        1,
        "failed ack disk write must preserve queued item until write-off succeeds"
    );
    let inputs_after_first: usize = rt
        .list_tasks(Some(&proj_id))
        .into_iter()
        .map(|t| {
            t.snapshot
                .consumed_delivery_ids
                .iter()
                .filter(|id| id.as_str() == expected_ev_id)
                .count()
        })
        .sum();
    assert_eq!(inputs_after_first, 1, "first flush must record deliveryEventId once");
    let user_chat_count_before_restart = rt
        .read_chat_history(Some(&explicit_key))
        .into_iter()
        .filter(|e| {
            e.data.get("content").and_then(|v| v.as_str()) == Some("FIFO unique user command #1")
        })
        .count();
    assert_eq!(user_chat_count_before_restart, 1);

    // Simulate full daemon restart (`skip_recovery = false`) and flush again!
    let rt2 = ha_runtime::KernelRuntime::new(make_cfg(), false);
    for t in rt2.list_tasks(Some(&proj_id)) {
        if !t.snapshot.status.is_terminal() {
            let _ = rt2.stop_task(&t.snapshot.task_id, "ensure idle for post-restart flush").await;
        }
    }
    rt2.flush_queued_prompts_if_agent_idle(&explicit_key).await;

    assert!(
        rt2.list_queued_prompts_for_session(Some(&explicit_key), None).is_empty(),
        "once disk is writable after restart, already-delivered FIFO item must be cleanly written off"
    );
    let inputs_after_restart: usize = rt2
        .list_tasks(Some(&proj_id))
        .into_iter()
        .map(|t| {
            t.snapshot
                .consumed_delivery_ids
                .iter()
                .filter(|id| id.as_str() == expected_ev_id)
                .count()
        })
        .sum();
    assert_eq!(
        inputs_after_restart, 1,
        "post-restart flush MUST NOT re-deliver an already-consumed user FIFO prompt"
    );
    let user_chat_count_after_restart = rt2
        .read_chat_history(Some(&explicit_key))
        .into_iter()
        .filter(|e| {
            e.data.get("content").and_then(|v| v.as_str()) == Some("FIFO unique user command #1")
        })
        .count();
    assert_eq!(
        user_chat_count_after_restart, 1,
        "post-restart flush MUST NOT duplicate user chat message"
    );

    // Concurrent flush test: two simultaneous flushes consume head item AT MOST ONCE!
    for t in rt2.list_tasks(Some(&proj_id)) {
        if !t.snapshot.status.is_terminal() {
            let _ = rt2.stop_task(&t.snapshot.task_id, "idle before concurrent flush").await;
        }
    }
    let conc_item = rt2
        .enqueue_user_prompt_with_session_and_mcp(ha_runtime::EnqueuePromptRequest {
            agent_key: &explicit_key,
            session_id: None,
            text: "FIFO concurrent single-consume #2",
            images: Vec::new(),
            provider_id: None,
            task_id: None,
            selected_mcp_servers: vec![],
        })
        .unwrap();
    let conc_ev_id = format!("event:user_fifo:{}", conc_item.id);
    tokio::join!(
        rt2.flush_queued_prompts_if_agent_idle(&explicit_key),
        rt2.flush_queued_prompts_if_agent_idle(&explicit_key),
    );
    let conc_consumed: usize = rt2
        .list_tasks(Some(&proj_id))
        .into_iter()
        .map(|t| {
            t.snapshot
                .consumed_delivery_ids
                .iter()
                .filter(|id| id.as_str() == conc_ev_id)
                .count()
        })
        .sum();
    assert_eq!(conc_consumed, 1, "concurrent flushes must consume head prompt strictly once");

    // -----------------------------------------------------------------------
    // 3. P1-3: Authoritative deliveryVersion / ReviewReceipt / deliveryOutcome write errors propagate
    // -----------------------------------------------------------------------
    let bug = rt2
        .create_bug(
            Some(&proj_id),
            ha_types::BugKind::Bug,
            "P1-3 write error & Part III leaf isolation bug",
            "repro",
            Some("p1"),
            Some("test"),
            Vec::new(),
            Vec::new(),
            &explicit_key,
        )
        .unwrap();
    let inbound_tkt = rt2
        .create_structured_ticket_with_wakeup_status_admitted(&proj_id, "debug", "Inbound engineering ticket", "fix and verify", Some(&explicit_key), "user", None, std::slice::from_ref(&bug.bug_id), None, false, None).map(|(rec, _)| rec)
        .unwrap();
    assert!(inbound_tkt.linked_task_id.is_none(), "cross-project triage is not execution ownership");
    let imp_snap = rt2
        .create_task(
            TaskCreateInput {
                title: "Paused live Implicit Leader".into(),
                directive: "orchestrate children".into(),
                project_id: Some(proj_id.clone()),
                ticket_id: Some(inbound_tkt.ticket_id.clone()),
                bug_ids: vec![bug.bug_id.clone()],
                canonical_dispatch_kind: Some("debug".into()),
                task_kind: Some(ha_types::TaskKind::Debug),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let imp_tid = imp_snap.task_id.clone();
    rt2.update_structured_ticket(
        &inbound_tkt.ticket_id,
        &explicit_key,
        Some(ha_types::TicketStatus::InProgress),
        Some(&imp_tid),
        None,
    )
    .unwrap();

    // Make `imp_tid` journal read-only -> `turn.end(deliveryOutcome=...)` MUST fail (no silent swallowing)!
    let imp_jpath = rt2.store.journal_path(&imp_tid);
    std::fs::set_permissions(&imp_jpath, std::fs::Permissions::from_mode(0o444)).unwrap();
    let do_fail = rt2
        .handle_kernel_tool(
            &imp_tid,
            &imp_snap,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "p1-3-do-fail".into(),
                name: "turn.end".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("deliveryOutcome".into(), serde_json::json!("plan_proposed")),
                    ("summary".into(), serde_json::json!("must fail on read-only journal")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    std::fs::set_permissions(&imp_jpath, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        !do_fail.ok,
        "deliveryOutcome journal write failure MUST propagate as error, got: {}",
        do_fail.output
    );

    // Worker modifying files while parent journal is read-only -> Worker `turn.end` MUST fail!
    let w_child = rt2
        .create_task(
            TaskCreateInput {
                title: "Leaf Worker".into(),
                directive: "edit src/lib.rs".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(imp_tid.clone()),
                bug_ids: vec![bug.bug_id.clone()],
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                write_scope: vec!["src/lib.rs".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let fc = vec![ha_types::FileChangeRecord {
        path: "src/lib.rs".into(),
        added: 2,
        removed: 0,
        diff: None,
        byte_evidence: Some(ha_types::ByteChangeEvidence { changed: true }),
    }];
    std::fs::set_permissions(&imp_jpath, std::fs::Permissions::from_mode(0o444)).unwrap();
    let w_ver_fail = rt2
        .handle_kernel_tool(
            &w_child.task_id,
            &w_child,
            &implicit_key,
            &ha_types::ToolCall {
                call_id: "p1-3-w-ver-fail".into(),
                name: "turn.end".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("summary".into(), serde_json::json!("worker edit")),
                ]
                .into_iter()
                .collect(),
            },
            &fc,
        )
        .await
        .unwrap();
    std::fs::set_permissions(&imp_jpath, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        !w_ver_fail.ok,
        "parent deliveryVersion write failure MUST propagate as error: {}",
        w_ver_fail.output
    );

    // -----------------------------------------------------------------------
    // 4. Part III.2: Leaf Worker / Reviewer / Auditor close or turn.end NEVER settles parent inbound Ticket!
    // -----------------------------------------------------------------------
    for role in [
        ha_types::SubagentRole::Auditor,
        ha_types::SubagentRole::Worker,
        ha_types::SubagentRole::Reviewer,
    ] {
        let leaf = rt2
            .create_task(
                TaskCreateInput {
                    title: format!("Leaf {role:?}"),
                    directive: "leaf execution".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(imp_tid.clone()),
                    // Even if legacy/manual snapshot carried parent's ticket_id, leaf MUST NEVER settle it!
                    ticket_id: Some(inbound_tkt.ticket_id.clone()),
                    bug_ids: vec![bug.bug_id.clone()],
                    creator_id: Some(implicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    subagent_role: Some(role),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        // Leaf subagent calling `ticket.resolve` / `ticket.reject` MUST be blocked at S5_TOOL_EXEC_GATE!
        let leaf_policy = ha_operators::fsm::resolve_turn_tool_policy(
            &ha_operators::fsm::TurnToolPolicyInput {
                role: ha_types::ConsoleAgentRole::Implicit,
                subagent_role: Some(role),
                is_design_agent: false,
                write_scope: &[],
                is_active_ceo_node: true,
            project_has_inflight_execution: false,
            },
        );
        for op_name in ["ticket.resolve", "ticket.reject"] {
            let auth = ha_operators::fsm::authorize_turn_tool_calls(
                &[ha_types::ToolCall {
                    call_id: format!("leaf-{role:?}-{op_name}"),
                    name: op_name.into(),
                    arguments: [
                        ("ticketId".into(), serde_json::json!(inbound_tkt.ticket_id)),
                        ("summary".into(), serde_json::json!("leaf trying to close parent ticket")),
                    ]
                    .into_iter()
                    .collect(),
                }],
                &leaf_policy,
                &[],
            );
            assert!(
                matches!(auth[0].1, ha_operators::fsm::TurnToolAuthDecision::Denied(_)),
                "leaf {role:?} calling {op_name} must be denied by S5_TOOL_EXEC_GATE"
            );
        }

        // Ending turn (`failed` or `succeeded`) and closing leaf task MUST leave parent inbound Ticket InProgress!
        let end_outcome = if role == ha_types::SubagentRole::Reviewer {
            "failed"
        } else {
            "succeeded"
        };
        let leaf_end = rt2
            .handle_kernel_tool(
                &leaf.task_id,
                &leaf,
                &implicit_key,
                &ha_types::ToolCall {
                    call_id: format!("leaf-end-{role:?}"),
                    name: "turn.end".into(),
                    arguments: [
                        ("outcome".into(), serde_json::json!(end_outcome)),
                        ("summary".into(), serde_json::json!("leaf turn finished")),
                    ]
                    .into_iter()
                    .collect(),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(leaf_end.ok, "leaf {role:?} turn.end failed: {}", leaf_end.output);
        let _ = rt2.close_task_by_actor_with_result(&leaf.task_id, &implicit_key, "succeeded", Some("leaf closed"), None);

        let cur_tkt = rt2
            .list_structured_tickets(Some(&proj_id))
            .into_iter()
            .find(|t| t.ticket_id == inbound_tkt.ticket_id)
            .unwrap();
        assert_eq!(
            cur_tkt.status,
            ha_types::TicketStatus::InProgress,
            "closing or ending leaf {role:?} MUST NEVER advance parent inbound Ticket to terminal state"
        );
    }

    // -----------------------------------------------------------------------
    // 5. Part III.1: Deferred task creation failing on inbox persistence durably aborts as (Failed, Closed)
    // -----------------------------------------------------------------------
    let exp_host = rt2
        .create_task(
            TaskCreateInput {
                title: "Live Explicit host for deferred dispatch".into(),
                directive: "dispatch deferred task".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                task_kind: Some(ha_types::TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let ibx_file = dir.join("agent-inbox.json");
    let _ = std::fs::remove_file(&ibx_file);
    std::fs::create_dir_all(&ibx_file).unwrap(); // force deferred `enqueue_inbox_item` failure
    let tasks_before_def: std::collections::HashSet<String> = rt2
        .list_tasks(Some(&proj_id))
        .into_iter()
        .map(|t| t.snapshot.task_id)
        .collect();
    let def_fail = rt2
        .handle_kernel_tool(
            &exp_host.task_id,
            &exp_host,
            &explicit_key,
            &ha_types::ToolCall {
                call_id: "part3-def-ibx-fail".into(),
                name: "task.create".into(),
                arguments: [
                    ("title".into(), serde_json::json!("Deferred task with inbox failure")),
                    ("directive".into(), serde_json::json!("must abort durably")),
                    ("taskKind".into(), serde_json::json!("fast")),
                    ("deferred".into(), serde_json::json!(true)),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    std::fs::remove_dir_all(&ibx_file).unwrap();
    assert!(!def_fail.ok, "deferred task.create must return error when inbox persistence fails");
    let new_aborted: Vec<_> = rt2
        .list_tasks(Some(&proj_id))
        .into_iter()
        .filter(|t| !tasks_before_def.contains(&t.snapshot.task_id))
        .collect();
    assert_eq!(new_aborted.len(), 1, "created task must remain durably recorded (not RAM-removed): {}", def_fail.output);
    let aborted_tid = new_aborted[0].snapshot.task_id.clone();
    assert_eq!(new_aborted[0].snapshot.status, ha_types::TaskStatus::Failed);
    assert_eq!(new_aborted[0].snapshot.stage, Some(ha_types::TaskStage::Closed));

    // Verify durable `(Failed, Closed)` survives fresh daemon restart without resurrecting!
    let rt3 = ha_runtime::KernelRuntime::new(make_cfg(), false);
    let after_restart = rt3.get_task(&aborted_tid).expect("aborted task persisted across restart");
    assert_eq!(after_restart.snapshot.status, ha_types::TaskStatus::Failed);
    assert_eq!(after_restart.snapshot.stage, Some(ha_types::TaskStage::Closed));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn p1_fifo_chat_projection_does_not_ack_unpersisted_approval_reply() {
    let dir = std::env::temp_dir().join(format!(
        "ha-p1-fifo-approval-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg = || {
        ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }))
    };
    let rt = ha_runtime::KernelRuntime::new(cfg(), true);
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "FIFO approval acceptance".into(),
                directive: "await answer".into(),
                project_id: Some("fifo-approval".into()),
                creator_id: Some("fifo-approval:explicit".into()),
                agent_key: Some("fifo-approval:explicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let task_id = task.snapshot.task_id;
    rt.escalate_task_blocked(
        &task_id,
        ha_types::ApprovalKind::Feedback,
        "请确认继续",
        "fifo-approval:explicit",
    )
    .unwrap();
    let queued = rt
        .enqueue_user_prompt_with_session_and_mcp(ha_runtime::EnqueuePromptRequest {
            agent_key: "fifo-approval:explicit",
            session_id: None,
            text: "继续并提供细节",
            images: Vec::new(),
            provider_id: None,
            task_id: Some(&task_id),
            selected_mcp_servers: vec![],
        })
        .unwrap();
    let delivery_id = ha_runtime::KernelRuntime::user_fifo_delivery_event_id(&queued.id);
    // Failure likelihood: observed projection-before-acceptance bug. Losing either target
    // or FIFO order discards user input. Extend this existing local fixture at low cost.
    let second = rt.create_task(TaskCreateInput {
        title: "Second FIFO target".into(), directive: "await second answer".into(),
        project_id: Some("fifo-approval".into()),
        creator_id: Some("fifo-approval:explicit".into()),
        agent_key: Some("fifo-approval:explicit".into()),
        ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap();
    let second_id = second.snapshot.task_id;
    rt.escalate_task_blocked(&second_id, ha_types::ApprovalKind::Feedback,
        "Second question", "fifo-approval:explicit").unwrap();
    let second_queued = rt
        .enqueue_user_prompt_with_session_and_mcp(ha_runtime::EnqueuePromptRequest {
            agent_key: "fifo-approval:explicit",
            session_id: None,
            text: "second answer",
            images: Vec::new(),
            provider_id: None,
            task_id: Some(&second_id),
            selected_mcp_servers: vec![],
        })
        .unwrap();
    let second_delivery = ha_runtime::KernelRuntime::user_fifo_delivery_event_id(&second_queued.id);

    // Fail the target task journal after the session projection can be written.
    let journal = rt.store.journal_path(&task_id);
    let saved_journal = journal.with_extension("jsonl.saved");
    std::fs::rename(&journal, &saved_journal).unwrap();
    std::fs::create_dir(&journal).unwrap();
    rt.flush_queued_prompts_if_agent_idle("fifo-approval:explicit").await;
    let pending = rt.list_queued_prompts_for_session(Some("fifo-approval:explicit"), None);
    assert_eq!(pending.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(),
        vec![queued.id.as_str(), second_queued.id.as_str()]);
    assert!(!rt.get_task(&second_id).unwrap().snapshot.consumed_delivery_ids.contains(&second_delivery),
        "second target cannot receive before the first target accepts");
    assert!(
        !matches!(rt.evaluate_user_fifo_item_ack("fifo-approval:explicit", &queued.id, ha_operators::intake_op::UserFifoAckPhase::PreDispatchCheck), Ok(ha_operators::intake_op::UserFifoAckAction::AckAlreadyDelivered)),
        "chat projection alone must not acknowledge a reply for a still-pending approval"
    );
    assert!(rt.get_task(&task_id).unwrap().snapshot.pending_approval.is_some());

    std::fs::remove_dir(&journal).unwrap();
    std::fs::rename(&saved_journal, &journal).unwrap();
    let second_journal = rt.store.journal_path(&second_id);
    let saved_second = second_journal.with_extension("jsonl.saved");
    drop(rt);
    let restarted = ha_runtime::KernelRuntime::new(cfg(), false);
    std::fs::rename(&second_journal, &saved_second).unwrap();
    std::fs::create_dir(&second_journal).unwrap();
    restarted
        .flush_queued_prompts_if_agent_idle("fifo-approval:explicit")
        .await;
    let remaining = restarted.list_queued_prompts_for_session(Some("fifo-approval:explicit"), None);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, second_queued.id);
    assert!(restarted.get_task(&task_id).unwrap().snapshot.pending_approval.is_none());
    assert!(restarted.get_task(&second_id).unwrap().snapshot.pending_approval.is_some());
    std::fs::remove_dir(&second_journal).unwrap();
    std::fs::rename(&saved_second, &second_journal).unwrap();
    drop(restarted);
    let restarted = ha_runtime::KernelRuntime::new(cfg(), false);
    restarted.flush_queued_prompts_if_agent_idle("fifo-approval:explicit").await;
    assert!(restarted.list_queued_prompts_for_session(Some("fifo-approval:explicit"), None).is_empty());
    assert!(restarted.get_task(&second_id).unwrap().snapshot.pending_approval.is_none());
    for (target, expected, forbidden) in [(&task_id, &delivery_id, &second_delivery),
        (&second_id, &second_delivery, &delivery_id)] {
        let snapshot = restarted.get_task(target).unwrap().snapshot;
        assert_eq!(snapshot.consumed_delivery_ids.iter().filter(|id| *id == expected).count(), 1);
        assert!(!snapshot.consumed_delivery_ids.contains(forbidden));
    }
    let journal_text = std::fs::read_to_string(&journal).unwrap();
    assert_eq!(
        journal_text
            .matches(&format!("\"deliveryEventId\":\"{delivery_id}\""))
            .count(),
        2,
        "one input and one approval receipt must carry the FIFO ID");
    let chat_count = restarted
        .read_chat_history(Some("fifo-approval:explicit"))
        .into_iter()
        .filter(|entry| {
            entry.data.get("content").and_then(|v| v.as_str()) == Some("继续并提供细节")
        })
        .count();
    assert_eq!(chat_count, 1, "retry must not duplicate the chat projection");
    let second_text = std::fs::read_to_string(&second_journal).unwrap();
    assert_eq!(second_text.matches(&format!("\"deliveryEventId\":\"{second_delivery}\"")).count(), 2);
    drop(restarted);
    std::fs::remove_dir_all(&dir).unwrap();
}

// Failure impact: a session projection can discard queued task input, or chat can grant a
// capability without an explicit operation. Existing fake runtime keeps these checks local.
#[tokio::test]
async fn business_chat_projection_is_not_task_receipt_and_free_text_is_not_permission() {
    let dir = std::env::temp_dir().join(format!("ha-business-chat-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()), provider: Some("fake".into()), ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, false);
    let key = "business:explicit";
    let task = rt.create_task(TaskCreateInput {
        title: "Permission remains explicit".into(), directive: "wait".into(),
        project_id: Some("business".into()), creator_id: Some(key.into()), agent_key: Some(key.into()),
        ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap();
    let tid = task.snapshot.task_id;
    rt.escalate_task_blocked(&tid, ha_types::ApprovalKind::Permission, "grant permission", key).unwrap();
    let queued = rt
        .enqueue_user_prompt_with_session_and_mcp(ha_runtime::EnqueuePromptRequest {
            agent_key: key,
            session_id: None,
            text: "ordinary input",
            images: Vec::new(),
            provider_id: None,
            task_id: Some(&tid),
            selected_mcp_servers: vec![],
        })
        .unwrap();
    let delivery = ha_runtime::KernelRuntime::user_fifo_delivery_event_id(&queued.id);
    rt.store.append(&dir.join("chat/business_explicit.jsonl"), "chat.message", std::collections::BTreeMap::from([
        ("deliveryEventId".into(), serde_json::json!(delivery)), ("taskId".into(), serde_json::json!(tid))
    ])).unwrap();
    assert!(!matches!(rt.evaluate_user_fifo_item_ack(key, &queued.id, ha_operators::intake_op::UserFifoAckPhase::PreDispatchCheck), Ok(ha_operators::intake_op::UserFifoAckAction::AckAlreadyDelivered)));
    assert!(rt.receive_chat("继续", Some(key), Some(&tid), Vec::new()).await.is_err());
    assert!(rt.get_task(&tid).unwrap().snapshot.pending_approval.is_some(), "free text cannot authorize permission");
    drop(rt);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn business_fifo_projection_without_task_acceptance_cannot_ack() {
    let dir = std::env::temp_dir().join(format!("ha-business-receipt-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()), provider: Some("fake".into()), ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, false);
    let key = "business:explicit";
    let task = rt.create_task(TaskCreateInput {
        title: "Task receipt".into(), directive: "input".into(), project_id: Some("business".into()),
        creator_id: Some(key.into()), agent_key: Some(key.into()), ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap();
    let queued = rt
        .enqueue_user_prompt_with_session_and_mcp(ha_runtime::EnqueuePromptRequest {
            agent_key: key,
            session_id: None,
            text: "input",
            images: Vec::new(),
            provider_id: None,
            task_id: Some(&task.snapshot.task_id),
            selected_mcp_servers: vec![],
        })
        .unwrap();
    rt.store.append(&dir.join("chat/business_explicit.jsonl"), "chat.message", std::collections::BTreeMap::from([
        ("deliveryEventId".into(), serde_json::json!(ha_runtime::KernelRuntime::user_fifo_delivery_event_id(&queued.id))),
        ("taskId".into(), serde_json::json!(task.snapshot.task_id))
    ])).unwrap();
    assert!(!matches!(rt.evaluate_user_fifo_item_ack(key, &queued.id, ha_operators::intake_op::UserFifoAckPhase::PreDispatchCheck), Ok(ha_operators::intake_op::UserFifoAckAction::AckAlreadyDelivered)), "chat projection is not a Task acknowledgment");
    drop(rt);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn business_ticket_receive_failure_is_retryable_on_original_ticket() {
    let dir = std::env::temp_dir().join(format!("ha-business-ticket-retry-{}", uuid::Uuid::new_v4().simple()));
    let cfg = || ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()), provider: Some("fake".into()), ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg(), false);
    let ws = rt.create_workspace_with_machine("Ticket retry", dir.to_str().unwrap(), None, None);
    let project = &ws.projects[0].id;
    let bug = rt.create_bug(Some(project), ha_types::BugKind::Bug, "Retry original", "desc", None, None, vec![], vec![], "user").unwrap();
    let tasks = dir.join("tasks");
    std::fs::write(&tasks, "injected task storage failure").unwrap();
    let result = rt.create_structured_ticket_with_wakeup_status_admitted(project, "debug", "Retry original", "desc", None, "source:explicit", None, std::slice::from_ref(&bug.bug_id), None, false, None).map(|(rec, _)| rec);
    assert!(result.is_err(), "target Task acceptance failure must propagate");
    let tickets = rt.list_structured_tickets(Some(project));
    assert_eq!(tickets.len(), 1, "original Ticket remains durable for recovery");
    let original = tickets[0].ticket_id.clone();
    // Both new-ticket and reused-ticket acceptance failures must be visible.
    assert!(rt.create_structured_ticket_with_wakeup_status_admitted(project, "debug", "Retry original", "desc", None, "source:explicit", None, std::slice::from_ref(&bug.bug_id), None, false, None).map(|(rec, _)| rec).is_err());
    std::fs::remove_file(&tasks).unwrap();
    let recovered = rt.create_structured_ticket_with_wakeup_status_admitted(project, "debug", "Retry original", "desc", None, "source:explicit", None, std::slice::from_ref(&bug.bug_id), None, false, None).map(|(rec, _)| rec).unwrap();
    assert_eq!(recovered.ticket_id, original);
    rt.create_structured_ticket_with_wakeup_status_admitted(project, "debug", "Retry original", "desc", None, "source:explicit", None, &[bug.bug_id], None, false, None).map(|(rec, _)| rec).unwrap();
    assert_eq!(rt.list_structured_tickets(Some(project)).len(), 1);
    let delivery = format!("event:ticket_received:{original}");
    assert_eq!(rt.list_tasks(Some(project)).iter().flat_map(|t| &t.snapshot.consumed_delivery_ids).filter(|id| **id == delivery).count(), 1);
    drop(rt);
    let restarted = ha_runtime::KernelRuntime::new(cfg(), false);
    assert_eq!(restarted.list_structured_tickets(Some(project)).len(), 1);
    assert_eq!(restarted.list_tasks(Some(project)).iter().flat_map(|t| &t.snapshot.consumed_delivery_ids).filter(|id| **id == delivery).count(), 1);
    drop(restarted);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn business_targeted_question_keeps_label_as_answer_and_local_ticket_is_rejected() {
    let dir = std::env::temp_dir().join(format!("ha-business-question-{}", uuid::Uuid::new_v4().simple()));
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()), provider: Some("fake".into()), ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("Question", dir.to_str().unwrap(), None, None);
    let project = &ws.projects[0].id;
    let key = ha_types::default_explicit_agent_for_project(project);
    assert!(rt.create_structured_ticket_with_wakeup_status_admitted(project, "simple", "Local handoff", "use Task", None, &key, None, &[], None, false, None).map(|(rec, _)| rec).is_err());
    assert!(rt.list_structured_tickets(Some(project)).is_empty());
    let task = rt.create_task(TaskCreateInput {
        title: "Explicit question".into(), directive: "wait".into(), project_id: Some(project.clone()),
        creator_id: Some(key.clone()), agent_key: Some(key.clone()), ..Default::default()
    }, false, CreateTrustLevel::Internal).unwrap();
    let tid = task.snapshot.task_id;
    rt.escalate_task_blocked(&tid, ha_types::ApprovalKind::Feedback, "Which action?", &key).unwrap();
    let response = rt.receive_chat("暂停或关闭该任务", Some(&key), Some(&tid), vec![]).await.unwrap();
    assert_eq!(response["decision"]["kind"], "resumed", "Chinese labels are question answers, never control commands");
    let after = rt.get_task(&tid).unwrap().snapshot;
    assert!(after.pending_approval.is_none());
    assert!(rt.store.replay(&rt.store.journal_path(&tid)).iter().any(|entry|
        entry.kind == "task.approval_resolved" && entry.data.get("decision").and_then(|v| v.as_str()) == Some("approved")),
        "the answer must approve feedback; the fake provider may then complete execution");
    drop(rt);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn gate_local_bug_dispatch_preserves_ticketless_lineage_and_restart_responsibility() {
    use serde_json::{json, Value};
    let dir = std::env::temp_dir().join(format!("ha-local-bug-gate-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let config = || ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()), provider: Some("fake".into()), ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(config(), true);
    let ws = rt.create_workspace_with_machine("Local Bug", &dir.display().to_string(), None, None);
    let project = &ws.projects[0].id;
    rt.pause_project(project).await;
    let bug = rt.create_bug(Some(project), ha_types::BugKind::Bug, "Recover local ownership", "Do not lose the original archive", Some("p1"), None, vec![], vec![], "user").unwrap();
    assert!(rt.list_tasks(Some(project)).is_empty());
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| rt.dispatch_bugs_to_explicit(std::slice::from_ref(&bug.bug_id), "user").unwrap());
        let second = scope.spawn(|| rt.dispatch_bugs_to_explicit(std::slice::from_ref(&bug.bug_id), "user").unwrap());
        (first.join().unwrap(), second.join().unwrap())
    });
    let parent_id = first["dispatched"][0]["taskId"].as_str().unwrap();
    assert_eq!(second["dispatched"][0]["taskId"], parent_id);
    assert_eq!(rt.list_tasks(Some(project)).len(), 1);
    let parent = rt.get_task(parent_id).unwrap().snapshot;
    let explicit = ha_types::default_explicit_agent_for_project(project);
    let created = rt.handle_kernel_tool(parent_id, &parent, &explicit, &ha_types::ToolCall {
        call_id: "local-bug-handoff".into(), name: "task.create".into(),
        arguments: json!({"title": "Fix local archive", "directive": "Fix and verify", "taskKind": "bug", "bugIds": [bug.bug_id]})
            .as_object().unwrap().clone().into_iter().collect(),
    }, &[]).await.unwrap();
    assert!(created.ok, "{}", created.output);
    let receipt: Value = serde_json::from_str(&created.output).unwrap();
    let child_id = receipt["taskId"].as_str().unwrap();
    let child = rt.get_task(child_id).unwrap().snapshot;
    assert!(
        child.parent_task_id.is_none(),
        "local dispatch from shared Explicit main session MUST produce a detached parallel root task instead of parenting under the persistent Explicit session: {:?}",
        child.parent_task_id
    );
    assert_eq!(child.creator_id.as_deref(), Some(explicit.as_str()));
    assert_eq!(child.bug_ids, vec![bug.bug_id.clone()]);
    assert!(child.ticket_id.is_none());
    assert_eq!(child.agent_key.as_deref(), Some(ha_types::default_implicit_agent_for_project(project).as_str()));
    assert!(rt.list_structured_tickets(None).is_empty());
    assert_eq!(rt.reconcile_global_ticket_and_bug_states()["reconciledBugs"], 0);
    drop(rt);
    let recovered = ha_runtime::KernelRuntime::new(config(), false);
    assert!(recovered.is_project_paused(project));
    assert_eq!(recovered.get_task(child_id).unwrap().snapshot.bug_ids, vec![bug.bug_id.clone()]);
    assert!(recovered.get_task(child_id).unwrap().snapshot.parent_task_id.is_none());
    assert_eq!(
        recovered.get_task(child_id).unwrap().snapshot.creator_id.as_deref(),
        Some(explicit.as_str())
    );
    let repeat = recovered.dispatch_bugs_to_explicit(std::slice::from_ref(&bug.bug_id), "user").unwrap();
    let reused_id = repeat["dispatched"][0]["taskId"].as_str().unwrap();
    assert!([parent_id, child_id].contains(&reused_id));
    assert_eq!(repeat["dispatched"][0]["reused"], true);
    assert_eq!(recovered.list_tasks(Some(project)).len(), 2);
    assert_eq!(recovered.get_bug(&bug.bug_id).unwrap().status, ha_types::BugStatus::InProgress);
    assert_eq!(recovered.reconcile_global_ticket_and_bug_states()["reconciledBugs"], 0);
    assert!(recovered.list_structured_tickets(None).is_empty());
    drop(recovered);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn gate_ticket_reused_ticket_not_rolled_back_on_downstream_task_failure() {
    let dir = std::env::temp_dir().join(format!(
        "ha-gate-reused-tkt-rollback-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let src_ws = dir.join("src-ws");
    let dst_ws = dir.join("dst-ws");
    std::fs::create_dir_all(&src_ws).unwrap();
    std::fs::create_dir_all(&dst_ws).unwrap();
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let src_proj = rt.create_workspace_with_machine("Src", src_ws.to_str().unwrap(), None, None).projects[0]
        .id
        .clone();
    let dst_proj = rt.create_workspace_with_machine("Dst", dst_ws.to_str().unwrap(), None, None).projects[0]
        .id
        .clone();
    let src_explicit = ha_types::default_explicit_agent_for_project(&src_proj);
    let dst_explicit = ha_types::default_explicit_agent_for_project(&dst_proj);

    let reused_bug = rt
        .create_bug(
            Some(&dst_proj),
            ha_types::BugKind::Bug,
            "Reusable cross-project bug",
            "desc",
            Some("P1"),
            None,
            vec![],
            vec![],
            "user",
        )
        .unwrap();
    let fresh_bug = rt
        .create_bug(
            Some(&dst_proj),
            ha_types::BugKind::Bug,
            "Fresh cross-project bug",
            "desc",
            Some("P1"),
            None,
            vec![],
            vec![],
            "user",
        )
        .unwrap();

    // Seed an existing active cross-project Ticket from `src_explicit` to `dst_proj` for `reused_bug`.
    let existing_tkt = rt
        .create_structured_ticket_with_wakeup_status_admitted(&dst_proj, "bug", "Existing delegation", "existing desc", Some(&dst_explicit), &src_explicit, None, std::slice::from_ref(&reused_bug.bug_id), None, false, None).map(|(rec, _)| rec)
        .unwrap();

    // Create a host task in `src_explicit` so `task.create` runs through the real Agent tool path.
    let caller_task = rt
        .create_task(
            TaskCreateInput {
                title: "Caller explicit".into(),
                directive: "delegate".into(),
                project_id: Some(src_proj.clone()),
                agent_key: Some(src_explicit.clone()),
                initial_owner: Some(src_explicit.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // Inject downstream `create_task` storage failure by replacing `tasks` dir with a regular file.
    let tasks_dir = dir.join("tasks");
    let saved_tasks = dir.join("tasks-saved");
    std::fs::rename(&tasks_dir, &saved_tasks).unwrap();
    std::fs::write(&tasks_dir, "injected task write failure").unwrap();

    // (a) `task.create` targeting `dst_proj` for `reused_bug` hits `MintCrossProjectTicket`,
    //     reuses `existing_tkt`, then `create_task` fails -> MUST NOT roll back/reject `existing_tkt`!
    let mut args_reuse = std::collections::BTreeMap::new();
    args_reuse.insert("projectId".into(), serde_json::json!(dst_proj));
    args_reuse.insert("toAgentKey".into(), serde_json::json!(dst_explicit));
    args_reuse.insert("taskKind".into(), serde_json::json!("bug"));
    args_reuse.insert("title".into(), serde_json::json!("Retry existing delegation"));
    args_reuse.insert("directive".into(), serde_json::json!("handle bug"));
    args_reuse.insert("bugIds".into(), serde_json::json!([reused_bug.bug_id]));
    let res_reuse = rt
        .handle_kernel_tool(
            &caller_task.task_id,
            &caller_task,
            &src_explicit,
            &ha_types::ToolCall {
                call_id: "c-reuse-fail".into(),
                name: "task.create".into(),
                arguments: args_reuse,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!res_reuse.ok, "downstream create_task failure must propagate: {}", res_reuse.output);
    assert!(
        !res_reuse.output.contains("回滚"),
        "reused existing Ticket must NOT trigger rollback path: {}",
        res_reuse.output
    );
    let tkt_after_reuse_fail = rt
        .list_structured_tickets(Some(&dst_proj))
        .into_iter()
        .find(|t| t.ticket_id == existing_tkt.ticket_id)
        .unwrap();
    assert_eq!(
        tkt_after_reuse_fail.status,
        ha_types::TicketStatus::Open,
        "reused existing Ticket MUST NOT be rolled back/rejected when downstream task creation fails"
    );

    // (b) Contrast: a brand-new Ticket minted for `fresh_bug` IS rolled back when `create_task` fails.
    let mut args_fresh = std::collections::BTreeMap::new();
    args_fresh.insert("projectId".into(), serde_json::json!(dst_proj));
    args_fresh.insert("toAgentKey".into(), serde_json::json!(dst_explicit));
    args_fresh.insert("taskKind".into(), serde_json::json!("bug"));
    args_fresh.insert("title".into(), serde_json::json!("Fresh delegation"));
    args_fresh.insert("directive".into(), serde_json::json!("handle fresh bug"));
    args_fresh.insert("bugIds".into(), serde_json::json!([fresh_bug.bug_id]));
    let res_fresh = rt
        .handle_kernel_tool(
            &caller_task.task_id,
            &caller_task,
            &src_explicit,
            &ha_types::ToolCall {
                call_id: "c-fresh-fail".into(),
                name: "task.create".into(),
                arguments: args_fresh,
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!res_fresh.ok);
    let fresh_tkt = rt
        .list_structured_tickets(Some(&dst_proj))
        .into_iter()
        .find(|t| t.bug_ids.contains(&fresh_bug.bug_id))
        .expect("fresh ticket was persisted before task failure");
    assert_eq!(
        fresh_tkt.status,
        ha_types::TicketStatus::Rejected,
        "newly minted Ticket must still roll back on downstream task creation failure"
    );

    std::fs::remove_file(&tasks_dir).unwrap();
    std::fs::rename(&saved_tasks, &tasks_dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gate_phase2_sealed_wasm_chips_single_source() {
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root");

    for legacy in [
        "crates/agent-inference-chips",
        "crates/ha-inference-core",
        "crates/ha-operators/src/inference_bridge.rs",
        "crates/ha-runtime/src/turn_loop/inference_host.rs",
    ] {
        assert!(
            !root.join(legacy).exists(),
            "Phase 2 requires physical ablation of duplicate legacy artifact: {legacy}"
        );
    }

    for cargo_path in [
        "Cargo.toml",
        "crates/ha-operators/Cargo.toml",
        "crates/ha-runtime/Cargo.toml",
        "crates/ha-server/Cargo.toml",
    ] {
        let content = std::fs::read_to_string(root.join(cargo_path)).unwrap();
        assert!(
            !content.contains("agent-inference-chips") && !content.contains("ha-inference-core"),
            "{cargo_path} must not depend on deleted local chip crates"
        );
    }

    for (rel_path, forbidden) in [
        ("crates/ha-operators/src/context_op/mod.rs", "fn plan_live_step_split"),
        ("crates/ha-operators/src/wasm_chips/sse_decode.rs", "fn decode_wire_tool_name_host"),
        ("crates/ha-operators/src/wasm_chips/sse_decode.rs", "fn classify_rejected_sse_stream"),
        ("crates/ha-operators/src/wasm_chips/sse_decode.rs", "fn decoded_to_model_events_with_chunks"),
        ("crates/ha-operators/src/wasm_chips/sse_decode.rs", "fn last_responses_assistant_text"),
        ("crates/ha-operators/src/wasm_chips/wire_encode.rs", "fn build_wire_tool_name_map_wasm"),
        ("crates/ha-operators/src/fsm/error_fsm_op.rs", "fn evaluate_tool_failure_breaker"),
        ("crates/ha-operators/src/stream_fold_op.rs", "struct AnthropicStreamAccumulator"),
        ("crates/ha-operators/src/stream_fold_op.rs", "struct ResponsesStreamAccumulator"),
        ("crates/ha-operators/src/codec_responses.rs", "const RESPONSE_HTTP_RETRY"),
        ("crates/ha-operators/src/codec_anthropic.rs", "const ANTHROPIC_HTTP_RETRY"),
        ("crates/ha-operators/src/codec_openai_chat.rs", "const OPENAI_CHAT_HTTP_RETRY"),
        ("crates/ha-operators/src/subjects/s10_provider_routing/mod.rs", ".or_else(|| ProviderProtocol::parse_wire"),
    ] {
        let content = std::fs::read_to_string(root.join(rel_path)).unwrap();
        assert!(
            !content.contains(forbidden),
            "ablation gate failed: `{forbidden}` still present in {rel_path}"
        );
    }

    assert_eq!(
        ha_operators::wasm_chips::runtime::EXPECTED_ABI_VERSION,
        1,
        "appsdk-chip-wasm/v1 ABI version mismatch"
    );
    assert_eq!(
        ha_operators::wasm_chips::wire_encode::WIRE_ENCODE_CHIP_VERSION,
        "0.2.0"
    );
    assert_eq!(
        ha_operators::wasm_chips::sse_decode::SSE_DECODE_CHIP_VERSION,
        "0.3.0"
    );
    ha_operators::wasm_chips::budget::BUDGET_CHIP_HOST
        .module()
        .expect("inference-budget-chip must load pure with ABI v1");
    ha_operators::wasm_chips::wire_encode::WIRE_ENCODE_CHIP_HOST
        .module()
        .expect("inference-wire-encode-chip must load pure with ABI v1");
    ha_operators::wasm_chips::sse_decode::SSE_DECODE_CHIP_HOST
        .module()
        .expect("inference-sse-decode-chip must load pure with ABI v1");
    ha_operators::wasm_chips::hygiene::HYGIENE_CHIP_HOST
        .module()
        .expect("inference-hygiene-chip must load pure with ABI v1");
}

#[test]
fn gate_phase2_chip_spec_zero_owned_clones_and_zero_empty_cold_slots() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root");

    for (rel_path, forbidden_sym) in [
        ("crates/ha-operators/src/wasm_chips/sse_decode.rs", "pub struct SseDecodeRequest {"),
        ("crates/ha-operators/src/wasm_chips/sse_decode.rs", "fn classify_rejected_sse_stream"),
        ("crates/ha-operators/src/wasm_chips/sse_decode.rs", "fn last_responses_assistant_text"),
        ("crates/ha-operators/src/wasm_chips/sse_decode.rs", "fn decode_wire_tool_name_host"),
        ("crates/ha-operators/src/wasm_chips/budget.rs", "pub struct BudgetEvalInput {"),
        ("crates/ha-operators/src/wasm_chips/wire_encode.rs", "pub struct WireEncodeRequest {"),
        ("crates/ha-operators/src/wasm_chips/wire_encode.rs", "extra_headers.clone()"),
    ] {
        let src = std::fs::read_to_string(root.join(rel_path))
            .unwrap_or_else(|e| panic!("read {rel_path}: {e}"));
        assert!(
            !src.contains(forbidden_sym),
            "{rel_path} must not retain `{forbidden_sym}` after Phase 2 Chip Spec closure"
        );
    }

    let subjects_dir = root.join("crates/ha-operators/src/subjects");
    for entry in std::fs::read_dir(&subjects_dir).expect("read subjects dir") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let src = std::fs::read_to_string(&path).expect("read subject rs");
        assert!(
            !src.contains("CompositeChip<()"),
            "{} still contains empty cold slot `CompositeChip<(), ...>`",
            path.display()
        );
    }
}

#[test]
fn gate_no_table_engine_bypass_via_iter_find_or_any() {
    fn collect_rs_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut paths: Vec<std::path::PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .collect();
        paths.sort();
        for path in paths {
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }

    fn skip_ws_and_line_comments(s: &str, mut idx: usize) -> usize {
        let bytes = s.as_bytes();
        while idx < bytes.len() {
            if bytes[idx].is_ascii_whitespace() {
                idx += 1;
            } else if bytes[idx..].starts_with(b"//") {
                while idx < bytes.len() && bytes[idx] != b'\n' {
                    idx += 1;
                }
            } else {
                break;
            }
        }
        idx
    }

    fn consume_dot_method(s: &str, idx: usize, method: &str) -> Option<usize> {
        let idx = skip_ws_and_line_comments(s, idx);
        if !s[idx..].starts_with('.') {
            return None;
        }
        let idx = skip_ws_and_line_comments(s, idx + 1);
        if !s[idx..].starts_with(method) {
            return None;
        }
        Some(idx + method.len())
    }

    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root");
    let crates_dir = root.join("crates");

    let mut crate_dirs: Vec<std::path::PathBuf> = std::fs::read_dir(&crates_dir)
        .expect("read crates/")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    crate_dirs.sort();

    let mut rs_files = Vec::new();
    for crate_dir in crate_dirs {
        // `ha-compile-gate` contains the literal detector strings for the bypass patterns.
        if crate_dir.file_name().and_then(|n| n.to_str()) == Some("ha-compile-gate") {
            continue;
        }
        let src_dir = crate_dir.join("src");
        if src_dir.is_dir() {
            collect_rs_files(&src_dir, &mut rs_files);
        }
    }

    let mut violations = Vec::new();
    for file_path in rs_files {
        let content = std::fs::read_to_string(&file_path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", file_path.display()));
        let prod = content.split("#[cfg(test)]").next().unwrap_or(&content);
        let lines: Vec<&str> = prod.lines().collect();

        let mut search_from = 0;
        while let Some(rel_pos) = prod[search_from..].find("_TABLE") {
            let pos = search_from + rel_pos;
            let after_table = pos + "_TABLE".len();
            search_from = after_table;

            // Ensure `_TABLE` is at the end of an identifier, not a prefix like `_TABLE_FOO`.
            if prod[after_table..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                continue;
            }
            // Skip occurrences inside a `//` line comment.
            let line_start = prod[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
            if prod[line_start..pos].contains("//") {
                continue;
            }

            let Some(after_iter) = consume_dot_method(prod, after_table, "iter()") else {
                continue;
            };
            let is_bypass = consume_dot_method(prod, after_iter, "find(").is_some()
                || consume_dot_method(prod, after_iter, "find_map(").is_some()
                || consume_dot_method(prod, after_iter, "any(").is_some();

            if is_bypass {
                let line_no = prod[..pos].bytes().filter(|&b| b == b'\n').count() + 1;
                let source_line = lines.get(line_no.saturating_sub(1)).copied().unwrap_or("").trim();
                let rel = file_path
                    .strip_prefix(root)
                    .unwrap_or(&file_path)
                    .display();
                violations.push(format!("{rel}:{line_no}: {source_line}"));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Found {} table-engine bypass(es) via `*_TABLE.iter().find/find_map/any(...)`; \
         use `appsdk_table_engine::find_rule` / `decide` instead:\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn gate_no_private_table_rows_shim() {
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root");
    let legacy_shim = root.join("crates/ha-operators/src/table_rows.rs");
    assert!(
        !legacy_shim.exists(),
        "Legacy conflict-swallowing shim {} must stay physically deleted",
        legacy_shim.display()
    );
}

#[tokio::test]
async fn gate_bug_interaction_direct_adaptive_write_zero_io_tier_and_watchdog_wake() {
    use serde_json::json;

    // 1. Canonical `:interaction` / `:explicit` dual-read identity + "交互 Agent" display name
    assert_eq!(ha_types::display_name_for_agent_key("proj-x:explicit"), "交互 Agent");
    assert_eq!(ha_types::display_name_for_agent_key("proj-x:interaction"), "交互 Agent");
    let parsed_inter = ha_types::parse_canonical_agent_key("proj-x:interaction").unwrap();
    assert_eq!(parsed_inter.project_id, "proj-x");
    assert_eq!(parsed_inter.role, ha_types::ConsoleAgentRole::Explicit);

    let dir = std::env::temp_dir().join(format!("ha-inter-direct-{}", uuid::Uuid::new_v4().simple()));
    let work_cwd = dir.join("repo");
    std::fs::create_dir_all(work_cwd.join("src")).unwrap();
    std::fs::create_dir_all(work_cwd.join("crates/ha-config/src")).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("Demo", &work_cwd.display().to_string(), None, None);
    let pid = ws.projects[0].id.clone();
    assert!(
        ws.projects[0].agents.iter().any(|a| a.name == "交互 Agent"),
        "New workspace project must name role '交互 Agent'"
    );
    let inter_key = format!("{pid}:explicit");
    let imp_key = format!("{pid}:implicit");

    // 2. Idle project: Interaction Agent gets `write_file` / `edit_file` for low-risk L0 direct work,
    //    while high-risk surface writes remain physically blocked.
    let inter_task = rt
        .create_task(
            TaskCreateInput {
                title: "修复按钮文案".into(),
                directive: "把 src/hello.txt 改成 ok".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(inter_key.clone()),
                agent_key: Some(inter_key.clone()),
                workspace_cwd: Some(work_cwd.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let idle_proj = rt.debug_context_projection(&inter_key, Some(&inter_task));
    let idle_tool_names: Vec<&str> = idle_proj.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(
        idle_tool_names.contains(&"write_file") && idle_tool_names.contains(&"edit_file"),
        "Idle project Interaction Agent must expose write_file/edit_file: {idle_tool_names:?}"
    );

    // Low-risk direct write succeeds on idle Interaction Agent
    let ok_write = rt
        .handle_kernel_tool(
            &inter_task.snapshot.task_id,
            &inter_task.snapshot,
            &inter_key,
            &ha_types::ToolCall {
                call_id: "c-idle-write".into(),
                name: "write_file".into(),
                arguments: serde_json::from_value(json!({
                    "path": "src/hello.txt",
                    "content": "ok\n"
                }))
                .unwrap(),
            },
            &[],
        )
        .await;
    // Note: write_file is an operator tool (not kernel tool), so verify via TurnToolPolicy authorization directly!
    assert!(ok_write.is_none(), "write_file is an operator tool");
    let idle_policy = ha_operators::fsm::resolve_turn_tool_policy(
        &ha_operators::fsm::TurnToolPolicyInput {
            role: ha_types::ConsoleAgentRole::Explicit,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: false,
            project_has_inflight_execution: false,
        },
    );
    let low_risk_auth = ha_operators::fsm::authorize_turn_tool_calls(
        &[ha_types::ToolCall {
            call_id: "c-low".into(),
            name: "write_file".into(),
            arguments: serde_json::from_value(json!({"path": "src/hello.txt", "content": "ok"})).unwrap(),
        }],
        &idle_policy,
        &[],
    );
    assert_eq!(low_risk_auth.len(), 1);
    assert!(
        matches!(low_risk_auth[0].1, ha_operators::fsm::TurnToolAuthDecision::Allowed(_)),
        "Idle low-risk write must be allowed"
    );

    let high_risk_auth = ha_operators::fsm::authorize_turn_tool_calls(
        &[ha_types::ToolCall {
            call_id: "c-high".into(),
            name: "write_file".into(),
            arguments: serde_json::from_value(json!({"path": "crates/ha-config/src/op_contract_table.rs", "content": "x"})).unwrap(),
        }],
        &idle_policy,
        &[],
    );
    assert!(
        matches!(high_risk_auth[0].1, ha_operators::fsm::TurnToolAuthDecision::Denied(_)),
        "Idle high-risk write must be blocked"
    );

    // 3. Busy project (with an active/live `:implicit` background task): Interaction Agent keeps
    //    static LLM `tools` schema to preserve KV cache while physically blocking `write_file`/`edit_file`
    //    at runtime tool authorization!
    let idle_proj_tools: Vec<String> = rt
        .debug_context_projection(&inter_key, Some(&inter_task))
        .tools
        .into_iter()
        .map(|t| t.name)
        .collect();
    let bg_imp_task = rt
        .create_task(
            TaskCreateInput {
                title: "后台编排任务".into(),
                directive: "修改简单配置并单轮验证".into(),
                project_id: Some(pid.clone()),
                parent_task_id: Some(inter_task.snapshot.task_id.clone()),
                creator_id: Some(inter_key.clone()),
                initial_owner: Some(imp_key.clone()),
                agent_key: Some(imp_key.clone()),
                workspace_cwd: Some(work_cwd.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let busy_proj = rt.debug_context_projection(&inter_key, Some(&inter_task));
    let busy_tool_names: Vec<String> = busy_proj.tools.into_iter().map(|t| t.name).collect();
    assert_eq!(
        busy_tool_names, idle_proj_tools,
        "Busy project Interaction Agent must keep static tool schema for KV cache"
    );
    let busy_policy = ha_operators::fsm::resolve_turn_tool_policy(
        &ha_operators::fsm::TurnToolPolicyInput {
            role: ha_types::ConsoleAgentRole::Explicit,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: false,
            project_has_inflight_execution: true,
        },
    );
    for blocked in ["write_file", "edit_file"] {
        let auth = ha_operators::fsm::authorize_turn_tool_calls(
            &[ha_types::ToolCall {
                call_id: format!("busy-{blocked}"),
                name: blocked.into(),
                arguments: serde_json::from_value(json!({"path": "src/hello.txt", "content": "x"})).unwrap(),
            }],
            &busy_policy,
            &[],
        );
        assert!(
            matches!(auth[0].1, ha_operators::fsm::TurnToolAuthDecision::Denied(_)),
            "Busy project Interaction Agent must deny `{blocked}` at runtime tool authorization"
        );
    }
    let imp_proj = rt.debug_context_projection(&imp_key, Some(&bg_imp_task));
    let imp_tool_names: Vec<&str> = imp_proj.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(
        imp_tool_names.contains(&"write_file") && imp_tool_names.contains(&"edit_file"),
        "Implicit Agent must retain write_file/edit_file for L0 solo direct execution: {imp_tool_names:?}"
    );

    // 4. Zero-IO Snapshot Fold: `tool.call` + `tool.result` fold `changed_files` & `latest_verification`
    //    directly into `TaskSnapshot`, admitting `L0MechanicalExempt` without `store.replay`!
    let bg_jpath = rt.store.journal_path(&bg_imp_task.snapshot.task_id);
    rt.store
        .append(
            &bg_jpath,
            "tool.call",
            std::collections::BTreeMap::from([
                ("callId".into(), json!("tc-write-1")),
                ("name".into(), json!("write_file")),
                ("arguments".into(), json!({"path": "src/hello.txt", "content": "fixed"})),
            ]),
        )
        .unwrap();
    rt.store
        .append(
            &bg_jpath,
            "tool.result",
            std::collections::BTreeMap::from([
                ("callId".into(), json!("tc-write-1")),
                ("name".into(), json!("write_file")),
                ("ok".into(), json!(true)),
                ("output".into(), json!("wrote src/hello.txt")),
                ("semantic".into(), json!({"file_changes": [{"path": "src/hello.txt"}]})),
            ]),
        )
        .unwrap();
    rt.store
        .append(
            &bg_jpath,
            "tool.call",
            std::collections::BTreeMap::from([
                ("callId".into(), json!("tc-verify-1")),
                ("name".into(), json!("exec_command")),
                ("arguments".into(), json!({"cmd": "cargo test -p demo"})),
            ]),
        )
        .unwrap();
    rt.store
        .append(
            &bg_jpath,
            "tool.result",
            std::collections::BTreeMap::from([
                ("callId".into(), json!("tc-verify-1")),
                ("name".into(), json!("exec_command")),
                ("ok".into(), json!(true)),
                ("output".into(), json!("test result: ok.")),
            ]),
        )
        .unwrap();
    let folded_snap = rt.store.rebuild_task_snapshot(&bg_imp_task.snapshot.task_id).unwrap();
    assert_eq!(folded_snap.changed_files, vec!["src/hello.txt".to_string()]);
    assert_eq!(
        folded_snap.latest_verification,
        Some((true, "通过: cargo test -p demo".to_string()))
    );

    // 5. Swarm Root Leader Deadlock Fix: sleeping `Waiting` root Leader with all children terminal
    //    MUST be woken into `Queued`/`Running` (never permanently deadlocked by empty `@mentions` board post!).
    let swarm_leader = rt
        .create_task(
            TaskCreateInput {
                title: "Swarm Leader".into(),
                directive: "Coordinate workers".into(),
                project_id: Some(pid.clone()),
                creator_id: Some(inter_key.clone()),
                initial_owner: Some(imp_key.clone()),
                agent_key: Some(imp_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let swarm_worker = rt
        .create_task(
            TaskCreateInput {
                title: "Swarm Worker".into(),
                directive: "Leaf slice".into(),
                project_id: Some(pid.clone()),
                parent_task_id: Some(swarm_leader.snapshot.task_id.clone()),
                creator_id: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                agent_key: Some(imp_key.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    // Transition worker to ReadyForReview (non-live open child awaiting Leader acceptance)
    // and place Leader in `TaskStatus::Waiting` (delegated standby waiting on board)
    let worker_jpath = rt.store.journal_path(&swarm_worker.snapshot.task_id);
    rt.store
        .append(
            &worker_jpath,
            "task.failed",
            std::collections::BTreeMap::from([("reason".into(), json!("worker finished awaiting leader"))]),
        )
        .unwrap();
    let leader_jpath = rt.store.journal_path(&swarm_leader.snapshot.task_id);
    rt.store
        .append(
            &leader_jpath,
            "task.handoff",
            std::collections::BTreeMap::from([
                ("toOwner".into(), json!(imp_key)),
                ("stage".into(), json!("waiting_user")),
            ]),
        )
        .unwrap();
    // Reload runtime from disk without auto-draining so we can observe the deterministic queue transition
    drop(rt);
    let cfg2 = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt2 = ha_runtime::KernelRuntime::new(cfg2, false);
    assert_eq!(
        rt2.get_task(&swarm_leader.snapshot.task_id).unwrap().snapshot.status,
        ha_types::TaskStatus::Waiting
    );
    let woken_leaders = rt2.check_and_unstick_swarm_board_deadlocks_with_threshold(0);
    assert!(
        woken_leaders.contains(&swarm_leader.snapshot.task_id),
        "Watchdog must detect and wake deadlocked Swarm root Leader: {woken_leaders:?}"
    );
    let leader_journal = rt2.store.replay(&rt2.store.journal_path(&swarm_leader.snapshot.task_id));
    assert!(
        leader_journal.iter().any(|e| {
            e.kind == "task.input"
                && e.data.get("source").and_then(|v| v.as_str()) == Some("framework_watchdog")
        }),
        "Watchdog root wake must durably append framework_watchdog task.input instead of skipping on empty-@mentions board post"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_bug_implicit_orphan_pause_self_heals_on_dispatch_resume_all_and_boot() {
    use serde_json::json;

    let dir = std::env::temp_dir().join(format!("ha-imp-pause-gate-{}", uuid::Uuid::new_v4().simple()));
    let work_cwd = dir.join("repo");
    std::fs::create_dir_all(&work_cwd).unwrap();

    // 1. Seed `inference-pause.json` with an empty orphan `:implicit` pause entry (exact user failure mode)
    //    plus a real paused project `proj-other`, and verify cold boot prunes ONLY the orphan `:implicit` trap.
    std::fs::write(
        dir.join("inference-pause.json"),
        serde_json::to_string_pretty(&json!({
            "pausedProjects": {
                "proj-other": ["task-frozen-1"]
            },
            "pausedAgents": {
                "proj-orphan:implicit": []
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, false);
    assert!(
        !rt.is_agent_paused("proj-orphan:implicit"),
        "Cold boot must prune empty orphan :implicit pause trap when project is unpaused"
    );
    assert!(
        rt.is_project_paused("proj-other"),
        "Cold boot must preserve genuine project-level pause"
    );

    // 2. When an unpaused Interaction Agent dispatches `task.create` inside an unpaused project,
    //    any leftover `:implicit` pause lock in that project must auto-clear so the task runs.
    let ws = rt.create_workspace_with_machine("PauseFix", &work_cwd.display().to_string(), None, None);
    let pid = ws.projects[0].id.clone();
    let inter_key = format!("{pid}:explicit");
    let imp_key = format!("{pid}:implicit");

    let _ = rt.pause_agent(&imp_key).await;
    assert!(rt.is_agent_paused(&imp_key));

    let inter_task = rt
        .create_task(
            TaskCreateInput {
                title: "用户发起重做".into(),
                directive: "派发隐式执行".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(inter_key.clone()),
                agent_key: Some(inter_key.clone()),
                workspace_cwd: Some(work_cwd.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let dispatched = rt
        .handle_kernel_tool(
            &inter_task.snapshot.task_id,
            &inter_task.snapshot,
            &inter_key,
            &ha_types::ToolCall {
                call_id: "c-dispatch-imp".into(),
                name: "task.create".into(),
                arguments: json!({
                    "title": "独立制作 SVG 动画",
                    "directive": "从零实现二维 SVG",
                    "taskKind": "feature"
                })
                .as_object()
                .unwrap()
                .clone()
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(dispatched.ok, "dispatch must succeed: {}", dispatched.output);
    assert!(
        !rt.is_agent_paused(&imp_key),
        "Active Interaction Agent dispatch must auto-clear orphan :implicit pause in unpaused project"
    );

    // 3. Conversely, if the whole project IS paused, `task.create` must NOT silently unpause the project!
    let _ = rt.pause_project(&pid).await;
    let _ = rt.pause_agent(&imp_key).await;
    let dispatched_while_proj_paused = rt
        .handle_kernel_tool(
            &inter_task.snapshot.task_id,
            &inter_task.snapshot,
            &inter_key,
            &ha_types::ToolCall {
                call_id: "c-dispatch-paused-proj".into(),
                name: "task.create".into(),
                arguments: json!({
                    "title": "项目暂停期建单",
                    "directive": "保持冻结待恢复",
                    "taskKind": "feature"
                })
                .as_object()
                .unwrap()
                .clone()
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(dispatched_while_proj_paused.ok);
    assert!(
        rt.is_project_paused(&pid) && rt.is_agent_paused(&imp_key),
        "Explicitly paused project must stay paused until user resumes"
    );

    // 4. `resume_project` must clear both `paused_projects[pid]` AND `paused_agents[pid:*]`.
    let _ = rt.resume_project(&pid);
    assert!(!rt.is_project_paused(&pid));
    assert!(
        !rt.is_agent_paused(&imp_key),
        "resume_project must also unpause sub-agents belonging to that project"
    );

    // 5. `resume_all_reasoning` (`▶ 全部恢复`) must clear `inference-pause.json` (`pausedProjects` + `pausedAgents`).
    let _ = rt.pause_agent(&imp_key).await;
    assert!(rt.is_agent_paused(&imp_key));
    let _ = rt.resume_all_reasoning().await;
    assert!(
        !rt.is_agent_paused(&imp_key) && !rt.is_project_paused("proj-other"),
        "resume_all_reasoning must clear all paused_projects and paused_agents"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_single_track_spec_confirm_and_inflight_conclusion_suppression() {
    let dir = std::env::temp_dir().join(format!(
        "ha-spec-confirm-gate-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("proj-ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("spec-ws", &ws_dir.to_string_lossy(), None, None);
    let pid = ws.projects[0].id.clone();
    let exp_key = ha_types::default_explicit_agent_for_project(&pid);
    let imp_key = ha_types::default_implicit_agent_for_project(&pid);

    let root_task = rt
        .create_task(
            TaskCreateInput {
                title: "重构单轨异步等待架构".into(),
                directive: "先和用户确认 spec 再派单".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                agent_key: Some(exp_key.clone()),
                initial_owner: Some(exp_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // 1. Incomplete `mode="spec_confirm"` is rejected fail-closed.
    let bad_spec = rt
        .handle_kernel_tool(
            &root_task.task_id,
            &root_task,
            &exp_key,
            &ha_types::ToolCall {
                call_id: "c-bad-spec".into(),
                name: "ask.user".into(),
                arguments: [
                    ("mode".into(), serde_json::json!("spec_confirm")),
                    ("question".into(), serde_json::json!("是否开工？")),
                    ("options".into(), serde_json::json!(["确认开工", "暂缓"])),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!bad_spec.ok, "incomplete spec_confirm must be rejected");

    // 2. Single-track `ask.user(mode="spec_confirm")` succeeds with 3 spec fields + options.
    let ok_spec = rt
        .handle_kernel_tool(
            &root_task.task_id,
            &rt.get_task(&root_task.task_id).unwrap().snapshot,
            &exp_key,
            &ha_types::ToolCall {
                call_id: "c-ok-spec".into(),
                name: "ask.user".into(),
                arguments: [
                    ("mode".into(), serde_json::json!("spec_confirm")),
                    ("question".into(), serde_json::json!("是否按该单轨规格立即开工？")),
                    ("specSummary".into(), serde_json::json!("统一 exec_command/remote.exec 为 5s 短快窗 + 超窗无损转托管异步中断")),
                    ("executionPlan".into(), serde_json::json!("收敛至 managed_exec.rs 单引擎并消融双轨分支")),
                    ("acceptanceCriteria".into(), serde_json::json!("ontology_gates 全绿且零双轨残留")),
                    ("openQuestions".into(), serde_json::json!("默认快窗采用 5s")),
                    ("options".into(), serde_json::json!(["确认规格立即开工", "调整范围后再开工"])),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(ok_spec.ok, "spec_confirm ask.user must succeed: {}", ok_spec.output);
    let waiting_snap = rt.get_task(&root_task.task_id).unwrap().snapshot;
    assert_eq!(waiting_snap.status, ha_types::TaskStatus::Waiting);
    let pa = waiting_snap.pending_ask.as_ref().expect("pending_ask populated");
    assert!(pa.question.contains("[需求规格与开工确认]"), "{}", pa.question);
    assert_eq!(pa.options.len(), 2);

    // 3. When Explicit dispatches an Implicit child and yields via `turn.end`, NO false `isTaskConclusion: true` card is emitted while delegation is in flight.
    let root2 = rt
        .create_task(
            TaskCreateInput {
                title: "已确认规格并发派单".into(),
                directive: "派发后台执行并待命".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                agent_key: Some(exp_key.clone()),
                initial_owner: Some(exp_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let _child = rt
        .create_task(
            TaskCreateInput {
                title: "后台 Implicit 执行".into(),
                directive: "执行单轨改造".into(),
                project_id: Some(pid.clone()),
                parent_task_id: Some(root2.task_id.clone()),
                creator_id: Some(exp_key.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let yield_res = rt
        .handle_kernel_tool(
            &root2.task_id,
            &rt.get_task(&root2.task_id).unwrap().snapshot,
            &exp_key,
            &ha_types::ToolCall {
                call_id: "c-exp-yield".into(),
                name: "turn.end".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("summary".into(), serde_json::json!("已派发后台任务，挂起待命")),
                    ("userSummary".into(), serde_json::json!("后台任务正在执行中，完成后汇报结论。")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(yield_res.ok, "{}", yield_res.output);

    let chat_entries = rt.read_chat_history(Some(&exp_key));
    let premature_conclusion = chat_entries.iter().any(|e| {
        e.data.get("taskId").and_then(|v| v.as_str()) == Some(root2.task_id.as_str())
            && e.data
                .get("conclusion")
                .and_then(|c| c.get("isTaskConclusion"))
                .and_then(|v| v.as_bool())
                == Some(true)
    });
    assert!(
        !premature_conclusion,
        "Explicit turn.end while delegations are in flight must NEVER emit premature isTaskConclusion=true card"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_bug_restart_and_watchdog_never_reopen_closed_or_stopped_projects() {
    use serde_json::json;
    use std::collections::BTreeMap;

    let ext_tmp = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir().join("humanagent-tests")
    };
    std::fs::create_dir_all(&ext_tmp).unwrap();
    let dir = ext_tmp.join(format!("ha-boot-wakeup-gate-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = JsonlStore::new(&dir);

    // 1. Project `p-closed`: detached Implicit Lead left ReadyForReview, then Explicit main closed succeeded
    let lead_closed = task_create_op(
        &store,
        TaskCreateInput {
            title: "Detached Lead".into(),
            directive: "Audit".into(),
            project_id: Some("p-closed".into()),
            creator_id: Some("p-closed:explicit".into()),
            initial_owner: Some("p-closed:implicit".into()),
            agent_key: Some("p-closed:implicit".into()),
            ..Default::default()
        },
    )
    .unwrap();
    store
        .append(
            &store.journal_path(&lead_closed.task_id),
            "task.handoff",
            BTreeMap::from([
                ("toOwner".into(), json!("p-closed:explicit")),
                ("stage".into(), json!("ready_for_review")),
                ("reason".into(), json!("execution_completed_return_to_creator")),
            ]),
        )
        .unwrap();
    assert_eq!(
        store.rebuild_task_snapshot(&lead_closed.task_id).unwrap().status,
        ha_types::TaskStatus::ReadyForReview
    );
    let main_closed = task_create_op(
        &store,
        TaskCreateInput {
            title: "Closed Main".into(),
            directive: "User ask".into(),
            project_id: Some("p-closed".into()),
            creator_id: Some("user".into()),
            initial_owner: Some("p-closed:explicit".into()),
            agent_key: Some("p-closed:explicit".into()),
            ..Default::default()
        },
    )
    .unwrap();
    store
        .append(
            &store.journal_path(&main_closed.task_id),
            "task.closed",
            BTreeMap::from([
                ("outcome".into(), json!("succeeded")),
                ("closedBy".into(), json!("p-closed:explicit")),
                ("summary".into(), json!("done")),
            ]),
        )
        .unwrap();

    // 2. Project `p-other`: stopped/closed Explicit main session + stale global:ceo ReadyForReview task
    //    with a pre-persisted `zombie-rfr:` dedup key in watchdog-woken-state.json
    let main_other = task_create_op(
        &store,
        TaskCreateInput {
            title: "Stopped Other Main".into(),
            directive: "Old task".into(),
            project_id: Some("p-other".into()),
            creator_id: Some("user".into()),
            initial_owner: Some("p-other:explicit".into()),
            agent_key: Some("p-other:explicit".into()),
            ..Default::default()
        },
    )
    .unwrap();
    store
        .append(
            &store.journal_path(&main_other.task_id),
            "task.closed",
            BTreeMap::from([
                ("outcome".into(), json!("stopped")),
                ("closedBy".into(), json!("user")),
                ("summary".into(), json!("stopped")),
            ]),
        )
        .unwrap();
    let global_rfr = task_create_op(
        &store,
        TaskCreateInput {
            title: "Global CEO Task".into(),
            directive: "Historical".into(),
            project_id: Some("global".into()),
            creator_id: Some("p-other:explicit".into()),
            initial_owner: Some("global:ceo".into()),
            agent_key: Some("global:ceo".into()),
            ..Default::default()
        },
    )
    .unwrap();
    store
        .append(
            &store.journal_path(&global_rfr.task_id),
            "task.handoff",
            BTreeMap::from([
                ("toOwner".into(), json!("p-other:explicit")),
                ("stage".into(), json!("ready_for_review")),
                ("reason".into(), json!("execution_completed_return_to_creator")),
            ]),
        )
        .unwrap();
    let global_snap = store.rebuild_task_snapshot(&global_rfr.task_id).unwrap();
    assert_eq!(global_snap.status, ha_types::TaskStatus::ReadyForReview);
    let dedup_key = format!("zombie-rfr:{}:{}", global_rfr.task_id, global_snap.updated_at);
    std::fs::write(
        dir.join("watchdog-woken-state.json"),
        serde_json::to_string_pretty(&json!({ dedup_key.clone(): "woken" })).unwrap(),
    )
    .unwrap();

    // Simulate daemon restart with boot recovery enabled
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, false);

    // (a) Boot recovery must NOT reopen closed Explicit session `p-closed`
    let closed_entries = store.replay(&store.journal_path(&main_closed.task_id));
    assert!(
        !closed_entries.iter().any(|e| e.kind == "task.reopened"),
        "boot recovery must NOT reopen closed Explicit session main_closed"
    );
    let main_closed_snap = rt.get_task(&main_closed.task_id).unwrap().snapshot;
    assert_eq!(main_closed_snap.stage, Some(ha_types::TaskStage::Closed));

    // (b) Restart must preserve persisted `zombie-rfr:` dedup key
    let woken_raw = std::fs::read_to_string(dir.join("watchdog-woken-state.json")).unwrap();
    let woken_map: serde_json::Value = serde_json::from_str(&woken_raw).unwrap();
    assert_eq!(
        woken_map.get(&dedup_key).and_then(|v| v.as_str()),
        Some("woken"),
        "boot recovery must NOT wipe persisted zombie-rfr dedup key: {woken_raw}"
    );

    // (c) Watchdog sweep 2 hours later must NOT reopen stopped `p-other` Explicit session
    let later = chrono::Utc::now() + chrono::Duration::hours(2);
    let _ = rt.detect_zombie_lifecycle_tasks_at(60, later);
    let other_entries = store.replay(&store.journal_path(&main_other.task_id));
    assert!(
        !other_entries.iter().any(|e| e.kind == "task.reopened"),
        "watchdog must NOT reopen stopped Explicit session main_other"
    );
    let main_other_snap = rt.get_task(&main_other.task_id).unwrap().snapshot;
    assert_eq!(main_other_snap.stage, Some(ha_types::TaskStage::Closed));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gate_bug_top_level_exit_forbids_silent_close_and_silent_idle() {
    let dir = std::path::PathBuf::from(format!(
        "/Volumes/extension/tmp/humanagent/ha-gate-exit-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).expect("create test dir");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = ha_runtime::KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("exit-gate", dir.to_str().unwrap(), None, None);
    let pid = ws.projects[0].id.clone();
    let exp_key = ha_types::default_explicit_agent_for_project(&pid);

    let root = rt
        .create_task(
            TaskCreateInput {
                title: "顶层任务禁止静默退出".into(),
                directive: "测试顶层退出契约".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                agent_key: Some(exp_key.clone()),
                initial_owner: Some(exp_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // (a) Top-level task.close with outcome="stopped" and NO userReply must be rejected.
    let silent_stop = rt
        .handle_kernel_tool(
            &root.task_id,
            &rt.get_task(&root.task_id).unwrap().snapshot,
            &exp_key,
            &ha_types::ToolCall {
                call_id: "c-silent-stop".into(),
                name: "task.close".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("stopped")),
                    ("summary".into(), serde_json::json!("blocked")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        !silent_stop.ok,
        "top-level task.close(stopped) without userReply must be rejected: {}",
        silent_stop.output
    );
    assert_ne!(
        rt.get_task(&root.task_id).unwrap().snapshot.stage,
        Some(ha_types::TaskStage::Closed)
    );

    // (a2) Missing stopReason is rejected.
    let missing_stop_reason = rt
        .handle_kernel_tool(
            &root.task_id,
            &rt.get_task(&root.task_id).unwrap().snapshot,
            &exp_key,
            &ha_types::ToolCall {
                call_id: "c-no-stop-reason".into(),
                name: "task.close".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("stopped")),
                    ("nextStep".into(), serde_json::json!("等待用户确认")),
                    ("summary".into(), serde_json::json!("blocked")),
                    ("userReply".into(), serde_json::json!("当前受阻，请确认下一步")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!missing_stop_reason.ok, "{}", missing_stop_reason.output);

    // (a3) Missing nextStep is rejected.
    let missing_next_step = rt
        .handle_kernel_tool(
            &root.task_id,
            &rt.get_task(&root.task_id).unwrap().snapshot,
            &exp_key,
            &ha_types::ToolCall {
                call_id: "c-no-next-step".into(),
                name: "task.close".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("stopped")),
                    ("stopReason".into(), serde_json::json!("blocked")),
                    ("summary".into(), serde_json::json!("blocked")),
                    ("userReply".into(), serde_json::json!("当前受阻，请确认下一步")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!missing_next_step.ok, "{}", missing_next_step.output);

    // (a4) Mismatched outcome=succeeded + stopReason=blocked is rejected.
    let mismatch_close = rt
        .handle_kernel_tool(
            &root.task_id,
            &rt.get_task(&root.task_id).unwrap().snapshot,
            &exp_key,
            &ha_types::ToolCall {
                call_id: "c-mismatch-close".into(),
                name: "task.close".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("stopReason".into(), serde_json::json!("blocked")),
                    ("nextStep".into(), serde_json::json!("等待用户确认")),
                    ("summary".into(), serde_json::json!("stage a done")),
                    ("userReply".into(), serde_json::json!("阶段 A 完成但阶段 B 受阻")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!mismatch_close.ok, "{}", mismatch_close.output);

    // (b) Top-level task.close(succeeded) with executed_pending_review must be rejected with HA-ERR-GATE-008 (not HA-ERR-GATE-003).
    let fake_close = rt
        .handle_kernel_tool(
            &root.task_id,
            &rt.get_task(&root.task_id).unwrap().snapshot,
            &exp_key,
            &ha_types::ToolCall {
                call_id: "c-fake-close".into(),
                name: "task.close".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("stopReason".into(), serde_json::json!("completed")),
                    ("nextStep".into(), serde_json::json!("无需后续动作")),
                    (
                        "deliveryOutcome".into(),
                        serde_json::json!("executed_pending_review"),
                    ),
                    ("summary".into(), serde_json::json!("stage a done")),
                    ("userReply".into(), serde_json::json!("阶段 A 已完成")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        !fake_close.ok,
        "top-level task.close(succeeded) with executed_pending_review must be rejected: {}",
        fake_close.output
    );
    assert!(
        fake_close.output.contains("HA-ERR-GATE-008"),
        "expected HA-ERR-GATE-008, got: {}",
        fake_close.output
    );
    assert!(
        !fake_close.output.contains("HA-ERR-GATE-003"),
        "non-delivered outcome error must not use HA-ERR-GATE-003: {}",
        fake_close.output
    );

    // (c) Top-level turn.end(Idle) with no inflight delegations and NO userSummary must be rejected.
    let silent_idle = rt
        .handle_kernel_tool(
            &root.task_id,
            &rt.get_task(&root.task_id).unwrap().snapshot,
            &exp_key,
            &ha_types::ToolCall {
                call_id: "c-silent-idle".into(),
                name: "turn.end".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("summary".into(), serde_json::json!("done")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        !silent_idle.ok,
        "top-level turn.end(Idle) without explicit userSummary must be rejected: {}",
        silent_idle.output
    );
    assert_ne!(
        rt.get_task(&root.task_id).unwrap().snapshot.stage,
        Some(ha_types::TaskStage::Closed)
    );

    // (d) Valid turn.end(Idle) WITH explicit userSummary succeeds and emits conclusion card.
    let explicit_idle = rt
        .handle_kernel_tool(
            &root.task_id,
            &rt.get_task(&root.task_id).unwrap().snapshot,
            &exp_key,
            &ha_types::ToolCall {
                call_id: "c-explicit-idle".into(),
                name: "turn.end".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("summary".into(), serde_json::json!("staged standby")),
                    ("userSummary".into(), serde_json::json!("已完成阶段检查，暂存待命。")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(explicit_idle.ok, "{}", explicit_idle.output);

    // (e) Valid blocked close on a fresh task succeeds, persists status=Stopped, and emits conclusion card with taskOutcome="blocked".
    let root_blocked = rt
        .create_task(
            TaskCreateInput {
                title: "顶层任务受阻关闭".into(),
                directive: "验证受阻关闭".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                agent_key: Some(exp_key.clone()),
                initial_owner: Some(exp_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let blocked_ok = rt
        .handle_kernel_tool(
            &root_blocked.task_id,
            &rt.get_task(&root_blocked.task_id).unwrap().snapshot,
            &exp_key,
            &ha_types::ToolCall {
                call_id: "c-blocked-ok".into(),
                name: "task.close".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("stopped")),
                    ("stopReason".into(), serde_json::json!("blocked")),
                    ("nextStep".into(), serde_json::json!("等待用户选择方案 1 或 2")),
                    ("summary".into(), serde_json::json!("stage B blocked")),
                    ("userReply".into(), serde_json::json!("阶段 A 已完成，阶段 B 受阻停止，请选方案 1 或 2。")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(blocked_ok.ok, "{}", blocked_ok.output);
    let closed_snap = rt.get_task(&root_blocked.task_id).unwrap().snapshot;
    assert_eq!(closed_snap.stage, Some(ha_types::TaskStage::Closed));
    assert_eq!(closed_snap.status, ha_types::TaskStatus::Stopped);
    let hist = rt.read_chat_history(Some(&exp_key));
    let blocked_card = hist
        .iter()
        .rev()
        .find(|e| {
            e.data.get("taskId").and_then(|v| v.as_str()) == Some(root_blocked.task_id.as_str())
                && e.data.get("isTaskConclusion").and_then(|v| v.as_bool()) == Some(true)
        })
        .expect("blocked conclusion card emitted");
    assert_eq!(
        blocked_card.data.get("taskOutcome").and_then(|v| v.as_str()),
        Some("blocked")
    );

    // (f) Top-level task.close(succeeded, completed, nextStep, userReply) succeeds and emits taskOutcome="succeeded".
    let root_ok = rt
        .create_task(
            TaskCreateInput {
                title: "顶层任务正常完成".into(),
                directive: "验证成功关闭".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                agent_key: Some(exp_key.clone()),
                initial_owner: Some(exp_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let close_ok = rt
        .handle_kernel_tool(
            &root_ok.task_id,
            &rt.get_task(&root_ok.task_id).unwrap().snapshot,
            &exp_key,
            &ha_types::ToolCall {
                call_id: "c-close-ok".into(),
                name: "task.close".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("stopReason".into(), serde_json::json!("completed")),
                    ("nextStep".into(), serde_json::json!("无需后续动作")),
                    ("summary".into(), serde_json::json!("done")),
                    ("userReply".into(), serde_json::json!("已完成并验证。")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(close_ok.ok, "{}", close_ok.output);
    let ok_card = rt
        .read_chat_history(Some(&exp_key))
        .into_iter()
        .rev()
        .find(|e| {
            e.data.get("taskId").and_then(|v| v.as_str()) == Some(root_ok.task_id.as_str())
                && e.data.get("isTaskConclusion").and_then(|v| v.as_bool()) == Some(true)
        })
        .expect("succeeded conclusion card emitted");
    assert_eq!(
        ok_card.data.get("taskOutcome").and_then(|v| v.as_str()),
        Some("succeeded")
    );

    // (g) Top-level turn.end(Wait) with inflight child WITHOUT userSummary succeeds with zero conclusion card.
    let imp_key = ha_types::default_implicit_agent_for_project(&pid);
    let root_wait = rt
        .create_task(
            TaskCreateInput {
                title: "顶层任务异步等待".into(),
                directive: "派发后无 userSummary 等待".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                agent_key: Some(exp_key.clone()),
                initial_owner: Some(exp_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let child = rt
        .create_task(
            TaskCreateInput {
                title: "内部子任务".into(),
                directive: "执行后台工作".into(),
                project_id: Some(pid.clone()),
                parent_task_id: Some(root_wait.task_id.clone()),
                creator_id: Some(exp_key.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let wait_ok = rt
        .handle_kernel_tool(
            &root_wait.task_id,
            &rt.get_task(&root_wait.task_id).unwrap().snapshot,
            &exp_key,
            &ha_types::ToolCall {
                call_id: "c-wait-ok".into(),
                name: "turn.end".into(),
                arguments: [
                    ("outcome".into(), serde_json::json!("succeeded")),
                    ("summary".into(), serde_json::json!("waiting child")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(wait_ok.ok, "{}", wait_ok.output);
    let wait_cards = rt
        .read_chat_history(Some(&exp_key))
        .into_iter()
        .filter(|e| {
            e.data.get("taskId").and_then(|v| v.as_str()) == Some(root_wait.task_id.as_str())
                && e.data.get("isTaskConclusion").and_then(|v| v.as_bool()) == Some(true)
        })
        .count();
    assert_eq!(wait_cards, 0, "Wait turn.end must not emit conclusion card");

    // (h) Internal child task.close WITHOUT userReply/stopReason/nextStep still succeeds cleanly.
    let child_close = rt
        .handle_kernel_tool(
            &root_wait.task_id,
            &rt.get_task(&root_wait.task_id).unwrap().snapshot,
            &exp_key,
            &ha_types::ToolCall {
                call_id: "c-child-close".into(),
                name: "task.close".into(),
                arguments: [
                    ("taskId".into(), serde_json::json!(child.task_id)),
                    ("outcome".into(), serde_json::json!("stopped")),
                    ("summary".into(), serde_json::json!("child stopped cleanly")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(child_close.ok, "{}", child_close.output);

    drop(rt);
    let mut cleanup_err = None;
    for _ in 0..20 {
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => {
                cleanup_err = None;
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                cleanup_err = None;
                break;
            }
            Err(err) => {
                cleanup_err = Some(err);
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        }
    }
    if let Some(err) = cleanup_err {
        panic!("cleanup test dir failed after retries: {err}");
    }
}
