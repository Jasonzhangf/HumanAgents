//! HTTP blackbox tests for `/api/query/hot_override/{status,telemetry}` and
//! `POST /api/op/hot_override/{id}`.

use ha_config::{install_builtin_skills, resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

async fn spawn_test_server() -> (String, Arc<KernelRuntime>, PathBuf, tokio::task::JoinHandle<()>) {
    let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir().join("humanagent")
    };
    std::fs::create_dir_all(&base).unwrap();
    let dir = base.join(format!("ha-hot-override-http-{}", uuid::Uuid::new_v4().simple()));
    let ui_dir = dir.join("ui");
    std::fs::create_dir_all(&ui_dir).unwrap();
    std::fs::write(ui_dir.join("index.html"), "<!doctype html>").unwrap();
    install_builtin_skills(&dir);

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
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
    (format!("http://{addr}"), rt, dir, handle)
}

#[tokio::test]
async fn hot_override_http_lifecycle_and_telemetry_endpoints() {
    let (base, _rt, dir, srv) = spawn_test_server().await;
    let client = reqwest::Client::new();

    // 1. GET /api/query/hot_override/status includes default watched web-search.
    let st: Value = client
        .get(format!("{base}/api/query/hot_override/status"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(st["ok"], true);
    assert!(st["watchedTargets"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == "web-search"));

    // 2. POST /api/op/hot_override/web-search activates a tested skill hot override.
    let act: Value = client
        .post(format!("{base}/api/op/hot_override/web-search"))
        .json(&json!({
            "op": "manage",
            "action": "stage_and_activate",
            "kind": "skill",
            "id": "web-search",
            "content": "---\ndescription: http hot override\n---\n# HTTP Hot\n",
            "tests": {
                "check.sh": "#!/bin/sh\ngrep -q 'http hot override' \"$HA_OVERRIDE_DIR/SKILL.md\"\n"
            },
            "reason": "verify HTTP manage endpoint"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(act["ok"], true);
    assert_eq!(act["entry"]["activeVersion"], "v0001");

    // 3. GET /api/query/hot_override/telemetry returns watched audit.
    let tel: Value = client
        .get(format!("{base}/api/query/hot_override/telemetry?action=audit_watched&sinceHours=24"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tel["ok"], true);
    assert!(tel["verdicts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["id"] == "web-search" && v["activeVersion"] == "v0001"));

    // 4. Disable reverts cleanly to builtin.
    let dis: Value = client
        .post(format!("{base}/api/op/hot_override/web-search"))
        .json(&json!({
            "op": "manage",
            "action": "disable",
            "kind": "skill",
            "id": "web-search",
            "reason": "cleanup"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dis["ok"], true);
    assert_eq!(dis["entry"]["enabled"], false);

    srv.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
