//! Focused blackbox tests for Phase 1 (Execution Mainline Unification):
//! 1. Parent vs explicit `taskKind` conflict rejected fail-closed with zero writes.
//! 2. Cross-project delegation preserves `dependsOn` + `dependencyRequirements` (never silently
//!    cleared), rejects missing dep before ticket minting, and keeps waiting task from starting.
//! 3. Stale version and opposite Manager decision produce zero journal writes.
//! 4. Duplicate `task.accept` delivery replay releases dependents at most once (and crash-gap
//!    replay still releases an unreleased dependent once).
//! 5. `Succeeded`-awaiting-`Verified` retains Wait-For Graph edge & stays queued without starting
//!    a Runtime; terminal upstream with no future producer fails downstream explicitly with
//!    `upstream_dependency_unrecoverable_no_producer` and explicit `recoveryOwner`.
//! 6. Table rule conflicts (`TABLE_RULE_AMBIGUOUS`) are explicitly rejected.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::dag_sched_op::{
    evaluate_dependency_wait_edge_with_tables, DependencyReadiness, DependencyWaitEdgeRule,
    DependencyWaitReason, UpstreamProducerAvailability, DEPENDENCY_WAIT_EDGE_TABLE,
    UPSTREAM_PRODUCER_AVAILABILITY_TABLE,
};
use ha_operators::fsm::dispatch_policy_op::{
    evaluate_task_create_dispatch_plan_with_tables, DependencyPolicy, DependencyPolicyRule,
    DispatchDeliveryMode, DispatchScopeKind, TaskCreateDispatchFacts, TaskCreateDispatchTables,
    TaskKindSource, DEPENDENCY_POLICY_TABLE,
};
use ha_operators::fsm::task_fsm_op::{
    evaluate_manager_handoff_decision_with_rules, ManagerHandoffFacts, ManagerHandoffOp,
    ManagerHandoffRule, ManagerHandoffVerdict, PriorManagerDecisionState,
    MANAGER_HANDOFF_DECISION_TABLE,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, BugKind,
    DeliveryOutcome, DependencyRequirement, SubagentRole, TaskKind, TaskStage, TaskStatus,
    ToolCall,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn boot_runtime(tag: &str) -> (Arc<KernelRuntime>, TempDirGuard) {
    let dir = std::env::temp_dir().join(format!(
        "ha-dispatch-mgr-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, true), TempDirGuard(dir))
}

fn args(value: Value) -> BTreeMap<String, Value> {
    value
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

#[tokio::test]
async fn parent_vs_explicit_task_kind_conflict_rejects_with_zero_writes() {
    let (rt, guard) = boot_runtime("kind-conflict");
    let ws_dir = guard.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("KindConflictWS", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    let bug = rt
        .create_bug(
            Some(&proj_id),
            BugKind::Bug,
            "父任务调试档案",
            "测试显式 taskKind 与父任务冲突",
            Some("P1"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Debug Leader".into(),
                directive: "修复故障".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                creator_id: Some(default_explicit_agent_for_project(&proj_id)),
                workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                task_kind: Some(TaskKind::Debug),
                bug_ids: vec![bug.bug_id.clone()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let tasks_before = rt.list_tasks(None).len();
    let tickets_before = rt.list_structured_tickets(None).len();

    // 1. Worker under Debug parent passing another engineering kind ("feature") or lightweight ("search")
    //    succeeds and internally inherits parent TaskKind instead of rejecting the agent call.
    let worker_feature = rt
        .handle_kernel_tool(
            &parent.task_id,
            &parent,
            &implicit_key,
            &ToolCall {
                call_id: "c-worker-kind-feature".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "title": "内部归位工程 Worker",
                    "directive": "自动继承父类型",
                    "role": "worker",
                    "taskKind": "feature",
                    "bugIds": [bug.bug_id],
                    "deferred": true,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        worker_feature.ok,
        "worker subtask with explicit engineering kind must resolve internally to parent kind: {}",
        worker_feature.output
    );
    let worker_feature_id = serde_json::from_str::<Value>(&worker_feature.output).unwrap()["snapshot"]["taskId"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(rt.get_task(&worker_feature_id).unwrap().snapshot.task_kind, parent.task_kind);

    let worker_search = rt
        .handle_kernel_tool(
            &parent.task_id,
            &parent,
            &implicit_key,
            &ToolCall {
                call_id: "c-worker-kind-search".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "title": "只读调研 Worker",
                    "directive": "标为 search 应内部正常放行",
                    "role": "worker",
                    "taskKind": "search",
                    "deferred": true,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        worker_search.ok,
        "worker subtask under engineering parent passing search must resolve internally: {}",
        worker_search.output
    );

    // 2. Read-only Reviewer passing "debug" succeeds and resolves internally to Search
    let reviewer_managed = rt
        .handle_kernel_tool(
            &parent.task_id,
            &parent,
            &implicit_key,
            &ToolCall {
                call_id: "c-reviewer-kind-managed".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "title": "内部归位 Reviewer",
                    "directive": "只读角色由内部自动归类为 Search",
                    "role": "reviewer",
                    "taskKind": "debug",
                    "deferred": true,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        reviewer_managed.ok,
        "readonly reviewer passing debug taskKind must resolve internally to Search: {}",
        reviewer_managed.output
    );
    let reviewer_managed_id = serde_json::from_str::<Value>(&reviewer_managed.output).unwrap()["snapshot"]["taskId"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        rt.get_task(&reviewer_managed_id).unwrap().snapshot.task_kind,
        Some(TaskKind::Search)
    );

    // 3. Explicit taskKind takes precedence over legacy gateTier alias cleanly
    let gate_precedence = rt
        .handle_kernel_tool(
            &parent.task_id,
            &parent,
            &implicit_key,
            &ToolCall {
                call_id: "c-gate-tier-precedence".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "title": "兼容 gateTier",
                    "directive": "taskKind 与 gateTier 不一致时以 taskKind 为准",
                    "role": "worker",
                    "taskKind": "debug",
                    "gateTier": "fast",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        gate_precedence.ok,
        "taskKind must take precedence over legacy gateTier alias: {}",
        gate_precedence.output
    );
    let gate_tid = serde_json::from_str::<serde_json::Value>(&gate_precedence.output).unwrap()["taskId"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        rt.get_task(&gate_tid).unwrap().snapshot.task_kind,
        Some(TaskKind::Debug)
    );

    // 3b. Lightweight parent + engineering worker -> privilege escalation MUST still fail closed
    let fast_parent = rt
        .create_task(
            TaskCreateInput {
                title: "轻量父任务".into(),
                directive: "纯调研问题".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                creator_id: Some(default_explicit_agent_for_project(&proj_id)),
                workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let privilege_escalation = rt
        .handle_kernel_tool(
            &fast_parent.task_id,
            &fast_parent,
            &implicit_key,
            &ToolCall {
                call_id: "c-privilege-escalation".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "title": "越权升格 Worker",
                    "directive": "禁止轻量父任务升格工程类型",
                    "role": "worker",
                    "taskKind": "debug",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        !privilege_escalation.ok && privilege_escalation.output.contains("三层类别耦合拒绝"),
        "lightweight parent to engineering worker must fail closed: {}",
        privilege_escalation.output
    );

    assert_eq!(
        rt.list_tasks(None).len(),
        tasks_before + 5,
        "only valid managed spawns + gateTier precedence + fast parent should exist; rejected spawns create zero tasks"
    );
    assert_eq!(
        rt.list_structured_tickets(None).len(),
        tickets_before,
        "subagent spawns must mint zero tickets"
    );

    // 4. Omitting taskKind on Worker inherits parent worktree & taskKind cleanly with soft writeScope
    let worker_ok = rt
        .handle_kernel_tool(
            &parent.task_id,
            &parent,
            &implicit_key,
            &ToolCall {
                call_id: "c-worker-inherit-ok".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "title": "继承父类型与工作树 Worker",
                    "directive": "在共享工作树中修改",
                    "role": "worker",
                    "writeScope": ["crates/ha-runtime/src/dispatch/task/create.rs"],
                    "deferred": true,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(worker_ok.ok, "matching inherited worker must succeed: {}", worker_ok.output);
    let created_tid = serde_json::from_str::<Value>(&worker_ok.output).unwrap()["snapshot"]["taskId"]
        .as_str()
        .unwrap()
        .to_string();
    let created_snap = rt.get_task(&created_tid).unwrap().snapshot;
    assert_eq!(created_snap.task_kind, Some(TaskKind::Debug));
    assert_eq!(created_snap.workspace_cwd, parent.workspace_cwd);
    assert_eq!(
        created_snap.write_scope,
        vec!["crates/ha-runtime/src/dispatch/task/create.rs".to_string()]
    );
}

#[tokio::test]
async fn cross_project_dispatch_preserves_dependencies_and_waits_without_starting_runtime() {
    let (rt, guard) = boot_runtime("cross-dep-preserve");
    let dir_a = guard.0.join("proj-a");
    let dir_b = guard.0.join("proj-b");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    let ws_a = rt.create_workspace_with_machine("ProjA", &dir_a.to_string_lossy(), None, None);
    let ws_b = rt.create_workspace_with_machine("ProjB", &dir_b.to_string_lossy(), None, None);
    let proj_a = ws_a.projects[0].id.clone();
    let proj_b = ws_b.projects[0].id.clone();
    let a_explicit = default_explicit_agent_for_project(&proj_a);
    let b_explicit = default_explicit_agent_for_project(&proj_b);

    let a_main = rt
        .create_task(
            TaskCreateInput {
                title: "ProjA Explicit Main".into(),
                directive: "坐标发起跨项目委托".into(),
                project_id: Some(proj_a.clone()),
                agent_key: Some(a_explicit.clone()),
                initial_owner: Some(a_explicit.clone()),
                creator_id: Some("user".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // Pre-existing shared main session on ProjB (must NOT swallow dependency-gated dispatch!)
    let b_main = rt
        .create_task(
            TaskCreateInput {
                title: "ProjB Explicit Main".into(),
                directive: "ProjB 主会话".into(),
                project_id: Some(proj_b.clone()),
                agent_key: Some(b_explicit.clone()),
                initial_owner: Some(b_explicit.clone()),
                creator_id: Some("user".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // Upstream prerequisite task still Running (not yet Accepted/Verified)
    let upstream = rt
        .create_task(
            TaskCreateInput {
                title: "Upstream prerequisite".into(),
                directive: "前置任务正在运行".into(),
                project_id: Some(proj_a.clone()),
                agent_key: Some(default_implicit_agent_for_project(&proj_a)),
                initial_owner: Some(default_implicit_agent_for_project(&proj_a)),
                creator_id: Some(a_explicit.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // 1. Cross-project dispatch with nonexistent dep MUST fail before minting any ticket
    let tickets_before = rt.list_structured_tickets(None).len();
    let bad_cross = rt
        .handle_kernel_tool(
            &a_main.task_id,
            &a_main,
            &a_explicit,
            &ToolCall {
                call_id: "c-cross-missing-dep".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "title": "跨项目缺失依赖",
                    "directive": "应拒绝而非清空依赖",
                    "toAgentKey": b_explicit,
                    "taskKind": "fast",
                    "dependsOn": ["task-nonexistent-999"],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        !bad_cross.ok,
        "cross-project dispatch with nonexistent dep must fail closed instead of silently clearing dependsOn: {}",
        bad_cross.output
    );
    assert_eq!(
        rt.list_structured_tickets(None).len(),
        tickets_before,
        "rejected cross-project dispatch must mint zero tickets"
    );

    // 2. Live DAG staging: unfinished `dependsOn` on an active cross-project upstream is now
    //    allowed to stage cleanly (minting its ticket and staying queued until `Accepted`),
    //    while dead/missing upstreams remain rejected fail-closed above.
    let early_cross = rt
        .handle_kernel_tool(
            &a_main.task_id,
            &a_main,
            &a_explicit,
            &ToolCall {
                call_id: "c-cross-early-dep".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "title": "过早跨项目委托",
                    "directive": "前置未验收前允许挂接等待上游完成",
                    "toAgentKey": b_explicit,
                    "taskKind": "fast",
                    "dependsOn": [upstream.task_id.clone()],
                    "dependencyRequirements": { (upstream.task_id.clone()): "accepted" },
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        early_cross.ok,
        "staging cross-project dependency on active upstream must succeed under live DAG: {}",
        early_cross.output
    );
    let early_cross_tid = serde_json::from_str::<Value>(&early_cross.output).unwrap()["snapshot"]["taskId"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(rt.list_structured_tickets(None).len(), tickets_before + 1);
    assert!(
        !rt.store
            .replay(&rt.store.journal_path(&early_cross_tid))
            .iter()
            .any(|e| e.kind == "task.started"),
        "staged cross-project task must not start before upstream satisfies Accepted"
    );

    let a_implicit = default_implicit_agent_for_project(&proj_a);
    let up_submit = rt
        .handle_kernel_tool(
            &upstream.task_id,
            &upstream,
            &a_implicit,
            &ToolCall {
                call_id: "c-up-submit".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "deliveryOutcome": "executed_pending_review",
                    "summary": "前置任务已完成提交"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(up_submit.ok, "upstream submit failed: {}", up_submit.output);
    let up_after = rt.get_task(&upstream.task_id).unwrap().snapshot;
    let up_ckpt = up_after.checkpoint.as_ref().unwrap().checkpoint_id.clone();
    let up_accept = rt
        .handle_kernel_tool(
            &a_main.task_id,
            &a_main,
            &a_explicit,
            &ToolCall {
                call_id: "c-up-accept".into(),
                name: "task.accept".into(),
                arguments: args(json!({
                    "taskId": upstream.task_id,
                    "deliveryEventId": up_ckpt,
                    "deliveryVersion": up_after.delivery_version,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(up_accept.ok, "upstream accept failed: {}", up_accept.output);

    let ok_cross = rt
        .handle_kernel_tool(
            &a_main.task_id,
            &a_main,
            &a_explicit,
            &ToolCall {
                call_id: "c-cross-valid-dep".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "title": "跨项目依赖保留委托",
                    "directive": "前置已验收后实时派发并保留依赖血缘",
                    "toAgentKey": b_explicit,
                    "taskKind": "fast",
                    "dependsOn": [upstream.task_id.clone()],
                    "dependencyRequirements": { (upstream.task_id.clone()): "accepted" },
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        ok_cross.ok,
        "cross-project dispatch with satisfied dependency must succeed: {}",
        ok_cross.output
    );
    let delegated_tid = serde_json::from_str::<Value>(&ok_cross.output).unwrap()["snapshot"]["taskId"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(
        delegated_tid, b_main.task_id,
        "dependency-gated cross-project dispatch must not drop dependencies into shared main session"
    );
    let delegated = rt.store.rebuild_task_snapshot(&delegated_tid).unwrap();
    assert_eq!(
        delegated.depends_on,
        vec![upstream.task_id.clone()],
        "cross-project dependsOn must be preserved durably"
    );
    assert_eq!(
        delegated.dependency_requirements.get(&upstream.task_id),
        Some(&DependencyRequirement::Accepted),
        "cross-project dependencyRequirements must be preserved durably"
    );
    assert!(
        !rt.store
            .replay(&rt.store.journal_path(&delegated_tid))
            .iter()
            .any(|e| e.kind == "task.started"),
        "test created cross-project ticket without auto-running external runtime yet"
    );
}

#[tokio::test]
async fn manager_stale_version_opposite_decision_zero_write_and_duplicate_replay_releases_once() {
    let (rt, guard) = boot_runtime("mgr-handoff-table");
    let ws_dir = guard.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("MgrHandoffWS", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let mgr_key = default_implicit_agent_for_project(&proj_id);

    let manager = rt
        .create_task(
            TaskCreateInput {
                title: "Manager".into(),
                directive: "协调验收".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(mgr_key.clone()),
                initial_owner: Some(mgr_key.clone()),
                creator_id: Some(mgr_key.clone()),
                task_kind: Some(TaskKind::Fast),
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
                title: "Submitted Worker".into(),
                directive: "交付等待验收".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(manager.task_id.clone()),
                manager_id: Some(mgr_key.clone()),
                creator_id: Some(mgr_key.clone()),
                agent_key: Some(mgr_key.clone()),
                initial_owner: Some(mgr_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                requires_manager_acceptance: true,
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let dependent = rt
        .create_task(
            TaskCreateInput {
                title: "Waiting Dependent".into(),
                directive: "等待 worker 验收".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(manager.task_id.clone()),
                manager_id: Some(mgr_key.clone()),
                creator_id: Some(mgr_key.clone()),
                agent_key: Some(mgr_key.clone()),
                initial_owner: Some(mgr_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                depends_on: vec![worker.task_id.clone()],
                dependency_requirements: BTreeMap::from([(
                    worker.task_id.clone(),
                    DependencyRequirement::Accepted,
                )]),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // Worker submits result -> ReadyForReview
    let submit = rt
        .handle_kernel_tool(
            &worker.task_id,
            &worker,
            &mgr_key,
            &ToolCall {
                call_id: "c-submit".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "summary": "submitted v1"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(submit.ok, "worker turn.end failed: {}", submit.output);

    let submitted_snap = rt.get_task(&worker.task_id).unwrap().snapshot;
    assert_eq!(submitted_snap.status, TaskStatus::ReadyForReview);
    let ev_id = submitted_snap.checkpoint.as_ref().unwrap().checkpoint_id.clone();
    let ver = submitted_snap.delivery_version;
    let worker_journal_path = rt.store.journal_path(&worker.task_id);
    let dep_journal_path = rt.store.journal_path(&dependent.task_id);

    // 1. Stale deliveryVersion -> explicit refusal, ZERO writes
    let len_before_stale = rt.store.replay(&worker_journal_path).len();
    let stale_res = rt
        .handle_kernel_tool(
            &manager.task_id,
            &manager,
            &mgr_key,
            &ToolCall {
                call_id: "c-stale".into(),
                name: "task.accept".into(),
                arguments: args(json!({
                    "taskId": worker.task_id,
                    "deliveryEventId": ev_id,
                    "deliveryVersion": ver + 99,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!stale_res.ok, "stale version must be refused");
    assert_eq!(
        rt.store.replay(&worker_journal_path).len(),
        len_before_stale,
        "stale version refusal must write ZERO journal entries"
    );

    // 2. Accept once -> releases dependent once
    let acc1 = rt
        .handle_kernel_tool(
            &manager.task_id,
            &manager,
            &mgr_key,
            &ToolCall {
                call_id: "c-acc-1".into(),
                name: "task.accept".into(),
                arguments: args(json!({
                    "taskId": worker.task_id,
                    "deliveryEventId": ev_id,
                    "deliveryVersion": ver,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(acc1.ok, "first accept must succeed: {}", acc1.output);
    let len_after_acc1 = rt.store.replay(&worker_journal_path).len();
    let dep_queued_after_acc1 = rt
        .store
        .replay(&dep_journal_path)
        .iter()
        .filter(|e| e.kind == "task.queued")
        .count();

    // 3. Opposite decision (`task.reject`) for same (deliveryEventId, deliveryVersion) -> refused, ZERO writes
    let opp_res = rt
        .handle_kernel_tool(
            &manager.task_id,
            &manager,
            &mgr_key,
            &ToolCall {
                call_id: "c-opposite".into(),
                name: "task.reject".into(),
                arguments: args(json!({
                    "taskId": worker.task_id,
                    "deliveryEventId": ev_id,
                    "deliveryVersion": ver,
                    "reason": "cannot flip accepted delivery",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!opp_res.ok, "opposite Manager decision must be rejected");
    assert_eq!(
        rt.store.replay(&worker_journal_path).len(),
        len_after_acc1,
        "opposite decision must write ZERO journal entries"
    );

    // 4. Duplicate replay of `task.accept` -> idempotent noop, ZERO extra decisions, ZERO extra wakes
    let acc_replay = rt
        .handle_kernel_tool(
            &manager.task_id,
            &manager,
            &mgr_key,
            &ToolCall {
                call_id: "c-acc-replay".into(),
                name: "task.accept".into(),
                arguments: args(json!({
                    "taskId": worker.task_id,
                    "deliveryEventId": ev_id,
                    "deliveryVersion": ver,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(acc_replay.ok && acc_replay.output.contains("\"replayed\":true"));
    assert_eq!(
        rt.store.replay(&worker_journal_path).len(),
        len_after_acc1,
        "replaying task.accept must write ZERO extra entries to worker journal"
    );
    assert_eq!(
        rt.store
            .replay(&dep_journal_path)
            .iter()
            .filter(|e| e.kind == "task.queued")
            .count(),
        dep_queued_after_acc1,
        "replaying task.accept must NOT release or re-enqueue dependent a second time"
    );
}

#[tokio::test]
async fn succeeded_awaiting_verified_waits_without_runtime_and_dead_producer_fails_explicitly() {
    let (rt, guard) = boot_runtime("wait-graph-dead-producer");
    let ws_dir = guard.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("WaitGraphWS", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let mgr_key = default_implicit_agent_for_project(&proj_id);

    // 1. Upstream is submitted -> Manager accepts (`Succeeded` + `Executing`, NOT `Verified`).
    //    Downstream waiting on `Verified` must stay Queued and NEVER start a Runtime.
    let mgr_task = rt
        .create_task(
            TaskCreateInput {
                title: "Manager root".into(),
                directive: "驱动验收与关闭".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(mgr_key.clone()),
                initial_owner: Some(mgr_key.clone()),
                creator_id: Some(mgr_key.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let upstream_unverified = rt
        .create_task(
            TaskCreateInput {
                title: "Accepted but unverified".into(),
                directive: "已验收未终态核验".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(mgr_task.task_id.clone()),
                manager_id: Some(mgr_key.clone()),
                creator_id: Some(mgr_key.clone()),
                agent_key: Some(mgr_key.clone()),
                initial_owner: Some(mgr_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                requires_manager_acceptance: true,
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let submitted = rt
        .handle_kernel_tool(
            &upstream_unverified.task_id,
            &upstream_unverified,
            &mgr_key,
            &ToolCall {
                call_id: "c-submit-unverified".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "summary": "submitted for acceptance"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(submitted.ok, "submit failed: {}", submitted.output);
    let submitted_snap = rt.get_task(&upstream_unverified.task_id).unwrap().snapshot;
    let accepted = rt
        .handle_kernel_tool(
            &mgr_task.task_id,
            &mgr_task,
            &mgr_key,
            &ToolCall {
                call_id: "c-accept-unverified".into(),
                name: "task.accept".into(),
                arguments: args(json!({
                    "taskId": upstream_unverified.task_id,
                    "deliveryEventId": submitted_snap.checkpoint.as_ref().unwrap().checkpoint_id,
                    "deliveryVersion": submitted_snap.delivery_version,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(accepted.ok, "accept failed: {}", accepted.output);
    let accepted_snap = rt.get_task(&upstream_unverified.task_id).unwrap().snapshot;
    assert_eq!(accepted_snap.status, TaskStatus::Succeeded);
    assert_eq!(accepted_snap.stage, Some(TaskStage::Executing));

    let waiting_verified = rt
        .create_task(
            TaskCreateInput {
                title: "Awaiting Verified".into(),
                directive: "等待 VerifiedDelivered".into(),
                project_id: Some(proj_id.clone()),
                manager_id: Some(mgr_key.clone()),
                agent_key: Some(mgr_key.clone()),
                initial_owner: Some(mgr_key.clone()),
                task_kind: Some(TaskKind::Fast),
                depends_on: vec![upstream_unverified.task_id.clone()],
                dependency_requirements: BTreeMap::from([(
                    upstream_unverified.task_id.clone(),
                    DependencyRequirement::Verified,
                )]),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let waiting_after_drain = rt.get_task(&waiting_verified.task_id).unwrap().snapshot;
    assert_eq!(
        waiting_after_drain.status,
        TaskStatus::Queued,
        "Succeeded-awaiting-Verified dependent must remain Queued (not failed, not started)"
    );
    assert!(
        !rt.store
            .replay(&rt.store.journal_path(&waiting_verified.task_id))
            .iter()
            .any(|e| e.kind == "task.started"),
        "waiting task must NOT start a Runtime"
    );

    // 2. Upstream formally closes WITHOUT VerifiedDelivered (InvestigatedOnly) and has NO live Reviewer producer ->
    //    `drain_queue` MUST fail downstream explicitly with recoveryOwner!
    rt.close_task_by_actor_with_result(
        &upstream_unverified.task_id,
        &mgr_key,
        "succeeded",
        Some("closed as investigated only, no verified delivery"),
        Some(DeliveryOutcome::InvestigatedOnly),
    )
    .unwrap();
    rt.enqueue(&waiting_verified.task_id).unwrap();

    let failed_snap = rt.store.rebuild_task_snapshot(&waiting_verified.task_id).unwrap();
    assert_eq!(
        failed_snap.status,
        TaskStatus::Failed,
        "terminal upstream without future producer must explicitly fail downstream instead of hanging"
    );
    let fail_entry = rt
        .store
        .replay(&rt.store.journal_path(&waiting_verified.task_id))
        .into_iter()
        .find(|e| e.kind == "task.failed")
        .expect("task.failed event must be persisted");
    assert_eq!(
        fail_entry.data.get("code").and_then(Value::as_str),
        Some("upstream_dependency_unrecoverable_no_producer")
    );
    assert_eq!(
        fail_entry.data.get("recoveryOwner").and_then(Value::as_str),
        Some(mgr_key.as_str())
    );
    assert!(
        !rt.store
            .replay(&rt.store.journal_path(&waiting_verified.task_id))
            .iter()
            .any(|e| e.kind == "task.started"),
        "dead-producer failed task must never have started a Runtime"
    );
    let manager_inputs = rt.store.replay(&rt.store.journal_path(&mgr_task.task_id));
    assert!(
        manager_inputs.iter().any(|e| {
            e.kind == "task.input"
                && e.data
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| {
                        t.contains(&waiting_verified.task_id)
                            && t.contains("上游依赖任务已终结且无后续事实生产者")
                    })
        }),
        "dead-upstream failure MUST immediately wake the responsible manager via task.input instead of only emitting UI alerts"
    );
}

#[test]
fn all_phase1_tables_explicitly_reject_rule_conflicts_via_appsdk_table_engine() {
    // 1. Dispatch plan rule conflict
    let mut dup_dep = DEPENDENCY_POLICY_TABLE.to_vec();
    dup_dep.push(DependencyPolicyRule {
        scope: Some(DispatchScopeKind::CrossProjectToExplicit),
        delivery_mode: DispatchDeliveryMode::Parallel,
        policy: DependencyPolicy::PreserveAndAppendQueueOrder,
    });
    let dep_err = evaluate_task_create_dispatch_plan_with_tables(
        TaskCreateDispatchFacts {
            scope: DispatchScopeKind::CrossProjectToExplicit,
            caller_is_shared_main_session: false,
            task_kind_source: TaskKindSource::ExplicitTaskKind,
            delivery_mode: DispatchDeliveryMode::Parallel,
            has_explicit_bug_ids: false,
            has_explicit_ticket: false,
            has_inheritable_parent_ticket: false,
            has_explicit_worktree_cwd: false,
            has_parent_worktree_cwd: false,
            has_requested_write_scope: false,
            role_has_configured_provider: false,
            has_explicit_provider_id: false,
            has_live_steer_target: false,
            deferred: false,
            has_reusable_implicit_for_ticket: false,
            has_dependencies: true,
        },
        &TaskCreateDispatchTables {
            dependency_rules: &dup_dep,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(dep_err.contains("TABLE_RULE_AMBIGUOUS"));

    // 2. Manager handoff rule conflict
    let mut dup_mgr = MANAGER_HANDOFF_DECISION_TABLE.to_vec();
    dup_mgr.push(ManagerHandoffRule {
        op: Some(ManagerHandoffOp::Accept),
        is_persisted_manager: true,
        prior_decision: Some(PriorManagerDecisionState::None),
        current_delivery_matches: Some(true),
        has_non_empty_reason: None,
        accept_replay_has_unreleased_dependents: None,
        reject_replay_needs_crash_gap_requeue: None,
        verdict: ManagerHandoffVerdict::ReplayIdempotentNoop,
    });
    let mgr_err = evaluate_manager_handoff_decision_with_rules(
        ManagerHandoffFacts {
            op: ManagerHandoffOp::Accept,
            is_persisted_manager: true,
            prior_decision: PriorManagerDecisionState::None,
            current_delivery_matches: true,
            has_non_empty_reason: false,
            accept_replay_has_unreleased_dependents: false,
            reject_replay_needs_crash_gap_requeue: false,
        },
        &dup_mgr,
    )
    .unwrap_err();
    assert!(mgr_err.contains("TABLE_RULE_AMBIGUOUS"));

    // 3. Wait-edge rule conflict
    let mut dup_wait = DEPENDENCY_WAIT_EDGE_TABLE.to_vec();
    dup_wait.push(DependencyWaitEdgeRule {
        requirement: Some(DependencyRequirement::Verified),
        base_readiness: DependencyReadiness::Waiting,
        producer_availability: Some(UpstreamProducerAvailability::ExpectedFutureProducer),
        readiness: DependencyReadiness::Failed,
        wait_reason: DependencyWaitReason::UpstreamTerminalWithoutProducer,
        retain_wait_graph_edge: false,
        requires_explicit_failure_recovery: true,
    });
    let mut snap: ha_types::TaskSnapshot = serde_json::from_value(json!({
        "taskId": "t-conflict",
        "title": "t-conflict",
        "directive": "t-conflict",
        "ownerEpoch": 1,
        "status": "succeeded",
        "stage": "executing",
        "turnCount": 1,
        "createdAt": "2026-12-13T00:00:00Z",
        "updatedAt": "2026-12-13T00:00:00Z",
    }))
    .unwrap();
    snap.status = TaskStatus::Succeeded;
    snap.stage = Some(TaskStage::Executing);
    let tasks = HashMap::from([(snap.task_id.clone(), snap.clone())]);
    let wait_err = evaluate_dependency_wait_edge_with_tables(
        Some(&snap),
        DependencyRequirement::Verified,
        &tasks,
        UPSTREAM_PRODUCER_AVAILABILITY_TABLE,
        &dup_wait,
    )
    .unwrap_err();
    assert!(wait_err.contains("TABLE_RULE_AMBIGUOUS"));
}

#[tokio::test]
async fn task_ablation_same_title_workers_implicit_replay_parallel_reviewers_limits_and_cycles() {
    let (rt, guard) = boot_runtime("task-ablation-suite");
    let ws_dir = guard.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("AblationWS", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let exp_key = default_explicit_agent_for_project(&proj_id);
    let imp_key = default_implicit_agent_for_project(&proj_id);

    let feat = rt
        .create_bug(
            Some(&proj_id),
            BugKind::Feature,
            "Ablation feature archive",
            "Verify title-dedup, reviewer-overlap, depth/children-limit removal and cycle checks",
            Some("P1"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();

    let leader = rt
        .create_task(
            TaskCreateInput {
                title: "Swarm Leader".into(),
                directive: "Orchestrate workers and reviewers".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some(exp_key.clone()),
                workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                task_kind: Some(TaskKind::Work),
                bug_ids: vec![feat.bug_id.clone()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // (a) Two same-title Workers with different directives both create distinct tasks;
    //     only exact `deliveryEventId` replay reuses the existing Worker.
    let w1_res = rt
        .handle_kernel_tool(
            &leader.task_id,
            &leader,
            &imp_key,
            &ToolCall {
                call_id: "c-w1".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "role": "worker",
                    "title": "Build module",
                    "directive": "Implement parser in module A",
                    "deliveryEventId": "ev-worker-1",
                    "deferred": true,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(w1_res.ok, "w1 failed: {}", w1_res.output);
    let w1_id = serde_json::from_str::<Value>(&w1_res.output).unwrap()["taskId"]
        .as_str()
        .unwrap()
        .to_string();

    let w2_res = rt
        .handle_kernel_tool(
            &leader.task_id,
            &leader,
            &imp_key,
            &ToolCall {
                call_id: "c-w2".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "role": "worker",
                    "title": "Build module",
                    "directive": "Implement serializer in module B",
                    "deferred": true,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(w2_res.ok, "w2 failed: {}", w2_res.output);
    let w2_json: Value = serde_json::from_str(&w2_res.output).unwrap();
    let w2_id = w2_json["taskId"].as_str().unwrap().to_string();
    assert_ne!(w1_id, w2_id, "same-title Workers with different directives must create distinct tasks");
    assert_ne!(w2_json.get("reused").and_then(Value::as_bool), Some(true));
    assert!(rt
        .get_task(&w2_id)
        .unwrap()
        .snapshot
        .directive
        .contains("Implement serializer in module B"));

    let w1_replay = rt
        .handle_kernel_tool(
            &leader.task_id,
            &leader,
            &imp_key,
            &ToolCall {
                call_id: "c-w1-replay".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "role": "worker",
                    "title": "Build module",
                    "directive": "Implement parser in module A",
                    "deliveryEventId": "ev-worker-1",
                    "deferred": true,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(w1_replay.ok, "w1 replay failed: {}", w1_replay.output);
    let w1_replay_id = serde_json::from_str::<Value>(&w1_replay.output).unwrap()["taskId"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(w1_replay_id, w1_id, "exact deliveryEventId replay must return the original Worker");

    // (b) Same-title Implicit tasks (ticketless) create distinct tasks unless exact `deliveryEventId` replay.
    let imp_a = rt
        .create_task(
            TaskCreateInput {
                title: "Same Implicit Title".into(),
                directive: "First implicit directive".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some(exp_key.clone()),
                task_kind: Some(TaskKind::Fast),
                delivery_event_id: Some("ev-imp-1".into()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let imp_b = rt
        .create_task(
            TaskCreateInput {
                title: "Same Implicit Title".into(),
                directive: "Second implicit directive".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some(exp_key.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    assert_ne!(
        imp_a.task_id, imp_b.task_id,
        "same-title ticketless Implicit tasks without matching deliveryEventId must create distinct tasks"
    );
    let imp_c = rt
        .create_task(
            TaskCreateInput {
                title: "Same Implicit Title".into(),
                directive: "Different event id".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some(exp_key.clone()),
                task_kind: Some(TaskKind::Fast),
                delivery_event_id: Some("ev-imp-2".into()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    assert_ne!(imp_c.task_id, imp_a.task_id);
    assert_ne!(imp_c.task_id, imp_b.task_id);

    let imp_a_replay = rt
        .create_task(
            TaskCreateInput {
                title: "Same Implicit Title".into(),
                directive: "First implicit directive".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some(exp_key.clone()),
                task_kind: Some(TaskKind::Fast),
                delivery_event_id: Some("ev-imp-1".into()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    assert_eq!(
        imp_a_replay.task_id, imp_a.task_id,
        "exact deliveryEventId replay on ticketless Implicit task must return original task"
    );

    // (c) Two parallel Reviewers on the same settled target succeed and produce distinct Reviewer tasks.
    let w1_snap = rt.get_task(&w1_id).unwrap().snapshot;
    let w1_submit = rt
        .handle_kernel_tool(
            &w1_id,
            &w1_snap,
            &imp_key,
            &ToolCall {
                call_id: "c-w1-submit".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "deliveryOutcome": "executed_pending_review",
                    "summary": "w1 finished"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(w1_submit.ok, "w1 submit failed: {}", w1_submit.output);
    let w1_after = rt.get_task(&w1_id).unwrap().snapshot;
    if w1_after.status == TaskStatus::ReadyForReview {
        let w1_accept = rt
            .handle_kernel_tool(
                &leader.task_id,
                &leader,
                &imp_key,
                &ToolCall {
                    call_id: "c-w1-accept".into(),
                    name: "task.accept".into(),
                    arguments: args(json!({
                        "taskId": w1_id,
                        "deliveryEventId": w1_after.checkpoint.as_ref().unwrap().checkpoint_id,
                        "deliveryVersion": w1_after.delivery_version,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(w1_accept.ok, "w1 accept failed: {}", w1_accept.output);
    } else {
        assert_eq!(w1_after.status, TaskStatus::Succeeded);
    }

    let rev1 = rt
        .handle_kernel_tool(
            &leader.task_id,
            &leader,
            &imp_key,
            &ToolCall {
                call_id: "c-rev1".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "role": "reviewer",
                    "title": "Code Reviewer",
                    "directive": "Review security of w1",
                    "dependsOn": [w1_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(rev1.ok, "rev1 failed: {}", rev1.output);
    let rev1_id = serde_json::from_str::<Value>(&rev1.output).unwrap()["taskId"]
        .as_str()
        .unwrap()
        .to_string();

    let rev2 = rt
        .handle_kernel_tool(
            &leader.task_id,
            &leader,
            &imp_key,
            &ToolCall {
                call_id: "c-rev2".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "role": "reviewer",
                    "title": "Code Reviewer",
                    "directive": "Review performance of w1",
                    "dependsOn": [w1_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(rev2.ok, "parallel Reviewer on same target must succeed: {}", rev2.output);
    let rev2_id = serde_json::from_str::<Value>(&rev2.output).unwrap()["taskId"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(rev1_id, rev2_id);

    // (d) Derivation depth > 5 and > 32 active children under one parent succeed,
    //     while wait-graph cycles and self-parent loops are still rejected once.
    let mut chain_parent = leader.clone();
    for hop in 1..=6 {
        chain_parent = rt
            .create_task(
                TaskCreateInput {
                    title: format!("Chain hop {hop}"),
                    directive: format!("Depth test hop {hop}"),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(chain_parent.task_id.clone()),
                    agent_key: Some(imp_key.clone()),
                    initial_owner: Some(imp_key.clone()),
                    creator_id: Some(imp_key.clone()),
                    task_kind: Some(TaskKind::Work),
                    bug_ids: vec![feat.bug_id.clone()],
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap_or_else(|e| panic!("depth hop {hop} (>5) must not be blocked: {e}"))
            .snapshot;
    }
    let deep_worker_res = rt
        .handle_kernel_tool(
            &chain_parent.task_id,
            &chain_parent,
            &imp_key,
            &ToolCall {
                call_id: "c-depth-7".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "role": "worker",
                    "title": "Deep Worker hop 7",
                    "directive": "Worker at depth 7 (>5)",
                    "deferred": true,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        deep_worker_res.ok,
        "swarm.spawn at depth > 5 must succeed after depth cap ablation: {}",
        deep_worker_res.output
    );

    // Per-project Swarm concurrency policy (c8fa3fba2) replaces the ablated legacy 32-child
    // hard cap: with the default project concurrency (8, parallel on) unblocked parallel
    // Workers fan out up to `max_parallel_fanout` (7), and the next one is refused explicitly
    // with a zero-write error instead of silently exceeding the declared policy.
    let fanout_cap = ha_operators::fsm::evaluate_project_swarm_concurrency_policy(
        &rt.get_project_concurrency(Some(&proj_id)),
    )
    .max_parallel_fanout;
    let mut admitted_fanout = 0usize;
    let mut cap_rejection: Option<String> = None;
    for idx in 1..=40 {
        let before = rt.list_tasks(None).len();
        let child_res = rt
            .handle_kernel_tool(
                &leader.task_id,
                &leader,
                &imp_key,
                &ToolCall {
                    call_id: format!("c-fanout-{idx}"),
                    name: "swarm.spawn".into(),
                    arguments: args(json!({
                        "role": "worker",
                        "title": format!("Fanout Worker {idx}"),
                        "directive": format!("Work slice {idx}"),
                        "deferred": true,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        if child_res.ok {
            admitted_fanout += 1;
            continue;
        }
        assert_eq!(
            rt.list_tasks(None).len(),
            before,
            "rejected fan-out Worker must write no task: {}",
            child_res.output
        );
        cap_rejection = Some(child_res.output);
        break;
    }
    assert!(admitted_fanout > 0, "at least one parallel Worker must be admitted");
    assert!(admitted_fanout <= fanout_cap, "admitted {admitted_fanout} exceeded cap {fanout_cap}");
    let rejected = cap_rejection.expect("project Swarm fanout cap must stop the fan-out");
    assert!(
        rejected.contains("项目 Swarm 并发受限")
            && rejected.contains(&format!("并发扇出上限 {fanout_cap}")),
        "fan-out refusal must state the declared project cap: {rejected}"
    );

    // Wait-graph cycle via swarm.spawn (`dependsOn` pointing to ancestor `leader.task_id`!)
    // plus self-parent loop via direct `rt.create_task` MUST still be rejected with zero writes.
    let tasks_before_cycle = rt.list_tasks(None).len();
    let tickets_before_cycle = rt.list_structured_tickets(None).len();
    let cycle_spawn = rt
        .handle_kernel_tool(
            &chain_parent.task_id,
            &chain_parent,
            &imp_key,
            &ToolCall {
                call_id: "c-cycle-spawn".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "role": "worker",
                    "title": "Cyclic Worker",
                    "directive": "Depends on ancestor leader",
                    "dependsOn": [leader.task_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!cycle_spawn.ok, "wait-graph cycle via swarm.spawn must be rejected");
    assert!(
        cycle_spawn.output.contains("等待图环路拒绝"),
        "expected cycle rejection message, got: {}",
        cycle_spawn.output
    );

    let self_parent_err = rt
        .create_task(
            TaskCreateInput {
                task_id: Some("task-self-loop".into()),
                title: "Self-parent loop".into(),
                directive: "Must be rejected".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some("task-self-loop".into()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap_err();
    assert!(
        self_parent_err.to_string().contains("等待图死锁拒绝"),
        "expected self-parent rejection, got: {self_parent_err}"
    );
    assert_eq!(rt.list_tasks(None).len(), tasks_before_cycle);
    assert_eq!(rt.list_structured_tickets(None).len(), tickets_before_cycle);
}

#[tokio::test]
async fn just_in_time_dispatch_and_safe_idle_yielded_settlement_guards() {
    let dir = std::env::temp_dir().join(format!(
        "ha-dispatch-mgr-jit-safe-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let _guard = TempDirGuard(dir.clone());
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("JitSafeWS", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let imp_key = default_implicit_agent_for_project(&proj_id);
    let explicit_key = default_explicit_agent_for_project(&proj_id);

    // 1. Just-in-time dispatch rejects unfinished `dependsOn` and `deliveryMode="queue"` with 0 writes
    let leader = rt
        .create_task(
            TaskCreateInput {
                title: "JIT Leader".into(),
                directive: "coordinate".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let w1 = rt
        .handle_kernel_tool(
            &leader.task_id,
            &leader,
            &imp_key,
            &ToolCall {
                call_id: "jit-w1".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "role": "worker",
                    "title": "JIT Upstream Worker",
                    "directive": "do step 1",
                    "taskKind": "fast",
                    "deferred": true
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(w1.ok, "{}", w1.output);
    let w1_id = serde_json::from_str::<Value>(&w1.output).unwrap()["snapshot"]["taskId"]
        .as_str()
        .unwrap()
        .to_string();

    let count_before = rt.list_tasks(None).len();
    let stage_wait = rt
        .handle_kernel_tool(
            &leader.task_id,
            &leader,
            &imp_key,
            &ToolCall {
                call_id: "jit-w2-stage".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "role": "worker",
                    "title": "Staged Downstream",
                    "directive": "waits for active upstream",
                    "taskKind": "fast",
                    "dependsOn": [w1_id],
                    "deferred": true
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(stage_wait.ok, "staging downstream on active upstream must succeed: {}", stage_wait.output);

    let stage_queue = rt
        .handle_kernel_tool(
            &leader.task_id,
            &leader,
            &imp_key,
            &ToolCall {
                call_id: "jit-q-stage".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "role": "worker",
                    "title": "Staged Queued Downstream",
                    "directive": "queues behind active upstream",
                    "taskKind": "fast",
                    "deliveryMode": "queue",
                    "deferred": true
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(stage_queue.ok, "queue-mode staging behind active upstream must succeed: {}", stage_queue.output);
    assert_eq!(rt.list_tasks(None).len(), count_before + 2, "staged downstreams must persist durably");

    // 2. Stopping a parent NEVER stamps an inactive IdleYielded child as ClosedSucceeded!
    let p_stop = rt
        .create_task(
            TaskCreateInput {
                title: "Parent Stopping Tree".into(),
                directive: "root".into(),
                project_id: Some(proj_id.clone()),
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
    let yielded_child = rt
        .create_task(
            TaskCreateInput {
                title: "Yielded Sub-Leader".into(),
                directive: "delegate".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(p_stop.task_id.clone()),
                manager_id: Some(explicit_key.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some(explicit_key.clone()),
                requires_manager_acceptance: true,
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let yield_res = rt
        .handle_kernel_tool(
            &yielded_child.task_id,
            &yielded_child,
            &imp_key,
            &ToolCall {
                call_id: "yield-child".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "deliveryOutcome": "handed_off",
                    "summary": "sub-leader yielded waiting"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(yield_res.ok, "{}", yield_res.output);
    let yielded_child_submitted = rt.get_task(&yielded_child.task_id).unwrap().snapshot;
    let yield_accept = rt
        .handle_kernel_tool(
            &p_stop.task_id,
            &p_stop,
            &explicit_key,
            &ToolCall {
                call_id: "accept-yield-child".into(),
                name: "task.accept".into(),
                arguments: args(json!({
                    "taskId": yielded_child.task_id,
                    "deliveryEventId": yielded_child_submitted.checkpoint.as_ref().unwrap().checkpoint_id,
                    "deliveryVersion": yielded_child_submitted.delivery_version,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(yield_accept.ok, "{}", yield_accept.output);
    assert_eq!(
        rt.get_task(&yielded_child.task_id).unwrap().snapshot.status,
        TaskStatus::Succeeded
    );
    assert_ne!(
        rt.get_task(&yielded_child.task_id).unwrap().snapshot.stage,
        Some(TaskStage::Closed)
    );

    rt.stop_task(&p_stop.task_id, "parent_cancelled")
        .await
        .unwrap();
    let child_after = rt.get_task(&yielded_child.task_id).unwrap().snapshot;
    assert_eq!(child_after.stage, Some(TaskStage::Closed));
    assert_eq!(
        child_after.status,
        TaskStatus::Stopped,
        "IdleYielded child under a Stopped parent must settle Stopped, NEVER ClosedSucceeded"
    );

    // 3. Closing a parent MUST fail (zero plan/checkpoint mutations) when IdleYielded child still
    //    has a live Created/Running grandchild!
    let p_guard = rt
        .create_task(
            TaskCreateInput {
                title: "Parent Guarded".into(),
                directive: "root".into(),
                project_id: Some(proj_id.clone()),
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
    let yielded_mid = rt
        .create_task(
            TaskCreateInput {
                title: "Mid Yielded Child".into(),
                directive: "mid".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(p_guard.task_id.clone()),
                manager_id: Some(explicit_key.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some(explicit_key.clone()),
                requires_manager_acceptance: true,
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let grandchild_live = rt
        .create_task(
            TaskCreateInput {
                title: "Live Grandchild".into(),
                directive: "still working".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(yielded_mid.task_id.clone()),
                manager_id: Some(imp_key.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some(imp_key.clone()),
                requires_manager_acceptance: true,
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let gc_done = rt
        .handle_kernel_tool(
            &grandchild_live.task_id,
            &grandchild_live,
            &imp_key,
            &ToolCall {
                call_id: "gc-init-done".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "summary": "initial slice done"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(gc_done.ok, "{}", gc_done.output);
    let gc_submitted = rt.get_task(&grandchild_live.task_id).unwrap().snapshot;
    let gc_accept = rt
        .handle_kernel_tool(
            &yielded_mid.task_id,
            &yielded_mid,
            &imp_key,
            &ToolCall {
                call_id: "gc-init-accept".into(),
                name: "task.accept".into(),
                arguments: args(json!({
                    "taskId": grandchild_live.task_id,
                    "deliveryEventId": gc_submitted.checkpoint.as_ref().unwrap().checkpoint_id,
                    "deliveryVersion": gc_submitted.delivery_version,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(gc_accept.ok, "{}", gc_accept.output);

    let mid_yield = rt
        .handle_kernel_tool(
            &yielded_mid.task_id,
            &yielded_mid,
            &imp_key,
            &ToolCall {
                call_id: "yield-mid".into(),
                name: "turn.end".into(),
                arguments: args(json!({
                    "outcome": "succeeded",
                    "deliveryOutcome": "handed_off",
                    "summary": "mid yielded while grandchild settled"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(mid_yield.ok, "{}", mid_yield.output);
    let yielded_mid_submitted = rt.get_task(&yielded_mid.task_id).unwrap().snapshot;
    let mid_accept = rt
        .handle_kernel_tool(
            &p_guard.task_id,
            &p_guard,
            &explicit_key,
            &ToolCall {
                call_id: "accept-yield-mid".into(),
                name: "task.accept".into(),
                arguments: args(json!({
                    "taskId": yielded_mid.task_id,
                    "deliveryEventId": yielded_mid_submitted.checkpoint.as_ref().unwrap().checkpoint_id,
                    "deliveryVersion": yielded_mid_submitted.delivery_version,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(mid_accept.ok, "{}", mid_accept.output);
    assert_eq!(
        rt.get_task(&yielded_mid.task_id).unwrap().snapshot.status,
        TaskStatus::Succeeded
    );
    assert_ne!(
        rt.get_task(&yielded_mid.task_id).unwrap().snapshot.stage,
        Some(TaskStage::Closed)
    );

    let yielded_mid_now = rt.get_task(&yielded_mid.task_id).unwrap().snapshot;
    let gc_reopen = rt
        .handle_kernel_tool(
            &yielded_mid_now.task_id,
            &yielded_mid_now,
            &imp_key,
            &ToolCall {
                call_id: "gc-reopen".into(),
                name: "swarm.send".into(),
                arguments: args(json!({
                    "taskId": grandchild_live.task_id,
                    "message": "reopen grandchild",
                    "deliveryMode": "queue",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(gc_reopen.ok, "{}", gc_reopen.output);
    assert!(
        matches!(
            rt.get_task(&grandchild_live.task_id).unwrap().snapshot.status,
            TaskStatus::Queued | TaskStatus::Running
        ),
        "grandchild must be live after swarm.send"
    );
    assert_eq!(
        rt.get_task(&yielded_mid.task_id).unwrap().snapshot.status,
        TaskStatus::Succeeded
    );
    assert_ne!(
        rt.get_task(&yielded_mid.task_id).unwrap().snapshot.stage,
        Some(TaskStage::Closed)
    );

    let close_err = rt
        .close_task_by_actor_with_result(&p_guard.task_id, &explicit_key, "stopped", Some("premature"), None)
        .unwrap_err();
    assert!(close_err.to_string().contains("仍有 1 个在途子孙任务"), "{close_err}");
    assert!(
        rt.get_task(&p_guard.task_id).unwrap().snapshot.checkpoint.is_none(),
        "rejected parent close must leave zero checkpoint side effects"
    );
    assert_ne!(
        rt.get_task(&yielded_mid.task_id).unwrap().snapshot.stage,
        Some(TaskStage::Closed),
        "intermediate IdleYielded child must NOT close while grandchild is live"
    );
}

#[tokio::test]
async fn watchdog_tiered_dead_node_notifies_live_parent_once_and_force_kills_orphans() {
    let dir = std::env::temp_dir().join(format!(
        "ha-dispatch-mgr-watchdog-dead-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let _guard = TempDirGuard(dir.clone());
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("WatchdogDeadWS", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let imp_key = default_implicit_agent_for_project(&proj_id);
    let explicit_key = default_explicit_agent_for_project(&proj_id);

    // 1. Live parent with a dead child -> Watchdog notifies dispatcher parent once for rebuild
    let live_parent = rt
        .create_task(
            TaskCreateInput {
                title: "Live Dispatcher Parent".into(),
                directive: "monitor children".into(),
                project_id: Some(proj_id.clone()),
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
    let dead_up_a = rt
        .create_task(
            TaskCreateInput {
                title: "Dead Upstream A".into(),
                directive: "failed upstream".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(live_parent.task_id.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some(explicit_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let dead_child = rt
        .create_task(
            TaskCreateInput {
                title: "Dead Child Under Live Parent".into(),
                directive: "needs rebuild".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(live_parent.task_id.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some(explicit_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                depends_on: vec![dead_up_a.task_id.clone()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.stop_task(&dead_up_a.task_id, "upstream_failed").await.unwrap();

    // 2. Orphan dead node (parent does not exist) -> Watchdog force-kills & closes it cleanly
    let dead_up_b = rt
        .create_task(
            TaskCreateInput {
                title: "Dead Upstream B".into(),
                directive: "failed upstream b".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some("user".into()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let orphan_dead = rt
        .create_task(
            TaskCreateInput {
                title: "Orphan Dead Child".into(),
                directive: "parent missing".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some("task-nonexistent-parent".into()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some("user".into()),
                task_kind: Some(TaskKind::Fast),
                depends_on: vec![dead_up_b.task_id.clone()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.stop_task(&dead_up_b.task_id, "upstream_b_failed").await.unwrap();

    let sweep1 = rt.inspect_task_anomalies();
    let ids1 = sweep1["anomalyIds"].as_array().unwrap();
    assert!(ids1.iter().any(|v| v.as_str() == Some(dead_child.task_id.as_str())));
    assert!(ids1.iter().any(|v| v.as_str() == Some(orphan_dead.task_id.as_str())));

    // Live parent must receive structured dead_node_rebuild wake input and child stays open for rebuild
    let parent_inputs: Vec<_> = rt
        .store
        .replay(&rt.store.journal_path(&live_parent.task_id))
        .into_iter()
        .filter(|e| {
            e.kind == "task.input"
                && e.data
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.contains("死节点重建通知") && s.contains(&dead_child.task_id))
        })
        .collect();
    assert_eq!(parent_inputs.len(), 1, "live parent must receive exactly 1 rebuild notification");

    // Orphan dead node whose parent does not exist must be physically pruned
    assert!(
        rt.get_task(&orphan_dead.task_id).is_none(),
        "orphan dead child whose parent does not exist must be physically pruned"
    );

    // Second sweep MUST be idempotent (no duplicate rebuild notification)
    let sweep2 = rt.inspect_task_anomalies();
    let ids2 = sweep2["anomalyIds"].as_array().unwrap();
    assert!(
        !ids2.iter().any(|v| v.as_str() == Some(dead_child.task_id.as_str())),
        "rebuild notification must be idempotent across sweeps"
    );
}

#[tokio::test]
async fn stop_task_on_parent_transitively_closes_failed_children() {
    let dir = std::env::temp_dir().join(format!(
        "ha-dispatch-mgr-stop-parent-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let _guard = TempDirGuard(dir.clone());
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("StopParentWS", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let imp_key = default_implicit_agent_for_project(&proj_id);
    let explicit_key = default_explicit_agent_for_project(&proj_id);

    let blocking_hold = rt
        .create_task(
            TaskCreateInput {
                title: "Upstream Hold For Parent Stop".into(),
                directive: "prevent fake turn before stop_task".into(),
                project_id: Some(proj_id.clone()),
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
    let parent_stop = rt
        .create_task(
            TaskCreateInput {
                title: "Parent To stop_task".into(),
                directive: "manage wave d".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                task_kind: Some(TaskKind::Fast),
                depends_on: vec![blocking_hold.task_id.clone()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let unverified_dep_d = rt
        .create_task(
            TaskCreateInput {
                title: "Closed Unverified Dep D".into(),
                directive: "investigate only d".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(parent_stop.task_id.clone()),
                manager_id: Some(imp_key.clone()),
                creator_id: Some(imp_key.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let orphan_failed_d = rt
        .create_task(
            TaskCreateInput {
                title: "Already Failed Child D".into(),
                directive: "failed child d".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(parent_stop.task_id.clone()),
                manager_id: Some(imp_key.clone()),
                creator_id: Some(imp_key.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                depends_on: vec![unverified_dep_d.task_id.clone()],
                dependency_requirements: BTreeMap::from([(
                    unverified_dep_d.task_id.clone(),
                    DependencyRequirement::Verified,
                )]),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.close_task_by_actor_with_result(
        &unverified_dep_d.task_id,
        &imp_key,
        "succeeded",
        Some("investigated only d"),
        Some(DeliveryOutcome::InvestigatedOnly),
    )
    .unwrap();
    rt.enqueue(&orphan_failed_d.task_id).unwrap();
    assert_eq!(
        rt.get_task(&orphan_failed_d.task_id).unwrap().snapshot.status,
        TaskStatus::Failed
    );
    rt.stop_task(&parent_stop.task_id, "stop_parent_d")
        .await
        .unwrap();
    let d_after = rt.get_task(&orphan_failed_d.task_id).unwrap().snapshot;
    assert_eq!(d_after.stage, Some(TaskStage::Closed));
    assert_eq!(d_after.status, TaskStatus::Failed);
}

#[tokio::test]
async fn watchdog_auto_closes_orphan_failed_children_and_stale_roots_while_preserving_live_dependents() {
    let dir = std::env::temp_dir().join(format!(
        "ha-dispatch-mgr-reap-orphan-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg.clone(), false);
    let _guard = TempDirGuard(dir.clone());
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("ReapOrphanWS", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let imp_key = default_implicit_agent_for_project(&proj_id);
    let explicit_key = default_explicit_agent_for_project(&proj_id);

    let fail_via_journal = |rt_ref: &KernelRuntime, tid: &str, code: &str, msg: &str| {
        let mut data = BTreeMap::new();
        data.insert("code".into(), serde_json::json!(code));
        data.insert("message".into(), serde_json::json!(msg));
        data.insert("retryable".into(), serde_json::json!(false));
        rt_ref
            .store
            .append(&rt_ref.store.journal_path(tid), "task.failed", data)
            .unwrap();
    };

    // 1. Live parent with live child keep + failed child -> failed child under live parent stays open
    let live_parent = rt
        .create_task(
            TaskCreateInput {
                title: "Live Parent".into(),
                directive: "monitor".into(),
                project_id: Some(proj_id.clone()),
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
    let failed_under_live = rt
        .create_task(
            TaskCreateInput {
                title: "Failed Under Live Parent".into(),
                directive: "must stay open for live parent".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(live_parent.task_id.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some(explicit_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    fail_via_journal(&rt, &failed_under_live.task_id, "worker_err", "boom live");

    // 2. Closed parent with failed child & no downstream -> excluded from Overview AND auto-closed
    let closed_parent = rt
        .create_task(
            TaskCreateInput {
                title: "Closed Parent".into(),
                directive: "already settled".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let orphan_failed_child = rt
        .create_task(
            TaskCreateInput {
                title: "Orphan Failed Child".into(),
                directive: "no live parent, no dependents".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(closed_parent.task_id.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some(explicit_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    fail_via_journal(&rt, &orphan_failed_child.task_id, "worker_err", "orphan boom");
    // Close closed_parent cleanly in its journal (without cascading to orphan_failed_child)
    // to reproduce an unclosed failed child orphaned beneath a terminated parent.
    let mut stop_data = BTreeMap::new();
    stop_data.insert("reason".into(), serde_json::json!("parent_done"));
    rt.store
        .append(&rt.store.journal_path(&closed_parent.task_id), "task.stopped", stop_data)
        .unwrap();
    ha_operators::task_ops::task_close_op(
        &rt.store,
        &closed_parent.task_id,
        "user",
        &[],
        "stopped",
        Some("parent closed"),
    )
    .unwrap();

    // 3. Stale failed root referenced by a live downstream dependent -> stays open
    let orphan_with_live_dep = rt
        .create_task(
            TaskCreateInput {
                title: "Failed Root With Live Dependent".into(),
                directive: "still awaited by live waiter".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some("user".into()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    fail_via_journal(&rt, &orphan_with_live_dep.task_id, "err_dep", "failed root");
    let _live_waiter = rt
        .create_task(
            TaskCreateInput {
                title: "Live Downstream Waiter".into(),
                directive: "awaits orphan_with_live_dep".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(live_parent.task_id.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Fast),
                depends_on: vec![orphan_with_live_dep.task_id.clone()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // 4. Fresh failed root (< 2h) vs Stale failed root (> 2h) with no dependents
    let fresh_failed_root = rt
        .create_task(
            TaskCreateInput {
                title: "Fresh Failed Root".into(),
                directive: "recent failure inside 2h grace".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some("user".into()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    fail_via_journal(&rt, &fresh_failed_root.task_id, "err_fresh", "fresh root");

    let stale_failed_root = rt
        .create_task(
            TaskCreateInput {
                title: "Stale Failed Root".into(),
                directive: "old failure past 2h grace".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(imp_key.clone()),
                initial_owner: Some(imp_key.clone()),
                creator_id: Some("user".into()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    fail_via_journal(&rt, &stale_failed_root.task_id, "err_stale", "stale root");

    // Backdate timestamps in journals for orphan_with_live_dep and stale_failed_root (> 2h ago)
    let old_ts = (chrono::Utc::now() - chrono::Duration::hours(4)).to_rfc3339();
    for tid in [&orphan_with_live_dep.task_id, &stale_failed_root.task_id] {
        let jpath = rt.store.journal_path(tid);
        let raw = std::fs::read_to_string(&jpath).unwrap();
        let rewritten = raw
            .lines()
            .map(|line| {
                let mut v: Value = serde_json::from_str(line).unwrap();
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("ts".into(), serde_json::json!(old_ts));
                }
                serde_json::to_string(&v).unwrap()
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(&jpath, rewritten).unwrap();
    }
    drop(rt);

    // Reload runtime from disk so all journal statuses and backdated timestamps are active
    let rt2 = KernelRuntime::new(cfg, false);

    // 5. Before watchdog ticks, Overview must already exclude failed child under closed parent
    let center = rt2.project_center_projection(&proj_id, None, Some(&explicit_key));
    let urgent_before = center["overview"]["tieredOverview"]["urgent"]
        .as_array()
        .unwrap();
    fn urgent_item_id(it: &Value) -> Option<&str> {
        it["id"].as_str().or_else(|| it["sourceTaskId"].as_str())
    }
    assert!(
        !urgent_before
            .iter()
            .any(|it| urgent_item_id(it) == Some(orphan_failed_child.task_id.as_str())),
        "failed child under closed parent must not surface in Overview urgent items: {urgent_before:?}"
    );
    assert!(
        urgent_before
            .iter()
            .any(|it| urgent_item_id(it) == Some(failed_under_live.task_id.as_str())),
        "failed child under live parent should remain observable in Overview"
    );

    // Run watchdog sweep
    let sweep = rt2.inspect_task_anomalies();
    let reaped_ids = sweep["anomalyIds"].as_array().unwrap();
    assert!(
        reaped_ids
            .iter()
            .any(|v| v.as_str() == Some(orphan_failed_child.task_id.as_str())),
        "orphan failed child should be in sweep anomalyIds: {sweep:?}"
    );
    assert!(
        reaped_ids
            .iter()
            .any(|v| v.as_str() == Some(stale_failed_root.task_id.as_str())),
        "stale failed root should be in sweep anomalyIds: {sweep:?}"
    );

    assert_eq!(
        rt2.get_task(&orphan_failed_child.task_id).unwrap().snapshot.stage,
        Some(TaskStage::Closed)
    );
    assert_eq!(
        rt2.get_task(&orphan_failed_child.task_id).unwrap().snapshot.status,
        TaskStatus::Failed
    );
    assert_eq!(
        rt2.get_task(&stale_failed_root.task_id).unwrap().snapshot.stage,
        Some(TaskStage::Closed)
    );
    assert_ne!(
        rt2.get_task(&failed_under_live.task_id).unwrap().snapshot.stage,
        Some(TaskStage::Closed)
    );
    assert_ne!(
        rt2.get_task(&orphan_with_live_dep.task_id).unwrap().snapshot.stage,
        Some(TaskStage::Closed)
    );
    assert_ne!(
        rt2.get_task(&fresh_failed_root.task_id).unwrap().snapshot.stage,
        Some(TaskStage::Closed)
    );
}
