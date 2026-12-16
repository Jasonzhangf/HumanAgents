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
use std::future::Future;
use std::pin::Pin;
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

type AcpResult = Result<Value, (i64, String)>;
type AcpFuture = Pin<Box<dyn Future<Output = AcpResult> + Send>>;

#[derive(Clone, Copy)]
pub enum AcpExec {
    Sync(fn(&KernelRuntime, &dyn AuthPolicy, bool, &Value) -> AcpResult),
    Async(fn(Arc<KernelRuntime>, Value) -> AcpFuture),
}

pub struct AcpMethodRow {
    pub method: &'static str,
    pub guard: &'static str,
    pub exec: AcpExec,
}

const fn acp_row(method: &'static str, guard: &'static str, exec: AcpExec) -> AcpMethodRow {
    AcpMethodRow { method, guard, exec }
}

fn cluster_role_label(role: ClusterNodeRole) -> &'static str {
    match role {
        ClusterNodeRole::ActiveCeo => "active_ceo",
        ClusterNodeRole::LocalPresident => "local_president",
    }
}

fn daemon_mode_label(headless: bool) -> &'static str {
    if headless { "headless" } else { "embedded-ui" }
}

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
                let ip_candidate = trimmed
                    .strip_prefix("inet ")
                    .and_then(|rest| rest.split_whitespace().next())
                    .map(|s| s.split('/').next().unwrap_or(s));
                if let Some(Ok(ip)) = ip_candidate.map(str::parse::<std::net::Ipv4Addr>) {
                    if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() {
                        continue;
                    }
                    let oct = ip.octets();
                    if oct[0] == 100 && (64..=127).contains(&oct[1]) {
                        ts_ips.push(ip.to_string());
                    } else if (oct[0] == 192 && oct[1] == 168)
                        || oct[0] == 10
                        || (oct[0] == 172 && (16..=31).contains(&oct[1]))
                    {
                        lan_ips.push(ip.to_string());
                    }
                }
            }
        }
    }
    for ip in ts_ips.into_iter().chain(lan_ips) {
        push_unique(format!("http://{ip}:{port}"));
    }
    out
}

pub fn acp_supported_methods() -> Vec<&'static str> {
    ha_config::ACP_OP_CONTRACT_TABLE.iter().map(|r| r.method).collect()
}

pub fn acp_readonly_methods() -> Vec<&'static str> {
    ha_config::ACP_OP_CONTRACT_TABLE.iter().filter(|r| r.read_only).map(|r| r.method).collect()
}

pub fn build_daemon_meta(runtime: &KernelRuntime, auth: &dyn AuthPolicy, headless: bool) -> Value {
    let cluster = runtime.cluster_status();
    let adv = runtime.advertised_endpoint();
    let port = adv
        .as_deref()
        .and_then(|u| u.rsplit(':').next())
        .and_then(|p| p.trim_end_matches('/').parse::<u16>().ok())
        .unwrap_or(10086);
    json!({
        "ok": true,
        "service": "humanagent-daemon",
        "apiVersion": HA_API_VERSION,
        "apiSemver": crate::routes::ui::BACKEND_API_SEMVER,
        "compatibleUiApiRange": crate::routes::ui::BACKEND_COMPATIBLE_UI_API_RANGE,
        "daemonVersion": env!("CARGO_PKG_VERSION"),
        "mode": daemon_mode_label(headless),
        "nodeId": cluster.local_node_id,
        "role": cluster_role_label(cluster.role),
        "activeCeoNodeId": cluster.active_ceo_node_id,
        "ceoUrl": runtime.configured_ceo_url(),
        "advertiseUrl": adv,
        "candidateEndpoints": runtime.cached_host_candidate_endpoints(
            adv.as_deref(),
            port,
            detect_host_candidate_endpoints,
        ),
        "acp": {
            "protocolVersion": ACP_PROTOCOL_VERSION,
            "httpEndpoint": "/acp",
            "eventsEndpoint": "/acp/events",
            "stdioCommand": "humanagent-rs acp",
            "methods": acp_supported_methods(),
            "readOnlyMethods": acp_readonly_methods(),
        },
        "authMethods": auth.auth_methods(),
        "capabilities": DAEMON_CAPABILITIES,
    })
}

pub async fn get_meta(State(st): State<AppState>) -> Json<Value> {
    let mut meta = build_daemon_meta(&st.runtime, st.auth.as_ref(), st.ui_root.is_none());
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
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY)
        .to_string()
}

fn acp_initialize(
    runtime: &KernelRuntime,
    auth: &dyn AuthPolicy,
    headless: bool,
    _params: &Value,
) -> AcpResult {
    let cluster = runtime.cluster_status();
    let ceo_url = runtime.configured_ceo_url();
    let advertise_url = runtime.advertised_endpoint();
    Ok(build_acp_initialize_result(
        env!("CARGO_PKG_VERSION"),
        daemon_mode_label(headless),
        &cluster.local_node_id,
        cluster_role_label(cluster.role),
        ceo_url.as_deref(),
        advertise_url.as_deref(),
        auth.auth_methods(),
        DAEMON_CAPABILITIES,
    ))
}

