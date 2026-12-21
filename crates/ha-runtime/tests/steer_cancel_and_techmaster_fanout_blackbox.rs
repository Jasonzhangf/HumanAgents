//! Blackbox repro & verification for:
//! - TechMaster tool mask & sharded concurrent worker fan-out via runtime `swarm.spawn`
//! - Non-recursive leaf `SubagentRole::TechMaster`
//! (BUG-proj-787818a8-0155).

use ha_config::{resolve_kernel_config, ConfigOverrides, MODEL_TOOLS_TECH_MASTER, TOOLS_SUB_TECH_MASTER, TOOLS_TECH_MASTER};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{agent_key_for_project, ConsoleAgentRole, SubagentRole, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

fn make_temp_root(label: &str) -> PathBuf {
    let dir = PathBuf::from(format!(
        "/Volumes/extension/tmp/humanagent/steer-tm-{label}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create isolated extension tmp root");
    dir
}

fn boot_runtime(dir: &PathBuf) -> Arc<KernelRuntime> {
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    KernelRuntime::new(cfg, true)
}

fn cleanup_dir(dir: &PathBuf) {
    if dir.exists() {
        std::fs::remove_dir_all(dir).expect("cleanup isolated data_root");
    }
}

fn args(val: Value) -> BTreeMap<String, Value> {
    val.as_object()
        .expect("object args")
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

#[test]
fn tech_master_exposes_swarm_spawn_while_leaf_sub_tech_master_does_not() {
    assert!(
        TOOLS_TECH_MASTER.contains(&"swarm.spawn"),
        "TOOLS_TECH_MASTER must expose swarm.spawn for parallel worker fan-out"
    );
    assert!(
        MODEL_TOOLS_TECH_MASTER.contains(&"swarm.spawn"),
        "MODEL_TOOLS_TECH_MASTER must expose swarm.spawn hot in model tool list"
    );
    assert!(
        !TOOLS_SUB_TECH_MASTER.contains(&"swarm.spawn"),
        "leaf TOOLS_SUB_TECH_MASTER must NOT expose swarm.spawn (no recursion)"
    );
}

#[tokio::test]
async fn tech_master_direct_fans_out_sharded_concurrent_workers_under_its_own_session() {
    let dir = make_temp_root("fanout");
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let rt = boot_runtime(&dir);
    let ws = rt.create_workspace_with_machine(
        "TechMasterFanoutWS",
        &ws_dir.to_string_lossy(),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let tm_key = agent_key_for_project(&proj_id, ConsoleAgentRole::TechMaster);

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Crack target binary".into(),
                directive: "analyze target in parallel".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(tm_key.clone()),
                initial_owner: Some(tm_key.clone()),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let res = rt
        .handle_kernel_tool(
            &parent.task_id,
            &parent,
            &tm_key,
            &ToolCall {
                call_id: "c-tm-shards".into(),
                name: "swarm.spawn".into(),
                arguments: args(json!({
                    "role": "worker",
                    "title": "Parallel RE",
                    "shards": [
                        { "title": "Shard 1", "directive": "disassemble module A" },
                        { "title": "Shard 2", "directive": "disassemble module B" }
                    ]
                })),
            },
            &[],
        )
        .await
        .expect("swarm.spawn handled as kernel tool");

    assert!(
        res.ok,
        "TechMaster sharded swarm.spawn must succeed, got: {}",
        res.output
    );
    let all_tasks = rt.list_tasks(Some(&proj_id));
    let children: Vec<_> = all_tasks
        .into_iter()
        .filter(|t| t.snapshot.parent_task_id.as_deref() == Some(parent.task_id.as_str()))
        .collect();
    assert_eq!(
        children.len(),
        2,
        "expected 2 concurrent worker children under TechMaster parent, got {}",
        children.len()
    );
    for c in &children {
        assert_eq!(c.snapshot.agent_key.as_deref(), Some(tm_key.as_str()));
        assert_eq!(c.snapshot.subagent_role, Some(SubagentRole::Worker));
    }

    cleanup_dir(&dir);
}

#[tokio::test]
async fn snapshot_workspace_async_respects_abort_watch() {
    let dir = make_temp_root("snap-cancel");
    let ws = dir.join("ws");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::write(ws.join("src/main.rs"), "fn main() {}\n").unwrap();
    let (tx, mut rx) = tokio::sync::watch::channel(true);
    let err = ha_operators::tool_ops::shell_snapshot::snapshot_workspace_async(
        ws,
        ha_types::SandboxConfig::default(),
        Some(&mut rx),
    )
    .await
    .expect_err("aborted snapshot must fail fast");
    assert_eq!(err, ha_operators::tool_ops::shell_snapshot::SNAPSHOT_CANCELLED_ERR);
    drop(tx);
    cleanup_dir(&dir);
}
