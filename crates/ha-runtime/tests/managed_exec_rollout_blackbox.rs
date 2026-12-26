//! Blackbox tests for role/timer permission closure via `handle_kernel_tool`.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{SubagentRole, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn make_rt(prefix: &str) -> (tempfile::TempDir, std::sync::Arc<KernelRuntime>, String) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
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
