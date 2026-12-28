use chrono::{Duration, Utc};
use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
use ha_operators::fsm::MAX_AUTO_RECOVERY_WAVES;
use ha_operators::provider_health_op::FAILURE_THRESHOLD_OPEN;
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{ErrorRecoveryClass, TaskStatus};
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

fn force_fail_task(
    rt: &Arc<KernelRuntime>,
    task_id: &str,
    code: &str,
    message: &str,
    recovery_class: ErrorRecoveryClass,
) {
    let mut m = BTreeMap::new();
    m.insert("code".into(), Value::String(code.into()));
    m.insert("message".into(), Value::String(message.into()));
    m.insert("providerId".into(), Value::String("mock-prov".into()));
    m.insert("retryable".into(), Value::Bool(false));
    m.insert(
        "recoveryClass".into(),
        serde_json::to_value(recovery_class).unwrap(),
    );
    rt.store
        .append(&rt.store.journal_path(task_id), "task.error", m)
        .unwrap();
    rt.commit_task_state_and_broadcast(task_id, "task.error", json!({ "taskId": task_id }));
    assert_eq!(rt.get_task(task_id).unwrap().snapshot.status, TaskStatus::Failed);
}

fn open_all_provider_circuits(rt: &Arc<KernelRuntime>) {
    let report = rt.get_provider_health_report();
    let ids: Vec<String> = report["providers"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p["enabled"].as_bool() == Some(true))
        .filter_map(|p| p["providerId"].as_str().map(ToString::to_string))
        .collect();
    assert!(ids.iter().any(|id| id == "mock-prov"), "mock-prov must be in pool: {report}");
    for pid in ids {
        for _ in 0..FAILURE_THRESHOLD_OPEN {
            rt.record_provider_outcome(&pid, false, 100, Some("test-model"), Some("down"));
        }
    }
}

