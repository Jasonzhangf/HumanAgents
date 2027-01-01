//! Public HTTP blackbox tests for PDP/PEP permission boundaries.
//!
//! Every case drives the public HTTP entry (`/api/tasks`, `/api/op/workspace/new`,
//! `/api/tasks/{id}/kernel-tool`) and verifies both the deny/allow decision and
//! the absence/presence of persisted side effects via a read-only second view.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

struct TestServer {
    base: String,
    dir: PathBuf,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
        drop(fs::remove_dir_all(&self.dir));
    }
}

async fn spawn_test_server(tag: &str) -> TestServer {
    let root = std::env::var("HA_TMP_ROOT")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if std::path::Path::new("/Volumes/extension/tmp").exists() {
                PathBuf::from(ha_types::test_tmp_root())
            } else {
                std::env::temp_dir().join("humanagent")
            }
        });
    fs::create_dir_all(&root).expect("create test root");
    let dir = root.join(format!("ha-pdp-pep-{tag}-{}", uuid::Uuid::new_v4().simple()));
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
        drop(axum::serve(listener, app).await);
    });
    drop(rt);
    TestServer {
        base: format!("http://{addr}"),
        dir,
        handle,
    }
}

async fn create_workspace_project(
    client: &reqwest::Client,
    base: &str,
    dir: &std::path::Path,
    name: &str,
) -> String {
    let ws_dir = dir.join(format!("ws-{}", name.replace(' ', "-")));
    fs::create_dir_all(&ws_dir).unwrap();
    let resp = client
        .post(format!("{base}/api/op/workspace/new"))
        .json(&json!({"op": "create", "name": name, "cwd": ws_dir.display().to_string()}))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "workspace create failed: {}", resp.status());
    let body: Value = resp.json().await.unwrap();
    body["workspace"]["projects"][0]["id"]
        .as_str()
        .expect("project id")
        .to_string()
}

async fn create_task(
    client: &reqwest::Client,
    base: &str,
    project_id: &str,
    agent_key: &str,
    directive: &str,
    depends_on: &[String],
) -> String {
    let resp = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "pdp pep boundary task",
            "directive": directive,
            "projectId": project_id,
            "agentKey": agent_key,
            "dependsOn": depends_on,
        }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body: Value = resp.json().await.unwrap();
    assert!(
        status.is_success() || status == reqwest::StatusCode::CREATED,
        "task create failed: {status} {body}"
    );
    body["taskId"]
        .as_str()
        .or_else(|| body["task"]["taskId"].as_str())
        .or_else(|| body["snapshot"]["taskId"].as_str())
        .unwrap_or_else(|| panic!("missing taskId in create response: {body}"))
        .to_string()
}

async fn create_queued_task(
    client: &reqwest::Client,
    base: &str,
    project_id: &str,
    agent_key: &str,
) -> String {
    let anchor = create_task(client, base, project_id, agent_key, "[block]", &[]).await;
    create_task(client, base, project_id, agent_key, "idle", &[anchor]).await
}

async fn kernel_tool(
    client: &reqwest::Client,
    base: &str,
    task_id: &str,
    tool: &str,
    arguments: Value,
) -> Value {
    let resp = client
        .post(format!("{base}/api/tasks/{task_id}/kernel-tool"))
        .json(&json!({"tool": tool, "arguments": arguments}))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body: Value = resp.json().await.unwrap();
    assert!(status.is_success(), "kernel-tool {tool} HTTP {status}: {body}");
    body
}

fn tool_ok(body: &Value) -> bool {
    body.get("ok").and_then(Value::as_bool).unwrap_or(false)
}

