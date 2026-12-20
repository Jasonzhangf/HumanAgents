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

    // 4. Default drop-in folder scan + selective 1-click import (redacting secrets).
    let dropin_dir = dir.join("mcp.d");
    std::fs::create_dir_all(&dropin_dir).unwrap();
    std::fs::write(
        dropin_dir.join("dropin.json"),
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "dropin-alpha": {
                    "command": "python3",
                    "args": [script_path.to_string_lossy()],
                    "description": "Drop-in alpha",
                    "env": { "DROPIN_SECRET": "top-secret-dropin-val" }
                },
                "dropin-skip": {
                    "command": "python3",
                    "args": ["-V"],
                    "description": "Should not be imported"
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let ext_resp = client
        .get(format!("{base}/api/mcp/external-candidates"))
        .send()
        .await
        .unwrap();
    assert_eq!(ext_resp.status(), 200);
    let ext_body = ext_resp.text().await.unwrap();
    assert!(!ext_body.contains("top-secret-dropin-val"));
    let ext_json: Value = serde_json::from_str(&ext_body).unwrap();
    let sources = ext_json["sources"].as_array().expect("sources array");
    assert!(sources.iter().any(|s| s["kind"] == "humanagent_dir" && s["count"].as_u64().unwrap_or(0) >= 2));
    let candidates = ext_json["candidates"].as_array().expect("candidates array");
    assert!(candidates.iter().any(|c| c["sourceKind"] == "humanagent_dir" && c["name"] == "dropin-alpha"));

    let import_resp = client
        .post(format!("{base}/api/mcp/import"))
        .json(&json!({
            "sourceKind": "humanagent_dir",
            "name": "dropin-alpha"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(import_resp.status(), 200);
    let import_body = import_resp.text().await.unwrap();
    assert!(!import_body.contains("top-secret-dropin-val"));

    let after_import: Value = client
        .get(format!("{base}/api/mcp/servers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let imported_names: Vec<&str> = after_import["servers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert!(imported_names.contains(&"dropin-alpha"));
    assert!(!imported_names.contains(&"dropin-skip"));
    let alpha_row = after_import["servers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "dropin-alpha")
        .unwrap();
    assert_eq!(alpha_row["envKeys"], json!(["DROPIN_SECRET"]));

    // 5. POST /api/chat accepts optional selectedMcpServers without error.
    let chat_resp = client
        .post(format!("{base}/api/chat"))
        .json(&json!({
            "input": "hello with optional mcp field",
            "selectedMcpServers": ["dropin-alpha"]
        }))
        .send()
        .await
        .unwrap();
    assert!(
        chat_resp.status().is_success(),
        "POST /api/chat with selectedMcpServers failed: {} {}",
        chat_resp.status(),
        chat_resp.text().await.unwrap_or_default()
    );

    // 6. DELETE removes server cleanly.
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
