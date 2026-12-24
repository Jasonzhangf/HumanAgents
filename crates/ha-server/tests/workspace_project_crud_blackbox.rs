//! Public HTTP blackbox tests for V2 workspace/project rename and force delete.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use serde_json::{json, Value};
use std::fs;
use std::sync::Arc;

async fn spawn_test_server() -> (String, Arc<KernelRuntime>, std::path::PathBuf, tokio::task::JoinHandle<()>) {
    let dir = std::env::temp_dir().join(format!("ha-ws-crud-{}", uuid::Uuid::new_v4().simple()));
    let ui_dir = dir.join("ui");
    fs::create_dir_all(&ui_dir).unwrap();
    fs::write(ui_dir.join("index.html"), "<!doctype html><title>HumanAgent</title>").unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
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
        if let Err(err) = axum::serve(listener, app).await {
            eprintln!("test server error: {err}");
        }
    });
    (format!("http://{addr}"), rt, dir, handle)
}

#[tokio::test]
async fn http_project_update_rename_and_force_delete_with_live_task() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();
    let ws_dir = dir.join("workspace");
    fs::create_dir_all(&ws_dir).unwrap();
    let created: Value = client
        .post(format!("{base}/api/op/workspace/new"))
        .json(&json!({"op": "create", "name": "Crud WS", "cwd": ws_dir.display().to_string()}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ws_id = created["workspace"]["id"].as_str().unwrap().to_string();
    let proj_id = created["workspace"]["projects"][0]["id"].as_str().unwrap().to_string();

    let renamed: Value = client
        .post(format!("{base}/api/op/project/{proj_id}"))
        .json(&json!({"op": "update", "name": "Renamed Project"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(renamed["project"]["name"], "Renamed Project", "{renamed}");
    assert_eq!(renamed["project"]["nameLocked"], true, "{renamed}");

    let seeded = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "live task blocks delete".into(),
                directive: "stay alive".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(format!("{proj_id}:explicit")),
                agent_key: Some(format!("{proj_id}:explicit")),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let task_id = seeded.snapshot.task_id.clone();

    let deleted = client
        .post(format!("{base}/api/op/project/{proj_id}"))
        .json(&json!({"op": "delete", "force": true}))
        .send()
        .await
        .unwrap();
    let status = deleted.status();
    let body: Value = deleted.json().await.unwrap();
    assert!(status.is_success(), "project force delete must succeed: {status} {body}");
    assert_eq!(body["deleted"], true, "{body}");

    let workspaces: Value = client.get(format!("{base}/api/workspaces")).send().await.unwrap().json().await.unwrap();
    let still_there = workspaces["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["id"].as_str() == Some(ws_id.as_str()))
        .flat_map(|w| w["projects"].as_array().cloned().unwrap_or_default())
        .any(|p| p["id"].as_str() == Some(proj_id.as_str()));
    assert!(!still_there, "deleted project must disappear from /api/workspaces");
    let task = rt.get_task(&task_id).expect("task kept in runtime");
    assert!(task.snapshot.status.is_terminal(), "force delete must stop live task, got {:?}", task.snapshot.status);

    handle.abort();
    if let Err(err) = fs::remove_dir_all(&dir) {
        eprintln!("test cleanup failed: {err}");
    }
}
