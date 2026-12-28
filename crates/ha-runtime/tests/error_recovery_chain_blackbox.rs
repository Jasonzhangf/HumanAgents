use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{TaskStage, TaskStatus};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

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

async fn spawn_http_error_server(status: u16, reason: &'static str, body: &'static str) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                drop(socket.read(&mut buf).await);
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                drop(socket.write_all(resp.as_bytes()).await);
                drop(socket.shutdown().await);
            });
        }
    });
    (format!("http://{addr}"), handle)
}

async fn wait_for_failed(rt: &Arc<KernelRuntime>, task_id: &str) -> ha_types::TaskSnapshot {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let snap = rt.get_task(task_id).expect("task exists").snapshot;
        if snap.status == TaskStatus::Failed || snap.stage == Some(TaskStage::Closed) {
            // Allow finalize_turn to finish post-turn chat notification and broadcast
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            return rt.get_task(task_id).expect("task exists").snapshot;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for failed task {task_id}, status={:?} stage={:?}",
            snap.status,
            snap.stage
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn blackbox_terminal_provider_error_emits_sse_and_single_user_chat_notice() {
    let tmp = TempDirGuard::new("ha-err-chain-bb");
    let ws_dir = tmp.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let (base_url, srv) = spawn_http_error_server(
        404,
        "Not Found",
        r#"{"error":{"message":"model not found: bad-model-xyz"}}"#,
    )
    .await;

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url),
        model: Some("bad-model-xyz".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let mut sse_rx = rt.subscribe_events();

    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Terminal Provider Error Test".into(),
                directive: "ERR-CHAIN-TERMINAL-404".into(),
                project_id: Some(proj_id),
                agent_key: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = created.snapshot.task_id;
    let settled = wait_for_failed(&rt, &tid).await;
    assert_eq!(settled.status, TaskStatus::Failed);

    // 1. Journal `task.error` contains structured recoveryClass
    let journal = rt.store.replay(&rt.store.journal_path(&tid));
    let err_entry = journal
        .iter()
        .rev()
        .find(|e| e.kind == "task.error")
        .expect("task.error journal entry must exist");
    assert_eq!(
        err_entry.data.get("recoveryClass").and_then(Value::as_str),
        Some("recoverable_with_provider_switch")
    );
    assert_eq!(
        err_entry.data.get("retryable").and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(
        err_entry.data.get("model").and_then(Value::as_str),
        Some("bad-model-xyz")
    );

    // 2. Explicit `task.error` SSE event was broadcast
    let mut saw_task_error_sse = false;
    while let Ok(frame) = sse_rx.try_recv() {
        if frame.kind == "task.error" {
            let v: Value = serde_json::from_slice(&frame.json_bytes).expect("valid sse json");
            let data = v.get("data").unwrap_or(&v);
            if data.get("taskId").and_then(Value::as_str) == Some(tid.as_str()) {
                assert_eq!(
                    data.get("recoveryClass").and_then(Value::as_str),
                    Some("recoverable_with_provider_switch")
                );
                assert_eq!(data.get("retryable").and_then(Value::as_bool), Some(false));
                assert_eq!(data.get("model").and_then(Value::as_str), Some("bad-model-xyz"));
                saw_task_error_sse = true;
            }
        }
    }
    assert!(saw_task_error_sse, "expected explicit task.error SSE broadcast for {tid}");

    // 3. Exactly ONE deduplicated structured failure notice in user-facing chat
    let chat = rt.read_chat_history_for_session(Some(&explicit_key), settled.session_id.as_deref());
    let failure_notices: Vec<&ha_types::JournalEntry> = chat
        .iter()
        .filter(|e| {
            e.data.get("taskId").and_then(Value::as_str) == Some(tid.as_str())
                && e.data.get("role").and_then(Value::as_str) == Some("assistant")
                && e.data
                    .get("content")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c.contains("【任务失败交代】"))
        })
        .collect();
    assert_eq!(
        failure_notices.len(),
        1,
        "expected exactly ONE user-facing failure notice (no double-posting), got: {failure_notices:?}"
    );
    let content = failure_notices[0]
        .data
        .get("content")
        .and_then(Value::as_str)
        .unwrap();
    assert!(content.contains("bad-model-xyz"));
    assert!(content.contains("recoverable_with_provider_switch"));
    assert!(content.contains("恢复继续"));

    srv.abort();
}

#[tokio::test]
async fn blackbox_delegated_child_task_error_resolves_latest_delivery_id() {
    let tmp = TempDirGuard::new("ha-err-delivery-id-bb");
    let ws_dir = tmp.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);

    // Create parent task (no enqueue so it stays open and receives wakeup input)
    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Parent Task".into(),
                directive: "wait for child".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let parent_id = parent.snapshot.task_id;

    // Create child task with ONLY `task.error` (after an earlier `task.failed` to verify latest wins)
    let child = rt
        .create_task(
            TaskCreateInput {
                title: "Child Error Task".into(),
                directive: "do work".into(),
                project_id: Some(proj_id),
                parent_task_id: Some(parent_id.clone()),
                agent_key: Some(explicit_key),
                creator_id: Some("user".into()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let child_id = child.snapshot.task_id;

    let mut failed_data = BTreeMap::new();
    failed_data.insert("code".into(), json!("earlier.failed"));
    failed_data.insert("message".into(), json!("earlier failure"));
    let _failed_ev = rt
        .store
        .append(&rt.store.journal_path(&child_id), "task.failed", failed_data)
        .unwrap();

    let mut err_data = BTreeMap::new();
    err_data.insert("code".into(), json!("provider.503"));
    err_data.insert("message".into(), json!("latest provider error"));
    err_data.insert("recoveryClass".into(), json!("recoverable_infra"));
    let err_ev = rt
        .store
        .append(&rt.store.journal_path(&child_id), "task.error", err_data)
        .unwrap();

    let expected_delivery_id = format!("{child_id}:task.error:{}", err_ev.seq);

    // Run finalize_turn which dispatches outcome notification using unified task.failed/task.error lookup
    rt.finalize_turn(&child_id, None);

    let parent_journal = rt.store.replay(&rt.store.journal_path(&parent_id));
    let delivery_input = parent_journal.iter().find(|e| {
        e.kind == "task.input"
            && e.data.get("deliveryEventId").and_then(Value::as_str)
                == Some(expected_delivery_id.as_str())
    });
    assert!(
        delivery_input.is_some(),
        "expected parent wakeup with latest deliveryEventId={expected_delivery_id}, got: {parent_journal:?}"
    );
}
