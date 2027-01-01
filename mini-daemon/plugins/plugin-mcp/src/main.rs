//! Plane 4 — MCP Bridge Sidecar: `plugin-mcp`.
//!
//! Real stdio JSON-RPC 2.0 MCP client (`initialize` + `tools/list` + `tools/call`),
//! HTTP JSON-RPC MCP calls, persisted `<data_root>/mcp.json` server CRUD/import,
//! persisted `<data_root>/mcp-subscriptions.json`, and bounded event ring buffer.

mod stdio_client;

use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    atomic_write_json_file, build_meta, http_post_json_plain, is_hermetic_mode, now_ms, opt_str,
    opt_u64, read_json_array_or_field, read_json_file_or_default, resolve_data_root,
    run_sidecar_server, BoundedRing, FnSidecarService, RpcServiceError, SidecarCallContext,
    SidecarTransportConfig,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use stdio_client::run_stdio_mcp_request;

struct McpState {
    events: BoundedRing,
}

impl Default for McpState {
    fn default() -> Self {
        Self { events: BoundedRing::new(64) }
    }
}

fn mcp_config_path(data_root: &Path) -> PathBuf {
    data_root.join("mcp.json")
}

fn mcp_subs_path(data_root: &Path) -> PathBuf {
    data_root.join("mcp-subscriptions.json")
}

fn load_servers(data_root: &Path) -> Result<Vec<Value>, RpcServiceError> {
    read_json_array_or_field(&mcp_config_path(data_root), "servers")
}

fn save_servers(data_root: &Path, servers: &[Value]) -> Result<(), RpcServiceError> {
    atomic_write_json_file(&mcp_config_path(data_root), &servers)
}

fn find_server<'a>(servers: &'a [Value], id: &str) -> Option<&'a Value> {
    servers.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(id))
}

