//! Behavioral parity tests for `rel-mini-0.1.11`:
//! - Child completion emits `task.handoff` and wakes `Waiting` parent via `task.steered` + `task.queued`
//! - `swarm.spawn` inherits parent `workspaceCwd` into `task.extra` and `task.created` journal
//! - `tool.call(pluginId="swarm")` returns explicit `INVALID_TOOL_ROUTE` hint

use mini_config::{TaskStage, TaskStatus};
use mini_skeleton::tools::{execute_tool_v2, ToolExecContext};
use mini_skeleton::{MiniRuntime, MiniRuntimeConfig, ProviderMode};
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::time::{sleep, Duration};

fn temp_root(tag: &str) -> PathBuf {
    let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
        "mini-0111-parity-{tag}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&dir).expect("mkdir temp root");
    dir
}

fn cfg_for(root: &PathBuf, enable_queue_pump: bool) -> MiniRuntimeConfig {
    MiniRuntimeConfig {
        data_root: root.clone(),
        ui_root: None,
        provider_mode: ProviderMode::FakeEcho,
        plugins_search_dir: None,
        auto_load_plugins: false,
        watch_declarative: false,
        enable_queue_pump,
    }
}

#[tokio::test]
async fn swarm_spawn_inherits_workspace_cwd_and_invalid_swarm_bridge_hints() {
    let root = temp_root("spawn-cwd");
    let rt = MiniRuntime::boot(cfg_for(&root, false)).await.expect("boot");
    let mut parent = rt
        .create_task("parent".into(), "coordinate".into(), Some("proj-a".into()), None)
        .expect("parent task");
    parent
        .extra
        .insert("workspaceCwd".into(), json!("/Volumes/extension/playground/demo-wt"));
    parent.status = TaskStatus::Waiting;
    parent.stage = TaskStage::WaitingUser;
    rt.store.save_task(&parent).expect("save parent");

    let ctx = ToolExecContext {
        task_id: parent.task_id.clone(),
        agent_key: "proj-a:explicit".into(),
        project_id: Some("proj-a".into()),
        workspace_root: PathBuf::from("/Volumes/extension/playground/demo-wt"),
        data_root: root.clone(),
        plugins: Arc::clone(&rt.plugins),
        exec_jobs: Arc::clone(&rt.exec_jobs),
        hooks: Arc::clone(&rt) as Arc<dyn mini_skeleton::tools::ToolRuntimeHooks>,
    };

    // 1. Spawn without explicit workspaceCwd -> inherits parent / ctx cwd.
    let spawn_res = execute_tool_v2(
        "swarm.spawn",
        &json!({ "title": "child", "directive": "do work" }),
        &ctx,
    )
    .await;
    assert!(spawn_res.ok, "spawn must succeed: {:?}", spawn_res.output);
    let child_id = spawn_res.output["task"]["taskId"]
        .as_str()
        .expect("child taskId")
        .to_string();
    assert_eq!(
        spawn_res.output["task"]["workspaceCwd"],
        "/Volumes/extension/playground/demo-wt"
    );
    let (child_entries, _, _) = rt
        .store
        .read_journal_tail(&child_id, 10, 32 * 1024)
        .expect("child journal");
    let created = child_entries
        .iter()
        .find(|e| e.kind == "task.created")
        .expect("task.created present");
    assert_eq!(
        created.data.get("workspaceCwd").and_then(|v| v.as_str()),
        Some("/Volumes/extension/playground/demo-wt")
    );

    // 2. tool.call(pluginId="swarm") returns INVALID_TOOL_ROUTE hint.
    let bridge_res = execute_tool_v2(
        "tool.call",
        &json!({ "pluginId": "swarm", "method": "send" }),
        &ctx,
    )
    .await;
    assert!(!bridge_res.ok);
    assert_eq!(bridge_res.output["error"], "INVALID_TOOL_ROUTE");

    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn child_completion_via_queue_pump_emits_handoff_and_wakes_parent() {
    let root = temp_root("child-handoff");
    let rt = MiniRuntime::boot(cfg_for(&root, true)).await.expect("boot");
    let mut parent = rt
        .create_task("parent".into(), "await child".into(), Some("proj-b".into()), None)
        .expect("parent task");
    parent.status = TaskStatus::Waiting;
    parent.stage = TaskStage::WaitingUser;
    rt.store.save_task(&parent).expect("save parent");

    let ctx = ToolExecContext {
        task_id: parent.task_id.clone(),
        agent_key: "proj-b:explicit".into(),
        project_id: Some("proj-b".into()),
        workspace_root: root.clone(),
        data_root: root.clone(),
        plugins: Arc::clone(&rt.plugins),
        exec_jobs: Arc::clone(&rt.exec_jobs),
        hooks: Arc::clone(&rt) as Arc<dyn mini_skeleton::tools::ToolRuntimeHooks>,
    };

    let spawn_res = execute_tool_v2(
        "swarm.spawn",
        &json!({ "title": "leaf-worker", "directive": "finish quickly" }),
        &ctx,
    )
    .await;
    assert!(spawn_res.ok, "spawn must succeed: {:?}", spawn_res.output);
    let child_id = spawn_res.output["task"]["taskId"]
        .as_str()
        .expect("child taskId")
        .to_string();

    let mut handed_off = false;
    for _ in 0..80 {
        let child_done = rt
            .store
            .snapshot()
            .tasks
            .get(&child_id)
            .is_some_and(|t| t.status == TaskStatus::Succeeded);
        if child_done {
            let (child_j, _, _) = rt
                .store
                .read_journal_tail(&child_id, 20, 64 * 1024)
                .expect("child journal");
            let (parent_j, _, _) = rt
                .store
                .read_journal_tail(&parent.task_id, 20, 64 * 1024)
                .expect("parent journal");
            let has_handoff = child_j.iter().any(|e| {
                e.kind == "task.handoff"
                    && e.data.get("toTaskId").and_then(|v| v.as_str()) == Some(parent.task_id.as_str())
            });
            let parent_steered = parent_j.iter().any(|e| {
                e.kind == "task.steered"
                    && e.data
                        .get("message")
                        .and_then(|v| v.as_str())
                        .is_some_and(|m| m.contains(&child_id))
            });
            let parent_queued = parent_j.iter().any(|e| e.kind == "task.queued");
            if has_handoff && parent_steered && parent_queued {
                handed_off = true;
                break;
            }
        }
        sleep(Duration::from_millis(100)).await;
    }
    assert!(handed_off, "child completion must emit task.handoff and wake Waiting parent");

    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}
