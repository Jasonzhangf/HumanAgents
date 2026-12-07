use crate::auth::AuthPolicy;
use crate::AppState;
use axum::extract::{Query, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::Json;
use futures_util::Stream;
use ha_operators::acp_op::{
    build_acp_initialize_result, jsonrpc_err, jsonrpc_ok, parse_acp_prompt_text,
    project_runtime_event_to_acp_notification, JsonRpcRequest, JsonRpcResponse,
    ACP_PROTOCOL_VERSION, HA_API_VERSION,
};
use ha_operators::cluster_op::ClusterNodeRole;
use ha_runtime::{KernelRuntime, OrchestrationGateway};
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

pub const DAEMON_CAPABILITIES: &[&str] = &[
    "acp.v1",
    "acp.session",
    "acp.events.sse",
    "auth.policy_seam",
    "cluster.direct_http",
    "cluster.proxy",
    "cluster.zterm_tunnel",
    "cluster.rescue",
    "cluster.envelope",
    "daemon.rollback",
    "daemon.ota_upgrade",
    "timeline.v2",
    "stats.usage",
];

fn detect_host_candidate_endpoints(advertise_url: Option<&str>, port: u16) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push_unique = |url: String| {
        let norm = url.trim().trim_end_matches('/').to_string();
        if !norm.is_empty() && !out.iter().any(|x| x == &norm) {
            out.push(norm);
        }
    };
    if let Some(adv) = advertise_url {
        push_unique(adv.to_string());
    }
    // Collect Tailscale (100.64.0.0/10) and LAN (RFC1918) IPv4 addresses so mobile/remote clients
    // can automatically fail over between LAN and Tailscale when switching Wi-Fi / 5G networks.
    let mut ts_ips: Vec<String> = Vec::new();
    let mut lan_ips: Vec<String> = Vec::new();
    #[cfg(unix)]
    {
        let output = std::process::Command::new("ifconfig")
            .output()
            .or_else(|_| std::process::Command::new("ip").args(["-4", "addr", "show"]).output());
        if let Ok(o) = output {
            let text = String::from_utf8_lossy(&o.stdout);
            for line in text.lines() {
                let trimmed = line.trim();
                let ip_candidate = if let Some(rest) = trimmed.strip_prefix("inet ") {
                    rest.split_whitespace().next().map(|s| s.split('/').next().unwrap_or(s))
                } else {
                    None
                };
                if let Some(ip_str) = ip_candidate {
                    if let Ok(ip) = ip_str.parse::<std::net::Ipv4Addr>() {
                        if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() {
                            continue;
                        }
                        let oct = ip.octets();
                        if oct[0] == 100 && (64..=127).contains(&oct[1]) {
                            ts_ips.push(ip.to_string());
                        } else if oct[0] == 192 && oct[1] == 168
                            || oct[0] == 10
                            || (oct[0] == 172 && (16..=31).contains(&oct[1]))
                        {
                            lan_ips.push(ip.to_string());
                        }
                    }
                }
            }
        }
    }
    for ip in ts_ips {
        push_unique(format!("http://{ip}:{port}"));
    }
    for ip in lan_ips {
        push_unique(format!("http://{ip}:{port}"));
    }
    out
}

pub fn build_daemon_meta(
    runtime: &KernelRuntime,
    auth: &dyn AuthPolicy,
    headless: bool,
) -> Value {
    let cluster = runtime.cluster_status();
    let role = match cluster.role {
        ClusterNodeRole::ActiveCeo => "active_ceo",
        ClusterNodeRole::LocalPresident => "local_president",
    };
    let mode = if headless { "headless" } else { "embedded-ui" };
    let adv = runtime.advertised_endpoint();
    let port = adv
        .as_deref()
        .and_then(|u| u.rsplit(':').next())
        .and_then(|p| p.trim_end_matches('/').parse::<u16>().ok())
        .unwrap_or(10086);
    let candidate_endpoints = detect_host_candidate_endpoints(adv.as_deref(), port);
    json!({
        "ok": true,
        "service": "humanagent-daemon",
        "apiVersion": HA_API_VERSION,
        "apiSemver": crate::routes::ui::BACKEND_API_SEMVER,
        "compatibleUiApiRange": crate::routes::ui::BACKEND_COMPATIBLE_UI_API_RANGE,
        "daemonVersion": env!("CARGO_PKG_VERSION"),
        "mode": mode,
        "nodeId": cluster.local_node_id,
        "role": role,
        "activeCeoNodeId": cluster.active_ceo_node_id,
        "ceoUrl": runtime.configured_ceo_url(),
        "advertiseUrl": adv,
        "candidateEndpoints": candidate_endpoints,
        "acp": {
            "protocolVersion": ACP_PROTOCOL_VERSION,
            "httpEndpoint": "/acp",
            "eventsEndpoint": "/acp/events",
            "stdioCommand": "humanagent-rs acp",
        },
        "authMethods": auth.auth_methods(),
        "capabilities": DAEMON_CAPABILITIES,
    })
}

