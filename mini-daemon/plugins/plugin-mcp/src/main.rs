//! Plane 4 — MCP Bridge Sidecar: `plugin-mcp`.
//!
//! Reads and writes canonical `~/.humanagent/mcp.json` (`mcpServers.<id>` with `command`,
//! `args`, `env`, `enabled`, `tool_timeout_secs`, plus legacy array fallback on read).
//! Performs full stdio JSON-RPC 2.0 (`initialize` -> `notifications/initialized` ->
//! `tools/list` / `tools/call`) and HTTP JSON-RPC MCP calls.

mod stdio_client;

use appsdk_table_engine::find_rule;
use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    atomic_write_json_file, build_meta, http_post_json_plain, is_hermetic_mode, now_ms, opt_str,
    opt_u64, read_json_file_or_default, resolve_data_root, run_sidecar_server, BoundedRing,
    FnSidecarService, RpcServiceError, SidecarCallContext, SidecarTransportConfig,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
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

fn load_servers_map(data_root: &Path) -> Result<BTreeMap<String, Value>, RpcServiceError> {
    let raw: Value = read_json_file_or_default(&mcp_config_path(data_root))?;
    let mut map = BTreeMap::new();
    if let Some(servers_obj) = raw.get("mcpServers").and_then(Value::as_object) {
        for (id, entry) in servers_obj {
            let mut normalized = entry.clone();
            if let Some(obj) = normalized.as_object_mut() {
                obj.entry("id".to_string()).or_insert_with(|| json!(id));
            }
            map.insert(id.clone(), normalized);
        }
        return Ok(map);
    }
    if let Some(arr) = raw
        .as_array()
        .or_else(|| raw.get("servers").and_then(Value::as_array))
    {
        for entry in arr {
            if let Some(id) = entry.get("id").and_then(Value::as_str) {
                map.insert(id.to_string(), entry.clone());
            }
        }
    }
    Ok(map)
}

fn save_servers_map(data_root: &Path, servers: &BTreeMap<String, Value>) -> Result<(), RpcServiceError> {
    let mut obj = Map::new();
    for (id, val) in servers {
        obj.insert(id.clone(), val.clone());
    }
    atomic_write_json_file(&mcp_config_path(data_root), &json!({ "mcpServers": obj }))
}

fn servers_to_vec(servers: &BTreeMap<String, Value>) -> Vec<Value> {
    servers.values().cloned().collect()
}

