//! Blackbox E2E tests for built-in Layer-2 cold CUA tools (`BUG-2026-1222-BUILTIN-CUA-TOOLS`).
//!
//! Verifies:
//! 1. Worker invokes `cua.op`, `cua.batch`, `cua.reset` via `tool.call` with ZERO `mcp.json` entries.
//! 2. The pooled stdio `ha-cua` helper process is lazily spawned once and reused (same PID across calls).
//! 3. `CEO`, `Explicit`, and `Implicit` leader are denied `cua.*` tools.
//! 4. Real Worker turn sends NO `<enabled-mcp-servers>` header and NO `cua.*` entries in L1 `tools[]`.

use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
use ha_operators::fsm::turn_tool_policy_op::{
    authorize_turn_tool_calls, resolve_turn_tool_policy, unwrap_meta_tool_call,
    TurnToolAuthDecision, TurnToolPolicyInput,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_implicit_agent_for_project, ConsoleAgentRole, ProviderProtocol, SubagentRole,
    TaskStage, TaskStatus, ToolCall,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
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

fn write_mock_ha_cua_bin(path: &PathBuf) {
    let script = r#"#!/usr/bin/env python3
import sys, json, os

PID = os.getpid()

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
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "mock-ha-cua", "version": "0.1.0"}
            }
        })
    elif method == "notifications/initialized":
        continue
    elif method == "tools/call":
        name = params.get("name", "")
        args = params.get("arguments") or {}
        if name == "cua_op":
            payload = {"pid": PID, "tool": name, "op": args.get("op"), "home": os.environ.get("HA_CUA_HOME", "")}
            send({"jsonrpc": "2.0", "id": mid, "result": {"isError": False, "content": [{"type": "text", "text": json.dumps(payload)}]}})
        elif name == "cua_batch":
            payload = {"pid": PID, "tool": name, "ops": args.get("ops", []), "ok": True}
            send({"jsonrpc": "2.0", "id": mid, "result": {"isError": False, "content": [{"type": "text", "text": json.dumps(payload)}]}})
        elif name == "cua_reset":
            payload = {"pid": PID, "tool": name, "released": 0, "ok": True}
            send({"jsonrpc": "2.0", "id": mid, "result": {"isError": False, "content": [{"type": "text", "text": json.dumps(payload)}]}})
        else:
            send({"jsonrpc": "2.0", "id": mid, "result": {"isError": True, "content": [{"type": "text", "text": "unknown tool"}]}})
"#;
    std::fs::write(path, script).unwrap();
    let mut perms = std::fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).unwrap();
}

