use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::stats_op::UsageLedgerRecord;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

async fn spawn_server_at(
    data_root: PathBuf,
) -> (String, Arc<KernelRuntime>, tokio::task::JoinHandle<()>) {
    let ui_dir = data_root.join("ui");
    fs::create_dir_all(&ui_dir).unwrap();
    fs::write(ui_dir.join("index.html"), "<!doctype html><title>HumanAgent</title>").unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(data_root),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let app = ha_server::build_router_with_options(
        Arc::clone(&rt),
        Some(ui_dir),
        Arc::new(ha_server::auth::AllowAllPolicy),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), rt, handle)
}

#[tokio::test]
async fn blackbox_usage_telemetry_hydrates_after_restart_and_serves_multi_window_by_task() {
    let base_tmp = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir().join("humanagent")
    };
    fs::create_dir_all(&base_tmp).unwrap();
    let dir = base_tmp.join(format!("usage-telemetry-{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir_all(&dir).unwrap();

    let client = reqwest::Client::new();
    let now_dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let now_ms = now_dur.as_millis() as i64;
    let now_iso = {
        let secs = now_dur.as_secs() as i64;
        let days = secs.div_euclid(86_400);
        let sod = secs.rem_euclid(86_400);
        let h = sod / 3_600;
        let m = (sod % 3_600) / 60;
        let s = sod % 60;
        // Howard Hinnant civil-from-days (1970-01-01 = 0)
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let mo = if mp < 10 { mp + 3 } else { mp - 9 };
        let yr = if mo <= 2 { y + 1 } else { y };
        format!("{yr:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
    };

    let (proj_a, proj_b, task_a, task_b) = {
        let (_base, rt, handle) = spawn_server_at(dir.clone()).await;
        let ws_a = rt.create_workspace_with_machine("Telemetry WS A", &dir.display().to_string(), None, None);
        let ws_b = rt.create_workspace_with_machine("Telemetry WS B", &dir.display().to_string(), None, None);
        let pa = ws_a.projects[0].id.clone();
        let pb = ws_b.projects[0].id.clone();
        rt.pause_project(&pa).await;
        rt.pause_project(&pb).await;

        let ta = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Telemetry task A".into(),
                    directive: "measure tokens".into(),
                    project_id: Some(pa.clone()),
                    agent_key: Some(format!("{pa}:explicit")),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;
        let tb = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Telemetry task B".into(),
                    directive: "other project".into(),
                    project_id: Some(pb.clone()),
                    agent_key: Some(format!("{pb}:explicit")),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;

        for (i, lat) in [2_300u64, 1_700u64].into_iter().enumerate() {
            rt.record_model_usage(&UsageLedgerRecord {
                ts: now_iso.clone(),
                ts_ms: now_ms - (1_000 * (2 - i as i64)),
                provider_id: "rcc-responses".into(),
                key_id: "key:abcd…ef12".into(),
                model: "gpt-5.4".into(),
                project_id: pa.clone(),
                agent_key: format!("{pa}:explicit"),
                agent_category: "explicit".into(),
                work_role: "interaction".into(),
                task_id: Some(ta.clone()),
                ok: true,
                error_code: None,
                input_tokens: 10_000,
                output_tokens: 1_200,
                cached_input_tokens: 7_500,
                total_tokens: 11_200,
                latency_ms: lat,
                cache_slot: None,
                sticky_turn_state_hit: None,
            });
        }
        rt.record_model_usage(&UsageLedgerRecord {
            ts: now_iso.clone(),
            ts_ms: now_ms - 500,
            provider_id: "rcc-anthropic".into(),
            key_id: "key:9999…1111".into(),
            model: "claude-sonnet-4".into(),
            project_id: pb.clone(),
            agent_key: format!("{pb}:explicit"),
            agent_category: "explicit".into(),
            work_role: "interaction".into(),
            task_id: Some(tb.clone()),
            ok: true,
            error_code: None,
            input_tokens: 5_000,
            output_tokens: 500,
            cached_input_tokens: 1_000,
            total_tokens: 5_500,
            latency_ms: 800,
            cache_slot: None,
            sticky_turn_state_hit: None,
        });

        handle.abort();
        (pa, pb, ta, tb)
    };

    // Spawn a brand-new KernelRuntime on the same data_root to simulate daemon restart.
    let (base2, _rt2, handle2) = spawn_server_at(dir.clone()).await;

    // 1. /api/tasks returns hydrated liveStats
    let tasks_resp: Value = client
        .get(format!("{base2}/api/tasks"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ta_json = tasks_resp["tasks"]
        .as_array()
        .expect("tasks array")
        .iter()
        .find(|t| t["taskId"].as_str() == Some(task_a.as_str()))
        .expect("task A after restart");
    assert_eq!(ta_json["liveStats"]["modelCalls"].as_u64(), Some(2));
    assert_eq!(ta_json["liveStats"]["inputTokens"].as_u64(), Some(20_000));
    assert_eq!(ta_json["liveStats"]["outputTokens"].as_u64(), Some(2_400));
    assert_eq!(ta_json["liveStats"]["cachedInputTokens"].as_u64(), Some(15_000));
    assert_eq!(ta_json["liveStats"]["totalTokens"].as_u64(), Some(22_400));
    assert_eq!(ta_json["liveStats"]["totalLatencyMs"].as_u64(), Some(4_000));
    assert!(ta_json["liveStats"]["durationMs"].as_u64().unwrap_or(0) >= 4_000);
    assert_eq!(ta_json["liveStats"]["cacheHitRate"].as_f64(), Some(75.0));
    assert_eq!(ta_json["liveStats"]["model"].as_str(), Some("gpt-5.4"));

    // 2. /api/query/project/center exposes full liveStats on board/overview entries
    let center_resp: Value = client
        .get(format!("{base2}/api/query/project/center?id={proj_a}&section=board"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let center_task = center_resp["board"]["columns"]["pending"]
        .as_array()
        .into_iter()
        .chain(center_resp["board"]["columns"]["in_progress"].as_array())
        .chain(center_resp["board"]["columns"]["done"].as_array())
        .flatten()
        .find(|t| t["taskId"].as_str() == Some(task_a.as_str()))
        .expect("task A in project center board");
    assert_eq!(center_task["liveStats"]["modelCalls"].as_u64(), Some(2));
    assert_eq!(center_task["liveStats"]["inputTokens"].as_u64(), Some(20_000));
    assert_eq!(center_task["liveStats"]["outputTokens"].as_u64(), Some(2_400));
    assert_eq!(center_task["liveStats"]["cacheHitRate"].as_f64(), Some(75.0));
    assert_eq!(center_task["liveStats"]["totalLatencyMs"].as_u64(), Some(4_000));

    // 3. Multi-window /api/stats/usage returns rangeKey, totalLatencyMs, and byTask
    for (q_range, expected_key) in [
        ("today", "today"),
        ("7d", "last_week"),
        ("cycle", "cycle"),
        ("history", "history"),
    ] {
        let rep: Value = client
            .get(format!("{base2}/api/stats/usage?range={q_range}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(rep["ok"], true, "range={q_range}");
        assert_eq!(rep["rangeKey"].as_str(), Some(expected_key), "range={q_range}");
        assert_eq!(rep["summary"]["totalLatencyMs"].as_u64(), Some(4_800), "range={q_range}");
        let by_task = rep["byTask"].as_array().expect("byTask array");
        assert_eq!(by_task.len(), 2, "range={q_range}");
        let row_a = by_task
            .iter()
            .find(|r| r["taskId"].as_str() == Some(task_a.as_str()))
            .expect("task A in byTask");
        assert_eq!(row_a["primaryModel"].as_str(), Some("gpt-5.4"));
        assert_eq!(row_a["calls"].as_u64(), Some(2));
        assert_eq!(row_a["inputTokens"].as_u64(), Some(20_000));
        assert_eq!(row_a["outputTokens"].as_u64(), Some(2_400));
        assert_eq!(row_a["cacheHitRate"].as_f64(), Some(75.0));
        assert_eq!(row_a["totalLatencyMs"].as_u64(), Some(4_000));
        assert!(row_a["durationMs"].as_u64().unwrap_or(0) >= 4_000);
    }

    // 4. Project-scoped query strictly isolates project A
    let proj_rep: Value = client
        .get(format!("{base2}/api/stats/usage?projectId={proj_a}&range=history"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(proj_rep["ok"], true);
    assert_eq!(proj_rep["summary"]["calls"].as_u64(), Some(2));
    assert_eq!(proj_rep["summary"]["totalTokens"].as_u64(), Some(22_400));
    let proj_tasks = proj_rep["byTask"].as_array().expect("proj byTask");
    assert_eq!(proj_tasks.len(), 1);
    assert_eq!(proj_tasks[0]["taskId"].as_str(), Some(task_a.as_str()));
    assert!(!proj_tasks.iter().any(|r| r["taskId"].as_str() == Some(task_b.as_str())));

    let _unused = proj_b;
    handle2.abort();
    let _cleanup = fs::remove_dir_all(&dir);
}
