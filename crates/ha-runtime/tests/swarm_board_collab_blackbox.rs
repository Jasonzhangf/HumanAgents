use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{agent_key_for_project, ConsoleAgentRole, SubagentRole};
use std::path::PathBuf;

#[test]
fn board_question_mentions_wake_both_sibling_worker_and_implicit_leader() {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!("ha-board-collab-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("mkdir temp data root");
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).expect("mkdir ws");

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("board-collab", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let implicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);

    let root = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Root".into(),
                directive: "Delegate".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create root")
        .snapshot;

    let lead = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit Lead".into(),
                directive: "Orchestrate DAG".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                parent_task_id: Some(root.task_id.clone()),
                workspace_cwd: Some(ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create lead")
        .snapshot;

    let worker_a = rt
        .create_task(
            TaskCreateInput {
                title: "Worker A".into(),
                directive: "Edit a.rs".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                parent_task_id: Some(lead.task_id.clone()),
                subagent_role: Some(SubagentRole::Worker),
                write_scope: vec!["src/a.rs".into()],
                workspace_cwd: Some(ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create worker_a")
        .snapshot;

    let worker_b = rt
        .create_task(
            TaskCreateInput {
                title: "Worker B".into(),
                directive: "Edit b.rs".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                parent_task_id: Some(lead.task_id.clone()),
                subagent_role: Some(SubagentRole::Worker),
                write_scope: vec!["src/b.rs".into()],
                workspace_cwd: Some(ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create worker_b")
        .snapshot;

    let msg = format!("@{} @leader 请先不要改 src/a.rs，接口签名我这边先落盘。", worker_b.task_id);
    let receipt = rt
        .post_swarm_board_message(
            &root.task_id,
            (Some(&worker_a.task_id), "Worker A", "worker"),
            ("question", &msg),
            &[],
        )
        .expect("post board message");

    let woken: Vec<String> = receipt["wokenTaskIds"]
        .as_array()
        .expect("wokenTaskIds array")
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    assert!(
        woken.contains(&worker_b.task_id),
        "sibling Worker B ({}) must be woken by @taskId, got woken={woken:?} root={} lead={} worker_a={} members={:?}",
        worker_b.task_id,
        root.task_id,
        lead.task_id,
        worker_a.task_id,
        rt.collect_swarm_member_tasks(&root.task_id)
            .iter()
            .map(|m| (m.task_id.clone(), m.parent_task_id.clone(), m.agent_key.clone(), m.subagent_role, m.status))
            .collect::<Vec<_>>()
    );
    assert!(
        woken.contains(&lead.task_id),
        "implicit Lead ({}) must be woken by @leader in 3-level tree, got woken={woken:?} root={} worker_a={} worker_b={} members={:?}",
        lead.task_id,
        root.task_id,
        worker_a.task_id,
        worker_b.task_id,
        rt.collect_swarm_member_tasks(&root.task_id)
            .iter()
            .map(|m| (m.task_id.clone(), m.parent_task_id.clone(), m.agent_key.clone(), m.subagent_role, m.status))
            .collect::<Vec<_>>()
    );
    assert!(
        !woken.contains(&worker_a.task_id),
        "author Worker A must not self-wake, got woken={woken:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
