//! Blackbox regression tests for `BUG-2026-1220-SWARM-ROLE-DEADLOCK-FIX`:
//! 1. Explicit calling `swarm.spawn` with `role="reviewer"` on the same project fails closed
//!    without silently downgrading to a duplicate Implicit Lead.
//! 2. Swarm Monitor (`check_and_unstick_swarm_board_deadlocks_with_threshold`) treats a
//!    `TaskStatus::Waiting` child Worker as live and only wakes the Waiting root Lead after
//!    the child transitions to a settled/terminal status (`ReadyForReview` / `Succeeded` / etc.).

use chrono::{Duration, Utc};
use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, SubagentRole,
    TaskStatus, ToolCall,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn mk_args(val: Value) -> BTreeMap<String, Value> {
    val.as_object()
        .cloned()
        .map(|m| m.into_iter().collect())
        .unwrap_or_default()
}

fn boot_isolated_runtime(tag: &str, auto_drain: bool) -> (Arc<KernelRuntime>, PathBuf) {
    let base = PathBuf::from("/Volumes/extension/tmp/humanagent");
    std::fs::create_dir_all(&base).expect("create extension temp root");
    let dir = base.join(format!(
        "ha-swarm-role-deadlock-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create isolated temp dir");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, auto_drain), dir)
}

fn rewrite_last_journal_ts(journal_path: &Path, new_ts: &str) {
    let content = std::fs::read_to_string(journal_path).expect("read journal");
    let mut lines: Vec<String> = content.lines().map(|l| l.to_string()).collect();
    let last = lines.pop().expect("journal must have at least one line");
    let mut obj: Value = serde_json::from_str(&last).expect("parse journal entry");
    obj["ts"] = json!(new_ts);
    lines.push(serde_json::to_string(&obj).expect("serialize journal entry"));
    let mut out = lines.join("\n");
    out.push('\n');
    std::fs::write(journal_path, out).expect("rewrite journal");
}

#[tokio::test]
async fn bug_2026_1220_explicit_spawn_reviewer_fails_closed_without_creating_duplicate_lead() {
    let (rt, dir) = boot_isolated_runtime("exp-reviewer", true);
    let ws_dir = dir.join("ws-exp-reviewer");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("ProjRev", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    let exp_main = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit 主会话".into(),
                directive: "派发独立审查".into(),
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

    let res = rt
        .handle_kernel_tool(
            &exp_main.snapshot.task_id,
            &exp_main.snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "bug-2026-1220-exp-reviewer".into(),
                name: "swarm.spawn".into(),
                arguments: mk_args(json!({
                    "title": "独立审查",
                    "directive": "你是独立只读 Reviewer",
                    "role": "reviewer",
                    "taskKind": "search",
                })),
            },
            &[],
        )
        .await
        .unwrap();

    assert!(
        !res.ok,
        "Explicit spawning role=reviewer on same project must fail closed, got ok: {}",
        res.output
    );
    assert!(
        res.output.contains("swarm.send"),
        "Error output must direct Explicit to use swarm.send on the original Lead: {}",
        res.output
    );

    let tasks = rt.list_tasks(Some(&proj_id));
    assert!(
        !tasks
            .iter()
            .any(|t| t.snapshot.agent_key.as_deref() == Some(implicit_key.as_str())),
        "No duplicate Implicit Lead task may be created when Explicit passes role=reviewer: {tasks:?}"
    );
    assert_eq!(tasks.len(), 1, "Only the original Explicit task should exist");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn bug_2026_1220_swarm_monitor_skips_lead_wake_while_worker_waiting_and_wakes_when_settled() {
    let (rt, dir) = boot_isolated_runtime("wait-worker", false);
    let ws_dir = dir.join("ws-wait-worker");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("ProjWait", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    let swarm_leader = rt
        .create_task(
            TaskCreateInput {
                title: "Swarm Lead".into(),
                directive: "Coordinate worker".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(default_explicit_agent_for_project(&proj_id)),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let leader_id = swarm_leader.snapshot.task_id.clone();

    let swarm_worker = rt
        .create_task(
            TaskCreateInput {
                title: "Swarm Worker".into(),
                directive: "Run long test command".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(leader_id.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let worker_id = swarm_worker.snapshot.task_id.clone();

    let leader_jpath = rt.store.journal_path(&leader_id);
    let worker_jpath = rt.store.journal_path(&worker_id);
    rt.store
        .append(
            &leader_jpath,
            "task.handoff",
            BTreeMap::from([
                ("toOwner".into(), json!(implicit_key)),
                ("stage".into(), json!("waiting_user")),
            ]),
        )
        .unwrap();
    rt.store
        .append(
            &worker_jpath,
            "task.handoff",
            BTreeMap::from([
                ("toOwner".into(), json!(implicit_key)),
                ("stage".into(), json!("waiting_user")),
            ]),
        )
        .unwrap();

    let old_ts = (Utc::now() - Duration::seconds(180)).to_rfc3339();
    rewrite_last_journal_ts(&leader_jpath, &old_ts);
    rewrite_last_journal_ts(&worker_jpath, &old_ts);
    drop(rt);

    let cfg2 = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt2 = KernelRuntime::new(cfg2, false);
    assert_eq!(
        rt2.get_task(&leader_id).unwrap().snapshot.status,
        TaskStatus::Waiting
    );
    assert_eq!(
        rt2.get_task(&worker_id).unwrap().snapshot.status,
        TaskStatus::Waiting
    );

    let woken_while_waiting = rt2.check_and_unstick_swarm_board_deadlocks_with_threshold(60);
    assert!(
        woken_while_waiting.is_empty(),
        "Swarm Monitor must NOT wake Waiting root Lead while child Worker is Waiting: {woken_while_waiting:?}"
    );
    assert_eq!(
        rt2.get_task(&leader_id).unwrap().snapshot.status,
        TaskStatus::Waiting
    );
    let leader_journal_before = rt2.store.replay(&rt2.store.journal_path(&leader_id));
    assert!(
        !leader_journal_before.iter().any(|e| {
            e.kind == "task.input"
                && e.data.get("source").and_then(|v| v.as_str()) == Some("framework_watchdog")
        }),
        "No [Swarm Monitor] wakeup may be appended while child Worker is Waiting"
    );

    // Transition child Worker to ReadyForReview (settled) and reload runtime.
    let worker_jpath2 = rt2.store.journal_path(&worker_id);
    rt2.store
        .append(
            &worker_jpath2,
            "task.handoff",
            BTreeMap::from([
                ("toOwner".into(), json!(implicit_key)),
                ("stage".into(), json!("ready_for_review")),
            ]),
        )
        .unwrap();
    drop(rt2);

    let cfg3 = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt3 = KernelRuntime::new(cfg3, false);
    assert_eq!(
        rt3.get_task(&worker_id).unwrap().snapshot.status,
        TaskStatus::ReadyForReview
    );
    let woken_after_settled = rt3.check_and_unstick_swarm_board_deadlocks_with_threshold(60);
    assert_eq!(
        woken_after_settled,
        vec![leader_id.clone()],
        "Swarm Monitor must wake Waiting root Lead once child Worker reaches ReadyForReview"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