async fn spawn_mock_responses_server(
    handler: impl Fn(usize, &Value) -> String + Send + Sync + 'static,
) -> (String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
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
                let idx = seq.fetch_add(1, Ordering::SeqCst);
                captured.lock().unwrap().push(body.clone());
                let sse = (handler)(idx, &body);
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
async fn builtin_cua_tools_work_without_mcp_config_and_reuse_pooled_process() {
    let tmp = TempDirGuard::new("ha-builtin-cua");
    let ws_dir = tmp.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let mock_bin = tmp.0.join("mock-ha-cua");
    write_mock_ha_cua_bin(&mock_bin);

    // Ensure no mcp.json exists inside isolated data_root.
    assert!(!tmp.0.join("mcp.json").exists());

    let step = Arc::new(AtomicUsize::new(0));
    let (base_url, captured, srv) = spawn_mock_responses_server(move |_idx, _req| {
        let s = step.fetch_add(1, Ordering::SeqCst);
        let (name, args) = match s {
            0 => (
                "tool.call",
                json!({ "name": "cua.op", "arguments": { "op": "capabilities" } }),
            ),
            _ => (
                "turn.end",
                json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "cua-builtin-done", "userSummary": "内置桌面操作验证完成。" }),
            ),
        };
        responses_tool_sse(&format!("c-{s}"), name, args, &format!("r-{s}"))
    })
    .await;

    let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        provider: Some("mock".into()),
        ..Default::default()
    }));
    cfg.default_provider_id = Some("mock".into());
    cfg.default_endpoint.protocol = ProviderProtocol::Responses;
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
            protocol: Some("responses".into()),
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

    // Override CUA binary path for this test via env var.
    std::env::set_var("HA_CUA_BIN", &mock_bin);

    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("ProjCua", &ws_dir.to_string_lossy(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "Builtin CUA Worker".into(),
                directive: "Check normal task without any MCP header".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                workspace_cwd: Some(ws_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .expect("create worker");
    wait_for_settled(&rt, &worker.snapshot.task_id).await;
    srv.abort();

    // Direct tool.call verification across cua.op -> cua.batch -> cua.reset (same pooled PID).
    let invoke = |name: &str, arguments: Value| {
        let rt = Arc::clone(&rt);
        let snap = worker.snapshot.clone();
        let holder = implicit_key.clone();
        let call = unwrap_meta_tool_call(&ToolCall {
            call_id: format!("c-{name}"),
            name: "tool.call".into(),
            arguments: mk_args(json!({ "name": name, "arguments": arguments })),
        })
        .expect("tool.call unwrap");
        let name_owned = name.to_string();
        async move {
            rt.handle_kernel_tool(&snap.task_id, &snap, &holder, &call, &[])
                .await
                .unwrap_or_else(|| panic!("{name_owned} must be registered in KERNEL_TOOL_DISPATCH_TABLE"))
        }
    };

    let r1 = invoke("cua.op", json!({ "op": "capabilities" })).await;
    assert!(r1.ok, "cua.op failed: {}", r1.output);
    let j1: Value = serde_json::from_str(&r1.output).unwrap();
    let pid1 = j1["pid"].as_u64().expect("pid");

    let r2 = invoke("cua.batch", json!({ "ops": [{ "op": "help" }] })).await;
    assert!(r2.ok, "cua.batch failed: {}", r2.output);
    let j2: Value = serde_json::from_str(&r2.output).unwrap();
    assert_eq!(j2["pid"].as_u64(), Some(pid1), "cua.batch must reuse the pooled ha-cua process");

    let r3 = invoke("cua.reset", json!({})).await;
    assert!(r3.ok, "cua.reset failed: {}", r3.output);
    let j3: Value = serde_json::from_str(&r3.output).unwrap();
    assert_eq!(j3["pid"].as_u64(), Some(pid1), "cua.reset must reuse the pooled ha-cua process");

    // CEO, Explicit, and Implicit leader are denied cua.* at tool-policy authorization.
    for role in [
        ConsoleAgentRole::Ceo,
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Implicit,
    ] {
        let policy = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
            project_has_inflight_execution: false,
        });
        let auth = authorize_turn_tool_calls(
            &[
                ToolCall { call_id: "1".into(), name: "cua.op".into(), arguments: mk_args(json!({ "op": "help" })) },
                ToolCall { call_id: "2".into(), name: "cua.batch".into(), arguments: mk_args(json!({ "ops": [] })) },
                ToolCall { call_id: "3".into(), name: "cua.reset".into(), arguments: Default::default() },
            ],
            &policy,
            &[],
        );
        for (_, decision) in auth {
            assert!(
                matches!(decision, TurnToolAuthDecision::Denied(_)),
                "{role:?} must be denied cua.* tools"
            );
        }
    }

    // Worker prompt must have ZERO <enabled-mcp-servers> pollution and ZERO cua.* as top-level Layer-1 tools[].
    let reqs = captured.lock().unwrap().clone();
    assert!(!reqs.is_empty(), "expected at least one model request");
    let first_str = reqs[0].to_string();
    assert!(!first_str.contains("<enabled-mcp-servers>"), "worker turn without mcp.json must NOT inject <enabled-mcp-servers>");
    let tool_names: Vec<&str> = reqs[0]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(!tool_names.contains(&"cua.op"), "cua.op must NOT appear as a top-level Layer-1 tool: {tool_names:?}");
    assert!(!tool_names.contains(&"cua.batch"), "cua.batch must NOT appear as a top-level Layer-1 tool: {tool_names:?}");
    assert!(!tool_names.contains(&"cua.reset"), "cua.reset must NOT appear as a top-level Layer-1 tool: {tool_names:?}");

    std::env::remove_var("HA_CUA_BIN");
}
