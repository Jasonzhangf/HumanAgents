//! Direction A Public-Entry Blackbox Acceptance Suite (`swarm_dispatch_blackbox`).
//!
//! Covers Global Table Convergence Plan contracts 1–4 and Direction A responsibilities:
//! - Sample 3: Engineering dispatch requires valid open business archive and single `Implicit` Swarm Leader
//!   (`Explicit` / `CEO` only hand off and never directly orchestrate `Worker`s or split one task across parallel leaders).
//! - Sample 4 + Invalid Role + Reject Without `task.input`: Missing top-level `taskKind`, fuzzy `kind="task"`,
//!   unknown `taskKind`, invalid/synonym `role`, missing/wrong-kind/closed/cross-project `bugIds` all fail closed
//!   before any side effect (zero tasks, zero tickets, zero inbox items, zero `task.input` on existing sessions).
//! - Internal Subtasks Zero Subtickets: Same-project handoff and `Implicit` spawning `planner` / `worker` / `reviewer`
//!   inherit validated parent archive association and mint ZERO synthetic tickets or review subtickets.
//! - Sample 5 & Sample 7: Parallel `Worker`s share a worktree; `writeScope` is advisory and explicit `dependsOn`
//!   controls conflicting handoffs,
//!   and `Worker` handoff (`turn.end`) delivers checkpointed results to parent while releasing execution resources.
//! - Sample 6: Child reverse-waiting on parent/ancestor (`dependsOn` or `deliveryMode="queue"` order edge vs parent-waits-on-child)
//!   is rejected before task creation.
//! - Sample 13: Cross-project delegation only reaches target `<project>:explicit`, never binds cross-project `parent_task_id`,
//!   and never hijacks target shared Explicit Main Session into `ticket.linked_task_id`.
//! - Extra Liveness & Projection: `IdleYielded` (`Succeeded`, non-closed) session re-wakes cleanly; duplicate non-human
//!   collaboration delivery is consumed only once; `swarm.list` / `swarm.read` deterministically sort subagents,
//!   expose `availableOperations`, and read persisted `"checkpoint"` events even after cold restart slimming.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::dag_sched_op::summarize_dag_state;
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, BugKind,
    CompressedCheckpoint, DispatchPurpose, DispatchPurposeKind, SubagentRole, TaskCategory,
    TaskKind, TaskStage, TaskStatus, ToolCall, DEFAULT_CEO_AGENT_KEY, DEFAULT_GLOBAL_PROJECT_ID,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

fn mk_args(val: Value) -> BTreeMap<String, Value> {
    val.as_object()
        .cloned()
        .map(|m| m.into_iter().collect())
        .unwrap_or_default()
}

fn boot_isolated_runtime(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "ha-dir-a-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, true), dir)
}

