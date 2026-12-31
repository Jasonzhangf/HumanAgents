use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use serde_json::{json, Value};

fn test_cfg(label: &str) -> (std::path::PathBuf, ha_config::KernelRuntimeConfig) {
    let temp_root = std::path::PathBuf::from(ha_types::test_tmp_root());
    let dir = temp_root.join(format!(
        "worker-count-proj-sse-{label}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create test temp dir");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (dir, cfg)
}

fn decode_frame(frame: &ha_types::SseFrame) -> Value {
    let text = std::str::from_utf8(frame.json_bytes.as_ref()).expect("valid utf8 sse payload");
    serde_json::from_str(text).expect("valid json sse payload")
}

#[tokio::test]
async fn task_lifecycle_sse_broadcasts_attach_inline_task_version_and_projection() {
    let (dir, cfg) = test_cfg("sse-enrich");
    let rt = KernelRuntime::new(cfg, true);
    let mut rx = rt.subscribe_events();

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Worker A".into(),
                directive: "Run check".into(),
                project_id: Some("proj-alpha".into()),
                agent_key: Some("proj-alpha:explicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id.clone();

    let assert_enriched = |frame: ha_types::SseFrame, expected_kind: &str| -> Value {
        assert_eq!(frame.kind, expected_kind);
        let body = decode_frame(&frame);
        let data = body.get("data").unwrap_or(&body);
        assert!(
            data.get("task").is_some(),
            "{expected_kind} SSE must attach inline `task`: {body}"
        );
        assert!(
            data.get("tasksVersion").and_then(Value::as_u64).is_some(),
            "{expected_kind} SSE must attach monotonic `tasksVersion`: {body}"
        );
        assert!(
            data.get("projection").is_some(),
            "{expected_kind} SSE must attach authoritative `projection`: {body}"
        );
        let proj = data.get("projection").unwrap();
        assert_eq!(
            proj.get("tasksVersion").and_then(Value::as_u64),
            data.get("tasksVersion").and_then(Value::as_u64),
            "{expected_kind} projection.tasksVersion must match envelope tasksVersion"
        );
        body
    };

    // Broadcast each task lifecycle event and verify authoritative enrichment.
    for ev_kind in ["task.created", "task.started", "task.updated", "task.stopped"] {
        while rx.try_recv().is_ok() {}
        let before_ver = rt.tasks_version();
        rt.broadcast_update(ev_kind, json!({ "taskId": tid }));
        let frame = rx.try_recv().expect("expected broadcast frame");
        let body = assert_enriched(frame, ev_kind);
        let data = body.get("data").unwrap_or(&body);
        let got_ver = data["tasksVersion"].as_u64().unwrap();
        assert_eq!(
            got_ver,
            before_ver.saturating_add(1),
            "{ev_kind} tasksVersion must match the bumped runtime watermark"
        );
        assert_eq!(rt.tasks_version(), got_ver);
        assert_eq!(
            data["projection"]["global"]["liveCount"].as_u64(),
            Some(rt.authoritative_status_projection().global().live_count as u64)
        );
    }

    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}
