use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

async fn spawn_test_server() -> (String, Arc<KernelRuntime>, PathBuf, tokio::task::JoinHandle<()>) {
    let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir().join("humanagent")
    };
    std::fs::create_dir_all(&base).unwrap();
    let dir = base.join(format!("ha-tm-mode-http-{}", uuid::Uuid::new_v4().simple()));
    let ui_dir = dir.join("ui");
    std::fs::create_dir_all(&ui_dir).unwrap();
    std::fs::write(ui_dir.join("index.html"), "<!doctype html>").unwrap();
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
        if let Err(err) = axum::serve(listener, app).await {
            eprintln!("test server exited: {err}");
        }
    });
    (format!("http://{addr}"), rt, dir, handle)
}

#[tokio::test]
async fn chat_agent_mode_creates_tech_master_mode_root_task_and_rejects_invalid_values() {
    let (base, rt, dir, srv) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let res = client
        .post(format!("{base}/api/chat"))
        .json(&serde_json::json!({
            "agentKey": "global:ceo",
            "text": "从第一性原理排查这个架构问题",
            "agentMode": "tech_master",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), reqwest::StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    let tid = body["task"]["snapshot"]["taskId"]
        .as_str()
        .or_else(|| body["task"]["taskId"].as_str())
        .expect("created taskId")
        .to_string();
    let snap = rt.get_task(&tid).expect("task").snapshot;
    assert_eq!(snap.interactive_mode, Some(ha_types::InteractiveMode::TechMaster));
    assert_eq!(snap.subagent_role, None);
    assert_eq!(snap.policy_subagent_role(), Some(ha_types::SubagentRole::TechMaster));
    assert_eq!(snap.agent_key.as_deref(), Some("global:ceo"));

    let bad = client
        .post(format!("{base}/api/chat"))
        .json(&serde_json::json!({
            "agentKey": "global:ceo",
            "text": "invalid mode",
            "agentMode": "super_hacker",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), reqwest::StatusCode::BAD_REQUEST);

    let non_interactive = client
        .post(format!("{base}/api/chat"))
        .json(&serde_json::json!({
            "agentKey": "global:implicit",
            "text": "not allowed",
            "agentMode": "tech_master",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(non_interactive.status(), reqwest::StatusCode::BAD_REQUEST);

    srv.abort();
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("cleanup test dir");
    }
}
