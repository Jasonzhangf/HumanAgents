use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::subjects::s4_execution::{
    create_admission::s4_task_create_admission,
    wakeup::s4_task_wakeup,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::task_lifecycle::create_task_via_chip;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::default_explicit_agent_for_project;
use pipeline_runtime::ontology::CompositeChip;
use std::path::PathBuf;
use std::sync::Arc;

struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn blackbox_s4_split_preserves_runtime_create_and_wakeup_wiring() {
    assert_eq!(s4_task_create_admission().inspect().graph.id, "S4TaskCreateAdmission");
    assert_eq!(s4_task_wakeup().inspect().graph.id, "S4TaskWakeup");

    let dir = std::env::temp_dir().join(format!("ha-s4-split-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt: Arc<KernelRuntime> = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("S4Split", dir.join("ws").to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    rt.pause_project(&proj_id).await;
    let explicit = default_explicit_agent_for_project(&proj_id);

    let created = create_task_via_chip(
        &rt,
        TaskCreateInput {
            title: "S4 split blackbox".into(),
            directive: "verify public entry".into(),
            project_id: Some(proj_id),
            agent_key: Some(explicit.clone()),
            initial_owner: Some(explicit),
            creator_id: Some("user".into()),
            ..Default::default()
        },
        true,
        CreateTrustLevel::External,
    )
    .unwrap();
    assert_eq!(created.snapshot.title, "S4 split blackbox");
    assert_eq!(rt.list_tasks(None).len(), 1);
}
