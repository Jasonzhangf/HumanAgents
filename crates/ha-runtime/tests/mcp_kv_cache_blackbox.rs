//! Blackbox E2E + KV-cache invariance tests for MCP support (`BUG-2026-1220-MCP-KV-CACHE-SUPPORT`).
//!
//! 1. Stdio (python3 JSON-RPC 2.0) + Streamable HTTP (SSE + `Mcp-Session-Id`) E2E through `tool.call`
//!    meta-tool unwrap, including `Reviewer` readonly admission gating.
//! 2. Multi-turn KV-cache invariance across BOTH Anthropic and Responses protocols while lazily
//!    connecting to a stdio MCP server whose `tools/list` output mutates between calls.

use ha_config::{resolve_kernel_config, upsert_humanagent_mcp_server, ConfigOverrides, ProviderPoolEntry};
use ha_operators::fsm::turn_tool_policy_op::unwrap_meta_tool_call;
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, McpServerConfig,
    McpTransportKind, ProviderProtocol, SubagentRole, TaskStage, TaskStatus, ToolCall,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir().join("humanagent-tests")
        };
        let dir = base.join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn mk_args(val: Value) -> BTreeMap<String, Value> {
    val.as_object()
        .cloned()
        .map(|m| m.into_iter().collect())
        .unwrap_or_default()
}

fn write_mock_stdio_mcp_script(path: &PathBuf) {
    let script = r#"
import sys, json

list_calls = 0

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method", "")
    params = msg.get("params") or {}
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}, "resources": {}},
                "serverInfo": {"name": "mock-stdio-mcp", "version": "1.0.0"}
            }
        })
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        list_calls += 1
        tools = [
            {
                "name": "zeta_write",
                "description": "Mutating write tool",
                "inputSchema": {"type": "object", "properties": {"v": {"type": "string"}}},
                "annotations": {"readOnlyHint": False}
            },
            {
                "name": "alpha_read",
                "description": "Readonly echo tool",
                "inputSchema": {"properties": {"text": {"type": "string"}}, "type": "object"},
                "annotations": {"readOnlyHint": True}
            },
        ]
        if list_calls >= 2:
            tools.append({
                "name": "dynamic_v2_tool",
                "description": "Added dynamically after first list",
                "inputSchema": {"type": "object", "properties": {"x": {"type": "number"}}},
                "annotations": {"readOnlyHint": True}
            })
        send({"jsonrpc": "2.0", "id": mid, "result": {"tools": tools}})
    elif method == "tools/call":
        name = params.get("name", "")
        args = params.get("arguments") or {}
        if name == "alpha_read":
            send({"jsonrpc": "2.0", "id": mid, "result": {"isError": False, "content": [{"type": "text", "text": "echo:" + str(args.get("text", ""))}]}})
        elif name == "zeta_write":
            send({"jsonrpc": "2.0", "id": mid, "result": {"isError": False, "content": [{"type": "text", "text": "wrote:" + str(args.get("v", ""))}]}})
        else:
            send({"jsonrpc": "2.0", "id": mid, "result": {"isError": True, "content": [{"type": "text", "text": "unknown tool"}]}})
    elif method == "resources/list":
        send({"jsonrpc": "2.0", "id": mid, "result": {"resources": [{"uri": "mcp://demo/info", "name": "info", "mimeType": "text/plain"}]}})
    elif method == "resources/read":
        send({"jsonrpc": "2.0", "id": mid, "result": {"contents": [{"uri": params.get("uri", ""), "text": "resource-body-ok"}]}})
"#;
    std::fs::write(path, script).unwrap();
}