pub async fn get_meta(State(st): State<AppState>) -> Json<Value> {
    let headless = st.ui_root.is_none();
    let mut meta = build_daemon_meta(&st.runtime, st.auth.as_ref(), headless);
    if let Some(ref ui_root) = st.ui_root {
        meta["uiBundle"] = serde_json::to_value(crate::routes::ui::verify_ui_bundle(ui_root))
            .unwrap_or(Value::Null);
    }
    Json(meta)
}

fn resolve_session_agent_key(params: &Value) -> String {
    params
        .get("sessionId")
        .or_else(|| params.get("agentKey"))
        .or_else(|| params.get("_meta").and_then(|m| m.get("agentKey")))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY)
        .to_string()
}

/// Single-owner ACP JSON-RPC 2.0 dispatcher shared by HTTP `POST /acp` and local stdio `humanagent-rs acp`.
pub async fn dispatch_acp_request(
    runtime: &Arc<KernelRuntime>,
    auth: &dyn AuthPolicy,
    headless: bool,
    req: JsonRpcRequest,
) -> JsonRpcResponse {
    let id = req.id.clone();
    match req.method.as_str() {
        "initialize" => {
            let cluster = runtime.cluster_status();
            let role = match cluster.role {
                ClusterNodeRole::ActiveCeo => "active_ceo",
                ClusterNodeRole::LocalPresident => "local_president",
            };
            let mode = if headless { "headless" } else { "embedded-ui" };
            let ceo_url = runtime.configured_ceo_url();
            let advertise_url = runtime.advertised_endpoint();
            let result = build_acp_initialize_result(
                env!("CARGO_PKG_VERSION"),
                mode,
                &cluster.local_node_id,
                role,
                ceo_url.as_deref(),
                advertise_url.as_deref(),
                auth.auth_methods(),
                DAEMON_CAPABILITIES,
            );
            jsonrpc_ok(id, result)
        }
        "session/new" => {
            let agent_key = resolve_session_agent_key(&req.params);
            let cluster = runtime.cluster_status();
            jsonrpc_ok(
                id,
                json!({
                    "sessionId": agent_key,
                    "_meta": {
                        "humanagent": {
                            "nodeId": cluster.local_node_id,
                            "agentKey": agent_key,
                        }
                    }
                }),
            )
        }
        "session/load" => {
            let agent_key = resolve_session_agent_key(&req.params);
            let proj_id = ha_types::project_id_from_agent_key(&agent_key);
            let pid_opt = if proj_id.is_empty() { None } else { Some(proj_id) };
            let snapshot = runtime.unified_state_snapshot(&agent_key, pid_opt);
            jsonrpc_ok(
                id,
                json!({
                    "sessionId": agent_key,
                    "_meta": {
                        "humanagent": snapshot,
                    }
                }),
            )
        }
        "session/prompt" => {
            let agent_key = resolve_session_agent_key(&req.params);
            let Some(text) = parse_acp_prompt_text(&req.params) else {
                return jsonrpc_err(id, -32602, "params.prompt text is required", None);
            };
            let task_id = req
                .params
                .get("taskId")
                .or_else(|| req.params.get("_meta").and_then(|m| m.get("taskId")))
                .and_then(|v| v.as_str());
            let provider_id = req
                .params
                .get("providerId")
                .or_else(|| req.params.get("_meta").and_then(|m| m.get("providerId")))
                .and_then(|v| v.as_str());
            match runtime
                .receive_chat_with_provider(&text, Some(&agent_key), task_id, Vec::new(), provider_id, None)
                .await
            {
                Ok(val) => jsonrpc_ok(
                    id,
                    json!({
                        "stopReason": "end_turn",
                        "_meta": { "humanagent": val },
                    }),
                ),
                Err(err) => jsonrpc_err(id, -32000, err.to_string(), None),
            }
        }
        "session/cancel" => {
            let agent_key = resolve_session_agent_key(&req.params);
            let reason = req
                .params
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("acp-session-cancel");
            let val = runtime.stop_agent_cascade(&agent_key, reason).await;
            jsonrpc_ok(
                id,
                json!({
                    "cancelled": true,
                    "sessionId": agent_key,
                    "_meta": { "humanagent": val },
                }),
            )
        }
        "session/permission_response" | "ha/approval.resolve" => {
            let Some(task_id) = req.params.get("taskId").and_then(|v| v.as_str()) else {
                return jsonrpc_err(id, -32602, "params.taskId is required", None);
            };
            let decision = req
                .params
                .get("decision")
                .or_else(|| req.params.get("optionId"))
                .and_then(|v| v.as_str())
                .unwrap_or("approve");
            let actor = req
                .params
                .get("actor")
                .and_then(|v| v.as_str())
                .unwrap_or("acp-client");
            let note = req.params.get("note").and_then(|v| v.as_str());
            // ACP is an external protocol: `actor` here is caller-supplied text, so it can never
            // confer human capability authority (only `channel` does). The reject semantics are
            // resolved from the actor's canonical role in the runtime's single gate: a Manager
            // (`:explicit` / `:ceo`) actor may deny one permission and keep the contract alive, any
            // other actor still terminates the task. On this channel a human-only capability request is
            // answered with the true reason plus the only real path out (`approval.escalate`).
            match runtime
                .resolve_task_approval_decision(
                    task_id,
                    decision,
                    actor,
                    note,
                    ha_types::ApprovalChannel::External,
                )
                .await
            {
                Ok(resolution) => {
                    let mut val = serde_json::to_value(&resolution.task).unwrap_or_else(|_| json!({}));
                    val["decision"] = json!(resolution.outcome.decision_label());
                    if let Some(cap) = resolution.outcome.refused_capability() {
                        val["refused"] = json!(true);
                        val["capability"] = json!(cap);
                        val["reason"] = json!(cap.agent_approval_limitation());
                    }
                    jsonrpc_ok(id, val)
                }
                Err(err) => jsonrpc_err(id, -32000, err.to_string(), None),
            }
        }
        "ha/meta" => jsonrpc_ok(id, build_daemon_meta(runtime, auth, headless)),
        "ha/cluster.status" => {
            let status = runtime.cluster_status();
            jsonrpc_ok(id, serde_json::to_value(status).unwrap_or_else(|_| json!({})))
        }
        "ha/tasks.list" => {
            let proj_id = req.params.get("projectId").and_then(|v| v.as_str());
            let tasks = runtime.list_tasks(proj_id);
            jsonrpc_ok(id, json!({ "tasks": tasks }))
        }
        other => jsonrpc_err(id, -32601, format!("Method not found: {other}"), None),
    }
}

