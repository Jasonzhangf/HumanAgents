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
//! - Sample 5 & Sample 7: Parallel `Worker`s isolate `writeScope` (overlapping scope defers until active holder hands back),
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
    default_explicit_agent_for_project, default_implicit_agent_for_project, BugKind, BugStatus,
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
    let ws = rt.create_workspace("ProjS03", &ws_dir.to_string_lossy());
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

    // 1) Explicit attempting to directly spawn a `worker` MUST be rejected fail-closed (Contract 2).
    let direct_worker = rt
        .handle_kernel_tool(
            &exp_main.snapshot.task_id,
            &exp_main.snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "s03-exp-direct-worker".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "显式越权直派 Worker",
                    "directive": "直接改代码",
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
        !direct_worker.ok,
        "Explicit must NOT directly spawn a Worker (Implicit is sole Swarm Leader), got: {}",
        direct_worker.output
    );
    assert_eq!(
        rt.list_tasks(Some(&proj_id)).len(),
        1,
        "rejected direct worker dispatch must leave zero created tasks"
    );

    // 2) Explicit hands off the engineering task to `<project>:implicit` with explicit `taskKind` + valid `bugIds`.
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
                    "directive": "定位并修复并发写域越界",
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
        "Explicit -> Implicit engineering handoff with valid Bug must succeed: {}",
        handoff.output
    );
    let handoff_val: Value = serde_json::from_str(&handoff.output).unwrap();
    let leader_tid = handoff_val["snapshot"]["taskId"]
        .as_str()
        .or_else(|| handoff_val["taskId"].as_str())
        .expect("leader taskId")
        .to_string();
    let leader_snap = rt.get_task(&leader_tid).unwrap().snapshot;
    assert_eq!(leader_snap.agent_key.as_deref(), Some(implicit_key.as_str()));
    assert_eq!(leader_snap.subagent_role, None, "Implicit leader has subagent_role == None");
    assert_eq!(leader_snap.task_kind, Some(TaskKind::Debug));

    // 3) Explicit attempting to spawn a SECOND parallel Implicit leader for the SAME active Bug MUST be rejected.
    let split_leader = rt
        .handle_kernel_tool(
            &exp_main.snapshot.task_id,
            &exp_main.snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "s03-exp-split-leader".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "重复拆派第二个 Leader",
                    "directive": "同一 Bug 并行第二个 Implicit",
                    "taskKind": "debug",
                    "bugIds": [bug.bug_id],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        !split_leader.ok,
        "Explicit must NOT split the same active engineering archive across two concurrent Implicit leaders: {}",
        split_leader.output
    );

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
    let ws_a = rt.create_workspace("ProjA", &ws_a_dir.to_string_lossy());
    let ws_b = rt.create_workspace("ProjB", &ws_b_dir.to_string_lossy());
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
    rt.update_bug(
        &closed_bug_a.bug_id,
        Some(BugStatus::Closed),
        Some("已验证关闭"),
        Some("fixed"),
        None,
        None,
        "user",
    )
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
    let open_bug_a = rt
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
        ("missing-kind", "swarm.spawn", json!({ "title": "缺类型", "directive": "无 taskKind" })),
        ("fuzzy-task-kind", "task.create", json!({ "title": "模糊 task", "directive": "模糊类型", "taskKind": "task" })),
        ("debug-no-bug", "swarm.spawn", json!({ "title": "无档案 debug", "directive": "缺 bugIds", "taskKind": "debug" })),
        ("dev-no-archive", "swarm.spawn", json!({ "title": "无档案 dev", "directive": "缺 bugIds", "taskKind": "dev" })),
        ("debug-with-feat", "swarm.spawn", json!({ "title": "错类档案", "directive": "debug 挂 FEAT", "taskKind": "debug", "bugIds": [feat_a.bug_id] })),
        ("feature-with-bug", "swarm.spawn", json!({ "title": "错类档案2", "directive": "feature 挂 BUG", "taskKind": "feature", "bugIds": [open_bug_a.bug_id] })),
        ("debug-closed-bug", "swarm.spawn", json!({ "title": "已关闭档案", "directive": "挂已关闭 BUG", "taskKind": "debug", "bugIds": [closed_bug_a.bug_id] })),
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
    let ws = rt.create_workspace("ProjZero", &ws_dir.to_string_lossy());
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

    // 2) Implicit spawns Planner, Worker, and Reviewer WITHOUT repeating bugIds or taskKind.
    for (call_id, role, scope) in [
        ("z-planner", "planner", json!([])),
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
        "Planner, Worker, and Reviewer subtasks MUST mint ZERO subtickets"
    );

    // 3) Once the parent Feature archive is closed, spawning a new engineering Worker under the
    //    same Implicit task MUST verify archive validity and fail closed!
    rt.update_bug(
        &feat.bug_id,
        Some(BugStatus::Closed),
        Some("提前关闭档案"),
        Some("closed"),
        None,
        None,
        "user",
    )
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
                    "directive": "应当因关联档案已关闭被拒",
                    "role": "worker",
                    "writeScope": ["src/other.rs"],
                })),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        !stale_worker.ok,
        "subtask inheritance must re-verify archive validity and reject when inherited archive is closed: {}",
        stale_worker.output
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Sample 5 & Sample 7: Parallel `Worker`s isolate `writeScope`; overlapping `writeScope` defers
/// while active Worker holds its slot, and Worker `turn.end` delivers results to parent and
/// releases execution resources so the deferred sibling becomes runnable.
#[tokio::test]
async fn sample_05_and_07_parallel_workers_isolate_write_scopes_and_handoff_releases_slot() {
    let (rt, dir) = boot_isolated_runtime("s05-07");
    let ws_dir = dir.join("ws-s05");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace("ProjS05", &ws_dir.to_string_lossy());
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);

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
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let imp_tid = imp_leader.snapshot.task_id.clone();

    let spawn_worker = |cid: &'static str, title: &'static str, scope: Vec<&'static str>| {
        let rt_ref = Arc::clone(&rt);
        let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;
        let imp_tid_c = imp_tid.clone();
        let imp_key_c = implicit_key.clone();
        let bug_id_c = bug.bug_id.clone();
        let cid_s = cid.to_string();
        let title_s = title.to_string();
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

    let w1 = spawn_worker("w1", "Worker ModA-1", vec!["crates/mod_a"]).await;
    let w2 = spawn_worker("w2", "Worker ModB", vec!["crates/mod_b"]).await;
    let w3_conflict = spawn_worker("w3", "Worker ModA-Sub", vec!["crates/mod_a/sub.rs"]).await;
    assert_eq!(
        rt.list_structured_tickets(Some(&proj_id)).len(),
        0,
        "parallel Workers under Implicit Swarm Leader MUST mint ZERO synthetic subtickets"
    );

    // Simulate `w1` currently active: `w2` (disjoint `crates/mod_b`) is ready concurrently,
    // while `w3_conflict` (`crates/mod_a/sub.rs` inside `crates/mod_a`) MUST be deferred!
    let mut task_map = std::collections::HashMap::new();
    for t in rt.list_tasks(Some(&proj_id)) {
        task_map.insert(t.snapshot.task_id.clone(), t.snapshot);
    }
    task_map.get_mut(&w1).unwrap().status = TaskStatus::Running;
    let active_set: HashSet<String> = [w1.clone()].into_iter().collect();
    let dag_while_w1_running = summarize_dag_state(&task_map, &active_set);
    assert!(
        dag_while_w1_running.ready_ids.contains(&w2),
        "disjoint writeScope Worker w2 must be runnable concurrently with w1"
    );
    assert!(
        dag_while_w1_running
            .write_conflict_deferred_ids
            .contains(&w3_conflict),
        "overlapping writeScope Worker w3 must be deferred while w1 is active"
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
    assert!(w1_after.active_lease.is_none(), "w1 active lease must be released");
    assert_eq!(
        w1_after.checkpoint.as_ref().map(|c| c.summary.as_str()),
        Some("已完成 crates/mod_a 无锁重构并通过单测")
    );

    // Parent reads Worker result via `swarm.read` and `w3_conflict` is now unblocked in DAG!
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

    task_map.insert(w1.clone(), w1_after);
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
    let ws = rt.create_workspace("ProjS06", &ws_dir.to_string_lossy());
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

    // 4) Valid sibling dependency (`child_2` dependsOn `child_1` under same parent `imp`) MUST still succeed!
    let c1 = rt
        .handle_kernel_tool(
            &imp.snapshot.task_id,
            &imp.snapshot,
            &implicit_key,
            &ToolCall {
                call_id: "s06-valid-c1".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "合法前置子任务 C1",
                    "directive": "第一步",
                    "role": "planner",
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
    assert!(c2.ok, "valid sibling DAG C2 -> C1 must succeed: {}", c2.output);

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
    let ws_b = rt.create_workspace("ProjB", &ws_b_dir.to_string_lossy());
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
    let yield_b = rt
        .handle_kernel_tool(
            &b_main_tid,
            &b_main.snapshot,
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
    assert_eq!(b_yielded.status, TaskStatus::Succeeded);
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

    let b_tasks = rt.list_tasks(Some(&proj_b));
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
        }),
        ..Default::default()
    };
    let r1 = rt
        .create_task(cb_input(), true, CreateTrustLevel::Internal)
        .unwrap();
    let r2 = rt
        .create_task(cb_input(), true, CreateTrustLevel::Internal)
        .unwrap();
    assert_eq!(r1.snapshot.task_id, ceo_main.snapshot.task_id);
    assert_eq!(r2.snapshot.task_id, ceo_main.snapshot.task_id);
    let ceo_inputs: Vec<_> = rt
        .read_task_journal_tail(&ceo_main.snapshot.task_id, 100)
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .collect();
    assert_eq!(
        ceo_inputs.len(),
        1,
        "duplicate collaboration return for the same correlated ticket/request must be consumed ONLY ONCE, got {} inputs",
        ceo_inputs.len()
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
    let ws = rt.create_workspace("ProjRead", &ws_dir.to_string_lossy());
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
    rt.close_task_by_actor(&target_cid, &explicit_key, Some("子任务验收完成"))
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