#[tokio::test]
async fn top_down_auto_recovery_stage1_stage2_and_wave_budget() {
    let tmp = TempDirGuard::new("ha-topdown-rec-bb");
    let (rt, proj_id, explicit_key, cwd) = build_rt(&tmp);
    let mut sse_rx = rt.subscribe_events();

    // Create root + 3 children (auto_start=false so fake turn runner does not race)
    let root_id = rt
        .create_task(
            TaskCreateInput {
                title: "主任务-OTA".into(),
                directive: "TOPDOWN-ROOT".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                workspace_cwd: Some(cwd.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;

    let child_infra = rt
        .create_task(
            TaskCreateInput {
                title: "子任务-可恢复".into(),
                directive: "CHILD-INFRA".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                parent_task_id: Some(root_id.clone()),
                creator_id: Some(root_id.clone()),
                workspace_cwd: Some(cwd.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;

    let child_dep = rt
        .create_task(
            TaskCreateInput {
                title: "子任务-依赖失败".into(),
                directive: "CHILD-DEP".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                parent_task_id: Some(root_id.clone()),
                creator_id: Some(root_id.clone()),
                workspace_cwd: Some(cwd.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;

    let child_stopped = rt
        .create_task(
            TaskCreateInput {
                title: "子任务-人工停止".into(),
                directive: "CHILD-STOP".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                parent_task_id: Some(root_id.clone()),
                creator_id: Some(root_id.clone()),
                workspace_cwd: Some(cwd.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;

    force_fail_task(
        &rt,
        &root_id,
        "provider.network",
        "connection refused",
        ErrorRecoveryClass::RecoverableInfra,
    );
    force_fail_task(
        &rt,
        &child_infra,
        "provider.stream_error",
        "unexpected EOF",
        ErrorRecoveryClass::RecoverableInfra,
    );
    force_fail_task(
        &rt,
        &child_dep,
        "dependency_failed",
        "上游依赖任务已失败或停止 (task-prev)",
        ErrorRecoveryClass::TerminalLogic,
    );
    rt.stop_task(&child_stopped, "manual stop")
        .await
        .unwrap();
    assert_eq!(
        rt.get_task(&child_stopped).unwrap().snapshot.status,
        TaskStatus::Stopped
    );

    // (a) All providers Open -> NO wake
    open_all_provider_circuits(&rt);
    let stage0 = rt.reconcile_provider_available_auto_recovery_at(Utc::now());
    assert!(
        stage0.is_empty(),
        "expected no wake when all providers are Open, got {stage0:?}, health={}",
        rt.get_provider_health_report()
    );
    assert_eq!(
        rt.get_task(&root_id).unwrap().snapshot.status,
        TaskStatus::Failed
    );
    assert_eq!(
        rt.get_task(&child_infra).unwrap().snapshot.status,
        TaskStatus::Failed
    );

    // (b) Provider recovers -> Stage 1 reopens ONLY root with child statuses prompt
    rt.record_provider_outcome("mock-prov", true, 40, Some("test-model"), None);
    let stage1 = rt.reconcile_provider_available_auto_recovery_at(Utc::now());
    assert_eq!(stage1, vec![root_id.clone()]);
    assert_eq!(
        rt.get_task(&child_infra).unwrap().snapshot.status,
        TaskStatus::Failed,
        "Stage 1 must NOT reopen children before parent proves healthy"
    );
    assert_eq!(
        rt.get_task(&child_dep).unwrap().snapshot.status,
        TaskStatus::Failed
    );
    assert_eq!(
        rt.get_task(&child_stopped).unwrap().snapshot.status,
        TaskStatus::Stopped
    );
    let root_journal = rt.store.replay(&rt.store.journal_path(&root_id));
    let root_reopen = root_journal
        .iter()
        .find(|e| e.kind == "task.reopened")
        .expect("root reopened entry");
    assert_eq!(
        root_reopen.data.get("reopenedBy").and_then(Value::as_str),
        Some("auto_recovery")
    );
    let root_input = root_journal
        .iter()
        .find(|e| {
            e.kind == "task.input"
                && e.data.get("source").and_then(Value::as_str) == Some("auto_recovery")
        })
        .expect("root auto_recovery input");
    let root_prompt = root_input.data.get("text").and_then(Value::as_str).unwrap();
    assert!(root_prompt.contains("已从先前失败中自动恢复执行"));
    assert!(root_prompt.contains(&child_infra));
    assert!(root_prompt.contains(&child_dep));
    assert!(root_prompt.contains(&child_stopped));

    // (c) Root proves healthy -> Stage 2 auto-retries ONLY recoverable child and emits task.auto_recovery
    let stage2 = rt.cascade_auto_retry_recoverable_children_on_parent_healthy(&root_id);
    assert_eq!(stage2, vec![child_infra.clone()]);
    assert_eq!(
        rt.get_task(&child_dep).unwrap().snapshot.status,
        TaskStatus::Failed,
        "dependency_failed child must never auto-retry"
    );
    assert_eq!(
        rt.get_task(&child_stopped).unwrap().snapshot.status,
        TaskStatus::Stopped,
        "user-stopped child must never auto-retry"
    );

    let child_journal = rt.store.replay(&rt.store.journal_path(&child_infra));
    assert!(child_journal.iter().any(|e| {
        e.kind == "task.reopened"
            && e.data.get("reason").and_then(Value::as_str)
                == Some("parent_healthy_cascade_auto_recovery")
    }));

    let mut saw_child_auto_recovery_sse = false;
    while let Ok(evt) = sse_rx.try_recv() {
        if evt.kind == "task.auto_recovery" {
            let parsed: Value = serde_json::from_slice(&evt.json_bytes).unwrap_or(Value::Null);
            let data = parsed.get("data").unwrap_or(&parsed);
            if data.get("taskId").and_then(Value::as_str) == Some(child_infra.as_str())
                && data.get("scope").and_then(Value::as_str) == Some("child")
            {
                saw_child_auto_recovery_sse = true;
            }
        }
    }
    assert!(
        saw_child_auto_recovery_sse,
        "Stage 2 must emit task.auto_recovery SSE for retried child"
    );

    // (d) Wave budget caps at MAX_AUTO_RECOVERY_WAVES and resets after a healthy model step
    let root_cap = rt
        .create_task(
            TaskCreateInput {
                title: "波次上限任务".into(),
                directive: "WAVE-CAP".into(),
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
    force_fail_task(
        &rt,
        &root_cap,
        "provider.network",
        "connection reset",
        ErrorRecoveryClass::RecoverableInfra,
    );
    for wave in 1..=MAX_AUTO_RECOVERY_WAVES {
        let mut inp = BTreeMap::new();
        inp.insert("source".into(), Value::String("auto_recovery".into()));
        inp.insert("text".into(), Value::String(format!("wave {wave}")));
        rt.store
            .append(&rt.store.journal_path(&root_cap), "task.input", inp)
            .unwrap();
    }
    let future = Utc::now() + Duration::seconds(1200);
    assert!(
        !rt.reconcile_provider_available_auto_recovery_at(future)
            .contains(&root_cap),
        "wave budget must cap at MAX_AUTO_RECOVERY_WAVES"
    );

    let mut healthy = BTreeMap::new();
    healthy.insert("text".into(), Value::String("recovered output".into()));
    rt.store
        .append(&rt.store.journal_path(&root_cap), "model.text", healthy)
        .unwrap();
    let after_reset = rt.reconcile_provider_available_auto_recovery_at(future);
    assert!(
        after_reset.contains(&root_cap),
        "healthy model.text step must reset auto-recovery wave budget"
    );
}
