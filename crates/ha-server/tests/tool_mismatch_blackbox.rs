//! Public HTTP blackbox tests for tool-mismatch redirects (`mcp.call`, `remote.exec`)
//! and `swarmSlots` visibility in `swarm.spawn` / `swarm.list`.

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
                PathBuf::from("/Volumes/extension/tmp/humanagent")
            } else {
                std::env::temp_dir().join("humanagent")
            }
        });
    fs::create_dir_all(&root).expect("create test root");
    let dir = root.join(format!("ha-mismatch-{tag}-{}", uuid::Uuid::new_v4().simple()));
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
            "title": "tool mismatch task",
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
        .unwrap_or_else(|| panic!("missing taskId: {body}"))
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
    args: Value,
) -> Value {
    let resp = client
        .post(format!("{base}/api/tasks/{task_id}/kernel-tool"))
        .json(&json!({"tool": tool, "arguments": args}))
        .send()
        .await
        .unwrap();
    resp.json().await.unwrap()
}

fn tool_output_text(res: &Value) -> String {
    res["output"]
        .as_str()
        .or_else(|| res["error"].as_str())
        .unwrap_or("")
        .to_string()
}

#[tokio::test]
async fn mcp_builtin_namespace_remote_local_path_and_swarm_slots() {
    let srv = spawn_test_server("redirects").await;
    let client = reqwest::Client::new();
    let proj = create_workspace_project(&client, &srv.base, &srv.dir, "MismatchProj").await;
    let explicit_task = create_queued_task(&client, &srv.base, &proj, &format!("{proj}:explicit")).await;

    // 1. mcp.call on built-in `swarm` returns HA-ERR-INPUT-002 with native redirect (not HA-ERR-PERM-001).
    let mcp_res = kernel_tool(
        &client,
        &srv.base,
        &explicit_task,
        "mcp.call",
        json!({"server": "swarm", "tool": "read", "arguments": {}}),
    )
    .await;
    let mcp_out = tool_output_text(&mcp_res);
    assert_eq!(mcp_res["ok"].as_bool(), Some(false));
    assert!(mcp_out.contains("HA-ERR-INPUT-002"), "expected HA-ERR-INPUT-002, got: {mcp_out}");
    assert!(mcp_out.contains("swarm.op(action=\"read\""), "expected native swarm.op hint, got: {mcp_out}");
    assert!(!mcp_out.contains("HA-ERR-PERM-001"), "must not misreport as perm denied: {mcp_out}");

    // 2. mcp.list_tools on built-in `ledger` also redirects.
    let mcp_list = kernel_tool(
        &client,
        &srv.base,
        &explicit_task,
        "mcp.list_tools",
        json!({"server": "ledger"}),
    )
    .await;
    let mcp_list_out = tool_output_text(&mcp_list);
    assert_eq!(mcp_list["ok"].as_bool(), Some(false));
    assert!(mcp_list_out.contains("HA-ERR-INPUT-002"), "expected HA-ERR-INPUT-002, got: {mcp_list_out}");
    assert!(mcp_list_out.contains("ledger.op"), "expected native ledger hint, got: {mcp_list_out}");

    // 3. remote.exec with local directory path fails fast with HA-ERR-INPUT-002.
    let remote_res = kernel_tool(
        &client,
        &srv.base,
        &explicit_task,
        "remote.exec",
        json!({"device": "/Volumes/extension/playground/repo", "command": "git status"}),
    )
    .await;
    let remote_out = tool_output_text(&remote_res);
    assert_eq!(remote_res["ok"].as_bool(), Some(false));
    assert!(remote_out.contains("HA-ERR-INPUT-002"), "expected HA-ERR-INPUT-002, got: {remote_out}");
    assert!(remote_out.contains("exec.op"), "expected local exec.op hint, got: {remote_out}");

    // 4. swarm.spawn and swarm.list include swarmSlots observability fields.
    let spawn_res = kernel_tool(
        &client,
        &srv.base,
        &explicit_task,
        "swarm.spawn",
        json!({"title": "slot check", "directive": "noop", "role": "worker", "projectId": proj}),
    )
    .await;
    let spawn_out = tool_output_text(&spawn_res);
    let spawn_json: Value = serde_json::from_str(&spawn_out).unwrap_or(Value::Null);
    assert!(
        spawn_json["swarmSlots"]["activeWorkers"].is_u64()
            && spawn_json["swarmSlots"]["maxParallelFanout"].is_u64()
            && spawn_json["swarmSlots"]["remainingSlots"].is_u64(),
        "swarm.spawn missing swarmSlots: {spawn_res}"
    );

    let list_res = kernel_tool(
        &client,
        &srv.base,
        &explicit_task,
        "swarm.list",
        json!({"onlySubagents": true, "includeTickets": false}),
    )
    .await;
    let list_out = tool_output_text(&list_res);
    let list_json: Value = serde_json::from_str(&list_out).unwrap_or(Value::Null);
    assert!(
        list_json["swarmSlots"]["activeWorkers"].is_u64()
            && list_json["swarmSlots"]["maxParallelFanout"].is_u64()
            && list_json["swarmSlots"]["remainingSlots"].is_u64(),
        "swarm.list missing swarmSlots: {list_res}"
    );
}