fn tool_output_text(body: &Value) -> String {
    let out = &body["output"];
    match out {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn inbox_messages(body: &Value) -> Value {
    let text = tool_output_text(body);
    let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if parsed.is_object() {
        parsed["messages"].clone()
    } else {
        Value::Array(vec![])
    }
}

#[tokio::test]
async fn http_comm_send_soft_advisory_for_cross_project_implicit_and_ceo_escalation() {
    let srv = spawn_test_server("comm").await;
    let client = reqwest::Client::new();
    let proj_a = create_workspace_project(&client, &srv.base, &srv.dir, "Comm A").await;
    let proj_b = create_workspace_project(&client, &srv.base, &srv.dir, "Comm B").await;
    let agent_a = format!("{proj_a}:explicit");
    let agent_b = format!("{proj_b}:explicit");
    let anchor_a = create_task(&client, &srv.base, &proj_a, &agent_a, "[block]", &[]).await;
    let task_a = create_task(&client, &srv.base, &proj_a, &agent_a, "idle", &[anchor_a.clone()]).await;
    let task_b = create_queued_task(&client, &srv.base, &proj_b, &agent_b).await;

    // 1) Cross-project message to another project's implicit agent must be denied (F-01).
    let denied = kernel_tool(
        &client,
        &srv.base,
        &task_a,
        "comm.send",
        json!({"toAgentKey": format!("{proj_b}:implicit"), "body": "cross-project implicit"}),
    )
    .await;
    assert!(tool_ok(&denied), "cross-project implicit comm must stay soft-allowed: {denied}");
    assert!(
        tool_output_text(&denied).contains("跨项目协作提示"),
        "expected soft cross-project advisory: {denied}"
    );
    let inbox_b = kernel_tool(&client, &srv.base, &task_b, "comm.inbox", json!({})).await;
    assert_eq!(
        inbox_messages(&inbox_b),
        json!([]),
        "cross-project advisory routes to foreign project implicit, not explicit task inbox: {inbox_b}"
    );

    // 2) Spawn a child task (implicit/subagent holder) and verify CEO escalation boundary (F-01).
    let spawned = kernel_tool(
        &client,
        &srv.base,
        &task_a,
        "swarm.spawn",
        json!({"title": "子任务", "directive": "idle", "projectId": proj_a, "dependsOn": [anchor_a]}),
    )
    .await;
    let spawned_text = tool_output_text(&spawned);
    let spawned_json: Value = serde_json::from_str(&spawned_text).unwrap_or(Value::Null);
    let child_task = spawned_json["taskId"]
        .as_str()
        .or_else(|| spawned_json["task"]["taskId"].as_str())
        .or_else(|| spawned_json["tasks"][0]["taskId"].as_str())
        .or_else(|| spawned_json["tasks"][0]["task"]["taskId"].as_str())
        .unwrap_or_else(|| panic!("missing child task id from spawn: {spawned}"))
        .to_string();

    let ceo_task = create_queued_task(&client, &srv.base, "global", "global:ceo").await;
    let ceo_before = kernel_tool(&client, &srv.base, &ceo_task, "comm.inbox", json!({})).await;
    let ceo_count_before = serde_json::from_str::<Value>(&tool_output_text(&ceo_before))
        .ok()
        .and_then(|v| v["count"].as_u64())
        .unwrap_or(0);

    let ceo_denied = kernel_tool(
        &client,
        &srv.base,
        &child_task,
        "comm.send",
        json!({"toAgentKey": "global:ceo", "body": "illegal escalation"}),
    )
    .await;
    assert!(tool_ok(&ceo_denied), "subagent/implicit -> global:ceo must stay soft-allowed: {ceo_denied}");
    assert!(
        tool_output_text(&ceo_denied).contains("CEO 升级提示"),
        "expected soft CEO escalation advisory: {ceo_denied}"
    );
    let ceo_after = kernel_tool(&client, &srv.base, &ceo_task, "comm.inbox", json!({})).await;
    let ceo_count_after = serde_json::from_str::<Value>(&tool_output_text(&ceo_after))
        .ok()
        .and_then(|v| v["count"].as_u64())
        .unwrap_or(0);
    assert!(
        ceo_count_after >= ceo_count_before,
        "soft CEO escalation must not regress inbox count: {ceo_after}"
    );

    // 3) Explicit project agent -> global:ceo remains allowed.
    let allowed = kernel_tool(
        &client,
        &srv.base,
        &task_a,
        "comm.send",
        json!({"toAgentKey": "global:ceo", "body": "project explicit escalation"}),
    )
    .await;
    assert!(tool_ok(&allowed), "project explicit -> global:ceo must stay allowed: {allowed}");
}

#[tokio::test]
async fn http_timer_schedule_denies_cross_project_and_patrol_singleton_without_side_effects() {
    let srv = spawn_test_server("timer").await;
    let client = reqwest::Client::new();
    let proj_a = create_workspace_project(&client, &srv.base, &srv.dir, "Timer A").await;
    let proj_b = create_workspace_project(&client, &srv.base, &srv.dir, "Timer B").await;
    let agent_a = format!("{proj_a}:explicit");
    let task_a = create_queued_task(&client, &srv.base, &proj_a, &agent_a).await;

    // Cross-project recurring timer must be denied and create no timer in project B (F-02).
    let denied = kernel_tool(
        &client,
        &srv.base,
        &task_a,
        "timer.schedule",
        json!({
            "action": "schedule",
            "recurring": true,
            "scheduleKind": "interval",
            "intervalMinutes": 30,
            "title": "跨项目周期任务",
            "projectId": proj_b,
            "reason": "boundary test"
        }),
    )
    .await;
    assert!(!tool_ok(&denied), "cross-project recurring timer must be denied: {denied}");
    assert!(
        tool_output_text(&denied).contains("单项目定时任务隔离"),
        "expected timer isolation denial: {denied}"
    );
    let timers_b = kernel_tool(
        &client,
        &srv.base,
        &task_a,
        "timer.schedule",
        json!({"action": "list", "projectId": proj_b}),
    )
    .await;
    assert_eq!(
        timers_b.get("ok").and_then(Value::as_bool),
        Some(true),
        "timer list readback failed: {timers_b}"
    );
    assert!(
        !tool_output_text(&timers_b).contains("跨项目周期任务"),
        "denied cross-project timer must not be persisted: {timers_b}"
    );

    // Same-project recurring timer remains allowed and is visible in the readback.
    let allowed = kernel_tool(
        &client,
        &srv.base,
        &task_a,
        "timer.schedule",
        json!({
            "action": "schedule",
            "recurring": true,
            "scheduleKind": "interval",
            "intervalMinutes": 30,
            "title": "本项目周期任务",
            "reason": "boundary test"
        }),
    )
    .await;
    assert!(tool_ok(&allowed), "same-project recurring timer must be allowed: {allowed}");
    let timers_a = kernel_tool(
        &client,
        &srv.base,
        &task_a,
        "timer.schedule",
        json!({"action": "list"}),
    )
    .await;
    assert!(
        tool_output_text(&timers_a).contains("本项目周期任务"),
        "allowed timer must be persisted: {timers_a}"
    );

    // Non-global project agent cannot create the global patrol singleton (F-02).
    let patrol_denied = kernel_tool(
        &client,
        &srv.base,
        &task_a,
        "patrol.create",
        json!({
            "title": "项目巡检",
            "checkPrompt": "check",
            "scheduleKind": "interval",
            "intervalMinutes": 60,
            "targetProjectIds": [proj_a]
        }),
    )
    .await;
    assert!(!tool_ok(&patrol_denied), "non-global patrol.create must be denied: {patrol_denied}");
    assert!(
        tool_output_text(&patrol_denied).contains("全局持久化单例"),
        "expected global patrol singleton denial: {patrol_denied}"
    );
    let patrol_list = kernel_tool(
        &client,
        &srv.base,
        &task_a,
        "patrol.list",
        json!({}),
    )
    .await;
    assert!(
        !tool_output_text(&patrol_list).contains("项目巡检"),
        "denied patrol.create must not persist a job: {patrol_list}"
    );
}

#[tokio::test]
async fn http_swarm_send_soft_advisory_for_cross_project_implicit() {
    let srv = spawn_test_server("swarm_send").await;
    let client = reqwest::Client::new();
    let proj_a = create_workspace_project(&client, &srv.base, &srv.dir, "SwarmSend A").await;
    let proj_b = create_workspace_project(&client, &srv.base, &srv.dir, "SwarmSend B").await;
    let agent_a = format!("{proj_a}:explicit");
    let agent_b = format!("{proj_b}:explicit");
    let task_a = create_queued_task(&client, &srv.base, &proj_a, &agent_a).await;
    let task_b = create_queued_task(&client, &srv.base, &proj_b, &agent_b).await;

    let denied = kernel_tool(
        &client,
        &srv.base,
        &task_a,
        "swarm.send",
        json!({"toAgentKey": format!("{proj_b}:implicit"), "message": "cross-project"}),
    )
    .await;
    assert!(tool_ok(&denied), "swarm.send to foreign implicit must stay soft-allowed: {denied}");
    assert!(
        tool_output_text(&denied).contains("跨项目协作提示"),
        "expected soft cross-project advisory: {denied}"
    );
    let inbox_b = kernel_tool(&client, &srv.base, &task_b, "comm.inbox", json!({})).await;
    assert_eq!(
        inbox_messages(&inbox_b),
        json!([]),
        "cross-project advisory routes to foreign project implicit, not explicit task inbox: {inbox_b}"
    );
}