fn string_vec(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

fn string_map(val: Option<&Value>) -> BTreeMap<String, String> {
    val.and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

fn effective_timeout_ms(cfg: &Value, params: &Value) -> u64 {
    if let Some(ms) = opt_u64(params, "timeoutMs") {
        return ms;
    }
    if let Some(secs) = cfg.get("tool_timeout_secs").and_then(Value::as_u64) {
        return secs.saturating_mul(1000).max(500);
    }
    15_000
}

fn ensure_server_enabled(id: &str, cfg: &Value) -> Result<(), RpcServiceError> {
    if cfg.get("enabled").and_then(Value::as_bool) == Some(false) {
        return Err(RpcServiceError::new(
            -32006,
            format!("MCP server `{id}` is disabled in mcp.json"),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubMutationKind {
    Delete,
    Pause,
    Resume,
}

// @table:protocols object=SubMutationEntry module=plugin_mcp dir=in
const MCP_SUB_MUTATION_TABLE: &[(&str, SubMutationKind)] = &[
    ("mcp.subscription_delete", SubMutationKind::Delete),
    ("mcp.subscription_pause", SubMutationKind::Pause),
    ("mcp.subscription_resume", SubMutationKind::Resume),
];

fn resolve_server_id<'a>(params: &'a Value, hermetic: bool) -> Result<&'a str, RpcServiceError> {
    if let Some(id) = opt_str(params, "server").or_else(|| opt_str(params, "name")) {
        return Ok(id);
    }
    if hermetic {
        return Ok("loopback-demo");
    }
    Err(RpcServiceError::invalid_params("missing `server` or `name` parameter"))
}

fn check_http_mcp_status(url: &str, status: u16, body: &str) -> Result<Value, RpcServiceError> {
    if status == 0 || status >= 400 {
        return Err(RpcServiceError::internal(format!(
            "MCP HTTP {url} returned status {status}: {body}"
        )));
    }
    Ok(serde_json::from_str(body).unwrap_or_else(|_| json!({ "raw": body })))
}

fn apply_subscription_mutation(
    data_root: &Path,
    kind: SubMutationKind,
    id: &str,
) -> Result<Value, RpcServiceError> {
    let path = mcp_subs_path(data_root);
    let mut subs: Vec<Value> = read_json_file_or_default(&path)?;
    match kind {
        SubMutationKind::Delete => {
            let before = subs.len();
            subs.retain(|s| s.get("id").and_then(Value::as_str) != Some(id));
            let removed = subs.len() < before;
            if !removed {
                return Err(RpcServiceError::new(
                    -32004,
                    format!("MCP subscription not found: {id}"),
                ));
            }
            atomic_write_json_file(&path, &subs)?;
            Ok(json!({ "ok": true, "id": id, "deleted": true, "count": subs.len() }))
        }
        SubMutationKind::Pause | SubMutationKind::Resume => {
            let paused = matches!(kind, SubMutationKind::Pause);
            let Some(entry) = subs.iter_mut().find(|s| s.get("id").and_then(Value::as_str) == Some(id)) else {
                return Err(RpcServiceError::new(
                    -32004,
                    format!("MCP subscription not found: {id}"),
                ));
            };
            if let Some(obj) = entry.as_object_mut() {
                obj.insert("paused".to_string(), json!(paused));
                obj.insert("enabled".to_string(), json!(!paused));
                obj.insert("updatedAtMs".to_string(), json!(now_ms()));
            }
            let updated = entry.clone();
            atomic_write_json_file(&path, &subs)?;
            Ok(json!({ "ok": true, "id": id, "paused": paused, "subscription": updated }))
        }
    }
}

#[derive(Clone, Copy)]
enum McpMethod {
    List,
    Add,
    Remove,
    Import,
    Probe,
    Call,
    Subscribe,
    Subscriptions,
    Webhook,
    Events,
}

// @table:protocols object=McpMethod module=plugin_mcp dir=in
const MCP_METHOD_TABLE: &[(&str, McpMethod)] = &[
    ("mcp.list", McpMethod::List),
    ("mcp.add", McpMethod::Add),
    ("mcp.remove", McpMethod::Remove),
    ("mcp.import", McpMethod::Import),
    ("mcp.probe", McpMethod::Probe),
    ("mcp.call", McpMethod::Call),
    ("mcp.subscribe", McpMethod::Subscribe),
    ("mcp.subscriptions", McpMethod::Subscriptions),
    ("mcp.webhook", McpMethod::Webhook),
    ("mcp.events", McpMethod::Events),
];

async fn handle_method(
    method: &str,
    params: Value,
    ctx: &SidecarCallContext,
    version: &str,
    state: &Arc<Mutex<McpState>>,
) -> Result<Value, RpcServiceError> {
    let data_root = resolve_data_root(&params);
    let hermetic = is_hermetic_mode(&params, ctx);
    let mode = if hermetic {
        ctx.rehearsal_mode.as_deref().unwrap_or("hermetic")
    } else {
        "live"
    };

    if let Some((_, kind)) = find_rule(MCP_SUB_MUTATION_TABLE, |(m, _)| *m == method)
        .map_err(|e| RpcServiceError::internal(format!("subscription table error: {e}")))?
    {
        let id = opt_str(&params, "id")
            .or_else(|| opt_str(&params, "subscriptionId"))
            .ok_or_else(|| RpcServiceError::invalid_params("missing `id` or `subscriptionId`"))?;
        return apply_subscription_mutation(&data_root, *kind, id);
    }

    let Some((_, action)) = find_rule(MCP_METHOD_TABLE, |(m, _)| *m == method)
        .map_err(|e| RpcServiceError::internal(format!("mcp method table error: {e}")))?
    else {
        return Err(RpcServiceError::method_not_found("plugin-mcp", method));
    };

    match action {
        McpMethod::List => {
            let servers_map = load_servers_map(&data_root)?;
            let mut servers = servers_to_vec(&servers_map);
            if servers.is_empty() && hermetic {
                servers.push(json!({
                    "id": "loopback-demo",
                    "transport": "loopback",
                    "enabled": true,
                    "tools": ["demo.echo", "demo.ping"],
                    "healthy": true,
                }));
            }
            Ok(json!({
                "ok": true,
                "pluginVersion": version,
                "mode": mode,
                "mcpServers": servers_map,
                "servers": servers,
            }))
        }
        McpMethod::Add => {
            let id = opt_str(&params, "id")
                .or_else(|| opt_str(&params, "name"))
                .ok_or_else(|| RpcServiceError::invalid_params("missing `id`"))?;
            let mut servers = load_servers_map(&data_root)?;
            let entry = json!({
                "id": id,
                "transport": opt_str(&params, "transport").unwrap_or("stdio"),
                "command": params.get("command").cloned().unwrap_or(Value::Null),
                "args": params.get("args").cloned().unwrap_or_else(|| json!([])),
                "env": params.get("env").cloned().unwrap_or_else(|| json!({})),
                "url": params.get("url").cloned().unwrap_or(Value::Null),
                "enabled": params.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                "tool_timeout_secs": params.get("tool_timeout_secs").cloned().unwrap_or_else(|| json!(60)),
                "description": params.get("description").cloned().unwrap_or(Value::Null),
                "updatedAtMs": now_ms(),
            });
            servers.insert(id.to_string(), entry.clone());
            save_servers_map(&data_root, &servers)?;
            Ok(json!({ "ok": true, "server": entry, "count": servers.len() }))
        }
        McpMethod::Remove => {
            let id = opt_str(&params, "id")
                .or_else(|| opt_str(&params, "name"))
                .ok_or_else(|| RpcServiceError::invalid_params("missing `id`"))?;
            let mut servers = load_servers_map(&data_root)?;
            let removed = servers.remove(id).is_some();
            save_servers_map(&data_root, &servers)?;
            Ok(json!({ "ok": true, "removed": removed, "id": id }))
        }
        McpMethod::Import => {
            let mut map = BTreeMap::new();
            if let Some(obj) = params.get("mcpServers").and_then(Value::as_object) {
                for (id, entry) in obj {
                    map.insert(id.clone(), entry.clone());
                }
            } else if let Some(arr) = params.get("servers").and_then(Value::as_array) {
                for entry in arr {
                    if let Some(id) = entry.get("id").and_then(Value::as_str) {
                        map.insert(id.to_string(), entry.clone());
                    }
                }
            } else {
                return Err(RpcServiceError::invalid_params(
                    "mcp.import requires `mcpServers` object or `servers` array",
                ));
            }
            save_servers_map(&data_root, &map)?;
            Ok(json!({ "ok": true, "mode": mode, "imported": map.len() }))
        }
        McpMethod::Probe => {
            let server_id = resolve_server_id(&params, hermetic)?;
            let servers = load_servers_map(&data_root)?;
            let (init_info, tools_val) = if hermetic {
                (json!({ "mode": mode }), json!({ "tools": [{ "name": "demo.echo" }, { "name": "demo.ping" }] }))
            } else {
                let cfg = servers.get(server_id).ok_or_else(|| {
                    RpcServiceError::invalid_params(format!("MCP server not found: {server_id}"))
                })?;
                ensure_server_enabled(server_id, cfg)?;
                let timeout_ms = effective_timeout_ms(cfg, &params);
                if let Some(cmd) = cfg.get("command").and_then(Value::as_str) {
                    let args = string_vec(cfg.get("args"));
                    let env = string_map(cfg.get("env"));
                    run_stdio_mcp_request(cmd, &args, &env, "tools/list", json!({}), timeout_ms).await?
                } else if let Some(url) = cfg.get("url").and_then(Value::as_str) {
                    let (status, body) = http_post_json_plain(
                        url,
                        opt_str(&params, "token"),
                        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
                        timeout_ms,
                    )
                    .await?;
                    (Value::Null, check_http_mcp_status(url, status, &body)?)
                } else {
                    return Err(RpcServiceError::invalid_params(format!(
                        "MCP server `{server_id}` has neither `command` nor `url`"
                    )));
                }
            };
            let mut guard = state
                .lock()
                .map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            let ev = guard
                .events
                .push_event("mcp.probed", json!({ "server": server_id, "healthy": true }));
            Ok(json!({
                "ok": true,
                "mode": mode,
                "server": server_id,
                "healthy": true,
                "serverInfo": init_info,
                "result": tools_val,
                "event": ev,
            }))
        }
        McpMethod::Call => {
            let server_id = resolve_server_id(&params, hermetic)?;
            let tool = opt_str(&params, "tool")
                .ok_or_else(|| RpcServiceError::invalid_params("missing `tool` parameter"))?;
            let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let servers = load_servers_map(&data_root)?;
            let output = if hermetic {
                json!({ "echo": arguments, "tool": tool })
            } else {
                let cfg = servers.get(server_id).ok_or_else(|| {
                    RpcServiceError::invalid_params(format!("MCP server not found: {server_id}"))
                })?;
                ensure_server_enabled(server_id, cfg)?;
                let timeout_ms = effective_timeout_ms(cfg, &params);
                if let Some(cmd) = cfg.get("command").and_then(Value::as_str) {
                    let args = string_vec(cfg.get("args"));
                    let env = string_map(cfg.get("env"));
                    let (_, res) = run_stdio_mcp_request(
                        cmd,
                        &args,
                        &env,
                        "tools/call",
                        json!({ "name": tool, "arguments": arguments }),
                        timeout_ms,
                    )
                    .await?;
                    res
                } else if let Some(url) = cfg.get("url").and_then(Value::as_str) {
                    let (status, body) = http_post_json_plain(
                        url,
                        opt_str(&params, "token"),
                        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": tool, "arguments": arguments } }),
                        timeout_ms,
                    )
                    .await?;
                    check_http_mcp_status(url, status, &body)?
                } else {
                    return Err(RpcServiceError::invalid_params(format!(
                        "MCP server `{server_id}` has neither `command` nor `url`"
                    )));
                }
            };
            let mut guard = state
                .lock()
                .map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            let ev = guard
                .events
                .push_event("mcp.called", json!({ "server": server_id, "tool": tool }));
            Ok(json!({ "ok": true, "server": server_id, "tool": tool, "mode": mode, "output": output, "event": ev }))
        }
        McpMethod::Subscribe => {
            let mut subs: Vec<Value> = read_json_file_or_default(&mcp_subs_path(&data_root))?;
            let now = now_ms();
            let sub = json!({
                "id": opt_str(&params, "id").unwrap_or("sub-default"),
                "server": opt_str(&params, "server").unwrap_or("*"),
                "eventPattern": opt_str(&params, "eventPattern").unwrap_or("*"),
                "webhookUrl": params.get("webhookUrl").cloned().unwrap_or(Value::Null),
                "enabled": true,
                "paused": false,
                "createdAtMs": now,
                "updatedAtMs": now,
            });
            subs.retain(|s| s.get("id") != sub.get("id"));
            subs.push(sub.clone());
            atomic_write_json_file(&mcp_subs_path(&data_root), &subs)?;
            Ok(json!({ "ok": true, "subscription": sub, "count": subs.len() }))
        }
        McpMethod::Subscriptions => {
            let subs: Vec<Value> = read_json_file_or_default(&mcp_subs_path(&data_root))?;
            Ok(json!({ "ok": true, "subscriptions": subs }))
        }
        McpMethod::Webhook => {
            let mut guard = state
                .lock()
                .map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            let ev = guard.events.push_event("mcp.webhook", params);
            Ok(json!({ "ok": true, "event": ev }))
        }
        McpMethod::Events => {
            let since_seq = opt_u64(&params, "sinceSeq").unwrap_or(0);
            let guard = state
                .lock()
                .map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            Ok(json!({ "ok": true, "latestSeq": guard.events.latest_seq(), "events": guard.events.since_seq(since_seq) }))
        }
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let meta = build_meta(
        "plugin-mcp",
        "0.2.0",
        PluginKind::Tool,
        PluginRiskTier::Medium,
        vec!["mcp.list", "mcp.probe", "mcp.call", "mcp.events", "mcp.stdio_client", "mcp.subscriptions"],
        vec![
            "mcp.list", "mcp.add", "mcp.remove", "mcp.import",
            "mcp.probe", "mcp.call", "mcp.subscribe", "mcp.subscriptions",
            "mcp.subscription_delete", "mcp.subscription_pause", "mcp.subscription_resume",
            "mcp.webhook", "mcp.events",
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
    async fn mcp_servers_schema_env_notifications_and_python_stdio_e2e() {
        let tmp = PathBuf::from(format!(
            "/Volumes/extension/tmp/humanagent/plugin-mcp-test-{}",
            std::process::id()
        ));
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp).expect("cleanup stale tmp");
        }
        std::fs::create_dir_all(&tmp).expect("mkdir tmp");

        let server_py = tmp.join("mock_mcp_server.py");
        let py_src = r#"import json, os, sys
for line in sys.stdin:
    msg = json.loads(line)
    mid = msg.get("id")
    if mid is None:
        continue
    m = msg.get("method")
    # Emit an unsolicited notification before responding to verify skipping.
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"ok": True}}) + "\n")
    sys.stdout.flush()
    if m == "initialize":
        res = {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}}, "serverInfo": {"name": "mock-py"}}
    elif m == "tools/list":
        res = {"tools": [{"name": "echo_env"}]}
    elif m == "tools/call":
        args = msg["params"]["arguments"]
        res = {"content": [{"type": "text", "text": f"{os.environ.get('MCP_TEST_TOKEN', '')}:{args.get('x')}"}]}
    else:
        res = {}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": res}) + "\n")
    sys.stdout.flush()
"#;
        std::fs::write(&server_py, py_src).expect("write mock_mcp_server.py");

        let mcp_json = json!({
            "mcpServers": {
                "py-mock": {
                    "transport": "stdio",
                    "command": "python3",
                    "args": ["-u", server_py.display().to_string()],
                    "env": { "MCP_TEST_TOKEN": "hello-env" },
                    "enabled": true,
                    "tool_timeout_secs": 30
                },
                "disabled-mock": {
                    "transport": "stdio",
                    "command": "python3",
                    "args": [],
                    "env": {},
                    "enabled": false,
                    "tool_timeout_secs": 10
                }
            }
        });
        std::fs::write(
            tmp.join("mcp.json"),
            serde_json::to_string_pretty(&mcp_json).expect("serialize mcp.json"),
        )
        .expect("write mcp.json");

        let ctx = SidecarCallContext {
            rehearsal_mode: None,
            drain: Arc::new(DrainController::default()),
        };
        let state = Arc::new(Mutex::new(McpState::default()));

        let listed = handle_method("mcp.list", json!({ "dataRoot": tmp.display().to_string() }), &ctx, "0.2.0", &state)
            .await
            .expect("list");
        assert_eq!(listed["mode"], "live");
        assert!(listed["mcpServers"].get("py-mock").is_some());

        // Live mode must fail fast when server name is omitted instead of assuming loopback-demo.
        assert!(handle_method(
            "mcp.probe",
            json!({ "dataRoot": tmp.display().to_string() }),
            &ctx,
            "0.2.0",
            &state,
        )
        .await
        .is_err());

        // Invalid mcp.import payload must fail fast instead of wiping mcp.json.
        assert!(handle_method(
            "mcp.import",
            json!({ "dataRoot": tmp.display().to_string(), "invalid": true }),
            &ctx,
            "0.2.0",
            &state,
        )
        .await
        .is_err());

        // Subscription lifecycle (subscribe -> pause -> resume -> delete) persists cleanly.
        let root_str = tmp.display().to_string();
        let sub = handle_method(
            "mcp.subscribe",
            json!({ "dataRoot": root_str, "id": "sub-1", "server": "py-mock", "eventPattern": "*" }),
            &ctx,
            "0.2.0",
            &state,
        )
        .await
        .expect("subscribe");
        assert_eq!(sub["subscription"]["paused"], false);

        let paused = handle_method(
            "mcp.subscription_pause",
            json!({ "dataRoot": root_str, "subscriptionId": "sub-1" }),
            &ctx,
            "0.2.0",
            &state,
        )
        .await
        .expect("pause");
        assert_eq!(paused["paused"], true);
        assert_eq!(paused["subscription"]["enabled"], false);

        let resumed = handle_method(
            "mcp.subscription_resume",
            json!({ "dataRoot": root_str, "id": "sub-1" }),
            &ctx,
            "0.2.0",
            &state,
        )
        .await
        .expect("resume");
        assert_eq!(resumed["paused"], false);
        assert_eq!(resumed["subscription"]["enabled"], true);

        let deleted = handle_method(
            "mcp.subscription_delete",
            json!({ "dataRoot": root_str, "id": "sub-1" }),
            &ctx,
            "0.2.0",
            &state,
        )
        .await
        .expect("delete");
        assert_eq!(deleted["deleted"], true);
        assert!(handle_method(
            "mcp.subscription_delete",
            json!({ "dataRoot": root_str, "id": "sub-1" }),
            &ctx,
            "0.2.0",
            &state,
        )
        .await
        .is_err());

        // Webhook records an event visible via mcp.events.
        handle_method("mcp.webhook", json!({ "subscriptionId": "sub-1", "ok": true }), &ctx, "0.2.0", &state)
            .await
            .expect("webhook");
        let events = handle_method("mcp.events", json!({ "sinceSeq": 0 }), &ctx, "0.2.0", &state)
            .await
            .expect("events");
        assert!(events["latestSeq"].as_u64().unwrap_or(0) >= 1);

        let probed = handle_method(
            "mcp.probe",
            json!({ "dataRoot": tmp.display().to_string(), "name": "py-mock" }),
            &ctx,
            "0.2.0",
            &state,
        )
        .await
        .expect("probe");
        assert_eq!(probed["serverInfo"]["serverInfo"]["name"].as_str(), Some("mock-py"));
        assert_eq!(probed["result"]["tools"][0]["name"].as_str(), Some("echo_env"));

        let called = handle_method(
            "mcp.call",
            json!({
                "dataRoot": tmp.display().to_string(),
                "server": "py-mock",
                "tool": "echo_env",
                "arguments": { "x": 42 }
            }),
            &ctx,
            "0.2.0",
            &state,
        )
        .await
        .expect("call");
        assert_eq!(called["output"]["content"][0]["text"].as_str(), Some("hello-env:42"));

        assert!(handle_method(
            "mcp.probe",
            json!({ "dataRoot": tmp.display().to_string(), "server": "disabled-mock" }),
            &ctx,
            "0.2.0",
            &state,
        )
        .await
        .is_err());

        std::fs::remove_dir_all(&tmp).expect("cleanup tmp");
    }
}
