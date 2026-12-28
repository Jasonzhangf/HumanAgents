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

fn mark_waiting_for_delegations(rt: &Arc<KernelRuntime>, task_id: &str) {
    rt.store
        .with_task_journal(task_id, |journal| {
            ha_operators::checkpoint_op::commit_checkpoint_with_task_status_and_closeout(
                journal,
                task_id,
                ha_operators::checkpoint_op::CommitCheckpointInput {
                    outcome: "progress".into(),
                    summary: "waiting for delegated children".into(),
                    turn_count: 1,
                    compressed: None,
                    recovery_state: None,
                },
                Some(TaskStatus::Waiting),
                ha_types::CloseoutMetadata::default(),
            )
            .map(|_| ())
        })
        .unwrap()
        .unwrap();
    rt.commit_task_state_and_broadcast(task_id, "task.updated", json!({ "taskId": task_id }));
    assert_eq!(rt.get_task(task_id).unwrap().snapshot.status, TaskStatus::Waiting);
}

#[tokio::test]
async fn peer_healthy_signal_retries_recoverable_sibling_and_notifies_when_circuit_closed() {
    let tmp = TempDirGuard::new("ha-peer-rec-bb");
    let (rt, proj_id, explicit_key, cwd) = build_rt(&tmp);

    let parent_id = rt
        .create_task(
            TaskCreateInput {
                title: "父任务-并行Worker".into(),
                directive: "PARENT-WAIT".into(),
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
    mark_waiting_for_delegations(&rt, &parent_id);

    let mk_child = |title: &str| {
        rt.create_task(
            TaskCreateInput {
                title: title.into(),
                directive: title.into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                parent_task_id: Some(parent_id.clone()),
                creator_id: Some(parent_id.clone()),
                workspace_cwd: Some(cwd.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id
    };
    let child_ok = mk_child("健康兄弟");
    let child_infra = mk_child("超时兄弟");
    let child_dep = mk_child("依赖失败兄弟");
    let child_stopped = mk_child("人工停止兄弟");

    let mut started_m = BTreeMap::new();
    started_m.insert("holder".into(), Value::String(explicit_key.clone()));
    rt.store
        .append(&rt.store.journal_path(&child_ok), "task.started", started_m)
        .unwrap();
    rt.commit_task_state_and_broadcast(&child_ok, "task.started", json!({ "taskId": child_ok }));
    rt.mark_task_active_for_test(&child_ok);

    force_fail_task(
        &rt,
        &child_infra,
        "provider.first_response_timeout",
        "model produced no valid response within 90000ms",
        ErrorRecoveryClass::RecoverableInfra,
    );
    force_fail_task(
        &rt,
        &child_dep,
        "dependency_failed",
        "上游依赖失败",
        ErrorRecoveryClass::TerminalLogic,
    );
    rt.stop_task(&child_stopped, "manual stop").await.unwrap();

    // Circuit is already Closed; healthy outcome must still notify recovery waiters.
    let notified = rt.provider_recovery_notify_for_test();
    let fut = notified.notified();
    tokio::pin!(fut);
    fut.as_mut().enable();
    rt.record_provider_outcome("mock-prov", true, 50, Some("test-model"), None);
    let wake_res = tokio::time::timeout(std::time::Duration::from_millis(200), fut).await;
    assert!(wake_res.is_ok(), "healthy outcome while circuit is Closed must wake provider_recovery_notify");

    // Sibling healthy inference must retry ONLY recoverable child_infra.
    let retried = rt.cascade_auto_retry_on_healthy_inference(&child_ok);
    assert_eq!(retried, vec![child_infra.clone()]);
    assert_eq!(rt.get_task(&child_dep).unwrap().snapshot.status, TaskStatus::Failed);
    assert_eq!(rt.get_task(&child_stopped).unwrap().snapshot.status, TaskStatus::Stopped);

    // If parent itself is Failed, sibling healthy inference must NOT bypass failed parent.
    let child_infra_2 = mk_child("父失败不越权兄弟");
    force_fail_task(
        &rt,
        &parent_id,
        "provider.network",
        "parent network fail",
        ErrorRecoveryClass::RecoverableInfra,
    );
    force_fail_task(
        &rt,
        &child_infra_2,
        "provider.stream_error",
        "second transient error",
        ErrorRecoveryClass::RecoverableInfra,
    );
    let bypass_retried = rt.cascade_auto_retry_on_healthy_inference(&child_ok);
    assert!(
        !bypass_retried.contains(&child_infra_2),
        "must not bypass failed parent during sibling recovery"
    );
}

#[tokio::test]
async fn non_root_leader_waiting_wakes_for_recoverable_child() {
    let tmp = TempDirGuard::new("ha-leader-rec-bb");
    let (rt, proj_id, explicit_key, cwd) = build_rt(&tmp);

    let mk = |title: &str, parent: Option<String>| {
        rt.create_task(
            TaskCreateInput {
                title: title.into(),
                directive: title.into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                parent_task_id: parent.clone(),
                creator_id: parent.or_else(|| Some("user".into())),
                workspace_cwd: Some(cwd.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id
    };

    let root = mk("根任务", None);
    let leader = mk("中间Leader", Some(root.clone()));
    let worker_infra = mk("底层Worker", Some(leader.clone()));

    for tid in [&root, &leader] {
        mark_waiting_for_delegations(&rt, tid);
    }
    force_fail_task(
        &rt,
        &worker_infra,
        "provider.network",
        "connection reset",
        ErrorRecoveryClass::RecoverableInfra,
    );

    let woken = rt.reconcile_provider_available_auto_recovery_at(Utc::now());
    assert!(
        woken.contains(&leader),
        "non-root Waiting Leader must wake for recoverable-failed direct child, got {woken:?}"
    );
}

#[tokio::test]
async fn proactive_manager_supervision_for_stalled_retrying_and_unresolved_failed_children() {
    let tmp = TempDirGuard::new("ha-mgr-sup-bb");
    let (rt, proj_id, explicit_key, cwd) = build_rt(&tmp);

    let parent_id = rt
        .create_task(
            TaskCreateInput {
                title: "父Manager".into(),
                directive: "MANAGE-CHILDREN".into(),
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
    mark_waiting_for_delegations(&rt, &parent_id);

    let mk_child = |title: &str| {
        rt.create_task(
            TaskCreateInput {
                title: title.into(),
                directive: title.into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                parent_task_id: Some(parent_id.clone()),
                creator_id: Some(parent_id.clone()),
                workspace_cwd: Some(cwd.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id
    };

    let child_stalled = mk_child("卡滞Worker");
    let child_retrying = mk_child("连续重试Worker");
    let child_terminal = mk_child("硬超时失败Worker");

    for tid in [&child_stalled, &child_retrying] {
        let mut s = BTreeMap::new();
        s.insert("holder".into(), Value::String(explicit_key.clone()));
        rt.store
            .append(&rt.store.journal_path(tid), "task.started", s)
            .unwrap();
        rt.commit_task_state_and_broadcast(tid, "task.started", json!({ "taskId": tid }));
        rt.mark_task_active_for_test(tid);
    }
    // Give child_retrying a healthy step followed by 3 consecutive task.retry entries
    let mut healthy = BTreeMap::new();
    healthy.insert("text".into(), Value::String("ok".into()));
    rt.store
        .append(&rt.store.journal_path(&child_retrying), "model.reasoning", healthy)
        .unwrap();
    for attempt in 1..=3 {
        let mut retry_m = BTreeMap::new();
        retry_m.insert("attempt".into(), json!(attempt));
        retry_m.insert("errorCode".into(), json!("provider.first_response_timeout"));
        retry_m.insert("error".into(), json!("model produced no valid response within 90000ms"));
        rt.store
            .append(&rt.store.journal_path(&child_retrying), "task.retry", retry_m)
            .unwrap();
    }
    force_fail_task(
        &rt,
        &child_terminal,
        "turn_hard_timeout",
        "任务运行轮次超过绝对时长上限",
        ErrorRecoveryClass::TerminalLogic,
    );

    let now = Utc::now();
    let woken = rt.reconcile_manager_supervision_with_stalled_at(now, std::slice::from_ref(&child_stalled));
    assert_eq!(woken, vec![parent_id.clone()]);

    // Child stalled must remain Running with no task.stalled journal entry
    assert_eq!(rt.get_task(&child_stalled).unwrap().snapshot.status, TaskStatus::Running);
    assert!(
        !rt.store
            .replay(&rt.store.journal_path(&child_stalled))
            .iter()
            .any(|e| e.kind == "task.stalled"),
        "supervision must not journal task.stalled onto child"
    );

    let parent_journal = rt.store.replay(&rt.store.journal_path(&parent_id));
    let sup_inputs: Vec<_> = parent_journal
        .iter()
        .filter(|e| {
            e.kind == "task.input"
                && e.data.get("source").and_then(Value::as_str) == Some("manager_supervision")
        })
        .collect();
    assert_eq!(sup_inputs.len(), 1, "multiple anomalous children must coalesce into one manager wake");
    let text = sup_inputs[0].data.get("text").and_then(Value::as_str).unwrap();
    assert!(text.contains(&child_stalled));
    assert!(text.contains(&child_retrying));
    assert!(text.contains(&child_terminal));
    assert!(text.contains("swarm.send") && text.contains("task.op"));

    // Repeated sweep within cooldown must deduplicate all 3 child anomalies
    let woken_again = rt.reconcile_manager_supervision_with_stalled_at(
        now + Duration::seconds(30),
        std::slice::from_ref(&child_stalled),
    );
    assert!(woken_again.is_empty(), "manager supervision must deduplicate repeated sweeps");

    // Human-waiting parent must never be woken by manager supervision
    let human_parent = rt
        .create_task(
            TaskCreateInput {
                title: "等待人工审批父任务".into(),
                directive: "WAIT-HUMAN".into(),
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
    let mut ask_m = BTreeMap::new();
    ask_m.insert("question".into(), Value::String("请确认?".into()));
    ask_m.insert("askedBy".into(), Value::String(explicit_key.clone()));
    rt.store
        .append(&rt.store.journal_path(&human_parent), "task.waiting", ask_m)
        .unwrap();
    rt.commit_task_state_and_broadcast(&human_parent, "task.updated", json!({ "taskId": human_parent }));
    let human_child = rt
        .create_task(
            TaskCreateInput {
                title: "人工等待父的子任务".into(),
                directive: "CHILD".into(),
                project_id: Some(proj_id),
                agent_key: Some(explicit_key),
                parent_task_id: Some(human_parent.clone()),
                creator_id: Some(human_parent.clone()),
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
        &human_child,
        "turn_hard_timeout",
        "任务运行轮次超过绝对时长上限",
        ErrorRecoveryClass::TerminalLogic,
    );
    let woken_human = rt.reconcile_manager_supervision_with_stalled_at(now, &[]);
    assert!(
        !woken_human.contains(&human_parent),
        "human-waiting parent must not be woken by manager supervision"
    );
}
