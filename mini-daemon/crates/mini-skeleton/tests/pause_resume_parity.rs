//! Comprehensive pause -> restart -> resume, legacy-frozen recovery, project/agent pause,
//! startup-gate deferral/resolution, single-task resume, and `task.created` WAL parity tests.

use mini_config::{SseReplayOutcome, TaskStage, TaskStatus};
use mini_skeleton::{build_app_router, MiniRuntime, MiniRuntimeConfig, ProviderMode};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::time::{sleep, Duration};

fn temp_root(tag: &str) -> PathBuf {
    let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
        "mini-pause-parity-{tag}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&dir).expect("mkdir temp root");
    dir
}

fn cfg_for(root: &PathBuf, enable_queue_pump: bool) -> MiniRuntimeConfig {
    MiniRuntimeConfig {
        data_root: root.clone(),
        ui_root: None,
        provider_mode: ProviderMode::FakeEcho,
        plugins_search_dir: None,
        auto_load_plugins: false,
        watch_declarative: false,
        enable_queue_pump,
    }
}

async fn wait_for_status(rt: &MiniRuntime, task_id: &str, want: TaskStatus) -> bool {
    for _ in 0..80 {
        if let Some(t) = rt.store.snapshot().tasks.get(task_id) {
            if t.status == want {
                return true;
            }
        }
        sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test]
async fn global_pause_restart_with_35_newer_completed_tasks_resumes_all_frozen_tasks() {
    let root = temp_root("global-restart");
    // 1. Boot first runtime with queue_pump disabled so we control exact pause timing.
    let rt1 = MiniRuntime::boot(cfg_for(&root, false)).await.expect("boot rt1");
    let t1 = rt1
        .create_task("in-flight-1".into(), "resume me 1".into(), Some("p1".into()), Some("p1:explicit".into()))
        .expect("t1");
    let t2 = rt1
        .create_task("in-flight-2".into(), "resume me 2".into(), Some("p2".into()), Some("p2:explicit".into()))
        .expect("t2");

    // Verify `create_task` writes `task.created` as journal entry #1 (legacy rollback compat).
    let j1 = rt1.read_task_journal(&t1.task_id);
    assert!(!j1.is_empty());
    assert_eq!(j1[0].kind, "task.created");
    assert_eq!(j1[1].kind, "task.queued");

    // 2. Global pause (`stop_all_reasoning`) stops active tasks & persists `inference-pause.json`.
    let stop_res = rt1.stop_all_reasoning("UI V2 emergency pause");
    assert_eq!(stop_res["ok"], true);
    let pause_on_disk = rt1.load_inference_pause_state();
    assert!(pause_on_disk.global_paused);
    assert!(pause_on_disk.global_frozen_task_ids.contains(&t1.task_id));
    assert!(pause_on_disk.global_frozen_task_ids.contains(&t2.task_id));
    assert_eq!(rt1.store.snapshot().tasks[&t1.task_id].status, TaskStatus::Stopped);
    assert_ne!(rt1.store.snapshot().tasks[&t1.task_id].stage, TaskStage::Closed);
    rt1.shutdown().await;

    // 3. Seed 35 newer completed tasks so frozen tasks would be evicted by `completed.take(30)` without protection!
    for i in 0..35 {
        let tid = format!("task-newer-done-{i:02}");
        let tdir = root.join("tasks").join(&tid);
        fs::create_dir_all(&tdir).expect("mkdir newer");
        let ts = format!("2027-12-31T00:00:{:02}Z", i % 60);
        let content = format!(
            "{{\"seq\":1,\"ts\":\"{ts}\",\"kind\":\"task.created\",\"data\":{{\"title\":\"done-{i}\",\"directive\":\"done\",\"status\":\"created\"}}}}\n\
             {{\"seq\":2,\"ts\":\"{ts}\",\"kind\":\"task.closed\",\"data\":{{\"outcome\":\"succeeded\"}}}}\n"
        );
        fs::write(tdir.join("journal.jsonl"), content).expect("write newer journal");
    }

    // 4. Cold hot-boot restart WITH `queue_pump` enabled.
    let rt2 = MiniRuntime::boot_deferred(cfg_for(&root, true)).expect("boot_deferred rt2");
    rt2.complete_deferred_boot(true).await.expect("hot boot rt2");
    let snap2 = rt2.store.snapshot();
    assert!(snap2.tasks.contains_key(&t1.task_id), "frozen t1 must NOT be evicted on hot boot");
    assert!(snap2.tasks.contains_key(&t2.task_id), "frozen t2 must NOT be evicted on hot boot");
    assert!(rt2.load_inference_pause_state().global_paused);

    // Ensure tasks remain paused while `globalPaused == true`.
    sleep(Duration::from_millis(250)).await;
    assert_eq!(rt2.store.snapshot().tasks[&t1.task_id].status, TaskStatus::Stopped);
    assert_eq!(rt2.store.snapshot().tasks[&t2.task_id].status, TaskStatus::Stopped);

    // 5. Call `resume_all_reasoning` and verify both tasks resume and execute to Succeeded!
    let res = rt2.resume_all_reasoning();
    assert_eq!(res["ok"], true);
    let after_pause = rt2.load_inference_pause_state();
    assert!(!after_pause.global_paused);
    assert!(after_pause.global_frozen_task_ids.is_empty());
    assert!(wait_for_status(&rt2, &t1.task_id, TaskStatus::Succeeded).await, "t1 must complete after resume_all");
    assert!(wait_for_status(&rt2, &t2.task_id, TaskStatus::Succeeded).await, "t2 must complete after resume_all");

    let frames = match rt2.sse.replay_since(0) {
        SseReplayOutcome::Replay { frames, .. } => frames,
        SseReplayOutcome::Gap(g) => panic!("unexpected gap: {g:?}"),
    };
    let kinds: Vec<String> = frames
        .iter()
        .filter_map(|f| serde_json::from_slice::<Value>(&f.json_bytes).ok())
        .filter_map(|v| v.get("kind").and_then(Value::as_str).map(ToOwned::to_owned))
        .collect();
    assert!(kinds.iter().any(|k| k == "runtime.pause_updated"));
    assert!(kinds.iter().any(|k| k == "runtime.resumed_all"));

    rt2.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn legacy_frozen_closed_stopped_task_resumes_via_hot_boot_and_resume_all() {
    let root = temp_root("legacy-frozen");
    let tid = "task-legacy-stopped-01";
    let tdir = root.join("tasks").join(tid);
    fs::create_dir_all(&tdir).expect("mkdir");
    let journal = "{\"seq\":1,\"ts\":\"2027-01-01T00:00:00Z\",\"kind\":\"task.created\",\"data\":{\"title\":\"legacy\",\"directive\":\"continue legacy\",\"projectId\":\"p1\",\"currentOwner\":\"p1:explicit\"}}\n\
                   {\"seq\":2,\"ts\":\"2027-01-01T00:01:00Z\",\"kind\":\"task.closed\",\"data\":{\"outcome\":\"stopped\"}}\n";
    fs::write(tdir.join("journal.jsonl"), journal).expect("write journal");
    fs::write(
        root.join("inference-pause.json"),
        serde_json::to_vec(&json!({
            "globalPaused": true,
            "globalFrozenTaskIds": [tid],
            "pausedProjects": {},
            "pausedAgents": {}
        }))
        .expect("json"),
    )
    .expect("write pause");

    let rt = MiniRuntime::boot_deferred(cfg_for(&root, true)).expect("boot_deferred");
    rt.complete_deferred_boot(true).await.expect("hot boot");
    assert!(rt.store.snapshot().tasks.contains_key(tid));
    let _ = rt.resume_all_reasoning();
    assert!(
        wait_for_status(&rt, tid, TaskStatus::Succeeded).await,
        "legacy Stopped+Closed task in globalFrozenTaskIds must resume"
    );
    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn project_and_agent_pause_resume_and_single_task_http_resume() {
    let root = temp_root("scoped-pause");
    let rt = MiniRuntime::boot(cfg_for(&root, true)).await.expect("boot");
    let app = build_app_router(Arc::clone(&rt));

    // Pause project p1 BEFORE creating task inside p1.
    let p_res = rt.pause_project("p1");
    assert_eq!(p_res["paused"], true);
    let tp = rt
        .create_task("proj-paused".into(), "run p1".into(), Some("p1".into()), Some("p1:explicit".into()))
        .expect("tp");
    sleep(Duration::from_millis(200)).await;
    assert_eq!(rt.store.snapshot().tasks[&tp.task_id].status, TaskStatus::Queued);

    let pr_res = rt.resume_project("p1");
    assert_eq!(pr_res["paused"], false);
    assert!(wait_for_status(&rt, &tp.task_id, TaskStatus::Succeeded).await);

    // Pause agent p2:worker, verify blocked, then resume agent.
    let a_res = rt.pause_agent("p2:worker");
    assert_eq!(a_res["paused"], true);
    let ta = rt
        .create_task("agent-paused".into(), "run p2".into(), Some("p2".into()), Some("p2:worker".into()))
        .expect("ta");
    sleep(Duration::from_millis(200)).await;
    assert_eq!(rt.store.snapshot().tasks[&ta.task_id].status, TaskStatus::Queued);

    let ar_res = rt.resume_agent("p2:worker");
    assert_eq!(ar_res["paused"], false);
    assert!(wait_for_status(&rt, &ta.task_id, TaskStatus::Succeeded).await);

    // Single-task HTTP resume on a cold Stopped task on disk.
    let cold_id = "task-cold-resume-01";
    let cdir = root.join("tasks").join(cold_id);
    fs::create_dir_all(&cdir).expect("mkdir cold");
    fs::write(
        cdir.join("journal.jsonl"),
        "{\"seq\":1,\"ts\":\"2027-01-01T00:00:00Z\",\"kind\":\"task.created\",\"data\":{\"title\":\"cold\",\"directive\":\"wake cold\",\"projectId\":\"p3\",\"currentOwner\":\"p3:explicit\"}}\n\
         {\"seq\":2,\"ts\":\"2027-01-01T00:01:00Z\",\"kind\":\"task.stopped\",\"data\":{\"reason\":\"manual\"}}\n",
    )
    .expect("write cold");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    let server = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            eprintln!("test server error: {err}");
        }
    });
    let resp = reqwest::Client::new()
        .post(format!("http://{addr}/api/op/task/{cold_id}"))
        .json(&json!({ "op": "resume" }))
        .send()
        .await
        .expect("post task resume");
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    assert!(
        wait_for_status(&rt, cold_id, TaskStatus::Succeeded).await,
        "cold task resumed via HTTP POST /api/op/task/{{id}} must complete"
    );
    server.abort();

    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn startup_gate_defer_persists_across_restart_and_allow_resumes_all() {
    let root = temp_root("startup-gate");
    let tid = "task-gated-01";
    let tdir = root.join("tasks").join(tid);
    fs::create_dir_all(&tdir).expect("mkdir");
    fs::write(
        tdir.join("journal.jsonl"),
        "{\"seq\":1,\"ts\":\"2027-01-01T00:00:00Z\",\"kind\":\"task.created\",\"data\":{\"title\":\"gated\",\"directive\":\"run after gate\",\"projectId\":\"p1\",\"currentOwner\":\"p1:explicit\"}}\n\
         {\"seq\":2,\"ts\":\"2027-01-01T00:01:00Z\",\"kind\":\"task.queued\",\"data\":{\"reason\":\"restart\"}}\n",
    )
    .expect("write gated");
    let gate_json = json!({
        "paused": true,
        "deferred": false,
        "recentRestarts": 3,
        "windowMinutes": 5,
        "pendingTaskIds": [tid],
        "pendingWakeHolders": [],
        "reason": "storm test",
        "triggeredAt": "2027-01-01T00:01:00Z"
    });
    fs::write(
        root.join("startup-inference-gate.json"),
        serde_json::to_vec(&gate_json).expect("json"),
    )
    .expect("write gate");

    let rt1 = MiniRuntime::boot_deferred(cfg_for(&root, true)).expect("boot1");
    rt1.complete_deferred_boot(true).await.expect("hot boot1");
    sleep(Duration::from_millis(200)).await;
    assert_eq!(rt1.store.snapshot().tasks[tid].status, TaskStatus::Queued);

    // Defer (`allowInference = false`) persists across restart.
    let deferred = rt1.resolve_startup_inference_gate(false);
    assert_eq!(deferred["gate"]["deferred"], true);
    assert_eq!(deferred["gate"]["paused"], false);
    rt1.shutdown().await;

    let rt2 = MiniRuntime::boot_deferred(cfg_for(&root, true)).expect("boot2");
    rt2.complete_deferred_boot(true).await.expect("hot boot2");
    let g2 = rt2.load_startup_gate_state();
    assert!(g2.deferred);
    assert!(g2.pending_task_ids.iter().any(|x| x == tid));

    // Allow (`allowInference = true`) clears gate and runs pending task!
    let allowed = rt2.resolve_startup_inference_gate(true);
    assert_eq!(allowed["allowInference"], true);
    assert!(!root.join("startup-inference-gate.json").exists());
    assert!(wait_for_status(&rt2, tid, TaskStatus::Succeeded).await);

    let _unused: BTreeMap<String, Value> = BTreeMap::new();
    rt2.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}
