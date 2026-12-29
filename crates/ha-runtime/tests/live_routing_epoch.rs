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
