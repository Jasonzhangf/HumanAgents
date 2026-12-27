//! Blackbox regression tests for:
//! - BUG-proj-787818a8-0175: AGENTS.md must load from project main repo, never from linked worktree
//! - BUG-proj-787818a8-0176: explicit cannot bypass implicit to directly steer implicit-owned Worker

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{ConsoleAgentRole, SubagentRole, ToolCall};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

fn temp_dir(label: &str) -> PathBuf {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!(
        "ha-agents-ssot-storm-{label}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn git_ok(cwd: &std::path::Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed in {}: {}",
        args,
        cwd.display(),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test]
async fn explicit_direct_steer_on_implicit_leaf_worker_rejected_end_to_end() {
    let dir = temp_dir("steer-boundary");
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "Proj").unwrap();
    let explicit_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);
    let implicit_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Implicit);

    let explicit_parent = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Lead".into(),
                directive: "Coordinate".into(),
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

    let implicit_parent = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit DAG".into(),
                directive: "Execute DAG".into(),
                project_id: Some(proj.id.clone()),
                parent_task_id: Some(explicit_parent.snapshot.task_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit Leaf Worker".into(),
                directive: "Do leaf work".into(),
                project_id: Some(proj.id.clone()),
                parent_task_id: Some(implicit_parent.snapshot.task_id.clone()),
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
    let wid = worker.snapshot.task_id.clone();
    let inputs_before = rt
        .store
        .replay(&rt.store.journal_path(&wid))
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .count();

    let call = ToolCall {
        call_id: "ss-1".into(),
        name: "swarm.send".into(),
        arguments: BTreeMap::from([
            ("taskId".into(), json!(wid)),
            ("message".into(), json!("override leaf directly")),
            ("deliveryMode".into(), json!("steer")),
        ]),
    };

    let res = rt
        .handle_kernel_tool(
            &explicit_parent.snapshot.task_id,
            &explicit_parent.snapshot,
            &explicit_key,
            &call,
            &[],
        )
        .await
        .unwrap();
    assert!(
        !res.ok,
        "explicit direct steer onto implicit-owned leaf worker must be rejected: {}",
        res.output
    );

    let inputs_after = rt
        .store
        .replay(&rt.store.journal_path(&wid))
        .into_iter()
        .filter(|e| e.kind == "task.input")
        .count();
    assert_eq!(
        inputs_after, inputs_before,
        "rejected cross-level steer must write zero task.input events"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn worktree_task_prefers_worktree_agents_md_and_skills_over_registered_root() {
    let root = temp_dir("agents-ssot");
    let data_root = root.join("data");
    let main_repo = root.join("main-repo");
    let wt_dir = root.join("linked-wt");
    std::fs::create_dir_all(&data_root).unwrap();
    std::fs::create_dir_all(&main_repo).unwrap();

    git_ok(&main_repo, &["init", "-b", "main"]);
    git_ok(&main_repo, &["config", "user.email", "test@example.com"]);
    git_ok(&main_repo, &["config", "user.name", "Test User"]);
    std::fs::write(
        main_repo.join("AGENTS.md"),
        "# Main Repo Rules\nSTALE_WT_RULE_OLD\n",
    )
    .unwrap();
    git_ok(&main_repo, &["add", "AGENTS.md"]);
    git_ok(&main_repo, &["commit", "-m", "initial stale rule"]);
    git_ok(
        &main_repo,
        &["worktree", "add", "-b", "wt-branch", wt_dir.to_str().unwrap()],
    );
    // Update main repo AGENTS.md after worktree branched off.
    std::fs::write(
        main_repo.join("AGENTS.md"),
        "# Main Repo Rules\nMAIN_SSOT_RULE_20261225\n",
    )
    .unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(data_root),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("RepoWS", main_repo.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "RepoProj").unwrap();
    let explicit_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);

    let wt_task = rt
        .create_task(
            TaskCreateInput {
                title: "WT Task".into(),
                directive: "Work in linked worktree".into(),
                project_id: Some(proj.id.clone()),
                workspace_cwd: Some(wt_dir.to_string_lossy().into_owned()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let proj_debug = rt.debug_context_projection(&explicit_key, Some(&wt_task));
    assert!(
        proj_debug.system_prompt.contains("STALE_WT_RULE_OLD"),
        "expected task worktree AGENTS.md rule in system_prompt, got:\n{}",
        proj_debug.system_prompt
    );
    assert!(
        !proj_debug.system_prompt.contains("MAIN_SSOT_RULE_20261225"),
        "registered main root AGENTS.md must not override the task worktree copy:\n{}",
        proj_debug.system_prompt
    );

    drop(std::fs::remove_dir_all(&root));
}
