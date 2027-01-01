//! Blackbox tests for role/timer permission closure via `handle_kernel_tool`.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{SubagentRole, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn make_rt(prefix: &str) -> (tempfile::TempDir, std::sync::Arc<KernelRuntime>, String) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        std::path::PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir()
    };
    let tmp = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(temp_root)
        .expect("create tempdir");
    let dir = tmp.path().to_path_buf();
    let ws_dir = dir.join("ws");
    std::fs::create_dir(&ws_dir).expect("create ws dir");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "Proj").unwrap();
    (tmp, rt, proj.id)
}

fn call_args(v: Value) -> BTreeMap<String, Value> {
    v.as_object()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect()
}

#[tokio::test]
async fn non_orchestrator_roles_can_manage_own_one_shot_timer_only() {
    let (_tmp, rt, proj_id) = make_rt("ha-timer-role-closure-");
    let explicit_key = format!("{proj_id}:explicit");
    let implicit_key = format!("{proj_id}:implicit");

    let explicit_task = rt
        .create_task(
            TaskCreateInput {
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                creator_id: Some("user:web".into()),
                title: "Explicit root".into(),
                directive: "root".into(),
                parent_task_id: None,
                subagent_role: None,
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create explicit task");
    let explicit_tid = explicit_task.snapshot.task_id;
    let explicit_snap = rt.store.rebuild_task_snapshot(&explicit_tid).unwrap();

    // Create a worker and a reviewer subagent under implicit.
    let worker_task = rt
        .create_task(
            TaskCreateInput {
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                creator_id: Some(explicit_key.clone()),
                title: "Worker slice".into(),
                directive: "work".into(),
                parent_task_id: Some(explicit_tid.clone()),
                subagent_role: Some(SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create worker task");
    let worker_tid = worker_task.snapshot.task_id;
    let worker_snap = rt.store.rebuild_task_snapshot(&worker_tid).unwrap();

    let reviewer_task = rt
        .create_task(
            TaskCreateInput {
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                creator_id: Some(explicit_key.clone()),
                title: "Reviewer slice".into(),
                directive: "review".into(),
                parent_task_id: Some(explicit_tid.clone()),
                subagent_role: Some(SubagentRole::Reviewer),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create reviewer task");
    let reviewer_tid = reviewer_task.snapshot.task_id;
    let reviewer_snap = rt.store.rebuild_task_snapshot(&reviewer_tid).unwrap();

    // Explicit retains recurring project timer capability.
    let exp_res = rt
        .handle_kernel_tool(
            &explicit_tid,
            &explicit_snap,
            &explicit_key,
            &ToolCall {
                call_id: "c-exp-rec".into(),
                name: "timer.schedule".into(),
                arguments: call_args(json!({
                    "action": "schedule",
                    "recurring": true,
                    "scheduleKind": "interval",
                    "intervalMinutes": 30,
                    "title": "Explicit recurring",
                    "reason": "test"
                })),
            },
            &[],
        )
        .await
        .expect("explicit timer handled");
    assert!(exp_res.ok, "explicit recurring must succeed: {}", exp_res.output);

    // Worker & Reviewer can schedule own-task one-shot timer.
    let mut worker_timer_id = String::new();
    for (label, tid, snap) in [
        ("worker", &worker_tid, &worker_snap),
        ("reviewer", &reviewer_tid, &reviewer_snap),
    ] {
        let ok_res = rt
            .handle_kernel_tool(
                tid,
                snap,
                &implicit_key,
                &ToolCall {
                    call_id: format!("c-{label}-once"),
                    name: "timer.schedule".into(),
                    arguments: call_args(json!({
                        "action": "schedule",
                        "scheduleKind": "once",
                        "delaySecs": 180,
                        "reason": format!("{label} wait")
                    })),
                },
                &[],
            )
            .await
            .expect("handled");
        assert!(ok_res.ok, "{label} one-shot must succeed: {}", ok_res.output);
        let parsed: Value = serde_json::from_str(&ok_res.output).unwrap();
        let timer_id = parsed["timerId"].as_str().unwrap().to_string();
        assert_eq!(parsed["taskId"].as_str(), Some(tid.as_str()));
        if label == "worker" {
            worker_timer_id = timer_id;
        }

        // Denied: recurring=true.
        let rec_denied = rt
            .handle_kernel_tool(
                tid,
                snap,
                &implicit_key,
                &ToolCall {
                    call_id: format!("c-{label}-rec"),
                    name: "timer.schedule".into(),
                    arguments: call_args(json!({
                        "action": "schedule",
                        "recurring": true,
                        "scheduleKind": "interval",
                        "intervalMinutes": 15,
                        "reason": "no"
                    })),
                },
                &[],
            )
            .await
            .expect("handled");
        assert!(!rec_denied.ok, "{label} recurring must be denied");

        // Denied: cross-task taskId.
        let cross_denied = rt
            .handle_kernel_tool(
                tid,
                snap,
                &implicit_key,
                &ToolCall {
                    call_id: format!("c-{label}-cross"),
                    name: "timer.schedule".into(),
                    arguments: call_args(json!({
                        "action": "schedule",
                        "scheduleKind": "once",
                        "delaySecs": 180,
                        "taskId": explicit_tid,
                        "reason": "no"
                    })),
                },
                &[],
            )
            .await
            .expect("handled");
        assert!(!cross_denied.ok, "{label} cross-task timer must be denied");
    }

    // Reviewer list only sees its own timer, not worker's.
    let rev_list = rt
        .handle_kernel_tool(
            &reviewer_tid,
            &reviewer_snap,
            &implicit_key,
            &ToolCall {
                call_id: "c-rev-list".into(),
                name: "timer.schedule".into(),
                arguments: call_args(json!({ "action": "list" })),
            },
            &[],
        )
        .await
        .expect("handled");
    assert!(rev_list.ok);
    assert!(!rev_list.output.contains(&worker_timer_id));

    // Reviewer denied cancelling worker's timer.
    let rev_cancel_other = rt
        .handle_kernel_tool(
            &reviewer_tid,
            &reviewer_snap,
            &implicit_key,
            &ToolCall {
                call_id: "c-rev-cancel-other".into(),
                name: "timer.schedule".into(),
                arguments: call_args(json!({
                    "action": "cancel",
                    "timerId": worker_timer_id
                })),
            },
            &[],
        )
        .await
        .expect("handled");
    assert!(!rev_cancel_other.ok, "reviewer must not cancel worker timer");

    // Worker can cancel its own timer.
    let wrk_cancel_own = rt
        .handle_kernel_tool(
            &worker_tid,
            &worker_snap,
            &implicit_key,
            &ToolCall {
                call_id: "c-wrk-cancel-own".into(),
                name: "timer.schedule".into(),
                arguments: call_args(json!({
                    "action": "cancel",
                    "timerId": worker_timer_id
                })),
            },
            &[],
        )
        .await
        .expect("handled");
    assert!(wrk_cancel_own.ok, "worker must cancel own timer: {}", wrk_cancel_own.output);
}

#[tokio::test]
async fn ask_agent_avoids_duplicate_inbox_when_explicit_waiting_and_wakes_parent_implicit() {
    let (_tmp, rt, proj_id) = make_rt("ha-ask-agent-dedup-");
    let explicit_key = format!("{proj_id}:explicit");
    let implicit_key = format!("{proj_id}:implicit");

    // 1. Explicit root task parked on human approval (ApprovalWait).
    let explicit_task = rt
        .create_task(
            TaskCreateInput {
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                creator_id: Some("user:web".into()),
                title: "Explicit main".into(),
                directive: "root".into(),
                parent_task_id: None,
                subagent_role: None,
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let explicit_tid = explicit_task.snapshot.task_id;
    let _parked = rt
        .escalate_task_blocked_with_options(
            &explicit_tid,
            ha_types::ApprovalKind::Feedback,
            "need human",
            &[],
            &explicit_key,
        )
        .expect("park explicit task on human approval");

    // 2. Live Implicit parent task + Worker child task under it.
    let implicit_task = rt
        .create_task(
            TaskCreateInput {
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                creator_id: Some(explicit_key.clone()),
                title: "Implicit orchestrator".into(),
                directive: "orchestrate".into(),
                parent_task_id: Some(explicit_tid.clone()),
                subagent_role: None,
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let implicit_tid = implicit_task.snapshot.task_id;

    let worker_task = rt
        .create_task(
            TaskCreateInput {
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                creator_id: Some(explicit_key.clone()),
                title: "Worker slice".into(),
                directive: "work".into(),
                parent_task_id: Some(implicit_tid.clone()),
                subagent_role: Some(SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let worker_tid = worker_task.snapshot.task_id;
    let worker_snap = rt.store.rebuild_task_snapshot(&worker_tid).unwrap();

    // 3. Worker calls ask.agent.
    let res = rt
        .handle_kernel_tool(
            &worker_tid,
            &worker_snap,
            &implicit_key,
            &ToolCall {
                call_id: "c-ask-1".into(),
                name: "ask.agent".into(),
                arguments: call_args(json!({
                    "question": "需要扩展 writeScope 到 ohos_native/**"
                })),
            },
            &[],
        )
        .await
        .expect("ask.agent handled");
    assert!(res.ok, "ask.agent failed: {}", res.output);

    // Explicit inbox must contain ONLY the Approval item, NOT a duplicate Task [派发结果回传] item.
    let inbox_items = rt.list_inbox_items(Some(&explicit_key), None, false);
    let for_worker: Vec<_> = inbox_items
        .iter()
        .filter(|i| i.ref_task_id.as_deref() == Some(worker_tid.as_str()) || i.title.contains("派发任务结果通知"))
        .collect();
    assert_eq!(
        for_worker.len(),
        1,
        "expected exactly 1 Approval inbox item (no duplicate Task item), got: {for_worker:?}"
    );
    assert_eq!(for_worker[0].category, ha_types::InboxCategory::Approval);

    // Live parent Implicit task journal must contain the direct [子任务请示] task.input wakeup.
    let parent_raw = std::fs::read_to_string(rt.store.journal_path(&implicit_tid)).unwrap_or_default();
    let saw_subagent_ask = parent_raw.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).any(|e| {
        e.get("kind").and_then(Value::as_str) == Some("task.input")
            && e.get("data")
                .and_then(|d| d.get("text").or_else(|| d.get("directive")))
                .and_then(Value::as_str)
                .is_some_and(|t| t.contains("[子任务请示]") && t.contains(&worker_tid))
    });
    assert!(
        saw_subagent_ask,
        "parent implicit task must receive direct [子任务请示] wakeup"
    );
}

#[tokio::test]
async fn swarm_spawn_wakes_parent_immediately_on_first_child_settlement_without_barrier() {
    let (_tmp, rt, proj_id) = make_rt("ha-wave-barrier-");
    let explicit_key = format!("{proj_id}:explicit");
    let implicit_key = format!("{proj_id}:implicit");

    let parent_task = rt
        .create_task(
            TaskCreateInput {
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                creator_id: Some(explicit_key.clone()),
                title: "Implicit wave parent".into(),
                directive: "orchestrate wave".into(),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create parent");
    let parent_tid = parent_task.snapshot.task_id.clone();

    // Put parent in Waiting (idle, not queued) state so we can observe wakeups.
    rt.store
        .append(
            &rt.store.journal_path(&parent_tid),
            "task.waiting",
            BTreeMap::new(),
        )
        .unwrap();
    let parent_snap = rt.store.rebuild_task_snapshot(&parent_tid).unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&parent_tid),
            "checkpoint",
            [
                ("checkpointId".into(), json!("ckpt-parent-wait")),
                ("outcome".into(), json!("succeeded")),
                ("summary".into(), json!("waiting on wave")),
                ("turnCount".into(), json!(1)),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();
    let parent_snap = rt
        .store
        .rebuild_task_snapshot(&parent_tid)
        .unwrap_or(parent_snap);

    let spawn_res = rt
        .handle_kernel_tool(
            &parent_tid,
            &parent_snap,
            &implicit_key,
            &ToolCall {
                call_id: "c-wave-spawn".into(),
                name: "swarm.spawn".into(),
                arguments: call_args(json!({
                    "title": "Wave 1",
                    "directive": "run shards",
                    "role": "worker",
                    "shards": [
                        { "title": "Shard A", "directive": "work A" },
                        { "title": "Shard B", "directive": "work B" }
                    ]
                })),
            },
            &[],
        )
        .await
        .expect("swarm.spawn handled");
    assert!(spawn_res.ok, "swarm.spawn failed: {}", spawn_res.output);
    let spawned: Value = serde_json::from_str(&spawn_res.output).unwrap();
    let s1 = spawned["tasks"][0]["taskId"].as_str().unwrap().to_string();
    let s2 = spawned["tasks"][1]["taskId"].as_str().unwrap().to_string();

    let s1_snap = rt.store.rebuild_task_snapshot(&s1).unwrap();
    let s2_snap = rt.store.rebuild_task_snapshot(&s2).unwrap();
    assert_eq!(s1_snap.parent_wake_policy, Some(ha_types::ManagedExecWakePolicy::All));
    assert_eq!(s2_snap.parent_wake_policy, Some(ha_types::ManagedExecWakePolicy::All));

    // Complete Shard A while Shard B is still live.
    rt.store
        .append(
            &rt.store.journal_path(&s1),
            "checkpoint",
            [
                ("checkpointId".into(), json!("ckpt-s1")),
                ("outcome".into(), json!("succeeded")),
                ("summary".into(), json!("Shard A done")),
                ("turnCount".into(), json!(1)),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&s1),
            "task.completed",
            [("summary".into(), json!("Shard A done"))]
                .into_iter()
                .collect(),
        )
        .unwrap();
    rt.finalize_turn(&s1, None);

    // Wave barrier was intentionally removed: parent wakes on the first child settlement.
    let parent_raw =
        std::fs::read_to_string(rt.store.journal_path(&parent_tid)).unwrap_or_default();
    assert!(
        parent_raw.contains("Shard A") || parent_raw.contains(&s1),
        "parent journal must record Shard A outcome"
    );
    let parent_after_s1 = rt.get_task(&parent_tid).unwrap();
    assert!(
        matches!(
            parent_after_s1.snapshot.status,
            ha_types::TaskStatus::Queued | ha_types::TaskStatus::Running
        ),
        "parent must wake immediately when Shard A settles (got {:?})",
        parent_after_s1.snapshot.status
    );

    // Failing Shard B must keep the parent live without introducing any wave barrier.
    rt.store
        .append(
            &rt.store.journal_path(&s2),
            "checkpoint",
            [
                ("checkpointId".into(), json!("ckpt-s2")),
                ("outcome".into(), json!("failed")),
                ("summary".into(), json!("Shard B failed")),
                ("turnCount".into(), json!(1)),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();
    rt.store
        .append(
            &rt.store.journal_path(&s2),
            "task.failed",
            [
                ("code".into(), json!("boom")),
                ("message".into(), json!("Shard B failed")),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();
    rt.finalize_turn(&s2, None);

    let parent_after_s2 = rt.get_task(&parent_tid).unwrap();
    assert!(
        matches!(
            parent_after_s2.snapshot.status,
            ha_types::TaskStatus::Queued | ha_types::TaskStatus::Running
        ),
        "parent must stay awake/queued after Shard B fails (got {:?})",
        parent_after_s2.snapshot.status
    );
}
