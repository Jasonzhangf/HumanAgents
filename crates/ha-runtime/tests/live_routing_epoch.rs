use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
use ha_runtime::provider_router::resolve_live_task_endpoint_via_chip;
use ha_runtime::KernelRuntime;
use serde_json::json;
use std::collections::BTreeMap;

fn pool_entry(id: &str, base_url: &str, model: &str) -> ProviderPoolEntry {
    serde_json::from_value(json!({
        "id": id,
        "kind": "http",
        "label": id,
        "enabled": true,
        "protocol": "responses",
        "baseUrl": base_url,
        "apiKey": format!("key-{id}"),
        "model": model,
        "models": [model],
    }))
    .expect("valid ProviderPoolEntry")
}

#[tokio::test]
async fn provider_routing_epoch_bumps_and_resolves_new_endpoint_for_open_task() {
    let dir = std::path::PathBuf::from(ha_types::test_tmp_root()).join(format!(
        "live-routing-epoch-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );

    let e0 = rt.provider_routing_epoch();
    rt.upsert_provider_pool_entry(pool_entry("prov-a", "http://127.0.0.1:4444/v1", "model-a"))
        .unwrap();
    let e1 = rt.provider_routing_epoch();
    assert!(e1 > e0, "upsert_provider_pool_entry must bump routing epoch");

    rt.upsert_provider_pool_entry(pool_entry("prov-b", "http://127.0.0.1:10000/v1", "model-b"))
        .unwrap();
    let e2 = rt.provider_routing_epoch();
    assert!(e2 > e1);

    rt.update_provider_defaults(
        Some("prov-a".into()),
        Some("model-a".into()),
        None,
        None,
        BTreeMap::new(),
    )
    .unwrap();
    let e3 = rt.provider_routing_epoch();
    assert!(e3 > e2, "update_provider_defaults must bump routing epoch");

    let task_id = "task-live-switch";
    let mut created = BTreeMap::new();
    created.insert("taskId".into(), json!(task_id));
    created.insert("title".into(), json!("Live routing epoch test"));
    created.insert("projectId".into(), json!("proj-demo"));
    created.insert("agentKey".into(), json!("proj-demo:explicit"));
    created.insert("creatorId".into(), json!("human"));
    created.insert("currentOwner".into(), json!("proj-demo:explicit"));
    created.insert("status".into(), json!("running"));
    rt.store
        .append(&rt.store.journal_path(task_id), "task.created", created)
        .unwrap();
    let snap = rt.store.rebuild_task_snapshot(task_id).unwrap();

    let (ep_before, pid_before, _) = resolve_live_task_endpoint_via_chip(&rt, &snap)
        .await
        .unwrap();
    assert_eq!(pid_before, "prov-a");
    assert_eq!(ep_before.model, "model-a");

    // Hot-override the project while the task is already open/running.
    rt.update_project_provider_overrides(
        "proj-demo",
        Some("prov-b".into()),
        Some("model-b".into()),
        None,
        None,
        None,
        BTreeMap::new(),
        false,
    )
    .unwrap();
    let e4 = rt.provider_routing_epoch();
    assert!(
        e4 > e3,
        "update_project_provider_overrides must bump routing epoch"
    );

    let (ep_after, pid_after, _) = resolve_live_task_endpoint_via_chip(&rt, &snap)
        .await
        .unwrap();
    assert_eq!(pid_after, "prov-b");
    assert_eq!(ep_after.model, "model-b");
    assert_eq!(ep_after.base_url, "http://127.0.0.1:10000/v1");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn intake_endpoint_for_tech_master_mode_resolves_project_tech_master_override() {
    use ha_config::SubagentDefaultConfig;
    use ha_runtime::provider_router::resolve_live_intake_endpoint_for_mode_via_chip;
    use ha_types::InteractiveMode;

    let dir = std::path::PathBuf::from(ha_types::test_tmp_root()).join(format!(
        "intake-tm-routing-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );

    rt.upsert_provider_pool_entry(pool_entry("prov-exp", "http://127.0.0.1:4444/v1", "model-exp"))
        .unwrap();
    rt.upsert_provider_pool_entry(pool_entry("prov-tm", "http://127.0.0.1:10000/v1", "model-tm"))
        .unwrap();
    rt.update_provider_defaults(
        Some("prov-exp".into()),
        Some("model-exp".into()),
        None,
        None,
        BTreeMap::new(),
    )
    .unwrap();
    let mut sub_defaults = BTreeMap::new();
    sub_defaults.insert(
        "tech_master".into(),
        SubagentDefaultConfig {
            provider: Some("prov-tm".into()),
            model: Some("model-tm".into()),
            ..Default::default()
        },
    );
    rt.update_project_provider_overrides(
        "proj-demo",
        Some("prov-exp".into()),
        Some("model-exp".into()),
        None,
        None,
        None,
        sub_defaults,
        false,
    )
    .unwrap();

    let (ep_normal, pid_normal, _) = resolve_live_intake_endpoint_for_mode_via_chip(
        &rt,
        "proj-demo:explicit",
        None,
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(pid_normal, "prov-exp");
    assert_eq!(ep_normal.model, "model-exp");

    let (ep_tm, pid_tm, _) = resolve_live_intake_endpoint_for_mode_via_chip(
        &rt,
        "proj-demo:explicit",
        Some(InteractiveMode::TechMaster),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(pid_tm, "prov-tm");
    assert_eq!(ep_tm.model, "model-tm");
    assert_eq!(ep_tm.base_url, "http://127.0.0.1:10000/v1");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn tech_master_worker_follows_manager_and_supports_fixed_model_live_sync() {
    use ha_config::SubagentDefaultConfig;
    use ha_operators::task_ops::TaskCreateInput;
    use ha_runtime::provider_router::LiveRoutingSyncScope;
    use ha_runtime::CreateTrustLevel;
    use ha_types::{InteractiveMode, SubagentRole};
    use std::sync::Arc;

    let dir = std::path::PathBuf::from(ha_types::test_tmp_root()).join(format!(
        "tm-worker-bundle-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let rt = Arc::new(KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    ));

    let mut p1 = pool_entry("prov-1", "http://127.0.0.1:4444/v1", "m1");
    p1.models = vec!["m1".into(), "m1-alt".into()];
    let mut p2 = pool_entry("prov-2", "http://127.0.0.1:10000/v1", "m2");
    p2.models = vec!["m2".into(), "m2-alt".into()];
    rt.upsert_provider_pool_entry(p1).unwrap();
    rt.upsert_provider_pool_entry(p2).unwrap();
    rt.update_provider_defaults(
        Some("prov-1".into()),
        Some("m1".into()),
        None,
        None,
        BTreeMap::new(),
    )
    .unwrap();

    // Create TechMaster root + direct Worker child + Lead (:implicit) + grandchild Worker.
    let root = rt
        .create_task(
            TaskCreateInput {
                title: "tm root".into(),
                directive: "diagnose".into(),
                project_id: Some("proj-tm".into()),
                agent_key: Some("proj-tm:explicit".into()),
                initial_owner: Some("proj-tm:explicit".into()),
                interactive_mode: Some(InteractiveMode::TechMaster),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let child_worker = rt
        .create_task(
            TaskCreateInput {
                title: "tm child worker".into(),
                directive: "probe".into(),
                project_id: Some("proj-tm".into()),
                parent_task_id: Some(root.snapshot.task_id.clone()),
                agent_key: Some("proj-tm:explicit".into()),
                initial_owner: Some("proj-tm:explicit".into()),
                subagent_role: Some(SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let lead = rt
        .create_task(
            TaskCreateInput {
                title: "tm implicit lead".into(),
                directive: "coordinate".into(),
                project_id: Some("proj-tm".into()),
                parent_task_id: Some(root.snapshot.task_id.clone()),
                agent_key: Some("proj-tm:implicit".into()),
                initial_owner: Some("proj-tm:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let grandchild_worker = rt
        .create_task(
            TaskCreateInput {
                title: "tm grandchild worker".into(),
                directive: "patch".into(),
                project_id: Some("proj-tm".into()),
                parent_task_id: Some(lead.snapshot.task_id.clone()),
                agent_key: Some("proj-tm:implicit".into()),
                initial_owner: Some("proj-tm:implicit".into()),
                subagent_role: Some(SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    // 1. Default bundled follow: switching project tech_master to prov-2/m2 moves root + child + lead + grandchild.
    let e_before = rt.provider_routing_epoch();
    let mut sub = BTreeMap::new();
    sub.insert(
        "tech_master".into(),
        SubagentDefaultConfig {
            provider: Some("prov-2".into()),
            model: Some("m2".into()),
            ..Default::default()
        },
    );
    rt.update_project_provider_overrides("proj-tm", None, None, None, None, None, sub, false)
        .unwrap();
    rt.sync_open_tasks_to_live_routing(LiveRoutingSyncScope::Project("proj-tm"))
        .unwrap();
    assert!(rt.provider_routing_epoch() > e_before);

    for snap in [
        &root.snapshot,
        &child_worker.snapshot,
        &lead.snapshot,
        &grandchild_worker.snapshot,
    ] {
        let fresh = rt.get_task(&snap.task_id).unwrap().snapshot;
        let (ep, pid, _) = resolve_live_task_endpoint_via_chip(&rt, &fresh)
            .await
            .unwrap();
        assert_eq!(pid, "prov-2", "task {}", snap.task_id);
        assert_eq!(ep.model, "m2", "task {}", snap.task_id);
    }

    // 2. Pin tech_master_worker to prov-1/m1 (same as global default!) while tech_master is prov-2/m2:
    //    must survive pruning and decouple workers from manager immediately.
    let mut sub_fixed = BTreeMap::new();
    sub_fixed.insert(
        "tech_master".into(),
        SubagentDefaultConfig {
            provider: Some("prov-2".into()),
            model: Some("m2".into()),
            ..Default::default()
        },
    );
    sub_fixed.insert(
        "tech_master_worker".into(),
        SubagentDefaultConfig {
            provider: Some("prov-1".into()),
            model: Some("m1".into()),
            ..Default::default()
        },
    );
    let view = rt
        .update_project_provider_overrides("proj-tm", None, None, None, None, None, sub_fixed, false)
        .unwrap();
    assert_eq!(
        view["projectOverrides"]["proj-tm"]["subagentDefaults"]["tech_master_worker"]["provider"],
        "prov-1",
        "fixed project tech_master_worker must survive pruning even when matching global default"
    );
    rt.sync_open_tasks_to_live_routing(LiveRoutingSyncScope::Project("proj-tm"))
        .unwrap();

    let (root_ep, root_pid, _) = resolve_live_task_endpoint_via_chip(
        &rt,
        &rt.get_task(&root.snapshot.task_id).unwrap().snapshot,
    )
    .await
    .unwrap();
    assert_eq!((root_pid.as_str(), root_ep.model.as_str()), ("prov-2", "m2"));

    for snap in [&child_worker.snapshot, &lead.snapshot, &grandchild_worker.snapshot] {
        let (ep, pid, _) = resolve_live_task_endpoint_via_chip(
            &rt,
            &rt.get_task(&snap.task_id).unwrap().snapshot,
        )
        .await
        .unwrap();
        assert_eq!((pid.as_str(), ep.model.as_str()), ("prov-1", "m1"));
    }

    // 3. Move tech_master to prov-2/m2-alt -> fixed workers STAY on prov-1/m1.
    let mut sub_move_tm = BTreeMap::new();
    sub_move_tm.insert(
        "tech_master".into(),
        SubagentDefaultConfig {
            provider: Some("prov-2".into()),
            model: Some("m2-alt".into()),
            ..Default::default()
        },
    );
    sub_move_tm.insert(
        "tech_master_worker".into(),
        SubagentDefaultConfig {
            provider: Some("prov-1".into()),
            model: Some("m1".into()),
            ..Default::default()
        },
    );
    rt.update_project_provider_overrides("proj-tm", None, None, None, None, None, sub_move_tm, false)
        .unwrap();
    rt.sync_open_tasks_to_live_routing(LiveRoutingSyncScope::Project("proj-tm"))
        .unwrap();
    let (root_ep2, _, _) = resolve_live_task_endpoint_via_chip(
        &rt,
        &rt.get_task(&root.snapshot.task_id).unwrap().snapshot,
    )
    .await
    .unwrap();
    assert_eq!(root_ep2.model, "m2-alt");
    let (cw_ep2, cw_pid2, _) = resolve_live_task_endpoint_via_chip(
        &rt,
        &rt.get_task(&child_worker.snapshot.task_id).unwrap().snapshot,
    )
    .await
    .unwrap();
    assert_eq!((cw_pid2.as_str(), cw_ep2.model.as_str()), ("prov-1", "m1"));

    // 4. Clear tech_master_worker back to follow manager -> workers immediately snap to prov-2/m2-alt.
    let mut sub_follow = BTreeMap::new();
    sub_follow.insert(
        "tech_master".into(),
        SubagentDefaultConfig {
            provider: Some("prov-2".into()),
            model: Some("m2-alt".into()),
            ..Default::default()
        },
    );
    rt.update_project_provider_overrides("proj-tm", None, None, None, None, None, sub_follow, false)
        .unwrap();
    rt.sync_open_tasks_to_live_routing(LiveRoutingSyncScope::Project("proj-tm"))
        .unwrap();
    for snap in [&child_worker.snapshot, &lead.snapshot, &grandchild_worker.snapshot] {
        let (ep, pid, _) = resolve_live_task_endpoint_via_chip(
            &rt,
            &rt.get_task(&snap.task_id).unwrap().snapshot,
        )
        .await
        .unwrap();
        assert_eq!((pid.as_str(), ep.model.as_str()), ("prov-2", "m2-alt"));
    }

    let _ = std::fs::remove_dir_all(&dir);
}
