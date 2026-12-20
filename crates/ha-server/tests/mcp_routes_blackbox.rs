//! HTTP blackbox tests for `/api/mcp/*` routes (`BUG-2026-1220-MCP-KV-CACHE-SUPPORT`).

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

async fn spawn_test_server() -> (String, PathBuf, tokio::task::JoinHandle<()>) {
    let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir().join("humanagent-tests")
    };
    let dir = base.join(format!("ha-mcp-http-bb-{}", uuid::Uuid::new_v4().simple()));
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
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), dir, handle)
}

#[tokio::test]
async fn mcp_http_crud_redacts_secrets_and_probes_stdio_server() {
    let (base, dir, srv) = spawn_test_server().await;
    let script_path = dir.join("probe_mcp.py");
    std::fs::write(
        &script_path,
        r#"
import sys, json
for line in sys.stdin:
    m = json.loads(line)
    if m.get("method") == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":m["id"],"result":{"protocolVersion":"2024-11-05","capabilities":{},"serverInfo":{"name":"p","version":"1"}}}), flush=True)
    elif m.get("method") == "tools/list":
        print(json.dumps({"jsonrpc":"2.0","id":m["id"],"result":{"tools":[{"name":"ping","description":"ok","inputSchema":{"type":"object"}}]}}), flush=True)
"#,
    )
    .unwrap();

    let client = reqwest::Client::new();

    // 1. PUT server with secret env value.
    let put_resp = client
        .put(format!("{base}/api/mcp/servers/demo"))
        .json(&json!({
            "transport": "stdio",
            "command": "python3",
            "args": [script_path.to_string_lossy()],
            "env": { "API_KEY": "super-secret-value-xyz" },
            "description": "Probe demo"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_resp.status(), 200);
    let put_body = put_resp.text().await.unwrap();
    assert!(!put_body.contains("super-secret-value-xyz"));

    // 2. GET /api/mcp/servers redacts secret value and exposes envKeys only.
    let get_resp = client
        .get(format!("{base}/api/mcp/servers"))
        .send()
        .await
        .unwrap();
    assert_eq!(get_resp.status(), 200);
    let get_body = get_resp.text().await.unwrap();
    assert!(!get_body.contains("super-secret-value-xyz"));
    let get_json: Value = serde_json::from_str(&get_body).unwrap();
    let srv_row = &get_json["servers"][0];
    assert_eq!(srv_row["name"], "demo");
    assert_eq!(srv_row["envKeys"], json!(["API_KEY"]));

    // 3. POST probe connects lazily and returns canonical tools.
    let probe_resp = client
        .post(format!("{base}/api/mcp/servers/demo/probe"))
        .send()
        .await
        .unwrap();
    assert_eq!(probe_resp.status(), 200);
    let probe_json: Value = probe_resp.json().await.unwrap();
    assert_eq!(probe_json["ok"], true);
    assert_eq!(probe_json["status"]["connected"], true);
    assert_eq!(probe_json["tools"][0]["name"], "ping");

    // 4. GET external-candidates succeeds cleanly.
    let ext_resp = client
        .get(format!("{base}/api/mcp/external-candidates"))
        .send()
        .await
        .unwrap();
    assert_eq!(ext_resp.status(), 200);

    // 5. DELETE removes server cleanly.
    let del_resp = client
        .delete(format!("{base}/api/mcp/servers/demo"))
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), 200);
    let del_json: Value = del_resp.json().await.unwrap();
    assert_eq!(del_json["removed"], true);

    srv.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