pub async fn post_acp_rpc(
    State(st): State<AppState>,
    Json(req): Json<JsonRpcRequest>,
) -> Json<JsonRpcResponse> {
    let headless = st.ui_root.is_none();
    Json(dispatch_acp_request(&st.runtime, st.auth.as_ref(), headless, req).await)
}

#[derive(Deserialize)]
pub struct AcpEventsQuery {
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
}

/// Streams runtime events projected as standard ACP JSON-RPC 2.0 notifications over SSE.
pub async fn get_acp_events(
    State(st): State<AppState>,
    Query(q): Query<AcpEventsQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = st.runtime.subscribe_events();
    let filter = q.session_id;
    let stream = BroadcastStream::new(rx).filter_map(move |msg| match msg {
        Ok(val) => project_runtime_event_to_acp_notification(&val, filter.as_deref())
            .map(|notif| Ok(Event::default().event("acp").data(notif.to_string()))),
        Err(_) => None,
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

/// Runs ACP JSON-RPC 2.0 over stdin/stdout for local IDE / CLI integration (`humanagent-rs acp`).
pub async fn run_acp_stdio(runtime: Arc<KernelRuntime>, auth: Arc<dyn AuthPolicy>) {
    let stdin = BufReader::new(tokio::io::stdin());
    let mut lines = stdin.lines();
    let mut stdout = tokio::io::stdout();
    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<JsonRpcRequest>(trimmed) {
            Ok(req) => dispatch_acp_request(&runtime, auth.as_ref(), true, req).await,
            Err(err) => jsonrpc_err(None, -32700, format!("Parse error: {err}"), None),
        };
        if let Ok(mut out) = serde_json::to_string(&resp) {
            out.push('\n');
            if stdout.write_all(out.as_bytes()).await.is_err() {
                break;
            }
            let _ = stdout.flush().await;
        }
    }
}
