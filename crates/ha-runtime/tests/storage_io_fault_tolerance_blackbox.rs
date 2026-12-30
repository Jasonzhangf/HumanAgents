use chrono::Utc;
use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::TaskStatus;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = PathBuf::from(ha_types::test_tmp_root())
            .join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

fn build_rt(tmp: &TempDirGuard) -> (Arc<KernelRuntime>, String, String, String) {
    let ws_dir = tmp.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    rt.upsert_provider_pool_entry(
        serde_json::from_value::<ProviderPoolEntry>(json!({
            "id": "mock-prov",
            "kind": "http",
            "label": "Mock",
            "protocol": "responses",
            "baseUrl": "http://127.0.0.1:9",
            "apiKey": "sk-test",
            "model": "test-model",
            "models": ["test-model"],
            "enabled": true
        }))
        .unwrap(),
    )
    .unwrap();
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
    (rt, proj_id, explicit_key, ws_dir.display().to_string())
}

#[tokio::test]
async fn blackbox_retry_journal_io_error_is_auto_recovered() {
    let tmp = TempDirGuard::new("ha-storage-io-rec-bb");
    let (rt, proj_id, explicit_key, cwd) = build_rt(&tmp);

    let root_id = rt
        .create_task(
            TaskCreateInput {
                title: "Storage IO Failure Root".into(),
                directive: "STORAGE-IO-RETRY-JOURNAL".into(),
                project_id: Some(proj_id),
                agent_key: Some(explicit_key),
                creator_id: Some("user".into()),
                workspace_cwd: Some(cwd),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;

    let mut err_fields = BTreeMap::new();
    err_fields.insert("code".into(), Value::String("turn.step_failed".into()));
    err_fields.insert(
        "message".into(),
        Value::String("retry.journal: io error: File exists (os error 17)".into()),
    );
    err_fields.insert("providerId".into(), Value::String("mock-prov".into()));
    err_fields.insert("retryable".into(), Value::Bool(false));
    rt.store
        .append(&rt.store.journal_path(&root_id), "task.error", err_fields)
        .unwrap();
    rt.commit_task_state_and_broadcast(&root_id, "task.error", json!({ "taskId": root_id }));
    assert_eq!(
        rt.get_task(&root_id).unwrap().snapshot.status,
        TaskStatus::Failed
    );

    let reopened = rt.reconcile_provider_available_auto_recovery_at(Utc::now());
    assert!(
        reopened.iter().any(|id| id == &root_id),
        "expected task failed by transient retry.journal I/O error to be auto-recovered, got {reopened:?}"
    );
}