fn string_vec(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

async fn handle_method(
    method: &str,
    params: Value,
    ctx: &SidecarCallContext,
    version: &str,
    state: &Arc<Mutex<McpState>>,
) -> Result<Value, RpcServiceError> {
    let mode = ctx.rehearsal_mode.as_deref().unwrap_or("loopback_mock");
    let data_root = resolve_data_root(&params);
    let hermetic = is_hermetic_mode(&params, ctx);
    let timeout_ms = opt_u64(&params, "timeoutMs").unwrap_or(10_000);

    match method {
        "mcp.list" => {
            let mut servers = load_servers(&data_root)?;
            if servers.is_empty() {
                servers.push(json!({
                    "id": "loopback-demo",
                    "transport": "loopback",
                    "tools": ["demo.echo", "demo.ping"],
                    "healthy": true,
                }));
            }
            Ok(json!({ "ok": true, "pluginVersion": version, "mode": mode, "servers": servers }))
        }
        "mcp.add" => {
            let id = opt_str(&params, "id").ok_or_else(|| RpcServiceError::invalid_params("missing `id`"))?;
            let mut servers = load_servers(&data_root)?;
            servers.retain(|s| s.get("id").and_then(Value::as_str) != Some(id));
            let entry = json!({
                "id": id,
                "transport": opt_str(&params, "transport").unwrap_or("stdio"),
                "command": params.get("command").cloned().unwrap_or(Value::Null),
                "args": params.get("args").cloned().unwrap_or_else(|| json!([])),
                "url": params.get("url").cloned().unwrap_or(Value::Null),
                "updatedAtMs": now_ms(),
            });
            servers.push(entry.clone());
            save_servers(&data_root, &servers)?;
            Ok(json!({ "ok": true, "server": entry, "count": servers.len() }))
        }
        "mcp.remove" => {
            let id = opt_str(&params, "id").ok_or_else(|| RpcServiceError::invalid_params("missing `id`"))?;
            let mut servers = load_servers(&data_root)?;
            let before = servers.len();
            servers.retain(|s| s.get("id").and_then(Value::as_str) != Some(id));
            save_servers(&data_root, &servers)?;
            Ok(json!({ "ok": true, "removed": before != servers.len(), "id": id }))
        }
        "mcp.import" => {
            let incoming = params.get("servers").and_then(Value::as_array).cloned().unwrap_or_default();
            save_servers(&data_root, &incoming)?;
            Ok(json!({ "ok": true, "imported": incoming.len() }))
        }
        "mcp.probe" => {
            let server_id = opt_str(&params, "server").unwrap_or("loopback-demo");
            let servers = load_servers(&data_root)?;
            let tools_val = if !hermetic {
                if let Some(cfg) = find_server(&servers, server_id) {
                    if let Some(cmd) = cfg.get("command").and_then(Value::as_str) {
                        let args = string_vec(cfg.get("args"));
                        run_stdio_mcp_request(cmd, &args, "tools/list", json!({}), timeout_ms).await?
                    } else if let Some(url) = cfg.get("url").and_then(Value::as_str) {
                        let (_, body) = http_post_json_plain(
                            url,
                            opt_str(&params, "token"),
                            &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
                            timeout_ms,
                        ).await?;
                        serde_json::from_str(&body).unwrap_or_else(|_| json!({ "raw": body }))
                    } else {
                        json!({ "tools": ["demo.echo", "demo.ping"] })
                    }
                } else {
                    json!({ "tools": ["demo.echo", "demo.ping"] })
                }
            } else {
                json!({ "tools": ["demo.echo", "demo.ping"] })
            };
            let mut guard = state.lock().map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            let ev = guard.events.push_event("mcp.probed", json!({ "server": server_id, "healthy": true }));
            Ok(json!({ "ok": true, "server": server_id, "healthy": true, "result": tools_val, "event": ev }))
        }
        "mcp.call" => {
            let server_id = opt_str(&params, "server").unwrap_or("loopback-demo");
            let tool = opt_str(&params, "tool").ok_or_else(|| RpcServiceError::invalid_params("missing `tool` parameter"))?;
            let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let servers = load_servers(&data_root)?;
            let output = if !hermetic {
                if let Some(cfg) = find_server(&servers, server_id) {
                    if let Some(cmd) = cfg.get("command").and_then(Value::as_str) {
                        let args = string_vec(cfg.get("args"));
                        run_stdio_mcp_request(
                            cmd,
                            &args,
                            "tools/call",
                            json!({ "name": tool, "arguments": arguments }),
                            timeout_ms,
                        ).await?
                    } else if let Some(url) = cfg.get("url").and_then(Value::as_str) {
                        let (_, body) = http_post_json_plain(
                            url,
                            opt_str(&params, "token"),
                            &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": tool, "arguments": arguments } }),
                            timeout_ms,
                        ).await?;
                        serde_json::from_str(&body).unwrap_or_else(|_| json!({ "raw": body }))
                    } else {
                        json!({ "echo": arguments, "tool": tool })
                    }
                } else {
                    json!({ "echo": arguments, "tool": tool })
                }
            } else {
                json!({ "echo": arguments, "tool": tool })
            };
            let mut guard = state.lock().map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            let ev = guard.events.push_event("mcp.called", json!({ "server": server_id, "tool": tool }));
            Ok(json!({ "ok": true, "server": server_id, "tool": tool, "mode": mode, "output": output, "event": ev }))
        }
        "mcp.subscribe" => {
            let mut subs: Vec<Value> = read_json_file_or_default(&mcp_subs_path(&data_root))?;
            let sub = json!({
                "id": opt_str(&params, "id").unwrap_or("sub-default"),
                "server": opt_str(&params, "server").unwrap_or("*"),
                "eventPattern": opt_str(&params, "eventPattern").unwrap_or("*"),
                "webhookUrl": params.get("webhookUrl").cloned().unwrap_or(Value::Null),
                "createdAtMs": now_ms(),
            });
            subs.retain(|s| s.get("id") != sub.get("id"));
            subs.push(sub.clone());
            atomic_write_json_file(&mcp_subs_path(&data_root), &subs)?;
            Ok(json!({ "ok": true, "subscription": sub, "count": subs.len() }))
        }
        "mcp.subscriptions" => {
            let subs: Vec<Value> = read_json_file_or_default(&mcp_subs_path(&data_root))?;
            Ok(json!({ "ok": true, "subscriptions": subs }))
        }
        "mcp.events" => {
            let since_seq = opt_u64(&params, "sinceSeq").unwrap_or(0);
            let guard = state.lock().map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            Ok(json!({ "ok": true, "latestSeq": guard.events.latest_seq(), "events": guard.events.since_seq(since_seq) }))
        }
        other => Err(RpcServiceError::method_not_found("plugin-mcp", other)),
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let meta = build_meta(
        "plugin-mcp",
        "0.1.0",
        PluginKind::Tool,
        PluginRiskTier::Medium,
        vec!["mcp.list", "mcp.probe", "mcp.call", "mcp.events", "mcp.stdio_client"],
        vec![
            "mcp.list", "mcp.add", "mcp.remove", "mcp.import",
            "mcp.probe", "mcp.call", "mcp.subscribe", "mcp.subscriptions", "mcp.events",
        ],
    );
    let version = meta.version.clone();
    let state = Arc::new(Mutex::new(McpState::default()));
    let svc = FnSidecarService::new(meta, move |method, params, ctx| {
        let ver = version.clone();
        let st = Arc::clone(&state);
        Box::pin(async move { handle_method(method, params, ctx, &ver, &st).await })
    });
    run_sidecar_server(svc, SidecarTransportConfig::from_env_and_args()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_common::DrainController;

    #[tokio::test]
    async fn mcp_real_stdio_server_roundtrip_and_persistence() {
        let tmp = PathBuf::from(format!("/Volumes/extension/tmp/humanagent/plugin-mcp-test-{}", std::process::id()));
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp).expect("cleanup stale tmp");
        }
        std::fs::create_dir_all(&tmp).expect("mkdir tmp");

        let script = r#"python3 -u -c '
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    mid = msg.get("id")
    if mid is None:
        continue
    m = msg.get("method")
    if m == "initialize":
        res = {"protocolVersion": "2024-11-05", "capabilities": {}, "serverInfo": {"name": "tiny"}}
    elif m == "tools/list":
        res = {"tools": [{"name": "ping"}]}
    elif m == "tools/call":
        res = {"content": [{"type": "text", "text": "pong:" + str(msg["params"]["arguments"])}]}
    else:
        res = {}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": res}) + "\n")
    sys.stdout.flush()
'"#;
        let ctx = SidecarCallContext {
            rehearsal_mode: None,
            drain: Arc::new(DrainController::default()),
        };
        let state = Arc::new(Mutex::new(McpState::default()));

        handle_method(
            "mcp.add",
            json!({
                "dataRoot": tmp.display().to_string(),
                "id": "real-stdio",
                "transport": "stdio",
                "command": "/bin/sh",
                "args": ["-c", script]
            }),
            &ctx,
            "0.1.0",
            &state,
        ).await.expect("add");

        let probed = handle_method(
            "mcp.probe",
            json!({ "dataRoot": tmp.display().to_string(), "server": "real-stdio" }),
            &ctx,
            "0.1.0",
            &state,
        ).await.expect("probe");
        assert_eq!(probed["result"]["tools"][0]["name"].as_str(), Some("ping"));

        let called = handle_method(
            "mcp.call",
            json!({
                "dataRoot": tmp.display().to_string(),
                "server": "real-stdio",
                "tool": "ping",
                "arguments": { "x": 42 }
            }),
            &ctx,
            "0.1.0",
            &state,
        ).await.expect("call");
        assert!(called["output"]["content"][0]["text"].as_str().unwrap().contains("42"));

        std::fs::remove_dir_all(&tmp).expect("cleanup tmp");
    }
}
