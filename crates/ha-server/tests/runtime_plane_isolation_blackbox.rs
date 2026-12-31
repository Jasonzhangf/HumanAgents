use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use ha_server::auth::AllowAllPolicy;
use ha_server::build_router_with_options;
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

fn make_temp_dir(label: &str) -> std::path::PathBuf {
    let base = std::path::Path::new("/Volumes/extension/tmp/humanagent");
    std::fs::create_dir_all(base).expect("create test tmp base");
    let dir = base.join(format!("plane-iso-{label}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("create test dir");
    dir
}

fn build_named_runtime(name: &'static str, workers: usize, blocking: usize) -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .thread_name(name)
        .worker_threads(workers)
        .max_blocking_threads(blocking)
        .enable_all()
        .build()
        .expect("build named tokio runtime")
}

#[test]
fn control_plane_health_stays_responsive_when_inference_and_housekeeping_workers_are_blocked() {
    let dir = make_temp_dir("health-isolated");
    let control_rt = build_named_runtime("ha-control", 2, 4);
    let inference_rt = build_named_runtime("ha-inference", 2, 4);
    let housekeeping_rt = build_named_runtime("ha-housekeeping", 1, 2);

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let runtime = {
        let _enter = inference_rt.enter();
        KernelRuntime::new(cfg, true)
    };
    runtime.bind_inference_runtime(inference_rt.handle().clone());

    let app = build_router_with_options(Arc::clone(&runtime), None, Arc::new(AllowAllPolicy));
    let (addr_tx, addr_rx) = std::sync::mpsc::channel();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    control_rt.spawn(async move {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind control listener");
        let addr = listener.local_addr().expect("control local addr");
        addr_tx.send(addr).expect("send control addr");
        let res = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            drop(shutdown_rx.await);
        })
        .await;
        assert!(res.is_ok(), "axum control server failed: {res:?}");
    });

    let addr = addr_rx.recv_timeout(Duration::from_secs(5)).expect("control addr");

    // Block ALL async workers on both `ha-inference` (2) and `ha-housekeeping` (1).
    let entered_barrier = Arc::new(Barrier::new(4));
    let release_barrier = Arc::new(Barrier::new(4));
    for _ in 0..2 {
        let e = Arc::clone(&entered_barrier);
        let r = Arc::clone(&release_barrier);
        inference_rt.spawn(async move {
            e.wait();
            r.wait();
        });
    }
    {
        let e = Arc::clone(&entered_barrier);
        let r = Arc::clone(&release_barrier);
        housekeeping_rt.spawn(async move {
            e.wait();
            r.wait();
        });
    }
    // Wait until all 3 workers are actively parked inside the blocking barrier.
    entered_barrier.wait();

    // Control plane MUST still answer GET /api/health well under 1s.
    let started = Instant::now();
    let body: serde_json::Value = control_rt.block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(1))
            .build()
            .expect("reqwest client");
        let resp = client
            .get(format!("http://{addr}/api/health"))
            .send()
            .await
            .expect("health response while inference/housekeeping blocked");
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        resp.json().await.expect("health json")
    });
    let elapsed = started.elapsed();
    assert_eq!(body.get("ok").and_then(|v| v.as_bool()), Some(true));
    assert!(
        elapsed < Duration::from_secs(1),
        "expected /api/health < 1s while other planes blocked, got {elapsed:?}"
    );

    // Release barriers and shut down cleanly.
    release_barrier.wait();
    if shutdown_tx.send(()).is_err() {}
    housekeeping_rt.shutdown_timeout(Duration::from_secs(2));
    inference_rt.shutdown_timeout(Duration::from_secs(2));
    control_rt.shutdown_timeout(Duration::from_secs(2));
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn inference_runtime_handle_routes_work_off_control_plane() {
    let dir = make_temp_dir("handle-routing");
    let control_rt = build_named_runtime("ha-control", 1, 2);
    let inference_rt = build_named_runtime("ha-inference", 1, 2);

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let runtime = {
        let _enter = inference_rt.enter();
        KernelRuntime::new(cfg, true)
    };
    runtime.bind_inference_runtime(inference_rt.handle().clone());

    let rt_for_control = Arc::clone(&runtime);
    let (caller_name, spawned_name) = control_rt.block_on(async move {
        let control_task = tokio::spawn(async move {
            let caller = std::thread::current()
                .name()
                .unwrap_or("")
                .to_string();
            let handle = rt_for_control
                .inference_runtime_handle()
                .expect("bound inference runtime handle");
            let spawned = handle
                .spawn(async {
                    std::thread::current()
                        .name()
                        .unwrap_or("")
                        .to_string()
                })
                .await
                .expect("inference task join");
            (caller, spawned)
        });
        control_task.await.expect("control task join")
    });

    assert!(
        caller_name.starts_with("ha-control"),
        "expected caller on ha-control, got {caller_name}"
    );
    assert!(
        spawned_name.starts_with("ha-inference"),
        "expected spawned task on ha-inference, got {spawned_name}"
    );

    inference_rt.shutdown_timeout(Duration::from_secs(2));
    control_rt.shutdown_timeout(Duration::from_secs(2));
    drop(std::fs::remove_dir_all(&dir));
}
