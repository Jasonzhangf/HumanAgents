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

#[test]
fn board_direct_mention_wakes_regardless_of_kind_while_routine_without_direct_mention_stays_silent() {
    use ha_operators::project_center_op::{
        evaluate_swarm_board_wake, SwarmBoardWakeAction, SwarmBoardWakeFacts,
    };

    // Direct @mention wakes idle target or defers live-steer on active target regardless of kind.
    assert_eq!(
        evaluate_swarm_board_wake(SwarmBoardWakeFacts {
            is_interrupt_kind: false,
            is_self_author: false,
            is_closed: false,
            is_actively_running: false,
            is_explicitly_mentioned: true,
            is_broadcast_all: false,
            wake_on_any: false,
        })
        .expect("direct mention idle"),
        SwarmBoardWakeAction::DeliverMentionWake
    );
    assert_eq!(
        evaluate_swarm_board_wake(SwarmBoardWakeFacts {
            is_interrupt_kind: false,
            is_self_author: false,
            is_closed: false,
            is_actively_running: true,
            is_explicitly_mentioned: true,
            is_broadcast_all: false,
            wake_on_any: false,
        })
        .expect("direct mention running"),
        SwarmBoardWakeAction::DeferRequeueIfRunning
    );
    // Routine kind without direct mention stays silent even with @all or wake_on_any.
    assert_eq!(
        evaluate_swarm_board_wake(SwarmBoardWakeFacts {
            is_interrupt_kind: false,
            is_self_author: false,
            is_closed: false,
            is_actively_running: false,
            is_explicitly_mentioned: false,
            is_broadcast_all: true,
            wake_on_any: true,
        })
        .expect("routine broadcast"),
        SwarmBoardWakeAction::Ignore
    );

    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!("ha-board-mention-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("mkdir temp data root");
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).expect("mkdir ws");

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("board-mention", ws_dir.to_str().unwrap(), None, None);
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
                directive: "Lead".into(),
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
                directive: "A".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                parent_task_id: Some(lead.task_id.clone()),
                subagent_role: Some(SubagentRole::Worker),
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
                directive: "B".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                parent_task_id: Some(lead.task_id.clone()),
                subagent_role: Some(SubagentRole::Worker),
                workspace_cwd: Some(ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create worker_b")
        .snapshot;

    // 1. Silent progress broadcast with @all must NOT wake anyone.
    let silent = rt
        .post_swarm_board_message(
            &root.task_id,
            (Some(&worker_a.task_id), "Worker A", "worker"),
            ("progress", "@all 常规进度更新"),
            &[],
        )
        .expect("post silent progress");
    let silent_woken: Vec<String> = silent["wokenTaskIds"]
        .as_array()
        .expect("wokenTaskIds")
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    assert!(
        silent_woken.is_empty(),
        "routine progress @all must stay silent, got {silent_woken:?}"
    );

    // 2. Direct @mention inside kind=handoff / note MUST wake target & lead.
    let handoff = rt
        .post_swarm_board_message(
            &root.task_id,
            (Some(&worker_a.task_id), "Worker A", "worker"),
            ("handoff", &format!("@{} @leader 接口已落盘，可开始联调", worker_b.task_id)),
            &[],
        )
        .expect("post handoff mention");
    let handoff_woken: Vec<String> = handoff["wokenTaskIds"]
        .as_array()
        .expect("wokenTaskIds")
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    assert!(
        handoff_woken.contains(&worker_b.task_id) && handoff_woken.contains(&lead.task_id),
        "direct @mention in handoff must wake worker_b and lead, got {handoff_woken:?}"
    );
    assert!(!handoff_woken.contains(&worker_a.task_id));

    let _ = std::fs::remove_dir_all(&dir);
}