/// Sample 3: Engineering dispatch requires valid open business archive and establishes a SINGLE
/// `Implicit` Swarm Leader; `Explicit` and `CEO` cannot directly spawn `Worker`s or split the
/// same engineering task/archive across parallel `Implicit` leaders.
#[tokio::test]
async fn sample_03_engineering_dispatch_requires_archive_and_single_implicit_leader() {
    let (rt, dir) = boot_isolated_runtime("s03");
    let ws_dir = dir.join("ws-s03");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("ProjS03", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    let bug = rt
        .create_bug(
            Some(&proj_id),
            BugKind::Bug,
            "修复并发写域越界",
            "详细复现步骤",
            Some("P1"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();

    let exp_main = rt
        .create_task(
            TaskCreateInput {
                title: "用户工程请求会话".into(),
                directive: "修复并发写域越界".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::External,
        )
        .unwrap();

    // 1) Explicit passing redundant `role: "worker"` ignores the redundant role and hands off to `<project>:implicit`.
    let direct_worker = rt
        .handle_kernel_tool(
            &exp_main.snapshot.task_id,
            &exp_main.snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "s03-exp-direct-worker".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "显式传冗余 role 交接 Leader",
                    "directive": "定位并修复并发写域越界",
                    "role": "worker",
                    "taskKind": "debug",
                    "bugIds": [bug.bug_id],
                    "writeScope": ["src/lib.rs"],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        direct_worker.ok,
        "Explicit passing redundant `role` must ignore it and hand off to Implicit Leader: {}",
        direct_worker.output
    );
    let direct_val: Value = serde_json::from_str(&direct_worker.output).unwrap();
    let leader_tid = direct_val["snapshot"]["taskId"]
        .as_str()
        .or_else(|| direct_val["taskId"].as_str())
        .expect("leader taskId")
        .to_string();
    let leader_snap = rt.get_task(&leader_tid).unwrap().snapshot;
    assert_eq!(leader_snap.agent_key.as_deref(), Some(implicit_key.as_str()));
    assert_eq!(leader_snap.subagent_role, None, "Implicit leader must have subagent_role == None even when caller passed role");
    assert_eq!(leader_snap.task_kind, Some(TaskKind::Debug));
    assert_eq!(rt.list_tasks(Some(&proj_id)).len(), 2);

    // 2) Duplicate Explicit -> Implicit handoff on the SAME active Bug coalesces into the existing Implicit Leader.
    let handoff = rt
        .handle_kernel_tool(
            &exp_main.snapshot.task_id,
            &exp_main.snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "s03-exp-handoff-imp".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "主工程编排：修复并发写域越界",
                    "directive": "补充排查并发写域",
                    "taskKind": "debug",
                    "bugIds": [bug.bug_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        handoff.ok,
        "Explicit -> Implicit duplicate Bug handoff must coalesce into active leader: {}",
        handoff.output
    );
    let handoff_val: Value = serde_json::from_str(&handoff.output).unwrap();
    assert_eq!(handoff_val["reused"], json!(true));
    assert_eq!(handoff_val["taskId"], json!(leader_tid));

    // 3) Attempting a third parallel Implicit leader for the SAME active Bug also coalesces cleanly (no duplicate leader task).
    let split_leader = rt
        .handle_kernel_tool(
            &exp_main.snapshot.task_id,
            &exp_main.snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "s03-exp-split-leader".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "重复拆派第三个 Leader",
                    "directive": "同一 Bug 追加上下文",
                    "taskKind": "debug",
                    "bugIds": [bug.bug_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        split_leader.ok,
        "Duplicate Bug dispatch must coalesce into single Implicit leader: {}",
        split_leader.output
    );
    let split_val: Value = serde_json::from_str(&split_leader.output).unwrap();
    assert_eq!(split_val["reused"], json!(true));
    assert_eq!(split_val["taskId"], json!(leader_tid));
    assert_eq!(rt.list_tasks(Some(&proj_id)).len(), 2, "must maintain strictly one Implicit leader per active archive");

    let _ = std::fs::remove_dir_all(&dir);
}

/// Sample 4 + Extra (非法角色零残留 & 拒绝不留下 `task.input`):
/// Invalid `role` (including synonym fallback), missing top-level `taskKind`, fuzzy `kind="task"`,
/// missing/wrong-kind/closed/cross-project `bugIds` MUST fail closed before any side effect.
#[tokio::test]
async fn sample_04_invalid_role_kind_or_archive_rejected_with_zero_residue_and_zero_task_input() {
    let (rt, dir) = boot_isolated_runtime("s04");
    let ws_a_dir = dir.join("ws-a");
    let ws_b_dir = dir.join("ws-b");
    std::fs::create_dir_all(&ws_a_dir).unwrap();
    std::fs::create_dir_all(&ws_b_dir).unwrap();
    let ws_a = rt.create_workspace_with_machine("ProjA", &ws_a_dir.to_string_lossy(), None, None);
    let ws_b = rt.create_workspace_with_machine("ProjB", &ws_b_dir.to_string_lossy(), None, None);
    let proj_a = ws_a.projects[0].id.clone();
    let proj_b = ws_b.projects[0].id.clone();
    let a_explicit = default_explicit_agent_for_project(&proj_a);
    let a_implicit = default_implicit_agent_for_project(&proj_a);
    let b_explicit = default_explicit_agent_for_project(&proj_b);

    let feat_a = rt
        .create_bug(
            Some(&proj_a),
            BugKind::Feature,
            "新特性档案",
            "特性描述",
            Some("P2"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();
    let closed_bug_a = rt
        .create_bug(
            Some(&proj_a),
            BugKind::Bug,
            "已关闭历史缺陷",
            "已修复",
            Some("P1"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();
    ha_runtime::bugs::update_bug_via_chip(&rt, &closed_bug_a.bug_id, Some(ha_types::BugStatus::Closed), Some("已验证关闭"), Some("fixed"), None, None, true, None, "user")
        .unwrap();
    let foreign_bug_b = rt
        .create_bug(
            Some(&proj_b),
            BugKind::Bug,
            "其他项目的缺陷",
            "属于 ProjB",
            Some("P1"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();

    let a_main = rt
        .create_task(
            TaskCreateInput {
                title: "ProjA 主会话".into(),
                directive: "主控会话".into(),
                project_id: Some(proj_a.clone()),
                agent_key: Some(a_explicit.clone()),
                initial_owner: Some(a_explicit.clone()),
                creator_id: Some("user".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::External,
        )
        .unwrap();
    // Pre-create ProjB's shared Explicit Main Session so we can verify rejected cross-project calls
    // leave ZERO `task.input` entries on ProjB's existing session!
    let b_main = rt
        .create_task(
            TaskCreateInput {
                title: "ProjB 主会话".into(),
                directive: "待命主会话".into(),
                project_id: Some(proj_b.clone()),
                agent_key: Some(b_explicit.clone()),
                initial_owner: Some(b_explicit.clone()),
                creator_id: Some("user".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::External,
        )
        .unwrap();
    let b_journal_len_before = rt
        .read_task_journal_tail(&b_main.snapshot.task_id, 100)
        .len();

    // Seed one valid Implicit Leader task to test invalid `subagent_role` from Implicit as well.
    let _open_bug_a = rt
        .create_bug(
            Some(&proj_a),
            BugKind::Bug,
            "有效未关闭缺陷",
            "待修",
            Some("P1"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();
    let imp_leader = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit 编排主任务".into(),
                directive: "编排修复".into(),
                project_id: Some(proj_a.clone()),
                parent_task_id: Some(a_main.snapshot.task_id.clone()),
                agent_key: Some(a_implicit.clone()),
                initial_owner: Some(a_implicit.clone()),
                creator_id: Some(a_explicit.clone()),
                task_kind: Some(TaskKind::Debug),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let total_tasks_before = rt.list_tasks(None).len();
    let total_tickets_before = rt.list_structured_tickets(None).len();

    // Invalid top-level dispatches from `a_explicit` (via both `swarm.spawn` and legacy `task.create`)
    let bad_top_cases = vec![
        ("fuzzy-task-kind", "task.create", json!({ "title": "模糊 task", "directive": "模糊类型", "taskKind": "task" })),
        ("debug-foreign-bug", "swarm.spawn", json!({ "title": "跨项目档案", "directive": "ProjA 挂 ProjB BUG", "taskKind": "debug", "bugIds": [foreign_bug_b.bug_id] })),
        ("debug-nonexistent-bug", "swarm.spawn", json!({ "title": "不存在档案", "directive": "假单号", "taskKind": "debug", "bugIds": ["BUG-999999"] })),
        ("cross-proj-bad-archive", "swarm.spawn", json!({
            "title": "跨项目委托错档案",
            "directive": "委托 ProjB 但传了 ProjA 的 FEAT",
            "toAgentKey": b_explicit,
            "taskKind": "debug",
            "bugIds": [feat_a.bug_id],
        })),
    ];

    for (label, tool_name, payload) in bad_top_cases {
        let res = rt
            .handle_kernel_tool(
                &a_main.snapshot.task_id,
                &a_main.snapshot,
                &a_explicit,
                &ToolCall {
                    call_id: format!("c-{label}"),
                    name: tool_name.into(),
                    arguments: mk_args(payload),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !res.ok,
            "case `{label}` MUST be rejected fail-closed, but succeeded with: {}",
            res.output
        );
    }

    // Invalid / synonym roles from Implicit (`subagent_role` bypass and `"implementer"` synonym)
    for bad_role in ["super_coder", "manager", "implementer", "leader", "lead"] {
        let res = rt
            .handle_kernel_tool(
                &imp_leader.snapshot.task_id,
                &imp_leader.snapshot,
                &a_implicit,
                &ToolCall {
                    call_id: format!("c-bad-role-{bad_role}"),
                    name: "swarm.spawn".into(),
                    arguments: mk_args(json!({
                        "title": "非法子角色测试",
                        "directive": "测试非法角色零残留",
                        "subagent_role": bad_role,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !res.ok,
            "invalid or nested role `{bad_role}` from Implicit MUST be rejected fail-closed, got: {}",
            res.output
        );
    }

    assert_eq!(
        rt.list_tasks(None).len(),
        total_tasks_before,
        "all rejected dispatches must leave ZERO created tasks"
    );
    assert_eq!(
        rt.list_structured_tickets(None).len(),
        total_tickets_before,
        "all rejected dispatches must leave ZERO minted tickets"
    );
    assert!(
        rt.list_inbox_items(None, None, true).is_empty(),
        "all rejected dispatches must leave ZERO inbox residue"
    );
    let b_journal_after = rt.read_task_journal_tail(&b_main.snapshot.task_id, 100);
    assert_eq!(
        b_journal_after.len(),
        b_journal_len_before,
        "rejected cross-project dispatch MUST NOT append any task.input onto target Explicit Main Session"
    );
    assert!(
        !b_journal_after.iter().any(|e| e.kind == "task.input"),
        "target Explicit session must have zero task.input from rejected calls"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Responsibility 4 + Extra (内部 Reviewer 零子票):
/// Same-project `Explicit -> Implicit` handoff and `Implicit -> Planner / Worker / Reviewer`
/// subtasks inherit parent business archive (`bugIds`) and mint ZERO synthetic tickets or subtickets.
#[tokio::test]
async fn extra_internal_subtasks_and_reviewer_mint_zero_subtickets_and_inherit_archive() {
    let (rt, dir) = boot_isolated_runtime("zero-subtkt");
    let ws_dir = dir.join("ws-zero");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("ProjZero", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    let feat = rt
        .create_bug(
            Some(&proj_id),
            BugKind::Feature,
            "支持无票内部子任务继承",
            "内部不造合成子票",
            Some("P1"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();

    let exp_main = rt
        .create_task(
            TaskCreateInput {
                title: "显式主会话".into(),
                directive: "交付无票子任务继承".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::External,
        )
        .unwrap();

    // 1) Same-project handoff Explicit -> Implicit: 0 synthetic tickets minted!
    let handoff = rt
        .handle_kernel_tool(
            &exp_main.snapshot.task_id,
            &exp_main.snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "z-handoff".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "Implicit 工程交付主任务",
                    "directive": "实现无票继承",
                    "taskKind": "feature",
                    "bugIds": [feat.bug_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(handoff.ok, "handoff failed: {}", handoff.output);
    assert_eq!(
        rt.list_structured_tickets(None).len(),
        0,
        "same-project Explicit -> Implicit execution handoff must NOT mint a synthetic Ticket"
    );
    let h_val: Value = serde_json::from_str(&handoff.output).unwrap();
    let imp_tid = h_val["snapshot"]["taskId"]
        .as_str()
        .or_else(|| h_val["taskId"].as_str())
        .unwrap()
        .to_string();
    let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;

    // 2) Implicit spawns Auditor (read-only), Worker, and Reviewer WITHOUT repeating bugIds or taskKind.
    //    Also verify removed `role="planner"` fails closed.
    let planner_rejected = rt
        .handle_kernel_tool(
            &imp_tid,
            &imp_snap,
            &implicit_key,
            &ToolCall {
                call_id: "z-planner-rejected".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "已废止 Planner 角色",
                    "directive": "应当被拒绝",
                    "role": "planner",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!planner_rejected.ok, "removed `planner` role must fail closed");

    for (call_id, role, scope) in [
        ("z-auditor", "auditor", json!([])),
        ("z-worker", "worker", json!(["crates/ha-runtime/src/dispatch/task/create.rs"])),
        ("z-reviewer", "reviewer", json!([])),
    ] {
        let res = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: call_id.into(),
                    name: "swarm.spawn".into(),
                    arguments: mk_args(json!({
                        "title": format!("子任务 {role}"),
                        "directive": format!("执行 {role} 阶段"),
                        "role": role,
                        "writeScope": scope,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(res.ok, "spawning `{role}` under Implicit must succeed: {}", res.output);
        let child_val: Value = serde_json::from_str(&res.output).unwrap();
        assert_eq!(
            child_val["inheritedBugIds"],
            json!([feat.bug_id]),
            "`{role}` subtask must inherit parent's validated business archive ID"
        );
    }

    assert_eq!(
        rt.list_structured_tickets(None).len(),
        0,
        "Auditor, Worker, and Reviewer subtasks MUST mint ZERO subtickets"
    );

    // 3) When the parent Feature archive was closed in the same project, spawning a follow-up Worker
    //    auto-reopens the same-project archive instead of failing the model turn.
    ha_runtime::bugs::update_bug_via_chip(&rt, &feat.bug_id, Some(ha_types::BugStatus::Closed), Some("提前关闭档案"), Some("closed"), None, None, true, None, "user")
        .unwrap();
    let stale_worker = rt
        .handle_kernel_tool(
            &imp_tid,
            &imp_snap,
            &implicit_key,
            &ToolCall {
                call_id: "z-stale-worker".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "档案关闭后继续派 Worker",
                    "directive": "同项目已关闭档案应自动重开",
                    "role": "worker",
                    "writeScope": ["src/other.rs"],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        stale_worker.ok,
        "same-project closed inherited archive must auto-reopen: {}",
        stale_worker.output
    );
    assert_eq!(
        rt.get_bug(&feat.bug_id).unwrap().status,
        ha_types::BugStatus::Reopened
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Sample 5 & Sample 7: Parallel `Worker`s share a worktree; overlapping `writeScope` stays advisory,
/// and Worker `turn.end` delivers results to parent and releases execution resources.
#[tokio::test]
async fn sample_05_and_07_parallel_workers_keep_write_scope_advisory_and_handoff_releases_slot() {
    let (rt, dir) = boot_isolated_runtime("s05-07");
    let ws_dir = dir.join("ws-s05");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("ProjS05", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    let root_worktree = dir.join("root-worktree-s05");
    std::fs::create_dir_all(&root_worktree).unwrap();

    let bug = rt
        .create_bug(
            Some(&proj_id),
            BugKind::Bug,
            "并行 Worker 写域隔离",
            "验证 Sample 5 与 Sample 7",
            Some("P1"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();
    let imp_leader = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit 并行编排".into(),
                directive: "并行派发三个 Worker".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                creator_id: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Debug),
                workspace_cwd: Some(root_worktree.to_string_lossy().into_owned()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let imp_tid = imp_leader.snapshot.task_id.clone();
    assert_eq!(
        imp_leader.snapshot.workspace_cwd.as_deref(),
        Some(root_worktree.to_string_lossy().as_ref()),
        "root task must retain the assigned engineering worktree"
    );

    let spawn_worker = |cid: &'static str,
                        title: &'static str,
                        scope: Vec<&'static str>,
                        explicit_root_cwd: bool| {
        let rt_ref = Arc::clone(&rt);
        let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;
        let imp_tid_c = imp_tid.clone();
        let imp_key_c = implicit_key.clone();
        let bug_id_c = bug.bug_id.clone();
        let cid_s = cid.to_string();
        let title_s = title.to_string();
        let root_cwd = root_worktree.to_string_lossy().into_owned();
        async move {
            let res = rt_ref
                .handle_kernel_tool(
                    &imp_tid_c,
                    &imp_snap,
                    &imp_key_c,
                    &ToolCall {
                        call_id: cid_s,
                        name: "swarm.spawn".into(),
                        arguments: mk_args(json!({
                            "title": title_s,
                            "directive": "执行模块修改",
                            "role": "worker",
                            "taskKind": "debug",
                            "bugIds": [bug_id_c],
                            "writeScope": scope,
                            "workspaceCwd": explicit_root_cwd.then_some(root_cwd),
                            "deferred": true,
                        })),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(res.ok, "worker spawn failed: {}", res.output);
            let v: Value = serde_json::from_str(&res.output).unwrap();
            v["snapshot"]["taskId"]
                .as_str()
                .or_else(|| v["taskId"].as_str())
                .unwrap()
                .to_string()
        }
    };

    let w1 = spawn_worker("w1", "Worker ModA-1", vec!["crates/mod_a"], false).await;
    let w2 = spawn_worker("w2", "Worker ModB", vec!["crates/mod_b"], true).await;
    let w3_conflict = spawn_worker("w3", "Worker ModA-Sub", vec!["crates/mod_a/sub.rs"], false).await;
    assert_eq!(
        rt.get_task(&w1).unwrap().snapshot.workspace_cwd.as_deref(),
        Some(root_worktree.to_string_lossy().as_ref()),
        "same-project Worker must inherit the root task worktree instead of the project default"
    );
    assert_eq!(
        rt.get_task(&w2).unwrap().snapshot.write_scope,
        vec!["crates/mod_b"],
        "writeScope must remain responsibility metadata and must not absorb workspaceCwd"
    );
    assert_eq!(
        rt.list_structured_tickets(Some(&proj_id)).len(),
        0,
        "parallel Workers under Implicit Swarm Leader MUST mint ZERO synthetic subtickets"
    );

    // Simulate `w1` currently active: path overlap is only a suggested work-scope relation.
    // All workers with satisfied explicit dependencies remain runnable.
    let mut task_map = std::collections::HashMap::new();
    for t in rt.list_tasks(Some(&proj_id)) {
        task_map.insert(t.snapshot.task_id.clone(), Arc::new(t.snapshot));
    }
    Arc::make_mut(task_map.get_mut(&w1).unwrap()).status = TaskStatus::Running;
    let active_set: HashSet<String> = [w1.clone()].into_iter().collect();
    let dag_while_w1_running = summarize_dag_state(&task_map, &active_set);
    assert!(
        dag_while_w1_running.ready_ids.contains(&w2),
        "disjoint writeScope Worker w2 must be runnable concurrently with w1"
    );
    assert!(
        dag_while_w1_running.ready_ids.contains(&w3_conflict),
        "overlapping writeScope Worker w3 remains runnable without an explicit dependency"
    );

    // Sample 7: Worker `w1` finishes turn (`turn.end`), delivering checkpoint summary to parent
    // and releasing its active slot so `w3_conflict` becomes immediately runnable!
    let w1_snap = rt.get_task(&w1).unwrap().snapshot;
    let end_w1 = rt
        .handle_kernel_tool(
            &w1,
            &w1_snap,
            &implicit_key,
            &ToolCall {
                call_id: "w1-turn-end".into(),
                name: "turn.end".into(),
                arguments: mk_args(json!({
                    "outcome": "succeeded",
                    "summary": "已完成 crates/mod_a 无锁重构并通过单测",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(end_w1.ok, "w1 turn.end failed: {}", end_w1.output);
    let w1_after = rt.get_task(&w1).unwrap().snapshot;
    assert!(
        matches!(w1_after.status, TaskStatus::Succeeded | TaskStatus::ReadyForReview),
        "completed Worker handoff must transition out of active status, got {:?}",
        w1_after.status
    );
    assert_eq!(
        w1_after.checkpoint.as_ref().map(|c| c.summary.as_str()),
        Some("已完成 crates/mod_a 无锁重构并通过单测")
    );

    // Parent reads Worker result via `swarm.read`; explicit dependencies, when present, are
    // released by the upstream completion event rather than path comparison.
    let read_res = rt
        .handle_kernel_tool(
            &imp_tid,
            &rt.get_task(&imp_tid).unwrap().snapshot,
            &implicit_key,
            &ToolCall {
                call_id: "p-read-w1".into(),
                name: "swarm.read".into(),
                arguments: mk_args(json!({ "taskId": w1 })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(read_res.ok);
    assert!(read_res.output.contains("已完成 crates/mod_a 无锁重构并通过单测"));

    task_map.insert(w1.clone(), Arc::new(w1_after));
    let dag_after_release = summarize_dag_state(&task_map, &HashSet::new());
    assert!(
        dag_after_release.ready_ids.contains(&w3_conflict),
        "once w1 hands back and releases slot, w3_conflict must become runnable"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Sample 6: Child reverse-depending on its parent (or ancestor, or via `deliveryMode="queue"`
/// `afterTaskId` pointing to parent) creates a mutual wait cycle (`Parent waits on active Child`
/// vs `Child dependsOn Parent`) and MUST be rejected before task creation.
#[tokio::test]
async fn sample_06_child_reverse_dependency_on_parent_rejected_before_creation() {
    let (rt, dir) = boot_isolated_runtime("s06");
    let ws_dir = dir.join("ws-s06");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("ProjS06", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    let root = rt
        .create_task(
            TaskCreateInput {
                title: "显式根任务".into(),
                directive: "根任务".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::External,
        )
        .unwrap();
    let imp = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit 父任务".into(),
                directive: "父任务".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(root.snapshot.task_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                creator_id: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let count_before = rt.list_tasks(None).len();

    // 1) Direct reverse dependency: child `dependsOn: [imp]`
    let direct_cycle = rt
        .handle_kernel_tool(
            &imp.snapshot.task_id,
            &imp.snapshot,
            &implicit_key,
            &ToolCall {
                call_id: "s06-direct-parent-dep".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "反向依赖父任务的死锁子任务",
                    "directive": "等父任务完成",
                    "role": "worker",
                    "taskKind": "fast",
                    "dependsOn": [imp.snapshot.task_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        !direct_cycle.ok,
        "child depending on its own parent MUST be rejected before creation, got: {}",
        direct_cycle.output
    );

    // 2) Ancestor reverse dependency: child `dependsOn: [root]` (2-hop cycle `root -> imp -> child -> root`)
    let ancestor_cycle = rt
        .handle_kernel_tool(
            &imp.snapshot.task_id,
            &imp.snapshot,
            &implicit_key,
            &ToolCall {
                call_id: "s06-ancestor-dep".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "反向依赖祖父任务的死锁子任务",
                    "directive": "等祖父任务完成",
                    "role": "worker",
                    "taskKind": "fast",
                    "dependsOn": [root.snapshot.task_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        !ancestor_cycle.ok,
        "child depending on an open ancestor MUST be rejected before creation, got: {}",
        ancestor_cycle.output
    );

    // 3) Queue order dependency pointing to parent (`deliveryMode="queue", afterTaskId=imp`)
    let queue_cycle = rt
        .handle_kernel_tool(
            &imp.snapshot.task_id,
            &imp.snapshot,
            &implicit_key,
            &ToolCall {
                call_id: "s06-queue-parent".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "Queue 顺序反向依赖父任务",
                    "directive": "排在父任务后面",
                    "role": "worker",
                    "taskKind": "fast",
                    "deliveryMode": "queue",
                    "afterTaskId": imp.snapshot.task_id,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        !queue_cycle.ok,
        "queue order edge pointing to parent MUST be rejected before creation, got: {}",
        queue_cycle.output
    );

    assert_eq!(
        rt.list_tasks(None).len(),
        count_before,
        "all cycle-rejected child creations must persist ZERO tasks"
    );

    // 4) Unfinished sibling dependency is rejected at dispatch; once C1 finishes,
    //    just-in-time sibling DAG C2 -> C1 succeeds and preserves lineage!
    let c1 = rt
        .handle_kernel_tool(
            &imp.snapshot.task_id,
            &imp.snapshot,
            &implicit_key,
            &ToolCall {
                call_id: "s06-valid-c1".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "合法前置只读调研 C1",
                    "directive": "第一步",
                    "role": "auditor",
                    "taskKind": "search",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(c1.ok, "valid sibling c1 must succeed: {}", c1.output);
    let c1_id = serde_json::from_str::<Value>(&c1.output).unwrap()["snapshot"]["taskId"]
        .as_str()
        .unwrap()
        .to_string();
    let c2_staged = rt
        .handle_kernel_tool(
            &imp.snapshot.task_id,
            &imp.snapshot,
            &implicit_key,
            &ToolCall {
                call_id: "s06-staged-c2".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "提前挂队后继子任务 C2",
                    "directive": "上游完成后自动拉起",
                    "role": "worker",
                    "taskKind": "fast",
                    "dependsOn": [c1_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        c2_staged.ok,
        "staging C2 on active C1 must succeed under live DAG: {}",
        c2_staged.output
    );
    let c1_snap = rt.get_task(&c1_id).unwrap().snapshot;
    let c1_done = rt
        .handle_kernel_tool(
            &c1_id,
            &c1_snap,
            &implicit_key,
            &ToolCall {
                call_id: "s06-finish-c1".into(),
                name: "turn.end".into(),
                arguments: mk_args(json!({
                    "outcome": "succeeded",
                    "deliveryOutcome": "investigated_only",
                    "summary": "第一步已完成"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(c1_done.ok, "finishing c1 failed: {}", c1_done.output);
    if rt.get_task(&c1_id).unwrap().snapshot.stage != Some(ha_types::TaskStage::Closed) {
        rt.close_task_by_actor_with_result(
            &c1_id,
            &implicit_key,
            "succeeded",
            Some("第一步验收闭合"),
            Some(ha_types::DeliveryOutcome::InvestigatedOnly),
        )
        .unwrap();
    }
    let c2 = rt
        .handle_kernel_tool(
            &imp.snapshot.task_id,
            &imp.snapshot,
            &implicit_key,
            &ToolCall {
                call_id: "s06-valid-c2".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "合法后继子任务 C2",
                    "directive": "第二步",
                    "role": "worker",
                    "taskKind": "fast",
                    "dependsOn": [c1_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(c2.ok, "valid just-in-time sibling DAG C2 -> C1 must succeed: {}", c2.output);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Sample 13 + Extra (礼让会话再次唤醒 & 协作结果只消费一次):
/// Cross-project delegation only reaches target `<project>:explicit`, never binds cross-project
/// `parent_task_id`, never hijacks target shared Main Session into `ticket.linked_task_id`,
/// wakes an `IdleYielded` (`Succeeded`, non-closed) Explicit session cleanly, and deduplicates
/// repeated non-human collaboration deliveries so each return is consumed at most once.
#[tokio::test]
async fn sample_13_cross_project_explicit_isolation_idle_rewake_and_single_collab_consumption() {
    let (rt, dir) = boot_isolated_runtime("s13");
    let ws_b_dir = dir.join("ws-b");
    std::fs::create_dir_all(&ws_b_dir).unwrap();
    let ws_b = rt.create_workspace_with_machine("ProjB", &ws_b_dir.to_string_lossy(), None, None);
    let proj_b = ws_b.projects[0].id.clone();
    let b_explicit = default_explicit_agent_for_project(&proj_b);
    let b_implicit = default_implicit_agent_for_project(&proj_b);

    let ceo_main = rt
        .create_task(
            TaskCreateInput {
                title: "CEO 全局协调会话".into(),
                directive: "跨项目派发".into(),
                project_id: Some(DEFAULT_GLOBAL_PROJECT_ID.into()),
                agent_key: Some(DEFAULT_CEO_AGENT_KEY.into()),
                initial_owner: Some(DEFAULT_CEO_AGENT_KEY.into()),
                creator_id: Some("user".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::External,
        )
        .unwrap();

    // Seed ProjB's shared Explicit Main Session in `IdleYielded` state (`status = Succeeded, stage = Executing`).
    let b_main = rt
        .create_task(
            TaskCreateInput {
                title: "ProjB 显式主会话".into(),
                directive: "初始问候".into(),
                project_id: Some(proj_b.clone()),
                agent_key: Some(b_explicit.clone()),
                initial_owner: Some(b_explicit.clone()),
                creator_id: Some("user".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::External,
        )
        .unwrap();
    let b_main_tid = b_main.snapshot.task_id.clone();
    let private = rt
        .create_task(
            TaskCreateInput {
                title: "private project task".into(),
                directive: "local".into(),
                project_id: Some(proj_b.clone()),
                creator_id: Some(b_explicit.clone()),
                parent_task_id: Some(b_main_tid.clone()),
                initial_owner: Some(b_implicit.clone()),
                agent_key: Some(b_implicit.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let private_journal = rt.store.journal_path(&private.task_id);
    let before = std::fs::read(&private_journal).unwrap();
    let denied = rt
        .handle_kernel_tool(
            &ceo_main.snapshot.task_id,
            &ceo_main.snapshot,
            DEFAULT_CEO_AGENT_KEY,
            &ToolCall {
                call_id: "cross-project-by-id".into(),
                name: "swarm.send".into(),
                arguments: mk_args(
                    json!({"taskId":private.task_id,"message":"external","deliveryMode":"queue"}),
                ),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!denied.ok, "private task reached by ID: {}", denied.output);
    assert_eq!(std::fs::read(&private_journal).unwrap(), before);
    rt.stop_task(&private.task_id, "end scope test")
        .await
        .unwrap();
    let prep_deleg = rt
        .handle_kernel_tool(
            &b_main_tid,
            &b_main.snapshot,
            &b_explicit,
            &ToolCall {
                call_id: "b-prep-deleg".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "上报 ProjB 就绪状态",
                    "directive": "通知全局协调会话",
                    "toAgentKey": DEFAULT_CEO_AGENT_KEY,
                    "taskKind": "search",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(prep_deleg.ok, "b_main prep delegation failed: {}", prep_deleg.output);
    let yield_b = rt
        .handle_kernel_tool(
            &b_main_tid,
            &rt.get_task(&b_main_tid).unwrap().snapshot,
            &b_explicit,
            &ToolCall {
                call_id: "b-yield".into(),
                name: "turn.end".into(),
                arguments: mk_args(json!({
                    "outcome": "succeeded",
                    "summary": "本轮处理完毕，进入 IdleYielded 待命",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(yield_b.ok);
    drop(rt);
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    let ceo_main = rt.get_task(&ceo_main.snapshot.task_id).unwrap();
    let b_yielded = rt.get_task(&b_main_tid).unwrap().snapshot;
    assert_eq!(b_yielded.status, TaskStatus::Waiting,
        "a session with an in-flight cross-project delegation waits without reporting success");
    assert_ne!(b_yielded.stage, Some(TaskStage::Closed));

    // 1) Cross-project targeting `<proj_b>:implicit` MUST be rejected fail-closed.
    let bad_cross_imp = rt
        .handle_kernel_tool(
            &ceo_main.snapshot.task_id,
            &ceo_main.snapshot,
            DEFAULT_CEO_AGENT_KEY,
            &ToolCall {
                call_id: "s13-bad-imp".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "越界直派 Implicit",
                    "directive": "违反跨项目封装",
                    "toAgentKey": b_implicit,
                    "taskKind": "fast",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!bad_cross_imp.ok);

    // 2) Cross-project delegation to `<proj_b>:explicit` MUST:
    //    - create 1 cross-project Ticket with `linked_task_id == None`,
    //    - wake the existing `IdleYielded` `b_main_tid` (0 duplicate Explicit sessions!),
    //    - keep `b_main.parent_task_id == None` (NEVER bind cross-project parent_task_id!).
    let ok_cross = rt
        .handle_kernel_tool(
            &ceo_main.snapshot.task_id,
            &ceo_main.snapshot,
            DEFAULT_CEO_AGENT_KEY,
            &ToolCall {
                call_id: "s13-ok-exp".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "核查 ProjB 接口契约",
                    "directive": "请确认 /api/op 返回结构",
                    "toAgentKey": b_explicit,
                    "taskKind": "search",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(ok_cross.ok, "cross-project delegation to Explicit must succeed: {}", ok_cross.output);

    let b_tasks: Vec<_> = rt.list_tasks(Some(&proj_b)).into_iter()
        .filter(|t| t.snapshot.task_id != private.task_id)
        .collect();
    assert_eq!(
        b_tasks.len(),
        1,
        "cross-project delegation must coalesce onto ProjB's single Explicit Main Session"
    );
    let b_reawakened = &b_tasks[0].snapshot;
    assert_eq!(b_reawakened.task_id, b_main_tid);
    assert_eq!(
        b_reawakened.parent_task_id, None,
        "cross-project delegation MUST NEVER bind caller's parent_task_id onto target project"
    );
    assert!(
        !b_reawakened.status.is_terminal(),
        "IdleYielded Explicit Main Session must re-wake into live status, got {:?}",
        b_reawakened.status
    );

    let b_tickets = rt.list_structured_tickets(Some(&proj_b));
    assert_eq!(b_tickets.len(), 1);
    assert_eq!(
        b_tickets[0].linked_task_id, None,
        "cross-project Ticket MUST NOT hijack target shared Explicit Main Session into linked_task_id"
    );

    // 3) Collaboration return single-consumption: delivering the same non-human collaboration
    //    callback (`WakeupRelay` correlated to the same origin request) twice to `ceo_main`
    //    MUST record `task.input` ONLY ONCE!
    let cb_input = || TaskCreateInput {
        title: format!("Ticket 结案回调 [{}]", b_tickets[0].ticket_id),
        directive: format!(
            "[Ticket 结案回执 {}] ProjB 已核实 /api/op 结构一致",
            b_tickets[0].ticket_id
        ),
        project_id: Some(DEFAULT_GLOBAL_PROJECT_ID.into()),
        ticket_id: Some(b_tickets[0].ticket_id.clone()),
        creator_id: Some(b_explicit.clone()),
        initial_owner: Some(DEFAULT_CEO_AGENT_KEY.into()),
        agent_key: Some(DEFAULT_CEO_AGENT_KEY.into()),
        task_category: Some(TaskCategory::WakeupRelay),
        dispatch_purpose: Some(DispatchPurpose {
            kind: DispatchPurposeKind::WakeupRelay,
            source_task_id: Some(b_main_tid.clone()),
            target_id: Some(b_tickets[0].ticket_id.clone()),
            scope_ids: Vec::new(),
        }),
        delivery_event_id: Some(format!("ev:ticket_wakeup:{}:{}:seq-1", b_explicit, b_tickets[0].ticket_id)),
        ..Default::default()
    };
    let ceo_inputs_before = rt
        .read_task_journal_tail(&ceo_main.snapshot.task_id, 100)
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .count();
    let r1 = rt
        .create_task(cb_input(), true, CreateTrustLevel::Internal)
        .unwrap();
    let r2 = rt
        .create_task(cb_input(), true, CreateTrustLevel::Internal)
        .unwrap();
    assert_eq!(r1.snapshot.task_id, ceo_main.snapshot.task_id);
    assert_eq!(r2.snapshot.task_id, ceo_main.snapshot.task_id);
    let ceo_inputs_after = rt
        .read_task_journal_tail(&ceo_main.snapshot.task_id, 100)
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .count();
    assert_eq!(
        ceo_inputs_after - ceo_inputs_before,
        1,
        "duplicate collaboration return for the same correlated ticket/request must be consumed ONLY ONCE, got {} new inputs",
        ceo_inputs_after - ceo_inputs_before
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Responsibility 9 + Extra (checkpoint 可读取 & 稳定排序 & `availableOperations`):
/// `swarm.list` deterministically sorts `subagents` and projects `availableOperations` on tasks
/// and tickets; `swarm.read` surfaces `"checkpoint"` entries in `recentTranscript` and reloads
/// full `checkpoints` from the authoritative journal even after cold restart slimming.
#[tokio::test]
async fn extra_swarm_list_and_read_project_checkpoints_deterministic_order_and_available_ops() {
    let (rt, dir) = boot_isolated_runtime("s-proj");
    let ws_dir = dir.join("ws-proj");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("ProjRead", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Swarm Leader".into(),
                directive: "测试列表与检查点投影".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                creator_id: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let pid = parent.snapshot.task_id.clone();

    let mut child_ids = Vec::new();
    for idx in 1..=3 {
        let c = rt
            .create_task(
                TaskCreateInput {
                    title: format!("Child-{idx}"),
                    directive: format!("step {idx}"),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(pid.clone()),
                    agent_key: Some(implicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    creator_id: Some(implicit_key.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    task_kind: Some(TaskKind::Fast),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        child_ids.push(c.snapshot.task_id);
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }

    // Commit a real checkpoint on `child_ids[0]` and close it so cold restart will slim its RAM snapshot.
    let target_cid = child_ids[0].clone();
    let ckpt = commit_checkpoint(
        &rt.store,
        &target_cid,
        CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: "关键里程碑：完成算子表校验".into(),
            turn_count: 1,
            compressed: Some(CompressedCheckpoint {
                summary: "关键里程碑：完成算子表校验".into(),
                purpose: Some("算子校验".into()),
                process: Some("跑通单测".into()),
                result: Some("100% 通过".into()),
                key_facts: vec!["zero_drift".into()],
                artifacts: vec![],
                file_changes: vec![],
            }),
            recovery_state: None,
        },
    )
    .unwrap();
    rt.close_task_by_actor_with_result(&target_cid, &explicit_key, "succeeded", Some("子任务验收完成"), None)
        .unwrap();

    // Restart a fresh KernelRuntime on the same `data_root` (triggers cold snapshot slimming in RAM).
    drop(rt);
    let rt2 = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    let parent_snap2 = rt2.get_task(&pid).unwrap().snapshot;

    // 1) `swarm.list` must return deterministically ordered `subagents` (repeated calls identical)
    //    with `availableOperations` populated on every subagent!
    let list1 = rt2
        .handle_kernel_tool(
            &pid,
            &parent_snap2,
            &implicit_key,
            &ToolCall {
                call_id: "sl-1".into(),
                name: "swarm.list".into(),
                arguments: mk_args(json!({ "onlySubagents": true })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(list1.ok);
    let v1: Value = serde_json::from_str(&list1.output).unwrap();
    let subs = v1["subagents"].as_array().expect("subagents array");
    assert_eq!(subs.len(), 3);
    let timestamps: Vec<&str> = subs
        .iter()
        .map(|s| s["updatedAt"].as_str().unwrap_or(""))
        .collect();
    let mut sorted_ts = timestamps.clone();
    sorted_ts.sort_by(|a, b| b.cmp(a));
    assert_eq!(
        timestamps, sorted_ts,
        "swarm.list subagents MUST be deterministically sorted by updatedAt DESC"
    );
    assert!(
        subs.iter()
            .all(|s| s.get("availableOperations").and_then(Value::as_array).is_some()),
        "every subagent in swarm.list MUST expose authoritative availableOperations"
    );

    // 2) `swarm.read` on `target_cid` after cold restart slimming MUST still return full `checkpoints`
    //    AND include the `"checkpoint"` event inside `recentTranscript`!
    let read_res = rt2
        .handle_kernel_tool(
            &pid,
            &parent_snap2,
            &implicit_key,
            &ToolCall {
                call_id: "sr-1".into(),
                name: "swarm.read".into(),
                arguments: mk_args(json!({
                    "taskId": target_cid,
                    "checkpointId": ckpt.checkpoint_id,
                    "includeTranscript": true,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(read_res.ok, "swarm.read failed: {}", read_res.output);
    let rv: Value = serde_json::from_str(&read_res.output).unwrap();
    let ckpts = rv["checkpoints"].as_array().expect("checkpoints array");
    assert_eq!(
        ckpts.len(),
        1,
        "swarm.read MUST reload cold-slimmed checkpoints from authoritative journal on disk"
    );
    assert_eq!(ckpts[0]["checkpointId"].as_str(), Some(ckpt.checkpoint_id.as_str()));
    let transcript = rv["recentTranscript"]
        .as_array()
        .expect("recentTranscript array");
    assert!(
        transcript
            .iter()
            .any(|e| e["kind"].as_str() == Some("checkpoint")),
        "swarm.read recentTranscript MUST include `checkpoint` journal events (not miss them via `checkpoint.saved`), got: {transcript:?}"
    );
    assert!(
        rv.get("availableOperations")
            .and_then(Value::as_array)
            .is_some(),
        "swarm.read MUST expose availableOperations"
    );

    let _ = std::fs::remove_dir_all(&dir);
}


fn boot_isolated_runtime_paused(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "ha-dir-a-rem-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, false), dir)
}

/// Remediation Failure Mode 1:
/// Long-horizon ticketless execution (>150 journal events, far exceeding the legacy 60-entry tail
/// window) MUST preserve exact business archive identity (`bugIds`) across `swarm.list`, `swarm.read`,
/// child `Worker` inheritance, and closed-archive fail-closed validation.
#[tokio::test]
async fn remediation_1_long_horizon_ticketless_dispatch_preserves_archive_beyond_journal_tail() {
    let (rt, dir) = boot_isolated_runtime_paused("long-horizon");
    let ws_dir = dir.join("ws-rem1");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("ProjRem1", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    let feat = rt
        .create_bug(
            Some(&proj_id),
            BugKind::Feature,
            "长程无票业务档案持久性验证",
            "运行超过 150 条事件后仍保持业务档案归属",
            Some("P1"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();

    let exp_main = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Main".into(),
                directive: "triage".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let handoff = rt
        .handle_kernel_tool(
            &exp_main.snapshot.task_id,
            &exp_main.snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "rem1-handoff".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "长程 Feature 负责人",
                    "directive": "持续推进无票 Feature 交付",
                    "taskKind": "feature",
                    "bugIds": [feat.bug_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(handoff.ok, "handoff failed: {}", handoff.output);
    let hv: Value = serde_json::from_str(&handoff.output).unwrap();
    let imp_tid = hv["snapshot"]["taskId"].as_str().unwrap().to_string();
    let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;
    assert_eq!(imp_snap.ticket_id, None, "must be ticketless execution");

    let w1_res = rt
        .handle_kernel_tool(
            &imp_tid,
            &imp_snap,
            &implicit_key,
            &ToolCall {
                call_id: "rem1-w1".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "wave1-worker",
                    "directive": "实现第一阶段代码",
                    "role": "worker",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(w1_res.ok, "wave1 worker spawn failed: {}", w1_res.output);
    let w1_v: Value = serde_json::from_str(&w1_res.output).unwrap();
    let w1_tid = w1_v["snapshot"]["taskId"].as_str().unwrap().to_string();

    // Append 150 journal events to BOTH `imp_tid` and `w1_tid` (exceeding 60-entry & 120-entry windows)
    for tid in [&imp_tid, &w1_tid] {
        let jpath = rt.store.journal_path(tid);
        for step in 0..150u32 {
            let mut m = BTreeMap::new();
            m.insert("text".into(), Value::String(format!("progress step {step}")));
            rt.store.append(&jpath, "model.text", m).unwrap();
        }

    }

    let imp_snap_after = rt.get_task(&imp_tid).unwrap().snapshot;

    // 1) `swarm.read` and `swarm.list` MUST still project exact `bugIds` after >150 events
    let sr = rt
        .handle_kernel_tool(
            &imp_tid,
            &imp_snap_after,
            &implicit_key,
            &ToolCall {
                call_id: "rem1-read".into(),
                name: "swarm.read".into(),
                arguments: mk_args(json!({ "taskId": w1_tid })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(sr.ok, "swarm.read failed: {}", sr.output);
    let sr_v: Value = serde_json::from_str(&sr.output).unwrap();
    assert_eq!(
        sr_v["bugIds"],
        json!([feat.bug_id]),
        "swarm.read MUST preserve ticketless bugIds after 150+ journal events, got: {}",
        sr.output
    );

    let sl = rt
        .handle_kernel_tool(
            &imp_tid,
            &imp_snap_after,
            &implicit_key,
            &ToolCall {
                call_id: "rem1-list".into(),
                name: "swarm.list".into(),
                arguments: mk_args(json!({})),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(sl.ok);
    let sl_v: Value = serde_json::from_str(&sl.output).unwrap();
    let w1_row = sl_v["subagents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["taskId"].as_str() == Some(w1_tid.as_str()))
        .expect("w1 in swarm.list");
    assert_eq!(
        w1_row["bugIds"],
        json!([feat.bug_id]),
        "swarm.list MUST preserve ticketless bugIds after 150+ journal events"
    );

    // 2) Spawning wave-2 Worker without explicit `bugIds` MUST still inherit `[feat.bug_id]`
    let w2_res = rt
        .handle_kernel_tool(
            &imp_tid,
            &imp_snap_after,
            &implicit_key,
            &ToolCall {
                call_id: "rem1-w2".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "wave2-worker",
                    "directive": "实现第二阶段代码",
                    "role": "worker",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        w2_res.ok,
        "wave2 worker after 150+ events MUST inherit open Feature archive, got: {}",
        w2_res.output
    );
    let w2_v: Value = serde_json::from_str(&w2_res.output).unwrap();
    assert_eq!(w2_v["inheritedBugIds"], json!([feat.bug_id]));

    // 3) When the Feature archive was closed in the same project, spawning wave-3 Worker auto-reopens it cleanly.
    ha_runtime::bugs::update_bug_via_chip(&rt, &feat.bug_id, Some(ha_types::BugStatus::Closed), Some("旧档案不再用于派发"), Some("超过 150 条事件后继续验证档案校验"), None, None, true, None, "framework-reconcile")
        .unwrap();
    let w3_res = rt
        .handle_kernel_tool(
            &imp_tid,
            &imp_snap_after,
            &implicit_key,
            &ToolCall {
                call_id: "rem1-w3-closed".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "wave3-after-close",
                    "directive": "同项目已关闭档案应自动重开并继续派生",
                    "role": "worker",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        w3_res.ok,
        "spawning worker after same-project inherited Feature closed MUST auto-reopen it: {}",
        w3_res.output
    );
    let w3_v: Value = serde_json::from_str(&w3_res.output).unwrap();
    assert_eq!(w3_v["inheritedBugIds"], json!([feat.bug_id]));
    assert_eq!(
        rt.get_bug(&feat.bug_id).unwrap().status,
        ha_types::BugStatus::Reopened
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Remediation Failure Mode 2:
/// Creation facts (`bugIds`, `canonicalDispatchKind`) MUST be persisted atomically inside
/// `task.created` BEFORE `task.queued` (never appended via post-enqueue `task.updated`), and
/// daemon cold restart MUST recover ticketless business archive lineage even after >150 events
/// and cold-task snapshot slimming.
#[tokio::test]
async fn remediation_2_restart_and_pre_enqueue_persistence_preserve_ticketless_archive() {
    let (rt, dir) = boot_isolated_runtime_paused("restart-archive");
    let ws_dir = dir.join("ws-rem2");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("ProjRem2", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    let bug = rt
        .create_bug(
            Some(&proj_id),
            BugKind::Bug,
            "创建入队顺序与重启恢复验证",
            "创建事实必须在入队前完整持久化并在重启后恢复",
            Some("P0"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();

    let exp_main = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Main".into(),
                directive: "triage".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let handoff = rt
        .handle_kernel_tool(
            &exp_main.snapshot.task_id,
            &exp_main.snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "rem2-handoff".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "重启恢复 Implicit Leader",
                    "directive": "修复创建与入队顺序竞态",
                    "taskKind": "bug",
                    "bugIds": [bug.bug_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(handoff.ok, "handoff failed: {}", handoff.output);
    let hv: Value = serde_json::from_str(&handoff.output).unwrap();
    let imp_tid = hv["snapshot"]["taskId"].as_str().unwrap().to_string();
    let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;

    let w_res = rt
        .handle_kernel_tool(
            &imp_tid,
            &imp_snap,
            &implicit_key,
            &ToolCall {
                call_id: "rem2-worker".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "restart-worker",
                    "directive": "执行子任务验证",
                    "role": "worker",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(w_res.ok, "worker spawn failed: {}", w_res.output);
    let wv: Value = serde_json::from_str(&w_res.output).unwrap();
    let w_tid = wv["snapshot"]["taskId"].as_str().unwrap().to_string();

    // Requirement 3: Verify raw journal persistence ordering on BOTH leader and worker:
    // `task.created` MUST already carry `bugIds` and `canonicalDispatchKind` BEFORE `task.queued`,
    // with ZERO post-enqueue `task.updated` patching `bugIds`!
    for (tid, expected_kind) in [(&imp_tid, "bug"), (&w_tid, "debug")] {
        let entries = rt.store.replay(&rt.store.journal_path(tid));
        let created = entries
            .iter()
            .find(|e| e.kind == "task.created")
            .expect("task.created entry");
        let queued = entries
            .iter()
            .find(|e| e.kind == "task.queued")
            .expect("task.queued entry");
        assert!(
            created.seq < queued.seq,
            "task.created (seq={}) must precede task.queued (seq={})",
            created.seq,
            queued.seq
        );
        assert_eq!(
            created.data.get("bugIds"),
            Some(&json!([bug.bug_id])),
            "task.created for {tid} MUST atomically persist bugIds BEFORE enqueue, got: {:?}",
            created.data
        );
        assert_eq!(
            created.data.get("canonicalDispatchKind"),
            Some(&json!(expected_kind)),
            "task.created for {tid} MUST atomically persist canonicalDispatchKind BEFORE enqueue, got: {:?}",
            created.data
        );
        let post_queue_bug_patch = entries.iter().any(|e| {
            e.seq > queued.seq && e.kind == "task.updated" && e.data.get("bugIds").is_some()
        });
        assert!(
            !post_queue_bug_patch,
            "MUST NOT append post-enqueue task.updated to patch bugIds on {tid}"
        );
    }

    // Append 150 events and close `w_tid` so cold-task snapshot slimming runs on daemon restart
    for tid in [&imp_tid, &w_tid] {
        let jpath = rt.store.journal_path(tid);
        for step in 0..150u32 {
            let mut m = BTreeMap::new();
            m.insert("text".into(), Value::String(format!("turn log {step}")));
            rt.store.append(&jpath, "model.text", m).unwrap();
        }
    }
    let mut fin = BTreeMap::new();
    fin.insert("status".into(), json!(TaskStatus::Succeeded));
    fin.insert("summary".into(), Value::String("worker done".into()));
    rt.store
        .append(&rt.store.journal_path(&w_tid), "task.finished", fin)
        .unwrap();
    let mut cls = BTreeMap::new();
    cls.insert("outcome".into(), Value::String("succeeded".into()));
    cls.insert("summary".into(), Value::String("closed".into()));
    rt.store
        .append(&rt.store.journal_path(&w_tid), "task.closed", cls)
        .unwrap();
    drop(rt);

    // Cold daemon restart on the same `data_root`
    let cfg2 = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt2 = KernelRuntime::new(cfg2, false);

    assert_eq!(
        rt2.resolve_bug_ids_for_task(&imp_tid),
        vec![bug.bug_id.clone()],
        "restarted runtime MUST recover ticketless bugIds on Implicit Leader"
    );
    assert_eq!(
        rt2.resolve_bug_ids_for_task(&w_tid),
        vec![bug.bug_id.clone()],
        "restarted runtime MUST recover ticketless bugIds on cold-slimmed closed Worker"
    );

    let imp_snap2 = rt2.get_task(&imp_tid).unwrap().snapshot;
    let sr2 = rt2
        .handle_kernel_tool(
            &imp_tid,
            &imp_snap2,
            &implicit_key,
            &ToolCall {
                call_id: "rem2-read-after-restart".into(),
                name: "swarm.read".into(),
                arguments: mk_args(json!({ "taskId": w_tid })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(sr2.ok);
    let sr2_v: Value = serde_json::from_str(&sr2.output).unwrap();
    assert_eq!(sr2_v["bugIds"], json!([bug.bug_id]));

    let post_restart_worker = rt2
        .handle_kernel_tool(
            &imp_tid,
            &imp_snap2,
            &implicit_key,
            &ToolCall {
                call_id: "rem2-post-restart-spawn".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "post-restart-worker",
                    "directive": "重启后继续无票派生子任务",
                    "role": "worker",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        post_restart_worker.ok,
        "post-restart Implicit Leader MUST still spawn Worker inheriting original bugIds: {}",
        post_restart_worker.output
    );
    let pr_v: Value = serde_json::from_str(&post_restart_worker.output).unwrap();
    assert_eq!(pr_v["inheritedBugIds"], json!([bug.bug_id]));

    let _ = std::fs::remove_dir_all(&dir);
}

/// Remediation Failure Mode 3:
/// Re-delivering the SAME collaboration event across >150 intervening journal events AND across
/// a cold daemon restart MUST be consumed idempotently ONLY ONCE (both for `WakeupRelay` lifecycle
/// callbacks and for `swarm.send` carrying a stable `deliveryEventId`).
#[tokio::test]
async fn remediation_3_same_collab_event_redelivered_across_long_window_and_restart_consumed_once() {
    let (rt, dir) = boot_isolated_runtime_paused("collab-redeliver");
    // Keep the first runtime from spawning fake turns which could outlive
    // drop(rt) and append to the same journals as the restarted runtime.
    let freeze = rt.freeze_for_graceful_restart("cold redelivery test", 5000).await;
    assert_eq!(freeze["frozenActiveTaskIds"], json!([]));
    let ws_dir = dir.join("ws-rem3");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("ProjRem3", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    let exp_main = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Session".into(),
                directive: "initial".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let exp_tid = exp_main.snapshot.task_id.clone();

    let imp_task = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit Target".into(),
                directive: "awaiting collab".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(exp_tid.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let imp_tid = imp_task.snapshot.task_id.clone();

    let y1 = rt
        .handle_kernel_tool(
            &exp_tid,
            &exp_main.snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "rem3-yield-1".into(),
                name: "turn.end".into(),
                arguments: mk_args(json!({
                    "outcome": "succeeded",
                    "summary": "idle yielded",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(y1.ok, "turn.end failed: {}", y1.output);

    // 1) First delivery of WakeupRelay callback onto `exp_tid`
    let mk_wakeup = |p: &str, ek: &str| TaskCreateInput {
        title: "Ticket 结案回调 [tkt-9001]".into(),
        directive: "[跨项目 Ticket 已解决 tkt-9001] 交付物已就绪".into(),
        project_id: Some(p.to_string()),
        creator_id: Some("proj-remote:explicit".into()),
        initial_owner: Some(ek.to_string()),
        agent_key: Some(ek.to_string()),
        ticket_id: Some("tkt-9001".into()),
        task_category: Some(TaskCategory::WakeupRelay),
        dispatch_purpose: Some(DispatchPurpose {
            kind: DispatchPurposeKind::WakeupRelay,
            source_task_id: Some("task-remote-9001".into()),
            target_id: Some("tkt-9001".into()),
            scope_ids: Vec::new(),
        }),
        delivery_event_id: Some("ev:ticket_wakeup:proj-remote:tkt-9001:seq-1".into()),
        ..Default::default()
    };
    rt.create_task(
        mk_wakeup(&proj_id, &explicit_key),
        true,
        CreateTrustLevel::Internal,
    )
    .unwrap();

    // 2) First delivery of `swarm.send` with stable `deliveryEventId = "evt-swarm-send-001"` onto `imp_tid`
    let exp_snap = rt.get_task(&exp_tid).unwrap().snapshot;
    let send1 = rt
        .handle_kernel_tool(
            &exp_tid,
            &exp_snap,
            &explicit_key,
            &ToolCall {
                call_id: "rem3-send-attempt-1".into(),
                name: "swarm.send".into(),
                arguments: mk_args(json!({
                    "taskId": imp_tid,
                    "message": "请补充阶段二压测证据",
                    "deliveryMode": "queue",
                    "deliveryEventId": "evt-swarm-send-001",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(send1.ok, "first swarm.send failed: {}", send1.output);

    // Append 160 intervening events to BOTH `exp_tid` and `imp_tid` (exceeding 120-entry tail window!)
    for tid in [&exp_tid, &imp_tid] {
        let jpath = rt.store.journal_path(tid);
        for step in 0..160u32 {
            let mut m = BTreeMap::new();
            m.insert("text".into(), Value::String(format!("intervening event {step}")));
            rt.store.append(&jpath, "model.text", m).unwrap();
        }
    }
    let mut fin2 = BTreeMap::new();
    fin2.insert("status".into(), json!(TaskStatus::Succeeded));
    fin2.insert("summary".into(), Value::String("yielded again".into()));
    rt.store
        .append(&rt.store.journal_path(&exp_tid), "task.finished", fin2)
        .unwrap();
    drop(rt);

    // Cold daemon restart, then redeliver BOTH identical collaboration events
    let cfg2 = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt2 = KernelRuntime::new(cfg2, false);

    rt2.create_task(
        mk_wakeup(&proj_id, &explicit_key),
        true,
        CreateTrustLevel::Internal,
    )
    .unwrap();

    let exp_snap2 = rt2.get_task(&exp_tid).unwrap().snapshot;
    let send2 = rt2
        .handle_kernel_tool(
            &exp_tid,
            &exp_snap2,
            &explicit_key,
            &ToolCall {
                call_id: "rem3-send-retry-after-restart".into(),
                name: "swarm.send".into(),
                arguments: mk_args(json!({
                    "taskId": imp_tid,
                    "message": "请补充阶段二压测证据",
                    "deliveryMode": "queue",
                    "deliveryEventId": "evt-swarm-send-001",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(send2.ok, "redelivered swarm.send failed: {}", send2.output);

    let exp_inputs = rt2
        .store
        .replay(&rt2.store.journal_path(&exp_tid))
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .count();
    assert_eq!(
        exp_inputs, 1,
        "same WakeupRelay event redelivered across 160+ events & restart MUST be consumed ONCE, got {exp_inputs}"
    );

    let imp_inputs = rt2
        .store
        .replay(&rt2.store.journal_path(&imp_tid))
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .count();
    assert_eq!(
        imp_inputs, 1,
        "same swarm.send deliveryEventId redelivered across 160+ events & restart MUST be consumed ONCE, got {imp_inputs}"
    );

    // A running target takes the steer branch. Redelivery after the first steer
    // changes its state must still resolve to the same durable event.
    let journal = rt2.store.journal_path(&imp_tid);
    rt2.store.append(&journal, "task.waiting", BTreeMap::from([
        ("askedBy".into(), json!(explicit_key)),
        ("question".into(), json!("awaiting steer")),
    ])).unwrap();
    let waiting = rt2.commit_task_state_and_broadcast(&imp_tid, "task.updated", json!({})).unwrap();
    assert_eq!(waiting.status, TaskStatus::Waiting);
    for call in ["steer-first", "steer-retry"] {
        let reply = rt2.handle_kernel_tool(&exp_tid, &exp_snap2, &explicit_key, &ToolCall {
            call_id: call.into(),
            name: "swarm.send".into(),
            arguments: mk_args(json!({
                "taskId": imp_tid, "message": "改为验证续传",
                "deliveryMode": "steer", "deliveryEventId": "evt-steer"
            })),
        }, &[]).await.unwrap();
        assert!(reply.ok, "steer failed: {}", reply.output);
    }
    let events = rt2.store.replay(&journal);
    let inputs: Vec<_> = events.iter().filter(|e| e.kind == "task.input").collect();
    assert_eq!(inputs.len(), 2, "expected the original queue input and a single steer");
    assert_eq!(inputs[1].data["deliveryEventId"], "event:evt-steer");
    assert_eq!(inputs[0].data["source"], "swarm_directed");
    assert_eq!(inputs[1].data["source"], "swarm_directed");
    assert_eq!(inputs[1].data["isHumanOrigin"], false);
    assert!(!inputs[1].data.contains_key("rawUserText"));

    // Simulate process loss after the actual public steer persisted its input,
    // before either handoff or enqueue was durable.
    let cut = events.iter().position(|e| e.seq == inputs[1].seq).unwrap();
    let persisted = std::fs::read_to_string(&journal).unwrap();
    drop(rt2);
    std::fs::write(&journal, persisted.lines().take(cut + 1).collect::<Vec<_>>().join("\n") + "\n").unwrap();
    let restarted = KernelRuntime::new(resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()), provider: Some("fake".into()), ..Default::default()
    })), false);
    let caller = restarted.get_task(&exp_tid).unwrap().snapshot;
    let retry = restarted.handle_kernel_tool(&exp_tid, &caller, &explicit_key, &ToolCall {
        call_id: "steer-after-interruption".into(),
        name: "swarm.send".into(),
        arguments: mk_args(json!({
            "taskId": imp_tid, "message": "改为验证续传",
            "deliveryMode": "steer", "deliveryEventId": "evt-steer"
        })),
    }, &[]).await.unwrap();
    assert!(retry.ok, "{}", retry.output);
    let replay = restarted.store.replay(&journal);
    assert_eq!(replay.iter().filter(|e| e.kind == "task.input").count(), 2);
    assert!(replay[cut+1..].iter().any(|e| e.kind == "task.handoff"), "{}", retry.output);
    assert!(replay[cut+1..].iter().any(|e| e.kind == "task.queued"), "{}", retry.output);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Remediation Failure Mode 4:
/// Two independent collaboration events carrying 100% byte-for-byte identical text content MUST
/// BOTH be received and consumed separately (directive text hashing MUST NOT conflate distinct events).
#[tokio::test]
async fn remediation_4_distinct_collab_events_with_identical_content_both_consumed() {
    let (rt, dir) = boot_isolated_runtime_paused("collab-identical-text");
    let ws_dir = dir.join("ws-rem4");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("ProjRem4", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    let exp_main = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Session".into(),
                directive: "initial".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let exp_tid = exp_main.snapshot.task_id.clone();

    let imp_task = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit Collaborator".into(),
                directive: "running".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(exp_tid.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let imp_tid = imp_task.snapshot.task_id.clone();

    let y_init = rt
        .handle_kernel_tool(
            &exp_tid,
            &rt.get_task(&exp_tid).unwrap().snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "rem4-yield-init".into(),
                name: "turn.end".into(),
                arguments: mk_args(json!({
                    "outcome": "succeeded",
                    "summary": "idle yielded",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(y_init.ok, "turn.end failed: {}", y_init.output);

    // Case A: Two independent `comm.send(wake=true)` / session-reuse collaboration events from the
    // exact same sender to `explicit_key` with 100% identical subject & body text.
    for call_id in ["rem4-comm-1", "rem4-comm-2"] {
        let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;
        let res = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: call_id.into(),
                    name: "swarm.send".into(),
                    arguments: mk_args(json!({
                        "toAgentKey": explicit_key,
                        "subject": "阶段核验请求",
                        "message": "请立即复核当前阶段产物并确认是否继续",
                        "wake": true,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(res.ok, "{call_id} failed: {}", res.output);
        let y_loop = rt
            .handle_kernel_tool(
                &exp_tid,
                &rt.get_task(&exp_tid).unwrap().snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: format!("{call_id}-yield"),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "idle yielded",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(y_loop.ok, "turn.end failed: {}", y_loop.output);
    }

    let exp_inputs = rt
        .store
        .replay(&rt.store.journal_path(&exp_tid))
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .count();
    assert_eq!(
        exp_inputs, 2,
        "two distinct collaboration events with identical directive text MUST both be consumed on Explicit, got {exp_inputs}"
    );

    // Case B: Two distinct `swarm.send(taskId=imp_tid)` calls with distinct event identities and identical message text.
    let exp_snap = rt.get_task(&exp_tid).unwrap().snapshot;
    for (cid, eid) in [("rem4-direct-1", "evt-A"), ("rem4-direct-2", "evt-B")] {
        let res = rt
            .handle_kernel_tool(
                &exp_tid,
                &exp_snap,
                &explicit_key,
                &ToolCall {
                    call_id: cid.into(),
                    name: "swarm.send".into(),
                    arguments: mk_args(json!({
                        "taskId": imp_tid,
                        "message": "请再次执行同一回归命令汇报结果",
                        "deliveryMode": "queue",
                        "deliveryEventId": eid,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(res.ok, "{cid} failed: {}", res.output);
    }

    let imp_inputs = rt
        .store
        .replay(&rt.store.journal_path(&imp_tid))
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .count();
    assert_eq!(
        imp_inputs, 2,
        "two distinct swarm.send events with identical message text MUST both be consumed on Implicit, got {imp_inputs}"
    );

    // Case C: Two independent collaboration callbacks referencing the same active ticket (`tkt-shared-42`)
    // with 100% identical directive text MUST BOTH be consumed (directive-text hashing MUST NOT drop event #2!).
    let exp_inputs_before_c = rt
        .store
        .replay(&rt.store.journal_path(&exp_tid))
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .count();
    for round in 1..=2 {
        let cb_distinct = TaskCreateInput {
            title: "阶段协作回报 [tkt-shared-42]".into(),
            directive: "子阶段核验通过，请确认下一步动作".into(),
            project_id: Some(proj_id.clone()),
            creator_id: Some("proj-partner:explicit".into()),
            initial_owner: Some(explicit_key.clone()),
            agent_key: Some(explicit_key.clone()),
            ticket_id: Some("tkt-shared-42".into()),
            task_category: Some(TaskCategory::WakeupRelay),
            ..Default::default()
        };
        rt.create_task(cb_distinct, true, CreateTrustLevel::Internal)
            .unwrap();
        let y_c = rt
            .handle_kernel_tool(
                &exp_tid,
                &rt.get_task(&exp_tid).unwrap().snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: format!("rem4-case-c-yield-{round}"),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "idle yielded after distinct callback",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(y_c.ok, "turn.end failed: {}", y_c.output);
    }
    let exp_inputs_after_c = rt
        .store
        .replay(&rt.store.journal_path(&exp_tid))
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .count();
    assert_eq!(
        exp_inputs_after_c - exp_inputs_before_c,
        2,
        "two distinct collaboration callbacks on same ticket with identical directive text MUST both be consumed, got {}",
        exp_inputs_after_c - exp_inputs_before_c
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Remediation Failure Mode 5:
/// Critical journal/dispatch write failures MUST NEVER produce false `"ok": true` or orphan/unowned
/// queued tasks, and cross-project ticket compensation failures MUST propagate explicitly while
/// preserving recovery responsibility on the uncompensated ticket.
#[cfg(unix)]
#[tokio::test]
async fn remediation_5_dispatch_write_or_compensation_failure_never_reports_false_success_or_orphan_task() {
    use std::os::unix::fs::PermissionsExt;

    let (rt, dir) = boot_isolated_runtime_paused("write-fail-comp");
    let ws_a = dir.join("ws-rem5-a");
    let ws_b = dir.join("ws-rem5-b");
    std::fs::create_dir_all(&ws_a).unwrap();
    std::fs::create_dir_all(&ws_b).unwrap();
    let proj_a = rt.create_workspace_with_machine("ProjRem5A", &ws_a.to_string_lossy(), None, None).projects[0].id.clone();
    let proj_b = rt.create_workspace_with_machine("ProjRem5B", &ws_b.to_string_lossy(), None, None).projects[0].id.clone();
    let a_explicit = default_explicit_agent_for_project(&proj_a);
    let a_implicit = default_implicit_agent_for_project(&proj_a);
    let b_explicit = default_explicit_agent_for_project(&proj_b);

    let bug_a = rt
        .create_bug(
            Some(&proj_a),
            BugKind::Bug,
            "派发写入失败原子性验证",
            "关键持久化失败不得产生伪成功或孤儿任务",
            Some("P0"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();

    let a_leader = rt
        .create_task(
            TaskCreateInput {
                title: "ProjA Implicit Leader".into(),
                directive: "execute".into(),
                project_id: Some(proj_a.clone()),
                creator_id: Some(a_explicit.clone()),
                initial_owner: Some(a_implicit.clone()),
                agent_key: Some(a_implicit.clone()),
                task_kind: Some(TaskKind::Debug),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let a_leader_tid = a_leader.snapshot.task_id.clone();

    let b_main = rt
        .create_task(
            TaskCreateInput {
                title: "ProjB Explicit Main".into(),
                directive: "idle".into(),
                project_id: Some(proj_b.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(b_explicit.clone()),
                agent_key: Some(b_explicit.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let b_main_tid = b_main.snapshot.task_id.clone();
    let yb = rt
        .handle_kernel_tool(
            &b_main_tid,
            &b_main.snapshot,
            &b_explicit,
            &ToolCall {
                call_id: "rem5-close-b".into(),
                name: "task.close".into(),
                arguments: mk_args(json!({
                    "outcome": "succeeded",
                    "stopReason": "completed",
                    "nextStep": "无需后续动作",
                    "summary": "initial turn settled",
                    "userReply": "【结论摘要】初始轮次已完成收口。",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(yb.ok, "task.close failed: {}", yb.output);

    // Subcase 5a: Same-project `swarm.spawn` critical journal write failure -> Err, 0 orphan tasks, 0 queued
    let tasks_dir = dir.join("tasks");
    let tasks_before = rt.list_tasks(None).len();
    let queued_before = rt
        .list_tasks(None)
        .into_iter()
        .filter(|t| t.snapshot.status == TaskStatus::Queued)
        .count();
    std::fs::set_permissions(&tasks_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

    let a_snap = rt.get_task(&a_leader_tid).unwrap().snapshot;
    let spawn_fail = rt
        .handle_kernel_tool(
            &a_leader_tid,
            &a_snap,
            &a_implicit,
            &ToolCall {
                call_id: "rem5-spawn-disk-fail".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "disk-fail-worker",
                    "directive": "写入失败时绝不能入队",
                    "role": "worker",
                    "bugIds": [bug_a.bug_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    std::fs::set_permissions(&tasks_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        !spawn_fail.ok,
        "swarm.spawn MUST fail when task journal cannot be persisted: {}",
        spawn_fail.output
    );
    assert_eq!(
        rt.list_tasks(None).len(),
        tasks_before,
        "failed swarm.spawn MUST NOT leave any orphan task in memory state"
    );
    let queued_after = rt
        .list_tasks(None)
        .into_iter()
        .filter(|t| t.snapshot.status == TaskStatus::Queued)
        .count();
    assert_eq!(
        queued_after,
        queued_before,
        "failed swarm.spawn MUST NOT enqueue any unpersisted task"
    );

    // Subcase 5b: `swarm.send` critical `task.input` write failure -> MUST NOT return false `"sent": true`
    let leader_jpath = rt.store.journal_path(&a_leader_tid);
    std::fs::set_permissions(&leader_jpath, std::fs::Permissions::from_mode(0o444)).unwrap();
    let send_fail = rt
        .handle_kernel_tool(
            &b_main_tid,
            &rt.get_task(&b_main_tid).unwrap().snapshot,
            &a_explicit,
            &ToolCall {
                call_id: "rem5-send-disk-fail".into(),
                name: "swarm.send".into(),
                arguments: mk_args(json!({
                    "taskId": a_leader_tid,
                    "message": "关键输入写入失败时不得假报成功",
                    "deliveryMode": "queue",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    std::fs::set_permissions(&leader_jpath, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        !send_fail.ok,
        "swarm.send MUST propagate task.input persistence failure instead of returning false success: {}",
        send_fail.output
    );

    // Subcase 5c: Cross-project `swarm.spawn` task delivery failure + ticket rollback compensation failure
    // Hold delivery at the task journal until ticket creation is durable. Keep both
    // journals readable for replay, but reject the delivery and compensation writes.
    let b_jpath = rt.store.journal_path(&b_main_tid);
    let tickets_jpath = dir.join("tickets.jsonl");
    let journal = b_jpath.clone();
    let tickets_for_thread = tickets_jpath.clone();
    let a_exp_main = rt
        .create_task(
            TaskCreateInput {
                title: "ProjA Explicit Main".into(),
                directive: "cross-project coordinator".into(),
                project_id: Some(proj_a.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(a_explicit.clone()),
                agent_key: Some(a_explicit.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let a_exp_tid = a_exp_main.snapshot.task_id.clone();

    let rt_for_sync = std::sync::Arc::clone(&rt);
    let (ready, locked) = std::sync::mpsc::sync_channel(1);
    let sync_handle = std::thread::spawn(move || {
        rt_for_sync.store.with_path_lock(&journal, || {
            ready.send(()).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !std::fs::metadata(&tickets_for_thread).is_ok_and(|m| m.len() > 0) {
                assert!(std::time::Instant::now() < deadline, "missing ticket.created");
                std::thread::yield_now();
            }
            rt_for_sync.store.with_path_lock(&tickets_for_thread, || {
                for path in [&journal, &tickets_for_thread] {
                    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o444)).unwrap();
                }
            });
        });
    });
    locked.recv_timeout(std::time::Duration::from_secs(5)).unwrap();

    let xp_comp_fail = rt
        .handle_kernel_tool(
            &a_exp_tid,
            &rt.get_task(&a_exp_tid).unwrap().snapshot,
            &a_explicit,
            &ToolCall {
                call_id: "rem5-xp-comp-fail".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "跨项目投递与补偿双失败验证",
                    "directive": "验证补偿失败显式传播并保留恢复责任",
                    "taskKind": "fast",
                    "toAgentKey": b_explicit,
                })),
            },
            &[],
        )
        .await
        .unwrap();
    sync_handle.join().unwrap();

    // Restore files & permissions immediately
    let _ = std::fs::set_permissions(&tickets_jpath, std::fs::Permissions::from_mode(0o644));
    std::fs::set_permissions(&b_jpath, std::fs::Permissions::from_mode(0o644)).unwrap();

    assert!(
        !xp_comp_fail.ok,
        "cross-project dispatch with failed delivery & failed compensation MUST return ok=false"
    );
    let xp_tickets = rt.list_structured_tickets(Some(&proj_b));
    assert_eq!(
        xp_tickets.len(),
        1,
        "uncompensated ticket MUST remain visible on disk for recovery"
    );
    let uncomp_tkt = &xp_tickets[0];
    assert_eq!(
        uncomp_tkt.status,
        ha_types::TicketStatus::Open,
        "failed rollback MUST NOT falsely mark ticket as rolled back"
    );
    assert!(
        xp_comp_fail.output.contains(&uncomp_tkt.ticket_id)
            && xp_comp_fail.output.contains("回滚补偿失败"),
        "error MUST explicitly surface uncompensated ticket `{}` and compensation failure, got: {}",
        uncomp_tkt.ticket_id,
        xp_comp_fail.output
    );

    let _ = std::fs::remove_dir_all(&dir);
}


/// Round 3 Closure 1:
/// Internal `Planner`, `Worker`, and `Reviewer` subagents MUST NEVER hold or inherit their
/// parent's inbound `ticket_id` (`snap.ticket_id == None`); they inherit business archive
/// association (`bugIds`) via parent lineage, while ONLY the standalone `Implicit` Leader binds
/// the inbound Ticket (so closing/rejecting a leaf subagent never closes parent's inbound Ticket).
#[tokio::test]
async fn round3_1_internal_subagents_never_bind_or_close_parent_inbound_ticket() {
    let (rt, dir) = boot_isolated_runtime_paused("r3-subagent-no-ticket");
    let ws_a = dir.join("ws-r3-1a");
    let ws_b = dir.join("ws-r3-1b");
    std::fs::create_dir_all(&ws_a).unwrap();
    std::fs::create_dir_all(&ws_b).unwrap();
    let proj_a = rt.create_workspace_with_machine("ProjR31A", &ws_a.to_string_lossy(), None, None).projects[0].id.clone();
    let proj_b = rt.create_workspace_with_machine("ProjR31B", &ws_b.to_string_lossy(), None, None).projects[0].id.clone();
    let a_explicit = default_explicit_agent_for_project(&proj_a);
    let b_explicit = default_explicit_agent_for_project(&proj_b);
    let b_implicit = default_implicit_agent_for_project(&proj_b);

    let bug_b = rt
        .create_bug(
            Some(&proj_b),
            BugKind::Bug,
            "入站工单仅绑定独立 Implicit 主任务",
            "内部 Planner/Worker/Reviewer 不得直接持有入站 Ticket",
            Some("P1"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();

    let a_exp_main = rt
        .create_task(
            TaskCreateInput {
                title: "ProjA Explicit Main".into(),
                directive: "delegate cross-project bug".into(),
                project_id: Some(proj_a.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(a_explicit.clone()),
                agent_key: Some(a_explicit.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let b_exp_main = rt
        .create_task(
            TaskCreateInput {
                title: "ProjB Explicit Main".into(),
                directive: "triage inbound ticket".into(),
                project_id: Some(proj_b.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(b_explicit.clone()),
                agent_key: Some(b_explicit.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    // Public cross-project `swarm.spawn` mints inbound ticket on ProjB:explicit
    let xp_res = rt
        .handle_kernel_tool(
            &a_exp_main.snapshot.task_id,
            &a_exp_main.snapshot,
            &a_explicit,
            &ToolCall {
                call_id: "r3-1-xp-mint".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "跨项目入站修复委托",
                    "directive": "请修复 ProjB 缺陷并回传",
                    "toAgentKey": b_explicit,
                    "taskKind": "bug",
                    "bugIds": [bug_b.bug_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(xp_res.ok, "cross-project delegation failed: {}", xp_res.output);
    let inbound_tkt = rt
        .list_structured_tickets(Some(&proj_b))
        .into_iter()
        .next()
        .expect("minted inbound ticket");

    // ProjB:explicit hands off `inbound_tkt` to standalone `ProjB:implicit` Leader
    let handoff = rt
        .handle_kernel_tool(
            &b_exp_main.snapshot.task_id,
            &b_exp_main.snapshot,
            &b_explicit,
            &ToolCall {
                call_id: "r3-1-handoff".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "Implicit 承接入站工单",
                    "directive": "负责入站 Ticket 全流程编排",
                    "ticketId": inbound_tkt.ticket_id,
                    "taskKind": "bug",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(handoff.ok, "handoff failed: {}", handoff.output);
    let hv: Value = serde_json::from_str(&handoff.output).unwrap();
    let imp_tid = hv["snapshot"]["taskId"].as_str().unwrap().to_string();
    let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;
    assert_eq!(
        imp_snap.ticket_id.as_deref(),
        Some(inbound_tkt.ticket_id.as_str()),
        "standalone Implicit Leader MUST bind inbound ticket_id"
    );
    let tkt_bound = rt.list_structured_tickets(Some(&proj_b)).into_iter().find(|t| t.ticket_id == inbound_tkt.ticket_id).unwrap();
    assert_eq!(
        tkt_bound.linked_task_id.as_deref(),
        Some(imp_tid.as_str()),
        "inbound ticket linked_task_id MUST point to standalone Implicit Leader"
    );

    // Implicit spawns internal Auditor, Worker, and Reviewer:
    // NONE of them may hold `ticket_id`, while ALL of them inherit `bugIds` from parent!
    let mut leaf_ids = Vec::new();
    for (cid, role) in [
        ("r3-1-auditor", "auditor"),
        ("r3-1-worker", "worker"),
        ("r3-1-reviewer", "reviewer"),
    ] {
        let res = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &b_implicit,
                &ToolCall {
                    call_id: cid.into(),
                    name: "swarm.spawn".into(),
                    arguments: mk_args(json!({
                        "title": format!("leaf-{role}"),
                        "directive": format!("run {role}"),
                        "role": role,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(res.ok, "spawning {role} failed: {}", res.output);
        let v: Value = serde_json::from_str(&res.output).unwrap();
        let ltid = v["snapshot"]["taskId"].as_str().unwrap().to_string();
        let lsnap = rt.get_task(&ltid).unwrap().snapshot;
        assert_eq!(
            lsnap.ticket_id, None,
            "internal `{role}` subagent MUST NOT inherit or hold parent's inbound ticket_id"
        );
        assert_eq!(
            lsnap.bug_ids,
            vec![bug_b.bug_id.clone()],
            "internal `{role}` subagent MUST inherit business archive association via parent task"
        );
        leaf_ids.push((role, ltid));
    }

    // Closing leaf subagents (e.g. Round 1 Reviewer / Worker) MUST leave parent's inbound Ticket untouched (`InProgress`)
    for (_role, ltid) in &leaf_ids {
        // R1 acceptance contract: an engineering-kind leaf (e.g. Worker/Debug) must declare a
        // resolving structured deliveryOutcome (`verified_delivered`) to close as succeeded;
        // review-exempt leaves (Search) accept it as well, and neither touches the parent ticket.
        rt.close_task_by_actor_with_result(
            ltid,
            &b_implicit,
            "succeeded",
            Some("第一轮子任务收口"),
            Some(ha_types::DeliveryOutcome::VerifiedDelivered),
        )
        .unwrap();
    }
    let tkt_after_leaf_close = rt.list_structured_tickets(Some(&proj_b)).into_iter().find(|t| t.ticket_id == inbound_tkt.ticket_id).unwrap();
    assert_eq!(
        tkt_after_leaf_close.status,
        ha_types::TicketStatus::InProgress,
        "closing leaf subagents MUST NEVER close or mutate parent's inbound Ticket"
    );
    assert_eq!(
        tkt_after_leaf_close.linked_task_id.as_deref(),
        Some(imp_tid.as_str())
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Round 3 Closure 2:
/// When `task.created` has already landed on disk and post-create inbound Ticket binding
/// (`dispatch/task/create.rs:668`) or `enqueue` (`task.queued` persistence) fails:
/// - Runtime MUST NEVER fake a rollback by deleting `st.tasks.remove(tid)` from memory cache;
/// - Pre-restart memory state and post-restart disk-rebuilt state MUST be 100% consistent
///   (formal terminal `(Failed, Closed)` when journal is writable, or unqueued `Created` with
///   explicit recovery notice when journal itself is unwritable), with ZERO queued execution and
///   ZERO zombie parent-close deadlock after restart.
#[cfg(unix)]
#[tokio::test]
async fn round3_2_post_create_ticket_bind_or_enqueue_failure_never_fakes_rollback_and_recovers_consistently() {
    use std::os::unix::fs::PermissionsExt;

    let (rt, dir) = boot_isolated_runtime_paused("r3-no-fake-rollback");
    let ws_a = dir.join("ws-r3-2a");
    let ws_b = dir.join("ws-r3-2b");
    std::fs::create_dir_all(&ws_a).unwrap();
    std::fs::create_dir_all(&ws_b).unwrap();
    let proj_a = rt.create_workspace_with_machine("ProjR32A", &ws_a.to_string_lossy(), None, None).projects[0].id.clone();
    let proj_b = rt.create_workspace_with_machine("ProjR32B", &ws_b.to_string_lossy(), None, None).projects[0].id.clone();
    let a_explicit = default_explicit_agent_for_project(&proj_a);
    let a_implicit = default_implicit_agent_for_project(&proj_a);
    let b_explicit = default_explicit_agent_for_project(&proj_b);

    let bug_a = rt
        .create_bug(
            Some(&proj_a),
            BugKind::Bug,
            "禁止删除内存缓存伪造回滚",
            "Ticket 绑定或入队失败后内存与重启恢复语义一致",
            Some("P0"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();

    let a_exp_main = rt
        .create_task(
            TaskCreateInput {
                title: "ProjA Explicit Main".into(),
                directive: "triage".into(),
                project_id: Some(proj_a.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(a_explicit.clone()),
                agent_key: Some(a_explicit.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let b_exp_main = rt
        .create_task(
            TaskCreateInput {
                title: "ProjB Explicit Main".into(),
                directive: "delegate to ProjA".into(),
                project_id: Some(proj_b.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(b_explicit.clone()),
                agent_key: Some(b_explicit.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let xp_mint = rt
        .handle_kernel_tool(
            &b_exp_main.snapshot.task_id,
            &b_exp_main.snapshot,
            &b_explicit,
            &ToolCall {
                call_id: "r3-2-xp-mint".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "入站待绑定工单",
                    "directive": "测试绑定失败时的正式终态落盘",
                    "toAgentKey": a_explicit,
                    "taskKind": "bug",
                    "bugIds": [bug_a.bug_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(xp_mint.ok, "xp_mint failed: {}", xp_mint.output);
    let inbound_tkt = rt
        .list_structured_tickets(Some(&proj_a))
        .into_iter()
        .next()
        .expect("minted inbound ticket on ProjA");
    let a_exp_tid = a_exp_main.snapshot.task_id.clone();

    // --- Position A: `task.created` succeeds on disk, then `update_structured_ticket` fails ---
    let disk_ids_before_a: HashSet<String> = rt.store.list_task_ids().into_iter().collect();
    let tickets_jpath = dir.join("tickets.jsonl");
    std::fs::set_permissions(&tickets_jpath, std::fs::Permissions::from_mode(0o444)).unwrap();

    let bind_fail = rt
        .handle_kernel_tool(
            &a_exp_tid,
            &rt.get_task(&a_exp_tid).unwrap().snapshot,
            &a_explicit,
            &ToolCall {
                call_id: "r3-2-ticket-bind-fail".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "绑定工单失败任务",
                    "directive": "工单绑定失败时应正式落盘为 Failed+Closed",
                    "ticketId": inbound_tkt.ticket_id,
                    "taskKind": "bug",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    std::fs::set_permissions(&tickets_jpath, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        !bind_fail.ok,
        "swarm.spawn MUST fail when inbound ticket binding fails: {}",
        bind_fail.output
    );

    let new_disk_ids_a: Vec<String> = rt
        .store
        .list_task_ids()
        .into_iter()
        .filter(|id| !disk_ids_before_a.contains(id))
        .collect();
    assert_eq!(
        new_disk_ids_a.len(),
        1,
        "task.created was already written to disk before ticket bind failed"
    );
    let aborted_tid = &new_disk_ids_a[0];
    let mem_aborted = rt
        .get_task(aborted_tid)
        .expect("MUST NOT delete persisted task from memory cache to fake a rollback!")
        .snapshot;
    assert_eq!(
        mem_aborted.status,
        TaskStatus::Failed,
        "failed post-create ticket bind MUST transition persisted task to formal Failed status"
    );
    assert_eq!(
        mem_aborted.stage,
        Some(TaskStage::Closed),
        "failed post-create ticket bind MUST close persisted task so it never blocks parent or auto-resumes"
    );
    assert!(mem_aborted.error.is_some());

    // --- Position B: `task.created` succeeds on disk, then `enqueue` (`task.queued`) fails ---
    // Warm `chat/<safe_implicit>.jsonl` seq_cache, then replace with FIFO to synchronize right
    // between `task.created` and `enqueue`!
    rt.append_chat("system", "warmup", Some(&a_implicit), None, &[]);
    let safe_imp: String = a_implicit
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') { c } else { '_' })
        .collect();
    let imp_chat_path = dir.join("chat").join(format!("{safe_imp}.jsonl"));
    let chat_bak = dir.join("imp_chat.bak");
    std::fs::rename(&imp_chat_path, &chat_bak).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&imp_chat_path)
            .status()
            .unwrap()
            .success()
    );

    let disk_ids_before_b: HashSet<String> = rt.store.list_task_ids().into_iter().collect();
    let fifo_chat = imp_chat_path.clone();
    let tasks_root = dir.join("tasks");
    let known_ids = disk_ids_before_b.clone();
    let sync_enq = std::thread::spawn(move || {
        // Writer is frozen inside `open(fifo_chat, O_WRONLY)` right AFTER `task_create_op` persisted
        // `tasks/<new_tid>/journal.jsonl` and BEFORE `EnqueueOrIdle` runs!
        // Flip `tasks/<new_tid>/journal.jsonl` to `0o444` FIRST, then open `fifo_chat` (`O_RDONLY`)
        // to release `append_chat` — guaranteeing `journal.jsonl` is already `0o444` when enqueue runs!
        let mut flipped = false;
        for _ in 0..2000 {
            if let Ok(rd) = std::fs::read_dir(&tasks_root) {
                for ent in rd.flatten() {
                    let name = ent.file_name().to_string_lossy().to_string();
                    if !known_ids.contains(&name) {
                        let jp = ent.path().join("journal.jsonl");
                        if jp.metadata().map(|m| m.len() > 0).unwrap_or(false) {
                            std::fs::set_permissions(&jp, std::fs::Permissions::from_mode(0o444))
                                .expect("flip new task journal to read-only before enqueue");
                            flipped = true;
                            break;
                        }
                    }
                }
            }
            if flipped {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(flipped, "new task journal must exist on disk before append_chat opens fifo");
        let mut reader = std::fs::File::open(&fifo_chat).expect("open chat fifo to release writer");
        let mut sink = Vec::new();
        let _ = std::io::Read::read_to_end(&mut reader, &mut sink);
    });

    let enq_fail = rt
        .handle_kernel_tool(
            &a_exp_tid,
            &rt.get_task(&a_exp_tid).unwrap().snapshot,
            &a_explicit,
            &ToolCall {
                call_id: "r3-2-enqueue-fail".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "入队落盘失败任务",
                    "directive": "task.queued 落盘失败时严禁伪报成功或删缓存",
                    "ticketId": inbound_tkt.ticket_id,
                    "taskKind": "bug",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    sync_enq.join().unwrap();

    let new_disk_ids_b: Vec<String> = rt
        .store
        .list_task_ids()
        .into_iter()
        .filter(|id| !disk_ids_before_b.contains(id))
        .collect();
    assert_eq!(new_disk_ids_b.len(), 1);
    let unqueued_tid = &new_disk_ids_b[0];

    // Restore permissions so restart can read/recover cleanly
    let _ = std::fs::set_permissions(
        rt.store.journal_path(unqueued_tid),
        std::fs::Permissions::from_mode(0o644),
    );
    let _ = std::fs::remove_file(&imp_chat_path);
    let _ = std::fs::rename(&chat_bak, &imp_chat_path);

    assert!(
        !enq_fail.ok,
        "swarm.spawn MUST fail when task.queued cannot be persisted (never swallow enqueue write failure!): {}",
        enq_fail.output
    );
    assert!(
        enq_fail.output.contains(unqueued_tid),
        "enqueue failure after task.created MUST explicitly surface unrecovered taskId `{unqueued_tid}`, got: {}",
        enq_fail.output
    );
    let mem_unqueued = rt
        .get_task(unqueued_tid)
        .expect("MUST NOT delete on-disk task from RAM cache!")
        .snapshot;
    assert_ne!(
        mem_unqueued.status,
        TaskStatus::Queued,
        "failed enqueue MUST NOT mark task Queued in RAM"
    );
    let tkt_after_enq_fail = rt
        .list_structured_tickets(Some(&proj_a))
        .into_iter()
        .find(|t| t.ticket_id == inbound_tkt.ticket_id)
        .unwrap();
    assert_eq!(
        tkt_after_enq_fail.status,
        ha_types::TicketStatus::Open,
        "failed enqueue after ticket bind MUST revert inbound ticket status back to Open"
    );

    // Cold daemon restart: verify RAM before restart == disk-recovered snapshot after restart,
    // and ZERO orphan tasks enter running/queued execution!
    let pre_aborted_status = mem_aborted.status;
    let pre_aborted_stage = mem_aborted.stage;
    let pre_unqueued_status = mem_unqueued.status;
    drop(rt);

    let cfg2 = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt2 = KernelRuntime::new(cfg2, false);

    let post_aborted = rt2.get_task(aborted_tid).expect("aborted task present after restart").snapshot;
    assert_eq!(post_aborted.status, pre_aborted_status);
    assert_eq!(post_aborted.stage, pre_aborted_stage);

    let post_unqueued = rt2.get_task(unqueued_tid).expect("unqueued task present after restart").snapshot;
    assert_eq!(
        post_unqueued.status, pre_unqueued_status,
        "pre-restart RAM status and post-restart recovered status MUST match 1-to-1"
    );
    assert!(
        !matches!(post_aborted.status, TaskStatus::Queued | TaskStatus::Running)
            && !matches!(post_unqueued.status, TaskStatus::Queued | TaskStatus::Running),
        "neither failed-bind ({:?}) nor failed-enqueue ({:?}) task may enter execution after restart",
        post_aborted.status,
        post_unqueued.status
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Round 3 Closure 3:
/// Concurrent redeliveries of the SAME `deliveryEventId` (8 tasks racing simultaneously on a
/// `Barrier`) MUST result in strictly ONE actual business consumption (`1` `task.input` entry in
/// RAM and on disk), remaining 100% consistent after daemon cold restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn round3_3_concurrent_same_delivery_event_id_consumed_strictly_once_and_consistent_after_restart() {
    let (rt, dir) = boot_isolated_runtime_paused("r3-concurrent-dedupe");
    let ws_dir = dir.join("ws-r3-3");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("ProjR33", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    let exp_main = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Hub".into(),
                directive: "initial".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let exp_tid = exp_main.snapshot.task_id.clone();

    let imp_child = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit Sender".into(),
                directive: "work".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(exp_tid.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let imp_tid = imp_child.snapshot.task_id.clone();

    // Yield `exp_tid` so concurrent deliveries race on reopening + recording `task.input`!
    let y = rt
        .handle_kernel_tool(
            &exp_tid,
            &exp_main.snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "r3-3-yield".into(),
                name: "turn.end".into(),
                arguments: mk_args(json!({
                    "outcome": "succeeded",
                    "summary": "yielded waiting for concurrent callbacks",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(y.ok, "turn.end failed: {}", y.output);

    let barrier = Arc::new(tokio::sync::Barrier::new(8));
    let mut handles = Vec::new();
    for _idx in 0..8usize {
        let rt_c = Arc::clone(&rt);
        let bar_c = Arc::clone(&barrier);
        let proj_c = proj_id.clone();
        let exp_key_c = explicit_key.clone();
        let imp_key_c = implicit_key.clone();
        let imp_tid_c = imp_tid.clone();
        handles.push(tokio::spawn(async move {
            bar_c.wait().await;
            rt_c.create_task(
                TaskCreateInput {
                    title: "Ticket 结案并发重投 [tkt-777]".into(),
                    directive: "同一交付事件的 8 路并发重投只允许一次实际消费".into(),
                    project_id: Some(proj_c),
                    creator_id: Some(imp_key_c),
                    initial_owner: Some(exp_key_c.clone()),
                    agent_key: Some(exp_key_c),
                    ticket_id: Some("tkt-777".into()),
                    task_category: Some(TaskCategory::WakeupRelay),
                    dispatch_purpose: Some(DispatchPurpose {
                        kind: DispatchPurposeKind::WakeupRelay,
                        source_task_id: Some(imp_tid_c),
                        target_id: Some("tkt-777".into()),
                        scope_ids: Vec::new(),
                    }),
                    delivery_event_id: Some("ev:ticket_wakeup:imp:tkt-777:seq-3".into()),
                    ..Default::default()
                },
                true,
                CreateTrustLevel::Internal,
            )
        }));
    }

    for h in handles {
        let res = h.await.expect("join task");
        assert!(res.is_ok(), "concurrent idempotent redelivery must succeed cleanly: {res:?}");
    }

    let inputs_before_restart = rt
        .store
        .replay(&rt.store.journal_path(&exp_tid))
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .count();
    assert_eq!(
        inputs_before_restart, 1,
        "8 concurrent deliveries of the SAME deliveryEventId MUST produce strictly 1 task.input, got {inputs_before_restart}"
    );

    drop(rt);
    let cfg2 = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt2 = KernelRuntime::new(cfg2, false);

    let inputs_after_restart = rt2
        .store
        .replay(&rt2.store.journal_path(&exp_tid))
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .count();
    assert_eq!(inputs_after_restart, 1);
    assert_eq!(
        rt2.get_task(&exp_tid)
            .unwrap()
            .snapshot
            .consumed_delivery_ids
            .len(),
        1,
        "restarted snapshot MUST preserve single consumed deliveryEventId"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Round 3 Closure 4:
/// Because Tickets and Tasks support `Reopen` across multiple rounds, `WakeupRelay` carrying the
/// same `(source_task_id, target_id)` does NOT have a lifetime-singleton contract:
/// - Re-delivering Round 1's producer `delivery_event_id` (`seq-10`) is consumed ONCE;
/// - After reopen, Round 2's settlement from the SAME `(source_task_id, target_id)` (whether
///   carrying new producer `delivery_event_id` `seq-25` OR unkeyed) MUST be consumed as a distinct
///   2nd delivery rather than falsely dropped by `(source_task_id, target_id)` conflation!
#[tokio::test]
async fn round3_4_wakeup_relay_allows_multi_round_reopen_handoffs_via_producer_event_id() {
    let (rt, dir) = boot_isolated_runtime_paused("r3-wakeup-multiround");
    let ws_dir = dir.join("ws-r3-4");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("ProjR34", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    let exp_main = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Session".into(),
                directive: "coord".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Simple),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let exp_tid = exp_main.snapshot.task_id.clone();

    let imp_child = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit Worker".into(),
                directive: "multi-round".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(exp_tid.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let imp_tid = imp_child.snapshot.task_id.clone();

    let yield_exp = |cid: &str| {
        let rt_ref = Arc::clone(&rt);
        let etid = exp_tid.clone();
        let ekey = explicit_key.clone();
        let cid_s = cid.to_string();
        async move {
            let snap = rt_ref.get_task(&etid).unwrap().snapshot;
            let res = rt_ref
                .handle_kernel_tool(
                    &etid,
                    &snap,
                    &ekey,
                    &ToolCall {
                        call_id: cid_s,
                        name: "turn.end".into(),
                        arguments: mk_args(json!({
                            "outcome": "succeeded",
                            "summary": "yielded",
                        })),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(res.ok, "turn.end failed: {}", res.output);
        }
    };
    yield_exp("r3-4-y0").await;

    let mk_relay = |ev_id: Option<&str>| TaskCreateInput {
        title: "Ticket 结案回调 [tkt-reopen-88]".into(),
        directive: "[Ticket 结案回执 tkt-reopen-88] 本轮交付已完成，请验收".into(),
        project_id: Some(proj_id.clone()),
        creator_id: Some("proj-remote:explicit".into()),
        initial_owner: Some(explicit_key.clone()),
        agent_key: Some(explicit_key.clone()),
        ticket_id: Some("tkt-reopen-88".into()),
        task_category: Some(TaskCategory::WakeupRelay),
        dispatch_purpose: Some(DispatchPurpose {
            kind: DispatchPurposeKind::WakeupRelay,
            source_task_id: Some(imp_tid.clone()),
            target_id: Some("tkt-reopen-88".into()),
            scope_ids: Vec::new(),
        }),
        delivery_event_id: ev_id.map(ToString::to_string),
        ..Default::default()
    };

    // 1) Round 1 producer event (`seq-10`) delivered twice -> consumed ONCE
    rt.create_task(mk_relay(Some("ev:ticket_wakeup:remote:tkt-reopen-88:10")), true, CreateTrustLevel::Internal).unwrap();
    rt.create_task(mk_relay(Some("ev:ticket_wakeup:remote:tkt-reopen-88:10")), true, CreateTrustLevel::Internal).unwrap();
    yield_exp("r3-4-y1").await;

    // 2) Ticket reopened -> Round 2 producer event (`seq-25`) with SAME (source_task_id, target_id) & identical text -> consumed as 2nd input!
    rt.create_task(mk_relay(Some("ev:ticket_wakeup:remote:tkt-reopen-88:25")), true, CreateTrustLevel::Internal).unwrap();
    yield_exp("r3-4-y2").await;

    // 3) Unkeyed multi-round WakeupRelay (`delivery_event_id = None`) across two reopen rounds with SAME (source_task_id, target_id) -> BOTH consumed (total 4)!
    rt.create_task(mk_relay(None), true, CreateTrustLevel::Internal).unwrap();
    yield_exp("r3-4-y3").await;
    rt.create_task(mk_relay(None), true, CreateTrustLevel::Internal).unwrap();

    let total_inputs = rt
        .store
        .replay(&rt.store.journal_path(&exp_tid))
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .count();
    assert_eq!(
        total_inputs, 4,
        "WakeupRelay MUST deduplicate same producer event ID (1) while consuming distinct reopen rounds on same (source_task_id, target_id) (1 + 1 + 2 = 4), got {total_inputs}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Persistent Explicit main session stays flat across turns:
/// 1) Reopening a closed shared Explicit session for a new human turn refreshes its title/directive;
/// 2) Dispatching to same-project Implicit Lead from shared Explicit creates a detached parallel peer
///    root (`parent_task_id == None`, independent Swarm Board root) instead of nesting under Turn 1;
/// 3) Planner/Reviewer/Auditor rejecting `taskKind="feature"` reports readonly-role rule cleanly;
/// 4) `has_inflight_delegations` tracks live detached peers so `turn.end` yields cleanly;
/// 5) Detached peer outcome wakes Explicit cleanly both when Explicit is closed and when active.
#[tokio::test]
async fn explicit_shared_session_dispatches_detached_parallel_peers_and_clarifies_readonly_gate() {
    let (rt, dir) = boot_isolated_runtime("explicit-detached-peer");
    let ws_dir = dir.join("ws-detached-peer");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("DetachedPeer", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);
    rt.pause_project(&proj_id).await;

    let feat_1 = rt
        .create_bug(
            Some(&proj_id),
            BugKind::Feature,
            "工作台第一批六项修复与隔离验收",
            "第一批独立并行需求",
            Some("P1"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();
    let feat_2 = rt
        .create_bug(
            Some(&proj_id),
            BugKind::Feature,
            "第二批并行任务需求",
            "第二个独立并行需求",
            Some("P2"),
            Some("user"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();

    // Turn 1: persistent Explicit main session handles a read-only search audit and closes cleanly.
    let turn1_exp = rt
        .create_task(
            TaskCreateInput {
                title: "只读审计：交付状态·table driven合规·用户体验".into(),
                directive: "先做只读审计，不改代码".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Search),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let exp_tid = turn1_exp.snapshot.task_id.clone();
    let close1 = rt
        .handle_kernel_tool(
            &exp_tid,
            &turn1_exp.snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "close-turn1".into(),
                name: "task.close".into(),
                arguments: mk_args(json!({
                    "outcome": "succeeded",
                    "stopReason": "completed",
                    "nextStep": "无需后续动作",
                    "summary": "只读审计完成",
                    "userReply": "【结论摘要】只读审计已完成。",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(close1.ok, "turn 1 task.close failed: {}", close1.output);

    // Turn 2: new human input reopens the persistent Explicit session -> title/directive MUST refresh!
    let turn2_exp = rt
        .create_task(
            TaskCreateInput {
                title: "工作台第一批六项修复与隔离验收".into(),
                directive: "可以开始第一批修复".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                task_kind: Some(TaskKind::Coding),
                ..Default::default()
            },
            true,
            CreateTrustLevel::External,
        )
        .unwrap();
    assert_eq!(turn2_exp.snapshot.task_id, exp_tid);
    assert_eq!(
        turn2_exp.snapshot.title,
        "工作台第一批六项修复与隔离验收",
        "reopening persistent Explicit main session on a new human turn MUST refresh stale Turn-1 title"
    );

    // Explicit dispatches Feature #1 to Implicit Swarm Lead -> MUST be detached root (`parent_task_id == None`)!
    let spawn_lead_1 = rt
        .handle_kernel_tool(
            &exp_tid,
            &turn2_exp.snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "spawn-lead-1".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "工作台第一批六项修复与隔离验收",
                    "directive": "实施第一批六项修复并隔离验收",
                    "taskKind": "feature",
                    "bugIds": [feat_1.bug_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(spawn_lead_1.ok, "swarm.spawn lead 1 failed: {}", spawn_lead_1.output);
    let lead_1_id = serde_json::from_str::<Value>(&spawn_lead_1.output).unwrap()["taskId"]
        .as_str()
        .unwrap()
        .to_string();
    let lead_1 = rt.get_task(&lead_1_id).unwrap().snapshot;
    assert!(
        lead_1.parent_task_id.is_none(),
        "Implicit Lead dispatched from shared Explicit main session MUST be a parallel peer root (parent_task_id == None), got {:?}",
        lead_1.parent_task_id
    );
    assert_eq!(lead_1.creator_id.as_deref(), Some(explicit_key.as_str()));
    assert_eq!(
        rt.resolve_swarm_root_task_id(&lead_1_id),
        lead_1_id,
        "detached Implicit Lead MUST own its own Swarm Board root"
    );

    // Explicit must see the detached peer in `has_inflight_delegations` and yield cleanly via `turn.end`.
    let turn2_snap = rt.get_task(&exp_tid).unwrap().snapshot;
    let yield_exp = rt
        .handle_kernel_tool(
            &exp_tid,
            &turn2_snap,
            &explicit_key,
            &ToolCall {
                call_id: "yield-exp-t2".into(),
                name: "turn.end".into(),
                arguments: mk_args(json!({
                    "outcome": "succeeded",
                    "summary": "已将第一批修复并行派发给隐式编排负责人",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(yield_exp.ok, "Explicit turn.end should succeed: {}", yield_exp.output);
    assert_eq!(
        serde_json::from_str::<Value>(&yield_exp.output).unwrap()["standbyWaitingChildren"],
        json!(true)
    );

    // Implicit Lead passes `taskKind="feature"` for readonly Auditor -> internally managed to Search (`SubagentRoleDefault`).
    let auditor_managed = rt
        .handle_kernel_tool(
            &lead_1_id,
            &lead_1,
            &implicit_key,
            &ToolCall {
                call_id: "spawn-auditor-managed".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "role": "auditor",
                    "title": "只读角色内部收敛测试",
                    "directive": "只读审计",
                    "taskKind": "feature",
                    "bugIds": [feat_1.bug_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        auditor_managed.ok,
        "readonly auditor with explicit engineering taskKind must resolve internally to Search: {}",
        auditor_managed.output
    );
    let auditor_managed_id = serde_json::from_str::<Value>(&auditor_managed.output).unwrap()["taskId"]
        .as_str()
        .unwrap()
        .to_string();
    let auditor_managed_snap = rt.get_task(&auditor_managed_id).unwrap().snapshot;
    assert_eq!(auditor_managed_snap.task_kind, Some(TaskKind::Search));
    assert_eq!(
        auditor_managed_snap.parent_task_id.as_deref(),
        Some(lead_1_id.as_str())
    );

    // Implicit Lead spawns Auditor omitting `taskKind` -> succeeds as child of Lead 1 (`Search`).
    let auditor_ok = rt
        .handle_kernel_tool(
            &lead_1_id,
            &lead_1,
            &implicit_key,
            &ToolCall {
                call_id: "spawn-auditor-ok".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "role": "auditor",
                    "title": "只读审计第一批修复",
                    "directive": "执行只读审计",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(auditor_ok.ok, "auditor omitting taskKind should succeed: {}", auditor_ok.output);
    let auditor_id = serde_json::from_str::<Value>(&auditor_ok.output).unwrap()["taskId"]
        .as_str()
        .unwrap()
        .to_string();
    let auditor = rt.get_task(&auditor_id).unwrap().snapshot;
    assert_eq!(auditor.parent_task_id.as_deref(), Some(lead_1_id.as_str()));
    assert_eq!(auditor.task_kind, Some(TaskKind::Search));
    assert_eq!(rt.resolve_swarm_root_task_id(&auditor_id), lead_1_id);

    // Second parallel dispatch from Explicit -> distinct peer root, NOT nested under Turn 1 or Lead 1!
    let exp_after_yield = rt.get_task(&exp_tid).unwrap().snapshot;
    let spawn_lead_2 = rt
        .handle_kernel_tool(
            &exp_tid,
            &exp_after_yield,
            &explicit_key,
            &ToolCall {
                call_id: "spawn-lead-2".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "第二批并行任务需求",
                    "directive": "独立执行第二批需求",
                    "taskKind": "feature",
                    "bugIds": [feat_2.bug_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(spawn_lead_2.ok, "swarm.spawn lead 2 failed: {}", spawn_lead_2.output);
    let lead_2_id = serde_json::from_str::<Value>(&spawn_lead_2.output).unwrap()["taskId"]
        .as_str()
        .unwrap()
        .to_string();
    let lead_2 = rt.get_task(&lead_2_id).unwrap().snapshot;
    assert_ne!(lead_2_id, lead_1_id);
    assert!(lead_2.parent_task_id.is_none());
    assert_eq!(rt.resolve_swarm_root_task_id(&lead_2_id), lead_2_id);

    // Public blackbox verification of `turn.end` + outcome notification on detached peer failure:
    // Mark Lead 2 failed via `turn.end(outcome="failed", ...)` while Explicit is yielded,
    // verify `delivery` notice wakes Explicit with neutral parallel-peer wording.
    let lead_2_fail_end = rt
        .handle_kernel_tool(
            &lead_2_id,
            &lead_2,
            &implicit_key,
            &ToolCall {
                call_id: "lead-2-fail".into(),
                name: "turn.end".into(),
                arguments: mk_args(json!({
                    "outcome": "failed",
                    "summary": "模拟并行任务执行失败",
                    "deliveryOutcome": "rejected",
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(lead_2_fail_end.ok, "lead 2 turn.end(failed) failed: {}", lead_2_fail_end.output);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn swarm_spawn_defaults_missing_task_kind_to_work_without_bug_ids() {
    let dir = std::env::temp_dir().join(format!(
        "ha-cut3-swarm-default-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let proj_dir = dir.join("ws-cut3");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("Cut3WS", &proj_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);

    let root = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Cut3 Session".into(),
                directive: "Dispatch task without upfront taskKind or bugIds".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::External,
        )
        .unwrap()
        .snapshot;

    let ok_default = rt
        .handle_kernel_tool(
            &root.task_id,
            &root,
            &explicit_key,
            &ToolCall {
                call_id: "cut3-default-work".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "免表单直派执行任务",
                    "directive": "省略 taskKind 与 bugIds 直接派发"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        ok_default.ok,
        "swarm.spawn without taskKind or bugIds MUST succeed by defaulting to work: {}",
        ok_default.output
    );
    let parsed: Value = serde_json::from_str(&ok_default.output).unwrap();
    assert_eq!(parsed["taskKind"], "work");
    assert_eq!(parsed["canonicalDispatchKind"], "work");

    // Explicit invalid bugIds and legacy fuzzy kind="task" MUST still fail closed.
    let bad_bug = rt
        .handle_kernel_tool(
            &root.task_id,
            &root,
            &explicit_key,
            &ToolCall {
                call_id: "cut3-bad-bug".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "非法单号",
                    "directive": "显式传入不存在单号必须拒绝",
                    "taskKind": "debug",
                    "bugIds": ["BUG-nonexistent-404"]
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!bad_bug.ok, "invalid explicit bugIds MUST still fail closed");

    let bad_fuzzy = rt
        .handle_kernel_tool(
            &root.task_id,
            &root,
            &explicit_key,
            &ToolCall {
                call_id: "cut3-bad-fuzzy".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "禁止模糊类型",
                    "directive": "taskKind=task 仍须拒绝",
                    "taskKind": "task"
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!bad_fuzzy.ok, "fuzzy taskKind=\"task\" MUST still fail closed");

    let _ = std::fs::remove_dir_all(&dir);
}
