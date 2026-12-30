use ha_operators::goal_patch_op::active_portfolio_goal_ids;
use ha_operators::task_ops::{task_create_op, TaskCreateInput};
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use std::path::PathBuf;
use std::sync::Arc;

fn temp_root(tag: &str) -> PathBuf {
    let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = base.join(format!(
        "ha-single-session-tags-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn runtime_for(dir: &PathBuf) -> Arc<KernelRuntime> {
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    KernelRuntime::new(cfg, false)
}

#[tokio::test]
async fn new_interactive_root_tasks_are_forced_to_main_and_get_session_unique_goal_tags() {
    let dir = temp_root("new");
    let rt = runtime_for(&dir);
    let ws = rt.create_workspace_with_machine("Alpha", dir.to_str().unwrap(), None, None);
    let pid = ws.projects[0].id.clone();
    let explicit = format!("{pid}:explicit");

    let t1 = rt
        .create_task(
            TaskCreateInput {
                title: "First task".into(),
                directive: "Do first".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit.clone()),
                agent_key: Some(explicit.clone()),
                // Stale legacy ticket session id must be normalized onto the unique main session.
                session_id: Some("tkt-legacy-sub".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create first interactive root task");
    assert_eq!(t1.snapshot.session_id.as_deref(), Some("main"));
    assert_eq!(
        active_portfolio_goal_ids(&t1.snapshot.goal_patches),
        vec!["goal:A".to_string()]
    );

    // A second user new root task must be allowed in parallel in the same unique session and
    // receive the next unique tag instead of reusing/overwriting the first task.
    let t2 = rt
        .create_task(
            TaskCreateInput {
                title: "Second task".into(),
                directive: "Do second".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit.clone()),
                agent_key: Some(explicit.clone()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create second parallel interactive root task");
    assert_ne!(t1.snapshot.task_id, t2.snapshot.task_id);
    assert_eq!(t2.snapshot.session_id.as_deref(), Some("main"));
    assert_eq!(
        active_portfolio_goal_ids(&t2.snapshot.goal_patches),
        vec!["goal:B".to_string()]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn boot_migrates_legacy_interactive_sub_session_task_to_main_and_backfills_tag() {
    let dir = temp_root("boot");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg.clone(), false);
    let ws = rt.create_workspace_with_machine("Alpha", dir.to_str().unwrap(), None, None);
    let pid = ws.projects[0].id.clone();
    let explicit = format!("{pid}:explicit");
    // Write a raw legacy task without runtime normalization or goal tag.
    let legacy = task_create_op(
        &rt.store,
        TaskCreateInput {
            title: "Legacy side task".into(),
            directive: "Old work".into(),
            project_id: Some(pid),
            creator_id: Some(explicit.clone()),
            initial_owner: Some(explicit.clone()),
            agent_key: Some(explicit.clone()),
            session_id: Some("tkt-ceo-legacy".into()),
            ..Default::default()
        },
    )
    .expect("seed legacy task journal");
    assert_eq!(
        active_portfolio_goal_ids(&legacy.goal_patches).len(),
        0,
        "seeded legacy task starts untagged"
    );
    let tid = legacy.task_id.clone();
    drop(rt);

    // Restart: boot migration must move the active root task to main and auto-tag it.
    let restarted = runtime_for(&dir);
    let migrated = restarted.get_task(&tid).expect("migrated task exists");
    assert_eq!(migrated.snapshot.session_id.as_deref(), Some("main"));
    assert_eq!(
        active_portfolio_goal_ids(&migrated.snapshot.goal_patches),
        vec!["goal:A".to_string()]
    );

    let _ = std::fs::remove_dir_all(&dir);
}