fn acp_session_new(runtime: &KernelRuntime, _: &dyn AuthPolicy, _: bool, params: &Value) -> AcpResult {
    let agent_key = resolve_session_agent_key(params);
    let cluster = runtime.cluster_status();
    Ok(json!({
        "sessionId": agent_key,
        "_meta": { "humanagent": { "nodeId": cluster.local_node_id, "agentKey": agent_key } }
    }))
}

fn acp_session_load(runtime: &KernelRuntime, _: &dyn AuthPolicy, _: bool, params: &Value) -> AcpResult {
    let agent_key = resolve_session_agent_key(params);
    let proj_id = ha_types::project_id_from_agent_key(&agent_key);
    let pid_opt = (!proj_id.is_empty()).then_some(proj_id);
    let snapshot = runtime.unified_state_snapshot(&agent_key, pid_opt);
    Ok(json!({ "sessionId": agent_key, "_meta": { "humanagent": snapshot } }))
}

fn acp_ha_meta(runtime: &KernelRuntime, auth: &dyn AuthPolicy, headless: bool, _: &Value) -> AcpResult {
    Ok(build_daemon_meta(runtime, auth, headless))
}

fn acp_cluster_status(runtime: &KernelRuntime, _: &dyn AuthPolicy, _: bool, _: &Value) -> AcpResult {
    Ok(serde_json::to_value(runtime.cluster_status()).unwrap_or_else(|_| json!({})))
}

fn acp_tasks_list(runtime: &KernelRuntime, _: &dyn AuthPolicy, _: bool, params: &Value) -> AcpResult {
    let proj_id = params.get("projectId").and_then(Value::as_str);
    Ok(json!({ "tasks": runtime.list_tasks(proj_id) }))
}

fn acp_session_prompt(runtime: Arc<KernelRuntime>, params: Value) -> AcpFuture {
    Box::pin(async move {
        let agent_key = resolve_session_agent_key(&params);
        let Some(text) = parse_acp_prompt_text(&params) else {
            return Err((-32602, "params.prompt text is required".into()));
        };
        let task_id = params
            .get("taskId")
            .or_else(|| params.get("_meta").and_then(|m| m.get("taskId")))
            .and_then(Value::as_str);
        let provider_id = params
            .get("providerId")
            .or_else(|| params.get("_meta").and_then(|m| m.get("providerId")))
            .and_then(Value::as_str);
        runtime
            .receive_chat_with_provider(&text, Some(&agent_key), task_id, Vec::new(), provider_id, None)
            .await
            .map(|val| json!({ "stopReason": "end_turn", "_meta": { "humanagent": val } }))
            .map_err(|err| (-32000, err.to_string()))
    })
}

fn acp_session_cancel(runtime: Arc<KernelRuntime>, params: Value) -> AcpFuture {
    Box::pin(async move {
        let agent_key = resolve_session_agent_key(&params);
        let reason = params.get("reason").and_then(Value::as_str).unwrap_or("acp-session-cancel");
        let val = runtime.stop_agent_cascade(&agent_key, reason).await;
        Ok(json!({ "cancelled": true, "sessionId": agent_key, "_meta": { "humanagent": val } }))
    })
}

fn acp_resolve_permission(runtime: Arc<KernelRuntime>, params: Value) -> AcpFuture {
    Box::pin(async move {
        let args = ha_config::JsonOpArgs(&params);
        let task_id = args.req_str("taskId").map_err(|e| (-32602, e))?;
        let decision = args.alias_trimmed(&["decision", "optionId"]).unwrap_or("approve");
        let actor = args.opt_trimmed("actor").unwrap_or("acp-client");
        let note = args.opt_str("note");
        let resolution = runtime
            .resolve_task_approval_decision(task_id, decision, actor, note, ha_types::ApprovalChannel::External)
            .await
            .map_err(|err| (-32000, err.to_string()))?;
        let mut val = serde_json::to_value(&resolution.task).unwrap_or_else(|_| json!({}));
        val["decision"] = json!(resolution.outcome.decision_label());
        if let Some(cap) = resolution.outcome.refused_capability() {
            val["refused"] = json!(true);
            val["capability"] = json!(cap);
            val["reason"] = json!(cap.agent_approval_limitation());
        }
        Ok(val)
    })
}