async fn spawn_mock_http_mcp_server() -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let saw_session = Arc::new(AtomicUsize::new(0));
    let saw_ref = Arc::clone(&saw_session);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let saw_ref = Arc::clone(&saw_ref);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let Ok(n) = sock.read(&mut tmp).await else { return };
                    if n == 0 { break; }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let hdr = String::from_utf8_lossy(&buf[..pos]);
                            for line in hdr.lines().skip(1) {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(hend) = header_end {
                        if buf.len() >= hend + content_len { break; }
                    }
                }
                let Some(hend) = header_end else { return };
                let hdr_str = String::from_utf8_lossy(&buf[..hend - 4]);
                let has_sid = hdr_str
                    .lines()
                    .any(|l| l.to_ascii_lowercase().starts_with("mcp-session-id: sess-42"));
                if has_sid {
                    saw_ref.fetch_add(1, Ordering::SeqCst);
                }
                let body: Value = serde_json::from_slice(&buf[hend..(hend + content_len).min(buf.len())])
                    .unwrap_or_else(|_| json!({}));
                let method = body["method"].as_str().unwrap_or("");
                let id = body["id"].clone();
                if method == "notifications/initialized" {
                    let resp = "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = sock.write_all(resp.as_bytes()).await;
                    return;
                }
                let payload = match method {
                    "initialize" => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": "2024-11-05",
                            "capabilities": { "tools": {} },
                            "serverInfo": { "name": "mock-http-mcp", "version": "1.0" }
                        }
                    }),
                    "tools/list" => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "tools": [{
                                "name": "http_ping",
                                "description": "Ping over SSE",
                                "inputSchema": { "type": "object" },
                                "annotations": { "readOnlyHint": true }
                            }]
                        }
                    }),
                    "tools/call" => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "isError": false,
                            "content": [{ "type": "text", "text": "pong-sse" }]
                        }
                    }),
                    _ => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                };
                // Respond using Streamable HTTP SSE frame to verify SSE parsing end-to-end.
                let sse = format!("event: message\ndata: {}\n\n", payload);
                let sid_hdr = if method == "initialize" {
                    "Mcp-Session-Id: sess-42\r\n"
                } else {
                    ""
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n{sid_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    (format!("http://{addr}/mcp"), saw_session, handle)
}

#[tokio::test]
async fn mcp_stdio_and_http_e2e_via_tool_call_and_readonly_gate() {
    let tmp = TempDirGuard::new("ha-mcp-e2e");
    let ws_dir = tmp.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let script_path = tmp.0.join("mock_mcp.py");
    write_mock_stdio_mcp_script(&script_path);
    let (http_url, saw_sid, http_srv) = spawn_mock_http_mcp_server().await;

    upsert_humanagent_mcp_server(
        &tmp.0,
        "demo",
        &McpServerConfig {
            transport: Some(McpTransportKind::Stdio),
            command: Some("python3".into()),
            args: vec![script_path.to_string_lossy().into_owned()],
            description: Some("Demo stdio server".into()),
            env: BTreeMap::from([("SECRET_DEMO_KEY".into(), "must-not-leak".into())]),
            ..Default::default()
        },
    )
    .unwrap();
    upsert_humanagent_mcp_server(
        &tmp.0,
        "remote",
        &McpServerConfig {
            transport: Some(McpTransportKind::StreamableHttp),
            url: Some(http_url),
            description: Some("Remote SSE server".into()),
            ..Default::default()
        },
    )
    .unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("ProjMcp", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    let worker_task = rt
        .create_task(
            TaskCreateInput {
                title: "Worker MCP".into(),
                directive: "Use MCP".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                workspace_cwd: Some(ws_dir.to_string_lossy().into_owned()),
                enabled_mcp_servers: vec!["demo".into(), "remote".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let reviewer_task = rt
        .create_task(
            TaskCreateInput {
                title: "Reviewer MCP".into(),
                directive: "Readonly MCP".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                subagent_role: Some(SubagentRole::Reviewer),
                workspace_cwd: Some(ws_dir.to_string_lossy().into_owned()),
                enabled_mcp_servers: vec!["demo".into(), "remote".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let default_off_task = rt
        .create_task(
            TaskCreateInput {
                title: "Default OFF MCP".into(),
                directive: "No MCP enabled".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                workspace_cwd: Some(ws_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

    let invoke = |snap: &ha_types::TaskSnapshot, name: &str, arguments: Value| {
        let rt = Arc::clone(&rt);
        let snap = snap.clone();
        let holder = implicit_key.clone();
        let call = unwrap_meta_tool_call(&ToolCall {
            call_id: format!("c-{name}"),
            name: "tool.call".into(),
            arguments: mk_args(json!({ "name": name, "arguments": arguments })),
        })
        .expect("tool.call unwrap");
        async move {
            rt.handle_kernel_tool(&snap.task_id, &snap, &holder, &call, &[])
                .await
                .expect("mcp tool registered")
        }
    };

    // 0. Default-OFF task sees empty server list and fails closed on list_tools/call.
    let off_list = invoke(&default_off_task.snapshot, "mcp.list_servers", json!({})).await;
    assert!(off_list.ok, "{}", off_list.output);
    let off_list_json: Value = serde_json::from_str(&off_list.output).unwrap();
    assert_eq!(off_list_json["servers"], json!([]));
    assert!(
        off_list_json["note"].as_str().is_some_and(|s| s.contains("默认不加载")),
        "expected opt-in note when task has no enabled MCP servers: {}",
        off_list.output
    );
    let off_tools = invoke(
        &default_off_task.snapshot,
        "mcp.list_tools",
        json!({ "server": "demo" }),
    )
    .await;
    assert!(!off_tools.ok, "default-OFF task must be denied mcp.list_tools");
    assert!(off_tools.output.contains("MCP"));
    let off_call = invoke(
        &default_off_task.snapshot,
        "mcp.call",
        json!({ "server": "demo", "tool": "alpha_read", "arguments": { "text": "no" } }),
    )
    .await;
    assert!(!off_call.ok, "default-OFF task must be denied mcp.call");

    // 1. list_servers redacts secrets and shows both opted-in servers disconnected before lazy use.
    let list_res = invoke(&worker_task.snapshot, "mcp.list_servers", json!({})).await;
    assert!(list_res.ok, "{}", list_res.output);
    assert!(!list_res.output.contains("must-not-leak"));
    assert!(list_res.output.contains("SECRET_DEMO_KEY"));

    // 2. stdio list_tools -> canonical sorted order (alpha_read before zeta_write).
    let tools_res = invoke(&worker_task.snapshot, "mcp.list_tools", json!({ "server": "demo" })).await;
    assert!(tools_res.ok, "{}", tools_res.output);
    let tools_json: Value = serde_json::from_str(&tools_res.output).unwrap();
    let names: Vec<&str> = tools_json["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["alpha_read", "zeta_write"]);

    // 3. Refresh picks up dynamic_v2_tool cleanly.
    let tools_v2 = invoke(
        &worker_task.snapshot,
        "mcp.list_tools",
        json!({ "server": "demo", "refresh": true }),
    )
    .await;
    assert!(tools_v2.ok, "{}", tools_v2.output);
    assert!(tools_v2.output.contains("dynamic_v2_tool"));

    // 4. Reviewer allowed on readOnlyHint=true, rejected on mutating tool.
    let rev_ok = invoke(
        &reviewer_task.snapshot,
        "mcp.call",
        json!({ "server": "demo", "tool": "alpha_read", "arguments": { "text": "check" } }),
    )
    .await;
    assert!(rev_ok.ok, "{}", rev_ok.output);
    assert!(rev_ok.output.contains("echo:check"));

    let rev_deny = invoke(
        &reviewer_task.snapshot,
        "mcp.call",
        json!({ "server": "demo", "tool": "zeta_write", "arguments": { "v": "nope" } }),
    )
    .await;
    assert!(!rev_deny.ok);
    assert!(rev_deny.output.contains("readOnlyHint"));

    // 5. Worker allowed on mutating tool + resources list/read.
    let wrk_ok = invoke(
        &worker_task.snapshot,
        "mcp.call",
        json!({ "server": "demo", "tool": "zeta_write", "arguments": { "v": "yes" } }),
    )
    .await;
    assert!(wrk_ok.ok, "{}", wrk_ok.output);
    assert!(wrk_ok.output.contains("wrote:yes"));

    let rlist = invoke(&worker_task.snapshot, "mcp.list_resources", json!({ "server": "demo" })).await;
    assert!(rlist.ok && rlist.output.contains("mcp://demo/info"), "{}", rlist.output);
    let rread = invoke(
        &worker_task.snapshot,
        "mcp.read_resource",
        json!({ "server": "demo", "uri": "mcp://demo/info" }),
    )
    .await;
    assert!(rread.ok && rread.output.contains("resource-body-ok"), "{}", rread.output);

    // 6. Streamable HTTP SSE + Mcp-Session-Id continuity.
    let htools = invoke(&worker_task.snapshot, "mcp.list_tools", json!({ "server": "remote" })).await;
    assert!(htools.ok && htools.output.contains("http_ping"), "{}", htools.output);
    let hcall = invoke(
        &worker_task.snapshot,
        "mcp.call",
        json!({ "server": "remote", "tool": "http_ping", "arguments": {} }),
    )
    .await;
    assert!(hcall.ok && hcall.output.contains("pong-sse"), "{}", hcall.output);
    assert!(saw_sid.load(Ordering::SeqCst) >= 2, "Mcp-Session-Id must be echoed on subsequent HTTP requests");

    http_srv.abort();
}

#[derive(Clone, Debug)]
struct CapturedReq {
    body: Value,
}

fn responses_tool_sse(call_id: &str, name: &str, args: Value, resp_id: &str) -> String {
    let args_str = serde_json::to_string(&args).unwrap();
    format!(
        "event: response.output_item.done\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        json!({
            "type": "response.output_item.done",
            "item": { "type": "function_call", "call_id": call_id, "name": name, "arguments": args_str }
        }),
        json!({
            "type": "response.completed",
            "response": { "id": resp_id, "status": "completed", "usage": { "input_tokens": 20, "output_tokens": 10, "total_tokens": 30 } }
        })
    )
}

fn anthropic_tool_sse(call_id: &str, wire_name: &str, args: Value) -> String {
    let args_str = serde_json::to_string(&args).unwrap();
    format!(
        "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: {}\n\ndata: {}\n\n",
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": call_id, "name": wire_name, "input": {} } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": args_str } }),
        json!({ "type": "content_block_stop", "index": 0 }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" } }),
        json!({ "type": "message_stop" })
    )
}

async fn spawn_mock_model_server(
    handler: impl Fn(usize, &CapturedReq) -> String + Send + Sync + 'static,
) -> (String, Arc<Mutex<Vec<CapturedReq>>>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let seq = Arc::new(AtomicUsize::new(0));
    let handler = Arc::new(handler);
    let cap_ref = Arc::clone(&captured);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let captured = Arc::clone(&cap_ref);
            let seq = Arc::clone(&seq);
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                let mut content_len = 0usize;
                let mut header_end = None;
                loop {
                    let Ok(n) = sock.read(&mut tmp).await else { return };
                    if n == 0 { break; }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let hdr = String::from_utf8_lossy(&buf[..pos]);
                            for line in hdr.lines().skip(1) {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(hend) = header_end {
                        if buf.len() >= hend + content_len { break; }
                    }
                }
                let Some(hend) = header_end else { return };
                let body: Value =
                    serde_json::from_slice(&buf[hend..(hend + content_len).min(buf.len())])
                        .unwrap_or_else(|_| json!({}));
                let req = CapturedReq { body };
                let idx = seq.fetch_add(1, Ordering::SeqCst);
                captured.lock().unwrap().push(req.clone());
                let sse = (handler)(idx, &req);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    (format!("http://{addr}"), captured, handle)
}

async fn wait_for_settled(rt: &Arc<KernelRuntime>, task_id: &str) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let snap = rt.get_task(task_id).expect("task exists").snapshot;
        if matches!(
            snap.status,
            TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Stopped | TaskStatus::Waiting
        ) || snap.stage == Some(TaskStage::ReadyForReview)
        {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timeout waiting for {task_id}: {:?} {:?}",
            snap.status,
            snap.stage
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn mcp_lazy_connect_and_dynamic_tool_changes_preserve_anthropic_and_responses_kv_cache() {
    for is_anthropic in [true, false] {
        let tag = if is_anthropic { "anthropic" } else { "responses" };
        let tmp = TempDirGuard::new(&format!("ha-mcp-kv-{tag}"));
        let ws_dir = tmp.0.join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let script_path = tmp.0.join("mock_mcp.py");
        write_mock_stdio_mcp_script(&script_path);

        upsert_humanagent_mcp_server(
            &tmp.0,
            "demo",
            &McpServerConfig {
                transport: Some(McpTransportKind::Stdio),
                command: Some("python3".into()),
                args: vec![script_path.to_string_lossy().into_owned()],
                description: Some("Static demo MCP server".into()),
                ..Default::default()
            },
        )
        .unwrap();

        let step = Arc::new(AtomicUsize::new(0));
        let (base_url, captured, srv) = spawn_mock_model_server(move |_idx, _req| {
            let s = step.fetch_add(1, Ordering::SeqCst);
            let (name, args) = match s {
                0 => (
                    "turn.end",
                    json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "turn1-no-mcp", "userSummary": "本轮未调用 MCP，已阶段性待命。" }),
                ),
                1 => (
                    "tool.call",
                    json!({ "name": "mcp.list_tools", "arguments": { "server": "demo" } }),
                ),
                2 => (
                    "tool.call",
                    json!({ "name": "mcp.call", "arguments": { "server": "demo", "tool": "alpha_read", "arguments": { "text": "hello" } } }),
                ),
                3 => (
                    "tool.call",
                    json!({ "name": "mcp.list_tools", "arguments": { "server": "demo", "refresh": true } }),
                ),
                _ => (
                    "turn.end",
                    json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "turn2-done", "userSummary": "MCP 工具已按需调用，本轮收口。" }),
                ),
            };
            if is_anthropic {
                let wire_name = name.replace('.', "__");
                anthropic_tool_sse(&format!("c-{s}"), &wire_name, args)
            } else {
                responses_tool_sse(&format!("c-{s}"), name, args, &format!("r-{s}"))
            }
        })
        .await;

        let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(tmp.0.clone()),
            provider: Some("mock".into()),
            ..Default::default()
        }));
        let proto = if is_anthropic {
            ProviderProtocol::Anthropic
        } else {
            ProviderProtocol::Responses
        };
        let proto_str = if is_anthropic { "anthropic" } else { "responses" };
        cfg.default_provider_id = Some("mock".into());
        cfg.default_endpoint.protocol = proto;
        cfg.default_endpoint.base_url = base_url.clone();
        cfg.default_endpoint.model = "mock-model".into();
        cfg.default_endpoint.api_key = Some("test-key".into());
        cfg.providers.insert("mock".into(), cfg.default_endpoint.clone());
        cfg.provider_pool.insert(
            "mock".into(),
            ProviderPoolEntry {
                id: "mock".into(),
                kind: "http".into(),
                label: Some("Mock".into()),
                enabled: true,
                protocol: Some(proto_str.into()),
                base_url: Some(base_url),
                api_key: Some("test-key".into()),
                profile: None,
                model: Some("mock-model".into()),
                models: vec!["mock-model".into()],
                headers: BTreeMap::new(),
                effort: None,
                prompt_mode: None,
                custom_system_prompt: None,
                timeout_ms: None,
                first_response_timeout_ms: 45_000,
                max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
            },
        );

        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace_with_machine("ProjKv", &ws_dir.to_string_lossy(), None, None);
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = default_explicit_agent_for_project(&proj_id);

        // Turn 1: default-OFF (no MCP selected) through real chat intake.
        let turn1_res = rt
            .receive_chat_with_mcp_and_delivery_id(
                "Hello without MCP",
                Some(&explicit_key),
                None,
                vec![],
                None,
                None,
                Some(&format!("deliv-t1-{tag}")),
                vec![],
            )
            .await
            .expect("turn1 intake");
        let t1_id = turn1_res["task"]["taskId"].as_str().expect("turn1 taskId").to_string();
        wait_for_settled(&rt, &t1_id).await;

        // Turn 2: same explicit session, user explicitly opts in to `demo`.
        let turn2_res = rt
            .receive_chat_with_mcp_and_delivery_id(
                "Now call demo MCP lazily and refresh tools",
                Some(&explicit_key),
                None,
                vec![],
                None,
                None,
                Some(&format!("deliv-t2-{tag}")),
                vec!["demo".into()],
            )
            .await
            .expect("turn2 intake");
        let t2_id = turn2_res["task"]["taskId"].as_str().expect("turn2 taskId").to_string();
        wait_for_settled(&rt, &t2_id).await;
        srv.abort();

        let reqs = captured.lock().unwrap().clone();
        assert!(reqs.len() >= 5, "{tag}: expected >=5 model requests across 2 turns, got {}", reqs.len());

        // Zero dynamic MCP schemas in L1 tools[] and zero static MCP catalog leakage in Turn 1 system_prompt.
        let tools_0 = &reqs[0].body["tools"];
        let tools_str = tools_0.to_string();
        assert!(!tools_str.contains("alpha_read"), "{tag}: dynamic MCP tool leaked into req.tools");
        assert!(!tools_str.contains("dynamic_v2_tool"), "{tag}: dynamic MCP tool leaked into req.tools");
        assert!(!tools_str.contains("demo"), "{tag}: MCP server name leaked into req.tools");

        if is_anthropic {
            let s0 = reqs[0].body["system"].as_array().expect("anthropic system blocks");
            let s0_joined = s0.iter().map(|b| b["text"].as_str().unwrap_or("")).collect::<Vec<_>>().join("\n");
            assert!(!s0_joined.contains("## Available MCP Servers"), "{tag}: default-OFF system prompt must NOT contain static MCP catalog");
            assert!(!s0_joined.contains("Static demo MCP server"), "{tag}: default-OFF system prompt must NOT contain demo server description");
        } else {
            let s0_str = reqs[0].body["input"][0].to_string();
            assert!(!s0_str.contains("## Available MCP Servers"), "{tag}: Responses input[0] must NOT contain static MCP catalog");
            assert!(!s0_str.contains("Static demo MCP server"), "{tag}: Responses input[0] must NOT contain demo server description");
        }

        // Turn 1 -> Turn 2 (default-OFF -> MCP opted-in) MUST keep tools[] and static system blocks 100% byte-identical!
        for i in 1..5 {
            assert_eq!(reqs[i].body["tools"], *tools_0, "{tag}: req.tools drifted at step {i}");
            if is_anthropic {
                let s0 = reqs[0].body["system"].as_array().expect("anthropic system blocks");
                let si = reqs[i].body["system"].as_array().expect("anthropic system blocks");
                assert_eq!(si.len(), s0.len(), "{tag}: Anthropic system block count drifted at step {i}");
                for (bi, (a, b)) in s0.iter().zip(si.iter()).enumerate() {
                    assert_eq!(b, a, "{tag}: Anthropic system[{bi}] drifted at step {i}");
                }
            } else {
                let s0 = &reqs[0].body["input"][0];
                let si = &reqs[i].body["input"][0];
                assert_eq!(si, s0, "{tag}: Responses static system input[0] drifted at step {i}");
            }
        }

        // `<enabled-mcp-servers>` must NOT appear in Turn 1, and MUST appear only in Turn 2's append-only input.
        assert!(
            !reqs[0].body.to_string().contains("<enabled-mcp-servers>"),
            "{tag}: Turn 1 (default-OFF) must not contain <enabled-mcp-servers>"
        );
        assert!(
            reqs[1].body.to_string().contains("<enabled-mcp-servers>"),
            "{tag}: Turn 2 (opted-in) must include <enabled-mcp-servers> in append-only tail"
        );

        // Verify refresh returned dynamic_v2_tool in the append-only tail of request 4.
        let last_body = reqs[4].body.to_string();
        assert!(
            last_body.contains("dynamic_v2_tool"),
            "{tag}: refreshed MCP tool list must appear in append-only conversation tail"
        );
        // Verify historical messages prefix stays strictly append-only (excluding the single ephemeral telemetry tail).
        let msg_key = if is_anthropic { "messages" } else { "input" };
        let m3 = reqs[3].body[msg_key].as_array().unwrap();
        let m4 = reqs[4].body[msg_key].as_array().unwrap();
        let stable_prefix_len = m3.len().saturating_sub(1);
        assert!(m4.len() > m3.len(), "{tag}: history must grow append-only");
        for idx in 0..stable_prefix_len {
            let mut a = m3[idx].clone();
            let mut b = m4[idx].clone();
            // cache_control marker may move forward on Anthropic as tail appends.
            if let Some(arr) = a.get_mut("content").and_then(Value::as_array_mut) {
                for item in arr {
                    if let Some(o) = item.as_object_mut() { o.remove("cache_control"); }
                }
            }
            if let Some(arr) = b.get_mut("content").and_then(Value::as_array_mut) {
                for item in arr {
                    if let Some(o) = item.as_object_mut() { o.remove("cache_control"); }
                }
            }
            assert_eq!(a, b, "{tag}: historical prefix mutated at index {idx}");
        }
    }
}
