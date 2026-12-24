use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use serde_json::{json, Value};
use std::fs;
use std::sync::Arc;

async fn spawn_test_server() -> (String, Arc<KernelRuntime>, std::path::PathBuf, tokio::task::JoinHandle<()>) {
    let dir = std::env::temp_dir().join(format!("ha-bug-vis-blackbox-{}", uuid::Uuid::new_v4().simple()));
    let ui_dir = dir.join("ui");
    fs::create_dir_all(&ui_dir).unwrap();
    fs::write(ui_dir.join("index.html"), "<!doctype html><title>HumanAgent</title>").unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let app = ha_server::build_router_with_options(Arc::clone(&rt), Some(ui_dir), Arc::new(ha_server::auth::AllowAllPolicy));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("test server stops unexpectedly");
    });
    (format!("http://{addr}"), rt, dir, handle)
}

fn chat_has_dispatch_message(rt: &KernelRuntime, agent_key: &str, needle: &str) -> bool {
    rt.read_chat_history(Some(agent_key)).iter().any(|entry| {
        entry.data.get("role").and_then(Value::as_str) == Some("user")
            && entry
                .data
                .get("content")
                .and_then(Value::as_str)
                .is_some_and(|text| text.contains("[来自 Bug 中心]") && text.contains(needle))
    })
}

#[tokio::test]
async fn blackbox_bug_dispatch_to_explicit_is_visible_in_interaction_chat() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let workspace = rt.create_workspace_with_machine("Bug Dispatch Visibility", &dir.display().to_string(), None, None);
    let project = workspace.projects[0].id.clone();
    rt.pause_project(&project).await;
    let client = reqwest::Client::new();

    let created: Value = client
        .post(format!("{base}/api/op/bug/new"))
        .json(&json!({
            "op": "create",
            "projectId": project,
            "kind": "bug",
            "title": "Dispatch must be visible",
            "description": "User sees the request delivered to the interaction agent",
            "severity": "P0"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bug_id = created["bug"]["bugId"].as_str().unwrap().to_string();
    let dispatched: Value = client
        .post(format!("{base}/api/op/bug/{bug_id}"))
        .json(&json!({"op": "dispatch_ticket"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dispatched["dispatchedCount"], 1, "{dispatched}");
    let explicit = format!("{project}:explicit");
    assert!(
        chat_has_dispatch_message(&rt, &explicit, &bug_id),
        "dispatch to interaction agent must leave a visible `[来自 Bug 中心]` message in explicit chat history"
    );

    handle.abort();
    handle.await.expect_err("server aborted");
    drop(rt);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn blackbox_auto_dispatch_starts_p0_and_delivers_visible_batch_to_explicit() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let workspace = rt.create_workspace_with_machine("Auto Dispatch Visibility", &dir.join("auto").display().to_string(), None, None);
    let project = workspace.projects[0].id.clone();
    let client = reqwest::Client::new();

    let updated: Value = client
        .post(format!("{base}/api/op/project/{project}"))
        .json(&json!({
            "op": "update",
            "autoDispatchBugsEnabled": true,
            "autoDispatchIdleThreshold": 1,
            "autoDispatchCooldownSecs": 0
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(updated["ok"], true, "{updated}");
    assert_eq!(updated["project"]["autoDispatchBugsEnabled"], true, "{updated}");

    let mut bug_ids = Vec::new();
    for (severity, title) in [("P2", "Lower priority first"), ("P0", "Top priority must start")] {
        let created: Value = client
            .post(format!("{base}/api/op/bug/new"))
            .json(&json!({
                "op": "create",
                "projectId": project,
                "kind": "bug",
                "title": title,
                "description": "auto dispatch priority probe",
                "severity": severity
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        bug_ids.push(created["bug"]["bugId"].as_str().unwrap().to_string());
    }
    let p2_id = bug_ids[0].clone();
    let p0_id = bug_ids[1].clone();

    let evaluation = rt.evaluate_project_automations();
    let dispatched = evaluation["bugsDispatched"]
        .as_array()
        .and_then(|items| items.iter().find(|it| it["projectId"].as_str() == Some(project.as_str())))
        .unwrap_or_else(|| panic!("project must auto-dispatch when below threshold: {evaluation}"));
    assert_eq!(
        dispatched["bugIds"][0].as_str(),
        Some(p0_id.as_str()),
        "auto dispatch must start from P0: {evaluation}"
    );

    let explicit = format!("{project}:explicit");
    assert!(
        chat_has_dispatch_message(&rt, &explicit, &p0_id),
        "auto dispatch delivered to the interaction agent must be visible in explicit chat history: {evaluation}"
    );
    assert_eq!(rt.get_bug(&p0_id).unwrap().status, ha_types::BugStatus::InProgress);
    assert_eq!(rt.get_bug(&p2_id).unwrap().status, ha_types::BugStatus::Open);

    handle.abort();
    handle.await.expect_err("server aborted");
    drop(rt);
    fs::remove_dir_all(dir).unwrap();
}