// @table:routes protocol=acp_jsonrpc module=acp
pub static ACP_METHOD_TABLE: &[AcpMethodRow] = &[
    acp_row("initialize", "acp_readonly_handshake", AcpExec::Sync(acp_initialize)),
    acp_row("session/new", "acp_session_scope", AcpExec::Sync(acp_session_new)),
    acp_row("session/load", "acp_session_scope", AcpExec::Sync(acp_session_load)),
    acp_row("session/prompt", "explicit_only_target_gate", AcpExec::Async(acp_session_prompt)),
    acp_row("session/cancel", "acp_session_scope", AcpExec::Async(acp_session_cancel)),
    acp_row("session/permission_response", "external_channel_approval_gate", AcpExec::Async(acp_resolve_permission)),
    acp_row("ha/approval.resolve", "external_channel_approval_gate", AcpExec::Async(acp_resolve_permission)),
    acp_row("ha/meta", "acp_readonly_meta", AcpExec::Sync(acp_ha_meta)),
    acp_row("ha/cluster.status", "acp_readonly_cluster", AcpExec::Sync(acp_cluster_status)),
    acp_row("ha/tasks.list", "acp_readonly_query", AcpExec::Sync(acp_tasks_list)),
];

/// Single-owner ACP JSON-RPC 2.0 dispatcher shared by HTTP `POST /acp` and local stdio `humanagent-rs acp`.
pub async fn dispatch_acp_request(
    runtime: &Arc<KernelRuntime>,
    auth: &dyn AuthPolicy,
    headless: bool,
    req: JsonRpcRequest,
) -> JsonRpcResponse {
    let id = req.id.clone();
    let Some(row) =
        appsdk_table_engine::find_rule(ACP_METHOD_TABLE, |r| r.method == req.method.as_str())
            .expect("ACP_METHOD_TABLE must be conflict-free")
    else {
        return jsonrpc_err(id, -32601, format!("Method not found: {}", req.method), None);
    };
    if let Err(msg) = ha_config::validate_acp_op_args(&req.method, &req.params) {
        return jsonrpc_err(id, -32602, msg, None);
    }
    let outcome = match row.exec {
        AcpExec::Sync(f) => f(runtime, auth, headless, &req.params),
        AcpExec::Async(f) => f(Arc::clone(runtime), req.params).await,
    };
    match outcome {
        Ok(val) => jsonrpc_ok(id, val),
        Err((code, msg)) => jsonrpc_err(id, code, msg, None),
    }
}

pub async fn post_acp_rpc(
    State(st): State<AppState>,
    Json(req): Json<JsonRpcRequest>,
) -> Json<JsonRpcResponse> {
    Json(dispatch_acp_request(&st.runtime, st.auth.as_ref(), st.ui_root.is_none(), req).await)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::AllowAllPolicy;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use std::collections::BTreeSet;

    #[tokio::test]
    async fn acp_method_table_is_unique_and_dispatches_sync_async_and_errors() {
        let mut seen = BTreeSet::new();
        for row in ACP_METHOD_TABLE {
            assert!(
                seen.insert(row.method),
                "duplicate ACP method `{}` in ACP_METHOD_TABLE",
                row.method
            );
            let contract = ha_config::lookup_acp_op_contract(row.method)
                .unwrap_or_else(|| panic!("missing ACP op contract for `{}`", row.method));
            assert_eq!(
                row.guard, contract.guard,
                "guard mismatch on ACP method `{}`",
                row.method
            );
        }
        let contract_acp: BTreeSet<&str> = ha_config::ACP_OP_CONTRACT_TABLE
            .iter()
            .map(|r| r.method)
            .collect();
        assert_eq!(
            seen, contract_acp,
            "ACP_METHOD_TABLE and ha_config::ACP_OP_CONTRACT_TABLE must stay in 1:1 bijection"
        );

        let dir = std::env::temp_dir().join(format!("ha-acp-tbl-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            headless: Some(true),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let auth = AllowAllPolicy;

        let init_resp = dispatch_acp_request(
            &rt,
            &auth,
            true,
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(1)),
                method: "initialize".into(),
                params: json!({}),
            },
        )
        .await;
        assert!(init_resp.error.is_none());
        assert_eq!(init_resp.result.as_ref().unwrap()["protocolVersion"], 1);

        let meta_resp = dispatch_acp_request(
            &rt,
            &auth,
            true,
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(2)),
                method: "ha/meta".into(),
                params: json!({}),
            },
        )
        .await;
        let acp_block = &meta_resp.result.as_ref().unwrap()["acp"];
        assert_eq!(acp_block["methods"].as_array().unwrap().len(), 10);
        assert!(acp_block["readOnlyMethods"].as_array().unwrap().contains(&json!("ha/tasks.list")));

        let bad_perm = dispatch_acp_request(
            &rt,
            &auth,
            true,
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(3)),
                method: "session/permission_response".into(),
                params: json!({}),
            },
        )
        .await;
        assert_eq!(bad_perm.error.as_ref().unwrap().code, -32602);

        let missing = dispatch_acp_request(
            &rt,
            &auth,
            true,
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(4)),
                method: "nonexistent/method".into(),
                params: json!({}),
            },
        )
        .await;
        assert_eq!(missing.error.as_ref().unwrap().code, -32601);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
